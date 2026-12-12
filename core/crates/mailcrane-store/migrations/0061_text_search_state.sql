-- Schema v61: which messages' text search has seen (#2052). Background download
-- (prefetch) takes only recent, small messages, so the text of every other message was
-- never searched, with no sign of it. text_state says, per row:
--   0  text not searched (no body, no text part indexed yet)
--   1  indexed from the whole downloaded body
--   2  indexed from the text part only (the body itself is not downloaded)
--   3  tried, no text to index (no text part, over the cap, undecodable)
-- The state lives on messages: FTS5 can't add a column (see 0054), and messages_fts is not
-- rebuilt. A row whose body was downloaded had its text indexed with it, so it starts at 1;
-- every other row starts at 0.
ALTER TABLE messages ADD COLUMN text_state INTEGER NOT NULL DEFAULT 0 CHECK (text_state IN (0, 1, 2, 3));
UPDATE messages SET text_state = 1 WHERE body_state = 'fetched';

-- For the count of unsearched messages and the candidates of the job that indexes them.
CREATE INDEX idx_messages_text_state ON messages (folder_id, text_state);
