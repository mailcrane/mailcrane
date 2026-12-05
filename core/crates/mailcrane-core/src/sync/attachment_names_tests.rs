use super::*;

/// The name the full parse gives a downloaded message whose one attachment
/// has these `Content-Type` and `Content-Disposition` lines.
fn full_parse(content_type: &str, disposition: &str) -> Option<String> {
    let raw = format!(
        "MIME-Version: 1.0\r\nSubject: s\r\n\
         Content-Type: multipart/mixed; boundary=\"zz\"\r\n\r\n\
         --zz\r\nContent-Type: text/plain\r\n\r\nbody\r\n\
         --zz\r\nContent-Type: {content_type}\r\n\
         Content-Disposition: {disposition}\r\n\
         Content-Transfer-Encoding: base64\r\n\r\nAAAA\r\n--zz--\r\n"
    );
    let parsed = mailcrane_mime::parse_message(raw.as_bytes()).expect("parse");
    parsed
        .attachments
        .into_iter()
        .find(|a| a.mime_type != "text/plain")
        .and_then(|a| a.filename)
}

fn pieces(list: &[(&str, &str)]) -> Vec<(String, Vec<u8>)> {
    list.iter()
        .map(|(k, v)| ((*k).to_owned(), v.as_bytes().to_vec()))
        .collect()
}

fn raw(filename: &[(&str, &str)], name: &[(&str, &str)]) -> RawAttachmentName {
    RawAttachmentName {
        filename: pieces(filename),
        name: pieces(name),
    }
}

/// #1441: each case is the same part as the server's `BODYSTRUCTURE`
/// gives it (parameters as sent, quotes taken off) and as the message's
/// header has it; the header sync's name is the full parse's name.
#[test]
fn names_decode_as_the_full_parse_decodes_them() {
    let cases: &[(RawAttachmentName, &str, &str)] = &[
        (
            raw(&[("filename", "report.pdf")], &[]),
            "application/pdf",
            "attachment; filename=\"report.pdf\"",
        ),
        (
            raw(&[], &[("name", "=?UTF-8?B?UsOpc3Vtw6kucGRm?=")]),
            "application/pdf; name=\"=?UTF-8?B?UsOpc3Vtw6kucGRm?=\"",
            "attachment",
        ),
        (
            raw(&[("filename*", "UTF-8''R%C3%A9sum%C3%A9.pdf")], &[]),
            "application/pdf",
            "attachment; filename*=UTF-8''R%C3%A9sum%C3%A9.pdf",
        ),
        (
            raw(
                &[("filename*0", "quarterly-"), ("filename*1", "numbers.xlsx")],
                &[],
            ),
            "application/octet-stream",
            "attachment; filename*0=\"quarterly-\"; filename*1=\"numbers.xlsx\"",
        ),
        (
            raw(
                &[
                    ("filename*0*", "UTF-8''R%C3%A9"),
                    ("filename*1*", "sum%C3%A9.pdf"),
                ],
                &[],
            ),
            "application/pdf",
            "attachment; filename*0*=UTF-8''R%C3%A9; filename*1*=sum%C3%A9.pdf",
        ),
        (
            raw(&[("filename*", "iso-8859-1''caf%E9.txt")], &[]),
            "application/octet-stream",
            "attachment; filename*=iso-8859-1''caf%E9.txt",
        ),
        (
            raw(&[("filename", "disposition.pdf")], &[("name", "type.pdf")]),
            "application/pdf; name=\"type.pdf\"",
            "attachment; filename=\"disposition.pdf\"",
        ),
        (
            raw(&[("filename", "say \"hi\" \\ bye.txt")], &[]),
            "application/octet-stream",
            "attachment; filename=\"say \\\"hi\\\" \\\\ bye.txt\"",
        ),
        (
            raw(&[("filename", "invoice\u{202e}fdp.exe")], &[]),
            "application/octet-stream",
            "attachment; filename=\"invoice\u{202e}fdp.exe\"",
        ),
        (
            raw(&[("filename", "Grüße.txt")], &[]),
            "application/octet-stream",
            "attachment; filename=\"Grüße.txt\"",
        ),
    ];
    for (i, (r, content_type, disposition)) in cases.iter().enumerate() {
        let want = full_parse(content_type, disposition);
        assert!(want.is_some(), "case {i}: the full parse has a name");
        assert_eq!(
            decode_names(std::slice::from_ref(r)),
            Vec::from_iter(want),
            "case {i}"
        );
    }
}

/// A name that decodes to nothing or spaces is left out; the others keep
/// their order.
#[test]
fn blank_names_are_left_out() {
    let list = [
        raw(&[("filename", "b.txt")], &[]),
        raw(&[("filename", "   ")], &[]),
        raw(&[("filename", "")], &[]),
        raw(&[], &[("name", "a.txt")]),
    ];
    assert_eq!(decode_names(&list), ["b.txt", "a.txt"]);
}

/// A value can't end the header or add one: line breaks and NUL become
/// spaces, a key that isn't a token is left out.
#[test]
fn a_value_stays_inside_its_parameter() {
    let list = [
        raw(
            &[(
                "filename",
                "a\r\nContent-Type: text/html\r\n\r\n--=_b--.txt",
            )],
            &[],
        ),
        raw(
            &[("filename\r\nx", "evil.txt"), ("filename", "kept.txt")],
            &[],
        ),
        raw(&[("filename*", "UTF-8''a\"b; c=d")], &[]),
    ];
    let names = decode_names(&list);
    assert_eq!(names.len(), 3, "{names:?}");
    assert!(names[0].starts_with("a  Content-Type"), "{:?}", names[0]);
    assert!(!names[0].contains(['\r', '\n']));
    assert_eq!(names[1], "kept.txt");
}

/// #1654 review: an extended value a server passes on with bytes a token
/// can't hold (a space, parentheses) is still read as RFC 2231 encoded,
/// not taken literally with its charset prefix.
#[test]
fn a_lenient_extended_value_is_still_decoded() {
    let list = [
        raw(&[("filename*", "utf-8''R%C3%A9sum%C3%A9 (1).pdf")], &[]),
        raw(&[("filename*", "UTF-8''a\"b; c=d")], &[]),
    ];
    assert_eq!(decode_names(&list), ["Résumé (1).pdf", "a\"b; c=d"]);
}
