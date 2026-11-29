#!/usr/bin/env bash
# Makes the OpenPGP test keys in this folder with GnuPG (#525).
#
# Every key here is a throwaway test key with an example.org identity
# (RFC 2606). None protects anything real. Run from this folder:
#
#   bash make-fixtures.sh
#
# It uses a fresh, temporary GNUPGHOME, so it never touches your own keyring.
# Fingerprints change on every run (keys are random); README.md lists the ones
# committed, and the tests read them from fingerprints.txt.
set -euo pipefail

export GNUPGHOME
GNUPGHOME="$(mktemp -d)"
trap 'gpgconf --kill all >/dev/null 2>&1 || true; rm -rf "$GNUPGHOME"' EXIT

# --utf8-strings: the user ids below are UTF-8; without it GnuPG on Windows reads them in
# the console code page and stores them encoded twice.
g() { gpg --batch --yes --quiet --utf8-strings --pinentry-mode loopback "$@"; }
fpr() { gpg --batch --with-colons --list-keys "$1" | awk -F: '$1=="fpr"{print $10; exit}'; }

# A fixed passphrase for the protected fixture; it's test data, not a secret.
PASS="correct horse example"

# 1. Ed25519 primary (sign, certify) + Cv25519 encryption subkey, no passphrase.
g --passphrase '' --quick-gen-key 'Alice Example <alice@example.org>' ed25519 sign,cert never
ALICE=$(fpr alice@example.org)
g --passphrase '' --quick-add-key "$ALICE" cv25519 encr never
g --armor --export "$ALICE" > alice.pub.asc
g --export "$ALICE" > alice.pub.gpg
g --passphrase '' --armor --export-secret-keys "$ALICE" > alice.sec.asc
# GnuPG's --export-secret-subkeys stubs the primary secret with gnu-dummy S2K.
g --passphrase '' --armor --export-secret-subkeys "$ALICE" > alice.sec-subkeys-only.asc

# 2. RSA-3072, secret key protected with a passphrase (iterated+salted S2K).
g --passphrase "$PASS" --quick-gen-key 'Bob Example <bob@example.org>' rsa3072 default never
BOB=$(fpr bob@example.org)
g --armor --export "$BOB" > bob-rsa.pub.asc
g --passphrase "$PASS" --armor --export-secret-keys "$BOB" > bob-rsa.sec-protected.asc

# 3. A signing-only key: no encryption-capable subkey.
g --passphrase '' --quick-gen-key 'Carol Example <carol@example.org>' ed25519 sign,cert never
CAROL=$(fpr carol@example.org)
g --armor --export "$CAROL" > carol-sign-only.pub.asc

# 4. An expired key: made in 2020 with a one-day expiry.
g --faked-system-time 20200101T000000 --passphrase '' --quick-gen-key 'Dave Example <dave@example.org>' ed25519 default 1d
DAVE=$(fpr dave@example.org)
g --armor --export "$DAVE" > dave-expired.pub.asc

# 5. A revoked key: GnuPG writes a revocation certificate for every new key;
#    importing it (with its guard colon removed) revokes the key.
g --passphrase '' --quick-gen-key 'Erin Example <erin@example.org>' ed25519 default never
ERIN=$(fpr erin@example.org)
sed 's/^:-----BEGIN/-----BEGIN/' "$GNUPGHOME/openpgp-revocs.d/$ERIN.rev" > erin.rev
g --import erin.rev
rm erin.rev
g --armor --export "$ERIN" > erin-revoked.pub.asc

# 6. Unicode and a long user id (they're data and must survive byte-exact).
LONG=$(printf 'Long%.0s' $(seq 1 150))
g --passphrase '' --quick-gen-key "Zoë Exämple ✉ <zoe@example.org>" ed25519 default never
ZOE=$(fpr zoe@example.org)
g --passphrase '' --quick-add-uid "$ZOE" "$LONG Example <long@example.org>"
g --armor --export "$ZOE" > zoe-unicode.pub.asc

# 7. A keyring: two public keys in one armor block.
g --armor --export "$ALICE" "$CAROL" > keyring-two.pub.asc

# 8. A key that doesn't expire whose only encryption subkey has (#824
#    review): both made in 2020, the subkey with a one-day expiry.
g --faked-system-time 20200101T000000 --passphrase '' --quick-gen-key 'Frank Example <frank@example.org>' ed25519 sign,cert never
FRANK=$(fpr frank@example.org)
g --faked-system-time 20200101T000000 --passphrase '' --quick-add-key "$FRANK" cv25519 encr 1d
g --armor --export "$FRANK" > frank-expired-subkey.pub.asc

{
  echo "alice $ALICE"
  echo "bob $BOB"
  echo "carol $CAROL"
  echo "dave $DAVE"
  echo "erin $ERIN"
  echo "zoe $ZOE"
  echo "frank $FRANK"
} > fingerprints.txt

gpg --version | head -1 > gpg-version.txt
