-- Schema v76: a byte budget for the search text of an account (#2124).
--
-- Since #2071 the text of every message is indexed without a total limit.
-- text_bytes is the UTF-8 length of the row's messages_fts.body_text, so the
-- account's total is a sum over rows (no running counter that could drift);
-- text_dropped says the text of this message was left out or dropped because
-- the account was over its budget (then body_text is empty). A flag, not a
-- fifth text_state value: SQLite cannot change a CHECK without rebuilding
-- messages, with its triggers and foreign keys. A dropped row with no body
-- downloaded has text_state 3 (no job retries it); one with a downloaded body
-- keeps text_state 1.
ALTER TABLE messages ADD COLUMN text_bytes INTEGER NOT NULL DEFAULT 0;
ALTER TABLE messages ADD COLUMN text_dropped INTEGER NOT NULL DEFAULT 0 CHECK (text_dropped IN (0, 1));
UPDATE messages SET text_bytes = coalesce(
    (SELECT length(CAST(body_text AS BLOB)) FROM messages_fts WHERE rowid = messages.id), 0);

-- For the account's sum and for "the oldest indexed".
CREATE INDEX idx_messages_text_bytes ON messages (folder_id, internal_date) WHERE text_bytes > 0;
