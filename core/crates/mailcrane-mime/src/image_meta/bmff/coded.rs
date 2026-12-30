//! User data inside a picture's coded bytes (#3241).
//!
//! An encoder can write data that isn't the picture into the bitstream: in
//! HEVC, AVC and VVC a user data SEI message (ITU-T H.265 and H.264 Annex D,
//! H.274), in AV1 a metadata OBU (AV1 specification §5.8). Nothing here is
//! taken out, since that would change the coded picture: the file is only
//! marked as not checked in full.
//!
//! Only what is known to hold no details passes: the picture data and its
//! parameter sets, which this doesn't read, padding that is only filler, and
//! messages of a few defined types that are numbers (mastering display,
//! content light level, a picture hash). User data registered under ITU-T
//! T.35 (payload type 4) or unregistered (5) doesn't, apart from two kinds:
//! HDR10+ tone mapping and the settings x265 writes into every file it makes.
//! Nor do a message with text or a clock time in it, and the types left to
//! applications or reserved, which can hold anything.

use super::Reader;

/// How an item's bytes are coded, by its type.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub(super) enum Codec {
    Hevc,
    Avc,
    Vvc,
    Av1,
}

impl Codec {
    /// The codec of a coded item type (ISO/IEC 23008-12 Annexes B, E and L,
    /// and the AV1 Image File Format §2.1).
    pub(super) fn of_item(kind: &[u8]) -> Option<Self> {
        match kind {
            b"hvc1" | b"hvt1" | b"lhv1" => Some(Self::Hevc),
            b"avc1" => Some(Self::Avc),
            b"vvc1" => Some(Self::Vvc),
            b"av01" => Some(Self::Av1),
            _ => None,
        }
    }

    /// The codec a decoder configuration property is for.
    pub(super) fn of_config(kind: &[u8]) -> Option<Self> {
        match kind {
            b"hvcC" | b"lhvC" => Some(Self::Hevc),
            b"avcC" => Some(Self::Avc),
            b"vvcC" => Some(Self::Vvc),
            b"av1C" => Some(Self::Av1),
            _ => None,
        }
    }
}

/// The UUID of the message x265 writes its version and options in
/// (`source/encoder/encoder.cpp`, `SEIuserDataUnregistered`).
const X265_INFO: [u8; 16] = [
    0x2C, 0xA2, 0xDE, 0x09, 0xB5, 0x17, 0x47, 0xDB, 0xBB, 0x55, 0xA4, 0xFE, 0x7F, 0xC2, 0xFC, 0x4E,
];

/// How HDR10+ (SMPTE ST 2094-40) data under ITU-T T.35 starts: country 0xB5
/// (United States), provider 0x003C, provider code 1, application 4.
const HDR10_PLUS: [u8; 6] = [0xB5, 0x00, 0x3C, 0x00, 0x01, 0x04];

/// Reads a decoder configuration property: how many bytes wide the length
/// before each NAL unit is (0 for AV1, which has none). `None` when it can't
/// be read to its end, or a NAL unit or OBU in it holds user data.
pub(super) fn config(kind: &[u8], payload: &[u8]) -> Option<usize> {
    let mut r = Reader::new(payload);
    let codec = Codec::of_config(kind)?;
    let width = match kind {
        // ISO/IEC 14496-15 §8.3.2.1 (hvcC) and §9.6.3 (lhvC): both end in the
        // length size and arrays of NAL units.
        b"hvcC" | b"lhvC" => {
            r.take(if kind == b"hvcC" { 21 } else { 4 })?;
            let width = length_size(byte(&mut r)?);
            for _ in 0..byte(&mut r)? {
                r.take(1)?; // the NAL unit type, which each unit repeats
                let count = r.u16()?;
                config_nals(&mut r, codec, count)?;
            }
            width
        }
        // §5.3.3.1. The last part is there in the high profiles only.
        b"avcC" => {
            r.take(4)?;
            let width = length_size(byte(&mut r)?);
            let count = byte(&mut r)? & 0x1F;
            config_nals(&mut r, codec, u16::from(count))?;
            let count = byte(&mut r)?;
            config_nals(&mut r, codec, u16::from(count))?;
            if !r.done() {
                r.take(3)?;
                let count = byte(&mut r)?;
                config_nals(&mut r, codec, u16::from(count))?;
            }
            width
        }
        b"vvcC" => vvc_config(&mut r)?,
        // AV1 Codec ISO Media File Format Binding §2.3.3.
        b"av1C" => {
            r.take(4)?;
            return obus_are_clean(r.take(payload.len().checked_sub(4)?)?).then_some(0);
        }
        _ => return None,
    };
    r.done().then_some(width)
}

/// A `vvcC` box's payload (ISO/IEC 14496-15 §11.2.4.2), a full box.
fn vvc_config(r: &mut Reader) -> Option<usize> {
    r.take(4)?;
    let flags = byte(r)?;
    let width = length_size(flags.wrapping_shr(1));
    if flags & 1 == 1 {
        let sublayers = r.u16()?.wrapping_shr(4) & 7;
        r.take(1)?; // bit depth
        let constraints = byte(r)? & 0x3F;
        r.take(2)?; // profile, tier and level
        r.take(usize::from(constraints))?;
        if sublayers > 1 {
            let present = byte(r)?;
            let used = 0xFFu8.wrapping_shl(9u32.saturating_sub(u32::from(sublayers)));
            r.take(usize::try_from((present & used).count_ones()).ok()?)?;
        }
        let profiles = usize::from(byte(r)?);
        r.take(profiles.checked_mul(4)?)?;
        r.take(6)?; // width, height and frame rate
    }
    for _ in 0..byte(r)? {
        // Operating point and decoding capability units come alone.
        let count = match byte(r)? & 0x1F {
            12 | 13 => 1,
            _ => r.u16()?,
        };
        config_nals(r, Codec::Vvc, count)?;
    }
    Some(width)
}

/// `lengthSizeMinusOne`, in a byte's last two bits.
fn length_size(bits: u8) -> usize {
    usize::from(bits & 3).saturating_add(1)
}

fn byte(r: &mut Reader) -> Option<u8> {
    r.take(1)?.first().copied()
}

/// Reads `count` NAL units with 16-bit lengths, `None` when one holds user
/// data.
fn config_nals(r: &mut Reader, codec: Codec, count: u16) -> Option<()> {
    for _ in 0..count {
        let len = usize::from(r.u16()?);
        nal_is_clean(codec, r.take(len)?).then_some(())?;
    }
    Some(())
}

/// Whether an item's coded bytes hold no user data. `width` is what
/// [`config`] gave for the item. `false` too when they can't be read to their
/// end.
pub(super) fn is_clean(codec: Codec, width: usize, data: &[u8]) -> bool {
    match codec {
        Codec::Av1 => obus_are_clean(data),
        _ => nals_are_clean(codec, width, data),
    }
}

/// ISO/IEC 14496-15 §4.3.3: each NAL unit after its length.
fn nals_are_clean(codec: Codec, width: usize, data: &[u8]) -> bool {
    let mut r = Reader::new(data);
    while !r.done() {
        let nal = r
            .uint(width)
            .and_then(|len| usize::try_from(len).ok())
            .and_then(|len| r.take(len));
        if width == 0 || !nal.is_some_and(|nal| nal_is_clean(codec, nal)) {
            return false;
        }
    }
    true
}

fn nal_is_clean(codec: Codec, nal: &[u8]) -> bool {
    // H.265 §7.3.1.2 and Table 7-1, H.264 §7.3.1 and Table 7-1, H.266
    // §7.3.1.2 and Table 5.
    let (unit, payload) = match (codec, nal) {
        (Codec::Hevc, [a, _, payload @ ..]) => {
            let unit = match a.wrapping_shr(1) & 0x3F {
                0..=9 | 16..=21 | 32..=34 => Unit::Picture,
                35..=37 => Unit::Delimiter,
                38 => Unit::Filler,
                39 | 40 => Unit::Sei,
                _ => Unit::Other,
            };
            (unit, payload)
        }
        (Codec::Avc, [a, payload @ ..]) => {
            let unit = match a & 0x1F {
                1..=5 | 7 | 8 | 13..=15 | 19..=21 => Unit::Picture,
                9..=11 => Unit::Delimiter,
                12 => Unit::Filler,
                6 => Unit::Sei,
                _ => Unit::Other,
            };
            (unit, payload)
        }
        (Codec::Vvc, [_, b, payload @ ..]) => {
            let unit = match b.wrapping_shr(3) {
                0..=3 | 7..=10 | 12..=19 => Unit::Picture,
                20..=22 => Unit::Delimiter,
                25 => Unit::Filler,
                23 | 24 => Unit::Sei,
                _ => Unit::Other,
            };
            (unit, payload)
        }
        _ => return false,
    };
    match unit {
        Unit::Picture => true,
        // An access unit delimiter has a few bits, the ends of a sequence and
        // of the bitstream none.
        Unit::Delimiter => payload.len() <= 1,
        // H.265 §7.3.2.8: 0xFF bytes and the stop bit.
        Unit::Filler => {
            matches!(payload, [fill @ .., 0x80] if fill.iter().all(|&b| b == 0xFF))
        }
        Unit::Sei => sei_is_clean(codec, payload).unwrap_or(false),
        Unit::Other => false,
    }
}

/// What a NAL unit is, by its type.
enum Unit {
    /// Slices and parameter sets.
    Picture,
    Delimiter,
    Filler,
    Sei,
    /// Reserved, or left to applications: it can hold anything.
    Other,
}

/// Whether an SEI unit's messages (H.265 §7.3.2.4 and §7.3.5; the same in
/// H.264 and H.266) all hold no details, or `None` when they can't be read.
fn sei_is_clean(codec: Codec, escaped: &[u8]) -> Option<bool> {
    let rbsp = unescape(escaped);
    // It ends in a stop bit, here always a whole byte, and maybe zeros.
    let end = rbsp.iter().rposition(|&b| b != 0)?;
    if rbsp.get(end) != Some(&0x80) {
        return None;
    }
    let mut r = Reader::new(rbsp.get(..end)?);
    while !r.done() {
        let kind = sei_number(&mut r)?;
        let size = sei_number(&mut r)?;
        let payload = r.take(size)?;
        let clean = match kind {
            4 => payload.starts_with(&HDR10_PLUS),
            5 => payload.starts_with(&X265_INFO),
            // Buffering period, film grain, frame packing, display
            // orientation, mastering display, content light level, transfer
            // characteristics, ambient viewing environment and content colour
            // volume.
            0 | 19 | 45 | 47 | 137 | 144 | 147 | 148 | 149 => true,
            // Picture timing (in H.264 it can hold a clock time), parameter
            // sets, decoding unit, picture hash and alpha channel.
            1 | 129 | 130 | 132 | 165 => codec != Codec::Avc,
            // Recovery point and tone mapping, which are H.264's and H.265's.
            6 | 23 => codec != Codec::Vvc,
            // Among the rest are a time code (136), labels (202) and nested
            // messages (30, 37 and 133), which this doesn't read.
            _ => false,
        };
        if !clean {
            return Some(false);
        }
    }
    Some(true)
}

/// An SEI payload type or size: 255 for each 0xFF byte, and the byte after.
fn sei_number(r: &mut Reader) -> Option<usize> {
    let mut n = 0usize;
    loop {
        let b = byte(r)?;
        n = n.checked_add(usize::from(b))?;
        if b != 0xFF {
            return Some(n);
        }
    }
}

/// The bytes without the 3 an encoder puts after two zeros (H.265 §7.4.2).
fn unescape(escaped: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(escaped.len());
    let mut zeros = 0u8;
    for &b in escaped {
        if zeros >= 2 && b == 3 {
            zeros = 0;
            continue;
        }
        zeros = if b == 0 { zeros.saturating_add(1) } else { 0 };
        out.push(b);
    }
    out
}

/// Whether no OBU in `data` (AV1 specification §5.3) can hold details. One with
/// no size of its own runs to the end.
fn obus_are_clean(data: &[u8]) -> bool {
    let mut r = Reader::new(data);
    while !r.done() {
        if !obu_is_clean(&mut r).unwrap_or(false) {
            return false;
        }
    }
    true
}

fn obu_is_clean(r: &mut Reader) -> Option<bool> {
    let header = byte(r)?;
    if header & 0x80 != 0 {
        return None;
    }
    if header & 4 != 0 {
        r.take(1)?; // the layer
    }
    let len = if header & 2 != 0 {
        usize::try_from(leb128(r)?).ok()?
    } else {
        r.bytes.len().checked_sub(r.pos)?
    };
    let payload = r.take(len)?;
    // The types of §6.2.2.
    match header.wrapping_shr(3) & 0x0F {
        // Sequence header, frame headers, tiles and frames.
        1 | 3 | 4 | 6..=8 => return Some(true),
        // A temporal delimiter is empty.
        2 => return Some(payload.is_empty()),
        5 => {}
        // Padding may be any bytes: only zeros and the stop bit pass.
        15 => {
            let fill = payload.strip_suffix(&[0x80]).unwrap_or(payload);
            return Some(fill.iter().all(|&b| b == 0));
        }
        _ => return Some(false),
    }
    let mut metadata = Reader::new(payload);
    Some(match leb128(&mut metadata)? {
        // Light level, mastering display and scalability (§6.7.1).
        1..=3 => true,
        4 => payload.get(metadata.pos..)?.starts_with(&HDR10_PLUS),
        // 5 is a time code, 6 to 31 are private, and 0 and the rest reserved.
        _ => false,
    })
}

/// AV1 specification §4.10.5: 7 bits a byte, the least first, 8 bytes at most.
fn leb128(r: &mut Reader) -> Option<u64> {
    let mut value = 0u64;
    for shift in (0u32..56).step_by(7) {
        let b = byte(r)?;
        value |= u64::from(b & 0x7F).checked_shl(shift)?;
        if b & 0x80 == 0 {
            return Some(value);
        }
    }
    None
}

#[cfg(test)]
#[path = "coded_tests.rs"]
mod tests;
