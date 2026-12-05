#!/usr/bin/env bash
# Makes the password-only OpenPGP message fixtures in messages/ with GnuPG
# (#1429), from the committed alice key, without re-running make-fixtures.sh or
# messages/make-messages.sh (that would rewrite every fixture).
#
# Every message is synthetic test data with example.org identities (RFC 2606).
# Run from this folder:
#
#   bash make-passphrase.sh
#
# It uses a fresh, temporary GNUPGHOME, so it never touches your own keyring.
#
# The test oracle is GnuPG's own view of the files (`gpg --list-packets`),
# recorded here, so the expected result doesn't come from the code under test:
#
#   gpg --batch --pinentry-mode loopback --list-only --list-packets messages/symmetric-only.asc
#     :symkey enc packet: version 4, cipher 9, aead 0, s2k 3, hash 10
#     :encrypted data packet: (mdc_method: 2)
#   no ":pubkey enc packet:": password only.
#
#   gpg --batch --pinentry-mode loopback --list-only --list-packets messages/symmetric-and-alice.asc
#     :pubkey enc packet: version 3, algo 18, keyid 34431318B89C8E5A
#     :symkey enc packet: version 4, cipher 9, aead 0, s2k 3, hash 10, seskey 256 bits
#     :encrypted data packet: (mdc_method: 2)
#   a key packet for alice's encryption subkey: her keys are tried.
#
# (`--list-only` keeps gpg from trying to decrypt, so it never asks for a passphrase.)
set -euo pipefail

export GNUPGHOME
GNUPGHOME="$(mktemp -d)"
trap 'gpgconf --kill all >/dev/null 2>&1 || true; rm -rf "$GNUPGHOME"' EXIT

g() { gpg --batch --yes --quiet --utf8-strings --pinentry-mode loopback --trust-model always "$@"; }

# A made-up test passphrase; it protects nothing real.
PASS="example password only"

g --passphrase '' --import alice.sec.asc
printf 'Content-Type: text/plain; charset=utf-8\r\n\r\nHello, this is protected with a password only.\r\n' > entity.txt
# Encrypted to a password only (RFC 9580 §5.3 packet, no §5.1 packet).
g --passphrase "$PASS" --armor --output messages/symmetric-only.asc --symmetric entity.txt
# Encrypted to a password and to alice.
g --passphrase "$PASS" --armor --recipient alice@example.org --output messages/symmetric-and-alice.asc --symmetric --encrypt entity.txt
rm entity.txt
