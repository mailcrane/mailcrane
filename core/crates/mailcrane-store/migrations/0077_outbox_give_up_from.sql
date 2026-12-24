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
-- No NOT NULL, as 0046's table: its rows only ever come from the outbox.
ALTER TABLE outbox_deleted ADD COLUMN give_up_from INTEGER NOT NULL DEFAULT 0;
UPDATE outbox SET give_up_from = max(created_at, not_before);
UPDATE outbox_deleted SET give_up_from = max(created_at, not_before);
