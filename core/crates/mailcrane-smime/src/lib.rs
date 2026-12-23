//! S/MIME for Mailcrane, on bytes only (ADR 0015).
//!
//! This crate parses X.509 certificates ([`parse_certificate`]), the structure of CMS messages
//! ([`parse_content_info`]) and PKCS#12 files ([`pkcs12::parse`]), and defines the two platform
//! traits the rest of S/MIME is built on: [`SmimeKeyOps`] (private-key operations, which happen
//! only in the platform keystore) and [`ChainValidator`] (certificate path validation, the
//! platform's). It verifies signed-data ([`verify_detached`], [`verify_opaque`]) and decrypts
//! enveloped-data and authEnveloped-data ([`decrypt`]) (#667); judging the result (trust, the
//! sender's address, the EFAIL rules) is `mailcrane-core`'s. It builds the CMS of an outgoing
//! message ([`build_signed_detached`], [`build_enveloped`], #668), signing only through
//! [`SmimeKeyOps`].
//!
//! Every input is treated as hostile (AGENTS.md §3): sizes are checked before parsing, BER is
//! normalised to DER under depth and element caps ([`ber::to_der`]), nothing here panics on bad
//! bytes, and errors never carry input bytes, key material or passwords.
//!
//! The in-Rust implementations of the two traits (`test_ops`) exist only for tests, behind
//! `cfg(test)` or the `test-key-ops` feature: a production in-Rust private-key implementation is
//! forbidden (ADR 0015, decision 6), and `tests/guards.rs` enforces it.

#![forbid(unsafe_code)]

pub mod ber;
mod cert;
mod chain;
mod cms;
mod cms_build;
mod cms_enveloped;
mod cms_signed;
mod digest;
mod ess;
mod key_ops;
pub mod pkcs12;
#[cfg(any(test, feature = "test-key-ops"))]
pub mod test_ops;

pub use cert::{
    is_valid_address, parse_certificate, parse_smime_capabilities, CertError, CertInfo, KeyUsage,
    PublicKeyAlgorithm, PublicKeyInfo, SmimeCapability, UnsupportedKeyType,
};
pub use chain::{ChainStatus, ChainUsage, ChainValidator, Revocation, REVOCATION};
pub use cms::{
    is_signed_data, parse_content_info, CmsContent, CmsError, CmsIdentifier, EnvelopedSummary,
    RecipientKind, RecipientSummary, SignedSummary, SignerSummary,
};
pub use cms_build::{
    advertises_aes256_gcm, advertises_oaep_sha256, build_enveloped, build_signed_detached,
    can_encrypt_to, certification_path, CmsBuildError, ContentCipher, EnvelopeRecipient, SignedCms,
    MAX_BUILD_CONTENT_BYTES, MAX_BUILD_RECIPIENTS,
};
pub use cms_enveloped::{decrypt, DecryptError, Decrypted, OwnKey};
pub use cms_signed::{
    verify_detached, verify_opaque, SignedVerification, SignerCheck, SignerResult, VerifyError,
    MAX_CHECKED_SIGNERS,
};
pub use key_ops::{
    KeyAlgorithm, KeyOpsError, KeyTransport, SignatureAlgorithm, SmimeKeyOps, SmimeKeyStore,
};

/// The largest CMS message [`parse_content_info`] accepts, checked before parsing.
pub const MAX_CMS_BYTES: usize = 32 * 1024 * 1024;

/// The largest certificate [`parse_certificate`] accepts, checked before parsing.
pub const MAX_CERT_BYTES: usize = 64 * 1024;

/// The largest PKCS#12 file [`pkcs12::parse`] accepts, checked before parsing.
pub const MAX_PKCS12_BYTES: usize = 1024 * 1024;

/// The deepest nesting of constructed ASN.1 elements any parser here reads. A CAdES signer's
/// signingCertificateV2 issuer name sits 17 levels down in its ContentInfo (#667), so 16 was
/// too few for real mail; 32 keeps the recursion shallow.
pub const MAX_DEPTH: usize = 32;

/// The most certificates one CMS message or PKCS#12 file may carry.
pub const MAX_CERTS_PER_MESSAGE: usize = 16;

/// The most signers one CMS signed-data may name.
pub const MAX_SIGNERS: usize = 16;

/// The most recipients one CMS enveloped-data may name.
pub const MAX_RECIPIENTS: usize = 256;

/// The most attributes one signer may carry in its signed or unsigned set, and the most values
/// one attribute may hold: `cms` sorts these sets when decoding them.
pub const MAX_ATTRIBUTES: usize = 64;

/// The highest PBKDF2 or PKCS#12 KDF iteration count [`pkcs12::parse`] runs: a hostile file must
/// not keep a core busy for minutes.
pub const MAX_KDF_ITERATIONS: u32 = 2_000_000;

/// Upper-case hex of `bytes`.
pub(crate) fn hex_upper(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        let _ = write!(out, "{b:02X}");
    }
    out
}

/// The DER form of an OID as a dotted string.
pub(crate) fn oid_string(oid: &der::asn1::ObjectIdentifier) -> String {
    oid.to_string()
}
