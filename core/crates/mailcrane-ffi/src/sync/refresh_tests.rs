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
        let (engine, path, inbox) = imap_engine(&dir, &imap);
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
