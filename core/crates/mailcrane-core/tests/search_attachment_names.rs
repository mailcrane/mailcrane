//! #1441: search finds a message by an attachment's file name as soon as
//! its header is synced, before the body is downloaded, over IMAP and JMAP.

#![allow(clippy::expect_used)] // test helpers may panic

use mailcrane_core::events::{CoreEvent, EventListener, NoListener};
use mailcrane_core::search::{local_search, parse_query};
use mailcrane_core::sync::{FolderSyncer, JmapSyncer, SyncConfig};
use mailcrane_imap::{save_folders, ImapConfig, ImapSecurity, Secret, Session};
use mailcrane_jmap::{Auth, ClientConfig};
use mailcrane_store::{AccountId, BodyState, FolderId, MessageId, NewAccount, Security, Store};
use mailcrane_testkit::{FakeEmail, FakeImap, FakeJmap};
use std::time::Duration;

const USER: &str = "alice@example.org";
const PASSWORD: &str = "s3cret-value";

struct Quiet;

impl EventListener for Quiet {
    fn on_event(&self, _event: CoreEvent) {}
}

/// A message with one attached file called `name`.
fn with_file(subject: &str, name: &str) -> String {
    format!(
        "From: Bob <bob@example.net>\r\nTo: {USER}\r\nSubject: {subject}\r\n\
         MIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=\"b\"\r\n\r\n\
         --b\r\nContent-Type: text/plain\r\n\r\nSee attached.\r\n\
         --b\r\nContent-Type: application/pdf\r\n\
         Content-Disposition: attachment; filename=\"{name}\"\r\n\
         Content-Transfer-Encoding: base64\r\n\r\nJVBERi0=\r\n--b--\r\n"
    )
}

fn plain(subject: &str) -> Vec<u8> {
    format!("From: Bob <bob@example.net>\r\nTo: {USER}\r\nSubject: {subject}\r\n\r\nHi\r\n")
        .into_bytes()
}

fn new_account() -> NewAccount {
    NewAccount {
        display_name: "Alice".into(),
        email: USER.into(),
        imap_host: "localhost".into(),
        imap_port: 993,
        imap_security: Security::Tls,
        smtp_host: "localhost".into(),
        smtp_port: 465,
        smtp_security: Security::Tls,
        username: USER.into(),
    }
}

async fn connect(imap: &FakeImap) -> Session {
    let mut config = ImapConfig::new("localhost", imap.addr().port(), ImapSecurity::ImplicitTls)
        .with_extra_root_cert(imap.root_cert_der().to_vec());
    config.command_timeout = Duration::from_secs(30);
    Session::connect(&config, USER, &Secret::new(PASSWORD))
        .await
        .expect("connects")
}

/// Saves the folders and syncs the inbox's headers.
async fn sync_inbox(imap: &FakeImap, store: &Store) -> (AccountId, FolderId) {
    let account = store.insert_account(&new_account()).expect("account");
    let mut session = connect(imap).await;
    let listed = session.list_folders().await.expect("list");
    let ids = save_folders(store, account, &listed).expect("save");
    let inbox = listed
        .iter()
        .zip(ids)
        .find(|(f, _)| f.raw_name == "INBOX")
        .map(|(_, id)| id)
        .expect("inbox");
    let mut syncer = FolderSyncer::new(store, &mut session, &Quiet, account, SyncConfig::default());
    syncer.sync_folder(inbox).await.expect("sync");
    session.logout().await;
    (account, inbox)
}

fn found(store: &Store, account: AccountId, q: &str) -> Vec<MessageId> {
    local_search(store, account, None, &parse_query(q), 50)
        .expect("search")
        .into_iter()
        .map(|h| h.id)
        .collect()
}

fn headers_only(store: &Store, id: MessageId) -> bool {
    let row = store.get_message_header(id).expect("get").expect("row");
    row.body_state == BodyState::None && store.get_body(id).expect("body").is_none()
}

#[tokio::test]
async fn an_imap_header_sync_makes_the_file_name_searchable() {
    let imap = FakeImap::builder()
        .user(USER, PASSWORD)
        .folder(
            "INBOX",
            vec![
                plain("Lunch"),
                with_file("Numbers", "zebrafile-q3.pdf").into_bytes(),
            ],
        )
        .start()
        .await
        .expect("imap");
    let store = Store::open_in_memory().expect("store");
    let (account, _) = sync_inbox(&imap, &store).await;
    let hits = found(&store, account, "zebrafile");
    assert_eq!(hits.len(), 1, "found by its file name");
    assert!(headers_only(&store, hits[0]), "before any body download");
    assert_eq!(found(&store, account, "q3"), hits);
}

/// A message the server search stores is found by its file name too.
#[tokio::test]
async fn a_server_search_match_is_found_by_its_file_name() {
    let imap = FakeImap::builder()
        .user(USER, PASSWORD)
        .folder("INBOX", vec![plain("Lunch")])
        .start()
        .await
        .expect("imap");
    let store = Store::open_in_memory().expect("store");
    let (account, inbox) = sync_inbox(&imap, &store).await;
    imap.mailbox()
        .deliver("INBOX", with_file("Report", "kestrel.pdf").into_bytes())
        .await;
    let mut session = connect(&imap).await;
    let stored = {
        let mut syncer =
            FolderSyncer::new(&store, &mut session, &Quiet, account, SyncConfig::default());
        syncer
            .search_server(inbox, &parse_query("report"))
            .await
            .expect("server search")
            .stored
    };
    session.logout().await;
    assert_eq!(stored, 1);
    let hits = found(&store, account, "kestrel");
    assert_eq!(hits.len(), 1);
    assert!(headers_only(&store, hits[0]));
}

#[tokio::test]
async fn a_jmap_sync_asks_for_and_indexes_the_file_names() {
    let server = FakeJmap::builder()
        .email(FakeEmail {
            id: "m1".into(),
            mailbox_id: "mb-inbox".into(),
            received_at: "2026-11-20T08:00:00Z".into(),
            subject: "Numbers".into(),
            from: "bob@example.net".into(),
            seen: false,
            raw: with_file("Numbers", "avocet-plan.pdf"),
        })
        .start()
        .await
        .expect("server");
    let store = Store::open_in_memory().expect("store");
    let account = store
        .insert_jmap_account(&new_account(), &server.base_url())
        .expect("account");
    let mut syncer = JmapSyncer::connect(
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
    let inbox = syncer
        .refresh_mailboxes()
        .await
        .expect("mailboxes")
        .expect("an inbox");
    assert_eq!(syncer.sync_folder(inbox).await.expect("sync"), 1);
    let hits = found(&store, account, "avocet");
    assert_eq!(hits.len(), 1, "found by its file name");
    assert!(headers_only(&store, hits[0]));
    assert!(
        server
            .api_bodies()
            .iter()
            .any(|b| b.contains("\"attachments\"")
                && b.contains("\"bodyProperties\":[\"name\",\"disposition\",\"type\",\"cid\"]")),
        "Email/get asks for the attachments' names"
    );
}

/// #1438: once a body is downloaded, its parsed names are searchable,
/// decoded (an RFC 2231 name in pieces), and inline images aren't files.
#[tokio::test]
async fn a_downloaded_bodys_decoded_file_names_are_found() {
    let fixture = |name: &str| {
        let raw = std::fs::read_to_string(format!(
            "{}/../../../tests/fixtures/mime/{name}",
            env!("CARGO_MANIFEST_DIR")
        ))
        .expect("fixture");
        raw.replace("\r\n", "\n").replace('\n', "\r\n").into_bytes()
    };
    let imap = FakeImap::builder()
        .user(USER, PASSWORD)
        .folder(
            "INBOX",
            vec![
                fixture("rfc2231-filename.eml"),
                fixture("attachments-and-cid-images.eml"),
            ],
        )
        .start()
        .await
        .expect("imap");
    let store = Store::open_in_memory().expect("store");
    let (account, _) = sync_inbox(&imap, &store).await;
    let ids: Vec<MessageId> = ["files", "logos"]
        .iter()
        .flat_map(|q| found(&store, account, q))
        .collect();
    assert_eq!(ids.len(), 2);
    let mut session = connect(&imap).await;
    {
        let mut syncer =
            FolderSyncer::new(&store, &mut session, &Quiet, account, SyncConfig::default());
        for id in &ids {
            syncer.fetch_body(*id).await.expect("body");
        }
    }
    session.logout().await;
    assert!(ids.iter().all(|id| !headers_only(&store, *id)));
    let subject = |q: &str| -> Vec<String> {
        local_search(&store, account, None, &parse_query(q), 50)
            .expect("search")
            .into_iter()
            .map(|h| h.details.subject)
            .collect()
    };
    assert_eq!(subject("naïve"), ["Files"], "RFC 2231 pieces, decoded");
    assert_eq!(subject("resume"), ["Files"]);
    assert_eq!(subject("pdf"), ["Report with logos"], "the attached report");
    assert!(subject("again").is_empty(), "an inline image isn't a file");
}
