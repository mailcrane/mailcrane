//! Drafts against the testkit's fake IMAP server. Never a real mailbox.

use super::*;
use crate::actions::replay;
use crate::events::{CoreEvent, EventListener};
use crate::sync::{FolderSyncer, SyncConfig};
use mailcrane_imap::{save_folders, ImapConfig, ImapSecurity, Secret};
use mailcrane_store::{NewAccount, Security};
use mailcrane_testkit::{FakeImap, Fault, Quirk};
use std::sync::Mutex;
use std::time::Duration;

mod held;
mod rewriting;
mod rewritten;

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

async fn fake(quirks: &[Quirk], drafts: bool) -> FakeImap {
    let mut builder = FakeImap::builder()
        .user(USER, PASSWORD)
        .folder("INBOX", vec![]);
    if drafts {
        builder = builder
            .folder("Drafts", vec![])
            .special_use("Drafts", "\\Drafts");
    }
    for q in quirks {
        builder = builder.quirk(*q);
    }
    builder.start().await.expect("starts")
}

async fn flaky(imap: &FakeImap, faults: &[Fault]) -> FakeImap {
    let mut builder = FakeImap::builder()
        .mailbox(imap.mailbox().clone())
        .user(USER, PASSWORD)
        .special_use("Drafts", "\\Drafts");
    for f in faults {
        builder = builder.fault(f.clone());
    }
    builder.start().await.expect("starts")
}

async fn connect(imap: &FakeImap) -> Session {
    let mut config = ImapConfig::new("localhost", imap.addr().port(), ImapSecurity::ImplicitTls)
        .with_extra_root_cert(imap.root_cert_der().to_vec());
    config.command_timeout = Duration::from_millis(500);
    Session::connect(&config, USER, &Secret::new(PASSWORD))
        .await
        .expect("connects")
}

async fn setup(imap: &FakeImap, store: &Store) -> AccountId {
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
    save_folders(store, account, &listed).expect("save");
    session.logout().await;
    account
}

fn fields(body: &str) -> DraftFields {
    DraftFields {
        priority: Default::default(),
        to: vec!["Bob <bob@example.net>".into()],
        cc: vec![],
        bcc: vec!["carol@example.com".into()],
        subject: "Plans".into(),
        body: body.into(),
        in_reply_to: None,
        references: vec![],
        ..Default::default()
    }
}

async fn upload(imap: &FakeImap, store: &Store, account: AccountId, now: i64) -> UploadReport {
    let mut session = connect(imap).await;
    let report = upload_drafts(store, &mut session, account, now)
        .await
        .expect("upload");
    session.logout().await;
    report
}

/// Drafts on the server that aren't flagged `\Deleted`, as (uid, body).
async fn live_drafts(imap: &FakeImap) -> Vec<(u32, String)> {
    imap.mailbox()
        .messages("Drafts")
        .await
        .into_iter()
        .filter(|m| !m.flags.iter().any(|f| f == "\\Deleted"))
        .map(|m| {
            let text = String::from_utf8_lossy(&m.raw).into_owned();
            (m.uid, text)
        })
        .collect()
}

#[tokio::test]
async fn a_saved_draft_survives_closing_the_app() {
    let imap = fake(&[], true).await;
    let dir = tempfile::tempdir().expect("dir");
    let path = dir.path().join("d.db");
    let store = Store::open(&path).expect("store");
    let account = setup(&imap, &store).await;
    let id = save_draft(&store, account, None, &fields("Hello"), NOW).expect("saved");
    let id2 =
        save_draft(&store, account, Some(id), &fields("Hello again"), NOW + 1).expect("saved");
    assert_eq!(id, id2);
    drop(store);

    let store = Store::open(&path).expect("reopen");
    let draft = store.get_draft(id).expect("read").expect("kept");
    assert_eq!(draft.fields, fields("Hello again"));
    assert!(draft.dirty);
    assert!(draft.message_id_header.ends_with("@example.org"));
}

#[tokio::test]
async fn edits_leave_exactly_one_server_copy_with_the_latest_content() {
    // Half-typed in Bcc holds nothing back (#2574): Bcc isn't in the copy.
    // Only here: sending refuses it, which other tests' drafts must not hit.
    let fields = |body: &str| {
        let mut f = fields(body);
        f.bcc.push("half-typ".into());
        f
    };
    for quirks in [vec![], vec![Quirk::NoUidplus]] {
        let imap = fake(&quirks, true).await;
        let store = Store::open_in_memory().expect("store");
        let account = setup(&imap, &store).await;
        let id = save_draft(&store, account, None, &fields("Version one"), NOW).expect("saved");
        assert_eq!(upload(&imap, &store, account, NOW).await.uploaded, 1);
        save_draft(&store, account, Some(id), &fields("Version two"), NOW + 5).expect("saved");
        save_draft(&store, account, Some(id), &fields("Version three"), NOW + 6).expect("saved");
        assert_eq!(upload(&imap, &store, account, NOW + 6).await.uploaded, 1);

        let live = live_drafts(&imap).await;
        assert_eq!(live.len(), 1, "{quirks:?}");
        assert!(live[0].1.contains("Version three"));
        assert!(!live[0].1.contains("half-typ"), "no Bcc entry goes out");
        assert!(!live[0].1.to_ascii_lowercase().contains("bcc:"));
        let message = imap
            .mailbox()
            .messages("Drafts")
            .await
            .into_iter()
            .find(|m| m.uid == live[0].0)
            .expect("there");
        assert!(message.flags.iter().any(|f| f == "\\Draft"));

        let draft = store.get_draft(id).expect("read").expect("kept");
        assert!(!draft.dirty);
        assert_eq!(draft.server_uid, Some(live[0].0));
        let received = imap.received_commands().await;
        assert!(!received.iter().any(|c| c == "EXPUNGE"), "{received:?}");
        if quirks.is_empty() {
            assert!(received.iter().any(|c| c == "UID EXPUNGE"));
            assert_eq!(imap.mailbox().messages("Drafts").await.len(), 1);
        }
    }
}

#[tokio::test]
async fn offline_edits_upload_when_the_connection_returns() {
    let imap = fake(&[], true).await;
    let store = Store::open_in_memory().expect("store");
    let account = setup(&imap, &store).await;
    save_draft(&store, account, None, &fields("Written offline"), NOW).expect("saved");

    // The connection drops at SELECT.
    let down = flaky(&imap, &[Fault::DropAfterCommands(4)]).await;
    let report = upload(&down, &store, account, NOW).await;
    assert_eq!((report.uploaded, report.remaining), (0, 1));
    assert!(live_drafts(&imap).await.is_empty());

    // Not due yet, then due.
    assert_eq!(upload(&imap, &store, account, NOW + 1).await.uploaded, 0);
    assert_eq!(upload(&imap, &store, account, NOW + 5).await.uploaded, 1);
    assert_eq!(live_drafts(&imap).await.len(), 1);
}

#[tokio::test]
async fn deleting_a_sent_draft_removes_it_locally_and_on_the_server() {
    let imap = fake(&[], true).await;
    let store = Store::open_in_memory().expect("store");
    let account = setup(&imap, &store).await;
    let id = save_draft(&store, account, None, &fields("Send me"), NOW).expect("saved");
    upload(&imap, &store, account, NOW).await;
    assert_eq!(live_drafts(&imap).await.len(), 1);

    delete_draft(&store, id, NOW).expect("deleted");
    assert!(store.get_draft(id).expect("read").is_none());
    let mut session = connect(&imap).await;
    replay(&store, &mut session, &Events::default(), account, NOW)
        .await
        .expect("replay");
    session.logout().await;
    assert!(imap.mailbox().messages("Drafts").await.is_empty());
    assert!(matches!(
        delete_draft(&store, id, NOW),
        Err(DraftError::NotFound)
    ));
}

/// #1042: save, upload, send with a delay, Undo, upload again: one server
/// copy, with the restored content, under the draft's own Message-ID.
#[tokio::test]
async fn undoing_a_send_restores_the_same_draft_with_one_server_copy() {
    let imap = fake(&[], true).await;
    let store = Store::open_in_memory().expect("store");
    let account = setup(&imap, &store).await;
    let typed = DraftFields {
        to: vec!["Bob <bob@example.net>".into()],
        ..fields("Undo me")
    };
    let id = save_draft(&store, account, None, &typed, NOW).expect("saved");
    let message_id = store
        .get_draft(id)
        .expect("read")
        .expect("kept")
        .message_id_header;
    upload(&imap, &store, account, NOW).await;
    assert_eq!(live_drafts(&imap).await.len(), 1);

    // Send with a delay, as compose does: queue it, then delete the draft.
    let compose = compose_of_fields(account, typed.clone());
    let queued = crate::outbox::enqueue_from_draft(&store, &compose, Some(id), NOW + 10, NOW)
        .expect("queued");
    delete_draft(&store, id, NOW).expect("deleted");

    let restored = crate::outbox::undo_send(&store, queued, NOW + 1)
        .expect("undo")
        .expect("in time");
    let draft = store.get_draft(restored).expect("read").expect("restored");
    assert_eq!(draft.message_id_header, message_id);
    assert_eq!(draft.fields.body, "Undo me");

    let mut session = connect(&imap).await;
    replay(&store, &mut session, &Events::default(), account, NOW + 2)
        .await
        .expect("replay");
    session.logout().await;
    upload(&imap, &store, account, NOW + 2).await;
    let live = live_drafts(&imap).await;
    assert_eq!(live.len(), 1, "one server copy, not two: {live:?}");
    assert!(live[0].1.contains("Undo me"));
    assert!(live[0].1.contains(&message_id));
}

/// Undo after another device saved its own version of the draft (same
/// Message-ID, a new UID): that version is kept as a conflict draft, not
/// expunged as a stale copy of ours (#1042 self-review).
#[tokio::test]
async fn undo_keeps_a_version_saved_on_another_device() {
    let imap = fake(&[], true).await;
    let store = Store::open_in_memory().expect("store");
    let account = setup(&imap, &store).await;
    let typed = DraftFields {
        to: vec!["Bob <bob@example.net>".into()],
        ..fields("Mine")
    };
    let id = save_draft(&store, account, None, &typed, NOW).expect("saved");
    upload(&imap, &store, account, NOW).await;
    let draft = store.get_draft(id).expect("read").expect("kept");

    // Another device replaces our copy with its own version, same id.
    let theirs = format!(
        "From: alice@example.org\r\nTo: dan@example.org\r\nSubject: Plans\r\nMessage-ID: <{}>\r\n\r\nTheirs\r\n",
        draft.message_id_header
    );
    imap.mailbox()
        .append("Drafts", theirs.into_bytes(), vec!["\\Draft".into()])
        .await
        .expect("appended");
    imap.mailbox()
        .store_flag(
            "Drafts",
            |uid| Some(uid) == draft.server_uid,
            "\\Deleted",
            true,
        )
        .await;
    imap.mailbox()
        .expunge_deleted("Drafts", |uid| Some(uid) == draft.server_uid)
        .await;

    let compose = compose_of_fields(account, typed);
    let queued = crate::outbox::enqueue_from_draft(&store, &compose, Some(id), NOW + 10, NOW)
        .expect("queued");
    delete_draft(&store, id, NOW).expect("deleted");
    crate::outbox::undo_send(&store, queued, NOW + 1)
        .expect("undo")
        .expect("in time");
    // As a sync does: the queued expunge of the old copy first, then the
    // upload, which waits for it (#1476).
    let mut session = connect(&imap).await;
    replay(&store, &mut session, &Events::default(), account, NOW + 2)
        .await
        .expect("replay");
    session.logout().await;
    let report = upload(&imap, &store, account, NOW + 2).await;
    assert_eq!(report.conflicts, 1);

    let live = live_drafts(&imap).await;
    assert_eq!(live.len(), 2, "theirs is kept beside ours: {live:?}");
    assert!(live.iter().any(|(_, t)| t.contains("Theirs")));
    assert!(live.iter().any(|(_, t)| t.contains("Mine")));
    assert!(store
        .list_drafts(account)
        .expect("list")
        .iter()
        .any(|d| d.is_conflict));
}

/// Undo keeps the Message-ID only for a draft of the same account: one sent
/// after From was switched to another account gets a fresh one (#1042).
#[tokio::test]
async fn undo_after_switching_account_gives_a_new_message_id() {
    let imap = fake(&[], true).await;
    let store = Store::open_in_memory().expect("store");
    let account = setup(&imap, &store).await;
    let other = store
        .insert_account(&NewAccount {
            display_name: "Carol".into(),
            email: "carol@example.org".into(),
            imap_host: "localhost".into(),
            imap_port: 993,
            imap_security: Security::Tls,
            smtp_host: "localhost".into(),
            smtp_port: 587,
            smtp_security: Security::Starttls,
            username: "carol@example.org".into(),
        })
        .expect("second account");
    let typed = DraftFields {
        to: vec!["Bob <bob@example.net>".into()],
        ..fields("Switched")
    };
    let id = save_draft(&store, account, None, &typed, NOW).expect("saved");
    let message_id = store
        .get_draft(id)
        .expect("read")
        .expect("kept")
        .message_id_header;
    let compose = compose_of_fields(other, typed);
    let queued = crate::outbox::enqueue_from_draft(&store, &compose, Some(id), NOW + 10, NOW)
        .expect("queued");
    delete_draft(&store, id, NOW).expect("deleted");
    let restored = crate::outbox::undo_send(&store, queued, NOW + 1)
        .expect("undo")
        .expect("in time");
    let draft = store.get_draft(restored).expect("read").expect("restored");
    assert_ne!(draft.message_id_header, message_id);
}

/// Undo still works when the draft it was sent from is still there (the
/// send never deleted it): the restored copy is a new draft with a fresh
/// Message-ID, beside the old one (#1042).
#[tokio::test]
async fn undo_beside_a_draft_that_was_kept_gives_a_new_message_id() {
    let imap = fake(&[], true).await;
    let store = Store::open_in_memory().expect("store");
    let account = setup(&imap, &store).await;
    let typed = DraftFields {
        to: vec!["Bob <bob@example.net>".into()],
        ..fields("Kept")
    };
    let id = save_draft(&store, account, None, &typed, NOW).expect("saved");
    let compose = compose_of_fields(account, typed);
    let queued = crate::outbox::enqueue_from_draft(&store, &compose, Some(id), NOW + 10, NOW)
        .expect("queued");
    let restored = crate::outbox::undo_send(&store, queued, NOW + 1)
        .expect("undo")
        .expect("in time");
    assert_ne!(restored, id);
    let old = store.get_draft(id).expect("read").expect("kept");
    let new = store.get_draft(restored).expect("read").expect("restored");
    assert_ne!(new.message_id_header, old.message_id_header);
}

/// Edit is a new version: it never takes the old draft's Message-ID (#1042).
#[tokio::test]
async fn editing_a_queued_message_gives_a_new_message_id() {
    let imap = fake(&[], true).await;
    let store = Store::open_in_memory().expect("store");
    let account = setup(&imap, &store).await;
    let typed = DraftFields {
        to: vec!["Bob <bob@example.net>".into()],
        ..fields("Edit me")
    };
    let id = save_draft(&store, account, None, &typed, NOW).expect("saved");
    let message_id = store
        .get_draft(id)
        .expect("read")
        .expect("kept")
        .message_id_header;
    let compose = compose_of_fields(account, typed);
    let queued = crate::outbox::enqueue_from_draft(&store, &compose, Some(id), NOW + 10, NOW)
        .expect("queued");
    delete_draft(&store, id, NOW).expect("deleted");
    let edited = crate::outbox::edit(&store, queued, NOW + 1).expect("edit");
    let draft = store.get_draft(edited).expect("read").expect("draft");
    assert_ne!(draft.message_id_header, message_id);
}

#[tokio::test]
async fn a_version_changed_elsewhere_is_kept_as_a_second_draft() {
    let imap = fake(&[], true).await;
    let store = Store::open_in_memory().expect("store");
    let account = setup(&imap, &store).await;
    let id = save_draft(&store, account, None, &fields("Mine"), NOW).expect("saved");
    upload(&imap, &store, account, NOW).await;
    let draft = store.get_draft(id).expect("read").expect("kept");

    // Another device replaces our copy with its own version, same id.
    let theirs = format!(
        "From: alice@example.org\r\nTo: dan@example.org\r\nSubject: Plans\r\nMessage-ID: <{}>\r\n\r\nTheirs\r\n",
        draft.message_id_header
    );
    imap.mailbox()
        .append("Drafts", theirs.into_bytes(), vec!["\\Draft".into()])
        .await
        .expect("appended");
    imap.mailbox()
        .store_flag(
            "Drafts",
            |uid| Some(uid) == draft.server_uid,
            "\\Deleted",
            true,
        )
        .await;
    imap.mailbox()
        .expunge_deleted("Drafts", |uid| Some(uid) == draft.server_uid)
        .await;

    save_draft(&store, account, Some(id), &fields("Mine, edited"), NOW + 10).expect("saved");
    let report = upload(&imap, &store, account, NOW + 10).await;
    assert_eq!((report.uploaded, report.conflicts), (1, 1));

    let live = live_drafts(&imap).await;
    assert_eq!(live.len(), 2, "theirs is kept beside ours");
    assert!(live.iter().any(|(_, t)| t.contains("Theirs")));
    assert!(live.iter().any(|(_, t)| t.contains("Mine, edited")));
    let drafts = store.list_drafts(account).expect("list");
    assert_eq!(drafts.len(), 2);
    let conflict = drafts
        .iter()
        .find(|d| d.is_conflict)
        .expect("conflict draft");
    assert_eq!(conflict.fields.body.replace("\r\n", "\n").trim(), "Theirs");
    assert_eq!(conflict.fields.to, ["dan@example.org"]);

    // Uploading ours again never touches the conflict's copy.
    save_draft(&store, account, Some(id), &fields("Mine, again"), NOW + 20).expect("saved");
    upload(&imap, &store, account, NOW + 20).await;
    let live = live_drafts(&imap).await;
    assert_eq!(live.len(), 2);
    assert!(live.iter().any(|(_, t)| t.contains("Theirs")));
}

#[tokio::test]
async fn another_version_answered_without_its_body_is_left_for_later() {
    // #2466: a copy the server answers `BODY[] NIL` for is not an empty
    // draft: it stays on the server, untouched, and comes in once readable.
    let imap = fake(&[], true).await;
    let store = Store::open_in_memory().expect("store");
    let account = setup(&imap, &store).await;
    let id = save_draft(&store, account, None, &fields("Mine"), NOW).expect("saved");
    upload(&imap, &store, account, NOW).await;
    let draft = store.get_draft(id).expect("read").expect("kept");
    let theirs = format!(
        "From: alice@example.org\r\nTo: dan@example.org\r\nSubject: Plans\r\nMessage-ID: <{}>\r\n\r\nTheirs\r\n",
        draft.message_id_header
    );
    let their_uid = imap
        .mailbox()
        .append("Drafts", theirs.into_bytes(), vec!["\\Draft".into()])
        .await
        .expect("appended");
    imap.mailbox().set_nil_body("Drafts", their_uid, true).await;

    save_draft(&store, account, Some(id), &fields("Mine, edited"), NOW + 10).expect("saved");
    let report = upload(&imap, &store, account, NOW + 10).await;
    assert_eq!((report.uploaded, report.conflicts), (1, 0));
    let live = live_drafts(&imap).await;
    assert!(
        live.iter().any(|(uid, _)| *uid == their_uid),
        "their copy is not deleted"
    );
    assert!(live.iter().any(|(_, t)| t.contains("Mine, edited")));
    let drafts = store.list_drafts(account).expect("list");
    assert_eq!(drafts.len(), 1, "no empty draft came in: {drafts:?}");

    // Readable again: the next upload brings it in as a conflict draft.
    imap.mailbox()
        .set_nil_body("Drafts", their_uid, false)
        .await;
    save_draft(&store, account, Some(id), &fields("Mine, again"), NOW + 20).expect("saved");
    let report = upload(&imap, &store, account, NOW + 20).await;
    assert_eq!((report.uploaded, report.conflicts), (1, 1));
    let drafts = store.list_drafts(account).expect("list");
    let conflict = drafts
        .iter()
        .find(|d| d.is_conflict)
        .expect("conflict draft");
    assert_eq!(conflict.fields.body.replace("\r\n", "\n").trim(), "Theirs");
}

#[tokio::test]
async fn a_draft_opened_from_the_drafts_folder_replaces_its_own_copy() {
    let imap = fake(&[], true).await;
    imap.mailbox()
        .append(
            "Drafts",
            b"From: alice@example.org\r\nTo: bob@example.net\r\nSubject: Old\r\nMessage-ID: <old1@example.org>\r\n\r\nFrom another device\r\n".to_vec(),
            vec!["\\Draft".into(), "\\Seen".into()],
        )
        .await
        .expect("appended");
    let store = Store::open_in_memory().expect("store");
    let account = setup(&imap, &store).await;
    let drafts_id = drafts_folder(&store, account)
        .expect("read")
        .expect("has drafts");
    let mut session = connect(&imap).await;
    {
        let listener = Events::default();
        let mut syncer = FolderSyncer::new(
            &store,
            &mut session,
            &listener,
            account,
            SyncConfig::default(),
        );
        syncer.sync_folder(drafts_id).await.expect("sync");
        let message = store.list_messages(drafts_id, 10, 0).expect("list")[0].id;
        assert!(matches!(
            open_draft(&store, message, NOW),
            Err(DraftError::BodyNotDownloaded)
        ));
        syncer.fetch_body(message).await.expect("body");
    }
    session.logout().await;
    let message = store.list_messages(drafts_id, 10, 0).expect("list")[0].id;
    let id = open_draft(&store, message, NOW).expect("opened");
    assert_eq!(
        open_draft(&store, message, NOW).expect("again"),
        id,
        "same draft"
    );
    let draft = store.get_draft(id).expect("read").expect("kept");
    assert_eq!(draft.message_id_header, "old1@example.org");
    assert!(draft.fields.body.contains("From another device"));
    assert!(!draft.dirty && !draft.is_conflict);

    let mut edited = draft.fields.clone();
    edited.body = "Finished here".into();
    save_draft(&store, account, Some(id), &edited, NOW + 1).expect("saved");
    let report = upload(&imap, &store, account, NOW + 1).await;
    assert_eq!((report.uploaded, report.conflicts), (1, 0));
    let live = live_drafts(&imap).await;
    assert_eq!(live.len(), 1);
    assert!(live[0].1.contains("Finished here"));
}

#[tokio::test]
async fn without_a_drafts_folder_drafts_stay_on_the_device() {
    let imap = fake(&[], false).await;
    let store = Store::open_in_memory().expect("store");
    let account = setup(&imap, &store).await;
    save_draft(&store, account, None, &fields("Local"), NOW).expect("saved");
    let report = upload(&imap, &store, account, NOW).await;
    assert!(report.no_drafts_folder);
    assert_eq!((report.uploaded, report.remaining), (0, 1));
    assert!(imap.received_commands().await.iter().all(|c| c != "APPEND"));
}

/// #2574: a To or Cc entry that doesn't parse (half-typed, or opened as a
/// problem chip) keeps the draft on this device, its server copy as it
/// was, rather than upload a copy without that recipient. An edit that
/// fixes it uploads at once; a Bcc entry, never in the copy, holds nothing.
#[tokio::test]
async fn a_recipient_that_does_not_parse_keeps_the_draft_on_this_device() {
    let imap = fake(&[], true).await;
    let store = Store::open_in_memory().expect("store");
    let account = setup(&imap, &store).await;
    let mut f = fields("First");
    f.cc = vec!["Dan <dan@example.org>".into()];
    f.bcc.push("half-typ".into());
    let id = save_draft(&store, account, None, &f, NOW).expect("saved");
    assert_eq!(upload(&imap, &store, account, NOW).await.uploaded, 1);
    let first = live_drafts(&imap).await;
    assert_eq!(first.len(), 1);
    assert!(first[0].1.contains("dan@example.org"));

    for bad in ["bo", "Bob <b\u{FFFD}ob@example.org>"] {
        let mut edited = f.clone();
        edited.cc.push(bad.into());
        edited.body = format!("Edited with {bad}");
        save_draft(&store, account, Some(id), &edited, NOW).expect("saved");
        let report = upload(&imap, &store, account, NOW).await;
        // Parked until an edit: not work that keeps a replay polling (#2609 review).
        assert_eq!((report.uploaded, report.remaining), (0, 0), "{bad}");
        assert!(!store.has_server_work(account).expect("work"), "{bad}");
        // The copy on the server still lists every recipient.
        assert_eq!(live_drafts(&imap).await, first, "{bad}");
        let draft = store.get_draft(id).expect("store").expect("draft");
        assert!(draft.dirty, "{bad}");
        assert_eq!(draft.fields.cc, edited.cc, "kept on this device");
        // A day on, it still waits for the edit, and tries nothing.
        let later = upload(&imap, &store, account, NOW + 86_400).await;
        assert_eq!((later.uploaded, later.remaining), (0, 0), "{bad}");
        assert_eq!(live_drafts(&imap).await, first, "{bad}");
    }

    let parked = store.get_draft(id).expect("store").expect("draft").version;

    // Fixed: it goes at once, the backoff reset by the edit.
    let mut fixed = f.clone();
    fixed.cc.push("Bob <bob@example.org>".into());
    fixed.body = "Fixed".into();
    save_draft(&store, account, Some(id), &fixed, NOW).expect("saved");
    // An upload that read the unfixed version parks only that one: the fix
    // saved meanwhile still goes (#2609 review).
    store.park_draft(id, parked).expect("park");
    assert_eq!(upload(&imap, &store, account, NOW).await.uploaded, 1);
    let live = live_drafts(&imap).await;
    assert_eq!(live.len(), 1);
    assert!(live[0].1.contains("bob@example.org") && live[0].1.contains("dan@example.org"));
    assert!(!live[0].1.contains("half-typ"), "Bcc stays out of the copy");
}

#[tokio::test]
async fn bad_requests_change_nothing() {
    let imap = fake(&[], true).await;
    let store = Store::open_in_memory().expect("store");
    let account = setup(&imap, &store).await;
    assert!(matches!(
        save_draft(&store, account, Some(DraftId(99)), &fields("x"), NOW),
        Err(DraftError::NotFound)
    ));
    assert!(matches!(
        save_draft(&store, AccountId(99), None, &fields("x"), NOW),
        Err(DraftError::NotFound)
    ));
    assert!(matches!(
        open_draft(&store, MessageId(99), NOW),
        Err(DraftError::NotFound)
    ));
    assert!(store.list_drafts(account).expect("list").is_empty());
}

#[test]
fn a_draft_opened_from_the_server_keeps_its_priority() {
    // #949: the draft's own headers say its priority, and it's built back with them.
    let raw = b"From: ann@example.org\r\nTo: bob@example.net\r\nSubject: Urgent\r\n\
        X-Priority: 1 (Highest)\r\nImportance: high\r\n\r\nNow.\r\n";
    let f = fields_of(raw);
    assert_eq!(f.priority, mailcrane_store::Priority::High);
    let plain = fields_of(b"From: ann@example.org\r\nSubject: Later\r\n\r\nLater.\r\n");
    assert_eq!(plain.priority, mailcrane_store::Priority::Normal);
}

/// #2549: a server copy's text opens in compose with no control character,
/// an HTML-only copy's entities included; line breaks and tabs stay. So
/// does a protected copy's text.
#[test]
fn a_draft_opened_from_the_server_has_no_control_character() {
    let plain = fields_of(
        b"From: ann@example.org\r\n\
        Subject: =?utf-8?q?Hi=0D=0ABcc:_x@example.net=1B[31m=E2=80=AE?=\r\n\r\n\
        A\x1b[31m\x07\tB\r\nC\r\n",
    );
    let bad = |c: char| c.is_control() || c == '\u{202E}';
    assert!(!plain.subject.contains(bad), "{:?}", plain.subject);
    assert!(plain.subject.starts_with("Hi"), "{:?}", plain.subject);
    assert_eq!(plain.body, "A[31m\tB\nC\n");
    let html = fields_of(
        b"From: ann@example.org\r\nSubject: Later\r\nContent-Type: text/html\r\n\r\n\
        <p>A&#x1B;[31m&#7;B</p>\r\n",
    );
    assert!(html.body.contains("A[31mB"), "{:?}", html.body);
    assert!(!html.body.contains(['\u{1B}', '\u{7}']), "{:?}", html.body);

    let mut fields = fields_of(b"From: ann@example.org\r\n\r\n");
    use zeroize::Zeroizing;
    let text = Content {
        kind: ContentKind::Text,
        bytes: Zeroizing::new(b"x\x1by\r\nz".to_vec()),
    };
    apply_content(&mut fields, &text);
    assert_eq!(fields.body, "xy\nz");
    let entity = Content {
        kind: ContentKind::Entity,
        bytes: Zeroizing::new(
            b"Subject: =?utf-8?q?Hi=1B[31m?=\r\nContent-Type: text/plain\r\n\r\nx\x07y\r\n"
                .to_vec(),
        ),
    };
    apply_content(&mut fields, &entity);
    assert_eq!(fields.body, "xy\n");
    assert_eq!(fields.subject, "Hi[31m");
}

/// #2563: a recipient of a draft from the server (its outer headers, or a
/// protected copy's own) whose address hides a character opens as a
/// problem chip with U+FFFD in its place, never as a clean look-alike.
#[test]
fn a_draft_recipient_with_a_hidden_character_opens_as_a_problem_chip() {
    let problem = |entry: &str| {
        mailcrane_mime::split_address_list(entry, true).entries[0]
            .result
            .clone()
            .err()
    };
    let mut fields = fields_of(
        "From: ann@example.org\r\n\
        To: \"x\u{202e}gro.elpmaxe@evil\"@example.net\r\n\
        Cc: Bob <b\u{200b}ob@example.org>\r\n\
        Subject: x\r\n\r\nbody\r\n"
            .as_bytes(),
    );
    assert_eq!(fields.to.len(), 1);
    assert_eq!(fields.cc, ["Bob <b\u{FFFD}ob@example.org>"]);
    for entry in fields.to.iter().chain(&fields.cc) {
        assert!(entry.contains('\u{FFFD}'), "{entry:?}");
        assert!(!entry.contains(['\u{202e}', '\u{200b}']), "{entry:?}");
        assert_eq!(
            problem(entry),
            Some(mailcrane_mime::AddressProblem::ControlCharacter),
            "{entry:?}"
        );
    }

    use zeroize::Zeroizing;
    let entity = Content {
        kind: ContentKind::Entity,
        bytes: Zeroizing::new(
            "To: ann@exam\u{2028}ple.org\r\nCc: c\u{200f}c@example.org\r\n\
            Content-Type: text/plain\r\n\r\nx\r\n"
                .as_bytes()
                .to_vec(),
        ),
    };
    apply_content(&mut fields, &entity);
    assert_eq!(fields.to, ["ann@exam\u{FFFD}ple.org"]);
    assert_eq!(fields.cc, ["c\u{FFFD}c@example.org"]);
    for entry in fields.to.iter().chain(&fields.cc) {
        assert_eq!(
            problem(entry),
            Some(mailcrane_mime::AddressProblem::ControlCharacter),
            "{entry:?}"
        );
    }
}

/// #2557 review: a draft is the user's own text, so its bidi marks and
/// isolates stay as they were saved (a mixed RTL/LTR Subject keeps its
/// order, and the next save uploads the same text); only an override goes
/// from the Subject.
#[test]
fn a_draft_opened_from_the_server_keeps_its_bidi_marks_and_isolates() {
    let fields = fields_of(
        "From: ann@example.org\r\n\
        Subject: =?utf-8?q?=D7=A9=D7=9C=D7=95=D7=9D=E2=80=8F_v2=E2=80=AE?=\r\n\r\n\
        \u{5E9}\u{2067}abc\u{2069}\u{200F}\u{2028}x\r\n"
            .as_bytes(),
    );
    assert_eq!(fields.subject, "\u{5E9}\u{5DC}\u{5D5}\u{5DD}\u{200F} v2");
    assert_eq!(fields.body, "\u{5E9}\u{2067}abc\u{2069}\u{200F}\u{2028}x\n");
}

/// #2556 self-review: a draft's recipient name keeps RLM in a
/// right-to-left name, but no isolate or embedding, even one left open,
/// can reach the `<email>` after it (#1775); a line separator becomes a
/// space.
#[test]
fn a_draft_recipient_keeps_its_marks_but_no_isolate() {
    let fields = fields_of(
        "From: ann@example.org\r\n\
        To: =?utf-8?q?=D7=A9=E2=80=8F=E2=81=A7x=E2=81=A9=E2=80=A8Co?= <a@example.org>,\r\n \
        =?utf-8?q?=E2=81=A7Bob?= <bob@example.org>,\r\n \
        =?utf-8?q?=E2=80=ABAudit?= <audit@example.org>\r\n\
        Subject: x\r\n\r\nbody\r\n"
            .as_bytes(),
    );
    assert_eq!(
        fields.to,
        [
            "\"\u{5E9}\u{200F}x Co\" <a@example.org>",
            "Bob <bob@example.org>",
            "Audit <audit@example.org>",
        ]
    );
}

/// #975, #989 review: this device's server copy carries the text and formatting but not the files
/// (they stay in the local draft, so no oversized APPEND and no re-upload per autosave). A copy
/// another client wrote with files opens here with them, byte for byte.
#[tokio::test]
async fn the_server_copy_has_no_files_and_another_clients_copy_opens_with_them() {
    use mailcrane_mime::richtext::{Block, RichDoc, Span};
    let imap = fake(&[], true).await;
    let store = Store::open_in_memory().expect("store");
    let account = setup(&imap, &store).await;
    let binary: Vec<u8> = (0..=255u8).cycle().take(5_000).collect();
    let rich = RichDoc {
        blocks: vec![Block::Paragraph(vec![Span {
            text: "Bold words".into(),
            bold: true,
            ..Span::default()
        }])],
    };
    let saved = DraftFields {
        rich_json: Some(fields::rich_to_json(&rich)),
        attachments: vec![
            mailcrane_store::DraftAttachment {
                filename: "photo.bin".into(),
                mime_type: "application/octet-stream".into(),
                bytes: binary.clone(),
            },
            mailcrane_store::DraftAttachment {
                filename: "a.txt".into(),
                mime_type: "text/plain".into(),
                bytes: b"plain\r\n".to_vec(),
            },
        ],
        ..fields("Bold words")
    };
    save_draft(&store, account, None, &saved, NOW).expect("saved");
    assert_eq!(upload(&imap, &store, account, NOW).await.uploaded, 1);
    let live = live_drafts(&imap).await;
    assert_eq!(live.len(), 1);
    assert!(
        live[0].1.contains("<b>Bold words</b>"),
        "the HTML part is in the copy"
    );
    assert!(!live[0].1.contains("photo.bin"), "no files in the copy");
    let local = store
        .list_drafts(account)
        .expect("list")
        .into_iter()
        .next()
        .expect("draft");
    assert_eq!(
        store
            .get_draft(local.id)
            .expect("read")
            .expect("kept")
            .fields
            .attachments,
        saved.attachments,
        "the local draft keeps them"
    );
    // Another client's draft with files.
    let foreign = mailcrane_mime::build_message(&mailcrane_mime::OutgoingMessage {
        from: Address {
            name: None,
            email: "alice@example.org".into(),
        },
        to: vec![],
        cc: vec![],
        bcc: vec![],
        subject: "From elsewhere".into(),
        body_text: "Elsewhere".into(),
        encoding: TransferEncoding::QuotedPrintable,
        in_reply_to: None,
        references: vec![],
        message_id: Some("elsewhere@example.org".into()),
        is_draft: true,
        attachments: saved
            .attachments
            .iter()
            .map(|a| mailcrane_mime::OutgoingAttachment {
                filename: a.filename.clone(),
                mime_type: a.mime_type.clone(),
                bytes: a.bytes.clone(),
            })
            .collect(),
        rich: None,
        priority: mailcrane_mime::Priority::Normal,
        report: None,
        request_read_receipt: false,
        calendar: None,
        autocrypt: None,
        reply_to: vec![],
    })
    .expect("built");
    imap.mailbox()
        .append("Drafts", foreign, vec!["\\Draft".into()])
        .await
        .expect("appended");

    // Another device: a fresh store syncs the Drafts folder and opens the copy.
    let other = Store::open_in_memory().expect("store");
    let account2 = setup(&imap, &other).await;
    let drafts_id = drafts_folder(&other, account2)
        .expect("read")
        .expect("drafts");
    let mut session = connect(&imap).await;
    {
        let listener = Events::default();
        let mut syncer = FolderSyncer::new(
            &other,
            &mut session,
            &listener,
            account2,
            SyncConfig::default(),
        );
        syncer.sync_folder(drafts_id).await.expect("sync");
        for message in other.list_messages(drafts_id, 10, 0).expect("list") {
            syncer.fetch_body(message.id).await.expect("body");
        }
    }
    session.logout().await;
    let messages = other.list_messages(drafts_id, 10, 0).expect("list");
    assert_eq!(messages.len(), 2);
    let open = |subject: &str| {
        let message = messages
            .iter()
            .find(|m| m.details.subject == subject)
            .expect("listed");
        let id = open_draft(&other, message.id, NOW).expect("opened");
        other.get_draft(id).expect("read").expect("kept").fields
    };
    let ours = open("Plans");
    assert_eq!(ours.body.trim_end(), "Bold words");
    assert!(ours.attachments.is_empty());
    let theirs = open("From elsewhere");
    assert_eq!(theirs.attachments, saved.attachments, "byte for byte");
}

/// #989 review: a saved forward whose original is gone (deleted, or moved away) is sent without
/// the original's files, not refused for ever.
#[test]
fn a_forward_whose_original_is_gone_still_sends() {
    let store = Store::open_in_memory().expect("store");
    let account = store
        .insert_account(&NewAccount {
            display_name: "Alice".into(),
            email: "alice@example.org".into(),
            imap_host: "localhost".into(),
            imap_port: 993,
            imap_security: Security::Tls,
            smtp_host: "localhost".into(),
            smtp_port: 465,
            smtp_security: Security::Tls,
            username: "alice@example.org".into(),
        })
        .expect("account");
    let draft = compose_of_fields(
        account,
        DraftFields {
            to: vec!["bob@example.net".into()],
            forward_of: Some(MessageId(424_242)),
            ..fields("Fwd")
        },
    );
    let built = crate::compose::build_for_sending(&store, &draft).expect("sent without them");
    assert!(String::from_utf8_lossy(&built.raw).contains("Fwd"));
}

#[test]
fn a_draft_holds_at_most_what_a_message_may_carry_and_its_files_go_with_it() {
    let dir = tempfile::tempdir().expect("dir");
    let path = dir.path().join("d.db");
    let store = Store::open(&path).expect("store");
    let account = store
        .insert_account(&NewAccount {
            display_name: "Alice".into(),
            email: "alice@example.org".into(),
            imap_host: "localhost".into(),
            imap_port: 993,
            imap_security: Security::Tls,
            smtp_host: "localhost".into(),
            smtp_port: 465,
            smtp_security: Security::Tls,
            username: "alice@example.org".into(),
        })
        .expect("account");
    let file = |len: usize| mailcrane_store::DraftAttachment {
        filename: "big".into(),
        mime_type: "application/octet-stream".into(),
        bytes: vec![7; len],
    };
    let half = mailcrane_store::MAX_DRAFT_ATTACHMENT_BYTES / 2;
    let fits = DraftFields {
        attachments: vec![file(half), file(half)],
        ..fields("x")
    };
    let id = save_draft(&store, account, None, &fits, NOW).expect("at the limit");
    assert_eq!(
        store.get_draft(id).expect("read").expect("kept").fields,
        fits
    );
    // Over the limit the text is still saved (#989 review): never lose what was typed. The last
    // attachments that fit stay with it, and a new draft has none.
    let over = DraftFields {
        attachments: vec![file(half), file(half + 1)],
        ..fields("typed after")
    };
    save_draft(&store, account, Some(id), &over, NOW).expect("text saved");
    let kept = store.get_draft(id).expect("read").expect("kept").fields;
    assert_eq!(kept.body, "typed after");
    // Only files of this version, as many as fit from the first: never the earlier version's.
    assert_eq!(kept.attachments, vec![file(half)]);
    let new_id = save_draft(&store, account, None, &over, NOW).expect("text saved");
    let new = store.get_draft(new_id).expect("read").expect("kept").fields;
    assert_eq!(new.body, "typed after");
    assert_eq!(new.attachments, vec![file(half)]);
    // A list never holds the files.
    assert!(store
        .list_drafts(account)
        .expect("list")
        .iter()
        .all(|d| d.fields.attachments.is_empty()));
    delete_draft(&store, new_id, NOW).expect("deleted");
    delete_draft(&store, id, NOW).expect("deleted");
    let left: i64 = rusqlite::Connection::open(&path)
        .expect("open")
        .query_row("SELECT count(*) FROM draft_attachments", [], |r| r.get(0))
        .expect("count");
    assert_eq!(
        left, 0,
        "deleting a draft (after sending it, too) removes its files"
    );
}

/// #1254: a saved draft whose From is changed to another account moves to
/// it: listed and uploaded there, and the first account's server copy is
/// queued for removal, so it doesn't linger in that Drafts folder.
#[tokio::test]
async fn changing_the_sender_moves_the_draft_to_that_account() {
    let imap = fake(&[], true).await;
    let store = Store::open_in_memory().expect("store");
    let account = setup(&imap, &store).await;
    let other = store
        .insert_account(&NewAccount {
            display_name: "Carol".into(),
            email: "carol@example.org".into(),
            imap_host: "localhost".into(),
            imap_port: 993,
            imap_security: Security::Tls,
            smtp_host: "localhost".into(),
            smtp_port: 587,
            smtp_security: Security::Starttls,
            username: "carol@example.org".into(),
        })
        .expect("second account");
    let id = save_draft(&store, account, None, &fields("First"), NOW).expect("saved");
    upload(&imap, &store, account, NOW).await;
    assert_eq!(live_drafts(&imap).await.len(), 1);

    let moved = save_draft(&store, other, Some(id), &fields("Moved"), NOW + 1).expect("saved");
    let draft = store.get_draft(moved).expect("read").expect("kept");
    assert_eq!(draft.account_id, other);
    assert_eq!(draft.fields, fields("Moved"));
    assert!(draft.dirty, "uploaded to the new account's Drafts");
    assert!(draft.message_id_header.ends_with("@example.org"));
    assert!(store.list_drafts(account).expect("list").is_empty());
    assert_eq!(store.list_drafts(other).expect("list").len(), 1);
    let ops = store.pending_ops(account).expect("ops");
    assert_eq!(ops.len(), 1);
    assert_eq!(ops[0].kind, mailcrane_store::OpKind::Expunge);

    let mut session = connect(&imap).await;
    replay(&store, &mut session, &Events::default(), account, NOW + 2)
        .await
        .expect("replay");
    session.logout().await;
    assert!(
        live_drafts(&imap).await.is_empty(),
        "gone from the first account"
    );

    // Saved again with the same account, it stays the same draft.
    let again = save_draft(&store, other, Some(moved), &fields("Again"), NOW + 3).expect("saved");
    assert_eq!(again, moved);
}

/// #1554 review: a move whose server-copy Expunge can't be queued changes nothing. The old draft
/// stays as it was, no copy is made, and the next save tries again. Before, the old row was
/// already gone and the undo deleted the new one too, losing the draft.
#[tokio::test]
async fn a_move_whose_expunge_cant_be_queued_changes_nothing() {
    let imap = fake(&[], true).await;
    let dir = tempfile::tempdir().expect("dir");
    let path = dir.path().join("d.db");
    let store = Store::open(&path).expect("store");
    let account = setup(&imap, &store).await;
    let other = store
        .insert_account(&NewAccount {
            display_name: "Carol".into(),
            email: "carol@example.org".into(),
            imap_host: "localhost".into(),
            imap_port: 993,
            imap_security: Security::Tls,
            smtp_host: "localhost".into(),
            smtp_port: 587,
            smtp_security: Security::Starttls,
            username: "carol@example.org".into(),
        })
        .expect("second account");
    let id = save_draft(&store, account, None, &fields("First"), NOW).expect("saved");
    upload(&imap, &store, account, NOW).await;
    rusqlite::Connection::open(&path)
        .expect("open")
        .execute_batch("CREATE TRIGGER no_ops BEFORE INSERT ON pending_ops BEGIN SELECT RAISE(ABORT, 'no ops'); END;")
        .expect("trigger");

    assert!(save_draft(&store, other, Some(id), &fields("Moved"), NOW + 1).is_err());
    let draft = store.get_draft(id).expect("read").expect("the draft stays");
    assert_eq!(draft.account_id, account);
    assert_eq!(draft.fields, fields("First"));
    assert!(
        store.list_drafts(other).expect("list").is_empty(),
        "no copy"
    );
    assert!(store.pending_ops(account).expect("ops").is_empty());
}

const OLD_ID: &str = "old1@example.org";

/// A server with Drafts holding another device's draft, Archive and (with
/// `trash`) Trash: the account set up, Drafts synced and the draft opened, as
/// tapping it in the Drafts list does (#1476).
async fn opened_from_drafts(trash: bool) -> (FakeImap, Store, AccountId, MessageId, DraftId) {
    let mut builder = FakeImap::builder()
        .user(USER, PASSWORD)
        .folder("INBOX", vec![])
        .folder("Drafts", vec![])
        .special_use("Drafts", "\\Drafts")
        .folder("Archive", vec![])
        .special_use("Archive", "\\Archive");
    if trash {
        builder = builder
            .folder("Trash", vec![])
            .special_use("Trash", "\\Trash");
    }
    let imap = builder.start().await.expect("starts");
    imap.mailbox()
        .append(
            "Drafts",
            format!(
                "From: alice@example.org\r\nTo: bob@example.net\r\nSubject: Old\r\n\
                 Message-ID: <{OLD_ID}>\r\n\r\nFrom another device\r\n"
            )
            .into_bytes(),
            vec!["\\Draft".into(), "\\Seen".into()],
        )
        .await
        .expect("appended");
    let store = Store::open_in_memory().expect("store");
    let account = setup(&imap, &store).await;
    let drafts_id = drafts_folder(&store, account)
        .expect("read")
        .expect("has drafts");
    let mut session = connect(&imap).await;
    {
        let listener = Events::default();
        let mut syncer = FolderSyncer::new(
            &store,
            &mut session,
            &listener,
            account,
            SyncConfig::default(),
        );
        syncer.sync_folder(drafts_id).await.expect("sync");
        let message = store.list_messages(drafts_id, 10, 0).expect("list")[0].id;
        syncer.fetch_body(message).await.expect("body");
    }
    session.logout().await;
    let message = store.list_messages(drafts_id, 10, 0).expect("list")[0].id;
    let id = open_draft(&store, message, NOW).expect("opened");
    (imap, store, account, message, id)
}

/// The draft's copies in `folder` on the server, not flagged `\Deleted`.
async fn copies_in(imap: &FakeImap, folder: &str) -> Vec<String> {
    imap.mailbox()
        .messages(folder)
        .await
        .into_iter()
        .filter(|m| !m.flags.iter().any(|f| f == "\\Deleted"))
        .map(|m| String::from_utf8_lossy(&m.raw).into_owned())
        .filter(|text| text.contains(OLD_ID))
        .collect()
}

async fn replay_and_upload(
    imap: &FakeImap,
    store: &Store,
    account: AccountId,
    now: i64,
) -> UploadReport {
    let mut session = connect(imap).await;
    replay(store, &mut session, &Events::default(), account, now)
        .await
        .expect("replay");
    session.logout().await;
    upload(imap, store, account, now).await
}

fn act(store: &Store, message: MessageId, action: crate::actions::Action) {
    crate::actions::apply_undoable_action(
        store,
        &[message],
        action,
        NOW + 2,
        NOW + 8,
        &Events::default(),
    )
    .expect("applied");
}

/// Closing compose saves the draft with its own fields, then it is deleted
/// from the Drafts list (#1476). It used to come back: the save made it
/// dirty, the delete only moved its copy, and the upload appended it again.
/// With an edit saved before the delete, the edit goes with it.
#[tokio::test]
async fn a_draft_deleted_from_the_drafts_list_stays_deleted() {
    for edited in [false, true] {
        let (imap, store, account, message, id) = opened_from_drafts(true).await;
        let mut fields = store.get_draft(id).expect("read").expect("kept").fields;
        if edited {
            fields.body = "Edited here".into();
        }
        save_draft(&store, account, Some(id), &fields, NOW + 1).expect("saved");
        act(&store, message, crate::actions::Action::Delete);

        replay_and_upload(&imap, &store, account, NOW + 10).await;
        // A later round changes nothing.
        let report = replay_and_upload(&imap, &store, account, NOW + 20).await;
        assert_eq!(report.uploaded, 0, "edited: {edited}");
        let drafts = copies_in(&imap, "Drafts").await;
        assert!(drafts.is_empty(), "edited: {edited}: {drafts:?}");
        let trash = copies_in(&imap, "Trash").await;
        assert_eq!(trash.len(), 1, "edited: {edited}");
        assert!(
            trash[0].contains("From another device"),
            "the local edit is dropped"
        );
        assert!(
            store.list_drafts(account).expect("list").is_empty(),
            "edited: {edited}"
        );
    }
}

/// While the delete is held for Undo, no upload sends its draft (#1476).
#[tokio::test]
async fn a_held_delete_uploads_nothing_for_its_draft() {
    let (imap, store, account, message, id) = opened_from_drafts(true).await;
    let mut fields = store.get_draft(id).expect("read").expect("kept").fields;
    fields.body = "Edited here".into();
    save_draft(&store, account, Some(id), &fields, NOW + 1).expect("saved");
    act(&store, message, crate::actions::Action::Delete);
    let report = replay_and_upload(&imap, &store, account, NOW + 3).await;
    assert_eq!((report.uploaded, report.remaining), (0, 0));
    let live = copies_in(&imap, "Drafts").await;
    assert_eq!(live.len(), 1);
    assert!(live[0].contains("From another device"), "nothing appended");
    assert!(copies_in(&imap, "Trash").await.is_empty());
}

/// Undo within the hold: the op goes, the copy stays in Drafts, the draft
/// stays, and its next edit uploads as before (#1476).
#[tokio::test]
async fn undoing_the_delete_keeps_the_draft() {
    let (imap, store, account, message, id) = opened_from_drafts(true).await;
    let fields = store.get_draft(id).expect("read").expect("kept").fields;
    save_draft(&store, account, Some(id), &fields, NOW + 1).expect("saved");
    act(&store, message, crate::actions::Action::Delete);
    assert!(crate::actions::undo(&store, message, &Events::default()).expect("undo"));
    replay_and_upload(&imap, &store, account, NOW + 10).await;
    assert_eq!(copies_in(&imap, "Drafts").await.len(), 1);
    assert!(copies_in(&imap, "Trash").await.is_empty());
    let kept: Vec<DraftId> = store
        .list_drafts(account)
        .expect("list")
        .iter()
        .map(|d| d.id)
        .collect();
    assert_eq!(kept, vec![id]);

    let mut edited = fields;
    edited.body = "Finished here".into();
    save_draft(&store, account, Some(id), &edited, NOW + 11).expect("saved");
    let report = upload(&imap, &store, account, NOW + 11).await;
    assert_eq!(report.uploaded, 1);
    let live = copies_in(&imap, "Drafts").await;
    assert_eq!(live.len(), 1);
    assert!(live[0].contains("Finished here"));
}

/// Edited from Local drafts after its copy was deleted (#1476 review): the
/// draft stays, nothing uploads while the delete holds the copy, so the old
/// copy still reaches Trash, and the edit uploads after it. With Undo instead,
/// the edit replaces the copy in Drafts.
#[tokio::test]
async fn a_draft_edited_after_its_copy_is_deleted_uploads_after_the_delete() {
    for undone in [false, true] {
        let (imap, store, account, message, id) = opened_from_drafts(true).await;
        act(&store, message, crate::actions::Action::Delete);
        let mut fields = store.get_draft(id).expect("read").expect("kept").fields;
        fields.body = "Still writing".into();
        save_draft(&store, account, Some(id), &fields, NOW + 3).expect("saved");
        let report = upload(&imap, &store, account, NOW + 4).await;
        assert_eq!(report.uploaded, 0, "undone: {undone}");
        if undone {
            assert!(crate::actions::undo(&store, message, &Events::default()).expect("undo"));
        }
        replay_and_upload(&imap, &store, account, NOW + 10).await;
        let drafts = copies_in(&imap, "Drafts").await;
        assert_eq!(drafts.len(), 1, "undone: {undone}");
        assert!(drafts[0].contains("Still writing"), "undone: {undone}");
        let trash = copies_in(&imap, "Trash").await;
        assert_eq!(trash.len(), usize::from(!undone), "undone: {undone}");
        let kept: Vec<DraftId> = store
            .list_drafts(account)
            .expect("list")
            .iter()
            .map(|d| d.id)
            .collect();
        assert_eq!(kept, vec![id], "undone: {undone}");
    }
}

/// A move to another folder, Archive, and a delete for good (no Trash, so
/// an expunge) out of Drafts retire the draft too (#1476).
#[tokio::test]
async fn moving_archiving_or_expunging_a_draft_retires_it() {
    for case in ["move", "archive", "expunge"] {
        let (imap, store, account, message, id) = opened_from_drafts(case != "expunge").await;
        let mut fields = store.get_draft(id).expect("read").expect("kept").fields;
        fields.body = "Edited here".into();
        save_draft(&store, account, Some(id), &fields, NOW + 1).expect("saved");
        let action = match case {
            "move" => {
                let inbox = store
                    .list_folders(account)
                    .expect("folders")
                    .into_iter()
                    .find(|f| f.details.remote_name == "INBOX")
                    .expect("inbox");
                crate::actions::Action::Move { to: inbox.id }
            }
            "archive" => crate::actions::Action::Archive,
            _ => crate::actions::Action::Delete,
        };
        act(&store, message, action);
        replay_and_upload(&imap, &store, account, NOW + 10).await;
        assert!(copies_in(&imap, "Drafts").await.is_empty(), "{case}");
        let elsewhere = match case {
            "move" => copies_in(&imap, "INBOX").await.len(),
            "archive" => copies_in(&imap, "Archive").await.len(),
            _ => 0,
        };
        assert_eq!(elsewhere, usize::from(case != "expunge"), "{case}");
        assert!(
            store.list_drafts(account).expect("list").is_empty(),
            "{case}"
        );
    }
}

/// Snoozing a message in Drafts (the spec's "same root cause" check): the
/// move goes through the snooze, not the action queue, so the draft stays
/// as it is, clean, and no upload adds a copy (#1476).
#[tokio::test]
async fn snoozing_a_draft_keeps_it_and_uploads_nothing() {
    let (imap, store, account, message, id) = opened_from_drafts(true).await;
    let fields = store.get_draft(id).expect("read").expect("kept").fields;
    save_draft(&store, account, Some(id), &fields, NOW + 1).expect("saved");
    crate::snooze::snooze(&store, &[message], NOW + 3_600, &Events::default()).expect("snoozed");
    let report = upload(&imap, &store, account, NOW + 2).await;
    assert_eq!(report.uploaded, 0);
    let draft = store.get_draft(id).expect("read").expect("kept");
    assert!(!draft.dirty);
    assert_eq!(copies_in(&imap, "Drafts").await.len(), 1);
}

/// Saving a draft with the fields it has changes nothing; one changed
/// character makes a new version to upload (#1476).
#[tokio::test]
async fn saving_unchanged_fields_keeps_the_version() {
    let (_imap, store, account, _, id) = opened_from_drafts(true).await;
    let before = store.get_draft(id).expect("read").expect("kept");
    save_draft(&store, account, Some(id), &before.fields, NOW + 1).expect("saved");
    let after = store.get_draft(id).expect("read").expect("kept");
    assert_eq!((after.version, after.dirty), (before.version, false));
    let mut changed = before.fields.clone();
    changed.subject.push('!');
    save_draft(&store, account, Some(id), &changed, NOW + 2).expect("saved");
    let after = store.get_draft(id).expect("read").expect("kept");
    assert_eq!((after.version, after.dirty), (before.version + 1, true));
}

/// #1284: a draft's server copy carries the sender name as it is now, so
/// a name changed in settings reaches the copy on its next upload.
#[test]
fn a_draft_copy_takes_the_new_sender_name() {
    let store = Store::open_in_memory().expect("store");
    let account = store
        .insert_account(&NewAccount {
            display_name: "Alice".into(),
            email: "alice@example.org".into(),
            imap_host: "localhost".into(),
            imap_port: 993,
            imap_security: Security::Tls,
            smtp_host: "localhost".into(),
            smtp_port: 465,
            smtp_security: Security::Tls,
            username: "alice@example.org".into(),
        })
        .expect("account");
    let id = save_draft(&store, account, None, &fields("Hi"), NOW).expect("saved");
    let from = |store: &Store| {
        let draft = store.get_draft(id).expect("read").expect("kept");
        let raw = message_bytes(store, &draft, NOW).expect("built");
        let parsed = mailcrane_mime::parse_message(&raw).expect("parsed");
        parsed
            .from
            .into_iter()
            .map(|a| (a.name, a.email))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        from(&store),
        vec![(Some("Alice".into()), "alice@example.org".into())]
    );
    crate::account::display_name::set_display_name(&store, account, "Alice Example")
        .expect("renamed");
    assert_eq!(
        from(&store),
        vec![(Some("Alice Example".into()), "alice@example.org".into())]
    );
}

/// #1775 review: a name stored before setup refused bidi overrides doesn't
/// reach the From of the copy uploaded to Drafts, and neither do RLM or ALM
/// in a name with no right-to-left letter.
#[test]
fn a_draft_copy_never_carries_a_reordering_name() {
    let store = Store::open_in_memory().expect("store");
    let account = store
        .insert_account(&NewAccount {
            display_name: "Alice \u{202E}moc\u{2066}".into(),
            email: "alice@example.org".into(),
            imap_host: "localhost".into(),
            imap_port: 993,
            imap_security: Security::Tls,
            smtp_host: "localhost".into(),
            smtp_port: 465,
            smtp_security: Security::Tls,
            username: "alice@example.org".into(),
        })
        .expect("account");
    let id = save_draft(&store, account, None, &fields("Hi"), NOW).expect("saved");
    let from = |store: &Store| {
        let draft = store.get_draft(id).expect("read").expect("kept");
        let raw = message_bytes(store, &draft, NOW).expect("built");
        let parsed = mailcrane_mime::parse_message(&raw).expect("parsed");
        parsed
            .from
            .into_iter()
            .map(|a| (a.name, a.email))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        from(&store),
        vec![(Some("Alice moc".into()), "alice@example.org".into())]
    );
    store
        .set_account_display_name(account, "\u{200F}com\u{200F}.\u{200F}bank")
        .expect("stored");
    assert_eq!(
        from(&store),
        vec![(Some("com.bank".into()), "alice@example.org".into())]
    );
}

/// Uploads through a server that carries out the first APPEND and drops the
/// connection before its OK (#2205).
async fn upload_losing_the_append_ok(
    imap: &FakeImap,
    store: &Store,
    account: AccountId,
    now: i64,
) -> UploadReport {
    let lost = flaky(imap, &[Fault::DropAfterCommandOnce("APPEND".into())]).await;
    let report = upload(&lost, store, account, now).await;
    assert_eq!(
        (report.uploaded, report.remaining),
        (0, 1),
        "the OK was lost"
    );
    report
}

/// Long enough for any back-off after one failed attempt.
const LATER: i64 = NOW + 100_000;

#[tokio::test]
async fn a_lost_append_ok_on_an_edit_leaves_one_copy_and_no_conflict() {
    for quirks in [vec![], vec![Quirk::NoUidplus]] {
        let imap = fake(&quirks, true).await;
        let store = Store::open_in_memory().expect("store");
        let account = setup(&imap, &store).await;
        let id = save_draft(&store, account, None, &fields("Version one"), NOW).expect("saved");
        assert_eq!(upload(&imap, &store, account, NOW).await.uploaded, 1);
        save_draft(&store, account, Some(id), &fields("Version two"), NOW + 5).expect("saved");
        upload_losing_the_append_ok(&imap, &store, account, NOW + 5).await;

        let report = upload(&imap, &store, account, LATER).await;
        assert_eq!((report.uploaded, report.conflicts), (1, 0), "{quirks:?}");
        let live = live_drafts(&imap).await;
        assert_eq!(live.len(), 1, "{quirks:?}: {live:?}");
        assert!(live[0].1.contains("Version two"));
        let drafts = store.list_drafts(account).expect("list");
        assert_eq!(drafts.len(), 1, "{quirks:?}: no conflict draft");
        assert_eq!(drafts[0].server_uid, Some(live[0].0));
        assert!(!drafts[0].dirty);
    }
}

/// Another device saves the same draft (same Message-ID) as its own copy.
async fn append_theirs(imap: &FakeImap, store: &Store, id: DraftId) {
    let draft = store.get_draft(id).expect("read").expect("kept");
    let theirs = format!(
        "From: alice@example.org\r\nTo: dan@example.org\r\nSubject: Plans\r\nMessage-ID: <{}>\r\n\r\nTheirs\r\n",
        draft.message_id_header
    );
    imap.mailbox()
        .append("Drafts", theirs.into_bytes(), vec!["\\Draft".into()])
        .await
        .expect("appended");
}

#[tokio::test]
async fn another_devices_copy_above_the_floor_stays_a_conflict() {
    // #2205 review: a copy above the floor that this install didn't send is
    // neither adopted nor deleted as a leftover.
    for quirks in [vec![], vec![Quirk::NoUidplus]] {
        let imap = fake(&quirks, true).await;
        let store = Store::open_in_memory().expect("store");
        let account = setup(&imap, &store).await;
        let id = save_draft(&store, account, None, &fields("Version one"), NOW).expect("saved");
        assert_eq!(upload(&imap, &store, account, NOW).await.uploaded, 1);
        save_draft(&store, account, Some(id), &fields("Version two"), NOW + 5).expect("saved");
        upload_losing_the_append_ok(&imap, &store, account, NOW + 5).await;
        append_theirs(&imap, &store, id).await;

        let report = upload(&imap, &store, account, LATER).await;
        assert_eq!((report.uploaded, report.conflicts), (1, 1), "{quirks:?}");
        let live = live_drafts(&imap).await;
        assert_eq!(live.len(), 2, "{quirks:?}: {live:?}");
        assert!(live.iter().any(|(_, t)| t.contains("Theirs")), "{quirks:?}");
        let mine: Vec<_> = live
            .iter()
            .filter(|(_, t)| t.contains("Version two"))
            .collect();
        assert_eq!(mine.len(), 1, "{quirks:?}: one copy of ours");
        let draft = store.get_draft(id).expect("read").expect("kept");
        assert_eq!(draft.server_uid, Some(mine[0].0), "{quirks:?}");
        let drafts = store.list_drafts(account).expect("list");
        assert_eq!(
            drafts.iter().filter(|d| d.is_conflict).count(),
            1,
            "{quirks:?}"
        );
    }
}

#[tokio::test]
async fn another_devices_copy_outlives_a_deleted_drafts_leftover() {
    let imap = fake(&[], true).await;
    let store = Store::open_in_memory().expect("store");
    let account = setup(&imap, &store).await;
    let id = save_draft(&store, account, None, &fields("Mine"), NOW).expect("saved");
    upload_losing_the_append_ok(&imap, &store, account, NOW).await;
    append_theirs(&imap, &store, id).await;
    store.delete_draft(id).expect("deleted");

    upload(&imap, &store, account, LATER).await;
    let live = live_drafts(&imap).await;
    assert_eq!(live.len(), 1, "{live:?}");
    assert!(live[0].1.contains("Theirs"), "only our leftover goes");
}

#[tokio::test]
async fn a_leftover_flagged_deleted_is_not_taken_as_the_upload() {
    // #2205 review: without UID EXPUNGE a copy this code flagged stays until
    // someone expunges; adopting it would leave the draft with no copy.
    let imap = fake(&[Quirk::NoUidplus], true).await;
    let store = Store::open_in_memory().expect("store");
    let account = setup(&imap, &store).await;
    let id = save_draft(&store, account, None, &fields("Version one"), NOW).expect("saved");
    assert_eq!(upload(&imap, &store, account, NOW).await.uploaded, 1);
    save_draft(&store, account, Some(id), &fields("Version two"), NOW + 5).expect("saved");
    upload_losing_the_append_ok(&imap, &store, account, NOW + 5).await;
    let flagged = live_drafts(&imap)
        .await
        .into_iter()
        .find(|(_, t)| t.contains("Version two"))
        .map(|(uid, _)| uid)
        .expect("the lost OK's copy");
    imap.mailbox()
        .store_flag("Drafts", |uid| uid == flagged, "\\Deleted", true)
        .await;

    let report = upload(&imap, &store, account, LATER).await;
    assert_eq!((report.uploaded, report.conflicts), (1, 0));
    let live = live_drafts(&imap).await;
    assert_eq!(live.len(), 1, "{live:?}");
    assert!(live[0].1.contains("Version two"));
    assert_ne!(live[0].0, flagged, "appended again");
    let draft = store.get_draft(id).expect("read").expect("kept");
    assert_eq!(draft.server_uid, Some(live[0].0));
    assert!(!draft.dirty);
}

#[tokio::test]
async fn a_lost_append_ok_on_a_new_draft_is_adopted_not_appended_again() {
    for quirks in [vec![], vec![Quirk::NoUidplus]] {
        let imap = fake(&quirks, true).await;
        let store = Store::open_in_memory().expect("store");
        let account = setup(&imap, &store).await;
        let id = save_draft(&store, account, None, &fields("Only version"), NOW).expect("saved");
        upload_losing_the_append_ok(&imap, &store, account, NOW).await;
        assert_eq!(live_drafts(&imap).await.len(), 1, "the server stored it");

        let retry = fake_sharing(&imap, &quirks).await;
        assert_eq!(upload(&retry, &store, account, LATER).await.uploaded, 1);
        let received = retry.received_commands().await;
        assert!(
            !received.iter().any(|c| c == "APPEND"),
            "{quirks:?}: {received:?}"
        );
        let live = live_drafts(&imap).await;
        assert_eq!(live.len(), 1, "{quirks:?}");
        let draft = store.get_draft(id).expect("read").expect("kept");
        assert_eq!(draft.server_uid, Some(live[0].0));
        assert!(!draft.dirty);
    }
}

#[tokio::test]
async fn an_edit_after_a_lost_append_ok_replaces_the_leftover() {
    for uploaded_first in [false, true] {
        let imap = fake(&[], true).await;
        let store = Store::open_in_memory().expect("store");
        let account = setup(&imap, &store).await;
        let id = save_draft(&store, account, None, &fields("Version one"), NOW).expect("saved");
        if uploaded_first {
            assert_eq!(upload(&imap, &store, account, NOW).await.uploaded, 1);
            save_draft(&store, account, Some(id), &fields("Version two"), NOW + 1).expect("saved");
        }
        upload_losing_the_append_ok(&imap, &store, account, NOW + 1).await;
        save_draft(&store, account, Some(id), &fields("Version three"), NOW + 2).expect("saved");
        // A second lost OK, for the new version.
        upload_losing_the_append_ok(&imap, &store, account, LATER).await;

        let report = upload(&imap, &store, account, LATER * 2).await;
        assert_eq!(
            (report.uploaded, report.conflicts),
            (1, 0),
            "{uploaded_first}"
        );
        let live = live_drafts(&imap).await;
        assert_eq!(live.len(), 1, "{uploaded_first}: {live:?}");
        assert!(live[0].1.contains("Version three"));
        assert_eq!(store.list_drafts(account).expect("list").len(), 1);
    }
}

#[tokio::test]
async fn a_renumbered_drafts_folder_voids_the_floor() {
    let imap = fake(&[], true).await;
    let store = Store::open_in_memory().expect("store");
    let account = setup(&imap, &store).await;
    save_draft(&store, account, None, &fields("Only version"), NOW).expect("saved");
    upload_losing_the_append_ok(&imap, &store, account, NOW).await;
    imap.mailbox().set_uidvalidity(7);

    let retry = fake_sharing(&imap, &[]).await;
    assert_eq!(upload(&retry, &store, account, LATER).await.uploaded, 1);
    let received = retry.received_commands().await;
    assert!(
        received.iter().any(|c| c == "APPEND"),
        "nothing adopted: {received:?}"
    );
    // The leftover goes, as before the floor.
    let live = live_drafts(&imap).await;
    assert_eq!(live.len(), 1, "{live:?}");
    assert_eq!(store.list_drafts(account).expect("list").len(), 1);
}

/// A second server on `imap`'s mailbox, with its own command log.
async fn fake_sharing(imap: &FakeImap, quirks: &[Quirk]) -> FakeImap {
    let mut builder = FakeImap::builder()
        .mailbox(imap.mailbox().clone())
        .user(USER, PASSWORD)
        .special_use("Drafts", "\\Drafts");
    for q in quirks {
        builder = builder.quirk(*q);
    }
    builder.start().await.expect("starts")
}

/// Discarded or sent after a lost APPEND OK: with the draft gone, the copy
/// that OK left still goes at the next upload, not orphaned (#2205).
#[tokio::test]
async fn a_draft_deleted_after_a_lost_append_ok_leaves_no_copy() {
    for uploaded_first in [false, true] {
        let imap = fake(&[], true).await;
        let store = Store::open_in_memory().expect("store");
        let account = setup(&imap, &store).await;
        let id = save_draft(&store, account, None, &fields("Version one"), NOW).expect("saved");
        if uploaded_first {
            assert_eq!(upload(&imap, &store, account, NOW).await.uploaded, 1);
            save_draft(&store, account, Some(id), &fields("Version two"), NOW + 1).expect("saved");
        }
        upload_losing_the_append_ok(&imap, &store, account, NOW + 1).await;
        delete_draft(&store, id, NOW + 2).expect("deleted");

        replay_and_upload(&imap, &store, account, LATER).await;
        let live = live_drafts(&imap).await;
        assert!(live.is_empty(), "{uploaded_first}: {live:?}");
        assert!(store
            .draft_upload_leftovers(account)
            .expect("read")
            .is_empty());
    }
}

/// Deleted from the Drafts folder after a lost APPEND OK of an edit: the
/// delete retires the draft with its old copy (#1476), and the leftover of
/// the edit goes too (#2205).
#[tokio::test]
async fn a_draft_retired_by_its_delete_after_a_lost_append_ok_leaves_no_copy() {
    let (imap, store, account, message, id) = opened_from_drafts(true).await;
    let mut edited = store.get_draft(id).expect("read").expect("kept").fields;
    edited.body = "Edited here".into();
    save_draft(&store, account, Some(id), &edited, NOW + 1).expect("saved");
    upload_losing_the_append_ok(&imap, &store, account, NOW + 1).await;
    assert_eq!(copies_in(&imap, "Drafts").await.len(), 2, "old and lost");
    act(&store, message, crate::actions::Action::Delete);

    replay_and_upload(&imap, &store, account, LATER).await;
    assert!(store.get_draft(id).expect("read").is_none(), "retired");
    let left = copies_in(&imap, "Drafts").await;
    assert!(left.is_empty(), "{left:?}");
    assert_eq!(copies_in(&imap, "Trash").await.len(), 1);
}

/// Sent after a lost APPEND OK, then the send undone: the restored draft
/// keeps the Message-ID (#1042) and takes over the leftover, which its upload
/// replaces: one copy, no conflict draft (#2205).
#[tokio::test]
async fn an_undone_send_after_a_lost_append_ok_leaves_one_copy() {
    // Uploaded before, the restored draft gets its old copy back: the lost
    // OK's copy must still not become a conflict draft (#2205 review).
    for uploaded_first in [false, true] {
        let imap = fake(&[], true).await;
        let store = Store::open_in_memory().expect("store");
        let account = setup(&imap, &store).await;
        let typed = DraftFields {
            to: vec!["Bob <bob@example.net>".into()],
            ..fields("Sent then undone")
        };
        let id = save_draft(&store, account, None, &typed, NOW).expect("saved");
        let typed = if uploaded_first {
            assert_eq!(upload(&imap, &store, account, NOW).await.uploaded, 1);
            let edited = DraftFields {
                subject: "Sent then undone, edited".into(),
                ..typed
            };
            save_draft(&store, account, Some(id), &edited, NOW + 1).expect("saved");
            edited
        } else {
            typed
        };
        upload_losing_the_append_ok(&imap, &store, account, NOW + 1).await;
        let compose = compose_of_fields(account, typed);
        let queued =
            crate::outbox::enqueue_from_draft(&store, &compose, Some(id), NOW + 10, NOW + 2)
                .expect("queued");
        delete_draft(&store, id, NOW + 2).expect("deleted");
        crate::outbox::undo_send(&store, queued, NOW + 3)
            .expect("undo")
            .expect("in time");

        // As a sync does: the queued expunge of the old copy first (#1476).
        let report = replay_and_upload(&imap, &store, account, LATER).await;
        assert_eq!(
            (report.uploaded, report.conflicts),
            (1, 0),
            "{uploaded_first}"
        );
        let live = live_drafts(&imap).await;
        assert_eq!(live.len(), 1, "{uploaded_first}: {live:?}");
        let drafts = store.list_drafts(account).expect("list");
        assert_eq!(drafts.len(), 1, "{uploaded_first}");
        assert_eq!(drafts[0].server_uid, Some(live[0].0), "{uploaded_first}");
    }
}

#[tokio::test]
async fn a_refused_append_leaves_no_floor() {
    let imap = fake(&[], true).await;
    let store = Store::open_in_memory().expect("store");
    let account = setup(&imap, &store).await;
    let id = save_draft(&store, account, None, &fields("Over quota"), NOW).expect("saved");
    let refusing = flaky(
        &imap,
        &[Fault::RefuseCommand {
            folder: None,
            text: "APPEND".into(),
        }],
    )
    .await;
    let report = upload(&refusing, &store, account, NOW).await;
    assert_eq!((report.uploaded, report.remaining), (0, 1));
    assert_eq!(store.draft_upload_floor(id).expect("read"), None);
    assert!(live_drafts(&imap).await.is_empty());
}

#[tokio::test]
async fn a_leftover_the_server_keeps_refusing_does_not_hold_back_drafts() {
    let imap = fake(&[], true).await;
    let store = Store::open_in_memory().expect("store");
    let account = setup(&imap, &store).await;
    let gone = save_draft(&store, account, None, &fields("Deleted"), NOW).expect("saved");
    upload_losing_the_append_ok(&imap, &store, account, NOW).await;
    delete_draft(&store, gone, NOW + 1).expect("deleted");
    save_draft(&store, account, None, &fields("Still going"), NOW + 2).expect("saved");

    let refusing = flaky(
        &imap,
        &[Fault::RefuseCommand {
            folder: None,
            text: "STORE".into(),
        }],
    )
    .await;
    let report = upload(&refusing, &store, account, LATER).await;
    assert_eq!(report.uploaded, 1, "the new draft still goes");
    assert_eq!(
        store.draft_upload_leftovers(account).expect("read").len(),
        1,
        "kept for the next try"
    );
}

/// A leftover copy the server won't send (#2205 self-review) can't be
/// checked: the leftover is kept for next time, and the other drafts go.
#[tokio::test]
async fn a_leftover_copy_the_server_wont_send_is_kept_for_later() {
    let imap = fake(&[], true).await;
    let store = Store::open_in_memory().expect("store");
    let account = setup(&imap, &store).await;
    let gone = save_draft(&store, account, None, &fields("Deleted"), NOW).expect("saved");
    upload_losing_the_append_ok(&imap, &store, account, NOW).await;
    delete_draft(&store, gone, NOW + 1).expect("deleted");
    save_draft(&store, account, None, &fields("Still going"), NOW + 2).expect("saved");

    let refusing = flaky(
        &imap,
        &[Fault::RefuseCommand {
            folder: None,
            text: "BODY.PEEK[]".into(),
        }],
    )
    .await;
    let report = upload(&refusing, &store, account, LATER).await;
    assert_eq!(report.uploaded, 1, "the new draft still goes");
    assert_eq!(
        store.draft_upload_leftovers(account).expect("read").len(),
        1,
        "kept for the next try"
    );
    assert_eq!(
        live_drafts(&imap).await.len(),
        2,
        "nothing deleted unchecked"
    );
}

/// A live draft's own leftover the server answers `BODY[] NIL` for (#2476
/// review) stays ours: not deleted unchecked, not taken as another client's.
/// It goes to the leftovers with the floor, and a later pass, edited or
/// not, deletes it once it can read it, never importing it as a conflict.
#[tokio::test]
async fn a_live_drafts_leftover_answered_without_its_body_stays_ours() {
    for (uploaded_first, edit_after) in [(true, false), (true, true), (false, false), (false, true)]
    {
        let case = format!("uploaded_first {uploaded_first}, edit_after {edit_after}");
        let imap = fake(&[], true).await;
        let store = Store::open_in_memory().expect("store");
        let account = setup(&imap, &store).await;
        let id = save_draft(&store, account, None, &fields("Version one"), NOW).expect("saved");
        if uploaded_first {
            assert_eq!(upload(&imap, &store, account, NOW).await.uploaded, 1);
            save_draft(&store, account, Some(id), &fields("Version two"), NOW + 1).expect("saved");
        }
        upload_losing_the_append_ok(&imap, &store, account, NOW + 1).await;
        let leftover = live_drafts(&imap)
            .await
            .iter()
            .map(|(uid, _)| *uid)
            .max()
            .expect("the lost APPEND's copy");
        imap.mailbox().set_nil_body("Drafts", leftover, true).await;

        let report = upload(&imap, &store, account, LATER).await;
        assert_eq!((report.uploaded, report.conflicts), (1, 0), "{case}");
        let live = live_drafts(&imap).await;
        assert!(
            live.iter().any(|(uid, _)| *uid == leftover),
            "{case}: not deleted unchecked: {live:?}"
        );
        assert_eq!(live.len(), 2, "{case}: {live:?}");
        assert_eq!(
            store.draft_upload_leftovers(account).expect("read").len(),
            1,
            "{case}: kept for the next pass"
        );
        assert!(
            store.draft_upload_floor(id).expect("read").is_none(),
            "{case}"
        );
        let draft = store.get_draft(id).expect("read").expect("kept");
        assert!(!draft.dirty, "{case}");
        let own = draft.server_uid.expect("its copy");

        if edit_after {
            // The draft's own copy unreadable too: as the old copy, it still
            // goes; the leftover, still unread, stays a leftover.
            imap.mailbox().set_nil_body("Drafts", own, true).await;
            save_draft(
                &store,
                account,
                Some(id),
                &fields("Version three"),
                LATER + 1,
            )
            .expect("saved");
            let report = upload(&imap, &store, account, LATER * 2).await;
            assert_eq!((report.uploaded, report.conflicts), (1, 0), "{case}");
            let live = live_drafts(&imap).await;
            assert!(!live.iter().any(|(uid, _)| *uid == own), "{case}: {live:?}");
            assert_eq!(live.len(), 2, "{case}: {live:?}");
            assert_eq!(
                store.draft_upload_leftovers(account).expect("read").len(),
                1,
                "{case}"
            );
        }

        // Readable again: the next pass, with nothing else to upload, knows
        // it as ours and deletes it.
        imap.mailbox().set_nil_body("Drafts", leftover, false).await;
        let report = upload(&imap, &store, account, LATER * 3).await;
        assert_eq!(report.conflicts, 0, "{case}");
        let live = live_drafts(&imap).await;
        assert_eq!(live.len(), 1, "{case}: {live:?}");
        let want = if edit_after {
            "Version three"
        } else if uploaded_first {
            "Version two"
        } else {
            "Version one"
        };
        assert!(live[0].1.contains(want), "{case}: {live:?}");
        assert!(
            store
                .draft_upload_leftovers(account)
                .expect("read")
                .is_empty(),
            "{case}"
        );
        let drafts = store.list_drafts(account).expect("list");
        assert_eq!(drafts.len(), 1, "{case}: {drafts:?}");
        assert_eq!(drafts[0].server_uid, Some(live[0].0), "{case}");
    }
}

/// A leftover copy the server answers `BODY[] NIL` for (#2466) is kept
/// for later, as one it refuses is: not forgotten, nothing deleted.
#[tokio::test]
async fn a_leftover_copy_answered_without_its_body_is_kept_for_later() {
    let imap = fake(&[], true).await;
    let store = Store::open_in_memory().expect("store");
    let account = setup(&imap, &store).await;
    let gone = save_draft(&store, account, None, &fields("Deleted"), NOW).expect("saved");
    upload_losing_the_append_ok(&imap, &store, account, NOW).await;
    delete_draft(&store, gone, NOW + 1).expect("deleted");
    save_draft(&store, account, None, &fields("Still going"), NOW + 2).expect("saved");
    let copies = live_drafts(&imap).await;
    assert_eq!(copies.len(), 1, "the lost APPEND's copy");
    imap.mailbox()
        .set_nil_body("Drafts", copies[0].0, true)
        .await;

    let report = upload(&imap, &store, account, LATER).await;
    assert_eq!(report.uploaded, 1, "the new draft still goes");
    assert_eq!(
        store.draft_upload_leftovers(account).expect("read").len(),
        1,
        "kept for the next try"
    );
    assert_eq!(
        live_drafts(&imap).await.len(),
        2,
        "nothing deleted unchecked"
    );

    // Readable again: the next pass finds it ours and deletes it.
    imap.mailbox()
        .set_nil_body("Drafts", copies[0].0, false)
        .await;
    upload(&imap, &store, account, LATER + 1).await;
    assert!(store
        .draft_upload_leftovers(account)
        .expect("read")
        .is_empty());
    assert_eq!(live_drafts(&imap).await.len(), 1);
}

/// The APPEND went through but recording it kept failing (#2056): the next
/// pass adopts the copy, with no second APPEND and no conflict draft.
#[tokio::test]
async fn an_upload_whose_record_failed_is_adopted_next_time() {
    for quirks in [vec![], vec![Quirk::NoUidplus]] {
        let imap = fake(&quirks, true).await;
        let dir = tempfile::tempdir().expect("dir");
        let path = dir.path().join("m.db");
        let store = Store::open(&path).expect("store");
        let account = setup(&imap, &store).await;
        let id = save_draft(&store, account, None, &fields("Version one"), NOW).expect("saved");
        assert_eq!(upload(&imap, &store, account, NOW).await.uploaded, 1);
        save_draft(&store, account, Some(id), &fields("Version two"), NOW + 1).expect("saved");
        let db = rusqlite::Connection::open(&path).expect("open");
        db.execute_batch(
            "CREATE TRIGGER no_record BEFORE UPDATE OF server_uid ON drafts \
             BEGIN SELECT RAISE(ABORT, 'disk full'); END;",
        )
        .expect("trigger");
        let mut session = connect(&imap).await;
        assert!(upload_drafts(&store, &mut session, account, NOW + 2)
            .await
            .is_err());
        session.logout().await;
        assert_eq!(live_drafts(&imap).await.len(), 1, "{quirks:?}: stored");
        db.execute_batch("DROP TRIGGER no_record;").expect("drop");

        let retry = fake_sharing(&imap, &quirks).await;
        let report = upload(&retry, &store, account, LATER).await;
        assert_eq!((report.uploaded, report.conflicts), (1, 0), "{quirks:?}");
        let received = retry.received_commands().await;
        assert!(
            !received.iter().any(|c| c == "APPEND"),
            "{quirks:?}: {received:?}"
        );
        let live = live_drafts(&imap).await;
        assert_eq!(live.len(), 1, "{quirks:?}: {live:?}");
        assert!(live[0].1.contains("Version two"), "{quirks:?}");
        let draft = store.get_draft(id).expect("read").expect("kept");
        assert_eq!(draft.server_uid, Some(live[0].0), "{quirks:?}");
        assert!(!draft.dirty, "{quirks:?}");
    }
}

/// One leftover the server won't delete doesn't keep the later ones on the
/// server (#2205 review).
#[tokio::test]
async fn a_refused_leftover_does_not_hold_back_the_next_one() {
    let imap = fake(&[], true).await;
    let store = Store::open_in_memory().expect("store");
    let account = setup(&imap, &store).await;
    let first = save_draft(&store, account, None, &fields("First"), NOW).expect("saved");
    let first_id = store
        .get_draft(first)
        .expect("read")
        .expect("kept")
        .message_id_header;
    upload_losing_the_append_ok(&imap, &store, account, NOW).await;
    let refused = live_drafts(&imap).await[0].0;
    delete_draft(&store, first, NOW + 1).expect("deleted");
    // The first leftover's search gets no answer, so it stays; the second
    // draft's OK is lost too.
    let second = save_draft(&store, account, None, &fields("Second"), NOW + 2).expect("saved");
    let lost = flaky(
        &imap,
        &[
            Fault::EsearchUnreadableOnce(first_id.trim_matches(['<', '>']).into()),
            Fault::DropAfterCommandOnce("APPEND".into()),
        ],
    )
    .await;
    let report = upload(&lost, &store, account, NOW + 3).await;
    assert_eq!(
        (report.uploaded, report.remaining),
        (0, 1),
        "the OK was lost"
    );
    delete_draft(&store, second, NOW + 4).expect("deleted");
    assert_eq!(live_drafts(&imap).await.len(), 2, "two leftovers");
    assert_eq!(
        store.draft_upload_leftovers(account).expect("read").len(),
        2
    );

    let refusing = flaky(
        &imap,
        &[Fault::RefuseCommand {
            folder: None,
            text: format!("STORE {refused} "),
        }],
    )
    .await;
    upload(&refusing, &store, account, LATER).await;
    let live = live_drafts(&imap).await;
    assert_eq!(live.len(), 1, "{live:?}");
    assert_eq!(live[0].0, refused);
    assert_eq!(
        store.draft_upload_leftovers(account).expect("read").len(),
        1
    );
}

/// An S/MIME draft copy (the composed fixture, the shape `smime::encrypt_to_self` uploads,
/// #668) is opened with the S/MIME keys only (#2433). Without them it's `Locked`, never an empty
/// draft that could replace the real one, and never tried as OpenPGP. With keys but no
/// certificate of the account's own that it was encrypted to (another client's draft), it opens
/// as it did before: a draft that keeps its `smime.p7m` attached.
#[test]
fn an_smime_draft_copy_needs_the_smime_keys_and_another_clients_keeps_its_cms_attached() {
    let store = Store::open_in_memory().expect("store");
    let account = store
        .insert_account(&NewAccount {
            display_name: "Alice".into(),
            email: "alice@example.org".into(),
            imap_host: "localhost".into(),
            imap_port: 993,
            imap_security: Security::Tls,
            smtp_host: "localhost".into(),
            smtp_port: 465,
            smtp_security: Security::Tls,
            username: "alice@example.org".into(),
        })
        .expect("account");
    let composed = std::fs::read(format!(
        "{}/../../../tests/fixtures/mime/composed-smime-enveloped.eml",
        env!("CARGO_MANIFEST_DIR")
    ))
    .expect("fixture");
    assert!(!is_pgp_encrypted(&composed));
    assert!(fields_from_copy(&store, OwnKeys::default(), account, &composed, 0).is_none());

    let ops = mailcrane_smime::test_ops::TestKeyOps::new();
    let validator = mailcrane_smime::test_ops::TestChainValidator::new(Vec::new());
    let keys = OwnKeys {
        pgp: None,
        smime: Some(SmimeAccess {
            ops: &ops,
            validator: &validator,
        }),
    };
    let fields = fields_from_copy(&store, keys, account, &composed, 0).expect("opens");
    assert!(fields.body.trim().is_empty());
    assert!(!fields.security.encrypt);
    let files: Vec<(&str, &str)> = fields
        .attachments
        .iter()
        .map(|a| (a.filename.as_str(), a.mime_type.as_str()))
        .collect();
    assert_eq!(files, [("smime.p7m", "application/pkcs7-mime")]);
    assert!(fields.attachments.iter().all(|a| !a.bytes.is_empty()));
}

/// A server without UIDPLUS on `imap`'s mailbox whose search for the copy
/// just appended gets no answer (#2484), after every APPEND.
async fn losing_the_new_uid(imap: &FakeImap) -> FakeImap {
    FakeImap::builder()
        .mailbox(imap.mailbox().clone())
        .user(USER, PASSWORD)
        .special_use("Drafts", "\\Drafts")
        .quirk(Quirk::NoUidplus)
        .fault(Fault::SearchWithoutAnswerAfterAppend {
            text: "Message-ID".into(),
            times: usize::MAX,
        })
        .start()
        .await
        .expect("starts")
}

/// Uploads through [`losing_the_new_uid`]: the copy is stored, its UID
/// unknown. The draft is recorded as uploaded with the floor kept (#2484).
async fn upload_losing_the_new_uid(
    imap: &FakeImap,
    store: &Store,
    account: AccountId,
    id: DraftId,
    now: i64,
) {
    let lost = losing_the_new_uid(imap).await;
    let report = upload(&lost, store, account, now).await;
    assert_eq!((report.uploaded, report.remaining), (1, 0), "stored");
    let draft = store.get_draft(id).expect("read").expect("kept");
    assert_eq!(draft.server_uid, None, "its UID unknown");
    assert!(draft.server_folder_id.is_some());
    assert!(!draft.dirty);
    assert!(
        store.draft_upload_floor(id).expect("read").is_some(),
        "the floor is the copy's record"
    );
}

/// Same version uploaded again (path 1): the copy whose UID was unknown is
/// adopted, not appended again; a Drafts sync meanwhile doesn't take it as
/// another client's draft (path 8).
#[tokio::test]
async fn a_copy_whose_uid_was_unknown_is_adopted_by_the_next_upload() {
    let imap = fake(&[Quirk::NoUidplus], true).await;
    let dir = tempfile::tempdir().expect("dir");
    let path = dir.path().join("u.db");
    let store = Store::open(&path).expect("store");
    let account = setup(&imap, &store).await;
    let id = save_draft(&store, account, None, &fields("Only version"), NOW).expect("saved");
    upload_losing_the_new_uid(&imap, &store, account, id, NOW).await;
    assert_eq!(live_drafts(&imap).await.len(), 1);

    let drafts_id = drafts_folder(&store, account)
        .expect("read")
        .expect("has drafts");
    let mut session = connect(&imap).await;
    {
        let listener = Events::default();
        let mut syncer = FolderSyncer::new(
            &store,
            &mut session,
            &listener,
            account,
            SyncConfig::default(),
        );
        syncer.sync_folder(drafts_id).await.expect("sync");
    }
    session.logout().await;
    assert_eq!(store.list_drafts(account).expect("list").len(), 1);

    // Retried with the version unchanged, as after a failed record.
    rusqlite::Connection::open(&path)
        .expect("open")
        .execute_batch("UPDATE drafts SET dirty = 1, next_attempt_at = 0;")
        .expect("dirty again");
    let retry = fake_sharing(&imap, &[Quirk::NoUidplus]).await;
    let report = upload(&retry, &store, account, LATER).await;
    assert_eq!((report.uploaded, report.conflicts), (1, 0));
    let received = retry.received_commands().await;
    assert!(!received.iter().any(|c| c == "APPEND"), "{received:?}");
    let live = live_drafts(&imap).await;
    assert_eq!(live.len(), 1, "{live:?}");
    let draft = store.get_draft(id).expect("read").expect("kept");
    assert_eq!(draft.server_uid, Some(live[0].0));
    assert_eq!(store.draft_upload_floor(id).expect("read"), None);
    assert_eq!(store.list_drafts(account).expect("list").len(), 1);
}

/// An edit after an upload whose UID was unknown (path 2): the old copy goes,
/// the new one is the draft's.
#[tokio::test]
async fn an_edit_replaces_a_copy_whose_uid_was_unknown() {
    let imap = fake(&[Quirk::NoUidplus], true).await;
    let store = Store::open_in_memory().expect("store");
    let account = setup(&imap, &store).await;
    let id = save_draft(&store, account, None, &fields("Version one"), NOW).expect("saved");
    upload_losing_the_new_uid(&imap, &store, account, id, NOW).await;
    save_draft(&store, account, Some(id), &fields("Version two"), NOW + 1).expect("saved");

    let report = upload(&imap, &store, account, LATER).await;
    assert_eq!((report.uploaded, report.conflicts), (1, 0));
    let live = live_drafts(&imap).await;
    assert_eq!(live.len(), 1, "{live:?}");
    assert!(live[0].1.contains("Version two"));
    let draft = store.get_draft(id).expect("read").expect("kept");
    assert_eq!(draft.server_uid, Some(live[0].0));
    assert_eq!(store.draft_upload_floor(id).expect("read"), None);
}

/// Deleted, or moved to another account, after an upload whose UID was
/// unknown (paths 3 and 5): the floor goes to the leftovers and the copy
/// goes at the next pass, not orphaned.
#[tokio::test]
async fn a_draft_gone_after_its_uid_was_unknown_leaves_no_copy() {
    for moved in [false, true] {
        let imap = fake(&[Quirk::NoUidplus], true).await;
        let store = Store::open_in_memory().expect("store");
        let account = setup(&imap, &store).await;
        let id = save_draft(&store, account, None, &fields("Version one"), NOW).expect("saved");
        upload_losing_the_new_uid(&imap, &store, account, id, NOW).await;
        if moved {
            let other = store
                .insert_account(&NewAccount {
                    display_name: "Carol".into(),
                    email: "carol@example.org".into(),
                    imap_host: "localhost".into(),
                    imap_port: 993,
                    imap_security: Security::Tls,
                    smtp_host: "localhost".into(),
                    smtp_port: 587,
                    smtp_security: Security::Starttls,
                    username: "carol@example.org".into(),
                })
                .expect("second account");
            save_draft(&store, other, Some(id), &fields("Moved"), NOW + 1).expect("moved");
        } else {
            delete_draft(&store, id, NOW + 1).expect("deleted");
        }
        assert_eq!(
            store.draft_upload_leftovers(account).expect("read").len(),
            1,
            "moved {moved}"
        );

        replay_and_upload(&imap, &store, account, LATER).await;
        let live = live_drafts(&imap).await;
        assert!(live.is_empty(), "moved {moved}: {live:?}");
        assert!(store
            .draft_upload_leftovers(account)
            .expect("read")
            .is_empty());
    }
}

/// Sent after an upload whose UID was unknown, with the send undone or not
/// (path 4): sent, the copy goes; undone, the draft ends with one copy.
#[tokio::test]
async fn a_send_after_an_unknown_uid_leaves_no_stray_copy() {
    for undone in [false, true] {
        let imap = fake(&[Quirk::NoUidplus], true).await;
        let store = Store::open_in_memory().expect("store");
        let account = setup(&imap, &store).await;
        let typed = DraftFields {
            to: vec!["Bob <bob@example.net>".into()],
            ..fields("Sent")
        };
        let id = save_draft(&store, account, None, &typed, NOW).expect("saved");
        upload_losing_the_new_uid(&imap, &store, account, id, NOW).await;
        let compose = compose_of_fields(account, typed);
        let queued =
            crate::outbox::enqueue_from_draft(&store, &compose, Some(id), NOW + 10, NOW + 2)
                .expect("queued");
        delete_draft(&store, id, NOW + 2).expect("deleted");
        if undone {
            crate::outbox::undo_send(&store, queued, NOW + 3)
                .expect("undo")
                .expect("in time");
        }

        let retry = fake_sharing(&imap, &[Quirk::NoUidplus]).await;
        let report = replay_and_upload(&retry, &store, account, LATER).await;
        assert_eq!(report.conflicts, 0, "undone {undone}");
        let live = live_drafts(&imap).await;
        let drafts = store.list_drafts(account).expect("list");
        if undone {
            assert_eq!(live.len(), 1, "{live:?}");
            assert_eq!(drafts.len(), 1);
            assert_eq!(drafts[0].server_uid, Some(live[0].0));
        } else {
            assert!(live.is_empty(), "{live:?}");
            assert!(drafts.is_empty());
        }
    }
}

/// Another client's copy with the draft's Message-ID, beside our copy whose
/// UID was unknown (path 6): kept and imported as a conflict, never
/// flagged; ours goes with the edit.
#[tokio::test]
async fn another_clients_copy_beside_an_unknown_uid_stays_a_conflict() {
    let imap = fake(&[Quirk::NoUidplus], true).await;
    let store = Store::open_in_memory().expect("store");
    let account = setup(&imap, &store).await;
    let id = save_draft(&store, account, None, &fields("Version one"), NOW).expect("saved");
    upload_losing_the_new_uid(&imap, &store, account, id, NOW).await;
    append_theirs(&imap, &store, id).await;
    save_draft(&store, account, Some(id), &fields("Version two"), NOW + 1).expect("saved");

    let report = upload(&imap, &store, account, LATER).await;
    assert_eq!((report.uploaded, report.conflicts), (1, 1));
    let all = imap.mailbox().messages("Drafts").await;
    let theirs: Vec<_> = all
        .iter()
        .filter(|m| String::from_utf8_lossy(&m.raw).contains("Theirs"))
        .collect();
    assert_eq!(theirs.len(), 1, "not expunged");
    assert!(
        !theirs[0].flags.iter().any(|f| f == "\\Deleted"),
        "not flagged"
    );
    let live = live_drafts(&imap).await;
    assert_eq!(live.len(), 2, "{live:?}");
    assert!(
        !live.iter().any(|(_, t)| t.contains("Version one")),
        "ours went"
    );
    let drafts = store.list_drafts(account).expect("list");
    assert_eq!(drafts.iter().filter(|d| d.is_conflict).count(), 1);
}

/// The folder renumbered after an upload whose UID was unknown (path 7):
/// the floor is void, so no copy can be told to be ours and none is
/// deleted; the old copy is kept as a conflict draft, as the spec says.
#[tokio::test]
async fn a_renumbered_folder_deletes_no_copy_whose_uid_was_unknown() {
    let imap = fake(&[Quirk::NoUidplus], true).await;
    let store = Store::open_in_memory().expect("store");
    let account = setup(&imap, &store).await;
    let id = save_draft(&store, account, None, &fields("Version one"), NOW).expect("saved");
    upload_losing_the_new_uid(&imap, &store, account, id, NOW).await;
    imap.mailbox().set_uidvalidity(7);
    save_draft(&store, account, Some(id), &fields("Version two"), NOW + 1).expect("saved");

    let report = upload(&imap, &store, account, LATER).await;
    assert_eq!((report.uploaded, report.conflicts), (1, 1));
    let live = live_drafts(&imap).await;
    assert_eq!(live.len(), 2, "nothing deleted: {live:?}");
    assert_eq!(store.list_drafts(account).expect("list").len(), 2);
}

/// A row from before #2484 (copy's UID unknown, no floor at all) is
/// handled as before: its old copy is replaced, not made a conflict.
#[tokio::test]
async fn an_unknown_uid_from_an_older_build_is_replaced() {
    let imap = fake(&[Quirk::NoUidplus], true).await;
    let store = Store::open_in_memory().expect("store");
    let account = setup(&imap, &store).await;
    let id = save_draft(&store, account, None, &fields("Version one"), NOW).expect("saved");
    upload_losing_the_new_uid(&imap, &store, account, id, NOW).await;
    let folder = store
        .get_draft(id)
        .expect("read")
        .expect("kept")
        .server_folder_id;
    let folder = folder.expect("uploaded");
    store
        .draft_uploaded(id, 1, folder, None)
        .expect("as an older build wrote it");
    assert_eq!(store.draft_upload_floor(id).expect("read"), None);
    save_draft(&store, account, Some(id), &fields("Version two"), NOW + 1).expect("saved");

    let report = upload(&imap, &store, account, LATER).await;
    assert_eq!((report.uploaded, report.conflicts), (1, 0));
    let live = live_drafts(&imap).await;
    assert_eq!(live.len(), 1, "{live:?}");
    assert!(live[0].1.contains("Version two"));
}

/// A row from before #2484 whose next upload is interrupted (#2514 review):
/// the APPEND's lost OK leaves a floor, which is not the old copy's record,
/// so that copy still goes as before rather than come back as a conflict.
#[tokio::test]
async fn an_older_build_row_with_an_interrupted_append_still_replaces_its_copy() {
    let imap = fake(&[Quirk::NoUidplus], true).await;
    let store = Store::open_in_memory().expect("store");
    let account = setup(&imap, &store).await;
    let id = save_draft(&store, account, None, &fields("Version one"), NOW).expect("saved");
    upload_losing_the_new_uid(&imap, &store, account, id, NOW).await;
    let folder = store
        .get_draft(id)
        .expect("read")
        .expect("kept")
        .server_folder_id
        .expect("uploaded");
    store
        .draft_uploaded(id, 1, folder, None)
        .expect("as an older build wrote it");
    save_draft(&store, account, Some(id), &fields("Version two"), NOW + 1).expect("saved");
    upload_losing_the_append_ok(&imap, &store, account, NOW + 1).await;
    assert_eq!(live_drafts(&imap).await.len(), 2, "both versions stored");

    let retry = fake_sharing(&imap, &[Quirk::NoUidplus]).await;
    let report = upload(&retry, &store, account, LATER).await;
    assert_eq!((report.uploaded, report.conflicts), (1, 0));
    let live = live_drafts(&imap).await;
    assert_eq!(live.len(), 1, "{live:?}");
    assert!(live[0].1.contains("Version two"));
    assert_eq!(store.list_drafts(account).expect("list").len(), 1);
}

/// A send undone after an upload whose UID was unknown, with another
/// client's copy of the draft saved meanwhile (#2514 review): that copy is
/// kept as a conflict, never expunged; ours is replaced.
#[tokio::test]
async fn an_undone_send_keeps_another_clients_copy_as_a_conflict() {
    let imap = fake(&[Quirk::NoUidplus], true).await;
    let store = Store::open_in_memory().expect("store");
    let account = setup(&imap, &store).await;
    let typed = DraftFields {
        to: vec!["Bob <bob@example.net>".into()],
        ..fields("Sent")
    };
    let id = save_draft(&store, account, None, &typed, NOW).expect("saved");
    upload_losing_the_new_uid(&imap, &store, account, id, NOW).await;
    append_theirs(&imap, &store, id).await;
    let compose = compose_of_fields(account, typed);
    let queued = crate::outbox::enqueue_from_draft(&store, &compose, Some(id), NOW + 10, NOW + 2)
        .expect("queued");
    delete_draft(&store, id, NOW + 2).expect("deleted");
    crate::outbox::undo_send(&store, queued, NOW + 3)
        .expect("undo")
        .expect("in time");

    let retry = fake_sharing(&imap, &[Quirk::NoUidplus]).await;
    let report = replay_and_upload(&retry, &store, account, LATER).await;
    assert_eq!(report.conflicts, 1);
    let live = live_drafts(&imap).await;
    assert_eq!(live.len(), 2, "{live:?}");
    assert_eq!(
        live.iter().filter(|(_, t)| t.contains("Theirs")).count(),
        1,
        "not expunged"
    );
    let drafts = store.list_drafts(account).expect("list");
    assert_eq!(drafts.len(), 2);
    assert_eq!(drafts.iter().filter(|d| d.is_conflict).count(), 1);
}

/// A SELECT with no UIDVALIDITY after an upload whose UID was unknown
/// (#2514 review): not a renumbered folder, so the upload waits with the
/// copy's record kept, and goes once UIDVALIDITY is back, replacing it.
#[tokio::test]
async fn no_uidvalidity_after_an_unknown_uid_waits() {
    let imap = fake(&[Quirk::NoUidplus], true).await;
    let store = Store::open_in_memory().expect("store");
    let account = setup(&imap, &store).await;
    let id = save_draft(&store, account, None, &fields("Version one"), NOW).expect("saved");
    upload_losing_the_new_uid(&imap, &store, account, id, NOW).await;
    let valid = imap.mailbox().uidvalidity();
    imap.mailbox().set_uidvalidity(0);
    save_draft(&store, account, Some(id), &fields("Version two"), NOW + 1).expect("saved");

    let report = upload(&imap, &store, account, LATER).await;
    assert_eq!(
        (report.uploaded, report.conflicts, report.remaining),
        (0, 0, 1)
    );
    assert_eq!(live_drafts(&imap).await.len(), 1, "nothing appended");
    assert!(
        store.draft_upload_floor(id).expect("read").is_some(),
        "kept"
    );
    assert_eq!(store.list_drafts(account).expect("list").len(), 1);

    imap.mailbox().set_uidvalidity(valid);
    let report = upload(&imap, &store, account, LATER * 2).await;
    assert_eq!((report.uploaded, report.conflicts), (1, 0));
    let live = live_drafts(&imap).await;
    assert_eq!(live.len(), 1, "{live:?}");
    assert!(live[0].1.contains("Version two"));
}

/// No UIDVALIDITY, so no floor can be written: the upload finishes as
/// before #2484 (clean, its copy's UID unknown), and the next edit
/// replaces that copy.
#[tokio::test]
async fn an_unknown_uid_with_no_floor_finishes_as_before() {
    let imap = fake(&[Quirk::NoUidplus], true).await;
    imap.mailbox().set_uidvalidity(0);
    let store = Store::open_in_memory().expect("store");
    let account = setup(&imap, &store).await;
    let id = save_draft(&store, account, None, &fields("Version one"), NOW).expect("saved");
    let lost = losing_the_new_uid(&imap).await;
    let report = upload(&lost, &store, account, NOW).await;
    assert_eq!((report.uploaded, report.remaining), (1, 0));
    assert_eq!(live_drafts(&imap).await.len(), 1, "stored");
    let draft = store.get_draft(id).expect("read").expect("kept");
    assert!(!draft.dirty, "not appended again on every pass");
    assert_eq!(draft.server_uid, None);
    assert_eq!(store.draft_upload_floor(id).expect("read"), None);

    save_draft(&store, account, Some(id), &fields("Version two"), NOW + 1).expect("saved");
    let report = upload(&imap, &store, account, LATER).await;
    assert_eq!((report.uploaded, report.conflicts), (1, 0));
    let live = live_drafts(&imap).await;
    assert_eq!(live.len(), 1, "{live:?}");
    assert!(live[0].1.contains("Version two"));
    let draft = store.get_draft(id).expect("read").expect("kept");
    assert_eq!(draft.server_uid, Some(live[0].0));
}

/// An upload with a leftover the server wouldn't send and its new copy's
/// UID unknown: the kept floor covers both, so a delete still takes both.
#[tokio::test]
async fn an_unread_leftover_and_an_unknown_uid_both_go_with_the_draft() {
    let imap = fake(&[Quirk::NoUidplus], true).await;
    let store = Store::open_in_memory().expect("store");
    let account = setup(&imap, &store).await;
    let id = save_draft(&store, account, None, &fields("Only version"), NOW).expect("saved");
    upload_losing_the_append_ok(&imap, &store, account, NOW).await;
    let leftover = live_drafts(&imap)
        .await
        .iter()
        .map(|(uid, _)| *uid)
        .max()
        .expect("the lost APPEND's copy");
    imap.mailbox().set_nil_body("Drafts", leftover, true).await;

    upload_losing_the_new_uid(&imap, &store, account, id, LATER).await;
    let live = live_drafts(&imap).await;
    assert_eq!(live.len(), 2, "the unread one is not deleted: {live:?}");

    imap.mailbox().set_nil_body("Drafts", leftover, false).await;
    delete_draft(&store, id, LATER + 1).expect("deleted");
    replay_and_upload(&imap, &store, account, LATER * 2).await;
    let live = live_drafts(&imap).await;
    assert!(live.is_empty(), "{live:?}");
}

/// Twenty edits, each upload's new UID unknown (path 11): the floor keeps at
/// most 16 hashes and the server at most one live copy each round.
#[tokio::test]
async fn many_unknown_uids_keep_the_floor_bounded_and_one_copy() {
    let imap = fake(&[Quirk::NoUidplus], true).await;
    let store = Store::open_in_memory().expect("store");
    let account = setup(&imap, &store).await;
    let id = save_draft(&store, account, None, &fields("Start"), NOW).expect("saved");
    for round in 0..20i64 {
        let now = NOW + round * 1000;
        let body = format!("Version {round}.");
        save_draft(&store, account, Some(id), &fields(&body), now).expect("saved");
        upload_losing_the_new_uid(&imap, &store, account, id, now).await;
        let floor = store.draft_upload_floor(id).expect("read").expect("kept");
        assert!(
            floor.hashes.len() <= 16,
            "round {round}: {}",
            floor.hashes.len()
        );
        let live = live_drafts(&imap).await;
        assert_eq!(live.len(), 1, "round {round}: {live:?}");
        assert!(live[0].1.contains(&body), "round {round}");
    }
    save_draft(&store, account, Some(id), &fields("Final"), LATER).expect("saved");
    let report = upload(&imap, &store, account, LATER).await;
    assert_eq!((report.uploaded, report.conflicts), (1, 0));
    let live = live_drafts(&imap).await;
    assert_eq!(live.len(), 1, "{live:?}");
    let draft = store.get_draft(id).expect("read").expect("kept");
    assert_eq!(draft.server_uid, Some(live[0].0));
    assert_eq!(store.draft_upload_floor(id).expect("read"), None);
}

/// A deleted draft whose lost APPEND left one copy on the server: its
/// leftover is in the store, its copy's UID returned (#2478).
async fn leftover_of_a_deleted_draft(imap: &FakeImap, store: &Store, account: AccountId) -> u32 {
    let gone = save_draft(store, account, None, &fields("Deleted"), NOW).expect("saved");
    upload_losing_the_append_ok(imap, store, account, NOW).await;
    delete_draft(store, gone, NOW + 1).expect("deleted");
    let copies = live_drafts(imap).await;
    assert_eq!(copies.len(), 1, "the lost APPEND's copy");
    assert_eq!(
        store.draft_upload_leftovers(account).expect("read").len(),
        1
    );
    copies[0].0
}

fn unread_passes(store: &Store, account: AccountId) -> Vec<u32> {
    store
        .draft_upload_leftovers(account)
        .expect("read")
        .iter()
        .map(|l| l.unread_passes)
        .collect()
}

fn deletes(commands: &[String]) -> Vec<&String> {
    commands
        .iter()
        .filter(|c| c.as_str() == "UID STORE" || c.ends_with("EXPUNGE"))
        .collect()
}

/// A leftover whose copy comes back unread on every pass (#2478): `BODY[]
/// NIL`, or the FETCH refused. Passes 1 to 4 keep it and count; pass 5
/// forgets it. The copy stays on the server, never flagged or expunged.
/// The count is in the store: each pass opens it again, as a restarted
/// app does.
#[tokio::test]
async fn a_leftover_unread_on_every_pass_is_forgotten_after_five() {
    for refused in [false, true] {
        let case = if refused {
            "FETCH refused"
        } else {
            "BODY[] NIL"
        };
        let imap = fake(&[], true).await;
        let dir = tempfile::tempdir().expect("dir");
        let path = dir.path().join("m.db");
        let store = Store::open(&path).expect("store");
        let account = setup(&imap, &store).await;
        let copy = leftover_of_a_deleted_draft(&imap, &store, account).await;
        assert_eq!(
            unread_passes(&store, account),
            vec![0],
            "{case}: starts at 0"
        );
        drop(store);
        let server = if refused {
            flaky(
                &imap,
                &[Fault::RefuseCommand {
                    folder: None,
                    text: "BODY.PEEK[]".into(),
                }],
            )
            .await
        } else {
            imap.mailbox().set_nil_body("Drafts", copy, true).await;
            fake_sharing(&imap, &[]).await
        };

        for pass in 1..=UNREAD_PASSES_MAX {
            let store = Store::open(&path).expect("reopened");
            let before = server.received_commands().await.len();
            upload(
                &server,
                &store,
                account,
                LATER + i64::from(pass) * UNREAD_PASS_SPACING,
            )
            .await;
            let received = server.received_commands().await;
            let this_pass = &received[before..];
            assert_eq!(
                this_pass
                    .iter()
                    .filter(|c| c.as_str() == "UID FETCH")
                    .count(),
                1,
                "{case}, pass {pass}: one FETCH per candidate: {this_pass:?}"
            );
            if pass < UNREAD_PASSES_MAX {
                assert_eq!(
                    unread_passes(&store, account),
                    vec![pass],
                    "{case}, pass {pass}"
                );
            } else {
                assert!(
                    unread_passes(&store, account).is_empty(),
                    "{case}: forgotten"
                );
            }
        }
        let received = server.received_commands().await;
        assert!(deletes(&received).is_empty(), "{case}: {received:?}");
        let live = live_drafts(&imap).await;
        assert_eq!(live.len(), 1, "{case}: left on the server");
        assert_eq!(live[0].0, copy, "{case}");

        // Forgotten: the next pass doesn't look for it again.
        let store = Store::open(&path).expect("reopened");
        let before = server.received_commands().await.len();
        upload(&server, &store, account, LATER * 2).await;
        let received = server.received_commands().await;
        assert!(
            !received[before..]
                .iter()
                .any(|c| c == "UID FETCH" || c == "UID SEARCH"),
            "{case}: {:?}",
            &received[before..]
        );
    }
}

/// #2517: 50 passes within one hour, the copy unread each time, count once:
/// a short outage doesn't use up the limit. A pass a spacing later counts
/// again; one with the clock gone back never does. The window is kept in the
/// store, read back from the row.
#[tokio::test]
async fn passes_within_the_spacing_count_once() {
    let imap = fake(&[], true).await;
    let store = Store::open_in_memory().expect("store");
    let account = setup(&imap, &store).await;
    let copy = leftover_of_a_deleted_draft(&imap, &store, account).await;
    imap.mailbox().set_nil_body("Drafts", copy, true).await;
    for minute in 0..50 {
        upload(&imap, &store, account, LATER + minute).await;
    }
    assert_eq!(
        unread_passes(&store, account),
        vec![1],
        "50 passes in an hour"
    );
    assert_eq!(live_drafts(&imap).await.len(), 1, "still there");

    // Exactly the spacing after the counted pass (LATER): counts.
    upload(&imap, &store, account, LATER + UNREAD_PASS_SPACING).await;
    assert_eq!(unread_passes(&store, account), vec![2]);
    // One second short of the next spacing: no.
    upload(&imap, &store, account, LATER + 2 * UNREAD_PASS_SPACING - 1).await;
    assert_eq!(unread_passes(&store, account), vec![2]);
    // The clock went back: no count, no panic.
    upload(&imap, &store, account, LATER - 10_000).await;
    assert_eq!(unread_passes(&store, account), vec![2], "clock back");
}

/// #2517: five passes each 61 minutes apart forget the leftover at the
/// fifth, not the fourth.
#[tokio::test]
async fn five_passes_an_hour_apart_forget_at_the_fifth() {
    let imap = fake(&[], true).await;
    let store = Store::open_in_memory().expect("store");
    let account = setup(&imap, &store).await;
    let copy = leftover_of_a_deleted_draft(&imap, &store, account).await;
    imap.mailbox().set_nil_body("Drafts", copy, true).await;
    for pass in 0..4 {
        upload(&imap, &store, account, LATER + pass * 61 * 60).await;
    }
    assert_eq!(
        unread_passes(&store, account),
        vec![4],
        "still there at the fourth"
    );
    upload(&imap, &store, account, LATER + 4 * 61 * 60).await;
    assert!(
        unread_passes(&store, account).is_empty(),
        "forgotten at the fifth"
    );
    assert_eq!(live_drafts(&imap).await.len(), 1, "its copy stays");
}

/// A live draft's own leftover unread on every pass (#2478 review): no
/// limit, it stays a leftover, so once the server sends the copy again it
/// is known as ours and deleted, never kept as a conflict draft.
#[tokio::test]
async fn a_live_drafts_leftover_unread_past_the_limit_never_becomes_a_conflict() {
    let imap = fake(&[], true).await;
    let store = Store::open_in_memory().expect("store");
    let account = setup(&imap, &store).await;
    let id = save_draft(&store, account, None, &fields("Version one"), NOW).expect("saved");
    upload_losing_the_append_ok(&imap, &store, account, NOW).await;
    let leftover = live_drafts(&imap)
        .await
        .iter()
        .map(|(uid, _)| *uid)
        .max()
        .expect("the lost APPEND's copy");
    imap.mailbox().set_nil_body("Drafts", leftover, true).await;

    for pass in 1..=UNREAD_PASSES_MAX + 1 {
        let report = upload(&imap, &store, account, LATER + i64::from(pass)).await;
        assert_eq!(report.conflicts, 0, "pass {pass}");
        assert_eq!(
            store.draft_upload_leftovers(account).expect("read").len(),
            1,
            "pass {pass}: kept"
        );
    }
    let received = imap.received_commands().await;
    assert!(deletes(&received).is_empty(), "{received:?}");

    // Readable again, and the draft edited: the old copies go, no conflict.
    imap.mailbox().set_nil_body("Drafts", leftover, false).await;
    save_draft(&store, account, Some(id), &fields("Version two"), LATER * 2).expect("saved");
    let report = upload(&imap, &store, account, LATER * 3).await;
    assert_eq!((report.uploaded, report.conflicts), (1, 0));
    let drafts = store.list_drafts(account).expect("list");
    assert_eq!(drafts.len(), 1, "no conflict draft: {drafts:?}");
    let live = live_drafts(&imap).await;
    assert_eq!(live.len(), 1, "{live:?}");
    assert!(live[0].1.contains("Version two"), "{live:?}");
    assert!(store
        .draft_upload_leftovers(account)
        .expect("read")
        .is_empty());
}

/// The server recovers on pass 3 (#2478): the copy is read, found ours and
/// deleted, and the leftover goes; the count it had doesn't matter.
#[tokio::test]
async fn a_leftover_read_again_on_pass_three_is_deleted() {
    let imap = fake(&[], true).await;
    let store = Store::open_in_memory().expect("store");
    let account = setup(&imap, &store).await;
    let copy = leftover_of_a_deleted_draft(&imap, &store, account).await;
    imap.mailbox().set_nil_body("Drafts", copy, true).await;
    upload(&imap, &store, account, LATER).await;
    upload(&imap, &store, account, LATER + UNREAD_PASS_SPACING).await;
    assert_eq!(unread_passes(&store, account), vec![2]);

    imap.mailbox().set_nil_body("Drafts", copy, false).await;
    upload(&imap, &store, account, LATER + 2 * UNREAD_PASS_SPACING).await;
    assert!(unread_passes(&store, account).is_empty());
    assert!(live_drafts(&imap).await.is_empty(), "deleted: it was ours");
}

/// A search with no answer (#1924) is not an unread copy: it doesn't count
/// toward the limit, and the leftover stays for as long as that lasts.
#[tokio::test]
async fn an_unanswered_search_does_not_count_toward_the_limit() {
    let imap = fake(&[], true).await;
    let store = Store::open_in_memory().expect("store");
    let account = setup(&imap, &store).await;
    let copy = leftover_of_a_deleted_draft(&imap, &store, account).await;
    imap.mailbox().set_nil_body("Drafts", copy, true).await;
    upload(&imap, &store, account, LATER).await;
    assert_eq!(unread_passes(&store, account), vec![1]);

    // An IMAP4rev2-only server must answer every SEARCH: none is no answer.
    let silent = fake_sharing(&imap, &[Quirk::SearchWithoutAnswer, Quirk::Imap4Rev2Only]).await;
    for pass in 0..(UNREAD_PASSES_MAX + 2) {
        upload(&silent, &store, account, LATER + 1 + i64::from(pass)).await;
    }
    assert_eq!(unread_passes(&store, account), vec![1], "unchanged");
    assert_eq!(live_drafts(&imap).await.len(), 1);
}

/// Two leftovers, one stuck and one fine (#2478): the fine one's copy is
/// deleted and it goes on the first pass; the stuck one counts on its own.
#[tokio::test]
async fn a_stuck_leftover_does_not_hold_back_another() {
    let imap = fake(&[], true).await;
    let store = Store::open_in_memory().expect("store");
    let account = setup(&imap, &store).await;
    let stuck = leftover_of_a_deleted_draft(&imap, &store, account).await;
    // Unread from now on, so the next pass, which leaves the second
    // leftover, counts it once.
    imap.mailbox().set_nil_body("Drafts", stuck, true).await;
    let fine = save_draft(&store, account, None, &fields("Also deleted"), NOW + 2).expect("saved");
    upload_losing_the_append_ok(&imap, &store, account, NOW + 2).await;
    delete_draft(&store, fine, NOW + 3).expect("deleted");
    assert_eq!(live_drafts(&imap).await.len(), 2);
    assert_eq!(unread_passes(&store, account), vec![1, 0]);

    upload(&imap, &store, account, LATER).await;
    assert_eq!(unread_passes(&store, account), vec![2]);
    let live = live_drafts(&imap).await;
    assert_eq!(live.len(), 1, "{live:?}");
    assert_eq!(live[0].0, stuck);
}

/// A leftover with two copies of ours, one the server answers without its
/// body (#2478): the readable one is deleted on that pass, the other kept
/// and counted.
#[tokio::test]
async fn copies_read_as_ours_are_deleted_before_the_count() {
    let imap = fake(&[], true).await;
    let store = Store::open_in_memory().expect("store");
    let account = setup(&imap, &store).await;
    let gone = save_draft(&store, account, None, &fields("Version one"), NOW).expect("saved");
    upload_losing_the_append_ok(&imap, &store, account, NOW).await;
    let first = live_drafts(&imap).await;
    assert_eq!(first.len(), 1, "the first lost APPEND's copy");
    let unread = first[0].0;
    // Unread, it stays through the next try, whose APPEND's OK is lost too.
    imap.mailbox().set_nil_body("Drafts", unread, true).await;
    save_draft(&store, account, Some(gone), &fields("Version two"), NOW + 1).expect("saved");
    upload_losing_the_append_ok(&imap, &store, account, LATER).await;
    delete_draft(&store, gone, LATER + 1).expect("deleted");
    let copies = live_drafts(&imap).await;
    assert_eq!(copies.len(), 2, "both lost APPENDs' copies: {copies:?}");

    upload(&imap, &store, account, LATER * 2).await;
    assert_eq!(unread_passes(&store, account), vec![1]);
    let live = live_drafts(&imap).await;
    assert_eq!(live.len(), 1, "{live:?}");
    assert_eq!(live[0].0, unread, "the unread one stays");
}

/// #3013, paths 3 and 7: the local draft keeps the photo as attached and
/// the choice, `compose_of_fields` carries it, and the copy uploaded to
/// Drafts carries no files at all, so no photo's details reach the server.
#[test]
fn a_draft_keeps_its_photo_and_choice_and_its_server_copy_has_no_file() {
    let store = Store::open_in_memory().expect("store");
    let account = store
        .insert_account(&NewAccount {
            display_name: "Alice".into(),
            email: "alice@example.org".into(),
            imap_host: "localhost".into(),
            imap_port: 993,
            imap_security: Security::Tls,
            smtp_host: "localhost".into(),
            smtp_port: 465,
            smtp_security: Security::Tls,
            username: "alice@example.org".into(),
        })
        .expect("account");
    let path = format!(
        "{}/../../../tests/fixtures/photos/gps-camera-owner.jpg",
        env!("CARGO_MANIFEST_DIR")
    );
    let photo = std::fs::read(&path).unwrap_or_else(|e| panic!("{path}: {e}"));
    for keep in [false, true] {
        let typed = DraftFields {
            attachments: vec![mailcrane_store::DraftAttachment {
                filename: "beach.jpg".into(),
                mime_type: "image/jpeg".into(),
                bytes: photo.clone(),
            }],
            keep_photo_details: keep,
            ..fields("Photo")
        };
        let id = save_draft(&store, account, None, &typed, NOW).expect("saved");
        let draft = store.get_draft(id).expect("read").expect("kept");
        assert_eq!(draft.fields.keep_photo_details, keep);
        assert_eq!(draft.fields.attachments[0].bytes, photo, "the user's file");
        let compose = compose_of_fields(account, draft.fields.clone());
        assert_eq!(compose.keep_photo_details, keep);
        let raw = message_bytes(&store, &draft, NOW).expect("built");
        assert!(mailcrane_mime::attachments_of(&raw)
            .expect("parsed")
            .is_empty());
        assert!(!raw.windows(10).any(|w| w == b"ExampleCam"));
    }
}
