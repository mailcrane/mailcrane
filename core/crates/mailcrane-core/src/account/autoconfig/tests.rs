//! Lookup order and fallbacks with a fake fetcher and resolver: nothing
//! here touches the network.

use std::collections::HashMap;
use std::future::Future;
use std::sync::Mutex;
use std::time::Duration;

use super::dns::build::{mx, response, srv};
use super::*;
use crate::account::setup::Security;

const BASIC: &[u8] = include_bytes!("../../../tests/fixtures/autoconfig/basic.xml");

#[derive(Default)]
struct FakeHttp {
    pages: HashMap<String, Result<Vec<u8>, FetchError>>,
    /// Requests to these URLs never finish.
    hang: Vec<String>,
    seen: Mutex<Vec<String>>,
}

impl FakeHttp {
    fn page(mut self, url: &str, body: &[u8]) -> Self {
        self.pages.insert(url.into(), Ok(body.to_vec()));
        self
    }
    fn hang(mut self, url: &str) -> Self {
        self.hang.push(url.into());
        self
    }
    fn seen(&self) -> Vec<String> {
        self.seen.lock().expect("lock").clone()
    }
}

impl HttpFetcher for FakeHttp {
    fn get(&self, url: &url::Url) -> impl Future<Output = Result<Vec<u8>, FetchError>> + Send {
        let u = url.to_string();
        self.seen.lock().expect("lock").push(u.clone());
        let hang = self.hang.contains(&u);
        let result = if url.scheme() != "https" {
            Err(FetchError::NotHttps)
        } else {
            self.pages
                .get(&u)
                .cloned()
                .unwrap_or(Err(FetchError::NotFound))
        };
        async move {
            if hang {
                tokio::time::sleep(Duration::from_secs(3600)).await;
            }
            result
        }
    }
}

#[derive(Default)]
struct FakeDns {
    answers: HashMap<(String, RecordType), Vec<u8>>,
    seen: Mutex<Vec<String>>,
}

impl FakeDns {
    fn srv(mut self, name: &str, records: &[Vec<u8>]) -> Self {
        self.answers.insert(
            (name.into(), RecordType::Srv),
            response(name, RecordType::Srv, 0, records),
        );
        self
    }
    fn mx(mut self, name: &str, records: &[Vec<u8>]) -> Self {
        self.answers.insert(
            (name.into(), RecordType::Mx),
            response(name, RecordType::Mx, 0, records),
        );
        self
    }
}

impl DnsResolver for FakeDns {
    fn query(&self, name: &str, rtype: RecordType) -> impl Future<Output = Option<Vec<u8>>> + Send {
        self.seen.lock().expect("lock").push(name.to_owned());
        std::future::ready(self.answers.get(&(name.to_owned(), rtype)).cloned())
    }
}

const ADDRESS: &str = "alice.smith@example.org";

fn srv_dns() -> FakeDns {
    FakeDns::default()
        .srv(
            "_imaps._tcp.example.org",
            &[srv(0, 1, 993, "imap.srv.example.org")],
        )
        .srv(
            "_submission._tcp.example.org",
            &[srv(0, 1, 587, "smtp.srv.example.org")],
        )
}

#[tokio::test]
async fn the_autoconfig_file_alone() {
    let http =
        FakeHttp::default().page("https://autoconfig.example.org/mail/config-v1.1.xml", BASIC);
    let found = discover_with(ADDRESS, &http, &FakeDns::default())
        .await
        .expect("found");
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].source, Source::Autoconfig);
    assert_eq!(found[0].imap.host, "imap.example.org");
    assert_eq!(found[0].provider_name.as_deref(), Some("Example Mail"));
    assert_eq!(found[0].username, ADDRESS);
}

#[tokio::test]
async fn the_well_known_path_is_the_second_try() {
    let http = FakeHttp::default().page(
        "https://example.org/.well-known/autoconfig/mail/config-v1.1.xml",
        BASIC,
    );
    let found = discover_with(ADDRESS, &http, &FakeDns::default())
        .await
        .expect("found");
    assert_eq!(found[0].source, Source::Autoconfig);
    assert_eq!(
        http.seen(),
        [
            "https://autoconfig.example.org/mail/config-v1.1.xml",
            "https://example.org/.well-known/autoconfig/mail/config-v1.1.xml"
        ]
    );
}

#[tokio::test]
async fn srv_alone_prefers_implicit_tls_and_requires_starttls_otherwise() {
    let dns = srv_dns().srv(
        "_imap._tcp.example.org",
        &[srv(0, 1, 143, "plain.example.org")],
    );
    let found = discover_with(ADDRESS, &FakeHttp::default(), &dns)
        .await
        .expect("found");
    assert_eq!(found.len(), 1);
    let c = &found[0];
    assert_eq!(c.source, Source::Srv);
    assert_eq!(
        (c.imap.host.as_str(), c.imap.port, c.imap.security),
        ("imap.srv.example.org", 993, Security::Tls)
    );
    assert_eq!(
        (c.smtp.host.as_str(), c.smtp.port, c.smtp.security),
        ("smtp.srv.example.org", 587, Security::StartTls)
    );
}

#[tokio::test]
async fn a_dot_target_means_no_service() {
    let dns = FakeDns::default()
        .srv("_imaps._tcp.example.org", &[srv(0, 0, 0, ".")])
        .srv(
            "_submissions._tcp.example.org",
            &[srv(0, 1, 465, "smtp.example.org")],
        );
    assert_eq!(
        discover_with(ADDRESS, &FakeHttp::default(), &dns).await,
        Err(DiscoveryError::NotFound)
    );
}

#[tokio::test]
async fn both_sources_are_offered_autoconfig_first() {
    let http =
        FakeHttp::default().page("https://autoconfig.example.org/mail/config-v1.1.xml", BASIC);
    let found = discover_with(ADDRESS, &http, &srv_dns())
        .await
        .expect("found");
    let sources: Vec<Source> = found.iter().map(|c| c.source).collect();
    assert_eq!(sources, [Source::Autoconfig, Source::Srv]);
}

#[tokio::test]
async fn mx_alone_finds_the_hosting_providers_file() {
    let dns = FakeDns::default().mx(
        "example.org",
        &[
            mx(10, "mx2.mailhost.example.net"),
            mx(5, "mx1.mailhost.example.net"),
        ],
    );
    let http =
        FakeHttp::default().page("https://autoconfig.example.net/mail/config-v1.1.xml", BASIC);
    let found = discover_with(ADDRESS, &http, &dns).await.expect("found");
    assert_eq!(found[0].source, Source::MxAutoconfig);
    assert_eq!(found[0].source_domain, "example.net");
    // Placeholders still use the user's own domain.
    assert_eq!(found[0].imap.host, "imap.example.org");
}

#[tokio::test]
async fn mx_is_skipped_when_something_else_worked() {
    let dns = srv_dns().mx("example.org", &[mx(5, "mx.example.net")]);
    discover_with(ADDRESS, &FakeHttp::default(), &dns)
        .await
        .expect("found");
    assert!(!dns
        .seen
        .lock()
        .expect("lock")
        .contains(&"example.org".to_owned()));
}

#[tokio::test]
async fn everything_failing_is_not_found() {
    let http = FakeHttp::default().page(
        "https://autoconfig.example.org/mail/config-v1.1.xml",
        include_bytes!("../../../tests/fixtures/autoconfig/plain_only.xml"),
    );
    assert_eq!(
        discover_with(ADDRESS, &http, &FakeDns::default()).await,
        Err(DiscoveryError::NotFound)
    );
    assert_eq!(
        discover_with("not an address", &http, &NoDns).await,
        Err(DiscoveryError::InvalidEmail)
    );
}

#[tokio::test(start_paused = true)]
async fn a_hanging_server_hits_the_budget_and_other_results_survive() {
    let http = FakeHttp::default().hang("https://autoconfig.example.org/mail/config-v1.1.xml");
    // Nothing else: a timeout.
    let started = tokio::time::Instant::now();
    assert_eq!(
        discover_with(ADDRESS, &http, &FakeDns::default()).await,
        Err(DiscoveryError::Timeout)
    );
    assert!(started.elapsed() <= TOTAL_BUDGET + Duration::from_secs(1));
    // With SRV answering, its result comes back despite the hang.
    let found = discover_with(ADDRESS, &http, &srv_dns())
        .await
        .expect("found");
    assert_eq!(found[0].source, Source::Srv);
}

#[tokio::test]
async fn no_http_and_the_address_is_never_sent() {
    let dns = FakeDns::default().mx("example.org", &[mx(5, "mx.mailhost.example.net")]);
    let http = FakeHttp::default();
    let _ = discover_with("Alice.Smith+tag@Example.ORG", &http, &dns).await;
    let urls = http.seen();
    assert_eq!(urls.len(), 4, "own domain twice, MX domain twice: {urls:?}");
    for u in &urls {
        assert!(u.starts_with("https://"), "{u}");
        assert!(!u.to_ascii_lowercase().contains("alice"), "{u}");
        assert!(!u.contains('@') && !u.contains("%40"), "{u}");
    }
    for name in dns.seen.lock().expect("lock").iter() {
        assert!(!name.contains("alice"), "{name}");
    }
}

#[test]
fn emails_parse() {
    let e = Email::parse(" Bob@Bücher.Example ").expect("idn");
    assert_eq!(e.domain, "xn--bcher-kva.example");
    assert_eq!(e.local, "Bob");
    for bad in [
        "",
        "bob",
        "@example.org",
        "bob@",
        "bob@localhost",
        "b ob@example.org",
        "bob@exa mple.org",
        "bob@[127.0.0.1]",
    ] {
        assert_eq!(Email::parse(bad), None, "{bad}");
    }
}

#[tokio::test]
async fn the_bundled_ispdb_covers_a_big_provider_with_no_network() {
    let http = FakeHttp::default();
    let found = discover_with("ana@gmail.com", &http, &FakeDns::default())
        .await
        .expect("found");
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].source, Source::Ispdb);
    assert_eq!(found[0].source_domain, "gmail.com");
    assert_eq!(found[0].imap.host, "imap.gmail.com");
    // The provider's own files were still tried first, and nothing else.
    assert_eq!(http.seen().len(), 2);
}

#[tokio::test]
async fn the_providers_own_file_beats_the_ispdb() {
    let http = FakeHttp::default().page("https://autoconfig.gmail.com/mail/config-v1.1.xml", BASIC);
    let found = discover_with("ana@gmail.com", &http, &FakeDns::default())
        .await
        .expect("found");
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].source, Source::Autoconfig);
}

#[tokio::test]
async fn a_hosted_domain_is_found_in_the_ispdb_through_mx() {
    let dns = FakeDns::default().mx("example.org", &[mx(1, "aspmx.l.google.com")]);
    let http = FakeHttp::default();
    let found = discover_with(ADDRESS, &http, &dns).await.expect("found");
    assert_eq!(found[0].source, Source::Ispdb);
    assert_eq!(found[0].source_domain, "google.com");
    assert_eq!(found[0].imap.host, "imap.gmail.com");
    assert_eq!(found[0].username, ADDRESS);
    // #906: so setup offers Sign in with Google.
    assert!(found[0].handled_by_google());
}

#[tokio::test]
async fn a_domain_hosted_elsewhere_isnt_handled_by_google() {
    // #906: an MX at another provider gives its settings, and no Google offer.
    let dns = FakeDns::default().mx("example.org", &[mx(1, "in1-smtp.messagingengine.com")]);
    let found = discover_with(ADDRESS, &FakeHttp::default(), &dns)
        .await
        .expect("found");
    assert_eq!(found[0].source_domain, "messagingengine.com");
    assert!(!found[0].handled_by_google());
}

/// The user's own two URLs, the only requests a refused MX leaves.
const OWN_URLS: [&str; 2] = [
    "https://autoconfig.example.org/mail/config-v1.1.xml",
    "https://example.org/.well-known/autoconfig/mail/config-v1.1.xml",
];

/// #1181: an MX at or under a public or shared hosting suffix never makes
/// discovery ask that suffix (or any name a stranger can claim) for
/// settings. Each case serves a valid file at the `autoconfig.` host of
/// every domain the exchange could be mapped to; none may be asked.
#[tokio::test]
async fn mx_never_asks_a_public_or_hosting_suffix() {
    // (most preferred exchange, domains a stranger could serve a file on)
    let cases: &[(&str, &[&str])] = &[
        ("mx.example.info.zz", &["info.zz", "example.info.zz"]),
        ("mx.example.biz.zz", &["biz.zz", "example.biz.zz"]),
        ("MX.Example.INFO.ZZ.", &["info.zz", "example.info.zz"]),
        (
            "mx.example.herokuapp.com",
            &["herokuapp.com", "example.herokuapp.com"],
        ),
        (
            "mx.example.HerokuApp.COM.",
            &["herokuapp.com", "example.herokuapp.com"],
        ),
        ("mx.example.uk.com", &["uk.com", "example.uk.com"]),
        ("mx.example.eu.org", &["eu.org", "example.eu.org"]),
        (
            "mx.example.be.eu.org",
            &["be.eu.org", "eu.org", "example.be.eu.org"],
        ),
        ("mx.x.y.run.app", &["run.app", "y.run.app", "x.y.run.app"]),
        (
            "x.compute-1.amazonaws.com",
            &["amazonaws.com", "compute-1.amazonaws.com"],
        ),
        (
            "bucket.s3.amazonaws.com",
            &["amazonaws.com", "s3.amazonaws.com"],
        ),
        // #1257: dynamic-DNS and free-subdomain suffixes.
        (
            "mail.home.duckdns.org",
            &["duckdns.org", "home.duckdns.org"],
        ),
        (
            "mx.shop.myshopify.com",
            &["myshopify.com", "shop.myshopify.com"],
        ),
        ("mx.a.uk.net", &["uk.net", "a.uk.net"]),
        (
            "mx.a.go.dyndns.org",
            &["dyndns.org", "go.dyndns.org", "a.go.dyndns.org"],
        ),
        // #1651: a private suffix only the Public Suffix List names.
        (
            "mx.alice.pythonanywhere.com",
            &["pythonanywhere.com", "alice.pythonanywhere.com"],
        ),
        ("mx.x.github.io", &["github.io", "x.github.io"]),
        ("mx.Home.Synology.ME.", &["synology.me", "home.synology.me"]),
        ("github.io", &["github.io"]),
        ("info.zz", &["info.zz"]),
        ("herokuapp.com", &["herokuapp.com"]),
        ("duckdns.org", &["duckdns.org"]),
        ("uk.com", &["uk.com"]),
        ("eu.org", &["eu.org"]),
        // An unknown TLD: nothing is known to be one registrant.
        ("mx.example.zz", &["example.zz"]),
        (
            "herokuapp.com.evil.example",
            &["evil.example", "com.evil.example"],
        ),
        // IP-shaped and malformed exchanges.
        ("192.0.2.1", &["2.1", "0.2.1"]),
        ("bad_label.example", &["bad_label.example"]),
    ];
    for (exchange, served) in cases {
        let dns = FakeDns::default().mx("example.org", &[mx(5, exchange)]);
        let mut http = FakeHttp::default();
        for d in *served {
            http = http.page(
                &format!("https://autoconfig.{d}/mail/config-v1.1.xml"),
                BASIC,
            );
        }
        // Twice: no state carries over between runs.
        for _ in 0..2 {
            assert_eq!(
                discover_with(ADDRESS, &http, &dns).await,
                Err(DiscoveryError::NotFound),
                "{exchange}"
            );
        }
        let seen = http.seen();
        assert_eq!(seen, [OWN_URLS, OWN_URLS].concat(), "{exchange}");
    }
}

/// #1651: a tenant of a private suffix (`alice.github.io`) or a wildcard's
/// exception (`www.ck`) is a registrable domain: its own autoconfig is
/// asked as for any other.
#[tokio::test]
async fn a_tenant_of_a_private_suffix_asks_its_own_autoconfig() {
    for domain in ["alice.github.io", "foo.synology.me", "www.ck"] {
        let url = format!("https://autoconfig.{domain}/mail/config-v1.1.xml");
        let http = FakeHttp::default().page(&url, BASIC);
        let found = discover_with(&format!("ana@{domain}"), &http, &FakeDns::default())
            .await
            .unwrap_or_else(|e| panic!("{domain}: {e:?}"));
        assert_eq!(found[0].source, Source::Autoconfig, "{domain}");
        assert_eq!(http.seen().first().map(String::as_str), Some(url.as_str()));
    }
}

/// #1181: a provider under a TLD we don't list is still found in the
/// bundled ISPDB, which is local, without asking its domain over the network.
#[tokio::test]
async fn an_unlisted_cctld_provider_is_found_in_the_ispdb_only() {
    let dns = FakeDns::default().mx("example.org", &[mx(10, "mxs.mail.ru")]);
    let http = FakeHttp::default();
    let found = discover_with(ADDRESS, &http, &dns).await.expect("found");
    assert_eq!(found[0].source, Source::Ispdb);
    assert_eq!(found[0].source_domain, "mail.ru");
    assert_eq!(http.seen(), OWN_URLS);
}

/// #1181: a name that only ends in a hosting suffix's letters, not on a
/// label boundary, is an ordinary registrant and is still asked.
#[tokio::test]
async fn a_lookalike_of_a_hosting_suffix_is_a_registrant() {
    let dns = FakeDns::default().mx("example.org", &[mx(5, "mx.a.evilherokuapp.com")]);
    let http = FakeHttp::default().page(
        "https://autoconfig.evilherokuapp.com/mail/config-v1.1.xml",
        BASIC,
    );
    let found = discover_with(ADDRESS, &http, &dns).await.expect("found");
    assert_eq!(found[0].source, Source::MxAutoconfig);
    assert_eq!(found[0].source_domain, "evilherokuapp.com");
}

/// #1181, the sibling: an address whose domain is itself a public or hosting
/// suffix (usually a typo) never makes discovery ask that suffix's
/// `autoconfig.` host, which a stranger can claim.
#[tokio::test]
async fn a_suffix_as_the_address_domain_asks_no_autoconfig_host() {
    for domain in [
        "info.zz",
        "co.uk",
        "herokuapp.com",
        "be.eu.org",
        "Uk.Com",
        "duckdns.org",
        "DuckDNS.org",
        "go.dyndns.org",
        // Below a nested hosting suffix, where a tenant may start deeper.
        "a.run.app",
        "compute-1.amazonaws.com",
        // #1651: suffixes only the Public Suffix List names.
        "github.io",
        "GitHub.IO",
        "synology.me",
        "pythonanywhere.com",
        "foo.ck",
    ] {
        let lower = domain.to_ascii_lowercase();
        let url = format!("https://autoconfig.{lower}/mail/config-v1.1.xml");
        let http = FakeHttp::default().page(&url, BASIC);
        let result = discover_with(&format!("ana@{domain}"), &http, &FakeDns::default()).await;
        assert_eq!(result, Err(DiscoveryError::NotFound), "{domain}");
        assert!(http.seen().is_empty(), "{domain}: {:?}", http.seen());
    }
}
