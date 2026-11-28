-- migrate: foreign_keys off
-- Account ids are never reused (#518, docs/decisions/0013-account-ids-never-reused.md).
-- `INTEGER PRIMARY KEY` hands a deleted account's id to the next account
-- added when it was the highest; state kept outside the database by
-- account id (the app's view models, jobs, notification channels and
-- preferences) then attaches to the wrong account. AUTOINCREMENT never
-- hands out an id again.
--
-- SQLite can't add AUTOINCREMENT to a table, so it's rebuilt (the
-- procedure in https://sqlite.org/lang_altertable.html#otheralter): with
-- foreign keys off, as the first line asks of the runner, so dropping the
-- old table deletes nothing through the 16 tables that reference it. The
-- runner checks the foreign keys before it commits. Every row keeps its
-- id; the columns and their constraints are as migrations 0001 to 0022
-- left them. Nothing else (index, trigger or view) is on this table.

CREATE TABLE accounts_new (
    id            INTEGER PRIMARY KEY AUTOINCREMENT,
    display_name  TEXT NOT NULL,
    email         TEXT NOT NULL,
    imap_host     TEXT NOT NULL,
    imap_port     INTEGER NOT NULL,
    imap_security TEXT NOT NULL CHECK (imap_security IN ('tls', 'starttls')),
    smtp_host     TEXT NOT NULL,
    smtp_port     INTEGER NOT NULL,
    smtp_security TEXT NOT NULL CHECK (smtp_security IN ('tls', 'starttls')),
    username      TEXT NOT NULL,
    created_at    INTEGER NOT NULL DEFAULT (strftime('%s', 'now')),
    signature_text TEXT NOT NULL DEFAULT '',
    signature_enabled INTEGER NOT NULL DEFAULT 1
        CHECK (signature_enabled IN (0, 1)),
    save_sent_copy TEXT NOT NULL DEFAULT 'auto'
        CHECK (save_sent_copy IN ('auto', 'always', 'never')),
    protocol TEXT NOT NULL DEFAULT 'imap'
        CHECK (protocol IN ('imap', 'jmap')),
    jmap_session_url TEXT,
    color INTEGER
        CHECK (color IS NULL OR (color >= 0 AND color < 8)),
    local_only INTEGER NOT NULL DEFAULT 0
        CHECK (local_only IN (0, 1)),
    provider_authserv_id TEXT
        CHECK (provider_authserv_id IS NULL OR length(provider_authserv_id) BETWEEN 1 AND 253),
    oauth_provider TEXT
        CHECK (oauth_provider IS NULL OR oauth_provider IN ('google'))
);

INSERT INTO accounts_new (
    id, display_name, email, imap_host, imap_port, imap_security, smtp_host, smtp_port,
    smtp_security, username, created_at, signature_text, signature_enabled, save_sent_copy,
    protocol, jmap_session_url, color, local_only, provider_authserv_id, oauth_provider
)
SELECT
    id, display_name, email, imap_host, imap_port, imap_security, smtp_host, smtp_port,
    smtp_security, username, created_at, signature_text, signature_enabled, save_sent_copy,
    protocol, jmap_session_url, color, local_only, provider_authserv_id, oauth_provider
FROM accounts;

DROP TABLE accounts;

ALTER TABLE accounts_new RENAME TO accounts;

-- The copy seeded the counter with the highest id left. An id removed
-- before this upgrade isn't recorded anywhere (removing an account deletes
-- everything that names it), so it can't be recovered: start a margin of
-- 1000 past the highest one instead, so such an id isn't handed out again
-- (#630 review). That covers fewer than 1000 removals above the highest
-- account left: a margin, not a guarantee, for ids removed before 0026.
DELETE FROM sqlite_sequence WHERE name IN ('accounts', 'accounts_new');
-- A new install (the runner started at user_version 0, temp.migrate_start)
-- starts at 1. Any other database gets the margin, even with no accounts
-- left: removing every account before the upgrade must not hand id 1 out
-- again (#658 review).
INSERT INTO sqlite_sequence (name, seq) SELECT 'accounts', coalesce(max(id), 0) + 1000 FROM accounts
    HAVING count(*) > 0 OR (SELECT user_version FROM temp.migrate_start) > 0;
