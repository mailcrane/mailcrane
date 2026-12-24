//! HTTPS for JMAP: one request per connection over rustls with the platform
//! verifier, a size limit on every response, a timeout on everything, and
//! redirects followed only for session discovery (RFC 8620 §2.2).

use crate::JmapError;
use http_body_util::{BodyExt, Full, Limited};
use hyper::body::Bytes;
use hyper::{Method, Request};
use hyper_util::rt::TokioIo;
use rustls::pki_types::{CertificateDer, ServerName};
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::TcpStream;

tokio::task_local! {
    /// Where the requests of [`counting_reads`]' future add the bytes they
    /// read (#2340).
    static RECEIVED: Arc<AtomicU64>;
}

/// Runs `fut`, adding every byte its requests read from a server (TLS
/// handshake, headers and body) to `received`, as they arrive (#2340). A
/// caller can watch the count to tell a server that is slow but still
/// sending from one that went silent, and give up on silence sooner than
/// [`ClientConfig::timeout`]. Requests outside it count nothing.
pub async fn counting_reads<F: Future>(received: Arc<AtomicU64>, fut: F) -> F::Output {
    RECEIVED.scope(received, fut).await
}

/// A stream that adds the bytes read through it to a shared count.
struct Counted<S> {
    inner: S,
    received: Option<Arc<AtomicU64>>,
}

impl<S: AsyncRead + Unpin> AsyncRead for Counted<S> {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        let this = self.get_mut();
        let before = buf.filled().len();
        let polled = Pin::new(&mut this.inner).poll_read(cx, buf);
        if let Some(received) = &this.received {
            let read = buf.filled().len().saturating_sub(before);
            received.fetch_add(u64::try_from(read).unwrap_or(u64::MAX), Ordering::Relaxed);
        }
        polled
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for Counted<S> {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        Pin::new(&mut self.get_mut().inner).poll_write(cx, buf)
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.get_mut().inner).poll_flush(cx)
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.get_mut().inner).poll_shutdown(cx)
    }
}

/// Largest blob download accepted (RFC 8620 §2 lets servers state limits;
/// this is ours for reading): a raw message, kept as bytes for
/// `mailcrane-mime` and never parsed into a JSON tree, so the same 32 MiB as
/// the IMAP and PGP/S/MIME message limits. A JSON answer has a much smaller
/// cap of its own (#1519): [`crate::request::MAX_CALL_RESPONSE_BYTES`],
/// [`crate::session::MAX_SESSION_BYTES`] and the upload answer's.
pub const MAX_RESPONSE_BYTES: usize = 32 * 1024 * 1024;

/// Most redirects followed while discovering the session.
const MAX_REDIRECTS: usize = 3;

/// How to authenticate. `Debug` never shows the secret, and it's wiped from
/// memory when dropped (#521), clones included.
#[derive(Clone, PartialEq, Eq)]
pub enum Auth {
    /// HTTP Basic with an app password (RFC 7617).
    Basic { username: String, password: String },
    /// A bearer token (RFC 6750).
    Bearer(String),
}

impl std::fmt::Debug for Auth {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Basic { username, .. } => f
                .debug_struct("Basic")
                .field("username", username)
                .finish_non_exhaustive(),
            Self::Bearer(_) => f.write_str("Bearer(..)"),
        }
    }
}

impl Drop for Auth {
    fn drop(&mut self) {
        self.wipe();
    }
}

impl Auth {
    /// Wipes the password or token, as dropping does.
    fn wipe(&mut self) {
        use zeroize::Zeroize;
        match self {
            Self::Basic { password, .. } => password.zeroize(),
            Self::Bearer(token) => token.zeroize(),
        }
    }
}

impl Auth {
    /// The `Authorization` value, built in buffers sized up front (so none
    /// grows and leaves a copy behind) and wiped when dropped (#521).
    fn header(&self) -> zeroize::Zeroizing<String> {
        let joined = |parts: &[&str]| {
            let mut out =
                zeroize::Zeroizing::new(String::with_capacity(parts.iter().map(|p| p.len()).sum()));
            for part in parts {
                out.push_str(part);
            }
            out
        };
        match self {
            Self::Basic { username, password } => {
                let pair = joined(&[username, ":", password]);
                let encoded = zeroize::Zeroizing::new(base64(pair.as_bytes()));
                joined(&["Basic ", &encoded])
            }
            Self::Bearer(token) => joined(&["Bearer ", token]),
        }
    }
}

/// Connection settings.
#[derive(Clone)]
pub struct ClientConfig {
    /// Limit for each request, connect to last byte.
    pub timeout: Duration,
    /// Extra trusted root certificates (DER), for tests. They add trust;
    /// they can't turn checking off.
    pub extra_roots: Vec<Vec<u8>>,
}

impl Default for ClientConfig {
    fn default() -> Self {
        Self {
            timeout: Duration::from_secs(30),
            extra_roots: Vec::new(),
        }
    }
}

impl std::fmt::Debug for ClientConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ClientConfig")
            .field("timeout", &self.timeout)
            .field("extra_roots", &self.extra_roots.len())
            .finish()
    }
}

fn tls_config(extra_roots: &[Vec<u8>]) -> Result<Arc<rustls::ClientConfig>, JmapError> {
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let roots = extra_roots
        .iter()
        .map(|der| CertificateDer::from(der.clone()));
    #[cfg(not(target_os = "android"))]
    let verifier =
        rustls_platform_verifier::Verifier::new_with_extra_roots(roots, provider.clone())
            .map_err(|_| JmapError::Tls)?;
    #[cfg(target_os = "android")]
    let verifier = {
        let _ = roots;
        rustls_platform_verifier::Verifier::new(provider.clone()).map_err(|_| JmapError::Tls)?
    };
    let mut config = rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|_| JmapError::Tls)?
        // Bring-your-own verifier; the platform verifier checks everything.
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(verifier))
        .with_no_client_auth();
    config.alpn_protocols = vec![b"http/1.1".to_vec()];
    Ok(Arc::new(config))
}

/// A response: status and body.
pub(crate) struct Response {
    pub status: u16,
    pub location: Option<String>,
    /// The `WWW-Authenticate` challenges offer the `Bearer` scheme (RFC 6750
    /// §3) and not `Basic` (RFC 7617 §2): the server takes only API tokens
    /// (#1194). A server offering both refused the password itself.
    pub wants_token: bool,
    pub body: Vec<u8>,
}

/// One request. Only `https:` URLs; the body (if any) is sent as JSON. An
/// answer longer than `limit` bytes is [`JmapError::TooLarge`]: refused on
/// its `Content-Length` before any of the body is read, otherwise as soon as
/// the bytes read pass `limit` (a chunked answer that keeps sending). Each
/// caller passes the cap for what that answer may honestly hold (#1519).
/// The body is counted as it comes off the wire: no `Accept-Encoding` is
/// sent and nothing is decompressed, so a compressed answer can't grow past
/// the cap after the check.
pub(crate) async fn send(
    method: Method,
    url: &url::Url,
    auth: Option<&Auth>,
    body: Option<(Vec<u8>, &str)>,
    config: &ClientConfig,
    limit: usize,
) -> Result<Response, JmapError> {
    tokio::time::timeout(
        config.timeout,
        send_inner(method, url, auth, body, config, limit),
    )
    .await
    .map_err(|_| JmapError::Timeout)?
}

async fn send_inner(
    method: Method,
    url: &url::Url,
    auth: Option<&Auth>,
    body: Option<(Vec<u8>, &str)>,
    config: &ClientConfig,
    limit: usize,
) -> Result<Response, JmapError> {
    let mut live = open(url, config).await?;
    exchange(&mut live.sender, method, url, auth, body, limit).await
}

/// One open HTTPS connection to a server, with the task that drives it.
/// Dropping it ends the task and closes the connection.
struct Live {
    sender: hyper::client::conn::http1::SendRequest<Full<Bytes>>,
    driver: tokio::task::JoinHandle<()>,
    /// The origin it was opened to: host and port.
    origin: (String, u16),
    /// When its last answer was read to the end: how long it has sat idle.
    last_used: std::time::Instant,
}

impl Drop for Live {
    fn drop(&mut self) {
        self.driver.abort();
    }
}

/// The origin (host and port) of an `https:` URL, as a connection is bound
/// to it.
fn origin_of(url: &url::Url) -> Result<(String, u16), JmapError> {
    if url.scheme() != "https" {
        return Err(JmapError::InvalidUrl);
    }
    let host = url.host_str().ok_or(JmapError::InvalidUrl)?;
    let port = url.port_or_known_default().ok_or(JmapError::InvalidUrl)?;
    Ok((host.to_ascii_lowercase(), port))
}

/// Connects to `url`'s origin: TCP, TLS and the HTTP/1.1 handshake.
async fn open(url: &url::Url, config: &ClientConfig) -> Result<Live, JmapError> {
    let origin = origin_of(url)?;
    let host = url.host_str().ok_or(JmapError::InvalidUrl)?;
    let bare = host
        .trim_start_matches('[')
        .trim_end_matches(']')
        .to_owned();
    let name = ServerName::try_from(bare.clone()).map_err(|_| JmapError::InvalidUrl)?;
    // Taken here, in the caller's task: the connection's driver below runs
    // in a task of its own, outside `counting_reads`' scope.
    let received = RECEIVED.try_with(Arc::clone).ok();
    let tcp = TcpStream::connect((bare.as_str(), origin.1))
        .await
        .map_err(|_| JmapError::Network)?;
    let tcp = Counted {
        inner: tcp,
        received,
    };
    let tls = tokio_rustls::TlsConnector::from(tls_config(&config.extra_roots)?)
        .connect(name, tcp)
        .await
        .map_err(|_| JmapError::Tls)?;
    let (sender, conn) = hyper::client::conn::http1::handshake(TokioIo::new(tls))
        .await
        .map_err(|_| JmapError::Network)?;
    let driver = tokio::spawn(async move {
        let _ = conn.await;
    });
    Ok(Live {
        sender,
        driver,
        origin,
        last_used: std::time::Instant::now(),
    })
}

/// One request and its answer on an open connection, as [`send`] documents.
async fn exchange(
    sender: &mut hyper::client::conn::http1::SendRequest<Full<Bytes>>,
    method: Method,
    url: &url::Url,
    auth: Option<&Auth>,
    body: Option<(Vec<u8>, &str)>,
    limit: usize,
) -> Result<Response, JmapError> {
    let host = url.host_str().ok_or(JmapError::InvalidUrl)?;
    let mut target = url.path().to_owned();
    if let Some(q) = url.query() {
        target.push('?');
        target.push_str(q);
    }
    let host_header = match url.port() {
        Some(p) => format!("{host}:{p}"),
        None => host.to_owned(),
    };
    let mut builder = Request::builder()
        .method(method)
        .uri(target)
        .header(hyper::header::HOST, host_header)
        .header(hyper::header::ACCEPT, "application/json");
    if let Some(a) = auth {
        // hyper keeps its own copy of the value, out of our reach to wipe;
        // marked sensitive, so hyper never logs or compresses it (#521).
        let header = a.header();
        let mut value =
            hyper::header::HeaderValue::from_str(&header).map_err(|_| JmapError::Unauthorized)?;
        value.set_sensitive(true);
        builder = builder.header(hyper::header::AUTHORIZATION, value);
    }
    let bytes = match body {
        Some((bytes, content_type)) => {
            builder = builder.header(hyper::header::CONTENT_TYPE, content_type);
            bytes
        }
        None => Vec::new(),
    };
    let request = builder
        .body(Full::new(Bytes::from(bytes)))
        .map_err(|_| JmapError::InvalidUrl)?;
    let response = sender
        .send_request(request)
        .await
        .map_err(|_| JmapError::Network)?;
    let status = response.status().as_u16();
    let location = response
        .headers()
        .get(hyper::header::LOCATION)
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    let wants_token = wants_token(
        response
            .headers()
            .get_all(hyper::header::WWW_AUTHENTICATE)
            .iter()
            .filter_map(|v| v.to_str().ok()),
    );
    // Only a success's body is ever read by a caller: any other answer is
    // returned by its status alone, its body unread, so a large error page
    // is reported as what it is and not as an answer over the cap (#1519
    // self-review).
    if !(200..=299).contains(&status) {
        return Ok(Response {
            status,
            location,
            wants_token,
            body: Vec::new(),
        });
    }
    // A `Content-Length` (RFC 9112 §6.3) over the cap: refused before any
    // of the body is read (#1519).
    if hyper::body::Body::size_hint(response.body()).lower() > limit as u64 {
        return Err(JmapError::TooLarge);
    }
    let collected = Limited::new(response.into_body(), limit)
        .collect()
        .await
        .map_err(|e| {
            if e.downcast_ref::<http_body_util::LengthLimitError>()
                .is_some()
            {
                JmapError::TooLarge
            } else {
                JmapError::Network
            }
        })?;
    Ok(Response {
        status,
        location,
        wants_token,
        // Moved out of the collected `Bytes`, not copied, when it is the
        // only owner (one chunk).
        body: Vec::from(collected.to_bytes()),
    })
}

/// One HTTPS connection kept for several requests (#2458): HTTP/1.1
/// keep-alive (RFC 9112 §9.3; the client offers only `http/1.1` in ALPN, so
/// there is no HTTP/2 stream to reuse). It is opened by the first request
/// and bound to that request's origin (host and port): a request to
/// another origin never goes over it, and gets a connection of its own
/// that replaces it, so `Authorization` goes only to the host its caller
/// named. Every error, timeout, over-cap or non-success answer drops the
/// connection, and so does a server's close; the next request opens a new
/// one. Dropping the handle closes the connection.
///
/// The bytes a request reads are counted into the [`counting_reads`] scope
/// the connection was opened in.
#[derive(Default)]
pub struct JmapConn {
    live: tokio::sync::Mutex<Option<Live>>,
    /// How long a connection may sit idle and still be reused; `None` is
    /// [`IDLE_LIMIT`].
    idle_limit: Option<std::time::Duration>,
}

/// How long a kept connection may sit idle and still be reused (#2458
/// review). The network can drop a connection without a close or a reset
/// (a NAT entry that timed out, a switch from Wi-Fi to mobile data), and
/// `ready()` can't tell: the next request would wait out the whole request
/// timeout on a dead socket, and a timeout is not retried. A connection
/// idle longer than this is closed and a new one opened, as a call with
/// no kept connection does. The calls of one run follow each other within
/// seconds, so a live run keeps its connection.
const IDLE_LIMIT: std::time::Duration = std::time::Duration::from_secs(5);

impl JmapConn {
    /// A handle with no connection yet.
    pub fn new() -> Self {
        Self::default()
    }

    /// A handle that reuses a connection idle for at most `limit` (tests).
    #[doc(hidden)]
    pub fn with_idle_limit(limit: std::time::Duration) -> Self {
        Self {
            live: tokio::sync::Mutex::default(),
            idle_limit: Some(limit),
        }
    }
}

/// [`send`] over `conn`'s connection, opening one when it has none or the
/// server closed it. A request that fails on a connection already used (the
/// server closed it between requests, as keep-alive allows, RFC 9112 §9.8)
/// is sent once more on a new connection: only for requests that are safe
/// to repeat, such as the read-only `Email/get`. The one timeout covers
/// both tries.
pub(crate) async fn send_on(
    conn: &JmapConn,
    method: Method,
    url: &url::Url,
    auth: Option<&Auth>,
    body: Option<(Vec<u8>, &str)>,
    config: &ClientConfig,
    limit: usize,
) -> Result<Response, JmapError> {
    tokio::time::timeout(
        config.timeout,
        send_on_inner(conn, method, url, auth, body, config, limit),
    )
    .await
    .map_err(|_| {
        // The request may be half-way: the connection it was on is dropped
        // with the cancelled future, and the slot stays empty.
        JmapError::Timeout
    })?
}

async fn send_on_inner(
    conn: &JmapConn,
    method: Method,
    url: &url::Url,
    auth: Option<&Auth>,
    body: Option<(Vec<u8>, &str)>,
    config: &ClientConfig,
    limit: usize,
) -> Result<Response, JmapError> {
    let origin = origin_of(url)?;
    let mut slot = conn.live.lock().await;
    // Another origin's connection is never reused.
    if slot.as_ref().is_some_and(|l| l.origin != origin) {
        *slot = None;
    }
    let mut reused = false;
    // One idle for long may be dead without the socket saying so.
    let idle_max = conn.idle_limit.unwrap_or(IDLE_LIMIT);
    if slot
        .as_ref()
        .is_some_and(|l| l.last_used.elapsed() > idle_max)
    {
        *slot = None;
    }
    if let Some(live) = slot.as_mut() {
        if live.sender.ready().await.is_ok() {
            reused = true;
        } else {
            *slot = None;
        }
    }
    let mut live = match slot.take() {
        Some(live) => live,
        None => open(url, config).await?,
    };
    let (again, content_type) = match &body {
        Some((bytes, content_type)) if reused => (Some(bytes.clone()), *content_type),
        _ => (None, ""),
    };
    let first = exchange(&mut live.sender, method.clone(), url, auth, body, limit).await;
    let result = match first {
        Err(JmapError::Network) if reused => {
            // The server closed an idle connection: once more on a new one.
            drop(live);
            live = open(url, config).await?;
            let body = again.map(|bytes| (bytes, content_type));
            exchange(&mut live.sender, method, url, auth, body, limit).await
        }
        other => other,
    };
    // Kept only after an answer that left the connection in order.
    if matches!(&result, Ok(r) if (200..=299).contains(&r.status)) {
        live.last_used = std::time::Instant::now();
        *slot = Some(live);
    }
    result
}

/// Whether the `WWW-Authenticate` values name the `Bearer` scheme among
/// their challenges and not `Basic` (RFC 9110 §11.6.1: a comma-separated
/// list, each challenge a scheme token, then its parameters; schemes are
/// case-insensitive, §11.1). Commas inside quoted parameters don't split
/// (see [`unquoted_parts`]).
fn wants_token<'a>(values: impl IntoIterator<Item = &'a str>) -> bool {
    let (mut bearer, mut basic) = (false, false);
    for value in values {
        for part in unquoted_parts(value) {
            let scheme = part.trim_start().split([' ', '\t']).next().unwrap_or("");
            bearer |= scheme.eq_ignore_ascii_case("bearer");
            basic |= scheme.eq_ignore_ascii_case("basic");
        }
    }
    bearer && !basic
}

/// `value` split at the commas outside quoted strings, so a comma inside a
/// parameter (`error_description="no, Basic is off"`) never starts a
/// scheme (RFC 9110 §5.6.4, #1194 review).
fn unquoted_parts(value: &str) -> Vec<&str> {
    let (mut parts, mut start, mut quoted, mut escaped) = (Vec::new(), 0, false, false);
    for (i, c) in value.char_indices() {
        match c {
            _ if escaped => escaped = false,
            '\\' if quoted => escaped = true,
            '"' => quoted = !quoted,
            ',' if !quoted => {
                parts.push(&value[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    if quoted {
        // An unclosed quote: split at every comma, so a `Basic` after it
        // is still seen and a password is never taken for token-only.
        return value.split(',').collect();
    }
    parts.push(&value[start..]);
    parts
}

/// Whether a request to `to` may carry the credentials the user gave for
/// `entered`, the session URL they typed (#1172, the lead's rule in
/// comment 7275312484), whichever redirect or session field named `to`:
///
/// 1. `to` is the entered host or a subdomain of it, unless the entered
///    host is itself a public suffix by our own lists
///    ([`crate::org::is_hand_listed_suffix`]: `co.uk`, `herokuapp.com`, a
///    generic second label such as `org.de`, #1695, or a name below a
///    nested hosting suffix, `x.a.run.app`) or by the bundled Public Suffix
///    List (`pythonanywhere.com`, #1678), which matches only itself
///    (#1191); and `to` isn't
///    under a deeper suffix of the list (`alice.app.os.fedoraproject.org`
///    for an entered `fedoraproject.org`): its registrable domain by the
///    list is the entered host or above it; or
/// 2. both have the same site ([`site`]), a registrable domain whose public
///    suffix we positively know ([`crate::org::known_registrable_domain`]),
///    or the list's own when it names a deeper suffix: `jmap.example.com`
///    and `api.example.com`, but never `a.biz.pl` and `b.biz.pl`, nor two
///    names under any suffix we don't know, nor two tenants of a shared
///    hosting suffix (`alice.herokuapp.com` and `mallory.herokuapp.com`,
///    #1191, or `alice.pythonanywhere.com` and `evil.pythonanywhere.com`,
///    #1678), nor a tenant's parent under a hand-listed hosting suffix
///    (`api.alice.pages.dev` doesn't cover `alice.pages.dev`: the hand list
///    knows only `pages.dev`, and a tenant may nest deeper, #1191). Under a
///    suffix only the list names, the tenant's parent is its registrable
///    domain by the list, so `api.alice.pythonanywhere.com` and
///    `alice.pythonanywhere.com` are one site: both belong to that tenant.
///
/// and, in both cases, `to` has the same effective port as `entered`
/// ([`url::Url::port_or_known_default`], so `https://example.com/` and
/// `https://example.com:443/` match): another port on the same host may be
/// another tenant's or another service's (#1189). A self-hosted server that
/// redirects to another port fails closed with `InvalidUrl`; the user can
/// enter the session URL with its port instead.
///
/// Anything else, and anything that doesn't parse, gets no credentials. An
/// IP address matches only itself. A provider's known separate blob host
/// goes through a named [`ServerQuirk`] ([`sends_blob_credentials`]).
pub(crate) fn sends_credentials(entered: &url::Url, to: &url::Url) -> bool {
    // RFC 3986 §3.2.3: an omitted port means the scheme's default. A scheme
    // with no known default has no port to compare, so it fails closed.
    match (entered.port_or_known_default(), to.port_or_known_default()) {
        (Some(e), Some(t)) if e == t => {}
        _ => return false,
    }
    match (entered.host(), to.host()) {
        (Some(url::Host::Domain(e)), Some(url::Host::Domain(t))) => {
            // `url` lowercases domains; a final dot names the same host.
            let e = e.strip_suffix('.').unwrap_or(e);
            let t = t.strip_suffix('.').unwrap_or(t);
            if e.is_empty() || t.is_empty() {
                return false;
            }
            if t == e {
                return true;
            }
            // An entered public suffix (`co.uk`, `herokuapp.com`, or one
            // only the Public Suffix List names, `pythonanywhere.com`,
            // #1678) covers only itself, never every name below it; nor does
            // a host below a nested hosting suffix, where a tenant may start
            // deeper (`s3.us-east-1.amazonaws.com`, #1191).
            let exact_only = crate::org::is_hand_listed_suffix(e) || psl_site_labels(e).is_none();
            // Below the entered host, but not below a deeper suffix the list
            // names (#1682 review): `to`'s registrable domain by the list
            // has no more labels than the entered host.
            let under = !exact_only
                && t.strip_suffix(e).is_some_and(|rest| rest.ends_with('.'))
                && psl_site_labels(t).is_some_and(|k| k <= e.split('.').count());
            under || site(e).is_some_and(|s| site(t) == Some(s))
        }
        (Some(e), Some(t)) => e == t,
        _ => false,
    }
}

/// How many labels `host`'s registrable domain has by the bundled Public
/// Suffix List (#1678): its public suffix and one label more. `None` when
/// `host` is a public suffix itself (`pythonanywhere.com`, `foo.ck`) or
/// the list can't read it, so it fails closed. A single-label name
/// (`localhost`, an intranet `mail`) is a suffix by the list's default
/// rule, so it covers only itself. The first call parses the bundled list
/// once per process (a `OnceLock` in psl.rs), on whichever thread asks.
fn psl_site_labels(host: &str) -> Option<usize> {
    let n = host.split('.').count();
    let k = crate::psl::public_suffix_len(host)?;
    (k < n).then_some(k.saturating_add(1))
}

/// The one owner of `host` for sharing credentials between siblings: its
/// registrable domain under a suffix we positively know
/// ([`crate::org::known_registrable_domain`]), or the Public Suffix List's
/// when the list names a deeper suffix below it (`alice.pythonanywhere.com`
/// for `jmap.alice.pythonanywhere.com`, `alice.dyn.cosidns.de`). `None`
/// when we don't know the suffix, or `host` is a suffix of the list itself.
/// `None` too when the hand registrable domain is itself a suffix by our
/// own lists (a generic second label, `org.de`, `com.nl`, #1695) and the
/// list names no tenant below it; where it does (`co.nl` is in the list,
/// so `alice.co.nl` is a site), the list's answer stands, as for
/// `pythonanywhere.com` (#1678).
///
/// Close to `mailcrane-core`'s `mx::site` (#1651), which this crate can't
/// depend on: both read [`crate::org::is_hand_listed_suffix`] and the
/// bundled list, and both refuse siblings under `org.de`. `mx::site` is
/// stricter under a generic second label the list also names (it refuses
/// `jmap.alice.co.nl` and `api.alice.co.nl`), and asks the list through
/// `auth::org_domain`; a change to either needs the other checked by hand.
fn site(host: &str) -> Option<String> {
    let hand = crate::org::known_registrable_domain(host)?;
    let listed = psl_site_labels(host)?;
    let hand_labels = hand.split('.').count();
    // `org.de`: a registrable domain by the TLD lists, but a generic second
    // label, so a suffix (#1695); the list knows no tenant boundary below.
    if crate::org::is_hand_listed_suffix(&hand) && listed <= hand_labels {
        return None;
    }
    let labels: Vec<&str> = host.split('.').collect();
    let take = listed.max(hand_labels);
    Some(labels.get(labels.len().checked_sub(take)?..)?.join("."))
}

/// A known provider behaviour the client has to work around, named so code
/// and tests can refer to it (AGENTS.md §7).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServerQuirk {
    /// Fastmail's session names `www.fastmailusercontent.com` for blob
    /// downloads, a separate domain from the `fastmail.com` hosts the user
    /// signs in to, so download and upload templates may go there too
    /// (#1172).
    FastmailUserContent,
}

impl ServerQuirk {
    /// The quirks of the server the user entered.
    pub fn detect(entered: &url::Url) -> Vec<ServerQuirk> {
        let mut quirks = Vec::new();
        let fastmail = url::Url::parse("https://fastmail.com/").ok();
        if fastmail.is_some_and(|f| sends_credentials(&f, entered)) {
            quirks.push(ServerQuirk::FastmailUserContent);
        }
        quirks
    }

    /// The extra host (and its subdomains) that blob templates may name.
    fn blob_host(self) -> &'static str {
        match self {
            ServerQuirk::FastmailUserContent => "https://fastmailusercontent.com/",
        }
    }
}

/// Whether a download or upload template's URL may carry the credentials:
/// as [`sends_credentials`], or on a blob host that one of the entered
/// server's [`ServerQuirk`]s names.
pub(crate) fn sends_blob_credentials(entered: &url::Url, to: &url::Url) -> bool {
    sends_credentials(entered, to)
        || ServerQuirk::detect(entered)
            .into_iter()
            .any(|q| url::Url::parse(q.blob_host()).is_ok_and(|host| sends_credentials(&host, to)))
}

/// A GET that follows up to three redirects to other `https:` URLs. Each hop
/// is checked against `url`, the one the user entered, never against the
/// previous hop: the credentials go along only where [`sends_credentials`]
/// allows (#1172). A hop that got no credentials may only redirect: its
/// session would be unauthenticated (RFC 8620 §2 requires authentication),
/// and its 401 or 403 says nothing about the user's password, so either is
/// `InvalidUrl`, the server's address being the problem, not `Unauthorized`.
/// Every answer, the redirects' included, is capped at `limit`.
pub(crate) async fn get_following(
    url: &url::Url,
    auth: &Auth,
    config: &ClientConfig,
    limit: usize,
) -> Result<(url::Url, Vec<u8>), JmapError> {
    let mut current = url.clone();
    for _ in 0..=MAX_REDIRECTS {
        let ours = sends_credentials(url, &current);
        let r = send(
            Method::GET,
            &current,
            ours.then_some(auth),
            None,
            config,
            limit,
        )
        .await?;
        match r.status {
            200..=299 if ours => return Ok((current, r.body)),
            301 | 302 | 303 | 307 | 308 => {
                current = next_hop(&current, r.location.as_deref())?;
            }
            200..=299 | 401 | 403 if !ours => return Err(JmapError::InvalidUrl),
            // A password refused by a server that takes only API tokens
            // (#1194).
            401 if r.wants_token && matches!(auth, Auth::Basic { .. }) => {
                return Err(JmapError::TokenRequired)
            }
            401 => return Err(JmapError::Unauthorized),
            403 => return Err(JmapError::Forbidden),
            other => return Err(JmapError::Http(other)),
        }
    }
    Err(JmapError::Http(310))
}

/// Where a redirect from `current` leads: its `Location` resolved against
/// `current` (RFC 9110 §10.2.2), which must stay on `https`. The caller
/// decides with [`sends_credentials`] whether that hop gets the
/// credentials. A target with a user name or password is refused (#2567):
/// `get_following` returns the last hop, the session's relative `apiUrl`
/// and templates resolve against it and would keep that userinfo, and the
/// HTTP client may send it as Basic auth next to the account's own. The
/// autoconfig probe refuses the same (`account/autoconfig/jmap.rs`).
fn next_hop(current: &url::Url, location: Option<&str>) -> Result<url::Url, JmapError> {
    let next = location.ok_or(JmapError::Malformed)?;
    let next = current.join(next).map_err(|_| JmapError::InvalidUrl)?;
    if next.scheme() != "https" || crate::session::url_has_userinfo(&next) {
        return Err(JmapError::InvalidUrl);
    }
    Ok(next)
}

/// Standard base64 with padding (RFC 4648 §4).
fn base64(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b = [
            chunk[0],
            chunk.get(1).copied().unwrap_or(0),
            chunk.get(2).copied().unwrap_or(0),
        ];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(char::from(ALPHABET[((n >> (18 - 6 * i)) & 63) as usize]));
            } else {
                out.push('=');
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    /// #521: dropping wipes the secret.
    #[test]
    fn wiping_clears_the_secret() {
        let mut basic = Auth::Basic {
            username: "ana".into(),
            password: "hunter2".into(),
        };
        basic.wipe();
        assert!(matches!(&basic, Auth::Basic { password, .. } if password.is_empty()));
        let mut bearer = Auth::Bearer("tok-123".into());
        bearer.wipe();
        assert!(matches!(&bearer, Auth::Bearer(t) if t.is_empty()));
    }

    use super::*;

    #[test]
    fn base64_vectors() {
        // RFC 4648 §10.
        for (input, want) in [
            ("", ""),
            ("f", "Zg=="),
            ("fo", "Zm8="),
            ("foo", "Zm9v"),
            ("foob", "Zm9vYg=="),
            ("fooba", "Zm9vYmE="),
            ("foobar", "Zm9vYmFy"),
        ] {
            assert_eq!(base64(input.as_bytes()), want);
        }
    }

    /// #1194: a 401's `WWW-Authenticate` names Bearer among its challenges,
    /// in any case, beside anything but Basic (RFC 9110 §11.6.1); a server
    /// that also offers Basic refused the password, not the scheme.
    #[test]
    fn finds_a_bearer_challenge() {
        for offered in [
            vec!["Bearer"],
            vec!["bearer realm=\"jmap\""],
            vec!["Negotiate, Bearer realm=\"mail\""],
            vec!["Negotiate", "Bearer"],
        ] {
            assert!(wants_token(offered.clone()), "{offered:?}");
        }
        for not in [
            vec![""],
            vec!["Basic realm=\"mail\""],
            vec!["Bearerish"],
            vec!["Negotiate"],
            vec!["Basic realm=\"mail\", Bearer realm=\"mail\""],
            vec!["Basic realm=\"mail\",Bearer"],
            vec!["Bearer", "basic realm=\"mail\""],
        ] {
            assert!(!wants_token(not.clone()), "{not:?}");
        }
        // A comma inside a quoted parameter starts no scheme (#1194 review).
        assert!(wants_token([
            "Bearer realm=\"jmap\", error_description=\"no, Basic auth is off\""
        ]));
        assert!(wants_token([
            "Bearer realm=\"a \\\" b\", error_description=\"x, Basic y\""
        ]));
        // An unclosed quote hides no Basic after it.
        assert!(!wants_token(["Bearer realm=\"jmap, Basic realm=\"mail\""]));
    }

    #[test]
    fn auth_never_shows_secrets() {
        let basic = Auth::Basic {
            username: "alice".into(),
            password: "hunter2".into(),
        };
        assert!(!format!("{basic:?}").contains("hunter2"));
        assert!(!format!("{:?}", Auth::Bearer("tok-123".into())).contains("tok-123"));
        assert_eq!(basic.header().as_str(), "Basic YWxpY2U6aHVudGVyMg==");
    }

    fn u(s: &str) -> url::Url {
        url::Url::parse(s).expect("url")
    }

    /// #1172, the lead's rule: the entered host, its subdomains, and
    /// siblings under a registrable domain whose suffix we positively know;
    /// never another registrant (#1169), an unknown suffix, or a lookalike.
    #[test]
    fn credentials_follow_the_lead_rule() {
        // The four cases the rule names.
        assert!(!sends_credentials(
            &u("https://api.a.biz.pl/"),
            &u("https://x.b.biz.pl/")
        ));
        assert!(!sends_credentials(
            &u("https://a.xx.yy/"),
            &u("https://b.xx.yy/")
        ));
        assert!(sends_credentials(
            &u("https://example.org/"),
            &u("https://jmap.example.org/")
        ));
        assert!(sends_credentials(
            &u("https://jmap.example.com/"),
            &u("https://api.example.com/")
        ));
        // Under an unknown suffix, only the entered host and its subdomains.
        assert!(sends_credentials(
            &u("https://a.xx.yy/"),
            &u("https://up.a.xx.yy/")
        ));
        assert!(!sends_credentials(
            &u("https://a.xx.yy/"),
            &u("https://xx.yy/")
        ));
        assert!(!sends_credentials(
            &u("https://api.id.me/"),
            &u("https://www.id.me/")
        ));
        assert!(!sends_credentials(
            &u("https://api.example.com/"),
            &u("https://example.com.evil.example/")
        ));
    }

    #[test]
    fn credentials_stay_with_the_entered_host() {
        let entered = u("https://example.co.uk/.well-known/jmap");
        assert!(sends_credentials(
            &entered,
            &u("https://example.co.uk/jmap")
        ));
        assert!(sends_credentials(
            &entered,
            &u("https://api.example.co.uk/x")
        ));
        assert!(sends_credentials(&entered, &u("https://EXAMPLE.co.uk./x")));
        assert!(!sends_credentials(
            &entered,
            &u("https://x.other.co.uk/jmap")
        ));
        assert!(!sends_credentials(&entered, &u("https://co.uk/jmap")));
        assert!(!sends_credentials(
            &entered,
            &u("https://badexample.co.uk/")
        ));
        assert!(!sends_credentials(
            &entered,
            &u("https://example.co.uk.evil.example/")
        ));
        let api = u("https://api.example.com.pl/");
        assert!(!sends_credentials(
            &api,
            &u("https://blobs.example.com.pl/")
        ));
        assert!(!sends_credentials(&api, &u("https://example.com.pl/")));
        assert!(sends_credentials(
            &api,
            &u("https://up.api.example.com.pl/")
        ));
        // #1189: another port is another origin.
        assert!(!sends_credentials(
            &api,
            &u("https://up.api.example.com.pl:8443/")
        ));
        // Siblings under a known suffix share credentials.
        assert!(sends_credentials(
            &u("https://api.fastmail.com/"),
            &u("https://www.fastmail.com/")
        ));
        assert!(sends_credentials(
            &u("https://api.example.co.uk/"),
            &u("https://example.co.uk/")
        ));
        // IP hosts are whole: 10.0.0.1 and 192.168.0.1 don't share "0.1".
        assert!(!sends_credentials(
            &u("https://10.0.0.1/"),
            &u("https://10.0.0.1:8/")
        ));
        assert!(sends_credentials(
            &u("https://10.0.0.1/"),
            &u("https://10.0.0.1:443/")
        ));
        assert!(!sends_credentials(
            &u("https://10.0.0.1/"),
            &u("https://192.168.0.1/")
        ));
        assert!(!sends_credentials(
            &u("https://localhost/"),
            &u("https://127.0.0.1/")
        ));
    }

    /// #1695: a redirect hop gets credentials by the same rule.
    #[test]
    fn credentials_never_cross_a_public_suffix_on_a_redirect() {
        // #1695: `get_following` resolves each `Location` with `next_hop`
        // and asks `sends_credentials` for the hop; no fake server can
        // answer for these names without a resolver hook, so the two are
        // checked together here.
        let hop = |entered: &str, location: &str| {
            let entered = u(entered);
            let next = next_hop(&entered, Some(location)).expect("https hop");
            sends_credentials(&entered, &next)
        };
        assert!(!hop(
            "https://alice.pythonanywhere.com/.well-known/jmap",
            "https://evil.pythonanywhere.com/jmap/session"
        ));
        assert!(!hop(
            "https://alice.org.de/.well-known/jmap",
            "https://mallory.org.de/jmap/session"
        ));
        assert!(!hop(
            "https://fedoraproject.org/.well-known/jmap",
            "https://x.app.os.fedoraproject.org/jmap/session"
        ));
        assert!(hop(
            "https://alice.org.de/.well-known/jmap",
            "https://jmap.alice.org.de/jmap/session"
        ));
        assert!(hop(
            "https://alice.org.de/.well-known/jmap",
            "/jmap/session"
        ));
        assert_eq!(
            next_hop(&u("https://alice.org.de/"), Some("http://alice.org.de/")),
            Err(JmapError::InvalidUrl)
        );
        assert_eq!(
            next_hop(&u("https://alice.org.de/"), None),
            Err(JmapError::Malformed)
        );
        // #2567: a target with a user name, a password or both is refused,
        // absolute or relative to a host that had none.
        for location in [
            "https://x:y@alice.org.de/jmap/session",
            "https://x@alice.org.de/jmap/session",
            "https://:y@alice.org.de/jmap/session",
            "//x:y@alice.org.de/jmap/session",
        ] {
            assert_eq!(
                next_hop(&u("https://alice.org.de/"), Some(location)),
                Err(JmapError::InvalidUrl),
                "{location}"
            );
        }
    }

    /// #1678: every suffix of the Public Suffix List is a suffix, a private
    /// one our hand lists don't name included: an entered suffix covers
    /// only itself, two tenants under one never share credentials, and a
    /// host under the entered one doesn't skip the list (#1682 review).
    #[test]
    fn credentials_never_cross_a_public_suffix() {
        // (entered, to, credentials sent)
        let cases = [
            // The issue's cases.
            ("alice.pythonanywhere.com", "evil.pythonanywhere.com", false),
            (
                "alice.pythonanywhere.com",
                "jmap.alice.pythonanywhere.com",
                true,
            ),
            ("pythonanywhere.com", "x.pythonanywhere.com", false),
            // A tenant's own names stay one site, its registrable domain by
            // the list included; the suffix above it doesn't.
            (
                "api.alice.pythonanywhere.com",
                "jmap.alice.pythonanywhere.com",
                true,
            ),
            (
                "api.alice.pythonanywhere.com",
                "alice.pythonanywhere.com",
                true,
            ),
            ("api.alice.pythonanywhere.com", "pythonanywhere.com", false),
            // Case and a final dot change nothing.
            (
                "Alice.PythonAnywhere.com.",
                "EVIL.pythonanywhere.com",
                false,
            ),
            // A suffix deeper than the registrable domain the hand lists
            // give (`dyn.cosidns.de` under `cosidns.de`): its tenants are
            // apart, and a name above it doesn't cover them.
            ("alice.dyn.cosidns.de", "mallory.dyn.cosidns.de", false),
            ("cosidns.de", "alice.dyn.cosidns.de", false),
            ("www.cosidns.de", "dyn.cosidns.de", false),
            ("alice.dyn.cosidns.de", "jmap.alice.dyn.cosidns.de", true),
            // #1682 review: `app.os.fedoraproject.org` is a private suffix
            // two labels below `fedoraproject.org`; a host under the entered
            // one is still checked against it.
            ("fedoraproject.org", "x.app.os.fedoraproject.org", false),
            ("fedoraproject.org", "alice.app.os.fedoraproject.org", false),
            (
                "os.fedoraproject.org",
                "alice.app.os.fedoraproject.org",
                false,
            ),
            ("fedoraproject.org", "app.os.fedoraproject.org", false),
            ("os.fedoraproject.org", "app.os.fedoraproject.org", false),
            ("fedoraproject.org", "mail.os.fedoraproject.org", true),
            (
                "alice.app.os.fedoraproject.org",
                "mallory.app.os.fedoraproject.org",
                false,
            ),
            (
                "alice.app.os.fedoraproject.org",
                "jmap.alice.app.os.fedoraproject.org",
                true,
            ),
            // An internationalised suffix (`個人.香港`, as `url` gives it).
            ("alice.個人.香港", "evil.個人.香港", false),
            ("alice.個人.香港", "jmap.alice.個人.香港", true),
            // Wildcard and exception rules: every `*.ck` name is a suffix,
            // `www.ck` isn't.
            ("foo.ck", "x.foo.ck", false),
            // #1695: a generic second label under a two-letter TLD is a
            // suffix by our own rule (`mx::site`), though the list and
            // `SINGLE_LABEL_TLDS` would make `org.de` a registrant.
            ("alice.org.de", "mallory.org.de", false),
            ("alice.com.nl", "mallory.com.nl", false),
            ("alice.com.eu", "mallory.com.eu", false),
            ("alice.net.ch", "mallory.net.ch", false),
            ("jmap.alice.org.de", "api.alice.org.de", false),
            ("org.de", "x.org.de", false),
            ("alice.org.de", "jmap.alice.org.de", true),
            ("alice.org.de", "alice.org.de", true),
            // A generic second label the list names too (`co.nl`): the
            // list's tenant is the site, as under `pythonanywhere.com`.
            ("jmap.alice.co.nl", "api.alice.co.nl", true),
            ("alice.co.nl", "mallory.co.nl", false),
            ("co.nl", "x.co.nl", false),
            // A registrant directly under the TLD stays one site.
            ("jmap.example.de", "api.example.de", true),
            ("www.ck", "jmap.www.ck", true),
            // A single-label name is a suffix by the list's default rule:
            // it covers only itself.
            ("mail", "jmap.mail", false),
            ("localhost", "jmap.localhost", false),
            ("localhost", "localhost", true),
        ];
        let wrong: Vec<String> = cases
            .iter()
            .filter(|(e, t, want)| {
                sends_credentials(&u(&format!("https://{e}/")), &u(&format!("https://{t}/")))
                    != *want
            })
            .map(|(e, t, want)| format!("{e} -> {t}: want {want}"))
            .collect();
        assert!(wrong.is_empty(), "mismatching rows:\n{}", wrong.join("\n"));
    }

    /// #1172: Fastmail's blob host is allowed for templates only, and only
    /// for a server the user entered under fastmail.com.
    #[test]
    fn fastmail_blob_host_is_a_named_quirk() {
        let fastmail = u("https://fastmail.com/.well-known/jmap");
        let blobs = u("https://www.fastmailusercontent.com/jmap/download/A/b/m");
        assert_eq!(
            ServerQuirk::detect(&fastmail),
            vec![ServerQuirk::FastmailUserContent]
        );
        assert_eq!(
            ServerQuirk::detect(&u("https://api.fastmail.com/jmap/session")),
            vec![ServerQuirk::FastmailUserContent]
        );
        assert!(sends_blob_credentials(&fastmail, &blobs));
        assert!(!sends_credentials(&fastmail, &blobs));
        let elsewhere = u("https://example.org/.well-known/jmap");
        assert!(ServerQuirk::detect(&elsewhere).is_empty());
        assert!(!sends_blob_credentials(&elsewhere, &blobs));
        assert!(ServerQuirk::detect(&u("https://notfastmail.com/")).is_empty());
        assert!(!sends_blob_credentials(
            &fastmail,
            &u("https://fastmailusercontent.com.evil.example/")
        ));
    }

    /// #1191: a tenant on a shared hosting suffix never gets another
    /// tenant's credentials, nor the bare suffix's, nor its parent's. It
    /// keeps its own subdomains, on its own port only (#1189).
    #[test]
    fn credentials_never_cross_tenants_on_a_hosting_suffix() {
        let yes = |e: &str, t: &str| sends_credentials(&u(e), &u(t));
        for s in crate::org::HOSTING_SUFFIXES {
            let alice = format!("https://alice.{s}/.well-known/jmap");
            assert!(!yes(&alice, &format!("https://mallory.{s}/jmap")), "{s}");
            assert!(!yes(&alice, &format!("https://{s}/jmap")), "{s}");
            assert!(
                !yes(
                    &format!("https://api.alice.{s}/"),
                    &format!("https://alice.{s}/")
                ),
                "{s}"
            );
            // Below a nested suffix, only the entered host itself.
            let nested = crate::org::under_nested_hosting(&format!("alice.{s}"));
            assert_eq!(
                yes(&alice, &format!("https://api.alice.{s}/jmap")),
                !nested,
                "{s}"
            );
            // #1189: not its other ports, which may be another service's.
            assert!(!yes(&alice, &format!("https://alice.{s}:8443/jmap")), "{s}");
            assert!(yes(&alice, &format!("https://alice.{s}:443/jmap")), "{s}");
        }
        assert!(!yes(
            "https://x.s3.amazonaws.com/",
            "https://y.s3.amazonaws.com/"
        ));
        // #1250 review: a tenant directly under eu.org or azurewebsites.net
        // keeps its subdomains; the deeper suffixes the PSL names there
        // stay apart.
        assert!(yes(
            "https://alice.eu.org/.well-known/jmap",
            "https://jmap.alice.eu.org/"
        ));
        assert!(!yes(
            "https://alice.be.eu.org/",
            "https://mallory.be.eu.org/"
        ));
        assert!(!yes("https://be.eu.org/", "https://alice.be.eu.org/"));
        assert!(yes(
            "https://alice.azurewebsites.net/",
            "https://api.alice.azurewebsites.net/"
        ));
        assert!(!yes(
            "https://alice.eastus-01.azurewebsites.net/",
            "https://mallory.eastus-01.azurewebsites.net/"
        ));
        assert!(!yes(
            "https://p.azurewebsites.net/",
            "https://x.p.azurewebsites.net/"
        ));
        assert!(!yes(
            "https://a.x.p.azurewebsites.net/",
            "https://b.a.x.p.azurewebsites.net/"
        ));
        // A path-style bucket URL never covers another tenant's bucket host.
        assert!(!yes(
            "https://s3.us-east-1.amazonaws.com/alice/.well-known/jmap",
            "https://mallory.s3.us-east-1.amazonaws.com/"
        ));
        assert!(!yes("https://a.run.app/", "https://mallory.a.run.app/"));
        assert!(!yes(
            "https://x.us-east-1.elasticbeanstalk.com/",
            "https://y.us-east-1.elasticbeanstalk.com/"
        ));
        // Case and a trailing dot change nothing.
        assert!(!yes(
            "https://Alice.HerokuApp.COM./",
            "https://mallory.herokuapp.com/"
        ));
        // The redirect chain: every hop is checked against the entered URL.
        let entered = "https://alice.herokuapp.com/.well-known/jmap";
        assert!(yes(entered, "https://alice.herokuapp.com/x"));
        assert!(!yes(entered, "https://mallory.herokuapp.com/jmap"));
        // Lookalikes aren't under the suffix, and stay ordinary names.
        assert!(!yes(
            "https://alice.herokuapp.com/",
            "https://herokuapp.com.evil.example/"
        ));
        assert!(yes(
            "https://a.evilherokuapp.com/",
            "https://b.evilherokuapp.com/"
        ));
        // `service.gov.uk` is a hosting suffix; other `gov.uk` names aren't.
        assert!(!yes(
            "https://a.service.gov.uk/",
            "https://b.service.gov.uk/"
        ));
        assert!(yes("https://www.dvla.gov.uk/", "https://api.dvla.gov.uk/"));
    }

    /// #1191: an entered host that is itself a public suffix matches only
    /// itself, never every name below it.
    #[test]
    fn an_entered_suffix_covers_nothing_below_it() {
        let yes = |e: &str, t: &str| sends_credentials(&u(e), &u(t));
        assert!(!yes(
            "https://herokuapp.com/",
            "https://mallory.herokuapp.com/"
        ));
        assert!(!yes("https://co.uk/", "https://x.co.uk/"));
        assert!(!yes("https://com/", "https://example.com/"));
        assert!(yes("https://herokuapp.com/", "https://herokuapp.com/jmap"));
    }

    /// #1257: tenants of a dynamic-DNS suffix are apart. Before the suffix
    /// was listed, both hosts gave `duckdns.org` and the first case sent
    /// the credentials.
    #[test]
    fn tenants_of_a_dynamic_dns_suffix_are_apart() {
        let yes = |e: &str, t: &str| sends_credentials(&u(e), &u(t));
        assert!(!yes(
            "https://jmap.alice.duckdns.org/",
            "https://mallory.duckdns.org/"
        ));
        // A subdomain of the entered host.
        assert!(yes(
            "https://jmap.alice.duckdns.org/",
            "https://api.jmap.alice.duckdns.org/"
        ));
        // An entered suffix covers only itself.
        assert!(!yes("https://duckdns.org/", "https://alice.duckdns.org/"));
        // Deliberately fail closed: sibling hosts of one tenant aren't
        // matched (no registrable domain under a hosting suffix), as under
        // `herokuapp.com`. Don't "fix" this without the Public Suffix List.
        assert!(!yes(
            "https://jmap.alice.duckdns.org/",
            "https://api.alice.duckdns.org/"
        ));
        assert!(!yes(
            "https://shop.myshopify.com/",
            "https://mallory.myshopify.com/"
        ));
    }

    /// #1189: credentials go only to the entered URL's effective port. The
    /// oracle is the origin rule (same host rule, same port, RFC 3986
    /// §3.2.3: an omitted port is the scheme's default, 443 for `https`).
    #[test]
    fn credentials_stay_on_the_entered_port() {
        let yes = |e: &str, t: &str| sends_credentials(&u(e), &u(t));
        let table: &[(&str, &str, bool)] = &[
            ("https://example.com/", "https://example.com:9999/s", false),
            ("https://example.com/", "https://example.com:443/s", true),
            ("https://example.com:443/", "https://example.com/x", true),
            (
                "https://mail.example.org:8443/",
                "https://mail.example.org:8443/jmap/api",
                true,
            ),
            (
                "https://mail.example.org:8443/",
                "https://mail.example.org/jmap/api",
                false,
            ),
            (
                "https://mail.example.org:8443/",
                "https://api.mail.example.org:8443/",
                true,
            ),
            (
                "https://api.fastmail.com/",
                "https://www.fastmail.com/",
                true,
            ),
            (
                "https://api.fastmail.com/",
                "https://www.fastmail.com:8443/",
                false,
            ),
            ("https://10.0.0.1/", "https://10.0.0.1:8/", false),
            ("https://10.0.0.1/", "https://10.0.0.1:443/", true),
            ("https://[::1]:8443/", "https://[::1]:8443/x", true),
            ("https://[::1]:8443/", "https://[::1]/", false),
            (
                "https://example.com/",
                "https://user@example.com:9999/",
                false,
            ),
            ("https://example.com:0/", "https://example.com:0/", true),
            ("https://example.com:0/", "https://example.com/", false),
            (
                "https://example.com:65535/",
                "https://example.com:65535/",
                true,
            ),
            (
                "https://example.com:65535/",
                "https://example.com:65534/",
                false,
            ),
            // No known default port: nothing to compare, so no credentials.
            ("foo://example.com/", "foo://example.com/", false),
            ("https://example.com/", "foo://example.com/", false),
            // `http:` defaults to 80, not 443 (callers refuse `http:` anyway).
            ("https://example.com/", "http://example.com/", false),
        ];
        for &(e, t, want) in table {
            assert_eq!(yes(e, t), want, "{e} -> {t}");
        }
    }

    /// #1189: Fastmail's quirk holds on 443 only.
    #[test]
    fn the_fastmail_quirk_needs_the_default_port() {
        let fastmail = u("https://fastmail.com/.well-known/jmap");
        assert!(sends_blob_credentials(
            &fastmail,
            &u("https://www.fastmailusercontent.com/jmap/download/A/b/m")
        ));
        assert!(!sends_blob_credentials(
            &fastmail,
            &u("https://www.fastmailusercontent.com:8443/jmap/download/A/b/m")
        ));
        assert!(ServerQuirk::detect(&u("https://fastmail.com:8443/")).is_empty());
        assert_eq!(
            ServerQuirk::detect(&u("https://api.fastmail.com:443/")),
            vec![ServerQuirk::FastmailUserContent]
        );
    }

    proptest::proptest! {
        /// #1189: on one host, another port never gets the credentials, and
        /// the same port gets them whenever the host rule allows.
        #[test]
        fn another_port_never_gets_credentials(
            p1 in 1u16..=65535,
            p2 in 1u16..=65535,
            host in proptest::sample::select(&[
                "example.com",
                "jmap.example.co.uk",
                "alice.herokuapp.com",
                "a.xx.yy",
                "10.0.0.1",
                "[::1]",
            ][..]),
        ) {
            let e = u(&format!("https://{host}:{p1}/"));
            let t = u(&format!("https://{host}:{p2}/jmap"));
            proptest::prop_assert_eq!(sends_credentials(&e, &t), p1 == p2);
            let sub = u(&format!("https://api.example.com:{p2}/"));
            let entered = u(&format!("https://jmap.example.com:{p1}/"));
            proptest::prop_assert_eq!(sends_credentials(&entered, &sub), p1 == p2);
        }

        /// #1191: for every hosting suffix S and labels a != b: b.S never
        /// gets a.S's credentials, and x.a.S always does.
        #[test]
        fn tenants_of_a_hosting_suffix_are_apart(
            s in proptest::sample::select(crate::org::HOSTING_SUFFIXES),
            a in "[a-z0-9]{1,12}",
            b in "[a-z0-9]{1,12}",
            x in "[a-z0-9]{1,12}",
        ) {
            // `s3` under `amazonaws.com` is a listed suffix itself.
            let tenant = format!("{a}.{s}");
            proptest::prop_assume!(!crate::org::is_listed_suffix(&tenant));
            let entered = u(&format!("https://{a}.{s}/"));
            let own = u(&format!("https://{x}.{a}.{s}/"));
            let other = u(&format!("https://{b}.{s}/"));
            if !crate::org::under_nested_hosting(&tenant) {
                proptest::prop_assert!(sends_credentials(&entered, &own));
            }
            if a != b {
                proptest::prop_assert!(!sends_credentials(&entered, &other));
            }
        }
    }
}
