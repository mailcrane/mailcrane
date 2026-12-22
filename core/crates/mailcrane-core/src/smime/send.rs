//! Signing and encrypting a message to send with S/MIME (#668, RFC 8551).
//!
//! [`protect`] turns an [`OutgoingMessage`] into S/MIME, with the same shapes as OpenPGP's
//! (`crate::pgp::protect`): a `multipart/signed` with a detached CMS signature when it's only
//! signed, an `application/pkcs7-mime` envelope when it's encrypted, signed inside first when
//! both are asked (sign-then-encrypt, RFC 8551 §3.7). An encrypted message is always encrypted to
//! the sender's own certificate too, with PKCS #1 v1.5 key transport (what every Android keystore
//! decrypts), so the Sent copy stays readable. Each Bcc recipient gets a copy of their own,
//! encrypted to them and the sender only: a shared envelope's RecipientInfos would name every Bcc
//! recipient's certificate.
//!
//! Signing is the platform keystore's ([`SmimeKeyOps::sign`]), by alias: it may ask for the screen
//! lock, so it runs at enqueue with the user present, never in a background job. Encrypting is a
//! public-key operation and needs no key ops. Nothing here stores or logs the plaintext.

use mailcrane_mime::{
    build_parts, smime_enveloped_message, smime_signed_entity, smime_signed_message, BuildError,
    MessageParts, OutgoingMessage,
};
use mailcrane_smime::{
    advertises_aes256_gcm, advertises_oaep_sha256, build_enveloped, build_signed_detached,
    certification_path, parse_certificate, parse_smime_capabilities, CertInfo, CmsBuildError,
    ContentCipher, EnvelopeRecipient, KeyOpsError, KeyTransport, PublicKeyAlgorithm,
    SignatureAlgorithm, SmimeKeyOps, MAX_BUILD_CONTENT_BYTES, MAX_CERTS_PER_MESSAGE,
};
use mailcrane_store::{AccountId, SmimeCertRow, SmimeCertSource, Store, StoreError};

use crate::pgp::{BccCopy, Protected, Security, MAX_PROTECTED_BYTES};

/// The most recipients one encrypted message is sent to, To, Cc and Bcc together and the sender
/// not counted. `mailcrane_smime::MAX_RECIPIENTS` (256) is the reading cap, for mail from others;
/// this one keeps a send's key transports and Bcc copies within what a phone does at once.
pub const MAX_SEND_RECIPIENTS: usize = 100;

/// Why a message couldn't be protected with S/MIME. No variant carries message text, key
/// material or certificate bytes.
#[derive(Debug, thiserror::Error)]
pub enum SmimeProtectError {
    /// Encryption is on and no usable certificate is on file for these recipients (the addresses
    /// as the draft gave them, each once): none, all expired, none that may be encrypted to, or
    /// only EC or weak (RSA under 2048 bits) keys, which this release doesn't encrypt to.
    #[error("no usable encryption certificate for {} recipient(s)", addresses.len())]
    MissingCertificates {
        /// The recipients without one, in draft order, each once.
        addresses: Vec<String>,
    },
    /// The account has no usable certificate of its own for the sender's address (valid now,
    /// fit to sign or encrypt as asked, not weak) whose key the keystore holds.
    #[error("no usable S/MIME certificate of your own for the sender's address")]
    NoOwnCertificate,
    /// Signing was asked for a From that is an identity alias with no certificate of its own:
    /// the account's isn't used, its signature would name the account's address (#1677).
    #[error("the sender's address has no S/MIME certificate of its own")]
    NoCertificateForAlias,
    /// More than [`MAX_SEND_RECIPIENTS`] recipients for an encrypted message.
    #[error("more than {max} recipients")]
    TooManyRecipients {
        /// The limit.
        max: usize,
    },
    /// The message, or its copies together, would be larger than the limit
    /// ([`MAX_BUILD_CONTENT_BYTES`] for one, [`MAX_PROTECTED_BYTES`] for all).
    #[error("the protected message would be larger than {max} bytes")]
    TooLarge {
        /// The limit.
        max: usize,
    },
    /// The keystore refused or failed the signature: the screen lock is needed, the key was
    /// invalidated, or it is gone.
    #[error(transparent)]
    KeyOps(KeyOpsError),
    /// Building the CMS failed.
    #[error(transparent)]
    Cms(CmsBuildError),
    /// The message couldn't be built.
    #[error(transparent)]
    Build(#[from] BuildError),
    /// The store failed.
    #[error(transparent)]
    Store(#[from] StoreError),
}

impl From<CmsBuildError> for SmimeProtectError {
    fn from(e: CmsBuildError) -> Self {
        match e {
            CmsBuildError::KeyOps(e) => Self::KeyOps(e),
            CmsBuildError::TooLarge { max } => Self::TooLarge { max },
            other => Self::Cms(other),
        }
    }
}

/// A certificate of the account's own, with the keystore alias of its key.
pub(super) struct Own {
    pub(super) info: CertInfo,
    pub(super) alias: String,
}

/// A recipient's certificate, with what its SMIMECapabilities advertise.
#[derive(Clone)]
pub(super) struct Peer {
    pub(super) info: CertInfo,
    oaep_sha256: bool,
    aes256_gcm: bool,
}

/// The account's own certificate for `address` that `fit` accepts: valid at `now`, not weak,
/// its key in the keystore. The newest `not_before` wins (the store's order).
fn own_for(
    store: &Store,
    key_ops: &dyn SmimeKeyOps,
    account: AccountId,
    address: &str,
    now: i64,
    fit: fn(&CertInfo) -> bool,
) -> Result<Option<Own>, StoreError> {
    let rows = store.smime_certs_for_address(account, address.trim(), now)?;
    Ok(rows
        .into_iter()
        .filter(|r| r.source == SmimeCertSource::Own && valid_at(r, now))
        .filter_map(|r| {
            let info = parse_certificate(&r.der).ok()?;
            let alias = crate::smime::key_alias(account, &info.fingerprint);
            (fit(&info) && !info.key.weak && key_ops.has_key(&alias)).then_some(Own { info, alias })
        })
        .next())
}

/// The own certificate that signs for `address`: RSA, P-256 or P-384, fit to sign.
pub(super) fn own_signer(
    store: &Store,
    key_ops: &dyn SmimeKeyOps,
    account: AccountId,
    address: &str,
    now: i64,
) -> Result<Option<Own>, StoreError> {
    own_for(store, key_ops, account, address, now, |i| {
        i.can_sign && !matches!(i.key.algorithm, PublicKeyAlgorithm::Unsupported(_))
    })
}

/// The own certificate that copies are encrypted to for `address`: RSA, fit to be encrypted to.
/// The key ops must hold its key, or the Sent copy couldn't be read back.
fn own_recipient(
    store: &Store,
    key_ops: &dyn SmimeKeyOps,
    account: AccountId,
    address: &str,
    now: i64,
) -> Result<Option<Own>, StoreError> {
    own_for(store, key_ops, account, address, now, encryptable)
}

/// The own certificate a message from `from` is also encrypted to: From's own, else the
/// account's (an identity alias, #1661). [`protect`] and `choose_scheme` both use it.
pub(super) fn own_encryption(
    store: &Store,
    key_ops: &dyn SmimeKeyOps,
    account: AccountId,
    from: &str,
    now: i64,
) -> Result<Option<Own>, StoreError> {
    if let Some(own) = own_recipient(store, key_ops, account, from, now)? {
        return Ok(Some(own));
    }
    match account_address(store, account)? {
        Some(address) => own_recipient(store, key_ops, account, &address, now),
        None => Ok(None),
    }
}

/// The certificate to encrypt to for `address`, own or a correspondent's: valid at `now`, an RSA
/// key of 2048 bits or more that may be encrypted to. The newest `not_before` wins.
pub(super) fn recipient_for(
    store: &Store,
    account: AccountId,
    address: &str,
    now: i64,
) -> Result<Option<Peer>, StoreError> {
    let rows = store.smime_certs_for_address(account, address.trim(), now)?;
    Ok(rows
        .into_iter()
        .filter(|r| valid_at(r, now) && r.can_encrypt)
        .find_map(|r| {
            let info = parse_certificate(&r.der).ok()?;
            // RSA of 2048 to 4096 bits, as the envelope needs: anything else counts as missing,
            // found before the keystore is asked to sign.
            if !encryptable(&info) {
                return None;
            }
            let capabilities = r
                .capabilities
                .as_deref()
                .and_then(|c| parse_smime_capabilities(c).ok())
                .unwrap_or_default();
            Some(Peer {
                oaep_sha256: advertises_oaep_sha256(&capabilities),
                aes256_gcm: advertises_aes256_gcm(&capabilities),
                info,
            })
        }))
}

fn encryptable(info: &CertInfo) -> bool {
    info.can_encrypt
        && info.key.algorithm == PublicKeyAlgorithm::Rsa
        && mailcrane_smime::can_encrypt_to(info)
}

fn valid_at(row: &SmimeCertRow, now: i64) -> bool {
    row.not_before <= now && now <= row.not_after
}

/// The most entries of a stored chain [`signer_chain`] looks at: the builder carries at most
/// `MAX_CERTS_PER_MESSAGE` certificates, the leaf included, and this leaves room for a root,
/// unrelated certificates and entries that don't parse.
const MAX_CHAIN_READ: usize = 2 * MAX_CERTS_PER_MESSAGE;

/// The certificates to carry with `own`'s signature besides the leaf (#2430, RFC 5652 §5.1):
/// those on its certification path among the chain the keystore stored with its key at import
/// ([`certification_path`]), so a peer that holds only the root can build the path. The root,
/// entries that don't parse, and certificates off the path (an old leaf, someone else's
/// certificate the `.p12` bundled) are left out. An expired or not yet valid intermediate is
/// carried too: the peer's validation decides. A chain that can't be read sends the leaf alone:
/// never a reason to fail the send.
fn signer_chain(key_ops: &dyn SmimeKeyOps, own: &Own) -> Vec<CertInfo> {
    let Ok(ders) = key_ops.certificate_chain(&own.alias) else {
        return Vec::new();
    };
    let pool: Vec<CertInfo> = ders
        .iter()
        .take(MAX_CHAIN_READ)
        .filter_map(|der| parse_certificate(der).ok())
        .collect();
    certification_path(&own.info, &pool)
}

/// An upper bound on what a signature adds to a signed entity when it carries `certificates`
/// bytes of certificates: the base64 of the CMS (4/3, plus CRLF every 76 characters, so under
/// 3/2 of it) and a margin for the part's headers, the boundaries, the signed attributes and the
/// signature value.
fn signature_part_bound(certificates: usize) -> usize {
    const MARGIN: usize = 16 * 1024;
    (certificates / 2).saturating_mul(3).saturating_add(MARGIN)
}

/// What [`protect`] holds at its peak for an `entity`-byte message encrypted to `keys`
/// certificates and copied for `bcc` Bcc recipients: the entity and its signed form, each
/// finished copy (CMS in base64), and the CMS and its base64 of the one being built.
fn peak_bytes(entity: usize, keys: usize, bcc: usize) -> usize {
    let cms = |keys: usize| {
        entity
            .saturating_add(64 * 1024)
            .saturating_add(keys.saturating_mul(1024))
    };
    let copy = |keys: usize| {
        let c = cms(keys);
        c.saturating_mul(4) / 3 + c / 38 + 8 * 1024
    };
    entity
        .saturating_mul(3)
        .saturating_add(copy(keys))
        .saturating_add(copy(2).saturating_mul(bcc))
        .saturating_add(cms(keys.max(2)))
}

/// Signs and/or encrypts `draft` from `account` with S/MIME as `security` asks; `None` when it
/// asks for neither. `key_ops` signs with the own key (it may ask for the screen lock: called
/// last, once everything that can refuse the send has been checked).
///
/// Signing takes the own certificate for From only, never the account's under an identity alias
/// ([`SmimeProtectError::NoCertificateForAlias`]). Encrypting needs a certificate for every To,
/// Cc and Bcc address ([`SmimeProtectError::MissingCertificates`] names those without) and an own
/// one to encrypt to (From's, else the account's). The content cipher is AES-256-GCM
/// (AuthEnvelopedData) only when every recipient's certificate advertises it, else AES-256-CBC;
/// each recipient's key transport is OAEP-SHA-256 when its certificate advertises it, else
/// PKCS #1 v1.5; the sender's own is always PKCS #1 v1.5.
///
/// The Subject and the other outer headers are not encrypted, as with OpenPGP.
pub fn protect(
    store: &Store,
    key_ops: &dyn SmimeKeyOps,
    account: AccountId,
    draft: &OutgoingMessage,
    security: Security,
    now: i64,
) -> Result<Option<Protected>, SmimeProtectError> {
    if !security.sign && !security.encrypt {
        return Ok(None);
    }
    let account_own = account_address(store, account)?;
    let signer = if security.sign {
        match own_signer(store, key_ops, account, &draft.from.email, now)? {
            Some(own) => Some(own),
            None if is_alias(store, account, account_own.as_deref(), &draft.from.email) => {
                return Err(SmimeProtectError::NoCertificateForAlias);
            }
            None => return Err(SmimeProtectError::NoOwnCertificate),
        }
    } else {
        None
    };
    let chain = signer
        .as_ref()
        .map(|own| signer_chain(key_ops, own))
        .unwrap_or_default();
    // What signing adds to the entity: the signature, which carries the leaf and the chain
    // (in the signed entity, and so in every encrypted copy).
    let signed_extra = signer.as_ref().map_or(0, |own| {
        let certificates = chain
            .iter()
            .fold(own.info.der.len(), |sum, c| sum.saturating_add(c.der.len()));
        signature_part_bound(certificates)
    });
    let sign =
        |parts: &MessageParts| -> Result<Option<(Vec<u8>, &'static str)>, SmimeProtectError> {
            match &signer {
                Some(own) => {
                    let signed = build_signed_detached(
                        &parts.entity,
                        &own.info,
                        &chain,
                        &own.alias,
                        key_ops,
                        now,
                    )?;
                    Ok(Some((signed.der, signed.micalg)))
                }
                None => Ok(None),
            }
        };

    if !security.encrypt {
        let parts = build_parts(draft)?;
        check_size(parts.entity.len())?;
        let (signature, micalg) = sign(&parts)?.ok_or(SmimeProtectError::NoOwnCertificate)?;
        return Ok(Some(Protected {
            main: smime_signed_message(&parts, micalg, &signature),
            bcc: Vec::new(),
        }));
    }

    let own = own_encryption(store, key_ops, account, &draft.from.email, now)?
        .ok_or(SmimeProtectError::NoOwnCertificate)?;

    let mut visible: Vec<&str> = Vec::new();
    for a in draft.to.iter().chain(&draft.cc) {
        if !visible.iter().any(|have| same_address(have, &a.email)) {
            visible.push(&a.email);
        }
    }
    let mut hidden: Vec<&str> = Vec::new();
    for a in &draft.bcc {
        if !visible
            .iter()
            .chain(&hidden)
            .any(|have| same_address(have, &a.email))
        {
            hidden.push(&a.email);
        }
    }
    if visible.len().saturating_add(hidden.len()) > MAX_SEND_RECIPIENTS {
        return Err(SmimeProtectError::TooManyRecipients {
            max: MAX_SEND_RECIPIENTS,
        });
    }
    let mut found: Vec<(&str, Peer)> = Vec::new();
    let mut missing: Vec<String> = Vec::new();
    for address in visible.iter().chain(&hidden).copied() {
        match recipient_for(store, account, address, now)? {
            Some(peer) => found.push((address, peer)),
            None => missing.push(address.to_owned()),
        }
    }
    if !missing.is_empty() {
        return Err(SmimeProtectError::MissingCertificates { addresses: missing });
    }
    let peer_for = |address: &str| {
        found
            .iter()
            .find(|(a, _)| same_address(a, address))
            .map(|(_, p)| p)
    };

    let parts = build_parts(draft)?;
    // The signed entity is what gets enveloped: checked before signing, so a send refused for
    // its size never asks for the key first.
    let entity = parts.entity.len().saturating_add(signed_extra);
    check_size(entity)?;
    let keys = visible.len().saturating_add(1);
    if peak_bytes(entity, keys, hidden.len()) > MAX_PROTECTED_BYTES {
        return Err(SmimeProtectError::TooLarge {
            max: MAX_PROTECTED_BYTES,
        });
    }

    // Sign-then-encrypt (RFC 8551 §3.7): the envelope holds the `multipart/signed` entity.
    let plaintext = match sign(&parts)? {
        Some((signature, micalg)) => smime_signed_entity(&parts, micalg, &signature),
        None => parts.entity.clone(),
    };
    check_size(plaintext.len())?;

    let main_peers: Vec<&Peer> = visible.iter().filter_map(|a| peer_for(a)).collect();
    let main = envelope(&parts, &plaintext, &own, &main_peers)?;
    let mut bcc: Vec<BccCopy> = Vec::new();
    for address in hidden {
        let peer = peer_for(address).ok_or_else(|| SmimeProtectError::MissingCertificates {
            addresses: vec![address.to_owned()],
        })?;
        bcc.push(BccCopy {
            address: address.to_owned(),
            raw: envelope(&parts, &plaintext, &own, &[peer])?,
        });
    }
    Ok(Some(Protected { main, bcc }))
}

/// `plaintext` enveloped for `peers` and `own`, as the message with `parts`' outer headers. A
/// peer whose certificate is `own`'s (the sender in To) is encrypted to once, as the sender.
fn envelope(
    parts: &MessageParts,
    plaintext: &[u8],
    own: &Own,
    peers: &[&Peer],
) -> Result<Vec<u8>, SmimeProtectError> {
    let mut recipients: Vec<EnvelopeRecipient<'_>> = vec![EnvelopeRecipient {
        certificate: &own.info,
        // Whatever the certificate advertises: the keystore of this device decrypts PKCS #1 v1.5
        // on every API level, OAEP-SHA-256 only from API 35 (#2422).
        transport: KeyTransport::Pkcs1v15,
    }];
    let mut seen: Vec<&str> = vec![&own.info.fingerprint];
    for peer in peers {
        if seen.contains(&peer.info.fingerprint.as_str()) {
            continue;
        }
        seen.push(&peer.info.fingerprint);
        recipients.push(EnvelopeRecipient {
            certificate: &peer.info,
            transport: if peer.oaep_sha256 {
                KeyTransport::OaepSha256
            } else {
                KeyTransport::Pkcs1v15
            },
        });
    }
    // This app reads GCM, so the sender's own copy never holds it back.
    let gcm = peers.iter().all(|p| p.aes256_gcm);
    let cipher = if gcm {
        ContentCipher::Aes256Gcm
    } else {
        ContentCipher::Aes256Cbc
    };
    let cms = build_enveloped(plaintext, &recipients, cipher)?;
    Ok(smime_enveloped_message(parts, &cms, gcm))
}

/// A draft's server copy (#668, as `crate::pgp::encrypt_to_self`): `draft` enveloped to the
/// sender's own certificate only (PKCS #1 v1.5, AES-256-CBC), so the server's Drafts folder never
/// holds its text in the clear while the user's other devices can still open it. It isn't signed
/// and needs only the certificate's public key, so it runs in a background sync with no screen
/// lock. The Subject moves inside, as OpenPGP's does.
///
/// It takes the own certificate's public key only and doesn't ask the keystore: a key the
/// keystore lost makes the copy unreadable here, but never leaves it in the clear.
/// [`SmimeProtectError::NoOwnCertificate`] when no own certificate for `draft.from` (else the
/// account's address) can be encrypted to: the caller keeps the draft on the device.
pub fn encrypt_to_self(
    store: &Store,
    account: AccountId,
    draft: &OutgoingMessage,
    now: i64,
) -> Result<Vec<u8>, SmimeProtectError> {
    let own_cert = |address: &str| -> Result<Option<CertInfo>, StoreError> {
        let rows = store.smime_certs_for_address(account, address.trim(), now)?;
        Ok(rows
            .into_iter()
            .filter(|r| r.source == SmimeCertSource::Own && valid_at(r, now))
            .filter_map(|r| parse_certificate(&r.der).ok())
            .find(|i| encryptable(i) && !i.key.weak))
    };
    let own = match own_cert(&draft.from.email)? {
        Some(own) => own,
        None => match account_address(store, account)? {
            Some(address) => own_cert(&address)?,
            None => None,
        }
        .ok_or(SmimeProtectError::NoOwnCertificate)?,
    };
    let mut parts = build_parts(draft)?;
    crate::pgp::protect_subject(&mut parts);
    check_size(parts.entity.len())?;
    let cms = build_enveloped(
        &parts.entity,
        &[EnvelopeRecipient {
            certificate: &own,
            transport: KeyTransport::Pkcs1v15,
        }],
        ContentCipher::Aes256Cbc,
    )?;
    Ok(smime_enveloped_message(&parts, &cms, false))
}

fn check_size(len: usize) -> Result<(), SmimeProtectError> {
    if len > MAX_BUILD_CONTENT_BYTES {
        return Err(SmimeProtectError::TooLarge {
            max: MAX_BUILD_CONTENT_BYTES,
        });
    }
    Ok(())
}

/// The account's address, lower-cased; `None` when the account is gone.
pub(super) fn account_address(
    store: &Store,
    account: AccountId,
) -> Result<Option<String>, StoreError> {
    Ok(store
        .get_account(account)?
        .map(|a| a.details.email.trim().to_ascii_lowercase()))
}

pub(super) fn same_address(a: &str, b: &str) -> bool {
    a.trim().eq_ignore_ascii_case(b.trim())
}

/// Whether `from` is one of `account`'s identity aliases (#1661): an address a stored JMAP
/// identity covers, other than the account's own. An unreadable list counts as none.
fn is_alias(store: &Store, account: AccountId, account_own: Option<&str>, from: &str) -> bool {
    if account_own.is_some_and(|own| same_address(own, from)) {
        return false;
    }
    store.jmap_identities(account).is_ok_and(|list| {
        list.iter()
            .any(|i| crate::compose::identity::identity_covers(&i.email, from.trim()))
    })
}

/// Key ops with no key: what a send gets until the platform's are passed in (#668, part B). Every
/// S/MIME send that needs the own key then fails with [`SmimeProtectError::NoOwnCertificate`],
/// never as plaintext.
pub(crate) struct NoSmimeKeys;

impl SmimeKeyOps for NoSmimeKeys {
    fn sign(&self, _: &str, _: SignatureAlgorithm, _: &[u8]) -> Result<Vec<u8>, KeyOpsError> {
        Err(KeyOpsError::AliasMissing)
    }

    fn decrypt_key_transport(
        &self,
        _: &str,
        _: KeyTransport,
        _: &[u8],
    ) -> Result<zeroize::Zeroizing<Vec<u8>>, KeyOpsError> {
        Err(KeyOpsError::AliasMissing)
    }

    fn has_key(&self, _: &str) -> bool {
        false
    }
}
