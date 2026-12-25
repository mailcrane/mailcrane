//! The user changes a snooze row while a sync is carrying it out (#431,
//! review of #455): the test hands `wake_one` the row as the sync read it,
//! after the user's change. Nothing may be sent for it, and the change is
//! kept.

use super::*;
use crate::events::{CoreEvent, EventListener};
use crate::snooze::{list_snoozed, snooze, wake_due};
use crate::sync::{FolderSyncer, SyncConfig};
use mailcrane_imap::{save_folders, ImapConfig, ImapSecurity, Secret};
use mailcrane_store::{MessageId, NewAccount, Security};
use mailcrane_testkit::FakeImap;
use std::time::Duration;

/// Wakes what is due and acknowledges the notices, as the app does once it
/// has posted them (#1350).
fn wake_acked(store: &Store, now: i64) -> Vec<crate::snooze::Woken> {
    let woken = wake_due(store, now, &Quiet).expect("wake");
    let ids: Vec<i64> = woken.iter().map(|w| w.notice_id).collect();
    crate::snooze::ack_woken(store, &ids).expect("ack");
    woken
}

const USER: &str = "alice@example.org";
const PASSWORD: &str = "s3cret-value";
const NOW: i64 = 1_795_550_400;
const WAKE: i64 = NOW + 12 * 3600;
const LATER_WAKE: i64 = WAKE + 72 * 3600;

struct Quiet;

impl EventListener for Quiet {
    fn on_event(&self, _event: CoreEvent) {}
}

async fn connect(imap: &FakeImap) -> Session {
    let mut config = ImapConfig::new("localhost", imap.addr().port(), ImapSecurity::ImplicitTls)
        .with_extra_root_cert(imap.root_cert_der().to_vec());
    config.command_timeout = Duration::from_millis(500);
    Session::connect(&config, USER, &Secret::new(PASSWORD))
        .await
        .expect("connects")
}

async fn sync_all(imap: &FakeImap, store: &Store, account: AccountId) {
    let mut session = connect(imap).await;
    let listed = session.list_folders().await.expect("list");
    let ids = save_folders(store, account, &listed).expect("save");
    for id in ids {
        let mut syncer =
            FolderSyncer::new(store, &mut session, &Quiet, account, SyncConfig::default());
        Box::pin(syncer.sync_changes(id)).await.expect("sync");
    }
    session.logout().await;
}

async fn run_sync(imap: &FakeImap, store: &Store, account: AccountId, now: i64) {
    let mut session = connect(imap).await;
    Box::pin(sync_snoozes(
        store,
        &mut session,
        &Quiet,
        account,
        now,
        SyncConfig::default(),
    ))
    .await
    .expect("sync snoozes");
    session.logout().await;
}

/// A server with Lunch in the Inbox, and this install's account on it.
async fn lunch() -> (FakeImap, Store, AccountId) {
    let raw = b"From: Bob <bob@example.net>\r\nTo: alice@example.org\r\nSubject: Lunch\r\n\
        Message-ID: <lunch@example.net>\r\n\r\nHello\r\n"
        .to_vec();
    let imap = FakeImap::builder()
        .user(USER, PASSWORD)
        .folder("INBOX", vec![raw])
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
    Box::pin(sync_all(&imap, &store, account)).await;
    (imap, store, account)
}

fn folder(store: &Store, account: AccountId, name: &str) -> FolderId {
    store
        .list_folders(account)
        .expect("folders")
        .into_iter()
        .find(|f| f.details.remote_name == name)
        .map(|f| f.id)
        .expect("folder")
}

fn shown(store: &Store, folder: FolderId) -> Vec<MessageId> {
    store
        .list_messages(folder, 10, 0)
        .expect("list")
        .into_iter()
        .map(|m| m.id)
        .collect()
}

fn row(store: &Store, account: AccountId) -> Snooze {
    list_snoozed(store, Some(account)).expect("list")[0].clone()
}

/// Lunch snoozed on the server, then due: a `to_wake` row at step 0.
async fn snoozed_and_due() -> (FakeImap, Store, AccountId) {
    let (imap, store, account) = Box::pin(lunch()).await;
    let inbox = folder(&store, account, "INBOX");
    snooze(&store, &shown(&store, inbox), WAKE, &Quiet).expect("snooze");
    Box::pin(run_sync(&imap, &store, account, NOW)).await;
    Box::pin(sync_all(&imap, &store, account)).await;
    assert_eq!(wake_acked(&store, WAKE + 60).len(), 1);
    (imap, store, account)
}

#[tokio::test]
async fn a_wake_replaced_at_step_0_sends_nothing_and_keeps_the_new_snooze() {
    let (imap, store, account) = Box::pin(snoozed_and_due()).await;
    let read = row(&store, account);
    assert_eq!((read.state, read.step), (SnoozeState::ToWake, 0));
    // The user snoozes it again (the message as open on screen, in
    // Snoozed) while the sync is about to wake it.
    let snoozed = folder(&store, account, "Snoozed");
    let message = store
        .find_message_by_header(snoozed, "lunch@example.net")
        .expect("find")
        .expect("in Snoozed");
    snooze(&store, &[message], LATER_WAKE, &Quiet).expect("re-snooze");
    let mut session = connect(&imap).await;
    let mut read = read;
    let outcome = Box::pin(wake_one(&store, &mut session, &mut read)).await;
    assert!(
        matches!(outcome, Ok(ref changed) if changed.is_empty()),
        "nothing done"
    );
    assert!(
        imap.mailbox().messages("INBOX").await.is_empty(),
        "nothing moved"
    );
    let now = row(&store, account);
    assert_eq!(
        (now.state, now.step, now.wake_at),
        (SnoozeState::ToSnooze, 0, LATER_WAKE)
    );
}

/// #544: the user reads the message while a wake's MOVE is in flight, so
/// the step write after the committed MOVE loses. The UID the server named
/// for the copy (COPYUID, RFC 4315 §3) is still recorded, by its own
/// guarded write, so the next pass finds that copy by its UID instead of
/// by the UIDNEXT floor.
#[tokio::test]
async fn the_copy_uid_is_kept_when_the_step_write_after_a_move_loses() {
    let (imap, store, account) = Box::pin(snoozed_and_due()).await;
    let mut s = row(&store, account);
    assert_eq!(
        (s.state, s.step, s.copy_uid),
        (SnoozeState::ToWake, 0, None)
    );
    let snoozed = folder(&store, account, "Snoozed");
    let message = store
        .find_message_by_header(snoozed, "lunch@example.net")
        .expect("find")
        .expect("in Snoozed");

    // The sync's half of move_uids: record step 1, then MOVE.
    let mut session = connect(&imap).await;
    let target = session.select("INBOX").await.expect("select INBOX");
    assert!(start_move(&store, &mut s, target.uidnext).expect("start"));
    session.select("Snoozed").await.expect("select Snoozed");
    let uids = session
        .uid_search_message_id("lunch@example.net")
        .await
        .expect("search")
        .hits()
        .expect("answered");
    let copy = session
        .uid_move_returning(&uids, "INBOX")
        .await
        .expect("move");
    let copy_uid = copy.expect("the server names the copy");
    session.logout().await;

    // Meanwhile the user read it: the step write loses...
    crate::actions::apply_action(
        &store,
        &[message],
        crate::actions::Action::MarkRead,
        NOW,
        &Quiet,
    )
    .expect("read");
    assert!(!advance(&store, &mut s, STEP_FLAGGED_DELETED, copy).expect("advance"));
    // ...but the copy's UID is kept, at step 1.
    let now = row(&store, account);
    assert_eq!(
        (now.step, now.copy_uid),
        (STEP_COPY_STARTED, Some(copy_uid))
    );
    assert!(copy_is_ours(&now));

    // The next pass finishes the wake on that copy.
    Box::pin(run_sync(&imap, &store, account, WAKE + 120)).await;
    assert_eq!(
        imap.mailbox().messages("INBOX").await.len(),
        1,
        "one copy in the Inbox"
    );
    assert!(
        list_snoozed(&store, Some(account))
            .expect("list")
            .iter()
            .all(|r| r.state != SnoozeState::ToWake),
        "the wake finished"
    );
}

/// Every event it heard.
#[derive(Default)]
struct Heard(std::sync::Mutex<Vec<CoreEvent>>);

impl EventListener for Heard {
    fn on_event(&self, event: CoreEvent) {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(event);
    }
}

/// #1430, #1567 review: creating Snoozed lists the folders again. A move
/// queued into a folder deleted on the server meanwhile is undone there, and
/// the app is told, as after a refresh: the message shows again and the
/// user hears the move didn't happen.
#[tokio::test]
async fn creating_snoozed_reports_a_move_its_folder_list_undid() {
    let raw = b"From: Bob <bob@example.net>\r\nTo: alice@example.org\r\nSubject: Lunch\r\n\
        Message-ID: <lunch@example.net>\r\n\r\nHello\r\n"
        .to_vec();
    let imap = FakeImap::builder()
        .user(USER, PASSWORD)
        .folder("INBOX", vec![raw])
        .folder("Work", Vec::new())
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
    Box::pin(sync_all(&imap, &store, account)).await;
    let inbox = folder(&store, account, "INBOX");
    let work = folder(&store, account, "Work");
    let id = shown(&store, inbox)[0];
    crate::actions::apply_action(
        &store,
        &[id],
        crate::actions::Action::Move { to: work },
        NOW,
        &Quiet,
    )
    .expect("applies")
    .expect("queued");
    assert!(shown(&store, inbox).is_empty(), "moved locally");
    imap.mailbox().delete_folder("Work").await;

    let heard = Heard::default();
    let mut session = connect(&imap).await;
    ensure_snoozed_folder(&store, &mut session, &heard, account)
        .await
        .expect("snoozed");
    session.logout().await;

    assert_eq!(shown(&store, inbox), vec![id]);
    let events = heard
        .0
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();
    assert!(events.contains(&CoreEvent::MessagesChanged { folder_id: inbox }));
    assert!(events.contains(&CoreEvent::ActionFailed {
        account_id: account,
        action: crate::events::ActionKind::Move,
        message_ids: vec![id],
        reason: crate::events::SyncErrorKind::NotFound,
    }));
    assert!(store.pending_ops(account).expect("ops").is_empty());
}

/// #1924: a due wake whose Message-ID search in Snoozed gets an ESEARCH it
/// can't read. Whether the message is there is unknown, so nothing is
/// moved, flagged or rolled back on a guess, and the row keeps its step to
/// be tried again.
#[tokio::test]
async fn a_wake_with_no_search_answer_changes_nothing_and_keeps_its_step() {
    let (imap, store, account) = Box::pin(snoozed_and_due()).await;
    let before = row(&store, account);
    let inbox_before = imap.mailbox().messages("INBOX").await;
    let snoozed_before = imap.mailbox().messages("Snoozed").await;
    assert_eq!(snoozed_before.len(), 1);
    let unreadable = FakeImap::builder()
        .mailbox(imap.mailbox().clone())
        .user(USER, PASSWORD)
        .quirk(mailcrane_testkit::Quirk::EsearchUnreadable)
        .start()
        .await
        .expect("imap");

    let mut session = connect(&unreadable).await;
    let _ = Box::pin(sync_snoozes(
        &store,
        &mut session,
        &Quiet,
        account,
        WAKE + 120,
        SyncConfig::default(),
    ))
    .await;
    session.logout().await;

    let inbox = imap.mailbox().messages("INBOX").await;
    let snoozed = imap.mailbox().messages("Snoozed").await;
    assert_eq!(
        (inbox.len(), snoozed.len()),
        (inbox_before.len(), snoozed_before.len())
    );
    assert_eq!(snoozed[0].flags, snoozed_before[0].flags, "nothing flagged");
    let after = row(&store, account);
    assert_eq!((after.state, after.step), (before.state, before.step));
}

/// A server on `imap`'s mailbox with these quirks and faults.
async fn degraded(
    imap: &FakeImap,
    quirks: &[mailcrane_testkit::Quirk],
    faults: Vec<mailcrane_testkit::Fault>,
) -> FakeImap {
    let mut builder = FakeImap::builder()
        .mailbox(imap.mailbox().clone())
        .user(USER, PASSWORD);
    for q in quirks {
        builder = builder.quirk(*q);
    }
    for f in faults {
        builder = builder.fault(f);
    }
    builder.start().await.expect("imap")
}

async fn run_on(server: &FakeImap, store: &Store, account: AccountId, now: i64) {
    let mut session = connect(server).await;
    let _ = Box::pin(sync_snoozes(
        store,
        &mut session,
        &Quiet,
        account,
        now,
        SyncConfig::default(),
    ))
    .await;
    session.logout().await;
}

/// #1932: a wake whose search never gets an answer waits through four
/// runs, then is given up on the fifth that is a day after the first, as a
/// refused wake is: the message is shown in Snoozed and the row is gone.
#[tokio::test]
async fn an_unanswered_wake_gives_up_after_a_day() {
    let (imap, store, account) = Box::pin(snoozed_and_due()).await;
    let silent = degraded(
        &imap,
        &[
            mailcrane_testkit::Quirk::SearchWithoutAnswer,
            mailcrane_testkit::Quirk::Imap4Rev2Only,
        ],
        Vec::new(),
    )
    .await;
    let first = WAKE + 120;
    for run in 0..4 {
        Box::pin(run_on(&silent, &store, account, first + run * 6 * 3600)).await;
        let r = row(&store, account);
        assert_eq!(r.state, SnoozeState::ToWake, "run {run}");
        assert_eq!(r.attempts, u32::try_from(run).expect("small") + 1);
        assert_eq!(r.step, 0, "nothing was done on a guess");
    }
    assert_eq!(imap.mailbox().messages("INBOX").await.len(), 0);
    Box::pin(run_on(&silent, &store, account, first + 25 * 3600)).await;
    assert!(
        list_snoozed(&store, Some(account))
            .expect("list")
            .is_empty(),
        "given up"
    );
    let snoozed = imap.mailbox().messages("Snoozed").await;
    assert_eq!(snoozed.len(), 1, "the message stays in Snoozed");
    assert!(
        snoozed[0]
            .flags
            .iter()
            .all(|f| !f.starts_with(KEYWORD_PREFIX)),
        "no snooze keyword is left: {:?}",
        snoozed[0].flags
    );
}

/// #1932: a transient refusal of the wake's COPY or MOVE (RFC 5530
/// `UNAVAILABLE`) is given up the same way.
#[tokio::test]
async fn a_wake_refused_as_unavailable_gives_up_after_a_day() {
    let (imap, store, account) = Box::pin(snoozed_and_due()).await;
    let refusing = degraded(
        &imap,
        &[],
        ["UID COPY", "UID MOVE"]
            .into_iter()
            .map(|text| mailcrane_testkit::Fault::RefuseCommandWithCode {
                text: text.into(),
                code: "UNAVAILABLE".into(),
            })
            .collect(),
    )
    .await;
    let first = WAKE + 120;
    for run in 0..4 {
        Box::pin(run_on(&refusing, &store, account, first + run * 6 * 3600)).await;
        assert_eq!(row(&store, account).state, SnoozeState::ToWake, "run {run}");
    }
    Box::pin(run_on(&refusing, &store, account, first + 25 * 3600)).await;
    assert!(list_snoozed(&store, Some(account))
        .expect("list")
        .is_empty());
    assert_eq!(imap.mailbox().messages("INBOX").await.len(), 0);
}

/// #1932: one row whose search gets no answer waits alone; the next due row
/// of the same run is carried out. A dropped connection still defers all.
#[tokio::test]
async fn an_unanswered_row_does_not_defer_the_rest() {
    let first = b"From: Bob <bob@example.net>\r\nTo: alice@example.org\r\nSubject: Lunch\r\n\
        Message-ID: <lunch@example.net>\r\n\r\nHello\r\n"
        .to_vec();
    let second = b"From: Bob <bob@example.net>\r\nTo: alice@example.org\r\nSubject: Dinner\r\n\
        Message-ID: <dinner@example.net>\r\n\r\nHello\r\n"
        .to_vec();
    let imap = FakeImap::builder()
        .user(USER, PASSWORD)
        .folder("INBOX", vec![first, second])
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
    Box::pin(sync_all(&imap, &store, account)).await;
    let inbox = folder(&store, account, "INBOX");
    snooze(&store, &shown(&store, inbox), WAKE, &Quiet).expect("snooze");
    Box::pin(run_sync(&imap, &store, account, NOW)).await;
    Box::pin(sync_all(&imap, &store, account)).await;
    assert_eq!(wake_acked(&store, WAKE + 60).len(), 2);

    let once = degraded(
        &imap,
        &[mailcrane_testkit::Quirk::Imap4Rev2Only],
        vec![mailcrane_testkit::Fault::SearchWithoutAnswerOnce(
            "UID SEARCH".into(),
        )],
    )
    .await;
    Box::pin(run_on(&once, &store, account, WAKE + 120)).await;
    let rows = list_snoozed(&store, Some(account)).expect("list");
    assert_eq!(rows.len(), 1, "one row waits, the other was woken");
    assert_eq!(rows[0].attempts, 1);
    assert_eq!(imap.mailbox().messages("INBOX").await.len(), 1);
}

/// #1932: a wake whose COPY went through (step 2) and then gets no search
/// answer for a day is not given up: the copy is in the destination, and a
/// give-up would leave the message there and in Snoozed, twice.
#[tokio::test]
async fn an_unanswered_wake_after_the_copy_is_not_given_up() {
    let (imap, store, account) = Box::pin(snoozed_and_due()).await;
    let id = row(&store, account).id;
    store
        .set_snooze_step(id, STEP_COPIED, Some(1))
        .expect("step");
    let silent = degraded(
        &imap,
        &[
            mailcrane_testkit::Quirk::SearchWithoutAnswer,
            mailcrane_testkit::Quirk::Imap4Rev2Only,
        ],
        Vec::new(),
    )
    .await;
    let first = WAKE + 120;
    for run in 0..6 {
        Box::pin(run_on(&silent, &store, account, first + run * 6 * 3600)).await;
    }
    let r = row(&store, account);
    assert_eq!((r.state, r.step), (SnoozeState::ToWake, STEP_COPIED));
    assert!(r.attempts >= 6, "still counting: {}", r.attempts);
}

/// UNAVAILABLE (RFC 5530) for each of these commands.
fn unavailable(commands: &[&str]) -> Vec<mailcrane_testkit::Fault> {
    commands
        .iter()
        .map(|text| mailcrane_testkit::Fault::RefuseCommandWithCode {
            text: (*text).into(),
            code: "UNAVAILABLE".into(),
        })
        .collect()
}

/// #1932 review: a wake at step 1 whose search for its copy gets no answer
/// for a day is not given up. The COPY sent before may have landed, so a
/// give-up could show the message twice; only a refused COPY or MOVE
/// itself (back at step 0) is given up.
#[tokio::test]
async fn an_unanswered_wake_at_step_one_is_not_given_up() {
    let (imap, store, account) = Box::pin(snoozed_and_due()).await;
    let id = row(&store, account).id;
    store
        .set_snooze_step(id, STEP_COPY_STARTED, Some(1))
        .expect("step");
    let silent = degraded(
        &imap,
        &[
            mailcrane_testkit::Quirk::SearchWithoutAnswer,
            mailcrane_testkit::Quirk::Imap4Rev2Only,
        ],
        Vec::new(),
    )
    .await;
    let first = WAKE + 120;
    for run in 0..6 {
        Box::pin(run_on(&silent, &store, account, first + run * 6 * 3600)).await;
    }
    let r = row(&store, account);
    assert_eq!((r.state, r.step), (SnoozeState::ToWake, STEP_COPY_STARTED));
}

/// #1932 review: a snooze whose MOVE and COPY are refused for now for a day
/// is given up as a rollback is: the keyword it put on the original before
/// the COPY comes off, so no install learns the snooze from it.
#[tokio::test]
async fn a_snooze_refused_for_a_day_is_given_up_without_its_keyword() {
    let (imap, store, account) = Box::pin(lunch()).await;
    let inbox = folder(&store, account, "INBOX");
    snooze(&store, &shown(&store, inbox), WAKE, &Quiet).expect("snooze");
    let refusing = degraded(&imap, &[], unavailable(&["UID COPY", "UID MOVE"])).await;
    for run in 0..4 {
        Box::pin(run_on(&refusing, &store, account, NOW + run * 6 * 3600)).await;
        let r = row(&store, account);
        assert_eq!((r.state, r.step), (SnoozeState::ToSnooze, 0), "run {run}");
    }
    Box::pin(run_on(&refusing, &store, account, NOW + 25 * 3600)).await;
    assert!(list_snoozed(&store, Some(account))
        .expect("list")
        .is_empty());
    let messages = imap.mailbox().messages("INBOX").await;
    assert_eq!(messages.len(), 1);
    assert!(
        messages[0]
            .flags
            .iter()
            .all(|f| !f.starts_with(KEYWORD_PREFIX)),
        "the original keeps no snooze keyword: {:?}",
        messages[0].flags
    );
    assert!(imap.mailbox().messages("Snoozed").await.is_empty());
}

/// #1932 review: the give-up counts refusals in a row only. One refusal,
/// then dropped connections for a day, then one more refusal: not given up,
/// since the drops ended the first run and the last refusal starts a new one.
#[tokio::test]
async fn dropped_connections_end_a_run_of_refusals() {
    let (imap, store, account) = Box::pin(snoozed_and_due()).await;
    let refusing = degraded(&imap, &[], unavailable(&["UID COPY", "UID MOVE"])).await;
    let first = WAKE + 120;
    Box::pin(run_on(&refusing, &store, account, first)).await;
    assert_eq!(row(&store, account).rollback_since, Some(first));
    for run in 1..=5 {
        let dropping = degraded(
            &imap,
            &[],
            vec![mailcrane_testkit::Fault::DropAfterCommandOnce(
                "Message-ID".into(),
            )],
        )
        .await;
        Box::pin(run_on(&dropping, &store, account, first + run * 3600)).await;
        assert_eq!(row(&store, account).state, SnoozeState::ToWake, "run {run}");
    }
    Box::pin(run_on(&refusing, &store, account, first + 25 * 3600)).await;
    let r = row(&store, account);
    assert_eq!(r.state, SnoozeState::ToWake, "not given up");
    assert_eq!(r.rollback_since, Some(first + 25 * 3600), "a new run");
    assert_eq!(r.attempts, 1);
}

/// #1932 review: a wake given up while the server refuses, for now, to take
/// its keyword off keeps its row and tries again on the next sync, rather
/// than leave the keyword in Snoozed for another install to learn.
#[tokio::test]
async fn a_give_up_whose_cleanup_is_refused_keeps_the_row() {
    let (imap, store, account) = Box::pin(snoozed_and_due()).await;
    let refusing = degraded(
        &imap,
        &[],
        unavailable(&["UID COPY", "UID MOVE", "UID STORE"]),
    )
    .await;
    let first = WAKE + 120;
    for run in 0..4 {
        Box::pin(run_on(&refusing, &store, account, first + run * 6 * 3600)).await;
    }
    Box::pin(run_on(&refusing, &store, account, first + 25 * 3600)).await;
    assert_eq!(row(&store, account).state, SnoozeState::ToWake, "kept");
    let snoozed = imap.mailbox().messages("Snoozed").await;
    assert_eq!(snoozed.len(), 1);
    assert!(snoozed[0]
        .flags
        .iter()
        .any(|f| f.starts_with(KEYWORD_PREFIX)));

    // Once the server takes it, the give-up goes through.
    Box::pin(run_on(
        &degraded(&imap, &[], unavailable(&["UID COPY", "UID MOVE"])).await,
        &store,
        account,
        first + 26 * 3600,
    ))
    .await;
    assert!(list_snoozed(&store, Some(account))
        .expect("list")
        .is_empty());
    let snoozed = imap.mailbox().messages("Snoozed").await;
    assert!(snoozed[0]
        .flags
        .iter()
        .all(|f| !f.starts_with(KEYWORD_PREFIX)));
}
