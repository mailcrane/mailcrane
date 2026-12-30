//! Removing location, camera and owner details from photos before they leave
//! the device (#3013).
//!
//! [`strip_photo_details`] copies a JPEG, PNG or WebP image with its pixels,
//! colour profile and orientation, and leaves out everything else a camera or
//! an editor writes: Exif (GPS, make and model, owner, the embedded
//! thumbnail), XMP, IPTC, comments, text chunks and bytes after the image.
//! A HEIC, HEIF or AVIF photo loses its Exif and XMP items and its movie's
//! user data the same way (`bmff`, #3024).
//! The format comes from the file's first bytes, never from its name or
//! declared type, and the bytes are hostile: every length is checked against
//! what is left, nothing indexes or overflows, and the copy is never more
//! than [`MAX_GROWTH`] bytes larger than the input.

#![deny(clippy::indexing_slicing, clippy::arithmetic_side_effects)]

use std::fmt;

mod bmff;

/// Whether a file holds details [`strip_photo_details`] would remove, for
/// the app to show next to an attachment (#3023).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PhotoDetails {
    /// An image with details that sending removes.
    Has,
    /// Nothing to remove: an image without them, or not an image.
    Clean,
    /// It couldn't be checked in full: it starts like an image but couldn't
    /// be read, it's laid out in a way this doesn't follow (such as a HEIC
    /// whose items are in another file), or it holds data of a kind this
    /// doesn't know. Sending still removes the details it does know
    /// ([`Stripped::Partly`]).
    Unreadable,
}

/// What [`strip_photo_details`] made of a file.
#[derive(Clone, PartialEq, Eq)]
pub enum Stripped {
    /// The image without its details: send these bytes.
    Removed(Vec<u8>),
    /// The image without the details this knows, but with data left in it
    /// that could be details too (a HEIF item or property of an unknown type,
    /// #3237, or user data inside the coded picture, #3241):
    /// send these bytes, but don't say the photo is clean.
    Partly(Vec<u8>),
    /// Nothing to remove: send the file as it is.
    Clean,
    /// It starts like an image but couldn't be read, or it's laid out in a
    /// way this doesn't follow, or it holds data of an unknown kind and no
    /// details this knows: there is nothing this can take out, so send it as
    /// it is (the user chose to attach it).
    Unreadable,
}

// Only the length: the bytes are the user's photo.
impl fmt::Debug for Stripped {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Removed(bytes) => write!(f, "Removed({} bytes)", bytes.len()),
            Self::Partly(bytes) => write!(f, "Partly({} bytes)", bytes.len()),
            Self::Clean => f.write_str("Clean"),
            Self::Unreadable => f.write_str("Unreadable"),
        }
    }
}

/// The most a stripped copy can grow: the Exif that keeps a photo's
/// orientation (36 bytes in a JPEG, 38 in a PNG, 34 in a WebP), when its own
/// was smaller.
pub const MAX_GROWTH: usize = 40;

/// `bytes` without their location, camera and owner details, or why it
/// can't be.
pub fn strip_photo_details(bytes: &[u8]) -> Stripped {
    let checked = |out| (out, true);
    let out = match kind(bytes) {
        Kind::Jpeg => jpeg(bytes).map(checked),
        Kind::Png => png(bytes).map(checked),
        Kind::Webp => webp(bytes).map(checked),
        Kind::Heif => bmff::strip(bytes),
        Kind::Other => return Stripped::Clean,
    };
    match out {
        None => Stripped::Unreadable,
        Some((out, true)) if out == bytes => Stripped::Clean,
        Some((out, true)) => Stripped::Removed(out),
        Some((out, false)) if out == bytes => Stripped::Unreadable,
        Some((out, false)) => Stripped::Partly(out),
    }
}

/// Whether `bytes` hold details that sending removes, or couldn't be checked
/// in full.
pub fn photo_details_status(bytes: &[u8]) -> PhotoDetails {
    match strip_photo_details(bytes) {
        Stripped::Removed(_) => PhotoDetails::Has,
        Stripped::Clean => PhotoDetails::Clean,
        Stripped::Partly(_) | Stripped::Unreadable => PhotoDetails::Unreadable,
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

/// HEIF and AVIF brands (ISO/IEC 23008-12 Annex B, AV1 Image File Format
/// §6), as an `ftyp`'s major or compatible brand.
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
    } else if bmff::sniff(bytes) {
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
        // JFIF, written again without its thumbnail (`jfif`); a JFXX
        // thumbnail is dropped.
        APP0 => data.starts_with(b"JFIF\0"),
        // ICC.1 Annex B.4; the MPF index (CIPA DC-007) and others are dropped.
        APP2 => data.starts_with(b"ICC_PROFILE\0"),
        // Adobe TN 5116: says whether a 3- or 4-channel image is YCC or CMYK.
        APP14 => data.starts_with(b"Adobe"),
        // Exif and XMP (APP1), IPTC (APP13) and every other application segment.
        _ if (APP0..=0xEF).contains(&code) => false,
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
        // Stray bytes before a marker are skipped and dropped, as libjpeg's
        // `next_marker` does ("extraneous bytes before marker"): decoders show
        // such a photo, so it must lose its details too (#3039 review).
        while *bytes.get(pos)? != 0xFF {
            pos = pos.checked_add(1)?;
        }
        // Fill bytes before a marker (T.81 B.1.1.2) are dropped.
        while *bytes.get(pos)? == 0xFF {
            pos = pos.checked_add(1)?;
        }
        let code = *bytes.get(pos)?;
        pos = pos.checked_add(1)?;
        // FF 00 outside a scan is not a marker: stray too.
        if code == 0x00 {
            continue;
        }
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
        // A second SOI is not one image.
        if code == 0xD8 {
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
        if code == APP0 && data.starts_with(b"JFIF\0") {
            out.extend_from_slice(&jfif(segment));
        } else if keep_segment(code, data) {
            out.extend_from_slice(&[0xFF, code]);
            out.extend_from_slice(segment);
        }
        pos = end;
        if code == SOS {
            let scan_end = scan_end(bytes, pos);
            let scan = bytes.get(pos..scan_end)?;
            pos = scan_end;
            // Cut off in its scan (an interrupted save or download): the
            // image as far as it goes, its details still removed, and an
            // EOI. A trailing FF is half a marker, so stripping this copy
            // again gives it back unchanged.
            if pos >= bytes.len() {
                let len = scan
                    .iter()
                    .rposition(|&b| b != 0xFF)
                    .map_or(0, |i| i.saturating_add(1));
                out.extend_from_slice(scan.get(..len)?);
                out.extend_from_slice(&[0xFF, EOI]);
                break;
            }
            out.extend_from_slice(scan);
        }
    }
    if let Some(value) = orientation {
        let at = exif_at?;
        out.splice(at..at, orientation_exif(value));
    }
    Some(out)
}

/// A JFIF APP0 segment (`FF E0` and its length onwards) as JFIF 1.02 §B.2
/// lays it out, without the RGB thumbnail it may carry, which can show the
/// photo before it was cropped or edited. One no longer than 16 bytes can't
/// hold a thumbnail and is copied as it is, so the copy never grows, however
/// many short JFIF segments a file has (#3039 review).
fn jfif(segment: &[u8]) -> Vec<u8> {
    // "JFIF\0", version, units and densities; then no thumbnail (0 x 0).
    let fields = segment.get(2..14).filter(|_| segment.len() > 16);
    let Some(fields) = fields else {
        let mut out = vec![0xFF, APP0];
        out.extend_from_slice(segment);
        return out;
    };
    let mut out = vec![0xFF, APP0, 0x00, 0x10];
    out.extend_from_slice(fields);
    out.extend_from_slice(&[0, 0]);
    out
}

/// Where the entropy-coded data that starts at `from` ends: at the first
/// marker that isn't a stuffed zero (`FF 00`) or a restart (T.81 B.1.1.5,
/// F.1.2.3), or its fill bytes; or at the end of a file cut off in it.
fn scan_end(bytes: &[u8], from: usize) -> usize {
    let mut pos = from;
    loop {
        let Some(at) = bytes
            .get(pos..)
            .and_then(|rest| rest.iter().position(|&b| b == 0xFF))
            .and_then(|ff| pos.checked_add(ff))
        else {
            return bytes.len();
        };
        match at.checked_add(1).and_then(|next| bytes.get(next)) {
            Some(0x00 | 0xD0..=0xD7) => pos = at.saturating_add(2),
            Some(_) => return at,
            None => return bytes.len(),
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

/// A TIFF structure holding only `orientation`: a big-endian header and an
/// IFD0 with one SHORT entry (Exif 2.32 §4.5.2, §4.6.2). 26 bytes.
fn orientation_tiff(orientation: u16) -> [u8; 26] {
    let [hi, lo] = orientation.to_be_bytes();
    [
        b'M', b'M', 0x00, 0x2A, 0, 0, 0, 8, // big-endian TIFF, IFD0 at 8
        0, 1, // one entry
        0x01, 0x12, 0, 3, 0, 0, 0, 1, hi, lo, 0, 0, // Orientation, SHORT, 1, the value
        0, 0, 0, 0, // no next IFD
    ]
}

/// An APP1 segment with an Exif holding only `orientation` (Exif 2.32
/// §4.5.4). 36 bytes.
fn orientation_exif(orientation: u16) -> Vec<u8> {
    // APP1, length 34, "Exif\0\0".
    let mut out = vec![0xFF, APP1, 0x00, 0x22, b'E', b'x', b'i', b'f', 0, 0];
    out.extend_from_slice(&orientation_tiff(orientation));
    out
}

// ---------------------------------------------------------------- PNG

/// Chunks that are part of the image (PNG Third Edition §4.4, §11; APNG's
/// acTL, fcTL, fdAT): copied byte for byte, so their CRCs stay right. Other
/// ancillary chunks are dropped: text (tEXt, zTXt, iTXt), eXIf, tIME and any
/// this doesn't know. A critical chunk this doesn't know is kept, since the
/// image can't be shown without it.
///
/// The HDR chunks go by their names in the Recommendation (`mDCV`, `cLLI`)
/// and in its drafts (`mDCv`, `cLLi`), which files were written with.
const PNG_KEPT: [&[u8; 4]; 20] = [
    b"IHDR", b"PLTE", b"IDAT", b"IEND", b"tRNS", b"gAMA", b"cHRM", b"sRGB", b"iCCP", b"sBIT",
    b"pHYs", b"acTL", b"fcTL", b"fdAT",
    // Colour and display chunks: they change how it looks.
    b"bKGD", b"cICP", b"mDCV", b"cLLI", b"mDCv", b"cLLi",
];

/// The largest chunk length PNG allows (§5.3).
const PNG_MAX_LENGTH: usize = 0x7FFF_FFFF;

/// A PNG's chunks that are part of the image, up to its IEND, with an
/// eXIf holding only the orientation when it isn't 1.
fn png(bytes: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(bytes.len());
    out.extend_from_slice(PNG_SIGNATURE);
    let mut pos = PNG_SIGNATURE.len();
    let mut first = true;
    let mut orientation = None;
    // Right after IHDR: before IDAT, as eXIf must be (PNG Third Edition
    // §5.6), and at the same place when a stripped file is stripped again.
    let mut exif_at = None;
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
        if kind == b"eXIf" && orientation.is_none() {
            // Some writers put Exif's own "Exif\0\0" header first, as in WebP.
            orientation = chunk
                .get(8..chunk.len().saturating_sub(4))
                .and_then(|data| exif_orientation(data.strip_prefix(b"Exif\0\0").unwrap_or(data)));
        }
        let critical = kind.first().is_some_and(|b| b & 0x20 == 0);
        if critical || PNG_KEPT.contains(&kind) {
            out.extend_from_slice(chunk);
        }
        if kind == b"IHDR" {
            exif_at = Some(out.len());
        }
        pos = end;
        if kind == b"IEND" {
            if let (Some(value), Some(at)) = (orientation, exif_at) {
                out.splice(at..at, png_chunk(b"eXIf", &orientation_tiff(value)));
            }
            return Some(out);
        }
    }
}

/// A PNG chunk: length, type, data and the CRC of type and data (§5.3).
fn png_chunk(kind: &[u8; 4], data: &[u8]) -> Vec<u8> {
    let length = u32::try_from(data.len()).unwrap_or(u32::MAX);
    let mut out = Vec::with_capacity(data.len().saturating_add(12));
    out.extend_from_slice(&length.to_be_bytes());
    out.extend_from_slice(kind);
    out.extend_from_slice(data);
    let crc = crc32(out.get(4..).unwrap_or_default());
    out.extend_from_slice(&crc.to_be_bytes());
    out
}

/// The CRC-32 PNG uses (ISO 3309, PNG Third Edition Annex D), bit by bit:
/// only ever over a few dozen bytes.
fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = u32::MAX;
    for &byte in bytes {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            let low = crc & 1;
            crc = crc.wrapping_shr(1) ^ (0xEDB8_8320 & 0u32.wrapping_sub(low));
        }
    }
    !crc
}

// ---------------------------------------------------------------- WebP

/// The VP8X flags (RFC 9649 §2.7) of the chunks this drops.
const VP8X_EXIF: u8 = 0x08;
const VP8X_XMP: u8 = 0x04;

/// A WebP's chunks that are part of the image (RFC 9649 §2.5-2.7), with
/// the Exif and XMP chunks and their VP8X flags gone and the RIFF size
/// written again. An Orientation other than 1 is kept in an Exif chunk of
/// its own, last, with the VP8X Exif flag set again.
fn webp(bytes: &[u8]) -> Option<Vec<u8>> {
    let size = usize::try_from(u32_at(bytes, 4, false)?).ok()?;
    // The RIFF size counts from "WEBP" (§2.4).
    let end = size.checked_add(8)?;
    if end > bytes.len() || size < 4 {
        return None;
    }
    let mut chunks = Vec::with_capacity(end);
    let mut pos = 12usize;
    let mut orientation = None;
    // Where the VP8X flags byte is in `chunks`.
    let mut flags_at = None;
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
                flags_at = flags_at.or(Some(chunks.len()));
                chunks.push(flags & !(VP8X_EXIF | VP8X_XMP));
                chunks.extend_from_slice(chunk.get(9..)?);
            }
            b"VP8 " | b"VP8L" | b"ALPH" | b"ANIM" | b"ANMF" | b"ICCP" => {
                chunks.extend_from_slice(chunk);
            }
            b"EXIF" if orientation.is_none() => {
                // The TIFF structure, though some writers put Exif's own
                // "Exif\0\0" header first.
                let data = chunk.get(8..length.checked_add(8)?)?;
                orientation = exif_orientation(data.strip_prefix(b"Exif\0\0").unwrap_or(data));
            }
            // EXIF, "XMP " and chunks this doesn't know.
            _ => {}
        }
        pos = padded;
    }
    // An Exif chunk needs the extended format's VP8X (§2.7).
    if let (Some(value), Some(at)) = (orientation, flags_at) {
        let tiff = orientation_tiff(value);
        chunks.extend_from_slice(b"EXIF");
        chunks.extend_from_slice(&u32::try_from(tiff.len()).ok()?.to_le_bytes());
        chunks.extend_from_slice(&tiff);
        *chunks.get_mut(at)? |= VP8X_EXIF;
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
