//! `APPEND` (RFC 9051 §6.3.12) and finding messages by header, for drafts
//! and sent copies.

use crate::command::Arg;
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
    fn list(self) -> &'static str {
        match self {
            Self::Draft => "(\\Seen \\Draft)",
            Self::Seen => "(\\Seen)",
        }
    }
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
        let done = self
            .run_command(
                "APPEND",
                &[
                    Arg::Str(raw_name.as_bytes()),
                    Arg::Raw(flags.list()),
                    Arg::Literal(message),
                ],
            )
            .await?;
        if done.status != StatusKind::Ok {
            return Err(ChangeError::Refused { transient: false });
        }
        Ok(appenduid(done.text.code.as_ref()))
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
}
