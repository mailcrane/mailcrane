#![allow(clippy::indexing_slicing, clippy::arithmetic_side_effects)]

use std::collections::BTreeMap;

use proptest::prelude::*;

use super::super::tests::{assert_no_details, contains, fixture, gps_latitude, removed};
use super::super::{photo_details_status, strip_photo_details, PhotoDetails, Stripped};

const HEIFS: [&str; 5] = [
    "gps-xmp.heic",
    "gps-xmp.avif",
    "thumbnail.heic",
    "sequence.heic",
    "exif-in-idat.heic",
];

// ---------------------------------------------------------------- the oracle
//
// The boxes read the plain way, panicking on anything odd: the files here
// are the generator's or the code under test's output, both well formed.

#[derive(Clone, Copy, Debug)]
struct B {
    kind: [u8; 4],
    start: usize,
    payload: usize,
    end: usize,
}

fn be(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0, |n, &b| n << 8 | u64::from(b))
}

/// The boxes from `from` to `to`, which must fill it exactly.
fn walk(bytes: &[u8], from: usize, to: usize) -> Vec<B> {
    let mut out = Vec::new();
    let mut pos = from;
    while pos < to {
        let size = be(&bytes[pos..pos + 4]) as usize;
        let kind = bytes[pos + 4..pos + 8].try_into().unwrap();
        let (payload, end) = match size {
            1 => (pos + 16, pos + be(&bytes[pos + 8..pos + 16]) as usize),
            0 => (pos + 8, to),
            n => (pos + 8, pos + n),
        };
        assert!(end <= to, "{} runs past its container", show(kind));
        out.push(B {
            kind,
            start: pos,
            payload,
            end,
        });
        pos = end;
    }
    assert_eq!(pos, to, "the box sizes add up to the container");
    out
}

fn show(kind: [u8; 4]) -> String {
    String::from_utf8_lossy(&kind).into_owned()
}

fn top(bytes: &[u8]) -> Vec<B> {
    walk(bytes, 0, bytes.len())
}

fn one(boxes: &[B], kind: &[u8; 4]) -> B {
    let found: Vec<_> = boxes.iter().filter(|b| &b.kind == kind).collect();
    assert_eq!(found.len(), 1, "one {}", show(*kind));
    *found[0]
}

fn find(boxes: &[B], kind: &[u8; 4]) -> Option<B> {
    boxes.iter().find(|b| &b.kind == kind).copied()
}

/// `meta`'s children (after its version and flags).
fn meta_children(bytes: &[u8]) -> Vec<B> {
    let meta = one(&top(bytes), b"meta");
    walk(bytes, meta.payload + 4, meta.end)
}

/// Every item: its type and its bytes, read through `iinf` and `iloc`.
fn items(bytes: &[u8]) -> BTreeMap<u32, (Vec<u8>, Vec<u8>)> {
    let children = meta_children(bytes);
    let mut kinds = BTreeMap::new();
    let iinf = one(&children, b"iinf");
    let skip = if bytes[iinf.payload] == 0 { 6 } else { 8 };
    for infe in walk(bytes, iinf.payload + skip, iinf.end) {
        let p = infe.payload;
        let (id, at) = match bytes[p] {
            2 => (be(&bytes[p + 4..p + 6]) as u32, p + 8),
            3 => (be(&bytes[p + 4..p + 8]) as u32, p + 10),
            v => panic!("infe version {v}"),
        };
        kinds.insert(id, bytes[at..at + 4].to_vec());
    }
    let idat = find(&children, b"idat");
    let iloc = one(&children, b"iloc");
    let p = iloc.payload;
    let version = bytes[p];
    let (offset_size, length_size) = ((bytes[p + 4] >> 4) as usize, (bytes[p + 4] & 15) as usize);
    let base_size = (bytes[p + 5] >> 4) as usize;
    let index_size = if version == 0 {
        0
    } else {
        (bytes[p + 5] & 15) as usize
    };
    let mut at = p + 6;
    let mut take = |n: usize| {
        let v = be(&bytes[at..at + n]);
        at += n;
        v
    };
    let count = take(if version < 2 { 2 } else { 4 });
    let mut out = BTreeMap::new();
    for _ in 0..count {
        let id = take(if version < 2 { 2 } else { 4 }) as u32;
        let method = if version == 0 { 0 } else { take(2) & 15 };
        assert_eq!(take(2), 0, "data in this file");
        let base = take(base_size) as usize;
        let mut data = Vec::new();
        for _ in 0..take(2) {
            take(index_size);
            let start = base + take(offset_size) as usize;
            let len = take(length_size) as usize;
            let origin = match method {
                0 => 0,
                1 => idat.expect("an idat").payload,
                m => panic!("construction method {m}"),
            };
            data.extend_from_slice(&bytes[origin + start..origin + start + len]);
        }
        let kind = kinds.remove(&id).expect("every located item is listed");
        assert!(out.insert(id, (kind, data)).is_none());
    }
    assert!(kinds.is_empty(), "every listed item is located: {kinds:?}");
    out
}

/// `iref`'s references: type, from, to.
fn refs(bytes: &[u8]) -> Vec<([u8; 4], u32, Vec<u32>)> {
    let children = meta_children(bytes);
    let Some(iref) = find(&children, b"iref") else {
        return Vec::new();
    };
    let w = if bytes[iref.payload] == 0 { 2 } else { 4 };
    walk(bytes, iref.payload + 4, iref.end)
        .into_iter()
        .map(|r| {
            let p = r.payload;
            let from = be(&bytes[p..p + w]) as u32;
            let n = be(&bytes[p + w..p + w + 2]) as usize;
            let to = (0..n)
                .map(|i| be(&bytes[p + w + 2 + i * w..p + w + 2 + (i + 1) * w]) as u32)
                .collect();
            assert_eq!(p + w + 2 + n * w, r.end);
            (r.kind, from, to)
        })
        .collect()
}

/// `ipco`'s bytes and each item's property associations, raw.
fn properties(bytes: &[u8]) -> (Vec<u8>, BTreeMap<u32, Vec<u8>>) {
    let children = meta_children(bytes);
    let iprp = one(&children, b"iprp");
    let inner = walk(bytes, iprp.payload, iprp.end);
    let ipco = one(&inner, b"ipco");
    let ipma = one(&inner, b"ipma");
    let p = ipma.payload;
    let w = if bytes[p] == 0 { 2 } else { 4 };
    let pw = if bytes[p + 3] & 1 == 1 { 2 } else { 1 };
    let mut at = p + 8;
    let mut map = BTreeMap::new();
    for _ in 0..be(&bytes[p + 4..p + 8]) {
        let id = be(&bytes[at..at + w]) as u32;
        let n = bytes[at + w] as usize;
        map.insert(id, bytes[at + w + 1..at + w + 1 + n * pw].to_vec());
        at += w + 1 + n * pw;
    }
    assert_eq!(at, ipma.end);
    (bytes[ipco.start..ipco.end].to_vec(), map)
}

/// Every chunk offset in the movie (stco and co64), in order.
fn chunk_offsets(bytes: &[u8]) -> Vec<usize> {
    fn visit(bytes: &[u8], b: B, out: &mut Vec<usize>) {
        match &b.kind {
            b"moov" | b"trak" | b"mdia" | b"minf" | b"stbl" => {
                for child in walk(bytes, b.payload, b.end) {
                    visit(bytes, child, out);
                }
            }
            b"stco" | b"co64" => {
                let w = if &b.kind == b"co64" { 8 } else { 4 };
                let n = be(&bytes[b.payload + 4..b.payload + 8]) as usize;
                for i in 0..n {
                    let at = b.payload + 8 + i * w;
                    out.push(be(&bytes[at..at + w]) as usize);
                }
            }
            _ => {}
        }
    }
    let mut out = Vec::new();
    if let Some(moov) = find(&top(bytes), b"moov") {
        visit(bytes, moov, &mut out);
    }
    out
}

fn is_metadata(kind: &[u8]) -> bool {
    kind == b"Exif" || kind == b"mime"
}

// ---------------------------------------------------------------- the fixtures

#[test]
fn image_meta_bmff_fixtures_lose_exif_and_xmp_and_keep_every_image_item() {
    for name in HEIFS {
        let original = fixture(name);
        assert_eq!(photo_details_status(&original), PhotoDetails::Has, "{name}");
        let out = removed(&original);
        assert_no_details(&out);
        assert!(out.len() < original.len(), "{name} shrinks");
        // The box sizes add up to the file, at every level the oracle reads.
        top(&out);

        let before = items(&original);
        let after = items(&out);
        let kept: BTreeMap<_, _> = before
            .iter()
            .filter(|(_, (kind, _))| !is_metadata(kind))
            .map(|(id, v)| (*id, v.clone()))
            .collect();
        assert!(kept.len() < before.len(), "{name} had metadata items");
        assert_eq!(after, kept, "{name}: the same image items, byte for byte");

        // Properties (codec configuration, size, rotation, mirror) unchanged
        // and still tied to the same items.
        let (ipco_before, assoc_before) = properties(&original);
        let (ipco_after, assoc_after) = properties(&out);
        assert_eq!(ipco_after, ipco_before, "{name}: ipco");
        let assoc_kept: BTreeMap<_, _> = assoc_before
            .into_iter()
            .filter(|(id, _)| kept.contains_key(id))
            .collect();
        assert_eq!(assoc_after, assoc_kept, "{name}: ipma");

        // References keep only the items that stay.
        let refs_kept: Vec<_> = refs(&original)
            .into_iter()
            .filter(|(_, from, _)| kept.contains_key(from))
            .map(|(kind, from, to)| {
                let to: Vec<u32> = to.into_iter().filter(|id| kept.contains_key(id)).collect();
                (kind, from, to)
            })
            .filter(|(_, _, to)| !to.is_empty())
            .collect();
        assert_eq!(refs(&out), refs_kept, "{name}: iref");

        // Nothing left to remove, and the same bytes a second time.
        assert_eq!(strip_photo_details(&out), Stripped::Clean, "{name}");
    }
}

#[test]
fn image_meta_bmff_keeps_the_rotation_and_mirror() {
    let out = removed(&fixture("gps-xmp.heic"));
    assert!(contains(&properties(&out).0, b"\0\0\0\x09irot\x01"));
    let out = removed(&fixture("gps-xmp.avif"));
    assert!(contains(&properties(&out).0, b"\0\0\0\x09imir\x00"));
}

#[test]
fn image_meta_bmff_drops_the_references_that_name_only_removed_items() {
    // The image names its Exif and XMP (cdsc from the primary item): the
    // reference goes with them.
    assert_eq!(refs(&fixture("gps-xmp.avif")).len(), 1);
    assert!(refs(&removed(&fixture("gps-xmp.avif"))).is_empty());
    // The thumbnail and the grid's tiles stay.
    assert_eq!(
        refs(&removed(&fixture("thumbnail.heic"))),
        vec![(*b"thmb", 2, vec![1])]
    );
    assert_eq!(
        refs(&removed(&fixture("exif-in-idat.heic"))),
        vec![(*b"dimg", 1, vec![2, 3])]
    );
}

#[test]
fn image_meta_bmff_moves_the_chunk_offsets_with_the_samples() {
    let original = fixture("sequence.heic");
    let out = removed(&original);
    let before = chunk_offsets(&original);
    let after = chunk_offsets(&out);
    assert_eq!(before.len(), 3);
    assert_eq!(after.len(), 3);
    let samples: [&[u8]; 3] = [
        b"SAMPLE-1-example",
        b"SAMPLE-2-example",
        b"VIDEO-SAMPLE-example",
    ];
    for ((old, new), sample) in before.iter().zip(&after).zip(samples) {
        assert_eq!(&original[*old..old + sample.len()], sample);
        assert_eq!(&out[*new..new + sample.len()], sample);
    }
    // The movie's and the tracks' user data and metadata are gone.
    assert!(!contains(&out, b"udta"));
    let moov = one(&top(&out), b"moov");
    assert!(!contains(&out[moov.start..moov.end], b"meta"));
}

#[test]
fn image_meta_bmff_drops_free_boxes_and_writes_a_64_bit_size_as_32() {
    let original = fixture("gps-xmp.heic");
    assert!(find(&top(&original), b"free").is_some());
    assert!(find(&top(&removed(&original)), b"free").is_none());

    let original = fixture("thumbnail.heic");
    let mdat = one(&top(&original), b"mdat");
    assert_eq!(mdat.payload - mdat.start, 16);
    let out = removed(&original);
    let mdat = one(&top(&out), b"mdat");
    assert_eq!(mdat.payload - mdat.start, 8);
}

#[test]
fn image_meta_bmff_reads_a_meta_box_before_the_ftyp() {
    // Swapping the first two boxes leaves the mdat where it was, so every
    // offset still holds.
    let original = fixture("gps-xmp.heic");
    let boxes = top(&original);
    let (ftyp, meta) = (boxes[0], boxes[1]);
    assert_eq!((&ftyp.kind, &meta.kind), (b"ftyp", b"meta"));
    let mut swapped = original[meta.start..meta.end].to_vec();
    swapped.extend_from_slice(&original[ftyp.start..ftyp.end]);
    swapped.extend_from_slice(&original[meta.end..]);
    let out = removed(&swapped);
    assert_no_details(&out);
    assert_eq!(top(&out)[0].kind, *b"meta");
    assert_eq!(items(&out), items(&removed(&original)));
}

// ---------------------------------------------------------------- what it can't follow

/// Where `gps-xmp.heic`'s `iloc` entries start (version 1, 4-byte offsets
/// and lengths, no base offset: 16 bytes each, Exif then image then XMP).
fn iloc_entry(bytes: &[u8], n: usize) -> usize {
    let iloc = one(&meta_children(bytes), b"iloc");
    iloc.payload + 8 + 16 * n
}

fn unreadable(bytes: &[u8], what: &str) {
    assert_eq!(strip_photo_details(bytes), Stripped::Unreadable, "{what}");
    assert_eq!(
        photo_details_status(bytes),
        PhotoDetails::Unreadable,
        "{what}"
    );
}

#[test]
fn image_meta_bmff_items_it_cant_locate_are_unreadable() {
    let original = fixture("gps-xmp.heic");

    // Construction method 2: bytes from other items.
    let mut bytes = original.clone();
    bytes[iloc_entry(&original, 1) + 3] = 2;
    unreadable(&bytes, "construction method 2");

    // Data in another file.
    let mut bytes = original.clone();
    bytes[iloc_entry(&original, 1) + 5] = 1;
    unreadable(&bytes, "a data reference");

    // One item more than the box holds.
    let mut bytes = original.clone();
    let at = iloc_entry(&bytes, 0) - 1;
    bytes[at] += 1;
    unreadable(&bytes, "a broken iloc");

    // The image's bytes inside the Exif's, wholly or in part.
    let exif_offset = original[iloc_entry(&original, 0) + 8..][..4].to_vec();
    let mut bytes = original.clone();
    let at = iloc_entry(&bytes, 1) + 8;
    bytes[at..at + 4].copy_from_slice(&exif_offset);
    unreadable(&bytes, "an image inside the Exif");
    let mut bytes = original.clone();
    let start = u32::from_be_bytes(exif_offset.try_into().unwrap());
    bytes[at..at + 4].copy_from_slice(&(start + 10).to_be_bytes());
    unreadable(&bytes, "an image overlapping the Exif");

    // An extent of no length, or past the mdat.
    let mut bytes = original.clone();
    let at = iloc_entry(&bytes, 1) + 12;
    bytes[at..at + 4].copy_from_slice(&[0; 4]);
    unreadable(&bytes, "an empty extent");
    let mut bytes = original.clone();
    bytes[at..at + 4].copy_from_slice(&[0, 0, 0x10, 0]);
    unreadable(&bytes, "an extent past the mdat");

    // An Exif item with no location: nothing says which bytes to cut.
    let mut bytes = original.clone();
    let at = iloc_entry(&bytes, 0);
    bytes[at..at + 2].copy_from_slice(&[0, 9]);
    unreadable(&bytes, "an Exif with no location");
}

/// The `n`th track's `minf` and `stbl` children in `sequence.heic`.
fn track(bytes: &[u8], n: usize) -> (Vec<B>, Vec<B>) {
    let inside = |b: B, kind: &[u8; 4]| one(&walk(bytes, b.payload, b.end), kind);
    let moov = one(&top(bytes), b"moov");
    let trak = walk(bytes, moov.payload, moov.end)
        .into_iter()
        .filter(|b| &b.kind == b"trak")
        .nth(n)
        .unwrap();
    let minf = inside(inside(trak, b"mdia"), b"minf");
    let stbl = one(&walk(bytes, minf.payload, minf.end), b"stbl");
    (
        walk(bytes, minf.payload, minf.end),
        walk(bytes, stbl.payload, stbl.end),
    )
}

fn at(bytes: &[u8], what: &[u8]) -> usize {
    bytes.windows(what.len()).position(|w| w == what).unwrap()
}

#[test]
fn image_meta_bmff_tracks_it_cant_follow_are_unreadable() {
    let original = fixture("sequence.heic");
    let (minf, stbl) = track(&original, 0);

    // A chunk with the Exif inside it: its offset can't move every sample.
    let image = at(&original, b"HEVC-IMAGE-example-");
    let samples = at(&original, b"SAMPLE-1-example");
    assert!(image < samples);
    let mut bytes = original.clone();
    let stco = one(&stbl, b"stco");
    let first = stco.payload + 8;
    bytes[first..first + 4].copy_from_slice(&(image as u32 + 4).to_be_bytes());
    let stsz = one(&stbl, b"stsz");
    let size = stsz.payload + 12;
    bytes[size..size + 4].copy_from_slice(&((samples - image) as u32).to_be_bytes());
    unreadable(&bytes, "a chunk around the Exif");

    // No sample sizes to tell where a chunk ends.
    let mut bytes = original.clone();
    bytes[stsz.start + 4..stsz.start + 8].copy_from_slice(b"abcd");
    unreadable(&bytes, "no sample sizes");

    // Samples in another file.
    let mut bytes = original.clone();
    let url = at(&original[..], b"url ");
    assert!(one(&minf, b"dinf").payload < url);
    bytes[url + 7] = 0;
    unreadable(&bytes, "samples in another file");
}

/// The `n`th track's `trak`, `mdia`, `minf` and `stbl` in `sequence.heic`.
fn track_boxes(bytes: &[u8], n: usize) -> (B, B, B, B) {
    let inside = |b: B, kind: &[u8; 4]| one(&walk(bytes, b.payload, b.end), kind);
    let moov = one(&top(bytes), b"moov");
    let trak = walk(bytes, moov.payload, moov.end)
        .into_iter()
        .filter(|b| &b.kind == b"trak")
        .nth(n)
        .unwrap();
    let mdia = inside(trak, b"mdia");
    let minf = inside(mdia, b"minf");
    (trak, mdia, minf, inside(minf, b"stbl"))
}

/// `sequence.heic` with `extra` put in at `at`, inside `parents` (whose
/// sizes grow with it). The movie's own `udta`, which is dropped, gives up
/// as many bytes, so the `mdat` and every offset into it stay where they
/// were.
fn with_box(original: &[u8], parents: &[B], at: usize, extra: &[u8]) -> Vec<u8> {
    let moov = one(&top(original), b"moov");
    let udta = walk(original, moov.payload, moov.end)
        .into_iter()
        .rfind(|b| &b.kind == b"udta")
        .unwrap();
    assert!(at <= udta.start && extra.len() <= udta.end - udta.payload);
    let mut bytes = original[..udta.end - extra.len()].to_vec();
    bytes.extend_from_slice(&original[udta.end..]);
    let size = (udta.end - udta.start - extra.len()) as u32;
    bytes[udta.start..udta.start + 4].copy_from_slice(&size.to_be_bytes());
    for parent in parents {
        assert!(parent.start < at && at <= parent.end);
        let size = be(&bytes[parent.start..parent.start + 4]) as usize + extra.len();
        bytes[parent.start..parent.start + 4].copy_from_slice(&(size as u32).to_be_bytes());
    }
    bytes.splice(at..at, extra.iter().copied());
    assert_eq!(bytes.len(), original.len());
    bytes
}

/// A chunk offset box (ISO/IEC 14496-12 §8.7.5): `stco` with 32-bit
/// offsets, `co64` with 64-bit ones.
fn offsets_box(kind: &[u8; 4], offsets: &[u64]) -> Vec<u8> {
    let mut payload = (offsets.len() as u32).to_be_bytes().to_vec();
    for &offset in offsets {
        if kind == b"co64" {
            payload.extend_from_slice(&offset.to_be_bytes());
        } else {
            payload.extend_from_slice(&(offset as u32).to_be_bytes());
        }
    }
    full(kind, 0, &payload)
}

#[test]
fn image_meta_bmff_a_sample_table_with_two_of_a_box_is_unreadable() {
    let original = fixture("sequence.heic");
    let (trak, mdia, minf, stbl) = track_boxes(&original, 0);
    let parents = [trak, mdia, minf, stbl];
    let children = walk(&original, stbl.payload, stbl.end);
    let copy = |kind: &[u8; 4]| {
        let b = one(&children, kind);
        original[b.start..b.end].to_vec()
    };
    let (first, last) = (stbl.payload, stbl.end);
    let between = one(&children, b"stsz").start;

    // The control: a box the table may hold, put in the same way, strips.
    let bytes = with_box(&original, &parents, last, &full(b"stss", 0, &[0; 4]));
    let samples = |out: &[u8]| -> Vec<Vec<u8>> {
        chunk_offsets(out)
            .into_iter()
            .map(|at| out[at..at + 16].to_vec())
            .collect()
    };
    let out = removed(&bytes);
    assert_no_details(&out);
    assert_eq!(samples(&out), samples(&removed(&original)));

    // The issue's case: an empty stco first, and a co64 whose chunk starts
    // in the image and runs across the Exif. Only the first was checked,
    // and the second was written again all the same.
    let exif = at(&original, b"\0\0\0\x06Exif");
    let mut empty_then_wide = offsets_box(b"stco", &[]);
    empty_then_wide.extend(offsets_box(b"co64", &[exif as u64 - 4]));
    unreadable(
        &with_box(&original, &parents, first, &empty_then_wide),
        "an empty stco and a co64 across the Exif",
    );

    for (what, extra) in [
        (
            "a co64 across the Exif",
            offsets_box(b"co64", &[exif as u64 - 4]),
        ),
        ("a second stco", copy(b"stco")),
        ("an empty second stco", offsets_box(b"stco", &[])),
        ("a second stsz", copy(b"stsz")),
        ("a stz2", full(b"stz2", 0, &[0, 0, 0, 8, 0, 0, 0, 0])),
        ("a second stsc", copy(b"stsc")),
    ] {
        for (place, at) in [("first", first), ("between", between), ("last", last)] {
            unreadable(
                &with_box(&original, &parents, at, &extra),
                &format!("{what}, {place}"),
            );
        }
    }

    // Two co64, in the track that has one.
    let (trak, mdia, minf, stbl) = track_boxes(&original, 1);
    let co64 = one(&walk(&original, stbl.payload, stbl.end), b"co64");
    for (place, at) in [("first", stbl.payload), ("last", stbl.end)] {
        unreadable(
            &with_box(
                &original,
                &[trak, mdia, minf, stbl],
                at,
                &original[co64.start..co64.end],
            ),
            &format!("a second co64, {place}"),
        );
    }
}

/// A movie (ISO/IEC 14496-12 §8.3 to §8.5) of one track whose handler is
/// `handler`, with `table` as its sample table's children.
fn movie_of(handler: &[u8; 4], table: &[u8]) -> Vec<u8> {
    let mut hdlr = vec![0; 4];
    hdlr.extend_from_slice(handler);
    hdlr.extend_from_slice(&[0; 13]);
    let mut mdia = full(b"hdlr", 0, &hdlr);
    mdia.extend(bx(b"minf", &bx(b"stbl", table)));
    let mut bytes = b"\0\0\0\x14ftypmsf1\0\0\0\0mif1".to_vec();
    bytes.extend(bx(b"moov", &bx(b"trak", &bx(b"mdia", &mdia))));
    bytes
}

#[test]
fn image_meta_bmff_a_table_with_no_chunk_offsets_reads_its_other_boxes() {
    // One stsz and no chunk offset box: nothing in mdat to follow.
    let stsz = full(b"stsz", 0, &[0; 8]);
    assert_eq!(
        strip_photo_details(&movie_of(b"pict", &stsz)),
        Stripped::Clean
    );
    let mut two = stsz.clone();
    two.extend_from_slice(&stsz);
    unreadable(&movie_of(b"pict", &two), "two stsz and no stco");
    // A timed metadata track is refused even with nothing in mdat.
    unreadable(&movie_of(b"meta", &stsz), "a metadata track");
}

#[test]
fn image_meta_bmff_sample_tables_only_where_the_standard_puts_them() {
    // ISO/IEC 14496-12 §8.3.1 to §8.5.1: moov, trak, mdia, minf, stbl and
    // nothing else. A table reached any other way would skip the handler
    // check in mdia, and its chunk offsets would be written again without
    // being counted.
    let stsz = full(b"stsz", 0, &[0; 8]);
    let stbl = bx(b"stbl", &stsz);
    let mut hdlr = vec![0; 4];
    hdlr.extend_from_slice(b"meta");
    hdlr.extend_from_slice(&[0; 13]);
    let hdlr = full(b"hdlr", 0, &hdlr);
    let mdia_with = |inner: &[u8]| {
        let mut mdia = hdlr.clone();
        mdia.extend_from_slice(inner);
        bx(b"mdia", &mdia)
    };
    let file = |moov: &[u8]| {
        let mut bytes = b"\0\0\0\x14ftypmsf1\0\0\0\0mif1".to_vec();
        bytes.extend(bx(b"moov", moov));
        bytes
    };
    for (what, moov) in [
        ("moov/stbl", stbl.clone()),
        ("moov/trak/stbl", bx(b"trak", &stbl)),
        ("moov/trak/minf/stbl", bx(b"trak", &bx(b"minf", &stbl))),
        ("moov/minf/stbl", bx(b"minf", &stbl)),
        ("moov/mdia/minf/stbl", mdia_with(&bx(b"minf", &stbl))),
        ("moov/trak/mdia/stbl", bx(b"trak", &mdia_with(&stbl))),
        ("moov/trak/trak", bx(b"trak", &bx(b"trak", &[]))),
        (
            "moov/trak/mdia/minf/stbl/stbl",
            bx(b"trak", &mdia_with(&bx(b"minf", &bx(b"stbl", &stbl)))),
        ),
        (
            "moov/trak/mdia/minf/stbl/trak",
            bx(
                b"trak",
                &mdia_with(&bx(b"minf", &bx(b"stbl", &bx(b"trak", &[])))),
            ),
        ),
    ] {
        unreadable(&file(&moov), what);
    }
}

#[test]
fn image_meta_bmff_chunk_offsets_outside_a_sample_table_are_unreadable() {
    // A stco anywhere but in a stbl was written again without being read
    // or counted: with millions of entries, the stripper hung (#3182).
    let original = fixture("sequence.heic");
    let (trak, mdia, minf, stbl) = track_boxes(&original, 0);
    let stco = one(&walk(&original, stbl.payload, stbl.end), b"stco");
    let stray = original[stco.start..stco.end].to_vec();
    let moov = one(&top(&original), b"moov");
    // with_box keeps moov's size: its udta gives up the bytes.
    for (what, parents, at) in [
        ("a stco in moov", vec![], moov.payload),
        ("a stco in trak", vec![trak], trak.end),
        ("a stco in mdia", vec![trak, mdia], mdia.end),
        ("a stco in minf", vec![trak, mdia, minf], minf.end),
    ] {
        unreadable(&with_box(&original, &parents, at, &stray), what);
    }
}

#[test]
fn image_meta_bmff_a_track_with_two_handlers_is_unreadable() {
    // A second hdlr was copied without being read: a timed metadata track
    // behind a picture one.
    let original = fixture("sequence.heic");
    let (trak, mdia, _, _) = track_boxes(&original, 0);
    let hdlr = one(&walk(&original, mdia.payload, mdia.end), b"hdlr");
    let mut second = original[hdlr.start..hdlr.end].to_vec();
    let handler = at(&second, b"pict");
    second[handler..handler + 4].copy_from_slice(b"meta");
    unreadable(
        &with_box(&original, &[trak, mdia], hdlr.end, &second),
        "a second handler",
    );
}

#[test]
fn image_meta_bmff_matches_xmp_by_its_media_type() {
    assert!(super::is_xmp(b"application/rdf+xml"));
    assert!(super::is_xmp(b"Application/RDF+XML"));
    assert!(super::is_xmp(b"application/rdf+xml; charset=utf-8"));
    assert!(super::is_xmp(b" application/rdf+xml ;charset=\"utf-8\""));
    assert!(!super::is_xmp(b"application/rdf+xmlx"));
    assert!(!super::is_xmp(b"text/plain"));

    // The XMP item of gps-xmp.heic, its type in capitals, still goes.
    let mut bytes = fixture("gps-xmp.heic");
    let ty = at(&bytes, b"application/rdf+xml");
    bytes[ty..ty + 19].copy_from_slice(b"Application/RDF+XML");
    let out = removed(&bytes);
    assert_no_details(&out);
    assert!(!items(&out).values().any(|(kind, _)| is_metadata(kind)));
}

/// `original` with the first `from` in it replaced by `to`, of equal length.
fn patched(original: &[u8], from: &[u8], to: &[u8]) -> Vec<u8> {
    assert_eq!(from.len(), to.len());
    let mut bytes = original.to_vec();
    let start = at(&bytes, from);
    bytes[start..start + to.len()].copy_from_slice(to);
    bytes
}

/// The copy of a photo that isn't checked in full: the details this knows
/// gone, and the status `Unreadable`.
fn partly(bytes: &[u8], what: &str) -> Vec<u8> {
    let out = match strip_photo_details(bytes) {
        Stripped::Partly(out) => out,
        other => panic!("{what}: expected Partly, got {other:?}"),
    };
    assert_eq!(
        photo_details_status(bytes),
        PhotoDetails::Unreadable,
        "{what}"
    );
    // Nothing more to take out of the copy, and still not called clean.
    unreadable(&out, what);
    out
}

#[test]
fn image_meta_bmff_items_of_an_unknown_type_still_lose_the_exif_and_xmp() {
    // A picture item beside the Exif (with a GPS location) and XMP, its type
    // changed: the same file as the picture's comes out, but for the type.
    // Types are case-sensitive, and a j2k1 item can hold details of its own.
    let original = fixture("gps-xmp.heic");
    let stripped = removed(&original);
    for kind in [
        b"uri ", b"zzzz", b"exif", b"HVC1", b"j2k1", b"evc1", b"it35",
    ] {
        let out = partly(&patched(&original, b"hvc1", kind), &show(*kind));
        assert_no_details(&out);
        assert!(out == patched(&stripped, b"hvc1", kind), "{}", show(*kind));
    }
    // 32-bit item IDs (infe version 3), and an item in idat.
    let avif = fixture("gps-xmp.avif");
    let out = partly(
        &patched(&avif, b"av01\0", b"uri \0"),
        "a uri item, version 3",
    );
    assert!(out == patched(&removed(&avif), b"av01\0", b"uri \0"));
    let grid = fixture("exif-in-idat.heic");
    let out = partly(&patched(&grid, b"grid", b"uri "), "a uri item in idat");
    assert!(out == patched(&removed(&grid), b"grid", b"uri "));
}

#[test]
fn image_meta_bmff_mime_items_other_than_xmp_stay_and_the_exif_goes() {
    let original = fixture("gps-xmp.heic");
    for content_type in [
        b"application/rdf+xmx",
        b"application/json; v",
        b"Text/Plain;charset=",
        b"image/jpeg         ",
        b"\0pplication/rdf+xml",
    ] {
        let what = String::from_utf8_lossy(content_type);
        let out = partly(
            &patched(&original, b"application/rdf+xml", content_type),
            &what,
        );
        assert!(!contains(&out, &gps_latitude()), "{what}: the Exif's GPS");
        let kinds: Vec<_> = items(&out).into_values().map(|(kind, _)| kind).collect();
        assert_eq!(kinds, [b"hvc1", b"mime"], "{what}");
    }
}

#[test]
fn image_meta_bmff_an_item_with_a_place_but_no_entry_still_loses_the_exif() {
    // The image's location names item 9, which iinf doesn't list.
    let mut bytes = fixture("gps-xmp.heic");
    let id = iloc_entry(&bytes, 1);
    assert_eq!(&bytes[id..id + 2], &[0, 1]);
    bytes[id + 1] = 9;
    assert_no_details(&partly(&bytes, "an item with no type"));
}

#[test]
fn image_meta_bmff_an_unknown_item_and_nothing_to_remove_is_unreadable() {
    let stripped = removed(&fixture("gps-xmp.heic"));
    unreadable(&patched(&stripped, b"hvc1", b"uri "), "a uri item alone");
}

/// A photo with `items` (type and bytes) as items 1, 2 and so on, their bytes
/// in one `mdat`. The bytes at `split` of an item start its second extent.
fn photo_of(items: &[(&[u8; 4], &[u8])], split: Option<usize>) -> Vec<u8> {
    photo_with(items, split, &[])
}

/// As [`photo_of`], with `extra` as `meta`'s last children.
fn photo_with(items: &[(&[u8; 4], &[u8])], split: Option<usize>, extra: &[u8]) -> Vec<u8> {
    let count = (items.len() as u16).to_be_bytes();
    let mut infes = count.to_vec();
    for (n, (kind, _)) in (1u16..).zip(items) {
        let mut infe = n.to_be_bytes().to_vec();
        infe.extend_from_slice(&[0, 0]);
        infe.extend_from_slice(*kind);
        infe.push(0);
        infes.extend(full(b"infe", 2, &infe));
    }
    // Written twice: its length doesn't depend on where the mdat starts.
    let meta = |mdat: usize| {
        let mut iloc = vec![0x44, 0];
        iloc.extend_from_slice(&count);
        let mut pos = mdat;
        for (n, (_, data)) in (1u16..).zip(items) {
            let cut = split.filter(|&at| at < data.len());
            let extents = match cut {
                Some(at) => vec![at, data.len() - at],
                None => vec![data.len()],
            };
            iloc.extend_from_slice(&n.to_be_bytes());
            iloc.extend_from_slice(&[0, 0]);
            iloc.extend_from_slice(&(extents.len() as u16).to_be_bytes());
            for len in extents {
                iloc.extend_from_slice(&(pos as u32).to_be_bytes());
                iloc.extend_from_slice(&(len as u32).to_be_bytes());
                pos += len;
            }
        }
        let mut children = full(b"iinf", 0, &infes);
        children.extend(full(b"iloc", 0, &iloc));
        children.extend_from_slice(extra);
        full(b"meta", 0, &children)
    };
    let mut bytes = FTYP_HEIC.to_vec();
    let mdat = bytes.len() + meta(0).len() + 8;
    bytes.extend(meta(mdat));
    let data: Vec<u8> = items.iter().flat_map(|(_, data)| data.to_vec()).collect();
    bytes.extend(bx(b"mdat", &data));
    bytes
}

#[test]
fn image_meta_bmff_a_jpeg_item_with_no_details_is_a_picture() {
    let exif = b"\0\0\0\0Ann Example";
    let jpeg = removed(&fixture("gps-camera-owner.jpg"));
    for split in [None, Some(30)] {
        let photo = photo_of(&[(b"grid", GRID), (b"jpeg", &jpeg)], split);
        assert_eq!(strip_photo_details(&photo), Stripped::Clean, "{split:?}");
        // Beside an Exif, which goes, and the JPEG's offset moves.
        let photo = photo_of(&[(b"Exif", exif), (b"jpeg", &jpeg)], split);
        let out = removed(&photo);
        assert_no_details(&out);
        assert!(items(&out)[&2].1 == jpeg, "{split:?}: the JPEG is whole");
    }
}

#[test]
fn image_meta_bmff_a_jpeg_item_with_details_is_not_checked_in_full() {
    let exif = b"\0\0\0\0Ann Example";
    let jpeg = fixture("gps-camera-owner.jpg");
    for split in [None, Some(30)] {
        let photo = photo_of(&[(b"grid", GRID), (b"jpeg", &jpeg)], split);
        unreadable(&photo, "a JPEG with an Exif of its own");
        let photo = photo_of(&[(b"Exif", exif), (b"jpeg", &jpeg)], split);
        let out = partly(&photo, "an Exif item and a JPEG with one of its own");
        assert!(!items(&out).contains_key(&1), "the Exif item goes");
    }
    // Not a JPEG at all (its header can be in a property of its own).
    unreadable(&photo_of(&[(b"jpeg", b"Ann Example")], None), "no SOI");
}

#[test]
fn image_meta_bmff_reads_a_jpeg_item_in_idat() {
    let photo = |jpeg: &[u8]| {
        let mut children = full(
            b"iinf",
            0,
            &[&[0, 1][..], &full(b"infe", 2, b"\0\x01\0\0jpeg\0")].concat(),
        );
        // Version 1: item 1, construction method 1, one extent from 0.
        let mut iloc = vec![0x44, 0, 0, 1, 0, 1, 0, 1, 0, 0, 0, 1, 0, 0, 0, 0];
        iloc.extend_from_slice(&(jpeg.len() as u32).to_be_bytes());
        children.extend(full(b"iloc", 1, &iloc));
        children.extend(bx(b"idat", jpeg));
        [FTYP_HEIC.to_vec(), full(b"meta", 0, &children)].concat()
    };
    let original = fixture("gps-camera-owner.jpg");
    let clean = photo(&removed(&original));
    assert_eq!(strip_photo_details(&clean), Stripped::Clean);
    unreadable(&photo(&original), "a JPEG in idat with an Exif of its own");
}

#[test]
fn image_meta_bmff_reads_jpeg_items_up_to_the_file_s_length() {
    // Two items on the same clean JPEG, which together are longer than the
    // file: a file could name the same bytes thousands of times.
    let jpeg = removed(&fixture("gps-camera-owner.jpg"));
    let photo = photo_of(&[(b"jpeg", &jpeg), (b"jpeg", b"x")], None);
    let iloc = one(&meta_children(&photo), b"iloc").payload;
    // Version 0 entries of 14 bytes after the 8-byte header.
    let (first, second) = (iloc + 8, iloc + 22);
    let mut shared = photo.clone();
    shared.copy_within(first + 6..first + 14, second + 6);
    // The mdat's last byte is no item's now: cut it off.
    let mdat = one(&top(&photo), b"mdat");
    shared.pop();
    let size = (mdat.end - mdat.start - 1) as u32;
    shared[mdat.start..mdat.start + 4].copy_from_slice(&size.to_be_bytes());
    assert!(2 * jpeg.len() > shared.len());
    unreadable(&shared, "the same JPEG twice");
}

#[test]
fn image_meta_bmff_keeps_every_picture_type() {
    // The grid item in turn as each type: the same file as the grid's comes
    // out, but for the type. The types whose bitstream is looked into are in
    // image_meta_bmff_looks_into_every_coded_item.
    let original = fixture("exif-in-idat.heic");
    let stripped = removed(&original);
    for kind in [
        b"mski", b"unci", b"grid", b"iovl", b"tmap", b"cfen", b"sato",
    ] {
        let out = removed(&patched(&original, b"grid", kind));
        assert_no_details(&out);
        assert!(out == patched(&stripped, b"grid", kind), "{}", show(*kind));
    }
}

#[test]
fn image_meta_bmff_a_grid_or_identity_item_holds_only_its_own_fields() {
    let wide = b"\0\x01\0\x01\0\0\0\x80\0\0\0\x30";
    let with = |start: &[u8]| [start, b"Ann Example"].concat();
    for split in [None, Some(3)] {
        for grid in [GRID, wide] {
            let photo = photo_of(&[(b"grid", grid)], split);
            assert_eq!(strip_photo_details(&photo), Stripped::Clean, "{split:?}");
            unreadable(&photo_of(&[(b"grid", &with(grid))], split), "text after");
            let photo = photo_of(&[(b"Exif", EXIF), (b"grid", &with(grid))], split);
            let out = partly(&photo, "text after a grid, and an Exif");
            assert!(!items(&out).contains_key(&1), "the Exif item goes");
        }
        // The flag says which of the two lengths it is.
        let long = [GRID, b"text"].concat();
        unreadable(&photo_of(&[(b"grid", &long)], split), "12 bytes of 8");
        unreadable(&photo_of(&[(b"grid", &wide[..8])], split), "8 bytes of 12");
        let photo = photo_of(&[(b"iden", b"Ann Example")], split);
        unreadable(&photo, "an identity image with text");
    }
    // As a file has it: an identity image with no place.
    let entry = full(b"infe", 2, b"\0\x01\0\0iden\0");
    let iinf = full(b"iinf", 0, &[&[0, 1][..], &entry].concat());
    let photo = [FTYP_HEIC.to_vec(), full(b"meta", 0, &iinf)].concat();
    assert_eq!(strip_photo_details(&photo), Stripped::Clean);
}

#[test]
fn image_meta_bmff_reads_at_most_4096_property_entries_over_every_ipma() {
    // Each box is within the limit; together they are at it, then past it.
    let ipma = |count: u32| {
        let mut entries = count.to_be_bytes().to_vec();
        for _ in 0..count {
            entries.extend_from_slice(&[0, 2, 1, 1]);
        }
        full(b"ipma", 0, &entries)
    };
    let photo = |last: u32| {
        let ipco = bx(b"ipco", &full(b"ispe", 0, &[0; 8]));
        let boxes = [ipco, ipma(1024).repeat(3), ipma(last)].concat();
        photo_with(&[(b"grid", GRID)], None, &bx(b"iprp", &boxes))
    };
    assert_eq!(strip_photo_details(&photo(1024)), Stripped::Clean);
    unreadable(&photo(1025), "4097 entries in four boxes");
}

/// `meta`'s `iprp`: `props` in an `ipco`, all of them item 1's and 2's.
fn iprp_of(props: &[Vec<u8>]) -> Vec<u8> {
    let mut ipma = vec![0, 0, 0, 2];
    for id in 1..=2 {
        ipma.extend_from_slice(&[0, id, props.len() as u8]);
        ipma.extend(1..=props.len() as u8);
    }
    let inner = [bx(b"ipco", &props.concat()), full(b"ipma", 0, &ipma)].concat();
    bx(b"iprp", &inner)
}

/// An `hvcC` box for `width`-byte lengths, with `nals` in an array each.
fn hvcc(width: u8, nals: &[&[u8]]) -> Vec<u8> {
    let mut payload = vec![1; 21];
    payload.extend_from_slice(&[width - 1, nals.len() as u8]);
    for nal in nals {
        payload.extend_from_slice(&[nal[0] >> 1, 0, 1, 0, nal.len() as u8]);
        payload.extend_from_slice(nal);
    }
    bx(b"hvcC", &payload)
}

/// An `avcC` with no parameter sets and 4-byte lengths, a `vvcC` with
/// neither profile nor parameter sets, and an `av1C`.
fn avcc() -> Vec<u8> {
    bx(b"avcC", &[1, 100, 0, 40, 0xFF, 0xE0, 0])
}
fn vvcc() -> Vec<u8> {
    bx(b"vvcC", &[0, 0, 0, 0, 0xFE, 0])
}
fn av1c() -> Vec<u8> {
    bx(b"av1C", &[0x81, 0, 0x0C, 0])
}
fn lhvc() -> Vec<u8> {
    bx(b"lhvC", &[1, 0xF0, 0, 0xFC, 3, 0])
}

const EXIF: &[u8] = b"\0\0\0\0Ann Example";
/// An HEVC slice, and a prefix SEI unit of an unregistered message.
const HEVC_SLICE: &[u8] = b"\x26\x01slice";
const HEVC_USER: &[u8] = b"\x4E\x01\x05\x1B0123456789abcdefAnn Example\x80";

fn sized(nals: &[&[u8]]) -> Vec<u8> {
    nals.iter()
        .flat_map(|nal| [&(nal.len() as u32).to_be_bytes()[..], nal].concat())
        .collect()
}

#[test]
fn image_meta_bmff_looks_into_every_coded_item() {
    let hevc = (sized(&[HEVC_SLICE]), sized(&[HEVC_USER, HEVC_SLICE]));
    let avc = (
        sized(&[b"\x65slice"]),
        sized(&[b"\x06\x05\x1B0123456789abcdefAnn Example\x80", b"\x65slice"]),
    );
    let vvc = (
        sized(&[b"\0\x39slice"]),
        sized(&[
            b"\0\xB9\x05\x1B0123456789abcdefAnn Example\x80",
            b"\0\x39slice",
        ]),
    );
    let av1 = (
        b"\x32\x05frame".to_vec(),
        b"\x2A\x0D\x06Ann Example\x80\x32\x05frame".to_vec(),
    );
    for (kind, config, (clean, user)) in [
        (b"hvc1", hvcc(4, &[]), &hevc),
        (b"hvt1", hvcc(4, &[]), &hevc),
        (b"lhv1", lhvc(), &hevc),
        (b"avc1", avcc(), &avc),
        (b"vvc1", vvcc(), &vvc),
        (b"av01", av1c(), &av1),
    ] {
        let what = show(*kind);
        let iprp = iprp_of(&[config]);
        // Whole, and with its lengths and the message in two extents.
        for split in [None, Some(3), Some(20)] {
            let photo = photo_with(&[(b"grid", GRID), (kind, clean)], split, &iprp);
            assert_eq!(strip_photo_details(&photo), Stripped::Clean, "{what}");
            let photo = photo_with(&[(b"Exif", EXIF), (kind, clean)], split, &iprp);
            assert_eq!(items(&removed(&photo))[&2].1, *clean, "{what}");
            // The user data stays, since it's in the picture; the Exif goes.
            let photo = photo_with(&[(b"grid", GRID), (kind, user)], split, &iprp);
            unreadable(&photo, &what);
            let photo = photo_with(&[(b"Exif", EXIF), (kind, user)], split, &iprp);
            let out = partly(&photo, &what);
            assert_eq!(items(&out).len(), 1, "{what}: the Exif item goes");
            assert_eq!(items(&out)[&2].1, *user, "{what}");
        }
        // Cut short, the bitstream can't be read to its end.
        let cut = &clean[..clean.len() - 1];
        let photo = photo_with(&[(b"Exif", EXIF), (kind, cut)], None, &iprp);
        partly(&photo, &format!("{what}, cut short"));
    }
}

#[test]
fn image_meta_bmff_reads_a_coded_item_s_lengths_as_its_configuration_says() {
    let item = |width: usize| {
        let mut data = (HEVC_SLICE.len() as u64).to_be_bytes()[8 - width..].to_vec();
        data.extend_from_slice(HEVC_SLICE);
        data
    };
    let photo = |data: &[u8], props: &[Vec<u8>]| {
        photo_with(&[(b"grid", GRID), (b"hvc1", data)], None, &iprp_of(props))
    };
    for width in 1..=4 {
        let own = hvcc(width as u8, &[]);
        let clean = photo(&item(width), std::slice::from_ref(&own));
        assert_eq!(strip_photo_details(&clean), Stripped::Clean, "{width}");
        // Twice the same is no contradiction; two that differ are.
        let twice = photo(&item(width), &[own.clone(), own.clone()]);
        assert_eq!(strip_photo_details(&twice), Stripped::Clean, "{width}");
        let other = hvcc(width as u8 % 4 + 1, &[]);
        unreadable(&photo(&item(width), &[own, other]), "two length sizes");
    }
    unreadable(&photo(&item(4), &[]), "no configuration");
    unreadable(&photo(&item(4), &[avcc()]), "another codec's configuration");
    unreadable(
        &photo_of(&[(b"grid", GRID), (b"hvc1", &item(4))], None),
        "no properties at all",
    );
}

#[test]
fn image_meta_bmff_user_data_in_a_configuration_is_not_checked_in_full() {
    let data = sized(&[HEVC_SLICE]);
    let items = [(b"Exif", EXIF), (b"hvc1", &data[..])];
    let photo = photo_with(&items, None, &iprp_of(&[hvcc(4, &[b"\x40\x01VPS"])]));
    removed(&photo);
    let user = hvcc(4, &[b"\x40\x01VPS", HEVC_USER]);
    let photo = photo_with(&items, None, &iprp_of(std::slice::from_ref(&user)));
    partly(&photo, "user data in the hvcC");
    // The same in a configuration no item has.
    let photo = photo_with(
        &[(b"Exif", EXIF), (b"grid", GRID)],
        None,
        &bx(b"iprp", &bx(b"ipco", &user)),
    );
    partly(&photo, "user data in an hvcC of no item");
}

#[test]
fn image_meta_bmff_looks_into_a_coded_item_in_idat_and_a_thumbnail() {
    // The grid's description in idat becomes an AV1 picture: a metadata OBU
    // of a private type, then of mastering display, 6 bytes long.
    let original = fixture("exif-in-idat.heic");
    let grid = b"\0\0\0\x01\0\x80\0\x30";
    let coded = patched(&original, b"grid", b"av01");
    let private = patched(&coded, grid, b"\x2A\x06\x06Ann E");
    let out = partly(&private, "a private OBU in idat");
    assert!(!contains(&out, &gps_latitude()));
    removed(&patched(&coded, grid, b"\x2A\x06\x02\0\0\0\0\x80"));

    // The thumbnail's slice becomes an SEI unit. Its text isn't messages.
    let original = fixture("thumbnail.heic");
    let sei = patched(&original, b"\x26\x01HEVC-THUMB", b"\x4E\x01HEVC-THUMB");
    partly(&sei, "an SEI in the thumbnail");
}

#[test]
fn image_meta_bmff_coded_items_in_one_place_are_read_once() {
    // Two items on the same bytes, longer than the file together: layers of
    // one picture, or two equal tiles.
    let long = [&b"\x26\x01"[..], &[b's'; 2000]].concat();
    let short = b"\x26\x01tttttttttt";
    let data = sized(&[&long, short]);
    let iprp = iprp_of(&[hvcc(4, &[])]);
    let photo = photo_with(&[(b"hvc1", &data), (b"hvc1", b"x")], None, &iprp);
    let iloc = one(&meta_children(&photo), b"iloc").payload;
    let mut shared = photo.clone();
    shared.copy_within(iloc + 14..iloc + 22, iloc + 28);
    let mdat = one(&top(&photo), b"mdat");
    shared.pop();
    let size = (mdat.end - mdat.start - 1) as u32;
    shared[mdat.start..mdat.start + 4].copy_from_slice(&size.to_be_bytes());
    assert_eq!(strip_photo_details(&shared), Stripped::Clean);

    // User data in it is found all the same.
    let user = patched(&shared, short, b"\x4E\x01\x05\x070123456\x80");
    unreadable(&user, "user data in a shared place");

    // Places that overlap but differ are each read, as a tile that is part
    // of another item's picture.
    let whole = u32::from_be_bytes(shared[iloc + 32..iloc + 36].try_into().unwrap());
    shared[iloc + 32..iloc + 36].copy_from_slice(&(whole - 16).to_be_bytes());
    assert_eq!(strip_photo_details(&shared), Stripped::Clean);
}

#[test]
fn image_meta_bmff_overlapping_coded_items_are_read_a_few_times_at_most() {
    // Item n is the first n units of one picture, so all together they are
    // (count + 1) / 2 times as long as it.
    let photo = |count: u8| {
        let unit = [&b"\x26\x01"[..], &[b's'; 1000]].concat();
        let units = vec![&unit[..]; usize::from(count)];
        let data = sized(&units);
        let mut items = vec![(b"hvc1", &data[..])];
        items.resize(units.len(), (b"hvc1", b"x"));
        let mut ipma = vec![0, 0, 0, count];
        for id in 1..=count {
            ipma.extend_from_slice(&[0, id, 1, 1]);
        }
        let inner = [bx(b"ipco", &hvcc(4, &[])), full(b"ipma", 0, &ipma)].concat();
        let mut photo = photo_with(&items, None, &bx(b"iprp", &inner));

        // Each item starts where the first does; the others' bytes go.
        let iloc = one(&meta_children(&photo), b"iloc").payload;
        let len = data.len() / units.len();
        for n in 0..units.len() {
            let place = iloc + 14 + 14 * n;
            photo.copy_within(iloc + 14..iloc + 18, place);
            let size = (len * if n == 0 { units.len() } else { n }) as u32;
            photo[place + 4..place + 8].copy_from_slice(&size.to_be_bytes());
        }
        let mdat = one(&top(&photo), b"mdat");
        photo.truncate(photo.len() - (units.len() - 1));
        let size = (photo.len() - mdat.start) as u32;
        photo[mdat.start..mdat.start + 4].copy_from_slice(&size.to_be_bytes());
        photo
    };
    assert_eq!(strip_photo_details(&photo(6)), Stripped::Clean);
    unreadable(&photo(12), "six times the file's length");
}

/// An `infe` box: version 2 with a 16-bit ID or 3 with a 32-bit one, its
/// flags' last byte, and what comes after the type.
fn infe(version: u8, flags: u8, id: u8, kind: &[u8; 4], tail: &[u8]) -> Vec<u8> {
    let mut payload = vec![version, 0, 0, flags];
    if version == 3 {
        payload.extend_from_slice(&[0, 0]);
    }
    payload.extend_from_slice(&[0, id, 0, 0]);
    payload.extend_from_slice(kind);
    payload.extend_from_slice(tail);
    bx(b"infe", &payload)
}

/// A photo of a `grid` in mdat, a mask in idat and an Exif when `exif`,
/// with `tail` after the first two's types.
fn named(version: u8, iinf_version: u8, tail: &[u8], exif: bool) -> Vec<u8> {
    let mut entries = vec![
        infe(version, 0, 1, b"grid", tail),
        infe(version, 1, 2, b"mski", tail),
    ];
    if exif {
        entries.insert(0, infe(version, 0, 3, b"Exif", tail));
    }
    let mut iinf = if iinf_version == 0 {
        vec![]
    } else {
        vec![0, 0]
    };
    iinf.extend_from_slice(&[0, entries.len() as u8]);
    iinf.extend(entries.concat());
    let meta = |mdat: usize| {
        // Version 1, one extent each: ID, method, data reference.
        let mut iloc = vec![0x44, 0, 0, 2 + u8::from(exif)];
        let mut entry = |id: u8, method: u8, at: usize, len: usize| {
            iloc.extend_from_slice(&[0, id, 0, method, 0, 0, 0, 1]);
            iloc.extend_from_slice(&(at as u32).to_be_bytes());
            iloc.extend_from_slice(&(len as u32).to_be_bytes());
        };
        if exif {
            entry(3, 0, mdat, EXIF.len());
        }
        entry(1, 0, mdat + if exif { EXIF.len() } else { 0 }, 8);
        entry(2, 1, 0, 4);
        let children = [
            full(b"iinf", iinf_version, &iinf),
            full(b"iloc", 1, &iloc),
            bx(b"idat", b"mask"),
        ];
        full(b"meta", 0, &children.concat())
    };
    let mdat = FTYP_HEIC.len() + meta(0).len() + 8;
    let data = [if exif { EXIF } else { &[] }, GRID].concat();
    [FTYP_HEIC.to_vec(), meta(mdat), bx(b"mdat", &data)].concat()
}

#[test]
fn image_meta_bmff_items_lose_their_names() {
    // The name is what an editor, or a person, called the item: with 70 KB
    // of it, and bytes after its NUL or none.
    let long = [&[b'n'; 70_000][..], b"\0"].concat();
    for tail in [
        &b"Jane Doe, Lisbon\0"[..],
        b"\0Jane D",
        b"a\0Jane\0",
        b"Jane Doe, no NUL",
        &long,
    ] {
        for (version, iinf_version) in [(2, 0), (2, 1), (3, 0), (3, 1)] {
            let what = format!("{} {version} {iinf_version}", tail.len());
            let plain = named(version, iinf_version, b"\0", false);
            assert_eq!(strip_photo_details(&plain), Stripped::Clean, "{what}");
            for exif in [false, true] {
                let photo = named(version, iinf_version, tail, exif);
                assert_eq!(photo_details_status(&photo), PhotoDetails::Has, "{what}");
                // The bytes of a photo with no names and no Exif: every
                // offset moved, and the hidden flag kept.
                assert!(removed(&photo) == plain, "{what} {exif}");
            }
        }
    }
}

#[test]
fn image_meta_bmff_an_entry_with_no_name_at_all_never_grows() {
    let photo = named(2, 0, b"", false);
    assert_eq!(strip_photo_details(&photo), Stripped::Clean);
}

#[test]
fn image_meta_bmff_an_unknown_item_loses_its_name_and_keeps_its_content_type() {
    let photo = |kind: &[u8; 4], tail: &[u8]| {
        let entries = [infe(2, 0, 1, b"Exif", b"\0"), infe(2, 0, 2, kind, tail)];
        let mut children = full(b"iinf", 0, &[&[0, 2][..], &entries.concat()].concat());
        let mut iloc = vec![0x44, 0, 0, 2];
        for (id, at) in [(1, 0), (2, 4)] {
            iloc.extend_from_slice(&[0, id, 0, 1, 0, 0, 0, 1, 0, 0, 0, at, 0, 0, 0, 4]);
        }
        children.extend(full(b"iloc", 1, &iloc));
        children.extend(bx(b"idat", b"exifdata"));
        [FTYP_HEIC.to_vec(), full(b"meta", 0, &children)].concat()
    };
    for (kind, tail, kept) in [
        (
            b"mime",
            &b"Jane\0text/plain\0gzip\0"[..],
            &b"mime\0text/plain\0gzip\0"[..],
        ),
        (b"uri ", b"Jane\0urn:example:a\0", b"uri \0urn:example:a\0"),
        (b"zzzz", b"Jane\0Doe", b"zzzz\0"),
    ] {
        let out = partly(&photo(kind, tail), &show(*kind));
        let iinf = one(&meta_children(&out), b"iinf");
        assert!(
            out[iinf.payload..iinf.end].ends_with(kept),
            "{}",
            show(*kind)
        );
        assert!(!contains(&out, b"Jane") && !contains(&out, b"Doe"));
    }
}

#[test]
fn image_meta_bmff_a_property_of_an_unknown_kind_is_not_checked_in_full() {
    let original = fixture("gps-xmp.heic");
    let stripped = removed(&original);
    // Written text, times, anything, and the case of a known type changed.
    for kind in [
        b"udes", b"altt", b"uuid", b"itai", b"taic", b"crtt", b"mdft", b"jpgC", b"j2kH", b"evcC",
        b"zzzz", b"IROT", b"free", b"skip",
    ] {
        let out = partly(&patched(&original, b"irot", kind), &show(*kind));
        assert_no_details(&out);
        assert!(out == patched(&stripped, b"irot", kind), "{}", show(*kind));
    }
    // Nothing to take out beside it.
    unreadable(&patched(&stripped, b"irot", b"udes"), "a description alone");
    // One that no item has.
    let photo = |iprp: &[u8]| photo_with(&[(b"Exif", EXIF), (b"grid", GRID)], None, iprp);
    let ipco = |prop: &[u8]| bx(b"ipco", prop);
    let text = bx(b"altt", b"\0\0\0\0Ann Example\0en\0");
    partly(&photo(&bx(b"iprp", &ipco(&text))), "an altt of no item");
}

#[test]
fn image_meta_bmff_empty_padding_between_properties_is_no_detail() {
    let photo =
        |prop: Vec<u8>| photo_with(&[(b"Exif", EXIF), (b"grid", GRID)], None, &iprp_of(&[prop]));
    for kind in [b"free", b"skip"] {
        removed(&photo(bx(kind, &[0; 8])));
        removed(&photo(bx(kind, &[])));
        partly(&photo(bx(kind, b"\0\0Ann Example")), &show(*kind));
    }
    partly(&photo(bx(b"zzzz", &[0; 8])), "zeros of an unknown kind");
}

#[test]
fn image_meta_bmff_property_containers_hold_one_ipco_and_associations() {
    let ispe = full(b"ispe", 0, &[0; 8]);
    let ipco = bx(b"ipco", &ispe);
    let ipma = full(b"ipma", 0, &[0, 0, 0, 1, 0, 2, 1, 1]);
    let extra = bx(b"abcd", b"Ann Example");
    let photo = |parts: &[&[u8]]| {
        let iprp = bx(b"iprp", &parts.concat());
        photo_with(&[(b"Exif", EXIF), (b"grid", GRID)], None, &iprp)
    };
    removed(&photo(&[&ipco, &ipma]));
    removed(&photo(&[&bx(b"ipco", &[]), &full(b"ipma", 0, &[0; 4])]));
    partly(&photo(&[&extra, &ipco, &ipma]), "a box before the ipco");
    partly(&photo(&[&ipco, &ipma, &extra]), "a box after the ipma");
    partly(&photo(&[&ipco, &ipco, &ipma]), "two ipco");
}

#[test]
fn image_meta_bmff_an_hdr_photo_with_a_gain_map_strips() {
    // A tone-mapped image (tmap) of an AV1 picture and its gain map, with
    // the light, colour and auxiliary properties such a photo has.
    let props = [
        av1c(),
        full(b"ispe", 0, &[0, 0, 0, 64, 0, 0, 0, 48]),
        full(b"pixi", 0, &[3, 10, 10, 10]),
        bx(b"colr", b"nclx\0\x09\0\x10\0\x09\x80"),
        bx(b"clli", &[3, 232, 1, 144]),
        bx(b"mdcv", &[0; 24]),
        full(b"auxC", 0, b"urn:com:photo:aux:hdrgainmap\0"),
    ];
    let photo = photo_with(
        &[
            (b"Exif", EXIF),
            (b"av01", b"\x32\x05frame"),
            (b"tmap", &[0; 62]),
        ],
        None,
        &iprp_of(&props),
    );
    let out = removed(&photo);
    assert_eq!(items(&out).len(), 2);
    assert_eq!(properties(&out).0, bx(b"ipco", &props.concat()));
}

#[test]
fn image_meta_bmff_bytes_no_item_claims_are_unreadable() {
    // The Exif's location ends early: its last bytes (the GPS) would be
    // left in mdat with no item pointing at them.
    let original = fixture("gps-xmp.heic");
    let mut bytes = original.clone();
    let len = iloc_entry(&original, 0) + 12;
    let n = u32::from_be_bytes(original[len..len + 4].try_into().unwrap());
    bytes[len..len + 4].copy_from_slice(&(n - 10).to_be_bytes());
    unreadable(&bytes, "the end of an Exif no item claims");

    // The same in idat: the grid description a byte short.
    let original = fixture("exif-in-idat.heic");
    let iloc = one(&meta_children(&original), b"iloc");
    // Entries of 16 bytes, as in gps-xmp.heic: the grid is the second.
    let len = iloc.payload + 8 + 16 + 12;
    let mut bytes = original.clone();
    assert_eq!(&original[len..len + 4], &[0, 0, 0, 8]);
    bytes[len + 3] = 7;
    unreadable(&bytes, "an idat byte no item claims");
}

#[test]
fn image_meta_bmff_metadata_tracks_and_unknown_boxes_are_unreadable() {
    // A timed metadata track: a location for every frame.
    let original = fixture("sequence.heic");
    let mut bytes = original.clone();
    let hdlr = at(&original, b"vide");
    bytes[hdlr..hdlr + 4].copy_from_slice(b"meta");
    unreadable(&bytes, "a timed metadata track");

    // A box this doesn't know, in meta and in a sample table.
    let original = fixture("gps-xmp.heic");
    let mut bytes = original.clone();
    let iref = one(&meta_children(&original), b"iref");
    bytes[iref.start + 4..iref.start + 8].copy_from_slice(b"abcd");
    unreadable(&bytes, "an unknown box in meta");
    let original = fixture("sequence.heic");
    let (_, stbl) = track(&original, 0);
    let stsd = one(&stbl, b"stsd");
    let mut bytes = original.clone();
    bytes[stsd.start + 4..stsd.start + 8].copy_from_slice(b"abcd");
    unreadable(&bytes, "an unknown box in a track");
}

#[test]
fn image_meta_bmff_drops_vendor_boxes_in_meta() {
    let original = fixture("gps-xmp.heic");
    let mut bytes = original.clone();
    let iref = one(&meta_children(&original), b"iref");
    bytes[iref.start + 4..iref.start + 8].copy_from_slice(b"uuid");
    let out = removed(&bytes);
    assert!(find(&meta_children(&out), b"uuid").is_none());
}

#[test]
fn image_meta_bmff_clears_a_burst_s_dates() {
    let original = fixture("sequence.heic");
    let mut bytes = original.clone();
    let headers = [b"mvhd", b"tkhd", b"mdhd"];
    for kind in headers {
        let mut from = 0;
        while let Some(n) = bytes[from..].windows(4).position(|w| w == kind) {
            let payload = from + n + 4;
            bytes[payload + 4..payload + 12]
                .copy_from_slice(&[0x5e, 0x12, 0x34, 0x56, 0x5e, 0x12, 0x34, 0x57]);
            from = payload;
        }
    }
    assert!(contains(&bytes, &[0x5e, 0x12, 0x34, 0x56]));
    let out = removed(&bytes);
    assert!(!contains(&out, &[0x5e, 0x12, 0x34, 0x56]));
    assert!(!contains(&out, &[0x5e, 0x12, 0x34, 0x57]));
    assert_eq!(chunk_offsets(&out).len(), 3);
}

#[test]
fn image_meta_bmff_sniffs_a_64_bit_ftyp() {
    let mut bytes = b"\0\0\0\x01ftyp\0\0\0\0\0\0\0\x18heic\0\0\0\0".to_vec();
    assert!(super::sniff(&bytes));
    bytes[16..20].copy_from_slice(b"isom");
    assert!(!super::sniff(&bytes));
}

#[test]
fn image_meta_bmff_files_it_cant_follow_are_unreadable() {
    let original = fixture("gps-xmp.heic");
    let boxes = top(&original);

    // An unknown brand beside a meta box.
    let mut bytes = original.clone();
    let ftyp = boxes[0];
    for at in (ftyp.payload..ftyp.end).step_by(4) {
        bytes[at..at + 4].copy_from_slice(b"abcd");
    }
    unreadable(&bytes, "an unknown brand");

    // A box larger than the file, and a file cut inside its mdat.
    let mut bytes = original.clone();
    let mdat = one(&boxes, b"mdat");
    let size = (mdat.end - mdat.start + 100) as u32;
    bytes[mdat.start..mdat.start + 4].copy_from_slice(&size.to_be_bytes());
    unreadable(&bytes, "a box larger than the file");
    unreadable(&original[..original.len() - 10], "cut inside the mdat");

    // A top-level box this doesn't know: a movie fragment.
    let mut bytes = original.clone();
    let free = one(&boxes, b"free");
    bytes[free.start + 4..free.start + 8].copy_from_slice(b"moof");
    unreadable(&bytes, "a movie fragment");

    // Protected items.
    let mut bytes = original.clone();
    let hdlr = one(&meta_children(&original), b"hdlr");
    bytes[hdlr.start + 4..hdlr.start + 8].copy_from_slice(b"ipro");
    unreadable(&bytes, "protected items");

    // The primary item is the Exif.
    let mut bytes = original.clone();
    let pitm = one(&meta_children(&original), b"pitm");
    bytes[pitm.payload + 5] = 2;
    unreadable(&bytes, "an Exif as the primary item");
}

#[test]
fn image_meta_bmff_every_cut_off_file_is_unreadable() {
    for name in HEIFS {
        let original = fixture(name);
        for cut in 12..original.len() {
            assert_eq!(
                strip_photo_details(&original[..cut]),
                Stripped::Unreadable,
                "{name} cut at {cut}"
            );
        }
    }
}

fn bx(kind: &[u8; 4], payload: &[u8]) -> Vec<u8> {
    let mut out = ((payload.len() + 8) as u32).to_be_bytes().to_vec();
    out.extend_from_slice(kind);
    out.extend_from_slice(payload);
    out
}

fn full(kind: &[u8; 4], version: u8, payload: &[u8]) -> Vec<u8> {
    let mut p = vec![version, 0, 0, 0];
    p.extend_from_slice(payload);
    bx(kind, &p)
}

/// A grid item's bytes: one row of two tiles, 128 x 48.
const GRID: &[u8] = b"\0\0\0\x01\0\x80\0\x30";

const FTYP_HEIC: &[u8] = b"\0\0\0\x14ftypheic\0\0\0\0mif1";

#[test]
fn image_meta_bmff_tracks_inside_tracks_are_unreadable() {
    // The movie is read along moov/trak/mdia/minf/stbl only, so a track
    // inside a track is refused however deep it goes.
    for traks in [2, 7, 8] {
        let mut inner = full(b"stco", 0, &[0; 4]);
        for _ in 0..traks {
            inner = bx(b"trak", &inner);
        }
        let mut bytes = b"\0\0\0\x14ftypmsf1\0\0\0\0mif1".to_vec();
        bytes.extend(bx(b"moov", &inner));
        unreadable(&bytes, &format!("{traks} tracks deep"));
    }
}

#[test]
fn image_meta_bmff_reads_at_most_4096_items() {
    for (count, expected) in [(4096u32, Stripped::Clean), (4097, Stripped::Unreadable)] {
        let mut entries = count.to_be_bytes().to_vec();
        for id in 1..=count {
            let mut infe = (id as u16).to_be_bytes().to_vec();
            infe.extend_from_slice(b"\0\0hvc1\0");
            entries.extend(full(b"infe", 2, &infe));
        }
        let mut bytes = FTYP_HEIC.to_vec();
        bytes.extend(full(b"meta", 0, &full(b"iinf", 1, &entries)));
        assert_eq!(strip_photo_details(&bytes), expected, "{count} items");
    }
}

/// A photo (an Exif item and nothing else in `meta`) with a track for each
/// of `chunks`, of that many one-byte chunks, laid out by ISO/IEC 14496-12
/// §8.7.3 to §8.7.5: one sample per chunk, every sample one byte, each
/// offset from a `stco` (or `co64` when `wide`) to the next byte of `mdat`
/// after the Exif's.
fn burst(chunks: &[u32], wide: bool, handler: &[u8; 4]) -> Vec<u8> {
    let tables: Vec<_> = chunks.iter().map(|&n| (n, 1)).collect();
    burst_of(&tables, false, wide, handler)
}

/// As [`burst`], with a sample table for each `(chunks, samples per
/// chunk)`: a chunk of no samples is empty and its offset is the first
/// sample's. With `nested`, every table after the first is inside the
/// first one's `stbl` instead of a track of its own.
fn burst_of(tables: &[(u32, u32)], nested: bool, wide: bool, handler: &[u8; 4]) -> Vec<u8> {
    const EXIF: &[u8] = b"\0\0\0\0Exif\0\0ExampleCam";
    let samples: u32 = tables.iter().map(|&(n, per)| n * per).sum();
    let layout = |mdat_payload: usize| {
        let mut infe = 1u16.to_be_bytes().to_vec();
        infe.extend_from_slice(b"\0\0Exif\0");
        let mut iinf = 1u16.to_be_bytes().to_vec();
        iinf.extend(full(b"infe", 2, &infe));
        // iloc version 0: 4-byte offsets and lengths, no base offset.
        let mut iloc = vec![0x44, 0x00, 0, 1, 0, 1, 0, 0, 0, 1];
        iloc.extend_from_slice(&(mdat_payload as u32).to_be_bytes());
        iloc.extend_from_slice(&(EXIF.len() as u32).to_be_bytes());
        let mut meta = full(b"iinf", 0, &iinf);
        meta.extend(full(b"iloc", 0, &iloc));

        let first = (mdat_payload + EXIF.len()) as u64;
        let mut next = first;
        let mut stbls: Vec<Vec<u8>> = Vec::new();
        for &(n, per_chunk) in tables {
            let offsets: Vec<u64> = (0..u64::from(n))
                .map(|i| {
                    if per_chunk == 0 {
                        first
                    } else {
                        next + i * u64::from(per_chunk)
                    }
                })
                .collect();
            next += u64::from(n * per_chunk);
            let mut stsc = vec![0, 0, 0, 1, 0, 0, 0, 1];
            stsc.extend_from_slice(&per_chunk.to_be_bytes());
            stsc.extend_from_slice(&[0, 0, 0, 1]);
            let mut stsz = 1u32.to_be_bytes().to_vec();
            stsz.extend_from_slice(&(n * per_chunk).to_be_bytes());
            let mut stbl = full(b"stsc", 0, &stsc);
            stbl.extend(full(b"stsz", 0, &stsz));
            stbl.extend(offsets_box(if wide { b"co64" } else { b"stco" }, &offsets));
            stbls.push(stbl);
        }
        if nested {
            let inner: Vec<u8> = stbls.drain(1..).flat_map(|t| bx(b"stbl", &t)).collect();
            stbls[0].extend(inner);
        }
        let mut traks = Vec::new();
        for stbl in stbls {
            let mut hdlr = vec![0; 4];
            hdlr.extend_from_slice(handler);
            hdlr.extend_from_slice(&[0; 13]);
            let mut mdia = full(b"hdlr", 0, &hdlr);
            mdia.extend(bx(b"minf", &bx(b"stbl", &stbl)));
            traks.extend(bx(b"trak", &bx(b"mdia", &mdia)));
        }
        let mut bytes = FTYP_HEIC.to_vec();
        bytes.extend(full(b"meta", 0, &meta));
        bytes.extend(bx(b"moov", &traks));
        bytes
    };
    let head = layout(0).len() + 8;
    let mut bytes = layout(head);
    let mut mdat = EXIF.to_vec();
    mdat.resize(EXIF.len() + samples as usize, b'S');
    bytes.extend(bx(b"mdat", &mdat));
    bytes
}

#[test]
fn image_meta_bmff_reads_at_most_4096_chunks() {
    for wide in [false, true] {
        for chunks in [&[0][..], &[1], &[4096], &[2048, 2048]] {
            let bytes = burst(chunks, wide, b"pict");
            let out = removed(&bytes);
            assert_no_details(&out);
            let total: u32 = chunks.iter().sum();
            let offsets = chunk_offsets(&out);
            assert_eq!(offsets.len(), total as usize, "{chunks:?}");
            // Every chunk moved back by the Exif's bytes, onto its sample.
            assert!(offsets.iter().all(|&at| out[at] == b'S'), "{chunks:?}");
            assert_eq!(items(&bytes).len(), 1);
            assert!(items(&out).is_empty(), "{chunks:?}: the Exif item is gone");
        }
        for chunks in [&[4097][..], &[2049, 2049], &[1, 4096]] {
            unreadable(
                &burst(chunks, wide, b"pict"),
                &format!("{chunks:?} chunks, wide {wide}"),
            );
        }
    }
    // Over the cap in a track that would be refused for its handler too.
    unreadable(&burst(&[4097], false, b"meta"), "4097 chunks of metadata");
}

#[test]
fn image_meta_bmff_empty_chunks_count_towards_4096() {
    // Every offset is moved, so a chunk of no samples counts as well.
    for tables in [&[(1, 1), (4095, 0)][..], &[(2048, 1), (2048, 1)]] {
        let out = removed(&burst_of(tables, false, false, b"pict"));
        assert_no_details(&out);
        let offsets = chunk_offsets(&out);
        assert_eq!(offsets.len(), 4096, "{tables:?}");
        assert!(offsets.iter().all(|&at| out[at] == b'S'), "{tables:?}");
    }
    for tables in [&[(1, 1), (4096, 0)][..], &[(2048, 1), (2049, 1)]] {
        unreadable(
            &burst_of(tables, false, false, b"pict"),
            &format!("{tables:?}"),
        );
    }
}

#[test]
fn image_meta_bmff_a_table_inside_a_table_is_unreadable() {
    // ISO/IEC 14496-12 §8.5.1 puts stbl only in minf: a table inside
    // another is refused, under the chunk cap or over it.
    for tables in [
        &[(1, 1), (1, 1)][..],
        &[(1, 1), (4095, 0)],
        &[(2048, 1), (2048, 1)],
        &[(2048, 1), (2049, 1)],
    ] {
        unreadable(
            &burst_of(tables, true, false, b"pict"),
            &format!("{tables:?}, nested"),
        );
    }
}

#[test]
fn image_meta_bmff_counts_past_their_box_are_unreadable() {
    // A chunk count of u32::MAX in a box with room for one offset.
    let mut bytes = burst(&[1], false, b"pict");
    let stco = at(&bytes, b"stco") + 8;
    bytes[stco..stco + 4].copy_from_slice(&u32::MAX.to_be_bytes());
    unreadable(&bytes, "u32::MAX chunks");

    // u32::MAX samples in one chunk, each with its own size, in a stsz
    // with room for none.
    let mut bytes = burst(&[1], false, b"pict");
    let per_chunk = at(&bytes, b"stsc") + 16;
    bytes[per_chunk..per_chunk + 4].copy_from_slice(&u32::MAX.to_be_bytes());
    let uniform = at(&bytes, b"stsz") + 8;
    bytes[uniform..uniform + 4].copy_from_slice(&[0; 4]);
    unreadable(&bytes, "u32::MAX samples in a chunk");
}

#[test]
fn image_meta_bmff_a_video_is_not_a_photo() {
    let mut bytes = b"\0\0\0\x18ftypisom\0\0\0\0isommp42".to_vec();
    bytes.extend(bx(b"moov", &bx(b"udta", b"ExampleCam")));
    bytes.extend(bx(b"mdat", b"VIDEO-example"));
    assert_eq!(strip_photo_details(&bytes), Stripped::Clean);
}

// ---------------------------------------------------------------- hostile bytes

fn check(bytes: &[u8]) -> Result<(), TestCaseError> {
    // A second time finds nothing more to take out.
    let (out, again) = match strip_photo_details(bytes) {
        Stripped::Removed(out) => (out, Stripped::Clean),
        Stripped::Partly(out) => (out, Stripped::Unreadable),
        Stripped::Clean | Stripped::Unreadable => return Ok(()),
    };
    prop_assert!(out.len() <= bytes.len());
    prop_assert_ne!(&out[..], bytes);
    prop_assert_eq!(strip_photo_details(&out), again);
    Ok(())
}

fn mutated() -> impl Strategy<Value = Vec<u8>> {
    (
        proptest::sample::select(HEIFS.to_vec()),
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

proptest! {
    #![proptest_config(ProptestConfig::with_cases(512))]

    #[test]
    fn image_meta_bmff_arbitrary_boxes_never_panic_grow_or_strip_twice(
        rest in proptest::collection::vec(any::<u8>(), 0..2048),
    ) {
        let mut bytes = FTYP_HEIC.to_vec();
        bytes.extend_from_slice(&rest);
        check(&bytes)?;
    }

    #[test]
    fn image_meta_bmff_changed_photos_never_panic_grow_or_strip_twice(bytes in mutated()) {
        check(&bytes)?;
    }
}
