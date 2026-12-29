//! Incremental sync against the testkit's fake IMAP server, with each
//! strategy forced by a server quirk. Never a real mailbox.

use super::{Strategy, SyncReport};
use crate::events::{CoreEvent, EventListener};
use crate::sync::convert::remote_flags;
use crate::sync::SyncError;
use crate::sync::{FolderSyncer, SyncConfig};
use mailcrane_imap::{
    ImapConfig, ImapError, ImapSecurity, Limits, Secret, Session, MAX_COMMAND_ITEMS,
    MAX_COMMAND_RESPONSES,
};
use mailcrane_store::{
    AccountId, ColourLabel, FolderId, NewAccount, NewFolder, OpKind, OpMessage, RemoteFlags,
    Security, Store,
};
use mailcrane_testkit::{FakeImap, Fault, Hold, Quirk};
use proptest::prelude::{
    any, prop, prop_assert, prop_assert_eq, prop_oneof, proptest, Just, ProptestConfig,
};
use proptest::strategy::Strategy as _;
use std::sync::Mutex;
use std::time::Duration;

const USER: &str = "alice@example.org";
const PASSWORD: &str = "s3cret-value";
const INBOX: &str = "INBOX";
const FLAGGED: &str = r"\Flagged";

/// Each strategy, the quirk that forces it, and what it reports.
const STRATEGIES: [(Option<Quirk>, Strategy); 3] = [
    (None, Strategy::Qresync),
    (Some(Quirk::NoQresync), Strategy::Condstore),
    (Some(Quirk::NoCondstore), Strategy::Compare),
];

#[derive(Default)]
struct Events(Mutex<Vec<CoreEvent>>);

impl EventListener for Events {
    fn on_event(&self, event: CoreEvent) {
        if let Ok(mut events) = self.0.lock() {
            events.push(event);
        }
    }
}

impl Events {
    fn all(&self) -> Vec<CoreEvent> {
        self.0.lock().expect("lock").clone()
    }
}

fn raw(n: usize) -> Vec<u8> {
    format!("From: alice@example.org\r\nSubject: Message {n}\r\n\r\nBody {n}\r\n").into_bytes()
}

fn raws(count: usize) -> Vec<Vec<u8>> {
    (1..=count).map(raw).collect()
}

async fn fake(count: usize, quirk: Option<Quirk>, faults: &[Fault]) -> FakeImap {
    let mut builder = FakeImap::builder()
        .user(USER, PASSWORD)
        .folder(INBOX, raws(count));
    if let Some(quirk) = quirk {
        builder = builder.quirk(quirk);
    }
    for fault in faults {
        builder = builder.fault(fault.clone());
    }
    builder.start().await.expect("fake imap starts")
}

async fn connect(imap: &FakeImap) -> Session {
    connect_within(imap, Duration::from_millis(500)).await
}

/// The command timeout of the property tests' sessions (#3174). 500 ms is tight on a loaded
/// runner: one late answer fails the case, and every shrink step can miss it again, so the
/// run never ends. The fake server is local; 15 s leaves load no room to fail a case, while a
/// real hang still fails in 15 s.
const PROPERTY_COMMAND_TIMEOUT: Duration = Duration::from_secs(15);

/// The most time proptest spends shrinking a failing case, in ms (#3174): past it, the smallest
/// case found so far is reported with its seed, well inside nextest's 600 s limit.
/// `PROPTEST_MAX_SHRINK_TIME` overrides it, and nightly's seed hunt (`NEXTEST_PROFILE=nightly`)
/// keeps shrinking unbounded (0), as core/.config/nextest.toml's nightly profile intends.
fn max_shrink_time() -> u32 {
    if let Some(ms) = std::env::var("PROPTEST_MAX_SHRINK_TIME")
        .ok()
        .and_then(|v| v.parse().ok())
    {
        return ms;
    }
    if std::env::var("NEXTEST_PROFILE").is_ok_and(|p| p == "nightly") {
        return 0;
    }
    120_000
}

/// [`connect`] with another command timeout: a flood of untagged responses
/// takes longer than 500 ms to read in a debug build (#1510).
async fn connect_within(imap: &FakeImap, command_timeout: Duration) -> Session {
    let mut config = ImapConfig::new("localhost", imap.addr().port(), ImapSecurity::ImplicitTls)
        .with_extra_root_cert(imap.root_cert_der().to_vec());
    config.command_timeout = command_timeout;
    Session::connect(&config, USER, &Secret::new(PASSWORD))
        .await
        .expect("connects")
}

fn setup() -> (Store, AccountId, FolderId) {
    setup_at(Store::open_in_memory().expect("store"))
}

fn setup_at(store: Store) -> (Store, AccountId, FolderId) {
    let account = store
        .insert_account(&NewAccount {
            display_name: "Alice".into(),
            email: USER.into(),
            imap_host: "localhost".into(),
            imap_port: 993,
            imap_security: Security::Tls,
            smtp_host: "localhost".into(),
            smtp_port: 587,
            smtp_security: Security::Starttls,
            username: USER.into(),
        })
        .expect("account");
    let folder = store
        .upsert_folder(&NewFolder {
            account_id: account,
            remote_name: INBOX.into(),
            display_name: INBOX.into(),
            delimiter: Some("/".into()),
            role: None,
            uidvalidity: None,
            uidnext: None,
            highestmodseq: None,
            is_subscribed: true,
            selectable: true,
            virtual_role: None,
        })
        .expect("folder");
    (store, account, folder)
}

/// UIDs and flags as the store has them, by UID.
fn store_state(store: &Store, folder: FolderId) -> Vec<RemoteFlags> {
    let mut rows: Vec<RemoteFlags> = store
        .list_messages(folder, 10_000, 0)
        .expect("messages")
        .into_iter()
        .map(|m| RemoteFlags {
            uid: m.details.uid,
            flags: m.details.flags,
            keywords_json: m.details.keywords_json,
        })
        .collect();
    rows.sort_by_key(|r| r.uid);
    rows
}

/// UIDs and flags as the server has them, in the store's terms.
async fn server_state(imap: &FakeImap) -> Vec<RemoteFlags> {
    imap.mailbox()
        .messages(INBOX)
        .await
        .iter()
        .map(|m| remote_flags(m.uid, &m.flags))
        .collect()
}

fn stored_modseq(store: &Store, folder: FolderId) -> Option<i64> {
    store
        .get_folder(folder)
        .expect("folder")
        .expect("exists")
        .details
        .highestmodseq
}

/// First sync, then one incremental sync so the folder has a stored
/// `HIGHESTMODSEQ` where the server supports it.
async fn synced(
    store: &Store,
    session: &mut Session,
    events: &Events,
    account: AccountId,
    folder: FolderId,
) {
    let mut syncer = FolderSyncer::new(store, session, events, account, SyncConfig::default());
    syncer.sync_folder(folder).await.expect("first sync");
    let report = syncer.sync_changes(folder).await.expect("settles");
    assert_eq!(report.strategy, Strategy::Compare);
}

async fn sync_changes(
    store: &Store,
    session: &mut Session,
    events: &Events,
    account: AccountId,
    folder: FolderId,
) -> SyncReport {
    FolderSyncer::new(store, session, events, account, SyncConfig::default())
        .sync_changes(folder)
        .await
        .expect("syncs changes")
}

#[tokio::test]
async fn each_strategy_picks_up_new_flagged_unflagged_and_expunged_messages() {
    for (quirk, strategy) in STRATEGIES {
        let imap = fake(10, quirk, &[]).await;
        let mailbox = imap.mailbox();
        let (store, account, folder) = setup();
        let events = Events::default();
        let mut session = connect(&imap).await;
        synced(&store, &mut session, &events, account, folder).await;
        mailbox.add_flag(INBOX, 2, "\\Seen").await;

        // Another client delivers, flags and expunges.
        mailbox.deliver(INBOX, raw(11)).await;
        mailbox.deliver(INBOX, raw(12)).await;
        mailbox.add_flag(INBOX, 3, "\\Flagged").await;
        mailbox.add_flag(INBOX, 4, "$Label").await;
        mailbox.remove_flag(INBOX, 2, "\\Seen").await;
        mailbox.expunge(INBOX, 5).await;
        mailbox.expunge(INBOX, 10).await;
        // Flagged after the first sync, then expunged: only the expunge counts.
        mailbox.add_flag(INBOX, 6, "\\Seen").await;
        mailbox.expunge(INBOX, 6).await;

        let report = sync_changes(&store, &mut session, &events, account, folder).await;
        assert_eq!(report.strategy, strategy, "{quirk:?}");
        assert_eq!(report.new, 2, "{quirk:?}");
        assert_eq!(
            store_state(&store, folder),
            server_state(&imap).await,
            "{quirk:?}"
        );
        assert_eq!(
            store.list_uids(folder).expect("uids"),
            [1, 2, 3, 4, 7, 8, 9, 11, 12],
            "{quirk:?}"
        );
        assert!(events
            .all()
            .iter()
            .any(|e| matches!(e, CoreEvent::MessagesChanged { .. })));

        // Unflag elsewhere, and a sync with nothing new.
        mailbox.remove_flag(INBOX, 3, "\\Flagged").await;
        let report = sync_changes(&store, &mut session, &events, account, folder).await;
        assert_eq!((report.strategy, report.new), (strategy, 0), "{quirk:?}");
        assert_eq!(
            store_state(&store, folder),
            server_state(&imap).await,
            "{quirk:?}"
        );
        assert_eq!(
            stored_modseq(&store, folder),
            mailbox
                .highest_modseq(INBOX)
                .await
                .filter(|_| quirk != Some(Quirk::NoCondstore))
                .and_then(|m| i64::try_from(m).ok()),
            "{quirk:?}"
        );
    }
}

#[tokio::test]
async fn each_strategy_clears_and_refetches_on_a_uidvalidity_change() {
    for (quirk, _) in STRATEGIES {
        let imap = fake(10, quirk, &[]).await;
        let (store, account, folder) = setup();
        let events = Events::default();
        let mut session = connect(&imap).await;
        synced(&store, &mut session, &events, account, folder).await;

        imap.mailbox().set_uidvalidity(2);
        imap.mailbox().replace_folder(INBOX, raws(3)).await;
        let before = events.all().len();
        let report = sync_changes(&store, &mut session, &events, account, folder).await;

        assert_eq!(
            (report.strategy, report.new),
            (Strategy::Initial, 3),
            "{quirk:?}"
        );
        assert_eq!(store.list_uids(folder).expect("uids"), [1, 2, 3]);
        let row = store.get_folder(folder).expect("folder").expect("exists");
        assert_eq!(row.details.uidvalidity, Some(2));
        assert!(events
            .all()
            .iter()
            .skip(before)
            .any(|e| matches!(e, CoreEvent::FolderChanged { .. })));
    }
}

#[tokio::test]
async fn highestmodseq_is_stored_only_after_the_changes_are() {
    // On the faulty server, which shares the mailbox: CAPABILITY,
    // AUTHENTICATE, CAPABILITY, then ENABLE, SELECT (QRESYNC), UID SEARCH
    // for new UIDs, and the 7th command, the UID FETCH of the new headers,
    // is dropped.
    let imap = fake(10, None, &[]).await;
    let faulty = FakeImap::builder()
        .user(USER, PASSWORD)
        .mailbox(imap.mailbox())
        .fault(Fault::DropAfterCommands(7))
        .start()
        .await
        .expect("faulty imap starts");
    let (store, account, folder) = setup();
    let events = Events::default();
    {
        let mut session = connect(&imap).await;
        let mut syncer = FolderSyncer::new(
            &store,
            &mut session,
            &events,
            account,
            SyncConfig::default(),
        );
        syncer.sync_folder(folder).await.expect("first sync");
    }
    {
        let mut session = connect(&imap).await;
        let report = sync_changes(&store, &mut session, &events, account, folder).await;
        assert_eq!(report.strategy, Strategy::Compare);
    }
    let before = stored_modseq(&store, folder);
    assert!(before.is_some());

    imap.mailbox().add_flag(INBOX, 1, "\\Seen").await;
    imap.mailbox().deliver(INBOX, raw(11)).await;
    {
        let mut session = connect(&faulty).await;
        let mut syncer = FolderSyncer::new(
            &store,
            &mut session,
            &events,
            account,
            SyncConfig::default(),
        );
        assert!(syncer.sync_changes(folder).await.is_err());
    }
    assert_eq!(
        faulty.received_commands().await.last().map(String::as_str),
        Some("UID FETCH")
    );
    // The flag change was committed, the new message was not, and the
    // stored HIGHESTMODSEQ still points before both.
    let state = store_state(&store, folder);
    assert!(state.iter().any(|r| r.uid == 1 && r.flags.seen));
    assert!(!state.iter().any(|r| r.uid == 11));
    assert_eq!(stored_modseq(&store, folder), before);

    // The next sync asks for the same changes again and completes.
    let mut session = connect(&imap).await;
    let report = sync_changes(&store, &mut session, &events, account, folder).await;
    assert_eq!((report.strategy, report.new), (Strategy::Qresync, 1));
    assert_eq!(store_state(&store, folder), server_state(&imap).await);
    assert_eq!(
        stored_modseq(&store, folder),
        imap.mailbox()
            .highest_modseq(INBOX)
            .await
            .and_then(|m| i64::try_from(m).ok())
    );
}

#[tokio::test]
async fn a_qresync_sync_without_changes_sends_one_select_and_no_fetch() {
    let imap = fake(200, None, &[]).await;
    let (store, account, folder) = setup();
    let events = Events::default();
    let mut session = connect(&imap).await;
    synced(&store, &mut session, &events, account, folder).await;

    let start = imap.received_commands().await.len();
    let report = sync_changes(&store, &mut session, &events, account, folder).await;
    assert_eq!(report.strategy, Strategy::Qresync);
    let first: Vec<String> = imap.received_commands().await.split_off(start);
    assert_eq!(first, ["ENABLE", "SELECT"]);

    // QRESYNC stays enabled for the session.
    let start = imap.received_commands().await.len();
    let report = sync_changes(&store, &mut session, &events, account, folder).await;
    assert_eq!(
        report,
        SyncReport {
            strategy: Strategy::Qresync,
            new: 0,
            changed: 0
        }
    );
    let second: Vec<String> = imap.received_commands().await.split_off(start);
    assert_eq!(second, ["SELECT"]);
}

#[tokio::test]
async fn condstore_without_changes_skips_the_flag_fetch() {
    let imap = fake(20, Some(Quirk::NoQresync), &[]).await;
    let (store, account, folder) = setup();
    let events = Events::default();
    let mut session = connect(&imap).await;
    synced(&store, &mut session, &events, account, folder).await;

    let start = imap.received_commands().await.len();
    let report = sync_changes(&store, &mut session, &events, account, folder).await;
    assert_eq!(report.strategy, Strategy::Condstore);
    let commands: Vec<String> = imap.received_commands().await.split_off(start);
    assert_eq!(commands, ["SELECT", "UID SEARCH"]);
}

#[tokio::test]
async fn a_flags_line_over_the_line_cap_does_not_stop_the_folder_syncing() {
    // #1795: a server's `* FLAGS` line of about 96 KiB failed every SELECT
    // with `LineTooLong`, and the fallback sent the same SELECT, so the
    // folder never synced. Each strategy selects the folder.
    for (quirk, strategy) in STRATEGIES {
        let mut builder = FakeImap::builder()
            .user(USER, PASSWORD)
            .folder(INBOX, raws(10))
            .quirk(Quirk::HugeFlagsLine);
        if let Some(quirk) = quirk {
            builder = builder.quirk(quirk);
        }
        let imap = builder.start().await.expect("fake imap starts");
        let (store, account, folder) = setup();
        let events = Events::default();
        let mut session = connect(&imap).await;
        synced(&store, &mut session, &events, account, folder).await;
        imap.mailbox().add_flag(INBOX, 2, "\\Seen").await;
        let report = sync_changes(&store, &mut session, &events, account, folder).await;
        assert_eq!(report.strategy, strategy);
        assert_eq!(store_state(&store, folder), server_state(&imap).await);
        assert!(!session.is_poisoned());
    }
}

#[tokio::test]
async fn nomodseq_falls_back_to_comparing_and_forgets_the_modseq() {
    let imap = fake(10, None, &[]).await;
    let (store, account, folder) = setup();
    let events = Events::default();
    let mut session = connect(&imap).await;
    synced(&store, &mut session, &events, account, folder).await;

    imap.mailbox().set_nomodseq(INBOX, true).await;
    imap.mailbox().add_flag(INBOX, 2, "\\Answered").await;
    imap.mailbox().expunge(INBOX, 3).await;
    let report = sync_changes(&store, &mut session, &events, account, folder).await;

    assert_eq!(report.strategy, Strategy::Compare);
    assert_eq!(store_state(&store, folder), server_state(&imap).await);
    assert_eq!(stored_modseq(&store, folder), None);
}

#[tokio::test]
async fn a_reset_highestmodseq_falls_back_to_comparing() {
    for quirk in [None, Some(Quirk::NoQresync)] {
        let imap = fake(10, quirk, &[]).await;
        let (store, account, folder) = setup();
        let events = Events::default();
        let mut session = connect(&imap).await;
        synced(&store, &mut session, &events, account, folder).await;

        // The server loses its mod-sequences, then a flag changes and a
        // message goes: HIGHESTMODSEQ is now lower than the stored one.
        imap.mailbox().reset_modseq(INBOX).await;
        imap.mailbox().add_flag(INBOX, 2, "\\Seen").await;
        imap.mailbox().expunge(INBOX, 4).await;
        let report = sync_changes(&store, &mut session, &events, account, folder).await;

        assert_eq!(report.strategy, Strategy::Compare, "{quirk:?}");
        assert_eq!(store_state(&store, folder), server_state(&imap).await);
        // The new, lower HIGHESTMODSEQ is the one to use from now on.
        assert_eq!(
            stored_modseq(&store, folder),
            imap.mailbox()
                .highest_modseq(INBOX)
                .await
                .and_then(|m| i64::try_from(m).ok())
        );
    }
}

#[tokio::test]
async fn a_folder_never_synced_gets_a_first_sync() {
    let imap = fake(5, None, &[]).await;
    let (store, account, folder) = setup();
    let events = Events::default();
    let mut session = connect(&imap).await;
    let report = sync_changes(&store, &mut session, &events, account, folder).await;
    assert_eq!((report.strategy, report.new), (Strategy::Initial, 5));
    assert_eq!(store.list_uids(folder).expect("uids"), [1, 2, 3, 4, 5]);
}

/// A change another client makes on the server. Indexes pick a message
/// among those that exist at the time, modulo their number.
#[derive(Debug, Clone)]
enum Op {
    Deliver,
    Flag(usize, usize),
    Unflag(usize, usize),
    Expunge(usize),
}

const FLAGS: [&str; 4] = ["\\Seen", "\\Flagged", "\\Answered", "$Label"];

fn op() -> impl proptest::strategy::Strategy<Value = Op> {
    prop_oneof![
        Just(Op::Deliver),
        (any::<usize>(), 0..FLAGS.len()).prop_map(|(i, f)| Op::Flag(i, f)),
        (any::<usize>(), 0..FLAGS.len()).prop_map(|(i, f)| Op::Unflag(i, f)),
        any::<usize>().prop_map(Op::Expunge),
    ]
}

async fn apply_op(imap: &FakeImap, op: &Op, next: &mut usize) {
    let mailbox = imap.mailbox();
    let uids: Vec<u32> = mailbox
        .messages(INBOX)
        .await
        .iter()
        .map(|m| m.uid)
        .collect();
    let pick = |i: usize| uids.get(i.checked_rem(uids.len())?).copied();
    match op {
        Op::Deliver => {
            *next += 1;
            mailbox.deliver(INBOX, raw(*next)).await;
        }
        Op::Flag(i, f) => {
            if let Some(uid) = pick(*i) {
                mailbox.add_flag(INBOX, uid, FLAGS[*f]).await;
            }
        }
        Op::Unflag(i, f) => {
            if let Some(uid) = pick(*i) {
                mailbox.remove_flag(INBOX, uid, FLAGS[*f]).await;
            }
        }
        Op::Expunge(i) => {
            if let Some(uid) = pick(*i) {
                mailbox.expunge(INBOX, uid).await;
            }
        }
    }
}

/// Runs the rounds of changes against one strategy and returns the final
/// store state, after checking it matches the server after every round.
async fn run_strategy(quirk: Option<Quirk>, rounds: &[Vec<Op>]) -> Vec<RemoteFlags> {
    const START: usize = 6;
    let imap = fake(START, quirk, &[]).await;
    let (store, account, folder) = setup();
    let events = Events::default();
    let mut session = connect_within(&imap, PROPERTY_COMMAND_TIMEOUT).await;
    synced(&store, &mut session, &events, account, folder).await;
    let mut next = START;
    for ops in rounds {
        for op in ops {
            apply_op(&imap, op, &mut next).await;
        }
        sync_changes(&store, &mut session, &events, account, folder).await;
        assert_eq!(
            store_state(&store, folder),
            server_state(&imap).await,
            "{quirk:?} after {ops:?}"
        );
    }
    store_state(&store, folder)
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 8,
        max_shrink_time: max_shrink_time(),
        ..ProptestConfig::default()
    })]

    #[test]
    fn every_strategy_leaves_the_store_matching_the_server(
        rounds in prop::collection::vec(prop::collection::vec(op(), 0..8), 1..4)
    ) {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .expect("runtime");
        let finals: Vec<Vec<RemoteFlags>> = runtime.block_on(async {
            let mut finals = Vec::new();
            for (quirk, _) in STRATEGIES {
                finals.push(run_strategy(quirk, &rounds).await);
            }
            finals
        });
        // The same changes give the same store, whatever the strategy.
        prop_assert!(finals.windows(2).all(|w| w[0] == w[1]));
    }
}

/// A pull-to-refresh: `sync_folder`, as the apps call it (#612).
async fn refresh(
    store: &Store,
    session: &mut Session,
    events: &Events,
    account: AccountId,
    folder: FolderId,
) -> usize {
    FolderSyncer::new(store, session, events, account, SyncConfig::default())
        .sync_folder(folder)
        .await
        .expect("refreshes")
}

/// #612: a refresh picks up a message moved away or deleted elsewhere and
/// flags changed elsewhere, with each strategy, and new mail in the same
/// refresh. Before, it only fetched new mail, so the moved message stayed
/// in the list until the app restarted.
#[tokio::test]
async fn a_refresh_picks_up_moves_and_flag_changes_with_each_strategy() {
    for (quirk, _) in STRATEGIES {
        let imap = fake(10, quirk, &[]).await;
        let mailbox = imap.mailbox();
        let (store, account, folder) = setup();
        let events = Events::default();
        let mut session = connect(&imap).await;
        synced(&store, &mut session, &events, account, folder).await;

        // Another device moves one away (gone from the Inbox), flags one and
        // reads one; and one arrives.
        mailbox.expunge(INBOX, 4).await;
        mailbox.add_flag(INBOX, 2, "\\Flagged").await;
        mailbox.add_flag(INBOX, 3, "\\Seen").await;
        mailbox.deliver(INBOX, raw(11)).await;
        let before = events.all().len();

        let new = refresh(&store, &mut session, &events, account, folder).await;
        assert_eq!(new, 1, "the new message is counted, {quirk:?}");
        assert_eq!(
            store_state(&store, folder),
            server_state(&imap).await,
            "the store matches the server, {quirk:?}"
        );
        assert!(
            !store.list_uids(folder).expect("uids").contains(&4),
            "{quirk:?}"
        );
        assert!(
            events.all().iter().skip(before).any(
                |e| matches!(e, CoreEvent::MessagesChanged { folder_id } if *folder_id == folder)
            ),
            "the list is told, {quirk:?}"
        );
    }
}

/// #612, tricky input 1: the only stored message moves away. The folder ends
/// up empty, and the next refresh doesn't bring the message back.
#[tokio::test]
async fn a_refresh_after_the_only_message_moved_leaves_the_folder_empty() {
    for (quirk, _) in STRATEGIES {
        let imap = fake(1, quirk, &[]).await;
        let (store, account, folder) = setup();
        let events = Events::default();
        let mut session = connect(&imap).await;
        synced(&store, &mut session, &events, account, folder).await;

        imap.mailbox().expunge(INBOX, 1).await;
        assert_eq!(
            refresh(&store, &mut session, &events, account, folder).await,
            0
        );
        assert!(
            store.list_uids(folder).expect("uids").is_empty(),
            "{quirk:?}"
        );
        assert_eq!(
            refresh(&store, &mut session, &events, account, folder).await,
            0
        );
        assert!(
            store.list_uids(folder).expect("uids").is_empty(),
            "{quirk:?}"
        );
    }
}

/// #612, tricky input 3: a UIDVALIDITY change between two refreshes resets
/// the folder, as before.
#[tokio::test]
async fn a_refresh_resets_a_renumbered_folder() {
    for (quirk, _) in STRATEGIES {
        let imap = fake(10, quirk, &[]).await;
        let (store, account, folder) = setup();
        let events = Events::default();
        let mut session = connect(&imap).await;
        synced(&store, &mut session, &events, account, folder).await;

        imap.mailbox().set_uidvalidity(2);
        imap.mailbox().replace_folder(INBOX, raws(3)).await;
        assert_eq!(
            refresh(&store, &mut session, &events, account, folder).await,
            3
        );
        assert_eq!(
            store.list_uids(folder).expect("uids"),
            [1, 2, 3],
            "{quirk:?}"
        );
        let row = store.get_folder(folder).expect("folder").expect("exists");
        assert_eq!(row.details.uidvalidity, Some(2), "{quirk:?}");
    }
}

/// #612: a refresh costs at most one command more than `sync_changes`
/// alone (the windowed `UID SEARCH` that fills the newest window, as every
/// refresh sent before), for a small folder and a large one, with each
/// strategy.
#[tokio::test]
async fn a_refresh_sends_at_most_one_command_more_than_sync_changes() {
    for count in [10, 300] {
        for (quirk, strategy) in STRATEGIES {
            let imap = fake(count, quirk, &[]).await;
            let (store, account, folder) = setup();
            let events = Events::default();
            let mut session = connect(&imap).await;
            synced(&store, &mut session, &events, account, folder).await;

            imap.mailbox().add_flag(INBOX, 2, "\\Seen").await;
            let before = imap.received_commands().await.len();
            let report = sync_changes(&store, &mut session, &events, account, folder).await;
            assert_eq!(report.strategy, strategy, "{count} {quirk:?}");
            let by_sync_changes = imap.received_commands().await.len() - before;

            imap.mailbox().add_flag(INBOX, 3, "\\Seen").await;
            let before = imap.received_commands().await.len();
            refresh(&store, &mut session, &events, account, folder).await;
            let by_refresh = imap.received_commands().await.len() - before;
            assert!(
                by_refresh <= by_sync_changes + 1,
                "{by_refresh} > {by_sync_changes} + 1: {count} {quirk:?}"
            );
        }
    }
}

/// #612 review: deletions elsewhere shrink a large folder's stored window,
/// and the refresh fills it back to `initial_count`, with each strategy
/// (QRESYNC included: it needs the selection that `select_qresync` now
/// records).
#[tokio::test]
async fn a_refresh_fills_the_newest_window_back_after_deletions() {
    for (quirk, strategy) in STRATEGIES {
        let imap = fake(300, quirk, &[]).await;
        let (store, account, folder) = setup();
        let events = Events::default();
        let mut session = connect(&imap).await;
        synced(&store, &mut session, &events, account, folder).await;
        let window = SyncConfig::default().initial_count;
        assert_eq!(store.list_uids(folder).expect("uids").len(), window);
        // The modseq is stored, so the strategy under test really runs.
        imap.mailbox().add_flag(INBOX, 290, "\\Seen").await;
        let report = sync_changes(&store, &mut session, &events, account, folder).await;
        assert_eq!(report.strategy, strategy, "{quirk:?}");

        imap.mailbox().expunge(INBOX, 299).await;
        imap.mailbox().expunge(INBOX, 298).await;
        let new = refresh(&store, &mut session, &events, account, folder).await;
        assert_eq!(new, 2, "two older ones fill the window, {quirk:?}");
        let uids = store.list_uids(folder).expect("uids");
        assert_eq!(uids.len(), window, "{quirk:?}");
        assert!(uids.contains(&99) && uids.contains(&100), "{quirk:?}");
    }
}

/// #612 review: a message missing below the highest stored UID (its
/// headers couldn't be read last time) is fetched by the next refresh, even
/// when the folder already holds `initial_count` or more.
#[tokio::test]
async fn a_refresh_fills_a_hole_below_the_newest_stored_message() {
    for (quirk, _) in STRATEGIES {
        let imap = fake(300, quirk, &[]).await;
        let (store, account, folder) = setup();
        let events = Events::default();
        let mut session = connect(&imap).await;
        synced(&store, &mut session, &events, account, folder).await;
        for n in 301..=303 {
            imap.mailbox().deliver(INBOX, raw(n)).await;
        }
        refresh(&store, &mut session, &events, account, folder).await;
        // Stands in for a message skipped for unreadable headers.
        store
            .apply_remote_changes(folder, &[250], &[])
            .expect("remove one");
        assert!(
            store.list_uids(folder).expect("uids").len() >= SyncConfig::default().initial_count
        );

        let new = refresh(&store, &mut session, &events, account, folder).await;
        assert_eq!(new, 1, "{quirk:?}");
        assert!(
            store.list_uids(folder).expect("uids").contains(&250),
            "{quirk:?}"
        );
    }
}

/// #612 review: without CONDSTORE, a refresh reads the flags of a big
/// folder in windows of `SEARCH_WINDOW` stored UIDs, never one over-long
/// answer (as #282 did for `UID SEARCH`).
#[tokio::test]
async fn the_compare_reads_a_big_folders_flags_in_windows() {
    let count = 4200;
    let imap = fake(count, Some(Quirk::NoCondstore), &[]).await;
    let (store, account, folder) = setup();
    let events = Events::default();
    let mut session = connect(&imap).await;
    let all = SyncConfig {
        initial_count: count,
        ..SyncConfig::default()
    };
    FolderSyncer::new(&store, &mut session, &events, account, all)
        .sync_folder(folder)
        .await
        .expect("first sync");
    assert_eq!(store.list_uids(folder).expect("uids").len(), count);

    imap.mailbox().add_flag(INBOX, 7, "\\Flagged").await;
    let before = imap.received_commands().await.len();
    let report = sync_changes(&store, &mut session, &events, account, folder).await;
    assert_eq!(report.strategy, Strategy::Compare);
    let fetches = imap
        .received_commands()
        .await
        .iter()
        .skip(before)
        .filter(|c| *c == "UID FETCH")
        .count();
    assert_eq!(fetches, 2, "4200 stored UIDs in windows of 4096");
    assert_eq!(store_state(&store, folder), server_state(&imap).await);
}

/// The flags sets (`UID FETCH <set> (UID FLAGS)`) `imap` received, in order.
async fn flags_fetch_sets(imap: &FakeImap) -> Vec<String> {
    // Both lists gain one entry for each UID FETCH, so they line up; a plain
    // FETCH (by sequence number) adds an item but no set, so count only UID ones.
    let commands = imap.received_commands().await;
    let mut items = imap.received_fetch_items().await.into_iter();
    let mut sets = imap.received_uid_fetch_sets().await.into_iter();
    let mut out = Vec::new();
    for command in commands {
        match command.as_str() {
            "FETCH" => {
                items.next();
            }
            "UID FETCH" => {
                let (item, set) = (items.next(), sets.next());
                if item.as_deref() == Some("(UID FLAGS)") {
                    out.extend(set);
                }
            }
            _ => {}
        }
    }
    out
}

/// #2683: a folder whose stored UIDs are 5 and 3,000,000..=3,001,000 (an old
/// message kept beside the newest mail) is compared with commands naming
/// only stored UIDs. Before, one `UID FETCH 5:3001000` asked about every UID
/// in the gap; a server answering it with more than the response cap failed
/// the compare on every run, so the folder never synced again.
#[tokio::test]
async fn a_sparse_folders_compare_names_only_stored_uids() {
    let imap = fake(5, Some(Quirk::NoCondstore), &[]).await;
    let (store, account, folder) = setup();
    let events = Events::default();
    let mut session = connect(&imap).await;
    let all = || SyncConfig {
        initial_count: 2000,
        ..SyncConfig::default()
    };
    FolderSyncer::new(&store, &mut session, &events, account, all())
        .sync_folder(folder)
        .await
        .expect("first sync");
    for uid in 1..=4 {
        imap.mailbox().expunge(INBOX, uid).await;
    }
    imap.mailbox().set_uidnext(INBOX, 3_000_000).await;
    for n in 0..1001 {
        imap.mailbox().deliver(INBOX, raw(10 + n)).await;
    }
    FolderSyncer::new(&store, &mut session, &events, account, all())
        .sync_changes(folder)
        .await
        .expect("takes the new mail");
    let stored: Vec<u32> = std::iter::once(5).chain(3_000_000..=3_001_000).collect();
    assert_eq!(store.list_uids(folder).expect("uids"), stored);

    // A server that would flood the old range command past the response cap,
    // and that answers about a gap UID it was never asked for.
    imap.mailbox().add_flag(INBOX, 5, FLAGGED).await;
    imap.mailbox().add_flag(INBOX, 3_000_500, FLAGGED).await;
    imap.mailbox()
        .replace_flags_line_once(
            5,
            "* 1 FETCH (UID 5 FLAGS (\\Flagged))\r\n* 2 FETCH (UID 1000 FLAGS (\\Seen))",
        )
        .await;
    // Spaces around it, so a search window such as `2996905:3001000` doesn't match.
    let flood = flooding(&imap, " 5:3001000 ", MAX_COMMAND_RESPONSES + 1, 0, &[]).await;
    let mut flooded = connect_flooded(&flood).await;
    let report = FolderSyncer::new(&store, &mut flooded, &events, account, all())
        .sync_changes(folder)
        .await
        .expect("the compare finishes");
    assert_eq!(report.strategy, Strategy::Compare);
    assert_eq!(report.changed, 2);
    // Written by hand from the stored UIDs above (RFC 9051 §9 sequence-set).
    assert_eq!(flags_fetch_sets(&flood).await, ["5,3000000:3001000"]);
    assert_eq!(store_state(&store, folder), server_state(&imap).await);
    assert!(!store.list_uids(folder).expect("uids").contains(&1000));

    // The state was saved: the next sync runs as usual and takes new mail.
    imap.mailbox().deliver(INBOX, raw(5000)).await;
    let next = FolderSyncer::new(&store, &mut flooded, &events, account, all())
        .sync_changes(folder)
        .await
        .expect("syncs again");
    assert_eq!(next.new, 1);
    assert_eq!(store_state(&store, folder), server_state(&imap).await);
}

/// #2683: alternate stored UIDs, the worst case for the command line, are
/// read in several commands of at most `UID_SET_BYTES` bytes each, and the
/// compare still covers every stored UID.
#[tokio::test]
async fn the_compare_of_alternate_uids_keeps_each_command_short() {
    let count = 8192;
    let imap = fake(count, Some(Quirk::NoCondstore), &[]).await;
    let (store, account, folder) = setup();
    let events = Events::default();
    let mut session = connect(&imap).await;
    let all = SyncConfig {
        initial_count: count,
        ..SyncConfig::default()
    };
    FolderSyncer::new(&store, &mut session, &events, account, all)
        .sync_folder(folder)
        .await
        .expect("first sync");
    // Every second message is stored: 4096 runs of one UID.
    let even: Vec<u32> = (1..=8192).filter(|uid| uid % 2 == 0).collect();
    store
        .apply_remote_changes(folder, &even, &[])
        .expect("drop the even ones");
    let odd: Vec<u32> = (1..=8191).step_by(2).collect();
    assert_eq!(store.list_uids(folder).expect("uids"), odd);

    imap.mailbox().add_flag(INBOX, 8191, FLAGGED).await;
    imap.mailbox().expunge(INBOX, 4001).await;
    let before = flags_fetch_sets(&imap).await.len();
    let report = sync_changes(&store, &mut session, &events, account, folder).await;
    assert_eq!(report.strategy, Strategy::Compare);
    let sets: Vec<String> = flags_fetch_sets(&imap)
        .await
        .into_iter()
        .skip(before)
        .collect();
    // 19,924 bytes of set text (worked out in mailcrane-imap's
    // `uid_run_sets_keep_to_both_caps`): 1511, 1400 and 1185 UIDs.
    let sizes: Vec<usize> = sets.iter().map(|s| s.split(',').count()).collect();
    assert_eq!(sizes, [1511, 1400, 1185]);
    for set in &sets {
        assert!(set.len() <= mailcrane_imap::UID_SET_BYTES);
        assert!(!set.contains(':'), "no two stored UIDs are consecutive");
    }
    assert!(sets.first().is_some_and(|s| s.starts_with("1,3,5,")));
    assert!(sets.last().is_some_and(|s| s.ends_with(",8189,8191")));
    let expected: Vec<u32> = odd.iter().copied().filter(|&uid| uid != 4001).collect();
    assert_eq!(store.list_uids(folder).expect("uids"), expected);
    let flagged = store_state(&store, folder)
        .into_iter()
        .find(|r| r.uid == 8191)
        .expect("8191 stored");
    assert_eq!(
        flagged,
        server_state(&imap)
            .await
            .into_iter()
            .find(|r| r.uid == 8191)
            .expect("8191 on the server")
    );
}

/// #2683: the second guard keeps only replies about stored UIDs, so a stray
/// reply for a gap UID gives no row and owes no re-read; a skip without a UID
/// stays, since it could be any message.
#[test]
fn only_replies_about_stored_uids_reach_the_store() {
    let update = |uid| mailcrane_imap::FlagUpdate {
        uid,
        flags: vec![FLAGGED.to_owned()],
        modseq: None,
    };
    let fetched = mailcrane_imap::FetchedFlags {
        updates: vec![update(5), update(1000), update(3_000_000)],
        skipped: vec![Some(6), Some(3_000_001), None],
    };
    let kept = super::only_stored(fetched, &[3_000_001, 5, 3_000_000]);
    let uids: Vec<u32> = kept.updates.iter().map(|u| u.uid).collect();
    assert_eq!(uids, [5, 3_000_000]);
    assert_eq!(kept.skipped, [Some(3_000_001), None]);
    let rows: Vec<u32> = super::to_rows(&kept, u32::MAX)
        .iter()
        .map(|r| r.uid)
        .collect();
    assert_eq!(rows, [5, 3_000_000]);
}

/// #2683: one window failing fails the whole compare before anything is
/// applied: no deletion and no flag change from the windows read before it.
#[tokio::test]
async fn a_failed_flags_window_applies_nothing() {
    let count = 4200;
    let imap = fake(count, Some(Quirk::NoCondstore), &[]).await;
    let (store, account, folder) = setup();
    let events = Events::default();
    let mut session = connect(&imap).await;
    let all = || SyncConfig {
        initial_count: count,
        ..SyncConfig::default()
    };
    FolderSyncer::new(&store, &mut session, &events, account, all())
        .sync_folder(folder)
        .await
        .expect("first sync");
    let before = store_state(&store, folder);
    imap.mailbox().expunge(INBOX, 3).await;
    imap.mailbox().add_flag(INBOX, 7, FLAGGED).await;

    let flood = flooding(&imap, "4097:4200", MAX_COMMAND_RESPONSES + 1, 0, &[]).await;
    let mut flooded = connect_flooded(&flood).await;
    let failed = FolderSyncer::new(&store, &mut flooded, &events, account, all())
        .sync_changes(folder)
        .await;
    assert!(
        matches!(failed, Err(SyncError::Imap(ImapError::ResponseTooLarge))),
        "{failed:?}"
    );
    assert_eq!(flags_fetch_sets(&flood).await, ["1:4096", "4097:4200"]);
    assert_eq!(store_state(&store, folder), before);
}

/// #1497 review: the CONDSTORE `CHANGEDSINCE` fetch is windowed too, so a
/// bulk change over a big folder never comes back as one answer past the
/// per-command item cap.
#[tokio::test]
async fn condstore_reads_a_big_folders_changes_in_windows() {
    let count = 4200;
    let imap = fake(count, Some(Quirk::NoQresync), &[]).await;
    let (store, account, folder) = setup();
    let events = Events::default();
    let mut session = connect(&imap).await;
    let all = SyncConfig {
        initial_count: count,
        ..SyncConfig::default()
    };
    let mut syncer = FolderSyncer::new(&store, &mut session, &events, account, all);
    syncer.sync_folder(folder).await.expect("first sync");
    // The first refresh compares and stores the mod-sequence (as `synced`).
    let settled = syncer.sync_changes(folder).await.expect("settles");
    assert_eq!(settled.strategy, Strategy::Compare);
    assert_eq!(store.list_uids(folder).expect("uids").len(), count);

    imap.mailbox().add_flag(INBOX, 7, "\\Flagged").await;
    imap.mailbox().add_flag(INBOX, 4150, "\\Flagged").await;
    let before = imap.received_commands().await.len();
    let report = sync_changes(&store, &mut session, &events, account, folder).await;
    assert_eq!(report.strategy, Strategy::Condstore);
    assert_eq!(report.changed, 2, "one change in each window");
    let fetches = imap
        .received_commands()
        .await
        .iter()
        .skip(before)
        .filter(|c| *c == "UID FETCH")
        .count();
    assert_eq!(fetches, 2, "4200 stored UIDs in windows of 4096");
    assert_eq!(store_state(&store, folder), server_state(&imap).await);
}

/// Each strategy, and a CONDSTORE server whose `SELECT` answers `NOMODSEQ`
/// once (so the compare runs with a modseq stored): (quirk, NOMODSEQ once).
const HELD_CASES: [(Option<Quirk>, bool); 4] = [
    (None, false),
    (Some(Quirk::NoQresync), false),
    (Some(Quirk::NoCondstore), false),
    (Some(Quirk::NoQresync), true),
];

const ACTION_NOW: i64 = 1_800_000_000;

fn message_id(store: &Store, folder: FolderId, uid: u32) -> mailcrane_store::MessageId {
    store
        .list_messages(folder, 10_000, 0)
        .expect("messages")
        .into_iter()
        .find(|m| m.details.uid == uid)
        .map(|m| m.id)
        .expect("stored")
}

/// #632: a flag changed on the server while a local action on that message
/// is queued is held back (the local state wins), the modseq doesn't move
/// past it however many syncs run, and once the action is undone (or sent),
/// the next sync stores the server's flags, with every strategy.
#[tokio::test]
async fn a_held_back_flag_change_is_applied_once_the_queued_action_is_gone() {
    for (quirk, nomodseq) in HELD_CASES {
        for undo_it in [true, false] {
            let imap = fake(5, quirk, &[]).await;
            let mailbox = imap.mailbox();
            let (store, account, folder) = setup();
            let events = Events::default();
            let mut session = connect(&imap).await;
            synced(&store, &mut session, &events, account, folder).await;
            let before = stored_modseq(&store, folder);

            // Read here (queued, inside the Undo window), flagged elsewhere;
            // another message flagged elsewhere too, with nothing queued.
            let id = message_id(&store, folder, 2);
            crate::actions::apply_action(
                &store,
                &[id],
                crate::actions::Action::MarkRead,
                ACTION_NOW,
                &events,
            )
            .expect("applies");
            mailbox.add_flag(INBOX, 2, "\\Flagged").await;
            mailbox.add_flag(INBOX, 4, "\\Flagged").await;
            if nomodseq {
                mailbox.set_nomodseq(INBOX, true).await;
            }
            for round in 0..3 {
                sync_changes(&store, &mut session, &events, account, folder).await;
                if nomodseq && round == 0 {
                    mailbox.set_nomodseq(INBOX, false).await;
                }
                let row = store_state(&store, folder);
                let two = row.iter().find(|r| r.uid == 2).expect("uid 2");
                assert!(
                    two.flags.seen && !two.flags.flagged,
                    "held, {quirk:?} {nomodseq}"
                );
                let four = row.iter().find(|r| r.uid == 4).expect("uid 4");
                assert!(
                    four.flags.flagged,
                    "the free one applies, {quirk:?} {nomodseq}"
                );
                // #971: the cursor no longer waits for the held change, which is owed a
                // re-read instead. It follows the server (none after a NOMODSEQ compare) and
                // is never one the server hasn't vouched for (#659 review).
                let saved = stored_modseq(&store, folder);
                let server = mailbox
                    .highest_modseq(INBOX)
                    .await
                    .and_then(|m| i64::try_from(m).ok());
                // None only from a compare (NOMODSEQ, or a server without CONDSTORE, which
                // reports no HIGHESTMODSEQ; #1052 review): a cursor dropped to NULL otherwise
                // would force a full compare on every sync.
                assert!(
                    saved == server
                        || ((nomodseq || quirk == Some(Quirk::NoCondstore)) && saved.is_none()),
                    "the modseq follows the server, {quirk:?} {nomodseq} round {round}: {saved:?} vs {server:?}"
                );
                assert!(
                    saved.is_none() || saved != before || before == server,
                    "it moved on, {quirk:?} {nomodseq} round {round}"
                );
                assert!(
                    store.owes_flags(id).expect("owed"),
                    "the held message is owed, {quirk:?} {nomodseq} round {round}"
                );
            }

            if undo_it {
                assert!(crate::actions::undo(&store, id, &events).expect("undo"));
            } else {
                crate::actions::replay(&store, &mut session, &events, account, ACTION_NOW)
                    .await
                    .expect("replay");
            }
            sync_changes(&store, &mut session, &events, account, folder).await;
            assert_eq!(
                store_state(&store, folder),
                server_state(&imap).await,
                "{quirk:?} {nomodseq} undo={undo_it}"
            );
        }
    }
}

/// #632, tricky input 1: the held message is also expunged on the server.
/// The expunge applies, and a QRESYNC `VANISHED` for it again later is
/// harmless.
/// #659 review: the server's HIGHESTMODSEQ goes back while an action is
/// queued. The compare holds the change back but never saves a modseq above
/// the server's, which would make `CHANGEDSINCE` skip everything until the
/// server got there; once the action is gone, the change arrives.
#[tokio::test]
async fn a_held_back_change_after_a_modseq_reset_never_saves_a_modseq_above_the_server() {
    for quirk in [None, Some(Quirk::NoQresync)] {
        let imap = fake(10, quirk, &[]).await;
        let mailbox = imap.mailbox();
        let (store, account, folder) = setup();
        let events = Events::default();
        let mut session = connect(&imap).await;
        synced(&store, &mut session, &events, account, folder).await;
        let id = message_id(&store, folder, 2);
        crate::actions::apply_action(
            &store,
            &[id],
            crate::actions::Action::MarkRead,
            ACTION_NOW,
            &events,
        )
        .expect("applies");
        mailbox.reset_modseq(INBOX).await;
        mailbox.add_flag(INBOX, 2, "\\Flagged").await;
        let report = sync_changes(&store, &mut session, &events, account, folder).await;
        assert_eq!(report.strategy, Strategy::Compare, "{quirk:?}");
        let server = mailbox
            .highest_modseq(INBOX)
            .await
            .and_then(|m| i64::try_from(m).ok());
        let saved = stored_modseq(&store, folder);
        assert!(
            saved.is_none() || saved <= server,
            "saved {saved:?}, server at {server:?}, {quirk:?}"
        );
        let two = store_state(&store, folder)
            .into_iter()
            .find(|r| r.uid == 2)
            .expect("uid 2");
        assert!(two.flags.seen && !two.flags.flagged, "held, {quirk:?}");

        assert!(crate::actions::undo(&store, id, &events).expect("undo"));
        sync_changes(&store, &mut session, &events, account, folder).await;
        assert_eq!(
            store_state(&store, folder),
            server_state(&imap).await,
            "{quirk:?}"
        );
    }
}

#[tokio::test]
async fn a_held_back_message_expunged_elsewhere_is_removed() {
    for (quirk, _) in STRATEGIES {
        let imap = fake(5, quirk, &[]).await;
        let mailbox = imap.mailbox();
        let (store, account, folder) = setup();
        let events = Events::default();
        let mut session = connect(&imap).await;
        synced(&store, &mut session, &events, account, folder).await;
        let id = message_id(&store, folder, 3);
        crate::actions::apply_action(
            &store,
            &[id],
            crate::actions::Action::Flag,
            ACTION_NOW,
            &events,
        )
        .expect("applies");
        mailbox.add_flag(INBOX, 3, "\\Seen").await;
        mailbox.add_flag(INBOX, 1, "\\Seen").await;
        sync_changes(&store, &mut session, &events, account, folder).await;
        mailbox.expunge(INBOX, 3).await;
        for _ in 0..2 {
            sync_changes(&store, &mut session, &events, account, folder).await;
            assert!(
                !store.list_uids(folder).expect("uids").contains(&3),
                "{quirk:?}"
            );
        }
    }
}

/// #659 oracle (CI's JMAP case, on IMAP): read elsewhere, then marked read
/// here (queued), a sync, then the mark-read is undone. The server's read
/// agreed with the row, but the Undo put the row back to unread, so the
/// modseq mustn't have moved past the change.
#[tokio::test]
async fn an_agreeing_change_is_still_asked_for_again_after_an_undo() {
    for (quirk, _) in STRATEGIES {
        let imap = fake(5, quirk, &[]).await;
        let (store, account, folder) = setup();
        let events = Events::default();
        let mut session = connect(&imap).await;
        synced(&store, &mut session, &events, account, folder).await;
        imap.mailbox().add_flag(INBOX, 2, "\\Seen").await;
        let id = message_id(&store, folder, 2);
        crate::actions::apply_action(
            &store,
            &[id],
            crate::actions::Action::MarkRead,
            ACTION_NOW,
            &events,
        )
        .expect("applies");
        sync_changes(&store, &mut session, &events, account, folder).await;
        assert!(crate::actions::undo(&store, id, &events).expect("undo"));
        sync_changes(&store, &mut session, &events, account, folder).await;
        assert_eq!(
            store_state(&store, folder),
            server_state(&imap).await,
            "{quirk:?}"
        );
    }
}

/// One step of the #659 oracle: local actions and their undo and replay,
/// interleaved with other clients' changes, syncs and a server that loses
/// its mod-sequences.
#[derive(Debug, Clone)]
enum Step {
    Remote(Op),
    Local(usize, usize),
    Undo,
    Replay,
    /// #655: Undo of the newest action lands while a replay runs, after this
    /// many yields: before the action is claimed, while it is being sent,
    /// or after.
    UndoDuringReplay(u8),
    Sync,
    ResetModseq,
    /// #971: the next FETCH response carrying this stored message's flags can't be read, with
    /// its UID kept (`true`) or left out (`false`); then a sync.
    Unreadable(usize, bool),
}

const LOCAL_ACTIONS: [crate::actions::Action; 4] = [
    crate::actions::Action::MarkRead,
    crate::actions::Action::MarkUnread,
    crate::actions::Action::Flag,
    crate::actions::Action::Unflag,
];

fn step() -> impl proptest::strategy::Strategy<Value = Step> {
    prop_oneof![
        3 => op().prop_map(Step::Remote),
        3 => (any::<usize>(), 0..LOCAL_ACTIONS.len()).prop_map(|(i, a)| Step::Local(i, a)),
        1 => Just(Step::Undo),
        2 => Just(Step::Replay),
        1 => (0u8..24).prop_map(Step::UndoDuringReplay),
        2 => Just(Step::Sync),
        1 => Just(Step::ResetModseq),
        1 => (any::<usize>(), any::<bool>()).prop_map(|(i, k)| Step::Unreadable(i, k)),
    ]
}

/// Runs `steps` with one strategy; then sends everything still queued, syncs
/// once more, and returns (store, server).
async fn run_held(quirk: Option<Quirk>, steps: &[Step]) -> (Vec<RemoteFlags>, Vec<RemoteFlags>) {
    const START: usize = 6;
    let imap = fake(START, quirk, &[]).await;
    let (store, account, folder) = setup();
    let events = Events::default();
    let mut session = connect_within(&imap, PROPERTY_COMMAND_TIMEOUT).await;
    synced(&store, &mut session, &events, account, folder).await;
    let mut next = START;
    let mut acted: Vec<mailcrane_store::MessageId> = Vec::new();
    for s in steps {
        match s {
            Step::Remote(op) => apply_op(&imap, op, &mut next).await,
            Step::Local(i, a) => {
                let uids = store.list_uids(folder).expect("uids");
                if let Some(uid) = uids.get(i.checked_rem(uids.len()).unwrap_or(0)).copied() {
                    let id = message_id(&store, folder, uid);
                    if crate::actions::apply_action(
                        &store,
                        &[id],
                        LOCAL_ACTIONS[*a],
                        ACTION_NOW,
                        &events,
                    )
                    .is_ok()
                    {
                        acted.push(id);
                    }
                }
            }
            Step::Undo => {
                if let Some(id) = acted.pop() {
                    let _ = crate::actions::undo(&store, id, &events);
                }
            }
            Step::Replay => {
                crate::actions::replay(&store, &mut session, &events, account, ACTION_NOW)
                    .await
                    .expect("replay");
            }
            Step::UndoDuringReplay(yields) => {
                let id = acted.pop();
                let replaying =
                    crate::actions::replay(&store, &mut session, &events, account, ACTION_NOW);
                let undoing = async {
                    for _ in 0..*yields {
                        tokio::task::yield_now().await;
                    }
                    if let Some(id) = id {
                        let _ = crate::actions::undo(&store, id, &events);
                    }
                };
                let (replayed, ()) = tokio::join!(replaying, undoing);
                replayed.expect("replay");
            }
            Step::Sync => {
                sync_changes(&store, &mut session, &events, account, folder).await;
            }
            // A reset the client can see: synced right before, and again while the server's
            // HIGHESTMODSEQ is still below the stored one. A change made between syncs and then
            // wiped by a reset that lands on the stored value can't be seen by any client
            // (RFC 7162 §3.1 relies on mod-sequences never going back), so it isn't generated.
            Step::Unreadable(i, keep_uid) => {
                let uids = store.list_uids(folder).expect("uids");
                if let Some(uid) = uids.get(i.checked_rem(uids.len()).unwrap_or(0)).copied() {
                    imap.mailbox().unreadable_flags_once(uid, *keep_uid).await;
                }
                sync_changes(&store, &mut session, &events, account, folder).await;
                // Only within this sync: a message that didn't change sent no response to spoil.
                imap.mailbox().disarm_unreadable().await;
            }
            Step::ResetModseq => {
                sync_changes(&store, &mut session, &events, account, folder).await;
                imap.mailbox().reset_modseq(INBOX).await;
                sync_changes(&store, &mut session, &events, account, folder).await;
            }
        }
    }
    for _ in 0..4 {
        if store.pending_ops(account).expect("ops").is_empty() {
            break;
        }
        crate::actions::replay(&store, &mut session, &events, account, ACTION_NOW)
            .await
            .expect("replay");
    }
    assert!(
        store.pending_ops(account).expect("ops").is_empty(),
        "{quirk:?}: still queued after replays"
    );
    sync_changes(&store, &mut session, &events, account, folder).await;
    // Nothing is queued any more, so every held change's debt is paid (#961): none left to fetch
    // again on every later sync.
    assert!(
        store.flags_owed_ready(folder).expect("owed").is_empty(),
        "{quirk:?}: flags still owed after the queue drained"
    );
    (store_state(&store, folder), server_state(&imap).await)
}

/// #961: the property test's minimal failing case, fixed. The server flags uid 4, the user marks it
/// read here (queued), a message arrives, the server marks uid 4 read too, and its mod-sequences
/// reset. The server's `\Flagged` must still reach the store, with every strategy.
#[tokio::test]
async fn a_flag_held_back_across_a_modseq_reset_is_not_lost() {
    let steps = [
        Step::ResetModseq,
        Step::Remote(Op::Flag(3, 1)),
        Step::Local(3, 0),
        Step::Remote(Op::Deliver),
        Step::Remote(Op::Flag(3, 0)),
        Step::ResetModseq,
    ];
    for (quirk, _) in STRATEGIES {
        let (store, server) = run_held(quirk, &steps).await;
        assert_eq!(store, server, "{quirk:?}");
    }
}

/// #971: an unreadable FETCH response for a stored message is owed a re-read, so a mod-sequence
/// reset landing on the stored value can't hide the change it carried. Before, the old modseq was
/// kept and the server was trusted to send the change again, which a reset prevents (RFC 7162
/// §3.1.2.1).
#[tokio::test]
async fn a_skipped_response_survives_a_modseq_reset() {
    for (quirk, strategy) in STRATEGIES {
        let imap = fake(5, quirk, &[]).await;
        let mailbox = imap.mailbox();
        let (store, account, folder) = setup();
        let events = Events::default();
        let mut session = connect(&imap).await;
        synced(&store, &mut session, &events, account, folder).await;
        // Mod-sequences start again at 1, and the sync follows them down.
        mailbox.reset_modseq(INBOX).await;
        sync_changes(&store, &mut session, &events, account, folder).await;
        mailbox.add_flag(INBOX, 2, "\\Flagged").await;
        mailbox.unreadable_flags_once(2, true).await;
        sync_changes(&store, &mut session, &events, account, folder).await;
        mailbox.reset_modseq(INBOX).await;
        sync_changes(&store, &mut session, &events, account, folder).await;
        assert_eq!(
            store_state(&store, folder),
            server_state(&imap).await,
            "{strategy:?}: the skipped change reached the store"
        );
        assert!(
            store.flags_owed_ready(folder).expect("owed").is_empty(),
            "{strategy:?}: paid"
        );
    }
}

/// #971, tricky input: a skipped message that is still owed (an action is queued on it) and then
/// expunged on the server. The debt goes with the message (`ON DELETE CASCADE`): nothing is
/// fetched for it again and again.
#[tokio::test]
async fn a_skipped_message_expunged_before_its_debt_is_paid_leaves_no_debt() {
    for (quirk, strategy) in STRATEGIES {
        let imap = fake(5, quirk, &[]).await;
        let mailbox = imap.mailbox();
        let (store, account, folder) = setup();
        let events = Events::default();
        let mut session = connect(&imap).await;
        synced(&store, &mut session, &events, account, folder).await;
        let id = message_id(&store, folder, 2);
        crate::actions::apply_action(
            &store,
            &[id],
            crate::actions::Action::MarkRead,
            ACTION_NOW,
            &events,
        )
        .expect("applies");
        mailbox.add_flag(INBOX, 2, FLAGGED).await;
        mailbox.unreadable_flags_once(2, true).await;
        sync_changes(&store, &mut session, &events, account, folder).await;
        mailbox.disarm_unreadable().await;
        assert!(
            store.owes_flags(id).expect("owed"),
            "{strategy:?}: owed while queued"
        );
        mailbox.expunge(INBOX, 2).await;
        assert!(crate::actions::undo(&store, id, &events).expect("undo"));
        sync_changes(&store, &mut session, &events, account, folder).await;
        assert!(
            !store.owes_flags(id).expect("owed"),
            "{strategy:?}: no debt left"
        );
        assert!(store.flags_owed_ready(folder).expect("ready").is_empty());
        assert_eq!(
            store_state(&store, folder),
            server_state(&imap).await,
            "{strategy:?}"
        );
    }
}

/// #971: a response without a UID could be any message, so nothing can be owed: QRESYNC and
/// CONDSTORE keep the old modseq and ask for the same changes again (#1052 review).
#[tokio::test]
async fn a_skip_without_a_uid_keeps_the_old_modseq_and_asks_again() {
    for (quirk, strategy) in &STRATEGIES[..2] {
        let imap = fake(5, *quirk, &[]).await;
        let mailbox = imap.mailbox();
        let (store, account, folder) = setup();
        let events = Events::default();
        let mut session = connect(&imap).await;
        synced(&store, &mut session, &events, account, folder).await;
        mailbox.add_flag(INBOX, 2, "\\Flagged").await;
        mailbox.unreadable_flags_once(2, false).await;
        let before = stored_modseq(&store, folder);
        let report = sync_changes(&store, &mut session, &events, account, folder).await;
        assert_eq!(report.strategy, *strategy);
        // #1052 review: the old modseq is kept, not dropped to none: dropping it could leave the
        // folder comparing forever (never applying VANISHED) if the response stays unreadable.
        assert_eq!(stored_modseq(&store, folder), before, "{strategy:?}");
        let report = sync_changes(&store, &mut session, &events, account, folder).await;
        assert_eq!(
            report.strategy, *strategy,
            "{strategy:?}: asked for again, no compare"
        );
        assert_eq!(
            store_state(&store, folder),
            server_state(&imap).await,
            "{strategy:?}"
        );
    }
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 16,
        max_shrink_time: max_shrink_time(),
        ..ProptestConfig::default()
    })]

    /// #659 review's oracle: whatever the interleaving of local actions,
    /// undo, replay, remote changes, syncs and modseq resets, once nothing is
    /// queued and one more sync runs, the store's flags equal the server's,
    /// with every strategy. A change held back for a queued action is never
    /// lost, and no modseq skips one.
    #[test]
    fn held_back_changes_are_never_lost_whatever_the_interleaving(
        steps in prop::collection::vec(step(), 1..24)
    ) {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .expect("runtime");
        for (quirk, _) in STRATEGIES {
            let (store, server) = runtime.block_on(run_held(quirk, &steps));
            prop_assert_eq!(store, server, "{:?} {:?}", quirk, steps);
        }
    }
}

/// #708, #971: a change held back for a queued action is owed at once and the
/// cursor moves on (IMAP no longer waits; the loop of [`super::HOLD_SYNCS`]
/// syncs is kept to show many syncs change nothing), and once the action is
/// gone the owed re-read brings the server's flags, with no further change on
/// the server to report it.
#[tokio::test]
async fn a_change_held_past_the_limit_is_owed_and_paid_once_the_action_is_gone() {
    for (quirk, strategy) in STRATEGIES {
        let imap = fake(5, quirk, &[]).await;
        let mailbox = imap.mailbox();
        let (store, account, folder) = setup();
        let events = Events::default();
        let mut session = connect(&imap).await;
        synced(&store, &mut session, &events, account, folder).await;
        let before = stored_modseq(&store, folder);
        let id = message_id(&store, folder, 2);
        crate::actions::apply_action(
            &store,
            &[id],
            crate::actions::Action::MarkRead,
            ACTION_NOW,
            &events,
        )
        .expect("applies");
        mailbox.add_flag(INBOX, 2, "\\Flagged").await;
        for _ in 0..=super::HOLD_SYNCS {
            sync_changes(&store, &mut session, &events, account, folder).await;
        }
        if strategy != Strategy::Compare {
            let server = mailbox
                .highest_modseq(INBOX)
                .await
                .and_then(|m| i64::try_from(m).ok());
            assert_ne!(stored_modseq(&store, folder), before, "{quirk:?}");
            assert_eq!(stored_modseq(&store, folder), server, "moved on, {quirk:?}");
        }
        assert!(crate::actions::undo(&store, id, &events).expect("undo"));
        sync_changes(&store, &mut session, &events, account, folder).await;
        assert_eq!(
            store_state(&store, folder),
            server_state(&imap).await,
            "the owed re-read brought the flag, {quirk:?}"
        );
    }
}

/// #841 review: the refresh and background-sync path (`sync_folder`) pays
/// owed flags too, not only IDLE's inbox (`sync_changes`).
#[tokio::test]
async fn a_refresh_pays_owed_flags() {
    let imap = fake(5, None, &[]).await;
    let mailbox = imap.mailbox();
    let (store, account, folder) = setup();
    let events = Events::default();
    let mut session = connect(&imap).await;
    synced(&store, &mut session, &events, account, folder).await;
    let id = message_id(&store, folder, 2);
    crate::actions::apply_action(
        &store,
        &[id],
        crate::actions::Action::MarkRead,
        ACTION_NOW,
        &events,
    )
    .expect("applies");
    mailbox.add_flag(INBOX, 2, "\\Flagged").await;
    for _ in 0..=super::HOLD_SYNCS {
        refresh(&store, &mut session, &events, account, folder).await;
    }
    assert!(crate::actions::undo(&store, id, &events).expect("undo"));
    refresh(&store, &mut session, &events, account, folder).await;
    assert_eq!(store_state(&store, folder), server_state(&imap).await);
}

/// #965 review: since every held change is owed (#961), many scattered UIDs
/// can be owed at once. They're read as one UID set per command, not one
/// command per run of consecutive UIDs.
#[tokio::test]
async fn scattered_owed_uids_are_read_in_one_command() {
    let imap = fake(9, None, &[]).await;
    let mailbox = imap.mailbox();
    let (store, account, folder) = setup();
    let events = Events::default();
    let mut session = connect(&imap).await;
    synced(&store, &mut session, &events, account, folder).await;
    let ids: Vec<_> = [2, 5, 8]
        .into_iter()
        .map(|uid| message_id(&store, folder, uid))
        .collect();
    crate::actions::apply_action(
        &store,
        &ids,
        crate::actions::Action::MarkRead,
        ACTION_NOW,
        &events,
    )
    .expect("applies");
    for uid in [2, 5, 8] {
        mailbox.add_flag(INBOX, uid, "\\Flagged").await;
    }
    sync_changes(&store, &mut session, &events, account, folder).await;
    for id in &ids {
        assert!(crate::actions::undo(&store, *id, &events).expect("undo"));
    }
    let before = imap.received_commands().await.len();
    sync_changes(&store, &mut session, &events, account, folder).await;
    // QRESYNC brings the changes with SELECT, so the only UID FETCH reads all
    // three owed UIDs (2, 5 and 8, no two consecutive): three with one command
    // per run.
    let fetches = imap.received_commands().await[before..]
        .iter()
        .filter(|c| *c == "UID FETCH")
        .count();
    assert_eq!(fetches, 1);
    assert!(store.flags_owed_ready(folder).expect("owed").is_empty());
    assert_eq!(store_state(&store, folder), server_state(&imap).await);
}

/// #262: a colour flag set or cleared in another client (Thunderbird) shows
/// after one sync, with every strategy.
#[tokio::test]
async fn a_colour_flag_changed_elsewhere_shows_after_one_sync() {
    use crate::flags::{colour_flags, ColourLabel};
    for (quirk, strategy) in STRATEGIES {
        let imap = fake(3, quirk, &[]).await;
        let mailbox = imap.mailbox();
        let (store, account, folder) = setup();
        let events = Events::default();
        let mut session = connect(&imap).await;
        synced(&store, &mut session, &events, account, folder).await;
        let labels = |store: &Store| {
            let id = message_id(store, folder, 2);
            colour_flags(
                &store
                    .get_message_header(id)
                    .expect("read")
                    .expect("exists")
                    .details
                    .keywords_json,
            )
        };
        mailbox.add_flag(INBOX, 2, "$label4").await;
        sync_changes(&store, &mut session, &events, account, folder).await;
        assert_eq!(labels(&store), [ColourLabel::ToDo], "{strategy:?}: added");
        mailbox.remove_flag(INBOX, 2, "$label4").await;
        sync_changes(&store, &mut session, &events, account, folder).await;
        assert_eq!(labels(&store), [], "{strategy:?}: removed");
    }
}

/// #1052 review: a sync that fails while fetching new mail (`fetch_new`) has already recorded
/// what it owes, so the skipped change is fetched again by the next sync, not lost with the error.
#[tokio::test]
async fn a_debt_is_recorded_before_fetching_new_mail_can_fail() {
    for (quirk, strategy) in STRATEGIES {
        let imap = fake(5, quirk, &[]).await;
        let mut faulty = FakeImap::builder()
            .user(USER, PASSWORD)
            .mailbox(imap.mailbox())
            .fault(Fault::DropAfterCommandOnce("UID SEARCH".into()));
        if let Some(quirk) = quirk {
            faulty = faulty.quirk(quirk);
        }
        let faulty = faulty.start().await.expect("faulty imap starts");
        let mailbox = imap.mailbox();
        let (store, account, folder) = setup();
        let events = Events::default();
        let mut session = connect(&imap).await;
        synced(&store, &mut session, &events, account, folder).await;
        let modseq = stored_modseq(&store, folder);
        mailbox.add_flag(INBOX, 2, FLAGGED).await;
        mailbox.unreadable_flags_once(2, true).await;
        mailbox.deliver(INBOX, raw(6)).await;
        let mut broken = connect(&faulty).await;
        let failed =
            FolderSyncer::new(&store, &mut broken, &events, account, SyncConfig::default())
                .sync_changes(folder)
                .await;
        assert!(failed.is_err(), "{strategy:?}: fetch_new failed");
        let id = message_id(&store, folder, 2);
        if strategy == Strategy::Condstore {
            // CONDSTORE's first UID SEARCH is the expunge check, before anything is owed or
            // saved: the stored mod-sequence stays, so the next CHANGEDSINCE reads it again.
            assert_eq!(
                stored_modseq(&store, folder),
                modseq,
                "{strategy:?}: nothing saved"
            );
        } else {
            assert!(
                store.owes_flags(id).expect("read"),
                "{strategy:?}: owed despite the failure"
            );
        }
        mailbox.disarm_unreadable().await;
        let mut session = connect(&imap).await;
        sync_changes(&store, &mut session, &events, account, folder).await;
        assert_eq!(
            store_state(&store, folder),
            server_state(&imap).await,
            "{strategy:?}: the next sync fetched it"
        );
        assert!(!store.owes_flags(id).expect("read"), "{strategy:?}: paid");
    }
}

/// A message with a Message-ID, for the colour hide tests (#1261).
fn identified() -> Vec<u8> {
    b"From: alice@example.org\r\nMessage-ID: <m1@example.org>\r\nSubject: Hi\r\n\r\nBody\r\n"
        .to_vec()
}

fn other_folder(account: AccountId, name: &str) -> NewFolder {
    NewFolder {
        account_id: account,
        remote_name: name.into(),
        display_name: name.into(),
        delimiter: Some("/".into()),
        role: None,
        uidvalidity: None,
        uidnext: None,
        highestmodseq: None,
        is_subscribed: true,
        selectable: true,
        virtual_role: None,
    }
}

/// Whether the folder's row with `uid` shows the colour `label`.
fn shows_colour(store: &Store, folder: FolderId, uid: u32, label: ColourLabel) -> bool {
    let row = store
        .get_message_header(message_id(store, folder, uid))
        .expect("read")
        .expect("stored");
    row.local_keywords_json
        .to_ascii_lowercase()
        .contains(&label.keyword().to_ascii_lowercase())
}

/// #1261 review: real syncs age an orphan colour hide on an account with a folder never
/// opened (no first sync), which holds no copy this device could know of. The user clears the
/// kept colour Work on the INBOX copy, the server deletes it, and once INBOX and Archive both
/// synced after that, a copy delivered to INBOX again shows Work, as Archive's does.
#[tokio::test]
async fn real_syncs_age_an_orphan_hide_past_a_folder_never_opened() {
    let imap = FakeImap::builder()
        .user(USER, PASSWORD)
        .folder(INBOX, vec![identified()])
        .folder("Archive", vec![identified()])
        .folder("Old", vec![])
        .start()
        .await
        .expect("fake imap starts");
    let (store, account, inbox) = setup();
    let archive = store
        .upsert_folder(&other_folder(account, "Archive"))
        .expect("folder");
    store
        .upsert_folder(&other_folder(account, "Old"))
        .expect("folder");
    let events = Events::default();
    let mut session = connect(&imap).await;
    for folder in [inbox, archive] {
        sync_changes(&store, &mut session, &events, account, folder).await;
    }
    let copy = |folder| OpMessage {
        message_id: message_id(&store, folder, 1),
        uid: 1,
    };
    for folder in [inbox, archive] {
        store
            .set_local_colour(folder, &[copy(folder)], ColourLabel::Work, true)
            .expect("kept");
    }
    let clear = store
        .queue_op(
            account,
            OpKind::RemoveKeyword(ColourLabel::Work),
            inbox,
            None,
            &[copy(inbox)],
            ACTION_NOW,
        )
        .expect("queued")
        .expect("an op");
    store.complete_op(clear, false).expect("sent");
    imap.mailbox().expunge(INBOX, 1).await;
    sync_changes(&store, &mut session, &events, account, inbox).await;
    // A sync proves the message gone only if it started after the row went (whole seconds).
    tokio::time::sleep(Duration::from_millis(1100)).await;
    for folder in [inbox, archive] {
        sync_changes(&store, &mut session, &events, account, folder).await;
    }
    imap.mailbox().deliver(INBOX, identified()).await;
    sync_changes(&store, &mut session, &events, account, inbox).await;
    assert!(shows_colour(&store, archive, 1, ColourLabel::Work));
    assert!(
        shows_colour(&store, inbox, 2, ColourLabel::Work),
        "the orphan hide was aged out"
    );
}

/// #1261 review: recording the sync for the orphan colour hides is best effort. When that
/// write fails, the sync that stored the folder's changes still succeeds.
#[tokio::test]
async fn a_failed_sync_record_doesnt_fail_the_sync() {
    let imap = fake(3, None, &[]).await;
    let dir = tempfile::tempdir().expect("dir");
    let path = dir.path().join("m.db");
    let (store, account, folder) = setup_at(Store::open(&path).expect("store"));
    rusqlite::Connection::open(&path)
        .expect("db")
        .execute_batch(
            "CREATE TRIGGER no_sync_record BEFORE UPDATE OF synced_at ON folders \
             BEGIN SELECT RAISE(ABORT, 'refused'); END;",
        )
        .expect("trigger");
    let events = Events::default();
    let mut session = connect(&imap).await;
    let report = FolderSyncer::new(
        &store,
        &mut session,
        &events,
        account,
        SyncConfig::default(),
    )
    .sync_changes(folder)
    .await
    .expect("the sync still succeeds");
    assert_eq!(report.new, 3);
    assert_eq!(store.list_uids(folder).expect("uids").len(), 3);
}

/// A hostile server's many VANISHED ranges against a large folder (#1328):
/// matching each stored UID against each range was stored × ranges.
#[test]
fn in_ranges_matches_many_ranges_quickly() {
    use std::collections::HashSet;
    let stored: Vec<u32> = (1..=100_000).collect();
    // Every odd UID up to 199,999 as its own range, newest first: half lie
    // above every stored UID.
    let odd: Vec<u32> = (1..=199_999).rev().step_by(2).collect();
    let mut ranges: Vec<(u32, u32)> = odd.iter().map(|&u| (u, u)).collect();
    ranges.extend([(10, 20), (15, 30), (u32::MAX - 1, u32::MAX)]);
    ranges.extend(std::iter::repeat_n((7, 7), 1_000));
    // The oracle expands the ranges the test made itself.
    let mut wanted: HashSet<u32> = odd.iter().copied().collect();
    wanted.extend(10..=30);
    wanted.extend([u32::MAX - 1, u32::MAX, 7]);
    let mut expected: Vec<u32> = stored
        .iter()
        .copied()
        .filter(|u| wanted.contains(u))
        .collect();
    expected.sort_unstable();

    let started = std::time::Instant::now();
    let got = super::in_ranges(&stored, &ranges);
    assert!(
        started.elapsed() < Duration::from_secs(10),
        "took {:?}",
        started.elapsed()
    );
    assert_eq!(got, expected);
}

#[test]
fn in_ranges_edge_cases() {
    use super::in_ranges;
    assert!(in_ranges(&[], &[]).is_empty());
    assert!(in_ranges(&[], &[(1, 5)]).is_empty());
    assert!(in_ranges(&[1, 2, 3], &[]).is_empty());
    // The whole UID space.
    assert_eq!(
        in_ranges(&[1, 9, u32::MAX], &[(1, u32::MAX)]),
        [1, 9, u32::MAX]
    );
    // Touching ranges, given out of order.
    assert_eq!(in_ranges(&[1, 2, 3, 4, 5], &[(3, 4), (1, 2)]), [1, 2, 3, 4]);
    // Nested and overlapping ranges.
    assert_eq!(
        in_ranges(&[1, 5, 6, 10, 11, 20, 21], &[(5, 20), (6, 10), (18, 21)]),
        [5, 6, 10, 11, 20, 21]
    );
    // A gap between ranges, and UIDs either side of all of them.
    assert_eq!(in_ranges(&[1, 4, 6, 9], &[(2, 4), (7, 8)]), [4]);
    // A range given high to low still counts.
    assert_eq!(in_ranges(&[3, 4, 5], &[(5, 4)]), [4, 5]);
    // Stored order is kept, duplicates too.
    assert_eq!(in_ranges(&[9, 2, 9, 30], &[(1, 10)]), [9, 2, 9]);
}

/// A server sharing `imap`'s mailbox, with CONDSTORE but not QRESYNC, whose
/// first SELECT reports `exists` (`None`: no EXISTS line) in place of the
/// real count (#1496).
async fn lying_about_exists(imap: &FakeImap, exists: Option<&str>) -> FakeImap {
    FakeImap::builder()
        .user(USER, PASSWORD)
        .mailbox(imap.mailbox())
        .quirk(Quirk::NoQresync)
        .fault(Fault::SelectExistsOnce(exists.map(str::to_owned)))
        .start()
        .await
        .expect("fake imap starts")
}

/// #1496: a CONDSTORE sync whose SELECT says 0, an unreadable number, or no
/// count at all deletes nothing on the strength of it; it compares UIDs. The
/// next sync, told the right count, is CONDSTORE again and deletes nothing.
#[tokio::test]
async fn a_condstore_sync_told_no_messages_deletes_nothing() {
    for exists in [Some("0"), Some("4294967296"), None] {
        let imap = fake(10, Some(Quirk::NoQresync), &[]).await;
        let (store, account, folder) = setup();
        let events = Events::default();
        let mut session = connect(&imap).await;
        synced(&store, &mut session, &events, account, folder).await;
        // A flag change, so HIGHESTMODSEQ moves past the stored one.
        imap.mailbox().add_flag(INBOX, 2, FLAGGED).await;

        let liar = lying_about_exists(&imap, exists).await;
        let mut session = connect(&liar).await;
        let report = sync_changes(&store, &mut session, &events, account, folder).await;
        assert_eq!(store_state(&store, folder).len(), 10, "{exists:?}");
        assert_eq!(report.strategy, Strategy::Compare, "{exists:?}");
        assert_eq!(
            store_state(&store, folder),
            server_state(&imap).await,
            "{exists:?}"
        );

        imap.mailbox().add_flag(INBOX, 3, FLAGGED).await;
        let report = sync_changes(&store, &mut session, &events, account, folder).await;
        assert_eq!(report.strategy, Strategy::Condstore, "{exists:?}");
        assert_eq!(
            store_state(&store, folder),
            server_state(&imap).await,
            "{exists:?}"
        );
    }
}

/// #1496: a folder the server really emptied still empties, through the
/// compare.
#[tokio::test]
async fn a_condstore_sync_of_a_really_emptied_folder_deletes_everything() {
    let imap = fake(10, Some(Quirk::NoQresync), &[]).await;
    let (store, account, folder) = setup();
    let events = Events::default();
    let mut session = connect(&imap).await;
    synced(&store, &mut session, &events, account, folder).await;
    for uid in 1..=10 {
        imap.mailbox().expunge(INBOX, uid).await;
    }

    let report = sync_changes(&store, &mut session, &events, account, folder).await;
    assert_eq!(report.strategy, Strategy::Compare);
    assert_eq!(store_state(&store, folder), []);
    assert_eq!(server_state(&imap).await, []);
}

/// A server sharing `imap`'s mailbox whose first command matching `text`
/// answers with `count` untagged responses in all (see
/// [`Fault::FloodBeforeTaggedOnce`]), plus `extra` faults.
async fn flooding(
    imap: &FakeImap,
    text: &str,
    count: usize,
    flags: usize,
    extra: &[Fault],
) -> FakeImap {
    let mut builder = FakeImap::builder()
        .user(USER, PASSWORD)
        .mailbox(imap.mailbox())
        .fault(Fault::FloodBeforeTaggedOnce {
            text: text.into(),
            count,
            flags,
        });
    for fault in extra {
        builder = builder.fault(fault.clone());
    }
    builder.start().await.expect("flooding imap starts")
}

/// A session on a [`flooding`] server, patient enough to read the flood.
async fn connect_flooded(imap: &FakeImap) -> Session {
    connect_within(imap, Duration::from_secs(60)).await
}

/// #1510: a QRESYNC SELECT whose answer is over a per-command cap fails once
/// and forgets the stored mod-sequence; the next sync compares and stores a
/// fresh one, and the one after that uses QRESYNC again. Before the fix every
/// later sync sent the same SELECT and failed the same way.
#[tokio::test]
async fn a_qresync_answer_over_the_cap_falls_back_to_one_compare() {
    // Over the response cap; over the item cap with fewer responses (31 items
    // each); and over the response cap with the connection closed before the
    // tagged reply, so reading past the rest fails too.
    // The usual reply's few responses take the place of padding lines, so
    // pad with a margin over the exact quotient.
    let item_flood = MAX_COMMAND_ITEMS / 31 + 100;
    assert!(item_flood < MAX_COMMAND_RESPONSES);
    let cases: [(&str, usize, usize, Vec<Fault>); 3] = [
        ("responses", MAX_COMMAND_RESPONSES + 1, 0, vec![]),
        ("items", item_flood, 30, vec![]),
        // The usual reply is never sent here, so its lines don't count.
        (
            "poisoned",
            MAX_COMMAND_RESPONSES + 100,
            0,
            vec![Fault::DropAfterCommandOnce("(QRESYNC".into())],
        ),
    ];
    for (case, count, flags, extra) in cases {
        let imap = fake(10, None, &[]).await;
        let (store, account, folder) = setup();
        let events = Events::default();
        let mut session = connect(&imap).await;
        synced(&store, &mut session, &events, account, folder).await;
        assert!(stored_modseq(&store, folder).is_some(), "{case}");
        // The bulk change, as far as the store can tell.
        imap.mailbox().add_flag(INBOX, 2, FLAGGED).await;
        let before = store_state(&store, folder);

        // "(QRESYNC" is in the SELECT's parameters, not in ENABLE QRESYNC.
        let flood = flooding(&imap, "(QRESYNC", count, flags, &extra).await;
        let mut flooded = connect_flooded(&flood).await;
        let failed = FolderSyncer::new(
            &store,
            &mut flooded,
            &events,
            account,
            SyncConfig::default(),
        )
        .sync_changes(folder)
        .await;
        assert!(
            matches!(failed, Err(SyncError::Imap(ImapError::ResponseTooLarge))),
            "{case}: {failed:?}"
        );
        assert_eq!(stored_modseq(&store, folder), None, "{case}: forgotten");
        assert_eq!(
            store_state(&store, folder),
            before,
            "{case}: nothing applied"
        );

        // A fresh connection, as the pool opens after `ResponseTooLarge`.
        imap.mailbox().add_flag(INBOX, 3, "\\Seen").await;
        let mut session = connect(&imap).await;
        let report = sync_changes(&store, &mut session, &events, account, folder).await;
        assert_eq!(report.strategy, Strategy::Compare, "{case}");
        assert_eq!(
            store_state(&store, folder),
            server_state(&imap).await,
            "{case}"
        );
        assert!(
            stored_modseq(&store, folder).is_some(),
            "{case}: stored again"
        );

        imap.mailbox().add_flag(INBOX, 4, FLAGGED).await;
        let report = sync_changes(&store, &mut session, &events, account, folder).await;
        assert_eq!(report.strategy, Strategy::Qresync, "{case}");
        assert_eq!(
            store_state(&store, folder),
            server_state(&imap).await,
            "{case}"
        );
    }
}

/// #1510 review: a QRESYNC SELECT whose answer doesn't come within the
/// command timeout (on a slow link, an over-cap answer can't be read or
/// skipped in time) forgets the mod-sequence the same way: the next sync
/// compares, and the one after that uses QRESYNC again.
#[tokio::test]
async fn a_qresync_select_that_times_out_falls_back_to_one_compare() {
    let imap = fake(10, None, &[]).await;
    let (store, account, folder) = setup();
    let events = Events::default();
    let mut session = connect(&imap).await;
    synced(&store, &mut session, &events, account, folder).await;
    assert!(stored_modseq(&store, folder).is_some());
    imap.mailbox().add_flag(INBOX, 2, FLAGGED).await;
    let before = store_state(&store, folder);

    // The answer is held until after the client gave up.
    let hold = Hold::new();
    let slow = FakeImap::builder()
        .user(USER, PASSWORD)
        .mailbox(imap.mailbox())
        .fault(Fault::HoldOnce {
            text: "(QRESYNC".into(),
            hold: hold.clone(),
        })
        .start()
        .await
        .expect("slow imap starts");
    let mut stalled = connect(&slow).await;
    let failed = FolderSyncer::new(
        &store,
        &mut stalled,
        &events,
        account,
        SyncConfig::default(),
    )
    .sync_changes(folder)
    .await;
    // The held SELECT is what timed out (its permit is kept).
    hold.reached().await;
    hold.release();
    assert!(
        matches!(failed, Err(SyncError::Imap(ImapError::Timeout))),
        "{failed:?}"
    );
    assert_eq!(stored_modseq(&store, folder), None, "forgotten");
    assert_eq!(store_state(&store, folder), before, "nothing applied");

    let mut session = connect(&imap).await;
    let report = sync_changes(&store, &mut session, &events, account, folder).await;
    assert_eq!(report.strategy, Strategy::Compare);
    assert_eq!(store_state(&store, folder), server_state(&imap).await);
    assert!(stored_modseq(&store, folder).is_some(), "stored again");

    imap.mailbox().add_flag(INBOX, 3, FLAGGED).await;
    let report = sync_changes(&store, &mut session, &events, account, folder).await;
    assert_eq!(report.strategy, Strategy::Qresync);
    assert_eq!(store_state(&store, folder), server_state(&imap).await);
}

/// #1510: an answer of exactly the responses a command may keep is read as
/// usual: a normal QRESYNC sync that keeps its mod-sequence.
#[tokio::test]
async fn a_qresync_answer_at_the_cap_syncs_as_usual() {
    let imap = fake(10, None, &[]).await;
    let (store, account, folder) = setup();
    let events = Events::default();
    let mut session = connect(&imap).await;
    synced(&store, &mut session, &events, account, folder).await;
    imap.mailbox().add_flag(INBOX, 2, FLAGGED).await;

    let flood = flooding(&imap, "(QRESYNC", MAX_COMMAND_RESPONSES, 0, &[]).await;
    let mut flooded = connect_flooded(&flood).await;
    let report = sync_changes(&store, &mut flooded, &events, account, folder).await;
    assert_eq!(report.strategy, Strategy::Qresync);
    assert_eq!(store_state(&store, folder), server_state(&imap).await);
    assert_eq!(
        stored_modseq(&store, folder),
        imap.mailbox()
            .highest_modseq(INBOX)
            .await
            .and_then(|m| i64::try_from(m).ok())
    );
}

/// #1510: only the SELECT's answer forgets the mod-sequence; an answer over
/// the cap later in the same sync (new mail's `UID SEARCH`) leaves it as it
/// was.
#[tokio::test]
async fn a_later_answer_over_the_cap_keeps_the_modseq() {
    let imap = fake(10, None, &[]).await;
    let (store, account, folder) = setup();
    let events = Events::default();
    let mut session = connect(&imap).await;
    synced(&store, &mut session, &events, account, folder).await;
    let modseq = stored_modseq(&store, folder);
    assert!(modseq.is_some());
    imap.mailbox().deliver(INBOX, raw(11)).await;

    let flood = flooding(&imap, "UID SEARCH", MAX_COMMAND_RESPONSES + 1, 0, &[]).await;
    let mut flooded = connect_flooded(&flood).await;
    let failed = FolderSyncer::new(
        &store,
        &mut flooded,
        &events,
        account,
        SyncConfig::default(),
    )
    .sync_changes(folder)
    .await;
    assert!(
        matches!(failed, Err(SyncError::Imap(ImapError::ResponseTooLarge))),
        "{failed:?}"
    );
    assert_eq!(stored_modseq(&store, folder), modseq);
}

fn stored_uidnext(store: &Store, folder: FolderId) -> Option<i64> {
    store
        .get_folder(folder)
        .expect("folder")
        .expect("exists")
        .details
        .uidnext
}

/// How many `UID SEARCH` commands the server got from `skip` commands on.
async fn uid_searches_after(imap: &FakeImap, skip: usize) -> usize {
    imap.received_commands()
        .await
        .iter()
        .skip(skip)
        .filter(|c| *c == "UID SEARCH")
        .count()
}

/// #1506: a SELECT that says 0, an unreadable number or no count at all
/// doesn't hide new mail: it is found by UID and stored in that same sync,
/// with the server's `UIDNEXT`. Before the fix `UID SEARCH` was never sent
/// and the new mail stayed hidden while `UIDNEXT` moved on.
#[tokio::test]
async fn new_mail_is_stored_when_select_gives_no_usable_count() {
    // `* 0 EXISTS` is no longer in the list: it is read as an empty folder
    // and costs no search (#1506 review).
    for exists in [None, Some("4294967296")] {
        let imap = fake(10, Some(Quirk::NoQresync), &[]).await;
        let (store, account, folder) = setup();
        let events = Events::default();
        let mut session = connect(&imap).await;
        synced(&store, &mut session, &events, account, folder).await;
        imap.mailbox().deliver(INBOX, raw(11)).await;
        imap.mailbox().deliver(INBOX, raw(12)).await;

        let liar = lying_about_exists(&imap, exists).await;
        let mut session = connect(&liar).await;
        let report = sync_changes(&store, &mut session, &events, account, folder).await;
        assert_eq!(report.new, 2, "{exists:?}");
        assert_eq!(
            store_state(&store, folder),
            server_state(&imap).await,
            "{exists:?}"
        );
        assert_eq!(
            stored_uidnext(&store, folder),
            Some(i64::from(imap.mailbox().uidnext(INBOX).await)),
            "{exists:?}"
        );
    }
}

/// #1506: a first sync whose SELECT gave no count stores the newest
/// `initial_count` messages (all 10 here), not an empty folder.
#[tokio::test]
async fn a_first_sync_without_a_message_count_stores_the_newest() {
    let imap = fake(10, Some(Quirk::NoQresync), &[]).await;
    let (store, account, folder) = setup();
    let events = Events::default();
    let liar = lying_about_exists(&imap, None).await;
    let mut session = connect(&liar).await;
    let stored = refresh(&store, &mut session, &events, account, folder).await;
    assert_eq!(stored, 10);
    assert_eq!(store_state(&store, folder), server_state(&imap).await);
}

/// #1506: a folder that says `* 0 EXISTS` costs no `UID SEARCH` at all, however
/// high its `UIDNEXT` (here 11, after expunges; below, 1,100,001) and on
/// every sync: the count is the server's word that nothing is there.
#[tokio::test]
async fn an_empty_folder_costs_no_search_however_high_its_uidnext() {
    let imap = fake(0, Some(Quirk::NoQresync), &[]).await;
    let (store, account, folder) = setup();
    let events = Events::default();
    let mut session = connect(&imap).await;
    refresh(&store, &mut session, &events, account, folder).await;
    refresh(&store, &mut session, &events, account, folder).await;
    assert_eq!(uid_searches_after(&imap, 0).await, 0, "empty folder");

    let imap = fake(10, Some(Quirk::NoQresync), &[]).await;
    for uid in 1..=10 {
        imap.mailbox().expunge(INBOX, uid).await;
    }
    let (store, account, folder) = setup();
    let mut session = connect(&imap).await;
    let before = imap.received_commands().await.len();
    let stored = refresh(&store, &mut session, &events, account, folder).await;
    assert_eq!(stored, 0);
    assert_eq!(store_state(&store, folder), []);
    assert_eq!(uid_searches_after(&imap, before).await, 0, "emptied folder");

    // The same with a `UIDNEXT` in the millions: not 256 windows per sync.
    imap.mailbox().set_uidnext(INBOX, 1_100_001).await;
    refresh(&store, &mut session, &events, account, folder).await;
    refresh(&store, &mut session, &events, account, folder).await;
    assert_eq!(uid_searches_after(&imap, before).await, 0, "high UIDNEXT");
}

/// #1506 review: a UID scan cut short by `MAX_UID_WINDOWS` stores what it
/// found and the UID to go on from, and the next sync reads the rest: mail
/// above the cut is not skipped for good.
#[tokio::test]
async fn a_uid_scan_cut_short_goes_on_from_the_cut_next_sync() {
    let imap = fake(10, Some(Quirk::NoQresync), &[]).await;
    let (store, account, folder) = setup();
    let events = Events::default();
    let mut session = connect(&imap).await;
    synced(&store, &mut session, &events, account, folder).await;
    assert_eq!(stored_uidnext(&store, folder), Some(11));
    // Mail at UID 20, then one past 256 windows of 4,096 UIDs.
    imap.mailbox().set_uidnext(INBOX, 20).await;
    imap.mailbox().deliver(INBOX, raw(11)).await;
    imap.mailbox().set_uidnext(INBOX, 1_100_000).await;
    imap.mailbox().deliver(INBOX, raw(12)).await;

    let liar = lying_about_exists(&imap, None).await;
    let mut session = connect(&liar).await;
    let report = sync_changes(&store, &mut session, &events, account, folder).await;
    assert_eq!(report.new, 1);
    let uids = store.list_uids(folder).expect("uids");
    assert!(uids.contains(&20) && !uids.contains(&1_100_000), "{uids:?}");
    // Not the server's `UIDNEXT`: the first UID the scan didn't reach.
    assert_eq!(stored_uidnext(&store, folder), Some(1_048_587));

    let report = sync_changes(&store, &mut session, &events, account, folder).await;
    assert_eq!(report.new, 1);
    assert!(store.list_uids(folder).expect("uids").contains(&1_100_000));
    assert_eq!(
        stored_uidnext(&store, folder),
        Some(i64::from(imap.mailbox().uidnext(INBOX).await))
    );
    // Settled: nothing more to scan.
    let before = imap.received_commands().await.len();
    let report = sync_changes(&store, &mut session, &events, account, folder).await;
    assert_eq!(report.new, 0);
    assert_eq!(uid_searches_after(&imap, before).await, 0);
}

/// #2516: a refresh whose UID scan is cut short at the window cap stores the
/// newest `initial_count` above the cut (`fill_newest`). The next sync goes
/// on from the cut, not from above the newest stored UID, so the mail
/// between them is stored too, by a refresh and by `sync_changes` alone.
#[tokio::test]
async fn a_refresh_after_a_cut_scan_leaves_no_gap_below_the_newest_it_filled() {
    for next_is_refresh in [true, false] {
        let imap = fake(10, Some(Quirk::NoQresync), &[]).await;
        let (store, account, folder) = setup();
        let events = Events::default();
        let mut session = connect(&imap).await;
        synced(&store, &mut session, &events, account, folder).await;
        imap.mailbox().deliver(INBOX, raw(11)).await;
        // 401 messages past 256 windows of 4,096 UIDs: more than `initial_count`.
        imap.mailbox().set_uidnext(INBOX, 1_048_600).await;
        for n in 0..401 {
            imap.mailbox().deliver(INBOX, raw(12 + n)).await;
        }
        assert!(401 > SyncConfig::default().initial_count);

        let liar = lying_about_exists(&imap, None).await;
        let mut session = connect(&liar).await;
        refresh(&store, &mut session, &events, account, folder).await;
        assert_eq!(stored_uidnext(&store, folder), Some(1_048_587));
        let uids = stored_uids(&store, folder);
        assert!(
            uids.contains(&11) && uids.contains(&1_049_000),
            "{next_is_refresh}"
        );
        // The gap this fix is about: below what `fill_newest` stored.
        assert!(!uids.contains(&1_048_600), "{next_is_refresh}");

        if next_is_refresh {
            refresh(&store, &mut session, &events, account, folder).await;
        } else {
            sync_changes(&store, &mut session, &events, account, folder).await;
        }
        let uids = stored_uids(&store, folder);
        assert_eq!(uids, server_uids(&imap).await, "{next_is_refresh}");
        assert_eq!(
            stored_uidnext(&store, folder),
            Some(i64::from(imap.mailbox().uidnext(INBOX).await)),
            "{next_is_refresh}"
        );
        // Settled: nothing more is fetched.
        let report = sync_changes(&store, &mut session, &events, account, folder).await;
        assert_eq!(report.new, 0, "{next_is_refresh}");
        assert_eq!(stored_uids(&store, folder), uids, "{next_is_refresh}");
    }
}

/// #2516 self-review: a stored `UIDNEXT` at or below the oldest stored UID
/// (here 0, as a server once sent) is not where the scan starts: the sync
/// fetches only the new mail, not every older message never loaded.
#[tokio::test]
async fn a_stored_uidnext_below_the_stored_mail_fetches_only_new_mail() {
    let imap = fake(10, Some(Quirk::NoQresync), &[]).await;
    let (store, account, folder) = setup();
    let events = Events::default();
    let mut session = connect(&imap).await;
    let config = SyncConfig {
        initial_count: 5,
        ..SyncConfig::default()
    };
    FolderSyncer::new(&store, &mut session, &events, account, config)
        .sync_folder(folder)
        .await
        .expect("first sync");
    assert_eq!(stored_uids(&store, folder), [6, 7, 8, 9, 10]);
    for bad in [0, 6] {
        assert!(store
            .set_folder_sync_state(folder, bad, None)
            .expect("state"));
        imap.mailbox().deliver(INBOX, raw(11)).await;
        let report = FolderSyncer::new(&store, &mut session, &events, account, config)
            .sync_changes(folder)
            .await
            .expect("syncs");
        assert_eq!(report.new, 1, "{bad}");
        let uids = stored_uids(&store, folder);
        assert!(uids.iter().all(|uid| *uid >= 6), "{bad}: {uids:?}");
    }
}

/// #2516 review: a server that lowers its `UIDNEXT` once, after a server
/// search stored an old match far below the loaded mail, doesn't lower the
/// stored one, so the next sync fetches only new mail, not every message
/// between the match and the loaded mail.
#[tokio::test]
async fn a_lowered_uidnext_after_a_search_stored_an_old_match_fetches_only_new_mail() {
    let imap = fake(0, Some(Quirk::NoQresync), &[]).await;
    for n in 1..=60 {
        let message = if n == 20 {
            b"From: alice@example.org\r\nSubject: Needle\r\n\r\naardwolf\r\n".to_vec()
        } else {
            raw(n)
        };
        imap.mailbox().deliver(INBOX, message).await;
    }
    let (store, account, folder) = setup();
    let events = Events::default();
    let mut session = connect(&imap).await;
    let config = SyncConfig {
        initial_count: 5,
        ..SyncConfig::default()
    };
    let mut syncer = FolderSyncer::new(&store, &mut session, &events, account, config);
    syncer.sync_folder(folder).await.expect("first sync");
    let found = syncer
        .search_server(folder, &crate::search::parse_query("aardwolf"))
        .await
        .expect("searches");
    assert_eq!(found.stored, 1);
    let loaded = [20, 56, 57, 58, 59, 60];
    assert_eq!(stored_uids(&store, folder), loaded);
    assert_eq!(stored_uidnext(&store, folder), Some(61));

    let liar = FakeImap::builder()
        .user(USER, PASSWORD)
        .mailbox(imap.mailbox())
        .quirk(Quirk::NoQresync)
        .fault(Fault::SelectUidnextOnce(30))
        .start()
        .await
        .expect("fake imap starts");
    let mut session = connect(&liar).await;
    let report = FolderSyncer::new(&store, &mut session, &events, account, config)
        .sync_changes(folder)
        .await
        .expect("syncs");
    assert_eq!(report.new, 0);
    assert_eq!(stored_uidnext(&store, folder), Some(61));

    imap.mailbox().deliver(INBOX, raw(61)).await;
    let report = FolderSyncer::new(&store, &mut session, &events, account, config)
        .sync_changes(folder)
        .await
        .expect("syncs");
    assert_eq!(report.new, 1);
    let mut want = loaded.to_vec();
    want.push(61);
    assert_eq!(stored_uids(&store, folder), want);
    assert_eq!(stored_uidnext(&store, folder), Some(62));
}

/// #2516 self-review: a server that sends a `UIDNEXT` far too high once
/// doesn't keep the next syncs from fetching the mail under it, and the
/// stored `UIDNEXT` comes back down to the server's.
#[tokio::test]
async fn a_uidnext_sent_too_high_once_doesnt_stop_new_mail() {
    let imap = fake(10, Some(Quirk::NoQresync), &[]).await;
    let (store, account, folder) = setup();
    let events = Events::default();
    let mut session = connect(&imap).await;
    synced(&store, &mut session, &events, account, folder).await;

    let liar = FakeImap::builder()
        .user(USER, PASSWORD)
        .mailbox(imap.mailbox())
        .quirk(Quirk::NoQresync)
        .fault(Fault::SelectUidnextOnce(1_000_000))
        .start()
        .await
        .expect("fake imap starts");
    let mut session = connect(&liar).await;
    sync_changes(&store, &mut session, &events, account, folder).await;

    imap.mailbox().deliver(INBOX, raw(11)).await;
    let report = sync_changes(&store, &mut session, &events, account, folder).await;
    assert_eq!(report.new, 1);
    assert_eq!(stored_uids(&store, folder), server_uids(&imap).await);
    assert_eq!(stored_uidnext(&store, folder), Some(12));
}

/// #2624: a server search in a folder that has fallen behind stores its
/// newest match, above the stored `UIDNEXT`. The next sync still goes on
/// from the stored `UIDNEXT`, so every message between is stored, with each
/// strategy and by a refresh, and nothing is stored twice.
#[tokio::test]
async fn a_search_storing_a_newer_match_leaves_no_gap_for_the_next_sync() {
    let runs = STRATEGIES
        .iter()
        .map(|(quirk, _)| (*quirk, false))
        .chain([(None, true)]);
    for (quirk, next_is_refresh) in runs {
        let imap = fake(10, quirk, &[]).await;
        let (store, account, folder) = setup();
        let events = Events::default();
        let mut session = connect(&imap).await;
        refresh(&store, &mut session, &events, account, folder).await;
        assert_eq!(stored_uidnext(&store, folder), Some(11));
        // 300 new messages, 11 to 310; the only match is 300.
        for n in 11..=310 {
            let message = if n == 300 {
                b"From: alice@example.org\r\nSubject: Needle\r\n\r\naardwolf\r\n".to_vec()
            } else {
                raw(n)
            };
            imap.mailbox().deliver(INBOX, message).await;
        }

        let query = crate::search::parse_query("aardwolf");
        let mut syncer = FolderSyncer::new(
            &store,
            &mut session,
            &events,
            account,
            SyncConfig::default(),
        );
        let found = syncer
            .search_server(folder, &query)
            .await
            .expect("searches");
        assert_eq!(found.stored, 1, "{quirk:?} {next_is_refresh}");
        assert!(stored_uids(&store, folder).contains(&300));
        // Searching again stores nothing more.
        let again = syncer
            .search_server(folder, &query)
            .await
            .expect("searches");
        assert_eq!(again.stored, 0, "{quirk:?} {next_is_refresh}");
        assert_eq!(again.matches.len(), 1, "{quirk:?} {next_is_refresh}");

        if next_is_refresh {
            refresh(&store, &mut session, &events, account, folder).await;
        } else {
            sync_changes(&store, &mut session, &events, account, folder).await;
        }
        let uids = stored_uids(&store, folder);
        assert_eq!(
            uids,
            server_uids(&imap).await,
            "{quirk:?} {next_is_refresh}"
        );
        assert_eq!(
            stored_uidnext(&store, folder),
            Some(311),
            "{quirk:?} {next_is_refresh}"
        );
        let report = sync_changes(&store, &mut session, &events, account, folder).await;
        assert_eq!(report.new, 0, "{quirk:?} {next_is_refresh}");
    }
}

/// #1506 review: every stored message expunged and a scan cut short leaves
/// no stored message to carry the cursor: the sync after that stores the
/// server's `UIDNEXT` once its first-sync path has run, so the folder isn't
/// re-synced on every IDLE restart.
#[tokio::test]
async fn an_emptied_store_after_a_cut_scan_settles_on_the_servers_uidnext() {
    let imap = fake(10, Some(Quirk::NoQresync), &[]).await;
    let (store, account, folder) = setup();
    let events = Events::default();
    let mut session = connect(&imap).await;
    synced(&store, &mut session, &events, account, folder).await;
    for uid in 1..=10 {
        imap.mailbox().expunge(INBOX, uid).await;
    }
    imap.mailbox().set_uidnext(INBOX, 1_100_001).await;

    let liar = lying_about_exists(&imap, None).await;
    let mut session = connect(&liar).await;
    refresh(&store, &mut session, &events, account, folder).await;
    assert_eq!(store.list_uids(folder).expect("uids"), Vec::<u32>::new());
    assert_eq!(stored_uidnext(&store, folder), Some(1_048_587));
    refresh(&store, &mut session, &events, account, folder).await;
    assert_eq!(stored_uidnext(&store, folder), Some(1_100_001));
}

/// #1401 item 1: a message whose answer `header_row` rejects (here an
/// envelope the server sends malformed) is not stored, the others are, and
/// once the server answers it properly the next refresh stores it: it is
/// among the newest `initial_count`, so `fill_newest` asks for it again.
#[tokio::test]
async fn a_message_with_an_unusable_answer_is_stored_by_the_next_refresh() {
    for (quirk, _) in STRATEGIES {
        let imap = fake(5, quirk, &[]).await;
        imap.mailbox().corrupt_envelope(INBOX, 3).await;
        let (store, account, folder) = setup();
        let events = Events::default();
        let mut session = connect(&imap).await;
        let stored = refresh(&store, &mut session, &events, account, folder).await;
        assert_eq!(stored, 4, "{quirk:?}");
        assert_eq!(store.list_uids(folder).expect("uids"), [1, 2, 4, 5]);

        imap.mailbox().repair_envelope(INBOX, 3).await;
        let stored = refresh(&store, &mut session, &events, account, folder).await;
        assert_eq!(stored, 1, "{quirk:?}");
        assert_eq!(store_state(&store, folder), server_state(&imap).await);
    }
}

/// Adds folder `name` to `account` in the store.
fn add_folder(store: &Store, account: AccountId, name: &str) -> FolderId {
    store
        .upsert_folder(&NewFolder {
            account_id: account,
            remote_name: name.into(),
            display_name: name.into(),
            delimiter: Some("/".into()),
            role: None,
            uidvalidity: None,
            uidnext: None,
            highestmodseq: None,
            is_subscribed: true,
            selectable: true,
            virtual_role: None,
        })
        .expect("folder")
}

/// #1624: on one QRESYNC session, folder A is synced and then folder B. The
/// server still owes A's expunge of UID 42, A's flag change on UID 9 and A's
/// size, and sends them before `* OK [CLOSED]` when B is selected (RFC 7162
/// §3.2.11). None of it is applied to B: B's UID 42 stays, its UID 9 stays
/// unread, and B's own change after `[CLOSED]` is still applied. On `main`,
/// B's UID 42 was deleted and its UID 9 marked read.
#[tokio::test]
async fn the_old_folders_answers_before_closed_never_reach_the_new_folder() {
    let imap = FakeImap::builder()
        .user(USER, PASSWORD)
        .folder(INBOX, raws(1))
        .folder("A", raws(42))
        .folder("B", raws(42))
        .start()
        .await
        .expect("fake imap starts");
    let (store, account, _) = setup();
    let (a, b) = (
        add_folder(&store, account, "A"),
        add_folder(&store, account, "B"),
    );
    let events = Events::default();
    let mut session = connect(&imap).await;
    synced(&store, &mut session, &events, account, a).await;
    synced(&store, &mut session, &events, account, b).await;
    let before = store_state(&store, b);
    let nine = before
        .iter()
        .find(|r| r.uid == 9)
        .cloned()
        .expect("B holds UID 9");
    assert!(!nine.flags.seen, "B's UID 9 starts unread");
    assert!(before.iter().any(|r| r.uid == 42), "B holds UID 42");

    // B's own change, so its QRESYNC SELECT has something to report.
    imap.mailbox().add_flag("B", 2, FLAGGED).await;
    // A second server on the same mailbox, owing A's answers once.
    let closing = FakeImap::builder()
        .user(USER, PASSWORD)
        .mailbox(imap.mailbox())
        .fault(Fault::BeforeClosedOnce(
            "* VANISHED 42\r\n* 7 FETCH (UID 9 FLAGS (\\Seen) MODSEQ (90))\r\n* 3 EXISTS\r\n"
                .into(),
        ))
        .start()
        .await
        .expect("fake imap starts");
    let mut session = connect(&closing).await;
    let report = sync_changes(&store, &mut session, &events, account, a).await;
    assert_eq!(report.strategy, Strategy::Qresync);
    let report = sync_changes(&store, &mut session, &events, account, b).await;
    assert_eq!(report.strategy, Strategy::Qresync);

    let after = store_state(&store, b);
    assert!(after.iter().any(|r| r.uid == 42), "B's UID 42 is kept");
    assert_eq!(
        after.iter().find(|r| r.uid == 9),
        Some(&nine),
        "B's UID 9 is unchanged"
    );
    let server_b: Vec<RemoteFlags> = imap
        .mailbox()
        .messages("B")
        .await
        .iter()
        .map(|m| remote_flags(m.uid, &m.flags))
        .collect();
    assert_eq!(
        after, server_b,
        "B matches the server, its own flag included"
    );
}

/// The first UID of [`big_synced`]'s folder: ten digits, so each UID in a
/// `VANISHED` list takes 11 bytes with its comma.
const BIG_BASE: u32 = 1_000_000_000;

/// A folder of `count` messages from UID [`BIG_BASE`] up, synced once more
/// so its mod-sequence is stored. Storing them all would take the fake and
/// the store most of a minute, and the QRESYNC `SELECT` names the stored
/// range (`low:high`) rather than each UID, so its answer is the same with a
/// sample stored: the first sync fetches the newest message, and the oldest
/// plus pairs of neighbours every 50 UIDs are stored as copies of it under
/// the server's UIDs. The compare that follows checks each against the server
/// and stores the mod-sequence, as after a real first sync.
async fn big_synced(count: u32) -> (FakeImap, Store, AccountId, FolderId) {
    let imap = FakeImap::builder()
        .user(USER, PASSWORD)
        .folder(INBOX, Vec::new())
        .start()
        .await
        .expect("fake imap starts");
    imap.mailbox().set_uidnext(INBOX, BIG_BASE).await;
    for n in 0..count {
        imap.mailbox()
            .deliver(INBOX, raw(usize::try_from(n).expect("fits")))
            .await;
    }
    let (store, account, folder) = setup();
    let events = Events::default();
    let mut session = connect_flooded(&imap).await;
    let config = SyncConfig {
        initial_count: 1,
        ..SyncConfig::default()
    };
    let mut syncer = FolderSyncer::new(&store, &mut session, &events, account, config);
    syncer.sync_folder(folder).await.expect("first sync");
    let newest = store
        .list_messages(folder, 1, 0)
        .expect("messages")
        .remove(0)
        .details;
    let copies: Vec<_> = (0..count)
        .filter(|n| n % 50 < 2)
        .map(|n| {
            let mut copy = newest.clone();
            copy.uid = BIG_BASE + n;
            copy
        })
        .collect();
    store.upsert_message_headers(&copies).expect("copies");
    let report = sync_changes(&store, &mut session, &events, account, folder).await;
    assert_eq!(report.strategy, Strategy::Compare);
    let stored = stored_uids(&store, folder);
    assert_eq!(stored.len(), copies.len() + 1);
    assert_eq!(stored.first(), Some(&BIG_BASE));
    assert_eq!(stored.last(), Some(&(BIG_BASE + count - 1)));
    assert!(stored_modseq(&store, folder).is_some());
    (imap, store, account, folder)
}

fn stored_uids(store: &Store, folder: FolderId) -> Vec<u32> {
    let mut uids = store.list_uids(folder).expect("uids");
    uids.sort_unstable();
    uids
}

/// Which of `stored` the server still has: what a sync should leave.
async fn still_on_server(imap: &FakeImap, stored: &[u32]) -> Vec<u32> {
    let server: std::collections::HashSet<u32> = imap
        .mailbox()
        .messages(INBOX)
        .await
        .iter()
        .map(|m| m.uid)
        .collect();
    stored
        .iter()
        .copied()
        .filter(|uid| server.contains(uid))
        .collect()
}

/// Expunges every other message of a [`big_synced`] folder (the first, the
/// third, ...), so no two gone UIDs are adjacent, and returns how long the
/// `* VANISHED (EARLIER)` line that lists them is, CRLF included.
async fn expunge_every_other(imap: &FakeImap, count: u32) -> usize {
    let gone: Vec<u32> = (0..count).step_by(2).map(|n| BIG_BASE + n).collect();
    for uid in &gone {
        imap.mailbox().expunge(INBOX, *uid).await;
    }
    let list: Vec<String> = gone.iter().map(u32::to_string).collect();
    format!("* VANISHED (EARLIER) {}\r\n", list.join(",")).len()
}

/// #1752: a QRESYNC SELECT whose `VANISHED (EARLIER)` line is over the
/// 64 KiB line cap (6 500 non-adjacent UIDs, about 70 KiB, after the usual
/// untagged lines) fails once and forgets the stored mod-sequence; the next
/// sync compares in windows and catches up, and the one after that uses
/// QRESYNC again. Before the fix the mod-sequence was kept, so every later
/// sync sent the same SELECT and failed the same way.
#[tokio::test]
async fn a_qresync_vanished_line_over_the_line_cap_falls_back_to_one_compare() {
    const COUNT: u32 = 13_000;
    let (imap, store, account, folder) = big_synced(COUNT).await;
    let line = expunge_every_other(&imap, COUNT).await;
    let cap = Limits::default().max_line;
    assert!(line > cap && line < cap + cap / 8, "{line} against {cap}");
    let before = stored_uids(&store, folder);
    let kept = still_on_server(&imap, &before).await;
    assert!(!kept.is_empty() && kept.len() < before.len());
    let events = Events::default();

    let mut session = connect_flooded(&imap).await;
    let failed = FolderSyncer::new(
        &store,
        &mut session,
        &events,
        account,
        SyncConfig::default(),
    )
    .sync_changes(folder)
    .await;
    assert!(
        matches!(failed, Err(SyncError::Imap(ImapError::LineTooLong))),
        "{failed:?}"
    );
    assert_eq!(stored_modseq(&store, folder), None, "forgotten");
    assert_eq!(stored_uids(&store, folder), before, "nothing applied");

    // A fresh connection, as the pool opens after `LineTooLong`.
    let mut session = connect_flooded(&imap).await;
    let report = sync_changes(&store, &mut session, &events, account, folder).await;
    assert_eq!(report.strategy, Strategy::Compare);
    assert_eq!(stored_uids(&store, folder), kept);
    assert!(stored_modseq(&store, folder).is_some(), "stored again");

    imap.mailbox().add_flag(INBOX, kept[0], FLAGGED).await;
    let report = sync_changes(&store, &mut session, &events, account, folder).await;
    assert_eq!(report.strategy, Strategy::Qresync);
    assert_eq!(report.changed, 1);
    assert_eq!(stored_uids(&store, folder), kept);
}

/// #1752: a `VANISHED (EARLIER)` line just under the line cap is read as
/// usual: the stored UIDs in it are removed and the mod-sequence is kept.
#[tokio::test]
async fn a_qresync_vanished_line_just_under_the_line_cap_syncs_as_usual() {
    const COUNT: u32 = 11_900;
    let (imap, store, account, folder) = big_synced(COUNT).await;
    let line = expunge_every_other(&imap, COUNT).await;
    let cap = Limits::default().max_line;
    assert!(line > cap - cap / 64 && line < cap, "{line} against {cap}");
    let before = stored_uids(&store, folder);
    let kept = still_on_server(&imap, &before).await;
    assert!(!kept.is_empty() && kept.len() < before.len());
    let events = Events::default();

    let mut session = connect_flooded(&imap).await;
    let report = sync_changes(&store, &mut session, &events, account, folder).await;
    assert_eq!(report.strategy, Strategy::Qresync);
    assert_eq!(stored_uids(&store, folder), kept);
    assert_eq!(
        stored_modseq(&store, folder),
        imap.mailbox()
            .highest_modseq(INBOX)
            .await
            .and_then(|m| i64::try_from(m).ok())
    );
}

/// #1752: a QRESYNC SELECT that fails for another reason (an answer that
/// isn't IMAP, a refusal) keeps the stored mod-sequence, so the next sync
/// uses QRESYNC again.
#[tokio::test]
async fn a_qresync_select_failing_otherwise_keeps_the_modseq() {
    let cases = [
        Fault::MalformedReplyOnce("(QRESYNC".into()),
        Fault::RefuseCommand {
            folder: None,
            text: "(QRESYNC".into(),
        },
    ];
    for fault in cases {
        let imap = fake(10, None, &[]).await;
        let (store, account, folder) = setup();
        let events = Events::default();
        let mut session = connect(&imap).await;
        synced(&store, &mut session, &events, account, folder).await;
        let modseq = stored_modseq(&store, folder);
        assert!(modseq.is_some(), "{fault:?}");
        imap.mailbox().add_flag(INBOX, 2, FLAGGED).await;
        let before = store_state(&store, folder);

        let faulty = FakeImap::builder()
            .user(USER, PASSWORD)
            .mailbox(imap.mailbox())
            .fault(fault.clone())
            .start()
            .await
            .expect("faulty imap starts");
        let mut broken = connect(&faulty).await;
        let failed =
            FolderSyncer::new(&store, &mut broken, &events, account, SyncConfig::default())
                .sync_changes(folder)
                .await;
        assert!(
            matches!(
                failed,
                Err(SyncError::Imap(
                    ImapError::Protocol | ImapError::CommandFailed
                ))
            ),
            "{fault:?}: {failed:?}"
        );
        assert_eq!(stored_modseq(&store, folder), modseq, "{fault:?}: kept");
        assert_eq!(store_state(&store, folder), before, "{fault:?}");

        let mut session = connect(&imap).await;
        let report = sync_changes(&store, &mut session, &events, account, folder).await;
        assert_eq!(report.strategy, Strategy::Qresync, "{fault:?}");
        assert_eq!(
            store_state(&store, folder),
            server_state(&imap).await,
            "{fault:?}"
        );
    }
}

/// A CONDSTORE check whose UID SEARCH gets no answer of its own (only an
/// ESEARCH for another tag) keeps every stored message: what the server
/// holds is unknown, not empty (#1753, #1922 review).
#[tokio::test]
async fn a_condstore_check_with_no_search_answer_deletes_nothing() {
    let imap = FakeImap::builder()
        .user(USER, PASSWORD)
        .folder(INBOX, raws(10))
        .quirk(Quirk::NoQresync)
        .start()
        .await
        .expect("fake imap starts");
    let (store, account, folder) = setup();
    let events = Events::default();
    let mut session = connect(&imap).await;
    synced(&store, &mut session, &events, account, folder).await;

    let unanswering = FakeImap::builder()
        .user(USER, PASSWORD)
        .mailbox(imap.mailbox())
        .quirk(Quirk::NoQresync)
        .quirk(Quirk::EsearchOtherTag)
        .start()
        .await
        .expect("unanswering imap starts");
    let mut session = connect(&unanswering).await;
    let report = sync_changes(&store, &mut session, &events, account, folder).await;
    assert_eq!(report.strategy, Strategy::Condstore);
    assert_eq!(
        store.list_uids(folder).expect("uids"),
        (1..=10).collect::<Vec<u32>>()
    );
}

/// #2681: a CONDSTORE check whose every UID SEARCH window, below `EXISTS`,
/// is answered with an empty `* SEARCH` keeps every stored message. Such a
/// window can't match nothing (RFC 3501 §6.4.4, §7.3.1), so the answer is
/// broken, not "the folder is empty". Before the fix every stored message
/// was deleted and never fetched again.
#[tokio::test]
async fn a_condstore_check_answered_with_an_empty_search_deletes_nothing() {
    let imap = FakeImap::builder()
        .user(USER, PASSWORD)
        .folder(INBOX, raws(10))
        .quirk(Quirk::NoQresync)
        .start()
        .await
        .expect("fake imap starts");
    let (store, account, folder) = setup();
    let events = Events::default();
    let mut session = connect(&imap).await;
    synced(&store, &mut session, &events, account, folder).await;

    let empty = FakeImap::builder()
        .user(USER, PASSWORD)
        .mailbox(imap.mailbox())
        .quirk(Quirk::NoQresync)
        .quirk(Quirk::SearchAnswersEmpty)
        .start()
        .await
        .expect("empty-answering imap starts");
    let mut session = connect(&empty).await;
    let report = sync_changes(&store, &mut session, &events, account, folder).await;
    assert_eq!(report.strategy, Strategy::Condstore);
    assert_eq!(
        store.list_uids(folder).expect("uids"),
        (1..=10).collect::<Vec<u32>>()
    );
}

/// #1753: an IMAP4rev2 server answers `UID SEARCH` with `* ESEARCH`, not
/// `* SEARCH` (RFC 9051 §6.4.4, §7.3.4). Before the fix every search read
/// as empty: the first sync stored nothing, new mail never came, and the
/// CONDSTORE expunge check took every stored message as gone.
#[tokio::test]
async fn each_strategy_reads_an_esearch_answer() {
    for (quirk, strategy) in STRATEGIES {
        let mut builder = FakeImap::builder()
            .user(USER, PASSWORD)
            .folder(INBOX, raws(10))
            .quirk(Quirk::Esearch);
        if let Some(quirk) = quirk {
            builder = builder.quirk(quirk);
        }
        let imap = builder.start().await.expect("fake imap starts");
        let mailbox = imap.mailbox();
        let (store, account, folder) = setup();
        let events = Events::default();
        let mut session = connect(&imap).await;
        synced(&store, &mut session, &events, account, folder).await;
        assert_eq!(
            store.list_uids(folder).expect("uids"),
            (1..=10).collect::<Vec<u32>>(),
            "{quirk:?}"
        );

        mailbox.deliver(INBOX, raw(11)).await;
        mailbox.expunge(INBOX, 5).await;
        let report = sync_changes(&store, &mut session, &events, account, folder).await;
        assert_eq!((report.strategy, report.new), (strategy, 1), "{quirk:?}");
        assert_eq!(
            store.list_uids(folder).expect("uids"),
            [1, 2, 3, 4, 6, 7, 8, 9, 10, 11],
            "{quirk:?}"
        );
    }
}

// ---- #1923: a UID SEARCH window with no answer is unknown, not empty ----

/// The UIDs the fake server holds in the Inbox, ascending.
async fn server_uids(imap: &FakeImap) -> Vec<u32> {
    imap.mailbox()
        .messages(INBOX)
        .await
        .iter()
        .map(|m| m.uid)
        .collect()
}

/// A second server on `imap`'s mailbox with `quirks` and `faults`.
async fn sharing(imap: &FakeImap, quirks: &[Quirk], faults: &[Fault]) -> FakeImap {
    let mut builder = FakeImap::builder()
        .user(USER, PASSWORD)
        .mailbox(imap.mailbox());
    for quirk in quirks {
        builder = builder.quirk(*quirk);
    }
    for fault in faults {
        builder = builder.fault(fault.clone());
    }
    builder.start().await.expect("fake imap starts")
}

/// Delivers messages `numbers` at UID `from` on (raising `UIDNEXT` first).
async fn deliver_at(imap: &FakeImap, from: u32, numbers: std::ops::RangeInclusive<usize>) {
    let mailbox = imap.mailbox();
    mailbox.set_uidnext(INBOX, from).await;
    for n in numbers {
        mailbox.deliver(INBOX, raw(n)).await;
    }
}

/// #1923, #1932: the new-mail search of a folder with a message count gets
/// no answer (a window of sequence numbers below `EXISTS` can't be empty,
/// RFC 9051 §2.3.1.2). The UIDs are read with `UID FETCH` instead, whose
/// reply is reliable (RFC 9051 §6.4.5): the sync succeeds and stores the new
/// mail, and `UIDNEXT` moves past what the FETCH returned. Before #1923 the
/// window read as empty, `UIDNEXT` moved past the new mail and it was never
/// stored.
#[tokio::test]
async fn new_mail_behind_an_unanswered_search_is_read_with_fetch() {
    for quirk in [None, Some(Quirk::NoQresync), Some(Quirk::NoCondstore)] {
        let imap = fake(10, quirk, &[]).await;
        let (store, account, folder) = setup();
        let events = Events::default();
        let mut session = connect(&imap).await;
        synced(&store, &mut session, &events, account, folder).await;
        imap.mailbox().deliver(INBOX, raw(11)).await;
        imap.mailbox().deliver(INBOX, raw(12)).await;

        let quirks: Vec<Quirk> = quirk.into_iter().collect();
        // Under CONDSTORE the expunge check asks the same window first
        // (and, unanswered, takes nothing as expunged, #1753): both go
        // unanswered, the second fault matching the second search.
        let mut faults = vec![Fault::SearchWithoutAnswerOnce("UID SEARCH".into())];
        if quirk == Some(Quirk::NoQresync) {
            faults.push(Fault::SearchWithoutAnswerOnce("SEARCH 1:".into()));
        }
        let unanswering = sharing(&imap, &quirks, &faults).await;
        let mut session = connect(&unanswering).await;
        let report = sync_changes(&store, &mut session, &events, account, folder).await;
        assert_eq!(report.new, 2, "{quirk:?}");
        assert_eq!(
            store.list_uids(folder).expect("uids"),
            server_uids(&imap).await,
            "{quirk:?}"
        );
        let uidnext = stored_uidnext(&store, folder);
        let report = sync_changes(&store, &mut session, &events, account, folder).await;
        assert_eq!(report.new, 0, "{quirk:?}");
        assert_eq!(stored_uidnext(&store, folder), uidnext, "{quirk:?}");
    }
}

/// #1932: the fallback `UID FETCH` gets no answer either (it is refused): the
/// sync fails and keeps the stored `UIDNEXT`, so the next one stores the new
/// mail.
#[tokio::test]
async fn new_mail_with_no_search_answer_and_a_refused_fetch_waits_for_the_next_sync() {
    let imap = fake(10, None, &[]).await;
    let (store, account, folder) = setup();
    let events = Events::default();
    let mut session = connect(&imap).await;
    synced(&store, &mut session, &events, account, folder).await;
    let uidnext = stored_uidnext(&store, folder);
    imap.mailbox().deliver(INBOX, raw(11)).await;
    imap.mailbox().deliver(INBOX, raw(12)).await;

    let broken = sharing(
        &imap,
        &[],
        &[
            Fault::SearchWithoutAnswerOnce("UID SEARCH".into()),
            Fault::RefuseCommand {
                folder: None,
                text: "FETCH 11:".into(),
            },
        ],
    )
    .await;
    let mut session = connect(&broken).await;
    let failed = FolderSyncer::new(
        &store,
        &mut session,
        &events,
        account,
        SyncConfig::default(),
    )
    .sync_changes(folder)
    .await;
    assert!(failed.is_err(), "{failed:?}");
    assert_eq!(stored_uidnext(&store, folder), uidnext);
    assert_eq!(
        store.list_uids(folder).expect("uids"),
        (1..=10).collect::<Vec<u32>>()
    );

    let mut session = connect(&imap).await;
    let report = sync_changes(&store, &mut session, &events, account, folder).await;
    assert_eq!(report.new, 2);
}

/// #1932 review: the fallback `UID FETCH` sends a response for new mail that
/// can't be read. With its UID, that message is fetched like the others;
/// without one, the sync fails and keeps the stored `UIDNEXT`, so the next
/// sync stores it. Before the fix the unreadable one was left out, `UIDNEXT`
/// moved past it and it was never stored.
#[tokio::test]
async fn an_unreadable_fetch_reply_behind_an_unanswered_search_loses_no_mail() {
    for keep_uid in [true, false] {
        for quirk in [None, Some(Quirk::NoQresync), Some(Quirk::NoCondstore)] {
            let imap = fake(10, quirk, &[]).await;
            let (store, account, folder) = setup();
            let events = Events::default();
            let mut session = connect(&imap).await;
            synced(&store, &mut session, &events, account, folder).await;
            let uidnext = stored_uidnext(&store, folder);
            imap.mailbox().deliver(INBOX, raw(11)).await;
            imap.mailbox().deliver(INBOX, raw(12)).await;

            let quirks: Vec<Quirk> = quirk.into_iter().collect();
            let mut faults = vec![Fault::SearchWithoutAnswerOnce("UID SEARCH".into())];
            if quirk == Some(Quirk::NoQresync) {
                faults.push(Fault::SearchWithoutAnswerOnce("SEARCH 1:".into()));
            }
            let unanswering = sharing(&imap, &quirks, &faults).await;
            imap.mailbox().unreadable_flags_once(11, keep_uid).await;
            let mut session = connect(&unanswering).await;
            let result = FolderSyncer::new(
                &store,
                &mut session,
                &events,
                account,
                SyncConfig::default(),
            )
            .sync_changes(folder)
            .await;
            if keep_uid {
                assert!(result.is_ok(), "{quirk:?}: {result:?}");
            } else {
                assert!(result.is_err(), "{quirk:?}: {result:?}");
                assert_eq!(stored_uidnext(&store, folder), uidnext, "{quirk:?}");
                let mut session = connect(&imap).await;
                sync_changes(&store, &mut session, &events, account, folder).await;
            }
            assert_eq!(
                store.list_uids(folder).expect("uids"),
                (1..=12).collect::<Vec<u32>>(),
                "{quirk:?}, keep_uid {keep_uid}"
            );
        }
    }
}

/// #1923: the upward UID scan of a folder with no message count stops at a
/// window with an unknown answer: the UIDs below it are stored, the stored
/// `UIDNEXT` is that window's bottom, and the next sync stores the rest.
/// Before the fix the scan went on past the window: `UIDNEXT` moved above
/// UID 5000 and it was never stored.
#[tokio::test]
async fn the_uid_scan_stored_up_to_an_unanswered_window_resumes_there() {
    let imap = fake(10, Some(Quirk::NoQresync), &[]).await;
    let (store, account, folder) = setup();
    let events = Events::default();
    let mut session = connect(&imap).await;
    synced(&store, &mut session, &events, account, folder).await;
    // Windows from UID 11: 11:4106, 4107:8202 and 8203:9000.
    imap.mailbox().deliver(INBOX, raw(11)).await;
    deliver_at(&imap, 5000, 12..=12).await;
    deliver_at(&imap, 9000, 13..=13).await;

    let liar = sharing(
        &imap,
        &[Quirk::NoQresync],
        &[
            Fault::SelectExistsOnce(None),
            Fault::EsearchUnreadableOnce("UID 4107:".into()),
        ],
    )
    .await;
    let mut session = connect(&liar).await;
    let report = sync_changes(&store, &mut session, &events, account, folder).await;
    assert_eq!(report.new, 1);
    assert_eq!(
        store.list_uids(folder).expect("uids"),
        (1..=11).collect::<Vec<u32>>()
    );
    assert_eq!(stored_uidnext(&store, folder), Some(4107));

    let mut session = connect(&liar).await;
    let report = sync_changes(&store, &mut session, &events, account, folder).await;
    assert_eq!(report.new, 2);
    assert_eq!(
        store.list_uids(folder).expect("uids"),
        server_uids(&imap).await
    );
}

/// #1923 review: windows answered empty below the unknown one are progress
/// too: the sync succeeds and resumes at the unknown window, rather than
/// failing and asking the empty windows again.
#[tokio::test]
async fn empty_windows_below_an_unanswered_one_are_not_asked_again() {
    let imap = fake(10, Some(Quirk::NoQresync), &[]).await;
    let (store, account, folder) = setup();
    let events = Events::default();
    let mut session = connect(&imap).await;
    synced(&store, &mut session, &events, account, folder).await;
    // Windows from UID 11: 11:4106 (empty), 4107:8202 and 8203:9000.
    deliver_at(&imap, 5000, 12..=12).await;
    deliver_at(&imap, 9000, 13..=13).await;

    let liar = sharing(
        &imap,
        &[Quirk::NoQresync],
        &[
            Fault::SelectExistsOnce(None),
            Fault::EsearchUnreadableOnce("UID 4107:".into()),
        ],
    )
    .await;
    let mut session = connect(&liar).await;
    let report = sync_changes(&store, &mut session, &events, account, folder).await;
    assert_eq!(report.new, 0);
    assert_eq!(stored_uidnext(&store, folder), Some(4107));

    let mut session = connect(&liar).await;
    let report = sync_changes(&store, &mut session, &events, account, folder).await;
    assert_eq!(report.new, 2);
    assert_eq!(
        store.list_uids(folder).expect("uids"),
        server_uids(&imap).await
    );
}

/// #1923: an IMAP4rev1 server that leaves out an empty `* SEARCH` (RFC 3501
/// asks for it, some servers don't send it) doesn't stall a folder whose
/// UID windows hold no new mail: no answer there is nothing found.
#[tokio::test]
async fn a_rev1_server_leaving_out_empty_answers_still_syncs() {
    let imap = fake(0, Some(Quirk::NoQresync), &[]).await;
    let (store, account, folder) = setup();
    let events = Events::default();
    let mut session = connect(&imap).await;
    FolderSyncer::new(
        &store,
        &mut session,
        &events,
        account,
        SyncConfig::default(),
    )
    .sync_folder(folder)
    .await
    .expect("first sync");
    // UIDs used and expunged since: new UIDs, no new mail, in 3 windows.
    imap.mailbox().deliver(INBOX, raw(1)).await;
    imap.mailbox().expunge(INBOX, 1).await;
    imap.mailbox().set_uidnext(INBOX, 9000).await;

    let silent = sharing(
        &imap,
        &[Quirk::NoQresync, Quirk::SearchWithoutAnswer],
        &[Fault::SelectExistsOnce(None)],
    )
    .await;
    let skip = silent.received_commands().await.len();
    let mut session = connect(&silent).await;
    FolderSyncer::new(
        &store,
        &mut session,
        &events,
        account,
        SyncConfig::default(),
    )
    .sync_changes(folder)
    .await
    .expect("syncs");
    assert!(
        uid_searches_after(&silent, skip).await > 0,
        "the windows were asked"
    );
    assert_eq!(stored_uidnext(&store, folder), Some(9000));
    assert!(store.list_uids(folder).expect("uids").is_empty());
}

/// #1923: the first sync's scan stops at a window with an unknown answer and
/// stores only what is above it, so `load_older` (which pages below the
/// oldest stored UID) then reads the window: nothing is skipped. Before the
/// fix the scan went on below the window and stored UIDs 1..10, and the
/// messages in it were never stored.
#[tokio::test]
async fn a_first_sync_stopped_at_an_unanswered_window_leaves_no_gap() {
    let imap = fake(10, None, &[]).await;
    // UID windows from 9004: 4909:9004, 813:4908 and 1:812.
    deliver_at(&imap, 3000, 11..=15).await;
    deliver_at(&imap, 9000, 16..=20).await;
    let faulty = sharing(
        &imap,
        &[],
        &[
            Fault::SelectExistsOnce(None),
            Fault::EsearchUnreadableOnce("UID 813:".into()),
        ],
    )
    .await;
    let (store, account, folder) = setup();
    let events = Events::default();
    let mut session = connect(&faulty).await;
    FolderSyncer::new(
        &store,
        &mut session,
        &events,
        account,
        SyncConfig::default(),
    )
    .sync_folder(folder)
    .await
    .expect("first sync");
    assert_eq!(
        store.list_uids(folder).expect("uids"),
        (9000..=9004).collect::<Vec<u32>>()
    );

    let mut session = connect(&faulty).await;
    FolderSyncer::new(
        &store,
        &mut session,
        &events,
        account,
        SyncConfig::default(),
    )
    .load_older(folder, 200)
    .await
    .expect("load older");
    assert_eq!(
        store.list_uids(folder).expect("uids"),
        server_uids(&imap).await
    );
}

/// #1923, #1932: a first sync whose first window gets no answer reads the
/// UIDs with `UID FETCH` instead (RFC 9051 §6.4.5) and stores the mail.
/// Before #1932 it made no progress: an error, nothing stored, tried again.
#[tokio::test]
async fn a_first_sync_with_no_answer_at_all_stores_the_mail() {
    let imap = fake(
        10,
        None,
        &[Fault::SearchWithoutAnswerOnce("UID SEARCH".into())],
    )
    .await;
    let (store, account, folder) = setup();
    let events = Events::default();
    let mut session = connect(&imap).await;
    let report = sync_changes(&store, &mut session, &events, account, folder).await;
    assert_eq!((report.strategy, report.new), (Strategy::Initial, 10));
    assert_eq!(
        store.list_uids(folder).expect("uids"),
        (1..=10).collect::<Vec<u32>>()
    );
}

/// #1923, #1932: the cost. A window with an unknown answer at the top of a
/// folder costs 1 `UID SEARCH`, not 3: before #1923 the scan never stopped
/// early and walked every window down to 1. The UIDs are then read with one
/// `UID FETCH` per window of the same size, and they are the real, sparse
/// ones, not a count of numbers.
#[tokio::test]
async fn an_unanswered_top_window_costs_one_search() {
    let imap = fake(10, None, &[]).await;
    // UID windows from 9004: 4909:9004, 813:4908 and 1:812.
    deliver_at(&imap, 3000, 11..=15).await;
    deliver_at(&imap, 9000, 16..=20).await;
    let unreadable = sharing(
        &imap,
        &[Quirk::EsearchUnreadable],
        &[Fault::SelectExistsOnce(None)],
    )
    .await;
    let (store, account, folder) = setup();
    let events = Events::default();
    let skip = unreadable.received_commands().await.len();
    let skip_sets = unreadable.received_uid_fetch_sets().await.len();
    let mut session = connect(&unreadable).await;
    FolderSyncer::new(
        &store,
        &mut session,
        &events,
        account,
        SyncConfig::default(),
    )
    .sync_changes(folder)
    .await
    .expect("first sync");
    assert_eq!(uid_searches_after(&unreadable, skip).await, 1);
    let sets = unreadable.received_uid_fetch_sets().await;
    assert_eq!(
        sets.iter().skip(skip_sets).take(3).collect::<Vec<_>>(),
        ["4909:9004", "813:4908", "1:812"]
    );
    let mut expected: Vec<u32> = (1..=10).chain(3000..=3004).chain(9000..=9004).collect();
    expected.sort_unstable();
    assert_eq!(store.list_uids(folder).expect("uids"), expected);
    assert_eq!(expected, server_uids(&imap).await);
}

/// How many `UID FETCH ... (UID FLAGS)` the server got from `skip` FETCH
/// commands on: the fallback's reads, not the header fetches.
async fn flag_fetches_after(imap: &FakeImap, skip: usize) -> usize {
    imap.received_fetch_items()
        .await
        .iter()
        .skip(skip)
        .filter(|items| *items == "(UID FLAGS)")
        .count()
}

/// #1932: a server that never answers `UID SEARCH` (an IMAP4rev2 one that
/// leaves out the empty `* ESEARCH`). The first sync reads the newest UIDs
/// with `UID FETCH`, stores the newest `initial_count` of them (one window,
/// not the whole folder) and records `UIDNEXT`, and the next sync is no
/// longer a first sync. Before the fix it failed with `SearchUnanswered`
/// every time and the account never got any mail.
#[tokio::test]
async fn a_first_sync_behind_an_unanswered_search_is_read_with_fetch() {
    for (initial_count, expected) in [(200, 1..=10), (4, 7..=10)] {
        let imap = fake(10, None, &[]).await;
        let silent = sharing(
            &imap,
            &[Quirk::SearchWithoutAnswer, Quirk::Imap4Rev2Only],
            &[],
        )
        .await;
        let (store, account, folder) = setup();
        let events = Events::default();
        let skip = silent.received_fetch_items().await.len();
        let mut session = connect(&silent).await;
        let config = SyncConfig {
            initial_count,
            ..SyncConfig::default()
        };
        let mut syncer = FolderSyncer::new(&store, &mut session, &events, account, config);
        let new = syncer.sync_folder(folder).await.expect("first sync");
        assert_eq!(new, expected.clone().count(), "{initial_count}");
        assert_eq!(
            store.list_uids(folder).expect("uids"),
            expected.collect::<Vec<u32>>(),
            "{initial_count}"
        );
        assert_eq!(
            flag_fetches_after(&silent, skip).await,
            1,
            "{initial_count}"
        );
        assert_eq!(stored_uidnext(&store, folder), Some(11), "{initial_count}");
        let report = syncer.sync_changes(folder).await.expect("next sync");
        assert_ne!(report.strategy, Strategy::Initial, "{initial_count}");
        // A refresh fills in the newest through the same fallback, and
        // fetches none of the mail already stored again.
        let filled = syncer.sync_folder(folder).await.expect("refresh");
        assert_eq!(filled, 0, "{initial_count}");
    }
}

/// #1932 review: a sparse folder (30 messages at UIDs 1,999,970 up) behind a
/// search with no answer. Once the FETCH has found as many UIDs as SELECT's
/// `EXISTS`, the rest of the folder holds none, so it stops: one window, not
/// the ~489 down to UID 1 it sent before, on every first sync and refresh.
#[tokio::test]
async fn the_fetch_fallback_stops_once_it_has_found_every_message() {
    let imap = fake(0, None, &[]).await;
    deliver_at(&imap, 1_999_970, 1..=30).await;
    let silent = sharing(
        &imap,
        &[Quirk::SearchWithoutAnswer, Quirk::Imap4Rev2Only],
        &[],
    )
    .await;
    let (store, account, folder) = setup();
    let events = Events::default();
    let mut session = connect(&silent).await;
    FolderSyncer::new(
        &store,
        &mut session,
        &events,
        account,
        SyncConfig::default(),
    )
    .sync_folder(folder)
    .await
    .expect("first sync");
    assert_eq!(
        store.list_uids(folder).expect("uids"),
        (1_999_970..=1_999_999).collect::<Vec<u32>>()
    );
    assert_eq!(flag_fetches_after(&silent, 0).await, 1);
}

/// #1932 review: the FETCH fallback reaches its window cap with nothing
/// found while SELECT said the folder holds mail (10 messages at UIDs 1..10,
/// `UIDNEXT` 5,000,000: more than 1024 windows of 4096 UIDs). That is no
/// answer, not an empty folder: the sync fails with `SearchUnanswered` and
/// nothing is stored, rather than a first sync that reports success with no
/// mail and a `load_older` that reads as the end of the folder.
#[tokio::test]
async fn the_fetch_fallback_at_its_cap_with_mail_on_the_server_is_no_answer() {
    let imap = fake(10, None, &[]).await;
    imap.mailbox().set_uidnext(INBOX, 5_000_000).await;
    let silent = sharing(
        &imap,
        &[Quirk::SearchWithoutAnswer, Quirk::Imap4Rev2Only],
        &[],
    )
    .await;
    let (store, account, folder) = setup();
    let events = Events::default();
    let mut session = connect(&silent).await;
    let failed = FolderSyncer::new(
        &store,
        &mut session,
        &events,
        account,
        SyncConfig::default(),
    )
    .sync_folder(folder)
    .await;
    assert!(
        matches!(failed, Err(SyncError::SearchUnanswered)),
        "{failed:?}"
    );
    assert!(store.list_uids(folder).expect("uids").is_empty());
    assert_eq!(flag_fetches_after(&silent, 0).await, 1024);
}

/// #1932: a server whose search answers is unchanged: no `UID FETCH` of the
/// UIDs is added to its first sync.
#[tokio::test]
async fn an_answered_first_sync_sends_no_fallback_fetch() {
    let imap = fake(10, None, &[]).await;
    let (store, account, folder) = setup();
    let events = Events::default();
    let mut session = connect(&imap).await;
    FolderSyncer::new(
        &store,
        &mut session,
        &events,
        account,
        SyncConfig::default(),
    )
    .sync_folder(folder)
    .await
    .expect("first sync");
    assert_eq!(flag_fetches_after(&imap, 0).await, 0);
    assert_eq!(
        store.list_uids(folder).expect("uids"),
        (1..=10).collect::<Vec<u32>>()
    );
}

/// #1932: "load older" on a server that never answers `UID SEARCH` reads
/// the page below the oldest stored UID with `UID FETCH`, stores it and
/// moves the floor, as with an answered search: two pages reach UID 1.
#[tokio::test]
async fn load_older_behind_an_unanswered_search_is_read_with_fetch() {
    let imap = fake(10, None, &[]).await;
    let (store, account, folder) = setup();
    let events = Events::default();
    let mut session = connect(&imap).await;
    let config = SyncConfig {
        initial_count: 4,
        ..SyncConfig::default()
    };
    FolderSyncer::new(&store, &mut session, &events, account, config)
        .sync_folder(folder)
        .await
        .expect("first sync");
    assert_eq!(
        store.list_uids(folder).expect("uids"),
        (7..=10).collect::<Vec<u32>>()
    );

    let silent = sharing(
        &imap,
        &[Quirk::SearchWithoutAnswer, Quirk::Imap4Rev2Only],
        &[],
    )
    .await;
    for (page, expected) in [(1, 4..=10), (2, 1..=10)] {
        let skip = silent.received_uid_fetch_sets().await.len();
        let mut session = connect(&silent).await;
        let loaded = FolderSyncer::new(&store, &mut session, &events, account, config)
            .load_older(folder, 3)
            .await
            .expect("load older");
        assert_eq!(loaded, 3, "page {page}");
        assert_eq!(
            store.list_uids(folder).expect("uids"),
            expected.collect::<Vec<u32>>(),
            "page {page}"
        );
        // The fallback read below the floor, from just under it.
        let sets = silent.received_uid_fetch_sets().await;
        let high = if page == 1 { 6 } else { 3 };
        assert_eq!(
            sets.get(skip).map(String::as_str),
            Some(format!("1:{high}").as_str()),
            "page {page}"
        );
    }
    assert_eq!(
        store.paging_floor_uid(folder).expect("floor"),
        Some(1),
        "the floor moved down to the oldest page"
    );
}

/// #1932: the fallback `UID FETCH` of a first sync answers with a response
/// that can't be read and has no UID, or is refused: the sync fails, nothing
/// is stored and the folder is not marked synced, so the next sync is a
/// first sync again and stores the mail.
#[tokio::test]
async fn an_unreadable_fetch_behind_an_unanswered_first_sync_stores_nothing() {
    for refused in [false, true] {
        let imap = fake(10, None, &[]).await;
        let mut faults = Vec::new();
        if refused {
            faults.push(Fault::RefuseCommand {
                folder: None,
                text: "(UID FLAGS)".into(),
            });
        } else {
            imap.mailbox().unreadable_flags_once(3, false).await;
        }
        let silent = sharing(
            &imap,
            &[Quirk::SearchWithoutAnswer, Quirk::Imap4Rev2Only],
            &faults,
        )
        .await;
        let (store, account, folder) = setup();
        let events = Events::default();
        let mut session = connect(&silent).await;
        let failed = FolderSyncer::new(
            &store,
            &mut session,
            &events,
            account,
            SyncConfig::default(),
        )
        .sync_folder(folder)
        .await;
        if refused {
            assert!(failed.is_err(), "{failed:?}");
        } else {
            assert!(
                matches!(failed, Err(SyncError::SearchUnanswered)),
                "{failed:?}"
            );
        }
        assert!(
            store.list_uids(folder).expect("uids").is_empty(),
            "{refused}"
        );
        // Not marked synced: the next sync is a first sync again. (The
        // SELECT already recorded `UIDNEXT` with the new `UIDVALIDITY`, as
        // before #1932; with nothing stored that is still a first sync.)

        let mut session = connect(&imap).await;
        let report = sync_changes(&store, &mut session, &events, account, folder).await;
        assert_eq!(
            (report.strategy, report.new),
            (Strategy::Initial, 10),
            "{refused}"
        );
    }
}

/// #1993: a server that answers SELECT with `UIDVALIDITY 0` (an
/// `nz-number` in RFC 9051 §9) and supports QRESYNC. QRESYNC needs a valid
/// UIDVALIDITY (RFC 7162 §3.2.5), so with 0 stored each sync takes a plain
/// SELECT and CONDSTORE, and keeps working; with 7 it is QRESYNC as before.
/// The expected strategy comes from the testkit's settings.
#[tokio::test]
async fn a_zero_uidvalidity_syncs_through_a_plain_select() {
    for (uidvalidity, strategy) in [(0, Strategy::Condstore), (7, Strategy::Qresync)] {
        let imap = fake(10, None, &[]).await;
        let mailbox = imap.mailbox();
        mailbox.set_uidvalidity(uidvalidity);
        let (store, account, folder) = setup();
        let events = Events::default();
        let mut session = connect(&imap).await;
        synced(&store, &mut session, &events, account, folder).await;
        assert!(stored_modseq(&store, folder).is_some(), "{uidvalidity}");
        let row = store.get_folder(folder).expect("folder").expect("exists");
        assert_eq!(row.details.uidvalidity, Some(i64::from(uidvalidity)));
        for uid in [3, 4] {
            mailbox.add_flag(INBOX, uid, FLAGGED).await;
            let report = sync_changes(&store, &mut session, &events, account, folder).await;
            assert_eq!(report.strategy, strategy, "{uidvalidity} {uid}");
            assert_eq!(
                store_state(&store, folder),
                server_state(&imap).await,
                "{uidvalidity} {uid}: the flag reached the store"
            );
        }
    }
}

/// #1993: a folder stored with `UIDVALIDITY 0` that comes back as 5 was
/// renumbered, and is cleared and fetched again once.
#[tokio::test]
async fn a_zero_uidvalidity_that_changes_is_a_renumbering() {
    let imap = fake(10, None, &[]).await;
    let mailbox = imap.mailbox();
    mailbox.set_uidvalidity(0);
    let (store, account, folder) = setup();
    let events = Events::default();
    let mut session = connect(&imap).await;
    synced(&store, &mut session, &events, account, folder).await;

    mailbox.set_uidvalidity(5);
    mailbox.replace_folder(INBOX, raws(3)).await;
    let report = sync_changes(&store, &mut session, &events, account, folder).await;
    assert_eq!((report.strategy, report.new), (Strategy::Initial, 3));
    assert_eq!(store.list_uids(folder).expect("uids"), [1, 2, 3]);
    let row = store.get_folder(folder).expect("folder").expect("exists");
    assert_eq!(row.details.uidvalidity, Some(5));
    let report = sync_changes(&store, &mut session, &events, account, folder).await;
    assert_ne!(report.strategy, Strategy::Initial, "cleared once only");
}

/// #1993, same root cause: `UIDNEXT 0` is also an `nz-number` (RFC 9051
/// §9). A server that reports it gets no error, first sync or incremental:
/// the UIDNEXT arithmetic saturates. That such a folder downloads nothing
/// new is a separate bug (#2065).
#[tokio::test]
async fn a_zero_uidnext_does_not_fail_the_sync() {
    for (quirk, _) in STRATEGIES {
        let imap = fake(5, quirk, &[]).await;
        imap.mailbox().report_uidnext(Some(0)).await;
        let (store, account, folder) = setup();
        let events = Events::default();
        let mut session = connect(&imap).await;
        let mut syncer = FolderSyncer::new(
            &store,
            &mut session,
            &events,
            account,
            SyncConfig::default(),
        );
        syncer.sync_folder(folder).await.expect("first sync");
        for _ in 0..2 {
            syncer.sync_changes(folder).await.expect("syncs changes");
        }
    }
}

/// #1994: an unreadable flags response with `uid 99` among its keywords
/// and the real `UID 12` after them: the compare takes 12 as present, keeps
/// it and deletes only the real expunge (UID 3). With `FLAGS` missing its
/// list (#2068 review), `uid` stands where an item name would, so no UID can
/// be trusted: the compare deletes nothing this time, 3 included.
#[tokio::test]
async fn a_uid_keyword_in_an_unreadable_fetch_deletes_nothing_else() {
    let all: Vec<u32> = (1..=12).collect();
    let without_3: Vec<u32> = all.iter().copied().filter(|uid| *uid != 3).collect();
    for (line, want) in [
        (
            "* 11 FETCH (FLAGS (\\Seen uid 99) UID 12 MODSEQ (x))",
            &without_3,
        ),
        ("* 11 FETCH (FLAGS \\Seen uid 99 UID 12)", &all),
    ] {
        let imap = fake(12, Some(Quirk::NoCondstore), &[]).await;
        let mailbox = imap.mailbox();
        let (store, account, folder) = setup();
        let events = Events::default();
        let mut session = connect(&imap).await;
        synced(&store, &mut session, &events, account, folder).await;

        mailbox.expunge(INBOX, 3).await;
        mailbox.replace_flags_line_once(12, line).await;
        let report = sync_changes(&store, &mut session, &events, account, folder).await;
        assert_eq!(report.strategy, Strategy::Compare, "{line}");
        assert_eq!(&store.list_uids(folder).expect("uids"), want, "{line}");
    }
}

/// #2682: a flags reply that names a stored UID but carries no FLAGS (only
/// MODSEQ, or nothing at all) says the message is still there. The compare
/// keeps it, deletes only the real expunge (UID 3), and reads its flags
/// again next time.
#[tokio::test]
async fn a_fetch_with_a_uid_but_no_flags_keeps_the_message() {
    for line in ["* 2 FETCH (UID 2 MODSEQ (12))", "* 2 FETCH (UID 2)"] {
        let imap = fake(5, Some(Quirk::NoCondstore), &[]).await;
        let mailbox = imap.mailbox();
        let (store, account, folder) = setup();
        let events = Events::default();
        let mut session = connect(&imap).await;
        synced(&store, &mut session, &events, account, folder).await;

        mailbox.expunge(INBOX, 3).await;
        mailbox.add_flag(INBOX, 2, FLAGGED).await;
        mailbox.replace_flags_line_once(2, line).await;
        let report = sync_changes(&store, &mut session, &events, account, folder).await;
        assert_eq!(report.strategy, Strategy::Compare, "{line}");
        assert_eq!(
            store.list_uids(folder).expect("uids"),
            [1, 2, 4, 5],
            "{line}"
        );
        sync_changes(&store, &mut session, &events, account, folder).await;
        assert_eq!(
            store_state(&store, folder),
            server_state(&imap).await,
            "{line}: its flags read again"
        );
    }
}

/// #3193: a QRESYNC SELECT whose answer holds a `* VANISHED` line that can't
/// be read (a UID of 0, RFC 9051 §9 `nz-number`; a range ending in 0) leaves
/// the session usable, and the sync falls back to comparing UIDs, which
/// removes what the server expunged, applies its flag change and stores its
/// mod-sequence. A readable line next to it (`5`, still on the server) is not
/// applied on its own. The sync after that uses QRESYNC again. On `main`
/// the line failed the SELECT with a parse error.
#[tokio::test]
async fn an_unreadable_vanished_line_falls_back_to_one_compare() {
    for lines in [
        "* VANISHED (EARLIER) 0\r\n",
        "* VANISHED (EARLIER) 5\r\n* VANISHED (EARLIER) 7:0\r\n",
    ] {
        let imap = fake(10, None, &[Fault::QresyncSelectLinesOnce(lines.into())]).await;
        let (store, account, folder) = setup();
        let events = Events::default();
        let mut session = connect(&imap).await;
        synced(&store, &mut session, &events, account, folder).await;

        imap.mailbox().expunge(INBOX, 3).await;
        imap.mailbox().add_flag(INBOX, 2, "\\Answered").await;
        let report = sync_changes(&store, &mut session, &events, account, folder).await;

        assert_eq!(report.strategy, Strategy::Compare, "{lines:?}");
        assert!(!session.is_poisoned(), "{lines:?}");
        let state = store_state(&store, folder);
        assert_eq!(state, server_state(&imap).await, "{lines:?}");
        assert!(!state.iter().any(|r| r.uid == 3), "{lines:?}");
        assert!(state.iter().any(|r| r.uid == 5), "{lines:?}");
        assert_eq!(
            stored_modseq(&store, folder),
            imap.mailbox()
                .highest_modseq(INBOX)
                .await
                .and_then(|m| i64::try_from(m).ok()),
            "{lines:?}"
        );
        let report = sync_changes(&store, &mut session, &events, account, folder).await;
        assert_eq!(report.strategy, Strategy::Qresync, "{lines:?}");
    }
}

/// No wait between header reads (#3219 review): each sync retries.
fn no_gap() -> SyncConfig {
    SyncConfig {
        header_retry_gap: std::time::Duration::ZERO,
        ..SyncConfig::default()
    }
}

/// [`sync_changes`] with [`no_gap`].
async fn sync_owed(
    store: &Store,
    session: &mut Session,
    events: &Events,
    account: AccountId,
    folder: FolderId,
) -> SyncReport {
    FolderSyncer::new(store, session, events, account, no_gap())
        .sync_changes(folder)
        .await
        .expect("syncs changes")
}

/// The UIDs `folder` owes a header read (#3214), newest first.
fn owed(store: &Store, folder: FolderId) -> Vec<u32> {
    store
        .headers_owed(folder, usize::MAX)
        .expect("owed")
        .into_iter()
        .map(|o| o.uid)
        .collect()
}

/// The stored row of `uid`.
fn row_of(store: &Store, folder: FolderId, uid: u32) -> Option<mailcrane_store::MessageHeader> {
    store
        .list_messages(folder, 10_000, 0)
        .expect("messages")
        .into_iter()
        .find(|m| m.details.uid == uid)
}

#[tokio::test]
async fn a_message_unreadable_once_is_read_on_the_next_sync() {
    // #3214: the first read skips UID 3; UIDNEXT moves past it all the same,
    // so before the fix no later sync ever asked for it again.
    let imap = fake(5, None, &[]).await;
    imap.mailbox().corrupt_envelope(INBOX, 3).await;
    let (store, account, folder) = setup();
    let events = Events::default();
    let mut session = connect(&imap).await;
    let mut syncer = FolderSyncer::new(&store, &mut session, &events, account, no_gap());
    syncer.sync_folder(folder).await.expect("first sync");
    assert_eq!(store.list_uids(folder).expect("uids"), [1, 2, 4, 5]);
    assert_eq!(owed(&store, folder), [3]);

    imap.mailbox().repair_envelope(INBOX, 3).await;
    let report = sync_owed(&store, &mut session, &events, account, folder).await;
    assert_eq!(report.new, 1);
    assert_eq!(store.list_uids(folder).expect("uids"), [1, 2, 3, 4, 5]);
    assert!(owed(&store, folder).is_empty());
    let row = row_of(&store, folder, 3).expect("row 3");
    assert!(!row.unreadable);
    assert_eq!(row.details.subject, "Message 3");
}

#[tokio::test]
async fn a_message_unreadable_three_times_gets_a_placeholder_row() {
    for (quirk, _) in STRATEGIES {
        let imap = fake(5, quirk, &[]).await;
        imap.mailbox().corrupt_envelope(INBOX, 3).await;
        let (store, account, folder) = setup();
        let events = Events::default();
        let mut session = connect(&imap).await;
        let mut syncer = FolderSyncer::new(&store, &mut session, &events, account, no_gap());
        syncer.sync_folder(folder).await.expect("first sync");
        // The first sync is the first attempt, this the second.
        sync_owed(&store, &mut session, &events, account, folder).await;
        assert_eq!(
            store.list_uids(folder).expect("uids"),
            [1, 2, 4, 5],
            "{quirk:?}"
        );
        let attempts: Vec<u32> = store
            .headers_owed(folder, 10)
            .expect("owed")
            .iter()
            .map(|o| o.attempts)
            .collect();
        assert_eq!(attempts, [2], "{quirk:?}");

        // The third: a placeholder lists it.
        let report = sync_owed(&store, &mut session, &events, account, folder).await;
        assert_eq!(report.new, 1, "{quirk:?}");
        assert_eq!(
            store.list_uids(folder).expect("uids"),
            [1, 2, 3, 4, 5],
            "{quirk:?}"
        );
        assert!(owed(&store, folder).is_empty(), "{quirk:?}");
        let placeholder = row_of(&store, folder, 3).expect("placeholder");
        let below = row_of(&store, folder, 2).expect("row 2");
        assert!(placeholder.unreadable, "{quirk:?}");
        assert_eq!(placeholder.details.subject, "", "{quirk:?}");
        assert_eq!(placeholder.details.thread_id, None, "{quirk:?}");
        // Dated as its neighbour below, never 1970.
        assert_eq!(placeholder.details.date, below.details.date, "{quirk:?}");
        assert_eq!(
            placeholder.details.internal_date, below.details.internal_date,
            "{quirk:?}"
        );
        // Unread only as the server says: its flags are read with it.
        assert!(!placeholder.details.flags.seen, "{quirk:?}");
        // Nothing more to try: a later sync leaves it as it is.
        let report = sync_owed(&store, &mut session, &events, account, folder).await;
        assert_eq!(report.new, 0, "{quirk:?}");
        assert!(
            row_of(&store, folder, 3).expect("placeholder").unreadable,
            "{quirk:?}"
        );
    }
}

#[tokio::test]
async fn a_placeholder_from_an_older_parser_is_read_again_after_an_update() {
    // #3222: placeholders for UIDs 3 and 5, made under revision 1.
    let imap = fake(6, None, &[]).await;
    imap.mailbox().corrupt_envelope(INBOX, 3).await;
    imap.mailbox().corrupt_envelope(INBOX, 5).await;
    let (store, account, folder) = setup();
    let events = Events::default();
    let mut session = connect(&imap).await;
    let old = SyncConfig {
        header_parser_revision: 1,
        ..no_gap()
    };
    FolderSyncer::new(&store, &mut session, &events, account, old)
        .sync_folder(folder)
        .await
        .expect("first sync");
    for _ in 0..2 {
        FolderSyncer::new(&store, &mut session, &events, account, old)
            .sync_changes(folder)
            .await
            .expect("syncs changes");
    }
    let placeholder = |uid| row_of(&store, folder, uid).is_some_and(|m| m.unreadable);
    assert!(placeholder(3) && placeholder(5));
    assert!(owed(&store, folder).is_empty());

    // The update reads UID 3's answer now; UID 5's still fails.
    imap.mailbox().repair_envelope(INBOX, 3).await;
    let updated = SyncConfig {
        header_parser_revision: 2,
        ..no_gap()
    };
    FolderSyncer::new(&store, &mut session, &events, account, updated)
        .sync_changes(folder)
        .await
        .expect("first sync after the update");
    let row = row_of(&store, folder, 3).expect("row 3");
    assert!(!row.unreadable);
    assert_eq!(row.details.subject, "Message 3");
    assert!(placeholder(5));
    let attempts = |store: &Store| -> Vec<(u32, u32)> {
        store
            .headers_owed(folder, usize::MAX)
            .expect("owed")
            .iter()
            .map(|o| (o.uid, o.attempts))
            .collect()
    };
    assert_eq!(attempts(&store), [(5, 1)]);

    // UID 5 gets the usual attempts, no more, and keeps its placeholder.
    FolderSyncer::new(&store, &mut session, &events, account, updated)
        .sync_changes(folder)
        .await
        .expect("second sync after the update");
    assert_eq!(attempts(&store), [(5, 2)]);
    FolderSyncer::new(&store, &mut session, &events, account, updated)
        .sync_changes(folder)
        .await
        .expect("third sync after the update");
    assert!(attempts(&store).is_empty());
    FolderSyncer::new(&store, &mut session, &events, account, updated)
        .sync_changes(folder)
        .await
        .expect("a later sync");
    assert!(attempts(&store).is_empty());
    assert!(placeholder(5));
    assert_eq!(
        store.list_uids(folder).expect("uids"),
        [1, 2, 3, 4, 5, 6]
    );
}

#[tokio::test]
async fn an_owed_message_older_than_the_newest_window_is_still_read() {
    // Newest 3 only: once 5 more arrive, UID 2 is far below the window the
    // first sync fills, and only the owed re-read can reach it.
    let imap = fake(3, None, &[]).await;
    imap.mailbox().corrupt_envelope(INBOX, 2).await;
    let (store, account, folder) = setup();
    let events = Events::default();
    let mut session = connect(&imap).await;
    let config = SyncConfig {
        initial_count: 3,
        ..no_gap()
    };
    let mut syncer = FolderSyncer::new(&store, &mut session, &events, account, config);
    syncer.sync_folder(folder).await.expect("first sync");
    assert_eq!(store.list_uids(folder).expect("uids"), [1, 3]);
    for n in 4..=8 {
        imap.mailbox().deliver(INBOX, raw(n)).await;
    }
    imap.mailbox().repair_envelope(INBOX, 2).await;
    FolderSyncer::new(&store, &mut session, &events, account, config)
        .sync_changes(folder)
        .await
        .expect("syncs changes");
    assert_eq!(
        store.list_uids(folder).expect("uids"),
        [1, 2, 3, 4, 5, 6, 7, 8]
    );
    assert!(owed(&store, folder).is_empty());
}

#[tokio::test]
async fn a_uidvalidity_reset_clears_what_was_owed() {
    let imap = fake(5, None, &[]).await;
    imap.mailbox().corrupt_envelope(INBOX, 3).await;
    let (store, account, folder) = setup();
    let events = Events::default();
    let mut session = connect(&imap).await;
    let mut syncer = FolderSyncer::new(&store, &mut session, &events, account, no_gap());
    syncer.sync_folder(folder).await.expect("first sync");
    assert_eq!(owed(&store, folder), [3]);

    imap.mailbox().set_uidvalidity(2);
    imap.mailbox().replace_folder(INBOX, raws(2)).await;
    let report = sync_owed(&store, &mut session, &events, account, folder).await;
    assert_eq!(report.strategy, Strategy::Initial);
    assert_eq!(store.list_uids(folder).expect("uids"), [1, 2]);
    assert!(owed(&store, folder).is_empty());
}

#[tokio::test]
async fn an_owed_message_expunged_before_the_retry_is_dropped_without_a_placeholder() {
    let imap = fake(5, None, &[]).await;
    imap.mailbox().corrupt_envelope(INBOX, 3).await;
    let (store, account, folder) = setup();
    let events = Events::default();
    let mut session = connect(&imap).await;
    let mut syncer = FolderSyncer::new(&store, &mut session, &events, account, no_gap());
    syncer.sync_folder(folder).await.expect("first sync");
    assert_eq!(owed(&store, folder), [3]);

    imap.mailbox().expunge(INBOX, 3).await;
    sync_owed(&store, &mut session, &events, account, folder).await;
    assert!(owed(&store, folder).is_empty());
    assert_eq!(store.list_uids(folder).expect("uids"), [1, 2, 4, 5]);
    // Nor a third sync either.
    sync_owed(&store, &mut session, &events, account, folder).await;
    sync_owed(&store, &mut session, &events, account, folder).await;
    assert_eq!(store.list_uids(folder).expect("uids"), [1, 2, 4, 5]);
}

#[tokio::test]
async fn a_folder_whose_only_message_is_unreadable_still_gets_its_placeholder() {
    // #3214 self-review: nothing is stored, so every sync is Initial, and the
    // owed UID must still be read again there.
    let imap = fake(1, None, &[]).await;
    imap.mailbox().corrupt_envelope(INBOX, 1).await;
    let (store, account, folder) = setup();
    let events = Events::default();
    let mut session = connect(&imap).await;
    let mut syncer = FolderSyncer::new(&store, &mut session, &events, account, no_gap());
    syncer.sync_folder(folder).await.expect("first sync");
    assert!(store.list_uids(folder).expect("uids").is_empty());
    assert_eq!(owed(&store, folder), [1]);

    sync_owed(&store, &mut session, &events, account, folder).await;
    let report = sync_owed(&store, &mut session, &events, account, folder).await;
    assert_eq!(report.new, 1);
    assert_eq!(store.list_uids(folder).expect("uids"), [1]);
    assert!(owed(&store, folder).is_empty());
    assert!(row_of(&store, folder, 1).expect("row 1").unreadable);
}

#[tokio::test]
async fn an_owed_message_waits_its_gap_before_it_is_read_again() {
    // #3219 review: syncs back to back (IDLE, a refresh) mustn't use up
    // every attempt within a minute of a passing fault.
    let imap = fake(5, None, &[]).await;
    imap.mailbox().corrupt_envelope(INBOX, 3).await;
    let (store, account, folder) = setup();
    let events = Events::default();
    let mut session = connect(&imap).await;
    let mut syncer = FolderSyncer::new(
        &store,
        &mut session,
        &events,
        account,
        SyncConfig::default(),
    );
    syncer.sync_folder(folder).await.expect("first sync");
    // The first retry is on the next sync; the next waits its gap.
    for _ in 0..4 {
        sync_changes(&store, &mut session, &events, account, folder).await;
    }
    let all = store.headers_owed(folder, 10).expect("owed");
    assert_eq!(all.len(), 1);
    assert_eq!(all[0].attempts, 2);
    assert_eq!(store.list_uids(folder).expect("uids"), [1, 2, 4, 5]);
    // Due again only once the gap is over (the store's
    // `an_owed_uid_is_due_only_from_its_retry_time` checks the time).
    assert!(all[0].next_attempt_at > super::unix_now() + 14 * 60);
}

#[tokio::test]
async fn an_owed_message_whose_answers_carry_no_uid_still_settles() {
    // #3219 review: an answer without its UID may be any owed UID asked for
    // with it, so before the fix none was counted or dropped, ever. Asked
    // for alone, each answer is known to be its own.
    let imap = fake(6, None, &[]).await;
    imap.mailbox().corrupt_envelope(INBOX, 3).await;
    imap.mailbox().corrupt_envelope(INBOX, 5).await;
    let (store, account, folder) = setup();
    let events = Events::default();
    let mut session = connect(&imap).await;
    let mut syncer = FolderSyncer::new(&store, &mut session, &events, account, no_gap());
    syncer.sync_folder(folder).await.expect("first sync");
    assert_eq!(owed(&store, folder), [5, 3]);

    // 3 answers without its UID from now on, and 5 is expunged: the batch
    // read of both can't tell which is which.
    imap.mailbox().set_uidless(INBOX, 3, true).await;
    imap.mailbox().expunge(INBOX, 5).await;
    sync_owed(&store, &mut session, &events, account, folder).await;
    let all = store.headers_owed(folder, 10).expect("owed");
    assert_eq!(all.len(), 1, "5 is dropped as gone");
    assert_eq!((all[0].uid, all[0].attempts), (3, 2));
    let report = sync_owed(&store, &mut session, &events, account, folder).await;
    assert_eq!(report.new, 1);
    assert!(owed(&store, folder).is_empty());
    assert!(row_of(&store, folder, 3).expect("placeholder").unreadable);
    assert!(row_of(&store, folder, 5).is_none());
}

#[tokio::test]
async fn an_owed_message_the_server_refuses_alone_still_counts_its_attempts() {
    // #3219 review: a `NO` to one UID asked for alone used to end the read
    // before anything was counted, so every owed UID with it stayed owed.
    let refuse_5 = Fault::RefuseCommand {
        folder: None,
        text: "FETCH 5 (UID FLAGS INTERNALDATE".into(),
    };
    let imap = fake(6, None, &[refuse_5]).await;
    imap.mailbox().corrupt_envelope(INBOX, 3).await;
    imap.mailbox().corrupt_envelope(INBOX, 5).await;
    let (store, account, folder) = setup();
    let events = Events::default();
    let mut session = connect(&imap).await;
    let mut syncer = FolderSyncer::new(&store, &mut session, &events, account, no_gap());
    syncer.sync_folder(folder).await.expect("first sync");
    assert_eq!(owed(&store, folder), [5, 3]);

    // Neither answer carries its UID, so each is asked for alone; 5 is refused.
    imap.mailbox().set_uidless(INBOX, 3, true).await;
    imap.mailbox().set_uidless(INBOX, 5, true).await;
    sync_owed(&store, &mut session, &events, account, folder).await;
    let attempts: Vec<(u32, u32)> = store
        .headers_owed(folder, 10)
        .expect("owed")
        .iter()
        .map(|o| (o.uid, o.attempts))
        .collect();
    assert_eq!(attempts, [(5, 2), (3, 2)]);
    sync_owed(&store, &mut session, &events, account, folder).await;
    assert!(owed(&store, folder).is_empty());
    assert!(row_of(&store, folder, 3).expect("placeholder").unreadable);
    assert!(row_of(&store, folder, 5).expect("placeholder").unreadable);
}
