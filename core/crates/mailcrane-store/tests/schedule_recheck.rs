//! #1973: when to ask the server again about an account's undecided
//! scheduled messages, kept with the account through the store.

use mailcrane_store::{AccountId, NewAccount, Security, Store};
use rusqlite::Connection;

type R = Result<(), Box<dyn std::error::Error>>;

const NOW: i64 = 1_800_000_000;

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
        assert_eq!(at, NOW + gap, "try {}", n + 1);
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
    assert_eq!(store.note_schedule_recheck(a, NOW + 10)?, NOW + 10 + 300);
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
    assert_eq!(store.note_schedule_recheck(a, NOW)?, NOW + 3_600);
    assert_eq!(store.note_schedule_recheck(a, i64::MAX - 10)?, i64::MAX);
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
        "ALTER TABLE accounts DROP COLUMN schedule_recheck_at;
         ALTER TABLE accounts DROP COLUMN schedule_recheck_failures;
         PRAGMA user_version = 58;",
    )?;
    let store = Store::open(&path)?;
    assert_eq!(store.schema_version()?, 59);
    assert_eq!(store.schedule_recheck(a)?, (None, 0));
    assert_eq!(store.note_schedule_recheck(a, NOW)?, NOW + 300);
    Ok(())
}
