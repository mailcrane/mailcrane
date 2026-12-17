//! POSTing a form to a token endpoint over HTTPS (RFC 6749 §3.2): the
//! core's own TLS client with platform certificate checks, a size limit and
//! a timeout. No cookies, no `User-Agent`.

use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::Duration;

use http_body_util::{BodyExt, Limited};
use hyper::body::{Body, Buf, Frame, SizeHint};
use hyper::Request;
use hyper_util::rt::TokioIo;
use rustls::pki_types::ServerName;
use tokio::net::TcpStream;

use super::OAuthError;

/// Token responses are small; anything bigger is refused.
pub(crate) const MAX_RESPONSE_BYTES: usize = 64 * 1024;

/// What came back.
pub(crate) struct Reply {
    pub status: u16,
    pub body: Vec<u8>,
}

/// Percent-encodes for `application/x-www-form-urlencoded`, into a buffer
/// sized up front: the body holds a code, a verifier or a refresh token, so
/// it is wiped when dropped, and it never grows and leaves a copy behind
/// (#2398).
pub(crate) fn form(fields: &[(&str, &str)]) -> zeroize::Zeroizing<Vec<u8>> {
    let encoded = |s: &str| {
        url::form_urlencoded::byte_serialize(s.as_bytes())
            .map(str::len)
            .sum::<usize>()
    };
    let len = fields
        .iter()
        .map(|(k, v)| encoded(k) + 1 + encoded(v))
        .sum::<usize>()
        + fields.len().saturating_sub(1);
    let mut out = zeroize::Zeroizing::new(Vec::with_capacity(len));
    for (i, (k, v)) in fields.iter().enumerate() {
        if i > 0 {
            out.push(b'&');
        }
        for chunk in url::form_urlencoded::byte_serialize(k.as_bytes()) {
            out.extend_from_slice(chunk.as_bytes());
        }
        out.push(b'=');
        for chunk in url::form_urlencoded::byte_serialize(v.as_bytes()) {
            out.extend_from_slice(chunk.as_bytes());
        }
    }
    debug_assert_eq!(out.len(), len, "sized up front");
    out
}

/// A request body sent as one frame from a buffer that is wiped when hyper
/// drops it (#2398): `Full<Bytes>` would free it as it is. With vectored
/// writes (`writev(true)` below) hyper queues the frame and copies none of
/// it; rustls encrypts what it is handed in a buffer of its own, in place.
struct WipedBody(Option<WipedBuf>);

impl WipedBody {
    fn new(bytes: zeroize::Zeroizing<Vec<u8>>) -> Self {
        // hyper wants no empty data frame.
        Self((!bytes.is_empty()).then_some(WipedBuf { bytes, at: 0 }))
    }
}

struct WipedBuf {
    bytes: zeroize::Zeroizing<Vec<u8>>,
    at: usize,
}

impl Buf for WipedBuf {
    fn remaining(&self) -> usize {
        self.bytes.len() - self.at
    }

    fn chunk(&self) -> &[u8] {
        &self.bytes[self.at..]
    }

    fn advance(&mut self, n: usize) {
        assert!(n <= self.remaining(), "advanced past the end");
        self.at += n;
    }
}

impl Body for WipedBody {
    type Data = WipedBuf;
    type Error = std::convert::Infallible;

    fn poll_frame(
        self: Pin<&mut Self>,
        _: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<WipedBuf>, Self::Error>>> {
        Poll::Ready(self.get_mut().0.take().map(|b| Ok(Frame::data(b))))
    }

    fn is_end_stream(&self) -> bool {
        self.0.is_none()
    }

    fn size_hint(&self) -> SizeHint {
        SizeHint::with_exact(self.0.as_ref().map_or(0, |b| b.remaining() as u64))
    }
}

pub(crate) async fn post_form(
    url: &url::Url,
    body: zeroize::Zeroizing<Vec<u8>>,
    extra_roots: &[Vec<u8>],
    timeout: Duration,
) -> Result<Reply, OAuthError> {
    tokio::time::timeout(timeout, post_inner(url, body, extra_roots))
        .await
        .map_err(|_| OAuthError::Network)?
}

async fn post_inner(
    url: &url::Url,
    body: zeroize::Zeroizing<Vec<u8>>,
    extra_roots: &[Vec<u8>],
) -> Result<Reply, OAuthError> {
    if url.scheme() != "https" {
        return Err(OAuthError::InvalidProvider);
    }
    let host = url.host_str().ok_or(OAuthError::InvalidProvider)?;
    let port = url
        .port_or_known_default()
        .ok_or(OAuthError::InvalidProvider)?;
    let bare = host
        .trim_start_matches('[')
        .trim_end_matches(']')
        .to_owned();
    let name = ServerName::try_from(bare.clone()).map_err(|_| OAuthError::InvalidProvider)?;
    let tcp = TcpStream::connect((bare.as_str(), port))
        .await
        .map_err(|_| OAuthError::Network)?;
    let config =
        crate::account::autoconfig::fetch::tls_config(extra_roots).map_err(|_| OAuthError::Tls)?;
    let tls = tokio_rustls::TlsConnector::from(config)
        .connect(name, tcp)
        .await
        .map_err(|_| OAuthError::Tls)?;
    // Queued, never flattened into hyper's own write buffer, which is freed
    // unwiped: the body stays in its `WipedBuf` until it is dropped (#2398).
    let (mut sender, conn) = hyper::client::conn::http1::Builder::new()
        .writev(true)
        .handshake(TokioIo::new(tls))
        .await
        .map_err(|_| OAuthError::Network)?;
    let driver = tokio::spawn(conn);
    let mut target = url.path().to_owned();
    if let Some(q) = url.query() {
        target.push('?');
        target.push_str(q);
    }
    let host_header = match url.port() {
        Some(p) => format!("{host}:{p}"),
        None => host.to_owned(),
    };
    let request = Request::post(target)
        .header(hyper::header::HOST, host_header)
        .header(
            hyper::header::CONTENT_TYPE,
            "application/x-www-form-urlencoded",
        )
        .header(hyper::header::ACCEPT, "application/json")
        .body(WipedBody::new(body))
        .map_err(|_| OAuthError::Network)?;
    let response = sender
        .send_request(request)
        .await
        .map_err(|_| OAuthError::Network)?;
    let status = response.status().as_u16();
    let body = Limited::new(response.into_body(), MAX_RESPONSE_BYTES)
        .collect()
        .await
        .map_err(|_| OAuthError::Malformed)?
        .to_bytes()
        .to_vec();
    driver.abort();
    Ok(Reply { status, body })
}
