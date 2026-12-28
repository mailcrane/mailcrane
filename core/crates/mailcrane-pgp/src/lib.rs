//! OpenPGP keys for Mailcrane, on bytes only (ADR 0010).
//!
//! This crate parses, generates, unlocks and exports OpenPGP keys with rPGP,
//! decrypts and verifies messages ([`decrypt`], [`verify_detached_signature`],
//! [`verify_cleartext`]), and signs and encrypts them for sending
//! ([`sign_detached`], [`encrypt`]).
//! It knows nothing about the database, `SecretStore` or any platform: the
//! core stores what it returns and wraps secret key material at rest.
//!
//! Every input is treated as hostile (AGENTS.md §3): sizes are checked before
//! parsing, nothing here panics on bad bytes, and errors never carry key
//! material, passphrases or user ids.

#![forbid(unsafe_code)]

mod autocrypt;
mod compose;
mod info;
mod read;

use std::fmt;
use std::io::Cursor;

use pgp::composed::{
    ArmorOptions, Deserializable, EncryptionCaps, KeyType, PublicOrSecret, SecretKeyParamsBuilder,
    SignedPublicKey, SignedSecretKey, SubkeyParamsBuilder,
};
use pgp::crypto::ecc_curve::ECCCurve;
use pgp::crypto::hash::HashAlgorithm;
use pgp::ser::Serialize;
use pgp::types::{KeyDetails, Password, S2kParams, SecretParams, StringToKey, Tag};
use zeroize::Zeroizing;

pub use autocrypt::{
    base64_decode, base64_encode, format_header as format_autocrypt, minimal_key,
    parse_header as parse_autocrypt, AutocryptError, AutocryptHeader, HeaderKind, PreferEncrypt,
    MAX_ADDR_BYTES, MAX_KEYDATA_BYTES,
};
pub use compose::{
    can_encrypt_to, can_sign_with, encrypt, recipient_key_ids, sign_detached, ComposeError,
    Detached, MAX_ENCRYPT_BYTES, MAX_RECIPIENT_KEYS, MAX_SIGN_BYTES,
};
pub use info::{KeyInfo, KeyRef};
pub use read::{
    decrypt, names_key, read_unencrypted, recipients, verify_cleartext, verify_detached_signature,
    CleartextVerified, Decrypted, MessageError, RecipientId, Recipients, SignatureStatus,
    Unencrypted, MAX_COMPRESSION_LAYERS, MAX_MESSAGE_BYTES, MAX_PLAINTEXT_BYTES, MAX_VERIFIERS,
};

/// The largest input [`parse_keys`] accepts, checked before parsing.
pub const MAX_INPUT_BYTES: usize = 1024 * 1024;

/// The most keys one input may hold.
pub const MAX_KEYS: usize = 100;

/// The longest user id [`generate`] accepts, in bytes.
pub const MAX_USER_ID_BYTES: usize = 4096;

/// The longest passphrase [`export_secret_locked`] accepts, in bytes.
pub const MAX_PASSPHRASE_BYTES: usize = 1024;

/// The shortest passphrase [`export_secret_locked`] accepts, in bytes.
pub const MIN_PASSPHRASE_BYTES: usize = 8;

/// The most memory an Argon2 S2K (RFC 9580 §3.7.1.4) may ask for before
/// [`unlock`] refuses the key as [`KeyError::TooCostly`], as the exponent of KiB:
/// 2^18 KiB is 256 MiB, four times rPGP's own default for new keys. rPGP's own
/// limit is 2 GiB, more than a phone has to give, so a hostile key file could
/// get the app killed on import; and an exponent of 32 or more overflows in
/// rPGP before its limit is checked.
pub const MAX_ARGON2_MEMORY_EXPONENT: u8 = 18;

/// The most passes an Argon2 S2K may ask for, for the same reason.
pub const MAX_ARGON2_PASSES: u8 = 16;

/// The most passphrase-protected parts (a primary key and its subkeys) one
/// key may hold for [`check_unlock_cost`]: each costs a key derivation, and
/// one key with dozens of subkeys would keep a phone busy for minutes. A
/// user's own key has a handful.
pub const MAX_PROTECTED_PARTS_PER_KEY: usize = 16;

/// The most passphrase-protected parts all the keys of one file may hold
/// together (#2117): a keyring of several of the user's keys goes past one
/// key's cap. An iterated-and-salted S2K part, which the Argon2 work cap
/// doesn't count, hashes up to 65 MB, measured at 0.16 s of SHA-256 on a
/// desktop (a phone is a few times slower), so 64 parts is a bounded wait of
/// about 10 s on a desktop and tens of seconds on a phone with SHA-256. The
/// file picks the hash, and the slowest one it may pick is not measured yet
/// (#2820), so that is the worst case only for SHA-256;
/// [`MAX_PROTECTED_PARTS_PER_KEY`] stops one hostile key using it all.
pub const MAX_PROTECTED_PARTS_PER_FILE: usize = 64;

/// The most Argon2 work, in KiB times passes, one file's protected parts may
/// ask for together: twice the most one part may.
const MAX_ARGON2_WORK: u64 = 2 * (1 << MAX_ARGON2_MEMORY_EXPONENT) * MAX_ARGON2_PASSES as u64;

/// The iteration count byte of the S2K [`export_secret_locked`] writes
/// (RFC 9580 §3.7.1.3): 224 is 16,777,216 bytes hashed, rPGP's default.
const EXPORT_S2K_COUNT: u8 = 224;

/// Why a key couldn't be parsed, generated, unlocked or used.
///
/// No variant carries key material, a passphrase, a user id or rPGP's own
/// error text (which can quote packet contents).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum KeyError {
    /// The input is larger than [`MAX_INPUT_BYTES`].
    #[error("the input is larger than {max} bytes")]
    TooLarge {
        /// The limit.
        max: usize,
    },
    /// The input holds more than [`MAX_KEYS`] keys.
    #[error("the input holds more than {max} keys")]
    TooManyKeys {
        /// The limit.
        max: usize,
    },
    /// The input holds no OpenPGP key (it's empty, or another kind of block).
    #[error("no OpenPGP key found")]
    NoKeys,
    /// The key data is malformed.
    #[error("the key data is malformed")]
    Malformed,
    /// The key needs its passphrase to be unlocked.
    #[error("the key is protected with a passphrase")]
    PassphraseRequired,
    /// The passphrase is wrong.
    #[error("the passphrase is wrong")]
    WrongPassphrase,
    /// A new passphrase is empty.
    #[error("the passphrase is empty")]
    PassphraseEmpty,
    /// A new passphrase is shorter than [`MIN_PASSPHRASE_BYTES`].
    #[error("the passphrase is too short")]
    PassphraseTooShort,
    /// A new passphrase is longer than [`MAX_PASSPHRASE_BYTES`].
    #[error("the passphrase is too long")]
    PassphraseTooLong,
    /// The key has no secret part.
    #[error("the key has no secret part")]
    NoSecret,
    /// Part of the secret key is a stub without key material, as GnuPG's
    /// `--export-secret-subkeys` writes (S2K type 101, "gnu-dummy").
    #[error("part of the secret key is missing (a GnuPG stub)")]
    StubbedSecret,
    /// The key's Argon2 passphrase protection asks for more memory or passes
    /// than [`MAX_ARGON2_MEMORY_EXPONENT`] and [`MAX_ARGON2_PASSES`] allow: it
    /// can't be unlocked on a phone, whatever the passphrase (#2116).
    #[error("the passphrase protection needs more memory or time than a phone has")]
    TooCostly,
    /// Every protected part of one file is within [`MAX_ARGON2_MEMORY_EXPONENT`]
    /// and [`MAX_ARGON2_PASSES`], but together they ask for more Argon2 work
    /// than twice one part's most: fewer passes on each part, or fewer
    /// protected parts, would fit (#2116).
    #[error("the file's keys together need more passphrase work than a phone has")]
    TooCostlyTogether,
    /// Something this version doesn't support.
    #[error("not supported: {what}")]
    Unsupported {
        /// What isn't supported, in a few words.
        what: &'static str,
    },
    /// Two copies to merge are of different keys.
    #[error("the two copies are of different keys")]
    DifferentKey,
    /// A user id for a new key is empty, too long, or holds a control character.
    #[error("the user id isn't usable")]
    BadUserId,
    /// Generating a key failed.
    #[error("generating the key failed")]
    Generate,
    /// Signing or serialising failed.
    #[error("the key operation failed")]
    Operation,
}

/// What a parsed key holds of its secret part.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SecretState {
    /// A public key only.
    None,
    /// A secret key, not protected with a passphrase.
    Unlocked,
    /// A secret key protected with a passphrase.
    Locked,
    /// A secret key with parts that are GnuPG stubs (no key material).
    Stubbed,
}

/// A key from [`parse_keys`]: public, or secret and possibly still locked.
pub struct ParsedKey {
    key: PublicOrSecret,
    info: KeyInfo,
    secret: SecretState,
}

impl ParsedKey {
    /// What the key's verified self-signatures say about it.
    pub fn info(&self) -> &KeyInfo {
        &self.info
    }

    /// Every user id packet in the key, verified or not, byte-exact. For
    /// checks that must see what's stored, not only what counts (#857 review).
    pub fn all_user_ids(&self) -> Vec<Vec<u8>> {
        let details = match &self.key {
            PublicOrSecret::Public(k) => &k.details,
            PublicOrSecret::Secret(k) => &k.details,
        };
        details.users.iter().map(|u| u.id.id().to_vec()).collect()
    }

    /// What it holds of its secret part.
    pub fn secret_state(&self) -> SecretState {
        self.secret
    }

    /// The transferable public key, in binary form (no secret material).
    pub fn public_key_bytes(&self) -> Result<Vec<u8>, KeyError> {
        let public = match &self.key {
            PublicOrSecret::Public(k) => k.clone(),
            PublicOrSecret::Secret(k) => k.to_public_key(),
        };
        public.to_bytes().map_err(|_| KeyError::Operation)
    }
}

impl fmt::Debug for ParsedKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ParsedKey")
            .field("fingerprint", &self.info.fingerprint)
            .field("secret", &self.secret)
            .finish_non_exhaustive()
    }
}

/// An unlocked secret key: the transferable secret key without passphrase
/// protection, as bytes that are zeroed when dropped.
///
/// Its `Debug` prints only the fingerprint. It has no `Clone`, `Display` or
/// `Serialize`, so it can't be copied or written out by accident.
pub struct SecretKeyMaterial {
    bytes: Zeroizing<Vec<u8>>,
    info: KeyInfo,
}

impl SecretKeyMaterial {
    /// What the key's verified self-signatures say about it.
    pub fn info(&self) -> &KeyInfo {
        &self.info
    }

    /// The unlocked transferable secret key, for wrapping at rest. Use the
    /// bytes straight away; don't copy them into anything that outlives the call.
    pub fn expose(&self) -> &[u8] {
        &self.bytes
    }

    /// Rebuild from bytes that [`SecretKeyMaterial::expose`] returned (after
    /// unwrapping them). The key is parsed again, so its info is fresh.
    pub fn from_unwrapped(bytes: Zeroizing<Vec<u8>>) -> Result<Self, KeyError> {
        let key = parse_secret(&bytes)?;
        if secret_state(&key) != SecretState::Unlocked {
            return Err(KeyError::Malformed);
        }
        let info = KeyInfo::from_public(&key.to_public_key())?;
        Ok(Self { bytes, info })
    }

    /// The transferable public key, in binary form.
    pub fn public_key_bytes(&self) -> Result<Vec<u8>, KeyError> {
        parse_secret(&self.bytes)?
            .to_public_key()
            .to_bytes()
            .map_err(|_| KeyError::Operation)
    }

    /// This secret key with the self-signatures, user ids and subkeys of
    /// `public` (binary: the stored public key after [`merge_public`]), so the
    /// wrapped copy says what the stored public row says: a revocation or a
    /// renewed expiry already stored survives an import of an older secret
    /// backup (#857 review). Subkeys `public` has whose secret this key lacks
    /// are kept as public subkeys; secret subkeys `public` doesn't list keep
    /// their own signatures.
    pub fn with_public_signatures(&self, public: &[u8]) -> Result<Self, KeyError> {
        let mut key = parse_secret(&self.bytes)?;
        let public =
            SignedPublicKey::from_bytes(Cursor::new(public)).map_err(|_| KeyError::Malformed)?;
        if public.primary_key.fingerprint() != key.primary_key.fingerprint() {
            return Err(KeyError::DifferentKey);
        }
        key.details = public.details;
        key.public_subkeys.clear();
        for sub in public.public_subkeys {
            match key
                .secret_subkeys
                .iter_mut()
                .find(|s| s.key.fingerprint() == sub.key.fingerprint())
            {
                Some(secret) => secret.signatures = sub.signatures,
                None => key.public_subkeys.push(sub),
            }
        }
        let bytes = Zeroizing::new(key.to_bytes().map_err(|_| KeyError::Operation)?);
        Self::from_unwrapped(bytes)
    }

    /// A detached signature over `data` by the primary key (SHA-256), in
    /// binary form. Used to check that a stored key still works.
    pub fn sign_detached(&self, data: &[u8]) -> Result<Vec<u8>, KeyError> {
        let key = parse_secret(&self.bytes)?;
        let sig = pgp::composed::DetachedSignature::sign_binary_data(
            rand::rngs::OsRng,
            &key.primary_key,
            &Password::empty(),
            HashAlgorithm::Sha256,
            data,
        )
        .map_err(|_| KeyError::Operation)?;
        sig.to_bytes().map_err(|_| KeyError::Operation)
    }
}

impl fmt::Debug for SecretKeyMaterial {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SecretKeyMaterial")
            .field("fingerprint", &self.info.fingerprint)
            .finish_non_exhaustive()
    }
}

/// Parses one or more keys, armored or binary, public or secret.
///
/// The input is refused before parsing if it's larger than
/// [`MAX_INPUT_BYTES`], and parsing stops past [`MAX_KEYS`] keys. Text before
/// the armor header, CRLF line endings and a missing armor checksum are
/// accepted; anything that isn't a key block, or holds no key, is an error.
pub fn parse_keys(input: &[u8]) -> Result<Vec<ParsedKey>, KeyError> {
    if input.len() > MAX_INPUT_BYTES {
        return Err(KeyError::TooLarge {
            max: MAX_INPUT_BYTES,
        });
    }
    let input = skip_to_armor(input);
    let (iter, _headers) =
        PublicOrSecret::from_reader_many(Cursor::new(input)).map_err(|_| KeyError::Malformed)?;
    let mut keys = Vec::new();
    for item in iter {
        if keys.len() >= MAX_KEYS {
            return Err(KeyError::TooManyKeys { max: MAX_KEYS });
        }
        let key = item.map_err(|_| KeyError::Malformed)?;
        keys.push(parsed(key)?);
    }
    if keys.is_empty() {
        return Err(KeyError::NoKeys);
    }
    Ok(keys)
}

/// Unlocks a parsed secret key with its passphrase (or none, for a key that
/// isn't protected), giving the unlocked material to wrap at rest.
///
/// The passphrase is only read here, and the caller drops it afterwards.
pub fn unlock(key: ParsedKey, passphrase: Option<&[u8]>) -> Result<SecretKeyMaterial, KeyError> {
    let mut secret = match key.key {
        PublicOrSecret::Secret(k) => k,
        PublicOrSecret::Public(_) => return Err(KeyError::NoSecret),
    };
    match key.secret {
        SecretState::Stubbed => return Err(KeyError::StubbedSecret),
        SecretState::Locked if passphrase.is_none() => return Err(KeyError::PassphraseRequired),
        _ => {}
    }
    check_s2k_cost(&secret)?;
    let password = passphrase.map_or_else(Password::empty, Password::from);
    secret
        .primary_key
        .remove_password(&password)
        .map_err(unlock_error)?;
    for sub in &mut secret.secret_subkeys {
        sub.key.remove_password(&password).map_err(unlock_error)?;
    }
    let bytes = Zeroizing::new(secret.to_bytes().map_err(|_| KeyError::Operation)?);
    Ok(SecretKeyMaterial {
        bytes,
        info: key.info,
    })
}

/// Whether `passphrase` may protect an export: empty is `PassphraseEmpty`,
/// over [`MAX_PASSPHRASE_BYTES`] `PassphraseTooLong`, under
/// [`MIN_PASSPHRASE_BYTES`] `PassphraseTooShort`. [`export_secret_locked`]
/// checks it too; a caller checks it first to refuse before unwrapping.
pub fn check_new_passphrase(passphrase: &[u8]) -> Result<(), KeyError> {
    if passphrase.is_empty() {
        return Err(KeyError::PassphraseEmpty);
    }
    if passphrase.len() > MAX_PASSPHRASE_BYTES {
        return Err(KeyError::PassphraseTooLong);
    }
    if passphrase.len() < MIN_PASSPHRASE_BYTES {
        return Err(KeyError::PassphraseTooShort);
    }
    Ok(())
}

/// The unlocked key in `key`, protected again with `passphrase` and
/// ASCII-armored, for the user to keep as a backup or move to another app.
///
/// The primary key and every secret subkey are encrypted with AES-256 under
/// an iterated and salted SHA-256 S2K (RFC 9580 §3.7.1.3, S2K usage 254), each
/// with its own salt and IV. The passphrase is used as the bytes given (no
/// normalisation: the NFC and NFD forms of the same text are different
/// passphrases). It's checked before any S2K work: empty is
/// `PassphraseEmpty`, under [`MIN_PASSPHRASE_BYTES`] `PassphraseTooShort`,
/// over [`MAX_PASSPHRASE_BYTES`] `PassphraseTooLong`. There is no export
/// without a passphrase.
pub fn export_secret_locked(
    key: &SecretKeyMaterial,
    passphrase: &[u8],
) -> Result<Zeroizing<Vec<u8>>, KeyError> {
    check_new_passphrase(passphrase)?;
    let mut secret = parse_secret(&key.bytes)?;
    let password = Password::from(passphrase);
    secret
        .primary_key
        .set_password_with_s2k(&password, export_s2k())
        .map_err(lock_error)?;
    for sub in &mut secret.secret_subkeys {
        sub.key
            .set_password_with_s2k(&password, export_s2k())
            .map_err(lock_error)?;
    }
    secret
        .to_armored_bytes(ArmorOptions::default())
        .map(Zeroizing::new)
        .map_err(|_| KeyError::Operation)
}

/// A fresh S2K for [`export_secret_locked`]: its own salt and IV.
fn export_s2k() -> S2kParams {
    use pgp::crypto::sym::SymmetricKeyAlgorithm;
    use rand::RngCore;
    let sym_alg = SymmetricKeyAlgorithm::AES256;
    let mut iv = vec![0u8; sym_alg.block_size()];
    rand::rngs::OsRng.fill_bytes(&mut iv);
    S2kParams::Cfb {
        sym_alg,
        s2k: StringToKey::new_iterated(rand::rngs::OsRng, HashAlgorithm::Sha256, EXPORT_S2K_COUNT),
        iv: iv.into(),
    }
}

/// A key rPGP can't encrypt (a v2, v3 or v5 key) is `Unsupported`; anything
/// else is a failed operation.
fn lock_error(e: pgp::errors::Error) -> KeyError {
    match e {
        pgp::errors::Error::Unimplemented { .. } | pgp::errors::Error::Unsupported { .. } => {
            KeyError::Unsupported {
                what: "protecting this kind of key",
            }
        }
        _ => KeyError::Operation,
    }
}

/// Refuses a key whose Argon2 S2K asks for more than
/// [`MAX_ARGON2_MEMORY_EXPONENT`] or [`MAX_ARGON2_PASSES`], before any key is
/// derived: a hostile file must not get the app killed for its memory.
fn check_s2k_cost(key: &SignedSecretKey) -> Result<(), KeyError> {
    for s2k in protected_parts(key) {
        if let Some(StringToKey::Argon2 { t, m_enc, .. }) = s2k {
            if *m_enc > MAX_ARGON2_MEMORY_EXPONENT || *t > MAX_ARGON2_PASSES {
                return Err(KeyError::TooCostly);
            }
        }
    }
    Ok(())
}

/// The S2K of each passphrase-protected part of `key` (`None` for a legacy
/// one without an S2K specifier).
fn protected_parts(key: &SignedSecretKey) -> impl Iterator<Item = Option<&StringToKey>> {
    std::iter::once(key.primary_key.secret_params())
        .chain(key.secret_subkeys.iter().map(|s| s.key.secret_params()))
        .filter_map(|params| {
            let SecretParams::Encrypted(enc) = params else {
                return None;
            };
            match enc.string_to_key_params() {
                S2kParams::Cfb { s2k, .. }
                | S2kParams::MalleableCfb { s2k, .. }
                | S2kParams::Aead { s2k, .. } => Some(Some(s2k)),
                S2kParams::LegacyCfb { .. } => Some(None),
                S2kParams::Unprotected => None,
            }
        })
}

/// Whether unlocking every key in `keys` (one file) costs no more than a
/// phone can give: each part within [`MAX_ARGON2_MEMORY_EXPONENT`] and
/// [`MAX_ARGON2_PASSES`], at most [`MAX_PROTECTED_PARTS_PER_KEY`] protected
/// parts in one key and [`MAX_PROTECTED_PARTS_PER_FILE`] in all, and twice
/// one part's most Argon2 work in all. `TooCostly` for one part's memory or
/// passes, `TooCostlyTogether` for the work in all, `Unsupported` for either
/// count; all are checked before any key derivation, so a hostile
/// file can't hang an import.
pub fn check_unlock_cost(keys: &[ParsedKey]) -> Result<(), KeyError> {
    let mut parts = 0usize;
    let mut work = 0u64;
    for key in keys {
        let PublicOrSecret::Secret(secret) = &key.key else {
            continue;
        };
        check_s2k_cost(secret)?;
        let mut in_key = 0usize;
        for s2k in protected_parts(secret) {
            in_key += 1;
            if in_key > MAX_PROTECTED_PARTS_PER_KEY {
                return Err(KeyError::Unsupported {
                    what: "this many passphrase-protected keys in one file",
                });
            }
            parts += 1;
            if let Some(StringToKey::Argon2 { t, m_enc, .. }) = s2k {
                work = work.saturating_add((1u64 << m_enc) * u64::from(*t));
            }
        }
    }
    if parts > MAX_PROTECTED_PARTS_PER_FILE {
        return Err(KeyError::Unsupported {
            what: "this many passphrase-protected keys in one file",
        });
    }
    if work > MAX_ARGON2_WORK {
        return Err(KeyError::TooCostlyTogether);
    }
    Ok(())
}

/// Generates a new key for `user_id`: an Ed25519 primary key for signing and
/// certifying, with a Cv25519 encryption subkey, OpenPGP v4, never expiring.
///
/// The user id is data (AGENTS.md §4), but it must be non-empty, at most
/// [`MAX_USER_ID_BYTES`] long and free of control characters.
pub fn generate(user_id: &str) -> Result<SecretKeyMaterial, KeyError> {
    if user_id.is_empty()
        || user_id.len() > MAX_USER_ID_BYTES
        || user_id.chars().any(char::is_control)
    {
        return Err(KeyError::BadUserId);
    }
    let mut encrypt = SubkeyParamsBuilder::default();
    encrypt
        .key_type(KeyType::ECDH(ECCCurve::Curve25519Legacy))
        .can_sign(false)
        .can_encrypt(EncryptionCaps::All)
        .can_authenticate(false);
    let mut params = SecretKeyParamsBuilder::default();
    params
        .key_type(KeyType::Ed25519Legacy)
        .can_certify(true)
        .can_sign(true)
        .can_encrypt(EncryptionCaps::None)
        .primary_user_id(user_id.to_owned())
        .subkeys(vec![encrypt.build().map_err(|_| KeyError::Generate)?]);
    let key = params
        .build()
        .map_err(|_| KeyError::Generate)?
        .generate(rand::rngs::OsRng)
        .map_err(|_| KeyError::Generate)?;
    let info = KeyInfo::from_public(&key.to_public_key())?;
    let bytes = Zeroizing::new(key.to_bytes().map_err(|_| KeyError::Operation)?);
    Ok(SecretKeyMaterial { bytes, info })
}

/// The transferable public key in `public_key` (binary), ASCII-armored.
pub fn public_armored(public_key: &[u8]) -> Result<String, KeyError> {
    SignedPublicKey::from_bytes(Cursor::new(public_key))
        .map_err(|_| KeyError::Malformed)?
        .to_armored_string(ArmorOptions::default())
        .map_err(|_| KeyError::Operation)
}

/// What the verified self-signatures of a binary transferable public key say.
pub fn public_key_info(public_key: &[u8]) -> Result<KeyInfo, KeyError> {
    let key =
        SignedPublicKey::from_bytes(Cursor::new(public_key)).map_err(|_| KeyError::Malformed)?;
    KeyInfo::from_public(&key)
}

/// [`public_key_info`] as of `now` (Unix seconds) rather than the clock.
pub fn public_key_info_at(public_key: &[u8], now: i64) -> Result<KeyInfo, KeyError> {
    let key =
        SignedPublicKey::from_bytes(Cursor::new(public_key)).map_err(|_| KeyError::Malformed)?;
    KeyInfo::from_public_at(&key, now)
}

/// Merges a newly received copy of a key into the stored one (both binary
/// transferable public keys of the same primary key) and returns the merged
/// key, binary. Merging a key with itself cleans it.
///
/// It's a union of what the key holder signed: every self-signature, user id
/// and subkey of either copy that verifies against the primary key is kept,
/// so an older or stripped copy (from an attachment, an Autocrypt header or a
/// keyserver) can never erase a revocation, a renewed expiry or a subkey
/// already stored (#824 review). Everything else is dropped: signatures that
/// don't verify against the primary key (third-party certifications, junk),
/// and user ids, attributes and subkeys left with no verified signature. They
/// would have no effect when read anyway, and keeping them would let anyone
/// pad a stored key until it can't be merged any more, locking out a later
/// revocation (certificate flooding, #857 review). A merged key larger than
/// [`MAX_INPUT_BYTES`] is refused.
pub fn merge_public(stored: &[u8], incoming: &[u8]) -> Result<Vec<u8>, KeyError> {
    for input in [stored, incoming] {
        if input.len() > MAX_INPUT_BYTES {
            return Err(KeyError::TooLarge {
                max: MAX_INPUT_BYTES,
            });
        }
    }
    let mut merged =
        SignedPublicKey::from_bytes(Cursor::new(stored)).map_err(|_| KeyError::Malformed)?;
    let new =
        SignedPublicKey::from_bytes(Cursor::new(incoming)).map_err(|_| KeyError::Malformed)?;
    if merged.primary_key.fingerprint() != new.primary_key.fingerprint() {
        return Err(KeyError::DifferentKey);
    }
    fn add_all<T: PartialEq>(into: &mut Vec<T>, from: Vec<T>) {
        for item in from {
            if !into.contains(&item) {
                into.push(item);
            }
        }
    }
    add_all(
        &mut merged.details.revocation_signatures,
        new.details.revocation_signatures,
    );
    add_all(
        &mut merged.details.direct_signatures,
        new.details.direct_signatures,
    );
    for user in new.details.users {
        match merged.details.users.iter_mut().find(|u| u.id == user.id) {
            Some(known) => add_all(&mut known.signatures, user.signatures),
            None => merged.details.users.push(user),
        }
    }
    for attr in new.details.user_attributes {
        match merged
            .details
            .user_attributes
            .iter_mut()
            .find(|a| a.attr == attr.attr)
        {
            Some(known) => add_all(&mut known.signatures, attr.signatures),
            None => merged.details.user_attributes.push(attr),
        }
    }
    for sub in new.public_subkeys {
        match merged
            .public_subkeys
            .iter_mut()
            .find(|s| s.key.fingerprint() == sub.key.fingerprint())
        {
            Some(known) => add_all(&mut known.signatures, sub.signatures),
            None => merged.public_subkeys.push(sub),
        }
    }
    keep_self_signed(&mut merged);
    let bytes = merged.to_bytes().map_err(|_| KeyError::Operation)?;
    if bytes.len() > MAX_INPUT_BYTES {
        return Err(KeyError::TooLarge {
            max: MAX_INPUT_BYTES,
        });
    }
    Ok(bytes)
}

/// Keeps only what the primary key itself signed: the same checks [`KeyInfo`]
/// reads with, so what's dropped never counted.
fn keep_self_signed(key: &mut SignedPublicKey) {
    let primary = key.primary_key.clone();
    key.details
        .revocation_signatures
        .retain(|sig| sig.verify_key(&primary).is_ok());
    key.details
        .direct_signatures
        .retain(|sig| sig.verify_key(&primary).is_ok());
    for user in &mut key.details.users {
        let id = user.id.clone();
        user.signatures
            .retain(|sig| sig.verify_certification(&primary, Tag::UserId, &id).is_ok());
    }
    key.details.users.retain(|u| !u.signatures.is_empty());
    for attr in &mut key.details.user_attributes {
        let a = attr.attr.clone();
        attr.signatures.retain(|sig| {
            sig.verify_certification(&primary, Tag::UserAttribute, &a)
                .is_ok()
        });
    }
    key.details
        .user_attributes
        .retain(|a| !a.signatures.is_empty());
    for sub in &mut key.public_subkeys {
        let subkey = sub.key.clone();
        sub.signatures
            .retain(|sig| sig.verify_subkey_binding(&primary, &subkey).is_ok());
    }
    key.public_subkeys.retain(|s| !s.signatures.is_empty());
}

/// Checks a detached signature (binary) over `data` against the primary key
/// of `public_key` (binary).
pub fn verify_detached(public_key: &[u8], data: &[u8], signature: &[u8]) -> Result<(), KeyError> {
    let key =
        SignedPublicKey::from_bytes(Cursor::new(public_key)).map_err(|_| KeyError::Malformed)?;
    let sig = pgp::composed::DetachedSignature::from_bytes(Cursor::new(signature))
        .map_err(|_| KeyError::Malformed)?;
    sig.verify(&key.primary_key, data)
        .map_err(|_| KeyError::Operation)
}

fn parsed(key: PublicOrSecret) -> Result<ParsedKey, KeyError> {
    let (info, secret) = match &key {
        PublicOrSecret::Public(k) => (KeyInfo::from_public(k)?, SecretState::None),
        PublicOrSecret::Secret(k) => (KeyInfo::from_public(&k.to_public_key())?, secret_state(k)),
    };
    Ok(ParsedKey { key, info, secret })
}

fn parse_secret(bytes: &[u8]) -> Result<SignedSecretKey, KeyError> {
    SignedSecretKey::from_bytes(Cursor::new(bytes)).map_err(|_| KeyError::Malformed)
}

/// How a secret key's parts are protected: any stub wins, then any passphrase.
fn secret_state(key: &SignedSecretKey) -> SecretState {
    let parts = std::iter::once(key.primary_key.secret_params())
        .chain(key.secret_subkeys.iter().map(|s| s.key.secret_params()));
    let mut state = SecretState::Unlocked;
    for params in parts {
        match params {
            SecretParams::Plain(_) => {}
            SecretParams::Encrypted(enc) => {
                if is_stub(enc.string_to_key_params()) {
                    return SecretState::Stubbed;
                }
                state = SecretState::Locked;
            }
        }
    }
    state
}

/// A failed unlock: a protection this version can't open (an S2K or cipher
/// rPGP doesn't support) is `Unsupported`, so nobody keeps retyping a right
/// passphrase (#824 review); anything else is a wrong passphrase.
fn unlock_error(e: pgp::errors::Error) -> KeyError {
    match e {
        pgp::errors::Error::Unsupported { .. } => KeyError::Unsupported {
            what: "the protection on this secret key",
        },
        _ => KeyError::WrongPassphrase,
    }
}

/// GnuPG's stubs use the private S2K type 101 ("gnu-dummy").
fn is_stub(params: &S2kParams) -> bool {
    match params {
        S2kParams::Cfb { s2k, .. } | S2kParams::MalleableCfb { s2k, .. } => {
            matches!(s2k, StringToKey::Private { .. })
        }
        S2kParams::Aead { s2k, .. } => matches!(s2k, StringToKey::Private { .. }),
        _ => false,
    }
}

/// Skips any text before an armor header, so a key pasted with a line or
/// two of explanation above it still parses, and a leading UTF-8 byte order
/// mark (which Windows editors write to `.asc` files). The text above counts
/// as text when it's valid UTF-8 and the header starts a line, whatever its
/// first byte (#824 review: "Мой ключ:" starts with a high-bit byte). Binary
/// input is left alone: a binary packet is almost never valid UTF-8 up to a
/// line that begins with an armor header.
pub(crate) fn skip_to_armor(input: &[u8]) -> &[u8] {
    const BOM: &[u8] = b"\xEF\xBB\xBF";
    const HEADER: &[u8] = b"-----BEGIN PGP ";
    let input = input.strip_prefix(BOM).unwrap_or(input);
    let at = input
        .windows(HEADER.len())
        .enumerate()
        .filter(|(_, w)| *w == HEADER)
        .map(|(at, _)| at)
        .find(|&at| at == 0 || input.get(at - 1) == Some(&b'\n'));
    match at {
        Some(at) if std::str::from_utf8(input.get(..at).unwrap_or_default()).is_ok() => {
            input.get(at..).unwrap_or(input)
        }
        _ => input,
    }
}

#[cfg(test)]
mod tests;
