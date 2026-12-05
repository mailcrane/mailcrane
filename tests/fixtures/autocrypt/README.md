# Autocrypt fixtures

Seeds for the `autocrypt_header` fuzz target (#528, `cargo xtask fuzz autocrypt_header`).
Each `.eml` carries `Autocrypt` or `Autocrypt-Gossip` headers as in Autocrypt Level 1:
a valid folded header, an ignored `_` attribute, an unknown attribute, two headers, gossip,
key data that is not base64, and a list's header for its own address beside the sender's valid
one (`list-header.eml`: the sender's counts; the list's header carries a key that parses, so only
its `addr` not being the From address drops it). The key data is `../pgp/alice.pub.gpg`. Every address is
on example.org.
