//! The authorization code flow (RFC 6749 §4.1) with PKCE (RFC 7636).

use std::time::Duration;

use serde_json::Value;

use super::http::{form, post_form};
use super::pkce::{random_token, CodeVerifier};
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

/// Wipes every string in `value`, such as a token endpoint's reply once the
/// tokens are taken out (#521). Keys aren't secret and stay.
fn wipe_json(value: &mut Value) {
    use zeroize::Zeroize;
    match value {
        Value::String(s) => s.zeroize(),
        Value::Array(items) => items.iter_mut().for_each(wipe_json),
        Value::Object(map) => map.values_mut().for_each(wipe_json),
        _ => {}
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
    let expected =
        url::Url::parse(&pending.provider.redirect_uri).map_err(|_| OAuthError::InvalidProvider)?;
    let (redirect, query) = split_redirect(redirect_url).ok_or(OAuthError::MalformedRedirect)?;
    if redirect.scheme() != expected.scheme() || redirect.path() != expected.path() {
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
    let code = query
        .code
        .filter(|c| !c.is_empty())
        .ok_or(OAuthError::MalformedRedirect)?;
    let body = form(&[
        ("grant_type", "authorization_code"),
        ("code", code.as_str()),
        ("redirect_uri", &pending.provider.redirect_uri),
        ("client_id", &pending.provider.client_id),
        ("code_verifier", pending.verifier.as_str()),
    ]);
    token_request(&pending.provider, body, extra_roots, timeout).await
}

/// The `state` of the redirect a browser handed back, or `None` if it isn't
/// a URL or has none. The FFI looks a pending sign-in up by it. Reads the
/// redirect as [`complete`] does, so the code it passes is wiped too
/// (#2239).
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
    // The body and the parsed reply hold the tokens: both are wiped once the
    // tokens are taken out (#521). The body is wiped when `reply` is dropped
    // (#2415). serde_json copies a string out of it as it is, unless it has
    // a JSON escape, which it first decodes in a scratch buffer of its own,
    // freed unwiped. So `\/`, which some encoders write for every `/` (as in
    // Google's `1//` refresh tokens), is decoded first in a wiped copy
    // ([`unescape_solidus`]); tokens have no other escape (`\u00e9`).
    // RFC 6749 §5.2 errors come as a 4xx with a JSON body. A server error, a
    // rate limit or a body that isn't JSON (an outage or proxy page) says
    // nothing about the grant: try again later, never "refused" (#740 review).
    let status = reply.status;
    if status >= 500 || status == 429 {
        return Err(OAuthError::Network);
    }
    let body = unescape_solidus(&reply.body);
    drop(reply);
    // Parsed and checked for trailing bytes in two steps, so a reply whose
    // JSON is whole but followed by more (a proxy's banner) is wiped before
    // it is refused (#2415 review).
    let mut values = serde_json::Deserializer::from_slice(&body).into_iter::<Value>();
    let parsed = match values.next() {
        Some(Ok(mut json)) => {
            let rest = &body[values.byte_offset()..];
            // RFC 8259 §2: the only bytes allowed after the value.
            if rest
                .iter()
                .all(|b| matches!(b, b' ' | b'\t' | b'\n' | b'\r'))
            {
                Some(json)
            } else {
                wipe_json(&mut json);
                None
            }
        }
        _ => None,
    };
    let Some(mut json) = parsed else {
        return Err(if (200..300).contains(&status) {
            OAuthError::Malformed
        } else {
            OAuthError::Network
        });
    };
    let tokens = tokens_from_reply(status, &json);
    wipe_json(&mut json);
    tokens
}

/// `body` with every `\/` in a JSON string decoded to `/`, in a copy that is
/// wiped when dropped, so serde_json never decodes it in its own scratch
/// buffer, which it frees unwiped (#2415 review). RFC 8259 §7: `\/` is `/`.
/// Every other escape, `\\` included, is copied as it is.
fn unescape_solidus(body: &[u8]) -> Zeroizing<Vec<u8>> {
    let mut out = Zeroizing::new(Vec::with_capacity(body.len()));
    let mut in_string = false;
    let mut bytes = body.iter().copied();
    while let Some(b) = bytes.next() {
        match b {
            b'"' => in_string = !in_string,
            b'\\' if in_string => match bytes.next() {
                Some(b'/') => {
                    out.push(b'/');
                    continue;
                }
                Some(next) => {
                    out.push(b);
                    out.push(next);
                    continue;
                }
                None => {}
            },
            _ => {}
        }
        out.push(b);
    }
    out
}

/// The tokens in a token endpoint's reply with `status`, or why there are none.
fn tokens_from_reply(status: u16, json: &Value) -> Result<Tokens, OAuthError> {
    if !(200..300).contains(&status) {
        // RFC 6749 §5.2: the error code, never shown or logged as text.
        return Err(match json.get("error").and_then(Value::as_str) {
            Some("invalid_grant") => OAuthError::ReauthRequired,
            _ => OAuthError::Refused,
        });
    }
    // RFC 6749 §5.1: token_type is case-insensitive; we only use Bearer.
    // Checked before the token is copied out, so no refusal drops a copy
    // that isn't wiped (#2224 review): from here on it goes straight into
    // `Tokens`, which wipes it.
    let bearer = json
        .get("token_type")
        .and_then(Value::as_str)
        .is_some_and(|t| t.eq_ignore_ascii_case("bearer"));
    if !bearer {
        return Err(OAuthError::Malformed);
    }
    let access_token = json
        .get("access_token")
        .and_then(Value::as_str)
        .filter(|t| !t.is_empty())
        .ok_or(OAuthError::Malformed)?
        .to_owned();
    Ok(Tokens {
        access_token,
        expires_in: json.get("expires_in").and_then(Value::as_u64),
        refresh_token: json
            .get("refresh_token")
            .and_then(Value::as_str)
            .filter(|t| !t.is_empty())
            .map(str::to_owned),
    })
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
    /// before the access token is copied out of the reply.
    #[test]
    fn only_a_bearer_reply_gives_tokens() {
        let reply = |token_type: Option<&str>| {
            let mut json = serde_json::json!({
                "access_token": "secret-access",
                "expires_in": 3600,
            });
            if let Some(t) = token_type {
                json["token_type"] = Value::from(t);
            }
            tokens_from_reply(200, &json)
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
        }
        // A Bearer reply without a token is still malformed.
        let empty = serde_json::json!({"access_token": "", "token_type": "Bearer"});
        assert!(matches!(
            tokens_from_reply(200, &empty),
            Err(OAuthError::Malformed)
        ));
    }

    /// #521: dropping wipes both tokens, and a reply's strings are wiped.
    #[test]
    fn only_an_escaped_slash_in_a_string_is_decoded() {
        for (body, expected) in [
            (r#"{"t":"1\/\/a"}"#, r#"{"t":"1//a"}"#),
            // An escaped backslash, then a plain slash: both stay.
            (r#"{"t":"a\\/b"}"#, r#"{"t":"a\\/b"}"#),
            // An escaped quote doesn't end the string.
            (r#"{"t":"a\"\/b"}"#, r#"{"t":"a\"/b"}"#),
            (r#"{"t":"\u00e9\n"}"#, r#"{"t":"\u00e9\n"}"#),
            // Outside a string, nothing is decoded; a cut-off escape stays.
            (r#"\/{"t":"a\"#, r#"\/{"t":"a\"#),
        ] {
            assert_eq!(
                std::str::from_utf8(&unescape_solidus(body.as_bytes())).unwrap(),
                expected,
                "{body}"
            );
        }
    }

    #[test]
    fn tokens_and_replies_are_wiped() {
        let mut t = Tokens {
            access_token: "secret-access".into(),
            expires_in: Some(3600),
            refresh_token: Some("secret-refresh".into()),
        };
        t.wipe();
        assert!(t.access_token.is_empty());
        assert_eq!(t.refresh_token.as_deref(), Some(""));
        let mut reply =
            serde_json::json!({"access_token": "a", "nested": [{"refresh_token": "r"}], "n": 3});
        wipe_json(&mut reply);
        assert_eq!(
            reply,
            serde_json::json!({"access_token": "", "nested": [{"refresh_token": ""}], "n": 3})
        );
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
