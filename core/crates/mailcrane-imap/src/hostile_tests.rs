//! A hostile or odd server (#1285, #1286, #1287). The server's output is
//! scripted in advance, since the tags are known (`A0001`, `A0002`, ...);
//! large literals are generated as they are read, and the bytes the session
//! read are counted, so a test can tell what was buffered.

use crate::connection::Connection;
use crate::parser::{Limits, Response, StatusKind, Untagged};
use crate::{ImapError, Session, PREFETCH_MAX_OCTETS};
use std::collections::VecDeque;
use std::io;
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::{Duration, Instant};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};

enum Part {
    /// These bytes, read from the offset.
    Bytes(Vec<u8>, usize),
    /// This many filler bytes.
    Fill(usize),
}

/// The server's whole output, then end of stream. What the client writes is
/// accepted and dropped.
struct Script {
    parts: VecDeque<Part>,
    read: Arc<AtomicUsize>,
}

impl Script {
    fn new() -> Self {
        Self {
            parts: VecDeque::new(),
            read: Arc::new(AtomicUsize::new(0)),
        }
    }

    fn text(mut self, text: &str) -> Self {
        self.parts
            .push_back(Part::Bytes(text.as_bytes().to_vec(), 0));
        self
    }

    fn fill(mut self, len: usize) -> Self {
        self.parts.push_back(Part::Fill(len));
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
}

const FILLER: [u8; 8192] = [b'x'; 8192];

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
                Part::Fill(left) => {
                    let n = (*left).min(buf.remaining()).min(FILLER.len());
                    buf.put_slice(FILLER.get(..n).unwrap_or_default());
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
        Poll::Ready(Ok(buf.len()))
    }

    fn poll_flush(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }

    fn poll_shutdown(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }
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
        session.noop().await,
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

/// Runs `script` on its own thread: NOOP, then NOOP again. Gives the two
/// results and whether the session was poisoned in between, or `None` if it
/// took over 30 s (a skip that never yields can't be stopped by a tokio
/// timeout, so the test waits on a channel instead). A linear skip takes
/// well under a second even in a debug build; the old one took hours.
#[allow(clippy::type_complexity)]
fn two_noops_in_time(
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
            let first = session.noop().await;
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
    let (first, poisoned, second) = two_noops_in_time(script, SKIP_LIMITS).expect("done in time");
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
    let (first, poisoned, second) = two_noops_in_time(script, SKIP_LIMITS).expect("done in time");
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
    let result = session.noop().await;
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
    let result = session.noop().await;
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
    let result = session.noop().await;
    refused_and_in_step(session, &read, len, result).await;
}

#[tokio::test]
async fn vanished_ranges_add_up_to_the_command_total() {
    let line = format!("* VANISHED {}1\r\n", "1,".repeat(30_000));
    let (mut session, read, len) = flood(&line, crate::session::MAX_COMMAND_ITEMS / 30_000 + 1);
    let result = session.noop().await;
    refused_and_in_step(session, &read, len, result).await;
}

#[tokio::test]
async fn envelope_addresses_add_up_to_the_command_total() {
    // 3,000 `To` addresses a response (under the node cap), 4 items each.
    let to = "(NIL NIL \"a\" \"b\")".repeat(3_000);
    let line =
        format!("* 1 FETCH (UID 1 ENVELOPE (NIL NIL NIL NIL NIL ({to}) NIL NIL NIL NIL))\r\n");
    let (mut session, read, len) = flood(&line, crate::session::MAX_COMMAND_ITEMS / 12_000 + 1);
    let result = session.noop().await;
    refused_and_in_step(session, &read, len, result).await;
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
    let result = session.noop().await;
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
        let result = session.noop().await;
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
            .uid_search_newest(5_000, 1, 10_000, &[], usize::MAX)
            .await
            .expect("scanned");
        assert_eq!(uids, [5000, 4999, 3, 2], "EXISTS {exists}");
    }
}
