-- OpenPGP keys (#525, docs/decisions/0010-openpgp.md). Public material is
-- kept in the clear. A user's own private key is kept only wrapped by a
-- platform key through mailcrane-core's secret_at_rest (AES-256-GCM, AAD
-- bound to the fingerprint); the unwrapped key never touches disk.
--
-- The primary key is the fingerprint as upper-case hex (40 characters for v4,
-- 64 for v6), so no INTEGER id can be reused. account_id says which account
-- the key was made or imported for, and is SET NULL when that account goes:
-- a key outlives its account, and the AAD doesn't name the account.
--
-- Column names avoid "secret" (tests/schema.rs: no column may look like it
-- holds one in the clear); wrapped_private is ciphertext only.
CREATE TABLE pgp_keys (
    fingerprint     TEXT PRIMARY KEY NOT NULL
                    CHECK (length(fingerprint) IN (40, 64) AND fingerprint NOT GLOB '*[^0-9A-F]*'),
    key_version     INTEGER NOT NULL CHECK (key_version IN (4, 6)),
    public_key      BLOB NOT NULL,
    primary_user_id TEXT,
    created_at      INTEGER NOT NULL,
    added_at        INTEGER NOT NULL,
    account_id      INTEGER REFERENCES accounts(id) ON DELETE SET NULL,
    wrapped_private BLOB,
    wrap_nonce      BLOB,
    wrap_policy     INTEGER CHECK (wrap_policy IN (0, 1)),
    -- All three wrap columns are set (a key of ours), or none (a correspondent's).
    CHECK ((wrapped_private IS NULL) = (wrap_nonce IS NULL)
       AND (wrapped_private IS NULL) = (wrap_policy IS NULL))
) STRICT;

CREATE INDEX idx_pgp_keys_account ON pgp_keys(account_id);
