//! A message moved on the server after it was indexed (#748): opening the
//! stale row says it's gone, not that a folder is, and the move can be
//! followed to the copy in its new folder.

#![cfg(test)]

use mailcrane_core::events::{CoreEvent, EventListener, SyncErrorKind};
use mailcrane_core::sync::{FolderSyncer, SyncConfig};
use mailcrane_imap::{save_folders, ImapConfig, ImapSecurity, Secret, Session};
use mailcrane_store::{FolderId, NewAccount, Security, Store};
use mailcrane_testkit::FakeImap;
use std::time::Duration;

const USER: &str = "alice@example.org";
const PASSWORD: &str = "app-password-example";

struct Quiet;

impl EventListener for Quiet {
    fn on_event(&self, _: CoreEvent) {}
}

fn release() -> Vec<u8> {
    b"From: Bob <bob@example.com>\r\n\
      To: Alice <alice@example.org>\r\n\
      Subject: Release notes\r\n\
      Date: Tue, 24 Nov 2026 10:00:00 +0100\r\n\
      Message-ID: <release-1@mail.example.com>\r\n\
      \r\n\
      The release is out.\r\n"
        .to_vec()
}

fn other() -> Vec<u8> {
    b"From: Carol <carol@example.com>\r\n\
      To: Alice <alice@example.org>\r\n\
      Subject: Lunch\r\n\
      Date: Tue, 24 Nov 2026 11:00:00 +0100\r\n\
      Message-ID: <lunch-1@mail.example.com>\r\n\
      \r\n\
      Lunch?\r\n"
        .to_vec()
}

async fn setup(imap: &FakeImap) -> (Store, Session, mailcrane_store::AccountId) {
    let store = Store::open_in_memory().expect("store");
    let account = store
        .insert_account(&NewAccount {
            display_name: "Alice".into(),
            email: USER.into(),
            imap_host: "localhost".into(),
            imap_port: 993,
            imap_security: Security::Tls,
            smtp_host: "localhost".into(),
            smtp_port: 465,
            smtp_security: Security::Tls,
            username: USER.into(),
        })
        .expect("account");
    let mut config = ImapConfig::new("localhost", imap.addr().port(), ImapSecurity::ImplicitTls)
        .with_extra_root_cert(imap.root_cert_der().to_vec());
    config.command_timeout = Duration::from_secs(10);
    let mut session = Session::connect(&config, USER, &Secret::new(PASSWORD))
        .await
        .expect("connects");
    let listed = session.list_folders().await.expect("list");
    save_folders(&store, account, &listed).expect("save");
    (store, session, account)
}

fn folder(store: &Store, account: mailcrane_store::AccountId, name: &str) -> FolderId {
    store
        .list_folders(account)
        .expect("folders")
        .into_iter()
        .find(|f| f.details.remote_name == name)
        .map(|f| f.id)
        .unwrap_or_else(|| panic!("{name} listed"))
}

#[tokio::test]
async fn a_message_moved_on_the_server_is_gone_here_and_found_where_it_went() {
    let imap = FakeImap::builder()
        .user(USER, PASSWORD)
        .folder("INBOX", vec![release(), other()])
        .folder("Archive", Vec::new())
        .start()
        .await
        .expect("fake imap starts");
    let (store, mut session, account) = setup(&imap).await;
    let inbox = folder(&store, account, "INBOX");
    let archive = folder(&store, account, "Archive");
    let mut syncer =
        FolderSyncer::new(&store, &mut session, &Quiet, account, SyncConfig::default());
    // Indexed, headers only, as a search hit would be.
    syncer.sync_folder(inbox).await.expect("inbox");
    let stale = store
        .list_messages(inbox, 10, 0)
        .expect("list")
        .into_iter()
        .find(|m| m.details.subject == "Release notes")
        .expect("indexed")
        .id;
    // Moved on the server by another client; Archive syncs, Inbox hasn't yet.
    assert!(
        imap.mailbox()
            .move_messages("INBOX", |uid| uid == 1, "Archive")
            .await
    );
    syncer.sync_folder(archive).await.expect("archive");

    // Opening the stale row: the message is gone, not a folder.
    let err = syncer.fetch_body(stale).await.expect_err("gone");
    assert_eq!(err.kind(), SyncErrorKind::MessageGone);
    // And it's followed to the copy in Archive.
    let copy = store.moved_copy(stale).expect("read").expect("found");
    let header = store.get_message_header(copy).expect("read").expect("row");
    assert_eq!(header.details.folder_id, archive);
    syncer.fetch_body(copy).await.expect("the copy opens");
}

#[tokio::test]
async fn a_message_expunged_on_the_server_is_gone_with_no_copy() {
    let imap = FakeImap::builder()
        .user(USER, PASSWORD)
        .folder("INBOX", vec![release(), other()])
        .folder("Archive", Vec::new())
        .start()
        .await
        .expect("fake imap starts");
    let (store, mut session, account) = setup(&imap).await;
    let inbox = folder(&store, account, "INBOX");
    let mut syncer =
        FolderSyncer::new(&store, &mut session, &Quiet, account, SyncConfig::default());
    syncer.sync_folder(inbox).await.expect("inbox");
    let stale = store.list_messages(inbox, 10, 0).expect("list")[1].id;
    imap.mailbox().expunge("INBOX", 1).await;
    let gone = store.list_messages(inbox, 10, 0).expect("list");
    let target = gone
        .iter()
        .find(|m| m.details.subject == "Release notes")
        .map_or(stale, |m| m.id);
    let err = syncer.fetch_body(target).await.expect_err("gone");
    assert_eq!(err.kind(), SyncErrorKind::MessageGone);
    assert_eq!(store.moved_copy(target).expect("read"), None);
    // The folder's next sync removes the row.
    syncer.sync_folder(inbox).await.expect("resync");
    assert!(store.get_message_header(target).expect("read").is_none());
}
