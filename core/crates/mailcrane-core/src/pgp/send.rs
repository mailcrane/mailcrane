//! Signing and encrypting a message to send (#527, RFC 3156, ADR 0010).
//!
//! [`protect`] turns an [`OutgoingMessage`] into PGP/MIME: `multipart/signed` when it's only
//! signed, `multipart/encrypted` (signed inside when asked, RFC 3156 §6.2) when it's encrypted.
//! An encrypted message is always encrypted to the sender's own key too, so the Sent copy stays
//! readable. Each Bcc recipient gets a copy of their own, encrypted to them and the sender only,
//! so nobody can read a Bcc recipient's key id off the To and Cc copy.
//!
//! Signing unwraps the user's secret key, so it runs at enqueue with the user present, never in a
//! background job (ADR 0010). Nothing here stores or logs the plaintext.

use mailcrane_mime::{
    build_parts, pgp_encrypted_message, pgp_signed_message, BuildError, OutgoingMessage,
};
use mailcrane_pgp::{ComposeError, KeyInfo, MAX_ENCRYPT_BYTES, MAX_RECIPIENT_KEYS, MAX_SIGN_BYTES};
use mailcrane_store::{AccountId, PgpKeyRow, Store};

use super::open::user_id_address;
use super::{secret_key, PgpError};
use crate::secret_at_rest::KeyWrap;

/// What to do to a message before it's sent. Both off by default: a plain message.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Security {
    /// Sign it with the sender's own key.
    pub sign: bool,
    /// Encrypt it to every recipient and the sender.
    pub encrypt: bool,
}

/// A message signed or encrypted for sending.
#[derive(Clone, PartialEq, Eq)]
pub struct Protected {
    /// The message for the To and Cc recipients, and the one to keep as the Sent copy (it's
    /// encrypted to the sender too). When it's only signed, it's the copy for everyone, Bcc
    /// included.
    pub main: Vec<u8>,
    /// One copy per Bcc recipient who isn't also in To or Cc, when encrypting: the same headers
    /// and Message-ID, encrypted to that recipient and the sender only. Empty when only signing.
    pub bcc: Vec<BccCopy>,
}

impl std::fmt::Debug for Protected {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Sizes only: no message content and no addresses in logs (AGENTS.md §4.4).
        f.debug_struct("Protected")
            .field("main", &self.main.len())
            .field("bcc", &self.bcc.len())
            .finish()
    }
}

/// The copy for one Bcc recipient.
#[derive(Clone, PartialEq, Eq)]
pub struct BccCopy {
    /// The recipient's address, as the draft gave it: send this copy to it alone.
    pub address: String,
    /// The message.
    pub raw: Vec<u8>,
}

impl std::fmt::Debug for BccCopy {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BccCopy")
            .field("raw", &self.raw.len())
            .finish_non_exhaustive()
    }
}

/// Why a message couldn't be protected. No variant carries message text or key material.
#[derive(Debug, thiserror::Error)]
pub enum ProtectError {
    /// Encryption is on and no usable key is on file for these recipients (the addresses as the
    /// draft gave them). The user removes them, imports their keys, or turns encryption off.
    #[error("no usable OpenPGP key for {} recipient(s)", addresses.len())]
    MissingKeys {
        /// The recipients without a key, in draft order, each once.
        addresses: Vec<String>,
    },
    /// No secret key of the user's is on file for the sender's address, or none that can be used
    /// (revoked, expired, or it can't sign or encrypt as asked).
    #[error("no usable OpenPGP key of your own for the sender's address")]
    NoOwnKey,
    /// Signing was asked for a From that is an identity alias with no
    /// signing key of its own. The account's key isn't used: its signature
    /// would tie the alias to the account's address (#1677 decision).
    #[error("the sender's address has no OpenPGP signing key of its own")]
    NoKeyForAlias,
    /// The stored keys couldn't be read or unwrapped.
    #[error(transparent)]
    Pgp(#[from] PgpError),
    /// Signing or encrypting failed.
    #[error(transparent)]
    Compose(#[from] ComposeError),
    /// The message couldn't be built.
    #[error(transparent)]
    Build(#[from] BuildError),
    /// Making the encrypted copies (one for To and Cc, one per Bcc recipient) would hold more
    /// than [`MAX_PROTECTED_BYTES`]: fewer Bcc recipients, or smaller attachments.
    #[error("the encrypted copies would be larger than {max} bytes")]
    TooLarge {
        /// The limit.
        max: usize,
    },
}

/// The most bytes [`protect`] holds at once while encrypting: the plaintext entity, the copy of
/// it the encryptor takes, every finished copy, and the armored text of the one being wrapped.
/// Each Bcc recipient's copy holds the whole message again, so without this a large attachment
/// sent to many Bcc recipients could take gigabytes, and on Android a failed allocation aborts the
/// app (AGENTS.md §3). 128 MiB fits the largest message (23 MiB) to To/Cc alone, or a 15 MiB one
/// with two Bcc recipients.
pub const MAX_PROTECTED_BYTES: usize = 128 * 1024 * 1024;

/// What one armored copy of an `entity`-byte message takes, at most: base64 grows by 4/3, armor
/// lines and headers add a little, session key packets about 1 KiB per key.
fn copy_bytes(entity: usize, keys: usize) -> usize {
    entity
        .saturating_mul(4)
        .saturating_div(3)
        .saturating_add(entity / 32)
        .saturating_add(keys.saturating_mul(1024))
        .saturating_add(8 * 1024)
}

/// What [`protect`] holds at its peak for an `entity`-byte message encrypted to `keys` keys and
/// copied for `bcc` Bcc recipients: the entity twice (its own and the encryptor's copy), each
/// finished copy, and the armored text of the last one while it's wrapped.
fn peak_bytes(entity: usize, keys: usize, bcc: usize) -> usize {
    let bcc_copy = copy_bytes(entity, 2);
    entity
        .saturating_mul(2)
        .saturating_add(copy_bytes(entity, keys))
        .saturating_add(bcc_copy.saturating_mul(bcc))
        .saturating_add(copy_bytes(entity, keys.max(2)))
}

/// The keys found for a set of addresses.
#[derive(Clone, PartialEq, Eq)]
pub struct EncryptionKeys {
    /// Each address that has a usable key, as given, with that key (binary).
    pub found: Vec<(String, Vec<u8>)>,
    /// The addresses with none, as given.
    pub missing: Vec<String>,
}

impl std::fmt::Debug for EncryptionKeys {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EncryptionKeys")
            .field("found", &self.found.len())
            .field("missing", &self.missing.len())
            .finish()
    }
}

/// The key to encrypt to for each address: a stored key (public, or one of the user's own) whose
/// user ids name the address, compared whole and ignoring ASCII case as when a signature is checked
/// against the sender, that [`mailcrane_pgp::encrypt`] takes at `now`
/// ([`mailcrane_pgp::can_encrypt_to`]: the same rule, so a key chosen here is never refused when
/// sending). Of several, the newest. With none on file, the second source: `account`'s Autocrypt
/// key for the address (#528, [`super::autocrypt`]), the peer's own or else a gossiped one, under
/// the same rule. This is the one place recipient keys are looked up.
pub fn encryption_keys(
    store: &Store,
    account: AccountId,
    addresses: &[&str],
    now: i64,
) -> Result<EncryptionKeys, PgpError> {
    lookup(
        store,
        account,
        &usable(store.pgp_keys()?, now),
        addresses,
        now,
    )
}

/// [`encryption_keys`] over rows already parsed.
fn lookup(
    store: &Store,
    account: AccountId,
    rows: &[Usable],
    addresses: &[&str],
    now: i64,
) -> Result<EncryptionKeys, PgpError> {
    let rows: Vec<&Usable> = rows.iter().filter(|u| u.encrypt).collect();
    let mut out = EncryptionKeys {
        found: Vec::new(),
        missing: Vec::new(),
    };
    for address in addresses {
        let key = match newest_for(&rows, address, false) {
            Some(row) => Some(row.public_key.clone()),
            None => super::autocrypt::peer_key(store, account, address, now)?,
        };
        match key {
            Some(key) => out.found.push(((*address).to_owned(), key)),
            None => out.missing.push((*address).to_owned()),
        }
    }
    Ok(out)
}

/// Signs or encrypts `draft` as `security` asks, with the keys on file. `Ok(None)` when it asks
/// for neither: send the plain message.
///
/// Encrypting needs a usable key for every To, Cc and Bcc recipient
/// ([`ProtectError::MissingKeys`] lists who has none) and one of the user's own keys for the
/// sender's address that can encrypt; signing needs one that can sign, and unwraps it, which may
/// ask for the screen lock ([`PgpError::AuthenticationRequired`]).
///
/// The Subject and the other outer headers are not encrypted (protected headers aren't part of
/// this version).
///
/// Autocrypt (#528): recipient keys come from `account`'s Autocrypt peers when none is on file
/// ([`encryption_keys`]). The message carries the account's `Autocrypt` header among its outer
/// headers (the draft's own [`OutgoingMessage::autocrypt`], else one made here). An encrypted
/// message to more than one To and Cc recipient carries an `Autocrypt-Gossip` field for each of
/// them at the top of the encrypted entity, never outside it and never for a Bcc recipient (Level
/// 1 "Key Gossip"; the Bcc copies hold the same entity).
pub fn protect(
    store: &Store,
    kw: &dyn KeyWrap,
    account: AccountId,
    draft: &OutgoingMessage,
    security: Security,
    now: i64,
) -> Result<Option<Protected>, ProtectError> {
    if !security.sign && !security.encrypt {
        return Ok(None);
    }
    let rows = usable(store.pgp_keys().map_err(PgpError::from)?, now);
    // The key for From; for an identity address with none of its own (an
    // alias, #1661), the account's. Encrypting only: signing doesn't fall
    // back (below).
    let account_own = super::autocrypt::own_address(store, account).ok().flatten();
    let own_for = |test: fn(&Usable) -> bool| {
        let fit: Vec<&Usable> = rows.iter().filter(|u| test(u)).collect();
        newest_for(&fit, &draft.from.email, true).or_else(|| {
            account_own
                .as_deref()
                .and_then(|own| newest_for(&fit, own, true))
        })
    };
    // Unwraps the signing key, which may ask for the screen lock: only once everything else
    // that can refuse the send has been checked.
    let signer = |row: Option<&PgpKeyRow>| -> Result<_, ProtectError> {
        match row {
            // Judged by the stored public row's signatures, the ones `can_sign_with` read: a
            // renewed expiry imported as a public key only must not be refused here.
            Some(row) => Ok(Some(
                secret_key(store, kw, &row.fingerprint)?
                    .with_public_signatures(&row.public_key)
                    .map_err(PgpError::from)?,
            )),
            None => Ok(None),
        }
    };
    // Signing takes From's own key only, never the account's under an alias
    // (#1677 decision): that is refused with its own error. Encrypting to
    // self above may still use the account's key.
    let sign_row = if security.sign {
        let fit: Vec<&Usable> = rows.iter().filter(|u| u.sign).collect();
        match newest_for(&fit, &draft.from.email, true) {
            Some(row) => Some(row),
            // Only an identity the server lists, other than the account's
            // own address, is an alias (#1675 self-review): any other From
            // simply has no key.
            None if is_alias(store, account, account_own.as_deref(), &draft.from.email) => {
                return Err(ProtectError::NoKeyForAlias);
            }
            None => return Err(ProtectError::NoOwnKey),
        }
    } else {
        None
    };

    // A draft's own header counts only if `build_parts` will write it. Making one never stops a
    // send: the header is a hint (Level 1), as in `compose::build_with_calendar`.
    let autocrypt = if draft
        .autocrypt
        .as_deref()
        .is_some_and(mailcrane_mime::is_autocrypt_field)
    {
        None
    } else {
        // From's own key only: never the account's under an alias (#1675 review).
        super::autocrypt::outgoing_header(store, account, &draft.from.email, now).unwrap_or_else(
            |e| {
                tracing::debug!(error = %e, "no Autocrypt header on a protected message");
                None
            },
        )
    };
    let parts_for = |draft: &OutgoingMessage| -> Result<_, ProtectError> {
        let mut parts = build_parts(draft)?;
        if let Some(field) = autocrypt.as_deref() {
            parts.headers.extend_from_slice(field.as_bytes());
        }
        Ok(parts)
    };

    if !security.encrypt {
        let parts = parts_for(draft)?;
        if parts.entity.len() > MAX_SIGN_BYTES {
            return Err(ComposeError::TooLarge {
                max: MAX_SIGN_BYTES,
            }
            .into());
        }
        let signer = signer(sign_row)?.ok_or(ProtectError::NoOwnKey)?;
        let signature = mailcrane_pgp::sign_detached(&parts.entity, &signer, now)?;
        return Ok(Some(Protected {
            main: pgp_signed_message(&parts, signature.micalg, &signature.armored),
            bcc: Vec::new(),
        }));
    }

    let own = own_for(|u| u.encrypt).ok_or(ProtectError::NoOwnKey)?;
    let visible: Vec<&str> = draft
        .to
        .iter()
        .chain(&draft.cc)
        .map(|a| a.email.as_str())
        .collect();
    let hidden: Vec<&str> = draft
        .bcc
        .iter()
        .map(|a| a.email.as_str())
        .filter(|b| !visible.iter().any(|v| same_address(v, b)))
        .collect();
    let all: Vec<&str> = visible.iter().chain(&hidden).copied().collect();
    let found = lookup(store, account, &rows, &all, now)?;
    if !found.missing.is_empty() {
        let mut addresses: Vec<String> = Vec::new();
        for a in found.missing {
            if !addresses.iter().any(|have| same_address(have, &a)) {
                addresses.push(a);
            }
        }
        return Err(ProtectError::MissingKeys { addresses });
    }
    let key_for = |address: &str| {
        found
            .found
            .iter()
            .find(|(a, _)| same_address(a, address))
            .map(|(_, key)| key.as_slice())
    };

    let mut hidden_once: Vec<&str> = Vec::new();
    for address in hidden {
        if !hidden_once.iter().any(|have| same_address(have, address)) {
            hidden_once.push(address);
        }
    }

    let mut parts = parts_for(draft)?;
    // The sender's own addresses (From, which may be an alias, and the account's), as a To or Cc,
    // are never gossiped and don't count towards the "more than one recipient" of Level 1 "Key
    // Gossip". The account's address only decides gossip, so a store error reading it doesn't
    // fail the send: only From then counts as self.
    let account_address = super::autocrypt::own_address(store, account).unwrap_or_else(|e| {
        tracing::debug!(error = %e, "account address unreadable: only From counts as self");
        None
    });
    let is_self = |address: &str| {
        same_address(address, &draft.from.email)
            || account_address
                .as_deref()
                .is_some_and(|own| same_address(address, own))
    };
    let mut visible_once: Vec<&str> = Vec::new();
    for address in &visible {
        if !is_self(address) && !visible_once.iter().any(|have| same_address(have, address)) {
            visible_once.push(address);
        }
    }
    if visible_once.len() > 1 {
        let gossip: Vec<(&str, &[u8])> = visible_once
            .iter()
            .filter_map(|a| key_for(a).map(|k| (*a, k)))
            .collect();
        let fields = super::autocrypt::gossip_fields(&gossip, now);
        parts.entity.splice(0..0, fields);
    }
    let mut keys: Vec<&[u8]> = visible.iter().filter_map(|a| key_for(a)).collect();
    keys.push(&own.public_key);
    // What `encrypt` would refuse, and every copy holding the whole message: refuse before
    // encrypting (or unwrapping) anything, rather than after the screen lock or past the limit.
    if parts.entity.len() > MAX_ENCRYPT_BYTES {
        return Err(ComposeError::TooLarge {
            max: MAX_ENCRYPT_BYTES,
        }
        .into());
    }
    if keys.len() > MAX_RECIPIENT_KEYS {
        return Err(ComposeError::RecipientCount {
            max: MAX_RECIPIENT_KEYS,
        }
        .into());
    }
    if peak_bytes(parts.entity.len(), keys.len(), hidden_once.len()) > MAX_PROTECTED_BYTES {
        return Err(ProtectError::TooLarge {
            max: MAX_PROTECTED_BYTES,
        });
    }

    let signer = signer(sign_row)?;
    let main = {
        let armored = mailcrane_pgp::encrypt(&parts.entity, &keys, signer.as_ref(), now)?;
        pgp_encrypted_message(&parts, &armored)
    };

    let mut bcc: Vec<BccCopy> = Vec::new();
    for address in hidden_once {
        let key = key_for(address).ok_or_else(|| ProtectError::MissingKeys {
            addresses: vec![address.to_owned()],
        })?;
        let armored =
            mailcrane_pgp::encrypt(&parts.entity, &[key, &own.public_key], signer.as_ref(), now)?;
        bcc.push(BccCopy {
            address: address.to_owned(),
            raw: pgp_encrypted_message(&parts, &armored),
        });
    }
    Ok(Some(Protected { main, bcc }))
}

/// A draft's server copy (#527, decision 1): `draft` encrypted to the sender's own key only, as
/// PGP/MIME, so the server's Drafts folder never holds its text in the clear while the user's
/// other devices can still open it. It isn't signed and takes only the public key, so it runs in
/// a background sync with no screen lock (ADR 0010). No Autocrypt header: a draft isn't sent
/// (#528). The Subject and the other outer headers stay readable, as on the sent message.
///
/// [`ProtectError::NoOwnKey`] when no own key for `draft.from` can encrypt: the caller keeps
/// the draft on the device rather than upload it in the clear.
pub fn encrypt_to_self(
    store: &Store,
    account: AccountId,
    draft: &OutgoingMessage,
    now: i64,
) -> Result<Vec<u8>, ProtectError> {
    let rows = usable(store.pgp_keys().map_err(PgpError::from)?, now);
    let fit: Vec<&Usable> = rows.iter().filter(|u| u.encrypt).collect();
    // From's own key, else the account's (an identity alias, #1661).
    let own = newest_for(&fit, &draft.from.email, true)
        .or_else(|| {
            super::autocrypt::own_address(store, account)
                .ok()
                .flatten()
                .and_then(|own| newest_for(&fit, &own, true))
        })
        .ok_or(ProtectError::NoOwnKey)?;
    let mut parts = build_parts(draft)?;
    protect_subject(&mut parts);
    if parts.entity.len() > MAX_ENCRYPT_BYTES {
        return Err(ComposeError::TooLarge {
            max: MAX_ENCRYPT_BYTES,
        }
        .into());
    }
    let armored = mailcrane_pgp::encrypt(&parts.entity, &[&own.public_key], None, now)?;
    Ok(pgp_encrypted_message(&parts, &armored))
}

/// The placeholder Subject of an encrypted draft's outer headers (RFC 9788
/// §4.2.1 suggests "...").
const HIDDEN_SUBJECT: &[u8] = b"Subject: ...\r\n";

/// Moves the Subject into the encrypted entity, as a protected header (RFC
/// 9788 §2), and leaves the placeholder outside: a subject another client hid
/// stays hidden when the draft is uploaded again (#1581 review), and the
/// draft's own never reaches the server in the clear. Opening the copy reads
/// the inner one back (`drafts::fields_from_server`). A draft without a
/// subject is left as it is.
pub(crate) fn protect_subject(parts: &mut mailcrane_mime::MessageParts) {
    let mut outer = Vec::with_capacity(parts.headers.len());
    let mut subject = Vec::new();
    let mut in_subject = false;
    for line in parts.headers.split_inclusive(|&b| b == b'\n') {
        let folded = line.first().is_some_and(|b| *b == b' ' || *b == b'\t');
        if !folded {
            in_subject = line.len() >= 8 && line[..8].eq_ignore_ascii_case(b"subject:");
        }
        if in_subject {
            subject.extend_from_slice(line);
        } else {
            outer.extend_from_slice(line);
        }
    }
    let empty = subject[subject.len().min(8)..]
        .iter()
        .all(|b| b.is_ascii_whitespace());
    if empty {
        return;
    }
    outer.extend_from_slice(HIDDEN_SUBJECT);
    subject.extend_from_slice(&parts.entity);
    parts.headers = outer;
    parts.entity = subject;
}

/// A stored key with what it says about itself at `now`.
pub(super) struct Usable {
    row: PgpKeyRow,
    info: KeyInfo,
    /// [`mailcrane_pgp::encrypt`] takes it as a recipient.
    pub(super) encrypt: bool,
    /// [`mailcrane_pgp::sign_detached`] could sign with it (given its secret).
    sign: bool,
}

/// The rows whose public key parses and that can encrypt or sign at `now`. The
/// validity rule is mailcrane-pgp's ([`mailcrane_pgp::can_encrypt_to`],
/// [`mailcrane_pgp::can_sign_with`]), the one signing and encrypting apply.
pub(super) fn usable(rows: Vec<PgpKeyRow>, now: i64) -> Vec<Usable> {
    rows.into_iter()
        .filter_map(|row| {
            let info = mailcrane_pgp::public_key_info_at(&row.public_key, now).ok()?;
            let encrypt = mailcrane_pgp::can_encrypt_to(&row.public_key, now);
            let sign = mailcrane_pgp::can_sign_with(&row.public_key, now);
            (encrypt || sign).then_some(Usable {
                row,
                info,
                encrypt,
                sign,
            })
        })
        .collect()
}

/// The newest key (by creation time) whose user ids name `address`; with `own`, only the user's
/// own keys (those with a secret part). Encrypt-to-self takes an own key too, never a public one
/// that merely names the user's address: that one could be anybody's, and would read every Sent
/// copy.
pub(super) fn newest_for<'r>(
    rows: &[&'r Usable],
    address: &str,
    own: bool,
) -> Option<&'r PgpKeyRow> {
    let wanted = address.trim().to_ascii_lowercase();
    rows.iter()
        .filter(|u| !own || u.row.wrapped.is_some())
        .filter(|u| {
            u.info
                .user_ids
                .iter()
                .any(|uid| user_id_address(uid).as_deref() == Some(wanted.as_str()))
        })
        .max_by_key(|u| (u.info.created_at, u.row.fingerprint.clone()))
        .map(|u| &u.row)
}

fn same_address(a: &str, b: &str) -> bool {
    a.trim().eq_ignore_ascii_case(b.trim())
}

/// Whether `from` is one of `account`'s identity aliases (#1661): an
/// address a stored JMAP identity covers, other than the account's own.
/// An unreadable list counts as none.
fn is_alias(store: &Store, account: AccountId, account_own: Option<&str>, from: &str) -> bool {
    if account_own.is_some_and(|own| same_address(own, from)) {
        return false;
    }
    store.jmap_identities(account).is_ok_and(|list| {
        list.iter()
            .any(|i| crate::compose::identity::identity_covers(&i.email, from.trim()))
    })
}
