-- migrate: foreign_keys off
-- Message, folder, conversation, draft, outbox, rule and queued-action ids
-- are never reused (#631, #638, #651; docs/decisions/0013-account-ids-never-reused.md).
-- Each of these ids leaves the database: the app holds them (the open
-- message or conversation, a selection, an undo snackbar, the open compose
-- screen or rule editor, navigation, the start view's last folder), and a
-- replay pass holds a queued action's. With a plain INTEGER PRIMARY KEY a
-- deleted row's id goes to the next row when it was the highest, and
-- whatever held it then acts on another row. AUTOINCREMENT never hands an
-- id out again.
--
-- Each table is rebuilt by SQLite's procedure (lang_altertable.html#otheralter)
-- as migration 0026 does for accounts: with foreign keys off (the first line),
-- and the runner checks that no new foreign key is broken before it commits.
-- Every row keeps its id, so messages_fts (keyed by rowid) and every table
-- that references these stays as it is. The CREATE statements, indexes and
-- triggers below are copied from sqlite_master at schema v26 (generated),
-- with only AUTOINCREMENT added. The triggers on messages are created last:
-- the copy into the new table must not fire them (they'd index each message
-- again and count each sender twice), and they name folders, which is
-- rebuilt after messages.

-- messages
CREATE TABLE messages_new (
    id                INTEGER PRIMARY KEY AUTOINCREMENT,
    folder_id         INTEGER NOT NULL REFERENCES folders(id) ON DELETE CASCADE,
    uid               INTEGER NOT NULL,
    message_id_header TEXT,
    in_reply_to       TEXT,
    references_json   TEXT NOT NULL DEFAULT '[]',
    thread_id         INTEGER REFERENCES threads(id) ON DELETE SET NULL,
    subject           TEXT NOT NULL,
    from_name         TEXT,
    from_addr         TEXT,
    to_json           TEXT NOT NULL DEFAULT '[]',
    cc_json           TEXT NOT NULL DEFAULT '[]',
    date              INTEGER NOT NULL,
    internal_date     INTEGER NOT NULL,
    size              INTEGER NOT NULL,
    seen              INTEGER NOT NULL DEFAULT 0 CHECK (seen IN (0, 1)),
    flagged           INTEGER NOT NULL DEFAULT 0 CHECK (flagged IN (0, 1)),
    answered          INTEGER NOT NULL DEFAULT 0 CHECK (answered IN (0, 1)),
    draft             INTEGER NOT NULL DEFAULT 0 CHECK (draft IN (0, 1)),
    deleted           INTEGER NOT NULL DEFAULT 0 CHECK (deleted IN (0, 1)),
    keywords_json     TEXT NOT NULL DEFAULT '[]',
    has_attachments   INTEGER NOT NULL DEFAULT 0 CHECK (has_attachments IN (0, 1)),
    snippet           TEXT NOT NULL DEFAULT '',
    body_state        TEXT NOT NULL DEFAULT 'none' CHECK (body_state IN ('none', 'fetched')), hidden INTEGER NOT NULL DEFAULT 0 CHECK (hidden IN (0, 1)), thread_subject TEXT, subject_kind INTEGER NOT NULL DEFAULT 0, list_id TEXT, rules_done INTEGER NOT NULL DEFAULT 0 CHECK (rules_done IN (0, 1)),
    UNIQUE (folder_id, uid)
);

INSERT INTO messages_new (id, folder_id, uid, message_id_header, in_reply_to, references_json, thread_id, subject, from_name, from_addr, to_json, cc_json, date, internal_date, size, seen, flagged, answered, draft, deleted, keywords_json, has_attachments, snippet, body_state, hidden, thread_subject, subject_kind, list_id, rules_done)
SELECT id, folder_id, uid, message_id_header, in_reply_to, references_json, thread_id, subject, from_name, from_addr, to_json, cc_json, date, internal_date, size, seen, flagged, answered, draft, deleted, keywords_json, has_attachments, snippet, body_state, hidden, thread_subject, subject_kind, list_id, rules_done FROM messages;

DROP TABLE messages;

ALTER TABLE messages_new RENAME TO messages;

CREATE INDEX idx_messages_folder_date ON messages (folder_id, date DESC);

CREATE INDEX idx_messages_message_id_header ON messages (message_id_header);

CREATE INDEX idx_messages_rules_pending ON messages (folder_id) WHERE rules_done = 0;

CREATE INDEX idx_messages_thread_id ON messages (thread_id);

CREATE INDEX idx_messages_thread_subject ON messages (thread_subject, subject_kind, date);

-- folders
CREATE TABLE folders_new (
    id            INTEGER PRIMARY KEY AUTOINCREMENT,
    account_id    INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    remote_name   TEXT NOT NULL,
    display_name  TEXT NOT NULL,
    delimiter     TEXT,
    role          TEXT CHECK (role IS NULL OR role IN
                      ('inbox', 'drafts', 'sent', 'archive', 'spam', 'trash', 'all')),
    uidvalidity   INTEGER,
    uidnext       INTEGER,
    highestmodseq INTEGER,
    is_subscribed INTEGER NOT NULL DEFAULT 1 CHECK (is_subscribed IN (0, 1)), selectable INTEGER NOT NULL DEFAULT 1
    CHECK (selectable IN (0, 1)), virtual_role TEXT,
    UNIQUE (account_id, remote_name)
);

INSERT INTO folders_new (id, account_id, remote_name, display_name, delimiter, role, uidvalidity, uidnext, highestmodseq, is_subscribed, selectable, virtual_role)
SELECT id, account_id, remote_name, display_name, delimiter, role, uidvalidity, uidnext, highestmodseq, is_subscribed, selectable, virtual_role FROM folders;

DROP TABLE folders;

ALTER TABLE folders_new RENAME TO folders;

-- threads
CREATE TABLE threads_new (
    id         INTEGER PRIMARY KEY AUTOINCREMENT,
    account_id INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    subject    TEXT NOT NULL,
    last_date  INTEGER NOT NULL
);

INSERT INTO threads_new (id, account_id, subject, last_date)
SELECT id, account_id, subject, last_date FROM threads;

DROP TABLE threads;

ALTER TABLE threads_new RENAME TO threads;

CREATE INDEX idx_threads_account ON threads (account_id);

-- drafts
CREATE TABLE drafts_new (
    id                INTEGER PRIMARY KEY AUTOINCREMENT,
    account_id        INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    -- Recipient entries as typed, one per line.
    to_list           TEXT NOT NULL DEFAULT '',
    cc_list           TEXT NOT NULL DEFAULT '',
    bcc_list          TEXT NOT NULL DEFAULT '',
    subject           TEXT NOT NULL DEFAULT '',
    body              TEXT NOT NULL DEFAULT '',
    in_reply_to       TEXT,
    -- Message-IDs separated by spaces.
    references_list   TEXT NOT NULL DEFAULT '',
    -- Kept across versions, so the server copy can be found and replaced.
    message_id_header TEXT NOT NULL UNIQUE,
    -- Where the newest uploaded copy is, if any.
    server_folder_id  INTEGER REFERENCES folders(id) ON DELETE SET NULL,
    server_uid        INTEGER,
    -- Changed since the last upload.
    dirty             INTEGER NOT NULL DEFAULT 1 CHECK (dirty IN (0, 1)),
    attempts          INTEGER NOT NULL DEFAULT 0,
    next_attempt_at   INTEGER NOT NULL DEFAULT 0,
    -- Bumped on every save; an upload only clears `dirty` for the version it sent.
    version           INTEGER NOT NULL DEFAULT 1,
    updated_at        INTEGER NOT NULL,
    -- A version changed on another device, kept beside ours rather than overwritten.
    is_conflict       INTEGER NOT NULL DEFAULT 0 CHECK (is_conflict IN (0, 1))
);

INSERT INTO drafts_new (id, account_id, to_list, cc_list, bcc_list, subject, body, in_reply_to, references_list, message_id_header, server_folder_id, server_uid, dirty, attempts, next_attempt_at, version, updated_at, is_conflict)
SELECT id, account_id, to_list, cc_list, bcc_list, subject, body, in_reply_to, references_list, message_id_header, server_folder_id, server_uid, dirty, attempts, next_attempt_at, version, updated_at, is_conflict FROM drafts;

DROP TABLE drafts;

ALTER TABLE drafts_new RENAME TO drafts;

CREATE INDEX idx_drafts_account ON drafts (account_id, updated_at DESC);

-- outbox
CREATE TABLE outbox_new (
    id                INTEGER PRIMARY KEY AUTOINCREMENT,
    account_id        INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    -- The exact bytes to send (no Bcc header).
    raw               BLOB NOT NULL,
    envelope_from     TEXT NOT NULL,
    -- SMTP recipients, one per line (including Bcc).
    envelope_to       TEXT NOT NULL,
    -- Without angle brackets; used to check the Sent folder after a crash.
    message_id_header TEXT NOT NULL,
    -- What the user typed, so a failed message can be edited and sent again.
    to_list           TEXT NOT NULL DEFAULT '',
    cc_list           TEXT NOT NULL DEFAULT '',
    bcc_list          TEXT NOT NULL DEFAULT '',
    subject           TEXT NOT NULL DEFAULT '',
    body              TEXT NOT NULL DEFAULT '',
    in_reply_to       TEXT,
    references_list   TEXT NOT NULL DEFAULT '',
    state             TEXT NOT NULL DEFAULT 'queued'
                          CHECK (state IN ('queued', 'sending', 'sent', 'failed')),
    attempts          INTEGER NOT NULL DEFAULT 0,
    next_attempt_at   INTEGER NOT NULL,
    -- Held back until then (undo send, M4-08; scheduled send, M4-07).
    not_before        INTEGER NOT NULL DEFAULT 0,
    -- An error code such as 'network', never server text.
    last_error        TEXT,
    -- Recipients the server refused while accepting the rest, one per line.
    rejected          TEXT NOT NULL DEFAULT '',
    created_at        INTEGER NOT NULL,
    sent_at           INTEGER
, sent_copy TEXT NOT NULL DEFAULT 'none'
    CHECK (sent_copy IN ('none', 'pending', 'saved', 'skipped', 'failed')), copy_attempts INTEGER NOT NULL DEFAULT 0, copy_next_attempt_at INTEGER NOT NULL DEFAULT 0, schedule_mode TEXT NOT NULL DEFAULT 'none'
    CHECK (schedule_mode IN ('none', 'pending', 'server', 'device')));

INSERT INTO outbox_new (id, account_id, raw, envelope_from, envelope_to, message_id_header, to_list, cc_list, bcc_list, subject, body, in_reply_to, references_list, state, attempts, next_attempt_at, not_before, last_error, rejected, created_at, sent_at, sent_copy, copy_attempts, copy_next_attempt_at, schedule_mode)
SELECT id, account_id, raw, envelope_from, envelope_to, message_id_header, to_list, cc_list, bcc_list, subject, body, in_reply_to, references_list, state, attempts, next_attempt_at, not_before, last_error, rejected, created_at, sent_at, sent_copy, copy_attempts, copy_next_attempt_at, schedule_mode FROM outbox;

DROP TABLE outbox;

ALTER TABLE outbox_new RENAME TO outbox;

CREATE INDEX idx_outbox_account_state ON outbox (account_id, state, next_attempt_at);

-- rules
CREATE TABLE rules_new (
    id              INTEGER PRIMARY KEY AUTOINCREMENT,
    account_id      INTEGER REFERENCES accounts(id) ON DELETE CASCADE,  -- NULL: every account
    name            TEXT NOT NULL,
    position        INTEGER NOT NULL,
    enabled         INTEGER NOT NULL DEFAULT 1 CHECK (enabled IN (0, 1)),
    match_all       INTEGER NOT NULL DEFAULT 1 CHECK (match_all IN (0, 1)),
    stop_processing INTEGER NOT NULL DEFAULT 0 CHECK (stop_processing IN (0, 1))
, missing_folder TEXT);

INSERT INTO rules_new (id, account_id, name, position, enabled, match_all, stop_processing, missing_folder)
SELECT id, account_id, name, position, enabled, match_all, stop_processing, missing_folder FROM rules;

DROP TABLE rules;

ALTER TABLE rules_new RENAME TO rules;

-- pending_ops
CREATE TABLE pending_ops_new (
    id              INTEGER PRIMARY KEY AUTOINCREMENT,
    account_id      INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    kind            TEXT NOT NULL CHECK (kind IN
                        ('mark_read', 'mark_unread', 'flag', 'unflag', 'move', 'expunge')),
    folder_id       INTEGER NOT NULL REFERENCES folders(id) ON DELETE CASCADE,
    dest_folder_id  INTEGER REFERENCES folders(id) ON DELETE CASCADE,
    step            INTEGER NOT NULL DEFAULT 0,
    attempts        INTEGER NOT NULL DEFAULT 0,
    next_attempt_at INTEGER NOT NULL,
    created_at      INTEGER NOT NULL,
    -- An error code such as 'network', never server text.
    last_error      TEXT
);

INSERT INTO pending_ops_new (id, account_id, kind, folder_id, dest_folder_id, step, attempts, next_attempt_at, created_at, last_error)
SELECT id, account_id, kind, folder_id, dest_folder_id, step, attempts, next_attempt_at, created_at, last_error FROM pending_ops;

DROP TABLE pending_ops;

ALTER TABLE pending_ops_new RENAME TO pending_ops;

CREATE INDEX idx_pending_ops_account ON pending_ops (account_id, id);

-- The triggers on messages, as they were (see above).

CREATE TRIGGER correspondents_received AFTER INSERT ON messages
WHEN NEW.from_addr IS NOT NULL AND trim(NEW.from_addr) <> ''
    AND instr(NEW.from_addr, '@') > 0
    AND COALESCE((SELECT role FROM folders WHERE id = NEW.folder_id), '')
        NOT IN ('sent', 'drafts', 'trash', 'spam', 'all')
    AND lower(NEW.from_addr) NOT LIKE '%noreply%'
    AND lower(NEW.from_addr) NOT LIKE '%no-reply%'
    AND lower(NEW.from_addr) NOT LIKE '%no!_reply%' ESCAPE '!'
    AND lower(NEW.from_addr) NOT LIKE '%donotreply%'
    AND lower(NEW.from_addr) NOT LIKE '%do-not-reply%'
    AND lower(NEW.from_addr) NOT LIKE 'mailer-daemon@%'
BEGIN
    INSERT INTO correspondents (account_id, email, name, received_from_count, last_seen_at)
    VALUES (
        (SELECT account_id FROM folders WHERE id = NEW.folder_id),
        lower(trim(NEW.from_addr)),
        COALESCE(trim(NEW.from_name), ''),
        1,
        NEW.date
    )
    ON CONFLICT (account_id, email) DO UPDATE SET
        received_from_count = received_from_count + 1,
        last_seen_at = max(last_seen_at, excluded.last_seen_at),
        name = CASE WHEN excluded.name <> '' THEN excluded.name ELSE name END;
END;

CREATE TRIGGER correspondents_received_gone AFTER DELETE ON messages
WHEN OLD.from_addr IS NOT NULL
BEGIN
    UPDATE correspondents SET received_from_count = max(received_from_count - 1, 0)
    WHERE email = lower(trim(OLD.from_addr))
        AND account_id = (SELECT account_id FROM folders WHERE id = OLD.folder_id)
        AND COALESCE((SELECT role FROM folders WHERE id = OLD.folder_id), '')
            NOT IN ('sent', 'drafts', 'trash', 'spam', 'all');
END;

CREATE TRIGGER messages_fts_delete AFTER DELETE ON messages BEGIN
    DELETE FROM messages_fts WHERE rowid = old.id;
END;

CREATE TRIGGER messages_fts_insert AFTER INSERT ON messages BEGIN
    INSERT INTO messages_fts (rowid, subject, from_text, to_text, body_text)
    VALUES (new.id, new.subject,
            coalesce(new.from_name, '') || ' ' || coalesce(new.from_addr, ''),
            new.to_json || ' ' || new.cc_json, '');
END;

CREATE TRIGGER messages_fts_update AFTER UPDATE OF subject, from_name, from_addr, to_json, cc_json
    ON messages BEGIN
    UPDATE messages_fts SET
        subject = new.subject,
        from_text = coalesce(new.from_name, '') || ' ' || coalesce(new.from_addr, ''),
        to_text = new.to_json || ' ' || new.cc_json
    WHERE rowid = new.id;
END;

-- The copies seeded each counter with the highest id left. An id deleted
-- before this upgrade isn't recorded anywhere, so each counter starts 1000
-- past it instead, as 0026 does for accounts: a margin for ids deleted
-- before 0027, a guarantee after it. A new install (the runner started at
-- user_version 0, temp.migrate_start) starts each at 1; any other database
-- gets the margin, even for a table emptied before the upgrade (#658 review).
DELETE FROM sqlite_sequence WHERE name IN ('messages', 'messages_new', 'folders', 'folders_new', 'threads', 'threads_new', 'drafts', 'drafts_new', 'outbox', 'outbox_new', 'rules', 'rules_new', 'pending_ops', 'pending_ops_new');
INSERT INTO sqlite_sequence (name, seq) SELECT 'messages', coalesce(max(id), 0) + 1000 FROM messages
    HAVING count(*) > 0 OR (SELECT user_version FROM temp.migrate_start) > 0;
INSERT INTO sqlite_sequence (name, seq) SELECT 'folders', coalesce(max(id), 0) + 1000 FROM folders
    HAVING count(*) > 0 OR (SELECT user_version FROM temp.migrate_start) > 0;
INSERT INTO sqlite_sequence (name, seq) SELECT 'threads', coalesce(max(id), 0) + 1000 FROM threads
    HAVING count(*) > 0 OR (SELECT user_version FROM temp.migrate_start) > 0;
INSERT INTO sqlite_sequence (name, seq) SELECT 'drafts', coalesce(max(id), 0) + 1000 FROM drafts
    HAVING count(*) > 0 OR (SELECT user_version FROM temp.migrate_start) > 0;
INSERT INTO sqlite_sequence (name, seq) SELECT 'outbox', coalesce(max(id), 0) + 1000 FROM outbox
    HAVING count(*) > 0 OR (SELECT user_version FROM temp.migrate_start) > 0;
INSERT INTO sqlite_sequence (name, seq) SELECT 'rules', coalesce(max(id), 0) + 1000 FROM rules
    HAVING count(*) > 0 OR (SELECT user_version FROM temp.migrate_start) > 0;
INSERT INTO sqlite_sequence (name, seq) SELECT 'pending_ops', coalesce(max(id), 0) + 1000 FROM pending_ops
    HAVING count(*) > 0 OR (SELECT user_version FROM temp.migrate_start) > 0;

-- Accounts too, when 0026 left no counter: it seeded one only with accounts
-- left, so an upgrade whose accounts were all removed before 0026 would hand
-- id 1 out again. 0026 has shipped and never runs again, so the fix is here
-- (#658 review). A counter 0026 seeded, or one AUTOINCREMENT kept since, stays.
INSERT INTO sqlite_sequence (name, seq) SELECT 'accounts', coalesce(max(id), 0) + 1000 FROM accounts
    HAVING (SELECT user_version FROM temp.migrate_start) > 0
       AND NOT EXISTS (SELECT 1 FROM sqlite_sequence WHERE name = 'accounts');
