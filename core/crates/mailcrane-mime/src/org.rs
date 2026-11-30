//! The organisational domain of a host, approximated without the Public
//! Suffix List and failing closed (#1169, #1167): when a host's last two
//! labels are a multi-part public suffix (`co.uk`, `com.pl`), two
//! registrants under it are different organisations.
//!
//! This file has no dependencies: `mailcrane-jmap`, which doesn't depend on
//! this crate, includes the same file (`#[path]`), so the sender checks and
//! the decision where JMAP credentials go use one copy of the lists.
//!
//! Known gap: private-section suffixes that aren't listed (`github.io`,
//! `blogspot.com`, `herokuapp.com`, `uk.com`) count as ordinary domains, so
//! two sites under one of them are one organisation. Bundling the Public
//! Suffix List would close it; that's a new dependency (the maintainer's
//! call).

/// Public suffixes with two labels that are common in mail. A domain
/// directly under one of these is an organisational domain of its own.
pub const TWO_LABEL_SUFFIXES: &[&str] = &[
    "co.uk", "org.uk", "ac.uk", "gov.uk", "me.uk", "com.au", "net.au", "org.au", "co.nz", "co.jp",
    "ne.jp", "or.jp", "com.br", "com.cn", "com.mx", "co.in", "co.za", "com.tr", "com.sg", "com.hk",
    "co.kr", "com.ar", "com.tw",
];

/// Second-level labels that registries use as public suffixes under a
/// country's two-letter TLD (`com.pl`, `co.il`, `gov.au`, `ac.jp`, `go.jp`).
/// A fixed list, not "any short label": `dhl.de` or `ibm.fr` are registrants,
/// not suffixes.
pub const GENERIC_SECOND_LABELS: &[&str] = &[
    "com", "net", "org", "edu", "gov", "mil", "ac", "co", "ne", "or", "go", "gob", "nom", "id",
    "ltd", "sch", "gv",
];

/// Whether `suffix` (two labels, any case, no trailing dot) is a multi-part
/// public suffix: listed in [`TWO_LABEL_SUFFIXES`], or a generic
/// second-level label under a two-letter TLD.
pub fn is_multi_part_suffix(suffix: &str) -> bool {
    let s = suffix.to_ascii_lowercase();
    let Some((sld, tld)) = s.split_once('.') else {
        return false;
    };
    if tld.contains('.') {
        return false;
    }
    TWO_LABEL_SUFFIXES.contains(&s.as_str())
        || (tld.len() == 2
            && tld.bytes().all(|b| b.is_ascii_lowercase())
            && GENERIC_SECOND_LABELS.contains(&sld))
}

/// The organisational domain of `host` (RFC 7489 §3.2), lowercase and
/// without a trailing dot: the last two labels, or three when the last two
/// are a multi-part public suffix. An IP address is its own organisation,
/// whole (`10.0.0.1` and `192.168.0.1` don't share `0.1`).
pub fn org_domain(host: &str) -> String {
    let d = host.trim_end_matches('.').to_ascii_lowercase();
    if d.trim_start_matches('[')
        .trim_end_matches(']')
        .parse::<std::net::IpAddr>()
        .is_ok()
    {
        return d;
    }
    let labels: Vec<&str> = d.split('.').collect();
    let n = labels.len();
    let take = if n >= 3 && is_multi_part_suffix(&labels[n - 2..].join(".")) {
        3
    } else {
        2
    };
    labels[n.saturating_sub(take)..].join(".")
}

#[cfg(test)]
mod org_tests {
    use super::*;

    #[test]
    fn multi_part_suffixes() {
        for s in [
            "co.uk", "CO.UK", "com.pl", "co.il", "gov.au", "ac.jp", "go.jp", "com.vn",
        ] {
            assert!(is_multi_part_suffix(s), "{s}");
        }
        // Registrants under a ccTLD, a generic TLD, and malformed input.
        for s in [
            "dhl.de", "ibm.fr", "abc.de", "com.com", "co.uk.x", "pl", "", ".", "com.p1",
        ] {
            assert!(!is_multi_part_suffix(s), "{s}");
        }
    }

    #[test]
    fn organisational_domains() {
        assert_eq!(org_domain("api.fastmail.com"), "fastmail.com");
        assert_eq!(org_domain("Mail.Example.CO.UK."), "example.co.uk");
        assert_eq!(org_domain("x.a.com.pl"), "a.com.pl");
        assert_eq!(org_domain("a.com.pl"), "a.com.pl");
        assert_eq!(org_domain("com.pl"), "com.pl");
        assert_eq!(org_domain("mail.dhl.de"), "dhl.de");
        assert_eq!(org_domain("localhost"), "localhost");
        assert_eq!(org_domain("10.0.0.1"), "10.0.0.1");
        assert_eq!(org_domain("[::1]"), "[::1]");
        for odd in ["", ".", "..", "a..b", "1.2.3.4.5"] {
            let _ = org_domain(odd);
        }
    }
}
