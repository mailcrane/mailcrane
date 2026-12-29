//! Message actions against the testkit's fake IMAP server. Never a real
//! mailbox.

use super::*;
use crate::events::{ActionKind, CoreEvent, EventListener, SyncErrorKind};
use crate::sync::{FolderSyncer, SyncConfig};
use mailcrane_imap::{save_folders, ImapConfig, ImapSecurity, Secret, Session};
use mailcrane_store::{AccountId, FolderId, MessageId, NewAccount, Security, Store};
use mailcrane_testkit::{FakeImap, Fault, Quirk};
use std::sync::Mutex;
use std::time::Duration;

const USER: &str = "alice@example.org";
const PASSWORD: &str = "s3cret-value";
const NOW: i64 = 1_800_000_000;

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
    format!("From: bob@example.org\r\nSubject: Message {n}\r\n\r\nBody {n}\r\n").into_bytes()
}

async fn fake(quirks: &[Quirk], faults: &[Fault]) -> FakeImap {
    fake_of(raw, quirks, faults).await
}

/// [`fake`] whose INBOX messages have a `Message-ID`.
async fn fake_with_ids(quirks: &[Quirk], faults: &[Fault]) -> FakeImap {
    fake_of(with_id, quirks, faults).await
}

async fn fake_of(message: fn(usize) -> Vec<u8>, quirks: &[Quirk], faults: &[Fault]) -> FakeImap {
    let mut builder = FakeImap::builder()
        .user(USER, PASSWORD)
        .folder("INBOX", (1..=3).map(message).collect())
        .folder("Archive", Vec::new())
        .folder("Trash", Vec::new())
        .folder("Work", Vec::new())
        .special_use("Archive", "\\Archive")
        .special_use("Trash", "\\Trash");
    for quirk in quirks {
        builder = builder.quirk(*quirk);
    }
    for fault in faults {
        builder = builder.fault(fault.clone());
    }
    builder.start().await.expect("fake imap starts")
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
    folders: Vec<(String, FolderId)>,
}

impl Setup {
    fn folder(&self, name: &str) -> FolderId {
        self.folders
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, id)| *id)
            .expect("folder")
    }

    /// The local message with this UID in the inbox.
    fn message(&self, uid: u32) -> MessageId {
        self.store
            .list_messages(self.inbox, 100, 0)
            .expect("list")
            .into_iter()
            .find(|m| m.details.uid == uid)
            .map(|m| m.id)
            .expect("message")
    }

    fn visible_uids(&self, folder: FolderId) -> Vec<u32> {
        let mut uids: Vec<u32> = self
            .store
            .list_messages(folder, 100, 0)
            .expect("list")
            .iter()
            .map(|m| m.details.uid)
            .collect();
        uids.sort_unstable();
        uids
    }
}

/// An account whose folders and inbox were synced from `imap`.
async fn setup(imap: &FakeImap, store: Store) -> Setup {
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
    let mut session = connect(imap).await;
    let listed = session.list_folders().await.expect("list");
    let ids = save_folders(&store, account, &listed).expect("save");
    let folders: Vec<(String, FolderId)> =
        listed.iter().map(|f| f.raw_name.clone()).zip(ids).collect();
    let inbox = folders
        .iter()
        .find(|(n, _)| n == "INBOX")
        .map(|(_, id)| *id)
        .expect("inbox");
    {
        let listener = Events::default();
        let mut syncer = FolderSyncer::new(
            &store,
            &mut session,
            &listener,
            account,
            SyncConfig::default(),
        );
        syncer.sync_folder(inbox).await.expect("sync");
    }
    session.logout().await;
    Setup {
        store,
        account,
        inbox,
        folders,
    }
}

async fn replay_now(imap: &FakeImap, s: &Setup, listener: &Events, now: i64) -> ReplayReport {
    let mut session = connect(imap).await;
    let report = replay(&s.store, &mut session, listener, s.account, now)
        .await
        .expect("replay");
    session.logout().await;
    report
}

fn act(s: &Setup, uid: u32, action: Action, listener: &Events) -> Applied {
    apply_action(&s.store, &[s.message(uid)], action, NOW, listener)
        .expect("applies")
        .expect("something to do")
}

async fn server_flags(imap: &FakeImap, folder: &str, uid: u32) -> Vec<String> {
    imap.mailbox()
        .flags(folder, uid)
        .await
        .expect("message on the server")
}

async fn server_uids(imap: &FakeImap, folder: &str) -> Vec<u32> {
    imap.mailbox()
        .messages(folder)
        .await
        .iter()
        .map(|m| m.uid)
        .collect()
}

#[tokio::test]
async fn flag_actions_apply_locally_then_reach_the_server() {
    let imap = fake(&[], &[]).await;
    let s = setup(&imap, Store::open_in_memory().expect("store")).await;
    let events = Events::default();

    act(&s, 1, Action::MarkRead, &events);
    act(&s, 2, Action::Flag, &events);
    let header = |uid| {
        s.store
            .get_message_header(s.message(uid))
            .expect("read")
            .expect("exists")
            .details
            .flags
    };
    assert!(header(1).seen, "applied locally at once");
    assert!(header(2).flagged);
    assert!(events
        .all()
        .contains(&CoreEvent::MessagesChanged { folder_id: s.inbox }));
    assert!(
        server_flags(&imap, "INBOX", 1).await.is_empty(),
        "not yet sent"
    );

    let report = replay_now(&imap, &s, &events, NOW).await;
    assert_eq!((report.done, report.failed, report.remaining), (2, 0, 0));
    assert_eq!(server_flags(&imap, "INBOX", 1).await, ["\\Seen"]);
    assert_eq!(server_flags(&imap, "INBOX", 2).await, ["\\Flagged"]);

    act(&s, 1, Action::MarkUnread, &events);
    act(&s, 2, Action::Unflag, &events);
    replay_now(&imap, &s, &events, NOW).await;
    assert!(server_flags(&imap, "INBOX", 1).await.is_empty());
    assert!(server_flags(&imap, "INBOX", 2).await.is_empty());
    assert_eq!(s.store.count_pending_ops(s.account).expect("count"), 0);
}

#[tokio::test]
async fn archive_move_and_delete_reach_the_server() {
    let imap = fake(&[], &[]).await;
    let s = setup(&imap, Store::open_in_memory().expect("store")).await;
    let events = Events::default();

    act(&s, 1, Action::Archive, &events);
    act(
        &s,
        2,
        Action::Move {
            to: s.folder("Work"),
        },
        &events,
    );
    act(&s, 3, Action::Delete, &events);
    assert!(s.visible_uids(s.inbox).is_empty(), "hidden at once");

    let report = replay_now(&imap, &s, &events, NOW).await;
    assert_eq!(report.done, 3);
    assert!(server_uids(&imap, "INBOX").await.is_empty());
    assert_eq!(server_uids(&imap, "Archive").await.len(), 1);
    assert_eq!(server_uids(&imap, "Work").await.len(), 1);
    assert_eq!(server_uids(&imap, "Trash").await.len(), 1);
    assert!(s.store.list_uids(s.inbox).expect("uids").is_empty());
    let received = imap.received_commands().await;
    assert!(received.iter().any(|c| c == "UID MOVE"));
    assert!(!received.iter().any(|c| c == "EXPUNGE"));
}

#[tokio::test]
async fn delete_in_trash_deletes_for_good_with_uid_expunge() {
    let imap = fake(&[], &[]).await;
    imap.mailbox().deliver("Trash", raw(9)).await;
    let s = setup(&imap, Store::open_in_memory().expect("store")).await;
    let trash = s.folder("Trash");
    {
        let mut session = connect(&imap).await;
        let listener = Events::default();
        let mut syncer = FolderSyncer::new(
            &s.store,
            &mut session,
            &listener,
            s.account,
            SyncConfig::default(),
        );
        syncer.sync_folder(trash).await.expect("sync trash");
    }
    let id = s.store.list_messages(trash, 10, 0).expect("list")[0].id;
    let events = Events::default();
    apply_action(&s.store, &[id], Action::Delete, NOW, &events)
        .expect("applies")
        .expect("done");
    replay_now(&imap, &s, &events, NOW).await;
    assert!(server_uids(&imap, "Trash").await.is_empty());
    let received = imap.received_commands().await;
    assert!(received.iter().any(|c| c == "UID EXPUNGE"));
    assert!(!received.iter().any(|c| c == "EXPUNGE"));
}

#[tokio::test]
async fn gmail_archive_moves_to_all_mail_delete_to_trash_and_flag_stars() {
    // M3-02: Gmail has no Archive folder. Archive = remove the Inbox label
    // = UID MOVE to [Gmail]/All Mail; delete goes to [Gmail]/Trash; a flag
    // is Gmail's star.
    let imap = FakeImap::builder()
        .user(USER, PASSWORD)
        .folder("INBOX", vec![raw(1), raw(2), raw(3)])
        .gmail_layout()
        .start()
        .await
        .expect("fake imap");
    let s = setup(&imap, Store::open_in_memory().expect("store")).await;
    let events = Events::default();
    act(&s, 1, Action::Archive, &events);
    act(&s, 2, Action::Delete, &events);
    act(&s, 3, Action::Flag, &events);
    let report = replay_now(&imap, &s, &events, NOW).await;
    assert_eq!(report.done, 3);
    assert_eq!(server_uids(&imap, "INBOX").await, vec![3]);
    assert_eq!(server_uids(&imap, "[Gmail]/All Mail").await.len(), 1);
    assert_eq!(server_uids(&imap, "[Gmail]/Trash").await.len(), 1);
    assert!(server_flags(&imap, "INBOX", 3)
        .await
        .iter()
        .any(|f| f == "\\Flagged"));
    let received = imap.received_commands().await;
    assert!(received.iter().any(|c| c == "UID MOVE"));
}

#[tokio::test]
async fn archive_without_an_archive_folder_is_an_error_and_changes_nothing() {
    let imap = FakeImap::builder()
        .user(USER, PASSWORD)
        .folder("INBOX", vec![raw(1)])
        .start()
        .await
        .expect("starts");
    let s = setup(&imap, Store::open_in_memory().expect("store")).await;
    let result = apply_action(
        &s.store,
        &[s.message(1)],
        Action::Archive,
        NOW,
        &Events::default(),
    );
    assert!(matches!(result, Err(ActionError::NoArchiveFolder)));
    assert_eq!(s.visible_uids(s.inbox), [1]);
    assert_eq!(s.store.count_pending_ops(s.account).expect("count"), 0);
}

#[tokio::test]
async fn offline_actions_survive_a_reopen_and_replay_later() {
    let imap = fake(&[], &[]).await;
    let dir = tempfile::tempdir().expect("dir");
    let path = dir.path().join("m.db");
    let s = setup(&imap, Store::open(&path).expect("store")).await;
    let events = Events::default();
    act(&s, 1, Action::MarkRead, &events);
    act(&s, 2, Action::Archive, &events);

    // The connection drops at SELECT (login takes the first three
    // commands): the first try fails for now and backs off.
    let down = fake(&[], &[Fault::DropAfterCommands(4)]).await;
    let mut session = connect(&down).await;
    let report = replay(&s.store, &mut session, &events, s.account, NOW)
        .await
        .expect("replay");
    assert_eq!(report.done, 0);
    assert_eq!(report.remaining, 2);
    let (account, inbox) = (s.account, s.inbox);
    drop(s);

    let store = Store::open(&path).expect("reopen");
    let ops = store.pending_ops(account).expect("ops");
    assert_eq!(ops.len(), 2);
    assert_eq!(ops[0].attempts, 1);
    assert_eq!(ops[0].next_attempt_at, NOW + 5);
    assert_eq!(store.list_messages(inbox, 10, 0).expect("list").len(), 2);

    // Not due yet: nothing is sent.
    let mut session = connect(&imap).await;
    let early = replay(&store, &mut session, &events, account, NOW + 1)
        .await
        .expect("replay");
    assert_eq!((early.done, early.remaining), (0, 2));
    let later = replay(&store, &mut session, &events, account, NOW + 5)
        .await
        .expect("replay");
    session.logout().await;
    assert_eq!((later.done, later.remaining), (2, 0));
    assert_eq!(server_flags(&imap, "INBOX", 1).await, ["\\Seen"]);
    assert_eq!(server_uids(&imap, "Archive").await.len(), 1);
}

#[tokio::test]
async fn without_move_it_copies_flags_and_uid_expunges() {
    let imap = fake(&[Quirk::NoMove], &[]).await;
    let s = setup(&imap, Store::open_in_memory().expect("store")).await;
    let events = Events::default();
    act(&s, 1, Action::Archive, &events);
    replay_now(&imap, &s, &events, NOW).await;
    assert_eq!(server_uids(&imap, "INBOX").await, [2, 3]);
    assert_eq!(server_uids(&imap, "Archive").await.len(), 1);
    let received = imap.received_commands().await;
    for want in ["UID COPY", "UID STORE", "UID EXPUNGE"] {
        assert!(received.iter().any(|c| c == want), "sent {want}");
    }
    assert!(!received.iter().any(|c| c == "UID MOVE"));
    assert!(!received.iter().any(|c| c == "EXPUNGE"));
}

#[tokio::test]
async fn without_move_or_uidplus_it_never_sends_a_bare_expunge() {
    let imap = fake(&[Quirk::NoMove, Quirk::NoUidplus], &[]).await;
    // Another client's message marked \Deleted must survive.
    imap.mailbox().add_flag("INBOX", 3, "\\Deleted").await;
    let s = setup(&imap, Store::open_in_memory().expect("store")).await;
    let events = Events::default();
    act(&s, 1, Action::Archive, &events);
    let report = replay_now(&imap, &s, &events, NOW).await;
    assert_eq!(report.done, 1);
    let received = imap.received_commands().await;
    assert!(!received.iter().any(|c| c == "EXPUNGE"), "{received:?}");
    assert!(!received.iter().any(|c| c == "UID EXPUNGE"));
    // The original stays flagged \Deleted on the server, hidden locally.
    // So does the other client's message: it survives on the server, and
    // like any \Deleted message it isn't listed (#519).
    assert_eq!(server_flags(&imap, "INBOX", 1).await, ["\\Deleted"]);
    assert!(server_uids(&imap, "INBOX").await.contains(&3));
    assert_eq!(s.visible_uids(s.inbox), [2]);
    assert_eq!(s.store.list_uids(s.inbox).expect("uids"), [1, 2, 3]);
}

#[tokio::test]
async fn a_permanent_no_undoes_the_change_and_fires_action_failed() {
    let imap = fake(&[], &[]).await;
    let s = setup(&imap, Store::open_in_memory().expect("store")).await;
    let events = Events::default();
    let id = s.message(1);
    act(
        &s,
        1,
        Action::Move {
            to: s.folder("Work"),
        },
        &events,
    );
    // Someone deleted the folder on the server meanwhile.
    imap.mailbox().delete_folder("Work").await;
    let report = replay_now(&imap, &s, &events, NOW).await;
    assert_eq!(report.failed, 1);
    assert_eq!(s.visible_uids(s.inbox), [1, 2, 3], "move undone");
    assert!(events.all().contains(&CoreEvent::ActionFailed {
        account_id: s.account,
        action: ActionKind::Move,
        message_ids: vec![id],
        reason: SyncErrorKind::Protocol,
    }));
    assert_eq!(s.store.count_pending_ops(s.account).expect("count"), 0);
}

#[tokio::test]
async fn replaying_a_move_after_a_dropped_connection_makes_no_duplicate() {
    let imap = fake(&[], &[]).await;
    let s = setup(&imap, Store::open_in_memory().expect("store")).await;
    let events = Events::default();
    act(&s, 1, Action::Archive, &events);
    // The server applies the MOVE, but the connection drops before the
    // client hears back: emulate it by moving on the server first.
    imap.mailbox()
        .move_messages("INBOX", |uid| uid == 1, "Archive")
        .await;
    let report = replay_now(&imap, &s, &events, NOW).await;
    assert_eq!(report.done, 1);
    assert_eq!(server_uids(&imap, "Archive").await.len(), 1, "no duplicate");
    assert_eq!(server_uids(&imap, "INBOX").await, [2, 3]);
}

#[tokio::test]
async fn a_copy_fallback_interrupted_after_copy_does_not_copy_again() {
    let imap = fake(&[Quirk::NoMove], &[]).await;
    let s = setup(&imap, Store::open_in_memory().expect("store")).await;
    let events = Events::default();
    act(&s, 1, Action::Archive, &events);
    // Answer login (three commands), SELECT, the SELECT of Archive and of
    // INBOX again that record Archive's UIDNEXT (#2197) and UID COPY, then
    // drop at the UID STORE.
    let flaky = FakeImap::builder()
        .mailbox(imap.mailbox().clone())
        .user(USER, PASSWORD)
        .quirk(Quirk::NoMove)
        .fault(Fault::DropAfterCommands(8))
        .start()
        .await
        .expect("starts");
    let mut session = connect(&flaky).await;
    let first = replay(&s.store, &mut session, &events, s.account, NOW)
        .await
        .expect("replay");
    assert_eq!(first.remaining, 1);
    assert_eq!(server_uids(&imap, "Archive").await.len(), 1, "copied once");
    let ops = s.store.pending_ops(s.account).expect("ops");
    assert_eq!(ops[0].step, 1, "progress saved");

    let sent = imap.received_commands().await.len();
    let second = replay_now(&imap, &s, &events, NOW + 60).await;
    assert_eq!(second.done, 1);
    assert_eq!(
        server_uids(&imap, "Archive").await.len(),
        1,
        "not copied twice"
    );
    assert_eq!(server_uids(&imap, "INBOX").await, [2, 3]);
    let after = imap.received_commands().await;
    assert!(
        !after.iter().skip(sent).any(|c| c == "UID SEARCH"),
        "step 1 saved: nothing to look for, {after:?}"
    );
}

/// The copies of INBOX message `n` (by its `Message-ID`) in `folder`.
async fn copies_of(imap: &FakeImap, folder: &str, n: usize) -> usize {
    let id = format!("Message-ID: <m{n}@example.org>");
    imap.mailbox()
        .messages(folder)
        .await
        .iter()
        .filter(|m| String::from_utf8_lossy(&m.raw).contains(&id))
        .count()
}

fn act_on(s: &Setup, uids: &[u32], action: Action, listener: &Events) -> Applied {
    let ids: Vec<MessageId> = uids.iter().map(|uid| s.message(*uid)).collect();
    apply_action(&s.store, &ids, action, NOW, listener)
        .expect("applies")
        .expect("something to do")
}

/// Records Archive's UIDNEXT with the only queued op, as a first attempt
/// does before its COPY (#2197).
async fn record_archive_floor(imap: &FakeImap, s: &Setup) {
    let ops = s.store.pending_ops(s.account).expect("ops");
    let op = ops.first().expect("an op");
    let target = mailcrane_store::OpTarget {
        uidvalidity: imap.mailbox().uidvalidity(),
        uidnext: imap.mailbox().uidnext("Archive").await,
    };
    s.store.set_op_target(op.id, target).expect("recorded");
}

fn op_step(s: &Setup) -> u8 {
    let ops = s.store.pending_ops(s.account).expect("ops");
    ops.first().expect("an op").step
}

/// #2197: the server ran the COPY but its OK never arrived, so step 1 was
/// never saved. The replay finds the copy and doesn't make a second one.
#[tokio::test]
async fn a_copy_fallback_whose_reply_was_lost_does_not_copy_again() {
    let imap = fake_with_ids(
        &[Quirk::NoMove],
        &[Fault::DropAfterCommandOnce("UID COPY".into())],
    )
    .await;
    let s = setup(&imap, Store::open_in_memory().expect("store")).await;
    let events = Events::default();
    act(&s, 1, Action::Archive, &events);
    let first = replay_now(&imap, &s, &events, NOW).await;
    assert_eq!(first.remaining, 1);
    assert_eq!(copies_of(&imap, "Archive", 1).await, 1, "the COPY ran");
    assert_eq!(op_step(&s), 0, "its OK never came");

    let second = replay_now(&imap, &s, &events, NOW + 60).await;
    assert_eq!(second.done, 1);
    assert_eq!(
        server_uids(&imap, "Archive").await.len(),
        1,
        "not copied twice"
    );
    assert_eq!(server_uids(&imap, "INBOX").await, [2, 3]);
    assert_eq!(s.store.count_pending_ops(s.account).expect("count"), 0);
}

/// #2197: the connection dropped after Archive's UIDNEXT was recorded but
/// before the COPY was sent. The replay finds no copy, so it copies.
#[tokio::test]
async fn a_copy_fallback_dropped_before_its_copy_copies_once() {
    let imap = fake_with_ids(&[Quirk::NoMove], &[]).await;
    let s = setup(&imap, Store::open_in_memory().expect("store")).await;
    let events = Events::default();
    act(&s, 1, Action::Archive, &events);
    // Login (three commands), SELECT INBOX, SELECT Archive, then drop at the
    // SELECT of INBOX again: the COPY is never sent.
    let flaky = FakeImap::builder()
        .mailbox(imap.mailbox().clone())
        .user(USER, PASSWORD)
        .quirk(Quirk::NoMove)
        .fault(Fault::DropAfterCommands(6))
        .start()
        .await
        .expect("starts");
    let mut session = connect(&flaky).await;
    let first = replay(&s.store, &mut session, &events, s.account, NOW)
        .await
        .expect("replay");
    assert_eq!(first.remaining, 1);
    assert!(
        server_uids(&imap, "Archive").await.is_empty(),
        "no COPY yet"
    );
    let ops = s.store.pending_ops(s.account).expect("ops");
    assert!(ops.first().and_then(|op| op.target).is_some(), "floor kept");

    let second = replay_now(&imap, &s, &events, NOW + 60).await;
    assert_eq!(second.done, 1);
    assert_eq!(copies_of(&imap, "Archive", 1).await, 1);
    assert_eq!(server_uids(&imap, "INBOX").await, [2, 3]);
}

/// #2197: a batch whose COPY ran for every message with the OK lost: none
/// is copied again.
#[tokio::test]
async fn a_lost_copy_reply_for_a_batch_copies_none_again() {
    let imap = fake_with_ids(
        &[Quirk::NoMove],
        &[Fault::DropAfterCommandOnce("UID COPY".into())],
    )
    .await;
    let s = setup(&imap, Store::open_in_memory().expect("store")).await;
    let events = Events::default();
    act_on(&s, &[1, 2, 3], Action::Archive, &events);
    let first = replay_now(&imap, &s, &events, NOW).await;
    assert_eq!(first.remaining, 1);
    assert_eq!(server_uids(&imap, "Archive").await.len(), 3);

    let second = replay_now(&imap, &s, &events, NOW + 60).await;
    assert_eq!(second.done, 1);
    for n in 1..=3 {
        assert_eq!(copies_of(&imap, "Archive", n).await, 1, "message {n}");
    }
    assert!(server_uids(&imap, "INBOX").await.is_empty());
}

/// #2197: only some of a batch reached the destination (a server that
/// copied a prefix before the drop): only the others are copied.
#[tokio::test]
async fn a_partly_copied_batch_copies_only_the_missing_messages() {
    let imap = fake_with_ids(&[Quirk::NoMove], &[]).await;
    let s = setup(&imap, Store::open_in_memory().expect("store")).await;
    let events = Events::default();
    act_on(&s, &[1, 2, 3], Action::Archive, &events);
    record_archive_floor(&imap, &s).await;
    imap.mailbox()
        .copy("INBOX", |uid| uid == 1, "Archive")
        .await;

    let report = replay_now(&imap, &s, &events, NOW).await;
    assert_eq!(report.done, 1);
    for n in 1..=3 {
        assert_eq!(copies_of(&imap, "Archive", n).await, 1, "message {n}");
    }
    assert!(server_uids(&imap, "INBOX").await.is_empty());
}

/// #2197: a message with the same Message-ID already in the destination
/// before the move (below the recorded UIDNEXT) isn't taken for this
/// move's copy: the COPY still runs, so the original is never expunged
/// without one.
#[tokio::test]
async fn an_older_copy_in_the_destination_is_not_taken_for_this_moves_copy() {
    let imap = fake_with_ids(&[Quirk::NoMove], &[]).await;
    let s = setup(&imap, Store::open_in_memory().expect("store")).await;
    let events = Events::default();
    imap.mailbox()
        .copy("INBOX", |uid| uid == 1, "Archive")
        .await;
    act(&s, 1, Action::Archive, &events);
    record_archive_floor(&imap, &s).await;

    let report = replay_now(&imap, &s, &events, NOW).await;
    assert_eq!(report.done, 1);
    assert_eq!(
        copies_of(&imap, "Archive", 1).await,
        2,
        "ours and the older"
    );
    assert_eq!(server_uids(&imap, "INBOX").await, [2, 3]);
}

/// #2197, #1924: a search answer that can't be read copies nothing on a
/// guess; the op is tried again. (A server without MOVE speaks IMAP4rev1,
/// where a left-out `* SEARCH` reads as nothing found, so the message is
/// copied, as before #2197.)
#[tokio::test]
async fn an_unreadable_message_id_search_retries_the_move() {
    let imap = fake_with_ids(
        &[Quirk::NoMove],
        &[Fault::EsearchUnreadableOnce("HEADER MESSAGE-ID".into())],
    )
    .await;
    let s = setup(&imap, Store::open_in_memory().expect("store")).await;
    let events = Events::default();
    act(&s, 1, Action::Archive, &events);
    record_archive_floor(&imap, &s).await;

    let first = replay_now(&imap, &s, &events, NOW).await;
    assert_eq!(first.remaining, 1);
    assert!(server_uids(&imap, "Archive").await.is_empty());
    assert_eq!(server_uids(&imap, "INBOX").await, [1, 2, 3]);
    assert_eq!(op_step(&s), 0);

    let second = replay_now(&imap, &s, &events, NOW + 60).await;
    assert_eq!(second.done, 1);
    assert_eq!(copies_of(&imap, "Archive", 1).await, 1);
    assert_eq!(server_uids(&imap, "INBOX").await, [2, 3]);
}

/// #2197, review: after the tries an unreadable answer gets, the move
/// copies anyway rather than hold up every later action of the account.
#[tokio::test]
async fn an_unreadable_message_id_search_after_its_tries_copies() {
    let imap = fake_with_ids(
        &[Quirk::NoMove],
        &[Fault::EsearchUnreadableOnce("HEADER MESSAGE-ID".into())],
    )
    .await;
    let s = setup(&imap, Store::open_in_memory().expect("store")).await;
    let events = Events::default();
    act(&s, 1, Action::Archive, &events);
    record_archive_floor(&imap, &s).await;
    let ops = s.store.pending_ops(s.account).expect("ops");
    let op = ops.first().expect("an op");
    s.store
        .defer_op(op.id, super::replay::COPY_SEARCH_TRIES, 0, "transient")
        .expect("deferred");

    let report = replay_now(&imap, &s, &events, NOW).await;
    assert_eq!(report.done, 1);
    assert_eq!(copies_of(&imap, "Archive", 1).await, 1);
    assert_eq!(server_uids(&imap, "INBOX").await, [2, 3]);
}

/// #2197, review: a message of another size with the same Message-ID (a
/// list's copy with a footer) that arrived above the floor is not this
/// move's copy: the COPY runs, so the original is never expunged without
/// one.
#[tokio::test]
async fn a_same_message_id_of_another_size_is_not_taken_for_the_copy() {
    let imap = fake_with_ids(&[Quirk::NoMove], &[]).await;
    let s = setup(&imap, Store::open_in_memory().expect("store")).await;
    let events = Events::default();
    act(&s, 1, Action::Archive, &events);
    record_archive_floor(&imap, &s).await;
    let mut footed = with_id(1);
    footed.extend_from_slice(b"-- \r\nThe list\r\n");
    imap.mailbox()
        .append("Archive", footed, Vec::new())
        .await
        .expect("appended");

    let report = replay_now(&imap, &s, &events, NOW).await;
    assert_eq!(report.done, 1);
    let archive = imap.mailbox().messages("Archive").await;
    assert!(archive.iter().any(|m| m.raw == with_id(1)), "ours copied");
    assert_eq!(archive.len(), 2);
    assert_eq!(server_uids(&imap, "INBOX").await, [2, 3]);
}

/// #2197, review: a destination the server won't select (copy-only rights,
/// RFC 4314 `i` without `r`) still takes the COPY, as before #2197.
#[tokio::test]
async fn a_destination_that_cant_be_selected_is_still_copied_into() {
    let imap = fake_with_ids(
        &[Quirk::NoMove],
        &[Fault::RefuseCommand {
            folder: None,
            text: "SELECT Archive".into(),
        }],
    )
    .await;
    let s = setup(&imap, Store::open_in_memory().expect("store")).await;
    let events = Events::default();
    act(&s, 1, Action::Archive, &events);

    let report = replay_now(&imap, &s, &events, NOW).await;
    assert_eq!((report.done, report.failed), (1, 0));
    assert_eq!(copies_of(&imap, "Archive", 1).await, 1);
    assert_eq!(server_uids(&imap, "INBOX").await, [2, 3]);
}

/// The second attempt of a move whose first COPY ran with its OK lost,
/// against a server that shares `imap`'s mailbox, has no MOVE and answers
/// with `fault`.
async fn replay_again_with(
    imap: &FakeImap,
    s: &Setup,
    events: &Events,
    fault: Fault,
) -> ReplayReport {
    replay_at_with(imap, s, events, fault, NOW + 60).await
}

/// [`replay_again_with`] at `now`.
async fn replay_at_with(
    imap: &FakeImap,
    s: &Setup,
    events: &Events,
    fault: Fault,
    now: i64,
) -> ReplayReport {
    let other = FakeImap::builder()
        .mailbox(imap.mailbox().clone())
        .user(USER, PASSWORD)
        .quirk(Quirk::NoMove)
        .fault(fault)
        .start()
        .await
        .expect("starts");
    let mut session = connect(&other).await;
    let report = replay(&s.store, &mut session, events, s.account, now)
        .await
        .expect("replay");
    session.logout().await;
    report
}

/// A first attempt of a move of INBOX message 1 to Archive whose COPY ran
/// but whose OK was lost (#2197).
async fn archive_with_lost_copy_reply() -> (FakeImap, Setup, Events) {
    let imap = fake_with_ids(
        &[Quirk::NoMove],
        &[Fault::DropAfterCommandOnce("UID COPY".into())],
    )
    .await;
    let s = setup(&imap, Store::open_in_memory().expect("store")).await;
    let events = Events::default();
    act(&s, 1, Action::Archive, &events);
    let first = replay_now(&imap, &s, &events, NOW).await;
    assert_eq!(first.remaining, 1);
    assert_eq!(copies_of(&imap, "Archive", 1).await, 1, "the COPY ran");
    assert_eq!(op_step(&s), 0, "its OK never came");
    (imap, s, events)
}

/// #2197 review: the copy the lost COPY made was deleted in another client
/// (flagged `\Deleted`, not expunged yet) before the retry. It isn't taken
/// for this move's copy, so the original is never expunged with only a
/// deleted copy left.
#[tokio::test]
async fn a_copy_flagged_deleted_is_not_taken_for_this_moves_copy() {
    let (imap, s, events) = archive_with_lost_copy_reply().await;
    let copy = *server_uids(&imap, "Archive").await.first().expect("a copy");
    imap.mailbox().add_flag("Archive", copy, "\\Deleted").await;

    let second = replay_now(&imap, &s, &events, NOW + 60).await;
    assert_eq!(second.done, 1);
    let live = imap
        .mailbox()
        .messages("Archive")
        .await
        .into_iter()
        .filter(|m| m.raw == with_id(1) && !m.flags.iter().any(|f| f == "\\Deleted"))
        .count();
    assert_eq!(live, 1, "copied again, not deleted");
    assert_eq!(server_uids(&imap, "INBOX").await, [2, 3]);
}

/// #2197 review: on the retry the server refuses to select the destination
/// for now (`NO [INUSE]`, RFC 5530 §3). The op waits; it doesn't copy
/// everything again without looking, and the next try finds the copy.
#[tokio::test]
async fn a_destination_refused_for_now_on_the_retry_is_not_copied_into_again() {
    let (imap, s, events) = archive_with_lost_copy_reply().await;

    let second = replay_again_with(
        &imap,
        &s,
        &events,
        Fault::RefuseCommandWithCode {
            text: "SELECT Archive".into(),
            code: "INUSE".into(),
        },
    )
    .await;
    assert_eq!((second.remaining, second.failed), (1, 0));
    assert_eq!(copies_of(&imap, "Archive", 1).await, 1, "not copied again");
    assert_eq!(server_uids(&imap, "INBOX").await, [1, 2, 3]);

    let third = replay_now(&imap, &s, &events, NOW + 600).await;
    assert_eq!(third.done, 1);
    assert_eq!(copies_of(&imap, "Archive", 1).await, 1);
    assert_eq!(server_uids(&imap, "INBOX").await, [2, 3]);
}

/// #2197 review: a destination refused for now waits even on a first
/// attempt (a later one may follow a COPY whose OK was lost with no floor
/// recorded), but once the move has had its tries it is copied into, so the
/// account's later actions don't wait for good.
#[tokio::test]
async fn a_destination_refused_for_now_waits_then_is_copied_into_after_its_tries() {
    let imap = fake_with_ids(&[Quirk::NoMove], &[]).await;
    let s = setup(&imap, Store::open_in_memory().expect("store")).await;
    let events = Events::default();
    let in_use = || Fault::RefuseCommandWithCode {
        text: "SELECT Archive".into(),
        code: "INUSE".into(),
    };
    act(&s, 1, Action::Archive, &events);
    let first = replay_again_with(&imap, &s, &events, in_use()).await;
    assert_eq!(
        (first.remaining, first.failed),
        (1, 0),
        "first attempt waits"
    );
    assert!(server_uids(&imap, "Archive").await.is_empty());

    defer_past_copy_search_tries(&s);
    let late = replay_again_with(&imap, &s, &events, in_use()).await;
    assert_eq!((late.done, late.failed), (1, 0), "after its tries");
    assert_eq!(copies_of(&imap, "Archive", 1).await, 1);
    assert_eq!(server_uids(&imap, "INBOX").await, [2, 3]);
}

/// #2197 review: a Message-ID search still refused for now once the move
/// has had its tries copies again, a rare duplicate traded for an account
/// whose later actions don't wait for good.
#[tokio::test]
async fn a_message_id_search_refused_for_now_after_its_tries_copies_again() {
    let (imap, s, events) = archive_with_lost_copy_reply().await;
    defer_past_copy_search_tries(&s);

    let late = replay_again_with(
        &imap,
        &s,
        &events,
        Fault::RefuseCommandWithCode {
            text: "HEADER MESSAGE-ID".into(),
            code: "UNAVAILABLE".into(),
        },
    )
    .await;
    assert_eq!((late.done, late.failed), (1, 0));
    assert_eq!(copies_of(&imap, "Archive", 1).await, 2, "copied again");
    assert_eq!(server_uids(&imap, "INBOX").await, [2, 3]);
}

/// Gives the only queued op [`super::replay::COPY_SEARCH_TRIES`] attempts,
/// due now.
fn defer_past_copy_search_tries(s: &Setup) {
    let ops = s.store.pending_ops(s.account).expect("ops");
    let op = ops.first().expect("an op");
    s.store
        .defer_op(op.id, super::replay::COPY_SEARCH_TRIES, 0, "transient")
        .expect("deferred");
}

/// #2197 review: on the retry the server refuses the Message-ID search for
/// now (`NO [UNAVAILABLE]`, RFC 5530 §3). The op waits instead of copying
/// again, and the next try finds the copy.
#[tokio::test]
async fn a_message_id_search_refused_for_now_does_not_copy_again() {
    let (imap, s, events) = archive_with_lost_copy_reply().await;

    let second = replay_again_with(
        &imap,
        &s,
        &events,
        Fault::RefuseCommandWithCode {
            text: "HEADER MESSAGE-ID".into(),
            code: "UNAVAILABLE".into(),
        },
    )
    .await;
    assert_eq!((second.remaining, second.failed), (1, 0));
    assert_eq!(copies_of(&imap, "Archive", 1).await, 1, "not copied again");
    assert_eq!(server_uids(&imap, "INBOX").await, [1, 2, 3]);

    let third = replay_now(&imap, &s, &events, NOW + 600).await;
    assert_eq!(third.done, 1);
    assert_eq!(copies_of(&imap, "Archive", 1).await, 1);
    assert_eq!(server_uids(&imap, "INBOX").await, [2, 3]);
}

/// #2197: the destination was renumbered since its UIDNEXT was recorded
/// (another UIDVALIDITY): the old floor means nothing there, so the
/// message is copied again. A rare duplicate beats a lost message.
#[tokio::test]
async fn a_renumbered_destination_copies_again() {
    let imap = fake_with_ids(
        &[Quirk::NoMove],
        &[Fault::DropAfterCommandOnce("UID COPY".into())],
    )
    .await;
    let s = setup(&imap, Store::open_in_memory().expect("store")).await;
    let events = Events::default();
    act(&s, 1, Action::Archive, &events);
    let first = replay_now(&imap, &s, &events, NOW).await;
    assert_eq!(first.remaining, 1);
    assert_eq!(copies_of(&imap, "Archive", 1).await, 1);
    // As recorded under an older UIDVALIDITY of Archive.
    let ops = s.store.pending_ops(s.account).expect("ops");
    let op = ops.first().expect("an op");
    let old = mailcrane_store::OpTarget {
        uidvalidity: imap.mailbox().uidvalidity().wrapping_add(1),
        uidnext: 1,
    };
    s.store.set_op_target(op.id, old).expect("recorded");

    let second = replay_now(&imap, &s, &events, NOW + 60).await;
    assert_eq!(second.done, 1);
    assert_eq!(copies_of(&imap, "Archive", 1).await, 2, "copied again");
    assert_eq!(server_uids(&imap, "INBOX").await, [2, 3]);
}

/// #2197: a message without a Message-ID header can't be found again (the
/// fake's envelope gives it a stand-in ID the copy doesn't carry), so a lost
/// COPY reply still means a second copy, as before; nothing fails.
#[tokio::test]
async fn a_lost_copy_reply_without_a_message_id_copies_again() {
    let imap = fake(
        &[Quirk::NoMove],
        &[Fault::DropAfterCommandOnce("UID COPY".into())],
    )
    .await;
    let s = setup(&imap, Store::open_in_memory().expect("store")).await;
    let events = Events::default();
    act(&s, 1, Action::Archive, &events);
    let first = replay_now(&imap, &s, &events, NOW).await;
    assert_eq!(first.remaining, 1);

    let second = replay_now(&imap, &s, &events, NOW + 60).await;
    assert_eq!(second.done, 1);
    assert_eq!(server_uids(&imap, "Archive").await.len(), 2);
    assert_eq!(server_uids(&imap, "INBOX").await, [2, 3]);
    assert_eq!(s.store.count_pending_ops(s.account).expect("count"), 0);
}

/// #2197: with MOVE nothing changes: no SELECT of the destination, no
/// search.
#[tokio::test]
async fn a_move_with_move_neither_selects_nor_searches_the_destination() {
    let imap = fake_with_ids(&[], &[]).await;
    let s = setup(&imap, Store::open_in_memory().expect("store")).await;
    let events = Events::default();
    act(&s, 1, Action::Archive, &events);
    let (sent_before, selected_before) = (
        imap.received_commands().await.len(),
        imap.selected_folders().await.len(),
    );
    let report = replay_now(&imap, &s, &events, NOW).await;
    assert_eq!(report.done, 1);
    let selected = imap.selected_folders().await;
    assert_eq!(
        selected.get(selected_before..),
        Some(&["INBOX".to_string()][..])
    );
    let sent = imap.received_commands().await;
    assert!(
        !sent.iter().skip(sent_before).any(|c| c == "UID SEARCH"),
        "{sent:?}"
    );
    assert_eq!(copies_of(&imap, "Archive", 1).await, 1);
}

/// #2513 review: a move queued before the destination was marked not
/// selectable, by a build that didn't drop it, fails as a refused move
/// instead of looping; the message shows again in its folder.
#[tokio::test]
async fn a_move_into_a_folder_marked_not_selectable_earlier_is_refused_at_replay() {
    for quirk in [&[][..], &[Quirk::NoMove][..]] {
        let imap = fake_with_ids(quirk, &[]).await;
        let s = setup(&imap, Store::open_in_memory().expect("store")).await;
        let events = Events::default();
        act(&s, 1, Action::Archive, &events);
        let mut row = s
            .store
            .get_folder(s.folder("Archive"))
            .expect("get")
            .expect("folder")
            .details;
        row.selectable = false;
        s.store.upsert_folder(&row).expect("marked");
        let report = replay_now(&imap, &s, &events, NOW).await;
        assert_eq!(report.done, 0);
        assert_eq!(s.store.count_pending_ops(s.account).expect("count"), 0);
        assert_eq!(copies_of(&imap, "Archive", 1).await, 0);
        assert_eq!(copies_of(&imap, "INBOX", 1).await, 1);
    }
}

/// #2197, same root cause: a MOVE whose OK was lost moved the message
/// already; the replay's MOVE then finds nothing to move and the op ends,
/// with one copy and no error loop.
#[tokio::test]
async fn a_move_whose_reply_was_lost_ends_with_one_copy() {
    let imap = fake_with_ids(&[], &[Fault::DropAfterCommandOnce("UID MOVE".into())]).await;
    let s = setup(&imap, Store::open_in_memory().expect("store")).await;
    let events = Events::default();
    act(&s, 1, Action::Archive, &events);
    let first = replay_now(&imap, &s, &events, NOW).await;
    assert_eq!(first.remaining, 1);

    let second = replay_now(&imap, &s, &events, NOW + 60).await;
    assert_eq!(second.done, 1);
    assert_eq!(copies_of(&imap, "Archive", 1).await, 1);
    assert_eq!(server_uids(&imap, "INBOX").await, [2, 3]);
    assert_eq!(s.store.count_pending_ops(s.account).expect("count"), 0);
}

/// #1112: read then unread before replay sends both, in order, so the last one wins on the
/// server too (another client may have changed it in between).
#[tokio::test]
async fn read_then_unread_before_replay_sends_both_in_order() {
    let imap = fake(&[], &[]).await;
    let s = setup(&imap, Store::open_in_memory().expect("store")).await;
    let events = Events::default();
    act(&s, 1, Action::MarkRead, &events);
    let second = act(&s, 1, Action::MarkUnread, &events);
    assert!(second.queued);
    let report = replay_now(&imap, &s, &events, NOW).await;
    assert_eq!(report.done, 2);
    let flags = server_flags(&imap, "INBOX", 1).await;
    assert!(
        !flags.iter().any(|f| f == "\\Seen"),
        "unread, the last action: {flags:?}"
    );
}

#[tokio::test]
async fn messages_already_in_the_wanted_state_are_skipped() {
    let imap = fake(&[], &[]).await;
    let s = setup(&imap, Store::open_in_memory().expect("store")).await;
    let events = Events::default();
    let first = act(&s, 1, Action::MarkUnread, &events);
    assert!(!first.queued, "already unread");
    assert_eq!(s.store.count_pending_ops(s.account).expect("count"), 0);
}

#[tokio::test]
async fn bad_requests_change_nothing() {
    let imap = fake(&[], &[]).await;
    let s = setup(&imap, Store::open_in_memory().expect("store")).await;
    let events = Events::default();
    let unknown = apply_action(&s.store, &[MessageId(999)], Action::Flag, NOW, &events);
    assert!(matches!(unknown, Err(ActionError::UnknownMessage)));
    let bad_folder = apply_action(
        &s.store,
        &[s.message(1)],
        Action::Move { to: FolderId(999) },
        NOW,
        &events,
    );
    assert!(matches!(bad_folder, Err(ActionError::UnknownFolder)));
    assert_eq!(
        apply_action(&s.store, &[], Action::Flag, NOW, &events).expect("ok"),
        None
    );
    assert_eq!(s.store.count_pending_ops(s.account).expect("count"), 0);
    assert!(events.all().is_empty());
}

/// Multi-select (M4-14): every selected message in one op, one server move.
/// The replay names each folder its moves reached, once, so the caller
/// syncs them (#1448); a flag change names none.
#[tokio::test]
async fn the_replay_reports_the_folders_moved_into() {
    let imap = fake(&[], &[]).await;
    let s = setup(&imap, Store::open_in_memory().expect("store")).await;
    let events = Events::default();

    act(&s, 1, Action::MarkRead, &events);
    let report = replay_now(&imap, &s, &events, NOW).await;
    assert_eq!(report.done, 1);
    assert!(report.moved_into.is_empty());

    let work = s.folder("Work");
    act(&s, 2, Action::Move { to: work }, &events);
    act(&s, 3, Action::Move { to: work }, &events);
    let report = replay_now(&imap, &s, &events, NOW).await;
    assert_eq!(report.done, 2);
    assert_eq!(report.moved_into, vec![work]);
}

#[tokio::test]
async fn bulk_archive_is_one_op_and_reaches_the_server() {
    let imap = fake(&[], &[]).await;
    let s = setup(&imap, Store::open_in_memory().expect("store")).await;
    let events = Events::default();
    let ids = [s.message(1), s.message(2), s.message(3)];

    let applied =
        apply_bulk_action(&s.store, &ids, Action::Archive, NOW, &events).expect("applies");
    assert_eq!(applied.accounts, [s.account]);
    assert_eq!(applied.messages.len(), 3);
    assert!(s.visible_uids(s.inbox).is_empty(), "hidden at once");
    let ops = s.store.pending_ops(s.account).expect("ops");
    assert_eq!(ops.len(), 1, "one op for the folder");
    assert_eq!(ops[0].messages.len(), 3);
    assert_eq!(
        events.all(),
        [CoreEvent::MessagesChanged { folder_id: s.inbox }]
    );

    let report = replay_now(&imap, &s, &events, NOW).await;
    assert_eq!(report.done, 1);
    assert!(server_uids(&imap, "INBOX").await.is_empty());
    assert_eq!(server_uids(&imap, "Archive").await.len(), 3);
}

#[tokio::test]
async fn bulk_undo_before_replay_puts_everything_back_and_sends_nothing() {
    let imap = fake(&[], &[]).await;
    let s = setup(&imap, Store::open_in_memory().expect("store")).await;
    let events = Events::default();
    let ids = [s.message(1), s.message(2)];
    let applied = apply_bulk_action(&s.store, &ids, Action::Delete, NOW, &events).expect("applies");
    assert_eq!(s.visible_uids(s.inbox), [3]);

    let undo = undo_bulk(&s.store, &applied.messages, &events).expect("undoes");
    assert_eq!(
        undo,
        BulkUndo {
            undone: 2,
            too_late: 0
        }
    );
    assert_eq!(s.visible_uids(s.inbox), [1, 2, 3]);
    assert_eq!(s.store.count_pending_ops(s.account).expect("count"), 0);
    replay_now(&imap, &s, &events, NOW).await;
    assert_eq!(server_uids(&imap, "INBOX").await.len(), 3);
    assert!(server_uids(&imap, "Trash").await.is_empty());
}

#[tokio::test]
async fn bulk_undo_after_replay_is_too_late() {
    let imap = fake(&[], &[]).await;
    let s = setup(&imap, Store::open_in_memory().expect("store")).await;
    let events = Events::default();
    let applied = apply_bulk_action(&s.store, &[s.message(1)], Action::Archive, NOW, &events)
        .expect("applies");
    replay_now(&imap, &s, &events, NOW).await;
    let undo = undo_bulk(&s.store, &applied.messages, &events).expect("runs");
    assert_eq!(
        undo,
        BulkUndo {
            undone: 0,
            too_late: 1
        }
    );
}

#[tokio::test]
async fn bulk_flag_skips_messages_already_flagged_and_counts_each_once() {
    let imap = fake(&[], &[]).await;
    let s = setup(&imap, Store::open_in_memory().expect("store")).await;
    let events = Events::default();
    act(&s, 1, Action::Flag, &events);
    let ids = [s.message(1), s.message(2), s.message(2)];
    let applied = apply_bulk_action(&s.store, &ids, Action::Flag, NOW, &events).expect("applies");
    assert_eq!(applied.messages, [s.message(2)]);
    let none = apply_bulk_action(&s.store, &[s.message(1)], Action::Flag, NOW, &events)
        .expect("nothing to do");
    assert_eq!(none, BulkApplied::default());
}

/// A virtual folder in `s`'s account, such as Gmail's Starred (#390).
fn add_virtual_folder(s: &Setup) -> FolderId {
    s.store
        .upsert_folder(&mailcrane_store::NewFolder {
            account_id: s.account,
            remote_name: "[Gmail]/Starred".into(),
            display_name: "Starred".into(),
            delimiter: Some("/".into()),
            role: None,
            uidvalidity: None,
            uidnext: None,
            highestmodseq: None,
            is_subscribed: true,
            selectable: true,
            virtual_role: Some(mailcrane_store::VirtualRole::Starred),
        })
        .expect("virtual folder")
}

#[tokio::test]
async fn nothing_moves_into_a_folder_that_is_not_selectable() {
    // #2513 review: a move queued into it would fail at every replay, with
    // its messages hidden; nothing is queued or changed.
    let imap = fake(&[], &[]).await;
    let s = setup(&imap, Store::open_in_memory().expect("store")).await;
    let no_select = s
        .store
        .upsert_folder(&mailcrane_store::NewFolder {
            account_id: s.account,
            remote_name: "Projects".into(),
            display_name: "Projects".into(),
            delimiter: Some("/".into()),
            role: None,
            uidvalidity: None,
            uidnext: None,
            highestmodseq: None,
            is_subscribed: true,
            selectable: false,
            virtual_role: None,
        })
        .expect("folder");
    let events = Events::default();
    let moved = apply_action(
        &s.store,
        &[s.message(1)],
        Action::Move { to: no_select },
        NOW,
        &events,
    );
    assert!(matches!(moved, Err(ActionError::NotADestination)));
    let bulk = apply_bulk_action(
        &s.store,
        &[s.message(1)],
        Action::Move { to: no_select },
        NOW,
        &events,
    );
    assert!(matches!(bulk, Err(ActionError::NotADestination)));
    assert_eq!(s.store.count_pending_ops(s.account).expect("count"), 0);
    assert!(events.all().is_empty());
}

#[tokio::test]
async fn nothing_moves_into_a_virtual_folder() {
    // #390 review: the core refuses it, whatever the app offers; nothing is
    // queued or changed.
    let imap = fake(&[], &[]).await;
    let s = setup(&imap, Store::open_in_memory().expect("store")).await;
    let starred = add_virtual_folder(&s);
    let events = Events::default();
    let moved = apply_action(
        &s.store,
        &[s.message(1)],
        Action::Move { to: starred },
        NOW,
        &events,
    );
    assert!(matches!(moved, Err(ActionError::NotADestination)));
    let bulk = apply_bulk_action(
        &s.store,
        &[s.message(1)],
        Action::Move { to: starred },
        NOW,
        &events,
    );
    assert!(matches!(bulk, Err(ActionError::NotADestination)));
    assert_eq!(s.store.count_pending_ops(s.account).expect("count"), 0);
    assert!(events.all().is_empty());
}

#[tokio::test]
async fn a_rule_moving_into_a_virtual_folder_cant_be_saved() {
    // #390 review: saving checks every move target.
    let imap = fake(&[], &[]).await;
    let s = setup(&imap, Store::open_in_memory().expect("store")).await;
    let starred = add_virtual_folder(&s);
    let rule = |to: FolderId| crate::rules::NewRule {
        account_id: Some(s.account),
        name: "R".into(),
        enabled: true,
        match_all: true,
        stop_processing: false,
        conditions: vec![crate::rules::RuleCondition::Subject("x".into())],
        actions: vec![
            crate::rules::RuleAction::MarkRead,
            crate::rules::RuleAction::Move(to),
        ],
    };
    assert!(!crate::rules::targets_take_moves(&s.store, &rule(starred)).expect("check"));
    assert!(crate::rules::targets_take_moves(&s.store, &rule(s.inbox)).expect("check"));
}

#[tokio::test]
async fn a_renumbered_folder_drops_its_queued_actions_and_says_so() {
    // #517: the server reset the inbox's UIDVALIDITY, so UIDs 1-3 are other
    // messages now. Changes queued against the old UIDs must not touch them.
    let imap = fake(&[], &[]).await;
    let s = setup(&imap, Store::open_in_memory().expect("store")).await;
    let events = Events::default();
    apply_action(&s.store, &[s.message(1)], Action::Archive, NOW, &events).expect("archive");
    apply_action(&s.store, &[s.message(2)], Action::Delete, NOW, &events).expect("delete");
    assert_eq!(s.store.count_pending_ops(s.account).expect("count"), 2);
    imap.mailbox().set_uidvalidity(2);
    imap.mailbox()
        .replace_folder("INBOX", (1..=3).map(|n| raw(n + 100)).collect())
        .await;

    // Replay first, as a sync does: the renumbered folder applies nothing;
    // replay resets it and drops the actions, saying why.
    let report = replay_now(&imap, &s, &events, NOW + 1).await;
    assert_eq!((report.done, report.failed), (0, 2));
    // The folder's sync then refills it from the server.
    let mut session = connect(&imap).await;
    FolderSyncer::new(
        &s.store,
        &mut session,
        &events,
        s.account,
        SyncConfig::default(),
    )
    .sync_folder(s.inbox)
    .await
    .expect("sync");
    session.logout().await;

    assert_eq!(s.store.count_pending_ops(s.account).expect("count"), 0);
    assert!(
        imap.mailbox().messages("Archive").await.is_empty(),
        "nothing archived"
    );
    assert!(
        imap.mailbox().messages("Trash").await.is_empty(),
        "nothing deleted"
    );
    assert_eq!(imap.mailbox().messages("INBOX").await.len(), 3);
    let dropped: Vec<ActionKind> = events
        .all()
        .iter()
        .filter_map(|e| match e {
            CoreEvent::ActionFailed {
                action,
                reason: SyncErrorKind::FolderReset,
                ..
            } => Some(*action),
            _ => None,
        })
        .collect();
    assert_eq!(
        dropped,
        [ActionKind::Move, ActionKind::Move],
        "archive and delete (to Trash)"
    );
}

#[tokio::test]
async fn a_renumbered_folder_does_not_hold_up_other_folders_actions() {
    // #517 review: an action in a renumbered folder must not stall the
    // account's queue until that folder happens to be synced.
    let imap = fake(&[], &[]).await;
    let s = setup(&imap, Store::open_in_memory().expect("store")).await;
    let events = Events::default();
    imap.mailbox().replace_folder("Work", vec![raw(50)]).await;
    // The server renumbers its folders; Work is synced after that, the
    // inbox not yet.
    imap.mailbox().set_uidvalidity(2);
    let work = s.folder("Work");
    let mut session = connect(&imap).await;
    FolderSyncer::new(
        &s.store,
        &mut session,
        &events,
        s.account,
        SyncConfig::default(),
    )
    .sync_folder(work)
    .await
    .expect("sync");
    session.logout().await;
    let work_message = s
        .store
        .list_messages(work, 10, 0)
        .expect("list")
        .first()
        .map(|m| m.id)
        .expect("synced");

    // Queued first: an archive in the stale inbox; then a flag in Work.
    act(&s, 1, Action::Archive, &events);
    apply_action(&s.store, &[work_message], Action::Flag, NOW, &events).expect("flag");

    let report = replay_now(&imap, &s, &events, NOW + 1).await;
    assert_eq!((report.done, report.failed, report.remaining), (1, 1, 0));
    assert_eq!(server_flags(&imap, "Work", 1).await, ["\\Flagged"]);
    assert!(
        imap.mailbox().messages("Archive").await.is_empty(),
        "nothing archived"
    );
    assert_eq!(s.store.count_pending_ops(s.account).expect("count"), 0);
    assert!(events.all().iter().any(|e| matches!(
        e,
        CoreEvent::ActionFailed {
            action: ActionKind::Move,
            reason: SyncErrorKind::FolderReset,
            ..
        }
    )));
}

/// A message with its own `Message-ID`, so it can be found again (#541).
fn with_id(n: usize) -> Vec<u8> {
    format!(
        "From: bob@example.org\r\nSubject: Message {n}\r\nMessage-ID: <m{n}@example.org>\r\n\r\nBody {n}\r\n"
    )
    .into_bytes()
}

/// Archives UID 1 without `MOVE`, and drops the connection right after the
/// `UID COPY`: the action is half done (copied, the original still there).
async fn half_done_archive(imap: &FakeImap, s: &Setup, events: &Events) -> MessageId {
    let id = s.message(1);
    act(s, 1, Action::Archive, events);
    // Login (three commands), SELECT, the SELECT of Archive and of INBOX
    // again that record Archive's UIDNEXT (#2197) and UID COPY, then drop at
    // the STORE.
    let flaky = FakeImap::builder()
        .mailbox(imap.mailbox().clone())
        .user(USER, PASSWORD)
        .quirk(Quirk::NoMove)
        .fault(Fault::DropAfterCommands(8))
        .start()
        .await
        .expect("starts");
    let mut session = connect(&flaky).await;
    let first = replay(&s.store, &mut session, events, s.account, NOW)
        .await
        .expect("replay");
    assert_eq!(first.remaining, 1);
    assert_eq!(s.store.pending_ops(s.account).expect("ops")[0].step, 1);
    assert_eq!(server_uids(imap, "Archive").await.len(), 1, "copied");
    id
}

fn folder_reset_reasons(events: &Events) -> Vec<SyncErrorKind> {
    events
        .all()
        .iter()
        .filter_map(|e| match e {
            CoreEvent::ActionFailed { reason, .. } => Some(*reason),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn a_half_done_move_is_finished_by_message_id_after_a_renumber() {
    // #541: the copy is in Archive; dropping the move would leave the
    // original in the inbox too (AGENTS.md §3).
    let imap = fake(&[Quirk::NoMove], &[]).await;
    imap.mailbox()
        .replace_folder("INBOX", (1..=3).map(with_id).collect())
        .await;
    let s = setup(&imap, Store::open_in_memory().expect("store")).await;
    let events = Events::default();
    half_done_archive(&imap, &s, &events).await;
    // The server renumbers the inbox: same messages, new UIDVALIDITY.
    imap.mailbox().set_uidvalidity(2);
    imap.mailbox()
        .replace_folder("INBOX", [3, 1, 2].into_iter().map(with_id).collect())
        .await;

    let report = replay_now(&imap, &s, &events, NOW + 60).await;
    assert_eq!((report.done, report.failed), (1, 0));
    // Found again as UID 2 now, deleted and expunged; nothing else touched.
    assert_eq!(server_uids(&imap, "INBOX").await, [1, 3]);
    assert_eq!(server_uids(&imap, "Archive").await.len(), 1, "one copy");
    assert_eq!(s.store.count_pending_ops(s.account).expect("count"), 0);
    assert!(
        folder_reset_reasons(&events).is_empty(),
        "nothing to report"
    );
}

/// #1924: after a renumber the half-done move looks for its original by
/// Message-ID and gets an ESEARCH it can't read. Whether the original is
/// still there is unknown, so the message is not taken as finished: the
/// op is handled as for a refused search, nothing is expunged, and the user
/// hears the move wasn't finished. Before the fix the empty answer counted
/// the move done, silently, with the original still in the inbox.
#[tokio::test]
async fn a_half_done_move_with_no_search_answer_is_kept() {
    let imap = fake(&[Quirk::NoMove], &[]).await;
    imap.mailbox()
        .replace_folder("INBOX", (1..=3).map(with_id).collect())
        .await;
    let s = setup(&imap, Store::open_in_memory().expect("store")).await;
    let events = Events::default();
    let id = half_done_archive(&imap, &s, &events).await;
    imap.mailbox().set_uidvalidity(2);
    imap.mailbox()
        .replace_folder("INBOX", [3, 1, 2].into_iter().map(with_id).collect())
        .await;
    let unreadable = FakeImap::builder()
        .mailbox(imap.mailbox().clone())
        .user(USER, PASSWORD)
        .quirk(Quirk::NoMove)
        .quirk(Quirk::EsearchUnreadable)
        .start()
        .await
        .expect("starts");

    let report = replay_now(&unreadable, &s, &events, NOW + 60).await;

    assert_eq!((report.done, report.failed), (0, 1), "not counted done");
    assert_eq!(server_uids(&imap, "INBOX").await, [1, 2, 3], "untouched");
    assert!(events.all().contains(&CoreEvent::ActionFailed {
        account_id: s.account,
        action: ActionKind::Move,
        message_ids: vec![id],
        reason: SyncErrorKind::FolderResetUnfinished,
    }));
}

#[tokio::test]
async fn a_half_done_move_that_cant_be_told_apart_is_reported_unfinished() {
    // #541: two messages share the Message-ID after the reset, so neither
    // is deleted; the user hears the move wasn't finished. Here the sync
    // finds the renumbering first.
    let imap = fake(&[Quirk::NoMove], &[]).await;
    imap.mailbox()
        .replace_folder("INBOX", (1..=3).map(with_id).collect())
        .await;
    let s = setup(&imap, Store::open_in_memory().expect("store")).await;
    let events = Events::default();
    let id = half_done_archive(&imap, &s, &events).await;
    imap.mailbox().set_uidvalidity(2);
    imap.mailbox()
        .replace_folder("INBOX", [1, 1, 2].into_iter().map(with_id).collect())
        .await;

    let mut session = connect(&imap).await;
    FolderSyncer::new(
        &s.store,
        &mut session,
        &events,
        s.account,
        SyncConfig::default(),
    )
    .sync_folder(s.inbox)
    .await
    .expect("sync");
    session.logout().await;

    assert_eq!(server_uids(&imap, "INBOX").await, [1, 2, 3], "untouched");
    assert_eq!(s.store.count_pending_ops(s.account).expect("count"), 0);
    assert!(events.all().contains(&CoreEvent::ActionFailed {
        account_id: s.account,
        action: ActionKind::Move,
        message_ids: vec![id],
        reason: SyncErrorKind::FolderResetUnfinished,
    }));
}

#[tokio::test]
async fn an_action_not_yet_started_is_dropped_as_before_after_a_renumber() {
    // #541: only half-done actions are finished; one that never reached the
    // server is dropped and reported as a plain folder reset.
    let imap = fake(&[], &[]).await;
    imap.mailbox()
        .replace_folder("INBOX", (1..=3).map(with_id).collect())
        .await;
    let s = setup(&imap, Store::open_in_memory().expect("store")).await;
    let events = Events::default();
    act(&s, 1, Action::Archive, &events);
    imap.mailbox().set_uidvalidity(2);
    let report = replay_now(&imap, &s, &events, NOW + 1).await;
    assert_eq!((report.done, report.failed), (0, 1));
    assert_eq!(server_uids(&imap, "INBOX").await.len(), 3, "not archived");
    assert_eq!(folder_reset_reasons(&events), [SyncErrorKind::FolderReset]);
}

/// [`with_id`] with another body: the same `Message-ID`, another size.
fn with_id_other_body(n: usize) -> Vec<u8> {
    format!(
        "From: bob@example.org\r\nSubject: Message {n}\r\nMessage-ID: <m{n}@example.org>\r\n\r\nA longer, different body {n}\r\n"
    )
    .into_bytes()
}

#[tokio::test]
async fn a_lone_match_of_another_size_is_not_expunged() {
    // #585 review: the original was deleted elsewhere; a duplicate with its
    // Message-ID (a mailing-list copy) must not be taken for it.
    let imap = fake(&[Quirk::NoMove], &[]).await;
    imap.mailbox()
        .replace_folder("INBOX", (1..=3).map(with_id).collect())
        .await;
    let s = setup(&imap, Store::open_in_memory().expect("store")).await;
    let events = Events::default();
    let id = half_done_archive(&imap, &s, &events).await;
    imap.mailbox().set_uidvalidity(2);
    imap.mailbox()
        .replace_folder("INBOX", vec![with_id_other_body(1), with_id(2)])
        .await;

    let report = replay_now(&imap, &s, &events, NOW + 60).await;
    assert_eq!((report.done, report.failed), (0, 1));
    assert_eq!(server_uids(&imap, "INBOX").await, [1, 2], "untouched");
    assert!(events.all().contains(&CoreEvent::ActionFailed {
        account_id: s.account,
        action: ActionKind::Move,
        message_ids: vec![id],
        reason: SyncErrorKind::FolderResetUnfinished,
    }));
}

#[tokio::test]
async fn a_half_done_move_past_the_flag_is_found_among_flagged_messages_only() {
    // #585 review: once `\Deleted` was set, only a flagged message can be
    // the original; an unflagged duplicate of the same size stays.
    let imap = fake(&[Quirk::NoMove], &[]).await;
    imap.mailbox()
        .replace_folder("INBOX", (1..=3).map(with_id).collect())
        .await;
    let s = setup(&imap, Store::open_in_memory().expect("store")).await;
    let events = Events::default();
    act(&s, 1, Action::Archive, &events);
    // Login, SELECT, the two SELECTs that record Archive's UIDNEXT (#2197),
    // UID COPY and UID STORE answered, then a drop at the UID EXPUNGE.
    let flaky = FakeImap::builder()
        .mailbox(imap.mailbox().clone())
        .user(USER, PASSWORD)
        .quirk(Quirk::NoMove)
        .fault(Fault::DropAfterCommands(9))
        .start()
        .await
        .expect("starts");
    let mut session = connect(&flaky).await;
    replay(&s.store, &mut session, &events, s.account, NOW)
        .await
        .expect("replay");
    assert_eq!(s.store.pending_ops(s.account).expect("ops")[0].step, 2);
    imap.mailbox().set_uidvalidity(2);
    imap.mailbox()
        .replace_folder("INBOX", vec![with_id(1), with_id(1), with_id(2)])
        .await;
    imap.mailbox().add_flag("INBOX", 2, "\\Deleted").await;

    let report = replay_now(&imap, &s, &events, NOW + 60).await;
    assert_eq!((report.done, report.failed), (1, 0));
    assert_eq!(server_uids(&imap, "INBOX").await, [1, 3], "the flagged one");
    assert!(folder_reset_reasons(&events).is_empty());
}

#[tokio::test]
async fn finishing_cut_off_by_a_dropped_connection_is_tried_again() {
    // #585 review: the half-done move stays queued and the folder isn't
    // reset until it is finished.
    let imap = fake(&[Quirk::NoMove], &[]).await;
    imap.mailbox()
        .replace_folder("INBOX", (1..=3).map(with_id).collect())
        .await;
    let s = setup(&imap, Store::open_in_memory().expect("store")).await;
    let events = Events::default();
    half_done_archive(&imap, &s, &events).await;
    imap.mailbox().set_uidvalidity(2);
    imap.mailbox()
        .replace_folder("INBOX", (1..=3).map(with_id).collect())
        .await;
    // Login and SELECT answered, then a drop at the UID SEARCH.
    let flaky = FakeImap::builder()
        .mailbox(imap.mailbox().clone())
        .user(USER, PASSWORD)
        .quirk(Quirk::NoMove)
        .fault(Fault::DropAfterCommands(5))
        .start()
        .await
        .expect("starts");
    let mut session = connect(&flaky).await;
    let cut = replay(&s.store, &mut session, &events, s.account, NOW + 60)
        .await
        .expect("replay");
    assert_eq!(cut.remaining, 1);
    assert_eq!(s.store.count_pending_ops(s.account).expect("count"), 1);
    let inbox = s.store.get_folder(s.inbox).expect("get").expect("inbox");
    assert_eq!(inbox.details.uidvalidity, Some(1), "not reset yet");
    assert!(folder_reset_reasons(&events).is_empty());

    let report = replay_now(&imap, &s, &events, NOW + 600).await;
    assert_eq!((report.done, report.failed), (1, 0));
    assert_eq!(server_uids(&imap, "INBOX").await, [2, 3]);
    assert_eq!(server_uids(&imap, "Archive").await.len(), 1, "one copy");
}

/// The server renumbers INBOX (#2204): a new UIDVALIDITY, its messages
/// `order` numbered from 1 again. The fake's UIDVALIDITY is one for every
/// folder, so the only op's Archive floor is recorded again under the new
/// value with its UIDNEXT kept: Archive reads as not renumbered, its UIDs
/// unchanged, as on a server that renumbers one folder only. The ops are
/// the moves that recorded their floor; there is at least one.
async fn renumber_inbox_keeping_archive(imap: &FakeImap, s: &Setup, order: &[usize]) {
    let new = imap.mailbox().uidvalidity().wrapping_add(1);
    imap.mailbox().set_uidvalidity(new);
    imap.mailbox()
        .replace_folder("INBOX", order.iter().map(|n| with_id(*n)).collect())
        .await;
    let ops = s.store.pending_ops(s.account).expect("ops");
    let mut moves = 0;
    for op in &ops {
        let Some(target) = op.target else { continue };
        moves += 1;
        s.store
            .set_op_target(
                op.id,
                mailcrane_store::OpTarget {
                    uidvalidity: new,
                    uidnext: target.uidnext,
                },
            )
            .expect("recorded");
    }
    assert!(moves > 0, "a move recorded its floor");
}

/// [`record_archive_floor`] on every queued op.
async fn record_archive_floor_on_all(imap: &FakeImap, s: &Setup) {
    let floor = mailcrane_store::OpTarget {
        uidvalidity: imap.mailbox().uidvalidity(),
        uidnext: imap.mailbox().uidnext("Archive").await,
    };
    for op in s.store.pending_ops(s.account).expect("ops") {
        s.store.set_op_target(op.id, floor).expect("recorded");
    }
}

/// Whether some message in `folder` with message `n`'s Message-ID is
/// flagged `\Deleted`.
async fn flagged_deleted(imap: &FakeImap, folder: &str, n: usize) -> bool {
    let id = format!("Message-ID: <m{n}@example.org>");
    imap.mailbox()
        .messages(folder)
        .await
        .iter()
        .any(|m| String::from_utf8_lossy(&m.raw).contains(&id) && deleted(&m.flags))
}

/// #2204: the COPY of a move without MOVE ran but its OK was lost, so the
/// op stayed at step 0; then the server renumbered the inbox. The copy in
/// Archive is found by Message-ID above the recorded floor and the
/// original deleted, so one copy remains. Before the fix the op was
/// dropped with the reset, leaving the message in both folders.
#[tokio::test]
async fn a_lost_copy_reply_then_a_renumbered_source_leaves_one_copy() {
    let (imap, s, events) = archive_with_lost_copy_reply().await;
    renumber_inbox_keeping_archive(&imap, &s, &[3, 1, 2]).await;

    let report = replay_now(&imap, &s, &events, NOW + 60).await;
    assert_eq!((report.done, report.failed), (1, 0));
    assert_eq!(copies_of(&imap, "Archive", 1).await, 1, "one copy");
    assert_eq!(copies_of(&imap, "INBOX", 1).await, 0, "the original went");
    assert_eq!(server_uids(&imap, "INBOX").await, [1, 3]);
    assert_eq!(s.store.count_pending_ops(s.account).expect("count"), 0);
    assert!(
        folder_reset_reasons(&events).is_empty(),
        "nothing to report"
    );
    sync_one(&imap, &s, &events, s.inbox).await;
    assert_eq!(s.visible_uids(s.inbox), [1, 3]);
}

/// #2204: the floor was recorded but the connection dropped before the
/// COPY ran. Nothing is in Archive, so after the renumber the op is
/// dropped and reported as before, and the original stays.
#[tokio::test]
async fn a_renumber_after_a_move_that_never_copied_drops_it_as_before() {
    let imap = fake_with_ids(&[Quirk::NoMove], &[]).await;
    let s = setup(&imap, Store::open_in_memory().expect("store")).await;
    let events = Events::default();
    act(&s, 1, Action::Archive, &events);
    // Login (three commands), SELECT, the SELECT of Archive and of INBOX
    // again that record Archive's UIDNEXT answered, then a drop at the
    // UID COPY.
    let flaky = FakeImap::builder()
        .mailbox(imap.mailbox().clone())
        .user(USER, PASSWORD)
        .quirk(Quirk::NoMove)
        .fault(Fault::DropAfterCommands(6))
        .start()
        .await
        .expect("starts");
    let mut session = connect(&flaky).await;
    let first = replay(&s.store, &mut session, &events, s.account, NOW)
        .await
        .expect("replay");
    assert_eq!(first.remaining, 1);
    assert!(server_uids(&imap, "Archive").await.is_empty(), "no COPY");
    renumber_inbox_keeping_archive(&imap, &s, &[3, 1, 2]).await;

    let report = replay_now(&imap, &s, &events, NOW + 60).await;
    assert_eq!((report.done, report.failed), (0, 1));
    assert!(server_uids(&imap, "Archive").await.is_empty());
    assert_eq!(server_uids(&imap, "INBOX").await, [1, 2, 3], "untouched");
    assert_eq!(folder_reset_reasons(&events), [SyncErrorKind::FolderReset]);
    assert_eq!(s.store.count_pending_ops(s.account).expect("count"), 0);
}

/// #2204: Archive holds the message's Message-ID twice, but neither is this
/// move's copy: one was there before the move began (below the floor), the
/// other arrived since with another size. The original is kept.
#[tokio::test]
async fn an_older_copy_or_one_of_another_size_is_not_taken_after_a_renumber() {
    let imap = fake_with_ids(&[Quirk::NoMove], &[]).await;
    imap.mailbox()
        .replace_folder("Archive", vec![with_id(1)])
        .await;
    let s = setup(&imap, Store::open_in_memory().expect("store")).await;
    let events = Events::default();
    act(&s, 1, Action::Archive, &events);
    let flaky = FakeImap::builder()
        .mailbox(imap.mailbox().clone())
        .user(USER, PASSWORD)
        .quirk(Quirk::NoMove)
        .fault(Fault::DropAfterCommands(6))
        .start()
        .await
        .expect("starts");
    let mut session = connect(&flaky).await;
    replay(&s.store, &mut session, &events, s.account, NOW)
        .await
        .expect("replay");
    imap.mailbox()
        .deliver("Archive", with_id_other_body(1))
        .await;
    renumber_inbox_keeping_archive(&imap, &s, &[3, 1, 2]).await;

    let report = replay_now(&imap, &s, &events, NOW + 60).await;
    assert_eq!((report.done, report.failed), (0, 1));
    assert_eq!(copies_of(&imap, "INBOX", 1).await, 1, "the original kept");
    assert!(!flagged_deleted(&imap, "INBOX", 1).await);
    assert_eq!(server_uids(&imap, "Archive").await, [1, 2]);
    assert_eq!(folder_reset_reasons(&events), [SyncErrorKind::FolderReset]);
}

/// #2204: Archive was renumbered too, so the recorded floor names nothing
/// there: the copy can't be told from an older message, and nothing is
/// deleted from the source (a possible duplicate beats a lost message).
#[tokio::test]
async fn a_renumbered_destination_keeps_the_source_after_a_renumber() {
    let (imap, s, events) = archive_with_lost_copy_reply().await;
    // Every folder of the fake gets the new UIDVALIDITY, Archive included.
    imap.mailbox().set_uidvalidity(2);
    imap.mailbox()
        .replace_folder("INBOX", [3, 1, 2].into_iter().map(with_id).collect())
        .await;

    let report = replay_now(&imap, &s, &events, NOW + 60).await;
    assert_eq!((report.done, report.failed), (0, 1));
    assert_eq!(copies_of(&imap, "INBOX", 1).await, 1, "the original kept");
    assert!(!flagged_deleted(&imap, "INBOX", 1).await);
    assert_eq!(copies_of(&imap, "Archive", 1).await, 1);
    assert_eq!(folder_reset_reasons(&events), [SyncErrorKind::FolderReset]);
    assert_eq!(s.store.count_pending_ops(s.account).expect("count"), 0);
}

/// #2204 (#2197): the search of Archive gets an answer that can't be read.
/// Whether the COPY ran is unknown, so the op is kept and the folder not
/// reset; the next replay finds the copy.
#[tokio::test]
async fn a_renumber_with_an_unreadable_destination_search_keeps_the_move() {
    let (imap, s, events) = archive_with_lost_copy_reply().await;
    renumber_inbox_keeping_archive(&imap, &s, &[3, 1, 2]).await;

    let second = replay_again_with(
        &imap,
        &s,
        &events,
        Fault::EsearchUnreadableOnce("HEADER MESSAGE-ID".into()),
    )
    .await;
    assert_eq!((second.remaining, second.failed), (1, 0));
    assert_eq!(copies_of(&imap, "INBOX", 1).await, 1, "untouched");
    assert_eq!(s.store.count_pending_ops(s.account).expect("count"), 1);
    assert!(folder_reset_reasons(&events).is_empty());

    let third = replay_now(&imap, &s, &events, NOW + 600).await;
    assert_eq!((third.done, third.failed), (1, 0));
    assert_eq!(copies_of(&imap, "Archive", 1).await, 1);
    assert_eq!(server_uids(&imap, "INBOX").await, [1, 3]);
}

/// #2204 (#1436): the copy is found, but two messages in the renumbered
/// inbox share the original's Message-ID and size. Neither is deleted; the
/// move is reported unfinished.
#[tokio::test]
async fn a_renumber_with_two_source_matches_deletes_nothing() {
    let (imap, s, events) = archive_with_lost_copy_reply().await;
    renumber_inbox_keeping_archive(&imap, &s, &[1, 1, 2]).await;

    let report = replay_now(&imap, &s, &events, NOW + 60).await;
    assert_eq!((report.done, report.failed), (0, 1));
    assert_eq!(server_uids(&imap, "INBOX").await, [1, 2, 3], "untouched");
    assert!(!flagged_deleted(&imap, "INBOX", 1).await);
    assert_eq!(copies_of(&imap, "Archive", 1).await, 1);
    assert_eq!(
        folder_reset_reasons(&events),
        [SyncErrorKind::FolderResetUnfinished]
    );
}

/// #2204: a batch of two whose COPY reached Archive for the first only.
/// Only that one's original is deleted; the other was never copied and
/// stays, unflagged, in the inbox.
#[tokio::test]
async fn a_renumber_finishes_only_the_messages_whose_copy_landed() {
    let imap = fake_with_ids(
        &[Quirk::NoMove],
        &[Fault::DropAfterCommandOnce("UID COPY".into())],
    )
    .await;
    let s = setup(&imap, Store::open_in_memory().expect("store")).await;
    let events = Events::default();
    act_on(&s, &[1, 2], Action::Archive, &events);
    let first = replay_now(&imap, &s, &events, NOW).await;
    assert_eq!(first.remaining, 1);
    // As if the server had copied the first message only.
    imap.mailbox()
        .replace_folder("Archive", vec![with_id(1)])
        .await;
    renumber_inbox_keeping_archive(&imap, &s, &[3, 1, 2]).await;

    let report = replay_now(&imap, &s, &events, NOW + 60).await;
    assert_eq!(report.failed, 1, "the second wasn't moved");
    assert_eq!(copies_of(&imap, "INBOX", 1).await, 0);
    assert_eq!(copies_of(&imap, "INBOX", 2).await, 1, "never copied, kept");
    assert!(!flagged_deleted(&imap, "INBOX", 2).await);
    assert_eq!(copies_of(&imap, "Archive", 1).await, 1);
    assert_eq!(copies_of(&imap, "Archive", 2).await, 0);
    assert_eq!(folder_reset_reasons(&events), [SyncErrorKind::FolderReset]);
    assert_eq!(s.store.count_pending_ops(s.account).expect("count"), 0);
}

/// #2204: the first finishing pass is cut off after the original was
/// flagged (the STORE's OK lost). The second pass finishes it without
/// deleting anything twice.
#[tokio::test]
async fn a_renumber_finish_cut_off_is_finished_by_the_next_replay() {
    let (imap, s, events) = archive_with_lost_copy_reply().await;
    renumber_inbox_keeping_archive(&imap, &s, &[3, 1, 2]).await;

    let second = replay_again_with(
        &imap,
        &s,
        &events,
        Fault::DropAfterCommandOnce("UID STORE".into()),
    )
    .await;
    assert_eq!((second.remaining, second.failed), (1, 0));
    assert_eq!(op_step(&s), 1, "the copy found was saved");

    let third = replay_now(&imap, &s, &events, NOW + 600).await;
    assert_eq!((third.done, third.failed), (1, 0));
    assert_eq!(copies_of(&imap, "Archive", 1).await, 1);
    assert_eq!(server_uids(&imap, "INBOX").await, [1, 3]);
    assert!(folder_reset_reasons(&events).is_empty());
}

/// #2204: the user moved the copy back from Archive in another client
/// before the renumber, so Archive holds nothing above the floor. Nothing
/// is deleted: both messages stay in the inbox.
#[tokio::test]
async fn a_copy_moved_back_before_the_renumber_deletes_nothing() {
    let (imap, s, events) = archive_with_lost_copy_reply().await;
    imap.mailbox().replace_folder("Archive", Vec::new()).await;
    renumber_inbox_keeping_archive(&imap, &s, &[1, 1, 2, 3]).await;

    let report = replay_now(&imap, &s, &events, NOW + 60).await;
    assert_eq!((report.done, report.failed), (0, 1));
    assert_eq!(copies_of(&imap, "INBOX", 1).await, 2);
    assert!(!flagged_deleted(&imap, "INBOX", 1).await);
    assert_eq!(folder_reset_reasons(&events), [SyncErrorKind::FolderReset]);
}

/// #2204, same root cause: a MOVE is atomic, so one whose OK was lost before
/// a renumber moved the message already; the op is dropped with the reset
/// and no duplicate appears.
#[tokio::test]
async fn a_lost_move_reply_then_a_renumber_leaves_one_copy() {
    let imap = fake_with_ids(&[], &[Fault::DropAfterCommandOnce("UID MOVE".into())]).await;
    let s = setup(&imap, Store::open_in_memory().expect("store")).await;
    let events = Events::default();
    act(&s, 1, Action::Archive, &events);
    let first = replay_now(&imap, &s, &events, NOW).await;
    assert_eq!(first.remaining, 1);
    imap.mailbox().set_uidvalidity(2);

    replay_now(&imap, &s, &events, NOW + 60).await;
    assert_eq!(copies_of(&imap, "Archive", 1).await, 1);
    assert_eq!(copies_of(&imap, "INBOX", 1).await, 0);
    assert_eq!(s.store.count_pending_ops(s.account).expect("count"), 0);
}

/// #2204 review: a batch of two whose COPY reached Archive for the first
/// only, and the finishing pass cut off at the `UID EXPUNGE`. No step was
/// saved for the op, so the next pass doesn't take the second message for
/// copied: it stays in the inbox, unflagged, and is reported as dropped.
#[tokio::test]
async fn a_partly_copied_move_cut_off_keeps_the_uncopied_message() {
    let imap = fake_with_ids(
        &[Quirk::NoMove],
        &[Fault::DropAfterCommandOnce("UID COPY".into())],
    )
    .await;
    let s = setup(&imap, Store::open_in_memory().expect("store")).await;
    let events = Events::default();
    act_on(&s, &[1, 2], Action::Archive, &events);
    replay_now(&imap, &s, &events, NOW).await;
    imap.mailbox()
        .replace_folder("Archive", vec![with_id(1)])
        .await;
    renumber_inbox_keeping_archive(&imap, &s, &[3, 1, 2]).await;

    let second = replay_again_with(
        &imap,
        &s,
        &events,
        Fault::DropAfterCommandOnce("UID EXPUNGE".into()),
    )
    .await;
    assert_eq!(second.remaining, 1);
    assert_eq!(op_step(&s), 0, "no step for a partly copied op");

    let third = replay_now(&imap, &s, &events, NOW + 600).await;
    assert_eq!((third.done, third.failed), (0, 1));
    assert_eq!(copies_of(&imap, "INBOX", 1).await, 0);
    assert_eq!(copies_of(&imap, "INBOX", 2).await, 1, "never copied, kept");
    assert!(!flagged_deleted(&imap, "INBOX", 2).await);
    assert_eq!(copies_of(&imap, "Archive", 1).await, 1);
    // The second's move never reached the server, so it is dropped as an
    // action not yet started, not as a half-done one.
    assert_eq!(folder_reset_reasons(&events), [SyncErrorKind::FolderReset]);
    assert_eq!(s.store.count_pending_ops(s.account).expect("count"), 0);
}

/// #2238: a batch of two whose COPY reached Archive for the first only, and
/// the renumbered inbox holds the first twice, so it can't be told apart
/// and stays. The first is in both folders, so it is reported as unfinished
/// (half-done); the second never reached the server and is reported as an
/// action that never started, each with its own message.
#[tokio::test]
async fn a_copied_message_that_cant_be_finished_is_reported_unfinished_beside_one_never_copied() {
    let imap = fake_with_ids(
        &[Quirk::NoMove],
        &[Fault::DropAfterCommandOnce("UID COPY".into())],
    )
    .await;
    let s = setup(&imap, Store::open_in_memory().expect("store")).await;
    let events = Events::default();
    let (first_id, second_id) = (s.message(1), s.message(2));
    act_on(&s, &[1, 2], Action::Archive, &events);
    let first = replay_now(&imap, &s, &events, NOW).await;
    assert_eq!(first.remaining, 1);
    // As if the server had copied the first message only.
    imap.mailbox()
        .replace_folder("Archive", vec![with_id(1)])
        .await;
    renumber_inbox_keeping_archive(&imap, &s, &[1, 1, 2]).await;

    let report = replay_now(&imap, &s, &events, NOW + 60).await;
    assert_eq!(report.failed, 2, "both reported");
    assert_eq!(copies_of(&imap, "INBOX", 1).await, 2, "nothing deleted");
    assert_eq!(copies_of(&imap, "INBOX", 2).await, 1);
    assert!(!flagged_deleted(&imap, "INBOX", 1).await);
    assert_eq!(copies_of(&imap, "Archive", 1).await, 1);
    let reported: Vec<(SyncErrorKind, Vec<MessageId>)> = events
        .all()
        .iter()
        .filter_map(|e| match e {
            CoreEvent::ActionFailed {
                reason,
                message_ids,
                ..
            } => Some((*reason, message_ids.clone())),
            _ => None,
        })
        .collect();
    assert_eq!(reported.len(), 2, "one report each: {reported:?}");
    assert!(reported.contains(&(SyncErrorKind::FolderResetUnfinished, vec![first_id])));
    assert!(reported.contains(&(SyncErrorKind::FolderReset, vec![second_id])));
    assert_eq!(s.store.count_pending_ops(s.account).expect("count"), 0);
}

/// The `ActionFailed` reports so far: reason and messages.
fn reported(events: &Events) -> Vec<(SyncErrorKind, Vec<MessageId>)> {
    events
        .all()
        .iter()
        .filter_map(|e| match e {
            CoreEvent::ActionFailed {
                reason,
                message_ids,
                ..
            } => Some((*reason, message_ids.clone())),
            _ => None,
        })
        .collect()
}

/// An inbox of two messages with one Message-ID and size (UIDs 1 and 2)
/// and a third, synced (#2995).
async fn twins_in_inbox(faults: &[Fault]) -> (FakeImap, Setup, Events) {
    let imap = fake_with_ids(&[Quirk::NoMove], faults).await;
    imap.mailbox()
        .replace_folder("INBOX", vec![with_id(1), with_id(1), with_id(3)])
        .await;
    let s = setup(&imap, Store::open_in_memory().expect("store")).await;
    (imap, s, Events::default())
}

/// #2995: a batch of two messages with one Message-ID and size whose COPY
/// reached Archive for one only. The pass that finds that copy splits the
/// copied one off, then stops at a later move whose destination is refused
/// for now. The next pass doesn't count the same copy again for the other:
/// one is reported half-done and the other as never sent. Before the fix
/// both were reported half-done.
#[tokio::test]
async fn a_copy_found_for_one_twin_is_not_counted_for_the_other_on_the_next_pass() {
    let (imap, s, events) = twins_in_inbox(&[Fault::DropAfterCommandOnce("UID COPY".into())]).await;
    let (first_id, second_id, third_id) = (s.message(1), s.message(2), s.message(3));
    act_on(&s, &[1, 2], Action::Archive, &events);
    act(&s, 3, Action::Archive, &events);
    let first = replay_now(&imap, &s, &events, NOW).await;
    assert_eq!(first.remaining, 2);
    // As if the server had copied one of the two only.
    imap.mailbox()
        .replace_folder("Archive", vec![with_id(1)])
        .await;
    record_archive_floor_on_all(&imap, &s).await;
    renumber_inbox_keeping_archive(&imap, &s, &[1, 1, 3]).await;

    let second = replay_again_with(
        &imap,
        &s,
        &events,
        Fault::RefuseCommandWithCode {
            text: "m3@example.org".into(),
            code: "INUSE".into(),
        },
    )
    .await;
    assert_eq!(second.failed, 0);
    assert!(reported(&events).is_empty(), "kept for the next pass");
    assert_eq!(
        s.store.count_pending_ops(s.account).expect("count"),
        3,
        "the copied twin split off"
    );

    replay_now(&imap, &s, &events, NOW + 10_000).await;
    let reported = reported(&events);
    let unfinished: Vec<&Vec<MessageId>> = reported
        .iter()
        .filter(|(reason, _)| *reason == SyncErrorKind::FolderResetUnfinished)
        .map(|(_, ids)| ids)
        .collect();
    assert_eq!(unfinished.len(), 1, "one copy, one half-done: {reported:?}");
    let copied = *unfinished
        .first()
        .and_then(|ids| ids.first())
        .expect("a message");
    let other = if copied == first_id {
        second_id
    } else {
        first_id
    };
    assert!(copied == first_id || copied == second_id);
    assert!(reported.contains(&(SyncErrorKind::FolderReset, vec![other])));
    assert!(reported.contains(&(SyncErrorKind::FolderReset, vec![third_id])));
    assert_eq!(copies_of(&imap, "INBOX", 1).await, 2, "nothing deleted");
    assert_eq!(copies_of(&imap, "Archive", 1).await, 1);
    assert_eq!(s.store.count_pending_ops(s.account).expect("count"), 0);
}

/// #2995: two moves of messages with one Message-ID and size. The first
/// copied and flagged its original; the second never copied. After a
/// renumber the first is finished first in the pass and dropped; its copy
/// is still not the second's, so the second's original is kept (and
/// reported as never sent) rather than deleted with only one copy left for
/// the two. Before the fix it was deleted.
#[tokio::test]
async fn a_twin_finished_first_in_the_pass_keeps_its_copy_from_the_other() {
    let (imap, s, events) =
        twins_in_inbox(&[Fault::DropAfterCommandOnce("UID EXPUNGE".into())]).await;
    let second_id = s.message(2);
    act(&s, 1, Action::Archive, &events);
    act(&s, 2, Action::Archive, &events);
    // Both floors below the first's copy.
    record_archive_floor_on_all(&imap, &s).await;
    let first = replay_now(&imap, &s, &events, NOW).await;
    assert_eq!(first.remaining, 2);
    let steps: Vec<u8> = s
        .store
        .pending_ops(s.account)
        .expect("ops")
        .iter()
        .map(|op| op.step)
        .collect();
    assert_eq!(steps, [2, 0], "the first flagged, the second untouched");
    assert_eq!(copies_of(&imap, "Archive", 1).await, 1);
    renumber_inbox_keeping_archive(&imap, &s, &[1, 1, 3]).await;
    // The first's original, flagged before the renumber.
    imap.mailbox().add_flag("INBOX", 1, "\\Deleted").await;

    replay_now(&imap, &s, &events, NOW + 10_000).await;
    assert_eq!(copies_of(&imap, "Archive", 1).await, 1);
    assert_eq!(
        copies_of(&imap, "INBOX", 1).await,
        1,
        "the second's original kept"
    );
    assert!(!flagged_deleted(&imap, "INBOX", 1).await);
    assert_eq!(
        reported(&events),
        [(SyncErrorKind::FolderReset, vec![second_id])]
    );
    assert_eq!(s.store.count_pending_ops(s.account).expect("count"), 0);
}

/// The server renumbers INBOX alone (#3167): its own new UIDVALIDITY, its
/// messages `order` numbered from 1 again. Archive keeps its UIDVALIDITY
/// and UIDs, and the ops their floors there.
async fn renumber_inbox_only(imap: &FakeImap, order: &[usize]) {
    let new = imap
        .mailbox()
        .folder_uidvalidity("INBOX")
        .await
        .wrapping_add(1);
    imap.mailbox().set_folder_uidvalidity("INBOX", new).await;
    imap.mailbox()
        .replace_folder("INBOX", order.iter().map(|n| with_id(*n)).collect())
        .await;
}

/// The steps of the queued ops, oldest first.
fn steps(s: &Setup) -> Vec<u8> {
    s.store
        .pending_ops(s.account)
        .expect("ops")
        .iter()
        .map(|op| op.step)
        .collect()
}

/// #3167 (gap 1): as in
/// [`a_twin_finished_first_in_the_pass_keeps_its_copy_from_the_other`], but
/// the second twin's search of Archive is dropped in the pass that finishes
/// the first, so the second looks again in a later pass, once the first and
/// its rows are gone. The first's copy, made with a `COPYUID`, is still not
/// the second's: the second's original stays, never flagged, and is
/// reported. Before the fix it was flagged and expunged, one copy left for
/// the two.
#[tokio::test]
async fn a_twin_finished_in_an_earlier_pass_keeps_its_copy_from_the_other() {
    let (imap, s, events) =
        twins_in_inbox(&[Fault::DropAfterCommandOnce("UID EXPUNGE".into())]).await;
    let second_id = s.message(2);
    act(&s, 1, Action::Archive, &events);
    act(&s, 2, Action::Archive, &events);
    record_archive_floor_on_all(&imap, &s).await;
    let first = replay_now(&imap, &s, &events, NOW).await;
    assert_eq!(first.remaining, 2);
    assert_eq!(steps(&s), [2, 0], "the first flagged, the second untouched");
    assert_eq!(copies_of(&imap, "Archive", 1).await, 1);
    renumber_inbox_only(&imap, &[1, 1, 3]).await;
    imap.mailbox().add_flag("INBOX", 1, "\\Deleted").await;

    // The first finishes; the second's search of Archive is dropped.
    replay_at_with(
        &imap,
        &s,
        &events,
        Fault::DropAfterCommandOnce("UNDELETED".into()),
        NOW + 10_000,
    )
    .await;
    assert_eq!(
        s.store.count_pending_ops(s.account).expect("count"),
        1,
        "the second left for the next pass"
    );
    assert_eq!(copies_of(&imap, "INBOX", 1).await, 1);

    replay_now(&imap, &s, &events, NOW + 20_000).await;
    assert_eq!(copies_of(&imap, "Archive", 1).await, 1, "the first's copy");
    assert_eq!(
        copies_of(&imap, "INBOX", 1).await,
        1,
        "the second's original kept"
    );
    assert!(!flagged_deleted(&imap, "INBOX", 1).await);
    assert_eq!(
        reported(&events),
        [(SyncErrorKind::FolderReset, vec![second_id])]
    );
    assert_eq!(s.store.count_pending_ops(s.account).expect("count"), 0);
}

/// #3167 (gap 2b): the first of two moves of twins copies with an OK and a
/// `COPYUID`, then loses the OK of its `\Deleted` STORE. The next pass
/// finishes it, then the second, never copied, finds that copy above its
/// floor: it is the first's, so the second makes its own. Each message
/// ends with a copy in Archive. Before the fix the second took the first's
/// copy and its original was expunged with one copy left for the two.
#[tokio::test]
async fn a_copy_made_with_copyuid_in_an_earlier_pass_is_not_counted_for_a_twin() {
    let (imap, s, events) = twins_in_inbox(&[Fault::DropAfterCommandOnce("+FLAGS".into())]).await;
    act(&s, 1, Action::Archive, &events);
    act(&s, 2, Action::Archive, &events);
    record_archive_floor_on_all(&imap, &s).await;
    let first = replay_now(&imap, &s, &events, NOW).await;
    assert_eq!(first.remaining, 2);
    assert_eq!(steps(&s), [1, 0], "the first copied, the second untouched");
    assert_eq!(copies_of(&imap, "Archive", 1).await, 1);

    let second = replay_now(&imap, &s, &events, NOW + 10_000).await;
    assert_eq!((second.done, second.failed, second.remaining), (2, 0, 0));
    assert_eq!(copies_of(&imap, "Archive", 1).await, 2, "one copy each");
    assert_eq!(copies_of(&imap, "INBOX", 1).await, 0);
    assert!(reported(&events).is_empty());
}

/// #3167 (gap 2a): as above, but the twin is moved from another folder,
/// Work, into the same Archive. The copy the first move made is still not
/// the Work message's: it is copied, and both messages end in Archive.
#[tokio::test]
async fn a_copy_made_for_a_twin_from_another_folder_is_not_counted_for_it() {
    let imap = fake_with_ids(
        &[Quirk::NoMove],
        &[Fault::DropAfterCommandOnce("+FLAGS".into())],
    )
    .await;
    let s = setup(&imap, Store::open_in_memory().expect("store")).await;
    let events = Events::default();
    imap.mailbox()
        .replace_folder("Work", vec![with_id(1)])
        .await;
    let work = s.folder("Work");
    let mut session = connect(&imap).await;
    FolderSyncer::new(
        &s.store,
        &mut session,
        &events,
        s.account,
        SyncConfig::default(),
    )
    .sync_folder(work)
    .await
    .expect("sync");
    session.logout().await;
    let in_work = s
        .store
        .list_messages(work, 10, 0)
        .expect("list")
        .first()
        .map(|m| m.id)
        .expect("synced");
    act(&s, 1, Action::Archive, &events);
    apply_action(&s.store, &[in_work], Action::Archive, NOW, &events)
        .expect("applies")
        .expect("queued");
    record_archive_floor_on_all(&imap, &s).await;
    replay_now(&imap, &s, &events, NOW).await;
    assert_eq!(steps(&s), [1, 0], "the first copied, the second untouched");
    assert_eq!(copies_of(&imap, "Archive", 1).await, 1);

    let second = replay_now(&imap, &s, &events, NOW + 10_000).await;
    assert_eq!((second.done, second.failed, second.remaining), (2, 0, 0));
    assert_eq!(copies_of(&imap, "Archive", 1).await, 2, "one copy each");
    assert_eq!(copies_of(&imap, "INBOX", 1).await, 0);
    assert_eq!(copies_of(&imap, "Work", 1).await, 0);
    assert!(reported(&events).is_empty());
}

/// #3167: without UIDPLUS there is no `COPYUID`, so a copy made with an OK
/// is found again by its search in the next pass, as before: one copy in
/// Archive, the original flagged `\Deleted` (no UID EXPUNGE without
/// UIDPLUS).
#[tokio::test]
async fn a_copy_without_copyuid_is_found_again_as_before() {
    let imap = fake_with_ids(
        &[Quirk::NoMove, Quirk::NoUidplus],
        &[Fault::DropAfterCommandOnce("+FLAGS".into())],
    )
    .await;
    let s = setup(&imap, Store::open_in_memory().expect("store")).await;
    let events = Events::default();
    act(&s, 1, Action::Archive, &events);
    record_archive_floor(&imap, &s).await;
    replay_now(&imap, &s, &events, NOW).await;
    assert_eq!(op_step(&s), 1, "copied");
    assert_eq!(copies_of(&imap, "Archive", 1).await, 1);

    let second = replay_now(&imap, &s, &events, NOW + 10_000).await;
    assert_eq!((second.done, second.failed, second.remaining), (1, 0, 0));
    assert_eq!(copies_of(&imap, "Archive", 1).await, 1, "not copied again");
    assert!(flagged_deleted(&imap, "INBOX", 1).await);
    assert!(reported(&events).is_empty());
}

/// #2995 review: as above, but the first twin's copy is recorded (as a
/// retry's search records it). That twin finishes first in the pass and its
/// record goes with its row; the second, never copied, still doesn't take
/// that copy for its own, so its original is kept. Before the fix the
/// recorded twin was left out of the search and its UID out of the claims:
/// the second counted the copy and its original was deleted.
#[tokio::test]
async fn a_twin_finished_first_with_its_copy_recorded_keeps_it_from_the_other() {
    let (imap, s, events) =
        twins_in_inbox(&[Fault::DropAfterCommandOnce("UID EXPUNGE".into())]).await;
    let (first_id, second_id) = (s.message(1), s.message(2));
    act(&s, 1, Action::Archive, &events);
    act(&s, 2, Action::Archive, &events);
    record_archive_floor_on_all(&imap, &s).await;
    replay_now(&imap, &s, &events, NOW).await;
    assert_eq!(copies_of(&imap, "Archive", 1).await, 1);
    let copy = server_uids(&imap, "Archive").await;
    let [copy] = copy[..] else {
        panic!("one copy in Archive: {copy:?}");
    };
    renumber_inbox_keeping_archive(&imap, &s, &[1, 1, 3]).await;
    imap.mailbox().add_flag("INBOX", 1, "\\Deleted").await;
    let ops = s.store.pending_ops(s.account).expect("ops");
    let finished_first = ops
        .iter()
        .find(|op| op.step == 2)
        .expect("the first flagged");
    s.store
        .record_copied_uids(&[(finished_first.id, first_id, Some(copy))])
        .expect("recorded");

    replay_now(&imap, &s, &events, NOW + 10_000).await;
    assert_eq!(copies_of(&imap, "Archive", 1).await, 1);
    assert_eq!(
        copies_of(&imap, "INBOX", 1).await,
        1,
        "the second's original kept"
    );
    assert!(!flagged_deleted(&imap, "INBOX", 1).await);
    assert_eq!(
        reported(&events),
        [(SyncErrorKind::FolderReset, vec![second_id])]
    );
    assert_eq!(s.store.count_pending_ops(s.account).expect("count"), 0);
}

/// #2995: a retry records the copy it found for one of two messages with
/// one Message-ID and size, then loses its COPY's OK for the other. The
/// next retry checks the recorded copy by its UID; when another client has
/// deleted it meanwhile, that message is copied again, and each message
/// ends with one live copy.
#[tokio::test]
async fn a_recorded_copy_is_checked_by_uid_and_one_deleted_since_is_made_again() {
    let (imap, s, events) = twins_in_inbox(&[Fault::DropAfterCommandOnce("UID COPY".into())]).await;
    act_on(&s, &[1, 2], Action::Archive, &events);
    replay_now(&imap, &s, &events, NOW).await;
    imap.mailbox()
        .replace_folder("Archive", vec![with_id(1)])
        .await;

    let second = replay_again_with(
        &imap,
        &s,
        &events,
        Fault::DropAfterCommandOnce("UID COPY".into()),
    )
    .await;
    assert_eq!(second.remaining, 1);
    assert_eq!(op_step(&s), 0, "the second COPY's OK lost too");
    assert_eq!(server_uids(&imap, "Archive").await, [1, 2]);
    imap.mailbox().add_flag("Archive", 1, "\\Deleted").await;
    let fetched_before = imap.received_uid_fetch_sets().await.len();

    let third = replay_now(&imap, &s, &events, NOW + 10_000).await;
    assert_eq!((third.done, third.failed), (1, 0));
    let fetched = imap.received_uid_fetch_sets().await;
    assert!(
        fetched.iter().skip(fetched_before).any(|set| set == "1"),
        "the recorded copy checked by its UID: {fetched:?}"
    );
    let live = imap
        .mailbox()
        .messages("Archive")
        .await
        .iter()
        .filter(|m| m.raw == with_id(1) && !deleted(&m.flags))
        .count();
    assert_eq!(live, 2, "one live copy each");
    assert_eq!(copies_of(&imap, "INBOX", 1).await, 0);
}

/// #2995 self-review: as above, but the check of the recorded copy by UID
/// gets an answer that can't be read. That is no answer, not "no copy": the
/// message is searched for and keeps its recorded copy, and no third copy
/// is made.
#[tokio::test]
async fn a_recorded_copy_the_server_gives_no_answer_for_is_searched_not_copied_again() {
    let (imap, s, events) = twins_in_inbox(&[Fault::DropAfterCommandOnce("UID COPY".into())]).await;
    act_on(&s, &[1, 2], Action::Archive, &events);
    replay_now(&imap, &s, &events, NOW).await;
    imap.mailbox()
        .replace_folder("Archive", vec![with_id(1)])
        .await;
    let second = replay_again_with(
        &imap,
        &s,
        &events,
        Fault::DropAfterCommandOnce("UID COPY".into()),
    )
    .await;
    assert_eq!(second.remaining, 1);
    assert_eq!(server_uids(&imap, "Archive").await, [1, 2]);

    let third = replay_at_with(
        &imap,
        &s,
        &events,
        Fault::MalformedReplyOnce("UID FETCH 1 ".into()),
        NOW + 10_000,
    )
    .await;
    if third.done == 0 {
        // The unreadable answer ended the session: the next pass goes on.
        replay_now(&imap, &s, &events, NOW + 20_000).await;
    }
    assert_eq!(s.store.count_pending_ops(s.account).expect("count"), 0);
    assert_eq!(server_uids(&imap, "Archive").await, [1, 2], "no third copy");
    assert_eq!(copies_of(&imap, "INBOX", 1).await, 0);
}

/// #2204 review: another op of the folder hits the renumber and the
/// destination refuses the step-0 move's search for now every time. The
/// tries are counted on the move, so after COPY_SEARCH_TRIES the folder is
/// reset and nothing deleted, rather than hold up the queue for good.
#[tokio::test]
async fn a_destination_refusing_every_search_lets_the_folder_reset() {
    let imap = fake_with_ids(
        &[Quirk::NoMove],
        &[Fault::RefuseCommandWithCode {
            text: "HEADER MESSAGE-ID".into(),
            code: "INUSE".into(),
        }],
    )
    .await;
    let s = setup(&imap, Store::open_in_memory().expect("store")).await;
    let events = Events::default();
    act(&s, 2, Action::MarkRead, &events);
    act(&s, 1, Action::Archive, &events);
    // The move's floor recorded and its COPY run, its OK lost.
    let ops = s.store.pending_ops(s.account).expect("ops");
    let mv = ops.get(1).expect("the move");
    s.store
        .set_op_target(
            mv.id,
            mailcrane_store::OpTarget {
                uidvalidity: imap.mailbox().uidvalidity(),
                uidnext: imap.mailbox().uidnext("Archive").await,
            },
        )
        .expect("recorded");
    imap.mailbox().deliver("Archive", with_id(1)).await;
    renumber_inbox_keeping_archive(&imap, &s, &[3, 1, 2]).await;

    let mut runs = 0;
    while s.store.count_pending_ops(s.account).expect("count") > 0 && runs < 8 {
        runs += 1;
        replay_now(&imap, &s, &events, NOW + 10_000 * runs).await;
    }
    assert_eq!(s.store.count_pending_ops(s.account).expect("count"), 0);
    assert!(runs <= 6, "reset after the tries, not {runs} runs");
    assert_eq!(copies_of(&imap, "INBOX", 1).await, 1, "nothing deleted");
    assert!(!flagged_deleted(&imap, "INBOX", 1).await);
}

/// #2204 review: a sync finds the source renumbered while the destination
/// refuses the step-0 move's search for now. The sync counts the try on the
/// move, as the replay would, but leaves its backoff as it is.
#[tokio::test]
async fn a_sync_refused_the_destination_search_counts_a_try_only() {
    let imap = fake_with_ids(
        &[Quirk::NoMove],
        &[Fault::RefuseCommandWithCode {
            text: "HEADER MESSAGE-ID".into(),
            code: "INUSE".into(),
        }],
    )
    .await;
    let s = setup(&imap, Store::open_in_memory().expect("store")).await;
    let events = Events::default();
    act(&s, 1, Action::Archive, &events);
    let ops = s.store.pending_ops(s.account).expect("ops");
    let mv = ops.first().expect("the move");
    s.store
        .set_op_target(
            mv.id,
            mailcrane_store::OpTarget {
                uidvalidity: imap.mailbox().uidvalidity(),
                uidnext: imap.mailbox().uidnext("Archive").await,
            },
        )
        .expect("recorded");
    s.store
        .defer_op(mv.id, 1, NOW + 300, "network")
        .expect("deferred");
    imap.mailbox().deliver("Archive", with_id(1)).await;
    renumber_inbox_keeping_archive(&imap, &s, &[3, 1, 2]).await;

    let mut session = connect(&imap).await;
    let synced = FolderSyncer::new(
        &s.store,
        &mut session,
        &events,
        s.account,
        SyncConfig::default(),
    )
    .sync_folder(s.inbox)
    .await;
    session.logout().await;

    assert!(synced.is_err(), "not reset while the search is refused");
    let ops = s.store.pending_ops(s.account).expect("ops");
    let after = ops.first().expect("the move kept");
    assert_eq!(
        (after.attempts, after.next_attempt_at),
        (2, NOW + 300),
        "one try counted, the backoff kept"
    );
    assert_eq!(copies_of(&imap, "INBOX", 1).await, 1, "nothing deleted");
}

/// #2204 review: the destination fails `fault` on every pass. Each failure
/// counts a try on the move, so after COPY_SEARCH_TRIES the folder is reset
/// and nothing deleted, rather than the account's queue waiting for good.
async fn a_destination_failing_every_pass_lets_the_folder_reset(fault: fn() -> Fault) {
    let (imap, s, events) = archive_with_lost_copy_reply().await;
    renumber_inbox_keeping_archive(&imap, &s, &[3, 1, 2]).await;

    let mut runs = 0;
    while s.store.count_pending_ops(s.account).expect("count") > 0 && runs < 8 {
        runs += 1;
        replay_at_with(&imap, &s, &events, fault(), NOW + 10_000 * runs).await;
    }
    assert_eq!(s.store.count_pending_ops(s.account).expect("count"), 0);
    assert!(runs <= 5, "reset after the tries, not {runs} runs");
    assert_eq!(copies_of(&imap, "INBOX", 1).await, 1, "nothing deleted");
    assert!(!flagged_deleted(&imap, "INBOX", 1).await);
    assert_eq!(copies_of(&imap, "Archive", 1).await, 1);
    assert_eq!(folder_reset_reasons(&events), [SyncErrorKind::FolderReset]);
}

/// #2204 review: the destination's Message-ID search times out every time
/// (a slow header search over a large Archive).
#[tokio::test]
async fn a_destination_search_timing_out_every_pass_lets_the_folder_reset() {
    a_destination_failing_every_pass_lets_the_folder_reset(|| Fault::HoldOnce {
        text: "HEADER MESSAGE-ID".into(),
        hold: mailcrane_testkit::Hold::new(),
    })
    .await;
}

/// #2204 review: the connection drops at the destination's Message-ID
/// search every time.
#[tokio::test]
async fn a_destination_search_dropping_every_pass_lets_the_folder_reset() {
    a_destination_failing_every_pass_lets_the_folder_reset(|| {
        Fault::DropAfterCommandOnce("HEADER MESSAGE-ID".into())
    })
    .await;
}

/// #2204 self-review: a step-0 move whose destination step loses the
/// connection on every pass, then a later move already copied (step 1).
/// The copied one needs only INBOX, so it is finished first, and the
/// folder is reset once the step-0 move has had its tries; it is never
/// held up by a search on a connection already lost.
#[tokio::test]
async fn a_copied_move_is_not_held_up_by_a_lost_destination_step() {
    let (imap, s, events) = archive_with_lost_copy_reply().await;
    act(&s, 2, Action::Archive, &events);
    let copied = s.store.pending_ops(s.account).expect("ops")[1].id;
    s.store.set_op_step(copied, 1).expect("step");
    imap.mailbox().deliver("Archive", with_id(2)).await;
    renumber_inbox_keeping_archive(&imap, &s, &[3, 1, 2]).await;

    let mut runs = 0;
    while s.store.count_pending_ops(s.account).expect("count") > 0 && runs < 8 {
        runs += 1;
        replay_at_with(
            &imap,
            &s,
            &events,
            Fault::DropAfterCommandOnce("SELECT Archive".into()),
            NOW + 10_000 * runs,
        )
        .await;
    }
    assert_eq!(s.store.count_pending_ops(s.account).expect("count"), 0);
    assert!(runs <= 5, "reset after the tries, not {runs} runs");
    assert_eq!(
        copies_of(&imap, "INBOX", 2).await,
        0,
        "the copied move finished"
    );
    assert_eq!(copies_of(&imap, "Archive", 2).await, 1);
    assert_eq!(copies_of(&imap, "INBOX", 1).await, 1, "nothing deleted");
    assert_eq!(copies_of(&imap, "Archive", 1).await, 1);
}

/// #2204 self-review: past its tries, the destination search finds the
/// copy but INBOX can't be selected again after it. The copy is never
/// taken for none, which would drop the move and leave a duplicate: a
/// later pass that can select INBOX finishes it.
#[tokio::test]
async fn a_copy_found_before_the_source_reselect_fails_is_kept() {
    let (imap, s, events) = archive_with_lost_copy_reply().await;
    renumber_inbox_keeping_archive(&imap, &s, &[3, 1, 2]).await;

    for run in 1..=6 {
        replay_at_with(
            &imap,
            &s,
            &events,
            Fault::RefuseCommand {
                folder: Some("Archive".into()),
                text: "SELECT INBOX".into(),
            },
            NOW + 10_000 * run,
        )
        .await;
        assert_eq!(s.store.count_pending_ops(s.account).expect("count"), 1);
    }
    replay_now(&imap, &s, &events, NOW + 100_000).await;
    assert_eq!(s.store.count_pending_ops(s.account).expect("count"), 0);
    assert_eq!(copies_of(&imap, "INBOX", 1).await, 0, "no duplicate");
    assert_eq!(copies_of(&imap, "Archive", 1).await, 1);
}

/// #2204 review: three step-0 moves to a destination that refuses every
/// search for now. Each failing pass counts a try on all three, not on the
/// first only, so the folder is reset after about COPY_SEARCH_TRIES passes,
/// not three times as many.
#[tokio::test]
async fn several_moves_to_a_refusing_destination_count_their_tries_together() {
    let imap = fake_with_ids(
        &[Quirk::NoMove],
        &[Fault::RefuseCommandWithCode {
            text: "HEADER MESSAGE-ID".into(),
            code: "INUSE".into(),
        }],
    )
    .await;
    let s = setup(&imap, Store::open_in_memory().expect("store")).await;
    let events = Events::default();
    for uid in 1..=3 {
        act(&s, uid, Action::Archive, &events);
    }
    record_archive_floor_on_all(&imap, &s).await;
    for n in 1..=3 {
        imap.mailbox().deliver("Archive", with_id(n)).await;
    }
    renumber_inbox_keeping_archive(&imap, &s, &[3, 1, 2]).await;

    let mut runs = 0;
    while s.store.count_pending_ops(s.account).expect("count") > 0 && runs < 16 {
        runs += 1;
        replay_now(&imap, &s, &events, NOW + 10_000 * runs).await;
    }
    assert_eq!(s.store.count_pending_ops(s.account).expect("count"), 0);
    assert!(runs <= 6, "reset after the tries, not {runs} runs");
    for n in 1..=3 {
        assert_eq!(copies_of(&imap, "INBOX", n).await, 1, "nothing deleted");
        assert!(!flagged_deleted(&imap, "INBOX", n).await);
    }
}

/// #2204 review: an earlier action in another folder is held back (its
/// backoff not over), so no replay reaches the renumbered inbox, and the
/// destination refuses the step-0 move's search for now. The inbox's own
/// syncs count the tries, so after COPY_SEARCH_TRIES one of them resets
/// the folder rather than every sync failing for as long as that action
/// waits. Nothing is deleted.
#[tokio::test]
async fn a_held_up_replay_does_not_keep_a_renumbered_folder_from_syncing() {
    let imap = fake_with_ids(
        &[Quirk::NoMove],
        &[Fault::RefuseCommandWithCode {
            text: "HEADER MESSAGE-ID".into(),
            code: "INUSE".into(),
        }],
    )
    .await;
    imap.mailbox().deliver("Work", with_id(9)).await;
    let s = setup(&imap, Store::open_in_memory().expect("store")).await;
    let events = Events::default();
    let work = s.folder("Work");
    sync_one(&imap, &s, &events, work).await;
    let in_work = s.store.list_messages(work, 10, 0).expect("list");
    let in_work = in_work.first().expect("a message in Work").id;
    apply_action(&s.store, &[in_work], Action::MarkRead, NOW, &events)
        .expect("applies")
        .expect("something to do");
    act(&s, 1, Action::Archive, &events);
    let ops = s.store.pending_ops(s.account).expect("ops");
    let earlier = ops.first().expect("the Work action");
    s.store
        .defer_op(earlier.id, 5, NOW + 1_000_000, "network")
        .expect("deferred");
    let mv = ops.get(1).expect("the move");
    s.store
        .set_op_target(
            mv.id,
            mailcrane_store::OpTarget {
                uidvalidity: imap.mailbox().uidvalidity(),
                uidnext: imap.mailbox().uidnext("Archive").await,
            },
        )
        .expect("recorded");
    imap.mailbox().deliver("Archive", with_id(1)).await;
    renumber_inbox_keeping_archive(&imap, &s, &[3, 1, 2]).await;
    let held = replay_now(&imap, &s, &events, NOW + 60).await;
    assert_eq!(held.remaining, 2, "the replay stops at the Work action");

    let mut runs = 0;
    let mut synced = false;
    while !synced && runs < 8 {
        runs += 1;
        let mut session = connect(&imap).await;
        synced = FolderSyncer::new(
            &s.store,
            &mut session,
            &events,
            s.account,
            SyncConfig::default(),
        )
        .sync_folder(s.inbox)
        .await
        .is_ok();
        session.logout().await;
    }
    assert!(synced, "the inbox syncs again");
    assert!(runs <= 6, "reset after the tries, not {runs} syncs");
    assert_eq!(s.visible_uids(s.inbox), [1, 2, 3], "renumbered");
    assert_eq!(copies_of(&imap, "INBOX", 1).await, 1, "nothing deleted");
    assert!(!flagged_deleted(&imap, "INBOX", 1).await);
    assert_eq!(
        s.store.count_pending_ops(s.account).expect("count"),
        1,
        "the Work action is still queued"
    );
}

/// The hold in whole seconds for an action applied on a whole second.
const HOLD: i64 = 6;

/// #644 review: the hold is never shorter than [`UNDO_HOLD_MS`], however
/// late in its second an action is applied: rounded up, not down.
#[test]
fn the_undo_hold_rounds_up_to_whole_seconds() {
    assert_eq!(undo_due(NOW * 1000), NOW + HOLD);
    assert_eq!(undo_due(NOW * 1000 + 1), NOW + HOLD + 1);
    assert_eq!(undo_due(NOW * 1000 + 990), NOW + HOLD + 1);
    for ms in [0, 1, 500, 990, 999] {
        let applied = NOW * 1000 + ms;
        assert!(undo_due(applied) * 1000 - applied >= UNDO_HOLD_MS, "{ms}");
    }
}

/// #644 review: a delete for good offers no Undo, so it isn't held.
#[tokio::test]
async fn an_undoable_bulk_delete_for_good_is_not_held() {
    let imap = fake(&[], &[]).await;
    let s = setup(&imap, Store::open_in_memory().expect("store")).await;
    let events = Events::default();
    let trash = s.folder("Trash");
    apply_action(&s.store, &[s.message(1)], Action::Delete, NOW, &events).expect("to trash");
    replay_now(&imap, &s, &events, NOW).await;
    let mut session = connect(&imap).await;
    FolderSyncer::new(
        &s.store,
        &mut session,
        &events,
        s.account,
        SyncConfig::default(),
    )
    .sync_folder(trash)
    .await
    .expect("trash synced");
    session.logout().await;
    let in_trash: Vec<MessageId> = s
        .store
        .list_messages(trash, 10, 0)
        .expect("trash")
        .iter()
        .map(|m| m.id)
        .collect();
    assert_eq!(in_trash.len(), 1);
    let applied = apply_undoable_bulk_action(
        &s.store,
        &in_trash,
        Action::Delete,
        NOW,
        undo_due(NOW * 1000),
        &events,
    )
    .expect("applies");
    assert!(applied.deleted_for_good);
    assert_eq!(s.store.next_action_due(s.account).expect("due"), Some(NOW));
    assert_eq!(replay_now(&imap, &s, &events, NOW).await.done, 1);
}

/// #640: an action offered with Undo stays in the queue for the window,
/// whatever replays meanwhile (the live session, a refresh, a send all call
/// `replay`), so Undo still works; after the window, replay sends it. QA's
/// #572 case: an earlier delete is sent, then a second one within its window
/// is not.
#[tokio::test]
async fn an_undoable_action_waits_out_the_undo_window_in_every_replay() {
    let imap = fake(&[], &[]).await;
    let s = setup(&imap, Store::open_in_memory().expect("store")).await;
    let events = Events::default();

    // The first delete, its window over, is sent.
    apply_undoable_action(
        &s.store,
        &[s.message(1)],
        Action::Delete,
        NOW,
        undo_due(NOW * 1000),
        &events,
    )
    .expect("applies")
    .expect("queued");
    let first = replay_now(&imap, &s, &events, NOW + HOLD).await;
    assert_eq!(first.done, 1);

    // The second, a moment later, then a replay inside its window (the live
    // session syncing after the first one's expunge): nothing is sent.
    let later = NOW + HOLD + 1;
    let second = s.message(2);
    apply_undoable_action(
        &s.store,
        &[second],
        Action::Delete,
        later,
        undo_due(later * 1000),
        &events,
    )
    .expect("applies")
    .expect("queued");
    for inside in [later, later + 3, later + HOLD - 1] {
        let report = replay_now(&imap, &s, &events, inside).await;
        assert_eq!(report.done, 0, "at +{}", inside - later);
    }
    assert!(
        server_uids(&imap, "INBOX").await.contains(&2),
        "still on the server"
    );

    // So Undo still works.
    assert!(undo(&s.store, second, &events).expect("undo"));
    assert_eq!(s.visible_uids(s.inbox), [2, 3]);
    assert_eq!(s.store.count_pending_ops(s.account).expect("count"), 0);

    // Not undone: sent once the window is over.
    apply_undoable_action(
        &s.store,
        &[s.message(3)],
        Action::Archive,
        later,
        undo_due(later * 1000),
        &events,
    )
    .expect("applies")
    .expect("queued");
    let after = replay_now(&imap, &s, &events, later + HOLD).await;
    assert_eq!(after.done, 1);
    assert_eq!(server_uids(&imap, "Archive").await.len(), 1);
}

/// #640: the same for a multi-select action offered with Undo.
#[tokio::test]
async fn an_undoable_bulk_action_waits_out_the_undo_window() {
    let imap = fake(&[], &[]).await;
    let s = setup(&imap, Store::open_in_memory().expect("store")).await;
    let events = Events::default();
    let ids = [s.message(1), s.message(2)];
    let applied = apply_undoable_bulk_action(
        &s.store,
        &ids,
        Action::Delete,
        NOW,
        undo_due(NOW * 1000),
        &events,
    )
    .expect("applies");
    assert_eq!(replay_now(&imap, &s, &events, NOW + 1).await.done, 0);
    let undone = undo_bulk(&s.store, &applied.messages, &events).expect("undoes");
    assert_eq!(undone.undone, 2);

    apply_undoable_bulk_action(
        &s.store,
        &ids,
        Action::Delete,
        NOW,
        undo_due(NOW * 1000),
        &events,
    )
    .expect("applies");
    assert_eq!(replay_now(&imap, &s, &events, NOW + HOLD).await.done, 1);
    assert_eq!(server_uids(&imap, "Trash").await.len(), 2);
}

/// #640: an action without Undo is still sent by the next replay.
#[tokio::test]
async fn an_action_without_undo_is_sent_at_once() {
    let imap = fake(&[], &[]).await;
    let s = setup(&imap, Store::open_in_memory().expect("store")).await;
    let events = Events::default();
    act(&s, 1, Action::MarkRead, &events);
    assert_eq!(replay_now(&imap, &s, &events, NOW).await.done, 1);
}

/// #655: an Undo that lands while the action is being sent (the fake holds
/// `UID MOVE` until the test has called `undo`) is too late. Before, the op
/// still looked untried (`attempts = 0 AND step = 0`), so Undo put the
/// message back here while the server moved it.
#[tokio::test]
async fn an_undo_while_the_move_is_being_sent_is_too_late() {
    let hold = mailcrane_testkit::Hold::new();
    let imap = fake(
        &[],
        &[Fault::HoldOnce {
            text: "UID MOVE".into(),
            hold: hold.clone(),
        }],
    )
    .await;
    let s = setup(&imap, Store::open_in_memory().expect("store")).await;
    let events = Events::default();
    let id = s.message(1);
    act(&s, 1, Action::Archive, &events);
    let mut session = connect(&imap).await;
    let replaying = replay(&s.store, &mut session, &events, s.account, NOW + 3600);
    let undoing = async {
        // A guard: a command text that no longer matches fails here, not by hanging.
        tokio::time::timeout(std::time::Duration::from_secs(30), hold.reached())
            .await
            .expect("the server reached the held command");
        let undone = undo(&s.store, id, &events).expect("runs");
        hold.release();
        undone
    };
    let (report, undone) = tokio::join!(replaying, undoing);
    session.logout().await;
    assert!(!undone, "too late: the server is moving it");
    assert_eq!(report.expect("replay").done, 1);
    assert!(!s.visible_uids(s.inbox).contains(&1), "stays moved here");
    assert!(!server_uids(&imap, "INBOX").await.contains(&1));
    assert_eq!(server_uids(&imap, "Archive").await.len(), 1);
}

/// #655, bulk Undo: the same predicate, so the same answer.
#[tokio::test]
async fn a_bulk_undo_while_the_move_is_being_sent_is_too_late() {
    let hold = mailcrane_testkit::Hold::new();
    let imap = fake(
        &[],
        &[Fault::HoldOnce {
            text: "UID MOVE".into(),
            hold: hold.clone(),
        }],
    )
    .await;
    let s = setup(&imap, Store::open_in_memory().expect("store")).await;
    let events = Events::default();
    let applied = apply_bulk_action(
        &s.store,
        &[s.message(1), s.message(2)],
        Action::Archive,
        NOW,
        &events,
    )
    .expect("applies");
    let mut session = connect(&imap).await;
    let replaying = replay(&s.store, &mut session, &events, s.account, NOW + 3600);
    let undoing = async {
        // A guard: a command text that no longer matches fails here, not by hanging.
        tokio::time::timeout(std::time::Duration::from_secs(30), hold.reached())
            .await
            .expect("the server reached the held command");
        let report = undo_bulk(&s.store, &applied.messages, &events).expect("runs");
        hold.release();
        report
    };
    let (report, undone) = tokio::join!(replaying, undoing);
    session.logout().await;
    report.expect("replay");
    assert_eq!(
        undone,
        BulkUndo {
            undone: 0,
            too_late: 2
        }
    );
    let left = s.visible_uids(s.inbox);
    assert!(
        !left.contains(&1) && !left.contains(&2),
        "both stay moved here"
    );
    assert_eq!(server_uids(&imap, "Archive").await.len(), 2);
}

/// #655, the sibling in `queue_in_tx`: Flag queued while an Unflag is being
/// sent no longer cancels the Unflag locally (the server still gets it); it
/// is a new action, and after both are sent the store and the server agree.
#[tokio::test]
async fn an_opposite_action_while_one_is_being_sent_is_queued_not_cancelled() {
    let hold = mailcrane_testkit::Hold::new();
    let imap = fake(
        &[],
        &[Fault::HoldOnce {
            text: "-FLAGS".into(),
            hold: hold.clone(),
        }],
    )
    .await;
    imap.mailbox().add_flag("INBOX", 1, r"\Flagged").await;
    let s = setup(&imap, Store::open_in_memory().expect("store")).await;
    let events = Events::default();
    act(&s, 1, Action::Unflag, &events);
    let mut session = connect(&imap).await;
    let replaying = replay(&s.store, &mut session, &events, s.account, NOW + 3600);
    let flagging = async {
        // A guard: a command text that no longer matches fails here, not by hanging.
        tokio::time::timeout(std::time::Duration::from_secs(30), hold.reached())
            .await
            .expect("the server reached the held command");
        act(&s, 1, Action::Flag, &events);
        hold.release();
    };
    let (report, ()) = tokio::join!(replaying, flagging);
    report.expect("replay");
    assert_eq!(
        s.store.count_pending_ops(s.account).expect("count"),
        1,
        "a new Flag action"
    );
    let report = replay(&s.store, &mut session, &events, s.account, NOW + 3600)
        .await
        .expect("replay");
    session.logout().await;
    assert_eq!(report.done, 1);
    assert_eq!(server_flags(&imap, "INBOX", 1).await, [r"\Flagged"]);
    let local = s
        .store
        .get_message_header(s.message(1))
        .expect("read")
        .expect("exists")
        .details
        .flags;
    assert!(local.flagged);
}

/// #579: archiving a message that is already in Archive is said by the core
/// (`AlreadyArchived`), not decided by the app from the folder's role, and
/// nothing is queued.
#[tokio::test]
async fn archiving_a_message_already_in_archive_is_already_archived() {
    let imap = fake(&[], &[]).await;
    let s = setup(&imap, Store::open_in_memory().expect("store")).await;
    let events = Events::default();
    act(&s, 1, Action::Archive, &events);
    replay_now(&imap, &s, &events, NOW + 3600).await;
    let archive = s.folder("Archive");
    let mut session = connect(&imap).await;
    {
        let mut syncer = FolderSyncer::new(
            &s.store,
            &mut session,
            &events,
            s.account,
            SyncConfig::default(),
        );
        syncer.sync_folder(archive).await.expect("sync");
    }
    session.logout().await;
    let archived = s
        .store
        .list_messages(archive, 10, 0)
        .expect("list")
        .first()
        .map(|m| m.id)
        .expect("the archived copy");
    let result = apply_action(&s.store, &[archived], Action::Archive, NOW, &events);
    assert!(
        matches!(result, Err(ActionError::AlreadyArchived)),
        "{result:?}"
    );
    assert_eq!(s.store.count_pending_ops(s.account).expect("count"), 0);

    // A selection of only archived messages is too; one mixing in an Inbox
    // message archives that one (#882 review).
    let all = apply_bulk_action(&s.store, &[archived], Action::Archive, NOW, &events);
    assert!(matches!(all, Err(ActionError::AlreadyArchived)), "{all:?}");
    let inbox = s.message(2);
    let mixed = apply_bulk_action(&s.store, &[archived, inbox], Action::Archive, NOW, &events)
        .expect("archives the rest");
    assert_eq!(mixed.messages, [inbox]);
}

/// #882 review: Gmail's All Mail holds every message, so archiving from it
/// isn't "already archived" (it may still be labelled Inbox); it stays the
/// silent nothing-to-do it was.
#[tokio::test]
async fn archiving_from_gmail_all_mail_is_not_already_archived() {
    let imap = FakeImap::builder()
        .user(USER, PASSWORD)
        .folder("INBOX", vec![raw(1)])
        .gmail_layout()
        .start()
        .await
        .expect("fake imap");
    let s = setup(&imap, Store::open_in_memory().expect("store")).await;
    let events = Events::default();
    act(&s, 1, Action::Archive, &events);
    replay_now(&imap, &s, &events, NOW + 3600).await;
    let all_mail = s.folder("[Gmail]/All Mail");
    let mut session = connect(&imap).await;
    {
        let mut syncer = FolderSyncer::new(
            &s.store,
            &mut session,
            &events,
            s.account,
            SyncConfig::default(),
        );
        syncer.sync_folder(all_mail).await.expect("sync");
    }
    session.logout().await;
    let id = s
        .store
        .list_messages(all_mail, 10, 0)
        .expect("list")
        .first()
        .map(|m| m.id)
        .expect("in All Mail");
    let result = apply_action(&s.store, &[id], Action::Archive, NOW, &events);
    assert!(
        matches!(result, Ok(Some(Applied { queued: false, .. }))),
        "{result:?}"
    );
}

/// #262: a colour flag is the keyword `$labelN` on the server (`UID STORE
/// +FLAGS ($label2)`, then `-FLAGS`), applied locally at once, and every
/// other keyword is left alone, here and on the server.
#[tokio::test]
async fn a_colour_flag_is_its_keyword_here_and_on_the_server() {
    use crate::flags::{colour_flags, ColourLabel};
    let imap = fake(&[], &[]).await;
    imap.mailbox().add_flag("INBOX", 1, "$Junk").await;
    imap.mailbox()
        .add_flag("INBOX", 1, "$snoozed-until-1800000000")
        .await;
    let s = setup(&imap, Store::open_in_memory().expect("store")).await;
    let events = Events::default();
    let keywords = |s: &Setup| {
        s.store
            .get_message_header(s.message(1))
            .expect("read")
            .expect("exists")
            .details
            .keywords_json
    };
    let work = Action::ColourFlag {
        label: ColourLabel::Work,
        on: true,
    };
    act(&s, 1, work, &events);
    assert_eq!(colour_flags(&keywords(&s)), [ColourLabel::Work], "at once");
    assert!(keywords(&s).contains("$Junk"), "other keywords kept");
    // Already set: nothing more is queued.
    let again = apply_action(&s.store, &[s.message(1)], work, NOW, &events).expect("applies");
    assert!(matches!(again, Some(Applied { queued: false, .. })));
    replay_now(&imap, &s, &events, NOW + 3600).await;
    let on_server = server_flags(&imap, "INBOX", 1).await;
    assert!(on_server.iter().any(|f| f == "$label2"), "{on_server:?}");
    assert!(on_server.iter().any(|f| f == "$Junk"));
    assert!(on_server.iter().any(|f| f == "$snoozed-until-1800000000"));
    assert!(!on_server.iter().any(|f| f == "\\Flagged"), "not the star");

    act(
        &s,
        1,
        Action::ColourFlag {
            label: ColourLabel::Work,
            on: false,
        },
        &events,
    );
    assert_eq!(colour_flags(&keywords(&s)), []);
    replay_now(&imap, &s, &events, NOW + 3600).await;
    let on_server = server_flags(&imap, "INBOX", 1).await;
    assert!(!on_server.iter().any(|f| f == "$label2"), "{on_server:?}");
    assert!(on_server.iter().any(|f| f == "$Junk"));
    assert!(imap
        .received_commands()
        .await
        .iter()
        .any(|c| c == "UID STORE"));
}

/// #262: setting a colour flag can be undone before it is sent, like any
/// other action, and the keyword goes again here.
#[tokio::test]
async fn a_colour_flag_can_be_undone_before_it_is_sent() {
    use crate::flags::{colour_flags, ColourLabel};
    let imap = fake(&[], &[]).await;
    let s = setup(&imap, Store::open_in_memory().expect("store")).await;
    let events = Events::default();
    let id = s.message(2);
    let applied = apply_bulk_action(
        &s.store,
        &[id],
        Action::ColourFlag {
            label: ColourLabel::ToDo,
            on: true,
        },
        NOW,
        &events,
    )
    .expect("applies");
    assert_eq!(applied.messages, [id]);
    let undone = undo_bulk(&s.store, &applied.messages, &events).expect("undoes");
    assert_eq!(undone.undone, 1);
    let header = s
        .store
        .get_message_header(id)
        .expect("read")
        .expect("exists");
    assert_eq!(colour_flags(&header.details.keywords_json), []);
    assert_eq!(s.store.count_pending_ops(s.account).expect("count"), 0);
}

/// #1000: a server without `\*` that keeps a new keyword for the session
/// only (RFC 9051 §7.1) reads it back, but it is gone after a reconnect. The
/// colour is kept on this device, so a later sync doesn't lose it.
#[tokio::test]
async fn a_keyword_kept_for_the_session_only_is_kept_here_too() {
    use crate::flags::{header_has, ColourLabel};
    let imap = FakeImap::builder()
        .user(USER, PASSWORD)
        .folder("INBOX", vec![raw(1)])
        .quirk(Quirk::SessionOnlyKeywords)
        .start()
        .await
        .expect("fake imap");
    let s = setup(&imap, Store::open_in_memory().expect("store")).await;
    let events = Events::default();
    act(
        &s,
        1,
        Action::ColourFlag {
            label: ColourLabel::Work,
            on: true,
        },
        &events,
    );
    replay_now(&imap, &s, &events, NOW + 3600).await;
    assert!(
        server_flags(&imap, "INBOX", 1)
            .await
            .iter()
            .any(|f| f == "$label2"),
        "the session shows it"
    );
    // The session ends: the server no longer has it.
    imap.mailbox()
        .store_flag("INBOX", |uid| uid == 1, "$label2", false)
        .await;
    sync_one(&imap, &s, &events, s.inbox).await;
    let row = s
        .store
        .list_messages(s.inbox, 10, 0)
        .expect("list")
        .into_iter()
        .find(|m| m.details.uid == 1)
        .expect("message");
    assert!(header_has(&row, ColourLabel::Work), "kept on this device");
}

/// #262 part A2: a server that can't store new keywords (no `\*`, and it
/// drops them) keeps the colour on this device only; the notice is pending
/// until the app shows it; clearing hides it at once and still sends
/// `-FLAGS`; and a kept colour survives an archive, by its Message-ID.
#[tokio::test]
async fn a_colour_flag_the_server_cant_store_is_kept_here_and_follows_the_message() {
    use crate::flags::{header_has, ColourLabel};
    let with_id = |n: usize| {
        format!(
            "From: bob@example.org\r\nMessage-ID: <m{n}@example.org>\r\nSubject: Message {n}\r\n\r\nBody {n}\r\n"
        )
        .into_bytes()
    };
    let imap = FakeImap::builder()
        .user(USER, PASSWORD)
        .folder("INBOX", vec![with_id(1), with_id(2)])
        .folder("Archive", vec![])
        .special_use("Archive", "\\Archive")
        .quirk(Quirk::NoCustomKeywords)
        .start()
        .await
        .expect("fake imap");
    let s = setup(&imap, Store::open_in_memory().expect("store")).await;
    let events = Events::default();
    let set = |label, on| Action::ColourFlag { label, on };
    let header = |folder: FolderId, uid: u32| {
        s.store
            .list_messages(folder, 100, 0)
            .expect("list")
            .into_iter()
            .find(|m| m.details.uid == uid)
            .expect("message")
    };
    let notices = || {
        events
            .all()
            .iter()
            .filter(|e| matches!(e, CoreEvent::ColourFlagsLocalOnly { .. }))
            .count()
    };

    act(&s, 1, set(ColourLabel::Work, true), &events);
    act(&s, 2, set(ColourLabel::Personal, true), &events);
    assert_eq!(replay_now(&imap, &s, &events, NOW + 3600).await.done, 2);
    assert!(!server_flags(&imap, "INBOX", 1)
        .await
        .iter()
        .any(|f| f == "$label2"));
    assert_eq!(notices(), 1, "announced once per account");
    assert_eq!(
        s.store.pending_colour_notices().expect("pending"),
        [s.account]
    );
    s.store.colour_notice_shown(s.account).expect("shown");
    assert!(s
        .store
        .pending_colour_notices()
        .expect("pending")
        .is_empty());

    // A sync rewrites the server's keywords; the kept colours stay.
    sync_one(&imap, &s, &events, s.inbox).await;
    assert!(
        header_has(&header(s.inbox, 1), ColourLabel::Work),
        "kept after a sync"
    );

    // Cleared: gone here at once, before any replay; -FLAGS is still sent.
    act(&s, 2, set(ColourLabel::Personal, false), &events);
    assert!(
        !header_has(&header(s.inbox, 2), ColourLabel::Personal),
        "hidden at once"
    );
    replay_now(&imap, &s, &events, NOW + 3600).await;
    assert!(!header_has(&header(s.inbox, 2), ColourLabel::Personal));
    assert!(imap
        .received_commands()
        .await
        .iter()
        .any(|c| c == "UID STORE"));

    // Archived: the destination's row, which comes from sync, gets the colour back.
    act(&s, 1, Action::Archive, &events);
    replay_now(&imap, &s, &events, NOW + 3600).await;
    let archive = s.folder("Archive");
    sync_one(&imap, &s, &events, archive).await;
    let moved = s
        .store
        .list_messages(archive, 10, 0)
        .expect("list")
        .into_iter()
        .next()
        .expect("archived");
    assert!(
        header_has(&moved, ColourLabel::Work),
        "kept through the archive"
    );
    assert_eq!(notices(), 1, "still once");
}

/// Syncs `folder` from `imap` once, on a session of its own.
async fn sync_one(imap: &FakeImap, s: &Setup, events: &Events, folder: FolderId) {
    let mut session = connect(imap).await;
    {
        let mut syncer = FolderSyncer::new(
            &s.store,
            &mut session,
            events,
            s.account,
            SyncConfig::default(),
        );
        syncer.sync_folder(folder).await.expect("sync");
    }
    session.logout().await;
}

/// The copy of message 1's colours kept on this device.
fn kept_here(s: &Setup) -> String {
    s.store
        .list_messages(s.inbox, 10, 0)
        .expect("list")
        .into_iter()
        .find(|m| m.details.uid == 1)
        .expect("message")
        .local_keywords_json
}

/// #1023, #1112: a colour kept on this device "just in case" (no `\*`, RFC 9051 §7.1) stays while
/// the server only keeps it for a session: the same connection proves nothing, and once that
/// connection ends the server forgets it, so a later sync doesn't drop the copy. When the keyword
/// is on the server for good (another client stored it), a sync on a later connection reads it
/// itself and drops the copy; a clear in another client then shows here.
#[tokio::test]
async fn a_kept_colour_is_dropped_only_when_a_later_session_reads_it_for_good() {
    use crate::flags::{header_has, ColourLabel};
    let imap = FakeImap::builder()
        .user(USER, PASSWORD)
        .folder("INBOX", vec![raw(1)])
        .quirk(Quirk::SessionOnlyKeywords)
        .start()
        .await
        .expect("fake imap");
    let s = setup(&imap, Store::open_in_memory().expect("store")).await;
    let events = Events::default();
    let row = |s: &Setup| {
        s.store
            .list_messages(s.inbox, 10, 0)
            .expect("list")
            .into_iter()
            .find(|m| m.details.uid == 1)
            .expect("message")
    };
    act(
        &s,
        1,
        Action::ColourFlag {
            label: ColourLabel::Work,
            on: true,
        },
        &events,
    );
    let mut session = connect(&imap).await;
    replay(&s.store, &mut session, &events, s.account, NOW + 3600)
        .await
        .expect("replay");
    assert!(
        kept_here(&s).contains("$label2"),
        "kept on this device (#1000)"
    );
    {
        let mut syncer = FolderSyncer::new(
            &s.store,
            &mut session,
            &events,
            s.account,
            SyncConfig::default(),
        );
        syncer.sync_changes(s.inbox).await.expect("sync");
    }
    assert!(
        kept_here(&s).contains("$label2"),
        "the same connection proves nothing"
    );
    session.logout().await;

    // The server forgot it with the session: a later sync keeps the copy.
    sync_one(&imap, &s, &events, s.inbox).await;
    assert!(
        kept_here(&s).contains("$label2"),
        "the server forgot it: kept here"
    );
    assert!(header_has(&row(&s), ColourLabel::Work), "still shown");

    // Another client stores it for good: a later connection reads it, and the copy goes.
    imap.mailbox()
        .store_flag("INBOX", |uid| uid == 1, "$label2", true)
        .await;
    sync_one(&imap, &s, &events, s.inbox).await;
    assert!(
        !kept_here(&s).contains("$label2"),
        "proven, so dropped with its notice"
    );
    assert!(
        header_has(&row(&s), ColourLabel::Work),
        "shown from the server"
    );

    // A clear in another client then shows here.
    imap.mailbox()
        .store_flag("INBOX", |uid| uid == 1, "$label2", false)
        .await;
    sync_one(&imap, &s, &events, s.inbox).await;
    assert!(
        !header_has(&row(&s), ColourLabel::Work),
        "a remote clear shows here"
    );
}

/// #1129 item 1 (data corruption): the reconcile selects another folder to read a shared kept
/// copy's flags there, and the server refuses that FETCH. The sync of INBOX must not go on in the
/// other folder: INBOX's rows stay exactly INBOX's messages, no Archive message is stored as an
/// INBOX row, and the session is left on INBOX (or fails) for IDLE.
#[tokio::test]
async fn a_refused_fetch_in_another_folder_never_files_its_messages_here() {
    use crate::flags::ColourLabel;
    let msg = |id: &str, subject: &str| {
        format!(
            "From: bob@example.org\r\nSubject: {subject}\r\nMessage-ID: <{id}@example.org>\r\n\r\nBody\r\n"
        )
        .into_bytes()
    };
    let imap = FakeImap::builder()
        .user(USER, PASSWORD)
        .folder("INBOX", vec![msg("shared", "Shared"), msg("i2", "Inbox 2")])
        .folder(
            "Archive",
            vec![
                msg("a1", "Archive 1"),
                msg("a2", "Archive 2"),
                msg("shared", "Shared"),
                msg("a4", "Archive 4"),
            ],
        )
        .quirk(Quirk::SessionOnlyKeywords)
        // The reconcile's read of the shared copy in Archive (UID 3) is refused.
        .fault(Fault::RefuseCommand {
            folder: Some("Archive".into()),
            text: "FETCH 3 (UID FLAGS)".into(),
        })
        .start()
        .await
        .expect("fake imap");
    let s = setup(&imap, Store::open_in_memory().expect("store")).await;
    let archive = s.folder("Archive");
    let events = Events::default();
    sync_one(&imap, &s, &events, archive).await;
    act(
        &s,
        1,
        Action::ColourFlag {
            label: ColourLabel::Work,
            on: true,
        },
        &events,
    );
    replay_now(&imap, &s, &events, NOW + 3600).await;
    assert!(
        kept_here(&s).contains("$label2"),
        "kept on this device, so a candidate"
    );

    let mut session = connect(&imap).await;
    {
        let mut syncer = FolderSyncer::new(
            &s.store,
            &mut session,
            &events,
            s.account,
            SyncConfig::default(),
        );
        // It may fail (the refused read), but never misfile.
        let _ = syncer.sync_folder(s.inbox).await;
    }
    let subjects: std::collections::BTreeSet<String> = s
        .store
        .list_messages(s.inbox, 50, 0)
        .expect("list")
        .into_iter()
        .map(|m| m.details.subject)
        .collect();
    assert_eq!(
        subjects,
        ["Inbox 2", "Shared"]
            .into_iter()
            .map(String::from)
            .collect(),
        "INBOX holds exactly INBOX's messages"
    );
    assert!(
        session.selected_folder().is_none_or(|f| f == "INBOX"),
        "left on INBOX or on nothing, never on Archive: {:?}",
        session.selected_folder()
    );
    session.logout().await;
}

/// #1154 review 2: the reconcile reads a shared copy in Archive and selects INBOX again. Mail
/// delivered to INBOX meanwhile shows in that SELECT, after the sync read INBOX's changes, and
/// IDLE only reports what comes after it starts: the same sync stores it.
#[tokio::test]
async fn mail_delivered_during_the_reconcile_is_synced_at_once() {
    use crate::flags::ColourLabel;
    let msg = |id: &str, subject: &str| {
        format!(
            "From: bob@example.org\r\nSubject: {subject}\r\nMessage-ID: <{id}@example.org>\r\n\r\nBody\r\n"
        )
        .into_bytes()
    };
    let hold = mailcrane_testkit::Hold::new();
    let imap = FakeImap::builder()
        .user(USER, PASSWORD)
        .folder("INBOX", vec![msg("shared", "Shared"), msg("i2", "Inbox 2")])
        .folder(
            "Archive",
            vec![
                msg("a1", "Archive 1"),
                msg("a2", "Archive 2"),
                msg("shared", "Shared"),
            ],
        )
        .quirk(Quirk::SessionOnlyKeywords)
        // The reconcile's read of the shared copy in Archive (UID 3).
        .fault(Fault::HoldOnce {
            text: "FETCH 3 (UID FLAGS)".into(),
            hold: hold.clone(),
        })
        .start()
        .await
        .expect("fake imap");
    let s = setup(&imap, Store::open_in_memory().expect("store")).await;
    let archive = s.folder("Archive");
    let events = Events::default();
    let limit = std::time::Duration::from_secs(30);
    tokio::time::timeout(limit, sync_one(&imap, &s, &events, archive))
        .await
        .expect("archive synced");
    act(
        &s,
        1,
        Action::ColourFlag {
            label: ColourLabel::Work,
            on: true,
        },
        &events,
    );
    tokio::time::timeout(limit, replay_now(&imap, &s, &events, NOW + 3600))
        .await
        .expect("replayed");
    assert!(kept_here(&s).contains("$label2"), "a candidate");

    let mut session = connect(&imap).await;
    let syncing = async {
        let mut syncer = FolderSyncer::new(
            &s.store,
            &mut session,
            &events,
            s.account,
            SyncConfig::default(),
        );
        syncer.sync_changes(s.inbox).await.expect("sync");
    };
    let delivering = async {
        hold.reached().await;
        imap.mailbox().deliver("INBOX", msg("late", "Late")).await;
        hold.release();
    };
    tokio::time::timeout(limit, async { tokio::join!(syncing, delivering) })
        .await
        .expect("the reconcile reads Archive's copy, and the sync ends");
    let subjects: std::collections::BTreeSet<String> = s
        .store
        .list_messages(s.inbox, 50, 0)
        .expect("list")
        .into_iter()
        .map(|m| m.details.subject)
        .collect();
    assert!(
        subjects.contains("Late"),
        "stored by this sync, not at the IDLE restart: {subjects:?}"
    );
    session.logout().await;
}

/// Syncs `folder` on a new connection, judging keeping sessions `ahead` of the clock (#1129).
async fn sync_one_ahead(
    imap: &FakeImap,
    s: &Setup,
    events: &Events,
    folder: FolderId,
    ahead: std::time::Duration,
) {
    let mut session = connect(imap).await;
    {
        let config = SyncConfig {
            session_clock_ahead: ahead,
            ..SyncConfig::default()
        };
        let mut syncer = FolderSyncer::new(&s.store, &mut session, events, s.account, config);
        syncer.sync_folder(folder).await.expect("sync");
    }
    session.logout().await;
}

/// #1129 item 3: a connection that drops without LOGOUT isn't an ended server session. The
/// server keeps its session-only keyword until its autologout (at least 30 minutes, RFC 9051
/// §5.4), so a new connection reading the keyword back proves nothing, and the kept copy stays.
/// Once 30 minutes have passed and the server has forgotten it, the copy still stays (not proven);
/// stored for good by another client, it then goes.
#[tokio::test]
async fn a_dropped_connection_proves_nothing_for_30_minutes() {
    use crate::flags::{header_has, ColourLabel};
    let imap = FakeImap::builder()
        .user(USER, PASSWORD)
        .folder("INBOX", vec![raw(1)])
        .quirk(Quirk::SessionOnlyKeywords)
        .start()
        .await
        .expect("fake imap");
    imap.mailbox().set_half_open_on_drop(true).await;
    let s = setup(&imap, Store::open_in_memory().expect("store")).await;
    let events = Events::default();
    act(
        &s,
        1,
        Action::ColourFlag {
            label: ColourLabel::Work,
            on: true,
        },
        &events,
    );
    {
        // Kept on a connection that then drops (a network switch): no LOGOUT.
        let mut session = connect(&imap).await;
        replay(&s.store, &mut session, &events, s.account, NOW + 3600)
            .await
            .expect("replay");
        drop(session);
    }
    // Let the fake notice the drop.
    for _ in 0..50 {
        if imap.mailbox().half_open_sessions().await == 1 {
            break;
        }
        tokio::task::yield_now().await;
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert_eq!(imap.mailbox().half_open_sessions().await, 1);
    let thirty = mailcrane_imap::SERVER_AUTOLOGOUT;
    sync_one(&imap, &s, &events, s.inbox).await;
    assert!(
        kept_here(&s).contains("$label2"),
        "the half-open session still holds it: no proof"
    );
    // Thirty minutes on, the server's autologout has forgotten it: still not proven.
    imap.mailbox().server_autologout().await;
    sync_one_ahead(&imap, &s, &events, s.inbox, thirty).await;
    assert!(kept_here(&s).contains("$label2"), "forgotten: kept here");
    // Stored for good by another client: now it goes.
    imap.mailbox()
        .store_flag("INBOX", |uid| uid == 1, "$label2", true)
        .await;
    sync_one_ahead(&imap, &s, &events, s.inbox, thirty).await;
    assert!(
        !kept_here(&s).contains("$label2"),
        "proven after 30 minutes"
    );
    let row = s
        .store
        .list_messages(s.inbox, 10, 0)
        .expect("list")
        .into_iter()
        .find(|m| m.details.uid == 1)
        .expect("message");
    assert!(header_has(&row, ColourLabel::Work), "shown from the server");
}

/// #1129 item 2: two colours kept on two connections each keep their own. B (still open) keeps
/// Personal, A keeps Work and logs out. A sync on a third connection may drop Work (A ended, the
/// server holds it for good) but never Personal, whose keeping connection B is still open.
#[tokio::test]
async fn two_labels_kept_on_two_sessions_each_keep_their_own() {
    use crate::flags::ColourLabel;
    let imap = FakeImap::builder()
        .user(USER, PASSWORD)
        .folder("INBOX", vec![raw(1)])
        .quirk(Quirk::SessionOnlyKeywords)
        .start()
        .await
        .expect("fake imap");
    let s = setup(&imap, Store::open_in_memory().expect("store")).await;
    let events = Events::default();
    let colour = |label| Action::ColourFlag { label, on: true };
    act(&s, 1, colour(ColourLabel::Personal), &events);
    let mut b = connect(&imap).await;
    replay(&s.store, &mut b, &events, s.account, NOW + 3600)
        .await
        .expect("replay on B");
    act(&s, 1, colour(ColourLabel::Work), &events);
    let mut a = connect(&imap).await;
    replay(&s.store, &mut a, &events, s.account, NOW + 3600)
        .await
        .expect("replay on A");
    a.logout().await;
    // Work is on the server for good now; Personal only for B's session.
    imap.mailbox()
        .store_flag("INBOX", |uid| uid == 1, "$label2", true)
        .await;
    sync_one(&imap, &s, &events, s.inbox).await;
    let kept = kept_here(&s);
    assert!(!kept.contains("$label2"), "Work: A ended, proven, dropped");
    assert!(
        kept.contains("$label3"),
        "Personal: B is open, so kept: {kept}"
    );
    b.logout().await;
    // B ended: the server forgot Personal; the copy is what shows it.
    sync_one(&imap, &s, &events, s.inbox).await;
    assert!(kept_here(&s).contains("$label3"), "never lost");
}

/// #1129 review nit 5: on a server that keeps the keyword for a session only, a kept copy can't
/// be proven, so it isn't asked about again on every sync: two syncs on one connection, with no
/// session ending between them, read its flags once; after another connection logs out, again.
#[tokio::test]
async fn an_unprovable_copy_is_asked_about_again_only_after_a_session_ends() {
    use crate::flags::ColourLabel;
    let imap = FakeImap::builder()
        .user(USER, PASSWORD)
        .folder("INBOX", vec![raw(1)])
        .quirk(Quirk::SessionOnlyKeywords)
        .start()
        .await
        .expect("fake imap");
    let s = setup(&imap, Store::open_in_memory().expect("store")).await;
    let events = Events::default();
    act(
        &s,
        1,
        Action::ColourFlag {
            label: ColourLabel::Work,
            on: true,
        },
        &events,
    );
    replay_now(&imap, &s, &events, NOW + 3600).await;
    // Only command names are recorded: count each sync's UID FETCHes. With QRESYNC on and
    // nothing changed, a sync sends none of its own, so any is the reconcile's read.
    let fetches = |cmds: &[String]| cmds.iter().filter(|c| c.as_str() == "UID FETCH").count();
    let mut session = connect(&imap).await;
    let sync = async |session: &mut mailcrane_imap::Session| {
        let before = fetches(&imap.received_commands().await);
        let mut syncer =
            FolderSyncer::new(&s.store, session, &events, s.account, SyncConfig::default());
        syncer.sync_changes(s.inbox).await.expect("sync");
        fetches(&imap.received_commands().await) - before
    };
    sync(&mut session).await;
    sync(&mut session).await;
    // #1227: another account's logout, here another test's server in this process, proves
    // nothing for this one. The flake was exactly this, from a test running alongside.
    let other = FakeImap::builder()
        .user(USER, PASSWORD)
        .folder("INBOX", vec![])
        .start()
        .await
        .expect("other fake imap");
    connect(&other).await.logout().await;
    assert_eq!(
        sync(&mut session).await,
        0,
        "no session of this account ended: not asked again"
    );
    // Another connection logs out: a new ended session, so it's asked again.
    connect(&imap).await.logout().await;
    assert_eq!(sync(&mut session).await, 1, "asked again");
    assert!(kept_here(&s).contains("$label2"), "still kept");
    session.logout().await;
}

/// Runs `action` on UID 1 against a server without `MOVE` and leaves it
/// half done at `step`: 1, copied only (a move); 2, the source flagged
/// `\Deleted` and not expunged. The fake carries out the command it drops
/// at, so the connection drops at the `UID STORE` (login takes three, then
/// `SELECT`, and for a move the two SELECTs that record the destination's
/// UIDNEXT, #2197, and `UID COPY`), and the step and the flag are then
/// set to what a drop just before or just after that STORE leaves.
async fn half_done(
    imap: &FakeImap,
    s: &Setup,
    events: &Events,
    action: Action,
    step: u8,
) -> MessageId {
    let id = s.message(1);
    let drop_at = if matches!(action, Action::Delete) {
        5
    } else {
        8
    };
    act(s, 1, action, events);
    let flaky = FakeImap::builder()
        .mailbox(imap.mailbox().clone())
        .user(USER, PASSWORD)
        .quirk(Quirk::NoMove)
        .fault(Fault::DropAfterCommands(drop_at))
        .start()
        .await
        .expect("starts");
    let mut session = connect(&flaky).await;
    let first = replay(&s.store, &mut session, events, s.account, NOW)
        .await
        .expect("replay");
    assert_eq!(first.remaining, 1);
    assert!(deleted(&server_flags(imap, "INBOX", 1).await));
    let op = s.store.pending_ops(s.account).expect("ops")[0].id;
    if step >= 2 {
        s.store.set_op_step(op, 2).expect("step");
    } else {
        imap.mailbox().remove_flag("INBOX", 1, "\\Deleted").await;
    }
    assert_eq!(s.store.pending_ops(s.account).expect("ops")[0].step, step);
    id
}

/// Moves UID 1 to Work without `MOVE` up to its `\Deleted` (step 2), then
/// Work is deleted on the server and the folder list refreshed (#1435).
async fn flagged_move_into_a_deleted_folder(
    imap: &FakeImap,
    s: &Setup,
    events: &Events,
) -> MessageId {
    flagged_move_at_step_into_a_deleted_folder(imap, s, events, 2).await
}

/// [`flagged_move_into_a_deleted_folder`] with the op left at `step`: at 1,
/// the server set `\Deleted` but the connection dropped before its OK, so
/// the replay never saved step 2 (#1567 review).
async fn flagged_move_at_step_into_a_deleted_folder(
    imap: &FakeImap,
    s: &Setup,
    events: &Events,
    step: u8,
) -> MessageId {
    let work = s.folder("Work");
    let id = half_done(imap, s, events, Action::Move { to: work }, step).await;
    if step < 2 {
        imap.mailbox().add_flag("INBOX", 1, "\\Deleted").await;
    }
    assert!(deleted(&server_flags(imap, "INBOX", 1).await));
    assert_eq!(server_uids(imap, "Work").await.len(), 1, "copied");

    imap.mailbox().delete_folder("Work").await;
    let mut session = connect(imap).await;
    crate::account::stored::refresh_folders(&s.store, &mut session, s.account, events)
        .await
        .expect("refresh");
    session.logout().await;
    id
}

#[tokio::test]
async fn a_flagged_move_into_a_deleted_folder_is_undeleted_on_the_server() {
    // #1435: the only copy left is the flagged original; the next expunge
    // would destroy it. At step 1 too: the STORE's OK was lost (#1567 review).
    for step in [2, 1] {
        flagged_move_into_a_deleted_folder_is_undeleted_at(step).await;
    }
}

async fn flagged_move_into_a_deleted_folder_is_undeleted_at(step: u8) {
    let imap = fake(&[Quirk::NoMove], &[]).await;
    let s = setup(&imap, Store::open_in_memory().expect("store")).await;
    let events = Events::default();
    let id = flagged_move_at_step_into_a_deleted_folder(&imap, &s, &events, step).await;
    assert!(events
        .all()
        .contains(&CoreEvent::MessagesChanged { folder_id: s.inbox }));
    // The copy went with Work and the source is undeleted: the message is
    // only where it was, so not "unfinished" (#1567 review).
    assert!(events.all().contains(&CoreEvent::ActionFailed {
        account_id: s.account,
        action: ActionKind::Move,
        message_ids: vec![id],
        reason: SyncErrorKind::NotFound,
    }));
    let ops = s.store.pending_ops(s.account).expect("ops");
    assert_eq!(ops.len(), 1);
    assert_eq!(ops[0].kind, mailcrane_store::OpKind::Undelete);
    assert_eq!(s.visible_uids(s.inbox), [1, 2, 3]);
    let reported = folder_reset_reasons(&events).len();

    let report = replay_now(&imap, &s, &events, NOW + 60).await;
    assert_eq!((report.done, report.failed), (1, 0));
    assert!(!deleted(&server_flags(&imap, "INBOX", 1).await));
    assert_eq!(
        server_uids(&imap, "INBOX").await,
        [1, 2, 3],
        "nothing expunged"
    );
    assert_eq!(s.store.count_pending_ops(s.account).expect("count"), 0);
    assert_eq!(s.visible_uids(s.inbox), [1, 2, 3]);
    assert_eq!(
        folder_reset_reasons(&events).len(),
        reported,
        "the undelete is never reported"
    );
}

#[tokio::test]
async fn an_undelete_of_a_message_expunged_meanwhile_completes() {
    // #1435: another client expunged the original first; the STORE names a
    // UID that is gone, which is no error (RFC 9051 §6.4.6).
    let imap = fake(&[Quirk::NoMove], &[]).await;
    let s = setup(&imap, Store::open_in_memory().expect("store")).await;
    let events = Events::default();
    flagged_move_into_a_deleted_folder(&imap, &s, &events).await;
    imap.mailbox().expunge("INBOX", 1).await;
    let reported = folder_reset_reasons(&events).len();

    let report = replay_now(&imap, &s, &events, NOW + 60).await;
    assert_eq!((report.done, report.failed, report.remaining), (1, 0, 0));
    assert_eq!(s.store.count_pending_ops(s.account).expect("count"), 0);
    assert_eq!(folder_reset_reasons(&events).len(), reported);
}

#[tokio::test]
async fn a_delete_queued_after_the_undelete_still_deletes() {
    // #1435: ops keep their order, so the user's later delete wins.
    let imap = fake(&[Quirk::NoMove], &[]).await;
    let s = setup(&imap, Store::open_in_memory().expect("store")).await;
    let events = Events::default();
    flagged_move_into_a_deleted_folder(&imap, &s, &events).await;
    act(&s, 1, Action::Delete, &events);
    assert_eq!(s.store.count_pending_ops(s.account).expect("count"), 2);

    let report = replay_now(&imap, &s, &events, NOW + 60).await;
    assert_eq!((report.done, report.failed), (2, 0));
    assert_eq!(server_uids(&imap, "INBOX").await, [2, 3]);
    assert_eq!(server_uids(&imap, "Trash").await.len(), 1);
    assert_eq!(s.store.count_pending_ops(s.account).expect("count"), 0);
}

/// Server message counts per folder, to check nothing was expunged (#1436).
async fn counts(imap: &FakeImap, folders: &[&str]) -> Vec<usize> {
    let mut out = Vec::new();
    for f in folders {
        out.push(imap.mailbox().messages(f).await.len());
    }
    out
}

fn deleted(flags: &[String]) -> bool {
    flags.iter().any(|f| f == "\\Deleted")
}

#[tokio::test]
async fn a_flagged_move_with_two_matches_is_left_flagged_and_reported() {
    // #1436: step 2, two flagged copies with the same Message-ID and size
    // after the renumber. Neither is expunged; the copy in Archive is the
    // one the user sees.
    let imap = fake(&[Quirk::NoMove], &[]).await;
    imap.mailbox()
        .replace_folder("INBOX", [1, 1, 2].into_iter().map(with_id).collect())
        .await;
    let s = setup(&imap, Store::open_in_memory().expect("store")).await;
    let events = Events::default();
    let id = half_done(&imap, &s, &events, Action::Archive, 2).await;
    imap.mailbox().add_flag("INBOX", 2, "\\Deleted").await;
    let before = counts(&imap, &["INBOX", "Archive"]).await;
    imap.mailbox().set_uidvalidity(2);

    sync_one(&imap, &s, &events, s.inbox).await;
    sync_one(&imap, &s, &events, s.folder("Archive")).await;

    assert_eq!(counts(&imap, &["INBOX", "Archive"]).await, before);
    assert_eq!(before, [3, 1]);
    assert!(deleted(&server_flags(&imap, "INBOX", 1).await));
    assert!(deleted(&server_flags(&imap, "INBOX", 2).await));
    assert_eq!(s.visible_uids(s.inbox), [3], "flagged copies are hidden");
    assert_eq!(s.visible_uids(s.folder("Archive")).len(), 1);
    assert_eq!(s.store.count_pending_ops(s.account).expect("count"), 0);
    assert!(events.all().contains(&CoreEvent::ActionFailed {
        account_id: s.account,
        action: ActionKind::Move,
        message_ids: vec![id],
        reason: SyncErrorKind::FolderResetUnfinished,
    }));
}

#[tokio::test]
#[ignore = "#1564: the fake makes up an ENVELOPE Message-ID its HEADER search cannot find, so the op completes silently"]
async fn a_flagged_move_without_a_message_id_is_left_flagged_and_reported() {
    // #1436: step 2, nothing to find the message again by.
    let imap = fake(&[Quirk::NoMove], &[]).await;
    let s = setup(&imap, Store::open_in_memory().expect("store")).await;
    let events = Events::default();
    let id = half_done(&imap, &s, &events, Action::Archive, 2).await;
    let before = counts(&imap, &["INBOX", "Archive"]).await;
    imap.mailbox().set_uidvalidity(2);

    sync_one(&imap, &s, &events, s.inbox).await;
    sync_one(&imap, &s, &events, s.folder("Archive")).await;

    assert_eq!(counts(&imap, &["INBOX", "Archive"]).await, before);
    assert_eq!(before, [3, 1]);
    assert!(deleted(&server_flags(&imap, "INBOX", 1).await));
    assert_eq!(s.visible_uids(s.inbox), [2, 3]);
    assert_eq!(s.visible_uids(s.folder("Archive")).len(), 1);
    assert_eq!(s.store.count_pending_ops(s.account).expect("count"), 0);
    assert!(events.all().contains(&CoreEvent::ActionFailed {
        account_id: s.account,
        action: ActionKind::Move,
        message_ids: vec![id],
        reason: SyncErrorKind::FolderResetUnfinished,
    }));
}

#[tokio::test]
#[ignore = "#1564: the fake makes up an ENVELOPE Message-ID its HEADER search cannot find, so the op completes silently"]
async fn a_copied_move_without_a_message_id_shows_in_both_folders() {
    // #1436: step 1, the source was never flagged. Pinned on purpose: the
    // message is listed in both folders, and the report says the move
    // didn't finish.
    let imap = fake(&[Quirk::NoMove], &[]).await;
    let s = setup(&imap, Store::open_in_memory().expect("store")).await;
    let events = Events::default();
    let id = half_done(&imap, &s, &events, Action::Archive, 1).await;
    let before = counts(&imap, &["INBOX", "Archive"]).await;
    imap.mailbox().set_uidvalidity(2);

    sync_one(&imap, &s, &events, s.inbox).await;
    sync_one(&imap, &s, &events, s.folder("Archive")).await;

    assert_eq!(counts(&imap, &["INBOX", "Archive"]).await, before);
    assert_eq!(before, [3, 1]);
    assert!(!deleted(&server_flags(&imap, "INBOX", 1).await));
    assert_eq!(s.visible_uids(s.inbox), [1, 2, 3]);
    assert_eq!(s.visible_uids(s.folder("Archive")).len(), 1);
    assert_eq!(s.store.count_pending_ops(s.account).expect("count"), 0);
    assert!(events.all().contains(&CoreEvent::ActionFailed {
        account_id: s.account,
        action: ActionKind::Move,
        message_ids: vec![id],
        reason: SyncErrorKind::FolderResetUnfinished,
    }));
}

#[tokio::test]
async fn a_flagged_delete_with_two_matches_stays_flagged_and_is_reported() {
    // #1436: no Trash, so Delete removes for good; step 2, two flagged
    // copies after the renumber. Both stay flagged, nothing is expunged.
    let imap = FakeImap::builder()
        .user(USER, PASSWORD)
        .folder("INBOX", [1, 1, 2].into_iter().map(with_id).collect())
        .quirk(Quirk::NoMove)
        .start()
        .await
        .expect("fake imap starts");
    let s = setup(&imap, Store::open_in_memory().expect("store")).await;
    let events = Events::default();
    let id = half_done(&imap, &s, &events, Action::Delete, 2).await;
    let ops = s.store.pending_ops(s.account).expect("ops");
    assert_eq!(ops[0].kind, mailcrane_store::OpKind::Expunge);
    imap.mailbox().add_flag("INBOX", 2, "\\Deleted").await;
    imap.mailbox().set_uidvalidity(2);

    sync_one(&imap, &s, &events, s.inbox).await;

    assert_eq!(
        server_uids(&imap, "INBOX").await,
        [1, 2, 3],
        "nothing expunged"
    );
    assert!(deleted(&server_flags(&imap, "INBOX", 1).await));
    assert!(deleted(&server_flags(&imap, "INBOX", 2).await));
    assert_eq!(s.visible_uids(s.inbox), [3]);
    assert_eq!(s.store.count_pending_ops(s.account).expect("count"), 0);
    assert!(events.all().contains(&CoreEvent::ActionFailed {
        account_id: s.account,
        action: ActionKind::Delete,
        message_ids: vec![id],
        reason: SyncErrorKind::FolderResetUnfinished,
    }));
}

/// #1447: Archive and Mark read in a folder deleted on the server since. The
/// replay's SELECTs are refused: each action is undone with `NotFound`, and
/// one new folder list drops the folder (the store then matches the
/// server's LIST), with nothing left queued.
#[tokio::test]
async fn action_in_a_deleted_folder_fails_with_not_found_and_drops_the_folder() {
    let imap = FakeImap::builder()
        .user(USER, PASSWORD)
        .folder("INBOX", (1..=3).map(raw).collect())
        .folder("Archive", Vec::new())
        .folder("Work", (1..=2).map(raw).collect())
        .special_use("Archive", "\\Archive")
        .start()
        .await
        .expect("fake imap starts");
    let s = setup(&imap, Store::open_in_memory().expect("store")).await;
    let work = s.folder("Work");
    {
        let mut session = connect(&imap).await;
        let listener = Events::default();
        let mut syncer = FolderSyncer::new(
            &s.store,
            &mut session,
            &listener,
            s.account,
            SyncConfig::default(),
        );
        syncer.sync_folder(work).await.expect("sync");
        session.logout().await;
    }
    let ids: Vec<MessageId> = s
        .store
        .list_messages(work, 100, 0)
        .expect("list")
        .iter()
        .map(|m| m.id)
        .collect();
    assert_eq!(ids.len(), 2);
    let events = Events::default();
    for (id, action) in ids.iter().zip([Action::Archive, Action::MarkRead]) {
        apply_action(&s.store, &[*id], action, NOW, &events)
            .expect("applies")
            .expect("something to do");
    }
    imap.mailbox().delete_folder("Work").await;

    let report = replay_now(&imap, &s, &events, NOW).await;
    assert_eq!(report.failed, 2);
    let all = events.all();
    let failed: Vec<&CoreEvent> = all
        .iter()
        .filter(|e| matches!(e, CoreEvent::ActionFailed { .. }))
        .collect();
    assert_eq!(
        failed,
        [
            &CoreEvent::ActionFailed {
                account_id: s.account,
                action: ActionKind::Move,
                message_ids: vec![ids[0]],
                reason: SyncErrorKind::NotFound,
            },
            &CoreEvent::ActionFailed {
                account_id: s.account,
                action: ActionKind::MarkRead,
                message_ids: vec![ids[1]],
                reason: SyncErrorKind::NotFound,
            },
        ]
    );
    let mut stored: Vec<String> = s
        .store
        .list_folders(s.account)
        .expect("folders")
        .into_iter()
        .map(|f| f.details.remote_name)
        .collect();
    stored.sort();
    let mut listed = imap.mailbox().folder_names().await;
    listed.sort();
    assert_eq!(stored, listed);
    assert!(!stored.contains(&"Work".to_owned()));
    let changed = all
        .iter()
        .filter(|e| **e == CoreEvent::FolderChanged { folder_id: work })
        .count();
    assert_eq!(changed, 1);
    assert_eq!(s.store.count_pending_ops(s.account).expect("count"), 0);
}

/// #1447 review: a `NO` that doesn't mean the folder is gone. The SELECT of
/// a folder the server still lists is refused, or a STORE in it is (over
/// quota, read-only): the action is undone with `Protocol`, not `NotFound`,
/// and the folder stays.
#[tokio::test]
async fn a_refusal_in_a_listed_folder_is_not_a_folder_gone() {
    for text in ["SELECT", "UID STORE"] {
        let imap = FakeImap::builder()
            .user(USER, PASSWORD)
            .folder("INBOX", (1..=3).map(raw).collect())
            .folder("Work", (1..=2).map(raw).collect())
            .start()
            .await
            .expect("fake imap starts");
        let s = setup(&imap, Store::open_in_memory().expect("store")).await;
        let work = s.folder("Work");
        let setup_events = Events::default();
        sync_one(&imap, &s, &setup_events, work).await;
        let id = s.store.list_messages(work, 1, 0).expect("list")[0].id;
        let events = Events::default();
        apply_action(&s.store, &[id], Action::MarkRead, NOW, &events)
            .expect("applies")
            .expect("something to do");
        let refusing = FakeImap::builder()
            .mailbox(imap.mailbox().clone())
            .user(USER, PASSWORD)
            .fault(Fault::RefuseCommand {
                folder: None,
                text: text.into(),
            })
            .start()
            .await
            .expect("fake imap starts");

        let report = replay_now(&refusing, &s, &events, NOW).await;
        assert_eq!(report.failed, 1, "{text}");
        let all = events.all();
        let failed: Vec<&CoreEvent> = all
            .iter()
            .filter(|e| matches!(e, CoreEvent::ActionFailed { .. }))
            .collect();
        assert_eq!(
            failed,
            [&CoreEvent::ActionFailed {
                account_id: s.account,
                action: ActionKind::MarkRead,
                message_ids: vec![id],
                reason: SyncErrorKind::Protocol,
            }],
            "{text}"
        );
        assert!(s.store.get_folder(work).expect("read").is_some(), "{text}");
        assert!(
            !all.contains(&CoreEvent::FolderChanged { folder_id: work }),
            "{text}"
        );
    }
}

/// `$MDNSent` (#264, RFC 3503 §2) reaches the server, or, where the server
/// can't store it for good (no `\*`, RFC 9051 §7.1), is kept on this device
/// through a sync; nothing is announced, as for a colour.
#[tokio::test]
async fn mdn_sent_reaches_the_server_or_is_kept_here() {
    for quirks in [vec![], vec![Quirk::NoCustomKeywords]] {
        let keeps = quirks.is_empty();
        let mut builder = FakeImap::builder()
            .user(USER, PASSWORD)
            .folder("INBOX", vec![with_id(1)]);
        for quirk in &quirks {
            builder = builder.quirk(*quirk);
        }
        let imap = builder.start().await.expect("fake imap");
        let s = setup(&imap, Store::open_in_memory().expect("store")).await;
        let events = Events::default();
        let m = mailcrane_store::OpMessage {
            message_id: s.message(1),
            uid: 1,
        };
        assert!(s
            .store
            .answer_read_receipt(s.account, s.inbox, m, None, NOW)
            .expect("answer"));
        assert_eq!(replay_now(&imap, &s, &events, NOW + 3600).await.done, 1);
        assert!(s.store.pending_ops(s.account).expect("ops").is_empty());
        assert_eq!(
            server_flags(&imap, "INBOX", 1)
                .await
                .iter()
                .any(|f| f.eq_ignore_ascii_case("$MDNSent")),
            keeps,
            "{quirks:?}"
        );
        sync_one(&imap, &s, &events, s.inbox).await;
        let h = s
            .store
            .get_message_header(m.message_id)
            .expect("read")
            .expect("there");
        assert!(
            [h.details.keywords_json, h.local_keywords_json]
                .iter()
                .any(|k| k.to_ascii_lowercase().contains("$mdnsent")),
            "marked after a sync: {quirks:?}"
        );
        assert!(!events
            .all()
            .iter()
            .any(|e| matches!(e, CoreEvent::ColourFlagsLocalOnly { .. })));
    }
}
