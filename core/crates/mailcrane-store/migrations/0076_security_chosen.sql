-- Schema v76: whether the user chose the draft's protection (#2492).
--
-- security_chosen: 1 = the protection in pgp_sign, pgp_encrypt and
-- security_scheme was chosen, even all off (a deliberate "Encrypt off" with
-- Sign off); 0 = no choice yet, and compose is free to recommend one. Kept
-- with the draft and the outbox message so a reopened draft, Undo send and
-- Edit bring "no choice" and "chosen off" back apart. A row before this with
-- sign or encrypt on was chosen; one with both off never recorded a choice,
-- so it stays 0, as it read before.
ALTER TABLE drafts ADD COLUMN security_chosen INTEGER NOT NULL DEFAULT 0 CHECK (security_chosen IN (0, 1));
ALTER TABLE outbox ADD COLUMN security_chosen INTEGER NOT NULL DEFAULT 0 CHECK (security_chosen IN (0, 1));
-- No CHECK, as 0046's table: its rows only ever come from the outbox.
ALTER TABLE outbox_deleted ADD COLUMN security_chosen INTEGER NOT NULL DEFAULT 0;
UPDATE drafts SET security_chosen = 1 WHERE pgp_sign = 1 OR pgp_encrypt = 1;
UPDATE outbox SET security_chosen = 1 WHERE pgp_sign = 1 OR pgp_encrypt = 1;
UPDATE outbox_deleted SET security_chosen = 1 WHERE pgp_sign = 1 OR pgp_encrypt = 1;
