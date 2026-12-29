//! JMAP identities (#1661, RFC 8621 §6) against the fake server: loading
//! and following them on sync, sending as one, the reply default, and a
//! draft keeping its choice.

#![allow(clippy::expect_used)] // test helpers may panic

use mailcrane_core::compose::{
    identity_signature, prepare_reply, send, ComposeDraft, ComposeIdentity, ReplyKind, SendError,
    SendOptions,
};
use mailcrane_core::drafts::{compose_of_fields, fields_of_compose, open_draft, save_draft};
use mailcrane_core::events::NoListener;
use mailcrane_core::pgp;
use mailcrane_core::secret_at_rest::WrapPolicy;
use mailcrane_core::secrets::{Secret, SecretKey, SecretStore};
use mailcrane_core::sync::{JmapSyncer, SyncConfig};
use mailcrane_jmap::{Auth, ClientConfig};
use mailcrane_store::{AccountId, FolderRole, NewAccount, Security, Store};
use mailcrane_testkit::{FakeEmail, FakeJmap, MemoryKeyWrap, MemorySecretStore};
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
    setup_with(Store::open_in_memory().expect("store")).await
}

async fn setup_with(store: Store) -> Setup {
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
        .email(FakeEmail {
            id: "m3".into(),
            mailbox_id: "mb-inbox".into(),
            received_at: "2026-11-18T08:00:00Z".into(),
            subject: "Forwarded to the admin alias".into(),
            from: "bob@example.net".into(),
            seen: false,
            // To a list, then the admin alias, forwarded to the account's
            // address: only the Delivered-To fields name them (#1675 review).
            raw: include_str!("../../../../tests/fixtures/mime/delivered-to-alias.eml").into(),
        })
        .email(FakeEmail {
            id: "m4".into(),
            mailbox_id: "mb-inbox".into(),
            received_at: "2026-11-17T08:00:00Z".into(),
            subject: "Sent as admin".into(),
            from: "admin@example.org".into(),
            seen: false,
            // The user's own message, sent as the admin alias.
            raw: "From: Admin <admin@example.org>\r\nTo: Bob <bob@example.net>\r\n\
                  Subject: Sent as admin\r\nMessage-ID: <m4@example.org>\r\n\r\nHi\r\n"
                .into(),
        })
        .start()
        .await
        .expect("server");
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

/// #1680 review: a server that gives no Identity state still has its whole
/// list applied on every refresh, so a new identity shows up.
#[tokio::test]
async fn identities_follow_a_server_that_gives_no_state() {
    let s = setup().await;
    s.server.blank_identity_state();
    let mut j = syncer(&s).await;
    j.refresh_identities().await.expect("identities");
    assert_eq!(ids(&s.store, s.account), vec!["id-1"]);
    s.server.put_identity(admin());
    j.refresh_identities().await.expect("identities");
    assert_eq!(ids(&s.store, s.account), vec!["id-1", "id-admin"]);
}

/// #1680 review: a From kept without an identity id (none stored yet, or a
/// server copy's From) stays on the outbox row, so Undo gives it back
/// rather than the account's address.
#[tokio::test]
async fn the_outbox_keeps_a_from_without_an_identity_id() {
    use mailcrane_core::outbox::{enqueue, undo_send};
    let s = setup().await;
    // No sync: no identities are stored.
    let kept = ComposeIdentity {
        identity_id: String::new(),
        email: "sales@example.org".into(),
    };
    let id = enqueue(&s.store, &draft(&s, Some(kept.clone())), 1_000, 0).expect("queued");
    let m = s.store.get_outbox(id).expect("get").expect("row");
    assert_eq!(
        m.fields.identity_email.as_deref(),
        Some("sales@example.org")
    );
    let draft_id = undo_send(&s.store, id, 1)
        .expect("undo send")
        .expect("draft");
    let saved = s.store.get_draft(draft_id).expect("get").expect("draft");
    assert_eq!(
        compose_of_fields(s.account, saved.fields).identity,
        Some(kept)
    );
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

/// #1675 review, finding 7: changed identities are read no more per
/// `Identity/get` than the server's maxObjectsInGet (RFC 8620 §5.1).
#[tokio::test]
async fn changed_identities_are_read_in_maxobjectsinget_chunks() {
    let s = setup().await;
    s.server.set_max_objects_in_get(1);
    let mut j = syncer(&s).await;
    j.refresh_mailboxes().await.expect("refresh");
    assert_eq!(ids(&s.store, s.account), vec!["id-1"]);
    s.server.put_identity(admin());
    s.server
        .put_identity(json!({"id": "id-1", "name": "Alice A.", "email": "alice@example.org"}));
    j.refresh_identities().await.expect("identities");
    assert_eq!(ids(&s.store, s.account), vec!["id-1", "id-admin"]);
    let stored = s.store.jmap_identities(s.account).expect("identities");
    assert!(stored.iter().any(|i| i.name == "Alice A."), "{stored:?}");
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

/// #2498: identities an older build stored with invisible characters (before #2486 cleaned them)
/// are read whole again after the upgrade, although their Identity state still matches the
/// server's: migration 0069 forgets the state, so the next sync fetches the whole list.
#[tokio::test]
async fn identities_stored_before_the_cleaning_are_read_again() {
    let dir = tempfile::tempdir().expect("dir");
    let path = dir.path().join("m.db");
    let s = setup_with(Store::open(&path).expect("store")).await;
    let dirty = "Ali\u{200b}ce\u{202e}";
    s.server.put_identity(
        json!({"id": "id-1", "name": dirty, "email": "alice@example.org",
        "textSignature": "-- \nAli\u{200b}ce"}),
    );
    syncer(&s)
        .await
        .refresh_identities()
        .await
        .expect("identities");
    let state = s.store.jmap_identity_state(s.account).expect("state");
    assert_eq!(state, Some(s.server.identity_state()));
    let Setup {
        server,
        store,
        account,
        config,
    } = s;
    drop(store);
    // What a build before #2486 left: the server's text as it came, at the server's state, in a
    // schema at version 68, so without 0070's column (#2478), 0071's table (#2548) or 0076's column (#2492) either.
    rusqlite::Connection::open(&path)
        .expect("open")
        .execute_batch(&format!(
            "UPDATE jmap_identities SET name = '{dirty}', text_signature = '-- \nAli\u{200b}ce';
             DROP TRIGGER IF EXISTS drafts_upload_leftover;
             ALTER TABLE draft_upload_leftovers DROP COLUMN field_hashes;
             ALTER TABLE draft_upload_leftovers DROP COLUMN unread_last_at;
             DROP TABLE one_time_fixup_failures;
             DROP TABLE one_time_fixups;
             ALTER TABLE drafts DROP COLUMN upload_field_hashes;
             ALTER TABLE drafts DROP COLUMN keep_photo_details;
             ALTER TABLE outbox DROP COLUMN keep_photo_details;
             ALTER TABLE outbox_deleted DROP COLUMN keep_photo_details;
             ALTER TABLE draft_upload_leftovers DROP COLUMN unread_passes;
             DROP TABLE templates;
             DROP TABLE imap_search_rows;
             DROP TRIGGER gone_copies_remember;
             DROP TABLE gone_copies;
             ALTER TABLE accounts DROP COLUMN own_domains;
             ALTER TABLE accounts DROP COLUMN outside_note_enabled;
             ALTER TABLE accounts DROP COLUMN reply_all_threshold;
             ALTER TABLE pending_op_messages DROP COLUMN copied_uid;
             DROP TRIGGER copy_claims_release;
             DROP TABLE copy_claims;
             DROP TABLE headers_owed;
             DROP TRIGGER correspondents_received_placeholder;
             ALTER TABLE messages DROP COLUMN unreadable;
             DROP TABLE meta;
             DROP TABLE blocked_senders;
             DROP TABLE jmap_paging;
             ALTER TABLE drafts DROP COLUMN security_chosen;
             ALTER TABLE outbox DROP COLUMN security_chosen;
             ALTER TABLE outbox_deleted DROP COLUMN security_chosen;
             ALTER TABLE outbox DROP COLUMN give_up_from;
             ALTER TABLE outbox_deleted DROP COLUMN give_up_from;
             DROP INDEX idx_messages_text_bytes;
             ALTER TABLE messages DROP COLUMN text_dropped;
             ALTER TABLE messages DROP COLUMN text_bytes;
             PRAGMA user_version = 68;"
        ))
        .expect("downgrade");
    let s = Setup {
        server,
        store: Store::open(&path).expect("upgrade"),
        account,
        config,
    };
    assert_eq!(s.store.jmap_identity_state(s.account).expect("state"), None);
    let kept = s.store.jmap_identities(s.account).expect("identities");
    assert_eq!(kept.len(), 1, "the rows stay until the next sync");

    syncer(&s)
        .await
        .refresh_identities()
        .await
        .expect("identities");
    let stored = s.store.jmap_identities(s.account).expect("identities");
    assert_eq!(stored.len(), 1);
    assert_eq!(stored[0].name, "Alice");
    assert_eq!(stored[0].text_signature, "-- \nAlice");
    assert_eq!(
        s.store.jmap_identity_state(s.account).expect("state"),
        Some(s.server.identity_state())
    );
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
/// written and its Bcc gets a copy without a header. Compose puts that Bcc
/// in the field; the send takes the field as it is (#1675 review).
#[tokio::test]
async fn sending_as_an_identity_uses_its_address_reply_to_and_bcc() {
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
    d.bcc = vec!["archive@example.org".into()];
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

/// #1675 review: an identity's Bcc the user took out of the field gets no
/// copy. The field is what is sent; the send never adds it back.
#[tokio::test]
async fn an_identity_bcc_taken_out_of_the_field_gets_no_copy() {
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
    assert!(!submissions.is_empty());
    for sub in submissions {
        assert_eq!(sub.identity_id, "id-admin");
        assert!(
            !sub.rcpt_to.contains(&"archive@example.org".to_string()),
            "{:?}",
            sub.rcpt_to
        );
    }
}

/// #1675 review: sent as an alias with no key of its own, the message
/// carries no Autocrypt header, whose addr must be From (Level 1 "The
/// Autocrypt Header") and would otherwise name the account's address. From
/// the account's own address it has one.
#[tokio::test]
async fn an_alias_without_a_key_of_its_own_sends_no_autocrypt_header() {
    let s = setup().await;
    s.server.put_identity(admin());
    syncer(&s).await.refresh_mailboxes().await.expect("refresh");
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_secs();
    let now = i64::try_from(now).expect("time");
    pgp::generate(
        &s.store,
        &MemoryKeyWrap::new(),
        "Alice <alice@example.org>",
        Some(s.account),
        WrapPolicy::Plain,
        now - 86_400,
    )
    .expect("key");
    send_draft(&s, &draft(&s, None)).await.expect("sent");
    let admin = ComposeIdentity {
        identity_id: "id-admin".into(),
        email: "admin@example.org".into(),
    };
    send_draft(&s, &draft(&s, Some(admin))).await.expect("sent");
    let submissions = s.server.submissions();
    assert_eq!(submissions.len(), 2);
    let autocrypt = |i: usize| {
        let raw = s.server.email_raw(&submissions[i].email_id).expect("raw");
        mailcrane_mime::autocrypt::autocrypt_fields(&raw)
            .expect("fields")
            .autocrypt
    };
    assert_eq!(autocrypt(0).len(), 1);
    assert!(autocrypt(0)[0].contains("alice@example.org"));
    assert!(autocrypt(1).is_empty(), "{:?}", autocrypt(1));
}

/// #1675 review: a draft opened from its server copy (another device's,
/// or one this device lost) gets its identity back from its From: an exact
/// address first, then a wildcard. A From no identity covers is kept as it
/// is, never replaced by the account's address.
#[tokio::test]
async fn a_draft_from_its_server_copy_gets_its_identity_back() {
    let s = setup().await;
    s.server.put_identity(admin());
    s.server
        .put_identity(json!({"id": "id-any", "name": "", "email": "*@example.com"}));
    for (id, from) in [
        ("d1", "Admin <ADMIN@example.org>"),
        ("d2", "Sales <sales@example.com>"),
        ("d3", "Old <old@example.net>"),
        ("d4", "Alice <alice@example.org>"),
    ] {
        s.server.deliver(FakeEmail {
            id: id.into(),
            mailbox_id: "mb-drafts".into(),
            received_at: "2026-11-21T08:00:00Z".into(),
            subject: id.into(),
            from: from.into(),
            seen: true,
            raw: format!(
                "From: {from}\r\nTo: bob@example.net\r\nSubject: {id}\r\n\
                 Message-ID: <{id}@example.org>\r\n\r\nDraft\r\n"
            ),
        });
    }
    let mut j = syncer(&s).await;
    j.refresh_mailboxes().await.expect("refresh");
    let drafts = s
        .store
        .list_folders(s.account)
        .expect("folders")
        .into_iter()
        .find(|f| f.details.role == Some(FolderRole::Drafts))
        .expect("drafts")
        .id;
    j.sync_folder(drafts).await.expect("sync");
    let mut got = std::collections::BTreeMap::new();
    for m in s.store.list_messages(drafts, 10, 0).expect("list") {
        j.fetch_body(m.id).await.expect("body");
        let id = open_draft(&s.store, m.id, 0).expect("open");
        let saved = s.store.get_draft(id).expect("get").expect("draft");
        got.insert(
            m.details.subject.clone(),
            compose_of_fields(s.account, saved.fields),
        );
    }
    // The kept From is refused when sent, never sent from alice@ instead.
    assert_eq!(
        send_draft(&s, &got["d3"]).await,
        Err(SendError::InvalidSender)
    );
    assert!(s.server.submissions().is_empty());
    let got: std::collections::BTreeMap<_, _> =
        got.into_iter().map(|(k, d)| (k, d.identity)).collect();
    let identity = |id: &str, email: &str| {
        Some(ComposeIdentity {
            identity_id: id.into(),
            email: email.into(),
        })
    };
    assert_eq!(got["d1"], identity("id-admin", "admin@example.org"));
    assert_eq!(got["d2"], identity("id-any", "sales@example.com"));
    assert_eq!(got["d3"], identity("", "old@example.net"));
    // The fake server's own identity for the account.
    assert_eq!(got["d4"], identity("id-1", "alice@example.org"));
}

/// #1675 review: reply, reply all and forward never fail because the
/// identities can't be read; they start with no identity instead.
#[tokio::test]
async fn a_reply_without_readable_identities_starts_with_none() {
    let dir = tempfile::tempdir().expect("dir");
    let path = dir.path().join("m.db");
    let s = setup_with(Store::open(&path).expect("store")).await;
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
    rusqlite::Connection::open(&path)
        .expect("db")
        .execute_batch("DROP TABLE jmap_identities;")
        .expect("drop");
    for kind in [ReplyKind::Reply, ReplyKind::ReplyAll, ReplyKind::Forward] {
        let reply = prepare_reply(&s.store, message, kind, "wrote:").expect("reply");
        assert_eq!(reply.identity, None, "{kind:?}");
    }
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

/// A reply of `kind` to the synced message with `subject`, the admin alias
/// on the server.
async fn reply_to(s: &Setup, subject: &str, kind: ReplyKind) -> ComposeDraft {
    s.server.put_identity(admin());
    let mut j = syncer(s).await;
    let inbox = j
        .refresh_mailboxes()
        .await
        .expect("refresh")
        .expect("inbox");
    j.sync_folder(inbox).await.expect("sync");
    let message = s
        .store
        .list_messages(inbox, 10, 0)
        .expect("list")
        .into_iter()
        .find(|m| m.details.subject == subject)
        .expect("message")
        .id;
    j.fetch_body(message).await.expect("body");
    prepare_reply(&s.store, message, kind, "wrote:").expect("reply")
}

/// #1675 review, finding 1: sent to a list, delivered to the admin alias
/// and forwarded from it to the account's address, a reply starts as the
/// alias: the earliest Delivered-To, not the account's address above it.
#[tokio::test]
async fn a_reply_through_a_forwarding_alias_is_sent_as_the_alias() {
    let s = setup().await;
    for kind in [ReplyKind::Reply, ReplyKind::ReplyAll] {
        let reply = reply_to(&s, "Forwarded to the admin alias", kind).await;
        assert_eq!(
            reply.identity,
            Some(ComposeIdentity {
                identity_id: "id-admin".into(),
                email: "admin@example.org".into(),
            }),
            "{kind:?}"
        );
    }
}

/// #1675 review, finding 5: a reply to the user's own message sent as the
/// admin alias starts as the alias, not the account's address.
#[tokio::test]
async fn a_reply_to_a_message_sent_as_an_alias_is_sent_as_it() {
    let s = setup().await;
    let reply = reply_to(&s, "Sent as admin", ReplyKind::Reply).await;
    assert_eq!(
        reply.identity.map(|i| i.identity_id).as_deref(),
        Some("id-admin")
    );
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

/// Identity `n` with only an HTML signature of about `bytes`: the person's
/// name, then a logo as an inline `data:` image (#2455).
fn html_only(n: usize, bytes: usize) -> serde_json::Value {
    let html = format!(
        "<p>Person {n}</p><img src=\"data:image/png;base64,{}\">",
        "iVBORw0KGgo".repeat(bytes / 11)
    );
    json!({"id": format!("id-{n:02}"), "name": format!("Person {n}"),
        "email": format!("p{n}@example.org"), "textSignature": "", "htmlSignature": html})
}

/// #2455: identities whose HTML signatures together pass the 4 MiB call
/// cap still sync, each keeping its HTML signature, on every path that
/// reads identities: the first full read, `Identity/changes`, and the full
/// read after `cannotCalculateChanges`. Compose gets the signature text
/// from it, as it did when the identity came in one call.
#[tokio::test]
async fn html_only_signatures_over_the_call_cap_reach_compose() {
    let s = setup().await;
    let all: Vec<serde_json::Value> = (0..20).map(|n| html_only(n, 256 * 1024)).collect();
    for i in &all {
        s.server.put_identity(i.clone());
    }
    let full = serde_json::to_vec(&all).expect("json").len();
    assert!(full > mailcrane_jmap::MAX_CALL_RESPONSE_BYTES, "{full}");
    let check = |what: &str| {
        let stored = s.store.jmap_identities(s.account).expect("identities");
        assert_eq!(stored.len(), 21, "{what}");
        for i in &all {
            let got = stored
                .iter()
                .find(|g| g.identity_id == i["id"])
                .expect("identity");
            let html: String = i["htmlSignature"]
                .as_str()
                .expect("html")
                .chars()
                .take(mailcrane_jmap::MAX_SIGNATURE_CHARS)
                .collect();
            assert!(got.html_signature == html, "{what}: {}", got.identity_id);
            assert_eq!(identity_signature(got), got.name, "{what}");
        }
    };
    let mut j = syncer(&s).await;
    j.refresh_mailboxes().await.expect("first sync");
    check("full read");

    // An update read through Identity/changes.
    s.server.put_identity(small(3, "<p>New 3</p>"));
    j.refresh_identities().await.expect("changes");
    assert_eq!(
        stored_html(&s, "id-03"),
        ("<p>New 3</p>".into(), "New 3".into())
    );

    // Every identity again after cannotCalculateChanges.
    s.server.forget_identity_changes();
    s.server.put_identity(small(5, "<p>New 5</p>"));
    j.refresh_identities().await.expect("full again");
    assert_eq!(
        stored_html(&s, "id-05"),
        ("<p>New 5</p>".into(), "New 5".into())
    );
    let (html, text) = stored_html(&s, "id-07");
    assert!(html.starts_with("<p>Person 7</p><img"), "{text}");
    assert_eq!(text, "Person 7");
}

/// Identity `n` with only a short HTML signature.
fn small(n: usize, html: &str) -> serde_json::Value {
    json!({"id": format!("id-{n:02}"), "name": format!("Person {n}"),
        "email": format!("p{n}@example.org"), "textSignature": "", "htmlSignature": html})
}

/// The stored HTML signature of identity `id`, and compose's text of it.
fn stored_html(s: &Setup, id: &str) -> (String, String) {
    let stored = s.store.jmap_identities(s.account).expect("identities");
    let got = stored
        .iter()
        .find(|g| g.identity_id == id)
        .expect("identity");
    (got.html_signature.clone(), identity_signature(got))
}
