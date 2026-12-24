//! Server search (M4-03) against the testkit's fake IMAP server.

// Lets clippy's test allowances (clippy.toml) cover the helpers too.
#![cfg(test)]

use mailcrane_core::events::{CoreEvent, EventListener};
use mailcrane_core::search::{local_search, parse_query};
use mailcrane_core::sync::{drop_other_copies, FolderSyncer, ServerSearch, SyncConfig, SyncError};
use mailcrane_imap::{save_folders, ImapConfig, ImapSecurity, Secret, Session};
use mailcrane_store::{AccountId, BodyState, FolderId, MessageId, NewAccount, Security, Store};
use mailcrane_testkit::{FakeImap, Fault};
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
    assert!(found.asked);
    assert_eq!(found.stored, 0);
    assert_eq!(found.matches, [trip]);
    // Filters the server can't do still apply here: nothing before 2000,
    // and the server was asked.
    let found = server_search(&imap, &store, account, inbox, "zebrafish before:2000-01-01").await;
    assert!(found.asked);
    assert_eq!(found.matches, []);
    // A query of such filters only asks the server nothing.
    let found = server_search(&imap, &store, account, inbox, "has:attachment").await;
    assert_eq!(found, ServerSearch::default());
    // `in:` and `account:` aren't sent to the server: a folder or account
    // they leave out isn't asked (so no app may say the server found
    // nothing); one they name keeps its matches.
    let found = server_search(&imap, &store, account, inbox, "zebrafish in:archive").await;
    assert_eq!(found, ServerSearch::default());
    let found = server_search(&imap, &store, account, inbox, "zebrafish account:nobody").await;
    assert_eq!(found, ServerSearch::default());
    let found = server_search(&imap, &store, account, inbox, "zebrafish in:inb").await;
    assert_eq!(found.matches, [trip]);
}

/// #1404: `in:spam` asks the server of a folder with the Spam role whatever
/// it is called, as local search finds it; another role's keyword doesn't.
#[tokio::test]
async fn server_search_asks_a_folder_named_by_its_role() {
    let imap = FakeImap::builder()
        .user(USER, PASSWORD)
        .folder("INBOX", vec![raw("Lunch", "Noon?")])
        .folder("Bulk", vec![raw("Offer", "A zebrafish for sale")])
        .special_use("Bulk", "\\Junk")
        .start()
        .await
        .expect("imap");
    let store = Store::open_in_memory().expect("store");
    let (account, _) = setup(&imap, &store).await;
    let bulk = store
        .list_folders(account)
        .expect("folders")
        .into_iter()
        .find(|f| f.details.remote_name == "Bulk")
        .map(|f| f.id)
        .expect("bulk");
    let mut session = connect(&imap).await;
    FolderSyncer::new(&store, &mut session, &Quiet, account, SyncConfig::default())
        .sync_folder(bulk)
        .await
        .expect("sync");
    session.logout().await;
    let offer = id_of(&store, bulk, 1);

    let found = server_search(&imap, &store, account, bulk, "zebrafish in:spam").await;
    assert!(found.asked);
    assert_eq!(found.matches, [offer]);
    let found = server_search(&imap, &store, account, bulk, "zebrafish in:junk").await;
    assert_eq!(found.matches, [offer]);
    let found = server_search(&imap, &store, account, bulk, "zebrafish in:trash").await;
    assert_eq!(found, ServerSearch::default());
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

/// #1339 review: a message stored in two folders is listed once. The local
/// search keeps the Archive copy (the one with the word downloaded); the
/// server matches the Inbox copy, which `drop_other_copies` leaves out.
#[tokio::test]
async fn a_server_match_whose_other_copy_is_shown_is_listed_once() {
    let copy = b"From: Bob <bob@example.net>\r\nTo: alice@example.org\r\n\
        Message-ID: <same-1339@example.net>\r\nDate: Mon, 1 Jun 2026 10:00:00 +0000\r\n\
        Subject: Trip\r\n\r\nWe saw a zebrafish\r\n"
        .to_vec();
    let imap = FakeImap::builder()
        .user(USER, PASSWORD)
        .folder("INBOX", vec![copy.clone(), raw("Lunch", "zebrafish too")])
        .folder("Archive", vec![copy])
        .start()
        .await
        .expect("imap");
    let store = Store::open_in_memory().expect("store");
    let (account, inbox) = setup(&imap, &store).await;
    let archive = store
        .list_folders(account)
        .expect("folders")
        .into_iter()
        .find(|f| f.details.remote_name == "Archive")
        .map(|f| f.id)
        .expect("archive");
    let found = server_search(&imap, &store, account, archive, "zebrafish").await;
    assert_eq!(found.matches.len(), 1);
    let shown = store
        .headers_by_ids(account, &found.matches)
        .expect("archive copy");
    let found = server_search(&imap, &store, account, inbox, "zebrafish").await;
    assert_eq!(found.matches.len(), 2, "both Inbox messages match");
    let matches = store
        .headers_by_ids(account, &found.matches)
        .expect("inbox matches");
    let left: Vec<MessageId> = drop_other_copies(matches.clone(), &shown)
        .into_iter()
        .map(|h| h.id)
        .collect();
    assert_eq!(
        left,
        [id_of(&store, inbox, 2)],
        "only Lunch: Trip is shown already"
    );
    // With nothing shown, both stay; the shown copy itself stays too.
    assert_eq!(drop_other_copies(matches.clone(), &[]).len(), 2);
    assert_eq!(drop_other_copies(shown.clone(), &shown), shown);
}

/// #1506: a server that gives no `EXISTS` count at SELECT doesn't make the
/// search find nothing: the scan goes by UID, below `UIDNEXT`, with the keys.
#[tokio::test]
async fn server_search_finds_a_message_when_select_gives_no_message_count() {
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
    imap.mailbox()
        .deliver("INBOX", raw("Holiday photos", "From the zebrafish trip"))
        .await;
    imap.mailbox()
        .deliver("INBOX", raw("Other", "Nothing here"))
        .await;
    let liar = FakeImap::builder()
        .user(USER, PASSWORD)
        .mailbox(imap.mailbox())
        .fault(Fault::SelectExistsOnce(None))
        .start()
        .await
        .expect("imap");
    let mut session = connect(&liar).await;
    let mut syncer =
        FolderSyncer::new(&store, &mut session, &Quiet, account, SyncConfig::default());
    let found = syncer
        .search_server(inbox, &parse_query("zebrafish"))
        .await
        .expect("server search");
    assert_eq!(found.stored, 1);
    let hits = local_search(&store, account, None, &parse_query("holiday"), 50).expect("local");
    assert_eq!(hits.len(), 1);
}

/// #1506: a folder that never held mail (`UIDNEXT 1`) is searched with no
/// `UID SEARCH` at all.
#[tokio::test]
async fn server_search_of_a_never_used_folder_sends_no_search() {
    let imap = FakeImap::builder()
        .user(USER, PASSWORD)
        .folder("INBOX", Vec::new())
        .start()
        .await
        .expect("imap");
    let store = Store::open_in_memory().expect("store");
    let (account, inbox) = setup(&imap, &store).await;
    let before = imap.received_commands().await.len();
    let mut session = connect(&imap).await;
    let mut syncer =
        FolderSyncer::new(&store, &mut session, &Quiet, account, SyncConfig::default());
    let found = syncer
        .search_server(inbox, &parse_query("zebrafish"))
        .await
        .expect("server search");
    assert_eq!(found.stored, 0);
    // The folder was asked about (it is empty on the server), so "no matches
    // in this folder on the server" is true (#1339).
    assert!(found.asked);
    assert!(found.matches.is_empty());
    assert!(!found.incomplete);
    let after = imap.received_commands().await;
    assert!(
        !after.iter().skip(before).any(|c| c == "UID SEARCH"),
        "{after:?}"
    );
}

/// #1923: a server search whose answer can't be read and found nothing is
/// an error, never "asked, no matches" (only that lets the app say the
/// server has none). Before the fix it said the server had no matches.
#[tokio::test]
async fn a_server_search_with_no_answer_is_an_error_not_no_matches() {
    let imap = FakeImap::builder()
        .user(USER, PASSWORD)
        .folder("INBOX", vec![raw("Lunch", "Noon?")])
        .fault(Fault::EsearchUnreadableOnce("ZEBRAFISH".into()))
        .start()
        .await
        .expect("imap");
    let store = Store::open_in_memory().expect("store");
    let (account, inbox) = setup(&imap, &store).await;
    imap.mailbox()
        .deliver("INBOX", raw("Holiday photos", "From the zebrafish trip"))
        .await;
    let mut session = connect(&imap).await;
    let failed = FolderSyncer::new(&store, &mut session, &Quiet, account, SyncConfig::default())
        .search_server(inbox, &parse_query("zebrafish"))
        .await;
    session.logout().await;
    assert!(
        matches!(failed, Err(SyncError::SearchUnanswered)),
        "{failed:?}"
    );

    let found = server_search(&imap, &store, account, inbox, "zebrafish").await;
    assert!(found.asked);
    assert_eq!((found.stored, found.matches.len()), (1, 1));
    // The whole folder was searched (#2699).
    assert!(!found.incomplete);
}

/// #2699: a server that says `* 4294967295 EXISTS` and answers every window
/// of a search empty costs the window cap's `UID SEARCH` commands, not about
/// a million; the search is asked, no error, and says it covers only the
/// newer messages. Before the fix it sent a command per 4,096 messages down
/// to 1.
#[tokio::test]
async fn a_hostile_message_count_costs_the_window_cap_and_says_incomplete() {
    let imap = FakeImap::builder()
        .user(USER, PASSWORD)
        .folder("INBOX", vec![raw("Lunch", "Noon?")])
        .start()
        .await
        .expect("imap");
    let store = Store::open_in_memory().expect("store");
    let (account, inbox) = setup(&imap, &store).await;
    let liar = FakeImap::builder()
        .user(USER, PASSWORD)
        .mailbox(imap.mailbox())
        .fault(Fault::SelectExistsOnce(Some("4294967295".into())))
        .start()
        .await
        .expect("imap");
    let mut session = connect(&liar).await;
    let found = FolderSyncer::new(&store, &mut session, &Quiet, account, SyncConfig::default())
        .search_server(inbox, &parse_query("zebrafish"))
        .await
        .expect("an answer, not an error");
    session.logout().await;
    assert!(found.asked && found.incomplete, "{found:?}");
    assert!(found.matches.is_empty());
    // The documented budget: 1,024 windows (MAX_UID_WINDOWS 256 times 4
    // rounds), plus one per 4,096 UIDs the stored mail spans (here one).
    let searches = liar
        .received_commands()
        .await
        .iter()
        .filter(|c| *c == "UID SEARCH")
        .count();
    assert_eq!(searches, 1024 + 1);
}
