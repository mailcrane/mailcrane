//! Feeds arbitrary bytes to the photo details strip (#3013): JPEG, PNG and
//! WebP files written by whoever made the photo, or by a sender when the
//! user forwards one. Any panic or hang is a finding, and so is output more
//! than `MAX_GROWTH` bytes larger than the input, or a second strip that
//! still finds something to remove.
#![no_main]
#![forbid(unsafe_code)]

use libfuzzer_sys::fuzz_target;
use mailcrane_mime::image_meta::MAX_GROWTH;
use mailcrane_mime::{photo_details_status, strip_photo_details, Stripped};

fuzz_target!(|data: &[u8]| {
    let _ = photo_details_status(data);
    if let Stripped::Removed(out) = strip_photo_details(data) {
        assert!(out.len() <= data.len().saturating_add(MAX_GROWTH));
        assert!(matches!(strip_photo_details(&out), Stripped::Clean));
    }
});
