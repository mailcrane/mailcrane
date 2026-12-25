//! Saving sent messages to the Sent folder (M2-07), against the testkit's
//! fake SMTP and IMAP servers. Never a real mailbox.

// Lets clippy's test allowances (clippy.toml) cover the helpers too.
#![cfg(test)]

use mailcrane_core::compose::{ComposeDraft, SendOptions};
use mailcrane_core::events::{CoreEvent, EventListener};
use mailcrane_core::outbox::*;
use mailcrane_core::secrets::{Secret, SecretKey, SecretStore};
use mailcrane_core::sync::SyncConfig;
use mailcrane_imap::{save_folders, ImapConfig, ImapSecurity};
use mailcrane_store::{
    AccountId, FolderId, FolderRole, NewAccount, SaveSentCopy, Security, SentCopy, Store,
};
use mailcrane_testkit::{FakeImap, FakeSmtp, Fault, MemorySecretStore, Quirk};
use std::sync::Mutex;
use std::time::Duration;

/// Only a hang guard: a busy machine (a Gradle build, disk or memory
/// pressure) can stall the fake servers for seconds, and a short limit
/// would fail the test for that alone (#409, as in #362).
const HANG_GUARD: Duration = Duration::from_secs(60);

const NOW: i64 = 1_800_000_000;
const USER: &str = "ann@example.org";
const PASSWORD: &str = "s3cret-value";

struct Setup {
    smtp: FakeSmtp,
    imap: FakeImap,
    store: Store,
    secrets: MemorySecretStore,
    account: AccountId,
}

async fn setup(imap: FakeImap) -> Setup {
    let smtp = FakeSmtp::builder().start().await.expect("fake smtp");
    setup_with(imap, smtp).await
}

async fn setup_with(imap: FakeImap, smtp: FakeSmtp) -> Setup {
    setup_in(imap, smtp, Store::open_in_memory().expect("store")).await
}

async fn setup_in(imap: FakeImap, smtp: FakeSmtp, store: Store) -> Setup {
    let account = store
        .insert_account(&NewAccount {
            display_name: "Ann".into(),
            email: USER.into(),
            imap_host: "localhost".into(),
            imap_port: imap.addr().port(),
            imap_security: Security::Tls,
            smtp_host: "localhost".into(),
            smtp_port: smtp.addr().port(),
            smtp_security: Security::Tls,
            username: USER.into(),
        })
        .expect("account");
    let secrets = MemorySecretStore::new();
    secrets
        .put(
            &SecretKey::account_password(account.0),
            &Secret::from_string(PASSWORD.into()),
        )
        .expect("password");
    let s = Setup {
        smtp,
        imap,
        store,
        secrets,
        account,
    };
    let mut session = connect(&s.imap).await;
    let listed = session.list_folders().await.expect("list");
    save_folders(&s.store, s.account, &listed).expect("save");
    session.logout().await;
    s
}

fn imap_builder() -> mailcrane_testkit::FakeImapBuilder {
    FakeImap::builder()
        .user(USER, PASSWORD)
        .folder("INBOX", vec![])
}

async fn with_sent() -> FakeImap {
    imap_builder()
        .folder("Sent", vec![])
        .special_use("Sent", "\\Sent")
        .start()
        .await
        .expect("imap")
}

async fn connect(imap: &FakeImap) -> mailcrane_imap::Session {
    let mut config = ImapConfig::new("localhost", imap.addr().port(), ImapSecurity::ImplicitTls)
        .with_extra_root_cert(imap.root_cert_der().to_vec());
    config.command_timeout = HANG_GUARD;
    mailcrane_imap::Session::connect(&config, USER, &mailcrane_imap::Secret::new(PASSWORD))
        .await
        .expect("connects")
}

async fn send_one_message(s: &Setup) -> mailcrane_store::OutboxId {
    let draft = ComposeDraft {
        security: Default::default(),
        priority: Default::default(),
        request_read_receipt: false,
        keep_photo_details: false,
        account_id: s.account,
        to: vec!["bob@example.net".into()],
        cc: vec![],
        bcc: vec!["carol@example.com".into()],
        subject: "Sent copy".into(),
        body_text: "Hello".into(),
        in_reply_to: None,
        references: vec![],
        attachments: Vec::new(),
        forward_attachments_of: None,
        forward_excluded: Vec::new(),
        rich: None,
        identity: None,
    };
    let id = enqueue(&s.store, &draft, 0, NOW).expect("queued");
    let options = SendOptions {
        timeout: HANG_GUARD,
        extra_root_certs: vec![s.smtp.root_cert_der().to_vec()],
    };
    let report = send_due(&s.store, &s.secrets, s.account, &options, NOW)
        .await
        .expect("send");
    assert_eq!(report.sent, 1);
    id
}

async fn save(s: &Setup, imap: &FakeImap, now: i64) -> SaveReport {
    save_with(s, imap, now, &Recorder::default()).await
}

async fn save_with(s: &Setup, imap: &FakeImap, now: i64, listener: &Recorder) -> SaveReport {
    let mut session = connect(imap).await;
    let report = save_sent_copies(
        &s.store,
        &mut session,
        listener,
        s.account,
        now,
        SyncConfig::default(),
    )
    .await
    .expect("save");
    session.logout().await;
    report
}

/// The folders of the `MessagesChanged` events it heard.
#[derive(Default)]
struct Recorder(Mutex<Vec<FolderId>>);

impl EventListener for Recorder {
    fn on_event(&self, event: CoreEvent) {
        if let CoreEvent::MessagesChanged { folder_id } = event {
            self.0
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push(folder_id);
        }
    }
}

impl Recorder {
    fn changed(&self) -> Vec<FolderId> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }
}

fn sent_folder_id(s: &Setup) -> FolderId {
    s.store
        .list_folders(s.account)
        .expect("folders")
        .into_iter()
        .find(|f| f.details.role == Some(FolderRole::Sent))
        .expect("a Sent folder")
        .id
}

fn header_of(s: &Setup, id: mailcrane_store::OutboxId) -> String {
    s.store
        .get_outbox(id)
        .expect("read")
        .expect("there")
        .message_id_header
}

/// #1417: the saved copy's row is in Sent when that folder's
/// `MessagesChanged` arrives, with no folder sync of its own, so an open
/// Sent list shows it without a pull.
#[tokio::test]
async fn a_saved_copy_is_listed_in_sent_without_a_separate_sync() {
    let s = setup(with_sent().await).await;
    let id = send_one_message(&s).await;
    let sent = sent_folder_id(&s);
    let header = header_of(&s, id);
    assert!(s
        .store
        .find_message_by_header(sent, &header)
        .expect("find")
        .is_none());

    let listener = Recorder::default();
    assert_eq!(save_with(&s, &s.imap, NOW, &listener).await.saved, 1);

    assert!(
        s.store
            .find_message_by_header(sent, &header)
            .expect("find")
            .is_some(),
        "the copy's row is stored right after it's saved"
    );
    assert!(listener.changed().contains(&sent), "Sent is told");
}

/// #1417, a server that files sent mail itself: nothing is appended, and
/// its own copy is listed in Sent the same way.
#[tokio::test]
async fn a_copy_the_server_files_is_listed_in_sent_too() {
    let imap = imap_builder()
        .folder("Sent", vec![])
        .special_use("Sent", "\\Sent")
        .quirk(Quirk::GmailLabels)
        .start()
        .await
        .expect("imap");
    let s = setup(imap).await;
    let id = send_one_message(&s).await;
    // What the server's SMTP side does with a message it sends.
    let raw = s.smtp.sent().await[0].data.clone();
    s.imap.mailbox().deliver("Sent", raw).await;
    let sent = sent_folder_id(&s);

    let listener = Recorder::default();
    assert_eq!(save_with(&s, &s.imap, NOW, &listener).await.skipped, 1);

    assert!(s
        .store
        .find_message_by_header(sent, &header_of(&s, id))
        .expect("find")
        .is_some());
    assert!(listener.changed().contains(&sent));
}

/// Under `never` there is no copy: Sent isn't synced.
#[tokio::test]
async fn never_saving_a_copy_doesnt_sync_sent() {
    let s = setup(with_sent().await).await;
    s.store
        .set_save_sent_copy(s.account, SaveSentCopy::Never)
        .expect("setting");
    send_one_message(&s).await;
    let listener = Recorder::default();
    assert_eq!(save_with(&s, &s.imap, NOW, &listener).await.skipped, 1);
    assert!(listener.changed().is_empty());
}

fn copy_state(s: &Setup, id: mailcrane_store::OutboxId) -> SentCopy {
    s.store
        .get_outbox(id)
        .expect("read")
        .expect("there")
        .sent_copy
}

#[tokio::test]
async fn the_sent_folder_gets_exactly_one_identical_copy_with_seen() {
    let s = setup(with_sent().await).await;
    let id = send_one_message(&s).await;
    assert_eq!(copy_state(&s, id), SentCopy::Pending);
    assert_eq!(save(&s, &s.imap, NOW).await.saved, 1);
    // Running again (or after a crash) doesn't add a second copy.
    save(&s, &s.imap, NOW + 60).await;

    let copies = s.imap.mailbox().messages("Sent").await;
    assert_eq!(copies.len(), 1);
    assert_eq!(copies[0].flags, ["\\Seen"]);
    let sent = s.smtp.sent().await;
    assert_eq!(
        copies[0].raw, sent[0].data,
        "byte-identical to what was sent"
    );
    assert!(!String::from_utf8_lossy(&copies[0].raw)
        .to_ascii_lowercase()
        .contains("bcc:"));
    assert_eq!(copy_state(&s, id), SentCopy::Saved);
}

/// #1924: the search for an existing copy gets an ESEARCH that can't be
/// read, so whether a copy is there is unknown: one is appended anyway (a
/// second copy is only clutter, a missing one loses the record), exactly
/// once, and the copy is marked saved.
#[tokio::test]
async fn an_unanswered_copy_search_still_appends_exactly_one_copy() {
    let imap = imap_builder()
        .folder("Sent", vec![])
        .special_use("Sent", "\\Sent")
        .fault(Fault::EsearchUnreadableOnce("HEADER MESSAGE-ID".into()))
        .start()
        .await
        .expect("imap");
    let s = setup(imap).await;
    let id = send_one_message(&s).await;
    let skip = s.imap.received_commands().await.len();
    assert_eq!(save(&s, &s.imap, NOW).await.saved, 1);
    let appends = s
        .imap
        .received_commands()
        .await
        .iter()
        .skip(skip)
        .filter(|c| *c == "APPEND")
        .count();
    assert_eq!(appends, 1);
    assert_eq!(s.imap.mailbox().messages("Sent").await.len(), 1);
    assert_eq!(copy_state(&s, id), SentCopy::Saved);
}

#[tokio::test]
async fn gmail_saves_sent_mail_itself_so_nothing_is_appended() {
    let imap = imap_builder()
        .folder("Sent", vec![])
        .special_use("Sent", "\\Sent")
        .quirk(Quirk::GmailLabels)
        .start()
        .await
        .expect("imap");
    let s = setup(imap).await;
    let id = send_one_message(&s).await;
    assert_eq!(save(&s, &s.imap, NOW).await.skipped, 1);
    assert!(s.imap.mailbox().messages("Sent").await.is_empty());
    assert!(!s
        .imap
        .received_commands()
        .await
        .iter()
        .any(|c| c == "APPEND"));
    assert_eq!(copy_state(&s, id), SentCopy::Skipped);
}

#[tokio::test]
async fn always_and_never_override_detection() {
    let gmail = imap_builder()
        .folder("Sent", vec![])
        .special_use("Sent", "\\Sent")
        .quirk(Quirk::GmailLabels)
        .start()
        .await
        .expect("imap");
    let s = setup(gmail).await;
    s.store
        .set_save_sent_copy(s.account, SaveSentCopy::Always)
        .expect("setting");
    send_one_message(&s).await;
    assert_eq!(save(&s, &s.imap, NOW).await.saved, 1);
    assert_eq!(s.imap.mailbox().messages("Sent").await.len(), 1);

    let plain = setup(with_sent().await).await;
    plain
        .store
        .set_save_sent_copy(plain.account, SaveSentCopy::Never)
        .expect("setting");
    send_one_message(&plain).await;
    assert_eq!(save(&plain, &plain.imap, NOW).await.skipped, 1);
    assert!(plain.imap.mailbox().messages("Sent").await.is_empty());
}

#[tokio::test]
async fn without_a_sent_folder_one_is_created_and_used() {
    let imap = imap_builder().start().await.expect("imap");
    let s = setup(imap).await;
    send_one_message(&s).await;
    assert_eq!(save(&s, &s.imap, NOW).await.saved, 1);
    assert!(s
        .imap
        .mailbox()
        .folder_names()
        .await
        .contains(&SENT_FOLDER_NAME.to_string()));
    assert_eq!(s.imap.mailbox().messages(SENT_FOLDER_NAME).await.len(), 1);
}

#[tokio::test]
async fn a_failed_copy_retries_and_never_resends_the_message() {
    let s = setup(with_sent().await).await;
    let id = send_one_message(&s).await;

    // The connection drops at SELECT: the copy waits, the message stays sent.
    let flaky = FakeImap::builder()
        .mailbox(s.imap.mailbox().clone())
        .user(USER, PASSWORD)
        .special_use("Sent", "\\Sent")
        .fault(Fault::DropAfterCommands(4))
        .start()
        .await
        .expect("imap");
    let report = save(&s, &flaky, NOW).await;
    assert_eq!((report.saved, report.remaining), (0, 1));
    assert_eq!(copy_state(&s, id), SentCopy::Pending);
    assert_eq!(save(&s, &s.imap, NOW + 1).await.saved, 0, "not due yet");
    assert_eq!(save(&s, &s.imap, NOW + 5).await.saved, 1);
    assert_eq!(s.imap.mailbox().messages("Sent").await.len(), 1);

    // A permanent refusal: shown as "sent, not saved", retried by hand.
    let other = send_one_message(&s).await;
    s.store
        .set_save_sent_copy(s.account, SaveSentCopy::Always)
        .expect("setting");
    // The server still lists Sent but refuses to select it.
    let refusing = FakeImap::builder()
        .mailbox(s.imap.mailbox().clone())
        .user(USER, PASSWORD)
        .special_use("Sent", "\\Sent")
        .fault(Fault::RefuseCommand {
            folder: None,
            text: "SELECT".into(),
        })
        .start()
        .await
        .expect("imap");
    let report = save(&s, &refusing, NOW + 10).await;
    assert_eq!(report.failed, 1);
    assert_eq!(copy_state(&s, other), SentCopy::Failed);
    let attention = s.store.list_outbox(s.account).expect("list");
    assert_eq!(attention.len(), 1);
    assert_eq!(attention[0].id, other);
    retry(&s.store, other, NOW + 20).expect("retried");
    assert_eq!(copy_state(&s, other), SentCopy::Pending);

    // Through all of that, each message went over SMTP exactly once.
    assert_eq!(s.smtp.sent().await.len(), 2);
}

/// #1447 self-review: the Sent folder deleted on the server, and no other
/// listed. The folder list drops it, a new `Sent` is created as on a first
/// save, and the waiting copy is saved there at once, not marked failed.
#[tokio::test]
async fn a_sent_folder_deleted_with_none_left_is_created_again() {
    let s = setup(with_sent().await).await;
    let id = send_one_message(&s).await;
    let old = sent_folder_id(&s);
    s.imap.mailbox().delete_folder("Sent").await;

    let report = save(&s, &s.imap, NOW).await;
    assert_eq!((report.saved, report.failed), (1, 0));
    assert_eq!(copy_state(&s, id), SentCopy::Saved);
    assert_eq!(s.imap.mailbox().messages(SENT_FOLDER_NAME).await.len(), 1);
    assert_ne!(sent_folder_id(&s), old, "a new row for the new folder");
}

/// #1447: the Sent folder deleted on the server while a copy waits. A new
/// folder list drops the stale folder (the store then matches the server's
/// own LIST) and picks up the Sent folder the server lists now, and the
/// waiting copy is saved there at once (#1447 review).
#[tokio::test]
async fn a_sent_folder_deleted_on_the_server_leaves_the_folder_list() {
    let s = setup(with_sent().await).await;
    let id = send_one_message(&s).await;
    let sent = sent_folder_id(&s);
    s.imap.mailbox().delete_folder("Sent").await;
    s.imap.mailbox().create_folder("Sent Items").await;
    let moved = FakeImap::builder()
        .mailbox(s.imap.mailbox().clone())
        .user(USER, PASSWORD)
        .special_use("Sent Items", "\\Sent")
        .start()
        .await
        .expect("imap");

    let report = save(&s, &moved, NOW).await;
    assert_eq!((report.saved, report.failed), (1, 0));
    assert_eq!(copy_state(&s, id), SentCopy::Saved);
    assert_eq!(
        moved.mailbox().messages("Sent Items").await.len(),
        1,
        "the copy is in the server's new Sent folder"
    );
    let folders = s.store.list_folders(s.account).expect("folders");
    let mut stored: Vec<String> = folders
        .iter()
        .map(|f| f.details.remote_name.clone())
        .collect();
    stored.sort();
    let mut listed = moved.mailbox().folder_names().await;
    listed.sort();
    assert_eq!(stored, listed);
    // No row is left for the server's old `Sent`: the folder list's rename
    // path carried the Sent row over to `Sent Items`, keeping its id rather
    // than removing it and adding a new one (spec, "Tricky inputs").
    assert!(!stored.contains(&"Sent".to_owned()));
    assert_eq!(sent_folder_id(&s), sent);
    assert_eq!(
        folders
            .iter()
            .find(|f| f.id == sent)
            .map(|f| f.details.remote_name.as_str()),
        Some("Sent Items")
    );
}

/// #1940: a message the server holds (RFC 4865 `FUTURERELEASE`) has its
/// copy saved in Sent only once its time has come, when the server sends
/// it: never while it is still waiting. The status names that time as
/// the next save, so the app wakes for it (#1974).
#[tokio::test]
async fn a_held_message_reaches_sent_only_at_its_time() {
    let imap = with_sent().await;
    let smtp = FakeSmtp::builder()
        .quirk(Quirk::FutureRelease)
        .start()
        .await
        .expect("fake smtp");
    let s = setup_with(imap.clone(), smtp).await;
    let draft = ComposeDraft {
        security: Default::default(),
        priority: Default::default(),
        request_read_receipt: false,
        keep_photo_details: false,
        account_id: s.account,
        to: vec!["bob@example.net".into()],
        cc: vec![],
        bcc: vec![],
        subject: "Held".into(),
        body_text: "Hello".into(),
        in_reply_to: None,
        references: vec![],
        attachments: Vec::new(),
        forward_attachments_of: None,
        forward_excluded: Vec::new(),
        rich: None,
        identity: None,
    };
    let id = schedule(&s.store, &draft, NOW + 3_600, NOW).expect("scheduled");
    let options = SendOptions {
        timeout: HANG_GUARD,
        extra_root_certs: vec![s.smtp.root_cert_der().to_vec()],
    };
    send_due(&s.store, &s.secrets, s.account, &options, NOW)
        .await
        .expect("send");
    assert_eq!(s.smtp.sent().await.len(), 1, "handed to the server");
    // Nothing left to send, but the app is told when to save its copy
    // (#1974): at its time, and not after.
    let copy_at = |now| {
        status(&s.store, s.account, now, &|_| false)
            .expect("status")
            .next_copy_at
    };
    let pending = status(&s.store, s.account, NOW, &|_| false).expect("status");
    assert_eq!((pending.remaining, pending.held), (0, 0));
    assert_eq!(copy_at(NOW), Some(NOW + 3_600));
    assert_eq!(copy_at(NOW + 3_600), None);
    let appends = |commands: Vec<String>| commands.iter().filter(|c| c.contains("APPEND")).count();
    save(&s, &imap, NOW).await;
    save(&s, &imap, NOW + 3_599).await;
    assert_eq!(
        appends(imap.received_commands().await),
        0,
        "not before its time"
    );
    save(&s, &imap, NOW + 3_600).await;
    save(&s, &imap, NOW + 3_700).await;
    assert_eq!(appends(imap.received_commands().await), 1, "saved once");
    assert_eq!(copy_at(NOW), None, "saved: nothing to wake for");
    let header = header_of(&s, id);
    let in_sent = imap.mailbox().messages("Sent").await;
    assert_eq!(in_sent.len(), 1);
    assert!(String::from_utf8_lossy(&in_sent[0].raw)
        .to_ascii_lowercase()
        .contains(&header.to_ascii_lowercase()));
}

/// #1996: a file-backed setup, so a second connection can fail writes.
async fn setup_in_file(imap: FakeImap, dir: &tempfile::TempDir) -> Setup {
    let smtp = FakeSmtp::builder().start().await.expect("fake smtp");
    setup_in(
        imap,
        smtp,
        Store::open(dir.path().join("m.db")).expect("store"),
    )
    .await
}

/// #1996: makes the write that records a copy as saved fail `times` times,
/// from a second connection. Each failure uses up one row of `fail_saved`.
fn fail_saved_writes(dir: &tempfile::TempDir, times: usize) {
    let db = rusqlite::Connection::open(dir.path().join("m.db")).expect("db");
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS fail_saved (n INTEGER);
         CREATE TRIGGER IF NOT EXISTS fail_saved_write BEFORE UPDATE ON outbox
         WHEN NEW.sent_copy = 'saved' AND EXISTS (SELECT 1 FROM fail_saved)
         BEGIN
           DELETE FROM fail_saved WHERE rowid = (SELECT min(rowid) FROM fail_saved);
           SELECT RAISE(FAIL, 'test');
         END;",
    )
    .expect("trigger");
    for _ in 0..times {
        db.execute("INSERT INTO fail_saved (n) VALUES (1)", [])
            .expect("armed");
    }
}

fn saved_failures_left(dir: &tempfile::TempDir) -> i64 {
    rusqlite::Connection::open(dir.path().join("m.db"))
        .expect("db")
        .query_row("SELECT count(*) FROM fail_saved", [], |r| r.get(0))
        .expect("count")
}

/// The APPENDs `imap` received after the first `skip` commands.
async fn appends_after(imap: &FakeImap, skip: usize) -> usize {
    imap.received_commands()
        .await
        .iter()
        .skip(skip)
        .filter(|c| *c == "APPEND")
        .count()
}

/// #1996: the copy was appended and the first write recording it failed:
/// tried again, it is recorded as saved in the same pass, with one copy in
/// Sent. Before the fix the error ended the pass with the copy still due.
#[tokio::test]
async fn a_copy_whose_record_fails_once_is_recorded_on_the_next_try() {
    let dir = tempfile::tempdir().expect("dir");
    let s = setup_in_file(with_sent().await, &dir).await;
    let id = send_one_message(&s).await;
    let skip = s.imap.received_commands().await.len();
    fail_saved_writes(&dir, 1);
    let mut session = connect(&s.imap).await;
    let report = save_sent_copies(
        &s.store,
        &mut session,
        &Recorder::default(),
        s.account,
        NOW,
        SyncConfig::default(),
    )
    .await;
    session.logout().await;
    assert_eq!(saved_failures_left(&dir), 0, "the first try failed");
    assert_eq!(report.expect("recorded on the second try").saved, 1);
    assert_eq!(copy_state(&s, id), SentCopy::Saved);
    assert_eq!(appends_after(&s.imap, skip).await, 1);
    assert_eq!(s.imap.mailbox().messages("Sent").await.len(), 1);
}

/// Remembers appended copies as the FFI does, for one database.
#[derive(Default)]
struct Memory(Mutex<Vec<mailcrane_store::OutboxId>>);

impl CopiesAppended for Memory {
    fn ids(&self) -> Vec<mailcrane_store::OutboxId> {
        self.0.lock().unwrap().clone()
    }
    fn remember(&self, id: mailcrane_store::OutboxId) {
        self.0.lock().unwrap().push(id);
    }
    fn forget(&self, id: mailcrane_store::OutboxId) {
        self.0.lock().unwrap().retain(|i| *i != id);
    }
}

async fn save_remembering(
    s: &Setup,
    memory: &Memory,
) -> Result<SaveReport, mailcrane_core::sync::SyncError> {
    let mut session = connect(&s.imap).await;
    let report = save_sent_copies_remembering(
        &s.store,
        &mut session,
        &Recorder::default(),
        s.account,
        NOW,
        SyncConfig::default(),
        memory,
    )
    .await;
    session.logout().await;
    report
}

/// #1996: a copy appended whose record failed on every try is remembered,
/// and the next pass marks it saved without appending it again, though the
/// server's search can't tell it's there (every ESEARCH unreadable).
#[tokio::test]
async fn a_copy_appended_but_never_recorded_is_marked_saved_not_appended_again() {
    let dir = tempfile::tempdir().expect("dir");
    let imap = imap_builder()
        .folder("Sent", vec![])
        .special_use("Sent", "\\Sent")
        .quirk(Quirk::EsearchUnreadable)
        .start()
        .await
        .expect("imap");
    let s = setup_in_file(imap, &dir).await;
    let id = send_one_message(&s).await;
    let skip = s.imap.received_commands().await.len();
    let memory = Memory::default();
    fail_saved_writes(&dir, 3);

    assert!(
        save_remembering(&s, &memory).await.is_err(),
        "the store error"
    );
    assert_eq!(saved_failures_left(&dir), 0, "three tries");
    assert_eq!(copy_state(&s, id), SentCopy::Pending);
    assert_eq!(memory.ids(), [id], "remembered");

    let report = save_remembering(&s, &memory).await.expect("next pass");
    assert_eq!(report.saved, 1);
    assert_eq!(copy_state(&s, id), SentCopy::Saved);
    assert_eq!(appends_after(&s.imap, skip).await, 1, "appended once");
    assert_eq!(s.imap.mailbox().messages("Sent").await.len(), 1);
    assert!(memory.ids().is_empty(), "forgotten once recorded");
}

/// #1996: a remembered copy whose message is gone is forgotten, and nothing
/// is appended for it.
#[tokio::test]
async fn a_remembered_copy_of_a_deleted_message_is_forgotten() {
    let s = setup(with_sent().await).await;
    let memory = Memory::default();
    memory.remember(mailcrane_store::OutboxId(9999));
    let report = save_remembering(&s, &memory).await.expect("pass");
    assert_eq!(report.saved, 0);
    assert!(memory.ids().is_empty());
}

/// #2205: the server stores a Sent copy but its APPEND OK is lost (as can
/// happen to any sent message, one whose Undo time has passed included). The
/// next save finds that copy by its Message-ID and appends no second one.
#[tokio::test]
async fn a_lost_append_ok_leaves_one_sent_copy() {
    let s = setup(with_sent().await).await;
    let id = send_one_message(&s).await;
    let lost = FakeImap::builder()
        .mailbox(s.imap.mailbox().clone())
        .user(USER, PASSWORD)
        .special_use("Sent", "\\Sent")
        .fault(Fault::DropAfterCommandOnce("APPEND".into()))
        .start()
        .await
        .expect("imap");
    let report = save(&s, &lost, NOW).await;
    assert_eq!((report.saved, report.remaining), (0, 1));
    assert_eq!(s.imap.mailbox().messages("Sent").await.len(), 1, "stored");

    let skip = s.imap.received_commands().await.len();
    save(&s, &s.imap, NOW + 600).await;
    let appends = s
        .imap
        .received_commands()
        .await
        .iter()
        .skip(skip)
        .filter(|c| *c == "APPEND")
        .count();
    assert_eq!(appends, 0);
    assert_eq!(s.imap.mailbox().messages("Sent").await.len(), 1);
    assert_eq!(copy_state(&s, id), SentCopy::Saved);
}

/// A message already in a dev-mail-style Sent folder, as its fixtures put
/// there (#2536).
const SENT_FIXTURE: &[u8] = b"From: ann@example.org\r\n\
To: bob@example.net\r\n\
Subject: Re: Train times for the trip\r\n\
Message-ID: <fixture-sent@example.org>\r\n\
Date: Tue, 1 Dec 2026 09:00:00 +0000\r\n\
\r\n\
The 9:12 is fine.\r\n";

/// A message already in a dev-mail Inbox, as its fixtures put there.
const INBOX_FIXTURE: &[u8] = b"From: bob@example.net\r\n\
To: ann@example.org\r\n\
Subject: Train times for the trip\r\n\
Message-ID: <fixture-inbox@example.net>\r\n\
Date: Mon, 30 Nov 2026 18:00:00 +0000\r\n\
\r\n\
Which train?\r\n";

/// A fake built the way `dev-mail` builds its IMAP server: a `Mailbox`
/// with all six folders, Sent already holding a message, a UIDVALIDITY set
/// before it listens, a second user, and the five SPECIAL-USE marks.
async fn like_dev_mail() -> FakeImap {
    let mailbox = mailcrane_testkit::Mailbox::new(&[
        ("INBOX", vec![INBOX_FIXTURE.to_vec()]),
        ("Sent", vec![SENT_FIXTURE.to_vec()]),
        ("Drafts", Vec::new()),
        ("Archive", Vec::new()),
        ("Junk", Vec::new()),
        ("Trash", Vec::new()),
    ]);
    mailbox.set_uidvalidity(1_766_000_000);
    let second = mailcrane_testkit::Mailbox::new(&[
        ("INBOX", Vec::new()),
        ("Sent", Vec::new()),
        ("Drafts", Vec::new()),
        ("Archive", Vec::new()),
        ("Junk", Vec::new()),
        ("Trash", Vec::new()),
    ]);
    FakeImap::builder()
        .user(USER, PASSWORD)
        .mailbox(mailbox)
        .account("test2@example.org", PASSWORD, second)
        .special_use("Sent", "\\Sent")
        .special_use("Drafts", "\\Drafts")
        .special_use("Archive", "\\Archive")
        .special_use("Junk", "\\Junk")
        .special_use("Trash", "\\Trash")
        .start()
        .await
        .expect("imap")
}

/// #2536: against a server set up like dev-mail, a sent message whose
/// copy the server already delivered to the Inbox (the account mailed
/// itself, as reported) is appended to Sent beside the fixture there,
/// recorded as saved, and its row is in the app's Sent list. What starts
/// this pass after a send is the app's (`OutboxSender`), not covered here.
#[tokio::test]
async fn a_copy_reaches_a_dev_mail_style_sent_that_already_holds_mail() {
    let s = setup(like_dev_mail().await).await;
    let id = send_one_message(&s).await;
    let header = header_of(&s, id);
    // As reported, the account mailed itself: dev-mail delivers the same
    // message (same Message-ID) to its Inbox before the copy is saved.
    let delivered = s.smtp.sent().await[0].data.clone();
    s.imap.mailbox().deliver("INBOX", delivered).await;

    assert_eq!(save(&s, &s.imap, NOW).await.saved, 1, "one copy saved");

    let copies = s.imap.mailbox().messages("Sent").await;
    assert_eq!(copies.len(), 2, "the fixture and the new copy");
    assert_eq!(copy_state(&s, id), SentCopy::Saved);
    assert!(
        s.store
            .find_message_by_header(sent_folder_id(&s), &header)
            .expect("find")
            .is_some(),
        "the copy is listed in the app's Sent"
    );
}
