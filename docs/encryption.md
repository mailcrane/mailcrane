# End-to-end encryption: design note

How OpenPGP (#65, parts #525–#529) and S/MIME (#66, parts #665–#669) fit into Mailcrane. The decisions are in [0010](decisions/0010-openpgp-library-and-crate.md) (OpenPGP) and 0012 (S/MIME, to come); this note is the map they hang on. All crypto UI stays behind a feature flag that's off in every build until the lead turns it on.

## What we protect, and from whom

| Attacker | What they can do | What protects the user |
|---|---|---|
| The mail provider, or anyone who reads the server | Read every message stored there | Encrypted messages, Sent copies and Drafts are ciphertext on the server ([0010](decisions/0010-openpgp-library-and-crate.md) checklist 4–5). Subjects and other headers are **not** encrypted; the compose screen says so. |
| Someone on the network | See and change traffic | TLS to the mail server, always (AGENTS.md §4.5); encryption and signatures on top. |
| A sender who crafts a hostile message (EFAIL and friends) | Make the app leak plaintext, or show a forged "verified" status | The reading rules below. |
| Another app on the phone | Read Mailcrane's files only if the user hands them over; read the clipboard; see the screen in recents or a screen recording | Plaintext never on disk (the checklist); decrypted attachments only in a cleared cache, with a warning when they're opened in another app; sensitive clips; `FLAG_SECURE` while a decrypted message is shown. |
| Someone with the phone, **locked** | Nothing, if the device is encrypted (every Android 10+ phone is) | Android's file-based encryption, plus the Keystore-held key. |
| Someone with the phone, **unlocked** | Read mail as the user can | Out of scope, as for any mail app. The optional "Require screen lock to decrypt" adds a gesture per use. |
| A backup or device transfer | Copy the app's files to another phone | Cloud backup is off (`allowBackup="false"`). A device transfer can carry the database, but only with public keys, ciphertext and wrapped secrets, which are useless without the Keystore key that never leaves the phone. Keys move only by the user's own passphrase-protected export. |

Out of scope before 1.0: protected headers (an encrypted Subject), online certificate revocation (OCSP/CRL, the lead's decision on #66), key servers and WKD (network calls; a later decision), and searching encrypted bodies (they're never indexed).

## Data flow

1. **Keys (#525):** `mailcrane-pgp` parses, generates and exports. `mailcrane-core`'s `secret_at_rest` helper wraps secret keys through `KeyWrap`, a dedicated non-extractable Keystore key, and stores them in `pgp_keys`. Nothing secret is on disk unwrapped, and background work never unwraps.
2. **Reading (#526):** the store keeps what the server sent (ciphertext). When the user opens a message, the core decrypts and verifies **in memory**, and returns the parts and a `CryptoStatus` (the scheme, decrypted or not and why, the signature status, whether the signer matches From, and how much of the message is protected). Nothing decrypted is written anywhere.
3. **Sending (#527):** compose builds the inner entity, which is signed and/or encrypted to every recipient and to the sender. The outbox holds only the result. Drafts on the server are encrypted to self. Each Bcc recipient gets a separate encrypted copy, so the To/Cc copy never names a Bcc key. A missing recipient key stops the send unless the user explicitly chooses to send unencrypted. A reply to an encrypted message is encrypted by default.
4. **Autocrypt (#528):** keys from incoming headers become peer keys (a second source after imported keys), and a recommendation (`disable / discourage / available / encrypt`) feeds compose.
5. **UI (#529, S/MIME 5):** key management, one shared Encrypt/Sign control in compose (S/MIME when the account and every recipient have certificates, otherwise OpenPGP when recommended; the lead's decision on #66), and one status banner per message. Only a fully decrypted, validly signed, sender-matching message gets the positive style.

## Reading rules (EFAIL)

- **No mixing:** decrypted HTML is never put in the same document as unprotected parts. A message that's only partly protected says so, and shows the unprotected parts separately (`coverage: Partial`).
- **Integrity first:** OpenPGP ciphertext without MDC or AEAD is not shown (`NotIntegrityProtected`). S/MIME CBC without authentication is shown as plain text or with a warning, never as active HTML where a gadget could change it (the review checks this hard, S/MIME 3).
- **Remote content stays off** in a decrypted message until the user asks for it, for that message. A per-sender "always show images" allowance does **not** apply to decrypted messages.
- **Limits first:** input size, packet nesting and decompressed size are capped before and while parsing (#526), with typed errors.
- **Keys unavailable:** when the Keystore key is gone (`KeysUnavailable`), encrypted messages say they can't be decrypted on this phone, and signatures on signed messages still verify with public keys.
- **Signatures:** "valid" means the signature checks **and** the signing key's user id matches the From address. A valid signature by another key is a warning, never positive.

## How the series is built

- One PR per part, merged before the next one opens (at most one stacked PR). The `security` label goes on every part, with a full-depth review and the [0010](decisions/0010-openpgp-library-and-crate.md) checklist in each.
- Every parser of outside bytes gets a proptest and a fuzz target in its own part (the 0010 plan), and GnuPG/OpenSSL-made fixtures with `example.org` identities and the commands recorded next to them.
- S/MIME runs on another seat in parallel once #525 is merged (a separate crate, little overlap). It reuses #526's `CryptoStatus` and open-time decryption, and #527's outbox hook.
