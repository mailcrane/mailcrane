-- Schema v88: which destination copy a move's message was found to have (#2995).
--
-- copied_uid: the UID, in the move's destination at its recorded target_uidvalidity (0064),
-- of the copy a replay found for this message by Message-ID and size after a COPY whose OK
-- was lost. A later pass checks that UID instead of searching again, and no other message
-- of a move into the same folder takes it for its own copy. NULL until found (every row
-- before this). Goes with the row when the action finishes or is dropped, and is cleared
-- when the destination's UIDVALIDITY changes (RFC 9051 §2.3.1.1).
ALTER TABLE pending_op_messages ADD COLUMN copied_uid INTEGER;
