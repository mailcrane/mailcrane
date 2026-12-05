#!/usr/bin/env bash
# Makes encrypted-html-view.eml (#1514): an encrypted HTML message with three
# cid: images and one attachment, all inside the encryption, as one message
# view reads it (the body, each image, the attachment saved). From the
# committed alice key, without re-running make-mime.sh (that would rewrite
# every fixture).
#
# Every message is synthetic test data with example.org identities (RFC 2606).
# Its cleartext entity is committed next to it as encrypted-html-view.inner.eml,
# the test oracle, and holds a unique canary-<hex> token. Run from this folder:
#
#   bash make-view.sh
#
# It uses a fresh, temporary GNUPGHOME, so it never touches your own keyring.
set -euo pipefail

export GNUPGHOME
GNUPGHOME="$(mktemp -d)"
WORK="$(mktemp -d)"
trap 'gpgconf --kill all >/dev/null 2>&1 || true; rm -rf "$GNUPGHOME" "$WORK"' EXIT

g() { gpg --batch --yes --quiet --utf8-strings --pinentry-mode loopback --trust-model always "$@"; }

g --passphrase '' --import alice.sec.asc
ALICE="$(gpg --batch --with-colons --list-secret-keys alice@example.org | awk -F: '$1=="fpr"{print $10; exit}')"

# CRLF line ends, as MIME is sent (RFC 5322 §2.1).
crlf() { sed 's/$/\r/'; }

PNG='iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg=='
{
	printf 'Content-Type: multipart/mixed; boundary="mix-b1"\n\n'
	printf -- '--mix-b1\nContent-Type: multipart/related; boundary="rel-b1"\n\n'
	printf -- '--rel-b1\nContent-Type: text/html; charset=utf-8\n\n'
	printf '<p>canary-5e2b9d71c04a8f36 <img src="cid:one@example.org"> <img src="cid:two@example.org"> <img src="cid:three@example.org"></p>\n'
	for id in one two three; do
		printf -- '--rel-b1\nContent-Type: image/png\nContent-ID: <%s@example.org>\nContent-Transfer-Encoding: base64\n\n%s\n' "$id" "$PNG"
	done
	printf -- '--rel-b1--\n'
	printf -- '--mix-b1\nContent-Type: text/plain; charset=utf-8; name="notes.txt"\nContent-Disposition: attachment; filename="notes.txt"\n\n'
	printf 'Notes for the example meeting.\n'
	printf -- '--mix-b1--\n'
} | crlf > encrypted-html-view.inner.eml

g --armor --recipient "$ALICE" --output "$WORK/ct.asc" --encrypt encrypted-html-view.inner.eml
{
	printf 'From: Alice Example <alice@example.org>\nTo: Bob Example <bob@example.org>\n'
	printf 'Date: Sat, 05 Dec 2026 12:00:00 +0000\nMIME-Version: 1.0\n'
	printf 'Subject: Encrypted HTML with three images\nMessage-ID: <encrypted-html-view@example.org>\n'
	printf 'Content-Type: multipart/encrypted; protocol="application/pgp-encrypted";\n boundary="enc-b1"\n\n'
	printf 'This is an OpenPGP/MIME encrypted message (RFC 3156).\n'
	printf -- '--enc-b1\nContent-Type: application/pgp-encrypted\nContent-Description: PGP/MIME version identification\n\nVersion: 1\n\n'
	printf -- '--enc-b1\nContent-Type: application/octet-stream; name="encrypted.asc"\nContent-Disposition: inline; filename="encrypted.asc"\n\n'
	tr -d '\r' < "$WORK/ct.asc"
	printf -- '\n--enc-b1--\n'
} | crlf > encrypted-html-view.eml
