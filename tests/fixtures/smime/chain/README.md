# S/MIME certificate-chain fixtures

Every file here is synthetic: `example.org` identities and test keys `make-chain.sh` made, no
real people, accounts or certificates. They give a signer intermediate CAs to carry in a signed
message's `certificates` set (RFC 5652 §5.1, #2430). The tests are in
`core/crates/mailcrane-core/tests/smime_send.rs`.

Regenerate with `make-chain.sh` (OpenSSL 3.5 or later). Keys are random, so a rerun changes every
file: commit the whole set together. The private keys exist only inside the `.p12` files, whose
password is `fixture-password`. All RSA-2048, valid 2026-01-01 to 2036-01-01 unless noted.

- `root.der`: `CN=Example Chain Root,O=Example Org`, self-signed CA.
- `inter-a.der`: `CN=Example Chain Intermediate A`, CA, issued by the root.
- `inter-b.der`: `CN=Example Chain Intermediate B`, CA, issued by intermediate A.
- `inter-a-expired.der`: intermediate A's name and key again, issued by the root, valid
  2024-01-01 to 2025-12-31 23:59:59 (expired).
- `mia.der`, `mia.p12`: `mia@example.org`, issued by intermediate A (a 3-certificate chain).
  The `.p12` holds the leaf and its key, then the root and intermediate A, root first.
- `noel.der`, `noel.p12`: `noel@example.org`, issued by intermediate B (a 4-certificate chain).
  The `.p12` holds the leaf and its key, then the root, intermediate A and intermediate B.
