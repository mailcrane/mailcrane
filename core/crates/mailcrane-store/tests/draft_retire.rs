//! #1476: a draft whose server copy the user deletes, or moves out of the
//! Drafts folder, goes with that copy once the server has done it, and no
//! upload sends it meanwhile. An Undo, a refusal or a folder reset keeps it.

use mailcrane_store::{
    AccountId, DraftFields, DraftId, Flags, FolderId, FolderRole, MessageId, NewAccount, NewFolder,
    NewMessageHeader, NewOp, OpKind, OpMessage, Security, ServerCopy, Store,
};

type R = Result<(), Box<dyn std::error::Error>>;

const NOW: i64 = 1_800_000_000;

struct Fixture {
    store: Store,
    account: AccountId,
    drafts: FolderId,
    trash: FolderId,
}

fn folder(account_id: AccountId, name: &str, role: FolderRole) -> NewFolder {
    NewFolder {
        account_id,
        remote_name: name.into(),
        display_name: name.into(),
        delimiter: Some("/".into()),
        role: Some(role),
        uidvalidity: Some(1),
        uidnext: Some(100),
        highestmodseq: None,
        is_subscribed: true,
        selectable: true,
        virtual_role: None,
    }
}

fn fixture() -> Result<Fixture, Box<dyn std::error::Error>> {
    let store = Store::open_in_memory()?;
    let account = store.insert_account(&NewAccount {
        display_name: "Ann".into(),
        email: "ann@example.org".into(),
        imap_host: "localhost".into(),
        imap_port: 993,
        imap_security: Security::Tls,
        smtp_host: "localhost".into(),
        smtp_port: 465,
        smtp_security: Security::Tls,
        username: "ann@example.org".into(),
    })?;
    let drafts = store.upsert_folder(&folder(account, "Drafts", FolderRole::Drafts))?;
    let trash = store.upsert_folder(&folder(account, "Trash", FolderRole::Trash))?;
    Ok(Fixture {
        store,
        account,
        drafts,
        trash,
    })
}

fn fields(body: &str) -> DraftFields {
    DraftFields {
        to: vec!["Bob <bob@example.net>".into()],
        subject: "Plans".into(),
        body: body.into(),
        ..Default::default()
    }
}

impl Fixture {
    /// A synced message in Drafts at `uid` with `mid`, and a clean draft that owns it.
    fn opened(
        &self,
        uid: u32,
        mid: &str,
    ) -> Result<(MessageId, DraftId), Box<dyn std::error::Error>> {
        let message = self.message(uid, mid)?;
        let draft = self.store.import_draft(
            self.account,
            &fields(mid),
            mid,
            ServerCopy {
                folder: self.drafts,
                uid,
            },
            false,
            NOW,
        )?;
        Ok((message, draft))
    }

    fn message(&self, uid: u32, mid: &str) -> Result<MessageId, Box<dyn std::error::Error>> {
        Ok(self.store.upsert_message_header(&NewMessageHeader {
            folder_id: self.drafts,
            uid,
            message_id_header: Some(mid.into()),
            in_reply_to: None,
            references_json: "[]".into(),
            thread_id: None,
            subject: "Plans".into(),
            from_name: None,
            from_addr: Some("ann@example.org".into()),
            to_json: "[]".into(),
            cc_json: "[]".into(),
            date: NOW,
            internal_date: NOW,
            size: 10,
            flags: Flags {
                draft: true,
                ..Flags::default()
            },
            keywords_json: "[]".into(),
            has_attachments: false,
            snippet: String::new(),
            attachment_names: None,
        })?)
    }

    fn to_trash(
        &self,
        messages: &[(MessageId, u32)],
    ) -> Result<mailcrane_store::OpId, Box<dyn std::error::Error>> {
        let messages: Vec<OpMessage> = messages
            .iter()
            .map(|(message_id, uid)| OpMessage {
                message_id: *message_id,
                uid: *uid,
            })
            .collect();
        Ok(self
            .store
            .queue_op_due(
                self.account,
                OpKind::Move,
                self.drafts,
                Some(self.trash),
                &messages,
                NOW,
                NOW + 6,
            )?
            .ok_or("queued")?)
    }

    fn ids(&self) -> Result<Vec<DraftId>, Box<dyn std::error::Error>> {
        Ok(self
            .store
            .list_drafts(self.account)?
            .iter()
            .map(|d| d.id)
            .collect())
    }
}

/// #1638 review: a local-only account's move (#289) completes without a
/// server, and its draft goes with the moved copy too.
#[test]
fn a_local_move_retires_its_draft_too() -> R {
    let f = fixture()?;
    let (gone, _) = f.opened(1, "a@example.org")?;
    let (_kept, kept_draft) = f.opened(2, "b@example.org")?;
    let op = f.to_trash(&[(gone, 1)])?;
    assert!(f.store.complete_local_move(op)?);
    assert_eq!(f.ids()?, vec![kept_draft]);
    assert!(f.store.retiring_drafts(f.account)?.is_empty());
    Ok(())
}

#[test]
fn a_completed_move_takes_only_the_drafts_owning_its_copies() -> R {
    let f = fixture()?;
    let (gone, gone_draft) = f.opened(1, "a@example.org")?;
    let (_kept, kept_draft) = f.opened(2, "b@example.org")?;
    // Edited before the delete: the edit goes too (the user deleted it).
    let mut edited = fields("edited");
    edited.subject = "Edited".into();
    assert!(f.store.update_draft(gone_draft, &edited, NOW + 1)?);
    let op = f.to_trash(&[(gone, 1)])?;
    assert_eq!(f.store.retiring_drafts(f.account)?, vec![gone_draft]);
    f.store.complete_op(op, true)?;
    assert_eq!(f.ids()?, vec![kept_draft]);
    assert!(f.store.retiring_drafts(f.account)?.is_empty());
    Ok(())
}

#[test]
fn an_expunge_retires_its_draft_too() -> R {
    let f = fixture()?;
    let (message, draft) = f.opened(1, "a@example.org")?;
    let op = f
        .store
        .queue_op(
            f.account,
            OpKind::Expunge,
            f.drafts,
            None,
            &[OpMessage {
                message_id: message,
                uid: 1,
            }],
            NOW,
        )?
        .ok_or("queued")?;
    assert_eq!(f.store.retiring_drafts(f.account)?, vec![draft]);
    f.store.complete_op(op, true)?;
    assert!(f.ids()?.is_empty());
    Ok(())
}

#[test]
fn a_refused_or_reset_op_keeps_the_draft() -> R {
    let f = fixture()?;
    let (message, draft) = f.opened(1, "a@example.org")?;
    let op = f.to_trash(&[(message, 1)])?;
    f.store.fail_op(op)?;
    assert_eq!(f.ids()?, vec![draft]);
    assert!(f.store.retiring_drafts(f.account)?.is_empty());

    let (other, other_draft) = f.opened(2, "b@example.org")?;
    f.to_trash(&[(other, 2)])?;
    f.store.reset_folder_reporting(f.drafts, 2, 1)?;
    assert!(f.ids()?.contains(&other_draft), "a reset deletes no draft");
    assert!(f.store.retiring_drafts(f.account)?.is_empty());
    Ok(())
}

#[test]
fn undo_of_one_message_of_a_bulk_delete_keeps_that_draft() -> R {
    let f = fixture()?;
    let (a, a_draft) = f.opened(1, "a@example.org")?;
    let (b, b_draft) = f.opened(2, "b@example.org")?;
    let queued = f.store.queue_ops_due(
        &[NewOp {
            account: f.account,
            kind: OpKind::Move,
            folder: f.drafts,
            dest: Some(f.trash),
            messages: vec![
                OpMessage {
                    message_id: a,
                    uid: 1,
                },
                OpMessage {
                    message_id: b,
                    uid: 2,
                },
            ],
        }],
        NOW,
        &[NOW + 6],
    )?;
    let op = queued.ids[0].ok_or("queued")?;
    let mut retiring = f.store.retiring_drafts(f.account)?;
    retiring.sort_by_key(|d| d.0);
    assert_eq!(retiring, vec![a_draft, b_draft]);
    f.store.cancel_queued_many(&[b])?;
    assert_eq!(f.store.retiring_drafts(f.account)?, vec![a_draft]);
    f.store.complete_op(op, true)?;
    assert_eq!(f.ids()?, vec![b_draft]);
    Ok(())
}

#[test]
fn a_copy_without_a_known_uid_is_matched_by_its_message_id() -> R {
    let f = fixture()?;
    // Uploaded without UIDPLUS and a failed search: the draft knows its folder only.
    let draft = f
        .store
        .create_draft(f.account, &fields("x"), "n1@example.org", NOW)?;
    let version = f.store.get_draft(draft)?.ok_or("draft")?.version;
    f.store.draft_uploaded(draft, version, f.drafts, None)?;
    let (_, other_draft) = f.opened(3, "other@example.org")?;
    let synced = f.message(7, "n1@example.org")?;
    let op = f.to_trash(&[(synced, 7)])?;
    assert_eq!(f.store.retiring_drafts(f.account)?, vec![draft]);
    f.store.complete_op(op, true)?;
    assert_eq!(f.ids()?, vec![other_draft]);
    Ok(())
}

#[test]
fn a_draft_given_the_copy_after_the_op_was_queued_stays() -> R {
    // Undo send (#1042) gives a restored draft the copy its send queued for
    // expunge: that draft was never marked, so the expunge leaves it.
    let f = fixture()?;
    let message = f.message(1, "a@example.org")?;
    let op = f
        .store
        .queue_op(
            f.account,
            OpKind::Expunge,
            f.drafts,
            None,
            &[OpMessage {
                message_id: message,
                uid: 1,
            }],
            NOW,
        )?
        .ok_or("queued")?;
    let restored = f.store.import_draft(
        f.account,
        &fields("restored"),
        "a@example.org",
        ServerCopy {
            folder: f.drafts,
            uid: 1,
        },
        false,
        NOW + 1,
    )?;
    assert!(f.store.retiring_drafts(f.account)?.is_empty());
    f.store.complete_op(op, true)?;
    assert_eq!(f.ids()?, vec![restored]);
    Ok(())
}

#[test]
fn an_edit_after_the_delete_keeps_the_draft() -> R {
    let f = fixture()?;
    let (message, draft) = f.opened(1, "a@example.org")?;
    let op = f.to_trash(&[(message, 1)])?;
    assert!(f
        .store
        .update_draft(draft, &fields("still writing"), NOW + 2)?);
    assert!(f.store.retiring_drafts(f.account)?.is_empty());
    f.store.complete_op(op, true)?;
    assert_eq!(f.ids()?, vec![draft]);
    Ok(())
}

#[test]
fn saving_what_is_stored_changes_nothing() -> R {
    let f = fixture()?;
    let (_, draft) = f.opened(1, "a@example.org")?;
    let before = f.store.get_draft(draft)?.ok_or("draft")?;
    assert!(!before.dirty);
    // As typed, with an empty entry, which storage drops.
    let mut typed = before.fields.clone();
    typed.to.push(" ".into());
    assert!(f.store.update_draft(draft, &typed, NOW + 5)?);
    let after = f.store.get_draft(draft)?.ok_or("draft")?;
    assert_eq!(after, before, "nothing changed");

    let mut changed = before.fields.clone();
    changed.body.push('!');
    assert!(f.store.update_draft(draft, &changed, NOW + 6)?);
    let after = f.store.get_draft(draft)?.ok_or("draft")?;
    assert!(after.dirty);
    assert_eq!(after.version, before.version + 1);
    assert_eq!(after.updated_at, NOW + 6);
    assert!(
        !f.store.update_draft(DraftId(9_999), &changed, NOW)?,
        "unknown id"
    );
    Ok(())
}

#[test]
fn a_half_done_op_retires_the_drafts_of_the_messages_it_finished() -> R {
    // #1476 review: finish_half_done drops the finished messages of an op it
    // can't finish whole; their drafts go then, the rest's with the op.
    let f = fixture()?;
    let (a, _) = f.opened(1, "a@example.org")?;
    let (b, b_draft) = f.opened(2, "b@example.org")?;
    let op = f.to_trash(&[(a, 1), (b, 2)])?;
    assert_eq!(f.store.drop_op_messages(op, &[a])?, vec![a]);
    assert_eq!(f.ids()?, vec![b_draft]);
    f.store.complete_op(op, true)?;
    assert!(f.ids()?.is_empty());
    Ok(())
}

#[test]
fn a_copy_without_a_known_uid_is_not_matched_beside_another_with_its_id() -> R {
    // #1476 review: deleting an older copy with the same Message-ID, left
    // in Drafts, isn't deleting the draft whose own copy's UID is unknown.
    let f = fixture()?;
    let draft = f
        .store
        .create_draft(f.account, &fields("x"), "n1@example.org", NOW)?;
    let version = f.store.get_draft(draft)?.ok_or("draft")?.version;
    f.store.draft_uploaded(draft, version, f.drafts, None)?;
    let older = f.message(6, "n1@example.org")?;
    f.message(7, "n1@example.org")?;
    let op = f.to_trash(&[(older, 6)])?;
    assert!(f.store.retiring_drafts(f.account)?.is_empty());
    assert!(f.store.held_drafts(f.account)?.is_empty());
    f.store.complete_op(op, true)?;
    assert_eq!(f.ids()?, vec![draft]);
    Ok(())
}

#[test]
fn a_draft_edited_after_the_delete_is_held_until_the_op_is_done() -> R {
    // #1476 review: an edit keeps the draft, and no upload replaces the copy
    // the op holds until it is done.
    let f = fixture()?;
    let (message, draft) = f.opened(1, "a@example.org")?;
    f.opened(2, "b@example.org")?;
    let op = f.to_trash(&[(message, 1)])?;
    assert_eq!(f.store.held_drafts(f.account)?, vec![draft]);
    assert!(f
        .store
        .update_draft(draft, &fields("still writing"), NOW + 2)?);
    assert_eq!(f.store.held_drafts(f.account)?, vec![draft]);
    assert!(f.store.retiring_drafts(f.account)?.is_empty());
    f.store.complete_op(op, true)?;
    assert!(f.store.held_drafts(f.account)?.is_empty());
    assert_eq!(f.ids()?.len(), 2);
    Ok(())
}

#[test]
fn saving_what_is_stored_still_sends_a_waiting_draft_now() -> R {
    // #1476 review: no new version, but a dirty draft in back-off goes at once.
    let f = fixture()?;
    let draft = f
        .store
        .create_draft(f.account, &fields("x"), "n1@example.org", NOW)?;
    f.store.defer_draft(draft, 5, NOW + 3_600)?;
    let before = f.store.get_draft(draft)?.ok_or("draft")?;
    assert!(f.store.update_draft(draft, &before.fields, NOW + 10)?);
    let after = f.store.get_draft(draft)?.ok_or("draft")?;
    assert_eq!(
        (after.version, after.attempts, after.next_attempt_at),
        (before.version, 0, NOW + 10)
    );
    Ok(())
}

#[test]
fn files_are_compared_by_name_type_and_bytes() -> R {
    let f = fixture()?;
    let file = |name: &str, bytes: &[u8]| mailcrane_store::DraftAttachment {
        filename: name.into(),
        mime_type: "text/plain".into(),
        bytes: bytes.to_vec(),
    };
    let mut with_file = fields("x");
    with_file.attachments = vec![file("a.txt", b"one")];
    let draft = f
        .store
        .create_draft(f.account, &with_file, "n1@example.org", NOW)?;
    let version = f.store.get_draft(draft)?.ok_or("draft")?.version;
    assert!(f.store.update_draft(draft, &with_file, NOW + 1)?);
    assert_eq!(
        f.store.get_draft(draft)?.ok_or("draft")?.version,
        version,
        "same file"
    );
    let changes = [
        vec![file("a.txt", b"two")],
        vec![file("b.txt", b"two")],
        vec![file("b.txt", b"two"), file("c.txt", b"")],
        Vec::new(),
    ];
    for (step, files) in changes.into_iter().enumerate() {
        let mut next = fields("x");
        next.attachments = files.clone();
        assert!(f.store.update_draft(draft, &next, NOW + 2)?);
        let stored = f.store.get_draft(draft)?.ok_or("draft")?;
        assert_eq!(
            stored.version,
            version + 1 + i64::try_from(step)?,
            "step {step}"
        );
        assert_eq!(stored.fields.attachments, files, "step {step}");
    }
    Ok(())
}

/// #1300: search leaves out a draft going with a queued delete, as the Local
/// drafts list does, and finds it again once the delete is refused.
#[test]
fn search_leaves_out_a_retiring_draft() -> R {
    let f = fixture()?;
    let (gone, gone_draft) = f.opened(1, "a@example.org")?;
    let (_kept, kept_draft) = f.opened(2, "b@example.org")?;
    let found = |f: &Fixture| -> Result<Vec<DraftId>, Box<dyn std::error::Error>> {
        let mut ids: Vec<DraftId> = f
            .store
            .search_drafts(Some(f.account), None, None, "\"plans\"", false, &[], 50)?
            .iter()
            .map(|d| d.id)
            .collect();
        ids.sort_by_key(|d| d.0);
        Ok(ids)
    };
    assert_eq!(found(&f)?, vec![gone_draft, kept_draft]);
    let op = f.to_trash(&[(gone, 1)])?;
    assert_eq!(found(&f)?, vec![kept_draft]);
    f.store.fail_op(op)?;
    assert_eq!(
        found(&f)?,
        vec![gone_draft, kept_draft],
        "a refused delete keeps the draft"
    );
    Ok(())
}

#[test]
fn a_split_op_takes_the_drafts_of_its_messages_with_it() -> R {
    // #2238: the copied messages of a half-done op leave it for an op of
    // their own; their drafts go with that op, the rest's with the old one.
    let f = fixture()?;
    let (a, _) = f.opened(1, "a@example.org")?;
    let (b, b_draft) = f.opened(2, "b@example.org")?;
    let op = f.to_trash(&[(a, 1), (b, 2)])?;
    assert_eq!(
        f.store.split_op_messages(op, &[MessageId(9_999)], 1)?,
        None,
        "none of them is in the op"
    );
    assert_eq!(
        f.store
            .split_op_messages(mailcrane_store::OpId(9_999), &[a], 1)?,
        None,
        "no such op"
    );
    let new = f
        .store
        .split_op_messages(op, &[a, MessageId(9_999)], 1)?
        .ok_or("split")?;
    assert_ne!(new, op);
    f.store.complete_op(new, true)?;
    assert_eq!(f.ids()?, vec![b_draft], "a's draft went with the new op");
    f.store.complete_op(op, true)?;
    assert!(f.ids()?.is_empty());
    Ok(())
}
