//! #555 A's oracle: fixture messages (`tests/fixtures/mime/trusted-images-*.eml`)
//! against a store with trusted entries.

use super::*;
use mailcrane_store::{NewAccount, Security};

const NOW: i64 = 1_800_000_000;

fn parsed(name: &str) -> ParsedMessage {
    let path = format!(
        "{}/../../../tests/fixtures/mime/{name}",
        env!("CARGO_MANIFEST_DIR")
    );
    let raw = std::fs::read(&path).unwrap_or_else(|e| panic!("{path}: {e}"));
    mailcrane_mime::parse_message(&raw).expect("parses")
}

fn store() -> (Store, AccountId) {
    let store = Store::open_in_memory().expect("store");
    let account = store
        .insert_account(&NewAccount {
            display_name: "Bob".into(),
            email: "bob@example.org".into(),
            imap_host: "localhost".into(),
            imap_port: 993,
            imap_security: Security::Tls,
            smtp_host: "localhost".into(),
            smtp_port: 465,
            smtp_security: Security::Tls,
            username: "bob@example.org".into(),
        })
        .expect("account");
    (store, account)
}

#[test]
fn a_trusted_sender_with_a_passing_check_is_allowed() {
    let (store, account) = store();
    let m = parsed("trusted-images-pass.eml");
    assert!(
        !images_allowed(&store, account, &m, None).expect("read"),
        "not trusted yet"
    );
    // The From is `Ana@Example.NET`: offered normalised.
    assert_eq!(
        image_trust_offer(&m, None),
        Some(TrustOffer {
            address: "ana@example.net".into(),
            domain: "example.net".into()
        })
    );
    trust(&store, account, TrustKind::Address, "ANA@example.net ", NOW).expect("trusted");
    assert!(images_allowed(&store, account, &m, None).expect("read"));
    assert!(untrust(&store, account, TrustKind::Address, "ana@example.net").expect("untrusted"));
    assert!(
        !images_allowed(&store, account, &m, None).expect("read"),
        "removal takes effect"
    );
    trust(&store, account, TrustKind::Domain, "Example.Net.", NOW).expect("trusted");
    assert!(
        images_allowed(&store, account, &m, None).expect("read"),
        "the exact domain"
    );
}

#[test]
fn the_same_from_without_a_passing_trusted_check_asks() {
    let (store, account) = store();
    trust(&store, account, TrustKind::Address, "ana@example.net", NOW).expect("trusted");
    trust(&store, account, TrustKind::Domain, "example.net", NOW).expect("trusted");
    for name in [
        "trusted-images-fail.eml",
        "trusted-images-forged.eml",
        "trusted-images-third-party.eml",
    ] {
        let m = parsed(name);
        assert!(
            !images_allowed(&store, account, &m, None).expect("read"),
            "{name}"
        );
        assert_eq!(image_trust_offer(&m, None), None, "{name}: no offer");
    }
}

#[test]
fn a_trusted_domain_covers_neither_lookalikes_nor_subdomains() {
    let (store, account) = store();
    trust(&store, account, TrustKind::Domain, "example.net", NOW).expect("trusted");
    for name in [
        "trusted-images-lookalike.eml",
        "trusted-images-subdomain.eml",
    ] {
        let m = parsed(name);
        // Authenticated for its own domain, so it may be offered, but not allowed.
        assert!(image_trust_offer(&m, None).is_some(), "{name}");
        assert!(
            !images_allowed(&store, account, &m, None).expect("read"),
            "{name}"
        );
    }
}

#[test]
fn values_are_normalised_or_refused() {
    use TrustKind::{Address, Domain};
    assert_eq!(
        normalize(Domain, " EXAMPLE.org. ").as_deref(),
        Some("example.org")
    );
    assert_eq!(
        normalize(Domain, "bücher.example").as_deref(),
        Some("xn--bcher-kva.example")
    );
    assert_eq!(
        normalize(Address, "Ana@Bücher.Example").as_deref(),
        Some("ana@xn--bcher-kva.example")
    );
    let long = format!("{}.example", "a".repeat(250));
    for bad in [
        "",
        " ",
        "ex\r\nample.org",
        "example.org\0",
        "a..b",
        ".example.org",
        "[192.0.2.1]",
        "exa mple.org",
        &long,
    ] {
        assert_eq!(normalize(Domain, bad), None, "{bad:?}");
    }
    // Control, bidi and invisible characters (#978 review).
    for bad in [
        "x\u{202e}moc.knab@evil.example",
        "ana\u{200b}@example.org",
        "ana\u{2066}@example.org",
        "ana\u{1b}@example.org",
        "ana\u{7f}@example.org",
        "ana@exa\u{200d}mple.org",
        "ana\u{feff}@example.org",
        // #1498: variation selectors and unassigned default-ignorables.
        "ana\u{fe00}@example.org",
        "ana@exa\u{e0100}mple.org",
        "ana\u{fff0}@example.org",
    ] {
        assert_eq!(normalize(Address, bad), None, "{bad:?}");
    }
    assert_eq!(normalize(Domain, "exa\u{202e}mple.org"), None);
    for bad in [
        "",
        "@example.org",
        "ana@",
        "ana",
        "a na@example.org",
        "<ana@example.org>",
        "ana@example.org\r\nBcc: x@example.org",
        "ana@@example.org",
    ] {
        assert_eq!(normalize(Address, bad), None, "{bad:?}");
    }
    let (store, account) = store();
    assert!(matches!(
        trust(&store, account, Domain, "bad\nvalue", NOW),
        Err(TrustError::Invalid)
    ));
    assert!(
        list(&store, account).expect("list").is_empty(),
        "nothing stored"
    );
}

#[test]
fn the_list_round_trips_and_ignores_repeats() {
    let (store, account) = store();
    trust(&store, account, TrustKind::Address, "ana@example.net", NOW).expect("trusted");
    trust(
        &store,
        account,
        TrustKind::Address,
        "Ana@Example.net",
        NOW + 1,
    )
    .expect("again");
    trust(&store, account, TrustKind::Domain, "example.com", NOW + 2).expect("trusted");
    let listed = list(&store, account).expect("list");
    assert_eq!(listed.len(), 2);
    assert_eq!(
        (
            listed[0].kind,
            listed[0].value.as_str(),
            listed[0].created_at
        ),
        (TrustKind::Address, "ana@example.net", NOW)
    );
    assert_eq!(
        (listed[1].kind, listed[1].value.as_str()),
        (TrustKind::Domain, "example.com")
    );
    assert!(
        !untrust(&store, account, TrustKind::Domain, "example.org").expect("untrust"),
        "wasn't trusted"
    );
}

/// #1498 self-review: an entry an older check let in, and `normalize` now
/// refuses, can still be removed from the list.
#[test]
fn an_entry_now_refused_can_still_be_removed() {
    let (store, account) = store();
    let old = "ana\u{fe00}@example.org";
    assert_eq!(normalize(TrustKind::Address, old), None);
    store
        .trust_image_sender(account, TrustKind::Address, old, NOW)
        .expect("saved before #1498");
    assert!(untrust(&store, account, TrustKind::Address, old).expect("untrust"));
    assert!(list(&store, account).expect("list").is_empty());
    // A refused value that matches no entry is still Invalid, not a silent
    // success (#1498 self-review round 2).
    for bad in [old, "bad\nvalue", ""] {
        assert!(
            matches!(
                untrust(&store, account, TrustKind::Address, bad),
                Err(TrustError::Invalid)
            ),
            "{bad:?}"
        );
    }
}

/// #978 review: each half of the rule on its own, and DMARC only for exactly the From domain.
#[test]
fn dkim_alone_or_dmarc_alone_for_exactly_the_from_domain() {
    let (store, account) = store();
    trust(&store, account, TrustKind::Domain, "example.net", NOW).expect("trusted");
    let message = |results: &str| {
        let raw = format!(
            "Authentication-Results: mx1.example.org; {results}\r\n\
             Received: from out.example.net by mx2.example.org with ESMTPS; \
             Wed, 25 Nov 2026 08:00:00 +0000\r\n\
             From: Ana <ana@example.net>\r\nTo: bob@example.org\r\nSubject: x\r\n\r\nx\r\n"
        );
        mailcrane_mime::parse_message(raw.as_bytes()).expect("parses")
    };
    for (results, want) in [
        ("dkim=pass header.d=example.net; dmarc=none", true),
        ("dkim=none; dmarc=pass header.from=example.net", true),
        // DMARC passed, but for another domain than the From's.
        (
            "dkim=fail header.d=example.net; dmarc=pass header.from=other.example",
            false,
        ),
        ("dkim=none; dmarc=pass header.from=mail.example.net", false),
        // A subdomain's signature first doesn't hide the domain's own.
        (
            "dkim=pass header.d=mail.example.net; dkim=pass header.d=example.net; dmarc=none",
            true,
        ),
        ("dkim=pass header.d=mail.example.net; dmarc=none", false),
        (
            "spf=pass smtp.mailfrom=example.net; dkim=none; dmarc=none",
            false,
        ),
        // A `;` inside a quoted, sender-written value is not a result separator (#978 review).
        (
            "spf=pass smtp.mailfrom=\"x; dkim=pass header.d=example.net \"@evil.example; \
             dkim=pass header.d=evil.example; dmarc=none",
            false,
        ),
        ("dkim=pass header.i=@example.net; dmarc=none", true),
    ] {
        let m = message(results);
        assert_eq!(
            images_allowed(&store, account, &m, None).expect("read"),
            want,
            "{results}"
        );
        assert_eq!(image_trust_offer(&m, None).is_some(), want, "{results}");
    }
}

/// #441: trusted images read the same trusted header as the sender check, so a Gmail account's
/// trusted sender loads its images without the server name setting, and other accounts don't.
#[test]
fn a_google_accounts_trusted_sender_follows_gmails_own_header() {
    let (store, account) = store();
    trust(&store, account, TrustKind::Domain, "example.net", NOW).expect("trusted");
    let m = parsed("auth-gmail.eml");
    assert!(images_allowed_for(&store, account, &m, None, true).expect("read"));
    assert!(!images_allowed_for(&store, account, &m, None, false).expect("read"));
    assert!(image_trust_offer_for(&parsed("auth-gmail-forged-second.eml"), None, true).is_none());
}

/// #2672 self-review: a From address that shows another organisation's by
/// itself, here through a fullwidth `@` in its local part, gets no offer:
/// "Always load images from" would name the bank's address. Its plain form
/// still does.
#[test]
fn an_address_claiming_another_organisation_gets_no_offer() {
    let raw = std::fs::read(format!(
        "{}/../../../tests/fixtures/mime/trusted-images-pass.eml",
        env!("CARGO_MANIFEST_DIR")
    ))
    .expect("fixture");
    let raw = String::from_utf8(raw).expect("utf-8");
    for (from, offered) in [
        ("security\u{FF20}yourbank.example@Example.NET", false),
        ("security.yourbank@Example.NET", true),
    ] {
        let m = mailcrane_mime::parse_message(raw.replacen("Ana@Example.NET", from, 1).as_bytes())
            .expect("parses");
        assert_eq!(image_trust_offer(&m, None).is_some(), offered, "{from}");
    }
}
