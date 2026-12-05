//! Automatic account setup (M1-15), as the apps see it: settings found from
//! the email address, for the user to confirm before `add_account_manual`.
//!
//! DNS lookups are made by the platform's own resolver through
//! [`PlatformDns`], so they go to the user's configured DNS server and
//! nowhere else; the core parses the raw answers. The ISPDB is a bundled
//! snapshot (ADR 0003), so it needs no network at all.

use std::future::Future;
use std::sync::Arc;

use mailcrane_core::account::autoconfig::{
    self as core, DiscoveredConfig, DiscoveredJmap, DiscoveryError, DnsResolver, JmapSource,
    RecordType,
};

use crate::account::{ConnectionSecurity, ServerConfig};

/// The platform's DNS resolver (Android: `DnsResolver.rawQuery`, API 29+).
///
/// `query` may block for a few seconds; the core calls it off the async
/// threads. It returns the whole DNS response message, or `null`/`nil` if
/// the lookup failed or isn't possible on this device.
#[uniffi::export(with_foreign)]
pub trait PlatformDns: Send + Sync {
    /// `record_type` is the DNS type number: 33 for SRV, 15 for MX.
    fn query(&self, name: String, record_type: u16) -> Option<Vec<u8>>;
}

/// Where found settings came from, to show the user.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum SettingsSource {
    /// The provider's autoconfig file on the user's own domain.
    Autoconfig,
    /// DNS SRV records for the user's domain.
    Srv,
    /// The autoconfig file of the provider that receives the domain's mail.
    MxAutoconfig,
    /// Mozilla's ISPDB, bundled in the app (ADR 0003).
    Ispdb,
}

/// One set of settings for the user to confirm.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct DiscoveredSettings {
    pub source: SettingsSource,
    /// The domain the settings came from.
    pub source_domain: String,
    pub provider_name: Option<String>,
    pub imap: ServerConfig,
    pub smtp: ServerConfig,
    pub username: String,
    /// Google handles this mail (a Google Workspace domain, say): setup
    /// offers Sign in with Google first (#906).
    #[uniffi(default = false)]
    pub handled_by_google: bool,
}

/// Why nothing was found. The app then offers manual setup.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error, uniffi::Error)]
pub enum DiscoverError {
    #[error("not an email address")]
    InvalidEmail,
    #[error("no settings found")]
    NotFound,
    #[error("timed out")]
    Timeout,
}

impl From<DiscoveryError> for DiscoverError {
    fn from(e: DiscoveryError) -> Self {
        match e {
            DiscoveryError::InvalidEmail => Self::InvalidEmail,
            DiscoveryError::NotFound => Self::NotFound,
            DiscoveryError::Timeout => Self::Timeout,
        }
    }
}

fn server(c: mailcrane_core::account::setup::ServerConfig) -> ServerConfig {
    ServerConfig {
        host: c.host,
        port: c.port,
        security: match c.security {
            mailcrane_core::account::setup::Security::Tls => ConnectionSecurity::Tls,
            mailcrane_core::account::setup::Security::StartTls => ConnectionSecurity::StartTls,
        },
    }
}

impl From<DiscoveredConfig> for DiscoveredSettings {
    fn from(c: DiscoveredConfig) -> Self {
        let handled_by_google = c.handled_by_google();
        Self {
            handled_by_google,
            source: match c.source {
                core::Source::Autoconfig => SettingsSource::Autoconfig,
                core::Source::Srv => SettingsSource::Srv,
                core::Source::MxAutoconfig => SettingsSource::MxAutoconfig,
                core::Source::Ispdb => SettingsSource::Ispdb,
            },
            source_domain: c.source_domain,
            provider_name: c.provider_name,
            imap: server(c.imap),
            smtp: server(c.smtp),
            username: c.username,
        }
    }
}

/// Where a JMAP server was found (#1652).
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum JmapSettingsSource {
    /// `/.well-known/jmap` on the address's own domain.
    WellKnown,
    /// The domain's `_jmap._tcp` SRV record.
    Srv,
}

/// A JMAP server found from the address, for the user to confirm: setup
/// puts `session_url` in the JMAP server field and logs in with
/// `add_account_jmap` as for one typed by hand.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct DiscoveredJmapSettings {
    pub session_url: String,
    /// The host to show before any password is sent.
    pub host: String,
    pub source: JmapSettingsSource,
}

impl From<DiscoveredJmap> for DiscoveredJmapSettings {
    fn from(j: DiscoveredJmap) -> Self {
        Self {
            session_url: j.session_url,
            host: j.host,
            source: match j.source {
                JmapSource::WellKnown => JmapSettingsSource::WellKnown,
                JmapSource::Srv => JmapSettingsSource::Srv,
            },
        }
    }
}

/// Adapts the platform's blocking resolver to the core's async trait.
pub(crate) struct ForeignDns(pub(crate) Option<Arc<dyn PlatformDns>>);

impl DnsResolver for ForeignDns {
    fn query(&self, name: &str, rtype: RecordType) -> impl Future<Output = Option<Vec<u8>>> + Send {
        let dns = self.0.clone();
        let name = name.to_owned();
        async move {
            let dns = dns?;
            tokio::task::spawn_blocking(move || dns.query(name, rtype.code()))
                .await
                .ok()
                .flatten()
                // A DNS message over UDP or TCP is at most 64 KiB.
                .filter(|m| m.len() <= 65_535)
        }
    }
}

/// Looks for settings for `email`, most trusted first, within 20 seconds.
/// `dns` is the platform's resolver, or `null`/`nil` where raw DNS queries
/// aren't available (then only the autoconfig files are tried). The
/// address itself is never sent anywhere.
#[uniffi::export(async_runtime = "tokio")]
pub async fn discover_settings(
    email: String,
    dns: Option<Arc<dyn PlatformDns>>,
) -> Result<Vec<DiscoveredSettings>, DiscoverError> {
    crate::worker::on_worker_thread(move || async move {
        let found = core::discover(&email, &ForeignDns(dns)).await?;
        Ok(found.into_iter().map(Into::into).collect())
    })
    .await
    .unwrap_or(Err(DiscoverError::Timeout))
}

/// Looks for a JMAP server for `email`'s domain (#1652): its
/// `/.well-known/jmap`, asked without credentials, and its `_jmap._tcp` SRV
/// record, within 20 seconds. `null`/`nil` when there is none, it took too
/// long or `email` isn't an address. Apps run it next to
/// [`discover_settings`] and offer JMAP first. The address itself is never
/// sent anywhere.
#[uniffi::export(async_runtime = "tokio")]
pub async fn discover_jmap(
    email: String,
    dns: Option<Arc<dyn PlatformDns>>,
) -> Option<DiscoveredJmapSettings> {
    crate::worker::on_worker_thread(move || async move {
        core::discover_jmap(&email, &ForeignDns(dns))
            .await
            .ok()
            .map(Into::into)
    })
    .await
    .flatten()
}

#[cfg(test)]
mod tests {
    use super::*;
    use mailcrane_core::account::autoconfig::{
        discover_jmap_with, discover_with, FetchError, HttpFetcher, Probe,
    };
    use std::sync::Mutex;

    struct NoHttp;
    impl HttpFetcher for NoHttp {
        fn get(&self, _: &url::Url) -> impl Future<Output = Result<Vec<u8>, FetchError>> + Send {
            std::future::ready(Err(FetchError::NotFound))
        }
    }

    /// Answers SRV for `_imaps` and `_submissions` with one record each.
    struct SrvDns(Mutex<Vec<(String, u16)>>);

    fn name(out: &mut Vec<u8>, n: &str) {
        for label in n.split('.') {
            out.push(u8::try_from(label.len()).expect("short"));
            out.extend_from_slice(label.as_bytes());
        }
        out.push(0);
    }

    fn srv_answer(qname: &str, port: u16, target: &str) -> Vec<u8> {
        let mut m = vec![0, 1, 0x81, 0x80, 0, 1, 0, 1, 0, 0, 0, 0];
        name(&mut m, qname);
        m.extend_from_slice(&[0, 33, 0, 1, 0xC0, 12, 0, 33, 0, 1, 0, 0, 0, 60]);
        let mut rd = vec![0, 0, 0, 1];
        rd.extend_from_slice(&port.to_be_bytes());
        name(&mut rd, target);
        m.extend_from_slice(&u16::try_from(rd.len()).expect("small").to_be_bytes());
        m.extend_from_slice(&rd);
        m
    }

    impl PlatformDns for SrvDns {
        fn query(&self, name: String, record_type: u16) -> Option<Vec<u8>> {
            self.0
                .lock()
                .expect("lock")
                .push((name.clone(), record_type));
            match name.as_str() {
                "_imaps._tcp.example.org" => Some(srv_answer(&name, 993, "imap.example.org")),
                "_submissions._tcp.example.org" => Some(srv_answer(&name, 465, "smtp.example.org")),
                "_jmap._tcp.example.org" => Some(srv_answer(&name, 443, "jmap.example.org")),
                _ => None,
            }
        }
    }

    #[tokio::test]
    async fn the_platform_resolver_feeds_srv_discovery() {
        let platform = Arc::new(SrvDns(Mutex::new(Vec::new())));
        let dns = ForeignDns(Some(platform.clone()));
        let found = discover_with("ana@example.org", &NoHttp, &dns)
            .await
            .expect("found");
        let settings: DiscoveredSettings = found.into_iter().next().expect("one").into();
        assert_eq!(settings.source, SettingsSource::Srv);
        assert_eq!(settings.imap.host, "imap.example.org");
        assert_eq!(settings.imap.security, ConnectionSecurity::Tls);
        assert_eq!(settings.smtp.port, 465);
        assert_eq!(settings.username, "ana@example.org");
        let asked = platform.0.lock().expect("lock").clone();
        assert!(asked.iter().all(|(_, t)| *t == 33 || *t == 15));
        assert!(asked.iter().all(|(n, _)| !n.contains("ana")), "{asked:?}");
    }

    #[tokio::test]
    async fn no_resolver_and_a_bad_address() {
        assert_eq!(
            discover_settings("not an address".into(), None).await,
            Err(DiscoverError::InvalidEmail)
        );
        let none = ForeignDns(None);
        assert_eq!(none.query("example.org", RecordType::Mx).await, None);
    }

    /// Answers every probe with a 401, as a JMAP session resource does.
    struct LockedJmap(Mutex<Vec<String>>);
    impl HttpFetcher for LockedJmap {
        fn get(&self, _: &url::Url) -> impl Future<Output = Result<Vec<u8>, FetchError>> + Send {
            std::future::ready(Err(FetchError::NotFound))
        }
        fn probe(&self, url: &url::Url) -> impl Future<Output = Result<Probe, FetchError>> + Send {
            self.0.lock().expect("lock").push(url.to_string());
            let only_srv = url.host_str() == Some("jmap.example.org");
            std::future::ready(if only_srv {
                Ok(Probe {
                    status: 401,
                    location: None,
                    body: Vec::new(),
                })
            } else {
                Err(FetchError::NotFound)
            })
        }
    }

    #[tokio::test]
    async fn the_platform_resolver_feeds_jmap_srv_discovery() {
        let platform = Arc::new(SrvDns(Mutex::new(Vec::new())));
        let dns = ForeignDns(Some(platform.clone()));
        let http = LockedJmap(Mutex::new(Vec::new()));
        let found: DiscoveredJmapSettings = discover_jmap_with("ana@example.org", &http, &dns)
            .await
            .expect("found")
            .into();
        assert_eq!(found.source, JmapSettingsSource::Srv);
        assert_eq!(found.host, "jmap.example.org");
        assert_eq!(
            found.session_url,
            "https://jmap.example.org/.well-known/jmap"
        );
        let asked = platform.0.lock().expect("lock").clone();
        assert!(
            asked.contains(&("_jmap._tcp.example.org".to_owned(), 33)),
            "{asked:?}"
        );
        let probed = http.0.lock().expect("lock").clone();
        assert!(probed.iter().all(|u| !u.contains("ana")), "{probed:?}");
    }

    #[tokio::test]
    async fn no_jmap_for_a_bad_address() {
        assert_eq!(discover_jmap("not an address".into(), None).await, None);
    }
}
