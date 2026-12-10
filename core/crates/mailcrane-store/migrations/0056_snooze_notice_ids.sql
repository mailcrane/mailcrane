-- migrate: foreign_keys off
-- Schema v56: a "back from snooze" notice id is never handed out again
-- (#1474; docs/decisions/0013-account-ids-never-reused.md).
--
-- The app posts each notice under its id (SnoozeNotifier.notificationId),
-- so the id leaves the database. With a plain INTEGER PRIMARY KEY a new
-- notice got max(id) + 1, which is 1 again once every earlier notice was
-- acknowledged and deleted, and the next wake's notification replaced one
-- still unread in the shade. AUTOINCREMENT never hands an id out again.
-- The app masks the id to 30 bits; reaching that takes about 10^9 notices
-- on one install, so nothing handles it.
--
-- Rebuilt by SQLite's procedure (lang_altertable.html#otheralter) as 0027
-- does: foreign keys off (the first line), and the runner checks that no
-- foreign key is broken before it commits. Every row keeps its id. The
-- columns are 0044's with 0045's destination_folder_id.
CREATE TABLE snooze_notices_new (
    id                INTEGER PRIMARY KEY AUTOINCREMENT,
    account_id        INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    message_id_header TEXT NOT NULL,
    local_message_id  INTEGER,
    subject           TEXT NOT NULL DEFAULT '',
    sender            TEXT NOT NULL DEFAULT '',
    woken_at          INTEGER NOT NULL,
    deliveries        INTEGER NOT NULL DEFAULT 0,
    destination_folder_id INTEGER
);
INSERT INTO snooze_notices_new (id, account_id, message_id_header, local_message_id, subject,
    sender, woken_at, deliveries, destination_folder_id)
    SELECT id, account_id, message_id_header, local_message_id, subject, sender, woken_at,
        deliveries, destination_folder_id FROM snooze_notices;
DROP TABLE snooze_notices;
ALTER TABLE snooze_notices_new RENAME TO snooze_notices;
CREATE INDEX idx_snooze_notices_woken ON snooze_notices (woken_at);

-- Ids from before were small: they restarted at 1 whenever the table
-- emptied. Starting the counter at 1000 or above keeps the first new ids
-- clear of notifications still in the shade at upgrade time.
-- sqlite_sequence has no unique name, so the row is replaced by hand.
DELETE FROM sqlite_sequence WHERE name = 'snooze_notices';
INSERT INTO sqlite_sequence (name, seq)
    SELECT 'snooze_notices', max(1000, coalesce(max(id), 0)) FROM snooze_notices;
