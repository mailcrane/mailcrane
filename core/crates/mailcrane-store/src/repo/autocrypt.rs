//! Autocrypt Level 1 peer state (#528): `migrations/0047_autocrypt_peers.sql`.
//!
//! The update rules of Level 1 "Updating Autocrypt Peer State" and "Key Gossip" run here, each in
//! one write transaction, so two messages from the same sender processed at once can't interleave.
//! The core decides which header counts; this repository only compares dates and keeps the newest.
//!
//! One rule goes beyond Level 1, which leaves it open: two headers with the same effective date
//! keep the one whose key (then preference) sorts last, so the result doesn't depend on which
//! message was processed first.

use std::fmt;

use crate::{AccountId, Store, StoreError};
use rusqlite::{params, OptionalExtension, Row};

/// The largest key a row holds, as the table's CHECK (`mailcrane_pgp::MAX_KEYDATA_BYTES`).
pub const MAX_AUTOCRYPT_KEY_BYTES: usize = 64 * 1024;

/// One correspondent's Autocrypt state for one account.
#[derive(Clone, PartialEq, Eq)]
pub struct AutocryptPeer {
    /// The address, lower-cased.
    pub addr: String,
    /// The newest effective date of any message from them, Unix seconds; `None` when they're
    /// known only from gossip.
    pub last_seen: Option<i64>,
    /// The effective date of the message whose header gave `public_key`.
    pub autocrypt_timestamp: Option<i64>,
    /// Their key from their own newest Autocrypt header, binary.
    pub public_key: Option<Vec<u8>>,
    /// Whether that header said `prefer-encrypt=mutual`.
    pub prefer_encrypt: bool,
    /// The effective date of the message whose gossip gave `gossip_key`.
    pub gossip_timestamp: Option<i64>,
    /// The newest key gossiped for them, binary.
    pub gossip_key: Option<Vec<u8>>,
    /// The effective date of the message whose header last replaced `public_key` with a key of
    /// another fingerprint, while the user hasn't acknowledged the change (#2030).
    pub key_changed_at: Option<i64>,
    /// The fingerprint of the key the user last knew, before that change: set exactly when
    /// `key_changed_at` is.
    pub previous_fingerprint: Option<String>,
}

impl fmt::Debug for AutocryptPeer {
    // The address and keys identify a person: only dates and sizes reach a log.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AutocryptPeer")
            .field("last_seen", &self.last_seen)
            .field("autocrypt_timestamp", &self.autocrypt_timestamp)
            .field("public_key_len", &self.public_key.as_ref().map(Vec::len))
            .field("prefer_encrypt", &self.prefer_encrypt)
            .field("gossip_timestamp", &self.gossip_timestamp)
            .field("gossip_key_len", &self.gossip_key.as_ref().map(Vec::len))
            .field("key_changed_at", &self.key_changed_at)
            .field("previous_fingerprint", &self.previous_fingerprint.is_some())
            .finish()
    }
}

/// Where a [`AutocryptPeerKey`] came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PeerKeySource {
    /// The peer's own newest Autocrypt header.
    Autocrypt,
    /// The newest `Autocrypt-Gossip` header naming them, when it isn't the same key.
    Gossip,
}

/// One key the account holds for a correspondent, for the contacts' keys list (#2030).
#[derive(Clone, PartialEq, Eq)]
pub struct AutocryptPeerKey {
    /// The address, lower-cased.
    pub addr: String,
    /// Which header gave the key.
    pub source: PeerKeySource,
    /// The binary transferable public key.
    pub key: Vec<u8>,
    /// The effective date of the message that gave it.
    pub key_timestamp: i64,
    /// The newest effective date of any message from them; `None` when known only from gossip.
    pub last_seen: Option<i64>,
    /// `prefer-encrypt=mutual` in their own header; always false for a gossiped key.
    pub prefer_encrypt: bool,
    /// An unacknowledged change of their own key (see [`AutocryptPeer`]); `None` for gossip.
    pub key_changed_at: Option<i64>,
    /// The fingerprint before that change; `None` for gossip.
    pub previous_fingerprint: Option<String>,
}

impl fmt::Debug for AutocryptPeerKey {
    // The address and key identify a person: only the source, dates and size reach a log.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AutocryptPeerKey")
            .field("source", &self.source)
            .field("key_len", &self.key.len())
            .field("key_timestamp", &self.key_timestamp)
            .field("last_seen", &self.last_seen)
            .field("prefer_encrypt", &self.prefer_encrypt)
            .field("key_changed_at", &self.key_changed_at)
            .field("previous_fingerprint", &self.previous_fingerprint.is_some())
            .finish()
    }
}

/// The most entries [`Store::autocrypt_peer_keys_page`] returns at once.
pub const MAX_PEER_KEYS_PAGE: u32 = 200;

/// A valid Autocrypt header's key and preference, as the core accepted it.
#[derive(Clone, Copy)]
pub struct AutocryptSeen<'a> {
    /// The binary transferable public key.
    pub key: &'a [u8],
    /// `prefer-encrypt=mutual`.
    pub prefer_encrypt: bool,
}

/// What an update changed.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct PeerUpdate {
    /// Whether the key (the header's or the gossiped one) was stored.
    pub key_stored: bool,
    /// The key it replaced, when that was a different one: for the core to log the change by
    /// fingerprint.
    pub replaced: Option<Vec<u8>>,
    /// Whether the replacement set or moved the peer's key-change mark (#2030), in the
    /// same transaction ([`Store::update_autocrypt_peer_marking`]).
    pub marked: bool,
}

impl fmt::Debug for PeerUpdate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PeerUpdate")
            .field("key_stored", &self.key_stored)
            .field("replaced", &self.replaced.is_some())
            .field("marked", &self.marked)
            .finish()
    }
}

const COLUMNS: &str = "addr, last_seen, autocrypt_timestamp, public_key, prefer_encrypt, \
                       gossip_timestamp, gossip_key, key_changed_at, previous_fingerprint";

fn row(r: &Row<'_>) -> rusqlite::Result<AutocryptPeer> {
    Ok(AutocryptPeer {
        addr: r.get(0)?,
        last_seen: r.get(1)?,
        autocrypt_timestamp: r.get(2)?,
        public_key: r.get(3)?,
        prefer_encrypt: r.get::<_, i64>(4)? != 0,
        gossip_timestamp: r.get(5)?,
        gossip_key: r.get(6)?,
        key_changed_at: r.get(7)?,
        previous_fingerprint: r.get(8)?,
    })
}

fn peer_key(r: &Row<'_>) -> rusqlite::Result<AutocryptPeerKey> {
    let gossip = r.get::<_, i64>(1)? != 0;
    Ok(AutocryptPeerKey {
        addr: r.get(0)?,
        source: if gossip {
            PeerKeySource::Gossip
        } else {
            PeerKeySource::Autocrypt
        },
        key: r.get(2)?,
        key_timestamp: r.get(3)?,
        last_seen: r.get(4)?,
        prefer_encrypt: r.get::<_, i64>(5)? != 0,
        key_changed_at: r.get(6)?,
        previous_fingerprint: r.get(7)?,
    })
}

/// A fingerprint as the table's CHECK takes it: 32 to 64 characters.
fn check_fingerprint(fingerprint: &str) -> Result<(), StoreError> {
    if !(32..=64).contains(&fingerprint.len()) {
        return Err(StoreError::Invalid {
            field: "fingerprint",
        });
    }
    Ok(())
}

fn check(addr: &str, key: Option<&[u8]>) -> Result<(), StoreError> {
    if addr.len() < 3 || addr.len() > 254 {
        return Err(StoreError::Invalid { field: "addr" });
    }
    if key.is_some_and(|k| k.is_empty() || k.len() > MAX_AUTOCRYPT_KEY_BYTES) {
        return Err(StoreError::Invalid { field: "key" });
    }
    Ok(())
}

fn peer_in(
    conn: &rusqlite::Connection,
    account: AccountId,
    addr: &str,
) -> Result<Option<AutocryptPeer>, StoreError> {
    Ok(conn
        .query_row(
            &format!("SELECT {COLUMNS} FROM autocrypt_peers WHERE account_id = ?1 AND addr = ?2"),
            params![account.0, addr],
            row,
        )
        .optional()?)
}

/// [`Store::record_peer_key_change`] on `conn`, which may be a transaction. A change made while
/// another is unacknowledged keeps that one's previous fingerprint, and a change back to it keeps
/// the mark too (lead's decision on #2030): a switch back and forth is at least as suspicious as
/// one change, and mail sent in between went to the other key. Only the user clears a mark.
fn mark_change(
    conn: &rusqlite::Connection,
    account: AccountId,
    addr: &str,
    key: &[u8],
    previous_fingerprint: &str,
    new_fingerprint: &str,
    at: i64,
) -> Result<bool, StoreError> {
    check_fingerprint(previous_fingerprint)?;
    check_fingerprint(new_fingerprint)?;
    if previous_fingerprint == new_fingerprint {
        // The same key re-armored isn't a change.
        return Ok(false);
    }
    let n = conn.execute(
        "UPDATE autocrypt_peers SET key_changed_at = ?5, \
         previous_fingerprint = COALESCE(previous_fingerprint, ?4) \
         WHERE account_id = ?1 AND addr = ?2 AND public_key = ?3",
        params![account.0, addr, key, previous_fingerprint, at],
    )?;
    Ok(n > 0)
}

/// How many tries [`Store::update_autocrypt_peer_marking`] makes in all: each but the last reads
/// the stored key's fingerprint before the write transaction, the last inside it.
const MARK_ATTEMPTS: usize = 3;

/// How one try of [`Store::update_autocrypt_peer_marking`] decides the key-change mark.
enum Mark<'a> {
    /// No mark can be set.
    Never,
    /// Read before the transaction: `before` is the stored key then, `fps` its fingerprint and
    /// the header key's (old, new) when they differ in bytes and both were read.
    Read {
        before: Option<Vec<u8>>,
        fps: Option<(String, String)>,
    },
    /// Read inside the transaction, from the key it replaces; `new` is the header key's.
    InTx {
        fingerprint: &'a dyn Fn(&[u8]) -> Option<String>,
        new: &'a str,
    },
}

impl Store {
    /// The state kept for `addr` (lower-cased) in `account`, if any.
    pub fn autocrypt_peer(
        &self,
        account: AccountId,
        addr: &str,
    ) -> Result<Option<AutocryptPeer>, StoreError> {
        peer_in(&self.conn, account, addr)
    }

    /// Level 1 "Updating Autocrypt Peer State" for one message from `addr` (lower-cased) with
    /// effective date `effective`: `header` is its valid Autocrypt header, or `None` when it had
    /// none that counts. A message older than the stored header changes nothing; otherwise
    /// `last_seen` moves forward, and a header replaces the key and preference. No key-change
    /// mark is set: [`Self::update_autocrypt_peer_marking`] does that.
    pub fn update_autocrypt_peer(
        &self,
        account: AccountId,
        addr: &str,
        effective: i64,
        header: Option<AutocryptSeen<'_>>,
    ) -> Result<PeerUpdate, StoreError> {
        self.update_autocrypt_peer_marking(account, addr, effective, header, &|_| None)
    }

    /// [`Self::update_autocrypt_peer`], also marking a key change in the same transaction
    /// (#2030), so a key is never replaced without its mark: when the header's key replaces one
    /// of another fingerprint, as `fingerprint` reads both, the mark is set as
    /// [`Self::record_peer_key_change`] sets it. A key `fingerprint` can't read sets no mark.
    ///
    /// Key parsing doesn't hold up other writers (the rule `sync::initial` keeps by running
    /// intake after the urgent mark): both fingerprints are read before the write transaction,
    /// which only checks that the stored key is still the one fingerprinted. When another writer
    /// replaced it in between, this reads it again; the last of [`MARK_ATTEMPTS`] tries reads the
    /// replaced key's fingerprint inside the transaction instead, so the message's `last_seen`
    /// and key are never lost and the mark still names the key really replaced. When no mark can
    /// be set (no header, or a header key `fingerprint` can't read), the stored key isn't
    /// checked at all and one try is enough.
    pub fn update_autocrypt_peer_marking(
        &self,
        account: AccountId,
        addr: &str,
        effective: i64,
        header: Option<AutocryptSeen<'_>>,
        fingerprint: &dyn Fn(&[u8]) -> Option<String>,
    ) -> Result<PeerUpdate, StoreError> {
        check(addr, header.map(|h| h.key))?;
        let new_fp = header.and_then(|h| fingerprint(h.key));
        let (Some(h), Some(new)) = (header, new_fp.as_deref()) else {
            // Nothing to mark: whatever key is stored now is the one replaced.
            return self
                .update_peer_seen(account, addr, effective, header, Mark::Never)
                .map(Option::unwrap_or_default);
        };
        let mut attempt = 1;
        loop {
            let mark = if attempt < MARK_ATTEMPTS {
                let before = peer_in(&self.conn, account, addr)?.and_then(|p| p.public_key);
                let fps = match before.as_deref() {
                    Some(k) if k != h.key => fingerprint(k).map(|old| (old, new.to_owned())),
                    _ => None,
                };
                Mark::Read { before, fps }
            } else {
                Mark::InTx { fingerprint, new }
            };
            if let Some(update) = self.update_peer_seen(account, addr, effective, header, mark)? {
                return Ok(update);
            }
            attempt += 1;
        }
    }

    /// One try of [`Self::update_autocrypt_peer_marking`]. `None` when `mark` was read for a
    /// stored key that isn't the stored one any more, so the caller reads again; nothing is
    /// written then. Never `None` for [`Mark::Never`] or [`Mark::InTx`].
    fn update_peer_seen(
        &self,
        account: AccountId,
        addr: &str,
        effective: i64,
        header: Option<AutocryptSeen<'_>>,
        mark: Mark<'_>,
    ) -> Result<Option<PeerUpdate>, StoreError> {
        let tx = self.write_tx()?;
        let old = peer_in(&tx, account, addr)?;
        let old_key = old.as_ref().and_then(|p| p.public_key.as_deref());
        if let Mark::Read { before, .. } = &mark {
            if old_key != before.as_deref() {
                return Ok(None);
            }
        }
        let stored_at = old.as_ref().and_then(|p| p.autocrypt_timestamp);
        if stored_at.is_some_and(|at| effective < at) {
            return Ok(Some(PeerUpdate::default()));
        }
        let last_seen = old
            .as_ref()
            .and_then(|p| p.last_seen)
            .map_or(effective, |seen| seen.max(effective));
        let old_prefer = old.as_ref().is_some_and(|p| p.prefer_encrypt);
        // The tie rule (module docs): at the same date, the larger (key, preference) wins.
        let take = header.filter(|h| {
            stored_at != Some(effective)
                || old_key.is_none_or(|k| (h.key, h.prefer_encrypt) > (k, old_prefer))
        });
        let update = match take {
            Some(h) => {
                tx.execute(
                    "INSERT INTO autocrypt_peers (account_id, addr, last_seen, \
                     autocrypt_timestamp, public_key, prefer_encrypt) \
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6) \
                     ON CONFLICT (account_id, addr) DO UPDATE SET last_seen = excluded.last_seen, \
                     autocrypt_timestamp = excluded.autocrypt_timestamp, \
                     public_key = excluded.public_key, prefer_encrypt = excluded.prefer_encrypt",
                    params![
                        account.0,
                        addr,
                        last_seen,
                        effective,
                        h.key,
                        h.prefer_encrypt
                    ],
                )?;
                let replaced = old_key.filter(|k| *k != h.key);
                let fps = match (replaced, mark) {
                    (Some(_), Mark::Read { fps, .. }) => fps,
                    // The last try: parsed under the write lock, but only for a real
                    // replacement, after two races.
                    (Some(k), Mark::InTx { fingerprint, new }) => {
                        fingerprint(k).map(|old| (old, new.to_owned()))
                    }
                    _ => None,
                };
                let marked = match fps {
                    Some((old, new)) => {
                        mark_change(&tx, account, addr, h.key, &old, &new, effective)?
                    }
                    None => false,
                };
                PeerUpdate {
                    key_stored: true,
                    replaced: replaced.map(<[u8]>::to_vec),
                    marked,
                }
            }
            None => {
                tx.execute(
                    "INSERT INTO autocrypt_peers (account_id, addr, last_seen) \
                     VALUES (?1, ?2, ?3) \
                     ON CONFLICT (account_id, addr) DO UPDATE SET last_seen = excluded.last_seen",
                    params![account.0, addr, last_seen],
                )?;
                PeerUpdate::default()
            }
        };
        tx.commit()?;
        Ok(Some(update))
    }

    /// Level 1 "Key Gossip" for one `Autocrypt-Gossip` header naming `addr` (lower-cased) in a
    /// message with effective date `effective`: the gossiped key replaces `gossip_key` unless the
    /// stored one came from a newer message (same date: the tie rule in the module docs). The
    /// peer's own `public_key` is never touched.
    pub fn update_autocrypt_gossip(
        &self,
        account: AccountId,
        addr: &str,
        effective: i64,
        key: &[u8],
    ) -> Result<PeerUpdate, StoreError> {
        check(addr, Some(key))?;
        let tx = self.write_tx()?;
        let old = peer_in(&tx, account, addr)?;
        let stored_at = old.as_ref().and_then(|p| p.gossip_timestamp);
        let old_key = old.as_ref().and_then(|p| p.gossip_key.as_deref());
        let newer = match (stored_at, old_key) {
            (Some(at), Some(k)) => effective > at || (effective == at && key > k),
            _ => true,
        };
        if !newer {
            return Ok(PeerUpdate::default());
        }
        tx.execute(
            "INSERT INTO autocrypt_peers (account_id, addr, gossip_timestamp, gossip_key) \
             VALUES (?1, ?2, ?3, ?4) \
             ON CONFLICT (account_id, addr) DO UPDATE SET \
             gossip_timestamp = excluded.gossip_timestamp, gossip_key = excluded.gossip_key",
            params![account.0, addr, effective, key],
        )?;
        let update = PeerUpdate {
            key_stored: true,
            replaced: old_key.filter(|k| *k != key).map(<[u8]>::to_vec),
            marked: false,
        };
        tx.commit()?;
        Ok(update)
    }

    /// Marks the replacement of `addr`'s own key by `key` (fingerprint `new_fingerprint`) at
    /// effective date `at`, the key before it having had `previous_fingerprint` (#2030). Nothing
    /// changes unless `key` is still the stored `public_key`, so a newer header processed in the
    /// meantime wins. An earlier unacknowledged change keeps its previous fingerprint: the mark
    /// shows the key the user last knew. A change back to that key keeps the mark, with this
    /// date: only the user clears it ([`Self::clear_peer_key_change`]). The same fingerprint
    /// twice isn't a change and marks nothing. Returns whether the row was updated.
    pub fn record_peer_key_change(
        &self,
        account: AccountId,
        addr: &str,
        key: &[u8],
        previous_fingerprint: &str,
        new_fingerprint: &str,
        at: i64,
    ) -> Result<bool, StoreError> {
        check(addr, Some(key))?;
        mark_change(
            &self.conn,
            account,
            addr,
            key,
            previous_fingerprint,
            new_fingerprint,
            at,
        )
    }

    /// Clears the key-change mark on `addr` (lower-cased), once the user has seen it, while `key`
    /// is still the stored `public_key` and `changed_at` its `key_changed_at`: the change the
    /// user was shown. A change that arrived after the user looked, even one back to the same
    /// key, moved the date and stays marked. Returns whether a mark was cleared.
    pub fn clear_peer_key_change(
        &self,
        account: AccountId,
        addr: &str,
        key: &[u8],
        changed_at: i64,
    ) -> Result<bool, StoreError> {
        let n = self.conn.execute(
            "UPDATE autocrypt_peers SET previous_fingerprint = NULL, key_changed_at = NULL \
             WHERE account_id = ?1 AND addr = ?2 AND public_key = ?3 \
             AND key_changed_at = ?4",
            params![account.0, addr, key, changed_at],
        )?;
        Ok(n > 0)
    }

    /// One page of the keys `account` holds for its correspondents (#2030), ordered by address,
    /// then the peer's own key before a gossiped one: the entries after `after` (the last entry
    /// of the page before, as its address and source; `None` for the first page), at most
    /// `limit` (capped at [`MAX_PEER_KEYS_PAGE`]). A gossiped key byte-identical to the peer's
    /// own isn't listed twice; the core's `peer_keys` also leaves out one with the same
    /// fingerprint, which only a key parser can tell. A page shorter than `limit` is the last.
    /// Paging by the last entry rather than a count means a peer added by sync between two
    /// pages is never listed twice nor makes another skipped.
    pub fn autocrypt_peer_keys_page(
        &self,
        account: AccountId,
        after: Option<(&str, PeerKeySource)>,
        limit: u32,
    ) -> Result<Vec<AutocryptPeerKey>, StoreError> {
        let limit = limit.min(MAX_PEER_KEYS_PAGE);
        if limit == 0 {
            return Ok(Vec::new());
        }
        // The page is chosen on (addr, source) alone, then joined back for the keys, so no
        // key blob is sorted.
        let mut stmt = self.conn.prepare_cached(
            "WITH entries (addr, gossip) AS ( \
                 SELECT addr, 0 FROM autocrypt_peers \
                 WHERE account_id = ?1 AND public_key IS NOT NULL \
                 UNION ALL \
                 SELECT addr, 1 FROM autocrypt_peers \
                 WHERE account_id = ?1 AND gossip_key IS NOT NULL \
                 AND gossip_key IS NOT public_key), \
             page AS (SELECT addr, gossip FROM entries \
                 WHERE ?3 IS NULL OR (addr, gossip) > (?3, ?4) \
                 ORDER BY addr, gossip LIMIT ?2) \
             SELECT p.addr, page.gossip, \
                 CASE page.gossip WHEN 0 THEN p.public_key ELSE p.gossip_key END, \
                 CASE page.gossip WHEN 0 THEN p.autocrypt_timestamp ELSE p.gossip_timestamp END, \
                 p.last_seen, \
                 CASE page.gossip WHEN 0 THEN p.prefer_encrypt ELSE 0 END, \
                 CASE page.gossip WHEN 0 THEN p.key_changed_at END, \
                 CASE page.gossip WHEN 0 THEN p.previous_fingerprint END \
             FROM page JOIN autocrypt_peers p ON p.account_id = ?1 AND p.addr = page.addr \
             ORDER BY page.addr, page.gossip",
        )?;
        let (after_addr, after_gossip) = match after {
            Some((addr, source)) => (Some(addr), source == PeerKeySource::Gossip),
            None => (None, false),
        };
        let rows = stmt.query_map(
            params![account.0, limit, after_addr, after_gossip],
            peer_key,
        )?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// The account's own `prefer-encrypt` setting; `None` when the account doesn't exist.
    pub fn autocrypt_prefer_encrypt(&self, account: AccountId) -> Result<Option<bool>, StoreError> {
        Ok(self
            .conn
            .query_row(
                "SELECT autocrypt_prefer_encrypt FROM accounts WHERE id = ?1",
                params![account.0],
                |r| r.get::<_, i64>(0),
            )
            .optional()?
            .map(|v| v != 0))
    }

    /// Saves the account's own `prefer-encrypt` setting. Returns whether the account exists.
    pub fn set_autocrypt_prefer_encrypt(
        &self,
        account: AccountId,
        mutual: bool,
    ) -> Result<bool, StoreError> {
        let n = self.conn.execute(
            "UPDATE accounts SET autocrypt_prefer_encrypt = ?2 WHERE id = ?1",
            params![account.0, mutual],
        )?;
        Ok(n > 0)
    }
}
