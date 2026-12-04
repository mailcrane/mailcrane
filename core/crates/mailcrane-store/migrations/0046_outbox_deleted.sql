-- Schema v46: Undo for Outbox Delete (#1364).
--
-- Delete moves the message here, every column and its id unchanged, in one
-- transaction, and Undo moves it back. A row here is in no outbox query, so
-- no send path (the sender's pass, the network coming back, Send now, Retry)
-- can send a message the user deleted. Rows are purged once their Undo
-- window has passed (`deleted_at`, Unix seconds).
--
-- No CHECKs: a row only ever comes from the outbox, and goes back through
-- the outbox's own.
CREATE TABLE outbox_deleted (
    id                     INTEGER PRIMARY KEY,
    account_id             INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    raw                    BLOB NOT NULL,
    envelope_from          TEXT NOT NULL,
    envelope_to            TEXT NOT NULL,
    message_id_header      TEXT NOT NULL,
    to_list                TEXT NOT NULL,
    cc_list                TEXT NOT NULL,
    bcc_list               TEXT NOT NULL,
    subject                TEXT NOT NULL,
    body                   TEXT NOT NULL,
    in_reply_to            TEXT,
    references_list        TEXT NOT NULL,
    state                  TEXT NOT NULL,
    attempts               INTEGER NOT NULL,
    next_attempt_at        INTEGER NOT NULL,
    not_before             INTEGER NOT NULL,
    last_error             TEXT,
    rejected               TEXT NOT NULL,
    created_at             INTEGER NOT NULL,
    sent_at                INTEGER,
    sent_copy              TEXT NOT NULL,
    copy_attempts          INTEGER NOT NULL,
    copy_next_attempt_at   INTEGER NOT NULL,
    schedule_mode          TEXT NOT NULL,
    priority               TEXT NOT NULL,
    rich_json              TEXT,
    draft_message_id       TEXT,
    draft_server_folder_id INTEGER,
    draft_server_uid       INTEGER,
    deleted_at             INTEGER NOT NULL
);
CREATE INDEX idx_outbox_deleted_at ON outbox_deleted (deleted_at);

-- An invite reply (#263) held after Delete keeps its answer: the move out of
-- the outbox isn't a delete for it. Only a row that didn't go to
-- `outbox_deleted` takes the answer back, as before.
DROP TRIGGER outbox_invite_reply_deleted;
CREATE TRIGGER outbox_invite_reply_deleted AFTER DELETE ON outbox
WHEN NOT EXISTS (SELECT 1 FROM outbox_deleted WHERE id = old.id)
BEGIN
    UPDATE invite_replies
    SET sequence = prev_sequence, partstat = prev_partstat, replied_at = prev_replied_at,
        state = 'sent', outbox_id = NULL,
        prev_sequence = NULL, prev_partstat = NULL, prev_replied_at = NULL
    WHERE outbox_id = old.id AND state <> 'sent' AND prev_sequence IS NOT NULL;
    DELETE FROM invite_replies WHERE outbox_id = old.id AND state <> 'sent';
END;

-- A held reply purged once its Undo window passed is taken back then, as a
-- delete from the outbox was; one Undo moved back to the outbox is not.
CREATE TRIGGER outbox_deleted_invite_reply_purged AFTER DELETE ON outbox_deleted
WHEN NOT EXISTS (SELECT 1 FROM outbox WHERE id = old.id)
BEGIN
    UPDATE invite_replies
    SET sequence = prev_sequence, partstat = prev_partstat, replied_at = prev_replied_at,
        state = 'sent', outbox_id = NULL,
        prev_sequence = NULL, prev_partstat = NULL, prev_replied_at = NULL
    WHERE outbox_id = old.id AND state <> 'sent' AND prev_sequence IS NOT NULL;
    DELETE FROM invite_replies WHERE outbox_id = old.id AND state <> 'sent';
END;
