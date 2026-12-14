//! #1930: mail a sync stored before a later step failed still joins its
//! conversations, and the folder's `MessagesChanged` comes once it has, as in
//! `mailcrane-core`'s live sync.

use super::prefetch_tests::{imap_engine_with, raws, runtime_for_fakes};
use super::*;
use crate::secrets::share_for_test;
use mailcrane_store::{FolderId, NewAccount};
use mailcrane_testkit::{FakeEmail, FakeImap, FakeJmap, Fault};

/// Records, at each `MessagesChanged` for the watched folder, how many of
/// the folder's stored messages had a conversation then.
struct ThreadedAtAnnounce {
    path: String,
    folder: Mutex<Option<i64>>,
    seen: Mutex<Vec<usize>>,
}

impl ThreadedAtAnnounce {
    fn new(path: &str) -> Arc<Self> {
        Arc::new(Self {
            path: path.to_owned(),
            folder: Mutex::new(None),
            seen: Mutex::new(Vec::new()),
        })
    }

    fn watch(&self, folder: FolderId) {
        *self.folder.lock().expect("lock") = Some(folder.0);
        self.seen.lock().expect("lock").clear();
    }

    fn seen(&self) -> Vec<usize> {
        self.seen.lock().expect("lock").clone()
    }
}

impl CoreEventListener for ThreadedAtAnnounce {
    fn on_event(&self, event: CoreEvent) {
        let CoreEvent::MessagesChanged { folder_id } = event else {
            return;
        };
        if *self.folder.lock().expect("lock") != Some(folder_id) {
            return;
        }
        let threaded = threaded(&self.path, FolderId(folder_id));
        self.seen.lock().expect("lock").push(threaded);
    }
}

/// How many of `folder`'s stored messages have a conversation.
fn threaded(path: &str, folder: FolderId) -> usize {
    Store::open(path)
        .expect("store")
        .list_messages(folder, 1000, 0)
        .expect("list")
        .iter()
        .filter(|m| m.details.thread_id.is_some())
        .count()
}

fn subjects_listed(path: &str, folder: FolderId) -> Vec<String> {
    Store::open(path)
        .expect("store")
        .list_threads(folder, 0, 100)
        .expect("threads")
        .into_iter()
        .map(|t| t.subject)
        .collect()
}

fn email(id: &str, mailbox: &str, at: &str) -> FakeEmail {
    FakeEmail {
        id: id.into(),
        mailbox_id: mailbox.into(),
        received_at: at.into(),
        subject: format!("Subject {id}"),
        from: "bob@example.net".into(),
        seen: false,
        raw: format!("From: bob@example.net\r\nSubject: Subject {id}\r\n\r\nBody {id}\r\n"),
    }
}

/// The JMAP case: a sync of a Trash listed for a catch-up first stores the
/// Inbox's new mail (`Email/changes`), then its catch-up's `Email/query` is
/// refused (`forbidden`), which fails the sync. The new mail is threaded
/// anyway, and the Inbox's `MessagesChanged` comes once it is.
#[test]
fn a_failed_catch_up_still_threads_new_mail() {
    let runtime = runtime_for_fakes();
    let server = runtime.block_on(async {
        // Mail in the Inbox, so its first sync keeps an Email state.
        FakeJmap::builder()
            .user("ana@example.org", "pw")
            .email(email("i0", "mb-inbox", "2026-11-20T00:00:00Z"))
            .start()
            .await
            .expect("fake jmap")
    });
    let dir = tempfile::tempdir().expect("dir");
    let path = dir.path().join("catch-up-outage.db");
    let path_text = path.to_string_lossy().into_owned();
    let store = Store::open(&path).expect("store");
    let account = store
        .insert_jmap_account(
            &NewAccount {
                display_name: "Ana".into(),
                email: "ana@example.org".into(),
                imap_host: String::new(),
                imap_port: 0,
                imap_security: Security::Tls,
                smtp_host: String::new(),
                smtp_port: 0,
                smtp_security: Security::Tls,
                username: "ana@example.org".into(),
            },
            &server.base_url(),
        )
        .expect("account");
    drop(store);
    let _lease = share_for_test();
    let listener = ThreadedAtAnnounce::new(&path_text);
    let engine = SyncEngine::new(path_text.clone(), listener.clone());
    *engine.extra_root_cert.lock().expect("lock") = Some(server.root_cert_der().to_vec());

    // As `listed_trash` in mailcrane-core's jmap_sync tests: a Trash synced
    // empty while the account had no Email state, then listed for a
    // catch-up by the Inbox's first sync (#1912).
    server.refuse_empty_get();
    let inbox = FolderId(
        engine
            .refresh_folders(account.0)
            .expect("folders")
            .expect("an inbox"),
    );
    let trash = Store::open(&path)
        .expect("store")
        .jmap_mailboxes(account)
        .expect("mailboxes")
        .into_iter()
        .find(|(_, m)| m == "mb-trash")
        .map(|(f, _)| f)
        .expect("trash");
    assert_eq!(engine.sync_folder(trash.0), Ok(0));
    server.deliver(email("t1", "mb-trash", "2026-11-26T00:00:00Z"));
    assert_eq!(engine.sync_folder(inbox.0), Ok(1));
    let catch_up = Store::open(&path)
        .expect("store")
        .jmap_state(account, "mailcrane:catch-up")
        .expect("state")
        .unwrap_or_default();
    assert!(
        catch_up
            .split(' ')
            .any(|e| e.split(':').next() == Some(trash.0.to_string().as_str())),
        "trash listed: {catch_up:?}"
    );

    server.deliver(email("n1", "mb-inbox", "2026-11-27T00:00:00Z"));
    server.fail_method_with("Email/query", "forbidden");
    listener.watch(inbox);
    assert!(engine.sync_folder(trash.0).is_err(), "the catch-up fails");

    let inbox_rows = Store::open(&path)
        .expect("store")
        .list_messages(inbox, 10, 0)
        .expect("list");
    assert_eq!(inbox_rows.len(), 2, "n1 stored");
    assert!(
        inbox_rows.iter().all(|m| m.details.thread_id.is_some()),
        "threaded"
    );
    assert_eq!(
        subjects_listed(&path_text, inbox),
        ["Subject n1", "Subject i0"]
    );
    let seen = listener.seen();
    assert_eq!(seen.last(), Some(&2), "announced once threaded: {seen:?}");
}

/// The IMAP case: the first of two header batches is stored, then the
/// connection drops on the second, which fails the sync. The stored headers
/// are threaded anyway, and the Inbox's last `MessagesChanged` comes once
/// they are.
#[test]
fn a_failed_imap_sync_still_threads_stored_headers() {
    let runtime = runtime_for_fakes();
    // 60 messages: the newest 50 (UIDs 60 down to 11) are the first batch,
    // UIDs 10 down to 1 the second (`InitialSyncConfig::batch_size`).
    let imap = runtime.block_on(async {
        FakeImap::builder()
            .user("alice@example.org", "pw")
            .folder("INBOX", raws(60))
            .fault(Fault::DropAfterCommandOnce("FETCH 10,9,8".into()))
            .start()
            .await
            .expect("fake imap")
    });
    let dir = tempfile::tempdir().expect("dir");
    let path = dir.path().join("p.db").to_string_lossy().into_owned();
    let listener = ThreadedAtAnnounce::new(&path);
    let (_lease, engine, db, inbox) = imap_engine_with(&dir, &imap, listener.clone());
    assert_eq!(db, path);
    listener.watch(inbox);
    // A rule on new inbox mail (#1930 self-review): it runs before the
    // stored headers are shown, although the sync failed.
    crate::rules::save_rule(
        path.clone(),
        None,
        crate::rules::RuleInput {
            account_id: None,
            name: "Read 60".into(),
            enabled: true,
            match_all: true,
            stop_processing: false,
            conditions: vec![crate::rules::RuleConditionInfo::Subject {
                text: "Message 60".into(),
            }],
            actions: vec![crate::rules::RuleActionInfo::MarkRead],
        },
    )
    .expect("rule");

    assert!(
        engine.sync_folder(inbox.0).is_err(),
        "the second batch drops"
    );

    let rows = Store::open(&path)
        .expect("store")
        .list_messages(inbox, 1000, 0)
        .expect("list");
    assert_eq!(rows.len(), 50, "the first batch is kept");
    let read: Vec<_> = rows
        .iter()
        .filter(|m| m.details.flags.seen)
        .map(|m| m.details.subject.as_str())
        .collect();
    assert_eq!(read, ["Message 60"], "the rule ran");
    assert_eq!(threaded(&path, inbox), 50, "all threaded");
    assert_eq!(subjects_listed(&path, inbox).len(), 50);
    let seen = listener.seen();
    assert_eq!(seen.last(), Some(&50), "announced once threaded: {seen:?}");
}
