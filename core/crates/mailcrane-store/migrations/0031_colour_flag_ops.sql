-- migrate: foreign_keys off
-- Schema v31: a queued action can add or remove one keyword (#262), for
-- colour flags (Thunderbird's $label1 to $label5, docs/decisions, #262's
-- ADR). pending_ops.kind's CHECK gains 'keyword_add' and 'keyword_remove',
-- and the new keyword column names the keyword: set for those two kinds,
-- NULL for every other.
--
-- Rebuilt by SQLite's procedure (lang_altertable.html#otheralter), as 0027
-- does: foreign keys off (the first line), every row keeps its id (so
-- pending_op_messages still points at it), and the runner checks that no
-- foreign key is broken before it commits. The CREATE statement is 0027's
-- with only the two kinds, the column and its CHECK added; the index is
-- 0027's. AUTOINCREMENT's counter is carried over as it was, so an id handed
-- out before the upgrade is never handed out again.
CREATE TEMP TABLE pending_ops_seq AS
    SELECT seq FROM sqlite_sequence WHERE name = 'pending_ops';

CREATE TABLE pending_ops_new (
    id              INTEGER PRIMARY KEY AUTOINCREMENT,
    account_id      INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    kind            TEXT NOT NULL CHECK (kind IN
                        ('mark_read', 'mark_unread', 'flag', 'unflag', 'move', 'expunge',
                         'keyword_add', 'keyword_remove')),
    folder_id       INTEGER NOT NULL REFERENCES folders(id) ON DELETE CASCADE,
    dest_folder_id  INTEGER REFERENCES folders(id) ON DELETE CASCADE,
    step            INTEGER NOT NULL DEFAULT 0,
    attempts        INTEGER NOT NULL DEFAULT 0,
    next_attempt_at INTEGER NOT NULL,
    created_at      INTEGER NOT NULL,
    -- An error code such as 'network', never server text.
    last_error      TEXT,
    -- The keyword a 'keyword_add' or 'keyword_remove' sets or clears.
    keyword         TEXT,
    CHECK ((kind IN ('keyword_add', 'keyword_remove')) = (keyword IS NOT NULL))
);

INSERT INTO pending_ops_new (id, account_id, kind, folder_id, dest_folder_id, step, attempts, next_attempt_at, created_at, last_error)
SELECT id, account_id, kind, folder_id, dest_folder_id, step, attempts, next_attempt_at, created_at, last_error FROM pending_ops;

DROP TABLE pending_ops;

ALTER TABLE pending_ops_new RENAME TO pending_ops;

CREATE INDEX idx_pending_ops_account ON pending_ops (account_id, id);

DELETE FROM sqlite_sequence WHERE name IN ('pending_ops', 'pending_ops_new');
INSERT INTO sqlite_sequence (name, seq) SELECT 'pending_ops', seq FROM temp.pending_ops_seq;
DROP TABLE temp.pending_ops_seq;
