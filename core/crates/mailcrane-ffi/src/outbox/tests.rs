use super::*;
use mailcrane_core::secrets::{Secret, SecretKey};
use mailcrane_store::{NewAccount, Security};
use mailcrane_testkit::{FakeSmtp, Fault, MemorySecretStore, Quirk};

/// Only a hang guard: a busy machine (a Gradle build, disk or memory
/// pressure) can stall the fake servers for seconds, and a short limit
/// would fail the test for that alone (#409, as in #362).
const HANG_GUARD: std::time::Duration = std::time::Duration::from_secs(60);

struct Setup {
    _dir: tempfile::TempDir,
    db_path: String,
    smtp: FakeSmtp,
    secrets: MemorySecretStore,
    account: i64,
}

async fn setup(faults: &[Fault]) -> Setup {
    setup_with(faults, &[]).await
}

async fn setup_with(faults: &[Fault], quirks: &[Quirk]) -> Setup {
    let mut builder = FakeSmtp::builder();
    for f in faults {
        builder = builder.fault(f.clone());
    }
    for q in quirks {
        builder = builder.quirk(*q);
    }
    let smtp = builder.start().await.expect("fake smtp");
    let dir = tempfile::tempdir().expect("dir");
    let db_path = dir.path().join("o.db").to_string_lossy().into_owned();
    let account = Store::open(&db_path)
        .expect("store")
        .insert_account(&NewAccount {
            display_name: "Ann".into(),
            email: "ann@example.org".into(),
            imap_host: "localhost".into(),
            imap_port: 993,
            imap_security: Security::Tls,
            smtp_host: "localhost".into(),
            smtp_port: smtp.addr().port(),
            smtp_security: Security::Tls,
            username: "ann@example.org".into(),
        })
        .expect("account")
        .0;
    let secrets = MemorySecretStore::new();
    secrets
        .put(
            &SecretKey::account_password(account),
            &Secret::from_string("pw".into()),
        )
        .expect("password");
    Setup {
        _dir: dir,
        db_path,
        smtp,
        secrets,
        account,
    }
}

fn options(s: &Setup) -> core::SendOptions {
    core::SendOptions {
        timeout: HANG_GUARD,
        extra_root_certs: vec![s.smtp.root_cert_der().to_vec()],
    }
}

fn draft(s: &Setup, subject: &str) -> ComposeDraft {
    draft_of(s.account, subject)
}

fn draft_of(account: i64, subject: &str) -> ComposeDraft {
    ComposeDraft {
        security: Default::default(),
        priority: Default::default(),
        request_read_receipt: false,
        keep_photo_details: false,
        account_id: account,
        to: vec!["Bob <bob@example.net>".into()],
        cc: vec![],
        bcc: vec![],
        subject: subject.into(),
        body_text: "Hi".into(),
        in_reply_to: None,
        references: vec![],
        attachments: Vec::new(),
        forward_attachments_of: None,
        forward_excluded: Vec::new(),
        rich: None,
        identity: None,
    }
}

#[tokio::test]
async fn send_goes_out_at_once_when_it_can() {
    let s = setup(&[]).await;
    let result = send_via_outbox_with(&s.db_path, &s.secrets, draft(&s, "Now"), &options(&s))
        .await
        .expect("sent");
    assert_eq!(
        result,
        SendResult {
            rejected: vec![],
            queued: false,
            partly_failed: false,
            queued_reason: None,
        }
    );
    assert_eq!(s.smtp.sent().await.len(), 1);
    assert!(list_outbox(s.db_path.clone(), s.account)
        .expect("list")
        .is_empty());
}

#[tokio::test]
async fn offline_send_is_queued_and_delivered_later() {
    let s = setup(&[]).await;
    s.smtp.set_down(true);
    let result = send_via_outbox_with(&s.db_path, &s.secrets, draft(&s, "Later"), &options(&s))
        .await
        .expect("queued");
    assert!(result.queued);
    let list = list_outbox(s.db_path.clone(), s.account).expect("list");
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].state, OutboxEntryState::Queued);
    assert_eq!(list[0].subject, "Later");
    // Waiting for its next try: Send now is offered (#1307).
    assert!(list[0].attempts > 0);
    assert!(list[0].can_send_now);
    assert_eq!(outbox_accounts(s.db_path.clone()), Ok(vec![s.account]));

    s.smtp.set_down(false);
    // Make it due now.
    let store = Store::open(&s.db_path).expect("store");
    store
        .outbox_retry_at(OutboxId(list[0].id), 1, 0, "network")
        .expect("due");
    drop(store);
    let status = send_outbox_with(&s.db_path, &s.secrets, AccountId(s.account), &options(&s))
        .await
        .expect("sent");
    assert_eq!(status.remaining, 0);
    assert_eq!(s.smtp.sent().await.len(), 1);
    assert!(outbox_accounts(s.db_path.clone())
        .expect("accounts")
        .is_empty());
}

#[tokio::test]
async fn network_back_makes_a_message_queued_offline_due_and_send_now_sends_one() {
    // #1307: the app's network callback and the Outbox row's Send now.
    let s = setup(&[]).await;
    s.smtp.set_down(true);
    for subject in ["Back", "Now"] {
        let result = send_via_outbox_with(&s.db_path, &s.secrets, draft(&s, subject), &options(&s))
            .await
            .expect("queued");
        assert!(result.queued);
    }
    let list = list_outbox(s.db_path.clone(), s.account).expect("list");
    let id = |subject: &str| list.iter().find(|e| e.subject == subject).expect("row").id;
    // Send now on one: due, back-off reset, nothing to offer any more.
    assert_eq!(send_outbox_now(s.db_path.clone(), id("Now")), Ok(()));
    assert_eq!(
        send_outbox_now(s.db_path.clone(), id("Now")),
        Err(OutboxFailure::NotFound)
    );
    // The network comes back: the other is due too. The one already due
    // with no failed try behind it isn't counted.
    assert_eq!(outbox_network_back(s.db_path.clone()), Ok(1));
    let list = list_outbox(s.db_path.clone(), s.account).expect("list");
    assert!(list
        .iter()
        .all(|e| e.state == OutboxEntryState::Queued && e.attempts == 0 && !e.can_send_now));
    assert_eq!(outbox_network_back(s.db_path.clone()), Ok(0));

    s.smtp.set_down(false);
    let status = send_outbox_with(&s.db_path, &s.secrets, AccountId(s.account), &options(&s))
        .await
        .expect("sent");
    assert_eq!(status.remaining, 0);
    assert_eq!(s.smtp.sent().await.len(), 2);
}

#[tokio::test]
async fn a_permanent_refusal_is_reported_and_leaves_the_outbox_empty() {
    let s = setup(&[Fault::PermFailure]).await;
    let result = send_via_outbox_with(&s.db_path, &s.secrets, draft(&s, "No"), &options(&s)).await;
    assert_eq!(result, Err(SendFailure::Refused { temporary: false }));
    assert!(list_outbox(s.db_path.clone(), s.account)
        .expect("list")
        .is_empty());

    let mut bad = draft(&s, "x");
    bad.to = vec!["nope".into()];
    assert!(matches!(
        send_via_outbox_with(&s.db_path, &s.secrets, bad, &options(&s)).await,
        Err(SendFailure::InvalidRecipients { .. })
    ));
}

/// #1468: a reply's recipients come from the received From, display name
/// included, so the outbox row drops their bidi controls.
#[tokio::test]
async fn listed_recipients_carry_no_bidi_controls() {
    let s = setup(&[]).await;
    s.smtp.set_down(true);
    let mut d = draft(&s, "Re: plans");
    d.to = vec!["\"Bo\u{2067}b\" <bob@example.net>".into()];
    send_via_outbox_with(&s.db_path, &s.secrets, d, &options(&s))
        .await
        .expect("queued");
    let list = list_outbox(s.db_path.clone(), s.account).expect("list");
    assert_eq!(list[0].to, "\"Bob\" <bob@example.net>");
}

#[tokio::test]
async fn outbox_entries_can_be_edited_or_deleted() {
    let s = setup(&[]).await;
    s.smtp.set_down(true);
    for subject in ["Edit me", "Delete me"] {
        send_via_outbox_with(&s.db_path, &s.secrets, draft(&s, subject), &options(&s))
            .await
            .expect("queued");
    }
    let list = list_outbox(s.db_path.clone(), s.account).expect("list");
    let draft_id = edit_outbox(s.db_path.clone(), list[0].id).expect("edited");
    let back = crate::drafts::get_draft(s.db_path.clone(), draft_id).expect("draft");
    assert_eq!(back.subject, "Edit me");
    assert_eq!(delete_outbox(s.db_path.clone(), list[1].id), Ok(()));
    assert_eq!(
        delete_outbox(s.db_path.clone(), list[1].id),
        Err(OutboxFailure::NotFound)
    );
    assert!(list_outbox(s.db_path.clone(), s.account)
        .expect("list")
        .is_empty());
}

/// #1462: the Remove account dialog's count is what waits to go, not what
/// was deleted, and only this account's.
#[tokio::test]
async fn the_unsent_count_is_what_removing_the_account_would_lose() {
    let s = setup(&[]).await;
    s.smtp.set_down(true);
    for subject in ["One", "Two", "Deleted"] {
        send_via_outbox_with(&s.db_path, &s.secrets, draft(&s, subject), &options(&s))
            .await
            .expect("queued");
    }
    let list = list_outbox(s.db_path.clone(), s.account).expect("list");
    delete_outbox(s.db_path.clone(), list[2].id).expect("deleted");
    assert_eq!(outbox_unsent_count(s.db_path.clone(), s.account), Ok(2));
    assert_eq!(outbox_unsent_count(s.db_path.clone(), s.account + 1), Ok(0));
}

#[tokio::test]
async fn a_deleted_entry_is_not_sent_and_undo_brings_it_back_as_it_was() {
    // #1364: Delete holds the message; Undo puts back the same entry.
    let s = setup(&[]).await;
    s.smtp.set_down(true);
    for subject in ["Keep me", "Other"] {
        send_via_outbox_with(&s.db_path, &s.secrets, draft(&s, subject), &options(&s))
            .await
            .expect("queued");
    }
    let before = list_outbox(s.db_path.clone(), s.account).expect("list");
    let id = before[0].id;
    assert_eq!(delete_outbox(s.db_path.clone(), id), Ok(()));
    let held = list_outbox(s.db_path.clone(), s.account).expect("list");
    assert_eq!(
        held.iter().map(|e| e.id).collect::<Vec<_>>(),
        [before[1].id]
    );

    // Due now and the server back: only the other message goes.
    let store = Store::open(&s.db_path).expect("store");
    store
        .outbox_retry_at(OutboxId(before[1].id), 1, 0, "network")
        .expect("due");
    s.smtp.set_down(false);
    send_outbox_with(&s.db_path, &s.secrets, AccountId(s.account), &options(&s))
        .await
        .expect("send pass");
    let sent = s.smtp.sent().await;
    assert_eq!(sent.len(), 1);
    assert!(String::from_utf8_lossy(&sent[0].data).contains("Subject: Other"));

    assert_eq!(undo_delete_outbox(s.db_path.clone(), id), Ok(true));
    let after = list_outbox(s.db_path.clone(), s.account).expect("list");
    assert_eq!(after.first(), before.first(), "the same entry, same id");
    assert_eq!(undo_delete_outbox(s.db_path.clone(), id), Ok(false));
    assert_eq!(undo_delete_outbox(s.db_path.clone(), 999), Ok(false));
}

/// An account in `s`'s database with a password: IMAP whose SMTP server is
/// `port` on `127.0.0.1` with implicit TLS or STARTTLS, a JMAP one whose
/// session is there, or a local-only one (#289).
fn account_at(s: &Setup, kind: Kind, port: u16) -> i64 {
    let email = format!("{kind:?}-{port}@example.org").to_lowercase();
    let account = NewAccount {
        display_name: String::new(),
        email: email.clone(),
        imap_host: "127.0.0.1".into(),
        imap_port: 993,
        imap_security: Security::Tls,
        smtp_host: "127.0.0.1".into(),
        smtp_port: port,
        smtp_security: match kind {
            Kind::Starttls => Security::Starttls,
            Kind::Tls | Kind::Jmap | Kind::Local => Security::Tls,
        },
        username: email,
    };
    let store = Store::open(&s.db_path).expect("store");
    let id = match kind {
        Kind::Tls | Kind::Starttls => store.insert_account(&account),
        Kind::Jmap => store.insert_jmap_account(
            &account,
            &format!("https://127.0.0.1:{port}/.well-known/jmap"),
        ),
        Kind::Local => store.insert_local_account(&account),
    }
    .expect("account")
    .0;
    s.secrets
        .put(
            &SecretKey::account_password(id),
            &Secret::from_string("pw".into()),
        )
        .expect("password");
    id
}

#[derive(Debug, Clone, Copy)]
enum Kind {
    Tls,
    Starttls,
    Jmap,
    Local,
}

/// A port on `127.0.0.1` that is bound but never listens, so connections are
/// refused; the socket is held for the rest of the run so no parallel test
/// can take the port (#1600 review).
fn refused_port() -> u16 {
    mailcrane_testkit::ClosedPort::new()
        .expect("reserve")
        .leak()
}

/// A port on `127.0.0.1` where nothing listens (`close: false`), or where
/// each connection is accepted and closed at once, as `adb reverse` does
/// with nothing behind it (`close: true`).
fn down_port(close: bool) -> u16 {
    if !close {
        return refused_port();
    }
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = listener.local_addr().expect("addr").port();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            drop(stream);
        }
    });
    port
}

fn stored(s: &Setup, id: i64) -> mailcrane_store::OutboxMessage {
    Store::open(&s.db_path)
        .expect("store")
        .get_outbox(OutboxId(id))
        .expect("read")
        .expect("there")
}

fn short(s: &Setup) -> core::SendOptions {
    core::SendOptions {
        timeout: std::time::Duration::from_secs(5),
        ..options(s)
    }
}

#[tokio::test]
async fn a_server_that_cannot_be_reached_keeps_it_queued_on_both_paths() {
    // #1493: SMTP (implicit TLS and STARTTLS) and JMAP, a refused port and
    // one that accepts and closes, through compose's Send and through Undo
    // send then the background sender. Never failed, never a login code.
    let s = setup(&[]).await;
    let temporary = ["network", "tls", "timeout"];
    for kind in [Kind::Tls, Kind::Starttls, Kind::Jmap] {
        for close in [false, true] {
            let account = account_at(&s, kind, down_port(close));
            let case = format!("{kind:?} close={close}");
            let mut d = draft(&s, "Send");
            d.account_id = account;
            let result = send_via_outbox_with(&s.db_path, &s.secrets, d.clone(), &short(&s))
                .await
                .unwrap_or_else(|e| panic!("{case}: {e:?}"));
            assert!(result.queued, "{case}");
            // The usual "back online" text (#2928): no reason given.
            assert_eq!(result.queued_reason, None, "{case}");
            let sent = list_outbox(s.db_path.clone(), account).expect("list")[0].id;

            d.subject = "Undo".into();
            let undo = enqueue_with_delay(s.db_path.clone(), d, 0, None).expect("queued");
            send_outbox_with(&s.db_path, &s.secrets, AccountId(account), &short(&s))
                .await
                .expect("status");
            for id in [sent, undo] {
                let m = stored(&s, id);
                let code = m.last_error.clone().unwrap_or_default();
                assert_eq!(m.state, OutboxState::Queued, "{case}: {code}");
                assert!(temporary.contains(&code.as_str()), "{case}: {code}");
            }
        }
    }
}

#[tokio::test]
async fn a_locked_secret_store_queues_it_and_says_why() {
    // #2928: compose's Send with the secret store locked for now (#1601)
    // keeps the message queued and says it's the lock, not the network,
    // on SMTP and JMAP. The server is down too: the lock is read first,
    // so nothing connects and the reason is still the lock.
    let s = setup(&[]).await;
    for kind in [Kind::Tls, Kind::Jmap] {
        let account = account_at(&s, kind, down_port(false));
        let mut d = draft(&s, "Locked");
        d.account_id = account;
        s.secrets
            .fail_with(Some(mailcrane_core::secrets::SecretError::Unavailable));
        let result = send_via_outbox_with(&s.db_path, &s.secrets, d, &options(&s)).await;
        s.secrets.fail_with(None);
        assert_eq!(
            result,
            Ok(SendResult {
                rejected: vec![],
                queued: true,
                partly_failed: false,
                queued_reason: Some(QueuedReason::SecretsUnavailable),
            }),
            "{kind:?}"
        );
        let listed = list_outbox(s.db_path.clone(), account).expect("list");
        assert_eq!(listed.len(), 1, "{kind:?}");
        let m = stored(&s, listed[0].id);
        assert_eq!(m.state, OutboxState::Queued, "{kind:?}");
        assert_eq!(
            m.last_error.as_deref(),
            Some("secrets_unavailable"),
            "{kind:?}"
        );
    }
}

#[tokio::test]
async fn a_local_only_account_has_no_server_on_every_path() {
    // #1493: compose's Send reports it and takes the message back out; the
    // background sender fails each queued one with `no_server` and goes on
    // to the next; nothing connects (port 1 would record `network`).
    let s = setup(&[]).await;
    let local = account_at(&s, Kind::Local, 1);
    let mut d = draft(&s, "Now");
    d.account_id = local;
    assert_eq!(
        send_via_outbox_with(&s.db_path, &s.secrets, d.clone(), &options(&s)).await,
        Err(SendFailure::NoServer)
    );
    assert!(list_outbox(s.db_path.clone(), local)
        .expect("list")
        .is_empty());

    let ids: Vec<i64> = ["One", "Two"]
        .into_iter()
        .map(|subject| {
            let mut d = d.clone();
            d.subject = subject.into();
            enqueue_with_delay(s.db_path.clone(), d, 0, None).expect("queued")
        })
        .collect();
    let status = send_outbox_with(&s.db_path, &s.secrets, AccountId(local), &options(&s))
        .await
        .expect("status");
    assert_eq!(status.remaining, 0);
    for id in ids {
        let m = stored(&s, id);
        assert_eq!(m.state, OutboxState::Failed);
        assert_eq!(m.last_error.as_deref(), Some("no_server"));
    }
    let listed = list_outbox(s.db_path.clone(), local).expect("list");
    assert_eq!(listed.len(), 2);
    assert!(listed
        .iter()
        .all(|e| e.last_error.as_deref() == Some("no_server")));
}

#[tokio::test]
async fn a_jmap_secret_store_that_cannot_be_read_records_storage() {
    // #1493: a read error isn't "no password stored". One that fails for
    // good: a store only locked for now keeps it queued (#1601).
    let s = setup(&[]).await;
    let account = account_at(&s, Kind::Jmap, down_port(false));
    let mut d = draft(&s, "Locked");
    d.account_id = account;
    let id = enqueue_with_delay(s.db_path.clone(), d, 0, None).expect("queued");
    s.secrets
        .fail_with(Some(mailcrane_core::secrets::SecretError::Invalidated));
    send_outbox_with(&s.db_path, &s.secrets, AccountId(account), &options(&s))
        .await
        .expect("status");
    s.secrets.fail_with(None);
    assert_eq!(stored(&s, id).last_error.as_deref(), Some("storage"));
}

// Scheduled send through the app's sender (#1938): `send_outbox_with` decides
// who sends each scheduled message, as core's `send_due` does.

fn schedule_in(s: &Setup, account: i64, subject: &str, send_at: i64) -> i64 {
    let mut d = draft(s, subject);
    d.account_id = account;
    schedule_message(s.db_path.clone(), d, send_at).expect("scheduled")
}

async fn pass(s: &Setup, account: i64) -> OutboxStatus {
    send_outbox_with(&s.db_path, &s.secrets, AccountId(account), &options(s))
        .await
        .expect("status")
}

fn mode_and_state(s: &Setup, id: i64) -> (ScheduleMode, OutboxState) {
    let m = stored(s, id);
    (m.schedule_mode, m.state)
}

/// `secs` (Unix seconds, UTC) as RFC 3339 `YYYY-MM-DDTHH:MM:SSZ`, the form
/// `HOLDUNTIL` takes (RFC 4865 §4). Days to civil date: Howard Hinnant's
/// `civil_from_days`.
fn rfc3339(secs: i64) -> String {
    let (days, rem) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        rem / 3_600,
        rem % 3_600 / 60,
        rem % 60
    )
}

#[test]
fn the_test_clock_formats_as_rfc_3339() {
    assert_eq!(rfc3339(1_800_003_600), "2027-01-15T09:00:00Z");
    assert_eq!(rfc3339(951_782_400), "2000-02-29T00:00:00Z");
}

#[tokio::test]
async fn a_scheduled_message_is_decided_on_the_send_pass() {
    // No FUTURERELEASE: this device sends it at the time, and the Outbox
    // says so instead of "Checking…".
    let s = setup(&[]).await;
    let id = schedule_in(&s, s.account, "Later", now() + 3_600);
    let status = pass(&s, s.account).await;
    assert_eq!(
        mode_and_state(&s, id),
        (ScheduleMode::Device, OutboxState::Queued)
    );
    assert!(
        s.smtp.sent().await.is_empty(),
        "nothing sent before its time"
    );
    assert_eq!(status.remaining, 1);
    assert_eq!(status.held, 0, "queued, not held");
    let listed = list_outbox(s.db_path.clone(), s.account).expect("list");
    assert_eq!(listed[0].scheduled_by, Some(ScheduledBy::Device));
    assert_eq!(listed[0].state, OutboxEntryState::Queued);

    // Moved: the question is asked again on the next pass.
    reschedule_outbox(s.db_path.clone(), id, now() + 7_200).expect("moved");
    assert_eq!(stored(&s, id).schedule_mode, ScheduleMode::Pending);
    pass(&s, s.account).await;
    assert_eq!(
        mode_and_state(&s, id),
        (ScheduleMode::Device, OutboxState::Queued)
    );
    assert!(s.smtp.sent().await.is_empty());
}

#[tokio::test]
async fn a_server_with_futurerelease_holds_a_scheduled_message() {
    // The fake holds up to 604800 s (a week).
    let s = setup_with(&[], &[Quirk::FutureRelease]).await;
    let send_at = now() + 3_600;
    let id = schedule_in(&s, s.account, "Held", send_at);
    let status = pass(&s, s.account).await;
    let sent = s.smtp.sent().await;
    assert_eq!(sent.len(), 1, "handed over at once");
    assert_eq!(
        sent[0].mail_params,
        [format!("HOLDUNTIL={}", rfc3339(send_at))]
    );
    assert_eq!(
        mode_and_state(&s, id),
        (ScheduleMode::Server, OutboxState::Sent)
    );
    assert_eq!(status.remaining, 0);
    // Its Sent copy is due at its time: the app wakes then (#1974), and
    // until then no account has a copy to save.
    assert_eq!(status.next_copy_at, Some(send_at));
    assert_eq!(status_of(&s).next_copy_at, Some(send_at));
    assert!(sent_copy_accounts(s.db_path.clone())
        .expect("accounts")
        .is_empty());
    let listed = list_outbox(s.db_path.clone(), s.account).expect("list");
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].state, OutboxEntryState::HeldByServer);
    assert_eq!(listed[0].scheduled_by, Some(ScheduledBy::Server));
    assert_eq!(listed[0].send_at, Some(send_at));

    pass(&s, s.account).await;
    assert_eq!(s.smtp.sent().await.len(), 1, "never handed over twice");
}

/// #1943: the app's pass runs every step of core's one pass. Leave any out
/// of `send_pass` and one of these fails: purge (the old deletion is still
/// held), decide (the scheduled message stays undecided), the due loop
/// (nothing due reaches the server).
#[tokio::test]
async fn the_app_s_send_pass_runs_every_step() {
    let s = setup_with(&[], &[Quirk::FutureRelease]).await;
    s.smtp.set_down(true);
    let mut queued = Vec::new();
    for subject in ["Gone", "Due", "Later"] {
        send_via_outbox_with(&s.db_path, &s.secrets, draft(&s, subject), &options(&s))
            .await
            .expect("queued");
        let list = list_outbox(s.db_path.clone(), s.account).expect("list");
        queued.push(list.last().expect("queued").id);
    }
    let [gone, due, later]: [_; 3] = queued.try_into().expect("three queued");
    let store = Store::open(&s.db_path).expect("store");
    // Deleted an hour ago: its Undo hold has long ended.
    let deleted_at = now() - 3_600;
    store
        .hold_outbox(OutboxId(gone), deleted_at)
        .expect("held")
        .expect("there");
    store
        .outbox_retry_at(OutboxId(due), 1, 0, "network")
        .expect("due");
    store
        .outbox_retry_at(OutboxId(later), 1, now() + 86_400, "network")
        .expect("tomorrow");
    let send_at = now() + 3_600;
    let scheduled = schedule_in(&s, s.account, "Held", send_at);
    s.smtp.set_down(false);

    let status = pass(&s, s.account).await;

    // Purged: straight from the store, as `list_outbox` purges by itself.
    assert!(
        !store
            .restore_outbox(OutboxId(gone), deleted_at, outbox::DELETE_HOLD_SECS)
            .expect("restore"),
        "the ended hold was purged"
    );
    // Decided: the server holds it.
    assert_eq!(
        mode_and_state(&s, scheduled),
        (ScheduleMode::Server, OutboxState::Sent)
    );
    // Sent: the due message reached the server once, with the hold.
    let sent = s.smtp.sent().await;
    let subjects = |subject: &str| {
        sent.iter()
            .filter(|m| String::from_utf8_lossy(&m.data).contains(&format!("Subject: {subject}")))
            .count()
    };
    assert_eq!((subjects("Due"), subjects("Held")), (1, 1));
    assert_eq!(sent.len(), 2);
    assert_eq!(stored(&s, due).state, OutboxState::Sent);
    // What is left: the one for tomorrow.
    assert_eq!(status.remaining, 1);
    assert_eq!(status.held, 0);
    assert_eq!(stored(&s, later).state, OutboxState::Queued);
}

/// #1974: an account whose sent message's copy is due now is listed for
/// the background sender to save; one saved already is not.
#[tokio::test]
async fn sent_copy_accounts_lists_a_copy_due_now() {
    let s = setup(&[]).await;
    send_via_outbox_with(&s.db_path, &s.secrets, draft(&s, "Now"), &options(&s))
        .await
        .expect("sent");
    assert_eq!(
        sent_copy_accounts(s.db_path.clone()).expect("accounts"),
        [s.account]
    );
    assert_eq!(status_of(&s).next_copy_at, None, "due now, not later");
    let store = Store::open(&s.db_path).expect("store");
    for m in store
        .pending_sent_copies(AccountId(s.account), i64::MAX)
        .expect("copies")
    {
        store
            .set_sent_copy(m.id, mailcrane_store::SentCopy::Saved)
            .expect("saved");
    }
    assert!(sent_copy_accounts(s.db_path.clone())
        .expect("accounts")
        .is_empty());
}

/// #1974 review: the next Sent copy due later, of any account, for the
/// background run to wake then; one due now is not later.
#[tokio::test]
async fn next_sent_copy_at_names_a_deferred_copy() {
    let s = setup(&[]).await;
    send_via_outbox_with(&s.db_path, &s.secrets, draft(&s, "Later"), &options(&s))
        .await
        .expect("sent");
    assert_eq!(next_sent_copy_at(s.db_path.clone()).expect("next"), None);
    let store = Store::open(&s.db_path).expect("store");
    let at = now() + 600;
    for m in store
        .pending_sent_copies(AccountId(s.account), i64::MAX)
        .expect("copies")
    {
        store.defer_sent_copy(m.id, 1, at).expect("deferred");
    }
    assert_eq!(
        next_sent_copy_at(s.db_path.clone()).expect("next"),
        Some(at)
    );
}

#[tokio::test]
async fn a_refused_hold_goes_back_to_the_device() {
    let s = setup_with(&[Fault::PermFailure], &[Quirk::FutureRelease]).await;
    let send_at = now() + 3_600;
    let id = schedule_in(&s, s.account, "Refused", send_at);
    pass(&s, s.account).await;
    assert!(s.smtp.sent().await.is_empty());
    let m = stored(&s, id);
    assert_eq!(
        (m.schedule_mode, m.state, m.next_attempt_at, m.not_before),
        (ScheduleMode::Device, OutboxState::Queued, send_at, send_at)
    );
    let store = Store::open(&s.db_path).expect("store");
    assert!(store
        .interrupted_outbox(AccountId(s.account))
        .expect("read")
        .is_empty());
}

#[tokio::test]
async fn an_unreachable_server_leaves_a_scheduled_message_undecided() {
    let s = setup_with(&[], &[Quirk::FutureRelease]).await;
    s.smtp.set_down(true);
    let id = schedule_in(&s, s.account, "Ask later", now() + 3_600);
    let status = pass(&s, s.account).await;
    assert_eq!(
        mode_and_state(&s, id),
        (ScheduleMode::Pending, OutboxState::Queued)
    );
    assert_eq!(status.remaining, 1);
    assert_eq!(
        list_outbox(s.db_path.clone(), s.account).expect("list")[0].scheduled_by,
        Some(ScheduledBy::Undecided)
    );
}

#[tokio::test]
async fn a_scheduled_message_is_sent_by_the_device_at_its_time() {
    let s = setup(&[]).await;
    // Decided for the device, then its time comes.
    let id = schedule_in(&s, s.account, "Device", now() + 3_600);
    pass(&s, s.account).await;
    assert_eq!(stored(&s, id).schedule_mode, ScheduleMode::Device);
    let store = Store::open(&s.db_path).expect("store");
    assert!(store
        .reschedule_outbox(OutboxId(id), now() - 60)
        .expect("moved"));
    store
        .set_schedule_mode(OutboxId(id), ScheduleMode::Device)
        .expect("device");
    drop(store);
    pass(&s, s.account).await;
    assert_eq!(s.smtp.sent().await.len(), 1, "sent at its time");
    assert_eq!(
        mode_and_state(&s, id),
        (ScheduleMode::Device, OutboxState::Sent)
    );
    pass(&s, s.account).await;
    assert_eq!(s.smtp.sent().await.len(), 1, "exactly once");

    // Undecided because the server was down at schedule time, back when
    // its time comes: marked for the device and sent in that pass, even by
    // a server that could have held it (its time has passed).
    let h = setup_with(&[], &[Quirk::FutureRelease]).await;
    h.smtp.set_down(true);
    let late = schedule_in(&h, h.account, "Late", now() + 3_600);
    pass(&h, h.account).await;
    assert_eq!(stored(&h, late).schedule_mode, ScheduleMode::Pending);
    reschedule_outbox(h.db_path.clone(), late, now() - 60).expect("its time");
    h.smtp.set_down(false);
    pass(&h, h.account).await;
    let sent = h.smtp.sent().await;
    assert_eq!(sent.len(), 1);
    assert!(sent[0].mail_params.is_empty(), "sent, not held");
    assert_eq!(
        mode_and_state(&h, late),
        (ScheduleMode::Device, OutboxState::Sent)
    );
    pass(&h, h.account).await;
    assert_eq!(h.smtp.sent().await.len(), 1, "exactly once");
}

#[tokio::test]
async fn a_jmap_account_sends_a_scheduled_message_from_the_device() {
    // No SMTP connection: an attempt at this refused port would leave it
    // undecided.
    let s = setup(&[]).await;
    let account = account_at(&s, Kind::Jmap, refused_port());
    let id = schedule_in(&s, account, "JMAP", now() + 3_600);
    pass(&s, account).await;
    assert_eq!(
        mode_and_state(&s, id),
        (ScheduleMode::Device, OutboxState::Queued)
    );

    // Signed out for sending: deciding needs no login, so it is still
    // decided (#1938 self-review).
    let out = account_at(&s, Kind::Jmap, refused_port());
    Store::open(&s.db_path)
        .expect("store")
        .set_sign_in_needed(
            AccountId(out),
            mailcrane_store::SignInScope::Sending,
            mailcrane_store::SignInMethod::Password,
            1,
        )
        .expect("signed out");
    let id = schedule_in(&s, out, "JMAP out", now() + 3_600);
    pass(&s, out).await;
    assert_eq!(
        mode_and_state(&s, id),
        (ScheduleMode::Device, OutboxState::Queued)
    );
}

#[tokio::test]
async fn a_database_error_while_deciding_still_sends_the_other_mail() {
    // #1938 self-review and review: the decision fails (the store refuses
    // to mark the scheduled one for the device), yet the due message goes
    // out, and the pass still returns the status the app schedules by.
    let s = setup(&[]).await;
    let scheduled = schedule_in(&s, s.account, "Later", now() + 3_600);
    let due = enqueue_with_delay(s.db_path.clone(), draft(&s, "Now"), 0, None).expect("queued");
    rusqlite::Connection::open(&s.db_path)
        .expect("db")
        .execute_batch(
            "CREATE TRIGGER no_device BEFORE UPDATE OF schedule_mode ON outbox \
             WHEN NEW.schedule_mode = 'device' BEGIN SELECT RAISE(ABORT, 'test'); END;",
        )
        .expect("trigger");
    let status = pass(&s, s.account).await;
    assert_eq!(status.remaining, 1);
    assert_eq!(
        status.next_attempt_at,
        Some(stored(&s, scheduled).not_before)
    );
    assert_eq!(s.smtp.sent().await.len(), 1);
    assert_eq!(stored(&s, due).state, OutboxState::Sent);
    assert_eq!(
        mode_and_state(&s, scheduled),
        (ScheduleMode::Pending, OutboxState::Queued)
    );
}

/// Queues a message and leaves it `sending`, as a send this process isn't
/// running left it (a stopped app, or one held by recovery, #1924).
fn left_sending(s: &Setup, subject: &str) -> OutboxId {
    let id = enqueue_draft(&s.db_path, draft(s, subject)).expect("queued");
    Store::open(&s.db_path)
        .expect("store")
        .set_outbox_state(id, OutboxState::Sending)
        .expect("state");
    id
}

/// Whether this process marks nothing of `s`'s database as being sent, nor
/// keeps a hold of it to record (#1978).
fn nothing_in_flight(s: &Setup) -> bool {
    let scope = Store::scope_of(&s.db_path);
    in_flight_set().keys().all(|(other, _)| *other != scope) && !outbox::has_unrecorded(&scope)
}

/// #1932: a message held `sending` (the Sent search got no answer, #1924)
/// keeps the background sender looping: it is counted as left, and the
/// sender looks again in [`outbox::HOLD_RECHECK_SECS`], so recovery checks
/// it again in minutes. Before the fix only queued mail counted, the status
/// said nothing was left, and the sender stopped.
#[tokio::test]
async fn a_held_send_keeps_the_sender_looping() {
    let s = setup(&[]).await;
    let held = left_sending(&s, "Held");
    let before = now();
    let status = send_outbox_with(&s.db_path, &s.secrets, AccountId(s.account), &options(&s))
        .await
        .expect("pass");
    let after = now();
    assert_eq!(status.remaining, 1);
    // #1947 review: said apart from queued mail, so the app checks it again
    // (recovery) and saves Sent copies while only held mail is left.
    assert_eq!(status.held, 1);
    let at = status.next_attempt_at.expect("a time to look again");
    assert!(
        (before + outbox::HOLD_RECHECK_SECS..=after + outbox::HOLD_RECHECK_SECS).contains(&at),
        "{at} not {} from now",
        outbox::HOLD_RECHECK_SECS
    );
    assert_eq!(stored(&s, held.0).state, OutboxState::Sending);
    assert!(
        s.smtp.sent().await.is_empty(),
        "the held message isn't sent"
    );

    // Queued mail due sooner: its time comes first.
    let queued = enqueue_draft(&s.db_path, draft(&s, "Soon")).expect("queued");
    let soon = now() + 60;
    Store::open(&s.db_path)
        .expect("store")
        .outbox_retry_at(queued, 1, soon, "network")
        .expect("retry");
    let status = send_outbox_with(&s.db_path, &s.secrets, AccountId(s.account), &options(&s))
        .await
        .expect("pass");
    assert_eq!(status.remaining, 2);
    assert_eq!(status.held, 1);
    assert_eq!(status.next_attempt_at, Some(soon));
}

/// #1932: a message this process is sending right now is neither counted
/// as left nor touched by recovery, though it is `sending` and not in Sent:
/// recovery queueing it again would send it twice. Here recovery has nothing
/// else to check, so it doesn't even connect. Before the fix it connected
/// (and, with a server, queued the message again).
#[test]
fn recovery_skips_a_message_being_sent() {
    struct Quiet;
    impl crate::sync::CoreEventListener for Quiet {
        fn on_event(&self, _: crate::sync::CoreEvent) {}
    }
    let runtime = tokio::runtime::Runtime::new().expect("runtime");
    let s = runtime.block_on(setup(&[]));
    let id = left_sending(&s, "Going out");
    let mark = InFlight::mark(&Store::scope_of(&s.db_path), id);

    let pending = status_of(&s);
    assert_eq!(pending.remaining, 0);
    assert_eq!(pending.next_attempt_at, None);
    let engine = SyncEngine::new(s.db_path.clone(), std::sync::Arc::new(Quiet));
    assert_eq!(engine.recover_outbox(s.account), Ok(0));
    assert_eq!(stored(&s, id.0).state, OutboxState::Sending);

    // Once its send is over, it is a message left `sending` like any other.
    drop(mark);
    assert_eq!(
        status_of(&s).remaining,
        1,
        "counted again once nothing sends it"
    );
}

fn status_of(s: &Setup) -> OutboxStatus {
    status(&s.db_path, AccountId(s.account)).expect("status")
}

/// #1932: the in-flight mark goes on every way out of both send paths:
/// sent, queued for later, refused for good, and failed before the send
/// (no password). A mark left behind would hide the message from recovery
/// for the life of the process.
#[tokio::test]
async fn the_in_flight_mark_is_cleared_on_every_path() {
    // Sent, from compose and from the background sender.
    let s = setup(&[]).await;
    send_via_outbox_with(&s.db_path, &s.secrets, draft(&s, "Sent"), &options(&s))
        .await
        .expect("sent");
    assert!(nothing_in_flight(&s), "compose: sent");
    enqueue_draft(&s.db_path, draft(&s, "Sent later")).expect("queued");
    send_outbox_with(&s.db_path, &s.secrets, AccountId(s.account), &options(&s))
        .await
        .expect("pass");
    assert!(nothing_in_flight(&s), "sender: sent");
    assert_eq!(s.smtp.sent().await.len(), 2);

    // Queued for later: the server is down.
    s.smtp.set_down(true);
    let result = send_via_outbox_with(&s.db_path, &s.secrets, draft(&s, "Down"), &options(&s))
        .await
        .expect("queued");
    assert!(result.queued);
    assert!(nothing_in_flight(&s), "compose: queued");
    let store = Store::open(&s.db_path).expect("store");
    for m in store.list_outbox(AccountId(s.account)).expect("list") {
        store
            .outbox_retry_at(m.id, 1, 0, "network")
            .expect("due now");
    }
    drop(store);
    send_outbox_with(&s.db_path, &s.secrets, AccountId(s.account), &options(&s))
        .await
        .expect("pass");
    assert!(nothing_in_flight(&s), "sender: queued");

    // Refused for good.
    let s = setup(&[Fault::PermFailure]).await;
    assert!(
        send_via_outbox_with(&s.db_path, &s.secrets, draft(&s, "No"), &options(&s))
            .await
            .is_err()
    );
    assert!(nothing_in_flight(&s), "compose: refused");
    enqueue_draft(&s.db_path, draft(&s, "No later")).expect("queued");
    send_outbox_with(&s.db_path, &s.secrets, AccountId(s.account), &options(&s))
        .await
        .expect("pass");
    assert!(nothing_in_flight(&s), "sender: refused");

    // Failed before the send: no password (`NotPrepared::Recorded`).
    let s = setup(&[]).await;
    let no_password = MemorySecretStore::new();
    assert!(
        send_via_outbox_with(&s.db_path, &no_password, draft(&s, "No pw"), &options(&s))
            .await
            .is_err()
    );
    assert!(nothing_in_flight(&s), "compose: not prepared");
    enqueue_draft(&s.db_path, draft(&s, "No pw later")).expect("queued");
    send_outbox_with(&s.db_path, &no_password, AccountId(s.account), &options(&s))
        .await
        .expect("pass");
    assert!(nothing_in_flight(&s), "sender: not prepared");
    assert!(s.smtp.sent().await.is_empty());
}

/// #1932 self-review: compose and the background sender can both mark one
/// message (only one claims it). The one done first must not clear the
/// mark while the other still sends it.
#[test]
fn a_message_marked_twice_stays_in_flight_until_both_are_done() {
    let dir = tempfile::tempdir().expect("dir");
    let scope = Store::scope_of(dir.path().join("twice.db"));
    let id = OutboxId(7);
    let compose = InFlight::mark(&scope, id);
    let sender = InFlight::mark(&scope, id);
    drop(sender);
    assert!(is_in_flight(&scope, id), "compose still sends it");
    drop(compose);
    assert!(!is_in_flight(&scope, id));
}

#[tokio::test]
async fn an_account_signed_out_for_sending_is_not_asked_to_hold() {
    // #766, #1938 review: no login with the refused password, so no hold;
    // the message waits undecided until the user signs in again.
    let s = setup_with(&[], &[Quirk::FutureRelease]).await;
    Store::open(&s.db_path)
        .expect("store")
        .set_sign_in_needed(
            AccountId(s.account),
            mailcrane_store::SignInScope::Sending,
            mailcrane_store::SignInMethod::Password,
            1,
        )
        .expect("signed out");
    let id = schedule_in(&s, s.account, "Held", now() + 3_600);
    pass(&s, s.account).await;
    assert!(s.smtp.sent().await.is_empty(), "no login, no hold");
    assert_eq!(
        mode_and_state(&s, id),
        (ScheduleMode::Pending, OutboxState::Queued)
    );
}

/// Queues a message of `account` and leaves it `sending`, as a stopped
/// app leaves it.
fn left_sending_in(s: &Setup, account: i64, subject: &str) -> OutboxId {
    let mut d = draft(s, subject);
    d.account_id = account;
    let id = enqueue_draft(&s.db_path, d).expect("queued");
    Store::open(&s.db_path)
        .expect("store")
        .set_outbox_state(id, OutboxState::Sending)
        .expect("state");
    id
}

/// Makes `account`'s protocol unreadable, as a damaged row would be: JMAP
/// with no session URL.
fn corrupt_protocol(s: &Setup, account: i64) {
    rusqlite::Connection::open(&s.db_path)
        .expect("db")
        .execute(
            "UPDATE accounts SET protocol = 'jmap', jmap_session_url = NULL WHERE id = ?1",
            [account],
        )
        .expect("corrupt");
    let store = Store::open(&s.db_path).expect("store");
    assert!(store.account_protocol(AccountId(account)).is_err());
}

/// #1955, #1961: recovery settles a message left `sending` on every
/// account whose protocol it can read (IMAP, JMAP, local), so the status
/// counts it and `outbox_accounts` lists its account, by one rule. Before
/// the fix a JMAP or local one was counted by neither, while the account
/// was still listed: the worker retried it forever.
#[tokio::test]
async fn a_message_left_sending_is_counted_and_listed_by_one_rule() {
    let s = setup(&[]).await;
    let jmap = account_at(&s, Kind::Jmap, refused_port());
    let local = account_at(&s, Kind::Local, 1);
    let unreadable = account_at(&s, Kind::Tls, refused_port());
    let queued_too = account_at(&s, Kind::Tls, refused_port());
    for account in [s.account, jmap, local, unreadable, queued_too] {
        left_sending_in(&s, account, "Left");
    }
    let mut d = draft(&s, "Queued");
    d.account_id = queued_too;
    enqueue_draft(&s.db_path, d).expect("queued");
    corrupt_protocol(&s, unreadable);
    corrupt_protocol(&s, queued_too);

    let counted: Vec<(u32, u32)> = [s.account, jmap, local, unreadable, queued_too]
        .into_iter()
        .map(|a| {
            let st = status(&s.db_path, AccountId(a)).expect("status");
            (st.remaining, st.held)
        })
        .collect();
    assert_eq!(counted, [(1, 1), (1, 1), (1, 1), (0, 0), (1, 0)]);
    // An unreadable account is listed only for its queued message.
    assert_eq!(
        outbox_accounts(s.db_path.clone()).expect("accounts"),
        [s.account, jmap, local, queued_too]
    );
}

/// The JMAP engine for these tests: one JMAP account on `server`, and the
/// lease on the shared password store (bound first, so it drops last).
fn jmap_engine(
    dir: &tempfile::TempDir,
    server: &mailcrane_testkit::FakeJmap,
) -> (
    crate::secrets::SecretStoreLease,
    std::sync::Arc<SyncEngine>,
    String,
    AccountId,
) {
    struct Quiet;
    impl crate::sync::CoreEventListener for Quiet {
        fn on_event(&self, _: crate::sync::CoreEvent) {}
    }
    let path = dir.path().join("j.db").to_string_lossy().into_owned();
    let account = Store::open(&path)
        .expect("store")
        .insert_jmap_account(
            &NewAccount {
                display_name: "Ana".into(),
                email: "ana@example.org".into(),
                imap_host: String::new(),
                imap_port: 0,
                imap_security: Security::Tls,
                smtp_host: String::new(),
                smtp_port: 0,
                smtp_security: Security::Tls,
                username: "ana@example.org".into(),
            },
            &server.base_url(),
        )
        .expect("account");
    let lease = crate::secrets::share_for_test();
    let engine = SyncEngine::new(path.clone(), std::sync::Arc::new(Quiet));
    engine.trust_root_for_test(server.root_cert_der());
    (lease, engine, path, account)
}

fn jmap_runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .expect("runtime")
}

/// A message of `account` in `path`, left `sending`; its Message-ID
/// without angle brackets.
fn jmap_left_sending(path: &str, account: AccountId) -> (OutboxId, String) {
    let id = enqueue_draft(path, draft_of(account.0, "Left")).expect("queued");
    let store = Store::open(path).expect("store");
    store
        .set_outbox_state(id, OutboxState::Sending)
        .expect("state");
    let m = store.get_outbox(id).expect("read").expect("row");
    let bare = m
        .message_id_header
        .trim_matches(|c| c == '<' || c == '>')
        .to_owned();
    (id, bare)
}

/// An email in the fake's Sent mailbox with Message-ID `<message_id>`.
fn sent_copy(message_id: &str) -> mailcrane_testkit::FakeEmail {
    mailcrane_testkit::FakeEmail {
        id: "e-sent".into(),
        mailbox_id: "mb-sent".into(),
        received_at: "2026-11-25T08:00:00Z".into(),
        subject: "Left".into(),
        from: "ana@example.org".into(),
        seen: true,
        raw: format!(
            "From: ana@example.org\r\nTo: bob@example.net\r\nSubject: Left\r\n\
             Message-ID: <{message_id}>\r\n\r\nHi\r\n"
        ),
    }
}

fn row_in(path: &str, id: OutboxId) -> mailcrane_store::OutboxMessage {
    Store::open(path)
        .expect("store")
        .get_outbox(id)
        .expect("read")
        .expect("there")
}

/// #1961: a JMAP send stopped in the middle is settled by the app's
/// recovery against the Sent mailbox: found there, it is sent, with its
/// copy saved. Before the fix recovery went the IMAP way and failed, and
/// the message stayed `sending` for good.
#[test]
fn jmap_recovery_marks_a_message_found_in_sent_as_sent() {
    let runtime = jmap_runtime();
    let server = runtime.block_on(async {
        mailcrane_testkit::FakeJmap::builder()
            .user("ana@example.org", "pw")
            .start()
            .await
            .expect("server")
    });
    let dir = tempfile::tempdir().expect("dir");
    let (_lease, engine, path, account) = jmap_engine(&dir, &server);
    let (found, message_id) = jmap_left_sending(&path, account);
    let (missing, _) = jmap_left_sending(&path, account);
    server.deliver(sent_copy(&message_id));

    assert_eq!(engine.recover_outbox(account.0), Ok(1));
    let m = row_in(&path, found);
    assert_eq!(
        (m.state, m.sent_copy),
        (OutboxState::Sent, mailcrane_store::SentCopy::Saved)
    );
    assert_eq!(row_in(&path, missing).state, OutboxState::Queued);
    let left = status(&path, account).expect("status");
    assert_eq!((left.remaining, left.held), (1, 0));
}

/// #1961, #1924's rule on JMAP: with no answer from the server the message
/// is held, counted, and looked at again within the recheck time; one
/// this process is sending is left alone.
#[test]
fn jmap_recovery_holds_a_message_while_the_server_does_not_answer() {
    let runtime = jmap_runtime();
    let server = runtime.block_on(async {
        mailcrane_testkit::FakeJmap::builder()
            .user("ana@example.org", "pw")
            .start()
            .await
            .expect("server")
    });
    let dir = tempfile::tempdir().expect("dir");
    let (_lease, engine, path, account) = jmap_engine(&dir, &server);
    let (held, _) = jmap_left_sending(&path, account);
    let (going, _) = jmap_left_sending(&path, account);
    let mark = InFlight::mark(&Store::scope_of(&path), going);
    // Mailboxes read while the server still answers.
    assert_eq!(engine.recover_outbox(account.0), Ok(0));
    assert_eq!(row_in(&path, held).state, OutboxState::Queued);
    Store::open(&path)
        .expect("store")
        .set_outbox_state(held, OutboxState::Sending)
        .expect("state");

    server.fail_email_query_with(500);
    let before = now();
    assert!(engine.recover_outbox(account.0).is_err(), "no answer");
    assert_eq!(row_in(&path, held).state, OutboxState::Sending);
    assert_eq!(row_in(&path, going).state, OutboxState::Sending);
    let left = status(&path, account).expect("status");
    assert_eq!((left.remaining, left.held), (1, 1));
    let at = left.next_attempt_at.expect("a time to look again");
    assert!(
        at <= now() + outbox::HOLD_RECHECK_SECS && at >= before,
        "{at}"
    );
    drop(mark);
}

/// #1961: a local account's message left `sending` never left the device:
/// recovery queues it again without connecting, unless this process is
/// sending it, and the next pass fails it with `no_server` as any other.
#[tokio::test]
async fn local_recovery_queues_it_again_without_a_server() {
    struct Quiet;
    impl crate::sync::CoreEventListener for Quiet {
        fn on_event(&self, _: crate::sync::CoreEvent) {}
    }
    let s = setup(&[]).await;
    let local = account_at(&s, Kind::Local, 1);
    let left = left_sending_in(&s, local, "Left");
    let going = left_sending_in(&s, local, "Going");
    let mark = InFlight::mark(&Store::scope_of(&s.db_path), going);
    let engine = SyncEngine::new(s.db_path.clone(), std::sync::Arc::new(Quiet));
    let db_path = s.db_path.clone();
    let recovered = tokio::task::spawn_blocking(move || engine.recover_outbox(local))
        .await
        .expect("joined");
    assert_eq!(recovered, Ok(0));
    let m = stored(&s, left.0);
    assert_eq!((m.state, m.attempts), (OutboxState::Queued, 0));
    assert_eq!(stored(&s, going.0).state, OutboxState::Sending);
    drop(mark);

    send_outbox_with(&db_path, &s.secrets, AccountId(local), &options(&s))
        .await
        .expect("status");
    let m = stored(&s, left.0);
    assert_eq!(
        (m.state, m.last_error.as_deref()),
        (OutboxState::Failed, Some("no_server"))
    );
}

/// #1978: makes the write that records a hold fail `times` times, from a
/// second connection; each failure uses up one row of `fail_held`.
fn fail_held_writes(s: &Setup, times: usize) {
    let db = rusqlite::Connection::open(&s.db_path).expect("db");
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

/// #1978: a hold the server accepted whose record failed on every try is
/// kept from recovery (which would give it to the device, and the message
/// would go out twice), counted as held so the sender comes back soon, and
/// recorded on the next pass without a second hand-over. Kept per database
/// and account. Before the fix recovery queued it for the device.
#[test]
fn an_unrecorded_hold_is_kept_from_recovery_and_recorded_next_pass() {
    struct Quiet;
    impl crate::sync::CoreEventListener for Quiet {
        fn on_event(&self, _: crate::sync::CoreEvent) {}
    }
    let runtime = tokio::runtime::Runtime::new().expect("runtime");
    let s = runtime.block_on(setup_with(
        &[Fault::RejectRecipient("carol@example.com".into())],
        &[Quirk::FutureRelease],
    ));
    let other = runtime.block_on(setup_with(&[], &[Quirk::FutureRelease]));
    let mut held = draft(&s, "Held");
    held.cc = vec!["carol@example.com".into()];
    let id = schedule_message(s.db_path.clone(), held, now() + 3_600).expect("scheduled");
    let elsewhere = schedule_in(&other, other.account, "Held too", now() + 3_600);
    fail_held_writes(&s, 3);
    fail_held_writes(&other, 3);
    runtime.block_on(pass(&other, other.account));
    let status = runtime.block_on(pass(&s, s.account));
    let after = now();
    assert_eq!(runtime.block_on(s.smtp.sent()).len(), 1, "handed over");
    assert_eq!(
        mode_and_state(&s, id),
        (ScheduleMode::Pending, OutboxState::Sending)
    );
    assert!(status.held >= 1, "counted as held");
    let at = status.next_attempt_at.expect("a time to look again");
    assert!(at <= after + outbox::HOLD_RECHECK_SECS, "{at} too late");

    let engine = SyncEngine::new(s.db_path.clone(), std::sync::Arc::new(Quiet));
    assert_eq!(engine.recover_outbox(s.account), Ok(0));
    assert_eq!(
        mode_and_state(&s, id),
        (ScheduleMode::Pending, OutboxState::Sending),
        "not given to the device"
    );

    // The database works again: the next pass records it, once.
    let status = runtime.block_on(pass(&s, s.account));
    let m = stored(&s, id);
    assert_eq!(
        (m.schedule_mode, m.state),
        (ScheduleMode::Server, OutboxState::Sent)
    );
    assert_eq!(m.rejected, ["carol@example.com"], "kept from the hand-over");
    assert_eq!((status.remaining, status.held), (0, 0));
    assert_eq!(runtime.block_on(s.smtp.sent()).len(), 1, "never twice");
    assert!(nothing_in_flight(&s), "forgotten once recorded");

    // The other database's hold is its own: still waiting, then recorded
    // by its own pass.
    let scope = Store::scope_of(&other.db_path);
    assert!(outbox::is_unrecorded(&scope, OutboxId(elsewhere)));
    runtime.block_on(pass(&other, other.account));
    assert_eq!(
        mode_and_state(&other, elsewhere),
        (ScheduleMode::Server, OutboxState::Sent)
    );
    assert!(!outbox::is_unrecorded(&scope, OutboxId(elsewhere)));
    assert_eq!(runtime.block_on(other.smtp.sent()).len(), 1);
}

/// #1978: an unrecorded hold whose message was deleted before the retry is
/// forgotten, and nothing is written.
#[tokio::test]
async fn an_unrecorded_hold_whose_message_is_gone_is_forgotten() {
    let s = setup_with(&[], &[Quirk::FutureRelease]).await;
    let id = schedule_in(&s, s.account, "Gone", now() + 3_600);
    fail_held_writes(&s, 3);
    pass(&s, s.account).await;
    let scope = Store::scope_of(&s.db_path);
    assert!(outbox::is_unrecorded(&scope, OutboxId(id)));
    rusqlite::Connection::open(&s.db_path)
        .expect("db")
        .execute("DELETE FROM outbox WHERE id = ?1", [id])
        .expect("deleted");
    let status = pass(&s, s.account).await;
    assert!(!outbox::is_unrecorded(&scope, OutboxId(id)), "forgotten");
    assert!(nothing_in_flight(&s));
    assert_eq!((status.remaining, status.held), (0, 0));
    assert!(Store::open(&s.db_path)
        .expect("store")
        .get_outbox(OutboxId(id))
        .expect("read")
        .is_none());
    assert_eq!(s.smtp.sent().await.len(), 1);
}

/// #1996: makes the write that records a device send the server accepted
/// fail `times` times, from a second connection; each failure uses up one
/// row of `fail_sent`.
fn fail_sent_writes(s: &Setup, times: usize) {
    let db = rusqlite::Connection::open(&s.db_path).expect("db");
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

/// #1996: a send the server accepted whose record failed on every try is
/// kept from recovery (which would queue it again, and it would go out
/// twice), counted as held so the sender comes back soon, and recorded on
/// the next pass with the refused recipients and the time it went. Before
/// the fix recovery queued it again.
#[test]
fn an_unrecorded_send_is_kept_from_recovery_and_recorded_next_pass() {
    struct Quiet;
    impl crate::sync::CoreEventListener for Quiet {
        fn on_event(&self, _: crate::sync::CoreEvent) {}
    }
    let runtime = tokio::runtime::Runtime::new().expect("runtime");
    let s = runtime.block_on(setup(&[Fault::RejectRecipient("carol@example.com".into())]));
    let mut message = draft(&s, "Accepted");
    message.cc = vec!["carol@example.com".into()];
    let id = enqueue_draft(&s.db_path, message).expect("queued");
    fail_sent_writes(&s, 3);
    let before = now();
    let first = runtime.block_on(send_outbox_with(
        &s.db_path,
        &s.secrets,
        AccountId(s.account),
        &options(&s),
    ));
    let after = now();
    assert!(first.is_err(), "the store error");
    assert_eq!(runtime.block_on(s.smtp.sent()).len(), 1, "sent");
    assert_eq!(stored(&s, id.0).state, OutboxState::Sending);
    let status = status_of(&s);
    assert_eq!((status.remaining, status.held), (1, 1), "counted as held");

    let engine = SyncEngine::new(s.db_path.clone(), std::sync::Arc::new(Quiet));
    assert_eq!(engine.recover_outbox(s.account), Ok(0));
    assert_eq!(
        stored(&s, id.0).state,
        OutboxState::Sending,
        "not queued again"
    );

    // The database works again: the next pass records it, once.
    let status = runtime
        .block_on(send_outbox_with(
            &s.db_path,
            &s.secrets,
            AccountId(s.account),
            &options(&s),
        ))
        .expect("pass");
    let m = stored(&s, id.0);
    assert_eq!(m.state, OutboxState::Sent);
    assert_eq!(m.rejected, ["carol@example.com"], "kept from the send");
    let at = m.sent_at.expect("sent at");
    assert!((before..=after).contains(&at), "the time it went");
    assert_eq!((status.remaining, status.held), (0, 0));
    assert_eq!(runtime.block_on(s.smtp.sent()).len(), 1, "never twice");
    assert!(nothing_in_flight(&s), "forgotten once recorded");
}

/// #1996: Send from compose that the server accepted but the store couldn't
/// record says sent, not an error, so compose doesn't keep the draft to
/// send again; the background pass records it, once.
#[tokio::test]
async fn compose_send_accepted_but_unrecorded_says_sent() {
    let s = setup(&[]).await;
    fail_sent_writes(&s, 3);
    let result = send_via_outbox_with(&s.db_path, &s.secrets, draft(&s, "Now"), &options(&s))
        .await
        .expect("sent");
    assert_eq!(
        result,
        SendResult {
            rejected: vec![],
            queued: false,
            partly_failed: false,
            queued_reason: None,
        }
    );
    assert!(!nothing_in_flight(&s), "kept to record");
    send_outbox_with(&s.db_path, &s.secrets, AccountId(s.account), &options(&s))
        .await
        .expect("pass");
    assert!(nothing_in_flight(&s), "recorded");
    assert_eq!(s.smtp.sent().await.len(), 1, "never twice");
}

/// #1996: the appended copies are kept per database.
#[test]
fn appended_copies_are_kept_per_database() {
    use outbox::CopiesAppended;
    let one = Appended {
        scope: "test-1996-a",
    };
    let other = Appended {
        scope: "test-1996-b",
    };
    one.remember(OutboxId(7));
    assert_eq!(one.ids(), [OutboxId(7)]);
    assert!(other.ids().is_empty());
    other.forget(OutboxId(7));
    assert_eq!(one.ids(), [OutboxId(7)]);
    one.forget(OutboxId(7));
    assert!(one.ids().is_empty());
}
