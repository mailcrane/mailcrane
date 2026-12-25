//! Each kind of JMAP answer has its own size cap, checked before anything is
//! parsed (#1519), against a raw HTTPS server that frames its answers as the
//! test asks: a body of a given length, a `Content-Length` with no body, or
//! a chunked body that never ends.

// Lets clippy's test allowances (clippy.toml) cover the helpers too.
#![cfg(test)]

use mailcrane_jmap::{
    call, discover, download_blob, get_mailboxes, tree_cost, upload, Auth, ClientConfig, JmapError,
    MethodCall, Session, MAX_CALL_RESPONSE_BYTES, MAX_MAILBOX_RESPONSE_BYTES, MAX_SESSION_BYTES,
    MAX_TREE_BYTES, MAX_UPLOAD_RESPONSE_BYTES,
};
use mailcrane_testkit::{DevCertificates, TestTls};
use serde_json::json;
use std::net::{Ipv4Addr, Ipv6Addr};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpListener;

/// Each request's limit. Only a hang guard, except where a test says.
const HANG_GUARD: Duration = Duration::from_secs(60);

/// The size of each write, and of each chunk of an endless answer.
const PIECE: usize = 64 * 1024;

/// A session document whose URLs all point back at the server.
const SESSION: &str = r#"{"capabilities":{"urn:ietf:params:jmap:core":{},"urn:ietf:params:jmap:mail":{}},"accounts":{"A1":{"name":"alice@example.org","isPersonal":true,"isReadOnly":false,"accountCapabilities":{}}},"primaryAccounts":{"urn:ietf:params:jmap:mail":"A1"},"username":"alice@example.org","apiUrl":"/api","downloadUrl":"/download/{accountId}/{blobId}/{name}?type={type}","uploadUrl":"/upload/{accountId}/","eventSourceUrl":"/events","state":"s1"}"#;

/// How the server answers one path.
#[derive(Clone)]
enum Reply {
    /// 200 with this body, framed by `Content-Length`.
    Body(Vec<u8>),
    /// 200 with a `Content-Length` of this many bytes, then nothing: the
    /// connection stays open until the client closes it.
    Declared(usize),
    /// This status, then like [`Reply::Declared`]: a large error page
    /// that never comes.
    Failed(u16, usize),
    /// 200, chunked (RFC 9112 §7.1), [`PIECE`]-byte chunks until the
    /// client goes away.
    Endless,
}

/// What the server saw.
#[derive(Default)]
struct Seen {
    /// Body bytes written to the client.
    written: AtomicUsize,
    /// The client closed a [`Reply::Declared`] connection.
    closed: AtomicBool,
}

struct RawJmap {
    port: u16,
    root: Vec<u8>,
    seen: Arc<Seen>,
}

impl RawJmap {
    /// Answers each request by the first route whose prefix its path has;
    /// 404 otherwise. Listens on `127.0.0.1` and `::1` with one port, as
    /// the testkit's servers do, since `localhost` may resolve to either.
    async fn start(routes: Vec<(&'static str, Reply)>) -> Self {
        let dev = DevCertificates::generate(&["localhost"]).expect("certificates");
        let tls = TestTls::from_chain(&dev).expect("tls");
        let seen = Arc::new(Seen::default());
        let routes = Arc::new(routes);
        let mut listeners = Vec::new();
        for _ in 0..32 {
            let v4 = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
                .await
                .expect("bind");
            let port = v4.local_addr().expect("addr").port();
            match TcpListener::bind((Ipv6Addr::LOCALHOST, port)).await {
                Ok(v6) => {
                    listeners = vec![v4, v6];
                    break;
                }
                Err(e) if e.kind() == std::io::ErrorKind::AddrInUse => {}
                Err(_) => {
                    listeners = vec![v4];
                    break;
                }
            }
        }
        let port = listeners[0].local_addr().expect("addr").port();
        for listener in listeners {
            let (config, routes, seen) = (tls.config.clone(), routes.clone(), seen.clone());
            tokio::spawn(async move {
                while let Ok((tcp, _)) = listener.accept().await {
                    let (config, routes, seen) = (config.clone(), routes.clone(), seen.clone());
                    tokio::spawn(async move {
                        let acceptor = tokio_rustls::TlsAcceptor::from(config);
                        if let Ok(mut stream) = acceptor.accept(tcp).await {
                            answer(&mut stream, &routes, &seen).await;
                        }
                    });
                }
            });
        }
        Self {
            port,
            root: tls.cert_der,
            seen,
        }
    }

    fn url(&self, path: &str) -> String {
        format!("https://localhost:{}{path}", self.port)
    }

    fn config(&self, timeout: Duration) -> ClientConfig {
        ClientConfig {
            timeout,
            extra_roots: vec![self.root.clone()],
        }
    }

    fn written(&self) -> usize {
        self.seen.written.load(Ordering::SeqCst)
    }

    async fn session(&self) -> Session {
        discover(
            &self.url("/.well-known/jmap"),
            &alice(),
            &self.config(HANG_GUARD),
        )
        .await
        .expect("session")
    }
}

/// Reads one request (its head, then a body of its `Content-Length`) and
/// writes the route's reply.
async fn answer<S>(stream: &mut S, routes: &[(&'static str, Reply)], seen: &Seen)
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let mut request = Vec::new();
    let mut buf = vec![0u8; PIECE];
    let (path, body_len) = loop {
        if let Some(end) = request.windows(4).position(|w| w == b"\r\n\r\n") {
            let head = String::from_utf8_lossy(&request[..end]).into_owned();
            let path = head.split(' ').nth(1).unwrap_or_default().to_owned();
            let length = head
                .to_ascii_lowercase()
                .lines()
                .find_map(|l| l.strip_prefix("content-length:").map(str::to_owned))
                .and_then(|v| v.trim().parse::<usize>().ok())
                .unwrap_or(0);
            break (path, end + 4 + length);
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
    let Some((_, reply)) = routes.iter().find(|(p, _)| path.starts_with(p)) else {
        let _ = stream
            .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
            .await;
        let _ = stream.shutdown().await;
        return;
    };
    let head_with = |status: &str, framing: String| {
        format!(
            "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nConnection: close\r\n{framing}\r\n\r\n"
        )
    };
    let head = |framing: String| head_with("200 OK", framing);
    match reply {
        Reply::Body(body) => {
            if stream
                .write_all(head(format!("Content-Length: {}", body.len())).as_bytes())
                .await
                .is_err()
            {
                return;
            }
            for piece in body.chunks(PIECE) {
                if stream.write_all(piece).await.is_err() {
                    return;
                }
                seen.written.fetch_add(piece.len(), Ordering::SeqCst);
            }
            let _ = stream.flush().await;
            let _ = stream.shutdown().await;
        }
        Reply::Declared(_) | Reply::Failed(..) => {
            let head = if let Reply::Failed(code, n) = reply {
                head_with(&format!("{code} Error"), format!("Content-Length: {n}"))
            } else if let Reply::Declared(n) = reply {
                head(format!("Content-Length: {n}"))
            } else {
                return;
            };
            let _ = stream.write_all(head.as_bytes()).await;
            let _ = stream.flush().await;
            // Nothing more is sent: the next read ends only when the client
            // closes the connection.
            let _ = tokio::time::timeout(HANG_GUARD, stream.read(&mut buf)).await;
            seen.closed.store(true, Ordering::SeqCst);
        }
        Reply::Endless => {
            if stream
                .write_all(head("Transfer-Encoding: chunked".into()).as_bytes())
                .await
                .is_err()
            {
                return;
            }
            let mut chunk = format!("{PIECE:x}\r\n").into_bytes();
            chunk.extend(std::iter::repeat_n(b'x', PIECE));
            chunk.extend_from_slice(b"\r\n");
            while stream.write_all(&chunk).await.is_ok() {
                seen.written.fetch_add(PIECE, Ordering::SeqCst);
            }
        }
    }
}

fn alice() -> Auth {
    Auth::Basic {
        username: "alice@example.org".into(),
        password: "app-password".into(),
    }
}

/// `n` bytes that aren't JSON: parsed, they would be `Malformed`.
fn garbage(n: usize) -> Vec<u8> {
    vec![b'x'; n]
}

async fn mailbox_get(server: &RawJmap, timeout: Duration) -> Result<(), JmapError> {
    let session = server.session().await;
    call(
        &session,
        &alice(),
        &server.config(timeout),
        &[MethodCall {
            name: "Mailbox/get".into(),
            args: json!({"accountId": "A1"}),
            id: "c0".into(),
        }],
    )
    .await
    .map(|_| ())
}

/// A method-call answer one byte over the cap is `TooLarge`, from the read:
/// it is not JSON, so had it been parsed it would be `Malformed`, as one of
/// exactly the cap is.
#[tokio::test]
async fn a_call_answer_over_its_cap_is_too_large_and_never_parsed() {
    for (len, want) in [
        (MAX_CALL_RESPONSE_BYTES + 1, JmapError::TooLarge),
        (MAX_CALL_RESPONSE_BYTES, JmapError::Malformed),
    ] {
        let server = RawJmap::start(vec![
            ("/.well-known/jmap", Reply::Body(SESSION.into())),
            ("/api", Reply::Body(garbage(len))),
        ])
        .await;
        assert_eq!(mailbox_get(&server, HANG_GUARD).await, Err(want), "{len}");
    }
}

/// A chunked answer with no `Content-Length` that keeps sending is cut off
/// soon after the call cap, not read on to the blob cap.
#[tokio::test]
async fn an_endless_call_answer_is_cut_off_near_its_cap() {
    let server = RawJmap::start(vec![
        ("/.well-known/jmap", Reply::Body(SESSION.into())),
        ("/api", Reply::Endless),
    ])
    .await;
    let before = server.written();
    assert_eq!(
        mailbox_get(&server, HANG_GUARD).await,
        Err(JmapError::TooLarge)
    );
    let sent = server.written() - before;
    // What the socket buffers hold beyond the cap is slack, far below the
    // 32 MiB blob cap the call answer used to share.
    assert!(sent < 3 * MAX_CALL_RESPONSE_BYTES, "{sent} bytes sent");
}

/// A `Content-Length` over the cap is refused on the header: the client
/// doesn't wait for a body (the server sends none and would hold the
/// connection past the timeout), and closes the connection.
#[tokio::test]
async fn a_content_length_over_the_cap_is_refused_before_the_body() {
    let server = RawJmap::start(vec![
        ("/.well-known/jmap", Reply::Body(SESSION.into())),
        ("/api", Reply::Declared(MAX_CALL_RESPONSE_BYTES + 1)),
    ])
    .await;
    let timeout = Duration::from_secs(30);
    let started = Instant::now();
    assert_eq!(
        mailbox_get(&server, timeout).await,
        Err(JmapError::TooLarge)
    );
    assert!(started.elapsed() < timeout);
    let deadline = Instant::now() + Duration::from_secs(20);
    while !server.seen.closed.load(Ordering::SeqCst) {
        assert!(Instant::now() < deadline, "the connection stayed open");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// The session document has a cap of its own.
#[tokio::test]
async fn a_session_over_its_cap_is_too_large_and_never_parsed() {
    for (len, want) in [
        (MAX_SESSION_BYTES + 1, JmapError::TooLarge),
        (MAX_SESSION_BYTES, JmapError::Malformed),
    ] {
        let server = RawJmap::start(vec![("/.well-known/jmap", Reply::Body(garbage(len)))]).await;
        let got = discover(
            &server.url("/.well-known/jmap"),
            &alice(),
            &server.config(HANG_GUARD),
        )
        .await;
        assert_eq!(got.map(|_| ()), Err(want), "{len}");
    }
}

/// So does the upload answer, `{accountId, blobId, type, size}`.
#[tokio::test]
async fn an_upload_answer_over_its_cap_is_too_large_and_never_parsed() {
    for (len, want) in [
        (MAX_UPLOAD_RESPONSE_BYTES + 1, JmapError::TooLarge),
        (MAX_UPLOAD_RESPONSE_BYTES, JmapError::Malformed),
    ] {
        let server = RawJmap::start(vec![
            ("/.well-known/jmap", Reply::Body(SESSION.into())),
            ("/upload/", Reply::Body(garbage(len))),
        ])
        .await;
        let session = server.session().await;
        let got = upload(
            &session,
            &alice(),
            &server.config(HANG_GUARD),
            b"Subject: hi\r\n\r\nhi\r\n".to_vec(),
            "message/rfc822",
        )
        .await;
        assert_eq!(got, Err(want), "{len}");
    }
}

/// An error status is reported as itself, its body unread, however large
/// the error page it declares: a 500 isn't taken for an answer over the
/// cap, which for an upload would read as a message too large to send
/// (#1519 self-review).
#[tokio::test]
async fn an_error_status_is_reported_without_reading_its_page() {
    let page = 10 * 1024 * 1024;
    let server = RawJmap::start(vec![
        ("/.well-known/jmap", Reply::Body(SESSION.into())),
        ("/api", Reply::Failed(500, page)),
        ("/upload/", Reply::Failed(502, page)),
    ])
    .await;
    let timeout = Duration::from_secs(30);
    let started = Instant::now();
    assert_eq!(
        mailbox_get(&server, timeout).await,
        Err(JmapError::Http(500))
    );
    let session = server.session().await;
    let got = upload(
        &session,
        &alice(),
        &server.config(timeout),
        b"Subject: hi\r\n\r\nhi\r\n".to_vec(),
        "message/rfc822",
    )
    .await;
    assert_eq!(got, Err(JmapError::Http(502)));
    assert!(started.elapsed() < timeout);
}

/// A blob is never parsed, and keeps the 32 MiB cap: a 20 MiB message
/// downloads whole.
#[tokio::test]
async fn a_twenty_mib_blob_still_downloads() {
    let blob = vec![b'a'; 20 * 1024 * 1024];
    let server = RawJmap::start(vec![
        ("/.well-known/jmap", Reply::Body(SESSION.into())),
        ("/download/", Reply::Body(blob.clone())),
    ])
    .await;
    let session = server.session().await;
    let got = download_blob(&session, &alice(), &server.config(HANG_GUARD), "b1")
        .await
        .expect("blob");
    assert!(got == blob, "{} bytes", got.len());
}

async fn folder_list(server: &RawJmap) -> Result<(), JmapError> {
    let session = server.session().await;
    get_mailboxes(&session, &alice(), &server.config(HANG_GUARD))
        .await
        .map(|_| ())
}

/// #2455: the folder list's answer has its own cap, 8 MiB: one over the
/// 4 MiB call cap is read (not JSON, so `Malformed`), as is one of exactly
/// 8 MiB; one byte more is `TooLarge` from the read. Other calls keep
/// 4 MiB ([`a_call_answer_over_its_cap_is_too_large_and_never_parsed`]).
#[tokio::test]
async fn the_folder_list_answer_has_its_own_cap() {
    for (len, want) in [
        (MAX_CALL_RESPONSE_BYTES + 1, JmapError::Malformed),
        (MAX_MAILBOX_RESPONSE_BYTES, JmapError::Malformed),
        (MAX_MAILBOX_RESPONSE_BYTES + 1, JmapError::TooLarge),
    ] {
        let server = RawJmap::start(vec![
            ("/.well-known/jmap", Reply::Body(SESSION.into())),
            ("/api", Reply::Body(garbage(len))),
        ])
        .await;
        assert_eq!(folder_list(&server).await, Err(want), "{len}");
    }
}

/// #2455: a folder list under its 8 MiB cap whose tree could pass
/// `MAX_TREE_BYTES` (dense short objects) is still refused before it is
/// parsed. Parsed, it would be an empty list: the objects are under
/// another key.
#[tokio::test]
async fn a_dense_folder_list_under_its_cap_is_refused_by_its_tree() {
    let mut body = br#"{"methodResponses":[["Mailbox/get",{"state":"s","list":[],"x":["#.to_vec();
    let end = br#"{"":0}]},"m0"]],"sessionState":"s"}"#;
    while body.len() + 7 + end.len() <= MAX_MAILBOX_RESPONSE_BYTES {
        body.extend_from_slice(br#"{"":0},"#);
    }
    body.extend_from_slice(end);
    assert!(body.len() > MAX_CALL_RESPONSE_BYTES && body.len() <= MAX_MAILBOX_RESPONSE_BYTES);
    assert!(tree_cost(&body) > MAX_TREE_BYTES);
    let server = RawJmap::start(vec![
        ("/.well-known/jmap", Reply::Body(SESSION.into())),
        ("/api", Reply::Body(body)),
    ])
    .await;
    assert_eq!(folder_list(&server).await, Err(JmapError::TooLarge));
}
