//! Feeds arbitrary boxes to the photo details strip's HEIC, HEIF and AVIF
//! reader (#3024): an input that doesn't start with an `ftyp` box (the seeds,
//! the fixture HEICs, do) follows one with the `heic` brand, so every run
//! reaches the box walker rather than the other formats. Any panic
//! or hang is a finding, and so is output larger than the input, or a second
//! strip that still finds something to remove.
#![no_main]
#![forbid(unsafe_code)]

use libfuzzer_sys::fuzz_target;
use mailcrane_mime::{photo_details_status, strip_photo_details, Stripped};

const FTYP: &[u8] = b"\0\0\0\x14ftypheic\0\0\0\0mif1";

fuzz_target!(|data: &[u8]| {
    let mut bytes = Vec::with_capacity(data.len().saturating_add(FTYP.len()));
    if data.get(4..8) != Some(b"ftyp") {
        bytes.extend_from_slice(FTYP);
    }
    bytes.extend_from_slice(data);
    let _ = photo_details_status(&bytes);
    if let Stripped::Removed(out) = strip_photo_details(&bytes) {
        assert!(out.len() <= bytes.len());
        assert!(matches!(strip_photo_details(&out), Stripped::Clean));
    }
});
