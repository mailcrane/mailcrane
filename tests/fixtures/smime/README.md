# S/MIME fixtures

Every file here is synthetic. The identities use only `example.org`, and the
keys are test keys `make-fixtures.sh` made for these tests: no real people,
accounts, certificates or messages. They're shared by the `mailcrane-smime`
tests and the `smime_cert_parse`, `smime_cms_parse` and `smime_pkcs12_parse`
fuzz targets (#665).

Regenerate with `make-fixtures.sh` (OpenSSL 3.5 or later, with the legacy
provider; the version used is in `openssl-version.txt`). Keys are random, so a
rerun changes every file: commit the whole set together. The private keys of
the certificates exist only inside the `.p12` files.

The PKCS #12 password is `fixture-password`, except
`alice-empty-password.p12` (empty) and `alice-emoji-password.p12`
(`pässwörd-🔒`, UTF-8).

- **Certificates** (`*.der`, and the same as `*.pem`), all issued by `ca.der`
  (`CN=Example Test CA,O=Example Org`, RSA-2048), valid 2026-01-01 to
  2036-01-01 unless noted:
  - `alice`: RSA-2048, two SAN addresses (one mixed-case), digitalSignature
    and keyEncipherment, emailProtection.
  - `carol`: ECDSA P-256, address only in the subject's emailAddress,
    digitalSignature and nonRepudiation.
  - `dave`: ECDSA P-384, digitalSignature.
  - `erin-weak`: RSA-1024 (parses, flagged weak).
  - `frank-ed25519`, `grace-pss`: Ed25519 and RSA-PSS keys (parse, unsupported).
  - `heidi-no-usage`: no keyUsage and no extendedKeyUsage (every use allowed).
  - `ivan-any-eku`: anyExtendedKeyUsage, digitalSignature only.
  - `judy-server-auth`: serverAuth only (neither signs nor encrypts mail).
  - `oscar-9999`: notAfter 9999-12-31 23:59:59Z (a GeneralizedTime).
  - `alice-renewed` (`.der` and `.p12`, no `.expected`): not from the CA but
    self-signed, RSA-2048 with a key of its own, `alice@example.org`, valid
    2026-06-01 to 2036-01-01: a second, newer own certificate for alice
    (#2452).
  - `*.expected`: `openssl x509` output for each, the oracle for subject,
    issuer, serial, validity, SHA-256 fingerprint and extensions.
- **CMS** (`cms-*.der`, from `msg.txt`): `signed-opaque` (alice, with the CA),
  `signed-stream` (the same as indefinite-length BER), `signed-detached`,
  `signed-ec-keyid` (carol, signer named by subjectKeyIdentifier),
  `enveloped` (to alice, AES-256-CBC, RSA PKCS #1 v1.5), `enveloped-stream`
  (BER, constructed encryptedContent), `enveloped-oaep`, `auth-enveloped`
  (AES-256-GCM, RFC 5083), `compressed` (RFC 3274). `*.asn1.expected` is
  `openssl asn1parse` of each.
- **PKCS #12** (`*.p12`, alice with the CA unless noted):
  - `alice-pbes2-aes`: OpenSSL 3's default (PBES2, PBKDF2-SHA-256, AES-256-CBC,
    HMAC-SHA-256 MAC).
  - `alice-legacy-rc2-40`: `-legacy` (40-bit RC2 certificates, 3DES key,
    SHA-1 MAC), what Windows and older exports write.
  - `alice-3des`, `alice-rc2-128`: the PKCS #12 3DES and 128-bit RC2 PBEs.
  - `alice-rc4`: 128-bit RC4, refused as a legacy cipher.
  - `alice-pbes2-3des` (SHA-512 MAC), `alice-pbes2-rc2` (SHA-384 MAC): PBES2
    with DES-EDE3-CBC and RC2-CBC.
  - `alice-empty-password`, `alice-emoji-password`, `alice-no-mac`.
  - `alice-high-iterations`: 3,000,000 iterations, over the crate's limit.
  - `certs-only.p12` (no key), `key-only.p12` (no certificate),
    `carol-p256.p12`, `dave-p384.p12`, `frank-ed25519.p12` (unsupported key),
    `pem-renamed.p12` (a PEM certificate with a `.p12` name).
  - `*.p12.expected`: `openssl pkcs12 -info` of each, the algorithms it used.
- **Messages** (`messages/`, #667): whole S/MIME mail from
  `messages/make-messages.sh`, with a CA, keys and certificates of their own
  (`ca.der`; `alice`, the reader, with `alice.p12`; `bob` and `carol`, who
  write; `dave`, someone else). The spec's status table of #667 says what
  each must open as; `*.expected` is OpenSSL's own verdict: `cms -verify`
  output for `signed-*`, `cms -decrypt` output (the plaintext) for
  `enveloped-*` and `auth-enveloped-*`.
  - Signed: `signed-trusted`, `-other-address` (From not in the certificate),
    `-self-signed`, `-expired` (2020 to 2021), `-server-auth`, `-sha1`,
    `-md5`, `-pss`, `-ecdsa` (carol), `-opaque-stream` (BER, opaque),
    `-cades` (ESS signingCertificateV2), `-no-attributes`, `-with-chain`,
    `-tampered` (the body changed after signing); `signed-cades-alice.der`
    and `alice-reissued.der` (the same key, another serial) for the ESS
    substitution test.
  - Encrypted to alice: `enveloped-cbc` (AES-256-CBC, HTML),
    `-aes128`, `-ski` (recipient by subjectKeyIdentifier), `-oaep`,
    `-oaep-sha256`, `-stream` (BER), `-two-recipients`, `-signed-inside`
    (bob's signed HTML, then encrypted), `-untyped-signed-inside` (the same,
    opaque-signed as `application/x-pkcs7-mime` with no `smime-type`),
    `auth-enveloped-gcm` and
    `auth-enveloped-gcm-signed-inside` (AES-GCM), `-des3` (unsupported),
    `-ec` (to carol: key agreement, unsupported), `-for-dave`,
    `compressed` (RFC 3274, unsupported), `-pgp-inside` (an OpenPGP message
    from `../pgp/encrypted.eml`, never opened), `-nested-3` and `-nested-4`
    (`enveloped-cbc` encrypted again until three and four layers).
  - OpenSSL for Windows writes S/MIME in text mode (every CRLF as CR CR LF):
    the script puts the line ends back with Perl, since sed for Windows drops
    every CR.
