use super::*;

fn own(list: &[&str]) -> Vec<String> {
    list.iter().map(|d| (*d).to_owned()).collect()
}

fn strings(list: &[&str]) -> Vec<String> {
    own(list)
}

#[test]
fn own_domains_are_cleaned_to_lower_case_a_labels() {
    for (typed, want) in [
        ("corp.example", Some("corp.example")),
        ("  CORP.Example. ", Some("corp.example")),
        ("@corp.example", Some("corp.example")),
        ("*.corp.example", Some("corp.example")),
        ("Bücher.example", Some("xn--bcher-kva.example")),
        ("xn--bcher-kva.example", Some("xn--bcher-kva.example")),
        ("", None),
        ("localhost", None),
        ("a@corp.example", None),
        ("corp example", None),
        ("https://corp.example/", None),
        ("192.0.2.1", None),
        ("corp..example", None),
    ] {
        assert_eq!(normalize_own_domain(typed).as_deref(), want, "{typed:?}");
    }
}

#[test]
fn the_default_is_the_address_domain_unless_free_mail() {
    assert_eq!(default_own_domains("ann@Corp.Example"), ["corp.example"]);
    assert!(default_own_domains("ann@gmail.com").is_empty());
    assert!(default_own_domains("no-at-sign").is_empty());
}

#[test]
fn a_list_is_cleaned_deduplicated_and_checked() {
    assert_eq!(
        clean_own_domains(&strings(&[
            "Corp.example",
            "",
            "corp.example.",
            "b.example"
        ])),
        Ok(own(&["corp.example", "b.example"]))
    );
    assert_eq!(
        clean_own_domains(&strings(&["corp.example", "not a domain"])),
        Err(OwnDomainsError::NotADomain(1))
    );
    let many: Vec<String> = (0..=MAX_OWN_DOMAINS)
        .map(|i| format!("d{i}.example"))
        .collect();
    assert_eq!(clean_own_domains(&many), Err(OwnDomainsError::TooMany));
    assert!(clean_own_domains(&many[..MAX_OWN_DOMAINS]).is_ok());
}

/// The spec's table: exact domain and subdomains are inside in any case;
/// look-alikes and the display name never count.
#[test]
fn outside_is_by_domain_label_by_label() {
    let domains = own(&["corp.example", "xn--bcher-kva.example"]);
    for (entry, outside) in [
        ("a@corp.example", false),
        ("A@CORP.Example", false),
        ("b@x.corp.example", false),
        ("c@notcorp.example", true),
        ("d@corp.example.evil.net", true),
        ("\"Boss (corp.example)\" <e@evil.example>", true),
        ("f@bücher.example", false),
        ("g@xn--bcher-kva.example", false),
        ("h@corp.example.", false),
    ] {
        let got = outside_recipients(&domains, &strings(&[entry]), &[]);
        assert_eq!(!got.is_empty(), outside, "{entry}");
    }
}

/// A domain that doesn't normalise can't be under an own domain: it is
/// noted, never skipped (#3020 review). An entry that doesn't parse as an
/// address at all (`ops@[192.0.2.1]`) is an invalid chip Compose won't send.
#[test]
fn an_unnormalisable_domain_is_outside() {
    let domains = own(&["corp.example"]);
    // A Punycode label that doesn't decode, and a bare IPv4 address: both
    // parse as addresses, neither normalises as a domain.
    for entry in ["x@xn--a.example", "y@1.2.3.4"] {
        let got = outside_recipients(&domains, &strings(&[entry]), &[]);
        assert_eq!(got, [entry], "{entry}");
    }
}

#[test]
fn outside_lists_to_and_cc_once_and_never_bcc() {
    let domains = own(&["corp.example"]);
    let to = strings(&["Ana <ana@other.example>", "me@corp.example"]);
    let cc = strings(&[
        "ANA@other.example",
        "bo@third.example, x@corp.example",
        "not valid",
    ]);
    assert_eq!(
        outside_recipients(&domains, &to, &cc),
        ["ana@other.example", "bo@third.example"]
    );
    // No own domains: nothing to compare with, so nothing is noted.
    assert!(outside_recipients(&[], &to, &cc).is_empty());
}

#[test]
fn reply_all_asks_at_the_threshold_and_never_for_zero() {
    assert!(!needs_reply_all_confirm(9, 10));
    assert!(needs_reply_all_confirm(10, 10));
    assert!(needs_reply_all_confirm(11, 10));
    assert!(!needs_reply_all_confirm(500, 0));
    assert!(needs_reply_all_confirm(usize::MAX, 1000));
}

#[test]
fn a_damaged_stored_list_counts_as_the_default() {
    let row = |json: Option<&str>| RecipientChecksRow {
        own_domains_json: json.map(str::to_owned),
        outside_note: true,
        reply_all_threshold: 10,
    };
    let checks = from_row(&row(Some("not json")), "ann@corp.example");
    assert!(checks.own_domains_default);
    assert_eq!(checks.own_domains, ["corp.example"]);
    let checks = from_row(&row(Some("[\"b.example\"]")), "ann@corp.example");
    assert!(!checks.own_domains_default);
    assert_eq!(checks.own_domains, ["b.example"]);
    // An emptied list is kept: the note is off for the account.
    let checks = from_row(&row(Some("[]")), "ann@corp.example");
    assert!(!checks.own_domains_default && checks.own_domains.is_empty());
}
