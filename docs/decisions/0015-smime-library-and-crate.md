# 0015: S/MIME with RustCrypto in its own crate, private keys in the platform keystore

Status: accepted (2026-12-13, by the lead on #665; amends the #66 decision on where the private key lives)
Date: 2026-12-13

## Context

The maintainer decided that S/MIME ships before 1.0 (#66, 2026-11-27) and approved a new crate for it. It comes in five stacked parts: #665 the crate, certificates and PKCS #12; #666 the Android keystore import and trust bridge; #667 reading; #668 sending; #669 the UI. This decision covers what part 1 sets up for all of them. The spec seat's split on #66 asked two questions, and the lead answered them there on 2026-11-28: where the private key lives, and whether to check revocation online. OpenPGP went first under [0010](0010-openpgp-library-and-crate.md), and S/MIME reuses its `CryptoStatus`, open-time decryption and outbox hook (#526, #527).

Limits we work within:

- Dependencies must be MPL-2.0 compatible, with no GPL, LGPL or AGPL (AGENTS.md §5, `cargo deny`), and the core has no OpenSSL or other C crypto (AGENTS.md §4).
- Every certificate, CMS message and `.p12` file is hostile input (AGENTS.md §3). It must never panic, never allocate without a bound, and never take unbounded time.
- No network calls beyond the mail provider without their own decision (AGENTS.md §4.7, [0006](0006-network-calls-beyond-the-mail-server.md)).

## Decision

### Library and crate

- **RustCrypto**, pure Rust, all MIT OR Apache-2.0: `cms` 0.2 and `x509-cert` 0.2 over `der` 0.7 and `spki` 0.7; `pkcs12` 0.1 (its ASN.1 types only, without the `kdf` feature); `rsa` 0.9, `p256`/`p384` 0.13 and `ecdsa` 0.16; `aes`, `des`, `rc2` with `cbc`; `hmac`, `sha1`, `sha2` and `pbkdf2`. These are the versions rPGP (0010) already pulls in, so `cargo tree -d` shows no second copy of any of them, and `cargo deny` passes. `aes-gcm` (named in the spec) arrives with AuthEnvelopedData in #667/#668, where it's used.
- A new crate, **`core/crates/mailcrane-smime`**, holds the S/MIME code: `#![forbid(unsafe_code)]`, workspace lints, and no knowledge of the database, `SecretStore`, OpenPGP or Android. Its API takes bytes and returns plain types. `mailcrane-core` does the glue (the store and events).
- What part 1 provides:
  - `parse_certificate`: an X.509 certificate's subject, issuer, serial, validity, SHA-256 fingerprint, key (algorithm, size, and whether it's weak), key usage and extended key usage, and its email addresses. Addresses come from SAN `rfc822Name` and the subject's `emailAddress`, lower-cased and deduplicated, and only when well formed. It also works out whether the certificate can sign and can encrypt (RFC 8550 §4.4).
  - `parse_content_info`: what a CMS message is (SignedData, EnvelopedData, AuthEnvelopedData, CompressedData, Data or another type), with the signers, certificates and recipients a reader needs to pick a key. It decrypts and verifies nothing: that's #667.
  - `pkcs12::parse`: the key and certificates of a `.p12`/`.pfx` file.
  - The `SmimeKeyOps` and `SmimeKeyStore` traits, and the `ChainValidator` trait, with in-Rust test implementations.
- **BER in, DER to the parsers.** Mail clients send CMS in BER (indefinite lengths, constructed strings), and `der` reads only DER. `mailcrane_smime::ber::to_der` rewrites BER as DER first, under the limits below. It never sorts or re-encodes values, so a signature over signed attributes still checks against the bytes the sender signed.

### Private keys: the platform keystore (the lead's decision 1)

- **A user's S/MIME private key lives in the platform keystore** (AndroidKeyStore, StrongBox where the device has it), is non-extractable, and is never stored by the core. The core reaches it through **`SmimeKeyOps`**:
  - `sign(alias, algorithm, digest) -> signature`, for RSA PKCS #1 v1.5 with SHA-256/384/512 and ECDSA P-256/P-384 with SHA-256/384. The core hashes; the keystore signs the digest (`NONEwith…`).
  - `decrypt_key_transport(alias, padding, encrypted_key) -> content key`, for RSA PKCS #1 v1.5 and OAEP (SHA-1, SHA-256). The content key comes back in `Zeroizing` memory.
  - `has_key(alias)`, and typed errors: `AliasMissing`, `Invalidated`, `AuthenticationRequired`, `Unsupported` and `Failed`.
- `SmimeKeyStore` adds `import_private_key(alias, algorithm, pkcs8, chain)`, `delete_key` and `aliases`, which #666 implements over AndroidKeyStore (`KeyStore.setEntry` with `KeyProtection`).
- **Import is the one time the key passes through the core.** The user picks a `.p12` and types its password; the core parses the file (so the same code, tests and limits cover every file), and hands the PKCS #8 key straight to `import_private_key`. The key and the password are in `Zeroizing` memory and dropped as soon as the import returns: never stored, never logged, never in an error. The buffers the import keeps are zeroised too (KDF buffers, the normalised file and AuthenticatedSafe, decrypted SafeContents, decoded bag values). Every SafeContents and every key goes through the BER normaliser, which makes each of its buffers at its final size (so none grows and frees a copy) and zeroises them on drop, on errors too; its result is `Zeroizing` (#2147, with a test that every buffer made is wiped). One exception remains, for a follow-up: a plain keyBag in an unencrypted safe (a file exported without key encryption) is also held in `der`'s decoded `Pfx` and `ContentInfo` values, which aren't zeroised. `PrivateKeyMaterial` has no `Clone`, `Display` or `Serialize`, and its `Debug` prints only the algorithm. After the import, the key never enters process memory again.
- **This amends the #66 decision**, which said the S/MIME private key never enters Rust memory. The lead accepted the change on #665 (2026-12-13): the key passes through Rust once, at `.p12` import only, and no other path may load a private key into Rust. Parsing the file on Android instead would leave the key in JVM byte arrays and Strings, which the garbage collector copies and nothing can wipe; in Rust the copies are zeroised and the parser is fuzzed in one place.
- **S/MIME doesn't use `secret_at_rest`.** 0010 expected `mailcrane-smime` to wrap its keys with that helper; with the keystore holding them there's nothing for it to wrap, so it stays OpenPGP's alone.
- **The in-Rust implementation is for tests only.** `TestKeyOps` (signing and decrypting with `rsa`, `p256` and `p384`) is compiled only for the crate's own tests or with its `test-key-ops` feature. Two tests guard this: one fails if any manifest in the workspace turns `test-key-ops` on outside `[dev-dependencies]`, and one fails if a source file other than `test_ops.rs` names a private-key type (`RsaPrivateKey`, `SigningKey`, `SecretKey`, `DecryptingKey`).

### Trust and revocation (the lead's decision 2)

- Chain validation is the platform's job: #666 implements `ChainValidator` over `CertPathValidator` (PKIX, the system trust store) and returns `Trusted`, `Untrusted`, `Expired`, `NotYetValid` or `Failed`. The core doesn't carry a trust store.
- **No online revocation checks (OCSP or CRL) before 1.0.** They'd be calls to certificate authorities, beyond the mail provider. `REVOCATION` is `Revocation::NotChecked`, and the status the user sees says "revocation not checked". Turning it on needs its own decision.
- The test implementation, `TestChainValidator`, checks names, signatures (RSA with SHA-256, ECDSA with SHA-256/384), dates and the leaf's key usage against roots the test gives it. It's for tests, not a substitute for PKIX.

### Certificates

- **Accepted keys:** RSA of 2048 bits or more, and EC P-256 and P-384. RSA under 2048 bits parses and is marked weak (the UI warns; #667 and #668 decide what to do with it). Ed25519, RSA-PSS keys and other algorithms parse as `Unsupported` for signing and encrypting; an import of such a key is refused with a typed error (`UnsupportedKey`).
- **Usage:** a certificate can sign when its key usage (if present) has `digitalSignature` or `nonRepudiation`, and can encrypt when it has `keyEncipherment` and an RSA key. Either way, its extended key usage (if present) must include `emailProtection` or `anyExtendedKeyUsage`.
- **Public certificates only** go in the store, in a `smime_certs` table (#665's remaining part, below): the account's own and peers' certificates, the addresses, the validity dates, and the `SMIMECapabilities` a signer sent. No private key, password or wrapped key is ever stored.

### PKCS #12

- **Integrity first.** The MAC is checked (HMAC with SHA-1, SHA-256, SHA-384 or SHA-512, constant-time) before any bag is read. A file without a MAC is accepted, as OpenSSL's `-nomac` files are, and then a wrong password shows as a decryption failure.
- **Ciphers:** PBES2 with PBKDF2 (HMAC-SHA-1/224/256/384/512) and AES-128/192/256-CBC, 3DES or RC2-CBC; and the legacy PKCS #12 PBEs, `pbeWithSHAAnd3-KeyTripleDES-CBC`, RC2-128 and RC2-40 (OpenSSL 1.x's defaults), which are decrypted. RC4, two-key 3DES and the PKCS #5 v1.5 PBEs are refused with `LegacyCipher`. The PKCS #12 key derivation (RFC 7292 Appendix B) is written in the crate, with the password as a NUL-terminated BMPString; an empty password also tries the zero-length encoding some tools write.
- **Typed errors:** `WrongPassword`, `Malformed`, `LegacyCipher`, `OverLimit`, `NoKey`, `NoMatchingCertificate`, `UnsupportedKey`. A file with two keys is `Malformed`: which identity to import isn't a choice the crate makes. The key's certificate is found by `localKeyId`, then by public key, and the match is always checked against the key itself.

### Hostile input: limits, proptests and fuzzing

- **Limits**, each with a test: a CMS message at most 32 MiB, a certificate 64 KiB, a `.p12` 1 MiB; nesting at most 16 deep; at most 16 certificates and 16 signers in a message; at most 1,024 members in a SET OF or an IMPLICIT SET (any constructed context-specific element) and 200,000 elements in all; and at most 2,000,000 iterations for any PKCS #12 MAC or PBKDF2, and 8,000,000 hash iterations summed over every KDF run of one import, both checked before any key is derived (a hostile file can't make the import take minutes).
- **Proptests** feed arbitrary bytes, BER-headed bytes, one-bit flips and truncations of every fixture to every parser, and check that BER and its DER form parse the same.
- **Fuzz targets:** `smime_cert_parse`, `smime_cms_parse` and `smime_pkcs12_parse`, seeded from `tests/fixtures/smime/`, in the nightly fuzz workflow.
- **The oracle:** OpenSSL makes the fixtures (`tests/fixtures/smime/make-fixtures.sh`, with `example.org` identities only), and the tests compare the crate's parse of every certificate with `openssl x509 -text` (subject, issuer, serial, dates, fingerprint, addresses, usages). OpenSSL is for making fixtures only; the crate never links it.

## Why

- **Pure Rust, and the same crates rPGP brought in.** There's no mature, MPL-compatible Rust S/MIME library to take whole. RustCrypto's `cms` and `x509-cert` are the ASN.1 layer most Rust projects use, and sharing `der`, `rsa` and the curves with rPGP keeps the build small and the advisory list in one place (`deny.toml`'s two RSA and `crypto-bigint` advisories, which affect private-key operations, reach this crate's private keys only in tests).
- **The keystore, over 0010's wrapped keys** (option B in the spec), because a privacy app should take the stronger guarantee, and the keystore can do everything S/MIME needs (RSA PKCS #1 v1.5/OAEP and ECDSA with P-256/P-384), which it can't for OpenPGP. The cost is that real signing and decryption are tested only on a device (#666's instrumented tests); the in-Rust test implementation covers the rest.
- **Parsing the `.p12` in Rust, not with Android's `KeyStore.getInstance("PKCS12")`**, so the limits, the typed errors, the legacy-cipher rules and the fuzzing apply on every platform, and the import tests run in core CI. The price is that the key is in process memory once, during the import, which the decision above bounds.
- **No OpenSSL**, though it would be the most complete: it's C, it would be a second crypto stack beside RustCrypto, and AGENTS.md rules it out.

## Consequences

- #666 implements `SmimeKeyStore` and `ChainValidator` on Android and adds the instrumented tests; #667 and #668 build on `parse_content_info`, `SmimeKeyOps` and the certificate fields; the core never sees a private key after an import.
- Revocation shows as "not checked" until a later decision; a revoked certificate looks valid if its chain is.
- Keys other than RSA and P-256/P-384 (Ed25519 S/MIME, RSA-PSS keys) can't be imported, with a clear error.
- **Remaining from #665** (a follow-up PR): the `smime_certs` migration, the store module and the `mailcrane-core` glue that saves certificates and calls the keystore on import.

## Amendment: the Android keystore and trust bridge (#666)

- **Import.** The core parses the `.p12` and hands the PKCS #8 key and its chain to `PlatformSmimeKeys.import_private_key` once; Kotlin stores them with `KeyStore.setEntry` and a `KeyProtection` (an EC key in StrongBox first, from API 31, the first level where `KeyProtection` can ask for it, and in the TEE when the device has none or StrongBox refuses the curve; an RSA key always in the TEE, because StrongBox holds only the digests NONE and SHA-256 and the RSA key also needs SHA-1, SHA-384 and SHA-512), and zeroes its copy of the bytes. The software key object built on the way can't be wiped and is dropped at once. No user authentication is required, so nothing in the background prompts. The alias is `mailcrane-smime-<account>-<FINGERPRINT>`; one certificate imported for two accounts is two keys. The platform's `has_key` says whether an entry exists under the alias, usable or not, and a lookup that fails is an error, never `false`: the import asks it through `SmimeKeyStore::key_present` and stops on that error rather than write over a key it couldn't see. Removing a certificate deletes its alias without asking `has_key` first; a failure is reported for an own row's key and left to the sweep for any other.
- **Protection.** RSA: SIGN and DECRYPT, PKCS #1 v1.5 signatures, PKCS #1 v1.5 and OAEP encryption, digests NONE, SHA-1, SHA-256, SHA-384 and SHA-512, and from API 35 MGF1 with SHA-1 or SHA-256 (below 35 the key can't name MGF1 digests; see key transport). EC (P-256, P-384): SIGN only, digest NONE.
- **Signing takes a digest.** The core computes the hash; Kotlin signs with `NONEwithRSA` after prepending the hash's DigestInfo prefix (RFC 8017, 9.2), or with `NONEwithECDSA`. A digest of the wrong length is refused before the key is used.
- **Key transport, measured per API level.** One error code, `Failed("decrypt")`, for every decryption failure. OAEP-SHA-256 means MGF1 with SHA-256 too. From API 35 the key names it (`setMgf1Digests`); below 35 it can't, and whether the Keystore decrypts OAEP-SHA-256 anyway is a measurement, not a rule (it does on API 34). So the code assumes neither: a working decrypt returns the content key at any level, and a failed OAEP-SHA-256 decrypt runs a probe (a random value encrypted in software to the key's own certificate, then decrypted with the key). If the probe fails too, the device can't do it and the answer is `Unsupported`; if the probe works, the failure was the ciphertext's and the answer is `Failed("decrypt")`. The probe depends on the key alone, never on the message, so it's no padding oracle. Never a key decrypted with another MGF1 digest, and the core never unpads in Rust.

  | API level | PKCS #1 v1.5 | OAEP-SHA-1 | OAEP-SHA-256 |
  | --- | --- | --- | --- |
  | 26 | not yet measured (#2424) | not yet measured (#2424) | not yet measured (#2424) |
  | 30 | not yet measured (#2424) | not yet measured (#2424) | not yet measured (#2424) |
  | 34 | yes (measured, #2422) | yes (measured, #2422) | yes (measured, #2422: the decrypt returned with no error; that run stopped there, so the content-key and bad-ciphertext checks are confirmed by the re-run) |
  | 35 and later | yes (expected) | yes (expected) | yes (expected; the key names MGF1-SHA-256) |

  `KeystoreSmimeKeysDeviceTest.keyTransportPerApiLevel` asserts what is measured: on a level in its `OAEP_SHA256_MEASURED_WORKING` set (now 34) OAEP-SHA-256 must decrypt; on any other level it takes either the right content key or `Unsupported` for every OAEP-SHA-256 call, never a wrong key, another error or a crash. A row says "measured" once the test has passed on that level, and the set grows with it.
- **Trust.** `CertPathBuilder("PKIX")` over the supplied certificates (unordered, extras allowed) to the anchors in `AndroidCAStore`, **which includes the CAs the user installed**. Revocation is off, nothing is fetched (no CRL, OCSP or AIA). Key usage and `emailProtection` are checked in Rust, not by the platform.
- **Validity is checked at the verification time (now), not the message's date**, in this release: a good signature on an old message whose certificate has since expired reads as expired.
- **Debug builds** import a `.p12` only when every address of its certificate is on a test domain (`example.org`, `example.com`, `example.net` or an RFC 2606 TLD), as ADR 0010 does for OpenPGP, since a debug build is signed with a public key.
