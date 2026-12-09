//! A JMAP server's rejection of the password is recorded, and a signed-out
//! JMAP account sends nothing until it signs in again (#1814), as #766 did
//! for IMAP: many servers lock an account, or block the IP, after a few
//! failed logins.

use super::prefetch_tests::runtime_for_fakes;
use super::push_tests::jmap_engine;
use super::*;
use mailcrane_store::{SignInMethod, SignInScope};
use mailcrane_testkit::FakeJmap;

const ENDPOINT: &str = "https://push.example.org/up/abc";

fn sign_in_again() -> Result<(), SyncFailure> {
    Err(SyncFailure::Failed {
        kind: SyncErrorKind::SignInAgain,
    })
}

fn signed_out(path: &str, account: AccountId) -> bool {
    Store::open(path)
        .expect("store")
        .needs_sign_in_for(account, SignInScope::Receiving)
        .expect("read")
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

#[test]
fn a_rejected_password_on_sync_marks_the_jmap_account_for_sign_in() {
    let runtime = runtime_for_fakes();
    let server = server_with_new_password(&runtime);
    let dir = tempfile::tempdir().expect("tempdir");
    let (engine, path, account) = jmap_engine(&dir, &server);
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
    let (engine, path, account) = jmap_engine(&dir, &server);

    assert_eq!(
        engine.register_jmap_push(ENDPOINT.into(), None, None),
        Ok(0)
    );
    assert!(signed_out(&path, account), "a 401 must record the sign-out");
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
    let (engine, path, account) = jmap_engine(&dir, &server);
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
