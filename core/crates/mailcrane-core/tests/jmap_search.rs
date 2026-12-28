//! Searching a JMAP server (#1572) against the fake server: `Email/query`
//! with a `text` filter finds messages whose body was never downloaded. The
//! expected requests are written by hand from RFC 8621 §4.4.1 (filter
//! conditions) and §4.4.2 (sort), not taken from the code under test.

#![allow(clippy::expect_used)] // test helpers may panic

use mailcrane_core::events::NoListener;
use mailcrane_core::search::{parse_query, SearchQuery};
use mailcrane_core::sync::{JmapSyncer, ServerSearch, SyncConfig};
use mailcrane_jmap::{Auth, ClientConfig};
use mailcrane_store::{AccountId, BodyState, FolderId, NewAccount, NewFolder, Security, Store};
use mailcrane_testkit::{FakeEmail, FakeJmap, Fault, Hold};
use serde_json::{json, Value};
use std::time::Duration;

/// Only a hang guard (#409).
const HANG_GUARD: Duration = Duration::from_secs(60);

/// An inbox email received at `at` whose `body` is only in its body.
fn email(id: &str, at: &str, body: &str) -> FakeEmail {
    FakeEmail {
        id: id.into(),
        mailbox_id: "mb-inbox".into(),
        received_at: at.into(),
        subject: format!("Subject {id}"),
        from: "ana@example.org".into(),
        seen: false,
        raw: format!("From: ana@example.org\r\nSubject: Subject {id}\r\n\r\n{body}\r\n"),
    }
}

struct Setup {
    server: FakeJmap,
    store: Store,
    account: AccountId,
    config: ClientConfig,
}

async fn setup(emails: Vec<FakeEmail>, faults: &[Fault]) -> Setup {
    let mut builder = FakeJmap::builder();
    for e in emails {
        builder = builder.email(e);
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

/// A syncer whose first sync of a folder stores its `initial` newest emails.
async fn syncer<'a>(s: &'a Setup, initial: usize) -> JmapSyncer<'a> {
    JmapSyncer::connect(
        &s.store,
        &NoListener,
        s.account,
        &s.server.base_url(),
        Auth::Bearer("token".into()),
        s.config.clone(),
        SyncConfig {
            initial_count: initial,
            ..SyncConfig::default()
        },
    )
    .await
    .expect("connect")
}

/// The inbox, synced with its `initial` newest emails, so the account has
/// an Email state.
async fn synced_inbox(j: &mut JmapSyncer<'_>) -> FolderId {
    let inbox = j
        .refresh_mailboxes()
        .await
        .expect("mailboxes")
        .expect("inbox");
    j.sync_folder(inbox).await.expect("sync");
    inbox
}

/// The arguments of every method call named `name` sent so far.
fn calls(s: &Setup, name: &str) -> Vec<Value> {
    s.server
        .api_bodies()
        .iter()
        .filter_map(|b| serde_json::from_str::<Value>(b).ok())
        .flat_map(|b| b["methodCalls"].as_array().cloned().unwrap_or_default())
        .filter(|c| c[0] == name)
        .map(|c| c[1].clone())
        .collect()
}

/// The `Email/query` calls a search sent: the ones with a filter operator.
fn searches(s: &Setup) -> Vec<Value> {
    calls(s, "Email/query")
        .into_iter()
        .filter(|a| a.pointer("/filter/operator").is_some())
        .collect()
}

/// How many emails were fetched with `Email/get`, over all calls.
fn fetched(s: &Setup) -> usize {
    calls(s, "Email/get")
        .iter()
        .map(|a| a["ids"].as_array().map_or(0, Vec::len))
        .sum()
}

fn subjects(store: &Store, account: AccountId, found: &ServerSearch) -> Vec<String> {
    store
        .headers_by_ids(account, &found.matches)
        .expect("headers")
        .into_iter()
        .map(|h| h.details.subject)
        .collect()
}

fn email_state(s: &Setup) -> Option<String> {
    s.store.jmap_state(s.account, "Email").expect("state")
}

/// A word only in the body of an email never downloaded finds it; its
/// header is stored, its body isn't, and the account's state stays.
#[tokio::test]
async fn a_word_only_in_a_body_never_downloaded_finds_its_message() {
    let s = setup(
        vec![
            email("n1", "2026-11-25T08:00:00Z", "nothing here"),
            email("b1", "2026-11-20T08:00:00Z", "the aardwolf report"),
        ],
        &[],
    )
    .await;
    let mut j = syncer(&s, 1).await;
    let inbox = synced_inbox(&mut j).await;
    assert_eq!(s.store.count_folder_messages(inbox).expect("count"), 1);
    let state = email_state(&s);
    assert!(state.is_some());

    let found = j
        .search_server(inbox, &parse_query("aardwolf"))
        .await
        .expect("search");
    assert!(found.asked);
    assert_eq!(found.stored, 1);
    assert_eq!(subjects(&s.store, s.account, &found), ["Subject b1"]);
    let row = s
        .store
        .headers_by_ids(s.account, &found.matches)
        .expect("headers")
        .pop()
        .expect("row");
    assert_eq!(row.body_state, BodyState::None, "only the header is stored");
    assert_eq!(email_state(&s), state, "a search keeps no state");

    let sent = searches(&s);
    assert_eq!(
        sent.len(),
        2,
        "the page, then the end of the list: {sent:?}"
    );
    assert_eq!(
        sent[0]["filter"],
        json!({"operator": "AND", "conditions": [
            {"inMailbox": "mb-inbox"},
            {"text": "aardwolf"},
        ]})
    );
    assert_eq!(
        sent[0]["sort"],
        json!([{"property": "receivedAt", "isAscending": false}])
    );
    assert_eq!(sent[0]["position"], json!(0));
    assert_eq!(sent[0]["calculateTotal"], json!(false));
    assert!(sent[0]["limit"].as_u64().is_some_and(|l| l <= 500));
}

/// A quote, brace, backslash or newline in the query reaches the server as
/// data in the JSON; phrases go word by word; an answer with no ids is
/// "asked, nothing found".
#[tokio::test]
async fn query_text_arrives_as_data_and_no_ids_is_asked_with_no_matches() {
    let s = setup(
        vec![email("n1", "2026-11-25T08:00:00Z", "nothing here")],
        &[],
    )
    .await;
    let mut j = syncer(&s, 10).await;
    let inbox = synced_inbox(&mut j).await;
    let query = SearchQuery {
        words: vec!["{\"x\"}".into(), "a\\b".into(), "!!!".into()],
        phrases: vec!["one\ntwo".into()],
        from: vec!["ana\n\"}".into()],
        subject: vec!["März 🦀".into()],
        unread: true,
        ..SearchQuery::default()
    };
    let found = j.search_server(inbox, &query).await.expect("search");
    assert_eq!(
        found,
        ServerSearch {
            asked: true,
            stored: 0,
            matches: vec![],
            incomplete: false,
            refreshed_partly: false,
        }
    );
    let sent = searches(&s);
    assert_eq!(
        sent[0]["filter"],
        json!({"operator": "AND", "conditions": [
            {"inMailbox": "mb-inbox"},
            {"from": "ana\n\"}"},
            {"subject": "März 🦀"},
            {"text": "{\"x\"}"},
            {"text": "a\\b"},
            {"text": "one"},
            {"text": "two"},
            {"notKeyword": "$seen"},
        ]})
    );
}

/// A match the folder holds is returned without being fetched again.
#[tokio::test]
async fn a_stored_match_is_not_fetched_again() {
    let s = setup(
        vec![
            email("a1", "2026-11-25T08:00:00Z", "a needle"),
            email("a2", "2026-11-20T08:00:00Z", "another needle"),
            email("a3", "2026-11-22T08:00:00Z", "hay"),
        ],
        &[],
    )
    .await;
    let mut j = syncer(&s, 10).await;
    let inbox = synced_inbox(&mut j).await;
    let before = fetched(&s);

    let found = j
        .search_server(inbox, &parse_query("needle"))
        .await
        .expect("search");
    assert!(found.asked);
    assert_eq!(found.stored, 0);
    assert_eq!(fetched(&s), before, "nothing fetched");
    assert_eq!(
        subjects(&s.store, s.account, &found),
        ["Subject a1", "Subject a2"],
        "newest first"
    );
}

/// An email the query listed that left the mailbox before its fetch isn't
/// stored, nor returned (#1325).
#[tokio::test]
async fn a_message_moved_out_since_the_query_is_left_out() {
    let hold = Hold::new();
    let s = setup(
        vec![email("n1", "2026-11-25T08:00:00Z", "nothing here")],
        // The search's `Email/get` of x9, the only request naming it.
        &[Fault::HoldOnce {
            text: "\"x9\"".into(),
            hold: hold.clone(),
        }],
    )
    .await;
    let mut j = syncer(&s, 10).await;
    let inbox = synced_inbox(&mut j).await;
    s.server
        .deliver(email("x9", "2026-11-26T08:00:00Z", "a needle"));

    let query = parse_query("needle");
    let (found, ()) = tokio::join!(j.search_server(inbox, &query), async {
        hold.reached().await;
        s.server.move_email("x9", "mb-inbox", "mb-sent");
        hold.release();
    });
    let found = found.expect("search");
    assert!(found.asked);
    assert_eq!(found.stored, 0);
    assert!(found.matches.is_empty());
    assert_eq!(s.store.count_folder_messages(inbox).expect("count"), 1);
}

/// Nothing to ask the server, an `in:` for another folder, and a folder
/// with no mailbox: not asked, and nothing sent.
#[tokio::test]
async fn nothing_to_ask_sends_nothing() {
    let s = setup(vec![email("n1", "2026-11-25T08:00:00Z", "a needle")], &[]).await;
    let mut j = syncer(&s, 10).await;
    let inbox = synced_inbox(&mut j).await;
    let no_mailbox = s
        .store
        .upsert_folder(&NewFolder {
            account_id: s.account,
            remote_name: "Elsewhere".into(),
            display_name: "Elsewhere".into(),
            delimiter: None,
            role: None,
            uidvalidity: None,
            uidnext: None,
            highestmodseq: None,
            is_subscribed: true,
            selectable: true,
            virtual_role: None,
        })
        .expect("folder");
    let sent_before = s.server.api_bodies().len();

    for (folder, text) in [
        (inbox, "has:attachment"),
        (inbox, "after:2026-01-01"),
        (inbox, ""),
        (inbox, "!!!"),
        (inbox, "in:sent needle"),
        (inbox, "account:bob@example.org needle"),
        (no_mailbox, "needle"),
    ] {
        let found = j
            .search_server(folder, &parse_query(text))
            .await
            .expect("search");
        assert_eq!(found, ServerSearch::default(), "{text}");
    }
    assert_eq!(s.server.api_bodies().len(), sent_before, "nothing sent");
}

/// A method error or an HTTP 5xx is an error, never "asked, nothing found".
#[tokio::test]
async fn a_server_error_is_an_error() {
    let s = setup(vec![email("n1", "2026-11-25T08:00:00Z", "a needle")], &[]).await;
    let mut j = syncer(&s, 10).await;
    let inbox = synced_inbox(&mut j).await;
    let query = parse_query("needle");

    s.server.fail_method_with("Email/query", "serverFail");
    assert!(
        j.search_server(inbox, &query).await.is_err(),
        "method error"
    );
    s.server.accept_api();
    s.server.fail_email_query_with(503);
    assert!(j.search_server(inbox, &query).await.is_err(), "HTTP 503");
}

/// No answer in time is an error too.
#[tokio::test]
async fn a_search_that_times_out_is_an_error() {
    let hold = Hold::new();
    let mut s = setup(
        vec![email("n1", "2026-11-25T08:00:00Z", "a needle")],
        // Only a search's `Email/query` has a filter operator.
        &[Fault::HoldOnce {
            text: "\"operator\"".into(),
            hold: hold.clone(),
        }],
    )
    .await;
    s.config.timeout = Duration::from_secs(2);
    let mut j = syncer(&s, 10).await;
    let inbox = synced_inbox(&mut j).await;
    let found = j.search_server(inbox, &parse_query("needle")).await;
    hold.release();
    assert!(found.is_err(), "{found:?}");
}

/// An account no sync kept an Email state for isn't asked, and keeps no
/// state: its first sync's state is the one `Email/changes` starts from,
/// and the next sync still sees every change after it.
#[tokio::test]
async fn a_never_synced_account_is_not_asked_and_keeps_no_state() {
    let s = setup(vec![email("n1", "2026-11-25T08:00:00Z", "a needle")], &[]).await;
    let mut j = syncer(&s, 10).await;
    let inbox = j
        .refresh_mailboxes()
        .await
        .expect("mailboxes")
        .expect("inbox");

    let found = j
        .search_server(inbox, &parse_query("needle"))
        .await
        .expect("search");
    assert_eq!(found, ServerSearch::default());
    assert_eq!(email_state(&s), None, "no state written");
    assert!(searches(&s).is_empty(), "nothing asked");

    j.sync_folder(inbox).await.expect("first sync");
    s.server
        .deliver(email("n2", "2026-11-26T08:00:00Z", "a second needle"));
    j.sync_folder(inbox).await.expect("next sync");
    assert_eq!(s.store.count_folder_messages(inbox).expect("count"), 2);
    assert!(
        !calls(&s, "Email/changes").is_empty(),
        "the next sync asked for changes"
    );
    let found = j
        .search_server(inbox, &parse_query("needle"))
        .await
        .expect("search");
    assert_eq!(
        subjects(&s.store, s.account, &found),
        ["Subject n2", "Subject n1"]
    );
}

/// More matches than 200: the newest 200 by `receivedAt` are returned, and
/// `stored` counts only the rows that weren't stored before.
#[tokio::test]
async fn more_than_200_matches_return_the_newest_200() {
    let emails: Vec<FakeEmail> = (0..260)
        .map(|i| {
            email(
                &format!("e{i:03}"),
                &format!("2026-11-01T{:02}:{:02}:00Z", i / 60, i % 60),
                "a needle",
            )
        })
        .collect();
    let s = setup(emails, &[]).await;
    let mut j = syncer(&s, 10).await;
    let inbox = synced_inbox(&mut j).await;
    assert_eq!(s.store.count_folder_messages(inbox).expect("count"), 10);

    let found = j
        .search_server(inbox, &parse_query("needle"))
        .await
        .expect("search");
    assert!(found.asked);
    assert_eq!(found.stored, 200, "the newest 200 not stored before");
    assert_eq!(s.store.count_folder_messages(inbox).expect("count"), 210);
    let want: Vec<String> = (60..260)
        .rev()
        .map(|i| format!("Subject e{i:03}"))
        .collect();
    assert_eq!(subjects(&s.store, s.account, &found), want);
    for a in searches(&s) {
        assert!(a["limit"].as_u64().is_some_and(|l| l <= 500), "{a}");
    }
    // #1572 review: the first page holds the newest 200, so it is the only
    // call, however few of them the folder held.
    assert_eq!(searches(&s).len(), 1, "one Email/query call");
}

/// #2868 review: a server that lowers `limit` (RFC 8620 §5.5) can run the
/// search out of pages before it has listed every match or found 200. The
/// search then says it is incomplete, never "no more on the server". One
/// whose list ends within the pages is complete.
#[tokio::test]
async fn a_server_that_lowers_the_limit_makes_a_search_incomplete() {
    for (count, incomplete) in [(150, true), (40, false)] {
        let emails: Vec<FakeEmail> = (0..count)
            .map(|i| {
                email(
                    &format!("e{i:03}"),
                    &format!("2026-11-01T{:02}:{:02}:00Z", i / 60, i % 60),
                    "a needle",
                )
            })
            .collect();
        let s = setup(emails, &[]).await;
        let mut j = syncer(&s, 10).await;
        let inbox = synced_inbox(&mut j).await;
        s.server.clamp_email_query_limit(5);
        let found = j
            .search_server(inbox, &parse_query("needle"))
            .await
            .expect("search");
        assert!(found.asked);
        assert_eq!(found.incomplete, incomplete, "{count} matches");
        assert_eq!(found.matches.len(), count.min(100), "{count} matches");
    }
}

/// #1572 review: loading older mail after a search skips nothing. The
/// search stored old matches out of the folder's order; paged by the plain
/// row count, the next page would start past mail never loaded.
#[tokio::test]
async fn loading_older_mail_after_a_search_skips_nothing() {
    let emails: Vec<FakeEmail> = (0..30)
        .map(|i| {
            let body = if i < 5 { "an old needle" } else { "hay" };
            email(
                &format!("o{i:02}"),
                &format!("2026-11-01T08:{i:02}:00Z"),
                body,
            )
        })
        .collect();
    let s = setup(emails, &[]).await;
    let mut j = syncer(&s, 10).await;
    let inbox = synced_inbox(&mut j).await;
    let found = j
        .search_server(inbox, &parse_query("needle"))
        .await
        .expect("search");
    assert_eq!(found.stored, 5);
    assert_eq!(s.store.count_folder_messages(inbox).expect("count"), 15);

    assert_eq!(j.load_older(inbox, 10).await.expect("older"), 10);
    let held: Vec<String> = s
        .store
        .list_messages(inbox, 100, 0)
        .expect("list")
        .into_iter()
        .map(|h| h.details.subject)
        .collect();
    for i in 10..20 {
        let subject = format!("Subject o{i:02}");
        assert!(held.contains(&subject), "{subject} was skipped: {held:?}");
    }
    // The last page reaches the search's own rows: stored once each.
    assert_eq!(j.load_older(inbox, 10).await.expect("older"), 10);
    assert_eq!(s.store.count_folder_messages(inbox).expect("count"), 30);
}

/// #1572 self-review: new mail a search stores before the sync does lies
/// within the folder's paged range, as the mail an `Email/changes` brings
/// does, so it counts toward loading older mail's position: listed apart, it
/// would make each page fetch again what the last one stored.
#[tokio::test]
async fn new_mail_a_search_stores_first_counts_for_loading_older() {
    let emails: Vec<FakeEmail> = (0..30)
        .map(|i| {
            email(
                &format!("o{i:02}"),
                &format!("2026-11-01T08:{i:02}:00Z"),
                "hay",
            )
        })
        .collect();
    let s = setup(emails, &[]).await;
    let mut j = syncer(&s, 10).await;
    let inbox = synced_inbox(&mut j).await;
    s.server
        .deliver(email("n1", "2026-11-02T08:00:00Z", "a new needle"));
    let found = j
        .search_server(inbox, &parse_query("needle"))
        .await
        .expect("search");
    assert_eq!(found.stored, 1);

    assert_eq!(j.load_older(inbox, 10).await.expect("older"), 10);
    assert_eq!(j.load_older(inbox, 10).await.expect("older"), 10);
    assert_eq!(s.store.count_folder_messages(inbox).expect("count"), 31);
}

/// #1572 review: `has:attachment` is asked of the server too, as
/// `hasAttachment` (RFC 8621 §4.4.1), the same property the row keeps.
/// Dates aren't (#2319): the server compares `receivedAt`, the row's date
/// is `sentAt`, and imported mail has them years apart.
#[tokio::test]
async fn an_attachment_is_asked_of_the_server_and_dates_are_not() {
    let s = setup(vec![email("a1", "2026-11-25T08:00:00Z", "a needle")], &[]).await;
    let mut j = syncer(&s, 10).await;
    let inbox = synced_inbox(&mut j).await;

    let found = j
        .search_server(
            inbox,
            &parse_query("needle has:attachment after:2026-11-01 before:2026-12-01"),
        )
        .await
        .expect("search");
    assert!(found.asked);
    assert!(found.matches.is_empty(), "no email here has an attachment");
    let sent = searches(&s);
    assert_eq!(sent.len(), 1, "{sent:?}");
    assert_eq!(
        sent[0]["filter"],
        json!({"operator": "AND", "conditions": [
            {"inMailbox": "mb-inbox"},
            {"text": "needle"},
            {"hasAttachment": true},
        ]})
    );
}

/// #1572 review: a folder whose first sync hasn't run isn't asked, even
/// when the account has an Email state from another folder's sync.
#[tokio::test]
async fn a_folder_never_synced_is_not_asked() {
    let s = setup(vec![email("u1", "2026-11-25T08:00:00Z", "a needle")], &[]).await;
    let mut j = syncer(&s, 10).await;
    let inbox = j
        .refresh_mailboxes()
        .await
        .expect("mailboxes")
        .expect("inbox");
    s.store
        .set_jmap_state(s.account, "Email", "s0")
        .expect("state");

    let found = j
        .search_server(inbox, &parse_query("needle"))
        .await
        .expect("search");
    assert_eq!(found, ServerSearch::default());
    assert!(searches(&s).is_empty(), "nothing asked");
    assert_eq!(s.store.count_folder_messages(inbox).expect("count"), 0);
}

/// A stored match flagged elsewhere since the last sync is found by
/// `is:flagged`: its keywords are read again first, as IMAP's search reads
/// its flags (#1059), and the row now says flagged.
#[tokio::test]
async fn a_match_flagged_elsewhere_since_the_sync_is_found() {
    let s = setup(vec![email("f1", "2026-11-25T08:00:00Z", "a needle")], &[]).await;
    let mut j = syncer(&s, 10).await;
    let inbox = synced_inbox(&mut j).await;
    s.server.set_keyword("f1", "$flagged");
    let state = email_state(&s);

    let found = j
        .search_server(inbox, &parse_query("needle is:flagged"))
        .await
        .expect("search");
    assert!(found.asked);
    assert_eq!(found.stored, 0);
    assert_eq!(subjects(&s.store, s.account, &found), ["Subject f1"]);
    let row = s
        .store
        .headers_by_ids(s.account, &found.matches)
        .expect("headers")
        .pop()
        .expect("row");
    assert!(row.details.flags.flagged, "the row's flags were read again");
    assert_eq!(email_state(&s), state, "a search keeps no state");
}

/// `to:` and `cc:` match To or Cc, as the local search does: a message
/// with the address only in Cc is found.
#[tokio::test]
async fn a_to_value_finds_an_address_only_in_cc() {
    let mut cc = email("c1", "2026-11-25T08:00:00Z", "hello");
    cc.raw = "From: ana@example.org\r\nTo: ana@example.org\r\nCc: bob@example.org\r\n\
              Subject: Subject c1\r\n\r\nhello\r\n"
        .into();
    let s = setup(
        vec![email("n1", "2026-11-26T08:00:00Z", "nothing"), cc],
        &[],
    )
    .await;
    let mut j = syncer(&s, 1).await;
    let inbox = synced_inbox(&mut j).await;
    for text in ["to:bob", "cc:bob"] {
        let found = j
            .search_server(inbox, &parse_query(text))
            .await
            .expect("search");
        assert_eq!(
            subjects(&s.store, s.account, &found),
            ["Subject c1"],
            "{text}"
        );
    }
    assert_eq!(
        searches(&s)[0]["filter"]["conditions"][1],
        json!({"operator": "OR", "conditions": [{"to": "bob"}, {"cc": "bob"}]})
    );
}
