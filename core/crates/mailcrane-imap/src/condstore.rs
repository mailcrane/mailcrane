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
    /// Responses that could not be read, with the UID where it was found:
    /// only UIDs that were asked for (#2709). When one has no UID, the
    /// caller cannot tell which message it was.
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
    /// A `VANISHED` line for this folder couldn't be read (#3193), so
    /// `vanished` may be missing UIDs: the answer can't be trusted and the
    /// caller compares the whole folder instead of applying it.
    pub vanished_unreadable: bool,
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
/// there, but its flags are unknown and owed a re-read. A malformed reply
/// is skipped only for a wanted UID, or when it has no UID (#2709).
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
            // For a wanted UID, kept even when a good copy of it exists, unlike
            // header sync (#1401): the extra skip only owes one more flags
            // re-read, and ignoring a malformed answer here could hide a lost
            // message. For a UID we didn't ask for, dropped (#2709): the
            // server sent it unasked, and nothing is owed for it. One with no
            // UID could be any message, so it is always kept.
            Untagged::FetchMalformed { uid: Some(uid) } if wanted(uid) => {
                out.skipped.push(Some(uid));
            }
            Untagged::FetchMalformed { uid: Some(_) } => {}
            Untagged::FetchMalformed { uid: None } => out.skipped.push(None),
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

/// The longest UID set text from [`uid_run_sets`], in bytes (#2683). With
/// the rest of a `UID FETCH <set> (UID FLAGS) (CHANGEDSINCE <n>)` line (under
/// 100 bytes), a command stays inside the usual 8 KiB command-line limits.
/// The cap is on bytes, not on runs, so a set of short UIDs holds as many as
/// fit (about 1,400 four-digit ones), never fewer for fear of the longest.
pub const UID_SET_BYTES: usize = 7000;

/// How many decimal digits `n` takes.
fn digits(n: u32) -> usize {
    n.checked_ilog10()
        .and_then(|d| usize::try_from(d).ok())
        .map_or(1, |d| d.saturating_add(1))
}

/// The length of one run's token: `a`, or `a:b`.
fn run_len(start: u32, end: u32) -> usize {
    if start == end {
        digits(start)
    } else {
        digits(start).saturating_add(1).saturating_add(digits(end))
    }
}

/// `uids` sorted, deduplicated and split into UID sets for one command each
/// (#2683): each holds at most `max_uids` UIDs, so an answer holds at most
/// that many replies, and its text ([`uid_runs`]) is at most `max_bytes`
/// long, so its command line stays short. A long run of consecutive UIDs is
/// one token, and a gap between them costs nothing, however large. A set
/// always holds at least one UID, even one longer than `max_bytes`; a
/// `max_uids` of 0 counts as 1.
pub fn uid_run_sets(uids: &[u32], max_uids: usize, max_bytes: usize) -> Vec<Vec<u32>> {
    let mut sorted = uids.to_vec();
    sorted.sort_unstable();
    sorted.dedup();
    let max_uids = max_uids.max(1);
    let mut out = Vec::new();
    let mut current: Vec<u32> = Vec::new();
    // The bytes of the set's closed runs with their commas, and its open run.
    let mut closed = 0usize;
    let mut run = (0u32, 0u32);
    for uid in sorted {
        let extends = current
            .last()
            .is_some_and(|&last| last.checked_add(1) == Some(uid));
        let (with_closed, with_run) = if current.is_empty() {
            (0, (uid, uid))
        } else if extends {
            (closed, (run.0, uid))
        } else {
            (
                closed
                    .saturating_add(run_len(run.0, run.1))
                    .saturating_add(1),
                (uid, uid),
            )
        };
        let bytes = with_closed.saturating_add(run_len(with_run.0, with_run.1));
        if !current.is_empty() && (current.len() >= max_uids || bytes > max_bytes) {
            out.push(std::mem::take(&mut current));
            closed = 0;
            run = (uid, uid);
        } else {
            closed = with_closed;
            run = with_run;
        }
        current.push(uid);
    }
    if !current.is_empty() {
        out.push(current);
    }
    out
}

/// `uids` as a UID set of runs (RFC 9051 §9 `sequence-set`): sorted,
/// deduplicated, consecutive UIDs as one `a:b` range, the runs joined with
/// commas, such as `5,3000000:3001000`. It names exactly `uids`, never a
/// UID between them (#2683).
pub(crate) fn uid_runs(uids: &[u32]) -> String {
    let mut sorted = uids.to_vec();
    sorted.sort_unstable();
    sorted.dedup();
    let mut out = String::new();
    let mut push = |start: u32, end: u32| {
        if !out.is_empty() {
            out.push(',');
        }
        if start == end {
            out.push_str(&start.to_string());
        } else {
            out.push_str(&format!("{start}:{end}"));
        }
    };
    let mut iter = sorted.into_iter();
    let Some(first) = iter.next() else {
        return String::new();
    };
    let (mut start, mut end) = (first, first);
    for uid in iter {
        if end.checked_add(1) == Some(uid) {
            end = uid;
        } else {
            push(start, end);
            start = uid;
            end = uid;
        }
    }
    push(start, end);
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
        let mut vanished_unreadable = false;
        for u in &untagged {
            match u {
                Untagged::Vanished { uids, .. } => vanished.extend_from_slice(uids),
                Untagged::Other { name } if name == "VANISHED" => vanished_unreadable = true,
                _ => {}
            }
        }
        if vanished_unreadable {
            tracing::warn!("a QRESYNC answer held a VANISHED line that can't be read");
        }
        let changed = collect_flags(untagged, |_| true);
        Ok(QresyncSelect {
            info,
            vanished,
            vanished_unreadable,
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

    /// `UID FETCH <set> (UID FLAGS)` for exactly `uids`, the set written as
    /// runs (`5,3000000:3001000`, [`uid_runs`]; RFC 9051 §6.4.5 and §9
    /// `sequence-set`), or with `changed_since`, `... (CHANGEDSINCE <n>)` for
    /// only those whose mod-sequence is above `n` (RFC 7162 §3.1.4). Only
    /// those UIDs are returned: a reply for any other is ignored (#2683). A
    /// UID the server no longer holds is left out of its answer (RFC 9051
    /// §6.4.8). The caller keeps each call within [`uid_run_sets`]' caps, so
    /// the command line and the answer stay short.
    pub async fn uid_fetch_flags_in(
        &mut self,
        uids: &[u32],
        changed_since: Option<u64>,
    ) -> Result<FetchedFlags, ImapError> {
        let set = uid_runs(uids);
        if set.is_empty() {
            return Ok(FetchedFlags::default());
        }
        let modifier = changed_since.map(|m| format!("(CHANGEDSINCE {m})"));
        let mut args = vec![
            Arg::Raw("FETCH"),
            Arg::Str(set.as_bytes()),
            Arg::Raw("(UID FLAGS)"),
        ];
        if let Some(modifier) = &modifier {
            args.push(Arg::Built(modifier));
        }
        let done = self.run_command("UID", &args).await?;
        expect_ok(&done)?;
        let wanted: HashSet<u32> = uids.iter().copied().collect();
        Ok(collect_flags(done.untagged, |uid| wanted.contains(&uid)))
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

    /// #2709: a malformed reply is a skip only for a UID we asked for (also
    /// when a good copy of it came, #1401) or for one with no UID. A
    /// malformed reply for any other UID, 0 and `u32::MAX` included, is
    /// dropped, however often it comes. Expected lists written by hand from
    /// the inputs: wanted `{1,2}`, malformed for 1000, 2, 0, `u32::MAX`, none.
    #[test]
    fn collect_flags_skips_only_malformed_replies_it_asked_for() {
        let wanted: HashSet<u32> = [1, 2].into_iter().collect();
        let malformed = |uid| Untagged::FetchMalformed { uid };
        let mut untagged = vec![
            flags(1, "\\Seen"),
            malformed(Some(1000)),
            flags(2, "\\Seen"),
            malformed(Some(2)),
            malformed(Some(0)),
            malformed(Some(u32::MAX)),
            malformed(None),
        ];
        untagged.extend((0..100_000).map(|_| malformed(Some(1000))));
        let out = collect_flags(untagged, |uid| wanted.contains(&uid));
        assert_eq!(out.skipped, [Some(2), None]);
        let uids: Vec<u32> = out.updates.iter().map(|u| u.uid).collect();
        assert_eq!(uids, [1, 2]);
        // Only unrequested ones: nothing owed.
        let out = collect_flags(vec![malformed(Some(1000))], |uid| wanted.contains(&uid));
        assert!(out.skipped.is_empty(), "{:?}", out.skipped);
        // With no UID: still a skip.
        let out = collect_flags(vec![malformed(None)], |uid| wanted.contains(&uid));
        assert_eq!(out.skipped, [None]);
        // A QRESYNC `SELECT` wants every UID, so every malformed one is kept.
        let out = collect_flags(vec![malformed(Some(1000)), malformed(Some(2))], |_| true);
        assert_eq!(out.skipped, [Some(1000), Some(2)]);
    }

    /// #2683: a UID set names exactly the UIDs given, consecutive ones as one
    /// range. Expected strings written by hand from the inputs (RFC 9051 §9
    /// `sequence-set`).
    #[test]
    fn uid_runs_name_only_the_uids_given() {
        let sparse: Vec<u32> = std::iter::once(5).chain(3_000_000..=3_001_000).collect();
        let cases: [(&[u32], &str); 9] = [
            (&[], ""),
            (&[1], "1"),
            (&[u32::MAX], "4294967295"),
            (&[u32::MAX - 1, u32::MAX], "4294967294:4294967295"),
            (&[1, 3, 5], "1,3,5"),
            (&[1, 2, 3, 7, 8, 10], "1:3,7:8,10"),
            // Unsorted, as `list_uids` may give them, and duplicated.
            (&[9, 3, 4, 3, 9, 1], "1,3:4,9"),
            (&sparse, "5,3000000:3001000"),
            (&[4_294_967_295, 1], "1,4294967295"),
        ];
        for (uids, want) in cases {
            assert_eq!(uid_runs(uids), want, "{uids:?}");
        }
    }

    /// #2683: the sets cover every UID once, in order, each within both caps.
    /// Expected sizes worked out by hand from the inputs.
    #[test]
    fn uid_run_sets_keep_to_both_caps() {
        // Zero UIDs: no set, so no command.
        assert!(uid_run_sets(&[], 4096, UID_SET_BYTES).is_empty());
        // A huge gap costs nothing: one set of two runs.
        let sparse: Vec<u32> = std::iter::once(5).chain(3_000_000..=3_001_000).collect();
        let sets = uid_run_sets(&sparse, 4096, UID_SET_BYTES);
        assert_eq!(sets.len(), 1);
        assert_eq!(uid_runs(&sets[0]), "5,3000000:3001000");
        // A single long run splits only at the UID cap: 4200 in 4096 + 104.
        let run: Vec<u32> = (1..=4200).collect();
        let sets = uid_run_sets(&run, 4096, UID_SET_BYTES);
        let texts: Vec<String> = sets.iter().map(|s| uid_runs(s)).collect();
        assert_eq!(texts, ["1:4096", "4097:4200"]);
        // Alternate UIDs 1, 3, .., 8191, the worst case for tokens. The first
        // set: 5 one-digit (9 bytes with commas), 45 two-digit (135), 450
        // three-digit (1800), then 1011 four-digit at 5 bytes each: 6999.
        // The second: 4 + 5 * 1399 = 6999 bytes for 1400. The rest: 1185.
        let alternate: Vec<u32> = (0..4096).map(|n| 2 * n + 1).collect();
        let sets = uid_run_sets(&alternate, 4096, UID_SET_BYTES);
        let sizes: Vec<usize> = sets.iter().map(Vec::len).collect();
        assert_eq!(sizes, [1511, 1400, 1185]);
        let lengths: Vec<usize> = sets.iter().map(|s| uid_runs(s).len()).collect();
        assert_eq!(lengths[..2], [6999, 6999]);
        assert_eq!(sets.concat(), alternate);
        // Unsorted with duplicates, and the top UID.
        let sets = uid_run_sets(&[u32::MAX, 3, 1, 2, 3, u32::MAX], 2, 100);
        assert_eq!(sets, [vec![1, 2], vec![3, u32::MAX]]);
        // The byte cap: "1:2,4" is 5 bytes, "1:2,4,6" would be 7.
        let sets = uid_run_sets(&[1, 2, 4, 6, 8, 9], 100, 5);
        assert_eq!(sets, [vec![1, 2, 4], vec![6, 8, 9]]);
        // Extending a run can lengthen it: "8:9" is 3 bytes, "8:10" 4.
        let sets = uid_run_sets(&[8, 9, 10], 100, 3);
        assert_eq!(sets, [vec![8, 9], vec![10]]);
        // A cap below one token still gives one UID a set; max_uids 0 counts as 1.
        assert_eq!(uid_run_sets(&[10, 20], 100, 1), [vec![10], vec![20]]);
        assert_eq!(uid_run_sets(&[1, 2], 0, 100), [vec![1], vec![2]]);
        // The longest tokens (`a:b` of ten digits each, 22 bytes with the
        // comma) still keep every set within the cap.
        let top: Vec<u32> = (0..1000u32)
            .flat_map(|n| {
                let start = u32::MAX - 3 * (n + 1);
                [start, start + 1]
            })
            .collect();
        let sets = uid_run_sets(&top, 4096, UID_SET_BYTES);
        assert!(sets.len() > 1);
        assert!(sets.iter().all(|s| uid_runs(s).len() <= UID_SET_BYTES));
        assert_eq!(sets.concat().len(), 2000);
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
