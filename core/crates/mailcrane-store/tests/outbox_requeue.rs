//! #1360: the user's Retry (`requeue_outbox`) queues only a failed message
//! again; only the sender's own recovery (`requeue_interrupted`) may queue a
//! message in `sending` again. A Retry during a live send could otherwise
//! put it back in the queue, and it could go out twice.

use mailcrane_store::{
    DraftFields, NewAccount, NewOutboxMessage, OutboxId, OutboxMessage, OutboxState, Security,
    Store, StoreError,
};

type R = Result<(), Box<dyn std::error::Error>>;

const NOW: i64 = 1_800_000_000;

/// A store with one message in each state, after one failed try that left
/// it due at `NOW + 60` with 2 attempts.
fn store_with_each_state() -> Result<(Store, Vec<(OutboxState, OutboxId)>), StoreError> {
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
    let mut rows = Vec::new();
    for (n, state) in [
        OutboxState::Queued,
        OutboxState::Sending,
        OutboxState::Failed,
        OutboxState::Sent,
    ]
    .into_iter()
    .enumerate()
    {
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
                not_before: NOW,
                scheduled: false,
                draft_message_id: None,
                draft_server_copy: None,
            },
            NOW,
        )?;
        store.outbox_retry_at(id, 2, NOW + 60, "network")?;
        store.set_outbox_state(id, state)?;
        rows.push((state, id));
    }
    Ok((store, rows))
}

fn row(store: &Store, id: OutboxId) -> Result<OutboxMessage, Box<dyn std::error::Error>> {
    Ok(store.get_outbox(id)?.ok_or("the row is gone")?)
}

/// Calls `requeue` on a row in each state; only `matching` changes, to
/// queued with 0 attempts and due at `NOW + 1`.
fn only_changes(
    requeue: impl Fn(&Store, OutboxId) -> Result<bool, StoreError>,
    matching: OutboxState,
) -> R {
    let (store, rows) = store_with_each_state()?;
    for (state, id) in rows {
        let changed = requeue(&store, id)?;
        let m = row(&store, id)?;
        if state == matching {
            assert!(changed, "{state:?} should be queued again");
            assert_eq!(
                (m.state, m.attempts, m.next_attempt_at),
                (OutboxState::Queued, 0, NOW + 1)
            );
        } else {
            assert!(!changed, "{state:?} should be left alone");
            assert_eq!(
                (m.state, m.attempts, m.next_attempt_at),
                (state, 2, NOW + 60),
                "{state:?} changed"
            );
        }
    }
    Ok(())
}

#[test]
fn retry_requeues_only_a_failed_message() -> R {
    only_changes(|s, id| s.requeue_outbox(id, NOW + 1), OutboxState::Failed)
}

#[test]
fn recovery_requeues_only_a_message_being_sent() -> R {
    only_changes(
        |s, id| s.requeue_interrupted(id, NOW + 1),
        OutboxState::Sending,
    )
}

#[test]
fn neither_finds_a_missing_message() -> R {
    let (store, _) = store_with_each_state()?;
    assert!(!store.requeue_outbox(OutboxId(999), NOW)?);
    assert!(!store.requeue_interrupted(OutboxId(999), NOW)?);
    Ok(())
}
