# Autocrypt fixtures

Seeds for the `autocrypt_header` fuzz target (#528, `cargo xtask fuzz autocrypt_header`).
Each `.eml` carries `Autocrypt` or `Autocrypt-Gossip` headers as in Autocrypt Level 1:
a valid folded header, an ignored `_` attribute, an unknown attribute, two headers, gossip
and key data that is not base64. The key data is `../pgp/alice.pub.gpg`. Every address is
on example.org.
