//! HEIC, HEIF and AVIF photos without their Exif and XMP (#3024).
//!
//! These are ISO base media files (ISO/IEC 14496-12): a tree of boxes. A
//! still image's details aren't in a box of their own. Like the image, they
//! are items of the top-level `meta` box (HEIF, ISO/IEC 23008-12): an `infe`
//! in `iinf` gives each item's type, `iloc` says where its bytes are (in
//! `mdat`, or in `meta`'s own `idat`), and `iref` and `ipma` tie items to
//! each other and to their properties. An Exif item (type `Exif`) or an XMP
//! item (type `mime`, content type `application/rdf+xml`) is taken out of all
//! four, its bytes out of `mdat` or `idat`, and every `iloc` offset and
//! `stco` or `co64` chunk offset that moves is written again. Rotation and
//! mirroring are the `irot` and `imir` properties in `ipco`, copied as they
//! are, so the photo shows the same way up without any Exif. The items that
//! stay lose their names, which are free text, and any bytes after them
//! (#3239).
//!
//! An image sequence's movie (`moov`: a burst, or a photo with a video
//! track) loses its user data (`udta`) and metadata (`meta`) boxes, where a
//! location is kept, and the dates in its headers. Top-level `free`, `skip`,
//! `wide`, `uuid` and `jumb` boxes, which the image doesn't need but which
//! can hold old details, are dropped. The movie's frames themselves are
//! copied without looking into their bitstream, unlike the items.
//!
//! An item whose bytes could be details, but which this can't tell (of a type
//! it doesn't know, a `mime` item that isn't XMP, a `uri ` item, a `jpeg` item
//! with details of its own, one `iloc` places but `iinf` doesn't list), is
//! kept, since the picture may need it, and the copy is marked as not checked
//! in full (#3237). So are a property it doesn't know, such as a `udes`
//! description (#3240), and a coded picture with user data in its bitstream
//! (`coded`, #3241), and a grid or an identity image with bytes past its own
//! fields. The Exif and XMP items still go.
//!
//! Anything else this can't follow (a box it doesn't know, a timed metadata
//! track, bytes in `mdat` or `idat` that no item or track chunk claims, an
//! item whose bytes are in another file or built by `iloc` construction
//! method 2, a reference into the removed bytes, a size past its container)
//! makes it `None`: no copy can be written safely.

use std::collections::{BTreeMap, BTreeSet};

use super::{jpeg, u32_at, HEIF_BRANDS};

mod coded;

use coded::Codec;

/// The most items, extents, references and boxes in one container this
/// reads: a phone's photo has a few dozen at most (a grid of tiles).
const MAX_ITEMS: usize = 4096;

/// How many times the file's length `coded_are_clean` reads at most, all
/// items together: a tile or a layer can be part of another item's bytes.
const CODED_READS: usize = 4;

/// The top-level boxes this drops: nothing in them is part of the image.
const DROPPED_TOP: [&[u8; 4]; 5] = [b"free", b"skip", b"wide", b"uuid", b"jumb"];

/// The boxes in `meta` this drops: XML (XMP), padding and vendor boxes.
const DROPPED_META: [&[u8; 4]; 7] = [
    b"xml ", b"bxml", b"free", b"skip", b"uuid", b"keys", b"ilst",
];

/// The boxes in `meta` this reads or copies; any other makes the file
/// unreadable, since it could hold details.
const KNOWN_META: [&[u8; 4]; 9] = [
    b"hdlr", b"pitm", b"iloc", b"iinf", b"iref", b"iprp", b"idat", b"dinf", b"grpl",
];

/// The item types that are pictures; the bytes of any other but `Exif` and
/// XMP could be details (a `uri ` item, ISO/IEC 14496-12 §8.11.6, holds
/// whatever its URI says), so the photo isn't checked in full.
///
/// A `jpeg` item is a whole JPEG, which can hold an Exif segment or a comment
/// of its own: it's a picture only when it holds none (`Item::Jpeg`). `j2k1`
/// (JPEG 2000) and `evc1` (EVC) are left out on purpose, since their coded
/// bytes can hold a comment or user data that this doesn't look for. HEVC,
/// AVC, VVC and AV1 pictures are looked into (`coded`), and a grid or an
/// identity image may hold only its own fields (`derived_are_clean`). The bytes
/// of the other types aren't looked at (#3251).
const KNOWN_ITEMS: [&[u8; 4]; 14] = [
    // Coded images: HEVC (whole, tile and layered), AVC, VVC and masks
    // (ISO/IEC 23008-12), AV1 (AVIF) and uncompressed (ISO/IEC 23001-17).
    b"hvc1", b"hvt1", b"lhv1", b"avc1", b"vvc1", b"mski", b"av01", b"unci",
    // Derived images: grid, overlay, identity, tone map (a gain map) and
    // colour format enhancement (ISO/IEC 23008-12), sample transform (AVIF).
    b"grid", b"iovl", b"iden", b"tmap", b"cfen", b"sato",
];

/// The item properties (`ipco`'s boxes) that describe a picture. Any other
/// can hold details, so the photo isn't checked in full: a `udes` user
/// description or an `altt` text (written text), an `itai` or `taic` clock
/// time, a `crtt` or `mdft` date, a `uuid` box (anything), and a `jpgC` or
/// `j2kH` header (a JPEG's or JPEG 2000's own segments). Padding is left out
/// too, unless it's all zeros (`is_padding`).
const KNOWN_PROPERTIES: [&[u8; 4]; 34] = [
    // How the items are coded: HEVC and its layers, AVC, VVC and AV1, whose
    // NAL units or OBUs are read as well (`coded::config`), and masks.
    b"hvcC", b"lhvC", b"avcC", b"vvcC", b"av1C", b"mskC",
    // How uncompressed items are laid out (ISO/IEC 23001-17): components,
    // pixels and compression.
    b"cmpd", b"uncC", b"cmpC", b"icef",
    // Size, bits per channel, crop, rotation, mirror, pixel shape, place in
    // another image, and a camera's matrices (ISO/IEC 23008-12 §6.5).
    b"ispe", b"pixi", b"clap", b"irot", b"imir", b"pasp", b"rloc", b"cmin", b"cmex",
    // Colour and light: profile, content light level, mastering display,
    // content colour volume and ambient light.
    b"colr", b"clli", b"mdcv", b"cclv", b"amve",
    // What an auxiliary image is for: a URN such as alpha's or depth's.
    b"auxC", // Layers and operating points: AV1's, then HEVC's.
    b"a1op", b"a1lx", b"lsel", b"tols", b"oinf",
    // The kinds of reference a reader has to follow.
    b"rref", // Scaling, a transition's wipe, and how bright white is meant to be.
    b"iscl", b"wipe", b"ndwt",
];

/// The boxes in a movie (`moov`) this drops: user data, metadata, padding
/// and vendor boxes.
const DROPPED_MOVIE: [&[u8; 4]; 7] = [
    b"udta", b"meta", b"free", b"skip", b"uuid", b"keys", b"ilst",
];

/// The movie boxes this copies as they are (ISO/IEC 14496-12 §8): headers,
/// edits and the sample tables. Any other makes the file unreadable.
const KNOWN_MOVIE: [&[u8; 4]; 25] = [
    b"hdlr", b"iods", b"edts", b"tref", b"vmhd", b"smhd", b"nmhd", b"sthd", b"stsd", b"stts",
    b"ctts", b"cslg", b"stss", b"stsh", b"stps", b"sdtp", b"sgpd", b"sbgp", b"stsc", b"stsz",
    b"subs", b"padb", b"tapt", b"load", b"elng",
];

/// The track handlers whose samples are pictures or sound (ISO/IEC 14496-12
/// §8.4.3, ISO/IEC 23008-12 §7). A timed metadata track (`meta`) can hold a
/// location for each frame.
const KEPT_TRACKS: [&[u8; 4]; 4] = [b"pict", b"vide", b"auxv", b"soun"];

/// One box: its type, and where it starts, where its payload (after the
/// size, the type and any 64-bit size) starts, and where it ends.
#[derive(Clone, Copy)]
struct BoxAt {
    kind: [u8; 4],
    payload: usize,
    end: usize,
}

impl BoxAt {
    fn payload<'a>(&self, bytes: &'a [u8]) -> Option<&'a [u8]> {
        bytes.get(self.payload..self.end)
    }
}

/// The boxes from `from` to `to` (ISO/IEC 14496-12 §4.2): a size of 1 means
/// a 64-bit size follows the type, and 0 means the box runs to the end of
/// its container. Every box must end inside it.
fn boxes(bytes: &[u8], from: usize, to: usize) -> Option<Vec<BoxAt>> {
    let mut out = Vec::new();
    let mut pos = from;
    while pos < to {
        if out.len() >= MAX_ITEMS {
            return None;
        }
        let size = u32_at(bytes, pos, true)?;
        let kind: [u8; 4] = bytes
            .get(pos.checked_add(4)?..pos.checked_add(8)?)?
            .try_into()
            .ok()?;
        let mut payload = pos.checked_add(8)?;
        let end = match size {
            0 => to,
            1 => {
                let large = usize::try_from(u64_at(bytes, payload)?).ok()?;
                payload = payload.checked_add(8)?;
                pos.checked_add(large)?
            }
            n => pos.checked_add(usize::try_from(n).ok()?)?,
        };
        if end < payload || end > to {
            return None;
        }
        out.push(BoxAt { kind, payload, end });
        pos = end;
    }
    Some(out)
}

fn u64_at(bytes: &[u8], at: usize) -> Option<u64> {
    let b: [u8; 8] = bytes.get(at..at.checked_add(8)?)?.try_into().ok()?;
    Some(u64::from_be_bytes(b))
}

/// Whether a file that starts with ISO base media boxes is one for this to
/// read: its `ftyp` (among its first boxes, wherever it is) names a HEIF or
/// AVIF brand, as its major brand or a compatible one, or it has a top-level
/// `meta` box beside an `ftyp`. A video (`ftyp` with `isom` or `mp42` and no
/// top-level `meta`) is not.
pub(super) fn sniff(bytes: &[u8]) -> bool {
    let mut pos = 0usize;
    let mut ftyp = false;
    let mut branded = false;
    let mut meta = false;
    for _ in 0..16 {
        let Some(size) = u32_at(bytes, pos, true) else {
            break;
        };
        let Some(kind) = pos
            .checked_add(4)
            .and_then(|at| bytes.get(at..at.checked_add(4)?))
        else {
            break;
        };
        let end = match size {
            0 => Some(bytes.len()),
            1 => pos
                .checked_add(8)
                .and_then(|at| u64_at(bytes, at))
                .and_then(|n| usize::try_from(n).ok())
                .and_then(|n| pos.checked_add(n)),
            n => usize::try_from(n).ok().and_then(|n| pos.checked_add(n)),
        };
        let Some(end) = end.filter(|&end| end >= pos.saturating_add(8)) else {
            break;
        };
        match kind {
            b"ftyp" => {
                ftyp = true;
                let start = pos.saturating_add(if size == 1 { 16 } else { 8 });
                let brands = bytes.get(start..end.min(bytes.len())).unwrap_or_default();
                branded |= heif_brand(brands);
            }
            b"meta" => meta = true,
            _ => {}
        }
        if end >= bytes.len() {
            break;
        }
        pos = end;
    }
    ftyp && (branded || meta)
}

/// Whether an `ftyp` payload (major brand, minor version, compatible
/// brands) names a HEIF or AVIF brand.
fn heif_brand(ftyp: &[u8]) -> bool {
    let major = ftyp.get(0..4).is_some_and(|b| HEIF_BRANDS.contains(&b));
    let compatible = ftyp
        .get(8..)
        .unwrap_or_default()
        .as_chunks::<4>()
        .0
        .iter()
        .any(|b| HEIF_BRANDS.contains(&b.as_slice()));
    major || compatible
}

/// The file without its Exif and XMP items and the boxes that hold details,
/// and whether everything left in it was checked: `false` when an item is
/// kept whose bytes could be details. `None` when it can't be read safely.
pub(super) fn strip(bytes: &[u8]) -> Option<(Vec<u8>, bool)> {
    let top = boxes(bytes, 0, bytes.len())?;
    let mut ftyp = None;
    let mut meta = None;
    let mut moov = None;
    let mut mdats = Vec::new();
    for b in &top {
        let slot = match &b.kind {
            b"ftyp" => &mut ftyp,
            b"meta" => &mut meta,
            b"moov" => &mut moov,
            b"mdat" => {
                mdats.push(Mdat {
                    at: *b,
                    removed: Vec::new(),
                    covered: Vec::new(),
                    new_payload: 0,
                });
                continue;
            }
            kind if DROPPED_TOP.contains(&kind) => continue,
            _ => return None,
        };
        if slot.replace(*b).is_some() {
            return None;
        }
    }
    if !heif_brand(ftyp?.payload(bytes)?) || (meta.is_none() && moov.is_none()) {
        return None;
    }
    let meta = match meta {
        Some(at) => Some(Meta::read(bytes, at, &mut mdats)?),
        None => None,
    };
    // Bytes no item or chunk claims (an old Exif an editor left behind)
    // can't be told apart from the picture, so they'd go out as they are.
    if let Some(moov) = moov {
        let mut chunks = Vec::new();
        track_chunks(bytes, moov, &mut chunks, &mut 0)?;
        for (start, end) in chunks {
            mdats
                .iter_mut()
                .find(|m| m.at.payload <= start && end <= m.at.end)?
                .covered
                .push((start, end));
        }
    }
    if !mdats
        .iter()
        .all(|m| covers(&m.covered, m.at.payload, m.at.end))
    {
        return None;
    }
    let Layout { mdats, sizes } = Layout::new(bytes, &top, meta.as_ref(), mdats)?;
    let map = |at: usize| map_in_mdats(&mdats, at);
    let mut out = Vec::with_capacity(bytes.len());
    for (b, size) in top.iter().zip(sizes) {
        let start = out.len();
        match &b.kind {
            b"ftyp" => put_box(&mut out, b.kind, b.payload(bytes)?)?,
            b"meta" => out.extend_from_slice(&meta.as_ref()?.write(bytes, &map)?),
            b"moov" => out.extend_from_slice(&movie(bytes, *b, &map)?),
            b"mdat" => {
                let mdat = mdats.iter().find(|m| m.at.payload == b.payload)?;
                put_box(&mut out, b.kind, &mdat.kept(bytes)?)?;
            }
            _ => {}
        }
        // The layout the offsets were mapped with must be the one written.
        if out.len().checked_sub(start)? != size {
            return None;
        }
    }
    Some((out, meta.is_none_or(|meta| meta.checked)))
}

/// A top-level `mdat`: the ranges (absolute, sorted, not overlapping) of
/// the removed items' bytes in it, and where its payload starts in the copy.
struct Mdat {
    at: BoxAt,
    removed: Vec<(usize, usize)>,
    /// What items and track chunks say is theirs: every byte must be.
    covered: Vec<(usize, usize)>,
    new_payload: usize,
}

impl Mdat {
    /// The payload without the removed ranges.
    fn kept(&self, bytes: &[u8]) -> Option<Vec<u8>> {
        cut(
            bytes.get(self.at.payload..self.at.end)?,
            &self.removed,
            self.at.payload,
        )
    }
}

/// `data` (which starts at `origin`) without `ranges` (sorted, not
/// overlapping, inside it).
fn cut(data: &[u8], ranges: &[(usize, usize)], origin: usize) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(data.len());
    let mut pos = 0usize;
    for &(start, end) in ranges {
        let start = start.checked_sub(origin)?;
        out.extend_from_slice(data.get(pos..start)?);
        pos = end.checked_sub(origin)?;
    }
    out.extend_from_slice(data.get(pos..)?);
    Some(out)
}

/// The bytes `ranges` (sorted, not overlapping) take before `at`, or `None`
/// when `at` is inside one of them.
fn cut_before(ranges: &[(usize, usize)], at: usize) -> Option<usize> {
    let mut cut = 0usize;
    for &(start, end) in ranges {
        if at >= end {
            cut = cut.checked_add(end.checked_sub(start)?)?;
        } else if at >= start {
            return None;
        } else {
            break;
        }
    }
    Some(cut)
}

/// Whether `ranges` together cover every byte from `start` to `end`.
fn covers(ranges: &[(usize, usize)], start: usize, end: usize) -> bool {
    let mut pos = start;
    for (s, e) in merge(ranges.to_vec()) {
        if s > pos {
            break;
        }
        pos = pos.max(e);
    }
    pos >= end
}

fn overlaps(ranges: &[(usize, usize)], start: usize, end: usize) -> bool {
    ranges.iter().any(|&(s, e)| start < e && s < end)
}

/// `ranges` sorted, with those that overlap or touch made one.
fn merge(mut ranges: Vec<(usize, usize)>) -> Vec<(usize, usize)> {
    ranges.sort_unstable();
    let mut out: Vec<(usize, usize)> = Vec::with_capacity(ranges.len());
    for (start, end) in ranges {
        match out.last_mut() {
            Some(last) if start <= last.1 => last.1 = last.1.max(end),
            _ => out.push((start, end)),
        }
    }
    out
}

/// Where an absolute offset into an `mdat`'s payload is in the copy, or
/// `None` when it's in no `mdat` or in removed bytes.
fn map_in_mdats(mdats: &[Mdat], at: usize) -> Option<usize> {
    let mdat = mdats.iter().find(|m| m.at.payload <= at && at < m.at.end)?;
    let cut = cut_before(&mdat.removed, at)?;
    mdat.new_payload
        .checked_add(at.checked_sub(mdat.at.payload)?)?
        .checked_sub(cut)
}

/// The copy's top-level layout: each box's length in it, and where each
/// `mdat`'s payload starts. Lengths don't depend on where things are (every
/// offset is written in a field as wide as it was), so they come from
/// writing the boxes once with nothing moved.
struct Layout {
    mdats: Vec<Mdat>,
    sizes: Vec<usize>,
}

impl Layout {
    fn new(bytes: &[u8], top: &[BoxAt], meta: Option<&Meta>, mut mdats: Vec<Mdat>) -> Option<Self> {
        let same = |at: usize| Some(at);
        let mut sizes = Vec::with_capacity(top.len());
        let mut pos = 0usize;
        for b in top {
            let size = match &b.kind {
                b"ftyp" => box_len(b.end.checked_sub(b.payload)?)?,
                b"meta" => meta?.write(bytes, &same)?.len(),
                b"moov" => movie(bytes, *b, &same)?.len(),
                b"mdat" => {
                    let mdat = mdats.iter_mut().find(|m| m.at.payload == b.payload)?;
                    let removed = mdat
                        .removed
                        .iter()
                        .try_fold(0usize, |n, &(s, e)| n.checked_add(e.checked_sub(s)?))?;
                    let payload = b.end.checked_sub(b.payload)?.checked_sub(removed)?;
                    let size = box_len(payload)?;
                    mdat.new_payload = pos.checked_add(size.checked_sub(payload)?)?;
                    size
                }
                _ => 0,
            };
            sizes.push(size);
            pos = pos.checked_add(size)?;
        }
        Some(Self { mdats, sizes })
    }
}

/// A box's length with a payload of `payload` bytes: a 32-bit size when it
/// fits, else a 64-bit one.
fn box_len(payload: usize) -> Option<usize> {
    let short = payload.checked_add(8)?;
    if u32::try_from(short).is_ok() {
        Some(short)
    } else {
        short.checked_add(8)
    }
}

fn put_box(out: &mut Vec<u8>, kind: [u8; 4], payload: &[u8]) -> Option<()> {
    let len = box_len(payload.len())?;
    match u32::try_from(len) {
        Ok(size) if len == payload.len().checked_add(8)? => {
            out.extend_from_slice(&size.to_be_bytes());
            out.extend_from_slice(&kind);
        }
        _ => {
            out.extend_from_slice(&1u32.to_be_bytes());
            out.extend_from_slice(&kind);
            out.extend_from_slice(&u64::try_from(len).ok()?.to_be_bytes());
        }
    }
    out.extend_from_slice(payload);
    Some(())
}

/// Writes `value` big-endian in `width` bytes (0, 2, 4 or 8), or `None` when
/// it doesn't fit.
fn put_uint(out: &mut Vec<u8>, value: u64, width: usize) -> Option<()> {
    let b = value.to_be_bytes();
    let start = 8usize.checked_sub(width)?;
    if b.get(..start)?.iter().any(|&x| x != 0) {
        return None;
    }
    out.extend_from_slice(b.get(start..)?);
    Some(())
}

fn fits(value: u64, width: usize) -> bool {
    match width {
        0 => value == 0,
        2 => u16::try_from(value).is_ok(),
        4 => u32::try_from(value).is_ok(),
        8 => true,
        _ => false,
    }
}

/// Reads a box's payload front to back.
struct Reader<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, pos: 0 }
    }

    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let end = self.pos.checked_add(n)?;
        let out = self.bytes.get(self.pos..end)?;
        self.pos = end;
        Some(out)
    }

    /// A big-endian unsigned number `width` bytes wide (0 to 8; 0 reads 0).
    fn uint(&mut self, width: usize) -> Option<u64> {
        let b = self.take(width)?;
        let mut buf = [0u8; 8];
        buf.get_mut(8usize.checked_sub(width)?..)?
            .copy_from_slice(b);
        Some(u64::from_be_bytes(buf))
    }

    fn u16(&mut self) -> Option<u16> {
        u16::try_from(self.uint(2)?).ok()
    }

    fn u32(&mut self) -> Option<u32> {
        u32::try_from(self.uint(4)?).ok()
    }

    /// An item ID: 16 bits in the boxes' first versions, 32 in later ones.
    fn id(&mut self, wide: bool) -> Option<u32> {
        if wide {
            self.u32()
        } else {
            self.u16().map(u32::from)
        }
    }

    /// A NUL-terminated string, or the rest when the NUL is missing.
    fn string(&mut self) -> Option<&'a [u8]> {
        let rest = self.bytes.get(self.pos..)?;
        match rest.iter().position(|&b| b == 0) {
            Some(n) => {
                self.pos = self.pos.checked_add(n)?.checked_add(1)?;
                rest.get(..n)
            }
            None => {
                self.pos = self.bytes.len();
                Some(rest)
            }
        }
    }

    fn done(&self) -> bool {
        self.pos == self.bytes.len()
    }
}

fn put_id(out: &mut Vec<u8>, id: u32, wide: bool) -> Option<()> {
    put_uint(out, u64::from(id), if wide { 4 } else { 2 })
}

// ---------------------------------------------------------------- meta

/// The top-level `meta` box as read: its children, the items it removes, and
/// where their bytes are.
struct Meta {
    /// The version and flags (a full box), copied as they are.
    head: [u8; 4],
    children: Vec<BoxAt>,
    removed: BTreeSet<u32>,
    /// Whether everything kept is known to be a picture or to describe one.
    checked: bool,
    iloc: Option<Iloc>,
    idat: Option<BoxAt>,
    /// The removed items' bytes in `idat`, relative to its payload.
    idat_removed: Vec<(usize, usize)>,
}

impl Meta {
    /// Reads `meta`, decides what goes and marks the removed bytes in
    /// `mdats`.
    fn read(bytes: &[u8], at: BoxAt, mdats: &mut [Mdat]) -> Option<Self> {
        let head: [u8; 4] = bytes
            .get(at.payload..at.payload.checked_add(4)?)?
            .try_into()
            .ok()?;
        if head.first() != Some(&0) {
            return None;
        }
        let children = boxes(bytes, at.payload.checked_add(4)?, at.end)?;
        let mut seen = BTreeSet::new();
        let mut items = Items::default();
        let mut iloc: Option<Iloc> = None;
        let mut idat = None;
        let mut primary = None;
        let mut groups = Vec::new();
        let mut properties = Properties::default();
        for child in &children {
            if matches!(
                &child.kind,
                b"iinf" | b"iloc" | b"idat" | b"pitm" | b"iref" | b"iprp"
            ) && !seen.insert(child.kind)
            {
                return None;
            }
            let payload = child.payload(bytes)?;
            match &child.kind {
                b"iinf" => items = Items::read(bytes, *child)?,
                b"iloc" => iloc = Some(Iloc::read(payload)?),
                b"idat" => idat = Some(*child),
                b"pitm" => {
                    let mut r = Reader::new(payload);
                    let wide = r.take(4)?.first() != Some(&0);
                    primary = Some(r.id(wide)?);
                }
                b"iprp" => properties = Properties::read(bytes, *child)?,
                b"grpl" => groups.extend(group_entities(bytes, *child)?),
                // A data reference to another file names it (a path).
                b"dinf" => in_this_file(bytes, *child)?,
                kind if KNOWN_META.contains(&kind) || DROPPED_META.contains(&kind) => {}
                // Protected items (`ipro`) and anything else can't be read.
                _ => return None,
            }
        }
        let Items {
            listed,
            removed,
            jpegs,
            coded,
            grids,
            identities,
            unknown,
        } = items;
        // An item with a place but no entry has no type: its bytes could be
        // anything.
        let untyped = iloc
            .iter()
            .flat_map(|iloc| &iloc.entries)
            .any(|loc| !listed.contains(&loc.id));
        // The image itself, or an item a group names, can't go.
        if primary.is_some_and(|id| removed.contains(&id))
            || groups.iter().any(|id| removed.contains(id))
        {
            return None;
        }
        let mut meta = Self {
            head,
            children,
            removed,
            checked: !unknown && !untyped && !properties.unknown,
            iloc,
            idat,
            idat_removed: Vec::new(),
        };
        meta.plan(mdats)?;
        // Together the JPEG items are read up to the file's own length, and
        // the coded ones up to a few times that, so extents that name the same
        // bytes over and over can't make this copy more.
        let mut left = bytes.len();
        meta.checked = meta.checked
            && meta.derived_are_clean(bytes, &grids, &identities)
            && meta.jpegs_are_clean(bytes, &jpegs, &mut left)
            && meta.coded_are_clean(bytes, &coded, &properties);
        Some(meta)
    }

    /// Whether each of the `grids` items holds a grid's fields and nothing
    /// else, and none of the `identities` items holds any bytes (ISO/IEC
    /// 23008-12 §6.6.2). One with no place has no bytes to look at.
    fn derived_are_clean(
        &self,
        bytes: &[u8],
        grids: &BTreeSet<u32>,
        identities: &BTreeSet<u32>,
    ) -> bool {
        let mut entries = self.iloc.iter().flat_map(|iloc| &iloc.entries);
        entries.all(|loc| {
            if loc.extents.is_empty() {
                return true;
            }
            // `plan` refuses an extent of no length, so these have bytes.
            if identities.contains(&loc.id) {
                return false;
            }
            let mut left = GRID_WIDE;
            !grids.contains(&loc.id)
                || self
                    .item_bytes(bytes, loc.id, &mut left)
                    .is_some_and(|data| is_grid(&data))
        })
    }

    /// Whether each of the `jpegs` items is a JPEG with no details of its own:
    /// one its stripper gives back unchanged.
    fn jpegs_are_clean(&self, bytes: &[u8], jpegs: &BTreeSet<u32>, left: &mut usize) -> bool {
        jpegs.iter().all(|&id| {
            self.item_bytes(bytes, id, left)
                .is_some_and(|data| jpeg(&data).is_some_and(|out| out == data))
        })
    }

    /// Whether each of the `coded` items is a picture with no user data in
    /// its bitstream. One with no place has no bytes to look at. Items in the
    /// same place are read once: the layers of an AV1 picture and the equal
    /// tiles of a grid name the same bytes.
    fn coded_are_clean(
        &self,
        bytes: &[u8],
        coded: &[(u32, Codec)],
        properties: &Properties,
    ) -> bool {
        let mut left = bytes.len().saturating_mul(CODED_READS);
        let places: BTreeMap<u32, (u16, Vec<(u64, u64)>)> = self
            .iloc
            .iter()
            .flat_map(|iloc| &iloc.entries)
            .filter(|loc| !loc.extents.is_empty())
            .map(|loc| {
                let extents = loc.extents.iter();
                let at = extents.map(|e| (loc.base.saturating_add(e.offset), e.length));
                (loc.id, (loc.method, at.collect()))
            })
            .collect();
        let mut read = BTreeSet::new();
        coded.iter().all(|&(id, codec)| {
            let Some(place) = places.get(&id) else {
                return true;
            };
            let Some(width) = properties.length_size(id, codec) else {
                return false;
            };
            if !read.insert((place, codec, width)) {
                return true;
            }
            // One item is never longer than the file.
            let mut one = left.min(bytes.len());
            let Some(data) = self.item_bytes(bytes, id, &mut one) else {
                return false;
            };
            left = left.saturating_sub(data.len());
            coded::is_clean(codec, width, &data)
        })
    }

    /// An item's bytes, its extents joined, or `None` when it has no place or
    /// they are longer than `left`, which they are taken from.
    fn item_bytes(&self, bytes: &[u8], id: u32, left: &mut usize) -> Option<Vec<u8>> {
        let loc = self.iloc.as_ref()?.entries.iter().find(|l| l.id == id)?;
        let origin = match loc.method {
            0 => 0,
            1 => self.idat?.payload,
            _ => return None,
        };
        let mut out = Vec::new();
        for e in &loc.extents {
            let start = usize::try_from(loc.base.checked_add(e.offset)?)
                .ok()?
                .checked_add(origin)?;
            let len = usize::try_from(e.length).ok()?;
            *left = left.checked_sub(len)?;
            out.extend_from_slice(bytes.get(start..start.checked_add(len)?)?);
        }
        Some(out)
    }

    /// Marks the removed items' bytes, and checks that every item's bytes are
    /// in an `mdat` or in `idat`, and that no kept item shares bytes with a
    /// removed one.
    fn plan(&mut self, mdats: &mut [Mdat]) -> Option<()> {
        let idat_len = match self.idat {
            Some(idat) => Some(idat.end.checked_sub(idat.payload)?),
            None => None,
        };
        let Some(iloc) = &self.iloc else {
            // Nothing says where a removed item's bytes, or idat's, are.
            return (self.removed.is_empty() && idat_len.unwrap_or(0) == 0).then_some(());
        };
        if self
            .removed
            .iter()
            .any(|id| !iloc.entries.iter().any(|loc| loc.id == *id))
        {
            return None;
        }
        let mut idat_removed = Vec::new();
        let mut idat_covered = Vec::new();
        for pass in [true, false] {
            for loc in &iloc.entries {
                let removed = self.removed.contains(&loc.id);
                if loc.data_ref != 0 {
                    return None;
                }
                for e in &loc.extents {
                    let start = usize::try_from(loc.base.checked_add(e.offset)?).ok()?;
                    let len = usize::try_from(e.length).ok()?;
                    let end = start.checked_add(len)?;
                    if len == 0 {
                        return None;
                    }
                    match loc.method {
                        0 => {
                            let mdat = mdats
                                .iter_mut()
                                .find(|m| m.at.payload <= start && end <= m.at.end)?;
                            if pass {
                                mdat.covered.push((start, end));
                            }
                            if pass && removed {
                                mdat.removed.push((start, end));
                            } else if !pass && !removed && overlaps(&mdat.removed, start, end) {
                                return None;
                            }
                        }
                        1 => {
                            if end > idat_len? {
                                return None;
                            }
                            if pass {
                                idat_covered.push((start, end));
                            }
                            if pass && removed {
                                idat_removed.push((start, end));
                            } else if !pass && !removed && overlaps(&idat_removed, start, end) {
                                return None;
                            }
                        }
                        _ => return None,
                    }
                }
            }
            if pass {
                for mdat in mdats.iter_mut() {
                    mdat.removed = merge(std::mem::take(&mut mdat.removed));
                }
                idat_removed = merge(idat_removed);
            }
        }
        if !covers(&idat_covered, 0, idat_len.unwrap_or(0)) {
            return None;
        }
        self.idat_removed = idat_removed;
        Some(())
    }

    /// The `meta` box written again: the removed items gone from `iinf`,
    /// `iloc`, `iref`, `ipma` and `idat`, the others' names gone, `xml `, `bxml`, `free` and `skip`
    /// dropped, and `iloc`'s offsets moved with `map` (absolute ones) or with
    /// `idat`'s removed ranges.
    fn write(&self, bytes: &[u8], map: &dyn Fn(usize) -> Option<usize>) -> Option<Vec<u8>> {
        let mut payload = self.head.to_vec();
        for child in &self.children {
            let data = child.payload(bytes)?;
            match &child.kind {
                b"iinf" => put_box(
                    &mut payload,
                    child.kind,
                    &iinf(bytes, *child, &self.removed)?,
                )?,
                b"iloc" => {
                    let iloc = self.iloc.as_ref()?;
                    let in_idat = |at: usize| at.checked_sub(cut_before(&self.idat_removed, at)?);
                    put_box(
                        &mut payload,
                        child.kind,
                        &iloc.write(&self.removed, map, &in_idat)?,
                    )?;
                }
                b"iref" => put_box(
                    &mut payload,
                    child.kind,
                    &iref(bytes, *child, &self.removed)?,
                )?,
                b"iprp" => put_box(
                    &mut payload,
                    child.kind,
                    &iprp(bytes, *child, &self.removed)?,
                )?,
                b"idat" => put_box(&mut payload, child.kind, &cut(data, &self.idat_removed, 0)?)?,
                kind if DROPPED_META.contains(&kind) => {}
                _ => put_box(&mut payload, child.kind, data)?,
            }
        }
        let mut out = Vec::with_capacity(payload.len().checked_add(16)?);
        put_box(&mut out, *b"meta", &payload)?;
        Some(out)
    }
}

/// What an item is, by its type.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Item {
    /// Exif or XMP: it goes.
    Details,
    /// One of [`KNOWN_ITEMS`].
    Picture,
    /// One of [`KNOWN_ITEMS`] whose bitstream can hold user data.
    Coded(Codec),
    /// A grid of tiles: a picture when it holds only its own fields.
    Grid,
    /// An identity image: a picture when it holds no bytes.
    Identity,
    /// A whole JPEG: a picture when it has no details of its own.
    Jpeg,
    /// Any other type: kept, but its bytes could be details.
    Unknown,
}

/// An `infe` payload's item ID and what the item is. Only versions 2 and 3,
/// which HEIF uses, are read.
fn item_entry(payload: &[u8]) -> Option<(u32, Item)> {
    let mut r = Reader::new(payload);
    let version = *r.take(4)?.first()?;
    if !(2..=3).contains(&version) {
        return None;
    }
    let id = r.id(version == 3)?;
    r.take(2)?; // protection index
    let kind = r.take(4)?;
    r.string()?; // name
    let item = match kind {
        b"Exif" => Item::Details,
        b"mime" if is_xmp(r.string()?) => Item::Details,
        b"jpeg" => Item::Jpeg,
        b"grid" => Item::Grid,
        b"iden" => Item::Identity,
        kind if KNOWN_ITEMS.iter().any(|known| kind == *known) => {
            Codec::of_item(kind).map_or(Item::Picture, Item::Coded)
        }
        _ => Item::Unknown,
    };
    Some((id, item))
}

/// An `infe` payload without the item's name, which is free text a person or
/// an editor wrote, and without anything after it (#3239). A `mime` or `uri `
/// item keeps what follows the name, which says what the item is: its content
/// type and encoding, or its URI. The photo isn't checked in full with one.
fn nameless_entry(payload: &[u8]) -> Option<Vec<u8>> {
    let mut r = Reader::new(payload);
    let version = *r.take(4)?.first()?;
    r.id(version == 3)?;
    r.take(2)?; // protection index
    let kind = r.take(4)?;
    let mut out = payload.get(..r.pos)?.to_vec();
    // An entry that ends at its type has no room for even an empty name.
    if !r.done() {
        r.string()?;
        out.push(0);
        if matches!(kind, b"mime" | b"uri ") {
            out.extend_from_slice(payload.get(r.pos..)?);
        }
    }
    Some(out)
}

/// Whether an item's content type is XMP's: compared without regard to
/// case, and without parameters such as a charset (RFC 6838 §4.2, RFC 2045
/// §5.1).
fn is_xmp(content_type: &[u8]) -> bool {
    content_type
        .split(|&b| b == b';')
        .next()
        .unwrap_or_default()
        .trim_ascii()
        .eq_ignore_ascii_case(b"application/rdf+xml")
}

/// The items an `iinf` box lists, by ID.
#[derive(Default)]
struct Items {
    listed: BTreeSet<u32>,
    /// The Exif and XMP ones.
    removed: BTreeSet<u32>,
    jpegs: BTreeSet<u32>,
    coded: Vec<(u32, Codec)>,
    grids: BTreeSet<u32>,
    identities: BTreeSet<u32>,
    /// Whether any is of a type this doesn't know.
    unknown: bool,
}

impl Items {
    fn read(bytes: &[u8], at: BoxAt) -> Option<Self> {
        let mut items = Self::default();
        for (id, item, _) in item_entries(bytes, at)? {
            if !items.listed.insert(id) {
                return None;
            }
            match item {
                Item::Details => {
                    items.removed.insert(id);
                }
                Item::Jpeg => {
                    items.jpegs.insert(id);
                }
                Item::Coded(codec) => items.coded.push((id, codec)),
                Item::Grid => {
                    items.grids.insert(id);
                }
                Item::Identity => {
                    items.identities.insert(id);
                }
                Item::Unknown => items.unknown = true,
                Item::Picture => {}
            }
        }
        Some(items)
    }
}

/// An `iinf` box's entries: ID, what the item is, and its box. The count must
/// match the boxes.
fn item_entries(bytes: &[u8], at: BoxAt) -> Option<Vec<(u32, Item, BoxAt)>> {
    let mut r = Reader::new(at.payload(bytes)?);
    let wide = r.take(4)?.first() != Some(&0);
    let count = usize::try_from(if wide { r.u32()? } else { u32::from(r.u16()?) }).ok()?;
    if count > MAX_ITEMS {
        return None;
    }
    let children = boxes(bytes, at.payload.checked_add(r.pos)?, at.end)?;
    if children.len() != count {
        return None;
    }
    children
        .into_iter()
        .map(|b| {
            if &b.kind != b"infe" {
                return None;
            }
            let (id, item) = item_entry(b.payload(bytes)?)?;
            Some((id, item, b))
        })
        .collect()
}

/// `iinf`'s payload without the removed items' entries and the others' names.
fn iinf(bytes: &[u8], at: BoxAt, removed: &BTreeSet<u32>) -> Option<Vec<u8>> {
    let head = at.payload(bytes)?.get(..4)?;
    let wide = head.first() != Some(&0);
    let kept: Vec<_> = item_entries(bytes, at)?
        .into_iter()
        .filter(|(id, _, _)| !removed.contains(id))
        .collect();
    let mut out = head.to_vec();
    put_uint(
        &mut out,
        u64::try_from(kept.len()).ok()?,
        if wide { 4 } else { 2 },
    )?;
    for (_, _, b) in kept {
        put_box(&mut out, b.kind, &nameless_entry(b.payload(bytes)?)?)?;
    }
    Some(out)
}

/// `iref`'s payload without references from a removed item, and with the
/// removed items taken out of the others; a reference left with no items
/// goes.
fn iref(bytes: &[u8], at: BoxAt, removed: &BTreeSet<u32>) -> Option<Vec<u8>> {
    let head = at.payload(bytes)?.get(..4)?;
    let wide = head.first() != Some(&0);
    let refs = boxes(bytes, at.payload.checked_add(4)?, at.end)?;
    let mut out = head.to_vec();
    for b in refs {
        let mut r = Reader::new(b.payload(bytes)?);
        let from = r.id(wide)?;
        let count = r.u16()?;
        let to = (0..count).map(|_| r.id(wide)).collect::<Option<Vec<_>>>()?;
        if !r.done() {
            return None;
        }
        let kept: Vec<u32> = to
            .iter()
            .copied()
            .filter(|id| !removed.contains(id))
            .collect();
        if removed.contains(&from) || kept.is_empty() {
            continue;
        }
        let mut data = Vec::new();
        put_id(&mut data, from, wide)?;
        put_uint(&mut data, u64::try_from(kept.len()).ok()?, 2)?;
        for id in kept {
            put_id(&mut data, id, wide)?;
        }
        put_box(&mut out, b.kind, &data)?;
    }
    Some(out)
}

/// What `iprp` says about the items: their properties, and which has which.
#[derive(Default)]
struct Properties {
    /// Whether anything in it isn't known to describe a picture.
    unknown: bool,
    /// For each property, in order: the codec it configures and how wide the
    /// lengths in that bitstream are.
    configs: Vec<Option<(Codec, usize)>>,
    /// Each item's properties, as places in `configs`.
    of_item: BTreeMap<u32, Vec<usize>>,
}

impl Properties {
    /// ISO/IEC 23008-12 §9.3: one `ipco`, which holds the properties, and an
    /// `ipma` or more. A property no item has is looked at as well, since it
    /// is sent all the same.
    fn read(bytes: &[u8], at: BoxAt) -> Option<Self> {
        let mut out = Self::default();
        let mut containers = 0usize;
        let mut associated = 0usize;
        for b in boxes(bytes, at.payload, at.end)? {
            match &b.kind {
                b"ipco" => {
                    containers = containers.saturating_add(1);
                    let properties = boxes(bytes, b.payload, b.end)?;
                    // With two, a property's number could mean either's: only
                    // the first is kept, so many can't fill the memory.
                    if containers > 1 {
                        out.unknown = true;
                        continue;
                    }
                    for p in properties {
                        let data = p.payload(bytes)?;
                        let config = match Codec::of_config(&p.kind) {
                            Some(codec) => {
                                let width = coded::config(&p.kind, data);
                                out.unknown |= width.is_none();
                                width.map(|width| (codec, width))
                            }
                            None => {
                                out.unknown |= !KNOWN_PROPERTIES.contains(&&p.kind)
                                    && !is_padding(&p.kind, data);
                                None
                            }
                        };
                        out.configs.push(config);
                    }
                }
                b"ipma" => {
                    let entries = associations(b.payload(bytes)?)?.1;
                    // An item has one entry over all the boxes, so they are
                    // counted together: each box can hold `MAX_ITEMS`.
                    associated = associated.saturating_add(entries.len());
                    if associated > MAX_ITEMS {
                        return None;
                    }
                    for a in entries {
                        out.of_item.entry(a.id).or_default().extend(a.properties);
                    }
                }
                _ => out.unknown = true,
            }
        }
        Some(out)
    }

    /// How wide the lengths in an item's bitstream are, by its configuration
    /// for `codec`, or `None` when it has none or two that differ. AV1 needs
    /// no configuration to be read.
    fn length_size(&self, id: u32, codec: Codec) -> Option<usize> {
        if codec == Codec::Av1 {
            return Some(0);
        }
        let mut widths = self
            .of_item
            .get(&id)?
            .iter()
            .filter_map(|&at| *self.configs.get(at)?)
            .filter(|(of, _)| *of == codec)
            .map(|(_, width)| width);
        let first = widths.next()?;
        widths.all(|width| width == first).then_some(first)
    }
}

/// The length of a grid with 32-bit sizes, the longest there is.
const GRID_WIDE: usize = 12;

/// Whether an item's bytes are a grid's fields and no more (ISO/IEC 23008-12
/// §6.6.2.3): version, flags, rows, columns, and a width and height of 16 bits
/// each, or 32 with the lowest flag set.
fn is_grid(data: &[u8]) -> bool {
    data.get(1)
        .is_some_and(|flags| data.len() == if flags & 1 == 1 { GRID_WIDE } else { 8 })
}

/// Whether a property is a `free` or `skip` box with nothing left in it: some
/// phones put one between the others.
fn is_padding(kind: &[u8], data: &[u8]) -> bool {
    matches!(kind, b"free" | b"skip") && data.iter().all(|&b| b == 0)
}

/// `iprp`'s payload with each `ipma` written again without the removed
/// items; `ipco`, the properties themselves, is copied as it is.
fn iprp(bytes: &[u8], at: BoxAt, removed: &BTreeSet<u32>) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    for b in boxes(bytes, at.payload, at.end)? {
        let data = b.payload(bytes)?;
        if &b.kind == b"ipma" {
            put_box(&mut out, b.kind, &ipma(data, removed)?)?;
        } else {
            put_box(&mut out, b.kind, data)?;
        }
    }
    Some(out)
}

/// One item's entry in an `ipma` box.
struct Association<'a> {
    id: u32,
    /// The entry as it is in the box.
    entry: &'a [u8],
    /// The item's properties: places in `ipco`, from 0.
    properties: Vec<usize>,
}

/// An `ipma` payload's version and flags, and its entries.
fn associations(payload: &[u8]) -> Option<(&[u8], Vec<Association<'_>>)> {
    let mut r = Reader::new(payload);
    let head = r.take(4)?;
    let wide = head.first() != Some(&0);
    let wide_index = head.get(3).is_some_and(|flags| flags & 1 == 1);
    let count = usize::try_from(r.u32()?).ok()?;
    if count > MAX_ITEMS {
        return None;
    }
    let mut entries = Vec::new();
    for _ in 0..count {
        let start = r.pos;
        let id = r.id(wide)?;
        let mut properties = Vec::new();
        for _ in 0..*r.take(1)?.first()? {
            // The top bit says whether a reader must know the property, and
            // the number after it counts from 1: 0 is no property.
            let index = if wide_index {
                r.u16()? & 0x7FFF
            } else {
                u16::from(*r.take(1)?.first()? & 0x7F)
            };
            properties.extend(usize::from(index).checked_sub(1));
        }
        entries.push(Association {
            id,
            entry: payload.get(start..r.pos)?,
            properties,
        });
    }
    r.done().then_some((head, entries))
}

/// `ipma`'s payload without the removed items' associations.
fn ipma(payload: &[u8], removed: &BTreeSet<u32>) -> Option<Vec<u8>> {
    let (head, mut entries) = associations(payload)?;
    entries.retain(|a| !removed.contains(&a.id));
    let mut out = head.to_vec();
    put_uint(&mut out, u64::try_from(entries.len()).ok()?, 4)?;
    for a in entries {
        out.extend_from_slice(a.entry);
    }
    Some(out)
}

/// The IDs a `grpl` box's entity groups name.
fn group_entities(bytes: &[u8], at: BoxAt) -> Option<Vec<u32>> {
    let mut ids = Vec::new();
    for group in boxes(bytes, at.payload, at.end)? {
        let mut r = Reader::new(group.payload(bytes)?);
        r.take(8)?; // version, flags and group ID
        let count = usize::try_from(r.u32()?).ok()?;
        if count > MAX_ITEMS {
            return None;
        }
        for _ in 0..count {
            ids.push(r.u32()?);
        }
    }
    Some(ids)
}

// ---------------------------------------------------------------- iloc

/// An `iloc` box (ISO/IEC 14496-12 §8.11.3), versions 0 to 2.
struct Iloc {
    /// The version and flags, then the four field widths, copied as they are.
    head: [u8; 6],
    version: u8,
    offset_size: usize,
    length_size: usize,
    base_size: usize,
    index_size: usize,
    entries: Vec<Location>,
}

struct Location {
    id: u32,
    /// The reserved bits and construction method, as read (versions 1 and 2).
    method_field: u16,
    method: u16,
    data_ref: u16,
    base: u64,
    extents: Vec<Extent>,
}

struct Extent {
    index: u64,
    offset: u64,
    length: u64,
}

impl Iloc {
    fn read(payload: &[u8]) -> Option<Self> {
        let mut r = Reader::new(payload);
        let head: [u8; 6] = r.take(6)?.try_into().ok()?;
        let [version, _, _, _, sizes, more] = head;
        if version > 2 {
            return None;
        }
        let width = |nibble: u8| -> Option<usize> {
            matches!(nibble, 0 | 4 | 8).then_some(usize::from(nibble))
        };
        let offset_size = width(sizes.wrapping_shr(4))?;
        let length_size = width(sizes & 0x0F)?;
        let base_size = width(more.wrapping_shr(4))?;
        let index_size = if version == 0 { 0 } else { width(more & 0x0F)? };
        let count = usize::try_from(if version < 2 {
            u32::from(r.u16()?)
        } else {
            r.u32()?
        })
        .ok()?;
        if count > MAX_ITEMS {
            return None;
        }
        let mut entries = Vec::with_capacity(count);
        let mut ids = BTreeSet::new();
        let mut extents_read = 0usize;
        for _ in 0..count {
            let id = r.id(version == 2)?;
            if !ids.insert(id) {
                return None;
            }
            let method_field = if version == 0 { 0 } else { r.u16()? };
            let data_ref = r.u16()?;
            let base = r.uint(base_size)?;
            let extent_count = usize::from(r.u16()?);
            extents_read = extents_read.checked_add(extent_count)?;
            if extents_read > MAX_ITEMS {
                return None;
            }
            let mut extents = Vec::with_capacity(extent_count);
            for _ in 0..extent_count {
                extents.push(Extent {
                    index: r.uint(index_size)?,
                    offset: r.uint(offset_size)?,
                    length: r.uint(length_size)?,
                });
            }
            entries.push(Location {
                id,
                method_field,
                method: method_field & 0x000F,
                data_ref,
                base,
                extents,
            });
        }
        if !r.done() {
            return None;
        }
        Some(Self {
            head,
            version,
            offset_size,
            length_size,
            base_size,
            index_size,
            entries,
        })
    }

    /// The payload without the removed items, each kept item's offsets
    /// moved with `map` (construction method 0, absolute) or `in_idat`
    /// (method 1, from `idat`'s payload).
    fn write(
        &self,
        removed: &BTreeSet<u32>,
        map: &dyn Fn(usize) -> Option<usize>,
        in_idat: &dyn Fn(usize) -> Option<usize>,
    ) -> Option<Vec<u8>> {
        let kept: Vec<&Location> = self
            .entries
            .iter()
            .filter(|l| !removed.contains(&l.id))
            .collect();
        let mut out = self.head.to_vec();
        put_uint(
            &mut out,
            u64::try_from(kept.len()).ok()?,
            if self.version < 2 { 2 } else { 4 },
        )?;
        for loc in kept {
            put_id(&mut out, loc.id, self.version == 2)?;
            if self.version > 0 {
                put_uint(&mut out, u64::from(loc.method_field), 2)?;
            }
            put_uint(&mut out, u64::from(loc.data_ref), 2)?;
            let moved = match loc.method {
                0 => map,
                _ => in_idat,
            };
            let (base, offsets) = self.relocate(loc, moved)?;
            put_uint(&mut out, base, self.base_size)?;
            put_uint(&mut out, u64::try_from(loc.extents.len()).ok()?, 2)?;
            for (e, offset) in loc.extents.iter().zip(offsets) {
                put_uint(&mut out, e.index, self.index_size)?;
                put_uint(&mut out, offset, self.offset_size)?;
                put_uint(&mut out, e.length, self.length_size)?;
            }
        }
        Some(out)
    }

    /// A location's base offset and extent offsets once its bytes have moved
    /// with `map`. The base moves by the least any extent moved, and each
    /// extent's offset by the rest; when the base can't, it becomes 0 and
    /// each offset is the extent's new place. `None` when that doesn't fit
    /// the field widths.
    fn relocate(
        &self,
        loc: &Location,
        map: &dyn Fn(usize) -> Option<usize>,
    ) -> Option<(u64, Vec<u64>)> {
        let mut moved = Vec::with_capacity(loc.extents.len());
        for e in &loc.extents {
            let old = loc.base.checked_add(e.offset)?;
            let new = u64::try_from(map(usize::try_from(old).ok()?)?).ok()?;
            moved.push(old.checked_sub(new)?);
        }
        let Some(&least) = moved.iter().min() else {
            return Some((loc.base, Vec::new()));
        };
        let shifted = loc.base.checked_sub(least).and_then(|base| {
            let offsets = loc
                .extents
                .iter()
                .zip(&moved)
                .map(|(e, &by)| e.offset.checked_sub(by.checked_sub(least)?))
                .collect::<Option<Vec<u64>>>()?;
            Some((base, offsets))
        });
        let (base, offsets) = match shifted {
            Some(found) if self.fit(&found) => found,
            _ => {
                let offsets = loc
                    .extents
                    .iter()
                    .zip(&moved)
                    .map(|(e, &by)| loc.base.checked_add(e.offset)?.checked_sub(by))
                    .collect::<Option<Vec<u64>>>()?;
                (0, offsets)
            }
        };
        let found = (base, offsets);
        self.fit(&found).then_some(found)
    }

    fn fit(&self, (base, offsets): &(u64, Vec<u64>)) -> bool {
        fits(*base, self.base_size) && offsets.iter().all(|&o| fits(o, self.offset_size))
    }
}

// ---------------------------------------------------------------- moov

/// A box of an image sequence's movie, written again: `udta`, `meta` and
/// the other [`DROPPED_MOVIE`] boxes dropped wherever they are, the
/// containers on the way to the sample tables read, the creation and
/// modification times set to 0, and each chunk offset (`stco`, `co64`)
/// moved with `map`. A track that isn't pictures or sound, fragments
/// (`mvex`), sample auxiliary offsets (`saio`), any box not in
/// [`KNOWN_MOVIE`] and a container or chunk offset box off the path
/// [`on_the_way`] follows are not followed.
fn movie(bytes: &[u8], at: BoxAt, map: &dyn Fn(usize) -> Option<usize>) -> Option<Vec<u8>> {
    let children = boxes(bytes, at.payload, at.end)?;
    if &at.kind == b"stbl" {
        for (start, end) in chunk_ranges(bytes, &children)?.1 {
            let last = end.checked_sub(start)?.checked_sub(1)?;
            if map(start.checked_add(last)?)?.checked_sub(map(start)?)? != last {
                return None;
            }
        }
    }
    if &at.kind == b"mdia" {
        // One handler per track (ISO/IEC 14496-12 §8.4.3): a second one
        // would be copied without being checked.
        if children.iter().filter(|c| &c.kind == b"hdlr").count() != 1 {
            return None;
        }
        let hdlr = children.iter().find(|c| &c.kind == b"hdlr")?;
        let handler = hdlr.payload(bytes)?.get(8..12)?;
        if !KEPT_TRACKS.iter().any(|k| k.as_slice() == handler) {
            return None;
        }
    }
    let mut payload = Vec::new();
    for child in children {
        let data = child.payload(bytes)?;
        match &child.kind {
            b"dinf" => {
                in_this_file(bytes, child)?;
                put_box(&mut payload, child.kind, data)?;
            }
            b"trak" | b"mdia" | b"minf" | b"stbl" => {
                on_the_way(&at.kind, &child.kind)?;
                payload.extend_from_slice(&movie(bytes, child, map)?);
            }
            kind if DROPPED_MOVIE.contains(&kind) => {}
            b"mvhd" | b"tkhd" | b"mdhd" => put_box(&mut payload, child.kind, &undated(data)?)?,
            b"stco" | b"co64" => {
                on_the_way(&at.kind, &child.kind)?;
                put_box(
                    &mut payload,
                    child.kind,
                    &chunk_offsets(data, &child.kind == b"co64", map)?,
                )?;
            }
            kind if KNOWN_MOVIE.contains(&kind) => put_box(&mut payload, child.kind, data)?,
            // `mvex`, `saio` and anything else.
            _ => return None,
        }
    }
    let mut out = Vec::with_capacity(payload.len().checked_add(16)?);
    put_box(&mut out, at.kind, &payload)?;
    Some(out)
}

/// A movie, track or media header's payload (ISO/IEC 14496-12 §8.2.2,
/// §8.3.2, §8.4.2) with its creation and modification times, when the
/// burst was taken, set to 0: 32 bits each in version 0, 64 in version 1.
fn undated(payload: &[u8]) -> Option<Vec<u8>> {
    let width = match payload.first()? {
        0 => 4usize,
        1 => 8,
        _ => return None,
    };
    let mut out = payload.to_vec();
    out.get_mut(4..4usize.checked_add(width.checked_mul(2)?)?)?
        .fill(0);
    Some(out)
}

/// `Some` when `child`, a container on the way to a sample table or a
/// chunk offset box, is where ISO/IEC 14496-12 puts it: `moov`, `trak`
/// (§8.3.1), `mdia` (§8.4.1), `minf` (§8.4.4), `stbl` (§8.5.1) and the
/// `stco` or `co64` in it (§8.7.5), one inside the next. Anywhere else, a
/// table would skip the handler check in `mdia`, and an offset box would be
/// written again without being read or counted.
fn on_the_way(parent: &[u8; 4], child: &[u8; 4]) -> Option<()> {
    let expected: &[u8; 4] = match child {
        b"trak" => b"moov",
        b"mdia" => b"trak",
        b"minf" => b"mdia",
        b"stbl" => b"minf",
        b"stco" | b"co64" => b"stbl",
        _ => return None,
    };
    (parent == expected).then_some(())
}

/// Every track chunk's bytes (absolute, from its offset to its end) in a
/// movie box, read down to the sample tables through the same boxes as
/// [`movie`]. `seen` counts the chunks read so far, empty ones included
/// (each offset is still moved): more than [`MAX_ITEMS`] over every table
/// together makes it `None`, and so does a container or chunk offset box
/// off the path [`on_the_way`] follows.
fn track_chunks(
    bytes: &[u8],
    at: BoxAt,
    out: &mut Vec<(usize, usize)>,
    seen: &mut usize,
) -> Option<()> {
    let children = boxes(bytes, at.payload, at.end)?;
    if &at.kind == b"stbl" {
        let (count, ranges) = chunk_ranges(bytes, &children)?;
        *seen = seen.checked_add(count)?;
        if *seen > MAX_ITEMS {
            return None;
        }
        out.extend(ranges);
    }
    for child in children {
        match &child.kind {
            b"trak" | b"mdia" | b"minf" | b"stbl" => {
                on_the_way(&at.kind, &child.kind)?;
                track_chunks(bytes, child, out, seen)?;
            }
            b"stco" | b"co64" => on_the_way(&at.kind, &child.kind)?,
            _ => {}
        }
    }
    Some(())
}

/// `Some` when every data reference in a track's `dinf` (ISO/IEC 14496-12
/// §8.7.2) is this file: a `url ` with the self-contained flag. A chunk
/// offset into another file isn't moved by what's cut from this one.
fn in_this_file(bytes: &[u8], dinf: BoxAt) -> Option<()> {
    for dref in boxes(bytes, dinf.payload, dinf.end)? {
        if &dref.kind != b"dref" {
            continue;
        }
        let mut r = Reader::new(dref.payload(bytes)?);
        r.take(4)?;
        let count = usize::try_from(r.u32()?).ok()?;
        let entries = boxes(bytes, dref.payload.checked_add(8)?, dref.end)?;
        if entries.len() != count {
            return None;
        }
        for entry in entries {
            let flags = entry.payload(bytes)?.get(1..4)?;
            if &entry.kind != b"url " || flags.get(2)? & 1 == 0 {
                return None;
            }
        }
    }
    Some(())
}

/// Where each chunk of a track's samples is (ISO/IEC 14496-12 §8.7.4,
/// §8.7.3 and §8.7.5: samples per chunk, sample sizes and chunk offsets),
/// from a sample table's children, after how many chunks it has: absolute,
/// from its offset to its end, empty chunks left out. A chunk keeps its bytes together only if nothing
/// is removed from inside it, so that moving its offset moves every sample.
/// A table with more than one chunk offset, sample size or sample-to-chunk
/// box, or with more than [`MAX_ITEMS`] chunks, is unreadable: only the
/// first would be checked, while every chunk offset box is written again.
fn chunk_ranges(bytes: &[u8], children: &[BoxAt]) -> Option<(usize, Vec<(usize, usize)>)> {
    let count = |kinds: &[&[u8; 4]]| children.iter().filter(|c| kinds.contains(&&c.kind)).count();
    if count(&[b"stco", b"co64"]) > 1 || count(&[b"stsz", b"stz2"]) > 1 || count(&[b"stsc"]) > 1 {
        return None;
    }
    let find = |kind: &[u8; 4]| children.iter().find(|c| &c.kind == kind);
    let mut out = Vec::new();
    let Some(offsets) = find(b"stco").or_else(|| find(b"co64")) else {
        return Some((0, out));
    };
    if find(b"stz2").is_some() {
        return None;
    }
    let wide = &offsets.kind == b"co64";
    let mut chunks = Reader::new(offsets.payload(bytes)?);
    chunks.take(4)?;
    let chunk_count = chunks.u32()?;
    let count = usize::try_from(chunk_count).ok()?;
    if count > MAX_ITEMS {
        return None;
    }

    let mut sizes = Reader::new(find(b"stsz")?.payload(bytes)?);
    sizes.take(4)?;
    let uniform = sizes.u32()?;
    sizes.u32()?; // sample count

    let mut runs = Reader::new(find(b"stsc")?.payload(bytes)?);
    runs.take(4)?;
    let run_count = runs.u32()?;
    let run = |r: &mut Reader| Some((r.u32()?, r.u32()?, r.u32()?));
    let mut current = if run_count == 0 {
        None
    } else {
        Some(run(&mut runs)?)
    };
    let mut left = run_count.saturating_sub(1);
    let mut next = if left == 0 {
        None
    } else {
        Some(run(&mut runs)?)
    };

    for chunk in 1..=chunk_count {
        while next.is_some_and(|(first, _, _)| first <= chunk) {
            current = next;
            left = left.checked_sub(1)?;
            next = if left == 0 {
                None
            } else {
                Some(run(&mut runs)?)
            };
        }
        let per_chunk = current.filter(|&(first, _, _)| first <= chunk)?.1;
        let len = if uniform != 0 {
            u64::from(uniform).checked_mul(u64::from(per_chunk))?
        } else {
            (0..per_chunk).try_fold(0u64, |n, _| n.checked_add(u64::from(sizes.u32()?)))?
        };
        let start = usize::try_from(chunks.uint(if wide { 8 } else { 4 })?).ok()?;
        let len = usize::try_from(len).ok()?;
        if len > 0 {
            out.push((start, start.checked_add(len)?));
        }
    }
    Some((count, out))
}

/// A chunk offset box's payload (ISO/IEC 14496-12 §8.7.5) with each offset
/// moved with `map`.
fn chunk_offsets(
    payload: &[u8],
    wide: bool,
    map: &dyn Fn(usize) -> Option<usize>,
) -> Option<Vec<u8>> {
    let mut r = Reader::new(payload);
    let head = r.take(4)?;
    let count = r.u32()?;
    let width = if wide { 8 } else { 4 };
    let mut out = head.to_vec();
    out.extend_from_slice(&count.to_be_bytes());
    for _ in 0..count {
        let old = usize::try_from(r.uint(width)?).ok()?;
        put_uint(&mut out, u64::try_from(map(old)?).ok()?, width)?;
    }
    r.done().then_some(out)
}

#[cfg(test)]
#[path = "bmff_tests.rs"]
mod tests;
