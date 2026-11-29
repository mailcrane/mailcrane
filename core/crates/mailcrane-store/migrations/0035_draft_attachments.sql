-- Drafts and Undo send keep every compose field (#975). Before this, a draft
-- saved or brought back by Undo send lost its attachments and its formatting.
-- `rich_json`: the formatting (mailcrane-core writes and reads it), NULL for
-- plain text. `forward_of`: a forward's original message, whose attachments go
-- along when it's sent; a plain id, since the original may be gone by then.
ALTER TABLE drafts ADD COLUMN rich_json TEXT;
ALTER TABLE drafts ADD COLUMN forward_of INTEGER;
-- The outbox keeps the attachments inside `raw`, the built message.
ALTER TABLE outbox ADD COLUMN rich_json TEXT;
-- A draft's attachments, in order. They go with the draft (`ON DELETE
-- CASCADE`): when it's sent, discarded or deleted. At most 35 MiB per draft,
-- the most a message may carry (checked on save).
CREATE TABLE draft_attachments (
    draft_id  INTEGER NOT NULL REFERENCES drafts(id) ON DELETE CASCADE,
    position  INTEGER NOT NULL,
    filename  TEXT NOT NULL,
    mime_type TEXT NOT NULL,
    bytes     BLOB NOT NULL,
    PRIMARY KEY (draft_id, position)
);
