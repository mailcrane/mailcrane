//! #263: an answer to a calendar invite is recorded with the outbox message
//! carrying it, and its state follows that message.

use mailcrane_store::{
    AccountId, DraftFields, InviteAnswer, InviteKey, InviteReplyState, NewAccount,
    NewOutboxMessage, OutboxId, Security, Store, StoreError,
};

type R = Result<(), Box<dyn std::error::Error>>;

const NOW: i64 = 1_800_000_000;

fn store() -> Result<(Store, AccountId), StoreError> {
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
    Ok((store, account))
}

fn key(account: AccountId) -> InviteKey {
    InviteKey {
        account_id: account,
        ical_uid: "event-1@example.com".into(),
        recurrence_id: String::new(),
    }
}

/// Records an answer that must go in.
fn insert(
    store: &Store,
    k: &InviteKey,
    sequence: u32,
    answer: InviteAnswer,
    account: AccountId,
) -> Result<OutboxId, Box<dyn std::error::Error>> {
    store
        .insert_invite_reply(k, sequence, answer, &reply(account), NOW)?
        .ok_or_else(|| "refused".into())
}

fn reply(account: AccountId) -> NewOutboxMessage {
    NewOutboxMessage {
        account_id: account,
        raw: b"Subject: Accepted\r\n\r\nAccepted\r\n".to_vec(),
        envelope_from: "ann@example.org".into(),
        envelope_to: vec!["org@example.com".into()],
        message_id_header: "r1@example.org".into(),
        fields: DraftFields {
            subject: "Accepted".into(),
            ..Default::default()
        },
        not_before: 0,
        scheduled: false,
        draft_message_id: None,
        draft_server_copy: None,
    }
}

#[test]
fn a_reply_goes_pending_then_sent() -> R {
    let (store, account) = store()?;
    let k = key(account);
    assert!(store.invite_reply(&k)?.is_none());
    let id = insert(&store, &k, 2, InviteAnswer::Accepted, account)?;
    let Some(row) = store.invite_reply(&k)? else {
        return Err("recorded".into());
    };
    assert_eq!(row.sequence, 2);
    assert_eq!(row.answer, InviteAnswer::Accepted);
    assert_eq!(row.state, InviteReplyState::Pending);
    assert_eq!(row.outbox_id, Some(id));
    assert_eq!(row.replied_at, NOW);
    assert!(store.get_outbox(id)?.is_some());

    assert!(store.claim_outbox(id)?);
    assert_eq!(
        store.invite_reply(&k)?.map(|r| r.state),
        Some(InviteReplyState::Pending)
    );
    store.outbox_sent(id, &[], NOW + 1)?;
    assert_eq!(
        store.invite_reply(&k)?.map(|r| r.state),
        Some(InviteReplyState::Sent)
    );
    // Clearing the sent message from the outbox keeps the answer.
    let _ = store.take_outbox(id)?;
    assert_eq!(
        store.invite_reply(&k)?.map(|r| r.state),
        Some(InviteReplyState::Sent)
    );
    Ok(())
}

#[test]
fn a_failed_reply_can_be_answered_again_and_a_retry_is_pending() -> R {
    let (store, account) = store()?;
    let k = key(account);
    let id = insert(&store, &k, 0, InviteAnswer::Declined, account)?;
    assert!(store.claim_outbox(id)?);
    store.outbox_failed(id, 3, "rejected")?;
    assert_eq!(
        store.invite_reply(&k)?.map(|r| r.state),
        Some(InviteReplyState::Failed)
    );
    assert!(store.requeue_outbox(id, NOW + 5)?);
    assert_eq!(
        store.invite_reply(&k)?.map(|r| r.state),
        Some(InviteReplyState::Pending)
    );

    // A new answer replaces the old one, and the old reply, queued again,
    // leaves the outbox: only the new answer goes.
    let again = insert(&store, &k, 0, InviteAnswer::Tentative, account)?;
    let Some(row) = store.invite_reply(&k)? else {
        return Err("recorded".into());
    };
    assert_eq!(row.answer, InviteAnswer::Tentative);
    assert_eq!(row.outbox_id, Some(again));
    assert!(store.get_outbox(id)?.is_none());
    Ok(())
}

#[test]
fn a_new_answer_takes_back_a_reply_still_in_its_undo_window() -> R {
    let (store, account) = store()?;
    let k = key(account);
    let first = insert(&store, &k, 0, InviteAnswer::Accepted, account)?;
    // The organizer moves the meeting (SEQUENCE:1) before the reply went.
    let second = insert(&store, &k, 1, InviteAnswer::Declined, account)?;
    assert!(store.get_outbox(first)?.is_none());
    let Some(row) = store.invite_reply(&k)? else {
        return Err("recorded".into());
    };
    assert_eq!((row.sequence, row.outbox_id), (1, Some(second)));
    assert_eq!(row.state, InviteReplyState::Pending);
    Ok(())
}

#[test]
fn no_new_answer_while_the_earlier_reply_is_being_sent() -> R {
    let (store, account) = store()?;
    let k = key(account);
    let first = insert(&store, &k, 0, InviteAnswer::Accepted, account)?;
    assert!(store.claim_outbox(first)?);
    let outbox_before = store.list_outbox(account)?.len();
    assert_eq!(
        store.insert_invite_reply(&k, 1, InviteAnswer::Declined, &reply(account), NOW)?,
        None
    );
    assert_eq!(store.list_outbox(account)?.len(), outbox_before);
    // The first reply is still the one tracked, and its result lands.
    store.outbox_sent(first, &[], NOW + 6)?;
    let Some(row) = store.invite_reply(&k)? else {
        return Err("recorded".into());
    };
    assert_eq!((row.sequence, row.outbox_id), (0, Some(first)));
    assert_eq!(row.state, InviteReplyState::Sent);
    assert!(store.is_invite_reply(first)?);
    Ok(())
}

#[test]
fn undoing_an_answer_to_an_update_brings_back_the_answer_sent_before() -> R {
    let (store, account) = store()?;
    let k = key(account);
    let first = insert(&store, &k, 0, InviteAnswer::Accepted, account)?;
    assert!(store.claim_outbox(first)?);
    store.outbox_sent(first, &[], NOW)?;
    // SEQUENCE 1 is answered, then taken back.
    let second = insert(&store, &k, 1, InviteAnswer::Declined, account)?;
    assert!(store.undo_invite_reply(second)?);
    let Some(row) = store.invite_reply(&k)? else {
        return Err("the earlier answer stays".into());
    };
    assert_eq!(
        (row.sequence, row.answer, row.state),
        (0, InviteAnswer::Accepted, InviteReplyState::Sent)
    );
    assert_eq!(row.replied_at, NOW);
    // A newer answer that fails leaves the earlier one in force.
    let failed = store
        .insert_invite_reply(&k, 1, InviteAnswer::Declined, &reply(account), NOW + 50)?
        .ok_or("refused")?;
    assert!(store.claim_outbox(failed)?);
    store.outbox_failed(failed, 1, "refused")?;
    let Some(row) = store.invite_reply(&k)? else {
        return Err("the earlier answer stays".into());
    };
    assert_eq!(
        (row.sequence, row.answer, row.state, row.outbox_id),
        (0, InviteAnswer::Accepted, InviteReplyState::Sent, None)
    );
    // Once a newer answer is sent, the earlier one is no longer kept.
    let third = insert(&store, &k, 1, InviteAnswer::Tentative, account)?;
    assert!(store.claim_outbox(third)?);
    store.outbox_sent(third, &[], NOW)?;
    let Some(row) = store.invite_reply(&k)? else {
        return Err("recorded".into());
    };
    assert_eq!(
        (row.sequence, row.answer, row.state),
        (1, InviteAnswer::Tentative, InviteReplyState::Sent)
    );
    Ok(())
}

#[test]
fn a_reply_deleted_before_it_went_leaves_the_invite_unanswered() -> R {
    let (store, account) = store()?;
    let k = key(account);
    let id = insert(&store, &k, 0, InviteAnswer::Accepted, account)?;
    assert!(store.take_outbox(id)?.is_some());
    assert!(store.invite_reply(&k)?.is_none());
    Ok(())
}

#[test]
fn occurrences_are_answered_apart() -> R {
    let (store, account) = store()?;
    let whole = key(account);
    let one = InviteKey {
        recurrence_id: "RECURRENCE-ID:20270105T100000Z".into(),
        ..key(account)
    };
    insert(&store, &whole, 1, InviteAnswer::Accepted, account)?;
    insert(&store, &one, 1, InviteAnswer::Declined, account)?;
    assert_eq!(
        store.invite_reply(&whole)?.map(|r| r.answer),
        Some(InviteAnswer::Accepted)
    );
    assert_eq!(
        store.invite_reply(&one)?.map(|r| r.answer),
        Some(InviteAnswer::Declined)
    );
    Ok(())
}

#[test]
fn undo_takes_back_a_queued_reply_only() -> R {
    let (store, account) = store()?;
    let k = key(account);
    let id = insert(&store, &k, 0, InviteAnswer::Accepted, account)?;
    assert!(store.claim_outbox(id)?);
    assert!(!store.undo_invite_reply(id)?, "being sent");
    store.outbox_retry_at(id, 1, NOW + 30, "network")?;
    assert!(store.undo_invite_reply(id)?);
    assert!(store.get_outbox(id)?.is_none());
    assert!(store.invite_reply(&k)?.is_none());

    // A message that isn't a reply is left alone.
    let other = store.insert_outbox(&reply(account), NOW)?;
    assert!(!store.undo_invite_reply(other)?);
    assert!(store.get_outbox(other)?.is_some());
    Ok(())
}

#[test]
fn removing_the_account_removes_its_answers() -> R {
    let (store, account) = store()?;
    let k = key(account);
    let id = insert(&store, &k, 0, InviteAnswer::Accepted, account)?;
    // Sent, so only the account's cascade can remove it.
    assert!(store.claim_outbox(id)?);
    store.outbox_sent(id, &[], NOW + 1)?;
    assert!(store.delete_account(account)?);
    assert!(store.invite_reply(&k)?.is_none());
    Ok(())
}
