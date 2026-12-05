//! #1469: a message whose header lines end in a bare LF parses as its CRLF
//! twin does (`tests/fixtures/mime/bare-lf-headers.eml`).

use mailcrane_mime::parse_message;

type R = Result<(), Box<dyn std::error::Error>>;

#[test]
fn bare_lf_headers_parse() -> R {
    let path = format!(
        "{}/../../../tests/fixtures/mime/bare-lf-headers.eml",
        env!("CARGO_MANIFEST_DIR")
    );
    let bytes = std::fs::read(&path)?;
    assert!(
        !bytes.contains(&b'\r'),
        "the fixture must keep its bare LFs"
    );
    let m = parse_message(&bytes)?;
    assert_eq!(m.from.len(), 1);
    assert_eq!(m.from[0].name.as_deref(), Some("Alice Example"));
    assert_eq!(m.from[0].email, "alice@example.net");
    assert_eq!(m.subject.as_deref(), Some("LF test"));
    assert_eq!(m.text_plain.as_deref().map(str::trim), Some("plain hello"));
    Ok(())
}
