-- Schema v32: colour flags a server can't store (#262 part A2). A folder
-- whose PERMANENTFLAGS lacks \* (RFC 9051 §7.1) keeps no new keyword, so
-- a colour set there is kept on this device only, in local_keywords_json
-- (a JSON array of $label1-$label5, as keywords_json). Sync never writes it:
-- keywords_json is the server's, this column is ours. It goes with its row.
ALTER TABLE messages ADD COLUMN local_keywords_json TEXT NOT NULL DEFAULT '[]';

-- Accounts already told that their server keeps colour flags on this device
-- only: the notice shows once per account.
CREATE TABLE local_colour_noted (
    account_id INTEGER PRIMARY KEY REFERENCES accounts(id) ON DELETE CASCADE
);
