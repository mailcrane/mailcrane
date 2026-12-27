-- What a deleted message was (#2940): a conversation screen keeps the
-- messages it shows by id, and by their copies (same Message-ID, date and
-- size). When a shown message moves to another folder its row is deleted and
-- a new row stored, so the kept id finds no row to take those from; this
-- table remembers them for a day. Rows go with their folder, so removing a
-- folder or an account leaves none behind.
CREATE TABLE gone_copies (
    id                INTEGER PRIMARY KEY, -- the deleted message's id (never reused)
    folder_id         INTEGER NOT NULL REFERENCES folders(id) ON DELETE CASCADE,
    message_id_header TEXT NOT NULL,
    date              INTEGER NOT NULL,
    size              INTEGER NOT NULL,
    gone_at           INTEGER NOT NULL
);
CREATE INDEX idx_gone_copies_folder ON gone_copies (folder_id);
CREATE INDEX idx_gone_copies_gone_at ON gone_copies (gone_at);

-- Only a message with a Message-ID has copies to match, and only one whose
-- folder still exists (a folder or account removal deletes the folder first).
CREATE TRIGGER gone_copies_remember AFTER DELETE ON messages
WHEN OLD.message_id_header IS NOT NULL
 AND EXISTS (SELECT 1 FROM folders WHERE id = OLD.folder_id)
BEGIN
    DELETE FROM gone_copies WHERE gone_at < CAST(strftime('%s', 'now') AS INTEGER) - 86400;
    INSERT OR REPLACE INTO gone_copies (id, folder_id, message_id_header, date, size, gone_at)
    VALUES (OLD.id, OLD.folder_id, OLD.message_id_header, OLD.date, OLD.size,
            CAST(strftime('%s', 'now') AS INTEGER));
END;
