//! The outbox against the testkit's fake SMTP and IMAP servers. Never a
//! real mailbox.

// Lets clippy's test allowances (clippy.toml) cover the helpers too.
#![cfg(test)]

use mailcrane_core::compose::{ComposeDraft, SendError, SendOptions};
use mailcrane_core::outbox::*;
use mailcrane_core::secrets::{Secret, SecretKey, SecretStore};
use mailcrane_imap::{save_folders, ImapConfig, ImapSecurity};
use mailcrane_store::{
    AccountId, NewAccount, OutboxId, OutboxMessage, OutboxState, ScheduleMode, Security, SentCopy,
    Store,
};
use mailcrane_testkit::{FakeImap, FakeSmtp, Fault, MemorySecretStore, Quirk};
use std::time::Duration;

/// Only a hang guard: a busy machine (a Gradle build, disk or memory
/// pressure) can stall the fake servers for seconds, and a short limit
/// would fail the test for that alone (#409, as in #362).
const HANG_GUARD: Duration = Duration::from_secs(60);

const NOW: i64 = 1_800_000_000;
const USER: &str = "ann@example.org";
const PASSWORD: &str = "s3cret-value";

struct Setup {
    smtp: FakeSmtp,
    store: Store,
    secrets: MemorySecretStore,
    account: AccountId,
}

async fn setup_with(faults: &[Fault], store: Store) -> Setup {
    setup_full(faults, &[], store).await
}

async fn setup_full(faults: &[Fault], quirks: &[Quirk], store: Store) -> Setup {
    let mut builder = FakeSmtp::builder();
    for fault in faults {
        builder = builder.fault(fault.clone());
    }
    for quirk in quirks {
        builder = builder.quirk(*quirk);
    }
    let smtp = builder.start().await.expect("fake smtp");
    let account = store
        .insert_account(&NewAccount {
            display_name: "Ann Example".into(),
            email: USER.into(),
            imap_host: "localhost".into(),
            imap_port: 993,
            imap_security: Security::Tls,
            smtp_host: "localhost".into(),
            smtp_port: smtp.addr().port(),
            smtp_security: Security::Tls,
            username: USER.into(),
        })
        .expect("account");
    let secrets = MemorySecretStore::new();
    secrets
        .put(
            &SecretKey::account_password(account.0),
            &Secret::from_string(PASSWORD.into()),
        )
        .expect("password");
    Setup {
        smtp,
        store,
        secrets,
        account,
    }
}

async fn setup(faults: &[Fault]) -> Setup {
    setup_with(faults, Store::open_in_memory().expect("store")).await
}

/// Undo send (#1151): the draft it saved, read back as compose fields, or
/// `None` when it was too late.
fn undo(s: &Setup, id: OutboxId) -> Option<ComposeDraft> {
    undo_send(&s.store, id, NOW).expect("undo").map(|draft| {
        let draft = s.store.get_draft(draft).expect("read").expect("saved");
        mailcrane_core::drafts::compose_of_fields(draft.account_id, draft.fields)
    })
}

fn options(s: &Setup) -> SendOptions {
    SendOptions {
        timeout: HANG_GUARD,
        extra_root_certs: vec![s.smtp.root_cert_der().to_vec()],
    }
}

fn draft(s: &Setup, subject: &str) -> ComposeDraft {
    ComposeDraft {
        security: Default::default(),
        priority: Default::default(),
        request_read_receipt: false,
        keep_photo_details: false,
        account_id: s.account,
        to: vec!["Bob <bob@example.net>".into()],
        cc: vec![],
        bcc: vec!["carol@example.com".into()],
        subject: subject.into(),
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

/// #264: "Request read receipt" adds one `Disposition-Notification-To`
/// with the sender's address (RFC 8098 §2.1), and Undo send and Edit bring
/// it back with the draft.
#[tokio::test]
async fn a_read_receipt_request_is_sent_once_and_comes_back_with_undo_and_edit() {
    let s = setup(&[]).await;
    let asking = ComposeDraft {
        request_read_receipt: true,
        ..draft(&s, "Please confirm")
    };
    let id = enqueue(&s.store, &asking, 10, NOW).expect("queued");
    let raw = String::from_utf8(state(&s, id).raw).expect("ascii");
    assert_eq!(raw.matches("Disposition-Notification-To:").count(), 1);
    assert!(
        raw.contains(&format!("Disposition-Notification-To: <{USER}>"))
            || raw.contains(&format!("Disposition-Notification-To: {USER}")),
        "{raw}"
    );
    let back = undo(&s, id).expect("in time");
    assert!(back.request_read_receipt);

    let id = enqueue(&s.store, &asking, 10, NOW).expect("queued again");
    let edited = edit(&s.store, id, NOW).expect("edited");
    let saved = s.store.get_draft(edited).expect("read").expect("saved");
    assert!(saved.fields.request_read_receipt);

    let plain = enqueue(&s.store, &draft(&s, "No receipt"), 10, NOW).expect("queued");
    let raw = String::from_utf8(state(&s, plain).raw).expect("ascii");
    assert!(!raw.contains("Disposition-Notification-To"));
    assert!(!undo(&s, plain).expect("in time").request_read_receipt);
}

#[tokio::test]
async fn queued_while_the_server_is_down_and_delivered_exactly_once() {
    let s = setup(&[]).await;
    s.smtp.set_down(true);
    let id = enqueue(&s.store, &draft(&s, "Offline"), 0, NOW).expect("queued");
    let report = send_due_at(&s, NOW).await;
    assert_eq!((report.sent, report.remaining), (0, 1));
    assert_eq!(report.next_attempt_at, Some(NOW + 30));
    let m = state(&s, id);
    assert_eq!(m.state, OutboxState::Queued);
    // A connection dropped during the TLS handshake reports TLS; either way
    // it's temporary.
    assert!(
        matches!(m.last_error.as_deref(), Some("network" | "tls")),
        "{:?}",
        m.last_error
    );

    s.smtp.set_down(false);
    // Not due yet.
    assert_eq!(send_due_at(&s, NOW + 10).await.sent, 0);
    let report = send_due_at(&s, NOW + 30).await;
    assert_eq!((report.sent, report.remaining), (1, 0));
    assert_eq!(state(&s, id).state, OutboxState::Sent);
    // Nothing left to send: it goes out exactly once.
    send_due_at(&s, NOW + 3_600).await;
    let sent = s.smtp.sent().await;
    assert_eq!(sent.len(), 1);
    assert_eq!(
        sent[0].envelope_to,
        vec!["bob@example.net", "carol@example.com"]
    );
    let raw = String::from_utf8_lossy(&sent[0].data).to_ascii_lowercase();
    assert!(!raw.contains("bcc:"), "no Bcc on the wire");
    assert!(raw.contains(&state(&s, id).message_id_header.to_ascii_lowercase()));
}

#[tokio::test]
async fn temporary_failures_back_off_then_give_up_after_a_day() {
    let s = setup(&[Fault::TempFailure]).await;
    let id = enqueue(&s.store, &draft(&s, "Busy"), 0, NOW).expect("queued");
    let mut now = NOW;
    let mut waits = Vec::new();
    for _ in 0..7 {
        let report = send_due_at(&s, now).await;
        let next = report.next_attempt_at.expect("still queued");
        waits.push(next - now);
        now = next;
    }
    assert_eq!(waits, [30, 60, 120, 300, 900, 900, 900]);
    assert_eq!(
        state(&s, id).last_error.as_deref(),
        Some("refused_temporary")
    );

    // A day after it was queued, it fails for good.
    let report = send_due_at(&s, NOW + GIVE_UP_AFTER_SECS).await;
    assert_eq!(report.failed, 1);
    let m = state(&s, id);
    assert_eq!(m.state, OutboxState::Failed);
    assert_eq!(m.last_error.as_deref(), Some("refused_temporary"));
    assert!(s.smtp.sent().await.is_empty());
}

/// #2804: the day counts from when the message was due, not from when it
/// was queued: one held for two days gets its day of retries at its time.
#[tokio::test]
async fn a_message_held_for_two_days_gets_its_day_of_retries_when_due() {
    let s = setup(&[Fault::TempFailure]).await;
    let due = NOW + 2 * GIVE_UP_AFTER_SECS;
    let id = enqueue(&s.store, &draft(&s, "Later"), due, NOW).expect("queued");
    assert_eq!(state(&s, id).give_up_from, due);

    // Its first attempt, two days after it was queued, fails for now.
    let report = send_due_at(&s, due).await;
    assert_eq!((report.failed, report.remaining), (0, 1), "retried");
    assert_eq!(state(&s, id).state, OutboxState::Queued);

    // A day after it was due, it fails for good.
    let report = send_due_at(&s, due + GIVE_UP_AFTER_SECS).await;
    assert_eq!(report.failed, 1);
    assert_eq!(state(&s, id).state, OutboxState::Failed);

    // Retry gives it a new day.
    let again = due + GIVE_UP_AFTER_SECS + 60;
    retry(&s.store, id, again).expect("retried");
    assert_eq!(state(&s, id).give_up_from, again);
}

/// #2804: a message moved to a later time, or held back for a sign-in, gets
/// its day from that time too.
#[tokio::test]
async fn a_moved_or_signed_out_message_counts_its_day_from_then() {
    let s = setup(&[Fault::TempFailure]).await;
    let later = NOW + 3 * GIVE_UP_AFTER_SECS;
    let moved = schedule(&s.store, &draft(&s, "Moved"), NOW + 600, NOW).expect("scheduled");
    reschedule(&s.store, moved, later).expect("moved");
    assert_eq!(state(&s, moved).give_up_from, later);

    let waiting = enqueue(&s.store, &draft(&s, "Waited"), 0, NOW).expect("queued");
    s.store
        .outbox_held_for_sign_in(waiting, later)
        .expect("held for a sign-in");
    assert_eq!(state(&s, waiting).give_up_from, later);
    // An older note never moves it back.
    s.store
        .outbox_held_for_sign_in(waiting, NOW)
        .expect("held for a sign-in");
    assert_eq!(state(&s, waiting).give_up_from, later);

    let report = send_due_at(&s, later).await;
    assert_eq!((report.failed, report.sent), (0, 0), "both retried");
    assert_eq!(state(&s, waiting).state, OutboxState::Queued);
    assert_eq!(state(&s, moved).state, OutboxState::Queued);
}

/// #2874 review: two messages wait for a sign-in. The pass stops at the
/// first, so the second is never tried while signed out; its day starts
/// again with the first's hold all the same, and its first failure after
/// the sign-in is retried, not given up.
#[tokio::test]
async fn every_message_waiting_for_a_sign_in_gets_its_day_after_it() {
    let s = setup(&[Fault::RejectLogin]).await;
    let first = enqueue(&s.store, &draft(&s, "First"), 0, NOW).expect("queued");
    let second = enqueue(&s.store, &draft(&s, "Second"), 0, NOW).expect("queued");
    send_due_at(&s, NOW).await;
    assert_eq!(
        state(&s, first).last_error.as_deref(),
        Some("sign_in_again")
    );
    assert_eq!(state(&s, second).last_error, None, "never tried");

    // Still signed out two days on: the pass stops at the first again.
    let held = NOW + 2 * GIVE_UP_AFTER_SECS;
    send_due_at(&s, held).await;
    assert_eq!(state(&s, second).give_up_from, held);

    // Signed in, the server refuses for now: the first is retried and the
    // pass stops there; the next pass tries the second, which fails for now
    // too.
    s.store.clear_sign_in_needed(s.account).expect("signed in");
    s.smtp.set_faults(vec![Fault::TempFailure]);
    send_due_at(&s, held + 60).await;
    assert_eq!(state(&s, first).attempts, 1);
    assert_eq!(state(&s, second).attempts, 0, "not tried yet");
    let report = send_due_at(&s, held + 70).await;
    assert_eq!(report.failed, 0, "not given up");
    let m = state(&s, second);
    assert_eq!((m.state, m.attempts), (OutboxState::Queued, 1));
}

#[tokio::test]
async fn permanent_failures_fail_at_once_and_can_be_retried() {
    let s = setup(&[Fault::PermFailure]).await;
    let id = enqueue(&s.store, &draft(&s, "Nope"), 0, NOW).expect("queued");
    let report = send_due_at(&s, NOW).await;
    assert_eq!((report.failed, report.remaining), (1, 0));
    let m = state(&s, id);
    assert_eq!(m.state, OutboxState::Failed);
    assert_eq!(m.last_error.as_deref(), Some("refused"));
    // Not sent again by itself.
    send_due_at(&s, NOW + 3_600).await;
    assert_eq!(state(&s, id).attempts, 1);

    retry(&s.store, id, NOW + 10).expect("retried");
    assert_eq!(state(&s, id).state, OutboxState::Queued);
    assert!(matches!(
        retry(&s.store, OutboxId(999), NOW),
        Err(OutboxError::NotFound)
    ));
}

#[tokio::test]
async fn a_missing_password_fails_the_message() {
    let s = setup(&[]).await;
    s.secrets
        .delete(&SecretKey::account_password(s.account.0))
        .expect("removed");
    let id = enqueue(&s.store, &draft(&s, "x"), 0, NOW).expect("queued");
    assert_eq!(send_due_at(&s, NOW).await.failed, 1);
    let m = state(&s, id);
    assert_eq!(m.state, OutboxState::Failed);
    // Its own code, which the Outbox words as a password not saved on this
    // device, not as a refused login (#1493).
    assert_eq!(m.last_error.as_deref(), Some("missing_credentials"));
}

/// An account in `s.store` with a password, whose SMTP server is `port` on
/// `127.0.0.1` (an address, so `localhost`'s `::1` can't reach something
/// else).
fn account_at(s: &Setup, email: &str, port: u16, security: Security, local: bool) -> AccountId {
    let account = NewAccount {
        display_name: String::new(),
        email: email.into(),
        imap_host: "127.0.0.1".into(),
        imap_port: 993,
        imap_security: Security::Tls,
        smtp_host: "127.0.0.1".into(),
        smtp_port: port,
        smtp_security: security,
        username: email.into(),
    };
    let id = if local {
        s.store.insert_local_account(&account)
    } else {
        s.store.insert_account(&account)
    }
    .expect("account");
    s.secrets
        .put(
            &SecretKey::account_password(id.0),
            &Secret::from_string(PASSWORD.into()),
        )
        .expect("password");
    id
}

fn draft_from(s: &Setup, account: AccountId, subject: &str) -> ComposeDraft {
    ComposeDraft {
        account_id: account,
        ..draft(s, subject)
    }
}

#[tokio::test]
async fn a_local_only_account_fails_with_no_server_and_retry_fails_the_same_way() {
    // The "Fixtures" account (#289) has no server (#1493). Its host and port
    // point at nothing, so a connection attempt would record `network`.
    let s = setup(&[]).await;
    let local = account_at(&s, "fixtures@example.org", 1, Security::Tls, true);
    let id = enqueue(&s.store, &draft_from(&s, local, "Fixture"), 0, NOW).expect("queued");
    let report = send_due(&s.store, &s.secrets, local, &options(&s), NOW)
        .await
        .expect("send_due");
    assert_eq!((report.failed, report.remaining), (1, 0));
    let m = state(&s, id);
    assert_eq!(m.state, OutboxState::Failed);
    assert_eq!(m.last_error.as_deref(), Some("no_server"));

    // Retry fails again the same way, still without a connection.
    retry(&s.store, id, NOW + 10).expect("retried");
    let report = send_due(&s.store, &s.secrets, local, &options(&s), NOW + 10)
        .await
        .expect("send_due");
    assert_eq!(report.failed, 1);
    let m = state(&s, id);
    assert_eq!(m.state, OutboxState::Failed);
    assert_eq!(m.last_error.as_deref(), Some("no_server"));

    // Edit reopens it as a draft, as for any failed message.
    let draft = edit(&s.store, id, NOW + 20).expect("edited");
    assert!(s.store.get_draft(draft).expect("read").is_some());
    assert!(s.store.get_outbox(id).expect("read").is_none());
}

#[tokio::test]
async fn an_oauth_account_offline_before_its_token_is_queued_not_failed() {
    // No access token cached and the refresh couldn't be made (offline):
    // `prepare` gets `CannotConnect` and keeps it queued with back-off,
    // rather than failing it for good (#1493).
    let s = setup(&[]).await;
    s.store
        .set_oauth_provider(s.account, Some("google"))
        .expect("provider");
    s.secrets
        .put(
            &SecretKey::oauth_refresh_token(s.account.0),
            &Secret::from_string("refresh-example".into()),
        )
        .expect("token");
    let id = enqueue(&s.store, &draft(&s, "Offline"), 0, NOW).expect("queued");
    let report = send_due_at(&s, NOW).await;
    assert_eq!((report.failed, report.remaining), (0, 1));
    assert_eq!(report.next_attempt_at, Some(NOW + 30));
    let m = state(&s, id);
    assert_eq!(m.state, OutboxState::Queued);
    assert_eq!(m.last_error.as_deref(), Some("network"));
    assert_eq!(m.attempts, 1);
    assert!(s.smtp.sent().await.is_empty());
}

/// A server that isn't there, as each way it can look (#1493).
#[derive(Debug, Clone, Copy)]
enum Down {
    /// Nothing listens: the connection is refused.
    Refused,
    /// The connection is accepted and closed at once: what `adb reverse`
    /// does when nothing listens on the host.
    AcceptAndClose,
    /// The connection is accepted and nothing is ever said.
    NeverGreets,
}

/// A port on `127.0.0.1` that is bound but never listens, so connections are
/// refused; the socket is held for the rest of the run so no parallel test
/// can take the port (#1600 review).
fn refused_port() -> u16 {
    mailcrane_testkit::ClosedPort::new()
        .expect("reserve")
        .leak()
}

/// A port on `127.0.0.1` that behaves as `down`. The listener threads
/// block in `accept` until the test process ends.
fn down_port(down: Down) -> u16 {
    let keep_open = match down {
        Down::Refused => return refused_port(),
        Down::AcceptAndClose => false,
        Down::NeverGreets => true,
    };
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = listener.local_addr().expect("addr").port();
    match keep_open {
        false => {
            std::thread::spawn(move || {
                for stream in listener.incoming() {
                    drop(stream);
                }
            });
        }
        true => {
            std::thread::spawn(move || {
                let mut held = Vec::new();
                for stream in listener.incoming() {
                    held.push(stream);
                }
            });
        }
    }
    port
}

#[tokio::test]
async fn an_unreachable_server_keeps_the_message_queued_never_as_a_login_problem() {
    // Refused, accepted and closed, or silent, with implicit TLS and with
    // STARTTLS: always a temporary code, never `auth` or
    // `missing_credentials` (#1493).
    let s = setup(&[]).await;
    let mut n = 0;
    for down in [Down::Refused, Down::AcceptAndClose, Down::NeverGreets] {
        for security in [Security::Tls, Security::Starttls] {
            n += 1;
            let email = format!("down{n}@example.org");
            let account = account_at(&s, &email, down_port(down), security, false);
            let id = enqueue(&s.store, &draft_from(&s, account, "Down"), 0, NOW).expect("queued");
            // Silent servers only need to outlast this.
            let options = SendOptions {
                timeout: Duration::from_secs(2),
                ..options(&s)
            };
            let report = send_due(&s.store, &s.secrets, account, &options, NOW)
                .await
                .expect("send_due");
            let m = state(&s, id);
            let case = format!("{down:?} {security:?}: {:?}", m.last_error);
            assert_eq!((report.failed, report.remaining), (0, 1), "{case}");
            assert_eq!(m.state, OutboxState::Queued, "{case}");
            // A refused port can also time out: Windows retries the
            // connection for about two seconds before giving up.
            let expected: &[&str] = match down {
                Down::NeverGreets => &["timeout"],
                Down::Refused | Down::AcceptAndClose => &["network", "tls", "timeout"],
            };
            assert!(
                expected.contains(&m.last_error.as_deref().unwrap_or_default()),
                "{case}"
            );
        }
    }
}

#[tokio::test]
async fn invalid_messages_are_refused_at_enqueue() {
    let s = setup(&[]).await;
    let mut bad = draft(&s, "x");
    bad.to = vec!["not an address".into()];
    assert!(matches!(
        enqueue(&s.store, &bad, 0, NOW),
        Err(SendError::InvalidRecipients(_))
    ));
    bad.to.clear();
    bad.bcc.clear();
    assert!(matches!(
        enqueue(&s.store, &bad, 0, NOW),
        Err(SendError::NoRecipients)
    ));
    assert!(s.store.list_outbox(s.account).expect("list").is_empty());
}

#[tokio::test]
async fn the_outbox_survives_a_reopen() {
    let dir = tempfile::tempdir().expect("dir");
    let path = dir.path().join("o.db");
    let s = setup_with(&[], Store::open(&path).expect("store")).await;
    let id = enqueue(&s.store, &draft(&s, "Kept"), 0, NOW).expect("queued");
    let account = s.account;
    drop(s.store);
    let store = Store::open(&path).expect("reopen");
    let m = store.get_outbox(id).expect("read").expect("kept");
    assert_eq!(m.state, OutboxState::Queued);
    assert_eq!(m.fields.subject, "Kept");
    assert_eq!(store.outbox_accounts().expect("accounts"), [account]);
}

#[tokio::test]
async fn not_before_holds_a_message_back() {
    let s = setup(&[]).await;
    let id = enqueue(&s.store, &draft(&s, "Later"), NOW + 600, NOW).expect("queued");
    assert_eq!(send_due_at(&s, NOW).await.sent, 0);
    assert_eq!(send_due_at(&s, NOW + 599).await.sent, 0);
    assert_eq!(send_due_at(&s, NOW + 600).await.sent, 1);
    assert_eq!(state(&s, id).state, OutboxState::Sent);
}

#[tokio::test]
async fn a_claimed_message_is_never_sent_twice() {
    let s = setup(&[]).await;
    let id = enqueue(&s.store, &draft(&s, "Once"), 0, NOW).expect("queued");
    assert!(s.store.claim_outbox(id).expect("claim"));
    assert!(
        !s.store.claim_outbox(id).expect("claim"),
        "second claim refused"
    );
    // Another sender finds nothing to send.
    assert_eq!(
        send_one(&s.store, &s.secrets, id, &options(&s), NOW)
            .await
            .expect("send"),
        None
    );
    assert!(s.smtp.sent().await.is_empty());
    // And it can't be deleted while being sent.
    assert!(matches!(
        delete(&s.store, id, NOW),
        Err(OutboxError::NotFound)
    ));
}

async fn imap_with_sent(message_id: Option<&str>) -> FakeImap {
    let mut sent = Vec::new();
    if let Some(id) = message_id {
        sent.push(
            format!("From: ann@example.org\r\nSubject: x\r\nMessage-ID: <{id}>\r\n\r\nx\r\n")
                .into_bytes(),
        );
    }
    FakeImap::builder()
        .user(USER, PASSWORD)
        .folder("INBOX", vec![])
        .folder("Sent", sent)
        .special_use("Sent", "\\Sent")
        .start()
        .await
        .expect("fake imap")
}

async fn recover(s: &Setup, imap: &FakeImap) -> usize {
    let mut config = ImapConfig::new("localhost", imap.addr().port(), ImapSecurity::ImplicitTls)
        .with_extra_root_cert(imap.root_cert_der().to_vec());
    config.command_timeout = HANG_GUARD;
    let mut session =
        mailcrane_imap::Session::connect(&config, USER, &mailcrane_imap::Secret::new(PASSWORD))
            .await
            .expect("connects");
    let listed = session.list_folders().await.expect("list");
    save_folders(&s.store, s.account, &listed).expect("save");
    let found = recover_interrupted(&s.store, &mut session, s.account, NOW + 100)
        .await
        .expect("recover");
    session.logout().await;
    found
}

#[tokio::test]
async fn an_interrupted_send_found_in_sent_is_not_sent_again() {
    let s = setup(&[]).await;
    let id = enqueue(&s.store, &draft(&s, "Crash"), 0, NOW).expect("queued");
    // The app stopped after claiming the message (it may have gone out).
    s.store
        .set_outbox_state(id, OutboxState::Sending)
        .expect("state");
    let message_id = state(&s, id).message_id_header;
    let imap = imap_with_sent(Some(&message_id)).await;
    assert_eq!(recover(&s, &imap).await, 1);
    assert_eq!(state(&s, id).state, OutboxState::Sent);
    send_due_at(&s, NOW + 200).await;
    assert!(s.smtp.sent().await.is_empty(), "not resent");
}

#[tokio::test]
async fn an_interrupted_send_not_in_sent_is_sent_again() {
    let s = setup(&[]).await;
    let id = enqueue(&s.store, &draft(&s, "Crash"), 0, NOW).expect("queued");
    s.store
        .set_outbox_state(id, OutboxState::Sending)
        .expect("state");
    let imap = imap_with_sent(None).await;
    assert_eq!(recover(&s, &imap).await, 0);
    assert_eq!(state(&s, id).state, OutboxState::Queued);
    assert_eq!(send_due_at(&s, NOW + 200).await.sent, 1);
    assert_eq!(s.smtp.sent().await.len(), 1);
}

/// [`imap_with_sent`] holding `message_ids` in Sent, with `quirks` and
/// `faults`.
async fn imap_with_sent_as(message_ids: &[&str], quirks: &[Quirk], faults: &[Fault]) -> FakeImap {
    let sent = message_ids
        .iter()
        .map(|id| {
            format!("From: ann@example.org\r\nSubject: x\r\nMessage-ID: <{id}>\r\n\r\nx\r\n")
                .into_bytes()
        })
        .collect();
    let mut builder = FakeImap::builder()
        .user(USER, PASSWORD)
        .folder("INBOX", vec![])
        .folder("Sent", sent)
        .special_use("Sent", "\\Sent");
    for quirk in quirks {
        builder = builder.quirk(*quirk);
    }
    for fault in faults {
        builder = builder.fault(fault.clone());
    }
    builder.start().await.expect("fake imap")
}

/// [`recover`] at `now`, returning what `recover_interrupted` returned.
async fn try_recover(
    s: &Setup,
    imap: &FakeImap,
    now: i64,
) -> Result<usize, mailcrane_core::sync::SyncError> {
    let mut config = ImapConfig::new("localhost", imap.addr().port(), ImapSecurity::ImplicitTls)
        .with_extra_root_cert(imap.root_cert_der().to_vec());
    config.command_timeout = HANG_GUARD;
    let mut session =
        mailcrane_imap::Session::connect(&config, USER, &mailcrane_imap::Secret::new(PASSWORD))
            .await
            .expect("connects");
    let listed = session.list_folders().await.expect("list");
    save_folders(&s.store, s.account, &listed).expect("save");
    let result = recover_interrupted(&s.store, &mut session, s.account, now).await;
    session.logout().await;
    result
}

/// A message the app was sending when it stopped, and when it was due.
fn interrupted(s: &Setup, subject: &str) -> (OutboxId, i64) {
    let id = enqueue(&s.store, &draft(s, subject), 0, NOW).expect("queued");
    s.store
        .set_outbox_state(id, OutboxState::Sending)
        .expect("state");
    let m = state(s, id);
    (id, m.next_attempt_at.max(m.not_before))
}

fn held_error(result: &Result<usize, mailcrane_core::sync::SyncError>) -> bool {
    matches!(
        result,
        Err(mailcrane_core::sync::SyncError::SearchUnanswered)
    )
}

/// #1924: the Sent search gets no answer from a server that had to send
/// one (an ESEARCH it can't read, one for another command, or nothing from
/// an IMAP4rev2-only server). The message may have gone out, so it is held:
/// left `sending`, not sent again, and the check fails so it is run again.
/// Before the fix it was queued again and the recipients got it twice.
#[tokio::test]
async fn an_interrupted_send_with_no_search_answer_is_held() {
    for quirks in [
        vec![Quirk::EsearchUnreadable],
        vec![Quirk::EsearchOtherTag],
        vec![Quirk::SearchWithoutAnswer, Quirk::Imap4Rev2Only],
    ] {
        let s = setup(&[]).await;
        let (id, due) = interrupted(&s, "Crash");
        let message_id = state(&s, id).message_id_header;
        let imap = imap_with_sent_as(&[&message_id], &quirks, &[]).await;
        let now = due + GIVE_UP_AFTER_SECS - 1;
        let result = try_recover(&s, &imap, now).await;
        assert!(held_error(&result), "{quirks:?}: {result:?}");
        assert_eq!(state(&s, id).state, OutboxState::Sending, "{quirks:?}");
        assert_eq!(send_due_at(&s, now).await.sent, 0, "{quirks:?}");
        assert!(s.smtp.sent().await.is_empty(), "{quirks:?}");
    }
}

/// #1924: a rev1 server that leaves out an empty `* SEARCH` (the default
/// fake lists IMAP4rev1, so it stays in rev1 mode) is read as "not in
/// Sent", as before: the message is sent again, once.
#[tokio::test]
async fn an_interrupted_send_with_no_answer_from_a_rev1_server_is_sent_again() {
    let s = setup(&[]).await;
    let (id, _) = interrupted(&s, "Crash");
    let imap = imap_with_sent_as(&[], &[Quirk::SearchWithoutAnswer], &[]).await;
    assert_eq!(try_recover(&s, &imap, NOW + 100).await.expect("recover"), 0);
    assert_eq!(state(&s, id).state, OutboxState::Queued);
    assert_eq!(send_due_at(&s, NOW + 200).await.sent, 1);
    assert_eq!(s.smtp.sent().await.len(), 1);
}

/// #1924: held for at most a day after it was due; after that a lost
/// message is worse than a duplicate, and it is sent again, once.
#[tokio::test]
async fn an_interrupted_send_held_for_a_day_is_sent_again() {
    let s = setup(&[]).await;
    let (id, due) = interrupted(&s, "Crash");
    let imap = imap_with_sent_as(&[], &[Quirk::EsearchUnreadable], &[]).await;
    let now = due + GIVE_UP_AFTER_SECS;
    assert_eq!(try_recover(&s, &imap, now).await.expect("recover"), 0);
    assert_eq!(state(&s, id).state, OutboxState::Queued);
    assert_eq!(send_due_at(&s, now + 100).await.sent, 1);
    assert_eq!(s.smtp.sent().await.len(), 1);
}

/// #1924: one interrupted message found in Sent and one whose search got no
/// answer: the found one is marked sent and its recipients recorded, the
/// other is held, and the check fails.
#[tokio::test]
async fn an_unanswered_search_holds_only_its_own_message() {
    let s = setup(&[]).await;
    let (found, _) = interrupted(&s, "Found");
    let (unknown, due) = interrupted(&s, "Unknown");
    let found_id = state(&s, found).message_id_header;
    let unknown_id = state(&s, unknown).message_id_header;
    let imap = imap_with_sent_as(
        &[&found_id],
        &[],
        &[Fault::EsearchUnreadableOnce(unknown_id)],
    )
    .await;
    let now = due + 100;
    assert!(
        mailcrane_core::contacts::suggest(&s.store, Some(s.account), "bob", 10, now)
            .expect("suggest")
            .is_empty()
    );
    let result = try_recover(&s, &imap, now).await;
    assert!(held_error(&result), "{result:?}");
    assert_eq!(state(&s, found).state, OutboxState::Sent);
    assert_eq!(state(&s, unknown).state, OutboxState::Sending);
    let contacts = mailcrane_core::contacts::suggest(&s.store, Some(s.account), "bob", 10, now)
        .expect("suggest");
    assert_eq!(
        contacts
            .iter()
            .map(|c| c.email.as_str())
            .collect::<Vec<_>>(),
        ["bob@example.net"]
    );
    assert_eq!(send_due_at(&s, now).await.sent, 0);
    assert!(s.smtp.sent().await.is_empty());
}

/// [`try_recover`], leaving alone the messages `in_flight` names (#1932).
async fn try_recover_except(
    s: &Setup,
    imap: &FakeImap,
    now: i64,
    in_flight: &(dyn Fn(OutboxId) -> bool + Sync),
) -> Result<usize, mailcrane_core::sync::SyncError> {
    let mut config = ImapConfig::new("localhost", imap.addr().port(), ImapSecurity::ImplicitTls)
        .with_extra_root_cert(imap.root_cert_der().to_vec());
    config.command_timeout = HANG_GUARD;
    let mut session =
        mailcrane_imap::Session::connect(&config, USER, &mailcrane_imap::Secret::new(PASSWORD))
            .await
            .expect("connects");
    let listed = session.list_folders().await.expect("list");
    save_folders(&s.store, s.account, &listed).expect("save");
    let result =
        recover_interrupted_except(&s.store, &mut session, s.account, now, in_flight).await;
    session.logout().await;
    result
}

/// How many times each Message-ID reached the SMTP server.
async fn deliveries(s: &Setup, id: OutboxId) -> usize {
    let message_id = state(s, id).message_id_header;
    s.smtp
        .sent()
        .await
        .iter()
        .filter(|m| String::from_utf8_lossy(&m.data).contains(&format!("<{message_id}>")))
        .count()
}

/// #1932: a held message counts as left, and the sender looks again in
/// [`HOLD_RECHECK_SECS`] (or sooner, when queued mail is due first). Before
/// the fix only queued mail counted: nothing left, and the sender stopped.
#[tokio::test]
async fn a_held_send_is_counted_and_checked_again() {
    let s = setup(&[]).await;
    let (held, due) = interrupted(&s, "Held");
    let imap = imap_with_sent_as(&[], &[Quirk::EsearchUnreadable], &[]).await;
    let now = due + 100;
    assert!(held_error(&try_recover(&s, &imap, now).await));
    let report = send_due_at(&s, now).await;
    assert_eq!(report.remaining, 1);
    assert_eq!(report.next_attempt_at, Some(now + HOLD_RECHECK_SECS));
    assert_eq!(state(&s, held).state, OutboxState::Sending);

    // Queued mail due sooner comes first; due later, the recheck does.
    let soon = enqueue(&s.store, &draft(&s, "Soon"), now + 60, now).expect("queued");
    let report = send_due_at(&s, now).await;
    assert_eq!(report.remaining, 2);
    assert_eq!(report.next_attempt_at, Some(now + 60));
    s.store
        .outbox_retry_at(soon, 1, now + HOLD_RECHECK_SECS + 60, "network")
        .expect("later");
    let report = send_due_at(&s, now).await;
    assert_eq!(report.next_attempt_at, Some(now + HOLD_RECHECK_SECS));
    assert!(s.smtp.sent().await.is_empty());

    // The one place that counts: a message being sent right now isn't left.
    let pending = status(&s.store, s.account, now, &|id| id == held).expect("status");
    assert_eq!(pending.remaining, 1);
    assert_eq!(pending.held, 0);
    assert_eq!(pending.next_attempt_at, Some(now + HOLD_RECHECK_SECS + 60));
    let pending = status(&s.store, s.account, now, &|_| false).expect("status");
    assert_eq!((pending.remaining, pending.held), (2, 1));
}

/// #1932: a message being sent right now is `sending` because of that
/// send, not a stopped one: recovery leaves it alone though it isn't in
/// Sent, and still handles the others.
#[tokio::test]
async fn recovery_leaves_a_message_being_sent_alone() {
    let s = setup(&[]).await;
    let (going, _) = interrupted(&s, "Going out");
    let (stopped, _) = interrupted(&s, "Stopped");
    let imap = imap_with_sent_as(&[], &[], &[]).await;
    let found = try_recover_except(&s, &imap, NOW + 100, &|id| id == going)
        .await
        .expect("recover");
    assert_eq!(found, 0);
    assert_eq!(state(&s, going).state, OutboxState::Sending);
    assert_eq!(state(&s, stopped).state, OutboxState::Queued);
}

/// #1947 review: a compose send (outside the sender's per-account lock)
/// finishes while recovery's Sent search for the same message is out: it
/// records the message sent, with a refused recipient, and drops its mark.
/// Recovery, which read the message as `sending` before, must not write
/// over that: it would wipe the refused recipient and ask for a second
/// Sent copy. Before the fix it did.
#[tokio::test]
async fn recovery_never_overwrites_a_send_that_just_finished() {
    let dir = tempfile::tempdir().expect("dir");
    let path = dir.path().join("race.db");
    let s = setup_with(&[], Store::open(&path).expect("store")).await;
    let (id, due) = interrupted(&s, "Raced");
    let message_id = state(&s, id).message_id_header;
    let imap = imap_with_sent_as(&[&message_id], &[], &[]).await;
    let now = due + 100;
    // Asked before the list is used, before the search, then after it:
    // the compose send records the message as the search comes back.
    let asked = std::sync::atomic::AtomicUsize::new(0);
    let finish_compose = |asked_about: OutboxId| {
        if asked_about == id && asked.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 2 {
            let other = Store::open(&path).expect("second connection");
            other
                .outbox_sent(id, &["refused@example.org".to_owned()], now - 5)
                .expect("compose records it");
            other
                .set_sent_copy(id, SentCopy::Saved)
                .expect("copy saved");
        }
        false
    };
    let found = try_recover_except(&s, &imap, now, &finish_compose)
        .await
        .expect("recover");
    assert_eq!(found, 0, "compose had already recorded it");
    let m = state(&s, id);
    assert_eq!(m.state, OutboxState::Sent);
    assert_eq!(m.rejected, ["refused@example.org"]);
    assert_eq!(m.sent_at, Some(now - 5));
    assert_eq!(m.sent_copy, SentCopy::Saved, "no second copy");
}

/// #1932: the connection drops on the Sent search for message 2 of 3.
/// Message 1 is handled by its answer (in Sent: marked sent); 2 and 3 may
/// be in Sent too, so they stay `sending` and the check fails. The next
/// check, on a working connection, settles them, and nothing goes twice.
/// Before the fix the failed search read as "not in Sent", and 2 and 3
/// were queued again, though either may have gone out.
#[tokio::test]
async fn a_search_error_mid_recovery_leaves_the_rest_sending() {
    let s = setup(&[]).await;
    let (first, due) = interrupted(&s, "First");
    let (second, _) = interrupted(&s, "Second");
    let (third, _) = interrupted(&s, "Third");
    let first_id = state(&s, first).message_id_header;
    let second_id = state(&s, second).message_id_header;
    let third_id = state(&s, third).message_id_header;
    // 1 and 3 went out before the app stopped; 2 didn't.
    let imap = imap_with_sent_as(
        &[&first_id, &third_id],
        &[],
        &[Fault::DropAfterCommandOnce(second_id)],
    )
    .await;
    let now = due + 100;
    let result = try_recover(&s, &imap, now).await;
    assert!(
        matches!(result, Err(mailcrane_core::sync::SyncError::Imap(_))),
        "{result:?}"
    );
    assert_eq!(state(&s, first).state, OutboxState::Sent);
    assert_eq!(state(&s, second).state, OutboxState::Sending);
    assert_eq!(state(&s, third).state, OutboxState::Sending);
    assert_eq!(send_due_at(&s, now).await.sent, 0);

    assert_eq!(try_recover(&s, &imap, now + 300).await.expect("recover"), 1);
    assert_eq!(state(&s, second).state, OutboxState::Queued);
    assert_eq!(state(&s, third).state, OutboxState::Sent);
    assert_eq!(send_due_at(&s, now + 400).await.sent, 1);
    assert_eq!(deliveries(&s, first).await, 0);
    assert_eq!(deliveries(&s, second).await, 1);
    assert_eq!(deliveries(&s, third).await, 0);
}

/// #1932: a message past its day when the connection drops is sent again,
/// as a held one past its day is (#1924): a lost message is worse.
#[tokio::test]
async fn a_search_error_after_the_day_sends_it_again() {
    let s = setup(&[]).await;
    let (id, due) = interrupted(&s, "Old");
    let message_id = state(&s, id).message_id_header;
    let imap = imap_with_sent_as(&[], &[], &[Fault::DropAfterCommandOnce(message_id)]).await;
    let now = due + GIVE_UP_AFTER_SECS;
    assert!(try_recover(&s, &imap, now).await.is_err());
    assert_eq!(state(&s, id).state, OutboxState::Queued);
    assert_eq!(send_due_at(&s, now + 100).await.sent, 1);
    assert_eq!(deliveries(&s, id).await, 1);
}

/// #1932: refusals keep their old reading. A search refused with `NO` is
/// "not in Sent", and a SELECT of Sent refused with `NO` is "can't check":
/// either way the message is sent again. A SELECT that fails any other way
/// (the connection drops) stops the check and holds the message.
#[tokio::test]
async fn a_refused_search_or_select_sends_it_again_but_a_dropped_select_holds_it() {
    for (fault, requeued) in [
        (
            Fault::RefuseCommand {
                folder: None,
                text: "UID SEARCH".into(),
            },
            true,
        ),
        (
            Fault::RefuseCommand {
                folder: None,
                text: "SELECT".into(),
            },
            true,
        ),
        (Fault::DropAfterCommandOnce("SELECT".into()), false),
    ] {
        let s = setup(&[]).await;
        let (id, due) = interrupted(&s, "Crash");
        let imap = imap_with_sent_as(&[], &[], std::slice::from_ref(&fault)).await;
        let result = try_recover(&s, &imap, due + 100).await;
        if requeued {
            assert_eq!(result.expect("recover"), 0, "{fault:?}");
            assert_eq!(state(&s, id).state, OutboxState::Queued, "{fault:?}");
        } else {
            assert!(
                matches!(result, Err(mailcrane_core::sync::SyncError::Imap(_))),
                "{fault:?}: {result:?}"
            );
            assert_eq!(state(&s, id).state, OutboxState::Sending, "{fault:?}");
        }
    }
}

#[tokio::test]
async fn a_failed_message_can_be_edited_as_a_draft_or_deleted() {
    let s = setup(&[Fault::PermFailure]).await;
    let id = enqueue(&s.store, &draft(&s, "Fix me"), 0, NOW).expect("queued");
    send_due_at(&s, NOW).await;
    let draft_id = edit(&s.store, id, NOW).expect("edited");
    let d = s.store.get_draft(draft_id).expect("read").expect("draft");
    assert_eq!(d.fields.subject, "Fix me");
    assert_eq!(d.fields.bcc, ["carol@example.com"]);
    assert!(s.store.get_outbox(id).expect("read").is_none());

    let other = enqueue(&s.store, &draft(&s, "Bin me"), 0, NOW).expect("queued");
    assert_eq!(
        delete(&s.store, other, NOW)
            .expect("deleted")
            .fields
            .subject,
        "Bin me"
    );
    assert!(s.store.list_outbox(s.account).expect("list").is_empty());
}

#[tokio::test]
async fn undo_within_the_delay_returns_the_whole_draft_and_sends_nothing() {
    let s = setup(&[]).await;
    let mut d = draft(&s, "Oops");
    d.in_reply_to = Some("p@example.net".into());
    d.references = vec!["p@example.net".into()];
    let id = enqueue(&s.store, &d, NOW + 10, NOW).expect("queued");
    // Nothing reaches the server before the delay is over.
    for t in [NOW, NOW + 5, NOW + 9] {
        assert_eq!(send_due_at(&s, t).await.sent, 0);
    }
    assert!(s.smtp.sent().await.is_empty());
    let back = undo(&s, id).expect("still undoable");
    assert_eq!(back, d, "exactly as it was");
    assert!(s.store.get_outbox(id).expect("read").is_none());
    send_due_at(&s, NOW + 60).await;
    assert!(s.smtp.sent().await.is_empty());
}

/// #2492: a deliberate "off" and no choice stay apart through Undo send and Edit, and both send plain.
#[tokio::test]
async fn undo_send_and_edit_keep_no_choice_and_a_chosen_off_apart() {
    use mailcrane_core::compose::ComposeSecurity;
    let s = setup(&[]).await;
    for (security, label) in [
        (None, "no choice"),
        (Some(ComposeSecurity::default()), "chosen off"),
        (
            Some(ComposeSecurity {
                scheme: mailcrane_store::SecurityScheme::Smime,
                ..Default::default()
            }),
            "chosen off, S/MIME",
        ),
    ] {
        let mut d = draft(&s, label);
        d.security = security;
        let id = enqueue(&s.store, &d, NOW + 10, NOW).expect("sends plain, queued");
        assert_eq!(undo(&s, id).expect("in time").security, security, "{label}");
        let id = enqueue(&s.store, &d, NOW + 10, NOW).expect("queued again");
        let edited = edit(&s.store, id, NOW).expect("edited");
        let saved = s.store.get_draft(edited).expect("read").expect("saved");
        let back = mailcrane_core::drafts::compose_of_fields(saved.account_id, saved.fields);
        assert_eq!(back.security, security, "{label}, edited");
    }
}

#[tokio::test]
async fn undo_after_sending_started_is_too_late() {
    let s = setup(&[]).await;
    let id = enqueue(&s.store, &draft(&s, "Gone"), NOW + 10, NOW).expect("queued");
    assert_eq!(send_due_at(&s, NOW + 10).await.sent, 1);
    assert_eq!(undo(&s, id), None);
    assert_eq!(
        state(&s, id).state,
        OutboxState::Sent,
        "a sent record is kept"
    );

    let busy = enqueue(&s.store, &draft(&s, "Busy"), 0, NOW).expect("queued");
    assert!(s.store.claim_outbox(busy).expect("claim"));
    assert_eq!(undo(&s, busy), None);
    assert_eq!(undo(&s, OutboxId(999)), None);
}

#[tokio::test]
async fn no_delay_sends_at_once() {
    let s = setup(&[]).await;
    enqueue(&s.store, &draft(&s, "Now"), 0, NOW).expect("queued");
    assert_eq!(send_due_at(&s, NOW).await.sent, 1);
}

// ---- Scheduled send (M4-07)

#[tokio::test]
async fn a_device_scheduled_message_waits_for_its_time_and_goes_once() {
    let s = setup(&[]).await;
    let id = schedule(&s.store, &draft(&s, "Later"), NOW + 3_600, NOW).expect("scheduled");
    assert_eq!(send_due_at(&s, NOW).await.sent, 0);
    assert_eq!(
        state(&s, id).schedule_mode,
        mailcrane_store::ScheduleMode::Device,
        "no FUTURERELEASE: this device sends it"
    );
    assert_eq!(send_due_at(&s, NOW + 3_599).await.sent, 0);
    assert!(s.smtp.sent().await.is_empty(), "not before its time");
    assert_eq!(send_due_at(&s, NOW + 3_600).await.sent, 1);
    send_due_at(&s, NOW + 7_200).await;
    let sent = s.smtp.sent().await;
    assert_eq!(sent.len(), 1, "sent once");
    assert!(sent[0].mail_params.is_empty());
}

#[tokio::test]
async fn with_futurerelease_the_server_holds_it_from_the_start() {
    let s = setup_full(
        &[],
        &[Quirk::FutureRelease],
        Store::open_in_memory().expect("store"),
    )
    .await;
    let id = schedule(&s.store, &draft(&s, "Held"), NOW + 3_600, NOW).expect("scheduled");
    send_due_at(&s, NOW).await;
    let sent = s.smtp.sent().await;
    assert_eq!(sent.len(), 1, "submitted at once");
    // 1_800_003_600 is 2027-01-15T09:00:00Z.
    assert_eq!(sent[0].mail_params, ["HOLDUNTIL=2027-01-15T09:00:00Z"]);
    let m = state(&s, id);
    assert_eq!(m.schedule_mode, mailcrane_store::ScheduleMode::Server);
    assert_eq!(m.state, OutboxState::Sent);
    // The server has it: it can't be cancelled or moved from here.
    assert_eq!(undo(&s, id), None);
    assert!(reschedule(&s.store, id, NOW + 60).is_err());
    send_due_at(&s, NOW + 3_600).await;
    assert_eq!(s.smtp.sent().await.len(), 1, "never sent a second time");
}

#[tokio::test]
async fn too_far_ahead_for_the_server_the_device_sends_it() {
    let s = setup_full(
        &[],
        &[Quirk::FutureRelease],
        Store::open_in_memory().expect("store"),
    )
    .await;
    // The fake holds up to 604800 s (a week).
    let id = schedule(&s.store, &draft(&s, "Far"), NOW + 700_000, NOW).expect("scheduled");
    send_due_at(&s, NOW).await;
    assert!(s.smtp.sent().await.is_empty());
    assert_eq!(
        state(&s, id).schedule_mode,
        mailcrane_store::ScheduleMode::Device
    );
}

#[tokio::test]
async fn a_hold_the_server_refuses_goes_back_in_the_queue_for_the_device() {
    // The message is claimed (`sending`) before the HOLDUNTIL submission;
    // when that fails it is queued again for its time (#1360: through the
    // sender's own requeue, since Retry's no longer matches `sending`).
    let s = setup_full(
        &[Fault::PermFailure],
        &[Quirk::FutureRelease],
        Store::open_in_memory().expect("store"),
    )
    .await;
    let id = schedule(&s.store, &draft(&s, "Held"), NOW + 3_600, NOW).expect("scheduled");
    send_due_at(&s, NOW).await;
    assert!(s.smtp.sent().await.is_empty());
    let m = state(&s, id);
    assert_eq!(
        (m.state, m.schedule_mode, m.next_attempt_at),
        (
            OutboxState::Queued,
            mailcrane_store::ScheduleMode::Device,
            NOW + 3_600
        )
    );
}

#[tokio::test]
async fn a_scheduled_message_can_be_moved_or_cancelled_before_it_goes() {
    let s = setup(&[]).await;
    let id = schedule(&s.store, &draft(&s, "Move me"), NOW + 600, NOW).expect("scheduled");
    reschedule(&s.store, id, NOW + 1_200).expect("moved");
    assert_eq!(
        send_due_at(&s, NOW + 600).await.sent,
        0,
        "not at the old time"
    );
    assert_eq!(
        send_due_at(&s, NOW + 1_200).await.sent,
        1,
        "at the new time"
    );

    let other = schedule(&s.store, &draft(&s, "Cancel me"), NOW + 600, NOW).expect("scheduled");
    let back = undo(&s, other).expect("cancelled");
    assert_eq!(back.subject, "Cancel me");
    send_due_at(&s, NOW + 3_600).await;
    assert_eq!(s.smtp.sent().await.len(), 1);
    assert!(reschedule(&s.store, OutboxId(999), NOW).is_err());
}

#[tokio::test]
async fn a_rejected_login_keeps_the_message_queued_and_stops_trying_to_send() {
    // #766: SMTP 535 signs the account out for sending. The message stays queued (not failed, not counted
    // as an attempt) with the reason, and no further login is tried until the user signs in again.
    let s = setup(&[Fault::RejectLogin]).await;
    let id = enqueue(&s.store, &draft(&s, "Hello"), 0, NOW).expect("queued");
    let report = send_due_at(&s, NOW).await;
    assert_eq!((report.failed, report.remaining), (0, 1));
    let m = state(&s, id);
    assert_eq!(m.state, OutboxState::Queued);
    assert_eq!(m.attempts, 0);
    assert_eq!(m.last_error.as_deref(), Some("sign_in_again"));
    assert!(s
        .store
        .needs_sign_in_for(s.account, mailcrane_store::SignInScope::Sending)
        .expect("read"));

    // With the server gone, a login attempt would record a network error: none is made.
    s.smtp.set_down(true);
    send_due_at(&s, NOW + 3_600).await;
    let m = state(&s, id);
    assert_eq!(m.state, OutboxState::Queued);
    assert_eq!(m.attempts, 0);
    assert_eq!(m.last_error.as_deref(), Some("sign_in_again"));
    assert!(s.smtp.sent().await.is_empty());
}

/// #1873: the user signed in again after the pass read the password, so the
/// 535 isn't recorded and the message waits for the ordinary retry.
#[tokio::test]
async fn a_rejection_after_signing_in_again_retries_like_a_temporary_failure() {
    let s = setup(&[Fault::RejectLogin]).await;
    let id = enqueue(&s.store, &draft(&s, "Hello"), 0, NOW).expect("queued");
    let prepared = prepare(&s.store, &s.secrets, id, &options(&s), NOW)
        .expect("prepare")
        .expect("claimed");
    s.store.clear_sign_in_needed(s.account).expect("signed in");
    let attempt = mailcrane_core::compose::send_prepared_attempt(prepared, |_, _| {}).await;
    let outcome = record_attempt(&s.store, id, attempt, NOW)
        .await
        .expect("recorded");
    assert!(matches!(outcome, SendOutcome::Queued { .. }), "{outcome:?}");
    assert!(!s
        .store
        .needs_sign_in_for(s.account, mailcrane_store::SignInScope::Sending)
        .expect("read"));
    let m = state(&s, id);
    assert_eq!(m.state, OutboxState::Queued, "not failed");
    assert_ne!(m.last_error.as_deref(), Some("sign_in_again"));
}

/// #1873 review: a message queued more than a day ago (a long-scheduled
/// one, or one waiting for a sign-in) isn't given up on because a stale
/// rejection came back as a connection error: it is retried.
#[tokio::test]
async fn a_stale_rejection_of_an_old_message_is_retried_not_failed() {
    let s = setup(&[Fault::RejectLogin]).await;
    let id = enqueue(&s.store, &draft(&s, "Old"), 0, NOW).expect("queued");
    let prepared = prepare(&s.store, &s.secrets, id, &options(&s), NOW)
        .expect("prepare")
        .expect("claimed");
    s.store.clear_sign_in_needed(s.account).expect("signed in");
    let attempt = mailcrane_core::compose::send_prepared_attempt(prepared, |_, _| {}).await;
    let later = NOW + 3 * mailcrane_core::outbox::GIVE_UP_AFTER_SECS;
    let outcome = record_attempt(&s.store, id, attempt, later)
        .await
        .expect("recorded");
    assert!(matches!(outcome, SendOutcome::Queued { .. }), "{outcome:?}");
    let m = state(&s, id);
    assert_eq!(m.state, OutboxState::Queued, "not failed");
}

/// Reads from `inner`, and the user signs in again as the password is read:
/// after the pass took its sign-in count, before the server's answer.
struct SignsInOnRead {
    inner: MemorySecretStore,
    db: std::path::PathBuf,
    account: AccountId,
}

impl SecretStore for SignsInOnRead {
    fn put(
        &self,
        key: &SecretKey,
        value: &Secret,
    ) -> Result<(), mailcrane_core::secrets::SecretError> {
        self.inner.put(key, value)
    }
    fn get(&self, key: &SecretKey) -> Result<Option<Secret>, mailcrane_core::secrets::SecretError> {
        let got = self.inner.get(key);
        Store::open(&self.db)
            .expect("store")
            .clear_sign_in_needed(self.account)
            .expect("signed in");
        got
    }
    fn delete(&self, key: &SecretKey) -> Result<(), mailcrane_core::secrets::SecretError> {
        self.inner.delete(key)
    }
    fn shared(&self) -> Option<std::sync::Arc<dyn SecretStore>> {
        None
    }
}

/// #1873: a scheduled message's hold, rejected with a password the user
/// replaced as it was read, signs nothing out and stays undecided.
#[tokio::test]
async fn a_scheduled_rejection_after_signing_in_again_is_not_recorded() {
    let dir = tempfile::tempdir().expect("dir");
    let s = setup_full(
        &[Fault::RejectLogin],
        &[Quirk::FutureRelease],
        file_store(&dir),
    )
    .await;
    let id = schedule(&s.store, &draft(&s, "Later"), NOW + 3_600, NOW).expect("scheduled");
    let racing = SignsInOnRead {
        inner: MemorySecretStore::new(),
        db: dir.path().join("m.db"),
        account: s.account,
    };
    racing
        .put(
            &SecretKey::account_password(s.account.0),
            &Secret::from_string(PASSWORD.into()),
        )
        .expect("password");
    decide_scheduled(&s.store, &racing, s.account, &options(&s), NOW)
        .await
        .expect("decide");
    assert!(!s
        .store
        .needs_sign_in_for(s.account, mailcrane_store::SignInScope::Sending)
        .expect("read"));
    let m = state(&s, id);
    assert_eq!(m.state, OutboxState::Queued);
    assert_eq!(m.schedule_mode, ScheduleMode::Pending);
    assert_eq!(m.attempts, 0);
}

#[tokio::test]
async fn undo_keeps_the_chosen_priority() {
    // #949: a message sent as High, undone, comes back as High, and its queued copy is marked.
    let s = setup(&[]).await;
    let mut d = draft(&s, "Urgent");
    d.priority = mailcrane_mime::Priority::High;
    let id = enqueue(&s.store, &d, NOW + 10, NOW).expect("queued");
    let queued = s.store.get_outbox(id).expect("read").expect("queued");
    let raw = String::from_utf8_lossy(&queued.raw).into_owned();
    assert!(raw.contains("\r\nX-Priority: 1 (Highest)\r\n"), "{raw}");
    let back = undo(&s, id).expect("still undoable");
    assert_eq!(back.priority, mailcrane_mime::Priority::High);
    assert_eq!(back, d, "exactly as it was");
}

/// Fails `id` with the server down until it waits the longest delay, as a
/// message queued offline does after a few minutes (#1307). Returns when
/// it is next due.
async fn back_off_offline(s: &Setup, id: OutboxId) -> i64 {
    s.smtp.set_down(true);
    let mut now = NOW;
    for _ in 0..5 {
        now = send_due_at(s, now).await.next_attempt_at.expect("queued");
    }
    let m = state(s, id);
    assert!(matches!(m.last_error.as_deref(), Some("network" | "tls")));
    assert_eq!(m.attempts, 5);
    now
}

#[tokio::test]
async fn when_the_network_comes_back_a_message_queued_offline_goes_at_once() {
    // #1307: it used to wait out its back-off, up to 15 minutes.
    let s = setup(&[]).await;
    let id = enqueue(&s.store, &draft(&s, "Offline"), 0, NOW).expect("queued");
    let due = back_off_offline(&s, id).await;
    // After five failed tries it waits the longest: 15 minutes.
    let last_try = due - retry_delay(5);
    assert_eq!(retry_delay(5), 900);

    s.smtp.set_down(false);
    let back = last_try + 10;
    // Not due by itself yet.
    assert_eq!(send_due_at(&s, back).await.sent, 0);
    assert_eq!(network_back(&s.store, back).expect("reset"), 1);
    let m = state(&s, id);
    assert_eq!((m.attempts, m.next_attempt_at), (0, back));
    let report = send_due_at(&s, back).await;
    assert_eq!((report.sent, report.remaining), (1, 0));
    assert_eq!(s.smtp.sent().await.len(), 1);
}

#[tokio::test]
async fn after_the_network_comes_back_a_failed_try_waits_30_seconds_again() {
    // The first try right after the network returns can still fail (DNS not
    // ready yet): its back-off starts again rather than waiting 15 minutes.
    let s = setup(&[]).await;
    let id = enqueue(&s.store, &draft(&s, "Flaky"), 0, NOW).expect("queued");
    let due = back_off_offline(&s, id).await;
    let back = due - 100;
    network_back(&s.store, back).expect("reset");
    let report = send_due_at(&s, back).await;
    assert_eq!(report.next_attempt_at, Some(back + 30));
}

#[tokio::test]
async fn the_network_coming_back_leaves_other_waits_alone() {
    let s = setup(&[]).await;
    // Scheduled for later: still waits for its time.
    let later = enqueue(&s.store, &draft(&s, "Later"), NOW + 600, NOW).expect("queued");
    // Never tried: due already, nothing to change.
    let fresh = enqueue(&s.store, &draft(&s, "Fresh"), 0, NOW).expect("queued");
    // Refused by the server for now (4xx): the connection wasn't the problem.
    let refused = enqueue(&s.store, &draft(&s, "Refused"), 0, NOW).expect("queued");
    s.store
        .outbox_retry_at(refused, 3, NOW + 120, "refused_temporary")
        .expect("deferred");
    // Waiting for the user to sign in again (#766).
    let signed_out = enqueue(&s.store, &draft(&s, "Sign in"), 0, NOW).expect("queued");
    s.store
        .outbox_retry_at(signed_out, 0, NOW + 900, "sign_in_again")
        .expect("deferred");
    // The server doesn't offer STARTTLS: its setup, not the connection.
    let starttls = enqueue(&s.store, &draft(&s, "No STARTTLS"), 0, NOW).expect("queued");
    s.store
        .outbox_retry_at(starttls, 2, NOW + 60, "starttls")
        .expect("deferred");
    // Failed for good: only a retry by hand queues it again.
    let failed = enqueue(&s.store, &draft(&s, "Failed"), 0, NOW).expect("queued");
    s.store.outbox_failed(failed, 2, "network").expect("failed");

    assert_eq!(network_back(&s.store, NOW + 10).expect("reset"), 0);
    assert_eq!(state(&s, later).not_before, NOW + 600);
    assert_eq!(state(&s, fresh).next_attempt_at, NOW);
    assert_eq!(state(&s, refused).next_attempt_at, NOW + 120);
    assert_eq!(state(&s, signed_out).next_attempt_at, NOW + 900);
    assert_eq!(state(&s, starttls).next_attempt_at, NOW + 60);
    assert_eq!(state(&s, failed).state, OutboxState::Failed);
}

#[tokio::test]
async fn send_now_sends_a_message_waiting_for_its_next_try() {
    // #1307: the Outbox row's Send now.
    let s = setup(&[]).await;
    let id = enqueue(&s.store, &draft(&s, "Now"), 0, NOW).expect("queued");
    let due = back_off_offline(&s, id).await;
    s.smtp.set_down(false);
    let tap = due - 200;
    assert!(can_send_now(&state(&s, id), tap));
    send_now(&s.store, id, tap).expect("sent now");
    let m = state(&s, id);
    assert_eq!(
        (m.state, m.attempts, m.next_attempt_at),
        (OutboxState::Queued, 0, tap)
    );
    assert_eq!(send_due_at(&s, tap).await.sent, 1);
    // Sent: there's nothing left to send now.
    assert!(matches!(
        send_now(&s.store, id, tap + 1),
        Err(OutboxError::NotFound)
    ));
}

#[tokio::test]
async fn send_now_keeps_a_scheduled_message_for_its_time() {
    let s = setup(&[]).await;
    let id = enqueue(&s.store, &draft(&s, "Later"), NOW + 600, NOW).expect("queued");
    // Only its time holds it back: tried once, its next try still ahead.
    s.store
        .outbox_retry_at(id, 1, NOW + 600, "network")
        .expect("deferred");
    assert!(matches!(
        send_now(&s.store, id, NOW + 10),
        Err(OutboxError::NotFound)
    ));
    assert_eq!(send_due_at(&s, NOW + 10).await.sent, 0);
    assert_eq!(state(&s, id).not_before, NOW + 600);
}

#[tokio::test]
async fn send_now_is_offered_only_for_a_message_waiting_for_its_next_try() {
    let s = setup(&[]).await;
    let waiting = enqueue(&s.store, &draft(&s, "Waiting"), 0, NOW).expect("queued");
    s.store
        .outbox_retry_at(waiting, 2, NOW + 60, "network")
        .expect("deferred");
    assert!(can_send_now(&state(&s, waiting), NOW + 1));
    // Never tried yet: it goes anyway.
    let fresh = enqueue(&s.store, &draft(&s, "Fresh"), 0, NOW).expect("queued");
    assert!(!can_send_now(&state(&s, fresh), NOW + 1));
    // Scheduled and still ahead of its time; once the time has passed and a
    // try failed, it can be sent now like any other.
    let later = enqueue(&s.store, &draft(&s, "Later"), NOW + 600, NOW).expect("queued");
    s.store
        .outbox_retry_at(later, 1, NOW + 900, "network")
        .expect("deferred");
    assert!(!can_send_now(&state(&s, later), NOW + 1));
    assert!(can_send_now(&state(&s, later), NOW + 601));
    // Waiting for the user to sign in again (#766).
    let signed_out = enqueue(&s.store, &draft(&s, "Sign in"), 0, NOW).expect("queued");
    s.store
        .outbox_retry_at(signed_out, 1, NOW + 900, "sign_in_again")
        .expect("deferred");
    assert!(!can_send_now(&state(&s, signed_out), NOW + 1));
    // Failed: Retry, not Send now.
    s.store
        .outbox_failed(waiting, 3, "refused")
        .expect("failed");
    assert!(!can_send_now(&state(&s, waiting), NOW + 1));
}

#[tokio::test]
async fn send_now_never_touches_a_message_being_sent() {
    // #1307 review: the list can still show Send now after a sender claimed
    // the message. Queuing it again would hide it from start-up recovery,
    // and a crash mid-send could then send it twice.
    let s = setup(&[]).await;
    let id = enqueue(&s.store, &draft(&s, "Claimed"), 0, NOW).expect("queued");
    s.store
        .outbox_retry_at(id, 2, NOW + 60, "network")
        .expect("deferred");
    assert!(s.store.claim_outbox(id).expect("claim"));
    assert!(matches!(
        send_now(&s.store, id, NOW + 1),
        Err(OutboxError::NotFound)
    ));
    let m = state(&s, id);
    assert_eq!((m.state, m.attempts), (OutboxState::Sending, 2));
    // Retry (for failed rows) leaves a queued one as it is (#1360: it's
    // already waiting, so that's no error).
    let queued = enqueue(&s.store, &draft(&s, "Queued"), 0, NOW).expect("queued");
    s.store
        .outbox_retry_at(queued, 2, NOW + 60, "network")
        .expect("deferred");
    retry(&s.store, queued, NOW + 1).expect("already waiting");
    let m = state(&s, queued);
    assert_eq!(
        (m.state, m.attempts, m.next_attempt_at),
        (OutboxState::Queued, 2, NOW + 60)
    );
}

#[tokio::test]
async fn retry_never_touches_a_message_being_sent() {
    // #1360: a double tap on Retry, or a tap as the sender claims the
    // message, put a live send back in the queue, and a crash or the next
    // pass could then send it twice.
    let s = setup(&[]).await;
    let id = enqueue(&s.store, &draft(&s, "Claimed"), 0, NOW).expect("queued");
    s.store
        .outbox_retry_at(id, 2, NOW + 60, "network")
        .expect("deferred");
    assert!(s.store.claim_outbox(id).expect("claim"));
    retry(&s.store, id, NOW + 1).expect("on its way, not an error");
    let m = state(&s, id);
    assert_eq!(
        (m.state, m.attempts, m.next_attempt_at),
        (OutboxState::Sending, 2, NOW + 60)
    );
    // Start-up recovery still queues it again (its Message-ID isn't in Sent).
    assert!(s.store.requeue_interrupted(id, NOW + 2).expect("requeue"));
    let m = state(&s, id);
    assert_eq!(
        (m.state, m.attempts, m.next_attempt_at),
        (OutboxState::Queued, 0, NOW + 2)
    );
}

#[tokio::test]
async fn retrying_a_failed_copy_of_a_message_being_sent_keeps_it_sending() {
    // #1360 tricky input: `retry_sent_copy` matches on `sent_copy` alone, so
    // it may run for a row in `sending`; it resets only the copy fields.
    let s = setup(&[]).await;
    let id = enqueue(&s.store, &draft(&s, "Copy"), 0, NOW).expect("queued");
    assert!(s.store.claim_outbox(id).expect("claim"));
    s.store
        .set_sent_copy(id, SentCopy::Failed)
        .expect("copy failed");
    retry(&s.store, id, NOW + 1).expect("copy retried");
    let m = state(&s, id);
    assert_eq!(m.state, OutboxState::Sending);
    assert_eq!(m.sent_copy, SentCopy::Pending);
}

#[tokio::test]
async fn retry_on_a_sent_message_with_nothing_to_retry_leaves_it_sent() {
    // #1360 review: a second tap while the send finishes isn't an error.
    let s = setup(&[]).await;
    let id = enqueue(&s.store, &draft(&s, "Sent"), 0, NOW).expect("queued");
    assert!(s.store.claim_outbox(id).expect("claim"));
    s.store.outbox_sent(id, &[], NOW).expect("sent");
    retry(&s.store, id, NOW + 1).expect("already gone");
    assert_eq!(state(&s, id).state, OutboxState::Sent);
}

#[tokio::test]
async fn send_now_refuses_what_the_outbox_does_not_offer_it_for() {
    let s = setup(&[]).await;
    // Waiting for the user to sign in again (#766).
    let signed_out = enqueue(&s.store, &draft(&s, "Sign in"), 0, NOW).expect("queued");
    s.store
        .outbox_retry_at(signed_out, 1, NOW + 900, "sign_in_again")
        .expect("deferred");
    // Already due: it goes anyway.
    let due = enqueue(&s.store, &draft(&s, "Due"), 0, NOW).expect("queued");
    s.store
        .outbox_retry_at(due, 3, NOW, "network")
        .expect("deferred");
    // Never tried.
    let fresh = enqueue(&s.store, &draft(&s, "Fresh"), 0, NOW).expect("queued");
    for id in [signed_out, due, fresh] {
        assert!(!can_send_now(&state(&s, id), NOW + 1));
        assert!(matches!(
            send_now(&s.store, id, NOW + 1),
            Err(OutboxError::NotFound)
        ));
    }
    assert_eq!(state(&s, signed_out).next_attempt_at, NOW + 900);
    assert_eq!(state(&s, due).attempts, 3);
}

#[tokio::test]
async fn the_network_coming_back_restarts_the_back_off_of_a_message_already_due() {
    // #1307 review: due, but with five failed tries behind it. If the first
    // try after reconnecting fails, it waits 30 s, not 15 minutes.
    let s = setup(&[]).await;
    let id = enqueue(&s.store, &draft(&s, "Due"), 0, NOW).expect("queued");
    let due = back_off_offline(&s, id).await;
    let back = due + 5;
    assert_eq!(network_back(&s.store, back).expect("reset"), 1);
    let m = state(&s, id);
    assert_eq!((m.attempts, m.next_attempt_at), (0, due));
    // Nothing more to reset until another try fails.
    assert_eq!(network_back(&s.store, back).expect("reset"), 0);
    let report = send_due_at(&s, back).await;
    assert_eq!(report.next_attempt_at, Some(back + 30));
}

/// #1364: a message held after Delete, every send path tried on it.
#[tokio::test]
async fn a_deleted_message_is_never_sent_by_any_path_while_held() {
    let s = setup(&[]).await;
    let id = enqueue(&s.store, &draft(&s, "Deleted"), 0, NOW).expect("queued");
    // It failed offline once, so network_back and Send now would pick it up.
    let due = back_off_offline(&s, id).await;
    s.smtp.set_down(false);
    let drafts = s.store.list_drafts(s.account).expect("drafts").len();
    delete(&s.store, id, due).expect("deleted");

    assert_eq!(network_back(&s.store, due).expect("network back"), 0);
    assert!(matches!(
        send_now(&s.store, id, due),
        Err(OutboxError::NotFound)
    ));
    assert!(matches!(
        retry(&s.store, id, due),
        Err(OutboxError::NotFound)
    ));
    assert_eq!(
        send_one(&s.store, &s.secrets, id, &options(&s), due)
            .await
            .expect("send"),
        None
    );
    let report = send_due_at(&s, due).await;
    assert_eq!((report.sent, report.remaining), (0, 0));
    assert_eq!(report.next_attempt_at, None);
    assert!(s.smtp.sent().await.is_empty(), "no SMTP submission");
    // Edit and Undo send make no draft from it.
    assert!(matches!(
        edit(&s.store, id, due),
        Err(OutboxError::NotFound)
    ));
    assert!(matches!(
        undo_send(&s.store, id, due),
        Ok(None) | Err(OutboxError::NotFound)
    ));
    assert_eq!(
        s.store.list_drafts(s.account).expect("drafts").len(),
        drafts
    );
}

#[tokio::test]
async fn undo_delete_puts_it_back_as_it_was_and_it_goes_once() {
    let s = setup(&[]).await;
    let id = enqueue(&s.store, &draft(&s, "Kept"), 0, NOW).expect("queued");
    let due = back_off_offline(&s, id).await;
    s.smtp.set_down(false);
    let before = state(&s, id);
    delete(&s.store, id, due).expect("deleted");
    assert!(undo_delete(&s.store, id, due + DELETE_HOLD_SECS).expect("undo"));
    assert_eq!(state(&s, id), before, "same id, state, attempts and times");
    assert!(!undo_delete(&s.store, id, due).expect("undo"), "only once");

    let report = send_due_at(&s, due).await;
    assert_eq!((report.sent, report.remaining), (1, 0));
    assert_eq!(s.smtp.sent().await.len(), 1);
}

#[tokio::test]
async fn once_the_hold_ends_the_send_pass_purges_it_and_undo_is_too_late() {
    let s = setup(&[]).await;
    let id = enqueue(&s.store, &draft(&s, "Gone"), 0, NOW).expect("queued");
    delete(&s.store, id, NOW).expect("deleted");
    let later = NOW + DELETE_HOLD_SECS + 1;
    send_due_at(&s, later).await;
    // Purged: even a generous clock can't bring it back.
    assert!(!undo_delete(&s.store, id, NOW).expect("undo"));
    assert!(s.store.get_outbox(id).expect("read").is_none());
    assert!(s.smtp.sent().await.is_empty());
    // Within the hold, the send pass leaves it to Undo.
    let kept = enqueue(&s.store, &draft(&s, "Kept"), 0, NOW).expect("queued");
    delete(&s.store, kept, NOW).expect("deleted");
    send_due_at(&s, NOW + DELETE_HOLD_SECS).await;
    assert!(undo_delete(&s.store, kept, NOW + DELETE_HOLD_SECS).expect("undo"));
}

#[tokio::test]
async fn a_sent_message_whose_copy_failed_comes_back_sent_and_is_not_sent_again() {
    let s = setup(&[]).await;
    let id = enqueue(&s.store, &draft(&s, "Sent"), 0, NOW).expect("queued");
    send_due_at(&s, NOW).await;
    s.store
        .set_sent_copy(id, SentCopy::Failed)
        .expect("copy failed");
    let before = state(&s, id);
    assert_eq!(before.state, OutboxState::Sent);
    delete(&s.store, id, NOW + 1).expect("deleted");
    assert!(undo_delete(&s.store, id, NOW + 2).expect("undo"));
    assert_eq!(state(&s, id), before);
    send_due_at(&s, NOW + 3_600).await;
    assert_eq!(s.smtp.sent().await.len(), 1, "sent once, before the delete");
}

// ---- One send pass (#1943) ------------------------------------------------

/// #1943: the pass reads its clock at each write, not once: a pass with
/// many slow messages runs for minutes, and each is recorded sent when it
/// went.
#[tokio::test]
async fn the_send_pass_reads_its_clock_at_each_write() {
    let s = setup(&[]).await;
    let first = enqueue(&s.store, &draft(&s, "First"), 0, NOW).expect("queued");
    let second = enqueue(&s.store, &draft(&s, "Second"), 0, NOW).expect("queued");
    let readings = std::cell::RefCell::new(Vec::new());
    // Moves on a minute each time it is read.
    let clock = || {
        let mut r = readings.borrow_mut();
        let at = NOW + 60 * i64::try_from(r.len()).expect("small");
        r.push(at);
        at
    };
    let pass = send_pass(
        &s.store,
        &s.secrets,
        s.account,
        &options(&s),
        &clock,
        &PassHooks::NONE,
    )
    .await
    .expect("pass");
    assert_eq!((pass.sent, pass.failed), (2, 0));
    assert!(pass.undecided.is_none());
    let readings = readings.into_inner();
    let at_first = state(&s, first).sent_at.expect("sent");
    let at_second = state(&s, second).sent_at.expect("sent");
    assert!(at_first > NOW, "not the pass's start: {readings:?}");
    assert!(at_second > at_first, "each at its own record");
    assert!(readings.contains(&at_first) && readings.contains(&at_second));
}

/// #1943 (#1938 review): a store error deciding who sends the scheduled
/// messages never stops the account's due mail. `send_due` returns it once
/// they went.
#[tokio::test]
async fn a_failed_decide_is_returned_after_the_due_mail_went() {
    let dir = tempfile::tempdir().expect("dir");
    let store = Store::open(dir.path().join("m.db").to_str().expect("utf-8")).expect("store");
    let s = setup_with(&[], store).await;
    let due = enqueue(&s.store, &draft(&s, "Due"), 0, NOW).expect("queued");
    let scheduled = schedule(&s.store, &draft(&s, "Scheduled"), NOW + 60, NOW).expect("scheduled");
    // Deciding, which changes only who sends a queued message, fails; a
    // claim (queued to sending) doesn't.
    rusqlite::Connection::open(dir.path().join("m.db"))
        .expect("db")
        .execute_batch(
            "CREATE TRIGGER fail_decide BEFORE UPDATE ON outbox
             WHEN OLD.state = 'queued' AND NEW.state = 'queued'
               AND NEW.schedule_mode <> OLD.schedule_mode
             BEGIN SELECT RAISE(FAIL, 'test'); END;",
        )
        .expect("trigger");
    let result = send_due(&s.store, &s.secrets, s.account, &options(&s), NOW + 120).await;
    assert!(result.is_err(), "the decide error is returned");
    assert_eq!(state(&s, due).state, OutboxState::Sent, "due mail went");
    // Its time has come: the claim gives it to the device and it goes too.
    assert_eq!(state(&s, scheduled).state, OutboxState::Sent);
    assert_eq!(s.smtp.sent().await.len(), 2);
}

// ---- Scheduled send: decide_scheduled's edge cases (#1940)

/// A [`setup_full`] with a fake that offers `FUTURERELEASE` (up to a week).
async fn holding(faults: &[Fault]) -> Setup {
    setup_full(
        faults,
        &[Quirk::FutureRelease],
        Store::open_in_memory().expect("store"),
    )
    .await
}

async fn decide_at(s: &Setup, now: i64) {
    decide_scheduled(&s.store, &s.secrets, s.account, &options(s), now)
        .await
        .expect("decide");
}

fn mode_of(s: &Setup, id: OutboxId) -> (OutboxState, ScheduleMode, i64) {
    let m = state(s, id);
    (m.state, m.schedule_mode, m.not_before)
}

#[tokio::test]
async fn a_temporary_hold_failure_leaves_it_undecided_and_the_device_sends_it_at_its_time() {
    let s = holding(&[Fault::TempFailure]).await;
    let id = schedule(&s.store, &draft(&s, "Later"), NOW + 3_600, NOW).expect("scheduled");
    let report = send_due_at(&s, NOW).await;
    assert!(s.smtp.sent().await.is_empty());
    // The next pass, that asks again, comes within minutes, not at its
    // time, when the device would take it (#1940 review). `send_due` adds
    // the seconds the pass took, so a range (#1970 review).
    let next = report.next_attempt_at.expect("a next pass");
    assert!(
        (NOW + HOLD_RECHECK_SECS..=NOW + HOLD_RECHECK_SECS + 30).contains(&next),
        "{next}"
    );
    let m = state(&s, id);
    assert_eq!(
        (m.state, m.schedule_mode, m.next_attempt_at, m.attempts),
        (OutboxState::Queued, ScheduleMode::Pending, NOW + 3_600, 0),
        "a 4xx may pass: asked again next pass"
    );
    assert_eq!(m.last_error.as_deref(), Some("refused_temporary"));
    // At its time the device sends it, once, with no HOLDUNTIL.
    s.smtp.set_faults(Vec::new());
    assert_eq!(send_due_at(&s, NOW + 3_600).await.sent, 1);
    let sent = s.smtp.sent().await;
    assert_eq!(sent.len(), 1);
    assert!(sent[0].mail_params.is_empty());
    assert_eq!(state(&s, id).schedule_mode, ScheduleMode::Device);
}

#[tokio::test]
async fn a_second_temporary_hold_failure_gives_it_to_the_device() {
    let s = holding(&[Fault::TempFailure]).await;
    let id = schedule(&s.store, &draft(&s, "Later"), NOW + 3_600, NOW).expect("scheduled");
    decide_at(&s, NOW).await;
    assert_eq!(state(&s, id).schedule_mode, ScheduleMode::Pending);
    decide_at(&s, NOW + 60).await;
    let m = state(&s, id);
    assert_eq!(
        (m.state, m.schedule_mode, m.next_attempt_at),
        (OutboxState::Queued, ScheduleMode::Device, NOW + 3_600)
    );
    decide_at(&s, NOW + 120).await;
    assert!(s.smtp.sent().await.is_empty(), "not handed over again");
}

#[tokio::test]
async fn locked_secure_storage_leaves_it_undecided_but_no_password_gives_it_to_the_device() {
    let s = holding(&[]).await;
    let id = schedule(&s.store, &draft(&s, "Later"), NOW + 3_600, NOW).expect("scheduled");
    s.secrets
        .fail_with(Some(mailcrane_core::secrets::SecretError::Unavailable));
    decide_at(&s, NOW).await;
    assert_eq!(
        mode_of(&s, id),
        (OutboxState::Queued, ScheduleMode::Pending, NOW + 3_600)
    );
    s.secrets.fail_with(None);
    s.secrets
        .delete(&SecretKey::account_password(s.account.0))
        .expect("deleted");
    decide_at(&s, NOW).await;
    assert_eq!(
        mode_of(&s, id),
        (OutboxState::Queued, ScheduleMode::Device, NOW + 3_600)
    );
    assert_eq!(s.smtp.connections(), 0);
}

#[tokio::test]
async fn a_move_during_the_probe_is_held_at_its_new_time_never_the_old_one() {
    // Every connection waits a little before its greeting, so the probe is
    // still open when the message is moved.
    let s = holding(&[Fault::Delay(Duration::from_millis(500))]).await;
    let id = schedule(&s.store, &draft(&s, "Move me"), NOW + 3_600, NOW).expect("scheduled");
    let mover = async {
        while s.smtp.connections() == 0 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        reschedule(&s.store, id, NOW + 7_200).expect("moved");
    };
    let opts = options(&s);
    let (decided, ()) = tokio::join!(
        decide_scheduled(&s.store, &s.secrets, s.account, &opts, NOW),
        mover
    );
    decided.expect("decide");
    assert!(s.smtp.sent().await.is_empty(), "not held for the old time");
    assert_eq!(
        mode_of(&s, id),
        (OutboxState::Queued, ScheduleMode::Pending, NOW + 7_200)
    );
    decide_at(&s, NOW).await;
    let sent = s.smtp.sent().await;
    assert_eq!(sent.len(), 1);
    // 1_800_007_200 is 2027-01-15T10:00:00Z (RFC 4865 §3: RFC 3339, UTC).
    assert_eq!(sent[0].mail_params, ["HOLDUNTIL=2027-01-15T10:00:00Z"]);
    assert_eq!(state(&s, id).schedule_mode, ScheduleMode::Server);
}

/// A store in a file, and a way to break its contacts table.
fn file_store(dir: &tempfile::TempDir) -> Store {
    Store::open(dir.path().join("m.db")).expect("store")
}

fn break_contacts(dir: &tempfile::TempDir) {
    let db = rusqlite::Connection::open(dir.path().join("m.db")).expect("db");
    db.execute_batch("DROP TABLE correspondents")
        .expect("dropped");
}

#[tokio::test]
async fn a_held_message_stays_listed_when_its_recipients_cant_be_counted() {
    let dir = tempfile::tempdir().expect("dir");
    let s = setup_full(&[], &[Quirk::FutureRelease], file_store(&dir)).await;
    let id = schedule(&s.store, &draft(&s, "Held"), NOW + 3_600, NOW).expect("scheduled");
    break_contacts(&dir);
    decide_at(&s, NOW).await;
    let m = state(&s, id);
    assert_eq!(
        (m.state, m.schedule_mode),
        (OutboxState::Sent, ScheduleMode::Server)
    );
    assert!(
        s.store
            .list_outbox(s.account)
            .expect("list")
            .iter()
            .any(|m| m.id == id),
        "still listed as held by the server"
    );
}

#[tokio::test]
async fn a_sent_message_counts_as_sent_when_its_recipients_cant_be_counted() {
    let dir = tempfile::tempdir().expect("dir");
    let s = setup_with(&[], file_store(&dir)).await;
    let id = enqueue(&s.store, &draft(&s, "Now"), 0, NOW).expect("queued");
    break_contacts(&dir);
    let report = send_due(&s.store, &s.secrets, s.account, &options(&s), NOW)
        .await
        .expect("the pass goes on");
    assert_eq!(report.sent, 1);
    assert_eq!(state(&s, id).state, OutboxState::Sent);
}

#[tokio::test]
async fn an_interrupted_send_found_in_sent_counts_as_sent_when_its_recipients_cant_be_counted() {
    let dir = tempfile::tempdir().expect("dir");
    let s = setup_with(&[], file_store(&dir)).await;
    let id = enqueue(&s.store, &draft(&s, "Crash"), 0, NOW).expect("queued");
    s.store
        .set_outbox_state(id, OutboxState::Sending)
        .expect("state");
    let imap = imap_with_sent(Some(&state(&s, id).message_id_header)).await;
    break_contacts(&dir);
    assert_eq!(recover(&s, &imap).await, 1);
    assert_eq!(state(&s, id).state, OutboxState::Sent);
}

#[tokio::test]
async fn a_held_message_s_sent_copy_waits_for_its_time() {
    let s = holding(&[]).await;
    let id = schedule(&s.store, &draft(&s, "Held"), NOW + 3_600, NOW).expect("scheduled");
    decide_at(&s, NOW).await;
    assert_eq!(state(&s, id).schedule_mode, ScheduleMode::Server);
    let due = |at| {
        s.store
            .pending_sent_copies(s.account, at)
            .expect("read")
            .iter()
            .map(|m| m.id)
            .collect::<Vec<_>>()
    };
    assert!(
        due(NOW).is_empty(),
        "not in Sent before the server sends it"
    );
    assert!(due(NOW + 3_599).is_empty());
    assert_eq!(due(NOW + 3_600), [id]);
    // Still a copy to save, for whatever counts work left.
    assert_eq!(
        s.store.count_pending_sent_copies(s.account).expect("count"),
        1
    );
}

#[tokio::test]
async fn a_lost_reply_after_a_hold_hands_it_over_once_more() {
    // The server got the message but the 250 never arrived: the device
    // can't tell, so it is handed over again, accepting at most one extra
    // copy (#1940 spec, "an uncertain hold is sent again, at most once
    // more"; RFC 1047).
    let s = holding(&[Fault::DropAfterData]).await;
    let id = schedule(&s.store, &draft(&s, "Held"), NOW + 3_600, NOW).expect("scheduled");
    decide_at(&s, NOW).await;
    assert_eq!(s.smtp.sent().await.len(), 1, "the server has it");
    assert_eq!(
        mode_of(&s, id),
        (OutboxState::Queued, ScheduleMode::Pending, NOW + 3_600)
    );
    s.smtp.set_faults(Vec::new());
    decide_at(&s, NOW + 60).await;
    let sent = s.smtp.sent().await;
    assert_eq!(sent.len(), 2);
    let header = state(&s, id).message_id_header.to_ascii_lowercase();
    for m in &sent {
        assert_eq!(m.mail_params, ["HOLDUNTIL=2027-01-15T09:00:00Z"]);
        assert!(String::from_utf8_lossy(&m.data)
            .to_ascii_lowercase()
            .contains(&header));
    }
    assert_eq!(
        mode_of(&s, id),
        (OutboxState::Sent, ScheduleMode::Server, NOW + 3_600)
    );
    send_due_at(&s, NOW + 3_600).await;
    assert_eq!(s.smtp.sent().await.len(), 2, "never sent by the device too");
}

#[tokio::test]
async fn replies_lost_every_time_end_with_the_device_sending_it() {
    let s = holding(&[Fault::DropAfterData]).await;
    let id = schedule(&s.store, &draft(&s, "Held"), NOW + 3_600, NOW).expect("scheduled");
    decide_at(&s, NOW).await;
    decide_at(&s, NOW + 60).await;
    decide_at(&s, NOW + 120).await;
    assert_eq!(s.smtp.sent().await.len(), 2, "two hand-overs, never more");
    assert_eq!(state(&s, id).schedule_mode, ScheduleMode::Device);
    s.smtp.set_faults(Vec::new());
    assert_eq!(send_due_at(&s, NOW + 3_600).await.sent, 1);
    let sent = s.smtp.sent().await;
    assert_eq!(sent.len(), 3, "at most three copies in all");
    assert!(sent[2].mail_params.is_empty());
}

#[tokio::test]
async fn a_hold_cut_off_by_the_app_stopping_goes_to_the_device_without_a_sent_search() {
    let s = holding(&[]).await;
    let id = schedule(&s.store, &draft(&s, "Held"), NOW + 3_600, NOW).expect("scheduled");
    // The app stopped mid-hold: claimed for the hand-over, still undecided.
    assert!(s.store.claim_scheduled(id, NOW + 3_600).expect("claim"));
    let imap = imap_with_sent(None).await;
    assert_eq!(recover(&s, &imap).await, 0);
    assert!(
        !imap
            .received_commands()
            .await
            .iter()
            .any(|c| c.to_ascii_uppercase().contains("SEARCH")),
        "a held message is never in Sent before its time: not searched for"
    );
    let m = state(&s, id);
    assert_eq!(
        (m.state, m.schedule_mode, m.next_attempt_at),
        (OutboxState::Queued, ScheduleMode::Device, NOW + 3_600)
    );
    assert_eq!(send_due_at(&s, NOW).await.sent, 0);
    assert!(s.smtp.sent().await.is_empty(), "never held a second time");
    assert_eq!(send_due_at(&s, NOW + 3_600).await.sent, 1);
    let sent = s.smtp.sent().await;
    assert_eq!(sent.len(), 1);
    assert!(sent[0].mail_params.is_empty());
}

#[tokio::test]
async fn no_probe_when_every_undecided_message_is_already_due() {
    let s = holding(&[]).await;
    let id = schedule(&s.store, &draft(&s, "Late"), NOW + 60, NOW).expect("scheduled");
    decide_at(&s, NOW + 60).await;
    assert_eq!(s.smtp.connections(), 0, "the server isn't asked");
    assert_eq!(
        mode_of(&s, id),
        (OutboxState::Queued, ScheduleMode::Device, NOW + 60)
    );
}

#[tokio::test]
async fn signed_out_for_sending_the_server_is_never_asked() {
    let s = holding(&[]).await;
    let id = schedule(&s.store, &draft(&s, "Later"), NOW + 3_600, NOW).expect("scheduled");
    s.store
        .set_sign_in_needed(
            s.account,
            mailcrane_store::SignInScope::Sending,
            mailcrane_store::SignInMethod::Password,
            NOW,
        )
        .expect("signed out");
    decide_at(&s, NOW).await;
    assert_eq!(s.smtp.connections(), 0, "no login with a refused password");
    assert_eq!(
        mode_of(&s, id),
        (OutboxState::Queued, ScheduleMode::Pending, NOW + 3_600)
    );
}

#[tokio::test]
async fn a_rejected_login_on_a_hold_signs_out_and_stops_the_pass() {
    let s = holding(&[Fault::RejectLogin]).await;
    let first = schedule(&s.store, &draft(&s, "One"), NOW + 3_600, NOW).expect("scheduled");
    let second = schedule(&s.store, &draft(&s, "Two"), NOW + 3_600, NOW).expect("scheduled");
    decide_at(&s, NOW).await;
    // The probe, then one hand-over: no login for the second message.
    assert_eq!(s.smtp.connections(), 2);
    assert!(s
        .store
        .needs_sign_in_for(s.account, mailcrane_store::SignInScope::Sending)
        .expect("read"));
    for id in [first, second] {
        assert_eq!(
            mode_of(&s, id),
            (OutboxState::Queued, ScheduleMode::Pending, NOW + 3_600)
        );
    }
    decide_at(&s, NOW + 60).await;
    assert_eq!(s.smtp.connections(), 2, "signed out: not asked again");
}

/// What the `mark` guard saw of the message, when taken and when dropped.
struct Seen<'a> {
    store: &'a Store,
    id: OutboxId,
    log: &'a std::sync::Mutex<Vec<(OutboxState, ScheduleMode)>>,
}

impl Seen<'_> {
    fn note(&self) {
        let m = self
            .store
            .get_outbox(self.id)
            .expect("read")
            .expect("there");
        self.log
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push((m.state, m.schedule_mode));
    }
}

impl Drop for Seen<'_> {
    fn drop(&mut self) {
        self.note();
    }
}

#[tokio::test]
async fn a_hand_over_is_marked_from_before_its_claim_until_it_is_recorded() {
    let s = holding(&[]).await;
    let id = schedule(&s.store, &draft(&s, "Held"), NOW + 3_600, NOW).expect("scheduled");
    let log = std::sync::Mutex::new(Vec::new());
    decide_scheduled_marking(
        &s.store,
        &s.secrets,
        s.account,
        &options(&s),
        NOW,
        &|marked| {
            assert_eq!(marked, id);
            let seen = Seen {
                store: &s.store,
                id: marked,
                log: &log,
            };
            seen.note();
            seen
        },
    )
    .await
    .expect("decide");
    assert_eq!(
        log.into_inner()
            .unwrap_or_else(std::sync::PoisonError::into_inner),
        [
            (OutboxState::Queued, ScheduleMode::Pending),
            (OutboxState::Sent, ScheduleMode::Server)
        ],
        "recovery never sees it `sending` unmarked"
    );
}

/// #1940 review: an OAuth account whose refresh token is gone is signed out,
/// like a 535 on a hand-over: recorded, and its scheduled messages wait,
/// undecided, for the user to sign in again, never given to the device.
#[tokio::test]
async fn an_oauth_account_signed_out_keeps_its_scheduled_messages_undecided() {
    let s = holding(&[]).await;
    s.store
        .set_oauth_provider(s.account, Some("google"))
        .expect("provider");
    let id = schedule(&s.store, &draft(&s, "Later"), NOW + 3_600, NOW).expect("scheduled");
    decide_at(&s, NOW).await;
    assert_eq!(
        mode_of(&s, id),
        (OutboxState::Queued, ScheduleMode::Pending, NOW + 3_600)
    );
    assert!(s
        .store
        .needs_sign_in_for(s.account, mailcrane_store::SignInScope::Sending)
        .expect("read"));
    assert_eq!(s.smtp.connections(), 0, "never asked");
}

/// #1940 review: a due message still undecided when the device claims it
/// (the pass's decide step failed, or it fell due just after) is the
/// device's from the claim, so recovery would look for it in Sent rather
/// than take it for a hand-over.
#[tokio::test]
async fn a_due_undecided_message_is_the_device_s_once_claimed() {
    let s = holding(&[]).await;
    let id = schedule(&s.store, &draft(&s, "Due"), NOW + 60, NOW).expect("scheduled");
    assert_eq!(state(&s, id).schedule_mode, ScheduleMode::Pending);
    let prepared = prepare(&s.store, &s.secrets, id, &options(&s), NOW + 60);
    assert!(matches!(prepared, Ok(Some(_))));
    let m = state(&s, id);
    assert_eq!(
        (m.state, m.schedule_mode),
        (OutboxState::Sending, ScheduleMode::Device)
    );
}

/// #1970 self-review: a message moved to a later time after the due pass
/// read it isn't claimed or sent early, though `prepare` reads it again.
#[tokio::test]
async fn a_message_not_yet_due_is_not_claimed() {
    let s = holding(&[]).await;
    let id = schedule(&s.store, &draft(&s, "Later"), NOW + 3_600, NOW).expect("scheduled");
    let prepared = prepare(&s.store, &s.secrets, id, &options(&s), NOW + 60);
    assert!(matches!(prepared, Ok(None)));
    let m = state(&s, id);
    assert_eq!(
        (m.state, m.schedule_mode),
        (OutboxState::Queued, ScheduleMode::Pending)
    );
}

/// #1940 review: a hand-over cut off by the app stopping goes to the
/// device without any server, so it isn't stuck when IMAP can't be reached.
#[tokio::test]
async fn a_cut_off_hold_goes_to_the_device_without_imap() {
    let s = holding(&[]).await;
    let id = schedule(&s.store, &draft(&s, "Held"), NOW + 3_600, NOW).expect("scheduled");
    let busy = schedule(&s.store, &draft(&s, "Busy"), NOW + 3_600, NOW).expect("scheduled");
    assert!(s.store.claim_scheduled(id, NOW + 3_600).expect("claim"));
    assert!(s.store.claim_scheduled(busy, NOW + 3_600).expect("claim"));
    let moved =
        recover_interrupted_holds(&s.store, s.account, NOW + 100, &|m| m == busy).expect("recover");
    assert_eq!(moved, 1);
    let m = state(&s, id);
    assert_eq!(
        (m.state, m.schedule_mode, m.next_attempt_at),
        (OutboxState::Queued, ScheduleMode::Device, NOW + 3_600)
    );
    assert_eq!(
        mode_of(&s, busy),
        (OutboxState::Sending, ScheduleMode::Pending, NOW + 3_600),
        "one being handed over is left alone"
    );
}

/// #1970 review: a device send the previous version cut off. It claimed a
/// due message still undecided (its probe had failed), so the row is left
/// `sending` and undecided, past its time. That is no hand-over (a hold is
/// only ever tried for a time still ahead): it is looked for in Sent, and
/// found there it isn't sent again.
#[tokio::test]
async fn an_undecided_send_cut_off_after_its_time_is_looked_for_in_sent() {
    let s = holding(&[]).await;
    let id = schedule(&s.store, &draft(&s, "Old build"), NOW + 60, NOW).expect("scheduled");
    assert_eq!(state(&s, id).schedule_mode, ScheduleMode::Pending);
    // As main's `prepare` left it: claimed by the due loop, still undecided.
    s.store
        .set_outbox_state(id, OutboxState::Sending)
        .expect("state");
    let message_id = state(&s, id).message_id_header;
    let imap = imap_with_sent(Some(&message_id)).await;
    assert_eq!(
        recover_interrupted_holds(&s.store, s.account, NOW + 100, &|_| false).expect("holds"),
        0,
        "not a hand-over"
    );
    assert_eq!(recover(&s, &imap).await, 1, "found in Sent");
    assert_eq!(state(&s, id).state, OutboxState::Sent);
    send_due_at(&s, NOW + 200).await;
    assert!(s.smtp.sent().await.is_empty(), "not sent again");
}

/// #1970 review: a message whose hand-over failed once doesn't keep the
/// sender waking every few minutes while the account is signed out for
/// sending: nothing can be asked until the user signs in again.
#[tokio::test]
async fn no_quick_recheck_while_signed_out_for_sending() {
    let s = holding(&[Fault::TempFailure]).await;
    schedule(&s.store, &draft(&s, "Later"), NOW + 3_600, NOW).expect("scheduled");
    decide_at(&s, NOW).await;
    s.store
        .set_sign_in_needed(
            s.account,
            mailcrane_store::SignInScope::Sending,
            mailcrane_store::SignInMethod::Password,
            NOW,
        )
        .expect("sign out");
    let pending = status(&s.store, s.account, NOW, &|_| false).expect("status");
    assert_eq!(pending.next_attempt_at, Some(NOW + 3_600));
}

/// #1978: makes the write that records a hold fail `times` times, from a
/// second connection. Each failure uses up one row of `fail_held`
/// (`RAISE(FAIL)` keeps the trigger's delete), so the test knows how many
/// tries failed.
fn fail_held_writes(dir: &tempfile::TempDir, times: usize) {
    let db = rusqlite::Connection::open(dir.path().join("m.db")).expect("db");
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS fail_held (n INTEGER);
         CREATE TRIGGER IF NOT EXISTS fail_held_write BEFORE UPDATE ON outbox
         WHEN NEW.schedule_mode = 'server' AND EXISTS (SELECT 1 FROM fail_held)
         BEGIN
           DELETE FROM fail_held WHERE rowid = (SELECT min(rowid) FROM fail_held);
           SELECT RAISE(FAIL, 'test');
         END;",
    )
    .expect("trigger");
    for _ in 0..times {
        db.execute("INSERT INTO fail_held (n) VALUES (1)", [])
            .expect("armed");
    }
}

fn failures_left(dir: &tempfile::TempDir) -> i64 {
    rusqlite::Connection::open(dir.path().join("m.db"))
        .expect("db")
        .query_row("SELECT count(*) FROM fail_held", [], |r| r.get(0))
        .expect("count")
}

/// Message `id`'s Sent copy is due at `at`, not a second before.
fn assert_copy_due_at(s: &Setup, id: OutboxId, at: i64) {
    let due = |when| {
        s.store
            .pending_sent_copies(s.account, when)
            .expect("copies")
            .iter()
            .any(|m| m.id == id)
    };
    assert!(!due(at - 1), "not before its time");
    assert!(due(at), "due at its time");
}

async fn holding_in_file(dir: &tempfile::TempDir) -> Setup {
    setup_full(
        &[Fault::RejectRecipient("carol@example.com".into())],
        &[Quirk::FutureRelease],
        file_store(dir),
    )
    .await
}

/// Whether a pass deciding who sends the scheduled messages succeeded.
async fn decide_ok(s: &Setup, now: i64) -> bool {
    decide_scheduled(&s.store, &s.secrets, s.account, &options(s), now)
        .await
        .is_ok()
}

/// A process restart as recovery sees it (#1978): what core kept unrecorded
/// is lost with the process.
fn restart(s: &Setup) {
    forget_unrecorded(&s.store);
}

/// #1978: the server accepted the hold and the first write recording it
/// failed: tried again, it lands, once, as the hand-over at `NOW`. Before
/// the fix the error left it `sending` and undecided, and the next recovery
/// gave it to the device, which sent it again at its time.
#[tokio::test]
async fn a_hold_whose_record_fails_once_is_recorded_on_the_next_try() {
    let dir = tempfile::tempdir().expect("dir");
    let s = holding_in_file(&dir).await;
    let id = schedule(&s.store, &draft(&s, "Held"), NOW + 3_600, NOW).expect("scheduled");
    fail_held_writes(&dir, 1);
    assert!(decide_ok(&s, NOW).await, "recorded");
    assert_eq!(failures_left(&dir), 0, "the first try failed");
    let m = state(&s, id);
    assert_eq!(
        (m.state, m.schedule_mode, m.sent_at),
        (OutboxState::Sent, ScheduleMode::Server, Some(NOW))
    );
    assert_copy_due_at(&s, id, NOW + 3_600);
    assert_eq!(m.rejected, ["carol@example.com"]);
    assert!(!is_unrecorded(s.store.cache_scope(), id), "nothing kept");
    assert_eq!(s.smtp.sent().await.len(), 1, "handed over once");
    // Nothing for recovery to give to the device.
    assert_eq!(
        recover_interrupted_holds(&s.store, s.account, NOW + 60, &|_| false).expect("recover"),
        0
    );
}

/// #1978: every try fails: the error is returned as before, the message
/// stays `sending` and undecided, and core keeps what the server holds
/// (#2001), so the next pass records it with `record_held`.
#[tokio::test]
async fn a_hold_whose_record_always_fails_is_kept_and_recorded_later() {
    let dir = tempfile::tempdir().expect("dir");
    let s = holding_in_file(&dir).await;
    let id = schedule(&s.store, &draft(&s, "Held"), NOW + 3_600, NOW).expect("scheduled");
    fail_held_writes(&dir, 3);
    let held = s.store.get_outbox(id).expect("read").expect("there");
    assert!(!decide_ok(&s, NOW).await, "the store error");
    assert_eq!(failures_left(&dir), 0, "three tries in all");
    let scope = s.store.cache_scope();
    assert_eq!(
        unrecorded_rejected(scope, id),
        Some(vec!["carol@example.com".to_owned()]),
        "kept with what the server refused"
    );
    let m = state(&s, id);
    assert_eq!(
        (m.state, m.schedule_mode),
        (OutboxState::Sending, ScheduleMode::Pending)
    );
    // Later, with the database working: recorded as the hand-over at `NOW`,
    // not the retry's time, and the refused recipient kept.
    record_unrecorded(&s.store);
    assert!(!is_unrecorded(scope, id), "forgotten once recorded");
    let m = state(&s, id);
    assert_eq!(
        (m.state, m.schedule_mode, m.sent_at),
        (OutboxState::Sent, ScheduleMode::Server, Some(NOW))
    );
    assert_copy_due_at(&s, id, NOW + 3_600);
    assert_eq!(m.rejected, ["carol@example.com"]);
    assert!(
        !record_held(&s.store, &held, &[], NOW + 60).expect("again"),
        "recorded once"
    );
    assert_eq!(state(&s, id).sent_at, Some(NOW));
    decide_at(&s, NOW + 60).await;
    assert_eq!(s.smtp.sent().await.len(), 1, "never handed over twice");
}

/// #1978: an unrecorded hold whose message moved on before the retry
/// (deleted, rescheduled, or already being sent by the device): the retry
/// writes nothing.
#[tokio::test]
async fn a_late_hold_record_never_touches_a_message_that_moved_on() {
    let dir = tempfile::tempdir().expect("dir");
    let s = holding_in_file(&dir).await;

    // Given to the device by a later process's recovery, and the device
    // has claimed it since.
    let sending = schedule(&s.store, &draft(&s, "Sending"), NOW + 3_600, NOW).expect("scheduled");
    fail_held_writes(&dir, 3);
    let held = s.store.get_outbox(sending).expect("read").expect("there");
    assert!(!decide_ok(&s, NOW).await);
    assert!(is_unrecorded(s.store.cache_scope(), sending));
    restart(&s);
    assert_eq!(
        recover_interrupted_holds(&s.store, s.account, NOW + 60, &|_| false).expect("recover"),
        1,
        "a new process can't tell it from a cut-off hand-over"
    );
    s.store
        .set_outbox_state(sending, OutboxState::Sending)
        .expect("claimed by the device");
    let before = state(&s, sending);
    assert!(!record_held(&s.store, &held, &[], NOW).expect("record"));
    assert_eq!(state(&s, sending), before, "nothing written");
    s.store
        .set_outbox_state(sending, OutboxState::Queued)
        .expect("back");

    // Given to the device, then rescheduled by hand.
    let moved = schedule(&s.store, &draft(&s, "Moved"), NOW + 3_600, NOW).expect("scheduled");
    fail_held_writes(&dir, 3);
    let held = s.store.get_outbox(moved).expect("read").expect("there");
    assert!(!decide_ok(&s, NOW).await);
    restart(&s);
    assert_eq!(
        recover_interrupted_holds(&s.store, s.account, NOW + 60, &|_| false).expect("recover"),
        1
    );
    reschedule(&s.store, moved, NOW + 7_200).expect("rescheduled");
    let before = state(&s, moved);
    assert!(!record_held(&s.store, &held, &[], NOW).expect("record"));
    assert_eq!(state(&s, moved), before, "nothing written");
    // Out of the next pass's way: rescheduled, it is undecided again.
    rusqlite::Connection::open(dir.path().join("m.db"))
        .expect("db")
        .execute("DELETE FROM outbox WHERE id = ?1", [moved.0])
        .expect("deleted");

    let gone = schedule(&s.store, &draft(&s, "Gone"), NOW + 3_600, NOW).expect("scheduled");
    fail_held_writes(&dir, 3);
    let held = s.store.get_outbox(gone).expect("read").expect("there");
    assert!(!decide_ok(&s, NOW).await);
    restart(&s);
    rusqlite::Connection::open(dir.path().join("m.db"))
        .expect("db")
        .execute("DELETE FROM outbox WHERE id = ?1", [gone.0])
        .expect("deleted");
    assert!(!record_held(&s.store, &held, &[], NOW).expect("record"));
    assert!(s.store.get_outbox(gone).expect("read").is_none());
}

/// #1999 review: a recovery that gave the message to the device during
/// the hand-over (one `mark` didn't keep out) is taken back by the record
/// while the device hasn't tried it: the server holds it, so the device
/// doesn't send it as well.
#[tokio::test]
async fn a_hold_record_takes_back_a_message_a_recovery_queued_meanwhile() {
    let dir = tempfile::tempdir().expect("dir");
    let s = holding_in_file(&dir).await;
    let id = schedule(&s.store, &draft(&s, "Held"), NOW + 3_600, NOW).expect("scheduled");
    fail_held_writes(&dir, 3);
    let held = s.store.get_outbox(id).expect("read").expect("there");
    assert!(!decide_ok(&s, NOW).await);
    restart(&s);
    assert_eq!(
        recover_interrupted_holds(&s.store, s.account, NOW + 60, &|_| false).expect("recover"),
        1
    );
    let m = state(&s, id);
    assert_eq!(
        (m.state, m.schedule_mode),
        (OutboxState::Queued, ScheduleMode::Device)
    );
    assert!(record_held(&s.store, &held, &[], NOW).expect("record"));
    let m = state(&s, id);
    assert_eq!(
        (m.state, m.schedule_mode, m.sent_at),
        (OutboxState::Sent, ScheduleMode::Server, Some(NOW))
    );
    assert_copy_due_at(&s, id, NOW + 3_600);
    // Its time comes: the device has nothing to send.
    let sent = s.smtp.sent().await.len();
    assert_eq!(send_due_at(&s, NOW + 3_600).await.sent, 0);
    assert_eq!(s.smtp.sent().await.len(), sent, "only the server's copy");
}

// ---- Scheduled send: asked again soon after a try that may pass (#1973)

const DAY: i64 = 86_400;

fn next_look(s: &Setup, now: i64) -> Option<i64> {
    status(&s.store, s.account, now, &|_| false)
        .expect("status")
        .next_attempt_at
}

fn recheck_of(s: &Setup, account: AccountId) -> (Option<i64>, i64) {
    s.store.schedule_recheck(account).expect("recheck")
}

#[tokio::test]
async fn recheck_soon_after_secure_storage_was_locked() {
    let s = holding(&[]).await;
    let id = schedule(&s.store, &draft(&s, "Later"), NOW + DAY, NOW).expect("scheduled");
    s.secrets
        .fail_with(Some(mailcrane_core::secrets::SecretError::Unavailable));
    decide_at(&s, NOW).await;
    assert_eq!(
        mode_of(&s, id),
        (OutboxState::Queued, ScheduleMode::Pending, NOW + DAY)
    );
    assert_eq!(next_look(&s, NOW), Some(NOW + 300));
}

#[tokio::test]
async fn recheck_soon_after_the_probe_failed() {
    // The connection drops at EHLO: the FUTURERELEASE probe fails.
    let s = holding(&[Fault::DropAfterCommands(1)]).await;
    let id = schedule(&s.store, &draft(&s, "Later"), NOW + DAY, NOW).expect("scheduled");
    decide_at(&s, NOW).await;
    assert_eq!(
        mode_of(&s, id),
        (OutboxState::Queued, ScheduleMode::Pending, NOW + DAY)
    );
    assert!(s.smtp.sent().await.is_empty());
    assert_eq!(next_look(&s, NOW), Some(NOW + 300));
}

/// A second hand-over failure gives that message to the device; the next
/// one, not tried in that pass, still gets the early look (#1973 review):
/// 5 minutes, as the probe before it worked and started the count again
/// (#2004 review).
#[tokio::test]
async fn recheck_soon_after_a_second_hand_over_failure() {
    let s = holding(&[Fault::TempFailure]).await;
    let first = schedule(&s.store, &draft(&s, "First"), NOW + DAY, NOW).expect("scheduled");
    let next = schedule(&s.store, &draft(&s, "Next"), NOW + 2 * DAY, NOW).expect("scheduled");
    decide_at(&s, NOW).await;
    decide_at(&s, NOW + 300).await;
    assert_eq!(mode_of(&s, first).1, ScheduleMode::Device);
    assert_eq!(
        mode_of(&s, next),
        (OutboxState::Queued, ScheduleMode::Pending, NOW + 2 * DAY)
    );
    assert_eq!(recheck_of(&s, s.account), (Some(NOW + 300 + 300), 1));
    assert_eq!(next_look(&s, NOW + 300), Some(NOW + 600));
}

#[tokio::test]
async fn recheck_soon_after_a_first_hand_over_failure() {
    let s = holding(&[Fault::TempFailure]).await;
    schedule(&s.store, &draft(&s, "Later"), NOW + DAY, NOW).expect("scheduled");
    decide_at(&s, NOW).await;
    assert_eq!(recheck_of(&s, s.account), (Some(NOW + 300), 1));
    assert_eq!(next_look(&s, NOW), Some(NOW + 300));
}

/// Each look `status` names fails again: the gaps, worked out by hand,
/// are 300 · 2^(n-1) seconds, at most an hour.
#[tokio::test]
async fn recheck_gaps_double_up_to_an_hour() {
    let s = holding(&[Fault::DropAfterCommands(1)]).await;
    schedule(&s.store, &draft(&s, "Later"), NOW + DAY, NOW).expect("scheduled");
    let mut at = NOW;
    for gap in [300, 600, 1_200, 2_400, 3_600, 3_600] {
        decide_at(&s, at).await;
        let next = next_look(&s, at).expect("a next look");
        assert_eq!(next - at, gap, "after the try at {at}");
        at = next;
    }
}

#[tokio::test]
async fn recheck_never_past_the_message_nor_a_loop_nor_past_an_hour() {
    let s = holding(&[Fault::DropAfterCommands(1)]).await;
    let id = schedule(&s.store, &draft(&s, "Soon"), NOW + 900, NOW).expect("scheduled");
    for _ in 0..3 {
        decide_at(&s, NOW).await;
    }
    assert_eq!(recheck_of(&s, s.account), (Some(NOW + 1_200), 3));
    assert_eq!(next_look(&s, NOW), Some(NOW + 900), "capped at its time");
    // Moved later: the cap follows the row as it is now.
    reschedule(&s.store, id, NOW + DAY).expect("moved");
    assert_eq!(next_look(&s, NOW), Some(NOW + 1_200));
    // Past the stored time with no pass since (one failed early, or is
    // still running): taken as a fourth failed try, so the back-off's next
    // gap (40 minutes), never a wake-up loop at `now` nor a flat 5-minute
    // one (#2004 self-review).
    assert_eq!(next_look(&s, NOW + 2_000), Some(NOW + 2_000 + 2_400));
    // The clock set back 10 hours: an hour at most, the longest gap, not
    // the stored time 10 hours and 20 minutes away.
    let back = NOW - 10 * 3_600;
    assert_eq!(next_look(&s, back), Some(back + 3_600));
    // Deleted: nothing undecided left, so no early look.
    delete(&s.store, id, NOW).expect("deleted");
    assert_eq!(next_look(&s, NOW), None);
}

/// A pass that decides every message clears the recheck: one held by the
/// server, one too far ahead for it (a week at most), given to the device.
#[tokio::test]
async fn recheck_cleared_once_a_pass_decides_them() {
    let s = holding(&[Fault::DropAfterCommands(1)]).await;
    let held = schedule(&s.store, &draft(&s, "Held"), NOW + DAY, NOW).expect("scheduled");
    let far = schedule(&s.store, &draft(&s, "Far"), NOW + 8 * DAY, NOW).expect("scheduled");
    decide_at(&s, NOW).await;
    decide_at(&s, NOW + 300).await;
    assert_eq!(recheck_of(&s, s.account), (Some(NOW + 300 + 600), 2));
    s.smtp.set_faults(Vec::new());
    decide_at(&s, NOW + 900).await;
    assert_eq!(state(&s, held).schedule_mode, ScheduleMode::Server);
    assert_eq!(state(&s, far).schedule_mode, ScheduleMode::Device);
    assert_eq!(recheck_of(&s, s.account), (None, 0));
    assert_eq!(
        next_look(&s, NOW + 900),
        Some(NOW + 8 * DAY),
        "its own time"
    );
}

#[tokio::test]
async fn recheck_only_for_the_failing_account() {
    let s = holding(&[]).await;
    // Nothing listens on port 1: its probe can't connect.
    let failing = account_at(&s, "dan@example.org", 1, Security::Tls, false);
    schedule(&s.store, &draft(&s, "Fine"), NOW + DAY, NOW).expect("scheduled");
    schedule(
        &s.store,
        &draft_from(&s, failing, "Failing"),
        NOW + DAY,
        NOW,
    )
    .expect("scheduled");
    decide_at(&s, NOW).await;
    decide_scheduled(&s.store, &s.secrets, failing, &options(&s), NOW)
        .await
        .expect("decide");
    assert_eq!(recheck_of(&s, s.account), (None, 0));
    assert_eq!(recheck_of(&s, failing), (Some(NOW + 300), 1));
    let failing_next = status(&s.store, failing, NOW, &|_| false).expect("status");
    assert_eq!(failing_next.next_attempt_at, Some(NOW + 300));
    assert_eq!(
        next_look(&s, NOW),
        None,
        "held by the server: nothing to do"
    );
}

/// A JMAP account's scheduled messages go to the device before any probe:
/// never noted, and a count left from before is cleared (#2004 review).
#[tokio::test]
async fn recheck_never_noted_for_a_jmap_account() {
    let s = holding(&[Fault::DropAfterCommands(1)]).await;
    let jmap = s
        .store
        .insert_jmap_account(
            &NewAccount {
                display_name: String::new(),
                email: "erin@example.org".into(),
                imap_host: String::new(),
                imap_port: 0,
                imap_security: Security::Tls,
                smtp_host: String::new(),
                smtp_port: 0,
                smtp_security: Security::Tls,
                username: "erin@example.org".into(),
            },
            "https://jmap.example.invalid/session",
        )
        .expect("jmap account");
    let id = schedule(&s.store, &draft_from(&s, jmap, "Later"), NOW + DAY, NOW).expect("scheduled");
    // A count left from before (#2004 review): the decision clears it.
    s.store.note_schedule_recheck(jmap, NOW).expect("note");
    decide_scheduled(&s.store, &s.secrets, jmap, &options(&s), NOW)
        .await
        .expect("decide");
    assert_eq!(state(&s, id).schedule_mode, ScheduleMode::Device);
    assert_eq!(recheck_of(&s, jmap), (None, 0));
}

/// #2004 review: passes overlap. One whose list was read while another
/// pass handed a message over finds nothing undecided, and must not end the
/// look the other pass notes when that hand-over fails for now: the message
/// would otherwise wait until its own time.
#[tokio::test]
async fn recheck_kept_while_another_pass_hands_one_over() {
    let s = holding(&[]).await;
    let id = schedule(&s.store, &draft(&s, "Later"), NOW + DAY, NOW).expect("scheduled");
    // The other pass: claimed, failed for now, queued again with its error.
    assert!(s.store.claim_scheduled(id, NOW + DAY).expect("claim"));
    s.store.note_schedule_recheck(s.account, NOW).expect("note");
    // This pass reads nothing undecided while it is being handed over.
    decide_at(&s, NOW).await;
    assert!(s
        .store
        .requeue_hold(id, NOW + DAY, "network")
        .expect("requeue"));
    assert!(state(&s, id).last_error.is_some());
    assert_eq!(recheck_of(&s, s.account), (Some(NOW + 300), 1));
    assert_eq!(next_look(&s, NOW), Some(NOW + 300));
    assert!(s.smtp.sent().await.is_empty());
}

/// #2004 review: a night of failed probes, then one the server answers and
/// a hand-over that fails for now: that first failure waits 5 minutes
/// (#1940), not the hour the earlier failures had reached.
#[tokio::test]
async fn recheck_after_failed_probes_waits_five_minutes_for_a_hand_over() {
    let s = holding(&[Fault::DropAfterCommands(1)]).await;
    schedule(&s.store, &draft(&s, "Later"), NOW + DAY, NOW).expect("scheduled");
    let mut at = NOW;
    for _ in 0..5 {
        decide_at(&s, at).await;
        at = next_look(&s, at).expect("a next look");
    }
    assert_eq!(recheck_of(&s, s.account).1, 5);
    s.smtp.set_faults(vec![Fault::TempFailure]);
    decide_at(&s, at).await;
    assert_eq!(recheck_of(&s, s.account), (Some(at + 300), 1));
    assert_eq!(next_look(&s, at), Some(at + 300));
}

/// A server that refuses outright (a `554` greeting, RFC 5321 §3.1).
fn refusing_server() -> u16 {
    use std::io::Write;
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = listener.local_addr().expect("addr").port();
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let _ = stream.write_all(b"554 No SMTP service here\r\n");
        }
    });
    port
}

/// #2004 review: a probe the server refuses outright notes no early look
/// (it would wake the app hourly for nothing), and ends one an earlier
/// failure left, which would otherwise stay past and wake the app every
/// few minutes (#2004 self-review); the message stays undecided and the
/// device sends it at its time.
#[tokio::test]
async fn recheck_not_noted_when_the_probe_is_refused_outright() {
    let s = holding(&[]).await;
    let refusing = account_at(
        &s,
        "dan@example.org",
        refusing_server(),
        Security::Starttls,
        false,
    );
    let id =
        schedule(&s.store, &draft_from(&s, refusing, "Later"), NOW + DAY, NOW).expect("scheduled");
    // An earlier probe failed for now.
    s.store.note_schedule_recheck(refusing, NOW).expect("note");
    decide_scheduled(&s.store, &s.secrets, refusing, &options(&s), NOW + 300)
        .await
        .expect("decide");
    assert_eq!(
        mode_of(&s, id),
        (OutboxState::Queued, ScheduleMode::Pending, NOW + DAY)
    );
    assert_eq!(recheck_of(&s, refusing), (None, 0));
}

/// #2004 review: no password stored gives the messages to the device; a
/// count left from earlier failures is cleared with them.
#[tokio::test]
async fn recheck_cleared_when_they_go_to_the_device_for_a_missing_password() {
    let s = holding(&[]).await;
    s.secrets
        .delete(&SecretKey::account_password(s.account.0))
        .expect("delete");
    let id = schedule(&s.store, &draft(&s, "Later"), NOW + DAY, NOW).expect("scheduled");
    s.store.note_schedule_recheck(s.account, NOW).expect("note");
    decide_at(&s, NOW).await;
    assert_eq!(state(&s, id).schedule_mode, ScheduleMode::Device);
    assert_eq!(recheck_of(&s, s.account), (None, 0));
}

/// #2004 review: signed out (an OAuth refresh token gone, or a 535 on the
/// hand-over), the count starts again: the first failure after the user
/// signs in waits 5 minutes. The messages stay undecided.
#[tokio::test]
async fn recheck_count_starts_again_when_signed_out() {
    let s = holding(&[]).await;
    s.store
        .set_oauth_provider(s.account, Some("google"))
        .expect("provider");
    schedule(&s.store, &draft(&s, "Later"), NOW + DAY, NOW).expect("scheduled");
    for _ in 0..3 {
        s.store.note_schedule_recheck(s.account, NOW).expect("note");
    }
    decide_at(&s, NOW).await;
    assert_eq!(recheck_of(&s, s.account).1, 0);

    let s = holding(&[Fault::RejectLogin]).await;
    let id = schedule(&s.store, &draft(&s, "Later"), NOW + DAY, NOW).expect("scheduled");
    for _ in 0..3 {
        s.store.note_schedule_recheck(s.account, NOW).expect("note");
    }
    decide_at(&s, NOW).await;
    assert_eq!(state(&s, id).schedule_mode, ScheduleMode::Pending);
    assert_eq!(recheck_of(&s, s.account).1, 0);
}

/// #2004 self-review: the last undecided message fails its hand-over a
/// second time and goes to the device: nothing is left to ask about, so the
/// look ends and no count is left over to lengthen the next one.
#[tokio::test]
async fn recheck_ends_when_the_last_one_goes_to_the_device() {
    let s = holding(&[Fault::TempFailure]).await;
    let id = schedule(&s.store, &draft(&s, "Later"), NOW + DAY, NOW).expect("scheduled");
    decide_at(&s, NOW).await;
    assert_eq!(recheck_of(&s, s.account), (Some(NOW + 300), 1));
    decide_at(&s, NOW + 300).await;
    assert_eq!(state(&s, id).schedule_mode, ScheduleMode::Device);
    assert_eq!(recheck_of(&s, s.account), (None, 0));
}

// ---- A held message's Sent copy wakes the app at its time (#1974)

#[tokio::test]
async fn copy_at_names_a_held_message_s_time() {
    let s = holding(&[]).await;
    let id = schedule(&s.store, &draft(&s, "Held"), NOW + 3_600, NOW).expect("scheduled");
    decide_at(&s, NOW).await;
    assert_eq!(state(&s, id).schedule_mode, ScheduleMode::Server);
    let pending = status(&s.store, s.account, NOW, &|_| false).expect("status");
    assert_eq!(
        (pending.remaining, pending.held, pending.next_copy_at),
        (0, 0, Some(NOW + 3_600))
    );
    // Due at its time, not later: the pass then saves it.
    let at_time = status(&s.store, s.account, NOW + 3_600, &|_| false).expect("status");
    assert_eq!(at_time.next_copy_at, None);
}

#[tokio::test]
async fn copy_at_skips_saved_and_failed_copies_and_other_accounts() {
    let s = holding(&[]).await;
    let id = schedule(&s.store, &draft(&s, "Held"), NOW + 3_600, NOW).expect("scheduled");
    decide_at(&s, NOW).await;
    let other = account_at(&s, "dan@example.org", 1, Security::Tls, false);
    let copy_at = |account| {
        status(&s.store, account, NOW, &|_| false)
            .expect("status")
            .next_copy_at
    };
    assert_eq!(copy_at(other), None, "another account's copy");
    for copy in [SentCopy::Saved, SentCopy::Failed] {
        s.store.set_sent_copy(id, copy).expect("copy");
        assert_eq!(copy_at(s.account), None, "{copy:?}");
    }
}

/// A copy deferred after a failure for now isn't woken for either: its
/// retry time counts too (the same root cause, #1974 spec).
#[tokio::test]
async fn copy_at_names_a_deferred_copy_s_retry() {
    let s = setup(&[]).await;
    let id = enqueue(&s.store, &draft(&s, "Sent"), 0, NOW).expect("queued");
    send_due_at(&s, NOW).await;
    assert_eq!(state(&s, id).state, OutboxState::Sent);
    let copy_at = || {
        status(&s.store, s.account, NOW, &|_| false)
            .expect("status")
            .next_copy_at
    };
    assert_eq!(copy_at(), None, "due now: the pass saves it");
    s.store.defer_sent_copy(id, 1, NOW + 120).expect("deferred");
    assert_eq!(copy_at(), Some(NOW + 120));
}

/// Deleting a held message before its time leaves no copy to wake for;
/// Undo brings the wake back with it.
#[tokio::test]
async fn copy_at_gone_once_a_held_message_is_deleted() {
    let s = holding(&[]).await;
    let id = schedule(&s.store, &draft(&s, "Held"), NOW + 3_600, NOW).expect("scheduled");
    decide_at(&s, NOW).await;
    let copy_at = |now| {
        status(&s.store, s.account, now, &|_| false)
            .expect("status")
            .next_copy_at
    };
    delete(&s.store, id, NOW + 10).expect("deleted");
    assert_eq!(copy_at(NOW + 10), None);
    assert!(undo_delete(&s.store, id, NOW + 20).expect("undo"));
    assert_eq!(copy_at(NOW + 20), Some(NOW + 3_600));
}

/// #1996: makes the write that records a device send the server accepted
/// fail `times` times, from a second connection. Each failure uses up one
/// row of `fail_sent`, so the test knows how many tries failed.
fn fail_sent_writes(dir: &tempfile::TempDir, times: usize) {
    let db = rusqlite::Connection::open(dir.path().join("m.db")).expect("db");
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS fail_sent (n INTEGER);
         CREATE TRIGGER IF NOT EXISTS fail_sent_write BEFORE UPDATE ON outbox
         WHEN NEW.state = 'sent' AND OLD.state != 'sent' AND EXISTS (SELECT 1 FROM fail_sent)
         BEGIN
           DELETE FROM fail_sent WHERE rowid = (SELECT min(rowid) FROM fail_sent);
           SELECT RAISE(FAIL, 'test');
         END;",
    )
    .expect("trigger");
    for _ in 0..times {
        db.execute("INSERT INTO fail_sent (n) VALUES (1)", [])
            .expect("armed");
    }
}

fn sent_failures_left(dir: &tempfile::TempDir) -> i64 {
    rusqlite::Connection::open(dir.path().join("m.db"))
        .expect("db")
        .query_row("SELECT count(*) FROM fail_sent", [], |r| r.get(0))
        .expect("count")
}

/// A file-backed setup whose server refuses carol, the Bcc recipient.
async fn refusing_carol_in_file(dir: &tempfile::TempDir) -> Setup {
    setup_with(
        &[Fault::RejectRecipient("carol@example.com".into())],
        file_store(dir),
    )
    .await
}

/// #1996: the server accepted the message and the first write recording
/// it failed: tried again, it lands, once, with the refused recipient
/// kept. Before the fix the error left it `sending`, and the next recovery
/// queued it again (not found in a Sent folder the server doesn't file
/// in), so it went out twice.
#[tokio::test]
async fn a_send_whose_record_fails_once_is_recorded_on_the_next_try() {
    let dir = tempfile::tempdir().expect("dir");
    let s = refusing_carol_in_file(&dir).await;
    let id = enqueue(&s.store, &draft(&s, "Once"), 0, NOW).expect("queued");
    fail_sent_writes(&dir, 1);
    let report = send_due(&s.store, &s.secrets, s.account, &options(&s), NOW).await;
    assert_eq!(sent_failures_left(&dir), 0, "the first try failed");
    let report = report.expect("recorded on the second try");
    assert_eq!((report.sent, report.remaining), (1, 0));
    let m = state(&s, id);
    assert_eq!((m.state, m.sent_at), (OutboxState::Sent, Some(NOW)));
    assert_eq!(m.rejected, ["carol@example.com"]);
    assert_eq!(m.sent_copy, SentCopy::Pending, "its copy is due");
    assert_eq!(s.smtp.sent().await.len(), 1, "sent once");
}

/// #1996: the second try fails too, the third lands.
#[tokio::test]
async fn a_send_whose_record_fails_twice_is_recorded_on_the_third_try() {
    let dir = tempfile::tempdir().expect("dir");
    let s = refusing_carol_in_file(&dir).await;
    let id = enqueue(&s.store, &draft(&s, "Twice"), 0, NOW).expect("queued");
    fail_sent_writes(&dir, 2);
    let report = send_due(&s.store, &s.secrets, s.account, &options(&s), NOW).await;
    assert_eq!(sent_failures_left(&dir), 0);
    assert_eq!(report.expect("recorded").sent, 1);
    assert_eq!(state(&s, id).state, OutboxState::Sent);
    assert_eq!(s.smtp.sent().await.len(), 1);
}

/// #1996: a send recorded once isn't recorded again (a later try finds it
/// sent and writes nothing), and a deleted message isn't brought back.
#[tokio::test]
async fn record_sent_writes_once_and_never_brings_a_message_back() {
    let dir = tempfile::tempdir().expect("dir");
    let s = setup_with(&[], file_store(&dir)).await;
    let id = enqueue(&s.store, &draft(&s, "Once"), 0, NOW).expect("queued");
    let sent = AcceptedSend {
        id,
        rejected: vec![],
        filed_in_sent: false,
        at: NOW,
    };
    assert!(s.store.claim_outbox(id).expect("store"));
    assert!(record_sent(&s.store, &sent).expect("store"));
    let later = AcceptedSend {
        at: NOW + 60,
        ..sent.clone()
    };
    assert!(!record_sent(&s.store, &later).expect("store"));
    let m = s.store.get_outbox(id).unwrap().unwrap();
    assert_eq!(m.sent_at, Some(NOW), "kept from the first record");
    let gone = AcceptedSend {
        id: OutboxId(9999),
        ..sent
    };
    assert!(!record_sent(&s.store, &gone).expect("store"));
}

// ---- Sends and holds the server accepted but core couldn't record (#2001)

/// #2001: the server accepted a device send and every try to record it
/// failed. Core's own callers pass no hook, so before the fix nothing
/// kept it from a recovery run later in the same process: the recovery
/// queued it again and the next `send_due` sent it a second time. Now core
/// keeps it, and the next pass records it without sending.
#[tokio::test]
async fn a_send_whose_record_always_fails_is_not_sent_again_after_a_recovery() {
    let dir = tempfile::tempdir().expect("dir");
    let s = refusing_carol_in_file(&dir).await;
    let id = enqueue(&s.store, &draft(&s, "Kept"), 0, NOW).expect("queued");
    fail_sent_writes(&dir, 3);
    let scope = s.store.cache_scope();
    let failed = send_due(&s.store, &s.secrets, s.account, &options(&s), NOW).await;
    assert!(failed.is_err(), "the store error");
    assert_eq!(sent_failures_left(&dir), 0, "three tries in all");
    assert_eq!(state(&s, id).state, OutboxState::Sending, "left sending");
    assert_eq!(s.smtp.sent().await.len(), 1);
    assert!(is_unrecorded(scope, id), "kept by core");

    // A recovery run later in this process (nothing in flight to the
    // caller) leaves it alone.
    assert_eq!(
        recover_local_interrupted(&s.store, s.account, NOW + 60, &|_| false).expect("recover"),
        0
    );
    assert_eq!(state(&s, id).state, OutboxState::Sending);

    // The next pass records it first, and sends nothing.
    let report = send_due_at(&s, NOW + 120).await;
    assert_eq!((report.sent, report.remaining), (0, 0));
    let m = state(&s, id);
    assert_eq!((m.state, m.sent_at), (OutboxState::Sent, Some(NOW)));
    assert_eq!(m.rejected, ["carol@example.com"], "kept from the send");
    assert!(!is_unrecorded(scope, id), "forgotten once recorded");
    assert_eq!(s.smtp.sent().await.len(), 1, "sent once");
}

/// #2001 review: when every try to record an accepted send fails, the error
/// carries what the server refused. A caller reads nothing from the shared
/// kept set afterwards: a pass running meanwhile may have recorded the send
/// and forgotten it (the FFI reported `Storage` for a send the server had
/// accepted, and the user sent it twice).
#[tokio::test]
async fn a_send_that_could_not_be_recorded_reports_what_the_server_refused() {
    let dir = tempfile::tempdir().expect("dir");
    let s = refusing_carol_in_file(&dir).await;
    let id = enqueue(&s.store, &draft(&s, "Kept"), 0, NOW).expect("queued");
    let prepared = prepare(&s.store, &s.secrets, id, &options(&s), NOW)
        .expect("prepare")
        .expect("claimed");
    let attempt = mailcrane_core::compose::send_prepared_attempt(prepared, |_, _| {}).await;
    fail_sent_writes(&dir, 3);
    let error = record_attempt(&s.store, id, attempt, NOW)
        .await
        .expect_err("the store error");
    let scope = s.store.cache_scope();
    assert!(is_unrecorded(scope, id), "kept by core");

    // The background pass records it and forgets it before the caller looks.
    record_unrecorded(&s.store);
    assert!(!is_unrecorded(scope, id));
    assert_eq!(
        error.accepted,
        Some(vec!["carol@example.com".to_owned()]),
        "from the failure itself"
    );
}

/// #2001: the same for a hold: `send_due` hands it to the server, the
/// record fails on every try, a recovery run later leaves it alone, and
/// neither the next pass nor the message's time sends it again.
#[tokio::test]
async fn a_hold_whose_record_always_fails_is_not_sent_again_after_a_recovery() {
    let dir = tempfile::tempdir().expect("dir");
    let s = holding_in_file(&dir).await;
    let id = schedule(&s.store, &draft(&s, "Held"), NOW + 3_600, NOW).expect("scheduled");
    fail_held_writes(&dir, 3);
    let failed = send_due(&s.store, &s.secrets, s.account, &options(&s), NOW).await;
    assert!(failed.is_err(), "the store error");
    assert_eq!(s.smtp.sent().await.len(), 1, "handed over");
    assert!(is_unrecorded(s.store.cache_scope(), id));
    assert_eq!(
        recover_interrupted_holds(&s.store, s.account, NOW + 60, &|_| false).expect("recover"),
        0,
        "not given to the device"
    );
    send_due_at(&s, NOW + 60).await;
    let m = state(&s, id);
    assert_eq!(
        (m.state, m.schedule_mode, m.sent_at),
        (OutboxState::Sent, ScheduleMode::Server, Some(NOW))
    );
    assert_eq!(send_due_at(&s, NOW + 3_600).await.sent, 0);
    assert_eq!(s.smtp.sent().await.len(), 1, "never twice");
}

/// #2001: what is kept belongs to its database: another store's message
/// with the same id is recovered as usual.
#[tokio::test]
async fn what_core_keeps_unrecorded_is_per_database() {
    let dir = tempfile::tempdir().expect("dir");
    let s = refusing_carol_in_file(&dir).await;
    let other = setup(&[]).await;
    let id = enqueue(&s.store, &draft(&s, "Kept"), 0, NOW).expect("queued");
    fail_sent_writes(&dir, 3);
    assert!(send_due(&s.store, &s.secrets, s.account, &options(&s), NOW)
        .await
        .is_err());
    assert!(is_unrecorded(s.store.cache_scope(), id));
    assert!(!is_unrecorded(other.store.cache_scope(), id));
    assert!(has_unrecorded(s.store.cache_scope()));
    assert!(!has_unrecorded(other.store.cache_scope()));
}
