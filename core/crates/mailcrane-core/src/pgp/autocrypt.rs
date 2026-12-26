//! Autocrypt Level 1 in the core (#528): which received headers count, peer state, the
//! recommendation, the header on outgoing mail and key gossip.
//!
//! Sections are named as in the Level 1 specification (<https://autocrypt.org/level1.html>). The
//! header syntax and the minimal key live in `mailcrane-pgp`, the peer table in `mailcrane-store`
//! (`autocrypt_peers`, which applies the date rules in one transaction).
//!
//! Every header read here comes from a message anyone could have sent (AGENTS.md §3). A header
//! that doesn't count is treated as absent, never as an error, and logs carry no address, no key
//! and no fingerprint (AGENTS.md §4.4): a key change is logged without them, and its fingerprints
//! go to the caller in a [`KeyChange`].

use mailcrane_mime::autocrypt::{autocrypt_fields, AutocryptFields};
use mailcrane_pgp::{
    format_autocrypt, minimal_key, parse_autocrypt, AutocryptHeader, HeaderKind, PreferEncrypt,
};
use mailcrane_store::{
    AccountId, AutocryptPeer, AutocryptPeerKey, AutocryptSeen, FolderRole, PeerKeySource, Store,
    MAX_PEER_KEYS_PAGE,
};

use super::open::{ContentKind, Encryption, Opened};
use super::send::{newest_for, usable};
use super::PgpError;

/// Level 1 "Provide a recommendation": the age past which a key the peer stopped sending is only
/// [`Recommendation::Discourage`]d, in seconds (35 days).
pub const STALE_AFTER_SECS: i64 = 35 * 24 * 60 * 60;

/// The current time, Unix seconds.
pub(crate) fn unix_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .and_then(|d| i64::try_from(d.as_secs()).ok())
        .unwrap_or(0)
}

/// Level 1 "Provide a recommendation", weakest first: the overall result for several recipients is
/// the smallest (Level 1 "Recommendations for messages to multiple addresses").
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Recommendation {
    /// No usable key: encryption can't be offered.
    Disable,
    /// A key exists, but encrypting may leave the recipient unable to read it: offer it, off.
    Discourage,
    /// Encryption is possible: offer it, off.
    Available,
    /// Encrypt by default.
    Encrypt,
}

/// A peer's key replaced by a newer header (tricky input 7). [`intake`] also marks it on the
/// peer's row, for the contacts' keys list to show until the user acknowledges it (#2030).
#[derive(Clone, PartialEq, Eq)]
pub struct KeyChange {
    /// The peer's address, lower-cased.
    pub addr: String,
    /// The fingerprint of the key that was stored, or `None` if it no longer parses.
    pub old_fingerprint: Option<String>,
    /// The fingerprint of the new key.
    pub new_fingerprint: String,
}

impl std::fmt::Debug for KeyChange {
    // The address and fingerprints identify a person (AGENTS.md §4.4).
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("KeyChange")
            .field("old_fingerprint", &self.old_fingerprint.is_some())
            .finish_non_exhaustive()
    }
}

/// Why a received message doesn't update peer state.
fn skipped(role: Option<FolderRole>, fields: &AutocryptFields) -> bool {
    // Level 1 "Updating Autocrypt Peer State": spam isn't trusted, and a bounce or report is from
    // the mail system, not the person. Sent and Drafts hold the user's own mail.
    matches!(
        role,
        Some(FolderRole::Spam | FolderRole::Sent | FolderRole::Drafts)
    ) || fields.is_report
}

/// The account's address, lower-cased; `None` when the account is gone.
pub(super) fn own_address(store: &Store, account: AccountId) -> Result<Option<String>, PgpError> {
    Ok(store
        .get_account(account)?
        .map(|a| a.details.email.trim().to_ascii_lowercase()))
}

/// Level 1 "Updating Autocrypt Peer State": the message's date, but never later than when it was
/// `received`, so a future Date can't pin a key (tricky input 2). No Date: `received`.
fn effective_date(date: Option<i64>, received: i64) -> i64 {
    date.map_or(received, |d| d.min(received))
}

/// One `Autocrypt` value, if it's valid for `from` (Level 1 "The Autocrypt Header"): it parses,
/// its `addr` is the From address ignoring case, and its key parses.
fn valid_header(value: &str, from: &str, now: i64) -> Option<AutocryptHeader> {
    let header = match parse_autocrypt(HeaderKind::Autocrypt, value) {
        Ok(h) => h,
        Err(e) => {
            tracing::debug!(error = %e, "Autocrypt header ignored");
            return None;
        }
    };
    if header.addr != from {
        tracing::debug!("Autocrypt addr isn't the From address: ignored");
        return None;
    }
    if let Err(e) = mailcrane_pgp::public_key_info_at(&header.keydata, now) {
        tracing::debug!(error = %e, "Autocrypt key doesn't parse: ignored");
        return None;
    }
    Some(header)
}

/// The header that counts for `from`, if one does (Level 1 "Updating Autocrypt Peer State"):
/// exactly one valid value ([`valid_header`]). Invalid ones, such as a list's header for its own
/// address, are dropped first and don't void it; more than one valid value voids them all. Past
/// [`mailcrane_mime::autocrypt::MAX_AUTOCRYPT_VALUES`] values none counts, since an unread one
/// could be a second valid one.
fn counted_header(fields: &AutocryptFields, from: &str, now: i64) -> Option<AutocryptHeader> {
    if fields.more_autocrypt {
        tracing::debug!("too many Autocrypt headers: none counts");
        return None;
    }
    let mut valid = fields
        .autocrypt
        .iter()
        .filter_map(|value| valid_header(value, from, now));
    let header = valid.next()?;
    if valid.next().is_some() {
        tracing::debug!("several valid Autocrypt headers: none counts");
        return None;
    }
    Some(header)
}

fn fingerprint(key: &[u8], now: i64) -> Option<String> {
    mailcrane_pgp::public_key_info_at(key, now)
        .ok()
        .map(|i| i.fingerprint)
}

/// Updates `account`'s peer state from one received message, `raw`, found in a folder with
/// `role`: Level 1 "Updating Autocrypt Peer State". Runs when a body is stored, whatever order
/// messages arrive in: the store keeps the newest by effective date.
///
/// Nothing happens for spam, Sent, Drafts or a `multipart/report`, without exactly one From
/// address, or for the user's own address. Otherwise `last_seen` moves forward, and the one valid
/// `Autocrypt` header for the From address, if there is one, sets the key. Returns the key change,
/// if its key replaced a different one (logged without fingerprints).
///
/// `received` is when the message arrived (its IMAP INTERNALDATE or JMAP `receivedAt`), never
/// later than now: Level 1's effective date is the Date header, or the time of receipt if that
/// date is in the future, so a message downloaded late can't pin a key with a forged Date.
pub fn intake(
    store: &Store,
    account: AccountId,
    role: Option<FolderRole>,
    raw: &[u8],
    received: i64,
) -> Result<Option<KeyChange>, PgpError> {
    let fields = match autocrypt_fields(raw) {
        Ok(f) => f,
        Err(e) => {
            tracing::debug!(error = %e, "no Autocrypt intake: unparsable message");
            return Ok(None);
        }
    };
    if skipped(role, &fields) {
        return Ok(None);
    }
    let [from] = fields.from.as_slice() else {
        return Ok(None);
    };
    let from = from.email.trim().to_ascii_lowercase();
    // An address that claims another organisation by itself (#2672) is no sender to keep a key
    // for: a later signed message from it would read as signed by the key on file for its
    // sender (#2862).
    if from.len() < 3
        || from.len() > mailcrane_pgp::MAX_ADDR_BYTES
        || crate::phishing::self_claim(&from).is_some()
    {
        return Ok(None);
    }
    let Some(own) = own_address(store, account)? else {
        return Ok(None);
    };
    if from == own {
        return Ok(None);
    }
    let effective = effective_date(fields.date, received);
    // Keys are checked at the current time, not at receipt: a sender's clock a little ahead of
    // the server's mustn't make a fresh key look not yet valid.
    let now = unix_now();
    let header = counted_header(&fields, &from, now);
    let seen = header.as_ref().map(|h| AutocryptSeen {
        key: &h.keydata,
        prefer_encrypt: h.prefer_encrypt == PreferEncrypt::Mutual,
    });
    // The key-change mark is written in the same transaction as the key (#2030). The same key
    // re-armored (another minimal form) isn't a change the user needs to see, and a stored key
    // that no longer parses has no fingerprint to show as the previous one: neither is marked.
    let update = store.update_autocrypt_peer_marking(account, &from, effective, seen, &|key| {
        fingerprint(key, now)
    })?;
    let (Some(old), Some(header)) = (update.replaced, header) else {
        return Ok(None);
    };
    let change = KeyChange {
        old_fingerprint: fingerprint(&old, now),
        new_fingerprint: fingerprint(&header.keydata, now).unwrap_or_default(),
        addr: from,
    };
    let marked = update.marked;
    // No fingerprints in the log (AGENTS.md §4.4): the caller gets them in the `KeyChange`.
    tracing::info!(marked, "Autocrypt peer key changed");
    Ok(Some(change))
}

/// Level 1 "Key Gossip" on receipt: once `opened` (the result of opening `outer_raw`, #526) is a
/// decrypted MIME entity, each `Autocrypt-Gossip` header in that entity's own header, for an
/// address in the outer To or Cc, updates that peer's `gossip_key`. Gossip outside the encrypted
/// part is never read (tricky input 6), and nothing touches a peer's own `public_key`. Returns how
/// many gossip keys were stored. The plaintext isn't kept. `received` is as for [`intake`].
pub fn gossip_intake(
    store: &Store,
    account: AccountId,
    role: Option<FolderRole>,
    outer_raw: &[u8],
    opened: &Opened,
    received: i64,
) -> Result<usize, PgpError> {
    let Some(content) = opened.content.as_ref() else {
        return Ok(0);
    };
    if opened.status.encryption != Encryption::Decrypted || content.kind != ContentKind::Entity {
        return Ok(0);
    }
    let (Ok(outer), Ok(inner)) = (
        autocrypt_fields(outer_raw),
        autocrypt_fields(&content.bytes),
    ) else {
        return Ok(0);
    };
    if skipped(role, &outer) || inner.gossip.is_empty() {
        return Ok(0);
    }
    let own = own_address(store, account)?;
    let recipients: Vec<String> = outer
        .to
        .iter()
        .chain(&outer.cc)
        .map(|a| a.email.trim().to_ascii_lowercase())
        .collect();
    let effective = effective_date(outer.date, received);
    let now = unix_now();
    let mut stored = 0;
    for value in &inner.gossip {
        let header = match parse_autocrypt(HeaderKind::Gossip, value) {
            Ok(h) => h,
            Err(e) => {
                tracing::debug!(error = %e, "Autocrypt-Gossip header ignored");
                continue;
            }
        };
        if !recipients.contains(&header.addr) || own.as_deref() == Some(header.addr.as_str()) {
            continue;
        }
        // No key for an address that claims another organisation by itself (#2862).
        if crate::phishing::self_claim(&header.addr).is_some() {
            continue;
        }
        if mailcrane_pgp::public_key_info_at(&header.keydata, now).is_err() {
            tracing::debug!("gossiped key doesn't parse: ignored");
            continue;
        }
        if store
            .update_autocrypt_gossip(account, &header.addr, effective, &header.keydata)?
            .key_stored
        {
            stored += 1;
        }
    }
    Ok(stored)
}

/// The peer row for `address` (lower-cased, trimmed) in `account`, unless the address claims another
/// organisation by itself ([`crate::phishing::self_claim`]): a key stored for one before #2862 added
/// the guards at intake never counts, whether to encrypt to, to recommend, to list or to
/// acknowledge (#2911). A key imported by hand for such an address is not a peer row and still works.
fn usable_peer(
    store: &Store,
    account: AccountId,
    address: &str,
) -> Result<Option<AutocryptPeer>, PgpError> {
    if crate::phishing::self_claim(address).is_some() {
        return Ok(None);
    }
    Ok(store.autocrypt_peer(account, address)?)
}

/// The key Level 1 "Provide a recommendation" would encrypt to for `peer`: its own, else the
/// gossiped one.
fn target_key(peer: &AutocryptPeer) -> Option<&[u8]> {
    peer.public_key.as_deref().or(peer.gossip_key.as_deref())
}

/// Level 1 "Provide a recommendation" for one peer, before the reply rule: the preliminary
/// recommendation.
fn preliminary(peer: Option<&AutocryptPeer>, now: i64) -> Recommendation {
    let Some(peer) = peer else {
        return Recommendation::Disable;
    };
    match target_key(peer) {
        None => Recommendation::Disable,
        Some(key) if !mailcrane_pgp::can_encrypt_to(key, now) => Recommendation::Disable,
        Some(_) if peer.public_key.is_none() => Recommendation::Discourage,
        Some(_) => match (peer.autocrypt_timestamp, peer.last_seen) {
            (Some(at), Some(seen)) if seen.saturating_sub(at) > STALE_AFTER_SECS => {
                Recommendation::Discourage
            }
            _ => Recommendation::Available,
        },
    }
}

/// Level 1 "Provide a recommendation" for one peer. `on_file` when a key imported by hand can be
/// encrypted to: encryption is then possible whatever the Autocrypt state says, so the
/// preliminary result is at least [`Recommendation::Available`] (Level 1 disables only "if
/// encryption is not immediately possible"). The mutual upgrade to [`Recommendation::Encrypt`]
/// needs the Autocrypt state alone to be `Available`: a stale or unusable Autocrypt key doesn't
/// turn encryption on by default because a key is on file.
fn for_peer(
    peer: Option<&AutocryptPeer>,
    on_file: bool,
    own_mutual: bool,
    reply_to_encrypted: bool,
    now: i64,
) -> Recommendation {
    let autocrypt = preliminary(peer, now);
    let pre = if on_file {
        autocrypt.max(Recommendation::Available)
    } else {
        autocrypt
    };
    let peer_mutual = autocrypt == Recommendation::Available
        && peer.is_some_and(|p| p.public_key.is_some() && p.prefer_encrypt);
    match pre {
        Recommendation::Available if own_mutual && peer_mutual => Recommendation::Encrypt,
        Recommendation::Available | Recommendation::Discourage if reply_to_encrypted => {
            Recommendation::Encrypt
        }
        other => other,
    }
}

/// Level 1 "Provide a recommendation" for a message from `account` to `recipients` (To, Cc and
/// Bcc), at `now`: the weakest of each recipient's. `reply_to_encrypted` when the draft replies to
/// an encrypted message. [`Recommendation::Disable`] with no recipients, or when the account has no
/// key of its own to encrypt with (the send would fail). A recipient with a key imported by hand
/// that [`super::protect`] can encrypt to is at least [`Recommendation::Available`]. With only the
/// account's own address as a recipient (a note to self), no peer counts: `Available`, or
/// `Encrypt` when the account prefers encryption or the draft replies to an encrypted message.
pub fn recommend(
    store: &Store,
    account: AccountId,
    recipients: &[&str],
    reply_to_encrypted: bool,
    now: i64,
) -> Result<Recommendation, PgpError> {
    let Some(own) = own_address(store, account)? else {
        return Ok(Recommendation::Disable);
    };
    if recipients.is_empty() {
        return Ok(Recommendation::Disable);
    }
    let rows = usable(store.pgp_keys()?, now);
    let can_encrypt: Vec<_> = rows.iter().filter(|u| u.encrypt).collect();
    // The account address's own key, as `own_key` finds it, from the rows parsed once: the key
    // `protect` encrypts to self with when From is the account address (not an alias, #1535).
    if newest_for(&can_encrypt, &own, true).is_none() {
        return Ok(Recommendation::Disable);
    }
    let own_mutual = store.autocrypt_prefer_encrypt(account)?.unwrap_or(false);
    let mut overall: Option<Recommendation> = None;
    for address in recipients {
        let address = address.trim().to_ascii_lowercase();
        if address == own {
            // A copy to self is encrypted to the own key, checked above; no peer row is kept.
            continue;
        }
        let peer = usable_peer(store, account, &address)?;
        let on_file = newest_for(&can_encrypt, &address, false).is_some();
        let this = for_peer(peer.as_ref(), on_file, own_mutual, reply_to_encrypted, now);
        overall = Some(overall.map_or(this, |o| o.min(this)));
    }
    Ok(overall.unwrap_or(if own_mutual || reply_to_encrypted {
        Recommendation::Encrypt
    } else {
        Recommendation::Available
    }))
}

/// The user's newest own key (with its secret part) for `address` that can be encrypted to at
/// `now`: the one [`super::protect`] encrypts to self with. Its public key, binary.
fn own_key(store: &Store, address: &str, now: i64) -> Result<Option<Vec<u8>>, PgpError> {
    let rows = usable(store.pgp_keys()?, now);
    let fit: Vec<_> = rows.iter().filter(|u| u.encrypt).collect();
    Ok(newest_for(&fit, address, true).map(|row| row.public_key.clone()))
}

/// Level 1 "The Autocrypt Header" for a message `account` sends from `from`: `Autocrypt:
/// addr=…; [prefer-encrypt=mutual;] keydata=…`, folded, with the minimal form of From's own key,
/// for [`mailcrane_mime::OutgoingMessage::autocrypt`]. `None` when From has no key of its own
/// that can be encrypted to (keys aren't made automatically) or its address can't be written
/// (not ASCII). An identity alias with no key of its own gets none: `addr` must be From, so the
/// account's key, which signing falls back to, is never named under another address (#1675
/// review; per-identity keys are #1677).
pub fn outgoing_header(
    store: &Store,
    account: AccountId,
    from: &str,
    now: i64,
) -> Result<Option<String>, PgpError> {
    if own_address(store, account)?.is_none() {
        return Ok(None);
    }
    let address = from.trim().to_ascii_lowercase();
    let Some(key) = own_key(store, &address, now)? else {
        return Ok(None);
    };
    let minimal = minimal_key(&key, &address, now)?;
    let prefer = if store.autocrypt_prefer_encrypt(account)?.unwrap_or(false) {
        PreferEncrypt::Mutual
    } else {
        PreferEncrypt::NoPreference
    };
    match format_autocrypt(HeaderKind::Autocrypt, &address, prefer, &minimal) {
        Ok(field) => Ok(Some(field)),
        Err(e) => {
            tracing::debug!(error = %e, "no Autocrypt header");
            Ok(None)
        }
    }
}

/// Level 1 "Key Gossip" on sending: one `Autocrypt-Gossip` field per address in `keys` (the To
/// and Cc recipients with the keys the message is encrypted to), each key minimised when it can
/// be, for the top of the encrypted entity. Bcc recipients are never passed here, so their copies
/// gossip nobody hidden (#528 spec correction). A key that can't be written is left out.
pub(crate) fn gossip_fields(keys: &[(&str, &[u8])], now: i64) -> Vec<u8> {
    let mut out = Vec::new();
    for (address, key) in keys {
        let minimal = minimal_key(key, address, now).unwrap_or_else(|_| key.to_vec());
        match format_autocrypt(
            HeaderKind::Gossip,
            address,
            PreferEncrypt::NoPreference,
            &minimal,
        ) {
            Ok(field) => out.extend_from_slice(field.as_bytes()),
            Err(e) => tracing::debug!(error = %e, "gossip header left out"),
        }
    }
    out
}

/// The Autocrypt key on file for `address` (lower-cased) in `account` that can be encrypted to at
/// `now`: the peer's own, else a gossiped one, as Level 1 "Provide a recommendation" picks it.
/// The second source of recipient keys, after the keys imported by hand.
pub(crate) fn peer_key(
    store: &Store,
    account: AccountId,
    address: &str,
    now: i64,
) -> Result<Option<Vec<u8>>, PgpError> {
    let address = address.trim().to_ascii_lowercase();
    let Some(peer) = usable_peer(store, account, &address)? else {
        return Ok(None);
    };
    Ok(target_key(&peer)
        .filter(|k| mailcrane_pgp::can_encrypt_to(k, now))
        .map(<[u8]>::to_vec))
}

/// One key `account` holds for a correspondent, for the contacts' keys list (#2030).
#[derive(Clone, PartialEq, Eq)]
pub struct PeerKey {
    /// The stored entry: address, source, dates, preference and the key-change mark.
    pub entry: AutocryptPeerKey,
    /// What the key's verified self-signatures say at the time asked; `None` when it no longer
    /// parses (say after a library upgrade made parsing stricter), so it's still listed.
    pub info: Option<mailcrane_pgp::KeyInfo>,
}

impl std::fmt::Debug for PeerKey {
    // The entry's own Debug hides the address and key; the info's user ids and fingerprint too.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PeerKey")
            .field("entry", &self.entry)
            .field("readable", &self.info.is_some())
            .finish()
    }
}

/// One page of the keys `account` holds for its correspondents (#2030): each peer's own Autocrypt
/// key, then the gossiped one when it's another key, ordered by address. A gossiped key with the
/// own key's fingerprint is the same key, however differently exported (another subkey order, a
/// re-issued self-signature), and isn't listed. `after` is the last entry of the page before, as
/// its address and source (`None` for the first page); at most `limit` are returned (1 to
/// [`MAX_PEER_KEYS_PAGE`]; 0 counts as 1, so a caller can't loop on empty pages); a page shorter
/// than asked is the last. `NotFound` for an unknown account. Keys are read at `now`.
pub fn peer_keys(
    store: &Store,
    account: AccountId,
    after: Option<(&str, PeerKeySource)>,
    limit: u32,
    now: i64,
) -> Result<Vec<PeerKey>, PgpError> {
    if own_address(store, account)?.is_none() {
        return Err(PgpError::NotFound);
    }
    let limit = limit.clamp(1, MAX_PEER_KEYS_PAGE) as usize;
    let mut out: Vec<PeerKey> = Vec::with_capacity(limit);
    let mut cursor = after.map(|(addr, source)| (addr.to_owned(), source));
    // The last own key read, as its address and fingerprint: a gossiped entry follows its peer's
    // own one, so it's read from the store only when that was on the page before.
    let mut own: Option<(String, Option<String>)> = None;
    loop {
        // Entries left out are made up by reading on, so a short page still means the last.
        let want = limit - out.len();
        let page = store.autocrypt_peer_keys_page(
            account,
            cursor
                .as_ref()
                .map(|(addr, source)| (addr.as_str(), *source)),
            u32::try_from(want).unwrap_or(MAX_PEER_KEYS_PAGE),
        )?;
        let full = page.len() == want;
        for entry in page {
            cursor = Some((entry.addr.clone(), entry.source));
            // A row stored before #2862's intake guards, for an address that claims another
            // organisation: not listed (#2911).
            if crate::phishing::self_claim(&entry.addr).is_some() {
                continue;
            }
            let info = mailcrane_pgp::public_key_info_at(&entry.key, now).ok();
            let fp = info.as_ref().map(|i| i.fingerprint.clone());
            match entry.source {
                PeerKeySource::Autocrypt => own = Some((entry.addr.clone(), fp)),
                PeerKeySource::Gossip => {
                    let own_fp = match &own {
                        Some((addr, own_fp)) if *addr == entry.addr => own_fp.clone(),
                        _ => store
                            .autocrypt_peer(account, &entry.addr)?
                            .and_then(|p| p.public_key)
                            .and_then(|k| fingerprint(&k, now)),
                    };
                    if fp.is_some() && fp == own_fp {
                        continue;
                    }
                }
            }
            out.push(PeerKey { entry, info });
        }
        if !full || out.len() == limit {
            return Ok(out);
        }
    }
}

/// Clears the key-change mark on `addr` in `account`, once the user has seen the change (#2030).
/// `fingerprint` and `key_changed_at` are what the user was shown: the key's fingerprint (empty
/// for a key that no longer parses, as the list shows it) and the mark's date. If `addr`'s key
/// has changed again since, even back to the same key, the date moved and nothing is cleared, so
/// a newer change is never acknowledged unseen. Safe to repeat: no peer, no mark or another
/// change is `Ok(false)`. `NotFound` for an unknown account.
pub fn acknowledge_key_change(
    store: &Store,
    account: AccountId,
    addr: &str,
    fingerprint: &str,
    key_changed_at: i64,
    now: i64,
) -> Result<bool, PgpError> {
    if own_address(store, account)?.is_none() {
        return Err(PgpError::NotFound);
    }
    let addr = addr.trim().to_ascii_lowercase();
    let Some(peer) = usable_peer(store, account, &addr)? else {
        return Ok(false);
    };
    let (Some(key), Some(changed_at)) = (peer.public_key, peer.key_changed_at) else {
        return Ok(false);
    };
    if changed_at != key_changed_at {
        return Ok(false);
    }
    let shown = fingerprint.trim();
    let current = self::fingerprint(&key, now);
    let same = match current {
        Some(current) => current.eq_ignore_ascii_case(shown),
        // A key that no longer parses is listed with no fingerprint (#2030 review).
        None => shown.is_empty(),
    };
    if !same {
        return Ok(false);
    }
    Ok(store.clear_peer_key_change(account, &addr, &key, key_changed_at)?)
}

#[cfg(test)]
#[path = "autocrypt_tests.rs"]
mod tests;
