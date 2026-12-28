use super::*;
use proptest::prelude::*;

fn parse(input: &[u8]) -> Response {
    let (response, used) = parse_response(input).expect("parses");
    assert_eq!(used, input.len());
    response
}

#[test]
fn tagged_ok_with_capability_code() {
    let r = parse(b"a1 OK [CAPABILITY IMAP4rev2 SPECIAL-USE] LOGIN completed\r\n");
    assert_eq!(
        r,
        Response::Tagged {
            tag: "a1".into(),
            status: StatusKind::Ok,
            text: RespText {
                code: Some(Code::Capability(vec![
                    "IMAP4rev2".into(),
                    "SPECIAL-USE".into()
                ])),
                text: "LOGIN completed".into(),
            },
        }
    );
}

#[test]
fn tagged_without_text_is_accepted() {
    let r = parse(b"a2 no\r\n");
    assert!(matches!(
        r,
        Response::Tagged {
            status: StatusKind::No,
            ..
        }
    ));
}

#[test]
fn untagged_capability_and_greeting() {
    assert_eq!(
        parse(b"* CAPABILITY IMAP4rev2 STARTTLS LOGINDISABLED\r\n"),
        Response::Untagged(Untagged::Capability(vec![
            "IMAP4rev2".into(),
            "STARTTLS".into(),
            "LOGINDISABLED".into()
        ]))
    );
    let r = parse(b"* OK [ALERT] hello\r\n");
    assert_eq!(
        r,
        Response::Untagged(Untagged::Condition {
            condition: Condition::Ok,
            text: RespText {
                code: Some(Code::Other {
                    name: "ALERT".into(),
                    args: None
                }),
                text: "hello".into()
            }
        })
    );
    assert!(matches!(
        parse(b"* BYE shutting down\r\n"),
        Response::Untagged(Untagged::Condition {
            condition: Condition::Bye,
            ..
        })
    ));
}

#[test]
fn list_forms() {
    assert_eq!(
        parse(b"* LIST (\\HasNoChildren \\Sent) \"/\" Sent\r\n"),
        Response::Untagged(Untagged::List(ListItem {
            attributes: vec!["\\HasNoChildren".into(), "\\Sent".into()],
            delimiter: Some('/'),
            name: b"Sent".to_vec(),
        }))
    );
    assert_eq!(
        parse(b"* LIST () NIL \"a \\\"b\\\"\"\r\n"),
        Response::Untagged(Untagged::List(ListItem {
            attributes: vec![],
            delimiter: None,
            name: b"a \"b\"".to_vec(),
        }))
    );
    assert_eq!(
        parse(b"* LIST (\\Noselect) \"\\\\\" {5}\r\nfo\r\no\r\n"),
        Response::Untagged(Untagged::List(ListItem {
            attributes: vec!["\\Noselect".into()],
            delimiter: Some('\\'),
            name: b"fo\r\no".to_vec(),
        }))
    );
    // RFC 5258 extended data is skipped.
    assert!(matches!(
        parse(b"* LIST () \".\" INBOX (\"CHILDINFO\" (\"SUBSCRIBED\"))\r\n"),
        Response::Untagged(Untagged::List(_))
    ));
}

#[test]
fn unknown_responses_are_framed_over_literals() {
    let input = b"* 1 FETCH (BODY[] {6}\r\nab\r\ncd)\r\n* 2 EXISTS\r\n";
    let (r, used) = parse_response(input).expect("parses");
    let Response::Untagged(Untagged::Fetch(data)) = r else {
        panic!("expected a FETCH response");
    };
    assert_eq!(data.body.as_deref(), Some(&b"ab\r\ncd"[..]));
    assert_eq!(&input[used..], b"* 2 EXISTS\r\n");
    assert_eq!(
        parse(b"* 2 EXISTS\r\n"),
        Response::Untagged(Untagged::Exists(2))
    );
    assert_eq!(
        parse(b"* 3 EXPUNGE\r\n"),
        Response::Untagged(Untagged::Expunge(3))
    );
    // RFC 9051 §7.5.1: zero is not a sequence number.
    assert_eq!(
        parse(b"* 0 EXPUNGE\r\n"),
        Response::Untagged(Untagged::Other {
            name: "EXPUNGE".into()
        })
    );
    assert_eq!(
        parse(b"* 1 RECENT\r\n"),
        Response::Untagged(Untagged::Other {
            name: "RECENT".into()
        })
    );
}

const ENV: &str = "ENVELOPE (\"Wed, 24 Nov 2026 10:46:51 +0000\" \"Hi\" ((\"A\" NIL \"a\" \"example.org\")) NIL NIL ((NIL NIL \"b\" \"example.net\")) NIL NIL NIL \"<1@example.org>\")";

fn fetch(input: &str) -> Untagged {
    match parse(input.as_bytes()) {
        Response::Untagged(u) => u,
        other => panic!("not untagged: {other:?}"),
    }
}

#[test]
fn fetch_headers_are_read() {
    let line = format!(
        "* 3 FETCH (UID 7 FLAGS (\\Seen $x) INTERNALDATE \"24-Nov-2026 10:46:51 +0000\" RFC822.SIZE 99 {ENV} BODYSTRUCTURE ((\"TEXT\" \"PLAIN\" NIL NIL NIL \"7BIT\" 1 1)(\"APPLICATION\" \"PDF\" NIL NIL NIL \"BASE64\" 4 NIL (\"ATTACHMENT\" (\"FILENAME\" \"a.pdf\")) NIL) \"MIXED\") BODY[HEADER.FIELDS (REFERENCES)] {{4}}\r\nX: y)\r\n"
    );
    let Untagged::Fetch(d) = fetch(&line) else {
        panic!("expected FETCH");
    };
    assert_eq!((d.seq, d.uid, d.size), (3, Some(7), Some(99)));
    assert_eq!(d.flags, Some(vec!["\\Seen".to_string(), "$x".to_string()]));
    assert_eq!(d.has_attachment, Some(true));
    assert_eq!(d.header_fields.as_deref(), Some(&b"X: y"[..]));
    let env = d.envelope.expect("envelope");
    assert_eq!(env.subject.as_deref(), Some(&b"Hi"[..]));
    assert_eq!(env.from.len(), 1);
    assert_eq!(env.to.first().and_then(|a| a.name.clone()), None);
    assert_eq!(env.message_id.as_deref(), Some(&b"<1@example.org>"[..]));
    let names = d.attachment_names.expect("names");
    assert_eq!(names.len(), 1);
    assert_eq!(
        names[0].filename,
        [("filename".to_string(), b"a.pdf".to_vec())]
    );
    assert!(names[0].name.is_empty());
}

fn names_of(structure: &str) -> Vec<RawAttachmentName> {
    let line = format!("* 1 FETCH (UID 7 BODYSTRUCTURE {structure})\r\n");
    let Untagged::Fetch(d) = fetch(&line) else {
        panic!("expected FETCH: {structure}");
    };
    d.attachment_names.expect("names")
}

fn piece(k: &str, v: &str) -> (String, Vec<u8>) {
    (k.to_owned(), v.as_bytes().to_vec())
}

/// #1441: the parameters that carry each attachment's file name, as sent,
/// from parts the full parse files as attachments.
#[test]
fn structure_attachment_names_are_collected() {
    let s = "((\"TEXT\" \"PLAIN\" (\"CHARSET\" \"utf-8\" \"NAME\" \"body.txt\") NIL NIL \"7BIT\" 1 1 NIL NIL NIL NIL)\
        ((\"TEXT\" \"HTML\" NIL NIL NIL \"7BIT\" 1 1)\
         (\"IMAGE\" \"PNG\" (\"NAME\" \"logo.png\") \"<logo@x>\" NIL \"BASE64\" 4 NIL (\"INLINE\" (\"FILENAME\" \"logo.png\")) NIL) \"RELATED\")\
        (\"APPLICATION\" \"PDF\" (\"NAME\" \"type.pdf\") NIL NIL \"BASE64\" 4 NIL (\"ATTACHMENT\" (\"FILENAME*0*\" \"UTF-8''R%C3%A9\" \"Filename*1*\" \"sum%C3%A9.pdf\" \"SIZE\" \"4\")) NIL)\
        (\"APPLICATION\" \"OCTET-STREAM\" (\"name\" \"=?UTF-8?Q?a?=\") NIL NIL \"BASE64\" 4)\
        (\"IMAGE\" \"JPEG\" (\"NAME\" \"cid.jpg\") \"<c@x>\" NIL \"BASE64\" 4)\
        (\"TEXT\" \"CSV\" (\"NAME\" \"no-disposition.csv\") NIL NIL \"7BIT\" 1 1)\
        (\"IMAGE\" \"GIF\" (\"NAME\" \"shown.gif\") NIL NIL \"BASE64\" 4)\
        (\"VIDEO\" \"MP4\" (\"NAME\" \"shown.mp4\") NIL NIL \"BASE64\" 4 NIL NIL NIL)\
        (\"APPLICATION\" \"ZIP\" NIL NIL NIL \"BASE64\" 4 NIL (\"ATTACHMENT\" NIL) NIL)\
        (\"APPLICATION\" \"X-ODD\" (\"NAMES\" \"not-a-name\") NIL NIL \"BASE64\" 4 NIL (\"X-UNKNOWN\" (\"FILENAME\" \"odd.bin\")) NIL)\
        (\"MESSAGE\" \"RFC822\" NIL NIL NIL \"7BIT\" 9 (NIL NIL NIL NIL NIL NIL NIL NIL NIL NIL) (\"APPLICATION\" \"PDF\" NIL NIL NIL \"BASE64\" 4 NIL (\"ATTACHMENT\" (\"FILENAME\" \"inner.pdf\")) NIL) 1 NIL (\"ATTACHMENT\" (\"FILENAME\" \"fwd.eml\")) NIL) \
        \"MIXED\")";
    let names = names_of(s);
    assert_eq!(
        names,
        [
            RawAttachmentName {
                filename: vec![
                    piece("filename*0*", "UTF-8''R%C3%A9"),
                    piece("filename*1*", "sum%C3%A9.pdf"),
                ],
                name: vec![piece("name", "type.pdf")],
            },
            RawAttachmentName {
                filename: Vec::new(),
                name: vec![piece("name", "=?UTF-8?Q?a?=")],
            },
            RawAttachmentName {
                filename: Vec::new(),
                name: vec![piece("name", "no-disposition.csv")],
            },
            RawAttachmentName {
                filename: vec![piece("filename", "odd.bin")],
                name: Vec::new(),
            },
            RawAttachmentName {
                filename: vec![piece("filename", "fwd.eml")],
                name: Vec::new(),
            },
        ],
        "not a body, not an inline part, not media with no disposition, \
         not inside an attached message; text other than plain or html is a file"
    );
    assert!(names_of("(\"TEXT\" \"PLAIN\" NIL NIL NIL \"7BIT\" 1 1)").is_empty());
}

/// The file names of `structure` as plain text: `filename`, else `name`.
fn plain_names(structure: &str) -> Vec<String> {
    names_of(structure)
        .into_iter()
        .map(|n| {
            let pick = if n.filename.is_empty() {
                n.name
            } else {
                n.filename
            };
            pick.into_iter()
                .map(|(_, v)| String::from_utf8_lossy(&v).into_owned())
                .collect()
        })
        .collect()
}

/// #1441 review: a part with no disposition is filed as the full parse
/// (mail-parser 1.0.2's classifier) files it. Named text after a
/// container's first part is a file, unnamed text is a body; a Content-ID
/// makes nothing inline outside `multipart/related`, where every part but
/// the first is shown in place; media in an `alternative` is a file.
#[test]
fn structure_names_follow_the_full_parse_without_a_disposition() {
    let s = "((\"TEXT\" \"PLAIN\" (\"NAME\" \"first.txt\") NIL NIL \"7BIT\" 1 1)\
        (\"TEXT\" \"PLAIN\" (\"NAME\" \"later.txt\") NIL NIL \"7BIT\" 1 1)\
        (\"TEXT\" \"PLAIN\" NIL NIL NIL \"7BIT\" 1 1)\
        (\"TEXT\" \"HTML\" (\"NAME\" \"page.html\") NIL NIL \"7BIT\" 1 1)\
        (\"APPLICATION\" \"PDF\" (\"NAME\" \"cid.pdf\") \"<p@x>\" NIL \"BASE64\" 4)\
        ((\"TEXT\" \"HTML\" (\"NAME\" \"root.html\") NIL NIL \"7BIT\" 1 1)\
         (\"TEXT\" \"PLAIN\" (\"NAME\" \"related.txt\") NIL NIL \"7BIT\" 1 1)\
         (\"APPLICATION\" \"PDF\" (\"NAME\" \"related.pdf\") \"<r@x>\" NIL \"BASE64\" 4)\
         (\"APPLICATION\" \"PDF\" (\"NAME\" \"filed.pdf\") NIL NIL \"BASE64\" 4 NIL (\"ATTACHMENT\" NIL)) \"RELATED\")\
        ((\"TEXT\" \"PLAIN\" NIL NIL NIL \"7BIT\" 1 1)\
         (\"IMAGE\" \"PNG\" (\"NAME\" \"alt.png\") NIL NIL \"BASE64\" 4) \"ALTERNATIVE\") \
        \"MIXED\")";
    assert_eq!(
        plain_names(s),
        ["later.txt", "page.html", "cid.pdf", "filed.pdf", "alt.png"]
    );
    // A one-part message's named text is its body; other text is a file.
    assert!(
        plain_names("(\"TEXT\" \"PLAIN\" (\"NAME\" \"a.txt\") NIL NIL \"7BIT\" 1 1)").is_empty()
    );
    assert_eq!(
        plain_names("(\"TEXT\" \"CSV\" (\"NAME\" \"a.csv\") NIL NIL \"7BIT\" 1 1)"),
        ["a.csv"]
    );
}

/// #1441 review: the disposition is read at its RFC 9051 §9 place. With
/// `body-fld-dsp` NIL, a later `body-extension` shaped like one is not it.
#[test]
fn structure_disposition_is_read_at_its_place() {
    let s = "((\"TEXT\" \"PLAIN\" (\"NAME\" \"x.txt\") NIL NIL \"7BIT\" 1 1 NIL NIL NIL NIL (\"ATTACHMENT\" (\"FILENAME\" \"fake.txt\")))\
        (\"APPLICATION\" \"PDF\" (\"NAME\" \"ext.pdf\") NIL NIL \"BASE64\" 4 NIL NIL NIL NIL (\"INLINE\" NIL))\
        (\"APPLICATION\" \"PDF\" (\"NAME\" \"shown.pdf\") NIL NIL \"BASE64\" 4 NIL (\"INLINE\" NIL) NIL NIL (\"ATTACHMENT\" NIL))\
        (\"MESSAGE\" \"RFC822\" (\"NAME\" \"fwd.eml\") NIL NIL \"7BIT\" 9 (NIL NIL NIL NIL NIL NIL NIL NIL NIL NIL) (\"TEXT\" \"PLAIN\" NIL NIL NIL \"7BIT\" 1 1) 1 NIL (\"INLINE\" NIL)) \
        \"MIXED\")";
    assert_eq!(plain_names(s), ["ext.pdf"]);
}

/// #1441: at most 100 names, and a name longer than 1,024 bytes as sent is
/// left out, not cut, so a cut encoded word never reaches the decoder.
#[test]
fn structure_attachment_names_are_capped() {
    let part = |i: usize| {
        format!("(\"APPLICATION\" \"PDF\" NIL NIL NIL \"BASE64\" 4 NIL (\"ATTACHMENT\" (\"FILENAME\" \"f{i}.pdf\")) NIL)")
    };
    let many: String = (0..150).map(part).collect();
    let names = names_of(&format!("({many} \"MIXED\")"));
    assert_eq!(names.len(), MAX_ATTACHMENT_NAMES);
    assert_eq!(names[99].filename, [piece("filename", "f99.pdf")]);

    let fits = "a".repeat(MAX_ATTACHMENT_NAME_BYTES - 4);
    let over = "b".repeat(MAX_ATTACHMENT_NAME_BYTES - 3);
    let s = format!(
        "((\"APPLICATION\" \"PDF\" NIL NIL NIL \"BASE64\" 4 NIL (\"ATTACHMENT\" (\"FILENAME\" \"{fits}.pdf\")) NIL)\
         (\"APPLICATION\" \"PDF\" (\"NAME\" \"short.pdf\") NIL NIL \"BASE64\" 4 NIL (\"ATTACHMENT\" (\"FILENAME*0\" \"{over}\" \"FILENAME*1\" \".pdf\")) NIL)\
         (\"APPLICATION\" \"PDF\" NIL NIL NIL \"BASE64\" 4 NIL (\"ATTACHMENT\" (\"FILENAME\" \"{over}x.pdf\")) NIL) \"MIXED\")"
    );
    let names = names_of(&s);
    // The second's filename, the name the full parse picks, is too long, so
    // the part is left out rather than indexed by its other name.
    assert_eq!(names.len(), 1, "only the first fits");
    assert_eq!(names[0].filename[0].1.len(), MAX_ATTACHMENT_NAME_BYTES);
}

/// #1884: a part's name keeps at most `MAX_ATTACHMENT_NAME_PARAMS`
/// parameters. Empty values add no bytes, so thousands of `filename ""` used
/// to pass the byte cap; a part with more is left out, not cut, like a name
/// over the byte cap (a cut RFC 2231 list can't be decoded).
#[test]
fn structure_names_cap_their_parameters() {
    let part = |params: &str| {
        format!("(\"APPLICATION\" \"OCTET-STREAM\" NIL NIL NIL \"BASE64\" 1 NIL (\"ATTACHMENT\" ({})) NIL)", params.trim_end())
    };
    let pieces = |n: usize, value: &str| -> String {
        (0..n)
            .map(|i| format!("\"FILENAME*{i}\" \"{value}\" "))
            .collect()
    };
    let empties = "\"FILENAME\" \"\" ".repeat(4000);
    let s = format!(
        "({}{}{} \"MIXED\")",
        part(&empties),
        part(&pieces(MAX_ATTACHMENT_NAME_PARAMS, "a")),
        part(&pieces(MAX_ATTACHMENT_NAME_PARAMS + 1, "b")),
    );
    let names = names_of(&s);
    assert_eq!(names.len(), 1, "only the part at the cap is kept");
    assert_eq!(names[0].filename.len(), MAX_ATTACHMENT_NAME_PARAMS);
    assert!(names[0].filename.iter().all(|(_, v)| v == b"a"));
}

/// #1884: a message keeps at most `MAX_ATTACHMENT_PARAMS` name parameters in
/// all, so many parts each just under the per-name cap stay bounded too.
#[test]
fn structure_names_cap_their_parameters_per_message() {
    let part = (0..MAX_ATTACHMENT_NAME_PARAMS)
        .map(|i| format!("\"FILENAME*{i}\" \"\" "))
        .collect::<String>();
    let part = format!(
        "(\"APPLICATION\" \"OCTET-STREAM\" NIL NIL NIL \"BASE64\" 1 NIL (\"ATTACHMENT\" ({})) NIL)",
        part.trim_end()
    );
    let names = names_of(&format!("({} \"MIXED\")", part.repeat(40)));
    let kept: usize = names.iter().map(|n| n.filename.len() + n.name.len()).sum();
    assert!(kept <= MAX_ATTACHMENT_PARAMS, "{kept} kept");
    assert_eq!(
        names.len(),
        MAX_ATTACHMENT_PARAMS / MAX_ATTACHMENT_NAME_PARAMS
    );
}

/// #1884 review: when the message's budget can't take a part's `name`
/// fallback as well, its `filename`, the name the full parse uses, is still
/// kept.
#[test]
fn structure_names_over_the_budget_keep_the_filename() {
    let params = |key: &str| {
        (0..MAX_ATTACHMENT_NAME_PARAMS)
            .map(|i| format!("\"{key}*{i}\" \"\""))
            .collect::<Vec<_>>()
            .join(" ")
    };
    let full = format!(
        "(\"APPLICATION\" \"OCTET-STREAM\" NIL NIL NIL \"BASE64\" 1 NIL (\"ATTACHMENT\" ({})) NIL)",
        params("FILENAME")
    );
    let parts = MAX_ATTACHMENT_PARAMS / MAX_ATTACHMENT_NAME_PARAMS - 1;
    let last = format!(
        "(\"APPLICATION\" \"PDF\" ({}) NIL NIL \"BASE64\" 1 NIL (\"ATTACHMENT\" (\"FILENAME\" \"r.pdf\")) NIL)",
        params("NAME")
    );
    let names = names_of(&format!("({}{last} \"MIXED\")", full.repeat(parts)));
    assert_eq!(names.len(), parts + 1);
    let kept = names.last().expect("the last part");
    assert_eq!(
        kept.filename,
        vec![("filename".to_owned(), b"r.pdf".to_vec())]
    );
    assert!(kept.name.is_empty(), "the fallback is dropped");
}

/// #1884: keys are bounded too, so one long `filename*…` key with an empty
/// value is left out like an over-long name, and one at the cap is kept.
#[test]
fn structure_names_count_key_bytes() {
    let key = format!("FILENAME*{}", "1".repeat(2_000));
    let s = format!(
        "(\"APPLICATION\" \"OCTET-STREAM\" NIL NIL NIL \"BASE64\" 1 NIL (\"ATTACHMENT\" (\"{key}\" \"\")) NIL)"
    );
    assert!(names_of(&s).is_empty());

    let key = format!("FILENAME*{}", "1".repeat(MAX_ATTACHMENT_KEY_BYTES - 9));
    let s = format!(
        "(\"APPLICATION\" \"OCTET-STREAM\" NIL NIL NIL \"BASE64\" 1 NIL (\"ATTACHMENT\" (\"{key}\" \"a\")) NIL)"
    );
    assert_eq!(names_of(&s).len(), 1);
}

/// #1884: a real RFC 2231 §3 name split into 10 continuations is kept whole.
#[test]
fn structure_names_keep_ten_continuations() {
    let mut params = vec!["\"FILENAME*0*\" \"utf-8''na%C3%AFve%20\"".to_owned()];
    params.extend((1..10).map(|i| format!("\"FILENAME*{i}\" \"part{i} \"")));
    let s = format!(
        "(\"APPLICATION\" \"PDF\" NIL NIL NIL \"BASE64\" 1 NIL (\"ATTACHMENT\" ({})) NIL)",
        params.join(" ")
    );
    let names = names_of(&s);
    assert_eq!(names.len(), 1);
    assert_eq!(names[0].filename.len(), 10);
    assert_eq!(
        names[0].filename[9],
        ("filename*9".to_owned(), b"part9 ".to_vec())
    );
}

/// #1884: a multipart's thousands of empty `protocol` parameters parse, and
/// a real `protocol` after them is still found, so the signature stays out.
#[test]
fn structure_protocol_after_empty_ones_is_found() {
    let decoys = "\"PROTOCOL\" \"\" ".repeat(4_000);
    let s = format!(
        "(((\"TEXT\" \"PLAIN\" NIL NIL NIL \"7BIT\" 1 1)\
         (\"APPLICATION\" \"PDF\" NIL NIL NIL \"BASE64\" 4 NIL (\"ATTACHMENT\" (\"FILENAME\" \"signed.pdf\")) NIL) \"MIXED\")\
         (\"APPLICATION\" \"PGP-SIGNATURE\" (\"NAME\" \"signature.asc\") NIL NIL \"7BIT\" 1 NIL (\"ATTACHMENT\" (\"FILENAME\" \"signature.asc\")) NIL) \
         \"SIGNED\" ({decoys}\"PROTOCOL\" \"application/pgp-signature\"))"
    );
    assert_eq!(plain_names(&s), ["signed.pdf"]);
}

/// #1654 review: PGP/MIME protocol parts aren't indexed, as the full parse
/// drops them (#1427): the signature of a `multipart/signed`, the control
/// and encrypted parts of a `multipart/encrypted`. Without the protocol
/// parameter they are ordinary files.
#[test]
fn structure_names_leave_out_pgp_protocol_parts() {
    let signed = "((\"TEXT\" \"PLAIN\" NIL NIL NIL \"7BIT\" 1 1)\
        (\"APPLICATION\" \"PDF\" NIL NIL NIL \"BASE64\" 4 NIL (\"ATTACHMENT\" (\"FILENAME\" \"signed.pdf\")) NIL)\
        \"MIXED\")";
    let s = format!(
        "({signed}(\"APPLICATION\" \"PGP-SIGNATURE\" (\"NAME\" \"signature.asc\") NIL NIL \"7BIT\" 1 NIL (\"ATTACHMENT\" (\"FILENAME\" \"signature.asc\")) NIL) \
         \"SIGNED\" (\"MICALG\" \"pgp-sha256\" \"PROTOCOL\" \"application/pgp-signature\"))"
    );
    assert_eq!(plain_names(&s), ["signed.pdf"]);
    let s = s.replace("\"PROTOCOL\" \"application/pgp-signature\"", "\"X\" \"y\"");
    assert_eq!(plain_names(&s), ["signed.pdf", "signature.asc"]);

    let encrypted = "((\"APPLICATION\" \"PGP-ENCRYPTED\" (\"NAME\" \"control\") NIL NIL \"7BIT\" 1 NIL (\"ATTACHMENT\" NIL) NIL)\
        (\"APPLICATION\" \"OCTET-STREAM\" (\"NAME\" \"encrypted.asc\") NIL NIL \"7BIT\" 1 NIL (\"ATTACHMENT\" (\"FILENAME\" \"encrypted.asc\")) NIL)\
        (\"APPLICATION\" \"PDF\" NIL NIL NIL \"BASE64\" 4 NIL (\"ATTACHMENT\" (\"FILENAME\" \"third.pdf\")) NIL)\
        \"ENCRYPTED\" (\"PROTOCOL\" \"Application/PGP-Encrypted\"))";
    assert_eq!(plain_names(encrypted), ["third.pdf"]);
}

/// #667 review: an S/MIME `multipart/signed`'s `smime.p7s` (RFC 8551 §3.5.3,
/// or the `x-` forms) is a protocol part, as the full parse has it: no name
/// and no paperclip before the body is downloaded, so neither goes when it
/// is. Without the protocol parameter it's an ordinary file.
#[test]
fn structure_leaves_out_the_smime_signature() {
    let signed = |protocol: &str, subtype: &str| {
        format!(
            "((\"TEXT\" \"PLAIN\" NIL NIL NIL \"7BIT\" 1 1)\
             (\"APPLICATION\" \"{subtype}\" (\"NAME\" \"smime.p7s\") NIL NIL \"BASE64\" 1 NIL (\"ATTACHMENT\" (\"FILENAME\" \"smime.p7s\")) NIL) \
             \"SIGNED\" (\"PROTOCOL\" \"{protocol}\" \"MICALG\" \"sha-256\" \"BOUNDARY\" \"b\"))"
        )
    };
    let paperclip = |structure: &str| {
        let line = format!("* 1 FETCH (UID 7 BODYSTRUCTURE {structure})\r\n");
        let Untagged::Fetch(d) = fetch(&line) else {
            panic!("expected FETCH: {structure}");
        };
        d.has_attachment
    };
    for (protocol, subtype) in [
        ("application/pkcs7-signature", "PKCS7-SIGNATURE"),
        ("application/x-pkcs7-signature", "X-PKCS7-SIGNATURE"),
        ("Application/PKCS7-Signature", "x-pkcs7-signature"),
    ] {
        let s = signed(protocol, subtype);
        assert!(plain_names(&s).is_empty(), "{protocol} {subtype}");
        assert_eq!(paperclip(&s), Some(false), "{protocol} {subtype}");
    }
    let plain = signed("x/y", "PKCS7-SIGNATURE");
    assert_eq!(plain_names(&plain), ["smime.p7s"]);
    assert_eq!(paperclip(&plain), Some(true));
    // A signed message's own attached file keeps both.
    let with_file = "(((\"TEXT\" \"PLAIN\" NIL NIL NIL \"7BIT\" 1 1)\
         (\"APPLICATION\" \"PDF\" NIL NIL NIL \"BASE64\" 4 NIL (\"ATTACHMENT\" (\"FILENAME\" \"signed.pdf\")) NIL) \"MIXED\")\
         (\"APPLICATION\" \"PKCS7-SIGNATURE\" (\"NAME\" \"smime.p7s\") NIL NIL \"BASE64\" 1 NIL (\"ATTACHMENT\" (\"FILENAME\" \"smime.p7s\")) NIL) \
         \"SIGNED\" (\"PROTOCOL\" \"application/pkcs7-signature\"))";
    assert_eq!(plain_names(with_file), ["signed.pdf"]);
    assert_eq!(paperclip(with_file), Some(true));
}

/// #2443: a message that is one `smime.p7m` (enveloped, authEnveloped or
/// signed data, or no `smime-type`), at the top or as the only part of a
/// `multipart/mixed`, is a protocol part as the full parse has it: no name
/// and no paperclip. One beside the text, a `certs-only` or `compressed-data`
/// one, one with a name of its own, or one deeper in, is a file.
#[test]
fn structure_leaves_out_a_whole_message_smime_p7m() {
    let p7m = |subtype: &str, smime_type: &str| {
        format!(
            "(\"APPLICATION\" \"{subtype}\" (\"SMIME-TYPE\" \"{smime_type}\" \"NAME\" \"smime.p7m\") NIL NIL \"BASE64\" 1 NIL (\"ATTACHMENT\" (\"FILENAME\" \"smime.p7m\")) NIL)"
        )
    };
    let paperclip = |structure: &str| {
        let line = format!("* 1 FETCH (UID 7 BODYSTRUCTURE {structure})\r\n");
        let Untagged::Fetch(d) = fetch(&line) else {
            panic!("expected FETCH: {structure}");
        };
        d.has_attachment
    };
    for (subtype, smime_type) in [
        ("PKCS7-MIME", "enveloped-data"),
        ("PKCS7-MIME", "authEnveloped-data"),
        ("PKCS7-MIME", "signed-data"),
        ("x-pkcs7-mime", " Enveloped-Data "),
        ("PKCS7-MIME", ""),
    ] {
        let root = p7m(subtype, smime_type);
        assert!(plain_names(&root).is_empty(), "{subtype} {smime_type}");
        assert_eq!(paperclip(&root), Some(false), "{subtype} {smime_type}");
        let wrapped = format!("({root} \"MIXED\" (\"BOUNDARY\" \"b\"))");
        assert!(plain_names(&wrapped).is_empty(), "{subtype} {smime_type}");
        assert_eq!(paperclip(&wrapped), Some(false), "{subtype} {smime_type}");
    }
    let untyped =
        "(\"APPLICATION\" \"PKCS7-MIME\" NIL NIL NIL \"BASE64\" 1 NIL (\"ATTACHMENT\" NIL) NIL)";
    assert_eq!(paperclip(untyped), Some(false));
    let certs = p7m("PKCS7-MIME", "certs-only");
    assert_eq!(plain_names(&certs), ["smime.p7m"]);
    assert_eq!(paperclip(&certs), Some(true));
    let beside = format!(
        "((\"TEXT\" \"PLAIN\" NIL NIL NIL \"7BIT\" 1 1){} \"MIXED\")",
        p7m("PKCS7-MIME", "enveloped-data")
    );
    assert_eq!(plain_names(&beside), ["smime.p7m"]);
    assert_eq!(paperclip(&beside), Some(true));
    let deeper = format!(
        "(({} \"MIXED\") \"MIXED\")",
        p7m("PKCS7-MIME", "enveloped-data")
    );
    assert_eq!(plain_names(&deeper), ["smime.p7m"]);
    assert_eq!(paperclip(&deeper), Some(true));
    // A `compressed-data` one, which the reader can't open, is a file to save.
    let compressed = p7m("PKCS7-MIME", "compressed-data");
    assert_eq!(plain_names(&compressed), ["smime.p7m"]);
    assert_eq!(paperclip(&compressed), Some(true));
    // So is a lone p7m the sender named, such as a CAdES `contract.pdf.p7m`
    // (#2443 review), named by its disposition or only by its type's `name`;
    // the message's own one in any case still goes.
    let contract = "(\"APPLICATION\" \"PKCS7-MIME\" (\"SMIME-TYPE\" \"signed-data\" \"NAME\" \"contract.pdf.p7m\") NIL NIL \"BASE64\" 1 NIL (\"ATTACHMENT\" (\"FILENAME\" \"contract.pdf.p7m\")) NIL)";
    let by_type = "(\"APPLICATION\" \"PKCS7-MIME\" (\"NAME\" \"contract.pdf.p7m\") NIL NIL \"BASE64\" 1 NIL (\"ATTACHMENT\" NIL) NIL)";
    for lone in [contract, by_type] {
        assert_eq!(plain_names(lone), ["contract.pdf.p7m"], "{lone}");
        assert_eq!(paperclip(lone), Some(true), "{lone}");
        let wrapped = format!("({lone} \"MIXED\" (\"BOUNDARY\" \"b\"))");
        assert_eq!(plain_names(&wrapped), ["contract.pdf.p7m"], "{lone}");
        assert_eq!(paperclip(&wrapped), Some(true), "{lone}");
    }
    // The message's own one goes in any case, as RFC 2231 gives it (whole,
    // escaped, or in pieces), and ciphertext goes whatever its name.
    let signed = |disposition: &str| {
        format!("(\"APPLICATION\" \"PKCS7-MIME\" (\"SMIME-TYPE\" \"signed-data\") NIL NIL \"BASE64\" 1 NIL (\"ATTACHMENT\" ({disposition})) NIL)")
    };
    for disposition in [
        "\"FILENAME\" \"SMIME.P7M\"",
        "\"FILENAME\" \"smime.p7m\" \"FILENAME*\" \"utf-8''smime.p7m\"",
        "\"FILENAME*\" \"utf-8'en'smime%2Ep7m\"",
        "\"FILENAME*0\" \"smime.\" \"FILENAME*1\" \"p7m\"",
        "\"FILENAME*0*\" \"utf-8''smime\" \"FILENAME*1*\" \"%2Ep7m\"",
    ] {
        assert_eq!(
            paperclip(&signed(disposition)),
            Some(false),
            "{disposition}"
        );
    }
    assert_eq!(
        paperclip(&signed("\"FILENAME*\" \"utf-8''contract.p7m\"")),
        Some(true)
    );
    let enveloped = "(\"APPLICATION\" \"PKCS7-MIME\" (\"SMIME-TYPE\" \"authEnveloped-data\" \"NAME\" \"message.p7m\") NIL NIL \"BASE64\" 1 NIL (\"ATTACHMENT\" (\"FILENAME\" \"message.p7m\")) NIL)";
    assert_eq!(paperclip(enveloped), Some(false));
    assert!(plain_names(enveloped).is_empty());
}

/// #1681: the paperclip (`has_attachment`) comes from a part's disposition
/// at its RFC 9051 §9 place. A language, location or extension list, or an
/// attached message's envelope, that starts with `ATTACHMENT` is not it.
/// In the fixture, UIDs under 100 have no paperclip and the others have one:
/// - 1 to 2: disposition NIL, the language list looks like one;
/// - 3 to 4: a body-extension after a NIL or INLINE disposition;
/// - 5 to 6: an attached message whose envelope starts with the atom;
/// - 7: no extension data at all;
/// - 8: MESSAGE/GLOBAL as IMAP4rev1 sends it (a basic type), with an
///   extension where rev2's disposition would be;
/// - 101 to 103: a disposition on a basic, a TEXT and a MESSAGE/RFC822 part;
/// - 104: in lower case; 105 to 106: MESSAGE/GLOBAL in rev1 and rev2 shape;
/// - 107: a one-part message.
#[test]
fn paperclip_is_read_from_the_disposition_at_its_place() {
    let raw = include_str!("../../../../../tests/fixtures/imap/fetch-bodystructure-paperclip.imap");
    // Every line is checked before failing, so a failure lists them all.
    let mut wrong = Vec::new();
    for line in raw.split_inclusive("\r\n") {
        let Untagged::Fetch(d) = fetch(line) else {
            panic!("expected FETCH: {line}");
        };
        let want = d.uid.is_some_and(|uid| uid > 100);
        if d.has_attachment != Some(want) {
            wrong.push(format!(
                "UID {:?}: got {:?}, want {want}",
                d.uid, d.has_attachment
            ));
        }
    }
    assert_eq!(raw.lines().count(), 15, "every case was read");
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[test]
fn malformed_envelope_or_structure_is_flagged_with_its_uid() {
    for bad in [
        "* 1 FETCH (UID 9 ENVELOPE (\"x\" \"y\"))\r\n",
        "* 1 FETCH (UID 9 ENVELOPE ((((\r\n",
        "* 1 FETCH (UID 9 BODYSTRUCTURE (1 2 3))\r\n",
        "* 1 FETCH (UID 9 BODYSTRUCTURE ((\"TEXT\" \"PLAIN\" NIL NIL NIL \"7BIT\" 1 1)))\r\n",
    ] {
        assert_eq!(
            fetch(bad),
            Untagged::FetchMalformed { uid: Some(9) },
            "{bad}"
        );
    }
}

/// #2991: a literal size in the middle of a line, too big for `usize`, is
/// a malformed FETCH like any other broken literal there (one message
/// skipped), not `TooLarge` for the whole batch. The framer lets this line
/// through because it ends in `)`, not `}`. RFC 9051 §4.3: `literal =
/// "{" number64 ["+"] "}" CRLF *CHAR8`.
#[test]
fn an_overflowing_literal_size_mid_line_skips_one_message() {
    for size in ["99999999999999999999999", "18446744073709551616", "5"] {
        let bad = format!("* 1 FETCH (UID 7 BODY[] {{{size}}})\r\n");
        let input = format!("{bad}* 2 FETCH (UID 8 FLAGS (\\Seen))\r\nA1 OK done\r\n");
        let (first, used) = parse_response(input.as_bytes()).expect(&bad);
        assert_eq!(
            first,
            Response::Untagged(Untagged::FetchMalformed { uid: Some(7) }),
            "{bad}"
        );
        assert_eq!(used, bad.len(), "{bad}");
        let (next, _) = parse_response(&input.as_bytes()[used..]).expect("next FETCH");
        let Response::Untagged(Untagged::Fetch(d)) = next else {
            panic!("expected the next FETCH after {bad}: {next:?}");
        };
        assert_eq!(d.uid, Some(8), "{bad}");
    }
    // `+` (LITERAL+) and a missing `}` read the same way.
    for bad in [
        "* 1 FETCH (UID 7 BODY[] {99999999999999999999999+})\r\n",
        "* 1 FETCH (UID 7 BODY[] {99999999999999999999999)\r\n",
    ] {
        assert_eq!(
            fetch(bad),
            Untagged::FetchMalformed { uid: Some(7) },
            "{bad}"
        );
    }
}

/// #1994: an unreadable FETCH gives back only the value of a top-level
/// `UID` item (RFC 9051 §7.5.2, `msg-att`), never a word inside `FLAGS
/// (...)` or a `BODY[...]` section, and only as an `nz-number` (§9). The
/// expected UIDs are read by hand from the bytes.
#[test]
fn a_malformed_fetch_recovers_only_a_top_level_uid() {
    for (line, want) in [
        (
            "* 5 FETCH (FLAGS (\\Seen uid 99) UID 12 MODSEQ (x))\r\n",
            Some(12),
        ),
        ("* 5 FETCH (FLAGS (\\Seen UID 99) MODSEQ (x))\r\n", None),
        (
            "* 5 FETCH (BODY[HEADER.FIELDS (UID)] {3}\r\nabc UID 7 MODSEQ (x))\r\n",
            None,
        ),
        ("* 5 FETCH (UID 0 MODSEQ (x))\r\n", None),
        ("* 5 FETCH (UID 12 MODSEQ (x))\r\n", Some(12)),
        ("* 5 FETCH (uid 12 MODSEQ (x))\r\n", Some(12)),
        ("* 5 FETCH (MODSEQ (x) UID 12)\r\n", Some(12)),
        ("* 5 FETCH (UID 12x MODSEQ (x))\r\n", None),
        ("* 5 FETCH (UID +12 MODSEQ (x))\r\n", None),
        ("* 5 FETCH (UID 4294967296 MODSEQ (x))\r\n", None),
        ("* 5 FETCH (UID (12) MODSEQ (x))\r\n", None),
        ("* 5 FETCH (XUID 4 UIDX 4 MODSEQ (x))\r\n", None),
        ("* 5 FETCH (FLAGS (\\Seen UID 3\r\n", None),
        ("* 5 FETCH ) UID 3 (\r\n", None),
        ("* 5 FETCH (MODSEQ (x)) UID 3\r\n", None),
        // #2068 review: FLAGS without its list puts `uid` where an item name
        // stands; the order is broken, so nothing is trusted.
        ("* 11 FETCH (FLAGS \\Seen uid 99 UID 12)\r\n", None),
        ("* 5 FETCH (X-UNKNOWN 1 UID 12 MODSEQ (x))\r\n", None),
        ("* 5 FETCH (UID[12] MODSEQ (x))\r\n", None),
        (
            "* 5 FETCH (RFC822.SIZE 9 BODY[HEADER]<0> NIL FLAGS () UID 12 MODSEQ (x))\r\n",
            Some(12),
        ),
        (
            "* 5 FETCH (X-GM-LABELS (uid 99) UID 12 MODSEQ 5)\r\n",
            Some(12),
        ),
        // A closer that doesn't match its opener ends nothing (#2068
        // self-review): `]` doesn't close the list, so `uid` is no name.
        // `MODSEQ 5` keeps each line malformed for the full parser.
        (
            "* 5 FETCH (FLAGS (\\Seen foo] uid 99) UID 12 MODSEQ 5)\r\n",
            None,
        ),
        (
            "* 5 FETCH (X-GM-LABELS (foo] uid 99) UID 12 MODSEQ 5)\r\n",
            None,
        ),
        (
            "* 5 FETCH (BODY[HEADER) uid 99] NIL UID 12 MODSEQ 5)\r\n",
            None,
        ),
    ] {
        assert_eq!(
            fetch(line),
            Untagged::FetchMalformed { uid: want },
            "{line}"
        );
    }
}

/// #2595: a FETCH `UID` is a `uniqueid`, an `nz-number` (RFC 9051 §9;
/// RFC 3501 §9 the same), so `UID 0` is no UID. The full parser reads it
/// by `nz_number`'s rule, the one `find_uid` uses: the line is a
/// `FetchMalformed` and, as `find_uid` also gives `None` for 0, it carries
/// no UID. Leading zeros (`00`, `000`) are 0 too, so the same verdict; a
/// sign (`+5`) is not a digit, so neither path takes it. A UID-less
/// malformed FETCH could be any message, so a sync that gets one deletes
/// nothing: for a server that sends `UID 0`, that is the safe side.
#[test]
fn a_fetch_uid_of_zero_is_malformed_not_a_uid() {
    for line in [
        "* 1 FETCH (UID 0 FLAGS (\\Seen))\r\n",
        "* 1 FETCH (UID 0 FLAGS ())\r\n",
        "* 1 FETCH (FLAGS () UID 0)\r\n",
        "* 1 FETCH (uid 0 FLAGS ())\r\n",
        "* 1 FETCH (UID 00 FLAGS ())\r\n",
        "* 1 FETCH (UID 000 FLAGS ())\r\n",
        "* 1 FETCH (UID +5 FLAGS ())\r\n",
        "* 1 FETCH (UID 4294967296 FLAGS ())\r\n",
    ] {
        assert_eq!(
            fetch(line),
            Untagged::FetchMalformed { uid: None },
            "{line}"
        );
    }
    for (line, want) in [
        ("* 1 FETCH (UID 1 FLAGS ())\r\n", 1),
        ("* 1 FETCH (UID 4294967295 FLAGS ())\r\n", u32::MAX),
        ("* 1 FETCH (UID 007 FLAGS ())\r\n", 7),
        // `UID 0` inside a section is no item: untouched.
        ("* 1 FETCH (UID 3 BODY[HEADER.FIELDS (UID 0)] NIL)\r\n", 3),
    ] {
        let Untagged::Fetch(d) = fetch(line) else {
            panic!("expected FETCH: {line}");
        };
        assert_eq!(d.uid, Some(want), "{line}");
    }
}

/// #2595: the `UID 0` line alone is skipped; the lines around it read.
#[test]
fn a_fetch_uid_of_zero_spoils_only_its_own_line() {
    let raw = b"* 1 FETCH (UID 4 FLAGS ())\r\n\
                * 2 FETCH (UID 0 FLAGS (\\Seen))\r\n\
                * 3 FETCH (UID 6 FLAGS ())\r\n";
    let mut rest: &[u8] = raw;
    let mut got = Vec::new();
    while !rest.is_empty() {
        let (response, used) = parse_response(rest).expect("parses");
        let Response::Untagged(u) = response else {
            panic!("not untagged: {response:?}");
        };
        got.push(match u {
            Untagged::Fetch(d) => (d.seq, d.uid),
            Untagged::FetchMalformed { uid } => (0, uid),
            other => panic!("unexpected: {other:?}"),
        });
        rest = rest.get(used..).unwrap_or_default();
    }
    assert_eq!(got, [(1, Some(4)), (0, None), (3, Some(6))]);
}

#[test]
fn deeply_nested_structure_is_rejected_not_overflowed() {
    let nested = "(".repeat(5000);
    let line = format!("* 1 FETCH (UID 4 BODYSTRUCTURE {nested}\r\n");
    assert_eq!(fetch(&line), Untagged::FetchMalformed { uid: Some(4) });
}

#[test]
fn search_lists_uids() {
    assert_eq!(
        fetch("* SEARCH 1 20 300\r\n"),
        Untagged::Search(vec![1, 20, 300])
    );
    assert_eq!(fetch("* SEARCH\r\n"), Untagged::Search(Vec::new()));
    // Digits only: leading zeros are still the number.
    assert_eq!(fetch("* SEARCH 007\r\n"), Untagged::Search(vec![7]));
    // A space before the line end, as some servers send.
    assert_eq!(fetch("* SEARCH 3 \r\n"), Untagged::Search(vec![3]));
    assert_eq!(fetch("* search 4\r\n"), Untagged::Search(vec![4]));
    assert_eq!(
        fetch("* SEARCH 4294967295\r\n"),
        Untagged::Search(vec![u32::MAX])
    );
}

/// #2734: every hit is an `nz-number` (RFC 9051 §9, `mailbox-data =/
/// "SEARCH" *(SP nz-number)`). A line with one that isn't is read as a
/// whole as `Other`, never as an error (that would poison the connection)
/// and never as the other hits without it.
#[test]
fn search_with_a_hit_that_is_not_a_uid_is_other() {
    let long = format!("* SEARCH {} 0\r\n", "12345 ".repeat(2000).trim_end());
    for line in [
        "* SEARCH 0\r\n",
        "* SEARCH 3 0 5\r\n",
        "* SEARCH 0 3\r\n",
        "* SEARCH 3 0\r\n",
        "* SEARCH 3 00\r\n",
        "* SEARCH 000\r\n",
        "* SEARCH +5\r\n",
        "* SEARCH -1\r\n",
        "* SEARCH 5x\r\n",
        "* SEARCH 0x5\r\n",
        "* SEARCH 4294967296\r\n",
        "* SEARCH 12345678901234567890\r\n",
        "* SEARCH 3  5\r\n",
        "* SEARCH 3(\r\n",
        "* search 0\r\n",
        long.as_str(),
    ] {
        assert_eq!(
            fetch(line),
            Untagged::Other {
                name: "SEARCH".into()
            },
            "{line:?}"
        );
    }
}

/// #2734: an unreadable `* SEARCH` ends at its own line; the next response
/// is read as usual.
#[test]
fn search_that_is_other_leaves_the_next_line() {
    let input = b"* SEARCH 3 0 5\r\n* 5 EXISTS\r\n";
    let (first, used) = parse_response(input).expect("parses");
    assert_eq!(
        first,
        Response::Untagged(Untagged::Other {
            name: "SEARCH".into()
        })
    );
    assert_eq!(used, "* SEARCH 3 0 5\r\n".len());
    assert_eq!(
        parse(input.get(used..).expect("rest")),
        Response::Untagged(Untagged::Exists(5))
    );
}

#[test]
fn esearch_answer_is_read_with_its_tag() {
    // RFC 9051 §7.3.4, the example in #1753.
    assert_eq!(
        fetch("* ESEARCH (TAG \"A0005\") UID ALL 1:20,25\r\n"),
        Untagged::Esearch {
            tag: Some("A0005".into()),
            uid: true,
            all: vec![(1, 20), (25, 25)],
        }
    );
    // Nothing matched: no ALL (RFC 9051 §6.4.4).
    assert_eq!(
        fetch("* ESEARCH (TAG \"A7\") UID\r\n"),
        Untagged::Esearch {
            tag: Some("A7".into()),
            uid: true,
            all: Vec::new(),
        }
    );
    // MIN, MAX and COUNT are read past, in any order.
    assert_eq!(
        fetch("* ESEARCH (TAG \"A8\") UID MIN 3 ALL 3,9:10 COUNT 3 MAX 10\r\n"),
        Untagged::Esearch {
            tag: Some("A8".into()),
            uid: true,
            all: vec![(3, 3), (9, 10)],
        }
    );
    // Not readable: `*` has no place in a set of UIDs that exist; matches
    // counted but not listed (MODSEQ is sent only when something
    // matched); extension data before any `ALL`; `ALL` twice.
    for line in [
        "* ESEARCH (TAG \"A9\") UID ALL 1:*\r\n",
        "* ESEARCH (TAG \"A9\") UID COUNT 4200\r\n",
        "* ESEARCH (TAG \"A9\") UID MIN 1 MAX 9\r\n",
        "* ESEARCH (TAG \"A9\") UID XEXT (1 2) ALL 3\r\n",
        "* ESEARCH (TAG \"A9\") UID COUNT\r\n",
        "* ESEARCH (TAG \"A9\") UID MODSEQ 917\r\n",
        "* ESEARCH (TAG \"A9\") UID ALL 1:3 ALL 5\r\n",
    ] {
        assert_eq!(
            fetch(line),
            Untagged::Other {
                name: "ESEARCH".into()
            },
            "{line:?}"
        );
    }
}

/// #1753: answers from an IMAP4rev2 server, one per line, each with what
/// its UID set holds (empty: nothing matched).
#[test]
fn esearch_fixture_is_read() {
    let raw = include_str!("../../../../../tests/fixtures/imap/esearch-imap4rev2.imap");
    let want: [&[(u32, u32)]; 5] = [
        &[(1, 20), (25, 25)],
        &[],
        &[(3, 3), (9, 10)],
        &[(7, 7)],
        &[(4, 4)],
    ];
    let lines: Vec<&str> = raw
        .split_inclusive("\r\n")
        .filter(|l| l.starts_with("* "))
        .collect();
    assert_eq!(lines.len(), want.len());
    for (line, want) in lines.into_iter().zip(want) {
        let Untagged::Esearch { uid: true, all, .. } = fetch(line) else {
            panic!("expected a UID ESEARCH: {line}");
        };
        assert_eq!(all, want, "{line}");
    }
}

#[test]
fn modseq_is_read_from_fetch() {
    // RFC 7162 §3.1.4.1
    let Untagged::Fetch(d) = fetch("* 4 FETCH (UID 12 FLAGS (\\Seen) MODSEQ (624140003))\r\n")
    else {
        panic!("expected FETCH");
    };
    assert_eq!((d.uid, d.modseq), (Some(12), Some(624_140_003)));
    assert_eq!(
        fetch("* 4 FETCH (UID 12 MODSEQ 5)\r\n"),
        Untagged::FetchMalformed { uid: Some(12) }
    );
}

#[test]
fn modseq_outside_one_to_i64_max_is_absent() {
    // RFC 7162 §7: mod-sequence-value is 1..=2^63-1 (#2596); the rest of the line still parses.
    for (value, want) in [
        ("0", None),
        ("1", Some(1)),
        ("9223372036854775807", Some(i64::MAX as u64)),
        ("9223372036854775808", None),
        ("18446744073709551615", None),
    ] {
        for line in [
            format!("* 2 FETCH (UID 7 MODSEQ ({value}) FLAGS (\\Seen))\r\n"),
            format!("* 2 FETCH (UID 7 FLAGS (\\Seen) modseq ({value}))\r\n"),
        ] {
            let Untagged::Fetch(d) = fetch(&line) else {
                panic!("expected FETCH: {line}");
            };
            assert_eq!(d.modseq, want, "{line}");
            assert_eq!(d.uid, Some(7), "{line}");
            assert_eq!(d.flags, Some(vec!["\\Seen".to_string()]), "{line}");
        }
    }
    // Above u64 is still the existing parse error.
    assert_eq!(
        fetch("* 2 FETCH (UID 7 MODSEQ (18446744073709551616))\r\n"),
        Untagged::FetchMalformed { uid: Some(7) }
    );
    // No MODSEQ: unchanged. Two: an invalid one never erases a valid one.
    let Untagged::Fetch(d) = fetch("* 2 FETCH (UID 7)\r\n") else {
        panic!("expected FETCH");
    };
    assert_eq!(d.modseq, None);
    let Untagged::Fetch(d) = fetch("* 2 FETCH (UID 7 MODSEQ (5) MODSEQ (0))\r\n") else {
        panic!("expected FETCH");
    };
    assert_eq!(d.modseq, Some(5));
    let Untagged::Fetch(d) = fetch("* 2 FETCH (UID 7 MODSEQ (5) MODSEQ (6))\r\n") else {
        panic!("expected FETCH");
    };
    assert_eq!(d.modseq, Some(6), "the last valid one wins, as before");
}

#[test]
fn vanished_is_read_as_ranges() {
    // RFC 7162 §3.2.10
    assert_eq!(
        fetch("* VANISHED (EARLIER) 41,43:116,118,120:119\r\n"),
        Untagged::Vanished {
            earlier: true,
            uids: vec![(41, 41), (43, 116), (118, 118), (119, 120)],
        }
    );
    // A huge range stays one range, never a list of four billion UIDs.
    assert_eq!(
        fetch("* VANISHED 1:4294967295\r\n"),
        Untagged::Vanished {
            earlier: false,
            uids: vec![(1, u32::MAX)],
        }
    );
    // Case doesn't matter for the keyword or the tag (RFC 9051 §9).
    assert_eq!(
        fetch("* vanished (earlier) 7\r\n"),
        Untagged::Vanished {
            earlier: true,
            uids: vec![(7, 7)],
        }
    );
}

/// #3193: a VANISHED line that can't be read is `Other`, never a parse error
/// that drops the connection. RFC 7162 §3.2.10 and §7: `known-uids` is a
/// `sequence-set` of `nz-number`s (RFC 9051 §9), with no `*`, so a 0, a
/// number over `u32`, `*`, an empty set or a tag other than `EARLIER` is
/// not a VANISHED the client can act on.
#[test]
fn vanished_that_cant_be_read_is_other() {
    let long = format!("* VANISHED {}0\r\n", "5,".repeat(2_000));
    let mut bad: Vec<String> = [
        "* VANISHED\r\n",
        "* VANISHED \r\n",
        "* VANISHED 0\r\n",
        "* VANISHED 00\r\n",
        "* VANISHED 1:0\r\n",
        "* VANISHED 0:5\r\n",
        "* VANISHED 4294967296\r\n",
        "* VANISHED 18446744073709551616\r\n",
        "* VANISHED 1:*\r\n",
        "* VANISHED 5:\r\n",
        "* VANISHED :5\r\n",
        "* VANISHED +5\r\n",
        "* VANISHED 5 \r\n",
        "* VANISHED 1,,2\r\n",
        "* VANISHED (LATER) 1\r\n",
        "* VANISHED (EARLIER) 0\r\n",
        "* VANISHED (EARLIER)\r\n",
        "* VANISHED (EARLIER) \r\n",
        "* VANISHED (EARLIER 5\r\n",
        "* VANISHED () 5\r\n",
        "* vanished 0\r\n",
    ]
    .map(String::from)
    .into();
    bad.push(long);
    for line in &bad {
        assert_eq!(
            fetch(line),
            Untagged::Other {
                name: "VANISHED".into()
            },
            "{line}"
        );
        // The next line is still read.
        let input = format!("{line}* 5 EXISTS\r\n");
        let (_, used) = parse_response(input.as_bytes()).expect("parses");
        assert_eq!(used, line.len(), "{line}");
        assert_eq!(
            parse(input.as_bytes().get(used..).expect("rest")),
            Response::Untagged(Untagged::Exists(5)),
            "{line}"
        );
    }
}

#[test]
fn continuation() {
    assert_eq!(
        parse(b"+ \r\n"),
        Response::Continuation {
            text: String::new()
        }
    );
    assert_eq!(
        parse(b"+\r\n"),
        Response::Continuation {
            text: String::new()
        }
    );
}

#[test]
fn incomplete_and_invalid() {
    assert_eq!(parse_response(b"a1 OK"), Err(ParseError::Incomplete));
    assert_eq!(
        parse_response(b"* LIST () \"/\" {10}\r\nabc"),
        Err(ParseError::Incomplete)
    );
    assert!(matches!(
        parse_response(b"\xFF\xFEgarbage\r\n"),
        Err(ParseError::Invalid { .. })
    ));
    assert!(matches!(
        parse_response(b"a1 MAYBE\r\n"),
        Err(ParseError::Invalid { .. })
    ));
    assert!(matches!(
        parse_response(b"* LIST (\\x \"/\" a\r\n"),
        Err(ParseError::Invalid { .. })
    ));
}

#[test]
fn limits_are_enforced() {
    let limits = Limits {
        max_line: 16,
        max_literal: 32,
        ..Limits::default()
    };
    assert_eq!(
        parse_response_with(b"* OK this line is too long\r\n", &limits),
        Err(ParseError::LineTooLong)
    );
    // Even before the line ends.
    assert_eq!(
        parse_response_with(&[b'a'; 17], &limits),
        Err(ParseError::LineTooLong)
    );
    assert_eq!(
        parse_response_with(b"* X {33}\r\n", &limits),
        Err(ParseError::TooLarge)
    );
    assert_eq!(
        parse_response(b"* LIST () NIL {99999999999999999999999}\r\n"),
        Err(ParseError::TooLarge)
    );
    // Many small literals cannot add up past the limit either.
    let mut many = Vec::new();
    for _ in 0..10 {
        many.extend_from_slice(b"* X {8}\r\n12345678");
    }
    assert_eq!(
        parse_response_with(&many, &limits),
        Err(ParseError::TooLarge)
    );
}

// ---- Round trips -------------------------------------------------------

fn encode_astring(name: &[u8], out: &mut Vec<u8>) {
    if !name.is_empty() && name.iter().all(|&b| is_astring_char(b)) {
        out.extend_from_slice(name);
    } else if name.iter().all(|&b| (0x20..=0x7e).contains(&b)) {
        out.push(b'"');
        for &b in name {
            if b == b'"' || b == b'\\' {
                out.push(b'\\');
            }
            out.push(b);
        }
        out.push(b'"');
    } else {
        out.extend_from_slice(format!("{{{}}}\r\n", name.len()).as_bytes());
        out.extend_from_slice(name);
    }
}

fn encode_resp_text(t: &RespText, out: &mut Vec<u8>) {
    out.push(b' ');
    match &t.code {
        Some(Code::Capability(caps)) => {
            out.extend_from_slice(b"[CAPABILITY");
            for cap in caps {
                out.push(b' ');
                out.extend_from_slice(cap.as_bytes());
            }
            out.push(b']');
        }
        Some(Code::Other { name, args }) => {
            out.push(b'[');
            out.extend_from_slice(name.as_bytes());
            if let Some(args) = args {
                out.push(b' ');
                out.extend_from_slice(args.as_bytes());
            }
            out.push(b']');
        }
        None => {}
    }
    if t.code.is_some() && !t.text.is_empty() {
        out.push(b' ');
    }
    out.extend_from_slice(t.text.as_bytes());
}

fn encode(r: &Response) -> Vec<u8> {
    let mut out = Vec::new();
    match r {
        Response::Continuation { text } => {
            out.extend_from_slice(b"+ ");
            out.extend_from_slice(text.as_bytes());
        }
        Response::Tagged { tag, status, text } => {
            out.extend_from_slice(tag.as_bytes());
            out.extend_from_slice(match status {
                StatusKind::Ok => b" OK",
                StatusKind::No => b" NO",
                StatusKind::Bad => b" BAD",
            });
            encode_resp_text(text, &mut out);
        }
        Response::Untagged(u) => {
            out.extend_from_slice(b"* ");
            match u {
                Untagged::Condition { condition, text } => {
                    out.extend_from_slice(match condition {
                        Condition::Ok => b"OK".as_slice(),
                        Condition::No => b"NO",
                        Condition::Bad => b"BAD",
                        Condition::PreAuth => b"PREAUTH",
                        Condition::Bye => b"BYE",
                    });
                    encode_resp_text(text, &mut out);
                }
                Untagged::Capability(caps) | Untagged::Enabled(caps) => {
                    out.extend_from_slice(if matches!(u, Untagged::Capability(_)) {
                        b"CAPABILITY".as_slice()
                    } else {
                        b"ENABLED"
                    });
                    for cap in caps {
                        out.push(b' ');
                        out.extend_from_slice(cap.as_bytes());
                    }
                }
                Untagged::List(item) => {
                    out.extend_from_slice(b"LIST (");
                    out.extend_from_slice(item.attributes.join(" ").as_bytes());
                    out.extend_from_slice(b") ");
                    match item.delimiter {
                        Some(c @ ('"' | '\\')) => {
                            out.extend_from_slice(format!("\"\\{c}\"").as_bytes())
                        }
                        Some(c) => out.extend_from_slice(format!("\"{c}\"").as_bytes()),
                        None => out.extend_from_slice(b"NIL"),
                    }
                    out.push(b' ');
                    encode_astring(&item.name, &mut out);
                }
                Untagged::Namespace { personal } => {
                    out.extend_from_slice(b"NAMESPACE ");
                    match personal {
                        None => out.extend_from_slice(b"NIL"),
                        Some((prefix, delimiter)) => {
                            out.extend_from_slice(b"((");
                            encode_astring(prefix, &mut out);
                            out.push(b' ');
                            match delimiter {
                                Some(c @ ('"' | '\\')) => {
                                    out.extend_from_slice(format!("\"\\{c}\"").as_bytes())
                                }
                                Some(c) => out.extend_from_slice(format!("\"{c}\"").as_bytes()),
                                None => out.extend_from_slice(b"NIL"),
                            }
                            out.extend_from_slice(b"))");
                        }
                    }
                    out.extend_from_slice(b" NIL NIL");
                }
                Untagged::Other { name } => out.extend_from_slice(name.as_bytes()),
                Untagged::Exists(n) => out.extend_from_slice(format!("{n} EXISTS").as_bytes()),
                Untagged::Expunge(n) => out.extend_from_slice(format!("{n} EXPUNGE").as_bytes()),
                Untagged::Search(uids) => {
                    out.extend_from_slice(b"SEARCH");
                    for uid in uids {
                        out.extend_from_slice(format!(" {uid}").as_bytes());
                    }
                }
                Untagged::Esearch { tag, uid, all } => {
                    out.extend_from_slice(b"ESEARCH");
                    if let Some(tag) = tag {
                        out.extend_from_slice(format!(" (TAG \"{tag}\")").as_bytes());
                    }
                    if *uid {
                        out.extend_from_slice(b" UID");
                    }
                    if !all.is_empty() {
                        let set: Vec<String> = all
                            .iter()
                            .map(|(a, b)| {
                                if a == b {
                                    a.to_string()
                                } else {
                                    format!("{a}:{b}")
                                }
                            })
                            .collect();
                        out.extend_from_slice(format!(" ALL {}", set.join(",")).as_bytes());
                    }
                }
                Untagged::Vanished { earlier, uids } => {
                    out.extend_from_slice(b"VANISHED ");
                    if *earlier {
                        out.extend_from_slice(b"(EARLIER) ");
                    }
                    let set: Vec<String> = uids
                        .iter()
                        .map(|(a, b)| {
                            if a == b {
                                a.to_string()
                            } else {
                                format!("{a}:{b}")
                            }
                        })
                        .collect();
                    out.extend_from_slice(set.join(",").as_bytes());
                }
                // Not produced by the generators below.
                Untagged::Fetch(_) | Untagged::FetchMalformed { .. } => {}
            }
        }
    }
    out.extend_from_slice(b"\r\n");
    out
}

fn atom() -> impl Strategy<Value = String> {
    "[A-Za-z0-9=.+-]{1,12}"
}

// Free text: printable ASCII without '{' (a trailing "{n}" would announce
// a literal) and not starting with '['.
fn text() -> impl Strategy<Value = String> {
    "([ -Z\\\\^-z|}~][ -z|}~]{0,30})?"
}

fn resp_text() -> impl Strategy<Value = RespText> {
    let code = prop_oneof![
        Just(None),
        prop::collection::vec(atom(), 0..4).prop_map(|c| Some(Code::Capability(c))),
        (
            atom().prop_filter("not CAPABILITY", |a| !a.eq_ignore_ascii_case("CAPABILITY")),
            prop::option::of("[ -\\\\^-z|}~]{0,10}")
        )
            .prop_map(|(name, args)| Some(Code::Other { name, args })),
    ];
    (code, text()).prop_map(|(code, text)| RespText { code, text })
}

fn response() -> impl Strategy<Value = Response> {
    let status = prop_oneof![
        Just(StatusKind::Ok),
        Just(StatusKind::No),
        Just(StatusKind::Bad)
    ];
    let condition = prop_oneof![
        Just(Condition::Ok),
        Just(Condition::No),
        Just(Condition::Bad),
        Just(Condition::PreAuth),
        Just(Condition::Bye)
    ];
    let attribute = (any::<bool>(), atom()).prop_map(|(b, a)| if b { format!("\\{a}") } else { a });
    let list = (
        prop::collection::vec(attribute, 0..4),
        prop::option::of(prop::char::range(' ', '~')),
        prop::collection::vec(any::<u8>(), 0..40),
    )
        .prop_map(|(attributes, delimiter, name)| {
            Response::Untagged(Untagged::List(ListItem {
                attributes,
                delimiter,
                name,
            }))
        });
    prop_oneof![
        text().prop_map(|text| Response::Continuation { text }),
        ("[A-Za-z0-9]{1,8}", status, resp_text())
            .prop_map(|(tag, status, text)| Response::Tagged { tag, status, text }),
        (condition, resp_text()).prop_map(|(condition, text)| Response::Untagged(
            Untagged::Condition { condition, text }
        )),
        prop::collection::vec(atom(), 0..6)
            .prop_map(|c| Response::Untagged(Untagged::Capability(c))),
        prop::collection::vec(atom(), 0..6).prop_map(|c| Response::Untagged(Untagged::Enabled(c))),
        list,
        (
            any::<bool>(),
            prop::collection::vec((1u32.., 1u32..), 1..6).prop_map(|ranges| ranges
                .into_iter()
                .map(|(a, b)| (a.min(b), a.max(b)))
                .collect::<Vec<_>>())
        )
            .prop_map(|(earlier, uids)| Response::Untagged(Untagged::Vanished { earlier, uids })),
        (
            prop::option::of("[A-Za-z0-9]{1,8}"),
            any::<bool>(),
            prop::collection::vec((1u32.., 1u32..), 0..6).prop_map(|ranges| ranges
                .into_iter()
                .map(|(a, b)| (a.min(b), a.max(b)))
                .collect::<Vec<_>>())
        )
            .prop_map(|(tag, uid, all)| Response::Untagged(Untagged::Esearch {
                tag,
                uid,
                all
            })),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(2000))]

    #[test]
    fn arbitrary_bytes_never_panic(bytes in prop::collection::vec(any::<u8>(), 0..512)) {
        let _ = parse_response(&bytes);
    }

    #[test]
    fn arbitrary_imap_like_bytes_never_panic(s in "[*+a-z0-9 ()\\[\\]{}\"\\\\\r\n]{0,200}") {
        let _ = parse_response(s.as_bytes());
    }

    #[test]
    fn valid_responses_round_trip(r in response()) {
        let bytes = encode(&r);
        let (parsed, used) = parse_response(&bytes).map_err(|e| TestCaseError::fail(format!("{e:?} for {:?}", String::from_utf8_lossy(&bytes))))?;
        prop_assert_eq!(used, bytes.len());
        prop_assert_eq!(parsed, r);
    }
}

/// Feeds `input` to [`frame_resume`] `chunk` bytes at a time, like reads
/// from the network. Returns where the frame ended (at the read that
/// completed it) and how many bytes were searched in total.
fn framed_in_chunks(input: &[u8], chunk: usize, limits: &Limits) -> (Option<usize>, usize) {
    let mut buf = Vec::new();
    let mut scan = FrameScan::default();
    for piece in input.chunks(chunk) {
        buf.extend_from_slice(piece);
        if let Some(end) = frame_resume(&buf, limits, &mut scan).expect("frames") {
            return (Some(end), scan.inspected);
        }
    }
    (None, scan.inspected)
}

#[test]
fn a_large_literal_in_small_reads_is_framed_in_linear_time() {
    // Issue #309: every read used to rescan the response from its start.
    let literal = 4 * 1024 * 1024;
    let mut input = format!("* 1 FETCH (UID 7 BODY[] {{{literal}}}\r\n").into_bytes();
    let header = input.len();
    input.resize(header + literal, b'x');
    input.extend_from_slice(b")\r\n");
    let (end, inspected) = framed_in_chunks(&input, 1024, &Limits::default());
    assert_eq!(end, Some(input.len()));
    // Only the two lines around the literal are searched, once each; the
    // 4 MiB of literal are skipped, and no read starts over.
    assert!(inspected <= header + 3, "searched {inspected} bytes");
}

#[test]
fn a_long_line_in_small_reads_is_searched_once() {
    let mut input = b"* OK ".to_vec();
    input.resize(60 * 1024, b'a');
    input.extend_from_slice(b"\r\n");
    let (end, inspected) = framed_in_chunks(&input, 1024, &Limits::default());
    assert_eq!(end, Some(input.len()));
    assert_eq!(inspected, input.len());
}

#[test]
fn resuming_finds_the_same_frame_as_a_fresh_scan_at_every_split() {
    let input = b"* 1 FETCH (BODY[] {6}\r\nab\r\ncd BODY[HEADER] {2}\r\nxy)\r\n* 2 EXISTS\r\n";
    let fresh = frame_end(input, &Limits::default()).expect("frames");
    assert_eq!(fresh, Some(input.len() - b"* 2 EXISTS\r\n".len()));
    for chunk in 1..=input.len() {
        let (end, _) = framed_in_chunks(input, chunk, &Limits::default());
        assert_eq!(end, fresh, "chunk {chunk}");
    }
}

#[test]
fn a_finished_frame_resets_the_scan_for_the_next_response() {
    let limits = Limits::default();
    let mut scan = FrameScan::default();
    let mut buf = b"* 1 FETCH (BODY[] {3}\r\nabc)\r\n* 2 EX".to_vec();
    let end = frame_resume(&buf, &limits, &mut scan)
        .expect("frames")
        .expect("complete");
    // The caller removes the frame; the next response starts at 0.
    buf.drain(..end);
    assert_eq!(
        frame_resume(&buf, &limits, &mut scan).expect("frames"),
        None
    );
    buf.extend_from_slice(b"ISTS\r\n");
    assert_eq!(
        frame_resume(&buf, &limits, &mut scan).expect("frames"),
        Some(buf.len())
    );
}

#[test]
fn resumed_scans_keep_the_limits() {
    let limits = Limits {
        max_line: 16,
        max_literal: 32,
        ..Limits::default()
    };
    // A line growing past the limit across reads.
    let mut buf = Vec::new();
    let mut scan = FrameScan::default();
    let mut result = Ok(None);
    for piece in b"* OK this line is far too long\r\n".chunks(4) {
        buf.extend_from_slice(piece);
        result = frame_resume(&buf, &limits, &mut scan);
        if result.is_err() {
            break;
        }
    }
    assert_eq!(result, Err(ParseError::LineTooLong));
    // A literal over the limit is refused as soon as its size is read.
    let mut scan = FrameScan::default();
    assert_eq!(
        frame_resume(b"* X {33}\r\n", &limits, &mut scan),
        Err(ParseError::TooLarge)
    );
}

proptest! {
    /// Fed in pieces, the resumed scan gives what a fresh scan of the bytes
    /// so far gives, at every read, for any input (issue #309).
    #[test]
    fn resumed_and_fresh_scans_agree(
        input in proptest::collection::vec(
            prop_oneof![
                Just(b'\n'), Just(b'\r'), Just(b'{'), Just(b'}'), Just(b'+'),
                (b'0'..=b'9'), any::<u8>(),
            ],
            0..300,
        ),
        chunk in 1usize..40,
    ) {
        let limits = Limits {
            max_line: 64,
            max_literal: 128,
            ..Limits::default()
        };
        let mut buf = Vec::new();
        let mut scan = FrameScan::default();
        for piece in input.chunks(chunk) {
            buf.extend_from_slice(piece);
            let resumed = frame_resume(&buf, &limits, &mut scan);
            let fresh = frame_end(&buf, &limits);
            prop_assert_eq!(&resumed, &fresh);
            if !matches!(resumed, Ok(None)) {
                break;
            }
        }
    }
}

#[test]
fn namespace_responses() {
    let ns = |line: &[u8]| match parse_response(line) {
        Ok((Response::Untagged(Untagged::Namespace { personal }), _)) => Ok(personal),
        other => Err(format!("{other:?}")),
    };
    // Courier and older Dovecot: personal folders under INBOX.
    assert_eq!(
        ns(b"* NAMESPACE ((\"INBOX.\" \".\")) NIL ((\"#shared.\" \".\"))\r\n"),
        Ok(Some((b"INBOX.".to_vec(), Some('.'))))
    );
    // Dovecot's default: an empty prefix, several personal namespaces.
    assert_eq!(
        ns(b"* NAMESPACE ((\"\" \"/\")(\"Other/\" \"/\")) ((\"~\" \"/\")) NIL\r\n"),
        Ok(Some((Vec::new(), Some('/'))))
    );
    assert_eq!(ns(b"* NAMESPACE NIL NIL NIL\r\n"), Ok(None));
    assert_eq!(
        ns(b"* namespace ((\"INBOX.\" NIL)) NIL NIL\r\n"),
        Ok(Some((b"INBOX.".to_vec(), None)))
    );
    // A literal prefix and an extension after the delimiter.
    assert_eq!(
        ns(b"* NAMESPACE (({6}\r\nINBOX. \".\" \"X-PARAM\" (\"a\"))) NIL NIL\r\n"),
        Ok(Some((b"INBOX.".to_vec(), Some('.'))))
    );
    // Garbage is an error, not a panic.
    for bad in [
        &b"* NAMESPACE\r\n"[..],
        b"* NAMESPACE ((\r\n",
        b"* NAMESPACE ((\"INBOX.\"\r\n",
        b"* NAMESPACE ((\"INBOX.\" x)) NIL NIL\r\n",
        b"* NAMESPACE FOO\r\n",
    ] {
        assert!(ns(bad).is_err(), "{:?}", String::from_utf8_lossy(bad));
    }
}

#[test]
fn an_8bit_body_literal_comes_back_byte_for_byte() {
    // #902: the client keeps a literal's bytes, whatever the charset; it was the
    // fake server that mangled them. Latin-1 0xE9, CP1252 0x80-0x9F and
    // Shift_JIS bytes, none of them valid UTF-8 here.
    let bodies: [&[u8]; 3] = [
        b"Content-Type: text/plain; charset=iso-8859-1\r\n\r\ncaf\xe9 na\xefve\r\n",
        b"Content-Type: text/plain; charset=windows-1252\r\n\r\nprice \x80 5 \x93quoted\x94\r\n",
        b"Content-Type: text/plain; charset=shift_jis\r\n\r\n\x82\xb1\x82\xf1\x82\xc9\x82\xbf\x82\xcd\r\n",
    ];
    for body in bodies {
        assert!(std::str::from_utf8(body).is_err());
        let mut input = format!("* 1 FETCH (UID 7 BODY[] {{{}}}\r\n", body.len()).into_bytes();
        input.extend_from_slice(body);
        input.extend_from_slice(b")\r\n* 2 EXISTS\r\n");
        let (r, used) = parse_response(&input).expect("parses");
        let Response::Untagged(Untagged::Fetch(data)) = r else {
            panic!("expected a FETCH response");
        };
        assert_eq!(data.body.as_deref(), Some(body));
        assert_eq!(&input[used..], b"* 2 EXISTS\r\n");
    }
}

// ---- Braces in status text (#1287) -------------------------------------

#[test]
fn braces_ending_status_text_are_text_not_a_literal() {
    // RFC 9051 §9: the text of a tagged, status or continuation response
    // is `resp-text`, which holds no literal.
    let (r, used) = parse_response(b"a3 OK done {2}\r\n").expect("parses");
    assert_eq!(used, 16);
    assert_eq!(
        r,
        Response::Tagged {
            tag: "a3".into(),
            status: StatusKind::Ok,
            text: RespText {
                code: None,
                text: "done {2}".into(),
            },
        }
    );
    for line in [
        &b"a3 NO no {5}\r\n"[..],
        b"a3 BAD x {0}\r\n",
        b"a3 ok done {2}\r\n",
        b"* OK [ALERT] hi {3}\r\n",
        b"* BYE bye {9}\r\n",
        b"* PREAUTH ok {1}\r\n",
        b"* ok lower {2}\n",
        b"+ go on {4}\r\n",
        b"a3 OK plus {2+}\r\n",
        b"a3 OK huge {99999999999999999999}\r\n",
        // A tag that looks like a keyword is still a tag.
        b"OK OK done {2}\r\n",
    ] {
        let mut input = line.to_vec();
        input.extend_from_slice(b"* 1 EXISTS\r\n");
        let (_, used) = parse_response(&input).expect("parses");
        assert_eq!(used, line.len(), "{}", String::from_utf8_lossy(line));
        assert_eq!(
            parse_response(input.get(used..).unwrap_or_default()),
            Ok((Response::Untagged(Untagged::Exists(1)), 12))
        );
    }
}

#[test]
fn data_responses_still_frame_their_literals() {
    let (_, used) = parse_response(b"* LIST () \"/\" {5}\r\nINBOX\r\n").expect("parses");
    assert_eq!(used, 26);
    let (_, used) = parse_response(b"* 1 FETCH (BODY[] {3}\r\nabc)\r\n").expect("parses");
    assert_eq!(used, 29);
    // A literal on a later line of a FETCH, even after text like `OK`.
    let input = b"* 1 FETCH (BODY[1] {2}\r\nab BODY[2] OK {2}\r\ncd)\r\n";
    let (_, used) = parse_response(input).expect("parses");
    assert_eq!(used, input.len());
    // `OK` not followed by a space or the line end is data, as before.
    assert_eq!(parse_response(b"* OK{2}\r\n"), Err(ParseError::Incomplete));
}

#[test]
fn a_status_line_in_pieces_is_classified_from_its_start() {
    let input = b"a3 OK done {2}\r\n";
    for chunk in 1..=input.len() {
        let (end, _) = framed_in_chunks(input, chunk, &Limits::default());
        assert_eq!(end, Some(input.len()), "chunk {chunk}");
    }
}

// ---- #1497: list items per response ------------------------------------

/// `n` space-separated copies of `item`, each preceded by a space.
fn items(item: &str, n: usize) -> String {
    let mut out = String::with_capacity(n * (item.len() + 1));
    for _ in 0..n {
        out.push(' ');
        out.push_str(item);
    }
    out
}

#[test]
fn capability_and_enabled_keep_at_most_the_cap() {
    for keyword in ["CAPABILITY", "ENABLED"] {
        let at = format!("* {keyword}{}\r\n", items("a", MAX_CAPABILITIES));
        let kept = match parse(at.as_bytes()) {
            Response::Untagged(Untagged::Capability(l) | Untagged::Enabled(l)) => l.len(),
            other => panic!("{keyword}: {other:?}"),
        };
        assert_eq!(kept, MAX_CAPABILITIES, "{keyword}");
        let over = format!("* {keyword}{}\r\n", items("a", MAX_CAPABILITIES + 1));
        assert_eq!(
            parse_response(over.as_bytes()),
            Err(ParseError::TooLarge),
            "{keyword}"
        );
    }
}

#[test]
fn a_capability_code_over_the_cap_is_dropped_not_fatal() {
    // The greeting (`* OK` or `* PREAUTH`), any other status line, and a
    // tagged reply all carry it.
    let code_of = |input: &str| match parse(input.as_bytes()) {
        Response::Untagged(Untagged::Condition { condition, text }) => {
            (format!("{condition:?}"), text)
        }
        Response::Tagged { status, text, .. } => (format!("{status:?}"), text),
        other => panic!("{input}: {other:?}"),
    };
    for line in [
        "* OK [CAPABILITY{}] hi",
        "* PREAUTH [CAPABILITY{}] hi",
        "A1 OK [CAPABILITY{}] done",
    ] {
        let at = format!("{}\r\n", line.replace("{}", &items("a", MAX_CAPABILITIES)));
        let (_, text) = code_of(&at);
        assert!(
            matches!(text.code, Some(Code::Capability(ref l)) if l.len() == MAX_CAPABILITIES),
            "{line}"
        );
        // Past the cap the code is dropped, but the status stays: a tagged
        // OK still says the command was done (#1497 review).
        let over = format!(
            "{}\r\n",
            line.replace("{}", &items("a", MAX_CAPABILITIES + 1))
        );
        let (status, text) = code_of(&over);
        assert!(
            status.contains("Ok") || status.contains("PreAuth"),
            "{line}: {status}"
        );
        assert_eq!(text.code, None, "{line}");
        assert_eq!(text.text, if line.ends_with("hi") { "hi" } else { "done" });
    }
}

// ---- #3200: one capability token that isn't an atom ---------------------
//
// The expected lists are written by hand from the grammar: RFC 9051 §9
// `capability-data = "CAPABILITY" *(SP capability) ...`, `capability =
// ("AUTH=" auth-type) / atom`; RFC 5161 §3.2 `enabled-data = "ENABLED"
// *(SP capability)`. A client ignores what it doesn't understand (RFC 9051
// §7.1), so a token that isn't an atom is skipped, up to the next space,
// and the rest of the line is kept.

/// The atoms of `* <keyword><rest>\r\n`, for `CAPABILITY` and `ENABLED`.
/// A `CAPABILITY` whose every token was skipped is no list (`Other`, #3200
/// review; see `an_all_unreadable_capability_line_is_no_list`): read here as
/// empty, like the `ENABLED` one.
fn capability_lists(rest: &[u8]) -> [Vec<String>; 2] {
    ["CAPABILITY", "ENABLED"].map(|keyword| {
        let mut line = format!("* {keyword}").into_bytes();
        line.extend_from_slice(rest);
        line.extend_from_slice(b"\r\n");
        match parse(&line) {
            Response::Untagged(Untagged::Capability(l)) if keyword == "CAPABILITY" => l,
            Response::Untagged(Untagged::Other { name })
                if keyword == "CAPABILITY" && name == "CAPABILITY" =>
            {
                Vec::new()
            }
            Response::Untagged(Untagged::Enabled(l)) if keyword == "ENABLED" => l,
            other => panic!("{keyword}{}: {other:?}", String::from_utf8_lossy(rest)),
        }
    })
}

#[test]
fn an_unreadable_capability_token_is_skipped_not_fatal() {
    let cases: &[(&[u8], &[&str])] = &[
        (b" IMAP4rev1 X\"FOO IDLE", &["IMAP4rev1", "IDLE"]),
        (b" QRESYNC (x) CONDSTORE", &["QRESYNC", "CONDSTORE"]),
        // The issue's example: `]` isn't an atom char, so the whole token
        // `X-FOO[1]` is dropped (not cut to `X-FOO[1`), for both responses.
        (b" IMAP4rev1 X-FOO[1] IDLE", &["IMAP4rev1", "IDLE"]),
        // Every token unreadable: no list for CAPABILITY, an empty ENABLED, never an error.
        (b" (a) (b)", &[]),
        // Last on the line, and before a trailing space.
        (b" IMAP4rev1 X\"FOO", &["IMAP4rev1"]),
        (b" IMAP4rev1 X\"FOO ", &["IMAP4rev1"]),
        // A group with a space inside: `(a` and `b)` are two bad tokens.
        (b" QRESYNC (a b) IDLE", &["QRESYNC", "IDLE"]),
        // Not a literal: the frame is complete, `{5}` is just a bad token.
        (b" A {5} IDLE", &["A", "IDLE"]),
        // 8-bit bytes: skipping is byte based.
        (b" A X\xc3\xa9\xff IDLE", &["A", "IDLE"]),
        // A bare CR inside a token, and empty tokens from double spaces.
        (b" A B\rC IDLE", &["A", "IDLE"]),
        (b" A  IDLE", &["A", "IDLE"]),
        (b"  A", &["A"]),
        // The ones that matter survive a bad neighbour.
        (
            b" AUTH=PLAIN X\"Y STARTTLS (z) LOGINDISABLED IMAP4rev2 *",
            &["AUTH=PLAIN", "STARTTLS", "LOGINDISABLED", "IMAP4rev2"],
        ),
        // A mangled token is never read as the capability it resembles.
        (b" IMAP4rev1 STARTTLS\" (LOGINDISABLED", &["IMAP4rev1"]),
    ];
    for (rest, want) in cases {
        for got in capability_lists(rest) {
            assert_eq!(got, *want, "{}", String::from_utf8_lossy(rest));
        }
    }
}

/// #3200 review: an untagged `CAPABILITY` that kept nothing because every
/// token was skipped is not a `Capability` (an empty list would be taken as
/// the server's whole set, so the session would never ask), while one empty
/// as sent still is.
#[test]
fn an_all_unreadable_capability_line_is_no_list() {
    for line in [&b"* CAPABILITY (a) (b)\r\n"[..], b"* CAPABILITY X\"Y \r\n"] {
        assert!(
            matches!(parse(line), Response::Untagged(Untagged::Other { ref name }) if name == "CAPABILITY"),
            "{}",
            String::from_utf8_lossy(line)
        );
    }
    for line in [&b"* CAPABILITY\r\n"[..], b"* CAPABILITY \r\n"] {
        assert!(
            matches!(parse(line), Response::Untagged(Untagged::Capability(ref l)) if l.is_empty()),
            "{}",
            String::from_utf8_lossy(line)
        );
    }
}

#[test]
fn readable_capability_lines_parse_as_before() {
    for (rest, want) in [
        (&b""[..], &[][..]),
        (b" ", &[]),
        (b" IMAP4rev1 IDLE", &["IMAP4rev1", "IDLE"]),
        (b" IMAP4rev1 IDLE ", &["IMAP4rev1", "IDLE"]),
        (b" X-FOO[1 AUTH=PLAIN", &["X-FOO[1", "AUTH=PLAIN"]),
    ] {
        for got in capability_lists(rest) {
            assert_eq!(got, want, "{}", String::from_utf8_lossy(rest));
        }
    }
}

/// The capability code and text of `<prefix> <rest>\r\n`, for the
/// greeting (`* OK`, `* PREAUTH`) and a tagged reply.
fn capability_codes(rest: &str) -> Vec<(Option<Code>, String)> {
    ["* OK", "* PREAUTH", "A1 OK"]
        .iter()
        .map(|prefix| {
            let line = format!("{prefix} {rest}\r\n");
            match parse(line.as_bytes()) {
                Response::Untagged(Untagged::Condition { text, .. })
                | Response::Tagged { text, .. } => (text.code, text.text),
                other => panic!("{line}: {other:?}"),
            }
        })
        .collect()
}

#[test]
fn an_unreadable_token_in_a_capability_code_is_skipped_not_fatal() {
    let caps = |l: &[&str]| Some(Code::Capability(l.iter().map(|&s| s.to_owned()).collect()));
    let cases: &[(&str, Option<Code>, &str)] = &[
        (
            "[CAPABILITY IMAP4rev1 X\"FOO IDLE] ready",
            caps(&["IMAP4rev1", "IDLE"]),
            "ready",
        ),
        (
            "[CAPABILITY (a) IMAP4rev1 (b c) IDLE] ready",
            caps(&["IMAP4rev1", "IDLE"]),
            "ready",
        ),
        // A bad token right before `]` never swallows it or the text.
        (
            "[CAPABILITY IMAP4rev1 X\"FOO] ready",
            caps(&["IMAP4rev1"]),
            "ready",
        ),
        (
            "[CAPABILITY IMAP4rev1 (x] ready",
            caps(&["IMAP4rev1"]),
            "ready",
        ),
        (
            "[CAPABILITY IMAP4rev1 X\"FOO ] ready",
            caps(&["IMAP4rev1"]),
            "ready",
        ),
        // Every token skipped: no code (as past the cap), so the session
        // asks with `CAPABILITY` instead of taking an empty set. A code
        // that is empty as sent stays an empty list.
        ("[CAPABILITY (a) (b)] ready", None, "ready"),
        ("[CAPABILITY (a) ] ready", None, "ready"),
        ("[CAPABILITY] ready", caps(&[]), "ready"),
        ("[CAPABILITY ] ready", caps(&[]), "ready"),
        (
            "[CAPABILITY IMAP4rev1  IDLE] ready",
            caps(&["IMAP4rev1", "IDLE"]),
            "ready",
        ),
        // `]` always ends the code (RFC 9051 §9: `"[" resp-text-code "]"`),
        // even inside a token: `X-FOO[1` is an atom and kept, and the rest
        // of the line is text. Never read past the `]`.
        (
            "[CAPABILITY IMAP4rev1 X-FOO[1] IDLE] ready",
            caps(&["IMAP4rev1", "X-FOO[1"]),
            "IDLE] ready",
        ),
        (
            "[CAPABILITY IMAP4rev1 a\"b]c d] ready",
            caps(&["IMAP4rev1"]),
            "c d] ready",
        ),
    ];
    for (rest, code, text) in cases {
        for (got_code, got_text) in capability_codes(rest) {
            assert_eq!(&got_code, code, "{rest}");
            assert_eq!(got_text, *text, "{rest}");
        }
    }
}

#[test]
fn skipped_capability_tokens_do_not_count_toward_the_cap() {
    // Only readable atoms count: the cap is on what is kept.
    let bad = items("(x)", 7);
    let line = |n: usize| format!("{bad}{}{bad}", items("a", n));
    for got in capability_lists(line(MAX_CAPABILITIES).as_bytes()) {
        assert_eq!(got.len(), MAX_CAPABILITIES);
    }
    for keyword in ["CAPABILITY", "ENABLED"] {
        let over = format!("* {keyword}{}\r\n", line(MAX_CAPABILITIES + 1));
        assert_eq!(
            parse_response(over.as_bytes()),
            Err(ParseError::TooLarge),
            "{keyword}"
        );
    }
    let code = |n: usize| format!("[CAPABILITY{}] hi", line(n));
    for (got, text) in capability_codes(&code(MAX_CAPABILITIES)) {
        assert!(
            matches!(got, Some(Code::Capability(ref l)) if l.len() == MAX_CAPABILITIES),
            "{got:?}"
        );
        assert_eq!(text, "hi");
    }
    for (got, text) in capability_codes(&code(MAX_CAPABILITIES + 1)) {
        assert_eq!(got, None);
        assert_eq!(text, "hi");
    }
}

#[test]
fn a_long_line_of_unreadable_capability_tokens_is_read_in_one_pass() {
    // 100,000 bad tokens, past the default line limit, so with a larger one.
    let limits = Limits {
        max_line: 1024 * 1024,
        ..Limits::default()
    };
    let rest = items("(", 100_000);
    for line in [
        format!("* CAPABILITY{rest} IDLE\r\n"),
        format!("* ENABLED{rest} IDLE\r\n"),
        format!("* OK [CAPABILITY{rest} IDLE] hi\r\n"),
    ] {
        let started = std::time::Instant::now();
        let (response, used) = parse_response_with(line.as_bytes(), &limits).expect(&line[..12]);
        assert_eq!(used, line.len());
        let kept = match response {
            Response::Untagged(Untagged::Capability(l) | Untagged::Enabled(l)) => l,
            Response::Untagged(Untagged::Condition {
                text:
                    RespText {
                        code: Some(Code::Capability(l)),
                        ..
                    },
                ..
            }) => l,
            other => panic!("{other:?}"),
        };
        assert_eq!(kept, ["IDLE"]);
        // Linear: a quadratic scan of 200 KB takes far longer than this.
        assert!(started.elapsed() < std::time::Duration::from_secs(5));
    }
}

/// A token that isn't an atom: at least one atom-special, no SP, CR, LF
/// or `]` (which ends a response code).
fn bad_capability_token() -> impl Strategy<Value = String> {
    "[A-Za-z0-9]{0,3}[(){%*\"\\\\][A-Za-z0-9(){%*\"\\\\]{0,3}"
}

proptest! {
    /// Readable atoms are kept in order, whatever bad tokens sit between.
    #[test]
    fn bad_capability_tokens_drop_only_themselves(
        tokens in prop::collection::vec(
            prop_oneof![
                atom().prop_map(|a| (true, a)),
                bad_capability_token().prop_map(|b| (false, b)),
            ],
            0..12,
        ),
    ) {
        let rest: String = tokens.iter().map(|(_, t)| format!(" {t}")).collect();
        let want: Vec<String> = tokens
            .iter()
            .filter(|(good, _)| *good)
            .map(|(_, t)| t.clone())
            .collect();
        for got in capability_lists(rest.as_bytes()) {
            prop_assert_eq!(&got, &want);
        }
        let any_bad = tokens.iter().any(|(good, _)| !*good);
        let code_want = (!(any_bad && want.is_empty())).then(|| Code::Capability(want.clone()));
        for (code, text) in capability_codes(&format!("[CAPABILITY{rest}] hi")) {
            prop_assert_eq!(code, code_want.clone());
            prop_assert_eq!(text, "hi");
        }
    }
}

#[test]
fn list_keeps_at_most_the_attribute_cap() {
    let line = |n: usize| {
        let attributes = items(r"\a", n);
        format!("* LIST ({}) \"/\" INBOX\r\n", attributes.trim_start())
    };
    match parse(line(MAX_LIST_ATTRIBUTES).as_bytes()) {
        Response::Untagged(Untagged::List(item)) => {
            assert_eq!(item.attributes.len(), MAX_LIST_ATTRIBUTES);
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(
        parse_response(line(MAX_LIST_ATTRIBUTES + 1).as_bytes()),
        Err(ParseError::TooLarge)
    );
}

#[test]
fn flags_over_the_cap_spoil_only_that_message() {
    let line = |n: usize| {
        let flags = items("f", n);
        format!("* 1 FETCH (UID 7 FLAGS ({}))\r\n", flags.trim_start())
    };
    match fetch(&line(MAX_FLAGS)) {
        Untagged::Fetch(data) => assert_eq!(data.flags.map(|f| f.len()), Some(MAX_FLAGS)),
        other => panic!("{other:?}"),
    }
    // FetchMalformed, not an error: the batch goes on (#1497).
    assert_eq!(
        fetch(&line(MAX_FLAGS + 1)),
        Untagged::FetchMalformed { uid: Some(7) }
    );
}

/// RFC 9051 §9: `number` is a 32-bit unsigned value. A number too large to
/// read is never 0 (#1496), whatever keyword follows it.
#[test]
fn an_unreadable_number_is_never_zero() {
    let other = |name: &str| {
        Response::Untagged(Untagged::Other {
            name: name.to_owned(),
        })
    };
    assert_eq!(parse(b"* 4294967296 EXISTS\r\n"), other("EXISTS"));
    assert_eq!(parse(b"* 99999999999999999999 EXISTS\r\n"), other("EXISTS"));
    assert_eq!(parse(b"* 4294967296 EXPUNGE\r\n"), other("EXPUNGE"));
    assert_eq!(parse(b"* 4294967296 RECENT\r\n"), other("RECENT"));
    assert_eq!(
        parse(b"* 4294967295 EXISTS\r\n"),
        Response::Untagged(Untagged::Exists(4_294_967_295))
    );
    // RFC 9051 §7.4.1: an empty folder.
    assert_eq!(
        parse(b"* 0 EXISTS\r\n"),
        Response::Untagged(Untagged::Exists(0))
    );
    // Leading zeros are digits like any other.
    assert_eq!(
        parse(b"* 007 EXISTS\r\n"),
        Response::Untagged(Untagged::Exists(7))
    );
}

/// RFC 9051 §7.5.2: a FETCH's number is an `nz-number`. One that is 0 or
/// too large to read goes the malformed way, with its UID (#1496).
#[test]
fn a_fetch_numbered_zero_or_unreadable_is_malformed() {
    for line in [
        "* 0 FETCH (UID 5 FLAGS ())\r\n",
        "* 4294967296 FETCH (UID 5 FLAGS ())\r\n",
    ] {
        assert_eq!(
            parse(line.as_bytes()),
            Response::Untagged(Untagged::FetchMalformed { uid: Some(5) }),
            "{line}"
        );
    }
    // A literal in it is still read past.
    assert_eq!(
        parse(b"* 0 FETCH (UID 6 BODY[] {3}\r\nabc)\r\n"),
        Response::Untagged(Untagged::FetchMalformed { uid: Some(6) })
    );
}

// ---- #2052: where a message's text is, and one part's body -------------

fn text_of(structure: &str) -> TextLocation {
    let line = format!("* 1 FETCH (UID 7 BODYSTRUCTURE {structure})\r\n");
    let Untagged::Fetch(d) = fetch(&line) else {
        panic!("expected FETCH: {structure}");
    };
    d.text_part.expect("a location with BODYSTRUCTURE")
}

fn part(
    section: &str,
    html: bool,
    charset: Option<&str>,
    encoding: &str,
    size: u64,
) -> TextLocation {
    TextLocation::Part(TextPart {
        section: section.into(),
        html,
        charset: charset.map(Into::into),
        encoding: Some(encoding.into()),
        size,
    })
}

const IMAGE: &str = "(\"IMAGE\" \"JPEG\" (\"NAME\" \"photo.jpg\") NIL NIL \"BASE64\" 3145728 NIL (\"INLINE\" (\"FILENAME\" \"photo.jpg\")) NIL)";

/// RFC 9051 §6.4.5's part numbers: a message of one part has part 1; the
/// parts of a multipart are numbered from 1, nested ones with a dot.
#[test]
fn the_text_part_is_numbered_as_the_rfc_says() {
    assert_eq!(
        text_of("(\"TEXT\" \"PLAIN\" (\"CHARSET\" \"ISO-8859-2\") NIL NIL \"QUOTED-PRINTABLE\" 2048 40)"),
        part("1", false, Some("ISO-8859-2"), "QUOTED-PRINTABLE", 2048)
    );
    // A 3 MiB message: 2 KiB of text and an inline image.
    assert_eq!(
        text_of(&format!(
            "((\"TEXT\" \"PLAIN\" (\"CHARSET\" \"UTF-8\") NIL NIL \"7BIT\" 2048 40){IMAGE} \"MIXED\")"
        )),
        part("1", false, Some("UTF-8"), "7BIT", 2048)
    );
    // text/plain wins over an earlier text/html; nested parts get dots.
    assert_eq!(
        text_of(&format!(
            "(((\"TEXT\" \"HTML\" NIL NIL NIL \"BASE64\" 10 1)(\"TEXT\" \"PLAIN\" NIL NIL NIL \"BASE64\" 20 1) \"ALTERNATIVE\"){IMAGE} \"MIXED\")"
        )),
        part("1.2", false, None, "BASE64", 20)
    );
    // Only HTML: that is the text.
    assert_eq!(
        text_of(&format!(
            "(((\"TEXT\" \"HTML\" (\"CHARSET\" \"Shift_JIS\") NIL NIL \"8BIT\" 10 1){IMAGE} \"RELATED\")(\"APPLICATION\" \"PDF\" NIL NIL NIL \"BASE64\" 4 NIL (\"ATTACHMENT\" NIL) NIL) \"MIXED\")"
        )),
        part("1.1", true, Some("Shift_JIS"), "8BIT", 10)
    );
}

/// Tricky inputs: text only in an attachment, images only, an attached
/// message or a calendar have no text to index; an encrypted message
/// has none either, whatever text parts its structure claims.
#[test]
fn messages_without_readable_text_say_so() {
    for structure in [
        format!("((\"TEXT\" \"PLAIN\" (\"NAME\" \"notes.txt\") NIL NIL \"7BIT\" 5 1 NIL (\"ATTACHMENT\" (\"FILENAME\" \"notes.txt\")) NIL){IMAGE} \"MIXED\")"),
        IMAGE.to_string(),
        "(\"TEXT\" \"CALENDAR\" (\"METHOD\" \"REQUEST\") NIL NIL \"7BIT\" 5 1)".into(),
        "(\"MESSAGE\" \"RFC822\" NIL NIL NIL \"7BIT\" 50 (NIL \"Hi\" NIL NIL NIL NIL NIL NIL NIL NIL) (\"TEXT\" \"PLAIN\" NIL NIL NIL \"7BIT\" 5 1) 3)".into(),
    ] {
        assert_eq!(text_of(&structure), TextLocation::NoText, "{structure}");
    }
    for structure in [
        "((\"APPLICATION\" \"PGP-ENCRYPTED\" NIL NIL NIL \"7BIT\" 10)(\"APPLICATION\" \"OCTET-STREAM\" NIL NIL NIL \"7BIT\" 900) \"ENCRYPTED\" (\"PROTOCOL\" \"application/pgp-encrypted\" \"BOUNDARY\" \"b\"))",
        // The protocol parameter missing: still RFC 1847 encrypted.
        "((\"TEXT\" \"PLAIN\" NIL NIL NIL \"7BIT\" 10 1)(\"TEXT\" \"PLAIN\" NIL NIL NIL \"7BIT\" 900 9) \"ENCRYPTED\")",
        "(\"APPLICATION\" \"PKCS7-MIME\" (\"SMIME-TYPE\" \"enveloped-data\") NIL NIL \"BASE64\" 900)",
        // RFC 8551 §3.2.1: often sent with `filename=smime.p7m`.
        "(\"APPLICATION\" \"PKCS7-MIME\" (\"NAME\" \"smime.p7m\") NIL NIL \"BASE64\" 900 NIL (\"ATTACHMENT\" (\"FILENAME\" \"smime.p7m\")) NIL)",
        "((\"APPLICATION\" \"X-PKCS7-MIME\" NIL NIL NIL \"BASE64\" 900)(\"TEXT\" \"PLAIN\" NIL NIL NIL \"7BIT\" 10 1) \"MIXED\")",
    ] {
        assert_eq!(text_of(structure), TextLocation::Encrypted, "{structure}");
    }
}

/// An encrypted file attached after readable text leaves the text
/// readable: only encrypted content the reader opens as the message hides
/// it.
#[test]
fn an_encrypted_attachment_leaves_the_text_readable() {
    for attached in [
        "(\"APPLICATION\" \"PKCS7-MIME\" (\"NAME\" \"contract.p7m\") NIL NIL \"BASE64\" 900 NIL (\"ATTACHMENT\" (\"FILENAME\" \"contract.p7m\")) NIL)",
        "(\"APPLICATION\" \"X-PKCS7-MIME\" NIL NIL NIL \"BASE64\" 900)",
    ] {
        assert_eq!(
            text_of(&format!(
                "((\"TEXT\" \"PLAIN\" NIL NIL NIL \"7BIT\" 10 1){attached} \"MIXED\")"
            )),
            part("1", false, None, "7BIT", 10),
            "{attached}"
        );
    }
}

/// The text is the first part a reader shows; only inside one
/// `multipart/alternative` does its `text/plain` version win over its
/// `text/html` one (RFC 2046 §5.1.4: the same content).
#[test]
fn plain_wins_over_html_only_as_its_alternative() {
    assert_eq!(
        text_of(
            "((\"TEXT\" \"PLAIN\" NIL NIL NIL \"7BIT\" 10 1)(\"TEXT\" \"HTML\" NIL NIL NIL \"7BIT\" 20 1) \"ALTERNATIVE\")"
        ),
        part("1", false, None, "7BIT", 10)
    );
    // An HTML version beside a related image is still the same text.
    assert_eq!(
        text_of(&format!(
            "((\"TEXT\" \"PLAIN\" NIL NIL NIL \"7BIT\" 10 1)((\"TEXT\" \"HTML\" NIL NIL NIL \"7BIT\" 20 1){IMAGE} \"RELATED\") \"ALTERNATIVE\")"
        )),
        part("1", false, None, "7BIT", 10)
    );
}

/// #2071 review: the full parse reads every text part it shows (#1610)
/// and checks them all for armour (#526), so a message with more than one
/// text beside another (not its alternative version) is `Several`: a list
/// footer after the body, a note before an inline PGP block.
#[test]
fn text_beside_more_text_is_several() {
    const PLAIN: &str = "(\"TEXT\" \"PLAIN\" NIL NIL NIL \"7BIT\" 10 1)";
    const INLINE: &str = "(\"TEXT\" \"PLAIN\" NIL NIL NIL \"7BIT\" 20 1 NIL (\"INLINE\" NIL) NIL)";
    const HTML: &str = "(\"TEXT\" \"HTML\" NIL NIL NIL \"7BIT\" 30 1)";
    for structure in [
        format!("({PLAIN}{INLINE} \"MIXED\")"),
        format!("({HTML}{INLINE} \"MIXED\")"),
        // A plain part outside the HTML's alternative is not its version.
        format!("(({HTML}{IMAGE} \"ALTERNATIVE\"){INLINE} \"MIXED\")"),
        format!("(({PLAIN}{HTML} \"ALTERNATIVE\"){INLINE} \"MIXED\")"),
        // Two parts in one branch of an alternative are both shown.
        format!("(({PLAIN}{INLINE} \"MIXED\"){HTML} \"ALTERNATIVE\")"),
    ] {
        assert_eq!(text_of(&structure), TextLocation::Several, "{structure}");
    }
}

/// #2071 review: a `multipart/encrypted` after readable text (a forwarded
/// or partly encrypted message) leaves that text readable; only one the
/// reader opens as the message hides it (RFC 1847 §2.2).
#[test]
fn encrypted_content_after_the_text_leaves_it_readable() {
    const ENCRYPTED: &str = "((\"APPLICATION\" \"PGP-ENCRYPTED\" NIL NIL NIL \"7BIT\" 10)(\"APPLICATION\" \"OCTET-STREAM\" NIL NIL NIL \"7BIT\" 900) \"ENCRYPTED\" (\"PROTOCOL\" \"application/pgp-encrypted\" \"BOUNDARY\" \"b\"))";
    const PLAIN: &str = "(\"TEXT\" \"PLAIN\" NIL NIL NIL \"7BIT\" 10 1)";
    assert_eq!(
        text_of(&format!("({PLAIN}{ENCRYPTED} \"MIXED\")")),
        part("1", false, None, "7BIT", 10)
    );
    // Deeper, still after the text.
    assert_eq!(
        text_of(&format!(
            "({PLAIN}({ENCRYPTED}{IMAGE} \"MIXED\") \"MIXED\")"
        )),
        part("1", false, None, "7BIT", 10)
    );
    // First, it is the message.
    assert_eq!(
        text_of(&format!("({ENCRYPTED}{PLAIN} \"MIXED\")")),
        TextLocation::Encrypted
    );
}

/// A charset or encoding that doesn't read as a name is not kept: it is
/// the sender's text and goes into a header we build (#2052).
#[test]
fn odd_charset_and_encoding_labels_are_dropped() {
    let long = "A".repeat(super::fetch::MAX_LABEL + 1);
    assert_eq!(
        text_of(&format!(
            "(\"TEXT\" \"PLAIN\" (\"CHARSET\" \"utf-8\\\"; x=y\") NIL NIL \"{long}\" 7 1)"
        )),
        TextLocation::Part(TextPart {
            section: "1".into(),
            html: false,
            charset: None,
            encoding: None,
            size: 7,
        })
    );
}

/// `BODY[1.2]<0>` answers one part; `BODY[1.TEXT]` and `BODY[HEADER]` are
/// not a part's body.
#[test]
fn one_part_s_body_is_read_with_its_number() {
    let Untagged::Fetch(d) = fetch("* 1 FETCH (UID 7 BODY[1.2]<0> {5}\r\nhello)\r\n") else {
        panic!("expected FETCH");
    };
    assert_eq!(d.part_body, Some(("1.2".to_string(), b"hello".to_vec())));
    for key in [
        "BODY[1.TEXT]",
        "BODY[HEADER]",
        "BODY[1.]",
        "BODY[.1]",
        "BODY[TEXT]",
    ] {
        let Untagged::Fetch(d) = fetch(&format!("* 1 FETCH (UID 7 {key} {{5}}\r\nhello)\r\n"))
        else {
            panic!("expected FETCH: {key}");
        };
        assert_eq!(d.part_body, None, "{key}");
    }
}

// #2278: the client only asks for origin 0, so a reply with another origin
// is read past, never taken as the start of the body.
#[test]
fn body_from_a_non_zero_origin_is_read_past() {
    let Untagged::Fetch(d) = fetch("* 1 FETCH (UID 7 BODY[]<500> {3}\r\nabc)\r\n") else {
        panic!("expected FETCH");
    };
    assert_eq!(d.uid, Some(7));
    assert_eq!(d.body, None);
    // Other items around it are kept.
    let Untagged::Fetch(d) = fetch(
        "* 1 FETCH (UID 7 BODY[]<18446744073709551616> {3}\r\nabc FLAGS (\\Seen) MODSEQ (5))\r\n",
    ) else {
        panic!("expected FETCH");
    };
    assert_eq!((d.uid, d.body, d.modseq), (Some(7), None, Some(5)));
    assert_eq!(d.flags, Some(vec!["\\Seen".to_string()]));
    // Mixed case is upper-cased first.
    let Untagged::Fetch(d) = fetch("* 1 FETCH (UID 7 body[]<500> {3}\r\nabc)\r\n") else {
        panic!("expected FETCH");
    };
    assert_eq!(d.body, None);
    // Origin 0 first, then a fragment: the fragment doesn't overwrite it.
    let Untagged::Fetch(d) =
        fetch("* 1 FETCH (UID 7 BODY[] {3}\r\nabc BODY[]<500> {3}\r\nxyz)\r\n")
    else {
        panic!("expected FETCH");
    };
    assert_eq!(d.body, Some(b"abc".to_vec()));
}

#[test]
fn body_from_origin_zero_is_kept() {
    for origin in ["<0>", "<00>", "<000>", ""] {
        let Untagged::Fetch(d) = fetch(&format!(
            "* 1 FETCH (UID 7 BODY[]{origin} {{3}}\r\nabc)\r\n"
        )) else {
            panic!("expected FETCH: {origin}");
        };
        assert_eq!(d.body, Some(b"abc".to_vec()), "{origin}");
    }
    let Untagged::Fetch(d) = fetch("* 1 FETCH (UID 7 BODY[]<0> NIL)\r\n") else {
        panic!("expected FETCH");
    };
    assert_eq!(d.body, None);
}

#[test]
fn one_part_from_a_non_zero_origin_is_read_past() {
    let Untagged::Fetch(d) = fetch("* 1 FETCH (UID 7 BODY[1.2]<500> {5}\r\nhello)\r\n") else {
        panic!("expected FETCH");
    };
    assert_eq!((d.uid, d.part_body), (Some(7), None));
}

#[test]
fn header_fields_from_a_non_zero_origin_are_read_past() {
    let line = |origin: &str| {
        format!("* 1 FETCH (UID 7 BODY[HEADER.FIELDS (SUBJECT)]{origin} {{8}}\r\nSubj: x\n)\r\n")
    };
    let Untagged::Fetch(d) = fetch(&line("<5>")) else {
        panic!("expected FETCH");
    };
    assert_eq!((d.uid, d.header_fields), (Some(7), None));
    for origin in ["", "<0>"] {
        let Untagged::Fetch(d) = fetch(&line(origin)) else {
            panic!("expected FETCH: {origin}");
        };
        assert_eq!(d.header_fields, Some(b"Subj: x\n".to_vec()), "{origin}");
    }
}

#[test]
fn an_origin_without_digits_or_end_is_malformed() {
    for key in ["BODY[]<>", "BODY[]<5", "BODY[]<x>"] {
        assert_eq!(
            fetch(&format!("* 1 FETCH (UID 7 {key} {{3}}\r\nabc)\r\n")),
            Untagged::FetchMalformed { uid: Some(7) },
            "{key}"
        );
    }
}

#[test]
fn a_long_origin_does_not_grow_the_key() {
    let digits = "9".repeat(100_000);
    let input = format!("BODY[]<{digits}> ");
    let mut cursor = Cursor {
        buf: input.as_bytes(),
        pos: 0,
    };
    let key = cursor.fetch_key().expect("parses");
    assert_eq!(key, format!("BODY[]<{}>", "9".repeat(20)));
    assert_eq!(cursor.pos, input.len() - 1);
    let mut cursor = Cursor {
        buf: b"BODY[]<0018446744073709551616> ",
        pos: 0,
    };
    assert_eq!(
        cursor.fetch_key().expect("parses"),
        "BODY[]<18446744073709551616>"
    );
    // A whole response under the line limit, with a long origin.
    let digits = "9".repeat(1000);
    let Untagged::Fetch(d) = fetch(&format!(
        "* 1 FETCH (UID 7 BODY[]<{digits}> {{3}}\r\nabc)\r\n"
    )) else {
        panic!("expected FETCH");
    };
    assert_eq!((d.uid, d.body), (Some(7), None));
}

#[test]
fn a_nul_in_a_literal_is_still_read() {
    let Untagged::Fetch(d) = fetch("* 1 FETCH (UID 7 BODY[] {3}\r\na\0b)\r\n") else {
        panic!("expected FETCH");
    };
    assert_eq!(d.body, Some(b"a\0b".to_vec()));
}

// ---- #2465: a NUL in a quoted string -----------------------------------

fn list_name(line: &[u8]) -> Result<(Option<char>, Vec<u8>), String> {
    match parse_response(line) {
        Ok((Response::Untagged(Untagged::List(item)), used)) if used == line.len() => {
            Ok((item.delimiter, item.name))
        }
        other => Err(format!("{other:?}")),
    }
}

#[test]
fn a_nul_in_a_quoted_list_name_is_kept_for_the_session_to_skip() {
    // RFC 9051 §9 leaves NUL out of QUOTED-CHAR. The line still parses, but
    // the name keeps its NUL so `list_folders` skips the entry rather than
    // read `"IN\0BOX"` as `INBOX` (#2476 review).
    assert_eq!(
        list_name(b"* LIST () \"/\" \"a\0b\"\r\n"),
        Ok((Some('/'), b"a\0b".to_vec()))
    );
    for (quoted, name) in [
        (&b"\"\0ab\""[..], &b"\0ab"[..]),
        (b"\"ab\0\"", b"ab\0"),
        (b"\"\0\"", b"\0"),
        (b"\"IN\0BOX\"", b"IN\0BOX"),
        (b"\"a\\\\\0b\"", b"a\\\0b"),
        (b"\"a\0\\\"b\"", b"a\0\"b"),
    ] {
        let mut line = b"* LIST () \"/\" ".to_vec();
        line.extend_from_slice(quoted);
        line.extend_from_slice(b"\r\n");
        assert_eq!(
            list_name(&line),
            Ok((Some('/'), name.to_vec())),
            "{quoted:?}"
        );
    }
    // A literal is not `quoted`: its bytes are the server's, a NUL too.
    assert_eq!(
        list_name(b"* LIST () \"/\" {3}\r\na\0b\r\n"),
        Ok((Some('/'), b"a\0b".to_vec()))
    );
    // `\` before a NUL is no escape (only `\\` and `\"` are): still an error.
    assert!(parse_response(b"* LIST () \"/\" \"a\\\0b\"\r\n").is_err());
    // CR and LF are still refused.
    assert!(parse_response(b"* LIST () \"/\" \"a\rb\"\r\n").is_err());
}

#[test]
fn a_nul_delimiter_is_read_as_nil() {
    assert_eq!(
        list_name(b"* LIST () \"\0\" INBOX\r\n"),
        Ok((None, b"INBOX".to_vec()))
    );
    let ns = match parse_response(b"* NAMESPACE ((\"\" \"\0\")) NIL NIL\r\n") {
        Ok((Response::Untagged(Untagged::Namespace { personal }), _)) => personal,
        other => panic!("{other:?}"),
    };
    assert_eq!(ns, Some((Vec::new(), None)));
}

#[test]
fn a_nul_in_a_namespace_prefix_is_dropped() {
    let ns = match parse_response(b"* NAMESPACE ((\"IN\0BOX.\" \".\")) NIL NIL\r\n") {
        Ok((Response::Untagged(Untagged::Namespace { personal }), _)) => personal,
        other => panic!("{other:?}"),
    };
    assert_eq!(ns, Some((b"INBOX.".to_vec(), Some('.'))));
}

#[test]
fn a_nul_in_an_envelope_is_dropped_and_the_message_kept() {
    let env = "ENVELOPE (\"Wed, 24 Nov 2026 10:46:51 +0000\" \"H\0i\" ((\"A\0n\" NIL \"a\" \"example.org\")) NIL NIL ((NIL NIL \"b\" \"example.net\")) NIL NIL NIL \"<1\0@example.org>\")";
    let line = format!(
        "* 3 FETCH (UID 7 {env} BODYSTRUCTURE (\"APPLICATION\" \"PDF\" (\"NAME\" \"a\0.pdf\") NIL NIL \"BASE64\" 4 NIL (\"ATTACHMENT\" (\"FILENAME\" \"b\0.pdf\")) NIL))\r\n"
    );
    let Untagged::Fetch(d) = fetch(&line) else {
        panic!("expected FETCH, not FetchMalformed");
    };
    let env = d.envelope.expect("envelope");
    assert_eq!(env.subject.as_deref(), Some(&b"Hi"[..]));
    assert_eq!(
        env.from.first().and_then(|a| a.name.clone()),
        Some(b"An".to_vec())
    );
    assert_eq!(env.message_id.as_deref(), Some(&b"<1@example.org>"[..]));
    let names = d.attachment_names.expect("names");
    assert_eq!(names.len(), 1);
    assert_eq!(
        names[0].filename,
        [("filename".to_string(), b"b.pdf".to_vec())]
    );
    assert_eq!(names[0].name, [("name".to_string(), b"a.pdf".to_vec())]);
}

#[test]
fn a_nul_in_quoted_message_data_is_kept() {
    // BODY[] and HEADER.FIELDS are the message's own bytes: kept as sent.
    let Untagged::Fetch(d) = fetch("* 1 FETCH (UID 7 BODY[] \"a\0b\")\r\n") else {
        panic!("expected FETCH");
    };
    assert_eq!(d.body.as_deref(), Some(&b"a\0b"[..]));
    let Untagged::Fetch(d) =
        fetch("* 1 FETCH (UID 7 BODY[HEADER.FIELDS (REFERENCES)] \"X: a\0b\")\r\n")
    else {
        panic!("expected FETCH");
    };
    assert_eq!(d.header_fields.as_deref(), Some(&b"X: a\0b"[..]));
    // INTERNALDATE is text: its NUL goes.
    let Untagged::Fetch(d) =
        fetch("* 1 FETCH (UID 7 INTERNALDATE \"24-Nov-2026 10:46:51 +0000\0\")\r\n")
    else {
        panic!("expected FETCH");
    };
    assert_eq!(
        d.internal_date.as_deref(),
        Some("24-Nov-2026 10:46:51 +0000")
    );
}

proptest! {
    #[test]
    fn a_quoted_list_name_is_read_as_sent(name in proptest::collection::vec(
        prop_oneof![Just(0u8), 0x20u8..0x7f], 0..40)
    ) {
        let mut line = b"* LIST () \"/\" \"".to_vec();
        for b in &name {
            if *b == b'"' || *b == b'\\' {
                line.push(b'\\');
            }
            line.push(*b);
        }
        line.extend_from_slice(b"\"\r\n");
        prop_assert_eq!(list_name(&line), Ok((Some('/'), name)));
    }
}
