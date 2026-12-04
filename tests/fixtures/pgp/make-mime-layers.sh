#!/usr/bin/env bash
# Makes the layered-protection fixtures (#526, open_protected's self-review)
# with GnuPG, from the committed alice key and the fixtures make-mime.sh made,
# without changing any of those. README.md lists each one and what reading it
# must give. Run from this folder, after make-mime.sh if that is run again:
#
#   bash make-mime-layers.sh
#
# Synthetic test data with example.org identities (RFC 2606). It uses a fresh,
# temporary GNUPGHOME. The "trent" key it makes signs once and is thrown away:
# no one has its public key, so its signature is from an unknown key.
set -euo pipefail

export GNUPGHOME
GNUPGHOME="$(mktemp -d)"
WORK="$(mktemp -d)"
# Everything below is relative to this folder, wherever it's run from.
cd "$(dirname "$0")"
# Set before anything runs: the .entity files below are removed even if a step fails.
trap 'gpgconf --kill all >/dev/null 2>&1 || true; rm -rf "$GNUPGHOME" "$WORK" encrypted.entity signed.entity' EXIT

PY="$(python3 -c "" >/dev/null 2>&1 && echo python3 || echo python)"
g() { gpg --batch --yes --quiet --utf8-strings --pinentry-mode loopback --trust-model always "$@"; }

g --passphrase '' --import alice.sec.asc
ALICE="$(gpg --batch --with-colons --list-secret-keys alice@example.org | awk -F: '$1=="fpr"{print $10; exit}')"
g --passphrase '' --quick-gen-key 'Trent Example <trent@example.org>' ed25519 sign never
TRENT="$(gpg --batch --with-colons --list-keys trent@example.org | awk -F: '$1=="fpr"{print $10; exit}')"

crlf() { sed 's/$/\r/'; }
HDR='From: Alice Example <alice@example.org>
To: Bob Example <bob@example.org>
Date: Thu, 03 Dec 2026 12:00:00 +0000
MIME-Version: 1.0'

# mime_encrypted OUT INNER SUBJECT [GPG OPTIONS]: as in make-mime.sh.
mime_encrypted() {
	local out=$1 inner=$2 subject=$3
	shift 3
	g --armor --recipient "$ALICE" "$@" --output "$WORK/ct.asc" --encrypt "$inner"
	{
		printf '%s\nSubject: %s\nMessage-ID: <%s@example.org>\n' "$HDR" "$subject" "${out%.eml}"
		printf 'Content-Type: multipart/encrypted; protocol="application/pgp-encrypted"; boundary="enc-b1"\n\n'
		printf -- '--enc-b1\nContent-Type: application/pgp-encrypted\n\nVersion: 1\n\n'
		printf -- '--enc-b1\nContent-Type: application/octet-stream\n\n'
		tr -d '\r' < "$WORK/ct.asc"
		printf -- '\n--enc-b1--\n'
	} | crlf > "$out"
}

# The body of a fixture from its Content-Type on: the entity a message holds.
"$PY" - <<'EOF'
for name in ("encrypted", "signed"):
    data = open(name + ".eml", "rb").read()
    head, body = data.split(b"\r\n\r\n", 1)
    lines = head.split(b"\r\n")
    at = next(i for i, l in enumerate(lines) if l.startswith(b"Content-Type:"))
    open(name + ".entity", "wb").write(b"\r\n".join(lines[at:]) + b"\r\n\r\n" + body)
EOF

# Someone's old, unsigned ciphertext (encrypted.eml's), wrapped in a new
# message that alice signs and encrypts: the plaintext inside must not show as
# signed by alice.
cp encrypted.entity encrypted-in-signed-encrypted.inner.eml
mime_encrypted encrypted-in-signed-encrypted.eml encrypted-in-signed-encrypted.inner.eml 'Old ciphertext, signed and encrypted' --passphrase '' --local-user "$ALICE" --sign

# Encrypted, not signed: alice's signed part beside an HTML part. Nothing
# vouches for the HTML, so the signed part mustn't vouch for the whole.
{
	printf 'Content-Type: multipart/mixed; boundary="mix-b1"\r\n\r\n'
	printf -- '--mix-b1\r\n'
	cat signed.entity
	printf -- '--mix-b1\r\nContent-Type: text/html\r\n\r\n<p>canary-3e7b90d14a6f2c58 not signed by alice</p>\r\n--mix-b1--\r\n'
} > partial-signed-in-encrypted.inner.eml
mime_encrypted partial-signed-in-encrypted.eml partial-signed-in-encrypted.inner.eml 'Signed part beside an unsigned one, encrypted'

# Signed and encrypted by alice (§6.2) around a multipart/signed by trent,
# whose key no one has: alice's signature on the whole stands.
printf 'Content-Type: text/plain; charset=utf-8\r\n\r\ncanary-b5c2e8019d7a4f63, signed by trent inside.' > "$WORK/t.txt"
g --passphrase '' --armor --local-user "$TRENT" --digest-algo SHA256 --output "$WORK/t.sig" --detach-sign "$WORK/t.txt"
{
	printf 'Content-Type: multipart/signed; micalg=pgp-sha256; protocol="application/pgp-signature"; boundary="sig-b1"\r\n\r\n'
	printf -- '--sig-b1\r\n'
	cat "$WORK/t.txt"
	printf -- '\r\n--sig-b1\r\nContent-Type: application/pgp-signature\r\n\r\n'
	tr -d '\r' < "$WORK/t.sig" | crlf
	printf -- '--sig-b1--\r\n'
} > combined-around-unknown-signed.inner.eml
mime_encrypted combined-around-unknown-signed.eml combined-around-unknown-signed.inner.eml 'Combined around an unknown signature' --passphrase '' --local-user "$ALICE" --sign

# `gpg --sign --armor` (not --clearsign): a PGP MESSAGE block that is only
# signed, inline in text/plain.
printf 'Signed, not encrypted, by Alice.\n' > "$WORK/so.txt"
g --passphrase '' --armor --local-user "$ALICE" --output "$WORK/so.asc" --sign "$WORK/so.txt"
{
	printf '%s\nSubject: Inline signed-only message\nMessage-ID: <inline-signed-only@example.org>\n' "$HDR"
	printf 'Content-Type: text/plain; charset=utf-8\n\n'
	tr -d '\r' < "$WORK/so.asc"
} | crlf > inline-signed-only.eml
