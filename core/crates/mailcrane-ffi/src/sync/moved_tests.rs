//! After a move reaches the server, its destination is synced (#1448): the
//! moved messages count, list and are found by search there without the
//! folder being opened (#1456), and keep their downloaded body (#1457).
//! Against the testkit's fake IMAP server; never a real mailbox.

use super::prefetch_tests::{imap_engine_with, runtime_for_fakes};
use super::tests::Collect;
use super::*;
use crate::actions::MessageAction;
use crate::folders::list_folders;
use crate::search::{search_all_accounts, search_messages};
use mailcrane_store::{NewAccount, NewFolder};
use mailcrane_testkit::fault::Fault;
use mailcrane_testkit::FakeImap;

/// The engine clock (#1389): whole seconds, after any real wall time.
const T0: i64 = 4_102_444_800_000;

/// The message the user moves: its subject has an accent, the query hasn't.
const CAFE: &[u8] = b"Message-ID: <cafe@example.org>\r\nFrom: Bob <bob@example.org>\r\n\
Date: Mon, 1 Jan 2024 10:00:00 +0000\r\nSubject: =?UTF-8?Q?Caf=C3=A9_test?=\r\n\r\n\
The zebrafinch body\r\n";

fn plain(n: u32) -> Vec<u8> {
    format!(
        "Message-ID: <m{n}@example.org>\r\nFrom: Bob <bob@example.org>\r\n\
         Date: Mon, 1 Jan 2024 10:0{n}:00 +0000\r\nSubject: Message {n}\r\n\r\nBody {n}\r\n"
    )
    .into_bytes()
}

struct Moved {
    runtime: tokio::runtime::Runtime,
    imap: FakeImap,
    _dir: tempfile::TempDir,
    engine: Arc<SyncEngine>,
    events: Arc<Collect>,
    path: String,
    account: AccountId,
    inbox: FolderId,
    /// `QA46box`: never opened unless a test syncs it.
    dest: FolderId,
    /// Last, so the store stays this test's until the engine is gone (#1927).
    _lease: crate::secrets::SecretStoreLease,
}

impl Moved {
    /// INBOX holds the Café message (UID 1) and two more, all unread;
    /// `QA46box` is empty on the server and never synced here; `Other`
    /// holds one message.
    fn start(faults: Vec<Fault>) -> Self {
        let runtime = runtime_for_fakes();
        let imap = runtime.block_on(async {
            let mut b = FakeImap::builder()
                .user("alice@example.org", "pw")
                .folder("INBOX", vec![CAFE.to_vec(), plain(2), plain(3)])
                .folder("QA46box", Vec::new())
                .folder("Other", vec![plain(4)]);
            for f in faults {
                b = b.fault(f);
            }
            b.start().await.expect("fake imap")
        });
        let dir = tempfile::tempdir().expect("tempdir");
        let events = Arc::new(Collect::default());
        let (lease, engine, path, inbox) = imap_engine_with(&dir, &imap, events.clone());
        engine.set_clock_ms(Some(T0));
        assert_eq!(engine.sync_folder(inbox.0), Ok(3));
        let store = Store::open(&path).expect("store");
        let account = store
            .get_folder(inbox)
            .expect("read")
            .expect("folder")
            .details
            .account_id;
        drop(store);
        engine.refresh_folders(account.0).expect("folders");
        let mut moved = Self {
            runtime,
            imap,
            _dir: dir,
            engine,
            events,
            path,
            account,
            inbox,
            dest: FolderId(0),
            _lease: lease,
        };
        moved.dest = moved.folder("QA46box");
        moved
    }

    fn store(&self) -> Store {
        Store::open(&self.path).expect("store")
    }

    fn folder(&self, name: &str) -> FolderId {
        self.store()
            .list_folders(self.account)
            .expect("folders")
            .into_iter()
            .find(|f| f.details.remote_name == name)
            .map(|f| f.id)
            .expect("folder")
    }

    /// The stored Inbox rows, newest first.
    fn inbox_ids(&self) -> Vec<i64> {
        self.store()
            .list_messages(self.inbox, 10, 0)
            .expect("list")
            .iter()
            .map(|m| m.id.0)
            .collect()
    }

    /// The Café message's Inbox row.
    fn cafe(&self) -> i64 {
        self.store()
            .list_messages(self.inbox, 10, 0)
            .expect("list")
            .into_iter()
            .find(|m| m.details.uid == 1)
            .map(|m| m.id.0)
            .expect("the Café message")
    }

    fn move_now(&self, ids: Vec<i64>, to: FolderId) {
        self.engine
            .apply_action(ids, MessageAction::Move { folder_id: to.0 })
            .expect("applies")
            .expect("queued");
    }

    fn search(
        &self,
        folder: Option<FolderId>,
        query: &str,
    ) -> Vec<crate::messages::MessageSummary> {
        search_messages(
            self.path.clone(),
            self.account.0,
            folder.map(|f| f.0),
            query.into(),
            50,
            0,
        )
        .expect("search")
    }

    /// The server's own messages in `folder`.
    fn on_server(&self, folder: &str) -> Vec<mailcrane_testkit::mailbox::Message> {
        self.runtime.block_on(self.imap.mailbox().messages(folder))
    }

    fn unread(&self, folder: FolderId) -> u32 {
        list_folders(self.path.clone(), self.account.0)
            .expect("folders")
            .into_iter()
            .find(|f| f.id == folder.0)
            .map(|f| f.unread_count)
            .expect("listed")
    }

    fn told(&self, folder: FolderId) -> bool {
        self.events.0.lock().expect("lock").iter().any(
            |e| matches!(e, CoreEvent::MessagesChanged { folder_id } if *folder_id == folder.0),
        )
    }

    fn forget_events(&self) {
        self.events.0.lock().expect("lock").clear();
    }
}

/// #1448: the drawer count shows a queued move at once, and the replay's
/// sync of the destination keeps it, from the destination's own rows.
#[test]
fn replay_syncs_the_destination_of_a_move() {
    let m = Moved::start(Vec::new());
    assert_eq!(m.unread(m.dest), 0);
    m.move_now(m.inbox_ids(), m.dest);
    assert_eq!(m.unread(m.dest), 3, "counted while queued");
    assert_eq!(m.unread(m.inbox), 0);
    m.forget_events();

    assert_eq!(m.engine.replay_actions(m.account.0), Ok(0));
    let unseen = m
        .on_server("QA46box")
        .iter()
        .filter(|msg| !msg.flags.iter().any(|f| f == "\\Seen"))
        .count();
    assert_eq!(unseen, 3, "the server's own count");
    assert_eq!(m.store().list_uids(m.dest).expect("uids").len(), 3);
    assert_eq!(m.unread(m.dest), 3, "from the stored rows");
    assert!(m.told(m.dest));
}

/// #1456: found in the never-opened destination after the replay, by every
/// way search reaches it.
#[test]
fn search_finds_a_message_moved_into_an_unopened_folder() {
    let m = Moved::start(Vec::new());
    let before = m.search(None, "cafe");
    assert_eq!(before.len(), 1);
    assert_eq!(before[0].folder_id, m.inbox.0);
    let thread = m
        .store()
        .get_message_header(MessageId(m.cafe()))
        .expect("read")
        .and_then(|h| h.details.thread_id)
        .expect("threaded")
        .0;
    m.move_now(vec![m.cafe()], m.dest);
    assert_eq!(m.engine.replay_actions(m.account.0), Ok(0));
    assert_eq!(m.on_server("QA46box").len(), 1);

    let found = m.search(None, "cafe");
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].folder_id, m.dest.0);
    let row = m
        .store()
        .get_message_header(MessageId(found[0].id))
        .expect("read")
        .expect("row");
    assert_eq!(
        row.details.message_id_header.as_deref(),
        Some("cafe@example.org")
    );
    let in_dest = m.search(Some(m.dest), "cafe");
    assert_eq!(in_dest.len(), 1);
    assert_eq!(in_dest[0].id, found[0].id);
    let by_name = m.search(None, "in:QA46box cafe");
    assert_eq!(by_name.len(), 1);
    assert_eq!(by_name[0].id, found[0].id);
    let unified = search_all_accounts(m.path.clone(), "cafe".into(), 50, 0).expect("search");
    assert_eq!(unified.len(), 1);
    assert_eq!(unified[0].account_id, m.account.0);
    assert_eq!(unified[0].folder_id, m.dest.0);
    // The conversation that showed it from the Inbox still lists it, in D.
    let thread = crate::threads::list_thread_messages(m.path.clone(), thread, None, Vec::new())
        .expect("thread")
        .messages;
    assert!(thread.iter().any(|t| t.id == found[0].id), "{thread:?}");
}

/// #1456: a destination that was synced before holds other messages; the
/// moved one is found there after the replay, with no new visit.
#[test]
fn search_finds_a_message_moved_into_a_synced_folder() {
    let m = Moved::start(Vec::new());
    let other = m.folder("Other");
    assert_eq!(m.engine.sync_folder(other.0), Ok(1));
    m.move_now(vec![m.cafe()], other);
    assert_eq!(m.engine.replay_actions(m.account.0), Ok(0));
    let found = m.search(None, "cafe");
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].folder_id, other.0);
    assert_eq!(m.store().list_uids(other).expect("uids").len(), 2);
}

/// #1456, decided there: inside the Undo hold, search finds no row for the
/// queued move, and that's no error.
#[test]
fn search_before_the_replay_finds_nothing() {
    let m = Moved::start(Vec::new());
    m.engine
        .apply_undoable_action(
            vec![m.cafe()],
            MessageAction::Move {
                folder_id: m.dest.0,
            },
        )
        .expect("applies")
        .expect("queued");
    assert_eq!(m.engine.replay_actions(m.account.0), Ok(1), "held");
    assert!(m.search(None, "cafe").is_empty());
    assert!(m.search(Some(m.dest), "cafe").is_empty());
    assert_eq!(m.unread(m.dest), 1, "counted while queued");

    m.engine
        .set_clock_ms(Some(T0 + mailcrane_core::actions::UNDO_HOLD_MS + 1_000));
    assert_eq!(m.engine.replay_actions(m.account.0), Ok(0));
    assert_eq!(m.search(None, "cafe").len(), 1);
}

/// #1448, #1456: the destination's sync fails (the connection drops once
/// the folder is selected). The replay still returns normally with the move
/// done, and the next sync of the folder makes the message searchable.
#[test]
fn search_after_a_failed_destination_sync() {
    let m = Moved::start(vec![Fault::DropAfterCommandOnce("SELECT QA46box".into())]);
    m.move_now(vec![m.cafe()], m.dest);
    assert_eq!(m.engine.replay_actions(m.account.0), Ok(0));
    assert_eq!(m.on_server("QA46box").len(), 1, "the move was done");
    assert!(m.store().pending_ops(m.account).expect("ops").is_empty());
    assert!(m.search(None, "cafe").is_empty());
    // #1448 review: the folder is still owed its sync, kept in the store, so
    // the next replay syncs it with no move queued.
    assert_eq!(
        m.store().moved_into_unsynced(m.account).expect("owed"),
        [m.dest]
    );
    assert_eq!(m.engine.replay_actions(m.account.0), Ok(0));
    assert_eq!(m.search(None, "cafe").len(), 1);
    assert!(m
        .store()
        .moved_into_unsynced(m.account)
        .expect("owed")
        .is_empty());
}

/// #1457: a body downloaded before the move is the destination row's body,
/// with no download there: the destination refuses one.
#[test]
fn moved_message_keeps_its_body() {
    let m = Moved::start(vec![Fault::RefuseCommand {
        folder: Some("QA46box".into()),
        text: "UID BODY.PEEK[])".into(),
    }]);
    let cafe = m.cafe();
    assert_eq!(m.engine.fetch_body(cafe), Ok(()));
    m.move_now(vec![cafe], m.dest);
    assert_eq!(m.engine.replay_actions(m.account.0), Ok(0));

    let store = m.store();
    let row = store
        .list_messages(m.dest, 10, 0)
        .expect("list")
        .pop()
        .expect("the moved row");
    assert_eq!(row.body_state, mailcrane_store::BodyState::Fetched);
    let server = m.on_server("QA46box");
    assert_eq!(
        store.get_body(row.id).expect("body").as_deref(),
        Some(server[0].raw.as_slice()),
        "the server's own bytes"
    );
    drop(store);
    assert_eq!(m.engine.fetch_body(row.id.0), Ok(()), "opens offline");
    assert_eq!(m.search(None, "zebrafinch").len(), 1, "body search too");
}

/// #1456 (#289): a local account's move keeps the message, in the
/// destination, and search finds it there.
#[test]
fn search_finds_a_message_moved_in_a_local_account() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("local.db").to_string_lossy().into_owned();
    let store = Store::open(&path).expect("store");
    let account = store
        .insert_local_account(&NewAccount {
            display_name: "Fixtures".into(),
            email: "fixtures@example.org".into(),
            imap_host: "localhost".into(),
            imap_port: 1,
            imap_security: Security::Tls,
            smtp_host: "localhost".into(),
            smtp_port: 587,
            smtp_security: Security::Starttls,
            username: "fixtures@example.org".into(),
        })
        .expect("account");
    let folder = |name: &str| NewFolder {
        account_id: account,
        remote_name: name.into(),
        display_name: name.into(),
        delimiter: Some("/".into()),
        role: None,
        uidvalidity: Some(1),
        uidnext: Some(2),
        highestmodseq: None,
        is_subscribed: true,
        selectable: true,
        virtual_role: None,
    };
    let inbox = store.upsert_folder(&folder("INBOX")).expect("inbox");
    let dest = store.upsert_folder(&folder("QA46box")).expect("dest");
    let message = store
        .upsert_message_header(&mailcrane_store::NewMessageHeader {
            folder_id: inbox,
            uid: 1,
            message_id_header: Some("<cafe@example.org>".into()),
            in_reply_to: None,
            references_json: "[]".into(),
            thread_id: None,
            subject: "Café test".into(),
            from_name: None,
            from_addr: Some("bob@example.org".into()),
            to_json: "[]".into(),
            cc_json: "[]".into(),
            date: 1_790_000_000,
            internal_date: 1_790_000_000,
            size: 10,
            flags: mailcrane_store::Flags::default(),
            keywords_json: "[]".into(),
            has_attachments: false,
            snippet: String::new(),
            attachment_names: None,
        })
        .expect("message");
    drop(store);
    let events = Arc::new(Collect::default());
    let engine = SyncEngine::new(path.clone(), events.clone());

    engine
        .apply_action(vec![message.0], MessageAction::Move { folder_id: dest.0 })
        .expect("applies")
        .expect("queued");
    assert_eq!(engine.replay_actions(account.0), Ok(0));
    let found =
        search_messages(path.clone(), account.0, None, "cafe".into(), 50, 0).expect("search");
    assert_eq!(found.len(), 1, "the message is kept");
    assert_eq!(found[0].folder_id, dest.0);
    let store = Store::open(&path).expect("store");
    assert_eq!(store.list_messages(dest, 10, 0).expect("list").len(), 1);
    assert!(store.list_messages(inbox, 10, 0).expect("list").is_empty());
    assert!(store.pending_ops(account).expect("ops").is_empty());
    assert!(events
        .0
        .lock()
        .expect("lock")
        .iter()
        .any(|e| matches!(e, CoreEvent::MessagesChanged { folder_id } if *folder_id == dest.0)));
}
