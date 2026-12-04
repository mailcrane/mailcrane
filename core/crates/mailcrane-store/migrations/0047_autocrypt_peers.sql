-- Schema v47: Autocrypt Level 1 peer state (#528, https://autocrypt.org/level1.html).
--
-- One row per account and correspondent address ("Each MUA maintains peer state for each of the
-- user's accounts"): when a message from them was last seen, the key and preference from their
-- newest Autocrypt header, and the newest key another sender gossiped for them. All times are the
-- message's effective date (the smaller of its Date and when it arrived), Unix seconds.
--
-- addr is the address lower-cased by the core. public_key and gossip_key are binary transferable
-- public keys, as received, at most 64 KiB (mailcrane_pgp::MAX_KEYDATA_BYTES).
--
-- last_seen is NULL for a correspondent known only from gossip. A row goes with its account.
CREATE TABLE autocrypt_peers (
    account_id          INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    addr                TEXT NOT NULL CHECK (length(addr) BETWEEN 3 AND 254),
    last_seen           INTEGER,
    autocrypt_timestamp INTEGER,
    public_key          BLOB CHECK (length(public_key) BETWEEN 1 AND 65536),
    prefer_encrypt      INTEGER NOT NULL DEFAULT 0 CHECK (prefer_encrypt IN (0, 1)),
    gossip_timestamp    INTEGER,
    gossip_key          BLOB CHECK (length(gossip_key) BETWEEN 1 AND 65536),
    -- A key always comes with the date of the message that brought it.
    CHECK ((autocrypt_timestamp IS NULL) = (public_key IS NULL)),
    CHECK ((gossip_timestamp IS NULL) = (gossip_key IS NULL)),
    PRIMARY KEY (account_id, addr)
) STRICT;

-- The account's own prefer-encrypt setting (Level 1 "prefer-encrypt": off by default, so no
-- preference is sent).
ALTER TABLE accounts ADD COLUMN autocrypt_prefer_encrypt INTEGER NOT NULL DEFAULT 0
    CHECK (autocrypt_prefer_encrypt IN (0, 1));
