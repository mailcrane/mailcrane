-- Schema v51: messages whose snippet is still the tags of an HTML document labelled text/plain
-- (#1246). Rows synced before #1244 kept such snippets (`<HTML> <BODY> ...`), and their search
-- text kept the tags too. The core drains this queue a batch at a time at the start of a sync,
-- re-deriving each row's snippet and search text, and deletes the row it repaired. A message
-- deleted meanwhile takes its queue row with it.
CREATE TABLE snippet_repairs (
    message_id INTEGER PRIMARY KEY REFERENCES messages(id) ON DELETE CASCADE
);

-- SQL LIKE is case-insensitive for ASCII. ltrim drops leading spaces only, as the snippet's
-- whitespace is already collapsed to single spaces.
INSERT INTO snippet_repairs (message_id)
SELECT id FROM messages
WHERE ltrim(snippet) LIKE '<html%'
   OR ltrim(snippet) LIKE '<body%'
   OR ltrim(snippet) LIKE '<!doctype%';
