-- What a deleted message was (#2940): a conversation screen keeps the
-- messages it shows by id, and by their copies (same Message-ID, date and
-- size). When a shown message moves to another folder its row is deleted and
-- a new row stored, so the kept id finds no row to take those from; this
-- table remembers them for a day, and at most the last 10000 of them: a
-- folder reset or a large expunge deletes every row of a folder, and its
-- oldest gone rows make way for the newest (#3119 review). Rows go with their
-- folder, so removing a folder or an account leaves none behind.
CREATE TABLE gone_copies (
    id                INTEGER PRIMARY KEY, -- the deleted message's id (never reused)
    folder_id         INTEGER NOT NULL REFERENCES folders(id) ON DELETE CASCADE,
    message_id_header TEXT NOT NULL,
    date              INTEGER NOT NULL,
    size              INTEGER NOT NULL,
    gone_at           INTEGER NOT NULL,
    seq               INTEGER NOT NULL -- order remembered, for the row cap
);
CREATE INDEX idx_gone_copies_folder ON gone_copies (folder_id);
CREATE INDEX idx_gone_copies_gone_at ON gone_copies (gone_at);
CREATE INDEX idx_gone_copies_seq ON gone_copies (seq);

-- Only a message with a Message-ID has copies to match, and only one whose
-- folder still exists (a folder or account removal deletes the folder first).
-- Each step is an index lookup (max(seq) reads the end of its index), so a
-- delete of 100k rows costs a constant amount more per row, not a scan.
CREATE TRIGGER gone_copies_remember AFTER DELETE ON messages
WHEN OLD.message_id_header IS NOT NULL
 AND EXISTS (SELECT 1 FROM folders WHERE id = OLD.folder_id)
BEGIN
    DELETE FROM gone_copies WHERE gone_at < CAST(strftime('%s', 'now') AS INTEGER) - 86400;
    INSERT OR REPLACE INTO gone_copies (id, folder_id, message_id_header, date, size, gone_at, seq)
    VALUES (OLD.id, OLD.folder_id, OLD.message_id_header, OLD.date, OLD.size,
            CAST(strftime('%s', 'now') AS INTEGER),
            IFNULL((SELECT max(seq) FROM gone_copies), 0) + 1);
    DELETE FROM gone_copies WHERE seq <= (SELECT max(seq) FROM gone_copies) - 10000;
END;
