//! The sender's priority, stored at header sync over IMAP (#264), from the
//! header lines fetched with the list: no body is downloaded for it.

// Lets clippy's test allowances (clippy.toml) cover the helpers too.
#![cfg(test)]

use mailcrane_core::events::{CoreEvent, EventListener};
use mailcrane_core::sync::{FolderSyncer, SyncConfig};
use mailcrane_imap::{save_folders, ImapConfig, ImapSecurity, Secret, Session};
use mailcrane_store::{BodyState, NewAccount, Priority, Security, Store};
use mailcrane_testkit::FakeImap;
use std::time::Duration;

const USER: &str = "alice@example.org";
const PASSWORD: &str = "s3cret-value";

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

#[tokio::test]
async fn priority_comes_with_the_headers() {
    let cases = [
        ("priority-x-high.eml", Priority::High),
        ("priority-importance-low.eml", Priority::Low),
        ("priority-rfc2156-urgent.eml", Priority::High),
        ("priority-garbage.eml", Priority::Normal),
        ("priority-x-wins.eml", Priority::Low),
        ("plain-ascii.eml", Priority::Normal),
    ];
    let imap = FakeImap::builder()
        .user(USER, PASSWORD)
        .folder("INBOX", cases.iter().map(|(f, _)| fixture(f)).collect())
        .start()
        .await
        .expect("imap");
    let store = Store::open_in_memory().expect("store");
    let account = store
        .insert_account(&NewAccount {
            display_name: "Alice".into(),
            email: USER.into(),
            imap_host: "localhost".into(),
            imap_port: 993,
            imap_security: Security::Tls,
            smtp_host: "localhost".into(),
            smtp_port: 465,
            smtp_security: Security::Tls,
            username: USER.into(),
        })
        .expect("account");
    let mut config = ImapConfig::new("localhost", imap.addr().port(), ImapSecurity::ImplicitTls)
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
    FolderSyncer::new(&store, &mut session, &Quiet, account, SyncConfig::default())
        .sync_folder(inbox)
        .await
        .expect("sync");
    session.logout().await;

    let rows = store.list_messages(inbox, 20, 0).expect("list");
    assert_eq!(rows.len(), cases.len());
    for m in &rows {
        assert_eq!(m.body_state, BodyState::None, "no body needed");
        let want = cases
            .iter()
            .zip(1u32..)
            .find(|(_, uid)| *uid == m.details.uid)
            .map(|((_, p), _)| *p)
            .expect("a case per uid");
        assert_eq!(
            m.priority, want,
            "uid {}: {}",
            m.details.uid, m.details.subject
        );
    }
}
