# 0010: OpenPGP with rPGP in its own crate, secret keys wrapped at rest

Status: proposed
Date: 2026-11-28

## Context

The maintainer decided that OpenPGP and S/MIME ship before 1.0 (#65, #66, 2026-11-27). OpenPGP is five stacked parts: #525 keys and storage, #526 reading, #527 sending, #528 Autocrypt, #529 the UI. This decision covers what part 1 sets up for all of them: the library, where the code lives, and how a user's secret keys are kept on the phone.

Limits we work within:

- Dependencies must be MPL-2.0-compatible: no GPL, LGPL or AGPL (AGENTS.md §5, `cargo deny`).
- The core stays platform-neutral, with no Android types (AGENTS.md §1).
- Email is hostile input: parsers get proptests and fuzz targets, and nothing may panic on bad bytes (AGENTS.md §3).
- Secrets live only in memory or the OS keychain (AGENTS.md §4.3); message content and credentials never reach logs (§4.4).
- No network calls beyond the user's mail provider unless a decision allows one (§4.7, decision 0006).

## Decision

### Library and crate

- **rPGP** (crate `pgp`, 0.21.1 when this was written, MIT OR Apache-2.0, pure Rust) is the OpenPGP implementation.
- A new crate, **`core/crates/mailcrane-pgp`**, holds all OpenPGP code: `#![forbid(unsafe_code)]`, workspace lints, and no knowledge of the database, `SecretStore` or Android. Its API takes and returns bytes and plain types. `mailcrane-core` does the glue (the store, `SecretStore`, events). S/MIME gets a sibling crate, `mailcrane-smime` (#665), under its own decision (0012).
- Keys are **OpenPGP v4**. New keys are an Ed25519 primary key (sign and certify) with a Cv25519 encryption subkey. v6 keys (RFC 9580) are imported if rPGP supports them, or refused with a typed error, never a panic. Part 1 records which, here, once it's measured.
- Messages are encrypted with SEIPD with MDC (v1 for v4 keys), never the old unprotected SED packet (#527).

### Secret keys at rest

- A user's secret key is stored **unlocked** (without its OpenPGP passphrase), **wrapped** with AES-256-GCM under a **key-encryption key (KEK)**:
  - **The KEK:** one 32-byte key for the device, made with `getrandom` on first use and kept in `SecretStore`, which is the Android Keystore on Android (hardware-backed where the device has it). Its name contains no user input.
  - **Each row** of `pgp_keys` gets a random 96-bit nonce. The AEAD's associated data is the key's **fingerprint**, so a wrapped blob copied onto another row fails to decrypt.
  - The AEAD comes from the RustCrypto `aes-gcm` crate, the same one rPGP already uses. Part 1 checks with `cargo tree`, and adds no second AEAD crate.
- **Import** asks for the key's passphrase once, to unlock it before wrapping. The passphrase is never stored, and is dropped (zeroized) as soon as the key is unlocked. There's no passphrase prompt when decrypting.
- An optional per-account setting, **"Require screen lock to decrypt"** (the lead's decision on #525), puts `setUserAuthenticationRequired` with a validity window on the Android side of that Keystore key. It's an Android setting over the same core design, added with the UI (#529).
- **If the KEK is gone or invalidated** (`SecretError::Invalidated`, for example after a restore onto a new phone), the user's secret keys can't be used, and the API reports a typed error. Public keys keep working. A new KEK is made only when no row has a wrapped secret, so existing wrapped rows are never orphaned silently.
- Types that hold secret material (`SecretKeyMaterial`) keep their bytes in `Zeroizing`. They have no `Clone`, `Display` or `Serialize`, and their `Debug` prints only the fingerprint.

### Where plaintext could land: the checklist

Every OpenPGP and S/MIME part is reviewed against this list. A part that touches one of these places says in its PR how it keeps plaintext out, or why the item doesn't apply.

| # | Place | Rule |
|---|---|---|
| 1 | `pgp_keys` (and `smime_certs`) | Public material only, in the clear. Secret keys are only ever stored wrapped (above), and the unlocked key never touches disk. |
| 2 | Message bodies in the store (`message_bodies`, cached parts, attachments' cache files) | For an encrypted message: the ciphertext as fetched, never the decrypted text. Decryption happens at open time, in memory (#526). |
| 3 | The **full-text search index** (FTS) | No decrypted text, ever. An encrypted message is indexed by its headers only (From, To, Subject, which aren't encrypted). |
| 4 | `outbox.raw` and the outbox's typed fields (`body` and friends) | For an encrypted send: `raw` is the encrypted message, and the typed fields don't hold the plaintext (stored encrypted to self, or not stored; #527). |
| 5 | Drafts: the local row, and the copy uploaded to the server's Drafts | The local row may hold what the user is typing. The server copy is encrypted to the sender's own key (#527, decision 1), never plain. |
| 6 | **Notification previews** (and the widget, and the list's snippet) | No decrypted text. An encrypted message shows a fixed "Encrypted message" placeholder (#529). |
| 7 | **Logs, crash output and panics** | Never key material, passphrases, plaintext, or user ids. Fingerprints, key ids and error codes only. |
| 8 | Temporary files (a decrypted attachment opened in another app) | Only in a separate cache folder that is emptied when the message closes and at every app start (#529, decision 2). |
| 9 | Saved UI state (`rememberSaveable`, `SavedStateHandle`) | Never a passphrase or decrypted text (both can end up in the saved-instance Bundle on disk; #529). |
| 10 | The Keystore-wrapped KEK itself | Stays in `SecretStore`, never in the database, logs, a URL or a backup (`allowBackup="false"` already). |

### Hostile input: the fuzz and proptest plan

Every parser of outside bytes gets a proptest and a fuzz target in the part that adds it:

| Part | Target | Input |
|---|---|---|
| #525 | `pgp_key_parse` (fuzz) and a proptest on `parse_keys` | armored and binary keys and keyrings, arbitrary bytes and mutated GnuPG fixtures |
| #526 | `pgp_message_parse` (fuzz) and a proptest on decrypt and verify | PGP/MIME and inline messages, armor, packet streams (compression, nesting, partial lengths) |
| #528 | `autocrypt_header_parse` (fuzz) | `Autocrypt:` and `Autocrypt-Gossip:` header values |
| #665 (S/MIME 1) | `smime_cert_parse`, `smime_cms_parse` and `smime_pkcs12_parse` (fuzz) | X.509, CMS and PKCS#12 DER |

Limits (input size, key count, nesting and decompression size) are checked before parsing, with typed errors.

## Why

- **rPGP:** it's the maintained OpenPGP implementation in Rust under a permissive licence, already used in production by Delta Chat, and it covers RFC 4880 and much of RFC 9580. **Sequoia** is complete and well reviewed, but it's LGPL-2.0+, which AGENTS.md §5 rules out. Going through **GnuPG** (gpgme) means a native dependency, GPL code and a separate process on Android, so no.
- **A separate crate:** it isolates the crypto dependencies and their audit surface, lets the fuzz targets build against a small API, keeps the core crates platform-neutral, and gives S/MIME a clean sibling.
- **Wrapping the unlocked key:** decrypting a message shouldn't need a passphrase every time, which is the usability failure that keeps people off encrypted mail. The Keystore-held KEK is what protects the key, and the screen-lock option is there for users who want a gesture per use. Keeping the user's passphrase on top (wrapping the still-locked packet) was the alternative. It would mean a prompt on every decrypt, or a cached passphrase, which is a secret in memory or on disk either way.
- **AES-256-GCM with the fingerprint as AAD:** a standard AEAD from a crate already in the tree. The AAD ties each blob to its row, and the random nonce never repeats under one key in practice. With far fewer than 2³² wraps per KEK, the birthday bound isn't a concern.
- **One device-wide KEK, not one per key:** the Keystore guards one secret instead of many, and deleting one key doesn't touch the others. If the KEK is lost, every wrapped key is lost with it, which is the same outcome as losing the phone.

## Consequences

- New dependencies: `pgp` and whatever it pulls in, all checked by `cargo deny`. A licence outside the allow list goes to the lead before it's added.
- A new store migration, `pgp_keys` (#525), append-only like every migration.
- **Restoring a backup onto a new phone loses the secret keys:** the KEK doesn't travel, and backups are off anyway. Users must export and import their keys themselves (the export of secret keys comes with the UI, behind a clear warning). #529 says this plainly.
- The pre-1.0 independent security review (#67) covers this design and all five parts.
- All crypto UI stays behind a feature flag that is off in every build until the lead turns it on.
