-- Schema v90: messages whose headers couldn't be read (#3214).
--
-- headers_owed: a UID of an IMAP folder that a completed header FETCH didn't give a row for (an
-- envelope or header block the parser skipped, a response with missing fields, or a UID the
-- server left out). The folder's UIDNEXT still moves on, so without this the message would come
-- back only while it is among the newest. Each later sync reads the owed UIDs again, at most a
-- few per sync; `attempts` counts the completed reads that gave no row. At the last attempt a
-- placeholder row takes its place (`messages.unreadable`), and a UID the server no longer lists
-- is dropped. `by_search`: owed by a server search's matches, so the row it gets is a search row
-- too (#3116) and doesn't move the paging floor. `next_attempt_at` (unix seconds): not read again
-- before then, so syncs run back to back (IDLE, a refresh) can't use up every attempt within a
-- minute of a passing fault. Goes with the folder, and with its cache when UIDVALIDITY changes
-- (RFC 9051 §2.3.1.1).
CREATE TABLE headers_owed (
    folder_id       INTEGER NOT NULL REFERENCES folders(id) ON DELETE CASCADE,
    uid             INTEGER NOT NULL,
    attempts        INTEGER NOT NULL DEFAULT 1,
    by_search       INTEGER NOT NULL DEFAULT 0 CHECK (by_search IN (0, 1)),
    next_attempt_at INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (folder_id, uid)
) WITHOUT ROWID;

-- unreadable: a placeholder for a message whose headers couldn't be read after the last attempt:
-- no sender, subject or thread, only its UID and a date to sort by. No sync asks for its headers
-- again; a header read that stores the same folder and UID anyway writes over it and clears this.
ALTER TABLE messages ADD COLUMN unreadable INTEGER NOT NULL DEFAULT 0 CHECK (unreadable IN (0, 1));
