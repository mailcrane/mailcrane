//! A fake OAuth 2.0 token endpoint (RFC 6749 §3.2) over TLS on loopback,
//! for the authorization_code (with PKCE, RFC 7636) and refresh_token
//! grants. Tests stand in for the browser step with [`FakeTokenEndpoint::authorize`].
//! It also answers RFC 7009 token revocation at `/revoke`
//! ([`FakeTokenEndpoint::revoke_url`], #1508). For tests of how a client
//! reads a reply, it can instead answer with bytes the test wrote
//! ([`FakeTokenEndpoint::reply_raw`], #2415).

use crate::fault::Hold;
use crate::loopback::Loopback;
use crate::tls;
use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper::{Request, Response, StatusCode};
use hyper_util::rt::TokioIo;
use serde_json::json;
use std::collections::HashMap;
use std::convert::Infallible;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex, MutexGuard};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::task::JoinHandle;

/// A reply written byte for byte (#2415): the status line, headers and body
/// as the test wants them, framed with `Content-Length` or chunked, cut short
/// or held open.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RawReply {
    /// Written in turn, each flushed on its own (its own TLS record).
    pub parts: Vec<Vec<u8>>,
    /// Keep the connection open after the last part, sending nothing more
    /// (a server that stalls mid-body).
    pub stall: bool,
}

impl RawReply {
    /// `status` with `body`, framed by a `Content-Length` header.
    pub fn with_length(status: u16, body: &[u8]) -> Self {
        Self::with_declared_length(status, body.len(), body)
    }

    /// `status` with a `Content-Length` of `declared`, whatever `body` holds:
    /// more than it (a lying header) or less (sent in full but cut short).
    pub fn with_declared_length(status: u16, declared: usize, body: &[u8]) -> Self {
        let mut bytes = head(status, &format!("Content-Length: {declared}"));
        bytes.extend_from_slice(body);
        Self {
            parts: vec![bytes],
            stall: false,
        }
    }

    /// `status` with a chunked body (RFC 9112 §7.1): one chunk per entry of
    /// `chunks`, each written on its own, then the last chunk. An empty
    /// entry is a zero-length chunk, which ends the body there.
    pub fn chunked(status: u16, chunks: &[&[u8]]) -> Self {
        let mut parts = vec![head(status, "Transfer-Encoding: chunked")];
        for chunk in chunks {
            let mut part = format!("{:x}\r\n", chunk.len()).into_bytes();
            part.extend_from_slice(chunk);
            part.extend_from_slice(b"\r\n");
            parts.push(part);
        }
        parts.push(b"0\r\n\r\n".to_vec());
        Self {
            parts,
            stall: false,
        }
    }
}

fn head(status: u16, framing: &str) -> Vec<u8> {
    format!("HTTP/1.1 {status} Reply\r\nContent-Type: application/json\r\n{framing}\r\n\r\n")
        .into_bytes()
}

#[derive(Default)]
struct State {
    /// code → (code_challenge, redirect_uri, client_id)
    codes: HashMap<String, (String, String, String)>,
    /// Refresh tokens that still work.
    refresh_tokens: Vec<String>,
    /// Every refresh token issued, in order (#1881).
    issued: Vec<String>,
    /// Hand out a new refresh token on every refresh (rotation).
    rotate: bool,
    next: u32,
    /// Every grant_type seen, in order.
    grants: Vec<String>,
    /// Refuse every refresh with this error code (not `invalid_grant`).
    refuse: Option<String>,
    /// Answer every request with 503 and an HTML page (an outage).
    outage: bool,
    /// Every revocation request (RFC 7009 §2.1): `(token, token_type_hint)`.
    revoked: Vec<(String, String)>,
    /// Pause the next refresh_token grant, authorization_code grant, or
    /// revocation, before it is answered.
    hold_refresh: Option<Hold>,
    hold_code: Option<Hold>,
    hold_revoke: Option<Hold>,
    /// Answer every request with these bytes instead (#2415).
    raw: Option<RawReply>,
}

impl State {
    fn token(&mut self, prefix: &str) -> String {
        self.next += 1;
        format!("{prefix}-{}", self.next)
    }
}

fn lock(s: &Mutex<State>) -> MutexGuard<'_, State> {
    s.lock().unwrap_or_else(|p| p.into_inner())
}

/// A running fake token endpoint.
#[derive(Clone)]
pub struct FakeTokenEndpoint {
    addr: SocketAddr,
    root_cert_der: Vec<u8>,
    state: Arc<Mutex<State>>,
    _handle: Arc<JoinHandle<()>>,
}

impl FakeTokenEndpoint {
    pub async fn start() -> Result<Self, String> {
        let tls = tls::generate()?;
        let listener = Loopback::bind().await?;
        let addr = listener.addr();
        let state = Arc::new(Mutex::new(State::default()));
        let shared = state.clone();
        let handle = tokio::spawn(async move {
            loop {
                let (stream, _) = listener.accept().await;
                let config = tls.config.clone();
                let state = shared.clone();
                tokio::spawn(async move {
                    let Ok(mut stream) =
                        tokio_rustls::TlsAcceptor::from(config).accept(stream).await
                    else {
                        return;
                    };
                    let raw = lock(&state).raw.clone();
                    if let Some(raw) = raw {
                        answer_raw(&mut stream, &raw).await;
                        return;
                    }
                    let service = service_fn(move |req: Request<hyper::body::Incoming>| {
                        let state = state.clone();
                        async move {
                            let revoking = req.uri().path() == "/revoke";
                            let body = req
                                .into_body()
                                .collect()
                                .await
                                .map(|b| b.to_bytes().to_vec())
                                .unwrap_or_default();
                            let hold = held(&state, revoking, &body);
                            if let Some(hold) = hold {
                                hold.hold().await;
                            }
                            let (status, reply) = if revoking {
                                revoke(&state, &body)
                            } else {
                                answer(&state, &body)
                            };
                            let mut response = Response::new(Full::new(Bytes::from(reply)));
                            *response.status_mut() = status;
                            Ok::<_, Infallible>(response)
                        }
                    });
                    let _ = http1::Builder::new()
                        .serve_connection(TokioIo::new(stream), service)
                        .await;
                });
            }
        });
        Ok(Self {
            addr,
            root_cert_der: tls.cert_der,
            state,
            _handle: Arc::new(handle),
        })
    }

    /// The token endpoint URL.
    pub fn token_url(&self) -> String {
        format!("https://localhost:{}/token", self.addr.port())
    }

    /// The revocation endpoint URL (RFC 7009 §2).
    pub fn revoke_url(&self) -> String {
        format!("https://localhost:{}/revoke", self.addr.port())
    }

    /// The tokens revoked so far, in order.
    pub fn revoked(&self) -> Vec<String> {
        lock(&self.state)
            .revoked
            .iter()
            .map(|(t, _)| t.clone())
            .collect()
    }

    /// Every refresh token issued so far, in order: the last is the newest
    /// (#1881).
    pub fn issued_refresh_tokens(&self) -> Vec<String> {
        lock(&self.state).issued.clone()
    }

    /// The refresh tokens that still work: issued, and neither revoked nor
    /// replaced by rotation (#1881).
    pub fn live_refresh_tokens(&self) -> Vec<String> {
        lock(&self.state).refresh_tokens.clone()
    }

    /// The `token_type_hint` of each revocation so far, in order.
    pub fn revoke_hints(&self) -> Vec<String> {
        lock(&self.state)
            .revoked
            .iter()
            .map(|(_, h)| h.clone())
            .collect()
    }

    /// Pauses the next refresh_token grant after it arrives and before it
    /// is answered, until the test releases the returned hold.
    pub fn hold_next_refresh(&self) -> Hold {
        let hold = Hold::new();
        lock(&self.state).hold_refresh = Some(hold.clone());
        hold
    }

    /// Pauses the next authorization_code grant (a sign-in trading its
    /// code) after it arrives and before it is answered, until the test
    /// releases the returned hold.
    pub fn hold_next_code(&self) -> Hold {
        let hold = Hold::new();
        lock(&self.state).hold_code = Some(hold.clone());
        hold
    }

    /// Pauses the next revocation after it arrives and before it is
    /// answered (a provider that doesn't answer).
    pub fn hold_next_revoke(&self) -> Hold {
        let hold = Hold::new();
        lock(&self.state).hold_revoke = Some(hold.clone());
        hold
    }

    pub fn root_cert_der(&self) -> &[u8] {
        &self.root_cert_der
    }

    /// The browser step: the user approved the request with this
    /// `code_challenge`; returns the code the provider redirects back with.
    pub fn authorize(&self, code_challenge: &str, redirect_uri: &str, client_id: &str) -> String {
        let mut s = lock(&self.state);
        let code = s.token("code");
        s.codes.insert(
            code.clone(),
            (
                code_challenge.to_owned(),
                redirect_uri.to_owned(),
                client_id.to_owned(),
            ),
        );
        code
    }

    /// Every refresh token stops working (the user revoked access).
    pub fn revoke_all(&self) {
        lock(&self.state).refresh_tokens.clear();
    }

    /// Refuse every refresh with the OAuth error `code` (for example
    /// `invalid_client`), or answer normally again with `None`.
    pub fn refuse_refreshes(&self, code: Option<&str>) {
        lock(&self.state).refuse = code.map(str::to_owned);
    }

    /// Answer every request with `503 Service Unavailable` and an HTML page,
    /// as a provider in an outage or a proxy in front of it does, or answer
    /// normally again.
    pub fn outage(&self, down: bool) {
        lock(&self.state).outage = down;
    }

    /// Issue a new refresh token on every refresh.
    pub fn rotate_refresh_tokens(&self) {
        lock(&self.state).rotate = true;
    }

    /// Stop issuing new refresh tokens: refreshes keep the one sent.
    pub fn stop_rotating_refresh_tokens(&self) {
        lock(&self.state).rotate = false;
    }

    /// Answer every request with `reply`, byte for byte, instead of as a
    /// token endpoint would; or answer normally again with `None` (#2415).
    /// The request is read and otherwise ignored.
    pub fn reply_raw(&self, reply: Option<RawReply>) {
        lock(&self.state).raw = reply;
    }

    /// The grant types requested so far.
    pub fn grants(&self) -> Vec<String> {
        lock(&self.state).grants.clone()
    }
}

/// Reads one request (its head, then a body of its `Content-Length`) and
/// writes `reply`. A stalled reply keeps the connection open until the
/// server stops.
async fn answer_raw<S>(stream: &mut S, reply: &RawReply)
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    let mut request = Vec::new();
    let mut buf = [0u8; 4096];
    let body_len = loop {
        if let Some(end) = request.windows(4).position(|w| w == b"\r\n\r\n") {
            let head = String::from_utf8_lossy(&request[..end]).to_ascii_lowercase();
            let length = head
                .lines()
                .find_map(|l| l.strip_prefix("content-length:"))
                .and_then(|v| v.trim().parse::<usize>().ok())
                .unwrap_or(0);
            break end + 4 + length;
        }
        match stream.read(&mut buf).await {
            Ok(0) | Err(_) => return,
            Ok(n) => request.extend_from_slice(&buf[..n]),
        }
    };
    while request.len() < body_len {
        match stream.read(&mut buf).await {
            Ok(0) | Err(_) => return,
            Ok(n) => request.extend_from_slice(&buf[..n]),
        }
    }
    for part in &reply.parts {
        if stream.write_all(part).await.is_err() || stream.flush().await.is_err() {
            return;
        }
    }
    if reply.stall {
        std::future::pending::<()>().await;
    }
    let _ = stream.shutdown().await;
}

/// The hold this request must wait on, if the test set one: taken (only
/// once) before the request is answered.
fn held(state: &Mutex<State>, revoking: bool, body: &[u8]) -> Option<Hold> {
    let mut s = lock(state);
    if revoking {
        return s.hold_revoke.take();
    }
    let grant = url::form_urlencoded::parse(body)
        .find(|(k, _)| k == "grant_type")
        .map(|(_, v)| v.into_owned());
    match grant.as_deref() {
        Some("refresh_token") => s.hold_refresh.take(),
        Some("authorization_code") => s.hold_code.take(),
        _ => None,
    }
}

/// RFC 7009 §2.2: 200 whether or not the token was valid; the token stops
/// working as a refresh token.
fn revoke(state: &Mutex<State>, body: &[u8]) -> (StatusCode, Vec<u8>) {
    let form: HashMap<String, String> = url::form_urlencoded::parse(body).into_owned().collect();
    let field = |k: &str| form.get(k).cloned().unwrap_or_default();
    let mut s = lock(state);
    if s.outage {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            b"<html><body>Service unavailable</body></html>".to_vec(),
        );
    }
    // A public client must name itself (RFC 7009 §2.1, RFC 6749 §2.3.1).
    if field("client_id").is_empty() {
        return (
            StatusCode::UNAUTHORIZED,
            json!({"error": "invalid_client"}).to_string().into_bytes(),
        );
    }
    let token = field("token");
    s.refresh_tokens.retain(|t| t != &token);
    s.revoked.push((token, field("token_type_hint")));
    (StatusCode::OK, Vec::new())
}

fn answer(state: &Mutex<State>, body: &[u8]) -> (StatusCode, Vec<u8>) {
    let form: HashMap<String, String> = url::form_urlencoded::parse(body).into_owned().collect();
    let field = |k: &str| form.get(k).cloned().unwrap_or_default();
    let error = |code: &str| {
        (
            StatusCode::BAD_REQUEST,
            json!({"error": code}).to_string().into_bytes(),
        )
    };
    let mut s = lock(state);
    if s.outage {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            b"<html><body>Service unavailable</body></html>".to_vec(),
        );
    }
    let grant = field("grant_type");
    s.grants.push(grant.clone());
    match grant.as_str() {
        "authorization_code" => {
            let Some((challenge, redirect, client)) = s.codes.remove(&field("code")) else {
                return error("invalid_grant");
            };
            let verified =
                mailcrane_core::oauth::pkce::challenge_s256(&field("code_verifier")) == challenge;
            if !verified || field("redirect_uri") != redirect || field("client_id") != client {
                return error("invalid_grant");
            }
            let access = s.token("access");
            let refresh = s.token("refresh");
            s.refresh_tokens.push(refresh.clone());
            s.issued.push(refresh.clone());
            (
                StatusCode::OK,
                json!({"access_token": access, "token_type": "Bearer", "expires_in": 3600, "refresh_token": refresh})
                    .to_string()
                    .into_bytes(),
            )
        }
        "refresh_token" => {
            if let Some(code) = s.refuse.clone() {
                return error(&code);
            }
            let old = field("refresh_token");
            if !s.refresh_tokens.contains(&old) {
                return error("invalid_grant");
            }
            let access = s.token("access");
            let mut reply =
                json!({"access_token": access, "token_type": "Bearer", "expires_in": 3600});
            if s.rotate {
                let new = s.token("refresh");
                s.refresh_tokens.retain(|t| t != &old);
                s.refresh_tokens.push(new.clone());
                s.issued.push(new.clone());
                reply["refresh_token"] = json!(new);
            }
            (StatusCode::OK, reply.to_string().into_bytes())
        }
        _ => error("unsupported_grant_type"),
    }
}
