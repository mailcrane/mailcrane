//! Shared by the integration tests: the fixtures in `tests/fixtures/smime/` at the repo root.

// Each test crate uses only some of these.
#![allow(dead_code, clippy::panic)]

use std::path::PathBuf;

pub const PASSWORD: &str = "fixture-password";

pub fn dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../tests/fixtures/smime")
}

pub fn fixture(name: &str) -> Vec<u8> {
    let path = dir().join(name);
    std::fs::read(&path).unwrap_or_else(|e| panic!("reading {}: {e}", path.display()))
}

pub fn fixture_text(name: &str) -> String {
    String::from_utf8(fixture(name)).unwrap_or_else(|e| panic!("{name} isn't UTF-8: {e}"))
}

/// Every fixture with `extension`, sorted.
pub fn fixtures_with(extension: &str) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir())
        .unwrap_or_else(|e| panic!("listing fixtures: {e}"))
        .filter_map(|e| e.ok()?.file_name().into_string().ok())
        .filter(|n| n.ends_with(extension))
        .collect();
    names.sort();
    assert!(!names.is_empty(), "no *{extension} fixtures");
    names
}

/// A message fixture from `tests/fixtures/smime/messages/` (#667).
pub fn message(name: &str) -> Vec<u8> {
    fixture(&format!("messages/{name}"))
}

/// Decodes standard base64, skipping whitespace. Panics on anything else: fixtures only.
pub fn base64(text: &[u8]) -> Vec<u8> {
    const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = Vec::new();
    let mut acc = 0u32;
    let mut bits = 0;
    for &c in text {
        if c.is_ascii_whitespace() || c == b'=' {
            continue;
        }
        let v = ALPHABET
            .iter()
            .position(|&a| a == c)
            .unwrap_or_else(|| panic!("not base64: {c:#x}")) as u32;
        acc = (acc << 6) | v;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
    }
    out
}

fn find(haystack: &[u8], needle: &[u8], from: usize) -> usize {
    haystack[from..]
        .windows(needle.len())
        .position(|w| w == needle)
        .map(|p| p + from)
        .unwrap_or_else(|| panic!("{} not found", String::from_utf8_lossy(needle)))
}

/// The CMS of an `application/pkcs7-mime` message: its base64 body, decoded.
pub fn pkcs7_mime(eml: &[u8]) -> Vec<u8> {
    let body = find(eml, b"\r\n\r\n", 0) + 4;
    base64(&eml[body..])
}

/// The signed entity (exactly as sent) and the signature CMS of a `multipart/signed` message.
pub fn detached(eml: &[u8]) -> (Vec<u8>, Vec<u8>) {
    let start = find(eml, b"boundary=\"", 0) + 10;
    let end = find(eml, b"\"", start);
    let delimiter = [b"\r\n--", &eml[start..end]].concat();
    let first = find(eml, &delimiter, end) + delimiter.len() + 2;
    let second = find(eml, &delimiter, first);
    let content = eml[first..second].to_vec();
    let headers_end = find(eml, b"\r\n\r\n", second + delimiter.len()) + 4;
    let close = find(eml, &delimiter, headers_end);
    (content, base64(&eml[headers_end..close]))
}

/// A DER element: `tag`, a definite length, `content`.
pub fn tlv(tag: u8, content: &[u8]) -> Vec<u8> {
    let mut out = vec![tag];
    let len = content.len();
    if len < 0x80 {
        out.push(len as u8);
    } else {
        let bytes: Vec<u8> = len
            .to_be_bytes()
            .iter()
            .copied()
            .skip_while(|&b| b == 0)
            .collect();
        out.push(0x80 | bytes.len() as u8);
        out.extend_from_slice(&bytes);
    }
    out.extend_from_slice(content);
    out
}
