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
        let read = Arc::clone(&self.read);
        let session = Session::from_io(Box::new(self), &["IMAP4rev1"], Duration::from_secs(60));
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
async fn whole_bodies_past_the_command_budget_fail_before_the_next_is_read() {
    let limits = Limits::default();
    let mut script = Script::new();
    for _ in 0..3 {
        script = script.literal(1, "BODY[]", limits.max_literal);
    }
    let (mut session, read) = script.text("A0001 OK done\r\n").session();
    assert!(matches!(
        session.noop().await,
        Err(ImapError::ResponseTooLarge)
    ));
    // The framer holds at most one frame: the second body is refused as
    // soon as its size is announced, so the third is never read.
    let read = read.load(Ordering::Relaxed);
    assert!(
        read < limits.max_literal + limits.max_line + 8192,
        "read {read}"
    );
    assert!(session.is_poisoned(), "the next use reconnects");
}

#[tokio::test]
async fn unsolicited_bodies_count_against_the_budget() {
    let limits = Limits::default();
    // Two thirds of the budget each, sent to a flags-only fetch.
    let len = limits.max_command_bytes / 3 * 2;
    let (mut session, read) = Script::new()
        .literal(1, "BODY[]", len)
        .literal(2, "BODY[]", len)
        .text("A0001 OK done\r\n")
        .session();
    assert!(matches!(
        session.uid_fetch_flags(1, 10, None).await,
        Err(ImapError::ResponseTooLarge)
    ));
    assert!(read.load(Ordering::Relaxed) < 2 * len);
    assert!(session.is_poisoned());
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
async fn a_body_at_the_budget_fits_and_one_byte_more_does_not() {
    let limits = Limits {
        max_literal: 1024,
        max_command_bytes: 1024,
        ..Limits::default()
    };
    let reply = "A0001 OK done\r\n";
    let total = |len: usize| {
        format!("* 1 FETCH (UID 1 BODY[] {{{len}}}\r\n)\r\n").len() + len + reply.len()
    };
    for (extra, ok) in [(0usize, true), (1, false)] {
        // Everything the command reads, the reply included, is the budget.
        let want = limits.max_command_bytes + extra;
        let len = (want - 100..want)
            .find(|&len| total(len) == want)
            .expect("a length that adds up");
        let script = Script::new().literal(1, "BODY[]", len).text(reply);
        let mut conn = Connection::new(Box::new(script), limits);
        conn.begin_command();
        let mut result = Ok(());
        for _ in 0..2 {
            if let Err(e) = conn.read_response().await {
                result = Err(e);
                break;
            }
        }
        assert_eq!(result.is_ok(), ok, "extra {extra}: {result:?}");
    }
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
        .session();
    // The batch comes back empty (so the caller marks it tried and doesn't
    // loop on it), and the session is dropped: the rest is unread.
    let bodies = session
        .uid_fetch_complete_bodies(&[1, 2])
        .await
        .expect("skipped, not failed");
    assert!(bodies.is_empty());
    assert!(session.is_poisoned());
    let read = read.load(Ordering::Relaxed);
    assert!(read < len / 2, "read {read}");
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
    assert!(started.elapsed() < Duration::from_secs(5));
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
    assert!(started.elapsed() < Duration::from_secs(5));
    assert_eq!(got.messages.len(), 99_990);
    assert_eq!(
        got.messages.first().and_then(|m| m.size),
        None,
        "first copy wins"
    );
    assert!(got.messages.iter().all(|m| m.uid != Some(100_000)));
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
