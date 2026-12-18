#!/usr/bin/env bash
# Regenerates the S/MIME fixtures (#665) with OpenSSL 3.5 or later (see openssl-version.txt).
# Every identity is synthetic: example.org only, test keys made here, nothing real.
# Keys are random, so a rerun changes every file: commit the whole set together.
set -euo pipefail
# Git Bash on Windows would otherwise rewrite "/O=..." subjects into paths.
export MSYS_NO_PATHCONV=1
# ext.cnf reads it in every section's parse; leaf() calls set it per certificate.
export FIXTURE_EMAIL=unused@example.org
cd "$(dirname "$0")"
OPENSSL=${OPENSSL:-openssl}
LEGACY=(-provider legacy -provider default)
PASS=fixture-password
NB=20260101000000Z
NA=20360101000000Z

"$OPENSSL" version > openssl-version.txt
rm -f ./*.der ./*.p12 ./*.expected ./*.pem
mkdir -p keys
printf 'Content-Type: text/plain\r\n\r\nHello from the example.org S/MIME fixtures.\r\n' > msg.txt

# The CA.
"$OPENSSL" req -x509 -newkey rsa:2048 -nodes -keyout keys/ca.key -out ca.pem \
  -subj "/O=Example Org/CN=Example Test CA" -set_serial 1 -not_before $NB -not_after $NA \
  -addext "basicConstraints=critical,CA:TRUE" -addext "keyUsage=critical,keyCertSign,cRLSign"

# leaf NAME SERIAL SUBJECT SECTION NEWKEY... [-- extra x509 args]
leaf() {
  local name=$1 serial=$2 subject=$3 section=$4; shift 4
  local keyargs=() extra=()
  while [ $# -gt 0 ] && [ "$1" != "--" ]; do keyargs+=("$1"); shift; done
  [ $# -gt 0 ] && shift && extra=("$@")
  "$OPENSSL" req -new "${keyargs[@]}" -nodes -keyout "keys/$name.key" -subj "$subject" \
    -out "keys/$name.csr"
  "$OPENSSL" x509 -req -in "keys/$name.csr" -CA ca.pem -CAkey keys/ca.key -set_serial "$serial" \
    -not_before $NB -not_after $NA -extfile ext.cnf -extensions "$section" "${extra[@]}" \
    -out "$name.pem"
  rm "keys/$name.csr"
}

leaf alice 0x0A11CE "/O=Example Org/CN=Alice Example" alice -newkey rsa:2048
leaf carol 0x0CA201 "/CN=Carol Example/emailAddress=carol@example.org" sign_only \
  -newkey ec -pkeyopt ec_paramgen_curve:P-256
leaf dave 0x0DA4E3 "/CN=Dave Example" dave -newkey ec -pkeyopt ec_paramgen_curve:P-384
FIXTURE_EMAIL=erin@example.org leaf erin-weak 0x0E21 "/CN=Erin Weak" plain_san -newkey rsa:1024
FIXTURE_EMAIL=frank@example.org leaf frank-ed25519 0x0F2A "/CN=Frank Ed25519" plain_san -newkey ed25519
FIXTURE_EMAIL=grace@example.org leaf grace-pss 0x06CE "/CN=Grace PSS" plain_san \
  -newkey rsa-pss -pkeyopt rsa_keygen_bits:2048
leaf heidi-no-usage 0x4E1D "/CN=Heidi No Usage" no_usage -newkey rsa:2048
leaf ivan-any-eku 0x1BA4 "/CN=Ivan Any EKU" any_eku -newkey rsa:2048
leaf judy-server-auth 0x7D1 "/CN=Judy Server Auth" server_auth -newkey rsa:2048
FIXTURE_EMAIL=oscar@example.org leaf oscar-9999 0x05CA "/CN=Oscar Far Future" plain_san \
  -newkey rsa:2048 -- -not_after 99991231235959Z

for c in ca alice carol dave erin-weak frank-ed25519 grace-pss heidi-no-usage ivan-any-eku \
  judy-server-auth oscar-9999; do
  "$OPENSSL" x509 -in "$c.pem" -outform DER -out "$c.der"
  "$OPENSSL" x509 -in "$c.pem" -noout -subject -issuer -serial -startdate -enddate \
    -fingerprint -sha256 -nameopt RFC2253 -dateopt iso_8601 \
    -ext subjectAltName,keyUsage,extendedKeyUsage > "$c.expected"
done

# CMS (RFC 5652). DER unless the name says stream (indefinite-length BER).
"$OPENSSL" cms -sign -in msg.txt -signer alice.pem -inkey keys/alice.key -certfile ca.pem \
  -nodetach -outform DER -out cms-signed-opaque.der
"$OPENSSL" cms -sign -in msg.txt -signer alice.pem -inkey keys/alice.key -certfile ca.pem \
  -nodetach -stream -outform DER -out cms-signed-stream.der
"$OPENSSL" cms -sign -in msg.txt -signer alice.pem -inkey keys/alice.key -outform DER \
  -out cms-signed-detached.der
"$OPENSSL" cms -sign -in msg.txt -signer carol.pem -inkey keys/carol.key -outform DER \
  -keyid -out cms-signed-ec-keyid.der
"$OPENSSL" cms -encrypt -in msg.txt -aes256 -recip alice.pem -outform DER -out cms-enveloped.der
"$OPENSSL" cms -encrypt -in msg.txt -aes256 -recip alice.pem -stream -outform DER \
  -out cms-enveloped-stream.der
"$OPENSSL" cms -encrypt -in msg.txt -aes256 -recip alice.pem -keyopt rsa_padding_mode:oaep \
  -outform DER -out cms-enveloped-oaep.der
"$OPENSSL" cms -encrypt -in msg.txt -aes-256-gcm -recip alice.pem -outform DER \
  -out cms-auth-enveloped.der
"$OPENSSL" cms -compress -in msg.txt -outform DER -out cms-compressed.der 2>/dev/null \
  || rm -f cms-compressed.der
for c in cms-*.der; do
  "$OPENSSL" asn1parse -inform DER -in "$c" -i > "${c%.der}.asn1.expected"
done

# PKCS #12 (RFC 7292). The password is $PASS unless the name says otherwise.
p12() {
  local name=$1; shift
  "$OPENSSL" pkcs12 -export -inkey keys/alice.key -in alice.pem -certfile ca.pem -name alice \
    "$@" -out "$name.p12"
}
p12 alice-pbes2-aes -passout pass:$PASS
p12 alice-legacy-rc2-40 "${LEGACY[@]}" -legacy -passout pass:$PASS
p12 alice-3des -certpbe PBE-SHA1-3DES -keypbe PBE-SHA1-3DES -macalg sha1 -passout pass:$PASS
p12 alice-rc2-128 "${LEGACY[@]}" -certpbe PBE-SHA1-RC2-128 -keypbe PBE-SHA1-RC2-128 \
  -passout pass:$PASS
p12 alice-rc4 "${LEGACY[@]}" -certpbe PBE-SHA1-RC4-128 -keypbe PBE-SHA1-RC4-128 \
  -passout pass:$PASS
p12 alice-pbes2-3des -certpbe des-ede3-cbc -keypbe des-ede3-cbc -macalg sha512 -passout pass:$PASS
p12 alice-pbes2-rc2 "${LEGACY[@]}" -certpbe rc2-cbc -keypbe rc2-cbc -macalg sha384 \
  -passout pass:$PASS
p12 alice-empty-password -passout pass:
printf 'p\xc3\xa4ssw\xc3\xb6rd-\xf0\x9f\x94\x92' > keys/emoji-password.txt
p12 alice-emoji-password -passout file:keys/emoji-password.txt
p12 alice-no-mac -nomac -passout pass:$PASS
p12 alice-high-iterations -iter 3000000 -passout pass:$PASS
"$OPENSSL" pkcs12 -export -nokeys -in alice.pem -certfile ca.pem -passout pass:$PASS \
  -out certs-only.p12
"$OPENSSL" pkcs12 -export -nocerts -inkey keys/alice.key -passout pass:$PASS -out key-only.p12
"$OPENSSL" pkcs12 -export -inkey keys/carol.key -in carol.pem -certfile ca.pem -name carol \
  -passout pass:$PASS -out carol-p256.p12
"$OPENSSL" pkcs12 -export -inkey keys/dave.key -in dave.pem -name dave \
  -passout pass:$PASS -out dave-p384.p12
"$OPENSSL" pkcs12 -export -inkey keys/frank-ed25519.key -in frank-ed25519.pem \
  -passout pass:$PASS -out frank-ed25519.p12
cp alice.pem pem-renamed.p12
# A second own certificate for alice@example.org (#2452), with a key of its own and newer
# (notBefore 2026-06-01), so a send has two to choose from. Self-signed: nothing that uses it
# checks its chain.
"$OPENSSL" req -x509 -newkey rsa:2048 -nodes -keyout keys/alice-renewed.key \
  -subj "/CN=Alice Renewed" -set_serial 0x0A11D0 -not_before 20260601000000Z -not_after $NA \
  -config ext.cnf -extensions alice_renewed -out keys/alice-renewed.pem
"$OPENSSL" x509 -in keys/alice-renewed.pem -outform DER -out alice-renewed.der
"$OPENSSL" pkcs12 -export -inkey keys/alice-renewed.key -in keys/alice-renewed.pem \
  -name alice-renewed -passout pass:$PASS -out alice-renewed.p12
for f in alice-pbes2-aes alice-legacy-rc2-40 alice-3des alice-rc2-128 alice-pbes2-3des \
  alice-pbes2-rc2 alice-no-mac carol-p256; do
  "$OPENSSL" pkcs12 "${LEGACY[@]}" -in "$f.p12" -info -nokeys -passin pass:$PASS \
    2>&1 >/dev/null | grep -v '^MAC verified' > "$f.p12.expected" || true
done
rm -rf keys
