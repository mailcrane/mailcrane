//! Registrable domains without the Public Suffix List (#1169, #1172).
//!
//! [`known_registrable_domain`] decides where JMAP credentials may go, and
//! fails closed: it names a host's registrable domain only when the suffix
//! above it is one we positively know (a TLD in [`SINGLE_LABEL_TLDS`], or a
//! suffix in [`TWO_LABEL_SUFFIXES`]), and `None` otherwise, so an unknown
//! suffix such as `biz.pl`, `ca.us` or `xx.yy` never joins two registrants.
//! Under a shared hosting suffix in [`HOSTING_SUFFIXES`] (`herokuapp.com`,
//! `pages.dev`) it is `None` too, so no two tenants are one site (#1191).
//!
//! The sender checks in `auth.rs` use their own `org_domain` (#1167), which
//! shares [`TWO_LABEL_SUFFIXES`] and [`HOSTING_SUFFIXES`] from here and also
//! splits a generic second label under a two-letter TLD (`a.com.pl` and
//! `b.com.pl` differ).
//!
//! This file has no dependencies: `mailcrane-jmap`, which doesn't depend on
//! this crate, includes the same file (`#[path]`), so both crates read one
//! copy of the lists.
//!
//! Known gap: private-section suffixes under a listed TLD or suffix that
//! aren't in [`HOSTING_SUFFIXES`] (`myshopify.com`, `duckdns.org`,
//! `ngrok.app`) count as ordinary registrable domains, so two sites under one
//! of them are one registrant. Bundling the Public Suffix List would close
//! it; that's a new dependency (the maintainer's call).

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

/// Shared hosting suffixes whose names below are separate parties: anyone
/// can open a tenant (`alice.herokuapp.com`, `mallory.herokuapp.com`) for
/// free (#1191). Each sits under a TLD in [`SINGLE_LABEL_TLDS`] or a suffix
/// in [`TWO_LABEL_SUFFIXES`] (anywhere else there's no registrable domain
/// already), and each was checked against the private section of the Public
/// Suffix List on 3 Dec 2026 (version 2026-12-02_10-00-59_UTC).
/// `amazonaws.com` isn't an entry there itself, but its tenant entries
/// (`s3.amazonaws.com`, `*.compute-1.amazonaws.com` and more) all sit below
/// it, so it stands for them; `run.app` stands for `*.run.app`. The
/// deeper single-depth suffixes the list names under `eu.org` (its country
/// labels and `asso.eu.org`) and under `azurewebsites.net` (its region
/// labels such as `eastus-01`) are here too, so `alice.be.eu.org` is a
/// tenant of `be.eu.org`, while `alice.eu.org` keeps its subdomains.
pub const HOSTING_SUFFIXES: &[&str] = &[
    "herokuapp.com",
    "azurewebsites.net",
    "cloudapp.net",
    "cloudfront.net",
    "amazonaws.com",
    "s3.amazonaws.com",
    "elasticbeanstalk.com",
    "appspot.com",
    "blogspot.com",
    "firebaseapp.com",
    "web.app",
    "run.app",
    "netlify.app",
    "vercel.app",
    "onrender.com",
    "pages.dev",
    "workers.dev",
    "fly.dev",
    "uk.com",
    "us.com",
    "eu.com",
    "gb.net",
    "eu.org",
    "service.gov.uk",
    "al.eu.org",
    "asso.eu.org",
    "at.eu.org",
    "au.eu.org",
    "be.eu.org",
    "bg.eu.org",
    "ca.eu.org",
    "cd.eu.org",
    "ch.eu.org",
    "cn.eu.org",
    "cy.eu.org",
    "cz.eu.org",
    "de.eu.org",
    "dk.eu.org",
    "edu.eu.org",
    "ee.eu.org",
    "es.eu.org",
    "fi.eu.org",
    "fr.eu.org",
    "gr.eu.org",
    "hr.eu.org",
    "hu.eu.org",
    "ie.eu.org",
    "il.eu.org",
    "in.eu.org",
    "int.eu.org",
    "is.eu.org",
    "it.eu.org",
    "jp.eu.org",
    "kr.eu.org",
    "lt.eu.org",
    "lu.eu.org",
    "lv.eu.org",
    "me.eu.org",
    "mk.eu.org",
    "mt.eu.org",
    "my.eu.org",
    "net.eu.org",
    "ng.eu.org",
    "nl.eu.org",
    "no.eu.org",
    "nz.eu.org",
    "pl.eu.org",
    "pt.eu.org",
    "ro.eu.org",
    "ru.eu.org",
    "se.eu.org",
    "si.eu.org",
    "sk.eu.org",
    "tr.eu.org",
    "uk.eu.org",
    "us.eu.org",
    "australiacentral-01.azurewebsites.net",
    "australiacentral2-01.azurewebsites.net",
    "australiaeast-01.azurewebsites.net",
    "australiasoutheast-01.azurewebsites.net",
    "austriaeast-01.azurewebsites.net",
    "belgiumcentral-01.azurewebsites.net",
    "brazilsouth-01.azurewebsites.net",
    "brazilsoutheast-01.azurewebsites.net",
    "canadacentral-01.azurewebsites.net",
    "canadaeast-01.azurewebsites.net",
    "centralindia-01.azurewebsites.net",
    "centralus-01.azurewebsites.net",
    "centraluseuap-01.azurewebsites.net",
    "chilecentral-01.azurewebsites.net",
    "denmarkeast-01.azurewebsites.net",
    "eastasia-01.azurewebsites.net",
    "eastasiastage-01.azurewebsites.net",
    "eastus-01.azurewebsites.net",
    "eastus2-01.azurewebsites.net",
    "eastus2euap-01.azurewebsites.net",
    "eastus3-01.azurewebsites.net",
    "francecentral-01.azurewebsites.net",
    "francesouth-01.azurewebsites.net",
    "germanynorth-01.azurewebsites.net",
    "germanywestcentral-01.azurewebsites.net",
    "indiasouthcentral-01.azurewebsites.net",
    "indonesiacentral-01.azurewebsites.net",
    "israelcentral-01.azurewebsites.net",
    "israelnorthwest-01.azurewebsites.net",
    "italynorth-01.azurewebsites.net",
    "japaneast-01.azurewebsites.net",
    "japanwest-01.azurewebsites.net",
    "jioindiacentral-01.azurewebsites.net",
    "jioindiawest-01.azurewebsites.net",
    "koreacentral-01.azurewebsites.net",
    "koreasouth-01.azurewebsites.net",
    "malaysiawest-01.azurewebsites.net",
    "mexicocentral-01.azurewebsites.net",
    "newzealandnorth-01.azurewebsites.net",
    "northcentralus-01.azurewebsites.net",
    "northcentralusstage-01.azurewebsites.net",
    "northeastus5-01.azurewebsites.net",
    "northeurope-01.azurewebsites.net",
    "norwayeast-01.azurewebsites.net",
    "norwaywest-01.azurewebsites.net",
    "polandcentral-01.azurewebsites.net",
    "qatarcentral-01.azurewebsites.net",
    "southafricanorth-01.azurewebsites.net",
    "southafricawest-01.azurewebsites.net",
    "southcentralus-01.azurewebsites.net",
    "southcentralus2-01.azurewebsites.net",
    "southeastasia-01.azurewebsites.net",
    "southeastus5-01.azurewebsites.net",
    "southindia-01.azurewebsites.net",
    "spaincentral-01.azurewebsites.net",
    "swedencentral-01.azurewebsites.net",
    "swedensouth-01.azurewebsites.net",
    "switzerlandnorth-01.azurewebsites.net",
    "switzerlandwest-01.azurewebsites.net",
    "taiwannorth-01.azurewebsites.net",
    "taiwannorthwest-01.azurewebsites.net",
    "uaecentral-01.azurewebsites.net",
    "uaenorth-01.azurewebsites.net",
    "uksouth-01.azurewebsites.net",
    "ukwest-01.azurewebsites.net",
    "westcentralus-01.azurewebsites.net",
    "westeurope-01.azurewebsites.net",
    "westindia-01.azurewebsites.net",
    "westus-01.azurewebsites.net",
    "westus2-01.azurewebsites.net",
    "westus3-01.azurewebsites.net",
];

/// Hosting suffixes whose tenants can sit more than one label below them,
/// because the Public Suffix List names deeper suffixes there too
/// (`*.run.app`, `s3.us-east-1.amazonaws.com`, `us-east-1.elasticbeanstalk.com`,
/// `*.compute.herokuapp.com`, `*.r.appspot.com`, `*.p.azurewebsites.net`)
/// that we don't list one by one. Below one of these we can't tell where a
/// tenant starts, so every host is apart: the sender checks treat each host
/// as its own organisation, and an entered host covers only itself (#1191).
/// Each sits at or under an entry in [`HOSTING_SUFFIXES`]. `eu.org` and
/// `azurewebsites.net` aren't here: their deeper suffixes are listed in
/// [`HOSTING_SUFFIXES`] (#1250 review).
pub const NESTED_HOSTING_SUFFIXES: &[&str] = &[
    "compute.herokuapp.com",
    "p.azurewebsites.net",
    "amazonaws.com",
    "elasticbeanstalk.com",
    "r.appspot.com",
    "run.app",
];

/// Whether `d` (lowercase, no trailing dot) sits strictly below a suffix in
/// [`NESTED_HOSTING_SUFFIXES`], on whole labels.
pub fn under_nested_hosting(d: &str) -> bool {
    NESTED_HOSTING_SUFFIXES
        .iter()
        .any(|s| d.strip_suffix(s).is_some_and(|rest| rest.ends_with('.')))
}

/// The longest suffix in [`HOSTING_SUFFIXES`] that `d` (lowercase, no
/// trailing dot) is or sits under, matching whole labels only:
/// `evilherokuapp.com` and `herokuapp.com.evil.example` aren't under
/// `herokuapp.com`.
pub fn hosting_suffix_of(d: &str) -> Option<&'static str> {
    HOSTING_SUFFIXES
        .iter()
        .copied()
        .filter(|s| d == *s || d.strip_suffix(s).is_some_and(|rest| rest.ends_with('.')))
        .max_by_key(|s| s.len())
}

/// Whether `host` (any case, one trailing dot allowed) is itself a public
/// suffix we list: a TLD in [`SINGLE_LABEL_TLDS`], a suffix in
/// [`TWO_LABEL_SUFFIXES`] or a hosting suffix in [`HOSTING_SUFFIXES`] or
/// [`NESTED_HOSTING_SUFFIXES`]. Entering one never covers the names below
/// it (#1191).
pub fn is_listed_suffix(host: &str) -> bool {
    let d = host.strip_suffix('.').unwrap_or(host).to_ascii_lowercase();
    let d = d.as_str();
    SINGLE_LABEL_TLDS.contains(&d)
        || TWO_LABEL_SUFFIXES.contains(&d)
        || HOSTING_SUFFIXES.contains(&d)
        || NESTED_HOSTING_SUFFIXES.contains(&d)
}

/// The registrable domain of `host`, lowercase and without a trailing dot,
/// but only when the public suffix above it is positively known (#1172): a
/// name directly under a TLD in [`SINGLE_LABEL_TLDS`], or directly under a
/// suffix in [`TWO_LABEL_SUFFIXES`]. `None` for anything else: an IP
/// address, a bare suffix, an empty label, a suffix we don't know, which
/// may hide more labels (`a.biz.pl` is a registrant, not part of `biz.pl`),
/// or a name at or under a shared hosting suffix (#1191): there it fails
/// closed rather than name `tenant.suffix`, because some suffixes nest
/// deeper (`bucket.s3.amazonaws.com`).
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
    if hosting_suffix_of(&d).is_some() {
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
                    // `uk.com`, `web.app`: a hosting suffix is no registrant (#1191).
                    let (sa, sb) = (format!("{a}.{s}"), format!("{b}.{s}"));
                    proptest::prop_assume!(hosting_suffix_of(&sa).is_none() && hosting_suffix_of(&sb).is_none());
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

    /// #1191: the hosting list is well formed, and each entry sits under a
    /// suffix we know (anywhere else it would be dead weight).
    #[test]
    fn hosting_suffixes_are_well_formed() {
        let mut seen = std::collections::HashSet::new();
        for s in HOSTING_SUFFIXES {
            assert_eq!(*s, s.to_ascii_lowercase(), "{s}");
            assert!(seen.insert(*s), "duplicate {s}");
            let labels: Vec<&str> = s.split('.').collect();
            assert!(
                labels.len() >= 2 && labels.iter().all(|l| !l.is_empty()),
                "{s}"
            );
            let n = labels.len();
            let under = SINGLE_LABEL_TLDS.contains(&labels[n - 1])
                || TWO_LABEL_SUFFIXES.contains(&labels[n - 2..].join(".").as_str());
            assert!(under, "{s} isn't under a known suffix");
        }
    }

    /// #1191: no registrable domain at or under a hosting suffix; lookalikes
    /// that aren't under one on a whole label are ordinary names.
    #[test]
    fn hosting_suffixes_have_no_registrable_domain() {
        let r = |h: &str| known_registrable_domain(h);
        for none in [
            "x.alice.herokuapp.com",
            "alice.herokuapp.com",
            "herokuapp.com",
            "Alice.HerokuApp.COM.",
            "bucket.s3.amazonaws.com",
            "x.compute-1.amazonaws.com",
            "x.us-east-1.elasticbeanstalk.com",
            "a.service.gov.uk",
            "alice.pages.dev",
            "xn--bcher-kva.web.app",
            "192-0-2-1.herokuapp.com",
        ] {
            assert_eq!(r(none), None, "{none}");
        }
        assert_eq!(
            r("a.evilherokuapp.com").as_deref(),
            Some("evilherokuapp.com")
        );
        assert_eq!(
            r("herokuapp.com.evil.example").as_deref(),
            None,
            "unknown TLD, as before"
        );
        assert_eq!(r("api.herokuapp.com.evil.com").as_deref(), Some("evil.com"));
        assert_eq!(r("www.dvla.gov.uk").as_deref(), Some("dvla.gov.uk"));
        assert_eq!(
            hosting_suffix_of("x.s3.amazonaws.com"),
            Some("s3.amazonaws.com")
        );
        assert_eq!(hosting_suffix_of("evilherokuapp.com"), None);
    }

    /// #1191: listed suffixes, in any case and with one trailing dot.
    #[test]
    fn listed_suffixes_are_recognised() {
        for yes in [
            "com",
            "co.uk",
            "herokuapp.com",
            "HerokuApp.com.",
            "service.gov.uk",
        ] {
            assert!(is_listed_suffix(yes), "{yes}");
        }
        for no in ["example.com", "alice.herokuapp.com", "biz.pl", "", "."] {
            assert!(!is_listed_suffix(no), "{no}");
        }
    }

    proptest::proptest! {
        /// #1191: under every hosting suffix S, no name has a registrable
        /// domain, however deep.
        #[test]
        fn nothing_under_a_hosting_suffix_is_registrable(
            s in proptest::sample::select(HOSTING_SUFFIXES),
            a in "[a-z0-9]{1,12}",
            x in "[a-z0-9]{1,12}",
        ) {
            let host = format!("{x}.{a}.{s}");
            proptest::prop_assert_eq!(known_registrable_domain(&host), None);
        }
    }
}

#[cfg(test)]
mod nested_tests {
    use super::*;

    /// #1191: every nested suffix is at or under a hosting suffix.
    #[test]
    fn nested_hosting_suffixes_are_hosting_suffixes() {
        for s in NESTED_HOSTING_SUFFIXES {
            assert!(hosting_suffix_of(s).is_some(), "{s}");
        }
        assert!(under_nested_hosting("x.a.run.app"));
        assert!(under_nested_hosting("a.run.app"));
        assert!(!under_nested_hosting("run.app"));
        assert!(!under_nested_hosting("alice.herokuapp.com"));
        assert!(under_nested_hosting("x.y.compute.herokuapp.com"));
        assert!(!under_nested_hosting("a.evilrun.app"));
    }
}
