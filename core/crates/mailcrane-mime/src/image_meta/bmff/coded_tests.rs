#![allow(clippy::indexing_slicing, clippy::arithmetic_side_effects)]

use proptest::prelude::*;

use super::{config, is_clean, Codec, HDR10_PLUS, X265_INFO};

const NAL_CODECS: [Codec; 3] = [Codec::Hevc, Codec::Avc, Codec::Vvc];

/// An SEI message (H.265 §7.3.5): 255s and a last byte for its type and for
/// its size, then its payload.
fn message(kind: usize, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    for n in [kind, payload.len()] {
        out.resize(out.len() + n / 255, 0xFF);
        out.push((n % 255) as u8);
    }
    out.extend_from_slice(payload);
    out
}

/// NAL unit headers for a prefix SEI, a suffix SEI (AVC has the one kind)
/// and a slice.
fn headers(codec: Codec) -> [&'static [u8]; 3] {
    match codec {
        Codec::Hevc => [&[39 << 1, 1], &[40 << 1, 1], &[19 << 1, 1]],
        Codec::Avc => [&[6], &[0x26], &[0x65]],
        Codec::Vvc => [&[0, 23 << 3 | 1], &[0, 24 << 3 | 1], &[0, 7 << 3 | 1]],
        Codec::Av1 => [&[], &[], &[]],
    }
}

/// A NAL unit of `rbsp`, with the 3 an encoder puts in (H.265 §7.4.2).
fn nal(header: &[u8], rbsp: &[u8]) -> Vec<u8> {
    let mut out = header.to_vec();
    let mut zeros = 0;
    for &b in rbsp {
        if zeros == 2 && b <= 3 {
            out.push(3);
            zeros = 0;
        }
        zeros = if b == 0 { zeros + 1 } else { 0 };
        out.push(b);
    }
    out
}

fn sei(codec: Codec, messages: &[Vec<u8>]) -> Vec<u8> {
    let mut rbsp = messages.concat();
    rbsp.push(0x80);
    nal(headers(codec)[0], &rbsp)
}

/// NAL units as an item holds them, each after its length.
fn sized(width: usize, nals: &[Vec<u8>]) -> Vec<u8> {
    let mut out = Vec::new();
    for nal in nals {
        out.extend_from_slice(&(nal.len() as u64).to_be_bytes()[8 - width..]);
        out.extend_from_slice(nal);
    }
    out
}

fn slice(codec: Codec) -> Vec<u8> {
    nal(headers(codec)[2], b"Ann Example, coded")
}

fn unregistered() -> Vec<u8> {
    message(5, b"0123456789abcdefAnn Example, Lisbon")
}

#[test]
fn image_meta_coded_finds_user_data_in_every_nal_codec() {
    for codec in NAL_CODECS {
        for width in 1..=4 {
            let check = |nals: &[Vec<u8>]| is_clean(codec, width, &sized(width, nals));
            assert!(check(&[slice(codec)]), "{codec:?} a slice");
            assert!(check(&[]), "{codec:?} no units");
            for kind in [4, 5] {
                let user = sei(codec, &[message(kind, b"\xB5\0\x01Ann Example 1234")]);
                assert!(!check(&[user.clone(), slice(codec)]), "{codec:?} {kind}");
                assert!(!check(&[slice(codec), user]), "{codec:?} {kind} last");
            }
            let mut suffix = headers(codec)[1].to_vec();
            suffix.extend(unregistered());
            suffix.push(0x80);
            assert!(!check(&[slice(codec), suffix]), "{codec:?} a suffix SEI");
        }
    }
}

#[test]
fn image_meta_coded_leaves_hdr_and_encoder_settings_alone() {
    for codec in NAL_CODECS {
        let check = |messages: &[Vec<u8>]| is_clean(codec, 4, &sized(4, &[sei(codec, messages)]));
        // Mastering display (137), content light level (144), ambient viewing
        // environment (148) and content colour volume (149).
        let hdr = [
            message(137, &[0; 24]),
            message(144, &[3, 232, 1, 144]),
            message(148, &[0; 8]),
            message(149, &[0; 17]),
        ];
        assert!(check(&hdr), "{codec:?}");
        let hdr10_plus = [&HDR10_PLUS[..], &[1, 0, 0, 0, 0]].concat();
        assert!(check(&[message(4, &hdr10_plus)]), "{codec:?} HDR10+");
        let x265 = [&X265_INFO[..], b"x265 (build 199) - H.265/HEVC codec"].concat();
        assert!(check(&[message(5, &x265)]), "{codec:?} x265");

        // One of user data among them, in any place, and after a payload
        // longer than 255 bytes.
        for at in 0..=hdr.len() {
            let mut messages = hdr.to_vec();
            messages.insert(at, unregistered());
            assert!(!check(&messages), "{codec:?} at {at}");
        }
        assert!(!check(&[
            message(5, &[&x265[..], &[b'x'; 600]].concat()),
            unregistered()
        ]));
        // The header of another country's or provider's data.
        for (n, _) in HDR10_PLUS.iter().enumerate() {
            let mut other = hdr10_plus.clone();
            other[n] ^= 1;
            assert!(!check(&[message(4, &other)]), "{codec:?} T.35 byte {n}");
        }
        assert!(!check(&[message(4, &HDR10_PLUS[..5])]), "{codec:?} short");
        // Messages inside a message.
        for nesting in [30, 37, 133] {
            assert!(!check(&[message(nesting, &unregistered())]), "{nesting}");
        }
        // A type of more than one byte: 255 + 5 isn't 5.
        assert!(!check(&[message(260, &x265)]), "{codec:?} type 260");
        // A picture hash is only H.265's and H.266's; H.264's picture timing
        // can hold a clock time.
        for kind in [1, 132] {
            assert_eq!(check(&[message(kind, &[0; 17])]), codec != Codec::Avc);
        }
        // Recovery point and tone mapping are H.264's and H.265's.
        for kind in [6, 23] {
            assert_eq!(check(&[message(kind, &[0; 3])]), codec != Codec::Vvc);
        }
        // Filler, a time code, labels and a type no one has defined.
        for kind in [3, 136, 202, 254] {
            assert!(!check(&[message(kind, b"Ann Example")]), "{codec:?} {kind}");
        }
    }
}

#[test]
fn image_meta_coded_reads_sei_past_emulation_prevention() {
    for codec in NAL_CODECS {
        // The zeros of the first payload get 3s put in: read as they are,
        // the second message's type would be three bytes off.
        let unit = sei(codec, &[message(137, &[0; 24]), unregistered()]);
        assert!(unit.windows(3).any(|w| w == [0, 0, 3]));
        assert!(!is_clean(codec, 4, &sized(4, &[unit])), "{codec:?}");
        let unit = sei(codec, &[message(137, &[0; 24]), message(144, &[0; 4])]);
        assert!(is_clean(codec, 4, &sized(4, &[unit])), "{codec:?}");
    }
}

#[test]
fn image_meta_coded_nal_units_that_dont_fit_are_not_clean() {
    for codec in NAL_CODECS {
        let whole = sized(4, &[slice(codec), slice(codec)]);
        let one = whole.len() / 2;
        for cut in 1..whole.len() {
            assert_eq!(is_clean(codec, 4, &whole[..cut]), cut == one, "{cut}");
        }
        let mut long = whole.clone();
        long[one + 3] += 1;
        assert!(!is_clean(codec, 4, &long), "past the end");
        long[one] = 0xFF;
        assert!(!is_clean(codec, 4, &long), "far past the end");
        assert!(!is_clean(codec, 4, &[0; 4]), "a unit of no bytes");
        assert!(!is_clean(codec, 0, &whole), "no length size");

        // SEI units with a size past the end, no stop bit, or nothing.
        let header = headers(codec)[0];
        for rbsp in [&[1, 9, 0, 0x80][..], &[1, 1, 0], &[0xFF; 9], &[1], &[]] {
            let unit = [header, rbsp].concat();
            assert!(!is_clean(codec, 4, &sized(4, &[unit])), "{rbsp:x?}");
        }
    }
}

/// An OBU (AV1 §5.3): its size in leb128 when `sized`, and a layer byte
/// when `layered`.
fn obu(kind: u8, payload: &[u8], sized: bool, layered: bool) -> Vec<u8> {
    let mut out = vec![kind << 3 | u8::from(layered) << 2 | u8::from(sized) << 1];
    if layered {
        out.push(0x08);
    }
    if sized {
        let mut n = payload.len();
        while n >= 0x80 {
            out.push(n as u8 | 0x80);
            n >>= 7;
        }
        out.push(n as u8);
    }
    out.extend_from_slice(payload);
    out
}

#[test]
fn image_meta_coded_finds_user_data_in_av1_metadata() {
    let frame = obu(6, &[b'A'; 300], true, false);
    let clean = |obus: &[Vec<u8>]| is_clean(Codec::Av1, 0, &obus.concat());
    assert!(clean(&[]));
    assert!(clean(&[obu(2, &[], true, false), frame.clone()]));
    for sized in [true, false] {
        for layered in [true, false] {
            let last = |payload: &[u8]| clean(&[frame.clone(), obu(5, payload, sized, layered)]);
            // Light level, mastering display, scalability, HDR10+.
            for kind in [1, 2, 3] {
                assert!(last(&[kind, 0, 0, 0, 0, 0x80]), "{kind}");
            }
            assert!(last(&[&[4], &HDR10_PLUS[..], &[1, 0x80]].concat()));
            // Another T.35 kind, a time code, reserved and private types.
            assert!(!last(b"\x04\xB5\x00\x3BAnn Example\x80"));
            for kind in [0, 5, 6, 7, 31, 32, 127] {
                let payload = [&[kind], &b"Ann Example\x80"[..]].concat();
                assert!(!last(&payload), "{kind}");
            }
            // Type 4 in two leb128 bytes, and type 260, whose first is as 4's.
            assert!(!last(b"\x84\x00\xB5\x00\x3BAnn"));
            assert!(!last(b"\x84\x02\xB5\x00\x3C\x00\x01\x04"));
            assert!(!last(&[]), "no type");
        }
    }
    // A sized one before the frame is read past.
    assert!(!clean(&[obu(5, b"\x06Ann", true, false), frame.clone()]));
    assert!(clean(&[obu(5, b"\x01\0\0\0\0\x80", true, true), frame]));
}

#[test]
fn image_meta_coded_only_known_nal_types_are_clean() {
    // The slices and parameter sets; delimiters, filler and SEI are below.
    let picture = |codec, kind: u8| match codec {
        Codec::Hevc => matches!(kind, 0..=9 | 16..=21 | 32..=34),
        Codec::Avc => matches!(kind, 1..=5 | 7 | 8 | 13..=15 | 19..=21),
        _ => matches!(kind, 0..=3 | 7..=10 | 12..=19),
    };
    for (codec, kinds, delimiters, filler) in [
        (Codec::Hevc, 64u8, 35..=37, 38),
        (Codec::Avc, 32, 9..=11, 12),
        (Codec::Vvc, 32, 20..=22, 25),
    ] {
        let check = |kind: u8, payload: &[u8]| {
            let header = match codec {
                Codec::Hevc => vec![kind << 1, 1],
                Codec::Avc => vec![kind],
                _ => vec![0, kind << 3 | 1],
            };
            is_clean(codec, 4, &sized(4, &[[&header[..], payload].concat()]))
        };
        for kind in 0..kinds {
            let text = check(kind, b"Ann Example, Lisbon");
            assert_eq!(text, picture(codec, kind), "{codec:?} {kind}");
        }
        for kind in delimiters {
            assert!(check(kind, &[]) && check(kind, &[0x50]), "{codec:?} {kind}");
            assert!(!check(kind, b"An"), "{codec:?} {kind}");
        }
        assert!(check(filler, &[0x80]) && check(filler, &[0xFF, 0xFF, 0x80]));
        for bad in [&[][..], &[0xFF], &[0xFF, b'A', 0x80], &[0xFF, 0x80, b'A']] {
            assert!(!check(filler, bad), "{codec:?} filler {bad:x?}");
        }
    }
}

#[test]
fn image_meta_coded_only_known_obu_types_are_clean() {
    let check = |kind, payload: &[u8]| is_clean(Codec::Av1, 0, &obu(kind, payload, true, false));
    for kind in 0..16 {
        let known = matches!(kind, 1 | 3 | 4 | 6..=8);
        assert_eq!(check(kind, b"\x06Ann Example"), known, "{kind}");
    }
    // An empty temporal delimiter, and padding of zeros.
    assert!(check(2, &[]) && check(15, &[]));
    assert!(check(15, &[0, 0, 0x80]) && check(15, &[0, 0]));
    assert!(!check(15, &[0, 1, 0x80]) && !check(15, &[0x80, 0]));
}

#[test]
fn image_meta_coded_obus_that_dont_fit_are_not_clean() {
    let whole = obu(6, &[b'A'; 300], true, false);
    for cut in 1..whole.len() {
        assert!(!is_clean(Codec::Av1, 0, &whole[..cut]), "{cut}");
    }
    // The forbidden bit, a size that never ends and one past any file.
    for data in [&[0xB2, 0][..], &[0x32; 1], &[0x32, 0xFF, 0xFF]] {
        assert!(!is_clean(Codec::Av1, 0, data), "{data:x?}");
    }
    let endless = [&[0x32][..], &[0x80; 9]].concat();
    assert!(!is_clean(Codec::Av1, 0, &endless));
    let huge = [&[0x32][..], &[0xFF; 7], &[0x7F]].concat();
    assert!(!is_clean(Codec::Av1, 0, &huge));
}

/// Arrays of NAL units as `hvcC`, `lhvC` and `vvcC` end in them.
fn arrays(nals: &[Vec<u8>]) -> Vec<u8> {
    let mut out = vec![nals.len() as u8];
    for nal in nals {
        out.extend_from_slice(&[0, 0, 1]);
        out.extend_from_slice(&(nal.len() as u16).to_be_bytes());
        out.extend_from_slice(nal);
    }
    out
}

fn avc_config(profile: &[u8], sets: &[Vec<u8>], pictures: &[Vec<u8>]) -> Vec<u8> {
    let mut out = vec![1, 100, 0, 40, 0xFC | 1, 0xE0 | sets.len() as u8];
    for (n, nals) in [sets, pictures].into_iter().enumerate() {
        if n == 1 {
            out.push(nals.len() as u8);
        }
        for nal in nals {
            out.extend_from_slice(&(nal.len() as u16).to_be_bytes());
            out.extend_from_slice(nal);
        }
    }
    out.extend_from_slice(profile);
    out
}

#[test]
fn image_meta_coded_reads_every_configuration() {
    let configs = |codec: Codec, nals: &[Vec<u8>]| -> Vec<(&'static [u8], usize, Vec<u8>)> {
        match codec {
            Codec::Hevc => vec![
                (b"hvcC", 4, [&[1; 21][..], &[3], &arrays(nals)].concat()),
                (b"lhvC", 2, [&[1; 4][..], &[1], &arrays(nals)].concat()),
            ],
            Codec::Avc => vec![
                (b"avcC", 2, avc_config(&[], nals, &[])),
                (b"avcC", 2, avc_config(&[], &[], nals)),
                (b"avcC", 2, avc_config(&[0xFD, 0xF8, 0xF8, 0], nals, nals)),
            ],
            // No profile record, then one of 1, 3 and 7 sublayers with a
            // sub-profile, and constraint bytes that aren't all levels.
            Codec::Vvc => {
                let mut out = vec![(
                    &b"vvcC"[..],
                    3,
                    [&[0, 0, 0, 0, 0xF8 | 2 << 1][..], &arrays(nals)].concat(),
                )];
                for (sublayers, levels) in [
                    (1u8, &[][..]),
                    (3, &[0x80, 9][..]),
                    (7, &[0xFC, 1, 2, 3, 4, 5, 6]),
                ] {
                    let mut c = vec![0, 0, 0, 0, 0xF8 | 3 << 1 | 1];
                    c.extend_from_slice(&[0, sublayers << 4 | 1, 0x40, 2, 1, 2, 0xC0, 0]);
                    c.extend_from_slice(levels);
                    c.extend_from_slice(&[1, 0, 0, 0, 1, 0, 64, 0, 48, 0, 0]);
                    c.extend(arrays(nals));
                    out.push((b"vvcC", 4, c));
                }
                out
            }
            Codec::Av1 => vec![],
        }
    };
    for codec in NAL_CODECS {
        let set = slice(codec);
        for (kind, width, payload) in configs(codec, std::slice::from_ref(&set)) {
            let name = String::from_utf8_lossy(kind);
            assert_eq!(config(kind, &payload), Some(width), "{name} {payload:x?}");
            for cut in 0..payload.len() {
                // avcC's last part can be left out.
                let short = config(kind, &payload[..cut]);
                assert!(short.is_none() || kind == b"avcC", "{name} cut at {cut}");
            }
            let long = [&payload[..], b"Ann Example"].concat();
            assert_eq!(config(kind, &long), None, "{name} with a tail");
        }
        let user = sei(codec, &[unregistered()]);
        for (kind, _, payload) in configs(codec, &[set, user]) {
            let name = String::from_utf8_lossy(kind);
            assert_eq!(config(kind, &payload), None, "{name} with user data");
        }
    }
}

#[test]
fn image_meta_coded_reads_a_vvc_operating_point_with_no_count() {
    // Types 12 (OPI) and 13 (DCI) have one unit and no count before it.
    let mut payload = vec![0, 0, 0, 0, 0xFE, 2, 0x8D, 0, 3, 0, 13 << 3 | 1, 7];
    payload.extend_from_slice(&[0x8F, 0, 1, 0, 3, 0, 15 << 3 | 1, 7]);
    assert_eq!(config(b"vvcC", &payload), Some(4));
}

#[test]
fn image_meta_coded_reads_an_av1_configuration() {
    let head = [0x81, 0, 0x0C, 0];
    assert_eq!(config(b"av1C", &head), Some(0));
    let sequence = obu(1, b"sequence", true, false);
    assert_eq!(config(b"av1C", &[&head[..], &sequence].concat()), Some(0));
    let user = obu(5, b"\x06Ann Example\x80", true, false);
    assert_eq!(
        config(b"av1C", &[&head[..], &sequence, &user].concat()),
        None
    );
    assert_eq!(config(b"av1C", &head[..3]), None);
    assert_eq!(config(b"ispe", &head), None);
}

proptest! {
    #[test]
    fn image_meta_coded_never_panics(
        data in proptest::collection::vec(
            prop_oneof![Just(0u8), Just(0xFF), Just(3), Just(0x4E), any::<u8>()], 0..200),
        width in 0usize..5,
    ) {
        for codec in [Codec::Hevc, Codec::Avc, Codec::Vvc, Codec::Av1] {
            let _ = is_clean(codec, width, &data);
        }
        for kind in [b"hvcC", b"lhvC", b"avcC", b"vvcC", b"av1C"] {
            let _ = config(kind, &data);
        }
    }

    /// User data is found whatever else the picture holds.
    #[test]
    fn image_meta_coded_finds_user_data_after_anything(
        before in proptest::collection::vec(proptest::collection::vec(any::<u8>(), 0..40), 0..6),
        codec in prop_oneof![Just(Codec::Hevc), Just(Codec::Avc), Just(Codec::Vvc)],
        width in 1usize..=4,
    ) {
        let mut nals: Vec<_> = before.iter().map(|b| nal(headers(codec)[2], b)).collect();
        prop_assert!(is_clean(codec, width, &sized(width, &nals)));
        nals.push(sei(codec, &[unregistered()]));
        prop_assert!(!is_clean(codec, width, &sized(width, &nals)));
    }
}
