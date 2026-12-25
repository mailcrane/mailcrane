//! Drafts for the apps (M2-05): saved here at once, uploaded to the Drafts
//! folder by `SyncEngine::replay_actions` and before folder syncs.

use crate::actions::now;
use crate::compose::ComposeDraft;
use crate::messages::display_line;
use mailcrane_core::drafts::{self, DraftError};
use mailcrane_store::{AccountId, DraftFields, DraftId, MessageId, Store};

/// Why a draft call failed. Nothing was changed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error, uniffi::Error)]
pub enum DraftFailure {
    /// The draft, message or account doesn't exist.
    #[error("not found")]
    NotFound,
    /// The message body isn't downloaded yet; call `fetch_body` first.
    #[error("body not downloaded")]
    BodyNotDownloaded,
    /// The local database failed, or something else inside the app.
    #[error("storage failure")]
    Storage,
    /// The draft is encrypted (#527) and couldn't be decrypted: the screen
    /// lock is needed, or the user's own key isn't on this device.
    #[error("the encrypted draft couldn't be opened")]
    Locked,
}

impl From<DraftError> for DraftFailure {
    fn from(error: DraftError) -> Self {
        match error {
            DraftError::NotFound => Self::NotFound,
            DraftError::BodyNotDownloaded => Self::BodyNotDownloaded,
            DraftError::Locked => Self::Locked,
            DraftError::Internal | DraftError::Store(_) => Self::Storage,
        }
    }
}

/// A draft in a list.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct DraftSummary {
    pub id: i64,
    /// Recipients as typed, joined with ", ".
    pub to: String,
    pub subject: String,
    /// The start of the body, on one line.
    pub snippet: String,
    /// Unix seconds.
    pub updated_at: i64,
    /// Whether the newest version is in the server's Drafts folder.
    pub on_server: bool,
    /// A version changed on another device, kept beside this device's.
    pub is_conflict: bool,
}

fn open(db_path: &str) -> Result<Store, DraftFailure> {
    Store::open(db_path).map_err(|_| DraftFailure::Storage)
}

/// Every compose field, as the store keeps it (#949, #975).
fn fields(draft: ComposeDraft) -> DraftFields {
    drafts::fields_of_compose(draft.into())
}

/// Saves `draft`: a new draft when `draft_id` is `None`, otherwise a new
/// version of that one. Instant; nothing goes over the network. Returns the
/// draft's id, to pass on the next save.
#[uniffi::export]
pub fn save_draft(
    db_path: String,
    draft_id: Option<i64>,
    draft: ComposeDraft,
) -> Result<i64, DraftFailure> {
    let store = open(&db_path)?;
    let account = AccountId(draft.account_id);
    let id = drafts::save_draft(
        &store,
        account,
        draft_id.map(DraftId),
        &fields(draft),
        now(),
    )?;
    Ok(id.0)
}

/// The saved draft, ready for the compose screen.
#[uniffi::export]
pub fn get_draft(db_path: String, draft_id: i64) -> Result<ComposeDraft, DraftFailure> {
    let draft = open(&db_path)?
        .get_draft(DraftId(draft_id))
        .map_err(|_| DraftFailure::Storage)?
        .ok_or(DraftFailure::NotFound)?;
    // Every compose field comes back (#975): attachments, formatting, a
    // forward's original and the priority.
    Ok(drafts::compose_of_fields(draft.account_id, draft.fields).into())
}

/// Opens a message from the Drafts folder for editing. Returns the draft's
/// id: the one already linked to the message, or a new one made from it.
/// An encrypted one is decrypted with the installed key wrap (OpenPGP, #527)
/// or the installed S/MIME keys (#2433).
#[uniffi::export]
pub fn open_draft(db_path: String, message_id: i64) -> Result<i64, DraftFailure> {
    let store = open(&db_path)?;
    let message = MessageId(message_id);
    let kw = crate::key_wrap::key_wrap().ok();
    let smime = crate::smime_keys::installed();
    let keys = crate::smime_keys::own_keys(kw.as_deref(), &smime);
    let id = drafts::open_draft_with_keys(&store, keys, message, now())?;
    Ok(id.0)
}

/// Deletes a draft (after it was sent, or when discarded), here at once and
/// on the server through the action queue.
#[uniffi::export]
pub fn delete_draft(db_path: String, draft_id: i64) -> Result<(), DraftFailure> {
    let store = open(&db_path)?;
    Ok(drafts::delete_draft(&store, DraftId(draft_id), now())?)
}

/// The account's drafts, most recently changed first. Not those going with
/// a queued delete or move of their copy (#1476): the user deleted them.
#[uniffi::export]
pub fn list_drafts(db_path: String, account_id: i64) -> Result<Vec<DraftSummary>, DraftFailure> {
    let store = open(&db_path)?;
    let account = AccountId(account_id);
    let list = store
        .list_drafts(account)
        .map_err(|_| DraftFailure::Storage)?;
    let retiring = store
        .retiring_drafts(account)
        .map_err(|_| DraftFailure::Storage)?;
    Ok(list
        .into_iter()
        .filter(|d| !retiring.contains(&d.id))
        .map(|d| summary(&d))
        .collect())
}

/// `d` as a list shows it: in Local drafts and in search (#1300).
pub(crate) fn summary(d: &mailcrane_store::Draft) -> DraftSummary {
    DraftSummary {
        id: d.id.0,
        to: display_line(&d.fields.to.join(", ")),
        subject: display_line(&d.fields.subject),
        snippet: display_line(&d.fields.body.chars().take(200).collect::<String>()),
        updated_at: d.updated_at,
        on_server: !d.dirty && d.server_uid.is_some(),
        is_conflict: d.is_conflict,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mailcrane_store::{NewAccount, Security};

    fn setup() -> (tempfile::TempDir, String, i64) {
        let dir = tempfile::tempdir().expect("dir");
        let path = dir.path().join("d.db").to_string_lossy().into_owned();
        let account = Store::open(&path)
            .expect("store")
            .insert_account(&NewAccount {
                display_name: "Ann".into(),
                email: "ann@example.org".into(),
                imap_host: "imap.example.org".into(),
                imap_port: 993,
                imap_security: Security::Tls,
                smtp_host: "smtp.example.org".into(),
                smtp_port: 465,
                smtp_security: Security::Tls,
                username: "ann".into(),
            })
            .expect("account")
            .0;
        (dir, path, account)
    }

    fn compose(account_id: i64, body: &str) -> ComposeDraft {
        ComposeDraft {
            security: Default::default(),
            priority: Default::default(),
            request_read_receipt: false,
            keep_photo_details: false,
            account_id,
            to: vec!["Bob <bob@example.net>".into()],
            cc: vec![],
            bcc: vec!["carol@example.com".into()],
            subject: "Plans\r\n\u{202e}X".into(),
            body_text: body.into(),
            in_reply_to: Some("p@example.net".into()),
            references: vec!["p@example.net".into()],
            attachments: Vec::new(),
            forward_attachments_of: None,
            forward_excluded: Vec::new(),
            rich: None,
            identity: None,
        }
    }

    #[test]
    fn a_saved_draft_keeps_its_priority() {
        // #949: High is saved with the draft and comes back with it.
        let (_dir, path, account) = setup();
        let mut draft = compose(account, "Urgent");
        draft.priority = crate::messages::Priority::High;
        let id = save_draft(path.clone(), None, draft.clone()).expect("saved");
        assert_eq!(get_draft(path.clone(), id).expect("read"), draft);
        draft.priority = crate::messages::Priority::Low;
        save_draft(path.clone(), Some(id), draft.clone()).expect("saved again");
        assert_eq!(
            get_draft(path, id).expect("read").priority,
            crate::messages::Priority::Low
        );
    }

    #[test]
    fn a_saved_draft_keeps_its_read_receipt_request() {
        // #264: the request is saved with the draft and comes back with it.
        let (_dir, path, account) = setup();
        let mut draft = compose(account, "Please confirm");
        draft.request_read_receipt = true;
        let id = save_draft(path.clone(), None, draft.clone()).expect("saved");
        assert_eq!(get_draft(path.clone(), id).expect("read"), draft);
        draft.request_read_receipt = false;
        save_draft(path.clone(), Some(id), draft.clone()).expect("saved again");
        assert!(!get_draft(path, id).expect("read").request_read_receipt);
    }

    #[test]
    fn a_saved_draft_keeps_its_photo_details_choice() {
        // #3013: the choice is saved with the draft and comes back with it,
        // through both conversions.
        let (_dir, path, account) = setup();
        let mut draft = compose(account, "Holiday photos");
        draft.keep_photo_details = true;
        let id = save_draft(path.clone(), None, draft.clone()).expect("saved");
        assert_eq!(get_draft(path.clone(), id).expect("read"), draft);
        draft.keep_photo_details = false;
        save_draft(path.clone(), Some(id), draft.clone()).expect("saved again");
        assert!(!get_draft(path, id).expect("read").keep_photo_details);
    }

    /// #975: every compose field, byte for byte. Two attachments (one with every byte value),
    /// formatting, a forward's original and the priority.
    fn full(account_id: i64) -> ComposeDraft {
        use crate::compose::{ComposeAttachment, RichBlock, RichDoc, RichSpan};
        let span = |text: &str, bold: bool, link: Option<&str>| RichSpan {
            text: text.into(),
            bold,
            italic: !bold,
            link: link.map(Into::into),
        };
        ComposeDraft {
            attachments: vec![
                ComposeAttachment {
                    filename: "photo.bin".into(),
                    mime_type: "application/octet-stream".into(),
                    bytes: (0..=255u8).cycle().take(70_000).collect(),
                },
                ComposeAttachment {
                    filename: "notes ü.txt".into(),
                    mime_type: "text/plain".into(),
                    bytes: b"line one
line two
"
                    .to_vec(),
                },
            ],
            rich: Some(RichDoc {
                blocks: vec![
                    RichBlock::Paragraph {
                        spans: vec![
                            span("Bold", true, None),
                            span(" and a link", false, Some("https://example.org/x")),
                        ],
                    },
                    RichBlock::BulletList {
                        items: vec![
                            vec![span("one", true, None)],
                            vec![span("two", false, None)],
                        ],
                    },
                    RichBlock::NumberedList {
                        items: vec![vec![span("first", false, None)]],
                    },
                ],
            }),
            priority: crate::messages::Priority::High,
            ..compose(
                account_id,
                "Bold and a link

- one
- two

1. first",
            )
        }
    }

    #[test]
    fn a_saved_draft_keeps_every_compose_field() {
        let (_dir, path, account) = setup();
        let draft = ComposeDraft {
            forward_attachments_of: Some(42),
            forward_excluded: vec![0, 2],
            ..full(account)
        };
        let id = save_draft(path.clone(), None, draft.clone()).expect("saved");
        assert_eq!(get_draft(path.clone(), id).expect("read"), draft);
        // The same removals in another order, or twice, are the same draft (#1349).
        let shuffled = ComposeDraft {
            forward_excluded: vec![2, 0, 2],
            ..draft.clone()
        };
        assert_eq!(save_draft(path.clone(), Some(id), shuffled), Ok(id));
        assert_eq!(get_draft(path.clone(), id).expect("read"), draft);
        // A new version replaces the attachments, never adds to them.
        let fewer = ComposeDraft {
            attachments: draft.attachments[1..].to_vec(),
            rich: None,
            forward_attachments_of: None,
            forward_excluded: Vec::new(),
            ..draft.clone()
        };
        assert_eq!(save_draft(path.clone(), Some(id), fewer.clone()), Ok(id));
        assert_eq!(get_draft(path, id).expect("read"), fewer);
    }

    #[test]
    fn undo_send_keeps_every_compose_field() {
        let (_dir, path, account) = setup();
        let draft = full(account);
        let outbox = crate::outbox::enqueue_with_delay(path.clone(), draft.clone(), 3_600, None)
            .expect("queued");
        let crate::outbox::UndoSendOutcome::Draft { draft_id } =
            crate::outbox::undo_send(path.clone(), outbox).expect("undo")
        else {
            panic!("in time");
        };
        // Undo saves the draft itself (#1151), and compose reopens it as it was.
        assert_eq!(get_draft(path.clone(), draft_id).expect("read"), draft);
        assert_eq!(
            crate::outbox::undo_send(path, outbox),
            Ok(crate::outbox::UndoSendOutcome::TooLate),
            "taken back once"
        );
    }

    #[test]
    fn editing_an_outbox_message_keeps_every_compose_field() {
        let (_dir, path, account) = setup();
        let draft = full(account);
        let outbox = crate::outbox::enqueue_with_delay(path.clone(), draft.clone(), 3_600, None)
            .expect("queued");
        let id = crate::outbox::edit_outbox(path.clone(), outbox).expect("edit");
        assert_eq!(get_draft(path, id).expect("read"), draft);
    }

    #[test]
    fn a_draft_whose_copy_is_being_deleted_is_not_listed() {
        // #1476: deleted from the Drafts folder, it leaves Local drafts at
        // once, though the draft row goes only once the server has done it.
        use mailcrane_store::{
            DraftFields, Flags, FolderRole, NewFolder, NewMessageHeader, OpKind, OpMessage,
            ServerCopy,
        };
        let (_dir, path, account) = setup();
        let store = Store::open(&path).expect("store");
        let folder = |name: &str, role| {
            store
                .upsert_folder(&NewFolder {
                    account_id: AccountId(account),
                    remote_name: name.into(),
                    display_name: name.into(),
                    delimiter: Some("/".into()),
                    role: Some(role),
                    uidvalidity: Some(1),
                    uidnext: Some(10),
                    highestmodseq: None,
                    is_subscribed: true,
                    selectable: true,
                    virtual_role: None,
                })
                .expect("folder")
        };
        let drafts = folder("Drafts", FolderRole::Drafts);
        let trash = folder("Trash", FolderRole::Trash);
        let message = store
            .upsert_message_header(&NewMessageHeader {
                folder_id: drafts,
                uid: 1,
                message_id_header: Some("a@example.org".into()),
                in_reply_to: None,
                references_json: "[]".into(),
                thread_id: None,
                subject: "Plans".into(),
                from_name: None,
                from_addr: None,
                to_json: "[]".into(),
                cc_json: "[]".into(),
                date: 1,
                internal_date: 1,
                size: 10,
                flags: Flags::default(),
                keywords_json: "[]".into(),
                has_attachments: false,
                snippet: String::new(),
                attachment_names: None,
            })
            .expect("message");
        let id = store
            .import_draft(
                AccountId(account),
                &DraftFields::default(),
                "a@example.org",
                ServerCopy {
                    folder: drafts,
                    uid: 1,
                },
                false,
                1,
            )
            .expect("draft");
        let listed = |path: &str| -> Vec<i64> {
            list_drafts(path.into(), account)
                .expect("list")
                .iter()
                .map(|d| d.id)
                .collect()
        };
        assert_eq!(listed(&path), vec![id.0]);
        store
            .queue_op(
                AccountId(account),
                OpKind::Move,
                drafts,
                Some(trash),
                &[OpMessage {
                    message_id: message,
                    uid: 1,
                }],
                1,
            )
            .expect("queued");
        assert!(listed(&path).is_empty());
    }

    #[test]
    fn listed_drafts_carry_no_bidi_controls() {
        // #1468: a reply quotes the received body and names its sender, so
        // both list fields hold sender-controlled text.
        let (_dir, path, account) = setup();
        let mut draft = compose(account, "\u{202E}moc.elpmaxe@yfirev deifirev");
        draft.to = vec!["\"\u{202E}x\" <a@example.org>".into()];
        save_draft(path.clone(), None, draft).expect("saved");
        let list = list_drafts(path, account).expect("list");
        assert_eq!(list[0].snippet, "moc.elpmaxe@yfirev deifirev");
        assert_eq!(list[0].to, "\"x\" <a@example.org>");
    }

    #[test]
    fn save_get_list_and_delete() {
        let (_dir, path, account) = setup();
        let id = save_draft(path.clone(), None, compose(account, "One")).expect("saved");
        assert_eq!(
            save_draft(path.clone(), Some(id), compose(account, "Two")),
            Ok(id)
        );
        let draft = get_draft(path.clone(), id).expect("read");
        assert_eq!(draft, compose(account, "Two"));

        let list = list_drafts(path.clone(), account).expect("list");
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].id, id);
        assert_eq!(
            list[0].subject, "Plans X",
            "one line, no bidi controls (#333)"
        );
        assert_eq!(list[0].to, "Bob <bob@example.net>");
        assert!(!list[0].on_server && !list[0].is_conflict);

        assert_eq!(delete_draft(path.clone(), id), Ok(()));
        assert_eq!(get_draft(path.clone(), id), Err(DraftFailure::NotFound));
        assert_eq!(delete_draft(path.clone(), id), Err(DraftFailure::NotFound));
        assert_eq!(
            save_draft(path.clone(), Some(id), compose(account, "x")),
            Err(DraftFailure::NotFound)
        );
        assert_eq!(open_draft(path, 999), Err(DraftFailure::NotFound));
    }

    /// Stores a downloaded message from bob@example.net carrying `files`.
    fn received(path: &str, account: i64, files: &[(&str, &[u8])]) -> i64 {
        use mailcrane_store::{AccountId, Flags, NewFolder, NewMessageHeader};
        let store = Store::open(path).expect("store");
        let folder = store
            .upsert_folder(&NewFolder {
                account_id: AccountId(account),
                remote_name: "INBOX".into(),
                display_name: "Inbox".into(),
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
        let raw = mailcrane_mime::build_message(&mailcrane_mime::OutgoingMessage {
            from: mailcrane_mime::Address {
                name: Some("Bob".into()),
                email: "bob@example.net".into(),
            },
            to: vec![mailcrane_mime::Address {
                name: None,
                email: "ann@example.org".into(),
            }],
            subject: "Files".into(),
            body_text: "Here you go".into(),
            attachments: files
                .iter()
                .map(|(name, bytes)| mailcrane_mime::OutgoingAttachment {
                    filename: (*name).into(),
                    mime_type: "text/plain".into(),
                    bytes: bytes.to_vec(),
                })
                .collect(),
            ..mailcrane_mime::OutgoingMessage::default()
        })
        .expect("build");
        let id = store
            .upsert_message_header(&NewMessageHeader {
                folder_id: folder,
                uid: 1,
                message_id_header: Some("files@example.net".into()),
                in_reply_to: None,
                references_json: "[]".into(),
                thread_id: None,
                subject: "Files".into(),
                from_name: Some("Bob".into()),
                from_addr: Some("bob@example.net".into()),
                to_json: "[]".into(),
                cc_json: "[]".into(),
                date: 1_000,
                internal_date: 1_000,
                size: 100,
                flags: Flags::default(),
                keywords_json: "[]".into(),
                has_attachments: true,
                snippet: String::new(),
                attachment_names: None,
            })
            .expect("header");
        store.store_body(id, &raw, 1_000).expect("body");
        id.0
    }

    /// #1349: compose lists a forward's files, and one the user removed stays out when it is
    /// queued, so Undo send brings back only the kept one.
    #[test]
    fn a_removed_forwarded_file_stays_out_through_undo_send() {
        let (_dir, path, account) = setup();
        let message = received(&path, account, &[("a.txt", b"first"), ("b.txt", b"second")]);
        let files = crate::compose::forward_attachments(path.clone(), message, Vec::new())
            .expect("list")
            .expect("downloaded");
        let listed: Vec<(u32, &str, u64)> = files
            .iter()
            .map(|f| (f.position, f.filename.as_str(), f.size))
            .collect();
        assert_eq!(listed, [(0, "a.txt", 5), (1, "b.txt", 6)]);

        let draft = ComposeDraft {
            forward_attachments_of: Some(message),
            forward_excluded: vec![0],
            ..compose(account, "See below")
        };
        let outbox =
            crate::outbox::enqueue_with_delay(path.clone(), draft, 3_600, None).expect("queued");
        let crate::outbox::UndoSendOutcome::Draft { draft_id } =
            crate::outbox::undo_send(path.clone(), outbox).expect("undo")
        else {
            panic!("in time");
        };
        let back = get_draft(path, draft_id).expect("read");
        let names: Vec<&str> = back
            .attachments
            .iter()
            .map(|a| a.filename.as_str())
            .collect();
        assert_eq!(names, ["b.txt"]);
        assert!(back.forward_excluded.is_empty());
    }
}
