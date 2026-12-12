//! #1974: when the account's next Sent copy comes due after now (a
//! server-held message's copy waits for its time, a deferred one for its
//! retry), and which accounts have one due, so the app wakes to save them.

use mailcrane_store::{
    AccountId, DraftFields, NewAccount, NewOutboxMessage, OutboxId, ScheduleMode, Security,
    SentCopy, Store, COPY_WAKE_ATTEMPTS,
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

fn message(
    store: &Store,
    account: AccountId,
    n: u32,
    not_before: i64,
    scheduled: bool,
) -> Result<OutboxId, Box<dyn std::error::Error>> {
    Ok(store.insert_outbox(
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
            not_before,
            scheduled,
            draft_message_id: None,
            draft_server_copy: None,
        },
        NOW,
    )?)
}

/// Handed over at `NOW` for the server to send at `at`: its copy is due
/// then.
fn held(
    store: &Store,
    account: AccountId,
    n: u32,
    at: i64,
) -> Result<OutboxId, Box<dyn std::error::Error>> {
    let id = message(store, account, n, at, true)?;
    store.set_schedule_mode(id, ScheduleMode::Pending)?;
    assert!(store.claim_scheduled(id, at)?);
    assert!(store.outbox_held(id, at, &[], NOW)?);
    Ok(id)
}

/// Sent by this device at `NOW`: its copy is due at once.
fn sent_now(
    store: &Store,
    account: AccountId,
    n: u32,
) -> Result<OutboxId, Box<dyn std::error::Error>> {
    let id = message(store, account, n, NOW, false)?;
    store.outbox_sent(id, &[], NOW)?;
    Ok(id)
}

#[test]
fn next_sent_copy_at_is_the_earliest_later_one() -> R {
    let store = Store::open_in_memory()?;
    let ann = account(&store, "ann@example.org")?;
    assert_eq!(store.next_sent_copy_at(ann, NOW)?, None, "nothing sent");
    held(&store, ann, 1, AT + 600)?;
    held(&store, ann, 2, AT)?;
    sent_now(&store, ann, 3)?;
    assert_eq!(store.next_sent_copy_at(ann, NOW)?, Some(AT));
    // At its time the earlier one is due, not later: the next one is named.
    assert_eq!(store.next_sent_copy_at(ann, AT)?, Some(AT + 600));
    assert_eq!(store.next_sent_copy_at(ann, AT + 600)?, None);
    Ok(())
}

#[test]
fn next_sent_copy_at_skips_saved_failed_and_skipped_copies() -> R {
    let store = Store::open_in_memory()?;
    let ann = account(&store, "ann@example.org")?;
    for (n, copy) in [
        (1, SentCopy::Saved),
        (2, SentCopy::Failed),
        (3, SentCopy::Skipped),
    ] {
        let id = held(&store, ann, n, AT)?;
        store.set_sent_copy(id, copy)?;
    }
    assert_eq!(store.next_sent_copy_at(ann, NOW)?, None);
    Ok(())
}

#[test]
fn next_sent_copy_at_is_per_account() -> R {
    let store = Store::open_in_memory()?;
    let ann = account(&store, "ann@example.org")?;
    let bea = account(&store, "bea@example.org")?;
    held(&store, bea, 1, AT)?;
    assert_eq!(store.next_sent_copy_at(ann, NOW)?, None);
    assert_eq!(store.next_sent_copy_at(bea, NOW)?, Some(AT));
    Ok(())
}

/// A copy deferred after a failure for now waits for its retry: that time
/// counts too (same root cause, spec).
#[test]
fn next_sent_copy_at_counts_a_deferred_copy() -> R {
    let store = Store::open_in_memory()?;
    let ann = account(&store, "ann@example.org")?;
    let id = sent_now(&store, ann, 1)?;
    assert_eq!(store.next_sent_copy_at(ann, NOW)?, None, "due now");
    store.defer_sent_copy(id, 1, NOW + 120)?;
    assert_eq!(store.next_sent_copy_at(ann, NOW)?, Some(NOW + 120));
    Ok(())
}

#[test]
fn sent_copy_accounts_lists_those_with_a_copy_due() -> R {
    let store = Store::open_in_memory()?;
    let ann = account(&store, "ann@example.org")?;
    let bea = account(&store, "bea@example.org")?;
    let cid = account(&store, "cid@example.org")?;
    held(&store, ann, 1, AT)?;
    held(&store, bea, 2, AT + 600)?;
    let saved = sent_now(&store, cid, 3)?;
    store.set_sent_copy(saved, SentCopy::Saved)?;
    assert!(store.sent_copy_accounts(NOW)?.is_empty());
    assert_eq!(store.sent_copy_accounts(AT)?, [ann]);
    assert_eq!(store.sent_copy_accounts(AT + 600)?, [ann, bea]);
    Ok(())
}

#[test]
fn next_sent_copy_wake_is_the_earliest_of_every_account() -> R {
    let store = Store::open_in_memory()?;
    let ann = account(&store, "ann@example.org")?;
    let bea = account(&store, "bea@example.org")?;
    assert_eq!(store.next_sent_copy_wake(NOW)?, None);
    held(&store, ann, 1, AT + 600)?;
    let id = sent_now(&store, bea, 2)?;
    assert_eq!(
        store.next_sent_copy_wake(NOW)?,
        Some(AT + 600),
        "due now isn't later"
    );
    store.defer_sent_copy(id, 1, NOW + 120)?;
    assert_eq!(
        store.next_sent_copy_wake(NOW)?,
        Some(NOW + 120),
        "a deferred retry"
    );
    store.set_sent_copy(id, SentCopy::Saved)?;
    assert_eq!(store.next_sent_copy_wake(NOW)?, Some(AT + 600));
    assert_eq!(store.next_sent_copy_wake(AT + 600)?, None, "due by then");
    Ok(())
}

/// #1974 review: a copy that keeps failing stops waking the app after
/// [`COPY_WAKE_ATTEMPTS`] tries; syncs still retry it.
#[test]
fn a_copy_failing_again_and_again_stops_waking() -> R {
    let store = Store::open_in_memory()?;
    let ann = account(&store, "ann@example.org")?;
    let id = sent_now(&store, ann, 1)?;
    store.defer_sent_copy(id, COPY_WAKE_ATTEMPTS - 1, NOW + 600)?;
    assert_eq!(store.next_sent_copy_at(ann, NOW)?, Some(NOW + 600));
    assert_eq!(store.next_sent_copy_wake(NOW)?, Some(NOW + 600));
    store.defer_sent_copy(id, COPY_WAKE_ATTEMPTS, NOW + 600)?;
    assert_eq!(store.next_sent_copy_at(ann, NOW)?, None);
    assert_eq!(store.next_sent_copy_wake(NOW)?, None);
    assert_eq!(
        store.sent_copy_accounts(NOW + 600)?,
        [ann],
        "still due for a sync"
    );
    Ok(())
}
