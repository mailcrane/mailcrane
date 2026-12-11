//! #612: a refresh through the FFI (`SyncEngine::sync_folder`, the apps'
//! pull-to-refresh) picks up a message moved away on another device, with
//! each strategy the server supports. Against the testkit's fake IMAP.

use super::prefetch_tests::{imap_engine, raws, runtime_for_fakes};
use super::*;
use mailcrane_testkit::{FakeImap, Quirk};

#[test]
fn a_refresh_drops_a_message_moved_away_elsewhere() {
    for quirk in [None, Some(Quirk::NoQresync), Some(Quirk::NoCondstore)] {
        let runtime = runtime_for_fakes();
        let imap = runtime.block_on(async {
            let mut builder = FakeImap::builder()
                .user("alice@example.org", "pw")
                .folder("INBOX", raws(5));
            if let Some(quirk) = quirk {
                builder = builder.quirk(quirk);
            }
            builder.start().await.expect("fake imap")
        });
        let dir = tempfile::tempdir().expect("tempdir");
        let (_lease, engine, path, inbox) = imap_engine(&dir, &imap);
        assert_eq!(engine.sync_folder(inbox.0), Ok(5), "{quirk:?}");
        // A second refresh stores the folder's HIGHESTMODSEQ where the server
        // has one, so the next refresh runs QRESYNC or CONDSTORE, not the
        // compare a first sync leaves behind.
        assert_eq!(engine.sync_folder(inbox.0), Ok(0), "{quirk:?}");
        let modseq = Store::open(&path)
            .expect("store")
            .get_folder(inbox)
            .expect("read")
            .expect("folder")
            .details
            .highestmodseq;
        assert_eq!(
            modseq.is_some(),
            quirk != Some(Quirk::NoCondstore),
            "{quirk:?}"
        );

        // Another device moves message 3 to Archive: the Inbox on the server
        // no longer has it (the QA scenario in #612).
        runtime.block_on(imap.mailbox().expunge("INBOX", 3));

        // One pull-to-refresh, and the stored Inbox is the server's.
        assert_eq!(engine.sync_folder(inbox.0), Ok(0), "{quirk:?}");
        let stored = Store::open(&path)
            .expect("store")
            .list_uids(inbox)
            .expect("uids");
        let on_server: Vec<u32> = runtime
            .block_on(imap.mailbox().messages("INBOX"))
            .iter()
            .map(|m| m.uid)
            .collect();
        assert_eq!(stored, on_server, "{quirk:?}");
        assert!(!stored.contains(&3), "{quirk:?}");
    }
}

/// #1246: a refresh first repairs a snippet a sync before #1244 left as an
/// HTML document's tags, and still syncs.
#[test]
fn a_refresh_repairs_an_old_html_snippet() {
    let runtime = runtime_for_fakes();
    let imap = runtime.block_on(async {
        FakeImap::builder()
            .user("alice@example.org", "pw")
            .folder("INBOX", raws(2))
            .start()
            .await
            .expect("fake imap")
    });
    let dir = tempfile::tempdir().expect("tempdir");
    let (_lease, engine, path, inbox) = imap_engine(&dir, &imap);
    assert_eq!(engine.sync_folder(inbox.0), Ok(2));
    let store = Store::open(&path).expect("store");
    let id = store.list_messages(inbox, 10, 0).expect("list")[0].id;
    let conn = rusqlite::Connection::open(&path).expect("open");
    conn.execute(
        "UPDATE messages SET snippet = '<HTML> <BODY> Hello Ann' WHERE id = ?1",
        [id.0],
    )
    .expect("snippet");
    conn.execute(
        "INSERT INTO snippet_repairs (message_id) VALUES (?1)",
        [id.0],
    )
    .expect("queue");

    assert_eq!(engine.sync_folder(inbox.0), Ok(0));
    let header = store.get_message_header(id).expect("read").expect("header");
    assert_eq!(header.details.snippet, "Hello Ann");
    let left: i64 = conn
        .query_row("SELECT count(*) FROM snippet_repairs", [], |r| r.get(0))
        .expect("count");
    assert_eq!(left, 0);
}
