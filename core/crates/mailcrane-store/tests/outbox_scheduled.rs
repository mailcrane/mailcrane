//! #1940: the writes `decide_scheduled` makes to a scheduled message apply
//! only to the message as that pass read it (queued, undecided, due at the
//! same time), a hand-over that failed for now goes back undecided, and a
//! held message is recorded in one write with its Sent copy due at its
//! own time.

use mailcrane_store::{
    AccountId, DraftFields, NewAccount, NewOutboxMessage, OutboxId, OutboxMessage, OutboxState,
    ScheduleMode, Security, SentCopy, Store,
};

type R = Result<(), Box<dyn std::error::Error>>;

const NOW: i64 = 1_800_000_000;
const AT: i64 = NOW + 3_600;

fn account(store: &Store, email: &str) -> Result<AccountId, Box<dyn std::error::Error>> {
    Ok(store.insert_account(&NewAccount {
        display_name: "Ann".into(),
        email: email.into(),
        imap_host: "localhost".into(),
        imap_port: 993,
        imap_security: Security::Tls,
        smtp_host: "localhost".into(),
        smtp_port: 465,
        smtp_security: Security::Tls,
        username: email.into(),
    })?)
}

/// A message scheduled for `AT`, undecided.
fn scheduled(
    store: &Store,
    account: AccountId,
    n: u32,
) -> Result<OutboxId, Box<dyn std::error::Error>> {
    let id = store.insert_outbox(
        &NewOutboxMessage {
            account_id: account,
            raw: b"Subject: Hi\r\n\r\nHello\r\n".to_vec(),
            envelope_from: "ann@example.org".into(),
            envelope_to: vec!["bob@example.net".into()],
            message_id_header: format!("m{n}@example.org"),
            fields: DraftFields {
                subject: "Hi".into(),
                ..Default::default()
            },
            not_before: AT,
            scheduled: true,
            draft_message_id: None,
            draft_server_copy: None,
        },
        NOW,
    )?;
    store.set_schedule_mode(id, ScheduleMode::Pending)?;
    Ok(id)
}

fn row(store: &Store, id: OutboxId) -> Result<OutboxMessage, Box<dyn std::error::Error>> {
    Ok(store.get_outbox(id)?.ok_or("the row is gone")?)
}

#[test]
fn a_claim_or_decision_never_applies_to_a_moved_message() -> R {
    let store = Store::open_in_memory()?;
    let ann = account(&store, "ann@example.org")?;
    let id = scheduled(&store, ann, 1)?;
    assert!(store.reschedule_outbox(id, AT + 60)?);
    assert!(!store.claim_scheduled(id, AT)?, "read before the move");
    assert!(!store.decide_schedule_mode(id, AT, ScheduleMode::Device)?);
    assert_eq!(row(&store, id)?.schedule_mode, ScheduleMode::Pending);
    assert_eq!(row(&store, id)?.state, OutboxState::Queued);
    assert!(store.decide_schedule_mode(id, AT + 60, ScheduleMode::Device)?);
    assert_eq!(row(&store, id)?.schedule_mode, ScheduleMode::Device);
    // Decided already: no second decision.
    assert!(!store.decide_schedule_mode(id, AT + 60, ScheduleMode::Server)?);
    assert!(!store.claim_scheduled(id, AT + 60)?);

    let other = scheduled(&store, ann, 2)?;
    assert!(store.claim_scheduled(other, AT)?);
    assert_eq!(row(&store, other)?.state, OutboxState::Sending);
    assert!(!store.claim_scheduled(other, AT)?, "claimed once");
    assert!(!store.decide_schedule_mode(other, AT, ScheduleMode::Device)?);
    Ok(())
}

#[test]
fn neither_matches_a_message_sent_failed_or_not_scheduled() -> R {
    let store = Store::open_in_memory()?;
    let ann = account(&store, "ann@example.org")?;
    for (n, state) in [OutboxState::Sent, OutboxState::Failed]
        .into_iter()
        .enumerate()
    {
        let id = scheduled(&store, ann, u32::try_from(n)?)?;
        store.set_outbox_state(id, state)?;
        assert!(!store.claim_scheduled(id, AT)?);
        assert!(!store.decide_schedule_mode(id, AT, ScheduleMode::Device)?);
        assert_eq!(row(&store, id)?.state, state);
    }
    let plain = scheduled(&store, ann, 9)?;
    store.set_schedule_mode(plain, ScheduleMode::None)?;
    assert!(!store.claim_scheduled(plain, AT)?);
    assert!(!store.decide_schedule_mode(plain, AT, ScheduleMode::Device)?);
    Ok(())
}

#[test]
fn a_hold_that_failed_for_now_goes_back_undecided_for_its_time() -> R {
    let store = Store::open_in_memory()?;
    let ann = account(&store, "ann@example.org")?;
    let id = scheduled(&store, ann, 1)?;
    assert!(!store.requeue_hold(id, AT, "network")?, "only from sending");
    assert!(store.claim_scheduled(id, AT)?);
    assert!(store.requeue_hold(id, AT, "network")?);
    let m = row(&store, id)?;
    assert_eq!(
        (m.state, m.schedule_mode, m.next_attempt_at, m.attempts),
        (OutboxState::Queued, ScheduleMode::Pending, AT, 0)
    );
    assert_eq!(m.last_error.as_deref(), Some("network"));
    Ok(())
}

#[test]
fn a_held_message_is_one_write_and_its_copy_waits_for_its_time() -> R {
    let store = Store::open_in_memory()?;
    let ann = account(&store, "ann@example.org")?;
    let bea = account(&store, "bea@example.org")?;
    let id = scheduled(&store, ann, 1)?;
    let untouched = scheduled(&store, bea, 2)?;
    let before = row(&store, untouched)?;
    assert!(store.claim_scheduled(id, AT)?);
    assert!(store.requeue_hold(id, AT, "network")?);
    assert!(store.claim_scheduled(id, AT)?);
    assert!(store.outbox_held(id, AT, &["carol@example.com".to_owned()], NOW)?);
    let m = row(&store, id)?;
    assert_eq!(
        (m.state, m.schedule_mode, m.sent_copy, m.sent_at),
        (
            OutboxState::Sent,
            ScheduleMode::Server,
            SentCopy::Pending,
            Some(NOW)
        )
    );
    assert_eq!(m.rejected, ["carol@example.com"]);
    assert_eq!(m.last_error, None);
    let due = |at| -> Result<Vec<OutboxId>, Box<dyn std::error::Error>> {
        Ok(store
            .pending_sent_copies(ann, at)?
            .into_iter()
            .map(|m| m.id)
            .collect())
    };
    assert!(due(NOW)?.is_empty());
    assert!(due(AT - 1)?.is_empty());
    assert_eq!(due(AT)?, [id]);
    assert_eq!(store.count_pending_sent_copies(ann)?, 1);
    // The other account's message is as it was.
    let after = row(&store, untouched)?;
    assert_eq!(
        (after.state, after.schedule_mode, after.not_before),
        (before.state, before.schedule_mode, before.not_before)
    );
    Ok(())
}

/// #1978: a hold recorded late (its first write failed) lands only on the
/// hand-over as its claim left it, never on a message that moved on.
#[test]
fn outbox_held_never_writes_a_message_that_moved_on() -> R {
    let store = Store::open_in_memory()?;
    let ann = account(&store, "ann@example.org")?;
    let id = scheduled(&store, ann, 1)?;
    // Queued undecided at its time looks like what a recovery leaves of a
    // hand-over (#1999 review): only the ids the server accepted are ever
    // recorded. Moved to another time, it isn't this hold.
    assert!(store.reschedule_outbox(id, AT + 60)?);
    let before = row(&store, id)?;
    assert!(!store.outbox_held(id, AT, &[], NOW)?, "rescheduled");
    assert_eq!(row(&store, id)?, before, "nothing written");
    assert!(store.reschedule_outbox(id, AT)?);
    // A device send in progress isn't a hand-over.
    assert!(store.decide_schedule_mode(id, AT, ScheduleMode::Device)?);
    store.set_outbox_state(id, OutboxState::Sending)?;
    let device = row(&store, id)?;
    assert!(
        !store.outbox_held(id, AT, &[], NOW)?,
        "sending, but decided"
    );
    assert_eq!(row(&store, id)?, device, "nothing written");
    // Recorded once: a second write doesn't apply.
    let other = scheduled(&store, ann, 2)?;
    assert!(store.claim_scheduled(other, AT)?);
    assert!(store.outbox_held(other, AT, &[], NOW)?);
    assert!(!store.outbox_held(other, AT, &[], NOW + 60)?);
    assert_eq!(
        row(&store, other)?.sent_at,
        Some(NOW),
        "the first write stands"
    );
    // Gone (Undo, Delete): nothing to write.
    let gone = scheduled(&store, ann, 3)?;
    assert!(store.claim_scheduled(gone, AT)?);
    store.set_outbox_state(gone, OutboxState::Queued)?;
    assert!(store.take_outbox(gone)?.is_some());
    assert!(!store.outbox_held(gone, AT, &[], NOW)?);
    assert!(store.get_outbox(gone)?.is_none());
    Ok(())
}

/// #1999 review: a recovery that queued the hand-over for the device
/// meanwhile is taken back, while the device hasn't tried it and its time
/// is still the hand-over's; anything else that moved on is left alone.
#[test]
fn outbox_held_takes_back_only_what_a_recovery_left() -> R {
    let store = Store::open_in_memory()?;
    let ann = account(&store, "ann@example.org")?;
    let requeued = |n| -> Result<OutboxId, Box<dyn std::error::Error>> {
        let id = scheduled(&store, ann, n)?;
        assert!(store.claim_scheduled(id, AT)?);
        assert!(store.requeue_for_device(id, AT)?);
        Ok(id)
    };
    let taken = requeued(1)?;
    assert!(store.outbox_held(taken, AT, &[], NOW)?);
    let m = row(&store, taken)?;
    assert_eq!(
        (m.state, m.schedule_mode, m.sent_at),
        (OutboxState::Sent, ScheduleMode::Server, Some(NOW))
    );
    // Queued again undecided, by start-up recovery after its time.
    let undecided = scheduled(&store, ann, 5)?;
    assert!(store.claim_scheduled(undecided, AT)?);
    assert!(store.requeue_interrupted(undecided, AT + 5)?);
    assert!(store.outbox_held(undecided, AT, &[], NOW)?);
    assert_eq!(row(&store, undecided)?.schedule_mode, ScheduleMode::Server);
    // A hold of another time isn't this one.
    let other_time = requeued(2)?;
    let before = row(&store, other_time)?;
    assert!(!store.outbox_held(other_time, AT + 60, &[], NOW)?);
    assert_eq!(row(&store, other_time)?, before, "nothing written");
    // The device is sending it.
    let sending = requeued(3)?;
    store.set_outbox_state(sending, OutboxState::Sending)?;
    let before = row(&store, sending)?;
    assert!(!store.outbox_held(sending, AT, &[], NOW)?);
    assert_eq!(row(&store, sending)?, before, "nothing written");
    // The device tried it and failed.
    let tried = requeued(4)?;
    store.outbox_retry_at(tried, 1, AT + 60, "network")?;
    let before = row(&store, tried)?;
    assert!(!store.outbox_held(tried, AT, &[], NOW)?);
    assert_eq!(row(&store, tried)?, before, "nothing written");
    Ok(())
}

/// #1940 review: back to the device in one write, only from a hand-over.
#[test]
fn a_failed_hand_over_goes_to_the_device_in_one_write() -> R {
    let store = Store::open_in_memory()?;
    let ann = account(&store, "ann@example.org")?;
    let id = scheduled(&store, ann, 1)?;
    assert!(!store.requeue_for_device(id, AT)?, "only from sending");
    assert!(store.claim_scheduled(id, AT)?);
    assert!(store.requeue_hold(id, AT, "network")?);
    assert!(store.claim_scheduled(id, AT)?);
    assert!(store.requeue_for_device(id, AT)?);
    let m = row(&store, id)?;
    assert_eq!(
        (m.state, m.schedule_mode, m.next_attempt_at, m.attempts),
        (OutboxState::Queued, ScheduleMode::Device, AT, 0)
    );
    assert_eq!(m.last_error, None, "waiting for its time, not failed");
    // A device send in progress isn't a hand-over.
    store.set_outbox_state(id, OutboxState::Sending)?;
    assert!(!store.requeue_for_device(id, AT)?);
    Ok(())
}

/// #1940 review: a move starts afresh, so an error from before it doesn't
/// count as a failed hand-over at the new time.
#[test]
fn a_move_clears_the_last_error() -> R {
    let store = Store::open_in_memory()?;
    let ann = account(&store, "ann@example.org")?;
    let id = scheduled(&store, ann, 1)?;
    assert!(store.claim_scheduled(id, AT)?);
    assert!(store.requeue_hold(id, AT, "network")?);
    assert!(store.reschedule_outbox(id, AT + 60)?);
    assert_eq!(row(&store, id)?.last_error, None);
    Ok(())
}

/// #1970 review: the device's claim applies only to a message due now,
/// and takes an undecided one for the device in the same write, so a
/// message moved meanwhile is never sent early, nor left `sending` and
/// undecided for recovery to take for a hand-over.
#[test]
fn the_device_claim_applies_only_when_due_and_decides_it() -> R {
    let store = Store::open_in_memory()?;
    let ann = account(&store, "ann@example.org")?;
    let id = scheduled(&store, ann, 1)?;
    assert!(store.reschedule_outbox(id, AT + 60)?);
    assert!(!store.claim_due_outbox(id, AT)?, "moved after the read");
    let m = row(&store, id)?;
    assert_eq!(
        (m.state, m.schedule_mode),
        (OutboxState::Queued, ScheduleMode::Pending)
    );
    assert!(store.claim_due_outbox(id, AT + 60)?);
    let m = row(&store, id)?;
    assert_eq!(
        (m.state, m.schedule_mode),
        (OutboxState::Sending, ScheduleMode::Device)
    );
    assert!(!store.claim_due_outbox(id, AT + 60)?, "claimed once");
    // A message that isn't scheduled keeps its mode.
    let plain = scheduled(&store, ann, 2)?;
    store.set_schedule_mode(plain, ScheduleMode::None)?;
    assert!(store.claim_due_outbox(plain, AT)?);
    assert_eq!(row(&store, plain)?.schedule_mode, ScheduleMode::None);
    Ok(())
}

/// #1970 self-review: deciding who sends a message, or queueing a
/// hand-over again after a sign-out, leaves no error from before.
#[test]
fn deciding_or_requeueing_clears_the_last_error() -> R {
    let store = Store::open_in_memory()?;
    let ann = account(&store, "ann@example.org")?;
    let id = scheduled(&store, ann, 1)?;
    assert!(store.claim_scheduled(id, AT)?);
    assert!(store.requeue_hold(id, AT, "network")?);
    assert!(store.decide_schedule_mode(id, AT, ScheduleMode::Server)?);
    assert_eq!(row(&store, id)?.last_error, None);
    let other = scheduled(&store, ann, 2)?;
    assert!(store.claim_scheduled(other, AT)?);
    assert!(store.requeue_hold(other, AT, "network")?);
    assert!(store.claim_scheduled(other, AT)?);
    assert!(store.requeue_interrupted(other, AT)?);
    assert_eq!(row(&store, other)?.last_error, None);
    Ok(())
}
