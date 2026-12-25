//! Removing location, camera and owner details from photos before they leave
//! the device (#3013).
//!
//! [`strip_photo_details`] copies a JPEG, PNG or WebP image with its pixels,
//! colour profile and orientation, and leaves out everything else a camera or
//! an editor writes: Exif (GPS, make and model, owner, the embedded
//! thumbnail), XMP, IPTC, comments, text chunks and bytes after the image.
//! The format comes from the file's first bytes, never from its name or
//! declared type, and the bytes are hostile: every length is checked against
//! what is left, nothing indexes or overflows, and the copy is never more
//! than [`MAX_GROWTH`] bytes larger than the input.

#![deny(clippy::indexing_slicing, clippy::arithmetic_side_effects)]

use std::fmt;

/// Whether a file holds details [`strip_photo_details`] would remove, for
/// the app to show next to an attachment (#3023).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PhotoDetails {
    /// An image with details that sending removes.
    Has,
    /// Nothing to remove: an image without them, or not an image.
    Clean,
    /// It starts like an image but couldn't be read, or it's a format this
    /// can't check yet (HEIC, HEIF, AVIF: #3024). It's sent unchanged.
    Unreadable,
}

/// What [`strip_photo_details`] made of a file.
#[derive(Clone, PartialEq, Eq)]
pub enum Stripped {
    /// The image without its details: send these bytes.
    Removed(Vec<u8>),
    /// Nothing to remove: send the file as it is.
    Clean,
    /// It starts like an image but couldn't be read, or its format can't be
    /// checked yet: send it as it is (the user chose to attach it).
    Unreadable,
}

// Only the length: the bytes are the user's photo.
impl fmt::Debug for Stripped {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Removed(bytes) => write!(f, "Removed({} bytes)", bytes.len()),
            Self::Clean => f.write_str("Clean"),
            Self::Unreadable => f.write_str("Unreadable"),
        }
    }
}

/// The most a stripped copy can grow: the 36-byte Exif that keeps a photo's
/// orientation, when its own Exif was smaller.
pub const MAX_GROWTH: usize = 40;

/// `bytes` without their location, camera and owner details, or why it
/// can't be.
pub fn strip_photo_details(bytes: &[u8]) -> Stripped {
    let out = match kind(bytes) {
        Kind::Jpeg => jpeg(bytes),
        Kind::Png => png(bytes),
        Kind::Webp => webp(bytes),
        Kind::Heif => return Stripped::Unreadable,
        Kind::Other => return Stripped::Clean,
    };
    match out {
        None => Stripped::Unreadable,
        Some(out) if out == bytes => Stripped::Clean,
        Some(out) => Stripped::Removed(out),
    }
}

/// Whether sending `bytes` with the details removed changes them.
pub fn photo_details_status(bytes: &[u8]) -> PhotoDetails {
    match strip_photo_details(bytes) {
        Stripped::Removed(_) => PhotoDetails::Has,
        Stripped::Clean => PhotoDetails::Clean,
        Stripped::Unreadable => PhotoDetails::Unreadable,
    }
}

enum Kind {
    Jpeg,
    Png,
    Webp,
    Heif,
    Other,
}

const PNG_SIGNATURE: &[u8] = b"\x89PNG\r\n\x1a\n";

/// HEIF and AVIF major brands (ISO/IEC 23008-12 Annex B, AV1 Image File
/// Format §6): not read yet (#3024).
const HEIF_BRANDS: [&[u8]; 10] = [
    b"heic", b"heix", b"heim", b"heis", b"hevc", b"hevx", b"mif1", b"msf1", b"avif", b"avis",
];

fn kind(bytes: &[u8]) -> Kind {
    if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Kind::Jpeg
    } else if bytes.starts_with(PNG_SIGNATURE) {
        Kind::Png
    } else if bytes.get(0..4) == Some(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") {
        Kind::Webp
    } else if bytes.get(4..8) == Some(b"ftyp")
        && bytes
            .get(8..12)
            .is_some_and(|brand| HEIF_BRANDS.contains(&brand))
    {
        Kind::Heif
    } else {
        Kind::Other
    }
}

fn be16(bytes: &[u8], at: usize) -> Option<u16> {
    let b = bytes.get(at..at.checked_add(2)?)?;
    Some(u16::from_be_bytes([*b.first()?, *b.get(1)?]))
}

fn u32_at(bytes: &[u8], at: usize, big_endian: bool) -> Option<u32> {
    let b: [u8; 4] = bytes.get(at..at.checked_add(4)?)?.try_into().ok()?;
    Some(if big_endian {
        u32::from_be_bytes(b)
    } else {
        u32::from_le_bytes(b)
    })
}

// ---------------------------------------------------------------- JPEG

/// The markers (ITU-T T.81 Table B.1) this reads by name.
const SOS: u8 = 0xDA;
const EOI: u8 = 0xD9;
const APP0: u8 = 0xE0;
const APP1: u8 = 0xE1;
const APP2: u8 = 0xE2;
const APP14: u8 = 0xEE;
const COM: u8 = 0xFE;

/// Markers with no length after them (T.81 B.1.1.3): TEM and RST0-7.
fn standalone(code: u8) -> bool {
    code == 0x01 || (0xD0..=0xD7).contains(&code)
}

/// Whether a segment is part of the image (frame, tables, scan, JFIF, the
/// ICC profile, Adobe's colour transform), rather than details about it.
fn keep_segment(code: u8, data: &[u8]) -> bool {
    match code {
        // JFIF (density only); a JFXX thumbnail is dropped.
        APP0 => data.starts_with(b"JFIF\0"),
        // ICC.1 Annex B.4; the MPF index (CIPA DC-007) and others are dropped.
        APP2 => data.starts_with(b"ICC_PROFILE\0"),
        // Adobe TN 5116: says whether a 3- or 4-channel image is YCC or CMYK.
        APP14 => data.starts_with(b"Adobe"),
        // Exif and XMP (APP1), IPTC (APP13) and every other application segment.
        0xE0..=0xEF => false,
        COM => false,
        _ => true,
    }
}

/// A JPEG's segments that are part of the image, in order, up to its first
/// EOI, with an Exif holding only the orientation when it isn't 1.
fn jpeg(bytes: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(bytes.len());
    out.extend_from_slice(&[0xFF, 0xD8]);
    let mut pos = 2usize;
    let mut orientation = None;
    // Where the orientation's Exif goes: before the first segment that isn't
    // APP0 (Exif 2.32 §4.5.4 puts APP1 right after SOI or JFIF), so stripping
    // a stripped file writes it at the same place.
    let mut exif_at = None;
    loop {
        if *bytes.get(pos)? != 0xFF {
            return None;
        }
        // Fill bytes before a marker (T.81 B.1.1.2) are dropped.
        while *bytes.get(pos)? == 0xFF {
            pos = pos.checked_add(1)?;
        }
        let code = *bytes.get(pos)?;
        pos = pos.checked_add(1)?;
        if code != APP0 && exif_at.is_none() {
            exif_at = Some(out.len());
        }
        if code == EOI {
            out.extend_from_slice(&[0xFF, EOI]);
            break;
        }
        if standalone(code) {
            out.extend_from_slice(&[0xFF, code]);
            continue;
        }
        // 0x00 is not a marker, and a second SOI is not one image.
        if code == 0x00 || code == 0xD8 {
            return None;
        }
        let length = usize::from(be16(bytes, pos)?);
        if length < 2 {
            return None;
        }
        let end = pos.checked_add(length)?;
        let segment = bytes.get(pos..end)?;
        let data = segment.get(2..)?;
        if code == APP1 && orientation.is_none() {
            orientation = data.strip_prefix(b"Exif\0\0").and_then(exif_orientation);
        }
        if keep_segment(code, data) {
            out.extend_from_slice(&[0xFF, code]);
            out.extend_from_slice(segment);
        }
        pos = end;
        if code == SOS {
            let scan_end = scan_end(bytes, pos)?;
            out.extend_from_slice(bytes.get(pos..scan_end)?);
            pos = scan_end;
        }
    }
    if let Some(value) = orientation {
        let at = exif_at?;
        out.splice(at..at, orientation_exif(value));
    }
    Some(out)
}

/// Where the entropy-coded data that starts at `from` ends: at the first
/// marker that isn't a stuffed zero (`FF 00`) or a restart (T.81 B.1.1.5,
/// F.1.2.3), or its fill bytes.
fn scan_end(bytes: &[u8], from: usize) -> Option<usize> {
    let mut pos = from;
    loop {
        let rest = bytes.get(pos..)?;
        let ff = rest.iter().position(|&b| b == 0xFF)?;
        let at = pos.checked_add(ff)?;
        let next = *bytes.get(at.checked_add(1)?)?;
        if next == 0x00 || (0xD0..=0xD7).contains(&next) {
            pos = at.checked_add(2)?;
        } else {
            return Some(at);
        }
    }
}

/// The most IFD0 entries read: the walk stays bounded whatever the count.
const MAX_IFD_ENTRIES: usize = 512;

/// The Orientation (tag 0x0112, Exif 2.32 §4.6.4 A) in IFD0 of an Exif's
/// TIFF structure, when it's one of 2 to 8: 0, 1 and anything above 8 read
/// as upright. Only IFD0 is read, and no offset in it is followed, so a
/// looping or hostile structure can't keep it walking.
fn exif_orientation(tiff: &[u8]) -> Option<u16> {
    let big_endian = match tiff.get(0..4)? {
        b"MM\0\x2a" => true,
        b"II\x2a\0" => false,
        _ => return None,
    };
    let u16_at = |at: usize| -> Option<u16> {
        let b = tiff.get(at..at.checked_add(2)?)?;
        let b = [*b.first()?, *b.get(1)?];
        Some(if big_endian {
            u16::from_be_bytes(b)
        } else {
            u16::from_le_bytes(b)
        })
    };
    let ifd = usize::try_from(u32_at(tiff, 4, big_endian)?).ok()?;
    let count = usize::from(u16_at(ifd)?).min(MAX_IFD_ENTRIES);
    for i in 0..count {
        let entry = ifd.checked_add(2)?.checked_add(i.checked_mul(12)?)?;
        if u16_at(entry)? != 0x0112 {
            continue;
        }
        // SHORT, count 1: the value sits in the entry's first two bytes.
        let is_short = u16_at(entry.checked_add(2)?)? == 3;
        let one = u32_at(tiff, entry.checked_add(4)?, big_endian)? == 1;
        let value = u16_at(entry.checked_add(8)?)?;
        return (is_short && one && (2..=8).contains(&value)).then_some(value);
    }
    None
}

/// An APP1 segment with an Exif holding only `orientation`: a big-endian
/// TIFF header and an IFD0 with one SHORT entry (Exif 2.32 §4.5.4, §4.6.2).
/// 36 bytes.
fn orientation_exif(orientation: u16) -> [u8; 36] {
    let [hi, lo] = orientation.to_be_bytes();
    [
        0xFF, APP1, 0x00, 0x22, b'E', b'x', b'i', b'f', 0, 0, // APP1, length 34, "Exif\0\0"
        b'M', b'M', 0x00, 0x2A, 0, 0, 0, 8, // big-endian TIFF, IFD0 at 8
        0, 1, // one entry
        0x01, 0x12, 0, 3, 0, 0, 0, 1, hi, lo, 0, 0, // Orientation, SHORT, 1, the value
        0, 0, 0, 0, // no next IFD
    ]
}

// ---------------------------------------------------------------- PNG

/// Chunks that are part of the image (PNG Third Edition §4.4, §11; APNG's
/// acTL, fcTL, fdAT): copied byte for byte, so their CRCs stay right. Other
/// ancillary chunks are dropped: text (tEXt, zTXt, iTXt), eXIf, tIME and any
/// this doesn't know. A critical chunk this doesn't know is kept, since the
/// image can't be shown without it.
const PNG_KEPT: [&[u8; 4]; 18] = [
    b"IHDR", b"PLTE", b"IDAT", b"IEND", b"tRNS", b"gAMA", b"cHRM", b"sRGB", b"iCCP", b"sBIT",
    b"pHYs", b"acTL", b"fcTL",
    b"fdAT", // Colour and display chunks: they change how it looks.
    b"bKGD", b"cICP", b"mDCv", b"cLLi",
];

/// The largest chunk length PNG allows (§5.3).
const PNG_MAX_LENGTH: usize = 0x7FFF_FFFF;

/// A PNG's chunks that are part of the image, up to its IEND.
fn png(bytes: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(bytes.len());
    out.extend_from_slice(PNG_SIGNATURE);
    let mut pos = PNG_SIGNATURE.len();
    let mut first = true;
    loop {
        let length = usize::try_from(u32_at(bytes, pos, true)?).ok()?;
        if length > PNG_MAX_LENGTH {
            return None;
        }
        let kind: &[u8; 4] = bytes
            .get(pos.checked_add(4)?..pos.checked_add(8)?)?
            .try_into()
            .ok()?;
        // Length, type, data and CRC.
        let end = pos.checked_add(12)?.checked_add(length)?;
        let chunk = bytes.get(pos..end)?;
        if first && kind != b"IHDR" {
            return None;
        }
        first = false;
        let critical = kind.first().is_some_and(|b| b & 0x20 == 0);
        if critical || PNG_KEPT.contains(&kind) {
            out.extend_from_slice(chunk);
        }
        pos = end;
        if kind == b"IEND" {
            return Some(out);
        }
    }
}

// ---------------------------------------------------------------- WebP

/// The VP8X flags (RFC 9649 §2.7) of the chunks this drops.
const VP8X_EXIF: u8 = 0x08;
const VP8X_XMP: u8 = 0x04;

/// A WebP's chunks that are part of the image (RFC 9649 §2.5-2.7), with
/// the Exif and XMP chunks and their VP8X flags gone and the RIFF size
/// written again.
fn webp(bytes: &[u8]) -> Option<Vec<u8>> {
    let size = usize::try_from(u32_at(bytes, 4, false)?).ok()?;
    // The RIFF size counts from "WEBP" (§2.4).
    let end = size.checked_add(8)?;
    if end > bytes.len() || size < 4 {
        return None;
    }
    let mut chunks = Vec::with_capacity(end);
    let mut pos = 12usize;
    while pos < end {
        let fourcc = bytes.get(pos..pos.checked_add(4)?)?;
        let length = usize::try_from(u32_at(bytes, pos.checked_add(4)?, false)?).ok()?;
        let data_at = pos.checked_add(8)?;
        // Odd sizes are padded with a zero byte (§2.4).
        let padded = data_at.checked_add(length)?.checked_add(length & 1)?;
        if padded > end {
            return None;
        }
        let chunk = bytes.get(pos..padded)?;
        match fourcc {
            b"VP8X" => {
                if length < 10 {
                    return None;
                }
                let flags = *chunk.get(8)?;
                chunks.extend_from_slice(chunk.get(..8)?);
                chunks.push(flags & !(VP8X_EXIF | VP8X_XMP));
                chunks.extend_from_slice(chunk.get(9..)?);
            }
            b"VP8 " | b"VP8L" | b"ALPH" | b"ANIM" | b"ANMF" | b"ICCP" => {
                chunks.extend_from_slice(chunk);
            }
            // EXIF, "XMP " and chunks this doesn't know.
            _ => {}
        }
        pos = padded;
    }
    let riff_size = u32::try_from(chunks.len().checked_add(4)?).ok()?;
    let mut out = Vec::with_capacity(chunks.len().checked_add(12)?);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&riff_size.to_le_bytes());
    out.extend_from_slice(b"WEBP");
    out.extend_from_slice(&chunks);
    Some(out)
}

#[cfg(test)]
#[path = "image_meta/tests.rs"]
mod tests;
