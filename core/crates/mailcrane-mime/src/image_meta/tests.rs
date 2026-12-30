#![allow(clippy::indexing_slicing, clippy::arithmetic_side_effects)]

use super::*;
use proptest::prelude::*;

/// A fixture from `tests/fixtures/photos`, made by its `make-fixtures.py`.
pub(super) fn fixture(name: &str) -> Vec<u8> {
    let path = format!(
        "{}/../../../tests/fixtures/photos/{name}",
        env!("CARGO_MANIFEST_DIR")
    );
    std::fs::read(&path).unwrap_or_else(|e| panic!("{path}: {e}"))
}

/// The fake details the generator wrote: none may survive.
pub(super) const FORBIDDEN: [&str; 7] = [
    "ExampleCam",
    "EC-1 Mark II",
    "Ann Example",
    "owner@example.org",
    "12.345678",
    "THUMBNAIL-example",
    "VIDEO-example",
];

/// The GPS latitude's rationals as the generator wrote them (12° 20'
/// 44.4408"), so a GPS IFD can't survive without its strings.
pub(super) fn gps_latitude() -> Vec<u8> {
    [12u32, 1, 20, 1, 444_408, 10_000]
        .iter()
        .flat_map(|v| v.to_be_bytes())
        .collect()
}

pub(super) fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.windows(needle.len()).any(|w| w == needle)
}

pub(super) fn assert_no_details(bytes: &[u8]) {
    for value in FORBIDDEN {
        assert!(!contains(bytes, value.as_bytes()), "{value} survived");
    }
    assert!(
        !contains(bytes, &gps_latitude()),
        "the GPS latitude survived"
    );
}

pub(super) fn removed(bytes: &[u8]) -> Vec<u8> {
    match strip_photo_details(bytes) {
        Stripped::Removed(out) => out,
        other => panic!("expected Removed, got {other:?}"),
    }
}

/// A JPEG's segments (marker code and the bytes after the length) and its
/// entropy-coded data, read the plain way: the oracle, not the code under
/// test.
struct Jpeg {
    segments: Vec<(u8, Vec<u8>)>,
    scans: Vec<u8>,
    after_eoi: usize,
}

fn read_jpeg(bytes: &[u8]) -> Jpeg {
    assert_eq!(&bytes[..2], [0xFF, 0xD8]);
    let mut segments = Vec::new();
    let mut scans = Vec::new();
    let mut i = 2;
    loop {
        while bytes[i] == 0xFF && bytes[i + 1] == 0xFF {
            i += 1;
        }
        assert_eq!(bytes[i], 0xFF, "a marker at {i}");
        let code = bytes[i + 1];
        i += 2;
        if code == 0xD9 {
            return Jpeg {
                segments,
                scans,
                after_eoi: bytes.len() - i,
            };
        }
        if (0xD0..=0xD7).contains(&code) {
            segments.push((code, Vec::new()));
            continue;
        }
        let length = usize::from(u16::from_be_bytes([bytes[i], bytes[i + 1]]));
        segments.push((code, bytes[i + 2..i + length].to_vec()));
        i += length;
        if code == 0xDA {
            let start = i;
            while !(bytes[i] == 0xFF && bytes[i + 1] != 0 && !(0xD0..=0xD7).contains(&bytes[i + 1]))
            {
                i += 1;
            }
            scans.extend_from_slice(&bytes[start..i]);
        }
    }
}

fn app_segments(jpeg: &Jpeg, code: u8) -> Vec<&Vec<u8>> {
    jpeg.segments
        .iter()
        .filter(|(c, _)| *c == code)
        .map(|(_, d)| d)
        .collect()
}

/// Everything but the APPn and COM segments: the frame, tables and scans.
fn image_segments(jpeg: &Jpeg) -> Vec<(u8, Vec<u8>)> {
    jpeg.segments
        .iter()
        .filter(|(c, _)| !(0xE0..=0xEF).contains(c) && *c != 0xFE)
        .cloned()
        .collect()
}

/// The only Exif APP1 of a stripped JPEG must be the 36-byte orientation
/// one, holding `orientation` and no other tag.
fn assert_only_orientation(jpeg: &Jpeg, orientation: u16) {
    let app1 = app_segments(jpeg, 0xE1);
    assert_eq!(app1.len(), 1, "one APP1");
    let tiff = app1[0].strip_prefix(b"Exif\0\0").expect("an Exif APP1");
    assert_eq!(&tiff[..8], b"MM\0\x2a\0\0\0\x08");
    assert_eq!(u16::from_be_bytes([tiff[8], tiff[9]]), 1, "one tag");
    assert_eq!(&tiff[10..14], [0x01, 0x12, 0, 3], "Orientation, SHORT");
    assert_eq!(u16::from_be_bytes([tiff[18], tiff[19]]), orientation);
    assert_eq!(app1[0].len(), 32);
}

#[test]
fn image_meta_jpeg_loses_gps_camera_owner_xmp_iptc_and_keeps_its_pixels() {
    let original = fixture("gps-camera-owner.jpg");
    let before = read_jpeg(&original);
    assert!(contains(&original, &gps_latitude()), "the fixture has GPS");
    let out = removed(&original);
    assert_no_details(&out);
    let after = read_jpeg(&out);
    assert_eq!(after.scans, before.scans, "the same scan data");
    assert_eq!(image_segments(&after), image_segments(&before));
    // Orientation 1 (none): no Exif at all, no XMP, IPTC, comment or MPF.
    for code in [0xE1, 0xED, 0xFE, 0xE2] {
        assert!(app_segments(&after, code).is_empty(), "{code:#x} dropped");
    }
    assert_eq!(app_segments(&after, 0xE0).len(), 1, "JFIF kept");
    assert_eq!(photo_details_status(&original), PhotoDetails::Has);
    assert_eq!(photo_details_status(&out), PhotoDetails::Clean);
}

#[test]
fn image_meta_jpeg_keeps_orientation_6_and_no_other_tag() {
    let out = removed(&fixture("orientation-6.jpg"));
    assert_no_details(&out);
    let after = read_jpeg(&out);
    assert_only_orientation(&after, 6);
    // Right after JFIF, before the tables.
    assert_eq!(after.segments[0].0, 0xE0);
    assert_eq!(after.segments[1].0, 0xE1);
}

#[test]
fn image_meta_jpeg_reads_the_orientation_from_a_second_app1() {
    let original = fixture("exif-second-app1.jpg");
    let out = removed(&original);
    assert_no_details(&out);
    let after = read_jpeg(&out);
    assert_only_orientation(&after, 3);
    assert_eq!(after.scans, read_jpeg(&original).scans);
}

#[test]
fn image_meta_jpeg_keeps_the_icc_profile_and_adobe_segment() {
    let out = removed(&fixture("icc-profile.jpg"));
    assert_no_details(&out);
    let icc = app_segments(&read_jpeg(&out), 0xE2)
        .into_iter()
        .cloned()
        .collect::<Vec<_>>();
    assert_eq!(
        icc,
        vec![b"ICC_PROFILE\0\x01\x01example-icc-profile-bytes".to_vec()]
    );

    let original = fixture("adobe-cmyk.jpg");
    let out = removed(&original);
    assert_no_details(&out);
    let after = read_jpeg(&out);
    assert_eq!(
        app_segments(&after, 0xEE),
        app_segments(&read_jpeg(&original), 0xEE)
    );
    assert_eq!(app_segments(&after, 0xEE).len(), 1);
    assert_eq!(after.scans, read_jpeg(&original).scans);
}

#[test]
fn image_meta_jpeg_keeps_every_scan_of_a_progressive_photo() {
    let original = fixture("progressive.jpg");
    let before = read_jpeg(&original);
    let after = read_jpeg(&removed(&original));
    assert_eq!(app_segments(&after, 0xDA).len(), 2);
    assert_eq!(after.scans, before.scans);
    assert_eq!(image_segments(&after), image_segments(&before));
}

#[test]
fn image_meta_jpeg_reads_through_fill_bytes() {
    let original = fixture("fill-bytes.jpg");
    let out = removed(&original);
    assert_no_details(&out);
    assert_eq!(read_jpeg(&out).scans, read_jpeg(&original).scans);
}

#[test]
fn image_meta_jpeg_drops_everything_after_the_first_eoi() {
    let original = fixture("motion-photo.jpg");
    assert!(read_jpeg(&original).after_eoi > 0);
    let out = removed(&original);
    assert_no_details(&out);
    assert!(!contains(&out, b"ftypmp42"));
    assert!(out.ends_with(&[0xFF, 0xD9]));
    assert_eq!(read_jpeg(&out).after_eoi, 0);
}

#[test]
fn image_meta_jpeg_never_follows_a_looping_exif() {
    let out = removed(&fixture("exif-ifd-loop.jpg"));
    assert_no_details(&out);
    assert_only_orientation(&read_jpeg(&out), 6);
}

#[test]
fn image_meta_jpeg_orientation_out_of_range_reads_as_upright() {
    let out = removed(&fixture("orientation-9.jpg"));
    assert!(app_segments(&read_jpeg(&out), 0xE1).is_empty());
}

/// A TIFF with one IFD0 entry.
fn tiff(big_endian: bool, tag: u16, kind: u16, count: u32, value: u16) -> Vec<u8> {
    let mut t = Vec::new();
    if big_endian {
        t.extend_from_slice(b"MM\0\x2a");
        t.extend_from_slice(&8u32.to_be_bytes());
        t.extend_from_slice(&1u16.to_be_bytes());
        t.extend_from_slice(&tag.to_be_bytes());
        t.extend_from_slice(&kind.to_be_bytes());
        t.extend_from_slice(&count.to_be_bytes());
        t.extend_from_slice(&value.to_be_bytes());
    } else {
        t.extend_from_slice(b"II\x2a\0");
        t.extend_from_slice(&8u32.to_le_bytes());
        t.extend_from_slice(&1u16.to_le_bytes());
        t.extend_from_slice(&tag.to_le_bytes());
        t.extend_from_slice(&kind.to_le_bytes());
        t.extend_from_slice(&count.to_le_bytes());
        t.extend_from_slice(&value.to_le_bytes());
    }
    t.extend_from_slice(&[0, 0]);
    t
}

#[test]
fn image_meta_exif_orientation_reads_ifd0_only_within_range() {
    for big_endian in [true, false] {
        assert_eq!(
            exif_orientation(&tiff(big_endian, 0x0112, 3, 1, 6)),
            Some(6)
        );
        assert_eq!(
            exif_orientation(&tiff(big_endian, 0x0112, 3, 1, 8)),
            Some(8)
        );
        for upright in [0, 1, 9, 0xFFFF] {
            assert_eq!(
                exif_orientation(&tiff(big_endian, 0x0112, 3, 1, upright)),
                None
            );
        }
        // Not a SHORT, or not one value.
        assert_eq!(exif_orientation(&tiff(big_endian, 0x0112, 4, 1, 6)), None);
        assert_eq!(exif_orientation(&tiff(big_endian, 0x0112, 3, 2, 6)), None);
        assert_eq!(exif_orientation(&tiff(big_endian, 0x010F, 3, 1, 6)), None);
    }
    // IFD0 past the end, a huge entry count, and a wrong byte order mark.
    let mut far = tiff(true, 0x0112, 3, 1, 6);
    far[4..8].copy_from_slice(&u32::MAX.to_be_bytes());
    assert_eq!(exif_orientation(&far), None);
    let mut many = tiff(true, 0x0112, 3, 1, 6);
    many[8..10].copy_from_slice(&u16::MAX.to_be_bytes());
    assert_eq!(exif_orientation(&many), Some(6));
    assert_eq!(exif_orientation(b"XX\0\x2a\0\0\0\x08"), None);
    assert_eq!(exif_orientation(b""), None);
}

#[test]
fn image_meta_jpeg_with_a_segment_length_below_2_is_unreadable() {
    for length in [0u8, 1] {
        let bytes = [0xFF, 0xD8, 0xFF, 0xE1, 0, length, 0xFF, 0xD9];
        assert_eq!(strip_photo_details(&bytes), Stripped::Unreadable);
        assert_eq!(photo_details_status(&bytes), PhotoDetails::Unreadable);
    }
}

#[test]
fn image_meta_every_truncated_photo_is_unreadable_or_loses_its_details() {
    for name in [
        "gps-camera-owner.jpg",
        "progressive.jpg",
        "gps-text-xmp.png",
        "gps-xmp.webp",
    ] {
        let original = fixture(name);
        // Cut before the end of the image (EOI, IEND or the RIFF size).
        let (first, image_end) = match name {
            n if n.ends_with(".png") => (8, original.len() - b"VIDEO-example".len()),
            n if n.ends_with(".webp") => (12, original.len()),
            _ => (3, original.len()),
        };
        for cut in first..image_end {
            let cut_off = &original[..cut];
            match strip_photo_details(cut_off) {
                Stripped::Unreadable => {}
                // A JPEG cut in a scan is read as far as it goes.
                Stripped::Removed(out) if name.ends_with(".jpg") => {
                    assert_no_details(&out);
                    assert!(out.ends_with(&[0xFF, 0xD9]), "{name} cut at {cut}: an EOI");
                    assert_eq!(
                        strip_photo_details(&out),
                        Stripped::Clean,
                        "{name} cut at {cut}"
                    );
                }
                other => panic!("{name} cut at {cut}: {other:?}"),
            }
        }
    }
}

#[test]
fn image_meta_jpeg_cut_off_in_its_scan_still_loses_its_details() {
    let original = fixture("gps-camera-owner.jpg");
    // No EOI: an interrupted save.
    let cut = &original[..original.len() - 2];
    let out = removed(cut);
    assert_no_details(&out);
    let jpeg = read_jpeg(&out);
    assert_eq!(image_segments(&jpeg), image_segments(&read_jpeg(&original)));
    assert_eq!(jpeg.scans, read_jpeg(&original).scans);
    // Cut right after a FF: half a marker, dropped.
    let mut half = cut.to_vec();
    half.push(0xFF);
    assert_eq!(removed(&half), out);
}

#[test]
fn image_meta_jpeg_jfif_loses_its_thumbnail() {
    let original = fixture("orientation-6.jpg");
    // JFIF 1.02 B.2: density 72 x 72 dpi, then a 2 x 1 RGB thumbnail.
    let thumbnail = [0x11, 0x22, 0x33, 0x44, 0x55, 0x66];
    let mut jfif = b"JFIF\0\x01\x02\x01\x00\x48\x00\x48\x02\x01".to_vec();
    jfif.extend_from_slice(&thumbnail);
    let mut bytes = vec![0xFF, 0xD8, 0xFF, 0xE0];
    bytes.extend_from_slice(&((jfif.len() + 2) as u16).to_be_bytes());
    bytes.extend_from_slice(&jfif);
    // The fixture after its own SOI and 18-byte JFIF.
    assert_eq!(&original[2..4], [0xFF, 0xE0]);
    bytes.extend_from_slice(&original[20..]);
    let out = removed(&bytes);
    assert!(!contains(&out, &thumbnail), "the thumbnail survived");
    let jpeg = read_jpeg(&out);
    let app0 = app_segments(&jpeg, 0xE0);
    assert_eq!(
        app0[0],
        &b"JFIF\0\x01\x02\x01\x00\x48\x00\x48\x00\x00".to_vec(),
        "its density kept, no thumbnail"
    );
    assert_eq!(strip_photo_details(&out), Stripped::Clean);
}

#[test]
fn image_meta_jpeg_with_stray_bytes_between_segments_still_loses_its_details() {
    let original = fixture("gps-camera-owner.jpg");
    let clean = removed(&original);
    // Garbage, and an FF 00, before every marker after the first segment
    // outside the scan, as some writers leave them; libjpeg only warns.
    let jpeg = read_jpeg(&original);
    let mut bytes = vec![0xFF, 0xD8];
    for (code, data) in &jpeg.segments {
        bytes.extend_from_slice(&[0xFF, *code]);
        bytes.extend_from_slice(&((data.len() + 2) as u16).to_be_bytes());
        bytes.extend_from_slice(data);
        if *code == 0xDA {
            bytes.extend_from_slice(&jpeg.scans);
        } else {
            bytes.extend_from_slice(&[0x00, 0x7A, 0xFF, 0x00, 0x34]);
        }
    }
    bytes.extend_from_slice(&[0xFF, 0xD9]);
    let out = removed(&bytes);
    assert_no_details(&out);
    assert_eq!(
        out, clean,
        "the stray bytes dropped, the image as without them"
    );
}

#[test]
fn image_meta_jpeg_short_jfif_segments_never_grow_the_copy() {
    let original = fixture("gps-camera-owner.jpg");
    // 30 JFIF APP0 of length 14: too short for a thumbnail, copied as they are.
    let mut bytes = vec![0xFF, 0xD8];
    for _ in 0..30 {
        bytes.extend_from_slice(b"\xFF\xE0\x00\x0EJFIF\0\x01\x02\x01\x00\x48\x00");
    }
    bytes.extend_from_slice(&original[2..]);
    let out = removed(&bytes);
    assert!(
        out.len() <= bytes.len() + MAX_GROWTH,
        "{} > {} + {MAX_GROWTH}",
        out.len(),
        bytes.len()
    );
    assert_eq!(strip_photo_details(&out), Stripped::Clean);
}

#[test]
fn image_meta_png_keeps_hdr_chunks_by_their_final_and_draft_names() {
    let original = fixture("gps-text-xmp.png");
    let chunks = png_chunks(&original);
    let hdr: Vec<Vec<u8>> = [b"mDCV", b"cLLI", b"mDCv", b"cLLi"]
        .iter()
        .map(|kind| png_chunk(kind, &[1, 2, 3, 4]))
        .collect();
    let mut bytes = PNG_SIGNATURE.to_vec();
    for chunk in &chunks {
        bytes.extend_from_slice(chunk);
        if &chunk[4..8] == b"IHDR" {
            for c in &hdr {
                bytes.extend_from_slice(c);
            }
        }
    }
    let after = png_chunks(&removed(&bytes));
    for c in &hdr {
        assert!(
            after.contains(c),
            "{:?} dropped",
            std::str::from_utf8(&c[4..8])
        );
    }
}

#[test]
fn image_meta_png_reads_an_exif_with_its_exif_header() {
    let original = fixture("gps-text-xmp.png");
    let chunks = png_chunks(&original);
    let mut exif = b"Exif\0\0".to_vec();
    exif.extend_from_slice(&tiff(false, 0x0112, 3, 1, 6));
    exif.extend_from_slice(b"Ann Example");
    let mut bytes = PNG_SIGNATURE.to_vec();
    for chunk in chunks.iter().filter(|c| &c[4..8] != b"eXIf") {
        if &chunk[4..8] == b"IEND" {
            bytes.extend_from_slice(&png_chunk(b"eXIf", &exif));
        }
        bytes.extend_from_slice(chunk);
    }
    let out = removed(&bytes);
    assert_no_details(&out);
    assert_eq!(
        png_chunks(&out)[1],
        png_chunk(b"eXIf", &orientation_tiff(6))
    );
}

#[test]
fn image_meta_png_loses_exif_text_xmp_and_time_and_keeps_its_image_chunks() {
    let original = fixture("gps-text-xmp.png");
    let out = removed(&original);
    assert_no_details(&out);
    let chunks = png_chunks(&out);
    let kinds: Vec<&[u8]> = chunks.iter().map(|c| &c[4..8]).collect();
    assert_eq!(
        kinds,
        vec![&b"IHDR"[..], b"eXIf", b"sRGB", b"pHYs", b"IDAT", b"IEND"],
        "image chunks in order, nothing after IEND"
    );
    // Its Exif's orientation (6), and nothing else from it.
    assert_eq!(chunks[1], png_chunk(b"eXIf", &orientation_tiff(6)));
    // The others byte for byte, CRC included.
    let before = png_chunks(&original);
    for chunk in chunks.iter().filter(|c| &c[4..8] != b"eXIf") {
        assert!(before.contains(chunk));
    }
    assert_eq!(photo_details_status(&out), PhotoDetails::Clean);
}

fn png_chunks(bytes: &[u8]) -> Vec<Vec<u8>> {
    assert!(bytes.starts_with(PNG_SIGNATURE));
    let mut chunks = Vec::new();
    let mut i = 8;
    while i < bytes.len() {
        let length = u32::from_be_bytes(bytes[i..i + 4].try_into().unwrap_or_default()) as usize;
        let chunk = bytes[i..i + 12 + length].to_vec();
        let end = &chunk[4..8] == b"IEND";
        chunks.push(chunk);
        i += 12 + length;
        if end {
            break;
        }
    }
    chunks
}

#[test]
fn image_meta_png_rejects_a_length_past_2_31() {
    let mut bytes = PNG_SIGNATURE.to_vec();
    bytes.extend_from_slice(&u32::MAX.to_be_bytes());
    bytes.extend_from_slice(b"IHDR");
    bytes.extend_from_slice(&[0; 32]);
    assert_eq!(strip_photo_details(&bytes), Stripped::Unreadable);
}

#[test]
fn image_meta_png_must_start_with_ihdr_and_end_with_iend() {
    let original = fixture("gps-text-xmp.png");
    let chunks = png_chunks(&original);
    let mut no_ihdr = PNG_SIGNATURE.to_vec();
    for chunk in &chunks[1..] {
        no_ihdr.extend_from_slice(chunk);
    }
    assert_eq!(strip_photo_details(&no_ihdr), Stripped::Unreadable);
    let mut no_iend = PNG_SIGNATURE.to_vec();
    for chunk in &chunks[..chunks.len() - 1] {
        no_iend.extend_from_slice(chunk);
    }
    assert_eq!(strip_photo_details(&no_iend), Stripped::Unreadable);
}

#[test]
fn image_meta_png_keeps_only_its_orientation_in_exif() {
    // The CRC PNG uses: IEND's from the spec's examples.
    assert_eq!(crc32(b"IEND"), 0xAE42_6082);
    let original = fixture("gps-text-xmp.png");
    let chunks = png_chunks(&original);
    for big_endian in [true, false] {
        let mut exif = tiff(big_endian, 0x0112, 3, 1, 6);
        exif.extend_from_slice(b"Ann Example");
        let mut bytes = PNG_SIGNATURE.to_vec();
        for chunk in &chunks {
            // After IDAT, where some writers put it.
            if &chunk[4..8] == b"IEND" {
                bytes.extend_from_slice(&png_chunk(b"eXIf", &exif));
            }
            bytes.extend_from_slice(chunk);
        }
        let out = removed(&bytes);
        assert_no_details(&out);
        let after = png_chunks(&out);
        assert_eq!(&after[1][4..8], b"eXIf", "right after IHDR");
        assert_eq!(after[1], png_chunk(b"eXIf", &orientation_tiff(6)));
        let crc = crc32(&after[1][4..after[1].len() - 4]).to_be_bytes();
        assert_eq!(after[1][after[1].len() - 4..], crc);
        assert_eq!(strip_photo_details(&out), Stripped::Clean);
        assert!(out.len() <= bytes.len() + MAX_GROWTH);
    }
}

#[test]
fn image_meta_webp_keeps_only_its_orientation_in_exif() {
    let vp8l = b"\x2f\x00\x00\x00\x00\x88\x88\x08";
    // Exif and XMP flags, a 1 x 1 canvas.
    let vp8x = [0x0C, 0, 0, 0, 0, 0, 0, 0, 0, 0];
    for prefix in [&b""[..], b"Exif\0\0"] {
        let mut exif = prefix.to_vec();
        exif.extend_from_slice(&tiff(false, 0x0112, 3, 1, 8));
        exif.extend_from_slice(b"Ann Example\0");
        let bytes = webp_of(&[
            (b"VP8X", &vp8x, 10),
            (b"EXIF", &exif, exif.len() as u32),
            (b"VP8L", vp8l, 8),
            (b"XMP ", b"Ann Example\0", 12),
        ]);
        let out = removed(&bytes);
        assert_no_details(&out);
        let chunks = webp_chunks(&out);
        let kinds: Vec<&[u8]> = chunks.iter().map(|(k, _)| &k[..]).collect();
        assert_eq!(kinds, vec![&b"VP8X"[..], b"VP8L", b"EXIF"]);
        assert_eq!(chunks[0].1[0], 0x08, "only the Exif flag");
        assert_eq!(chunks[2].1, orientation_tiff(8));
        assert_eq!(strip_photo_details(&out), Stripped::Clean);
    }
    // A simple WebP has no VP8X to flag an Exif chunk with: it goes.
    let exif = tiff(true, 0x0112, 3, 1, 6);
    let simple = webp_of(&[(b"VP8L", vp8l, 8), (b"EXIF", &exif, exif.len() as u32)]);
    assert_eq!(removed(&simple), webp_of(&[(b"VP8L", vp8l, 8)]));
}

/// A WebP's chunks: FourCC and data, padding left out.
fn webp_chunks(bytes: &[u8]) -> Vec<(Vec<u8>, Vec<u8>)> {
    assert_eq!(&bytes[..4], b"RIFF");
    let size = u32::from_le_bytes(bytes[4..8].try_into().unwrap_or_default()) as usize;
    assert_eq!(size + 8, bytes.len(), "the RIFF size covers the file");
    assert_eq!(&bytes[8..12], b"WEBP");
    let mut chunks = Vec::new();
    let mut i = 12;
    while i < bytes.len() {
        let length =
            u32::from_le_bytes(bytes[i + 4..i + 8].try_into().unwrap_or_default()) as usize;
        chunks.push((
            bytes[i..i + 4].to_vec(),
            bytes[i + 8..i + 8 + length].to_vec(),
        ));
        i += 8 + length + (length & 1);
    }
    chunks
}

#[test]
fn image_meta_webp_loses_exif_and_xmp_and_clears_their_flags() {
    let original = fixture("gps-xmp.webp");
    let out = removed(&original);
    assert_no_details(&out);
    let chunks = webp_chunks(&out);
    let kinds: Vec<&[u8]> = chunks.iter().map(|(k, _)| &k[..]).collect();
    assert_eq!(kinds, vec![&b"VP8X"[..], b"ICCP", b"VP8L"]);
    // Only the ICC flag is left.
    assert_eq!(chunks[0].1[0], 0x20);
    let before = webp_chunks(&original);
    assert_eq!(chunks[1..], before[1..3]);
    assert_eq!(chunks[0].1[1..], before[0].1[1..]);
}

#[test]
fn image_meta_animated_webp_keeps_its_frames() {
    let original = fixture("animated.webp");
    let out = removed(&original);
    assert_no_details(&out);
    let chunks = webp_chunks(&out);
    let before = webp_chunks(&original);
    let frames = |c: &[(Vec<u8>, Vec<u8>)]| -> Vec<Vec<u8>> {
        c.iter()
            .filter(|(k, _)| k == b"ANMF")
            .map(|(_, d)| d.clone())
            .collect()
    };
    assert_eq!(frames(&chunks).len(), 2);
    assert_eq!(frames(&chunks), frames(&before));
    // The animation flag stays; Exif and XMP go.
    assert_eq!(chunks[0].1[0], 0x02);
    assert!(chunks.iter().any(|(k, _)| k == b"ANIM"));
}

/// A WebP of `chunks` (FourCC and the bytes after the size, padding
/// included), with the RIFF size covering them.
fn webp_of(chunks: &[(&[u8; 4], &[u8], u32)]) -> Vec<u8> {
    let mut body = b"WEBP".to_vec();
    for (kind, data, size) in chunks {
        body.extend_from_slice(*kind);
        body.extend_from_slice(&size.to_le_bytes());
        body.extend_from_slice(data);
    }
    let mut out = b"RIFF".to_vec();
    out.extend_from_slice(&(body.len() as u32).to_le_bytes());
    out.extend_from_slice(&body);
    out
}

#[test]
fn image_meta_webp_with_a_missing_pad_byte_or_short_riff_is_unreadable() {
    let vp8l = b"\x2f\x00\x00\x00\x00\x88\x88\x08";
    // An odd chunk with its pad byte is read.
    let padded = webp_of(&[(b"VP8L", vp8l, 8), (b"EXIF", b"abc\0", 3)]);
    assert_eq!(
        strip_photo_details(&padded),
        Stripped::Removed(webp_of(&[(b"VP8L", vp8l, 8)]))
    );
    // Without it, the chunk runs past the RIFF.
    let unpadded = webp_of(&[(b"VP8L", vp8l, 8), (b"EXIF", b"abc", 3)]);
    assert_eq!(strip_photo_details(&unpadded), Stripped::Unreadable);
    // A RIFF size past the end.
    let original = fixture("gps-xmp.webp");
    let mut long = original.clone();
    long[4..8].copy_from_slice(&(original.len() as u32).to_le_bytes());
    assert_eq!(strip_photo_details(&long), Stripped::Unreadable);
    // A VP8X shorter than its 10 bytes.
    let short = webp_of(&[(b"VP8X", b"\0\0\0\0", 4), (b"VP8L", vp8l, 8)]);
    assert_eq!(strip_photo_details(&short), Stripped::Unreadable);
}

#[test]
fn image_meta_not_an_image_is_left_alone() {
    let zip = b"PK\x03\x04\x14\0\0\0\0\0ExampleCam";
    let pdf = b"%PDF-1.7\n% Ann Example\n";
    let mp4 = b"\0\0\0\x18ftypisom\0\0\0\0isommp42";
    for bytes in [&b""[..], b"\xFF", b"\xFF\xD8", zip, pdf, mp4, b"hello"] {
        assert_eq!(strip_photo_details(bytes), Stripped::Clean);
        assert_eq!(photo_details_status(bytes), PhotoDetails::Clean);
    }
}

/// An `ftyp` with nothing after it has no items to read.
#[test]
fn image_meta_heif_and_avif_without_items_are_unreadable() {
    for brand in [&b"heic"[..], b"mif1", b"avif"] {
        let mut bytes = b"\0\0\0\x18ftyp".to_vec();
        bytes.extend_from_slice(brand);
        bytes.extend_from_slice(b"\0\0\0\0mif1heic");
        assert_eq!(strip_photo_details(&bytes), Stripped::Unreadable);
        assert_eq!(photo_details_status(&bytes), PhotoDetails::Unreadable);
    }
}

#[test]
fn image_meta_the_format_comes_from_the_bytes() {
    // A PNG whatever it's called: the strip never sees a name.
    let png = fixture("gps-text-xmp.png");
    assert!(matches!(kind(&png), Kind::Png));
    assert!(matches!(kind(&fixture("orientation-6.jpg")), Kind::Jpeg));
    assert!(matches!(kind(&fixture("animated.webp")), Kind::Webp));
}

#[test]
fn image_meta_stripping_twice_gives_the_same_bytes() {
    for name in [
        "gps-camera-owner.jpg",
        "orientation-6.jpg",
        "exif-second-app1.jpg",
        "icc-profile.jpg",
        "adobe-cmyk.jpg",
        "progressive.jpg",
        "fill-bytes.jpg",
        "motion-photo.jpg",
        "exif-ifd-loop.jpg",
        "orientation-9.jpg",
        "gps-text-xmp.png",
        "gps-xmp.webp",
        "animated.webp",
    ] {
        let once = removed(&fixture(name));
        assert_eq!(strip_photo_details(&once), Stripped::Clean, "{name}");
    }
}

#[test]
fn image_meta_grows_by_at_most_40_bytes() {
    // The smallest Exif that still holds an Orientation: the copy writes the
    // 36-byte one in its place.
    let tiff = tiff(true, 0x0112, 3, 1, 6);
    let mut app1 = b"Exif\0\0".to_vec();
    app1.extend_from_slice(&tiff[..tiff.len() - 2]);
    let mut bytes = vec![0xFF, 0xD8, 0xFF, 0xE1];
    bytes.extend_from_slice(&((app1.len() + 2) as u16).to_be_bytes());
    bytes.extend_from_slice(&app1);
    bytes.extend_from_slice(&[0xFF, 0xD9]);
    let out = removed(&bytes);
    assert!(out.len() > bytes.len());
    assert!(out.len() <= bytes.len() + MAX_GROWTH);
}

#[test]
fn image_meta_debug_shows_no_bytes() {
    let shown = format!("{:?}", Stripped::Removed(b"Ann Example".to_vec()));
    assert_eq!(shown, "Removed(11 bytes)");
    let shown = format!("{:?}", Stripped::Partly(b"Ann Example".to_vec()));
    assert_eq!(shown, "Partly(11 bytes)");
}

/// Starts that reach each format's reader.
fn starts() -> impl Strategy<Value = Vec<u8>> {
    prop_oneof![
        Just(Vec::new()),
        Just(vec![0xFF, 0xD8, 0xFF]),
        Just(PNG_SIGNATURE.to_vec()),
        Just(b"RIFF\x20\0\0\0WEBP".to_vec()),
        Just(fixture("orientation-6.jpg")[..40].to_vec()),
        Just(fixture("gps-text-xmp.png")[..33].to_vec()),
    ]
}

/// Every fixture with a few bytes changed.
fn mutated() -> impl Strategy<Value = Vec<u8>> {
    let names = [
        "gps-camera-owner.jpg",
        "orientation-6.jpg",
        "progressive.jpg",
        "motion-photo.jpg",
        "gps-text-xmp.png",
        "gps-xmp.webp",
        "animated.webp",
    ];
    (
        proptest::sample::select(names.to_vec()),
        proptest::collection::vec((any::<prop::sample::Index>(), any::<u8>()), 1..6),
    )
        .prop_map(|(name, changes)| {
            let mut bytes = fixture(name);
            for (at, value) in changes {
                let i = at.index(bytes.len());
                bytes[i] = value;
            }
            bytes
        })
}

fn check(bytes: &[u8]) -> Result<(), TestCaseError> {
    match strip_photo_details(bytes) {
        Stripped::Removed(out) => {
            prop_assert!(out.len() <= bytes.len() + MAX_GROWTH);
            prop_assert_ne!(&out[..], bytes);
            prop_assert_eq!(strip_photo_details(&out), Stripped::Clean);
        }
        // Only a HEIF can be `Partly` (`bmff_tests`).
        Stripped::Partly(_) => prop_assert!(false, "not a HEIF"),
        Stripped::Clean | Stripped::Unreadable => {}
    }
    Ok(())
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(512))]

    #[test]
    fn image_meta_arbitrary_bytes_never_panic_grow_or_strip_twice(
        start in starts(),
        rest in proptest::collection::vec(any::<u8>(), 0..2048),
    ) {
        let mut bytes = start;
        bytes.extend_from_slice(&rest);
        check(&bytes)?;
    }

    #[test]
    fn image_meta_changed_photos_never_panic_grow_or_strip_twice(bytes in mutated()) {
        check(&bytes)?;
    }
}
