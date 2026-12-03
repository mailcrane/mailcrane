-- Schema v44: notices become final only once the app acknowledges them
-- (#1350).
--
-- Taking new mail used to record it in `notified` before the app had the
-- list, so an app stopped in between lost the notification for good. Now a
-- take records a message with `acked = 0`, and the app acknowledges it once
-- it has posted the notification (or decided not to). Until then each take
-- returns it again while it still qualifies, at most 3 times in all
-- (`deliveries`), so a notice that can't be acknowledged doesn't come back
-- for ever. Rows from before this migration stay acknowledged: no flood of
-- old mail on the first launch.
ALTER TABLE notified ADD COLUMN acked INTEGER NOT NULL DEFAULT 1 CHECK (acked IN (0, 1));
ALTER TABLE notified ADD COLUMN deliveries INTEGER NOT NULL DEFAULT 0;
CREATE INDEX idx_notified_pending ON notified (account_id) WHERE acked = 0;

-- "Back from snooze" notices waiting for the app's acknowledgement. Not on
-- `snoozes`: that row is deleted once the message is moved back, which can
-- happen before the app acknowledges the notice. `local_message_id` is the
-- message's row in the Snoozed folder when it woke, if it was synced;
-- `subject` and `sender` are copied from that row then, so a notice
-- delivered again after the row is gone still says what woke. A notice is
-- deleted when acknowledged, after 3 deliveries, or after 90 days.
CREATE TABLE snooze_notices (
    id                INTEGER PRIMARY KEY,
    account_id        INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    message_id_header TEXT NOT NULL,
    local_message_id  INTEGER,
    subject           TEXT NOT NULL DEFAULT '',
    sender            TEXT NOT NULL DEFAULT '',
    woken_at          INTEGER NOT NULL,
    deliveries        INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX idx_snooze_notices_woken ON snooze_notices (woken_at);
