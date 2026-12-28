use super::*;

/// A `DKIM-Signature` value for `d=` `domain`, signing the header fields `h`
/// (RFC 6376 §3.5). The `b=` and `bh=` are never checked here: the provider's
/// `Authentication-Results` says whether it passed.
fn signature(domain: &str, h: &str) -> String {
    format!("v=1; a=rsa-sha256; c=relaxed/relaxed; d={domain}; s=s1; h={h}; bh=AAAA; b=BBBB")
}

/// The header fields a list sender signs (RFC 8058 §4 asks for both unsubscribe fields).
const SIGNED: &str = "from:to:subject:list-unsubscribe:list-unsubscribe-post";

/// [`raw_signed`] with one signature covering [`SIGNED`] for each domain that `auth` says passed
/// DKIM: the sender signed what RFC 8058 §4 asks for.
fn raw(auth: Option<&str>, from: &str, list: &str, post: Option<&str>) -> Vec<u8> {
    let sigs: Vec<String> = auth
        .map(dkim_pass_domains)
        .unwrap_or_default()
        .iter()
        .map(|d| signature(d, SIGNED))
        .collect();
    raw_signed(auth, from, list, post, &sigs)
}

/// A message whose provider added the results `auth`, signed with `signatures` (each a
/// `DKIM-Signature` value, as the sender's server adds them above the message's own fields).
fn raw_signed(
    auth: Option<&str>,
    from: &str,
    list: &str,
    post: Option<&str>,
    signatures: &[String],
) -> Vec<u8> {
    // The provider's results sit above its own Received header, where the
    // message entered it (M5-07: only those can be trusted).
    let mut m = String::new();
    if let Some(a) = auth {
        m.push_str(&format!("Authentication-Results: {a}\r\n"));
    }
    m.push_str(
        "Received: from out.example.net by mx2.example.org with ESMTPS; \
         Wed, 25 Nov 2026 08:00:00 +0000\r\n",
    );
    // Results the sender forged must not count, wherever they are and
    // whatever authserv-id they name.
    m.push_str("Authentication-Results: evil.example; dkim=pass header.d=example.net\r\n");
    m.push_str("Authentication-Results: mx.example.org; dkim=pass header.d=example.net\r\n");
    m.push_str(
        "Received: from sender.example.net by out.example.net; Wed, 25 Nov 2026 07:59:00 +0000\r\n",
    );
    for sig in signatures {
        m.push_str(&format!("DKIM-Signature: {sig}\r\n"));
    }
    m.push_str(&format!(
        "From: News <{from}>\r\nTo: alice@example.org\r\nSubject: Weekly\r\n"
    ));
    m.push_str(&format!("List-Unsubscribe: {list}\r\n"));
    if let Some(p) = post {
        m.push_str(&format!("List-Unsubscribe-Post: {p}\r\n"));
    }
    m.push_str("\r\nHello\r\n");
    m.into_bytes()
}

const LIST: &str = "<mailto:unsub@example.net?subject=stop>, <https://example.net/u/1>";
const POST: Option<&str> = Some("List-Unsubscribe=One-Click");

#[test]
fn one_click_needs_an_aligned_dkim_pass_from_the_top_header() {
    let ok = "mx.example.org; dkim=pass header.d=example.net; spf=pass";
    let o = options_from_raw(&raw(Some(ok), "news@example.net", LIST, POST)).expect("options");
    assert_eq!(o.one_click.as_deref(), Some("https://example.net/u/1"));
    assert_eq!(o.sender, "news@example.net");
    assert_eq!(
        o.mailto.as_ref().map(|m| m.address.as_str()),
        Some("unsub@example.net")
    );
    assert_eq!(o.web.as_deref(), Some("https://example.net/u/1"));

    // A subdomain of the signing domain is aligned.
    let o = options_from_raw(&raw(Some(ok), "news@mail.example.net", LIST, POST)).expect("options");
    assert!(o.one_click.is_some());

    for auth in [
        // No results from the provider: the forged one below doesn't count.
        None,
        Some("mx.example.org; dkim=fail header.d=example.net"),
        Some("mx.example.org; dkim=pass header.d=other.example"),
        Some("mx.example.org; dkim=none"),
        // A `;` inside a quoted, sender-written smtp.mailfrom can't make up a DKIM pass for the
        // From's domain (#1032): the only real pass here is evil.example's.
        Some(
            "mx.example.org; spf=pass smtp.mailfrom=\"x; dkim=pass header.d=example.net \
             \"@evil.example; dkim=pass header.d=evil.example",
        ),
    ] {
        let o = options_from_raw(&raw(auth, "news@example.net", LIST, POST)).expect("options");
        assert_eq!(o.one_click, None, "{auth:?}");
        assert!(o.mailto.is_some() && o.web.is_some(), "falls back");
    }
}

#[test]
fn without_the_post_header_there_is_no_one_click() {
    let ok = Some("mx.example.org; dkim=pass header.d=example.net");
    let o = options_from_raw(&raw(ok, "news@example.net", LIST, None)).expect("options");
    assert_eq!(o.one_click, None);
    // http only: a web page, never one-click (#3160).
    let o = options_from_raw(&raw(ok, "news@example.net", "<http://example.net/u>", POST))
        .expect("options");
    assert_eq!(
        (o.one_click, o.web.as_deref()),
        (None, Some("http://example.net/u"))
    );
    let o = options_from_raw(&raw(ok, "news@example.net", "<mailto:u@example.net>", POST))
        .expect("options");
    assert_eq!((o.one_click, o.web), (None, None));
}

#[test]
fn an_https_uri_the_url_parser_rejects_is_not_offered() {
    // A full-width solidus in the host (UTS 46 maps it to '/', which a host can't hold) and a port
    // out of range pass the header's own checks but not `Url::parse` (#2582 review).
    let ok = Some("mx.example.org; dkim=pass header.d=example.net");
    for bad in [
        "https://bank.example\u{FF0F}login.evil.example/u",
        "https://example.net:99999/u",
    ] {
        assert!(url::Url::parse(bad).is_err(), "{bad}");
        // With a mailto as well: the mailto is what's offered.
        let list = format!("<{bad}>, <mailto:unsub@example.net>");
        let o = options_from_raw(&raw(ok, "news@example.net", &list, POST)).expect("options");
        assert_eq!(
            (o.one_click.as_deref(), o.web.as_deref()),
            (None, None),
            "{bad}"
        );
        assert_eq!(
            o.mailto.as_ref().map(|m| m.address.as_str()),
            Some("unsub@example.net"),
            "{bad}"
        );
        // Alone: nothing to offer.
        let alone = format!("<{bad}>");
        assert_eq!(
            options_from_raw(&raw(ok, "news@example.net", &alone, POST)),
            None,
            "{bad}"
        );
        // A parseable https URI after it is the one offered.
        let list = format!("<{bad}>, <https://example.net/u/2>");
        let o = options_from_raw(&raw(ok, "news@example.net", &list, POST)).expect("options");
        assert_eq!(
            o.one_click.as_deref(),
            Some("https://example.net/u/2"),
            "{bad}"
        );
        assert_eq!(o.web.as_deref(), Some("https://example.net/u/2"), "{bad}");
    }
}

#[test]
fn messages_without_the_header_offer_nothing() {
    assert_eq!(options_from_raw(b"From: a@example.net\r\n\r\nHi\r\n"), None);
    assert_eq!(options_from_raw(b""), None);
}

#[test]
fn the_request_is_exactly_rfc_8058() {
    let url = url::Url::parse("https://example.net/u/1?id=a%20b").expect("url");
    assert_eq!(
        http::request(&url).expect("request"),
        "POST /u/1?id=a%20b HTTP/1.1\r\nHost: example.net\r\n\
         Content-Type: application/x-www-form-urlencoded\r\n\
         Content-Length: 26\r\nConnection: close\r\n\r\nList-Unsubscribe=One-Click"
    );
    let url = url::Url::parse("https://example.net:8443/").expect("url");
    assert!(http::request(&url)
        .expect("request")
        .contains("Host: example.net:8443\r\n"));
}

#[test]
fn status_lines() {
    assert_eq!(http::parse_status(b"HTTP/1.1 200 OK\r\n"), Some(200));
    assert_eq!(
        http::parse_status(b"HTTP/1.0 302 Found\r\nLocation: x\r\n"),
        Some(302)
    );
    assert_eq!(http::parse_status(b"HTTP/1.1 204\r\n"), Some(204));
    assert_eq!(http::parse_status(b"HTTP/2 200\r\n"), None);
    assert_eq!(http::parse_status(b"garbage\r\n"), None);
    assert_eq!(http::parse_status(b"HTTP/1.1 99 x\r\n"), None);
    assert_eq!(http::parse_status(b"HTTP/1.1 abc x\r\n"), None);
    // #3161: a bare LF ends the line too (RFC 9112 §2.2), and only that line is read.
    assert_eq!(http::parse_status(b"HTTP/1.1 200 OK\n\n"), Some(200));
    assert_eq!(
        http::parse_status(b"HTTP/1.1 302\nLocation: x\n"),
        Some(302)
    );
    assert_eq!(http::parse_status(b"HTTP/1.0 200 OK\n"), Some(200));
    assert_eq!(http::parse_status(b"HTTP/2 200\n"), None);
    // What follows the line can't spoil it: bytes that aren't UTF-8 in the headers or body.
    assert_eq!(
        http::parse_status(b"HTTP/1.1 204 No Content\r\nX: \xff\xfe\r\n"),
        Some(204)
    );
}

#[test]
fn one_click_in_the_postfix_layout_needs_the_accounts_authserv_id() {
    // M5-08: the provider's DKIM result right below its own Received.
    let m = format!(
        "Received: from out.example.net by mx2.example.org with ESMTPS; \
         Wed, 25 Nov 2026 08:00:00 +0000\r\n\
         Authentication-Results: mx2.example.org; dkim=pass header.d=example.net\r\n\
         DKIM-Signature: {sig}\r\n\
         From: News <news@example.net>\r\nTo: alice@example.org\r\nSubject: Weekly\r\n\
         List-Unsubscribe: {LIST}\r\nList-Unsubscribe-Post: List-Unsubscribe=One-Click\r\n\
         \r\nHello\r\n",
        sig = signature("example.net", SIGNED)
    );
    let without = options_from_raw(m.as_bytes()).expect("options");
    assert_eq!(without.one_click, None);
    let with = options_from_raw_with(m.as_bytes(), Some("mx2.example.org")).expect("options");
    assert_eq!(with.one_click.as_deref(), Some("https://example.net/u/1"));
    let other = options_from_raw_with(m.as_bytes(), Some("mx1.example.org")).expect("options");
    assert_eq!(other.one_click, None);
}

/// #1057: core gives the IDN conversion, so an IDN mailto comes out as A-labels that compose
/// accepts; one compose would mark red is not offered, and the web link stays.
#[test]
fn mailto_targets_reach_compose_valid() {
    let o = options_from_raw(&raw(
        None,
        "news@example.net",
        "<mailto:unsub@bücher.example>",
        None,
    ))
    .expect("options");
    let target = o.mailto.expect("mailto");
    assert_eq!(target.address, "unsub@xn--bcher-kva.example");
    assert!(mailcrane_mime::check_addr_spec(&target.address).is_ok());
    // An ideographic full stop at the end is a root dot once mapped (UTS-46), and is dropped.
    let o = options_from_raw(&raw(
        None,
        "news@example.net",
        "<mailto:unsub@example.net\u{3002}>",
        None,
    ))
    .expect("options");
    assert_eq!(
        o.mailto.map(|m| m.address).as_deref(),
        Some("unsub@example.net")
    );
    let o = options_from_raw(&raw(
        None,
        "news@example.net",
        "<mailto:unsub..x@example.net>, <https://example.net/u/1>",
        None,
    ))
    .expect("options");
    assert_eq!(o.mailto, None, "not offered");
    assert_eq!(o.web.as_deref(), Some("https://example.net/u/1"));
}

/// #1057, #1061 review: the fixture messages (`tests/fixtures/mime/unsubscribe-*.eml`), loaded
/// through `options_from_raw`, offer a mailto address compose accepts: an IDN domain as A-labels,
/// a VERP-length (86-character) local part, and an address given in a `to=` hfield.
#[test]
fn unsubscribe_fixtures_offer_addresses_compose_accepts() {
    let fixture = |name: &str| {
        let path = format!(
            "{}/../../../tests/fixtures/mime/{name}",
            env!("CARGO_MANIFEST_DIR")
        );
        std::fs::read(&path).unwrap_or_else(|e| panic!("{path}: {e}"))
    };
    let verp = format!("unsub-{}@lists.example.org", "a1b2c3d4".repeat(10));
    for (name, address, subject) in [
        (
            "unsubscribe-idn.eml",
            "unsub@xn--bcher-kva.example".to_owned(),
            Some("unsubscribe"),
        ),
        ("unsubscribe-verp.eml", verp, None),
        (
            "unsubscribe-hfield-to.eml",
            "unsub@example.org".to_owned(),
            Some("stop"),
        ),
        // QA's red case: `&` where `?` belongs.
        (
            "unsubscribe-amp.eml",
            "unsub@example.org".to_owned(),
            Some("x"),
        ),
    ] {
        let o = options_from_raw(&fixture(name)).unwrap_or_else(|| panic!("{name}: options"));
        let m = o.mailto.unwrap_or_else(|| panic!("{name}: mailto"));
        assert_eq!(m.address, address, "{name}");
        assert_eq!(m.subject.as_deref(), subject, "{name}");
        assert!(
            mailcrane_mime::check_addr_spec(&m.address).is_ok(),
            "{name}"
        );
    }
}

/// #441: one-tap unsubscribe reads the same trusted header as the sender check. A Gmail-layout
/// message with an aligned DKIM pass in Gmail's own header offers one-click for a Google account
/// without the setting; not for another account, and not when a forged second mx.google.com
/// header sits in the same run.
#[test]
fn a_google_account_trusts_gmails_own_header_for_one_click() {
    let message = |forged: bool| {
        let mut m = String::from(
            "Received: by 2001:db8:6a10:abcd:b0:5f1:1234:5678 with SMTP id x1; Thu, 26 Nov 2026 14:30:00 -0800\r\n\
             Received: from mail.example.net (mail.example.net. [192.0.2.10]) by mx.google.com \
             with ESMTPS id abc; Thu, 26 Nov 2026 14:29:59 -0800\r\n\
             Authentication-Results: mx.google.com; dkim=pass header.d=example.net\r\n",
        );
        if forged {
            m.push_str("Authentication-Results: mx.google.com; dkim=pass header.d=example.net\r\n");
        }
        m.push_str(&format!(
            "DKIM-Signature: {}\r\n",
            signature("example.net", SIGNED)
        ));
        m.push_str(
            "From: News <news@example.net>\r\nTo: alice@example.org\r\nSubject: Weekly\r\n\
             List-Unsubscribe: <https://example.net/u/1>\r\n\
             List-Unsubscribe-Post: List-Unsubscribe=One-Click\r\n\r\nHello\r\n",
        );
        m.into_bytes()
    };
    let one_click =
        |raw: &[u8], gmail: bool| options_from_raw_for(raw, None, gmail).and_then(|o| o.one_click);
    assert_eq!(
        one_click(&message(false), true).as_deref(),
        Some("https://example.net/u/1")
    );
    assert_eq!(
        one_click(&message(false), false),
        None,
        "not a Google account"
    );
    assert_eq!(
        one_click(&message(true), true),
        None,
        "two mx.google.com headers"
    );
}

/// #1167: a DKIM pass from another registrant under `com.zz` isn't the From
/// domain's, so it doesn't enable one-click.
#[test]
fn one_click_refuses_a_signature_from_another_registrant_under_com_pl() {
    let list = "<https://example.com.zz/u/1>";
    let other = "mx.example.org; dkim=pass header.d=example2.com.zz";
    let o =
        options_from_raw(&raw(Some(other), "news@example.com.zz", list, POST)).expect("options");
    assert_eq!(o.one_click, None);
    let own = "mx.example.org; dkim=pass header.d=mail.example.com.zz";
    let o = options_from_raw(&raw(Some(own), "news@example.com.zz", list, POST)).expect("options");
    assert_eq!(o.one_click.as_deref(), Some("https://example.com.zz/u/1"));
}

/// #1191: a DKIM pass for another tenant of a shared hosting suffix doesn't
/// make one-click unsubscribe available.
#[test]
fn another_tenants_signature_offers_no_one_click() {
    let from = "news@alice.herokuapp.com";
    let other = "mx.example.org; dkim=pass header.d=mallory.herokuapp.com";
    let o = options_from_raw(&raw(Some(other), from, LIST, POST)).expect("options");
    assert_eq!(o.one_click, None);
    let own = "mx.example.org; dkim=pass header.d=alice.herokuapp.com";
    let o = options_from_raw(&raw(Some(own), from, LIST, POST)).expect("options");
    assert!(o.one_click.is_some());
}

/// #1257, #1259 review: the same on a dynamic-DNS suffix, under a TLD we
/// list (`duckdns.org`) or not (`ddns.me`).
#[test]
fn another_dynamic_dns_tenants_signature_offers_no_one_click() {
    for s in ["duckdns.org", "ddns.me"] {
        let from = format!("news@alice.{s}");
        let other = format!("mx.example.org; dkim=pass header.d=mallory.{s}");
        let o = options_from_raw(&raw(Some(other.as_str()), &from, LIST, POST)).expect("options");
        assert_eq!(o.one_click, None, "{s}");
        let own = format!("mx.example.org; dkim=pass header.d=alice.{s}");
        let o = options_from_raw(&raw(Some(own.as_str()), &from, LIST, POST)).expect("options");
        assert!(o.one_click.is_some(), "{s}");
    }
}

/// #1263: the same for any private suffix of the Public Suffix List.
#[test]
fn another_private_suffix_tenants_signature_offers_no_one_click() {
    for s in ["github.io", "synology.me"] {
        let from = format!("news@alice.{s}");
        let other = format!("mx.example.org; dkim=pass header.d=mallory.{s}");
        let o = options_from_raw(&raw(Some(other.as_str()), &from, LIST, POST)).expect("options");
        assert_eq!(o.one_click, None, "{s}");
        let own = format!("mx.example.org; dkim=pass header.d=alice.{s}");
        let o = options_from_raw(&raw(Some(own.as_str()), &from, LIST, POST)).expect("options");
        assert!(o.one_click.is_some(), "{s}");
    }
}

/// #3160: an `http:` page, a bare link, a multi-address mailto and ways split over two header
/// lines are each offered. The expected values are written by hand from RFC 2369 §2, RFC 6068 §2
/// and RFC 8058 §3.1 (one-click posts only to `https:`).
#[test]
fn loosely_written_headers_are_offered() {
    let ok = Some("mx.example.org; dkim=pass header.d=example.net");
    // An aligned DKIM pass and the Post header, but only http: a page, no one-click, no mailto.
    let o = options_from_raw(&raw(
        ok,
        "news@example.net",
        "<http://lists.example.org/u?id=1>",
        POST,
    ))
    .expect("options");
    assert_eq!(o.web.as_deref(), Some("http://lists.example.org/u?id=1"));
    assert_eq!(o.one_click, None);
    assert_eq!(o.mailto, None);

    // http first, https second: the https page, and one-click posts to it.
    let o = options_from_raw(&raw(
        ok,
        "news@example.net",
        "<http://a.example/u>, <https://b.example/u>",
        POST,
    ))
    .expect("options");
    assert_eq!(o.web.as_deref(), Some("https://b.example/u"));
    assert_eq!(o.one_click.as_deref(), Some("https://b.example/u"));

    // Bare links.
    let o = options_from_raw(&raw(
        None,
        "news@example.net",
        "https://example.com/u/abc",
        None,
    ))
    .expect("options");
    assert_eq!(o.web.as_deref(), Some("https://example.com/u/abc"));
    let o = options_from_raw(&raw(
        None,
        "news@example.net",
        "mailto:leave@example.com, https://example.com/u",
        None,
    ))
    .expect("options");
    assert_eq!(
        o.mailto.map(|m| m.address).as_deref(),
        Some("leave@example.com")
    );
    assert_eq!(o.web.as_deref(), Some("https://example.com/u"));
    for prose in [
        "no brackets here https://example.net",
        "see https://example.net/u",
    ] {
        assert_eq!(
            options_from_raw(&raw(None, "news@example.net", prose, None)),
            None,
            "{prose}"
        );
    }

    // Several mailto addresses: the first valid one.
    let o = options_from_raw(&raw(
        None,
        "news@example.net",
        "<mailto:a@example.org,b@example.org?subject=x>",
        None,
    ))
    .expect("options");
    let m = o.mailto.expect("mailto");
    assert_eq!(
        (m.address.as_str(), m.subject.as_deref()),
        ("a@example.org", Some("x"))
    );
    let o = options_from_raw(&raw(
        None,
        "news@example.net",
        "<mailto:bad@@x,b@example.org>",
        None,
    ))
    .expect("options");
    assert_eq!(
        o.mailto.map(|m| m.address).as_deref(),
        Some("b@example.org")
    );

    // Two List-Unsubscribe lines: both ways.
    let two = "<mailto:u@example.org>\r\nList-Unsubscribe: <https://example.org/u>";
    let o = options_from_raw(&raw(None, "news@example.net", two, None)).expect("options");
    assert_eq!(
        o.mailto.map(|m| m.address).as_deref(),
        Some("u@example.org")
    );
    assert_eq!(o.web.as_deref(), Some("https://example.org/u"));
}

/// #3160 review: with several List-Unsubscribe lines, the last one is the instance a DKIM
/// signature covers (RFC 6376 §5.4.2) and a relay adds lines above it. Its ways come first, and
/// one-click only ever posts to an https URI from it.
#[test]
fn a_line_added_above_the_signed_one_is_never_preferred() {
    let ok = Some("mx.example.org; dkim=pass header.d=example.net");
    let added = "<https://evil.example/x>, <mailto:collect@evil.example>\r\n\
                 List-Unsubscribe: <https://example.net/u/1>, <mailto:u@example.net>";
    let o = options_from_raw(&raw(ok, "news@example.net", added, POST)).expect("options");
    assert_eq!(o.one_click.as_deref(), Some("https://example.net/u/1"));
    assert_eq!(o.web.as_deref(), Some("https://example.net/u/1"));
    assert_eq!(
        o.mailto.map(|m| m.address).as_deref(),
        Some("u@example.net")
    );
    // The signed line has only a mailto: the added https is never posted to.
    let added = "<https://evil.example/x>\r\nList-Unsubscribe: <mailto:u@example.net>";
    let o = options_from_raw(&raw(ok, "news@example.net", added, POST)).expect("options");
    assert_eq!(o.one_click, None);
    // The page is the only one there is; the confirmation names its host before it opens.
    assert_eq!(o.web.as_deref(), Some("https://evil.example/x"));
    assert_eq!(
        o.mailto.map(|m| m.address).as_deref(),
        Some("u@example.net")
    );
    // The signed line's http page beats an https one added above it.
    let added = "<https://evil.example/x>\r\nList-Unsubscribe: <http://example.net/u>";
    let o = options_from_raw(&raw(ok, "news@example.net", added, POST)).expect("options");
    assert_eq!(
        (o.one_click, o.web.as_deref()),
        (None, Some("http://example.net/u"))
    );
    // One line with the same aligned pass: one-click, as before.
    let o = options_from_raw(&raw(
        ok,
        "news@example.net",
        "<https://example.net/u/1>",
        POST,
    ))
    .expect("options");
    assert_eq!(o.one_click.as_deref(), Some("https://example.net/u/1"));
    // An empty second line doesn't count.
    let empty = "<https://example.net/u/1>\r\nList-Unsubscribe:";
    let o = options_from_raw(&raw(ok, "news@example.net", empty, POST)).expect("options");
    assert_eq!(o.one_click.as_deref(), Some("https://example.net/u/1"));
}

/// #3160 review: a signed sender that puts its mailto on one line and its https page on the last
/// gets one-click, as it did when only the last line was read.
#[test]
fn ways_split_over_two_signed_lines_keep_one_click() {
    let ok = Some("mx.example.org; dkim=pass header.d=example.net");
    let two = "<mailto:u@example.net>\r\nList-Unsubscribe: <https://example.net/u>";
    let o = options_from_raw(&raw(ok, "news@example.net", two, POST)).expect("options");
    assert_eq!(o.one_click.as_deref(), Some("https://example.net/u"));
    assert_eq!(o.web.as_deref(), Some("https://example.net/u"));
    assert_eq!(
        o.mailto.map(|m| m.address).as_deref(),
        Some("u@example.net")
    );
}

/// #3160 review: each line is parsed on its own, so an unclosed `<` doesn't reach into the next
/// line.
#[test]
fn an_unclosed_bracket_stays_in_its_line() {
    let truncated = "<https://a.example/u\r\nList-Unsubscribe: <mailto:u@example.org>";
    let o = options_from_raw(&raw(None, "news@example.net", truncated, None)).expect("options");
    assert_eq!(
        o.mailto.map(|m| m.address).as_deref(),
        Some("u@example.org")
    );
    assert_eq!(o.web, None);
}

/// #3160 review: bracket or bare mode is chosen per line, so a bare URI on one line is read when
/// another line uses brackets.
#[test]
fn a_bare_line_is_read_beside_a_bracketed_one() {
    let mixed = "<mailto:u@example.org>\r\nList-Unsubscribe: https://example.org/u";
    let o = options_from_raw(&raw(None, "news@example.net", mixed, None)).expect("options");
    assert_eq!(
        o.mailto.map(|m| m.address).as_deref(),
        Some("u@example.org")
    );
    assert_eq!(o.web.as_deref(), Some("https://example.org/u"));
}

/// #3160: the fixture's only way is a plain http page, offered as the page (the literal URL in its
/// header), never one-click.
#[test]
fn the_http_only_fixture_offers_its_page() {
    let path = format!(
        "{}/../../../tests/fixtures/mime/unsubscribe-http-only.eml",
        env!("CARGO_MANIFEST_DIR")
    );
    let raw = std::fs::read(&path).unwrap_or_else(|e| panic!("{path}: {e}"));
    let o = options_from_raw(&raw).expect("options");
    assert_eq!(o.web.as_deref(), Some("http://lists.example.org/u?id=1"));
    assert_eq!((o.one_click, o.mailto), (None, None));
}

/// #3161 QA: the device fixtures offer one-click (a trusted, aligned DKIM pass
/// above their own `Received`, as dev-mail stores an APPEND) to a host under
/// `.invalid`, so every tap fails to connect; one also offers a mailto to fall
/// back to, the other nothing else.
#[test]
fn the_one_click_qa_fixtures_offer_one_click() {
    let fixture = |name: &str| {
        let path = format!(
            "{}/../../../tests/fixtures/mime/{name}",
            env!("CARGO_MANIFEST_DIR")
        );
        std::fs::read(&path).unwrap_or_else(|e| panic!("{path}: {e}"))
    };
    for (name, url, mailto) in [
        (
            "unsubscribe-oneclick.eml",
            "https://unsubscribe.example.invalid/u/1",
            Some("unsub@example.net"),
        ),
        (
            "unsubscribe-oneclick-only.eml",
            "https://unsubscribe.example.invalid/u/2",
            None,
        ),
    ] {
        let o = options_from_raw(&fixture(name)).unwrap_or_else(|| panic!("{name}: options"));
        assert_eq!(o.one_click.as_deref(), Some(url), "{name}");
        assert_eq!(o.mailto.map(|m| m.address).as_deref(), mailto, "{name}");
    }
}

/// #3185: RFC 8058 §4 asks for a DKIM signature that covers both `List-Unsubscribe` and
/// `List-Unsubscribe-Post`. A pass for the From's domain whose signature leaves either out vouches
/// for neither, so one-click falls back to the prepared email and the page, as for a message with no
/// pass at all.
#[test]
fn one_click_needs_a_signature_that_covers_both_unsubscribe_fields() {
    let ok = Some("mx.example.org; dkim=pass header.d=example.net");
    let one_click = |sigs: &[String]| {
        let o = options_from_raw(&raw_signed(ok, "news@example.net", LIST, POST, sigs))
            .expect("options");
        assert!(
            o.mailto.is_some() && o.web.is_some(),
            "falls back: {sigs:?}"
        );
        o.one_click
    };
    let offered = Some("https://example.net/u/1".to_owned());
    let sig = |d: &str, h: &str| signature(d, h);

    assert_eq!(one_click(&[sig("example.net", SIGNED)]), offered);
    // Header names in h= are case-insensitive and may be folded (RFC 6376 §3.5, §5.4); so is d=.
    assert_eq!(
        one_click(&[sig(
            "Example.NET.",
            "From : List-Unsubscribe:\r\n\tLIST-UNSUBSCRIBE-POST"
        )]),
        offered
    );
    // Over-signed (listed twice, so none can be added unnoticed): still covered.
    assert_eq!(
        one_click(&[sig(
            "example.net",
            "from:list-unsubscribe:list-unsubscribe:list-unsubscribe-post:list-unsubscribe-post"
        )]),
        offered
    );

    for sigs in [
        // No signature at all beside the pass.
        vec![],
        // One of the two left out.
        vec![sig("example.net", "from:to:subject:list-unsubscribe")],
        vec![sig("example.net", "from:to:subject:list-unsubscribe-post")],
        vec![sig("example.net", "from:to:subject")],
        // Names that only contain the right ones.
        vec![sig(
            "example.net",
            "from:x-list-unsubscribe:list-unsubscribe-post2",
        )],
        // Both covered, but by another domain's signature: the aligned pass isn't that one.
        vec![
            sig("esp.example", SIGNED),
            sig("example.net", "from:to:subject"),
        ],
        // Two signatures for the passing domain and only one covers both: the results don't say
        // which one passed, and a covering one can be added above the real one by anyone.
        vec![
            sig("example.net", SIGNED),
            sig("example.net", "from:to:subject"),
        ],
        // Tag names are case-sensitive (RFC 6376 §3.2): `H=` isn't the h= tag.
        vec!["v=1; d=example.net; s=s1; H=list-unsubscribe:list-unsubscribe-post; b=B".to_owned()],
        // A tag given twice makes the signature invalid (RFC 6376 §3.2).
        vec![format!("{}; h=from", sig("example.net", SIGNED))],
        vec![format!("{}; d=example.net", sig("example.net", SIGNED))],
    ] {
        assert_eq!(one_click(&sigs), None, "{sigs:?}");
    }
}

/// #3185: the fixture's DKIM pass is aligned with From but its signature leaves out both
/// unsubscribe fields, so it offers the mailto and the page, never one-click.
#[test]
fn the_uncovered_signature_fixture_offers_no_one_click() {
    let path = format!(
        "{}/../../../tests/fixtures/mime/unsubscribe-oneclick-unsigned-fields.eml",
        env!("CARGO_MANIFEST_DIR")
    );
    let raw = std::fs::read(&path).unwrap_or_else(|e| panic!("{path}: {e}"));
    let o = options_from_raw(&raw).expect("options");
    assert_eq!(o.one_click, None);
    assert_eq!(
        o.web.as_deref(),
        Some("https://unsubscribe.example.invalid/u/3")
    );
    assert_eq!(
        o.mailto.map(|m| m.address).as_deref(),
        Some("unsub@example.net")
    );
}

/// #3185 review: the provider may name the passing signature by `header.i=` alone (Gmail does),
/// whose domain is a subdomain of the signature's `d=` (RFC 6376 §3.5), and an IDN in U-labels
/// while `d=` holds A-labels. Both still find the sender's signature.
#[test]
fn the_signature_is_found_by_header_i_and_by_an_idn_in_u_labels() {
    let by_i = Some("mx.example.org; dkim=pass header.i=@news.example.net");
    let o = options_from_raw(&raw_signed(
        by_i,
        "news@example.net",
        LIST,
        POST,
        &[signature("example.net", SIGNED)],
    ))
    .expect("options");
    assert_eq!(o.one_click.as_deref(), Some("https://example.net/u/1"));
    // Its parent's signature still has to cover both fields.
    let o = options_from_raw(&raw_signed(
        by_i,
        "news@example.net",
        LIST,
        POST,
        &[signature("example.net", "from:to:subject")],
    ))
    .expect("options");
    assert_eq!(o.one_click, None);
    // A domain that only ends in the same letters isn't a parent.
    let o = options_from_raw(&raw_signed(
        by_i,
        "news@example.net",
        LIST,
        POST,
        &[signature("ws.example.net", SIGNED)],
    ))
    .expect("options");
    assert_eq!(o.one_click, None);

    let idn = Some("mx.example.org; dkim=pass header.d=b\u{fc}cher.example");
    let o = options_from_raw(&raw_signed(
        idn,
        "news@b\u{fc}cher.example",
        "<https://xn--bcher-kva.example/u>",
        POST,
        &[signature("xn--bcher-kva.example", SIGNED)],
    ))
    .expect("options");
    assert_eq!(
        o.one_click.as_deref(),
        Some("https://xn--bcher-kva.example/u")
    );
}

/// #3185 review: in internationalised mail `d=` may be in U-labels (RFC 8616 §5). The sender's
/// `d=b\u{fc}cher.example` signature that leaves the fields out is the same domain as an A-label
/// one a relay added that covers them, so one-click is not offered; a U-label signature that
/// covers both is enough on its own.
#[test]
fn a_u_label_signature_is_the_same_domain_as_its_a_labels() {
    let pass = Some("mx.example.org; dkim=pass header.d=xn--bcher-kva.example");
    let o = options_from_raw(&raw_signed(
        pass,
        "news@xn--bcher-kva.example",
        "<https://xn--bcher-kva.example/u>",
        POST,
        &[
            signature("xn--bcher-kva.example", SIGNED),
            signature("b\u{fc}cher.example", "from:to:subject"),
        ],
    ))
    .expect("options");
    assert_eq!(o.one_click, None);
    let o = options_from_raw(&raw_signed(
        pass,
        "news@xn--bcher-kva.example",
        "<https://xn--bcher-kva.example/u>",
        POST,
        &[signature("b\u{fc}cher.example", SIGNED)],
    ))
    .expect("options");
    assert_eq!(
        o.one_click.as_deref(),
        Some("https://xn--bcher-kva.example/u")
    );
}
