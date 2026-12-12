-- Schema v60: read receipts (#264, RFC 8098).
--
-- accounts.read_receipts: whether the app offers to send a receipt when a
-- message asks for one ('ask'), or never does ('never'). Every account before
-- this asks, as a new one does.
ALTER TABLE accounts ADD COLUMN read_receipts TEXT NOT NULL DEFAULT 'ask'
    CHECK (read_receipts IN ('ask', 'never'));

-- Compose's "Request read receipt" (RFC 8098 §2.1 Disposition-Notification-To),
-- kept with the draft and the outbox message so Undo and Edit bring it back.
ALTER TABLE drafts ADD COLUMN request_read_receipt INTEGER NOT NULL DEFAULT 0
    CHECK (request_read_receipt IN (0, 1));
ALTER TABLE outbox ADD COLUMN request_read_receipt INTEGER NOT NULL DEFAULT 0
    CHECK (request_read_receipt IN (0, 1));

-- An outbox message that is a read receipt the user sent (RFC 8098 §3): it has
-- no draft to go back to (no Undo, no Edit) and no copy in Sent.
ALTER TABLE outbox ADD COLUMN receipt INTEGER NOT NULL DEFAULT 0
    CHECK (receipt IN (0, 1));

-- outbox_deleted holds every column of outbox (#1364).
ALTER TABLE outbox_deleted ADD COLUMN request_read_receipt INTEGER NOT NULL DEFAULT 0
    CHECK (request_read_receipt IN (0, 1));
ALTER TABLE outbox_deleted ADD COLUMN receipt INTEGER NOT NULL DEFAULT 0
    CHECK (receipt IN (0, 1));
