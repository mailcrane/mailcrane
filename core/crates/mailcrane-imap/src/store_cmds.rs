//! Changing messages on the server: `UID STORE`, `UID COPY`, `UID MOVE` and
//! `UID EXPUNGE`, all in the selected folder.

use crate::command::Arg;
use crate::error::ImapError;
use crate::fetch::uid_set;
use crate::parser::{Code, Condition, StatusKind, Untagged};
use crate::session::{has_cap, Done, Session};

/// A system flag the app changes (RFC 9051 §2.3.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SystemFlag {
    /// `\Seen`: read.
    Seen,
    /// `\Flagged`: starred.
    Flagged,
    /// `\Deleted`: marked for expunge.
    Deleted,
}

/// Why a command that changes messages did not succeed.
#[derive(Debug, thiserror::Error)]
pub enum ChangeError {
    /// The server answered `NO` or `BAD`. `transient` is true for refusals
    /// that may succeed later (RFC 5530 `UNAVAILABLE`, `INUSE`, `LIMIT`,
    /// `SERVERBUG`); anything else, such as a missing folder, is permanent.
    #[error("the server refused the change")]
    Refused {
        /// Worth trying again later.
        transient: bool,
    },
    /// The connection or protocol failed. Whether the change was applied is
    /// unknown.
    #[error(transparent)]
    Imap(#[from] ImapError),
}

impl ChangeError {
    /// Whether trying again later may work: connection trouble and transient
    /// refusals, but not a permanent `NO` or `BAD`.
    pub fn is_transient(&self) -> bool {
        match self {
            Self::Refused { transient } => *transient,
            // A refused SELECT (the folder is gone), bad input or a local
            // database failure won't get better by waiting.
            Self::Imap(
                ImapError::CommandFailed | ImapError::InvalidInput | ImapError::Store(_),
            ) => false,
            Self::Imap(_) => true,
        }
    }
}

/// RFC 5530 response codes that describe a temporary condition.
const TRANSIENT_CODES: &[&str] = &["UNAVAILABLE", "INUSE", "LIMIT", "SERVERBUG"];

/// Whether `done` is a `NO` whose response code says the condition is
/// temporary (RFC 5530 §3): the server's, not the command's.
pub(crate) fn refused_for_now(done: &Done) -> bool {
    done.status == StatusKind::No
        && matches!(&done.text.code, Some(Code::Other { name, .. })
            if TRANSIENT_CODES.iter().any(|c| name.eq_ignore_ascii_case(c)))
}

/// The target UID from a `[COPYUID <uidvalidity> <source-uids> <target-uids>]`
/// code (RFC 4315 §3) in the tagged reply or an untagged OK (RFC 6851
/// §4.3), when it names exactly one message. A range or list (several
/// messages) gives `None`, as does no code at all.
fn copyuid(done: &Done) -> Option<u32> {
    done.untagged
        .iter()
        .find_map(|u| match u {
            Untagged::Condition {
                condition: Condition::Ok,
                text,
            } => one_copyuid(text.code.as_ref()),
            _ => None,
        })
        .or_else(|| one_copyuid(done.text.code.as_ref()))
}

fn one_copyuid(code: Option<&Code>) -> Option<u32> {
    match code {
        Some(Code::Other { name, args }) if name.eq_ignore_ascii_case("COPYUID") => args
            .as_deref()?
            .split_whitespace()
            .nth(2)?
            .parse()
            .ok()
            .filter(|uid| *uid > 0),
        _ => None,
    }
}

/// What a `[COPYUID <uidvalidity> <source-uids> <target-uids>]` code (RFC
/// 4315 §3) says about one `UID COPY`: the target's `UIDVALIDITY`, and each
/// copied message's (source UID, target UID).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CopyUids {
    pub uidvalidity: u32,
    pub pairs: Vec<(u32, u32)>,
}

/// The full [`CopyUids`] of a `UID COPY` of `sent` (#3167), from the
/// tagged reply or an untagged OK (RFC 6851 §4.3). RFC 4315 §3 lists the
/// source and target UIDs in the same order; each set is read item by item,
/// a range in ascending order. Anything that doesn't describe exactly the
/// messages sent gives `None`: a code without three parts, a zero
/// `UIDVALIDITY`, a set that doesn't parse, more UIDs than were sent, a
/// source set other than `sent`, or a target UID named twice. The server
/// is not trusted to name the copies right; `None` only means the copies
/// stay unrecorded, as with no code at all.
fn copyuid_pairs(done: &Done, sent: &[u32]) -> Option<CopyUids> {
    done.untagged
        .iter()
        .find_map(|u| match u {
            Untagged::Condition {
                condition: Condition::Ok,
                text,
            } => copyuid_args(text.code.as_ref()),
            _ => None,
        })
        .or_else(|| copyuid_args(done.text.code.as_ref()))
        .and_then(|args| parse_copyuid(args, sent))
}

fn copyuid_args(code: Option<&Code>) -> Option<&str> {
    match code {
        Some(Code::Other { name, args }) if name.eq_ignore_ascii_case("COPYUID") => args.as_deref(),
        _ => None,
    }
}

/// See [`copyuid_pairs`].
fn parse_copyuid(args: &str, sent: &[u32]) -> Option<CopyUids> {
    let mut parts = args.split_whitespace();
    let (Some(uidvalidity), Some(source), Some(target), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return None;
    };
    let uidvalidity: u32 = uidvalidity.parse().ok().filter(|v| *v > 0)?;
    let source = expand_uid_set(source, sent.len())?;
    let target = expand_uid_set(target, sent.len())?;
    if source.len() != target.len() {
        return None;
    }
    let mut sorted_source = source.clone();
    sorted_source.sort_unstable();
    let mut sorted_sent = sent.to_vec();
    sorted_sent.sort_unstable();
    sorted_sent.dedup();
    if sorted_source != sorted_sent {
        return None;
    }
    let mut sorted_target = target.clone();
    sorted_target.sort_unstable();
    sorted_target.dedup();
    if sorted_target.len() != target.len() {
        return None;
    }
    Some(CopyUids {
        uidvalidity,
        pairs: source.into_iter().zip(target).collect(),
    })
}

/// The UIDs of `set` in order, or `None` when it doesn't parse or names
/// more than `most`, counted before anything is expanded.
fn expand_uid_set(set: &str, most: usize) -> Option<Vec<u32>> {
    let ranges = crate::parser::parse_uid_ranges(set.as_bytes())?;
    let mut count = 0usize;
    for (low, high) in &ranges {
        let len = usize::try_from(high.checked_sub(*low)?)
            .ok()?
            .checked_add(1)?;
        count = count.checked_add(len)?;
        if count > most {
            return None;
        }
    }
    Some(
        ranges
            .into_iter()
            .flat_map(|(low, high)| low..=high)
            .collect(),
    )
}

fn check(done: &Done) -> Result<(), ChangeError> {
    if done.status == StatusKind::Ok {
        return Ok(());
    }
    Err(ChangeError::Refused {
        transient: refused_for_now(done),
    })
}

/// A keyword is an atom (RFC 9051 §9: `flag-keyword = atom`, minus
/// `atom-specials`, and `]` which `resp-specials` excludes too).
pub(crate) fn is_keyword_atom(keyword: &str) -> bool {
    !keyword.is_empty()
        && keyword.len() <= 200
        && keyword.bytes().all(|b| {
            b.is_ascii_graphic()
                && !matches!(b, b'(' | b')' | b'{' | b'%' | b'*' | b'"' | b'\\' | b']')
        })
}

/// The fixed `+FLAGS.SILENT (...)` / `-FLAGS.SILENT (...)` arguments.
/// `.SILENT` because the next sync reads flags anyway (RFC 9051 §6.4.6).
fn flags_args(flag: SystemFlag, add: bool) -> (&'static str, &'static str) {
    let op = if add {
        "+FLAGS.SILENT"
    } else {
        "-FLAGS.SILENT"
    };
    let list = match flag {
        SystemFlag::Seen => "(\\Seen)",
        SystemFlag::Flagged => "(\\Flagged)",
        SystemFlag::Deleted => "(\\Deleted)",
    };
    (op, list)
}

impl Session {
    /// Whether the server supports `MOVE` (RFC 6851; built into IMAP4rev2,
    /// RFC 9051 §6.4.8).
    pub fn supports_move(&self) -> bool {
        has_cap(self.capabilities(), "MOVE") || has_cap(self.capabilities(), "IMAP4rev2")
    }

    /// Whether the server supports `UID EXPUNGE` (RFC 4315 UIDPLUS; built
    /// into IMAP4rev2, RFC 9051 §6.4.9).
    pub fn supports_uid_expunge(&self) -> bool {
        has_cap(self.capabilities(), "UIDPLUS") || has_cap(self.capabilities(), "IMAP4rev2")
    }

    /// `UID STORE <uids> +FLAGS.SILENT (<flag>)`, or `-FLAGS.SILENT` when
    /// `add` is false (RFC 9051 §6.4.6). UIDs that no longer exist are
    /// ignored by the server, so repeating it is harmless.
    pub async fn uid_store_flag(
        &mut self,
        uids: &[u32],
        flag: SystemFlag,
        add: bool,
    ) -> Result<(), ChangeError> {
        if uids.is_empty() {
            return Ok(());
        }
        let set = uid_set(uids);
        let (op, list) = flags_args(flag, add);
        let done = self
            .run_command(
                "UID",
                &[
                    Arg::Raw("STORE"),
                    Arg::Built(&set),
                    Arg::Raw(op),
                    Arg::Raw(list),
                ],
            )
            .await?;
        check(&done)
    }

    /// `UID STORE <uids> +FLAGS.SILENT (<keyword>)`, or `-FLAGS.SILENT`
    /// when `add` is false (RFC 9051 §6.4.6). `keyword` must be a valid
    /// keyword atom (no `\`, spaces, brackets, quotes, `%`, `*` or control
    /// characters); anything else is refused with `InvalidInput` before
    /// sending.
    pub async fn uid_store_keyword(
        &mut self,
        uids: &[u32],
        keyword: &str,
        add: bool,
    ) -> Result<(), ChangeError> {
        if !is_keyword_atom(keyword) {
            return Err(ChangeError::Imap(ImapError::InvalidInput));
        }
        if uids.is_empty() {
            return Ok(());
        }
        let set = uid_set(uids);
        let op = if add {
            "+FLAGS.SILENT"
        } else {
            "-FLAGS.SILENT"
        };
        let done = self
            .run_command(
                "UID",
                &[
                    Arg::Raw("STORE"),
                    Arg::Built(&set),
                    Arg::Raw(op),
                    Arg::KeywordList(keyword),
                ],
            )
            .await?;
        check(&done)
    }

    /// `UID COPY <uids> <folder>` (RFC 9051 §6.4.7). Not idempotent: each
    /// call makes new copies.
    pub async fn uid_copy(&mut self, uids: &[u32], to_raw_name: &str) -> Result<(), ChangeError> {
        self.uid_copy_returning(uids, to_raw_name).await.map(|_| ())
    }

    /// [`Session::uid_copy`], returning the copy's UID in the target when
    /// one message was copied and the server said which (`COPYUID`, RFC
    /// 4315 §3; #450).
    pub async fn uid_copy_returning(
        &mut self,
        uids: &[u32],
        to_raw_name: &str,
    ) -> Result<Option<u32>, ChangeError> {
        if uids.is_empty() {
            return Ok(None);
        }
        let set = uid_set(uids);
        let done = self
            .run_command(
                "UID",
                &[
                    Arg::Raw("COPY"),
                    Arg::Built(&set),
                    Arg::Str(to_raw_name.as_bytes()),
                ],
            )
            .await?;
        check(&done)?;
        Ok(copyuid(&done))
    }

    /// [`Session::uid_copy`], returning which copy each message got when the
    /// server said so for every one of `uids` (`COPYUID`, RFC 4315 §3;
    /// #3167); `None` without the code (a server without UIDPLUS) or with
    /// one that doesn't name exactly `uids` (see [`copyuid_pairs`]).
    pub async fn uid_copy_mapped(
        &mut self,
        uids: &[u32],
        to_raw_name: &str,
    ) -> Result<Option<CopyUids>, ChangeError> {
        if uids.is_empty() {
            return Ok(None);
        }
        let set = uid_set(uids);
        let done = self
            .run_command(
                "UID",
                &[
                    Arg::Raw("COPY"),
                    Arg::Built(&set),
                    Arg::Str(to_raw_name.as_bytes()),
                ],
            )
            .await?;
        check(&done)?;
        Ok(copyuid_pairs(&done, uids))
    }

    /// `UID MOVE <uids> <folder>` (RFC 6851 §3.2). Moving UIDs that are no
    /// longer in the folder does nothing, so a repeat after a dropped
    /// connection makes no duplicates. Only call it when
    /// [`Session::supports_move`] is true.
    pub async fn uid_move(&mut self, uids: &[u32], to_raw_name: &str) -> Result<(), ChangeError> {
        self.uid_move_returning(uids, to_raw_name).await.map(|_| ())
    }

    /// [`Session::uid_move`], returning the moved message's UID in the
    /// target when one message was moved and the server said which
    /// (`COPYUID`, sent with MOVE in an untagged OK or the tagged one, RFC
    /// 6851 §4.3; #450).
    pub async fn uid_move_returning(
        &mut self,
        uids: &[u32],
        to_raw_name: &str,
    ) -> Result<Option<u32>, ChangeError> {
        if uids.is_empty() {
            return Ok(None);
        }
        let set = uid_set(uids);
        let done = self
            .run_command(
                "UID",
                &[
                    Arg::Raw("MOVE"),
                    Arg::Built(&set),
                    Arg::Str(to_raw_name.as_bytes()),
                ],
            )
            .await?;
        check(&done)?;
        Ok(copyuid(&done))
    }

    /// `UID EXPUNGE <uids>` (RFC 4315 §2.1): removes only these messages,
    /// if they have `\Deleted`. Only call it when
    /// [`Session::supports_uid_expunge`] is true. There is deliberately no
    /// plain `EXPUNGE` here: it would also remove messages other clients
    /// marked `\Deleted`.
    pub async fn uid_expunge(&mut self, uids: &[u32]) -> Result<(), ChangeError> {
        if uids.is_empty() {
            return Ok(());
        }
        let set = uid_set(uids);
        let done = self
            .run_command("UID", &[Arg::Raw("EXPUNGE"), Arg::Built(&set)])
            .await?;
        check(&done)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parser::RespText;

    fn done(status: StatusKind, code: Option<&str>) -> Done {
        Done {
            untagged: Vec::new(),
            tag: String::new(),
            status,
            text: RespText {
                code: code.map(|name| Code::Other {
                    name: name.to_string(),
                    args: None,
                }),
                text: String::new(),
            },
        }
    }

    #[test]
    fn keyword_atoms() {
        assert!(is_keyword_atom("$snoozed-until-20261125T0800Z"));
        assert!(is_keyword_atom("$Label1"));
        for bad in [
            "", "\\Seen", "a b", "a(b", "a)b", "a{1}", "a%", "a*", "a\"b", "a]b", "a\r\nb", "é",
        ] {
            assert!(!is_keyword_atom(bad), "{bad:?}");
        }
        assert!(!is_keyword_atom(&"a".repeat(201)));
    }

    #[test]
    fn refusals_are_permanent_unless_the_code_says_otherwise() {
        assert!(check(&done(StatusKind::Ok, None)).is_ok());
        for (status, code, transient) in [
            (StatusKind::No, None, false),
            (StatusKind::No, Some("TRYCREATE"), false),
            (StatusKind::No, Some("NONEXISTENT"), false),
            (StatusKind::No, Some("UNAVAILABLE"), true),
            (StatusKind::No, Some("inuse"), true),
            (StatusKind::No, Some("LIMIT"), true),
            (StatusKind::Bad, Some("UNAVAILABLE"), false),
            (StatusKind::Bad, None, false),
        ] {
            let error = check(&done(status, code)).err();
            assert!(
                matches!(error, Some(ChangeError::Refused { transient: t }) if t == transient),
                "{status:?} {code:?}"
            );
        }
    }

    fn copyuid_done(args: &str) -> Done {
        Done {
            untagged: Vec::new(),
            tag: String::new(),
            status: StatusKind::Ok,
            text: RespText {
                code: Some(Code::Other {
                    name: "COPYUID".to_string(),
                    args: Some(args.to_string()),
                }),
                text: String::new(),
            },
        }
    }

    #[test]
    fn copyuid_pairs_each_sent_uid_with_its_copy_in_order() {
        // RFC 4315 §3: the sets are in the same order; a range ascends.
        let pairs = |args: &str, sent: &[u32]| {
            copyuid_pairs(&copyuid_done(args), sent).map(|c| (c.uidvalidity, c.pairs))
        };
        assert_eq!(
            pairs("7 3,1:2 40:42", &[1, 2, 3]),
            Some((7, vec![(3, 40), (1, 41), (2, 42)]))
        );
        assert_eq!(pairs("7 5 9", &[5]), Some((7, vec![(5, 9)])));
        // A reversed range is the same range (RFC 9051 §9 seq-range).
        assert_eq!(pairs("7 2:1 9,8", &[1, 2]), Some((7, vec![(1, 9), (2, 8)])));
    }

    #[test]
    fn a_copyuid_that_doesnt_name_exactly_the_sent_uids_gives_none() {
        for (args, sent) in [
            ("7 1:2 40", &[1u32, 2][..]),              // fewer targets
            ("7 1 40:41", &[1][..]),                   // more targets than sent
            ("7 1:3 40:42", &[1, 2][..]),              // a source not sent
            ("7 1 40", &[1, 2][..]),                   // a sent UID left out
            ("7 1,1 40:41", &[1, 2][..]),              // a source named twice
            ("7 1:2 40,40", &[1, 2][..]),              // a target named twice
            ("0 1 40", &[1][..]),                      // no UIDVALIDITY
            ("7 1", &[1][..]),                         // no targets
            ("7 1 40 9", &[1][..]),                    // a fourth part
            ("7 1 0", &[1][..]),                       // a zero UID
            ("7 1 *", &[1][..]),                       // not a UID
            ("7 1:4294967295 1:4294967295", &[1][..]), // huge, not expanded
        ] {
            assert_eq!(copyuid_pairs(&copyuid_done(args), sent), None, "{args}");
        }
        assert_eq!(copyuid_pairs(&done(StatusKind::Ok, None), &[1]), None);
    }

    #[test]
    fn connection_trouble_is_transient() {
        assert!(ChangeError::Imap(ImapError::ConnectionClosed).is_transient());
        assert!(ChangeError::Imap(ImapError::Timeout).is_transient());
        assert!(!ChangeError::Refused { transient: false }.is_transient());
        assert!(!ChangeError::Imap(ImapError::CommandFailed).is_transient());
    }

    #[test]
    fn flag_arguments_are_fixed_strings() {
        assert_eq!(
            flags_args(SystemFlag::Seen, true),
            ("+FLAGS.SILENT", "(\\Seen)")
        );
        assert_eq!(
            flags_args(SystemFlag::Flagged, false),
            ("-FLAGS.SILENT", "(\\Flagged)")
        );
        assert_eq!(
            flags_args(SystemFlag::Deleted, true),
            ("+FLAGS.SILENT", "(\\Deleted)")
        );
    }
}
