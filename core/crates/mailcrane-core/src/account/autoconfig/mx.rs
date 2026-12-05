//! The fallback for domains whose mail a big provider handles: look up MX
//! and take the most preferred exchange (`aspmx.l.google.com`). Two domains
//! come from it:
//!
//! - the **network domain**, whose autoconfig file is fetched
//!   ([`network_domain`]): only a registrable domain directly under a TLD
//!   or two-label suffix we list, never at or under a hosting suffix we
//!   list, and never a suffix itself. So a stranger who claims
//!   `autoconfig.info.pl` or `autoconfig.herokuapp.com` can't name the
//!   servers the user's password goes to (#1181). The common dynamic-DNS
//!   and free-subdomain suffixes (`duckdns.org`, `ddns.net`, `myshopify.com`,
//!   `uk.net`) are listed too (#1257). Known gap: a private suffix of the
//!   Public Suffix List that we don't list (`pythonanywhere.com`,
//!   `github.io`) counts as one registrant, so `autoconfig.<that suffix>`
//!   can still be fetched. The list is bundled since #1263 but this gate
//!   doesn't read it yet (#1651); a shared domain the list doesn't name
//!   either (FreeDNS's `mooo.com`) stays open even then;
//! - the **ISPDB domain**, looked up in the bundled ISPDB only
//!   ([`ispdb_domain`]), a best guess that still finds providers under
//!   country TLDs we don't list (`mxs.mail.ru` → `mail.ru`). The ISPDB is
//!   local and curated (ADR 0003), so a wrong guess asks nobody.
//!
//! Only the domain is involved, never the address.

use mailcrane_mime::{auth, org};

use super::dns::{parse_mx, RecordType};
use super::{
    ispdb, valid_host, wellknown, DiscoveredConfig, DnsResolver, Email, HttpFetcher, Source,
};

/// Whether `d` (any case, one trailing dot allowed) is itself a public
/// suffix as far as we can tell: one we list ([`org::is_listed_suffix`]), a
/// generic second label under a two-letter TLD
/// ([`auth::is_multi_part_suffix`], `info.pl`, `com.de`), or a name below a
/// nested hosting suffix ([`org::under_nested_hosting`], `a.run.app`), where
/// a tenant may start at any depth. Suffixes we don't list (`waw.pl`,
/// `pythonanywhere.com`, `github.io`) aren't caught: the bundled Public
/// Suffix List (`auth::is_public_suffix`, #1263) isn't read here yet (#1651).
pub(crate) fn is_suffix(d: &str) -> bool {
    let d = d.strip_suffix('.').unwrap_or(d).to_ascii_lowercase();
    org::is_listed_suffix(&d) || auth::is_multi_part_suffix(&d) || org::under_nested_hosting(&d)
}

/// The domain whose autoconfig file may be fetched for an MX `exchange`:
/// its registrable domain, but only when the suffix above it is positively
/// known ([`org::known_registrable_domain`], the rule JMAP credentials use),
/// it isn't at or under a shared hosting suffix we list, and it isn't a
/// suffix itself. `None` otherwise (an unknown TLD, `mx.example.info.pl`,
/// `x.y.run.app`, an IP address), and then nothing is fetched. A private
/// suffix we don't list under a listed TLD (`pythonanywhere.com`) still
/// passes; the common dynamic-DNS ones (`duckdns.org`) don't (#1257).
pub fn network_domain(exchange: &str) -> Option<String> {
    org::known_registrable_domain(exchange).filter(|d| valid_host(d) && !is_suffix(d))
}

/// The domain to look up in the bundled ISPDB for an MX `exchange`: its
/// organisational domain as the sender checks guess it
/// ([`auth::org_domain`], so `mxs.mail.ru` gives `mail.ru`), unless that
/// is a bare suffix, an IP address or not a host. Never used for a network
/// request.
pub fn ispdb_domain(exchange: &str) -> Option<String> {
    let d = auth::org_domain(exchange);
    let ip = d.parse::<std::net::IpAddr>().is_ok();
    (d.contains('.') && !ip && valid_host(&d) && !is_suffix(&d)).then_some(d)
}

pub async fn lookup<F: HttpFetcher, R: DnsResolver>(
    email: &Email,
    http: &F,
    dns: &R,
) -> Option<DiscoveredConfig> {
    let answer = dns.query(&email.domain, RecordType::Mx).await?;
    let exchange = parse_mx(&answer)?.into_iter().next()?.exchange;
    // A domain equal to the user's own was already tried as such.
    let fresh = |d: &String| *d != email.domain;
    if let Some(domain) = network_domain(&exchange).filter(fresh) {
        if let Some(found) = wellknown::lookup(&domain, email, Source::MxAutoconfig, http).await {
            return Some(found);
        }
    }
    ispdb::lookup(&ispdb_domain(&exchange).filter(fresh)?, email)
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn network_domains() {
        let n = |h: &str| network_domain(h);
        assert_eq!(n("aspmx.l.google.com").as_deref(), Some("google.com"));
        assert_eq!(
            n("in1-smtp.messagingengine.com.").as_deref(),
            Some("messagingengine.com")
        );
        assert_eq!(n("mx1.provider.co.uk").as_deref(), Some("provider.co.uk"));
        assert_eq!(n("mx.Example.DE").as_deref(), Some("example.de"));
        assert_eq!(
            n("mx.a.evilherokuapp.com").as_deref(),
            Some("evilherokuapp.com")
        );
        assert_eq!(
            n("xn--bcher-kva.example.com").as_deref(),
            Some("example.com")
        );
        for none in [
            "localhost",
            "bad_label.example",
            "a..example.com",
            "192.0.2.1",
            "mx.example.info.pl",
            "mx.example.zz",
            "mxs.mail.ru",
            "mx.com.de",
            "mx.example.herokuapp.com",
            "herokuapp.com.evil.example",
            "x.compute-1.amazonaws.com",
            "bucket.s3.amazonaws.com",
            "a.b.run.app",
            "co.uk",
            "com",
        ] {
            assert_eq!(n(none), None, "{none}");
        }
    }

    #[test]
    fn ispdb_domains() {
        let i = |h: &str| ispdb_domain(h);
        assert_eq!(i("mxs.mail.ru").as_deref(), Some("mail.ru"));
        assert_eq!(i("aspmx.l.google.com").as_deref(), Some("google.com"));
        assert_eq!(i("mx.example.info.pl").as_deref(), Some("example.info.pl"));
        // #1263: a tenant of a private suffix, for the offline lookup only.
        assert_eq!(i("mx.alice.github.io").as_deref(), Some("alice.github.io"));
        for none in [
            "info.pl",
            "herokuapp.com",
            "co.uk",
            "localhost",
            "bad_label.example",
            "192.0.2.1",
            "x.compute-1.amazonaws.com",
        ] {
            assert_eq!(i(none), None, "{none}");
        }
    }

    /// The suffixes the property test puts an exchange under: every listed
    /// one, and unlisted multi-part ones under a never-delegated code.
    fn suffixes() -> Vec<&'static str> {
        let mut s: Vec<&'static str> = Vec::new();
        s.extend_from_slice(org::HOSTING_SUFFIXES);
        s.extend_from_slice(org::NESTED_HOSTING_SUFFIXES);
        s.extend_from_slice(org::TWO_LABEL_SUFFIXES);
        s.extend_from_slice(org::SINGLE_LABEL_TLDS);
        s.extend_from_slice(&["info.zz", "biz.zz", "com.zz"]);
        s
    }

    fn label() -> impl Strategy<Value = String> {
        prop_oneof![
            proptest::sample::select(vec![
                "example",
                "com",
                "co",
                "info",
                "uk",
                "eu",
                "herokuapp",
                "s3",
                "be",
                "run",
                "compute-1",
                "mx",
            ])
            .prop_map(str::to_owned),
            "[a-z][a-z0-9-]{0,8}[a-z0-9]",
        ]
    }

    proptest! {
        /// #1181: the network domain of `mx.<a>.<s>` is never the suffix
        /// `s`, never any suffix, and never anything under a hosting suffix.
        #[test]
        fn the_network_domain_is_never_a_suffix(
            a in label(),
            s in proptest::sample::select(suffixes()),
        ) {
            let exchange = format!("mx.{a}.{s}");
            let d = network_domain(&exchange);
            prop_assert_ne!(d.as_deref(), Some(s));
            if let Some(d) = &d {
                prop_assert!(!org::is_listed_suffix(d), "{exchange} -> {d}");
                prop_assert!(!auth::is_multi_part_suffix(d), "{exchange} -> {d}");
            }
            if org::hosting_suffix_of(s).is_some() {
                prop_assert_eq!(d, None, "{}", exchange);
            }
        }
    }
}
