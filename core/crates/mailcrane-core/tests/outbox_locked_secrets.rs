//! A secret store that is only locked for now (the Android Keystore before
//! the first unlock after a reboot) keeps an outbox message queued and
//! retried, under its own code, instead of failing it for good (#1601). A
//! secret store that can't read the secret for good still fails it as
//! `storage`. Against the testkit's fake SMTP and JMAP servers.

// Lets clippy's test allowances (clippy.toml) cover the helpers too.
#![cfg(test)]

use mailcrane_core::compose::{ComposeDraft, SendOptions};
use mailcrane_core::outbox::*;
use mailcrane_core::secrets::{Secret, SecretError, SecretKey, SecretStore};
use mailcrane_store::{
    AccountId, NewAccount, OutboxId, OutboxMessage, OutboxState, Security, Store,
};
use mailcrane_testkit::{FakeJmap, FakeSmtp, MemorySecretStore};
use std::time::Duration;

/// Only a hang guard (#409).
const HANG_GUARD: Duration = Duration::from_secs(60);
const NOW: i64 = 1_800_000_000;
// The fake JMAP server's one identity (RFC 8621 §6).
const USER: &str = "alice@example.org";
const PASSWORD: &str = "s3cret-value";

enum Server {
    Smtp(FakeSmtp),
    Jmap(FakeJmap),
}

struct Setup {
    server: Server,
    store: Store,
    secrets: MemorySecretStore,
    account: AccountId,
}

fn new_account(smtp_port: u16) -> NewAccount {
    NewAccount {
        display_name: "Ann Example".into(),
        email: USER.into(),
        imap_host: "localhost".into(),
        imap_port: 993,
        imap_security: Security::Tls,
        smtp_host: "localhost".into(),
        smtp_port,
        smtp_security: Security::Tls,
        username: USER.into(),
    }
}

async fn setup(jmap: bool) -> Setup {
    let store = Store::open_in_memory().expect("store");
    let (server, account) = if jmap {
        let server = FakeJmap::builder()
            .user(USER, PASSWORD)
            .start()
            .await
            .expect("fake jmap");
        let account = store
            .insert_jmap_account(&new_account(0), &server.base_url())
            .expect("account");
        (Server::Jmap(server), account)
    } else {
        let server = FakeSmtp::builder().start().await.expect("fake smtp");
        let account = store
            .insert_account(&new_account(server.addr().port()))
            .expect("account");
        (Server::Smtp(server), account)
    };
    let secrets = MemorySecretStore::new();
    secrets
        .put(
            &SecretKey::account_password(account.0),
            &Secret::from_string(PASSWORD.into()),
        )
        .expect("password");
    Setup {
        server,
        store,
        secrets,
        account,
    }
}

fn options(s: &Setup) -> SendOptions {
    let root = match &s.server {
        Server::Smtp(server) => server.root_cert_der().to_vec(),
        Server::Jmap(server) => server.root_cert_der().to_vec(),
    };
    SendOptions {
        timeout: HANG_GUARD,
        extra_root_certs: vec![root],
    }
}

fn draft(s: &Setup) -> ComposeDraft {
    ComposeDraft {
        security: Default::default(),
        priority: Default::default(),
        request_read_receipt: false,
        keep_photo_details: false,
        account_id: s.account,
        to: vec!["bob@example.net".into()],
        cc: vec![],
        bcc: vec![],
        subject: "Locked".into(),
        body_text: "Hello".into(),
        in_reply_to: None,
        references: vec![],
        attachments: Vec::new(),
        forward_attachments_of: None,
        forward_excluded: Vec::new(),
        rich: None,
        identity: None,
    }
}

async fn send_due_at(s: &Setup, now: i64) -> OutboxReport {
    send_due(&s.store, &s.secrets, s.account, &options(s), now)
        .await
        .expect("send_due")
}

fn state(s: &Setup, id: OutboxId) -> OutboxMessage {
    s.store.get_outbox(id).expect("read").expect("there")
}

/// What the server received.
async fn delivered(s: &Setup) -> usize {
    match &s.server {
        Server::Smtp(server) => server.sent().await.len(),
        Server::Jmap(server) => server.submissions().len(),
    }
}

#[tokio::test]
async fn a_locked_secret_store_keeps_the_message_queued_then_it_goes_after_the_unlock() {
    for jmap in [false, true] {
        let s = setup(jmap).await;
        let case = if jmap { "jmap" } else { "smtp" };
        let id = enqueue(&s.store, &draft(&s), 0, NOW).expect("queued");
        s.secrets.fail_with(Some(SecretError::Unavailable));

        let report = send_due_at(&s, NOW).await;
        assert_eq!((report.failed, report.remaining), (0, 1), "{case}");
        let m = state(&s, id);
        assert_eq!(m.state, OutboxState::Queued, "{case}");
        assert_eq!(
            m.last_error.as_deref(),
            Some("secrets_unavailable"),
            "{case}"
        );
        assert_eq!(m.attempts, 1, "{case}");
        assert_eq!(m.next_attempt_at, NOW + retry_delay(1), "{case}");
        assert_eq!(report.next_attempt_at, Some(NOW + 30), "{case}");

        // Unlocked: the next due run sends it, once.
        s.secrets.fail_with(None);
        let report = send_due_at(&s, NOW + 30).await;
        assert_eq!(
            (report.sent, report.remaining),
            (1, 0),
            "{case}: {report:?} {:?}",
            state(&s, id)
        );
        assert_eq!(state(&s, id).state, OutboxState::Sent, "{case}");
        assert_eq!(delivered(&s).await, 1, "{case}");
    }
}

#[tokio::test]
async fn a_secret_store_that_fails_for_good_still_fails_the_message_as_storage() {
    for jmap in [false, true] {
        for error in [
            SecretError::Invalidated,
            SecretError::Other {
                reason: "keystore error".into(),
            },
        ] {
            let s = setup(jmap).await;
            let case = format!("jmap={jmap} {error:?}");
            let id = enqueue(&s.store, &draft(&s), 0, NOW).expect("queued");
            s.secrets.fail_with(Some(error));
            let report = send_due_at(&s, NOW).await;
            s.secrets.fail_with(None);
            assert_eq!(report.failed, 1, "{case}");
            let m = state(&s, id);
            assert_eq!(m.state, OutboxState::Failed, "{case}");
            assert_eq!(m.last_error.as_deref(), Some("storage"), "{case}");
            assert_eq!(delivered(&s).await, 0, "{case}");
        }
    }
}

#[tokio::test]
async fn locked_for_a_whole_day_it_gives_up_with_its_own_code() {
    let s = setup(false).await;
    let id = enqueue(&s.store, &draft(&s), 0, NOW).expect("queued");
    s.secrets.fail_with(Some(SecretError::Unavailable));
    let mut now = NOW;
    while now < NOW + GIVE_UP_AFTER_SECS {
        let report = send_due_at(&s, now).await;
        assert_eq!(report.failed, 0, "{report:?}");
        now = report.next_attempt_at.expect("still queued");
    }
    // The first try at or after a day since it was queued gives up.
    let report = send_due_at(&s, now).await;
    assert_eq!(report.failed, 1, "{report:?}");
    let m = state(&s, id);
    assert_eq!(m.state, OutboxState::Failed, "{report:?}");
    assert_eq!(m.last_error.as_deref(), Some("secrets_unavailable"));
    assert_eq!(delivered(&s).await, 0);
}

#[tokio::test]
async fn an_imap_login_with_a_locked_secret_store_is_temporary_and_signs_nothing_out() {
    use mailcrane_core::account::stored;
    use mailcrane_core::events::SyncErrorKind;
    use mailcrane_store::SignInScope;
    let s = setup(false).await;
    s.secrets.fail_with(Some(SecretError::Unavailable));
    assert_eq!(
        stored::imap_login(&s.store, &s.secrets, s.account, None).err(),
        Some(SyncErrorKind::Network)
    );
    s.secrets.fail_with(Some(SecretError::Invalidated));
    assert_eq!(
        stored::imap_login(&s.store, &s.secrets, s.account, None).err(),
        Some(SyncErrorKind::Storage)
    );
    s.secrets.fail_with(None);
    assert!(!s
        .store
        .needs_sign_in_for(s.account, SignInScope::Receiving)
        .expect("read"));
    assert!(stored::imap_login(&s.store, &s.secrets, s.account, None).is_ok());
}
