//! Server search (M4-03) against the testkit's fake IMAP server.

// Lets clippy's test allowances (clippy.toml) cover the helpers too.
#![cfg(test)]

use mailcrane_core::events::{CoreEvent, EventListener};
use mailcrane_core::search::{local_search, parse_query};
use mailcrane_core::sync::{drop_other_copies, FolderSyncer, ServerSearch, SyncConfig, SyncError};
use mailcrane_imap::{save_folders, ImapConfig, ImapSecurity, Secret, Session};
use mailcrane_store::{
    AccountId, BodyState, FolderId, MessageId, NewAccount, OpKind, OpMessage, Security, Store,
};
use mailcrane_testkit::{FakeImap, Fault, Quirk};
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
    setup_with(imap, store, SyncConfig::default()).await
}

async fn setup_with(imap: &FakeImap, store: &Store, config: SyncConfig) -> (AccountId, FolderId) {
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
    let mut syncer = FolderSyncer::new(store, &mut session, &Quiet, account, config);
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

/// A fake server with `count` messages (`Msg 1`, `Msg 2`, ...), with or without CONDSTORE.
async fn server_with(count: usize, condstore: bool) -> FakeImap {
    server_dated(count, condstore, |i| i).await
}

/// [`server_with`], where message `i` is dated `date_secs(i)` seconds after midnight.
async fn server_dated(
    count: usize,
    condstore: bool,
    date_secs: impl Fn(usize) -> usize,
) -> FakeImap {
    server_dated_with(count, condstore, date_secs, None).await
}

/// [`server_dated`], with a `fault` the server injects, if any.
async fn server_dated_with(
    count: usize,
    condstore: bool,
    date_secs: impl Fn(usize) -> usize,
    fault: Option<Fault>,
) -> FakeImap {
    // Dates a second apart, so "newest" means the same by date and by UID.
    let messages = (1..=count)
        .map(|i| {
            let secs = date_secs(i);
            let date = format!(
                "Date: Mon, 01 Jan 2024 {:02}:{:02}:{:02} +0000\r\n",
                secs / 3600,
                (secs % 3600) / 60,
                secs % 60
            );
            let mut m = date.into_bytes();
            m.extend(raw(&format!("Msg {i}"), "x"));
            m
        })
        .collect();
    let mut builder = FakeImap::builder()
        .user(USER, PASSWORD)
        .folder("INBOX", messages);
    if !condstore {
        builder = builder.quirk(Quirk::NoCondstore);
    }
    if let Some(fault) = fault {
        builder = builder.fault(fault);
    }
    builder.start().await.expect("imap")
}

/// The subjects `q` finds in the folder, after a server search, newest first.
async fn found_after_search(
    imap: &FakeImap,
    store: &Store,
    account: AccountId,
    inbox: FolderId,
    q: &str,
) -> (Vec<String>, ServerSearch) {
    let outcome = server_search(imap, store, account, inbox, q).await;
    let subjects = local_search(store, account, None, &parse_query(q), 2_000)
        .expect("local")
        .into_iter()
        .map(|m| m.details.subject)
        .collect();
    (subjects, outcome)
}

/// #1124 item 1: a flag, a read state or a colour removed in another client since the last flag
/// sync is not listed by a search for it: the server no longer matches the message, so only a
/// refresh of the stored matches (without CONDSTORE) or of the folder's changes (with) sees it.
/// An addition made elsewhere still shows, and a clear still queued here is held, not undone.
async fn removals_made_elsewhere_are_not_listed(condstore: bool) {
    use mailcrane_core::actions::{apply_action, Action};
    let imap = server_with(3, condstore).await;
    // Msg 1 flagged, Msg 2 read, Msg 3 coloured: all before the first sync.
    imap.mailbox()
        .store_flag("INBOX", |uid| uid == 1, "\\Flagged", true)
        .await;
    imap.mailbox()
        .store_flag("INBOX", |uid| uid == 2, "\\Seen", true)
        .await;
    imap.mailbox()
        .store_flag("INBOX", |uid| uid == 3, "$label3", true)
        .await;
    let store = Store::open_in_memory().expect("store");
    let (account, inbox) = setup(&imap, &store).await;
    let (flagged, _) = found_after_search(&imap, &store, account, inbox, "is:flagged").await;
    assert_eq!(flagged, ["Msg 1"]);
    let (unread, _) = found_after_search(&imap, &store, account, inbox, "is:unread").await;
    assert_eq!(unread, ["Msg 3", "Msg 1"]);
    let (coloured, _) = found_after_search(&imap, &store, account, inbox, "label:personal").await;
    assert_eq!(coloured, ["Msg 3"]);

    // Another client removes all three, and flags Msg 2.
    imap.mailbox()
        .store_flag("INBOX", |uid| uid == 1, "\\Flagged", false)
        .await;
    imap.mailbox()
        .store_flag("INBOX", |uid| uid == 2, "\\Seen", false)
        .await;
    imap.mailbox()
        .store_flag("INBOX", |uid| uid == 3, "$label3", false)
        .await;
    imap.mailbox()
        .store_flag("INBOX", |uid| uid == 1, "\\Seen", true)
        .await;
    imap.mailbox()
        .store_flag("INBOX", |uid| uid == 2, "\\Flagged", true)
        .await;
    let (flagged, outcome) = found_after_search(&imap, &store, account, inbox, "is:flagged").await;
    assert_eq!(flagged, ["Msg 2"], "Msg 1 was unflagged, Msg 2 flagged");
    assert!(!outcome.refreshed_partly);
    let (unread, _) = found_after_search(&imap, &store, account, inbox, "is:unread").await;
    assert_eq!(
        unread,
        ["Msg 3", "Msg 2"],
        "Msg 1 was read, Msg 2 unread again"
    );
    let (coloured, _) = found_after_search(&imap, &store, account, inbox, "label:personal").await;
    assert!(
        coloured.is_empty(),
        "the colour was cleared elsewhere: {coloured:?}"
    );

    // Held: flagged here and still queued, unflagged on the server: the local flag stays.
    let msg1 = id_of(&store, inbox, 1);
    apply_action(&store, &[msg1], Action::Flag, 1_800_000_000, &Quiet).expect("flags");
    let (flagged, _) = found_after_search(&imap, &store, account, inbox, "is:flagged").await;
    assert!(
        flagged.contains(&"Msg 1".to_owned()),
        "a flag queued here is held back: {flagged:?}"
    );
}

#[tokio::test]
async fn removals_made_elsewhere_are_not_listed_with_condstore() {
    removals_made_elsewhere_are_not_listed(true).await;
}

#[tokio::test]
async fn removals_made_elsewhere_are_not_listed_without_condstore() {
    removals_made_elsewhere_are_not_listed(false).await;
}

/// 1,500 stored, flagged messages whose flag another client then removed, dated by
/// `date_secs`; the unflagged messages (UIDs) a flag search still lists afterwards, and whether
/// it said it stopped at the cap, on a server without CONDSTORE.
async fn still_listed_after_the_cap(date_secs: impl Fn(usize) -> usize) -> (Vec<u32>, bool) {
    still_listed_after_the_cap_on(false, None, date_secs).await
}

/// [`still_listed_after_the_cap`] on a server with or without CONDSTORE, with a `fault`.
async fn still_listed_after_the_cap_on(
    condstore: bool,
    fault: Option<Fault>,
    date_secs: impl Fn(usize) -> usize,
) -> (Vec<u32>, bool) {
    let imap = server_dated_with(1_500, condstore, date_secs, fault).await;
    imap.mailbox()
        .store_flag("INBOX", |_| true, "\\Flagged", true)
        .await;
    let store = Store::open_in_memory().expect("store");
    let config = SyncConfig {
        initial_count: 2_000,
        ..SyncConfig::default()
    };
    let (account, inbox) = setup_with(&imap, &store, config).await;
    if condstore {
        // The first sync stores no HIGHESTMODSEQ; a second one does, so the next search syncs by it.
        let mut session = connect(&imap).await;
        FolderSyncer::new(&store, &mut session, &Quiet, account, SyncConfig::default())
            .sync_folder(inbox)
            .await
            .expect("second sync");
        session.logout().await;
    }
    imap.mailbox()
        .store_flag("INBOX", |_| true, "\\Flagged", false)
        .await;
    let (flagged, outcome) = found_after_search(&imap, &store, account, inbox, "is:flagged").await;
    let mut numbers: Vec<u32> = flagged
        .iter()
        .filter_map(|s| s.strip_prefix("Msg ")?.parse().ok())
        .collect();
    numbers.sort_unstable();
    assert_eq!(numbers.len(), flagged.len());
    (numbers, outcome.refreshed_partly)
}

/// #1124 item 1: without CONDSTORE, 1,500 stored matches whose flag another client removed: the
/// newest 1,000 are read again, the search says it stopped there, the oldest 500 still show the
/// old flag until the next flag sync.
#[tokio::test]
async fn without_condstore_the_refresh_stops_at_the_newest_thousand() {
    // Pairs of messages share a date (Msg 2k and 2k+1). The first sync stores the newest UID
    // first, so of the pair at the cut (Msg 500 and 501) the lower UID has the newer row and is
    // kept; the higher one is left unread. Ties are cut by row id, the same every run.
    let (left, partly) = still_listed_after_the_cap(|i| i / 2).await;
    assert!(partly);
    let mut expected: Vec<u32> = (1..=499).collect();
    expected.push(501);
    assert_eq!(left, expected);
}

/// The cap keeps the newest by date, not by UID: the highest UID is the oldest message, so it is
/// among the 500 left unread.
#[tokio::test]
async fn the_refresh_cap_keeps_the_newest_by_date_not_by_uid() {
    let (left, partly) = still_listed_after_the_cap(|i| if i == 1_500 { 0 } else { i / 2 }).await;
    assert!(partly);
    let mut expected: Vec<u32> = (1..=499).collect();
    expected.push(1_500);
    assert_eq!(left, expected);
}

/// Messages of one date are cut by row id, the newer row kept: Msg 1500, 501 and 500 share a date
/// and the cap falls inside the three. The first sync stores the highest UID first, so 1500 has
/// the oldest row and is the one left unread.
#[tokio::test]
async fn messages_of_one_date_are_cut_newest_row_first() {
    let (left, partly) = still_listed_after_the_cap(|i| if i == 1_500 { 250 } else { i / 2 }).await;
    assert!(partly);
    let mut expected: Vec<u32> = (1..=499).collect();
    expected.push(1_500);
    assert_eq!(left, expected);
}

/// #1124: a refresh the server refuses is logged and the search still answers from what is stored
/// (with and without CONDSTORE); without the refusal the same search drops the removed flag.
async fn a_refused_refresh_does_not_fail_the_search(condstore: bool) {
    let messages = vec![raw("Lunch", "Noon?"), raw("Budget", "Q3")];
    let mut builder = FakeImap::builder()
        .user(USER, PASSWORD)
        .folder("INBOX", messages)
        .fault(Fault::RefuseCommand {
            folder: None,
            text: "(UID FLAGS)".into(),
        });
    if !condstore {
        builder = builder.quirk(Quirk::NoCondstore);
    }
    let imap = builder.start().await.expect("imap");
    let store = Store::open_in_memory().expect("store");
    let (account, inbox) = setup(&imap, &store).await;
    let mut session = connect(&imap).await;
    let query = parse_query("is:unread");
    let outcome = {
        let mut syncer =
            FolderSyncer::new(&store, &mut session, &Quiet, account, SyncConfig::default());
        syncer.search_server(inbox, &query).await
    };
    session.logout().await;
    let outcome = outcome.expect("the search carries on");
    assert!(outcome.asked);
    assert_eq!(outcome.matches.len(), 2, "both are still unread");
}

#[tokio::test]
async fn a_refused_refresh_does_not_fail_the_search_with_condstore() {
    a_refused_refresh_does_not_fail_the_search(true).await;
}

#[tokio::test]
async fn a_refused_refresh_does_not_fail_the_search_without_condstore() {
    a_refused_refresh_does_not_fail_the_search(false).await;
}

/// #1124 review of #2901: a failed CONDSTORE sync (here the QRESYNC SELECT is refused) falls
/// back to reading the stored matches again, up to the cap, and says it stopped there. Without
/// the fallback nothing was read again and the result claimed it was complete.
#[tokio::test]
async fn a_failed_condstore_sync_falls_back_to_the_capped_refresh() {
    let fault = Fault::RefuseCommand {
        folder: None,
        text: "(QRESYNC".into(),
    };
    let (left, partly) = still_listed_after_the_cap_on(true, Some(fault), |i| i / 2).await;
    assert!(
        partly,
        "the refresh stopped at the cap, so the result says so"
    );
    assert_eq!(
        left.len(),
        500,
        "the newest 1,000 were read again: {left:?}"
    );
}

/// #1124 review of #2901: more than the cap of newer messages that only match the flag terms
/// (unread here, and only the server's text term tells them apart) must not crowd out the
/// server's own match, an older message that was marked unread elsewhere: main always read the
/// newest of the server's matches again.
#[tokio::test]
async fn flag_only_candidates_do_not_crowd_out_the_servers_own_match() {
    let messages: Vec<Vec<u8>> = (1..=1_100)
        .map(|i| {
            let subject = if i == 1 {
                "Needle".to_owned()
            } else {
                format!("Msg {i}")
            };
            let secs = i;
            let mut m = format!(
                "Date: Mon, 01 Jan 2024 {:02}:{:02}:{:02} +0000\r\n",
                secs / 3600,
                (secs % 3600) / 60,
                secs % 60
            )
            .into_bytes();
            m.extend(raw(&subject, "x"));
            m
        })
        .collect();
    let imap = FakeImap::builder()
        .user(USER, PASSWORD)
        .folder("INBOX", messages)
        .quirk(Quirk::NoCondstore)
        .start()
        .await
        .expect("imap");
    // Read on the server when stored; every newer message stays unread.
    imap.mailbox()
        .store_flag("INBOX", |uid| uid == 1, "\\Seen", true)
        .await;
    let store = Store::open_in_memory().expect("store");
    let config = SyncConfig {
        initial_count: 2_000,
        ..SyncConfig::default()
    };
    let (account, inbox) = setup_with(&imap, &store, config).await;
    // Another client marks the old message unread.
    imap.mailbox()
        .store_flag("INBOX", |uid| uid == 1, "\\Seen", false)
        .await;
    let outcome = server_search(&imap, &store, account, inbox, "is:unread Needle").await;
    assert_eq!(outcome.matches.len(), 1, "the server's match is listed");
    let (_, old) = store
        .message_ids_for_uids(inbox, &[1])
        .expect("ids")
        .remove(0);
    assert_eq!(outcome.matches[0], old);
}

/// #3116: a server search that stores an old match doesn't move the floor that
/// loading older mail pages below, so paging down to the end skips nothing.
/// Mirrors JMAP's `loading_older_mail_after_a_search_skips_nothing` (#1572).
#[tokio::test]
async fn loading_older_mail_after_a_search_skips_nothing() {
    let messages: Vec<Vec<u8>> = (1..=300)
        .map(|n| {
            let body = if n == 5 { "zebrafish" } else { "plain" };
            raw(&format!("Note {n}"), body)
        })
        .collect();
    let imap = FakeImap::builder()
        .user(USER, PASSWORD)
        .folder("INBOX", messages)
        .start()
        .await
        .expect("imap");
    let store = Store::open_in_memory().expect("store");
    let config = SyncConfig {
        initial_count: 20,
        ..SyncConfig::default()
    };
    let (account, inbox) = setup_with(&imap, &store, config).await;
    assert_eq!(
        store.list_uids(inbox).expect("uids"),
        (281..=300).collect::<Vec<u32>>()
    );
    let found = server_search(&imap, &store, account, inbox, "zebrafish").await;
    assert_eq!(found.stored, 1, "the old match is stored");

    let mut session = connect(&imap).await;
    let mut rounds = 0;
    loop {
        let loaded = {
            let mut syncer = FolderSyncer::new(&store, &mut session, &Quiet, account, config);
            syncer.load_older(inbox, 50).await.expect("load older")
        };
        if loaded == 0 {
            break;
        }
        rounds += 1;
        assert!(rounds < 20, "paging ends");
    }
    session.logout().await;
    assert_eq!(
        store.list_uids(inbox).expect("uids"),
        (1..=300).collect::<Vec<u32>>(),
        "every UID came down"
    );
}

/// #3116 review: loading older mail that reaches rows a server search stored
/// takes them off the search's list without fetching their headers again.
/// Their flags are read again as a sync reads them: a change made here and
/// still queued for the server is kept, and a change made on the server comes
/// down. A page of only such rows doesn't end the paging.
#[tokio::test]
async fn loading_older_mail_keeps_a_search_rows_local_flags() {
    let messages: Vec<Vec<u8>> = (1..=30)
        .map(|n| {
            let body = if n == 5 || n == 7 {
                "zebrafish"
            } else {
                "plain"
            };
            raw(&format!("Note {n}"), body)
        })
        .collect();
    let imap = FakeImap::builder()
        .user(USER, PASSWORD)
        .folder("INBOX", messages)
        .start()
        .await
        .expect("imap");
    let store = Store::open_in_memory().expect("store");
    let config = SyncConfig {
        initial_count: 20,
        ..SyncConfig::default()
    };
    let (account, inbox) = setup_with(&imap, &store, config).await;
    server_search(&imap, &store, account, inbox, "zebrafish").await;
    let five = id_of(&store, inbox, 5);
    let seven = id_of(&store, inbox, 7);
    let header = |id| store.get_message_header(id).expect("get").expect("row");
    assert!(!header(five).details.flags.seen, "unread on the server");
    // Read here, and still queued for the server.
    store
        .queue_op(
            account,
            OpKind::MarkRead,
            inbox,
            None,
            &[OpMessage {
                message_id: five,
                uid: 5,
            }],
            0,
        )
        .expect("queue")
        .expect("queued");
    assert!(header(five).details.flags.seen, "read here");
    // Starred in another client.
    imap.mailbox().add_flag("INBOX", 7, "\\Flagged").await;

    // One message a page: the pages that reach UIDs 7 and 5 hold only them.
    let mut session = connect(&imap).await;
    let mut pages = Vec::new();
    loop {
        let loaded = {
            let mut syncer = FolderSyncer::new(&store, &mut session, &Quiet, account, config);
            syncer.load_older(inbox, 1).await.expect("load older")
        };
        if loaded == 0 {
            break;
        }
        pages.push(loaded);
        assert!(pages.len() < 40, "paging ends");
    }
    session.logout().await;
    assert_eq!(
        store.list_uids(inbox).expect("uids"),
        (1..=30).collect::<Vec<u32>>(),
        "every UID came down"
    );
    assert_eq!(pages.len(), 10, "UIDs 10 down to 1, one a page");
    assert!(header(five).details.flags.seen, "the queued read is kept");
    assert_eq!(id_of(&store, inbox, 5), five, "the same row");
    assert!(
        header(seven).details.flags.flagged,
        "the server's star came down"
    );
}
