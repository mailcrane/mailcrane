//! What a key's verified self-signatures say about it.
//!
//! Only signatures that verify against the primary key count: a user id or
//! subkey someone appended to a key without the key holder's signature is
//! ignored, so it can't be used to attach an address to someone else's key.

use std::fmt;

use pgp::composed::SignedPublicKey;
use pgp::packet::{KeyFlags, Signature, SignatureType};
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
}

impl fmt::Debug for KeyInfo {
    // User ids are personal data, so they never reach logs: only their count.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("KeyInfo")
            .field("fingerprint", &self.fingerprint)
            .field("version", &self.version)
            .field("user_ids", &self.user_ids.len())
            .field("created_at", &self.created_at)
            .field("expires_at", &self.expires_at)
            .field("revoked", &self.revoked)
            .field("can_encrypt", &self.can_encrypt)
            .field("can_sign", &self.can_sign)
            .finish()
    }
}

impl KeyInfo {
    pub(crate) fn from_public(key: &SignedPublicKey) -> Result<Self, KeyError> {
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
        // one first, gives the key's flags and expiry.
        let mut newest_cert: Option<(bool, u32, &Signature)> = None;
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
            }
        }
        let self_sig = newest_cert.map(|(_, _, sig)| sig);

        let expires_at = self_sig
            .and_then(Signature::key_expiration_time)
            .map(|d| d.as_secs())
            .filter(|secs| *secs > 0)
            .map(|secs| created_at.saturating_add(i64::from(secs)));

        let revoked = key.details.revocation_signatures.iter().any(|sig| {
            sig.typ() == Some(SignatureType::KeyRevocation) && sig.verify_key(primary).is_ok()
        });

        let algorithm = primary.algorithm();
        let primary_flags = self_sig.map(Signature::key_flags);
        let mut can_sign = allows(primary_flags.as_ref(), Use::Sign) && algorithm.can_sign();
        let mut can_encrypt =
            allows(primary_flags.as_ref(), Use::Encrypt) && algorithm.can_encrypt();

        for sub in &key.public_subkeys {
            let latest = sub
                .signatures
                .iter()
                .filter(|sig| sig.verify_subkey_binding(primary, &sub.key).is_ok())
                .max_by_key(|sig| created(sig));
            let Some(binding) = latest else { continue };
            if binding.typ() != Some(SignatureType::SubkeyBinding) {
                continue; // revoked
            }
            let flags = binding.key_flags();
            let sub_alg = sub.key.algorithm();
            can_sign |= allows(Some(&flags), Use::Sign) && sub_alg.can_sign();
            can_encrypt |= allows(Some(&flags), Use::Encrypt) && sub_alg.can_encrypt();
        }

        Ok(Self {
            fingerprint: format!("{:X}", primary.fingerprint()),
            key_id: hex_upper(primary.legacy_key_id().as_ref()),
            version,
            user_ids,
            created_at,
            expires_at,
            revoked,
            can_encrypt,
            can_sign,
        })
    }
}

#[derive(Clone, Copy)]
enum Use {
    Sign,
    Encrypt,
}

/// Whether key flags allow a use. A signature without a key flags subpacket
/// allows whatever the algorithm can do (RFC 9580 §5.2.3.29).
fn allows(flags: Option<&KeyFlags>, usage: Use) -> bool {
    match flags {
        Some(f) if *f != KeyFlags::default() => match usage {
            Use::Sign => f.sign(),
            Use::Encrypt => f.encrypt_comms() || f.encrypt_storage(),
        },
        _ => true,
    }
}

fn created(sig: &Signature) -> u32 {
    sig.created().map_or(0, |t| t.as_secs())
}

fn hex_upper(bytes: &[u8]) -> String {
    use std::fmt::Write;
    bytes.iter().fold(String::new(), |mut s, b| {
        let _ = write!(s, "{b:02X}");
        s
    })
}
