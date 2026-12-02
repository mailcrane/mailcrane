-- The Message-ID of the draft a message was sent from, for undo send
-- (#1042): Undo restores that same draft, so its next upload replaces the
-- draft's server copy instead of adding a second one. NULL for a message
-- sent without a saved draft, and for those queued before this.
ALTER TABLE outbox ADD COLUMN draft_message_id TEXT;
-- Where that draft's uploaded copy was (folder id and UID), if it had one:
-- the restored draft gets it back, so its next upload still tells our own
-- old copy from a version another device saved under the same Message-ID,
-- and keeps that version as a conflict draft instead of deleting it.
ALTER TABLE outbox ADD COLUMN draft_server_folder_id INTEGER;
ALTER TABLE outbox ADD COLUMN draft_server_uid INTEGER;
