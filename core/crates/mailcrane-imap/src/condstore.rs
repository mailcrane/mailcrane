//! CONDSTORE and QRESYNC (RFC 7162): after the first sync, ask the server
//! only for what changed in a folder since last time.
//!
//! - CONDSTORE gives every message a mod-sequence that grows whenever its
//!   flags change, and every folder a `HIGHESTMODSEQ` (RFC 7162 §3.1).
//! - QRESYNC builds on it: one `SELECT` with the last known state returns
//!   the changed flags and the expunged UIDs (RFC 7162 §3.2).

use crate::command::Arg;
use crate::error::ImapError;
use crate::fetch::{select_info, uid_set, SelectInfo};
use crate::parser::Untagged;
use crate::session::{expect_ok, has_cap, Session};
use std::collections::{HashMap, HashSet};

/// The flags of one message, as reported by a `FETCH`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FlagUpdate {
    /// The message's UID.
    pub uid: u32,
    /// Its flags, as sent (`\Seen`, keywords).
    pub flags: Vec<String>,
    /// Its mod-sequence, when the server sent one (RFC 7162 §3.1.4.1): the
    /// last copy with FLAGS brings its own (none if it had none), and a later
    /// copy with only MODSEQ updates it.
    pub modseq: Option<u64>,
}

/// The result of a flags-only `UID FETCH`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct FetchedFlags {
    /// Messages whose flags were read, each UID once.
    pub updates: Vec<FlagUpdate>,
    /// Responses that could not be read, with the UID where it was found.
    /// When one has no UID, the caller cannot tell which message it was.
    pub skipped: Vec<Option<u32>>,
}

/// What we last knew about a folder, sent with `SELECT` (RFC 7162 §3.2.5).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QresyncParams {
    /// The `UIDVALIDITY` the state belongs to.
    pub uidvalidity: u32,
    /// The `HIGHESTMODSEQ` we last stored.
    pub modseq: u64,
    /// The range of UIDs we have stored, `(lowest, highest)`, if any.
    pub known_uids: Option<(u32, u32)>,
}

/// What a `SELECT ... (QRESYNC ...)` returned.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QresyncSelect {
    /// The usual `SELECT` data, including the new `HIGHESTMODSEQ`.
    pub info: SelectInfo,
    /// UIDs expunged since `modseq`, as inclusive ranges (`VANISHED
    /// (EARLIER)`, RFC 7162 §3.2.5.1). Can include UIDs we never had.
    pub vanished: Vec<(u32, u32)>,
    /// Messages whose flags changed since `modseq`.
    pub changed: FetchedFlags,
}

/// The flag updates in `untagged` for the UIDs `wanted` accepts, one per
/// UID. A server may send one message more than once (RFC 9051 §7.5.2): the
/// last copy's flags win, kept in the order each UID first appeared. The
/// MODSEQ follows [`crate::fetch::next_modseq`] (RFC 7162 §3.1.4): a copy
/// with FLAGS replaces flags and mod-sequence together, one with only MODSEQ
/// updates just the mod-sequence. A wanted UID that comes only in copies
/// without FLAGS is skipped once (#2682): the server named it, so it is still
/// there, but its flags are unknown and owed a re-read.
fn collect_flags(untagged: Vec<Untagged>, wanted: impl Fn(u32) -> bool) -> FetchedFlags {
    let mut out = FetchedFlags::default();
    // Where each UID's update is in `out.updates`: a lookup, not a scan, since
    // a server may answer with 100,000 responses (#1285).
    let mut index: HashMap<u32, usize> = HashMap::new();
    // Wanted UIDs seen without FLAGS, in first-seen order, each once.
    let mut flagless: Vec<u32> = Vec::new();
    let mut flagless_seen: HashSet<u32> = HashSet::new();
    for u in untagged {
        match u {
            Untagged::Fetch(data) => match (data.uid, data.flags) {
                (Some(uid), Some(flags)) if wanted(uid) => {
                    let update = FlagUpdate {
                        uid,
                        flags,
                        modseq: data.modseq,
                    };
                    match index.get(&uid).and_then(|&i| out.updates.get_mut(i)) {
                        Some(kept) => *kept = update,
                        None => {
                            index.insert(uid, out.updates.len());
                            out.updates.push(update);
                        }
                    }
                }
                // A copy with MODSEQ but no FLAGS only updates the mod-sequence
                // of flags already kept (the rule of `next_modseq`, #1401). With
                // none kept it adds no update, but the UID is noted: unless a
                // copy with FLAGS follows, it is skipped below (#2682).
                (Some(uid), None) if wanted(uid) => {
                    if let Some(kept) = index.get(&uid).and_then(|&i| out.updates.get_mut(i)) {
                        kept.modseq = crate::fetch::next_modseq(kept.modseq, false, data.modseq);
                    } else if flagless_seen.insert(uid) {
                        flagless.push(uid);
                    }
                }
                // Outside what we asked for: nothing to apply.
                (Some(_), _) => {}
                // Unlike header sync (#1401), a UID-less copy here is kept as
                // a skip: it carries FLAGS just like a real answer missing its
                // UID, so it can't be told from one, and `compare` relies on
                // `skipped` holding `None` to delete nothing.
                (None, _) => out.skipped.push(None),
            },
            // Kept even when a good copy of the UID exists, unlike header sync
            // (#1401): the extra skip only owes one more flags re-read, and
            // ignoring a malformed answer here could hide a lost message.
            Untagged::FetchMalformed { uid } => out.skipped.push(uid),
            _ => {}
        }
    }
    // #2682: a UID the server named but never sent FLAGS for still exists.
    // Left out of both lists, `compare` would take it as expunged and delete
    // it; as a skip it counts as present and its flags are owed a re-read.
    out.skipped.extend(
        flagless
            .into_iter()
            .filter(|uid| !index.contains_key(uid))
            .map(Some),
    );
    out
}

impl Session {
    /// Whether the server supports CONDSTORE. QRESYNC implies it (RFC 7162
    /// §3.2).
    pub fn supports_condstore(&self) -> bool {
        has_cap(self.capabilities(), "CONDSTORE") || self.supports_qresync()
    }

    /// Whether the server supports QRESYNC (RFC 7162 §3.2).
    pub fn supports_qresync(&self) -> bool {
        has_cap(self.capabilities(), "QRESYNC")
    }

    /// `ENABLE QRESYNC` (RFC 7162 §3.2.3, RFC 5161), once per session.
    /// Returns whether QRESYNC is now on. A server without QRESYNC is not
    /// asked, and a refusal is `Ok(false)`, not an error.
    pub async fn enable_qresync(&mut self) -> Result<bool, ImapError> {
        if self.qresync_enabled {
            return Ok(true);
        }
        if !self.supports_qresync() {
            return Ok(false);
        }
        let done = self.run_command("ENABLE", &[Arg::Raw("QRESYNC")]).await?;
        // RFC 5161 §3.2: only what the ENABLED response lists is on.
        let enabled = done.untagged.iter().any(|u| {
            matches!(u, Untagged::Enabled(caps)
                if caps.iter().any(|c| c.eq_ignore_ascii_case("QRESYNC")))
        });
        self.qresync_enabled = expect_ok(&done).is_ok() && enabled;
        Ok(self.qresync_enabled)
    }

    /// `SELECT <folder> (QRESYNC (<uidvalidity> <modseq> [<known-uids>]))`
    /// (RFC 7162 §3.2.5). Needs [`Session::enable_qresync`] first.
    ///
    /// If the server's `UIDVALIDITY` differs from `params.uidvalidity`,
    /// it sends no changes (§3.2.5.2): check `info.uidvalidity` before
    /// using the result.
    pub async fn select_qresync(
        &mut self,
        raw_name: &str,
        params: QresyncParams,
    ) -> Result<QresyncSelect, ImapError> {
        if !self.qresync_enabled || params.uidvalidity == 0 || params.modseq == 0 {
            // §3.2.5: SELECT with QRESYNC before ENABLE is a BAD. Nothing sent.
            return Err(ImapError::InvalidInput);
        }
        let known = match params.known_uids {
            Some((low, high)) if low > 0 && low <= high => format!(" {low}:{high}"),
            _ => String::new(),
        };
        let qresync = format!(
            "(QRESYNC ({} {}{known}))",
            params.uidvalidity, params.modseq
        );
        let done = self
            .run_command(
                "SELECT",
                &[Arg::Str(raw_name.as_bytes()), Arg::Built(&qresync)],
            )
            .await?;
        expect_ok(&done)?;
        let info = select_info(&done.untagged)?;
        // A SELECT like any other: the folder is now selected (#612).
        self.selected = Some((raw_name.to_owned(), info));
        // RFC 7162 §3.2.11: what comes before `OK [CLOSED]` belongs to the
        // folder selected before, so only what follows it is this folder's
        // VANISHED and FETCH (#1624).
        let mut untagged = done.untagged;
        let old = untagged
            .len()
            .saturating_sub(crate::fetch::after_closed(&untagged).len());
        let untagged = untagged.split_off(old);
        let mut vanished = Vec::new();
        for u in &untagged {
            if let Untagged::Vanished { uids, .. } = u {
                vanished.extend_from_slice(uids);
            }
        }
        let changed = collect_flags(untagged, |_| true);
        Ok(QresyncSelect {
            info,
            vanished,
            changed,
        })
    }

    /// `UID FETCH <low>:<high> (FLAGS)` in the selected folder (RFC 9051
    /// §6.4.5), or with `changed_since`, `... (FLAGS) (CHANGEDSINCE <n>)`
    /// for only the messages whose mod-sequence is above `n` (RFC 7162
    /// §3.1.4). Only UIDs in `low..=high` are returned.
    pub async fn uid_fetch_flags(
        &mut self,
        low: u32,
        high: u32,
        changed_since: Option<u64>,
    ) -> Result<FetchedFlags, ImapError> {
        if low == 0 || low > high {
            return Ok(FetchedFlags::default());
        }
        let range = format!("{low}:{high}");
        let modifier = changed_since.map(|m| format!("(CHANGEDSINCE {m})"));
        let mut args = vec![
            Arg::Raw("FETCH"),
            Arg::Str(range.as_bytes()),
            Arg::Raw("(UID FLAGS)"),
        ];
        if let Some(modifier) = &modifier {
            args.push(Arg::Built(modifier));
        }
        let done = self.run_command("UID", &args).await?;
        expect_ok(&done)?;
        Ok(collect_flags(done.untagged, |uid| {
            (low..=high).contains(&uid)
        }))
    }

    /// `UID FETCH <uid>,<uid>,... (UID FLAGS)` for exactly `uids`, in one
    /// command (RFC 9051 §6.4.5; the set is a comma list, §9 `sequence-set`).
    /// Only those UIDs are returned. The caller keeps each call to a few
    /// thousand UIDs, so the command line stays short.
    pub async fn uid_fetch_flags_of(&mut self, uids: &[u32]) -> Result<FetchedFlags, ImapError> {
        if uids.is_empty() {
            return Ok(FetchedFlags::default());
        }
        let set = uid_set(uids);
        let done = self
            .run_command(
                "UID",
                &[
                    Arg::Raw("FETCH"),
                    Arg::Str(set.as_bytes()),
                    Arg::Raw("(UID FLAGS)"),
                ],
            )
            .await?;
        expect_ok(&done)?;
        let wanted: std::collections::HashSet<u32> = uids.iter().copied().collect();
        Ok(collect_flags(done.untagged, |uid| wanted.contains(&uid)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parser::FetchData;
    use std::time::{Duration, Instant};

    fn flags(uid: u32, flag: &str) -> Untagged {
        Untagged::Fetch(Box::new(FetchData {
            uid: Some(uid),
            flags: Some(vec![flag.to_owned()]),
            ..FetchData::default()
        }))
    }

    /// One copy of a message's FETCH data: `FLAGS` and `MODSEQ` as sent.
    fn copy(flags: Option<&[&str]>, modseq: Option<u64>) -> FetchData {
        FetchData {
            uid: Some(5),
            flags: flags.map(|f| f.iter().map(|s| (*s).to_owned()).collect()),
            modseq,
            ..FetchData::default()
        }
    }

    /// One copy as sent: its flags and its mod-sequence.
    type Step = (Option<&'static [&'static str]>, Option<u64>);

    /// #1401 item 4: header sync and the flags path follow one MODSEQ rule.
    /// A copy with FLAGS replaces flags and mod-sequence together (none if
    /// it carries none); a copy with only MODSEQ updates just the
    /// mod-sequence; one with neither changes nothing. A mod-sequence at the
    /// 63-bit limit (RFC 7162 §7) is only stored.
    #[test]
    fn both_paths_follow_one_modseq_rule() {
        const MAX: u64 = (1 << 63) - 1;
        const SEEN: &[&str] = &["\\Seen"];
        const FLAGGED: &[&str] = &["\\Flagged"];
        // Copies sent in order, and the (flags, modseq) expected after each.
        type Want = (&'static [&'static str], Option<u64>);
        let cases: [(&[Step], &[Want]); 3] = [
            (
                &[(Some(SEEN), Some(10)), (None, Some(12)), (Some(&[]), None)],
                &[(SEEN, Some(10)), (SEEN, Some(12)), (&[], None)],
            ),
            (
                &[(Some(SEEN), Some(MAX)), (None, None), (None, Some(MAX - 1))],
                &[(SEEN, Some(MAX)), (SEEN, Some(MAX)), (SEEN, Some(MAX - 1))],
            ),
            (
                &[
                    (Some(SEEN), None),
                    (None, Some(3)),
                    (Some(FLAGGED), Some(4)),
                ],
                &[(SEEN, None), (SEEN, Some(3)), (FLAGGED, Some(4))],
            ),
        ];
        for (copies, expected) in cases {
            for end in 1..=copies.len() {
                let sent = copies.iter().take(end);
                let want = expected.get(end - 1).expect("expected");
                // The flags path.
                let untagged: Vec<Untagged> = sent
                    .clone()
                    .map(|(f, m)| Untagged::Fetch(Box::new(copy(*f, *m))))
                    .collect();
                let out = collect_flags(untagged, |_| true);
                let [update] = <[_; 1]>::try_from(out.updates).expect("one update");
                assert_eq!(update.flags, want.0, "flags path, {end} copies");
                assert_eq!(update.modseq, want.1, "flags path, {end} copies");
                // Header sync's merge.
                let mut kept: Option<FetchData> = None;
                for (f, m) in sent {
                    match kept.as_mut() {
                        Some(k) => crate::fetch::merge_fetch(k, copy(*f, *m)),
                        None => kept = Some(copy(*f, *m)),
                    }
                }
                let kept = kept.expect("kept");
                let merged: Option<Vec<&str>> = kept
                    .flags
                    .as_ref()
                    .map(|f| f.iter().map(String::as_str).collect());
                assert_eq!(merged.as_deref(), Some(want.0), "merge, {end} copies");
                assert_eq!(kept.modseq, want.1, "merge, {end} copies");
            }
        }
    }

    /// #1401 item 4, #2682: a MODSEQ-only copy for a UID with no kept flags
    /// adds no update but is skipped, so the UID counts as present and is
    /// owed a re-read; one for a UID we didn't ask for is ignored.
    #[test]
    fn a_modseq_only_copy_with_no_kept_flags_is_skipped() {
        let modseq_only = |uid| {
            Untagged::Fetch(Box::new(FetchData {
                uid: Some(uid),
                modseq: Some(9),
                ..FetchData::default()
            }))
        };
        let out = collect_flags(vec![modseq_only(5), modseq_only(6)], |uid| uid == 5);
        assert!(out.updates.is_empty());
        assert_eq!(out.skipped, [Some(5)]);
    }

    /// #2682: a copy with a UID and neither FLAGS nor MODSEQ is skipped once,
    /// however often it comes; a copy with FLAGS, before or after it, makes
    /// the skip unneeded.
    #[test]
    fn a_flagless_copy_is_skipped_once_unless_flags_come() {
        let bare = |uid| {
            Untagged::Fetch(Box::new(FetchData {
                uid: Some(uid),
                ..FetchData::default()
            }))
        };
        let out = collect_flags(
            vec![
                bare(4),
                bare(4),
                bare(5),
                flags(5, "\\Seen"),
                flags(6, "\\Seen"),
                bare(6),
            ],
            |_| true,
        );
        assert_eq!(out.skipped, [Some(4)]);
        let uids: Vec<u32> = out.updates.iter().map(|u| u.uid).collect();
        assert_eq!(uids, [5, 6]);
    }

    /// #1285: 99,999 UIDs each sent twice give one update each, holding the
    /// second copy's flags, in linear time. The old `retain` per item took
    /// about 5×10⁹ comparisons here, minutes in debug.
    #[test]
    fn collect_flags_keeps_the_last_copy_of_many_quickly() {
        let n: u32 = 99_999;
        let mut untagged: Vec<Untagged> = (1..=n).map(|uid| flags(uid, "\\Seen")).collect();
        untagged.extend((1..=n).map(|uid| flags(uid, "\\Flagged")));
        // Outside the range asked for: never kept.
        untagged.extend((n + 1..=n + 1000).map(|uid| flags(uid, "\\Seen")));
        // No UID, or unreadable: counted as skipped.
        untagged.push(Untagged::Fetch(Box::default()));
        untagged.push(Untagged::FetchMalformed { uid: Some(7) });
        let started = Instant::now();
        let out = collect_flags(untagged, |uid| (1..=n).contains(&uid));
        assert!(started.elapsed() < Duration::from_secs(30));
        assert_eq!(out.updates.len(), 99_999);
        assert!(out.updates.iter().all(|u| u.flags == ["\\Flagged"]));
        assert!(
            out.updates.iter().map(|u| u.uid).eq(1..=n),
            "first-seen order"
        );
        assert_eq!(out.skipped, [None, Some(7)]);
    }

    #[test]
    fn collect_flags_keeps_one_update_for_a_uid_sent_many_times() {
        let mut untagged: Vec<Untagged> = (0..99_998).map(|_| flags(5, "\\Seen")).collect();
        untagged.push(flags(5, "\\Answered"));
        let started = Instant::now();
        let out = collect_flags(untagged, |_| true);
        assert!(started.elapsed() < Duration::from_secs(30));
        assert_eq!(
            out.updates,
            [FlagUpdate {
                uid: 5,
                flags: vec!["\\Answered".to_owned()],
                modseq: None,
            }]
        );
    }
}
