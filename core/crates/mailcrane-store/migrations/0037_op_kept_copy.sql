-- Whether a queued colour clear's message had the colour kept on this
-- device, and its Message-ID (#999): a set that cancels the clear, an
-- Undo, or a refusal puts that copy back, and only that copy, on every
-- copy of the message, even one whose row is gone.
ALTER TABLE pending_op_messages ADD COLUMN kept_here INTEGER NOT NULL DEFAULT 0
    CHECK (kept_here IN (0, 1));
ALTER TABLE pending_op_messages ADD COLUMN kept_header TEXT;

-- Clears already queued at the upgrade keep what the app before this did for
-- them (#1027 review): on an account whose server keeps colours on this device
-- (it has a local_colour_notice row), a cancel, an Undo or a refusal put the
-- kept copy back. Recorded as kept here, by the message's Message-ID.
UPDATE pending_op_messages
SET kept_here = 1,
    kept_header = (SELECT nullif(m.message_id_header, '') FROM messages m
                   WHERE m.id = pending_op_messages.message_id)
WHERE op_id IN (SELECT o.id FROM pending_ops o
                JOIN local_colour_notice n ON n.account_id = o.account_id
                WHERE o.kind = 'keyword_remove');
