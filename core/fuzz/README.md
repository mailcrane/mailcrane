# Fuzzing

Fuzz targets for the parsers that read hostile input. They need the nightly
toolchain and [cargo-fuzz](https://github.com/rust-fuzz/cargo-fuzz), so this
crate is excluded from the stable workspace and `cargo xtask ci` never builds
it. The nightly [Fuzz workflow](../../.github/workflows/fuzz.yml) runs each
target for 10 minutes and keeps the corpus between runs.

| Target | What it fuzzes | Seed corpus |
|---|---|---|
| `mime_parse` | `mailcrane_mime::parse_message` | `tests/fixtures/mime/*.eml` |
| `imap_response` | `mailcrane_imap::parse_response`, over a stream of responses | `tests/fixtures/imap/*.imap` |
| `html_sanitize` | `mailcrane_mime::sanitize_html`, on input wrapped in a `text/html` message | `tests/fixtures/html/*.html` |
| `address_list` | `mailcrane_mime::parse_address_list` and `split_address_list`, on the input as lossy UTF-8 | `tests/fixtures/address/*.txt` |
| `sieve_response` | `mailcrane_sieve::parse_response`, over a stream of responses | `tests/fixtures/sieve/*.sieve` |
| `pgp_key_parse` | `mailcrane_pgp::parse_keys` and `check_unlock_cost`, then each key's info, armored export and a merge with itself | `tests/fixtures/pgp/*.asc` |
| `pgp_mime_parse` | `mailcrane_mime::protected::protection` (PGP/MIME and inline PGP structure) | `tests/fixtures/pgp/*.eml` |
| `ics_parse` | `mailcrane_mime::calendar::method_of` and `parse_invite`, then `reply_ics` for the first attendee | `tests/fixtures/calendar/*.ics` |
| `smime_cert_parse` | `mailcrane_smime::parse_certificate`, each address through `is_valid_address`, and `parse_smime_capabilities` | `tests/fixtures/smime/*.der` |
| `smime_cms_parse` | `mailcrane_smime::parse_content_info` (BER included), then every certificate a SignedData carries | `tests/fixtures/smime/*.der` |
| `smime_pkcs12_parse` | `mailcrane_smime::pkcs12::parse`, with the fixtures' password and an empty one | `tests/fixtures/smime/*.p12` |
| `smime_mime_parse` | `mailcrane_mime::protected::protection` for S/MIME, then `verify_detached`, `verify_opaque` or `parse_content_info` on the CMS it finds | `tests/fixtures/smime/messages/*.eml` |
| `photo_details` | `mailcrane_mime::strip_photo_details` and `photo_details_status`; output no more than `MAX_GROWTH` bytes larger, and a second strip finds nothing | `tests/fixtures/photos/*.jpg` |

## Running a target

```bash
rustup toolchain install nightly
cargo install cargo-fuzz
cd core
cargo xtask fuzz mime_parse --seconds 60
```

`cargo xtask fuzz` copies the seeds into `core/fuzz/corpus/<target>/` (ignored
by git; add new seeds to `tests/fixtures/` instead), then runs the target.

**Windows:** libFuzzer only links with AddressSanitizer there, so the MSVC ASan
runtime has to be on `PATH`. Add the folder that holds
`clang_rt.asan_dynamic-x86_64.dll`, usually
`<Visual Studio>\VC\Tools\MSVC\<version>\bin\Hostx64\x64`. If rustup's default
host is `x86_64-pc-windows-gnu`, also run
`rustup target add x86_64-pc-windows-msvc --toolchain nightly`.

## When a target crashes

Any panic, hang (one input taking over 10 seconds) or runaway allocation is a
finding. The input is saved in `core/fuzz/artifacts/<target>/` (the nightly
workflow uploads it as the `fuzz-crash-<target>` artifact).

1. Reproduce it: `cargo +nightly fuzz run <target> artifacts/<target>/<file>`
   from `core/fuzz/`.
2. Shrink it: `cargo +nightly fuzz tmin <target> artifacts/<target>/<file>`.
3. Make it a regression test in the parser crate, using the shrunk bytes (or a
   synthetic fixture in `tests/fixtures/` that triggers the same bug). The test
   must fail before the fix.
4. Fix the parser in its own PR, following the "Never crash" rules in
   [AGENTS.md](../../AGENTS.md). Look for other places with the same root cause.

Crash inputs can contain anything the fuzzer made up, but never paste one from
a real mailbox into an issue.
