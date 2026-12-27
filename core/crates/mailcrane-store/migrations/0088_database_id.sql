-- Schema v88: a name for this database for the secrets kept outside it (#437).
--
-- The platform's secure storage is one per app, and account ids start at 1 in
-- every database, so a secret is stored under the database's id as well as
-- the account's: `db/{database_id}/account/{id}/...`.
--
-- database_id: 128 random bits as lower-case hex, made once here. Not the
-- file's path, which a move or a restore changes: that would lose every
-- secret.
--
-- legacy_keys: 1 when the database had accounts as it reached this
-- schema, so its secrets may still be stored under the older keys
-- (`account/{id}/...`) and are moved on first read. A database made after
-- the change has none, and never takes them.
CREATE TABLE meta (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    database_id TEXT NOT NULL,
    legacy_keys INTEGER NOT NULL CHECK (legacy_keys IN (0, 1))
);

INSERT INTO meta (id, database_id, legacy_keys)
VALUES (1, lower(hex(randomblob(16))), EXISTS (SELECT 1 FROM accounts));
