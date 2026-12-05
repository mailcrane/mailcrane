//! Server search (M4-03) against the testkit's fake IMAP server.

// Lets clippy's test allowances (clippy.toml) cover the helpers too.
#![cfg(test)]

use mailcrane_core::events::{CoreEvent, EventListener};
use mailcrane_core::search::{local_search, parse_query};
use mailcrane_core::sync::{FolderSyncer, ServerSearch, SyncConfig};
use mailcrane_imap::{save_folders, ImapConfig, ImapSecurity, Secret, Session};
use mailcrane_store::{AccountId, BodyState, FolderId, MessageId, NewAccount, Security, Store};
use mailcrane_testkit::FakeImap;
use std::time::Duration;

const USER: &str = "alice@example.org";
const PASSWORD: &str = "s3cret-value";

struct Quiet;

impl EventListener for Quiet {
    fn on_event(&self, _event: CoreEvent) {}
}

fn raw(subject: &str, body: &str) -> Vec<u8> {
    format!("From: Bob <bob@example.net>\r\nTo: alice@example.org\r\nSubject: {subject}\r\n\r\n{body}\r\n")
        .into_bytes()
}

async fn connect(imap: &FakeImap) -> Session {
    let mut config = ImapConfig::new("localhost", imap.addr().port(), ImapSecurity::ImplicitTls)
        .with_extra_root_cert(imap.root_cert_der().to_vec());
    config.command_timeout = Duration::from_millis(500);
    Session::connect(&config, USER, &Secret::new(PASSWORD))
        .await
        .expect("connects")
}

async fn setup(imap: &FakeImap, store: &Store) -> (AccountId, FolderId) {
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

#[tokio::test]
async fn server_search_finds_and_stores_a_message_not_stored_locally() {
    let imap = FakeImap::builder()
        .user(USER, PASSWORD)
        .folder(
            "INBOX",
            vec![raw("Lunch", "Noon?"), raw("Report", "Numbers")],
        )
        .start()
        .await
        .expect("imap");
    let store = Store::open_in_memory().expect("store");
    let (account, inbox) = setup(&imap, &store).await;
    // Arrives after the last sync: only the server has it.
    imap.mailbox()
        .deliver("INBOX", raw("Holiday photos", "From the zebrafish trip"))
        .await;
    let query = parse_query("zebrafish");
    let before = local_search(&store, account, None, &query, 50).expect("local");
    assert!(before.is_empty(), "not stored yet");

    let mut session = connect(&imap).await;
    let stored = {
        let mut syncer =
            FolderSyncer::new(&store, &mut session, &Quiet, account, SyncConfig::default());
        syncer
            .search_server(inbox, &query)
            .await
            .expect("server search")
            .stored
    };
    assert_eq!(stored, 1);
    // Its header is stored now; searching again stores nothing new.
    let again = {
        let mut syncer =
            FolderSyncer::new(&store, &mut session, &Quiet, account, SyncConfig::default());
        syncer
            .search_server(inbox, &query)
            .await
            .expect("server search")
            .stored
    };
    session.logout().await;
    assert_eq!(again, 0, "no duplicates");
    let subject_hits =
        local_search(&store, account, None, &parse_query("holiday"), 50).expect("local");
    assert_eq!(subject_hits.len(), 1);
    assert_eq!(subject_hits[0].details.subject, "Holiday photos");
    assert_eq!(store.list_uids(inbox).expect("uids").len(), 3);
}

#[tokio::test]
async fn offline_local_search_still_works() {
    let imap = FakeImap::builder()
        .user(USER, PASSWORD)
        .folder("INBOX", vec![raw("Lunch", "Noon?")])
        .start()
        .await
        .expect("imap");
    let store = Store::open_in_memory().expect("store");
    let (account, _) = setup(&imap, &store).await;
    imap.shutdown().await;
    let hits = local_search(&store, account, None, &parse_query("lunch"), 50).expect("local");
    assert_eq!(hits.len(), 1);
}

/// #262: `label:work` asks the server for the keyword too, so a coloured
/// message that isn't stored yet is found.
#[tokio::test]
async fn server_search_finds_a_colour_flag_not_stored_locally() {
    let imap = FakeImap::builder()
        .user(USER, PASSWORD)
        .folder("INBOX", vec![raw("Lunch", "Noon?")])
        .start()
        .await
        .expect("imap");
    let store = Store::open_in_memory().expect("store");
    let (account, inbox) = setup(&imap, &store).await;
    imap.mailbox()
        .deliver("INBOX", raw("Budget", "Set to Work in another client"))
        .await;
    imap.mailbox()
        .store_flag("INBOX", |uid| uid == 2, "$label2", true)
        .await;
    let query = parse_query("label:work");
    assert!(local_search(&store, account, None, &query, 50)
        .expect("local")
        .is_empty());
    let mut session = connect(&imap).await;
    let stored = {
        let mut syncer =
            FolderSyncer::new(&store, &mut session, &Quiet, account, SyncConfig::default());
        syncer
            .search_server(inbox, &query)
            .await
            .expect("server search")
            .stored
    };
    session.logout().await;
    assert_eq!(stored, 1);
    let hits = local_search(&store, account, None, &query, 50).expect("local");
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].details.subject, "Budget");
}

/// #1059 item 1: a stored message whose colour or star was changed in another client since the
/// last flag sync is found by `label:` and `is:flagged`: the server search reads the flags of the
/// stored messages it matched before the local search runs. A colour cleared here and still
/// queued keeps the local state (held back, #632).
#[tokio::test]
async fn server_search_refreshes_the_flags_of_stored_matches() {
    use mailcrane_core::actions::{apply_action, Action};
    use mailcrane_core::flags::ColourLabel;
    let imap = FakeImap::builder()
        .user(USER, PASSWORD)
        .folder("INBOX", vec![raw("Lunch", "Noon?"), raw("Budget", "Q3")])
        .start()
        .await
        .expect("imap");
    let store = Store::open_in_memory().expect("store");
    let (account, inbox) = setup(&imap, &store).await;
    let search = |q: &str| {
        let query = parse_query(q);
        let imap = &imap;
        let store = &store;
        async move {
            let mut session = connect(imap).await;
            {
                let mut syncer =
                    FolderSyncer::new(store, &mut session, &Quiet, account, SyncConfig::default());
                syncer
                    .search_server(inbox, &query)
                    .await
                    .expect("server search");
            }
            session.logout().await;
            local_search(store, account, None, &query, 50)
                .expect("local")
                .into_iter()
                .map(|m| m.details.subject)
                .collect::<Vec<_>>()
        }
    };
    // Set in another client, no flag sync since.
    imap.mailbox()
        .store_flag("INBOX", |uid| uid == 1, "$label3", true)
        .await;
    imap.mailbox()
        .store_flag("INBOX", |uid| uid == 2, "\\Flagged", true)
        .await;
    assert_eq!(search("label:personal").await, ["Lunch"]);
    assert_eq!(search("is:flagged").await, ["Budget"]);

    // Cleared here, the clear still queued: the server's colour doesn't come back.
    let lunch = store
        .list_messages(inbox, 10, 0)
        .expect("list")
        .into_iter()
        .find(|m| m.details.uid == 1)
        .expect("lunch");
    apply_action(
        &store,
        &[lunch.id],
        Action::ColourFlag {
            label: ColourLabel::Personal,
            on: false,
        },
        1_800_000_000,
        &Quiet,
    )
    .expect("applies");
    assert!(
        search("label:personal").await.is_empty(),
        "held back for the queued clear"
    );
}

/// Runs one server search on a fresh connection.
async fn server_search(
    imap: &FakeImap,
    store: &Store,
    account: AccountId,
    folder: FolderId,
    q: &str,
) -> ServerSearch {
    let mut session = connect(imap).await;
    let found = {
        let mut syncer =
            FolderSyncer::new(store, &mut session, &Quiet, account, SyncConfig::default());
        syncer
            .search_server(folder, &parse_query(q))
            .await
            .expect("server search")
    };
    session.logout().await;
    found
}

/// The row id stored for `uid` in `folder`, looked up apart from the search.
fn id_of(store: &Store, folder: FolderId, uid: u32) -> MessageId {
    store
        .list_messages(folder, 1_000, 0)
        .expect("list")
        .into_iter()
        .find(|m| m.details.uid == uid)
        .map(|m| m.id)
        .expect("stored")
}

/// #1339: a stored message whose body was never downloaded, found by a
/// word only in that body, comes back in `matches`; nothing new is stored.
#[tokio::test]
async fn server_search_returns_stored_matches_found_by_body_text() {
    let imap = FakeImap::builder()
        .user(USER, PASSWORD)
        .folder(
            "INBOX",
            vec![
                raw("Lunch", "Noon?"),
                raw("Trip notes", "We saw a zebrafish"),
                raw("Report", "Numbers"),
            ],
        )
        .start()
        .await
        .expect("imap");
    let store = Store::open_in_memory().expect("store");
    let (account, inbox) = setup(&imap, &store).await;
    let trip = id_of(&store, inbox, 2);
    let header = store.get_message_header(trip).expect("get").expect("row");
    assert_eq!(header.body_state, BodyState::None, "headers only");
    assert!(store.get_body(trip).expect("body").is_none());
    let query = parse_query("zebrafish");
    assert!(local_search(&store, account, None, &query, 50)
        .expect("local")
        .is_empty());

    let found = server_search(&imap, &store, account, inbox, "zebrafish").await;
    assert_eq!(found.stored, 0);
    assert_eq!(found.matches, [trip]);
    // Filters the server can't do still apply here: nothing before 2000.
    let found = server_search(&imap, &store, account, inbox, "zebrafish before:2000-01-01").await;
    assert_eq!(found.matches, []);
    // A query of such filters only asks the server nothing.
    let found = server_search(&imap, &store, account, inbox, "has:attachment").await;
    assert_eq!(found, ServerSearch::default());
    // `in:` and `account:` aren't sent to the server: a folder or account
    // they leave out has no matches; one they name keeps its matches.
    let found = server_search(&imap, &store, account, inbox, "zebrafish in:archive").await;
    assert_eq!(found, ServerSearch::default());
    let found = server_search(&imap, &store, account, inbox, "zebrafish account:nobody").await;
    assert_eq!(found, ServerSearch::default());
    let found = server_search(&imap, &store, account, inbox, "zebrafish in:inb").await;
    assert_eq!(found.matches, [trip]);
}

/// #1339: a message delivered after the last sync, matched by a word in its
/// body, is stored and returned.
#[tokio::test]
async fn a_new_match_found_by_body_text_is_returned() {
    let imap = FakeImap::builder()
        .user(USER, PASSWORD)
        .folder("INBOX", vec![raw("Lunch", "Noon?")])
        .start()
        .await
        .expect("imap");
    let store = Store::open_in_memory().expect("store");
    let (account, inbox) = setup(&imap, &store).await;
    imap.mailbox()
        .deliver("INBOX", raw("Photos", "From the zebrafish trip"))
        .await;
    let found = server_search(&imap, &store, account, inbox, "zebrafish").await;
    assert_eq!(found.stored, 1);
    assert_eq!(found.matches, [id_of(&store, inbox, 2)]);
}

/// #1339: at most 200 matches, newest first, and only from the folder
/// searched, though another folder holds a match too.
#[tokio::test]
async fn server_matches_are_capped_newest_first_and_stay_in_the_folder() {
    let inbox_mail: Vec<Vec<u8>> = (1..=205)
        .map(|n| raw(&format!("Note {n}"), "zebrafish"))
        .collect();
    let imap = FakeImap::builder()
        .user(USER, PASSWORD)
        .folder("INBOX", inbox_mail)
        .folder("Archive", vec![raw("Old", "zebrafish")])
        .start()
        .await
        .expect("imap");
    let store = Store::open_in_memory().expect("store");
    let (account, inbox) = setup(&imap, &store).await;
    let found = server_search(&imap, &store, account, inbox, "zebrafish").await;
    assert_eq!(found.matches.len(), 200);
    // The newest 200 by UID (uids 1-5 were stored just now, with higher row
    // ids), in the local search's order: date, then row id, newest first.
    let mut want: Vec<(i64, MessageId)> = (6..=205)
        .map(|uid| {
            let id = id_of(&store, inbox, uid);
            let date = store.get_message_header(id).expect("get").expect("row");
            (date.details.date, id)
        })
        .collect();
    want.sort_by_key(|&(date, id)| std::cmp::Reverse((date, id.0)));
    let want: Vec<MessageId> = want.into_iter().map(|(_, id)| id).collect();
    assert_eq!(found.matches, want, "the newest 200, newest first");
    let headers = store
        .headers_by_ids(account, &found.matches)
        .expect("headers");
    assert!(headers.iter().all(|h| h.details.folder_id == inbox));
}
