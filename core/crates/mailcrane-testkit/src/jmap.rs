//! A fake JMAP server (RFC 8620, RFC 8621) over TLS on loopback: a session,
//! mailboxes, emails that can be queried, changed, imported, uploaded,
//! downloaded and submitted. Enough for the client's tests, not a full
//! server. The email state is `e<n>`, starting at `e1`; every change bumps
//! it and is logged, so `Email/changes` reports what happened since a state.
//! From `e0` every email counts as created; a state the fake never gave
//! answers `cannotCalculateChanges`.

use crate::loopback::Loopback;
use crate::tls;
use crate::{Fault, Quirk};
use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper::{Method, Request, Response, StatusCode};
use hyper_util::rt::TokioIo;
use serde_json::{json, Map, Value};
use std::collections::{BTreeSet, HashMap};
use std::convert::Infallible;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex, MutexGuard};
use tokio::sync::RwLock;
use tokio::task::JoinHandle;

const CAP_SUBMISSION: &str = "urn:ietf:params:jmap:submission";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JmapSentRequest {
    pub method: String,
    pub path: String,
    /// The raw query string as sent, without the `?`; empty for none (#2577).
    pub query: String,
    /// The `Host` header as sent (`localhost:<port>` or `127.0.0.1:<port>`).
    pub host: String,
    /// Whether the request carried an `Authorization` header at all.
    pub authorized: bool,
    /// The `Authorization` scheme as sent (`Basic`, `Bearer`), never the
    /// credentials themselves (#1194).
    pub scheme: Option<String>,
}

/// A mailbox the fake serves from `Mailbox/get`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FakeMailbox {
    pub id: String,
    pub name: String,
    pub role: Option<String>,
    pub parent_id: Option<String>,
}

/// An email the fake serves from `Email/query`, `Email/get` and the
/// download URL (its blob id is `blob-<id>`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FakeEmail {
    pub id: String,
    pub mailbox_id: String,
    /// RFC 3339 in UTC, for example `2026-11-25T08:00:00Z`.
    pub received_at: String,
    pub subject: String,
    pub from: String,
    pub seen: bool,
    /// The raw message served by the download URL.
    pub raw: String,
}

/// An `EmailSubmission` the fake accepted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FakeSubmission {
    pub id: String,
    pub identity_id: String,
    pub email_id: String,
    pub mail_from: String,
    pub rcpt_to: Vec<String>,
}

/// A push subscription the fake holds (RFC 8620 §7.2).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FakePushSubscription {
    pub id: String,
    pub device_client_id: String,
    pub url: String,
    pub types: Vec<String>,
    /// `(p256dh, auth)` when the client sent keys.
    pub keys: Option<(String, String)>,
    /// The `expires` the fake holds.
    pub expires: Option<String>,
    /// Whether the client set the right `verificationCode`.
    pub verified: bool,
    verification_code: String,
}

/// A push the fake would have POSTed to a subscription's URL. Tests hand
/// `body` to the client themselves, as the Web Push service would.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FakePush {
    pub url: String,
    pub body: String,
}

/// An email as the fake holds it, after any changes.
#[derive(Debug, Clone)]
struct Stored {
    id: String,
    blob_id: String,
    received_at: String,
    subject: String,
    from: String,
    raw: Vec<u8>,
    mailboxes: BTreeSet<String>,
    keywords: BTreeSet<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Change {
    Created,
    Updated,
    Destroyed,
}

#[derive(Debug, Default)]
struct State {
    /// What `Mailbox/get` serves; `Mailbox/set` changes it.
    mailboxes: Vec<FakeMailbox>,
    emails: Vec<Stored>,
    blobs: HashMap<String, Vec<u8>>,
    submissions: Vec<FakeSubmission>,
    next: u32,
    /// The email state number; the state string is `e<version>`.
    version: u64,
    /// Every change: (version it led to, what, email id).
    log: Vec<(u64, Change, String)>,
    /// Emails whose updates and destroys are refused with `forbidden`.
    refused: BTreeSet<String>,
    /// Blobs whose download answers HTTP 403 (#814).
    refused_blobs: BTreeSet<String>,
    lost_blobs: BTreeSet<String>,
    /// Blobs whose download answers the given HTTP status (#2454 review).
    failing_blobs: std::collections::BTreeMap<String, u16>,
    /// Whether uploads answer HTTP 403 (#814).
    refuse_uploads: bool,
    /// [`FakeJmap::fail_uploads_after`]: the uploads still accepted, then
    /// the HTTP status every later upload answers (#3218).
    uploads_before_failing: Option<(usize, u16)>,
    /// Whether every request answers HTTP 401, as after the user revoked
    /// the password at the provider (#1814 review).
    password_revoked: bool,
    /// Whether downloads answer HTTP 401, as when the password is revoked
    /// between the session fetch and the downloads (#1814 review).
    downloads_unauthorized: bool,
    /// Whether API requests answer HTTP 403, as for a refused account (#886).
    refuse_api: bool,
    /// Whether API requests with an `Email/get` call answer HTTP 500, as for a server failing on
    /// one batch (#1347).
    fail_email_get: bool,
    /// The status `fail_email_get` answers with (0 means 500).
    fail_email_get_status: u16,
    /// When set, `fail_email_get` fails only requests naming this email id.
    fail_email_get_only: Option<String>,
    /// [`FakeJmap::fail_email_get_after`]: `Email/get` requests still answered.
    email_gets_before_failing: Option<usize>,
    /// The body of every API request answered, oldest first (#1347).
    api_bodies: Vec<String>,
    /// When not 0, API requests with an `Email/query` call answer this HTTP status (#1912).
    fail_email_query_status: u16,
    /// The most ids one `Email/query` answer lists, whatever `limit` asks:
    /// a server's own maximum (RFC 8620 §5.5). `None` honours `limit`.
    email_query_limit_max: Option<u64>,
    /// When set, this method answers this method error (#1912 self-review).
    fail_method: Option<(String, String)>,
    /// The method error an `Identity/get` asking for `htmlSignature`
    /// answers ([`FakeJmap::fail_html_signature_get`]).
    fail_html_signature_get: Option<String>,
    /// The body of every API request failed by `fail_email_get` or
    /// `fail_email_query_with`, oldest first (#1912).
    failed_api_bodies: Vec<String>,
    /// Emails left out of `Email/set` replies (in neither the done nor the
    /// not-done map, against RFC 8620 §5.3), with whether the change is
    /// still carried out (#448).
    omitted: std::collections::BTreeMap<String, bool>,
    /// [`FakeJmap::pad_email`]: bytes of padding each email's `Email/get`
    /// entry carries.
    padded: std::collections::BTreeMap<String, usize>,
    /// [`FakeJmap::pad_email_unless_asked_small`]: bytes of padding, and
    /// the `maxBodyValueBytes` at or under which it is left out.
    padded_unless_small: std::collections::BTreeMap<String, (usize, usize)>,
    /// [`FakeJmap::ignore_max_body_value_bytes`].
    ignores_max_body_value: bool,
    /// [`FakeJmap::leave_out_of_get`]: emails left out of every `Email/get`
    /// answer, in neither `list` nor `notFound`.
    left_out_of_get: BTreeSet<String>,
    /// [`FakeJmap::leave_out_of_next_get`]: emails left out of the next
    /// `Email/get` answer that asks for them only.
    left_out_of_next_get: BTreeSet<String>,
    /// [`FakeJmap::omit_not_found_from_get`]: `Email/get` answers carry no
    /// `notFound`.
    no_not_found_in_get: bool,
    /// `maxObjectsInGet` (RFC 8620 §2), when set: advertised, and a larger
    /// `Email/get` is refused with `requestTooLarge`.
    max_objects_in_get: Option<usize>,
    /// An `Email/get` for no ids answers without `state` (#1325 review).
    no_state_for_empty_get: bool,
    /// An `Email/get` for no ids is refused with `invalidArguments`.
    refuse_empty_get: bool,
    /// An `Email/get` for some ids answers without `state` (#1909).
    no_state_for_get: bool,
    /// `Email/changes` answers with an empty `newState` (#1909).
    blank_email_changes_state: bool,
    /// `Email/changes` says it has more changes (#1909 self-review).
    more_email_changes: bool,
    /// Submissions still to refuse (`Fault::RefuseSubmissions`).
    refuse_submissions: usize,
    push_subscriptions: Vec<FakePushSubscription>,
    /// Pushes "sent", oldest first, until a test takes them.
    pushes: Vec<FakePush>,
    /// If set, every `expires` a client asks for becomes this.
    push_expiry_cap: Option<String>,
    /// Mailbox changes made elsewhere; the Mailbox state string is
    /// `mb-state-<1 + this>` (#1431).
    mailbox_changes: u64,
    /// The identities (RFC 8621 §6), as JSON objects.
    identities: Vec<Value>,
    /// The Identity state number; the state string is `i<version>`.
    identity_version: u64,
    /// Identity changes: (version it led to, id, what).
    identity_log: Vec<(u64, String, Change)>,
    /// `Identity/changes` from a state older than this is
    /// `cannotCalculateChanges`.
    identity_log_from: u64,
    /// The session leaves out the submission capability (#1661).
    no_submission: bool,
    /// `Identity/get` answers with an empty `state`, as a server that
    /// can't give one might (#1680 review).
    blank_identity_state: bool,
    /// Every method call answered, oldest first: its name and arguments
    /// ([`FakeJmap::method_calls`], #2455).
    method_log: Vec<(String, Value)>,
}

/// The identity every fake server starts with.
fn alice_identity() -> Value {
    json!({"id": "id-1", "name": "Alice", "email": "alice@example.org", "replyTo": null,
        "bcc": null, "textSignature": "", "htmlSignature": "", "mayDelete": false})
}

impl State {
    fn identity_state(&self) -> String {
        format!("i{}", self.identity_version)
    }
    fn bump_identity(&mut self, change: Change, id: &str) {
        self.identity_version += 1;
        self.identity_log
            .push((self.identity_version, id.to_owned(), change));
    }
    /// `Identity/changes` arguments since `since` (RFC 8620 §5.2), or
    /// `None` for `cannotCalculateChanges`.
    fn identity_changes_since(&self, since: &str) -> Option<Value> {
        let n: u64 = since.strip_prefix('i')?.parse().ok()?;
        if n > self.identity_version || n < self.identity_log_from {
            return None;
        }
        let (mut created, mut updated, mut destroyed) = (Vec::new(), Vec::new(), Vec::new());
        let mut seen: Vec<&str> = Vec::new();
        for (_, id, _) in self.identity_log.iter().filter(|(v, _, _)| *v > n) {
            if seen.contains(&id.as_str()) {
                continue;
            }
            seen.push(id);
            let kinds: Vec<Change> = self
                .identity_log
                .iter()
                .filter(|(v, i, _)| *v > n && i == id)
                .map(|(_, _, c)| *c)
                .collect();
            match (
                kinds.contains(&Change::Created),
                kinds.contains(&Change::Destroyed),
            ) {
                (true, true) => {}
                (true, false) => created.push(id.clone()),
                (false, true) => destroyed.push(id.clone()),
                (false, false) => updated.push(id.clone()),
            }
        }
        Some(json!({
            "accountId": "A1", "oldState": since, "newState": self.identity_state(),
            "hasMoreChanges": false,
            "created": created, "updated": updated, "destroyed": destroyed
        }))
    }
    fn mailbox_state(&self) -> String {
        format!("mb-state-{}", self.mailbox_changes.saturating_add(1))
    }
    fn email_state(&self) -> String {
        format!("e{}", self.version)
    }
    fn bump(&mut self, change: Change, id: &str) {
        self.version += 1;
        self.log.push((self.version, change, id.to_owned()));
    }
    /// `Email/changes` arguments since `since`, or `None` for a state this
    /// fake never gave (RFC 8620 §5.2: `cannotCalculateChanges`).
    fn changes_since(&self, since: &str) -> Option<Value> {
        let n: u64 = since.strip_prefix('e')?.parse().ok()?;
        if n > self.version {
            return None;
        }
        let (mut created, mut updated, mut destroyed) = (Vec::new(), Vec::new(), Vec::new());
        if n == 0 {
            created = self.emails.iter().map(|e| e.id.clone()).collect();
        } else {
            let mut seen: Vec<&str> = Vec::new();
            for (_, _, id) in self.log.iter().filter(|(v, _, _)| *v > n) {
                if seen.contains(&id.as_str()) {
                    continue;
                }
                seen.push(id);
                let kinds: Vec<Change> = self
                    .log
                    .iter()
                    .filter(|(v, _, i)| *v > n && i == id)
                    .map(|(_, c, _)| *c)
                    .collect();
                let was_created = kinds.contains(&Change::Created);
                let gone = kinds.contains(&Change::Destroyed);
                match (was_created, gone) {
                    (true, true) => {}
                    (true, false) => created.push(id.clone()),
                    (false, true) => destroyed.push(id.clone()),
                    (false, false) => updated.push(id.clone()),
                }
            }
        }
        Some(json!({
            "accountId": "A1", "oldState": since, "newState": self.email_state(),
            "hasMoreChanges": false,
            "created": created, "updated": updated, "destroyed": destroyed
        }))
    }
    /// RFC 8620 §7.1: tells every verified subscription that asked for
    /// `kind` that it changed (Email, as before #1661, goes to all).
    fn push_state_change(&mut self, kind: &str) {
        let new_state = match kind {
            "Identity" => self.identity_state(),
            _ => self.email_state(),
        };
        let body =
            json!({"@type": "StateChange", "changed": {"A1": {kind: new_state}}}).to_string();
        let urls: Vec<String> = self
            .push_subscriptions
            .iter()
            .filter(|p| p.verified && (kind == "Email" || p.types.iter().any(|t| t == kind)))
            .map(|p| p.url.clone())
            .collect();
        for url in urls {
            self.pushes.push(FakePush {
                url,
                body: body.clone(),
            });
        }
    }
    fn next_id(&mut self, prefix: &str) -> String {
        self.next += 1;
        format!("{prefix}-{}", self.next)
    }
    fn email(&mut self, id: &str) -> Option<&mut Stored> {
        self.emails.iter_mut().find(|e| e.id == id)
    }
}

pub struct FakeJmapBuilder {
    faults: Vec<Fault>,
    quirks: Vec<Quirk>,
    user: Option<(String, String)>,
    token: Option<String>,
    mailboxes: Vec<FakeMailbox>,
    emails: Vec<FakeEmail>,
    redirect_session: bool,
    redirect_to: Option<String>,
    session_host: String,
    open_session: bool,
    tls: Option<tls::TestTls>,
    port: Option<u16>,
}

#[derive(Debug, Clone)]
pub struct FakeJmap {
    addr: SocketAddr,
    root_cert_der: Vec<u8>,
    requests: Arc<RwLock<Vec<JmapSentRequest>>>,
    state: Arc<Mutex<State>>,
    shutdown: Arc<RwLock<Option<JoinHandle<()>>>>,
    /// How many TCP connections the server has accepted.
    connections: Arc<std::sync::atomic::AtomicUsize>,
}

/// What the request handler needs to know.
struct Config {
    port: u16,
    faults: Vec<Fault>,
    user: Option<(String, String)>,
    /// Only this Bearer token is accepted; any is without it.
    token: Option<String>,
    /// [`Quirk::BearerOnly`]: Basic is refused, with a Bearer challenge.
    bearer_only: bool,
    /// [`Quirk::BearerBesideBasic`]: a 401 offers both schemes.
    bearer_beside_basic: bool,
    /// [`Quirk::JmapNoAnchor`], [`Quirk::JmapAnchorUnavailable`]: an
    /// anchored `Email/query` fails with this error type.
    anchor_error: Option<&'static str>,
    redirect_session: bool,
    redirect_to: Option<String>,
    session_host: String,
    open_session: bool,
    state: Arc<Mutex<State>>,
    /// The `HoldOnce` faults that have held a request.
    held: std::sync::Mutex<Vec<String>>,
}

fn lock(state: &Mutex<State>) -> MutexGuard<'_, State> {
    state
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Whether this upload fails ([`FakeJmap::fail_uploads_after`]); one that
/// doesn't is counted against the uploads still accepted.
fn upload_fails(state: &Mutex<State>) -> bool {
    let mut state = lock(state);
    match state.uploads_before_failing.as_mut() {
        None => false,
        Some((0, _)) => true,
        Some((left, _)) => {
            *left = left.saturating_sub(1);
            false
        }
    }
}

impl FakeJmapBuilder {
    pub fn fault(mut self, fault: Fault) -> Self {
        self.faults.push(fault);
        self
    }
    pub fn quirk(mut self, quirk: Quirk) -> Self {
        self.quirks.push(quirk);
        self
    }
    /// Only this Bearer token is accepted (#1194); without it, any is.
    pub fn token(mut self, token: &str) -> Self {
        self.token = Some(token.into());
        self
    }
    /// Only these Basic credentials are accepted (Bearer tokens still are).
    pub fn user(mut self, username: &str, password: &str) -> Self {
        self.user = Some((username.into(), password.into()));
        self
    }
    /// Adds a mailbox to `Mailbox/get`. Without any, Inbox, Drafts, Sent
    /// and Trash.
    pub fn mailbox(
        mut self,
        id: &str,
        name: &str,
        role: Option<&str>,
        parent_id: Option<&str>,
    ) -> Self {
        self.mailboxes.push(FakeMailbox {
            id: id.into(),
            name: name.into(),
            role: role.map(Into::into),
            parent_id: parent_id.map(Into::into),
        });
        self
    }
    /// Adds an email. With any, `Email/changes` from `e0` reports every
    /// email as created, from `e1` nothing, and from anything else
    /// `cannotCalculateChanges`.
    pub fn email(mut self, mut email: FakeEmail) -> Self {
        // Loaded as CRLF (#982); only CRs are added, so it stays UTF-8.
        email.raw = String::from_utf8(crate::crlf(email.raw.as_bytes())).unwrap_or(email.raw);
        self.emails.push(email);
        self
    }
    /// `/.well-known/jmap` answers with a redirect to `/jmap/session`, as
    /// many providers do (RFC 8620 §2.2).
    pub fn redirect_session(mut self) -> Self {
        self.redirect_session = true;
        self
    }
    /// `/.well-known/jmap` answers with a redirect to
    /// `https://<host>:<port>/jmap/session`, which may be another host
    /// (#1177: `127.0.0.1` is another organisation than `localhost`, and the
    /// same fake serves both). A `host:port` keeps its own port (#1189).
    pub fn redirect_session_to_host(mut self, host: &str) -> Self {
        self.redirect_to = Some(host.to_owned());
        self
    }
    /// `/.well-known/jmap` answers with a redirect to `url`, sent as the
    /// `Location` exactly as given (#2567: a target with a user name or
    /// password, which `redirect_session_to_host` can't spell).
    pub fn redirect_session_to_url(mut self, url: &str) -> Self {
        assert!(url.starts_with("https://"), "an absolute https URL: {url}");
        self.redirect_to = Some(url.to_owned());
        self
    }
    /// The host the session object names in `apiUrl` and the templates
    /// (default `localhost`; the certificate also covers `127.0.0.1`).
    pub fn session_host(mut self, host: &str) -> Self {
        self.session_host = host.to_owned();
        self
    }
    /// The session object is served without credentials, as a hostile
    /// server would to learn where the client sends them next (#1177).
    pub fn open_session(mut self) -> Self {
        self.open_session = true;
        self
    }
    /// Serves this certificate instead of the shared self-signed one
    /// (`cargo xtask dev-mail`'s, #1687).
    pub fn tls(mut self, tls: tls::TestTls) -> Self {
        self.tls = Some(tls);
        self
    }
    /// Listens on this port instead of a free one picked at random (#1687).
    pub fn port(mut self, port: u16) -> Self {
        self.port = Some(port);
        self
    }
    pub async fn start(self) -> Result<FakeJmap, String> {
        // The certificate is made once per process (see tls::generate).
        // Starting is quick (see `servers_start_in_under_100_ms`), but it is
        // not timed here: a busy machine would fail unrelated tests (#268).
        let tls = match self.tls {
            Some(tls) => tls,
            None => tls::generate()?,
        };
        let listener = Loopback::bind_or_any(self.port).await?;
        let addr = listener.addr();
        let requests = Arc::new(RwLock::new(Vec::new()));
        let requests_for_server = requests.clone();
        let mailboxes = if self.mailboxes.is_empty() {
            [
                ("mb-inbox", "Inbox", "inbox"),
                ("mb-drafts", "Drafts", "drafts"),
                ("mb-sent", "Sent", "sent"),
                ("mb-trash", "Trash", "trash"),
            ]
            .into_iter()
            .map(|(id, name, role)| FakeMailbox {
                id: id.into(),
                name: name.into(),
                role: Some(role.into()),
                parent_id: None,
            })
            .collect()
        } else {
            self.mailboxes
        };
        let state = Arc::new(Mutex::new(State {
            mailboxes,
            emails: self
                .emails
                .into_iter()
                .map(|e| Stored {
                    blob_id: format!("blob-{}", e.id),
                    mailboxes: BTreeSet::from([e.mailbox_id]),
                    keywords: if e.seen {
                        BTreeSet::from(["$seen".to_owned()])
                    } else {
                        BTreeSet::new()
                    },
                    raw: e.raw.into_bytes(),
                    id: e.id,
                    received_at: e.received_at,
                    subject: e.subject,
                    from: e.from,
                })
                .collect(),
            version: 1,
            identities: vec![alice_identity()],
            identity_version: 1,
            identity_log_from: 1,
            refuse_submissions: self
                .faults
                .iter()
                .map(|f| match f {
                    Fault::RefuseSubmissions(n) => *n,
                    _ => 0,
                })
                .sum(),
            ..State::default()
        }));
        let config = Arc::new(Config {
            port: addr.port(),
            faults: self.faults,
            user: self.user,
            token: self.token,
            bearer_only: self.quirks.contains(&Quirk::BearerOnly),
            bearer_beside_basic: self.quirks.contains(&Quirk::BearerBesideBasic),
            anchor_error: if self.quirks.contains(&Quirk::JmapNoAnchor) {
                Some("invalidArguments")
            } else if self.quirks.contains(&Quirk::JmapAnchorUnavailable) {
                Some("serverUnavailable")
            } else {
                None
            },
            redirect_session: self.redirect_session,
            redirect_to: self.redirect_to,
            session_host: self.session_host,
            open_session: self.open_session,
            state: state.clone(),
            held: std::sync::Mutex::new(Vec::new()),
        });
        let _quirks = self.quirks;
        let connections = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let accepted = connections.clone();
        let handle = tokio::spawn(async move {
            loop {
                let (stream, _) = listener.accept().await;
                accepted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                let requests = requests_for_server.clone();
                let tls_config = tls.config.clone();
                let config = config.clone();
                tokio::spawn(async move {
                    let acceptor = tokio_rustls::TlsAcceptor::from(tls_config);
                    let Ok(stream) = acceptor.accept(stream).await else {
                        return;
                    };
                    let io = TokioIo::new(stream);
                    let service = service_fn(move |request| {
                        let requests = requests.clone();
                        let config = config.clone();
                        async move { jmap_response(request, requests, config).await }
                    });
                    let _ = http1::Builder::new().serve_connection(io, service).await;
                });
            }
        });
        Ok(FakeJmap {
            addr,
            root_cert_der: tls.cert_der,
            requests,
            state,
            shutdown: Arc::new(RwLock::new(Some(handle))),
            connections,
        })
    }
}

impl FakeJmap {
    /// How many TCP connections the server has accepted so far, each
    /// request's own or a kept one (#2458).
    pub fn connections_accepted(&self) -> usize {
        self.connections.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// The mailboxes as they are now, after any `Mailbox/set`.
    pub fn mailboxes(&self) -> Vec<FakeMailbox> {
        lock(&self.state).mailboxes.clone()
    }

    /// Renames or moves mailbox `id` as another client would (#1431): its
    /// id stays (RFC 8621 §2) and the Mailbox state changes. Returns whether
    /// it exists.
    pub fn rename_mailbox(&self, id: &str, name: &str, parent_id: Option<&str>) -> bool {
        let mut state = lock(&self.state);
        let Some(m) = state.mailboxes.iter_mut().find(|m| m.id == id) else {
            return false;
        };
        m.name = name.into();
        m.parent_id = parent_id.map(Into::into);
        state.mailbox_changes += 1;
        true
    }

    /// Destroys mailbox `id` as another client would (#1431): it leaves the
    /// list and its emails leave it; the Mailbox state changes. Returns
    /// whether it existed.
    pub fn remove_mailbox(&self, id: &str) -> bool {
        let mut state = lock(&self.state);
        let before = state.mailboxes.len();
        state.mailboxes.retain(|m| m.id != id);
        if state.mailboxes.len() == before {
            return false;
        }
        for e in &mut state.emails {
            e.mailboxes.remove(id);
        }
        state.mailbox_changes += 1;
        true
    }

    /// Creates a mailbox as another client would (#1431), with a new id
    /// never used before; the Mailbox state changes.
    pub fn add_mailbox(&self, id: &str, name: &str, parent_id: Option<&str>) {
        let mut state = lock(&self.state);
        state.mailboxes.push(FakeMailbox {
            id: id.into(),
            name: name.into(),
            role: None,
            parent_id: parent_id.map(Into::into),
        });
        state.mailbox_changes += 1;
    }

    pub fn builder() -> FakeJmapBuilder {
        FakeJmapBuilder {
            faults: Vec::new(),
            quirks: Vec::new(),
            user: None,
            token: None,
            mailboxes: Vec::new(),
            emails: Vec::new(),
            redirect_session: false,
            redirect_to: None,
            session_host: "localhost".into(),
            open_session: false,
            tls: None,
            port: None,
        }
    }
    pub fn addr(&self) -> SocketAddr {
        self.addr
    }
    /// `https://localhost:<port>`, the server's base URL.
    pub fn base_url(&self) -> String {
        format!("https://localhost:{}", self.addr.port())
    }
    pub fn root_cert_der(&self) -> &[u8] {
        &self.root_cert_der
    }
    /// The body of every API request the fake answered, oldest first.
    pub fn api_bodies(&self) -> Vec<String> {
        lock(&self.state).api_bodies.clone()
    }
    pub async fn requests(&self) -> Vec<JmapSentRequest> {
        self.requests.read().await.clone()
    }
    /// The mailboxes an email is in now, or `None` if it doesn't exist.
    pub fn email_mailboxes(&self, id: &str) -> Option<Vec<String>> {
        lock(&self.state)
            .email(id)
            .map(|e| e.mailboxes.iter().cloned().collect())
    }
    /// An email's keywords now, or `None` if it doesn't exist.
    pub fn email_keywords(&self, id: &str) -> Option<Vec<String>> {
        lock(&self.state)
            .email(id)
            .map(|e| e.keywords.iter().cloned().collect())
    }
    /// An email's `receivedAt`, or `None` if it doesn't exist.
    pub fn email_received_at(&self, id: &str) -> Option<String> {
        lock(&self.state).email(id).map(|e| e.received_at.clone())
    }
    /// An email's raw message, or `None` if it doesn't exist.
    pub fn email_raw(&self, id: &str) -> Option<Vec<u8>> {
        lock(&self.state).email(id).map(|e| e.raw.clone())
    }
    /// The ids of the emails in a mailbox now.
    pub fn emails_in(&self, mailbox_id: &str) -> Vec<String> {
        lock(&self.state)
            .emails
            .iter()
            .filter(|e| e.mailboxes.contains(mailbox_id))
            .map(|e| e.id.clone())
            .collect()
    }
    /// The number of emails on the server, in any mailbox.
    pub fn email_count(&self) -> usize {
        lock(&self.state).emails.len()
    }

    /// Removes email `id` from the running server without recording a change, as an email
    /// destroyed between a sync and the next call is: `Email/get` lists it as `notFound`.
    pub fn forget_email(&self, id: &str) {
        lock(&self.state).emails.retain(|e| e.id != id);
    }
    /// Adds an email to the running server, as if it had just arrived. Its
    /// bytes are stored as given, not made CRLF as [`FakeJmapBuilder::email`]
    /// does (#982): a test delivering bare LF gets bare LF, as with
    /// `Mailbox::deliver`.
    pub fn deliver(&self, e: FakeEmail) {
        let mut state = lock(&self.state);
        state.emails.push(Stored {
            blob_id: format!("blob-{}", e.id),
            mailboxes: BTreeSet::from([e.mailbox_id]),
            keywords: if e.seen {
                BTreeSet::from(["$seen".to_owned()])
            } else {
                BTreeSet::new()
            },
            raw: e.raw.into_bytes(),
            id: e.id.clone(),
            received_at: e.received_at,
            subject: e.subject,
            from: e.from,
        });
        state.bump(Change::Created, &e.id);
        state.push_state_change("Email");
    }

    /// The push subscriptions as they are now.
    pub fn push_subscriptions(&self) -> Vec<FakePushSubscription> {
        lock(&self.state).push_subscriptions.clone()
    }

    /// Takes the pushes "sent" so far (verifications and state changes).
    pub fn take_pushes(&self) -> Vec<FakePush> {
        std::mem::take(&mut lock(&self.state).pushes)
    }

    /// From now on, every `expires` a client asks for becomes `utc_date`,
    /// as a server with a shorter limit would answer (RFC 8620 §7.2).
    pub fn cap_push_expiry(&self, utc_date: &str) {
        lock(&self.state).push_expiry_cap = Some(utc_date.to_owned());
    }

    /// From now on, downloading blob `blob_id` answers HTTP 403, as a server
    /// refusing that one file would (RFC 8620 §6.2, #814).
    pub fn refuse_download(&self, blob_id: &str) {
        lock(&self.state).refused_blobs.insert(blob_id.to_owned());
    }

    /// From now on, downloading blob `blob_id` answers HTTP 404 while the
    /// email itself stays listed and unchanged, as a lagging replica would
    /// (#1026: one missing download isn't proof the email is gone).
    pub fn lose_blob(&self, blob_id: &str) {
        lock(&self.state).lost_blobs.insert(blob_id.to_owned());
    }

    /// From now on, downloading blob `blob_id` answers HTTP `status`, as a
    /// server failing for now on that one file would (#2454 review).
    pub fn fail_download(&self, blob_id: &str, status: u16) {
        lock(&self.state)
            .failing_blobs
            .insert(blob_id.to_owned(), status);
    }

    /// Ends [`Self::fail_download`] for `blob_id`.
    pub fn heal_download(&self, blob_id: &str) {
        lock(&self.state).failing_blobs.remove(blob_id);
    }

    /// From now on, every request that checks the password answers HTTP
    /// 401 (RFC 9110 §15.5.2), as after the user revoked it at the provider
    /// mid-session (#1814 review). An `open_session` fake still serves its
    /// session, and a `RejectLogin` fault answers as before.
    pub fn revoke_password(&self) {
        lock(&self.state).password_revoked = true;
    }

    /// From now on, every download answers HTTP 401, while the session and
    /// API requests still work: the password revoked during a download
    /// (#1814 review).
    pub fn unauthorize_downloads(&self) {
        lock(&self.state).downloads_unauthorized = true;
    }

    /// From now on, every upload answers HTTP 403 (RFC 8620 §6.1, #814).
    pub fn refuse_uploads(&self) {
        lock(&self.state).refuse_uploads = true;
    }

    /// From now on, `n` more uploads are accepted, then every upload
    /// answers HTTP `status` with an empty body, as a server that rejects
    /// the password partway through an import does (401, RFC 9110
    /// §15.5.2) or fails for now (#3218).
    pub fn fail_uploads_after(&self, n: usize, status: u16) {
        lock(&self.state).uploads_before_failing = Some((n, status));
    }

    /// From now on, every API request answers HTTP 403, as a server refusing
    /// the whole account would (#886).
    pub fn refuse_api(&self) {
        lock(&self.state).refuse_api = true;
    }

    /// From now on, every API request with an `Email/get` call answers HTTP 500, a failure that
    /// says nothing about the account (#1347). Ended by [`Self::accept_api`].
    pub fn fail_email_get(&self) {
        lock(&self.state).fail_email_get = true;
    }

    /// Like [`Self::fail_email_get`], answering HTTP `status` (a 503 for an outage).
    pub fn fail_email_get_with(&self, status: u16) {
        let mut state = lock(&self.state);
        state.fail_email_get = true;
        state.fail_email_get_status = status;
    }

    /// Like [`Self::fail_email_get`], but only for requests that name email `id`, as a server
    /// that chokes on one email does: a batch with it fails, a request for the others works.
    pub fn fail_email_get_for(&self, id: &str) {
        let mut state = lock(&self.state);
        state.fail_email_get = true;
        state.fail_email_get_only = Some(id.to_owned());
    }

    /// Like [`Self::fail_email_get`], after `n` more `Email/get` requests are answered, as a
    /// server going down partway through a batch does (#2156 self-review).
    pub fn fail_email_get_after(&self, n: usize) {
        let mut state = lock(&self.state);
        state.fail_email_get = true;
        state.email_gets_before_failing = Some(n);
    }

    /// From now on, every API request with an `Email/query` call answers HTTP `status`, as a
    /// server failing on a folder's query does (#1912). Ended by [`Self::accept_api`].
    pub fn fail_email_query_with(&self, status: u16) {
        lock(&self.state).fail_email_query_status = status;
    }

    /// From now on, an `Email/query` answer lists at most `max` ids, however many `limit`
    /// asks, as a server that lowers the limit to its own maximum does (RFC 8620 §5.5;
    /// #2868 review).
    pub fn clamp_email_query_limit(&self, max: u64) {
        lock(&self.state).email_query_limit_max = Some(max);
    }

    /// From now on, `method` (such as `Email/query` or `Email/get`) answers the method error
    /// `kind` (RFC 8620 §3.6.2), such as `forbidden` (#1912 self-review). Ended by
    /// [`Self::accept_api`].
    pub fn fail_method_with(&self, method: &str, kind: &str) {
        lock(&self.state).fail_method = Some((method.to_owned(), kind.to_owned()));
    }

    /// From now on, an `Identity/get` whose `properties` name
    /// `htmlSignature` answers the method error `kind`; one that doesn't is
    /// answered as before (#2455 self-review). Ended by [`Self::accept_api`].
    pub fn fail_html_signature_get(&self, kind: &str) {
        lock(&self.state).fail_html_signature_get = Some(kind.to_owned());
    }

    /// The body of every API request [`Self::fail_email_get`] or
    /// [`Self::fail_email_query_with`] failed, oldest first (#1912).
    pub fn failed_api_bodies(&self) -> Vec<String> {
        lock(&self.state).failed_api_bodies.clone()
    }

    /// Ends [`Self::refuse_api`], [`Self::fail_email_get`] and [`Self::fail_email_query_with`]:
    /// API requests are answered again.
    pub fn accept_api(&self) {
        let mut state = lock(&self.state);
        state.refuse_api = false;
        state.fail_email_query_status = 0;
        state.fail_method = None;
        state.fail_html_signature_get = None;
        state.fail_email_get = false;
        state.fail_email_get_status = 0;
        state.fail_email_get_only = None;
        state.email_gets_before_failing = None;
    }

    /// Adds `keyword` to email `id` on the server, as another client would.
    /// `Email/changes` reports it as updated, unless it already had it.
    pub fn set_keyword(&self, id: &str, keyword: &str) {
        let mut state = lock(&self.state);
        let Some(e) = state.emails.iter_mut().find(|e| e.id == id) else {
            return;
        };
        if e.keywords.insert(keyword.to_owned()) {
            state.bump(Change::Updated, id);
        }
    }

    /// Moves email `id` out of mailbox `from` into `to` on the server, as
    /// another client would, without an API request (so it works while a
    /// request is held). `Email/changes` reports it as updated. An email
    /// not in `from` is left alone.
    pub fn move_email(&self, id: &str, from: &str, to: &str) {
        let mut state = lock(&self.state);
        let Some(e) = state.emails.iter_mut().find(|e| e.id == id) else {
            return;
        };
        if !e.mailboxes.remove(from) {
            return;
        }
        e.mailboxes.insert(to.to_owned());
        state.bump(Change::Updated, id);
    }

    /// From now on, changes to email `id` are refused with `forbidden`
    /// (RFC 8620 §5.3 SetError), as for a message the user may not change.
    pub fn refuse_changes(&self, id: &str) {
        lock(&self.state).refused.insert(id.to_owned());
    }

    /// From now on, email `id` is left out of `Email/set` replies, as a
    /// buggy server might do (#448). With `applied`, the change is still
    /// carried out; without, it isn't.
    pub fn omit_from_set_reply(&self, id: &str, applied: bool) {
        lock(&self.state).omitted.insert(id.to_owned(), applied);
    }

    /// From now on, email `id`'s entry in every `Email/get` answer carries
    /// a string property of `bytes` bytes, as an email with a very long
    /// recipient list or header would (#1519 review): enough of them make
    /// an answer over the client's cap.
    pub fn pad_email(&self, id: &str, bytes: usize) {
        lock(&self.state).padded.insert(id.to_owned(), bytes);
    }

    /// Like [`Self::pad_email`], but the padding is left out of an
    /// `Email/get` asking for `maxBodyValueBytes` of at most `small`: as an
    /// email with many large text parts, whose answer fits the cap once the
    /// values are asked for cut short (#2454).
    pub fn pad_email_unless_asked_small(&self, id: &str, bytes: usize, small: usize) {
        lock(&self.state)
            .padded_unless_small
            .insert(id.to_owned(), (bytes, small));
    }

    /// From now on, `maxBodyValueBytes` is not honoured: values come back
    /// whole, and the padding of [`Self::pad_email_unless_asked_small`]
    /// stays, as a server that ignores the argument would answer (#2454).
    pub fn ignore_max_body_value_bytes(&self) {
        lock(&self.state).ignores_max_body_value = true;
    }

    /// From now on, email `id` is left out of every `Email/get` answer, in
    /// neither `list` nor `notFound`, against RFC 8620 §5.1, as a server
    /// that cuts its answer short might do (#2524 review). The email stays
    /// on the server.
    pub fn leave_out_of_get(&self, id: &str) {
        lock(&self.state).left_out_of_get.insert(id.to_owned());
    }

    /// Like [`Self::leave_out_of_get`], for the next `Email/get` that asks
    /// for `id` only, as a server under load cutting one answer short might.
    pub fn leave_out_of_next_get(&self, id: &str) {
        lock(&self.state).left_out_of_next_get.insert(id.to_owned());
    }

    /// From now on, `Email/get` answers carry no `notFound`, against RFC
    /// 8620 §5.1, as a server that also leaves out `state` might (#2524
    /// self-review).
    pub fn omit_not_found_from_get(&self) {
        lock(&self.state).no_not_found_in_get = true;
    }

    /// Advertises `maxObjectsInGet` = `n` in the session and refuses a
    /// larger `Email/get` or `Identity/get` with `requestTooLarge` (RFC 8620
    /// §3.6.2).
    pub fn set_max_objects_in_get(&self, n: usize) {
        lock(&self.state).max_objects_in_get = Some(n);
    }

    /// From now on, an `Email/get` for no ids answers without `state`,
    /// against RFC 8620 §5.1, as a buggy server might (#1325 review).
    pub fn omit_state_from_empty_get(&self) {
        lock(&self.state).no_state_for_empty_get = true;
    }

    /// From now on, an `Email/get` for no ids is refused with
    /// `invalidArguments`, although RFC 8620 §5.1 allows it (#1325 review).
    pub fn refuse_empty_get(&self) {
        lock(&self.state).refuse_empty_get = true;
    }

    /// With `omit`, from now on an `Email/get` for some ids answers without
    /// `state`, against RFC 8620 §5.1, as a buggy server might (#1909);
    /// without, it gives it again.
    pub fn omit_state_from_get(&self, omit: bool) {
        lock(&self.state).no_state_for_get = omit;
    }

    /// From now on, `Email/changes` answers with an empty `newState`, as a
    /// server that can't give one might (#1909).
    pub fn blank_email_changes_state(&self) {
        lock(&self.state).blank_email_changes_state = true;
    }

    /// From now on, `Email/changes` answers with `hasMoreChanges: true`.
    pub fn more_email_changes(&self) {
        lock(&self.state).more_email_changes = true;
    }

    /// Adds an identity (a JSON object with at least `id` and `email`), as
    /// if the user had made it in the provider's settings (#1661). An
    /// identity with the same id is replaced and counts as updated.
    pub fn put_identity(&self, identity: Value) {
        let mut state = lock(&self.state);
        let Some(id) = identity
            .get("id")
            .and_then(Value::as_str)
            .map(str::to_owned)
        else {
            return;
        };
        let change = match state
            .identities
            .iter_mut()
            .find(|i| i.get("id").and_then(Value::as_str) == Some(id.as_str()))
        {
            Some(old) => {
                *old = identity;
                Change::Updated
            }
            None => {
                state.identities.push(identity);
                Change::Created
            }
        };
        state.bump_identity(change, &id);
        state.push_state_change("Identity");
    }

    /// The arguments of every `name` method call answered so far, oldest
    /// first (#2455).
    pub fn method_calls(&self, name: &str) -> Vec<Value> {
        lock(&self.state)
            .method_log
            .iter()
            .filter(|(n, _)| n == name)
            .map(|(_, a)| a.clone())
            .collect()
    }

    /// Removes an identity (#1661).
    pub fn remove_identity(&self, id: &str) {
        let mut state = lock(&self.state);
        state
            .identities
            .retain(|i| i.get("id").and_then(Value::as_str) != Some(id));
        state.bump_identity(Change::Destroyed, id);
        state.push_state_change("Identity");
    }

    /// From now on, `Identity/changes` from any earlier state is
    /// `cannotCalculateChanges` (RFC 8620 §5.2).
    pub fn forget_identity_changes(&self) {
        let mut state = lock(&self.state);
        state.identity_log_from = state.identity_version;
    }

    /// The session leaves out the submission capability from now on, as a
    /// read-only account's server would (#1661).
    pub fn drop_submission(&self) {
        lock(&self.state).no_submission = true;
    }

    /// From now on `Identity/get` gives an empty `state` (#1680 review).
    pub fn blank_identity_state(&self) {
        lock(&self.state).blank_identity_state = true;
    }

    /// The identity state string, `i<n>`.
    pub fn identity_state(&self) -> String {
        lock(&self.state).identity_state()
    }

    /// The submissions accepted so far.
    pub fn submissions(&self) -> Vec<FakeSubmission> {
        lock(&self.state).submissions.clone()
    }
    pub async fn shutdown(&self) {
        if let Some(handle) = self.shutdown.write().await.take() {
            handle.abort();
        }
    }
}

impl Drop for FakeJmap {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.shutdown.try_write() {
            if let Some(handle) = guard.take() {
                handle.abort();
            }
        }
    }
}

/// The absolute URL `redirect_session_to_host` sends `/.well-known/jmap` to.
/// A `host` that already names a port (`localhost:4443`) keeps it, so a
/// test can send the redirect to another port of the same host (#1189).
/// A whole URL from `redirect_session_to_url` is sent as it is.
fn redirect_target(config: &Config) -> Option<String> {
    let to = config.redirect_to.as_deref()?;
    if to.starts_with("https://") {
        return Some(to.to_owned());
    }
    Some(session_url(to, config.port))
}

/// `https://<host>[:port]/jmap/session`. A port is a colon after the name, or
/// after the `]` of a bracketed IPv6 address; a bare IPv6 address (`::1`)
/// gets brackets and `port` (#1553 review).
fn session_url(host: &str, port: u16) -> String {
    if !host.starts_with('[') && host.matches(':').count() > 1 {
        return format!("https://[{host}]:{port}/jmap/session");
    }
    let after_name = host.rsplit_once(']').map_or(host, |(_, rest)| rest);
    if after_name.contains(':') {
        format!("https://{host}/jmap/session")
    } else {
        format!("https://{host}:{port}/jmap/session")
    }
}

#[cfg(test)]
#[test]
fn session_urls_find_the_port() {
    for (host, want) in [
        ("localhost", "https://localhost:7/jmap/session"),
        ("localhost:9", "https://localhost:9/jmap/session"),
        ("[::1]", "https://[::1]:7/jmap/session"),
        ("[::1]:9", "https://[::1]:9/jmap/session"),
        ("::1", "https://[::1]:7/jmap/session"),
    ] {
        assert_eq!(session_url(host, 7), want, "{host}");
    }
}

fn reply(status: StatusCode, body: String, location: Option<&str>) -> Response<Full<Bytes>> {
    let mut b = Response::builder()
        .status(status)
        .header(hyper::header::CONTENT_TYPE, "application/json");
    if let Some(l) = location {
        b = b.header(hyper::header::LOCATION, l);
    }
    b.body(Full::new(Bytes::from(body)))
        .unwrap_or_else(|_| Response::new(Full::new(Bytes::from_static(b"{}"))))
}

fn reply_bytes(body: Vec<u8>) -> Response<Full<Bytes>> {
    Response::builder()
        .status(StatusCode::OK)
        .header(hyper::header::CONTENT_TYPE, "message/rfc822")
        .body(Full::new(Bytes::from(body)))
        .unwrap_or_else(|_| Response::new(Full::new(Bytes::new())))
}

/// Standard base64 decoding, enough to check Basic credentials.
fn base64_decode(s: &str) -> Option<Vec<u8>> {
    const A: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = Vec::new();
    let mut buf = 0u32;
    let mut bits = 0;
    for c in s.bytes().filter(|c| *c != b'=') {
        let v = u32::try_from(A.iter().position(|a| *a == c)?).ok()?;
        buf = (buf << 6) | v;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push(u8::try_from((buf >> bits) & 0xff).ok()?);
        }
    }
    Some(out)
}

fn authorized(value: Option<&str>, config: &Config) -> bool {
    let Some(v) = value else { return false };
    if let Some(token) = v.strip_prefix("Bearer ") {
        return config.token.as_deref().is_none_or(|t| t == token);
    }
    let Some(encoded) = v.strip_prefix("Basic ") else {
        return false;
    };
    if config.bearer_only {
        return false;
    }
    match &config.user {
        None => true,
        Some((user, pass)) => {
            base64_decode(encoded).is_some_and(|d| d == format!("{user}:{pass}").as_bytes())
        }
    }
}

fn session(config: &Config) -> String {
    let base = format!("https://{}:{}", config.session_host, config.port);
    let mut core_caps = json!({"maxSizeRequest": 10_000_000, "maxSizeUpload": 50_000_000});
    let (max_get, no_submission) = {
        let state = lock(&config.state);
        (state.max_objects_in_get, state.no_submission)
    };
    if let Some(n) = max_get {
        core_caps["maxObjectsInGet"] = json!(n);
    }
    let mut caps = json!({
        "urn:ietf:params:jmap:core": core_caps,
        "urn:ietf:params:jmap:mail": {},
    });
    let mut primary = json!({"urn:ietf:params:jmap:mail": "A1"});
    // The user it signs in, or the tests' usual one (#1687).
    let username = config
        .user
        .as_ref()
        .map_or("alice@example.org", |(user, _)| user.as_str());
    if !no_submission {
        caps[CAP_SUBMISSION] = json!({});
        primary[CAP_SUBMISSION] = json!("A1");
    }
    json!({
        "capabilities": caps,
        "accounts": {"A1": {"name": username, "isPersonal": true}},
        "primaryAccounts": primary,
        "username": username,
        "apiUrl": format!("{base}/api"),
        "downloadUrl": format!("{base}/download/{{accountId}}/{{blobId}}/{{name}}?type={{type}}"),
        "uploadUrl": format!("{base}/upload/{{accountId}}/"),
        "eventSourceUrl": format!("{base}/events"),
        "state": "session-1"
    })
    .to_string()
}

fn email_json(e: &Stored) -> Value {
    let mailboxes: Map<String, Value> = e
        .mailboxes
        .iter()
        .map(|m| (m.clone(), Value::Bool(true)))
        .collect();
    let keywords: Map<String, Value> = e
        .keywords
        .iter()
        .map(|k| (k.clone(), Value::Bool(true)))
        .collect();
    // `header:Name:asText` (RFC 8621 §4.1.2.3): the value, or null when absent (#264).
    let as_text = |name: &str| {
        let v = header(&e.raw, name);
        if v.is_empty() {
            Value::Null
        } else {
            Value::String(v)
        }
    };
    // RFC 8621 §4.1.4: the raw message's quoted attachment file name, as
    // `attachments` with `name`, `disposition` and `type` (#1441).
    let raw = String::from_utf8_lossy(&e.raw);
    let attachments: Vec<Value> = raw
        .split_once("Content-Disposition: attachment")
        .and_then(|(_, after)| after.split_once("filename=\""))
        .and_then(|(_, rest)| rest.split_once('"'))
        .map(|(name, _)| {
            json!({"name": name, "disposition": "attachment", "type": "application/pdf"})
        })
        .into_iter()
        .collect();
    json!({
        "attachments": attachments,
        "id": e.id, "blobId": e.blob_id, "threadId": format!("t-{}", e.id),
        "mailboxIds": mailboxes, "keywords": keywords,
        "size": e.raw.len(), "receivedAt": e.received_at, "sentAt": e.received_at,
        "messageId": [message_id_of(e)], "inReplyTo": null, "references": null,
        "from": [{"name": null, "email": e.from}], "to": [], "cc": [],
        "subject": e.subject, "hasAttachment": false, "preview": "",
        "header:X-Priority:asText": as_text("X-Priority"),
        "header:Importance:asText": as_text("Importance"),
        "header:Priority:asText": as_text("Priority")
    })
}

/// Adds `textBody`, its `bodyValues` and `bodyStructure` (RFC 8621
/// §4.1.4, §4.2) to an email's JSON, enough for the fake: the email's
/// plain text as one `text/plain` part, else its HTML as one `text/html`
/// part, else no part (an encrypted or attachment-only email). A value
/// over `max` bytes is cut at a character boundary and `isTruncated`.
fn add_text_body(json: &mut Value, e: &Stored, max: Option<usize>) {
    let raw = String::from_utf8_lossy(&e.raw);
    let content_type = header(&e.raw, "Content-Type");
    let lower = content_type.to_ascii_lowercase();
    let encrypted = lower.starts_with("multipart/encrypted") || lower.contains("pkcs7-mime");
    let parsed = mailcrane_mime::parse_message(&e.raw).ok();
    let has_plain = raw.to_ascii_lowercase().contains("text/plain") || content_type.is_empty();
    let part = parsed.filter(|_| !encrypted).and_then(|p| {
        if has_plain {
            p.text_plain.map(|t| ("text/plain", t))
        } else {
            p.text_html
                .map(|h| ("text/html", h.into_unsanitised_string()))
        }
    });
    let (text_body, values) = match part {
        Some((kind, mut value)) => {
            let truncated = max.is_some_and(|max| value.len() > max);
            if let Some(max) = max.filter(|_| truncated) {
                let mut cut = max;
                while !value.is_char_boundary(cut) {
                    cut = cut.saturating_sub(1);
                }
                value.truncate(cut);
            }
            (
                json!([{"partId": "1", "type": kind}]),
                json!({"1": {"value": value, "isEncodingProblem": false, "isTruncated": truncated}}),
            )
        }
        None => (json!([]), json!({})),
    };
    if let Some(object) = json.as_object_mut() {
        object.insert("textBody".into(), text_body);
        object.insert("bodyValues".into(), values);
        // The top part alone, enough for the fake: a single part is the
        // `textBody` part, a multipart lists no `subParts`.
        let top = lower.split(';').next().unwrap_or_default().trim();
        let structure = if top.is_empty() || top.starts_with("text/") {
            json!({"partId": "1", "type": if top.is_empty() { "text/plain" } else { top }})
        } else {
            json!({"partId": null, "type": top})
        };
        object.insert("bodyStructure".into(), structure);
    }
}

/// An email's Message-ID without angle brackets: the raw message's header when
/// it has one (so two emails can share it, #979), else one made from its id.
fn message_id_of(e: &Stored) -> String {
    let raw = header(&e.raw, "Message-ID");
    let id = raw.trim().trim_start_matches('<').trim_end_matches('>');
    if id.is_empty() {
        format!("{}@example.org", e.id)
    } else {
        id.to_owned()
    }
}

/// A header's value from a raw message, enough for the fake.
fn header(raw: &[u8], name: &str) -> String {
    let text = String::from_utf8_lossy(raw);
    let prefix = format!("{}:", name.to_ascii_lowercase());
    text.lines()
        .take_while(|l| !l.is_empty())
        .find(|l| l.to_ascii_lowercase().starts_with(&prefix))
        .map(|l| l[prefix.len()..].trim().to_owned())
        .unwrap_or_default()
}

/// Whether an `Email/query` filter (RFC 8621 §4.4.1) keeps an email, enough for the fake (#1572): a
/// `FilterOperator` (`AND`, `OR`, `NOT`) or a `FilterCondition` with `inMailbox`, `text`, `from`, `to`,
/// `subject`, `hasKeyword` and `notKeyword`. Text matches case-insensitively as a substring: `text`
/// anywhere in the raw message, `from`, `to` and `subject` in that header. Unknown properties keep it.
fn filter_keeps(e: &Stored, filter: &Value) -> bool {
    let Some(filter) = filter.as_object() else {
        return true;
    };
    if let Some(op) = filter.get("operator").and_then(Value::as_str) {
        let conditions: Vec<&Value> = filter
            .get("conditions")
            .and_then(Value::as_array)
            .map(|c| c.iter().collect())
            .unwrap_or_default();
        return match op {
            "AND" => conditions.iter().all(|c| filter_keeps(e, c)),
            "OR" => conditions.iter().any(|c| filter_keeps(e, c)),
            _ => !conditions.iter().any(|c| filter_keeps(e, c)),
        };
    }
    let contains = |hay: &str, needle: &str| hay.to_lowercase().contains(&needle.to_lowercase());
    filter.iter().all(|(name, value)| {
        let wanted = value.as_str().unwrap_or_default();
        match name.as_str() {
            "inMailbox" => e.mailboxes.contains(wanted),
            "text" => contains(&String::from_utf8_lossy(&e.raw), wanted),
            "from" => contains(&e.from, wanted) || contains(&header(&e.raw, "From"), wanted),
            "to" => contains(&header(&e.raw, "To"), wanted),
            "cc" => contains(&header(&e.raw, "Cc"), wanted),
            "subject" => contains(&e.subject, wanted),
            // RFC 3339 in UTC compares as text.
            "before" => e.received_at.as_str() < wanted,
            "hasKeyword" => e.keywords.contains(wanted),
            "notKeyword" => !e.keywords.contains(wanted),
            // No email here has an attachment (`hasAttachment` is served false).
            "hasAttachment" => value.as_bool() == Some(false),
            _ => true,
        }
    })
}

/// Applies an `Email/set` patch (RFC 8620 §5.3) to an email.
fn apply_patch(e: &mut Stored, patch: &Map<String, Value>) {
    let unescape = |t: &str| t.replace("~1", "/").replace("~0", "~");
    for (path, value) in patch {
        let on = value.as_bool() == Some(true);
        let (set, key) = if let Some(k) = path.strip_prefix("keywords/") {
            (&mut e.keywords, unescape(k))
        } else if let Some(k) = path.strip_prefix("mailboxIds/") {
            (&mut e.mailboxes, unescape(k))
        } else if path == "keywords" || path == "mailboxIds" {
            let whole: BTreeSet<String> = value
                .as_object()
                .map(|o| o.keys().cloned().collect())
                .unwrap_or_default();
            if path == "keywords" {
                e.keywords = whole;
            } else {
                e.mailboxes = whole;
            }
            continue;
        } else {
            continue;
        };
        if on {
            set.insert(key);
        } else {
            set.remove(&key);
        }
    }
}

/// Resolves `#creationId` references (RFC 8620 §5.3) from earlier calls in
/// the same request.
fn resolve(id: &str, created: &HashMap<String, String>) -> Option<String> {
    match id.strip_prefix('#') {
        Some(cid) => created.get(cid).cloned(),
        None => Some(id.to_owned()),
    }
}

fn email_set(state: &mut State, args: &Value, id: &str) -> Value {
    let old_state = state.email_state();
    let mut updated = Map::new();
    let mut not_updated = Map::new();
    if let Some(update) = args.get("update").and_then(Value::as_object) {
        for (eid, patch) in update {
            if state.refused.contains(eid) {
                not_updated.insert(eid.clone(), json!({"type": "forbidden"}));
                continue;
            }
            let omitted = state.omitted.get(eid).copied();
            if omitted == Some(false) {
                continue;
            }
            match (state.email(eid), patch.as_object()) {
                (Some(e), Some(p)) => {
                    apply_patch(e, p);
                    if omitted.is_none() {
                        updated.insert(eid.clone(), Value::Null);
                    }
                    state.bump(Change::Updated, eid);
                }
                (None, _) => {
                    not_updated.insert(eid.clone(), json!({"type": "notFound"}));
                }
                (Some(_), None) => {
                    not_updated.insert(eid.clone(), json!({"type": "invalidPatch"}));
                }
            }
        }
    }
    let mut destroyed = Vec::new();
    let mut not_destroyed = Map::new();
    if let Some(ids) = args.get("destroy").and_then(Value::as_array) {
        for eid in ids.iter().filter_map(Value::as_str) {
            if state.refused.contains(eid) {
                not_destroyed.insert(eid.to_owned(), json!({"type": "forbidden"}));
                continue;
            }
            let omitted = state.omitted.get(eid).copied();
            if omitted == Some(false) {
                continue;
            }
            let before = state.emails.len();
            state.emails.retain(|e| e.id != eid);
            if state.emails.len() < before {
                if omitted.is_none() {
                    destroyed.push(eid.to_owned());
                }
                state.bump(Change::Destroyed, eid);
            } else {
                not_destroyed.insert(eid.to_owned(), json!({"type": "notFound"}));
            }
        }
    }
    let new_state = state.email_state();
    json!(["Email/set", {
        "accountId": "A1", "oldState": old_state, "newState": new_state,
        "updated": updated, "notUpdated": not_updated,
        "destroyed": destroyed, "notDestroyed": not_destroyed
    }, id])
}

fn email_import(
    state: &mut State,
    args: &Value,
    id: &str,
    created_ids: &mut HashMap<String, String>,
) -> Value {
    let old_state = state.email_state();
    let mut created = Map::new();
    let mut not_created = Map::new();
    if let Some(emails) = args.get("emails").and_then(Value::as_object) {
        for (cid, spec) in emails {
            let blob_id = spec
                .get("blobId")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let Some(raw) = state.blobs.get(blob_id).cloned() else {
                not_created.insert(cid.clone(), json!({"type": "blobNotFound"}));
                continue;
            };
            let keys = |k: &str| -> BTreeSet<String> {
                spec.get(k)
                    .and_then(Value::as_object)
                    .map(|o| o.keys().cloned().collect())
                    .unwrap_or_default()
            };
            // A mailbox that doesn't exist (deleted by another client) is
            // an invalid `mailboxIds` (RFC 8621 §4.8, RFC 8620 §5.3).
            let mailboxes = keys("mailboxIds");
            if !mailboxes
                .iter()
                .all(|m| state.mailboxes.iter().any(|b| &b.id == m))
            {
                not_created.insert(
                    cid.clone(),
                    json!({"type": "invalidProperties", "properties": ["mailboxIds"]}),
                );
                continue;
            }
            let new_id = state.next_id("imp");
            state.emails.push(Stored {
                id: new_id.clone(),
                blob_id: blob_id.to_owned(),
                // The client's `receivedAt` (RFC 8621 §4.8), else a fixed now.
                received_at: spec
                    .get("receivedAt")
                    .and_then(Value::as_str)
                    .unwrap_or("2026-11-25T08:00:00Z")
                    .into(),
                subject: header(&raw, "Subject"),
                from: header(&raw, "From"),
                raw: raw.clone(),
                mailboxes,
                keywords: keys("keywords"),
            });
            created_ids.insert(cid.clone(), new_id.clone());
            created.insert(
                cid.clone(),
                json!({"id": new_id, "blobId": blob_id, "threadId": format!("t-{new_id}"), "size": raw.len()}),
            );
            state.bump(Change::Created, &new_id);
        }
    }
    let new_state = state.email_state();
    json!(["Email/import", {
        "accountId": "A1", "oldState": old_state, "newState": new_state,
        "created": created, "notCreated": not_created
    }, id])
}

/// `EmailSubmission/set` (RFC 8621 §7.5), followed by the implicit
/// `Email/set` for `onSuccessUpdateEmail` and `onSuccessDestroyEmail`.
fn submission_set(
    state: &mut State,
    args: &Value,
    id: &str,
    created_ids: &mut HashMap<String, String>,
) -> Vec<Value> {
    let mut created = Map::new();
    let mut not_created = Map::new();
    if let Some(create) = args.get("create").and_then(Value::as_object) {
        for (cid, spec) in create {
            let identity = spec
                .get("identityId")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let email = spec
                .get("emailId")
                .and_then(Value::as_str)
                .and_then(|e| resolve(e, created_ids));
            let email = email.filter(|e| state.emails.iter().any(|s| s.id == *e));
            let mail_from = spec
                .pointer("/envelope/mailFrom/email")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            let rcpt_to: Vec<String> = spec
                .pointer("/envelope/rcptTo")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(|r| r.get("email")?.as_str().map(str::to_owned))
                        .collect()
                })
                .unwrap_or_default();
            if email.is_some() && state.refuse_submissions > 0 {
                state.refuse_submissions -= 1;
                not_created.insert(cid.clone(), json!({"type": "forbiddenToSend"}));
                continue;
            }
            // RFC 8621 §7.5: the identity must exist, and the envelope's
            // From must be its address (or under its `*@domain`).
            let known = state
                .identities
                .iter()
                .find(|i| i.get("id").and_then(Value::as_str) == Some(identity))
                .and_then(|i| i.get("email").and_then(Value::as_str))
                .map(str::to_ascii_lowercase);
            let from = mail_from.to_ascii_lowercase();
            let allowed = known
                .as_deref()
                .is_some_and(|e| match e.strip_prefix("*@") {
                    Some(domain) => from.rsplit_once('@').is_some_and(|(_, d)| d == domain),
                    None => e == from,
                });
            // An unknown identity is `invalidProperties` below; a known one
            // with another address is `forbiddenFrom`.
            if email.is_some() && known.is_some() && !allowed {
                not_created.insert(cid.clone(), json!({"type": "forbiddenFrom"}));
                continue;
            }
            match email {
                Some(email_id) if allowed && !rcpt_to.is_empty() => {
                    let sub_id = state.next_id("sub");
                    state.submissions.push(FakeSubmission {
                        id: sub_id.clone(),
                        identity_id: identity.to_owned(),
                        email_id: email_id.clone(),
                        mail_from,
                        rcpt_to,
                    });
                    created_ids.insert(cid.clone(), sub_id.clone());
                    created.insert(cid.clone(), json!({"id": sub_id, "undoStatus": "final"}));
                }
                _ => {
                    not_created.insert(cid.clone(), json!({"type": "invalidProperties"}));
                }
            }
        }
    }
    let mut out = vec![json!(["EmailSubmission/set", {
        "accountId": "A1", "oldState": "s1", "newState": "s2",
        "created": created, "notCreated": not_created
    }, id])];
    // The email a submission (by id or `#creation-id`) was for.
    let email_of = |state: &State, sub_ref: &str| {
        let sub_id = resolve(sub_ref, created_ids)?;
        state
            .submissions
            .iter()
            .find(|s| s.id == sub_id)
            .map(|s| s.email_id.clone())
    };
    let mut update = Map::new();
    if let Some(updates) = args.get("onSuccessUpdateEmail").and_then(Value::as_object) {
        for (sub_ref, patch) in updates {
            if let Some(email_id) = email_of(state, sub_ref) {
                update.insert(email_id, patch.clone());
            }
        }
    }
    let destroy: Vec<String> = args
        .get("onSuccessDestroyEmail")
        .and_then(Value::as_array)
        .map(|refs| {
            refs.iter()
                .filter_map(Value::as_str)
                .filter_map(|r| email_of(state, r))
                .collect()
        })
        .unwrap_or_default();
    if !update.is_empty() || !destroy.is_empty() {
        out.push(email_set(
            state,
            &json!({"update": update, "destroy": destroy}),
            id,
        ));
    }
    out
}

fn method_responses(
    name: &str,
    args: &Value,
    id: &str,
    using: &[&str],
    config: &Config,
    created_ids: &mut HashMap<String, String>,
) -> Vec<Value> {
    // RFC 8620 §3.6.2: a method from a capability not in `using` is unknown.
    let needs_submission = matches!(
        name,
        "Identity/get" | "Identity/changes" | "EmailSubmission/set"
    );
    if needs_submission && !using.contains(&CAP_SUBMISSION) {
        return vec![json!(["error", {"type": "unknownMethod"}, id])];
    }
    let mut state = lock(&config.state);
    let state = &mut *state;
    state.method_log.push((name.to_owned(), args.clone()));
    let one = match name {
        "Mailbox/set" => mailbox_set(state, args, id),
        "PushSubscription/set" => push_set(state, args, id),
        "Mailbox/get" => {
            let list: Vec<Value> = state
                .mailboxes
                .iter()
                .map(|m| {
                    json!({
                        "id": m.id, "name": m.name, "role": m.role, "parentId": m.parent_id,
                        "totalEmails": 0, "unreadEmails": 0, "sortOrder": 0
                    })
                })
                .collect();
            json!(["Mailbox/get", {"accountId": "A1", "state": state.mailbox_state(), "list": list, "notFound": []}, id])
        }
        _ if state.fail_method.as_ref().is_some_and(|(m, _)| m == name) => {
            let kind = state.fail_method.as_ref().map(|(_, k)| k.clone());
            json!(["error", {"type": kind}, id])
        }
        "Identity/get" | "Identity/changes" if state.no_submission => {
            json!(["error", {"type": "accountNotSupportedByMethod"}, id])
        }
        "Identity/get"
            if state.fail_html_signature_get.is_some()
                && args["properties"]
                    .as_array()
                    .is_some_and(|p| p.iter().any(|p| p == "htmlSignature")) =>
        {
            json!(["error", {"type": state.fail_html_signature_get.clone()}, id])
        }
        "Identity/get" => {
            // RFC 8620 §5.1: `ids` null means every identity.
            let wanted: Option<Vec<&str>> = args
                .get("ids")
                .and_then(Value::as_array)
                .map(|a| a.iter().filter_map(Value::as_str).collect());
            // RFC 8620 §5.1: more ids than maxObjectsInGet is refused.
            if let (Some(w), Some(n)) = (&wanted, state.max_objects_in_get) {
                if w.len() > n {
                    return vec![json!(["error", {"type": "requestTooLarge"}, id])];
                }
            }
            let id_of = |i: &Value| {
                i.get("id")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned()
            };
            // RFC 8620 §5.1: only the `properties` asked for, and `id`
            // always (#2455).
            let properties: Option<Vec<&str>> = args
                .get("properties")
                .and_then(Value::as_array)
                .map(|a| a.iter().filter_map(Value::as_str).collect());
            let list: Vec<Value> = state
                .identities
                .iter()
                .filter(|i| {
                    wanted
                        .as_ref()
                        .is_none_or(|w| w.contains(&id_of(i).as_str()))
                })
                .map(|i| match (&properties, i.as_object()) {
                    (Some(p), Some(o)) => Value::Object(
                        o.iter()
                            .filter(|(k, _)| k.as_str() == "id" || p.contains(&k.as_str()))
                            .map(|(k, v)| (k.clone(), v.clone()))
                            .collect(),
                    ),
                    _ => i.clone(),
                })
                .collect();
            let not_found: Vec<&str> = wanted
                .iter()
                .flatten()
                .filter(|w| !state.identities.iter().any(|i| id_of(i) == **w))
                .copied()
                .collect();
            let get_state = if state.blank_identity_state {
                String::new()
            } else {
                state.identity_state()
            };
            json!(["Identity/get", {
                "accountId": "A1", "state": get_state, "notFound": not_found,
                "list": list
            }, id])
        }
        "Identity/changes" => {
            let since = args
                .get("sinceState")
                .and_then(Value::as_str)
                .unwrap_or_default();
            match state.identity_changes_since(since) {
                Some(changes) => json!(["Identity/changes", changes, id]),
                None => json!(["error", {"type": "cannotCalculateChanges"}, id]),
            }
        }
        "Email/query" if config.anchor_error.is_some() && args.get("anchor").is_some() => {
            json!(["error", {"type": config.anchor_error}, id])
        }
        "Email/query" if state.emails.is_empty() && args.get("anchor").is_none() => {
            json!(["Email/query", {"ids": [], "position": 0, "total": 0}, id])
        }
        "Email/query" if args.pointer("/filter/header").is_some() => {
            // The `header` filter condition (RFC 8621 §4.4.1), for `Message-ID` only: the header holds the value.
            let wanted = args
                .pointer("/filter/header/1")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let name = args
                .pointer("/filter/header/0")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let ids: Vec<&str> = state
                .emails
                .iter()
                .filter(|e| {
                    !wanted.is_empty()
                        && name.eq_ignore_ascii_case("Message-ID")
                        && format!("<{}>", message_id_of(e)).contains(wanted)
                })
                .map(|e| e.id.as_str())
                .collect();
            json!(["Email/query", {
                "accountId": "A1", "queryState": "q1", "canCalculateChanges": false,
                "position": 0, "ids": ids, "total": ids.len()
            }, id])
        }
        "Email/query" => {
            let filter = args.get("filter").cloned().unwrap_or(Value::Null);
            // Newest first; RFC 3339 in UTC sorts as text.
            let mut matching: Vec<&Stored> = state
                .emails
                .iter()
                .filter(|e| filter.is_object() && filter_keeps(e, &filter))
                .collect();
            matching.sort_by(|a, b| b.received_at.cmp(&a.received_at));
            // An anchor sets the start, and `position` is ignored (RFC 8620
            // §5.5); one not in the results fails the call.
            let position = match args.get("anchor").and_then(Value::as_str) {
                Some(anchor) => {
                    let Some(at) = matching.iter().position(|e| e.id == anchor) else {
                        return vec![json!(["error", {"type": "anchorNotFound"}, id])];
                    };
                    let offset = args
                        .get("anchorOffset")
                        .and_then(Value::as_i64)
                        .unwrap_or(0);
                    let at = i64::try_from(at).unwrap_or(i64::MAX).saturating_add(offset);
                    u64::try_from(at.max(0)).unwrap_or(0)
                }
                None => args.get("position").and_then(Value::as_u64).unwrap_or(0),
            };
            let limit = args.get("limit").and_then(Value::as_u64).unwrap_or(100);
            let limit = state
                .email_query_limit_max
                .map_or(limit, |max| limit.min(max));
            let ids: Vec<&str> = matching
                .iter()
                .skip(usize::try_from(position).unwrap_or(usize::MAX))
                .take(usize::try_from(limit).unwrap_or(usize::MAX))
                .map(|e| e.id.as_str())
                .collect();
            json!(["Email/query", {
                "accountId": "A1", "queryState": "q1", "canCalculateChanges": false,
                "position": position, "ids": ids, "total": matching.len()
            }, id])
        }
        "Email/get" if state.emails.is_empty() => json!(["Email/get", {"list": []}, id]),
        "Email/get" => {
            let wanted: Vec<&str> = args
                .get("ids")
                .and_then(Value::as_array)
                .map(|a| a.iter().filter_map(Value::as_str).collect())
                .unwrap_or_default();
            if state.max_objects_in_get.is_some_and(|n| wanted.len() > n) {
                return vec![json!(["error", {"type": "requestTooLarge"}, id])];
            }
            if wanted.is_empty() && state.refuse_empty_get {
                return vec![json!(["error", {"type": "invalidArguments"}, id])];
            }
            if wanted.is_empty() && state.no_state_for_empty_get {
                return vec![
                    json!(["Email/get", {"accountId": "A1", "list": [], "notFound": []}, id]),
                ];
            }
            // RFC 8621 §4.2: the `textBody` values, cut at `maxBodyValueBytes` (#2052).
            let text_values =
                args.get("fetchTextBodyValues").and_then(Value::as_bool) == Some(true);
            let max_value = args
                .get("maxBodyValueBytes")
                .and_then(Value::as_u64)
                .and_then(|n| usize::try_from(n).ok())
                .filter(|n| *n > 0);
            let asked_value = max_value;
            let max_value = max_value.filter(|_| !state.ignores_max_body_value);
            let once: Vec<String> = wanted
                .iter()
                .filter(|w| state.left_out_of_next_get.contains(**w))
                .map(|w| (*w).to_owned())
                .collect();
            for w in &once {
                state.left_out_of_next_get.remove(w);
            }
            let wanted: Vec<&str> = wanted
                .into_iter()
                .filter(|w| !state.left_out_of_get.contains(*w) && !once.iter().any(|o| o == w))
                .collect();
            let list: Vec<Value> = wanted
                .iter()
                .filter_map(|w| state.emails.iter().find(|e| e.id == *w))
                .map(|e| {
                    let mut json = email_json(e);
                    if text_values {
                        add_text_body(&mut json, e, max_value);
                    }
                    let small_pad = state
                        .padded_unless_small
                        .get(&e.id)
                        .filter(|(_, small)| {
                            state.ignores_max_body_value
                                || asked_value.is_none_or(|asked| asked > *small)
                        })
                        .map(|(n, _)| n);
                    if let (Some(n), Some(o)) =
                        (state.padded.get(&e.id).or(small_pad), json.as_object_mut())
                    {
                        o.insert(
                            "header:X-Padding:asText".into(),
                            Value::String("x".repeat(*n)),
                        );
                    }
                    json
                })
                .collect();
            let not_found: Vec<&str> = wanted
                .iter()
                .copied()
                .filter(|w| !state.emails.iter().any(|e| e.id == *w))
                .collect();
            let mut answer = json!({"accountId": "A1", "list": list, "notFound": not_found});
            if let Some(o) = answer.as_object_mut() {
                if !state.no_state_for_get {
                    o.insert("state".into(), Value::String(state.email_state()));
                }
                if state.no_not_found_in_get {
                    o.remove("notFound");
                }
            }
            json!(["Email/get", answer, id])
        }
        // No sinceState at all: the smoke test's bare call gets an empty answer.
        "Email/changes" if args.get("sinceState").is_none() => json!(["Email/changes", {
            "accountId": "A1", "oldState": state.email_state(), "newState": state.email_state(),
            "hasMoreChanges": false, "created": [], "updated": [], "destroyed": []
        }, id]),
        "Email/changes" => match args
            .get("sinceState")
            .and_then(Value::as_str)
            .and_then(|since| state.changes_since(since))
        {
            Some(mut changes) => {
                if state.blank_email_changes_state {
                    changes["newState"] = json!("");
                }
                if state.more_email_changes {
                    changes["hasMoreChanges"] = json!(true);
                }
                json!(["Email/changes", changes, id])
            }
            None => json!(["error", {"type": "cannotCalculateChanges"}, id]),
        },
        "Email/set" => email_set(state, args, id),
        "Email/import" => email_import(state, args, id, created_ids),
        "EmailSubmission/set" => return submission_set(state, args, id, created_ids),
        _ => json!(["error", {"type": "unknownMethod"}, id]),
    };
    vec![one]
}

/// `Fault::HoldOnce`: the first API request whose body contains its text
/// (or session or download request whose path does) waits until the test
/// releases it (#655).
async fn hold_if_asked(config: &Config, body: &[u8]) {
    let body = String::from_utf8_lossy(body);
    for fault in &config.faults {
        if let Fault::HoldOnce { text, hold } = fault {
            let first = body.contains(text.as_str())
                && match config.held.lock() {
                    Ok(mut held) if !held.contains(text) => {
                        held.push(text.clone());
                        true
                    }
                    _ => false,
                };
            if first {
                hold.hold().await;
            }
        }
    }
}

async fn body_bytes(request: Request<hyper::body::Incoming>) -> Vec<u8> {
    request
        .collect()
        .await
        .map(|body| body.to_bytes().to_vec())
        .unwrap_or_default()
}

async fn jmap_response(
    request: Request<hyper::body::Incoming>,
    requests: Arc<RwLock<Vec<JmapSentRequest>>>,
    config: Arc<Config>,
) -> Result<Response<Full<Bytes>>, Infallible> {
    let path = request.uri().path().to_string();
    let method = request.method().to_string();
    let headers = request.headers();
    requests.write().await.push(JmapSentRequest {
        method: method.clone(),
        path: path.clone(),
        query: request.uri().query().unwrap_or_default().to_owned(),
        host: headers
            .get(hyper::header::HOST)
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default()
            .to_owned(),
        authorized: headers.contains_key(hyper::header::AUTHORIZATION),
        scheme: headers
            .get(hyper::header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.split(' ').next())
            .map(str::to_owned),
    });
    let session_path = path == "/.well-known/jmap" || path == "/jmap/session";
    if config.open_session && session_path {
        if let (Some(to), "/.well-known/jmap") = (redirect_target(&config), path.as_str()) {
            return Ok(reply(
                StatusCode::TEMPORARY_REDIRECT,
                String::new(),
                Some(&to),
            ));
        }
        return Ok(reply(StatusCode::OK, session(&config), None));
    }
    if config.faults.contains(&Fault::RejectLogin) {
        return Ok(reply(StatusCode::UNAUTHORIZED, String::new(), None));
    }
    let auth = request
        .headers()
        .get(hyper::header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok());
    if !authorized(auth, &config) || lock(&config.state).password_revoked {
        let mut refused = reply(StatusCode::UNAUTHORIZED, String::new(), None);
        let challenge = if config.bearer_only {
            Some("Bearer realm=\"jmap\"")
        } else if config.bearer_beside_basic {
            Some("Basic realm=\"jmap\", Bearer realm=\"jmap\"")
        } else {
            None
        };
        if let Some(challenge) = challenge {
            refused.headers_mut().insert(
                hyper::header::WWW_AUTHENTICATE,
                hyper::header::HeaderValue::from_static(challenge),
            );
        }
        return Ok(refused);
    }
    let is_post = method == Method::POST.as_str();
    Ok(match path.as_str() {
        "/.well-known/jmap" if config.redirect_to.is_some() => reply(
            StatusCode::TEMPORARY_REDIRECT,
            String::new(),
            redirect_target(&config).as_deref(),
        ),
        "/.well-known/jmap" if config.redirect_session => reply(
            StatusCode::TEMPORARY_REDIRECT,
            String::new(),
            Some("/jmap/session"),
        ),
        "/.well-known/jmap" | "/jmap/session" => {
            // `Fault::HoldOnce` with the path: a login held before it's
            // answered (#1416).
            hold_if_asked(&config, path.as_bytes()).await;
            reply(StatusCode::OK, session(&config), None)
        }
        p if p.starts_with("/download/A1/") => {
            // `Fault::HoldOnce` with the path: a download the server never
            // answers until released (#2340).
            hold_if_asked(&config, path.as_bytes()).await;
            let blob = p.trim_start_matches("/download/A1/").split('/').next();
            let state = lock(&config.state);
            if state.downloads_unauthorized {
                return Ok(reply(StatusCode::UNAUTHORIZED, String::new(), None));
            }
            if blob.is_some_and(|b| state.refused_blobs.contains(b)) {
                return Ok(reply(StatusCode::FORBIDDEN, String::new(), None));
            }
            if blob.is_some_and(|b| state.lost_blobs.contains(b)) {
                return Ok(reply(StatusCode::NOT_FOUND, String::new(), None));
            }
            if let Some(status) = blob.and_then(|b| state.failing_blobs.get(b)) {
                let status =
                    StatusCode::from_u16(*status).unwrap_or(StatusCode::SERVICE_UNAVAILABLE);
                return Ok(reply(status, String::new(), None));
            }
            let raw = state
                .emails
                .iter()
                .find(|e| blob == Some(e.blob_id.as_str()))
                .map(|e| e.raw.clone())
                .or_else(|| blob.and_then(|b| state.blobs.get(b).cloned()));
            match raw {
                Some(raw) => reply_bytes(raw),
                None => reply(StatusCode::NOT_FOUND, String::new(), None),
            }
        }
        // RFC 8620 §6.1: the body is the blob; the answer names it.
        "/upload/A1/" if is_post && lock(&config.state).refuse_uploads => {
            reply(StatusCode::FORBIDDEN, String::new(), None)
        }
        "/upload/A1/" if is_post && upload_fails(&config.state) => {
            let status = lock(&config.state)
                .uploads_before_failing
                .map_or(500, |(_, status)| status);
            let status = StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
            reply(status, String::new(), None)
        }
        "/upload/A1/" if is_post => {
            let content_type = request
                .headers()
                .get(hyper::header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok())
                .unwrap_or("application/octet-stream")
                .to_owned();
            let bytes = body_bytes(request).await;
            let mut state = lock(&config.state);
            let blob_id = state.next_id("up");
            let size = bytes.len();
            state.blobs.insert(blob_id.clone(), bytes);
            reply(
                StatusCode::CREATED,
                json!({"accountId": "A1", "blobId": blob_id, "type": content_type, "size": size})
                    .to_string(),
                None,
            )
        }
        "/api" if is_post && lock(&config.state).refuse_api => {
            reply(StatusCode::FORBIDDEN, String::new(), None)
        }
        "/api" if is_post => {
            let bytes = body_bytes(request).await;
            hold_if_asked(&config, &bytes).await;
            let text = String::from_utf8_lossy(&bytes).into_owned();
            let failing = {
                let mut state = lock(&config.state);
                let mut named = state
                    .fail_email_get_only
                    .as_ref()
                    .is_none_or(|id| text.contains(&format!("\"{id}\"")));
                if let Some(left) = state.email_gets_before_failing.as_mut() {
                    if *left > 0 && text.contains("\"Email/get\"") {
                        *left = left.saturating_sub(1);
                        named = false;
                    }
                }
                let failing = (state.fail_email_get && named && text.contains("\"Email/get\""))
                    .then_some(state.fail_email_get_status)
                    .or_else(|| {
                        (state.fail_email_query_status != 0 && text.contains("\"Email/query\""))
                            .then_some(state.fail_email_query_status)
                    });
                if failing.is_some() {
                    state.failed_api_bodies.push(text.clone());
                }
                failing
            };
            if let Some(status) = failing {
                let status = StatusCode::from_u16(if status == 0 { 500 } else { status })
                    .unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
                return Ok(reply(status, String::new(), None));
            }
            lock(&config.state).api_bodies.push(text);
            match serde_json::from_slice::<Value>(&bytes) {
                Ok(v) => {
                    let using: Vec<&str> = v
                        .get("using")
                        .and_then(Value::as_array)
                        .map(|a| a.iter().filter_map(Value::as_str).collect())
                        .unwrap_or_default();
                    // RFC 8620 §3.4: responses in order, same call id.
                    let calls = v
                        .get("methodCalls")
                        .and_then(Value::as_array)
                        .cloned()
                        .unwrap_or_default();
                    let mut created_ids = HashMap::new();
                    let responses: Vec<Value> = calls
                        .iter()
                        .filter_map(|c| {
                            let c = c.as_array()?;
                            Some(method_responses(
                                c.first()?.as_str()?,
                                c.get(1).unwrap_or(&Value::Null),
                                c.get(2)?.as_str()?,
                                &using,
                                &config,
                                &mut created_ids,
                            ))
                        })
                        .flatten()
                        .collect();
                    reply(
                        StatusCode::OK,
                        json!({"methodResponses": responses, "sessionState": "session-1"})
                            .to_string(),
                        None,
                    )
                }
                Err(_) => reply(
                    StatusCode::BAD_REQUEST,
                    json!({"type": "urn:ietf:params:jmap:error:notJSON", "status": 400})
                        .to_string(),
                    None,
                ),
            }
        }
        _ => reply(
            StatusCode::NOT_FOUND,
            r#"{"error":"not found"}"#.into(),
            None,
        ),
    })
}

/// `Mailbox/set` (RFC 8621 §2.5): one create, update or destroy at a time
/// is all the app sends. Names must be unique among siblings, a mailbox
/// can't move under itself, and destroying one with children or (without
/// `onDestroyRemoveEmails`) emails is refused.
/// `PushSubscription/set` (RFC 8620 §7.2): create sends a verification
/// push, `verificationCode` must match it, and destroying an unknown id is
/// `notFound`.
fn push_set(state: &mut State, args: &Value, id: &str) -> Value {
    let mut created = Map::new();
    let mut not_created = Map::new();
    let mut updated = Map::new();
    let mut not_updated = Map::new();
    let mut destroyed = Vec::new();
    let mut not_destroyed = Map::new();
    let invalid = || json!({"type": "invalidProperties"});
    for (key, sub) in args
        .get("create")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
    {
        let text = |name: &str| sub.get(name).and_then(Value::as_str).map(str::to_owned);
        let (Some(device), Some(url)) = (text("deviceClientId"), text("url")) else {
            not_created.insert(key.clone(), invalid());
            continue;
        };
        let types: Vec<String> = sub
            .get("types")
            .and_then(Value::as_array)
            .map(|t| {
                t.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        // RFC 8620 §7.2: the URL must be https, and a client may not set
        // its own verification code.
        if !url.starts_with("https://") || sub.get("verificationCode").is_some() {
            not_created.insert(key.clone(), invalid());
            continue;
        }
        let keys = sub.get("keys").and_then(|k| {
            Some((
                k.get("p256dh")?.as_str()?.to_owned(),
                k.get("auth")?.as_str()?.to_owned(),
            ))
        });
        let push_id = state.next_id("P");
        let code = format!("code-{push_id}");
        let cap = state.push_expiry_cap.clone();
        let expires = cap.clone().or_else(|| text("expires"));
        state.pushes.push(FakePush {
            url: url.clone(),
            body: json!({"@type": "PushVerification", "pushSubscriptionId": push_id, "verificationCode": code})
                .to_string(),
        });
        state.push_subscriptions.push(FakePushSubscription {
            id: push_id.clone(),
            device_client_id: device,
            url,
            types,
            keys,
            expires,
            verified: false,
            verification_code: code,
        });
        // `expires` comes back only when the server changed it (RFC 8620 §5.3).
        created.insert(
            key.clone(),
            json!({"id": push_id, "keys": null, "expires": cap}),
        );
    }
    for (push_id, patch) in args
        .get("update")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
    {
        let cap = state.push_expiry_cap.clone();
        let Some(sub) = state
            .push_subscriptions
            .iter_mut()
            .find(|p| &p.id == push_id)
        else {
            not_updated.insert(push_id.clone(), json!({"type": "notFound"}));
            continue;
        };
        if let Some(code) = patch.get("verificationCode") {
            if code.as_str() != Some(sub.verification_code.as_str()) {
                not_updated.insert(push_id.clone(), invalid());
                continue;
            }
            sub.verified = true;
        }
        if let Some(types) = patch.get("types").and_then(Value::as_array) {
            sub.types = types
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect();
        }
        let mut echo = Value::Null;
        if let Some(asked) = patch.get("expires").and_then(Value::as_str) {
            sub.expires = Some(cap.clone().unwrap_or_else(|| asked.to_owned()));
            if let Some(cap) = cap {
                echo = json!({"expires": cap});
            }
        }
        updated.insert(push_id.clone(), echo);
    }
    for gone in args
        .get("destroy")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let Some(gone) = gone.as_str() else { continue };
        let before = state.push_subscriptions.len();
        state.push_subscriptions.retain(|p| p.id != gone);
        if state.push_subscriptions.len() < before {
            destroyed.push(json!(gone));
        } else {
            not_destroyed.insert(gone.to_owned(), json!({"type": "notFound"}));
        }
    }
    json!(["PushSubscription/set", {
        "created": created, "notCreated": not_created,
        "updated": updated, "notUpdated": not_updated,
        "destroyed": destroyed, "notDestroyed": not_destroyed,
    }, id])
}

fn mailbox_set(state: &mut State, args: &Value, id: &str) -> Value {
    let err = |kind: &str| json!({"type": kind});
    let taken = |state: &State, name: &str, parent: Option<&str>, except: Option<&str>| {
        state.mailboxes.iter().any(|m| {
            m.name == name && m.parent_id.as_deref() == parent && Some(m.id.as_str()) != except
        })
    };
    let parent_of = |v: &Value| v.get("parentId").and_then(Value::as_str).map(str::to_owned);
    let mut created = serde_json::Map::new();
    let mut not_created = serde_json::Map::new();
    if let Some(create) = args.get("create").and_then(Value::as_object) {
        for (key, m) in create {
            let name = m.get("name").and_then(Value::as_str).unwrap_or_default();
            let parent = parent_of(m);
            if name.is_empty()
                || parent
                    .as_deref()
                    .is_some_and(|p| !state.mailboxes.iter().any(|m| m.id == p))
            {
                not_created.insert(key.clone(), err("invalidProperties"));
            } else if taken(state, name, parent.as_deref(), None) {
                not_created.insert(key.clone(), err("alreadyExists"));
            } else {
                state.next += 1;
                let new_id = format!("mb-{}", state.next);
                state.mailboxes.push(FakeMailbox {
                    id: new_id.clone(),
                    name: name.to_owned(),
                    role: None,
                    parent_id: parent,
                });
                created.insert(key.clone(), json!({"id": new_id}));
            }
        }
    }
    let mut updated = serde_json::Map::new();
    let mut not_updated = serde_json::Map::new();
    if let Some(update) = args.get("update").and_then(Value::as_object) {
        for (mid, patch) in update {
            let Some(current) = state.mailboxes.iter().find(|m| &m.id == mid).cloned() else {
                not_updated.insert(mid.clone(), err("notFound"));
                continue;
            };
            let name = patch
                .get("name")
                .and_then(Value::as_str)
                .map_or(current.name.clone(), str::to_owned);
            let parent = if patch.get("parentId").is_some() {
                parent_of(patch)
            } else {
                current.parent_id.clone()
            };
            // Under itself or one of its own children?
            let mut up = parent.clone();
            let mut cycle = false;
            while let Some(p) = up {
                if &p == mid {
                    cycle = true;
                    break;
                }
                up = state
                    .mailboxes
                    .iter()
                    .find(|m| m.id == p)
                    .and_then(|m| m.parent_id.clone());
            }
            if name.is_empty() || cycle {
                not_updated.insert(mid.clone(), err("invalidProperties"));
            } else if taken(state, &name, parent.as_deref(), Some(mid)) {
                not_updated.insert(mid.clone(), err("alreadyExists"));
            } else if let Some(m) = state.mailboxes.iter_mut().find(|m| &m.id == mid) {
                m.name = name;
                m.parent_id = parent;
                updated.insert(mid.clone(), Value::Null);
            }
        }
    }
    let remove_emails = args
        .get("onDestroyRemoveEmails")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let mut destroyed = Vec::new();
    let mut not_destroyed = serde_json::Map::new();
    if let Some(destroy) = args.get("destroy").and_then(Value::as_array) {
        for mid in destroy.iter().filter_map(Value::as_str) {
            if !state.mailboxes.iter().any(|m| m.id == mid) {
                not_destroyed.insert(mid.to_owned(), err("notFound"));
            } else if state
                .mailboxes
                .iter()
                .any(|m| m.parent_id.as_deref() == Some(mid))
            {
                not_destroyed.insert(mid.to_owned(), err("mailboxHasChild"));
            } else if !remove_emails && state.emails.iter().any(|e| e.mailboxes.contains(mid)) {
                not_destroyed.insert(mid.to_owned(), err("mailboxHasEmail"));
            } else {
                state.mailboxes.retain(|m| m.id != mid);
                destroyed.push(json!(mid));
            }
        }
    }
    json!(["Mailbox/set", {
        "accountId": "A1", "oldState": state.mailbox_state(), "newState": state.mailbox_state(),
        "created": created, "notCreated": not_created,
        "updated": updated, "notUpdated": not_updated,
        "destroyed": destroyed, "notDestroyed": not_destroyed
    }, id])
}
