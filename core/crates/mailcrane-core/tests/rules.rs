//! Local rules (M4-09) against the testkit's fake IMAP server. (The fake's
//! ENVELOPE always names the same sender, so these use Subject and List-Id;
//! the engine's unit tests cover From and To.)

// Lets clippy's test allowances (clippy.toml) cover the helpers too.
#![cfg(test)]

use mailcrane_core::actions::replay;
use mailcrane_core::events::{CoreEvent, EventListener};
use mailcrane_core::rules::{
    apply_new, count_matches_on_existing, run_on_existing, NewRule, RuleAction, RuleCondition,
};
use mailcrane_core::sync::{FolderSyncer, SyncConfig};
use mailcrane_imap::{save_folders, ImapConfig, ImapSecurity, Secret, Session};
use mailcrane_store::{AccountId, FolderId, NewAccount, Priority, Security, Store};
use mailcrane_testkit::FakeImap;
use std::time::Duration;

const USER: &str = "alice@example.org";
const PASSWORD: &str = "s3cret-value";
const NOW: i64 = 1_795_550_400;

struct Quiet;

impl EventListener for Quiet {
    fn on_event(&self, _event: CoreEvent) {}
}

fn raw(from: &str, subject: &str, id: &str, list: Option<&str>) -> Vec<u8> {
    let list = list
        .map(|l| format!("List-Id: News <{l}>\r\n"))
        .unwrap_or_default();
    format!(
        "From: {from}\r\nTo: alice@example.org\r\nSubject: {subject}\r\nMessage-ID: <{id}>\r\n{list}\r\nHi\r\n"
    )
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

struct Setup {
    store: Store,
    account: AccountId,
    inbox: FolderId,
    deals: FolderId,
}

async fn setup(imap: &FakeImap) -> Setup {
    setup_with(imap, Store::open_in_memory().expect("store")).await
}

async fn setup_with(imap: &FakeImap, store: Store) -> Setup {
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
    save_folders(&store, account, &listed).expect("save");
    session.logout().await;
    let id = |name: &str| {
        store
            .list_folders(account)
            .expect("folders")
            .into_iter()
            .find(|f| f.details.remote_name == name)
            .map(|f| f.id)
            .expect("folder")
    };
    let (inbox, deals) = (id("INBOX"), id("Deals"));
    Setup {
        store,
        account,
        inbox,
        deals,
    }
}

/// Syncs the inbox, runs the rules on new mail and sends their actions.
async fn sync_and_run(imap: &FakeImap, s: &Setup) -> mailcrane_core::rules::RulesReport {
    let mut session = connect(imap).await;
    {
        let mut syncer = FolderSyncer::new(
            &s.store,
            &mut session,
            &Quiet,
            s.account,
            SyncConfig::default(),
        );
        syncer.sync_folder(s.inbox).await.expect("sync");
    }
    let report = apply_new(&s.store, s.account, NOW, &Quiet).expect("rules");
    replay(&s.store, &mut session, &Quiet, s.account, NOW + 1)
        .await
        .expect("replay");
    session.logout().await;
    report
}

fn rule(name: &str, conditions: Vec<RuleCondition>, actions: Vec<RuleAction>) -> NewRule {
    NewRule {
        account_id: None,
        name: name.into(),
        enabled: true,
        match_all: true,
        stop_processing: false,
        conditions,
        actions,
    }
}

#[tokio::test]
async fn new_mail_matching_a_rule_is_moved_and_marked_on_the_server() {
    let imap = FakeImap::builder()
        .user(USER, PASSWORD)
        .folder(
            "INBOX",
            vec![raw("Old <old@shop.example>", "Before rules", "o1@x", None)],
        )
        .folder("Deals", vec![])
        .start()
        .await
        .expect("imap");
    let s = setup(&imap).await;
    // The first sync happens before any rule exists: that mail is left alone.
    assert_eq!(sync_and_run(&imap, &s).await.checked, 0);
    s.store
        .insert_rule(&rule(
            "Shop deals",
            vec![RuleCondition::ListId("deals.shop.example".into())],
            vec![RuleAction::MarkRead, RuleAction::Move(s.deals)],
        ))
        .expect("rule");
    imap.mailbox()
        .deliver(
            "INBOX",
            raw(
                "Shop <news@shop.example>",
                "Sale!",
                "n1@x",
                Some("deals.shop.example"),
            ),
        )
        .await;
    imap.mailbox()
        .deliver("INBOX", raw("Ana <ana@example.net>", "Lunch", "n2@x", None))
        .await;
    let report = sync_and_run(&imap, &s).await;
    assert_eq!((report.checked, report.matched, report.actions), (2, 1, 2));
    let deals = imap.mailbox().messages("Deals").await;
    assert_eq!(deals.len(), 1);
    assert!(String::from_utf8_lossy(&deals[0].raw).contains("Sale!"));
    assert!(deals[0].flags.contains(&"\\Seen".to_owned()));
    let inbox = imap.mailbox().messages("INBOX").await;
    assert_eq!(inbox.len(), 2, "the old mail and Ana's stay");
}

/// #1366: a List-Id condition is "Contains", like its label: part of the
/// id moves the list's mail, and another list's stays. The list's
/// description phrase ("News") isn't part of the id.
#[tokio::test]
async fn a_list_id_rule_matches_part_of_the_id() {
    let imap = FakeImap::builder()
        .user(USER, PASSWORD)
        .folder("INBOX", vec![])
        .folder("Deals", vec![])
        .start()
        .await
        .expect("imap");
    let s = setup(&imap).await;
    assert_eq!(sync_and_run(&imap, &s).await.checked, 0);
    for (name, text) in [("Shop lists", "shop.example"), ("Phrase", "news")] {
        s.store
            .insert_rule(&rule(
                name,
                vec![RuleCondition::ListId(text.into())],
                vec![RuleAction::Move(s.deals)],
            ))
            .expect("rule");
    }
    for (subject, id, list) in [
        ("Shop sale", "p1@x", "deals.shop.example"),
        ("Other sale", "p2@x", "deals.other.example"),
    ] {
        imap.mailbox()
            .deliver(
                "INBOX",
                raw("List <list@example.net>", subject, id, Some(list)),
            )
            .await;
    }
    let report = sync_and_run(&imap, &s).await;
    assert_eq!((report.checked, report.matched), (2, 1));
    let deals = imap.mailbox().messages("Deals").await;
    assert_eq!(deals.len(), 1);
    assert!(String::from_utf8_lossy(&deals[0].raw).contains("Shop sale"));
    let inbox = imap.mailbox().messages("INBOX").await;
    assert_eq!(inbox.len(), 1);
    assert!(String::from_utf8_lossy(&inbox[0].raw).contains("Other sale"));
}

fn fixture(name: &str) -> Vec<u8> {
    let path = format!(
        "{}/../../../tests/fixtures/mime/{name}",
        env!("CARGO_MANIFEST_DIR")
    );
    std::fs::read(&path).unwrap_or_else(|e| panic!("{path}: {e}"))
}

/// #1366 review: the device side, from fixtures. A List-Id with a
/// description phrase, and one without brackets, both hold the id
/// `deals.shop.example.com`, so "shop.example" moves both.
#[tokio::test]
async fn a_list_id_rule_matches_the_fixtures_ids() {
    let imap = FakeImap::builder()
        .user(USER, PASSWORD)
        .folder("INBOX", vec![])
        .folder("Deals", vec![])
        .start()
        .await
        .expect("imap");
    let s = setup(&imap).await;
    assert_eq!(sync_and_run(&imap, &s).await.checked, 0);
    s.store
        .insert_rule(&rule(
            "Shop lists",
            vec![RuleCondition::ListId("shop.example".into())],
            vec![RuleAction::Move(s.deals)],
        ))
        .expect("rule");
    for name in ["list-id-phrase.eml", "list-id-bare.eml"] {
        imap.mailbox().deliver("INBOX", fixture(name)).await;
    }
    imap.mailbox()
        .deliver(
            "INBOX",
            raw(
                "List <list@example.net>",
                "Other sale",
                "p3@x",
                Some("deals.other.example"),
            ),
        )
        .await;
    let report = sync_and_run(&imap, &s).await;
    assert_eq!((report.checked, report.matched), (3, 2));
    let deals: Vec<_> = imap
        .mailbox()
        .messages("Deals")
        .await
        .iter()
        .map(|m| String::from_utf8_lossy(&m.raw).into_owned())
        .collect();
    assert_eq!(deals.len(), 2, "{deals:?}");
    assert!(deals.iter().any(|m| m.contains("Phrase sale")));
    assert!(deals.iter().any(|m| m.contains("Bare sale")));
    let inbox = imap.mailbox().messages("INBOX").await;
    assert_eq!(inbox.len(), 1);
    assert!(String::from_utf8_lossy(&inbox[0].raw).contains("Other sale"));
}

#[tokio::test]
async fn a_message_is_processed_once_even_after_a_resync() {
    let imap = FakeImap::builder()
        .user(USER, PASSWORD)
        .folder("INBOX", vec![])
        .folder("Deals", vec![])
        .start()
        .await
        .expect("imap");
    let s = setup(&imap).await;
    s.store
        .insert_rule(&rule(
            "Read newsletters",
            vec![RuleCondition::Subject("weekly".into())],
            vec![RuleAction::MarkRead],
        ))
        .expect("rule");
    imap.mailbox()
        .deliver(
            "INBOX",
            raw("News <news@shop.example>", "Weekly", "w1@x", None),
        )
        .await;
    assert_eq!(sync_and_run(&imap, &s).await.matched, 1);
    assert!(imap
        .mailbox()
        .flags("INBOX", 1)
        .await
        .expect("flags")
        .contains(&"\\Seen".to_owned()));
    // The user marks it unread on another device, then this device resyncs
    // from scratch (UIDVALIDITY changed): the rule must not run again.
    imap.mailbox().remove_flag("INBOX", 1, "\\Seen").await;
    s.store.reset_folder(s.inbox, 99, 1).expect("reset");
    let again = sync_and_run(&imap, &s).await;
    assert_eq!(again.checked, 0);
    assert!(!imap
        .mailbox()
        .flags("INBOX", 1)
        .await
        .expect("flags")
        .contains(&"\\Seen".to_owned()));
}

#[tokio::test]
async fn stop_processing_and_run_on_existing() {
    let imap = FakeImap::builder()
        .user(USER, PASSWORD)
        .folder(
            "INBOX",
            vec![
                raw(
                    "Shop <news@shop.example>",
                    "Sale",
                    "e1@x",
                    Some("deals.shop.example"),
                ),
                raw("Ana <ana@example.net>", "Lunch", "e2@x", None),
            ],
        )
        .folder("Deals", vec![])
        .start()
        .await
        .expect("imap");
    let s = setup(&imap).await;
    sync_and_run(&imap, &s).await;
    let mut first = rule(
        "Flag shop",
        vec![RuleCondition::ListId("deals.shop.example".into())],
        vec![RuleAction::Flag],
    );
    first.stop_processing = true;
    let first = s.store.insert_rule(&first).expect("rule");
    let second = s
        .store
        .insert_rule(&rule(
            "Move shop",
            vec![RuleCondition::ListId("deals.shop.example".into())],
            vec![RuleAction::Move(s.deals)],
        ))
        .expect("rule");
    // Running a rule on existing mail only runs that rule.
    let report = run_on_existing(&s.store, first, s.inbox, NOW, &Quiet).expect("run");
    assert_eq!((report.checked, report.matched), (2, 1));
    // New mail runs the list: the first rule stops the second.
    imap.mailbox()
        .deliver(
            "INBOX",
            raw(
                "Shop <news@shop.example>",
                "More",
                "e3@x",
                Some("deals.shop.example"),
            ),
        )
        .await;
    sync_and_run(&imap, &s).await;
    assert!(imap.mailbox().messages("Deals").await.is_empty(), "stopped");
    // Turned off, and reordered: the move runs.
    s.store.set_rule_enabled(first, false).expect("disable");
    s.store.move_rule(second, 0).expect("move");
    let report = run_on_existing(&s.store, second, s.inbox, NOW, &Quiet).expect("run");
    assert_eq!(report.matched, 2);
    let mut session = connect(&imap).await;
    replay(&s.store, &mut session, &Quiet, s.account, NOW + 1)
        .await
        .expect("replay");
    session.logout().await;
    assert_eq!(imap.mailbox().messages("Deals").await.len(), 2);
    let names: Vec<String> = s
        .store
        .list_rules(None)
        .expect("rules")
        .into_iter()
        .map(|r| r.rule.name)
        .collect();
    assert_eq!(names, ["Move shop", "Flag shop"]);
}

/// #1369: the app asks before "Run on the inbox now" with this count. It
/// writes nothing, and agrees with what the run then matches.
#[tokio::test]
async fn count_matches_previews_a_run_without_changing_anything() {
    let mut mail = Vec::new();
    for n in 0..7 {
        mail.push(raw(
            "Shop <a@x.example>",
            &format!("Invoice {n}"),
            &format!("i{n}@x"),
            None,
        ));
    }
    for n in 0..5 {
        mail.push(raw(
            "Ana <b@x.example>",
            &format!("Lunch {n}"),
            &format!("l{n}@x"),
            None,
        ));
    }
    let imap = FakeImap::builder()
        .user(USER, PASSWORD)
        .folder("INBOX", mail)
        .folder("Deals", vec![])
        .start()
        .await
        .expect("imap");
    let s = setup(&imap).await;
    sync_and_run(&imap, &s).await;
    let invoices = s
        .store
        .insert_rule(&rule(
            "Invoices",
            vec![RuleCondition::Subject("invoice".into())],
            vec![RuleAction::MarkRead, RuleAction::Move(s.deals)],
        ))
        .expect("rule");
    let before = format!(
        "{:?}",
        s.store.folder_messages_with_list_id(s.inbox).expect("list")
    );
    let ops = s.store.count_pending_ops(s.account).expect("ops");

    let count = count_matches_on_existing(&s.store, invoices, s.inbox, NOW).expect("count");
    assert_eq!(count, 7, "messages, not actions");
    assert_eq!(
        s.store.count_pending_ops(s.account).expect("ops"),
        ops,
        "nothing queued"
    );
    assert_eq!(
        format!(
            "{:?}",
            s.store.folder_messages_with_list_id(s.inbox).expect("list")
        ),
        before,
        "no folder or flag changed"
    );

    let report = run_on_existing(&s.store, invoices, s.inbox, NOW, &Quiet).expect("run");
    assert_eq!(report.matched, 7, "the run matches what the count said");
}

/// #1369: a rule or folder that doesn't exist, or a rule tied to another
/// account, counts 0, and the run changes nothing either.
#[tokio::test]
async fn count_matches_is_zero_where_a_run_does_nothing() {
    let imap = FakeImap::builder()
        .user(USER, PASSWORD)
        .folder(
            "INBOX",
            vec![raw("Shop <a@x.example>", "Invoice", "i@x", None)],
        )
        .folder("Deals", vec![])
        .start()
        .await
        .expect("imap");
    let s = setup(&imap).await;
    sync_and_run(&imap, &s).await;
    let mut other = rule(
        "Other account",
        vec![RuleCondition::Subject("invoice".into())],
        vec![RuleAction::Move(s.deals)],
    );
    let bob = s
        .store
        .insert_account(&NewAccount {
            display_name: "Bob".into(),
            email: "bob@example.org".into(),
            imap_host: "localhost".into(),
            imap_port: 993,
            imap_security: Security::Tls,
            smtp_host: "localhost".into(),
            smtp_port: 465,
            smtp_security: Security::Tls,
            username: "bob@example.org".into(),
        })
        .expect("account");
    other.account_id = Some(bob);
    let other = s.store.insert_rule(&other).expect("rule");
    let any = s
        .store
        .insert_rule(&rule(
            "Any",
            vec![RuleCondition::Subject("invoice".into())],
            vec![RuleAction::Move(s.deals)],
        ))
        .expect("rule");
    let missing_rule = mailcrane_core::rules::RuleId(any.0 + 1000);
    let missing_folder = FolderId(s.inbox.0 + 1000);
    let ops = s.store.count_pending_ops(s.account).expect("ops");
    for (rule, folder) in [
        (other, s.inbox),
        (missing_rule, s.inbox),
        (any, missing_folder),
    ] {
        assert_eq!(
            count_matches_on_existing(&s.store, rule, folder, NOW).expect("count"),
            0
        );
        let report = run_on_existing(&s.store, rule, folder, NOW, &Quiet).expect("run");
        assert_eq!(report.matched, 0);
    }
    assert_eq!(s.store.count_pending_ops(s.account).expect("ops"), ops);
    assert_eq!(
        count_matches_on_existing(&s.store, any, s.inbox, NOW).expect("count"),
        1
    );
}

/// M4-23: a rule the server runs isn't applied again on the device, while
/// a device-only rule after it still is.
#[tokio::test]
async fn rules_running_on_the_server_are_not_applied_again() {
    use mailcrane_core::rules::server;
    use mailcrane_sieve::script::Extensions;
    use mailcrane_store::{ServerRules, ServerRulesState};

    let imap = FakeImap::builder()
        .user(USER, PASSWORD)
        .folder("INBOX", vec![])
        .folder("Deals", vec![])
        .start()
        .await
        .expect("imap");
    let s = setup(&imap).await;
    assert_eq!(sync_and_run(&imap, &s).await.checked, 0);
    let on_server = s
        .store
        .insert_rule(&rule(
            "Shop deals",
            vec![RuleCondition::ListId("deals.shop.example".into())],
            vec![RuleAction::MarkRead, RuleAction::Move(s.deals)],
        ))
        .expect("rule");
    // "Has an attachment" needs the device.
    let mut local = rule(
        "Flag sales",
        vec![
            RuleCondition::HasAttachment,
            RuleCondition::Subject("Sale".into()),
        ],
        vec![RuleAction::Flag],
    );
    local.match_all = false;
    s.store.insert_rule(&local).expect("rule");
    let names = vec!["fileinto".to_string(), "imap4flags".to_string()];
    let plan = server::plan(&s.store, s.account, &Extensions::from_list(&names)).expect("plan");
    assert_eq!(plan.server.len(), 1);
    s.store
        .save_server_rules(&ServerRules {
            account_id: s.account,
            state: ServerRulesState::Active,
            host: Some("localhost".into()),
            port: Some(4190),
            extensions: names,
            other_script: None,
            script_hash: Some("h".into()),
            checked_at: NOW,
            switch_requested: false,
            deployed: plan
                .server
                .iter()
                .map(|(id, _, f)| (*id, f.clone()))
                .collect(),
        })
        .expect("state");
    assert!(server::on_server(&s.store, s.account)
        .expect("ids")
        .contains(&on_server));

    imap.mailbox()
        .deliver(
            "INBOX",
            raw(
                "Shop <news@shop.example>",
                "Sale!",
                "n1@x",
                Some("deals.shop.example"),
            ),
        )
        .await;
    let report = sync_and_run(&imap, &s).await;
    assert_eq!((report.matched, report.actions), (1, 1), "only the flag");
    assert!(
        imap.mailbox().messages("Deals").await.is_empty(),
        "no second move"
    );
    let inbox = imap.mailbox().messages("INBOX").await;
    assert_eq!(inbox.len(), 1);
    assert!(inbox[0].flags.contains(&"\\Flagged".to_owned()));
    assert!(!inbox[0].flags.contains(&"\\Seen".to_owned()));
}

/// #390 review: a rule saved before virtual folders existed can move mail
/// into one, such as Starred. Running it skips that move (nothing is filed
/// into Starred) and a later rule's move still wins.
#[tokio::test]
async fn an_old_rule_moving_into_a_virtual_folder_is_skipped() {
    let imap = FakeImap::builder()
        .user(USER, PASSWORD)
        .folder("INBOX", vec![])
        .folder("Deals", vec![])
        .folder("Starred", vec![])
        .special_use("Starred", "\\Flagged")
        .start()
        .await
        .expect("imap");
    let s = setup(&imap).await;
    sync_and_run(&imap, &s).await;
    let starred = s
        .store
        .list_folders(s.account)
        .expect("folders")
        .into_iter()
        .find(|f| f.details.remote_name == "Starred")
        .expect("starred");
    assert!(starred.details.virtual_role.is_some(), "virtual");
    // Inserted straight into the store, as a rule saved before #390 was.
    let subject = || vec![RuleCondition::Subject("sale".into())];
    s.store
        .insert_rule(&rule(
            "Old",
            subject(),
            vec![RuleAction::MarkRead, RuleAction::Move(starred.id)],
        ))
        .expect("rule");
    s.store
        .insert_rule(&rule("Deals", subject(), vec![RuleAction::Move(s.deals)]))
        .expect("rule");
    imap.mailbox()
        .deliver(
            "INBOX",
            raw("Shop <news@shop.example>", "Sale", "v1@x", None),
        )
        .await;
    let report = sync_and_run(&imap, &s).await;
    // Mark read and the second rule's move ran; the move into Starred didn't.
    assert_eq!((report.matched, report.actions), (1, 2));
    assert!(imap.mailbox().messages("Starred").await.is_empty());
    assert_eq!(imap.mailbox().messages("Deals").await.len(), 1);
    assert!(imap.mailbox().messages("INBOX").await.is_empty());
}

/// #458 review: a server rule whose move goes into a virtual folder (the
/// server script drops that move) doesn't count as "already moved", so a
/// later device rule still moves the message.
#[tokio::test]
async fn a_server_rules_move_into_a_virtual_folder_leaves_the_move_to_a_device_rule() {
    use mailcrane_core::rules::server;
    use mailcrane_sieve::script::Extensions;
    use mailcrane_store::{ServerRules, ServerRulesState};

    let imap = FakeImap::builder()
        .user(USER, PASSWORD)
        .folder("INBOX", vec![])
        .folder("Deals", vec![])
        .folder("Starred", vec![])
        .special_use("Starred", "\\Flagged")
        .start()
        .await
        .expect("imap");
    let s = setup(&imap).await;
    sync_and_run(&imap, &s).await;
    let starred = s
        .store
        .list_folders(s.account)
        .expect("folders")
        .into_iter()
        .find(|f| f.details.remote_name == "Starred")
        .expect("starred")
        .id;
    // Saved before #390; its mark-read reaches the server.
    let old = s
        .store
        .insert_rule(&rule(
            "Old",
            vec![RuleCondition::Subject("sale".into())],
            vec![RuleAction::MarkRead, RuleAction::Move(starred)],
        ))
        .expect("rule");
    // "Has an attachment" needs the device.
    let mut local = rule(
        "Deals",
        vec![
            RuleCondition::HasAttachment,
            RuleCondition::Subject("sale".into()),
        ],
        vec![RuleAction::Move(s.deals)],
    );
    local.match_all = false;
    s.store.insert_rule(&local).expect("rule");
    let names = vec!["fileinto".to_string(), "imap4flags".to_string()];
    let plan = server::plan(&s.store, s.account, &Extensions::from_list(&names)).expect("plan");
    s.store
        .save_server_rules(&ServerRules {
            account_id: s.account,
            state: ServerRulesState::Active,
            host: Some("localhost".into()),
            port: Some(4190),
            extensions: names,
            other_script: None,
            script_hash: Some("h".into()),
            checked_at: NOW,
            switch_requested: false,
            deployed: plan
                .server
                .iter()
                .map(|(id, _, f)| (*id, f.clone()))
                .collect(),
        })
        .expect("state");
    assert!(server::on_server(&s.store, s.account)
        .expect("ids")
        .contains(&old));

    imap.mailbox()
        .deliver(
            "INBOX",
            raw("Shop <news@shop.example>", "Sale", "v2@x", None),
        )
        .await;
    sync_and_run(&imap, &s).await;
    assert_eq!(imap.mailbox().messages("Deals").await.len(), 1, "moved");
    assert!(imap.mailbox().messages("Starred").await.is_empty());
}

/// A file-backed store, so a second connection can add a trigger that fails one write (#1326).
struct FileStore {
    _dir: tempfile::TempDir,
    path: std::path::PathBuf,
}

fn file_store() -> (FileStore, Store) {
    let dir = tempfile::tempdir().expect("dir");
    let path = dir.path().join("mail.db");
    let store = Store::open(&path).expect("store");
    (FileStore { _dir: dir, path }, store)
}

fn on_second_connection(path: &std::path::Path, sql: &str) {
    rusqlite::Connection::open(path)
        .expect("second connection")
        .execute_batch(sql)
        .expect("sql");
}

/// The Inbox rows whose subject is `subject`.
fn stored(s: &Setup, subject: &str) -> Vec<mailcrane_store::MessageHeader> {
    s.store
        .list_messages(s.inbox, 100, 0)
        .expect("list")
        .into_iter()
        .filter(|m| m.details.subject == subject)
        .collect()
}

/// Syncs the inbox once and says whether the sync succeeded.
async fn sync_once(imap: &FakeImap, s: &Setup) -> bool {
    let mut session = connect(imap).await;
    let ok;
    {
        let mut syncer = FolderSyncer::new(
            &s.store,
            &mut session,
            &Quiet,
            s.account,
            SyncConfig::default(),
        );
        ok = syncer.sync_folder(s.inbox).await.is_ok();
    }
    session.logout().await;
    ok
}

#[tokio::test]
async fn a_failed_list_id_write_is_fetched_again() {
    let imap = FakeImap::builder()
        .user(USER, PASSWORD)
        .folder(
            "INBOX",
            vec![raw("Old <old@shop.example>", "Before rules", "o1@x", None)],
        )
        .folder("Deals", vec![])
        .start()
        .await
        .expect("imap");
    let (file, store) = file_store();
    let s = setup_with(&imap, store).await;
    sync_and_run(&imap, &s).await;
    s.store
        .insert_rule(&rule(
            "Shop deals",
            vec![RuleCondition::ListId("deals.shop.example".into())],
            vec![RuleAction::Move(s.deals)],
        ))
        .expect("rule");
    imap.mailbox()
        .deliver(
            "INBOX",
            raw(
                "Shop <news@shop.example>",
                "Sale!",
                "n1@x",
                Some("deals.shop.example"),
            ),
        )
        .await;
    on_second_connection(
        &file.path,
        "CREATE TRIGGER no_list_id BEFORE UPDATE OF list_id ON messages \
         BEGIN SELECT RAISE(ABORT, 'injected'); END;",
    );
    assert!(
        !sync_once(&imap, &s).await,
        "the injected failure fails the sync"
    );
    // The batch rolled back as a whole: no row without its List-Id.
    assert!(
        stored(&s, "Sale!").is_empty(),
        "the failed sync stored a row"
    );
    on_second_connection(&file.path, "DROP TRIGGER no_list_id;");
    sync_and_run(&imap, &s).await;
    let deals = imap.mailbox().messages("Deals").await;
    assert_eq!(deals.len(), 1, "the List-Id rule moved it");
    assert!(String::from_utf8_lossy(&deals[0].raw).contains("Sale!"));
}

#[tokio::test]
async fn a_failed_priority_write_is_fetched_again() {
    let imap = FakeImap::builder()
        .user(USER, PASSWORD)
        .folder(
            "INBOX",
            vec![raw("Old <old@shop.example>", "Before", "o1@x", None)],
        )
        .folder("Deals", vec![])
        .start()
        .await
        .expect("imap");
    let (file, store) = file_store();
    let s = setup_with(&imap, store).await;
    assert!(sync_once(&imap, &s).await);
    imap.mailbox()
        .deliver(
            "INBOX",
            b"From: Boss <boss@example.net>\r\nTo: alice@example.org\r\nSubject: Urgent\r\n\
              Message-ID: <u1@x>\r\nX-Priority: 1\r\n\r\nNow\r\n"
                .to_vec(),
        )
        .await;
    on_second_connection(
        &file.path,
        "CREATE TRIGGER no_priority BEFORE UPDATE OF priority ON messages \
         BEGIN SELECT RAISE(ABORT, 'injected'); END;",
    );
    assert!(
        !sync_once(&imap, &s).await,
        "the injected failure fails the sync"
    );
    // The batch rolled back as a whole: no row without its priority.
    assert!(
        stored(&s, "Urgent").is_empty(),
        "the failed sync stored a row"
    );
    on_second_connection(&file.path, "DROP TRIGGER no_priority;");
    assert!(sync_once(&imap, &s).await);
    let rows = stored(&s, "Urgent");
    assert_eq!(rows.len(), 1, "stored once");
    assert_eq!(rows[0].priority, Priority::High);
}
