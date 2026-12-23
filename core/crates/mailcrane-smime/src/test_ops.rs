//! In-Rust [`SmimeKeyOps`], [`SmimeKeyStore`] and [`ChainValidator`], for tests only.
//!
//! Compiled only under `cfg(test)` or the `test-key-ops` feature, which only a
//! `[dev-dependencies]` entry may turn on (`tests/guards.rs`). This is the one file in the crate
//! allowed to hold a private key in a crypto type (ADR 0015, decision 6).

use std::collections::BTreeMap;
use std::sync::Mutex;

use der::{Decode, Encode};
use p256::ecdsa::signature::hazmat::{PrehashSigner, PrehashVerifier};
use rsa::pkcs1::DecodeRsaPublicKey;
use rsa::pkcs8::DecodePrivateKey;
use rsa::{Oaep, Pkcs1v15Encrypt, Pkcs1v15Sign, RsaPrivateKey, RsaPublicKey};
use sha1::Sha1;
use sha2::{Digest, Sha256, Sha384, Sha512};
use x509_cert::Certificate;
use zeroize::Zeroizing;

use crate::cert::parse_certificate;
use crate::chain::{ChainStatus, ChainUsage, ChainValidator};
use crate::key_ops::{
    KeyAlgorithm, KeyOpsError, KeyTransport, SignatureAlgorithm, SmimeKeyOps, SmimeKeyStore,
};

/// A stored key: its algorithm and PKCS #8 DER.
type StoredKey = (KeyAlgorithm, Zeroizing<Vec<u8>>);

/// A keystore in memory.
#[derive(Default)]
pub struct TestKeyOps {
    keys: Mutex<BTreeMap<String, StoredKey>>,
    /// The chain each key was imported with, leaf first, as given.
    chains: Mutex<BTreeMap<String, Vec<Vec<u8>>>>,
}

impl TestKeyOps {
    /// An empty store.
    pub fn new() -> Self {
        Self::default()
    }

    fn key(&self, alias: &str) -> Result<(KeyAlgorithm, Zeroizing<Vec<u8>>), KeyOpsError> {
        let keys = self.keys.lock().map_err(|_| KeyOpsError::Failed {
            reason: "store poisoned",
        })?;
        let (algorithm, pkcs8) = keys.get(alias).ok_or(KeyOpsError::AliasMissing)?;
        Ok((*algorithm, pkcs8.clone()))
    }
}

const POISONED: KeyOpsError = KeyOpsError::Failed {
    reason: "store poisoned",
};

const BAD_KEY: KeyOpsError = KeyOpsError::Failed {
    reason: "stored key unreadable",
};

impl SmimeKeyOps for TestKeyOps {
    fn sign(
        &self,
        alias: &str,
        algorithm: SignatureAlgorithm,
        digest: &[u8],
    ) -> Result<Vec<u8>, KeyOpsError> {
        if digest.len() != algorithm.digest_len() {
            return Err(KeyOpsError::Failed {
                reason: "digest length",
            });
        }
        let (key_algorithm, pkcs8) = self.key(alias)?;
        let failed = |_| KeyOpsError::Failed { reason: "sign" };
        match (key_algorithm, algorithm) {
            (KeyAlgorithm::Rsa, SignatureAlgorithm::RsaPkcs1Sha256)
            | (KeyAlgorithm::Rsa, SignatureAlgorithm::RsaPkcs1Sha384)
            | (KeyAlgorithm::Rsa, SignatureAlgorithm::RsaPkcs1Sha512) => {
                let key = RsaPrivateKey::from_pkcs8_der(&pkcs8).map_err(|_| BAD_KEY)?;
                let scheme = match algorithm {
                    SignatureAlgorithm::RsaPkcs1Sha256 => Pkcs1v15Sign::new::<Sha256>(),
                    SignatureAlgorithm::RsaPkcs1Sha384 => Pkcs1v15Sign::new::<Sha384>(),
                    _ => Pkcs1v15Sign::new::<Sha512>(),
                };
                key.sign(scheme, digest).map_err(failed)
            }
            (
                KeyAlgorithm::EcdsaP256,
                SignatureAlgorithm::EcdsaSha256 | SignatureAlgorithm::EcdsaSha384,
            ) => {
                let key = p256::ecdsa::SigningKey::from_pkcs8_der(&pkcs8).map_err(|_| BAD_KEY)?;
                let sig: p256::ecdsa::Signature = key
                    .sign_prehash(digest)
                    .map_err(|_| KeyOpsError::Failed { reason: "sign" })?;
                Ok(sig.to_der().as_bytes().to_vec())
            }
            (
                KeyAlgorithm::EcdsaP384,
                SignatureAlgorithm::EcdsaSha256 | SignatureAlgorithm::EcdsaSha384,
            ) => {
                let key = p384::ecdsa::SigningKey::from_pkcs8_der(&pkcs8).map_err(|_| BAD_KEY)?;
                let sig: p384::ecdsa::Signature = key
                    .sign_prehash(digest)
                    .map_err(|_| KeyOpsError::Failed { reason: "sign" })?;
                Ok(sig.to_der().as_bytes().to_vec())
            }
            _ => Err(KeyOpsError::Unsupported),
        }
    }

    fn decrypt_key_transport(
        &self,
        alias: &str,
        padding: KeyTransport,
        wrapped: &[u8],
    ) -> Result<Zeroizing<Vec<u8>>, KeyOpsError> {
        let (algorithm, pkcs8) = self.key(alias)?;
        if algorithm != KeyAlgorithm::Rsa {
            return Err(KeyOpsError::Unsupported);
        }
        let key = RsaPrivateKey::from_pkcs8_der(&pkcs8).map_err(|_| BAD_KEY)?;
        let plain = match padding {
            KeyTransport::Pkcs1v15 => key.decrypt(Pkcs1v15Encrypt, wrapped),
            KeyTransport::OaepSha1 => key.decrypt(Oaep::new::<Sha1>(), wrapped),
            KeyTransport::OaepSha256 => key.decrypt(Oaep::new::<Sha256>(), wrapped),
        };
        plain
            .map(Zeroizing::new)
            .map_err(|_| KeyOpsError::Failed { reason: "decrypt" })
    }

    fn has_key(&self, alias: &str) -> bool {
        self.key(alias).is_ok()
    }

    fn certificate_chain(&self, alias: &str) -> Result<Vec<Vec<u8>>, KeyOpsError> {
        let chains = self.chains.lock().map_err(|_| POISONED)?;
        chains.get(alias).cloned().ok_or(KeyOpsError::AliasMissing)
    }
}

impl SmimeKeyStore for TestKeyOps {
    fn import_private_key(
        &self,
        alias: &str,
        algorithm: KeyAlgorithm,
        pkcs8: &[u8],
        chain: &[Vec<u8>],
    ) -> Result<(), KeyOpsError> {
        // Lock order: keys, then chains (as in `delete_key`).
        let mut keys = self.keys.lock().map_err(|_| POISONED)?;
        let mut chains = self.chains.lock().map_err(|_| POISONED)?;
        keys.insert(
            alias.to_owned(),
            (algorithm, Zeroizing::new(pkcs8.to_vec())),
        );
        chains.insert(alias.to_owned(), chain.to_vec());
        Ok(())
    }

    fn delete_key(&self, alias: &str) -> Result<(), KeyOpsError> {
        let mut keys = self.keys.lock().map_err(|_| POISONED)?;
        let mut chains = self.chains.lock().map_err(|_| POISONED)?;
        keys.remove(alias);
        chains.remove(alias);
        Ok(())
    }

    fn aliases(&self) -> Result<Vec<String>, KeyOpsError> {
        let keys = self.keys.lock().map_err(|_| KeyOpsError::Failed {
            reason: "store poisoned",
        })?;
        Ok(keys.keys().cloned().collect())
    }
}

/// A path validator that trusts the given roots and checks names, validity periods, usage and
/// RSA-SHA-256 or ECDSA-SHA-256/384 signatures. Nothing else of RFC 5280 §6: tests only.
pub struct TestChainValidator {
    roots: Vec<Vec<u8>>,
}

const SHA256_WITH_RSA: der::asn1::ObjectIdentifier =
    der::asn1::ObjectIdentifier::new_unwrap("1.2.840.113549.1.1.11");
const ECDSA_WITH_SHA256: der::asn1::ObjectIdentifier =
    der::asn1::ObjectIdentifier::new_unwrap("1.2.840.10045.4.3.2");
const ECDSA_WITH_SHA384: der::asn1::ObjectIdentifier =
    der::asn1::ObjectIdentifier::new_unwrap("1.2.840.10045.4.3.3");

impl TestChainValidator {
    /// Trusts `roots` (DER).
    pub fn new(roots: Vec<Vec<u8>>) -> Self {
        Self { roots }
    }
}

fn signed_by(cert: &Certificate, issuer: &Certificate) -> bool {
    let Ok(tbs) = cert.tbs_certificate.to_der() else {
        return false;
    };
    let Some(signature) = cert.signature.as_bytes() else {
        return false;
    };
    let key = issuer
        .tbs_certificate
        .subject_public_key_info
        .subject_public_key
        .raw_bytes();
    match cert.signature_algorithm.oid {
        SHA256_WITH_RSA => RsaPublicKey::from_pkcs1_der(key).is_ok_and(|k| {
            k.verify(
                Pkcs1v15Sign::new::<Sha256>(),
                &Sha256::digest(&tbs),
                signature,
            )
            .is_ok()
        }),
        oid @ (ECDSA_WITH_SHA256 | ECDSA_WITH_SHA384) => {
            let digest = if oid == ECDSA_WITH_SHA256 {
                Sha256::digest(&tbs).to_vec()
            } else {
                Sha384::digest(&tbs).to_vec()
            };
            let p256_ok = p256::ecdsa::VerifyingKey::from_sec1_bytes(key).is_ok_and(|k| {
                p256::ecdsa::Signature::from_der(signature)
                    .is_ok_and(|s| k.verify_prehash(&digest, &s).is_ok())
            });
            p256_ok
                || p384::ecdsa::VerifyingKey::from_sec1_bytes(key).is_ok_and(|k| {
                    p384::ecdsa::Signature::from_der(signature)
                        .is_ok_and(|s| k.verify_prehash(&digest, &s).is_ok())
                })
        }
        _ => false,
    }
}

impl ChainValidator for TestChainValidator {
    fn validate(&self, chain: &[Vec<u8>], at: i64, usage: ChainUsage) -> ChainStatus {
        let Some(leaf) = chain.first() else {
            return ChainStatus::Failed;
        };
        let Ok(info) = parse_certificate(leaf) else {
            return ChainStatus::Failed;
        };
        let allowed = match usage {
            ChainUsage::Signing => info.can_sign,
            ChainUsage::Encryption => info.can_encrypt,
        };
        if !allowed {
            return ChainStatus::Untrusted;
        }
        let mut pool = Vec::new();
        for der in chain.iter().chain(self.roots.iter()) {
            match Certificate::from_der(der) {
                Ok(c) => pool.push((der.as_slice(), c)),
                Err(_) => return ChainStatus::Failed,
            }
        }
        let mut current = 0;
        for _ in 0..=crate::MAX_CERTS_PER_MESSAGE {
            let (der, cert) = &pool[current];
            let Ok(cert_info) = parse_certificate(der) else {
                return ChainStatus::Failed;
            };
            if at < cert_info.not_before {
                return ChainStatus::NotYetValid;
            }
            if at > cert_info.not_after {
                return ChainStatus::Expired;
            }
            let trusted_root = self.roots.iter().any(|r| r.as_slice() == *der);
            let issuer = pool.iter().position(|(_, candidate)| {
                candidate.tbs_certificate.subject == cert.tbs_certificate.issuer
                    && signed_by(cert, candidate)
            });
            match issuer {
                Some(i) if trusted_root && i == current => return ChainStatus::Trusted,
                _ if trusted_root => return ChainStatus::Trusted,
                Some(i) if i != current => current = i,
                _ => return ChainStatus::Untrusted,
            }
        }
        ChainStatus::Untrusted
    }
}
