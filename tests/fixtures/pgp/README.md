# OpenPGP fixtures

Every file here is synthetic. They use only `example.org`, and contain no real
people, accounts or messages. The keys are test keys made for these tests.
They are shared by the `mailcrane-pgp` and `mailcrane-mime` tests and the
`pgp_key_parse` and `pgp_mime_parse` fuzz targets.

- `*.asc`, `fingerprints.txt`: the keys, from `make-fixtures.sh`.
- `messages/`: bare OpenPGP messages and signatures, from `messages/make-messages.sh`.
  Two later scripts add to it without rewriting the rest:
  - `make-passphrase.sh` (#1429): `symmetric-only.asc`, encrypted only with a
    password, and `symmetric-and-alice.asc`, to a password and to alice.
  - `make-recipients.sh` (#1433): the keys `heidi.sec.asc`,
    `ivan-expired-subkey.sec.asc` (its encryption subkey expired in 2020) and
    `judy-revoked-subkey.pub.asc` (its encryption subkey revoked), and messages
    to alice's subkey (`to-alice-subkey.asc`), to an anonymous recipient
    (`to-alice-anonymous.asc`), to alice and heidi (`to-alice-and-heidi.asc`)
    and to ivan's subkey while it was valid (`to-ivan-expired-subkey.asc`).
    The key ids GnuPG wrote, the tests' oracle, are in its header.
  - `make-inline-unencrypted.sh` (#1428): `stored.asc`, a `gpg --store` block
    that's neither encrypted nor signed, with the text it holds in
    `stored.txt` (the oracle), and `../inline-stored-only.eml`, that block as
    a whole text/plain body.
- `alice-export-locked.sec.asc` and `alice-argon2-costly.sec.asc` (#2030): seeds
  for the `pgp_key_parse` fuzz target, written by the ignored test
  `write_fuzz_seeds` in `mailcrane-pgp`, not by GnuPG. The first is alice's key
  as `export_secret_locked` writes it (locked with `example export passphrase`),
  since an export is parsed again on re-import. The second is alice's key behind
  an Argon2 S2K asking for 2^40 KiB; its encrypted part is junk. It must be
  refused by the unlock-cost check before any key derivation.
  `the_fuzz_seeds_are_what_they_claim` checks both.
- `*.eml`: whole messages in RFC 3156 PGP/MIME or with inline armor, from
  `make-mime.sh` (GnuPG 2.4, see `gpg-version.txt`), and the layered ones
  from `make-mime-layers.sh`, which reuses `make-mime.sh`'s output;
  `encrypted-html-view.eml` from `make-view.sh` (#1514), which adds it without
  rewriting the rest. Each `X.inner.eml` (or
  `.inner.txt`) is what `X.eml` holds encrypted, the test oracle: the
  decrypted bytes must equal it exactly.

Run a script again only to change a fixture: new keys and signatures change
every file it writes. The `.eml` files keep their CRLF line ends
(`.gitattributes` marks `tests/fixtures/**` as `-text`), and `signed-lf.eml`
has LF on purpose.

## What each message gives (#526)

`mailcrane_mime::protected::protection` finds the structure;
`mailcrane-mime/tests/protected.rs` checks every row, and fails if a new
`.eml` has none. Opened with alice's keys (alice's on file, From alice),
`mailcrane_core::pgp::open_protected` gives the status `mailcrane-core/tests/pgp_open.rs` lists for each;
it too fails if a new `.eml` has no row.

| Fixture | Structure found | With alice's keys |
|---|---|---|
| `encrypted.eml` | Encrypted | decrypts to `encrypted.inner.eml` |
| `encrypted-html-cid.eml` | Encrypted | decrypts to an HTML part with a `cid:` image and a remote image (spec tricky input 8) |
| `encrypted-html-view.eml` | Encrypted | decrypts to an HTML part with three `cid:` images and a `notes.txt` attachment (#1514, from `make-view.sh`) |
| `encrypted-other-key.eml` | Encrypted | `NoKey`: encrypted to another key |
| `encrypted-bomb.eml` | Encrypted | `PlaintextTooLarge`: 40 MiB compressed to 56 KB (tricky input 7) |
| `encrypted-no-mdc.eml` | Encrypted | `Integrity`: SED without an MDC, EFAIL's malleable kind |
| `signed-encrypted-combined.eml` | Encrypted | decrypts, signature valid by alice (RFC 3156 §6.2) |
| `signed-then-encrypted.eml` | Encrypted | decrypts to a `multipart/signed`, valid by alice (§6.1) |
| `encrypted-in-mixed-sole.eml` | Encrypted | the only part of a `multipart/mixed`: opened as the message's own |
| `encrypted-in-mixed-efail.eml` | None | encrypted part beside a text part: not opened (decryption oracle, EFAIL) |
| `forwarded-ciphertext.eml` | None | encrypted part inside a forwarded `message/rfc822`: not opened |
| `encrypted-bad-version.eml` | Malformed | `Version: 2` |
| `encrypted-swapped.eml` | Malformed | ciphertext part first |
| `signed.eml` | Signed, whole | valid by alice; `micalg=pgp-sha256` |
| `signed-with-footer.eml` | Signed, partial | valid; a list footer sits beside it (show it apart) |
| `signed-lf.eml` | Signed, whole | valid: LF line ends put back to CRLF (tricky input 1) |
| `signed-trailing-space.eml` | Signed, whole | valid: trailing spaces kept |
| `signed-trailing-space-stripped.eml` | Signed, whole | bad: the trailing spaces were stripped in transit |
| `signed-micalg-mismatch.eml` | Signed, whole | valid: `micalg=pgp-sha1` disagrees and is ignored (tricky input 2) |
| `signed-changed.eml` | Signed, whole | bad: one byte changed |
| `signed-by-impostor.eml` | Signed, whole | unknown key; valid only with `mallory-claims-alice.pub.asc`, a self-made key with alice's address that isn't hers |
| `signed-wrong-protocol.eml` | None | `protocol` isn't `application/pgp-signature`: no status, never valid (tricky input 5) |
| `signed-no-signature.eml` | None | no signature part: no status |
| `inline-encrypted.eml` | Inline encrypted, whole | decrypts to `inline-encrypted.inner.txt` |
| `inline-encrypted-partial.eml` | None | text outside the block: not opened (decryption oracle, like `encrypted-in-mixed-efail.eml`) |
| `inline-encrypted-html-related.eml` | None | `inline-encrypted.eml`'s block in the HTML part of a `multipart/related` beside a `cid:` image the HTML shows: not opened, only a `text/plain` root is (#1726; made by hand from `inline-encrypted.eml`) |
| `inline-signed.eml` | Inline signed, whole | valid; dash-escaped lines |
| `inline-signed-partial.eml` | Inline signed, partial | valid; unsigned text around the block isn't part of it (tricky input 4) |
| `inline-quoted-then-signed.eml` | Inline signed, partial | valid; the quoted encrypted block before it is passed over, not opened |
| `inline-cut-off-then-signed.eml` | Inline signed, partial | valid; a cut-off BEGIN before the block isn't joined to its END |
| `inline-bom-encrypted.eml` | Inline encrypted, whole | a byte-order mark before the block is blank; decrypts to `inline-encrypted.inner.txt` |
| `inline-signed-only.eml` | Inline encrypted, whole | a `PGP MESSAGE` block that's only signed (one-pass, `gpg --sign --armor`): not encrypted; valid by alice; its text shown |
| `inline-stored-only.eml` | Inline encrypted, whole | not encrypted, no signature (`gpg --store --armor`): its text shown, no status |
| `encrypted-in-signed-encrypted.eml` | Encrypted | signed by alice around `encrypted.eml`'s old ciphertext: decrypts to `encrypted.inner.eml`, no signature |
| `partial-signed-in-encrypted.eml` | Encrypted | decrypts to a `multipart/mixed` of alice's signed part and an HTML part: shown whole, no signature |
| `combined-around-unknown-signed.eml` | Encrypted | signed by alice (§6.2) around a `multipart/signed` by an unknown key: valid by alice |
