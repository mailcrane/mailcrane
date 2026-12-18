//! Opening an OpenPGP-protected message when it's read (#526, ADR 0010): decrypting and verifying
//! in memory, with a status the app shows beside it.
//!
//! The stored message stays as it came: ciphertext. [`open_protected`] finds the message's own
//! top-level structure ([`mailcrane_mime::protected`]), decrypts it with the user's secret keys and
//! checks its signatures against the stored public keys. The result's [`Content`] then goes through
//! the normal MIME parser and sanitiser, like any body. Nothing here writes to disk or logs message
//! content. The decrypted bytes this module holds are `Zeroizing`. The copies mail-parser makes
//! while looking for a layer inside them aren't: that's beyond what this module can reach.
//!
//! Inside a decrypted entity, a further layer is opened (signed then encrypted, RFC 3156 §6.1), up
//! to [`MAX_LAYERS`] in all: an encrypted layer past that isn't decrypted, and says so. Inside a signed entity nothing more is decrypted: a signed wrapper
//! round someone's old ciphertext would otherwise show its plaintext under the wrapper's signature
//! (the decryption-oracle rule, see the module docs of [`mailcrane_mime::protected`]). For the same
//! reason, an encrypted layer inside a decrypted one drops the outer signature: it signed the
//! ciphertext, not what's shown.
//!
//! Nothing here reaches the app yet: it stays behind the crypto flag (#529).

use std::fmt;

use mailcrane_mime::protected::{self, InlineKind, Protection, ProtectionError};
use mailcrane_pgp::{MessageError, SecretKeyMaterial, SignatureStatus, MAX_VERIFIERS};
use mailcrane_store::Store;
use zeroize::Zeroizing;

pub use mailcrane_mime::protected::Coverage;
pub use mailcrane_pgp::Recipients;

use super::{secret_key, PgpError};
use crate::secret_at_rest::KeyWrap;

/// The most protection layers opened in one message (encrypted, then signed inside, …). A signed
/// layer past this is shown as it is, unchecked; an encrypted one isn't decrypted
/// ([`CannotDecrypt::OverLimit`]) and nothing is shown.
pub const MAX_LAYERS: usize = 3;

/// A public key to check signatures against.
#[derive(Clone, Copy)]
pub struct PublicKey<'a> {
    /// The binary transferable public key.
    pub key: &'a [u8],
    /// Whether the user put it on file (imported or made it, ADR 0010), as opposed to a key learnt
    /// some other way. Only a key on file can be [`Binding::OnFileForSender`].
    pub on_file: bool,
}

/// The user's secret keys, unwrapped, to decrypt with. Asked for only when a message is encrypted
/// to a public key, so a signed or password-only message never raises a screen-lock prompt, and
/// only for the keys it names (#1433).
pub struct Secrets {
    /// The keys that unwrapped.
    pub keys: Vec<SecretKeyMaterial>,
    /// Why some keys couldn't be used, if any: the reason given when none of `keys` decrypts it.
    pub missing: Option<CannotDecrypt>,
}

/// A protected message, opened.
#[derive(Debug)]
pub struct Opened {
    /// What to show in place of the message's body: `None` when it couldn't be decrypted, and then
    /// only the outer headers are shown.
    pub content: Option<Content>,
    /// What the protection says.
    pub status: CryptoStatus,
}

/// The opened content. Use it in memory, never store it.
pub struct Content {
    /// The bytes, zeroed when dropped.
    pub bytes: Zeroizing<Vec<u8>>,
    /// What they are.
    pub kind: ContentKind,
}

/// What [`Content`] holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContentKind {
    /// A MIME entity, headers included (RFC 3156): parse it like a message.
    Entity,
    /// The text of an inline block, shown as plain text only, never as HTML.
    Text,
}

/// The status of a protected message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CryptoStatus {
    /// Whether it was encrypted, and whether it opened.
    pub encryption: Encryption,
    /// What its signature says.
    pub signature: Signature,
    /// How much of what's shown the protection covers. With [`Coverage::Partial`] the rest is shown
    /// apart from [`Opened::content`], never in the same document (EFAIL).
    pub coverage: Coverage,
    /// Which standard protected it (#667).
    pub scheme: Scheme,
    /// What only S/MIME says: `Some` exactly when `scheme` is [`Scheme::Smime`].
    pub smime: Option<SmimeDetail>,
}

impl CryptoStatus {
    /// An OpenPGP status: no S/MIME detail.
    pub fn openpgp(encryption: Encryption, signature: Signature, coverage: Coverage) -> Self {
        Self {
            encryption,
            signature,
            coverage,
            scheme: Scheme::OpenPgp,
            smime: None,
        }
    }

    /// Whether the content may only be shown as text (#667, EFAIL): S/MIME content decrypted from
    /// CBC with no signature over all of it. Its HTML isn't rendered, its links aren't made
    /// clickable, nothing remote or inline (`cid:`) is loaded, and its attachments are listed
    /// without previews.
    pub fn text_only(&self) -> bool {
        self.smime
            .as_ref()
            .is_some_and(|d| d.integrity == Some(Integrity::Unauthenticated))
    }
}

/// The standard a message was protected with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scheme {
    /// OpenPGP (RFC 9580, PGP/MIME RFC 3156).
    OpenPgp,
    /// S/MIME (RFC 8551, CMS RFC 5652).
    Smime,
}

/// The S/MIME part of a status (#667).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SmimeDetail {
    /// What protects the decrypted content from being changed: `None` when nothing was
    /// decrypted.
    pub integrity: Option<Integrity>,
    /// The platform's verdict on the signer's certificate chain, at the time it was opened:
    /// `None` when no signer's certificate was found.
    pub chain: Option<mailcrane_smime::ChainStatus>,
    /// Always `false`: revocation is never checked (ADR 0015, decision 9).
    pub revocation_checked: bool,
}

/// What protects decrypted S/MIME content from being changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Integrity {
    /// Nothing: AES-CBC (enveloped-data) without a valid signature over all of it. Shown as
    /// text only ([`CryptoStatus::text_only`]): a changed ciphertext changes the plaintext
    /// unseen (EFAIL's CBC gadgets).
    Unauthenticated,
    /// AES-CBC, with a signature inside that verifies over all of the decrypted content.
    SignedInside,
    /// AES-GCM (authEnveloped-data): the tag was checked before anything was shown.
    Authenticated,
}

/// Whether the message was encrypted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Encryption {
    /// It wasn't.
    None,
    /// It was, and it's decrypted.
    Decrypted,
    /// It was, and it couldn't be decrypted.
    CannotDecrypt(CannotDecrypt),
}

/// Why an encrypted message couldn't be decrypted: a code, never library text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CannotDecrypt {
    /// None of the user's keys can: it was encrypted to others.
    NoSecretKey,
    /// The user's secret keys can't be unlocked on this device any more (the platform key is gone).
    KeysUnavailable,
    /// The secret keys need the user's screen lock first.
    AuthenticationRequired,
    /// The encryption has no integrity protection (no MDC or AEAD), or the check failed: it's
    /// refused and nothing is shown (EFAIL).
    NotIntegrityProtected,
    /// The structure or the OpenPGP data is malformed.
    Malformed,
    /// It's past a size or nesting limit (a compression bomb, say).
    OverLimit,
    /// It uses something this version doesn't support.
    Unsupported,
    /// It's encrypted only with a password, which this version can't open (#1429).
    PassphraseOnly,
    /// None of the user's keys that could be read decrypts it, and one of them is damaged (its
    /// stored copy can't be unwrapped or read).
    KeyDamaged,
}

/// What the message's signature says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Signature {
    /// It isn't signed.
    None,
    /// It verifies by a known key.
    Valid {
        /// The signer's primary key fingerprint.
        fingerprint: String,
        /// Whether that key is the one on file for the sender.
        binding: Binding,
    },
    /// None of the known keys made it.
    UnknownKey {
        /// The issuer it names (a fingerprint or a 64-bit key id), if any.
        key_id: Option<String>,
    },
    /// It doesn't verify: the content or the signature was changed.
    Bad {
        /// The claimed signer's fingerprint.
        fingerprint: String,
    },
    /// It verifies, but the key had expired when it was made.
    KeyExpired {
        /// The signer's fingerprint.
        fingerprint: String,
    },
    /// It verifies, but the key is revoked.
    KeyRevoked {
        /// The signer's fingerprint.
        fingerprint: String,
    },
    /// It verifies, but the signature itself has expired.
    Expired {
        /// The signer's fingerprint.
        fingerprint: String,
    },
    /// It verifies, over a hash that's no longer safe (RFC 9580 §9.5).
    WeakHash {
        /// The signer's fingerprint.
        fingerprint: String,
    },
    /// The signature data couldn't be read, or uses an algorithm this build can't check
    /// (#1669).
    Unreadable,
}

/// How a valid signature's key relates to the From address (#526 spec amendment).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Binding {
    /// The key is on file and one of its user ids is the From address.
    OnFileForSender,
    /// The signature checks, but the key isn't one on file for the From address. A user id that
    /// matches From proves nothing on its own: anyone can make a key with any user id.
    NotOnFileForSender,
}

impl fmt::Debug for Content {
    // Never print message content (AGENTS.md §4.4): its size only.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Content")
            .field("bytes", &self.bytes.len())
            .field("kind", &self.kind)
            .finish()
    }
}

/// Opens `raw` if it's an OpenPGP-protected message; `None` if it isn't (then show it as usual).
///
/// `from` is the From address shown with it. `keys` are the public keys to check signatures
/// against; past [`MAX_VERIFIERS`], the keys on file come first (those whose user ids name `from`
/// before the others), then the rest (those naming `from` first).
///
/// `secrets` is asked for once per layer encrypted to a public key, with the recipients that layer
/// names (RFC 9580 §5.1). It returns the user's keys among them, or every key when a recipient is
/// anonymous; a key it gave for an earlier layer is kept, so it needn't give it again. It's never
/// asked for a message that's only signed, damaged, or encrypted only with a password.
pub fn open_protected(
    raw: &[u8],
    from: &str,
    keys: &[PublicKey<'_>],
    secrets: &mut dyn FnMut(&Recipients) -> Secrets,
) -> Option<Opened> {
    let protection = match protected::protection(raw) {
        Ok(Protection::None) | Err(ProtectionError::Mime(_)) => return None,
        // S/MIME is opened by `crate::smime::open`, with its own keys.
        Ok(
            p @ (Protection::SmimeEnveloped(_)
            | Protection::SmimeSigned(_)
            | Protection::SmimeOpaque(_)),
        ) => {
            wipe(p);
            return None;
        }
        Err(ProtectionError::Malformed) => {
            return Some(Opened {
                content: None,
                status: CryptoStatus::openpgp(
                    Encryption::CannotDecrypt(CannotDecrypt::Malformed),
                    Signature::None,
                    Coverage::Whole,
                ),
            })
        }
        Ok(p) => p,
    };
    let mut walk = Walk {
        verifiers: Verifiers::new(keys, from),
        secrets,
        loaded: Vec::new(),
        missing: None,
        status: CryptoStatus::openpgp(Encryption::None, Signature::None, Coverage::Whole),
    };
    let content = walk.open(protection, 1);
    Some(Opened {
        content,
        status: walk.status,
    })
}

/// Whether `recipients` may be for the stored key whose public key is `public_key`: they're
/// anonymous, they name one of its decryption keys ([`mailcrane_pgp::names_key`]), or the stored
/// public key no longer parses (then it's tried as before #1433).
pub fn may_be_for(recipients: &Recipients, public_key: &[u8]) -> bool {
    recipients.anonymous
        || mailcrane_pgp::public_key_info(public_key)
            .map_or(true, |info| mailcrane_pgp::names_key(recipients, &info))
}

/// [`open_protected`] with the stored keys: every public key on file, and the secret keys unwrapped
/// through `kw`: only the ones an encrypted layer may be for ([`may_be_for`]), each at most once. A
/// message to a subkey the stored key doesn't bind for encryption (spec of #1433) unwraps nothing.
/// A secret key that's damaged is skipped.
pub fn open_stored(
    store: &Store,
    kw: &dyn KeyWrap,
    raw: &[u8],
    from: &str,
) -> Result<Option<Opened>, PgpError> {
    let rows = store.pgp_keys()?;
    let keys: Vec<PublicKey<'_>> = rows
        .iter()
        .map(|row| PublicKey {
            key: &row.public_key,
            on_file: true,
        })
        .collect();
    // Fingerprints already unwrapped (or tried) for an earlier layer, with why one failed.
    let mut tried: Vec<(&str, Option<CannotDecrypt>)> = Vec::new();
    let mut secrets = |recipients: &Recipients| {
        let mut out = Secrets {
            keys: Vec::new(),
            missing: None,
        };
        for row in rows.iter().filter(|row| row.wrapped.is_some()) {
            if !may_be_for(recipients, &row.public_key) {
                continue;
            }
            // Loaded for an earlier layer, or failed then: say again why, for this layer.
            if let Some((_, failed)) = tried.iter().find(|(f, _)| *f == row.fingerprint) {
                if let Some(reason) = *failed {
                    out.missing = first_reason(out.missing, reason);
                }
                continue;
            }
            let failed = match secret_key(store, kw, &row.fingerprint) {
                Ok(key) => {
                    out.keys.push(key);
                    None
                }
                Err(PgpError::KeysUnavailable) => Some(CannotDecrypt::KeysUnavailable),
                Err(PgpError::AuthenticationRequired) => {
                    Some(CannotDecrypt::AuthenticationRequired)
                }
                Err(e) => {
                    // Error codes only (AGENTS.md §4.4): the error names no key.
                    tracing::warn!(error = %e, "secret key skipped");
                    Some(CannotDecrypt::KeyDamaged)
                }
            };
            if let Some(reason) = failed {
                out.missing = first_reason(out.missing, reason);
            }
            tried.push((&row.fingerprint, failed));
        }
        out
    };
    Ok(open_protected(raw, from, &keys, &mut secrets))
}

/// Of two reasons keys couldn't be used, the one to give, whatever order the keys came in: the
/// screen lock first (the user can fix it now), then a platform key that's gone, then a damaged key.
fn first_reason(have: Option<CannotDecrypt>, new: CannotDecrypt) -> Option<CannotDecrypt> {
    let rank = |r: CannotDecrypt| match r {
        CannotDecrypt::AuthenticationRequired => 0,
        CannotDecrypt::KeysUnavailable => 1,
        _ => 2,
    };
    Some(match have {
        Some(have) if rank(have) <= rank(new) => have,
        _ => new,
    })
}

struct Walk<'k, 's> {
    verifiers: Verifiers<'k>,
    secrets: &'s mut dyn FnMut(&Recipients) -> Secrets,
    /// The secret keys loaded so far, one per fingerprint.
    loaded: Vec<SecretKeyMaterial>,
    /// Why some keys the current layer may be for couldn't be loaded ([`first_reason`]).
    missing: Option<CannotDecrypt>,
    status: CryptoStatus,
}

impl Walk<'_, '_> {
    /// Opens one layer, `depth` counting from 1.
    fn open(&mut self, protection: Protection, depth: usize) -> Option<Content> {
        match protection {
            Protection::None => None,
            // Never reached: `open_protected` hands S/MIME on, and an S/MIME layer inside an
            // OpenPGP one is shown as it is (`inside_decrypted`).
            p @ (Protection::SmimeEnveloped(_)
            | Protection::SmimeSigned(_)
            | Protection::SmimeOpaque(_)) => {
                wipe(p);
                None
            }
            Protection::Encrypted(e) => match self.decrypt(&e.ciphertext) {
                Ok(bytes) => self.inside_decrypted(bytes, depth),
                Err(e) => {
                    self.refuse(e);
                    None
                }
            },
            Protection::Signed(s) => {
                self.cover(s.coverage);
                // Moved, not copied: inside a decrypted layer it's plaintext.
                let signed = Zeroizing::new(s.signed);
                let found = match mailcrane_pgp::verify_detached_signature(
                    &signed,
                    &s.signature,
                    &self.verifiers.bytes,
                ) {
                    Ok(sigs) => self.verifiers.judge(&sigs),
                    Err(_) => Signature::Unreadable,
                };
                self.sign(found);
                Some(Content {
                    bytes: signed,
                    kind: ContentKind::Entity,
                })
            }
            Protection::Inline(i) => {
                self.cover(i.coverage);
                let armored = Zeroizing::new(i.armored);
                let text = |bytes| {
                    Some(Content {
                        bytes,
                        kind: ContentKind::Text,
                    })
                };
                match i.kind {
                    InlineKind::Encrypted => match self.decrypt(&armored) {
                        Ok(bytes) => text(bytes),
                        // A PGP MESSAGE block that isn't encrypted (#1428): `gpg --store` has no
                        // signature, `gpg --sign` a one-pass one (RFC 9580 §10.3). Its text is
                        // shown, and a signature is judged like any other; no signature leaves an
                        // outer layer's as it is, but a signature that couldn't be evaluated is
                        // unreadable, not absent. Encrypted packets found inside (a compressed
                        // layer around an encryption) are refused, as any other encrypted block
                        // that can't be opened. Only a block that can't be read is shown as it
                        // came, with a signature that can't be checked.
                        Err(MessageError::NotEncrypted) => {
                            match mailcrane_pgp::read_unencrypted(&armored, &self.verifiers.bytes) {
                                Ok(read) => {
                                    if !read.signatures().is_empty() {
                                        let found = self.verifiers.judge(read.signatures());
                                        self.sign(found);
                                    } else if read.is_signed() {
                                        self.sign(Signature::Unreadable);
                                    }
                                    text(Zeroizing::new(read.plaintext().to_vec()))
                                }
                                // Encrypted data anywhere in it: refused, never shown.
                                // Anything else (bzip2 compression, which this build lacks,
                                // too) is shown as it came.
                                Err(e @ MessageError::EncryptedInside) => {
                                    self.refuse(e);
                                    None
                                }
                                Err(_) => {
                                    self.sign(Signature::Unreadable);
                                    text(armored)
                                }
                            }
                        }
                        Err(e) => {
                            self.refuse(e);
                            None
                        }
                    },
                    // A cleartext signature (RFC 9580 §7): dash-escaped text, then the signature.
                    InlineKind::Signed => {
                        match mailcrane_pgp::verify_cleartext(&armored, &self.verifiers.bytes) {
                            Ok(v) => {
                                let found = self.verifiers.judge(&v.signatures);
                                self.sign(found);
                                text(Zeroizing::new(v.text.into_bytes()))
                            }
                            // It isn't encrypted: the text is still readable as it came.
                            Err(_) => {
                                self.sign(Signature::Unreadable);
                                text(armored)
                            }
                        }
                    }
                }
            }
        }
    }

    /// A decrypted entity: opens a whole signed or encrypted layer inside it. The outer signature
    /// signed an encrypted layer's ciphertext, not its plaintext, so it's dropped before opening
    /// one. A partially signed entity inside (other parts beside it, all of them encrypted) is shown
    /// whole and its signature isn't counted: it would vouch for the parts beside it. An inline
    /// block inside is left as it is.
    ///
    /// `None` when an encrypted layer inside doesn't decrypt.
    fn inside_decrypted(&mut self, bytes: Zeroizing<Vec<u8>>, depth: usize) -> Option<Content> {
        let entity = |bytes| {
            Some(Content {
                bytes,
                kind: ContentKind::Entity,
            })
        };
        let found = protected::protection(&bytes);
        if depth >= MAX_LAYERS {
            return match found {
                // An encrypted layer past the limit wasn't decrypted: never under a "decrypted"
                // status. The outer signature signed its ciphertext.
                Ok(Protection::Encrypted(_)) => {
                    self.status.signature = Signature::None;
                    self.status.encryption = Encryption::CannotDecrypt(CannotDecrypt::OverLimit);
                    None
                }
                Err(ProtectionError::Malformed) => self.malformed_inside(),
                // Copies of the plaintext: wiped.
                Ok(Protection::Signed(s)) => {
                    drop(Zeroizing::new(s.signed));
                    entity(bytes)
                }
                Ok(Protection::Inline(i)) => {
                    drop(Zeroizing::new(i.armored));
                    entity(bytes)
                }
                Ok(
                    p @ (Protection::SmimeEnveloped(_)
                    | Protection::SmimeSigned(_)
                    | Protection::SmimeOpaque(_)),
                ) => {
                    wipe(p);
                    entity(bytes)
                }
                Ok(Protection::None) | Err(ProtectionError::Mime(_)) => entity(bytes),
            };
        }
        match found {
            Ok(inner @ Protection::Encrypted(_)) => {
                self.status.signature = Signature::None;
                self.open(inner, depth + 1)
            }
            Ok(Protection::Signed(s)) if s.coverage == Coverage::Partial => {
                drop(Zeroizing::new(s.signed));
                entity(bytes)
            }
            Ok(inner @ Protection::Signed(_)) => self.open(inner, depth + 1),
            Ok(Protection::Inline(i)) => {
                drop(Zeroizing::new(i.armored));
                entity(bytes)
            }
            // S/MIME inside OpenPGP is never opened (#667): shown as it is, one scheme per message.
            Ok(
                p @ (Protection::SmimeEnveloped(_)
                | Protection::SmimeSigned(_)
                | Protection::SmimeOpaque(_)),
            ) => {
                wipe(p);
                entity(bytes)
            }
            // A broken encrypted layer inside: not shown as decrypted, under no signature.
            Err(ProtectionError::Malformed) => self.malformed_inside(),
            Ok(Protection::None) | Err(ProtectionError::Mime(_)) => entity(bytes),
        }
    }

    /// A malformed PGP/MIME layer inside a decrypted one: nothing is shown, and the outer
    /// signature, which signed it as it is, doesn't count for it.
    fn malformed_inside(&mut self) -> Option<Content> {
        self.status.signature = Signature::None;
        self.status.encryption = Encryption::CannotDecrypt(CannotDecrypt::Malformed);
        None
    }

    /// Decrypts `message`. Who it's encrypted to is read from its packet headers first, so a
    /// signed-only, damaged or password-only block never raises a screen-lock prompt, and only the
    /// keys it names are asked for (#1429, #1433). Keys loaded for an earlier layer are kept.
    fn decrypt(&mut self, message: &[u8]) -> Result<Zeroizing<Vec<u8>>, MessageError> {
        let recipients = mailcrane_pgp::recipients(message)?;
        // An inner layer may open with a key an outer one loaded: then nothing more is unwrapped.
        let decrypted = if self.loaded.is_empty() {
            Err(MessageError::NoKey)
        } else {
            let keys: Vec<&SecretKeyMaterial> = self.loaded.iter().collect();
            mailcrane_pgp::decrypt(message, &keys, &self.verifiers.bytes)
        };
        let decrypted = match decrypted {
            Err(MessageError::NoKey) => self.decrypt_with_more(message, &recipients)?,
            other => other?,
        };
        self.status.encryption = Encryption::Decrypted;
        // Signed and encrypted in one OpenPGP message (RFC 3156 §6.2): the signature is inside the
        // encryption, over the plaintext (RFC 9580 §10.3), so it counts for what's shown.
        if !decrypted.signatures().is_empty() {
            let found = self.verifiers.judge(decrypted.signatures());
            self.sign(found);
        } else if decrypted.is_signed() {
            // Signed, but no signature could be evaluated: unreadable, not unsigned, as for an
            // unencrypted block (#1656 review).
            self.sign(Signature::Unreadable);
        }
        Ok(Zeroizing::new(decrypted.plaintext().to_vec()))
    }

    /// Asks for the secret keys `recipients` may be for, and decrypts with every key loaded.
    fn decrypt_with_more(
        &mut self,
        message: &[u8],
        recipients: &Recipients,
    ) -> Result<mailcrane_pgp::Decrypted, MessageError> {
        let more = (self.secrets)(recipients);
        self.missing = more.missing;
        for key in more.keys {
            let fingerprint = &key.info().fingerprint;
            if !self
                .loaded
                .iter()
                .any(|k| &k.info().fingerprint == fingerprint)
            {
                self.loaded.push(key);
            }
        }
        let keys: Vec<&SecretKeyMaterial> = self.loaded.iter().collect();
        mailcrane_pgp::decrypt(message, &keys, &self.verifiers.bytes)
    }

    /// Records why a layer didn't decrypt.
    fn refuse(&mut self, e: MessageError) {
        let reason = match e {
            MessageError::NoKey => self.missing.unwrap_or(CannotDecrypt::NoSecretKey),
            MessageError::PassphraseOnly => CannotDecrypt::PassphraseOnly,
            MessageError::Integrity => CannotDecrypt::NotIntegrityProtected,
            MessageError::TooLarge { .. }
            | MessageError::PlaintextTooLarge { .. }
            | MessageError::TooDeep
            | MessageError::TooManyKeys { .. } => CannotDecrypt::OverLimit,
            MessageError::Unsupported { .. } | MessageError::EncryptedInside => {
                CannotDecrypt::Unsupported
            }
            MessageError::Malformed | MessageError::NotEncrypted => CannotDecrypt::Malformed,
        };
        self.status.encryption = Encryption::CannotDecrypt(reason);
    }

    /// Records a layer's signature, [`combined`] with the one an outer layer already gave.
    fn sign(&mut self, inner: Signature) {
        let outer = std::mem::replace(&mut self.status.signature, Signature::None);
        self.status.signature = combined(outer, inner);
    }

    fn cover(&mut self, coverage: Coverage) {
        if coverage == Coverage::Partial {
            self.status.coverage = Coverage::Partial;
        }
    }
}

/// Drops a [`Protection`] found and not opened, wiping its copies of what may be plaintext (a
/// signed entity, or an opaque signed-data's content).
pub(crate) fn wipe(protection: Protection) {
    match protection {
        Protection::Signed(s) | Protection::SmimeSigned(s) => {
            drop(Zeroizing::new(s.signed));
            drop(Zeroizing::new(s.signature));
        }
        Protection::Inline(i) => drop(Zeroizing::new(i.armored)),
        Protection::Encrypted(e) => drop(Zeroizing::new(e.ciphertext)),
        Protection::SmimeEnveloped(c) | Protection::SmimeOpaque(c) => drop(Zeroizing::new(c.cms)),
        Protection::None => {}
    }
}

/// The status of an outer signature and one inside it, on what's shown. A bad signature at either
/// level wins, the outer one first: something was changed, and that must show. A valid outer one
/// stays unless the inner one is valid too, and then the sender's key wins. Otherwise the inner one
/// says more about what's shown.
fn combined(outer: Signature, inner: Signature) -> Signature {
    match (&outer, &inner) {
        (_, Signature::None) | (Signature::Bad { .. }, _) => outer,
        (_, Signature::Bad { .. }) => inner,
        (
            Signature::Valid {
                binding: Binding::OnFileForSender,
                ..
            },
            Signature::Valid {
                binding: Binding::NotOnFileForSender,
                ..
            },
        ) => outer,
        (Signature::Valid { .. }, Signature::Valid { .. }) => inner,
        (Signature::Valid { .. }, _) => outer,
        _ => inner,
    }
}

/// The public keys signatures are checked against, with what's needed to judge the binding.
struct Verifiers<'k> {
    bytes: Vec<&'k [u8]>,
    /// Fingerprints of the keys on file whose user ids name the From address.
    for_sender: Vec<String>,
}

impl<'k> Verifiers<'k> {
    fn new(keys: &[PublicKey<'k>], from: &str) -> Self {
        let from = normalise(from);
        let mut on_file_naming: Vec<&'k [u8]> = Vec::new();
        let mut on_file_others: Vec<&'k [u8]> = Vec::new();
        let mut naming: Vec<&'k [u8]> = Vec::new();
        let mut others: Vec<&'k [u8]> = Vec::new();
        let mut for_sender = Vec::new();
        for key in keys {
            // A key that no longer parses can't verify anything.
            let Ok(info) = mailcrane_pgp::public_key_info(key.key) else {
                continue;
            };
            let names_from = !from.is_empty()
                && info
                    .user_ids
                    .iter()
                    .any(|uid| user_id_address(uid).as_deref() == Some(from.as_str()));
            if names_from && key.on_file {
                on_file_naming.push(key.key);
                for_sender.push(info.fingerprint);
            } else if key.on_file {
                on_file_others.push(key.key);
            } else if names_from {
                naming.push(key.key);
            } else {
                others.push(key.key);
            }
        }
        // Past the cap, the keys on file go first, the sender's before the rest: keys that only
        // claim the From address (anyone can make one) can't push them out.
        let bytes = on_file_naming
            .into_iter()
            .chain(on_file_others)
            .chain(naming)
            .chain(others)
            .take(MAX_VERIFIERS)
            .collect();
        Self { bytes, for_sender }
    }

    /// One status for all of a layer's signatures: a bad one if any, else a valid one, else the
    /// first. Among bad or valid ones, one on file for the sender comes first.
    fn judge(&self, sigs: &[SignatureStatus]) -> Signature {
        let bad = |s: &&SignatureStatus| matches!(s, SignatureStatus::Bad { .. });
        let valid = |s: &&SignatureStatus| matches!(s, SignatureStatus::Valid { .. });
        let senders = |s: &&SignatureStatus| match s {
            SignatureStatus::Bad { fingerprint } | SignatureStatus::Valid { fingerprint } => {
                self.for_sender.contains(fingerprint)
            }
            _ => false,
        };
        // A signature that doesn't match the message wins over one that does (#1664), as
        // `combined` does across layers: anyone can add their own valid signature to a block
        // whose text they changed, and that mustn't hide the original signer's Bad.
        let chosen = sigs
            .iter()
            .filter(bad)
            .find(senders)
            .or_else(|| sigs.iter().find(bad))
            .or_else(|| sigs.iter().filter(valid).find(senders))
            .or_else(|| sigs.iter().find(valid))
            // One that can't be checked says the least: any other status comes first (#1669).
            .or_else(|| {
                sigs.iter()
                    .find(|s| !matches!(s, SignatureStatus::Unverifiable { .. }))
            })
            .or_else(|| sigs.first());
        let Some(status) = chosen else {
            return Signature::None;
        };
        match status.clone() {
            SignatureStatus::Valid { fingerprint } => {
                let binding = if self.for_sender.contains(&fingerprint) {
                    Binding::OnFileForSender
                } else {
                    Binding::NotOnFileForSender
                };
                Signature::Valid {
                    fingerprint,
                    binding,
                }
            }
            SignatureStatus::ExpiredKey { fingerprint } => Signature::KeyExpired { fingerprint },
            SignatureStatus::RevokedKey { fingerprint } => Signature::KeyRevoked { fingerprint },
            SignatureStatus::Expired { fingerprint } => Signature::Expired { fingerprint },
            SignatureStatus::WeakHash { fingerprint } => Signature::WeakHash { fingerprint },
            SignatureStatus::Bad { fingerprint } => Signature::Bad { fingerprint },
            // Can't be checked here (#1669): it says nothing, as an unreadable one doesn't.
            SignatureStatus::Unverifiable { .. } => Signature::Unreadable,
            SignatureStatus::UnknownKey { issuer } => Signature::UnknownKey { key_id: issuer },
        }
    }
}

/// The address in a user id: inside its last `<…>`, else the whole user id if it's a bare address.
/// Lower-case, for comparing.
pub(super) fn user_id_address(user_id: &[u8]) -> Option<String> {
    let text = std::str::from_utf8(user_id).ok()?;
    let address = match (text.rfind('<'), text.rfind('>')) {
        (Some(open), Some(close)) if open < close => text.get(open + 1..close)?,
        _ => text,
    };
    let address = normalise(address);
    address.contains('@').then_some(address)
}

fn normalise(address: &str) -> String {
    address.trim().to_ascii_lowercase()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fp(f: &str) -> String {
        f.to_string()
    }

    /// Every library status maps to its own code; a valid one wins, one on file for the sender
    /// first; no signature is `None`.
    #[test]
    fn signature_statuses_map_to_codes() {
        let v = Verifiers {
            bytes: Vec::new(),
            for_sender: vec![fp("A")],
        };
        let one = |s: SignatureStatus| v.judge(&[s]);
        assert_eq!(v.judge(&[]), Signature::None);
        assert_eq!(
            one(SignatureStatus::ExpiredKey {
                fingerprint: fp("A")
            }),
            Signature::KeyExpired {
                fingerprint: fp("A")
            }
        );
        assert_eq!(
            one(SignatureStatus::RevokedKey {
                fingerprint: fp("A")
            }),
            Signature::KeyRevoked {
                fingerprint: fp("A")
            }
        );
        assert_eq!(
            one(SignatureStatus::Expired {
                fingerprint: fp("A")
            }),
            Signature::Expired {
                fingerprint: fp("A")
            }
        );
        assert_eq!(
            one(SignatureStatus::WeakHash {
                fingerprint: fp("A")
            }),
            Signature::WeakHash {
                fingerprint: fp("A")
            }
        );
        assert_eq!(
            one(SignatureStatus::Bad {
                fingerprint: fp("A")
            }),
            Signature::Bad {
                fingerprint: fp("A")
            }
        );
        assert_eq!(
            one(SignatureStatus::UnknownKey { issuer: None }),
            Signature::UnknownKey { key_id: None }
        );
        let valid = |f: &str| SignatureStatus::Valid { fingerprint: fp(f) };
        assert_eq!(
            v.judge(&[valid("B"), valid("A")]),
            Signature::Valid {
                fingerprint: fp("A"),
                binding: Binding::OnFileForSender
            }
        );
        assert_eq!(
            v.judge(&[valid("B")]),
            Signature::Valid {
                fingerprint: fp("B"),
                binding: Binding::NotOnFileForSender
            }
        );
    }

    /// #1664: within one layer a Bad signature wins over a Valid one, in any order, as
    /// `combined` does across layers; without a Bad, today's order stands.
    #[test]
    fn a_bad_signature_is_never_hidden_by_a_valid_one() {
        let v = Verifiers {
            bytes: Vec::new(),
            for_sender: vec![fp("A")],
        };
        let valid = |f: &str| SignatureStatus::Valid { fingerprint: fp(f) };
        let bad = SignatureStatus::Bad {
            fingerprint: fp("A"),
        };
        let unknown = SignatureStatus::UnknownKey { issuer: None };
        let is_bad = Signature::Bad {
            fingerprint: fp("A"),
        };
        assert_eq!(v.judge(&[bad.clone(), valid("B")]), is_bad);
        assert_eq!(v.judge(&[valid("B"), bad.clone()]), is_bad);
        assert_eq!(v.judge(&[valid("A"), bad.clone()]), is_bad);
        assert_eq!(v.judge(&[valid("B"), unknown.clone(), bad.clone()]), is_bad);
        assert_eq!(v.judge(&[bad.clone(), valid("B"), valid("A")]), is_bad);
        // One that can't be checked (#1669) never outranks Valid or Bad, in either order; alone,
        // it's unreadable.
        let unverifiable = SignatureStatus::Unverifiable {
            fingerprint: fp("B"),
        };
        let sender_valid = Signature::Valid {
            fingerprint: fp("A"),
            binding: Binding::OnFileForSender,
        };
        assert_eq!(v.judge(&[valid("A"), unverifiable.clone()]), sender_valid);
        assert_eq!(v.judge(&[unverifiable.clone(), valid("A")]), sender_valid);
        assert_eq!(v.judge(&[bad.clone(), unverifiable.clone()]), is_bad);
        assert_eq!(v.judge(&[unverifiable.clone(), bad.clone()]), is_bad);
        // Nor a revoked, expired or weak one, which says more.
        let revoked = SignatureStatus::RevokedKey {
            fingerprint: fp("A"),
        };
        let weak = SignatureStatus::WeakHash {
            fingerprint: fp("A"),
        };
        for (other, want) in [
            (
                &revoked,
                Signature::KeyRevoked {
                    fingerprint: fp("A"),
                },
            ),
            (
                &weak,
                Signature::WeakHash {
                    fingerprint: fp("A"),
                },
            ),
        ] {
            assert_eq!(v.judge(&[unverifiable.clone(), other.clone()]), want);
            assert_eq!(v.judge(&[other.clone(), unverifiable.clone()]), want);
        }
        assert_eq!(v.judge(&[unverifiable]), Signature::Unreadable);
        // Several bad ones: the sender's, whatever the packet order.
        let bad_b = SignatureStatus::Bad {
            fingerprint: fp("B"),
        };
        assert_eq!(v.judge(&[bad_b.clone(), bad.clone()]), is_bad);
        assert_eq!(v.judge(&[bad, bad_b.clone()]), is_bad);
        assert_eq!(
            v.judge(&[valid("A"), bad_b]),
            Signature::Bad {
                fingerprint: fp("B")
            }
        );
        // Valid with an unknown key: as before, the valid one.
        assert_eq!(
            v.judge(&[unknown.clone(), valid("B")]),
            Signature::Valid {
                fingerprint: fp("B"),
                binding: Binding::NotOnFileForSender
            }
        );
        assert_eq!(
            v.judge(&[valid("A"), unknown]),
            Signature::Valid {
                fingerprint: fp("A"),
                binding: Binding::OnFileForSender
            }
        );
    }

    #[test]
    fn an_outer_signature_is_combined_with_an_inner_one() {
        let valid = |binding| Signature::Valid {
            fingerprint: "A".into(),
            binding,
        };
        let on_file = valid(Binding::OnFileForSender);
        let elsewhere = valid(Binding::NotOnFileForSender);
        let bad = Signature::Bad {
            fingerprint: "A".into(),
        };
        let unknown = Signature::UnknownKey { key_id: None };
        assert_eq!(combined(Signature::None, unknown.clone()), unknown);
        assert_eq!(combined(on_file.clone(), unknown.clone()), on_file);
        assert_eq!(combined(on_file.clone(), Signature::Unreadable), on_file);
        assert_eq!(combined(on_file.clone(), elsewhere.clone()), on_file);
        assert_eq!(combined(elsewhere.clone(), on_file.clone()), on_file);
        assert_eq!(combined(bad.clone(), on_file.clone()), bad);
        // A tampered inner part isn't hidden by a valid signature around it.
        assert_eq!(combined(on_file.clone(), bad.clone()), bad);
        assert_eq!(combined(elsewhere.clone(), bad.clone()), bad);
        assert_eq!(combined(unknown.clone(), bad.clone()), bad);
        assert_eq!(combined(unknown.clone(), on_file.clone()), on_file);
        assert_eq!(combined(on_file.clone(), Signature::None), on_file);
    }

    /// The reason keys couldn't be used doesn't depend on the order the keys came in.
    #[test]
    fn the_missing_key_reason_has_a_fixed_priority() {
        use CannotDecrypt::{
            AuthenticationRequired as Auth, KeyDamaged as Damaged, KeysUnavailable as Gone,
        };
        let over =
            |reasons: &[CannotDecrypt]| reasons.iter().fold(None, |have, r| first_reason(have, *r));
        for order in [
            [Damaged, Gone, Auth],
            [Auth, Gone, Damaged],
            [Gone, Damaged, Auth],
        ] {
            assert_eq!(over(&order), Some(Auth), "{order:?}");
        }
        for order in [[Damaged, Gone], [Gone, Damaged]] {
            assert_eq!(over(&order), Some(Gone), "{order:?}");
        }
    }

    /// The 4th encrypted layer is past [`MAX_LAYERS`]: it isn't decrypted, so the status says it
    /// couldn't be, never "decrypted", and nothing is shown.
    #[test]
    fn an_encrypted_layer_past_the_limit_is_not_shown_as_decrypted() {
        let path = format!(
            "{}/../../../tests/fixtures/pgp/encrypted.eml",
            env!("CARGO_MANIFEST_DIR")
        );
        let still_encrypted = std::fs::read(&path).expect("fixture");
        let mut asked = 0;
        let mut secrets = |_: &Recipients| {
            asked += 1;
            Secrets {
                keys: Vec::new(),
                missing: None,
            }
        };
        let mut walk = Walk {
            verifiers: Verifiers::new(&[], ""),
            secrets: &mut secrets,
            loaded: Vec::new(),
            missing: None,
            status: CryptoStatus {
                encryption: Encryption::Decrypted,
                signature: Signature::Valid {
                    fingerprint: "A".into(),
                    binding: Binding::OnFileForSender,
                },
                coverage: Coverage::Whole,
                scheme: Scheme::OpenPgp,
                smime: None,
            },
        };
        let shown = walk.inside_decrypted(Zeroizing::new(still_encrypted.clone()), MAX_LAYERS);
        assert!(shown.is_none(), "the ciphertext isn't shown");
        assert_eq!(
            walk.status.encryption,
            Encryption::CannotDecrypt(CannotDecrypt::OverLimit)
        );
        assert_eq!(
            walk.status.signature,
            Signature::None,
            "the outer one signed ciphertext"
        );
        // One layer short of the limit, it's opened (and asks for keys).
        let shown = walk.inside_decrypted(Zeroizing::new(still_encrypted), MAX_LAYERS - 1);
        assert!(shown.is_none(), "no key here");
        drop(walk);
        assert_eq!(asked, 1, "a layer under the limit is tried");
    }

    /// A broken encrypted layer inside a decrypted, signed one: not shown, under no signature, at
    /// any depth.
    #[test]
    fn a_malformed_layer_inside_is_not_shown_as_decrypted() {
        // multipart/encrypted with the control part only (RFC 3156 §4 needs two).
        let broken = b"Content-Type: multipart/encrypted; protocol=\"application/pgp-encrypted\"; boundary=\"b\"\r\n\r\n\
--b\r\nContent-Type: application/pgp-encrypted\r\n\r\nVersion: 1\r\n--b--\r\n";
        assert!(matches!(
            protected::protection(broken),
            Err(ProtectionError::Malformed)
        ));
        for depth in [1, MAX_LAYERS] {
            let mut secrets = |_: &Recipients| Secrets {
                keys: Vec::new(),
                missing: None,
            };
            let mut walk = Walk {
                verifiers: Verifiers::new(&[], ""),
                secrets: &mut secrets,
                loaded: Vec::new(),
                missing: None,
                status: CryptoStatus {
                    encryption: Encryption::Decrypted,
                    signature: Signature::Valid {
                        fingerprint: "A".into(),
                        binding: Binding::OnFileForSender,
                    },
                    coverage: Coverage::Whole,
                    scheme: Scheme::OpenPgp,
                    smime: None,
                },
            };
            let shown = walk.inside_decrypted(Zeroizing::new(broken.to_vec()), depth);
            assert!(shown.is_none(), "depth {depth}: not shown");
            assert_eq!(
                walk.status.encryption,
                Encryption::CannotDecrypt(CannotDecrypt::Malformed),
                "depth {depth}"
            );
            assert_eq!(walk.status.signature, Signature::None, "depth {depth}");
        }
    }

    /// Past the cap, keys that only claim the From address can't push out the sender's key on file.
    #[test]
    fn the_senders_key_on_file_is_never_cut() {
        let public = |uid: &str| {
            mailcrane_pgp::generate(uid)
                .expect("generates")
                .public_key_bytes()
                .expect("public")
        };
        let on_file = public("Alice <alice@example.org>");
        let contact = public("Carol <carol@example.org>");
        let claims = public("Not Alice <alice@example.org>");
        let mut keys: Vec<PublicKey<'_>> = (0..MAX_VERIFIERS)
            .map(|_| PublicKey {
                key: &claims,
                on_file: false,
            })
            .collect();
        keys.push(PublicKey {
            key: &contact,
            on_file: true,
        });
        keys.push(PublicKey {
            key: &on_file,
            on_file: true,
        });
        let v = Verifiers::new(&keys, "alice@example.org");
        assert_eq!(v.bytes.len(), MAX_VERIFIERS);
        assert_eq!(v.bytes.first().copied(), Some(on_file.as_slice()));
        assert_eq!(
            v.bytes.get(1).copied(),
            Some(contact.as_slice()),
            "then other keys on file"
        );
        assert_eq!(v.for_sender.len(), 1);
    }

    #[test]
    fn a_user_id_gives_its_address() {
        assert_eq!(
            user_id_address(b"Alice Example <Alice@Example.org>").as_deref(),
            Some("alice@example.org")
        );
        assert_eq!(
            user_id_address(b" alice@example.org ").as_deref(),
            Some("alice@example.org")
        );
        assert_eq!(user_id_address(b"Alice Example"), None);
        assert_eq!(user_id_address(b"Alice <>"), None);
        assert_eq!(user_id_address(b"x > y <"), None);
        assert_eq!(user_id_address(&[0xff, b'@']), None);
    }
}
