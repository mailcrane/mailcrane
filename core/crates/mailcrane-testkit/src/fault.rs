use std::sync::Arc;
use std::time::Duration;

use tokio::sync::Notify;

/// A pause the test controls (#655): a server that meets the held command
/// signals [`Hold::reached`], then waits until the test calls
/// [`Hold::release`] before it carries the command out. For races such as
/// an Undo landing while the action is being sent.
#[derive(Debug, Clone, Default)]
pub struct Hold {
    reached: Arc<Notify>,
    released: Arc<Notify>,
}

impl Hold {
    pub fn new() -> Self {
        Self::default()
    }

    /// Waits until the server has met the held command.
    pub async fn reached(&self) {
        self.reached.notified().await;
    }

    /// Lets the server carry the held command out.
    pub fn release(&self) {
        self.released.notify_one();
    }

    pub(crate) async fn hold(&self) {
        self.reached.notify_one();
        self.released.notified().await;
    }
}

/// The same hold, whichever clone.
impl PartialEq for Hold {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.reached, &other.reached)
    }
}

impl Eq for Hold {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Fault {
    DropAfterCommands(usize),
    /// IMAP: the first command (on any connection) whose line contains this
    /// text, ignoring case, is carried out, then the connection closes
    /// without the reply, as if it dropped just then. Only once per server,
    /// so a retry works.
    DropAfterCommandOnce(String),
    /// IMAP: the first command (on any connection) whose line contains this
    /// text, ignoring case, is answered with bytes that aren't IMAP instead
    /// of its reply, and not carried out. Only once per server.
    MalformedReplyOnce(String),
    /// IMAP: the first `UID SEARCH` (on any connection) whose line contains
    /// this text, ignoring case, gets only its tagged `OK`: no `* SEARCH`
    /// and no `* ESEARCH` (#1923). Only once per server, so a retry works.
    SearchWithoutAnswerOnce(String),
    /// IMAP: after each of the server's first `times` APPENDs that store a
    /// message, the next `UID SEARCH` on that same connection whose line
    /// contains `text`, ignoring case, gets only its tagged `OK`, as
    /// [`Fault::SearchWithoutAnswerOnce`] (#2484). It is the search a client
    /// without UIDPLUS sends to find the copy it just stored: a search
    /// before the APPEND, or on another connection, is answered.
    SearchWithoutAnswerAfterAppend {
        text: String,
        times: usize,
    },
    /// IMAP: the first `UID SEARCH` (on any connection) whose line contains
    /// this text, ignoring case, gets an `* ESEARCH` for its tag that can't
    /// be read (`UID ALL 3:`), then its tagged `OK` (#1923). Only once per
    /// server, so a retry works.
    EsearchUnreadableOnce(String),
    /// IMAP: the first SELECT or EXAMINE (on any connection) that succeeds
    /// reports `* <text> EXISTS` in place of the real count; `None` leaves
    /// the EXISTS line out. The mailbox itself is unchanged. Only once per
    /// server (#1496).
    SelectExistsOnce(Option<String>),
    /// IMAP: the first SELECT or EXAMINE (on any connection) that succeeds
    /// reports `* OK [UIDNEXT <n>]` in place of the real one, as a server
    /// that lowers it once. The mailbox itself is unchanged. Only once per
    /// server (#2516 review).
    SelectUidnextOnce(u32),
    /// IMAP: the first successful SELECT or EXAMINE (on any connection) that
    /// closes the folder selected before, the same one or another, and so
    /// starts with `* OK [CLOSED]` (QRESYNC enabled, RFC 7162 §3.2.11),
    /// sends these raw lines (each ending in CRLF) before that `[CLOSED]`, as
    /// a server's still-pending answers for the folder being closed. The
    /// mailbox itself is unchanged. Only once per server; several of them
    /// (with different lines) fire in the order given, one per closing
    /// SELECT (#1624).
    BeforeClosedOnce(String),
    /// IMAP: the first successful SELECT or EXAMINE (on any connection) with
    /// QRESYNC parameters (RFC 7162 §3.2.5) sends these raw lines (each
    /// ending in CRLF) as part of the folder's own answer, just before the
    /// tagged `OK`, as a server whose QRESYNC answer holds a line the client
    /// can't read (#3193). The mailbox itself is unchanged. Only once per
    /// server.
    QresyncSelectLinesOnce(String),
    /// IMAP: LOGOUT is answered with the untagged `* BYE` only (RFC 9051
    /// §6.1.3), and the connection then closes before the tagged `OK` (#1625).
    CloseAfterLogoutBye,
    /// IMAP: the first command (on any connection) whose line contains
    /// `text`, ignoring case, is carried out as usual, but extra untagged
    /// responses come before the usual reply, so the answer holds `count`
    /// untagged responses in all. They are `* OK` lines, or with `flags`
    /// above 0, `* 1 FETCH (FLAGS (...))` lines with that many keywords
    /// each, to pass a per-command item cap with fewer responses. Only for
    /// commands whose reply has no literals: every line of the usual reply
    /// that starts with `* ` counts as a response, so message bytes would
    /// be miscounted. It runs after [`Fault::HoldOnce`] and [`Fault::Delay`],
    /// and before the other drop checks: with [`Fault::DropAfterCommandOnce`]
    /// on the same command, the extra responses are sent, then the
    /// connection closes (with [`Fault::DropMidResponse`], after half the
    /// usual reply).
    /// A fault that answers the command instead ([`Fault::RefuseCommand`],
    /// [`Fault::MalformedReplyOnce`]) keeps it from firing. Only once per
    /// server (#1510).
    FloodBeforeTaggedOnce {
        text: String,
        count: usize,
        flags: usize,
    },
    /// IMAP: the first command whose line contains `text`, ignoring case;
    /// JMAP: the first API request whose body contains `text`, or the first
    /// authorised session or download request whose path contains it (such
    /// as `/.well-known/jmap`, a login, or `/download/`). The server
    /// waits on `hold` (see [`Hold`]), then carries it out as usual. Only
    /// once per server.
    HoldOnce {
        text: String,
        hold: Hold,
    },
    /// IMAP: the reply to the first command (on any connection) whose line
    /// contains `text`, ignoring case, is sent `chunk` bytes at a time with
    /// a pause of `every` before each: a server slow but still sending
    /// (#2340). Only once per server.
    TrickleOnce {
        text: String,
        chunk: usize,
        every: Duration,
    },
    /// IMAP: every command whose line contains `text`, ignoring case, is
    /// answered `NO` (a permanent refusal) and not carried out; with a
    /// `folder`, only while that folder is selected.
    RefuseCommand {
        folder: Option<String>,
        text: String,
    },
    /// IMAP: every command whose line contains `text`, ignoring case, is
    /// answered `NO [<code>] ...` with this RFC 5530 response code
    /// (`UNAVAILABLE`, `INUSE`, `NONEXISTENT`, ...) and not carried out.
    RefuseCommandWithCode {
        text: String,
        code: String,
    },
    DropMidResponse,
    /// SMTP only: close the connection right after `354`, before the message ends.
    DropMidData,
    /// SMTP only: read the whole message, record it as received, then close
    /// the connection without the reply, as if the `250` after the end of
    /// DATA were lost (#1940).
    DropAfterData,
    /// SMTP only: answer `RCPT TO` for exactly this address with `550`.
    RejectRecipient(String),
    Delay(Duration),
    /// IMAP only: every `FETCH` or `UID FETCH` whose items ask for message
    /// bytes beyond the header (`BODY[...]`, `BODY.PEEK[...]`, `BINARY[...]`,
    /// `BINARY.PEEK[...]` with a section that isn't `HEADER...`, or `RFC822`,
    /// `RFC822.TEXT`) is answered after this pause, one pause per command
    /// (#3002). Header and flag fetches are not held, so a folder still lists
    /// at full speed while a client's text download runs slow enough to be
    /// seen. dev-mail's `--fetch-body-delay-ms` turns it on.
    DelayBodyFetch(Duration),
    MalformedResponse,
    RejectLogin,
    /// IMAP only: refuse the login with this RFC 5530 response code, as
    /// `NO [<code>] ...` (`AUTHENTICATIONFAILED`, `UNAVAILABLE`, …).
    RejectLoginWith(String),
    /// IMAP only: refuse the login as `NO [ALERT] <text>`, as Gmail does for
    /// an app password (no RFC 5530 code, #885).
    RejectLoginWithAlert(String),
    TempFailure,
    PermFailure,
    NoStartTls,
    /// JMAP only: refuse the first this many `EmailSubmission/set` creates
    /// with `forbiddenToSend` (RFC 8621 §7.5), after any `Email/import` in
    /// the same request has succeeded.
    RefuseSubmissions(usize),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Quirk {
    GmailLabels,
    NoCondstore,
    NoQresync,
    NoIdle,
    NoMove,
    NoUidplus,
    NoSpecialUse,
    /// SMTP: advertise `FUTURERELEASE 604800 …` (RFC 4865) and accept
    /// `HOLDUNTIL` on `MAIL FROM`.
    FutureRelease,
    /// IMAP: `PERMANENTFLAGS` without `\*`, so custom keywords don't stick.
    NoCustomKeywords,
    /// IMAP: the `SELECT` and `EXAMINE` answer sends a `* FLAGS` line of
    /// about 94 KiB (8,000 keywords of 12 bytes), over the 64 KiB line cap (#1795).
    HugeFlagsLine,
    /// IMAP: `PERMANENTFLAGS` without `\*`, but a new keyword is kept and
    /// read back for the rest of the session (RFC 9051 §7.1). A test drops it
    /// on the server ([`crate::Mailbox::store_flag`]) to end that session.
    SessionOnlyKeywords,
    /// JMAP: only a Bearer token signs in (RFC 6750), as at Fastmail
    /// (#1194). Basic is refused with 401 and `WWW-Authenticate: Bearer`.
    /// With [`crate::FakeJmapBuilder::token`], only that token is accepted.
    BearerOnly,
    /// JMAP: a 401 offers both schemes, `WWW-Authenticate: Basic
    /// realm="jmap", Bearer realm="jmap"` (RFC 9110 §11.6.1): passwords and
    /// API tokens both sign in (#1194 self-review).
    BearerBesideBasic,
    /// JMAP: an `Email/query` with an `anchor` fails with
    /// `invalidArguments`, as a server that doesn't take one might answer
    /// (#2554 review).
    JmapNoAnchor,
    /// JMAP: an `Email/query` with an `anchor` fails with
    /// `serverUnavailable`, a server error to try again later (RFC 8620
    /// §3.6.2; #2554 self-review).
    JmapAnchorUnavailable,
    /// IMAP: answer `UID SEARCH` as an IMAP4rev2 server does, with
    /// `* ESEARCH (TAG "<tag>") UID [ALL <uids>]` in place of `* SEARCH`
    /// (RFC 9051 §6.4.4, §7.3.4; #1753).
    Esearch,
    /// IMAP: answer `UID SEARCH` with an `* ESEARCH` for another command's
    /// tag only, so the command itself gets no answer (#1922 review).
    EsearchOtherTag,
    /// IMAP: `UID SEARCH` gets only its tagged `OK`, as a server that leaves
    /// out an empty `* SEARCH` does, matches or not (#1923, #1924).
    SearchWithoutAnswer,
    /// IMAP: `UID SEARCH` gets an `* ESEARCH` for its tag that can't be read
    /// (`UID ALL 3:`), then its tagged `OK` (#1923, #1924).
    EsearchUnreadable,
    /// IMAP: every `UID SEARCH` gets `* SEARCH` with no hits, then its
    /// tagged `OK`, even for a window of messages that exist: a broken
    /// answer (RFC 3501 §6.4.4, §7.3.1; #2681).
    SearchAnswersEmpty,
    /// IMAP: `CAPABILITY` lists `IMAP4rev2` without `IMAP4rev1`, so the
    /// server has to answer every `SEARCH` (RFC 9051 §6.4.4; #1924).
    Imap4Rev2Only,
    /// IMAP: every `BODY[<part>]` fetch is answered `NIL`, as a server that
    /// can't read the part does (#2071 review).
    PartBodyNil,
    /// IMAP: `APPEND` stores other bytes than it was sent, as servers that
    /// add or rewrite headers do (#2227): an `X-Server-Seen: yes` header goes
    /// first, `Date` gets a fixed value, and `Subject` is folded again before
    /// every word (RFC 5322 §2.2.3). The body is kept as sent. Every folder.
    RewriteOnAppend,
    /// IMAP: `APPEND` stores the body in another transfer encoding than it
    /// was sent in (#2515): a quoted-printable text part is stored decoded as
    /// `8bit`, so the bytes differ, and no header hash matches, while the
    /// decoded content is the same. Every folder.
    RewriteBodyOnAppend,
}
