# 0010: OpenPGP with rPGP in its own crate, secret keys wrapped at rest

Status: accepted
Date: 2026-11-28

## Context

The maintainer decided that OpenPGP and S/MIME ship before 1.0 (#65, #66, 2026-11-27). OpenPGP is five stacked parts: #525 keys and storage, #526 reading, #527 sending, #528 Autocrypt, #529 the UI. This decision covers what part 1 sets up for all of them: the library, where the code lives, and how a user's secret keys are kept on the phone. The design round on #674 (review, spec, coach, and the lead's rulings) shaped it.

Limits we work within:

- Dependencies must be MPL-2.0-compatible: no GPL, LGPL or AGPL (AGENTS.md §5, `cargo deny`).
- The core stays platform-neutral, with no Android types (AGENTS.md §1).
- Email is hostile input: parsers get proptests and fuzz targets, and nothing may panic on bad bytes (AGENTS.md §3).
- Secrets live only in memory or the OS keychain (AGENTS.md §4.3); message content and credentials never reach logs (§4.4).
- No network calls beyond the user's mail provider unless a decision allows one (§4.7, decision 0006).

## Decision

### Library and crate

- **rPGP** (crate `pgp`, 0.21.1 when this was written, MIT OR Apache-2.0, pure Rust) is the OpenPGP implementation.
- A new crate, **`core/crates/mailcrane-pgp`**, holds the OpenPGP code: `#![forbid(unsafe_code)]`, workspace lints, and no knowledge of the database, `SecretStore` or Android. Its API takes and returns bytes and plain types. `mailcrane-core` does the glue (the store, the wrapping below, events). S/MIME gets a sibling crate, `mailcrane-smime` (#665), under its own decision ([0015](0015-smime-library-and-crate.md)).
- Keys are **OpenPGP v4**. New keys are an Ed25519 primary key (sign and certify) with a Cv25519 encryption subkey. v6 keys (RFC 9580) are imported if rPGP supports them, or refused with a typed error, never a panic. #525 records which, here, once it's measured.
- Messages are encrypted with SEIPD with MDC (v1 for v4 keys), never the old unprotected SED packet (#527).

### Secret keys at rest

- A user's secret key is stored **unlocked** (without its OpenPGP passphrase), **wrapped** with AES-256-GCM by a **dedicated, non-extractable Android Keystore key**, in StrongBox where the device has it. There is **one alias per policy**: `mailcrane_at_rest_v1` (plain) and `mailcrane_at_rest_auth_v1` (screen lock required, below). Neither is the `mailcrane_secrets_v1` alias that `KeystoreSecretStore` uses for account passwords and tokens, and neither is in `SecretKey::all_for_account` (a key outlives its account: `pgp_keys.account_id` is `SET NULL`). The Keystore keys never leave the Keystore, so they never enter process memory.
- **The core reaches it through a platform trait**, `KeyWrap`, the same pattern as S/MIME's `SmimeKeyOps` (#66):
  - `wrap(policy, aad, plaintext) -> (nonce, ciphertext)`: the Keystore picks a fresh random 96-bit nonce for each call.
  - `unwrap(policy, aad, nonce, ciphertext) -> plaintext`, with typed errors (`Invalidated`, `AuthenticationRequired`, `Failed`). A missing alias is `Invalidated`.
  - Creating a policy's key is atomic: under a lock that checks again once it's held, so two first imports at once can't each make a key and orphan the first one's blob. (`KeystoreSecretStore.getOrCreateKey` has that check-then-create race today; the new aliases don't copy it.)
  - On Android, a UniFFI callback over that alias. In Rust, an implementation over the RustCrypto `aes-gcm` crate (the one rPGP already uses; no second AEAD crate), for core tests.
- **A generic helper in the core**, `mailcrane-core/src/secret_at_rest.rs`, is the only caller of `KeyWrap`: `wrap(kind, id, bytes)` and `unwrap(kind, id, blob)`. The **AAD is length-prefixed**: `len(label) || label || version || len(id) || id`, with 2-byte big-endian lengths, a purpose label such as `mailcrane/pgp-secret`, a one-byte format version (1), and the id, here the fingerprint (20 bytes for v4, 32 for v6). A blob copied onto another row, reused for another purpose (an X.509 fingerprint never shares a domain with an OpenPGP one), or written in an older format fails to decrypt. A proptest flips any bit of the nonce, the ciphertext, the tag or the AAD, and the unwrap must fail closed with a typed error. The AAD has no `account_id`: `pgp_keys.account_id` is `ON DELETE SET NULL`, and removing an account must not make its key's blob unreadable. The pgp glue and, later, `mailcrane-smime` both use this helper, so neither depends on the other.
- **Why the OpenPGP key itself still enters process memory**, when S/MIME's private keys stay in the Keystore (#66): rPGP needs the raw key to sign and decrypt. The Keystore has no OpenPGP packet support, and Ed25519/X25519 keys in it need recent API levels. So the unwrapped key lives in `Zeroizing` memory for **one operation** (one decrypt, or one signature) and is dropped straight after: it's never cached, which would defeat the screen-lock gesture. With `KeyWrap`, the key that protects it never does.
- **Import** asks for the key's passphrase once, to unlock it before wrapping. The passphrase is never stored, and is zeroized as soon as the key is unlocked. There's no passphrase prompt when decrypting.
- **"Require screen lock to decrypt"** (the lead's decision on #525) is **per account**. Its keys are wrapped under `mailcrane_at_rest_auth_v1`, which has `setUserAuthenticationRequired` with a validity window. Turning the setting on or off re-wraps that account's keys under the other alias in one transaction (new blob in, old blob out), which needs the user present. Account passwords and tokens are under a third alias, so background sync, IDLE and the outbox never wait for the screen lock. It comes with the UI (#529).
- **Invariant: background work never unwraps.** Uploading drafts (encrypted to self), storing the outbox's typed fields (encrypted to self), retrying a send (the same ciphertext) and Autocrypt intake from headers all need **public keys only**. Only decrypting at open time and signing at enqueue time unwrap, and both happen with the user present. That's what makes the screen-lock option safe, and every part keeps it true.
- **If the Keystore key is gone or invalidated** (`Invalidated`, or the alias is missing while wrapped rows exist, which counts as invalidated and never as first use: a device transfer onto a new phone, or the user removed the screen lock), the user's secret keys can't be used, and the API reports a typed error (`KeysUnavailable`). Public keys keep working, and signatures still verify. A policy's Keystore key is recreated only when no row holds a secret wrapped under it, so wrapped rows are never orphaned silently. Until then, importing or generating a secret key reports `KeysUnavailable` too. The way out is a **"Remove unusable secret keys"** call (#525's API) and action (#529): it clears the wrapped secrets, keeps the public keys, and then a new Keystore key can be made.
- Types that hold secret material (`SecretKeyMaterial`) keep their bytes in `Zeroizing`. They have no `Clone`, `Display` or `Serialize`, and their `Debug` prints only the fingerprint.
- **Memory, honestly:** a decrypted message's text passes through mail-parser, the sanitiser and the FFI into Kotlin `String`s, which can't be zeroized. Plaintext in process memory is accepted (someone with the unlocked phone is out of scope). `Zeroizing` covers key material, passphrases and our own buffers.
- **Debug builds** are signed with a public, committed key (ADR 0011), so any debug APK can update an installed debug app and read its data. A real secret key must never live there. The lead's ruling on #674:
  - **Generating** a key is allowed in debug builds: a throwaway key, labelled **TEST** in the UI, so QA can test #529 end to end.
  - **Importing** a secret key in a debug build is allowed only when every one of its user ids is on a reserved test domain (`example.org`, `example.com`, `example.net`; RFC 2606), and is refused with a clear message otherwise. Release builds allow any import.
  - **Exporting** (re-locked with a passphrase) works the same in both.
  - Each rule gets a test. The build type reaches the core as a flag from the app; the domain check is in the core, with the import.
- **Exporting a secret key** comes with the UI (#529, the lead's decision on #674): only **re-locked with a passphrase the user chooses**, as an armored, passphrase-protected key file through the system picker, behind a clear warning. There is never an unprotected secret export. #525 has no secret export at all.

### Where plaintext could land: the checklist

Every OpenPGP and S/MIME part is reviewed against this list. A part that touches one of these places says in its PR how it keeps plaintext out, or why the item doesn't apply.

| # | Place | Rule |
|---|---|---|
| 1 | `pgp_keys` (and `smime_certs`) | Public material only, in the clear. Secret keys are only ever stored wrapped (above); the unlocked key never touches disk. |
| 2 | Message bodies in the store (`message_bodies`, cached parts, attachments' cache files) | For an encrypted message: the ciphertext as fetched, never the decrypted text. Decryption happens at open time, in memory (#526). |
| 3 | The **full-text search index** (FTS) | No decrypted text, ever. An encrypted message is indexed by its headers only (From, To, Subject, which aren't encrypted). So **encrypted bodies are not searchable**, a known limitation that #529 tells the user. |
| 4 | `outbox.raw` and the outbox's typed fields (`body` and friends) | For an encrypted send: `raw` is the encrypted message, and the typed fields don't hold the plaintext (stored encrypted to self, or not stored; #527). **Bcc** (#527 decision 2): each Bcc recipient gets a separate copy (an envelope of one, encrypted to that recipient and to the sender), and the To/Cc copy's PKESK packets never carry a Bcc key id. The **Sent** copy APPENDed to the server is the message encrypted to self, never the inner plaintext entity, and carries no Bcc key id. `Autocrypt-Gossip` (#528) never gossips a Bcc recipient's key. |
| 5 | Drafts: the local row, and the copy uploaded to the server's Drafts | The local row may hold what the user is typing. The server copy is encrypted to the sender's own key (#527, decision 1), never plain. |
| 6 | **Notification previews**, the widget and the list's snippet | No decrypted text. An encrypted message shows a fixed "Encrypted message" placeholder (#529). |
| 7 | **Logs, crash output and panics** | Never key material, passphrases, plaintext or user ids. Fingerprints, key ids and error codes only. |
| 8 | Temporary files (a decrypted attachment opened in another app) | Only in a separate cache folder that is emptied when the message closes and at every app start (#529, decision 2). |
| 9 | Saved UI state (`rememberSaveable`, `SavedStateHandle`) | Never a passphrase or decrypted text: both can end up in the saved-instance Bundle on disk (#529). |
| 10 | The Keystore key | Stays in the Keystore (non-extractable). Never in the database, logs, a URL or a backup. |
| 11 | **Replies and forwards** | #527 quotes the decrypted text into the reply in memory, and encryption is on by default for a reply or forward of an encrypted message. Turning it off shows a warning that the quoted text would go out unencrypted (#529). |
| 12 | **The WebView** | Decrypted HTML is rendered in `SafeWebView` with no disk cache (`LOAD_NO_CACHE`, already set), no form data saved, and `cid:` images only through the in-memory `get_inline_parts`, held in the message view model's memory (at most 8 MiB; a larger image is read alone through `get_inline_part` and not kept) until the message reloads or closes, and nothing is read after the close until it loads again (#1377). Its cache is cleared when the message closes (#529). |
| 13 | **Screenshots, screen recording and the recents thumbnail** | `FLAG_SECURE` is on while a decrypted message, a decrypted attachment preview, or a reply quoting decrypted text is on screen (the lead's decision on #674), whether or not the app lock is on. A setting, "Allow screenshots of encrypted messages" (off by default), lets the user opt out. Normal mail is unaffected (#529). |
| 14 | **The clipboard** | Nothing is copied automatically. Text the user copies from a decrypted message is marked sensitive (`ClipDescription.EXTRA_IS_SENSITIVE`, Android 13+), so it isn't shown in the clipboard preview (#529). |
| 15 | **Backups and device transfer** | `allowBackup="false"` stops cloud backup, but Android 12+ can still copy app data to a new phone on device transfer. The database may go across: it holds only public keys, ciphertext and wrapped secrets, and the wrapped secrets are useless without the Keystore key, which never travels (they show up as `KeysUnavailable`, above). Nothing decrypted is ever in a file that could be copied. A test covers a database arriving without its Keystore keys. |
| 16 | **Secret-key export** | Keys are stored unlocked, so export always asks for a new passphrase and writes a locked, armored key, never an unlocked one (#529). |
| 17 | **Safe Browsing** | The WebView's Safe Browsing (#617) sends a hash prefix of each link to Google. It's off in the WebView that shows a decrypted message, so links from encrypted mail don't leave the phone in any form. |

### Hostile input: the fuzz and proptest plan

Every parser of outside bytes gets a proptest and a fuzz target in the part that adds it:

| Part | Target | Input |
|---|---|---|
| #525 | `pgp_key_parse` (fuzz) and a proptest on `parse_keys` | armored and binary keys and keyrings, arbitrary bytes and mutated GnuPG fixtures |
| #526 | `pgp_mime_parse` (fuzz) and a proptest on decrypt and verify | PGP/MIME and inline messages, armor, packet streams (compression, nesting, partial lengths) |
| #527 | a round-trip proptest | arbitrary bodies, attachment names and addresses, built, signed and encrypted, then read back by #526's reader byte-exact |
| #528 | `autocrypt_header_parse` (fuzz) | `Autocrypt:` and `Autocrypt-Gossip:` header values |
| #665 (S/MIME 1) | `smime_cert_parse`, `smime_cms_parse` and `smime_pkcs12_parse` (fuzz) | X.509, CMS and PKCS#12 DER |
| #667 (S/MIME 3) | `smime_mime_parse` (fuzz) | RFC 8551 MIME detection: `application/pkcs7-mime`, `multipart/signed` with `pkcs7-signature` |

Limits (input size, key count, nesting depth and decompressed size) are checked before parsing, with typed errors.

### Storage

- `pgp_keys` has a TEXT fingerprint primary key. A helper table with an INTEGER key uses `AUTOINCREMENT` from the start, so a deleted row's id is never reused.
- Its migration is numbered when its PR rebases onto main before merging (fleet rule 81), not now.

## Why

- **rPGP:** it's the maintained OpenPGP implementation in Rust under a permissive licence, already used in production by Delta Chat, and it covers RFC 4880 and much of RFC 9580. **Sequoia** is complete and well reviewed, but it's LGPL-2.0+, which AGENTS.md §5 rules out. Going through **GnuPG** (gpgme) means a native dependency, GPL code and a separate process on Android, so no.
- **A separate crate:** it isolates the crypto dependencies and their audit surface, lets the fuzz targets build against a small API, keeps the core crates platform-neutral, and gives S/MIME a clean sibling.
- **Wrapping the unlocked key:** decrypting a message shouldn't need a passphrase every time, which is the usability failure that keeps people off encrypted mail. The Keystore key is what protects it, and the screen-lock option is there for users who want a gesture per use. Keeping the user's passphrase on top (wrapping the still-locked packet) was the alternative. It would mean a prompt on every decrypt, or a cached passphrase, which is a secret in memory or on disk either way.
- **Dedicated Keystore keys behind `KeyWrap`, not random bytes kept in `SecretStore`:** the first draft made a 32-byte key with `getrandom` and kept it through `SecretStore`. On Android that means under the alias shared with account passwords and tokens: the key's bytes would be in process memory whenever a key is unwrapped, and a screen-lock requirement on that alias would also stop background sync. Dedicated non-extractable keys fix both, and matches what the lead's decision on #525 meant by "a Keystore-held AES key".
- **One Keystore key per policy, not one per OpenPGP key:** the Keystore guards two keys instead of many, and deleting one OpenPGP key doesn't touch the others. If a Keystore key is lost, every key wrapped under it is lost with it, which is the same outcome as losing the phone.
- **AES-256-GCM:** a standard AEAD that the Android Keystore does in hardware, and that a crate already in the tree does for tests. Keystore nonces are random, and with far fewer than 2³² wraps under one key, the birthday bound isn't a concern.
- **A generic helper rather than code inside the pgp glue:** S/MIME (and anything later that needs a secret at rest) reuses it without depending on OpenPGP, and there's one place to review.

## Consequences

- New dependencies: `pgp` and whatever it pulls in, all checked by `cargo deny`. A licence outside the allow list goes to the lead before it's added. The first build is a cold build, run through `heavy.ps1`.
- A new store migration, `pgp_keys` (#525), append-only like every migration.
- **As built (#525):** rPGP's `bzip2` feature is off, so a key or message compressed with BZip2 is refused rather than pulling in a C library; ZIP and ZLIB still work. `deny.toml` ignores the two rPGP advisories the lead accepted, to be revisited with #677. Key data is untrusted input, fuzzed by `pgp_key_parse`. A refreshed copy of a stored key is merged with it (`mailcrane_pgp::merge_public`), never written over it, so a stripped copy can't erase a revocation. `KeyWrap` gained `delete_key`, so an invalidated platform key can be made again once nothing is wrapped under it.
- **#525 ships the `KeyWrap` trait (with both policies), the `secret_at_rest` helper and the in-Rust implementation** (core only, no emulator). The Android implementation over the two aliases, with an instrumented test (Robolectric has no AndroidKeyStore), is its own issue (#675) for a seat with an emulator, and lands before any crypto reaches the app.
- **Restoring or transferring onto a new phone loses the secret keys:** the Keystore keys don't travel. Users move their keys with the passphrase-protected export (#529), which says this plainly.
- The pre-1.0 independent security review (#67) covers this design and all five parts.
- All crypto UI stays behind a feature flag that is off in every build until the lead turns it on.
