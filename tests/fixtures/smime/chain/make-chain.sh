#!/usr/bin/env bash
# Regenerates the S/MIME certificate-chain fixtures (#2430) with OpenSSL 3.5 or later (see
# ../openssl-version.txt): a root, two intermediates under it and two leaves, so a signed message
# has intermediates to carry. Every identity is synthetic: example.org only, test keys made here,
# nothing real. Keys are random, so a rerun changes every file: commit the whole set together.
# The README lists what each file is.
set -euo pipefail
# Git Bash on Windows would otherwise rewrite "/O=..." subjects into paths.
export MSYS_NO_PATHCONV=1
# ext.cnf reads it in every section's parse; the leaf calls set it per certificate.
export FIXTURE_EMAIL=unused@example.org
cd "$(dirname "$0")"
OPENSSL=${OPENSSL:-openssl}
PASS=fixture-password
NB=20260101000000Z
NA=20360101000000Z

rm -f ./*.der ./*.p12
mkdir -p keys

# The root: self-signed.
"$OPENSSL" req -x509 -newkey rsa:2048 -nodes -keyout keys/root.key -out keys/root.pem \
  -subj "/O=Example Org/CN=Example Chain Root" -set_serial 1 -not_before $NB -not_after $NA \
  -config ext.cnf -extensions ca

# issue NAME SERIAL SUBJECT SECTION ISSUER KEY [extra x509 args]: a certificate for keys/KEY.key,
# signed by keys/ISSUER.
issue() {
  local name=$1 serial=$2 subject=$3 section=$4 issuer=$5 key=$6; shift 6
  [ -f "keys/$key.key" ] || "$OPENSSL" genpkey -algorithm RSA -pkeyopt rsa_keygen_bits:2048 \
    -out "keys/$key.key"
  "$OPENSSL" req -new -key "keys/$key.key" -subj "$subject" -out "keys/$name.csr"
  "$OPENSSL" x509 -req -in "keys/$name.csr" -CA "keys/$issuer.pem" -CAkey "keys/$issuer.key" \
    -set_serial "$serial" -not_before $NB -not_after $NA -extfile ext.cnf -extensions "$section" \
    "$@" -out "keys/$name.pem"
  rm "keys/$name.csr"
}

issue inter-a 0x1A "/O=Example Org/CN=Example Chain Intermediate A" ca root inter-a
issue inter-b 0x1B "/O=Example Org/CN=Example Chain Intermediate B" ca inter-a inter-b
# inter-a again: the same name and key, expired at the end of 2025 (the overrides come last).
issue inter-a-expired 0x1C "/O=Example Org/CN=Example Chain Intermediate A" ca root inter-a \
  -not_before 20240101000000Z -not_after 20251231235959Z
FIXTURE_EMAIL=mia@example.org issue mia 0x3A "/O=Example Org/CN=Mia Example" leaf inter-a mia
FIXTURE_EMAIL=noel@example.org issue noel 0x4B "/O=Example Org/CN=Noel Example" leaf inter-b noel

for c in root inter-a inter-b inter-a-expired mia noel; do
  "$OPENSSL" x509 -in "keys/$c.pem" -outform DER -out "$c.der"
done

# PKCS #12 (RFC 7292), password $PASS: each leaf's key with its whole chain, root first, so the
# chain is not in path order.
cat keys/root.pem keys/inter-a.pem > keys/mia-chain.pem
"$OPENSSL" pkcs12 -export -inkey keys/mia.key -in keys/mia.pem -certfile keys/mia-chain.pem \
  -name mia -passout pass:$PASS -out mia.p12
cat keys/root.pem keys/inter-a.pem keys/inter-b.pem > keys/noel-chain.pem
"$OPENSSL" pkcs12 -export -inkey keys/noel.key -in keys/noel.pem -certfile keys/noel-chain.pem \
  -name noel -passout pass:$PASS -out noel.p12
rm -rf keys
