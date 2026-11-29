-- Whether a queued colour clear's message had the colour kept on this
-- device, and its Message-ID (#999): a set that cancels the clear, an
-- Undo, or a refusal puts that copy back, and only that copy, on every
-- copy of the message, even one whose row is gone.
ALTER TABLE pending_op_messages ADD COLUMN kept_here INTEGER NOT NULL DEFAULT 0
    CHECK (kept_here IN (0, 1));
ALTER TABLE pending_op_messages ADD COLUMN kept_header TEXT;
