-- Schema v63: the key-change mark on a peer's Autocrypt key (#2030).
--
-- key_changed_at: the effective date (as in 0047) of the message whose Autocrypt header replaced
-- the peer's key with one of another fingerprint, while the user hasn't acknowledged it yet.
-- previous_fingerprint: the fingerprint (upper-case hex) of the key the user last knew, before the
-- first unacknowledged change. Both NULL when there is no change to show; acknowledging clears
-- both. A gossiped key never sets them: it isn't the peer's own.
--
-- The pairing CHECK sits on the second column only, so a test can drop the columns again in the
-- reverse order (SQLite refuses to drop a column another column's CHECK names).
ALTER TABLE autocrypt_peers ADD COLUMN key_changed_at INTEGER;
ALTER TABLE autocrypt_peers ADD COLUMN previous_fingerprint TEXT
    CHECK ((previous_fingerprint IS NULL) = (key_changed_at IS NULL)
        AND (previous_fingerprint IS NULL OR length(previous_fingerprint) BETWEEN 32 AND 64));
