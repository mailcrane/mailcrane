//! #555 path 5 (rule 123): a trusted, authenticated sender's message allows its images the same way
//! whether it came over IMAP or JMAP. Both store the raw message, so one check reads both; this
//! syncs the same fixture through the testkit's fake IMAP and JMAP servers end to end.

// Lets clippy's test allowances (clippy.toml) cover the helpers too.
#![cfg(test)]

use mailcrane_core::events::{CoreEvent, EventListener, NoListener};
use mailcrane_core::sync::{FolderSyncer, JmapSyncer, SyncConfig};
use mailcrane_core::trusted_images;
use mailcrane_imap::{save_folders, ImapConfig, ImapSecurity, Secret, Session};
use mailcrane_jmap::{Auth, ClientConfig};
use mailcrane_store::{AccountId, NewAccount, Security, Store, TrustKind};
use mailcrane_testkit::{FakeEmail, FakeImap, FakeJmap};
use std::time::Duration;

const USER: &str = "alice@example.org";
const PASSWORD: &str = "s3cret-value";
const NOW: i64 = 1_800_000_000;

struct Quiet;

impl EventListener for Quiet {
    fn on_event(&self, _event: CoreEvent) {}
}

fn fixture(name: &str) -> Vec<u8> {
    let path = format!(
        "{}/../../../tests/fixtures/mime/{name}",
        env!("CARGO_MANIFEST_DIR")
    );
    std::fs::read(&path).unwrap_or_else(|e| panic!("{path}: {e}"))
}

fn account(email: &str) -> NewAccount {
    NewAccount {
        display_name: "Alice".into(),
        email: email.into(),
        imap_host: "localhost".into(),
        imap_port: 993,
        imap_security: Security::Tls,
        smtp_host: "localhost".into(),
        smtp_port: 465,
        smtp_security: Security::Tls,
        username: email.into(),
    }
}

/// Whether the stored message's images load without asking, before and after trusting its domain.
fn allowed_before_and_after(store: &Store, account: AccountId, body: &[u8]) -> (bool, bool) {
    let parsed = mailcrane_mime::parse_message(body).expect("parses");
    let before = trusted_images::images_allowed(store, account, &parsed, None).expect("read");
    trusted_images::trust(store, account, TrustKind::Domain, "example.net", NOW).expect("trust");
    let after = trusted_images::images_allowed(store, account, &parsed, None).expect("read");
    (before, after)
}

#[tokio::test]
async fn over_imap() {
    for (name, want) in [
        ("trusted-images-pass.eml", (false, true)),
        ("trusted-images-fail.eml", (false, false)),
    ] {
        let raw = fixture(name);
        let imap = FakeImap::builder()
            .user(USER, PASSWORD)
            .folder("INBOX", vec![raw.clone()])
            .start()
            .await
            .expect("imap");
        let store = Store::open_in_memory().expect("store");
        let account = store.insert_account(&account(USER)).expect("account");
        let mut config =
            ImapConfig::new("localhost", imap.addr().port(), ImapSecurity::ImplicitTls)
                .with_extra_root_cert(imap.root_cert_der().to_vec());
        config.command_timeout = Duration::from_millis(500);
        let mut session = Session::connect(&config, USER, &Secret::new(PASSWORD))
            .await
            .expect("connects");
        let listed = session.list_folders().await.expect("list");
        let ids = save_folders(&store, account, &listed).expect("save");
        let inbox = listed
            .iter()
            .zip(ids)
            .find(|(f, _)| f.raw_name == "INBOX")
            .map(|(_, id)| id)
            .expect("inbox");
        let mut syncer =
            FolderSyncer::new(&store, &mut session, &Quiet, account, SyncConfig::default());
        syncer.sync_folder(inbox).await.expect("sync");
        let id = store.list_messages(inbox, 1, 0).expect("list")[0].id;
        syncer.fetch_body(id).await.expect("body");
        let body = store.get_body(id).expect("read").expect("stored");
        assert_eq!(body, raw, "{name}: stored byte for byte");
        assert_eq!(
            allowed_before_and_after(&store, account, &body),
            want,
            "{name}"
        );
        session.logout().await;
    }
}

#[tokio::test]
async fn over_jmap() {
    for (name, want) in [
        ("trusted-images-pass.eml", (false, true)),
        ("trusted-images-fail.eml", (false, false)),
    ] {
        let raw = String::from_utf8(fixture(name)).expect("ASCII fixture");
        let server = FakeJmap::builder()
            .email(FakeEmail {
                id: "m1".into(),
                mailbox_id: "mb-inbox".into(),
                received_at: "2026-11-25T08:00:00Z".into(),
                subject: "Trusted images".into(),
                from: "ana@example.net".into(),
                seen: false,
                raw: raw.clone(),
            })
            .start()
            .await
            .expect("server");
        let store = Store::open_in_memory().expect("store");
        let account = store
            .insert_jmap_account(&account(USER), &server.base_url())
            .expect("account");
        let mut j = JmapSyncer::connect(
            &store,
            &NoListener,
            account,
            &server.base_url(),
            Auth::Bearer("token".into()),
            ClientConfig {
                timeout: Duration::from_secs(60),
                extra_roots: vec![server.root_cert_der().to_vec()],
            },
            SyncConfig::default(),
        )
        .await
        .expect("connect");
        let inbox = j
            .refresh_mailboxes()
            .await
            .expect("mailboxes")
            .expect("inbox");
        j.sync_folder(inbox).await.expect("sync");
        let id = store.list_messages(inbox, 1, 0).expect("list")[0].id;
        j.fetch_body(id).await.expect("body");
        let body = store.get_body(id).expect("read").expect("stored");
        assert_eq!(body, raw.as_bytes(), "{name}: stored byte for byte");
        assert_eq!(
            allowed_before_and_after(&store, account, &body),
            want,
            "{name}"
        );
    }
}

/// #555 path 2: removing the account removes its trusted entries.
#[test]
fn removing_the_account_removes_its_list() {
    let store = Store::open_in_memory().expect("store");
    let a = store.insert_account(&account(USER)).expect("account");
    let b = store
        .insert_account(&account("bob@example.org"))
        .expect("account");
    for id in [a, b] {
        trusted_images::trust(&store, id, TrustKind::Domain, "example.net", NOW).expect("trust");
    }
    assert!(store.delete_account(a).expect("delete"));
    assert!(trusted_images::list(&store, a).expect("list").is_empty());
    assert_eq!(
        trusted_images::list(&store, b).expect("list").len(),
        1,
        "only that account's"
    );
}
