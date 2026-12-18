# End-to-end encryption: design note

How OpenPGP (#65, parts #525–#529) and S/MIME (#66, parts #665–#669) fit into Mailcrane. The decisions are in [0010](decisions/0010-openpgp-library-and-crate.md) (OpenPGP) and [0015](decisions/0015-smime-library-and-crate.md) (S/MIME); this note is the map they hang on. All crypto UI stays behind a feature flag that's off in every build until the lead turns it on.

## What we protect, and from whom

| Attacker | What they can do | What protects the user |
|---|---|---|
| The mail provider, or anyone who reads the server | Read every message stored there | Encrypted messages, Sent copies and Drafts are ciphertext on the server ([0010](decisions/0010-openpgp-library-and-crate.md) checklist 4–5). Subjects and other headers are **not** encrypted; the compose screen says so. |
| Someone on the network | See and change traffic | TLS to the mail server, always (AGENTS.md §4.5); encryption and signatures on top. |
| A sender who crafts a hostile message (EFAIL and friends) | Make the app leak plaintext, or show a forged "verified" status | The reading rules below. |
| Another app on the phone | Read Mailcrane's files only if the user hands them over; read the clipboard; see the screen in recents or a screen recording | Plaintext never on disk (the checklist); decrypted attachments only in a cleared cache, with a warning when they're opened in another app; sensitive clips; `FLAG_SECURE` while a decrypted message is shown. |
| Someone with the phone, locked, **before its first unlock** since starting | Nothing, if the device is encrypted (every Android 10+ phone is) | Android's file-based encryption; the Keystore keys can't be used. |
| Someone with the phone, locked, **after its first unlock** | What the running app can reach: file keys stay in memory, and an unwrap needs no gesture (background sync relies on that) | "Require screen lock to decrypt" for that account's secret keys. |
| Someone with the phone, **unlocked** | Read mail as the user can | Out of scope, as for any mail app. The optional "Require screen lock to decrypt" adds a gesture per use. |
| A backup or device transfer | Copy the app's files to another phone | Cloud backup is off (`allowBackup="false"`). A device transfer can carry the database, but only with public keys, ciphertext and wrapped secrets, which are useless without the Keystore key that never leaves the phone. Keys move only by the user's own passphrase-protected export. |

Out of scope: root or malware on the phone, which can read the app's memory. Also out of scope before 1.0: protected headers (an encrypted Subject), online certificate revocation (OCSP/CRL, the lead's decision on #66), key servers and WKD (network calls; a later decision), and searching encrypted bodies (they're never indexed).

## Data flow

1. **Keys (#525):** `mailcrane-pgp` parses, generates and exports. `mailcrane-core`'s `secret_at_rest` helper wraps secret keys through `KeyWrap`, a dedicated non-extractable Keystore key, and stores them in `pgp_keys`. Nothing secret is on disk unwrapped, and background work never unwraps.
2. **Reading (#526):** the store keeps what the server sent (ciphertext). When the user opens a message, the core decrypts and verifies **in memory**, and returns the parts and a `CryptoStatus` (the scheme, decrypted or not and why, the signature status, whether the signer matches From, and how much of the message is protected). Nothing decrypted is written anywhere.
3. **Sending (#527):** compose builds the inner entity, which is signed and/or encrypted to every recipient and to the sender. The outbox holds only the result. Drafts on the server are encrypted to self. Each Bcc recipient gets a separate encrypted copy, so the To/Cc copy never names a Bcc key. A missing recipient key stops the send unless the user explicitly chooses to send unencrypted. A reply to an encrypted message is encrypted by default.
4. **Autocrypt (#528):** keys from incoming headers become peer keys (a second source after imported keys), and a recommendation (`disable / discourage / available / encrypt`) feeds compose.
5. **UI (#529, S/MIME 5):** key management, one shared Encrypt/Sign control in compose (S/MIME when the account and every recipient have certificates, otherwise OpenPGP when recommended; the lead's decision on #66), and one status banner per message. Only a fully decrypted, validly signed, sender-matching message gets the positive style.

## Metadata we accept leaking

Encryption hides the body and attachments, not the envelope. These stay visible to the provider and anyone who reads the server, as a conscious choice:
- From, To and Cc, and the Date;
- the Subject (#529 says so in compose);
- In-Reply-To and References, which show that a message replies to an encrypted thread;
- each recipient's OpenPGP **key id**, in the clear in the PKESK packets, to every recipient of that copy. That's why each Bcc recipient gets a separate copy, and why `Autocrypt-Gossip` never carries a Bcc key.

Mailcrane sends PGP/MIME only, never inline PGP, so attachment file names are encrypted too.

## Reading rules (EFAIL)

- **No mixing:** decrypted HTML is never put in the same document as unprotected parts. A message that's only partly protected says so, and shows the unprotected parts separately (`coverage: Partial`).
- **Integrity first, and nothing before it:** decryption goes into a buffer, and the MDC or AEAD tag is checked before any plaintext leaves `mailcrane-pgp`: no partial plaintext reaches the caller, not even for a preview (#526 checks rPGP's decrypt API against its source for this). OpenPGP ciphertext without MDC or AEAD is not shown (`NotIntegrityProtected`). S/MIME CBC without authentication is shown as plain text with a warning: no HTML, **no linkified URLs and no remote loads**, because a CBC gadget can plant a URL that carries the plaintext out (S/MIME 3).
- **Only the message's own ciphertext** (the decryption oracle, "Re: What's up Johnny?", 2019): decrypt only the message's own top-level protected structure, PGP/MIME as the root or inline PGP in a single top-level text part. Ciphertext nested in another part, an attachment or an embedded `message/rfc822` is never decrypted. A reply or forward of a decrypted message is encrypted by default; if it would go out unencrypted (the user turned encryption off, or a recipient has no key), the user is warned that the quote would leave in the clear, and can drop it.
- **Remote content stays off** in a decrypted message until the user asks for it, for that message. A per-sender "always show images" allowance does **not** apply to decrypted messages.
- **Limits first:** input size, packet nesting and decompressed size are capped before and while parsing (#526), with typed errors.
- **Keys unavailable:** when the Keystore key is gone (`KeysUnavailable`), encrypted messages say they can't be decrypted on this phone, and signatures on signed messages still verify with public keys.
- **Signatures:** a user id is self-asserted, so a matching one proves nothing. "Valid" means all of: the signature checks; the signing key is the key **on file for the From address** (imported, or accepted through Autocrypt for that address in #528, at its own trust level); its binding signatures are valid; and it wasn't expired or revoked when the signature was made. A key that isn't on file for that address, even with a matching user id, is "signed by a key you haven't confirmed": neutral, never positive. A valid signature by another address's key is a warning.
- **The positive style** needs `coverage: Full` as well, and the status banner is drawn by the app **outside** the message's content, so the body's HTML can't imitate it ("Johnny, You Are Fired", USENIX Security 2019).

## How the series is built

- One PR per part, merged before the next one opens (at most one stacked PR). The `security` label goes on every part, with a full-depth review and the [0010](decisions/0010-openpgp-library-and-crate.md) checklist in each.
- Every parser of outside bytes gets a proptest and a fuzz target in its own part (the 0010 plan), and GnuPG/OpenSSL-made fixtures with `example.org` identities and the commands recorded next to them.
- S/MIME runs on another seat in parallel once #525 is merged (a separate crate, little overlap). It reuses #526's `CryptoStatus` and open-time decryption, and #527's outbox hook.

## S/MIME sending (#668)

- **One control, the scheme chosen per message:** `smime::choose_scheme` picks S/MIME when the account has a usable certificate of its own for the From address (its key in the keystore) and, when encrypting, every recipient has one; otherwise OpenPGP when Autocrypt allows it; otherwise nothing, with the reason. The choice is stored with the draft and the outbox message (`security_scheme`, migration 0068), and a send never switches scheme or falls back to plaintext: it fails with that scheme's error.
- **Shapes (RFC 8551):** signed only is `multipart/signed` with a detached CMS SignedData (`smime.p7s`); encrypted is `application/pkcs7-mime` (`smime.p7m`), signed inside first when both are asked (sign-then-encrypt). The Subject and the other outer headers aren't encrypted, as with OpenPGP; a draft's server copy moves the Subject inside.
- **Signing:** SHA-256 with RSA (PKCS #1 v1.5), ECDSA P-256 with SHA-256, or ECDSA P-384 with SHA-384, by the keystore through `SmimeKeyOps::sign`, which gets the digest only. The signed attributes are contentType, messageDigest, signingTime, SMIMECapabilities and ESS signingCertificateV2, encoded once. Only the From address's own certificate signs, never the account's under an identity alias.
- **Encrypting:** to RSA certificates of 2048 bits or more only; an EC or weak certificate counts as missing. AES-256-GCM (AuthEnvelopedData) only when every recipient's certificate advertises it, else AES-256-CBC. Each recipient's key transport is RSAES-OAEP with SHA-256 when its certificate advertises it, else PKCS #1 v1.5; the sender's own copy is always PKCS #1 v1.5, which every Android keystore decrypts. Each Bcc recipient gets a copy of their own, encrypted to them and the sender only. At most 100 recipients (`MAX_SEND_RECIPIENTS`).
- **Not yet:** intermediate certificates aren't sent with a signature (the store keeps leaf certificates only); the app wiring is #668's part B.
- **Drafts, replies, Undo and Edit (#2433, #2443):** an S/MIME message is opened with the S/MIME keys only (`smime::open::open_stored`), chosen by its structure, never with the OpenPGP key wrap, and an OpenPGP one never with S/MIME's. Undo or Edit of a queued encrypted message decrypts the sender's own copy and gives back the draft with its text, its files and S/MIME; a signed one gives back its files without `smime.p7s`. An own encrypted copy in the Drafts folder opens the same way. A reply or forward of an encrypted message quotes its decrypted text (plain text only), a forward carries its decrypted files, never `smime.p7m`, and the reply is S/MIME-encrypted by default. A draft or queued message whose key is unavailable for now (gone from the keystore, or the screen lock needed), or whose content fails to decrypt, is `Locked` and stays as it is; one that can't be decrypted here at all (encrypted to someone else, or a CMS that doesn't parse) opens as before, its `smime.p7m` attached, and a reply quotes nothing. Whether a message is encrypted is decided by its CMS content type, not the `smime-type` label: compressed-data or an untyped opaque signature is never treated as encrypted. A clear-signed (`multipart/signed`) message is replied to and forwarded as it is stored, its files read from the stored body when sent; files come back without `smime.p7s`, after AES-GCM too.
