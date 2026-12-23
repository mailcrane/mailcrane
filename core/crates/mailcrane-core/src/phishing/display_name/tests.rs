use super::*;
use proptest::prelude::*;

fn claimed(name: &str, email: &str) -> Option<String> {
    display_name_warning(name, email).map(|w| w.claimed)
}

#[test]
fn an_address_from_another_organisation_warns() {
    let w = display_name_warning("ceo@example.com", "attacker@example.net").expect("warns");
    assert_eq!(w.claimed, "ceo@example.com");
    assert_eq!(w.actual, "attacker@example.net");
    // Inside brackets, quotes or among other words.
    for name in [
        "Boss <ceo@example.com>",
        "\"ceo@example.com\"",
        "[ceo@example.com]",
        "The CEO (ceo@example.com) via portal",
        "CEO@EXAMPLE.COM",
    ] {
        assert_eq!(
            claimed(name, "x@example.net").as_deref(),
            Some("ceo@example.com"),
            "{name}"
        );
    }
}

#[test]
fn the_same_organisation_does_not_warn() {
    for (name, email) in [
        ("Support (support@example.com)", "noreply@mail.example.com"),
        ("support@example.com", "noreply@example.com"),
        ("x@example.net", "x@example.net"),
        ("Billing <billing@news.Example.COM>", "bounce@example.com"),
        ("a@shop.co.uk", "b@mail.shop.co.uk"),
    ] {
        assert_eq!(claimed(name, email), None, "{name} <{email}>");
    }
    assert_eq!(
        claimed("a@other.co.uk", "b@shop.co.uk").as_deref(),
        Some("a@other.co.uk")
    );
}

/// #2614: a joiner an IDN domain may hold is part of the domain on both
/// sides, as the address shows it (#2583); anywhere else it is dropped.
#[test]
fn an_idn_joiner_counts_on_both_sides() {
    let with = "\u{0645}\u{06cc}\u{200c}\u{062e}\u{0648}\u{0627}\u{0647}\u{0645}.ir";
    let without = "\u{0645}\u{06cc}\u{062e}\u{0648}\u{0627}\u{0647}\u{0645}.ir";
    let own = format!("ali@{with}");
    // The sender's own address as its name: the same organisation.
    assert_eq!(claimed(&own, &own), None);
    assert_eq!(claimed(&format!("Ali <{own}>"), &own), None);
    // A name claiming the domain with the joiner, sent from the one
    // without (another registrable domain), and the reverse: both warn.
    assert_eq!(
        claimed(&format!("bank@{with}"), &format!("x@{without}")).as_deref(),
        Some(format!("bank@{with}").as_str())
    );
    assert_eq!(
        claimed(&format!("bank@{without}"), &own).as_deref(),
        Some(format!("bank@{without}").as_str())
    );
    // Under a right-to-left override too (self-review): the displayed
    // order keeps the joiner for the check.
    let rlo = |s: &str| format!("\u{202E}{}", s.chars().rev().collect::<String>());
    let claim = format!("bank@{with}");
    assert_eq!(
        claimed(&rlo(&claim), &format!("x@{without}")).as_deref(),
        Some(claim.as_str())
    );
    assert_eq!(claimed(&rlo(&own), &own), None);
    // Joiners that pad, or sit in a Latin label, are still dropped.
    let padded = format!("{}ceo@example.com", "\u{200c}".repeat(10_000));
    assert_eq!(
        claimed(&padded, "x@example.net").as_deref(),
        Some("ceo@example.com")
    );
    assert_eq!(
        claimed("ceo@exa\u{200c}mple.com", "x@example.net").as_deref(),
        Some("ceo@example.com")
    );
}

#[test]
fn fullwidth_and_zero_width_tricks_still_warn() {
    for name in [
        "ceo\u{FF20}example.com",
        "ceo@example\u{FF0E}com",
        "ceo\u{FE6B}example\u{FE52}com",
        "ceo@exa\u{200B}mple.com",
        "c\u{200D}eo@example.\u{FEFF}com",
        "ceo\u{2060}@example.com",
        // #1466 review: the soft hyphen, invisible operators, the Mongolian
        // vowel separator, a filler and variation selectors show as nothing.
        "ceo@exam\u{AD}ple.com",
        "ceo@example\u{2061}.\u{2064}com",
        "ceo\u{180E}@example.com",
        "ceo@ex\u{3164}ample.com",
        "ceo@example\u{FE0F}.com",
        "ceo@exa\u{E0100}mple.com",
        "ceo@exa\u{180B}mple.com",
        "ceo@exam\u{17B4}ple.com",
    ] {
        assert_eq!(
            claimed(name, "x@example.net").as_deref(),
            Some("ceo@example.com"),
            "{name:?}"
        );
    }
}

/// #1466 self-review: padding made of characters that show as nothing
/// doesn't count toward the 4,096 characters looked at, in the name as
/// stored or as an RLO displays it.
#[test]
fn invisible_padding_cannot_push_the_address_out() {
    for pad in ['\u{AD}', '\u{200B}', '\u{2066}', '\u{FE0F}'] {
        let padding = pad.to_string().repeat(5_000);
        let name = format!("{padding}ceo@example.com");
        assert_eq!(
            claimed(&name, "x@example.net").as_deref(),
            Some("ceo@example.com"),
            "{pad:?}"
        );
        let reversed = format!("{padding}\u{202E}moc.elpmaxe@oec");
        assert_eq!(
            claimed(&reversed, "x@example.net").as_deref(),
            Some("ceo@example.com"),
            "RLO after {pad:?}"
        );
    }
}

#[test]
fn bidi_controls_cannot_hide_an_address() {
    // #314. RLO: stored reversed, shown as "ceo@example.com".
    assert_eq!(
        claimed("\u{202E}moc.elpmaxe@oec", "x@example.net").as_deref(),
        Some("ceo@example.com")
    );
    // RLO up to a PDF, with ordinary text after it.
    assert_eq!(
        claimed("\u{202E}moc.elpmaxe@oec\u{202C} (Billing)", "x@example.net").as_deref(),
        Some("ceo@example.com")
    );
    // LRO, RLI, FSI and PDI don't reverse Latin text: they're dropped.
    for name in [
        "\u{202D}ceo@example.com\u{202C}",
        "ceo@\u{2067}example.com\u{2069}",
        "\u{2068}ceo@example.com\u{2069}",
        "ceo\u{2069}@example.com",
    ] {
        assert_eq!(
            claimed(name, "x@example.net").as_deref(),
            Some("ceo@example.com"),
            "{name:?}"
        );
    }
    // The claimed address never carries a control.
    let w = display_name_warning("\u{202E}moc.elpmaxe@oec", "x@example.net").expect("warns");
    assert!(!w.claimed.chars().any(mailcrane_mime::is_bidi_control));
    // The same organisation, reversed or not, doesn't warn; nor does a plain name.
    assert_eq!(
        claimed("\u{202E}moc.elpmaxe@nna", "ann@mail.example.com"),
        None
    );
    assert_eq!(
        claimed("Ann\u{2069} \u{202E}Example", "ann@example.org"),
        None
    );
}

#[test]
fn any_tld_and_international_domains() {
    assert_eq!(
        claimed("ceo@example.photography", "x@example.net").as_deref(),
        Some("ceo@example.photography")
    );
    // The same domain in Unicode and in punycode is the same organisation.
    assert_eq!(claimed("admin@пример.рф", "x@xn--e1afmkfd.xn--p1ai"), None);
    assert_eq!(
        claimed("admin@пример.рф", "x@example.net").as_deref(),
        Some("admin@пример.рф")
    );
}

#[test]
fn any_foreign_address_in_the_name_warns() {
    assert_eq!(
        claimed("me@example.net / boss@example.com", "me@example.net").as_deref(),
        Some("boss@example.com")
    );
}

#[test]
fn a_bare_domain_name_from_elsewhere_warns() {
    assert_eq!(
        claimed("example.com", "x@example.net").as_deref(),
        Some("example.com")
    );
    assert_eq!(
        claimed("  \"Example.COM\" ", "x@example.net").as_deref(),
        Some("example.com")
    );
    assert_eq!(claimed("Example.com", "news@mail.example.com"), None);
}

#[test]
fn ordinary_names_do_not_warn() {
    for name in [
        "",
        "Ann Example",
        "Mr. Smith",
        "J.R",
        "v1.2",
        "Dr. Ann Example, Ph.D.",
        "Ann @ Example",
        "@example.com",
        "ann@",
        "ann@localhost",
        "ann@example.",
        "Ann (at) example dot com",
    ] {
        assert_eq!(claimed(name, "x@example.net"), None, "{name:?}");
    }
}

/// #2673: every dot IDNA separates labels at (U+FF61 included, RFC 3490
/// §3.1, UTS #46) and every dot look-alike reads as `.`, against a real
/// address or none.
#[test]
fn look_alike_dots_read_as_a_dot() {
    let dots = mailcrane_mime::IDNA_DOTS
        .into_iter()
        .chain(mailcrane_mime::DOT_LOOKALIKES)
        .filter(|&c| mailcrane_mime::reads_as_dot(c));
    for dot in dots {
        let domain = format!("yourbank{dot}example");
        let address = format!("security@yourbank{dot}example");
        assert_eq!(
            claimed(&address, "x@attacker.example").as_deref(),
            Some("security@yourbank.example"),
            "{dot:?}"
        );
        assert_eq!(
            unbacked_claim(&domain, "").as_deref(),
            Some("yourbank.example"),
            "{dot:?}"
        );
        assert_eq!(
            unbacked_claim(&address, "no-at-sign").as_deref(),
            Some("security@yourbank.example"),
            "{dot:?}"
        );
        // Backed by the address, it is no claim.
        assert_eq!(
            claimed(&address, "security@yourbank.example"),
            None,
            "{dot:?}"
        );
    }
    // A name with a look-alike dot that names no domain still shows.
    assert_eq!(unbacked_claim("Dr\u{2024} Ana", ""), None);
    // The look-alikes that are digits or letters are no dot (self-review):
    // a number, a Lisu name, or a name showing its own IDN address.
    assert!(
        ['\u{FF61}', '\u{2024}', '\u{2E31}', '\u{0701}', '\u{10A50}']
            .into_iter()
            .all(mailcrane_mime::reads_as_dot)
    );
    for name in [
        "\u{0669}\u{0667}\u{0661}\u{0665}\u{0660}\u{0661}\u{0662}\u{0663}",
        "\u{0641}\u{0631}\u{0648}\u{0634}\u{06AF}\u{0627}\u{0647}\u{06F2}\u{06F0}\u{06F2}\u{06F4}",
        "\u{A4EB}\u{A4F3}\u{A4F8}\u{A4DF}\u{A4F4}",
    ] {
        assert_eq!(claimed(name, "info@example.com"), None, "{name:?}");
        assert_eq!(unbacked_claim(name, ""), None, "{name:?}");
    }
    let own = "info@shop\u{0660}\u{0661}.example";
    assert_eq!(claimed(own, own), None);
}

/// #2700 review: a sender showing its own Catalan or Japanese IDN address
/// is no claim, though the dots read in it give another organisation; the
/// organisation it reads as is still claimed by another sender.
#[test]
fn an_own_idn_address_with_a_middle_dot_is_no_claim() {
    for own in [
        "info@col\u{00B7}legi.cat",
        "info@\u{4F8B}\u{3048}\u{30FB}\u{30B3}\u{30E0}.jp",
    ] {
        assert_eq!(claimed(own, own), None, "{own:?}");
        let domain = own.rsplit_once('@').map(|(_, d)| d).unwrap_or_default();
        assert_eq!(claimed(domain, own), None, "{domain:?}");
    }
    // The From in punycode, as a server may send it (review round 2).
    let puny = format!(
        "info@{}",
        url::Host::parse("col\u{00B7}legi.cat").expect("host")
    );
    assert!(puny.contains("xn--"), "{puny}");
    assert_eq!(claimed("info@col\u{00B7}legi.cat", &puny), None);
    assert_eq!(claimed("col\u{00B7}legi.cat", &puny), None);
    assert!(claimed("info@col\u{00B7}legi.cat", "x@example.net").is_some());
    assert!(claimed("legi.cat", "info@col\u{00B7}legi.cat").is_some());
}

/// #2700 review: the sender-name check reads text a bidi control reorders
/// as the store does, though it drops the controls first: every look-alike
/// is a dot, whatever is stored next to it.
#[test]
fn reordered_text_reads_every_look_alike_as_a_dot() {
    for name in [
        "a\u{202B}\u{0627}\u{0660}\u{0627}\u{202C}b",
        "a\u{2067}\u{0661}\u{06F0}\u{0661}\u{2069}b",
    ] {
        assert!(normalise(name).contains('.'), "{name:?}");
        assert!(mailcrane_mime::holds_a_dot(name), "{name:?}");
    }
}

/// #2689: the dot look-alikes that read as a dot only where they are, and
/// the digits with a full stop, against a real address or none.
#[test]
fn look_alike_dots_read_as_a_dot_where_they_are() {
    for (name, want) in [
        // A zero or a Lisu tone mark between Latin letters.
        (
            "security@yourbank\u{06F0}example",
            "security@yourbank.example",
        ),
        (
            "security@yourbank\u{0660}example",
            "security@yourbank.example",
        ),
        (
            "security@yourbank\u{A4F8}example",
            "security@yourbank.example",
        ),
        ("yourbank\u{06F0}example", "yourbank.example"),
        // Something that shows as nothing next to it hides nothing.
        (
            "yourbank\u{200B}\u{06F0}\u{2066}example",
            "yourbank.example",
        ),
        // A digit with a full stop.
        ("office36\u{248C}com", "office365.com"),
        ("ceo@office36\u{248C}com", "ceo@office365.com"),
        ("billing@example\u{1F100}com", "billing@example0.com"),
        // Middle dots outside the words that write them.
        (
            "security@yourbank\u{00B7}example",
            "security@yourbank.example",
        ),
        ("yourbank\u{0387}example", "yourbank.example"),
        ("yourbank\u{2027}example", "yourbank.example"),
        ("yourbank\u{2219}example", "yourbank.example"),
        ("yourbank\u{22C5}example", "yourbank.example"),
        ("yourbank\u{30FB}example", "yourbank.example"),
        ("yourbank\u{FF65}example", "yourbank.example"),
        ("mail\u{00B7}example", "mail.example"),
        // #2689 self-review: in an address, l·l is a dot too; a katakana
        // middle dot before Latin is a dot; a combining mark on a zero
        // hides nothing.
        ("security@paypal\u{00B7}lu", "security@paypal.lu"),
        ("\u{4F8B}\u{3048}\u{30FB}jp", "\u{4F8B}\u{3048}.jp"),
    ] {
        assert_eq!(
            claimed(name, "x@attacker.example").as_deref(),
            Some(want),
            "{name:?}"
        );
        assert_eq!(unbacked_claim(name, "").as_deref(), Some(want), "{name:?}");
        let backed = format!("x@{}", want.rsplit('@').next().unwrap_or(want));
        assert_eq!(claimed(name, &backed), None, "{name:?}");
    }
    // Where a name writes them, they are no dot: a Catalan l·l, a Japanese
    // name, a year in Persian digits, a digit-with-comma form.
    for name in [
        "Gemma Col\u{00B7}lecci\u{00F3}",
        "PARAL\u{00B7}LEL",
        "\u{30B8}\u{30E7}\u{30F3}\u{30FB}\u{30B9}\u{30DF}\u{30B9}",
        "\u{FF7C}\u{FF9E}\u{FF6E}\u{FF9D}\u{FF65}\u{FF7D}",
        "\u{5217}\u{592B}\u{00B7}\u{6258}\u{5C14}\u{65AF}\u{6CF0}",
        "\u{0645}\u{062A}\u{062C}\u{0631} \u{06F2}\u{06F0}\u{06F2}\u{06F4}",
        "Room \u{0660}",
        "Office36\u{1F106}com",
    ] {
        assert_eq!(claimed(name, "info@example.com"), None, "{name:?}");
        assert_eq!(unbacked_claim(name, ""), None, "{name:?}");
    }
}

#[test]
fn no_real_address_means_no_warning() {
    assert_eq!(claimed("ceo@example.com", ""), None);
    assert_eq!(claimed("ceo@example.com", "undisclosed-recipients"), None);
}

/// #2665: with no address to hold it to, any address or domain in the name
/// is a claim; ordinary names still aren't.
#[test]
fn a_name_with_no_address_claims_nothing() {
    for (name, want) in [
        ("security@yourbank.example", "security@yourbank.example"),
        (
            "Security <SECURITY@YourBank.Example.>",
            "security@yourbank.example",
        ),
        ("yourbank.example", "yourbank.example"),
        ("  \"YourBank.Example.\" ", "yourbank.example"),
        // #2669 review: space inside the quotes, a leading dot, punctuation.
        ("\" yourbank.example \"", "yourbank.example"),
        ("< yourbank.example >", "yourbank.example"),
        (".YourBank.Example", "yourbank.example"),
        ("YourBank.Example!", "yourbank.example"),
        ("YourBank.Example,", "yourbank.example"),
        ("YourBank.Example:", "yourbank.example"),
        ("YourBank.Example?", "yourbank.example"),
        ("YourBank.Example;", "yourbank.example"),
        ("пример.рф", "пример.рф"),
        ("xn--e1afmkfd.xn--p1ai", "xn--e1afmkfd.xn--p1ai"),
        // Shown as `yourbank.example`; as stored it is a dotted name too,
        // which is found first.
        ("\u{202E}elpmaxe.knabruoy", "elpmaxe.knabruoy"),
        (
            "\u{202E}elpmaxe.knabruoy@ytiruces",
            "security@yourbank.example",
        ),
    ] {
        for email in ["", "no-at-sign", "x@", "undisclosed-recipients:;"] {
            assert_eq!(
                unbacked_claim(name, email).as_deref(),
                Some(want),
                "{name:?} <{email}>"
            );
        }
    }
    for name in [
        "",
        "Alice Example",
        "Mr. Smith",
        "St. John's",
        "Version 2.0",
        "J.R",
        "Dr. Ann Example, Ph.D.",
        "Ann @ Example",
        "ann@localhost",
        "می\u{200c}خواهم",
        "\u{202B}محمد\u{202C}",
    ] {
        assert_eq!(unbacked_claim(name, ""), None, "{name:?}");
    }
    // An address with an organisation is display_name_warning's to judge.
    assert_eq!(unbacked_claim("ceo@example.com", "x@example.net"), None);
    assert_eq!(unbacked_claim("ceo@example.com", "x@example.com"), None);
}

/// #2672: an address with no organisation that shows one by itself.
#[test]
fn an_address_without_an_organisation_can_claim_one_itself() {
    for (addr, want) in [
        ("yourbank.example", "yourbank.example"),
        ("security@yourbank.example@", "security@yourbank.example"),
        ("YourBank.Example.", "yourbank.example"),
        // Trailing `@`s and blanks hide no bare domain (#2672 review).
        ("yourbank.example@", "yourbank.example"),
        ("yourbank.example@@", "yourbank.example"),
        ("yourbank.example@ ", "yourbank.example"),
        // A hidden character after the last `@` makes it another
        // organisation, as for a name (#2672 review).
        (
            "security@yourbank.example@yourbank.example\u{AD}",
            "security@yourbank.example",
        ),
        // Anything after the last `@` is an organisation (self-review).
        ("security@yourbank.example@x", "security@yourbank.example"),
        ("security@yourbank.example@ ", "security@yourbank.example"),
        (
            "security@yourbank.example@\u{AD}",
            "security@yourbank.example",
        ),
        (
            "\"security@yourbank.example\"@attacker.example",
            "security@yourbank.example",
        ),
        // A fullwidth or small `@` reads as one, as in a name (self-review).
        (
            "\"security\u{FF20}yourbank.example\"@attacker.example",
            "security@yourbank.example",
        ),
        (
            "\"security\u{FE6B}yourbank.example\"@attacker.example",
            "security@yourbank.example",
        ),
    ] {
        assert_eq!(self_claim(addr).as_deref(), Some(want), "{addr:?}");
    }
    for addr in [
        "",
        "no-at-sign",
        "x@",
        "undisclosed-recipients:;",
        "x@attacker.example",
        "security@yourbank.example",
        "john.smith@example.com",
        "\"john.smith\"@example.com",
        "\"a@example.com\"@example.com",
        "security@yourbank.example@yourbank.example",
        "@",
        "@@",
        // Blanks around an address are no other organisation (self-review).
        "ann@example.org ",
        " ann@example.org",
        "ann@example.org\u{A0}",
    ] {
        assert_eq!(self_claim(addr), None, "{addr:?}");
    }
}

/// #2672 review: an address that claims another organisation through a
/// second `@` warns by itself, with the address as the real sender; one
/// with no organisation, or no claim, doesn't.
#[test]
fn an_address_claiming_another_organisation_warns() {
    let w = address_claim_warning("security@yourbank.example@attacker.example").expect("warns");
    assert_eq!(w.claimed, "security@yourbank.example");
    assert_eq!(w.actual, "security@yourbank.example@attacker.example");
    assert!(w.in_address);
    for addr in [
        "yourbank.example",
        "security@yourbank.example@",
        "x@attacker.example",
        "security@yourbank.example@yourbank.example",
    ] {
        assert_eq!(address_claim_warning(addr), None, "{addr:?}");
    }
    let name = display_name_warning("ceo@example.com", "x@example.net").expect("warns");
    assert!(!name.in_address);
}

/// #2672 self-review: the organisation is read from the address as the
/// claim is, trimmed and with each hidden character a U+FFFD, so the domain
/// shown is the one checked; one of blanks or hidden characters only is no
/// organisation.
#[test]
fn the_real_domain_is_read_as_the_claim_is() {
    for addr in [
        "security@yourbank.example@\u{AD}",
        "security@yourbank.example@ ",
        "security@yourbank.example@\u{200B} \u{AD}",
        "x@",
        "no-at-sign",
    ] {
        assert_eq!(real_domain(addr), None, "{addr:?}");
        assert_eq!(address_claim_warning(addr), None, "{addr:?}");
    }
    assert_eq!(
        real_domain("security@yourbank.example@yourbank.example\u{AD}").as_deref(),
        Some("yourbank.example\u{FFFD}")
    );
    assert!(address_claim_warning("security@yourbank.example@yourbank.example\u{AD}").is_some());
    assert_eq!(
        real_domain(" ann@example.org ").as_deref(),
        Some("example.org")
    );
    // A hidden character in the real domain makes it another organisation
    // for a name too: IDNA would drop it.
    assert!(display_name_warning("yourbank.example", "x@yourbank.example\u{AD}").is_some());
    assert_eq!(
        display_name_warning("yourbank.example", "x@yourbank.example "),
        None
    );
}

#[test]
fn a_bare_domain_with_a_trailing_dot_warns() {
    assert_eq!(
        claimed("YourBank.Example.", "x@attacker.example").as_deref(),
        Some("yourbank.example")
    );
    for name in [
        "\"YourBank.Example\".",
        "(yourbank.example).",
        "yourbank.example.\"",
        "\" yourbank.example \"",
        "< yourbank.example >",
        ".YourBank.Example",
        "YourBank.Example!",
        "\"YourBank.Example\"!",
        "YourBank.Example,",
        "YourBank.Example:",
    ] {
        assert_eq!(
            claimed(name, "x@attacker.example").as_deref(),
            Some("yourbank.example"),
            "{name:?}"
        );
        assert_eq!(
            unbacked_claim(name, "").as_deref(),
            Some("yourbank.example"),
            "{name:?}"
        );
    }
    assert_eq!(claimed("Example.com.", "news@mail.example.com"), None);
}

/// #2678: a bare domain wrapped in characters a domain can't hold shows the
/// domain, whatever they are: typographic quotes and guillemets (Unicode
/// General Category Pi/Pf, The Unicode Standard §6.2 "Quotation Marks"),
/// CJK and fullwidth brackets (Ps/Pe), symbols, emoji and dashes. A display
/// name is any Unicode once decoded (RFC 2047 encoded words, RFC 6532), so
/// only ASCII `"` is RFC 5322 §3.2.4 quoting; the rest is text that shows.
const WRAPPED: [&str; 13] = [
    "\u{201C}yourbank.example\u{201D}",
    "\u{2018}yourbank.example\u{2019}",
    "\u{00AB}yourbank.example\u{00BB}",
    "\u{2039}yourbank.example\u{203A}",
    "\u{201E}yourbank.example\u{201C}",
    "\u{300C}yourbank.example\u{300D}",
    "\u{FF08}yourbank.example\u{FF09}",
    "\u{FF3B}yourbank.example\u{FF3D}",
    "\u{3010}yourbank.example\u{3011}",
    "yourbank.example\u{2122}",
    "\u{2714} yourbank.example \u{2714}",
    "*yourbank.example*",
    "\u{2014}yourbank.example\u{2014}",
];

#[test]
fn a_bare_domain_in_any_wrapper_warns() {
    let tricky = [
        // Unbalanced, or from two different pairs.
        "\u{00AB}yourbank.example\u{201C}",
        "\u{201C}yourbank.example",
        // A trailing dot (the root) inside the quotes.
        "\u{201C}yourbank.example.\u{201D}",
        "\u{201C}.-yourbank.example-.\u{201D}",
        "\u{1F512} YourBank.Example \u{1F512}",
        // Self-review: a mark goes with the wrapper it sits on, or on
        // nothing; a trailing `@` adds no local part.
        "\u{201C}yourbank.example\u{201D}\u{301}",
        "\u{301}yourbank.example",
        "\u{00AB}\u{301}yourbank.example\u{00BB}",
        "yourbank.example @",
        "\u{00AB}yourbank.example\u{00BB}@",
    ];
    for name in WRAPPED.into_iter().chain(tricky) {
        assert_eq!(
            claimed(name, "x@attacker.example").as_deref(),
            Some("yourbank.example"),
            "{name:?}"
        );
        assert_eq!(
            unbacked_claim(name, "").as_deref(),
            Some("yourbank.example"),
            "{name:?}"
        );
    }
    // International letters are domain characters and stay.
    assert_eq!(
        unbacked_claim("\u{00AB}пример.рф\u{00BB}", "").as_deref(),
        Some("пример.рф")
    );
    // A letter glued on is part of another domain.
    assert_eq!(
        claimed("\u{201C}xyourbank.example\u{201D}", "x@attacker.example").as_deref(),
        Some("xyourbank.example")
    );
    // Reversed by an override, shown as `«yourbank.example»`: as stored it
    // is a dotted name too, which is found first.
    assert_eq!(
        unbacked_claim("\u{202E}\u{00BB}elpmaxe.knabruoy\u{00AB}", "").as_deref(),
        Some("elpmaxe.knabruoy")
    );
}

/// #2678: an address in typographic quotes is found by the address path.
#[test]
fn an_address_in_typographic_quotes_warns() {
    for name in [
        "\u{201C}security@yourbank.example\u{201D}",
        "\u{00AB}security@yourbank.example\u{00BB}",
    ] {
        assert_eq!(
            claimed(name, "x@attacker.example").as_deref(),
            Some("security@yourbank.example"),
            "{name:?}"
        );
        assert_eq!(
            unbacked_claim(name, "").as_deref(),
            Some("security@yourbank.example"),
            "{name:?}"
        );
    }
}

/// #2678: wrappers find no domain where none is, and the real one's own
/// domain in quotes is no claim.
#[test]
fn wrapped_ordinary_names_do_not_warn() {
    for name in [
        "Version 2.0",
        "Mr. Smith",
        "\u{201C}Mr. Smith\u{201D}",
        "\u{00AB}1.5\u{00BB}",
        "St. John's",
        "\u{201C}Alice Example\u{201D}",
        "\u{00AB}\u{05E2}\u{05D1}\u{05E8}\u{05D9}\u{05EA}\u{00BB}",
        "\u{00AB}\u{0645}\u{062D}\u{0645}\u{062F}\u{00BB}",
        "\u{201C}yourbank.example is great\u{201D}",
        "\u{201C}\u{201D}",
        "\u{00AB}\u{00BB}",
        "\u{2014}",
        // A leading `@` is no bare domain, as before.
        "\u{201C}@yourbank.example\u{201D}",
    ] {
        assert_eq!(claimed(name, "x@attacker.example"), None, "{name:?}");
        assert_eq!(unbacked_claim(name, ""), None, "{name:?}");
    }
    for email in ["x@yourbank.example", "x@mail.yourbank.example"] {
        for name in WRAPPED {
            assert_eq!(claimed(name, email), None, "{name:?} <{email}>");
        }
    }
}

/// #2728 review: a non-spacing mark on a domain's letter is part of the
/// domain it shows, so the trim stops there and the whole domain, mark
/// included, is the claim: a decomposed accent, a dot below or a low line on
/// the last letter, a Thai tone mark. Before, such a domain was no claim.
#[test]
fn a_domain_with_a_combining_mark_is_a_claim() {
    for (name, want) in [
        ("yourbank.example\u{323}", "yourbank.example\u{323}"),
        ("yourbank.example\u{332}", "yourbank.example\u{332}"),
        ("yourbank.example\u{301}", "yourbank.example\u{301}"),
        ("example.cafe\u{301}", "example.cafe\u{301}"),
        (
            "\u{201C}yourbank.example\u{301}\u{201D}",
            "yourbank.example\u{301}",
        ),
        (
            "\u{0E01}.\u{0E44}\u{0E01}\u{0E48}",
            "\u{0E01}.\u{0E44}\u{0E01}\u{0E48}",
        ),
        (
            "\u{201C}\u{0E01}.\u{0E44}\u{0E01}\u{0E48}\u{201D}",
            "\u{0E01}.\u{0E44}\u{0E01}\u{0E48}",
        ),
    ] {
        assert_eq!(
            claimed(name, "x@attacker.example").as_deref(),
            Some(want),
            "{name:?}"
        );
        assert_eq!(unbacked_claim(name, "").as_deref(), Some(want), "{name:?}");
    }
}

/// #2728 review: the real domain written with a decomposed accent is the
/// same domain, so it is no claim; a mark on no letter makes no label.
#[test]
fn a_combining_mark_names_no_other_domain() {
    assert_eq!(claimed("cafe\u{301}.example", "x@caf\u{e9}.example"), None);
    for name in ["yourbank.\u{301}example", "1.5\u{301}", "j.r\u{301}"] {
        assert_eq!(claimed(name, "x@attacker.example"), None, "{name:?}");
    }
}

/// #2678: wrappers count toward the cap like any shown character: a domain
/// that ends just inside it is found, one past it is not.
#[test]
fn a_domain_after_many_wrappers_is_bounded() {
    let domain = "yourbank.example";
    let inside = format!(
        "{}{domain}",
        "\u{00AB}".repeat(MAX_NAME_CHARS - domain.len())
    );
    assert_eq!(unbacked_claim(&inside, "").as_deref(), Some(domain));
    let past = format!("{}{domain}", "\u{00AB}".repeat(MAX_NAME_CHARS));
    assert_eq!(unbacked_claim(&past, ""), None);
    assert_eq!(claimed(&past, "x@attacker.example"), None);
}

#[test]
fn long_names_are_bounded() {
    let name = format!("{}ceo@example.com", "a".repeat(10_000));
    assert_eq!(claimed(&name, "x@example.net"), None);
    let name = format!("{}@example.com", "a".repeat(900));
    let w = display_name_warning(&name, "x@example.net").expect("warns");
    assert_eq!(w.claimed.chars().count(), MAX_SHOWN_CHARS);
    let _ = claimed(&"@".repeat(5_000), "x@example.net");
    let _ = claimed(&"a@b.".repeat(2_000), "x@example.net");
}

proptest! {
    #[test]
    fn never_panics(name in "\\PC{0,300}", email in "\\PC{0,80}") {
        let _ = display_name_warning(&name, &email);
    }

    #[test]
    fn address_shaped_names_never_panic(
        name in "[a-z\u{FF20}\u{FF0E}\u{200B}\u{0400}-\u{04FF}@.<>()\"' -]{0,80}",
        email in "[a-z@.\u{0400}-\u{04FF}-]{0,40}",
    ) {
        let _ = display_name_warning(&name, &email);
    }
}

/// #1167: another registrant under an unlisted multi-part suffix is another
/// organisation.
#[test]
fn another_registrant_under_com_pl_warns() {
    assert_eq!(
        claimed("support@example.com.zz", "x@example2.com.zz").as_deref(),
        Some("support@example.com.zz")
    );
    assert_eq!(
        claimed("example.com.zz", "x@example2.com.zz").as_deref(),
        Some("example.com.zz")
    );
    assert_eq!(
        claimed("billing@example.co.zz", "x@example2.co.zz").as_deref(),
        Some("billing@example.co.zz")
    );
    assert_eq!(
        claimed("support@example.com.zz", "x@mail.example.com.zz"),
        None
    );
}

/// #1191: a From name naming one tenant of a shared hosting suffix, sent
/// from another tenant, warns.
#[test]
fn another_tenant_of_a_hosting_suffix_warns() {
    assert_eq!(
        claimed("alice.web.app", "x@mallory.web.app").as_deref(),
        Some("alice.web.app")
    );
    assert_eq!(claimed("alice.web.app", "x@mail.alice.web.app"), None);
}

/// #1263: the same for any private suffix of the Public Suffix List.
#[test]
fn another_tenant_of_github_io_warns() {
    assert_eq!(
        claimed("alice.github.io", "noreply@mallory.github.io").as_deref(),
        Some("alice.github.io")
    );
    assert_eq!(
        claimed("alice.github.io", "noreply@mail.alice.github.io"),
        None
    );
}

/// #1257: a From name naming one tenant of a dynamic-DNS suffix on another
/// tenant's address warns; on the tenant's own subdomain it doesn't.
#[test]
fn another_tenant_of_a_dynamic_dns_suffix_warns() {
    assert_eq!(
        claimed("alice.duckdns.org", "x@mallory.duckdns.org").as_deref(),
        Some("alice.duckdns.org")
    );
    assert_eq!(
        claimed("alice.duckdns.org", "x@mail.alice.duckdns.org"),
        None
    );
    // Under a TLD we don't list too (#1259 review).
    assert_eq!(
        claimed("alice.ddns.me", "x@mallory.ddns.me").as_deref(),
        Some("alice.ddns.me")
    );
    // Known false positive (auth::org_domain's doc): the service's own bare
    // domain is a suffix.
    assert_eq!(
        claimed("ddnss.de", "noreply@mail.ddnss.de").as_deref(),
        Some("ddnss.de")
    );
}

/// #2667: the invite card compares its organiser with the From by this, the
/// same rule as the name check.
#[test]
fn an_address_organisation_ignores_case_subdomains_and_the_idn_form() {
    let org = |e: &str| address_organisation(e);
    assert_eq!(
        org("bob@company.example").as_deref(),
        Some("company.example")
    );
    assert_eq!(
        org("calendar@Corp.Company.EXAMPLE"),
        org("bob@company.example")
    );
    assert_eq!(org("a@пример.рф"), org("b@XN--E1AFMKFD.xn--p1ai"));
    assert_ne!(org("mallory@example.com"), org("ceo@company.example"));
    for none in ["", "no address", "a@", "a@."] {
        assert_eq!(org(none), None, "{none:?}");
    }
}
