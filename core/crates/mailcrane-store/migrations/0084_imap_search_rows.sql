-- Schema v84: IMAP rows a server search stored (#3116).
--
-- Loading older mail in an IMAP folder pages below the oldest UID it has
-- loaded. A server search stores old matches at any UID, which would move
-- that floor down past mail never loaded, and the mail between would never
-- show. Its rows are listed here and left out of the floor, until a sync or a
-- load of older mail stores the same message in its own turn, which takes it
-- off the list. The JMAP twin is jmap_search_rows (schema v66, #1572).
CREATE TABLE imap_search_rows (
    message_id INTEGER PRIMARY KEY REFERENCES messages(id) ON DELETE CASCADE
);
