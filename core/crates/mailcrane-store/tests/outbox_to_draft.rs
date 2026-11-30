//! #1151: `outbox_to_draft` takes a message out of the outbox and saves it as
//! a draft in one transaction. When the draft can't be made (here: its
//! fields or Message-ID fail), nothing changes.

use mailcrane_store::{
    AccountId, DraftFields, NewAccount, NewFolder, NewOutboxMessage, OutboxId, OutboxMessage,
    OutboxState, Security, ServerCopy, Store, StoreError,
};

type R = Result<(), Box<dyn std::error::Error>>;

const NOW: i64 = 1_800_000_000;

fn store_with_message() -> Result<(Store, AccountId, OutboxId), StoreError> {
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
    let id = store.insert_outbox(
        &NewOutboxMessage {
            account_id: account,
            raw: b"Subject: Hi\r\n\r\nHello\r\n".to_vec(),
            envelope_from: "ann@example.org".into(),
            envelope_to: vec!["bob@example.net".into()],
            message_id_header: "m1@example.org".into(),
            fields: DraftFields {
                subject: "Hi".into(),
                ..Default::default()
            },
            not_before: NOW + 10,
            scheduled: false,
            draft_message_id: None,
            draft_server_copy: None,
        },
        NOW,
    )?;
    Ok((store, account, id))
}

fn same_fields(m: &OutboxMessage, id: &str) -> Result<(DraftFields, String), StoreError> {
    Ok((m.fields.clone(), id.into()))
}

#[test]
fn a_draft_that_cannot_be_made_leaves_the_message_queued() -> R {
    for only_if_queued in [true, false] {
        let (store, account, id) = store_with_message()?;
        let before = store.get_outbox(id)?;
        assert!(before.is_some());
        let result = store.outbox_to_draft(id, only_if_queued, NOW, |_| {
            Err::<(DraftFields, String), StoreError>(StoreError::Corrupt {
                column: "message_id",
            })
        });
        assert!(result.is_err(), "{result:?}");
        assert_eq!(store.get_outbox(id)?, before);
        assert!(store.list_drafts(account)?.is_empty());
    }
    Ok(())
}

#[test]
fn a_made_draft_keeps_every_field_and_the_message_leaves_the_outbox() -> R {
    let (store, account, id) = store_with_message()?;
    let draft = store.outbox_to_draft(id, true, NOW, |m| same_fields(m, "fresh@example.org"))?;
    let Some(draft) = draft else {
        return Err("queued, so in time".into());
    };
    assert!(store.get_outbox(id)?.is_none());
    let Some(saved) = store.get_draft(draft)? else {
        return Err("draft saved".into());
    };
    assert_eq!(saved.account_id, account);
    assert_eq!(saved.fields.subject, "Hi");
    assert_eq!(saved.message_id_header, "fresh@example.org");
    // Taken once: a second call finds nothing and makes no draft.
    let again = store.outbox_to_draft(id, true, NOW, |m| same_fields(m, "again@example.org"))?;
    assert_eq!(again, None);
    assert_eq!(store.list_drafts(account)?.len(), 1);
    Ok(())
}

#[test]
fn a_message_being_sent_is_left_alone_either_way() -> R {
    let (store, account, id) = store_with_message()?;
    assert!(store.claim_outbox(id)?);
    // Being sent: neither way touches it.
    for only_if_queued in [true, false] {
        let taken =
            store.outbox_to_draft(id, only_if_queued, NOW, |m| same_fields(m, "x@example.org"))?;
        assert_eq!(taken, None);
    }
    assert_eq!(
        store.get_outbox(id)?.map(|m| m.state),
        Some(OutboxState::Sending)
    );
    assert!(store.list_drafts(account)?.is_empty());
    Ok(())
}

#[test]
fn a_sent_message_cannot_be_edited_or_undone() -> R {
    // #1168 review: a message whose Sent copy is pending (or one the server
    // holds) is `sent`; Edit from a stale Outbox list mustn't send it again.
    let (store, account, id) = store_with_message()?;
    store.set_outbox_state(id, OutboxState::Sent)?;
    for only_if_queued in [true, false] {
        let taken =
            store.outbox_to_draft(id, only_if_queued, NOW, |m| same_fields(m, "x@example.org"))?;
        assert_eq!(taken, None);
    }
    assert_eq!(
        store.get_outbox(id)?.map(|m| m.state),
        Some(OutboxState::Sent)
    );
    assert!(store.list_drafts(account)?.is_empty());
    Ok(())
}

#[test]
fn a_failed_message_can_be_edited_but_not_undone() -> R {
    let (store, account, id) = store_with_message()?;
    store.set_outbox_state(id, OutboxState::Failed)?;
    let undone = store.outbox_to_draft(id, true, NOW, |m| same_fields(m, "u@example.org"))?;
    assert_eq!(undone, None);
    let edited = store.outbox_to_draft(id, false, NOW, |m| same_fields(m, "e@example.org"))?;
    assert!(edited.is_some());
    assert!(store.get_outbox(id)?.is_none());
    assert_eq!(store.list_drafts(account)?.len(), 1);
    Ok(())
}

/// #1202 review: Undo restores the draft's server copy only while its folder
/// is still stored. A Drafts folder deleted while the message waited took the
/// copy with it: the draft comes back without one, rather than the foreign
/// key failing, Undo rolling back and the message going out.
#[test]
fn undo_after_the_drafts_folder_went_restores_the_draft_without_its_copy() -> R {
    for delete_folder in [false, true] {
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
        let folder = store.upsert_folders(&[NewFolder {
            account_id: account,
            remote_name: "Drafts".into(),
            display_name: "Drafts".into(),
            delimiter: Some("/".into()),
            role: None,
            uidvalidity: None,
            uidnext: None,
            highestmodseq: None,
            is_subscribed: true,
            selectable: true,
            virtual_role: None,
        }])?[0];
        let id = store.insert_outbox(
            &NewOutboxMessage {
                account_id: account,
                raw: b"Subject: Hi\r\n\r\nHello\r\n".to_vec(),
                envelope_from: "ann@example.org".into(),
                envelope_to: vec!["bob@example.net".into()],
                message_id_header: "m1@example.org".into(),
                fields: DraftFields {
                    subject: "Hi".into(),
                    ..Default::default()
                },
                not_before: NOW + 10,
                scheduled: false,
                draft_message_id: Some("draft@example.org".into()),
                draft_server_copy: Some(ServerCopy { folder, uid: 7 }),
            },
            NOW,
        )?;
        if delete_folder {
            assert!(store.delete_folder(folder)?);
        }
        let draft =
            store.outbox_to_draft(id, true, NOW, |m| same_fields(m, "fresh@example.org"))?;
        let Some(draft) = draft else {
            return Err("queued, so Undo is in time".into());
        };
        assert!(store.get_outbox(id)?.is_none(), "taken back, not sent");
        let Some(saved) = store.get_draft(draft)? else {
            return Err("draft saved".into());
        };
        assert_eq!(saved.message_id_header, "draft@example.org");
        if delete_folder {
            assert_eq!((saved.server_folder_id, saved.server_uid), (None, None));
        } else {
            assert_eq!(
                (saved.server_folder_id, saved.server_uid),
                (Some(folder), Some(7))
            );
        }
    }
    Ok(())
}
