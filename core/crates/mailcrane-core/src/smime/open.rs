//! Opening an S/MIME-protected message when it's read (#667, ADR 0015): decrypting and verifying
//! in memory, with the same [`Opened`] and [`CryptoStatus`] as OpenPGP ([`crate::pgp::open`]),
//! marked [`Scheme::Smime`].
//!
//! The stored message stays as it came: ciphertext. [`open_protected`] finds the message's own
//! top-level structure ([`mailcrane_mime::protected`]), decrypts it with the account's own
//! certificates' keys ([`SmimeKeyOps`], the platform keystore) and checks its signatures, then asks
//! the platform's [`ChainValidator`] about the signer's certificate. Nothing here writes to disk
//! or logs message content; the decrypted bytes it holds are `Zeroizing`.
//!
//! The EFAIL rules (docs/encryption.md, "Reading rules"):
//! - AES-GCM (authEnveloped-data) is [`Integrity::Authenticated`]: `mailcrane-smime` checks the tag
//!   before it returns any plaintext, and a failure is [`CannotDecrypt::NotIntegrityProtected`].
//! - AES-CBC (enveloped-data) has no integrity: [`Integrity::Unauthenticated`] with
//!   [`Coverage::Partial`], so the content is shown as text only ([`CryptoStatus::text_only`]),
//!   unless a signature inside verifies over all of it ([`Integrity::SignedInside`]). A signature
//!   that's bad, over a hash that's no longer safe, or over only part of it leaves it
//!   Unauthenticated: a CBC gadget changes the plaintext without the key.
//! - Inside a signed layer nothing more is decrypted, and an encrypted layer inside a decrypted
//!   one drops what the outer layers said: a wrapper round someone's old ciphertext must not show
//!   its plaintext under the wrapper's status (the decryption-oracle rule of
//!   [`mailcrane_mime::protected`]). The integrity is the innermost encrypted layer's.
//! - At most [`MAX_LAYERS`] layers; S/MIME and OpenPGP never open inside each other.
//!
//! A signature's [`Binding::OnFileForSender`] means the platform validated the signer's chain
//! ([`ChainStatus::Trusted`]), the certificate may sign, and it names the From address: a
//! self-signed certificate, or one from an unknown root, is never positive. Revocation is never
//! checked ([`SmimeDetail::revocation_checked`]).
//!
//! Nothing here reaches the app yet: the FFI step of #667 (the key operations the app installs,
//! #666) and the crypto flag (#669) come later.

use mailcrane_mime::protected::{self, Protection, Signed, SmimeCms};
use mailcrane_smime::{
    ChainStatus, ChainUsage, ChainValidator, DecryptError, OwnKey, SignedVerification, SignerCheck,
    SignerResult, SmimeKeyOps,
};
use mailcrane_store::{AccountId, SmimeCertSource, Store};
use zeroize::Zeroizing;

use super::SmimeError;
use crate::pgp::{
    wipe, Binding, CannotDecrypt, Content, ContentKind, Coverage, CryptoStatus, Encryption,
    Integrity, Opened, Scheme, Signature, SmimeDetail, MAX_LAYERS,
};

/// What opening an S/MIME message needs.
#[derive(Clone, Copy)]
pub struct SmimeKeys<'a> {
    /// The account's own certificates with their keystore aliases: the keys it can decrypt with.
    pub own: &'a [OwnKey<'a>],
    /// The platform keystore's private-key operations.
    pub ops: &'a dyn SmimeKeyOps,
    /// The platform's certificate path validator.
    pub validator: &'a dyn ChainValidator,
    /// The time chains are validated at (unix seconds): now, when the message is read.
    pub now: i64,
}

/// A signer's certificate to store as a correspondent's ([`open_stored`]).
struct Peer {
    der: Vec<u8>,
    capabilities: Option<Vec<u8>>,
}

/// Opens `raw` if it's an S/MIME-protected message; `None` if it isn't (then try OpenPGP's
/// [`crate::pgp::open_protected`], or show it as usual).
///
/// `from` is the From address shown with it (the address only, not the display name).
pub fn open_protected(raw: &[u8], from: &str, keys: &SmimeKeys<'_>) -> Option<Opened> {
    open_with_peer(raw, from, keys).map(|(opened, _)| opened)
}

fn open_with_peer(raw: &[u8], from: &str, keys: &SmimeKeys<'_>) -> Option<(Opened, Option<Peer>)> {
    let protection = match protected::protection(raw) {
        Ok(
            p @ (Protection::SmimeEnveloped(_)
            | Protection::SmimeSigned(_)
            | Protection::SmimeOpaque(_)),
        ) => p,
        // OpenPGP's, malformed PGP/MIME included: `crate::pgp::open_protected` says so.
        Ok(p) => {
            wipe(p);
            return None;
        }
        Err(_) => return None,
    };
    let mut walk = Walk {
        keys,
        from,
        status: CryptoStatus {
            encryption: Encryption::None,
            signature: Signature::None,
            coverage: Coverage::Whole,
            scheme: Scheme::Smime,
            smime: Some(SmimeDetail {
                integrity: None,
                chain: None,
                revocation_checked: false,
            }),
        },
        peer: None,
    };
    let content = walk.open(protection, 1);
    Some((
        Opened {
            content,
            status: walk.status,
        },
        walk.peer,
    ))
}

/// [`open_protected`] with the account's stored certificates: its own ones are the keys it
/// decrypts with, whether or not their keys are still in the keystore (a missing one is
/// [`CannotDecrypt::KeysUnavailable`], not someone else's message).
///
/// After a signature that counts for what's shown, is valid, and is
/// [`Binding::OnFileForSender`], the signer's certificate is stored as a correspondent's with its
/// SMIMECapabilities (#665's [`super::add_peer_certificate`]). That is best effort: a failed write
/// never fails the open. Nothing else in a message is ever stored.
pub fn open_stored(
    store: &Store,
    account: AccountId,
    ops: &dyn SmimeKeyOps,
    validator: &dyn ChainValidator,
    raw: &[u8],
    from: &str,
    now: i64,
) -> Result<Option<Opened>, SmimeError> {
    let rows = super::certificates(store, account)?;
    // A stored row that no longer parses can't name a recipient: skipped.
    let own: Vec<(mailcrane_smime::CertInfo, String)> = rows
        .iter()
        .filter(|row| row.source == SmimeCertSource::Own)
        .filter_map(|row| mailcrane_smime::parse_certificate(&row.der).ok())
        .map(|info| {
            let alias = super::key_alias(account, &info.fingerprint);
            (info, alias)
        })
        .collect();
    let own: Vec<OwnKey<'_>> = own
        .iter()
        .map(|(certificate, alias)| OwnKey { certificate, alias })
        .collect();
    let keys = SmimeKeys {
        own: &own,
        ops,
        validator,
        now,
    };
    let Some((opened, peer)) = open_with_peer(raw, from, &keys) else {
        return Ok(None);
    };
    if let Some(peer) = peer {
        // Best effort (#667 spec): the message opened, and that's what the user asked for.
        let _ = super::add_peer_certificate(
            store,
            account,
            &peer.der,
            peer.capabilities.as_deref(),
            now,
        );
    }
    Ok(Some(opened))
}

/// One signature, judged: what the status says, the chain verdict, and the certificate to store
/// when it may be.
struct Judged {
    signature: Signature,
    chain: Option<ChainStatus>,
    peer: Option<Peer>,
}

struct Walk<'a, 'k> {
    keys: &'a SmimeKeys<'k>,
    from: &'a str,
    status: CryptoStatus,
    peer: Option<Peer>,
}

impl Walk<'_, '_> {
    fn detail(&mut self) -> &mut SmimeDetail {
        self.status.smime.get_or_insert(SmimeDetail {
            integrity: None,
            chain: None,
            revocation_checked: false,
        })
    }

    /// Opens one layer, `depth` counting from 1.
    fn open(&mut self, protection: Protection, depth: usize) -> Option<Content> {
        match protection {
            Protection::SmimeEnveloped(c) => self.decrypt(c, depth),
            Protection::SmimeSigned(s) => {
                if s.coverage == Coverage::Partial {
                    self.status.coverage = Coverage::Partial;
                }
                let (judged, signed) = self.verify_detached(s);
                self.count(judged);
                Some(entity(signed))
            }
            Protection::SmimeOpaque(c) => {
                let (judged, content) = self.verify_opaque(c);
                self.count(judged);
                content.map(entity)
            }
            // Never reached: `open_with_peer` returns `None` for these.
            p => {
                wipe(p);
                None
            }
        }
    }

    /// Decrypts an enveloped-data or authEnveloped-data layer and opens what's inside it.
    fn decrypt(&mut self, cms: SmimeCms, depth: usize) -> Option<Content> {
        let mut cms = Zeroizing::new(cms.cms);
        // An encrypted layer drops what the layers round it said: they covered its ciphertext.
        self.status.signature = Signature::None;
        self.status.coverage = Coverage::Whole;
        self.peer = None;
        let detail = self.detail();
        detail.chain = None;
        detail.integrity = None;
        if depth > MAX_LAYERS {
            self.status.encryption = Encryption::CannotDecrypt(CannotDecrypt::OverLimit);
            return None;
        }
        match mailcrane_smime::decrypt(&cms, self.keys.own, self.keys.ops) {
            Ok(decrypted) => {
                self.status.encryption = Encryption::Decrypted;
                let integrity = if decrypted.authenticated {
                    Integrity::Authenticated
                } else {
                    // Until a signature inside covers all of it (`inside_decrypted`).
                    self.status.coverage = Coverage::Partial;
                    Integrity::Unauthenticated
                };
                self.detail().integrity = Some(integrity);
                self.inside_decrypted(decrypted.content, depth)
            }
            // An `application/pkcs7-mime` with no `smime-type` (older clients) holding
            // signed-data: opaque-signed, read as such. Only at the top: inside a decrypted
            // layer `inside_decrypted` finds it first (`holds_signed_data` reads the same
            // contentType), so its signature counts toward the layer's integrity.
            Err(DecryptError::SignedData) if depth == 1 => {
                self.status.encryption = Encryption::None;
                self.status.coverage = Coverage::Whole;
                self.open(
                    Protection::SmimeOpaque(SmimeCms {
                        cms: std::mem::take(&mut *cms),
                    }),
                    depth,
                )
            }
            Err(e) => {
                self.status.encryption = Encryption::CannotDecrypt(reason(e));
                None
            }
        }
    }

    /// A decrypted entity: verifies a signed layer that covers all of it, or decrypts an
    /// encrypted one. Anything else (a partly signed entity, OpenPGP, plain MIME) is shown as it
    /// is, under the integrity the decryption gave.
    fn inside_decrypted(&mut self, bytes: Zeroizing<Vec<u8>>, depth: usize) -> Option<Content> {
        let found = protected::protection(&bytes);
        if depth >= MAX_LAYERS {
            return match found {
                // An encrypted layer past the limit isn't decrypted: never under a "decrypted"
                // status. An untyped signed layer isn't one: it's shown, unverified, below.
                Ok(Protection::SmimeEnveloped(c)) if !holds_signed_data(&c.cms) => {
                    drop(Zeroizing::new(c.cms));
                    self.over_limit()
                }
                Ok(p) => {
                    wipe(p);
                    Some(entity(bytes))
                }
                Err(_) => Some(entity(bytes)),
            };
        }
        // An `application/pkcs7-mime` with no `smime-type` (older clients) that holds signed-data
        // is classed as enveloped: it's the signed layer of sign-then-encrypt, read as opaque.
        let found = match found {
            Ok(Protection::SmimeEnveloped(c)) if holds_signed_data(&c.cms) => {
                Ok(Protection::SmimeOpaque(c))
            }
            other => other,
        };
        match found {
            Ok(inner @ Protection::SmimeEnveloped(_)) => self.open(inner, depth + 1),
            Ok(Protection::SmimeSigned(s)) if s.coverage == Coverage::Whole => {
                let (judged, signed) = self.verify_detached(s);
                if self.signed_inside(judged) {
                    // Only what the signature covers: the multipart/signed wrapper round it
                    // (headers, preamble, epilogue) is unauthenticated CBC plaintext.
                    drop(bytes);
                    Some(entity(signed))
                } else {
                    // The whole decrypted entity: its signature part is hidden as a protocol
                    // part.
                    drop(signed);
                    Some(entity(bytes))
                }
            }
            Ok(Protection::SmimeOpaque(c)) => {
                let (judged, content) = self.verify_opaque(c);
                drop(bytes);
                self.signed_inside(judged);
                content.map(entity)
            }
            // A partly signed entity (other parts beside it, none of them covered), OpenPGP, or
            // plain MIME: shown whole, nothing counted. OpenPGP inside S/MIME is never opened.
            Ok(p) => {
                wipe(p);
                Some(entity(bytes))
            }
            Err(_) => Some(entity(bytes)),
        }
    }

    fn over_limit(&mut self) -> Option<Content> {
        self.status.encryption = Encryption::CannotDecrypt(CannotDecrypt::OverLimit);
        self.status.coverage = Coverage::Whole;
        self.detail().integrity = None;
        None
    }

    /// A signature inside a decrypted layer: it counts, and only a valid one over SHA-2 makes CBC
    /// content [`Integrity::SignedInside`].
    ///
    /// Any valid signature does, whoever signed it (the spec: "cryptographically verifies over
    /// the whole displayed content"). EFAIL's exfiltration needs plaintext the attacker doesn't
    /// know inside what's rendered, and a signature over every rendered byte can't be made
    /// without knowing them. Asking for a trusted signer would add nothing: an attacker can get a
    /// CA certificate for an address of their own and send from it.
    ///
    /// Returns whether it made the content [`Integrity::SignedInside`].
    fn signed_inside(&mut self, judged: Judged) -> bool {
        let valid = matches!(judged.signature, Signature::Valid { .. });
        self.count(judged);
        let detail = self.detail();
        let upgraded = valid && detail.integrity == Some(Integrity::Unauthenticated);
        if upgraded {
            detail.integrity = Some(Integrity::SignedInside);
            self.status.coverage = Coverage::Whole;
        }
        upgraded
    }

    /// Records the signature that counts for what's shown.
    fn count(&mut self, judged: Judged) {
        self.status.signature = judged.signature;
        self.detail().chain = judged.chain;
        self.peer = judged.peer;
    }

    fn verify_detached(&self, s: Signed) -> (Judged, Zeroizing<Vec<u8>>) {
        let signed = Zeroizing::new(s.signed);
        let judged = match mailcrane_smime::verify_detached(&s.signature, &signed) {
            Ok(v) => self.judge(&v),
            Err(_) => unreadable(),
        };
        (judged, signed)
    }

    fn verify_opaque(&self, c: SmimeCms) -> (Judged, Option<Zeroizing<Vec<u8>>>) {
        let cms = Zeroizing::new(c.cms);
        match mailcrane_smime::verify_opaque(&cms) {
            Ok(mut v) => {
                let content = v.content.take();
                (self.judge(&v), content)
            }
            // Nothing readable to show.
            Err(_) => (unreadable(), None),
        }
    }

    /// The status of a signed-data's signers: a bad one wins (something was changed), then a
    /// valid one (the sender's first), a valid one over SHA-1, one whose certificate is absent,
    /// and last one that can't be checked.
    fn judge(&self, v: &SignedVerification) -> Judged {
        let fingerprint = |s: &SignerResult| {
            s.certificate
                .as_ref()
                .map(|c| c.fingerprint.clone())
                .unwrap_or_default()
        };
        let with = |check: SignerCheck| v.signers.iter().filter(move |s| s.check == check);
        if let Some(bad) = with(SignerCheck::Bad).next() {
            return Judged {
                signature: Signature::Bad {
                    fingerprint: fingerprint(bad),
                },
                chain: None,
                peer: None,
            };
        }
        let mut valid: Option<Judged> = None;
        for signer in with(SignerCheck::Valid) {
            let Some(cert) = &signer.certificate else {
                continue;
            };
            let chain = self.chain(cert, v);
            let binding =
                if chain == ChainStatus::Trusted && cert.can_sign && names(cert, self.from) {
                    Binding::OnFileForSender
                } else {
                    Binding::NotOnFileForSender
                };
            let on_file = binding == Binding::OnFileForSender;
            let judged = Judged {
                signature: Signature::Valid {
                    fingerprint: cert.fingerprint.clone(),
                    binding,
                },
                chain: Some(chain),
                peer: on_file.then(|| Peer {
                    der: cert.der.clone(),
                    capabilities: signer.capabilities.clone(),
                }),
            };
            if on_file {
                return judged;
            }
            valid.get_or_insert(judged);
        }
        if let Some(valid) = valid {
            return valid;
        }
        if let Some(weak) = with(SignerCheck::WeakHash).next() {
            return Judged {
                signature: Signature::WeakHash {
                    fingerprint: fingerprint(weak),
                },
                chain: weak.certificate.as_ref().map(|c| self.chain(c, v)),
                peer: None,
            };
        }
        if with(SignerCheck::UnknownSigner).next().is_some() {
            return Judged {
                signature: Signature::UnknownKey { key_id: None },
                chain: None,
                peer: None,
            };
        }
        // Unreadable signers, or none at all: signed, but nothing could be checked.
        unreadable()
    }

    /// The platform's verdict on `leaf` with the message's other certificates, for signing.
    fn chain(&self, leaf: &mailcrane_smime::CertInfo, v: &SignedVerification) -> ChainStatus {
        let mut chain = Vec::with_capacity(v.certificates.len().saturating_add(1));
        chain.push(leaf.der.clone());
        chain.extend(v.certificates.iter().filter(|c| **c != leaf.der).cloned());
        self.keys
            .validator
            .validate(&chain, self.keys.now, ChainUsage::Signing)
    }
}

fn unreadable() -> Judged {
    Judged {
        signature: Signature::Unreadable,
        chain: None,
        peer: None,
    }
}

fn entity(bytes: Zeroizing<Vec<u8>>) -> Content {
    Content {
        bytes,
        kind: ContentKind::Entity,
    }
}

/// Whether `cert` names `from` (its subjectAltName rfc822Names, else its subject emailAddress),
/// compared without regard to ASCII case.
fn names(cert: &mailcrane_smime::CertInfo, from: &str) -> bool {
    let from = from.trim();
    !from.is_empty()
        && cert
            .addresses
            .iter()
            .any(|a| a.trim().eq_ignore_ascii_case(from))
}

/// Whether `cms` is a ContentInfo whose contentType is signed-data. Only the type is read, so a
/// signed layer too large for the parser's limits is still found and fails as a signature, not
/// as a decryption.
fn holds_signed_data(cms: &[u8]) -> bool {
    mailcrane_smime::is_signed_data(cms)
}

fn reason(e: DecryptError) -> CannotDecrypt {
    match e {
        DecryptError::NotARecipient => CannotDecrypt::NoSecretKey,
        DecryptError::KeysUnavailable => CannotDecrypt::KeysUnavailable,
        DecryptError::AuthenticationRequired => CannotDecrypt::AuthenticationRequired,
        DecryptError::NotIntegrityProtected => CannotDecrypt::NotIntegrityProtected,
        DecryptError::OverLimit => CannotDecrypt::OverLimit,
        DecryptError::Unsupported => CannotDecrypt::Unsupported,
        DecryptError::Malformed | DecryptError::SignedData => CannotDecrypt::Malformed,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_decrypt_error_has_its_reason() {
        let cases = [
            (DecryptError::NotARecipient, CannotDecrypt::NoSecretKey),
            (
                DecryptError::KeysUnavailable,
                CannotDecrypt::KeysUnavailable,
            ),
            (
                DecryptError::AuthenticationRequired,
                CannotDecrypt::AuthenticationRequired,
            ),
            (
                DecryptError::NotIntegrityProtected,
                CannotDecrypt::NotIntegrityProtected,
            ),
            (DecryptError::Malformed, CannotDecrypt::Malformed),
            (DecryptError::OverLimit, CannotDecrypt::OverLimit),
            (DecryptError::Unsupported, CannotDecrypt::Unsupported),
            (DecryptError::SignedData, CannotDecrypt::Malformed),
        ];
        for (error, expected) in cases {
            assert_eq!(reason(error), expected, "{error:?}");
        }
    }
}
