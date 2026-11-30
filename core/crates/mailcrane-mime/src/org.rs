//! Registrable domains without the Public Suffix List (#1169, #1172).
//!
//! [`known_registrable_domain`] decides where JMAP credentials may go, and
//! fails closed: it names a host's registrable domain only when the suffix
//! above it is one we positively know (a TLD in [`SINGLE_LABEL_TLDS`], or a
//! suffix in [`TWO_LABEL_SUFFIXES`]), and `None` otherwise, so an unknown
//! suffix such as `biz.pl`, `ca.us` or `xx.yy` never joins two registrants.
//!
//! The sender checks in `auth.rs` use their own `org_domain` (#1167), which
//! shares [`TWO_LABEL_SUFFIXES`] from here and also splits a generic second
//! label under a two-letter TLD (`a.com.pl` and `b.com.pl` differ).
//!
//! This file has no dependencies: `mailcrane-jmap`, which doesn't depend on
//! this crate, includes the same file (`#[path]`), so both crates read one
//! copy of the lists.
//!
//! Known gap: private-section suffixes under a listed TLD or suffix
//! (`eu.org`, `uk.com`, `blogspot.com`, `service.gov.uk`) count as ordinary
//! registrable domains, so two sites under one of them are one registrant.
//! Bundling the Public Suffix List would close it; that's a new dependency
//! (the maintainer's call).

/// Public suffixes with two labels that are common in mail. A domain
/// directly under one of these is an organisational domain of its own.
pub const TWO_LABEL_SUFFIXES: &[&str] = &[
    "co.uk", "org.uk", "ac.uk", "gov.uk", "me.uk", "com.au", "net.au", "org.au", "co.nz", "co.jp",
    "ne.jp", "or.jp", "com.br", "com.cn", "com.mx", "co.in", "co.za", "com.tr", "com.sg", "com.hk",
    "co.kr", "com.ar", "com.tw",
];

/// Top-level domains with no public suffix below them in the Public Suffix
/// List's ICANN section, so every name directly under one is a registrant.
/// Each was checked against that list; a TLD is added only after the same
/// check (`fr`, `se`, `int` or `me` have suffixes below them, so they aren't
/// here).
pub const SINGLE_LABEL_TLDS: &[&str] = &[
    "com", "net", "org", "edu", "gov", "mil", "info", "biz", "app", "dev", "de", "nl", "ch", "eu",
];

/// The registrable domain of `host`, lowercase and without a trailing dot,
/// but only when the public suffix above it is positively known (#1172): a
/// name directly under a TLD in [`SINGLE_LABEL_TLDS`], or directly under a
/// suffix in [`TWO_LABEL_SUFFIXES`]. `None` for anything else: an IP
/// address, a bare suffix, an empty label, or a suffix we don't know, which
/// may hide more labels (`a.biz.pl` is a registrant, not part of `biz.pl`).
pub fn known_registrable_domain(host: &str) -> Option<String> {
    let d = host.strip_suffix('.').unwrap_or(host).to_ascii_lowercase();
    if d.trim_start_matches('[')
        .trim_end_matches(']')
        .parse::<std::net::IpAddr>()
        .is_ok()
    {
        return None;
    }
    let labels: Vec<&str> = d.split('.').collect();
    if labels.iter().any(|l| l.is_empty()) {
        return None;
    }
    let n = labels.len();
    let last = |k: usize| labels.get(n.checked_sub(k)?..).map(|l| l.join("."));
    if last(2).is_some_and(|s| TWO_LABEL_SUFFIXES.contains(&s.as_str())) {
        return last(3);
    }
    if last(1).is_some_and(|t| SINGLE_LABEL_TLDS.contains(&t.as_str())) {
        return last(2);
    }
    None
}

#[cfg(test)]
mod org_tests {
    use super::*;

    /// #1172: a registrable domain only under a suffix we positively know.
    #[test]
    fn registrable_domains_only_under_known_suffixes() {
        let r = |h: &str| known_registrable_domain(h);
        assert_eq!(r("jmap.Example.COM.").as_deref(), Some("example.com"));
        assert_eq!(r("example.com").as_deref(), Some("example.com"));
        assert_eq!(r("a.b.example.co.uk").as_deref(), Some("example.co.uk"));
        assert_eq!(r("mail.dhl.de").as_deref(), Some("dhl.de"));
        // A bare suffix, an unknown suffix, unknown TLDs, IPs and malformed names.
        for none in [
            "com",
            "co.uk",
            "api.a.biz.pl",
            "a.biz.pl",
            "a.xx.yy",
            "x.a.ca.us",
            "x.a.com.pl",
            "api.id.me",
            "www.fastmail.fr",
            "localhost",
            "10.0.0.1",
            "[::1]",
            "",
            ".",
            "a..com",
            "example.com..",
        ] {
            assert_eq!(r(none), None, "{none}");
        }
    }

    proptest::proptest! {
        /// #1169, #1172: for every listed suffix S and labels a != b, x.a.S
        /// is a.S's, and y.b.S is another registrant's. Under a suffix we
        /// don't list (a generic label under `.pl`), there's no answer.
        #[test]
        fn registrants_under_a_suffix_differ(
            i in 0usize..64,
            a in "[a-z0-9]{1,12}",
            b in "[a-z0-9]{1,12}",
            x in "[a-z0-9]{1,12}",
            y in "[a-z0-9]{1,12}",
        ) {
            match TWO_LABEL_SUFFIXES.get(i).or(SINGLE_LABEL_TLDS.get(i.saturating_sub(TWO_LABEL_SUFFIXES.len()))) {
                Some(s) => {
                    let ra = known_registrable_domain(&format!("{x}.{a}.{s}"));
                    proptest::prop_assert_eq!(ra.clone(), Some(format!("{a}.{s}")));
                    if a != b {
                        proptest::prop_assert_ne!(ra, known_registrable_domain(&format!("{y}.{b}.{s}")));
                    }
                }
                None => {
                    for sld in ["com", "biz", "co", "gov"] {
                        proptest::prop_assert_eq!(
                            known_registrable_domain(&format!("{x}.{a}.{sld}.pl")),
                            None
                        );
                    }
                }
            }
        }
    }
}
