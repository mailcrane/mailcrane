-- Schema v52: the downloaded body of a message whose move has completed (#1457). Completing a
-- move deletes the hidden source row, and its body, attachment list and search text go with it;
-- the destination's own row only arrives with that folder's next sync. The row stashed here
-- carries them across: the sync that stores a row in `dest_folder_id` with the same Message-ID,
-- size and internal date adopts it and deletes it. A stash row not adopted within 7 days is
-- pruned. It goes with its account or its destination folder.
CREATE TABLE moved_bodies (
    id                INTEGER PRIMARY KEY,
    account_id        INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    dest_folder_id    INTEGER NOT NULL REFERENCES folders(id) ON DELETE CASCADE,
    message_id_header TEXT NOT NULL,
    size              INTEGER NOT NULL,
    internal_date     INTEGER NOT NULL,
    raw               BLOB NOT NULL,
    fetched_at        INTEGER NOT NULL,
    snippet           TEXT NOT NULL,
    has_attachments   INTEGER NOT NULL CHECK (has_attachments IN (0, 1)),
    body_text         TEXT NOT NULL,
    -- The attachment list, as a JSON array of objects with the `attachments` columns.
    attachments_json  TEXT NOT NULL,
    stashed_at        INTEGER NOT NULL
);

CREATE INDEX idx_moved_bodies_dest ON moved_bodies (dest_folder_id, message_id_header);
