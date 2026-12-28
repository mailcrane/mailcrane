//! A JMAP server's rejection of the password is recorded, and a signed-out
//! JMAP account sends nothing until it signs in again (#1814), as #766 did
//! for IMAP: many servers lock an account, or block the IP, after a few
//! failed logins.

use super::prefetch_tests::{on_wifi, runtime_for_fakes};
use super::push_tests::{jmap_engine, jmap_engine_with};
use super::tests::Collect;
use super::*;
use mailcrane_core::sync::prefetch::PrefetchLimits;
use mailcrane_store::{PushSubscriptionRow, SignInMethod, SignInScope};
use mailcrane_testkit::{FakeEmail, FakeJmap};

const ENDPOINT: &str = "https://push.example.org/up/abc";

fn sign_in_again() -> Result<(), SyncFailure> {
    Err(SyncFailure::Failed {
        kind: SyncErrorKind::SignInAgain,
    })
}

/// Whether the account is marked for sign-in, for receiving and for
/// sending alike: a JMAP account has one password for both.
fn signed_out(path: &str, account: AccountId) -> bool {
    let store = Store::open(path).expect("store");
    let receiving = store
        .needs_sign_in_for(account, SignInScope::Receiving)
        .expect("read");
    let sending = store
        .needs_sign_in_for(account, SignInScope::Sending)
        .expect("read");
    assert_eq!(receiving, sending, "one password, one answer");
    receiving
}

/// Whether the app was told to show the sign-in prompt for `account`.
fn prompted(listener: &Collect, account: AccountId) -> bool {
    listener.0.lock().expect("events").iter().any(|e| {
        matches!(
            e,
            CoreEvent::SyncError { account_id, kind: SyncErrorKind::SignInAgain }
                if *account_id == account.0
        )
    })
}

/// A subscription the app made earlier, before the password was revoked.
fn stored_subscription(path: &str, account: AccountId) {
    Store::open(path)
        .expect("store")
        .save_push_subscription(&PushSubscriptionRow {
            account,
            subscription_id: "P-1".into(),
            device_client_id: "d-1".into(),
            url: ENDPOINT.into(),
            p256dh: None,
            expires: None,
            verified: false,
            created_at: 1,
        })
        .expect("subscription");
}

/// A server that wants another password than the stored "pw", as after the
/// user revoked their app password at the provider.
fn server_with_new_password(runtime: &tokio::runtime::Runtime) -> FakeJmap {
    runtime.block_on(async {
        FakeJmap::builder()
            .user("ana@example.org", "new-app-password")
            .start()
            .await
            .expect("fake jmap")
    })
}

/// A server with the stored password "pw" and two unread messages in its
/// inbox, for the tests that revoke the password partway through.
fn server_with_mail(runtime: &tokio::runtime::Runtime) -> FakeJmap {
    runtime.block_on(async {
        let mut builder = FakeJmap::builder().user("ana@example.org", "pw");
        for n in 1..=2 {
            builder = builder.email(FakeEmail {
                id: format!("m{n}"),
                mailbox_id: "mb-inbox".into(),
                received_at: format!("2026-11-2{n}T08:00:00Z"),
                subject: format!("Hello {n}"),
                from: "bob@example.net".into(),
                seen: false,
                raw: format!("From: bob@example.net\r\nSubject: Hello {n}\r\n\r\nBody {n}\r\n"),
            });
        }
        builder.start().await.expect("fake jmap")
    })
}

/// Syncs the inbox with downloads still off (no device conditions yet),
/// so the bodies are left for [`download_inbox`].
fn synced_inbox(engine: &SyncEngine, account: AccountId) -> FolderId {
    let inbox = engine
        .refresh_folders(account.0)
        .expect("folders")
        .expect("an inbox");
    assert_eq!(engine.sync_folder(inbox), Ok(2));
    FolderId(inbox)
}

/// Starts the background download of `inbox` and waits for it to end.
fn download_inbox(engine: &SyncEngine, inbox: FolderId) {
    // The fake's dates are fixed; don't let the age limit depend on today.
    engine.prefetch.set_limits(PrefetchLimits {
        max_age_secs: i64::MAX,
        ..PrefetchLimits::default()
    });
    engine.set_device_conditions(on_wifi());
    engine.prefetch_after_sync(inbox);
    assert!(
        engine.prefetch.wait(Duration::from_secs(60)),
        "download ended"
    );
}

#[test]
fn a_rejected_password_on_sync_marks_the_jmap_account_for_sign_in() {
    let runtime = runtime_for_fakes();
    let server = server_with_new_password(&runtime);
    let dir = tempfile::tempdir().expect("tempdir");
    let (_lease, engine, path, account) = jmap_engine(&dir, &server);
    assert!(!signed_out(&path, account));

    assert_eq!(
        engine.refresh_folders(account.0).map(|_| ()),
        sign_in_again()
    );
    assert!(signed_out(&path, account), "a 401 must record the sign-out");

    // And the next sync doesn't send the old password again.
    let before = runtime.block_on(server.requests()).len();
    assert_eq!(
        engine.refresh_folders(account.0).map(|_| ()),
        sign_in_again()
    );
    assert_eq!(runtime.block_on(server.requests()).len(), before);
}

#[test]
fn a_rejected_password_on_push_registration_marks_the_jmap_account_for_sign_in() {
    let runtime = runtime_for_fakes();
    let server = server_with_new_password(&runtime);
    let dir = tempfile::tempdir().expect("tempdir");
    let listener = Arc::new(Collect::default());
    let (_lease, engine, path, account) = jmap_engine_with(&dir, &server, listener.clone());

    assert_eq!(
        engine.register_jmap_push(ENDPOINT.into(), None, None),
        Ok(0)
    );
    assert!(signed_out(&path, account), "a 401 must record the sign-out");
    // And the app shows the prompt now, not at the next sync.
    assert!(prompted(&listener, account));
}

#[test]
fn a_rejected_password_on_push_verification_marks_the_jmap_account_for_sign_in() {
    let runtime = runtime_for_fakes();
    let server = server_with_new_password(&runtime);
    let dir = tempfile::tempdir().expect("tempdir");
    let listener = Arc::new(Collect::default());
    let (_lease, engine, path, account) = jmap_engine_with(&dir, &server, listener.clone());
    stored_subscription(&path, account);

    assert!(!engine.answer_jmap_push(
        br#"{"@type":"PushVerification","pushSubscriptionId":"P-1","verificationCode":"x"}"#
            .to_vec()
    ));
    assert!(signed_out(&path, account), "a 401 must record the sign-out");
    // And the app shows the prompt now, not at the next sync.
    assert!(prompted(&listener, account));
}

#[test]
fn a_rejected_password_on_push_removal_marks_the_jmap_account_for_sign_in() {
    let runtime = runtime_for_fakes();
    let server = server_with_new_password(&runtime);
    let dir = tempfile::tempdir().expect("tempdir");
    let listener = Arc::new(Collect::default());
    let (_lease, engine, path, account) = jmap_engine_with(&dir, &server, listener.clone());
    stored_subscription(&path, account);

    engine.unregister_jmap_push();
    assert!(signed_out(&path, account), "a 401 must record the sign-out");
    // And the app shows the prompt now, not at the next sync.
    assert!(prompted(&listener, account));
    // Forgotten here all the same; it expires on the server.
    assert_eq!(
        Store::open(&path)
            .expect("store")
            .push_subscription(account)
            .expect("read"),
        None
    );
}

#[test]
fn a_send_rejection_stops_jmap_syncing_too() {
    let runtime = runtime_for_fakes();
    let server = runtime.block_on(async {
        FakeJmap::builder()
            .user("ana@example.org", "pw")
            .start()
            .await
            .expect("fake jmap")
    });
    let dir = tempfile::tempdir().expect("tempdir");
    let (_lease, engine, path, account) = jmap_engine(&dir, &server);
    // What a JMAP send's 401 records (`compose::send`, the outbox; core
    // `tests/jmap_send_sign_in.rs` covers the send side).
    Store::open(&path)
        .expect("store")
        .set_sign_in_needed(account, SignInScope::Sending, SignInMethod::Password, 1)
        .expect("signed out");

    assert_eq!(
        engine.refresh_folders(account.0).map(|_| ()),
        sign_in_again()
    );
    let requests = runtime.block_on(server.requests());
    assert!(requests.is_empty(), "{requests:?}");
}

#[test]
fn a_signed_out_jmap_account_makes_no_request() {
    let runtime = runtime_for_fakes();
    let server = runtime.block_on(async {
        FakeJmap::builder()
            .user("ana@example.org", "pw")
            .start()
            .await
            .expect("fake jmap")
    });
    let dir = tempfile::tempdir().expect("tempdir");
    let (_lease, engine, path, account) = jmap_engine(&dir, &server);
    let store = Store::open(&path).expect("store");
    store
        .set_sign_in_needed(account, SignInScope::Receiving, SignInMethod::Password, 1)
        .expect("signed out");

    assert_eq!(
        engine.refresh_folders(account.0).map(|_| ()),
        sign_in_again()
    );
    assert_eq!(
        engine.register_jmap_push(ENDPOINT.into(), None, None),
        Ok(0)
    );
    let requests = runtime.block_on(server.requests());
    assert!(requests.is_empty(), "{requests:?}");
    // Every caller of `jmap_auth` stops there: sync, push (register, verify,
    // unregister), prefetch and the push teardown on removal.
    assert!(matches!(
        jmap::jmap_auth(&store, account),
        Err(events::SyncErrorKind::SignInAgain)
    ));
}

/// A 401 in the middle of a sync, after the session was fetched, is
/// recorded once the job ends (#1814 review).
#[test]
fn a_password_rejected_during_a_sync_marks_the_jmap_account_for_sign_in() {
    let runtime = runtime_for_fakes();
    let server = server_with_mail(&runtime);
    let dir = tempfile::tempdir().expect("tempdir");
    let (_lease, engine, path, account) = jmap_engine(&dir, &server);
    let inbox = engine
        .refresh_folders(account.0)
        .expect("folders")
        .expect("an inbox");
    // The session still loads; the API call that reads the emails gets 401.
    server.fail_email_get_with(401);

    assert_eq!(engine.sync_folder(inbox).map(|_| ()), sign_in_again());
    assert!(signed_out(&path, account), "a 401 must record the sign-out");
}

/// A background download whose login is rejected records it, so the next
/// download or sync doesn't try the password again (#1814 review).
#[test]
fn a_password_rejected_when_a_download_connects_marks_the_jmap_account_for_sign_in() {
    let runtime = runtime_for_fakes();
    let server = server_with_mail(&runtime);
    let dir = tempfile::tempdir().expect("tempdir");
    let listener = Arc::new(Collect::default());
    let (_lease, engine, path, account) = jmap_engine_with(&dir, &server, listener.clone());
    let inbox = synced_inbox(&engine, account);
    server.revoke_password();

    download_inbox(&engine, inbox);
    assert!(signed_out(&path, account), "a 401 must record the sign-out");
    assert!(
        prompted(&listener, account),
        "the app must be asked to sign in"
    );
}

/// A download rejected with 401 after the session was fetched records the
/// sign-out too (#1814 review).
#[test]
fn a_password_rejected_during_a_download_marks_the_jmap_account_for_sign_in() {
    let runtime = runtime_for_fakes();
    let server = server_with_mail(&runtime);
    let dir = tempfile::tempdir().expect("tempdir");
    let listener = Arc::new(Collect::default());
    let (_lease, engine, path, account) = jmap_engine_with(&dir, &server, listener.clone());
    let inbox = synced_inbox(&engine, account);
    server.unauthorize_downloads();

    download_inbox(&engine, inbox);
    assert!(signed_out(&path, account), "a 401 must record the sign-out");
    assert!(
        prompted(&listener, account),
        "the app must be asked to sign in"
    );
}

/// #1820, #1872 review: a rejection of a password the user has replaced
/// since signs nothing out, and the app isn't told to sign in again
/// either: not by push, nor by a download.
#[test]
fn a_rejection_of_a_replaced_password_shows_no_sign_in_prompt() {
    let runtime = runtime_for_fakes();
    let server = server_with_new_password(&runtime);
    let dir = tempfile::tempdir().expect("tempdir");
    let listener = Arc::new(Collect::default());
    let (_lease, engine, path, account) = jmap_engine_with(&dir, &server, listener.clone());
    let store = Store::open(&path).expect("store");
    // The password was read, then the user signed in again.
    let read_before = store.sign_in_epoch(account);
    Store::open(&path)
        .expect("store")
        .clear_sign_in_needed(account)
        .expect("signed in again");
    let adapter = ListenerAdapter(listener.clone());

    engine.server_failed(
        &store,
        account,
        events::SyncErrorKind::SignInAgain,
        read_before,
    );
    super::prefetch::rejected(
        &store,
        &adapter,
        account,
        events::SyncErrorKind::SignInAgain,
        read_before,
    );
    // What a sync reports for it (`jmap_inner`).
    assert_eq!(
        jmap::record_rejection(
            &store,
            account,
            events::SyncErrorKind::SignInAgain,
            read_before
        ),
        stored::REPLACED_CREDENTIAL
    );
    assert!(!signed_out(&path, account));
    assert!(
        !prompted(&listener, account),
        "no prompt for a replaced password"
    );

    // A rejection of the password read now is recorded, and prompts.
    let read_now = store.sign_in_epoch(account);
    engine.server_failed(
        &store,
        account,
        events::SyncErrorKind::SignInAgain,
        read_now,
    );
    assert!(signed_out(&path, account));
    assert!(prompted(&listener, account));
}

/// An mbox file of three messages, for the import tests (#3218).
struct Mbox(std::sync::Mutex<Vec<u8>>);

impl Mbox {
    fn three() -> Arc<dyn crate::import::ImportByteSource> {
        let mut file = String::new();
        for n in 1..=3 {
            file.push_str(&format!(
                "From bob@example.net Mon Nov 23 08:00:00 2026\n\
                 From: bob@example.net\nMessage-ID: <import-{n}@example.net>\n\
                 Subject: Imported {n}\n\nBody {n}\n\n"
            ));
        }
        Arc::new(Self(std::sync::Mutex::new(file.into_bytes())))
    }
}

impl crate::import::ImportByteSource for Mbox {
    fn read(&self, max: u32) -> Option<Vec<u8>> {
        let mut data = self.0.lock().ok()?;
        let n = data.len().min(max as usize);
        Some(data.drain(..n).collect())
    }
}

struct NoProgress;

impl crate::import::ImportProgress for NoProgress {
    fn on_progress(&self, _report: crate::import::ImportReport, _bytes_read: u64) {}
}

fn import_three(
    engine: &SyncEngine,
    account: AccountId,
    folder: FolderId,
) -> Result<crate::import::ImportReport, crate::import::ImportFailure> {
    engine.import_mbox(
        account.0,
        folder.0,
        Mbox::three(),
        Arc::new(NoProgress),
        crate::import::ImportCancelToken::new(),
    )
}

/// How many times the app was told to sign in to `account`.
fn prompts(listener: &Collect, account: AccountId) -> usize {
    listener
        .0
        .lock()
        .expect("events")
        .iter()
        .filter(|e| {
            matches!(
                e,
                CoreEvent::SyncError { account_id, kind: SyncErrorKind::SignInAgain }
                    if *account_id == account.0
            )
        })
        .count()
}

/// #3218: an upload rejected with 401 partway through an import records
/// the sign-out and asks the app to sign in, once, as any other JMAP call
/// does; the report keeps what was imported before it.
#[test]
fn a_password_rejected_during_a_jmap_import_marks_the_account_for_sign_in() {
    let runtime = runtime_for_fakes();
    let server = server_with_mail(&runtime);
    let dir = tempfile::tempdir().expect("tempdir");
    let listener = Arc::new(Collect::default());
    let (_lease, engine, path, account) = jmap_engine_with(&dir, &server, listener.clone());
    let inbox = synced_inbox(&engine, account);
    server.fail_uploads_after(1, 401);

    match import_three(&engine, account, inbox) {
        Err(crate::import::ImportFailure::Sync { kind, report }) => {
            assert_eq!(kind, SyncErrorKind::SignInAgain);
            assert_eq!(report.imported, 1, "{report:?}");
        }
        other => panic!("expected a sign-in failure, got {other:?}"),
    }
    assert!(signed_out(&path, account), "a 401 must record the sign-out");
    assert_eq!(prompts(&listener, account), 1, "one sign-in prompt");

    // And the next import doesn't send the old password again.
    let before = runtime.block_on(server.requests()).len();
    assert!(matches!(
        import_three(&engine, account, inbox),
        Err(crate::import::ImportFailure::Sync {
            kind: SyncErrorKind::SignInAgain,
            ..
        })
    ));
    assert_eq!(runtime.block_on(server.requests()).len(), before);
}

/// #3218: an upload that fails for another reason signs nothing out and
/// keeps its own kind.
#[test]
fn an_upload_failure_that_is_not_a_401_keeps_the_jmap_account_signed_in() {
    let runtime = runtime_for_fakes();
    let server = server_with_mail(&runtime);
    let dir = tempfile::tempdir().expect("tempdir");
    let listener = Arc::new(Collect::default());
    let (_lease, engine, path, account) = jmap_engine_with(&dir, &server, listener.clone());
    let inbox = synced_inbox(&engine, account);
    server.fail_uploads_after(1, 500);

    match import_three(&engine, account, inbox) {
        Err(crate::import::ImportFailure::Sync { kind, report }) => {
            assert_ne!(kind, SyncErrorKind::SignInAgain);
            assert_eq!(report.imported, 1, "{report:?}");
        }
        other => panic!("expected a sync failure, got {other:?}"),
    }
    assert!(!signed_out(&path, account));
    assert!(!prompted(&listener, account));
}

/// The folder changes a JMAP account makes, each as the app calls it.
#[derive(Clone, Copy, Debug)]
enum FolderChange {
    Create,
    Rename,
    Delete,
}

/// #3218: a folder change the server rejects with 401 records the
/// sign-out and asks the app to sign in, as a sync does: creating,
/// renaming and deleting alike.
#[test]
fn a_password_rejected_on_a_jmap_folder_change_marks_the_account_for_sign_in() {
    for change in [
        FolderChange::Create,
        FolderChange::Rename,
        FolderChange::Delete,
    ] {
        let runtime = runtime_for_fakes();
        let server = runtime.block_on(async {
            FakeJmap::builder()
                .user("ana@example.org", "pw")
                .open_session()
                .mailbox("mb-work", "Work", None, None)
                .start()
                .await
                .expect("fake jmap")
        });
        let dir = tempfile::tempdir().expect("tempdir");
        let listener = Arc::new(Collect::default());
        let (_lease, engine, path, account) = jmap_engine_with(&dir, &server, listener.clone());
        engine.refresh_folders(account.0).expect("folders");
        let work = Store::open(&path)
            .expect("store")
            .list_folders(account)
            .expect("folders")
            .into_iter()
            .find(|f| f.details.display_name == "Work")
            .expect("Work");
        // The session still loads; the Mailbox/set call gets 401.
        server.revoke_password();

        let failed = match change {
            FolderChange::Create => engine
                .create_folder(account.0, None, "Projects".into())
                .map(|_| ()),
            FolderChange::Rename => engine.rename_folder(work.id.0, "Projects".into()),
            FolderChange::Delete => engine.delete_folder(work.id.0),
        };
        assert!(
            matches!(
                failed,
                Err(super::folder_admin::FolderFailure::Sync {
                    kind: SyncErrorKind::SignInAgain
                })
            ),
            "{change:?}: {failed:?}"
        );
        assert!(
            signed_out(&path, account),
            "{change:?}: a 401 must record the sign-out"
        );
        assert_eq!(
            prompts(&listener, account),
            1,
            "{change:?}: one sign-in prompt"
        );
    }
}
