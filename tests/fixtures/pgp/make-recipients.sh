#!/usr/bin/env bash
# Makes the fixtures for "unwrap only the keys a message names" (#1433) in
# messages/ with GnuPG, from the committed alice key, without re-running
# make-fixtures.sh or messages/make-messages.sh (that would rewrite every fixture).
#
# Every key and message is synthetic test data with example.org identities
# (RFC 2606). Run from this folder:
#
#   bash make-recipients.sh
#
# It uses a fresh, temporary GNUPGHOME, so it never touches your own keyring.
#
# heidi and ivan are new test keys (the committed bob key is RSA sign-and-certify
# only, so nothing can be encrypted to it):
#   heidi: Ed25519 primary (sign, certify) + Cv25519 encryption subkey.
#   ivan:  made on 1 Jan 2020; Ed25519 primary (sign, certify) that never
#          expires + a Cv25519 encryption subkey that expired a day later. The
#          message to ivan was encrypted while that subkey was still valid.
#   judy:  public only; made on 1 Jan 2020 (so the revocation is clearly newer
#          than the binding); Ed25519 primary (sign, certify) + a Cv25519 encryption
#          subkey that she revoked.
#
# The test oracle is GnuPG's own view, recorded below, so the expected matches
# don't come from the code under test.
#
# gpg --with-subkey-fingerprints --keyid-format long --list-options show-unusable-subkeys --list-keys
#   alice  pub ed25519/0392472B7828E123 [SC] 7C6021C9856002955781935A0392472B7828E123
#          sub cv25519/34431318B89C8E5A [E]  3BB4B38479300C3C640AD22D34431318B89C8E5A
#   heidi  pub ed25519/B49F7B37D9B9AD8D [SC] 935AA7E6F365E1040CF95534B49F7B37D9B9AD8D
#          sub cv25519/8D0E1A129E543D9C [E]  752D73180918EF3AF02A37E68D0E1A129E543D9C
#   ivan   pub ed25519/248D85EF7CA6790E [SC] 2C1CAF248C3E6293274ABE07248D85EF7CA6790E
#          sub cv25519/D14CCE83900CD33A [E] [expired: 2020-01-02]
#                                            AB531EAF4077A5EA0F805137D14CCE83900CD33A
#   judy   pub ed25519/2272F7919BECA0A9 [SC] 872F4C883700BBA7EB07D8BC2272F7919BECA0A9
#          sub cv25519/ECED0CC2EBE8DE45 [E] [revoked: 2026-12-05]
#                                            57825CC9E4F852A103FE94A6ECED0CC2EBE8DE45
#
# gpg --batch --pinentry-mode loopback --list-only --list-packets <message>
# (`--list-only` keeps gpg from trying to decrypt, so it never asks for a passphrase):
#   to-alice-subkey.asc         :pubkey enc packet: version 3, algo 18, keyid 34431318B89C8E5A
#   to-alice-anonymous.asc      :pubkey enc packet: version 3, algo 18, keyid 0000000000000000
#   to-alice-and-heidi.asc      :pubkey enc packet: version 3, algo 18, keyid 34431318B89C8E5A
#                               :pubkey enc packet: version 3, algo 18, keyid 8D0E1A129E543D9C
#   to-ivan-expired-subkey.asc  :pubkey enc packet: version 3, algo 18, keyid D14CCE83900CD33A
set -euo pipefail

export GNUPGHOME
GNUPGHOME="$(mktemp -d)"
trap 'gpgconf --kill all >/dev/null 2>&1 || true; rm -rf "$GNUPGHOME"' EXIT

g() { gpg --batch --yes --quiet --utf8-strings --pinentry-mode loopback --trust-model always "$@"; }
fpr() { gpg --batch --with-colons --list-keys "$1" | awk -F: '$1=="fpr"{print $10; exit}'; }

g --passphrase '' --import alice.sec.asc
ALICE_SUB=34431318B89C8E5A

g --passphrase '' --quick-gen-key 'Heidi Example <heidi@example.org>' ed25519 sign,cert never
g --passphrase '' --quick-add-key "$(fpr heidi@example.org)" cv25519 encr never
g --passphrase '' --armor --export-secret-keys heidi@example.org > messages/heidi.sec.asc

g --faked-system-time 20200101T000000 --passphrase '' --quick-gen-key 'Ivan Example <ivan@example.org>' ed25519 sign,cert never
g --faked-system-time 20200101T000000 --passphrase '' --quick-add-key "$(fpr ivan@example.org)" cv25519 encr 1d
g --passphrase '' --armor --export-secret-keys ivan@example.org > messages/ivan-expired-subkey.sec.asc

g --faked-system-time 20200101T000000 --passphrase '' --quick-gen-key 'Judy Example <judy@example.org>' ed25519 sign,cert never
JUDY="$(fpr judy@example.org)"
g --faked-system-time 20200101T000000 --passphrase '' --quick-add-key "$JUDY" cv25519 encr never
printf 'key 1\nrevkey\ny\n0\n\ny\nsave\n' | gpg --batch --yes --pinentry-mode loopback --passphrase '' --command-fd 0 --edit-key "$JUDY" >/dev/null
g --armor --export judy@example.org > messages/judy-revoked-subkey.pub.asc

printf 'Content-Type: text/plain; charset=utf-8\r\n\r\nHello, this is a secret example.\r\n' > entity.txt
# To alice's encryption subkey, named explicitly.
g --armor --recipient "$ALICE_SUB!" --output messages/to-alice-subkey.asc --encrypt entity.txt
# To alice, with the recipient key id left out (an anonymous, wildcard recipient).
g --armor --throw-keyids --recipient alice@example.org --output messages/to-alice-anonymous.asc --encrypt entity.txt
# To alice and heidi.
g --armor --recipient alice@example.org --recipient heidi@example.org --output messages/to-alice-and-heidi.asc --encrypt entity.txt
# To ivan's encryption subkey, on the day it was valid.
g --faked-system-time 20200101T120000 --armor --recipient ivan@example.org --output messages/to-ivan-expired-subkey.asc --encrypt entity.txt
rm entity.txt
