-- Schema v62: the per-account screen-lock setting for OpenPGP secret keys (#2030).
--
-- accounts.pgp_require_screen_lock: 1 when the account's secret keys are wrapped
-- under the platform key that needs a recent screen unlock (WrapPolicy::ScreenLock),
-- 0 when under the plain one. Keys made or imported for the account use it; turning
-- it on or off re-wraps the account's keys in the same transaction that writes it.
-- Every account before this is 0, the policy its keys were wrapped under.
ALTER TABLE accounts ADD COLUMN pgp_require_screen_lock INTEGER NOT NULL DEFAULT 0 CHECK (pgp_require_screen_lock IN (0, 1));
