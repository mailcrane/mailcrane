-- Senders whose remote images load without asking (#555, ADR 0012): per
-- account, an exact address or an exact domain, chosen by the user. Values are
-- normalised by mailcrane-core (lower-case, IDN as A-labels) before they get
-- here. The core loads images only when the From is also authenticated.
CREATE TABLE trusted_image_senders (
    account_id INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    kind       TEXT NOT NULL CHECK (kind IN ('address', 'domain')),
    value      TEXT NOT NULL CHECK (length(value) BETWEEN 1 AND 254),
    created_at INTEGER NOT NULL,
    UNIQUE (account_id, kind, value)
);
