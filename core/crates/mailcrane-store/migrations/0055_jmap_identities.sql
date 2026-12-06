-- Schema v55: JMAP identities (#1661, RFC 8621 §6): who each JMAP account
-- may send as, in the server's order, with the Identity state they were read
-- at (RFC 8620 §5.1), so a later sync asks only for the changes. Reply-To
-- and Bcc hold one address per line, `email`, a tab, then the name (names
-- and addresses hold no control characters). Removing the account removes
-- its identities and state.
CREATE TABLE jmap_identities (
    account_id     INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    identity_id    TEXT NOT NULL CHECK (length(identity_id) BETWEEN 1 AND 255),
    position       INTEGER NOT NULL,
    name           TEXT NOT NULL,
    email          TEXT NOT NULL,
    reply_to       TEXT NOT NULL DEFAULT '',
    bcc            TEXT NOT NULL DEFAULT '',
    text_signature TEXT NOT NULL DEFAULT '',
    html_signature TEXT NOT NULL DEFAULT '',
    may_delete     INTEGER NOT NULL DEFAULT 0 CHECK (may_delete IN (0, 1)),
    PRIMARY KEY (account_id, identity_id)
);

CREATE TABLE jmap_identity_state (
    account_id INTEGER PRIMARY KEY REFERENCES accounts(id) ON DELETE CASCADE,
    state      TEXT NOT NULL
);

-- The identity a draft or queued message is sent as: its id and the address
-- chosen (the matched address under a `*@domain` identity). NULL for IMAP
-- accounts and for drafts made before this.
ALTER TABLE drafts ADD COLUMN identity_id TEXT;
ALTER TABLE drafts ADD COLUMN identity_email TEXT;
ALTER TABLE outbox ADD COLUMN identity_id TEXT;
ALTER TABLE outbox ADD COLUMN identity_email TEXT;
ALTER TABLE outbox_deleted ADD COLUMN identity_id TEXT;
ALTER TABLE outbox_deleted ADD COLUMN identity_email TEXT;
