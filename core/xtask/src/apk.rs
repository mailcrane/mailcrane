//! Reads the Rust core out of a built APK, to check which core it packages.
//!
//! An APK is a zip file. AGP stores native libraries uncompressed (so Android
//! can map them in place), which lets this read them without a zip library:
//! find the central directory, find the entry, slice out its bytes.

/// The UniFFI symbol that only a core built with `debug-fixtures` exports
/// ("Load test mail", #289).
pub const DEBUG_ONLY_SYMBOL: &[u8] = b"uniffi_mailcrane_ffi_fn_func_load_test_mail";

/// Every UniFFI symbol only a debug core exports: a release core has none of
/// them ("Load test OpenPGP keys", #1666).
pub const DEBUG_ONLY_SYMBOLS: [&[u8]; 2] = [
    DEBUG_ONLY_SYMBOL,
    b"uniffi_mailcrane_ffi_fn_func_load_test_pgp_keys",
];

/// Where a debug APK carries the test OpenPGP keys (#1666); a release APK has
/// nothing under it.
pub const TEST_KEYS_PREFIX: &str = "assets/test-keys/";

/// The core as packaged for one ABI.
pub const CORE_ENTRY: &str = "lib/x86_64/libmailcrane_ffi.so";

const EOCD_SIG: u32 = 0x0605_4b50;
const CENTRAL_SIG: u32 = 0x0201_4b50;
const LOCAL_SIG: u32 = 0x0403_4b50;
const EOCD_LEN: usize = 22;
const STORED: u16 = 0;

fn u16_at(b: &[u8], at: usize) -> Option<u16> {
    let s: [u8; 2] = b.get(at..at.checked_add(2)?)?.try_into().ok()?;
    Some(u16::from_le_bytes(s))
}

fn u32_at(b: &[u8], at: usize) -> Option<u32> {
    let s: [u8; 4] = b.get(at..at.checked_add(4)?)?.try_into().ok()?;
    Some(u32::from_le_bytes(s))
}

/// One central directory entry.
struct Entry<'a> {
    name: &'a [u8],
    method: u16,
    size: u32,
    local: u32,
}

/// Every entry of the zip's central directory.
fn entries(zip: &[u8]) -> Result<Vec<Entry<'_>>, String> {
    let bad = || "not a zip file (or a zip64 one)".to_string();
    // The end-of-central-directory record is last, before a comment of at
    // most 64 KiB.
    let last = zip.len().checked_sub(EOCD_LEN).ok_or_else(bad)?;
    let first = last.saturating_sub(usize::from(u16::MAX));
    let eocd = (first..=last)
        .rev()
        .find(|&at| u32_at(zip, at) == Some(EOCD_SIG))
        .ok_or_else(bad)?;
    let count = u16_at(zip, eocd.checked_add(10).ok_or_else(bad)?).ok_or_else(bad)?;
    let cd = u32_at(zip, eocd.checked_add(16).ok_or_else(bad)?).ok_or_else(bad)?;
    let mut at = usize::try_from(cd).map_err(|_| bad())?;
    let mut out = Vec::with_capacity(usize::from(count));
    for _ in 0..count {
        if u32_at(zip, at) != Some(CENTRAL_SIG) {
            return Err(bad());
        }
        let field = |off: usize| u16_at(zip, at.checked_add(off)?).map(usize::from);
        let method = u16_at(zip, at.checked_add(10).ok_or_else(bad)?).ok_or_else(bad)?;
        let size = u32_at(zip, at.checked_add(20).ok_or_else(bad)?).ok_or_else(bad)?;
        let (name_len, extra_len, comment_len) = (
            field(28).ok_or_else(bad)?,
            field(30).ok_or_else(bad)?,
            field(32).ok_or_else(bad)?,
        );
        let local = u32_at(zip, at.checked_add(42).ok_or_else(bad)?).ok_or_else(bad)?;
        let name_at = at.checked_add(46).ok_or_else(bad)?;
        let name = zip
            .get(name_at..name_at.checked_add(name_len).ok_or_else(bad)?)
            .ok_or_else(bad)?;
        out.push(Entry {
            name,
            method,
            size,
            local,
        });
        at = name_at
            .checked_add(name_len)
            .and_then(|n| n.checked_add(extra_len))
            .and_then(|n| n.checked_add(comment_len))
            .ok_or_else(bad)?;
    }
    Ok(out)
}

/// The bytes of the stored (uncompressed) entry `name` in the zip `zip`.
pub fn stored_entry<'a>(zip: &'a [u8], name: &str) -> Result<&'a [u8], String> {
    let entry = entries(zip)?
        .into_iter()
        .find(|e| e.name == name.as_bytes())
        .ok_or_else(|| format!("{name} is not in the APK"))?;
    if entry.method != STORED {
        return Err(format!(
            "{name} is compressed in the APK; expected it stored"
        ));
    }
    local_data(zip, entry.local, entry.size)
        .ok_or_else(|| "not a zip file (or a zip64 one)".to_string())
}

/// The names of the zip's entries that start with `prefix`.
pub fn names_under(zip: &[u8], prefix: &str) -> Result<Vec<String>, String> {
    Ok(entries(zip)?
        .into_iter()
        .filter(|e| e.name.starts_with(prefix.as_bytes()))
        .map(|e| String::from_utf8_lossy(e.name).into_owned())
        .collect())
}

/// The data of the entry whose local header starts at `local`.
fn local_data(zip: &[u8], local: u32, size: u32) -> Option<&[u8]> {
    let at = usize::try_from(local).ok()?;
    if u32_at(zip, at)? != LOCAL_SIG {
        return None;
    }
    let name_len = usize::from(u16_at(zip, at.checked_add(26)?)?);
    let extra_len = usize::from(u16_at(zip, at.checked_add(28)?)?);
    let start = at
        .checked_add(30)?
        .checked_add(name_len)?
        .checked_add(extra_len)?;
    zip.get(start..start.checked_add(usize::try_from(size).ok()?)?)
}

/// Whether `haystack` contains `needle`.
pub fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    !needle.is_empty() && haystack.windows(needle.len()).any(|w| w == needle)
}

/// The debug-only QA capture switch's flag file name (#2886). Only the debug build reads it; a release APK holds no
/// trace of it, which `check_release_apk` proves by scanning every dex, and the debug APK must hold it, so the scan
/// can't pass by looking in the wrong place.
pub const QA_CAPTURE_MARKER: &[u8] = b"qa-capture";

const DEFLATED: u16 = 8;

/// The names of the entries in `zip` that are DEX files (`classes.dex`, `classes2.dex`, ...), in the root.
pub fn dex_names(zip: &[u8]) -> Result<Vec<String>, String> {
    Ok(entries(zip)?
        .into_iter()
        .filter(|e| {
            e.name.starts_with(b"classes") && e.name.ends_with(b".dex") && !e.name.contains(&b'/')
        })
        .map(|e| String::from_utf8_lossy(e.name).into_owned())
        .collect())
}

/// The uncompressed bytes of the entry `name`, stored or deflated.
pub fn entry_bytes(zip: &[u8], name: &str) -> Result<Vec<u8>, String> {
    let entry = entries(zip)?
        .into_iter()
        .find(|e| e.name == name.as_bytes())
        .ok_or_else(|| format!("{name} is not in the APK"))?;
    let raw = local_data(zip, entry.local, entry.size)
        .ok_or_else(|| "not a zip file (or a zip64 one)".to_string())?;
    match entry.method {
        STORED => Ok(raw.to_vec()),
        DEFLATED => inflate(raw).map_err(|e| format!("{name}: {e}")),
        m => Err(format!("{name} uses zip method {m}, which is not read")),
    }
}

/// Whether any DEX file in the APK contains `needle`. An APK with no DEX at all is an error, not a "no".
pub fn dex_contains(zip: &[u8], needle: &[u8]) -> Result<bool, String> {
    let names = dex_names(zip)?;
    if names.is_empty() {
        return Err("the APK has no classes*.dex".to_string());
    }
    for name in names {
        if contains(&entry_bytes(zip, &name)?, needle) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// A bit reader over a raw deflate stream (RFC 1951), least significant bit first.
struct Bits<'a> {
    data: &'a [u8],
    at: usize,
    bit: u32,
    count: u32,
}

impl Bits<'_> {
    fn need(&mut self, n: u32) -> Result<u32, String> {
        while self.count < n {
            let b = *self.data.get(self.at).ok_or("deflate data ends early")?;
            self.at += 1;
            self.bit |= u32::from(b) << self.count;
            self.count += 8;
        }
        Ok(self.bit)
    }

    fn take(&mut self, n: u32) -> Result<u32, String> {
        if n == 0 {
            return Ok(0);
        }
        let v = self.need(n)? & ((1u32 << n) - 1);
        self.bit >>= n;
        self.count -= n;
        Ok(v)
    }
}

/// A canonical Huffman code: how many codes there are of each length, and the symbols in code order.
struct Huffman {
    counts: [u16; 16],
    symbols: Vec<u16>,
}

impl Huffman {
    fn new(lengths: &[u8]) -> Result<Self, String> {
        let mut counts = [0u16; 16];
        for &l in lengths {
            *counts
                .get_mut(usize::from(l))
                .ok_or("a code length over 15")? += 1;
        }
        let mut offs = [0u16; 16];
        for i in 1..15 {
            offs[i + 1] = offs[i] + counts[i];
        }
        let mut symbols = vec![0u16; lengths.len()];
        for (sym, &l) in lengths.iter().enumerate() {
            if l != 0 {
                let slot = usize::from(offs[usize::from(l)]);
                *symbols.get_mut(slot).ok_or("bad Huffman code")? =
                    u16::try_from(sym).map_err(|_| "bad Huffman code")?;
                offs[usize::from(l)] += 1;
            }
        }
        Ok(Self { counts, symbols })
    }

    fn decode(&self, bits: &mut Bits) -> Result<u16, String> {
        let (mut code, mut first, mut index) = (0i32, 0i32, 0i32);
        for len in 1..16 {
            code |= i32::try_from(bits.take(1)?).map_err(|_| "bad bit")?;
            let count = i32::from(self.counts[len]);
            if code - count < first {
                let at = usize::try_from(index + (code - first)).map_err(|_| "bad code")?;
                return self
                    .symbols
                    .get(at)
                    .copied()
                    .ok_or_else(|| "bad Huffman code".to_string());
            }
            index += count;
            first += count;
            first <<= 1;
            code <<= 1;
        }
        Err("bad Huffman code".to_string())
    }
}

const LEN_BASE: [u16; 29] = [
    3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115, 131,
    163, 195, 227, 258,
];
const LEN_EXTRA: [u8; 29] = [
    0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0,
];
const DIST_BASE: [u16; 30] = [
    1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537,
    2049, 3073, 4097, 6145, 8193, 12289, 16385, 24577,
];
const DIST_EXTRA: [u8; 30] = [
    0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12, 13,
    13,
];

/// A cap on what one entry may inflate to, so a hostile APK can't fill the memory (a real DEX is a few MB).
const INFLATE_LIMIT: usize = 512 * 1024 * 1024;

/// Inflates a raw deflate stream (RFC 1951): stored, fixed and dynamic blocks.
pub fn inflate(data: &[u8]) -> Result<Vec<u8>, String> {
    let mut bits = Bits {
        data,
        at: 0,
        bit: 0,
        count: 0,
    };
    let mut out: Vec<u8> = Vec::new();
    loop {
        let last = bits.take(1)? == 1;
        match bits.take(2)? {
            0 => {
                // Drop the bits left in the current byte, then LEN and NLEN.
                bits.bit = 0;
                bits.count = 0;
                let head = data
                    .get(bits.at..bits.at + 4)
                    .ok_or("deflate data ends early")?;
                let len = usize::from(u16::from_le_bytes([head[0], head[1]]));
                let nlen = u16::from_le_bytes([head[2], head[3]]);
                if nlen != !(len as u16) {
                    return Err("a stored block's length check fails".to_string());
                }
                bits.at += 4;
                let body = data
                    .get(bits.at..bits.at + len)
                    .ok_or("deflate data ends early")?;
                out.extend_from_slice(body);
                bits.at += len;
            }
            1 => {
                let mut lengths = [0u8; 288];
                for (i, l) in lengths.iter_mut().enumerate() {
                    *l = match i {
                        0..=143 => 8,
                        144..=255 => 9,
                        256..=279 => 7,
                        _ => 8,
                    };
                }
                let lit = Huffman::new(&lengths)?;
                let dist = Huffman::new(&[5u8; 30])?;
                block(&mut bits, &mut out, &lit, &dist)?;
            }
            2 => {
                let hlit = usize::try_from(bits.take(5)?).map_err(|_| "bad")? + 257;
                let hdist = usize::try_from(bits.take(5)?).map_err(|_| "bad")? + 1;
                let hclen = usize::try_from(bits.take(4)?).map_err(|_| "bad")? + 4;
                if hlit > 286 || hdist > 30 {
                    return Err("too many codes in a dynamic block".to_string());
                }
                const ORDER: [usize; 19] = [
                    16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15,
                ];
                let mut cl = [0u8; 19];
                for &o in ORDER.iter().take(hclen) {
                    cl[o] = u8::try_from(bits.take(3)?).map_err(|_| "bad")?;
                }
                let clh = Huffman::new(&cl)?;
                let mut lengths = vec![0u8; hlit + hdist];
                let mut i = 0;
                while i < hlit + hdist {
                    let sym = clh.decode(&mut bits)?;
                    let (value, repeat) = match sym {
                        0..=15 => (u8::try_from(sym).map_err(|_| "bad")?, 1),
                        16 => {
                            let prev = *lengths
                                .get(i.checked_sub(1).ok_or("a repeat with nothing before it")?)
                                .ok_or("bad")?;
                            (prev, 3 + bits.take(2)? as usize)
                        }
                        17 => (0, 3 + bits.take(3)? as usize),
                        _ => (0, 11 + bits.take(7)? as usize),
                    };
                    if i + repeat > hlit + hdist {
                        return Err("a code-length repeat runs past the table".to_string());
                    }
                    for l in &mut lengths[i..i + repeat] {
                        *l = value;
                    }
                    i += repeat;
                }
                let lit = Huffman::new(&lengths[..hlit])?;
                let dist = Huffman::new(&lengths[hlit..])?;
                block(&mut bits, &mut out, &lit, &dist)?;
            }
            _ => return Err("a deflate block of the reserved type".to_string()),
        }
        if out.len() > INFLATE_LIMIT {
            return Err("inflates to more than 512 MiB".to_string());
        }
        if last {
            return Ok(out);
        }
    }
}

/// Decodes one Huffman-coded block's symbols into `out`.
fn block(bits: &mut Bits, out: &mut Vec<u8>, lit: &Huffman, dist: &Huffman) -> Result<(), String> {
    loop {
        let sym = usize::from(lit.decode(bits)?);
        match sym {
            0..=255 => out.push(u8::try_from(sym).map_err(|_| "bad")?),
            256 => return Ok(()),
            257..=285 => {
                let i = sym - 257;
                let len = usize::from(LEN_BASE[i]) + bits.take(u32::from(LEN_EXTRA[i]))? as usize;
                let d = usize::from(dist.decode(bits)?);
                let base = *DIST_BASE.get(d).ok_or("a distance code over 29")?;
                let back = usize::from(base) + bits.take(u32::from(DIST_EXTRA[d]))? as usize;
                if back > out.len() {
                    return Err("a match reaches before the start of the data".to_string());
                }
                let from = out.len() - back;
                for k in 0..len {
                    let b = out[from + k];
                    out.push(b);
                }
                if out.len() > INFLATE_LIMIT {
                    return Err("inflates to more than 512 MiB".to_string());
                }
            }
            _ => return Err("a length code over 285".to_string()),
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A zip of stored entries, laid out the way zip writers do it.
    pub(crate) fn zip(entries: &[(&str, &[u8], u16)]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut central = Vec::new();
        for (name, data, method) in entries {
            let offset = out.len() as u32;
            out.extend_from_slice(&LOCAL_SIG.to_le_bytes());
            out.extend_from_slice(&[20, 0, 0, 0]);
            out.extend_from_slice(&method.to_le_bytes());
            out.extend_from_slice(&[0; 8]); // time, date, crc
            out.extend_from_slice(&(data.len() as u32).to_le_bytes());
            out.extend_from_slice(&(data.len() as u32).to_le_bytes());
            out.extend_from_slice(&(name.len() as u16).to_le_bytes());
            out.extend_from_slice(&3u16.to_le_bytes()); // extra, as AGP's alignment
            out.extend_from_slice(name.as_bytes());
            out.extend_from_slice(&[0; 3]);
            out.extend_from_slice(data);

            central.extend_from_slice(&CENTRAL_SIG.to_le_bytes());
            central.extend_from_slice(&[20, 0, 20, 0, 0, 0]);
            central.extend_from_slice(&method.to_le_bytes());
            central.extend_from_slice(&[0; 8]);
            central.extend_from_slice(&(data.len() as u32).to_le_bytes());
            central.extend_from_slice(&(data.len() as u32).to_le_bytes());
            central.extend_from_slice(&(name.len() as u16).to_le_bytes());
            central.extend_from_slice(&[0; 12]); // extra, comment, disk, attrs
            central.extend_from_slice(&offset.to_le_bytes());
            central.extend_from_slice(name.as_bytes());
        }
        let cd_offset = out.len() as u32;
        out.extend_from_slice(&central);
        out.extend_from_slice(&EOCD_SIG.to_le_bytes());
        out.extend_from_slice(&[0; 4]);
        out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
        out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
        out.extend_from_slice(&(central.len() as u32).to_le_bytes());
        out.extend_from_slice(&cd_offset.to_le_bytes());
        out.extend_from_slice(&[0, 0]);
        out
    }

    #[test]
    fn finds_a_stored_entry_after_others() {
        let z = zip(&[
            ("classes.dex", b"load_test_mail in the bindings", STORED),
            (CORE_ENTRY, b"\x7fELF core", STORED),
        ]);
        assert_eq!(stored_entry(&z, CORE_ENTRY), Ok(&b"\x7fELF core"[..]));
    }

    #[test]
    fn refuses_compressed_missing_and_broken() {
        let z = zip(&[(CORE_ENTRY, b"x", 8)]);
        assert!(stored_entry(&z, CORE_ENTRY).is_err_and(|e| e.contains("compressed")));
        let z = zip(&[("other", b"x", STORED)]);
        assert!(stored_entry(&z, CORE_ENTRY).is_err_and(|e| e.contains("not in the APK")));
        assert!(stored_entry(b"PK", CORE_ENTRY).is_err());
        let mut z = zip(&[(CORE_ENTRY, b"x", STORED)]);
        let len = z.len();
        z[len - 6] = 0xff; // central directory offset past the end
        assert!(stored_entry(&z, CORE_ENTRY).is_err());
    }

    #[test]
    fn lists_the_names_under_a_prefix_compressed_or_not() {
        let z = zip(&[
            ("assets/fixtures/a.eml", b"x", 8),
            ("assets/test-keys/pgp/alice.sec.asc", b"k", 8),
            ("assets/test-keys/pgp/bob-rsa.pub.asc", b"k", STORED),
        ]);
        assert_eq!(
            names_under(&z, TEST_KEYS_PREFIX),
            Ok(vec![
                "assets/test-keys/pgp/alice.sec.asc".to_string(),
                "assets/test-keys/pgp/bob-rsa.pub.asc".to_string(),
            ])
        );
        assert_eq!(names_under(&z, "lib/"), Ok(vec![]));
        assert!(names_under(b"PK", "").is_err());
    }

    #[test]
    fn contains_finds_the_symbol() {
        let core = [b"\0\0".as_slice(), DEBUG_ONLY_SYMBOL, b"\0"].concat();
        assert!(contains(&core, DEBUG_ONLY_SYMBOL));
        assert!(!contains(
            b"uniffi_mailcrane_ffi_fn_func_load_test",
            DEBUG_ONLY_SYMBOL
        ));
        assert!(!contains(b"abc", b""));
    }

    // Raw deflate streams made by zlib (Python, wbits -15), one per block type, so the decoder is checked against
    // a real compressor and not against itself.
    /// A dynamic-Huffman block: `DYNAMIC_TEXT`.
    pub(crate) const DYNAMIC: &str = concat!(
        "4dcfc10983401805e156b681e0be6734112b106c62897b14d66020e57bf39fdbdc3e66abff94fb21",
        "1de5f129edfc7d6b5a4b6bdd72d63dcf772ad2917de43372881c235f91efc8090439780228880229",
        "98022aa8022bb8866b7ec2355cc3355cc3355cc3f5345f",
    );
    /// A fixed-Huffman block: `abcabcabc qa-capture abcabcabc`.
    const FIXED: &str = "4b4c4a4e042385c244dde4c48292d2a2548544982000";
    /// A stored block: `stored qa-capture`.
    const STORED_BLOCK: &str = "011100eeff73746f7265642071612d63617074757265";

    const DYNAMIC_TEXT: &str = "dex 035 qa-capture Lapp/Item0;Lapp/Item1;Lapp/Item2;Lapp/Item3;Lapp/Item4;Lapp/Item5;Lapp/Item6;Lapp/Item7;Lapp/Item8;Lapp/Item9;Lapp/Item10;Lapp/Item11;Lapp/Item12;Lapp/Item13;Lapp/Item14;Lapp/Item15;Lapp/Item16;Lapp/Item17;Lapp/Item18;Lapp/Item19;Lapp/Item20;Lapp/Item21;Lapp/Item22;Lapp/Item23;Lapp/Item24;Lapp/Item25;Lapp/Item26;Lapp/Item27;Lapp/Item28;Lapp/Item29;";

    pub(crate) fn unhex(h: &str) -> Vec<u8> {
        (0..h.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&h[i..i + 2], 16).unwrap())
            .collect()
    }

    #[test]
    fn inflates_dynamic_fixed_and_stored_blocks() {
        assert_eq!(inflate(&unhex(DYNAMIC)).unwrap(), DYNAMIC_TEXT.as_bytes());
        assert_eq!(
            inflate(&unhex(FIXED)).unwrap(),
            b"abcabcabc qa-capture abcabcabc"
        );
        assert_eq!(inflate(&unhex(STORED_BLOCK)).unwrap(), b"stored qa-capture");
    }

    #[test]
    fn inflate_refuses_broken_streams() {
        let d = unhex(DYNAMIC);
        assert!(inflate(&d[..d.len() / 2]).is_err());
        assert!(inflate(&[]).is_err());
        // Block type 3 is reserved.
        assert!(inflate(&[0b0000_0111]).is_err_and(|e| e.contains("reserved")));
        // A stored block whose length check is wrong.
        assert!(inflate(&[1, 3, 0, 0, 0, 1, 2, 3]).is_err());
        // A match that reaches before the start: fixed block, length symbol first.
        assert!(
            inflate(&[0b0000_0011, 0b0000_0010, 0]).is_err_and(|e| e.contains("before the start"))
        );
    }

    #[test]
    fn finds_a_marker_in_a_deflated_dex_and_only_there() {
        let dex = unhex(DYNAMIC);
        let with = zip(&[
            ("classes.dex", &dex, DEFLATED),
            ("other.bin", b"qa-capture", STORED),
        ]);
        assert_eq!(dex_contains(&with, QA_CAPTURE_MARKER), Ok(true));
        // The marker in a non-dex entry is not a dex hit.
        let without = zip(&[
            ("classes.dex", &unhex(STORED_BLOCK)[..0], STORED),
            ("classes2.dex", b"nothing here", STORED),
            ("assets/qa-capture", b"qa-capture", STORED),
        ]);
        assert_eq!(dex_contains(&without, QA_CAPTURE_MARKER), Ok(false));
        // The second dex counts too.
        let second = zip(&[
            ("classes.dex", b"x", STORED),
            ("classes2.dex", &dex, DEFLATED),
        ]);
        assert_eq!(dex_contains(&second, QA_CAPTURE_MARKER), Ok(true));
        // No dex at all is an error, so a scan of the wrong file can't read as clean.
        let none = zip(&[("other", b"x", STORED)]);
        assert!(dex_contains(&none, QA_CAPTURE_MARKER).is_err_and(|e| e.contains("no classes")));
    }
}
