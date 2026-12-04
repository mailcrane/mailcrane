//! The `Autocrypt` and `Autocrypt-Gossip` header fields of Autocrypt Level 1 (#528), on text and
//! bytes only: parsing a received value, writing one to send, and the minimal key it carries.
//!
//! References are to the Level 1 specification (<https://autocrypt.org/level1.html>) by section
//! name. Peer state, the recommendation and where headers go live in `mailcrane-core`.
//!
//! A header value comes from a message anyone could have sent, so it's hostile input (AGENTS.md
//! §3): `keydata` is capped at [`MAX_KEYDATA_BYTES`] before it's decoded, and nothing here panics.
//! Errors never carry the address or the key.

use std::fmt;
use std::io::Cursor;

use pgp::composed::{Deserializable, SignedKeyDetails, SignedPublicKey, SignedPublicSubKey};
use pgp::packet::{Signature, SignatureType};
use pgp::ser::Serialize;
use pgp::types::SignedUser;
use pgp::types::Tag;

use crate::compose::{encryption_target, live_binding, Target};
use crate::info::created;
use crate::KeyError;

/// The largest `keydata` accepted, decoded. A minimal key (see [`minimal_key`]) is well under 1 KiB
/// for Ed25519 and about 2 KiB for RSA-4096; anything near this is padding.
pub const MAX_KEYDATA_BYTES: usize = 64 * 1024;

/// The longest address accepted in `addr` (RFC 5321 §4.5.3.1.3's path limit, less the brackets).
pub const MAX_ADDR_BYTES: usize = 254;

/// Which header field: the sender's own (`Autocrypt`) or one gossiped inside an encrypted message
/// (`Autocrypt-Gossip`, Level 1 "Key Gossip").
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HeaderKind {
    /// `Autocrypt`.
    Autocrypt,
    /// `Autocrypt-Gossip`.
    Gossip,
}

impl HeaderKind {
    /// The header field name.
    pub fn name(self) -> &'static str {
        match self {
            HeaderKind::Autocrypt => "Autocrypt",
            HeaderKind::Gossip => "Autocrypt-Gossip",
        }
    }
}

/// The `prefer-encrypt` attribute (Level 1 "The Autocrypt Header").
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum PreferEncrypt {
    /// Absent, or any value other than `mutual`.
    NoPreference,
    /// `mutual`.
    Mutual,
}

/// A parsed `Autocrypt` or `Autocrypt-Gossip` value.
#[derive(Clone, PartialEq, Eq)]
pub struct AutocryptHeader {
    /// `addr`, lower-cased. Data from outside (AGENTS.md §4).
    pub addr: String,
    /// `prefer-encrypt`. Always [`PreferEncrypt::NoPreference`] for gossip, which doesn't carry
    /// it.
    pub prefer_encrypt: PreferEncrypt,
    /// `keydata`, decoded: a binary transferable public key, not yet parsed.
    pub keydata: Vec<u8>,
}

impl fmt::Debug for AutocryptHeader {
    // The address is personal data and the key identifies a person: neither reaches a log.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AutocryptHeader")
            .field("prefer_encrypt", &self.prefer_encrypt)
            .field("keydata_len", &self.keydata.len())
            .finish()
    }
}

/// Why a header value was refused. A refused header counts as absent (Level 1 "The Autocrypt
/// Header": "the header MUST be treated as invalid").
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum AutocryptError {
    /// `addr` or `keydata` is missing.
    #[error("a required attribute is missing")]
    Missing,
    /// An attribute appears twice.
    #[error("an attribute appears twice")]
    Duplicate,
    /// An attribute other than `addr`, `prefer-encrypt` and `keydata` that doesn't start with `_`.
    #[error("an unknown critical attribute")]
    UnknownAttribute,
    /// Something that isn't `name=value`.
    #[error("the value isn't a list of attributes")]
    Syntax,
    /// `addr` isn't a plausible address.
    #[error("the address isn't usable")]
    BadAddress,
    /// `keydata` isn't base64.
    #[error("the key data isn't base64")]
    BadBase64,
    /// `keydata` is over [`MAX_KEYDATA_BYTES`].
    #[error("the key data is larger than {MAX_KEYDATA_BYTES} bytes")]
    TooLarge,
}

/// Parses an `Autocrypt` or `Autocrypt-Gossip` value (the text after the colon, unfolded or not).
///
/// Level 1 "The Autocrypt Header": `addr` and `keydata` are required, `prefer-encrypt` optional;
/// an attribute whose name starts with `_` is ignored, and any other unknown one makes the whole
/// header invalid. Whitespace inside `keydata` (folding) is skipped. An empty attribute (a stray
/// or trailing `;`) is skipped too.
pub fn parse_header(kind: HeaderKind, value: &str) -> Result<AutocryptHeader, AutocryptError> {
    let mut addr: Option<&str> = None;
    let mut prefer: Option<&str> = None;
    let mut keydata: Option<&str> = None;
    for attribute in value.split(';') {
        let attribute = attribute.trim_matches(|c: char| c.is_ascii_whitespace());
        if attribute.is_empty() {
            continue;
        }
        let (name, val) = attribute.split_once('=').ok_or(AutocryptError::Syntax)?;
        let name = name.trim_matches(|c: char| c.is_ascii_whitespace());
        let val = val.trim_matches(|c: char| c.is_ascii_whitespace());
        let slot = if name.eq_ignore_ascii_case("addr") {
            &mut addr
        } else if name.eq_ignore_ascii_case("prefer-encrypt") {
            &mut prefer
        } else if name.eq_ignore_ascii_case("keydata") {
            &mut keydata
        } else if name.starts_with('_') {
            continue;
        } else {
            return Err(AutocryptError::UnknownAttribute);
        };
        if slot.replace(val).is_some() {
            return Err(AutocryptError::Duplicate);
        }
    }
    let addr = normalise_addr(addr.ok_or(AutocryptError::Missing)?)?;
    let keydata = keydata.ok_or(AutocryptError::Missing)?;
    // Level 1: "prefer-encrypt ... mutual"; any other value is no preference. Gossip carries none
    // ("Key Gossip": only addr and keydata).
    let prefer_encrypt = match (kind, prefer) {
        (HeaderKind::Autocrypt, Some(v)) if v.eq_ignore_ascii_case("mutual") => {
            PreferEncrypt::Mutual
        }
        _ => PreferEncrypt::NoPreference,
    };
    Ok(AutocryptHeader {
        addr,
        prefer_encrypt,
        keydata: base64_decode(keydata)?,
    })
}

/// A complete header field to send, `Name: value` with folded `keydata` and a final CRLF: each
/// line at most 78 characters but the first, which holds the address (RFC 5322 §2.1.1, §2.2.3).
///
/// `prefer_encrypt` is written only for [`HeaderKind::Autocrypt`] and only when `Mutual` (Level 1
/// "The Autocrypt Header"). An address that isn't printable ASCII without spaces or `;` is
/// refused: it can't go in the header as it is.
pub fn format_header(
    kind: HeaderKind,
    addr: &str,
    prefer_encrypt: PreferEncrypt,
    keydata: &[u8],
) -> Result<String, AutocryptError> {
    let addr = normalise_addr(addr)?;
    if !addr.is_ascii() {
        return Err(AutocryptError::BadAddress);
    }
    if keydata.len() > MAX_KEYDATA_BYTES {
        return Err(AutocryptError::TooLarge);
    }
    let mut out = format!("{}: addr={addr};", kind.name());
    if kind == HeaderKind::Autocrypt && prefer_encrypt == PreferEncrypt::Mutual {
        out.push_str(" prefer-encrypt=mutual;");
    }
    out.push_str(" keydata=");
    let encoded = base64_encode(keydata);
    // A space then 76 characters: 77 in all, under the 78 of RFC 5322 §2.1.1.
    for chunk in encoded.as_bytes().chunks(76) {
        out.push_str("\r\n ");
        out.push_str(&String::from_utf8_lossy(chunk));
    }
    out.push_str("\r\n");
    Ok(out)
}

/// `addr` checked and lower-cased: not empty, at most [`MAX_ADDR_BYTES`], one `@` with something
/// either side, and no whitespace, control character, `;`, `<`, `>` or `"`.
fn normalise_addr(addr: &str) -> Result<String, AutocryptError> {
    let ok = !addr.is_empty()
        && addr.len() <= MAX_ADDR_BYTES
        && addr.split('@').count() == 2
        && !addr.starts_with('@')
        && !addr.ends_with('@')
        && !addr
            .chars()
            .any(|c| c.is_whitespace() || c.is_control() || matches!(c, ';' | '<' | '>' | '"'));
    if !ok {
        return Err(AutocryptError::BadAddress);
    }
    // ASCII case only, as every address the core compares with (From, To, Cc, lookups). IDNA
    // and Unicode case mapping wait for a shared normalisation (#528 follow-up).
    Ok(addr.to_ascii_lowercase())
}

/// The key to send in a header for `addr` (Level 1 "The Autocrypt Header": "the minimal
/// transferable public key"): the primary key, its newest valid direct-key signature if any, one
/// user id with its newest self-certification (the one for `addr` if there is one, else the
/// primary one), and the part encrypted to at `now` with its newest binding signature. Third-party
/// certifications, other user ids, attributes and other subkeys are left out.
///
/// A key that can't be encrypted to at `now` ([`crate::can_encrypt_to`]) or has no certified user
/// id is refused: a header carrying it would be no use.
pub fn minimal_key(public_key: &[u8], addr: &str, now: i64) -> Result<Vec<u8>, KeyError> {
    if public_key.len() > crate::MAX_INPUT_BYTES {
        return Err(KeyError::TooLarge {
            max: crate::MAX_INPUT_BYTES,
        });
    }
    let key =
        SignedPublicKey::from_bytes(Cursor::new(public_key)).map_err(|_| KeyError::Malformed)?;
    let primary = &key.primary_key;
    let target = encryption_target(&key, now).map_err(|_| KeyError::Unsupported {
        what: "a key that can't be encrypted to",
    })?;
    let direct: Option<Signature> = key
        .details
        .direct_signatures
        .iter()
        .filter(|sig| sig.typ() == Some(SignatureType::Key) && sig.verify_key(primary).is_ok())
        .max_by_key(|sig| created(sig))
        .cloned();
    // Each user id with its newest valid self-certification, unless that revokes it.
    let certified: Vec<(&SignedUser, &Signature)> = key
        .details
        .users
        .iter()
        .filter_map(|user| {
            let newest = user
                .signatures
                .iter()
                .filter(|sig| {
                    sig.verify_certification(primary, Tag::UserId, &user.id)
                        .is_ok()
                })
                .max_by_key(|sig| created(sig))?;
            (newest.typ() != Some(SignatureType::CertRevocation)).then_some((user, newest))
        })
        .collect();
    let wanted = addr.to_lowercase();
    let user = certified
        .iter()
        .find(|(user, _)| user_id_address(user.id.id()).is_some_and(|a| a == wanted))
        .or_else(|| {
            certified
                .iter()
                .max_by_key(|(_, sig)| (sig.is_primary(), created(sig)))
        })
        .ok_or(KeyError::Unsupported {
            what: "a key without a certified user id",
        })?;
    let users = vec![SignedUser::new(user.0.id.clone(), vec![user.1.clone()])];
    let subkeys = match target {
        Target::Primary(_) => Vec::new(),
        Target::Subkey(_, index) => {
            let sub = key.public_subkeys.get(index).ok_or(KeyError::Operation)?;
            let binding = live_binding(&sub.signatures, |sig| {
                sig.verify_subkey_binding(primary, &sub.key).is_ok()
            })
            .ok_or(KeyError::Operation)?;
            vec![SignedPublicSubKey::new(
                sub.key.clone(),
                vec![binding.clone()],
            )]
        }
    };
    let minimal = SignedPublicKey::new(
        primary.clone(),
        SignedKeyDetails::new(Vec::new(), direct.into_iter().collect(), users, Vec::new()),
        subkeys,
    );
    minimal.to_bytes().map_err(|_| KeyError::Operation)
}

/// The address in a user id: inside its last `<…>` if it has one, else the whole of it when it
/// holds an `@`; lower-cased.
fn user_id_address(user_id: &[u8]) -> Option<String> {
    let text = std::str::from_utf8(user_id).ok()?;
    let inner = match (text.rfind('<'), text.rfind('>')) {
        (Some(open), Some(close)) if open < close => text.get(open + 1..close)?,
        _ if text.contains('@') => text,
        _ => return None,
    };
    let inner = inner.trim();
    (!inner.is_empty()).then(|| inner.to_lowercase())
}

const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// Standard base64 with padding (RFC 4648 §4).
pub fn base64_encode(data: &[u8]) -> String {
    let mut out = String::with_capacity(data.len().div_ceil(3).saturating_mul(4));
    let symbol =
        |index: u32| char::from(ALPHABET.get((index & 63) as usize).copied().unwrap_or(b'A'));
    for chunk in data.chunks(3) {
        let b0 = u32::from(chunk.first().copied().unwrap_or(0));
        let b1 = u32::from(chunk.get(1).copied().unwrap_or(0));
        let b2 = u32::from(chunk.get(2).copied().unwrap_or(0));
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(symbol(n >> 18));
        out.push(symbol(n >> 12));
        out.push(if chunk.len() > 1 { symbol(n >> 6) } else { '=' });
        out.push(if chunk.len() > 2 { symbol(n) } else { '=' });
    }
    out
}

/// Decodes base64 (RFC 4648 §4), skipping ASCII whitespace (a folded header). Padding may be
/// left off; anything after it, or any other character, is refused. The encoded length is checked
/// against [`MAX_KEYDATA_BYTES`] before anything is decoded.
pub fn base64_decode(text: &str) -> Result<Vec<u8>, AutocryptError> {
    let max_symbols = MAX_KEYDATA_BYTES.div_ceil(3).saturating_mul(4);
    let mut symbols = 0usize;
    let mut out = Vec::new();
    let mut acc: u32 = 0;
    let mut held = 0u8;
    let mut padding = 0u8;
    for byte in text.bytes() {
        if byte.is_ascii_whitespace() {
            continue;
        }
        symbols = symbols.saturating_add(1);
        if symbols > max_symbols {
            return Err(AutocryptError::TooLarge);
        }
        if byte == b'=' {
            padding = padding.saturating_add(1);
            if padding > 2 {
                return Err(AutocryptError::BadBase64);
            }
            continue;
        }
        if padding > 0 {
            return Err(AutocryptError::BadBase64);
        }
        let value = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return Err(AutocryptError::BadBase64),
        };
        acc = (acc << 6) | u32::from(value);
        held += 1;
        if held == 4 {
            out.extend_from_slice(&[(acc >> 16) as u8, (acc >> 8) as u8, acc as u8]);
            acc = 0;
            held = 0;
        }
    }
    // What's left of the last group: 2 symbols hold one byte, 3 hold two; padding, if written,
    // must fill the group exactly.
    match held {
        0 if padding == 0 => {}
        2 if padding == 0 || padding == 2 => out.push((acc >> 4) as u8),
        3 if padding == 0 || padding == 1 => {
            out.extend_from_slice(&[(acc >> 10) as u8, (acc >> 2) as u8]);
        }
        _ => return Err(AutocryptError::BadBase64),
    }
    if out.len() > MAX_KEYDATA_BYTES {
        return Err(AutocryptError::TooLarge);
    }
    Ok(out)
}

#[cfg(test)]
#[path = "autocrypt_tests.rs"]
mod tests;
