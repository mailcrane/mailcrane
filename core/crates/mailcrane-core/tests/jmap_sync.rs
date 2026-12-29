//! Syncing a JMAP account into the store (M3-04), against the fake server.

#![allow(clippy::expect_used)] // test helpers may panic

use mailcrane_core::events::NoListener;
use mailcrane_core::sync::{JmapSyncer, SyncConfig};
use mailcrane_jmap::{Auth, ClientConfig};
use mailcrane_store::{AccountId, FolderId, FolderRole, NewAccount, Security, Store, VirtualRole};
use mailcrane_testkit::{FakeEmail, FakeJmap, Quirk};
use proptest::prelude::*;
use std::time::Duration;

/// Only a hang guard: a busy machine (a Gradle build, disk or memory
/// pressure) can stall the fake servers for seconds, and a short limit
/// would fail the test for that alone (#409, as in #362).
const HANG_GUARD: Duration = Duration::from_secs(60);

fn email(id: &str, mailbox: &str, at: &str, seen: bool) -> FakeEmail {
    FakeEmail {
        id: id.into(),
        mailbox_id: mailbox.into(),
        received_at: at.into(),
        subject: format!("Subject {id}"),
        from: "ana@example.org".into(),
        seen,
        raw: format!("From: ana@example.org\r\nSubject: Subject {id}\r\n\r\nBody {id}\r\n"),
    }
}

struct Setup {
    server: FakeJmap,
    store: Store,
    account: AccountId,
    config: ClientConfig,
}

async fn setup() -> Setup {
    setup_with(Store::open_in_memory().expect("store")).await
}

/// [`setup`] with `store`.
async fn setup_with(store: Store) -> Setup {
    setup_faulted(store, &[]).await
}

/// [`setup_with`] on a server with `faults`.
async fn setup_faulted(store: Store, faults: &[mailcrane_testkit::Fault]) -> Setup {
    let mut builder = FakeJmap::builder()
        .email(email("m1", "mb-inbox", "2026-11-20T08:00:00Z", true))
        .email(email("m2", "mb-inbox", "2026-11-25T08:00:00Z", false))
        .email(email("s1", "mb-sent", "2026-11-24T08:00:00Z", true));
    for fault in faults {
        builder = builder.fault(fault.clone());
    }
    let server = builder.start().await.expect("server");
    let account = store
        .insert_jmap_account(
            &NewAccount {
                display_name: "Alice".into(),
                // The fake server's identity, so sending finds it.
                email: "alice@example.org".into(),
                imap_host: String::new(),
                imap_port: 0,
                imap_security: Security::Tls,
                smtp_host: String::new(),
                smtp_port: 0,
                smtp_security: Security::Tls,
                username: "alice@example.org".into(),
            },
            &server.base_url(),
        )
        .expect("account");
    let config = ClientConfig {
        timeout: HANG_GUARD,
        extra_roots: vec![server.root_cert_der().to_vec()],
    };
    Setup {
        server,
        store,
        account,
        config,
    }
}

/// A [`Setup`] on `server`, with a new store.
async fn setup_with_server(server: FakeJmap) -> Setup {
    let store = Store::open_in_memory().expect("store");
    let account = store
        .insert_jmap_account(
            &NewAccount {
                display_name: "Alice".into(),
                email: "alice@example.org".into(),
                imap_host: String::new(),
                imap_port: 0,
                imap_security: Security::Tls,
                smtp_host: String::new(),
                smtp_port: 0,
                smtp_security: Security::Tls,
                username: "alice@example.org".into(),
            },
            &server.base_url(),
        )
        .expect("account");
    let config = ClientConfig {
        timeout: HANG_GUARD,
        extra_roots: vec![server.root_cert_der().to_vec()],
    };
    Setup {
        server,
        store,
        account,
        config,
    }
}

async fn syncer<'a>(s: &'a Setup) -> JmapSyncer<'a> {
    syncer_with(s, &NoListener).await
}

/// A syncer whose events go to `listener`.
async fn syncer_with<'a>(
    s: &'a Setup,
    listener: &'a dyn mailcrane_core::events::EventListener,
) -> JmapSyncer<'a> {
    JmapSyncer::connect(
        &s.store,
        listener,
        s.account,
        &s.server.base_url(),
        Auth::Bearer("token".into()),
        s.config.clone(),
        SyncConfig::default(),
    )
    .await
    .expect("connect")
}

fn subjects(store: &Store, folder: FolderId) -> Vec<String> {
    let mut v: Vec<String> = store
        .list_messages(folder, 100, 0)
        .expect("list")
        .into_iter()
        .map(|m| m.details.subject)
        .collect();
    v.sort();
    v
}

#[tokio::test]
async fn mailboxes_become_folders_and_the_inbox_fills_newest_first() {
    let s = setup().await;
    let mut j = syncer(&s).await;
    let inbox = j
        .refresh_mailboxes()
        .await
        .expect("mailboxes")
        .expect("an inbox");
    let folders = s.store.list_folders(s.account).expect("folders");
    assert!(folders
        .iter()
        .any(|f| f.id == inbox && f.details.role == Some(FolderRole::Inbox)));
    assert!(folders
        .iter()
        .any(|f| f.details.role == Some(FolderRole::Sent)));

    assert_eq!(j.sync_folder(inbox).await.expect("sync"), 2);
    assert_eq!(subjects(&s.store, inbox), ["Subject m1", "Subject m2"]);
    // Flags come from keywords.
    let seen: Vec<bool> = s
        .store
        .list_messages(inbox, 10, 0)
        .expect("list")
        .into_iter()
        .map(|m| m.details.flags.seen)
        .collect();
    assert!(seen.contains(&true) && seen.contains(&false));
    // A second sync with nothing new changes nothing.
    assert_eq!(j.sync_folder(inbox).await.expect("again"), 0);
    // Refreshing the mailboxes keeps the folder and its sync state.
    assert_eq!(j.refresh_mailboxes().await.expect("refresh"), Some(inbox));
    assert_eq!(s.store.count_folder_messages(inbox).expect("count"), 2);
}

#[tokio::test]
async fn changes_add_update_and_remove_messages() {
    let s = setup().await;
    let mut j = syncer(&s).await;
    let inbox = j
        .refresh_mailboxes()
        .await
        .expect("mailboxes")
        .expect("inbox");
    j.sync_folder(inbox).await.expect("first sync");

    // New mail arrives.
    s.server
        .deliver(email("m9", "mb-inbox", "2026-11-25T09:00:00Z", false));
    j.sync_folder(inbox).await.expect("sync");
    assert_eq!(
        subjects(&s.store, inbox),
        ["Subject m1", "Subject m2", "Subject m9"]
    );

    // Read elsewhere: m9 gets $seen through Email/set on the server.
    let session = mailcrane_jmap::discover(
        &s.server.base_url(),
        &Auth::Bearer("token".into()),
        &s.config,
    )
    .await
    .expect("session");
    mailcrane_jmap::apply(
        &session,
        &Auth::Bearer("token".into()),
        &s.config,
        &["m9".to_string()],
        &mailcrane_jmap::EmailAction::Keyword {
            keyword: "$seen".into(),
            on: true,
        },
    )
    .await
    .expect("set seen");
    j.sync_folder(inbox).await.expect("sync after read");
    let m9 = s
        .store
        .list_messages(inbox, 10, 0)
        .expect("list")
        .into_iter()
        .find(|m| m.details.subject == "Subject m9")
        .expect("m9");
    assert!(m9.details.flags.seen, "the flag change arrived");

    // Deleted elsewhere.
    mailcrane_jmap::apply(
        &session,
        &Auth::Bearer("token".into()),
        &s.config,
        &["m1".to_string()],
        &mailcrane_jmap::EmailAction::Destroy,
    )
    .await
    .expect("destroy");
    j.sync_folder(inbox).await.expect("sync after delete");
    assert_eq!(subjects(&s.store, inbox), ["Subject m2", "Subject m9"]);
}

#[tokio::test]
async fn cannot_calculate_changes_starts_over() {
    let s = setup().await;
    let mut j = syncer(&s).await;
    let inbox = j
        .refresh_mailboxes()
        .await
        .expect("mailboxes")
        .expect("inbox");
    j.sync_folder(inbox).await.expect("first sync");
    // A state the server never gave out (as after a server-side reset).
    s.store
        .set_jmap_state(s.account, "Email", "bogus")
        .expect("state");
    j.sync_folder(inbox).await.expect("sync starts over");
    assert_eq!(subjects(&s.store, inbox), ["Subject m1", "Subject m2"]);
    let state = s.store.jmap_state(s.account, "Email").expect("state");
    assert_ne!(state.as_deref(), Some("bogus"));
}

#[tokio::test]
async fn bodies_are_downloaded_once() {
    let s = setup().await;
    let mut j = syncer(&s).await;
    let inbox = j
        .refresh_mailboxes()
        .await
        .expect("mailboxes")
        .expect("inbox");
    j.sync_folder(inbox).await.expect("sync");
    let message = s.store.list_messages(inbox, 1, 0).expect("list")[0].id;
    j.fetch_body(message).await.expect("body");
    let body = s.store.get_body(message).expect("read").expect("stored");
    assert!(String::from_utf8_lossy(&body).contains("Body m"));
    // Already there: no second download.
    let before = s.server.requests().await.len();
    j.fetch_body(message).await.expect("again");
    assert_eq!(s.server.requests().await.len(), before);
}

#[tokio::test]
async fn a_refused_message_download_is_that_message_not_the_account() {
    // #814: a 403 on one blob is DownloadRefused for that message, never AccountRefused,
    // and the account keeps syncing.
    let s = setup().await;
    let mut j = syncer(&s).await;
    let inbox = j
        .refresh_mailboxes()
        .await
        .expect("mailboxes")
        .expect("inbox");
    j.sync_folder(inbox).await.expect("sync");
    s.server.refuse_download("blob-m1");
    s.server.refuse_download("blob-m2");
    let message = s.store.list_messages(inbox, 1, 0).expect("list")[0].id;
    let err = j.fetch_body(message).await.expect_err("refused");
    assert_eq!(
        err.kind(),
        mailcrane_core::events::SyncErrorKind::DownloadRefused
    );
    j.sync_folder(inbox).await.expect("the account still syncs");
}

#[tokio::test]
async fn a_missing_download_alone_doesnt_remove_the_email() {
    // #1026: a 404 on the body (a lagging replica) is MessageGone for the open, but the row stays, and the
    // folder's sync keeps it while Email/changes still lists the email unchanged. Only the change feed removes rows.
    let s = setup().await;
    let mut j = syncer(&s).await;
    let inbox = j
        .refresh_mailboxes()
        .await
        .expect("mailboxes")
        .expect("inbox");
    j.sync_folder(inbox).await.expect("sync");
    s.server.lose_blob("blob-m1");
    s.server.lose_blob("blob-m2");
    let before = s.store.list_messages(inbox, 10, 0).expect("list").len();
    let message = s.store.list_messages(inbox, 1, 0).expect("list")[0].id;
    let err = j.fetch_body(message).await.expect_err("gone");
    assert_eq!(
        err.kind(),
        mailcrane_core::events::SyncErrorKind::MessageGone
    );
    assert!(
        s.store.get_message_header(message).expect("read").is_some(),
        "no write on open"
    );
    j.sync_folder(inbox).await.expect("sync");
    assert!(
        s.store.get_message_header(message).expect("read").is_some(),
        "still listed by the server"
    );
    assert_eq!(
        s.store.list_messages(inbox, 10, 0).expect("list").len(),
        before
    );
}

#[tokio::test]
async fn prefetch_stops_after_a_few_refused_downloads_and_reports_once() {
    // #886 review: a server refusing every download stops the batch after three,
    // reported once, instead of one request per message every run.
    use mailcrane_core::sync::prefetch::Candidate;
    let s = setup().await;
    let mut j = syncer(&s).await;
    let inbox = j
        .refresh_mailboxes()
        .await
        .expect("mailboxes")
        .expect("inbox");
    j.sync_folder(inbox).await.expect("sync");
    s.server.refuse_download("blob-m1");
    s.server.refuse_download("blob-m2");
    let ids: Vec<_> = s
        .store
        .list_messages(inbox, 10, 0)
        .expect("list")
        .into_iter()
        .map(|m| m.id)
        .collect();
    assert_eq!(ids.len(), 2);
    let batch: Vec<Candidate> = [ids[0], ids[1], ids[0], ids[1]]
        .into_iter()
        .map(|id| Candidate { id, uid: 0 })
        .collect();
    let downloads =
        |paths: Vec<String>| paths.iter().filter(|p| p.starts_with("/download/")).count();
    let before = downloads(
        s.server
            .requests()
            .await
            .into_iter()
            .map(|r| r.path)
            .collect(),
    );
    let err = j
        .prefetch_batch(&batch, u32::MAX)
        .await
        .expect_err("stopped");
    assert_eq!(
        err.kind(),
        mailcrane_core::events::SyncErrorKind::DownloadRefused
    );
    let after = downloads(
        s.server
            .requests()
            .await
            .into_iter()
            .map(|r| r.path)
            .collect(),
    );
    assert_eq!(after - before, 3, "stopped after three refusals");
}

#[tokio::test]
async fn a_refused_upload_fails_that_send_not_the_account() {
    // #814: an upload 403 is a permanent refusal of this message, not "sign in" or "account refused".
    use mailcrane_core::compose::{send, ComposeDraft, SendError, SendOptions};
    use mailcrane_core::secrets::{Secret, SecretKey, SecretStore};
    use mailcrane_testkit::MemorySecretStore;
    let s = setup().await;
    s.server.refuse_uploads();
    let secrets = MemorySecretStore::new();
    secrets
        .put(
            &SecretKey::account_password(s.account.0),
            &Secret::from_string("pw".into()),
        )
        .expect("password");
    let draft = ComposeDraft {
        security: Default::default(),
        priority: Default::default(),
        request_read_receipt: false,
        keep_photo_details: false,
        account_id: s.account,
        to: vec!["bob@example.net".into()],
        cc: vec![],
        bcc: vec![],
        subject: "Hi".into(),
        body_text: "Hi\n".into(),
        in_reply_to: None,
        references: vec![],
        attachments: Vec::new(),
        forward_attachments_of: None,
        forward_excluded: Vec::new(),
        rich: None,
        identity: None,
    };
    let options = SendOptions {
        timeout: HANG_GUARD,
        extra_root_certs: vec![s.server.root_cert_der().to_vec()],
    };
    let result = send(&s.store, &secrets, &draft, &options).await;
    assert_eq!(result.err(), Some(SendError::Refused { temporary: false }));
    assert!(s.server.submissions().is_empty(), "nothing was submitted");
}

#[tokio::test]
async fn queued_actions_reach_the_server() {
    use mailcrane_core::actions::{apply_action, Action};
    let s = setup().await;
    let mut j = syncer(&s).await;
    let inbox = j
        .refresh_mailboxes()
        .await
        .expect("mailboxes")
        .expect("inbox");
    j.sync_folder(inbox).await.expect("sync");
    let m2 = s
        .store
        .list_messages(inbox, 10, 0)
        .expect("list")
        .into_iter()
        .find(|m| m.details.subject == "Subject m2")
        .expect("m2")
        .id;
    apply_action(&s.store, &[m2], Action::MarkRead, 0, &NoListener).expect("mark read");
    let report = j.replay_actions(0).await.expect("replay");
    assert_eq!((report.done, report.failed, report.remaining), (1, 0, 0));
    assert!(s
        .server
        .email_keywords("m2")
        .expect("m2 on server")
        .contains(&"$seen".to_string()));

    // Delete moves it to Trash on the server.
    apply_action(&s.store, &[m2], Action::Delete, 0, &NoListener).expect("delete");
    let report = j.replay_actions(0).await.expect("replay");
    assert_eq!(report.done, 1);
    assert_eq!(
        s.server.email_mailboxes("m2").expect("still on server"),
        vec!["mb-trash".to_string()]
    );
}

#[tokio::test]
async fn sending_submits_and_files_the_message_in_sent() {
    use mailcrane_core::compose::{send, ComposeDraft, SendOptions};
    use mailcrane_core::secrets::{Secret, SecretKey, SecretStore};
    use mailcrane_testkit::MemorySecretStore;
    let s = setup().await;
    let secrets = MemorySecretStore::new();
    secrets
        .put(
            &SecretKey::account_password(s.account.0),
            &Secret::from_string("pw".into()),
        )
        .expect("password");
    let draft = ComposeDraft {
        security: Default::default(),
        priority: Default::default(),
        request_read_receipt: false,
        keep_photo_details: false,
        account_id: s.account,
        to: vec!["Bob Example <bob@example.net>".into()],
        cc: vec![],
        bcc: vec!["dan@example.org".into()],
        subject: "Over JMAP".into(),
        body_text: "Hello Bob\n".into(),
        in_reply_to: None,
        references: vec![],
        attachments: Vec::new(),
        forward_attachments_of: None,
        forward_excluded: Vec::new(),
        rich: None,
        identity: None,
    };
    let options = SendOptions {
        timeout: HANG_GUARD,
        extra_root_certs: vec![s.server.root_cert_der().to_vec()],
    };
    send(&s.store, &secrets, &draft, &options)
        .await
        .expect("sent");
    let submissions = s.server.submissions();
    assert_eq!(submissions.len(), 1);
    let sub = &submissions[0];
    assert_eq!(sub.mail_from, "alice@example.org");
    // Bcc is in the envelope, never in the message.
    assert!(sub.rcpt_to.contains(&"dan@example.org".to_string()));
    assert!(sub.rcpt_to.contains(&"bob@example.net".to_string()));
    let raw = s
        .server
        .email_raw(&sub.email_id)
        .expect("the message on the server");
    assert!(!String::from_utf8_lossy(&raw)
        .to_ascii_lowercase()
        .contains("bcc:"));
    assert_eq!(
        s.server.email_mailboxes(&sub.email_id).expect("filed"),
        vec!["mb-sent".to_string()]
    );
}

#[tokio::test]
async fn a_sender_without_an_identity_is_refused_clearly() {
    use mailcrane_core::compose::{send, ComposeDraft, SendError, SendOptions};
    use mailcrane_core::secrets::{Secret, SecretKey, SecretStore};
    use mailcrane_testkit::MemorySecretStore;
    let s = setup().await;
    // An account whose address the server has no identity for.
    let other = s
        .store
        .insert_jmap_account(
            &NewAccount {
                display_name: "Someone".into(),
                email: "someone@example.net".into(),
                imap_host: String::new(),
                imap_port: 0,
                imap_security: Security::Tls,
                smtp_host: String::new(),
                smtp_port: 0,
                smtp_security: Security::Tls,
                username: "someone@example.net".into(),
            },
            &s.server.base_url(),
        )
        .expect("account");
    let secrets = MemorySecretStore::new();
    secrets
        .put(
            &SecretKey::account_password(other.0),
            &Secret::from_string("pw".into()),
        )
        .expect("password");
    let draft = ComposeDraft {
        security: Default::default(),
        priority: Default::default(),
        request_read_receipt: false,
        keep_photo_details: false,
        account_id: other,
        to: vec!["bob@example.net".into()],
        cc: vec![],
        bcc: vec![],
        subject: "Hi".into(),
        body_text: "Hi\n".into(),
        in_reply_to: None,
        references: vec![],
        attachments: Vec::new(),
        forward_attachments_of: None,
        forward_excluded: Vec::new(),
        rich: None,
        identity: None,
    };
    let options = SendOptions {
        timeout: HANG_GUARD,
        extra_root_certs: vec![s.server.root_cert_der().to_vec()],
    };
    let result = send(&s.store, &secrets, &draft, &options).await;
    assert!(
        matches!(result, Err(SendError::InvalidSender)),
        "{result:?}"
    );
    assert!(s.server.submissions().is_empty(), "nothing was submitted");
}

#[tokio::test]
async fn a_partly_refused_move_keeps_the_refused_message_where_it_was() {
    use mailcrane_core::actions::{apply_action, Action};
    let s = setup().await;
    let mut j = syncer(&s).await;
    let inbox = j
        .refresh_mailboxes()
        .await
        .expect("mailboxes")
        .expect("inbox");
    j.sync_folder(inbox).await.expect("sync");
    let ids: Vec<_> = s
        .store
        .list_messages(inbox, 10, 0)
        .expect("list")
        .into_iter()
        .map(|m| (m.details.subject.clone(), m.id))
        .collect();
    let id_of = |subject: &str| {
        ids.iter()
            .find(|(s, _)| s == subject)
            .map(|(_, id)| *id)
            .expect("message")
    };
    // The server won't let m1 be changed.
    s.server.refuse_changes("m1");
    apply_action(
        &s.store,
        &[id_of("Subject m1"), id_of("Subject m2")],
        Action::Delete,
        0,
        &NoListener,
    )
    .expect("delete both");
    let report = j.replay_actions(0).await.expect("replay");
    assert_eq!((report.done, report.failed, report.remaining), (1, 1, 0));
    // m2 moved to Trash on the server; m1 stayed in the inbox there and here.
    assert_eq!(
        s.server.email_mailboxes("m2").expect("m2"),
        vec!["mb-trash".to_string()]
    );
    assert_eq!(
        s.server.email_mailboxes("m1").expect("m1"),
        vec!["mb-inbox".to_string()]
    );
    let left = subjects(&s.store, inbox);
    assert_eq!(
        left,
        ["Subject m1"],
        "the refused message is still local, in the inbox"
    );
}

#[tokio::test]
async fn a_partly_refused_flag_change_is_undone_for_the_refused_message() {
    use mailcrane_core::actions::{apply_action, Action};
    let s = setup().await;
    let mut j = syncer(&s).await;
    let inbox = j
        .refresh_mailboxes()
        .await
        .expect("mailboxes")
        .expect("inbox");
    j.sync_folder(inbox).await.expect("sync");
    let all: Vec<_> = s.store.list_messages(inbox, 10, 0).expect("list");
    s.server.refuse_changes("m2");
    let both: Vec<_> = all.iter().map(|m| m.id).collect();
    apply_action(&s.store, &both, Action::Flag, 0, &NoListener).expect("flag both");
    j.replay_actions(0).await.expect("replay");
    for m in s.store.list_messages(inbox, 10, 0).expect("list") {
        let flagged_on_server = m.details.subject == "Subject m1";
        assert_eq!(
            m.details.flags.flagged, flagged_on_server,
            "{}",
            m.details.subject
        );
    }
}

/// Alice's JMAP account on `server`, with her password stored.
struct Sender {
    server: FakeJmap,
    store: Store,
    account: AccountId,
    secrets: mailcrane_testkit::MemorySecretStore,
}

/// A fake server with only `mailboxes` (id, role; empty for the default
/// Inbox, Drafts, Sent and Trash) and `faults`, and Alice's account on it.
async fn sender(mailboxes: &[(&str, &str)], faults: &[mailcrane_testkit::Fault]) -> Sender {
    use mailcrane_core::secrets::{Secret, SecretKey, SecretStore};
    let mut builder = FakeJmap::builder();
    for (id, role) in mailboxes {
        builder = builder.mailbox(id, id, Some(role), None);
    }
    for fault in faults {
        builder = builder.fault(fault.clone());
    }
    let server = builder.start().await.expect("server");
    let store = Store::open_in_memory().expect("store");
    let account = store
        .insert_jmap_account(
            &NewAccount {
                display_name: "Alice".into(),
                email: "alice@example.org".into(),
                imap_host: String::new(),
                imap_port: 0,
                imap_security: Security::Tls,
                smtp_host: String::new(),
                smtp_port: 0,
                smtp_security: Security::Tls,
                username: "alice@example.org".into(),
            },
            &server.base_url(),
        )
        .expect("account");
    let secrets = mailcrane_testkit::MemorySecretStore::new();
    secrets
        .put(
            &SecretKey::account_password(account.0),
            &Secret::from_string("pw".into()),
        )
        .expect("password");
    Sender {
        server,
        store,
        account,
        secrets,
    }
}

impl Sender {
    fn draft(&self, subject: &str) -> mailcrane_core::compose::ComposeDraft {
        mailcrane_core::compose::ComposeDraft {
            security: Default::default(),
            priority: Default::default(),
            request_read_receipt: false,
            keep_photo_details: false,
            account_id: self.account,
            to: vec!["bob@example.net".into()],
            cc: vec![],
            bcc: vec![],
            subject: subject.into(),
            body_text: "Hello Bob
"
            .into(),
            in_reply_to: None,
            references: vec![],
            attachments: Vec::new(),
            forward_attachments_of: None,
            forward_excluded: Vec::new(),
            rich: None,
            identity: None,
        }
    }
    fn options(&self) -> mailcrane_core::compose::SendOptions {
        mailcrane_core::compose::SendOptions {
            timeout: HANG_GUARD,
            extra_root_certs: vec![self.server.root_cert_der().to_vec()],
        }
    }
    /// Sends queued message `id` through the outbox at time `now`.
    async fn send_queued(
        &self,
        id: mailcrane_store::OutboxId,
        now: i64,
    ) -> mailcrane_core::outbox::SendOutcome {
        mailcrane_core::outbox::send_one(&self.store, &self.secrets, id, &self.options(), now)
            .await
            .expect("store")
            .expect("was queued")
    }
    fn outbox(&self, id: mailcrane_store::OutboxId) -> mailcrane_store::OutboxMessage {
        self.store
            .get_outbox(id)
            .expect("read")
            .expect("still in the outbox")
    }
}

/// Sends one message from Alice over a fake server with only `mailboxes`
/// (id, role), and returns the server.
async fn send_with_mailboxes(mailboxes: &[(&str, &str)]) -> FakeJmap {
    let s = sender(mailboxes, &[]).await;
    mailcrane_core::compose::send(
        &s.store,
        &s.secrets,
        &s.draft("No Sent mailbox"),
        &s.options(),
    )
    .await
    .expect("sent without a Sent mailbox");
    s.server
}

#[tokio::test]
async fn sending_works_without_a_sent_mailbox() {
    // RFC 8621 doesn't require a `sent` role (#276).
    let server = send_with_mailboxes(&[("mb-inbox", "inbox"), ("mb-drafts", "drafts")]).await;
    let submissions = server.submissions();
    assert_eq!(submissions.len(), 1, "submitted exactly once");
    assert_eq!(submissions[0].rcpt_to, vec!["bob@example.net".to_string()]);
    // The imported copy was destroyed on success: nothing is left in Drafts
    // looking like an unsent draft.
    assert_eq!(server.email_mailboxes(&submissions[0].email_id), None);
    assert!(server.emails_in("mb-drafts").is_empty());
    assert_eq!(server.email_count(), 0);
}

#[tokio::test]
async fn sending_works_with_neither_drafts_nor_sent() {
    let server = send_with_mailboxes(&[("mb-inbox", "inbox")]).await;
    assert_eq!(server.submissions().len(), 1, "submitted exactly once");
    assert_eq!(server.email_count(), 0, "the temporary copy is gone");
}

const NOW: i64 = 1_790_000_000;

#[tokio::test]
async fn a_refused_submission_leaves_no_copy_and_the_retry_sends_once() {
    // #277: the import succeeds, the submission is refused; then the
    // outbox retry is accepted.
    use mailcrane_core::outbox::{enqueue, retry, SendOutcome};
    use mailcrane_store::{OutboxState, SentCopy};
    let s = sender(&[], &[mailcrane_testkit::Fault::RefuseSubmissions(1)]).await;
    let id = enqueue(&s.store, &s.draft("Refused once"), 0, NOW).expect("queued");

    let first = s.send_queued(id, NOW).await;
    assert!(matches!(first, SendOutcome::Failed { .. }), "{first:?}");
    assert_eq!(s.outbox(id).state, OutboxState::Failed);
    assert!(s.server.submissions().is_empty());
    // The imported copy was destroyed again: the mailbox is unchanged.
    assert!(
        s.server.emails_in("mb-drafts").is_empty(),
        "no copy in Drafts"
    );
    assert_eq!(s.server.email_count(), 0);

    retry(&s.store, id, NOW + 10).expect("retried");
    let second = s.send_queued(id, NOW + 10).await;
    assert!(matches!(second, SendOutcome::Sent { .. }), "{second:?}");
    let submissions = s.server.submissions();
    assert_eq!(submissions.len(), 1, "exactly one submission");
    assert!(
        s.server.emails_in("mb-drafts").is_empty(),
        "no leftover copies"
    );
    assert_eq!(
        s.server.emails_in("mb-sent"),
        vec![submissions[0].email_id.clone()],
        "one copy, in Sent"
    );
    assert_eq!(s.outbox(id).sent_copy, SentCopy::Saved);
}

#[tokio::test]
async fn without_a_sent_mailbox_the_outbox_keeps_no_copy() {
    // Review nit on #286: the server kept no Sent copy, so the outbox must
    // not record one as saved.
    use mailcrane_core::outbox::{enqueue, SendOutcome};
    use mailcrane_store::SentCopy;
    let s = sender(&[("mb-inbox", "inbox"), ("mb-drafts", "drafts")], &[]).await;
    let id = enqueue(&s.store, &s.draft("No Sent"), 0, NOW).expect("queued");
    let outcome = s.send_queued(id, NOW).await;
    assert!(matches!(outcome, SendOutcome::Sent { .. }), "{outcome:?}");
    assert_eq!(s.outbox(id).sent_copy, SentCopy::Skipped);
}

/// #448: an email the server leaves out of its Email/set reply (in neither
/// `updated` nor `notUpdated`, against RFC 8620 §5.3) is unconfirmed. The
/// replay fetches its state and applies it, whichever way the server went.
#[tokio::test]
async fn an_email_left_out_of_the_set_reply_is_reconciled() {
    use mailcrane_core::actions::{apply_action, Action};
    for applied in [false, true] {
        let s = setup().await;
        let mut j = syncer(&s).await;
        let inbox = j
            .refresh_mailboxes()
            .await
            .expect("mailboxes")
            .expect("inbox");
        j.sync_folder(inbox).await.expect("sync");
        s.server.omit_from_set_reply("m2", applied);
        let both: Vec<_> = s
            .store
            .list_messages(inbox, 10, 0)
            .expect("list")
            .iter()
            .map(|m| m.id)
            .collect();
        apply_action(&s.store, &both, Action::Flag, 0, &NoListener).expect("flag both");
        let report = j.replay_actions(0).await.expect("replay");
        assert_eq!((report.done, report.remaining), (1, 0), "applied={applied}");
        for m in s.store.list_messages(inbox, 10, 0).expect("list") {
            let flagged_on_server = m.details.subject == "Subject m1" || applied;
            assert_eq!(
                m.details.flags.flagged, flagged_on_server,
                "applied={applied}: {} matches the server",
                m.details.subject
            );
        }
    }
}

/// The same for a delete (a move to Trash): left out and not applied, the
/// email is back in the Inbox locally; applied, it's gone from it.
#[tokio::test]
async fn a_delete_left_out_of_the_set_reply_is_reconciled() {
    use mailcrane_core::actions::{apply_action, Action};
    for applied in [false, true] {
        let s = setup().await;
        let mut j = syncer(&s).await;
        let inbox = j
            .refresh_mailboxes()
            .await
            .expect("mailboxes")
            .expect("inbox");
        j.sync_folder(inbox).await.expect("sync");
        s.server.omit_from_set_reply("m2", applied);
        let ids: Vec<_> = s
            .store
            .list_messages(inbox, 10, 0)
            .expect("list")
            .into_iter()
            .filter(|m| m.details.subject == "Subject m1" || m.details.subject == "Subject m2")
            .map(|m| m.id)
            .collect();
        apply_action(&s.store, &ids, Action::Delete, 0, &NoListener).expect("delete both");
        j.replay_actions(0).await.expect("replay");
        let on_server = s.server.email_mailboxes("m2").expect("m2");
        let left = subjects(&s.store, inbox);
        assert_eq!(
            left.contains(&"Subject m2".to_string()),
            on_server == vec!["mb-inbox".to_string()],
            "applied={applied}: local Inbox {left:?} vs server {on_server:?}"
        );
        assert!(
            !left.contains(&"Subject m1".to_string()),
            "applied={applied}"
        );
    }
}

/// Records every event, for the tests that check what the user is told.
#[derive(Default)]
struct Events(std::sync::Mutex<Vec<mailcrane_core::events::CoreEvent>>);

impl mailcrane_core::events::EventListener for Events {
    fn on_event(&self, event: mailcrane_core::events::CoreEvent) {
        if let Ok(mut events) = self.0.lock() {
            events.push(event);
        }
    }
}

impl Events {
    /// The message ids of every `ActionFailed` event so far.
    fn failed_ids(&self) -> Vec<mailcrane_store::MessageId> {
        self.0
            .lock()
            .expect("lock")
            .iter()
            .filter_map(|e| match e {
                mailcrane_core::events::CoreEvent::ActionFailed { message_ids, .. } => {
                    Some(message_ids.clone())
                }
                _ => None,
            })
            .flatten()
            .collect()
    }
}

/// #451 review: a change the server left out of its reply and didn't
/// carry out is a refusal the user hears about: `ActionFailed` for that
/// message, counted once in the report. Carried out, nothing is reported.
#[tokio::test]
async fn an_unapplied_omission_is_reported_as_failed() {
    use mailcrane_core::actions::{apply_action, Action};
    for applied in [false, true] {
        let s = setup().await;
        let events = Events::default();
        let mut j = syncer_with(&s, &events).await;
        let inbox = j
            .refresh_mailboxes()
            .await
            .expect("mailboxes")
            .expect("inbox");
        j.sync_folder(inbox).await.expect("sync");
        let all = s.store.list_messages(inbox, 10, 0).expect("list");
        let m2 = all
            .iter()
            .find(|m| m.details.subject == "Subject m2")
            .map(|m| m.id)
            .expect("m2");
        s.server.omit_from_set_reply("m2", applied);
        let ids: Vec<_> = all.iter().map(|m| m.id).collect();
        apply_action(&s.store, &ids, Action::Flag, 0, &NoListener).expect("flag");
        let report = j.replay_actions(0).await.expect("replay");
        if applied {
            assert_eq!(report.failed, 0, "nothing to report");
            assert!(events.failed_ids().is_empty(), "no ActionFailed");
        } else {
            assert_eq!(report.failed, 1, "the op counts as failed once");
            assert_eq!(
                events.failed_ids(),
                vec![m2],
                "the user hears about m2 only"
            );
        }
    }
}

/// #451 review: the follow-up Email/get is split to the server's
/// `maxObjectsInGet` (RFC 8620 §2). With a limit of 1 and two emails left
/// out, both are confirmed; one oversized call would be refused, and the
/// changes the server did make would be undone and reported as failed.
#[tokio::test]
async fn the_reconcile_fetch_respects_max_objects_in_get() {
    use mailcrane_core::actions::{apply_action, Action};
    let s = setup().await;
    s.server.set_max_objects_in_get(1);
    let mut j = syncer(&s).await;
    let inbox = j
        .refresh_mailboxes()
        .await
        .expect("mailboxes")
        .expect("inbox");
    j.sync_folder(inbox).await.expect("sync");
    let all = s.store.list_messages(inbox, 10, 0).expect("list");
    for m in &all {
        let email = m.details.subject.trim_start_matches("Subject ").to_owned();
        s.server.omit_from_set_reply(&email, true);
    }
    assert!(all.len() >= 2, "needs two emails to split");
    let ids: Vec<_> = all.iter().map(|m| m.id).collect();
    apply_action(&s.store, &ids, Action::Flag, 0, &NoListener).expect("flag");
    let report = j.replay_actions(0).await.expect("replay");
    assert_eq!((report.done, report.failed), (1, 0));
    for m in s.store.list_messages(inbox, 10, 0).expect("list") {
        assert!(
            m.details.flags.flagged,
            "{} stays flagged",
            m.details.subject
        );
    }
}

/// #451 review: reconciling one op leaves alone an email that a later
/// queued op changes, so the later op's local result survives until its
/// own replay settles it (here m2 marked read, queued after a flag the
/// server left out and didn't apply).
#[tokio::test]
async fn the_reconcile_keeps_a_later_queued_change() {
    use mailcrane_core::actions::{apply_action, Action};
    let s = setup().await;
    let mut j = syncer(&s).await;
    let inbox = j
        .refresh_mailboxes()
        .await
        .expect("mailboxes")
        .expect("inbox");
    j.sync_folder(inbox).await.expect("sync");
    let m2 = s
        .store
        .list_messages(inbox, 10, 0)
        .expect("list")
        .into_iter()
        .find(|m| m.details.subject == "Subject m2")
        .map(|m| m.id)
        .expect("m2");
    s.server.omit_from_set_reply("m2", false);
    apply_action(&s.store, &[m2], Action::Flag, 0, &NoListener).expect("flag");
    // Queued after, and not due yet in this replay.
    apply_action(&s.store, &[m2], Action::MarkRead, 1_000, &NoListener).expect("read");
    j.replay_actions(0).await.expect("replay");
    let after = s
        .store
        .list_messages(inbox, 10, 0)
        .expect("list")
        .into_iter()
        .find(|m| m.id == m2)
        .expect("m2 still listed");
    assert!(after.details.flags.seen, "the queued mark-read survives");
    assert_eq!(
        s.store.pending_ops(s.account).expect("ops").len(),
        1,
        "it's still queued"
    );
}

/// #451, lead: an omitted email with a later queued op is never counted
/// done by this op while unconfirmed (#448 again). Not applied, this op's
/// flag is undone for it and the user is told, while the later op's local
/// mark-read stays. Applied, the flag is confirmed and nothing is reported.
#[tokio::test]
async fn an_omission_with_a_later_op_is_confirmed_or_undone() {
    use mailcrane_core::actions::{apply_action, Action};
    for applied in [false, true] {
        let s = setup().await;
        let events = Events::default();
        let mut j = syncer_with(&s, &events).await;
        let inbox = j
            .refresh_mailboxes()
            .await
            .expect("mailboxes")
            .expect("inbox");
        j.sync_folder(inbox).await.expect("sync");
        let m2 = s
            .store
            .list_messages(inbox, 10, 0)
            .expect("list")
            .into_iter()
            .find(|m| m.details.subject == "Subject m2")
            .map(|m| m.id)
            .expect("m2");
        s.server.omit_from_set_reply("m2", applied);
        apply_action(&s.store, &[m2], Action::Flag, 0, &NoListener).expect("flag");
        apply_action(&s.store, &[m2], Action::MarkRead, 1_000, &NoListener).expect("read");
        let report = j.replay_actions(0).await.expect("replay");
        let after = s
            .store
            .list_messages(inbox, 10, 0)
            .expect("list")
            .into_iter()
            .find(|m| m.id == m2)
            .expect("m2 still listed");
        assert_eq!(
            after.details.flags.flagged, applied,
            "applied={applied}: local flag matches the server"
        );
        assert!(
            after.details.flags.seen,
            "applied={applied}: the queued mark-read survives"
        );
        if applied {
            assert_eq!(report.failed, 0, "confirmed");
            assert!(events.failed_ids().is_empty());
        } else {
            assert_eq!(report.failed, 1, "undone, not done");
            assert_eq!(events.failed_ids(), vec![m2], "the user hears about m2");
        }
    }
}

/// #451 review: an unconfirmed email is detached from its op, with its
/// local change undone, before the op is completed. So completing the op
/// (which deletes a delete's hidden rows) can't take the email with it,
/// and a local failure between the steps leaves it shown, never lost.
#[tokio::test]
async fn a_detached_email_survives_completing_its_op() {
    use mailcrane_core::actions::{apply_action, Action};
    let s = setup().await;
    let mut j = syncer(&s).await;
    let inbox = j
        .refresh_mailboxes()
        .await
        .expect("mailboxes")
        .expect("inbox");
    j.sync_folder(inbox).await.expect("sync");
    let m2 = s
        .store
        .list_messages(inbox, 10, 0)
        .expect("list")
        .into_iter()
        .find(|m| m.details.subject == "Subject m2")
        .map(|m| m.id)
        .expect("m2");
    apply_action(&s.store, &[m2], Action::Delete, 0, &NoListener).expect("delete");
    assert!(!subjects(&s.store, inbox).contains(&"Subject m2".to_string()));
    let op = s.store.pending_ops(s.account).expect("ops")[0].id;
    // The first step of the reconcile, then completing the op, as a replay
    // interrupted before applying the server's state would leave it.
    s.store.fail_op_messages(op, &[m2]).expect("detach");
    s.store.complete_op(op, true).expect("complete");
    assert!(
        subjects(&s.store, inbox).contains(&"Subject m2".to_string()),
        "m2 is back in the Inbox, not deleted with the op"
    );
}

#[tokio::test]
async fn a_flagged_mailbox_is_virtual_and_an_important_one_ordinary() {
    // #461: RFC 8621 mailbox roles come from the same IANA registry as the
    // IMAP attributes, so "flagged" is a virtual folder, as `\Flagged` is on
    // IMAP: no folder role, so nothing moves, archives or deletes into it.
    // "important" (RFC 8457 §3) may be a real folder; IMAP counts it only on
    // Gmail, which has no JMAP, so it stays ordinary (#482 review).
    let server = FakeJmap::builder()
        .mailbox("mb-inbox", "Inbox", Some("inbox"), None)
        .mailbox("mb-flagged", "Starred", Some("flagged"), None)
        .mailbox("mb-important", "Important", Some("important"), None)
        .mailbox("mb-work", "Work", None, None)
        .start()
        .await
        .expect("server");
    let store = Store::open_in_memory().expect("store");
    let account = store
        .insert_jmap_account(
            &NewAccount {
                display_name: "Alice".into(),
                email: "alice@example.org".into(),
                imap_host: String::new(),
                imap_port: 0,
                imap_security: Security::Tls,
                smtp_host: String::new(),
                smtp_port: 0,
                smtp_security: Security::Tls,
                username: "alice@example.org".into(),
            },
            &server.base_url(),
        )
        .expect("account");
    let config = ClientConfig {
        timeout: Duration::from_secs(5),
        extra_roots: vec![server.root_cert_der().to_vec()],
    };
    let s = Setup {
        server,
        store,
        account,
        config,
    };
    let mut j = syncer(&s).await;
    j.refresh_mailboxes().await.expect("mailboxes");
    let folders = s.store.list_folders(s.account).expect("folders");
    let by_name = |name: &str| {
        folders
            .iter()
            .find(|f| f.details.display_name == name)
            .expect("mailbox stored")
            .details
            .clone()
    };
    let starred = by_name("Starred");
    assert_eq!(starred.virtual_role, Some(VirtualRole::Starred));
    assert_eq!(starred.role, None);
    let important = by_name("Important");
    assert_eq!(important.virtual_role, None, "an ordinary folder");
    assert_eq!(important.role, None);
    assert_eq!(by_name("Work").virtual_role, None);
    assert_eq!(by_name("Inbox").role, Some(FolderRole::Inbox));
}

/// #541: after `cannotCalculateChanges` every folder is forgotten, and the
/// changes queued there are dropped and reported: they were keyed by the
/// rows the refill reuses for other emails.
#[tokio::test]
async fn cannot_calculate_changes_drops_and_reports_queued_actions() {
    use mailcrane_core::actions::{apply_action, Action};
    use mailcrane_core::events::{CoreEvent, SyncErrorKind};
    let s = setup().await;
    let events = Events::default();
    let mut j = syncer_with(&s, &events).await;
    let inbox = j
        .refresh_mailboxes()
        .await
        .expect("mailboxes")
        .expect("inbox");
    j.sync_folder(inbox).await.expect("first sync");
    let m2 = s
        .store
        .list_messages(inbox, 10, 0)
        .expect("list")
        .into_iter()
        .find(|m| m.details.subject == "Subject m2")
        .map(|m| m.id)
        .expect("m2");
    apply_action(&s.store, &[m2], Action::MarkRead, 0, &NoListener).expect("mark read");
    assert_eq!(s.store.count_pending_ops(s.account).expect("count"), 1);
    s.store
        .set_jmap_state(s.account, "Email", "bogus")
        .expect("state");
    j.sync_folder(inbox).await.expect("sync starts over");
    assert_eq!(s.store.count_pending_ops(s.account).expect("count"), 0);
    let reported = events.0.lock().expect("lock").iter().any(|e| {
        matches!(
            e,
            CoreEvent::ActionFailed {
                message_ids,
                reason: SyncErrorKind::FolderReset,
                ..
            } if message_ids == &[m2]
        )
    });
    assert!(reported, "the user hears the change was dropped");
}

/// #541: a row the replay finds holding another email now (row ids are
/// reused, with a new UID) is skipped, and completing the action leaves it
/// alone: #503's checks of folder and UID guard it.
#[tokio::test]
async fn a_reused_row_is_left_alone_by_the_action() {
    use mailcrane_core::actions::{apply_action, Action};
    // Row ids were reused before migration 0027 (#631): on a file, the next
    // row is made to take the deleted id again, as such a database would.
    let dir = tempfile::tempdir().expect("dir");
    let path = dir.path().join("m.db");
    let s = setup_with(Store::open(&path).expect("store")).await;
    let events = Events::default();
    let mut j = syncer_with(&s, &events).await;
    let inbox = j
        .refresh_mailboxes()
        .await
        .expect("mailboxes")
        .expect("inbox");
    j.sync_folder(inbox).await.expect("sync");
    // The newest row, so a new row takes its id once it's deleted.
    let row = s
        .store
        .list_messages(inbox, 10, 0)
        .expect("list")
        .into_iter()
        .map(|m| m.id)
        .max_by_key(|id| id.0)
        .expect("a row");
    apply_action(&s.store, &[row], Action::Delete, 0, &NoListener).expect("delete");
    // The row goes (as a sync that saw the email leave would delete it), and
    // a new email takes its id.
    s.store.delete_message_rows(&[row]).expect("delete row");
    rusqlite::Connection::open(&path)
        .expect("open")
        .execute(
            "UPDATE sqlite_sequence SET seq = (SELECT coalesce(max(id), 0) FROM messages)              WHERE name = 'messages'",
            [],
        )
        .expect("forget deleted ids");
    s.server
        .deliver(email("m9", "mb-inbox", "2026-11-26T08:00:00Z", false));
    j.sync_folder(inbox).await.expect("sync the new email");
    let reused = s
        .store
        .list_messages(inbox, 10, 0)
        .expect("list")
        .into_iter()
        .find(|m| m.details.subject == "Subject m9")
        .map(|m| m.id)
        .expect("m9");
    assert_eq!(reused, row, "the id was reused");

    j.replay_actions(0).await.expect("replay");
    assert_eq!(s.store.count_pending_ops(s.account).expect("count"), 0);
    assert!(
        subjects(&s.store, inbox).contains(&"Subject m9".to_string()),
        "the new email is still there"
    );
    assert!(events.failed_ids().is_empty(), "nothing failed");
}

/// Another client's `Email/set` of `keyword` on `id`.
async fn elsewhere(s: &Setup, id: &str, keyword: &str, on: bool) {
    let auth = Auth::Bearer("token".into());
    let session = mailcrane_jmap::discover(&s.server.base_url(), &auth, &s.config)
        .await
        .expect("session");
    mailcrane_jmap::apply(
        &session,
        &auth,
        &s.config,
        &[id.to_string()],
        &mailcrane_jmap::EmailAction::Keyword {
            keyword: keyword.into(),
            on,
        },
    )
    .await
    .expect("set elsewhere");
}

/// (seen, flagged) of the row with `subject`.
fn seen_flagged(store: &Store, folder: FolderId, subject: &str) -> (bool, bool) {
    store
        .list_messages(folder, 10, 0)
        .expect("list")
        .into_iter()
        .find(|m| m.details.subject == subject)
        .map(|m| (m.details.flags.seen, m.details.flags.flagged))
        .expect("row")
}

/// #659 review, finding 1 (#632 on JMAP): flagged on another device while a
/// local mark-read is queued, then the mark-read is undone. The flag change
/// was held back, so the Email state stayed before it, and the sync after
/// the Undo brings it: it isn't lost.
#[tokio::test]
async fn a_change_held_back_for_an_undone_action_still_arrives() {
    use mailcrane_core::actions::{apply_action, undo, Action};
    let s = setup().await;
    let mut j = syncer(&s).await;
    let inbox = j
        .refresh_mailboxes()
        .await
        .expect("mailboxes")
        .expect("inbox");
    j.sync_folder(inbox).await.expect("sync");
    let m2 = s
        .store
        .list_messages(inbox, 10, 0)
        .expect("list")
        .into_iter()
        .find(|m| m.details.subject == "Subject m2")
        .expect("m2")
        .id;
    apply_action(&s.store, &[m2], Action::MarkRead, 0, &NoListener).expect("mark read");
    elsewhere(&s, "m2", "$flagged", true).await;
    j.sync_folder(inbox).await.expect("sync while queued");
    assert_eq!(
        seen_flagged(&s.store, inbox, "Subject m2"),
        (true, false),
        "the queued mark-read wins for now"
    );
    assert!(undo(&s.store, m2, &NoListener).expect("undo"));
    j.sync_folder(inbox).await.expect("sync after undo");
    assert_eq!(
        seen_flagged(&s.store, inbox, "Subject m2"),
        (false, true),
        "the server's state, flag included"
    );
}

/// A step of the JMAP oracle.
#[derive(Debug, Clone)]
enum Step {
    /// A local action on m1 or m2 (index), `Action` by index.
    Local(usize, usize),
    Undo,
    Replay,
    /// #655: Undo of the newest action lands while a replay runs, after this
    /// many yields.
    UndoDuringReplay(u8),
    /// Another client sets or clears a keyword on m1 or m2.
    Elsewhere(usize, usize, bool),
    Sync,
}

const IDS: [&str; 2] = ["m1", "m2"];
const SUBJECTS: [&str; 2] = ["Subject m1", "Subject m2"];
const KEYWORDS: [&str; 2] = ["$seen", "$flagged"];

fn step() -> impl Strategy<Value = Step> {
    prop_oneof![
        3 => (0..2usize, 0..4usize).prop_map(|(m, a)| Step::Local(m, a)),
        1 => Just(Step::Undo),
        2 => Just(Step::Replay),
        1 => (0u8..24).prop_map(Step::UndoDuringReplay),
        3 => (0..2usize, 0..2usize, any::<bool>()).prop_map(|(m, k, on)| Step::Elsewhere(m, k, on)),
        2 => Just(Step::Sync),
    ]
}

async fn run_held(steps: &[Step]) -> Result<(), String> {
    use mailcrane_core::actions::{apply_action, undo, Action};
    const ACTIONS: [Action; 4] = [
        Action::MarkRead,
        Action::MarkUnread,
        Action::Flag,
        Action::Unflag,
    ];
    let s = setup().await;
    let mut j = syncer(&s).await;
    let inbox = j
        .refresh_mailboxes()
        .await
        .expect("mailboxes")
        .expect("inbox");
    j.sync_folder(inbox).await.expect("sync");
    let id_of = |subject: &str| {
        s.store
            .list_messages(inbox, 10, 0)
            .expect("list")
            .into_iter()
            .find(|m| m.details.subject == subject)
            .map(|m| m.id)
    };
    let mut acted = Vec::new();
    for step in steps {
        match step {
            Step::Local(m, a) => {
                if let Some(id) = id_of(SUBJECTS[*m]) {
                    if apply_action(&s.store, &[id], ACTIONS[*a], 0, &NoListener).is_ok() {
                        acted.push(id);
                    }
                }
            }
            Step::Undo => {
                if let Some(id) = acted.pop() {
                    let _ = undo(&s.store, id, &NoListener);
                }
            }
            Step::Replay => {
                j.replay_actions(0).await.expect("replay");
            }
            Step::UndoDuringReplay(yields) => {
                let id = acted.pop();
                let replaying = j.replay_actions(0);
                let undoing = async {
                    for _ in 0..*yields {
                        tokio::task::yield_now().await;
                    }
                    if let Some(id) = id {
                        let _ = undo(&s.store, id, &NoListener);
                    }
                };
                let (replayed, ()) = tokio::join!(replaying, undoing);
                replayed.expect("replay");
            }
            Step::Elsewhere(m, k, on) => elsewhere(&s, IDS[*m], KEYWORDS[*k], *on).await,
            Step::Sync => {
                j.sync_folder(inbox).await.expect("sync");
            }
        }
    }
    for _ in 0..4 {
        if s.store.pending_ops(s.account).expect("ops").is_empty() {
            break;
        }
        j.replay_actions(0).await.expect("replay");
    }
    if !s.store.pending_ops(s.account).expect("ops").is_empty() {
        return Err("still queued after replays".into());
    }
    j.sync_folder(inbox).await.expect("sync");
    for (m, subject) in SUBJECTS.iter().enumerate() {
        let keywords = s.server.email_keywords(IDS[m]).unwrap_or_default();
        let server = (
            keywords.iter().any(|k| k == "$seen"),
            keywords.iter().any(|k| k == "$flagged"),
        );
        let stored = seen_flagged(&s.store, inbox, subject);
        if stored != server {
            return Err(format!("{subject}: stored {stored:?}, server {server:?}"));
        }
    }
    Ok(())
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(16))]

    /// #659 review's oracle on JMAP: whatever the interleaving of local
    /// actions, undo, replay, other clients' changes and syncs, once nothing
    /// is queued and one more sync runs, the store's flags equal the server's.
    #[test]
    fn held_back_changes_are_never_lost_on_jmap(steps in prop::collection::vec(step(), 1..20)) {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .expect("runtime");
        let outcome = runtime.block_on(run_held(&steps));
        prop_assert!(outcome.is_ok(), "{:?} after {:?}", outcome, steps);
    }
}

/// #659 oracle (CI's case): read elsewhere, then marked read here (queued),
/// a sync, then the mark-read is undone. The server's read agreed with the
/// row, but the Undo put the row back to unread, so the change must still
/// be asked for again.
#[tokio::test]
async fn an_agreeing_change_is_still_asked_for_again_after_an_undo() {
    use mailcrane_core::actions::{apply_action, undo, Action};
    let s = setup().await;
    let mut j = syncer(&s).await;
    let inbox = j
        .refresh_mailboxes()
        .await
        .expect("mailboxes")
        .expect("inbox");
    j.sync_folder(inbox).await.expect("sync");
    let m2 = s
        .store
        .list_messages(inbox, 10, 0)
        .expect("list")
        .into_iter()
        .find(|m| m.details.subject == "Subject m2")
        .expect("m2")
        .id;
    elsewhere(&s, "m2", "$seen", true).await;
    apply_action(&s.store, &[m2], Action::MarkRead, 0, &NoListener).expect("mark read");
    j.sync_folder(inbox).await.expect("sync while queued");
    assert!(undo(&s.store, m2, &NoListener).expect("undo"));
    j.sync_folder(inbox).await.expect("sync after undo");
    assert_eq!(
        seen_flagged(&s.store, inbox, "Subject m2"),
        (true, false),
        "read, as on the server"
    );
}

/// #708 on JMAP: a change held back past the limit lets the Email state move
/// on, and once the action is gone the owed `Email/get` brings the server's
/// keywords back.
#[tokio::test]
async fn a_change_held_past_the_limit_is_owed_and_paid_once_the_action_is_gone() {
    use mailcrane_core::actions::{apply_action, undo, Action};
    let s = setup().await;
    let mut j = syncer(&s).await;
    let inbox = j
        .refresh_mailboxes()
        .await
        .expect("mailboxes")
        .expect("inbox");
    j.sync_folder(inbox).await.expect("sync");
    let m2 = s
        .store
        .list_messages(inbox, 10, 0)
        .expect("list")
        .into_iter()
        .find(|m| m.details.subject == "Subject m2")
        .expect("m2")
        .id;
    apply_action(&s.store, &[m2], Action::MarkRead, 0, &NoListener).expect("mark read");
    elsewhere(&s, "m2", "$flagged", true).await;
    j.sync_folder(inbox).await.expect("first held sync");
    let held_at = s.store.jmap_state(s.account, "Email").expect("state");
    // One more than incremental::HOLD_SYNCS (10).
    for _ in 0..10 {
        j.sync_folder(inbox).await.expect("held sync");
    }
    assert_ne!(
        s.store.jmap_state(s.account, "Email").expect("state"),
        held_at,
        "the Email state moved on"
    );
    assert!(undo(&s.store, m2, &NoListener).expect("undo"));
    j.sync_folder(inbox).await.expect("sync after undo");
    assert_eq!(
        seen_flagged(&s.store, inbox, "Subject m2"),
        (false, true),
        "the owed re-read brought the flag"
    );
}

/// #655 on JMAP: an Undo that lands while `Email/set` is on its way (the
/// fake holds it until the test has called `undo`) is too late, and the
/// delete still reaches the server. Before, the op still looked untried, so
/// Undo put the message back here while the server moved it to Trash.
#[tokio::test]
async fn an_undo_while_the_change_is_being_sent_is_too_late() {
    use mailcrane_core::actions::{apply_action, undo, Action};
    let hold = mailcrane_testkit::Hold::new();
    let s = setup_faulted(
        Store::open_in_memory().expect("store"),
        &[mailcrane_testkit::Fault::HoldOnce {
            text: "Email/set".into(),
            hold: hold.clone(),
        }],
    )
    .await;
    let mut j = syncer(&s).await;
    let inbox = j
        .refresh_mailboxes()
        .await
        .expect("mailboxes")
        .expect("inbox");
    j.sync_folder(inbox).await.expect("sync");
    let m2 = s
        .store
        .list_messages(inbox, 10, 0)
        .expect("list")
        .into_iter()
        .find(|m| m.details.subject == "Subject m2")
        .expect("m2")
        .id;
    apply_action(&s.store, &[m2], Action::Delete, 0, &NoListener).expect("delete");
    let replaying = j.replay_actions(0);
    let undoing = async {
        // A guard: a command text that no longer matches fails here, not by hanging.
        tokio::time::timeout(std::time::Duration::from_secs(30), hold.reached())
            .await
            .expect("the server reached the held command");
        let undone = undo(&s.store, m2, &NoListener).expect("runs");
        hold.release();
        undone
    };
    let (report, undone) = tokio::join!(replaying, undoing);
    assert!(!undone, "too late: the server is changing it");
    assert_eq!(report.expect("replay").done, 1);
    assert!(
        !subjects(&s.store, inbox).contains(&"Subject m2".to_string()),
        "stays deleted here"
    );
    assert_eq!(
        s.server.email_mailboxes("m2").expect("still on server"),
        vec!["mb-trash".to_string()]
    );
}

#[tokio::test]
async fn a_stored_session_url_with_userinfo_or_a_query_still_takes_a_new_password() {
    // #2560 self-review: setup now refuses a session URL with a user name or
    // password, but one stored before that (restored from an old backup, say)
    // must not stop the account from taking a new password.
    let server = FakeJmap::builder()
        .user("alice@example.org", "new-s3cret")
        .start()
        .await
        .expect("server");
    // #2570 review: nor one stored with a query or a fragment, which setup
    // now refuses too. Such a URL names the session resource by its path,
    // since a bare host with a query is not taken for `/.well-known/jmap`.
    for stored in [
        server.base_url().replacen("https://", "https://old:pw@", 1),
        format!("{}/jmap/session?access_token=old#frag", server.base_url()),
    ] {
        assert_ne!(stored, server.base_url());
        a_stored_session_url_takes_a_new_password(&server, &stored).await;
    }
}

async fn a_stored_session_url_takes_a_new_password(server: &FakeJmap, stored: &str) {
    use mailcrane_core::account::setup::SetupOptions;
    use mailcrane_core::account::stored::update_password;
    use mailcrane_core::secrets::Secret;
    use mailcrane_testkit::MemorySecretStore;
    let store = Store::open_in_memory().expect("store");
    let account = store
        .insert_jmap_account(
            &NewAccount {
                display_name: "Alice".into(),
                email: "alice@example.org".into(),
                imap_host: String::new(),
                imap_port: 0,
                imap_security: Security::Tls,
                smtp_host: String::new(),
                smtp_port: 0,
                smtp_security: Security::Tls,
                username: "alice@example.org".into(),
            },
            stored,
        )
        .expect("account");
    let secrets = MemorySecretStore::new();
    let options = SetupOptions {
        timeout: HANG_GUARD,
        extra_root_certs: vec![server.root_cert_der().to_vec()],
    };
    let updated = update_password(
        &store,
        &secrets,
        account,
        &Secret::from_string("new-s3cret".into()),
        &options,
    )
    .await;
    assert!(updated.is_ok(), "{stored}: {updated:?}");
}

/// #2577: a URL saved before #2570 with a token in its query (and one in its
/// fragment) is read without the token: the server is never sent it, and the
/// other parameter goes through byte for byte. A server that rejects the
/// credentials on the cleaned URL answers 401, which the password check
/// reports as a rejected password, the same as for any account; one that
/// accepts it is not marked.
#[tokio::test]
async fn a_saved_token_in_the_session_url_is_never_sent() {
    use mailcrane_core::account::setup::{AddAccountError, Protocol, SetupOptions};
    use mailcrane_core::account::stored::update_password;
    use mailcrane_core::secrets::Secret;
    use mailcrane_testkit::MemorySecretStore;
    let server = FakeJmap::builder()
        .user("alice@example.org", "new-s3cret")
        .start()
        .await
        .expect("server");
    let stored = format!(
        "{}/jmap/session?account=1&access_token=old-tok&Token=t2#api_key=frag",
        server.base_url()
    );
    let store = Store::open_in_memory().expect("store");
    let account = store
        .insert_jmap_account(
            &NewAccount {
                display_name: "Alice".into(),
                email: "alice@example.org".into(),
                imap_host: String::new(),
                imap_port: 0,
                imap_security: Security::Tls,
                smtp_host: String::new(),
                smtp_port: 0,
                smtp_security: Security::Tls,
                username: "alice@example.org".into(),
            },
            &stored,
        )
        .expect("account");
    let secrets = MemorySecretStore::new();
    let options = SetupOptions {
        timeout: HANG_GUARD,
        extra_root_certs: vec![server.root_cert_der().to_vec()],
    };
    let wrong = update_password(
        &store,
        &secrets,
        account,
        &Secret::from_string("old-guess".into()),
        &options,
    )
    .await;
    assert!(
        matches!(
            wrong,
            Err(AddAccountError::AuthFailed {
                server: Protocol::Imap
            })
        ),
        "{wrong:?}"
    );
    let right = update_password(
        &store,
        &secrets,
        account,
        &Secret::from_string("new-s3cret".into()),
        &options,
    )
    .await;
    assert!(right.is_ok(), "{right:?}");
    let sent = server.requests().await;
    assert!(!sent.is_empty());
    for request in &sent {
        // The literal text the server saw: no token, the other parameter
        // as stored.
        assert!(
            request.query.is_empty() || request.query == "account=1",
            "{request:?}"
        );
    }
    assert!(sent.iter().any(|r| r.query == "account=1"), "{sent:?}");
}

#[tokio::test]
async fn a_jmap_password_account_updates_its_password_against_its_own_server() {
    // #766 part 3: a JMAP account has no IMAP or SMTP server, so the new password is
    // checked against its saved session URL; a wrong one keeps the old one and the sign-out.
    use mailcrane_core::account::setup::{AddAccountError, Protocol, SetupOptions};
    use mailcrane_core::account::stored::update_password;
    use mailcrane_core::secrets::{Secret, SecretKey, SecretStore};
    use mailcrane_testkit::MemorySecretStore;
    let server = FakeJmap::builder()
        .user("alice@example.org", "new-s3cret")
        .start()
        .await
        .expect("server");
    let store = Store::open_in_memory().expect("store");
    let account = store
        .insert_jmap_account(
            &NewAccount {
                display_name: "Alice".into(),
                email: "alice@example.org".into(),
                imap_host: String::new(),
                imap_port: 0,
                imap_security: Security::Tls,
                smtp_host: String::new(),
                smtp_port: 0,
                smtp_security: Security::Tls,
                username: "alice@example.org".into(),
            },
            &server.base_url(),
        )
        .expect("account");
    store
        .set_sign_in_needed(
            account,
            mailcrane_store::SignInScope::Receiving,
            mailcrane_store::SignInMethod::Password,
            1,
        )
        .expect("signed out");
    let secrets = MemorySecretStore::new();
    let options = SetupOptions {
        timeout: HANG_GUARD,
        extra_root_certs: vec![server.root_cert_der().to_vec()],
    };

    let wrong = update_password(
        &store,
        &secrets,
        account,
        &Secret::from_string("old-guess".into()),
        &options,
    )
    .await;
    assert!(
        matches!(
            wrong,
            Err(AddAccountError::AuthFailed {
                server: Protocol::Imap
            })
        ),
        "{wrong:?}"
    );
    assert!(!store.sign_in_needed(account).expect("read").is_empty());

    update_password(
        &store,
        &secrets,
        account,
        &Secret::from_string("new-s3cret".into()),
        &options,
    )
    .await
    .expect("updated");
    assert!(store.sign_in_needed(account).expect("read").is_empty());
    let saved = secrets
        .get(&SecretKey::account_password(account.0))
        .expect("read")
        .expect("saved");
    assert_eq!(saved.expose(), b"new-s3cret");
}

/// #262 on JMAP: a colour flag is `keywords/$label2` set to true, then null
/// (RFC 8621 §4.1.1), through the same queue.
#[tokio::test]
async fn a_colour_flag_is_its_keyword_on_jmap() {
    use mailcrane_core::actions::{apply_action, Action};
    use mailcrane_core::flags::ColourLabel;
    let s = setup().await;
    let mut j = syncer(&s).await;
    let inbox = j
        .refresh_mailboxes()
        .await
        .expect("mailboxes")
        .expect("inbox");
    j.sync_folder(inbox).await.expect("sync");
    let m2 = s
        .store
        .list_messages(inbox, 10, 0)
        .expect("list")
        .into_iter()
        .find(|m| m.details.subject == "Subject m2")
        .expect("m2")
        .id;
    let set = |on| Action::ColourFlag {
        label: ColourLabel::Work,
        on,
    };
    apply_action(&s.store, &[m2], set(true), 0, &NoListener).expect("set");
    assert_eq!(j.replay_actions(0).await.expect("replay").done, 1);
    let keywords = s.server.email_keywords("m2").expect("m2 on server");
    assert!(keywords.iter().any(|k| k == "$label2"), "{keywords:?}");
    apply_action(&s.store, &[m2], set(false), 0, &NoListener).expect("clear");
    assert_eq!(j.replay_actions(0).await.expect("replay").done, 1);
    let keywords = s.server.email_keywords("m2").expect("m2 on server");
    assert!(!keywords.iter().any(|k| k == "$label2"), "{keywords:?}");
}

/// #264 on JMAP: `$MDNSent` is `keywords/$mdnsent` set to true (RFC 8621
/// §4.1.1, RFC 3503 §2), and a sync keeps the message marked, so it never
/// asks again.
#[tokio::test]
async fn mdn_sent_is_its_keyword_on_jmap() {
    let s = setup().await;
    let mut j = syncer(&s).await;
    let inbox = j
        .refresh_mailboxes()
        .await
        .expect("mailboxes")
        .expect("inbox");
    j.sync_folder(inbox).await.expect("sync");
    let m2 = s
        .store
        .list_messages(inbox, 10, 0)
        .expect("list")
        .into_iter()
        .find(|m| m.details.subject == "Subject m2")
        .expect("m2");
    let message = mailcrane_store::OpMessage {
        message_id: m2.id,
        uid: m2.details.uid,
    };
    assert!(s
        .store
        .answer_read_receipt(s.account, inbox, message, None, 0)
        .expect("answer"));
    assert_eq!(j.replay_actions(0).await.expect("replay").done, 1);
    let keywords = s.server.email_keywords("m2").expect("m2 on server");
    assert!(keywords.iter().any(|k| k == "$mdnsent"), "{keywords:?}");
    j.sync_folder(inbox).await.expect("sync again");
    let header = s
        .store
        .get_message_header(m2.id)
        .expect("read")
        .expect("there");
    assert!(
        header.details.keywords_json.contains("$mdnsent"),
        "{}",
        header.details.keywords_json
    );
}

#[tokio::test]
async fn the_senders_priority_is_stored_at_header_sync() {
    // #264: from header:…:asText, before any body is downloaded.
    let s = setup().await;
    let mut urgent = email("u1", "mb-inbox", "2026-11-26T08:00:00Z", false);
    urgent.raw =
        "From: ana@example.org\r\nSubject: Subject u1\r\nImportance: High\r\n\r\nBody\r\n".into();
    s.server.deliver(urgent);
    let mut j = syncer(&s).await;
    let inbox = j
        .refresh_mailboxes()
        .await
        .expect("mailboxes")
        .expect("inbox");
    j.sync_folder(inbox).await.expect("sync");
    let rows = s.store.list_messages(inbox, 10, 0).expect("list");
    let by_subject = |subject: &str| {
        rows.iter()
            .find(|m| m.details.subject == subject)
            .map(|m| (m.priority, m.body_state))
            .expect("listed")
    };
    assert_eq!(
        by_subject("Subject u1"),
        (
            mailcrane_store::Priority::High,
            mailcrane_store::BodyState::None
        )
    );
    assert_eq!(
        by_subject("Subject m1").0,
        mailcrane_store::Priority::Normal
    );
}

/// #979: an email in Sent whose blob is gone, and `copy_mailbox` holding another email with the same
/// Message-ID, From, Date and size. Returns the gone row and the Inbox.
async fn moved_by_message_id(
    s: &Setup,
    copy_mailbox: &str,
) -> (mailcrane_store::MessageId, FolderId) {
    let mut j = syncer(s).await;
    let inbox = j
        .refresh_mailboxes()
        .await
        .expect("mailboxes")
        .expect("inbox");
    j.sync_folder(inbox).await.expect("sync inbox");
    let raw = "Message-ID: <moved@example.org>\r\nFrom: ana@example.org\r\nSubject: Moved\r\n\r\nBody\r\n";
    let moved = |id: &str, mailbox: &str| FakeEmail {
        id: id.into(),
        mailbox_id: mailbox.into(),
        received_at: "2026-11-24T09:00:00Z".into(),
        subject: "Moved".into(),
        from: "ana@example.org".into(),
        seen: true,
        raw: raw.into(),
    };
    s.server.deliver(moved("x1", "mb-sent"));
    let sent = s
        .store
        .list_folders(s.account)
        .expect("folders")
        .into_iter()
        .find(|f| f.details.role == Some(mailcrane_store::FolderRole::Sent))
        .expect("sent")
        .id;
    j.sync_folder(sent).await.expect("sync sent");
    let gone = s
        .store
        .list_messages(sent, 10, 0)
        .expect("list")
        .into_iter()
        .find(|m| m.details.subject == "Moved")
        .expect("stored")
        .id;
    s.server.lose_blob("blob-x1");
    s.server.deliver(moved("y1", copy_mailbox));
    (gone, inbox)
}

#[tokio::test]
async fn a_moved_email_is_found_by_its_message_id_and_its_folders_sync_brings_it_in() {
    // #979, JMAP: the copy is in the Inbox; the lookup names it and writes nothing (#979 self-review), and the
    // Inbox's normal sync stores it, where the stored-copy rules find it.
    use mailcrane_core::sync::follow::Located;
    let s = setup().await;
    let (gone, inbox) = moved_by_message_id(&s, "mb-inbox").await;
    let mut j = syncer(&s).await;
    assert_eq!(
        j.find_moved(gone).await.expect("lookup"),
        Located::Syncable(inbox)
    );
    assert_eq!(
        s.store.moved_copy(gone).expect("read"),
        None,
        "the lookup writes nothing"
    );
    j.sync_folder(inbox).await.expect("sync inbox");
    let copy = s.store.moved_copy(gone).expect("read").expect("a copy");
    assert_ne!(copy, gone);
    assert_eq!(
        s.store
            .get_message_header(copy)
            .expect("read")
            .expect("row")
            .details
            .folder_id,
        inbox
    );
}

#[tokio::test]
async fn a_moved_email_in_trash_is_named_and_never_stored() {
    use mailcrane_core::sync::follow::Located;
    let s = setup().await;
    let (gone, _) = moved_by_message_id(&s, "mb-trash").await;
    let mut j = syncer(&s).await;
    let trash = s
        .store
        .list_folders(s.account)
        .expect("folders")
        .into_iter()
        .find(|f| f.details.role == Some(mailcrane_store::FolderRole::Trash))
        .expect("trash")
        .id;
    assert_eq!(
        j.find_moved(gone).await.expect("lookup"),
        Located::Bin(trash, mailcrane_store::FolderRole::Trash)
    );
    assert_eq!(
        s.store.moved_copy(gone).expect("read"),
        None,
        "nothing stored from Trash"
    );
}

/// #1325: an email moved out of the Inbox, and one delivered into it, while
/// the first sync is between its `Email/query` and its `Email/get`. The
/// moved one isn't stored in the Inbox, and the delivered one arrives with
/// the next sync.
#[tokio::test]
async fn a_first_sync_racing_a_move_and_a_delivery_gets_both_right() {
    let hold = mailcrane_testkit::Hold::new();
    let s = setup_faulted(
        Store::open_in_memory().expect("store"),
        // Only the list fetch asks for `blobId`.
        &[mailcrane_testkit::Fault::HoldOnce {
            text: "blobId".into(),
            hold: hold.clone(),
        }],
    )
    .await;
    let mut j = syncer(&s).await;
    let inbox = j
        .refresh_mailboxes()
        .await
        .expect("mailboxes")
        .expect("inbox");
    let syncing = j.sync_folder(inbox);
    let racing = async {
        // A guard: a request text that no longer matches fails here, not by hanging.
        tokio::time::timeout(Duration::from_secs(30), hold.reached())
            .await
            .expect("the server reached the held Email/get");
        s.server.move_email("m1", "mb-inbox", "mb-trash");
        s.server
            .deliver(email("m3", "mb-inbox", "2026-11-26T08:00:00Z", false));
        hold.release();
    };
    let (synced, ()) = tokio::join!(syncing, racing);
    synced.expect("first sync");
    assert_eq!(subjects(&s.store, inbox), ["Subject m2"]);

    j.sync_folder(inbox).await.expect("next sync");
    assert_eq!(subjects(&s.store, inbox), ["Subject m2", "Subject m3"]);
}

/// Refuses every API request from the first batch of emails stored on, as
/// a connection lost in the middle of a first sync.
struct LoseTheServerAfterOneBatch<'a> {
    server: &'a FakeJmap,
    lost: std::sync::atomic::AtomicBool,
}

impl mailcrane_core::events::EventListener for LoseTheServerAfterOneBatch<'_> {
    fn on_event(&self, event: mailcrane_core::events::CoreEvent) {
        use std::sync::atomic::Ordering;
        if matches!(
            event,
            mailcrane_core::events::CoreEvent::MessagesChanged { .. }
        ) && !self.lost.swap(true, Ordering::SeqCst)
        {
            self.server.refuse_api();
        }
    }
}

/// #1327: a first sync cut off after its first batch is finished by the
/// next sync, rather than the folder counting as synced with one email.
#[tokio::test]
async fn an_interrupted_first_sync_is_finished_by_the_next_sync() {
    let s = setup().await;
    // One email per Email/get, so the Inbox's two take two batches.
    s.server.set_max_objects_in_get(1);
    let losing = LoseTheServerAfterOneBatch {
        server: &s.server,
        lost: std::sync::atomic::AtomicBool::new(false),
    };
    let inbox = {
        let mut j = syncer_with(&s, &losing).await;
        let inbox = j
            .refresh_mailboxes()
            .await
            .expect("mailboxes")
            .expect("inbox");
        assert!(
            j.sync_folder(inbox).await.is_err(),
            "the second batch fails"
        );
        assert_eq!(s.store.count_folder_messages(inbox).expect("count"), 1);
        inbox
    };

    s.server.accept_api();
    // Another folder's sync applies a change to the stored email: the
    // half-synced Inbox keeps its row (#1327 review).
    s.server.set_keyword("m2", "$flagged");
    let sent = s
        .store
        .jmap_mailboxes(s.account)
        .expect("mailboxes")
        .into_iter()
        .find_map(|(f, m)| (m == "mb-sent").then_some(f))
        .expect("sent folder");
    let mut j = syncer(&s).await;
    j.sync_folder(sent).await.expect("sent sync");
    assert_eq!(subjects(&s.store, inbox), ["Subject m2"]);

    j.sync_folder(inbox).await.expect("next sync");
    assert_eq!(subjects(&s.store, inbox), ["Subject m1", "Subject m2"]);
}

/// #1325 review: a page of older emails that all left the Inbox between
/// `Email/query` and `Email/get` stores nothing, but `load_older` still
/// reports it, since the app reads 0 as the end of the folder.
#[tokio::test]
async fn load_older_whose_page_left_the_folder_is_not_the_end() {
    let hold = mailcrane_testkit::Hold::new();
    let s = setup_faulted(
        Store::open_in_memory().expect("store"),
        // Only the older page's Email/get names o1.
        &[mailcrane_testkit::Fault::HoldOnce {
            text: "\"o1\"".into(),
            hold: hold.clone(),
        }],
    )
    .await;
    let mut j = syncer(&s).await;
    let inbox = j
        .refresh_mailboxes()
        .await
        .expect("mailboxes")
        .expect("inbox");
    j.sync_folder(inbox).await.expect("first sync");
    for (id, at) in [
        ("o1", "2026-11-19T08:00:00Z"),
        ("o2", "2026-11-18T08:00:00Z"),
        ("o3", "2026-11-17T08:00:00Z"),
    ] {
        s.server.deliver(email(id, "mb-inbox", at, true));
    }

    let loading = j.load_older(inbox, 2);
    let racing = async {
        tokio::time::timeout(Duration::from_secs(30), hold.reached())
            .await
            .expect("the server reached the held Email/get");
        s.server.move_email("o1", "mb-inbox", "mb-trash");
        s.server.move_email("o2", "mb-inbox", "mb-trash");
        hold.release();
    };
    let (loaded, ()) = tokio::join!(loading, racing);
    assert_eq!(loaded.expect("load older"), 2, "the page isn't the end");
    assert_eq!(subjects(&s.store, inbox), ["Subject m1", "Subject m2"]);

    assert_eq!(j.load_older(inbox, 2).await.expect("next page"), 1);
    assert_eq!(
        subjects(&s.store, inbox),
        ["Subject m1", "Subject m2", "Subject o3"]
    );
}

/// #1325 review: a server whose `Email/get` for no ids leaves `state` out
/// (against RFC 8620 §5.1) still gets an Email state, from the first batch,
/// so the next sync picks up new mail.
#[tokio::test]
async fn a_first_sync_without_an_empty_get_state_takes_the_first_batchs() {
    let s = setup().await;
    s.server.omit_state_from_empty_get();
    let mut j = syncer(&s).await;
    let inbox = j
        .refresh_mailboxes()
        .await
        .expect("mailboxes")
        .expect("inbox");
    j.sync_folder(inbox).await.expect("first sync");
    assert_eq!(
        s.store.jmap_state(s.account, "Email").expect("state"),
        Some("e1".to_owned())
    );

    s.server
        .deliver(email("m3", "mb-inbox", "2026-11-26T08:00:00Z", false));
    j.sync_folder(inbox).await.expect("next sync");
    assert_eq!(
        subjects(&s.store, inbox),
        ["Subject m1", "Subject m2", "Subject m3"]
    );
}

/// #1325 review: a server that refuses an `Email/get` for no ids (RFC 8620
/// §5.1 allows it) still gets its first sync, with the first batch's state.
#[tokio::test]
async fn a_first_sync_whose_empty_get_is_refused_takes_the_first_batchs_state() {
    let s = setup().await;
    s.server.refuse_empty_get();
    let mut j = syncer(&s).await;
    let inbox = j
        .refresh_mailboxes()
        .await
        .expect("mailboxes")
        .expect("inbox");
    j.sync_folder(inbox).await.expect("first sync");
    assert_eq!(subjects(&s.store, inbox), ["Subject m1", "Subject m2"]);
    assert_eq!(
        s.store.jmap_state(s.account, "Email").expect("state"),
        Some("e1".to_owned())
    );
}

/// #1834: with the empty `Email/get` refused, the state comes from the first
/// batch, fetched after the query. An email delivered between the two is in
/// that state but not in the query, so the first sync queries again and
/// stores it rather than leaving it for a `start_over`.
#[tokio::test]
async fn a_delivery_before_the_first_batch_whose_state_is_kept_is_stored() {
    let hold = mailcrane_testkit::Hold::new();
    let s = setup_faulted(
        Store::open_in_memory().expect("store"),
        // Only the list fetch asks for `blobId`.
        &[mailcrane_testkit::Fault::HoldOnce {
            text: "blobId".into(),
            hold: hold.clone(),
        }],
    )
    .await;
    s.server.refuse_empty_get();
    let mut j = syncer(&s).await;
    let inbox = j
        .refresh_mailboxes()
        .await
        .expect("mailboxes")
        .expect("inbox");
    let syncing = j.sync_folder(inbox);
    let racing = async {
        tokio::time::timeout(Duration::from_secs(30), hold.reached())
            .await
            .expect("the server reached the held Email/get");
        s.server
            .deliver(email("m3", "mb-inbox", "2026-11-26T08:00:00Z", false));
        hold.release();
    };
    let (synced, ()) = tokio::join!(syncing, racing);
    synced.expect("first sync");
    assert_eq!(
        subjects(&s.store, inbox),
        ["Subject m1", "Subject m2", "Subject m3"]
    );

    // The next sync starts from the kept state: nothing is fetched twice.
    let list_fetches = |s: &Setup| {
        s.server
            .api_bodies()
            .iter()
            .filter(|b| b.contains("blobId"))
            .count()
    };
    let before = list_fetches(&s);
    j.sync_folder(inbox).await.expect("next sync");
    assert_eq!(list_fetches(&s), before, "no email fetched again");
    assert_eq!(
        subjects(&s.store, inbox),
        ["Subject m1", "Subject m2", "Subject m3"]
    );
}

/// #1902: an email with an old `receivedAt`, moved into a folder larger than
/// the first sync's count while its first batch (whose state is kept) is
/// held, sorts below the first page. `Email/changes` from the kept state won't
/// report it; `load_older` stores it, and loads every other email too.
#[tokio::test]
async fn an_old_email_moved_in_before_the_kept_state_loads_on_scroll() {
    let hold = mailcrane_testkit::Hold::new();
    let s = setup_faulted(
        Store::open_in_memory().expect("store"),
        // Only the list fetch asks for `blobId`.
        &[mailcrane_testkit::Fault::HoldOnce {
            text: "blobId".into(),
            hold: hold.clone(),
        }],
    )
    .await;
    s.server.refuse_empty_get();
    // The Inbox holds two emails; the first sync loads the newest one.
    let mut j = JmapSyncer::connect(
        &s.store,
        &NoListener,
        s.account,
        &s.server.base_url(),
        Auth::Bearer("token".into()),
        s.config.clone(),
        SyncConfig {
            initial_count: 1,
            ..SyncConfig::default()
        },
    )
    .await
    .expect("connect");
    let inbox = j
        .refresh_mailboxes()
        .await
        .expect("mailboxes")
        .expect("inbox");
    let syncing = j.sync_folder(inbox);
    let racing = async {
        tokio::time::timeout(Duration::from_secs(30), hold.reached())
            .await
            .expect("the server reached the held Email/get");
        // s1 was received before m2, so it sorts below the first page.
        s.server.move_email("s1", "mb-sent", "mb-inbox");
        hold.release();
    };
    let (synced, ()) = tokio::join!(syncing, racing);
    synced.expect("first sync");
    assert_eq!(subjects(&s.store, inbox), ["Subject m2"]);
    j.sync_folder(inbox).await.expect("next sync");
    assert_eq!(subjects(&s.store, inbox), ["Subject m2"]);
    // Scrolling down pages by the rows held: nothing is skipped.
    assert_eq!(j.load_older(inbox, 1).await.expect("older"), 1);
    assert_eq!(subjects(&s.store, inbox), ["Subject m2", "Subject s1"]);
    assert_eq!(j.load_older(inbox, 1).await.expect("older"), 1);
    assert_eq!(
        subjects(&s.store, inbox),
        ["Subject m1", "Subject m2", "Subject s1"]
    );
    assert_eq!(j.load_older(inbox, 1).await.expect("older"), 0);
}

/// #2535: an old email another client moves into a folder already paged
/// lands below that folder's paged floor. `Email/changes` stores it there,
/// as a search's row is, so load-older still pages from the rows it loaded
/// and skips none; a newer email moved in with it is an ordinary row.
#[tokio::test]
async fn an_old_email_moved_into_a_paged_folder_skips_nothing_on_scroll() {
    let server = FakeJmap::builder()
        .mailbox("mb-inbox", "Inbox", Some("inbox"), None)
        .mailbox("mb-work", "Work", None, None)
        .email(email("m1", "mb-inbox", "2026-11-25T08:00:00Z", true))
        .email(email("o1", "mb-inbox", "2026-11-05T08:00:00Z", true))
        .email(email("w1", "mb-work", "2026-11-21T08:00:00Z", true))
        .email(email("w2", "mb-work", "2026-11-22T08:00:00Z", true))
        .email(email("w3", "mb-work", "2026-11-23T08:00:00Z", true))
        .start()
        .await
        .expect("server");
    let s = setup_with_server(server).await;
    let mut j = JmapSyncer::connect(
        &s.store,
        &NoListener,
        s.account,
        &s.server.base_url(),
        Auth::Bearer("token".into()),
        s.config.clone(),
        SyncConfig {
            initial_count: 1,
            ..SyncConfig::default()
        },
    )
    .await
    .expect("connect");
    let inbox = j
        .refresh_mailboxes()
        .await
        .expect("mailboxes")
        .expect("inbox");
    let work = s
        .store
        .list_folders(s.account)
        .expect("folders")
        .into_iter()
        .find(|f| f.details.display_name == "Work")
        .expect("Work")
        .id;
    j.sync_folder(inbox).await.expect("inbox sync");
    j.sync_folder(work).await.expect("work sync");
    assert_eq!(subjects(&s.store, work), ["Subject w3"]);
    // Above Work's floor (w3) and below it.
    s.server.move_email("m1", "mb-inbox", "mb-work");
    s.server.move_email("o1", "mb-inbox", "mb-work");
    j.sync_folder(work).await.expect("changes");
    assert_eq!(
        subjects(&s.store, work),
        ["Subject m1", "Subject o1", "Subject w3"]
    );
    assert_eq!(
        s.store.count_jmap_search_rows(work).expect("count"),
        1,
        "only the email below the floor is outside the paging"
    );
    // The server's order in Work: m1, w3, w2, w1, o1.
    assert_eq!(j.load_older(work, 1).await.expect("older"), 1);
    assert_eq!(
        subjects(&s.store, work),
        ["Subject m1", "Subject o1", "Subject w2", "Subject w3"],
        "the email right after the floor, none skipped"
    );
    assert_eq!(j.load_older(work, 1).await.expect("older"), 1);
    assert_eq!(j.load_older(work, 1).await.expect("older"), 1);
    assert_eq!(
        s.store.count_jmap_search_rows(work).expect("count"),
        0,
        "loading o1 in its turn makes it a paged row"
    );
    assert_eq!(j.load_older(work, 1).await.expect("older"), 0);
    assert_eq!(
        subjects(&s.store, work),
        [
            "Subject m1",
            "Subject o1",
            "Subject w1",
            "Subject w2",
            "Subject w3"
        ]
    );
}

/// A server with an Inbox and a Work mailbox holding `emails`, and a syncer
/// whose first sync of a folder stores its newest email only.
async fn two_folders(emails: Vec<FakeEmail>) -> (Setup, FolderId, FolderId) {
    let mut builder = FakeJmap::builder()
        .mailbox("mb-inbox", "Inbox", Some("inbox"), None)
        .mailbox("mb-work", "Work", None, None);
    for e in emails {
        builder = builder.email(e);
    }
    let s = setup_with_server(builder.start().await.expect("server")).await;
    let mut j = newest_only(&s).await;
    let inbox = j
        .refresh_mailboxes()
        .await
        .expect("mailboxes")
        .expect("inbox");
    let work = s
        .store
        .list_folders(s.account)
        .expect("folders")
        .into_iter()
        .find(|f| f.details.display_name == "Work")
        .expect("Work")
        .id;
    drop(j);
    (s, inbox, work)
}

/// A syncer whose first sync of a folder stores its newest email only.
async fn newest_only(s: &Setup) -> JmapSyncer<'_> {
    JmapSyncer::connect(
        &s.store,
        &NoListener,
        s.account,
        &s.server.base_url(),
        Auth::Bearer("token".into()),
        s.config.clone(),
        SyncConfig {
            initial_count: 1,
            ..SyncConfig::default()
        },
    )
    .await
    .expect("connect")
}

/// Loads older mail into `folder` one email at a time until the server has
/// none left.
async fn load_to_the_end(j: &mut JmapSyncer<'_>, folder: FolderId) {
    let mut ended = false;
    for _ in 0..20 {
        if j.load_older(folder, 1).await.expect("older") == 0 {
            ended = true;
            break;
        }
    }
    assert!(ended, "load-older never reached the end");
}

/// #2535 self-review: once every row Work's paging stored has left it, Work
/// has no floor, and an old email moved in is outside its paging too.
#[tokio::test]
async fn an_old_email_moved_into_a_folder_with_no_paged_row_skips_nothing() {
    let (s, inbox, work) = two_folders(vec![
        email("o1", "mb-inbox", "2026-11-05T08:00:00Z", true),
        email("m1", "mb-inbox", "2026-11-25T08:00:00Z", true),
        email("w1", "mb-work", "2026-11-21T08:00:00Z", true),
        email("w2", "mb-work", "2026-11-22T08:00:00Z", true),
        email("w3", "mb-work", "2026-11-23T08:00:00Z", true),
    ])
    .await;
    let mut j = newest_only(&s).await;
    j.sync_folder(inbox).await.expect("inbox sync");
    j.sync_folder(work).await.expect("work sync");
    assert_eq!(subjects(&s.store, work), ["Subject w3"]);
    s.server.move_email("w3", "mb-work", "mb-inbox");
    j.sync_folder(work).await.expect("w3 leaves");
    assert!(subjects(&s.store, work).is_empty());
    s.server.move_email("o1", "mb-inbox", "mb-work");
    j.sync_folder(work).await.expect("o1 comes");
    assert_eq!(subjects(&s.store, work), ["Subject o1"]);
    // The server's order in Work: w2, w1, o1.
    assert_eq!(j.load_older(work, 1).await.expect("older"), 1);
    assert_eq!(subjects(&s.store, work), ["Subject o1", "Subject w2"]);
    load_to_the_end(&mut j, work).await;
    assert_eq!(
        subjects(&s.store, work),
        ["Subject o1", "Subject w1", "Subject w2"]
    );
}

/// #2535 self-review: an old email imported (an `Email/changes` created id)
/// into a folder with no paged row, older than a row the folder holds, is
/// listed like one moved in: counted, it would skip w2.
#[tokio::test]
async fn an_old_email_imported_into_a_folder_with_no_paged_row_skips_nothing() {
    let (s, inbox, work) = two_folders(vec![
        email("o1", "mb-inbox", "2026-11-05T08:00:00Z", true),
        email("m1", "mb-inbox", "2026-11-25T08:00:00Z", true),
        email("w1", "mb-work", "2026-11-21T08:00:00Z", true),
        email("w2", "mb-work", "2026-11-22T08:00:00Z", true),
        email("w3", "mb-work", "2026-11-23T08:00:00Z", true),
    ])
    .await;
    let mut j = newest_only(&s).await;
    j.sync_folder(inbox).await.expect("inbox sync");
    j.sync_folder(work).await.expect("work sync");
    s.server.move_email("w3", "mb-work", "mb-inbox");
    j.sync_folder(work).await.expect("w3 leaves");
    s.server.move_email("o1", "mb-inbox", "mb-work");
    j.sync_folder(work).await.expect("o1 comes");
    s.server
        .deliver(email("i1", "mb-work", "2026-11-04T08:00:00Z", true));
    j.sync_folder(work).await.expect("i1 comes");
    assert_eq!(s.store.count_jmap_search_rows(work).expect("count"), 2);
    load_to_the_end(&mut j, work).await;
    assert_eq!(
        subjects(&s.store, work),
        ["Subject i1", "Subject o1", "Subject w1", "Subject w2"]
    );
}

/// #2535 self-review: an email moved in with the floor's own date may sort
/// on either side of the floor. It counts as paged: either way the two take
/// the first two places, and load-older loads every email. Listed as a
/// search's, sorted above the floor, it would hold load-older in place.
#[tokio::test]
async fn an_email_moved_in_with_the_floors_date_skips_nothing() {
    let (s, inbox, work) = two_folders(vec![
        email("t1", "mb-inbox", "2026-11-23T08:00:00Z", true),
        email("m1", "mb-inbox", "2026-11-25T08:00:00Z", true),
        email("w1", "mb-work", "2026-11-21T08:00:00Z", true),
        email("w2", "mb-work", "2026-11-22T08:00:00Z", true),
        email("w3", "mb-work", "2026-11-23T08:00:00Z", true),
    ])
    .await;
    let mut j = newest_only(&s).await;
    j.sync_folder(inbox).await.expect("inbox sync");
    j.sync_folder(work).await.expect("work sync");
    s.server.move_email("t1", "mb-inbox", "mb-work");
    j.sync_folder(work).await.expect("t1 comes");
    assert_eq!(s.store.count_jmap_search_rows(work).expect("count"), 0);
    load_to_the_end(&mut j, work).await;
    assert_eq!(
        subjects(&s.store, work),
        ["Subject t1", "Subject w1", "Subject w2", "Subject w3"]
    );
}

/// #2548, case 1: an email moved in with the oldest paged row's exact
/// `receivedAt`, while another email with that date isn't loaded yet, and
/// the server sorts the unloaded one between them (w3, x, t1). Loading older
/// mail goes on from the last email it reached (RFC 8620 §5.5 `anchor`), so
/// it doesn't start past x.
#[tokio::test]
async fn a_tie_with_the_paging_position_skips_nothing() {
    let (s, inbox, work) = two_folders(vec![
        email("m1", "mb-inbox", "2026-11-25T08:00:00Z", true),
        email("w1", "mb-work", "2026-11-21T08:00:00Z", true),
        email("w2", "mb-work", "2026-11-22T08:00:00Z", true),
        email("w3", "mb-work", "2026-11-23T08:00:00Z", true),
        email("x", "mb-work", "2026-11-23T08:00:00Z", true),
        email("t1", "mb-inbox", "2026-11-23T08:00:00Z", true),
    ])
    .await;
    let mut j = newest_only(&s).await;
    j.sync_folder(inbox).await.expect("inbox sync");
    j.sync_folder(work).await.expect("work sync");
    assert_eq!(subjects(&s.store, work), ["Subject w3"]);
    s.server.move_email("t1", "mb-inbox", "mb-work");
    j.sync_folder(work).await.expect("t1 comes");
    load_to_the_end(&mut j, work).await;
    assert_eq!(
        subjects(&s.store, work),
        [
            "Subject t1",
            "Subject w1",
            "Subject w2",
            "Subject w3",
            "Subject x"
        ]
    );
}

/// #2548 review: the email the paging reached (w3) leaves after t1 moved in
/// with its date, so the anchor fails. Going on by row count would start at
/// position 1 of x, t1, w2, w1 and skip x; going on from w3's date doesn't.
#[tokio::test]
async fn the_last_paged_email_leaving_skips_nothing() {
    let (s, inbox, work) = two_folders(vec![
        email("m1", "mb-inbox", "2026-11-25T08:00:00Z", true),
        email("w1", "mb-work", "2026-11-21T08:00:00Z", true),
        email("w2", "mb-work", "2026-11-22T08:00:00Z", true),
        email("w3", "mb-work", "2026-11-23T08:00:00Z", true),
        email("x", "mb-work", "2026-11-23T08:00:00Z", true),
        email("t1", "mb-inbox", "2026-11-23T08:00:00Z", true),
    ])
    .await;
    let mut j = newest_only(&s).await;
    j.sync_folder(inbox).await.expect("inbox sync");
    j.sync_folder(work).await.expect("work sync");
    assert_eq!(subjects(&s.store, work), ["Subject w3"]);
    s.server.move_email("t1", "mb-inbox", "mb-work");
    j.sync_folder(work).await.expect("t1 comes");
    s.server.move_email("w3", "mb-work", "mb-inbox");
    j.sync_folder(work).await.expect("w3 leaves");
    load_to_the_end(&mut j, work).await;
    assert_eq!(
        subjects(&s.store, work),
        ["Subject t1", "Subject w1", "Subject w2", "Subject x"]
    );
}

/// #2548, case 2: every row Work's paging stored has left it, and another
/// app imports an email older than all the folder's mail. It is a created
/// email, but older than where Work's paging reached, so it doesn't count
/// as paged and loading older mail still gets w2.
#[tokio::test]
async fn an_old_import_into_a_folder_with_no_paged_row_skips_nothing() {
    let (s, inbox, work) = two_folders(vec![
        email("m1", "mb-inbox", "2026-11-25T08:00:00Z", true),
        email("w1", "mb-work", "2026-11-21T08:00:00Z", true),
        email("w2", "mb-work", "2026-11-22T08:00:00Z", true),
        email("w3", "mb-work", "2026-11-23T08:00:00Z", true),
    ])
    .await;
    let mut j = newest_only(&s).await;
    j.sync_folder(inbox).await.expect("inbox sync");
    j.sync_folder(work).await.expect("work sync");
    assert_eq!(subjects(&s.store, work), ["Subject w3"]);
    s.server.move_email("w3", "mb-work", "mb-inbox");
    j.sync_folder(work).await.expect("w3 leaves");
    assert!(subjects(&s.store, work).is_empty());
    s.server
        .deliver(email("o1", "mb-work", "2026-11-20T08:00:00Z", true));
    j.sync_folder(work).await.expect("o1 comes");
    load_to_the_end(&mut j, work).await;
    assert_eq!(
        subjects(&s.store, work),
        ["Subject o1", "Subject w1", "Subject w2"]
    );
}

/// #2554 review: a server that refuses an anchored query (`invalidArguments`)
/// still pages to the end, from the paging's date, as it did by row count
/// before #2548.
#[tokio::test]
async fn a_server_refusing_the_anchor_still_pages_to_the_end() {
    let server = FakeJmap::builder()
        .mailbox("mb-inbox", "Inbox", Some("inbox"), None)
        .quirk(Quirk::JmapNoAnchor)
        .email(email("a", "mb-inbox", "2026-11-21T08:00:00Z", true))
        .email(email("b", "mb-inbox", "2026-11-22T08:00:00Z", true))
        .email(email("c", "mb-inbox", "2026-11-23T08:00:00Z", true))
        .start()
        .await
        .expect("server");
    let s = setup_with_server(server).await;
    let mut j = newest_only(&s).await;
    let inbox = j
        .refresh_mailboxes()
        .await
        .expect("mailboxes")
        .expect("inbox");
    j.sync_folder(inbox).await.expect("sync");
    assert_eq!(subjects(&s.store, inbox), ["Subject c"]);
    load_to_the_end(&mut j, inbox).await;
    assert_eq!(
        subjects(&s.store, inbox),
        ["Subject a", "Subject b", "Subject c"]
    );
}

/// #2554 self-review: a server error on the anchored query fails
/// load-older, to be tried again, rather than paging by row count, which
/// rows moved in above the anchor could push past mail never loaded.
#[tokio::test]
async fn a_server_error_on_the_anchored_query_fails_load_older() {
    let server = FakeJmap::builder()
        .mailbox("mb-inbox", "Inbox", Some("inbox"), None)
        .quirk(Quirk::JmapAnchorUnavailable)
        .email(email("a", "mb-inbox", "2026-11-21T08:00:00Z", true))
        .email(email("b", "mb-inbox", "2026-11-22T08:00:00Z", true))
        .start()
        .await
        .expect("server");
    let s = setup_with_server(server).await;
    let mut j = newest_only(&s).await;
    let inbox = j
        .refresh_mailboxes()
        .await
        .expect("mailboxes")
        .expect("inbox");
    j.sync_folder(inbox).await.expect("sync");
    assert!(j.load_older(inbox, 1).await.is_err());
    assert_eq!(subjects(&s.store, inbox), ["Subject b"]);
}

/// #2554 review: a row whose `receivedAt` can't be read is stored with no
/// date (0). It doesn't become the paging's date, so when it leaves,
/// load-older doesn't ask for mail from before 1970 and stop.
#[tokio::test]
async fn a_paged_email_with_no_date_leaving_skips_nothing() {
    let (s, inbox, work) = two_folders(vec![
        email("m1", "mb-inbox", "2026-11-25T08:00:00Z", true),
        email("w1", "mb-work", "2026-11-21T08:00:00Z", true),
        email("w2", "mb-work", "2026-11-22T08:00:00Z", true),
        // The fake server sorts by the text, so this comes first.
        email("w0", "mb-work", "not a date", true),
    ])
    .await;
    let mut j = newest_only(&s).await;
    j.sync_folder(inbox).await.expect("inbox sync");
    j.sync_folder(work).await.expect("work sync");
    assert_eq!(subjects(&s.store, work), ["Subject w0"]);
    s.server.move_email("w0", "mb-work", "mb-inbox");
    j.sync_folder(work).await.expect("w0 leaves");
    load_to_the_end(&mut j, work).await;
    assert_eq!(subjects(&s.store, work), ["Subject w1", "Subject w2"]);
}

/// #2535 review: new mail delivered to a synced folder with no paged row
/// (an empty one here) sorts at the top, where the paging starts, so it
/// counts as paged. Listed as a search's, it would keep load-older's
/// position at 0, and the first scroll would fetch mail already held.
#[tokio::test]
async fn new_mail_into_an_empty_synced_folder_is_not_listed() {
    let (s, inbox, work) =
        two_folders(vec![email("m1", "mb-inbox", "2026-11-25T08:00:00Z", true)]).await;
    let mut j = newest_only(&s).await;
    j.sync_folder(inbox).await.expect("inbox sync");
    j.sync_folder(work).await.expect("work sync");
    assert!(subjects(&s.store, work).is_empty());
    s.server
        .deliver(email("n1", "mb-work", "2026-11-26T08:00:00Z", true));
    j.sync_folder(work).await.expect("n1 comes");
    s.server
        .deliver(email("n2", "mb-work", "2026-11-27T08:00:00Z", true));
    j.sync_folder(work).await.expect("n2 comes");
    assert_eq!(subjects(&s.store, work), ["Subject n1", "Subject n2"]);
    assert_eq!(s.store.count_jmap_search_rows(work).expect("count"), 0);
    // Work holds all its mail: there's nothing older to load.
    assert_eq!(j.load_older(work, 1).await.expect("older"), 0);
}

/// #2545 review: two new emails in one batch into a folder with no paged
/// row, the newer one first by id, are both new mail: neither is listed.
#[tokio::test]
async fn two_new_emails_in_one_batch_are_both_new_mail() {
    let (s, inbox, work) =
        two_folders(vec![email("m1", "mb-inbox", "2026-11-25T08:00:00Z", true)]).await;
    let mut j = newest_only(&s).await;
    j.sync_folder(inbox).await.expect("inbox sync");
    j.sync_folder(work).await.expect("work sync");
    s.server
        .deliver(email("a1", "mb-work", "2026-11-27T08:00:00Z", true));
    s.server
        .deliver(email("b1", "mb-work", "2026-11-26T08:00:00Z", true));
    j.sync_folder(work).await.expect("a1 and b1 come");
    assert_eq!(subjects(&s.store, work), ["Subject a1", "Subject b1"]);
    assert_eq!(s.store.count_jmap_search_rows(work).expect("count"), 0);
}

/// #1901: on a server that refuses an `Email/get` for no ids, a first sync of
/// an empty folder fetches no batch, so the account has no Email state yet.
/// Mail delivered there afterwards still arrives.
#[tokio::test]
async fn an_empty_folder_gets_new_mail_when_the_empty_get_is_refused() {
    let s = setup().await;
    s.server.refuse_empty_get();
    let mut j = syncer(&s).await;
    j.refresh_mailboxes().await.expect("mailboxes");
    let trash = s
        .store
        .list_folders(s.account)
        .expect("folders")
        .into_iter()
        .find(|f| f.details.role == Some(FolderRole::Trash))
        .expect("trash")
        .id;
    assert_eq!(j.sync_folder(trash).await.expect("first sync"), 0);

    s.server
        .deliver(email("t1", "mb-trash", "2026-11-26T08:00:00Z", false));
    j.sync_folder(trash).await.expect("sync");
    assert_eq!(subjects(&s.store, trash), ["Subject t1"]);

    // The account has a state now: the next delivery comes by `Email/changes`.
    s.server
        .deliver(email("t2", "mb-trash", "2026-11-26T09:00:00Z", false));
    j.sync_folder(trash).await.expect("next sync");
    assert_eq!(subjects(&s.store, trash), ["Subject t1", "Subject t2"]);
}

/// #1901: a folder marked synced while the account had no Email state, as a
/// first sync of an empty folder did before the fix, still gets new mail.
#[tokio::test]
async fn a_folder_synced_with_no_email_state_gets_new_mail() {
    let s = setup().await;
    s.server.refuse_empty_get();
    let mut j = syncer(&s).await;
    j.refresh_mailboxes().await.expect("mailboxes");
    let trash = s
        .store
        .list_folders(s.account)
        .expect("folders")
        .into_iter()
        .find(|f| f.details.role == Some(FolderRole::Trash))
        .expect("trash")
        .id;
    s.store.mark_folder_synced(trash).expect("synced");
    assert_eq!(s.store.jmap_state(s.account, "Email").expect("state"), None);

    s.server
        .deliver(email("t1", "mb-trash", "2026-11-26T08:00:00Z", false));
    j.sync_folder(trash).await.expect("sync");
    assert_eq!(subjects(&s.store, trash), ["Subject t1"]);
    assert!(s
        .store
        .jmap_state(s.account, "Email")
        .expect("state")
        .is_some());
}

/// #1901: a folder synced empty while the account had no Email state, then
/// another folder whose first batch's state is kept: mail that reached the
/// first one in between is covered by that state, so its next sync runs the
/// first sync again rather than `Email/changes`, and stores it.
#[tokio::test]
async fn mail_before_another_folder_keeps_the_state_is_stored() {
    let s = setup().await;
    s.server.refuse_empty_get();
    let mut j = syncer(&s).await;
    let inbox = j
        .refresh_mailboxes()
        .await
        .expect("mailboxes")
        .expect("inbox");
    let trash = s
        .store
        .list_folders(s.account)
        .expect("folders")
        .into_iter()
        .find(|f| f.details.role == Some(FolderRole::Trash))
        .expect("trash")
        .id;
    assert_eq!(j.sync_folder(trash).await.expect("first sync"), 0);

    s.server
        .deliver(email("t1", "mb-trash", "2026-11-26T08:00:00Z", false));
    j.sync_folder(inbox).await.expect("inbox first sync");
    assert!(s
        .store
        .jmap_state(s.account, "Email")
        .expect("state")
        .is_some());
    j.sync_folder(trash).await.expect("sync");
    assert_eq!(subjects(&s.store, trash), ["Subject t1"]);
}

/// #1907 review: a folder marked synced with no Email state runs its first
/// sync again, and the batch keeps the state. t2, delivered while that batch
/// is held, is covered by the state but wasn't listed by the query, and the
/// catch-up that would store it fails. The folder stays marked, so the next
/// sync doesn't run the first sync: the catch-up runs again there, and stores t2.
#[tokio::test]
async fn a_failed_catch_up_in_a_folder_synced_with_no_state_runs_again() {
    let hold = mailcrane_testkit::Hold::new();
    let s = setup_faulted(
        Store::open_in_memory().expect("store"),
        &[mailcrane_testkit::Fault::HoldOnce {
            text: "blobId".into(),
            hold: hold.clone(),
        }],
    )
    .await;
    s.server.refuse_empty_get();
    let mut j = syncer(&s).await;
    j.refresh_mailboxes().await.expect("mailboxes");
    let trash = folder_of(&s, "mb-trash");
    assert_eq!(j.sync_folder(trash).await.expect("first sync"), 0);
    assert!(is_synced(&s, trash));

    s.server
        .deliver(email("t1", "mb-trash", "2026-11-26T08:00:00Z", false));
    let syncing = j.sync_folder(trash);
    let racing = async {
        tokio::time::timeout(Duration::from_secs(30), hold.reached())
            .await
            .expect("the server reached the held Email/get");
        s.server
            .deliver(email("t2", "mb-trash", "2026-11-26T09:00:00Z", false));
        // An outage for requests that name t2: a transient failure, which
        // ends even a fetch one email at a time.
        s.server.fail_email_get_for("t2");
        s.server.fail_email_get_with(503);
        hold.release();
    };
    let (synced, ()) = tokio::join!(syncing, racing);
    synced.expect_err("the catch-up fails");
    assert_eq!(subjects(&s.store, trash), ["Subject t1"]);
    assert!(s
        .store
        .jmap_state(s.account, "Email")
        .expect("state")
        .is_some());

    s.server.accept_api();
    j.sync_folder(trash).await.expect("next sync");
    assert_eq!(subjects(&s.store, trash), ["Subject t1", "Subject t2"]);
}

/// #1907 review: on a server that refuses an empty `Email/get`, syncing one
/// empty folder leaves another one synced empty marked: the marks don't move
/// from folder to folder while the account has no state.
#[tokio::test]
async fn empty_folders_synced_with_no_state_keep_their_marks() {
    let s = setup().await;
    s.server.refuse_empty_get();
    let mut j = syncer(&s).await;
    j.refresh_mailboxes().await.expect("mailboxes");
    let trash = folder_of(&s, "mb-trash");
    let drafts = folder_of(&s, "mb-drafts");
    j.sync_folder(trash).await.expect("trash");
    j.sync_folder(drafts).await.expect("drafts");
    j.sync_folder(trash).await.expect("trash again");
    assert!(is_synced(&s, trash));
    assert!(is_synced(&s, drafts));
    assert_eq!(s.store.jmap_state(s.account, "Email").expect("state"), None);
}

/// #1907 review: a first sync run again in a folder marked synced, while the
/// account has no Email state, doesn't stamp the folder as synced now: its
/// orphan colour hides keep the age they had (#1261).
#[tokio::test]
async fn a_first_sync_run_again_leaves_the_synced_stamp() {
    let dir = tempfile::tempdir().expect("dir");
    let path = dir.path().join("mail.db");
    let s = setup_with(Store::open(&path).expect("store")).await;
    s.server.refuse_empty_get();
    let mut j = syncer(&s).await;
    j.refresh_mailboxes().await.expect("mailboxes");
    let trash = folder_of(&s, "mb-trash");
    j.sync_folder(trash).await.expect("first sync");
    let conn = rusqlite::Connection::open(&path).expect("open");
    let stamp = |conn: &rusqlite::Connection| -> Option<i64> {
        conn.query_row(
            "SELECT synced_at FROM folders WHERE id = ?1",
            [trash.0],
            |r| r.get(0),
        )
        .expect("synced_at")
    };
    assert!(stamp(&conn).is_some());
    conn.execute("UPDATE folders SET synced_at = 1 WHERE id = ?1", [trash.0])
        .expect("stamp");
    j.sync_folder(trash).await.expect("run again");
    assert_eq!(stamp(&conn), Some(1));
}

/// #1907 self-review: a listed folder's catch-up, where the server keeps
/// failing one email, stores the others rather than failing every sync of the
/// folder. #1912: it stays listed, so once the server heals the next sync
/// stores the email it failed on, which `Email/changes` never reports.
#[tokio::test]
async fn a_catch_up_stores_around_an_email_the_server_fails() {
    let s = setup().await;
    s.server.refuse_empty_get();
    let mut j = syncer(&s).await;
    let inbox = j
        .refresh_mailboxes()
        .await
        .expect("mailboxes")
        .expect("inbox");
    let trash = folder_of(&s, "mb-trash");
    j.sync_folder(trash).await.expect("first sync");
    s.server
        .deliver(email("t1", "mb-trash", "2026-11-26T08:00:00Z", false));
    s.server
        .deliver(email("t2", "mb-trash", "2026-11-26T09:00:00Z", false));
    s.server.fail_email_get_for("t1");
    // The Inbox's batch keeps the state, which lists Trash.
    j.sync_folder(inbox).await.expect("inbox first sync");
    j.sync_folder(trash).await.expect("catch-up");
    assert_eq!(subjects(&s.store, trash), ["Subject t2"]);
    assert!(listed(&s, trash), "kept for t1");
    s.server.accept_api();
    j.sync_folder(trash).await.expect("next sync");
    assert_eq!(subjects(&s.store, trash), ["Subject t1", "Subject t2"]);
    assert!(!listed(&s, trash));
}

/// Whether `folder` is on the catch-up list (#1901).
fn listed(s: &Setup, folder: FolderId) -> bool {
    s.store
        .jmap_state(s.account, "mailcrane:catch-up")
        .expect("list")
        .is_some_and(|text| {
            text.split(' ')
                .any(|entry| entry.split(':').next() == Some(folder.0.to_string().as_str()))
        })
}

/// A Trash synced empty while the account had no Email state, then listed for a
/// catch-up by the Inbox's first sync, which keeps the state. `trash` emails
/// reach it in between, so only the catch-up can store them (#1912).
async fn listed_trash<'a>(
    s: &'a Setup,
    listener: &'a dyn mailcrane_core::events::EventListener,
    trash: &[&str],
) -> (JmapSyncer<'a>, FolderId, FolderId) {
    s.server.refuse_empty_get();
    let mut j = syncer_with(s, listener).await;
    let inbox = j
        .refresh_mailboxes()
        .await
        .expect("mailboxes")
        .expect("inbox");
    let folder = folder_of(s, "mb-trash");
    j.sync_folder(folder).await.expect("trash first sync");
    for (n, id) in trash.iter().enumerate() {
        s.server.deliver(email(
            id,
            "mb-trash",
            &format!("2026-11-26T0{n}:00:00Z"),
            false,
        ));
    }
    j.sync_folder(inbox).await.expect("inbox first sync");
    assert!(listed(s, folder));
    (j, inbox, folder)
}

/// The `SyncError` events sent so far.
fn sync_errors(events: &Events) -> usize {
    events
        .0
        .lock()
        .expect("lock")
        .iter()
        .filter(|e| matches!(e, mailcrane_core::events::CoreEvent::SyncError { .. }))
        .count()
}

/// How many `MessagesChanged` events for `folder` were sent so far.
fn messages_changed(events: &Events, folder: FolderId) -> usize {
    events
        .0
        .lock()
        .expect("lock")
        .iter()
        .filter(|e| {
            matches!(e, mailcrane_core::events::CoreEvent::MessagesChanged { folder_id } if *folder_id == folder)
        })
        .count()
}

/// #1912: a first sync run again in a folder marked synced, while the account
/// has no Email state, that leaves out an email the server fails on keeps the
/// folder listed, so a later sync stores it once the server heals.
#[tokio::test]
async fn a_first_sync_run_again_that_leaves_an_email_out_fetches_it_later() {
    let s = setup().await;
    s.server.refuse_empty_get();
    let mut j = syncer(&s).await;
    j.refresh_mailboxes().await.expect("mailboxes");
    let trash = folder_of(&s, "mb-trash");
    s.store.mark_folder_synced(trash).expect("synced");
    s.server
        .deliver(email("t1", "mb-trash", "2026-11-26T08:00:00Z", false));
    s.server
        .deliver(email("t2", "mb-trash", "2026-11-26T09:00:00Z", false));
    s.server.fail_email_get_for("t1");
    j.sync_folder(trash).await.expect("run again");
    assert_eq!(subjects(&s.store, trash), ["Subject t2"]);
    assert!(listed(&s, trash), "kept for t1");
    // The run went through the whole listing, so what it left out counts, even
    // though it stored t2 (#1934).
    assert_eq!(s.store.first_sync_failures(trash).expect("count"), 1);

    s.server.accept_api();
    j.sync_folder(trash).await.expect("next sync");
    assert_eq!(subjects(&s.store, trash), ["Subject t1", "Subject t2"]);
    assert!(!listed(&s, trash));
}

/// #1912: an email the server always fails on keeps the folder listed for
/// exactly three catch-ups that store nothing; then the folder leaves the
/// list and syncs stop asking for it.
#[tokio::test]
async fn a_catch_up_gives_up_an_email_the_server_always_fails_after_three_tries() {
    let s = setup().await;
    let (mut j, _, trash) = listed_trash(&s, &NoListener, &["t1"]).await;
    s.server.fail_email_get_for("t1");
    for run in 1..=2 {
        j.sync_folder(trash).await.expect("catch-up");
        assert!(listed(&s, trash), "still listed after {run}");
        assert_eq!(s.store.first_sync_failures(trash).expect("count"), run);
    }
    j.sync_folder(trash).await.expect("third catch-up");
    assert!(!listed(&s, trash), "given up");
    assert!(subjects(&s.store, trash).is_empty());
    let asked = |s: &Setup| {
        s.server
            .failed_api_bodies()
            .iter()
            .chain(s.server.api_bodies().iter())
            .filter(|b| b.contains("Email/get") && b.contains("\"t1\""))
            .count()
    };
    let before = asked(&s);
    assert!(before > 0);
    j.sync_folder(trash).await.expect("sync after giving up");
    j.sync_folder(trash).await.expect("and again");
    assert_eq!(asked(&s), before, "t1 isn't asked for again");
}

/// #1934: a busy folder still gives up on an email the server always fails on:
/// each sync stores new mail too, which isn't progress on the left-out email.
#[tokio::test]
async fn a_busy_folder_still_gives_up_on_an_email_the_server_fails_on() {
    let s = setup().await;
    let (mut j, _, trash) = listed_trash(&s, &NoListener, &["t1"]).await;
    s.server.fail_email_get_for("t1");
    let asked = |s: &Setup| {
        s.server
            .failed_api_bodies()
            .iter()
            .chain(s.server.api_bodies().iter())
            .filter(|b| b.contains("Email/get") && b.contains("\"t1\""))
            .count()
    };
    for run in 1..=3u32 {
        let id = format!("n{run}");
        s.server.deliver(email(
            &id,
            "mb-trash",
            &format!("2026-11-27T0{run}:00:00Z"),
            false,
        ));
        j.sync_folder(trash).await.expect("sync");
        assert!(subjects(&s.store, trash).contains(&format!("Subject {id}")));
        assert_eq!(listed(&s, trash), run < 3, "listed after {run}");
        if run < 3 {
            assert_eq!(s.store.first_sync_failures(trash).expect("count"), run);
        }
    }
    let before = asked(&s);
    s.server
        .deliver(email("n4", "mb-trash", "2026-11-27T09:00:00Z", false));
    j.sync_folder(trash).await.expect("sync 4");
    assert_eq!(asked(&s), before, "t1 isn't asked for after the give-up");
}

/// Stops the server's `Email/get` (HTTP 500) once the first batch is stored,
/// after `arm`, and with `delete` deletes the rows of `folder` the run stored
/// as a local delete would (#1934). `db` is the syncer's store file, which the
/// listener opens on its own: a `Store` isn't `Sync`.
struct CutAfterOneBatch<'a> {
    server: &'a FakeJmap,
    db: std::path::PathBuf,
    folder: FolderId,
    delete: Option<&'static str>,
    armed: std::sync::atomic::AtomicBool,
}

impl mailcrane_core::events::EventListener for CutAfterOneBatch<'_> {
    fn on_event(&self, event: mailcrane_core::events::CoreEvent) {
        use std::sync::atomic::Ordering;
        if !matches!(
            event,
            mailcrane_core::events::CoreEvent::MessagesChanged { folder_id } if folder_id == self.folder
        ) || !self.armed.swap(false, Ordering::SeqCst)
        {
            return;
        }
        if let Some(subject) = self.delete {
            let store = Store::open(&self.db).expect("second handle");
            let ids: Vec<_> = store
                .list_messages(self.folder, 100, 0)
                .expect("list")
                .into_iter()
                .filter(|m| m.details.subject == subject)
                .map(|m| m.id)
                .collect();
            store.delete_message_rows(&ids).expect("delete");
        }
        self.server.fail_email_get();
    }
}

/// #1934: a first sync that stored a batch and then failed with a lasting
/// error made progress: the count starts again, even when the rows it stored
/// were deleted locally before the run ended, which the folder's row count
/// can't tell from no progress.
#[tokio::test]
async fn a_cut_first_sync_counts_what_it_stored() {
    for delete in [None, Some("Subject m1")] {
        let dir = tempfile::tempdir().expect("dir");
        let path = dir.path().join("m.db");
        let s = setup_with(Store::open(&path).expect("store")).await;
        s.server
            .deliver(email("m0", "mb-inbox", "2026-11-19T08:00:00Z", true));
        let inbox = half_synced_inbox(&s).await;
        // m2 is stored; m1 then m0 are missing. The server heals, then fails
        // after the next batch (m1).
        s.server.accept_api();
        assert_eq!(
            s.store.first_sync_failures(inbox).expect("count"),
            0,
            "m2 was progress"
        );
        // One failure counted already, so that a reset shows.
        s.store.bump_first_sync_failures(inbox).expect("bump");
        let cut = CutAfterOneBatch {
            server: &s.server,
            db: path.clone(),
            folder: inbox,
            delete,
            armed: std::sync::atomic::AtomicBool::new(true),
        };
        let mut j = syncer_with(&s, &cut).await;
        assert!(j.sync_folder(inbox).await.is_err(), "fails at m0");
        assert_eq!(
            s.store.first_sync_failures(inbox).expect("count"),
            0,
            "progress ({delete:?})"
        );
    }
}

/// #1934 review: a first sync with no state kept stores its batch, then the
/// read of a held email's state fails with a lasting error. The batch it
/// stored is progress, so the failure resets the count rather than adds to
/// it. Before the fix the failure arrived with nothing stored and was
/// counted.
#[tokio::test]
async fn a_failed_state_read_after_a_stored_batch_is_progress() {
    let s = setup().await;
    s.server.refuse_empty_get();
    s.server.omit_state_from_get(true);
    let inbox = half_synced_inbox(&s).await;
    s.server.accept_api();
    s.store.bump_first_sync_failures(inbox).expect("bump");
    // The empty get (refused) and the batch of m1 are answered; the state read of m2 then fails (500).
    s.server.fail_email_get_after(2);
    let mut j = syncer(&s).await;
    assert!(j.sync_folder(inbox).await.is_err(), "the state read fails");
    assert_eq!(subjects(&s.store, inbox), ["Subject m1", "Subject m2"]);
    assert_eq!(
        s.store.first_sync_failures(inbox).expect("count"),
        0,
        "the stored batch was progress"
    );
}

/// #1934: a first sync that stored nothing before a lasting failure is
/// counted, and the third marks the folder synced (#1347).
#[tokio::test]
async fn a_first_sync_that_stored_nothing_before_it_failed_is_counted() {
    let s = setup().await;
    let inbox = half_synced_inbox(&s).await;
    let mut j = syncer(&s).await;
    for run in 1..=3u32 {
        assert!(j.sync_folder(inbox).await.is_err(), "fails at m1");
        assert_eq!(s.store.first_sync_failures(inbox).expect("count"), run % 3);
    }
    assert!(is_synced(&s, inbox), "given up on the third");
}

/// #1912: a listed folder whose `Email/query` keeps failing with a lasting
/// error doesn't fail its syncs: new mail `Email/changes` brings in the same
/// pass is stored and announced, and the folder leaves the list after three
/// such runs.
#[tokio::test]
async fn a_catch_up_whose_query_keeps_failing_does_not_fail_the_sync() {
    let s = setup().await;
    let events = Events::default();
    let (mut j, inbox, trash) = listed_trash(&s, &events, &["t1"]).await;
    s.server.fail_email_query_with(500);
    for run in 1..=3u32 {
        let id = format!("n{run}");
        s.server.deliver(email(
            &id,
            "mb-inbox",
            &format!("2026-11-27T0{run}:00:00Z"),
            false,
        ));
        let announced = messages_changed(&events, inbox);
        j.sync_folder(trash).await.expect("not a sync error");
        assert!(subjects(&s.store, inbox).contains(&format!("Subject {id}")));
        assert!(messages_changed(&events, inbox) > announced, "announced");
        assert_eq!(s.store.first_sync_failures(trash).expect("count"), run);
        assert_eq!(listed(&s, trash), run < 3, "listed after {run}");
    }
    assert_eq!(sync_errors(&events), 0);
}

/// #1912: the same for a first sync run again in a marked folder while the
/// account has no Email state: it can't leave a list, so it keeps trying, but
/// it never fails the sync.
#[tokio::test]
async fn a_first_sync_run_again_whose_query_keeps_failing_does_not_fail_the_sync() {
    let s = setup().await;
    s.server.refuse_empty_get();
    let events = Events::default();
    let mut j = syncer_with(&s, &events).await;
    j.refresh_mailboxes().await.expect("mailboxes");
    let trash = folder_of(&s, "mb-trash");
    s.store.mark_folder_synced(trash).expect("synced");
    s.server.fail_email_query_with(500);
    for run in 1..=4u32 {
        j.sync_folder(trash).await.expect("not a sync error");
        assert_eq!(s.store.first_sync_failures(trash).expect("count"), run);
        assert!(is_synced(&s, trash));
    }
    assert_eq!(sync_errors(&events), 0);
    s.server.accept_api();
    s.server
        .deliver(email("t1", "mb-trash", "2026-11-26T08:00:00Z", false));
    j.sync_folder(trash).await.expect("healed");
    assert_eq!(subjects(&s.store, trash), ["Subject t1"]);
    assert_eq!(s.store.first_sync_failures(trash).expect("count"), 0);
}

/// #1912 self-review: an account or method error on a catch-up (`forbidden`)
/// is still reported, as a refused sign-in is, and isn't counted.
#[tokio::test]
async fn an_account_error_on_a_catch_up_is_reported_and_not_counted() {
    let s = setup().await;
    let events = Events::default();
    let (mut j, _, trash) = listed_trash(&s, &events, &["t1"]).await;
    s.server.fail_method_with("Email/query", "forbidden");
    assert!(j.sync_folder(trash).await.is_err());
    assert_eq!(s.store.first_sync_failures(trash).expect("count"), 0);
    assert!(listed(&s, trash));
}

/// #1929 review: the same error on the catch-up's `Email/get` is reported too,
/// not taken for emails the server fails on and given up after three syncs.
#[tokio::test]
async fn an_account_error_on_a_catch_up_fetch_is_reported_and_not_counted() {
    let s = setup().await;
    let (mut j, _, trash) = listed_trash(&s, &NoListener, &["t1", "t2"]).await;
    s.server.fail_method_with("Email/get", "forbidden");
    for _ in 0..4 {
        assert!(j.sync_folder(trash).await.is_err());
    }
    assert_eq!(s.store.first_sync_failures(trash).expect("count"), 0);
    assert!(listed(&s, trash));
    s.server.accept_api();
    j.sync_folder(trash).await.expect("healed");
    assert_eq!(subjects(&s.store, trash), ["Subject t1", "Subject t2"]);
}

/// #1912 self-review: runs again with no Email state count in the same column,
/// so the catch-up the account's first state lists the folder for starts its
/// count again rather than giving up on its first try.
#[tokio::test]
async fn a_folder_listed_after_failed_runs_again_gets_its_own_tries() {
    let s = setup().await;
    s.server.refuse_empty_get();
    let mut j = syncer(&s).await;
    let inbox = j
        .refresh_mailboxes()
        .await
        .expect("mailboxes")
        .expect("inbox");
    let trash = folder_of(&s, "mb-trash");
    s.store.mark_folder_synced(trash).expect("synced");
    s.server.fail_email_query_with(500);
    for _ in 0..4 {
        j.sync_folder(trash).await.expect("not a sync error");
    }
    assert_eq!(s.store.first_sync_failures(trash).expect("count"), 4);
    s.server.accept_api();
    s.server
        .deliver(email("t1", "mb-trash", "2026-11-26T08:00:00Z", false));
    s.server
        .deliver(email("i1", "mb-inbox", "2026-11-26T09:00:00Z", false));
    s.server.fail_email_get_for("t1");
    j.sync_folder(inbox).await.expect("inbox first sync");
    assert!(listed(&s, trash));
    assert_eq!(s.store.first_sync_failures(trash).expect("count"), 0);
    j.sync_folder(trash).await.expect("catch-up");
    assert!(listed(&s, trash), "a first try, not a give-up");
    assert_eq!(s.store.first_sync_failures(trash).expect("count"), 1);
}

/// #1912: a passing outage (503, 429) on a catch-up is still a sync error, and
/// it neither counts nor starts the count again; a lasting failure between
/// them counts.
#[tokio::test]
async fn a_passing_outage_on_a_catch_up_is_reported_and_not_counted() {
    let s = setup().await;
    let (mut j, _, trash) = listed_trash(&s, &NoListener, &["t1"]).await;
    s.server.fail_email_get_with(503);
    assert!(j.sync_folder(trash).await.is_err());
    s.server.accept_api();
    s.server.fail_email_query_with(429);
    assert!(j.sync_folder(trash).await.is_err());
    assert_eq!(s.store.first_sync_failures(trash).expect("count"), 0);
    assert!(listed(&s, trash));
    s.server.fail_email_query_with(500);
    j.sync_folder(trash)
        .await
        .expect("lasting: not a sync error");
    s.server.fail_email_query_with(503);
    assert!(j.sync_folder(trash).await.is_err());
    assert_eq!(s.store.first_sync_failures(trash).expect("count"), 1);
    assert!(listed(&s, trash));
    s.server.accept_api();
    j.sync_folder(trash).await.expect("healed");
    assert_eq!(subjects(&s.store, trash), ["Subject t1"]);
    assert!(!listed(&s, trash));
    assert_eq!(s.store.first_sync_failures(trash).expect("count"), 0);
}

/// #1907 self-review: mail a listed folder's catch-up stores arrived after the
/// folder was synced, so it notifies, even when a newer email reached the
/// folder through `Email/changes` first.
#[tokio::test]
async fn mail_a_catch_up_stores_notifies() {
    let s = setup_mailboxes(
        &[("mb-other", "Other", None)],
        vec![email("o1", "mb-other", "2026-11-20T08:00:00Z", false)],
    )
    .await;
    s.server.refuse_empty_get();
    let mut j = syncer(&s).await;
    let inbox = j
        .refresh_mailboxes()
        .await
        .expect("mailboxes")
        .expect("inbox");
    let other = folder_of(&s, "mb-other");
    j.sync_folder(inbox).await.expect("inbox first sync");
    let own = "alice@example.org";
    let first = s
        .store
        .take_new_mail(s.account, inbox, own, 0, 1_800_000_000, 50)
        .expect("first look");
    assert!(first.is_empty());

    s.server
        .deliver(email("x", "mb-inbox", "2026-11-26T08:00:00Z", false));
    // Other's batch keeps the state, which lists the Inbox.
    j.sync_folder(other).await.expect("other first sync");
    s.server
        .deliver(email("y", "mb-inbox", "2026-11-26T09:00:00Z", false));
    j.sync_folder(inbox).await.expect("catch-up");
    assert_eq!(subjects(&s.store, inbox), ["Subject x", "Subject y"]);
    let mut new: Vec<String> = s
        .store
        .take_new_mail(s.account, inbox, own, 0, 1_800_000_100, 50)
        .expect("new mail")
        .into_iter()
        .map(|m| m.subject)
        .collect();
    new.sort();
    assert_eq!(new, ["Subject x", "Subject y"]);
}

/// #1907 review: a folder that gave up its first sync (#1347) while the account
/// had no Email state holds its newest emails minus the ones the server failed
/// on. Its catch-up, once another folder keeps the state, stores those old
/// emails: they filled a gap, so they don't notify. An email newer than what
/// the folder held when it was listed still does, and so does an old one
/// `Email/changes` moves in before the catch-up (#1907 self-review).
#[tokio::test]
async fn old_mail_a_gave_up_folder_catches_up_does_not_notify() {
    let s = setup_mailboxes(
        &[("mb-other", "Other", None)],
        vec![
            email("a0", "mb-inbox", "2026-11-18T08:00:00Z", false),
            email("a1", "mb-inbox", "2026-11-19T08:00:00Z", false),
            email("a2", "mb-inbox", "2026-11-21T08:00:00Z", false),
            email("o1", "mb-other", "2026-11-20T08:00:00Z", false),
        ],
    )
    .await;
    s.server.refuse_empty_get();
    s.server.set_max_objects_in_get(1);
    s.server.fail_email_get_for("a1");
    let mut j = syncer(&s).await;
    let inbox = j
        .refresh_mailboxes()
        .await
        .expect("mailboxes")
        .expect("inbox");
    let other = folder_of(&s, "mb-other");
    assert!(j.sync_folder(inbox).await.is_err(), "a1's batch fails");
    assert_eq!(subjects(&s.store, inbox), ["Subject a2"]);
    // The account has no state, as with a server whose `Email/get` gives none.
    s.store
        .clear_jmap_state(s.account, "Email")
        .expect("no state");
    for _ in 0..3 {
        assert!(j.sync_folder(inbox).await.is_err());
    }
    assert!(is_synced(&s, inbox), "gave up");
    assert_eq!(s.store.jmap_state(s.account, "Email").expect("state"), None);
    let own = "alice@example.org";
    let first = s
        .store
        .take_new_mail(s.account, inbox, own, 0, 1_800_000_000, 50)
        .expect("first look");
    assert!(first.is_empty());

    s.server.accept_api();
    s.server
        .deliver(email("n", "mb-inbox", "2026-11-27T08:00:00Z", false));
    // Other's batch keeps the state, which lists the Inbox with what it holds.
    j.sync_folder(other).await.expect("other first sync");
    // Older than a2; `Email/changes` reports the move, before the catch-up.
    s.server.move_email("o1", "mb-other", "mb-inbox");
    j.sync_folder(inbox).await.expect("catch-up");
    let mut held = subjects(&s.store, inbox);
    held.sort();
    assert_eq!(
        held,
        [
            "Subject a0",
            "Subject a1",
            "Subject a2",
            "Subject n",
            "Subject o1"
        ]
    );
    let mut new: Vec<String> = s
        .store
        .take_new_mail(s.account, inbox, own, 0, 1_800_000_100, 50)
        .expect("new mail")
        .into_iter()
        .map(|m| m.subject)
        .collect();
    new.sort();
    assert_eq!(new, ["Subject n", "Subject o1"]);
}

/// #1907 review: a listed folder whose mailbox is destroyed leaves the
/// catch-up list, so the list shrinks and a reused folder id doesn't start out
/// listed.
#[tokio::test]
async fn a_destroyed_folder_leaves_the_catch_up_list() {
    let s = setup_mailboxes(
        &[("mb-trash", "Trash", None), ("mb-other", "Other", None)],
        vec![email("o1", "mb-other", "2026-11-20T08:00:00Z", false)],
    )
    .await;
    s.server.refuse_empty_get();
    let mut j = syncer(&s).await;
    let inbox = j
        .refresh_mailboxes()
        .await
        .expect("mailboxes")
        .expect("inbox");
    let trash = folder_of(&s, "mb-trash");
    let other = folder_of(&s, "mb-other");
    j.sync_folder(trash).await.expect("trash first sync");
    // Other's batch keeps the state, which lists the Trash.
    j.sync_folder(other).await.expect("other first sync");
    let list = s.store.jmap_state(s.account, "mailcrane:catch-up");
    assert_eq!(list.expect("list"), Some(trash.0.to_string()));
    assert!(s.server.remove_mailbox("mb-trash"));
    j.refresh_mailboxes().await.expect("mailboxes");
    j.sync_folder(inbox).await.expect("inbox first sync");
    let list = s.store.jmap_state(s.account, "mailcrane:catch-up");
    assert_eq!(list.expect("list"), None);
}

#[tokio::test]
async fn a_deleted_message_is_not_submitted_over_jmap_while_held() {
    // #1364: the JMAP send pass skips a message held after Delete; after
    // Undo it is submitted once.
    use mailcrane_core::outbox::{delete, enqueue, send_due, undo_delete};
    let s = sender(&[], &[]).await;
    let id = enqueue(&s.store, &s.draft("Deleted"), 0, NOW).expect("queued");
    delete(&s.store, id, NOW).expect("deleted");
    let report = send_due(&s.store, &s.secrets, s.account, &s.options(), NOW)
        .await
        .expect("send pass");
    assert_eq!((report.sent, report.remaining), (0, 0));
    assert!(s.server.submissions().is_empty(), "no EmailSubmission");

    assert!(undo_delete(&s.store, id, NOW + 1).expect("undo"));
    let report = send_due(&s.store, &s.secrets, s.account, &s.options(), NOW + 1)
        .await
        .expect("send pass");
    assert_eq!(report.sent, 1);
    assert_eq!(s.server.submissions().len(), 1, "submitted once");
}

/// Self-review on #1537: an encrypted message whose every recipient is a Bcc has no main message
/// to send, so its last Bcc copy, which the sender can read too, is filed in Sent.
#[tokio::test]
async fn an_encrypted_message_to_bcc_only_still_has_a_sent_copy() {
    use mailcrane_core::compose::ComposeSecurity;
    use mailcrane_core::pgp;
    use mailcrane_core::secret_at_rest::WrapPolicy;
    let s = sender(&[], &[]).await;
    let kw = mailcrane_testkit::MemoryKeyWrap::new();
    let alice = std::fs::read(format!(
        "{}/../../../tests/fixtures/pgp/alice.sec.asc",
        env!("CARGO_MANIFEST_DIR")
    ))
    .expect("alice's key");
    pgp::import(&s.store, &kw, &alice, None, None, WrapPolicy::Plain, 0).expect("import");
    let bob = mailcrane_pgp::generate("Bob <bob@example.net>")
        .expect("bob's key")
        .public_key_bytes()
        .expect("public");
    pgp::import(&s.store, &kw, &bob, None, None, WrapPolicy::Plain, 0).expect("import");
    let draft = mailcrane_core::compose::ComposeDraft {
        to: vec![],
        bcc: vec!["bob@example.net".into()],
        security: Some(ComposeSecurity {
            sign: false,
            encrypt: true,
            allow_unencrypted: false,
            scheme: Default::default(),
        }),
        ..s.draft("Bcc only")
    };
    let id =
        mailcrane_core::outbox::enqueue_protected(&s.store, &kw, &draft, None, 0, 1_800_000_000)
            .expect("queued");
    let outcome = s.send_queued(id, 1_800_000_000).await;
    assert!(
        matches!(outcome, mailcrane_core::outbox::SendOutcome::Sent { .. }),
        "{outcome:?}"
    );
    let submissions = s.server.submissions();
    assert_eq!(submissions.len(), 1, "bob's copy only");
    assert_eq!(submissions[0].rcpt_to, ["bob@example.net"]);
    assert_eq!(
        s.server.email_mailboxes(&submissions[0].email_id),
        Some(vec!["mb-sent".to_string()])
    );
    assert_eq!(s.outbox(id).sent_copy, mailcrane_store::SentCopy::Saved);
}

/// Fails the server (HTTP 500) once the first batch is stored (#1347).
struct FailTheServerAfterOneBatch<'a> {
    server: &'a FakeJmap,
    failed: std::sync::atomic::AtomicBool,
}

impl mailcrane_core::events::EventListener for FailTheServerAfterOneBatch<'_> {
    fn on_event(&self, event: mailcrane_core::events::CoreEvent) {
        use std::sync::atomic::Ordering;
        if matches!(
            event,
            mailcrane_core::events::CoreEvent::MessagesChanged { .. }
        ) && !self.failed.swap(true, Ordering::SeqCst)
        {
            self.server.fail_email_get();
        }
    }
}

fn is_synced(s: &Setup, folder: FolderId) -> bool {
    s.store
        .get_folder(folder)
        .expect("folder")
        .expect("exists")
        .details
        .uidvalidity
        .is_some()
}

/// An Inbox whose first sync stored the newest email (`m2`) and then failed with an error that
/// counts (HTTP 500), the server still failing.
async fn half_synced_inbox(s: &Setup) -> FolderId {
    s.server.set_max_objects_in_get(1);
    let failing = FailTheServerAfterOneBatch {
        server: &s.server,
        failed: std::sync::atomic::AtomicBool::new(false),
    };
    let mut j = syncer_with(s, &failing).await;
    let inbox = j
        .refresh_mailboxes()
        .await
        .expect("mailboxes")
        .expect("inbox");
    assert!(j.sync_folder(inbox).await.is_err(), "batch 2 fails");
    assert_eq!(s.store.count_folder_messages(inbox).expect("count"), 1);
    // The run stored a row: progress, so it isn't counted.
    assert_eq!(s.store.first_sync_failures(inbox).expect("count"), 0);
    assert!(!is_synced(s, inbox));
    inbox
}

/// #1347: the next first sync fetches only the emails the folder doesn't hold.
#[tokio::test]
async fn a_first_sync_resumes_with_the_emails_it_does_not_hold() {
    let s = setup().await;
    let inbox = half_synced_inbox(&s).await;
    s.server.accept_api();
    let before = s.server.api_bodies().len();
    let mut j = syncer(&s).await;
    j.sync_folder(inbox).await.expect("resumed");
    let gets: Vec<String> = s.server.api_bodies()[before..]
        .iter()
        .filter(|b| b.contains("Email/get") && b.contains("\"m"))
        .cloned()
        .collect();
    assert_eq!(gets.len(), 1, "one fetch: {gets:?}");
    assert!(gets[0].contains("\"m1\"") && !gets[0].contains("\"m2\""));
    assert_eq!(subjects(&s.store, inbox), ["Subject m1", "Subject m2"]);
    assert!(is_synced(&s, inbox));
    assert_eq!(s.store.first_sync_failures(inbox).expect("count"), 0);
}

/// #1347: a batch that always fails stops holding the folder back after three syncs.
#[tokio::test]
async fn a_first_sync_that_always_fails_gives_up_after_three_tries() {
    let s = setup().await;
    // Older than m1: the mail below the email the server chokes on.
    s.server
        .deliver(email("m0", "mb-inbox", "2026-11-19T08:00:00Z", true));
    let inbox = half_synced_inbox(&s).await;
    let mut j = syncer(&s).await;
    assert!(j.sync_folder(inbox).await.is_err());
    assert_eq!(s.store.first_sync_failures(inbox).expect("count"), 1);
    assert!(j.sync_folder(inbox).await.is_err());
    assert_eq!(s.store.first_sync_failures(inbox).expect("count"), 2);
    assert!(!is_synced(&s, inbox));
    assert!(j.sync_folder(inbox).await.is_err(), "still reports it");
    assert!(is_synced(&s, inbox), "given up");
    assert_eq!(s.store.first_sync_failures(inbox).expect("count"), 0);
    assert_eq!(subjects(&s.store, inbox), ["Subject m2"]);
    s.store
        .take_new_mail(s.account, inbox, "alice@example.org", 0, 1_800_000_000, 50)
        .expect("notifications work");
    // Scrolling for older mail: the server still fails on m1, as a real one would, and only on
    // m1 (the batch with it fails, a request for m0 alone works). m1 is left out, m0 loads.
    s.server.accept_api();
    s.server.fail_email_get_for("m1");
    s.server.set_max_objects_in_get(10);
    j.load_older(inbox, 10).await.expect("older");
    assert_eq!(subjects(&s.store, inbox), ["Subject m0", "Subject m2"]);
}

/// #1347 review: a run that stored rows made progress and isn't counted; it starts the count
/// again.
#[tokio::test]
async fn a_run_that_stored_rows_does_not_count_toward_giving_up() {
    let s = setup().await;
    s.server
        .deliver(email("m0", "mb-inbox", "2026-11-19T08:00:00Z", true));
    let inbox = half_synced_inbox(&s).await;
    let mut j = syncer(&s).await;
    assert!(j.sync_folder(inbox).await.is_err(), "fails at m1");
    assert_eq!(s.store.first_sync_failures(inbox).expect("count"), 1);
    // The server heals, then fails after one more batch: m1 is stored, m0 isn't.
    s.server.accept_api();
    let failing = FailTheServerAfterOneBatch {
        server: &s.server,
        failed: std::sync::atomic::AtomicBool::new(false),
    };
    let mut j = syncer_with(&s, &failing).await;
    assert!(j.sync_folder(inbox).await.is_err(), "fails at m0");
    assert_eq!(s.store.count_folder_messages(inbox).expect("count"), 2);
    assert_eq!(s.store.first_sync_failures(inbox).expect("count"), 0);
    assert!(!is_synced(&s, inbox));
}

/// #1347 review: an outage (503, 429) isn't the batch's fault: it neither counts nor resets.
#[tokio::test]
async fn a_passing_outage_does_not_count_toward_giving_up() {
    let s = setup().await;
    let inbox = half_synced_inbox(&s).await;
    let mut j = syncer(&s).await;
    assert!(j.sync_folder(inbox).await.is_err());
    assert_eq!(s.store.first_sync_failures(inbox).expect("count"), 1);
    for status in [503, 429, 502, 504, 503] {
        s.server.fail_email_get_with(status);
        assert!(j.sync_folder(inbox).await.is_err());
    }
    assert_eq!(
        s.store.first_sync_failures(inbox).expect("count"),
        1,
        "unchanged"
    );
    assert!(!is_synced(&s, inbox));
}

/// #1347 review: the migration clears the synced mark of folders that hold mail, and an email
/// another client moves into one of them before its first sync runs again must reach it.
#[tokio::test]
async fn an_email_moved_into_a_folder_waiting_for_its_rerun_is_stored() {
    let dir = tempfile::tempdir().expect("dir");
    let path = dir.path().join("m.db");
    let s = setup_with(Store::open(&path).expect("store")).await;
    let mut j = syncer(&s).await;
    let inbox = j
        .refresh_mailboxes()
        .await
        .expect("mailboxes")
        .expect("inbox");
    let sent = s
        .store
        .jmap_mailboxes(s.account)
        .expect("mailboxes")
        .into_iter()
        .find(|(_, m)| m == "mb-sent")
        .expect("sent")
        .0;
    j.sync_folder(inbox).await.expect("inbox");
    j.sync_folder(sent).await.expect("sent");
    assert_eq!(subjects(&s.store, sent), ["Subject s1"]);
    // What the migration does.
    rusqlite::Connection::open(&path)
        .expect("db")
        .execute("UPDATE folders SET uidvalidity = NULL", [])
        .expect("clear");
    s.server.move_email("m1", "mb-inbox", "mb-sent");
    j.sync_folder(inbox).await.expect("changes");
    assert_eq!(subjects(&s.store, sent), ["Subject m1", "Subject s1"]);
    assert_eq!(subjects(&s.store, inbox), ["Subject m2"]);
}

/// #1347: success after two counted failures starts the count again.
#[tokio::test]
async fn a_completed_first_sync_resets_the_failure_count() {
    let s = setup().await;
    let inbox = half_synced_inbox(&s).await;
    let mut j = syncer(&s).await;
    assert!(j.sync_folder(inbox).await.is_err());
    assert!(j.sync_folder(inbox).await.is_err());
    assert_eq!(s.store.first_sync_failures(inbox).expect("count"), 2);
    s.server.accept_api();
    j.sync_folder(inbox).await.expect("completes");
    assert_eq!(s.store.first_sync_failures(inbox).expect("count"), 0);
}

/// #1347: a folder holding nothing never gives up: a failing server is the server's trouble.
#[tokio::test]
async fn a_first_sync_failing_at_the_first_batch_never_gives_up() {
    let s = setup().await;
    let mut j = syncer(&s).await;
    let inbox = j
        .refresh_mailboxes()
        .await
        .expect("mailboxes")
        .expect("inbox");
    s.server.fail_email_get();
    for _ in 0..4 {
        assert!(j.sync_folder(inbox).await.is_err());
    }
    assert_eq!(s.store.first_sync_failures(inbox).expect("count"), 0);
    assert!(!is_synced(&s, inbox));
}

/// #1347: a refused account (HTTP 403) isn't the batch's fault and isn't counted.
#[tokio::test]
async fn a_refused_account_does_not_count_toward_giving_up() {
    let s = setup().await;
    s.server.set_max_objects_in_get(1);
    let losing = LoseTheServerAfterOneBatch {
        server: &s.server,
        lost: std::sync::atomic::AtomicBool::new(false),
    };
    let mut j = syncer_with(&s, &losing).await;
    let inbox = j
        .refresh_mailboxes()
        .await
        .expect("mailboxes")
        .expect("inbox");
    for _ in 0..4 {
        assert!(j.sync_folder(inbox).await.is_err());
    }
    assert_eq!(s.store.count_folder_messages(inbox).expect("count"), 1);
    assert_eq!(s.store.first_sync_failures(inbox).expect("count"), 0);
    assert!(!is_synced(&s, inbox));
}

/// #1348: a folder an older version marked synced after its first batch gets the rest once the
/// migration clears that mark, and what fills the gap doesn't notify.
#[tokio::test]
async fn a_folder_cut_off_before_the_fix_gets_its_gap_filled_without_notifying() {
    let dir = tempfile::tempdir().expect("dir");
    let path = dir.path().join("m.db");
    let s = setup_with(Store::open(&path).expect("store")).await;
    // An older, unread email: the gap.
    s.server
        .deliver(email("m0", "mb-inbox", "2026-11-19T08:00:00Z", false));
    let inbox = half_synced_inbox(&s).await;
    // Before #1335 the first stored email had marked the folder synced.
    s.store.mark_folder_synced(inbox).expect("old behaviour");
    let own = "alice@example.org";
    let first = s
        .store
        .take_new_mail(s.account, inbox, own, 0, 1_800_000_000, 50)
        .expect("primes");
    assert!(first.is_empty());
    // What the migration does.
    rusqlite::Connection::open(&path)
        .expect("db")
        .execute("UPDATE folders SET uidvalidity = NULL", [])
        .expect("clear");
    s.server.accept_api();
    let mut j = syncer(&s).await;
    j.sync_folder(inbox).await.expect("fills the gap");
    assert_eq!(
        subjects(&s.store, inbox),
        ["Subject m0", "Subject m1", "Subject m2"]
    );
    let quiet = s
        .store
        .take_new_mail(s.account, inbox, own, 0, 1_800_000_100, 50)
        .expect("take");
    assert!(
        quiet.is_empty(),
        "older mail filled in is not new: {quiet:?}"
    );
    // A genuinely new email still notifies.
    s.server
        .deliver(email("m3", "mb-inbox", "2026-11-26T08:00:00Z", false));
    j.sync_folder(inbox).await.expect("incremental");
    let new = s
        .store
        .take_new_mail(s.account, inbox, own, 0, 1_800_000_200, 50)
        .expect("take");
    assert_eq!(new.len(), 1);
}

/// #1448, #1456, #1457: a JMAP move names its destination, and the sync of
/// it stores the moved message there: counted, found by search (body text
/// too), and with the body it had, not downloaded again.
#[tokio::test]
async fn a_moved_message_is_synced_into_its_destination_with_its_body() {
    use mailcrane_core::actions::{apply_action, Action};
    use mailcrane_store::{BodyState, SearchFilter};
    let s = setup().await;
    let mut j = syncer(&s).await;
    let inbox = j
        .refresh_mailboxes()
        .await
        .expect("mailboxes")
        .expect("inbox");
    j.sync_folder(inbox).await.expect("sync");
    let m2 = s
        .store
        .list_messages(inbox, 10, 0)
        .expect("list")
        .into_iter()
        .find(|m| m.details.subject == "Subject m2")
        .expect("m2")
        .id;
    j.fetch_body(m2).await.expect("body");
    let trash = s
        .store
        .list_folders(s.account)
        .expect("folders")
        .into_iter()
        .find(|f| f.details.role == Some(FolderRole::Trash))
        .expect("trash")
        .id;
    assert!(s
        .store
        .list_messages(trash, 10, 0)
        .expect("list")
        .is_empty());

    apply_action(&s.store, &[m2], Action::Delete, 0, &NoListener).expect("delete");
    assert_eq!(s.store.count_unread(trash).expect("count"), 1, "queued");
    let report = j.replay_actions(0).await.expect("replay");
    assert_eq!(report.done, 1);
    assert_eq!(report.moved_into, vec![trash]);
    assert_eq!(
        s.store.moved_into_unsynced(s.account).expect("owed"),
        vec![trash]
    );
    let downloads =
        |paths: Vec<String>| paths.iter().filter(|p| p.starts_with("/download/")).count();
    let before = downloads(
        s.server
            .requests()
            .await
            .into_iter()
            .map(|r| r.path)
            .collect(),
    );
    j.sync_moved_into().await.expect("sync");
    assert!(s
        .store
        .moved_into_unsynced(s.account)
        .expect("owed")
        .is_empty());

    let rows = s.store.list_messages(trash, 10, 0).expect("list");
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].details.subject, "Subject m2");
    assert_eq!(rows[0].body_state, BodyState::Fetched);
    assert_eq!(s.store.count_unread(trash).expect("count"), 1, "stored");
    let body = s.store.get_body(rows[0].id).expect("read").expect("kept");
    assert!(String::from_utf8_lossy(&body).contains("Body m2"));
    let after = downloads(
        s.server
            .requests()
            .await
            .into_iter()
            .map(|r| r.path)
            .collect(),
    );
    assert_eq!(after, before, "no download");
    let found = s
        .store
        .search_messages(&SearchFilter {
            account: Some(s.account),
            account_name: None,
            folder: None,
            folder_name: None,
            folder_role: None,
            fts: Some("\"m2\"".into()),
            unread: false,
            flagged: false,
            has_attachment: false,
            labels: Vec::new(),
            after: None,
            before: None,
            limit: 50,
        })
        .expect("search");
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].details.folder_id, trash);
}

/// A server with an Inbox and `boxes` (id, name, parent id), holding
/// `emails`, and an account on it in a new store.
async fn setup_mailboxes(boxes: &[(&str, &str, Option<&str>)], emails: Vec<FakeEmail>) -> Setup {
    let mut builder = FakeJmap::builder().mailbox("mb-inbox", "Inbox", Some("inbox"), None);
    for (id, name, parent) in boxes {
        builder = builder.mailbox(id, name, None, *parent);
    }
    for e in emails {
        builder = builder.email(e);
    }
    let server = builder.start().await.expect("server");
    let store = Store::open_in_memory().expect("store");
    let account = store
        .insert_jmap_account(
            &NewAccount {
                display_name: "Alice".into(),
                email: "alice@example.org".into(),
                imap_host: String::new(),
                imap_port: 0,
                imap_security: Security::Tls,
                smtp_host: String::new(),
                smtp_port: 0,
                smtp_security: Security::Tls,
                username: "alice@example.org".into(),
            },
            &server.base_url(),
        )
        .expect("account");
    let config = ClientConfig {
        timeout: HANG_GUARD,
        extra_roots: vec![server.root_cert_der().to_vec()],
    };
    Setup {
        server,
        store,
        account,
        config,
    }
}

/// The folder mapped to `mailbox`.
fn folder_of(s: &Setup, mailbox: &str) -> FolderId {
    s.store
        .jmap_mailboxes(s.account)
        .expect("mailboxes")
        .into_iter()
        .find(|(_, m)| m == mailbox)
        .map(|(f, _)| f)
        .expect("mapped")
}

/// The account's folders as (path, shown name), sorted.
fn paths(s: &Setup) -> Vec<(String, String)> {
    let mut v: Vec<_> = s
        .store
        .list_folders(s.account)
        .expect("folders")
        .into_iter()
        .map(|f| (f.details.remote_name, f.details.display_name))
        .collect();
    v.sort();
    v
}

/// The `FolderChanged` folders sent so far.
fn changed_folders(events: &Events) -> Vec<FolderId> {
    events
        .0
        .lock()
        .expect("lock")
        .iter()
        .filter_map(|e| match e {
            mailcrane_core::events::CoreEvent::FolderChanged { folder_id } => Some(*folder_id),
            _ => None,
        })
        .collect()
}

/// #1431: a mailbox renamed by another client is the same folder under its
/// new name, with its messages and sync state, not a second folder; its id
/// never changes (RFC 8621 §2).
#[tokio::test]
async fn a_mailbox_renamed_elsewhere_keeps_its_folder() {
    let s = setup_mailboxes(
        &[("mb-work", "Work", None)],
        vec![email("w1", "mb-work", "2026-11-20T08:00:00Z", true)],
    )
    .await;
    let events = Events::default();
    let mut j = syncer_with(&s, &events).await;
    j.refresh_mailboxes().await.expect("refresh");
    let work = folder_of(&s, "mb-work");
    j.sync_folder(work).await.expect("sync");
    let synced = s.store.get_folder(work).expect("get").expect("folder");
    assert!(synced.details.uidvalidity.is_some(), "first sync done");

    assert!(s.server.rename_mailbox("mb-work", "Projects", None));
    j.refresh_mailboxes().await.expect("refresh again");
    assert_eq!(
        paths(&s),
        [
            ("Inbox".to_string(), "Inbox".to_string()),
            ("Projects".to_string(), "Projects".to_string())
        ]
    );
    assert_eq!(s.store.jmap_mailboxes(s.account).expect("rows").len(), 2);
    assert_eq!(folder_of(&s, "mb-work"), work, "the same folder");
    let renamed = s.store.get_folder(work).expect("get").expect("folder");
    assert_eq!(renamed.details.uidvalidity, synced.details.uidvalidity);
    assert_eq!(renamed.details.uidnext, synced.details.uidnext);
    assert_eq!(subjects(&s.store, work), ["Subject w1"]);
    assert_eq!(changed_folders(&events), [work]);
    assert_eq!(
        s.store
            .jmap_state(s.account, "Mailbox")
            .expect("state")
            .as_deref(),
        Some("mb-state-2")
    );
}

/// #1431: a mailbox moved under another, and a parent renamed: each folder
/// keeps its id and takes the new path, children included.
#[tokio::test]
async fn a_mailbox_moved_or_its_parent_renamed_keeps_its_folder() {
    let s = setup_mailboxes(
        &[
            ("mb-parent", "Parent", None),
            ("mb-work", "Work", None),
            ("mb-kid", "Kid", Some("mb-parent")),
        ],
        vec![],
    )
    .await;
    let mut j = syncer(&s).await;
    j.refresh_mailboxes().await.expect("refresh");
    let (parent, work, kid) = (
        folder_of(&s, "mb-parent"),
        folder_of(&s, "mb-work"),
        folder_of(&s, "mb-kid"),
    );
    assert!(s
        .server
        .rename_mailbox("mb-work", "Work", Some("mb-parent")));
    j.refresh_mailboxes().await.expect("moved");
    assert!(s.server.rename_mailbox("mb-parent", "Top", None));
    j.refresh_mailboxes().await.expect("parent renamed");
    let path = |f: FolderId| {
        s.store
            .get_folder(f)
            .expect("get")
            .expect("folder")
            .details
            .remote_name
    };
    assert_eq!(path(parent), "Top");
    assert_eq!(path(work), "Top/Work");
    assert_eq!(path(kid), "Top/Kid");
    assert_eq!(s.store.list_folders(s.account).expect("folders").len(), 4);
}

/// #1431: a mailbox deleted by another client takes its folder with it, and
/// the folder list is told; a new mailbox under the same name later is a
/// new folder with no sync state.
#[tokio::test]
async fn a_mailbox_deleted_elsewhere_removes_its_folder() {
    let s = setup_mailboxes(
        &[("mb-work", "Work", None)],
        vec![email("w1", "mb-work", "2026-11-20T08:00:00Z", true)],
    )
    .await;
    let events = Events::default();
    let mut j = syncer_with(&s, &events).await;
    j.refresh_mailboxes().await.expect("refresh");
    let work = folder_of(&s, "mb-work");
    j.sync_folder(work).await.expect("sync");

    assert!(s.server.remove_mailbox("mb-work"));
    j.refresh_mailboxes().await.expect("refresh again");
    assert!(s.store.get_folder(work).expect("get").is_none());
    assert_eq!(paths(&s), [("Inbox".to_string(), "Inbox".to_string())]);
    assert_eq!(changed_folders(&events), [work]);

    s.server.add_mailbox("mb-work-2", "Work", None);
    j.refresh_mailboxes().await.expect("re-created");
    let again = folder_of(&s, "mb-work-2");
    assert_ne!(again, work);
    let fresh = s.store.get_folder(again).expect("get").expect("folder");
    assert_eq!(fresh.details.uidvalidity, None, "never synced");
    assert_eq!(subjects(&s.store, again), Vec::<String>::new());
}

/// #1431: two mailboxes that swap names, and a chain (A→B, B→C), each keep
/// their folder and their own mail.
#[tokio::test]
async fn mailboxes_that_swap_or_chain_names_keep_their_folders() {
    let s = setup_mailboxes(
        &[("mb-a", "A", None), ("mb-b", "B", None)],
        vec![
            email("a1", "mb-a", "2026-11-20T08:00:00Z", true),
            email("b1", "mb-b", "2026-11-21T08:00:00Z", true),
        ],
    )
    .await;
    let mut j = syncer(&s).await;
    j.refresh_mailboxes().await.expect("refresh");
    let (a, b) = (folder_of(&s, "mb-a"), folder_of(&s, "mb-b"));
    j.sync_folder(a).await.expect("sync a");
    j.sync_folder(b).await.expect("sync b");
    let name = |f: FolderId| {
        s.store
            .get_folder(f)
            .expect("get")
            .expect("folder")
            .details
            .remote_name
    };

    assert!(s.server.rename_mailbox("mb-a", "B", None));
    assert!(s.server.rename_mailbox("mb-b", "A", None));
    j.refresh_mailboxes().await.expect("swapped");
    assert_eq!((name(a), name(b)), ("B".into(), "A".into()));

    // A chain: mb-b (now "A") to "B"'s place, mb-a (now "B") to "C".
    assert!(s.server.rename_mailbox("mb-a", "C", None));
    assert!(s.server.rename_mailbox("mb-b", "B", None));
    j.refresh_mailboxes().await.expect("chain");
    assert_eq!((name(a), name(b)), ("C".into(), "B".into()));
    assert_eq!(subjects(&s.store, a), ["Subject a1"]);
    assert_eq!(subjects(&s.store, b), ["Subject b1"]);
    assert_eq!(s.store.list_folders(s.account).expect("folders").len(), 3);
}

/// #1431: the inbox renamed is still found by its role.
#[tokio::test]
async fn a_renamed_inbox_is_still_the_inbox() {
    let s = setup_mailboxes(&[], vec![]).await;
    let mut j = syncer(&s).await;
    let inbox = j
        .refresh_mailboxes()
        .await
        .expect("refresh")
        .expect("inbox");
    assert!(s.server.rename_mailbox("mb-inbox", "Posteingang", None));
    assert_eq!(j.refresh_mailboxes().await.expect("again"), Some(inbox));
    assert_eq!(
        paths(&s),
        [("Posteingang".to_string(), "Posteingang".to_string())]
    );
}

/// #1431 review: a mailbox renamed to the path of a folder with no
/// mailbox, as an older version could leave one, keeps its own folder, and
/// the one in the way goes, rather than every refresh failing on the path.
#[tokio::test]
async fn a_rename_onto_a_folder_with_no_mailbox_takes_its_path() {
    let s = setup_mailboxes(&[("mb-work", "Work", None)], vec![]).await;
    let mut j = syncer(&s).await;
    j.refresh_mailboxes().await.expect("refresh");
    // A folder with no mailbox, as an older version could leave one.
    s.store
        .upsert_folder(&mailcrane_store::NewFolder {
            account_id: s.account,
            remote_name: "Projects".into(),
            display_name: "Projects".into(),
            delimiter: Some("/".into()),
            role: None,
            uidvalidity: None,
            uidnext: None,
            highestmodseq: None,
            is_subscribed: true,
            selectable: true,
            virtual_role: None,
        })
        .expect("unmapped folder");
    let work = folder_of(&s, "mb-work");

    assert!(s.server.rename_mailbox("mb-work", "Projects", None));
    s.server.add_mailbox("mb-new", "New", None);
    j.refresh_mailboxes().await.expect("refresh");
    assert_eq!(folder_of(&s, "mb-work"), work);
    assert_eq!(
        paths(&s),
        [
            ("Inbox".to_string(), "Inbox".to_string()),
            ("New".to_string(), "New".to_string()),
            ("Projects".to_string(), "Projects".to_string())
        ]
    );
    assert_eq!(s.store.jmap_mailboxes(s.account).expect("rows").len(), 3);
    assert_eq!(
        s.store
            .jmap_state(s.account, "Mailbox")
            .expect("state")
            .as_deref(),
        Some("mb-state-3")
    );
}

/// #1431: an install that kept two folders for one mailbox (a rename before
/// the fix stored the new path as a second folder) keeps the older one,
/// which the user's rules and queued moves point at, under the mailbox's
/// path, and drops the other (#1431 review).
#[tokio::test]
async fn a_stale_second_folder_of_a_mailbox_is_removed() {
    let s = setup_mailboxes(&[("mb-work", "Projects", None)], vec![]).await;
    let folder = |name: &str| mailcrane_store::NewFolder {
        account_id: s.account,
        remote_name: name.into(),
        display_name: name.into(),
        delimiter: Some("/".into()),
        role: None,
        uidvalidity: None,
        uidnext: None,
        highestmodseq: None,
        is_subscribed: true,
        selectable: true,
        virtual_role: None,
    };
    let stale = s.store.upsert_folder(&folder("Work")).expect("stale");
    let current = s.store.upsert_folder(&folder("Projects")).expect("current");
    s.store
        .set_jmap_mailbox(stale, "mb-work")
        .expect("map stale");
    s.store
        .set_jmap_mailbox(current, "mb-work")
        .expect("map current");
    let events = Events::default();
    let mut j = syncer_with(&s, &events).await;
    j.refresh_mailboxes().await.expect("refresh");
    assert_eq!(folder_of(&s, "mb-work"), stale);
    assert!(s.store.get_folder(current).expect("get").is_none());
    assert_eq!(
        paths(&s),
        [
            ("Inbox".to_string(), "Inbox".to_string()),
            ("Projects".to_string(), "Projects".to_string())
        ]
    );
    assert_eq!(s.store.jmap_mailboxes(s.account).expect("rows").len(), 2);
    assert_eq!(changed_folders(&events), [current, stale]);
}

/// #1434: a mailbox name holding `/` is its own folder, escaped in the path,
/// and doesn't merge with a child mailbox of the same path.
#[tokio::test]
async fn a_name_with_a_slash_is_its_own_folder() {
    let s = setup_mailboxes(
        &[
            ("m1", "a", None),
            ("m2", "b", Some("m1")),
            ("m3", "a/b", None),
            ("m4", "50%", None),
        ],
        vec![
            email("e1", "m1", "2026-11-20T08:00:00Z", true),
            email("e2", "m2", "2026-11-21T08:00:00Z", true),
            email("e3", "m3", "2026-11-22T08:00:00Z", true),
        ],
    )
    .await;
    let mut j = syncer(&s).await;
    j.refresh_mailboxes().await.expect("refresh");
    assert_eq!(
        paths(&s),
        [
            ("50%25".to_string(), "50%".to_string()),
            ("Inbox".to_string(), "Inbox".to_string()),
            ("a".to_string(), "a".to_string()),
            ("a%2Fb".to_string(), "a/b".to_string()),
            ("a/b".to_string(), "b".to_string()),
        ]
    );
    for (mailbox, subject) in [
        ("m1", "Subject e1"),
        ("m2", "Subject e2"),
        ("m3", "Subject e3"),
    ] {
        let folder = folder_of(&s, mailbox);
        j.sync_folder(folder).await.expect("sync");
        assert_eq!(subjects(&s.store, folder), [subject], "{mailbox}");
    }
}

/// #1434: renaming "a" sends the server the plain name and moves only its
/// real child; the top-level "a/b" stays where it is. A folder created
/// under it gets an ordinary path.
#[tokio::test]
async fn renaming_a_parent_leaves_a_slashed_name_alone() {
    use mailcrane_core::folder_admin::{plan_create, plan_rename};
    let s = setup_mailboxes(
        &[
            ("m1", "a", None),
            ("m2", "b", Some("m1")),
            ("m3", "a/b", None),
        ],
        vec![],
    )
    .await;
    let mut j = syncer(&s).await;
    j.refresh_mailboxes().await.expect("refresh");
    let (a, child, slashed) = (
        folder_of(&s, "m1"),
        folder_of(&s, "m2"),
        folder_of(&s, "m3"),
    );
    let folders = s.store.list_folders(s.account).expect("folders");
    let plan = plan_create(&folders, s.account, Some(a), "Work", None).expect("plan create");
    assert_eq!(plan.remote_name, "a/Work");
    j.create_folder(&plan, Some(a)).await.expect("create");

    let folders = s.store.list_folders(s.account).expect("folders");
    let plan = plan_rename(&folders, a, "c").expect("plan rename");
    j.rename_folder(a, &plan).await.expect("rename");
    let m1 = s
        .server
        .mailboxes()
        .into_iter()
        .find(|m| m.id == "m1")
        .expect("m1");
    assert_eq!(m1.name, "c");
    let get = |f: FolderId| s.store.get_folder(f).expect("get").expect("folder").details;
    assert_eq!(get(child).remote_name, "c/b");
    assert_eq!(get(child).display_name, "b");
    assert_eq!(get(slashed).remote_name, "a%2Fb");
    assert_eq!(get(slashed).display_name, "a/b");
    // The server's own list agrees: nothing moves on the next refresh.
    let before = paths(&s);
    j.refresh_mailboxes().await.expect("refresh again");
    assert_eq!(paths(&s), before);
}

/// #1434: an install that stored "a/b" for the mailbox named "a/b" renames
/// that folder in place and gives the real child "b" its own folder. The
/// renamed folder may hold the child's mail too, so it fills again from the
/// server (#1434 review).
#[tokio::test]
async fn an_upgraded_slashed_folder_is_renamed_in_place() {
    let s = setup_mailboxes(
        &[
            ("m1", "a", None),
            ("m2", "b", Some("m1")),
            ("m3", "a/b", None),
        ],
        vec![email("e3", "m3", "2026-11-22T08:00:00Z", true)],
    )
    .await;
    // What a refresh before the fix stored: one "a/b" folder, mapped to the
    // last mailbox listed at that path.
    let old = s
        .store
        .upsert_folder(&mailcrane_store::NewFolder {
            account_id: s.account,
            remote_name: "a/b".into(),
            display_name: "a/b".into(),
            delimiter: Some("/".into()),
            role: None,
            uidvalidity: None,
            uidnext: None,
            highestmodseq: None,
            is_subscribed: true,
            selectable: true,
            virtual_role: None,
        })
        .expect("old folder");
    s.store.set_jmap_mailbox(old, "m3").expect("map");
    let mut j = syncer(&s).await;
    j.sync_folder(old).await.expect("sync old");
    assert_eq!(subjects(&s.store, old), ["Subject e3"]);
    let synced = s
        .store
        .get_folder(old)
        .expect("get")
        .expect("folder")
        .details;

    j.refresh_mailboxes().await.expect("refresh");
    assert_eq!(folder_of(&s, "m3"), old, "renamed in place");
    let now = s
        .store
        .get_folder(old)
        .expect("get")
        .expect("folder")
        .details;
    assert_eq!(now.remote_name, "a%2Fb");
    assert!(synced.uidvalidity.is_some());
    assert_eq!(now.uidvalidity, None, "fills again");
    assert!(subjects(&s.store, old).is_empty());
    j.sync_folder(old).await.expect("sync again");
    assert_eq!(subjects(&s.store, old), ["Subject e3"]);
    let child = folder_of(&s, "m2");
    assert_ne!(child, old);
    assert_eq!(
        s.store
            .get_folder(child)
            .expect("get")
            .expect("folder")
            .details
            .remote_name,
        "a/b"
    );
}

/// #1434 review, round 2: a mailbox named "a/b" created after the upgrade
/// shared nothing with the child "b" of "a": the child's mail and queued
/// actions stay, and nothing is reported as reset.
#[tokio::test]
async fn a_slashed_mailbox_created_later_leaves_its_neighbour_alone() {
    use mailcrane_core::actions::{apply_action, Action};
    use mailcrane_core::events::{CoreEvent, SyncErrorKind};
    let s = setup_mailboxes(
        &[("m1", "a", None), ("m2", "b", Some("m1"))],
        vec![email("e2", "m2", "2026-11-21T08:00:00Z", true)],
    )
    .await;
    let events = Events::default();
    let mut j = syncer_with(&s, &events).await;
    j.refresh_mailboxes().await.expect("refresh");
    let child = folder_of(&s, "m2");
    j.sync_folder(child).await.expect("sync child");
    let message = s.store.list_messages(child, 10, 0).expect("list")[0].id;
    apply_action(&s.store, &[message], Action::Flag, 0, &NoListener).expect("flag");
    assert_eq!(s.store.count_pending_ops(s.account).expect("count"), 1);

    s.server.add_mailbox("m3", "a/b", None);
    j.refresh_mailboxes().await.expect("refresh again");
    assert_ne!(folder_of(&s, "m3"), child);
    assert_eq!(subjects(&s.store, child), ["Subject e2"], "kept");
    assert_eq!(
        s.store.count_pending_ops(s.account).expect("count"),
        1,
        "still queued"
    );
    let reset = events.0.lock().expect("lock").iter().any(|e| {
        matches!(
            e,
            CoreEvent::ActionFailed {
                reason: SyncErrorKind::FolderReset,
                ..
            }
        )
    });
    assert!(!reset, "no action failed");
}

/// #1434 review: an install whose one "a/b" folder held both the child
/// "b"'s mail and the mailbox named "a/b"'s, mapped to the child, fills
/// that folder again, so the other mailbox's mail leaves it for its own.
#[tokio::test]
async fn a_folder_two_mailboxes_shared_fills_again() {
    let s = setup_mailboxes(
        &[
            ("m1", "a", None),
            ("m2", "b", Some("m1")),
            ("m3", "a/b", None),
        ],
        vec![
            email("e2", "m2", "2026-11-21T08:00:00Z", true),
            email("e3", "m3", "2026-11-22T08:00:00Z", true),
        ],
    )
    .await;
    // Before the fix: one "a/b" folder, synced while mapped to m3, then
    // mapped to m2, listed last.
    let old = s
        .store
        .upsert_folder(&mailcrane_store::NewFolder {
            account_id: s.account,
            remote_name: "a/b".into(),
            display_name: "a/b".into(),
            delimiter: Some("/".into()),
            role: None,
            uidvalidity: None,
            uidnext: None,
            highestmodseq: None,
            is_subscribed: true,
            selectable: true,
            virtual_role: None,
        })
        .expect("old folder");
    s.store.set_jmap_mailbox(old, "m3").expect("map m3");
    let mut j = syncer(&s).await;
    j.sync_folder(old).await.expect("sync old");
    s.store.set_jmap_mailbox(old, "m2").expect("map m2");
    assert_eq!(subjects(&s.store, old), ["Subject e3"]);

    j.refresh_mailboxes().await.expect("refresh");
    assert_eq!(folder_of(&s, "m2"), old, "the child keeps it");
    assert!(subjects(&s.store, old).is_empty(), "forgotten");
    let slashed = folder_of(&s, "m3");
    assert_ne!(slashed, old);
    j.sync_folder(old).await.expect("sync child");
    j.sync_folder(slashed).await.expect("sync slashed");
    assert_eq!(subjects(&s.store, old), ["Subject e2"]);
    assert_eq!(subjects(&s.store, slashed), ["Subject e3"]);
    // Once settled, a refresh forgets nothing.
    j.refresh_mailboxes().await.expect("refresh again");
    assert_eq!(subjects(&s.store, old), ["Subject e2"]);
    assert_eq!(subjects(&s.store, slashed), ["Subject e3"]);
}

// ---- Text indexing without the download (#2052 part C) ----

/// The fake server's inbox mailbox id.
const TEXT_INBOX: &str = "mb-inbox";

/// An email of over 1 MiB: 2 KiB of text ending in `word`, then a large
/// attachment.
fn big_with_attachment(id: &str, word: &str) -> FakeEmail {
    let mut text = String::new();
    while text.len() < 2048 {
        text.push_str("filler words for the text part ");
    }
    text.push_str(word);
    let line = "QUJDREVGR0hJSktMTU5PUFFSU1RVVldYWVphYmNkZWZnaGlqa2xtbm9wcXJzdHV2\r\n";
    let attachment = line.repeat(1_200_000 / line.len());
    let raw = format!(
        "From: ana@example.org\r\nTo: alice@example.org\r\nSubject: Photo {id}\r\n\
         MIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=\"bb\"\r\n\r\n\
         --bb\r\nContent-Type: text/plain; charset=utf-8\r\n\r\n{text}\r\n\
         --bb\r\nContent-Type: image/jpeg\r\nContent-Transfer-Encoding: base64\r\n\
         Content-Disposition: attachment; filename=\"photo.jpg\"\r\n\r\n{attachment}--bb--\r\n"
    );
    FakeEmail {
        raw,
        ..email(id, TEXT_INBOX, "2024-01-01T10:00:00Z", false)
    }
}

/// An email whose whole raw message is `raw`.
fn email_raw(id: &str, raw: &str) -> FakeEmail {
    FakeEmail {
        raw: raw.into(),
        ..email(id, TEXT_INBOX, "2024-01-01T10:00:00Z", false)
    }
}

/// A store and server holding `emails`, with the inbox synced.
async fn text_setup(emails: Vec<FakeEmail>) -> (Setup, FolderId) {
    let store = Store::open_in_memory().expect("store");
    let mut builder = FakeJmap::builder();
    for e in emails {
        builder = builder.email(e);
    }
    let server = builder.start().await.expect("server");
    let account = store
        .insert_jmap_account(
            &NewAccount {
                display_name: "Alice".into(),
                email: "alice@example.org".into(),
                imap_host: String::new(),
                imap_port: 0,
                imap_security: Security::Tls,
                smtp_host: String::new(),
                smtp_port: 0,
                smtp_security: Security::Tls,
                username: "alice@example.org".into(),
            },
            &server.base_url(),
        )
        .expect("account");
    let config = ClientConfig {
        timeout: HANG_GUARD,
        extra_roots: vec![server.root_cert_der().to_vec()],
    };
    let s = Setup {
        server,
        store,
        account,
        config,
    };
    let inbox = {
        let mut j = syncer(&s).await;
        let inbox = j
            .refresh_mailboxes()
            .await
            .expect("mailboxes")
            .expect("inbox");
        j.sync_folder(inbox).await.expect("sync");
        inbox
    };
    (s, inbox)
}

/// Runs the text pass over the whole inbox, as the background job does:
/// the rows written.
async fn index_text(s: &Setup, inbox: FolderId) -> usize {
    use mailcrane_core::sync::text_index::candidates;
    let mut j = syncer(s).await;
    let mut skip = std::collections::HashSet::new();
    let mut saved = 0;
    loop {
        let todo = candidates(&s.store, inbox, 20, &skip).expect("candidates");
        if todo.is_empty() {
            break;
        }
        let outcome = j.text_batch(&todo).await.expect("text batch");
        saved += outcome.saved;
        skip.extend(outcome.tried);
    }
    saved
}

fn text_found(store: &Store, inbox: FolderId, word: &str) -> Vec<String> {
    store
        .search_messages(&text_filter(inbox, word))
        .expect("search")
        .into_iter()
        .map(|m| m.details.subject)
        .collect()
}

fn text_filter(inbox: FolderId, word: &str) -> mailcrane_store::SearchFilter {
    mailcrane_store::SearchFilter {
        account: None,
        account_name: None,
        folder: Some(inbox),
        folder_name: None,
        folder_role: None,
        fts: Some(format!("\"{word}\"")),
        unread: false,
        flagged: false,
        has_attachment: false,
        labels: Vec::new(),
        after: None,
        before: None,
        limit: 10,
    }
}

/// Messages of `inbox` whose text was never searched.
fn unsearched(store: &Store, inbox: FolderId) -> u64 {
    store
        .count_unsearched_text(&mailcrane_store::SearchFilter {
            fts: None,
            ..text_filter(inbox, "")
        })
        .expect("count")
}

async fn downloads(s: &Setup) -> usize {
    s.server
        .requests()
        .await
        .into_iter()
        .filter(|r| r.path.starts_with("/download/"))
        .count()
}

#[tokio::test]
async fn text_of_a_big_email_is_found_without_downloading_it() {
    let (s, inbox) = text_setup(vec![big_with_attachment("b1", "aardwolf")]).await;
    assert!(text_found(&s.store, inbox, "aardwolf").is_empty());
    assert_eq!(unsearched(&s.store, inbox), 1);

    assert_eq!(index_text(&s, inbox).await, 1);
    assert_eq!(text_found(&s.store, inbox, "aardwolf"), ["Subject b1"]);
    assert_eq!(unsearched(&s.store, inbox), 0);
    assert_eq!(downloads(&s).await, 0, "no blob download");
    let row = s
        .store
        .list_messages(inbox, 1, 0)
        .expect("list")
        .pop()
        .expect("row");
    assert_eq!(row.body_state, mailcrane_store::BodyState::None);
    assert!(
        row.details.snippet.contains("filler"),
        "{}",
        row.details.snippet
    );
    // The attachment's base64 is not text.
    assert!(text_found(
        &s.store,
        inbox,
        "QUJDREVGR0hJSktMTU5PUFFSU1RVVldYWVphYmNkZWZnaGlqa2xtbm9wcXJzdHV2"
    )
    .is_empty());
    // Nothing is asked for again.
    assert_eq!(index_text(&s, inbox).await, 0);
}

#[tokio::test]
async fn text_cut_at_the_value_cap_is_left_to_the_download() {
    let mut text = "quokka ".to_string();
    text.push_str(&"x".repeat(mailcrane_jmap::TEXT_VALUE_MAX_BYTES));
    let raw = format!("From: ana@example.org\r\nSubject: Long\r\n\r\n{text}\r\n");
    let (s, inbox) = text_setup(vec![email_raw("l1", &raw)]).await;
    assert_eq!(index_text(&s, inbox).await, 1);
    // `isTruncated`: no text is indexed from the cut value, and the row is
    // not asked for again; the body download still indexes it whole.
    assert!(text_found(&s.store, inbox, "quokka").is_empty());
    assert_eq!(unsearched(&s.store, inbox), 0);
    assert_eq!(downloads(&s).await, 0);
}

/// An email whose text has `near` at its start and `far` past the first
/// 16 KiB (#2454).
fn long_text_email(id: &str, near: &str, far: &str) -> FakeEmail {
    let filler = "filler words for the text part ".repeat(700);
    let raw = format!("From: ana@example.org\r\nSubject: Long\r\n\r\n{near} {filler} {far}\r\n");
    email_raw(id, &raw)
}

/// What an `Email/get` for text asked of `maxBodyValueBytes`, in order.
fn text_value_asks(s: &Setup) -> Vec<u64> {
    s.server
        .api_bodies()
        .iter()
        .filter_map(|body| {
            let v: serde_json::Value = serde_json::from_str(body).expect("json");
            let args = &v["methodCalls"][0][1];
            (args["fetchTextBodyValues"] == true)
                .then(|| args["maxBodyValueBytes"].as_u64().unwrap_or(0))
        })
        .collect()
}

/// #2454: an email whose answer is over the call cap at the usual value
/// size is asked for again with smaller values, and its text is found,
/// when it fits them, without a download.
#[tokio::test]
async fn text_of_an_email_over_the_cap_is_found_by_asking_for_smaller_values() {
    use mailcrane_jmap::{MAX_CALL_RESPONSE_BYTES, TEXT_VALUE_MAX_BYTES, TEXT_VALUE_RETRY_BYTES};
    let raw = "From: ana@example.org\r\nSubject: Short\r\n\r\nnarwhal and pangolin\r\n";
    let (s, inbox) = text_setup(vec![email_raw("o1", raw)]).await;
    s.server.pad_email_unless_asked_small(
        "o1",
        MAX_CALL_RESPONSE_BYTES + 1,
        TEXT_VALUE_RETRY_BYTES,
    );
    assert_eq!(index_text(&s, inbox).await, 1);
    assert_eq!(text_found(&s.store, inbox, "narwhal"), ["Subject o1"]);
    assert_eq!(text_found(&s.store, inbox, "pangolin"), ["Subject o1"]);
    assert_eq!(unsearched(&s.store, inbox), 0);
    assert_eq!(downloads(&s).await, 0, "no blob download");
    assert_eq!(
        text_value_asks(&s),
        [TEXT_VALUE_MAX_BYTES as u64, TEXT_VALUE_RETRY_BYTES as u64]
    );
    assert_eq!(index_text(&s, inbox).await, 0, "not asked for again");
}

/// #2454: an email over the call cap at the usual size whose text is cut
/// at the smaller one is read from its download, whole: a word past the
/// first 16 KiB is found.
#[tokio::test]
async fn text_of_an_email_cut_at_the_smaller_value_is_read_from_its_download() {
    use mailcrane_jmap::{MAX_CALL_RESPONSE_BYTES, TEXT_VALUE_RETRY_BYTES};
    let (s, inbox) = text_setup(vec![long_text_email("o1", "narwhal", "pangolin")]).await;
    s.server.pad_email_unless_asked_small(
        "o1",
        MAX_CALL_RESPONSE_BYTES + 1,
        TEXT_VALUE_RETRY_BYTES,
    );
    assert_eq!(index_text(&s, inbox).await, 1);
    assert_eq!(text_found(&s.store, inbox, "narwhal"), ["Subject o1"]);
    assert_eq!(text_found(&s.store, inbox, "pangolin"), ["Subject o1"]);
    assert_eq!(unsearched(&s.store, inbox), 0);
    assert_eq!(downloads(&s).await, 1);
    assert_eq!(index_text(&s, inbox).await, 0, "not asked for again");
    assert_eq!(downloads(&s).await, 1);
}

/// #2454: a server that ignores `maxBodyValueBytes` answers the second ask
/// whole too, so an email over the cap is read from its download.
#[tokio::test]
async fn a_server_ignoring_the_value_size_leaves_an_over_cap_email_to_its_download() {
    use mailcrane_jmap::{MAX_CALL_RESPONSE_BYTES, TEXT_VALUE_RETRY_BYTES};
    let (s, inbox) = text_setup(vec![long_text_email("o1", "narwhal", "pangolin")]).await;
    s.server.pad_email_unless_asked_small(
        "o1",
        MAX_CALL_RESPONSE_BYTES + 1,
        TEXT_VALUE_RETRY_BYTES,
    );
    s.server.ignore_max_body_value_bytes();
    assert_eq!(index_text(&s, inbox).await, 1);
    assert_eq!(text_found(&s.store, inbox, "pangolin"), ["Subject o1"]);
    assert_eq!(downloads(&s).await, 1);
}

/// #2454: a download the server refuses leaves that email without a state
/// (asked again later) and doesn't stop the others behind it.
#[tokio::test]
async fn a_refused_download_for_text_leaves_that_email_for_later() {
    use mailcrane_jmap::MAX_CALL_RESPONSE_BYTES;
    let (s, inbox) = text_setup(vec![
        long_text_email("o1", "alpaca", "unused"),
        long_text_email("o2", "bison", "unused"),
    ])
    .await;
    s.server.pad_email("o1", MAX_CALL_RESPONSE_BYTES + 1);
    s.server.pad_email("o2", MAX_CALL_RESPONSE_BYTES + 1);
    s.server.refuse_download("blob-o1");
    index_text(&s, inbox).await;
    assert_eq!(unsearched(&s.store, inbox), 1);
    assert_eq!(text_found(&s.store, inbox, "bison").len(), 1);
    assert!(text_found(&s.store, inbox, "alpaca").is_empty());
}

/// #2454: an HTML-only email read from its download gives its visible
/// words, not its markup.
#[tokio::test]
async fn text_of_an_html_only_email_over_the_cap_is_its_visible_words() {
    use mailcrane_jmap::MAX_CALL_RESPONSE_BYTES;
    let raw =
        "From: ana@example.org\r\nSubject: Page\r\nContent-Type: text/html; charset=utf-8\r\n\r\n\
               <html><body><p class=\"zzmarkup\">Visible okapi words</p></body></html>\r\n";
    let (s, inbox) = text_setup(vec![email_raw("h1", raw)]).await;
    s.server.pad_email("h1", MAX_CALL_RESPONSE_BYTES + 1);
    assert_eq!(index_text(&s, inbox).await, 1);
    assert_eq!(text_found(&s.store, inbox, "okapi"), ["Subject h1"]);
    assert!(text_found(&s.store, inbox, "zzmarkup").is_empty());
    assert_eq!(downloads(&s).await, 1);
}

/// #2454: an encrypted email over the cap at the usual size is never
/// downloaded for its text, and nothing of it is indexed.
#[tokio::test]
async fn an_encrypted_email_over_the_cap_is_never_downloaded_for_its_text() {
    use mailcrane_jmap::{MAX_CALL_RESPONSE_BYTES, TEXT_VALUE_RETRY_BYTES};
    let raw = "From: ana@example.org\r\nSubject: Secret\r\n\
               Content-Type: multipart/encrypted; protocol=\"application/pgp-encrypted\"; boundary=\"b\"\r\n\r\n\
               --b\r\nContent-Type: application/pgp-encrypted\r\n\r\nVersion: 1\r\n\
               --b\r\nContent-Type: application/octet-stream\r\n\r\nunicorn\r\n--b--\r\n";
    let (s, inbox) = text_setup(vec![email_raw("x1", raw)]).await;
    s.server.pad_email_unless_asked_small(
        "x1",
        MAX_CALL_RESPONSE_BYTES + 1,
        TEXT_VALUE_RETRY_BYTES,
    );
    assert_eq!(index_text(&s, inbox).await, 1);
    assert!(text_found(&s.store, inbox, "unicorn").is_empty());
    assert_eq!(unsearched(&s.store, inbox), 0);
    assert_eq!(downloads(&s).await, 0);
}

/// #2454: at most `TEXT_BLOB_FALLBACKS` (4) emails are downloaded per text
/// batch; the others keep no state, and a later batch downloads them.
#[tokio::test]
async fn at_most_four_emails_per_batch_are_downloaded_for_their_text() {
    use mailcrane_core::sync::text_index::candidates;
    use mailcrane_jmap::MAX_CALL_RESPONSE_BYTES;
    let words = ["alpaca", "bison", "civet", "dugong", "eland", "ferret"];
    let emails = words
        .iter()
        .enumerate()
        .map(|(i, w)| long_text_email(&format!("o{i}"), w, "unused"))
        .collect();
    let (s, inbox) = text_setup(emails).await;
    for i in 0..words.len() {
        s.server
            .pad_email(&format!("o{i}"), MAX_CALL_RESPONSE_BYTES + 1);
    }
    let mut j = syncer(&s).await;
    let todo = candidates(&s.store, inbox, 20, &std::collections::HashSet::new()).expect("todo");
    assert_eq!(todo.len(), 6);
    let outcome = j.text_batch(&todo).await.expect("text batch");
    assert_eq!((outcome.saved, outcome.tried.len()), (4, 4));
    assert_eq!(downloads(&s).await, 4);
    assert_eq!(unsearched(&s.store, inbox), 2);
    // The next batch takes the other two.
    let skip: std::collections::HashSet<_> = outcome.tried.into_iter().collect();
    let todo = candidates(&s.store, inbox, 20, &skip).expect("todo");
    assert_eq!(todo.len(), 2);
    let outcome = j.text_batch(&todo).await.expect("text batch");
    assert_eq!((outcome.saved, outcome.tried.len()), (2, 2));
    assert_eq!(downloads(&s).await, 6);
    assert_eq!(unsearched(&s.store, inbox), 0);
    for w in words {
        assert_eq!(text_found(&s.store, inbox, w).len(), 1, "{w}");
    }
}

/// Six emails over the call cap at both value sizes, and a syncer that has
/// run one text batch over them (#3173): four are indexed by download, and
/// the two past the slots, returned with the store, were left for later.
async fn six_over_the_cap_after_one_batch(
    s: &Setup,
    inbox: FolderId,
) -> (
    JmapSyncer<'_>,
    Vec<mailcrane_core::sync::prefetch::Candidate>,
) {
    use mailcrane_core::sync::text_index::candidates;
    use mailcrane_jmap::MAX_CALL_RESPONSE_BYTES;
    for i in 0..6 {
        s.server
            .pad_email(&format!("o{i}"), MAX_CALL_RESPONSE_BYTES + 1);
    }
    let mut j = syncer(s).await;
    let todo = candidates(&s.store, inbox, 20, &std::collections::HashSet::new()).expect("todo");
    assert_eq!(todo.len(), 6);
    let outcome = j.text_batch(&todo).await.expect("text batch");
    assert_eq!((outcome.saved, outcome.tried.len()), (4, 4));
    assert_eq!(downloads(s).await, 4);
    let skip: std::collections::HashSet<_> = outcome.tried.into_iter().collect();
    let left = candidates(&s.store, inbox, 20, &skip).expect("todo");
    assert_eq!(left.len(), 2);
    (j, left)
}

const SIX_WORDS: [&str; 6] = ["alpaca", "bison", "civet", "dugong", "eland", "ferret"];

/// Six emails with a word of their own each, long enough to be cut at the
/// smaller value size.
async fn six_long_emails() -> (Setup, FolderId) {
    let emails = SIX_WORDS
        .iter()
        .enumerate()
        .map(|(i, w)| long_text_email(&format!("o{i}"), w, "unused"))
        .collect();
    text_setup(emails).await
}

/// #3173: an email left past the download slots is downloaded by the next
/// batch of the same syncer with no text `Email/get` for it; the first
/// batch's asks are as before.
#[tokio::test]
async fn an_email_deferred_past_the_download_slots_is_downloaded_without_asking_again() {
    let (s, inbox) = six_long_emails().await;
    let (mut j, left) = six_over_the_cap_after_one_batch(&s, inbox).await;
    let asks = text_value_asks(&s);
    assert!(!asks.is_empty());
    let outcome = j.text_batch(&left).await.expect("text batch");
    assert_eq!((outcome.saved, outcome.tried.len()), (2, 2));
    assert_eq!(text_value_asks(&s), asks, "no text call for them");
    assert_eq!(downloads(&s).await, 6);
    assert_eq!(unsearched(&s.store, inbox), 0);
    for w in SIX_WORDS {
        assert_eq!(text_found(&s.store, inbox, w).len(), 1, "{w}");
    }
}

/// #3173: a new syncer, a new run, asks for them again from scratch: the
/// emails known to need the download are not stored.
#[tokio::test]
async fn a_new_syncer_asks_again_for_emails_deferred_past_the_download_slots() {
    let (s, inbox) = six_long_emails().await;
    let (j, left) = six_over_the_cap_after_one_batch(&s, inbox).await;
    drop(j);
    let asks = text_value_asks(&s).len();
    let mut j = syncer(&s).await;
    let outcome = j.text_batch(&left).await.expect("text batch");
    assert_eq!((outcome.saved, outcome.tried.len()), (2, 2));
    assert!(text_value_asks(&s).len() > asks, "asked again");
    assert_eq!(downloads(&s).await, 6);
}

/// #3173: a batch holding a known email and a fresh one asks the text call
/// for the fresh one only.
#[tokio::test]
async fn a_fresh_email_beside_a_known_one_is_still_asked_for() {
    use mailcrane_core::sync::text_index::candidates;
    use mailcrane_jmap::TEXT_VALUE_MAX_BYTES;
    let mut emails: Vec<FakeEmail> = SIX_WORDS
        .iter()
        .enumerate()
        .map(|(i, w)| long_text_email(&format!("o{i}"), w, "unused"))
        .collect();
    emails.push(email_raw(
        "f1",
        "From: ana@example.org\r\nSubject: Short\r\n\r\nmeerkat\r\n",
    ));
    let (s, inbox) = text_setup(emails).await;
    let all = candidates(&s.store, inbox, 20, &std::collections::HashSet::new()).expect("todo");
    let fresh: Vec<_> = all
        .iter()
        .filter(|c| {
            s.store
                .jmap_row(c.id)
                .expect("row")
                .is_some_and(|r| r.email_id == "f1")
        })
        .cloned()
        .collect();
    assert_eq!(fresh.len(), 1);
    let fresh_id = fresh[0].id;
    // The first batch leaves the fresh one out: the six only.
    let (mut j, left) = {
        use mailcrane_jmap::MAX_CALL_RESPONSE_BYTES;
        for i in 0..6 {
            s.server
                .pad_email(&format!("o{i}"), MAX_CALL_RESPONSE_BYTES + 1);
        }
        let mut j = syncer(&s).await;
        let six: Vec<_> = all.iter().filter(|c| c.id != fresh_id).cloned().collect();
        let outcome = j.text_batch(&six).await.expect("text batch");
        assert_eq!((outcome.saved, outcome.tried.len()), (4, 4));
        let left: Vec<_> = six
            .into_iter()
            .filter(|c| !outcome.tried.contains(&c.id))
            .collect();
        (j, left)
    };
    assert_eq!(left.len(), 2);
    let asks = text_value_asks(&s);
    let mut todo = left;
    todo.extend(fresh);
    let outcome = j.text_batch(&todo).await.expect("text batch");
    assert_eq!((outcome.saved, outcome.tried.len()), (3, 3));
    let new_asks = text_value_asks(&s);
    assert_eq!(
        new_asks.get(asks.len()..).expect("more asks"),
        [TEXT_VALUE_MAX_BYTES as u64],
        "one text call, for the fresh email"
    );
    assert_eq!(downloads(&s).await, 6);
    assert_eq!(text_found(&s.store, inbox, "meerkat").len(), 1);
    assert_eq!(unsearched(&s.store, inbox), 0);
}

/// #3173: a known email deleted from the server before the next batch has
/// no text, isn't asked for again, and is forgotten.
#[tokio::test]
async fn a_known_email_deleted_before_the_next_batch_has_no_text() {
    let (s, inbox) = six_long_emails().await;
    let (mut j, left) = six_over_the_cap_after_one_batch(&s, inbox).await;
    for c in &left {
        let row = s.store.jmap_row(c.id).expect("row").expect("a row");
        s.server.forget_email(&row.email_id);
    }
    let asks = text_value_asks(&s);
    let outcome = j.text_batch(&left).await.expect("text batch");
    assert_eq!(outcome.tried.len(), 2);
    assert_eq!(text_value_asks(&s), asks);
    assert_eq!(downloads(&s).await, 6);
    // Both have a state: the job has nothing left to ask for.
    assert_eq!(unsearched(&s.store, inbox), 0, "no text, not asked again");
    let found = SIX_WORDS
        .iter()
        .filter(|w| !text_found(&s.store, inbox, w).is_empty())
        .count();
    assert_eq!(found, 4, "the two deleted have no text");
}

/// #3173: a known email whose download fails for now is skipped for the
/// run as before, and forgotten: asked for again, it starts from scratch.
/// The failure ends the batch's downloads, so the other known email is left
/// for later and stays known.
#[tokio::test]
async fn a_known_email_whose_download_fails_for_now_is_forgotten() {
    let (s, inbox) = six_long_emails().await;
    let (mut j, left) = six_over_the_cap_after_one_batch(&s, inbox).await;
    let failing = s.store.jmap_row(left[0].id).expect("row").expect("a row");
    s.server.fail_download(&failing.blob_id, 503);
    let asks = text_value_asks(&s).len();
    let outcome = j.text_batch(&left).await.expect("text batch");
    assert_eq!(outcome.saved, 0);
    assert_eq!(outcome.tried, [left[0].id], "skipped for the run");
    assert_eq!(text_value_asks(&s).len(), asks);
    assert_eq!(unsearched(&s.store, inbox), 2);
    s.server.heal_download(&failing.blob_id);
    let outcome = j.text_batch(&left).await.expect("text batch");
    assert_eq!((outcome.saved, outcome.tried.len()), (2, 2));
    // The failed one is asked for from scratch, the full ask and the
    // smaller one; the other is still known and only downloaded.
    assert_eq!(text_value_asks(&s).len(), asks + 2, "asked from scratch");
    assert_eq!(unsearched(&s.store, inbox), 0);
}

/// #3173: the hook ending a batch before the first download leaves the
/// known emails unasked and remembered: a later batch downloads them with
/// no text call.
#[tokio::test]
async fn known_emails_stay_known_when_the_hook_ends_the_batch() {
    use mailcrane_core::sync::TEXT_DOWNLOAD_MAX_BYTES;
    let (s, inbox) = six_long_emails().await;
    let (mut j, left) = six_over_the_cap_after_one_batch(&s, inbox).await;
    let asks = text_value_asks(&s);
    let outcome = j
        .text_batch_between(&left, TEXT_DOWNLOAD_MAX_BYTES, &mut async || false)
        .await
        .expect("text batch");
    assert_eq!((outcome.saved, outcome.tried.len()), (0, 0));
    assert_eq!(downloads(&s).await, 4);
    let outcome = j
        .text_batch_between(&left, TEXT_DOWNLOAD_MAX_BYTES, &mut async || true)
        .await
        .expect("text batch");
    assert_eq!((outcome.saved, outcome.tried.len()), (2, 2));
    assert_eq!(text_value_asks(&s), asks);
    assert_eq!(downloads(&s).await, 6);
    assert_eq!(unsearched(&s.store, inbox), 0);
}

/// #3173: a known email over the job's size limit has no text, is never
/// downloaded, and is forgotten.
#[tokio::test]
async fn a_known_email_over_the_size_limit_is_not_downloaded() {
    let (s, inbox) = six_long_emails().await;
    let (mut j, left) = six_over_the_cap_after_one_batch(&s, inbox).await;
    let asks = text_value_asks(&s);
    let outcome = j
        .text_batch_between(&left, 1024, &mut async || true)
        .await
        .expect("text batch");
    assert_eq!((outcome.saved, outcome.tried.len()), (2, 2));
    assert_eq!(text_value_asks(&s), asks);
    assert_eq!(downloads(&s).await, 4);
    assert_eq!(unsearched(&s.store, inbox), 0);
}

/// #2454 self-review: an email over the background download's size limit
/// is never downloaded for its text, whatever the call cap: it has no
/// text, as before #2454, and isn't asked for again.
#[tokio::test]
async fn an_email_over_the_download_limit_is_not_downloaded_for_its_text() {
    use mailcrane_core::sync::text_index::candidates;
    use mailcrane_jmap::MAX_CALL_RESPONSE_BYTES;
    let (s, inbox) = text_setup(vec![long_text_email("o1", "narwhal", "pangolin")]).await;
    s.server.pad_email("o1", MAX_CALL_RESPONSE_BYTES + 1);
    let mut j = syncer(&s).await;
    let todo = candidates(&s.store, inbox, 20, &std::collections::HashSet::new()).expect("todo");
    let outcome = j
        .text_batch_between(&todo, 1024, &mut async || true)
        .await
        .expect("text batch");
    assert_eq!((outcome.saved, outcome.tried.len()), (1, 1));
    assert_eq!(downloads(&s).await, 0);
    assert_eq!(unsearched(&s.store, inbox), 0);
    assert!(text_found(&s.store, inbox, "narwhal").is_empty());
}

/// #2454 review: the background job downloads an email for its text up to
/// its own cap, [`TEXT_DOWNLOAD_MAX_BYTES`], not the body download's
/// 1 MiB default: an email whose text is over the call cap is always over
/// that, so with it the download never ran.
///
/// [`TEXT_DOWNLOAD_MAX_BYTES`]: mailcrane_core::sync::TEXT_DOWNLOAD_MAX_BYTES
#[tokio::test]
async fn an_email_over_the_body_limit_is_downloaded_for_its_text_at_the_jobs_cap() {
    use mailcrane_core::sync::prefetch::PrefetchLimits;
    use mailcrane_core::sync::text_index::candidates;
    use mailcrane_core::sync::TEXT_DOWNLOAD_MAX_BYTES;
    use mailcrane_jmap::MAX_CALL_RESPONSE_BYTES;
    let body_limit = PrefetchLimits::default().max_size;
    let filler = "filler words for the text part ".repeat(40_000);
    let raw = format!("From: ana@example.org\r\nSubject: Big\r\n\r\nnarwhal {filler}\r\n");
    assert!(
        raw.len() > body_limit as usize,
        "over the body download's limit"
    );
    assert!(raw.len() < TEXT_DOWNLOAD_MAX_BYTES as usize);
    let (s, inbox) = text_setup(vec![email_raw("o1", &raw)]).await;
    s.server.pad_email("o1", MAX_CALL_RESPONSE_BYTES + 1);
    let mut j = syncer(&s).await;
    let todo = candidates(&s.store, inbox, 20, &std::collections::HashSet::new()).expect("todo");
    let outcome = j
        .text_batch_between(&todo, TEXT_DOWNLOAD_MAX_BYTES, &mut async || true)
        .await
        .expect("text batch");
    assert_eq!((outcome.saved, outcome.tried.len()), (1, 1));
    assert_eq!(downloads(&s).await, 1);
    assert_eq!(unsearched(&s.store, inbox), 0);
    assert_eq!(text_found(&s.store, inbox, "narwhal"), ["Subject o1"]);
}

/// #2454 review: a download for text that fails for now (here a 503) skips
/// only that email for this run, with no state: the batch goes on, the
/// other email is indexed, and a later run asks for it again.
#[tokio::test]
async fn a_download_for_text_failing_for_now_skips_only_that_email() {
    use mailcrane_core::sync::text_index::candidates;
    use mailcrane_jmap::MAX_CALL_RESPONSE_BYTES;
    let (s, inbox) = text_setup(vec![
        long_text_email("o1", "alpaca", "unused"),
        email_raw("o3", "From: ana@example.org\r\nSubject: S\r\n\r\ncivet\r\n"),
    ])
    .await;
    s.server.pad_email("o1", MAX_CALL_RESPONSE_BYTES + 1);
    s.server.fail_download("blob-o1", 503);
    let mut j = syncer(&s).await;
    let todo = candidates(&s.store, inbox, 20, &std::collections::HashSet::new()).expect("todo");
    let outcome = j
        .text_batch(&todo)
        .await
        .expect("not an error for the batch");
    assert_eq!(outcome.tried.len(), 2);
    assert_eq!(text_found(&s.store, inbox, "civet").len(), 1);
    assert!(text_found(&s.store, inbox, "alpaca").is_empty());
    assert_eq!(unsearched(&s.store, inbox), 1);
    // Once the server answers again, a later run reads it.
    s.server.heal_download("blob-o1");
    index_text(&s, inbox).await;
    assert_eq!(text_found(&s.store, inbox, "alpaca").len(), 1);
    assert_eq!(unsearched(&s.store, inbox), 0);
}

/// Four emails with a word of their own each, one `Email/get` apiece.
async fn four_text_calls() -> (Setup, FolderId) {
    let words = ["aardvark", "bonobo", "caracal", "dingo"];
    let emails = words
        .iter()
        .enumerate()
        .map(|(i, w)| {
            email_raw(
                &format!("c{i}"),
                &format!("From: ana@example.org\r\nSubject: S{i}\r\n\r\n{w}\r\n"),
            )
        })
        .collect();
    let (s, inbox) = text_setup(emails).await;
    s.server.set_max_objects_in_get(1);
    (s, inbox)
}

/// #2458: the calls of one text batch go over one connection, not one
/// connection each (a TCP and TLS handshake per call before).
#[tokio::test]
async fn a_text_batch_reads_all_its_calls_over_one_connection() {
    use mailcrane_core::sync::text_index::candidates;
    let (s, inbox) = four_text_calls().await;
    let mut j = syncer(&s).await;
    let todo = candidates(&s.store, inbox, 20, &std::collections::HashSet::new()).expect("todo");
    assert_eq!(todo.len(), 4);
    let before = s.server.connections_accepted();
    let outcome = j.text_batch(&todo).await.expect("text batch");
    assert_eq!((outcome.saved, outcome.tried.len()), (4, 4));
    let calls = s
        .server
        .api_bodies()
        .iter()
        .filter(|b| b.contains("fetchTextBodyValues"))
        .count();
    assert_eq!(calls, 4);
    assert_eq!(s.server.connections_accepted() - before, 1);
    for word in ["aardvark", "bonobo", "caracal", "dingo"] {
        assert_eq!(text_found(&s.store, inbox, word).len(), 1, "{word}");
    }
}

/// #2458: the hook runs before every call after the first, and a batch it
/// lets through reads what a batch without it reads.
#[tokio::test]
async fn the_text_batch_hook_runs_before_each_call_after_the_first() {
    use mailcrane_core::sync::text_index::candidates;
    let (s, inbox) = four_text_calls().await;
    let mut j = syncer(&s).await;
    let todo = candidates(&s.store, inbox, 20, &std::collections::HashSet::new()).expect("todo");
    let asked_when_called = std::cell::RefCell::new(Vec::new());
    let calls = || {
        s.server
            .api_bodies()
            .iter()
            .filter(|b| b.contains("fetchTextBodyValues"))
            .count()
    };
    let outcome = j
        .text_batch_between(&todo, u32::MAX, &mut async || {
            asked_when_called.borrow_mut().push(calls());
            true
        })
        .await
        .expect("text batch");
    assert_eq!((outcome.saved, outcome.tried.len()), (4, 4));
    assert_eq!(*asked_when_called.borrow(), [1, 2, 3]);
}

/// #2458: a hook that says stop ends the batch cleanly: the rows already
/// read are written, the others keep no state and aren't counted as tried
/// (so a later batch asks for them), and no error is reported.
#[tokio::test]
async fn a_stop_at_the_hook_ends_the_text_batch_cleanly() {
    use mailcrane_core::sync::text_index::candidates;
    let (s, inbox) = four_text_calls().await;
    let mut j = syncer(&s).await;
    let todo = candidates(&s.store, inbox, 20, &std::collections::HashSet::new()).expect("todo");
    let mut allowed = 1;
    let outcome = j
        .text_batch_between(&todo, u32::MAX, &mut async || {
            let go = allowed > 0;
            allowed -= 1;
            go
        })
        .await
        .expect("a stop is no error");
    // Two calls were made: the first, and the one the hook let through.
    assert_eq!((outcome.saved, outcome.tried.len()), (2, 2));
    assert_eq!(unsearched(&s.store, inbox), 2);
    let calls = s
        .server
        .api_bodies()
        .iter()
        .filter(|b| b.contains("fetchTextBodyValues"))
        .count();
    assert_eq!(calls, 2);
    // A later pass finishes the rest, and never asks for the first two.
    assert_eq!(index_text(&s, inbox).await, 2);
    assert_eq!(unsearched(&s.store, inbox), 0);
}

#[tokio::test]
async fn text_of_an_html_only_email_is_its_visible_words() {
    let raw = include_str!("fixtures/text_parts/html_only.eml");
    let (s, inbox) = text_setup(vec![email_raw("h1", raw)]).await;
    assert_eq!(index_text(&s, inbox).await, 1);
    assert_eq!(text_found(&s.store, inbox, "quokka"), ["Subject h1"]);
    for markup in ["div", "href", "hrefword", "zebracolumn", "color"] {
        assert!(text_found(&s.store, inbox, markup).is_empty(), "{markup}");
    }
}

#[tokio::test]
async fn text_of_encrypted_mail_is_never_indexed() {
    let (s, inbox) = text_setup(vec![
        email_raw("p1", include_str!("fixtures/text_parts/pgp_encrypted.eml")),
        email_raw("s1", include_str!("fixtures/text_parts/smime.eml")),
        email_raw(
            "a1",
            "From: ana@example.org\r\nSubject: Inline\r\n\r\n-----BEGIN PGP MESSAGE-----\r\n\r\nhQEMA0inlinecipher\r\n-----END PGP MESSAGE-----\r\n",
        ),
    ])
    .await;
    assert_eq!(index_text(&s, inbox).await, 3);
    for word in [
        "hQEMA0secretcipher",
        "hQEMA0inlinecipher",
        "MIAGCSpzZWNyZXRjaXBoZXI",
        "Version",
    ] {
        assert!(text_found(&s.store, inbox, word).is_empty(), "{word}");
    }
    assert_eq!(unsearched(&s.store, inbox), 0);
    for row in s.store.list_messages(inbox, 10, 0).expect("list") {
        assert_eq!(row.details.snippet, "", "{}", row.details.subject);
    }
}

#[tokio::test]
async fn text_of_an_email_gone_from_the_server_is_not_asked_for_again() {
    let (s, inbox) = text_setup(vec![
        email_raw(
            "g1",
            "From: ana@example.org\r\nSubject: Gone\r\n\r\nwombat\r\n",
        ),
        email_raw(
            "k1",
            "From: ana@example.org\r\nSubject: Kept\r\n\r\nnumbat\r\n",
        ),
    ])
    .await;
    s.server.forget_email("g1");
    assert_eq!(index_text(&s, inbox).await, 2);
    assert_eq!(text_found(&s.store, inbox, "numbat"), ["Subject k1"]);
    assert!(text_found(&s.store, inbox, "wombat").is_empty());
    assert_eq!(unsearched(&s.store, inbox), 0);
}

/// #2139 follow-up: a server that keeps failing on one email (a lasting
/// HTTP 500 for any request that names it) doesn't stop the text pass at
/// every run. The others are found. Its call holds at most
/// [`mailcrane_jmap::TEXT_BATCH`] emails (#1519), each then asked for
/// alone; the server answered about the next call's emails after it, so the
/// fault is that email's, and it has no text (#2156 review).
#[tokio::test]
async fn text_of_the_others_is_found_when_the_server_fails_on_one_email() {
    let words = [
        "aardvark", "bonobo", "caracal", "dingo", "eland", "fossa", "gerbil",
    ];
    let (s, inbox) = text_setup(
        words
            .iter()
            .enumerate()
            .map(|(i, w)| {
                email_raw(
                    &format!("m{i}"),
                    &format!("From: ana@example.org\r\nSubject: S{i}\r\n\r\n{w}\r\n"),
                )
            })
            .collect(),
    )
    .await;
    s.server.fail_email_get_for("m3");
    index_text(&s, inbox).await;
    for (i, w) in words.iter().enumerate() {
        let found = text_found(&s.store, inbox, w);
        if i == 3 {
            assert!(found.is_empty(), "{w}");
        } else {
            assert_eq!(found, [format!("Subject m{i}")], "{w}");
        }
    }
    assert_eq!(unsearched(&s.store, inbox), 0);
    assert_eq!(index_text(&s, inbox).await, 0);
}

/// Emails `m0` (the oldest) to `m{n-1}`, each with its own word.
async fn text_setup_words(words: &[&str]) -> (Setup, FolderId) {
    text_setup(
        words
            .iter()
            .enumerate()
            .map(|(i, w)| {
                email_raw(
                    &format!("m{i}"),
                    &format!("From: ana@example.org\r\nSubject: S{i}\r\n\r\n{w}\r\n"),
                )
            })
            .collect(),
    )
    .await
}

/// #2156 review: the oldest email left is asked for alone. When the server
/// keeps failing on it, the run goes on: it is skipped for this run, keeps no
/// state, and the next run asks for it again.
#[tokio::test]
async fn a_failing_email_asked_for_alone_is_skipped_for_the_run() {
    let words = ["aardvark", "bonobo", "caracal", "dingo", "eland"];
    let (s, inbox) = text_setup_words(&words).await;
    s.server.fail_email_get_for("m0");
    index_text(&s, inbox).await;
    for (i, w) in words.iter().enumerate().skip(1) {
        assert_eq!(
            text_found(&s.store, inbox, w),
            [format!("Subject m{i}")],
            "{w}"
        );
    }
    assert!(text_found(&s.store, inbox, "aardvark").is_empty());
    assert_eq!(unsearched(&s.store, inbox), 1);
    // The next run asks for it again, and finds it once the server answers.
    s.server.accept_api();
    index_text(&s, inbox).await;
    assert_eq!(text_found(&s.store, inbox, "aardvark"), ["Subject m0"]);
    assert_eq!(unsearched(&s.store, inbox), 0);
}

/// #2156 review: with `maxObjectsInGet` 1 every call is one email. One the
/// server keeps failing on doesn't stop the others; once they answered, it
/// has no text.
#[tokio::test]
async fn a_failing_email_doesnt_stop_a_server_that_gets_one_email_at_a_time() {
    let words = ["aardvark", "bonobo", "caracal", "dingo", "eland", "fossa"];
    for poisoned in ["m5", "m2"] {
        let (s, inbox) = text_setup_words(&words).await;
        s.server.set_max_objects_in_get(1);
        s.server.fail_email_get_for(poisoned);
        index_text(&s, inbox).await;
        for (i, w) in words.iter().enumerate() {
            let found = text_found(&s.store, inbox, w);
            if format!("m{i}") == poisoned {
                assert!(found.is_empty(), "{w}");
            } else {
                assert_eq!(found, [format!("Subject m{i}")], "{poisoned}: {w}");
            }
        }
        assert_eq!(unsearched(&s.store, inbox), 0, "{poisoned}");
    }
}

/// #2156 self-review: a server going down partway through a batch, after
/// some emails were read, doesn't mark the others as having no text.
#[tokio::test]
async fn a_server_going_down_mid_batch_marks_nothing_more_as_searched() {
    let words = ["aardvark", "bonobo", "caracal", "dingo", "eland", "fossa"];
    let (s, inbox) = text_setup_words(&words).await;
    s.server.set_max_objects_in_get(1);
    s.server.fail_email_get_after(2);
    let mut j = syncer(&s).await;
    let todo = mailcrane_core::sync::text_index::candidates(
        &s.store,
        inbox,
        20,
        &std::collections::HashSet::new(),
    )
    .expect("candidates");
    assert!(j.text_batch(&todo).await.is_err());
    // The two newest were read; the others keep no state.
    assert_eq!(text_found(&s.store, inbox, "fossa"), ["Subject m5"]);
    assert_eq!(text_found(&s.store, inbox, "eland"), ["Subject m4"]);
    assert_eq!(unsearched(&s.store, inbox), 4);
}

/// #2139 follow-up: a server failing on every email's text writes nothing,
/// and the text pass ends after a few calls.
#[tokio::test]
async fn a_server_failing_on_every_text_marks_nothing_as_searched() {
    let words = ["aardvark", "bonobo", "caracal", "dingo", "eland", "fossa"];
    let (s, inbox) = text_setup_words(&words).await;
    s.server.set_max_objects_in_get(1);
    s.server.fail_email_get();
    let mut j = syncer(&s).await;
    let todo = mailcrane_core::sync::text_index::candidates(
        &s.store,
        inbox,
        20,
        &std::collections::HashSet::new(),
    )
    .expect("candidates");
    assert!(j.text_batch(&todo).await.is_err());
    assert_eq!(unsearched(&s.store, inbox), 6);
}

/// #1519: text is asked for at most [`mailcrane_jmap::TEXT_BATCH`] emails
/// per call, so an honest answer fits the call cap, and every email's text
/// is found.
#[tokio::test]
async fn text_is_asked_for_a_few_emails_at_a_time() {
    use mailcrane_jmap::TEXT_BATCH;
    let words: Vec<String> = (0..2 * TEXT_BATCH + 1)
        .map(|i| format!("word{i}x"))
        .collect();
    let refs: Vec<&str> = words.iter().map(String::as_str).collect();
    let (s, inbox) = text_setup_words(&refs).await;
    let before = s.server.api_bodies().len();
    index_text(&s, inbox).await;
    for (i, w) in words.iter().enumerate() {
        assert_eq!(
            text_found(&s.store, inbox, w),
            [format!("Subject m{i}")],
            "{w}"
        );
    }
    let asked: Vec<usize> = s.server.api_bodies()[before..]
        .iter()
        .filter_map(|body| {
            let v: serde_json::Value = serde_json::from_str(body).expect("json");
            let args = &v["methodCalls"][0][1];
            (args["fetchTextBodyValues"] == true)
                .then(|| args["ids"].as_array().map_or(0, Vec::len))
        })
        .collect();
    assert_eq!(asked, [TEXT_BATCH, TEXT_BATCH, 1]);
}

/// #1519 self-review: a call failing after others were answered loses none
/// of their text: each call's answer is written before the next is asked
/// for.
#[tokio::test]
async fn text_read_before_a_later_call_fails_is_kept() {
    use mailcrane_jmap::TEXT_BATCH;
    let words: Vec<String> = (0..2 * TEXT_BATCH).map(|i| format!("word{i}x")).collect();
    let refs: Vec<&str> = words.iter().map(String::as_str).collect();
    let (s, inbox) = text_setup_words(&refs).await;
    s.server.fail_email_get_after(1);
    let mut j = syncer(&s).await;
    let todo = mailcrane_core::sync::text_index::candidates(
        &s.store,
        inbox,
        20,
        &std::collections::HashSet::new(),
    )
    .expect("candidates");
    assert!(j.text_batch(&todo).await.is_err());
    assert_eq!(unsearched(&s.store, inbox), TEXT_BATCH as u64);
}

/// #1519 review: an `Email/changes` batch whose answer is over the call cap
/// (two emails with long headers, each fitting alone) is split, both
/// changes arrive, and the sync doesn't fail at every run.
#[tokio::test]
async fn a_changes_batch_over_the_cap_is_split() {
    use mailcrane_jmap::MAX_CALL_RESPONSE_BYTES;
    let s = setup().await;
    let mut j = syncer(&s).await;
    let inbox = j
        .refresh_mailboxes()
        .await
        .expect("mailboxes")
        .expect("inbox");
    j.sync_folder(inbox).await.expect("first sync");
    for id in ["m1", "m2"] {
        s.server.pad_email(id, MAX_CALL_RESPONSE_BYTES * 3 / 5);
        elsewhere(&s, id, "$flagged", true).await;
    }
    j.sync_folder(inbox).await.expect("sync");
    assert!(seen_flagged(&s.store, inbox, "Subject m1").1);
    assert!(seen_flagged(&s.store, inbox, "Subject m2").1);
}

/// #1519 review: an email whose answer alone is over the call cap is left
/// as it was, not taken for gone; the other changes arrive, and the Email
/// state moves on, so it isn't asked for again at every run.
#[tokio::test]
async fn an_email_too_large_alone_is_kept_and_the_state_moves_on() {
    use mailcrane_jmap::MAX_CALL_RESPONSE_BYTES;
    let s = setup().await;
    let mut j = syncer(&s).await;
    let inbox = j
        .refresh_mailboxes()
        .await
        .expect("mailboxes")
        .expect("inbox");
    j.sync_folder(inbox).await.expect("first sync");
    s.server.pad_email("m1", MAX_CALL_RESPONSE_BYTES + 1);
    elsewhere(&s, "m1", "$flagged", true).await;
    elsewhere(&s, "m2", "$flagged", true).await;
    j.sync_folder(inbox).await.expect("sync");
    assert_eq!(subjects(&s.store, inbox), ["Subject m1", "Subject m2"]);
    assert!(!seen_flagged(&s.store, inbox, "Subject m1").1);
    assert!(seen_flagged(&s.store, inbox, "Subject m2").1);
    let before = s.server.api_bodies().len();
    j.sync_folder(inbox).await.expect("sync again");
    assert!(
        !s.server.api_bodies()[before..]
            .iter()
            .any(|b| b.contains("\"Email/get\"") && b.contains("\"m1\"")),
        "m1 is asked for again"
    );
}

/// #1519 review: the reconcile after an `Email/set` reply that leaves
/// emails out splits a fetch whose answer is over the call cap, so the
/// change is confirmed rather than failed.
#[tokio::test]
async fn the_reconcile_fetch_is_split_when_over_the_cap() {
    use mailcrane_core::actions::{apply_action, Action};
    use mailcrane_jmap::MAX_CALL_RESPONSE_BYTES;
    let s = setup().await;
    let mut j = syncer(&s).await;
    let inbox = j
        .refresh_mailboxes()
        .await
        .expect("mailboxes")
        .expect("inbox");
    j.sync_folder(inbox).await.expect("sync");
    for id in ["m1", "m2"] {
        s.server.pad_email(id, MAX_CALL_RESPONSE_BYTES * 3 / 5);
        s.server.omit_from_set_reply(id, true);
    }
    let ids: Vec<_> = s
        .store
        .list_messages(inbox, 10, 0)
        .expect("list")
        .iter()
        .map(|m| m.id)
        .collect();
    apply_action(&s.store, &ids, Action::Flag, 0, &NoListener).expect("flag");
    let report = j.replay_actions(0).await.expect("replay");
    assert_eq!((report.done, report.failed), (1, 0));
    assert!(seen_flagged(&s.store, inbox, "Subject m1").1);
    assert!(seen_flagged(&s.store, inbox, "Subject m2").1);
}

/// #1519 self-review: a folder's first sync splits a batch whose answer is
/// over the call cap too, so two honest emails with long headers don't make
/// it fail at every run.
#[tokio::test]
async fn a_first_sync_batch_over_the_cap_is_split() {
    use mailcrane_jmap::MAX_CALL_RESPONSE_BYTES;
    let s = setup().await;
    for id in ["m1", "m2"] {
        s.server.pad_email(id, MAX_CALL_RESPONSE_BYTES * 3 / 5);
    }
    let mut j = syncer(&s).await;
    let inbox = j
        .refresh_mailboxes()
        .await
        .expect("mailboxes")
        .expect("inbox");
    j.sync_folder(inbox).await.expect("first sync");
    assert_eq!(subjects(&s.store, inbox), ["Subject m1", "Subject m2"]);
}

/// How many `Email/get` calls the server answered that ask for one email's
/// state: some ids, for their id alone (#1909).
fn state_gets(s: &Setup) -> usize {
    s.server
        .api_bodies()
        .iter()
        .filter(|b| {
            b.contains("Email/get")
                && b.contains(r#""properties":["id"]"#)
                && !b.contains(r#""ids":[]"#)
        })
        .count()
}

/// #1909: a server that refuses the `Email/get` for no ids and leaves `state`
/// out of the first sync's batch. The first sync stores both emails with no
/// state; the next, which holds them all and fetches nothing, gets the state
/// from an `Email/get` of one of them (RFC 8620 §5.1). From then on
/// `Email/changes` runs: a flag set and an email destroyed elsewhere reach the
/// store.
#[tokio::test]
async fn a_folder_whose_rows_are_all_held_gets_an_email_state() {
    let s = setup().await;
    s.server.refuse_empty_get();
    s.server.omit_state_from_get(true);
    let mut j = syncer(&s).await;
    let inbox = j
        .refresh_mailboxes()
        .await
        .expect("mailboxes")
        .expect("inbox");
    j.sync_folder(inbox).await.expect("first sync");
    assert_eq!(subjects(&s.store, inbox), ["Subject m1", "Subject m2"]);
    assert_eq!(s.store.jmap_state(s.account, "Email").expect("state"), None);

    s.server.omit_state_from_get(false);
    j.sync_folder(inbox).await.expect("next sync");
    assert!(
        s.store
            .jmap_state(s.account, "Email")
            .expect("state")
            .is_some(),
        "a state is kept"
    );

    s.server.set_keyword("m1", "$flagged");
    let auth = Auth::Bearer("token".into());
    let session = mailcrane_jmap::discover(&s.server.base_url(), &auth, &s.config)
        .await
        .expect("session");
    mailcrane_jmap::apply(
        &session,
        &auth,
        &s.config,
        &["m2".to_string()],
        &mailcrane_jmap::EmailAction::Destroy,
    )
    .await
    .expect("destroy");
    j.sync_folder(inbox).await.expect("sync after the changes");
    assert_eq!(subjects(&s.store, inbox), ["Subject m1"], "m2 is gone");
    assert_eq!(
        seen_flagged(&s.store, inbox, "Subject m1"),
        (true, true),
        "the flag arrived"
    );
}

/// #1909: a server that leaves the state out of the `Email/get` of one held
/// email too. Each sync asks once, fails nothing, and keeps no state.
#[tokio::test]
async fn a_held_emails_get_with_no_state_is_asked_once_per_sync() {
    let s = setup().await;
    s.server.refuse_empty_get();
    s.server.omit_state_from_get(true);
    let mut j = syncer(&s).await;
    let inbox = j
        .refresh_mailboxes()
        .await
        .expect("mailboxes")
        .expect("inbox");
    j.sync_folder(inbox).await.expect("first sync");
    assert_eq!(state_gets(&s), 0, "nothing held before the first sync");
    for n in 1..=2 {
        j.sync_folder(inbox).await.expect("next sync");
        assert_eq!(state_gets(&s), n, "one a sync");
    }
    assert_eq!(subjects(&s.store, inbox), ["Subject m1", "Subject m2"]);
    assert_eq!(s.store.jmap_state(s.account, "Email").expect("state"), None);
}

/// #1909, as #1901 accepted: an empty folder holds nothing to ask the state
/// of, so it makes no `Email/get` of one email.
#[tokio::test]
async fn an_empty_folder_asks_no_held_emails_state() {
    let s = setup().await;
    s.server.refuse_empty_get();
    let mut j = syncer(&s).await;
    j.refresh_mailboxes().await.expect("mailboxes");
    let trash = folder_of(&s, "mb-trash");
    j.sync_folder(trash).await.expect("first sync");
    j.sync_folder(trash).await.expect("run again");
    assert_eq!(state_gets(&s), 0);
    assert_eq!(s.store.jmap_state(s.account, "Email").expect("state"), None);
}

/// #1909 (the same quirk on another path): an `Email/changes` with an empty
/// `newState` is no state to keep. The changes are applied, and the state
/// stays where it was rather than becoming empty.
#[tokio::test]
async fn an_empty_new_state_is_not_kept() {
    let s = setup().await;
    let mut j = syncer(&s).await;
    let inbox = j
        .refresh_mailboxes()
        .await
        .expect("mailboxes")
        .expect("inbox");
    j.sync_folder(inbox).await.expect("first sync");
    let state = s.store.jmap_state(s.account, "Email").expect("state");
    assert!(state.is_some());
    s.server.blank_email_changes_state();
    s.server
        .deliver(email("m3", "mb-inbox", "2026-11-26T08:00:00Z", false));
    j.sync_folder(inbox).await.expect("sync");
    assert_eq!(
        subjects(&s.store, inbox),
        ["Subject m1", "Subject m2", "Subject m3"]
    );
    assert_eq!(
        s.store.jmap_state(s.account, "Email").expect("state"),
        state
    );
}

/// #2522 review: an empty `newState` on a page that has more changes, while
/// the user has a queued action. The page is applied as any other, the kept
/// state stays where it was (RFC 8620 §5.2 requires one in the answer), and
/// the loop stops: the next sync asks again from it. No start-over, so the
/// queued action survives and the folder keeps its rows.
#[tokio::test]
async fn an_empty_new_state_with_more_changes_keeps_the_state_and_queued_actions() {
    use mailcrane_core::actions::{apply_action, Action};
    use mailcrane_core::events::CoreEvent;
    let s = setup().await;
    let events = Events::default();
    let mut j = syncer_with(&s, &events).await;
    let inbox = j
        .refresh_mailboxes()
        .await
        .expect("mailboxes")
        .expect("inbox");
    j.sync_folder(inbox).await.expect("first sync");
    let state = s.store.jmap_state(s.account, "Email").expect("state");
    assert!(state.is_some());
    let before: Vec<mailcrane_store::MessageId> = s
        .store
        .list_messages(inbox, 100, 0)
        .expect("list")
        .into_iter()
        .map(|m| m.id)
        .collect();
    let m2 = s
        .store
        .list_messages(inbox, 10, 0)
        .expect("list")
        .into_iter()
        .find(|m| m.details.subject == "Subject m2")
        .map(|m| m.id)
        .expect("m2");
    apply_action(&s.store, &[m2], Action::MarkRead, 0, &NoListener).expect("mark read");
    assert_eq!(s.store.count_pending_ops(s.account).expect("count"), 1);
    s.server.blank_email_changes_state();
    s.server.more_email_changes();
    s.server
        .deliver(email("m3", "mb-inbox", "2026-11-26T08:00:00Z", false));
    for _ in 0..2 {
        j.sync_folder(inbox).await.expect("sync");
    }
    assert_eq!(
        subjects(&s.store, inbox),
        ["Subject m1", "Subject m2", "Subject m3"],
        "the page is applied"
    );
    let after: Vec<mailcrane_store::MessageId> = s
        .store
        .list_messages(inbox, 100, 0)
        .expect("list")
        .into_iter()
        .map(|m| m.id)
        .collect();
    assert!(
        before.iter().all(|id| after.contains(id)),
        "the folder wasn't forgotten"
    );
    assert_eq!(
        s.store.jmap_state(s.account, "Email").expect("state"),
        state,
        "the state stays where it was"
    );
    assert_eq!(
        s.store.count_pending_ops(s.account).expect("count"),
        1,
        "the queued action survives"
    );
    let dropped = events
        .0
        .lock()
        .expect("lock")
        .iter()
        .any(|e| matches!(e, CoreEvent::ActionFailed { .. }));
    assert!(!dropped, "nothing is reported dropped");
}

/// #1909 self-review: an empty `newState` on a page that has more changes
/// leaves no state to ask for the next page from, so with no queued action to
/// lose the sync starts over rather than reading the same first page on every
/// sync for good. As after
/// `cannotCalculateChanges`, the folder is forgotten and the same sync fills
/// it again from the start, keeping the state that first sync reads, not the
/// one held before (which applying the page would have kept).
#[tokio::test]
async fn an_empty_new_state_with_more_changes_and_nothing_queued_starts_over() {
    let s = setup().await;
    let mut j = syncer(&s).await;
    let inbox = j
        .refresh_mailboxes()
        .await
        .expect("mailboxes")
        .expect("inbox");
    j.sync_folder(inbox).await.expect("first sync");
    let state = s.store.jmap_state(s.account, "Email").expect("state");
    assert!(state.is_some());
    let before: Vec<mailcrane_store::MessageId> = s
        .store
        .list_messages(inbox, 100, 0)
        .expect("list")
        .into_iter()
        .map(|m| m.id)
        .collect();
    s.server.blank_email_changes_state();
    s.server.more_email_changes();
    s.server
        .deliver(email("m3", "mb-inbox", "2026-11-26T08:00:00Z", false));
    j.sync_folder(inbox).await.expect("sync");
    let after = s.store.list_messages(inbox, 100, 0).expect("list");
    assert!(
        after.iter().all(|m| !before.contains(&m.id)),
        "the folder was forgotten and filled again"
    );
    assert_eq!(
        subjects(&s.store, inbox),
        ["Subject m1", "Subject m2", "Subject m3"]
    );
    let now = s.store.jmap_state(s.account, "Email").expect("state");
    assert!(now.is_some(), "the first sync keeps a state again");
    assert_ne!(now, state, "not the state held before the empty newState");
}

/// #1911: a Trash synced while the account had no Email state is listed for a
/// catch-up when the Inbox's first sync keeps one. A colour hide orphaned in
/// it before then waits for that catch-up: `Email/changes` stamps the other
/// folders but not Trash, so the hide isn't aged while the catch-up's query
/// fails. Once the catch-up is done, Trash is stamped as of its start and the
/// hide ages from there.
#[tokio::test]
async fn a_folder_waiting_for_its_catch_up_keeps_its_orphan_hides() {
    let dir = tempfile::tempdir().expect("dir");
    let path = dir.path().join("mail.db");
    let s = setup_with(Store::open(&path).expect("store")).await;
    s.server.refuse_empty_get();
    let mut j = syncer(&s).await;
    let inbox = j
        .refresh_mailboxes()
        .await
        .expect("mailboxes")
        .expect("inbox");
    let trash = folder_of(&s, "mb-trash");
    j.sync_folder(trash).await.expect("trash first sync");
    let conn = rusqlite::Connection::open(&path).expect("open");
    let stamp = |folder: FolderId| -> Option<i64> {
        conn.query_row(
            "SELECT synced_at FROM folders WHERE id = ?1",
            [folder.0],
            |r| r.get(0),
        )
        .expect("synced_at")
    };
    let hides = || -> i64 {
        conn.query_row(
            "SELECT count(*) FROM local_colour_hidden WHERE folder_id = ?1",
            [trash.0],
            |r| r.get(0),
        )
        .expect("hides")
    };
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_secs();
    let orphaned = i64::try_from(now).expect("now") - 60;
    // Trash synced long ago; its copy of the message went a minute ago.
    conn.execute("UPDATE folders SET synced_at = 1 WHERE id = ?1", [trash.0])
        .expect("stamp");
    conn.execute(
        "INSERT INTO local_colour_hidden \
         (account_id, folder_id, message_id_header, label, orphaned_at, reset_orphan) \
         VALUES (?1, ?2, '<gone@example.org>', '$label2', ?3, 0)",
        rusqlite::params![s.account.0, trash.0, orphaned],
    )
    .expect("hide");

    j.sync_folder(inbox).await.expect("inbox first sync");
    assert!(listed(&s, trash));
    assert_eq!(hides(), 1, "Trash hasn't synced since");
    conn.execute("UPDATE folders SET synced_at = 1 WHERE id = ?1", [inbox.0])
        .expect("stamp");

    s.server.fail_email_query_with(500);
    j.sync_folder(trash)
        .await
        .expect("changes, catch-up failing");
    assert!(listed(&s, trash));
    assert_ne!(stamp(inbox), Some(1), "Email/changes stamps the Inbox");
    assert_eq!(stamp(trash), Some(1), "but not Trash");
    assert_eq!(hides(), 1, "kept while Trash waits for its catch-up");

    s.server.accept_api();
    let before = i64::try_from(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock")
            .as_secs(),
    )
    .expect("now");
    j.sync_folder(trash).await.expect("catch-up");
    assert!(!listed(&s, trash));
    let caught_up = stamp(trash).expect("stamped");
    assert!(caught_up >= before, "{caught_up} >= {before}");
    assert_eq!(hides(), 0, "aged once every folder synced after it");
}

/// #2522 review: a listed catch-up that gives up after three runs whose query
/// failed with a lasting error never listed the folder's mail from before the
/// state, so the give-up leaves the folder's stamp as it was. A colour hide
/// orphaned in the Inbox, whose copy may sit in that folder, isn't aged by it.
#[tokio::test]
async fn a_catch_up_given_up_on_query_errors_leaves_the_stamp() {
    let dir = tempfile::tempdir().expect("dir");
    let path = dir.path().join("mail.db");
    let s = setup_with(Store::open(&path).expect("store")).await;
    s.server.refuse_empty_get();
    let mut j = syncer(&s).await;
    let inbox = j
        .refresh_mailboxes()
        .await
        .expect("mailboxes")
        .expect("inbox");
    let trash = folder_of(&s, "mb-trash");
    j.sync_folder(trash).await.expect("trash first sync");
    j.sync_folder(inbox).await.expect("inbox first sync");
    assert!(listed(&s, trash));
    let conn = rusqlite::Connection::open(&path).expect("open");
    let stamp = |folder: FolderId| -> Option<i64> {
        conn.query_row(
            "SELECT synced_at FROM folders WHERE id = ?1",
            [folder.0],
            |r| r.get(0),
        )
        .expect("synced_at")
    };
    let hides = || -> i64 {
        conn.query_row(
            "SELECT count(*) FROM local_colour_hidden WHERE folder_id = ?1",
            [inbox.0],
            |r| r.get(0),
        )
        .expect("hides")
    };
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_secs();
    let orphaned = i64::try_from(now).expect("now") - 60;
    // Trash synced long ago; the Inbox's copy of the message went a minute ago.
    conn.execute("UPDATE folders SET synced_at = 1 WHERE id = ?1", [trash.0])
        .expect("stamp");
    conn.execute(
        "INSERT INTO local_colour_hidden \
         (account_id, folder_id, message_id_header, label, orphaned_at, reset_orphan) \
         VALUES (?1, ?2, '<gone@example.org>', '$label2', ?3, 0)",
        rusqlite::params![s.account.0, inbox.0, orphaned],
    )
    .expect("hide");

    s.server.fail_email_query_with(500);
    for _ in 0..3 {
        j.sync_folder(trash)
            .await
            .expect("lasting: not a sync error");
    }
    assert!(!listed(&s, trash), "given up");
    assert_eq!(stamp(trash), Some(1), "the give-up doesn't stamp Trash");
    assert_eq!(hides(), 1, "so the Inbox's hide isn't aged by it");

    // Nor do later syncs' `Email/changes`, though Trash is off the list: the
    // hide ages through the age limit only (#2522 self-review).
    s.server.accept_api();
    s.server
        .deliver(email("m3", "mb-inbox", "2026-11-26T08:00:00Z", false));
    j.sync_folder(inbox).await.expect("next sync");
    assert_eq!(
        subjects(&s.store, inbox),
        ["Subject m1", "Subject m2", "Subject m3"],
        "Email/changes ran"
    );
    assert_eq!(stamp(trash), Some(1), "Email/changes leaves Trash out");
    assert_eq!(hides(), 1, "kept for the age limit");
}

/// #2522 self-review: a folder left out after its catch-up gave up on query
/// errors waits only for the age limit: past it, `Email/changes` stamps the
/// folder again.
#[tokio::test]
async fn a_catch_up_given_up_on_query_errors_waits_only_for_the_age_limit() {
    let dir = tempfile::tempdir().expect("dir");
    let path = dir.path().join("mail.db");
    let s = setup_with(Store::open(&path).expect("store")).await;
    let (mut j, inbox, trash) = listed_trash(&s, &NoListener, &[]).await;
    s.server.fail_email_query_with(500);
    for _ in 0..3 {
        j.sync_folder(trash)
            .await
            .expect("lasting: not a sync error");
    }
    assert!(!listed(&s, trash), "given up");
    let conn = rusqlite::Connection::open(&path).expect("open");
    conn.execute("UPDATE folders SET synced_at = 1 WHERE id = ?1", [trash.0])
        .expect("stamp");
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_secs();
    let long_ago = i64::try_from(now).expect("now") - mailcrane_store::ORPHAN_HIDE_MAX_AGE - 1;
    s.store
        .set_jmap_state(
            s.account,
            "mailcrane:catch-up-gave-up",
            &format!("{}:{long_ago}", trash.0),
        )
        .expect("aged entry");
    s.server.accept_api();
    j.sync_folder(inbox).await.expect("next sync");
    let stamp: Option<i64> = conn
        .query_row(
            "SELECT synced_at FROM folders WHERE id = ?1",
            [trash.0],
            |r| r.get(0),
        )
        .expect("synced_at");
    assert_ne!(stamp, Some(1), "stamped by Email/changes again");
    assert_eq!(
        s.store
            .jmap_state(s.account, "mailcrane:catch-up-gave-up")
            .expect("state"),
        None,
        "the entry left"
    );
}

/// #2524: [`setup`] with `extra` more unread emails in the inbox (`e01`, `e02`, ...), on a
/// server that refuses the `Email/get` for no ids and leaves the state out of every other
/// `Email/get`, so the inbox's rows are stored with no Email state.
async fn stateless_setup(extra: usize) -> Setup {
    let s = setup().await;
    for i in 1..=extra {
        s.server.deliver(email(
            &format!("e{i:02}"),
            "mb-inbox",
            &format!("2026-11-{:02}T{:02}:00:00Z", 1 + i / 24, i % 24),
            false,
        ));
    }
    s.server.refuse_empty_get();
    s.server.omit_state_from_get(true);
    s
}

/// How many of `folder`'s rows are owed a re-read of their flags.
fn owed(s: &Setup, folder: FolderId) -> usize {
    s.store
        .list_messages(folder, 1_000, 0)
        .expect("list")
        .into_iter()
        .filter(|m| s.store.owes_flags(m.id).expect("owed"))
        .count()
}

/// The row of `folder` whose subject is `Subject <id>`, if any.
fn row_of(s: &Setup, folder: FolderId, id: &str) -> Option<mailcrane_store::MessageId> {
    s.store
        .list_messages(folder, 1_000, 0)
        .expect("list")
        .into_iter()
        .find(|m| m.details.subject == format!("Subject {id}"))
        .map(|m| m.id)
}

/// Whether the row of `folder` whose subject is `Subject <id>` is read.
fn seen_of(s: &Setup, folder: FolderId, id: &str) -> bool {
    s.store
        .list_messages(folder, 1_000, 0)
        .expect("list")
        .into_iter()
        .find(|m| m.details.subject == format!("Subject {id}"))
        .map(|m| m.details.flags.seen)
        .expect("row")
}

/// #2524, the issue's scenario: a server leaves the state out, and three syncs store the
/// inbox's 50 emails with none. On another device 10 are read and 5 destroyed. Sync 4 keeps a
/// state (the `Email/get` of a held email gives one, #1909) and owes every row a re-read; the
/// catch-up fetches nothing, since every id is held. Sync 5 pays it: the 10 are read, the 5
/// rows are gone, and the inbox is reported changed.
#[tokio::test]
async fn rows_stored_before_the_first_state_get_the_servers_flags_and_deletions() {
    let s = stateless_setup(48).await;
    let events = Events(std::sync::Mutex::new(Vec::new()));
    let mut j = syncer_with(&s, &events).await;
    let inbox = j
        .refresh_mailboxes()
        .await
        .expect("mailboxes")
        .expect("inbox");
    for _ in 0..3 {
        j.sync_folder(inbox).await.expect("sync with no state");
    }
    assert_eq!(subjects(&s.store, inbox).len(), 50);
    assert_eq!(s.store.jmap_state(s.account, "Email").expect("state"), None);
    assert_eq!(owed(&s, inbox), 0, "nothing owed while there's no state");

    // On another device: e01..e10 read, e11..e15 destroyed.
    let read: Vec<String> = (1..=10).map(|i| format!("e{i:02}")).collect();
    let gone: Vec<String> = (11..=15).map(|i| format!("e{i:02}")).collect();
    for id in &read {
        s.server.set_keyword(id, "$seen");
    }
    for id in &gone {
        s.server.forget_email(id);
    }

    s.server.omit_state_from_get(false);
    j.sync_folder(inbox).await.expect("sync 4");
    assert!(
        s.store
            .jmap_state(s.account, "Email")
            .expect("state")
            .is_some(),
        "sync 4 keeps a state"
    );
    assert_eq!(owed(&s, inbox), 50, "every row is owed a re-read");
    assert!(!seen_of(&s, inbox, "e01"), "still as stored");

    let before = messages_changed(&events, inbox);
    j.sync_folder(inbox).await.expect("sync 5");
    for id in &read {
        assert!(seen_of(&s, inbox, id), "{id} is read");
    }
    for id in &gone {
        assert_eq!(row_of(&s, inbox, id), None, "{id} is gone");
    }
    assert_eq!(subjects(&s.store, inbox).len(), 45);
    assert!(
        !seen_of(&s, inbox, "e16"),
        "the others are as on the server"
    );
    assert!(seen_of(&s, inbox, "m1"));
    assert_eq!(owed(&s, inbox), 0, "all paid");
    assert!(
        messages_changed(&events, inbox) > before,
        "the inbox is reported changed"
    );
}

/// #2524: an account whose first state comes before any row is stored owes nothing, so no
/// `Email/get` is spent on a re-read: one from the `Email/get` for no ids, and one from the
/// first batch of its first sync.
#[tokio::test]
async fn a_first_state_before_any_row_owes_nothing() {
    for refuse_empty_get in [false, true] {
        let s = setup().await;
        if refuse_empty_get {
            s.server.refuse_empty_get();
        }
        let mut j = syncer(&s).await;
        let inbox = j
            .refresh_mailboxes()
            .await
            .expect("mailboxes")
            .expect("inbox");
        let sent = folder_of(&s, "mb-sent");
        j.sync_folder(inbox).await.expect("first sync");
        j.sync_folder(sent).await.expect("sent's first sync");
        assert!(s
            .store
            .jmap_state(s.account, "Email")
            .expect("state")
            .is_some());
        assert_eq!(owed(&s, inbox), 0, "refuse_empty_get: {refuse_empty_get}");
        assert_eq!(owed(&s, sent), 0, "refuse_empty_get: {refuse_empty_get}");
    }
}

/// How many `Email/get` calls the server has answered that name email `id`.
fn gets_naming(s: &Setup, id: &str) -> usize {
    s.server
        .api_bodies()
        .iter()
        .filter_map(|b| serde_json::from_str::<serde_json::Value>(b).ok())
        .flat_map(|b| {
            b.get("methodCalls")
                .and_then(serde_json::Value::as_array)
                .cloned()
                .unwrap_or_default()
        })
        .filter(|c| c.get(0).and_then(serde_json::Value::as_str) == Some("Email/get"))
        .filter(|c| {
            c.get(1)
                .and_then(|a| a.get("ids"))
                .and_then(serde_json::Value::as_array)
                .is_some_and(|ids| ids.iter().any(|i| i.as_str() == Some(id)))
        })
        .count()
}

/// #2524 review: an owed email whose answer alone is over the call cap is not taken for gone:
/// its row is kept, and paid, so it is asked for in one sync only and never again (asking would
/// fail the same way), and stays out of the owed rows the next syncs take first. The rest of
/// the debt is paid too.
#[tokio::test]
async fn an_owed_email_too_large_to_fetch_is_kept_and_asked_for_once() {
    use mailcrane_jmap::MAX_CALL_RESPONSE_BYTES;
    let s = stateless_setup(0).await;
    let mut j = syncer(&s).await;
    let inbox = j
        .refresh_mailboxes()
        .await
        .expect("mailboxes")
        .expect("inbox");
    j.sync_folder(inbox).await.expect("sync with no state");
    s.server.omit_state_from_get(false);
    j.sync_folder(inbox).await.expect("sync keeping the state");
    assert_eq!(owed(&s, inbox), 2);
    s.server.pad_email("m1", MAX_CALL_RESPONSE_BYTES + 1);
    s.server.set_keyword("m2", "$flagged");
    let before = gets_naming(&s, "m1");
    j.sync_folder(inbox).await.expect("sync paying");
    let asked = gets_naming(&s, "m1") - before;
    assert!(asked > 0, "asked for in the paying sync");
    assert_eq!(subjects(&s.store, inbox), ["Subject m1", "Subject m2"]);
    let m1 = row_of(&s, inbox, "m1").expect("m1 kept");
    let m2 = row_of(&s, inbox, "m2").expect("m2");
    assert!(!s.store.owes_flags(m1).expect("owed"), "m1 paid as it is");
    assert!(!s.store.owes_flags(m2).expect("owed"), "m2 paid");
    assert!(seen_flagged(&s.store, inbox, "Subject m2").1);
    assert_eq!(owed(&s, inbox), 0, "nothing left ahead of later debt");

    for _ in 0..3 {
        j.sync_folder(inbox).await.expect("later sync");
    }
    assert_eq!(
        gets_naming(&s, "m1") - before,
        asked,
        "never asked for again"
    );
    assert!(row_of(&s, inbox, "m1").is_some(), "still kept");
}

/// #2524 review: a server that cuts its `Email/get` answer short, leaving an owed email out of
/// both `list` and `notFound` (against RFC 8620 §5.1), deletes no row: the one left out is kept
/// as it is, and paid, so it isn't asked for at every sync. One in `notFound` is still deleted.
#[tokio::test]
async fn an_owed_email_left_out_of_a_short_answer_is_kept() {
    let s = stateless_setup(2).await;
    let mut j = syncer(&s).await;
    let inbox = j
        .refresh_mailboxes()
        .await
        .expect("mailboxes")
        .expect("inbox");
    j.sync_folder(inbox).await.expect("sync with no state");
    s.server.omit_state_from_get(false);
    j.sync_folder(inbox).await.expect("sync keeping the state");
    assert_eq!(owed(&s, inbox), 4);
    s.server.leave_out_of_get("m1");
    s.server.leave_out_of_get("e01");
    s.server.forget_email("e02");
    j.sync_folder(inbox).await.expect("sync paying");
    assert_eq!(
        subjects(&s.store, inbox),
        ["Subject e01", "Subject m1", "Subject m2"],
        "only the one in notFound is deleted"
    );
    assert_eq!(owed(&s, inbox), 0, "the ones left out are paid");
    let before = gets_naming(&s, "m1");
    j.sync_folder(inbox).await.expect("next sync");
    assert_eq!(gets_naming(&s, "m1"), before, "not asked for again");
    assert_eq!(subjects(&s.store, inbox).len(), 3);
}

/// #2524 self-review: an owed email left out of one answer only is asked for again at once,
/// and read: its flags from the server arrive although the first answer was cut short.
#[tokio::test]
async fn an_owed_email_left_out_of_one_answer_is_asked_for_again() {
    let s = stateless_setup(0).await;
    let mut j = syncer(&s).await;
    let inbox = j
        .refresh_mailboxes()
        .await
        .expect("mailboxes")
        .expect("inbox");
    j.sync_folder(inbox).await.expect("sync with no state");
    // Before the state is kept, so no `Email/changes` reports it: only the re-read reads it.
    s.server.set_keyword("m2", "$flagged");
    s.server.omit_state_from_get(false);
    j.sync_folder(inbox).await.expect("sync keeping the state");
    assert_eq!(owed(&s, inbox), 2);
    assert!(
        !seen_flagged(&s.store, inbox, "Subject m2").1,
        "not read yet"
    );
    s.server.leave_out_of_next_get("m2");
    let before = gets_naming(&s, "m2");
    j.sync_folder(inbox).await.expect("sync paying");
    assert_eq!(gets_naming(&s, "m2") - before, 2, "asked for twice");
    assert!(
        seen_flagged(&s.store, inbox, "Subject m2").1,
        "read the second time"
    );
    assert_eq!(owed(&s, inbox), 0);
}

/// #2524 self-review: a server whose `Email/get` answers carry no `notFound` at all (against
/// RFC 8620 §5.1) still has the owed rows of its destroyed emails deleted: an id such an answer
/// leaves out is taken as gone, as `Email/changes` updates take it.
#[tokio::test]
async fn an_answer_with_no_not_found_still_deletes_the_destroyed() {
    let s = stateless_setup(1).await;
    let mut j = syncer(&s).await;
    let inbox = j
        .refresh_mailboxes()
        .await
        .expect("mailboxes")
        .expect("inbox");
    j.sync_folder(inbox).await.expect("sync with no state");
    s.server.omit_state_from_get(false);
    j.sync_folder(inbox).await.expect("sync keeping the state");
    assert_eq!(owed(&s, inbox), 3);
    s.server.omit_not_found_from_get();
    s.server.forget_email("e01");
    j.sync_folder(inbox).await.expect("sync paying");
    assert_eq!(subjects(&s.store, inbox), ["Subject m1", "Subject m2"]);
    assert_eq!(owed(&s, inbox), 0);
}

/// #2524: a row with a queued action is neither read again nor deleted while the action waits,
/// although the server destroyed its email; once the action is gone, the re-read deletes it.
#[tokio::test]
async fn an_owed_row_with_a_queued_action_waits_for_it() {
    use mailcrane_core::actions::{apply_action, undo, Action};
    let s = stateless_setup(0).await;
    let mut j = syncer(&s).await;
    let inbox = j
        .refresh_mailboxes()
        .await
        .expect("mailboxes")
        .expect("inbox");
    j.sync_folder(inbox).await.expect("sync with no state");
    let m2 = row_of(&s, inbox, "m2").expect("m2");
    apply_action(&s.store, &[m2], Action::MarkRead, 0, &NoListener).expect("mark read");
    s.server.forget_email("m2");
    s.server.omit_state_from_get(false);
    j.sync_folder(inbox).await.expect("sync keeping the state");
    j.sync_folder(inbox).await.expect("sync paying");
    assert_eq!(row_of(&s, inbox, "m2"), Some(m2), "kept for its action");
    assert!(s.store.owes_flags(m2).expect("owed"), "still owed");
    assert!(
        seen_flagged(&s.store, inbox, "Subject m2").0,
        "the queued mark-read shows, not re-read"
    );
    let m1 = row_of(&s, inbox, "m1").expect("m1");
    assert!(!s.store.owes_flags(m1).expect("owed"), "m1 paid");

    assert!(undo(&s.store, m2, &NoListener).expect("undo"));
    j.sync_folder(inbox).await.expect("sync after undo");
    assert_eq!(row_of(&s, inbox, "m2"), None, "gone once the action is");
}

/// #2524: a network failure partway through the re-read keeps what was read and paid, and
/// leaves the rest owed and as it was; the next sync pays it. Batches of two (the server's
/// `maxObjectsInGet`), asked for in email id order: e01 e02, e03 e04, m1 m2.
#[tokio::test]
async fn a_failure_partway_through_the_re_read_keeps_the_rest_owed() {
    let s = stateless_setup(4).await;
    let mut j = syncer(&s).await;
    let inbox = j
        .refresh_mailboxes()
        .await
        .expect("mailboxes")
        .expect("inbox");
    j.sync_folder(inbox).await.expect("sync with no state");
    s.server.omit_state_from_get(false);
    j.sync_folder(inbox).await.expect("sync keeping the state");
    assert_eq!(owed(&s, inbox), 6);
    s.server.set_max_objects_in_get(2);
    let mut j = syncer(&s).await;
    // Destroyed with no change recorded, so `Email/changes` asks for nothing:
    // the re-read's first batch is answered, its second fails.
    s.server.forget_email("e02");
    s.server.forget_email("m2");
    s.server.fail_email_get_after(1);
    j.sync_folder(inbox)
        .await
        .expect("a failed re-read fails no sync");
    s.server.accept_api();
    assert_eq!(row_of(&s, inbox, "e02"), None, "the first batch was read");
    let e01 = row_of(&s, inbox, "e01").expect("e01");
    assert!(!s.store.owes_flags(e01).expect("owed"), "e01 paid");
    for id in ["e03", "e04", "m1", "m2"] {
        let row = row_of(&s, inbox, id).expect("kept");
        assert!(s.store.owes_flags(row).expect("owed"), "{id} still owed");
    }
    assert!(
        row_of(&s, inbox, "m2").is_some(),
        "not read, so not deleted"
    );

    j.sync_folder(inbox).await.expect("next sync");
    assert_eq!(owed(&s, inbox), 0);
    assert_eq!(row_of(&s, inbox, "m2"), None);
    assert_eq!(
        subjects(&s.store, inbox),
        ["Subject e01", "Subject e03", "Subject e04", "Subject m1"]
    );
}

/// #2524: a start-over (`cannotCalculateChanges`, RFC 8620 §5.2) after the debt is written
/// forgets the rows and their debt, and the refill stores the server's mail with nothing owed.
#[tokio::test]
async fn a_start_over_clears_the_debt_and_keeps_the_mail() {
    let s = stateless_setup(0).await;
    let mut j = syncer(&s).await;
    let inbox = j
        .refresh_mailboxes()
        .await
        .expect("mailboxes")
        .expect("inbox");
    j.sync_folder(inbox).await.expect("sync with no state");
    s.server.omit_state_from_get(false);
    j.sync_folder(inbox).await.expect("sync keeping the state");
    assert_eq!(owed(&s, inbox), 2);
    s.server
        .fail_method_with("Email/changes", "cannotCalculateChanges");
    j.sync_folder(inbox).await.expect("sync starting over");
    s.server.accept_api();
    assert_eq!(subjects(&s.store, inbox), ["Subject m1", "Subject m2"]);
    assert_eq!(owed(&s, inbox), 0);
    j.sync_folder(inbox).await.expect("next sync");
    assert_eq!(subjects(&s.store, inbox), ["Subject m1", "Subject m2"]);
}

/// #3013: over JMAP the message stored and submitted carries the photo
/// without its details too; the strip is before the protocols split.
#[tokio::test]
async fn strip_photo_details_from_a_jmap_send() {
    let s = sender(&[], &[]).await;
    let path = format!(
        "{}/../../../tests/fixtures/photos/gps-camera-owner.jpg",
        env!("CARGO_MANIFEST_DIR")
    );
    let original = std::fs::read(&path).unwrap_or_else(|e| panic!("{path}: {e}"));
    let mut draft = s.draft("Photo");
    draft.attachments.push(mailcrane_mime::OutgoingAttachment {
        filename: "beach.jpg".into(),
        mime_type: "image/jpeg".into(),
        bytes: original,
    });
    mailcrane_core::compose::send(&s.store, &s.secrets, &draft, &s.options())
        .await
        .expect("sent");
    let submissions = s.server.submissions();
    assert_eq!(submissions.len(), 1);
    let raw = s
        .server
        .email_raw(&submissions[0].email_id)
        .expect("the message on the server");
    let files = mailcrane_mime::attachments_of(&raw).expect("parse");
    assert_eq!(files.len(), 1);
    for detail in [
        "ExampleCam",
        "Ann Example",
        "owner@example.org",
        "12.345678",
    ] {
        assert!(
            !files[0]
                .bytes
                .windows(detail.len())
                .any(|w| w == detail.as_bytes()),
            "{detail} reached the server"
        );
    }
}
