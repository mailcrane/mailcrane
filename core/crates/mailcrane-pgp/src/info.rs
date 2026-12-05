//! What a key's verified self-signatures say about it.
//!
//! Only signatures that verify against the primary key count: a user id or
//! subkey someone appended to a key without the key holder's signature is
//! ignored, so it can't be used to attach an address to someone else's key.

use std::fmt;

use pgp::composed::SignedPublicKey;
use pgp::packet::{KeyFlags, Signature, SignatureType, SubpacketData};
use pgp::types::{KeyDetails, Tag};

use crate::KeyError;

/// A key's details, from its verified self-signatures.
#[derive(Clone, PartialEq, Eq)]
pub struct KeyInfo {
    /// The primary key's fingerprint, upper-case hex (40 characters for v4,
    /// 64 for v6).
    pub fingerprint: String,
    /// The primary key's 64-bit key id, upper-case hex.
    pub key_id: String,
    /// The OpenPGP key version (4 or 6).
    pub version: u8,
    /// The user ids with a valid, unrevoked self-certification, byte-exact
    /// and in the key's order. They're data from outside (AGENTS.md §4).
    pub user_ids: Vec<Vec<u8>>,
    /// Which of `user_ids` is the primary one: flagged primary in its newest
    /// certification, else the newest certified; `None` with no user id.
    pub primary_user_id: Option<usize>,
    /// When the primary key was created, in seconds since the Unix epoch.
    pub created_at: i64,
    /// When the primary key expires, in seconds since the Unix epoch, from
    /// its newest valid self-certification; `None` if it doesn't.
    pub expires_at: Option<i64>,
    /// Whether the primary key has a valid revocation signature.
    pub revoked: bool,
    /// Whether the primary key or a bound, unrevoked subkey may encrypt.
    pub can_encrypt: bool,
    /// Whether the primary key or a bound, unrevoked subkey may sign.
    pub can_sign: bool,
    /// The keys a message encrypted to this key can name (#1433): the primary
    /// key if its flags allow encryption, and every subkey with a verified
    /// binding whose flags allow encryption. Expired and revoked subkeys are
    /// listed too: they no longer encrypt, but they still decrypt mail sent
    /// to them before. So is a key with no valid self-signature left (every
    /// user id revoked): its bound subkeys, and its primary if its last known
    /// flags (from a certification revoked since) allow encryption, or carry
    /// none and the algorithm can encrypt.
    pub decryption_ids: Vec<KeyRef>,
}

/// One key (primary or subkey), by its 64-bit key id and its fingerprint,
/// both upper-case hex.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyRef {
    /// The 64-bit key id.
    pub key_id: String,
    /// The fingerprint (40 characters for v4, 64 for v6).
    pub fingerprint: String,
}

impl fmt::Debug for KeyInfo {
    // User ids are personal data, so they never reach logs: only their count.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("KeyInfo")
            .field("fingerprint", &self.fingerprint)
            .field("version", &self.version)
            .field("user_ids", &self.user_ids.len())
            .field("primary_user_id", &self.primary_user_id)
            .field("created_at", &self.created_at)
            .field("expires_at", &self.expires_at)
            .field("revoked", &self.revoked)
            .field("can_encrypt", &self.can_encrypt)
            .field("can_sign", &self.can_sign)
            .field("decryption_ids", &self.decryption_ids)
            .finish()
    }
}

impl KeyInfo {
    pub(crate) fn from_public(key: &SignedPublicKey) -> Result<Self, KeyError> {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX));
        Self::from_public_at(key, now)
    }

    /// As [`KeyInfo::from_public`], judging subkey expiry at `now` (seconds
    /// since the Unix epoch).
    pub(crate) fn from_public_at(key: &SignedPublicKey, now: i64) -> Result<Self, KeyError> {
        let primary = &key.primary_key;
        let version = u8::from(primary.version());
        if version != 4 && version != 6 {
            return Err(KeyError::Unsupported {
                what: "OpenPGP key versions other than 4 and 6",
            });
        }
        let created_at = i64::from(primary.created_at().as_secs());

        let mut user_ids = Vec::new();
        // The newest valid self-certification of any user id, the primary
        // one first.
        let mut newest_cert: Option<(bool, u32, &Signature)> = None;
        let mut primary_user_id = None;
        for user in &key.details.users {
            let latest = user
                .signatures
                .iter()
                .filter(|sig| {
                    sig.verify_certification(primary, Tag::UserId, &user.id)
                        .is_ok()
                })
                .max_by_key(|sig| created(sig));
            let Some(latest) = latest else { continue };
            if latest.typ() == Some(SignatureType::CertRevocation) {
                continue;
            }
            user_ids.push(user.id.id().to_vec());
            let candidate = (latest.is_primary(), created(latest), latest);
            if newest_cert.is_none_or(|(p, t, _)| (candidate.0, candidate.1) > (p, t)) {
                newest_cert = Some(candidate);
                primary_user_id = Some(user_ids.len() - 1);
            }
        }
        let cert = newest_cert.map(|(_, _, sig)| sig);
        // The newest valid direct-key signature (type 0x1F). A v6 key keeps its
        // flags and expiry there (RFC 9580 §5.2.3.10, §11.1), and a v4 key may.
        let direct = key
            .details
            .direct_signatures
            .iter()
            .filter(|sig| sig.typ() == Some(SignatureType::Key) && sig.verify_key(primary).is_ok())
            .max_by_key(|sig| created(sig));
        // A key with no valid self-signature at all says nothing about itself:
        // it's unusable, not unrestricted (#824 review).
        let self_signed = direct.is_some() || cert.is_some();

        // Each property from the direct-key signature when it has it, else from
        // the primary user id's certification.
        let expires_at = direct
            .and_then(Signature::key_expiration_time)
            .or_else(|| cert.and_then(Signature::key_expiration_time))
            .map(|d| d.as_secs())
            .filter(|secs| *secs > 0)
            .map(|secs| created_at.saturating_add(i64::from(secs)));
        let primary_flags = direct
            .and_then(key_flags)
            .or_else(|| cert.and_then(key_flags));

        let revoked = key.details.revocation_signatures.iter().any(|sig| {
            sig.typ() == Some(SignatureType::KeyRevocation) && sig.verify_key(primary).is_ok()
        });

        let algorithm = primary.algorithm();
        let mut can_sign =
            self_signed && allows(primary_flags.as_ref(), Use::Sign) && algorithm.can_sign();
        let mut can_encrypt =
            self_signed && allows(primary_flags.as_ref(), Use::Encrypt) && algorithm.can_encrypt();
        let mut decryption_ids = Vec::new();
        // Without a live self-signature the primary may still be the key old mail was encrypted
        // to (#1621 review). Its last known flags decide: the newest verified certification, even
        // of a user id revoked since, so a revocation never adds a decryption key. Only with no
        // flags on any signature does the algorithm decide.
        let encrypted_to_before = !self_signed
            && algorithm.can_encrypt()
            && allows(last_known_flags(key).as_ref(), Use::Encrypt);
        if can_encrypt || encrypted_to_before {
            decryption_ids.push(KeyRef {
                key_id: hex_upper(primary.legacy_key_id().as_ref()),
                fingerprint: format!("{:X}", primary.fingerprint()),
            });
        }

        for sub in &key.public_subkeys {
            // For decryption the newest verified binding (0x18) counts, even
            // when a revocation or an expiry came after it, and even when the
            // key has no valid self-signature left (every user id revoked,
            // #1621 review): the binding is the primary's own word.
            let bound = sub
                .signatures
                .iter()
                .filter(|sig| {
                    sig.typ() == Some(SignatureType::SubkeyBinding)
                        && sig.verify_subkey_binding(primary, &sub.key).is_ok()
                })
                .max_by_key(|sig| created(sig));
            if let Some(bound) = bound {
                if allows(key_flags(bound).as_ref(), Use::Encrypt)
                    && sub.key.algorithm().can_encrypt()
                {
                    decryption_ids.push(KeyRef {
                        key_id: hex_upper(sub.key.legacy_key_id().as_ref()),
                        fingerprint: format!("{:X}", sub.key.fingerprint()),
                    });
                }
            }
            // For use (encrypting to it, signing with it) the key must say something about itself.
            if !self_signed {
                continue;
            }
            let latest = sub
                .signatures
                .iter()
                .filter(|sig| sig.verify_subkey_binding(primary, &sub.key).is_ok())
                .max_by_key(|sig| created(sig));
            let Some(binding) = latest else { continue };
            if binding.typ() != Some(SignatureType::SubkeyBinding) {
                continue; // revoked
            }
            // An expired subkey is retired: GnuPG gives subkeys their own
            // expiry, counted from the subkey's creation (#824 review).
            let sub_created = i64::from(sub.key.created_at().as_secs());
            let expired = binding
                .key_expiration_time()
                .map(|d| d.as_secs())
                .filter(|secs| *secs > 0)
                .is_some_and(|secs| sub_created.saturating_add(i64::from(secs)) <= now);
            if expired {
                continue;
            }
            let flags = key_flags(binding);
            let sub_alg = sub.key.algorithm();
            // A signing subkey counts only with its back-signature (0x19, made
            // by the subkey, embedded in the binding; RFC 9580 §5.2.1), so
            // nobody can bind someone else's signing subkey to their key.
            let back_signed = binding
                .embedded_signature()
                .is_some_and(|back| back.verify_primary_key_binding(&sub.key, primary).is_ok());
            can_sign |= back_signed && allows(flags.as_ref(), Use::Sign) && sub_alg.can_sign();
            can_encrypt |= allows(flags.as_ref(), Use::Encrypt) && sub_alg.can_encrypt();
        }

        Ok(Self {
            fingerprint: format!("{:X}", primary.fingerprint()),
            key_id: hex_upper(primary.legacy_key_id().as_ref()),
            version,
            user_ids,
            primary_user_id,
            created_at,
            expires_at,
            revoked,
            can_encrypt,
            can_sign,
            decryption_ids,
        })
    }
}

#[derive(Clone, Copy)]
pub(crate) enum Use {
    Sign,
    Encrypt,
}

/// The primary key's flags from its newest verified self-certification of any
/// user id (0x10 to 0x13), revoked since or not; `None` if none has flags.
fn last_known_flags(key: &SignedPublicKey) -> Option<KeyFlags> {
    let primary = &key.primary_key;
    key.details
        .users
        .iter()
        .flat_map(|user| {
            user.signatures.iter().filter(move |sig| {
                sig.is_certification()
                    && sig.typ() != Some(SignatureType::CertRevocation)
                    && sig
                        .verify_certification(primary, Tag::UserId, &user.id)
                        .is_ok()
            })
        })
        .filter_map(|sig| key_flags(sig).map(|flags| (created(sig), flags)))
        .max_by_key(|(at, _)| *at)
        .map(|(_, flags)| flags)
}

/// The key flags subpacket in a signature's hashed area, if it has one. Not
/// `Signature::key_flags`, which returns the same empty flags for "no
/// subpacket" and "a subpacket granting nothing".
pub(crate) fn key_flags(sig: &Signature) -> Option<KeyFlags> {
    sig.config()?
        .hashed_subpackets()
        .find_map(|p| match &p.data {
            SubpacketData::KeyFlags(flags) => Some(flags.clone()),
            _ => None,
        })
}

/// Whether key flags allow a use. A signature without a key flags subpacket
/// allows whatever the algorithm can do (RFC 9580 §5.2.3.29); one with an
/// empty subpacket allows nothing.
pub(crate) fn allows(flags: Option<&KeyFlags>, usage: Use) -> bool {
    match flags {
        Some(f) => match usage {
            Use::Sign => f.sign(),
            Use::Encrypt => f.encrypt_comms() || f.encrypt_storage(),
        },
        None => true,
    }
}

pub(crate) fn created(sig: &Signature) -> u32 {
    sig.created().map_or(0, |t| t.as_secs())
}

pub(crate) fn hex_upper(bytes: &[u8]) -> String {
    use std::fmt::Write;
    bytes.iter().fold(String::new(), |mut s, b| {
        let _ = write!(s, "{b:02X}");
        s
    })
}
