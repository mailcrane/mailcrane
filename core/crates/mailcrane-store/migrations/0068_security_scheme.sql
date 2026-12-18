-- Schema v68: which scheme protects a message, OpenPGP or S/MIME (#668).
--
-- security_scheme: 0 = OpenPGP, 1 = S/MIME, kept with the draft and the
-- outbox message so Undo, Edit and a saved draft bring the choice back and a
-- message taken back goes out under the same scheme. Every row before this
-- is 0: OpenPGP was the only scheme.
--
-- Name debt: pgp_sign and pgp_encrypt (0048) keep meaning "sign" and
-- "encrypt" for either scheme; they are not renamed (a rebuild of three
-- tables for a name).
ALTER TABLE drafts ADD COLUMN security_scheme INTEGER NOT NULL DEFAULT 0 CHECK (security_scheme IN (0, 1));
ALTER TABLE outbox ADD COLUMN security_scheme INTEGER NOT NULL DEFAULT 0 CHECK (security_scheme IN (0, 1));
-- No CHECK, as 0046's table: its rows only ever come from the outbox.
ALTER TABLE outbox_deleted ADD COLUMN security_scheme INTEGER NOT NULL DEFAULT 0;
