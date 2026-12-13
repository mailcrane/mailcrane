//! #1441 path 8: the apps' search finds a message by an attachment's file
//! name once its header is synced, with no body downloaded. Against the
//! testkit's fake IMAP server; never a real mailbox.

use super::prefetch_tests::{imap_engine, runtime_for_fakes};
use super::*;
use crate::search::search_messages;
use mailcrane_store::BodyState;
use mailcrane_testkit::FakeImap;

const WITH_FILE: &[u8] = b"Message-ID: <q3@example.org>\r\nFrom: Bob <bob@example.org>\r\n\
Date: Mon, 1 Jan 2024 10:00:00 +0000\r\nSubject: Numbers\r\nMIME-Version: 1.0\r\n\
Content-Type: multipart/mixed; boundary=\"b\"\r\n\r\n--b\r\nContent-Type: text/plain\r\n\r\n\
See attached.\r\n--b\r\nContent-Type: application/pdf\r\n\
Content-Disposition: attachment; filename=\"Q3-report.pdf\"\r\n\
Content-Transfer-Encoding: base64\r\n\r\nJVBERi0=\r\n--b--\r\n";

const PLAIN: &[u8] = b"Message-ID: <p@example.org>\r\nFrom: Bob <bob@example.org>\r\n\
Date: Mon, 1 Jan 2024 11:00:00 +0000\r\nSubject: Lunch\r\n\r\nNoon?\r\n";

#[test]
fn search_finds_a_message_by_its_file_name_before_the_body_is_downloaded() {
    let runtime = runtime_for_fakes();
    let imap = runtime.block_on(async {
        FakeImap::builder()
            .user("alice@example.org", "pw")
            .folder("INBOX", vec![WITH_FILE.to_vec(), PLAIN.to_vec()])
            .start()
            .await
            .expect("fake imap")
    });
    let dir = tempfile::tempdir().expect("tempdir");
    let (_lease, engine, path, inbox) = imap_engine(&dir, &imap);
    assert_eq!(engine.sync_folder(inbox.0), Ok(2));
    let store = Store::open(&path).expect("store");
    let account = store
        .get_folder(inbox)
        .expect("read")
        .expect("folder")
        .details
        .account_id;

    let found =
        search_messages(path.clone(), account.0, None, "q3-report".into(), 50, 0).expect("search");
    assert_eq!(found.len(), 1, "found by its file name");
    assert_eq!(found[0].subject, "Numbers");
    let row = store
        .get_message_header(MessageId(found[0].id))
        .expect("get")
        .expect("row");
    assert_eq!(row.body_state, BodyState::None, "headers only");
    assert!(
        search_messages(path, account.0, None, "report".into(), 50, 0)
            .expect("search")
            .iter()
            .all(|m| m.subject == "Numbers")
    );
}
