-- Schema v32: colour flags a server can't store (#262 part A2). A folder
-- whose PERMANENTFLAGS lacks \* (RFC 9051 §7.1) keeps no new keyword, so a
-- colour set there is kept on this device only.
--
-- local_colours holds them per message, by its Message-ID within the
-- account, so a colour survives what replaces a row: a move or archive (the
-- destination's row comes from sync), a snooze (rows are deleted and
-- created again) and a folder reset (#913 review). keywords_json is the
-- same JSON array of keywords as messages.keywords_json.
CREATE TABLE local_colours (
    account_id        INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    message_id_header TEXT NOT NULL,
    keywords_json     TEXT NOT NULL DEFAULT '[]',
    PRIMARY KEY (account_id, message_id_header)
);

-- Each row's copy, read with the row's other columns. Sync never writes it:
-- keywords_json is the server's, this column is ours. A message without a
-- Message-ID keeps its colour on its row only.
ALTER TABLE messages ADD COLUMN local_keywords_json TEXT NOT NULL DEFAULT '[]';

-- A row that arrives for a message with kept colours (the destination of a
-- move, a snoozed message coming back, a folder filled again) gets them.
CREATE TRIGGER messages_local_colours AFTER INSERT ON messages
WHEN new.message_id_header IS NOT NULL
BEGIN
    UPDATE messages SET local_keywords_json = (
        SELECT lc.keywords_json FROM local_colours lc
        JOIN folders f ON f.account_id = lc.account_id
        WHERE f.id = new.folder_id AND lc.message_id_header = new.message_id_header
    )
    WHERE id = new.id AND EXISTS (
        SELECT 1 FROM local_colours lc
        JOIN folders f ON f.account_id = lc.account_id
        WHERE f.id = new.folder_id AND lc.message_id_header = new.message_id_header
    );
END;

-- The one-time notice that the account's server keeps colours on this
-- device only: 'pending' until the app has shown it ('shown'), so a
-- background replay with no screen to show it doesn't use it up (#913
-- review).
CREATE TABLE local_colour_notice (
    account_id INTEGER PRIMARY KEY REFERENCES accounts(id) ON DELETE CASCADE,
    state      TEXT NOT NULL CHECK (state IN ('pending', 'shown'))
);
