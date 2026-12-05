//! JMAP identities (#1661, RFC 8621 §6) against the fake server: loading
//! and following them on sync, sending as one, the reply default, and a
//! draft keeping its choice.

#![allow(clippy::expect_used)] // test helpers may panic

use mailcrane_core::compose::{
    prepare_reply, send, ComposeDraft, ComposeIdentity, ReplyKind, SendError, SendOptions,
};
use mailcrane_core::drafts::{compose_of_fields, fields_of_compose, save_draft};
use mailcrane_core::events::NoListener;
use mailcrane_core::secrets::{Secret, SecretKey, SecretStore};
use mailcrane_core::sync::{JmapSyncer, SyncConfig};
use mailcrane_jmap::{Auth, ClientConfig};
use mailcrane_store::{AccountId, NewAccount, Security, Store};
use mailcrane_testkit::{FakeEmail, FakeJmap, MemorySecretStore};
use serde_json::json;
use std::time::Duration;

/// Only a hang guard, as in `jmap_sync.rs` (#409).
const HANG_GUARD: Duration = Duration::from_secs(60);

struct Setup {
    server: FakeJmap,
    store: Store,
    account: AccountId,
    config: ClientConfig,
}

async fn setup() -> Setup {
    let server = FakeJmap::builder()
        .email(FakeEmail {
            id: "m1".into(),
            mailbox_id: "mb-inbox".into(),
            received_at: "2026-11-20T08:00:00Z".into(),
            subject: "Order".into(),
            from: "bob@example.net".into(),
            seen: false,
            // Sent to the admin alias: in Cc in another case, and only in
            // Delivered-To after a forward.
            raw: "From: Bob <bob@example.net>\r\nTo: ADMIN@example.org, carol@example.net\r\n\
                  Delivered-To: alice@example.org\r\nSubject: Order\r\n\
                  Message-ID: <m1@example.net>\r\n\r\nHello\r\n"
                .into(),
        })
        .email(FakeEmail {
            id: "m2".into(),
            mailbox_id: "mb-inbox".into(),
            received_at: "2026-11-19T08:00:00Z".into(),
            subject: "Note".into(),
            from: "admin@example.org".into(),
            seen: false,
            // A note to self on the admin alias.
            raw: "From: Admin <admin@example.org>\r\nTo: admin@example.org\r\n\
                  Subject: Note\r\nMessage-ID: <m2@example.org>\r\n\r\nNote\r\n"
                .into(),
        })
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

async fn syncer(s: &Setup) -> JmapSyncer<'_> {
    JmapSyncer::connect(
        &s.store,
        &NoListener,
        s.account,
        &s.server.base_url(),
        Auth::Bearer("token".into()),
        s.config.clone(),
        SyncConfig::default(),
    )
    .await
    .expect("connect")
}

fn admin() -> serde_json::Value {
    json!({"id": "id-admin", "name": "Admin", "email": "admin@example.org",
           "replyTo": [{"name": "Desk", "email": "desk@example.org"}],
           "bcc": [{"name": null, "email": "archive@example.org"}],
           "textSignature": "-- \nAdmin", "htmlSignature": "", "mayDelete": true})
}

fn ids(store: &Store, account: AccountId) -> Vec<String> {
    let mut v: Vec<String> = store
        .jmap_identities(account)
        .expect("identities")
        .into_iter()
        .map(|i| i.identity_id)
        .collect();
    v.sort();
    v
}

fn draft(s: &Setup, identity: Option<ComposeIdentity>) -> ComposeDraft {
    ComposeDraft {
        security: Default::default(),
        priority: Default::default(),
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
        rich: None,
        identity,
    }
}

async fn send_draft(s: &Setup, d: &ComposeDraft) -> Result<(), SendError> {
    let secrets = MemorySecretStore::new();
    secrets
        .put(
            &SecretKey::account_password(s.account.0),
            &Secret::from_string("pw".into()),
        )
        .expect("password");
    let options = SendOptions {
        timeout: HANG_GUARD,
        extra_root_certs: vec![s.server.root_cert_der().to_vec()],
    };
    send(&s.store, &secrets, d, &options).await.map(|_| ())
}

/// Criteria 1 and 2: the sync loads every identity with its fields, then
/// follows creations, updates and removals through `Identity/changes`, and
/// reloads them all when the server can't calculate the changes.
#[tokio::test]
async fn identities_load_on_sync_and_follow_the_server() {
    let s = setup().await;
    let mut j = syncer(&s).await;
    j.refresh_mailboxes().await.expect("refresh");
    assert_eq!(ids(&s.store, s.account), vec!["id-1"]);

    s.server.put_identity(admin());
    j.refresh_mailboxes().await.expect("refresh");
    assert_eq!(ids(&s.store, s.account), vec!["id-1", "id-admin"]);
    let stored = s.store.jmap_identities(s.account).expect("identities");
    let a = stored
        .iter()
        .find(|i| i.identity_id == "id-admin")
        .expect("admin");
    assert_eq!(a.email, "admin@example.org");
    assert_eq!(a.reply_to[0].email, "desk@example.org");
    assert_eq!(a.bcc[0].email, "archive@example.org");
    assert_eq!(a.text_signature, "-- \nAdmin");
    assert_eq!(
        s.store.jmap_identity_state(s.account).expect("state"),
        Some(s.server.identity_state())
    );

    s.server.remove_identity("id-1");
    j.refresh_identities().await.expect("identities");
    assert_eq!(ids(&s.store, s.account), vec!["id-admin"]);

    // #1661 review: an update to an address this client refuses doesn't
    // leave the old row behind; the identity goes.
    s.server
        .put_identity(json!({"id": "id-admin", "name": "Admin", "email": "not an address"}));
    j.refresh_identities().await.expect("identities");
    assert!(ids(&s.store, s.account).is_empty());
    s.server.put_identity(admin());
    j.refresh_identities().await.expect("identities");
    assert_eq!(ids(&s.store, s.account), vec!["id-admin"]);

    // cannotCalculateChanges (RFC 8620 §5.2): the whole list again.
    s.server.forget_identity_changes();
    s.server
        .put_identity(json!({"id": "id-1", "name": "Alice", "email": "alice@example.org"}));
    j.refresh_identities().await.expect("identities");
    assert_eq!(ids(&s.store, s.account), vec!["id-1", "id-admin"]);
}

/// Criterion 2: the inbox sync a push wakes brings a renamed identity in,
/// with no folder refresh in between.
#[tokio::test]
async fn the_inbox_sync_a_push_wakes_refreshes_the_identities() {
    let s = setup().await;
    let mut j = syncer(&s).await;
    let inbox = j
        .refresh_mailboxes()
        .await
        .expect("refresh")
        .expect("inbox");
    s.server
        .put_identity(json!({"id": "id-1", "name": "Alice B", "email": "alice@example.org"}));
    // Once per sync: the same job doesn't ask again.
    j.sync_folder(inbox).await.expect("sync");
    assert_eq!(
        s.store.jmap_identities(s.account).expect("ids")[0].name,
        "Alice"
    );
    // The push wakes a new job, which syncs the inbox.
    syncer(&s).await.sync_folder(inbox).await.expect("sync");
    let stored = s.store.jmap_identities(s.account).expect("identities");
    assert_eq!(stored.len(), 1);
    assert_eq!(stored[0].name, "Alice B");
}

/// Criterion 1: a session without the submission capability keeps none.
#[tokio::test]
async fn an_account_that_cannot_send_keeps_no_identities() {
    let s = setup().await;
    syncer(&s).await.refresh_mailboxes().await.expect("refresh");
    assert_eq!(ids(&s.store, s.account), vec!["id-1"]);
    s.server.drop_submission();
    syncer(&s)
        .await
        .refresh_mailboxes()
        .await
        .expect("mail sync still works");
    assert!(ids(&s.store, s.account).is_empty());
}

/// Criteria 5 and 6: sent as admin@, the submission names the admin
/// identity, From and the envelope are admin@, the identity's Reply-To is
/// written and its Bcc gets a copy without a header.
#[tokio::test]
async fn sending_as_an_identity_uses_its_address_reply_to_and_bcc() {
    let s = setup().await;
    s.server.put_identity(admin());
    syncer(&s).await.refresh_mailboxes().await.expect("refresh");
    let d = draft(
        &s,
        Some(ComposeIdentity {
            identity_id: "id-admin".into(),
            email: "admin@example.org".into(),
        }),
    );
    send_draft(&s, &d).await.expect("sent");
    let submissions = s.server.submissions();
    assert_eq!(submissions.len(), 1);
    let sub = &submissions[0];
    assert_eq!(sub.identity_id, "id-admin");
    assert_eq!(sub.mail_from, "admin@example.org");
    assert!(sub.rcpt_to.contains(&"archive@example.org".to_string()));
    let raw = String::from_utf8(s.server.email_raw(&sub.email_id).expect("raw")).expect("utf-8");
    assert!(raw.contains("From: Admin <admin@example.org>"), "{raw}");
    assert!(raw.contains("Reply-To: Desk <desk@example.org>"), "{raw}");
    assert!(!raw.to_ascii_lowercase().contains("archive@"), "{raw}");
}

/// Criterion 7: an identity removed on the server since the last sync is
/// never submitted; the send is refused clearly instead.
#[tokio::test]
async fn an_identity_removed_since_the_sync_is_refused() {
    let s = setup().await;
    s.server.put_identity(admin());
    syncer(&s).await.refresh_mailboxes().await.expect("refresh");
    s.server.remove_identity("id-admin");
    let d = draft(
        &s,
        Some(ComposeIdentity {
            identity_id: "id-admin".into(),
            email: "admin@example.org".into(),
        }),
    );
    assert_eq!(send_draft(&s, &d).await, Err(SendError::InvalidSender));
    // A choice no stored identity covers is refused before anything is built.
    let d = draft(
        &s,
        Some(ComposeIdentity {
            identity_id: "id-1".into(),
            email: "mallory@example.net".into(),
        }),
    );
    assert_eq!(send_draft(&s, &d).await, Err(SendError::InvalidSender));
    // #1661 review: a wildcard's pattern is never a From address.
    s.server
        .put_identity(json!({"id": "id-any", "name": "", "email": "*@example.org"}));
    syncer(&s).await.refresh_mailboxes().await.expect("refresh");
    let d = draft(
        &s,
        Some(ComposeIdentity {
            identity_id: "id-any".into(),
            email: "*@example.org".into(),
        }),
    );
    assert_eq!(send_draft(&s, &d).await, Err(SendError::InvalidSender));
    assert!(s.server.submissions().is_empty());
}

/// #1661 review: the identity's Bcc counts towards the recipient limit.
#[tokio::test]
async fn an_identity_bcc_over_the_recipient_limit_is_refused() {
    let s = setup().await;
    s.server.put_identity(admin());
    syncer(&s).await.refresh_mailboxes().await.expect("refresh");
    let mut d = draft(
        &s,
        Some(ComposeIdentity {
            identity_id: "id-admin".into(),
            email: "admin@example.org".into(),
        }),
    );
    d.to = (0..500).map(|i| format!("r{i}@example.net")).collect();
    assert_eq!(send_draft(&s, &d).await, Err(SendError::TooManyRecipients));
    assert!(s.server.submissions().is_empty());
}

/// #1661 review: a plain reply to a note to self on the alias goes back to
/// the alias; only reply all leaves the identity's own address out.
#[tokio::test]
async fn a_plain_reply_to_a_note_to_self_keeps_its_recipient() {
    let s = setup().await;
    s.server.put_identity(admin());
    let mut j = syncer(&s).await;
    let inbox = j
        .refresh_mailboxes()
        .await
        .expect("refresh")
        .expect("inbox");
    j.sync_folder(inbox).await.expect("sync");
    let note = s
        .store
        .list_messages(inbox, 10, 0)
        .expect("list")
        .into_iter()
        .find(|m| m.details.subject == "Note")
        .expect("note")
        .id;
    j.fetch_body(note).await.expect("body");
    let reply = prepare_reply(&s.store, note, ReplyKind::Reply, "wrote:").expect("reply");
    assert_eq!(
        reply.identity.map(|i| i.identity_id).as_deref(),
        Some("id-admin")
    );
    assert_eq!(reply.to.len(), 1, "{:?}", reply.to);
    assert!(reply.to[0].contains("admin@example.org"), "{:?}", reply.to);
}

/// Criterion 4 end to end: a reply to a message sent to ADMIN@ starts as
/// admin@, and reply all leaves that address out of the recipients.
#[tokio::test]
async fn a_reply_to_the_admin_alias_is_sent_as_admin() {
    let s = setup().await;
    s.server.put_identity(admin());
    let mut j = syncer(&s).await;
    let inbox = j
        .refresh_mailboxes()
        .await
        .expect("refresh")
        .expect("inbox");
    j.sync_folder(inbox).await.expect("sync");
    let message = s.store.list_messages(inbox, 10, 0).expect("list")[0].id;
    j.fetch_body(message).await.expect("body");
    let reply = prepare_reply(&s.store, message, ReplyKind::ReplyAll, "wrote:").expect("reply");
    assert_eq!(
        reply.identity,
        Some(ComposeIdentity {
            identity_id: "id-admin".into(),
            email: "admin@example.org".into(),
        })
    );
    let everyone = [reply.to.clone(), reply.cc.clone()].concat().join(",");
    assert!(
        !everyone.to_ascii_lowercase().contains("admin@"),
        "{everyone}"
    );
    assert!(everyone.contains("carol@example.net"), "{everyone}");
}

/// Criterion 8: a draft keeps the identity chosen for it.
#[tokio::test]
async fn a_draft_keeps_its_identity() {
    let s = setup().await;
    let chosen = ComposeIdentity {
        identity_id: "id-admin".into(),
        email: "admin@example.org".into(),
    };
    let fields = fields_of_compose(draft(&s, Some(chosen.clone())));
    let id = save_draft(&s.store, s.account, None, &fields, 0).expect("saved");
    let saved = s.store.get_draft(id).expect("get").expect("draft");
    assert_eq!(
        compose_of_fields(s.account, saved.fields).identity,
        Some(chosen)
    );
}

/// Path coverage (rule 123): the outbox row keeps the identity, through a
/// delete and its undo (`outbox_deleted`), and Undo send gives it back to
/// the draft.
#[tokio::test]
async fn the_outbox_keeps_the_identity_through_delete_and_undo() {
    use mailcrane_core::outbox::{delete, enqueue, undo_delete, undo_send};
    let s = setup().await;
    s.server.put_identity(admin());
    syncer(&s).await.refresh_mailboxes().await.expect("refresh");
    let chosen = ComposeIdentity {
        identity_id: "id-admin".into(),
        email: "admin@example.org".into(),
    };
    let id = enqueue(&s.store, &draft(&s, Some(chosen.clone())), 1_000, 0).expect("queued");
    let identity_of = |id| {
        let m = s.store.get_outbox(id).expect("get").expect("row");
        (m.fields.identity_id, m.fields.identity_email)
    };
    let want = (
        Some("id-admin".to_string()),
        Some("admin@example.org".to_string()),
    );
    assert_eq!(identity_of(id), want);
    delete(&s.store, id, 1).expect("deleted");
    assert!(undo_delete(&s.store, id, 2).expect("undo"));
    assert_eq!(identity_of(id), want);
    let draft_id = undo_send(&s.store, id, 3)
        .expect("undo send")
        .expect("draft");
    let saved = s.store.get_draft(draft_id).expect("get").expect("draft");
    assert_eq!(
        compose_of_fields(s.account, saved.fields).identity,
        Some(chosen)
    );
}
