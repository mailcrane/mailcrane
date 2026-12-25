-- Schema v78: a deleted draft's leftover keeps the digests of its rewritten
-- copies (#2823).
--
-- 0075 gave a draft's upload floor `upload_field_hashes`, the digests of the
-- decoded fields of what each try sent, so a server that rewrites a stored
-- draft doesn't get its copy kept as a conflict draft. The leftover a deleted
-- draft leaves (0065) stored only `hashes`, so an undone send restored a floor
-- without them, and the rewritten copy came back as a conflict draft. Same
-- format as upload_field_hashes: 32 bytes per try, newest last. Rows already
-- there get none, which is what they had.
ALTER TABLE draft_upload_leftovers ADD COLUMN field_hashes BLOB NOT NULL DEFAULT x'';

DROP TRIGGER IF EXISTS drafts_upload_leftover;
CREATE TRIGGER drafts_upload_leftover AFTER DELETE ON drafts
WHEN OLD.upload_folder_id IS NOT NULL AND OLD.upload_uidvalidity IS NOT NULL
    AND OLD.upload_first_uidnext IS NOT NULL
    AND EXISTS (SELECT 1 FROM accounts WHERE id = OLD.account_id)
    AND EXISTS (SELECT 1 FROM folders WHERE id = OLD.upload_folder_id)
BEGIN
    INSERT INTO draft_upload_leftovers
        (account_id, folder_id, uidvalidity, first_uidnext, message_id_header, hashes,
         field_hashes)
    VALUES (OLD.account_id, OLD.upload_folder_id, OLD.upload_uidvalidity,
            OLD.upload_first_uidnext, OLD.message_id_header,
            coalesce(OLD.upload_hashes, x''), coalesce(OLD.upload_field_hashes, x''));
END;
