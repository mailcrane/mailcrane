-- Schema v87: Compose's recipient checks (#3020). Preferences only.
--
-- own_domains: the account's own domains as a JSON array of lower-case
-- A-labels, for the "outside your domains" note. NULL until the user edits
-- the list: the default is then worked out from the account's address (its
-- domain, or none for a free-mail address), so no account's data changes here.
ALTER TABLE accounts ADD COLUMN own_domains TEXT;
-- Whether Compose notes recipients outside those domains.
ALTER TABLE accounts ADD COLUMN outside_note_enabled INTEGER NOT NULL DEFAULT 1 CHECK (outside_note_enabled IN (0, 1));
-- Reply all to this many people or more asks first; 0 never asks.
ALTER TABLE accounts ADD COLUMN reply_all_threshold INTEGER NOT NULL DEFAULT 10 CHECK (reply_all_threshold BETWEEN 0 AND 1000);
