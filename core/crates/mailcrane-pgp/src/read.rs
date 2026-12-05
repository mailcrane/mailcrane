//! Reading OpenPGP messages: decrypt, and check signatures (#526, ADR 0010).
//!
//! Every input is hostile (AGENTS.md §3). Sizes are checked before parsing,
//! the plaintext is read through a limit (a small compressed packet can hold
//! gigabytes of zeros), and at most [`MAX_COMPRESSION_LAYERS`] compressed
//! layers are opened. Decrypted text lives only in [`Decrypted`], zeroed when
//! dropped (and every buffer it grew through is zeroed too); nothing here
//! writes it anywhere or puts it in an error.

use std::fmt;
use std::io::{Cursor, Read};

use pgp::composed::{
    CleartextSignedMessage, Deserializable, DetachedSignature, Edata, Esk, Message,
    SignedPublicKey, SignedPublicSubKey, SignedSecretKey,
};
use pgp::crypto::hash::HashAlgorithm;
use pgp::packet::{PublicKey, PublicSubkey, Signature, SignatureType};
use pgp::types::{KeyDetails, Password, VerifyingKey};
use zeroize::Zeroizing;

use crate::info::{allows, created, hex_upper, key_flags, Use};
use crate::{KeyInfo, SecretKeyMaterial};

/// The largest message (armored or binary) accepted, checked before parsing.
pub const MAX_MESSAGE_BYTES: usize = 32 * 1024 * 1024;

/// The largest plaintext a message may decrypt or decompress to.
pub const MAX_PLAINTEXT_BYTES: usize = 32 * 1024 * 1024;

/// The most compressed layers opened inside one message (RFC 9580 §5.6). One
/// is what every implementation writes; a second is allowed for a compressed
/// message signed and compressed again.
pub const MAX_COMPRESSION_LAYERS: usize = 2;

/// The most public keys a signature is checked against in one call.
pub const MAX_VERIFIERS: usize = 100;

/// Why a message couldn't be read.
///
/// No variant carries message text, key material or rPGP's own error text
/// (which can quote packet contents).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum MessageError {
    /// The message is larger than [`MAX_MESSAGE_BYTES`].
    #[error("the message is larger than {max} bytes")]
    TooLarge {
        /// The limit.
        max: usize,
    },
    /// The plaintext is larger than [`MAX_PLAINTEXT_BYTES`].
    #[error("the message's plaintext is larger than {max} bytes")]
    PlaintextTooLarge {
        /// The limit.
        max: usize,
    },
    /// More than [`MAX_COMPRESSION_LAYERS`] compressed layers.
    #[error("the message nests too many compressed layers")]
    TooDeep,
    /// More than [`MAX_VERIFIERS`] public keys were given.
    #[error("more than {max} keys to check signatures against")]
    TooManyKeys {
        /// The limit.
        max: usize,
    },
    /// The message data is malformed.
    #[error("the message data is malformed")]
    Malformed,
    /// The message isn't encrypted.
    #[error("the message isn't encrypted")]
    NotEncrypted,
    /// None of the given secret keys can decrypt it.
    #[error("none of your keys can decrypt this message")]
    NoKey,
    /// It's encrypted only with a password: it has session keys sealed with
    /// a passphrase (RFC 9580 §5.3) and none sealed to a public key (§5.1),
    /// so no secret key can open it (#1429).
    #[error("the message is encrypted only with a password")]
    PassphraseOnly,
    /// The encrypted data was changed in transit, or decryption failed
    /// part-way (the integrity check, MDC or AEAD, didn't hold).
    #[error("the encrypted data is damaged or was changed")]
    Integrity,
    /// Encrypted data in a message read as not encrypted (at its top, or
    /// under a compressed or signed layer), or inside an encryption already
    /// opened (#1656 review). Its ciphertext is never returned as plaintext.
    /// Nothing writes encrypted data under a signature or inside another
    /// encryption.
    #[error("the message holds encrypted data inside")]
    EncryptedInside,
    /// Something this version doesn't support (such as BZip2 compression).
    #[error("not supported: {what}")]
    Unsupported {
        /// What isn't supported, in a few words.
        what: &'static str,
    },
}

/// What a signature says, checked against the public keys given.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SignatureStatus {
    /// It verifies, by a key that was valid when it was made.
    Valid {
        /// The signer's primary key fingerprint, upper-case hex.
        fingerprint: String,
    },
    /// It verifies, but the key had expired when the signature was made.
    ExpiredKey {
        /// The signer's primary key fingerprint.
        fingerprint: String,
    },
    /// It verifies, but the key (or the signing subkey) is revoked.
    RevokedKey {
        /// The signer's primary key fingerprint.
        fingerprint: String,
    },
    /// It verifies, but the signature itself has expired (its Signature
    /// Expiration Time, RFC 9580 §5.2.3.18, has passed): the signer said
    /// not to trust it any more (#898 review).
    Expired {
        /// The signer's primary key fingerprint.
        fingerprint: String,
    },
    /// It verifies, but over a hash that's no longer safe for signatures
    /// (MD5, SHA-1, RIPEMD-160; RFC 9580 §9.5): a collision could make it
    /// verify over other content, so it isn't valid (#898 review).
    WeakHash {
        /// The signer's primary key fingerprint.
        fingerprint: String,
    },
    /// The key is known, and the signature doesn't verify: the content or
    /// the signature was changed.
    Bad {
        /// The claimed signer's primary key fingerprint.
        fingerprint: String,
    },
    /// The key is known, but the signature can't be checked: its hash or
    /// public-key algorithm isn't one this build verifies. Nothing is known
    /// about it, so it never outranks a signature that verifies (#1669).
    Unverifiable {
        /// The claimed signer's primary key fingerprint.
        fingerprint: String,
    },
    /// None of the given keys made it.
    UnknownKey {
        /// The issuer it names, upper-case hex: a fingerprint when the
        /// signature has one, else a 64-bit key id; `None` if it names neither.
        issuer: Option<String>,
    },
}

/// A decrypted message. The plaintext is zeroed when this is dropped, and
/// `Debug` never prints it.
pub struct Decrypted {
    plaintext: Zeroizing<Vec<u8>>,
    decrypted_with: String,
    signatures: Vec<SignatureStatus>,
    signed: bool,
}

impl Decrypted {
    /// The literal data: for PGP/MIME, the inner MIME entity (RFC 3156 §4).
    /// Use it in memory; don't store it (ADR 0010's plaintext rules).
    pub fn plaintext(&self) -> &[u8] {
        &self.plaintext
    }

    /// The primary key fingerprint of the secret key that decrypted it.
    pub fn decrypted_with(&self) -> &str {
        &self.decrypted_with
    }

    /// The signatures inside the encryption (signed, then encrypted), each
    /// checked. Empty when it wasn't signed inside, or when no signature
    /// could be evaluated (see [`Decrypted::is_signed`]).
    pub fn signatures(&self) -> &[SignatureStatus] {
        &self.signatures
    }

    /// Whether it was signed inside at all, even when none of its signatures
    /// could be evaluated (one with a hash algorithm rPGP can't compute is
    /// left out of [`Decrypted::signatures`]).
    pub fn is_signed(&self) -> bool {
        self.signed
    }
}

impl fmt::Debug for Decrypted {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Decrypted")
            .field("plaintext_len", &self.plaintext.len())
            .field("decrypted_with", &self.decrypted_with)
            .field("signatures", &self.signatures)
            .field("signed", &self.signed)
            .finish()
    }
}

/// An OpenPGP message that wasn't encrypted (`gpg --store` or `gpg --sign`):
/// its literal data, zeroed when this is dropped, and its checked signatures.
/// `Debug` never prints the text.
pub struct Unencrypted {
    plaintext: Zeroizing<Vec<u8>>,
    signatures: Vec<SignatureStatus>,
    signed: bool,
}

impl Unencrypted {
    /// The literal data (RFC 9580 §5.9).
    pub fn plaintext(&self) -> &[u8] {
        &self.plaintext
    }

    /// Each signature over it, one-pass (RFC 9580 §10.3) or placed before the
    /// literal, checked. Empty when it wasn't signed, or when no signature
    /// could be evaluated (see [`Unencrypted::is_signed`]).
    pub fn signatures(&self) -> &[SignatureStatus] {
        &self.signatures
    }

    /// Whether the message was signed at all, even when none of its
    /// signatures could be evaluated (one with a hash algorithm rPGP can't
    /// compute is left out of [`Unencrypted::signatures`]).
    pub fn is_signed(&self) -> bool {
        self.signed
    }
}

impl fmt::Debug for Unencrypted {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Unencrypted")
            .field("plaintext_len", &self.plaintext.len())
            .field("signatures", &self.signatures)
            .field("signed", &self.signed)
            .finish()
    }
}

/// A cleartext-signed text (inline PGP, RFC 9580 §7), with its signatures.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CleartextVerified {
    /// The text as signed, dash-escaping removed. It's data (AGENTS.md §4).
    pub text: String,
    /// Each signature, checked.
    pub signatures: Vec<SignatureStatus>,
}

/// Who an encrypted message is sealed to: the recipients its public-key
/// session key packets name (RFC 9580 §5.1). Anyone who receives the
/// message can read these without a key.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Recipients {
    /// The recipients named, in the message's order.
    pub ids: Vec<RecipientId>,
    /// Whether a packet leaves its recipient out (a v3 wildcard key id of
    /// zeros, or a v6 packet with no fingerprint): it could be any key.
    pub anonymous: bool,
}

/// A recipient a public-key session key packet names, upper-case hex.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecipientId {
    /// A v3 packet's 64-bit key id (RFC 9580 §5.1.1).
    KeyId(String),
    /// A v6 packet's fingerprint (RFC 9580 §5.1.2).
    Fingerprint(String),
}

/// Reads who `message` (armored or binary) is encrypted to, from its packet
/// headers, without any key (#1433), so only the secret keys it names need
/// to be unlocked.
///
/// Refuses what [`decrypt`] refuses before trying a key:
/// [`MessageError::NotEncrypted`], [`MessageError::PassphraseOnly`], GnuPG's
/// OCB packet as [`MessageError::Unsupported`], and the size and parse errors.
pub fn recipients(message: &[u8]) -> Result<Recipients, MessageError> {
    check_size(message)?;
    let msg = parse_message(message)?;
    check_encrypted(&msg)?;
    let Message::Encrypted { esk, .. } = msg else {
        return Err(MessageError::NotEncrypted);
    };
    let mut recipients = Recipients::default();
    for e in &esk {
        let Esk::PublicKeyEncryptedSessionKey(p) = e else {
            continue;
        };
        if let Ok(id) = p.id() {
            if id.is_wildcard() {
                recipients.anonymous = true;
            } else {
                recipients
                    .ids
                    .push(RecipientId::KeyId(hex_upper(id.as_ref())));
            }
        } else if let Ok(fingerprint) = p.fingerprint() {
            match fingerprint {
                Some(f) => recipients
                    .ids
                    .push(RecipientId::Fingerprint(hex_upper(f.as_bytes()))),
                None => recipients.anonymous = true,
            }
        }
        // A packet of a version rPGP can't read names nobody it could open.
    }
    Ok(recipients)
}

/// Whether `recipients` names one of the keys `info` can decrypt with
/// ([`KeyInfo::decryption_ids`]): a key id against key ids, a fingerprint
/// against fingerprints, never one on a prefix of the other. An anonymous
/// recipient isn't counted here; the caller decides what it means.
pub fn names_key(recipients: &Recipients, info: &KeyInfo) -> bool {
    recipients.ids.iter().any(|id| {
        info.decryption_ids.iter().any(|key| match id {
            RecipientId::KeyId(k) => k.eq_ignore_ascii_case(&key.key_id),
            RecipientId::Fingerprint(f) => f.eq_ignore_ascii_case(&key.fingerprint),
        })
    })
}

/// Refuses what no key can open, before any key is tried: not encrypted,
/// GnuPG's OCB packet, or a password only.
fn check_encrypted(msg: &Message<'_>) -> Result<(), MessageError> {
    match msg {
        // GnuPG 2.3+'s OCB packet (type 20) isn't standard OpenPGP and rPGP
        // won't read it: say so, rather than "damaged" (#898 review).
        Message::Encrypted {
            edata: Edata::GnupgAeadData { .. },
            ..
        } => Err(MessageError::Unsupported {
            what: "GnuPG's OCB encryption",
        }),
        // Session keys sealed only with a passphrase (RFC 9580 §5.3), none to
        // a public key (§5.1): no secret key can open it (#1429). A message
        // with no session key packet at all isn't this case.
        Message::Encrypted { esk, .. } if passphrase_only(esk) => Err(MessageError::PassphraseOnly),
        msg if !msg.is_encrypted() => Err(MessageError::NotEncrypted),
        _ => Ok(()),
    }
}

fn passphrase_only(esk: &[Esk]) -> bool {
    esk.iter()
        .any(|e| matches!(e, Esk::SymKeyEncryptedSessionKey(_)))
        && !esk
            .iter()
            .any(|e| matches!(e, Esk::PublicKeyEncryptedSessionKey(_)))
}

/// Decrypts `message` (armored or binary) with whichever of `secret_keys`
/// it was encrypted to, and checks any signature inside it against
/// `verifiers` (binary transferable public keys).
///
/// Only integrity-protected encryption is read (SEIPD v1 with MDC, or v2):
/// the old malleable kind is refused as [`MessageError::Integrity`]. A
/// message sealed only with a password is [`MessageError::PassphraseOnly`],
/// whatever keys are given. Encrypted data again inside the plaintext, under
/// any compressed or signed layer, is [`MessageError::EncryptedInside`].
pub fn decrypt(
    message: &[u8],
    secret_keys: &[&SecretKeyMaterial],
    verifiers: &[&[u8]],
) -> Result<Decrypted, MessageError> {
    check_size(message)?;
    let verifiers = parse_verifiers(verifiers)?;
    check_encrypted(&parse_message(message)?)?;
    for material in secret_keys {
        let key = SignedSecretKey::from_bytes(Cursor::new(material.expose()))
            .map_err(|_| MessageError::Malformed)?;
        // The message reader is consumed by an attempt, so each key parses it again.
        let msg = match parse_message(message)?.decrypt(&Password::empty(), &key) {
            Ok(msg) => msg,
            Err(pgp::errors::Error::MissingKey) => continue,
            Err(e) => return Err(decrypt_error(e)),
        };
        let read = read_plaintext_signed(msg, &verifiers)?;
        return Ok(Decrypted {
            plaintext: read.plaintext,
            decrypted_with: material.info().fingerprint.clone(),
            signatures: read.signatures,
            signed: read.signed,
        });
    }
    Err(MessageError::NoKey)
}

/// Reads a message (armored or binary) that isn't encrypted: a stored or
/// signed one, compressed or not (#1428). Its signatures are checked against
/// `verifiers` (binary transferable public keys) as [`decrypt`] checks the
/// ones inside an encryption, under the same size and compression limits.
///
/// Encrypted data, at the top or under any compressed or signed layer, is
/// refused as [`MessageError::EncryptedInside`], and no plaintext comes back:
/// [`decrypt`] is the way to read an encrypted message. Anything else this
/// build can't read (such as BZip2 compression) is
/// [`MessageError::Unsupported`].
pub fn read_unencrypted(message: &[u8], verifiers: &[&[u8]]) -> Result<Unencrypted, MessageError> {
    check_size(message)?;
    let verifiers = parse_verifiers(verifiers)?;
    let msg = parse_message(message)?;
    if encrypted_inside(&msg) {
        return Err(MessageError::EncryptedInside);
    }
    read_plaintext_signed(msg, &verifiers)
}

/// Checks a detached signature (armored or binary; RFC 3156 §5 puts one in
/// the second part of multipart/signed) over `data`, the signed bytes exactly
/// as they came, against `verifiers` (binary transferable public keys).
pub fn verify_detached_signature(
    data: &[u8],
    signature: &[u8],
    verifiers: &[&[u8]],
) -> Result<Vec<SignatureStatus>, MessageError> {
    check_size(data)?;
    check_size(signature)?;
    let verifiers = parse_verifiers(verifiers)?;
    let signature = crate::skip_to_armor(signature);
    let sigs = match DetachedSignature::from_armor_many(Cursor::new(signature)) {
        Ok((iter, _)) => iter.collect::<Result<Vec<_>, _>>(),
        Err(_) => DetachedSignature::from_bytes_many(Cursor::new(signature))
            .map_err(|_| MessageError::Malformed)?
            .collect::<Result<Vec<_>, _>>(),
    }
    .map_err(|_| MessageError::Malformed)?;
    if sigs.is_empty() {
        return Err(MessageError::Malformed);
    }
    Ok(sigs
        .iter()
        .map(|sig| {
            judge(&sig.signature, &verifiers, |signer| match signer {
                Signer::Primary(k) => sig.verify(k, data).into(),
                Signer::Subkey(k) => sig.verify(k, data).into(),
            })
        })
        .collect())
}

/// Checks a cleartext-signed text (`-----BEGIN PGP SIGNED MESSAGE-----`, as
/// inline PGP puts in a text/plain body) against `verifiers`.
pub fn verify_cleartext(
    armored: &[u8],
    verifiers: &[&[u8]],
) -> Result<CleartextVerified, MessageError> {
    check_size(armored)?;
    let verifiers = parse_verifiers(verifiers)?;
    let input = cut_after_signature(crate::skip_to_armor(armored));
    let (msg, _) = CleartextSignedMessage::from_armor(Cursor::new(input))
        .map_err(|_| MessageError::Malformed)?;
    let signatures = msg
        .signatures()
        .iter()
        .map(|sig| {
            let text = msg.signed_text();
            judge(sig, &verifiers, |signer| match signer {
                Signer::Primary(k) => sig.verify(k, text.as_bytes()).into(),
                Signer::Subkey(k) => sig.verify(k, text.as_bytes()).into(),
            })
        })
        .collect();
    Ok(CleartextVerified {
        // The text that was signed: dash-escaping removed (rPGP's `text()`
        // is the escaped form, #898 review).
        text: msg.signed_text(),
        signatures,
    })
}

/// Ends the input at the line holding `-----END PGP SIGNATURE-----`: a mailing
/// list footer after it would make the whole block unreadable (#898 review),
/// and it isn't part of the signed text anyway.
fn cut_after_signature(input: &[u8]) -> &[u8] {
    const END: &[u8] = b"-----END PGP SIGNATURE-----";
    let Some(at) = input.windows(END.len()).position(|w| w == END) else {
        return input;
    };
    let after = at + END.len();
    let line_end = input
        .get(after..)
        .and_then(|rest| rest.iter().position(|b| *b == b'\n'))
        .map_or(input.len(), |n| after + n + 1);
    input.get(..line_end).unwrap_or(input)
}

fn check_size(input: &[u8]) -> Result<(), MessageError> {
    if input.len() > MAX_MESSAGE_BYTES {
        return Err(MessageError::TooLarge {
            max: MAX_MESSAGE_BYTES,
        });
    }
    Ok(())
}

fn parse_verifiers(verifiers: &[&[u8]]) -> Result<Vec<SignedPublicKey>, MessageError> {
    if verifiers.len() > MAX_VERIFIERS {
        return Err(MessageError::TooManyKeys { max: MAX_VERIFIERS });
    }
    // A key that doesn't parse (with this rPGP version, say) can't have made
    // any signature: skipped, so it can't make the message look malformed
    // (#898 review).
    Ok(verifiers
        .iter()
        .filter_map(|k| SignedPublicKey::from_bytes(Cursor::new(*k)).ok())
        .collect())
}

/// Armored or binary, whichever it is.
fn parse_message(input: &[u8]) -> Result<Message<'_>, MessageError> {
    let armored = crate::skip_to_armor(input);
    if armored.starts_with(b"-----BEGIN PGP MESSAGE-----") {
        Message::from_armor(Cursor::new(armored))
            .map(|(m, _)| m)
            .map_err(|_| MessageError::Malformed)
    } else {
        Message::from_bytes(Cursor::new(input)).map_err(|_| MessageError::Malformed)
    }
}

/// Opens compressed layers, reads the literal data through the limit, then
/// checks the signatures (which needs the whole message read). It also tells
/// whether the message was signed at all: rPGP leaves out a one-pass signature
/// whose hash it can't compute, so an empty list alone doesn't mean unsigned
/// (#1656 review).
fn read_plaintext_signed(
    mut msg: Message<'_>,
    verifiers: &[SignedPublicKey],
) -> Result<Unencrypted, MessageError> {
    let mut layers = 0;
    while msg.is_compressed() || is_signed_compressed(&msg) {
        if layers == MAX_COMPRESSION_LAYERS {
            return Err(MessageError::TooDeep);
        }
        layers += 1;
        msg = msg.decompress().map_err(decompress_error)?;
    }
    if encrypted_inside(&msg) {
        // Encrypted again inside, or under a one-pass signature (rPGP wraps that as `Signed`
        // and would read the ciphertext as the literal, #1656 review): nothing writes that, so
        // don't open it.
        return Err(MessageError::EncryptedInside);
    }
    let plaintext = read_zeroized(&mut msg)?;
    if plaintext.len() > MAX_PLAINTEXT_BYTES {
        return Err(MessageError::PlaintextTooLarge {
            max: MAX_PLAINTEXT_BYTES,
        });
    }
    let signed = matches!(msg, Message::Signed { .. });
    let signatures = match &msg {
        Message::Signed { reader, .. } => {
            // rPGP 0.21 keeps no hash for a one-pass signature whose hash it can't compute
            // and leaves its signature out, so from there on the hashes and signatures no
            // longer line up: a signature that doesn't verify then proves nothing, as it may
            // have been checked against another one's hash (#1669). One that verifies still
            // does. Before the first missing hash, nothing was left out. So an uncheckable
            // one-pass packet placed first makes every failure after it uncheckable: a forged
            // signature there can't outrank a valid one added beside it. Pairing each
            // signature with its own hash is #1663.
            let total = reader.num_signatures();
            let left_out = reader.signatures().map_or(0, <[_]>::len) < total;
            let lined_up = if left_out {
                (0..total)
                    .find(|&i| reader.hash(i).is_none())
                    .unwrap_or(total)
            } else {
                total
            };
            (0..total)
                .filter_map(|i| reader.signature(i).map(|sig| (i, sig)))
                .map(|(i, sig)| {
                    judge(sig, verifiers, |signer| {
                        match msg.verify_nested_explicit(i, signer.as_dyn()) {
                            Ok(_) => Check::Matches,
                            Err(_) if i >= lined_up => Check::Uncheckable,
                            Err(e) => Err(e).into(),
                        }
                    })
                })
                .collect()
        }
        _ => Vec::new(),
    };
    Ok(Unencrypted {
        plaintext,
        signatures,
        signed,
    })
}

/// Reads up to one byte more than [`MAX_PLAINTEXT_BYTES`] in chunks. When the
/// buffer has to grow, the data moves to a new one and the old one is dropped
/// as `Zeroizing`, so no freed copy of the plaintext is left behind (#898
/// review), unlike `read_to_end`'s reallocations.
fn read_zeroized(msg: &mut Message<'_>) -> Result<Zeroizing<Vec<u8>>, MessageError> {
    const CHUNK: usize = 64 * 1024;
    let mut plaintext = Zeroizing::new(Vec::with_capacity(CHUNK));
    let mut chunk = Zeroizing::new(vec![0u8; CHUNK]);
    loop {
        let n = msg.read(&mut chunk).map_err(read_error)?;
        if n == 0 {
            break;
        }
        let needed = plaintext.len().saturating_add(n);
        if needed > plaintext.capacity() {
            let mut grown = Zeroizing::new(Vec::with_capacity(
                needed.max(plaintext.capacity().saturating_mul(2)),
            ));
            grown.extend_from_slice(&plaintext);
            plaintext = grown;
        }
        plaintext.extend_from_slice(chunk.get(..n).unwrap_or_default());
        if plaintext.len() > MAX_PLAINTEXT_BYTES {
            break;
        }
    }
    Ok(plaintext)
}

/// Whether `msg` is encrypted, or signed over encrypted data, at any depth of
/// signed layers: `is_encrypted` only looks at the outermost one.
fn encrypted_inside(msg: &Message<'_>) -> bool {
    match msg {
        Message::Encrypted { .. } => true,
        Message::Signed { reader, .. } => encrypted_inside(reader.get_ref()),
        _ => false,
    }
}

/// A signed message whose signed data is compressed, under any depth of
/// signed layers: rPGP's `decompress` on the signed message goes down through
/// them to it (#1656 review: stopping at the first left a compressed packet,
/// encrypted data and all, to be read as the literal).
fn is_signed_compressed(msg: &Message<'_>) -> bool {
    match msg {
        Message::Signed { reader, .. } => {
            let inner = reader.get_ref();
            inner.is_compressed() || is_signed_compressed(inner)
        }
        _ => false,
    }
}

/// The key a signature is checked with: rPGP's checks take a sized key type.
#[derive(Clone, Copy)]
enum Signer<'k> {
    Primary(&'k PublicKey),
    Subkey(&'k PublicSubkey),
}

impl<'k> Signer<'k> {
    fn as_dyn(self) -> &'k dyn VerifyingKey {
        match self {
            Signer::Primary(k) => k,
            Signer::Subkey(k) => k,
        }
    }
}

/// A subkey as a signer, from its newest binding (#898 review, the same rule
/// as `info.rs`).
struct SigningSubkey<'k> {
    key: &'k PublicSubkey,
    /// A valid subkey revocation (0x28) exists.
    revoked: bool,
    /// When it expires, unix seconds: its creation plus the binding's key
    /// expiration time; `None` if it doesn't.
    expires_at: Option<i64>,
}

/// `sub` as a signer for `primary`, or `None` if it may not sign: its newest
/// valid binding must allow signing, and carry a back-signature (0x19) made
/// by the subkey, so nobody can bind someone else's signing subkey to their
/// own key and have that person's signatures show as theirs.
fn signing_subkey<'k>(
    primary: &PublicKey,
    sub: &'k SignedPublicSubKey,
) -> Option<SigningSubkey<'k>> {
    let verified = || {
        sub.signatures
            .iter()
            .filter(|sig| sig.verify_subkey_binding(primary, &sub.key).is_ok())
    };
    let binding = verified()
        .filter(|sig| sig.typ() == Some(SignatureType::SubkeyBinding))
        .max_by_key(|sig| created(sig))?;
    let back_signed = binding
        .embedded_signature()
        .is_some_and(|back| back.verify_primary_key_binding(&sub.key, primary).is_ok());
    let may_sign = back_signed
        && allows(key_flags(binding).as_ref(), Use::Sign)
        && sub.key.algorithm().can_sign();
    if !may_sign {
        return None;
    }
    let sub_created = i64::from(sub.key.created_at().as_secs());
    let expires_at = binding
        .key_expiration_time()
        .map(|d| d.as_secs())
        .filter(|secs| *secs > 0)
        .map(|secs| sub_created.saturating_add(i64::from(secs)));
    let revoked = verified().any(|sig| sig.typ() == Some(SignatureType::SubkeyRevocation));
    Some(SigningSubkey {
        key: &sub.key,
        revoked,
        expires_at,
    })
}

/// Hashes RFC 9580 §9.5 says not to accept in new signatures; collisions
/// make a signature over them verify over other content.
fn weak_hash(sig: &Signature) -> bool {
    matches!(
        sig.hash_alg(),
        Some(HashAlgorithm::Md5 | HashAlgorithm::Sha1 | HashAlgorithm::Ripemd160)
    )
}

fn unix_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
}

/// What checking a signature against its key found.
enum Check {
    /// It verifies.
    Matches,
    /// It was checked and doesn't match.
    Mismatch,
    /// It can't be checked here (a hash or public-key algorithm rPGP doesn't
    /// verify): that says nothing about it (#1669).
    Uncheckable,
}

impl From<pgp::errors::Result<()>> for Check {
    fn from(checked: pgp::errors::Result<()>) -> Self {
        match checked {
            Ok(()) => Self::Matches,
            Err(
                pgp::errors::Error::Unsupported { .. } | pgp::errors::Error::Unimplemented { .. },
            ) => Self::Uncheckable,
            Err(_) => Self::Mismatch,
        }
    }
}

/// Finds the key a signature names among `verifiers` and checks it with
/// `verifies`. A subkey counts only as [`signing_subkey`] allows.
fn judge(
    sig: &Signature,
    verifiers: &[SignedPublicKey],
    verifies: impl Fn(Signer<'_>) -> Check,
) -> SignatureStatus {
    let fingerprints: Vec<Vec<u8>> = sig
        .issuer_fingerprint()
        .iter()
        .map(|f| f.as_bytes().to_vec())
        .collect();
    let key_ids: Vec<Vec<u8>> = sig
        .issuer_key_id()
        .iter()
        .map(|k| k.as_ref().to_vec())
        .collect();
    let names = |fpr: &[u8], id: &[u8]| {
        fingerprints.iter().any(|f| f == fpr) || key_ids.iter().any(|k| k == id)
    };
    let made = sig.created().map(|t| i64::from(t.as_secs()));
    for key in verifiers {
        let primary = &key.primary_key;
        // The signer, with the subkey's own revocation and expiry when it's one.
        let (signer, sub_revoked, sub_expires) = if names(
            primary.fingerprint().as_bytes(),
            primary.legacy_key_id().as_ref(),
        ) {
            (Signer::Primary(primary), false, None)
        } else {
            let found = key
                .public_subkeys
                .iter()
                .filter(|sub| {
                    names(
                        sub.key.fingerprint().as_bytes(),
                        sub.key.legacy_key_id().as_ref(),
                    )
                })
                .find_map(|sub| signing_subkey(primary, sub));
            let Some(sub) = found else { continue };
            (Signer::Subkey(sub.key), sub.revoked, sub.expires_at)
        };
        let fingerprint = hex_upper(primary.fingerprint().as_bytes());
        // Verified first: a signature that only names a key proves nothing
        // about it, so a forged one is Bad, never attributed (#898 review).
        // One that can't be checked at all says nothing either way: not Bad,
        // which would outrank a signature that verifies (#1669).
        match verifies(signer) {
            Check::Matches => {}
            Check::Uncheckable => return SignatureStatus::Unverifiable { fingerprint },
            Check::Mismatch => return SignatureStatus::Bad { fingerprint },
        }
        // It verifies, but over a hash collisions can forge: not valid.
        if weak_hash(sig) {
            return SignatureStatus::WeakHash { fingerprint };
        }
        let Ok(info) = KeyInfo::from_public(key) else {
            return SignatureStatus::Bad { fingerprint };
        };
        let expired_at =
            |exp: Option<i64>| matches!((exp, made), (Some(exp), Some(made)) if made >= exp);
        // The signature's own expiry (0 or absent: none).
        let sig_expired = sig
            .signature_expiration_time()
            .map(|d| d.as_secs())
            .filter(|secs| *secs > 0)
            .zip(made)
            .is_some_and(|(secs, made)| made.saturating_add(i64::from(secs)) <= unix_now());
        return if info.revoked || sub_revoked {
            SignatureStatus::RevokedKey { fingerprint }
        } else if expired_at(info.expires_at) || expired_at(sub_expires) {
            SignatureStatus::ExpiredKey { fingerprint }
        } else if sig_expired {
            SignatureStatus::Expired { fingerprint }
        } else {
            SignatureStatus::Valid { fingerprint }
        };
    }
    let issuer = fingerprints
        .first()
        .or(key_ids.first())
        .map(|b| hex_upper(b));
    SignatureStatus::UnknownKey { issuer }
}

fn decrypt_error(e: pgp::errors::Error) -> MessageError {
    match e {
        pgp::errors::Error::Unsupported { .. } => MessageError::Unsupported {
            what: "this message's encryption",
        },
        _ => MessageError::Integrity,
    }
}

/// rPGP has no accessor for the algorithm; an algorithm it wasn't built with
/// (BZip2 here, ADR 0010) comes back as an `InvalidInput` I/O error.
fn decompress_error(e: pgp::errors::Error) -> MessageError {
    match e {
        pgp::errors::Error::Unsupported { .. } => MessageError::Unsupported {
            what: "this message's compression",
        },
        pgp::errors::Error::IO { source, .. }
            if source.kind() == std::io::ErrorKind::InvalidInput =>
        {
            MessageError::Unsupported {
                what: "this message's compression",
            }
        }
        _ => MessageError::Malformed,
    }
}

/// Reading the plaintext is where the integrity check (MDC or AEAD) fails,
/// and where an unsupported compression algorithm first shows.
fn read_error(e: std::io::Error) -> MessageError {
    let unsupported = e
        .get_ref()
        .and_then(|inner| inner.downcast_ref::<pgp::errors::Error>())
        .is_some_and(|inner| matches!(inner, pgp::errors::Error::Unsupported { .. }));
    if unsupported {
        MessageError::Unsupported {
            what: "this message's compression",
        }
    } else {
        MessageError::Integrity
    }
}
