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
