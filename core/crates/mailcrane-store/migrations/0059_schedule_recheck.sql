-- Schema v59: when to ask the server again to hold the account's scheduled
-- messages (#1973), after a try that may work later (secure storage locked,
-- the FUTURERELEASE probe failed, a hand-over failed for now) left them
-- undecided. schedule_recheck_at is that time (NULL: none);
-- schedule_recheck_failures counts such tries in a row, for the back-off
-- (5 min, doubling, at most 1 h). Both are reset once the account's
-- messages are decided. Every account before this has neither.
ALTER TABLE accounts ADD COLUMN schedule_recheck_at INTEGER;
ALTER TABLE accounts ADD COLUMN schedule_recheck_failures INTEGER NOT NULL DEFAULT 0;
