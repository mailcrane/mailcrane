//! No secret store installed yet (#2347): a background sync or send that
//! starts before the app's setup is a temporary failure, like no network,
//! never a refused login.

use super::tests::Collect;
use super::*;
use crate::secrets::uninstall_for_test;
use mailcrane_store::{FolderId, NewAccount, NewFolder};

/// A database with one IMAP account and its Inbox. Nothing listens on the
/// port: the store is missing before anything connects.
fn account_and_inbox(name: &str) -> (String, AccountId, FolderId) {
    let path = std::env::temp_dir().join(format!(
        "mailcrane-ffi-no-store-{name}-{}.db",
        std::process::id()
    ));
    let _ = std::fs::remove_file(&path);
    let store = Store::open(&path).expect("store");
    let account = store
        .insert_account(&NewAccount {
            display_name: "Alice".into(),
            email: "alice@example.org".into(),
            imap_host: "localhost".into(),
            imap_port: 1,
            imap_security: Security::Tls,
            smtp_host: "localhost".into(),
            smtp_port: 1,
            smtp_security: Security::Tls,
            username: "alice@example.org".into(),
        })
        .expect("account");
    let folder = store
        .upsert_folder(&NewFolder {
            account_id: account,
            remote_name: "INBOX".into(),
            display_name: "INBOX".into(),
            delimiter: Some("/".into()),
            role: None,
            uidvalidity: None,
            uidnext: None,
            highestmodseq: None,
            is_subscribed: true,
            selectable: true,
            virtual_role: None,
        })
        .expect("folder");
    (path.to_string_lossy().into_owned(), account, folder)
}

fn reported_kinds(listener: &Collect) -> Vec<SyncErrorKind> {
    listener
        .0
        .lock()
        .expect("events")
        .iter()
        .filter_map(|event| match event {
            CoreEvent::SyncError { kind, .. } => Some(*kind),
            _ => None,
        })
        .collect()
}

#[test]
fn a_sync_with_no_secret_store_is_a_network_failure_not_a_refused_login() {
    let (path, _account, folder) = account_and_inbox("sync");
    let _lease = uninstall_for_test();
    let collect = Arc::new(Collect::default());
    let engine = SyncEngine::new(path, collect.clone());

    assert_eq!(
        engine.sync_folder(folder.0),
        Err(SyncFailure::Failed {
            kind: SyncErrorKind::Network
        })
    );
    let kinds = reported_kinds(&collect);
    assert!(!kinds.contains(&SyncErrorKind::Auth), "reported {kinds:?}");
}

#[test]
fn an_imap_login_with_no_secret_store_is_a_network_failure() {
    let (path, account, _folder) = account_and_inbox("login");
    let store = Store::open(&path).expect("store");
    let _lease = uninstall_for_test();

    assert!(matches!(
        imap_login(&store, account, None),
        Err(events::SyncErrorKind::Network)
    ));
}

#[test]
fn sending_the_outbox_with_no_secret_store_is_a_network_failure() {
    let (path, account, _folder) = account_and_inbox("outbox");
    let _lease = uninstall_for_test();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");

    assert_eq!(
        runtime
            .block_on(crate::outbox::send_outbox(path, account.0))
            .err(),
        Some(SyncFailure::Failed {
            kind: SyncErrorKind::Network
        })
    );
}
