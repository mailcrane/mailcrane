//! Finding a JMAP server from the address's domain (RFC 8620 §2.2, #1652):
//! `https://<domain>/.well-known/jmap`, and the `_jmap._tcp.<domain>` SRV
//! record, which names a host whose `/.well-known/jmap` is probed the same
//! way.
//!
//! A probe is one unauthenticated GET ([`HttpFetcher::probe`]): no
//! credentials, no cookie, never the address. Its answer means JMAP when it
//! is a 401 (a session resource asking for a login, with or without
//! `WWW-Authenticate`), or a 200 whose JSON object has `capabilities` with
//! `urn:ietf:params:jmap:core`. A redirect is followed, at most 3 hops, only
//! to `https:` and only to a host of the same site as the one first probed
//! ([`same_site`]); the URL first probed is offered as the session URL, and
//! `check_jmap_account` follows the redirects again with its own rules.
//!
//! Trust is that of the IMAP sources ([`super::wellknown`], [`super::srv`]):
//! a domain that is itself a listed public or hosting suffix gets no
//! well-known probe (#1181, #1257), and an SRV target must be a host name
//! with a port, as for IMAP. Nothing found here is trusted beyond choosing a
//! host to propose; the login and the tenant check stay in
//! `check_jmap_account` (#1191).

use tokio::time::Instant;

use super::dns::{parse_srv, RecordType};
use super::{mx, valid_host, DiscoveryError, DnsResolver, HttpFetcher};

/// Where a JMAP server was found.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum JmapSource {
    /// `/.well-known/jmap` on the address's own domain.
    WellKnown,
    /// The domain's `_jmap._tcp` SRV record.
    Srv,
}

/// A JMAP server to offer the user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveredJmap {
    /// The `/.well-known/jmap` URL probed, which answered (perhaps through
    /// redirects) as a JMAP session resource: what setup puts in the server
    /// field.
    pub session_url: String,
    /// Its host, with the port when it isn't 443, to show the user before
    /// any password is sent.
    pub host: String,
    pub source: JmapSource,
}

/// Most redirects followed from the first URL (as [`super::fetch`] does).
const MAX_REDIRECTS: usize = 3;

/// Most SRV targets probed, in order.
const MAX_SRV_TARGETS: usize = 3;

/// The capability every JMAP session object lists (RFC 8620 §2).
const CORE_CAPABILITY: &str = "urn:ietf:params:jmap:core";

/// Whether `body` is a JSON object whose `capabilities` names JMAP core.
fn is_session(body: &[u8]) -> bool {
    serde_json::from_slice::<serde_json::Value>(body)
        .ok()
        .as_ref()
        .and_then(|v| v.get("capabilities"))
        .and_then(serde_json::Value::as_object)
        .is_some_and(|c| c.contains_key(CORE_CAPABILITY))
}

/// Whether `host` belongs to the same owner as `origin`: the same host, a
/// name under it, or a host of the same [`mx::site`]: the same registrable
/// domain under a suffix we know, or under a deeper one the Public Suffix
/// List names (#1651), never itself a suffix. So `example.org` may send the
/// probe on to `jmap.example.org` or `mail.example.org` from `example.org`,
/// never to `example.net` or to another tenant of a hosting or private
/// suffix.
pub fn same_site(origin: &str, host: &str) -> bool {
    let origin = origin.trim_end_matches('.').to_ascii_lowercase();
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    if !valid_host(&host) {
        return false;
    }
    // A suffix (`pythonanywhere.com`) covers only itself, never its tenants,
    // nor does a name over a deeper suffix (`cosidns.de` over
    // `dyn.cosidns.de`, #1682 review).
    if mx::held_by(&origin, &host) {
        return true;
    }
    match (mx::site(&origin), mx::site(&host)) {
        (Some(a), Some(b)) => a == b,
        _ => false,
    }
}

/// Probes `start` and follows its redirects; whether a URL along the way
/// answered as a JMAP session resource.
async fn probe_chain<F: HttpFetcher>(start: &url::Url, http: &F) -> bool {
    let Some(origin) = start.host_str() else {
        return false;
    };
    let mut current = start.clone();
    for _ in 0..=MAX_REDIRECTS {
        let Ok(reply) = http.probe(&current).await else {
            return false;
        };
        match reply.status {
            401 => return true,
            200..=299 => return is_session(&reply.body),
            301 | 302 | 303 | 307 | 308 => {
                let Some(next) = reply.location.as_deref().and_then(|l| current.join(l).ok())
                else {
                    return false;
                };
                let allowed = next.scheme() == "https"
                    && next.username().is_empty()
                    && next.password().is_none()
                    && matches!(next.host(), Some(url::Host::Domain(h)) if same_site(origin, h));
                if !allowed {
                    return false;
                }
                current = next;
            }
            _ => return false,
        }
    }
    false
}

/// The server to offer when `url` answered. The URL offered is the one
/// first probed, not a redirect target: `check_jmap_account` follows the
/// redirects again under its own credential rules (#1172, #1177), and the
/// host it binds the credentials to is the one the user is shown. A port
/// other than 443 is shown with the host.
fn found(url: url::Url, source: JmapSource) -> Option<DiscoveredJmap> {
    let host = match url.port() {
        Some(port) => format!("{}:{port}", url.host_str()?),
        None => url.host_str()?.to_owned(),
    };
    Some(DiscoveredJmap {
        host,
        session_url: url.into(),
        source,
    })
}

/// `/.well-known/jmap` on `domain`, unless `domain` is itself a suffix.
async fn well_known<F: HttpFetcher>(domain: &str, http: &F) -> Option<DiscoveredJmap> {
    if !valid_host(domain) || mx::is_suffix(domain) {
        return None;
    }
    let url = url::Url::parse(&format!("https://{domain}/.well-known/jmap")).ok()?;
    if !probe_chain(&url, http).await {
        return None;
    }
    found(url, JmapSource::WellKnown)
}

/// The `_jmap._tcp.<domain>` targets in order (RFC 2782), each probed at
/// its `/.well-known/jmap` until one answers. `.` or port 0 means no
/// service.
async fn srv<F: HttpFetcher, R: DnsResolver>(
    domain: &str,
    http: &F,
    dns: &R,
) -> Option<DiscoveredJmap> {
    if !valid_host(domain) {
        return None;
    }
    let answer = dns
        .query(&format!("_jmap._tcp.{domain}"), RecordType::Srv)
        .await?;
    for target in parse_srv(&answer)?.into_iter().take(MAX_SRV_TARGETS) {
        if target.port == 0 || !valid_host(&target.target) {
            continue;
        }
        let Ok(url) = url::Url::parse(&format!(
            "https://{}:{}/.well-known/jmap",
            target.target, target.port
        )) else {
            continue;
        };
        if probe_chain(&url, http).await {
            return found(url, JmapSource::Srv);
        }
    }
    None
}

/// A JMAP server for `domain`: its own well-known URL first, then SRV. Both
/// run together, each until `deadline`, so one that never answers doesn't
/// lose what the other found. `Timeout` only when neither found a server
/// and one ran out of time.
pub async fn lookup_jmap<F: HttpFetcher, R: DnsResolver>(
    domain: &str,
    http: &F,
    dns: &R,
    deadline: Instant,
) -> Result<DiscoveredJmap, DiscoveryError> {
    let (a, b) = tokio::join!(
        tokio::time::timeout_at(deadline, well_known(domain, http)),
        tokio::time::timeout_at(deadline, srv(domain, http, dns)),
    );
    match (a, b) {
        (Ok(Some(found)), _) | (_, Ok(Some(found))) => Ok(found),
        (Err(_), _) | (_, Err(_)) => Err(DiscoveryError::Timeout),
        _ => Err(DiscoveryError::NotFound),
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::future::Future;
    use std::sync::Mutex;
    use std::time::Duration;

    use super::super::dns::build::{response, srv as srv_record};
    use super::super::{discover_jmap_with, DiscoveryError, FetchError, Probe};
    use super::*;

    const SESSION: &[u8] = br#"{"capabilities":{"urn:ietf:params:jmap:core":{}},"accounts":{}}"#;

    /// Answers probes from a table; `get` is never expected.
    #[derive(Default)]
    struct FakeProbe {
        answers: HashMap<String, Probe>,
        hang: Vec<String>,
        seen: Mutex<Vec<String>>,
    }

    impl FakeProbe {
        fn answer(mut self, url: &str, status: u16, location: Option<&str>, body: &[u8]) -> Self {
            self.answers.insert(
                url.into(),
                Probe {
                    status,
                    location: location.map(str::to_owned),
                    body: body.to_vec(),
                },
            );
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

    impl HttpFetcher for FakeProbe {
        fn get(&self, url: &url::Url) -> impl Future<Output = Result<Vec<u8>, FetchError>> + Send {
            self.seen.lock().expect("lock").push(format!("GET {url}"));
            std::future::ready(Err(FetchError::NotFound))
        }
        fn probe(&self, url: &url::Url) -> impl Future<Output = Result<Probe, FetchError>> + Send {
            let u = url.to_string();
            self.seen.lock().expect("lock").push(u.clone());
            let hang = self.hang.contains(&u);
            let result = if url.scheme() != "https" {
                Err(FetchError::NotHttps)
            } else {
                self.answers
                    .get(&u)
                    .map(|p| Probe {
                        status: p.status,
                        location: p.location.clone(),
                        body: p.body.clone(),
                    })
                    .ok_or(FetchError::NotFound)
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
        answers: HashMap<String, Vec<u8>>,
        seen: Mutex<Vec<String>>,
    }

    impl FakeDns {
        fn srv(mut self, name: &str, records: &[Vec<u8>]) -> Self {
            self.answers
                .insert(name.into(), response(name, RecordType::Srv, 0, records));
            self
        }
    }

    impl DnsResolver for FakeDns {
        fn query(
            &self,
            name: &str,
            rtype: RecordType,
        ) -> impl Future<Output = Option<Vec<u8>>> + Send {
            self.seen.lock().expect("lock").push(name.to_owned());
            let answer = (rtype == RecordType::Srv)
                .then(|| self.answers.get(name).cloned())
                .flatten();
            std::future::ready(answer)
        }
    }

    const WELL_KNOWN: &str = "https://example.org/.well-known/jmap";

    async fn lookup(http: &FakeProbe, dns: &FakeDns) -> Option<DiscoveredJmap> {
        lookup_jmap("example.org", http, dns, far()).await.ok()
    }

    #[tokio::test]
    async fn a_redirect_to_a_session_url_on_the_same_domain_is_jmap() {
        // The maintainer's case (#1652): 307 to the session URL, which asks
        // for a login.
        let session = "https://example.org/jmap/session";
        let http = FakeProbe::default()
            .answer(WELL_KNOWN, 307, Some("/jmap/session"), b"")
            .answer(session, 401, None, b"");
        let found = lookup(&http, &FakeDns::default()).await.expect("jmap");
        assert_eq!(
            found.session_url, WELL_KNOWN,
            "the probed URL, not the target"
        );
        assert_eq!(found.host, "example.org");
        assert_eq!(found.source, JmapSource::WellKnown);
        assert_eq!(http.seen(), [WELL_KNOWN, session]);
    }

    #[tokio::test]
    async fn a_401_is_jmap_at_the_probed_url() {
        let http = FakeProbe::default().answer(WELL_KNOWN, 401, None, b"");
        let found = lookup(&http, &FakeDns::default()).await.expect("jmap");
        assert_eq!(found.session_url, WELL_KNOWN);
        assert_eq!(found.source, JmapSource::WellKnown);
    }

    #[tokio::test]
    async fn a_200_session_object_is_jmap_and_any_other_200_is_not() {
        let http = FakeProbe::default().answer(WELL_KNOWN, 200, None, SESSION);
        let found = lookup(&http, &FakeDns::default()).await.expect("jmap");
        assert_eq!(found.session_url, WELL_KNOWN);

        for body in [
            &b"<html><body>Not found</body></html>"[..],
            b"{}",
            br#"{"capabilities":["urn:ietf:params:jmap:core"]}"#,
            br#"{"capabilities":{"urn:ietf:params:jmap:mail":{}}}"#,
            b"",
        ] {
            let http = FakeProbe::default().answer(WELL_KNOWN, 200, None, body);
            assert_eq!(lookup(&http, &FakeDns::default()).await, None, "{body:?}");
        }
    }

    #[tokio::test]
    async fn other_answers_are_not_jmap() {
        for status in [403, 404, 500] {
            let http = FakeProbe::default().answer(WELL_KNOWN, status, None, b"");
            assert_eq!(lookup(&http, &FakeDns::default()).await, None, "{status}");
        }
        let http = FakeProbe::default();
        assert_eq!(lookup(&http, &FakeDns::default()).await, None);
    }

    #[tokio::test]
    async fn redirects_stay_on_https_and_on_the_same_site() {
        // A host under the domain, or with the same registrable domain, is
        // followed.
        for target in [
            "https://jmap.example.org/session",
            "https://example.org:8443/session",
        ] {
            let http = FakeProbe::default()
                .answer(WELL_KNOWN, 301, Some(target), b"")
                .answer(target, 401, None, b"");
            let found = lookup(&http, &FakeDns::default()).await.expect(target);
            assert_eq!(found.session_url, WELL_KNOWN, "{target}");
        }

        // http:, another registrable domain, credentials in the URL, an IP
        // address and a missing Location are not followed.
        for target in [
            "http://example.org/jmap/session",
            "https://example.net/jmap/session",
            "https://example.org.evil.net/jmap/session",
            "https://user:pw@example.org/jmap/session",
            "https://192.0.2.1/jmap/session",
        ] {
            let http = FakeProbe::default()
                .answer(WELL_KNOWN, 307, Some(target), b"")
                .answer(target, 401, None, b"");
            assert_eq!(lookup(&http, &FakeDns::default()).await, None, "{target}");
            assert_eq!(http.seen(), [WELL_KNOWN], "{target}: not followed");
        }
        let http = FakeProbe::default().answer(WELL_KNOWN, 302, None, b"");
        assert_eq!(lookup(&http, &FakeDns::default()).await, None);
    }

    #[tokio::test]
    async fn at_most_three_redirects_are_followed() {
        let hop = |n: usize| format!("https://example.org/hop{n}");
        let chain = |hops: usize| {
            let mut http = FakeProbe::default().answer(WELL_KNOWN, 302, Some(&hop(1)), b"");
            for n in 1..hops {
                http = http.answer(&hop(n), 302, Some(&hop(n + 1)), b"");
            }
            http.answer(&hop(hops), 401, None, b"")
        };
        let three = chain(3);
        let found = lookup(&three, &FakeDns::default()).await.expect("3 hops");
        assert_eq!(found.session_url, WELL_KNOWN);
        let four = chain(4);
        assert_eq!(lookup(&four, &FakeDns::default()).await, None);
        assert_eq!(four.seen().len(), 4, "the fourth redirect isn't followed");
    }

    #[tokio::test]
    async fn srv_alone_is_probed_at_its_target() {
        let dns = FakeDns::default().srv(
            "_jmap._tcp.example.org",
            &[srv_record(0, 1, 8443, "jmap.provider.net")],
        );
        let at = "https://jmap.provider.net:8443/.well-known/jmap";
        let http = FakeProbe::default().answer(at, 401, None, b"");
        let found = lookup(&http, &dns).await.expect("jmap");
        assert_eq!(found.session_url, at);
        assert_eq!(found.host, "jmap.provider.net:8443");
        assert_eq!(found.source, JmapSource::Srv);

        // The well-known answer wins over SRV.
        let both = FakeProbe::default()
            .answer(at, 401, None, b"")
            .answer(WELL_KNOWN, 401, None, b"");
        let found = lookup(&both, &dns).await.expect("jmap");
        assert_eq!(found.source, JmapSource::WellKnown);

        // An SRV target may redirect within its own site only.
        let away = FakeProbe::default().answer(at, 307, Some("https://example.org/s"), b"");
        assert_eq!(lookup(&away, &dns).await, None);
    }

    #[tokio::test]
    async fn srv_saying_no_service_offers_nothing() {
        for record in [
            srv_record(0, 0, 443, "."),
            srv_record(0, 1, 0, "jmap.example.org"),
        ] {
            let dns = FakeDns::default().srv("_jmap._tcp.example.org", &[record]);
            let http = FakeProbe::default();
            assert_eq!(lookup(&http, &dns).await, None);
            assert_eq!(http.seen(), [WELL_KNOWN], "no probe for the SRV");
        }
    }

    #[tokio::test]
    async fn srv_targets_are_tried_in_order_until_one_answers() {
        let dns = FakeDns::default().srv(
            "_jmap._tcp.example.org",
            &[
                srv_record(10, 1, 443, "backup.example.org"),
                srv_record(0, 1, 443, "down.example.org"),
            ],
        );
        let down = "https://down.example.org/.well-known/jmap";
        let backup = "https://backup.example.org/.well-known/jmap";
        let http = FakeProbe::default().answer(backup, 401, None, b"");
        let found = lookup(&http, &dns).await.expect("jmap");
        assert_eq!(found.session_url, backup);
        assert_eq!(found.host, "backup.example.org", "443 isn't shown");
        let seen = http.seen();
        let at = |u: &str| seen.iter().position(|s| s == u).expect(u);
        assert!(at(down) < at(backup), "{seen:?}");
    }

    /// Far enough that no test without a paused clock reaches it.
    fn far() -> Instant {
        Instant::now() + Duration::from_secs(3600)
    }

    #[tokio::test(start_paused = true)]
    async fn one_lookup_that_never_answers_keeps_what_the_other_found() {
        let at = "https://jmap.provider.net/.well-known/jmap";
        let dns = FakeDns::default().srv(
            "_jmap._tcp.example.org",
            &[srv_record(0, 1, 443, "jmap.provider.net")],
        );
        // The well-known answers; the SRV target hangs.
        let http = FakeProbe::default()
            .answer(WELL_KNOWN, 401, None, b"")
            .hang(at);
        let found = discover_jmap_with("ana@example.org", &http, &dns)
            .await
            .expect("well-known");
        assert_eq!(found.source, JmapSource::WellKnown);

        // The SRV target answers; the well-known hangs.
        let http = FakeProbe::default()
            .answer(at, 401, None, b"")
            .hang(WELL_KNOWN);
        let found = discover_jmap_with("ana@example.org", &http, &dns)
            .await
            .expect("srv");
        assert_eq!(found.source, JmapSource::Srv);
    }

    #[tokio::test]
    async fn a_suffix_domain_gets_no_well_known_probe() {
        // #1181, #1257: a stranger can claim a host there.
        for domain in [
            "herokuapp.com",
            "co.uk",
            "duckdns.org",
            // #1651: only the Public Suffix List names these.
            "github.io",
            "synology.me",
        ] {
            let http = FakeProbe::default();
            let dns = FakeDns::default();
            assert_eq!(lookup_jmap(domain, &http, &dns, far()).await.ok(), None);
            assert!(http.seen().is_empty(), "{domain}: {:?}", http.seen());
        }
    }

    #[test]
    fn same_site_rules() {
        assert!(same_site("example.org", "example.org"));
        assert!(same_site("example.org", "Mail.Example.org."));
        assert!(same_site("jmap.example.co.uk", "mail.example.co.uk"));
        assert!(!same_site("example.org", "example.net"));
        assert!(!same_site("example.org", "badexample.org"));
        // Two tenants of a hosting suffix are two owners.
        assert!(!same_site("a.herokuapp.com", "b.herokuapp.com"));
        // And of a private suffix only the Public Suffix List names (#1651).
        assert!(!same_site("a.pythonanywhere.com", "b.pythonanywhere.com"));
        assert!(!same_site("pythonanywhere.com", "b.pythonanywhere.com"));
        // Nor a tenant of a deeper private suffix under the origin (#1682
        // review); a plain name under it still is the origin's.
        assert!(!same_site("cosidns.de", "mallory.dyn.cosidns.de"));
        assert!(!same_site("cosidns.de", "dyn.cosidns.de"));
        assert!(!same_site(
            "fedoraproject.org",
            "evil.app.os.fedoraproject.org"
        ));
        assert!(same_site("fedoraproject.org", "jmap.os.fedoraproject.org"));
        assert!(!same_site(
            "mail.alice.pythonanywhere.com",
            "mallory.pythonanywhere.com"
        ));
        assert!(same_site(
            "mail.alice.pythonanywhere.com",
            "jmap.alice.pythonanywhere.com"
        ));
        assert!(!same_site("alice.dyn.cosidns.de", "mallory.dyn.cosidns.de"));
        assert!(same_site(
            "mail.example.cosidns.de",
            "jmap.example.cosidns.de"
        ));
        assert!(!same_site("a.github.io", "b.github.io"));
        assert!(same_site("alice.github.io", "jmap.alice.github.io"));
        assert!(!same_site("example.org", "192.0.2.1"));
        assert!(!same_site("example.org", ""));
    }

    #[tokio::test]
    async fn discovery_takes_the_address_and_never_sends_it() {
        let http = FakeProbe::default().answer(WELL_KNOWN, 401, None, b"");
        let dns = FakeDns::default();
        let found = discover_jmap_with("Alice.Smith@Example.org", &http, &dns)
            .await
            .expect("jmap");
        assert_eq!(found.session_url, WELL_KNOWN);
        let asked: Vec<String> = http
            .seen()
            .into_iter()
            .chain(dns.seen.lock().expect("lock").clone())
            .collect();
        assert!(!asked.is_empty());
        assert!(
            asked.iter().all(|a| !a.to_lowercase().contains("alice")),
            "{asked:?}"
        );
        assert!(
            http.seen().iter().all(|a| !a.starts_with("GET ")),
            "only probes"
        );

        assert_eq!(
            discover_jmap_with("not an address", &http, &dns).await,
            Err(DiscoveryError::InvalidEmail)
        );
        let none = FakeProbe::default();
        assert_eq!(
            discover_jmap_with("ana@example.org", &none, &dns).await,
            Err(DiscoveryError::NotFound)
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_server_that_never_answers_times_out_within_the_budget() {
        let http = FakeProbe::default().hang(WELL_KNOWN);
        let started = tokio::time::Instant::now();
        assert_eq!(
            discover_jmap_with("ana@example.org", &http, &FakeDns::default()).await,
            Err(DiscoveryError::Timeout)
        );
        assert!(started.elapsed() <= super::super::TOTAL_BUDGET + Duration::from_millis(1));
    }
}
