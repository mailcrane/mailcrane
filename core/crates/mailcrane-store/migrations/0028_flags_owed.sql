-- Flag changes held back for a queued action, past the point where the sync
-- cursor may wait for them (#708). While an action is queued, a server flag
-- change on its message is held back and the folder's HIGHESTMODSEQ (or the
-- account's JMAP Email state) stays below it (#632, #659). After many syncs,
-- or a day, the cursor moves on, and the held messages are listed here: once
-- nothing is queued on one, the next sync re-reads its flags and removes it.
CREATE TABLE flags_owed (
    message_id INTEGER PRIMARY KEY REFERENCES messages(id) ON DELETE CASCADE
);

-- How long a sync cursor has waited for held-back changes: per folder
-- ("folder:<id>") or JMAP account ("jmap:<id>"). Removed when nothing is held.
CREATE TABLE held_syncs (
    scope TEXT PRIMARY KEY,
    count INTEGER NOT NULL,
    since INTEGER NOT NULL
);
