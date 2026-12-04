-- Schema v45: a snooze keeps its message's subject and sender (#1386).
--
-- Copied when the snooze is made (or learnt from another install's
-- keyword), while the message's row is known for sure. The server move
-- deletes that row, and the Snoozed folder's copy only comes back with its
-- next sync, so a "back from snooze" notice made from the row alone could
-- say "(no subject)". A wake copies these onto its notice; a snooze made
-- before this migration has '' and falls back to the Snoozed folder's row.
-- `sender` is the display name if it isn't blank, else the address.
ALTER TABLE snoozes ADD COLUMN subject TEXT NOT NULL DEFAULT '';
ALTER TABLE snoozes ADD COLUMN sender TEXT NOT NULL DEFAULT '';

-- A notice keeps the folder its wake moves the message to (#1368): only the
-- message's row there says it was read or deleted since it came back. A
-- copy elsewhere (a Gmail label, All Mail) can still carry the read flag it
-- had before the snooze. NULL (a notice made before this migration, or a
-- folder deleted since): the account's Inbox.
ALTER TABLE snooze_notices ADD COLUMN destination_folder_id INTEGER;
