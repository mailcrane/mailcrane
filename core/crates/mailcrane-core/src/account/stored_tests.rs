//! Stored-account login and folder refresh against the testkit's fake IMAP
//! server (#520). Never a real mailbox.

use super::*;
use crate::secrets::{Secret as StoredSecret, SecretError, SecretKey};
use mailcrane_store::{NewAccount, Security};
use mailcrane_testkit::FakeImap;
use std::sync::Mutex;

const USER: &str = "alice@example.org";
const PASSWORD: &str = "s3cret-value";

/// Secrets in memory, for these tests.
#[derive(Default)]
struct Secrets(Mutex<Vec<(String, Vec<u8>)>>);

impl SecretStore for Secrets {
    // Not shared: work runs in the caller (#1816).
    fn shared(&self) -> Option<std::sync::Arc<dyn SecretStore>> {
        None
    }
    fn put(&self, key: &SecretKey, value: &StoredSecret) -> Result<(), SecretError> {
        let mut all = self.0.lock().expect("lock");
        all.retain(|(k, _)| k != key.as_str());
        all.push((key.as_str().to_owned(), value.expose().to_vec()));
        Ok(())
    }
    fn get(&self, key: &SecretKey) -> Result<Option<StoredSecret>, SecretError> {
        Ok(self
            .0
            .lock()
            .expect("lock")
            .iter()
            .find(|(k, _)| k == key.as_str())
            .map(|(_, v)| StoredSecret::new(v.clone())))
    }
    fn delete(&self, key: &SecretKey) -> Result<(), SecretError> {
        self.0
            .lock()
            .expect("lock")
            .retain(|(k, _)| k != key.as_str());
        Ok(())
    }
}

#[derive(Default)]
struct Events(Mutex<Vec<CoreEvent>>);

impl EventListener for Events {
    fn on_event(&self, event: CoreEvent) {
        if let Ok(mut events) = self.0.lock() {
            events.push(event);
        }
    }
}

async fn fake(folders: &[&str]) -> FakeImap {
    let mut builder = FakeImap::builder().user(USER, PASSWORD);
    for name in folders {
        builder = builder.folder(*name, Vec::new());
    }
    builder.start().await.expect("fake imap starts")
}

/// An account on `imap` with `password` in `secrets`.
fn account(store: &Store, secrets: &Secrets, imap: &FakeImap, password: &str) -> AccountId {
    let id = store
        .insert_account(&NewAccount {
            display_name: "Alice".into(),
            email: USER.into(),
            imap_host: "localhost".into(),
            imap_port: imap.addr().port(),
            imap_security: Security::Tls,
            smtp_host: "localhost".into(),
            smtp_port: 587,
            smtp_security: Security::Starttls,
            username: USER.into(),
        })
        .expect("account");
    secrets
        .put(
            &SecretKey::account_password(id.0),
            &StoredSecret::new(password.as_bytes().to_vec()),
        )
        .expect("password");
    id
}

#[tokio::test]
async fn a_stored_account_logs_in_and_its_folders_are_saved() {
    let imap = fake(&["INBOX", "Archive", "Work"]).await;
    let store = Store::open_in_memory().expect("store");
    let secrets = Secrets::default();
    let id = account(&store, &secrets, &imap, PASSWORD);
    let events = Events::default();

    let mut session = connect(&store, &secrets, id, Some(imap.root_cert_der()))
        .await
        .expect("logs in");
    refresh_folders(&store, &mut session, id, &events)
        .await
        .expect("refreshes");
    session.logout().await;
    let inbox = inbox_of(&store, id).expect("inbox");

    let mut names: Vec<String> = store
        .list_folders(id)
        .expect("folders")
        .into_iter()
        .map(|f| f.details.remote_name)
        .collect();
    names.sort();
    assert_eq!(names, ["Archive", "INBOX", "Work"]);
    let inbox_name = store
        .list_folders(id)
        .expect("folders")
        .into_iter()
        .find(|f| Some(f.id) == inbox)
        .map(|f| f.details.remote_name);
    assert_eq!(inbox_name.as_deref(), Some("INBOX"));
}

#[tokio::test]
async fn a_folder_gone_from_the_server_is_removed_and_reported() {
    let imap = fake(&["INBOX", "Work"]).await;
    let store = Store::open_in_memory().expect("store");
    let secrets = Secrets::default();
    let id = account(&store, &secrets, &imap, PASSWORD);
    let cert = imap.root_cert_der().to_vec();
    let events = Events::default();
    let mut session = connect(&store, &secrets, id, Some(&cert))
        .await
        .expect("logs in");
    refresh_folders(&store, &mut session, id, &events)
        .await
        .expect("first");
    let work = store
        .list_folders(id)
        .expect("folders")
        .into_iter()
        .find(|f| f.details.remote_name == "Work")
        .map(|f| f.id)
        .expect("work");

    imap.mailbox().delete_folder("Work").await;
    refresh_folders(&store, &mut session, id, &events)
        .await
        .expect("second");
    session.logout().await;

    assert!(store
        .list_folders(id)
        .expect("folders")
        .iter()
        .all(|f| f.details.remote_name != "Work"));
    assert!(events
        .0
        .lock()
        .expect("lock")
        .contains(&CoreEvent::FolderChanged { folder_id: work }));
}

#[tokio::test]
async fn a_wrong_password_is_an_auth_error() {
    let imap = fake(&["INBOX"]).await;
    let store = Store::open_in_memory().expect("store");
    let secrets = Secrets::default();
    let id = account(&store, &secrets, &imap, "not-the-password");
    let result = connect(&store, &secrets, id, Some(imap.root_cert_der())).await;
    // The fake refuses with [AUTHENTICATIONFAILED]: an explicit rejection, so sign in again (#766).
    assert!(matches!(result, Err(SyncErrorKind::SignInAgain)));
}

#[test]
fn no_login_without_a_password_or_for_an_unknown_account() {
    let store = Store::open_in_memory().expect("store");
    let secrets = Secrets::default();
    assert!(matches!(
        imap_login(&store, &secrets, AccountId(99), None),
        Err(SyncErrorKind::NotFound)
    ));
    let id = store
        .insert_account(&NewAccount {
            display_name: "Alice".into(),
            email: USER.into(),
            imap_host: "imap.example.org".into(),
            imap_port: 993,
            imap_security: Security::Tls,
            smtp_host: "smtp.example.org".into(),
            smtp_port: 587,
            smtp_security: Security::Starttls,
            username: USER.into(),
        })
        .expect("account");
    assert!(matches!(
        imap_login(&store, &secrets, id, None),
        Err(SyncErrorKind::Auth)
    ));
}

/// Fails every read, so a test sees whether a secret was asked for.
struct NoReads;

impl SecretStore for NoReads {
    // Not shared: work runs in the caller (#1816).
    fn shared(&self) -> Option<std::sync::Arc<dyn SecretStore>> {
        None
    }
    fn put(&self, _: &SecretKey, _: &StoredSecret) -> Result<(), SecretError> {
        panic!("no secret may be written");
    }
    fn get(&self, _: &SecretKey) -> Result<Option<StoredSecret>, SecretError> {
        panic!("no secret may be read");
    }
    fn delete(&self, _: &SecretKey) -> Result<(), SecretError> {
        panic!("no secret may be deleted");
    }
}

#[tokio::test]
async fn a_local_or_missing_account_never_reads_a_secret_or_connects() {
    // #289, #550 review: refused before any secret is read.
    let store = Store::open_in_memory().expect("store");
    let local = store
        .insert_local_account(&NewAccount {
            display_name: "Alice".into(),
            email: USER.into(),
            imap_host: "imap.example.org".into(),
            imap_port: 993,
            imap_security: Security::Tls,
            smtp_host: "smtp.example.org".into(),
            smtp_port: 587,
            smtp_security: Security::Starttls,
            username: USER.into(),
        })
        .expect("account");
    for account in [local, AccountId(99)] {
        assert!(matches!(
            connect(&store, &NoReads, account, None).await,
            Err(SyncErrorKind::NotFound)
        ));
        assert!(matches!(
            imap_login(&store, &NoReads, account, None),
            Err(SyncErrorKind::NotFound)
        ));
    }
}

#[tokio::test]
async fn a_rejected_login_is_recorded_and_never_tried_again_until_signing_in() {
    // #766: the server's explicit rejection is kept per scope, and nothing logs in again for it: many
    // servers lock an account after a few failed logins.
    let imap = fake(&["INBOX"]).await;
    let store = Store::open_in_memory().expect("store");
    let secrets = Secrets::default();
    let id = account(&store, &secrets, &imap, "not-the-password");
    let first = connect(&store, &secrets, id, Some(imap.root_cert_der())).await;
    assert!(matches!(first, Err(SyncErrorKind::SignInAgain)));
    let needed = store.sign_in_needed(id).expect("read");
    assert_eq!(needed.len(), 1);
    assert_eq!(needed[0].scope, mailcrane_store::SignInScope::Receiving);
    assert_eq!(needed[0].method, mailcrane_store::SignInMethod::Password);
    let logins = imap.connections_accepted();
    for _ in 0..3 {
        let again = connect(&store, &secrets, id, Some(imap.root_cert_der())).await;
        assert!(matches!(again, Err(SyncErrorKind::SignInAgain)));
    }
    assert_eq!(
        imap.connections_accepted(),
        logins,
        "no further login attempts"
    );
    // Signing in again clears it, and the login is tried again.
    store.clear_sign_in_needed(id).expect("clear");
    let _ = connect(&store, &secrets, id, Some(imap.root_cert_der())).await;
    assert_eq!(imap.connections_accepted(), logins + 1);
}

#[tokio::test]
async fn a_move_into_a_folder_gone_from_the_server_is_undone_and_reported() {
    // #1430: the move was queued offline; another client deleted its
    // destination. The message shows in the inbox again, with a notice.
    let imap = fake(&["INBOX", "Work"]).await;
    let store = Store::open_in_memory().expect("store");
    let secrets = Secrets::default();
    let id = account(&store, &secrets, &imap, PASSWORD);
    let cert = imap.root_cert_der().to_vec();
    let events = Events::default();
    let mut session = connect(&store, &secrets, id, Some(&cert))
        .await
        .expect("logs in");
    refresh_folders(&store, &mut session, id, &events)
        .await
        .expect("first");
    let inbox = inbox_of(&store, id).expect("inbox").expect("inbox");
    let work = store
        .list_folders(id)
        .expect("folders")
        .into_iter()
        .find(|f| f.details.remote_name == "Work")
        .map(|f| f.id)
        .expect("work");
    let message = store
        .upsert_message_header(&mailcrane_store::NewMessageHeader {
            folder_id: inbox,
            uid: 7,
            message_id_header: Some("<7@example.org>".into()),
            in_reply_to: None,
            references_json: "[]".into(),
            thread_id: None,
            subject: "Hello".into(),
            from_name: Some("Bob".into()),
            from_addr: Some("bob@example.org".into()),
            to_json: "[]".into(),
            cc_json: "[]".into(),
            date: 1_700_000_000,
            internal_date: 1_700_000_000,
            size: 10,
            flags: mailcrane_store::Flags::default(),
            keywords_json: "[]".into(),
            has_attachments: false,
            snippet: String::new(),
            attachment_names: None,
        })
        .expect("message");
    store
        .queue_op(
            id,
            mailcrane_store::OpKind::Move,
            inbox,
            Some(work),
            &[mailcrane_store::OpMessage {
                message_id: message,
                uid: 7,
            }],
            100,
        )
        .expect("queue")
        .expect("queued");
    assert!(store.list_messages(inbox, 10, 0).expect("list").is_empty());

    imap.mailbox().delete_folder("Work").await;
    refresh_folders(&store, &mut session, id, &events)
        .await
        .expect("second");
    session.logout().await;

    let shown: Vec<_> = store
        .list_messages(inbox, 10, 0)
        .expect("list")
        .iter()
        .map(|m| m.id)
        .collect();
    assert_eq!(shown, [message]);
    assert_eq!(store.count_pending_ops(id).expect("count"), 0);
    let events = events.0.lock().expect("lock").clone();
    assert!(events.contains(&CoreEvent::MessagesChanged { folder_id: inbox }));
    assert!(events.contains(&CoreEvent::ActionFailed {
        account_id: id,
        action: crate::events::ActionKind::Move,
        message_ids: vec![message],
        reason: crate::events::SyncErrorKind::NotFound,
    }));
}

/// Secrets in memory whose `put` runs `then` right after storing (#1416): the removal finishing while the password
/// is written. Counts the puts.
struct RacingSecrets<F: Fn() + Send + Sync> {
    inner: Secrets,
    puts: Mutex<usize>,
    then: F,
}

impl<F: Fn() + Send + Sync> SecretStore for RacingSecrets<F> {
    // Not shared: work runs in the caller (#1816).
    fn shared(&self) -> Option<std::sync::Arc<dyn SecretStore>> {
        None
    }

    fn put(&self, key: &SecretKey, value: &StoredSecret) -> Result<(), SecretError> {
        *self.puts.lock().expect("lock") += 1;
        self.inner.put(key, value)?;
        (self.then)();
        Ok(())
    }
    fn get(&self, key: &SecretKey) -> Result<Option<StoredSecret>, SecretError> {
        self.inner.get(key)
    }
    fn delete(&self, key: &SecretKey) -> Result<(), SecretError> {
        self.inner.delete(key)
    }
}

/// A password account in a database file (so a second connection can remove it), with no secret yet.
fn account_on_disk(dir: &tempfile::TempDir) -> (String, Store, AccountId) {
    let path = dir.path().join("mail.db").to_string_lossy().into_owned();
    let store = Store::open(&path).expect("store");
    let id = store
        .insert_account(&NewAccount {
            display_name: "Alice".into(),
            email: USER.into(),
            imap_host: "imap.example.org".into(),
            imap_port: 993,
            imap_security: Security::Tls,
            smtp_host: "smtp.example.org".into(),
            smtp_port: 587,
            smtp_security: Security::Starttls,
            username: USER.into(),
        })
        .expect("account");
    (path, store, id)
}

#[test]
fn a_password_checked_after_its_account_was_removed_is_never_written() {
    // #1416: Remove account ran while the new password was being checked.
    let dir = tempfile::tempdir().expect("tempdir");
    let (_, store, id) = account_on_disk(&dir);
    let secrets = RacingSecrets {
        inner: Secrets::default(),
        puts: Mutex::new(0),
        then: || {},
    };
    assert!(store.delete_account(id).expect("removed"));
    let new = StoredSecret::new(b"new-password".to_vec());
    assert_eq!(
        keep_new_password(&store, &secrets, id, &new),
        Err(crate::account::setup::AddAccountError::SaveFailed)
    );
    assert_eq!(*secrets.puts.lock().expect("lock"), 0, "nothing written");
    assert!(secrets.inner.0.lock().expect("lock").is_empty());
}

#[test]
fn a_password_written_while_its_account_is_removed_is_deleted_again() {
    // #1416: the removal deletes the secrets, then the row; here the row goes while the password is written, after
    // the removal's secret pass.
    let dir = tempfile::tempdir().expect("tempdir");
    let (path, store, id) = account_on_disk(&dir);
    let remover = path.clone();
    let secrets = RacingSecrets {
        inner: Secrets::default(),
        puts: Mutex::new(0),
        then: move || {
            Store::open(&remover)
                .expect("store")
                .delete_account(id)
                .expect("removed");
        },
    };
    let new = StoredSecret::new(b"new-password".to_vec());
    assert_eq!(
        keep_new_password(&store, &secrets, id, &new),
        Err(crate::account::setup::AddAccountError::SaveFailed)
    );
    assert_eq!(*secrets.puts.lock().expect("lock"), 1);
    assert!(
        secrets
            .get(&SecretKey::account_password(id.0))
            .expect("get")
            .is_none(),
        "no password outlives the account"
    );
}

#[test]
fn a_password_for_a_live_account_is_kept() {
    // #1416: the checks change nothing for an account that stays.
    let dir = tempfile::tempdir().expect("tempdir");
    let (_, store, id) = account_on_disk(&dir);
    let secrets = Secrets::default();
    let new = StoredSecret::new(b"new-password".to_vec());
    keep_new_password(&store, &secrets, id, &new).expect("kept");
    assert_eq!(
        secrets
            .get(&SecretKey::account_password(id.0))
            .expect("get")
            .map(|s| s.expose().to_vec()),
        Some(b"new-password".to_vec())
    );
}
