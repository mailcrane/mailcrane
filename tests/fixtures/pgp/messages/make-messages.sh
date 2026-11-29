#!/usr/bin/env bash
# Makes the OpenPGP message fixtures in this folder with GnuPG (#526), from the
# committed test keys one folder up (alice), so the keys don't change.
#
# Every message is synthetic test data with example.org identities (RFC 2606).
# Run from this folder:
#
#   bash make-messages.sh
#
# It uses a fresh, temporary GNUPGHOME, so it never touches your own keyring.
# The "stranger" key it makes for the unknown-key cases is thrown away.
set -euo pipefail

export GNUPGHOME
GNUPGHOME="$(mktemp -d)"
trap 'gpgconf --kill all >/dev/null 2>&1 || true; rm -rf "$GNUPGHOME"' EXIT

g() { gpg --batch --yes --quiet --utf8-strings --pinentry-mode loopback --trust-model always "$@"; }

g --passphrase '' --import ../alice.sec.asc
g --passphrase '' --quick-gen-key 'Stranger Example <stranger@example.org>' ed25519 default never
g --passphrase '' --quick-add-key "$(gpg --batch --with-colons --list-keys stranger@example.org | awk -F: '$1=="fpr"{print $10; exit}')" cv25519 encr never

# The inner MIME entity of a PGP/MIME message (RFC 3156 §4), CRLF line ends.
printf 'Content-Type: text/plain; charset=utf-8\r\n\r\nHello Alice, this is a secret example.\r\n' > entity.txt

# Encrypted to alice (default compression).
g --armor --recipient alice@example.org --output encrypted-alice.asc --encrypt entity.txt
# Encrypted to a key we don't hold.
g --armor --recipient stranger@example.org --output encrypted-stranger.asc --encrypt entity.txt
# Signed by alice and encrypted to alice; signed by the stranger and encrypted to alice.
g --passphrase '' --armor --local-user alice@example.org --recipient alice@example.org --output signed-encrypted-alice.asc --sign --encrypt entity.txt
g --passphrase '' --armor --local-user stranger@example.org --recipient alice@example.org --output signed-encrypted-stranger.asc --sign --encrypt entity.txt
# Compression: none, ZLIB, and BZip2 (refused: rPGP's bzip2 feature is off, ADR 0010).
g --armor --compress-algo none --recipient alice@example.org --output encrypted-alice-uncompressed.asc --encrypt entity.txt
g --armor --compress-algo zlib --recipient alice@example.org --output encrypted-alice-zlib.asc --encrypt entity.txt
g --armor --compress-algo bzip2 --recipient alice@example.org --output encrypted-alice-bzip2.asc --encrypt entity.txt
# A decompression bomb: 40 MiB of zeros, a few dozen KB compressed.
head -c 41943040 /dev/zero > zeros.bin
g --armor --compress-algo zlib --compress-level 9 --recipient alice@example.org --output encrypted-alice-bomb.asc --encrypt zeros.bin
rm zeros.bin

# Detached signatures over the entity (RFC 3156 §5), by alice and by the stranger.
g --passphrase '' --armor --local-user alice@example.org --output entity-alice.sig.asc --detach-sign entity.txt
g --passphrase '' --armor --local-user stranger@example.org --output entity-stranger.sig.asc --detach-sign entity.txt

# Inline PGP: a cleartext-signed text by alice, and an armored message in a text/plain body.
printf 'Hello, this text is signed inline.\nSecond line.\n' > inline.txt
g --passphrase '' --local-user alice@example.org --output inline-signed-alice.asc --clearsign inline.txt
rm inline.txt

gpg --version | head -1 > gpg-version.txt
