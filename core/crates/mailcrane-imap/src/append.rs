//! `APPEND` (RFC 9051 §6.3.12) and finding messages by header, for drafts,
//! sent copies and imported mail.

use std::time::Duration;

use crate::command::Arg;
use crate::error::ImapError;
use crate::parser::{Code, StatusKind};
use crate::session::{SearchAnswer, Session};
use crate::store_cmds::{refused_for_now, ChangeError};

/// Flags for an appended message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppendFlags {
    /// `\Seen \Draft`: a draft.
    Draft,
    /// `\Seen`: a copy of a sent message.
    Seen,
}

impl AppendFlags {
    fn options(self) -> AppendOptions {
        AppendOptions {
            seen: true,
            draft: self == Self::Draft,
            ..AppendOptions::default()
        }
    }
}

/// What an appended message gets besides its bytes: the four system flags
/// an append may set, and its internal date. Nothing else can be asked
/// for: never `\Deleted`, `\Recent` or a keyword.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct AppendOptions {
    /// `\Seen`.
    pub seen: bool,
    /// `\Answered`.
    pub answered: bool,
    /// `\Flagged`.
    pub flagged: bool,
    /// `\Draft`.
    pub draft: bool,
    /// The internal date, Unix seconds. Left out of the command when
    /// `None`, or when it can't be written as an IMAP `date-time` (before
    /// 1970 or after 9999): the server then uses the time it got it.
    pub internal_date: Option<i64>,
    /// The slowest upload, in bytes a second, to allow for: the session's
    /// command time limit grows by the message's length at that rate for
    /// this `APPEND`, so a large message on a slow link isn't cut off.
    /// `None` keeps the session's limit.
    pub min_upload_rate: Option<u64>,
}

/// Every flag list an append can send, indexed by `seen | answered << 1 |
/// flagged << 2 | draft << 3`. Fixed strings, so no data reaches the
/// command as protocol.
const FLAG_LISTS: [&str; 16] = [
    "()",
    "(\\Seen)",
    "(\\Answered)",
    "(\\Seen \\Answered)",
    "(\\Flagged)",
    "(\\Seen \\Flagged)",
    "(\\Answered \\Flagged)",
    "(\\Seen \\Answered \\Flagged)",
    "(\\Draft)",
    "(\\Seen \\Draft)",
    "(\\Answered \\Draft)",
    "(\\Seen \\Answered \\Draft)",
    "(\\Flagged \\Draft)",
    "(\\Seen \\Flagged \\Draft)",
    "(\\Answered \\Flagged \\Draft)",
    "(\\Seen \\Answered \\Flagged \\Draft)",
];

impl AppendOptions {
    /// The flag list, or `None` for no flags (the list is optional, RFC
    /// 9051 §6.3.12).
    fn flag_list(&self) -> Option<&'static str> {
        let index = usize::from(self.seen)
            | usize::from(self.answered) << 1
            | usize::from(self.flagged) << 2
            | usize::from(self.draft) << 3;
        FLAG_LISTS.get(index).copied().filter(|list| *list != "()")
    }
}

const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

/// Seconds from 1970-01-01 to 10000-01-01: the first time a four-digit
/// `date-year` can't hold.
const YEAR_10000: i64 = 253_402_300_800;

/// `unix` as an IMAP `date-time` (RFC 9051 §9): `DD-Mon-YYYY HH:MM:SS
/// +0000`, UTC, English month names whatever the locale. `None` before
/// 1970 or from the year 10000 on.
pub fn imap_date_time(unix: i64) -> Option<String> {
    if !(0..YEAR_10000).contains(&unix) {
        return None;
    }
    let days = unix.div_euclid(86_400);
    let secs = unix.rem_euclid(86_400);
    // Civil from days (Howard Hinnant), for days >= 0.
    let z = days.checked_add(719_468)?;
    let era = z / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    let name = MONTHS.get(usize::try_from(month - 1).ok()?)?;
    Some(format!(
        "{day:02}-{name}-{year:04} {:02}:{:02}:{:02} +0000",
        secs / 3600,
        secs % 3600 / 60,
        secs % 60
    ))
}

/// Why an `APPEND` didn't store the message. In every case nothing was
/// added, except after [`AppendError::Imap`], where the outcome is unknown.
#[derive(Debug, thiserror::Error)]
pub enum AppendError {
    /// Bigger than the server takes: `[TOOBIG]` (RFC 4469 §4.3) or over its
    /// `APPENDLIMIT` (RFC 7889), checked before sending.
    #[error("the message is too large for the server")]
    TooBig,
    /// The folder isn't there: `[TRYCREATE]` (RFC 9051 §6.3.12) or
    /// `[NONEXISTENT]` (RFC 5530 §3).
    #[error("the folder is gone")]
    NoFolder,
    /// The account is over its storage quota: `[OVERQUOTA]` (RFC 5530 §3).
    #[error("the account is over its quota")]
    OverQuota,
    /// Any other `NO` or `BAD`; `transient` as for [`ChangeError`].
    #[error("the server refused the message")]
    Refused {
        /// Worth trying again later (RFC 5530 §3).
        transient: bool,
    },
    /// The connection or protocol failed, or the message can't be sent
    /// (a NUL byte: [`ImapError::InvalidInput`]).
    #[error(transparent)]
    Imap(#[from] ImapError),
}

/// The `APPENDLIMIT=<n>` capability (RFC 7889 §3), if the server has one
/// that applies to every folder.
fn append_limit(caps: &[String]) -> Option<u64> {
    caps.iter().find_map(|c| {
        let (name, value) = c.split_once('=')?;
        if name.eq_ignore_ascii_case("APPENDLIMIT") {
            value.parse().ok()
        } else {
            None
        }
    })
}

/// Whether `code` is the one named `wanted`.
fn code_is(code: Option<&Code>, wanted: &str) -> bool {
    matches!(code, Some(Code::Other { name, .. }) if name.eq_ignore_ascii_case(wanted))
}

/// The new message's UID from an `[APPENDUID <uidvalidity> <uid>]` code
/// (RFC 4315 §3), if the server sent one.
fn appenduid(code: Option<&Code>) -> Option<u32> {
    match code {
        Some(Code::Other { name, args }) if name.eq_ignore_ascii_case("APPENDUID") => args
            .as_deref()?
            .split_whitespace()
            .nth(1)?
            .parse()
            .ok()
            .filter(|uid| *uid > 0),
        _ => None,
    }
}

/// One search key (RFC 9051 §6.4.4). Values are user text, always sent as
/// strings, never as protocol.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SearchKey {
    /// `TEXT`: anywhere in the header or body.
    Text(String),
    /// `FROM`.
    From(String),
    /// `TO`.
    To(String),
    /// `SUBJECT`.
    Subject(String),
    /// `UNSEEN`.
    Unseen,
    /// `FLAGGED`.
    Flagged,
    /// `KEYWORD <flag>` (RFC 9051 §6.4.4): a static atom only, such as a
    /// colour flag's `$label2` (#262), so no text from outside reaches the
    /// command.
    Keyword(&'static str),
}

/// Adds `keys` to a `SEARCH` command. Values are always sent as strings.
pub(crate) fn push_search_keys<'a>(args: &mut Vec<Arg<'a>>, keys: &'a [SearchKey]) {
    for key in keys {
        match key {
            SearchKey::Text(v) => args.extend([Arg::Raw("TEXT"), Arg::Str(v.as_bytes())]),
            SearchKey::From(v) => args.extend([Arg::Raw("FROM"), Arg::Str(v.as_bytes())]),
            SearchKey::To(v) => args.extend([Arg::Raw("TO"), Arg::Str(v.as_bytes())]),
            SearchKey::Subject(v) => args.extend([Arg::Raw("SUBJECT"), Arg::Str(v.as_bytes())]),
            SearchKey::Unseen => args.push(Arg::Raw("UNSEEN")),
            SearchKey::Flagged => args.push(Arg::Raw("FLAGGED")),
            SearchKey::Keyword(k) => args.extend([Arg::Raw("KEYWORD"), Arg::Raw(k)]),
        }
    }
}

impl Session {
    /// Appends `message` (the raw bytes, CRLF line endings) to the folder
    /// named `raw_name`. Returns the new UID when the server reports it
    /// (UIDPLUS), otherwise `None`. Doesn't need a selected folder.
    pub async fn append(
        &mut self,
        raw_name: &str,
        flags: AppendFlags,
        message: &[u8],
    ) -> Result<Option<u32>, ChangeError> {
        match self.append_with(raw_name, &flags.options(), message).await {
            Ok(uid) => Ok(uid),
            Err(AppendError::Imap(e)) => Err(ChangeError::Imap(e)),
            // Drafts and sent copies have always taken every refusal as
            // final.
            Err(_) => Err(ChangeError::Refused { transient: false }),
        }
    }

    /// Appends `message` (raw bytes, CRLF line endings) to the folder named
    /// `raw_name` with `options`' flags and internal date (RFC 9051
    /// §6.3.12). Returns the new UID when the server reports it (UIDPLUS,
    /// RFC 4315), otherwise `None`. A message over the server's
    /// `APPENDLIMIT` (RFC 7889) isn't sent. Doesn't need a selected folder.
    pub async fn append_with(
        &mut self,
        raw_name: &str,
        options: &AppendOptions,
        message: &[u8],
    ) -> Result<Option<u32>, AppendError> {
        if append_limit(self.capabilities())
            .is_some_and(|limit| u64::try_from(message.len()).map_or(true, |len| len > limit))
        {
            return Err(AppendError::TooBig);
        }
        let date = options.internal_date.and_then(imap_date_time);
        let mut args = vec![Arg::Str(raw_name.as_bytes())];
        args.extend(options.flag_list().map(Arg::Raw));
        // A quoted string: `date-time` is DQUOTE ... DQUOTE (RFC 9051 §9).
        args.extend(date.as_deref().map(|d| Arg::Str(d.as_bytes())));
        args.push(Arg::Literal(message));
        let limit = self.command_timeout;
        if let Some(rate) = options.min_upload_rate.filter(|&r| r > 0) {
            let secs = u64::try_from(message.len()).unwrap_or(u64::MAX) / rate;
            self.command_timeout = limit.saturating_add(Duration::from_secs(secs));
        }
        let done = self.run_command("APPEND", &args).await;
        self.command_timeout = limit;
        let done = done?;
        if done.status == StatusKind::Ok {
            return Ok(appenduid(done.text.code.as_ref()));
        }
        let code = done.text.code.as_ref();
        Err(if code_is(code, "TOOBIG") {
            AppendError::TooBig
        } else if code_is(code, "TRYCREATE") || code_is(code, "NONEXISTENT") {
            AppendError::NoFolder
        } else if code_is(code, "OVERQUOTA") {
            AppendError::OverQuota
        } else {
            AppendError::Refused {
                transient: refused_for_now(&done),
            }
        })
    }

    /// `UID SEARCH HEADER Message-ID <id>` in the selected folder (RFC 9051
    /// §6.4.4): the UIDs of messages with that Message-ID, ascending, or
    /// [`SearchAnswer::Unknown`] when the server sent no answer it had to
    /// send (#1924). `id` is without angle brackets.
    pub async fn uid_search_message_id(&mut self, id: &str) -> Result<SearchAnswer, ChangeError> {
        self.uid_search_message_id_in(id, false).await
    }

    /// [`Session::uid_search_message_id`], only among messages flagged
    /// `\Deleted` when `deleted` is set (the `DELETED` search key, RFC 9051
    /// §6.4.4).
    pub async fn uid_search_message_id_in(
        &mut self,
        id: &str,
        deleted: bool,
    ) -> Result<SearchAnswer, ChangeError> {
        match self
            .search_message_id(id, deleted.then_some("DELETED"))
            .await
        {
            Err(ChangeError::Refused { .. }) => Err(ChangeError::Refused { transient: false }),
            answer => answer,
        }
    }

    /// [`Session::uid_search_message_id`], only among messages not flagged
    /// `\Deleted` (the `UNDELETED` search key, RFC 9051 §6.4.4): the copies
    /// still there, for a move without `MOVE` that looks for its own copy
    /// (#2197 review). A search the server refuses only for now (a `NO` with
    /// a temporary RFC 5530 §3 code) is a transient refusal.
    pub async fn uid_search_live_message_id(
        &mut self,
        id: &str,
    ) -> Result<SearchAnswer, ChangeError> {
        self.search_message_id(id, Some("UNDELETED")).await
    }

    /// `UID SEARCH HEADER Message-ID <id> [key]`; a refusal is transient
    /// when the server refused only for now (RFC 5530 §3).
    async fn search_message_id(
        &mut self,
        id: &str,
        key: Option<&'static str>,
    ) -> Result<SearchAnswer, ChangeError> {
        let value = format!("<{id}>");
        let mut args = vec![
            Arg::Raw("SEARCH"),
            Arg::Raw("HEADER"),
            Arg::Raw("Message-ID"),
            Arg::Str(value.as_bytes()),
        ];
        args.extend(key.map(Arg::Raw));
        let done = self.run_command("UID", &args).await?;
        if done.status != StatusKind::Ok {
            return Err(ChangeError::Refused {
                transient: refused_for_now(&done),
            });
        }
        // `* SEARCH`, or `* ESEARCH` from an IMAP4rev2 server (#1753). The
        // shared rule tells nothing found from no answer (#1924): a rev1
        // server that leaves out an empty `* SEARCH` still reads as nothing
        // found, so replay and the Sent copy don't stall on it.
        Ok(match done.search_answer(self.capabilities(), false) {
            SearchAnswer::Hits(mut uids) => {
                uids.sort_unstable();
                uids.dedup();
                SearchAnswer::Hits(uids)
            }
            SearchAnswer::Unknown => SearchAnswer::Unknown,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn code(args: &str) -> Code {
        Code::Other {
            name: "APPENDUID".into(),
            args: Some(args.into()),
        }
    }

    #[test]
    fn appenduid_is_read_only_when_well_formed() {
        assert_eq!(appenduid(Some(&code("38505 3955"))), Some(3955));
        assert_eq!(appenduid(Some(&code("38505"))), None);
        assert_eq!(appenduid(Some(&code("38505 x"))), None);
        assert_eq!(appenduid(Some(&code("38505 0"))), None);
        assert_eq!(appenduid(None), None);
        let other = Code::Other {
            name: "COPYUID".into(),
            args: Some("1 2 3".into()),
        };
        assert_eq!(appenduid(Some(&other)), None);
    }

    #[test]
    fn date_time_is_fixed_width_utc_with_english_months() {
        assert_eq!(
            imap_date_time(0).as_deref(),
            Some("01-Jan-1970 00:00:00 +0000")
        );
        // 2026-11-24 10:46:51 UTC.
        assert_eq!(
            imap_date_time(1_795_517_211).as_deref(),
            Some("24-Nov-2026 10:46:51 +0000")
        );
        // 2000-02-29, a leap day.
        assert_eq!(
            imap_date_time(951_782_400).as_deref(),
            Some("29-Feb-2000 00:00:00 +0000")
        );
        assert_eq!(
            imap_date_time(YEAR_10000 - 1).as_deref(),
            Some("31-Dec-9999 23:59:59 +0000")
        );
    }

    #[test]
    fn date_time_outside_four_digit_years_is_left_out() {
        assert_eq!(imap_date_time(-1), None);
        assert_eq!(imap_date_time(YEAR_10000), None);
        assert_eq!(imap_date_time(i64::MIN), None);
        assert_eq!(imap_date_time(i64::MAX), None);
    }

    #[test]
    fn date_time_reads_back_as_the_same_time() {
        for unix in [
            0,
            59,
            86_399,
            86_400,
            1_000_000_000,
            1_795_517_211,
            YEAR_10000 - 1,
        ] {
            let text = imap_date_time(unix).unwrap_or_default();
            assert_eq!(crate::parse_internal_date(&text), Some(unix), "{text}");
        }
    }

    #[test]
    fn flag_lists_name_only_the_flags_asked_for() {
        let o = |seen, answered, flagged, draft| AppendOptions {
            seen,
            answered,
            flagged,
            draft,
            internal_date: None,
            min_upload_rate: None,
        };
        assert_eq!(o(false, false, false, false).flag_list(), None);
        assert_eq!(o(true, false, false, false).flag_list(), Some("(\\Seen)"));
        assert_eq!(
            o(true, true, true, false).flag_list(),
            Some("(\\Seen \\Answered \\Flagged)")
        );
        assert_eq!(
            o(false, false, true, true).flag_list(),
            Some("(\\Flagged \\Draft)")
        );
        assert_eq!(
            AppendFlags::Draft.options().flag_list(),
            Some("(\\Seen \\Draft)")
        );
        assert_eq!(AppendFlags::Seen.options().flag_list(), Some("(\\Seen)"));
        // Every list names each flag it holds once, and nothing else.
        for (i, list) in FLAG_LISTS.iter().enumerate() {
            for (bit, flag) in ["\\Seen", "\\Answered", "\\Flagged", "\\Draft"]
                .iter()
                .enumerate()
            {
                assert_eq!(list.contains(flag), i >> bit & 1 == 1, "{list}");
            }
            assert!(!list.contains("Deleted") && !list.contains("Recent"));
        }
    }

    #[test]
    fn append_limit_is_read_from_the_capability() {
        let caps = |c: &[&str]| c.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(
            append_limit(&caps(&["IMAP4rev1", "APPENDLIMIT=1024"])),
            Some(1024)
        );
        assert_eq!(append_limit(&caps(&["appendlimit=7"])), Some(7));
        // Without a value the limit is per folder (RFC 7889 §3): not known here.
        assert_eq!(append_limit(&caps(&["APPENDLIMIT"])), None);
        assert_eq!(append_limit(&caps(&["APPENDLIMIT=x"])), None);
    }
}
