-- Schema v77: when an outbox message's give-up day starts (#2804).
--
-- A message that fails temporarily is retried for GIVE_UP_AFTER_SECS, then
-- fails for good. That day counted from created_at, so a message scheduled
-- more than a day ahead, or one that waited for a sign-in, could fail for
-- good at its first real attempt. give_up_from is when it was last due:
-- when it was queued (or its scheduled time, if later), when it was moved to
-- a new time, and the last time it was held back for a sign-in. The backfill
-- is the same time for a row an older build queued.
ALTER TABLE outbox ADD COLUMN give_up_from INTEGER NOT NULL DEFAULT 0;
-- The same column in the table a deleted message moves to (0046).
ALTER TABLE outbox_deleted ADD COLUMN give_up_from INTEGER NOT NULL DEFAULT 0;
UPDATE outbox SET give_up_from = max(created_at, not_before);
UPDATE outbox_deleted SET give_up_from = max(created_at, not_before);
-- A message held for a sign-in at upgrade, and the account's other due
-- messages the pass stopped before, start their day at the last hold: its
-- recheck time less the 15 minutes the hold waits (#2874 review).
UPDATE outbox SET give_up_from = max(give_up_from, (
    SELECT max(h.next_attempt_at) - 900 FROM outbox h
    WHERE h.account_id = outbox.account_id AND h.state = 'queued'
      AND h.last_error = 'sign_in_again'))
WHERE state = 'queued' AND EXISTS (
    SELECT 1 FROM outbox h
    WHERE h.account_id = outbox.account_id AND h.state = 'queued'
      AND h.last_error = 'sign_in_again');
