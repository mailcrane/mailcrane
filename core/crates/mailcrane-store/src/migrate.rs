//! Migration runner using `PRAGMA user_version`.

use crate::error::StoreError;
use rusqlite::{Connection, ErrorCode, TransactionBehavior};
use std::collections::HashSet;

/// Migrations in order. Entry `n` upgrades the schema from v`n` to v`n+1`.
pub(crate) const MIGRATIONS: &[&str] = &[
    include_str!("../migrations/0001_init.sql"),
    include_str!("../migrations/0002_pending_ops.sql"),
    include_str!("../migrations/0003_account_settings.sql"),
    include_str!("../migrations/0004_drafts.sql"),
    include_str!("../migrations/0005_outbox.sql"),
    include_str!("../migrations/0006_save_sent.sql"),
    include_str!("../migrations/0007_scheduled_send.sql"),
    include_str!("../migrations/0008_search.sql"),
    include_str!("../migrations/0009_snooze.sql"),
    include_str!("../migrations/0010_contacts.sql"),
    include_str!("../migrations/0011_threading.sql"),
    include_str!("../migrations/0012_rules.sql"),
    include_str!("../migrations/0013_notifications.sql"),
    include_str!("../migrations/0014_jmap.sql"),
    include_str!("../migrations/0015_account_color.sql"),
    include_str!("../migrations/0016_folder_selectable.sql"),
    include_str!("../migrations/0017_local_accounts.sql"),
    include_str!("../migrations/0018_server_rules.sql"),
    include_str!("../migrations/0019_rules_missing_folder.sql"),
    include_str!("../migrations/0020_provider_authserv_id.sql"),
    include_str!("../migrations/0021_jmap_push.sql"),
    include_str!("../migrations/0022_oauth_provider.sql"),
    include_str!("../migrations/0023_snooze_step.sql"),
    include_str!("../migrations/0024_virtual_folder_role.sql"),
    include_str!("../migrations/0025_snooze_copy_uid.sql"),
    include_str!("../migrations/0026_account_ids_never_reused.sql"),
    include_str!("../migrations/0027_ids_never_reused.sql"),
    include_str!("../migrations/0028_flags_owed.sql"),
    include_str!("../migrations/0029_sign_in_needed.sql"),
    include_str!("../migrations/0030_pgp_keys.sql"),
    include_str!("../migrations/0031_colour_flag_ops.sql"),
    include_str!("../migrations/0032_local_colour_flags.sql"),
    include_str!("../migrations/0033_message_priority.sql"),
    include_str!("../migrations/0034_draft_priority.sql"),
    include_str!("../migrations/0035_draft_attachments.sql"),
    include_str!("../migrations/0036_trusted_image_senders.sql"),
    include_str!("../migrations/0037_op_kept_copy.sql"),
    include_str!("../migrations/0038_colour_origin_and_session.sql"),
    include_str!("../migrations/0039_kept_session_per_label.sql"),
    include_str!("../migrations/0040_outbox_draft_message_id.sql"),
    include_str!("../migrations/0041_local_colour_hidden.sql"),
    include_str!("../migrations/0042_orphan_hide_age.sql"),
    include_str!("../migrations/0043_invite_replies.sql"),
    include_str!("../migrations/0044_notice_ack.sql"),
    include_str!("../migrations/0045_snooze_snapshot.sql"),
    include_str!("../migrations/0046_outbox_deleted.sql"),
    include_str!("../migrations/0047_autocrypt_peers.sql"),
    include_str!("../migrations/0048_outbox_protected.sql"),
    include_str!("../migrations/0049_undelete_op.sql"),
    include_str!("../migrations/0050_jmap_first_sync.sql"),
    include_str!("../migrations/0051_snippet_repairs.sql"),
    include_str!("../migrations/0052_moved_bodies.sql"),
    include_str!("../migrations/0053_draft_retired_by_op.sql"),
    include_str!("../migrations/0054_search_attachment_names.sql"),
    include_str!("../migrations/0055_jmap_identities.sql"),
    include_str!("../migrations/0056_snooze_notice_ids.sql"),
    include_str!("../migrations/0057_jmap_bearer.sql"),
    include_str!("../migrations/0058_draft_forward_excluded.sql"),
    include_str!("../migrations/0059_schedule_recheck.sql"),
    include_str!("../migrations/0060_read_receipts.sql"),
    include_str!("../migrations/0061_text_search_state.sql"),
    include_str!("../migrations/0062_pgp_screen_lock.sql"),
    include_str!("../migrations/0063_autocrypt_key_change.sql"),
    include_str!("../migrations/0064_pending_op_target_floor.sql"),
    include_str!("../migrations/0065_draft_upload_floor.sql"),
    include_str!("../migrations/0066_jmap_search_rows.sql"),
    include_str!("../migrations/0067_smime_certs.sql"),
    include_str!("../migrations/0068_security_scheme.sql"),
    include_str!("../migrations/0069_jmap_identity_reread.sql"),
    include_str!("../migrations/0070_leftover_unread_passes.sql"),
    include_str!("../migrations/0071_jmap_paging.sql"),
    include_str!("../migrations/0072_jmap_url_userinfo.sql"),
    include_str!("../migrations/0073_snooze_kept_dots.sql"),
    include_str!("../migrations/0074_leftover_unread_spacing.sql"),
    include_str!("../migrations/0075_draft_upload_field_hashes.sql"),
    include_str!("../migrations/0076_security_chosen.sql"),
    include_str!("../migrations/0077_outbox_give_up_from.sql"),
    include_str!("../migrations/0078_leftover_field_hashes.sql"),
    include_str!("../migrations/0079_text_budget.sql"),
    include_str!("../migrations/0080_one_time_fixups.sql"),
    include_str!("../migrations/0081_keep_photo_details.sql"),
    include_str!("../migrations/0082_templates.sql"),
    include_str!("../migrations/0083_blocked_senders.sql"),
    include_str!("../migrations/0084_imap_search_rows.sql"),
    include_str!("../migrations/0085_one_time_fixup_failures.sql"),
    include_str!("../migrations/0086_gone_copies.sql"),
    include_str!("../migrations/0087_recipient_checks.sql"),
    include_str!("../migrations/0088_database_id.sql"),
    include_str!("../migrations/0089_copied_uid.sql"),
    include_str!("../migrations/0090_headers_owed.sql"),
    include_str!("../migrations/0091_copy_claims.sql"),
    include_str!("../migrations/0092_placeholder_correspondents.sql"),
];

/// The first line of a migration that rebuilds a table others reference
/// (#518): it runs with foreign keys off, as SQLite's table-rebuild
/// procedure requires, so dropping the old table cascades nothing. The
/// foreign keys are checked before it commits.
const FOREIGN_KEYS_OFF: &str = "-- migrate: foreign_keys off";

fn user_version(conn: &Connection) -> Result<i64, StoreError> {
    Ok(conn.query_row("PRAGMA user_version", [], |r| r.get(0))?)
}

/// Fails with `NewerSchema` if the file is newer than `migrations`.
/// Reads only; never modifies the database.
pub(crate) fn check_version(conn: &Connection, migrations: &[&str]) -> Result<i64, StoreError> {
    let found = user_version(conn)?;
    let supported = i64::try_from(migrations.len()).unwrap_or(i64::MAX);
    if found > supported || found < 0 {
        return Err(StoreError::NewerSchema { found, supported });
    }
    Ok(found)
}

/// Applies each pending migration in its own transaction, setting
/// `user_version` inside it. A failure rolls back that migration only.
///
/// Each transaction takes the write lock first (IMMEDIATE) and reads
/// `user_version` again inside it, so a second store opening the same file
/// at the same moment skips what the first already applied (#630 review).
///
/// A migration starting with [`FOREIGN_KEYS_OFF`] runs with foreign keys off
/// (the pragma has no effect inside a transaction, so it is set around it)
/// and must break no foreign key that wasn't broken before, or it is rolled
/// back. Ones already broken (an old orphan row anywhere) don't stop it:
/// that would fail every launch after (#630 review).
///
/// While it runs, `temp.migrate_start` holds the `user_version` it started
/// from, so a migration can tell a new install (0) from an upgrade, even one
/// whose tables are empty (#658 review). Running out of space is
/// [`StoreError::DiskFull`].
pub(crate) fn run(conn: &mut Connection, migrations: &[&str]) -> Result<(), StoreError> {
    // The SQL functions a migration may call (`has_a_dot`, #2690): on every
    // connection that migrates, not only the ones `Store` opens.
    crate::repo::register_shows_nothing(conn)?;
    let current = check_version(conn, migrations)?;
    let start = usize::try_from(current).unwrap_or(usize::MAX);
    if start >= migrations.len() {
        return Ok(());
    }
    conn.execute_batch(
        "CREATE TEMP TABLE IF NOT EXISTS migrate_start (user_version INTEGER NOT NULL);
         DELETE FROM temp.migrate_start;",
    )?;
    conn.execute(
        "INSERT INTO temp.migrate_start (user_version) VALUES (?1)",
        [current],
    )?;
    let result = run_from(conn, migrations, start);
    let dropped = conn.execute_batch("DROP TABLE IF EXISTS temp.migrate_start");
    result.map_err(disk_full)?;
    dropped?;
    Ok(())
}

/// [`StoreError::DiskFull`] for SQLite's "database or disk is full".
fn disk_full(error: StoreError) -> StoreError {
    match error {
        StoreError::Sqlite(rusqlite::Error::SqliteFailure(e, _))
            if e.code == ErrorCode::DiskFull =>
        {
            StoreError::DiskFull
        }
        other => other,
    }
}

/// The migrations from index `start` on.
fn run_from(conn: &mut Connection, migrations: &[&str], start: usize) -> Result<(), StoreError> {
    for (index, sql) in migrations.iter().enumerate().skip(start) {
        let target = i64::try_from(index)
            .ok()
            .and_then(|i| i.checked_add(1))
            .ok_or(StoreError::Invalid { field: "migration" })?;
        let keys_off = sql.starts_with(FOREIGN_KEYS_OFF);
        let keys_were_on: bool = conn.query_row("PRAGMA foreign_keys", [], |r| r.get(0))?;
        if keys_off {
            conn.pragma_update(None, "foreign_keys", "OFF")?;
        }
        let result = apply(conn, sql, target, keys_off);
        // Back on before returning, and the migration's own error first.
        let restored = if keys_off && keys_were_on {
            conn.pragma_update(None, "foreign_keys", "ON")
        } else {
            Ok(())
        };
        result?;
        restored?;
    }
    Ok(())
}

/// One migration in its own IMMEDIATE transaction, unless the file is
/// already at `target` (another store got there first). With `check_keys`,
/// it commits only if it broke no foreign key that wasn't broken before.
fn apply(
    conn: &mut Connection,
    sql: &str,
    target: i64,
    check_keys: bool,
) -> Result<(), StoreError> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    if user_version(&tx)? >= target {
        return Ok(());
    }
    let before: HashSet<BrokenKey> = if check_keys {
        broken_keys(&tx)?.into_iter().collect()
    } else {
        HashSet::new()
    };
    tx.execute_batch(sql)?;
    if check_keys && broken_keys(&tx)?.iter().any(|k| !before.contains(k)) {
        // Rolled back when `tx` drops.
        return Err(StoreError::Invalid {
            field: "migration foreign keys",
        });
    }
    // `PRAGMA user_version` does not accept bound parameters; `target` is an integer.
    tx.execute_batch(&format!("PRAGMA user_version = {target}"))?;
    tx.commit()?;
    Ok(())
}

/// One broken foreign key: (table, rowid, parent table, constraint).
type BrokenKey = (String, Option<i64>, String, i64);

/// Every broken foreign key.
fn broken_keys(conn: &Connection) -> Result<Vec<BrokenKey>, StoreError> {
    let mut stmt = conn.prepare("PRAGMA foreign_key_check")?;
    let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?;
    Ok(rows.collect::<Result<_, _>>()?)
}

#[cfg(test)]
mod tests {
    use super::*;

    type R = Result<(), Box<dyn std::error::Error>>;

    /// The migrations before the first one containing `marker`.
    fn before(marker: &str) -> Result<&'static [&'static str], Box<dyn std::error::Error>> {
        let at = MIGRATIONS
            .iter()
            .position(|m| m.contains(marker))
            .ok_or("no such migration")?;
        Ok(MIGRATIONS.get(..at).ok_or("migrations")?)
    }

    #[test]
    fn the_account_rebuild_keeps_every_id_row_and_reference() -> R {
        // #518: accounts is rebuilt with AUTOINCREMENT. Ids (with a gap),
        // settings and everything that references an account survive, and
        // dropping the old table deleted nothing through ON DELETE CASCADE.
        let mut conn = Connection::open_in_memory()?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        run(&mut conn, before("CREATE TABLE accounts_new")?)?;
        conn.execute_batch(
            "INSERT INTO accounts (id, display_name, email, imap_host, imap_port, imap_security,              smtp_host, smtp_port, smtp_security, username, signature_text, color) VALUES              (1,'A','a@example.org','imap.example.org',993,'tls','smtp.example.org',465,'tls','a','Ann',2),              (3,'C','c@example.org','imap.example.org',993,'tls','smtp.example.org',465,'tls','c','',NULL);              INSERT INTO folders (account_id, remote_name, display_name, is_subscribed)              VALUES (3, 'INBOX', 'Inbox', 1);              INSERT INTO messages (folder_id, uid, subject, date, internal_date, size)              VALUES (1, 7, 'Hello', 1790000000, 1790000000, 10);",
        )?;
        run(&mut conn, MIGRATIONS)?;
        assert_eq!(user_version(&conn)?, i64::try_from(MIGRATIONS.len())?);
        let rows: Vec<(i64, String, Option<i64>)> = conn
            .prepare("SELECT id, signature_text, color FROM accounts ORDER BY id")?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<Result<_, _>>()?;
        assert_eq!(rows, [(1, "Ann".into(), Some(2)), (3, String::new(), None)]);
        let messages: i64 = conn.query_row(
            "SELECT count(*) FROM messages JOIN folders f ON f.id = folder_id WHERE f.account_id = 3",
            [],
            |r| r.get(0),
        )?;
        assert_eq!(messages, 1, "the cascade didn't run");
        let keys_on: bool = conn.query_row("PRAGMA foreign_keys", [], |r| r.get(0))?;
        assert!(keys_on, "foreign keys are back on");
        // The constraints came along, and so does the cascade.
        assert!(conn
            .execute("UPDATE accounts SET local_only = 2", [])
            .is_err());
        conn.execute("DELETE FROM accounts WHERE id = 3", [])?;
        let folders: i64 = conn.query_row("SELECT count(*) FROM folders", [], |r| r.get(0))?;
        assert_eq!(folders, 0);
        // And the highest id isn't handed out again.
        conn.execute(
            "INSERT INTO accounts (display_name, email, imap_host, imap_port, imap_security,              smtp_host, smtp_port, smtp_security, username) VALUES              ('D','d@example.org','imap.example.org',993,'tls','smtp.example.org',465,'tls','d')",
            [],
        )?;
        assert_eq!(
            conn.last_insert_rowid(),
            3 + ID_MARGIN + 1,
            "past the margin"
        );
        Ok(())
    }

    /// `ID_MARGIN` in migration 0026.
    const ID_MARGIN: i64 = 1000;

    #[test]
    fn an_id_removed_before_the_upgrade_isnt_reused_after_it() -> R {
        // #630 review: with accounts 1 and 2, 2 is removed on v25. Nothing
        // records it, so the rebuild seeds past the highest id left by a
        // margin; the next account doesn't get 2 back.
        let mut conn = Connection::open_in_memory()?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        run(&mut conn, before("CREATE TABLE accounts_new")?)?;
        let add = "INSERT INTO accounts (display_name, email, imap_host, imap_port, imap_security, \
                   smtp_host, smtp_port, smtp_security, username) VALUES \
                   ('A','a@example.org','imap.example.org',993,'tls','smtp.example.org',465,'tls','a')";
        conn.execute(add, [])?;
        conn.execute(add, [])?;
        conn.execute("DELETE FROM accounts WHERE id = 2", [])?;
        run(&mut conn, MIGRATIONS)?;
        conn.execute(add, [])?;
        assert_eq!(conn.last_insert_rowid(), 1 + ID_MARGIN + 1);
        Ok(())
    }

    #[test]
    fn an_old_broken_foreign_key_doesnt_stop_the_rebuild() -> R {
        // #630 review: an orphan row from long ago (any table) must not make
        // 0026 fail on every launch; only keys it breaks itself count.
        let mut conn = Connection::open_in_memory()?;
        run(&mut conn, before("CREATE TABLE accounts_new")?)?;
        // An orphan folder, as an old bug could have left one (keys off).
        conn.pragma_update(None, "foreign_keys", "OFF")?;
        conn.execute(
            "INSERT INTO folders (account_id, remote_name, display_name, is_subscribed) \
             VALUES (77, 'INBOX', 'Inbox', 1)",
            [],
        )?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        run(&mut conn, MIGRATIONS)?;
        assert_eq!(user_version(&conn)?, i64::try_from(MIGRATIONS.len())?);
        Ok(())
    }

    /// Migration N is file `000N_*.sql` at index N - 1 of `MIGRATIONS`: no
    /// gap, no duplicate number, no file left out of the list. Two PRs that
    /// both took the next free number fail here at rebase (#525, #685).
    #[test]
    fn migration_file_numbers_match_their_place_in_the_list() {
        // Through check_migrations (#1077), whose own cases are below.
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("migrations");
        assert_eq!(check_migrations(&dir, MIGRATIONS), Ok(()));
    }

    #[test]
    fn a_migration_another_store_already_applied_is_skipped() -> R {
        // #630 review: two stores opening the file at once both read v25
        // before either writes; the second must not rebuild again.
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("m.db");
        let mut first = Connection::open(&path)?;
        let mut second = Connection::open(&path)?;
        let current = check_version(&second, MIGRATIONS)?;
        run(&mut first, MIGRATIONS)?;
        // `second` read the old version above; its own pass finds the file
        // done inside each transaction and changes nothing.
        assert_eq!(current, 0);
        first.execute(
            "INSERT INTO accounts (display_name, email, imap_host, imap_port, imap_security, \
             smtp_host, smtp_port, smtp_security, username) VALUES \
             ('A','a@example.org','imap.example.org',993,'tls','smtp.example.org',465,'tls','a')",
            [],
        )?;
        let start = usize::try_from(current)?;
        for (index, sql) in MIGRATIONS.iter().enumerate().skip(start) {
            let target = i64::try_from(index)? + 1;
            apply(&mut second, sql, target, sql.starts_with(FOREIGN_KEYS_OFF))?;
        }
        let accounts: i64 = second.query_row("SELECT count(*) FROM accounts", [], |r| r.get(0))?;
        assert_eq!(accounts, 1, "nothing ran twice");
        Ok(())
    }

    #[test]
    fn a_foreign_keys_off_migration_that_breaks_one_is_rolled_back() -> R {
        // #518: the runner checks the keys before committing such a
        // migration, and turns them back on either way.
        let mut conn = Connection::open_in_memory()?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        run(&mut conn, MIGRATIONS)?;
        let mut broken: Vec<&str> = MIGRATIONS.to_vec();
        broken.push(
            "-- migrate: foreign_keys off
             INSERT INTO folders (account_id, remote_name, display_name, is_subscribed)              VALUES (999, 'INBOX', 'Inbox', 1);",
        );
        assert!(run(&mut conn, &broken).is_err());
        assert_eq!(user_version(&conn)?, i64::try_from(MIGRATIONS.len())?);
        let folders: i64 = conn.query_row("SELECT count(*) FROM folders", [], |r| r.get(0))?;
        assert_eq!(folders, 0, "rolled back");
        let keys_on: bool = conn.query_row("PRAGMA foreign_keys", [], |r| r.get(0))?;
        assert!(keys_on);
        Ok(())
    }

    /// `(type, name, sql)` of every schema object.
    fn schema(conn: &Connection) -> Result<Vec<(String, String, Option<String>)>, rusqlite::Error> {
        conn.prepare("SELECT type, name, sql FROM sqlite_master ORDER BY type, name")?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect()
    }

    /// The accounts table's CREATE statement without the column 0057
    /// appends (#1194 review); it must be there to be taken out.
    fn without_jmap_bearer(sql: &str) -> String {
        let column = ", jmap_bearer INTEGER NOT NULL DEFAULT 0 CHECK (jmap_bearer IN (0, 1))";
        assert!(sql.contains(column), "no jmap_bearer column in {sql}");
        sql.replace(column, "")
    }

    /// A table's CREATE statement without AUTOINCREMENT and the quotes a
    /// rename puts around its name.
    fn normalized(sql: &str) -> String {
        // Columns later migrations add on purpose: 0032's (#262 part A2), 0033's and 0034's
        // (#264, #949), 0035's (#975), 0037's (#999), 0038's (#1053), 0039's (#1129; 0038's
        // per-copy session columns are dropped again), 0040's (#1042), 0042's (#1261), 0044's
        // (#1350), 0045's (#1386), 0047's (#528), 0048's (#527), 0050's (#1347), 0059's
        // (#1973), 0060's (#264), 0061's (#2052), 0062's (#2030), 0068's (#668), 0076's (#2492),
        // 0077's (#2804), 0079's (#2124), 0081's (#3013), 0087's (#3020), 0089's (#2995), 0090's (#3214).
        let mut out = sql
            .replace(" AUTOINCREMENT", "")
            .replace(
                ", security_scheme INTEGER NOT NULL DEFAULT 0 \
                 CHECK (security_scheme IN (0, 1))",
                "",
            )
            .replace(", give_up_from INTEGER NOT NULL DEFAULT 0", "")
            .replace(
                ", security_chosen INTEGER NOT NULL DEFAULT 0 \
                 CHECK (security_chosen IN (0, 1))",
                "",
            )
            .replace(
                ", pgp_require_screen_lock INTEGER NOT NULL DEFAULT 0 \
                 CHECK (pgp_require_screen_lock IN (0, 1))",
                "",
            )
            .replace(
                ", read_receipts TEXT NOT NULL DEFAULT 'ask'
    CHECK (read_receipts IN ('ask', 'never'))",
                "",
            )
            .replace(
                ", request_read_receipt INTEGER NOT NULL DEFAULT 0
    CHECK (request_read_receipt IN (0, 1))",
                "",
            )
            .replace(
                ", receipt INTEGER NOT NULL DEFAULT 0
    CHECK (receipt IN (0, 1))",
                "",
            )
            .replace(
                ", keep_photo_details INTEGER NOT NULL DEFAULT 0
    CHECK (keep_photo_details IN (0, 1))",
                "",
            )
            .replace(
                ", text_state INTEGER NOT NULL DEFAULT 0 CHECK (text_state IN (0, 1, 2, 3))",
                "",
            )
            .replace(", text_bytes INTEGER NOT NULL DEFAULT 0", "")
            .replace(
                ", text_dropped INTEGER NOT NULL DEFAULT 0 CHECK (text_dropped IN (0, 1))",
                "",
            )
            .replace(
                ", schedule_recheck_at INTEGER, schedule_recheck_failures INTEGER NOT NULL DEFAULT 0",
                "",
            )
            .replace(
                ", encrypted INTEGER NOT NULL DEFAULT 0
    CHECK (encrypted IN (0, 1))",
                "",
            )
            .replace(", encrypted INTEGER NOT NULL DEFAULT 0", "")
            .replace(
                ", pgp_sign INTEGER NOT NULL DEFAULT 0 CHECK (pgp_sign IN (0, 1)), pgp_encrypt INTEGER NOT NULL DEFAULT 0
    CHECK (pgp_encrypt IN (0, 1))",
                "",
            )
            .replace(
                ", autocrypt_prefer_encrypt INTEGER NOT NULL DEFAULT 0
    CHECK (autocrypt_prefer_encrypt IN (0, 1))",
                "",
            )
            .replace(", rich_json TEXT, forward_of INTEGER", "")
            .replace(", rich_json TEXT", "")
            .replace(", local_keywords_json TEXT NOT NULL DEFAULT '[]'", "")
            .replace(
                ", priority TEXT NOT NULL DEFAULT 'normal'
    CHECK (priority IN ('high', 'normal', 'low'))",
                "",
            )
            .replace(
                ", kept_here INTEGER NOT NULL DEFAULT 0
    CHECK (kept_here IN (0, 1)), kept_header TEXT",
                "",
            )
            .replace(
                ", in_mirror INTEGER NOT NULL DEFAULT 1 CHECK (in_mirror IN (0, 1))",
                "",
            )
            .replace(", kept_sessions_json TEXT NOT NULL DEFAULT '{}'", "")
            .replace(", synced_at INTEGER", "")
            .replace(", first_sync_failures INTEGER NOT NULL DEFAULT 0", "")
            .replace(
                ", subject TEXT NOT NULL DEFAULT '', sender TEXT NOT NULL DEFAULT ''",
                "",
            )
            .replace(", local_kept_sessions_json TEXT NOT NULL DEFAULT '{}'", "")
            .replace(
                ", draft_message_id TEXT, draft_server_folder_id INTEGER, draft_server_uid INTEGER",
                "",
            )
            .replace(
                " acked INTEGER NOT NULL DEFAULT 1 CHECK (acked IN (0, 1)), \
                 deliveries INTEGER NOT NULL DEFAULT 0,",
                "",
            )
            .replace(
                ", own_domains TEXT, outside_note_enabled INTEGER NOT NULL DEFAULT 1 \
                 CHECK (outside_note_enabled IN (0, 1)), reply_all_threshold INTEGER NOT NULL \
                 DEFAULT 10 CHECK (reply_all_threshold BETWEEN 0 AND 1000)",
                "",
            )
            .replace(", copied_uid INTEGER", "")
            .replace(
                ", unreadable INTEGER NOT NULL DEFAULT 0 CHECK (unreadable IN (0, 1))",
                "",
            );
        for name in [
            "messages",
            "folders",
            "threads",
            "drafts",
            "outbox",
            "rules",
            "pending_ops",
        ] {
            out = out.replace(&format!("\"{name}\""), name);
        }
        out
    }

    #[test]
    fn the_keyword_rebuild_keeps_every_queued_op_and_its_counter() -> R {
        // #262: 0031 adds two kinds and the keyword column to pending_ops.
        // Every op and its messages stay, nothing else in the schema changes,
        // AUTOINCREMENT's counter is the same, and the new CHECK pairs the
        // keyword with its kinds.
        let mut conn = Connection::open_in_memory()?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        run(&mut conn, before("-- Schema v31")?)?;
        conn.execute_batch(
            "INSERT INTO accounts (display_name, email, imap_host, imap_port, imap_security,              smtp_host, smtp_port, smtp_security, username) VALUES              ('A','a@example.org','i',993,'tls','s',465,'tls','a');              INSERT INTO folders (id, account_id, remote_name, display_name, role)              VALUES (1, 1, 'INBOX', 'Inbox', 'inbox');              INSERT INTO messages (id, folder_id, uid, subject, date, internal_date, size)              VALUES (10, 1, 1, 's', 1, 1, 1);              INSERT INTO pending_ops (account_id, kind, folder_id, next_attempt_at, created_at)              VALUES (1, 'flag', 1, 0, 0), (1, 'move', 1, 0, 0);              DELETE FROM pending_ops WHERE kind = 'move';              INSERT INTO pending_op_messages (op_id, message_id, uid)              SELECT id, 10, 1 FROM pending_ops;",
        )?;
        let before_schema = schema(&conn)?;
        let seq = |c: &Connection| -> Result<i64, rusqlite::Error> {
            c.query_row(
                "SELECT seq FROM sqlite_sequence WHERE name = 'pending_ops'",
                [],
                |r| r.get(0),
            )
        };
        let seq_before = seq(&conn)?;
        let ops = |c: &Connection| -> Result<Vec<(i64, String)>, rusqlite::Error> {
            c.prepare("SELECT id, kind FROM pending_ops ORDER BY id")?
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect()
        };
        let ops_before = ops(&conn)?;

        run(&mut conn, MIGRATIONS.get(..31).ok_or("migrations")?)?;
        assert_eq!(user_version(&conn)?, 31);
        assert_eq!(ops(&conn)?, ops_before, "every queued op kept, with its id");
        assert_eq!(
            seq(&conn)?,
            seq_before,
            "the deleted op's id is never handed out again"
        );
        let linked: i64 =
            conn.query_row("SELECT count(*) FROM pending_op_messages", [], |r| r.get(0))?;
        assert_eq!(linked, 1);
        let after_schema = schema(&conn)?;
        for (kind, name, sql) in &before_schema {
            let after = after_schema
                .iter()
                .find(|(k, n, _)| k == kind && n == name)
                .ok_or(format!("{kind} {name} is gone"))?;
            if name != "pending_ops" {
                assert_eq!(&after.2, sql, "{kind} {name} unchanged");
            }
        }
        // The new kinds need a keyword, and only they may have one.
        let insert = |kind: &str, keyword: Option<&str>| {
            conn.execute(
                "INSERT INTO pending_ops (account_id, kind, folder_id, next_attempt_at, created_at, keyword)                  VALUES (1, ?1, 1, 0, 0, ?2)",
                rusqlite::params![kind, keyword],
            )
        };
        assert!(insert("keyword_add", Some("$label2")).is_ok());
        assert!(insert("keyword_remove", None).is_err());
        assert!(insert("flag", Some("$label2")).is_err());
        Ok(())
    }

    #[test]
    fn the_undelete_rebuild_keeps_every_queued_op_and_its_counter() -> R {
        // #1435: 0049 adds the 'undelete' kind to pending_ops. Ops of every
        // existing kind, with their keyword, step and messages, stay as they
        // were, nothing else in the schema changes, the counter is the same,
        // and an 'undelete' row can be inserted (without a keyword only).
        let mut conn = Connection::open_in_memory()?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        let earlier = before("-- Schema v49")?;
        run(&mut conn, earlier)?;
        conn.execute_batch(
            "INSERT INTO accounts (display_name, email, imap_host, imap_port, imap_security, \
             smtp_host, smtp_port, smtp_security, username) VALUES \
             ('A','a@example.org','i',993,'tls','s',465,'tls','a'); \
             INSERT INTO folders (id, account_id, remote_name, display_name, role) \
             VALUES (1, 1, 'INBOX', 'Inbox', 'inbox'), (2, 1, 'X', 'X', NULL); \
             INSERT INTO messages (id, folder_id, uid, subject, date, internal_date, size) \
             VALUES (10, 1, 7, 's', 1, 1, 1); \
             INSERT INTO pending_ops (account_id, kind, folder_id, dest_folder_id, step, \
             attempts, next_attempt_at, created_at, last_error, keyword) VALUES \
             (1, 'mark_read', 1, NULL, 0, 0, 0, 0, NULL, NULL), \
             (1, 'mark_unread', 1, NULL, 0, 1, 5, 0, 'network', NULL), \
             (1, 'flag', 1, NULL, 0, 0, 0, 0, NULL, NULL), \
             (1, 'unflag', 1, NULL, 0, 0, 0, 0, NULL, NULL), \
             (1, 'move', 1, 2, 2, 0, 0, 0, NULL, NULL), \
             (1, 'expunge', 1, NULL, 1, 0, 0, 0, NULL, NULL), \
             (1, 'keyword_add', 1, NULL, 0, 0, 0, 0, NULL, '$label1'), \
             (1, 'keyword_remove', 1, NULL, 0, 0, 0, 0, NULL, '$label2'), \
             (1, 'flag', 1, NULL, 0, 0, 0, 0, NULL, NULL); \
             DELETE FROM pending_ops WHERE id = (SELECT max(id) FROM pending_ops); \
             INSERT INTO pending_op_messages (op_id, message_id, uid) \
             SELECT id, 10, 7 FROM pending_ops;",
        )?;
        let before_schema = schema(&conn)?;
        let seq = |c: &Connection| -> Result<i64, rusqlite::Error> {
            c.query_row(
                "SELECT seq FROM sqlite_sequence WHERE name = 'pending_ops'",
                [],
                |r| r.get(0),
            )
        };
        let seq_before = seq(&conn)?;
        type Row = (
            i64,
            String,
            Option<i64>,
            i64,
            i64,
            i64,
            Option<String>,
            Option<String>,
        );
        let ops = |c: &Connection| -> Result<Vec<Row>, rusqlite::Error> {
            c.prepare(
                "SELECT id, kind, dest_folder_id, step, attempts, next_attempt_at, last_error, \
                 keyword FROM pending_ops ORDER BY id",
            )?
            .query_map([], |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                    r.get(6)?,
                    r.get(7)?,
                ))
            })?
            .collect()
        };
        let ops_before = ops(&conn)?;
        assert_eq!(ops_before.len(), 8);

        let upto = earlier.len().saturating_add(1);
        run(&mut conn, MIGRATIONS.get(..upto).ok_or("migrations")?)?;
        assert_eq!(user_version(&conn)?, i64::try_from(upto)?);
        assert_eq!(ops(&conn)?, ops_before, "every queued op kept, with its id");
        assert_eq!(seq(&conn)?, seq_before, "the counter is carried over");
        let linked: i64 =
            conn.query_row("SELECT count(*) FROM pending_op_messages", [], |r| r.get(0))?;
        assert_eq!(linked, 8);
        let after_schema = schema(&conn)?;
        for (kind, name, sql) in &before_schema {
            let after = after_schema
                .iter()
                .find(|(k, n, _)| k == kind && n == name)
                .ok_or(format!("{kind} {name} is gone"))?;
            if name != "pending_ops" {
                assert_eq!(&after.2, sql, "{kind} {name} unchanged");
            }
        }
        let insert = |kind: &str, keyword: Option<&str>| {
            conn.execute(
                "INSERT INTO pending_ops (account_id, kind, folder_id, next_attempt_at, \
                 created_at, keyword) VALUES (1, ?1, 1, 0, 0, ?2)",
                rusqlite::params![kind, keyword],
            )
        };
        assert!(insert("undelete", None).is_ok());
        assert!(insert("undelete", Some("$label1")).is_err());
        assert!(insert("unknown", None).is_err());
        Ok(())
    }

    #[test]
    fn the_id_rebuild_changes_nothing_but_autoincrement_and_keeps_every_row() -> R {
        // #631, #638, #651: the oracle. Every index and trigger is byte for
        // byte as it was at v26, each rebuilt table differs only by
        // AUTOINCREMENT, ids, search rows and sender counts are kept, nothing
        // dangles, and the triggers still work.
        let mut conn = Connection::open_in_memory()?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        run(&mut conn, before("-- Message, folder, conversation")?)?;
        conn.execute_batch(
            "INSERT INTO accounts (display_name, email, imap_host, imap_port, imap_security,              smtp_host, smtp_port, smtp_security, username) VALUES              ('A','a@example.org','i',993,'tls','s',465,'tls','a');              INSERT INTO folders (id, account_id, remote_name, display_name, role)              VALUES (1, 1, 'INBOX', 'Inbox', 'inbox'), (3, 1, 'Work', 'Work', NULL);              INSERT INTO threads (id, account_id, subject, last_date) VALUES (5, 1, 's', 1);              INSERT INTO messages (id, folder_id, uid, subject, date, internal_date, size,              thread_id, from_addr, from_name) VALUES              (10, 1, 1, 'Hello there', 1, 1, 1, 5, 'bob@example.com', 'Bob'),              (12, 3, 1, 'Other', 2, 2, 1, NULL, 'carol@example.net', 'Carol');              INSERT INTO pending_ops (id, account_id, kind, folder_id, next_attempt_at, created_at)              VALUES (7, 1, 'flag', 1, 0, 0);              INSERT INTO pending_op_messages (op_id, message_id, uid) VALUES (7, 10, 1);              INSERT INTO rules (id, account_id, name, position) VALUES (4, 1, 'r', 0);",
        )?;
        let before_schema = schema(&conn)?;
        let fts = |c: &Connection| -> Result<Vec<(i64, String)>, rusqlite::Error> {
            c.prepare("SELECT rowid, subject FROM messages_fts ORDER BY rowid")?
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect()
        };
        let senders = |c: &Connection| -> Result<Vec<(String, i64)>, rusqlite::Error> {
            c.prepare("SELECT email, received_from_count FROM correspondents ORDER BY email")?
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect()
        };
        let fts_before = fts(&conn)?;
        let senders_before = senders(&conn)?;

        // The whole chain, so a later migration that breaks an index, a
        // trigger or these rows fails here too (#904 review). Only what a
        // later migration changes on purpose is left out of the compare:
        // pending_ops (0031 adds its keyword column, with its own oracle),
        // drafts (0053 adds retired_by_op, #1476), the search index with its
        // triggers (0054 adds attachment_names, with its own oracle),
        // outbox (0055 adds the identity columns, #1661) and rule_conditions
        // (0083 adds the from_address and from_domain kinds, #3017, its own
        // test in tests/schema.rs). accounts is
        // compared without the jmap_bearer column 0057 appends (#1194
        // review).
        run(&mut conn, MIGRATIONS)?;
        assert_eq!(user_version(&conn)?, i64::try_from(MIGRATIONS.len())?);
        let after_schema = schema(&conn)?;
        for (kind, name, sql) in &before_schema {
            if kind == "table"
                && matches!(
                    name.as_str(),
                    "pending_ops" | "drafts" | "outbox" | "rule_conditions"
                )
            {
                continue;
            }
            if name.starts_with("messages_fts") {
                continue;
            }
            let after = after_schema
                .iter()
                .find(|(k, n, _)| k == kind && n == name)
                .ok_or(format!("{kind} {name} is gone"))?;
            match (kind.as_str(), sql, &after.2) {
                ("table", Some(b), Some(a)) if name == "accounts" => {
                    assert_eq!(normalized(&without_jmap_bearer(a)), normalized(b), "{name}");
                }
                ("table", Some(b), Some(a)) => assert_eq!(normalized(a), normalized(b), "{name}"),
                (_, b, a) => assert_eq!(a, b, "{kind} {name}"),
            }
        }
        assert_eq!(fts(&conn)?, fts_before, "search rows kept");
        assert_eq!(senders(&conn)?, senders_before, "no sender counted twice");
        let ids: Vec<i64> = conn
            .prepare("SELECT id FROM messages ORDER BY id")?
            .query_map([], |r| r.get(0))?
            .collect::<Result<_, _>>()?;
        assert_eq!(ids, [10, 12]);
        let keys_on: bool = conn.query_row("PRAGMA foreign_keys", [], |r| r.get(0))?;
        assert!(keys_on);
        // The triggers work, and the next message id is past the margin.
        conn.execute(
            "INSERT INTO messages (folder_id, uid, subject, date, internal_date, size, from_addr)              VALUES (1, 2, 'New mail', 3, 3, 1, 'bob@example.com')",
            [],
        )?;
        let new = conn.last_insert_rowid();
        assert_eq!(new, 12 + 1000 + 1);
        let indexed: String = conn.query_row(
            "SELECT subject FROM messages_fts WHERE rowid = ?1",
            [new],
            |r| r.get(0),
        )?;
        assert_eq!(indexed, "New mail");
        let count: i64 = conn.query_row(
            "SELECT received_from_count FROM correspondents WHERE email = 'bob@example.com'",
            [],
            |r| r.get(0),
        )?;
        assert_eq!(count, 2);
        // The cascade still runs through the rebuilt folders.
        conn.execute("DELETE FROM folders WHERE id = 3", [])?;
        let left: i64 = conn.query_row("SELECT count(*) FROM messages WHERE id = 12", [], |r| {
            r.get(0)
        })?;
        assert_eq!(left, 0);
        Ok(())
    }

    #[test]
    fn a_clear_queued_before_0037_still_gives_a_kept_colour_back() -> R {
        // #1027 review: a v36 database with a colour clear queued on an
        // account whose server keeps colours on this device. After the
        // upgrade, the server refusing the clear puts the colour back, as
        // the app before did.
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("m.db");
        let v36 = before("ALTER TABLE pending_op_messages ADD COLUMN kept_here")?;
        assert_eq!(v36.len(), 36);
        {
            let mut conn = Connection::open(&path)?;
            run(&mut conn, v36)?;
            conn.execute_batch(
                "INSERT INTO accounts (display_name, email, imap_host, imap_port, imap_security,                  smtp_host, smtp_port, smtp_security, username) VALUES                  ('A','a@example.org','imap.example.org',993,'tls','smtp.example.org',465,'tls','a');                  INSERT INTO folders (id, account_id, remote_name, display_name, is_subscribed)                  VALUES (1, 1, 'INBOX', 'Inbox', 1);                  INSERT INTO messages (id, folder_id, uid, subject, date, internal_date, size,                  message_id_header) VALUES (10, 1, 7, 'Hello', 1790000000, 1790000000, 10, '<m@example.org>');                  INSERT INTO local_colour_notice (account_id, state) VALUES (1, 'shown');                  INSERT INTO pending_ops (id, account_id, kind, keyword, folder_id, next_attempt_at, created_at)                  VALUES (5, 1, 'keyword_remove', '$label2', 1, 0, 0);                  INSERT INTO pending_op_messages (op_id, message_id, uid) VALUES (5, 10, 7);",
            )?;
        }
        let store = crate::Store::open(&path)?;
        assert_eq!(store.schema_version()?, i64::try_from(MIGRATIONS.len())?);
        store.fail_op(crate::OpId(5))?;
        let kept = store
            .get_message_header(crate::MessageId(10))?
            .ok_or("message")?
            .local_keywords_json;
        assert!(kept.contains("$label2"), "kept again: {kept}");
        Ok(())
    }

    #[test]
    fn v16_with_rows_upgrades_with_every_account_remote() -> R {
        // A database as main had it before #289: schema v16, with an account,
        // a folder and a message.
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("m.db");
        let v16 = MIGRATIONS.get(..16).ok_or("fewer than 16 migrations")?;
        {
            let mut conn = Connection::open(&path)?;
            run(&mut conn, v16)?;
            assert_eq!(user_version(&conn)?, 16);
            conn.execute_batch(
                "INSERT INTO accounts (display_name, email, imap_host, imap_port, imap_security, \
                 smtp_host, smtp_port, smtp_security, username) VALUES \
                 ('A','a@example.org','imap.example.org',993,'tls','smtp.example.org',465,'tls','a'); \
                 INSERT INTO folders (account_id, remote_name, display_name, is_subscribed) \
                 VALUES (1, 'INBOX', 'Inbox', 1); \
                 INSERT INTO messages (folder_id, uid, subject, date, internal_date, size) \
                 VALUES (1, 7, 'Hello', 1790000000, 1790000000, 10);",
            )?;
        }

        let store = crate::Store::open(&path)?;
        // Every later migration runs too (v18 is server rules, M4-23).
        assert_eq!(store.schema_version()?, i64::try_from(MIGRATIONS.len())?);
        let accounts = store.list_accounts()?;
        assert_eq!(accounts.len(), 1);
        let id = accounts.first().ok_or("account")?.id;
        assert!(
            !store.is_local_account(id)?,
            "existing accounts stay remote"
        );
        let folders = store.list_folders(id)?;
        assert_eq!(folders.len(), 1);
        let folder = folders.first().ok_or("folder")?.id;
        assert_eq!(store.list_messages(folder, 10, 0)?.len(), 1);
        // The new column only takes 0 or 1.
        drop(store);
        let conn = Connection::open(&path)?;
        assert!(conn
            .execute("UPDATE accounts SET local_only = 2", [])
            .is_err());
        Ok(())
    }

    #[test]
    fn the_virtual_role_column_leaves_existing_rows_untouched() -> R {
        // #390: a database just before the migration that adds
        // `folders.virtual_role`, with folders and messages. They read back
        // unchanged, with no virtual role, and an unknown stored value (say,
        // from a newer app) reads as none instead of failing.
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("m.db");
        let added = MIGRATIONS
            .iter()
            .position(|m| m.contains("ADD COLUMN virtual_role"))
            .ok_or("no migration adds virtual_role")?;
        let before = MIGRATIONS.get(..added).ok_or("migrations")?;
        {
            let mut conn = Connection::open(&path)?;
            run(&mut conn, before)?;
            conn.execute_batch(
                "INSERT INTO accounts (display_name, email, imap_host, imap_port, imap_security, \
                 smtp_host, smtp_port, smtp_security, username) VALUES \
                 ('A','a@example.org','imap.example.org',993,'tls','smtp.example.org',465,'tls','a'); \
                 INSERT INTO folders (account_id, remote_name, display_name, role, uidvalidity) \
                 VALUES (1, 'INBOX', 'Inbox', 'inbox', 42), \
                        (1, '[Gmail]/Starred', 'Starred', NULL, 43); \
                 INSERT INTO messages (folder_id, uid, subject, date, internal_date, size) \
                 VALUES (1, 7, 'Hello', 1790000000, 1790000000, 10), \
                        (2, 8, 'Again', 1790000001, 1790000001, 11);",
            )?;
        }

        let store = crate::Store::open(&path)?;
        assert_eq!(store.schema_version()?, i64::try_from(MIGRATIONS.len())?);
        let id = store.list_accounts()?.first().ok_or("account")?.id;
        let folders = store.list_folders(id)?;
        assert_eq!(folders.len(), 2);
        for f in &folders {
            assert_eq!(f.details.virtual_role, None);
            assert_eq!(store.list_messages(f.id, 10, 0)?.len(), 1);
        }
        let inbox = folders
            .iter()
            .find(|f| f.details.remote_name == "INBOX")
            .ok_or("inbox")?;
        assert_eq!(inbox.details.role, Some(crate::FolderRole::Inbox));
        assert_eq!(inbox.details.uidvalidity, Some(42));
        drop(store);

        let conn = Connection::open(&path)?;
        conn.execute(
            "UPDATE folders SET virtual_role = 'from-the-future' WHERE id = 2",
            [],
        )?;
        drop(conn);
        let store = crate::Store::open(&path)?;
        let starred = store.get_folder(crate::FolderId(2))?.ok_or("folder")?;
        assert_eq!(starred.details.virtual_role, None);
        Ok(())
    }

    #[test]
    fn v17_with_rows_upgrades_to_v18_with_no_server_rules() -> R {
        // A database as main had it before M4-23: schema v17, with a
        // local-only account, a remote one, a folder, a message and a rule.
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("m.db");
        let v17 = MIGRATIONS.get(..17).ok_or("fewer than 17 migrations")?;
        {
            let mut conn = Connection::open(&path)?;
            run(&mut conn, v17)?;
            assert_eq!(user_version(&conn)?, 17);
            conn.execute_batch(
                "INSERT INTO accounts (display_name, email, imap_host, imap_port, imap_security, \
                 smtp_host, smtp_port, smtp_security, username, local_only) VALUES \
                 ('A','a@example.org','imap.example.org',993,'tls','smtp.example.org',465,'tls','a',0), \
                 ('F','fixtures@example.org','localhost',993,'tls','localhost',465,'tls','f',1); \
                 INSERT INTO folders (account_id, remote_name, display_name, is_subscribed) \
                 VALUES (1, 'INBOX', 'Inbox', 1); \
                 INSERT INTO messages (folder_id, uid, subject, date, internal_date, size) \
                 VALUES (1, 7, 'Hello', 1790000000, 1790000000, 10); \
                 INSERT INTO rules (account_id, name, position, enabled, match_all, stop_processing) \
                 VALUES (NULL, 'Invoices', 0, 1, 1, 0); \
                 INSERT INTO rule_conditions (rule_id, position, kind, value) \
                 VALUES (1, 0, 'subject', 'Invoice'); \
                 INSERT INTO rule_actions (rule_id, position, kind, folder_id) \
                 VALUES (1, 0, 'flag', NULL);",
            )?;
        }

        let store = crate::Store::open(&path)?;
        assert_eq!(store.schema_version()?, i64::try_from(MIGRATIONS.len())?);
        let accounts = store.list_accounts()?;
        assert_eq!(accounts.len(), 2);
        let remote = accounts.first().ok_or("account")?.id;
        let local = accounts.get(1).ok_or("account")?.id;
        assert!(!store.is_local_account(remote)? && store.is_local_account(local)?);
        let folder = store.list_folders(remote)?.first().ok_or("folder")?.id;
        assert_eq!(store.list_messages(folder, 10, 0)?.len(), 1);
        let rules = store.list_rules(None)?;
        assert_eq!(rules.len(), 1);
        let rule = rules.first().ok_or("rule")?;
        assert_eq!(rule.rule.name, "Invoices");
        // No account has been checked yet, so every rule runs on the device.
        assert!(store.list_server_rules()?.is_empty());
        assert_eq!(store.server_rules(remote)?, None);
        // The new tables work on the upgraded file.
        store.save_server_rules(&crate::ServerRules {
            account_id: remote,
            state: crate::ServerRulesState::Active,
            host: Some("imap.example.org".into()),
            port: Some(4190),
            extensions: vec!["fileinto".into()],
            other_script: None,
            script_hash: Some("h".into()),
            checked_at: 1,
            switch_requested: false,
            deployed: vec![(rule.id, "f".into())],
        })?;
        assert_eq!(
            store.server_rules(remote)?.map(|s| s.deployed),
            Some(vec![(rule.id, "f".to_string())])
        );
        // The state column only takes the three known states.
        drop(store);
        let conn = Connection::open(&path)?;
        assert!(conn
            .execute("UPDATE server_rules SET state = 'other'", [])
            .is_err());
        Ok(())
    }

    #[test]
    fn broken_second_migration_leaves_v1_and_data() -> R {
        let mut conn = Connection::open_in_memory()?;
        run(&mut conn, &["CREATE TABLE t (x INTEGER);"])?;
        conn.execute("INSERT INTO t VALUES (7)", [])?;

        let broken = [
            "CREATE TABLE t (x INTEGER);",
            "CREATE TABLE half (y INTEGER); INSERT INTO nope VALUES (1);",
        ];
        assert!(run(&mut conn, &broken).is_err());

        assert_eq!(user_version(&conn)?, 1);
        let x: i64 = conn.query_row("SELECT x FROM t", [], |r| r.get(0))?;
        assert_eq!(x, 7);
        let half: i64 = conn.query_row(
            "SELECT count(*) FROM sqlite_master WHERE name = 'half'",
            [],
            |r| r.get(0),
        )?;
        assert_eq!(half, 0, "failed migration must be rolled back entirely");
        Ok(())
    }

    #[test]
    fn v22_snoozes_upgrade_with_no_step() -> R {
        // A snooze row as main had it before #423: schema v22, mid-move.
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("m.db");
        let v22 = MIGRATIONS.get(..22).ok_or("fewer than 22 migrations")?;
        {
            let mut conn = Connection::open(&path)?;
            run(&mut conn, v22)?;
            assert_eq!(user_version(&conn)?, 22);
            conn.execute_batch(
                "INSERT INTO accounts (display_name, email, imap_host, imap_port, imap_security, \
                 smtp_host, smtp_port, smtp_security, username) VALUES \
                 ('A','a@example.org','imap.example.org',993,'tls','smtp.example.org',465,'tls','a'); \
                 INSERT INTO snoozes (account_id, message_id_header, wake_at, state) \
                 VALUES (1, 'm1@example.org', 1795600000, 'to_snooze');",
            )?;
        }

        let store = crate::Store::open(&path)?;
        assert_eq!(store.schema_version()?, i64::try_from(MIGRATIONS.len())?);
        let snoozes = store.list_snoozes(None)?;
        let old = snoozes.first().ok_or("snooze")?;
        assert_eq!((old.step, old.target_uidnext), (0, None));
        // The new column only takes the five known steps.
        drop(store);
        let conn = Connection::open(&path)?;
        assert!(conn.execute("UPDATE snoozes SET step = 5", []).is_err());
        Ok(())
    }

    /// An account, its inbox (folder 1) and `messages` messages, at the
    /// schema `run` left `conn` at.
    fn fill(conn: &Connection, messages: i64) -> R {
        conn.execute_batch(
            "INSERT INTO accounts (display_name, email, imap_host, imap_port, imap_security, \
             smtp_host, smtp_port, smtp_security, username) VALUES \
             ('A','a@example.org','i',993,'tls','s',465,'tls','a'); \
             INSERT INTO folders (id, account_id, remote_name, display_name, role) \
             VALUES (1, 1, 'INBOX', 'Inbox', 'inbox');",
        )?;
        let mut insert = conn.prepare(
            "INSERT INTO messages (folder_id, uid, subject, date, internal_date, size, from_addr) \
             VALUES (1, ?1, ?2, ?1, ?1, 1, 'bob@example.com')",
        )?;
        for uid in 1..=messages {
            insert.execute(rusqlite::params![
                uid,
                format!("Subject {uid} {}", "x".repeat(80))
            ])?;
        }
        Ok(())
    }

    #[test]
    fn tables_emptied_before_the_upgrade_still_get_the_margin() -> R {
        // #658 review: with every account (and so every folder and message)
        // removed on v25, the next ones got id 1 again: the margin was only
        // for tables with rows. Only a new install starts at 1.
        let mut conn = Connection::open_in_memory()?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        run(&mut conn, before("CREATE TABLE accounts_new")?)?;
        fill(&conn, 1)?;
        conn.execute("DELETE FROM accounts", [])?;
        let left: i64 = conn.query_row("SELECT count(*) FROM messages", [], |r| r.get(0))?;
        assert_eq!(left, 0);
        run(&mut conn, MIGRATIONS)?;
        conn.execute_batch(
            "INSERT INTO accounts (display_name, email, imap_host, imap_port, imap_security, \
             smtp_host, smtp_port, smtp_security, username) VALUES \
             ('B','b@example.org','i',993,'tls','s',465,'tls','b');",
        )?;
        let account = conn.last_insert_rowid();
        assert_eq!(account, ID_MARGIN + 1, "account");
        conn.execute(
            "INSERT INTO folders (account_id, remote_name, display_name) VALUES (?1, 'INBOX', 'Inbox')",
            [account],
        )?;
        let folder = conn.last_insert_rowid();
        assert_eq!(folder, ID_MARGIN + 1, "folder");
        conn.execute(
            "INSERT INTO messages (folder_id, uid, subject, date, internal_date, size) \
             VALUES (?1, 1, 's', 1, 1, 1)",
            [folder],
        )?;
        assert_eq!(conn.last_insert_rowid(), ID_MARGIN + 1, "message");
        let left: i64 = conn.query_row(
            "SELECT count(*) FROM sqlite_temp_master WHERE name = 'migrate_start'",
            [],
            |r| r.get(0),
        )?;
        assert_eq!(left, 0, "the runner's temp table is gone");
        Ok(())
    }

    #[test]
    fn a_phone_at_v26_with_no_accounts_left_gets_the_account_margin_from_0027() -> R {
        // #658 review, round 2: 0026 has shipped. On a phone whose accounts
        // were all removed before it, it seeded no counter, and it never runs
        // again; 0027 seeds one when there is none.
        let mut conn = Connection::open_in_memory()?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        run(&mut conn, before("CREATE TABLE accounts_new")?)?;
        fill(&conn, 1)?;
        conn.execute("DELETE FROM accounts", [])?;
        run(&mut conn, before("-- Message, folder, conversation")?)?;
        let seeded: i64 = conn.query_row(
            "SELECT count(*) FROM sqlite_sequence WHERE name = 'accounts'",
            [],
            |r| r.get(0),
        )?;
        assert_eq!(seeded, 0, "0026 as shipped seeds nothing here");
        run(&mut conn, MIGRATIONS)?;
        conn.execute_batch(
            "INSERT INTO accounts (display_name, email, imap_host, imap_port, imap_security,              smtp_host, smtp_port, smtp_security, username) VALUES              ('B','b@example.org','i',993,'tls','s',465,'tls','b');",
        )?;
        assert_eq!(conn.last_insert_rowid(), ID_MARGIN + 1);
        Ok(())
    }

    #[test]
    fn a_counter_0026_seeded_is_kept_by_0027() -> R {
        // The other side: 0027 leaves an existing accounts counter alone.
        let mut conn = Connection::open_in_memory()?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        run(&mut conn, before("CREATE TABLE accounts_new")?)?;
        fill(&conn, 1)?;
        run(&mut conn, before("-- Message, folder, conversation")?)?;
        run(&mut conn, MIGRATIONS)?;
        let seq: i64 = conn.query_row(
            "SELECT seq FROM sqlite_sequence WHERE name = 'accounts'",
            [],
            |r| r.get(0),
        )?;
        assert_eq!(seq, 1 + ID_MARGIN);
        Ok(())
    }

    #[test]
    fn running_out_of_space_mid_rebuild_is_disk_full_and_changes_nothing() -> R {
        // #658 review: SQLITE_FULL during 0027 is a typed error the app can
        // show, and the rollback leaves v26 with every row.
        let mut conn = Connection::open_in_memory()?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        run(&mut conn, before("-- Message, folder, conversation")?)?;
        fill(&conn, 300)?;
        let pages: i64 = conn.query_row("PRAGMA page_count", [], |r| r.get(0))?;
        conn.pragma_update(None, "max_page_count", pages + 2)?;
        let result = run(&mut conn, MIGRATIONS);
        assert!(matches!(result, Err(StoreError::DiskFull)), "{result:?}");
        // Still v26: 0027 rolled back (later migrations, such as 0028, never ran).
        assert_eq!(user_version(&conn)?, 26);
        let count: i64 = conn.query_row("SELECT count(*) FROM messages", [], |r| r.get(0))?;
        assert_eq!(count, 300);
        let keys_on: bool = conn.query_row("PRAGMA foreign_keys", [], |r| r.get(0))?;
        assert!(keys_on, "foreign keys are back on");
        Ok(())
    }

    #[test]
    fn an_open_waits_for_a_write_lock_held_longer_than_the_busy_timeout_while_migrating() -> R {
        // #658 review: while one connection holds the write lock (as a long
        // 0027 rebuild does), an open of a file that still needs migrating
        // waited 5 s and failed with "database is locked".
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("m.db");
        {
            let mut conn = Connection::open(&path)?;
            conn.pragma_update(None, "journal_mode", "WAL")?;
            run(&mut conn, before("-- Message, folder, conversation")?)?;
        }
        let holder = Connection::open(&path)?;
        holder.execute_batch("BEGIN IMMEDIATE")?;
        let release = std::thread::spawn(move || -> Result<(), rusqlite::Error> {
            std::thread::sleep(crate::BUSY_TIMEOUT + std::time::Duration::from_secs(1));
            holder.execute_batch("COMMIT")
        });
        let store = crate::Store::open(&path);
        release.join().map_err(|_| "holder thread")??;
        assert_eq!(store?.schema_version()?, i64::try_from(MIGRATIONS.len())?);
        Ok(())
    }

    #[test]
    #[ignore = "a measurement: cargo test -p mailcrane-store --release -- --ignored --nocapture"]
    fn measure_the_id_rebuild_on_100k_messages() -> R {
        // #658 review: how long 0027 holds the write lock on a big mailbox.
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("m.db");
        let mut conn = Connection::open(&path)?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        run(&mut conn, before("-- Message, folder, conversation")?)?;
        conn.execute_batch("BEGIN")?;
        fill(&conn, 100_000)?;
        conn.execute_batch("COMMIT")?;
        let size = std::fs::metadata(&path)?.len();
        let started = std::time::Instant::now();
        run(&mut conn, MIGRATIONS)?;
        let took = started.elapsed();
        let wal = std::fs::metadata(dir.path().join("m.db-wal")).map_or(0, |m| m.len());
        println!(
            "0027 on 100k messages: {took:?}; database {} MB, WAL after {} MB",
            size / 1_000_000,
            wal / 1_000_000
        );
        Ok(())
    }

    /// The folder's migrations against an array of their contents (#1077): numbered exactly
    /// `1..=N` with no gap, as many entries as files, and entry `i` byte for byte the file numbered
    /// `i + 1`. Files that aren't `.sql` are ignored. check_migrations.py (#685) checks numbers and
    /// edits in CI; this catches a file left out of `MIGRATIONS` or pointing at the wrong one.
    fn check_migrations(dir: &std::path::Path, migrations: &[&str]) -> Result<(), String> {
        let mut files: Vec<(u32, std::path::PathBuf)> = Vec::new();
        for entry in std::fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))? {
            let path = entry.map_err(|e| e.to_string())?.path();
            if path.extension().and_then(|e| e.to_str()) != Some("sql") {
                continue;
            }
            let name = path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or_default();
            let number = name
                .split('_')
                .next()
                .and_then(|n| n.parse::<u32>().ok())
                .ok_or_else(|| format!("{name}: no number"))?;
            files.push((number, path));
        }
        files.sort();
        for (i, (number, path)) in files.iter().enumerate() {
            let want = u32::try_from(i + 1).map_err(|e| e.to_string())?;
            if *number < want {
                return Err(format!(
                    "a duplicate number: {number:04} ({}), as another file has",
                    path.display()
                ));
            }
            if *number != want {
                return Err(format!(
                    "a gap: expected {want:04}, found {number:04} ({})",
                    path.display()
                ));
            }
        }
        if files.len() != migrations.len() {
            return Err(format!(
                "{} migration files but {} entries in MIGRATIONS",
                files.len(),
                migrations.len()
            ));
        }
        for (i, ((_, path), sql)) in files.iter().zip(migrations).enumerate() {
            let text = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
            if text != *sql {
                return Err(format!("MIGRATIONS[{i}] isn't {}", path.display()));
            }
        }
        Ok(())
    }

    #[test]
    fn a_gap_a_missing_entry_and_a_wrong_entry_are_caught() -> R {
        let dir = tempfile::tempdir()?;
        let write = |name: &str, text: &str| std::fs::write(dir.path().join(name), text);
        write("0001_a.sql", "a")?;
        write("0002_b.sql", "b")?;
        write("README.md", "not a migration")?;
        assert_eq!(
            check_migrations(dir.path(), &["a", "b"]),
            Ok(()),
            "a non-.sql file is ignored"
        );
        let missing = check_migrations(dir.path(), &["a"])
            .err()
            .unwrap_or_default();
        assert!(missing.contains("2 migration files but 1"), "{missing}");
        let wrong = check_migrations(dir.path(), &["a", "a"])
            .err()
            .unwrap_or_default();
        assert!(wrong.contains("MIGRATIONS[1]"), "{wrong}");
        write("0004_d.sql", "d")?;
        let gap = check_migrations(dir.path(), &["a", "b", "d"])
            .err()
            .unwrap_or_default();
        assert!(gap.contains("expected 0003, found 0004"), "{gap}");
        std::fs::remove_file(dir.path().join("0004_d.sql"))?;
        write("0002_c.sql", "c")?;
        let twice = check_migrations(dir.path(), &["a", "b", "c"])
            .err()
            .unwrap_or_default();
        assert!(twice.contains("a duplicate number: 0002"), "{twice}");
        Ok(())
    }

    #[test]
    fn the_snippet_repair_queue_holds_only_html_snippets() -> R {
        // #1246: rows whose snippet is still an HTML document's tags are
        // queued (any case, after leading spaces); any other row isn't.
        let mut conn = Connection::open_in_memory()?;
        run(&mut conn, before("CREATE TABLE snippet_repairs")?)?;
        conn.execute_batch(
            "INSERT INTO accounts (display_name, email, imap_host, imap_port, imap_security, \
             smtp_host, smtp_port, smtp_security, username) VALUES \
             ('A','a@example.org','imap.example.org',993,'tls','smtp.example.org',465,'tls','a'); \
             INSERT INTO folders (account_id, remote_name, display_name, role, uidvalidity) \
             VALUES (1, 'INBOX', 'Inbox', 'inbox', 42); \
             INSERT INTO messages (folder_id, uid, subject, date, internal_date, size, snippet) \
             VALUES (1, 1, 's', 1, 1, 1, '<HTML> <BODY> Hello Ann'), \
                    (1, 2, 's', 1, 1, 1, 'Hello Bob'), \
                    (1, 3, 's', 1, 1, 1, ' <!DOCTYPE html><p>Hi'), \
                    (1, 4, 's', 1, 1, 1, '<body>x'), \
                    (1, 5, 's', 1, 1, 1, '<bodyshop@example.org> wrote:'), \
                    (1, 6, 's', 1, 1, 1, 'see <html> here');",
        )?;
        run(&mut conn, MIGRATIONS)?;
        let queued: Vec<i64> = conn
            .prepare("SELECT message_id FROM snippet_repairs ORDER BY message_id")?
            .query_map([], |r| r.get(0))?
            .collect::<Result<_, _>>()?;
        // Row 5 starts with `<body` too, so it's queued; the repair keeps
        // its snippet, as it isn't HTML by `looks_like_html`.
        assert_eq!(queued, [1, 3, 4, 5]);
        conn.execute_batch("PRAGMA foreign_keys = ON")?;
        conn.execute("DELETE FROM messages WHERE id = 1", [])?;
        let left: i64 = conn.query_row("SELECT count(*) FROM snippet_repairs", [], |r| r.get(0))?;
        assert_eq!(left, 3, "a deleted message takes its queue row");
        Ok(())
    }

    /// Every row of the search index, all five columns, by rowid.
    type FtsRow = (i64, String, String, String, String, String);

    fn fts_rows(conn: &Connection) -> Result<Vec<FtsRow>, rusqlite::Error> {
        conn.prepare(
            "SELECT rowid, subject, from_text, to_text, body_text, attachment_names \
             FROM messages_fts ORDER BY rowid",
        )?
        .query_map([], |r| {
            Ok((
                r.get(0)?,
                r.get(1)?,
                r.get(2)?,
                r.get(3)?,
                r.get(4)?,
                r.get(5)?,
            ))
        })?
        .collect()
    }

    #[test]
    fn the_search_rebuild_keeps_every_row_and_adds_the_attachment_names() -> R {
        // #1438: the oracle is the literal rows written here. Each row keeps
        // its rowid and four columns; a downloaded message gets the names of
        // its non-inline attachments, skipping missing and blank names, cut to
        // 65,536 characters; a message with no attachment rows gets none.
        let mut conn = Connection::open_in_memory()?;
        run(&mut conn, before("-- Schema v54")?)?;
        let long = format!("{}.pdf", "é".repeat(70_000));
        conn.execute_batch(
            "INSERT INTO accounts (display_name, email, imap_host, imap_port, imap_security, \
             smtp_host, smtp_port, smtp_security, username) VALUES \
             ('A','a@example.org','i',993,'tls','s',465,'tls','a'); \
             INSERT INTO folders (id, account_id, remote_name, display_name, role) \
             VALUES (1, 1, 'INBOX', 'Inbox', 'inbox'); \
             INSERT INTO messages (id, folder_id, uid, subject, date, internal_date, size, \
             from_addr, from_name, to_json, body_state) VALUES \
             (10, 1, 1, 'Hello there', 1, 1, 1, 'bob@example.com', 'Bob', \
              '[{\"email\":\"ann@example.org\"}]', 'fetched'), \
             (11, 1, 2, 'Long', 1, 1, 1, 'carol@example.net', NULL, '[]', 'fetched'), \
             (12, 1, 3, 'No body', 1, 1, 1, 'dan@example.net', 'Dan', '[]', 'none'); \
             UPDATE messages_fts SET body_text = 'the quarterly numbers' WHERE rowid = 10; \
             INSERT INTO attachments (message_id, part_id, filename, mime_type, size, is_inline) \
             VALUES (10, '2', 'zebrafile-quarterly.pdf', 'application/pdf', 1, 0), \
                    (10, '3', 'image001.png', 'image/png', 1, 1), \
                    (10, '4', NULL, 'application/octet-stream', 1, 0), \
                    (10, '5', '', 'application/octet-stream', 1, 0), \
                    (10, '6', '   ', 'application/octet-stream', 1, 0), \
                    (10, '7', 'Résumé.pdf', 'application/pdf', 1, 0);",
        )?;
        conn.execute(
            "INSERT INTO attachments (message_id, part_id, filename, mime_type, size, is_inline) \
             VALUES (11, '2', ?1, 'application/pdf', 1, 0)",
            [&long],
        )?;
        let before_rows = fts_rows_four(&conn)?;
        assert_eq!(
            before_rows,
            [
                (
                    10,
                    "Hello there".to_owned(),
                    "Bob bob@example.com".to_owned(),
                    "[{\"email\":\"ann@example.org\"}] []".to_owned(),
                    "the quarterly numbers".to_owned()
                ),
                (
                    11,
                    "Long".to_owned(),
                    " carol@example.net".to_owned(),
                    "[] []".to_owned(),
                    String::new()
                ),
                (
                    12,
                    "No body".to_owned(),
                    "Dan dan@example.net".to_owned(),
                    "[] []".to_owned(),
                    String::new()
                ),
            ]
        );

        run(&mut conn, MIGRATIONS)?;
        let columns: Vec<String> = conn
            .prepare("SELECT * FROM messages_fts LIMIT 0")?
            .column_names()
            .map(str::to_owned)
            .collect();
        assert_eq!(
            columns,
            [
                "subject",
                "from_text",
                "to_text",
                "body_text",
                "attachment_names"
            ]
        );
        let after = fts_rows(&conn)?;
        let four: Vec<_> = after
            .iter()
            .map(|(id, s, f, t, b, _)| (*id, s.clone(), f.clone(), t.clone(), b.clone()))
            .collect();
        assert_eq!(four, before_rows, "rowids and the four columns are kept");
        let names: Vec<(i64, &str)> = after.iter().map(|r| (r.0, r.5.as_str())).collect();
        let cut: String = long.chars().take(65_536).collect();
        assert_eq!(
            names,
            [
                (10, "zebrafile-quarterly.pdf Résumé.pdf"),
                (11, cut.as_str()),
                (12, "")
            ]
        );
        assert_eq!(cut.chars().count(), 65_536);

        // The column filters keep their meaning, and a name word matches.
        let hits = |q: &str| -> Result<Vec<i64>, rusqlite::Error> {
            conn.prepare(
                "SELECT rowid FROM messages_fts WHERE messages_fts MATCH ?1 ORDER BY rowid",
            )?
            .query_map([q], |r| r.get(0))?
            .collect()
        };
        assert_eq!(hits("subject : hello")?, [10]);
        assert_eq!(hits("zebrafile")?, [10]);
        assert_eq!(hits("resume")?, [10]);
        assert!(hits("image001")?.is_empty(), "inline parts aren't indexed");

        // The triggers: a new row starts with no names, a subject change keeps
        // them, and a delete takes the row.
        conn.execute(
            "INSERT INTO messages (id, folder_id, uid, subject, date, internal_date, size) \
             VALUES (13, 1, 4, 'New', 1, 1, 1)",
            [],
        )?;
        conn.execute("UPDATE messages SET subject = 'Changed' WHERE id = 10", [])?;
        conn.execute("DELETE FROM messages WHERE id = 12", [])?;
        let names: Vec<(i64, String, String)> = fts_rows(&conn)?
            .into_iter()
            .filter(|r| r.0 != 11)
            .map(|r| (r.0, r.1, r.5))
            .collect();
        assert_eq!(
            names,
            [
                (
                    10,
                    "Changed".to_owned(),
                    "zebrafile-quarterly.pdf Résumé.pdf".to_owned()
                ),
                (13, "New".to_owned(), String::new()),
            ]
        );
        Ok(())
    }

    /// A search index row before 0054: rowid, subject, from, to and body.
    type FtsRowFour = (i64, String, String, String, String);

    /// The four columns of the search index before 0054, by rowid.
    fn fts_rows_four(conn: &Connection) -> Result<Vec<FtsRowFour>, rusqlite::Error> {
        conn.prepare(
            "SELECT rowid, subject, from_text, to_text, body_text FROM messages_fts ORDER BY rowid",
        )?
        .query_map([], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
        })?
        .collect()
    }

    #[test]
    fn the_search_rebuild_on_20k_messages_prints_its_time() -> R {
        // #1438: how long 0054 holds the write lock on a big mailbox. The
        // guide is under 5 s on CI; the time is printed, not asserted, so a
        // slow runner doesn't fail the build.
        let mut conn = Connection::open_in_memory()?;
        run(&mut conn, before("-- Schema v54")?)?;
        conn.execute_batch("BEGIN")?;
        fill(&conn, 20_000)?;
        conn.execute_batch(
            "UPDATE messages_fts SET body_text = 'some body text of a downloaded message'; \
             INSERT INTO attachments (message_id, part_id, filename, mime_type, size, is_inline) \
             SELECT id, '2', 'report-' || id || '.pdf', 'application/pdf', 1, 0 FROM messages \
             WHERE id % 2 = 0; \
             COMMIT;",
        )?;
        let started = std::time::Instant::now();
        run(&mut conn, MIGRATIONS)?;
        println!("0054 on 20k messages: {:?}", started.elapsed());
        let named: i64 = conn.query_row(
            "SELECT count(*) FROM messages_fts WHERE attachment_names <> ''",
            [],
            |r| r.get(0),
        )?;
        assert_eq!(named, 10_000);
        Ok(())
    }

    #[test]
    fn the_text_budget_upgrade_counts_the_bytes_of_every_rows_text() -> R {
        // #2124: the oracle is the table in the spec, bytes (not characters)
        // of what messages_fts holds: a downloaded body with multi-byte text,
        // a text part, and a row with no text. Nothing starts as dropped.
        let mut conn = Connection::open_in_memory()?;
        run(&mut conn, before("-- Schema v79")?)?;
        conn.execute_batch(
            "INSERT INTO accounts (display_name, email, imap_host, imap_port, imap_security, \
             smtp_host, smtp_port, smtp_security, username) VALUES \
             ('A','a@example.org','i',993,'tls','s',465,'tls','a'); \
             INSERT INTO folders (id, account_id, remote_name, display_name, role) \
             VALUES (1, 1, 'INBOX', 'Inbox', 'inbox'); \
             INSERT INTO messages (id, folder_id, uid, subject, date, internal_date, size, \
             from_addr, body_state, text_state) VALUES \
             (10, 1, 1, 'Fetched', 1, 1, 1, 'bob@example.com', 'fetched', 1), \
             (11, 1, 2, 'Part', 1, 1, 1, 'bob@example.com', 'none', 2), \
             (12, 1, 3, 'Headers only', 1, 1, 1, 'bob@example.com', 'none', 0); \
             UPDATE messages_fts SET body_text = '\u{4f1a}\u{8b70} caf\u{e9} \u{1f600}' \
             WHERE rowid = 10; \
             UPDATE messages_fts SET body_text = 'plain words' WHERE rowid = 11;",
        )?;
        run(&mut conn, MIGRATIONS)?;
        let rows: Vec<(i64, i64, i64)> = conn
            .prepare("SELECT id, text_bytes, text_dropped FROM messages ORDER BY id")?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<Result<_, _>>()?;
        // 3 + 3 + 1 + 3 + 2 + 1 + 4 bytes; 11 bytes; none.
        assert_eq!(rows, [(10, 17, 0), (11, 11, 0), (12, 0, 0)]);
        // Only 0 and 1 can be stored as the flag.
        assert!(conn
            .execute("UPDATE messages SET text_dropped = 2 WHERE id = 10", [])
            .is_err());
        Ok(())
    }

    #[test]
    fn the_text_state_upgrade_marks_only_downloaded_bodies_as_searched() -> R {
        // #2052: the oracle is the Part A table. A message whose body was
        // downloaded had its text indexed with it (1); one without a body
        // was never searched (0). The search index is left as it was.
        let mut conn = Connection::open_in_memory()?;
        run(&mut conn, before("-- Schema v61")?)?;
        conn.execute_batch(
            "INSERT INTO accounts (display_name, email, imap_host, imap_port, imap_security, \
             smtp_host, smtp_port, smtp_security, username) VALUES \
             ('A','a@example.org','i',993,'tls','s',465,'tls','a'); \
             INSERT INTO folders (id, account_id, remote_name, display_name, role) \
             VALUES (1, 1, 'INBOX', 'Inbox', 'inbox'); \
             INSERT INTO messages (id, folder_id, uid, subject, date, internal_date, size, \
             from_addr, body_state) VALUES \
             (10, 1, 1, 'Fetched', 1, 1, 1, 'bob@example.com', 'fetched'), \
             (11, 1, 2, 'Headers only', 1, 1, 1, 'bob@example.com', 'none'); \
             UPDATE messages_fts SET body_text = 'the quarterly numbers' WHERE rowid = 10;",
        )?;
        run(&mut conn, MIGRATIONS)?;
        assert_eq!(user_version(&conn)?, i64::try_from(MIGRATIONS.len())?);
        let states: Vec<(i64, i64)> = conn
            .prepare("SELECT id, text_state FROM messages ORDER BY id")?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<Result<_, _>>()?;
        assert_eq!(states, [(10, 1), (11, 0)]);
        let body: String = conn.query_row(
            "SELECT body_text FROM messages_fts WHERE rowid = 10",
            [],
            |r| r.get(0),
        )?;
        assert_eq!(body, "the quarterly numbers", "the index isn't rebuilt");
        // Only the four states of the table can be stored.
        assert!(conn
            .execute("UPDATE messages SET text_state = 4 WHERE id = 11", [])
            .is_err());
        Ok(())
    }

    #[test]
    fn the_screen_lock_setting_starts_off_for_existing_accounts() -> R {
        // #2030: every account before v62 had its keys wrapped under the
        // plain policy, so the setting starts at 0; only 0 and 1 are stored.
        let mut conn = Connection::open_in_memory()?;
        run(&mut conn, before("-- Schema v62")?)?;
        conn.execute_batch(
            "INSERT INTO accounts (display_name, email, imap_host, imap_port, imap_security, \
             smtp_host, smtp_port, smtp_security, username) VALUES \
             ('A','a@example.org','i',993,'tls','s',465,'tls','a');",
        )?;
        run(&mut conn, MIGRATIONS)?;
        assert_eq!(user_version(&conn)?, i64::try_from(MIGRATIONS.len())?);
        let on: i64 = conn.query_row("SELECT pgp_require_screen_lock FROM accounts", [], |r| {
            r.get(0)
        })?;
        assert_eq!(on, 0);
        conn.execute("UPDATE accounts SET pgp_require_screen_lock = 1", [])?;
        assert!(conn
            .execute("UPDATE accounts SET pgp_require_screen_lock = 2", [])
            .is_err());
        Ok(())
    }

    #[test]
    fn queued_moves_keep_their_messages_with_no_copy_found_yet() -> R {
        // #2995: an op's messages queued before v89 keep their rows, with no
        // destination copy recorded; one can be recorded and read back.
        let mut conn = Connection::open_in_memory()?;
        run(&mut conn, before("-- Schema v89")?)?;
        let at = user_version(&conn)?;
        conn.execute_batch(
            "INSERT INTO accounts (display_name, email, imap_host, imap_port, imap_security, \
             smtp_host, smtp_port, smtp_security, username) VALUES \
             ('A','a@example.org','i',993,'tls','s',465,'tls','a'); \
             INSERT INTO folders (id, account_id, remote_name, display_name) \
             VALUES (1, 1, 'INBOX', 'Inbox'), (2, 1, 'Archive', 'Archive'); \
             INSERT INTO messages (id, folder_id, uid, subject, date, internal_date, size) \
             VALUES (10, 1, 7, 's', 1, 1, 1); \
             INSERT INTO pending_ops (id, account_id, kind, folder_id, dest_folder_id, \
             next_attempt_at, created_at, target_uidvalidity, target_uidnext) \
             VALUES (5, 1, 'move', 1, 2, 0, 0, 3, 40); \
             INSERT INTO pending_op_messages (op_id, message_id, uid) VALUES (5, 10, 7);",
        )?;
        run(&mut conn, MIGRATIONS)?;
        assert!(user_version(&conn)? > at);
        assert_eq!(user_version(&conn)?, i64::try_from(MIGRATIONS.len())?);
        let row: (i64, i64, i64, Option<i64>) = conn.query_row(
            "SELECT op_id, message_id, uid, copied_uid FROM pending_op_messages",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )?;
        assert_eq!(row, (5, 10, 7, None));
        conn.execute("UPDATE pending_op_messages SET copied_uid = 41", [])?;
        let copied: Option<i64> =
            conn.query_row("SELECT copied_uid FROM pending_op_messages", [], |r| {
                r.get(0)
            })?;
        assert_eq!(copied, Some(41));
        Ok(())
    }

    /// The rows of `copy_claims`, sorted.
    fn copy_claims(conn: &Connection) -> Result<Vec<(i64, i64, i64)>, rusqlite::Error> {
        conn.prepare(
            "SELECT dest_folder_id, uidvalidity, uid FROM copy_claims \
             ORDER BY dest_folder_id, uidvalidity, uid",
        )?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect()
    }

    #[test]
    fn copies_recorded_before_v91_are_claimed_and_released_with_the_last_move() -> R {
        // #3167: a copy recorded on a queued move's message before v91 is
        // claimed for its destination at the move's UIDVALIDITY; one without
        // a recorded destination is not. The claims of a folder go once no
        // queued move into it is left, and not before.
        let mut conn = Connection::open_in_memory()?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        run(&mut conn, before("-- Schema v91")?)?;
        conn.execute_batch(
            "INSERT INTO accounts (display_name, email, imap_host, imap_port, imap_security, \
             smtp_host, smtp_port, smtp_security, username) VALUES \
             ('A','a@example.org','i',993,'tls','s',465,'tls','a'); \
             INSERT INTO folders (id, account_id, remote_name, display_name) \
             VALUES (1, 1, 'INBOX', 'Inbox'), (2, 1, 'Archive', 'Archive'), \
             (3, 1, 'Work', 'Work'); \
             INSERT INTO messages (id, folder_id, uid, subject, date, internal_date, size) \
             VALUES (10, 1, 7, 's', 1, 1, 1), (11, 1, 8, 's', 1, 1, 1), \
             (12, 1, 9, 's', 1, 1, 1); \
             INSERT INTO pending_ops (id, account_id, kind, folder_id, dest_folder_id, \
             next_attempt_at, created_at, target_uidvalidity, target_uidnext) \
             VALUES (5, 1, 'move', 1, 2, 0, 0, 3, 40), (6, 1, 'move', 1, 2, 0, 0, 3, 40), \
             (7, 1, 'move', 1, 3, 0, 0, NULL, NULL); \
             INSERT INTO pending_op_messages (op_id, message_id, uid, copied_uid) \
             VALUES (5, 10, 7, 41), (6, 11, 8, NULL), (7, 12, 9, 50);",
        )?;
        run(&mut conn, MIGRATIONS)?;
        assert_eq!(user_version(&conn)?, i64::try_from(MIGRATIONS.len())?);
        assert_eq!(copy_claims(&conn)?, [(2, 3, 41)]);
        conn.execute("DELETE FROM pending_ops WHERE id = 5", [])?;
        assert_eq!(copy_claims(&conn)?, [(2, 3, 41)], "a move into it is left");
        conn.execute("DELETE FROM pending_ops WHERE id = 7", [])?;
        assert_eq!(copy_claims(&conn)?, [(2, 3, 41)], "another folder's move");
        conn.execute("DELETE FROM pending_ops WHERE id = 6", [])?;
        assert!(copy_claims(&conn)?.is_empty());
        Ok(())
    }

    #[test]
    fn existing_peers_start_with_no_key_change_mark() -> R {
        // #2030: a peer stored before v63 has no change to show; the two columns are set
        // together, and a fingerprint must be 32 to 64 characters.
        let mut conn = Connection::open_in_memory()?;
        run(&mut conn, before("-- Schema v63")?)?;
        conn.execute_batch(
            "INSERT INTO accounts (display_name, email, imap_host, imap_port, imap_security, \
             smtp_host, smtp_port, smtp_security, username) VALUES \
             ('A','a@example.org','i',993,'tls','s',465,'tls','a'); \
             INSERT INTO autocrypt_peers (account_id, addr, last_seen, autocrypt_timestamp, \
             public_key) VALUES (1, 'bob@example.org', 5, 5, x'01');",
        )?;
        run(&mut conn, MIGRATIONS)?;
        assert_eq!(user_version(&conn)?, i64::try_from(MIGRATIONS.len())?);
        let (at, fp): (Option<i64>, Option<String>) = conn.query_row(
            "SELECT key_changed_at, previous_fingerprint FROM autocrypt_peers",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        assert_eq!((at, fp), (None, None));
        let fp40 = "A".repeat(40);
        for (at, fp, ok) in [
            ("7", format!("'{fp40}'"), true),
            ("NULL", "NULL".to_owned(), true),
            ("7", "NULL".to_owned(), false),
            ("NULL", format!("'{fp40}'"), false),
            ("7", format!("'{}'", "A".repeat(31)), false),
            ("7", format!("'{}'", "A".repeat(65)), false),
        ] {
            let done = conn.execute(
                &format!(
                    "UPDATE autocrypt_peers SET key_changed_at = {at}, \
                     previous_fingerprint = {fp}"
                ),
                [],
            );
            assert_eq!(done.is_ok(), ok, "{at} {fp}");
        }
        Ok(())
    }

    #[test]
    fn a_stored_jmap_url_loses_its_user_name_and_password() -> R {
        // #2560: setup stored the session URL as typed, password and all.
        // Only the userinfo goes, the rest byte for byte; an @ in the path,
        // an IMAP account and a clean URL are left as they were.
        let mut conn = Connection::open_in_memory()?;
        run(&mut conn, before("-- Schema v72")?)?;
        let urls = [
            "https://alice:app%40pass@jmap.example.org/.well-known/jmap",
            "https://alice@jmap.example.org:8443/jmap/session",
            "https://jmap.example.org/jmap/@me",
            "https://jmap.example.org/.well-known/jmap",
            "https://u%3Ax:p@JMAP.example.org:443/a%20b/@c;d?x=1&y=@%2F#frag",
        ];
        for (i, url) in urls.iter().enumerate() {
            conn.execute(
                "INSERT INTO accounts (display_name, email, imap_host, imap_port, imap_security, \
                 smtp_host, smtp_port, smtp_security, username, protocol, jmap_session_url) \
                 VALUES ('A', ?1, '', 0, 'tls', '', 0, 'tls', 'a', 'jmap', ?2)",
                rusqlite::params![format!("a{i}@example.org"), url],
            )?;
        }
        conn.execute_batch(
            "INSERT INTO accounts (display_name, email, imap_host, imap_port, imap_security, \
             smtp_host, smtp_port, smtp_security, username) VALUES \
             ('B','b@example.org','i',993,'tls','s',465,'tls','b');",
        )?;
        run(&mut conn, MIGRATIONS)?;
        assert_eq!(user_version(&conn)?, i64::try_from(MIGRATIONS.len())?);
        let stored: Vec<Option<String>> = conn
            .prepare("SELECT jmap_session_url FROM accounts ORDER BY id")?
            .query_map([], |r| r.get(0))?
            .collect::<Result<_, _>>()?;
        assert_eq!(
            stored,
            [
                Some("https://jmap.example.org/.well-known/jmap".to_owned()),
                Some("https://jmap.example.org:8443/jmap/session".to_owned()),
                Some("https://jmap.example.org/jmap/@me".to_owned()),
                Some("https://jmap.example.org/.well-known/jmap".to_owned()),
                // Only the userinfo goes: case, port, escapes, query and
                // fragment are kept byte for byte.
                Some("https://JMAP.example.org:443/a%20b/@c;d?x=1&y=@%2F#frag".to_owned()),
                None,
            ]
        );
        Ok(())
    }

    #[test]
    fn a_kept_snooze_sender_that_reads_as_a_domain_is_forgotten() -> R {
        // #2690: a snooze or a notice saved before #2685 (or #1466) kept a
        // name with a look-alike dot. It is blanked, so the wake picks the
        // sender again from the row; a name without a dot stays.
        let mut conn = Connection::open_in_memory()?;
        run(&mut conn, before("-- Schema v73")?)?;
        conn.execute_batch(
            "INSERT INTO accounts (display_name, email, imap_host, imap_port, imap_security, \
             smtp_host, smtp_port, smtp_security, username) VALUES \
             ('A','a@example.org','i',993,'tls','s',465,'tls','a');",
        )?;
        let cases = [
            ("security@yourbank\u{FF61}example", ""),
            ("PayPal\u{2024}com Support", ""),
            ("Your Bank (yourbank\u{3002}example)", ""),
            // Kept before #1466 checked any name.
            ("PayPal.com Support", ""),
            // A name saved before #1466 can be shaped as an address, so a
            // kept address goes too; the wake reads it from the row again.
            ("security@yourbank.example", ""),
            ("PayPal.com\u{00A0}Billing@example.net", ""),
            ("alice@example.org", ""),
            ("root@localhost", "root@localhost"),
            ("Alice Smith", "Alice Smith"),
            ("", ""),
        ];
        for (i, (sender, _)) in cases.iter().enumerate() {
            conn.execute(
                "INSERT INTO snoozes (account_id, message_id_header, wake_at, state, sender) \
                 VALUES (1, ?1, 1795600000, 'snoozed', ?2)",
                rusqlite::params![format!("m{i}@example.org"), sender],
            )?;
            conn.execute(
                "INSERT INTO snooze_notices (account_id, message_id_header, woken_at, sender) \
                 VALUES (1, ?1, 1795600000, ?2)",
                rusqlite::params![format!("m{i}@example.org"), sender],
            )?;
        }
        run(&mut conn, MIGRATIONS)?;
        assert_eq!(user_version(&conn)?, i64::try_from(MIGRATIONS.len())?);
        let want: Vec<String> = cases.iter().map(|(_, w)| (*w).to_owned()).collect();
        for table in ["snoozes", "snooze_notices"] {
            let kept: Vec<String> = conn
                .prepare(&format!("SELECT sender FROM {table} ORDER BY id"))?
                .query_map([], |r| r.get(0))?
                .collect::<Result<_, _>>()?;
            assert_eq!(kept, want, "{table}");
        }
        Ok(())
    }

    #[test]
    fn the_block_list_rebuild_keeps_every_rule_condition() -> R {
        // #3017: 0083 adds the from_address and from_domain kinds to
        // rule_conditions. Every condition, in order, stays as it was, a
        // rule's delete still takes its conditions, the new kinds can be
        // stored and an unknown kind is still refused.
        let mut conn = Connection::open_in_memory()?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        run(&mut conn, before("-- Blocked senders (#3017)")?)?;
        conn.execute_batch(
            "INSERT INTO accounts (display_name, email, imap_host, imap_port, imap_security, \
             smtp_host, smtp_port, smtp_security, username) VALUES \
             ('A','a@example.org','i',993,'tls','s',465,'tls','a'); \
             INSERT INTO rules (id, account_id, name, position) VALUES \
             (4, 1, 'r', 0), (5, NULL, 's', 1); \
             INSERT INTO rule_conditions (rule_id, position, kind, value) VALUES \
             (4, 0, 'from', 'ann'), (4, 1, 'to_cc', 'me'), (4, 2, 'subject', 'Hi'), \
             (5, 0, 'has_attachment', ''), (5, 1, 'list_id', 'l.example'), \
             (5, 2, 'older_than_days', '30');",
        )?;
        let rows = |c: &Connection| -> Result<Vec<(i64, i64, String, String)>, rusqlite::Error> {
            c.prepare(
                "SELECT rule_id, position, kind, value FROM rule_conditions \
                 ORDER BY rule_id, position",
            )?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
            .collect()
        };
        let kept = rows(&conn)?;
        run(&mut conn, MIGRATIONS)?;
        assert_eq!(rows(&conn)?, kept);
        conn.execute_batch(
            "INSERT INTO rule_conditions (rule_id, position, kind, value) VALUES \
             (4, 3, 'from_address', 'ann@example.org'), (4, 4, 'from_domain', 'example.net');",
        )?;
        assert!(conn
            .execute(
                "INSERT INTO rule_conditions (rule_id, position, kind) VALUES (4, 5, 'nope')",
                [],
            )
            .is_err());
        conn.execute("DELETE FROM rules WHERE id = 4", [])?;
        let left: i64 = conn.query_row(
            "SELECT count(*) FROM rule_conditions WHERE rule_id = 4",
            [],
            |r| r.get(0),
        )?;
        assert_eq!(left, 0, "the cascade still works");
        Ok(())
    }
}
