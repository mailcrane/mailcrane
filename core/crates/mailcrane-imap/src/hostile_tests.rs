//! A hostile or odd server (#1285, #1286, #1287). The server's output is
//! scripted in advance, since the tags are known (`A0001`, `A0002`, ...);
//! large literals are generated as they are read, and the bytes the session
//! read are counted, so a test can tell what was buffered, and what the
//! session wrote is recorded, so a test can tell what was sent (#1511).

use crate::command::Arg;
use crate::connection::Connection;
use crate::parser::{Limits, Response, StatusKind, Untagged};
use crate::{ImapError, Session, PREFETCH_MAX_OCTETS};
use std::collections::VecDeque;
use std::io;
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::{Duration, Instant};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};

enum Part {
    /// These bytes, read from the offset.
    Bytes(Vec<u8>, usize),
    /// This many copies of this filler byte.
    Fill(u8, usize),
}

/// The server's whole output, then end of stream. What the client writes is
/// accepted and recorded in `written`.
struct Script {
    parts: VecDeque<Part>,
    read: Arc<AtomicUsize>,
    written: Arc<Mutex<Vec<u8>>>,
}

impl Script {
    fn new() -> Self {
        Self {
            parts: VecDeque::new(),
            read: Arc::new(AtomicUsize::new(0)),
            written: Arc::new(Mutex::new(Vec::new())),
        }
    }

    fn text(mut self, text: &str) -> Self {
        self.parts
            .push_back(Part::Bytes(text.as_bytes().to_vec(), 0));
        self
    }

    fn fill(self, len: usize) -> Self {
        self.fill_with(b'x', len)
    }

    /// `len` copies of `byte`, generated as they are read.
    fn fill_with(mut self, byte: u8, len: usize) -> Self {
        self.parts.push_back(Part::Fill(byte, len));
        self
    }

    /// `* <uid> FETCH (UID <uid> <item> {len}` + `len` bytes + `)`.
    fn literal(self, uid: u32, item: &str, len: usize) -> Self {
        self.text(&format!("* {uid} FETCH (UID {uid} {item} {{{len}}}\r\n"))
            .fill(len)
            .text(")\r\n")
    }

    /// The session over this script, and the count of bytes it read.
    fn session(self) -> (Session, Arc<AtomicUsize>) {
        self.session_with(Limits::default())
    }

    /// [`Script::session`] with these limits.
    fn session_with(self, limits: Limits) -> (Session, Arc<AtomicUsize>) {
        let read = Arc::clone(&self.read);
        let session = Session::from_io_with_limits(
            Box::new(self),
            &["IMAP4rev1"],
            Duration::from_secs(60),
            limits,
        );
        (session, read)
    }

    /// The session over this script with these capabilities and command
    /// timeout, and what it writes.
    fn session_as(self, caps: &[&str], timeout: Duration) -> (Session, Arc<Mutex<Vec<u8>>>) {
        let written = Arc::clone(&self.written);
        let session =
            Session::from_io_with_limits(Box::new(self), caps, timeout, Limits::default());
        (session, written)
    }
}

const FILLER_LEN: usize = 8192;

impl AsyncRead for Script {
    fn poll_read(
        self: Pin<&mut Self>,
        _cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        while let Some(part) = this.parts.front_mut() {
            let n = match part {
                Part::Bytes(bytes, at) => {
                    let rest = bytes.get(*at..).unwrap_or_default();
                    let n = rest.len().min(buf.remaining());
                    buf.put_slice(rest.get(..n).unwrap_or_default());
                    *at += n;
                    n
                }
                Part::Fill(byte, left) => {
                    let n = (*left).min(buf.remaining()).min(FILLER_LEN);
                    buf.put_slice([*byte; FILLER_LEN].get(..n).unwrap_or_default());
                    *left -= n;
                    n
                }
            };
            if n == 0 {
                this.parts.pop_front();
                continue;
            }
            this.read.fetch_add(n, Ordering::Relaxed);
            return Poll::Ready(Ok(()));
        }
        Poll::Ready(Ok(()))
    }
}

impl AsyncWrite for Script {
    fn poll_write(
        self: Pin<&mut Self>,
        _cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        if let Ok(mut written) = self.written.lock() {
            written.extend_from_slice(buf);
        }
        Poll::Ready(Ok(buf.len()))
    }

    fn poll_flush(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }

    fn poll_shutdown(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }
}

/// `UID SEARCH ALL`: a read-only command, so an answer over a limit that
/// was read past keeps the session (#1512).
async fn search(session: &mut Session) -> Result<(), ImapError> {
    session
        .run_command("UID", &[Arg::Raw("SEARCH"), Arg::Raw("ALL")])
        .await
        .map(|_| ())
}

// ---- #1286: a byte budget per command ----------------------------------

#[tokio::test]
async fn whole_bodies_past_the_command_budget_fail_and_the_rest_is_read_past() {
    let limits = Limits::default();
    let mut script = Script::new();
    for _ in 0..3 {
        script = script.literal(1, "BODY[]", limits.max_literal);
    }
    let (mut session, read) = script
        .text("A0001 OK done\r\n")
        .text("A0002 OK done\r\n")
        .session();
    assert!(matches!(
        session.uid_fetch_flags(1, 10, None).await,
        Err(ImapError::ResponseTooLarge)
    ));
    // The second body is refused as soon as its size is announced; it and
    // the third are read past, not buffered, up to the tagged reply
    // (#1285 review), so the session is in step for the next command.
    assert!(read.load(Ordering::Relaxed) > 3 * limits.max_literal);
    assert!(!session.is_poisoned(), "the rest was read past");
    session.noop().await.expect("the next command runs");
}

#[tokio::test]
async fn unsolicited_bodies_count_against_the_budget() {
    let limits = Limits::default();
    // Four literals of 40 MiB, each under `max_literal`, sent to a
    // flags-only fetch: the fourth goes over the 128 MiB budget.
    let len = 40 * 1024 * 1024;
    assert!(len < limits.max_literal && 4 * len > limits.max_command_bytes);
    assert!(3 * len + 3 * limits.max_line < limits.max_command_bytes);
    let mut script = Script::new();
    for uid in 1..=4 {
        script = script.literal(uid, "BODY[]", len);
    }
    let (mut session, _) = script
        .text("A0001 OK done\r\n")
        .text("A0002 OK done\r\n")
        .session();
    assert!(matches!(
        session.uid_fetch_flags(1, 10, None).await,
        Err(ImapError::ResponseTooLarge)
    ));
    assert!(!session.is_poisoned());
    session.noop().await.expect("the next command runs");
}

#[tokio::test]
async fn an_answer_over_the_budget_that_never_ends_poisons_the_session() {
    let limits = Limits {
        max_literal: 1024,
        ..Limits::default()
    };
    // A literal over the cap, then the connection closes: there is no
    // tagged reply to read up to.
    let (mut session, _) = Script::new()
        .literal(1, "BODY[]", 4096)
        .session_with(limits);
    assert!(matches!(
        session.noop().await,
        Err(ImapError::ResponseTooLarge)
    ));
    assert!(session.is_poisoned());
    // Nothing more is sent on it (#1285 review).
    assert!(matches!(
        session.noop().await,
        Err(ImapError::ConnectionClosed)
    ));
}

#[tokio::test]
async fn one_large_message_still_fits_the_budget() {
    let len = 60 * 1024 * 1024;
    let (mut session, _) = Script::new()
        .literal(1, "BODY[]", len)
        .text("A0001 OK done\r\n")
        .session();
    let body = session.uid_fetch_body(1).await.expect("fetched");
    assert_eq!(body.map(|b| b.len()), Some(len));
    assert!(!session.is_poisoned());
}

#[tokio::test]
async fn many_small_responses_add_up_to_the_budget() {
    let limits = Limits::default();
    // 2 KiB lines: the budget runs out after about 65,536, well before the
    // cap of 100,000 responses.
    let line = format!("* OK {}\r\n", "a".repeat(2048 - 7));
    assert_eq!(line.len(), 2048);
    let count = limits.max_command_bytes / line.len() + 1;
    assert!(count < 100_000);
    let mut script = Script::new();
    script
        .parts
        .push_back(Part::Bytes(line.repeat(count).into_bytes(), 0));
    let (mut session, _) = script.text("A0001 OK done\r\n").session();
    assert!(matches!(
        session.noop().await,
        Err(ImapError::ResponseTooLarge)
    ));
}

// ---- #2094: the text an untagged line keeps counts toward the total ----

/// `count` lines of `prefix`, `len` copies of `byte` and `suffix`, then the
/// tagged OK for the command under test and one for the next.
fn long_lines(prefix: &str, byte: u8, len: usize, suffix: &str, count: usize) -> Script {
    let mut script = Script::new();
    for _ in 0..count {
        script = script
            .text(prefix)
            .fill_with(byte, len)
            .text(&format!("{suffix}\r\n"));
    }
    script.text("A0001 OK done\r\n").text("A0002 OK done\r\n")
}

/// 2,000 lines of about 65,000 bytes: under both the line cap and the
/// 128 MiB byte budget, so only the count of what they keep can stop them.
const LONG_LINES: usize = 2_000;
const LONG_TEXT: usize = 65_000;

/// The command under test failed with `ResponseTooLarge`, the rest was
/// read past, and the next command runs. Read-only commands such as
/// [`search`] keep the session (#1512).
async fn refused_then_next_runs(mut session: Session, result: Result<(), ImapError>) {
    assert!(
        matches!(result, Err(ImapError::ResponseTooLarge)),
        "{result:?}"
    );
    assert!(!session.is_poisoned());
    session.noop().await.expect("the next command runs");
}

#[tokio::test]
async fn many_untagged_no_lines_with_invalid_utf8_are_counted_by_what_they_keep() {
    // Each `0xFF` is kept as U+FFFD, 3 bytes: about 195,000 bytes a line,
    // 390 MB in all from 130 MB read, each line counted as 1 item before.
    let limits = Limits::default();
    let line = "* NO ".len() + LONG_TEXT + 2;
    assert!(line <= limits.max_line);
    assert!(LONG_LINES * line < limits.max_command_bytes);
    let (mut session, _) = long_lines("* NO ", 0xFF, LONG_TEXT, "", LONG_LINES).session();
    assert!(matches!(
        session.noop().await,
        Err(ImapError::ResponseTooLarge)
    ));
    // A read-only command keeps the session.
    let (mut session, _) = long_lines("* NO ", 0xFF, LONG_TEXT, "", LONG_LINES).session();
    let result = search(&mut session).await;
    refused_then_next_runs(session, result).await;
}

#[tokio::test]
async fn many_untagged_ok_lines_with_ascii_text_are_counted_by_what_they_keep() {
    // Valid text is kept 1:1: 130 MB held, each line counted as 1 item
    // before.
    let (mut session, _) = long_lines("* OK ", b'a', LONG_TEXT, "", LONG_LINES).session();
    let result = search(&mut session).await;
    refused_then_next_runs(session, result).await;
}

#[tokio::test]
async fn untagged_response_code_arguments_are_counted_by_what_they_keep() {
    // `[FOO <args>]`: the args are kept lossily too, so 3 bytes for each
    // `0xFF`. `[ALERT <args>]` is the same code path.
    for prefix in ["* NO [FOO ", "* OK [ALERT "] {
        let (mut session, _) = long_lines(prefix, 0xFF, LONG_TEXT, "] x", LONG_LINES).session();
        let result = search(&mut session).await;
        refused_then_next_runs(session, result).await;
    }
}

#[tokio::test]
async fn unknown_untagged_names_are_counted_by_what_they_keep() {
    // `* AAAA..`: an unknown response keeps its name, an atom up to a line
    // long.
    let (mut session, _) = long_lines("* ", b'A', LONG_TEXT, "", LONG_LINES).session();
    let result = search(&mut session).await;
    refused_then_next_runs(session, result).await;
}

#[tokio::test]
async fn esearch_tags_are_counted_by_what_they_keep() {
    // Another command's ESEARCH keeps its `(TAG ..)` string, up to a line
    // long.
    let (mut session, _) = long_lines(
        "* ESEARCH (TAG \"",
        b'a',
        LONG_TEXT,
        "\") UID ALL 1",
        LONG_LINES,
    )
    .session();
    let result = search(&mut session).await;
    refused_then_next_runs(session, result).await;
}

#[tokio::test]
async fn a_long_invalid_utf8_bye_keeps_nothing() {
    // `* BYE` ends the command before its text is kept, and the error holds
    // no text.
    let limits = Limits::default();
    let len = limits.max_line - "* BYE ".len() - 2;
    let (mut session, _) = long_lines("* BYE ", 0xFF, len, "", 1).session();
    assert!(matches!(session.noop().await, Err(ImapError::ServerBye)));
}

#[tokio::test]
async fn real_answers_with_a_few_long_status_lines_fit() {
    // 1,000 FETCH answers and a handful of long `* OK` lines, as a server
    // that chats during a sync might send.
    let mut text = String::new();
    for uid in 1..=1_000 {
        text.push_str(&format!(
            "* {uid} FETCH (UID {uid} FLAGS (\\Seen \\Answered))\r\n"
        ));
    }
    let mut script = Script::new().text(&text);
    for _ in 0..5 {
        script = script.text("* OK ").fill(LONG_TEXT).text("\r\n");
    }
    let (mut session, _) = script.text("A0001 OK done\r\n").session();
    session.noop().await.expect("fits");
}

// ---- #2097: the text a FETCH keeps counts toward the total -------------

/// 60,000,000 bytes: under `max_literal` (64 MiB), and two fit the 128 MiB
/// byte budget.
const BIG_LITERAL: usize = 60_000_000;

/// Two FETCH responses, each `* n FETCH (UID n <before>{len}` + `len` copies
/// of `byte` + `<after>)`, then the tagged OK for the command under test and
/// one for the next.
fn two_fetches(before: &str, byte: u8, len: usize, after: &str) -> Script {
    let limits = Limits::default();
    assert!(len < limits.max_literal);
    assert!(2 * (len + 2 * limits.max_line) < limits.max_command_bytes);
    let mut script = Script::new();
    for uid in 1..=2 {
        script = script
            .text(&format!("* {uid} FETCH (UID {uid} {before}{{{len}}}\r\n"))
            .fill_with(byte, len)
            .text(&format!("{after})\r\n"));
    }
    script.text("A0001 OK done\r\n").text("A0002 OK done\r\n")
}

async fn fetch_flags(session: &mut Session) -> Result<(), ImapError> {
    session.uid_fetch_flags(1, 10, None).await.map(|_| ())
}

#[tokio::test]
async fn fetch_flags_with_invalid_utf8_are_counted_by_what_they_keep() {
    // Each `0xFF` is kept as U+FFFD, 3 bytes: 360 MB kept from 120 MB read,
    // counted as 2 flags before.
    let (mut session, _) = two_fetches("FLAGS (", 0xFF, BIG_LITERAL, ")").session();
    let result = fetch_flags(&mut session).await;
    refused_then_next_runs(session, result).await;
}

#[tokio::test]
async fn fetch_flags_with_ascii_text_are_counted_by_what_they_keep() {
    // Kept 1:1, so it takes more than the 125 MB `MAX_COMMAND_ITEMS`
    // allows: 2 x 63 MB is 2.52 M items, still under the byte budget.
    let (mut session, _) = two_fetches("FLAGS (", b'a', 63_000_000, ")").session();
    let result = fetch_flags(&mut session).await;
    refused_then_next_runs(session, result).await;
}

#[tokio::test]
async fn fetch_internal_dates_with_invalid_utf8_are_counted_by_what_they_keep() {
    // Counted as nothing before.
    let (mut session, _) = two_fetches("INTERNALDATE ", 0xFF, BIG_LITERAL, "").session();
    let result = fetch_flags(&mut session).await;
    refused_then_next_runs(session, result).await;
}

#[tokio::test]
async fn fetch_envelope_text_is_kept_as_read_and_fits() {
    // ENVELOPE strings are kept as the bytes sent, 1:1 with what was read,
    // so the byte budget alone bounds them: two 60 MB subjects fit (#2097).
    let (mut session, _) = two_fetches(
        "ENVELOPE (NIL ",
        b'a',
        BIG_LITERAL,
        " NIL NIL NIL NIL NIL NIL NIL NIL)",
    )
    .session();
    session.noop().await.expect("fits");
}

#[tokio::test]
async fn two_bodies_at_the_budget_fit_and_one_byte_more_does_not() {
    // The budget is at least one whole response (`max_literal` and a line
    // either side), so two bodies are needed to reach it.
    let limits = Limits {
        max_line: 128,
        max_literal: 1024,
        max_command_bytes: 2048,
    };
    let reply = "A0001 OK done\r\n";
    let frame = |uid: u32, len: usize| {
        format!("* {uid} FETCH (UID {uid} BODY[] {{{len}}}\r\n)\r\n").len() + len
    };
    let first = 1000;
    let total = |len: usize| frame(1, first) + frame(2, len) + reply.len();
    for (extra, ok) in [(0usize, true), (1, false)] {
        // Everything the command reads, the reply included, is the budget.
        let want = limits.max_command_bytes + extra;
        let len = (1..limits.max_literal)
            .find(|&len| total(len) == want)
            .expect("a length that adds up");
        let script = Script::new()
            .literal(1, "BODY[]", first)
            .literal(2, "BODY[]", len)
            .text(reply);
        let mut conn = Connection::new(Box::new(script), limits);
        conn.begin_command();
        let mut result = Ok(());
        for _ in 0..3 {
            if let Err(e) = conn.read_response().await {
                result = Err(e);
                break;
            }
        }
        assert_eq!(result.is_ok(), ok, "extra {extra}: {result:?}");
    }
}

#[test]
fn the_budget_follows_a_raised_literal_limit() {
    // #1286 review: a session that allows larger literals can still read
    // one whole response at that size.
    let limits = Limits {
        max_line: 1024,
        max_literal: 512 * 1024 * 1024,
        ..Limits::default()
    };
    let mut conn = Connection::new(Box::new(Script::new()), limits);
    conn.begin_command();
    assert_eq!(conn.budget_left(), Some(512 * 1024 * 1024 + 2 * 1024));
}

// ---- #1286: literal caps for commands that know their size ------------

#[tokio::test]
async fn a_prefetch_answered_with_a_larger_body_skips_the_batch_before_buffering_it() {
    let len = usize::try_from(PREFETCH_MAX_OCTETS).expect("fits") * 2;
    let small = 100;
    let (mut session, read) = Script::new()
        .literal(1, &format!("RFC822.SIZE {small} BODY[]<0>"), small)
        .literal(2, &format!("RFC822.SIZE {len} BODY[]<0>"), len)
        .text("A0001 OK done\r\n")
        .text("A0002 OK done\r\n")
        .session();
    // The batch comes back empty (so the caller marks it tried and doesn't
    // loop on it). The large body is read past, not buffered, so the
    // session goes on (#1285 review).
    let bodies = session
        .uid_fetch_complete_bodies(&[1, 2])
        .await
        .expect("skipped, not failed");
    assert!(bodies.is_empty());
    assert!(!session.is_poisoned());
    assert!(read.load(Ordering::Relaxed) > len);
    session.noop().await.expect("the next command runs");
}

#[tokio::test]
async fn a_prefetch_of_twenty_whole_bodies_succeeds_and_its_cap_ends_with_it() {
    let len = usize::try_from(PREFETCH_MAX_OCTETS).expect("fits");
    let mut script = Script::new();
    for uid in 1..=20 {
        script = script.literal(uid, &format!("RFC822.SIZE {len} BODY[]<0>"), len);
    }
    // A refused prefetch, then a large message on the same session: the
    // cap applied to the prefetch only.
    let big = 3 * len;
    let (mut session, _) = script
        .text("A0001 OK done\r\n")
        .text("A0002 NO not now\r\n")
        .literal(1, "BODY[]", big)
        .text("A0003 OK done\r\n")
        .session();
    let uids: Vec<u32> = (1..=20).collect();
    let bodies = session
        .uid_fetch_complete_bodies(&uids)
        .await
        .expect("fetched");
    assert_eq!(bodies.len(), 20);
    assert!(matches!(
        session.uid_fetch_complete_bodies(&[1]).await,
        Err(ImapError::CommandFailed)
    ));
    let body = session.uid_fetch_body(1).await.expect("fetched");
    assert_eq!(body.map(|b| b.len()), Some(big));
}

#[tokio::test]
async fn a_header_fetch_keeps_a_header_literal_of_several_mib() {
    // Anyone can send a message with a 4 MiB Subject; the batch it is in
    // must still sync (the command budget bounds the answer, not a cap).
    let len = 4 * 1024 * 1024;
    let (mut session, _) = Script::new()
        .literal(1, "BODY[HEADER]", len)
        .text("A0001 OK done\r\n")
        .session();
    session.uid_fetch_headers(&[1]).await.expect("fetched");
    assert!(!session.is_poisoned());
}

#[tokio::test]
async fn a_header_batch_over_the_budget_is_fetched_in_halves() {
    // #1285 review: a batch whose answer is over the command budget is
    // asked for again in halves, and a message whose headers alone are
    // over the limit is skipped, so the folder gets past the batch.
    let mib = 1024 * 1024;
    let limits = Limits {
        max_line: 1024,
        max_literal: mib,
        max_command_bytes: mib * 5 / 2,
    };
    let item = "BODY[HEADER]";
    // Message 4's headers are over the literal limit; two of the others
    // fit a command, three don't.
    let answer = |script: Script, uids: &[u32], tag: &str| {
        let mut script = script;
        for &uid in uids {
            let len = if uid == 4 { 2 * mib } else { mib };
            script = script.literal(uid, item, len);
        }
        script.text(&format!("{tag} OK done\r\n"))
    };
    let script = answer(Script::new(), &[1, 2, 3, 4], "A0001");
    let script = answer(script, &[1, 2], "A0002");
    let script = answer(script, &[3, 4], "A0003");
    let script = answer(script, &[3], "A0004");
    let script = answer(script, &[4], "A0005");
    let (mut session, _) = script.text("A0006 OK done\r\n").session_with(limits);
    let got = session
        .uid_fetch_headers(&[1, 2, 3, 4])
        .await
        .expect("fetched");
    let uids: Vec<Option<u32>> = got.messages.iter().map(|m| m.uid).collect();
    assert_eq!(uids, [Some(1), Some(2), Some(3)]);
    assert_eq!(got.skipped, [Some(4)]);
    assert!(!session.is_poisoned());
    session.noop().await.expect("the next command runs");
}

/// UID 2's answer: an ENVELOPE with 2,500 `To` addresses on one line of
/// about 76 KiB (#1751).
const OVER_CAP_ENVELOPE: &str =
    include_str!("../../../../tests/fixtures/imap/fetch-envelope-over-line-cap.imap");

#[tokio::test]
async fn a_header_line_over_the_line_cap_skips_only_its_message() {
    // #1751: UID 2's ENVELOPE lists 2,500 `To` addresses on one line of
    // about 76 KiB, over the 64 KiB line cap but valid (RFC 9051 §9). The
    // batch is halved like an answer over the budget, UID 2 is skipped,
    // and UIDs 1 and 3 and the session survive.
    let small = |uid: u32| {
        format!(
            "* {uid} FETCH (UID {uid} ENVELOPE (NIL \"Hi\" NIL NIL NIL NIL NIL NIL NIL NIL))\r\n"
        )
    };
    let long = OVER_CAP_ENVELOPE;
    assert!(long.len() > Limits::default().max_line);
    // [1,2,3] fails; then [1], [2,3] (fails), [2] (fails, skipped), [3].
    let (mut session, _) = Script::new()
        .text(&small(1))
        .text(long)
        .text(&small(3))
        .text("A0001 OK done\r\n")
        .text(&small(1))
        .text("A0002 OK done\r\n")
        .text(long)
        .text(&small(3))
        .text("A0003 OK done\r\n")
        .text(long)
        .text("A0004 OK done\r\n")
        .text(&small(3))
        .text("A0005 OK done\r\n")
        .text("A0006 OK done\r\n")
        .session();
    let got = session
        .uid_fetch_headers(&[1, 2, 3])
        .await
        .expect("fetched");
    let uids: Vec<Option<u32>> = got.messages.iter().map(|m| m.uid).collect();
    assert_eq!(uids, [Some(1), Some(3)]);
    assert_eq!(got.skipped, [Some(2)]);
    assert!(!session.is_poisoned());
    session.noop().await.expect("the next command runs");
}

#[tokio::test]
async fn a_long_header_line_ending_in_a_literal_is_read_past_whole() {
    // #1751: the over-long line ends in `{n}`, so the literal and the line
    // after it belong to the same response and are read past too; the
    // `A0001` inside the literal isn't taken as the tagged reply.
    let limits = Limits {
        max_line: 1024,
        ..Limits::default()
    };
    let to = "(NIL NIL \"a\" \"b\")".repeat(100);
    let long = format!(
        "* 2 FETCH (UID 2 ENVELOPE (NIL NIL NIL NIL NIL ({to}) NIL NIL NIL NIL) BODY[HEADER] {{15}}\r\nA0001 OK fake\r\n)\r\n"
    );
    let (mut session, _) = Script::new()
        .text(&long)
        .text("A0001 OK done\r\n")
        .text("A0002 OK done\r\n")
        .session_with(limits);
    let got = session.uid_fetch_headers(&[2]).await.expect("fetched");
    assert!(got.messages.is_empty());
    assert_eq!(got.skipped, [Some(2)]);
    assert!(!session.is_poisoned());
    session.noop().await.expect("the next command runs");
}

#[tokio::test]
async fn a_long_header_line_over_the_command_budget_poisons() {
    // #1751: the bytes of a line being read past count against the
    // command's budget, so an endless line can't be read for ever: reading
    // past fails, the session is poisoned, and the error stays the first.
    let limits = Limits {
        max_line: 1024,
        max_literal: 4096,
        max_command_bytes: 64 * 1024,
    };
    let (mut session, read) = Script::new()
        .text("* 2 FETCH (UID 2 ENVELOPE (")
        .fill(1024 * 1024)
        .session_with(limits);
    let result = session.uid_fetch_headers(&[2]).await;
    assert!(matches!(result, Err(ImapError::LineTooLong)), "{result:?}");
    assert!(session.is_poisoned());
    let read = read.load(Ordering::SeqCst);
    assert!(read < 256 * 1024, "read {read} bytes");
}

#[tokio::test]
async fn a_prefetch_line_over_the_line_cap_skips_the_batch() {
    // #1751: the prefetch reads the answer past too, and keeps the session.
    let (mut session, _) = Script::new()
        .text(OVER_CAP_ENVELOPE)
        .text("A0001 OK done\r\n")
        .text("A0002 OK done\r\n")
        .session();
    let bodies = session
        .uid_fetch_complete_bodies(&[2])
        .await
        .expect("skipped, not failed");
    assert!(bodies.is_empty());
    assert!(!session.is_poisoned());
    session.noop().await.expect("the next command runs");
}

#[tokio::test]
async fn a_vanished_line_over_the_line_cap_still_poisons() {
    // #1751 self-review: only a FETCH line is read past; an expunge notice
    // read past unhandled would leave gone messages in the store, so the
    // session is dropped and the next one hears it again.
    let line = format!("* VANISHED {}1\r\n", "1,".repeat(40_000));
    let (mut session, _) = Script::new()
        .text(&line)
        .text("A0001 OK done\r\n")
        .session();
    let result = session.uid_fetch_headers(&[1]).await;
    assert!(matches!(result, Err(ImapError::LineTooLong)), "{result:?}");
    assert!(session.is_poisoned());
}

#[tokio::test]
async fn an_expunge_before_a_long_fetch_line_poisons() {
    // #1751 self-review: the answer read past held an EXPUNGE, which is
    // dropped with it; the session can't go on without it.
    let (mut session, _) = Script::new()
        .text("* 5 EXPUNGE\r\n")
        .text(OVER_CAP_ENVELOPE)
        .text("A0001 OK done\r\n")
        .session();
    let result = session.uid_fetch_headers(&[2]).await;
    assert!(matches!(result, Err(ImapError::LineTooLong)), "{result:?}");
    assert!(session.is_poisoned());
}

#[tokio::test]
async fn news_after_a_long_fetch_line_poisons() {
    // #1751 review: an EXPUNGE, EXISTS or VANISHED after the long line is
    // read past unhandled too, so the session can't stay in step.
    for news in ["* 7 EXPUNGE\r\n", "* 9 EXISTS\r\n", "* VANISHED 7\r\n"] {
        let (mut session, _) = Script::new()
            .text(OVER_CAP_ENVELOPE)
            .text(news)
            .text("A0001 OK done\r\n")
            .session();
        let result = session.uid_fetch_headers(&[2]).await;
        assert!(
            matches!(result, Err(ImapError::LineTooLong)),
            "{news}: {result:?}"
        );
        assert!(session.is_poisoned(), "{news}");
    }
}

#[tokio::test]
async fn a_fetch_line_over_a_mebibyte_poisons() {
    // #1751 self-review: halving would read a line of tens of MiB once per
    // step; past 1 MiB the connection is given up, well inside the budget.
    let line = format!("* 2 FETCH (UID 2 X \"{}\")\r\n", "a".repeat(2 << 20));
    let (mut session, read) = Script::new()
        .text(&line)
        .text("A0001 OK done\r\n")
        .session();
    let result = session.uid_fetch_headers(&[2]).await;
    assert!(matches!(result, Err(ImapError::LineTooLong)), "{result:?}");
    assert!(session.is_poisoned());
    assert!(read.load(Ordering::Relaxed) < 2 << 20, "stopped early");
}

#[tokio::test]
async fn an_unparsed_count_before_a_long_fetch_line_poisons() {
    // #1751 self-review: `* 0 EXPUNGE` is kept as `Other`, still news.
    let (mut session, _) = Script::new()
        .text("* 0 EXPUNGE\r\n")
        .text(OVER_CAP_ENVELOPE)
        .text("A0001 OK done\r\n")
        .session();
    let result = session.uid_fetch_headers(&[2]).await;
    assert!(matches!(result, Err(ImapError::LineTooLong)), "{result:?}");
    assert!(session.is_poisoned());
}

#[tokio::test]
async fn a_long_fetch_line_ending_in_a_brace_ends_its_response() {
    // #1751 self-review: `}` is an atom character, and `{abc}` is no
    // literal; as under the cap, the line just ends its response.
    let limits = Limits {
        max_line: 1024,
        ..Limits::default()
    };
    for end in ["foo}", "{abc}"] {
        let line = format!("* 2 FETCH (UID 2 X ({}) {end}\r\n", "a ".repeat(1000));
        let (mut session, _) = Script::new()
            .text(&line)
            .text("A0001 OK done\r\n")
            .text("A0002 OK done\r\n")
            .session_with(limits);
        let got = session.uid_fetch_headers(&[2]).await.expect(end);
        assert_eq!(got.skipped, [Some(2)], "{end}");
        assert!(!session.is_poisoned(), "{end}");
        session.noop().await.expect(end);
    }
}

#[tokio::test]
async fn a_tagged_line_over_the_line_cap_still_poisons() {
    // #1751: only a data line is read past; a status or tagged line that
    // long can't be trusted.
    let (mut session, _) = Script::new()
        .text(&format!("A0001 OK {}\r\n", "x".repeat(70 * 1024)))
        .session();
    let result = session.uid_fetch_headers(&[1]).await;
    assert!(matches!(result, Err(ImapError::LineTooLong)), "{result:?}");
    assert!(session.is_poisoned());
}

#[tokio::test]
async fn a_server_that_answers_every_header_batch_over_the_limit_costs_a_few_commands() {
    // #1285 review: halving stops after MAX_OVER_LIMIT answers over the
    // limit, and the rest is skipped, not asked for one message at a time.
    let limits = Limits {
        max_line: 1024,
        max_literal: 1024,
        max_command_bytes: 1024 * 1024,
    };
    let mut script = Script::new();
    for n in 1..=20 {
        script = script
            .literal(1, "BODY[HEADER]", 4096)
            .text(&format!("A{n:04} OK done\r\n"));
    }
    // The NOOP after it: tag A0021 only if nothing more was asked for.
    let (mut session, _) = script.text("A0021 OK done\r\n").session_with(limits);
    let uids: Vec<u32> = (1..=64).collect();
    let got = session.uid_fetch_headers(&uids).await.expect("fetched");
    assert!(got.messages.is_empty());
    let mut skipped: Vec<Option<u32>> = got.skipped.clone();
    skipped.sort_unstable();
    assert_eq!(skipped, uids.iter().map(|&u| Some(u)).collect::<Vec<_>>());
    // #3219 review: UIDs 1 to 8 were each asked for alone and answered over
    // the limit; the rest was never asked for, and says so.
    let mut unasked = got.unasked.clone();
    unasked.sort_unstable();
    assert_eq!(unasked, (9..=64).collect::<Vec<u32>>());
    assert!(!session.is_poisoned());
    session.noop().await.expect("the next command runs");
}

/// A server that answers each command as it is asked (#1913), where a
/// [`Script`] would have to know the halving's order in advance: a `UID
/// FETCH` gets a header literal of 4 KiB for each UID in `bad` (over a
/// 1 KiB literal cap) and a small ENVELOPE for the others; anything else
/// gets `OK`.
struct Responder {
    out: VecDeque<u8>,
    line: Vec<u8>,
    bad: std::collections::HashSet<u32>,
    /// Every request for two or more UIDs is answered over the limit.
    multi_bad: bool,
    /// A count every answer repeats as `* n EXISTS`, SELECT's included.
    exists: Option<u32>,
    commands: Arc<AtomicUsize>,
}

impl Responder {
    fn session(bad: &[u32]) -> (Session, Arc<AtomicUsize>) {
        Self::session_with(bad, false)
    }

    fn session_with(bad: &[u32], multi_bad: bool) -> (Session, Arc<AtomicUsize>) {
        Self::session_counting(bad, multi_bad, None)
    }

    fn session_counting(
        bad: &[u32],
        multi_bad: bool,
        exists: Option<u32>,
    ) -> (Session, Arc<AtomicUsize>) {
        let commands = Arc::new(AtomicUsize::new(0));
        let responder = Self {
            out: VecDeque::new(),
            line: Vec::new(),
            bad: bad.iter().copied().collect(),
            multi_bad,
            exists,
            commands: Arc::clone(&commands),
        };
        let limits = Limits {
            max_line: 1024,
            max_literal: 1024,
            max_command_bytes: 1024 * 1024,
        };
        let session = Session::from_io_with_limits(
            Box::new(responder),
            &["IMAP4rev1"],
            Duration::from_secs(60),
            limits,
        );
        (session, commands)
    }

    fn answer(&mut self, command: &str) {
        self.commands.fetch_add(1, Ordering::Relaxed);
        let mut words = command.split(' ');
        let tag = words.next().unwrap_or_default().to_owned();
        let mut reply = String::new();
        if let Some(n) = self.exists {
            reply.push_str(&format!("* {n} EXISTS\r\n"));
            if command.contains(" SELECT ") {
                reply.push_str("* OK [UIDVALIDITY 1] ok\r\n* OK [UIDNEXT 51] ok\r\n");
            }
        }
        if let (Some("UID"), Some("FETCH"), Some(set)) = (words.next(), words.next(), words.next())
        {
            let asked: Vec<u32> = set
                .split(',')
                .filter_map(|u| u.parse::<u32>().ok())
                .collect();
            let all_bad = self.multi_bad && asked.len() > 1;
            for uid in asked {
                if all_bad || self.bad.contains(&uid) {
                    reply.push_str(&format!(
                        "* {uid} FETCH (UID {uid} BODY[HEADER] {{4096}}\r\n{})\r\n",
                        "x".repeat(4096)
                    ));
                } else {
                    reply.push_str(&format!(
                        "* {uid} FETCH (UID {uid} ENVELOPE (NIL \"Hi\" NIL NIL NIL NIL NIL NIL NIL NIL))\r\n"
                    ));
                }
            }
        }
        reply.push_str(&format!("{tag} OK done\r\n"));
        self.out.extend(reply.into_bytes());
    }
}

impl AsyncRead for Responder {
    fn poll_read(
        self: Pin<&mut Self>,
        _cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        let n = this.out.len().min(buf.remaining());
        let bytes: Vec<u8> = this.out.drain(..n).collect();
        buf.put_slice(&bytes);
        Poll::Ready(Ok(()))
    }
}

impl AsyncWrite for Responder {
    fn poll_write(
        self: Pin<&mut Self>,
        _cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        let this = self.get_mut();
        this.line.extend_from_slice(buf);
        while let Some(end) = this.line.windows(2).position(|w| w == b"\r\n") {
            let command: Vec<u8> = this.line.drain(..end + 2).collect();
            let command = String::from_utf8_lossy(&command[..end]).into_owned();
            this.answer(&command);
        }
        Poll::Ready(Ok(buf.len()))
    }

    fn poll_flush(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }

    fn poll_shutdown(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }
}

#[tokio::test]
async fn a_batch_with_a_few_messages_over_the_limit_fetches_the_rest() {
    // #1913: singling out each of 4 oversized messages in 50 costs about 6
    // answers over the limit, 24 in all, past MAX_OVER_LIMIT; the healthy
    // UIDs still pending were skipped with them. An answer that is read
    // starts the count again, so all 46 are fetched.
    let bad = [5, 17, 30, 44];
    let (mut session, commands) = Responder::session(&bad);
    let uids: Vec<u32> = (1..=50).collect();
    let got = session.uid_fetch_headers(&uids).await.expect("fetched");
    let mut skipped = got.skipped.clone();
    skipped.sort_unstable();
    assert_eq!(skipped, bad.iter().map(|&u| Some(u)).collect::<Vec<_>>());
    let mut fetched: Vec<u32> = got.messages.iter().filter_map(|m| m.uid).collect();
    fetched.sort_unstable();
    let healthy: Vec<u32> = uids.iter().copied().filter(|u| !bad.contains(u)).collect();
    assert_eq!(fetched, healthy);
    // Each UID is asked for at most about twice per halving level.
    assert!(commands.load(Ordering::Relaxed) < 100, "{commands:?}");
    assert!(!session.is_poisoned());
    session.noop().await.expect("the next command runs");
}

#[tokio::test]
async fn an_exists_repeating_the_count_with_each_answer_over_the_limit_keeps_the_batch() {
    // #2341 review: a server that repeats `* 50 EXISTS` with every answer
    // lost nothing when an answer goes over the limit, so halving goes on
    // and the healthy messages are still fetched, without poisoning.
    let bad = [5, 17, 30, 44];
    let (mut session, _) = Responder::session_counting(&bad, false, Some(50));
    session.select("INBOX").await.expect("selected");
    let uids: Vec<u32> = (1..=50).collect();
    let got = session.uid_fetch_headers(&uids).await.expect("fetched");
    let mut fetched: Vec<u32> = got.messages.iter().filter_map(|m| m.uid).collect();
    fetched.sort_unstable();
    let healthy: Vec<u32> = uids.iter().copied().filter(|u| !bad.contains(u)).collect();
    assert_eq!(fetched, healthy);
    assert!(!session.is_poisoned());
    session.noop().await.expect("the next command runs");
}

#[tokio::test]
async fn a_new_count_lost_with_an_answer_over_the_limit_still_poisons() {
    // #2341 review: a count other than the known one is news.
    let limits = Limits {
        max_literal: 1024,
        ..Limits::default()
    };
    let (mut session, _) = Script::new()
        .text("* 9 EXISTS\r\n* OK [UIDVALIDITY 1] ok\r\n* OK [UIDNEXT 10] ok\r\n")
        .text("A0001 OK selected\r\n")
        .text("* 9 EXISTS\r\n")
        .literal(1, "BODY[]", 4096)
        .text("* 10 EXISTS\r\n")
        .text("A0002 OK done\r\n")
        .session_with(limits);
    session.select("INBOX").await.expect("selected");
    let result = session.uid_fetch_body(1).await;
    assert!(
        matches!(result, Err(ImapError::ResponseTooLarge)),
        "{result:?}"
    );
    assert!(session.is_poisoned());
}

#[tokio::test]
async fn a_count_that_does_not_parse_leaves_the_count_unknown() {
    // #2341 review: after `* 0 EXPUNGE` the count is unknown, so a lost
    // `* 9 EXISTS` may be news and still poisons.
    let limits = Limits {
        max_literal: 1024,
        ..Limits::default()
    };
    let (mut session, _) = Script::new()
        .text("* 9 EXISTS\r\n* OK [UIDVALIDITY 1] ok\r\n* OK [UIDNEXT 10] ok\r\n")
        .text("A0001 OK selected\r\n")
        .text("* 0 EXPUNGE\r\n")
        .text("A0002 OK done\r\n")
        .text("* 9 EXISTS\r\n")
        .literal(1, "BODY[]", 4096)
        .text("A0003 OK done\r\n")
        .session_with(limits);
    session.select("INBOX").await.expect("selected");
    session.noop().await.expect("noop");
    let result = session.uid_fetch_body(1).await;
    assert!(
        matches!(result, Err(ImapError::ResponseTooLarge)),
        "{result:?}"
    );
    assert!(session.is_poisoned());
}

#[tokio::test]
async fn a_server_that_answers_every_header_batch_over_the_limit_still_costs_a_few_commands() {
    // #1913: resetting the count on an answer that is read must not let a
    // server that never answers within the limit cost one command a UID.
    let uids: Vec<u32> = (1..=64).collect();
    let (mut session, commands) = Responder::session(&uids);
    let got = session.uid_fetch_headers(&uids).await.expect("fetched");
    assert!(got.messages.is_empty());
    assert_eq!(got.skipped.len(), uids.len());
    assert_eq!(commands.load(Ordering::Relaxed), 20);
    assert!(!session.is_poisoned());
}

#[tokio::test]
async fn a_server_that_answers_only_single_uids_within_the_limit_is_capped_in_all() {
    // #1913 review: each single UID is read, which starts the count in a
    // row again, so only the total cap stops one command per message.
    let uids: Vec<u32> = (1..=512).collect();
    let (mut session, commands) = Responder::session_with(&[], true);
    let got = session.uid_fetch_headers(&uids).await.expect("fetched");
    assert_eq!(got.messages.len() + got.skipped.len(), uids.len());
    let sent = commands.load(Ordering::Relaxed);
    assert!(sent <= 2 * 80 + 1, "{sent} commands");
    assert!(!session.is_poisoned());
}

#[tokio::test]
async fn an_expunge_lost_while_halving_a_header_batch_fails_the_batch() {
    // #1915, and the #1913 review: the session is given up, so the call
    // fails rather than return part of the batch as done.
    let limits = Limits {
        max_literal: 1024,
        ..Limits::default()
    };
    let (mut session, _) = Script::new()
        .literal(1, "BODY[HEADER]", 4096)
        .text("* 5 EXPUNGE\r\n")
        .text("A0001 OK done\r\n")
        .session_with(limits);
    let result = session.uid_fetch_headers(&[1]).await;
    assert!(
        matches!(result, Err(ImapError::ResponseTooLarge)),
        "{result:?}"
    );
    assert!(session.is_poisoned());
}

/// `* 3 FETCH (UID 99 FLAGS (...))` with about 70 KiB of keywords: a flag
/// change for another message, over the 64 KiB line cap (#1916).
fn long_flags_for_uid_99() -> String {
    let keywords: Vec<String> = (0..8_000).map(|n| format!("$kw{n:05}")).collect();
    let line = format!("* 3 FETCH (UID 99 FLAGS ({}))\r\n", keywords.join(" "));
    assert!(line.len() > Limits::default().max_line);
    line
}

fn small_envelope(uid: u32) -> String {
    format!("* {uid} FETCH (UID {uid} ENVELOPE (NIL \"Hi\" NIL NIL NIL NIL NIL NIL NIL NIL))\r\n")
}

#[tokio::test]
async fn a_long_line_for_another_message_does_not_skip_the_one_asked_for() {
    // #1916: the long line is UID 99's, pushed while `UID FETCH 7` ran;
    // UID 7's own answer was fine. It is asked for again, not skipped.
    let (mut session, _) = Script::new()
        .text(&long_flags_for_uid_99())
        .text(&small_envelope(7))
        .text("A0001 OK done\r\n")
        .text(&small_envelope(7))
        .text("A0002 OK done\r\n")
        .text("A0003 OK done\r\n")
        .session();
    let got = session.uid_fetch_headers(&[7]).await.expect("fetched");
    let uids: Vec<Option<u32>> = got.messages.iter().map(|m| m.uid).collect();
    assert_eq!(uids, [Some(7)]);
    assert!(got.skipped.is_empty(), "{:?}", got.skipped);
    assert!(!session.is_poisoned());
    session.noop().await.expect("the next command runs");
}

#[tokio::test]
async fn a_long_line_for_another_message_each_time_fails_after_one_retry() {
    // #1916: the retry is once; a server that pushes the same long line on
    // every answer still costs two commands. UID 7 is not skipped for
    // another message's line (#2341 review): the call fails, and the sync
    // asks for it again later.
    let (mut session, _) = Script::new()
        .text(&long_flags_for_uid_99())
        .text("A0001 OK done\r\n")
        .text(&long_flags_for_uid_99())
        .text("A0002 OK done\r\n")
        .text("A0003 OK done\r\n")
        .session();
    let result = session.uid_fetch_headers(&[7]).await;
    assert!(matches!(result, Err(ImapError::LineTooLong)), "{result:?}");
    assert!(!session.is_poisoned());
    session.noop().await.expect("the next command runs");
}

#[tokio::test]
async fn an_expunge_lost_with_an_answer_over_the_budget_poisons() {
    // #1915: the refused body is read past, and with it an expunge, before
    // or after it, that nothing handled. The session is given up, so the
    // next one's SELECT tells the store again. A `VANISHED` line that
    // can't be read is news too (#3193 self-review).
    let limits = Limits {
        max_literal: 1024,
        ..Limits::default()
    };
    for news in ["* 5 EXPUNGE\r\n", "* VANISHED 7:0\r\n"] {
        for before in [true, false] {
            let mut script = Script::new();
            if before {
                script = script.text(news);
            }
            script = script.literal(1, "BODY[]", 4096);
            if !before {
                script = script.text(news);
            }
            let (mut session, _) = script.text("A0001 OK done\r\n").session_with(limits);
            let result = session.uid_fetch_body(1).await;
            assert!(
                matches!(result, Err(ImapError::ResponseTooLarge)),
                "{news:?} {before}: {result:?}"
            );
            assert!(session.is_poisoned(), "{news:?} before: {before}");
        }
    }
}

#[tokio::test]
async fn an_answer_over_the_budget_without_news_keeps_the_session() {
    // #1915: only lost news gives the session up.
    let limits = Limits {
        max_literal: 1024,
        ..Limits::default()
    };
    let (mut session, _) = Script::new()
        .text("* 5 FETCH (FLAGS (\\Seen))\r\n")
        .literal(1, "BODY[]", 4096)
        .text("A0001 OK done\r\n")
        .text("A0002 OK done\r\n")
        .session_with(limits);
    let result = session.uid_fetch_body(1).await;
    assert!(
        matches!(result, Err(ImapError::ResponseTooLarge)),
        "{result:?}"
    );
    assert!(!session.is_poisoned());
    session.noop().await.expect("the next command runs");
}

#[tokio::test]
async fn a_vanished_flood_read_past_keeps_the_session() {
    // #1915: past MAX_LOST_NEWS the news may be what went over, and the
    // next session would hear it again: the session goes on, as before.
    let limits = Limits {
        max_literal: 1024,
        ..Limits::default()
    };
    let flood = format!("* VANISHED {}1\r\n", "1,".repeat(10_001));
    let (mut session, _) = Script::new()
        .literal(1, "BODY[]", 4096)
        .text(&flood)
        .text("A0001 OK done\r\n")
        .text("A0002 OK done\r\n")
        .session_with(limits);
    let result = session.uid_fetch_body(1).await;
    assert!(
        matches!(result, Err(ImapError::ResponseTooLarge)),
        "{result:?}"
    );
    assert!(!session.is_poisoned());
    session.noop().await.expect("the next command runs");
}

// ---- #1285 and #1286: LIST ---------------------------------------------

fn list_line(name: &str) -> String {
    format!("* LIST () \"/\" \"{name}\"\r\n")
}

#[tokio::test]
async fn list_keeps_the_first_copy_of_a_name() {
    let (mut session, _) = Script::new()
        .text("* LIST (\\Archive) \"/\" Work\r\n")
        .text(&list_line("WORK"))
        .text(&list_line("Work"))
        .text(&list_line("INBOX"))
        .text(&list_line("Inbox"))
        .text("A0001 OK done\r\n")
        .session();
    let folders = session.list_folders().await.expect("listed");
    let raw: Vec<&str> = folders.iter().map(|f| f.raw_name.as_str()).collect();
    assert_eq!(raw, ["Work", "WORK", "INBOX", "Inbox"]);
    assert_eq!(
        folders.first().map(|f| f.attributes.clone()),
        Some(vec!["\\Archive".to_owned()])
    );
    assert_eq!(folders.get(3).map(|f| f.name.as_str()), Some("INBOX"));
}

#[tokio::test]
async fn list_names_over_a_thousand_bytes_are_skipped() {
    let long = "a".repeat(1_001);
    let at_limit = "b".repeat(1_000);
    // 250 four-byte characters: 1,000 bytes, kept.
    let wide = "\u{1F4E7}".repeat(250);
    let (mut session, _) = Script::new()
        .text(&list_line(&long))
        .text(&list_line(&at_limit))
        .text(&format!("* LIST () \"/\" {{{}}}\r\n{wide}\r\n", wide.len()))
        .text(&list_line("Kept"))
        .text("A0001 OK done\r\n")
        .session();
    let folders = session.list_folders().await.expect("listed");
    let raw: Vec<&str> = folders.iter().map(|f| f.raw_name.as_str()).collect();
    assert_eq!(raw, [at_limit.as_str(), wide.as_str(), "Kept"]);
}

fn many_folders(count: usize) -> Script {
    let mut text = String::new();
    for i in 0..count {
        text.push_str(&list_line(&format!("Folder{i}")));
    }
    Script::new().text(&text)
}

#[tokio::test]
async fn list_keeps_ten_thousand_folders() {
    // A non-existent folder and an over-long name don't count.
    let (mut session, _) = many_folders(10_000)
        .text("* LIST (\\NonExistent) \"/\" Gone\r\n")
        .text(&list_line(&"a".repeat(1_001)))
        .text(&list_line("Folder0"))
        .text("A0001 OK done\r\n")
        .session();
    let started = Instant::now();
    let folders = session.list_folders().await.expect("listed");
    assert_eq!(folders.len(), 10_000);
    assert!(started.elapsed() < Duration::from_secs(30));
}

#[tokio::test]
async fn list_fails_past_ten_thousand_folders() {
    let (mut session, _) = many_folders(10_001).text("A0001 OK done\r\n").session();
    assert!(matches!(
        session.list_folders().await,
        Err(ImapError::ResponseTooLarge)
    ));
}

// ---- #1285: header fetches in linear time ------------------------------

#[tokio::test]
async fn many_header_responses_are_taken_once_quickly() {
    // Under the cap of 100,000 responses with the two extra below.
    let n: u32 = 99_990;
    let mut text = String::new();
    for uid in 1..=n {
        text.push_str(&format!("* {uid} FETCH (UID {uid})\r\n"));
    }
    // A repeat and one not asked for.
    text.push_str("* 1 FETCH (UID 1 RFC822.SIZE 9)\r\n* 9 FETCH (UID 100000)\r\n");
    let (mut session, _) = Script::new()
        .text(&text)
        .text("A0001 OK done\r\n")
        .session();
    let uids: Vec<u32> = (1..=n).collect();
    let started = Instant::now();
    let got = session.uid_fetch_headers(&uids).await.expect("fetched");
    assert!(started.elapsed() < Duration::from_secs(30));
    assert_eq!(got.messages.len(), 99_990);
    assert_eq!(
        got.messages.first().and_then(|m| m.size),
        Some(9),
        "the repeat fills what the first copy lacked (#1396)"
    );
    assert!(got.messages.iter().all(|m| m.uid != Some(100_000)));
}

// ---- #1396: one message answered in several FETCH responses -------------

const FULL_42: &str = "* 12 FETCH (UID 42 FLAGS () INTERNALDATE \"24-Nov-2026 10:46:51 +0000\" \
     RFC822.SIZE 120 ENVELOPE (\"Wed, 24 Nov 2026 10:46:51 +0000\" \"Hi\" \
     ((\"A\" NIL \"a\" \"example.org\")) NIL NIL ((NIL NIL \"b\" \"example.net\")) \
     NIL NIL NIL \"<1@example.org>\"))\r\n";
const FLAGS_42: &str = "* 12 FETCH (UID 42 MODSEQ (7) FLAGS (\\Seen))\r\n";

async fn fetch_42(first: &str, second: &str) -> crate::parser::FetchData {
    let (mut session, _) = Script::new()
        .text(first)
        .text(second)
        .text("A0001 OK done\r\n")
        .session();
    let got = session.uid_fetch_headers(&[42]).await.expect("fetched");
    assert!(got.skipped.is_empty());
    let [only] = <[_; 1]>::try_from(got.messages).expect("one message");
    only
}

#[tokio::test]
async fn a_flag_update_before_the_full_answer_keeps_the_message() {
    let m = fetch_42(FLAGS_42, FULL_42).await;
    assert_eq!(
        m.envelope.as_ref().map(|e| e.message_id.is_some()),
        Some(true)
    );
    assert_eq!(m.size, Some(120));
    assert!(m.internal_date.is_some());
    // The full answer came last: its FLAGS are the newest, and the MODSEQ
    // that went with the old flags goes with them.
    assert_eq!(m.flags.as_deref(), Some(&[][..]));
    assert_eq!(m.modseq, None);
}

#[tokio::test]
async fn a_repeat_cannot_change_a_message_already_taken() {
    let other = "* 12 FETCH (UID 42 RFC822.SIZE 999 ENVELOPE (NIL \"Spoof\" \
         ((\"M\" NIL \"m\" \"example.com\")) NIL NIL NIL NIL NIL NIL NIL) \
         BODY[HEADER.FIELDS (LIST-ID)] {12}\r\nList-Id: x\r\n)\r\n";
    let m = fetch_42(FULL_42, other).await;
    assert_eq!(m.size, Some(120));
    let envelope = m.envelope.expect("envelope");
    assert_eq!(envelope.subject.as_deref(), Some(&b"Hi"[..]));
    assert_eq!(
        envelope.message_id.as_deref(),
        Some(&b"<1@example.org>"[..])
    );
    assert_eq!(m.header_fields.as_deref(), Some(&b"List-Id: x\r\n"[..]));
}

#[tokio::test]
async fn a_flag_update_after_the_full_answer_updates_its_flags() {
    let m = fetch_42(FULL_42, FLAGS_42).await;
    assert!(m.envelope.is_some());
    assert_eq!(m.size, Some(120));
    assert_eq!(m.flags, Some(vec!["\\Seen".to_owned()]));
    assert_eq!(m.modseq, Some(7));
}

/// #1441 path 2: BODYSTRUCTURE in a second copy still gives the names, and
/// a third copy's can't change them.
#[tokio::test]
async fn attachment_names_in_a_later_copy_are_merged_in() {
    let structure = |name: &str| {
        format!(
            "* 12 FETCH (UID 42 BODYSTRUCTURE ((\"TEXT\" \"PLAIN\" NIL NIL NIL \"7BIT\" 4 1)\
             (\"APPLICATION\" \"PDF\" NIL NIL NIL \"BASE64\" 8 NIL \
             (\"ATTACHMENT\" (\"FILENAME\" \"{name}\")) NIL) \"MIXED\"))\r\n"
        )
    };
    let (mut session, _) = Script::new()
        .text(FULL_42)
        .text(&structure("Q3-report.pdf"))
        .text(&structure("spoof.pdf"))
        .text("A0001 OK done\r\n")
        .session();
    let got = session.uid_fetch_headers(&[42]).await.expect("fetched");
    let [m] = <[_; 1]>::try_from(got.messages).expect("one message");
    assert_eq!(m.has_attachment, Some(true));
    let names = m.attachment_names.expect("names");
    assert_eq!(names.len(), 1);
    assert_eq!(
        names[0].filename,
        [("filename".to_owned(), b"Q3-report.pdf".to_vec())]
    );
}

// ---- #1287: braces at the end of status text ---------------------------

#[tokio::test]
async fn a_tagged_reply_ending_in_braces_completes_at_once() {
    let (mut session, _) = Script::new().text("A0001 OK done {2}\r\n").session();
    session.noop().await.expect("completed");
    assert!(!session.is_poisoned());
}

#[tokio::test]
async fn status_lines_ending_in_braces_frame_alone() {
    let script = Script::new()
        .text("* OK ready {2}\r\n")
        .text("a3 OK done {2}\r\n* 1 EXISTS\r\n");
    let mut conn = Connection::new(Box::new(script), Limits::default());
    assert!(matches!(
        conn.read_response().await,
        Ok(Response::Untagged(Untagged::Condition { .. }))
    ));
    assert!(matches!(
        conn.read_response().await,
        Ok(Response::Tagged {
            status: StatusKind::Ok,
            ..
        })
    ));
    assert!(matches!(
        conn.read_response().await,
        Ok(Response::Untagged(Untagged::Exists(1)))
    ));
}

// ---- #1395: reading past an over-limit answer is linear and yields ------

/// Limits whose frame cap (`max_literal` + `max_line`) is about 4 MiB.
const SKIP_LIMITS: Limits = Limits {
    max_line: 1024,
    max_literal: 4 * 1024 * 1024,
    max_command_bytes: 128 * 1024 * 1024,
};

/// `* 1 FETCH (A ` and then `unit` repeated until `total` bytes, closed by
/// `)`: one response past `SKIP_LIMITS`' frame cap, all of it continuation
/// lines after literals.
fn past_the_frame_cap(first: &str, unit: &str, total: usize) -> Script {
    let mut bytes = format!("* 1 FETCH (A {first}").into_bytes();
    bytes.extend(unit.repeat(total / unit.len() + 1).into_bytes());
    bytes.extend_from_slice(b")\r\n");
    let mut script = Script::new();
    script.parts.push_back(Part::Bytes(bytes, 0));
    script
}

/// Runs `script` on its own thread: `UID SEARCH` (whose over-cap answer
/// keeps the session, #1512), then NOOP. Gives the two
/// results and whether the session was poisoned in between, or `None` if it
/// took over 30 s (a skip that never yields can't be stopped by a tokio
/// timeout, so the test waits on a channel instead). A linear skip takes
/// well under a second even in a debug build; the old one took hours.
#[allow(clippy::type_complexity)]
fn search_then_noop_in_time(
    script: Script,
    limits: Limits,
) -> Option<(Result<(), ImapError>, bool, Result<(), ImapError>)> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime");
        let out = runtime.block_on(async {
            let (mut session, _) = script.session_with(limits);
            let first = search(&mut session).await;
            let poisoned = session.is_poisoned();
            (first, poisoned, session.noop().await)
        });
        let _ = tx.send(out);
    });
    rx.recv_timeout(Duration::from_secs(30)).ok()
}

#[test]
fn millions_of_empty_literals_past_the_cap_are_read_past_quickly() {
    // About 840,000 five-byte lines, all buffered by the framer before it
    // gives up: dropping each off the front of the buffer took hours.
    let script = past_the_frame_cap("{0}\r\n", "{0}\r\n", 4 * 1024 * 1024 + 4096)
        .text("A0001 OK done\r\n")
        .text("A0002 OK done\r\n");
    let (first, poisoned, second) =
        search_then_noop_in_time(script, SKIP_LIMITS).expect("done in time");
    assert!(
        matches!(first, Err(ImapError::ResponseTooLarge)),
        "{first:?}"
    );
    assert!(!poisoned, "read past, in step");
    assert!(second.is_ok(), "{second:?}");
}

#[test]
fn one_byte_literals_past_the_cap_are_read_past_quickly() {
    // `{1}\r\nX {1}\r\nX ...`: the literals' bytes are stepped over too.
    let script = past_the_frame_cap("{1}\r\n", "X {1}\r\n", 4 * 1024 * 1024 + 4096)
        .text("A0001 OK done\r\n")
        .text("A0002 OK done\r\n");
    let (first, poisoned, second) =
        search_then_noop_in_time(script, SKIP_LIMITS).expect("done in time");
    assert!(
        matches!(first, Err(ImapError::ResponseTooLarge)),
        "{first:?}"
    );
    assert!(!poisoned, "read past, in step");
    assert!(second.is_ok(), "{second:?}");
}

#[test]
fn reading_past_an_answer_yields_to_the_runtime() {
    use std::future::Future;
    let script = past_the_frame_cap("{0}\r\n", "{0}\r\n", 100_000 * 5).text("A0001 OK done\r\n");
    let mut conn = Connection::new(Box::new(script), SKIP_LIMITS);
    let mut skip = Box::pin(conn.skip_to_tagged("A0001"));
    let mut cx = Context::from_waker(std::task::Waker::noop());
    let mut pending = 0usize;
    // `Script` never returns Pending, so each Pending is a yield.
    let result = loop {
        match skip.as_mut().poll(&mut cx) {
            Poll::Ready(result) => break result,
            Poll::Pending => pending += 1,
        }
    };
    assert!(result.is_ok(), "{result:?}");
    assert!(pending > 0, "yielded");
}

#[tokio::test]
async fn reading_past_a_buffered_answer_moves_little() {
    // The framer gives up with a frame cap's worth buffered; the skip must
    // not move what's left of it at every yield (#1395 review).
    let script = past_the_frame_cap("{0}\r\n", "{0}\r\n", 8 << 20).text("A0001 OK done\r\n");
    let mut conn = Connection::new(Box::new(script), SKIP_LIMITS);
    let framed = conn.read_response_unnoted().await;
    assert!(
        matches!(framed, Err(ImapError::ResponseTooLarge)),
        "{framed:?}"
    );
    assert!(conn.has_buffered());
    conn.skip_to_tagged("A0001").await.expect("in step");
    // Less than a line per read; moving the rest at each yield was
    // hundreds of MiB here.
    assert!(conn.skip_moved < 1 << 20, "moved {}", conn.skip_moved);
}

// ---- #1497: list items kept, per response and per command --------------

/// `n` space-separated copies of `item`, each preceded by a space.
fn repeated(item: &str, n: usize) -> String {
    format!(" {item}").repeat(n)
}

/// A script of `count` copies of `line`, then two tagged OKs: the first
/// ends the command under test, the second the next one.
fn flood(line: &str, count: usize) -> (Session, Arc<AtomicUsize>, usize) {
    let mut script = Script::new();
    script
        .parts
        .push_back(Part::Bytes(line.repeat(count).into_bytes(), 0));
    let flood_len = line.len() * count;
    let (session, read) = script
        .text("A0001 OK done\r\n")
        .text("A0002 OK done\r\n")
        .session();
    (session, read, flood_len)
}

/// The command failed with `ResponseTooLarge`, well under the byte budget,
/// read past the flood and left the session usable.
async fn refused_and_in_step(
    mut session: Session,
    read: &AtomicUsize,
    flood_len: usize,
    result: Result<(), ImapError>,
) {
    assert!(
        matches!(result, Err(ImapError::ResponseTooLarge)),
        "{result:?}"
    );
    assert!(flood_len < Limits::default().max_command_bytes / 8);
    assert!(read.load(Ordering::Relaxed) >= flood_len, "read past");
    assert!(!session.is_poisoned());
    session.noop().await.expect("the next command runs");
}

#[tokio::test]
async fn a_greeting_with_too_many_capabilities_keeps_none() {
    // Before any command, so outside any budget: only the per-response
    // cap guards it. The greeting is read without its code, so the
    // session asks with `CAPABILITY`, which is refused.
    let raw = include_str!("../../../../tests/fixtures/imap/capability-over-cap.imap");
    let mut conn = Connection::new(Box::new(Script::new().text(raw)), Limits::default());
    match conn.read_response().await {
        Ok(Response::Untagged(Untagged::Condition { condition, text })) => {
            assert_eq!(condition, crate::parser::Condition::Ok);
            assert_eq!(text.code, None);
        }
        other => panic!("{other:?}"),
    }
    let read = conn.read_response().await;
    assert!(matches!(read, Err(ImapError::ResponseTooLarge)), "{read:?}");
}

/// #1507 review: the same greeting through `Session::connect`. Over
/// STARTTLS, the part before TLS is plain text, so a bare TCP server plays
/// it: the refusal comes back as `ResponseTooLarge`, with no session and so
/// no capabilities kept.
#[tokio::test]
async fn connect_refuses_a_greeting_with_too_many_capabilities() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let raw = include_str!("../../../../tests/fixtures/imap/capability-over-cap.imap");
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let port = listener.local_addr().expect("addr").port();
    let server = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.expect("accept");
        stream.write_all(raw.as_bytes()).await.expect("write");
        // Read until the client hangs up.
        let mut sink = [0u8; 1024];
        while matches!(stream.read(&mut sink).await, Ok(n) if n > 0) {}
    });
    let mut config = crate::ImapConfig::new("localhost", port, crate::ImapSecurity::StartTls);
    config.command_timeout = Duration::from_secs(60);
    config.connect_timeout = Duration::from_secs(60);
    let result =
        Session::connect(&config, "test@example.org", &crate::Secret::new("password")).await;
    assert!(
        matches!(result, Err(ImapError::ResponseTooLarge)),
        "{:?}",
        result.err()
    );
    server.await.expect("server");
}

#[tokio::test]
async fn one_capability_response_over_the_cap_is_refused() {
    let line = format!(
        "* CAPABILITY{}\r\n",
        repeated("a", crate::parser::MAX_CAPABILITIES + 1)
    );
    let (mut session, read, len) = flood(&line, 1);
    let result = search(&mut session).await;
    refused_and_in_step(session, &read, len, result).await;
}

#[tokio::test]
async fn capability_responses_under_the_cap_add_up_to_the_command_total() {
    // Each line is under the per-response cap; about 5,000 of them pass
    // the total, from 5 MiB read.
    let atoms = crate::parser::MAX_CAPABILITIES;
    let line = format!("* CAPABILITY{}\r\n", repeated("a", atoms));
    let count = crate::session::MAX_COMMAND_ITEMS / (atoms + 1) + 1;
    let (mut session, read, len) = flood(&line, count);
    let result = search(&mut session).await;
    refused_and_in_step(session, &read, len, result).await;
}

#[tokio::test]
async fn flags_under_the_cap_add_up_to_the_command_total() {
    let flags = crate::parser::MAX_FLAGS;
    let line = format!(
        "* 1 FETCH (UID 1 FLAGS ({}))\r\n",
        repeated("f", flags).trim_start()
    );
    let count = crate::session::MAX_COMMAND_ITEMS / (flags + 1) + 1;
    let (mut session, read, len) = flood(&line, count);
    let result = session.uid_fetch_flags(1, 10, None).await.map(|_| ());
    refused_and_in_step(session, &read, len, result).await;
}

#[tokio::test]
async fn search_numbers_add_up_to_the_command_total() {
    // 30,000 numbers a line, under the 64 KiB line limit.
    let line = format!("* SEARCH{}\r\n", repeated("1", 30_000));
    let (mut session, read, len) = flood(&line, crate::session::MAX_COMMAND_ITEMS / 30_000 + 1);
    let result = search(&mut session).await;
    refused_and_in_step(session, &read, len, result).await;
}

#[tokio::test]
async fn vanished_ranges_add_up_to_the_command_total() {
    let line = format!("* VANISHED {}1\r\n", "1,".repeat(30_000));
    let (mut session, read, len) = flood(&line, crate::session::MAX_COMMAND_ITEMS / 30_000 + 1);
    let result = search(&mut session).await;
    refused_and_in_step(session, &read, len, result).await;
}

#[tokio::test]
async fn envelope_addresses_add_up_to_the_command_total() {
    // 3,000 `To` addresses a response (under the node cap), 4 items each.
    let to = "(NIL NIL \"a\" \"b\")".repeat(3_000);
    let line =
        format!("* 1 FETCH (UID 1 ENVELOPE (NIL NIL NIL NIL NIL ({to}) NIL NIL NIL NIL))\r\n");
    let (mut session, read, len) = flood(&line, crate::session::MAX_COMMAND_ITEMS / 12_000 + 1);
    let result = search(&mut session).await;
    refused_and_in_step(session, &read, len, result).await;
}

#[tokio::test]
async fn attachment_name_parameters_add_up_to_the_command_total() {
    // #1884: about as many kept name parameters as one message may hold:
    // 64 empty `filename` and 64 empty `name` in each part, as the issue's
    // atoms. The oracle is this line's own count, not `items()`: 1 a
    // response, 1 a name, 2 a parameter.
    use crate::parser::{MAX_ATTACHMENT_NAME_PARAMS as PER_NAME, MAX_ATTACHMENT_PARAMS};
    let part = format!(
        "(\"APPLICATION\" \"OCTET-STREAM\" ({}) NIL NIL \"BASE64\" 1 NIL (\"ATTACHMENT\" ({})) NIL)",
        ["NAME \"\""; PER_NAME].join(" "),
        ["FILENAME \"\""; PER_NAME].join(" ")
    );
    let names = MAX_ATTACHMENT_PARAMS / (2 * PER_NAME);
    let line = format!(
        "* 1 FETCH (UID 1 BODYSTRUCTURE ({} \"MIXED\"))\r\n",
        part.repeat(names)
    );
    let per_line = 1 + names + 2 * names * 2 * PER_NAME;
    let count = crate::session::MAX_COMMAND_ITEMS / per_line + 1;
    let (mut session, read, len) = flood(&line, count);
    let result = search(&mut session).await;
    refused_and_in_step(session, &read, len, result).await;
}

#[tokio::test]
async fn real_attachment_names_fit_the_command_total() {
    // #1884: as many FETCH responses as the response cap allows, each with
    // one file name in 3 RFC 2231 pieces, as a big header sync gets.
    let mut text = String::new();
    for uid in 1..100_000 {
        text.push_str(&format!(
            "* {uid} FETCH (UID {uid} BODYSTRUCTURE ((\"TEXT\" \"PLAIN\" NIL NIL NIL \"7BIT\" 1 1)\
             (\"APPLICATION\" \"PDF\" NIL NIL NIL \"BASE64\" 4 NIL (\"ATTACHMENT\" \
             (\"FILENAME*0*\" \"utf-8''r%C3%A9\" \"FILENAME*1\" \"port-\" \"FILENAME*2\" \"{uid}.pdf\")) NIL) \"MIXED\"))\r\n"
        ));
    }
    let (mut session, _) = Script::new()
        .text(&text)
        .text("A0001 OK done\r\n")
        .session();
    session.noop().await.expect("fits");
}

#[tokio::test]
async fn the_largest_real_answers_fit_the_command_total() {
    // A QRESYNC SELECT's flag changes, the one unwindowed flag answer: as
    // many FETCH responses as the response cap allows, 20 flags each
    // (#1497 review).
    let flags = repeated("$flag", 18);
    let mut text = String::new();
    for uid in 1..100_000 {
        text.push_str(&format!(
            "* {uid} FETCH (UID {uid} FLAGS (\\Seen \\Answered{flags}))\r\n"
        ));
    }
    let (mut session, _) = Script::new()
        .text(&text)
        .text("A0001 OK done\r\n")
        .session();
    session.noop().await.expect("fits");
}

#[tokio::test]
async fn list_attributes_add_up_to_the_command_total() {
    let attributes = crate::parser::MAX_LIST_ATTRIBUTES;
    let line = format!(
        "* LIST ({}) \"/\" INBOX\r\n",
        repeated(r"\a", attributes).trim_start()
    );
    let count = crate::session::MAX_COMMAND_ITEMS / (attributes + 1) + 1;
    let (mut session, read, len) = flood(&line, count);
    let result = search(&mut session).await;
    refused_and_in_step(session, &read, len, result).await;
}

#[tokio::test]
async fn enabled_and_status_codes_add_up_to_the_command_total() {
    let atoms = crate::parser::MAX_CAPABILITIES;
    for line in [
        format!("* ENABLED{}\r\n", repeated("a", atoms)),
        format!("* OK [CAPABILITY{}] hi\r\n", repeated("a", atoms)),
    ] {
        let count = crate::session::MAX_COMMAND_ITEMS / (atoms + 1) + 1;
        let (mut session, read, len) = flood(&line, count);
        let result = search(&mut session).await;
        refused_and_in_step(session, &read, len, result).await;
    }
}

/// RFC 9051 §7.4.1: the count only drops through EXPUNGE or VANISHED, so a
/// lower EXISTS during the scan must not stop it before sequence 1 (#1496).
#[tokio::test]
async fn a_lower_exists_mid_scan_still_scans_down_to_the_first_message() {
    for exists in ["0", "100"] {
        // 5,000 messages: windows 905:* and 1:904.
        let (mut session, _) = Script::new()
            .text("* SEARCH 5000 4999\r\n")
            .text(&format!("* {exists} EXISTS\r\n"))
            .text("A0001 OK done\r\n")
            .text("* SEARCH 3 2\r\n")
            .text("A0002 OK done\r\n")
            .session();
        let uids = session
            .uid_search_newest_scan(5_000, 1, 10_000, &[], usize::MAX)
            .await
            .expect("scanned")
            .uids;
        assert_eq!(uids, [5000, 4999, 3, 2], "EXISTS {exists}");
    }
}

/// A scripted server for `uid_search_newest_scan`: each answer is the untagged
/// lines for one window, in order; the session and what it writes come back.
fn scan_script(answers: &[&str]) -> (Session, Arc<Mutex<Vec<u8>>>) {
    let mut script = Script::new();
    for (n, lines) in answers.iter().enumerate() {
        script = script
            .text(lines)
            .text(&format!("A{:04} OK done\r\n", n + 1));
    }
    script.session_as(&["IMAP4rev1"], Duration::from_secs(60))
}

/// #1345: each vanished UID lowers the running count once, however the server
/// repeats it, so the scan of a 5,000-message folder (here 2,000 messages
/// are really gone: 5,000 - 3,000) still sends the second window `1:904`.
/// Before the fix the second answer's `1:3000,1:3000` counted 6,000 and the
/// scan stopped after the first window.
#[tokio::test]
async fn a_vanished_range_repeated_by_the_server_counts_once() {
    let repeats = [
        "* VANISHED 1:3000,1:3000\r\n",
        "* VANISHED 1:3000\r\n* VANISHED 1:3000\r\n",
        "* VANISHED 1:3000,1500:3000\r\n",
        "* VANISHED 3000:1,2:5,1:3000\r\n",
    ];
    for vanished in repeats {
        for keys in [Vec::new(), vec![crate::SearchKey::Unseen]] {
            let first = format!("* SEARCH 5000 4999\r\n{vanished}");
            let (mut session, written) = scan_script(&[&first, "* SEARCH 3 2\r\n"]);
            let uids = session
                .uid_search_newest_scan(5_000, 1, 10_000, &keys, usize::MAX)
                .await
                .expect("scanned")
                .uids;
            assert_eq!(uids, [5000, 4999, 3, 2], "{vanished:?} {keys:?}");
            let sent = sent(&written);
            let second = sent.lines().nth(1).unwrap_or_default();
            assert!(
                second.starts_with("A0002 UID SEARCH") && second.contains(" 1:904"),
                "{vanished:?} {keys:?}: {sent:?}"
            );
        }
    }
}

/// #1345: `EXPUNGE` and `VANISHED` describe different messages, so both
/// lower the count: 5,000 - 4,000 - 100 = 900 messages left, so the second
/// window ends at 900, not 904.
#[tokio::test]
async fn expunge_and_vanished_in_one_answer_both_lower_the_count() {
    let first = "* SEARCH 5000 4999\r\n* VANISHED 1:4000\r\n* 1 EXPUNGE\r\n".to_owned()
        + &"* 1 EXPUNGE\r\n".repeat(99);
    let (mut session, written) = scan_script(&[&first, "* SEARCH 3 2\r\n"]);
    let uids = session
        .uid_search_newest_scan(5_000, 1, 10_000, &[], usize::MAX)
        .await
        .expect("scanned")
        .uids;
    assert_eq!(uids, [5000, 4999, 3, 2]);
    assert!(sent(&written).contains("A0002 UID SEARCH 1:900\r\n"));
}

/// #1345: a range over the whole UID space neither panics, overflows nor
/// allocates per UID; the count saturates at 0 and the scan ends.
#[tokio::test]
async fn a_vanished_range_over_the_whole_uid_space_ends_the_scan() {
    let first = "* SEARCH 5000 4999\r\n* VANISHED 1:4294967295,4294967295:1\r\n";
    let (mut session, written) = scan_script(&[first]);
    let uids = session
        .uid_search_newest_scan(5_000, 1, 10_000, &[], usize::MAX)
        .await
        .expect("scanned")
        .uids;
    assert_eq!(uids, [5000, 4999]);
    assert_eq!(sent(&written).lines().count(), 1, "one window only");
}

// ---- #1506: a message count of 0 means empty or unknown ----------------

/// #1506: with no message count the range is scanned by UID, newest first,
/// one `SEARCH_WINDOW` of UIDs at a time, down to `low`.
#[tokio::test]
async fn a_scan_without_a_message_count_goes_by_uid_in_windows() {
    let (mut session, written) = scan_script(&[
        "* SEARCH 9000 10000\r\n",
        "* SEARCH 5000\r\n",
        "* SEARCH 1 3\r\n",
    ]);
    let uids = session
        .uid_search_newest_scan(0, 1, 10_000, &[], usize::MAX)
        .await
        .expect("scanned")
        .uids;
    assert_eq!(uids, [10_000, 9000, 5000, 3, 1]);
    assert_eq!(
        sent(&written),
        "A0001 UID SEARCH UID 5905:10000\r\n\
         A0002 UID SEARCH UID 1809:5904\r\n\
         A0003 UID SEARCH UID 1:1808\r\n"
    );
}

/// #1506: the UID scan stops at `want` matches, puts keys after the UID set,
/// and drops UIDs outside `low..=high`.
#[tokio::test]
async fn the_uid_scan_stops_at_want_keeps_the_keys_and_the_range() {
    let (mut session, written) = scan_script(&["* SEARCH 5 50 99 100 200\r\n"]);
    let keys = [crate::SearchKey::Unseen];
    let uids = session
        .uid_search_newest_scan(0, 10, 100, &keys, 2)
        .await
        .expect("scanned")
        .uids;
    assert_eq!(uids, [100, 99]);
    assert_eq!(
        sent(&written),
        "A0001 UID SEARCH CHARSET UTF-8 UID 10:100 UNSEEN\r\n"
    );
}

/// #1506: a range of UIDs that is empty sends nothing; `high` at the top of
/// the UID space doesn't overflow.
#[tokio::test]
async fn the_uid_scan_sends_nothing_for_an_empty_range_and_survives_the_top_uid() {
    let (mut session, written) = scan_script(&[]);
    for (low, high) in [(1, 0), (5, 4), (0, 10)] {
        let uids = session
            .uid_search_newest_scan(0, low, high, &[], usize::MAX)
            .await
            .expect("scanned")
            .uids;
        assert!(uids.is_empty());
    }
    assert!(sent(&written).is_empty());

    let (mut session, written) = scan_script(&["* SEARCH 4294967295\r\n"]);
    let uids = session
        .uid_search_newest_scan(0, u32::MAX - 5, u32::MAX, &[], usize::MAX)
        .await
        .expect("scanned")
        .uids;
    assert_eq!(uids, [u32::MAX]);
    assert_eq!(
        sent(&written),
        "A0001 UID SEARCH UID 4294967290:4294967295\r\n"
    );
}

/// #1506: a sparse UID space costs a bounded number of round trips: a few
/// rounds of `MAX_UID_WINDOWS`, then the scan stops with what it found.
#[tokio::test]
async fn the_uid_scan_stops_at_the_round_cap() {
    let windows = usize::try_from(crate::MAX_UID_WINDOWS).expect("fits");
    let mut answers = vec!["* SEARCH 49999999\r\n"];
    answers.resize(windows * 4, "* SEARCH\r\n");
    let (mut session, written) = scan_script(&answers);
    let uids = session
        .uid_search_newest_scan(0, 1, 50_000_000, &[], usize::MAX)
        .await
        .expect("scanned")
        .uids;
    assert_eq!(uids, [49_999_999]);
    assert_eq!(sent(&written).lines().count(), windows * 4);
}

/// #2681: a sequence window below `EXISTS` answered with an empty
/// `* SEARCH` is a broken answer (it can't match nothing: RFC 3501 §6.4.4,
/// §7.3.1), so the scan says it went unanswered. Before the fix it read as
/// "nothing there", and a CONDSTORE check deleted every stored message.
#[tokio::test]
async fn an_empty_search_of_a_window_below_exists_is_unanswered() {
    let (mut session, _) = scan_script(&["* SEARCH\r\n"]);
    let scan = session
        .uid_search_newest_scan(10, 1, 10, &[], usize::MAX)
        .await
        .expect("scanned");
    assert!(scan.unanswered);
    assert!(!scan.capped);
    assert!(scan.uids.is_empty());
}

/// #2734: a hit of 0 isn't a UID (RFC 9051 §9, `nz-number`). Before the
/// fix it was read as one, below the range asked about, so the scan
/// stopped as answered and complete and older mail in range never synced.
/// Now the line is no answer: the scan says it went unanswered, and
/// claims nothing about the windows below.
#[tokio::test]
async fn a_search_hit_of_zero_does_not_end_the_scan_as_complete() {
    for first in [
        "* SEARCH 0\r\n",
        "* SEARCH 9000 0\r\n",
        "* SEARCH 0 9000\r\n",
    ] {
        // 9,000 messages: windows 4905:*, 809:4904 and 1:808.
        let (mut session, written) = scan_script(&[first, "* SEARCH 5\r\n", "* SEARCH 1\r\n"]);
        let scan = session
            .uid_search_newest_scan(9_000, 1, 10_000, &[], usize::MAX)
            .await
            .expect("scanned");
        assert!(scan.unanswered, "{first:?}");
        assert!(!scan.capped, "{first:?}");
        assert!(scan.uids.is_empty(), "{first:?}: {:?}", scan.uids);
        assert_eq!(sent(&written).lines().count(), 1, "{first:?}");
    }
}

/// #2734 self-review: a server may spread one answer over several
/// `* SEARCH` lines. When one of them holds a 0, the hits on it are lost,
/// so the window is unanswered even with good hits on the other line.
#[tokio::test]
async fn a_search_hit_of_zero_beside_good_hits_is_unanswered() {
    let answer = "* SEARCH 9000 8999\r\n* SEARCH 8000 7999 0\r\n";
    let (mut session, _) = scan_script(&[answer, "* SEARCH 5\r\n", "* SEARCH 1\r\n"]);
    let scan = session
        .uid_search_newest_scan(9_000, 1, 10_000, &[], usize::MAX)
        .await
        .expect("scanned");
    assert!(scan.unanswered);
    assert!(scan.uids.is_empty(), "{:?}", scan.uids);
}

/// #2734: by UID (no `EXISTS`), a hit of 0 was dropped by the range filter
/// and the rest read as "nothing matched"; now it is no answer.
#[tokio::test]
async fn a_search_hit_of_zero_by_uid_is_unanswered() {
    let (mut session, _) = scan_script(&["* SEARCH 0\r\n"]);
    let scan = session
        .uid_search_newest_scan(0, 1, 100, &[], usize::MAX)
        .await
        .expect("scanned");
    assert!(scan.unanswered);
    assert!(scan.uids.is_empty());
}

/// #2734: a `* SEARCH` line with a hit that isn't a UID doesn't poison the
/// connection: the next command on the session still works.
#[tokio::test]
async fn a_search_hit_that_is_not_a_uid_keeps_the_session() {
    for bad in ["* SEARCH 3 0 5\r\n", "* SEARCH 3 5x\r\n", "* SEARCH +5\r\n"] {
        let (mut session, _) = scan_script(&[bad, ""]);
        let scan = session
            .uid_search_newest_scan(0, 1, 100, &[], usize::MAX)
            .await
            .expect("scanned");
        assert!(scan.unanswered, "{bad:?}");
        session.noop().await.expect("the session still works");
    }
}

/// #2681: a hostile `EXISTS` of 4,294,967,295, with every window answered
/// by a UID above the range, costs a bounded number of round trips, not a
/// million: the scan stops at the window cap and says the rest is unread.
/// It isn't `capped`: the windows below were never asked, so a caller that
/// found nothing has no answer, not "nothing there" (#2694 review).
#[tokio::test]
async fn a_huge_exists_stops_the_sequence_scan_at_the_window_cap() {
    let windows = usize::try_from(crate::MAX_UID_WINDOWS * 4).expect("fits");
    let answers = vec!["* SEARCH 4294967295\r\n"; windows + 1];
    let (mut session, written) = scan_script(&answers);
    let scan = session
        .uid_search_newest_scan(u32::MAX, 1, 100, &[], usize::MAX)
        .await
        .expect("scanned");
    assert!(scan.unanswered);
    assert!(!scan.capped);
    assert!(scan.uids.is_empty());
    assert_eq!(sent(&written).lines().count(), windows);
}

/// #2694 self-review: a count the session heard lowered after the caller
/// read it (an `EXPUNGE` during the flag fetch) is the one the scan uses,
/// so a window above the real count isn't asked and held unanswered.
#[tokio::test]
async fn the_scan_uses_the_count_the_session_heard_last() {
    let (mut session, written) = scan_script(&["* SEARCH 7\r\n"]);
    session.conn.known_exists = Some(4096);
    let scan = session
        .uid_search_newest_scan(8192, 1, 100, &[], usize::MAX)
        .await
        .expect("scanned");
    assert!(!scan.unanswered);
    assert_eq!(scan.uids, vec![7]);
    assert_eq!(sent(&written).lines().count(), 1);
}

/// #2694 self-review: one stored UID at each end of the UID range doesn't
/// buy a million windows: what the span adds is capped.
#[tokio::test]
async fn a_stored_span_adds_at_most_the_held_cap() {
    let windows = usize::try_from(crate::MAX_UID_WINDOWS * 16).expect("fits");
    let answers = vec!["* SEARCH 4294967295\r\n"; windows + 1];
    let (mut session, written) = scan_script(&answers);
    let scan = session
        .uid_search_newest_scan_held(u32::MAX, 1, 100, &[], usize::MAX, usize::MAX)
        .await
        .expect("scanned");
    assert!(scan.unanswered && !scan.capped);
    assert_eq!(sent(&written).lines().count(), windows);
}

/// #2699: a hostile `EXISTS` of 4,294,967,295 with every window of a keyed
/// search answered empty costs the window cap's round trips, not a million.
/// The scan says the windows below weren't asked (`unanswered`), and that
/// every one it asked was answered (`capped`), so what it found above them,
/// or nothing, is an answer for the newer messages only.
#[tokio::test]
async fn a_keyed_search_stops_at_the_window_cap() {
    let windows = usize::try_from(crate::MAX_UID_WINDOWS * 4).expect("fits");
    let mut answers = vec!["* SEARCH 4294967295\r\n"];
    answers.resize(windows + 1, "* SEARCH\r\n");
    let (mut session, written) = scan_script(&answers);
    let scan = session
        .uid_search_newest_scan(u32::MAX, 1, u32::MAX, &[crate::SearchKey::Unseen], 10)
        .await
        .expect("scanned");
    assert!(scan.unanswered && scan.capped);
    assert_eq!(scan.uids, vec![u32::MAX]);
    assert_eq!(sent(&written).lines().count(), windows);
}

/// #2694 self-review, #2699: a keyed search of a folder its caller holds
/// gets the held windows too, so a real folder it has read is still
/// searched to its end.
#[tokio::test]
async fn a_keyed_search_of_a_held_folder_reads_to_its_end() {
    let windows = usize::try_from(crate::MAX_UID_WINDOWS * 4).expect("fits");
    let mut answers = vec!["* SEARCH\r\n"; windows];
    answers.push("* SEARCH 5\r\n");
    let (mut session, written) = scan_script(&answers);
    let exists = u32::try_from((windows + 1) * 4096).expect("fits");
    let scan = session
        .uid_search_newest_scan_held(
            exists,
            1,
            u32::MAX,
            &[crate::SearchKey::Unseen],
            10,
            usize::try_from(exists).expect("fits"),
        )
        .await
        .expect("scanned");
    assert!(!scan.unanswered);
    assert_eq!(scan.uids, vec![5]);
    assert_eq!(sent(&written).lines().count(), windows + 1);
}

/// #2681 self-review: a caller whose stored mail spans more than the cap's
/// 4.2 million UIDs raises it by that span, so its folder is read to the
/// end.
#[tokio::test]
async fn a_held_folder_raises_the_window_cap_by_what_it_holds() {
    let base = usize::try_from(crate::MAX_UID_WINDOWS * 4).expect("fits");
    let span = 8 * 4096;
    let windows = base + 8;
    let answers = vec!["* SEARCH 4294967295\r\n"; windows + 1];
    let (mut session, written) = scan_script(&answers);
    let scan = session
        .uid_search_newest_scan_held(u32::MAX, 1, 100, &[], usize::MAX, span)
        .await
        .expect("scanned");
    assert!(scan.unanswered && !scan.capped);
    assert_eq!(sent(&written).lines().count(), windows);
}

/// #2681 self-review: a window that this reply's EXPUNGEs emptied may be
/// answered empty: the folder holds nothing now, which is an answer.
#[tokio::test]
async fn an_empty_search_after_every_message_is_expunged_is_an_answer() {
    let (mut session, _) =
        scan_script(&["* 3 EXPUNGE\r\n* 2 EXPUNGE\r\n* 1 EXPUNGE\r\n* SEARCH\r\n"]);
    let scan = session
        .uid_search_newest_scan(3, 1, 10, &[], usize::MAX)
        .await
        .expect("scanned");
    assert!(!scan.unanswered);
    assert!(scan.uids.is_empty());
}

/// #1506 review: a gap wider than one round of windows doesn't hide what is
/// below it: the scan goes on below where the first round stopped.
#[tokio::test]
async fn the_uid_scan_goes_on_below_the_window_cap() {
    let windows = usize::try_from(crate::MAX_UID_WINDOWS).expect("fits");
    let mut answers = vec!["* SEARCH\r\n"; windows];
    answers.push("* SEARCH 7\r\n");
    let (mut session, written) = scan_script(&answers);
    let uids = session
        .uid_search_newest_scan(0, 1, 50_000_000, &[], 1)
        .await
        .expect("scanned")
        .uids;
    assert_eq!(uids, [7]);
    assert_eq!(sent(&written).lines().count(), windows + 1);
}

/// #1506 review: the upward scan reads from `low`, oldest first, and when the
/// window cap cuts it, says which UID to go on from.
#[tokio::test]
async fn the_upward_uid_scan_resumes_where_the_cap_cut_it() {
    let (mut session, written) = scan_script(&["* SEARCH 3 1\r\n", "* SEARCH 5000\r\n"]);
    let scan = session.uid_scan_up(1, 5000).await.expect("scanned");
    assert_eq!(scan.uids, [1, 3, 5000]);
    assert_eq!(scan.next, None);
    assert_eq!(
        sent(&written),
        "A0001 UID SEARCH UID 1:4096\r\nA0002 UID SEARCH UID 4097:5000\r\n"
    );

    let windows = usize::try_from(crate::MAX_UID_WINDOWS).expect("fits");
    let mut answers = vec!["* SEARCH 9\r\n"];
    answers.resize(windows, "* SEARCH\r\n");
    let (mut session, written) = scan_script(&answers);
    let scan = session.uid_scan_up(1, 50_000_000).await.expect("scanned");
    assert_eq!(scan.uids, [9]);
    assert_eq!(
        scan.next,
        Some(1 + crate::MAX_UID_WINDOWS * crate::SEARCH_WINDOW)
    );
    assert_eq!(sent(&written).lines().count(), windows);
}

/// #1506 review: nothing to scan sends nothing.
#[tokio::test]
async fn the_upward_uid_scan_sends_nothing_for_an_empty_range() {
    let (mut session, written) = scan_script(&[]);
    for (low, high) in [(0, 10), (5, 4)] {
        let scan = session.uid_scan_up(low, high).await.expect("scanned");
        assert_eq!(scan, crate::UidScan::default());
    }
    assert!(sent(&written).is_empty());
}

// ---- #1401: header sync and unsolicited or repeated FETCH responses ----

/// The answers of a `UID FETCH` of UID 42 (and 43) as scripted lines.
async fn headers_for(lines: &[&str]) -> crate::FetchedHeaders {
    let mut script = Script::new();
    for line in lines {
        script = script.text(line);
    }
    let (mut session, _) = script.text("A0001 OK done\r\n").session();
    session.uid_fetch_headers(&[42, 43]).await.expect("fetched")
}

const FULL_43: &str = "* 13 FETCH (UID 43 FLAGS () INTERNALDATE \"24-Nov-2026 10:46:51 +0000\" \
     RFC822.SIZE 120 ENVELOPE (\"Wed, 24 Nov 2026 10:46:51 +0000\" \"Hi\" \
     ((\"A\" NIL \"a\" \"example.org\")) NIL NIL ((NIL NIL \"b\" \"example.net\")) \
     NIL NIL NIL \"<2@example.org>\"))\r\n";
const BAD_43: &str = "* 13 FETCH (UID 43 ENVELOPE (\"x\" \"y\"))\r\n";

/// #1401 item 2: an unsolicited `FETCH (FLAGS ...)` without a UID (a server
/// without QRESYNC, RFC 7162 §3.2.4) answers nothing we asked for.
#[tokio::test]
async fn an_unsolicited_flags_only_response_is_not_a_skipped_message() {
    let got = headers_for(&[
        "* 3 FETCH (FLAGS (\\Seen))\r\n",
        "* 4 FETCH (FLAGS (\\Seen) MODSEQ (9))\r\n",
        FULL_42,
        FULL_43,
    ])
    .await;
    assert!(got.skipped.is_empty(), "{:?}", got.skipped);
    let uids: Vec<_> = got.messages.iter().map(|m| m.uid).collect();
    assert_eq!(uids, [Some(42), Some(43)]);
}

/// #1401 item 2: a UID-less response that carries header items did answer
/// us, and we can't tell which message it was.
#[tokio::test]
async fn a_uid_less_response_with_an_envelope_is_still_skipped() {
    let got = headers_for(&[
        "* 3 FETCH (FLAGS (\\Seen) ENVELOPE (NIL \"Hi\" NIL NIL NIL NIL NIL NIL NIL NIL))\r\n",
        FULL_42,
        FULL_43,
    ])
    .await;
    assert_eq!(got.skipped, [None]);
    assert_eq!(got.messages.len(), 2);
}

/// #1401 item 3: a good copy of a UID outweighs a malformed one, whichever
/// comes first; malformed copies alone report the UID once.
#[tokio::test]
async fn a_good_copy_of_a_uid_is_never_also_skipped() {
    // Good, then malformed.
    let got = headers_for(&[FULL_42, FULL_43, BAD_43]).await;
    assert!(got.skipped.is_empty(), "{:?}", got.skipped);
    assert_eq!(got.messages.len(), 2);
    // Malformed, then good.
    let got = headers_for(&[BAD_43, FULL_42, FULL_43]).await;
    assert!(got.skipped.is_empty(), "{:?}", got.skipped);
    assert_eq!(got.messages.len(), 2);
    // Malformed, good, malformed.
    let got = headers_for(&[BAD_43, FULL_42, FULL_43, BAD_43]).await;
    assert!(got.skipped.is_empty(), "{:?}", got.skipped);
    // Malformed copies only: reported once.
    let got = headers_for(&[BAD_43, FULL_42, BAD_43, BAD_43]).await;
    assert_eq!(got.skipped, [Some(43)]);
    assert_eq!(got.messages.len(), 1);
    // A UID we didn't ask for, malformed: ignored.
    let got = headers_for(&[
        FULL_42,
        FULL_43,
        "* 14 FETCH (UID 99 ENVELOPE (\"x\" \"y\"))\r\n",
    ])
    .await;
    assert!(got.skipped.is_empty(), "{:?}", got.skipped);
    // A malformed response with no UID stays a skip.
    let got = headers_for(&[FULL_42, FULL_43, "* 14 FETCH (ENVELOPE (\"x\" \"y\"))\r\n"]).await;
    assert_eq!(got.skipped, [None]);
}

/// #1506 review: an unsolicited flags-only `FETCH` carrying a UID (a QRESYNC
/// server's `* 13 FETCH (UID 43 FLAGS (\Seen) MODSEQ (9))`) is not the good
/// copy: it neither hides a malformed answer for the UID nor clears one.
#[tokio::test]
async fn a_flags_only_copy_with_a_uid_does_not_hide_a_malformed_answer() {
    let flags = "* 13 FETCH (UID 43 FLAGS (\\Seen) MODSEQ (9))\r\n";
    for order in [[flags, BAD_43], [BAD_43, flags]] {
        let got = headers_for(&[FULL_42, order[0], order[1]]).await;
        assert_eq!(got.skipped, [Some(43)], "{order:?}");
    }
    // A real copy still outweighs the malformed one.
    let got = headers_for(&[FULL_42, flags, BAD_43, FULL_43]).await;
    assert!(got.skipped.is_empty(), "{:?}", got.skipped);
}

/// #1401 item 3, #1285: 99,000 malformed copies of one UID cost set
/// lookups, not scans, and report it once.
#[tokio::test]
async fn many_malformed_copies_of_one_uid_are_reported_once_quickly() {
    let mut script = Script::new();
    for _ in 0..99_000 {
        script = script.text(BAD_43);
    }
    let (mut session, _) = script.text("A0001 OK done\r\n").session();
    let started = Instant::now();
    let got = session.uid_fetch_headers(&[43]).await.expect("fetched");
    assert!(started.elapsed() < Duration::from_secs(30));
    assert_eq!(got.skipped, [Some(43)]);
}

/// #2709: a malformed flags reply for a UID outside what a flags fetch asked
/// for (an unsolicited one from the server) owes the caller nothing; one for
/// a UID it asked for, or with no UID, is still a skip. Both forms: a range
/// and a set.
#[tokio::test]
async fn an_unsolicited_malformed_flags_reply_is_not_a_skip() {
    let script = || {
        Script::new()
            .text("* 1 FETCH (UID 1 FLAGS (\\Seen))\r\n")
            .text("* 9 FETCH (UID 1000 FLAGS ((\\Seen))\r\n")
            .text("* 2 FETCH (UID 2 FLAGS ((\\Seen))\r\n")
            .text("* 3 FETCH (FLAGS ((\\Seen))\r\n")
            .text("A0001 OK done\r\n")
    };
    let (mut session, _) = script().session();
    let got = session.uid_fetch_flags(1, 2, None).await.expect("range");
    assert_eq!(got.skipped, [Some(2), None]);
    assert_eq!(got.updates.len(), 1);
    let (mut session, _) = script().session();
    let got = session
        .uid_fetch_flags_in(&[1, 2], None)
        .await
        .expect("set");
    assert_eq!(got.skipped, [Some(2), None]);
    let (mut session, _) = script().session();
    let got = session.uid_fetch_flags_of(&[1, 2]).await.expect("list");
    assert_eq!(got.skipped, [Some(2), None]);
}

// ---- #1511: over a cap while the server waits for our continuation -----

/// What the session wrote, as text.
fn sent(written: &Mutex<Vec<u8>>) -> String {
    String::from_utf8_lossy(&written.lock().expect("lock")).into_owned()
}

/// A command timeout far longer than any of these tests should take: a
/// session that waited for a tagged reply the server never sends (it waits
/// for our data) would time out instead of failing at once.
const LONG_TIMEOUT: Duration = Duration::from_secs(30);

/// The session failed with `ResponseTooLarge` well before the timeout, is
/// poisoned, wrote only `first_line`, and sends nothing more.
async fn poisoned_after_first_line(
    session: &mut Session,
    written: &Mutex<Vec<u8>>,
    started: Instant,
    error: Option<ImapError>,
    first_line: &str,
) {
    assert!(
        matches!(error, Some(ImapError::ResponseTooLarge)),
        "{error:?}"
    );
    assert!(
        started.elapsed() < Duration::from_secs(10),
        "no timeout wait"
    );
    assert!(session.is_poisoned());
    assert_eq!(sent(written), first_line, "nothing after the first line");
    // RFC 9051 §7.5: the server still waits for the rest of the command;
    // nothing more is ever sent on this connection.
    assert!(matches!(
        session.noop().await,
        Err(ImapError::ConnectionClosed)
    ));
    assert_eq!(sent(written), first_line, "the next command wrote nothing");
}

#[tokio::test]
async fn authenticate_plain_over_a_cap_before_the_continuation_sends_no_credentials() {
    let raw = include_str!(
        "../../../../tests/fixtures/imap/authenticate-over-cap-before-continuation.imap"
    );
    let (mut session, written) = Script::new()
        .text(raw)
        .session_as(&["IMAP4rev1", "AUTH=PLAIN"], LONG_TIMEOUT);
    let started = Instant::now();
    let auth = crate::ImapAuth::Password(crate::Secret::new("password"));
    let result = session.login("user@example.org", &auth).await;
    poisoned_after_first_line(
        &mut session,
        &written,
        started,
        result.err().map(|f| f.error),
        "A0001 AUTHENTICATE PLAIN\r\n",
    )
    .await;
}

#[tokio::test]
async fn authenticate_xoauth2_over_the_item_cap_before_the_continuation_sends_no_token() {
    let atoms = crate::parser::MAX_CAPABILITIES;
    let line = format!("* CAPABILITY{}\r\n", repeated("a", atoms));
    let count = crate::session::MAX_COMMAND_ITEMS / (atoms + 1) + 1;
    let (mut session, written) = Script::new()
        .text(&line.repeat(count))
        .text("+ \r\n")
        .text("A0001 OK done\r\n")
        .session_as(&["IMAP4rev1", "AUTH=XOAUTH2"], LONG_TIMEOUT);
    let started = Instant::now();
    let auth = crate::ImapAuth::XOAuth2(crate::Secret::new("token"));
    let result = session.login("user@example.org", &auth).await;
    poisoned_after_first_line(
        &mut session,
        &written,
        started,
        result.err().map(|f| f.error),
        "A0001 AUTHENTICATE XOAUTH2\r\n",
    )
    .await;
}

#[tokio::test]
async fn xoauth2_never_sends_its_empty_line_after_a_cap_error() {
    // The token goes after the first `+`; an error challenge would be a
    // second `+`, answered with an empty line. A flood before it ends the
    // session with the empty line unsent.
    let line = format!(
        "* CAPABILITY{}\r\n",
        repeated("a", crate::parser::MAX_CAPABILITIES + 1)
    );
    let (mut session, written) = Script::new()
        .text("+ \r\n")
        .text(&line)
        .text("+ eyJzdGF0dXMiOiI0MDEifQ==\r\n")
        .text("A0001 NO denied\r\n")
        .session_as(&["IMAP4rev1", "AUTH=XOAUTH2"], LONG_TIMEOUT);
    let auth = crate::ImapAuth::XOAuth2(crate::Secret::new("token"));
    let result = session.login("user@example.org", &auth).await;
    assert!(
        matches!(&result, Err(f) if matches!(f.error, ImapError::ResponseTooLarge)),
        "{result:?}"
    );
    assert!(session.is_poisoned());
    let text = sent(&written);
    let lines: Vec<&str> = text.split_inclusive("\r\n").collect();
    assert_eq!(lines.len(), 2, "the command and the token only: {lines:?}");
    assert_eq!(lines.first(), Some(&"A0001 AUTHENTICATE XOAUTH2\r\n"));
}

#[tokio::test]
async fn append_over_a_cap_before_the_continuation_sends_no_message_byte() {
    let line = format!(
        "* CAPABILITY{}\r\n",
        repeated("a", crate::parser::MAX_CAPABILITIES + 1)
    );
    let message = b"Subject: hi\r\n\r\nbody\r\n";
    let (mut session, written) = Script::new()
        .text(&line)
        .text("+ go ahead\r\n")
        .text("A0001 OK done\r\n")
        .session_as(&["IMAP4rev1"], LONG_TIMEOUT);
    let started = Instant::now();
    let result = session
        .append("Drafts", crate::AppendFlags::Draft, message)
        .await;
    let error = match result {
        Err(crate::ChangeError::Imap(e)) => Some(e),
        other => panic!("{other:?}"),
    };
    let first = format!(
        "A0001 APPEND Drafts (\\Seen \\Draft) {{{}}}\r\n",
        message.len()
    );
    poisoned_after_first_line(&mut session, &written, started, error, &first).await;
}

#[tokio::test]
async fn a_literal_argument_over_a_cap_before_the_continuation_is_never_sent() {
    // RFC 9051 §4.3: a non-ASCII password or folder name goes as a
    // synchronizing literal, sent only after the server's `+`.
    let line = format!(
        "* CAPABILITY{}\r\n",
        repeated("a", crate::parser::MAX_CAPABILITIES + 1)
    );
    let script = || {
        Script::new()
            .text(&line)
            .text("+ go ahead\r\n")
            .text("A0001 OK done\r\n")
    };

    let (mut session, written) = script().session_as(&["IMAP4rev1"], LONG_TIMEOUT);
    let started = Instant::now();
    let auth = crate::ImapAuth::Password(crate::Secret::new("pässword"));
    let result = session.login("user@example.org", &auth).await;
    let first = format!("A0001 LOGIN user@example.org {{{}}}\r\n", "pässword".len());
    poisoned_after_first_line(
        &mut session,
        &written,
        started,
        result.err().map(|f| f.error),
        &first,
    )
    .await;

    let (mut session, written) = script().session_as(&["IMAP4rev1"], LONG_TIMEOUT);
    let started = Instant::now();
    let result = session.create_folder("Entwürfe").await;
    let error = match result {
        Err(crate::ChangeError::Imap(e)) => Some(e),
        other => panic!("{other:?}"),
    };
    let first = format!("A0001 CREATE {{{}}}\r\n", "Entwürfe".len());
    poisoned_after_first_line(&mut session, &written, started, error, &first).await;
}

#[tokio::test]
async fn the_tagged_refusal_after_a_flood_before_the_continuation_still_poisons() {
    // The flood is followed by `NO` and no `+`: reading stopped at the cap,
    // so the refusal is never seen.
    let line = format!(
        "* CAPABILITY{}\r\n",
        repeated("a", crate::parser::MAX_CAPABILITIES + 1)
    );
    let (mut session, written) = Script::new()
        .text(&line)
        .text("A0001 NO no\r\n")
        .session_as(&["IMAP4rev1", "AUTH=PLAIN"], LONG_TIMEOUT);
    let started = Instant::now();
    let auth = crate::ImapAuth::Password(crate::Secret::new("password"));
    let result = session.login("user@example.org", &auth).await;
    poisoned_after_first_line(
        &mut session,
        &written,
        started,
        result.err().map(|f| f.error),
        "A0001 AUTHENTICATE PLAIN\r\n",
    )
    .await;
}

#[tokio::test]
async fn a_continuation_past_the_response_cap_still_poisons() {
    // The cap keeps `MAX_COMMAND_RESPONSES` untagged responses: a `+` right
    // after them is read and the exchange goes on; one more response before
    // it, and the cap fires first.
    let max = crate::session::MAX_COMMAND_RESPONSES;
    for (count, over) in [(max, false), (max + 1, true)] {
        let (mut session, written) = Script::new()
            .text(&"* 1 EXISTS\r\n".repeat(count))
            .text("+ \r\n")
            .text("A0001 OK [CAPABILITY IMAP4rev1] done\r\n")
            .session_as(&["IMAP4rev1", "AUTH=PLAIN"], LONG_TIMEOUT);
        let auth = crate::ImapAuth::Password(crate::Secret::new("password"));
        let result = session.login("user@example.org", &auth).await;
        if over {
            assert!(
                matches!(&result, Err(f) if matches!(f.error, ImapError::ResponseTooLarge)),
                "{result:?}"
            );
            assert!(session.is_poisoned());
            assert_eq!(sent(&written), "A0001 AUTHENTICATE PLAIN\r\n");
        } else {
            assert!(result.is_ok(), "{result:?}");
            assert!(!session.is_poisoned());
        }
    }
}

#[tokio::test]
async fn capabilities_at_the_cap_before_the_continuation_are_accepted() {
    // Exactly 512 atoms: under the per-response cap, so the exchange goes on.
    let line = format!(
        "* CAPABILITY{}\r\n",
        repeated("a", crate::parser::MAX_CAPABILITIES)
    );
    let (mut session, written) = Script::new()
        .text(&line)
        .text("+ \r\n")
        .text("A0001 OK [CAPABILITY IMAP4rev1] done\r\n")
        .session_as(&["IMAP4rev1", "AUTH=PLAIN"], LONG_TIMEOUT);
    let auth = crate::ImapAuth::Password(crate::Secret::new("password"));
    session
        .login("user@example.org", &auth)
        .await
        .expect("logged in");
    assert!(!session.is_poisoned());
    assert_eq!(
        sent(&written).matches("\r\n").count(),
        2,
        "credentials sent"
    );
}

// ---- #1512: an over-cap answer to a command that changes state ---------

/// The command failed with `ResponseTooLarge` although the server's reply
/// was `OK`: the session is poisoned, and the next command sends nothing.
async fn refused_and_poisoned(session: &mut Session, written: &Mutex<Vec<u8>>, error: ImapError) {
    assert!(matches!(error, ImapError::ResponseTooLarge), "{error:?}");
    assert!(session.is_poisoned(), "the server's state is unknown");
    let before = sent(written);
    assert!(matches!(
        session.noop().await,
        Err(ImapError::ConnectionClosed)
    ));
    assert_eq!(sent(written), before, "nothing more sent");
}

/// One `* CAPABILITY` response over the per-response cap.
fn over_cap_line() -> String {
    format!(
        "* CAPABILITY{}\r\n",
        repeated("a", crate::parser::MAX_CAPABILITIES + 1)
    )
}

#[tokio::test]
async fn an_over_cap_enabled_poisons_the_session() {
    // RFC 7162 §3.2.10, RFC 5161 §3.1: after ENABLE QRESYNC the server
    // sends VANISHED, which a client that thinks QRESYNC is off misreads.
    let raw = include_str!("../../../../tests/fixtures/imap/enable-over-cap.imap");
    let (mut session, written) = Script::new()
        .text(raw)
        .text("A0002 OK done\r\n")
        .session_as(&["IMAP4rev1", "QRESYNC"], LONG_TIMEOUT);
    let error = session.enable_qresync().await.expect_err("over the cap");
    refused_and_poisoned(&mut session, &written, error).await;
}

#[tokio::test]
async fn an_over_cap_select_poisons_the_session() {
    // RFC 9051 §6.3.2: the server has the folder selected after `OK`.
    let (mut session, written) = Script::new()
        .text(&over_cap_line())
        .text("A0001 OK [READ-WRITE] done\r\n")
        .text("A0002 OK done\r\n")
        .session_as(&["IMAP4rev1"], LONG_TIMEOUT);
    let error = session.select("INBOX").await.expect_err("over the cap");
    refused_and_poisoned(&mut session, &written, error).await;
}

#[tokio::test]
async fn an_over_cap_answer_after_the_last_login_segment_poisons_the_session() {
    // The server may have logged the session in (RFC 9051 §6.2.2, §6.2.3).
    let flood = over_cap_line();
    for (caps, password, script) in [
        (
            &["IMAP4rev1", "AUTH=PLAIN"][..],
            "password",
            Script::new()
                .text("+ \r\n")
                .text(&flood)
                .text("A0001 OK done\r\n"),
        ),
        (
            &["IMAP4rev1"][..],
            "password",
            Script::new().text(&flood).text("A0001 OK done\r\n"),
        ),
        (
            &["IMAP4rev1"][..],
            "pässword",
            Script::new()
                .text("+ \r\n")
                .text(&flood)
                .text("A0001 OK done\r\n"),
        ),
    ] {
        let (mut session, written) = script
            .text("A0002 OK done\r\n")
            .session_as(caps, LONG_TIMEOUT);
        let auth = crate::ImapAuth::Password(crate::Secret::new(password));
        let result = session.login("user@example.org", &auth).await;
        let error = result.err().map(|f| f.error).expect("over the cap");
        refused_and_poisoned(&mut session, &written, error).await;
    }
    // XOAUTH2 reaches its final read only after the error challenge
    // (RFC 7628 §3.2.3): the empty line is the last segment sent.
    let (mut session, written) = Script::new()
        .text("+ \r\n")
        .text("+ eyJzdGF0dXMiOiI0MDEifQ==\r\n")
        .text(&flood)
        .text("A0001 OK done\r\n")
        .text("A0002 OK done\r\n")
        .session_as(&["IMAP4rev1", "AUTH=XOAUTH2"], LONG_TIMEOUT);
    let auth = crate::ImapAuth::XOAuth2(crate::Secret::new("token"));
    let result = session.login("user@example.org", &auth).await;
    let error = result.err().map(|f| f.error).expect("over the cap");
    refused_and_poisoned(&mut session, &written, error).await;
}

#[tokio::test]
async fn a_noop_or_capability_over_a_cap_poisons_the_session() {
    // NOOP's EXISTS and EXPUNGE, and CAPABILITY's answer, drive what the
    // session does next: losing them while staying in step would desync.
    let (mut session, written) = Script::new()
        .text(&over_cap_line())
        .text("A0001 OK done\r\n")
        .session_as(&["IMAP4rev1"], LONG_TIMEOUT);
    let error = session.noop().await.expect_err("over the cap");
    refused_and_poisoned(&mut session, &written, error).await;

    let (mut session, written) = Script::new()
        .text(&over_cap_line())
        .text("A0001 OK done\r\n")
        .text("A0002 OK done\r\n")
        .session_as(&["IMAP4rev1"], LONG_TIMEOUT);
    let error = session
        .run_command("CAPABILITY", &[])
        .await
        .map(|_| ())
        .expect_err("over the cap");
    refused_and_poisoned(&mut session, &written, error).await;
}

#[tokio::test]
async fn an_over_cap_examine_poisons_the_session() {
    // RFC 9051 §6.3.3: after `OK` the server has the folder selected
    // read-only, as with SELECT.
    let (mut session, written) = Script::new()
        .text(&over_cap_line())
        .text("A0001 OK [READ-ONLY] done\r\n")
        .text("A0002 OK done\r\n")
        .session_as(&["IMAP4rev1"], LONG_TIMEOUT);
    let error = session
        .run_command("EXAMINE", &[Arg::Str(b"INBOX")])
        .await
        .map(|_| ())
        .expect_err("over the cap");
    refused_and_poisoned(&mut session, &written, error).await;
}

#[tokio::test]
async fn read_only_commands_over_a_cap_keep_the_session() {
    let flood = over_cap_line();
    let script = || {
        Script::new()
            .text(&flood)
            .text("A0001 OK done\r\n")
            .text("A0002 OK done\r\n")
            .session_as(&["IMAP4rev1"], LONG_TIMEOUT)
            .0
    };

    let mut session = script();
    let result = search(&mut session).await;
    assert!(
        matches!(result, Err(ImapError::ResponseTooLarge)),
        "{result:?}"
    );
    assert!(!session.is_poisoned(), "UID SEARCH");
    session.noop().await.expect("the next command runs");

    let mut session = script();
    let result = session.list_folders().await.map(|_| ());
    assert!(
        matches!(result, Err(ImapError::ResponseTooLarge)),
        "{result:?}"
    );
    assert!(!session.is_poisoned(), "LIST");
    session.noop().await.expect("the next command runs");

    // Lower case goes through the same label.
    let mut session = script();
    let result = session
        .run_command(
            "uid",
            &[Arg::Raw("fetch"), Arg::Raw("1"), Arg::Raw("FLAGS")],
        )
        .await
        .map(|_| ());
    assert!(
        matches!(result, Err(ImapError::ResponseTooLarge)),
        "{result:?}"
    );
    assert!(!session.is_poisoned(), "uid fetch");
    session.noop().await.expect("the next command runs");
}

#[tokio::test]
async fn a_mutating_uid_command_over_a_cap_poisons_the_session() {
    let (mut session, written) = Script::new()
        .text(&over_cap_line())
        .text("A0001 OK done\r\n")
        .session_as(&["IMAP4rev1"], LONG_TIMEOUT);
    let error = session
        .run_command(
            "UID",
            &[
                Arg::Raw("STORE"),
                Arg::Raw("1"),
                Arg::Raw("+FLAGS (\\Seen)"),
            ],
        )
        .await
        .map(|_| ())
        .expect_err("over the cap");
    refused_and_poisoned(&mut session, &written, error).await;
}

/// STARTTLS answered over a cap: the connection is consumed by the error,
/// so no session exists to reuse. Needs no change for #1512, and passed
/// before it: it guards the one state-changing command outside `run`,
/// which has no poisoning of its own. Played by a bare TCP server, as the
/// part before TLS is plain text.
#[tokio::test]
async fn an_over_cap_starttls_answer_leaves_no_connection() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let script = format!(
        "* OK hi\r\n* CAPABILITY IMAP4rev1 STARTTLS\r\nA0001 OK done\r\n{}A0002 OK begin\r\n",
        over_cap_line()
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let port = listener.local_addr().expect("addr").port();
    let server = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.expect("accept");
        stream.write_all(script.as_bytes()).await.expect("write");
        let mut sink = [0u8; 1024];
        while matches!(stream.read(&mut sink).await, Ok(n) if n > 0) {}
    });
    let mut config = crate::ImapConfig::new("localhost", port, crate::ImapSecurity::StartTls);
    config.command_timeout = Duration::from_secs(60);
    config.connect_timeout = Duration::from_secs(60);
    let result =
        Session::connect(&config, "test@example.org", &crate::Secret::new("password")).await;
    assert!(
        matches!(result, Err(ImapError::ResponseTooLarge)),
        "{:?}",
        result.err()
    );
    server.await.expect("server");
}

// ---- #3200: one capability token that isn't an atom ---------------------

/// The login answer carries capabilities in each of the three ways a
/// server sends them (a tagged code, an untagged response, an answer to
/// our own `CAPABILITY`), each with a token that isn't an atom. The token
/// is skipped, the rest kept, and the next command runs on the same
/// connection.
#[tokio::test]
async fn an_unreadable_capability_token_keeps_the_session() {
    for answer in [
        "A0001 OK [CAPABILITY IMAP4rev1 X\"FOO IDLE] done\r\n",
        "* CAPABILITY IMAP4rev1 X\"FOO IDLE\r\nA0001 OK done\r\n",
        "A0001 OK done\r\n* CAPABILITY IMAP4rev1 X-FOO[1] IDLE\r\nA0002 OK done\r\n",
        // A code with nothing readable is no code: the session asks.
        "A0001 OK [CAPABILITY (x) X\"Y] done\r\n* CAPABILITY IMAP4rev1 X\"FOO IDLE\r\nA0002 OK done\r\n",
        // #3200 review: so is an untagged list with nothing readable.
        "* CAPABILITY (x) X\"Y\r\nA0001 OK done\r\n* CAPABILITY IMAP4rev1 X\"FOO IDLE\r\nA0002 OK done\r\n",
    ] {
        let next = if answer.contains("A0002") {
            "A0003"
        } else {
            "A0002"
        };
        let (mut session, _) = Script::new()
            .text(answer)
            .text(&format!("* SEARCH 1\r\n{next} OK done\r\n"))
            .session_as(&["IMAP4rev1"], LONG_TIMEOUT);
        let auth = crate::ImapAuth::Password(crate::Secret::new("password"));
        let login = session.login("user@example.org", &auth).await;
        assert!(login.is_ok(), "{answer}: {login:?}");
        assert_eq!(session.capabilities(), ["IMAP4rev1", "IDLE"], "{answer}");
        assert!(!session.is_poisoned(), "{answer}");
        let result = search(&mut session).await;
        assert!(result.is_ok(), "{answer}: {result:?}");
        assert!(!session.is_poisoned(), "{answer}");
    }
}

/// An `ENABLED` whose only token is unreadable lists nothing, so QRESYNC is
/// read as not enabled (RFC 5161 §3.2), never as an error; a readable
/// QRESYNC next to a bad token is still on.
#[tokio::test]
async fn an_unreadable_enabled_token_is_not_an_error() {
    for (enabled, on) in [
        ("* ENABLED (x)\r\n", false),
        ("* ENABLED QRESYNC (x)\r\n", true),
    ] {
        let (mut session, _) = Script::new()
            .text(enabled)
            .text("A0001 OK done\r\n")
            .text("* SEARCH 1\r\nA0002 OK done\r\n")
            .session_as(&["IMAP4rev1", "QRESYNC"], LONG_TIMEOUT);
        let result = session.enable_qresync().await;
        assert!(
            matches!(result, Ok(got) if got == on),
            "{enabled}: {result:?}"
        );
        assert!(!session.is_poisoned(), "{enabled}");
        let next = search(&mut session).await;
        assert!(next.is_ok(), "{enabled}: {next:?}");
    }
}

/// Before TLS (a STARTTLS session, so anyone on the path can write these
/// lines), a mangled `STARTTLS` token is not `STARTTLS`: the session fails
/// closed, and nothing but `CAPABILITY` was sent in clear text, so no
/// credential. Skipping can only remove a capability, never add one.
#[tokio::test]
async fn a_mangled_starttls_token_fails_closed() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let script = "* OK hi\r\n* CAPABILITY IMAP4rev1 STARTTLS\" X\"STARTTLS\r\nA0001 OK done\r\n";
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let port = listener.local_addr().expect("addr").port();
    let server = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.expect("accept");
        stream.write_all(script.as_bytes()).await.expect("write");
        let mut got = Vec::new();
        let mut sink = [0u8; 1024];
        while let Ok(n @ 1..) = stream.read(&mut sink).await {
            got.extend_from_slice(sink.get(..n).unwrap_or_default());
        }
        got
    });
    let mut config = crate::ImapConfig::new("localhost", port, crate::ImapSecurity::StartTls);
    config.command_timeout = Duration::from_secs(60);
    config.connect_timeout = Duration::from_secs(60);
    let result =
        Session::connect(&config, "test@example.org", &crate::Secret::new("password")).await;
    assert!(
        matches!(result, Err(ImapError::StartTlsNotOffered)),
        "{:?}",
        result.err()
    );
    let got = server.await.expect("server");
    assert_eq!(String::from_utf8_lossy(&got), "A0001 CAPABILITY\r\n");
}

/// A scripted IMAP4rev2 server for `uid_search_newest_scan`: each answer is
/// the untagged lines for one window, in order (#1753).
fn rev2_scan_script(answers: &[&str]) -> Session {
    let mut script = Script::new();
    for (n, lines) in answers.iter().enumerate() {
        script = script
            .text(lines)
            .text(&format!("A{:04} OK done\r\n", n + 1));
    }
    script.session_as(&["IMAP4rev2"], Duration::from_secs(60)).0
}

/// #1753: an IMAP4rev2 server answers `UID SEARCH` with `* ESEARCH (TAG ..)
/// UID ALL <set>` (RFC 9051 §6.4.4, §7.3.4), not `* SEARCH`. Before the fix
/// every window read as empty: no new mail, and the CONDSTORE compare took
/// every stored message as expunged.
#[tokio::test]
async fn an_esearch_answer_is_read_on_an_imap4rev2_server() {
    // 5,000 messages: windows 905:* and 1:904.
    let mut session = rev2_scan_script(&[
        "* ESEARCH (TAG \"A0001\") UID ALL 4999:5000\r\n",
        "* ESEARCH (TAG \"A0002\") UID ALL 2:3,7\r\n",
    ]);
    let mut scan = session
        .uid_search_newest_scan(5_000, 1, 10_000, &[], usize::MAX)
        .await
        .expect("scanned");
    assert!(!scan.unanswered);
    scan.uids.sort_unstable();
    assert_eq!(scan.uids, [2, 3, 7, 4999, 5000]);
}

/// #1753: an ESEARCH with no `ALL` is an answer: nothing matched (RFC 9051
/// §6.4.4), unless the set searched holds mail (#2681); so is one without
/// the optional `(TAG ..)`. One for another
/// command, in sequence numbers (no `UID`), or that counts matches or holds
/// data it can't read without listing them, is not, and neither is no
/// answer at all: the window's UIDs are unknown, not absent.
#[tokio::test]
async fn only_this_commands_uid_esearch_answers_it() {
    for (answer, uids) in [
        ("* ESEARCH (TAG \"A0001\") UID\r\n", Vec::new()),
        ("* ESEARCH (TAG \"A0001\") UID COUNT 0\r\n", Vec::new()),
        ("* ESEARCH UID ALL 5\r\n", vec![5]),
        (
            "* ESEARCH (TAG \"A0001\") UID MODSEQ 917 ALL 5\r\n",
            vec![5],
        ),
        (
            "* ESEARCH (TAG \"A0001\") UID ALL 5 XEXT (1 2)\r\n",
            vec![5],
        ),
    ] {
        // No count: a scan by UID range, which can hold no message.
        let mut session = rev2_scan_script(&[answer]);
        let scan = session
            .uid_search_newest_scan(0, 1, 1_000, &[], usize::MAX)
            .await
            .expect("scanned");
        assert_eq!((scan.uids, scan.unanswered), (uids, false), "{answer:?}");
    }
    // #2681: a window of sequence numbers below `EXISTS` holds mail, so an
    // empty answer for it is broken: unknown, not "nothing there".
    for answer in [
        "* ESEARCH (TAG \"A0001\") UID\r\n",
        "* ESEARCH (TAG \"A0001\") UID COUNT 0\r\n",
    ] {
        let mut session = rev2_scan_script(&[answer]);
        let scan = session
            .uid_search_newest_scan(100, 1, 1_000, &[], usize::MAX)
            .await
            .expect("scanned");
        assert!(scan.uids.is_empty(), "{answer:?}");
        assert!(scan.unanswered, "{answer:?}");
    }
    for answer in [
        "* ESEARCH (TAG \"A0009\") UID ALL 5\r\n",
        "* ESEARCH (TAG \"A0001\") ALL 5\r\n",
        "* ESEARCH (TAG \"A0001\") UID ALL 1:*\r\n",
        "* ESEARCH (TAG \"A0001\") UID MIN 1 MAX 5000 COUNT 4200\r\n",
        "* ESEARCH (TAG \"A0001\") UID XEXT (1 2) ALL 5\r\n",
        "* ESEARCH (TAG \"A0001\") UID MODSEQ 917\r\n",
        "* ESEARCH (TAG \"A0001\") UID ALL 1:3 ALL 5\r\n",
        "",
    ] {
        let mut session = rev2_scan_script(&[answer]);
        let scan = session
            .uid_search_newest_scan(100, 1, 1_000, &[], usize::MAX)
            .await
            .expect("scanned");
        assert!(scan.uids.is_empty(), "{answer:?}");
        assert!(scan.unanswered, "{answer:?}");
    }
}

// ---- #1923: a window with no answer stops the scan where it is ---------

/// A scripted server with capabilities `caps` for the UID scans: each
/// answer is the untagged lines for one window, in order.
fn scan_script_as(caps: &[&str], answers: &[&str]) -> (Session, Arc<Mutex<Vec<u8>>>) {
    let mut script = Script::new();
    for (n, lines) in answers.iter().enumerate() {
        script = script
            .text(lines)
            .text(&format!("A{:04} OK done\r\n", n + 1));
    }
    script.session_as(caps, Duration::from_secs(60))
}

/// #1923: a sequence window with no keys lists messages that all exist
/// (RFC 9051 §2.3.1.2), so no answer is unknown even from an IMAP4rev1
/// server: the scan stops there with what it found above it, instead of
/// walking every window down to 1. With keys, no answer from a rev1 server
/// is nothing matched, and the scan goes on.
#[tokio::test]
async fn a_sequence_window_with_no_answer_stops_the_scan() {
    // 9,000 messages: windows 4905:*, 809:4904 and 1:808.
    let (mut session, written) = scan_script(&["* SEARCH 9000\r\n", "", "* SEARCH 1\r\n"]);
    let scan = session
        .uid_search_newest_scan(9_000, 1, 10_000, &[], usize::MAX)
        .await
        .expect("scanned");
    assert_eq!((scan.uids, scan.unanswered), (vec![9000], true));
    assert_eq!(sent(&written).lines().count(), 2, "{}", sent(&written));

    // The top window: nothing found, one command.
    let (mut session, written) = scan_script(&["", "* SEARCH 5\r\n", "* SEARCH 1\r\n"]);
    let scan = session
        .uid_search_newest_scan(9_000, 1, 10_000, &[], usize::MAX)
        .await
        .expect("scanned");
    assert_eq!((scan.uids, scan.unanswered), (Vec::new(), true));
    assert_eq!(sent(&written).lines().count(), 1, "{}", sent(&written));

    let keys = [crate::SearchKey::Unseen];
    let (mut session, written) = scan_script(&["* SEARCH 9000\r\n", "", "* SEARCH 1\r\n"]);
    let scan = session
        .uid_search_newest_scan(9_000, 1, 10_000, &keys, usize::MAX)
        .await
        .expect("scanned");
    assert_eq!((scan.uids, scan.unanswered), (vec![9000, 1], false));
    assert_eq!(sent(&written).lines().count(), 3);
}

/// #1923: the downward UID scan stops at the first window with an unknown
/// answer (here an ESEARCH it can't read). A UID window may hold nothing,
/// so a rev1 server leaving out an empty `* SEARCH` is nothing found.
#[tokio::test]
async fn a_uid_window_with_an_unknown_answer_stops_the_scan() {
    // Windows UID 5905:10000, 1809:5904 and 1:1808.
    for (caps, second) in [
        (["IMAP4rev1"], "* ESEARCH (TAG \"A0002\") UID ALL 3:\r\n"),
        (["IMAP4rev2"], ""),
        (["IMAP4rev1"], "* ESEARCH (TAG \"A0009\") UID ALL 3\r\n"),
    ] {
        let (mut session, written) =
            scan_script_as(&caps, &["* SEARCH 9000\r\n", second, "* SEARCH 1\r\n"]);
        let scan = session
            .uid_search_newest_scan(0, 1, 10_000, &[], usize::MAX)
            .await
            .expect("scanned");
        assert_eq!(
            (scan.uids, scan.unanswered),
            (vec![9000], true),
            "{second:?}"
        );
        assert_eq!(sent(&written).lines().count(), 2, "{second:?}");
    }

    let (mut session, written) = scan_script(&["", "", "* SEARCH 1\r\n"]);
    let scan = session
        .uid_search_newest_scan(0, 1, 10_000, &[], usize::MAX)
        .await
        .expect("scanned");
    assert_eq!((scan.uids, scan.unanswered), (vec![1], false));
    assert_eq!(sent(&written).lines().count(), 3);
}

/// #1923: a window with an unknown answer in a later round of the UID scan
/// stops it there: no further rounds.
#[tokio::test]
async fn an_unknown_window_in_a_later_round_stops_the_rounds() {
    let windows = usize::try_from(crate::MAX_UID_WINDOWS).expect("fits");
    let mut answers = vec!["* SEARCH\r\n"; windows];
    answers.push("* ESEARCH (TAG \"x\") UID ALL 3:\r\n");
    answers.resize(windows * 4, "* SEARCH 7\r\n");
    let (mut session, written) = scan_script(&answers);
    let scan = session
        .uid_search_newest_scan(0, 1, 50_000_000, &[], usize::MAX)
        .await
        .expect("scanned");
    assert_eq!((scan.uids, scan.unanswered), (Vec::new(), true));
    assert_eq!(sent(&written).lines().count(), windows + 1);
}

/// #1923: the upward UID scan stops at the first window with an unknown
/// answer and says to resume at its bottom: everything below was read.
#[tokio::test]
async fn the_upward_uid_scan_stops_at_an_unknown_window() {
    // Windows UID 1:4096, 4097:8192 and 8193:10000.
    let (mut session, written) = scan_script_as(
        &["IMAP4rev2"],
        &[
            "* ESEARCH (TAG \"A0001\") UID ALL 1:3\r\n",
            "",
            "* ESEARCH (TAG \"A0003\") UID ALL 9000\r\n",
        ],
    );
    let scan = session.uid_scan_up(1, 10_000).await.expect("scanned");
    assert_eq!(scan.uids, [1, 2, 3]);
    assert_eq!(scan.next, Some(4097));
    assert!(scan.unanswered);
    assert_eq!(sent(&written).lines().count(), 2);

    // A rev1 server leaving out the empty answers goes on to the top.
    let (mut session, _) = scan_script(&["* SEARCH 1\r\n", "", "* SEARCH 9000\r\n"]);
    let scan = session.uid_scan_up(1, 10_000).await.expect("scanned");
    assert_eq!(scan.uids, [1, 9000]);
    assert_eq!((scan.next, scan.unanswered), (None, false));
}

/// #1923 review: a UID scan that stops at its round cap with every window
/// answered empty is `capped`, so a caller reads it as "nothing found"; one
/// stopped at an unknown window is not.
#[tokio::test]
async fn a_scan_stopped_at_the_round_cap_is_capped_not_unknown() {
    let windows = usize::try_from(crate::MAX_UID_WINDOWS).expect("fits");
    let answers = vec!["* SEARCH\r\n"; windows * 4];
    let (mut session, _) = scan_script(&answers);
    let scan = session
        .uid_search_newest_scan(0, 1, 50_000_000, &[], usize::MAX)
        .await
        .expect("scanned");
    assert_eq!(
        (scan.uids, scan.unanswered, scan.capped),
        (Vec::new(), true, true)
    );

    let (mut session, _) = scan_script_as(&["IMAP4rev2"], &[""]);
    let scan = session
        .uid_search_newest_scan(0, 1, 50_000_000, &[], usize::MAX)
        .await
        .expect("scanned");
    assert_eq!(
        (scan.uids, scan.unanswered, scan.capped),
        (Vec::new(), true, false)
    );
}

/// #1923: an ESEARCH for another command is never expanded, so a range of
/// billions in it counts as one range and can't fail the command with
/// `ResponseTooLarge`; the window is unknown, not an error.
#[tokio::test]
async fn an_esearch_for_another_tag_with_billions_of_uids_is_one_item() {
    let mut session = rev2_scan_script(&["* ESEARCH (TAG \"other\") UID ALL 1:4000000000\r\n"]);
    let scan = session
        .uid_search_newest_scan(100, 1, 1_000, &[], usize::MAX)
        .await
        .expect("not ResponseTooLarge");
    assert_eq!((scan.uids, scan.unanswered), (Vec::new(), true));
}

// ---- #2052: text parts of messages never downloaded ---------------------

/// A scripted server whose answers are `answers`, one per command, each
/// ending with its tagged line; the session and what it writes.
fn text_script(answers: &[String]) -> (Session, Arc<Mutex<Vec<u8>>>) {
    let mut script = Script::new();
    for answer in answers {
        script = script.text(answer);
    }
    script.session_as(&["IMAP4rev1"], Duration::from_secs(60))
}

fn text(bytes: &[u8], cut: bool) -> crate::PartText {
    crate::PartText::Text {
        bytes: bytes.to_vec(),
        cut,
    }
}

/// RFC 9051 §6.4.5: one partial `BODY.PEEK[<part>]<0.262144>` per part
/// number, never `BODY[]` (which sets `\Seen` and brings every part) and
/// never the other parts; an answer for another part or another message
/// is not taken.
#[tokio::test]
async fn text_parts_are_asked_for_by_number_and_peeked() {
    let (mut session, written) = text_script(&[
        "* 1 FETCH (UID 7 BODY[1]<0> {5}\r\nhello)\r\n\
         * 2 FETCH (UID 8 BODY[2]<0> {5}\r\nwrong)\r\n\
         * 3 FETCH (UID 99 BODY[1]<0> {5}\r\nother)\r\n\
         * 2 FETCH (UID 8 BODY[1] {5}\r\nworld)\r\n\
         A0001 OK done\r\n"
            .into(),
        "* 3 FETCH (UID 9 BODY[1.1]<0> {3}\r\nabc)\r\nA0002 OK done\r\n".into(),
    ]);
    let got = session
        .uid_fetch_text_parts(&[(7, "1".into()), (9, "1.1".into()), (8, "1".into())])
        .await
        .expect("fetched");
    assert_eq!(
        got,
        [
            (7, text(b"hello", false)),
            (8, text(b"world", false)),
            (9, text(b"abc", false)),
        ]
    );
    let sent = sent(&written);
    assert!(
        sent.contains("A0001 UID FETCH 7,8 (UID BODY.PEEK[1]<0.262144>)\r\n"),
        "{sent}"
    );
    assert!(
        sent.contains("A0002 UID FETCH 9 (UID BODY.PEEK[1.1]<0.262144>)\r\n"),
        "{sent}"
    );
    assert!(
        !sent.contains("BODY[]") && !sent.contains("BODY.PEEK[]"),
        "{sent}"
    );
}

/// A refused command is asked again one message at a time: the message
/// the server refuses alone is `Refused` (so it isn't asked for again),
/// the others are read, and one it doesn't answer for is left out.
#[tokio::test]
async fn a_refused_text_part_is_singled_out() {
    let (mut session, written) = text_script(&[
        "A0001 NO cannot\r\n".into(),
        "* 1 FETCH (UID 7 BODY[1]<0> {2}\r\nok)\r\nA0002 OK done\r\n".into(),
        "A0003 NO cannot\r\n".into(),
        "A0004 OK nothing\r\n".into(),
    ]);
    let got = session
        .uid_fetch_text_parts(&[(7, "1".into()), (8, "1".into()), (6, "1".into())])
        .await
        .expect("fetched");
    assert_eq!(
        got,
        [(7, text(b"ok", false)), (8, crate::PartText::Refused)]
    );
    let sent = sent(&written);
    assert!(sent.contains("A0004 UID FETCH 6 "), "{sent}");
}

/// #2071 review: a refusal the server calls temporary (RFC 5530 §3:
/// `UNAVAILABLE`, `SERVERBUG`, `LIMIT`, `INUSE`) is about the server, not
/// a message. The call fails, whether the code comes for the whole command,
/// a lone message or a one-at-a-time retry, so no message is marked and a
/// later run asks again.
#[tokio::test]
async fn a_temporary_refusal_marks_no_message() {
    type Wanted = Vec<(u32, String)>;
    for code in ["UNAVAILABLE", "SERVERBUG", "LIMIT", "INUSE"] {
        let refusal = |tag: &str| format!("{tag} NO [{code}] try later\r\n");
        let cases: [(Vec<String>, Wanted); 3] = [
            (
                vec![refusal("A0001")],
                vec![(7, "1".into()), (8, "1".into())],
            ),
            (vec![refusal("A0001")], vec![(7, "1".into())]),
            (
                vec![
                    "A0001 NO cannot\r\n".into(),
                    "* 1 FETCH (UID 7 BODY[1]<0> {2}\r\nok)\r\nA0002 OK done\r\n".into(),
                    refusal("A0003"),
                ],
                vec![(7, "1".into()), (8, "1".into())],
            ),
        ];
        for (answers, wanted) in cases {
            let (mut session, _) = text_script(&answers);
            let got = session.uid_fetch_text_parts(&wanted).await;
            assert!(
                matches!(got, Err(ImapError::CommandFailed)),
                "{code} {wanted:?}: {got:?}"
            );
        }
    }
}

/// #2071 review: when every message of a refused command is refused alone
/// too, the server is refusing everything, not those messages: each is
/// `Later` (asked again in a later run), never `Refused`.
#[tokio::test]
async fn a_server_refusing_every_message_marks_none() {
    let (mut session, _) = text_script(&[
        "A0001 NO cannot\r\n".into(),
        "A0002 NO cannot\r\n".into(),
        "A0003 NO cannot\r\n".into(),
    ]);
    let got = session
        .uid_fetch_text_parts(&[(7, "1".into()), (8, "1".into())])
        .await
        .expect("fetched");
    assert_eq!(
        got,
        [(7, crate::PartText::Later), (8, crate::PartText::Later)]
    );
}

/// A server that ignores the partial and sends more: only the first
/// 256 KiB is kept, marked cut; one past the literal cap is read past and
/// that message is refused, and the session goes on.
#[tokio::test]
async fn a_text_part_over_the_cap_is_cut_or_refused() {
    let cap = crate::TEXT_PART_MAX_OCTETS as usize;
    let script = Script::new()
        .literal(7, "BODY[1]", cap + 10)
        .text("A0001 OK done\r\n")
        .literal(8, "BODY[1]", cap + 128 * 1024)
        .text("A0002 OK done\r\n")
        .text("* 1 FETCH (UID 9 BODY[1] {2}\r\nok)\r\nA0003 OK done\r\n");
    let (mut session, _) = script.session_as(&["IMAP4rev1"], Duration::from_secs(60));
    let got = session
        .uid_fetch_text_parts(&[(7, "1".into())])
        .await
        .expect("fetched");
    assert_eq!(got.len(), 1);
    match &got[0] {
        (7, crate::PartText::Text { bytes, cut: true }) => assert_eq!(bytes.len(), cap),
        other => panic!("not cut: {other:?}"),
    }
    let got = session
        .uid_fetch_text_parts(&[(8, "1".into())])
        .await
        .expect("read past");
    assert_eq!(got, [(8, crate::PartText::Refused)]);
    let got = session
        .uid_fetch_text_parts(&[(9, "1".into())])
        .await
        .expect("the session goes on");
    assert_eq!(got, [(9, text(b"ok", false))]);
}

/// A part number that isn't digits and dots is never sent.
#[tokio::test]
async fn a_bad_part_number_is_not_sent() {
    let (mut session, written) = text_script(&[]);
    for bad in ["", "1.", "1]<0.1> BODY[]", "HEADER", "1.TEXT"] {
        assert!(matches!(
            session.uid_fetch_text_parts(&[(7, bad.into())]).await,
            Err(ImapError::InvalidInput)
        ));
    }
    assert!(sent(&written).is_empty());
}

// ---- #2465: a NUL in a quoted LIST name -------------------------------

#[tokio::test]
async fn a_list_entry_with_a_nul_is_skipped_and_the_session_kept() {
    let (mut session, _) = Script::new()
        // Before the real folders, with attributes that must not reach them.
        .text("* LIST (\\Trash) \"/\" \"Arc\0hive\"\r\n")
        .text("* LIST (\\Noselect) \"/\" \"IN\0BOX\"\r\n")
        .text("* LIST () \"/\" {7}\r\nSen\0t\0x\r\n")
        .text(&list_line("Archive"))
        .text("* LIST () \"/\" \"\0\"\r\n")
        .text("* LIST () \"/\" \"\"\r\n")
        .text("* LIST () \"\0\" \"Flat\"\r\n")
        .text(&list_line("INBOX"))
        .text("A0001 OK done\r\n")
        .text("A0002 OK done\r\n")
        .session();
    let folders = session.list_folders().await.expect("listed");
    // An entry whose name holds a NUL, quoted or literal, is skipped, not
    // renamed into another folder; an empty name is no folder; a NUL
    // delimiter is none.
    let raw: Vec<&str> = folders.iter().map(|f| f.raw_name.as_str()).collect();
    assert_eq!(raw, ["Archive", "Flat", "INBOX"]);
    // A literal name with a NUL, stored before, is kept, not removed.
    assert!(
        folders.skipped.contains("Sen\0t\0x"),
        "{:?}",
        folders.skipped
    );
    // `\Trash` and `\Noselect` from the skipped entries reach no folder.
    for folder in &folders {
        assert!(folder.attributes.is_empty(), "{folder:?}");
        assert_ne!(
            folder.role,
            Some(mailcrane_store::FolderRole::Trash),
            "{folder:?}"
        );
    }
    assert!(folders.iter().all(|f| !f.raw_name.contains('\0')));
    assert!(!session.is_poisoned());
    session.noop().await.expect("the next command runs");
}

// ---- #2466: a FETCH for the message without its body -------------------

#[tokio::test]
async fn a_body_answered_nil_is_no_body_not_gone() {
    let (mut session, _) = Script::new()
        .text("* 1 FETCH (UID 7 BODY[] NIL)\r\n")
        .text("A0001 OK done\r\n")
        .text("A0002 OK done\r\n")
        .session();
    let result = session.uid_fetch_body(7).await;
    assert!(matches!(result, Err(ImapError::NoBody)), "{result:?}");
    // The connection is fine.
    assert!(!session.is_poisoned());
    session.noop().await.expect("the next command runs");
}

#[tokio::test]
async fn a_fetch_without_the_body_item_is_no_body() {
    for answer in [
        "* 1 FETCH (UID 7 FLAGS (\\Seen))\r\n",
        // Unreadable, but for this UID: the message is there.
        "* 1 FETCH (UID 7 ENVELOPE (\"only\" \"two\"))\r\n",
    ] {
        let (mut session, _) = Script::new()
            .text(answer)
            .text("A0001 OK done\r\n")
            .session();
        let result = session.uid_fetch_body(7).await;
        assert!(
            matches!(result, Err(ImapError::NoBody)),
            "{answer}: {result:?}"
        );
    }
}

#[tokio::test]
async fn a_body_from_a_non_zero_origin_only_is_no_body() {
    // #2278 reads past `BODY[]<500>`: the client asked for origin 0, so the
    // fragment is not the body. The message is there; ask again later.
    let (mut session, _) = Script::new()
        .text("* 1 FETCH (UID 7 BODY[]<500> {3}\r\nabc)\r\n")
        .text("A0001 OK done\r\n")
        .text("A0002 OK done\r\n")
        .session();
    let result = session.uid_fetch_body(7).await;
    assert!(matches!(result, Err(ImapError::NoBody)), "{result:?}");
    assert!(!session.is_poisoned());
    session.noop().await.expect("the next command runs");
    // A whole body after the fragment, in the same answer, is still taken.
    let (mut session, _) = Script::new()
        .text("* 1 FETCH (UID 7 BODY[]<500> {3}\r\nabc)\r\n")
        .text("* 1 FETCH (UID 7 BODY[] {5}\r\nwhole)\r\n")
        .text("A0001 OK done\r\n")
        .session();
    assert_eq!(
        session.uid_fetch_body(7).await.expect("answered"),
        Some(b"whole".to_vec())
    );
}

#[tokio::test]
async fn an_empty_body_and_a_body_after_a_nil_one_are_kept() {
    // `BODY[] ""` is a body, an empty one: not NoBody.
    let (mut session, _) = Script::new()
        .text("* 1 FETCH (UID 7 BODY[] \"\")\r\n")
        .text("A0001 OK done\r\n")
        .session();
    assert_eq!(
        session.uid_fetch_body(7).await.expect("answered"),
        Some(Vec::new())
    );
    // A NIL answer, then a full one for the same UID: the full one counts.
    let (mut session, _) = Script::new()
        .text("* 1 FETCH (UID 7 BODY[] NIL)\r\n")
        .literal(7, "BODY[]", 3)
        .text("A0001 OK done\r\n")
        .session();
    assert_eq!(
        session.uid_fetch_body(7).await.expect("answered"),
        Some(b"xxx".to_vec())
    );
}

#[tokio::test]
async fn no_fetch_for_the_uid_is_still_none() {
    // Another message's answer, or none at all: the message is gone.
    for answer in ["", "* 1 FETCH (UID 8 BODY[] NIL)\r\n"] {
        let (mut session, _) = Script::new()
            .text(answer)
            .text("A0001 OK done\r\n")
            .session();
        assert_eq!(
            session.uid_fetch_body(7).await.expect("answered"),
            None,
            "{answer}"
        );
    }
}

#[tokio::test]
async fn a_message_expunged_in_the_same_answer_is_gone_not_no_body() {
    // #2466 self-review: a flags update, then the message's expunge.
    for (answer, gone) in [
        (
            "* 3 FETCH (UID 7 FLAGS (\\Deleted))\r\n* 3 EXPUNGE\r\n",
            true,
        ),
        (
            "* 3 FETCH (UID 7 FLAGS (\\Deleted))\r\n* VANISHED 5:8\r\n",
            true,
        ),
        // An earlier message goes: 7 is now number 2, and 2 goes too.
        (
            "* 3 FETCH (UID 7 FLAGS (\\Deleted))\r\n* 1 EXPUNGE\r\n* 2 EXPUNGE\r\n",
            true,
        ),
        // Another message goes: 7 is still there.
        ("* 3 FETCH (UID 7 FLAGS (\\Seen))\r\n* 4 EXPUNGE\r\n", false),
        (
            "* 3 FETCH (UID 7 FLAGS (\\Seen))\r\n* VANISHED 8\r\n",
            false,
        ),
    ] {
        let (mut session, _) = Script::new()
            .text(answer)
            .text("A0001 OK done\r\n")
            .session();
        let result = session.uid_fetch_body(7).await;
        if gone {
            assert!(matches!(result, Ok(None)), "{answer}: {result:?}");
        } else {
            assert!(
                matches!(result, Err(ImapError::NoBody)),
                "{answer}: {result:?}"
            );
        }
    }
}

// ---- #1917: every short line read past counts --------------------------

#[test]
fn an_endless_run_of_short_lines_ends_at_the_budget_not_the_timeout() {
    // `* 1 FETCH (A {0}` then `a {0}` over and over: no over-long line, so
    // nothing was charged but the framed part. Forty-eight times the budget is
    // sent; the skip must stop near the budget, poisoned, without reading
    // the rest.
    let limits = Limits {
        max_line: 1024,
        max_literal: 64 * 1024,
        max_command_bytes: 1024 * 1024,
    };
    let total = 48 * 1024 * 1024;
    let script = past_the_frame_cap("{0}\r\n", "a {0}\r\n", total).text("A0001 OK done\r\n");
    let (mut session, read) = script.session_with(limits);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    let first = runtime.block_on(search(&mut session));
    assert!(
        matches!(first, Err(ImapError::ResponseTooLarge)),
        "{first:?}"
    );
    assert!(session.is_poisoned(), "stopped at the budget, not in step");
    assert!(
        read.load(Ordering::Relaxed) < total / 2,
        "read {} of {total}",
        read.load(Ordering::Relaxed)
    );
}

#[test]
fn a_big_real_answer_of_small_lines_is_read_past_in_step() {
    // A QRESYNC SELECT of a huge folder: far more than twice the command
    // budget of small lines, then the tagged reply. The skip must not poison
    // the session (#1917 review).
    let limits = Limits {
        max_line: 1024,
        max_literal: 64 * 1024,
        max_command_bytes: 1024 * 1024,
    };
    let script = past_the_frame_cap("{0}\r\n", "a {0}\r\n", 5 * 1024 * 1024)
        .text("A0001 OK done\r\n")
        .text("A0002 OK done\r\n");
    let (first, poisoned, second) = search_then_noop_in_time(script, limits).expect("in time");
    assert!(
        matches!(first, Err(ImapError::ResponseTooLarge)),
        "{first:?}"
    );
    assert!(!poisoned, "read past, in step");
    assert!(second.is_ok(), "{second:?}");
}

#[test]
fn an_answer_of_small_lines_over_the_budget_is_still_read_past_in_step() {
    // The answer goes a little over the command budget, then ends: the skip
    // has to get to the tagged reply, with its own count of short lines.
    let limits = Limits {
        max_line: 1024,
        max_literal: 64 * 1024,
        max_command_bytes: 1024 * 1024,
    };
    let script = past_the_frame_cap("{0}\r\n", "a {0}\r\n", 1024 * 1024 + 4096)
        .text("A0001 OK done\r\n")
        .text("A0002 OK done\r\n");
    let (first, poisoned, second) = search_then_noop_in_time(script, limits).expect("in time");
    assert!(
        matches!(first, Err(ImapError::ResponseTooLarge)),
        "{first:?}"
    );
    assert!(!poisoned, "read past, in step");
    assert!(second.is_ok(), "{second:?}");
}

// ---- #1795: a FLAGS or PERMANENTFLAGS line over the line cap ----------

/// `count` keywords of 12 characters, each followed by a space.
fn keywords(count: usize) -> String {
    (0..count).map(|i| format!("$kw{i:08} ")).collect()
}

/// A `SELECT` answer whose first line is `line` (with its line end).
fn select_with(line: &str) -> Script {
    Script::new()
        .text(line)
        .text("* 3 EXISTS\r\n* OK [UIDVALIDITY 7] ok\r\n* OK [UIDNEXT 4] ok\r\n")
        .text("* OK [HIGHESTMODSEQ 99] ok\r\n")
        .text("A0001 OK [READ-WRITE] selected\r\n")
        .text("A0002 OK done\r\n")
}

async fn selected_ok(script: Script) -> crate::fetch::SelectInfo {
    let (mut session, _) = script.session();
    let info = session.select("INBOX").await.expect("selected");
    assert_eq!((info.exists, info.uidvalidity, info.uidnext), (3, 7, 4));
    assert_eq!(info.highestmodseq, Some(99));
    assert!(!session.is_poisoned());
    session.noop().await.expect("the next command runs");
    info
}

#[tokio::test]
async fn a_flags_line_over_the_line_cap_is_cut_and_the_select_succeeds() {
    // 8,000 keywords, about 94 KiB against a 64 KiB cap.
    let line = format!("* FLAGS ({}\\Seen)\r\n", keywords(8_000));
    assert!(line.len() > 64 * 1024);
    let info = selected_ok(select_with(&line)).await;
    // No PERMANENTFLAGS line: all keywords may be stored.
    assert!(info.custom_keywords);
}

#[tokio::test]
async fn a_permanentflags_line_over_the_cap_with_its_star_cut_off_still_lists_it() {
    // Dovecot lists `\*` last (#1795 review): it is past the cut, but the line is read whole.
    let line = format!(
        "* OK [PERMANENTFLAGS (\\Seen {}\\*)] limited\r\n",
        keywords(8_000)
    );
    let info = selected_ok(select_with(&line)).await;
    assert!(info.custom_keywords);
    assert_eq!(info.permanent_labels, [false; 5]);
}

#[tokio::test]
async fn a_permanentflags_line_over_the_cap_keeps_labels_and_star_listed_past_the_cut() {
    let line = format!(
        "* OK [PERMANENTFLAGS (\\Seen {}$Label3 $label5 $label3 \\*)] limited\r\n",
        keywords(8_000)
    );
    let info = selected_ok(select_with(&line)).await;
    assert!(info.custom_keywords);
    assert_eq!(info.permanent_labels, [false, false, true, false, true]);
}

#[tokio::test]
async fn a_permanentflags_line_over_the_cap_without_a_star_lists_no_keywords() {
    let line = format!(
        "* OK [PERMANENTFLAGS (\\Seen {}$label2)] limited\r\n",
        keywords(8_000)
    );
    let info = selected_ok(select_with(&line)).await;
    assert!(!info.custom_keywords);
    assert_eq!(info.permanent_labels, [false, true, false, false, false]);
}

#[tokio::test]
async fn a_permanentflags_line_over_the_cap_keeps_what_its_first_bytes_list_and_the_labels_after_them(
) {
    let line = format!(
        "* OK [PERMANENTFLAGS (\\Seen \\* $label1 {}$label2)] limited\r\n",
        keywords(8_000)
    );
    let info = selected_ok(select_with(&line)).await;
    assert!(info.custom_keywords);
    // `$label2` is past the cut, and still listed.
    assert_eq!(info.permanent_labels, [true, true, false, false, false]);
}

#[tokio::test]
async fn a_lower_case_flags_line_over_the_cap_is_cut_too() {
    let flags = format!("* flags ({}\\Seen)\r\n", keywords(8_000));
    selected_ok(select_with(&flags)).await;
    let permanent = format!(
        "* ok [permanentflags (\\* $label3 {}\\Seen)]\r\n",
        keywords(8_000)
    );
    let info = selected_ok(select_with(&permanent)).await;
    assert!(info.custom_keywords);
    assert_eq!(info.permanent_labels, [false, false, true, false, false]);
}

#[tokio::test]
async fn both_flags_lines_over_the_cap_in_one_select_succeed() {
    let flags = format!("* FLAGS ({}\\Seen)\r\n", keywords(8_000));
    let permanent = format!("* OK [PERMANENTFLAGS (\\* {}\\Seen)]\r\n", keywords(8_000));
    let info = selected_ok(select_with(&format!("{flags}{permanent}"))).await;
    assert!(info.custom_keywords);
}

#[tokio::test]
async fn a_flags_line_over_the_cap_in_the_middle_of_the_answer_is_cut_too() {
    // Not the first line of the answer: the line is read past from the
    // start of its own response.
    let line = format!("* FLAGS ({}\\Seen)\r\n", keywords(8_000));
    let script = Script::new()
        .text("* 3 EXISTS\r\n")
        .text(&line)
        .text("* OK [UIDVALIDITY 7] ok\r\n* OK [UIDNEXT 4] ok\r\n")
        .text("* OK [HIGHESTMODSEQ 99] ok\r\n")
        .text("A0001 OK [READ-WRITE] selected\r\n")
        .text("A0002 OK done\r\n");
    selected_ok(script).await;
}

#[tokio::test]
async fn a_flags_line_at_the_line_cap_is_cut_but_one_under_it_is_framed_whole() {
    let limits = Limits {
        max_line: 1024,
        ..Limits::default()
    };
    // Padded with one-byte keywords to `len` bytes before the line end.
    let line = |len: usize| {
        let head = "* OK [PERMANENTFLAGS (\\Seen ";
        let tail = ")]";
        let pad = len - head.len() - tail.len();
        let words = "a ".repeat(pad / 2);
        let odd = "b".repeat(pad % 2);
        format!("{head}{words}{odd}{tail}\r\n")
    };
    for len in [1022usize, 1023, 1024, 1025, 3000] {
        let text = line(len);
        assert_eq!(text.len(), len + 2);
        let (mut session, _) = select_with(&text).session_with(limits);
        let info = session
            .select("INBOX")
            .await
            .unwrap_or_else(|e| panic!("line of {len}: {e:?}"));
        assert_eq!(info.exists, 3, "line of {len}");
        assert!(!info.custom_keywords, "line of {len}");
        assert!(!session.is_poisoned());
    }
}

#[tokio::test]
async fn a_flags_line_over_the_cap_keeps_its_star_when_the_cut_falls_after_it() {
    let limits = Limits {
        max_line: 1024,
        ..Limits::default()
    };
    let text = format!(
        "* OK [PERMANENTFLAGS (\\Seen \\* {})]\r\n",
        "a ".repeat(2000)
    );
    let (mut session, _) = select_with(&text).session_with(limits);
    let info = session.select("INBOX").await.expect("selected");
    assert!(info.custom_keywords);
}

#[tokio::test]
async fn a_flags_line_with_eight_bit_keywords_over_the_cap_is_cut() {
    let words: String = (0..8_000).map(|i| format!("é{i:09} ")).collect();
    let line = format!("* FLAGS ({words}\\Seen)\r\n");
    selected_ok(select_with(&line)).await;
}

#[tokio::test]
async fn a_flags_line_over_the_cap_ending_in_a_literal_poisons() {
    // A flag list has no literal: what follows could not be framed.
    let line = format!("* FLAGS ({}\\Seen) {{5}}\r\n", keywords(8_000));
    let (mut session, _) = select_with(&line).session();
    let result = session.select("INBOX").await;
    assert!(matches!(result, Err(ImapError::Protocol)), "{result:?}");
    assert!(session.is_poisoned());
}

#[tokio::test]
async fn a_flags_line_over_the_cap_ending_in_a_brace_is_still_a_flags_line() {
    // Not a literal (`}` alone): the end of the line, as the framer reads it.
    let line = format!("* FLAGS ({}\\Seen) }}\r\n", keywords(8_000));
    selected_ok(select_with(&line)).await;
}

#[tokio::test]
async fn a_flags_line_over_the_long_line_limit_still_fails_quickly() {
    let (mut session, read) = Script::new()
        .text("* FLAGS (")
        .fill_with(b'a', 8 * 1024 * 1024)
        .session();
    let result = session.select("INBOX").await;
    assert!(matches!(result, Err(ImapError::LineTooLong)), "{result:?}");
    assert!(session.is_poisoned());
    let read = read.load(Ordering::SeqCst);
    assert!(read < 1024 * 1024 + 64 * 1024, "read {read} bytes");
}

#[tokio::test]
async fn a_flags_line_over_the_command_budget_fails_with_the_budget_error() {
    let limits = Limits {
        max_line: 1024,
        max_literal: 4096,
        max_command_bytes: 64 * 1024,
    };
    let (mut session, read) = Script::new()
        .text("* FLAGS (")
        .fill_with(b'a', 8 * 1024 * 1024)
        .session_with(limits);
    let result = session.select("INBOX").await;
    assert!(
        matches!(result, Err(ImapError::ResponseTooLarge)),
        "{result:?}"
    );
    assert!(session.is_poisoned());
    assert!(read.load(Ordering::SeqCst) < 256 * 1024);
}

#[tokio::test]
async fn a_flags_line_without_a_flag_list_over_the_cap_poisons() {
    let line = format!("* FLAGS {}\r\n", "a".repeat(100 * 1024));
    let (mut session, _) = select_with(&line).session();
    let result = session.select("INBOX").await;
    assert!(matches!(result, Err(ImapError::Protocol)), "{result:?}");
}

#[tokio::test]
async fn a_message_with_a_huge_keyword_list_in_a_flags_fetch_is_read_past() {
    // The per-message `FETCH (FLAGS ...)` line was read past already
    // (#1751): pinned here for #1795. The message is dropped from the
    // answer, the next one is read, and the session goes on.
    let long = format!("* 1 FETCH (UID 1 FLAGS (\\Seen {}))\r\n", keywords(8_000));
    let (mut session, _) = Script::new()
        .text(&long)
        .text("* 2 FETCH (UID 2 FLAGS (\\Seen))\r\n")
        .text("A0001 OK done\r\n")
        .text("A0002 OK done\r\n")
        .session();
    let first = session.uid_fetch_flags(1, 2, None).await;
    assert!(matches!(first, Err(ImapError::LineTooLong)), "{first:?}");
    assert!(!session.is_poisoned());
    session.noop().await.expect("the next command runs");
}

#[tokio::test]
async fn other_untagged_lines_over_the_line_cap_still_fail_and_poison() {
    // #1795, same root cause: every other line the client reads for what
    // it says is refused whole, not cut. A cut `* LIST` would name another
    // folder, a cut `* STATUS` or `* NAMESPACE` would give wrong counts or
    // prefixes, and none of them is a list of names the client only looks
    // up. Only `* FLAGS` and `PERMANENTFLAGS` are cut.
    for start in [
        "* LIST (\\HasNoChildren) \"/\" ",
        "* LSUB () \"/\" ",
        "* STATUS ",
        "* NAMESPACE ((\"\" \"/\")) NIL NIL ",
        "* CAPABILITY IMAP4rev1 ",
        "* ID (\"name\" ",
        "* ENABLED ",
        "* OK [CAPABILITY IMAP4rev1 ",
        "* SEARCH 1 ",
    ] {
        let mut conn = Connection::new(
            Box::new(Script::new().text(start).fill(100 * 1024).text("\r\n")),
            Limits::default(),
        );
        conn.begin_command();
        let result = conn.read_response().await;
        assert!(
            matches!(result, Err(ImapError::LineTooLong)),
            "{start}: {result:?}"
        );
        assert!(conn.is_poisoned(), "{start}");
    }
}

#[tokio::test]
async fn a_keyword_ending_exactly_where_the_cut_falls_is_kept() {
    let limits = Limits {
        max_line: 1024,
        ..Limits::default()
    };
    // `$label2` ends at byte `max_line - 4`, the end of the kept head.
    let head = "* OK [PERMANENTFLAGS (\\* ";
    let want = 1024 - 4 - "$label2".len();
    let gap = want - head.len();
    let filler = if gap % 2 == 1 {
        format!("bbb {}", "a ".repeat((gap - 4) / 2))
    } else {
        "a ".repeat(gap / 2)
    };
    let text = format!("{head}{filler}$label2 {})]\r\n", "z ".repeat(2000));
    assert_eq!(text.find("$label2").map(|at| at + 7), Some(1024 - 4));
    let (mut session, _) = select_with(&text).session_with(limits);
    let info = session.select("INBOX").await.expect("selected");
    assert!(info.custom_keywords);
    assert_eq!(info.permanent_labels, [false, true, false, false, false]);
}

// ---- #3193: a `* VANISHED` line that can't be read ---------------------

/// #3193: a `* VANISHED` line with a UID of 0 (RFC 9051 §9, `nz-number`)
/// lowered the count by an unknown amount, so the scan's window numbers are
/// unknown: the scan says it went unanswered and asks nothing more. Before
/// the fix the line failed the command with a parse error.
#[tokio::test]
async fn a_scan_with_an_unreadable_vanished_line_is_unanswered() {
    for first in [
        "* VANISHED 0\r\n* SEARCH 9000 8999\r\n",
        "* SEARCH 9000 8999\r\n* VANISHED 1:0\r\n",
    ] {
        let (mut session, written) = scan_script(&[first, "* SEARCH 5\r\n", ""]);
        let scan = session
            .uid_search_newest_scan(9_000, 1, 10_000, &[], usize::MAX)
            .await
            .expect("scanned");
        assert!(scan.unanswered, "{first:?}");
        assert!(scan.uids.is_empty(), "{first:?}: {:?}", scan.uids);
        assert_eq!(sent(&written).lines().count(), 1, "{first:?}");
        assert!(!session.is_poisoned(), "{first:?}");
    }
}

/// #3193: the session forgets the count it knew, so the next scan doesn't
/// start from it, and the connection stays usable.
#[tokio::test]
async fn an_unreadable_vanished_line_forgets_the_count() {
    let (mut session, _) = Script::new()
        .text("* VANISHED 0\r\n")
        .text("A0001 OK done\r\n")
        .text("A0002 OK done\r\n")
        .session();
    session.conn.known_exists = Some(4096);
    session.noop().await.expect("the command runs");
    assert_eq!(session.conn.known_exists, None);
    assert!(!session.is_poisoned());
    session.noop().await.expect("the next command runs");
}

/// #3193: a body fetch answered for its UID, beside a `VANISHED` line that
/// can't be read, is `NoBody` (ask again), never "gone".
#[tokio::test]
async fn a_body_fetch_with_an_unreadable_vanished_line_is_no_body() {
    let (mut session, _) = Script::new()
        .text("* 1 FETCH (UID 7 FLAGS (\\Seen))\r\n* VANISHED 7:0\r\n")
        .text("A0001 OK done\r\n")
        .text("A0002 OK done\r\n")
        .session();
    let result = session.uid_fetch_body(7).await;
    assert!(matches!(result, Err(ImapError::NoBody)), "{result:?}");
    assert!(!session.is_poisoned());
    session.noop().await.expect("the next command runs");
}
