-- The Message-ID of the draft a message was sent from, for undo send
-- (#1042): Undo restores that same draft, so its next upload replaces the
-- draft's server copy instead of adding a second one. NULL for a message
-- sent without a saved draft, and for those queued before this.
ALTER TABLE outbox ADD COLUMN draft_message_id TEXT;
