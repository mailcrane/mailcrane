# S/MIME device-test fixtures

Copies of `tests/fixtures/smime` files for `KeystoreSmimeKeysDeviceTest` (#666):
synthetic test identities on `example.org` only. The PKCS #12 password is
`fixture-password`. When `make-fixtures.sh` regenerates the set, copy these
again.

`chain-mia.p12` is `tests/fixtures/smime/chain/mia.p12` (#2430): mia's key with her
chain (root, inter-a). When `chain/make-chain.sh` regenerates that set, copy it again.
