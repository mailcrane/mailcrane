-- Schema v66: JMAP rows a server search stored (#1572 review).
--
-- Loading older mail in a JMAP folder asks Email/query from the folder's row
-- count (RFC 8620 §5.5 position). A server search stores old matches out of
-- that order, which would shift the position past mail never loaded. Its rows
-- are listed here and left out of that count, until a sync or a load of older
-- mail stores the same email in its own turn, which takes it off the list.
CREATE TABLE jmap_search_rows (
    message_id INTEGER PRIMARY KEY REFERENCES messages(id) ON DELETE CASCADE
);
