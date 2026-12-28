use super::*;

fn method(header: &str, name: &str) -> Option<MethodResult> {
    parse(header).results.into_iter().find(|r| r.method == name)
}

#[test]
fn parses_a_typical_provider_header() {
    let header = "mx.example.org; spf=pass (sender IP is 192.0.2.1) \
                  smtp.mailfrom=bounce@news.example.net smtp.helo=out.example.net; \
                  dkim=pass (2048-bit key) header.d=example.net header.s=s1 header.b=abc; \
                  dmarc=pass (p=REJECT) header.from=example.net";
    let parsed = parse(header);
    assert_eq!(parsed.authserv_id, "mx.example.org");
    let methods: Vec<_> = parsed.results.iter().map(|r| r.method.as_str()).collect();
    assert_eq!(methods, ["spf", "dkim", "dmarc"]);
    assert!(parsed.results.iter().all(|r| r.result == AuthResult::Pass));
    let spf = &parsed.results[0];
    assert_eq!(
        spf.property("smtp.mailfrom"),
        Some("bounce@news.example.net")
    );
    assert_eq!(spf.property("smtp.helo"), Some("out.example.net"));
    assert_eq!(parsed.results[1].property("header.s"), Some("s1"));
}

#[test]
fn result_words() {
    let r = |h: &str, m: &str| method(h, m).map(|r| r.result);
    let h = "mx.example.org; spf=softfail; dkim=softfail; dmarc=policy";
    assert_eq!(r(h, "spf"), Some(AuthResult::Fail));
    assert_eq!(r(h, "dkim"), Some(AuthResult::Unknown));
    assert_eq!(r(h, "dmarc"), Some(AuthResult::Unknown));
    let h = "mx.example.org; spf=NEUTRAL; dkim=TempError; dmarc=permerror; arc=none; x=bogus";
    assert_eq!(r(h, "spf"), Some(AuthResult::Neutral));
    assert_eq!(r(h, "dkim"), Some(AuthResult::TempError));
    assert_eq!(r(h, "dmarc"), Some(AuthResult::PermError));
    assert_eq!(r(h, "arc"), Some(AuthResult::None));
    assert_eq!(r(h, "x"), Some(AuthResult::Unknown));
}

#[test]
fn methods_are_case_insensitive_and_versions_dropped() {
    let h = "mx.example.org 1; DKIM/1 = pass HEADER.D = example.net; SPF=Fail";
    let parsed = parse(h);
    assert_eq!(parsed.authserv_id, "mx.example.org");
    assert_eq!(parsed.results[0].method, "dkim");
    assert_eq!(parsed.results[0].result, AuthResult::Pass);
    assert_eq!(parsed.results[0].property("header.d"), Some("example.net"));
    assert_eq!(parsed.results[1].result, AuthResult::Fail);
}

#[test]
fn comments_and_quoted_strings() {
    // A comment can't smuggle in a result; a quoted ';' doesn't split.
    let h = "mx.example.org; dkim=none (dkim=pass header.d=example.net; dmarc=pass); \
             dmarc=fail reason=\"p=reject; aligned=no\" header.from=\"example.net\"";
    let parsed = parse(h);
    assert_eq!(parsed.results.len(), 2);
    assert_eq!(parsed.results[0].result, AuthResult::None);
    assert!(parsed.results[0].properties.is_empty());
    assert_eq!(parsed.results[1].result, AuthResult::Fail);
    assert_eq!(
        parsed.results[1].property("reason"),
        Some("p=reject; aligned=no")
    );
    assert_eq!(
        parsed.results[1].property("header.from"),
        Some("example.net")
    );
    // Escapes inside both.
    let h = r#"mx.example.org; dkim=pass (a \) b) header.d="ex\"ample.net""#;
    assert_eq!(
        method(h, "dkim").and_then(|r| r.property("header.d").map(str::to_owned)),
        Some("ex\"ample.net".to_owned())
    );
}

#[test]
fn hostile_inputs_never_panic() {
    for h in [
        "",
        ";",
        ";;;;",
        "mx.example.org",
        "mx.example.org none",
        "mx.example.org; none",
        "mx.example.org; =pass",
        "mx.example.org; dkim=",
        "mx.example.org; dkim pass",
        "mx.example.org; dkim=pass header.d=",
        "mx.example.org; dkim=pass header.d",
        "(((((",
        "mx.example.org; dkim=pass (unclosed header.d=example.net",
        "mx.example.org; dmarc=pass header.from=\"unclosed",
        "\\",
        "mx.example.org; dkim=pass header.d=\\",
        "\u{feff}é; ü=ö ä=ß",
    ] {
        let _ = parse(h);
        let _ = summarize(h, "example.net");
    }
    assert!(parse("").results.is_empty());
    assert!(parse("mx.example.org; none").results.is_empty());
    assert!(parse("mx.example.org; dkim=").results.is_empty());
    // An unclosed comment swallows the rest.
    assert!(
        method("mx.example.org; dkim=pass (unclosed header.d=x.net", "dkim")
            .is_some_and(|r| r.properties.is_empty())
    );
}

#[test]
fn large_values_are_bounded() {
    let big = format!(
        "mx.example.org; {}",
        "dkim=pass header.d=example.net; ".repeat(2048)
    );
    assert!(big.len() > 64 * 1024);
    assert_eq!(parse(&big).results.len(), MAX_RESULTS);
    let nested = format!("mx.example.org; {}dkim=pass", "(".repeat(70_000));
    assert!(parse(&nested).results.is_empty());
    let long_word = format!(
        "mx.example.org; dkim=pass header.d={}.net",
        "a".repeat(70_000)
    );
    assert_eq!(summarize(&long_word, "example.net").dkim_domain, None);
}

#[test]
fn summary_reads_domains() {
    let s = summarize(
        "mx.example.org; spf=pass smtp.mailfrom=bounce@News.Example.NET.; \
         dkim=pass header.i=@mail.example.net; dmarc=pass header.from=example.net",
        "example.net",
    );
    assert_eq!(s.spf, AuthResult::Pass);
    assert_eq!(s.spf_domain.as_deref(), Some("news.example.net"));
    assert_eq!(s.dkim, AuthResult::Pass);
    assert_eq!(s.dkim_domain.as_deref(), Some("mail.example.net"));
    assert!(s.dkim_aligned);
    assert_eq!(s.dmarc_domain.as_deref(), Some("example.net"));
    // SPF falls back to the HELO name; odd characters drop the domain.
    let s = summarize(
        "mx.example.org; spf=none smtp.helo=out.example.net; dmarc=fail header.from=<x>",
        "example.net",
    );
    assert_eq!(s.spf_domain.as_deref(), Some("out.example.net"));
    assert_eq!(s.dmarc, AuthResult::Fail);
    assert_eq!(s.dmarc_domain, None);
}

#[test]
fn missing_methods_are_none() {
    let s = summarize("mx.example.org; arc=pass", "example.net");
    assert_eq!(
        (s.spf, s.dkim, s.dmarc, s.dkim_aligned),
        (AuthResult::None, AuthResult::None, AuthResult::None, false)
    );
    assert_eq!(
        (s.spf_domain, s.dkim_domain, s.dmarc_domain),
        (None, None, None)
    );
}

#[test]
fn an_aligned_dkim_pass_wins() {
    // Rule B2: any aligned pass wins, wherever it is.
    let s = summarize(
        "mx.example.org; dkim=fail header.d=example.net; dkim=pass header.d=esp.example; \
         dkim=pass header.d=mail.example.net",
        "example.net",
    );
    assert_eq!(s.dkim, AuthResult::Pass);
    assert_eq!(s.dkim_domain.as_deref(), Some("mail.example.net"));
    assert!(s.dkim_aligned);
    // Otherwise the first result counts, even an unaligned pass.
    let s = summarize(
        "mx.example.org; dkim=pass header.d=esp.example; dkim=fail header.d=example.net",
        "example.net",
    );
    assert_eq!(s.dkim, AuthResult::Pass);
    assert_eq!(s.dkim_domain.as_deref(), Some("esp.example"));
    assert!(!s.dkim_aligned);
    let s = summarize(
        "mx.example.org; dkim=fail header.d=example.net; dkim=pass header.d=esp.example",
        "example.net",
    );
    assert_eq!(s.dkim, AuthResult::Fail);
    assert!(!s.dkim_aligned);
}

fn rcv(s: &str) -> TraceHeader {
    TraceHeader::Received(s.to_owned())
}

fn ar(s: &str) -> TraceHeader {
    TraceHeader::AuthenticationResults(s.to_owned())
}

/// The provider's MX taking the message from outside.
const HANDOFF: &str = "from out.example.net (out.example.net [192.0.2.1]) by mx2.example.org \
                       (Postfix) with ESMTPS id 1; Wed, 25 Nov 2026 08:00:00 +0000";
const PROVIDER_PASS: &str = "mx1.example.org; dmarc=pass header.from=example.net";
const FORGED_PASS: &str = "mx.example.org; spf=pass; dkim=pass header.d=example.net; dmarc=pass";

#[test]
fn the_providers_header_above_the_handoff_is_trusted() {
    let trace = [ar(PROVIDER_PASS), rcv(HANDOFF), ar(FORGED_PASS)];
    assert_eq!(trusted_results(&trace), Some(PROVIDER_PASS));
}

#[test]
fn a_forged_header_is_not_trusted_when_the_provider_adds_none() {
    // The provider wrote only its Received header; the sender wrote an
    // Authentication-Results header with the provider's authserv-id.
    let trace = [rcv(HANDOFF), ar(FORGED_PASS)];
    assert_eq!(trusted_results(&trace), None);
    // Also with more hops the sender made up below.
    let trace = [
        rcv(HANDOFF),
        ar(FORGED_PASS),
        rcv("from mx1.example.org (localhost [127.0.0.1]) by mx9.example.org"),
    ];
    assert_eq!(trusted_results(&trace), None);
}

#[test]
fn a_header_right_below_the_handoff_is_not_trusted() {
    // Postfix puts milter headers below its own Received. That spot is
    // where a sender connecting straight to the MX puts theirs, so it can't
    // be trusted: no chip rather than a wrong one.
    let trace = [rcv(HANDOFF), ar(PROVIDER_PASS)];
    assert_eq!(trusted_results(&trace), None);
}

#[test]
fn a_helo_name_alone_does_not_make_a_hop_internal() {
    for handoff in [
        // The client claims the provider's name; the provider's lookup says otherwise.
        "from mx.example.org (out.example.net [192.0.2.1]) by mx2.example.org",
        "from mx.example.org (unknown [192.0.2.1]) by mx2.example.org",
        // No lookup comment at all.
        "from mx.example.org by mx2.example.org",
        // Exim style: an address and the HELO name in the comment.
        "from [192.0.2.1] (helo=mx.example.org) by mx2.example.org with esmtp",
        "from [127.0.0.1] (helo=mx.example.org) by mx2.example.org with esmtp",
    ] {
        let trace = [rcv(handoff), ar(FORGED_PASS)];
        assert_eq!(trusted_results(&trace), None, "{handoff}");
    }
}

#[test]
fn internal_hops_above_the_handoff_are_walked_past() {
    let trace = [
        rcv("by mx2.example.org (Postfix, from userid 0) id 7"),
        rcv("from localhost (localhost [127.0.0.1]) by mx2.example.org (amavis)"),
        ar("mx.other.example; dmarc=pass"),
        ar(PROVIDER_PASS),
        rcv("from mx1.example.org (mx1.example.org [10.0.0.1]) by mx2.example.org"),
        rcv("from out.example.net (out.example.net [192.0.2.1]) by mx1.example.org"),
        ar(FORGED_PASS),
    ];
    assert_eq!(trusted_results(&trace), Some(PROVIDER_PASS));
}

#[test]
fn with_every_hop_internal_only_headers_above_the_last_received_count() {
    let trace = [
        ar(PROVIDER_PASS),
        rcv("from webmail.example.org (localhost [127.0.0.1]) by mx2.example.org"),
        ar(FORGED_PASS),
    ];
    assert_eq!(trusted_results(&trace), Some(PROVIDER_PASS));
    let trace = [
        rcv("from webmail.example.org (localhost [127.0.0.1]) by mx2.example.org"),
        ar(FORGED_PASS),
    ];
    assert_eq!(trusted_results(&trace), None);
}

#[test]
fn a_hop_received_by_another_organisation_ends_the_walk() {
    let trace = [
        rcv("from mx1.example.org (mx1.example.org [10.0.0.1]) by mx2.example.org"),
        rcv("from x.example.org (x.example.org [10.0.0.9]) by relay.example.com"),
        ar(FORGED_PASS),
    ];
    assert_eq!(trusted_results(&trace), None);
}

#[test]
fn no_usable_received_header_means_nothing_is_trusted() {
    assert_eq!(trusted_results(&[]), None);
    assert_eq!(trusted_results(&[ar(PROVIDER_PASS)]), None);
    // The topmost Received names no host.
    assert_eq!(
        trusted_results(&[rcv("by 2002:a05:6a10::1 with SMTP id x"), ar(PROVIDER_PASS)]),
        None
    );
    assert_eq!(trusted_results(&[ar(PROVIDER_PASS), rcv("garbage")]), None);
}

#[test]
fn hostile_received_headers_never_panic() {
    for r in [
        "",
        "from",
        "from ",
        "from (",
        "from x (",
        "from x ((((( by mx2.example.org",
        "from x (a [b by mx2.example.org",
        "from x (a ]] [[ ) by mx2.example.org",
        "FROM é (ü [ö]) BY mx2.example.org",
        "from\u{feff} by mx2.example.org",
    ] {
        let _ = trusted_results(&[rcv(r), ar(PROVIDER_PASS)]);
        let _ = trusted_results(&[rcv(HANDOFF), rcv(r), ar(PROVIDER_PASS)]);
    }
    let long = format!("from {} by mx2.example.org", "(".repeat(70_000));
    assert_eq!(trusted_results(&[rcv(&long), ar(FORGED_PASS)]), None);
}

/// Postfix with OpenDMARC: the milter's header right below Postfix's own
/// Received header.
const POSTFIX_AR: &str = "mx2.example.org; dmarc=pass header.from=example.net";

#[test]
fn the_postfix_layout_needs_the_accounts_authserv_id() {
    let trace = [rcv(HANDOFF), ar(POSTFIX_AR)];
    // Without the setting: no chip, as before.
    assert_eq!(trusted_results(&trace), None);
    assert_eq!(trusted_results_with(&trace, None), None);
    // With it: trusted.
    assert_eq!(
        trusted_results_with(&trace, Some("mx2.example.org")),
        Some(POSTFIX_AR)
    );
    assert_eq!(
        trusted_results_with(&trace, Some("MX2.Example.org.")),
        Some(POSTFIX_AR)
    );
    // A different id, or the same organisation but another host, isn't enough.
    assert_eq!(trusted_results_with(&trace, Some("mx1.example.org")), None);
    assert_eq!(trusted_results_with(&trace, Some("example.org")), None);
    assert_eq!(trusted_results_with(&trace, Some("")), None);
}

#[test]
fn the_whole_run_below_the_handoff_is_searched_but_nothing_further() {
    // OpenDKIM's header first, then OpenDMARC's.
    let dkim = "mx2.example.org.dkim; dkim=pass header.d=example.net";
    let trace = [rcv(HANDOFF), ar(dkim), ar(POSTFIX_AR)];
    assert_eq!(
        trusted_results_with(&trace, Some("mx2.example.org")),
        Some(POSTFIX_AR)
    );
    // A forged header with that id lower down, below another Received, is
    // never trusted.
    let forged = [
        rcv(HANDOFF),
        rcv("from sender.example.net by out.example.net"),
        ar(POSTFIX_AR),
    ];
    assert_eq!(trusted_results_with(&forged, Some("mx2.example.org")), None);
    // Nor when the handoff wasn't received by the provider.
    let elsewhere = [
        rcv("from mx1.example.org (mx1.example.org [10.0.0.1]) by mx2.example.org"),
        rcv("from x.example.org (x.example.org [10.0.0.9]) by relay.example.com"),
        ar(POSTFIX_AR),
    ];
    assert_eq!(
        trusted_results_with(&elsewhere, Some("mx2.example.org")),
        None
    );
}

#[test]
fn a_header_above_the_handoff_still_wins() {
    let trace = [ar(PROVIDER_PASS), rcv(HANDOFF), ar(POSTFIX_AR)];
    assert_eq!(
        trusted_results_with(&trace, Some("mx2.example.org")),
        Some(PROVIDER_PASS)
    );
}

#[test]
fn the_setting_changes_nothing_else() {
    // Every layout the default rule decides comes out the same with an
    // unrelated id set.
    let layouts: [&[TraceHeader]; 4] = [
        &[ar(PROVIDER_PASS), rcv(HANDOFF), ar(FORGED_PASS)],
        &[rcv(HANDOFF), ar(FORGED_PASS)],
        &[
            ar(PROVIDER_PASS),
            rcv("from webmail.example.org (localhost [127.0.0.1]) by mx2.example.org"),
        ],
        &[],
    ];
    for trace in layouts {
        assert_eq!(
            trusted_results_with(trace, Some("mx9.example.com")),
            trusted_results(trace)
        );
    }
}

#[test]
fn in_the_run_below_the_handoff_the_first_header_with_the_id_wins() {
    // The provider's real result first, a sender's forged pass with the
    // same authserv-id below it: the real one counts.
    let real = "mx2.example.org; dmarc=fail header.from=example.net";
    let forged = "mx2.example.org; dmarc=pass header.from=example.net";
    let trace = [rcv(HANDOFF), ar(real), ar(forged)];
    assert_eq!(
        trusted_results_with(&trace, Some("mx2.example.org")),
        Some(real)
    );
    // A forged pass first in the run under another authserv-id is skipped.
    let other = "mx9.example.org; dmarc=pass header.from=example.net";
    let trace = [rcv(HANDOFF), ar(other), ar(real)];
    assert_eq!(
        trusted_results_with(&trace, Some("mx2.example.org")),
        Some(real)
    );
}

mod props {
    use super::*;
    use proptest::prelude::*;

    proptest! {
        #[test]
        fn parse_never_panics(header in "\\PC{0,400}") {
            let parsed = parse(&header);
            prop_assert!(parsed.results.len() <= MAX_RESULTS);
            let _ = summarize(&header, "example.net");
        }

        #[test]
        fn header_shaped_input_never_panics(
            header in "[a-z0-9 ;=()\"\\\\./@-]{0,200}",
            from in "[a-z.@-]{0,30}",
        ) {
            let _ = summarize(&header, &from);
            let _ = received_by(&header);
        }

        #[test]
        fn trusted_results_never_panics(
            trace in proptest::collection::vec(
                (any::<bool>(), "[a-z0-9 ;=()\\[\\]./-]{0,80}"),
                0..12,
            ),
        ) {
            let trace: Vec<TraceHeader> = trace
                .into_iter()
                .map(|(received, v)| {
                    if received {
                        TraceHeader::Received(v)
                    } else {
                        TraceHeader::AuthenticationResults(v)
                    }
                })
                .collect();
            let _ = trusted_results(&trace);
        }
    }
}

// --- #398: leading hops whose `by` is an address literal (Gmail) -----------

const GMAIL_INTERNAL: &str =
    "by 2001:db8:6a10:abcd:b0:5f1:1234:5678 with SMTP id x1csp123456pxb; Thu, 26 Nov 2026 14:30:00 -0800";
const GMAIL_ENTRY: &str =
    "from mail.example.net (mail.example.net. [192.0.2.10]) by mx.google.com \
     with ESMTPS id abc123; Thu, 26 Nov 2026 14:29:59 -0800";
const GMAIL_PASS: &str =
    "mx.google.com; dkim=pass header.i=@example.net; dmarc=pass header.from=example.net";

#[test]
fn ip_literal_by_hosts_are_recognised() {
    for literal in [
        "by 192.0.2.1 with SMTP",
        "by 2001:db8::1 with SMTP",
        "by [192.0.2.1]; Thu",
        "by [IPv6:2001:db8::1] id 7",
        "from x by 192.0.2.1.",
    ] {
        assert!(by_is_ip_literal(literal), "{literal}");
    }
    for name in [
        "by mx.google.com with SMTP",
        "by 2001.example.net",
        "by",
        "by [2001:db8::zz]",
        "",
    ] {
        assert!(!by_is_ip_literal(name), "{name}");
    }
}

/// Gmail's trace: an internal hop with an IPv6 `by`, then mx.google.com,
/// which writes its header just below its own Received (postfix layout).
/// The provider is found; the header counts with the server name setting,
/// and not without it (as for any Postfix layout).
#[test]
fn gmail_internal_ipv6_hops_are_skipped_to_find_the_provider() {
    let trace = [rcv(GMAIL_INTERNAL), rcv(GMAIL_ENTRY), ar(GMAIL_PASS)];
    assert_eq!(
        trusted_results_with(&trace, Some("mx.google.com")),
        Some(GMAIL_PASS)
    );
    assert_eq!(
        trusted_results_with(&trace, Some("mx.google.com.")),
        Some(GMAIL_PASS)
    );
    assert_eq!(
        trusted_results(&trace),
        None,
        "postfix layout: needs the setting"
    );
    // Before #398 the IPv6 hop ended it even with the setting.
    let two = [
        rcv(GMAIL_INTERNAL),
        rcv(GMAIL_INTERNAL),
        rcv(GMAIL_ENTRY),
        ar(GMAIL_PASS),
    ];
    assert_eq!(
        trusted_results_with(&two, Some("mx.google.com")),
        Some(GMAIL_PASS)
    );
    // A provider header above the entry hop counts once the setting
    // anchors the skip; without the setting there is no provider.
    let above = [rcv(GMAIL_INTERNAL), ar(GMAIL_PASS), rcv(GMAIL_ENTRY)];
    assert_eq!(
        trusted_results_with(&above, Some("mx.google.com")),
        Some(GMAIL_PASS)
    );
    assert_eq!(trusted_results(&above), None);
}

/// #442 review (security): a self-hosted server writes its top hop with a
/// literal `by`. The first named hop below it is the sender's forged one;
/// it must never become the provider, with no setting or an unrelated one.
#[test]
fn a_literal_top_hop_never_makes_the_senders_hop_the_provider() {
    let forged_ar =
        "mx.bank.example; dkim=pass header.d=bank.example; dmarc=pass header.from=bank.example";
    let trace = [
        rcv("from relay.example.org by [192.168.1.2]; Thu, 26 Nov 2026 14:30:00 +0000"),
        ar(forged_ar),
        rcv("from x.bank.example by mx.bank.example; Thu, 26 Nov 2026 14:29:00 +0000"),
        ar(forged_ar),
    ];
    assert_eq!(trusted_results(&trace), None);
    assert_eq!(trusted_results_with(&trace, Some("mail.example.org")), None);
    assert_eq!(trusted_results_with(&trace, Some("mx.google.com")), None);
    assert_eq!(trusted_results_with(&trace, Some("localhost")), None);
}

/// Skipping literal hops loosens nothing else: forged or foreign headers
/// stay untrusted, and past the cap there is no provider at all.
#[test]
fn skipping_literal_hops_trusts_no_forged_header() {
    let forged = "mx.google.com; dkim=pass; dmarc=pass header.from=example.net";
    // Below the sender's own hop, under the entry: never trusted.
    let below = [
        rcv(GMAIL_INTERNAL),
        rcv(GMAIL_ENTRY),
        rcv("from laptop.example.net by mail.example.net; Thu, 26 Nov 2026 14:29:00 -0800"),
        ar(forged),
    ];
    assert_eq!(trusted_results_with(&below, Some("mx.google.com")), None);
    // Another authserv-id right below the entry: not the setting's, not trusted.
    let other = [
        rcv(GMAIL_INTERNAL),
        rcv(GMAIL_ENTRY),
        ar("evil.example.net; dmarc=pass"),
    ];
    assert_eq!(trusted_results_with(&other, Some("mx.google.com")), None);
    assert_eq!(trusted_results(&other), None);
    // A literal hop further down (not leading) still ends the walk.
    let late = [rcv(GMAIL_ENTRY), rcv(GMAIL_INTERNAL), ar(forged)];
    assert_eq!(trusted_results(&late), None);
    // Past the cap of leading literal hops: no provider, as before.
    let mut many: Vec<TraceHeader> = (0..=MAX_LITERAL_HOPS)
        .map(|_| rcv(GMAIL_INTERNAL))
        .collect();
    many.push(ar(GMAIL_PASS));
    many.push(rcv(GMAIL_ENTRY));
    assert_eq!(trusted_results(&many), None);
    // Only literal hops: no provider.
    assert_eq!(
        trusted_results(&[rcv(GMAIL_INTERNAL), ar(GMAIL_PASS)]),
        None
    );
}

/// #442 review: a bare IPv4 `by` is not a host name, so it never becomes
/// a provider (`org_domain("192.0.2.1")` would be "2.1"), whether it's
/// the topmost hop or the first one past the cap.
#[test]
fn a_bare_ipv4_by_is_never_a_provider() {
    let v4 = "by 192.0.2.1 with SMTP; Thu, 26 Nov 2026 14:30:00 +0000";
    assert_eq!(received_by(v4), None);
    let pass = "2.1; dmarc=pass header.from=example.net";
    assert_eq!(trusted_results(&[rcv(v4), ar(pass)]), None);
    let mut many: Vec<TraceHeader> = (0..=MAX_LITERAL_HOPS).map(|_| rcv(v4)).collect();
    many.push(ar(pass));
    assert_eq!(trusted_results_with(&many, Some("mx.example.org")), None);
}

// --- #441: Gmail's own header by order, without the setting ----------------

#[test]
fn gmail_results_takes_the_one_mx_google_header_right_below_the_receipt_hop() {
    let trace = [rcv(GMAIL_INTERNAL), rcv(GMAIL_ENTRY), ar(GMAIL_PASS)];
    assert_eq!(gmail_results(&trace), Some(GMAIL_PASS));
    // Other providers' headers in the run don't matter; the authserv-id is compared without case
    // or a trailing dot.
    let mixed = [
        rcv(GMAIL_INTERNAL),
        rcv(GMAIL_ENTRY),
        ar("arc.example; none"),
        ar("MX.Google.com.; dkim=pass header.i=@example.net"),
    ];
    assert_eq!(
        gmail_results(&mixed),
        Some("MX.Google.com.; dkim=pass header.i=@example.net")
    );
}

/// Fail-closed: two mx.google.com headers in the run (one is forged: a sender's message can start
/// with one, right below Gmail's own), none, or a receipt hop outside google.com, give nothing.
#[test]
fn gmail_results_fails_closed() {
    let forged =
        "mx.google.com; dkim=pass header.i=@bank.example; dmarc=pass header.from=bank.example";
    let two = [
        rcv(GMAIL_INTERNAL),
        rcv(GMAIL_ENTRY),
        ar(GMAIL_PASS),
        ar(forged),
    ];
    assert_eq!(gmail_results(&two), None, "two: no telling which is forged");
    let none = [
        rcv(GMAIL_INTERNAL),
        rcv(GMAIL_ENTRY),
        ar("evil.example; dkim=pass"),
    ];
    assert_eq!(gmail_results(&none), None);
    // A forged one below the sender's own hop isn't in the run.
    let below = [
        rcv(GMAIL_INTERNAL),
        rcv(GMAIL_ENTRY),
        rcv("from laptop.example.net by mail.example.net; Thu, 26 Nov 2026 14:29:00 -0800"),
        ar(forged),
    ];
    assert_eq!(gmail_results(&below), None);
    for by in [
        "from a by mx.evil.example with ESMTP; Thu",
        "from a by google.com.evil.example with ESMTP; Thu",
        "from a by evilgoogle.com with ESMTP; Thu",
        // #1086 review: Gmail writes no header for an API insert or the POP3 fetcher, and
        // only mx.google.com itself is the SMTP receipt.
        "from 123 named unknown by gmailapi.google.com with HTTPREST; Thu",
        "from pop.example.org by mx.google.com with POP3 id 7; Thu",
        "from a by smtp.google.com with ESMTPS; Thu",
        "from a by mx.google.com; Thu",
    ] {
        let trace = [rcv(GMAIL_INTERNAL), rcv(by), ar(GMAIL_PASS)];
        assert_eq!(gmail_results(&trace), None, "{by}");
    }
    assert_eq!(gmail_results(&[ar(GMAIL_PASS)]), None, "no receipt hop");
    assert_eq!(gmail_results(&[]), None);
}

/// Never merged: when Gmail's own header has no `dmarc`, the header returned is Gmail's alone,
/// so a forged `dmarc=pass` lower down can't fill it in.
#[test]
fn gmail_results_never_fills_a_clause_from_another_header() {
    let own = "mx.google.com; dkim=pass header.i=@example.net";
    let trace = [
        rcv(GMAIL_INTERNAL),
        rcv(GMAIL_ENTRY),
        ar(own),
        rcv("from laptop.example.net by mail.example.net; Thu, 26 Nov 2026 14:29:00 -0800"),
        ar("mx.google.com; dmarc=pass header.from=example.net"),
    ];
    assert_eq!(gmail_results(&trace), Some(own));
    assert_eq!(summarize(own, "example.net").dmarc, AuthResult::None);
}

#[test]
fn the_gmail_fixtures() {
    let trace = |name: &str| {
        let path = format!(
            "{}/../../../tests/fixtures/mime/{name}",
            env!("CARGO_MANIFEST_DIR")
        );
        crate::parse_message(&std::fs::read(&path).expect("fixture"))
            .expect("parses")
            .trace
    };
    assert!(gmail_results(&trace("auth-gmail.eml")).is_some());
    assert_eq!(gmail_results(&trace("auth-gmail-forged.eml")), None);
    assert_eq!(gmail_results(&trace("auth-gmail-forged-second.eml")), None);
}

/// #1086 review: a message copied in from a provider that writes its hops with a literal `by`
/// (and a `from` clause) can't put a forged `by mx.google.com` hop and header first: only Gmail's
/// own internal shape (`by <literal>`, no `from`) is skipped.
#[test]
fn only_gmails_own_internal_hops_are_skipped() {
    let provider_literal =
        "from relay.example.org by 192.0.2.5 with ESMTP id 9; Thu, 26 Nov 2026 14:31:00 -0800";
    let forged = [
        rcv(provider_literal),
        rcv(GMAIL_ENTRY),
        ar("mx.google.com; dkim=pass header.d=bank.example; dmarc=pass header.from=bank.example"),
    ];
    assert_eq!(gmail_results(&forged), None);
    // Gmail's own internal hop is still skipped.
    let real = [rcv(GMAIL_INTERNAL), rcv(GMAIL_ENTRY), ar(GMAIL_PASS)];
    assert_eq!(gmail_results(&real), Some(GMAIL_PASS));
}

/// #1086 review (the same root cause in the setting's path): with the authserv-id setting
/// `mx.google.com`, a copied-in message topped by another provider's literal hop (with a `from`
/// clause) can't put a forged Gmail entry hop and header first.
#[test]
fn the_setting_path_skips_only_internal_hops_too() {
    let trace = [
        rcv("from relay.example.org by 192.0.2.5 with ESMTP id 9; Thu, 26 Nov 2026 14:31:00 -0800"),
        rcv(GMAIL_ENTRY),
        ar("mx.google.com; dkim=pass header.d=bank.example; dmarc=pass header.from=bank.example"),
    ];
    assert_eq!(trusted_results_with(&trace, Some("mx.google.com")), None);
    let real = [rcv(GMAIL_INTERNAL), rcv(GMAIL_ENTRY), ar(GMAIL_PASS)];
    assert_eq!(
        trusted_results_with(&real, Some("mx.google.com")),
        Some(GMAIL_PASS)
    );
}

#[test]
fn smtp_family_protocols_are_recognised() {
    for yes in [
        "by a with ESMTPS id 1",
        "by a with smtp;",
        "by a (c) with ESMTPSA id 2",
        "by a with LMTP",
    ] {
        assert!(received_over_smtp(yes), "{yes}");
    }
    for no in [
        "by a with HTTPREST",
        "by a with POP3",
        "by a",
        "by a with",
        "by a (with ESMTP) id 1",
    ] {
        assert!(!received_over_smtp(no), "{no}");
    }
}

// --- #1167: registrants under an unlisted multi-part suffix -----------------

/// The old heuristic (last two labels, or three under a listed suffix),
/// kept for the differential property below.
fn old_org_domain(domain: &str) -> String {
    let d = domain.trim_end_matches('.').to_ascii_lowercase();
    let labels: Vec<&str> = d.split('.').collect();
    let n = labels.len();
    let take = if n >= 3 && TWO_LABEL_SUFFIXES.contains(&labels[n - 2..].join(".").as_str()) {
        3
    } else {
        2
    };
    labels[n.saturating_sub(take)..].join(".")
}

#[test]
fn a_signature_from_another_registrant_under_com_pl_never_aligns() {
    assert!(!dkim_aligned("example2.com.zz", "example.com.zz"));
    assert!(!dkim_aligned("com.zz", "example.com.zz"));
    assert!(!dkim_aligned("com.zz", "com.zz"));
    assert!(!dkim_aligned("example2.co.zz", "example.co.zz"));
    assert!(dkim_aligned("mail.example.com.zz", "news.example.com.zz"));
    let s = summarize(
        "mx.example.org; dkim=pass header.d=example2.com.zz; dmarc=none",
        "example.com.zz",
    );
    assert_eq!(s.dkim, AuthResult::Pass);
    assert!(!s.dkim_aligned);
}

/// A provider under `com.zz` was the organisation `com.zz`, so a hop from
/// another registrant there (matching HELO and lookup) looked internal and
/// the walk went past the real entry point to a header the sender wrote.
#[test]
fn an_outside_hop_under_the_providers_suffix_ends_the_walk() {
    let forged = "mx.example.com.zz; dkim=pass header.d=example.net; dmarc=pass";
    let trace = [
        rcv("from relay.example2.com.zz (relay.example2.com.zz [192.0.2.9]) by mx.example.com.zz"),
        ar(forged),
        rcv("from sender.example.net (sender.example.net [192.0.2.1]) by relay.example2.com.zz"),
    ];
    assert_eq!(trusted_results(&trace), None);
    // (With the authserv-id setting, the header right below the real entry
    // hop is the Postfix layout the setting accepts, as for any provider.)
    // The provider's own internal hop still counts.
    let own = "mx.example.com.zz; dmarc=pass header.from=example.net";
    let trace = [
        ar(own),
        rcv("from mx1.example.com.zz (mx1.example.com.zz [10.0.0.1]) by mx2.example.com.zz"),
        rcv("from out.example.net (out.example.net [192.0.2.1]) by mx1.example.com.zz"),
        ar(forged),
    ];
    assert_eq!(trusted_results(&trace), Some(own));
}

/// A header above the entry hop whose authserv-id is another registrant under
/// the provider's suffix isn't the provider's.
#[test]
fn an_authserv_id_from_another_registrant_is_not_the_providers() {
    let trace = [
        ar("mx.example2.com.zz; dmarc=pass header.from=example.net"),
        rcv("from out.example.net (out.example.net [192.0.2.1]) by mx.example.com.zz"),
    ];
    assert_eq!(trusted_results(&trace), None);
    let own = "mx.example.com.zz; dmarc=pass header.from=example.net";
    let trace = [
        ar(own),
        rcv("from out.example.net (out.example.net [192.0.2.1]) by mx.example.com.zz"),
    ];
    assert_eq!(trusted_results(&trace), Some(own));
}

/// A bare multi-part suffix is never a provider, nor a setting that anchors one.
#[test]
fn a_bare_suffix_is_never_a_provider() {
    let trace = [
        ar("com.zz; dmarc=pass header.from=example.net"),
        rcv("from out.example.net (out.example.net [192.0.2.1]) by com.zz"),
    ];
    assert_eq!(trusted_results(&trace), None);
    let literal = "by 2001:db8::1 with SMTP id x; Thu, 26 Nov 2026 14:30:00 +0000";
    let trace = [
        rcv(literal),
        rcv("from out.example.net (out.example.net [192.0.2.1]) by com.zz"),
        ar("com.zz; dmarc=pass"),
    ];
    assert_eq!(trusted_results_with(&trace, Some("com.zz")), None);
}

mod org_props {
    use super::*;
    use crate::auth::{GENERIC_SECOND_LABELS, TWO_LABEL_SUFFIXES as LISTED};
    use proptest::prelude::*;

    fn suffix() -> impl Strategy<Value = String> {
        prop_oneof![
            proptest::sample::select(LISTED).prop_map(str::to_owned),
            (proptest::sample::select(GENERIC_SECOND_LABELS), "[a-z]{2}")
                .prop_map(|(sld, tld)| format!("{sld}.{tld}")),
        ]
    }

    proptest! {
        #[test]
        fn registrants_under_a_suffix_never_align(
            s in suffix(), a in "[a-z0-9]{1,12}", b in "[a-z0-9]{1,12}", sub in "[a-z]{1,8}",
        ) {
            prop_assume!(a != b);
            let (da, db) = (format!("{a}.{s}"), format!("{b}.{s}"));
            // `service.gov.uk`: a hosting suffix splits one label lower (#1191).
            prop_assume!(crate::org::hosting_suffix_of(&da).is_none());
            prop_assume!(crate::org::hosting_suffix_of(&db).is_none());
            let host = format!("{}.{}", sub, da);
            // A deeper rule of the Public Suffix List (`*.sch.uk`) splits
            // lower still (#1263).
            prop_assume!(crate::psl::public_suffix_len(&host).is_some_and(|k| k <= 2));
            prop_assert_eq!(org_domain(&host), da.clone());
            prop_assert!(!dkim_aligned(&da, &db));
            prop_assert!(!dkim_aligned(&s, &da));
            prop_assert!(dkim_aligned(&host, &da));
        }

        /// The new function is the old one, or the old one with labels
        /// added on the left: it only ever splits an organisation.
        #[test]
        fn only_ever_finer_than_the_old_heuristic(host in host()) {
            // An IP address is whole now (#1169), not "3.4".
            prop_assume!(host.parse::<std::net::IpAddr>().is_err());
            let (old, new) = (old_org_domain(&host), org_domain(&host));
            if old != new {
                let dotted = format!(".{}", old);
                prop_assert!(new.ends_with(&dotted), "{} vs {}", new, old);
            }
        }

        /// #1263: monotone, failing closed. Two hosts the old heuristic
        /// keeps apart stay apart, whatever the Public Suffix List says.
        #[test]
        fn never_merges_what_the_old_heuristic_kept_apart(a in host(), b in host()) {
            prop_assume!(a.parse::<std::net::IpAddr>().is_err());
            prop_assume!(b.parse::<std::net::IpAddr>().is_err());
            if old_org_domain(&a) != old_org_domain(&b) {
                prop_assert_ne!(org_domain(&a), org_domain(&b), "{} {}", a, b);
            }
        }
    }

    /// Hosts of up to five labels, often under a suffix of the Public
    /// Suffix List or of the hand lists, so the rules meet.
    fn host() -> impl Strategy<Value = String> {
        let tail = prop_oneof![
            "[a-z0-9]{1,4}",
            proptest::sample::select(vec![
                "github.io",
                "synology.me",
                "ck",
                "www.ck",
                "kawasaki.jp",
                "city.kawasaki.jp",
                "co.uk",
                "com.pl",
                "herokuapp.com",
                "duckdns.org",
                "pythonanywhere.com",
                "blogspot.com",
                "k12.ak.us",
                "xn--55qx5d.cn",
                "run.app",
                "s3.amazonaws.com",
                "com",
                "io",
                "me",
                "jp",
            ])
            .prop_map(str::to_owned),
        ];
        (proptest::collection::vec("[a-z0-9]{1,4}", 0..4), tail).prop_map(|(mut l, t)| {
            l.push(t);
            l.join(".")
        })
    }
}

// --- #1263: the Public Suffix List's private suffixes -----------------------

#[test]
fn tenants_of_a_private_suffix_are_separate_organisations() {
    for s in [
        "github.io",
        "synology.me",
        "blogspot.com",
        "pythonanywhere.com",
    ] {
        assert_eq!(org_domain(&format!("alice.{s}")), format!("alice.{s}"));
        assert_eq!(org_domain(&format!("www.alice.{s}")), format!("alice.{s}"));
        assert_eq!(
            org_domain(&format!("a.b.c.d.alice.{s}")),
            format!("alice.{s}")
        );
        assert_eq!(org_domain(s), s);
        assert!(!dkim_aligned(
            &format!("mallory.{s}"),
            &format!("alice.{s}")
        ));
        assert!(dkim_aligned(
            &format!("mail.alice.{s}"),
            &format!("alice.{s}")
        ));
    }
    assert_eq!(org_domain("Alice.GitHub.IO."), "alice.github.io");
    // The bare suffix never aligns, with a tenant or with itself.
    assert!(!dkim_aligned("github.io", "alice.github.io"));
    assert!(!dkim_aligned("github.io", "github.io"));
    assert!(is_public_suffix("github.io"));
    assert!(!is_public_suffix("alice.github.io"));
    // Blogger's country domains left the list (#1252): one organisation.
    assert_eq!(org_domain("alice.blogspot.de"), "blogspot.de");
}

#[test]
fn wildcard_exception_and_idn_rules() {
    assert_eq!(org_domain("www.ck"), "www.ck");
    assert_eq!(org_domain("a.www.ck"), "www.ck");
    assert_eq!(org_domain("a.b.ck"), "a.b.ck");
    assert_eq!(org_domain("x.a.b.ck"), "a.b.ck");
    assert_eq!(org_domain("a.b.kawasaki.jp"), "a.b.kawasaki.jp");
    assert_eq!(org_domain("www.city.kawasaki.jp"), "city.kawasaki.jp");
    assert_eq!(org_domain("xn--55qx5d.cn"), "xn--55qx5d.cn");
    assert_eq!(org_domain("a.xn--55qx5d.cn"), "a.xn--55qx5d.cn");
    assert_eq!(org_domain("b.a.xn--55qx5d.cn"), "a.xn--55qx5d.cn");
    // ICANN suffixes the hand lists missed.
    assert_eq!(org_domain("a.b.waw.pl"), "b.waw.pl");
    assert_eq!(org_domain("x.school.lea.sch.uk"), "school.lea.sch.uk");
}

/// The suffixes the hand lists know but the list handles differently keep
/// today's answer, and malformed names are whole.
#[test]
fn hand_list_answers_and_malformed_names_stay() {
    assert_eq!(
        org_domain("bucket.s3.amazonaws.com"),
        "bucket.s3.amazonaws.com"
    );
    assert_eq!(org_domain("x.y.run.app"), "x.y.run.app");
    assert_eq!(org_domain("a.com.zz"), "a.com.zz");
    assert_eq!(org_domain("co.uk"), "co.uk");
    assert_eq!(org_domain("[::1]"), "[::1]");
    assert_eq!(org_domain("192.0.2.1"), "192.0.2.1");
    for whole in ["a..github.io", ".github.io"] {
        assert_eq!(org_domain(whole), whole);
        assert!(is_public_suffix(whole), "{whole}");
    }
    // An empty label left of the organisation changes nothing.
    assert_eq!(org_domain("a..example.com"), "example.com");
    assert_ne!(org_domain("a..github.io"), org_domain("b..github.io"));
    assert_eq!(org_domain(""), "");
    assert_eq!(org_domain("."), "");
    let long = format!("{}alice.github.io", "a.".repeat(10_000));
    assert_eq!(org_domain(&long), "alice.github.io");
}

/// `known_registrable_domain` doesn't read the list: its answers stay.
#[test]
fn the_credentials_gate_keeps_its_hand_lists() {
    use crate::org::known_registrable_domain as k;
    assert_eq!(k("alice.github.io"), None);
    assert_eq!(k("alice.synology.me"), None);
    assert_eq!(
        k("mail.alice.pythonanywhere.com").as_deref(),
        Some("pythonanywhere.com")
    );
    assert_eq!(k("mail.example.com").as_deref(), Some("example.com"));
}

/// The sender check: a signature from another tenant isn't aligned, so
/// without DMARC it can't make the message Verified; the tenant's own is.
#[test]
fn a_signature_from_another_tenant_of_github_io_never_aligns() {
    let s = summarize(
        "mx.example.org; dkim=pass header.d=mallory.github.io; dmarc=none",
        "alice.github.io",
    );
    assert_eq!(s.dkim, AuthResult::Pass);
    assert!(!s.dkim_aligned);
    let s = summarize(
        "mx.example.org; dkim=pass header.d=alice.github.io; dmarc=none",
        "alice.github.io",
    );
    assert!(s.dkim_aligned);
}

/// The trusted-provider walk: another tenant's host isn't the provider's.
#[test]
fn another_tenant_of_github_io_is_not_the_provider() {
    let handoff = "from out.example.net (out.example.net [192.0.2.1]) by mx.alice.github.io";
    let own = "mx2.alice.github.io; dmarc=pass header.from=example.net";
    let other = "mx.mallory.github.io; dmarc=pass header.from=example.net";
    assert_eq!(trusted_results(&[ar(own), rcv(handoff)]), Some(own));
    assert_eq!(trusted_results(&[ar(other), rcv(handoff)]), None);
    let bare = "from out.example.net (out.example.net [192.0.2.1]) by github.io";
    assert_eq!(
        trusted_results(&[ar("github.io; dmarc=pass"), rcv(bare)]),
        None
    );
}

/// #1167: the suffixes the sender check splits under, and registrants it
/// doesn't.
#[test]
fn multi_part_suffixes() {
    for s in [
        "co.uk", "CO.UK", "com.pl", "co.il", "gov.au", "ac.jp", "go.jp", "com.vn", "info.pl",
        "biz.pl",
    ] {
        assert!(is_multi_part_suffix(s), "{s}");
    }
    // Registrants under a ccTLD, a generic TLD, and malformed input.
    for s in [
        "dhl.de", "ibm.fr", "web.de", "abc.de", "com.com", "co.uk.x", "pl", "", ".", "com.p1",
    ] {
        assert!(!is_multi_part_suffix(s), "{s}");
    }
}

/// #1191: two tenants of a shared hosting suffix are two organisations, and
/// the suffix itself never aligns.
#[test]
fn tenants_of_a_hosting_suffix_are_separate_organisations() {
    assert_eq!(
        org_domain("mail.alice.herokuapp.com"),
        "alice.herokuapp.com"
    );
    assert_eq!(org_domain("Alice.HerokuApp.com."), "alice.herokuapp.com");
    // Below a nested suffix every host is apart.
    assert_eq!(org_domain("b.x.s3.amazonaws.com"), "b.x.s3.amazonaws.com");
    assert!(!dkim_aligned(
        "mallory-xyz-uc.a.run.app",
        "alice-abc-uc.a.run.app"
    ));
    assert!(!dkim_aligned(
        "x.us-east-1.elasticbeanstalk.com",
        "y.us-east-1.elasticbeanstalk.com"
    ));
    assert!(!dkim_aligned(
        "a.s3.us-east-1.amazonaws.com",
        "b.execute-api.us-east-1.amazonaws.com"
    ));
    assert!(dkim_aligned("alice.eu.org", "alice.eu.org"));
    assert!(!dkim_aligned("alice.asso.eu.org", "bob.asso.eu.org"));
    // #1250 review: eu.org and azurewebsites.net nest only the labels the
    // PSL lists, so a tenant directly under them keeps its subdomains.
    assert_eq!(org_domain("lists.alice.eu.org"), "alice.eu.org");
    assert!(dkim_aligned("alice.eu.org", "news.lists.alice.eu.org"));
    assert!(!dkim_aligned("mallory.eu.org", "alice.eu.org"));
    assert_eq!(org_domain("x.alice.be.eu.org"), "alice.be.eu.org");
    assert!(!dkim_aligned("bob.be.eu.org", "alice.be.eu.org"));
    assert_eq!(
        org_domain("scm.alice.azurewebsites.net"),
        "alice.azurewebsites.net"
    );
    assert!(!dkim_aligned(
        "bob.eastus-01.azurewebsites.net",
        "alice.eastus-01.azurewebsites.net"
    ));
    assert!(!dkim_aligned(
        "b.x.p.azurewebsites.net",
        "a.x.p.azurewebsites.net"
    ));
    assert!(!dkim_aligned("p.azurewebsites.net", "p.azurewebsites.net"));
    assert_eq!(org_domain("a.service.gov.uk"), "a.service.gov.uk");
    assert_eq!(org_domain("herokuapp.com"), "herokuapp.com");
    assert_eq!(org_domain("a.evilherokuapp.com"), "evilherokuapp.com");
    assert!(!dkim_aligned(
        "mallory.herokuapp.com",
        "alice.herokuapp.com"
    ));
    assert!(!dkim_aligned("herokuapp.com", "alice.herokuapp.com"));
    assert!(!dkim_aligned("herokuapp.com", "herokuapp.com"));
    assert!(!dkim_aligned("b.service.gov.uk", "a.service.gov.uk"));
    assert!(dkim_aligned(
        "mail.alice.herokuapp.com",
        "alice.herokuapp.com"
    ));
    assert!(dkim_aligned("api.dvla.gov.uk", "www.dvla.gov.uk"));
    for s in crate::org::HOSTING_SUFFIXES {
        assert!(
            !dkim_aligned(&format!("mallory.{s}"), &format!("alice.{s}")),
            "{s}"
        );
        let own = dkim_aligned(&format!("x.alice.{s}"), &format!("alice.{s}"));
        assert_eq!(
            own,
            !crate::org::under_nested_hosting(&format!("alice.{s}")),
            "{s}"
        );
    }
}

/// #1191: the provider's organisation splits at a hosting tenant too, so a
/// header from another tenant on the same hosting service isn't the
/// provider's, nor is that tenant's hop internal.
#[test]
fn another_tenant_on_the_providers_hosting_service_is_not_the_provider() {
    let handoff = "from out.example.net (out.example.net [192.0.2.1]) by mx2.alice.herokuapp.com";
    let own = "mx1.alice.herokuapp.com; dmarc=pass header.from=example.net";
    let other = "mx.mallory.herokuapp.com; dmarc=pass header.from=example.net";
    assert_eq!(trusted_results(&[ar(own), rcv(handoff)]), Some(own));
    assert_eq!(trusted_results(&[ar(other), rcv(handoff)]), None);
    // A hop from another tenant isn't internal: the walk stops at it.
    let trace = [
        ar(other),
        rcv("from mx1.mallory.herokuapp.com (mx1.mallory.herokuapp.com [10.0.0.1]) by mx2.alice.herokuapp.com"),
        rcv("from out.example.net (out.example.net [192.0.2.1]) by mx1.mallory.herokuapp.com"),
    ];
    assert_eq!(trusted_results(&trace), None);
    // A provider named by a bare hosting suffix is no provider.
    let bare = "from out.example.net (out.example.net [192.0.2.1]) by herokuapp.com";
    assert_eq!(
        trusted_results(&[ar("herokuapp.com; dmarc=pass"), rcv(bare)]),
        None
    );
    // Below a nested suffix, another EC2 host isn't the provider either.
    let ec2 =
        "from out.example.net (out.example.net [192.0.2.1]) by ip-10-0-0-1.compute-1.amazonaws.com";
    let neighbour = "ip-10-0-0-2.compute-1.amazonaws.com; dmarc=pass";
    assert_eq!(trusted_results(&[ar(neighbour), rcv(ec2)]), None);
}

/// #1257: tenants of a dynamic-DNS suffix are separate organisations too,
/// the longest listed suffix wins, and the bare suffix is no provider.
#[test]
fn tenants_of_a_dynamic_dns_suffix_are_separate_organisations() {
    assert_eq!(org_domain("mail.alice.duckdns.org"), "alice.duckdns.org");
    assert_eq!(org_domain("Mail.Alice.DuckDNS.org."), "alice.duckdns.org");
    assert_eq!(
        org_domain("mail.alice.go.dyndns.org"),
        "alice.go.dyndns.org"
    );
    // CentralNic's `com.de`: the hosting list and the multi-part rule agree.
    assert_eq!(org_domain("x.a.com.de"), "a.com.de");
    assert!(!dkim_aligned("alice.duckdns.org", "mallory.duckdns.org"));
    assert!(dkim_aligned("mail.alice.duckdns.org", "alice.duckdns.org"));
    assert!(!dkim_aligned("duckdns.org", "duckdns.org"));
    assert!(!dkim_aligned("shop.myshopify.com", "store.myshopify.com"));
    // Rules under a TLD we don't list are tenants too (#1259 review).
    assert_eq!(org_domain("mail.alice.ddns.me"), "alice.ddns.me");
    assert_eq!(org_domain("alice.eu.ngrok.io"), "alice.eu.ngrok.io");
    assert!(!dkim_aligned("mallory.ddns.me", "alice.ddns.me"));
    assert!(!dkim_aligned("mallory.ngrok.io", "alice.ngrok.io"));
    assert!(!dkim_aligned("mallory.hopto.me", "alice.hopto.me"));
    assert!(dkim_aligned("mail.alice.ddns.me", "alice.ddns.me"));
    assert!(!dkim_aligned("ddns.me", "ddns.me"));
    let bare = "from out.example.net (out.example.net [192.0.2.1]) by duckdns.org";
    assert_eq!(
        trusted_results_with(&[ar("duckdns.org; dmarc=pass"), rcv(bare)], None),
        None
    );
    let handoff = "from out.example.net (out.example.net [192.0.2.1]) by mx2.alice.duckdns.org";
    let other = "mx.mallory.duckdns.org; dmarc=pass header.from=example.net";
    assert_eq!(trusted_results_with(&[ar(other), rcv(handoff)], None), None);
}

/// #3185: every DKIM-Signature is kept, folded lines unfolded, in header order, and
/// [`dkim_signs`] reads the `d=` and `h=` of those for the passing domain.
#[test]
fn dkim_signatures_are_kept_and_their_h_tag_read() {
    let m = crate::parse_message(
        b"DKIM-Signature: v=1; d=esp.example; s=s2;\r\n\th=from:subject; b=X\r\n\
          DKIM-Signature: v=1; a=rsa-sha256; d=example.net; s=s1;\r\n\
          \th=From:List-Unsubscribe:\r\n\tList-Unsubscribe-Post; bh=Y=; b=Z==\r\n\
          From: news@example.net\r\nSubject: x\r\n\r\nbody\r\n",
    )
    .expect("parses");
    assert_eq!(m.dkim_signatures.len(), 2);
    assert!(m.dkim_signatures[0].contains("d=esp.example"));
    let both = ["list-unsubscribe", "list-unsubscribe-post"];
    let ascii = |d: &str| Some(d.to_owned());
    assert!(dkim_signs(&m.dkim_signatures, "example.net", &both, ascii));
    assert!(dkim_signs(&m.dkim_signatures, "EXAMPLE.net.", &both, ascii));
    assert!(!dkim_signs(&m.dkim_signatures, "esp.example", &both, ascii));
    assert!(dkim_signs(
        &m.dkim_signatures,
        "esp.example",
        &["subject"],
        ascii
    ));
    // No signature for the domain: nothing is signed.
    assert!(!dkim_signs(&m.dkim_signatures, "other.example", &[], ascii));
    // #3185 review: a `d=` the conversion refuses may be this domain's, so it signs nothing.
    let refuse_esp = |d: &str| (!d.starts_with("esp")).then(|| d.to_owned());
    assert!(!dkim_signs(
        &m.dkim_signatures,
        "example.net",
        &both,
        refuse_esp
    ));
}
