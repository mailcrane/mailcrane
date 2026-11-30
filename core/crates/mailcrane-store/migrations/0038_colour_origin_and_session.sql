-- Whether a queued colour clear's keyword was in the server mirror
-- (messages.keywords_json) when it was cleared (#1053): an Undo, a refusal or
-- a set that cancels the clear puts it back there only if it was there, so a
-- colour that lived only on this device never claims the server has it.
-- Clears queued before this keep what the app did for them: they restore the
-- mirror (1).
ALTER TABLE pending_op_messages ADD COLUMN in_mirror INTEGER NOT NULL DEFAULT 1 CHECK (in_mirror IN (0, 1));

-- The connection that wrote a colour kept on this device (#1023): a sync on a
-- later connection that still reads the keyword from the server proves it was
-- stored for good (RFC 9051 §7.1), and drops the device copy. NULL, for copies
-- kept before this, counts as a different connection.
ALTER TABLE local_colours ADD COLUMN kept_session INTEGER;
ALTER TABLE messages ADD COLUMN local_kept_session INTEGER;
