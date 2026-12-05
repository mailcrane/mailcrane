//! The attachment file names `BODYSTRUCTURE` gives (#1441), decoded the way
//! the full parse decodes a downloaded message's: each part's parameters are
//! put back into a one-part message and run through the MIME parser, so the
//! RFC 2231 pieces, charsets and RFC 2047 encoded words come out the same.
//! Never logs a name.

use mailcrane_imap::RawAttachmentName;

/// The decoded names, in part order, leaving out any that decode to
/// nothing or only spaces.
pub(crate) fn decode_names(raw: &[RawAttachmentName]) -> Vec<String> {
    raw.iter().filter_map(decode).collect()
}

/// One part's name: `filename` from the disposition before `name` from the
/// content type, as the full parse picks it.
fn decode(raw: &RawAttachmentName) -> Option<String> {
    let mut msg = b"MIME-Version: 1.0\r\n\
        Content-Type: multipart/mixed; boundary=\"=_b\"\r\n\r\n\
        --=_b\r\nContent-Type: application/octet-stream"
        .to_vec();
    params(&mut msg, &raw.name);
    msg.extend_from_slice(b"\r\nContent-Disposition: attachment");
    params(&mut msg, &raw.filename);
    msg.extend_from_slice(b"\r\n\r\nx\r\n--=_b--\r\n");
    let name = mailcrane_mime::parse_message(&msg)
        .ok()?
        .attachments
        .into_iter()
        .next()?
        .filename?;
    (!name.trim_matches(' ').is_empty()).then_some(name)
}

/// Bytes RFC 2045 §5.1 keeps out of a token (`tspecials`).
const TSPECIALS: &[u8] = b"()<>@,;:\\\"/[]?=";

/// Appends `; key=value` for each parameter, each on its own folded line.
/// A key the parser gave can't hold anything but a token, but one that
/// does is left out, so no value can end the header or start another.
fn params(out: &mut Vec<u8>, list: &[(String, Vec<u8>)]) {
    for (key, value) in list {
        let token = |b: &u8| b.is_ascii_graphic() && !TSPECIALS.contains(b);
        if key.is_empty() || !key.bytes().all(|b| token(&b)) {
            continue;
        }
        out.extend_from_slice(b";\r\n ");
        out.extend_from_slice(key.as_bytes());
        out.push(b'=');
        let value: Vec<u8> = value
            .iter()
            .map(|&b| {
                if matches!(b, b'\r' | b'\n' | 0) {
                    b' '
                } else {
                    b
                }
            })
            .collect();
        // An extended value (RFC 2231 §4: `charset'lang'%XX…`) is never
        // quoted. A byte a token can't hold, which a lenient server can
        // pass on as it got it, is percent-encoded so the value stays one.
        if key.ends_with('*') && !value.is_empty() {
            for b in value {
                if token(&b) {
                    out.push(b);
                } else {
                    out.extend_from_slice(format!("%{b:02X}").as_bytes());
                }
            }
        } else {
            out.push(b'"');
            for b in value {
                if matches!(b, b'"' | b'\\') {
                    out.push(b'\\');
                }
                out.push(b);
            }
            out.push(b'"');
        }
    }
}

#[cfg(test)]
#[path = "attachment_names_tests.rs"]
mod tests;
