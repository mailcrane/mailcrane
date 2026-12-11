//! #1920: an OAuth IMAP account whose refresh token is gone, with no
//! `sign_in_needed` row yet (the store can't read the keychain), is replayed
//! at most once. The first replay's login fails as `SignInAgain` without a
//! connection and records the sign-out, so the background replay
//! (`accounts_with_server_work`) drops the account and a later replay returns
//! before any login (#1828). A change that stopped recording it on this path
//! (say, replaying through `pooled_quietly`, #1107) would bring back a replay
//! that retries for every attempt.
//!
//! A JMAP account doesn't apply: `jmap_auth` signs in with a password or a
//! token, never OAuth, so it has no refresh token to lose.

use super::prefetch_tests::runtime_for_fakes;
use super::tests::{Collect, Platform};
use super::*;
use crate::secrets::{install_for_test, PlatformSecretStore};
use mailcrane_store::{NewAccount, NewSnooze, SignInMethod, SignInScope};
use mailcrane_testkit::FakeImap;

/// The account's id: tests running alongside install secret stores of their
/// own, which only know low ids, so none of them holds a refresh token for
/// this one whichever store is installed when the login reads it.
const ACCOUNT: i64 = 1920;

#[test]
fn a_token_gone_oauth_account_is_replayed_once_then_left_until_it_signs_in() {
    let runtime = runtime_for_fakes();
    let imap = runtime.block_on(async {
        FakeImap::builder()
            .user("alice@example.org", "pw")
            .folder("INBOX", Vec::new())
            .start()
            .await
            .expect("fake imap")
    });
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("t.db").to_string_lossy().into_owned();
    let store = Store::open(&path).expect("store");
    let db = rusqlite::Connection::open(&path).expect("db");
    db.execute_batch(&format!(
        "DELETE FROM sqlite_sequence WHERE name = 'accounts';
         INSERT INTO sqlite_sequence (name, seq) VALUES ('accounts', {});",
        ACCOUNT - 1
    ))
    .expect("account ids");
    let account = store
        .insert_account(&NewAccount {
            display_name: "Alice".into(),
            email: "alice@example.org".into(),
            imap_host: "localhost".into(),
            imap_port: imap.addr().port(),
            imap_security: Security::Tls,
            smtp_host: "localhost".into(),
            smtp_port: 587,
            smtp_security: Security::Starttls,
            username: "alice@example.org".into(),
        })
        .expect("account");
    assert_eq!(account, AccountId(ACCOUNT));
    store
        .set_oauth_provider(account, Some("google"))
        .expect("provider");
    // One snooze whose wake is due and whose move back isn't done.
    store
        .snooze_message(&NewSnooze {
            account_id: account,
            message_id_header: "lunch@example.net".into(),
            original_folder_id: None,
            hide_message: None,
            snapshot_from: None,
            wake_at: 1_000,
        })
        .expect("snooze")
        .expect("not waking");
    db.execute(
        "UPDATE snoozes SET state = 'to_wake' WHERE account_id = ?1",
        [account.0],
    )
    .expect("to wake");
    // No refresh token and no access token (none cached for this new
    // database), and no sign-out recorded. The store holds the passwords
    // the tests running alongside log in with (`pw` for low ids), so
    // installing it doesn't fail their logins.
    let platform = Platform::default();
    for id in 1..=8 {
        platform
            .put(
                SecretKey::account_password(id).as_str().to_owned(),
                b"pw".to_vec(),
            )
            .expect("password");
    }
    let _lease = install_for_test(Arc::new(platform));
    assert_eq!(store.sign_in_needed(account).expect("read"), Vec::new());
    let engine = SyncEngine::new(path.clone(), Arc::new(Collect::default()));
    *engine.extra_root_cert.lock().expect("lock") = Some(imap.root_cert_der().to_vec());

    // The store can't know the token is gone: the account has work.
    assert_eq!(engine.accounts_with_server_work(), Ok(vec![account.0]));

    let sign_in_again = Err(SyncFailure::Failed {
        kind: SyncErrorKind::SignInAgain,
    });
    assert_eq!(engine.replay_actions(account.0), sign_in_again);
    // Nothing to send: no connection, so no LOGIN or AUTHENTICATE.
    assert_eq!(imap.connections_accepted(), 0, "no connection");
    assert_eq!(
        runtime.block_on(imap.received_commands()),
        Vec::<String>::new()
    );
    // The sign-out is recorded, as the setup's account signs in with OAuth.
    let rows = store.sign_in_needed(account).expect("read");
    assert_eq!(
        rows.iter().map(|r| (r.scope, r.method)).collect::<Vec<_>>(),
        vec![(SignInScope::Receiving, SignInMethod::OAuth)],
        "{rows:?}"
    );

    // So the background replay leaves the account alone, and a replay asked
    // for anyway returns before logging in.
    assert_eq!(engine.accounts_with_server_work(), Ok(Vec::new()));
    assert_eq!(engine.replay_actions(account.0), sign_in_again);
    assert_eq!(imap.connections_accepted(), 0, "still no connection");
}
