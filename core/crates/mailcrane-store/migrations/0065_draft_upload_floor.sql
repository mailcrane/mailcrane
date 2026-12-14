-- Schema v65: where a draft's interrupted uploads began (#2205).
--
-- An APPEND whose OK is lost may still have stored the copy. Before each APPEND
-- the Drafts folder's UIDVALIDITY and UIDNEXT are written here, so the next try
-- knows a copy with the draft's Message-ID at or above that UID, and with the
-- content one of those tries sent, as this install's own: the same version's
-- copy is taken as the upload, an older one is deleted, and neither becomes a
-- conflict draft. Another client's copy never matches, so it stays a conflict.
--
-- upload_folder_id, upload_uidvalidity: the folder and its UIDVALIDITY then.
-- upload_first_uidnext: UIDNEXT before the first try since the last upload
--   that finished; every copy at or above it is ours.
-- upload_uidnext, upload_version: UIDNEXT before the newest try, and the draft
--   version it sent.
-- upload_hashes: the SHA-256 of each message those tries sent, 32 bytes each,
--   the newest last (at most 16).
-- All NULL when no upload is unfinished; set together, cleared together.
ALTER TABLE drafts ADD COLUMN upload_folder_id INTEGER;
ALTER TABLE drafts ADD COLUMN upload_uidvalidity INTEGER;
ALTER TABLE drafts ADD COLUMN upload_first_uidnext INTEGER;
ALTER TABLE drafts ADD COLUMN upload_uidnext INTEGER;
ALTER TABLE drafts ADD COLUMN upload_version INTEGER;
ALTER TABLE drafts ADD COLUMN upload_hashes BLOB;

-- A draft deleted with an upload unfinished (sent, discarded, retired with its
-- copy's delete, moved to another account) leaves its floor here, so the next
-- upload still removes the copies a lost OK left; nothing else knows them.
CREATE TABLE draft_upload_leftovers (
    id                INTEGER PRIMARY KEY AUTOINCREMENT,
    account_id        INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    folder_id         INTEGER NOT NULL REFERENCES folders(id) ON DELETE CASCADE,
    uidvalidity       INTEGER NOT NULL,
    first_uidnext     INTEGER NOT NULL,
    message_id_header TEXT NOT NULL,
    hashes            BLOB NOT NULL
);

-- Not while the account or the folder is itself being deleted.
CREATE TRIGGER drafts_upload_leftover AFTER DELETE ON drafts
WHEN OLD.upload_folder_id IS NOT NULL AND OLD.upload_uidvalidity IS NOT NULL
    AND OLD.upload_first_uidnext IS NOT NULL
    AND EXISTS (SELECT 1 FROM accounts WHERE id = OLD.account_id)
    AND EXISTS (SELECT 1 FROM folders WHERE id = OLD.upload_folder_id)
BEGIN
    INSERT INTO draft_upload_leftovers
        (account_id, folder_id, uidvalidity, first_uidnext, message_id_header, hashes)
    VALUES (OLD.account_id, OLD.upload_folder_id, OLD.upload_uidvalidity,
            OLD.upload_first_uidnext, OLD.message_id_header,
            coalesce(OLD.upload_hashes, x''));
END;
