//! Messages in legacy 8-bit charsets, synced and opened through the real client against the
//! testkit's fake IMAP server (#902). The fake used to turn every byte that isn't UTF-8 into
//! U+FFFD (three bytes), so a literal ran past its `{n}` and the client, rightly, refused the
//! FETCH as a protocol error: the three messages QA couldn't open.

// Lets clippy's test allowances (clippy.toml) cover the helpers too.
#![cfg(test)]

use mailcrane_core::events::{CoreEvent, EventListener};
use mailcrane_core::sync::{FolderSyncer, SyncConfig};
use mailcrane_imap::{save_folders, ImapConfig, ImapSecurity, Secret, Session};
use mailcrane_store::{NewAccount, Security, Store};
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

async fn connect(imap: &FakeImap) -> Session {
    let mut config = ImapConfig::new("localhost", imap.addr().port(), ImapSecurity::ImplicitTls)
        .with_extra_root_cert(imap.root_cert_der().to_vec());
    config.command_timeout = Duration::from_millis(500);
    Session::connect(&config, USER, &Secret::new(PASSWORD))
        .await
        .expect("connects")
}

#[tokio::test]
async fn latin1_cp1252_and_shift_jis_messages_sync_and_open() {
    // The decoded text each must show: what mailcrane-mime's fixture tests assert.
    let cases = [
        ("iso-8859-1.eml", "café naïve"),
        ("windows-1252.eml", "price € 5 “quoted”"),
        ("shift-jis.eml", "こんにちは"),
    ];
    let raws: Vec<Vec<u8>> = cases.iter().map(|(f, _)| fixture(f)).collect();
    for raw in &raws {
        assert!(
            std::str::from_utf8(raw).is_err(),
            "each fixture really is 8-bit, not UTF-8"
        );
    }
    let imap = FakeImap::builder()
        .user(USER, PASSWORD)
        .folder("INBOX", raws.clone())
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
    let mut session = connect(&imap).await;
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

    let messages = store.list_messages(inbox, 10, 0).expect("list");
    assert_eq!(messages.len(), 3);
    let mut seen = Vec::new();
    for message in &messages {
        syncer
            .fetch_body(message.id)
            .await
            .expect("the body fetches: no protocol error");
        let body = store.get_body(message.id).expect("read").expect("stored");
        // The bytes stored are the file's bytes, unchanged.
        assert!(
            raws.contains(&body),
            "the stored body is a fixture byte for byte"
        );
        let parsed = mailcrane_mime::parse_message(&body).expect("parses");
        seen.push(
            parsed
                .text_plain
                .as_deref()
                .unwrap_or_default()
                .trim()
                .to_owned(),
        );
    }
    seen.sort();
    let mut want: Vec<String> = cases.iter().map(|(_, t)| (*t).to_owned()).collect();
    want.sort();
    assert_eq!(seen, want);
    session.logout().await;
}
