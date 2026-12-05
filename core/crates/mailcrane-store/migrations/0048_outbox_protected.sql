-- Schema v48: OpenPGP-protected messages in the outbox (#527).
--
-- `encrypted`: the row's `raw` is encrypted (to the recipients and the
-- sender), and the row keeps no plaintext: `body` is empty and `rich_json`
-- is NULL. Edit and Undo decrypt `raw` with the sender's own key to get the
-- text back.
ALTER TABLE outbox ADD COLUMN encrypted INTEGER NOT NULL DEFAULT 0
    CHECK (encrypted IN (0, 1));
ALTER TABLE outbox_deleted ADD COLUMN encrypted INTEGER NOT NULL DEFAULT 0;

-- The OpenPGP choices made in compose (#527 review), so Undo, Edit and a
-- saved draft bring them back: a message taken back to change goes out
-- encrypted again, never in the clear.
ALTER TABLE drafts ADD COLUMN pgp_sign INTEGER NOT NULL DEFAULT 0 CHECK (pgp_sign IN (0, 1));
ALTER TABLE drafts ADD COLUMN pgp_encrypt INTEGER NOT NULL DEFAULT 0
    CHECK (pgp_encrypt IN (0, 1));
ALTER TABLE outbox ADD COLUMN pgp_sign INTEGER NOT NULL DEFAULT 0 CHECK (pgp_sign IN (0, 1));
ALTER TABLE outbox ADD COLUMN pgp_encrypt INTEGER NOT NULL DEFAULT 0
    CHECK (pgp_encrypt IN (0, 1));
ALTER TABLE outbox_deleted ADD COLUMN pgp_sign INTEGER NOT NULL DEFAULT 0;
ALTER TABLE outbox_deleted ADD COLUMN pgp_encrypt INTEGER NOT NULL DEFAULT 0;

-- One copy per Bcc recipient of an encrypted message, encrypted to that
-- recipient and the sender only, so no recipient learns who else got it.
-- Copies go out before the main message, each marked `sent` once accepted,
-- or `refused` once the server refuses its address for good: a retry sends
-- only the ones that are neither. Only `sent` means someone got it, so only
-- `sent` puts the message past taking back. Main sent means every copy is
-- done with.
--
-- No foreign key to `outbox`: Delete moves the row to `outbox_deleted` and
-- Undo moves it back (#1364), and the copies stay put meanwhile. The
-- triggers below drop them once the message is gone from both.
CREATE TABLE outbox_bcc_copies (
    outbox_id  INTEGER NOT NULL,
    account_id INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    position   INTEGER NOT NULL,
    address    TEXT NOT NULL,
    raw        BLOB NOT NULL,
    sent       INTEGER NOT NULL DEFAULT 0 CHECK (sent IN (0, 1)),
    refused    INTEGER NOT NULL DEFAULT 0 CHECK (refused IN (0, 1)),
    PRIMARY KEY (outbox_id, position)
);

CREATE TRIGGER outbox_bcc_copies_outbox_deleted AFTER DELETE ON outbox
WHEN NOT EXISTS (SELECT 1 FROM outbox_deleted WHERE id = old.id)
BEGIN
    DELETE FROM outbox_bcc_copies WHERE outbox_id = old.id;
END;

CREATE TRIGGER outbox_bcc_copies_held_deleted AFTER DELETE ON outbox_deleted
WHEN NOT EXISTS (SELECT 1 FROM outbox WHERE id = old.id)
BEGIN
    DELETE FROM outbox_bcc_copies WHERE outbox_id = old.id;
END;
