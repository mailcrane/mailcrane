#!/usr/bin/env python3
"""Writes the synthetic photo fixtures for #3013 (removing photo details before sending).

Run from anywhere: `python3 tests/fixtures/photos/make-fixtures.py`. Standard library only, and
the output is the same on every run, so the files can be checked against this script.

Every detail written is fake and made up for the tests: the GPS position is near latitude
12.345678 north, longitude 98.765432 east, the owner is "Ann Example" at example.org, and the
camera is an "ExampleCam EC-1 Mark II". The tests search the stripped output for the strings in
`FORBIDDEN` below and for the GPS rationals' bytes, never for values read from the code under test.

Layout references: JPEG ITU-T T.81 Annex B (markers and segments), JFIF 1.02, Exif 2.32
(CIPA DC-008) §4.5-4.6 (APP1, TIFF structure, Orientation tag 0x0112, GPS IFD), Adobe XMP part 3
§1.1.3 (APP1 XMP), IPTC IIM in Photoshop APP13, ICC.1 Annex B.4 (APP2 ICC_PROFILE), Adobe
TN 5116 (APP14), PNG (ISO/IEC 15948, W3C PNG Third Edition) §5 chunks and §11.3 eXIf, and the
WebP container (RFC 9649 §2, §5). HEIC, HEIF and AVIF (#3024): ISO base media boxes (ISO/IEC
14496-12 §4.2, `iloc` §8.11.3, `stco` and `co64` §8.7.5) and HEIF items and properties
(ISO/IEC 23008-12), with Exif items starting with their TIFF header offset. The image, tile,
thumbnail and sample bytes are made-up constants, not decodable pictures: the tests compare them
byte for byte. The items' are in real NAL units (HEVC, ITU-T H.265 §7.3.1) or OBUs (AV1 §5.3),
which the code under test looks through for user data (#3241).
"""

import os
import struct
import zlib

HERE = os.path.dirname(os.path.abspath(__file__))

# Strings that must not survive the strip (the Rust tests list the same ones).
FORBIDDEN = [
    b"ExampleCam",
    b"EC-1 Mark II",
    b"Ann Example",
    b"owner@example.org",
    b"12.345678",
    b"THUMBNAIL-example",
    b"VIDEO-example",
]


# ---------------------------------------------------------------------------- Exif (TIFF)

def tiff(entries0, gps=True, thumbnail=True, loop=False):
    """A big-endian TIFF structure for an Exif APP1 or a PNG eXIf chunk.

    entries0: list of (tag, type, count, value bytes) for IFD0, without the GPS pointer.
    """
    # Lay out: header (8), IFD0, IFD0 values, GPS IFD, GPS values, IFD1, thumbnail.
    gps_entries = [
        (0x0001, 2, 2, b"N\0"),
        # 12° 20' 44.4408" = 12.345678°
        (0x0002, 5, 3, struct.pack(">6I", 12, 1, 20, 1, 444408, 10000)),
        (0x0003, 2, 2, b"E\0"),
        # 98° 45' 55.5552" = 98.765432°
        (0x0004, 5, 3, struct.pack(">6I", 98, 1, 45, 1, 555552, 10000)),
    ]
    thumb = b"\xff\xd8THUMBNAIL-example\xff\xd9"

    def ifd_size(entries):
        return 2 + 12 * len(entries) + 4

    def values_size(entries):
        return sum(len(v) + (len(v) & 1) for (_, _, _, v) in entries if len(v) > 4)

    e0 = list(entries0)
    if gps:
        e0.append((0x8825, 4, 1, b"\0\0\0\0"))  # patched below
    e0.sort(key=lambda e: e[0])
    ifd0_at = 8
    gps_at = ifd0_at + ifd_size(e0) + values_size(e0)
    ifd1_at = gps_at + (ifd_size(gps_entries) + values_size(gps_entries) if gps else 0)
    e1 = [(0x0201, 4, 1, b"\0\0\0\0"), (0x0202, 4, 1, struct.pack(">I", len(thumb)))]
    thumb_at = ifd1_at + ifd_size(e1) + values_size(e1)
    e1[0] = (0x0201, 4, 1, struct.pack(">I", thumb_at))
    if gps:
        e0 = [(t, ty, c, struct.pack(">I", gps_at) if t == 0x8825 else v) for (t, ty, c, v) in e0]

    def ifd(at, entries, next_at):
        out = struct.pack(">H", len(entries))
        values = b""
        values_at = at + ifd_size(entries)
        for tag, ty, count, value in entries:
            if len(value) > 4:
                out += struct.pack(">HHI", tag, ty, count) + struct.pack(">I", values_at + len(values))
                values += value + (b"\0" if len(value) & 1 else b"")
            else:
                out += struct.pack(">HHI", tag, ty, count) + value.ljust(4, b"\0")
        out += struct.pack(">I", next_at)
        return out + values

    # A hostile file: IFD1's next pointer leads back to IFD0, a loop a careless walk never leaves.
    next1 = ifd0_at if loop else 0
    out = b"MM\0\x2a" + struct.pack(">I", ifd0_at)
    out += ifd(ifd0_at, e0, ifd1_at if thumbnail else 0)
    if gps:
        out += ifd(gps_at, gps_entries, 0)
    if thumbnail:
        out += ifd(ifd1_at, e1, next1) + thumb
    return out


def ascii_entry(tag, text):
    value = text + b"\0"
    return (tag, 2, len(value), value)


def camera_entries(orientation=None):
    entries = [
        ascii_entry(0x010F, b"ExampleCam"),
        ascii_entry(0x0110, b"EC-1 Mark II"),
        ascii_entry(0x013B, b"Ann Example"),
        ascii_entry(0x8298, b"owner@example.org"),
    ]
    if orientation is not None:
        entries.append((0x0112, 3, 1, struct.pack(">H", orientation)))
    return entries


# ---------------------------------------------------------------------------- JPEG

def segment(code, body):
    return bytes([0xFF, code]) + struct.pack(">H", len(body) + 2) + body


SOI = b"\xff\xd8"
EOI = b"\xff\xd9"
JFIF = segment(0xE0, b"JFIF\0\x01\x02\x00\x00\x01\x00\x01\x00\x00")
XMP = (
    b'<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">'
    b'<rdf:Description xmlns:exif="http://ns.adobe.com/exif/1.0/" xmlns:dc="http://purl.org/dc/elements/1.1/"'
    b' exif:GPSLatitude="12.345678N" exif:GPSLongitude="98.765432E" dc:creator="Ann Example"/>'
    b"</rdf:RDF></x:xmpmeta>"
)
APP1_XMP = segment(0xE1, b"http://ns.adobe.com/xap/1.0/\0" + XMP)


def iptc():
    # IPTC IIM records 2:80 (By-line) and 2:90 (City), in a Photoshop 8BIM resource 0x0404.
    records = b""
    for dataset, value in [(80, b"Ann Example"), (90, b"Lat 12.345678")]:
        records += bytes([0x1C, 2, dataset]) + struct.pack(">H", len(value)) + value
    resource = b"8BIM" + struct.pack(">H", 0x0404) + b"\0\0" + struct.pack(">I", len(records)) + records
    if len(records) & 1:
        resource += b"\0"
    return segment(0xED, b"Photoshop 3.0\0" + resource)


COM = segment(0xFE, b"Shot by Ann Example, owner@example.org")
# An MPF index (CIPA DC-007) in APP2: dropped like every APP2 but the ICC profile.
MPF = segment(0xE2, b"MPF\0MM\0\x2a\0\0\0\x08\0\0\0\0\0\0")
ICC = segment(0xE2, b"ICC_PROFILE\0\x01\x01" + b"example-icc-profile-bytes")
ADOBE = segment(0xEE, b"Adobe\0\x64\0\0\0\0\x02")


def exif_app1(**kw):
    return segment(0xE1, b"Exif\0\0" + tiff(**kw))


def dht(table_class_id):
    # One code of length 1 for symbol 0: DC difference category 0, or the AC end of block.
    return segment(0xC4, bytes([table_class_id]) + bytes([1] + [0] * 15) + b"\0")


DQT = segment(0xDB, b"\0" + bytes([1] * 64))


def image(components=1, progressive=False):
    """Everything from DQT to EOI of a 16x8 grey (or CMYK) image with a restart interval of one MCU.

    Each block is coded as DC category 0 and an end of block, 1 bit each, so the scan data is
    fixed and known: the bytes the tests expect to come through unchanged.
    """
    sof_code = 0xC2 if progressive else 0xC0
    comps = b"".join(bytes([i + 1, 0x11, 0]) for i in range(components))
    sof = segment(sof_code, b"\x08" + struct.pack(">HH", 8, 16) + bytes([components]) + comps)
    dri = segment(0xDD, struct.pack(">H", 1))
    # Bits per MCU: 2 per block; padded with 1 bits to a byte (T.81 F.1.2.3).
    bits = "00" * components
    bits += "1" * (-len(bits) % 8)
    mcu = int(bits, 2)
    scan_mcus = bytes([mcu]) + b"\xff\xd0" + bytes([mcu])
    if not progressive:
        sos = segment(0xDA, bytes([components]) + b"".join(bytes([i + 1, 0x00]) for i in range(components)) + b"\x00\x3f\x00")
        return DQT + sof + dht(0x00) + dht(0x10) + dri + sos + scan_mcus + EOI
    # Progressive: a DC scan, then (after a new table) an AC scan of the first component.
    dc = segment(0xDA, bytes([components]) + b"".join(bytes([i + 1, 0x00]) for i in range(components)) + b"\x00\x00\x00")
    dc_bits = "0" * components
    dc_mcu = int(dc_bits.ljust(8, "1"), 2)
    ac = segment(0xDA, b"\x01\x01\x00\x01\x3f\x00")
    return (
        DQT + sof + dht(0x00) + dri + dc + bytes([dc_mcu]) + b"\xff\xd0" + bytes([dc_mcu])
        + dht(0x10) + ac + b"\x7f\xff\xd0\x7f" + EOI
    )


def jpegs():
    full = exif_app1(entries0=camera_entries())
    yield "gps-camera-owner.jpg", SOI + JFIF + full + APP1_XMP + iptc() + COM + MPF + image()
    yield "orientation-6.jpg", SOI + JFIF + exif_app1(entries0=camera_entries(6)) + APP1_XMP + image()
    # The XMP first, then the Exif in a second APP1.
    yield "exif-second-app1.jpg", SOI + APP1_XMP + exif_app1(entries0=camera_entries(3)) + JFIF + image()
    yield "icc-profile.jpg", SOI + JFIF + full + ICC + image()
    yield "adobe-cmyk.jpg", SOI + full + ADOBE + image(components=4)
    yield "progressive.jpg", SOI + JFIF + full + image(progressive=True)
    # 0xFF fill bytes before markers (T.81 B.1.1.2).
    fill = b"\xff\xff\xff"
    yield "fill-bytes.jpg", SOI + fill + JFIF + fill + full + fill + image()
    # A Motion Photo: the still, then a video after its EOI.
    video = b"\0\0\0\x18ftypmp42\0\0\0\0mp42isom" + b"VIDEO-example" * 4
    yield "motion-photo.jpg", SOI + JFIF + full + image() + video
    # IFD1 points back at IFD0: the Exif is never walked, so this can't loop.
    yield "exif-ifd-loop.jpg", SOI + exif_app1(entries0=camera_entries(6), loop=True) + image()
    # Orientation 9 is out of range: treated as 1, so no Exif is written back.
    yield "orientation-9.jpg", SOI + exif_app1(entries0=camera_entries(9)) + image()


# ---------------------------------------------------------------------------- PNG

def chunk(kind, data):
    return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data) & 0xFFFFFFFF)


def pngs():
    sig = b"\x89PNG\r\n\x1a\n"
    ihdr = chunk(b"IHDR", struct.pack(">IIBBBBB", 2, 2, 8, 2, 0, 0, 0))
    rows = b"".join(b"\0" + bytes([0x20, 0x40, 0x60] * 2) for _ in range(2))
    idat = chunk(b"IDAT", zlib.compress(rows, 9))
    phys = chunk(b"pHYs", struct.pack(">IIB", 2835, 2835, 1))
    srgb = chunk(b"sRGB", b"\0")
    exif = chunk(b"eXIf", tiff(entries0=camera_entries(6)))
    text = chunk(b"tEXt", b"Author\0Ann Example")
    xmp = chunk(b"iTXt", b"XML:com.adobe.xmp\0\0\0\0\0" + XMP)
    time = chunk(b"tIME", struct.pack(">HBBBBB", 2026, 12, 25, 12, 0, 0))
    ztxt = chunk(b"zTXt", b"Comment\0\0" + zlib.compress(b"owner@example.org"))
    unknown = chunk(b"prVt", b"ExampleCam private data")
    iend = chunk(b"IEND", b"")
    yield "gps-text-xmp.png", sig + ihdr + srgb + exif + text + phys + xmp + time + ztxt + unknown + idat + iend + b"VIDEO-example"


# ---------------------------------------------------------------------------- WebP

def riff_chunk(fourcc, data):
    return fourcc + struct.pack("<I", len(data)) + data + (b"\0" if len(data) & 1 else b"")


def riff(chunks):
    body = b"WEBP" + b"".join(chunks)
    return b"RIFF" + struct.pack("<I", len(body)) + body


# A 1x1 lossless image (RFC 9649 §3): signature, 14-bit width-1 and height-1, no alpha, version 0,
# then no transform, no colour cache, no meta prefix codes and five one-symbol simple codes.
VP8L = b"\x2f\x00\x00\x00\x00\x88\x88\x08"


def vp8x(flags, width=1, height=1):
    w = (width - 1).to_bytes(3, "little")
    h = (height - 1).to_bytes(3, "little")
    return riff_chunk(b"VP8X", bytes([flags, 0, 0, 0]) + w + h)


def webps():
    icc_flag, exif_flag, xmp_flag, anim_flag = 0x20, 0x08, 0x04, 0x02
    # The EXIF chunk has an odd size, so it ends with a padding byte (RFC 9649 §2.4).
    exif = riff_chunk(b"EXIF", tiff(entries0=camera_entries()) + b"!")
    xmp = riff_chunk(b"XMP ", XMP)
    iccp = riff_chunk(b"ICCP", b"example-icc-profile-bytes")
    yield "gps-xmp.webp", riff([vp8x(icc_flag | exif_flag | xmp_flag), iccp, riff_chunk(b"VP8L", VP8L), exif, xmp])
    anim = riff_chunk(b"ANIM", b"\0\0\0\0\0\0")

    def frame(x):
        # X/2, Y/2 (24 bits each), width-1, height-1 (24 bits each), duration (24), flags.
        header = x.to_bytes(3, "little") + b"\0\0\0" + b"\0\0\0" + b"\0\0\0" + (100).to_bytes(3, "little") + b"\0"
        return riff_chunk(b"ANMF", header + riff_chunk(b"VP8L", VP8L))

    yield "animated.webp", riff([vp8x(anim_flag | exif_flag | xmp_flag, 4, 1), anim, frame(0), frame(1), exif, xmp])


# ---------------------------------------------------------------------------- HEIC, HEIF, AVIF

def bx(kind, payload, large=False):
    if large:
        return struct.pack(">I", 1) + kind + struct.pack(">Q", 16 + len(payload)) + payload
    return struct.pack(">I", 8 + len(payload)) + kind + payload


def full(kind, version, flags, payload):
    return bx(kind, bytes([version]) + flags.to_bytes(3, "big") + payload)


def item_id(id_, wide):
    return struct.pack(">I" if wide else ">H", id_)


def infe(version, id_, kind, name=b"", content_type=None):
    payload = item_id(id_, version == 3) + b"\0\0" + kind + name + b"\0"
    if kind == b"mime":
        payload += content_type + b"\0"
    return full(b"infe", version, 0, payload)


HDLR = full(b"hdlr", 0, 0, b"\0\0\0\0pict" + b"\0" * 12 + b"\0")
EXIF_ITEM = struct.pack(">I", 6) + b"Exif\0\0" + tiff(entries0=camera_entries())


def nal(type_, body):
    """An HEVC NAL unit (H.265 7.3.1) after its 4-byte length, as items hold them."""
    unit = bytes([type_ << 1, 1]) + body
    return struct.pack(">I", len(unit)) + unit


def config_nal(type_, body):
    """An array of one NAL unit in hvcC, whose lengths are 2 bytes."""
    return bytes([0x80 | type_]) + struct.pack(">H", 1) + nal(type_, body)[2:]


# hvcC (ISO/IEC 14496-15 8.3.2.1): 4-byte lengths, then a VPS, an SPS and a PPS.
HVCC = bx(b"hvcC", b"\x01HVCC-example-configs"[:21] + b"\x0f\x03" + config_nal(32, b"VPS-example")
          + config_nal(33, b"SPS-example") + config_nal(34, b"PPS-example"))
AV1C = bx(b"av1C", b"\x81\x00\x0c\x00")
ISPE = full(b"ispe", 0, 0, struct.pack(">II", 64, 48))
IROT = bx(b"irot", b"\x01")  # 90 degrees anticlockwise
IMIR = bx(b"imir", b"\x00")


class Item:
    """One HEIF item: its bytes go in `mdat` (construction method 0) or `idat` (method 1)."""

    def __init__(self, id_, kind, data, content_type=None, idat=False, name=b""):
        self.id, self.kind, self.data = id_, kind, data
        self.content_type, self.idat, self.name = content_type, idat, name


def heif(brands, items, props, assoc, refs=(), *, infe_version=2, iinf_version=0, iloc_version=1,
         ipma_version=0, ipma_flags=0, iref_version=0, base_size=0, large_mdat=False,
         tracks=None, top_extra=b"", primary=1):
    """A HEIF file: ftyp, meta, an optional moov, top_extra, then one mdat.

    The mdat holds the items' bytes in `items` order, then each track's samples. `tracks` is a
    list of (kind, samples, wide offsets) for an image sequence's moov; `assoc` is a list of
    (item id, [property index, ...]) with indices from 1; `refs` a list of (type, from, [to]).
    """
    wide_ids = infe_version == 3
    idat = b"".join(i.data for i in items if i.idat)
    in_mdat = [i for i in items if not i.idat]
    samples = [s for t in (tracks or []) for s in t[1]]

    def build(mdat_at):
        iinf = full(b"iinf", iinf_version, 0,
                    struct.pack(">H" if iinf_version == 0 else ">I", len(items))
                    + b"".join(infe(infe_version, i.id, i.kind, i.name, i.content_type) for i in items))
        loc = b""
        pos, idat_pos = 0, 0
        for i in items:
            loc += item_id(i.id, iloc_version == 2)
            if iloc_version > 0:
                loc += struct.pack(">H", 1 if i.idat else 0)
            loc += b"\0\0"  # data_reference_index: this file
            if i.idat:
                base, offset = 0, idat_pos
                idat_pos += len(i.data)
            else:
                base, offset = (mdat_at, pos) if base_size else (0, mdat_at + pos)
                pos += len(i.data)
            loc += base.to_bytes(base_size, "big") + struct.pack(">H", 1)
            loc += struct.pack(">II", offset, len(i.data))
        count = struct.pack(">I" if iloc_version == 2 else ">H", len(items))
        iloc = full(b"iloc", iloc_version, 0, bytes([0x44, base_size << 4]) + count + loc)
        ipco = bx(b"ipco", b"".join(props))
        entries = b""
        for id_, indices in assoc:
            entries += item_id(id_, ipma_version > 0) + bytes([len(indices)])
            for n in indices:
                entries += struct.pack(">H", n | 0x8000) if ipma_flags & 1 else bytes([n | 0x80])
        ipma = full(b"ipma", ipma_version, ipma_flags, struct.pack(">I", len(assoc)) + entries)
        iref = full(b"iref", iref_version, 0, b"".join(
            bx(kind, item_id(f, iref_version == 1) + struct.pack(">H", len(to))
               + b"".join(item_id(t, iref_version == 1) for t in to))
            for kind, f, to in refs))
        meta = full(b"meta", 0, 0, HDLR + full(b"pitm", 0, 0, struct.pack(">H", primary)) + iloc + iinf
                    + (iref if refs else b"") + bx(b"iprp", ipco + ipma)
                    + (bx(b"idat", idat) if idat else b""))
        moov = b""
        if tracks:
            sample_at = mdat_at + sum(len(i.data) for i in in_mdat)
            traks = b""
            for n, (kind, track_samples, wide) in enumerate(tracks):
                offsets = []
                for smp in track_samples:
                    offsets.append(sample_at)
                    sample_at += len(smp)
                if wide:
                    chunk = full(b"co64", 0, 0, struct.pack(">I", len(offsets)) + b"".join(struct.pack(">Q", o) for o in offsets))
                else:
                    chunk = full(b"stco", 0, 0, struct.pack(">I", len(offsets)) + b"".join(struct.pack(">I", o) for o in offsets))
                # One sample per chunk, with its size; the samples are in this file.
                stsc = full(b"stsc", 0, 0, struct.pack(">IIII", 1, 1, 1, 1))
                stsz = full(b"stsz", 0, 0, struct.pack(">II", 0, len(track_samples))
                            + b"".join(struct.pack(">I", len(smp)) for smp in track_samples))
                stbl = bx(b"stbl", full(b"stsd", 0, 0, struct.pack(">I", 0)) + stsc + stsz + chunk)
                dinf = bx(b"dinf", full(b"dref", 0, 0, struct.pack(">I", 1) + full(b"url ", 0, 1, b"")))
                minf = bx(b"minf", dinf + stbl)
                mdia = bx(b"mdia", full(b"mdhd", 0, 0, b"\0" * 20) + full(b"hdlr", 0, 0, b"\0\0\0\0" + kind + b"\0" * 13) + minf)
                udta = bx(b"udta", bx(b"\xa9xyz", b"\0\x16\x15\xc7+12.345678+098.765432/"))
                tmeta = full(b"meta", 0, 0, HDLR + bx(b"keys", b"ExampleCam"))
                traks += bx(b"trak", full(b"tkhd", 0, 3, struct.pack(">I", n + 1) + b"\0" * 76) + mdia + udta + tmeta)
            udta = bx(b"udta", bx(b"\xa9mak", b"\0\x0a\x15\xc7ExampleCam") + bx(b"\xa9xyz", b"\0\x16\x15\xc7+12.345678+098.765432/"))
            moov = bx(b"moov", full(b"mvhd", 0, 0, b"\0" * 96) + traks + udta)
        return meta, moov

    ftyp = bx(b"ftyp", brands[0] + b"\0\0\0\0" + b"".join(brands[1:]))
    meta, moov = build(0)
    header = 16 if large_mdat else 8
    mdat_at = len(ftyp) + len(meta) + len(moov) + len(top_extra) + header
    meta, moov = build(mdat_at)
    mdat = bx(b"mdat", b"".join(i.data for i in in_mdat) + b"".join(samples), large=large_mdat)
    return ftyp + meta + moov + top_extra + mdat


RDF = b"application/rdf+xml"
IMAGE = nal(19, b"HEVC-IMAGE-example-" * 4)  # IDR slices
THUMB = nal(19, b"HEVC-THUMB-example-" * 2)
# A frame OBU with a size (AV1 5.3), its 72 bytes in one leb128 byte.
AV1_IMAGE = b"\x32\x48" + b"AV1-IMAGE-example-" * 4


def heifs():
    # A HEIC like a phone's: Exif before the image in mdat and XMP after it, both describing
    # the image (cdsc), the image rotated, and a free box with old camera details.
    yield "gps-xmp.heic", heif(
        [b"heic", b"mif1", b"heic"],
        [Item(2, b"Exif", EXIF_ITEM), Item(1, b"hvc1", IMAGE), Item(3, b"mime", XMP, RDF)],
        [HVCC, ISPE, IROT],
        [(1, [1, 2, 3])],
        [(b"cdsc", 2, [1]), (b"cdsc", 3, [1])],
        top_extra=bx(b"free", b"ExampleCam leftovers"),
    )
    # AVIF: 32-bit item IDs, iinf version 1, iloc version 0, ipma version 1 with two-byte
    # property indices, a mirror, and the image naming its Exif and XMP (cdsc from the image).
    yield "gps-xmp.avif", heif(
        [b"avif", b"mif1", b"avif", b"miaf"],
        [Item(1, b"av01", AV1_IMAGE), Item(2, b"Exif", EXIF_ITEM), Item(3, b"mime", XMP, RDF)],
        [AV1C, ISPE, IMIR],
        [(1, [1, 2, 3])],
        [(b"cdsc", 1, [2, 3])],
        infe_version=3, iinf_version=1, iloc_version=0, ipma_version=1, ipma_flags=1, iref_version=1,
    )
    # A thumbnail item after the Exif, offsets from a base offset, and a 64-bit mdat size.
    yield "thumbnail.heic", heif(
        [b"heic", b"mif1", b"heic"],
        [Item(1, b"hvc1", IMAGE), Item(3, b"Exif", EXIF_ITEM), Item(2, b"hvc1", THUMB)],
        [HVCC, ISPE, IROT],
        [(1, [1, 2, 3]), (2, [1, 2])],
        [(b"thmb", 2, [1]), (b"cdsc", 3, [1])],
        base_size=4, large_mdat=True,
    )
    # An image sequence (a burst) with a second track, like a Live Photo's video: chunk offsets
    # in stco and co64, and a location in the movie's and the tracks' user data. The Exif is
    # between the image and the samples.
    yield "sequence.heic", heif(
        [b"msf1", b"msf1", b"mif1", b"heic"],
        [Item(1, b"hvc1", IMAGE), Item(2, b"Exif", EXIF_ITEM)],
        [HVCC, ISPE, IROT],
        [(1, [1, 2, 3])],
        [(b"cdsc", 2, [1])],
        tracks=[(b"pict", [b"SAMPLE-1-example", b"SAMPLE-2-example"], False),
                (b"vide", [b"VIDEO-SAMPLE-example"], True)],
    )
    # A grid image whose description and Exif are in idat (construction method 1), the Exif
    # first, with the tiles and the XMP in mdat.
    grid = b"\0\0\0\x01\0\x80\0\x30"  # version, flags, 1 row, 2 columns, 128 x 48
    yield "exif-in-idat.heic", heif(
        [b"heic", b"mif1", b"heic"],
        [Item(4, b"Exif", EXIF_ITEM, idat=True), Item(1, b"grid", grid, idat=True),
         Item(2, b"hvc1", nal(19, b"HEVC-TILE-1-example-")), Item(5, b"mime", XMP, RDF),
         Item(3, b"hvc1", nal(19, b"HEVC-TILE-2-example-"))],
        [HVCC, ISPE, IROT],
        [(1, [3]), (2, [1, 2]), (3, [1, 2])],
        [(b"dimg", 1, [2, 3]), (b"cdsc", 4, [1]), (b"cdsc", 5, [1])],
    )


def main():
    for name, data in [*jpegs(), *pngs(), *webps(), *heifs()]:
        with open(os.path.join(HERE, name), "wb") as f:
            f.write(data)
        print(f"{name}: {len(data)} bytes")


if __name__ == "__main__":
    main()
