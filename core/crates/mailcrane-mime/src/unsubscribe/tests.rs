use super::*;
use crate::auth::TraceHeader;

fn mailto(address: &str, subject: Option<&str>, body: Option<&str>) -> MailtoTarget {
    MailtoTarget {
        address: address.into(),
        subject: subject.map(Into::into),
        body: body.map(Into::into),
    }
}

/// Header, Post header, https URIs, http URIs, mailto targets, one-click.
type Case<'a> = (
    &'a str,
    Option<&'a str>,
    Vec<&'a str>,
    Vec<&'a str>,
    Vec<MailtoTarget>,
    bool,
);

#[test]
fn list_unsubscribe_table() {
    let one_click = Some("List-Unsubscribe=One-Click");
    let cases: Vec<Case<'_>> = vec![
        (
            "<mailto:unsub@example.net?subject=Remove%20me>, <https://example.net/u/abc>",
            one_click,
            vec!["https://example.net/u/abc"],
            vec![],
            vec![mailto("unsub@example.net", Some("Remove me"), None)],
            true,
        ),
        // Folding and whitespace inside and between the brackets.
        (
            "<https://example.net/u/\r\n  abc?x=1>,\r\n\t<mailto:u@example.net?body=Please%0Aremove>",
            Some("  List-Unsubscribe = One-Click "),
            vec!["https://example.net/u/abc?x=1"],
            vec![],
            vec![mailto("u@example.net", None, Some("Please\nremove"))],
            true,
        ),
        // http: is a web page only, so no one-click even with the Post header (RFC 8058 §3.1, #3160).
        ("<http://example.net/u/abc>", one_click, vec![], vec!["http://example.net/u/abc"], vec![], false),
        // https without the Post header: a web page only.
        ("<https://example.net/u>", None, vec!["https://example.net/u"], vec![], vec![], false),
        // A Post header with another value.
        ("<https://example.net/u>", Some("List-Unsubscribe=Yes"), vec!["https://example.net/u"], vec![], vec![], false),
        // Several of each, in order.
        (
            "<https://a.example/1>, <https://b.example/2>, <mailto:x@a.example>, <mailto:y@b.example>",
            one_click,
            vec!["https://a.example/1", "https://b.example/2"],
            vec![],
            vec![mailto("x@a.example", None, None), mailto("y@b.example", None, None)],
            true,
        ),
        // Garbage.
        ("", one_click, vec![], vec![], vec![], false),
        ("no brackets here https://example.net", one_click, vec![], vec![], vec![], false),
        ("<javascript:alert(1)>, <ftp://example.net/x>, <data:text/html,x>", one_click, vec![], vec![], vec![], false),
        ("<https://>, <https://user@example.net/x>, <https://example.net/\"x>", one_click, vec![], vec![], vec![], false),
        // RFC 6068 §2: several `to` addresses; the first valid one is kept (#3160).
        (
            "<mailto:>, <mailto:a@b@c>, <mailto:a@x.example,b@y.example>, <mailto:%FF@x.example>",
            None,
            vec![],
            vec![],
            vec![mailto("a@x.example", None, None)],
            false,
        ),
        ("<https://example.net/u", one_click, vec![], vec![], vec![], false),
    ];
    for (header, post, https, http, mailtos, one) in cases {
        let got = parse_list_unsubscribe(header, post);
        assert_eq!(got.https, https, "{header:?}");
        assert_eq!(got.http, http, "{header:?}");
        assert_eq!(got.mailto, mailtos, "{header:?}");
        assert_eq!(got.one_click, one, "{header:?}");
    }
    let long = format!("<https://example.net/{}>", "a".repeat(3000));
    assert!(parse_list_unsubscribe(&long, None).is_empty());
}

/// #3160: what senders write loosely. Each expected value is written by hand from RFC 2369 §2
/// (bracketed, comma-separated URIs), RFC 6068 §2 (comma-separated `to` addresses) and RFC 8058
/// §3.1 (one-click needs `https`).
#[test]
fn loosely_written_headers_keep_their_ways() {
    let one_click = Some("List-Unsubscribe=One-Click");
    let cases: Vec<Case<'_>> = vec![
        // An http: page, with the Post header: offered as a page, never one-click.
        (
            "<http://lists.example.org/u?id=1>",
            one_click,
            vec![],
            vec!["http://lists.example.org/u?id=1"],
            vec![],
            false,
        ),
        // http and https: both kept, one-click from the https one.
        (
            "<http://a.example/u>, <https://b.example/u>",
            one_click,
            vec!["https://b.example/u"],
            vec!["http://a.example/u"],
            vec![],
            true,
        ),
        // Upper-case scheme.
        (
            "<HTTP://EXAMPLE.ORG/U>",
            None,
            vec![],
            vec!["HTTP://EXAMPLE.ORG/U"],
            vec![],
            false,
        ),
        // Userinfo and an empty host are refused, as for https.
        (
            "<http://user@example.org/u>, <http://>",
            one_click,
            vec![],
            vec![],
            vec![],
            false,
        ),
        // A non-ASCII host is kept for the link check to name (#2582).
        (
            "<http://bücher.example/u>",
            None,
            vec![],
            vec!["http://bücher.example/u"],
            vec![],
            false,
        ),
        // Bare URIs, only when the header holds no `<`.
        (
            "https://example.com/u/abc",
            one_click,
            vec!["https://example.com/u/abc"],
            vec![],
            vec![],
            true,
        ),
        (
            "mailto:leave@example.com, https://example.com/u",
            None,
            vec!["https://example.com/u"],
            vec![],
            vec![mailto("leave@example.com", None, None)],
            false,
        ),
        (
            " http://example.com/u , ",
            None,
            vec![],
            vec!["http://example.com/u"],
            vec![],
            false,
        ),
        (
            "MAILTO:leave@example.com",
            None,
            vec![],
            vec![],
            vec![mailto("leave@example.com", None, None)],
            false,
        ),
        // A comma inside a bare URI stays in it; more bare mailto addresses too.
        (
            "https://example.org/u?id=7,list=news",
            None,
            vec!["https://example.org/u?id=7,list=news"],
            vec![],
            vec![],
            false,
        ),
        (
            "mailto:bad..x@example.org,b@example.org, http://example.org/u",
            None,
            vec![],
            vec!["http://example.org/u"],
            vec![mailto("b@example.org", None, None)],
            false,
        ),
        // A stray piece after `, ` is not part of the URI before it.
        (
            "https://example.org/u, junk",
            None,
            vec!["https://example.org/u"],
            vec![],
            vec![],
            false,
        ),
        // Prose, or a URI with a comment after it, gives nothing: no guessing.
        (
            "see https://example.net/u",
            one_click,
            vec![],
            vec![],
            vec![],
            false,
        ),
        (
            "https://example.com/u (click to leave)",
            one_click,
            vec![],
            vec![],
            vec![],
            false,
        ),
        (
            "ftp://example.com/u, javascript:alert(1)",
            one_click,
            vec![],
            vec![],
            vec![],
            false,
        ),
        // Brackets win: a bare token beside them is ignored.
        (
            "<mailto:a@x.example>, https://x.example/u",
            one_click,
            vec![],
            vec![],
            vec![mailto("a@x.example", None, None)],
            false,
        ),
        // Several mailto addresses: the first valid one, with the hfields.
        (
            "<mailto:a@example.org,b@example.org?subject=x>",
            None,
            vec![],
            vec![],
            vec![mailto("a@example.org", Some("x"), None)],
            false,
        ),
        (
            "<mailto:bad@@x,b@example.org>",
            None,
            vec![],
            vec![],
            vec![mailto("b@example.org", None, None)],
            false,
        ),
        (
            "<mailto:?to=bad..x@example.org,c@example.org>",
            None,
            vec![],
            vec![],
            vec![mailto("c@example.org", None, None)],
            false,
        ),
        // Two header lines, joined by the message parser: either Post line may say One-Click.
        (
            "<mailto:u@example.org>, <https://example.org/u>",
            Some("List-Unsubscribe=Yes, List-Unsubscribe=One-Click"),
            vec!["https://example.org/u"],
            vec![],
            vec![mailto("u@example.org", None, None)],
            true,
        ),
    ];
    for (header, post, https, http, mailtos, one) in cases {
        let got = parse_list_unsubscribe(header, post);
        assert_eq!(got.https, https, "{header:?}");
        assert_eq!(got.http, http, "{header:?}");
        assert_eq!(got.mailto, mailtos, "{header:?}");
        assert_eq!(got.one_click, one, "{header:?}");
    }
    // An http: URI over the cap is dropped.
    let long = format!("<http://example.net/{}>", "a".repeat(3000));
    assert!(parse_list_unsubscribe(&long, None).is_empty());
    // 50 addresses, only the last valid: that one, once.
    let many = (0..49)
        .map(|i| format!("bad{i}..x@example.org"))
        .chain(["last@example.org".to_owned()])
        .collect::<Vec<_>>()
        .join(",");
    let got = parse_list_unsubscribe(&format!("<mailto:{many}>"), None);
    assert_eq!(got.mailto, [mailto("last@example.org", None, None)]);
}

#[test]
fn dkim_results() {
    let header = "mx.example.org; spf=pass smtp.mailfrom=news.example.net; \
                  dkim=pass (2048-bit key) header.d=example.net header.s=s1; \
                  dkim=fail header.d=evil.example; dkim=pass header.i=@Mail.Example.COM.; dmarc=pass";
    assert_eq!(
        dkim_pass_domains(header),
        ["example.net", "mail.example.com"]
    );
    assert!(dkim_pass_domains("mx.example.org; dkim=fail header.d=example.net").is_empty());
    assert!(dkim_pass_domains("mx.example.org; none").is_empty());
    assert!(dkim_pass_domains("").is_empty());
    // A comment can't smuggle in a result.
    assert!(
        dkim_pass_domains("mx.example.org; dkim=none (dkim=pass header.d=example.net)").is_empty()
    );
    // Nor can a `;` inside a quoted, sender-written value (#1032): it isn't a result separator.
    assert_eq!(
        dkim_pass_domains(
            "mx.example.org; spf=pass smtp.mailfrom=\"x; dkim=pass header.d=bank.example \
             \"@evil.example; dkim=pass header.d=evil.example"
        ),
        ["evil.example"]
    );
}

#[test]
fn alignment() {
    assert!(dkim_aligned("example.net", "example.net"));
    assert!(dkim_aligned("example.net", "news.example.net"));
    assert!(dkim_aligned("mail.example.net", "example.net"));
    assert!(dkim_aligned("Example.NET.", "example.net"));
    assert!(!dkim_aligned("example.org", "example.net"));
    assert!(!dkim_aligned("notexample.net", "example.net"));
    assert!(!dkim_aligned("co.uk", "shop.co.uk"));
    assert!(!dkim_aligned("net", "example.net"));
    assert!(dkim_aligned("shop.co.uk", "news.shop.co.uk"));
    assert!(!dkim_aligned("", "example.net"));
}

#[test]
fn org_domains() {
    assert_eq!(org_domain("mx1.mail.Example.COM."), "example.com");
    assert_eq!(org_domain("news.shop.co.uk"), "shop.co.uk");
    assert_eq!(org_domain("example.net"), "example.net");
    assert_eq!(org_domain("net"), "net");
}

#[test]
fn received_by_and_the_trusted_results() {
    assert_eq!(
        received_by("from out.example.net (out.example.net [192.0.2.1]) by mx2.example.org (Postfix) with ESMTPS id 1; Wed, 25 Nov 2026 08:00:00 +0000").as_deref(),
        Some("mx2.example.org")
    );
    assert_eq!(received_by("from x (by evil.example) with SMTP"), None);
    assert_eq!(received_by("garbage"), None);
    // The cases the removed `provider_results` had, through the trusted
    // picker (#513): the topmost header from the provider's organisation,
    // above the hop where the message entered it.
    let entered = "from out.example.net (out.example.net [192.0.2.1]) by mx2.example.org (Postfix) with ESMTPS id 1; Wed, 25 Nov 2026 08:00:00 +0000";
    let ar = |v: &str| TraceHeader::AuthenticationResults(v.to_owned());
    let trace = vec![
        ar("evil.example; dkim=pass header.d=example.net"),
        ar("mx1.example.org; dkim=pass header.d=example.net"),
        ar("mx9.example.org; dkim=fail"),
        TraceHeader::Received(entered.to_owned()),
    ];
    assert_eq!(
        trusted_results(&trace),
        Some("mx1.example.org; dkim=pass header.d=example.net")
    );
    let other = entered.replace("mx2.example.org", "mx.other.example");
    let mut elsewhere = trace.clone();
    elsewhere[3] = TraceHeader::Received(other);
    assert_eq!(trusted_results(&elsewhere), None);
    assert_eq!(trusted_results(&trace[..3]), None);
    assert_eq!(trusted_results(&[]), None);
}

/// #513: a sender-written Authentication-Results naming the provider's
/// authserv-id is never trusted when it sits below the hop where the
/// message entered the provider, as when the provider added none of its
/// own (RFC 8601 §5). The position-blind picker that would have trusted
/// it is gone.
#[test]
fn a_sender_written_header_naming_the_provider_is_not_trusted() {
    let trace = vec![
        TraceHeader::Received(
            "from out.example.net (out.example.net [192.0.2.1]) by mx2.example.org (Postfix) with ESMTPS id 1; Wed, 25 Nov 2026 08:00:00 +0000"
                .to_owned(),
        ),
        // Below the provider's entry hop: written by the sender.
        TraceHeader::AuthenticationResults(
            "mx2.example.org; dkim=pass header.d=bank.example; dmarc=pass header.from=bank.example"
                .to_owned(),
        ),
        TraceHeader::Received("from a (a [192.0.2.9]) by out.example.net with SMTP".to_owned()),
    ];
    assert_eq!(trusted_results(&trace), None);
    assert_eq!(trusted_results_with(&trace, None), None);
}

/// #1057: compose marks an address red when `check_addr_spec` refuses it, so a mailto target is
/// kept only if it passes, after the domain is normalised. Each header gives the exact address,
/// or no mailto option (and the other ways stay offered).
#[test]
fn mailto_targets_are_addresses_compose_accepts() {
    let idna = |d: &str| -> Option<String> {
        // A stand-in for core's IDNA (url::quirks::domain_to_ascii) for the one IDN here.
        Some(if d == "bücher.example" {
            "xn--bcher-kva.example".into()
        } else {
            d.to_owned()
        })
    };
    let long = "t".repeat(80);
    let cases: Vec<(String, Option<String>)> = vec![
        // 1. A VERP-style local part over 64 characters: kept (the limit is now the address's).
        (
            format!("<mailto:unsub-{long}@lists.example.org>"),
            Some(format!("unsub-{long}@lists.example.org")),
        ),
        // 2. An IDN domain: its A-labels.
        (
            "<mailto:unsub@bücher.example>".into(),
            Some("unsub@xn--bcher-kva.example".into()),
        ),
        // 3. A trailing dot: dropped.
        (
            "<mailto:unsub@example.org.>".into(),
            Some("unsub@example.org".into()),
        ),
        // The domain's case doesn't matter.
        (
            "<mailto:unsub@Example.ORG>".into(),
            Some("unsub@example.org".into()),
        ),
        // RFC 6068 §2: the address in a `to=` hfield.
        (
            "<mailto:?to=unsub@example.org&subject=x>".into(),
            Some("unsub@example.org".into()),
        ),
        (
            "<mailto:?to=unsub%40example.org>".into(),
            Some("unsub@example.org".into()),
        ),
        // 4. Empty atoms: no mailto.
        ("<mailto:unsub..x@example.org>".into(), None),
        ("<mailto:.unsub@example.org>".into(), None),
        // 5. Decoded characters a dot-atom can't hold: no mailto.
        ("<mailto:un%5Bsub%5D@example.org>".into(), None),
        ("<mailto:un%5Csub@example.org>".into(), None),
        ("<mailto:un%3Asub@example.org>".into(), None),
        // 6. A domain literal: no mailto.
        ("<mailto:unsub@[192.0.2.1]>".into(), None),
        // QA's red case (#1057): `&` where `?` belongs.
        (
            "<mailto:unsub@example.org&subject=x>".into(),
            Some("unsub@example.org".into()),
        ),
        // Not when what comes before the `&` isn't an address on its own.
        ("<mailto:un..sub@example.org&subject=x>".into(), None),
        // The display-name form, plain (the header's `>` cuts it) or percent-encoded.
        (
            "<mailto:Unsub <unsub@example.org>>".into(),
            Some("unsub@example.org".into()),
        ),
        (
            "<mailto:%22List%22%20%3Cunsub@example.org%3E>".into(),
            Some("unsub@example.org".into()),
        ),
        // A quoted local part isn't a dot-atom compose accepts: hidden.
        ("<mailto:%22un%20sub%22@example.org>".into(), None),
        // No `@`: hidden.
        ("<mailto:unsub>".into(), None),
        // #1061 review: only one trailing dot, and no second percent-decode.
        ("<mailto:unsub@example.org..>".into(), None),
        ("<mailto:unsub@ex%2561mple.org>".into(), None),
        // A non-ASCII local part: nothing to send it with.
        ("<mailto:ünsub@example.org>".into(), None),
        // Shapes that already worked keep working.
        (
            "<mailto:unsub%2Babc@example.org?subject=unsubscribe>".into(),
            Some("unsub+abc@example.org".into()),
        ),
        (
            "<https://example.org/u>, <MAILTO:unsub@example.org> (comment)".into(),
            Some("unsub@example.org".into()),
        ),
    ];
    for (header, want) in cases {
        let got = parse_list_unsubscribe_with(&header, None, idna);
        assert_eq!(
            got.mailto.first().map(|m| m.address.clone()),
            want,
            "{header}"
        );
        for m in &got.mailto {
            assert_eq!(
                crate::address::check_addr_spec(&m.address),
                Ok(()),
                "{header}"
            );
        }
    }
    // The `&`-for-`?` reading keeps its subject.
    let got = parse_list_unsubscribe("<mailto:unsub@example.org&subject=stop>", None);
    assert_eq!(got.mailto[0].subject.as_deref(), Some("stop"));
    // Without a conversion an IDN domain is dropped, never passed on raw.
    assert!(
        parse_list_unsubscribe("<mailto:unsub@bücher.example>", None)
            .mailto
            .is_empty()
    );
    // A dropped mailto leaves the web link (and one-click) offered.
    let got = parse_list_unsubscribe(
        "<mailto:unsub..x@example.org>, <https://example.org/u>",
        Some("List-Unsubscribe=One-Click"),
    );
    assert!(got.mailto.is_empty());
    assert_eq!(got.https, ["https://example.org/u"]);
    assert!(got.one_click);
}

proptest::proptest! {
    /// #1057's invariant: whatever the header, every mailto target passes compose's check, so
    /// Unsubscribe never opens a draft with a red recipient.
    #[test]
    fn every_mailto_target_passes_compose_s_check(
        parts in proptest::collection::vec(
            proptest::prop_oneof![
                r"[a-zA-Z0-9._%+@\[\]:ü-]{0,90}",
                proptest::strategy::Just("unsub@example.org".to_owned()),
                proptest::strategy::Just("?to=a%40b.example&subject=x".to_owned()),
                proptest::strategy::Just("unsub@example.org&subject=x".to_owned()),
                proptest::strategy::Just("Unsub <unsub@example.org>".to_owned()),
            ],
            0..4,
        ),
        dot in proptest::bool::ANY,
    ) {
        let header: String = parts
            .iter()
            .map(|p| format!("<mailto:{p}{}>", if dot { "." } else { "" }))
            .collect::<Vec<_>>()
            .join(", ");
        for m in parse_list_unsubscribe(&header, None).mailto {
            proptest::prop_assert_eq!(crate::address::check_addr_spec(&m.address), Ok(()), "{}", header);
        }
    }
}

/// #3160: every `List-Unsubscribe` and `List-Unsubscribe-Post` line is read, in header order, not
/// only one of them; an empty or garbage line leaves the others working.
#[test]
fn every_unsubscribe_header_line_is_read() {
    let message = |lines: &str| {
        let raw = format!(
            "From: News <news@example.org>\r\nTo: alice@example.org\r\nSubject: Weekly\r\n\
             {lines}\r\nHello\r\n"
        );
        crate::parse_message(raw.as_bytes()).expect("parses")
    };
    let m = message(
        "List-Unsubscribe: <mailto:u@example.org>\r\n\
         List-Unsubscribe: <https://example.org/u>\r\n\
         List-Unsubscribe-Post: List-Unsubscribe=One-Click\r\n\
         List-Unsubscribe-Post: something else\r\n",
    );
    assert_eq!(
        m.list_unsubscribe.as_deref(),
        Some("<mailto:u@example.org>, <https://example.org/u>")
    );
    assert_eq!(m.list_unsubscribe_lines, 2);
    let got = parse_list_unsubscribe(
        m.list_unsubscribe.as_deref().unwrap_or_default(),
        m.list_unsubscribe_post.as_deref(),
    );
    assert_eq!(got.mailto, [mailto("u@example.org", None, None)]);
    assert_eq!(got.https, ["https://example.org/u"]);
    assert!(got.one_click, "{:?}", m.list_unsubscribe_post);

    // The One-Click line second: still one-click.
    let m = message(
        "List-Unsubscribe: <https://example.org/u>\r\n\
         List-Unsubscribe-Post: something else\r\n\
         List-Unsubscribe-Post: List-Unsubscribe=One-Click\r\n",
    );
    let got = parse_list_unsubscribe(
        m.list_unsubscribe.as_deref().unwrap_or_default(),
        m.list_unsubscribe_post.as_deref(),
    );
    assert!(got.one_click, "{:?}", m.list_unsubscribe_post);

    // An empty or garbage second line: the first still works.
    for second in ["List-Unsubscribe:\r\n", "List-Unsubscribe: <<<garbage\r\n"] {
        let m = message(&format!(
            "List-Unsubscribe: <mailto:u@example.org>\r\n{second}"
        ));
        let got = parse_list_unsubscribe(m.list_unsubscribe.as_deref().unwrap_or_default(), None);
        assert_eq!(
            got.mailto,
            [mailto("u@example.org", None, None)],
            "{second:?}"
        );
    }
}
