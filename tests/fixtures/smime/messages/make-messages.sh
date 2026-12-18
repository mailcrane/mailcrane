#!/usr/bin/env bash
# Regenerates the S/MIME message fixtures (#667) with OpenSSL 3.5 or later (see
# ../openssl-version.txt). Every identity is synthetic: example.org only, test keys made here,
# nothing real. Keys are random, so a rerun changes every file: commit the whole set together.
# The README lists what each file is and what it must open as.
set -euo pipefail
# Git Bash on Windows would otherwise rewrite "/O=..." subjects into paths.
export MSYS_NO_PATHCONV=1
export FIXTURE_EMAIL=unused@example.org
cd "$(dirname "$0")"
OPENSSL=${OPENSSL:-openssl}
PASS=fixture-password
NB=20260101000000Z
NA=20360101000000Z

rm -f ./*.der ./*.p12 ./*.pem ./*.eml ./*.expected
mkdir -p keys

"$OPENSSL" req -x509 -newkey rsa:2048 -nodes -keyout keys/ca.key -out ca.pem \
  -subj "/O=Example Org/CN=Example Message CA" -set_serial 1 -not_before $NB -not_after $NA \
  -addext "basicConstraints=critical,CA:TRUE" -addext "keyUsage=critical,keyCertSign,cRLSign"

# cert NAME SERIAL EMAIL SECTION KEYFILE [-- extra x509 args]: a certificate for keys/KEYFILE.key.
cert() {
  local name=$1 serial=$2 email=$3 section=$4 key=$5; shift 5
  [ $# -gt 0 ] && shift
  FIXTURE_EMAIL=$email "$OPENSSL" req -new -key "keys/$key.key" -subj "/CN=${name%-reissued}" \
    -out "keys/$name.csr"
  FIXTURE_EMAIL=$email "$OPENSSL" x509 -req -in "keys/$name.csr" -CA ca.pem -CAkey keys/ca.key \
    -set_serial "$serial" -extfile ext.cnf -extensions "$section" "$@" -out "$name.pem"
  rm "keys/$name.csr"
}
rsa_key() { "$OPENSSL" genpkey -algorithm RSA -pkeyopt rsa_keygen_bits:2048 -out "keys/$1.key"; }

rsa_key alice
rsa_key bob
rsa_key dave
"$OPENSSL" genpkey -algorithm EC -pkeyopt ec_paramgen_curve:P-256 -out keys/carol.key
# The user: alice. Senders: bob (RSA), carol (P-256). dave: someone else.
cert alice 0x0A11CE alice@example.org mail alice -- -not_before $NB -not_after $NA
# alice's key under a second certificate, the same but for its serial (the ESS test).
cert alice-reissued 0x0A11CF alice@example.org mail alice -- -not_before $NB -not_after $NA
cert bob 0x0B0B01 bob@example.org mail bob -- -not_before $NB -not_after $NA
cert bob-expired 0x0B0B02 bob@example.org mail bob -- -not_before 20200101000000Z \
  -not_after 20210101000000Z
cert bob-server-auth 0x0B0B03 bob@example.org server_auth bob -- -not_before $NB -not_after $NA
cert carol 0x0CA201 carol@example.org ec_mail carol -- -not_before $NB -not_after $NA
cert dave 0x0DA4E3 dave@example.org mail dave -- -not_before $NB -not_after $NA
"$OPENSSL" req -x509 -key keys/bob.key -subj "/CN=bob-self-signed" -set_serial 0x0B0B04 \
  -not_before $NB -not_after $NA -addext "subjectAltName=email:bob@example.org" \
  -addext "keyUsage=critical,digitalSignature,keyEncipherment" \
  -addext "extendedKeyUsage=emailProtection" -out bob-self-signed.pem

# The PEM copies stay in keys/ (deleted at the end): native Windows OpenSSL can't read <(...).
for c in ca alice alice-reissued bob bob-expired bob-server-auth bob-self-signed carol dave; do
  "$OPENSSL" x509 -in "$c.pem" -outform DER -out "$c.der"
  mv "$c.pem" "keys/$c.pem"
done
p12() { "$OPENSSL" pkcs12 -export -inkey "keys/$1.key" -in "keys/$1.pem" -name "$1" \
  -passout pass:$PASS -out "$1.p12"; }
p12 alice
p12 carol

printf 'Content-Type: text/plain; charset=utf-8\r\n\r\nHello from the example.org S/MIME message fixtures.\r\n' \
  > keys/body.txt
printf 'Content-Type: text/html; charset=utf-8\r\n\r\n<p>Hello <b>from</b> the example.org S/MIME fixtures.</p>\r\n' \
  > keys/body.html
# OpenSSL for Windows writes S/MIME output in text mode, so every CRLF it means comes out as
# CR CR LF. crlf FILE... puts them back; on other systems it changes nothing.
# Perl, not sed: sed for Windows drops every CR it reads.
crlf() { perl -pi -e 's/\r\r\n/\r\n/g' "$@"; }
# sign OUT SIGNER FROM [openssl cms args]: a detached multipart/signed message.
sign() {
  local out=$1 signer=$2 from=$3; shift 3
  "$OPENSSL" cms -sign -in keys/body.txt -signer "keys/$signer.pem" -inkey "keys/${signer%%-*}.key" \
    -from "$from" -to alice@example.org -subject "Fixture $out" "$@" -out "$out.eml"
}
sign signed-trusted bob bob@example.org -md sha256
sign signed-other-address bob erin@example.org -md sha256
sign signed-self-signed bob-self-signed bob@example.org -md sha256
sign signed-expired bob-expired bob@example.org -md sha256
sign signed-server-auth bob-server-auth bob@example.org -md sha256
sign signed-sha1 bob bob@example.org -md sha1
sign signed-md5 bob bob@example.org -md md5 || rm -f signed-md5.eml
sign signed-pss bob bob@example.org -md sha256 -keyopt rsa_padding_mode:pss
sign signed-ecdsa carol carol@example.org -md sha256
sign signed-opaque-stream bob bob@example.org -md sha256 -nodetach -stream
sign signed-cades bob bob@example.org -md sha256 -cades
sign signed-no-attributes bob bob@example.org -md sha256 -noattr
sign signed-with-chain bob bob@example.org -md sha256 -certfile keys/ca.pem
# The body changed after signing (spec status table): "Hello" becomes "Jello".
perl -pe 's/^Hello from the example.org/Jello from the example.org/' signed-trusted.eml \
  > signed-tampered.eml
# The ESS test signs with alice's key, which alice-reissued shares.
"$OPENSSL" cms -sign -in keys/body.txt -signer keys/alice.pem -inkey keys/alice.key -md sha256 \
  -cades -nodetach -outform DER -out signed-cades-alice.der

# The inner entity bob signs before encrypting (sign-then-encrypt, RFC 8551 §3.7).
"$OPENSSL" cms -sign -in keys/body.html -signer keys/bob.pem -inkey keys/bob.key -md sha256 \
  -out keys/signed-inner.eml
crlf keys/signed-inner.eml
# The same, opaque-signed and labelled as older clients do: application/x-pkcs7-mime with no
# smime-type, so only the CMS inside says it's signed-data.
"$OPENSSL" cms -sign -in keys/body.html -signer keys/bob.pem -inkey keys/bob.key -md sha256 \
  -nodetach -out keys/untyped-inner.eml
crlf keys/untyped-inner.eml
perl -pi -e 's/application\/pkcs7-mime; smime-type=signed-data;/application\/x-pkcs7-mime;/' \
  keys/untyped-inner.eml
# encrypt OUT INPUT [openssl cms args]: an application/pkcs7-mime message from bob to alice.
encrypt() {
  local out=$1 input=$2; shift 2
  "$OPENSSL" cms -encrypt -in "$input" -from bob@example.org -to alice@example.org \
    -subject "Fixture $out" "$@" -out "$out.eml"
}
encrypt enveloped-cbc keys/body.html -aes256 -recip keys/alice.pem
crlf enveloped-cbc.eml
encrypt enveloped-aes128 keys/body.txt -aes128 -recip keys/alice.pem
encrypt enveloped-ski keys/body.txt -aes256 -keyid -recip keys/alice.pem
encrypt enveloped-oaep keys/body.txt -aes256 -recip keys/alice.pem -keyopt rsa_padding_mode:oaep
encrypt enveloped-oaep-sha256 keys/body.txt -aes256 -recip keys/alice.pem \
  -keyopt rsa_padding_mode:oaep -keyopt rsa_oaep_md:sha256 -keyopt rsa_mgf1_md:sha256
encrypt enveloped-stream keys/body.txt -aes256 -stream -recip keys/alice.pem
encrypt enveloped-two-recipients keys/body.txt -aes256 -recip keys/dave.pem -recip keys/alice.pem
encrypt enveloped-for-dave keys/body.txt -aes256 -recip keys/dave.pem
encrypt enveloped-ec keys/body.txt -aes256 -recip keys/carol.pem
encrypt enveloped-des3 keys/body.txt -des3 -recip keys/alice.pem
encrypt enveloped-signed-inside keys/signed-inner.eml -aes256 -recip keys/alice.pem
encrypt auth-enveloped-gcm-signed-inside keys/signed-inner.eml -aes-256-gcm -recip keys/alice.pem
encrypt auth-enveloped-gcm keys/body.html -aes-128-gcm -recip keys/alice.pem
encrypt enveloped-untyped-signed-inside keys/untyped-inner.eml -aes256 -recip keys/alice.pem
# OpenPGP inside S/MIME: decrypted, then shown as it is, never opened (one scheme per message).
encrypt enveloped-pgp-inside ../../pgp/encrypted.eml -aes256 -recip keys/alice.pem
# Layers inside layers: three open, a fourth is over the limit (core's MAX_LAYERS).
encrypt keys/nested-2 enveloped-cbc.eml -aes256 -recip keys/alice.pem
crlf keys/nested-2.eml
encrypt enveloped-nested-3 keys/nested-2.eml -aes256 -recip keys/alice.pem
crlf enveloped-nested-3.eml
encrypt enveloped-nested-4 enveloped-nested-3.eml -aes256 -recip keys/alice.pem
"$OPENSSL" cms -compress -in keys/body.txt -from bob@example.org -to alice@example.org \
  -subject "Fixture compressed" -out compressed.eml 2>/dev/null || rm -f compressed.eml

# The oracle: OpenSSL's own verdict on each message, not this code's.
for m in signed-*.eml; do
  "$OPENSSL" cms -verify -in "$m" -CAfile keys/ca.pem -purpose smimesign -out keys/verified.txt \
    > "${m%.eml}.expected" 2>&1 || true
  sed -i -e 's/^[0-9A-F]*:error:/error:/' "${m%.eml}.expected"
done
for m in enveloped-*.eml auth-enveloped-*.eml; do
  "$OPENSSL" cms -decrypt -in "$m" -recip keys/alice.pem -inkey keys/alice.key \
    > "${m%.eml}.expected" 2>/dev/null || echo "decrypt failed" > "${m%.eml}.expected"
done
crlf ./*.eml ./*.expected
rm -rf keys
