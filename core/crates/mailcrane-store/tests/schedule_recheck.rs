//! #1973: when to ask the server again about an account's undecided
//! scheduled messages, kept with the account through the store.

use mailcrane_store::{
    AccountId, DraftFields, NewAccount, NewOutboxMessage, OutboxId, ScheduleMode, Security, Store,
};
use rusqlite::Connection;

type R = Result<(), Box<dyn std::error::Error>>;

const NOW: i64 = 1_800_000_000;
/// Far ahead of the wall clock, so the upgrade test's message is ahead.
const AT: i64 = 4_000_000_000;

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

#[test]
fn a_new_account_has_no_recheck() -> R {
    let store = Store::open_in_memory()?;
    let a = account(&store, "ann@example.org")?;
    assert_eq!(store.schedule_recheck(a)?, (None, 0));
    assert_eq!(
        store.schedule_recheck(AccountId(999))?,
        (None, 0),
        "no such account"
    );
    Ok(())
}

/// The back-off, worked out by hand: 300 · 2^(n-1) seconds, at most 3600.
#[test]
fn each_note_doubles_the_wait_up_to_an_hour_and_reads_back() -> R {
    let store = Store::open_in_memory()?;
    let a = account(&store, "ann@example.org")?;
    for (n, gap) in [300, 600, 1_200, 2_400, 3_600, 3_600, 3_600]
        .into_iter()
        .enumerate()
    {
        let at = store.note_schedule_recheck(a, NOW)?;
        assert_eq!(at, Some(NOW + gap), "try {}", n + 1);
        assert_eq!(store.schedule_recheck(a)?, (Some(NOW + gap), n as i64 + 1));
    }
    Ok(())
}

#[test]
fn clearing_starts_the_back_off_again() -> R {
    let store = Store::open_in_memory()?;
    let a = account(&store, "ann@example.org")?;
    store.note_schedule_recheck(a, NOW)?;
    store.note_schedule_recheck(a, NOW)?;
    store.clear_schedule_recheck(a)?;
    assert_eq!(store.schedule_recheck(a)?, (None, 0));
    assert_eq!(
        store.note_schedule_recheck(a, NOW + 10)?,
        Some(NOW + 10 + 300)
    );
    // Clearing one with none set is a no-op.
    store.clear_schedule_recheck(a)?;
    store.clear_schedule_recheck(a)?;
    assert_eq!(store.schedule_recheck(a)?, (None, 0));
    Ok(())
}

#[test]
fn only_the_noted_account_gets_a_recheck() -> R {
    let store = Store::open_in_memory()?;
    let a = account(&store, "ann@example.org")?;
    let b = account(&store, "bob@example.org")?;
    store.note_schedule_recheck(a, NOW)?;
    assert_eq!(store.schedule_recheck(b)?, (None, 0));
    store.note_schedule_recheck(b, NOW)?;
    store.clear_schedule_recheck(b)?;
    assert_eq!(store.schedule_recheck(a)?, (Some(NOW + 300), 1));
    Ok(())
}

/// An account deleted while its pass ran (#1973 review): noting writes
/// nothing and is no error, so the pass goes on.
#[test]
fn noting_a_deleted_account_is_a_no_op() -> R {
    let store = Store::open_in_memory()?;
    let a = account(&store, "ann@example.org")?;
    assert_eq!(store.note_schedule_recheck(AccountId(999), NOW)?, None);
    store.clear_schedule_recheck(AccountId(999))?;
    assert_eq!(store.schedule_recheck(a)?, (None, 0));
    Ok(())
}

/// Weeks offline: a huge count, or a time near the end of i64, never
/// overflows.
#[test]
fn a_huge_count_or_late_clock_does_not_overflow() -> R {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("m.db");
    let store = Store::open(&path)?;
    let a = account(&store, "ann@example.org")?;
    Connection::open(&path)?.execute(
        "UPDATE accounts SET schedule_recheck_failures = ?2 WHERE id = ?1",
        rusqlite::params![a.0, i64::MAX],
    )?;
    assert_eq!(store.note_schedule_recheck(a, NOW)?, Some(NOW + 3_600));
    assert_eq!(
        store.note_schedule_recheck(a, i64::MAX - 10)?,
        Some(i64::MAX)
    );
    Ok(())
}

/// A database an older build wrote, before migration 0059: its accounts
/// get no recheck and a count of 0.
#[test]
fn an_old_database_gets_the_columns_with_their_defaults() -> R {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("m.db");
    let a = account(&Store::open(&path)?, "ann@example.org")?;
    Connection::open(&path)?.execute_batch(
        "DROP TRIGGER drafts_upload_leftover;
         DROP TABLE jmap_search_rows;
             DROP TABLE templates;
             DROP TABLE imap_search_rows;
             DROP TRIGGER gone_copies_remember;
             DROP TABLE gone_copies;
             ALTER TABLE accounts DROP COLUMN own_domains;
             ALTER TABLE accounts DROP COLUMN outside_note_enabled;
             ALTER TABLE accounts DROP COLUMN reply_all_threshold;
             ALTER TABLE pending_op_messages DROP COLUMN copied_uid;
             DROP TRIGGER copy_claims_release;
             DROP TABLE copy_claims;
             DROP TABLE headers_owed;
             DROP TRIGGER correspondents_received_placeholder;
             ALTER TABLE messages DROP COLUMN unreadable;
             DROP TABLE meta;
             DROP TABLE blocked_senders;
             DROP TABLE jmap_paging;
         DROP TABLE draft_upload_leftovers;
         ALTER TABLE drafts DROP COLUMN upload_folder_id;
         ALTER TABLE drafts DROP COLUMN upload_uidvalidity;
         ALTER TABLE drafts DROP COLUMN upload_first_uidnext;
         ALTER TABLE drafts DROP COLUMN upload_uidnext;
         ALTER TABLE drafts DROP COLUMN upload_version;
         ALTER TABLE drafts DROP COLUMN upload_hashes;
             DROP TABLE one_time_fixup_failures;
             DROP TABLE one_time_fixups;
             ALTER TABLE drafts DROP COLUMN upload_field_hashes;
             ALTER TABLE drafts DROP COLUMN keep_photo_details;
             ALTER TABLE outbox DROP COLUMN keep_photo_details;
             ALTER TABLE outbox_deleted DROP COLUMN keep_photo_details;
         ALTER TABLE pending_ops DROP COLUMN target_uidnext;
         ALTER TABLE pending_ops DROP COLUMN target_uidvalidity;
         ALTER TABLE autocrypt_peers DROP COLUMN previous_fingerprint;
         ALTER TABLE autocrypt_peers DROP COLUMN key_changed_at;
         ALTER TABLE accounts DROP COLUMN pgp_require_screen_lock;
         DROP INDEX idx_messages_text_state;
         ALTER TABLE messages DROP COLUMN text_state;
         ALTER TABLE accounts DROP COLUMN read_receipts;
         ALTER TABLE drafts DROP COLUMN request_read_receipt;
         ALTER TABLE outbox DROP COLUMN request_read_receipt;
         ALTER TABLE outbox DROP COLUMN receipt;
         ALTER TABLE outbox_deleted DROP COLUMN request_read_receipt;
         ALTER TABLE outbox_deleted DROP COLUMN receipt;
         ALTER TABLE accounts DROP COLUMN schedule_recheck_at;
         ALTER TABLE accounts DROP COLUMN schedule_recheck_failures;
         ALTER TABLE drafts DROP COLUMN security_scheme;
         ALTER TABLE drafts DROP COLUMN security_chosen;
         ALTER TABLE outbox DROP COLUMN security_scheme;
         ALTER TABLE outbox DROP COLUMN security_chosen;
         ALTER TABLE outbox_deleted DROP COLUMN security_scheme;
         ALTER TABLE outbox_deleted DROP COLUMN security_chosen;
         ALTER TABLE outbox DROP COLUMN give_up_from;
         ALTER TABLE outbox_deleted DROP COLUMN give_up_from;
         DROP INDEX idx_messages_text_bytes;
         ALTER TABLE messages DROP COLUMN text_dropped;
         ALTER TABLE messages DROP COLUMN text_bytes;
         DROP TABLE smime_cert_addresses; DROP TABLE smime_certs;
         PRAGMA user_version = 58;",
    )?;
    let store = Store::open(&path)?;
    assert_eq!(store.schema_version()?, 92);
    assert_eq!(store.schedule_recheck(a)?, (None, 0));
    assert_eq!(store.note_schedule_recheck(a, NOW)?, Some(NOW + 300));
    Ok(())
}

/// Before 0059, a hand-over that failed for now (its `last_error` set) got a
/// look within a few minutes (#1940 review). The upgrade keeps that: such an
/// account gets a recheck 5 minutes after the upgrade (#1973 review); an
/// account without one gets none.
#[test]
fn an_upgrade_keeps_the_quick_look_for_a_failed_hand_over() -> R {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("m.db");
    let (ann, bob) = {
        let store = Store::open(&path)?;
        let ann = account(&store, "ann@example.org")?;
        let bob = account(&store, "bob@example.org")?;
        let failed = scheduled(&store, ann, 1)?;
        assert!(store.claim_scheduled(failed, AT)?);
        assert!(store.requeue_hold(failed, AT, "network")?);
        scheduled(&store, bob, 2)?;
        (ann, bob)
    };
    Connection::open(&path)?.execute_batch(
        "DROP TRIGGER drafts_upload_leftover;
         DROP TABLE jmap_search_rows;
             DROP TABLE templates;
             DROP TABLE imap_search_rows;
             DROP TRIGGER gone_copies_remember;
             DROP TABLE gone_copies;
             ALTER TABLE accounts DROP COLUMN own_domains;
             ALTER TABLE accounts DROP COLUMN outside_note_enabled;
             ALTER TABLE accounts DROP COLUMN reply_all_threshold;
             ALTER TABLE pending_op_messages DROP COLUMN copied_uid;
             DROP TRIGGER copy_claims_release;
             DROP TABLE copy_claims;
             DROP TABLE headers_owed;
             DROP TRIGGER correspondents_received_placeholder;
             ALTER TABLE messages DROP COLUMN unreadable;
             DROP TABLE meta;
             DROP TABLE blocked_senders;
             DROP TABLE jmap_paging;
         DROP TABLE draft_upload_leftovers;
         ALTER TABLE drafts DROP COLUMN upload_folder_id;
         ALTER TABLE drafts DROP COLUMN upload_uidvalidity;
         ALTER TABLE drafts DROP COLUMN upload_first_uidnext;
         ALTER TABLE drafts DROP COLUMN upload_uidnext;
         ALTER TABLE drafts DROP COLUMN upload_version;
         ALTER TABLE drafts DROP COLUMN upload_hashes;
             DROP TABLE one_time_fixup_failures;
             DROP TABLE one_time_fixups;
             ALTER TABLE drafts DROP COLUMN upload_field_hashes;
             ALTER TABLE drafts DROP COLUMN keep_photo_details;
             ALTER TABLE outbox DROP COLUMN keep_photo_details;
             ALTER TABLE outbox_deleted DROP COLUMN keep_photo_details;
         ALTER TABLE pending_ops DROP COLUMN target_uidnext;
         ALTER TABLE pending_ops DROP COLUMN target_uidvalidity;
         ALTER TABLE autocrypt_peers DROP COLUMN previous_fingerprint;
         ALTER TABLE autocrypt_peers DROP COLUMN key_changed_at;
         ALTER TABLE accounts DROP COLUMN pgp_require_screen_lock;
         DROP INDEX idx_messages_text_state;
         ALTER TABLE messages DROP COLUMN text_state;
         ALTER TABLE accounts DROP COLUMN read_receipts;
         ALTER TABLE drafts DROP COLUMN request_read_receipt;
         ALTER TABLE outbox DROP COLUMN request_read_receipt;
         ALTER TABLE outbox DROP COLUMN receipt;
         ALTER TABLE outbox_deleted DROP COLUMN request_read_receipt;
         ALTER TABLE outbox_deleted DROP COLUMN receipt;
         ALTER TABLE accounts DROP COLUMN schedule_recheck_at;
         ALTER TABLE accounts DROP COLUMN schedule_recheck_failures;
         ALTER TABLE drafts DROP COLUMN security_scheme;
         ALTER TABLE drafts DROP COLUMN security_chosen;
         ALTER TABLE outbox DROP COLUMN security_scheme;
         ALTER TABLE outbox DROP COLUMN security_chosen;
         ALTER TABLE outbox_deleted DROP COLUMN security_scheme;
         ALTER TABLE outbox_deleted DROP COLUMN security_chosen;
         ALTER TABLE outbox DROP COLUMN give_up_from;
         ALTER TABLE outbox_deleted DROP COLUMN give_up_from;
         DROP INDEX idx_messages_text_bytes;
         ALTER TABLE messages DROP COLUMN text_dropped;
         ALTER TABLE messages DROP COLUMN text_bytes;
         DROP TABLE smime_cert_addresses; DROP TABLE smime_certs;
         PRAGMA user_version = 58;",
    )?;
    let before = wall_clock();
    let store = Store::open(&path)?;
    let after = wall_clock();
    let (at, failures) = store.schedule_recheck(ann)?;
    let at = at.ok_or("a recheck for the failed hand-over")?;
    assert!(
        (before + 300..=after + 300).contains(&at),
        "{at} not 5 minutes after the upgrade ({before}..={after})"
    );
    assert_eq!(failures, 1);
    assert_eq!(store.schedule_recheck(bob)?, (None, 0));
    Ok(())
}

fn wall_clock() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
}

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

/// #2004 review: passes overlap. One that read its list before another
/// queued a message again (a hand-over that failed for now) must not end
/// the look that other pass noted for it: the clear waits until no
/// scheduled message is left undecided, queued or being handed over.
#[test]
fn a_clear_keeps_the_look_while_one_is_left_undecided() -> R {
    let store = Store::open_in_memory()?;
    let a = account(&store, "ann@example.org")?;
    let id = scheduled(&store, a, 1)?;
    // Being handed over by another pass.
    assert!(store.claim_scheduled(id, AT)?);
    store.note_schedule_recheck(a, NOW)?;
    store.clear_schedule_recheck(a)?;
    assert_eq!(store.schedule_recheck(a)?, (Some(NOW + 300), 1));
    // Queued again with its error: still undecided.
    assert!(store.requeue_hold(id, AT, "network")?);
    store.clear_schedule_recheck(a)?;
    assert_eq!(store.schedule_recheck(a)?, (Some(NOW + 300), 1));
    // Decided: now the look ends.
    store.decide_schedule_mode(id, AT, ScheduleMode::Device)?;
    store.clear_schedule_recheck(a)?;
    assert_eq!(store.schedule_recheck(a)?, (None, 0));
    Ok(())
}

/// #2004 review: another account's undecided message keeps nothing.
#[test]
fn a_clear_looks_only_at_its_own_account() -> R {
    let store = Store::open_in_memory()?;
    let a = account(&store, "ann@example.org")?;
    let b = account(&store, "bob@example.org")?;
    scheduled(&store, b, 1)?;
    store.note_schedule_recheck(a, NOW)?;
    store.clear_schedule_recheck(a)?;
    assert_eq!(store.schedule_recheck(a)?, (None, 0));
    Ok(())
}

/// #2004 review: the probe worked, so the next failure waits 5 minutes
/// again; the look already set stays until that pass notes or clears it.
#[test]
fn a_reset_starts_the_back_off_again_and_keeps_the_look() -> R {
    let store = Store::open_in_memory()?;
    let a = account(&store, "ann@example.org")?;
    for _ in 0..5 {
        store.note_schedule_recheck(a, NOW)?;
    }
    assert_eq!(store.schedule_recheck(a)?, (Some(NOW + 3_600), 5));
    store.reset_schedule_recheck_failures(a)?;
    assert_eq!(store.schedule_recheck(a)?, (Some(NOW + 3_600), 0));
    assert_eq!(
        store.note_schedule_recheck(a, NOW + 10)?,
        Some(NOW + 10 + 300)
    );
    Ok(())
}

/// #2004 self-review: a refusal ends the look even with messages left
/// undecided, where a clear waits.
#[test]
fn ending_the_look_ignores_what_is_left_undecided() -> R {
    let store = Store::open_in_memory()?;
    let a = account(&store, "ann@example.org")?;
    scheduled(&store, a, 1)?;
    store.note_schedule_recheck(a, NOW)?;
    store.clear_schedule_recheck(a)?;
    assert_eq!(store.schedule_recheck(a)?, (Some(NOW + 300), 1));
    store.end_schedule_recheck(a)?;
    assert_eq!(store.schedule_recheck(a)?, (None, 0));
    Ok(())
}

/// A message queued now, due at `not_before`.
fn queued(
    store: &Store,
    account: AccountId,
    n: u32,
    not_before: i64,
) -> Result<OutboxId, Box<dyn std::error::Error>> {
    Ok(store.insert_outbox(
        &NewOutboxMessage {
            account_id: account,
            raw: b"Subject: Hi\r\n\r\nHello\r\n".to_vec(),
            envelope_from: "ann@example.org".into(),
            envelope_to: vec!["bob@example.net".into()],
            message_id_header: format!("q{n}@example.org"),
            fields: DraftFields {
                subject: "Hi".into(),
                ..Default::default()
            },
            not_before,
            scheduled: false,
            draft_message_id: None,
            draft_server_copy: None,
        },
        NOW,
    )?)
}

/// #2874 review: a message held for a sign-in at the upgrade to 0077, and
/// the account's other due messages the send pass stopped before, start
/// their give-up day at the last hold, not when they were queued. Another
/// account's, and one due later, keep theirs.
#[test]
fn an_upgrade_starts_a_held_accounts_day_at_its_last_hold() -> R {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("m.db");
    let held_at = NOW + 2 * 24 * 3600;
    let (held, waiting, later, other) = {
        let store = Store::open(&path)?;
        let ann = account(&store, "ann@example.org")?;
        let bob = account(&store, "bob@example.org")?;
        let held = queued(&store, ann, 1, 0)?;
        store.outbox_retry_at(held, 0, held_at + 900, "sign_in_again")?;
        let waiting = queued(&store, ann, 2, 0)?;
        let later = queued(&store, ann, 3, AT)?;
        let other = queued(&store, bob, 4, 0)?;
        (held, waiting, later, other)
    };
    Connection::open(&path)?.execute_batch(
        "DROP TRIGGER IF EXISTS drafts_upload_leftover;
         ALTER TABLE draft_upload_leftovers DROP COLUMN field_hashes;
         ALTER TABLE outbox DROP COLUMN give_up_from;
         ALTER TABLE outbox_deleted DROP COLUMN give_up_from;
         DROP INDEX idx_messages_text_bytes;
         ALTER TABLE messages DROP COLUMN text_dropped;
         ALTER TABLE messages DROP COLUMN text_bytes;
         DROP TABLE one_time_fixup_failures;
         DROP TABLE one_time_fixups;
         ALTER TABLE drafts DROP COLUMN keep_photo_details;
         ALTER TABLE outbox DROP COLUMN keep_photo_details;
         ALTER TABLE outbox_deleted DROP COLUMN keep_photo_details;
         DROP TABLE templates;
         DROP TABLE imap_search_rows;
         DROP TRIGGER gone_copies_remember;
         DROP TABLE gone_copies;
         ALTER TABLE accounts DROP COLUMN own_domains;
         ALTER TABLE accounts DROP COLUMN outside_note_enabled;
         ALTER TABLE accounts DROP COLUMN reply_all_threshold;
         ALTER TABLE pending_op_messages DROP COLUMN copied_uid;
         DROP TRIGGER copy_claims_release;
         DROP TABLE copy_claims;
         DROP TABLE headers_owed;
         DROP TRIGGER correspondents_received_placeholder;
         ALTER TABLE messages DROP COLUMN unreadable;
         DROP TABLE meta;
         DROP TABLE blocked_senders;
         PRAGMA user_version = 76;",
    )?;
    let store = Store::open(&path)?;
    let from = |id| -> Result<i64, Box<dyn std::error::Error>> {
        Ok(store.get_outbox(id)?.ok_or("kept")?.give_up_from)
    };
    assert_eq!(from(held)?, held_at, "the held one");
    assert_eq!(from(waiting)?, held_at, "one the pass stopped before");
    assert_eq!(from(later)?, AT, "one due later keeps its time");
    assert_eq!(from(other)?, NOW, "another account's");
    Ok(())
}
