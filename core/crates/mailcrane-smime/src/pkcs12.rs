//! PKCS #12 files (RFC 7292): import of an S/MIME identity.
//!
//! [`parse`] checks the MAC, decrypts the bags, and returns the leaf certificate, the rest of
//! the chain and the private key as PKCS #8 bytes in a [`PrivateKeyMaterial`], which the caller
//! hands straight to [`crate::SmimeKeyStore::import_private_key`] and drops (ADR 0015,
//! decision 6). The private key is never parsed into a crypto type here: the leaf is matched by
//! `localKeyId` or by comparing public-key bytes.
//!
//! Supported: HMAC-SHA-1/256/384/512 MACs with the PKCS #12 KDF (RFC 7292 Appendix B); PBES2
//! with PBKDF2 (HMAC-SHA-1/224/256/384/512) and AES-128/192/256-CBC, DES-EDE3-CBC or RC2-CBC
//! (RFC 8018); the legacy PKCS #12 PBEs with SHA-1 and 3-key 3DES, 40-bit RC2 or 128-bit RC2
//! (RFC 7292 Appendix C), which Windows and older exports still write. RC4, 2-key 3DES and
//! PKCS #5 v1.5 PBEs give [`Pkcs12Error::LegacyCipher`].

use cbc::cipher::block_padding::Pkcs7;
use cbc::cipher::{BlockDecryptMut, InnerIvInit, KeyIvInit};
use cms::content_info::ContentInfo;
use der::asn1::{AnyRef, ObjectIdentifier, OctetStringRef, UintRef};
use der::{Any, Decode, Encode, Sequence, Tag, TagNumber, Tagged};
use hmac::{Hmac, Mac};
use pkcs12::pfx::Pfx;
use pkcs12::safe_bag::SafeBag;
use sha1::Sha1;
use sha2::{Digest, Sha224, Sha256, Sha384, Sha512};
use spki::AlgorithmIdentifierOwned;
use thiserror::Error;
use zeroize::{Zeroize, Zeroizing};

use crate::ber::{self, BerError};
use crate::cert::{parse_certificate, CertError, CertInfo, PublicKeyAlgorithm};
use crate::key_ops::KeyAlgorithm;
use crate::{MAX_CERTS_PER_MESSAGE, MAX_KDF_ITERATIONS, MAX_PKCS12_BYTES};

const ID_DATA: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.2.840.113549.1.7.1");
const ID_ENCRYPTED_DATA: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.2.840.113549.1.7.6");
const LOCAL_KEY_ID: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.2.840.113549.1.9.22");
const ID_SHA1: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.3.14.3.2.26");
const ID_SHA256: ObjectIdentifier = ObjectIdentifier::new_unwrap("2.16.840.1.101.3.4.2.1");
const ID_SHA384: ObjectIdentifier = ObjectIdentifier::new_unwrap("2.16.840.1.101.3.4.2.2");
const ID_SHA512: ObjectIdentifier = ObjectIdentifier::new_unwrap("2.16.840.1.101.3.4.2.3");
const PBES2: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.2.840.113549.1.5.13");
const PBKDF2: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.2.840.113549.1.5.12");
const HMAC_SHA1: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.2.840.113549.2.7");
const HMAC_SHA224: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.2.840.113549.2.8");
const HMAC_SHA256: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.2.840.113549.2.9");
const HMAC_SHA384: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.2.840.113549.2.10");
const HMAC_SHA512: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.2.840.113549.2.11");
const AES128_CBC: ObjectIdentifier = ObjectIdentifier::new_unwrap("2.16.840.1.101.3.4.1.2");
const AES192_CBC: ObjectIdentifier = ObjectIdentifier::new_unwrap("2.16.840.1.101.3.4.1.22");
const AES256_CBC: ObjectIdentifier = ObjectIdentifier::new_unwrap("2.16.840.1.101.3.4.1.42");
const DES_EDE3_CBC: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.2.840.113549.3.7");
const RC2_CBC: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.2.840.113549.3.2");
/// The PKCS #5 v1.5 PBEs (RFC 8018 §A.3): pbeWithMD2AndDES-CBC and friends, 1.2.840.113549.1.5.x
/// for x in 1, 3, 4, 6, 10, 11.
const PKCS5_V15_ARC: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x05];
const RSA_ENCRYPTION: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.2.840.113549.1.1.1");
const EC_PUBLIC_KEY: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.2.840.10045.2.1");
const SECP256R1: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.2.840.10045.3.1.7");
const SECP384R1: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.3.132.0.34");

/// The most ContentInfos an AuthenticatedSafe, or bags a file, may hold.
const MAX_BAGS: usize = 64;
/// How deep safeContentsBag nesting may go.
const MAX_BAG_DEPTH: usize = 4;

/// Why a PKCS #12 file was refused. Never carries the password, key bytes or input.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum Pkcs12Error {
    /// The MAC didn't verify, or (with no MAC) decryption failed: almost always a wrong password.
    #[error("wrong password")]
    WrongPassword,
    /// Not a PKCS #12 file (a PEM file, a certificate, garbage), or one whose structure is broken,
    /// or one using a MAC or encryption this crate doesn't know.
    #[error("not a valid PKCS #12 file")]
    Malformed,
    /// Encrypted with RC4, 2-key 3DES or a PKCS #5 v1.5 PBE: re-export it with a modern cipher.
    #[error("encrypted with an obsolete cipher")]
    LegacyCipher,
    /// Over a size, count, depth or iteration limit.
    #[error("over a size, count or iteration limit")]
    OverLimit,
    /// No private key in the file.
    #[error("no private key in the file")]
    NoKey,
    /// The private key has no certificate in the file.
    #[error("no certificate matches the private key")]
    NoMatchingCertificate,
    /// The private key isn't RSA, ECDSA P-256 or ECDSA P-384.
    #[error("unsupported private key type")]
    UnsupportedKey,
}

/// A private key on its way to the keystore: PKCS #8 DER, zeroised on drop. Deliberately not
/// `Clone`, `Display` or serialisable, and its `Debug` prints the algorithm only.
pub struct PrivateKeyMaterial {
    algorithm: KeyAlgorithm,
    pkcs8: Zeroizing<Vec<u8>>,
}

impl PrivateKeyMaterial {
    /// The key's algorithm.
    pub fn algorithm(&self) -> KeyAlgorithm {
        self.algorithm
    }

    /// The PKCS #8 PrivateKeyInfo, DER, for [`crate::SmimeKeyStore::import_private_key`].
    pub fn pkcs8_der(&self) -> &[u8] {
        &self.pkcs8
    }
}

impl std::fmt::Debug for PrivateKeyMaterial {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PrivateKeyMaterial")
            .field("algorithm", &self.algorithm)
            .finish_non_exhaustive()
    }
}

/// What a PKCS #12 file holds.
#[derive(Debug)]
pub struct Pkcs12Contents {
    /// The certificate of the private key.
    pub leaf: CertInfo,
    /// The other certificates in the file, in file order (usually the issuing CAs).
    pub chain: Vec<CertInfo>,
    /// The private key.
    pub key: PrivateKeyMaterial,
}

/// The most KDF work one [`parse`] call does, in hash iterations (iteration count times output
/// blocks, summed over the MAC, every PBE and PBKDF2 run and every password encoding tried).
/// [`MAX_KDF_ITERATIONS`] caps each run; this caps their sum, so a file with many encrypted bags
/// can't multiply it. Four runs at the per-run cap fit, which covers every exporter seen.
pub const MAX_KDF_WORK: u64 = 4 * MAX_KDF_ITERATIONS as u64;

/// What is left of [`MAX_KDF_WORK`] for one parse.
struct Work(std::cell::Cell<u64>);

impl Work {
    fn new() -> Self {
        Self(std::cell::Cell::new(MAX_KDF_WORK))
    }

    /// Takes `rounds` iterations for `len` output bytes of a hash with `hash_len`-byte output,
    /// before the KDF runs. [`Pkcs12Error::OverLimit`] when the budget can't cover it.
    fn charge(&self, rounds: u32, len: usize, hash_len: usize) -> Result<(), Pkcs12Error> {
        let blocks =
            u64::try_from(len.div_ceil(hash_len.max(1))).map_err(|_| Pkcs12Error::OverLimit)?;
        let cost = u64::from(rounds).saturating_mul(blocks.max(1));
        let left = self
            .0
            .get()
            .checked_sub(cost)
            .ok_or(Pkcs12Error::OverLimit)?;
        self.0.set(left);
        Ok(())
    }
}

/// The password encoding being tried and the work budget, passed down the decryption path.
struct Ctx<'a> {
    pw: &'a Password,
    work: &'a Work,
}

/// One password encoding to try: the PKCS #12 KDF takes a BMPString with a two-byte
/// terminator (RFC 7292 Appendix B.1); PBES2 takes the UTF-8 bytes.
struct Password {
    bmp: Zeroizing<Vec<u8>>,
    utf8: Zeroizing<Vec<u8>>,
}

fn password_candidates(password: &str) -> Vec<Password> {
    let mut bmp = Zeroizing::new(Vec::with_capacity(password.len() * 2 + 2));
    for unit in password.encode_utf16() {
        bmp.extend_from_slice(&unit.to_be_bytes());
    }
    bmp.extend_from_slice(&[0, 0]);
    let mut out = vec![Password {
        bmp,
        utf8: Zeroizing::new(password.as_bytes().to_vec()),
    }];
    if password.is_empty() {
        // Some exporters write an empty password as no bytes at all rather than the terminator.
        out.push(Password {
            bmp: Zeroizing::new(Vec::new()),
            utf8: Zeroizing::new(Vec::new()),
        });
    }
    out
}

/// Parses a PKCS #12 file with `password`. See [`Pkcs12Contents`].
pub fn parse(input: &[u8], password: &str) -> Result<Pkcs12Contents, Pkcs12Error> {
    if input.len() > MAX_PKCS12_BYTES {
        return Err(Pkcs12Error::OverLimit);
    }
    // A plain keyBag in an unencrypted safe is in here: zeroised on drop.
    let der = Zeroizing::new(normalise(input)?);
    let pfx = Pfx::from_der(&der).map_err(|_| Pkcs12Error::Malformed)?;
    if pfx.auth_safe.content_type != ID_DATA {
        // Public-key integrity mode (signed-data) isn't used for S/MIME identities.
        return Err(Pkcs12Error::Malformed);
    }
    let auth_safe = octets(&pfx.auth_safe.content)?;
    let candidates = password_candidates(password);
    let work = Work::new();
    let (passwords, mac_checked) = match &pfx.mac_data {
        Some(mac) => (vec![verify_mac(mac, auth_safe, &candidates, &work)?], true),
        None => (candidates.iter().collect(), false),
    };
    for pw in passwords {
        // A shrouded key bag is decrypted in `read_safes` but only read in `assemble`, so a
        // garbage key shows there.
        match read_safes(auth_safe, &Ctx { pw, work: &work }).and_then(assemble) {
            Ok(contents) => return Ok(contents),
            // With a verified MAC the password is right, so a decryption failure is corruption.
            Err(Pkcs12Error::WrongPassword) if mac_checked => return Err(Pkcs12Error::Malformed),
            // Without a MAC, a wrong password that happens to leave valid padding (about 1 in
            // 256) decrypts to garbage, which the parser then refuses: that is a wrong password
            // too, and the next candidate is still tried (#2146 self-review).
            Err(Pkcs12Error::WrongPassword | Pkcs12Error::Malformed | Pkcs12Error::OverLimit)
                if !mac_checked => {}
            Err(e) => return Err(e),
        }
    }
    Err(Pkcs12Error::WrongPassword)
}

fn normalise(input: &[u8]) -> Result<Vec<u8>, Pkcs12Error> {
    ber::to_der(input, &ber::Limits::new(MAX_PKCS12_BYTES)).map_err(|e| match e {
        BerError::TooLarge | BerError::TooManyElements | BerError::TooDeep => {
            Pkcs12Error::OverLimit
        }
        _ => Pkcs12Error::Malformed,
    })
}

/// The content octets of an `[0] EXPLICIT OCTET STRING` content (already normalised).
fn octets(content: &Any) -> Result<&[u8], Pkcs12Error> {
    if content.tag() != Tag::OctetString {
        return Err(Pkcs12Error::Malformed);
    }
    Ok(content.value())
}

fn iterations(count: i64) -> Result<u32, Pkcs12Error> {
    if count < 1 {
        return Err(Pkcs12Error::Malformed);
    }
    let count = u32::try_from(count).map_err(|_| Pkcs12Error::OverLimit)?;
    if count > MAX_KDF_ITERATIONS {
        return Err(Pkcs12Error::OverLimit);
    }
    Ok(count)
}

/// Checks the MAC (RFC 7292 §5.1, Appendix B) and returns the password encoding that matched.
fn verify_mac<'p>(
    mac: &pkcs12::mac_data::MacData,
    data: &[u8],
    candidates: &'p [Password],
    work: &Work,
) -> Result<&'p Password, Pkcs12Error> {
    let rounds = iterations(i64::from(mac.iterations))?;
    let salt = mac.mac_salt.as_bytes();
    let expected = mac.mac.digest.as_bytes();
    let algorithm = mac.mac.algorithm.oid;
    for pw in candidates {
        let ok = match algorithm {
            ID_SHA1 => check_mac::<Hmac<Sha1>, Sha1>(64, pw, salt, rounds, data, expected, work),
            ID_SHA256 => {
                check_mac::<Hmac<Sha256>, Sha256>(64, pw, salt, rounds, data, expected, work)
            }
            ID_SHA384 => {
                check_mac::<Hmac<Sha384>, Sha384>(128, pw, salt, rounds, data, expected, work)
            }
            ID_SHA512 => {
                check_mac::<Hmac<Sha512>, Sha512>(128, pw, salt, rounds, data, expected, work)
            }
            _ => return Err(Pkcs12Error::Malformed),
        }?;
        if ok {
            return Ok(pw);
        }
    }
    Err(Pkcs12Error::WrongPassword)
}

fn check_mac<M: Mac + hmac::digest::KeyInit, D: Digest>(
    block: usize,
    pw: &Password,
    salt: &[u8],
    rounds: u32,
    data: &[u8],
    expected: &[u8],
    work: &Work,
) -> Result<bool, Pkcs12Error> {
    let out = <D as Digest>::output_size();
    work.charge(rounds, out, out)?;
    let key = kdf::<D>(
        block,
        3,
        &pw.bmp,
        salt,
        rounds,
        <D as Digest>::output_size(),
    );
    let mut mac = <M as Mac>::new_from_slice(&key).map_err(|_| Pkcs12Error::Malformed)?;
    mac.update(data);
    Ok(mac.verify_slice(expected).is_ok())
}

/// The PKCS #12 key derivation function (RFC 7292 Appendix B.2). `block` is the hash's input
/// block size `v`; `id` is 1 for a key, 2 for an IV, 3 for a MAC key.
fn kdf<D: Digest>(
    block: usize,
    id: u8,
    password: &[u8],
    salt: &[u8],
    rounds: u32,
    len: usize,
) -> Zeroizing<Vec<u8>> {
    // I = S || P, each repeated to a multiple of v bytes. Sized up front so no reallocation
    // leaves a copy of the password behind; every buffer below is zeroised on drop.
    let filled = |src: &[u8]| block * src.len().div_ceil(block);
    let mut i = Zeroizing::new(Vec::with_capacity(filled(salt) + filled(password)));
    for src in [salt, password] {
        i.extend(src.iter().copied().cycle().take(filled(src)));
    }
    let d = vec![id; block];
    let mut out = Zeroizing::new(Vec::with_capacity(len));
    while out.len() < len {
        let mut a = D::new().chain_update(&d).chain_update(&*i).finalize();
        for _ in 1..rounds {
            a = D::digest(&a);
        }
        let take = (len - out.len()).min(a.len());
        out.extend_from_slice(&a[..take]);
        if out.len() >= len {
            a.as_mut_slice().zeroize();
            break;
        }
        // I_j = (I_j + B + 1) mod 2^(8v), B = A repeated to v bytes.
        let b = Zeroizing::new(a.iter().copied().cycle().take(block).collect::<Vec<u8>>());
        a.as_mut_slice().zeroize();
        for chunk in i.chunks_mut(block) {
            let mut carry = 1u16;
            for (x, y) in chunk.iter_mut().rev().zip(b.iter().rev()) {
                let sum = u16::from(*x) + u16::from(*y) + carry;
                *x = sum.to_be_bytes()[1];
                carry = sum >> 8;
            }
        }
    }
    out
}

/// A bag pulled out of the file.
enum Bag {
    Key {
        pkcs8: Zeroizing<Vec<u8>>,
        local_key_id: Option<Vec<u8>>,
    },
    Cert {
        der: Vec<u8>,
        local_key_id: Option<Vec<u8>>,
    },
}

fn read_safes(auth_safe: &[u8], ctx: &Ctx<'_>) -> Result<Vec<Bag>, Pkcs12Error> {
    let auth_safe = Zeroizing::new(normalise(auth_safe)?);
    let infos = Vec::<ContentInfo>::from_der(&auth_safe).map_err(|_| Pkcs12Error::Malformed)?;
    if infos.len() > MAX_BAGS {
        return Err(Pkcs12Error::OverLimit);
    }
    let mut bags = Vec::new();
    for info in &infos {
        match info.content_type {
            ID_DATA => read_bags(octets(&info.content)?, ctx, 0, &mut bags)?,
            ID_ENCRYPTED_DATA => {
                let plain = decrypt_encrypted_data(&info.content, ctx)?;
                read_bags(&plain, ctx, 0, &mut bags)?;
            }
            _ => return Err(Pkcs12Error::Malformed),
        }
    }
    Ok(bags)
}

/// EncryptedData (RFC 5652 §8), read field by field so a constructed `[0]` encryptedContent
/// (which some exporters write) still decrypts.
fn decrypt_encrypted_data(content: &Any, ctx: &Ctx<'_>) -> Result<Zeroizing<Vec<u8>>, Pkcs12Error> {
    let fields = content
        .decode_as::<Vec<Any>>()
        .map_err(|_| Pkcs12Error::Malformed)?;
    let info = fields.get(1).ok_or(Pkcs12Error::Malformed)?;
    let info = info
        .decode_as::<Vec<Any>>()
        .map_err(|_| Pkcs12Error::Malformed)?;
    let algorithm = info
        .get(1)
        .ok_or(Pkcs12Error::Malformed)?
        .decode_as::<AlgorithmIdentifierOwned>()
        .map_err(|_| Pkcs12Error::Malformed)?;
    let encrypted = info.get(2).ok_or(Pkcs12Error::Malformed)?;
    let ciphertext = implicit_octets(encrypted)?;
    decrypt(&algorithm, ctx, &ciphertext)
}

/// The bytes of a `[0] IMPLICIT OCTET STRING`, primitive or (BER) constructed of OCTET STRINGs.
fn implicit_octets(field: &Any) -> Result<Vec<u8>, Pkcs12Error> {
    match field.tag() {
        Tag::ContextSpecific {
            constructed: false,
            number: TagNumber::N0,
        } => Ok(field.value().to_vec()),
        Tag::ContextSpecific {
            constructed: true,
            number: TagNumber::N0,
        } => {
            let mut out = Vec::new();
            let mut reader =
                der::SliceReader::new(field.value()).map_err(|_| Pkcs12Error::Malformed)?;
            while !der::Reader::is_finished(&reader) {
                let piece: AnyRef<'_> =
                    der::Reader::decode(&mut reader).map_err(|_| Pkcs12Error::Malformed)?;
                if piece.tag() != Tag::OctetString {
                    return Err(Pkcs12Error::Malformed);
                }
                out.extend_from_slice(piece.value());
            }
            Ok(out)
        }
        _ => Err(Pkcs12Error::Malformed),
    }
}

fn read_bags(
    data: &[u8],
    ctx: &Ctx<'_>,
    depth: usize,
    out: &mut Vec<Bag>,
) -> Result<(), Pkcs12Error> {
    if depth > MAX_BAG_DEPTH {
        return Err(Pkcs12Error::OverLimit);
    }
    // Decrypted SafeContents can hold a plain keyBag. The normalised copy is zeroised on drop;
    // the normaliser's own intermediate buffers aren't yet (#2147).
    let data = Zeroizing::new(normalise(data)?);
    let bags = SafeBags(Vec::<SafeBag>::from_der(&data).map_err(|_| Pkcs12Error::Malformed)?);
    for bag in &bags.0 {
        if out.len() >= MAX_BAGS {
            return Err(Pkcs12Error::OverLimit);
        }
        // bag_value is the whole `[0] EXPLICIT` element.
        let wrapper = AnyRef::from_der(&bag.bag_value).map_err(|_| Pkcs12Error::Malformed)?;
        let value = wrapper.value();
        let local_key_id = local_key_id(bag);
        match bag.bag_id {
            pkcs12::PKCS_12_KEY_BAG_OID => out.push(Bag::Key {
                pkcs8: Zeroizing::new(value.to_vec()),
                local_key_id,
            }),
            pkcs12::PKCS_12_PKCS8_KEY_BAG_OID => {
                let fields =
                    Vec::<AnyRef<'_>>::from_der(value).map_err(|_| Pkcs12Error::Malformed)?;
                let [algorithm, encrypted] = fields.as_slice() else {
                    return Err(Pkcs12Error::Malformed);
                };
                let algorithm = algorithm
                    .decode_as::<AlgorithmIdentifierOwned>()
                    .map_err(|_| Pkcs12Error::Malformed)?;
                let encrypted = encrypted
                    .decode_as::<OctetStringRef<'_>>()
                    .map_err(|_| Pkcs12Error::Malformed)?;
                out.push(Bag::Key {
                    pkcs8: decrypt(&algorithm, ctx, encrypted.as_bytes())?,
                    local_key_id,
                });
            }
            pkcs12::PKCS_12_CERT_BAG_OID => {
                let cert = pkcs12::cert_type::CertBag::from_der(value)
                    .map_err(|_| Pkcs12Error::Malformed)?;
                if cert.cert_id == pkcs12::PKCS_12_X509_CERT_OID {
                    out.push(Bag::Cert {
                        der: cert.cert_value.as_bytes().to_vec(),
                        local_key_id,
                    });
                }
            }
            pkcs12::PKCS_12_SAFE_CONTENTS_BAG_OID => read_bags(value, ctx, depth + 1, out)?,
            // CRL, secret and unknown bags carry nothing S/MIME imports.
            _ => {}
        }
    }
    Ok(())
}

/// Decoded bags, whose values are zeroised on drop: a keyBag's value is a plain private key.
struct SafeBags(Vec<SafeBag>);

impl Drop for SafeBags {
    fn drop(&mut self) {
        for bag in &mut self.0 {
            bag.bag_value.zeroize();
        }
    }
}

fn local_key_id(bag: &SafeBag) -> Option<Vec<u8>> {
    bag.bag_attributes
        .iter()
        .flat_map(|attrs| attrs.iter())
        .find(|a| a.oid == LOCAL_KEY_ID)
        .and_then(|a| a.values.iter().next())
        .map(|v| v.value().to_vec())
}

/// Decrypts with a PKCS #12 PBE or PBES2. A padding failure is reported as
/// [`Pkcs12Error::WrongPassword`].
fn decrypt(
    algorithm: &AlgorithmIdentifierOwned,
    ctx: &Ctx<'_>,
    ciphertext: &[u8],
) -> Result<Zeroizing<Vec<u8>>, Pkcs12Error> {
    let params = || -> Result<&Any, Pkcs12Error> {
        algorithm.parameters.as_ref().ok_or(Pkcs12Error::Malformed)
    };
    match algorithm.oid {
        pkcs12::PKCS_12_PBE_WITH_SHAAND3_KEY_TRIPLE_DES_CBC => {
            let (key, iv) = pkcs12_pbe(params()?, ctx, 24, 8)?;
            cbc_decrypt::<des::TdesEde3>(&key, &iv, ciphertext)
        }
        pkcs12::PKCS_12_PBE_WITH_SHAAND128_BIT_RC2_CBC => {
            let (key, iv) = pkcs12_pbe(params()?, ctx, 16, 8)?;
            rc2_decrypt(&key, 128, &iv, ciphertext)
        }
        pkcs12::PKCS_12_PBEWITH_SHAAND40_BIT_RC2_CBC => {
            let (key, iv) = pkcs12_pbe(params()?, ctx, 5, 8)?;
            rc2_decrypt(&key, 40, &iv, ciphertext)
        }
        pkcs12::PKCS_12_PBE_WITH_SHAAND128_BIT_RC4
        | pkcs12::PKCS_12_PBE_WITH_SHAAND40_BIT_RC4
        | pkcs12::PKCS_12_PBE_WITH_SHAAND2_KEY_TRIPLE_DES_CBC => Err(Pkcs12Error::LegacyCipher),
        PBES2 => pbes2(params()?, ctx, ciphertext),
        oid if oid.as_bytes().starts_with(PKCS5_V15_ARC) => Err(Pkcs12Error::LegacyCipher),
        _ => Err(Pkcs12Error::Malformed),
    }
}

/// A derived cipher key and IV.
type KeyAndIv = (Zeroizing<Vec<u8>>, Zeroizing<Vec<u8>>);

/// Key and IV for a PKCS #12 PBE (RFC 7292 Appendix C), SHA-1 based.
fn pkcs12_pbe(
    params: &Any,
    ctx: &Ctx<'_>,
    key_len: usize,
    iv_len: usize,
) -> Result<KeyAndIv, Pkcs12Error> {
    let params = params
        .decode_as::<pkcs12::pbe_params::Pkcs12PbeParams>()
        .map_err(|_| Pkcs12Error::Malformed)?;
    let rounds = iterations(i64::from(params.iterations))?;
    let salt = params.salt.as_bytes();
    ctx.work.charge(rounds, key_len, 20)?;
    ctx.work.charge(rounds, iv_len, 20)?;
    let bmp = &ctx.pw.bmp;
    Ok((
        kdf::<Sha1>(64, 1, bmp, salt, rounds, key_len),
        kdf::<Sha1>(64, 2, bmp, salt, rounds, iv_len),
    ))
}

/// PBKDF2-params (RFC 8018 §A.2), with the prf optional (DEFAULT hmacWithSHA1).
#[derive(Sequence)]
struct Pbkdf2Params<'a> {
    salt: OctetStringRef<'a>,
    iteration_count: UintRef<'a>,
    #[asn1(optional = "true")]
    key_length: Option<UintRef<'a>>,
    #[asn1(optional = "true")]
    prf: Option<AlgorithmIdentifierOwned>,
}

/// RC2-CBC-Parameter (RFC 8018 §B.2.3).
#[derive(Sequence)]
struct Rc2CbcParams<'a> {
    #[asn1(optional = "true")]
    version: Option<UintRef<'a>>,
    iv: OctetStringRef<'a>,
}

fn small_uint(value: UintRef<'_>) -> Result<u32, Pkcs12Error> {
    let bytes = value.as_bytes();
    if bytes.len() > 4 {
        return Err(Pkcs12Error::OverLimit);
    }
    Ok(bytes.iter().fold(0u32, |acc, b| (acc << 8) | u32::from(*b)))
}

/// PBES2 (RFC 8018 §6.2) with PBKDF2.
fn pbes2(
    params: &Any,
    ctx: &Ctx<'_>,
    ciphertext: &[u8],
) -> Result<Zeroizing<Vec<u8>>, Pkcs12Error> {
    let params = params
        .decode_as::<pkcs12::pbe_params::Pbes2Params>()
        .map_err(|_| Pkcs12Error::Malformed)?;
    if params.kdf.oid != PBKDF2 {
        return Err(Pkcs12Error::Malformed);
    }
    let kdf_der = params
        .kdf
        .parameters
        .as_ref()
        .ok_or(Pkcs12Error::Malformed)?
        .to_der()
        .map_err(|_| Pkcs12Error::Malformed)?;
    let kdf_params = Pbkdf2Params::from_der(&kdf_der).map_err(|_| Pkcs12Error::Malformed)?;
    let rounds = iterations(i64::from(small_uint(kdf_params.iteration_count)?))?;
    let declared_len = kdf_params.key_length.map(small_uint).transpose()?;
    let scheme = &params.encryption;
    let scheme_params = scheme.parameters.as_ref().ok_or(Pkcs12Error::Malformed)?;
    let (key_len, iv, rc2_bits) = match scheme.oid {
        AES128_CBC | AES192_CBC | AES256_CBC | DES_EDE3_CBC => {
            let iv = scheme_params
                .decode_as::<OctetStringRef<'_>>()
                .map_err(|_| Pkcs12Error::Malformed)?;
            let len = match scheme.oid {
                AES128_CBC => 16,
                AES192_CBC | DES_EDE3_CBC => 24,
                _ => 32,
            };
            (len, iv.as_bytes().to_vec(), None)
        }
        RC2_CBC => {
            let der = scheme_params.to_der().map_err(|_| Pkcs12Error::Malformed)?;
            let rc2 = Rc2CbcParams::from_der(&der).map_err(|_| Pkcs12Error::Malformed)?;
            // RFC 8018 §B.2.3: the version encodes the effective key bits.
            let bits = match rc2.version.map(small_uint).transpose()? {
                Some(160) => 40,
                Some(120) => 64,
                Some(58) => 128,
                _ => return Err(Pkcs12Error::Malformed),
            };
            let len = declared_len.unwrap_or(16);
            (
                usize::try_from(len).map_err(|_| Pkcs12Error::Malformed)?,
                rc2.iv.as_bytes().to_vec(),
                Some(bits),
            )
        }
        _ => return Err(Pkcs12Error::Malformed),
    };
    if let Some(declared) = declared_len {
        if usize::try_from(declared).ok() != Some(key_len) {
            return Err(Pkcs12Error::Malformed);
        }
    }
    if !(1..=128).contains(&key_len) {
        return Err(Pkcs12Error::Malformed);
    }
    let salt = kdf_params.salt.as_bytes();
    let mut key = Zeroizing::new(vec![0u8; key_len]);
    let prf = kdf_params.prf.as_ref().map_or(HMAC_SHA1, |p| p.oid);
    let hash_len = match prf {
        HMAC_SHA1 => 20,
        HMAC_SHA224 => 28,
        HMAC_SHA256 => 32,
        HMAC_SHA384 => 48,
        _ => 64,
    };
    ctx.work.charge(rounds, key_len, hash_len)?;
    let pw = ctx.pw;
    match prf {
        HMAC_SHA1 => pbkdf2::pbkdf2_hmac::<Sha1>(&pw.utf8, salt, rounds, &mut key),
        HMAC_SHA224 => pbkdf2::pbkdf2_hmac::<Sha224>(&pw.utf8, salt, rounds, &mut key),
        HMAC_SHA256 => pbkdf2::pbkdf2_hmac::<Sha256>(&pw.utf8, salt, rounds, &mut key),
        HMAC_SHA384 => pbkdf2::pbkdf2_hmac::<Sha384>(&pw.utf8, salt, rounds, &mut key),
        HMAC_SHA512 => pbkdf2::pbkdf2_hmac::<Sha512>(&pw.utf8, salt, rounds, &mut key),
        _ => return Err(Pkcs12Error::Malformed),
    }
    match (scheme.oid, rc2_bits) {
        (_, Some(bits)) => rc2_decrypt(&key, bits, &iv, ciphertext),
        (AES128_CBC, None) => cbc_decrypt::<aes::Aes128>(&key, &iv, ciphertext),
        (AES192_CBC, None) => cbc_decrypt::<aes::Aes192>(&key, &iv, ciphertext),
        (AES256_CBC, None) => cbc_decrypt::<aes::Aes256>(&key, &iv, ciphertext),
        _ => cbc_decrypt::<des::TdesEde3>(&key, &iv, ciphertext),
    }
}

fn cbc_decrypt<C>(
    key: &[u8],
    iv: &[u8],
    ciphertext: &[u8],
) -> Result<Zeroizing<Vec<u8>>, Pkcs12Error>
where
    C: cbc::cipher::BlockDecryptMut + cbc::cipher::BlockCipher + cbc::cipher::KeyInit,
{
    let decryptor =
        cbc::Decryptor::<C>::new_from_slices(key, iv).map_err(|_| Pkcs12Error::Malformed)?;
    decryptor
        .decrypt_padded_vec_mut::<Pkcs7>(ciphertext)
        .map(Zeroizing::new)
        .map_err(|_| Pkcs12Error::WrongPassword)
}

fn rc2_decrypt(
    key: &[u8],
    effective_bits: usize,
    iv: &[u8],
    ciphertext: &[u8],
) -> Result<Zeroizing<Vec<u8>>, Pkcs12Error> {
    // Rc2::new_with_eff_key_len indexes out of bounds outside these ranges.
    if !(1..=128).contains(&key.len()) || !(1..=1024).contains(&effective_bits) {
        return Err(Pkcs12Error::Malformed);
    }
    let cipher = rc2::Rc2::new_with_eff_key_len(key, effective_bits);
    let decryptor = cbc::Decryptor::<rc2::Rc2>::inner_iv_slice_init(cipher, iv)
        .map_err(|_| Pkcs12Error::Malformed)?;
    decryptor
        .decrypt_padded_vec_mut::<Pkcs7>(ciphertext)
        .map(Zeroizing::new)
        .map_err(|_| Pkcs12Error::WrongPassword)
}

/// Picks the key and its certificate out of the bags.
fn assemble(bags: Vec<Bag>) -> Result<Pkcs12Contents, Pkcs12Error> {
    let mut key = None;
    let mut certs = Vec::new();
    for bag in bags {
        match bag {
            Bag::Key {
                pkcs8,
                local_key_id,
            } => {
                if key.is_some() {
                    // Two identities in one file: which to import is a choice this crate won't make.
                    return Err(Pkcs12Error::Malformed);
                }
                key = Some((pkcs8, local_key_id));
            }
            Bag::Cert { der, local_key_id } => {
                if certs.len() == MAX_CERTS_PER_MESSAGE {
                    return Err(Pkcs12Error::OverLimit);
                }
                let info = parse_certificate(&der).map_err(|e| match e {
                    CertError::TooLarge => Pkcs12Error::OverLimit,
                    _ => Pkcs12Error::Malformed,
                })?;
                certs.push((info, local_key_id));
            }
        }
    }
    let (pkcs8, key_id) = key.ok_or(Pkcs12Error::NoKey)?;
    // Every key goes through the normaliser: a valid outer header says nothing of what's
    // inside, and the keystore must get DER (#2146 self-review). DER comes out unchanged. The
    // normaliser's intermediate buffers aren't zeroised yet (ADR 0015, #2147).
    let pkcs8 = Zeroizing::new(
        ber::to_der(&pkcs8, &ber::Limits::new(MAX_PKCS12_BYTES))
            .map_err(|_| Pkcs12Error::Malformed)?,
    );
    let (algorithm, public) = key_identity(&pkcs8)?;
    let by_id = key_id.as_ref().and_then(|id| {
        certs
            .iter()
            .position(|(_, cert_id)| cert_id.as_ref() == Some(id))
    });
    let index = match by_id {
        Some(i) => i,
        None => certs
            .iter()
            .position(|(cert, _)| public.matches(cert))
            .ok_or(Pkcs12Error::NoMatchingCertificate)?,
    };
    let leaf = certs.remove(index).0;
    // An ECPrivateKey may leave out its public key (RFC 5915 §3, `[1]` is OPTIONAL): then the
    // localKeyId match stands, as long as the certificate's key is on the same curve.
    let unchecked_ec = matches!(public, PublicPart::Ec(None))
        && by_id.is_some()
        && leaf.key.algorithm == public_algorithm(algorithm);
    if !unchecked_ec && !public.matches(&leaf) {
        return Err(Pkcs12Error::NoMatchingCertificate);
    }
    Ok(Pkcs12Contents {
        leaf,
        chain: certs.into_iter().map(|(c, _)| c).collect(),
        key: PrivateKeyMaterial { algorithm, pkcs8 },
    })
}

/// The certificate key type a private key of `algorithm` pairs with.
fn public_algorithm(algorithm: KeyAlgorithm) -> PublicKeyAlgorithm {
    match algorithm {
        KeyAlgorithm::Rsa => PublicKeyAlgorithm::Rsa,
        KeyAlgorithm::EcdsaP256 => PublicKeyAlgorithm::EcdsaP256,
        KeyAlgorithm::EcdsaP384 => PublicKeyAlgorithm::EcdsaP384,
    }
}

/// The public half of a private key, to match against certificates.
enum PublicPart {
    Rsa {
        modulus: Vec<u8>,
        exponent: Vec<u8>,
    },
    /// The SEC 1 point, when the ECPrivateKey carries one.
    Ec(Option<Vec<u8>>),
}

impl PublicPart {
    fn matches(&self, cert: &CertInfo) -> bool {
        let Ok(parsed) = x509_cert::Certificate::from_der(&cert.der) else {
            return false;
        };
        let spki_key = parsed
            .tbs_certificate
            .subject_public_key_info
            .subject_public_key
            .raw_bytes();
        match self {
            Self::Rsa { modulus, exponent } => {
                cert.key.algorithm == PublicKeyAlgorithm::Rsa
                    && Vec::<AnyRef<'_>>::from_der(spki_key).ok().is_some_and(|f| {
                        f.len() == 2
                            && f[0].decode_as::<UintRef<'_>>().ok().map(|u| u.as_bytes())
                                == Some(modulus.as_slice())
                            && f[1].decode_as::<UintRef<'_>>().ok().map(|u| u.as_bytes())
                                == Some(exponent.as_slice())
                    })
            }
            Self::Ec(Some(point)) => spki_key == point.as_slice(),
            Self::Ec(None) => false,
        }
    }
}

/// The key's algorithm and public half, read from PKCS #8 without a crypto type.
fn key_identity(pkcs8: &[u8]) -> Result<(KeyAlgorithm, PublicPart), Pkcs12Error> {
    let fields = Vec::<AnyRef<'_>>::from_der(pkcs8).map_err(|_| Pkcs12Error::Malformed)?;
    let algorithm = fields
        .get(1)
        .ok_or(Pkcs12Error::Malformed)?
        .decode_as::<AlgorithmIdentifierOwned>()
        .map_err(|_| Pkcs12Error::Malformed)?;
    let inner = fields
        .get(2)
        .ok_or(Pkcs12Error::Malformed)?
        .decode_as::<OctetStringRef<'_>>()
        .map_err(|_| Pkcs12Error::Malformed)?;
    if algorithm.oid != RSA_ENCRYPTION && algorithm.oid != EC_PUBLIC_KEY {
        // Checked before reading the inner key: an Ed25519 key, for one, isn't a SEQUENCE.
        return Err(Pkcs12Error::UnsupportedKey);
    }
    let inner =
        Vec::<AnyRef<'_>>::from_der(inner.as_bytes()).map_err(|_| Pkcs12Error::Malformed)?;
    match algorithm.oid {
        RSA_ENCRYPTION => {
            // RSAPrivateKey (RFC 8017 §A.1.2): version, modulus, publicExponent, ...
            let int = |i: usize| -> Result<Vec<u8>, Pkcs12Error> {
                Ok(inner
                    .get(i)
                    .ok_or(Pkcs12Error::Malformed)?
                    .decode_as::<UintRef<'_>>()
                    .map_err(|_| Pkcs12Error::Malformed)?
                    .as_bytes()
                    .to_vec())
            };
            Ok((
                KeyAlgorithm::Rsa,
                PublicPart::Rsa {
                    modulus: int(1)?,
                    exponent: int(2)?,
                },
            ))
        }
        EC_PUBLIC_KEY => {
            let curve = algorithm
                .parameters
                .as_ref()
                .and_then(|p| p.decode_as::<ObjectIdentifier>().ok());
            let algorithm = match curve {
                Some(SECP256R1) => KeyAlgorithm::EcdsaP256,
                Some(SECP384R1) => KeyAlgorithm::EcdsaP384,
                _ => return Err(Pkcs12Error::UnsupportedKey),
            };
            // ECPrivateKey (RFC 5915 §3): version, privateKey, [0] parameters, [1] publicKey.
            let public_tag = Tag::ContextSpecific {
                constructed: true,
                number: TagNumber::N1,
            };
            let point = inner
                .iter()
                .find(|f| f.tag() == public_tag)
                .and_then(|f| AnyRef::from_der(f.value()).ok())
                .and_then(|bits| bits.decode_as::<der::asn1::BitStringRef<'_>>().ok())
                .and_then(|bits| bits.as_bytes().map(<[u8]>::to_vec));
            Ok((algorithm, PublicPart::Ec(point)))
        }
        _ => Err(Pkcs12Error::UnsupportedKey),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// RFC 7292 Appendix B.2 against a value computed with OpenSSL's PKCS12_key_gen_uni
    /// (`openssl kdf -keylen 24 -kdfopt digest:SHA1 -kdfopt pass:smeg -kdfopt salt:hex:0A58CF64530D823F -kdfopt iter:1 -kdfopt id:1 PKCS12KDF`).
    #[test]
    fn the_pkcs12_kdf_matches_openssl() {
        let pw = &password_candidates("smeg")[0];
        let salt = [0x0a, 0x58, 0xcf, 0x64, 0x53, 0x0d, 0x82, 0x3f];
        let key = kdf::<Sha1>(64, 1, &pw.bmp, &salt, 1, 24);
        assert_eq!(
            crate::hex_upper(&key),
            "8AAAE6297B6CB04642AB5B077851284EB7128F1A2A7FBCA3"
        );
    }

    #[test]
    fn an_empty_password_tries_both_encodings() {
        let c = password_candidates("");
        assert_eq!(c.len(), 2);
        assert_eq!(c[0].bmp.as_slice(), [0, 0]);
        assert!(c[1].bmp.is_empty());
        assert_eq!(password_candidates("a").len(), 1);
    }

    #[test]
    fn a_password_outside_the_bmp_is_utf16_with_surrogates() {
        let c = password_candidates("\u{1F512}");
        assert_eq!(c[0].bmp.as_slice(), [0xd8, 0x3d, 0xdd, 0x12, 0, 0]);
        assert_eq!(c[0].utf8.as_slice(), "\u{1F512}".as_bytes());
    }

    #[test]
    fn iteration_counts_are_capped_before_any_kdf_runs() {
        assert_eq!(iterations(0), Err(Pkcs12Error::Malformed));
        assert_eq!(iterations(-1), Err(Pkcs12Error::Malformed));
        assert_eq!(
            iterations(i64::from(MAX_KDF_ITERATIONS)),
            Ok(MAX_KDF_ITERATIONS)
        );
        assert_eq!(
            iterations(i64::from(MAX_KDF_ITERATIONS) + 1),
            Err(Pkcs12Error::OverLimit)
        );
    }

    #[test]
    fn rc2_refuses_out_of_range_keys_instead_of_panicking() {
        assert_eq!(
            rc2_decrypt(&[], 40, &[0; 8], &[0; 8]).err(),
            Some(Pkcs12Error::Malformed)
        );
        assert_eq!(
            rc2_decrypt(&[1; 129], 40, &[0; 8], &[0; 8]).err(),
            Some(Pkcs12Error::Malformed)
        );
        assert_eq!(
            rc2_decrypt(&[1; 5], 0, &[0; 8], &[0; 8]).err(),
            Some(Pkcs12Error::Malformed)
        );
        assert_eq!(
            rc2_decrypt(&[1; 5], 40, &[0; 7], &[0; 8]).err(),
            Some(Pkcs12Error::Malformed)
        );
    }

    #[test]
    fn the_key_material_debug_hides_the_bytes() {
        let key = PrivateKeyMaterial {
            algorithm: KeyAlgorithm::Rsa,
            pkcs8: Zeroizing::new(vec![0xAB; 4]),
        };
        let shown = format!("{key:?}");
        assert!(shown.contains("Rsa"));
        assert!(!shown.contains("171") && !shown.to_ascii_lowercase().contains("ab, "));
    }

    #[test]
    fn the_kdf_work_budget_caps_the_sum_of_all_runs() {
        let work = Work::new();
        // SHA-1 for a 24-byte 3DES key is two output blocks.
        assert_eq!(work.charge(MAX_KDF_ITERATIONS, 24, 20), Ok(()));
        assert_eq!(work.charge(MAX_KDF_ITERATIONS, 20, 20), Ok(()));
        assert_eq!(work.charge(MAX_KDF_ITERATIONS - 1, 32, 32), Ok(()));
        // One iteration is left: a whole run no longer fits, and a refused charge takes
        // nothing, so the last iteration still does.
        assert_eq!(
            work.charge(MAX_KDF_ITERATIONS, 8, 20),
            Err(Pkcs12Error::OverLimit)
        );
        assert_eq!(work.charge(1, 8, 20), Ok(()));
        assert_eq!(work.charge(1, 8, 20), Err(Pkcs12Error::OverLimit));
    }

    /// PKCS #8 for a P-256 ECPrivateKey with no `[1] publicKey` (RFC 5915 §3). The scalar is a
    /// made-up test value, never used for any cryptography.
    fn p256_pkcs8_without_public_key() -> Zeroizing<Vec<u8>> {
        let mut der = vec![
            0x30, 0x41, 0x02, 0x01, 0x00, 0x30, 0x13, 0x06, 0x07, 0x2a, 0x86, 0x48, 0xce, 0x3d,
            0x02, 0x01, 0x06, 0x08, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x03, 0x01, 0x07, 0x04, 0x27,
            0x30, 0x25, 0x02, 0x01, 0x01, 0x04, 0x20,
        ];
        der.extend_from_slice(&[0x11; 32]);
        Zeroizing::new(der)
    }

    fn fixture(name: &str) -> Vec<u8> {
        let path = format!(
            "{}/../../../tests/fixtures/smime/{name}",
            env!("CARGO_MANIFEST_DIR")
        );
        std::fs::read(path).unwrap_or_default()
    }

    fn ec_bags(key_id: Option<&[u8]>, cert: &str, cert_id: Option<&[u8]>) -> Vec<Bag> {
        vec![
            Bag::Key {
                pkcs8: p256_pkcs8_without_public_key(),
                local_key_id: key_id.map(<[u8]>::to_vec),
            },
            Bag::Cert {
                der: fixture(cert),
                local_key_id: cert_id.map(<[u8]>::to_vec),
            },
        ]
    }

    #[test]
    fn an_ec_key_without_its_public_key_pairs_by_local_key_id_on_the_same_curve() {
        let id: &[u8] = &[1, 2, 3, 4];
        let contents = assemble(ec_bags(Some(id), "carol.der", Some(id)));
        assert!(
            matches!(&contents, Ok(c) if c.key.algorithm() == KeyAlgorithm::EcdsaP256
                && c.leaf.der == fixture("carol.der")),
            "{contents:?}"
        );
        // Without a localKeyId there is nothing to pair it by.
        assert_eq!(
            assemble(ec_bags(None, "carol.der", None)).err(),
            Some(Pkcs12Error::NoMatchingCertificate)
        );
        // A localKeyId pointing at a certificate on another curve (P-384) or an RSA one is
        // refused.
        for other in ["dave.der", "alice.der"] {
            assert_eq!(
                assemble(ec_bags(Some(id), other, Some(id))).err(),
                Some(Pkcs12Error::NoMatchingCertificate),
                "{other}"
            );
        }
    }

    #[test]
    fn garbage_is_malformed_and_oversize_is_over_limit() {
        assert_eq!(
            parse(b"-----BEGIN PKCS12-----", "").err(),
            Some(Pkcs12Error::Malformed)
        );
        assert_eq!(parse(&[0x30, 0x00], "").err(), Some(Pkcs12Error::Malformed));
        assert_eq!(
            parse(&vec![0; MAX_PKCS12_BYTES + 1], "").err(),
            Some(Pkcs12Error::OverLimit)
        );
    }
}
