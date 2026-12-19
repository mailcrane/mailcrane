//! The authorization code flow (RFC 6749 §4.1) with PKCE (RFC 7636).

use std::time::Duration;

use super::http::{form, post_form};
use super::pkce::{random_token, CodeVerifier};
use super::reply::TokenReply;
use super::{OAuthError, OAuthProvider};
use zeroize::Zeroizing;

/// What the app opens in the system browser.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthRequest {
    pub url: url::Url,
    /// Also kept in [`PendingAuth`]; the redirect must carry it back.
    pub state: String,
}

/// A started sign-in: what [`complete`] needs. Memory only, never stored;
/// `Debug` hides the verifier and state.
#[derive(Clone)]
pub struct PendingAuth {
    pub provider: OAuthProvider,
    verifier: CodeVerifier,
    state: String,
}

impl std::fmt::Debug for PendingAuth {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PendingAuth")
            .field("provider", &self.provider.id)
            .finish_non_exhaustive()
    }
}

impl PendingAuth {
    /// The `state` this sign-in expects back.
    pub fn state(&self) -> &str {
        &self.state
    }
}

/// Tokens from the token endpoint (RFC 6749 §5.1). `Debug` hides them.
#[derive(Clone, PartialEq, Eq)]
pub struct Tokens {
    pub access_token: String,
    /// Seconds until the access token expires, if the provider said.
    pub expires_in: Option<u64>,
    /// A new refresh token, if the provider issued (or rotated) one.
    pub refresh_token: Option<String>,
}

impl Drop for Tokens {
    fn drop(&mut self) {
        self.wipe();
    }
}

impl Tokens {
    /// Wipes both tokens, as dropping does (#521).
    fn wipe(&mut self) {
        use zeroize::Zeroize;
        self.access_token.zeroize();
        if let Some(refresh) = &mut self.refresh_token {
            refresh.zeroize();
        }
    }
}

impl std::fmt::Debug for Tokens {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Tokens")
            .field("expires_in", &self.expires_in)
            .field("has_refresh_token", &self.refresh_token.is_some())
            .finish_non_exhaustive()
    }
}

/// Starts a sign-in: a fresh verifier and `state` (OS random), and the
/// authorization URL with `response_type=code`, the S256 challenge and
/// `login_hint` if given.
pub fn begin(
    provider: &OAuthProvider,
    login_hint: Option<&str>,
) -> Result<(AuthRequest, PendingAuth), OAuthError> {
    provider.check()?;
    let verifier = CodeVerifier::random()?;
    // `state` isn't secret once the redirect has come back: a plain copy.
    let state = String::clone(&*random_token()?);
    let mut url = provider.authorization_endpoint.clone();
    {
        let mut q = url.query_pairs_mut();
        q.append_pair("response_type", "code")
            .append_pair("client_id", &provider.client_id)
            .append_pair("redirect_uri", &provider.redirect_uri)
            .append_pair("scope", &provider.scopes.join(" "))
            .append_pair("state", &state)
            .append_pair("code_challenge", &verifier.challenge())
            .append_pair("code_challenge_method", "S256");
        if let Some(hint) = login_hint.filter(|h| !h.is_empty()) {
            q.append_pair("login_hint", hint);
        }
        for (k, v) in &provider.extra_auth_params {
            q.append_pair(k, v);
        }
    }
    Ok((
        AuthRequest {
            url,
            state: state.clone(),
        },
        PendingAuth {
            provider: provider.clone(),
            verifier,
            state,
        },
    ))
}

/// Finishes a sign-in from the redirect the browser came back with: checks
/// it's for our redirect URI and carries our `state` (RFC 6749 §10.12),
/// then exchanges the code (with the verifier) for tokens.
pub async fn complete(
    pending: &PendingAuth,
    redirect_url: &str,
    extra_roots: &[Vec<u8>],
    timeout: Duration,
) -> Result<Tokens, OAuthError> {
    let code = checked_code(pending, redirect_url)?;
    let body = form(&[
        ("grant_type", "authorization_code"),
        ("code", code.as_str()),
        ("redirect_uri", &pending.provider.redirect_uri),
        ("client_id", &pending.provider.client_id),
        ("code_verifier", pending.verifier.as_str()),
    ]);
    token_request(&pending.provider, body, extra_roots, timeout).await
}

/// Runs every check [`complete`] runs before it sends anything, and sends
/// nothing: `Ok` when [`complete`] would go on to exchange the code. The FFI
/// runs it before it uses up the started sign-in (#2504), so a redirect it
/// refuses here (another redirect URI, no code) leaves that sign-in for the
/// real redirect. [`OAuthError::Denied`] is the provider's answer to this
/// sign-in, so it counts as used.
pub fn check_redirect(pending: &PendingAuth, redirect_url: &str) -> Result<(), OAuthError> {
    checked_code(pending, redirect_url).map(drop)
}

/// The code of a redirect that passed [`complete`]'s checks: for our
/// redirect URI, with our `state`, no error and a code. Wiped when dropped.
fn checked_code(
    pending: &PendingAuth,
    redirect_url: &str,
) -> Result<Zeroizing<String>, OAuthError> {
    let expected =
        url::Url::parse(&pending.provider.redirect_uri).map_err(|_| OAuthError::InvalidProvider)?;
    let (redirect, query) = split_redirect(redirect_url).ok_or(OAuthError::MalformedRedirect)?;
    if !same_redirect(&redirect, &expected) {
        return Err(OAuthError::MalformedRedirect);
    }
    // The state is checked first: nothing else in a forged redirect is trusted.
    match &query.state {
        Some(s) if constant_time_eq(s.as_bytes(), pending.state.as_bytes()) => {}
        _ => return Err(OAuthError::StateMismatch),
    }
    if query.error {
        return Err(OAuthError::Denied);
    }
    // Single-use and bound to the verifier: the decoded copy is wiped
    // (#2239), and so is the request body that carries both (#2398).
    query
        .code
        .filter(|c| !c.is_empty())
        .ok_or(OAuthError::MalformedRedirect)
}

/// Whether a redirect is for our redirect URI (RFC 6749 §10.12, RFC 8252
/// §8.10): the same scheme, host, port (a scheme's default port filled
/// in), path and userinfo, all as parsed, so `https://other.example.org`
/// with our path, another port or a `user@` part is refused (#2497). A
/// private-use scheme (`app.mailcrane:/oauth2redirect`) has no host or
/// port, so `app.mailcrane://evil/...` is refused too; an empty authority
/// (`app.mailcrane:///oauth2redirect`, which `url` reads as the host `""`)
/// names no host and counts as none.
///
/// Strict on purpose: no provider uses a loopback redirect. RFC 8252 §7.3
/// has the client pick a loopback port at run time; supporting that means
/// ignoring the port here, for an IP literal loopback host only.
fn same_redirect(got: &url::Url, expected: &url::Url) -> bool {
    got.scheme() == expected.scheme()
        && host(got) == host(expected)
        && got.port_or_known_default() == expected.port_or_known_default()
        && got.path() == expected.path()
        && got.username() == expected.username()
        && got.password().unwrap_or("") == expected.password().unwrap_or("")
}

/// A URL's host, with an empty one (only a non-special scheme has that)
/// read as none.
fn host(url: &url::Url) -> Option<&str> {
    url.host_str().filter(|h| !h.is_empty())
}

/// The `state` of the redirect a browser handed back, or `None` if it isn't
/// a URL or has none. The FFI looks a pending sign-in up by it. Reads the
/// redirect as [`complete`] does, so the code it passes is wiped too
/// (#2239). It checks nothing else: [`check_redirect`] and [`complete`]
/// check that the redirect is ours, so the FFI runs [`check_redirect`]
/// before it uses up the sign-in this finds (#2504).
pub fn redirect_state(redirect_url: &str) -> Option<String> {
    // Not secret once the redirect has come back: a plain copy.
    let (_, query) = split_redirect(redirect_url)?;
    query.state.map(|s| String::clone(&s))
}

/// Splits a redirect at its query: the part before it, parsed (`None` if
/// it isn't a URL), and the query, read straight from `redirect_url`. Only
/// the part before the query, which holds no code, is handed to
/// `Url::parse`: its serialization is freed unwiped, after growing to
/// escape any character that needs it.
fn split_redirect(redirect_url: &str) -> Option<(url::Url, RedirectQuery)> {
    // As the URL Standard's parser does: C0 controls and spaces at either
    // end are trimmed (tabs and newlines within, `form_decode` drops).
    let redirect_url = redirect_url.trim_matches(|c: char| c <= ' ');
    let before_fragment = redirect_url.split('#').next().unwrap_or("");
    let (base, query) = before_fragment
        .split_once('?')
        .unwrap_or((before_fragment, ""));
    let url = url::Url::parse(base).ok()?;
    Some((url, redirect_query(query)))
}

/// What [`complete`] reads from a redirect's query (the first of each).
struct RedirectQuery {
    state: Option<Zeroizing<String>>,
    error: bool,
    code: Option<Zeroizing<String>>,
}

/// Walks the query once, as `application/x-www-form-urlencoded` (the
/// WHATWG URL Standard's parser, which `Url::query_pairs` follows too).
/// It decodes each value itself, into one buffer sized up front that is
/// wiped when dropped: `query_pairs` would grow its buffer as it decodes
/// and free copies of the code's prefixes unwiped (#2239 review).
fn redirect_query(raw_query: &str) -> RedirectQuery {
    let mut query = RedirectQuery {
        state: None,
        error: false,
        code: None,
    };
    for pair in raw_query.split('&') {
        if pair.is_empty() {
            continue;
        }
        let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
        let key = form_decode(key);
        let slot = match key.as_str() {
            "state" if query.state.is_none() => &mut query.state,
            "error" => {
                query.error = true;
                continue;
            }
            "code" if query.code.is_none() => &mut query.code,
            _ => continue,
        };
        *slot = Some(form_decode(value));
    }
    query
}

/// One form-urlencoded name or value: `+` is a space and `%XX` a byte
/// (an escape that isn't one is kept as it is). A tab or newline is
/// dropped, as the URL Standard's parser drops them from the whole URL. Bytes that aren't UTF-8
/// make it empty, so neither `state` nor the code can match: the buffer is
/// wiped either way, and never grows.
fn form_decode(raw: &str) -> Zeroizing<String> {
    let mut out = Zeroizing::new(Vec::with_capacity(raw.len()));
    // Tabs and newlines go first, so one inside an escape (`%\n2F`) doesn't
    // split it, as the URL parser drops them from the whole URL first.
    let mut bytes = raw.bytes().filter(|b| !matches!(b, b'\t' | b'\n' | b'\r'));
    while let Some(byte) = bytes.next() {
        let byte = match byte {
            b'+' => b' ',
            b'%' => {
                let mut ahead = bytes.clone();
                match (ahead.next().and_then(hex), ahead.next().and_then(hex)) {
                    (Some(hi), Some(lo)) => {
                        bytes = ahead;
                        hi << 4 | lo
                    }
                    _ => b'%',
                }
            }
            b => b,
        };
        out.push(byte);
    }
    match String::from_utf8(std::mem::take(&mut *out)) {
        Ok(text) => Zeroizing::new(text),
        Err(e) => {
            drop(Zeroizing::new(e.into_bytes()));
            Zeroizing::new(String::new())
        }
    }
}

fn hex(digit: u8) -> Option<u8> {
    (digit as char)
        .to_digit(16)
        .and_then(|d| u8::try_from(d).ok())
}

/// Gets a new access token with a refresh token (RFC 6749 §6).
/// `invalid_grant` means the user must sign in again.
pub async fn refresh(
    provider: &OAuthProvider,
    refresh_token: &str,
    extra_roots: &[Vec<u8>],
    timeout: Duration,
) -> Result<Tokens, OAuthError> {
    provider.check()?;
    let body = form(&[
        ("grant_type", "refresh_token"),
        ("refresh_token", refresh_token),
        ("client_id", &provider.client_id),
    ]);
    token_request(provider, body, extra_roots, timeout).await
}

/// Revokes a refresh token at the provider's RFC 7009 endpoint (#1508):
/// `token` with `token_type_hint=refresh_token` (RFC 7009 §2.1). Success is
/// a 200 (RFC 7009 §2.2, which answers 200 for a token already invalid too);
/// anything else is `Refused`, and the caller only logs it. A provider with
/// no endpoint is `InvalidProvider`: nothing is sent.
pub async fn revoke(
    provider: &OAuthProvider,
    refresh_token: &str,
    extra_roots: &[Vec<u8>],
    timeout: Duration,
) -> Result<(), OAuthError> {
    provider.check()?;
    let endpoint = provider
        .revocation_endpoint
        .as_ref()
        .ok_or(OAuthError::InvalidProvider)?;
    let body = form(&[
        ("token", refresh_token),
        ("token_type_hint", "refresh_token"),
        // A public client names itself (RFC 7009 §2.1, RFC 6749 §2.3.1).
        ("client_id", &provider.client_id),
    ]);
    // Only the status is read: RFC 7009 §2.2 gives the body no meaning.
    let reply = post_form(endpoint, body, extra_roots, timeout).await?;
    if reply.status == 200 {
        Ok(())
    } else {
        Err(OAuthError::Refused)
    }
}

async fn token_request(
    provider: &OAuthProvider,
    body: zeroize::Zeroizing<Vec<u8>>,
    extra_roots: &[Vec<u8>],
    timeout: Duration,
) -> Result<Tokens, OAuthError> {
    let reply = post_form(&provider.token_endpoint, body, extra_roots, timeout).await?;
    // The body holds the tokens: it is wiped when `reply` is dropped
    // (#2415). It is read in place by [`TokenReply::parse`], which keeps
    // each string it decodes in a buffer that is wiped when dropped, on
    // every path: a token with an escape, a reply that breaks after a
    // token, a repeated key (#2418 review, #2417). The tokens are moved out
    // of it into `Tokens`, which wipes them (#521).
    // RFC 6749 §5.2 errors come as a 4xx with a JSON body. A server error, a
    // rate limit or a body that isn't JSON (an outage or proxy page) says
    // nothing about the grant: try again later, never "refused" (#740 review).
    let status = reply.status;
    if status >= 500 || status == 429 {
        return Err(OAuthError::Network);
    }
    let parsed = TokenReply::parse(&reply.body);
    drop(reply);
    let Some(parsed) = parsed else {
        return Err(if (200..300).contains(&status) {
            OAuthError::Malformed
        } else {
            OAuthError::Network
        });
    };
    tokens_from_reply(status, parsed)
}

/// The tokens in a token endpoint's reply with `status`, or why there are none.
fn tokens_from_reply(status: u16, mut reply: TokenReply) -> Result<Tokens, OAuthError> {
    if !(200..300).contains(&status) {
        // RFC 6749 §5.2: the error code, never shown or logged as text.
        return Err(match reply.error.as_deref().map(String::as_str) {
            Some("invalid_grant") => OAuthError::ReauthRequired,
            _ => OAuthError::Refused,
        });
    }
    // RFC 6749 §5.1: token_type is case-insensitive; we only use Bearer.
    let bearer = reply
        .token_type
        .as_deref()
        .is_some_and(|t| t.eq_ignore_ascii_case("bearer"));
    if !bearer {
        return Err(OAuthError::Malformed);
    }
    // Each token's buffer is moved into `Tokens`, which wipes it, never
    // copied (#2224 review); what is left of the reply is wiped as it drops.
    let access_token = take_nonempty(&mut reply.access_token).ok_or(OAuthError::Malformed)?;
    Ok(Tokens {
        access_token,
        expires_in: reply.expires_in,
        refresh_token: take_nonempty(&mut reply.refresh_token),
    })
}

/// The string in `slot`, moved out without a copy, unless there is none or
/// it is empty.
fn take_nonempty(slot: &mut Option<Zeroizing<String>>) -> Option<String> {
    slot.as_mut()
        .filter(|s| !s.is_empty())
        .map(|s| std::mem::take(&mut **s))
}

/// Compares without stopping at the first difference.
fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

#[cfg(test)]
mod tests {
    /// #2224 review: only a Bearer reply gives tokens (RFC 6749 §5.1, the
    /// type is case-insensitive); any other type, or none, is malformed
    /// before the access token is moved out of the reply.
    #[test]
    fn only_a_bearer_reply_gives_tokens() {
        let reply = |token_type: Option<&str>| {
            let body = match token_type {
                Some(t) => format!(
                    r#"{{"access_token":"secret-access","expires_in":3600,"token_type":"{t}"}}"#
                ),
                None => r#"{"access_token":"secret-access","expires_in":3600}"#.to_owned(),
            };
            tokens_from_reply(200, TokenReply::parse(body.as_bytes()).expect("json"))
        };
        for token_type in [Some("mac"), Some("DPoP"), Some(""), None] {
            assert!(
                matches!(reply(token_type), Err(OAuthError::Malformed)),
                "{token_type:?}"
            );
        }
        for token_type in ["Bearer", "bearer", "BEARER"] {
            let tokens = reply(Some(token_type)).expect(token_type);
            assert_eq!(tokens.access_token, "secret-access");
            assert_eq!(tokens.expires_in, Some(3600));
        }
        // A Bearer reply without a token is still malformed.
        let empty = TokenReply::parse(br#"{"access_token":"","token_type":"Bearer"}"#);
        assert!(matches!(
            tokens_from_reply(200, empty.expect("json")),
            Err(OAuthError::Malformed)
        ));
    }

    /// RFC 6749 §5.2: an error reply's code, read the same way.
    #[test]
    fn an_error_reply_says_whether_the_grant_is_gone() {
        for (body, expected) in [
            (r#"{"error":"invalid_grant"}"#, OAuthError::ReauthRequired),
            (r#"{"error":"invalid_client"}"#, OAuthError::Refused),
            (r#"{"error":7}"#, OAuthError::Refused),
            ("[]", OAuthError::Refused),
        ] {
            let reply = TokenReply::parse(body.as_bytes()).expect(body);
            assert_eq!(
                tokens_from_reply(400, reply).err(),
                Some(expected),
                "{body}"
            );
        }
    }

    /// #521: dropping wipes both tokens.
    #[test]
    fn tokens_are_wiped() {
        let mut t = Tokens {
            access_token: "secret-access".into(),
            expires_in: Some(3600),
            refresh_token: Some("secret-refresh".into()),
        };
        t.wipe();
        assert!(t.access_token.is_empty());
        assert_eq!(t.refresh_token.as_deref(), Some(""));
    }

    use super::*;

    pub(crate) fn provider(token: &str) -> OAuthProvider {
        OAuthProvider {
            id: "test".into(),
            authorization_endpoint: url::Url::parse("https://auth.example.org/authorize")
                .expect("url"),
            token_endpoint: url::Url::parse(token).expect("url"),
            client_id: "client-1".into(),
            scopes: vec!["mail".into(), "offline".into()],
            redirect_uri: "app.mailcrane:/oauth2redirect".into(),
            extra_auth_params: vec![("prompt".into(), "consent".into())],
            revocation_endpoint: None,
        }
    }

    #[test]
    fn the_authorization_url_has_pkce_and_state() {
        let (req, pending) = begin(
            &provider("https://auth.example.org/token"),
            Some("ana@example.org"),
        )
        .expect("begin");
        let q: std::collections::HashMap<String, String> =
            req.url.query_pairs().into_owned().collect();
        assert_eq!(q.get("response_type").map(String::as_str), Some("code"));
        assert_eq!(
            q.get("code_challenge_method").map(String::as_str),
            Some("S256")
        );
        assert_eq!(q.get("code_challenge"), Some(&pending.verifier.challenge()));
        assert_eq!(q.get("state"), Some(&req.state));
        assert_eq!(q.get("scope").map(String::as_str), Some("mail offline"));
        assert_eq!(
            q.get("login_hint").map(String::as_str),
            Some("ana@example.org")
        );
        assert_eq!(q.get("prompt").map(String::as_str), Some("consent"));
        // The verifier itself never leaves the device before the exchange.
        assert!(!req.url.as_str().contains(pending.verifier.as_str()));
        assert!(!format!("{pending:?}").contains(&req.state));
    }

    #[test]
    fn plain_http_endpoints_are_refused() {
        let mut p = provider("https://auth.example.org/token");
        p.token_endpoint = url::Url::parse("http://auth.example.org/token").expect("url");
        assert!(matches!(begin(&p, None), Err(OAuthError::InvalidProvider)));
    }

    /// #1508: a revocation endpoint must be https too (RFC 7009 §2.1
    /// carries the refresh token).
    #[tokio::test]
    async fn a_plain_http_revocation_endpoint_is_refused() {
        let mut p = provider("https://auth.example.org/token");
        p.revocation_endpoint =
            Some(url::Url::parse("https://auth.example.org/revoke").expect("url"));
        assert_eq!(p.check(), Ok(()));
        p.revocation_endpoint =
            Some(url::Url::parse("http://auth.example.org/revoke").expect("url"));
        assert_eq!(p.check(), Err(OAuthError::InvalidProvider));
        assert_eq!(
            revoke(&p, "refresh-1", &[], Duration::from_secs(1)).await,
            Err(OAuthError::InvalidProvider),
            "nothing is sent"
        );
        p.revocation_endpoint = None;
        assert_eq!(
            revoke(&p, "refresh-1", &[], Duration::from_secs(1)).await,
            Err(OAuthError::InvalidProvider),
            "no endpoint: nothing is sent"
        );
    }

    #[tokio::test]
    async fn a_wrong_or_missing_state_is_rejected_before_any_request() {
        let (_, pending) = begin(&provider("https://127.0.0.1:9/token"), None).expect("begin");
        for redirect in [
            "app.mailcrane:/oauth2redirect?code=abc&state=forged",
            "app.mailcrane:/oauth2redirect?code=abc",
            "app.mailcrane:/oauth2redirect?code=abc&state=",
        ] {
            assert_eq!(
                complete(&pending, redirect, &[], Duration::from_secs(1)).await,
                Err(OAuthError::StateMismatch),
                "{redirect}"
            );
        }
        let other_app = format!(
            "evil.app:/oauth2redirect?code=abc&state={}",
            pending.state()
        );
        assert_eq!(
            complete(&pending, &other_app, &[], Duration::from_secs(1)).await,
            Err(OAuthError::MalformedRedirect)
        );
        let denied = format!(
            "app.mailcrane:/oauth2redirect?error=access_denied&state={}",
            pending.state()
        );
        assert_eq!(
            complete(&pending, &denied, &[], Duration::from_secs(1)).await,
            Err(OAuthError::Denied)
        );
    }

    /// #2497: a redirect for another host, port, userinfo or (for a
    /// private-use scheme) authority is refused before the state check, so
    /// before any request: the token endpoint here can't be reached.
    #[tokio::test]
    async fn a_redirect_for_another_authority_is_refused_before_any_request() {
        let cases: [(&str, &[&str]); 3] = [
            (
                "https://app.example.org/cb",
                &[
                    "https://other.example.org/cb",
                    "https://app.example.org:8443/cb",
                    "https://x@app.example.org/cb",
                    "https://x:y@app.example.org/cb",
                    "https://app.example.org@evil.example/cb",
                    "https://app.example.org./cb",
                    "https://app.example.org:0/cb",
                    "http://app.example.org/cb",
                    "https://app.example.org/cb/",
                ],
            ),
            // RFC 8252 §7.3's run-time port isn't supported yet.
            (
                "http://127.0.0.1/cb",
                &["http://127.0.0.1:51234/cb", "http://127.0.0.2/cb"],
            ),
            (
                "app.mailcrane:/oauth2redirect",
                &[
                    "app.mailcrane://evil/oauth2redirect",
                    "app.mailcrane://x@/oauth2redirect",
                ],
            ),
        ];
        for (ours, forged) in cases {
            let mut p = provider("https://127.0.0.1:9/token");
            p.redirect_uri = ours.into();
            let (_, pending) = begin(&p, None).expect("begin");
            for redirect in forged {
                let url = format!("{redirect}?code=c&state={}", pending.state());
                assert_eq!(
                    complete(&pending, &url, &[], Duration::from_secs(1)).await,
                    Err(OAuthError::MalformedRedirect),
                    "{ours}: {url}"
                );
            }
        }
    }

    /// #2497: the same redirect written another way passes the check (and
    /// then meets the state check, here a forged state).
    #[tokio::test]
    async fn the_same_redirect_written_another_way_passes_the_check() {
        let cases: [(&str, &[&str]); 3] = [
            (
                "https://app.example.org/cb",
                &[
                    "https://app.example.org/cb",
                    "https://app.example.org:443/cb",
                    "HTTPS://App.Example.ORG/cb",
                ],
            ),
            ("http://127.0.0.1/cb", &["http://127.0.0.1:80/cb"]),
            (
                "app.mailcrane:/oauth2redirect",
                &[
                    "app.mailcrane:/oauth2redirect",
                    "app.mailcrane:///oauth2redirect",
                ],
            ),
        ];
        for (ours, same) in cases {
            let mut p = provider("https://127.0.0.1:9/token");
            p.redirect_uri = ours.into();
            let (_, pending) = begin(&p, None).expect("begin");
            for redirect in same {
                let url = format!("{redirect}?code=c&state=forged");
                assert_eq!(
                    complete(&pending, &url, &[], Duration::from_secs(1)).await,
                    Err(OAuthError::StateMismatch),
                    "{ours}: {url}"
                );
            }
        }
    }

    /// #2504: `check_redirect` gives `complete`'s answer for every redirect
    /// `complete` refuses before sending anything, and `Ok` for one it
    /// would exchange.
    #[tokio::test]
    async fn check_redirect_answers_as_complete_does_before_the_exchange() {
        let (_, pending) = begin(&provider("https://127.0.0.1:9/token"), None).expect("begin");
        let state = pending.state();
        for redirect in [
            format!("app.mailcrane://evil/oauth2redirect?code=c&state={state}"),
            format!("app.mailcrane://x@/oauth2redirect?code=c&state={state}"),
            format!("https://evil.example.org/oauth2redirect?code=c&state={state}"),
            format!("app.mailcrane:/other?code=c&state={state}"),
            format!("app.mailcrane:/oauth2redirect?state={state}"),
            format!("app.mailcrane:/oauth2redirect?code=&state={state}"),
            "app.mailcrane:/oauth2redirect?code=c&state=forged".to_owned(),
            "app.mailcrane:/oauth2redirect?code=c".to_owned(),
            format!("app.mailcrane:/oauth2redirect?error=access_denied&state={state}"),
            "not a url".to_owned(),
        ] {
            let checked = check_redirect(&pending, &redirect).err();
            assert!(checked.is_some(), "{redirect}");
            assert_eq!(
                checked,
                complete(&pending, &redirect, &[], Duration::from_secs(1))
                    .await
                    .err(),
                "{redirect}"
            );
        }
        for ours in [
            format!("app.mailcrane:/oauth2redirect?code=c&state={state}"),
            format!("app.mailcrane:///oauth2redirect?code=c&state={state}"),
        ] {
            assert_eq!(check_redirect(&pending, &ours), Ok(()), "{ours}");
        }
    }

    #[test]
    fn tokens_never_show_in_debug() {
        let t = Tokens {
            access_token: "secret-access".into(),
            expires_in: Some(3600),
            refresh_token: Some("secret-refresh".into()),
        };
        let shown = format!("{t:?}");
        assert!(!shown.contains("secret"));
    }
}
