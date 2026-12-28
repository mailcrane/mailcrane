-- Schema v90: destination copies kept from other moves after their own move ends (#3167).
--
-- A row says: in folder dest_folder_id at uidvalidity, the message with this UID is the copy
-- a queued move made (COPYUID, RFC 4315 §3) or found (0089's copied_uid), so no other move
-- into that folder takes it for its own. Unlike copied_uid it stays when the move finishes,
-- so a twin (same Message-ID and size) queued later, or from another folder, can't take it.
-- UIDs are never reused within one UIDVALIDITY (RFC 9051 §2.3.1.1), so a row naming a copy
-- since expunged blocks nothing.
--
-- Released: the rows of a folder at an older uidvalidity when a move sees a new one, and
-- every row of a folder once no queued move into it is left (the trigger), since any later
-- move records its floor (0064) above these copies. A move refused or dropped keeps its rows
-- until then: its copies stay in the folder, and a twin taking one would lose a message.
-- The folder's removal takes its rows with it. A later migration that rebuilds pending_ops
-- drops this trigger with the old table and must create it again.
CREATE TABLE copy_claims (
    dest_folder_id INTEGER NOT NULL REFERENCES folders(id) ON DELETE CASCADE,
    uidvalidity INTEGER NOT NULL,
    uid INTEGER NOT NULL,
    PRIMARY KEY (dest_folder_id, uidvalidity, uid)
) WITHOUT ROWID;

INSERT OR IGNORE INTO copy_claims (dest_folder_id, uidvalidity, uid)
SELECT o.dest_folder_id, o.target_uidvalidity, pm.copied_uid
FROM pending_op_messages pm JOIN pending_ops o ON o.id = pm.op_id
WHERE o.dest_folder_id IS NOT NULL AND o.target_uidvalidity IS NOT NULL
  AND pm.copied_uid IS NOT NULL;

CREATE TRIGGER copy_claims_release AFTER DELETE ON pending_ops
WHEN OLD.dest_folder_id IS NOT NULL
  AND NOT EXISTS (SELECT 1 FROM pending_ops WHERE dest_folder_id = OLD.dest_folder_id)
BEGIN
    DELETE FROM copy_claims WHERE dest_folder_id = OLD.dest_folder_id;
END;
