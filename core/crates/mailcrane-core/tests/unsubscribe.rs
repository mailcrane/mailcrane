//! One-click unsubscribe (M4-10) against a local HTTPS server.

// Lets clippy's test allowances (clippy.toml) cover the helpers too.
#![cfg(test)]

use mailcrane_core::unsubscribe::{post_one_click, OneClickOutcome, UnsubscribeError};
use mailcrane_testkit::{FakeHttps, FakeTokenEndpoint, RawReply};
use std::time::Duration;

#[tokio::test]
async fn the_post_is_exactly_rfc_8058_with_nothing_identifying() {
    let server = FakeHttps::builder().start().await.expect("server");
    let roots = vec![server.root_cert_der().to_vec()];
    post_one_click(&server.url("/u/abc?list=7"), &roots)
        .await
        .expect("2xx is success");
    let requests = server.requests().await;
    assert_eq!(requests.len(), 1);
    let r = &requests[0];
    assert_eq!(r.method, "POST");
    assert_eq!(r.target, "/u/abc?list=7");
    assert_eq!(r.body, b"List-Unsubscribe=One-Click");
    assert_eq!(
        r.header("content-type"),
        Some("application/x-www-form-urlencoded")
    );
    let names: Vec<&str> = r.headers.iter().map(|(n, _)| n.as_str()).collect();
    assert_eq!(
        names,
        ["host", "content-type", "content-length", "connection"]
    );
    for absent in ["cookie", "referer", "user-agent", "origin", "authorization"] {
        assert_eq!(r.header(absent), None, "{absent}");
    }
}

/// What each status means, from RFC 9110 §15: a 2xx is confirmed (§15.3); 301, 302, 303, 307 and
/// 308 are redirects (§15.4), which say the request reached the sender but are never followed (M4-10,
/// decision 0006); anything else is refused, 300 and 304 included.
const STATUSES: &[(u16, Result<OneClickOutcome, u16>)] = &[
    (200, Ok(OneClickOutcome::Confirmed)),
    (204, Ok(OneClickOutcome::Confirmed)),
    (301, Ok(OneClickOutcome::Redirected(301))),
    (302, Ok(OneClickOutcome::Redirected(302))),
    (303, Ok(OneClickOutcome::Redirected(303))),
    (307, Ok(OneClickOutcome::Redirected(307))),
    (308, Ok(OneClickOutcome::Redirected(308))),
    (300, Err(300)),
    (304, Err(304)),
    (400, Err(400)),
    (404, Err(404)),
    (410, Err(410)),
    (500, Err(500)),
    (503, Err(503)),
];

#[tokio::test]
async fn each_status_reads_as_rfc_9110_says() {
    let elsewhere = FakeHttps::builder().start().await.expect("server");
    for &(status, want) in STATUSES {
        let server = FakeHttps::builder()
            .status(status)
            .location(elsewhere.url("/elsewhere"))
            .start()
            .await
            .expect("server");
        let roots = vec![
            server.root_cert_der().to_vec(),
            elsewhere.root_cert_der().to_vec(),
        ];
        let got = post_one_click(&server.url("/u"), &roots).await;
        match want {
            Ok(outcome) => assert!(matches!(got, Ok(o) if o == outcome), "{status}: {got:?}"),
            Err(code) => assert!(
                matches!(got, Err(UnsubscribeError::Refused(s)) if s == code),
                "{status}: {got:?}"
            ),
        }
        assert_eq!(server.requests().await.len(), 1, "{status}: one POST");
    }
    assert!(
        elsewhere.requests().await.is_empty(),
        "no Location followed"
    );
}

#[tokio::test]
async fn redirects_are_redirected_and_still_not_followed() {
    let target = FakeHttps::builder().start().await.expect("server");
    for status in [301, 302, 303, 307, 308] {
        // To another server, to a path on the same one, and with no `Location` at all.
        for location in [
            Some(target.url("/elsewhere")),
            Some("/thanks".to_owned()),
            None,
        ] {
            let mut builder = FakeHttps::builder().status(status);
            if let Some(l) = &location {
                builder = builder.location(l.clone());
            }
            let server = builder.start().await.expect("server");
            let roots = vec![
                server.root_cert_der().to_vec(),
                target.root_cert_der().to_vec(),
            ];
            let got = post_one_click(&server.url("/u"), &roots).await;
            assert!(
                matches!(got, Ok(OneClickOutcome::Redirected(s)) if s == status),
                "{status} {location:?}: {got:?}"
            );
            assert_eq!(server.requests().await.len(), 1, "{status}: nothing more");
        }
    }
    assert!(target.requests().await.is_empty(), "not followed");
}

/// #3161: a status line ending in a bare LF is read as soon as it comes, not when the server
/// closes the connection (which this one never does).
#[tokio::test]
async fn a_bare_lf_status_line_is_read_before_the_connection_closes() {
    let server = FakeTokenEndpoint::start().await.expect("server");
    server.reply_raw(Some(RawReply {
        parts: vec![b"HTTP/1.1 200 OK\n\n".to_vec()],
        stall: true,
    }));
    let roots = vec![server.root_cert_der().to_vec()];
    let got = tokio::time::timeout(
        Duration::from_secs(5),
        post_one_click(&server.token_url(), &roots),
    )
    .await
    .expect("answered before the connection closes");
    assert!(matches!(got, Ok(OneClickOutcome::Confirmed)), "{got:?}");
}

/// A long line with no line end is still cut off at the cap, without waiting for the server to
/// close the connection.
#[tokio::test]
async fn a_status_line_with_no_end_stops_at_the_cap() {
    let server = FakeTokenEndpoint::start().await.expect("server");
    server.reply_raw(Some(RawReply {
        parts: vec![vec![b'a'; 9 * 1024]],
        stall: true,
    }));
    let roots = vec![server.root_cert_der().to_vec()];
    let got = tokio::time::timeout(
        Duration::from_secs(5),
        post_one_click(&server.token_url(), &roots),
    )
    .await
    .expect("stopped before the connection closes");
    assert!(matches!(got, Err(UnsubscribeError::Network)), "{got:?}");
}

/// An `HTTP/2` status line isn't HTTP/1.x: a network failure, as before.
#[tokio::test]
async fn an_http_2_status_line_is_a_network_failure() {
    let server = FakeTokenEndpoint::start().await.expect("server");
    server.reply_raw(Some(RawReply {
        parts: vec![b"HTTP/2 200\r\n\r\n".to_vec()],
        stall: false,
    }));
    let roots = vec![server.root_cert_der().to_vec()];
    let got = post_one_click(&server.token_url(), &roots).await;
    assert!(matches!(got, Err(UnsubscribeError::Network)), "{got:?}");
}

/// A connection dropped during the TLS handshake is the network, not the
/// certificate: the next tap may try one-click again.
#[tokio::test]
async fn a_connection_dropped_in_the_handshake_is_a_network_failure() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let port = listener.local_addr().expect("addr").port();
    tokio::spawn(async move {
        while let Ok((socket, _)) = listener.accept().await {
            drop(socket);
        }
    });
    let got = post_one_click(&format!("https://127.0.0.1:{port}/u"), &[]).await;
    assert!(matches!(got, Err(UnsubscribeError::Network)), "{got:?}");
}

#[tokio::test]
async fn an_untrusted_certificate_is_refused_before_sending() {
    let server = FakeHttps::builder().start().await.expect("server");
    let err = post_one_click(&server.url("/u"), &[])
        .await
        .expect_err("untrusted");
    assert!(matches!(err, UnsubscribeError::Tls), "{err:?}");
    assert!(server.requests().await.is_empty());
}

#[tokio::test]
async fn http_urls_are_never_posted_to() {
    let err = post_one_click("http://localhost:1/u", &[])
        .await
        .expect_err("http");
    assert!(matches!(err, UnsubscribeError::NotOffered));
}

#[tokio::test]
async fn a_server_that_never_answers_times_out() {
    const SERVER_DELAY: Duration = Duration::from_secs(60);
    let server = FakeHttps::builder()
        .delay(SERVER_DELAY)
        .start()
        .await
        .expect("server");
    let roots = vec![server.root_cert_der().to_vec()];
    let started = std::time::Instant::now();
    let err = post_one_click(&server.url("/u"), &roots)
        .await
        .expect_err("timeout");
    assert!(matches!(err, UnsubscribeError::Timeout), "{err:?}");
    let took = started.elapsed();
    // Our own timeout, not the server's answer: no sooner than it, and before the server (#673: no
    // tight upper bound, which a loaded runner can miss).
    assert!(
        took >= Duration::from_secs(14) && took < SERVER_DELAY,
        "{took:?}"
    );
}
