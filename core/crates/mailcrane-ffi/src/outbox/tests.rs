use super::*;
use mailcrane_core::secrets::{Secret, SecretKey};
use mailcrane_store::{NewAccount, Security};
use mailcrane_testkit::{FakeSmtp, Fault, MemorySecretStore};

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
    let mut builder = FakeSmtp::builder();
    for f in faults {
        builder = builder.fault(f.clone());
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
    ComposeDraft {
        security: Default::default(),
        priority: Default::default(),
        account_id: s.account,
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
            partly_failed: false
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
    let socket = tokio::net::TcpSocket::new_v4().expect("socket");
    socket
        .bind(std::net::SocketAddr::from(([127, 0, 0, 1], 0)))
        .expect("bind");
    let port = socket.local_addr().expect("addr").port();
    std::mem::forget(socket);
    port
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
