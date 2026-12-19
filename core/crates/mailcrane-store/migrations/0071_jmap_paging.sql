-- Schema v71: where each JMAP folder's own paging reached (#2548).
--
-- Loading older mail went on from the folder's row count (RFC 8620 §5.5
-- position), and a row another client moved in was counted in it or not by
-- comparing its date with the oldest row the paging had stored, which is
-- gone once those rows leave. The paging now goes on from the last email it
-- reached (`anchor`, §5.5), and keeps the oldest `receivedAt` it reached,
-- which rows leaving don't raise. `at_end` is set once a page came back
-- short: the paging has seen the whole folder. A folder with no row here
-- (synced before this version) pages as before.
CREATE TABLE jmap_paging (
    folder_id INTEGER PRIMARY KEY REFERENCES folders(id) ON DELETE CASCADE,
    anchor TEXT,
    received_at INTEGER,
    at_end INTEGER NOT NULL DEFAULT 0
);
