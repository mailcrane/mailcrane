-- S/MIME certificates (#665, docs/decisions/0015-smime-library-and-crate.md).
-- Public data only: an S/MIME private key lives in the platform keystore and
-- never in this database, so there is no wrapped or private column here
-- (ADR 0015; tests/schema.rs checks no column looks like a secret).
--
-- A row is one certificate as one account knows it: the same certificate
-- seen by two accounts is two rows. source 'own' is the account's own
-- certificate (its key is in the keystore under an alias derived from the
-- account and the fingerprint), 'peer' a correspondent's. Rows go with their
-- account (ON DELETE CASCADE, unlike pgp_keys): a non-extractable keystore
-- key can't serve another account, and #666 deletes its alias with it.
--
-- fingerprint is SHA-256 of der, upper-case hex. The flags come from
-- keyUsage and extendedKeyUsage (mailcrane_smime::CertInfo). capabilities is
-- the raw SMIMECapabilities attribute (RFC 8551 §2.5.2) a signature carried.
CREATE TABLE smime_certs (
    account_id   INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    fingerprint  TEXT NOT NULL
                 CHECK (length(fingerprint) = 64 AND fingerprint NOT GLOB '*[^0-9A-F]*'),
    source       TEXT NOT NULL CHECK (source IN ('own', 'peer')),
    der          BLOB NOT NULL CHECK (length(der) BETWEEN 1 AND 65536),
    subject      TEXT NOT NULL,
    not_before   INTEGER NOT NULL,
    not_after    INTEGER NOT NULL,
    can_sign     INTEGER NOT NULL CHECK (can_sign IN (0, 1)),
    can_encrypt  INTEGER NOT NULL CHECK (can_encrypt IN (0, 1)),
    capabilities BLOB CHECK (capabilities IS NULL OR length(capabilities) BETWEEN 1 AND 4096),
    added_at     INTEGER NOT NULL,
    PRIMARY KEY (account_id, fingerprint)
) STRICT;

-- The peer cap evicts an account's oldest peer rows first.
CREATE INDEX idx_smime_certs_source ON smime_certs(account_id, source, added_at);

-- The addresses a certificate claims, lower-cased, for lookup by address.
CREATE TABLE smime_cert_addresses (
    account_id  INTEGER NOT NULL,
    fingerprint TEXT NOT NULL,
    address     TEXT NOT NULL CHECK (length(address) BETWEEN 3 AND 254 AND address = lower(address)),
    PRIMARY KEY (account_id, fingerprint, address),
    FOREIGN KEY (account_id, fingerprint)
        REFERENCES smime_certs(account_id, fingerprint) ON DELETE CASCADE
) STRICT;

CREATE INDEX idx_smime_cert_addresses_address ON smime_cert_addresses(account_id, address);
