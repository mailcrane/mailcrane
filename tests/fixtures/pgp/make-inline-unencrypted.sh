#!/usr/bin/env bash
# Makes the inline PGP MESSAGE block that's neither encrypted nor signed
# (`gpg --store --armor`, #1428): messages/stored.asc, the literal text it holds
# in messages/stored.txt, and inline-stored-only.eml with the block as its whole
# text/plain body. It doesn't re-run make-fixtures.sh or messages/make-messages.sh
# (that would rewrite every fixture). The signed case is the existing
# inline-signed-only.eml (alice, `gpg --sign --armor`), kept as it is.
#
# Every message is synthetic test data with example.org identities (RFC 2606).
# Run from this folder:
#
#   bash make-inline-unencrypted.sh
#
# It uses a fresh, temporary GNUPGHOME, so it never touches your own keyring,
# and no key: nothing is signed or encrypted.
#
# The test oracle is messages/stored.txt, the bytes given to gpg, and GnuPG's
# own view of the block, recorded here, so the expected result doesn't come
# from the code under test:
#
#   gpg --batch --list-packets messages/stored.asc
#     :compressed packet: algo=1
#     :literal data packet:
#       mode b (62), created ..., name="stored.txt",
#       raw data: 62 bytes
#   a literal packet in ZIP (GnuPG compresses `--store` too): no :pubkey enc:,
#   :symkey enc:, :onepass_sig: or :signature packet:.
#
#   gpg --batch --list-packets on inline-signed-only.eml's block
#     :compressed packet: algo=1
#     :onepass_sig packet: keyid 0392472B7828E123
#     :literal data packet:
#       raw data: 33 bytes
#     :signature packet: algo 22, keyid 0392472B7828E123
#   alice's one-pass signature (RFC 9580 §10.3) over a literal, in ZIP. The
#   literal is "Signed, not encrypted, by Alice.\n" (`gpg --decrypt` prints it).
set -euo pipefail

export GNUPGHOME
GNUPGHOME="$(mktemp -d)"
trap 'gpgconf --kill all >/dev/null 2>&1 || true; rm -rf "$GNUPGHOME"' EXIT

g() { gpg --batch --yes --quiet --utf8-strings --pinentry-mode loopback "$@"; }

printf 'Hello, this block is only stored: not encrypted, not signed.\r\n' > messages/stored.txt
(cd messages && g --armor --output stored.asc --store stored.txt)

{
  printf 'From: Alice Example <alice@example.org>\r\n'
  printf 'To: Bob Example <bob@example.org>\r\n'
  printf 'Date: Sat, 05 Dec 2026 12:00:00 +0000\r\n'
  printf 'MIME-Version: 1.0\r\n'
  printf 'Subject: Inline stored-only message\r\n'
  printf 'Message-ID: <inline-stored-only@example.org>\r\n'
  printf 'Content-Type: text/plain; charset=utf-8\r\n'
  printf '\r\n'
  sed 's/\r$//; s/$/\r/' messages/stored.asc
} > inline-stored-only.eml
