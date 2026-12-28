//! The JMAP session (RFC 8620 §2): where to send requests and which account
//! holds the mail.

use crate::http::{get_following, sends_credentials, Auth, ClientConfig};
use crate::{JmapError, CAP_CORE, CAP_MAIL};
use serde_json::Value;

/// What the server says about itself and the user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Session {
    /// The session URL the user entered, before any redirect. The
    /// credentials go only to its host, its subdomains, and siblings under a
    /// public suffix we positively know (#1172).
    pub entered_url: url::Url,
    /// Where method calls go (RFC 8620 §3.1).
    pub api_url: url::Url,
    /// Template for downloading blobs (RFC 8620 §6.2).
    pub download_url: String,
    /// Where blobs are uploaded (RFC 8620 §6.1).
    pub upload_url: String,
    pub username: String,
    /// The account with the mail capability (`primaryAccounts`).
    pub mail_account_id: String,
    /// Changes when the session does.
    pub state: String,
    /// The most ids one `/get` call may ask for (RFC 8620 §2,
    /// `maxObjectsInGet` of the core capability), when the server says.
    pub max_objects_in_get: Option<usize>,
    /// The server offers sending (`urn:ietf:params:jmap:submission`, RFC
    /// 8621 §1.3.2), and with it identities (§6).
    pub submission: bool,
}

/// The session URL for what the user typed: a domain becomes
/// `https://<domain>/.well-known/jmap` (RFC 8620 §2.2), and so does an
/// `https:` URL without a path; an `https:` URL with a path is used as
/// given. One with a user name or password is refused (#2560): the URL is
/// stored with the account, so a password in it would sit in plain text
/// outside the keystore. So is one with a query or a fragment (#2570
/// review), where a token such as `?access_token=` would sit the same way;
/// a JMAP session resource (RFC 8620 §2) takes neither.
pub fn session_url(input: &str) -> Result<url::Url, JmapError> {
    let url = any_session_url(input)?;
    if url_has_userinfo(&url) || url.query().is_some() || url.fragment().is_some() {
        return Err(JmapError::InvalidUrl);
    }
    Ok(url)
}

/// Whether `url` carries a user name or a password, an empty one included
/// (`https://:p@host/`). The one rule for every JMAP URL (#2560, #2567): the
/// entered session URL, each redirect hop, the session's `apiUrl` and
/// templates, and autoconfig's fetches. Userinfo in any of them would be
/// stored in plain text, or sent as Basic auth next to the account's own.
pub fn url_has_userinfo(url: &url::Url) -> bool {
    !url.username().is_empty() || url.password().is_some()
}

/// The URL [`discover`] fetches for a stored session URL: as
/// [`session_url`], but a user name or password is dropped rather than
/// refused (#2560 self-review), so an account saved before that check
/// keeps working. The account's own credentials sign in, never these. A
/// query parameter that names a credential, and a fragment, are dropped as
/// well ([`without_credential_params`], #2577), so a token saved before
/// setup refused one is never sent.
pub fn stored_session_url(input: &str) -> Result<url::Url, JmapError> {
    let mut url = any_session_url(input)?;
    // Only fails for a URL that cannot have a user name (no host), which
    // `any_session_url` never returns.
    let _ = url.set_username("");
    let _ = url.set_password(None);
    let mut url = without_credential_params(&url);
    // What setup stores for a bare host, once a query that only held
    // credentials is gone.
    if url.path() == "/" && url.query().is_none() {
        url.set_path("/.well-known/jmap");
    }
    Ok(url)
}

/// The text of a saved session URL once [`stored_session_url`] has dropped a
/// credential from its query or its fragment, or `None` when there was
/// nothing to drop (or it doesn't parse). The one copy of the rule for the
/// store's once-only clean-up of the saved text (#2577); a user name or
/// password is left to migration 0072, so a URL changes only for these.
pub fn session_url_without_credentials(input: &str) -> Option<String> {
    let url = any_session_url(input).ok()?;
    if without_credential_params(&url) == url {
        return None;
    }
    stored_session_url(input).ok().map(|u| u.to_string())
}

/// Whether a query parameter called `name` (as written, percent-encoded)
/// carries a credential (#2577): one of the names below, or any name that
/// contains `token`, `secret` or `password`, compared case-insensitively
/// after percent-decoding.
fn is_credential_param(name: &str) -> bool {
    const NAMES: [&str; 19] = [
        "token",
        "access_token",
        "id_token",
        "refresh_token",
        "auth",
        "authorization",
        "bearer",
        "password",
        "passwd",
        "pass",
        "pwd",
        "secret",
        "api_key",
        "apikey",
        "key",
        "sig",
        "signature",
        "session",
        "sid",
    ];
    // `+` is read as a space like the rest of a query, which no listed name
    // contains either way.
    let decoded = url::form_urlencoded::parse(name.as_bytes())
        .next()
        .map(|(k, _)| k.to_ascii_lowercase())
        .unwrap_or_default();
    NAMES.contains(&decoded.as_str())
        || ["token", "secret", "password"]
            .iter()
            .any(|word| decoded.contains(word))
}

/// `url` without a query parameter that carries a credential, and without a
/// fragment (a token there is the same leak, #2577). The other parameters
/// stay as written, in order, and the `?` goes with the last one. The path
/// is not looked at: `/jmap/token/session` is a path.
pub fn without_credential_params(url: &url::Url) -> url::Url {
    let mut out = url.clone();
    if out.fragment().is_some_and(|f| !f.is_empty()) {
        out.set_fragment(None);
    }
    let Some(query) = url.query() else {
        return out;
    };
    let kept: Vec<&str> = query
        .split('&')
        .filter(|pair| {
            let name = pair.split_once('=').map_or(*pair, |(n, _)| n);
            !is_credential_param(name)
        })
        .collect();
    if kept.len() != query.split('&').count() {
        if kept.iter().all(|p| p.is_empty()) {
            out.set_query(None);
        } else {
            out.set_query(Some(&kept.join("&")));
        }
    }
    out
}

fn any_session_url(input: &str) -> Result<url::Url, JmapError> {
    let t = input.trim();
    if t.to_ascii_lowercase().starts_with("https://") {
        let mut url = url::Url::parse(t).map_err(|_| JmapError::InvalidUrl)?;
        if url.path() == "/" && url.query().is_none() {
            url.set_path("/.well-known/jmap");
        }
        return Ok(url);
    }
    if t.contains("://") || t.is_empty() || t.contains(['/', '?', '#', '@', ' ']) {
        return Err(JmapError::InvalidUrl);
    }
    url::Url::parse(&format!("https://{t}/.well-known/jmap")).map_err(|_| JmapError::InvalidUrl)
}

/// Largest session document read (#1519). It lists every account the
/// user can reach with its capabilities (RFC 8620 §2), about 1.5 to 3 KB
/// each, so a user with a thousand shared or delegated accounts has a
/// session of a few MiB (#1519 review and self-review). Its tree is
/// bounded on its own ([`crate::request::MAX_TREE_BYTES`]), which is the
/// tighter limit for such a session, so the text cap can be twice a method
/// call's and stays out of its way.
pub const MAX_SESSION_BYTES: usize = 8 * 1024 * 1024;

/// Fetches and checks the session. Redirects from the well-known URL are
/// followed (to `https:` only), with the credentials only to the entered
/// host, its subdomains, or a sibling under a public suffix we positively
/// know (`.com`, `co.uk`). A session served by a hop that got no
/// credentials, or whose `apiUrl` is anywhere else, is refused with
/// `InvalidUrl`, wherever the redirects led (#1172, #1177).
pub async fn discover(
    input: &str,
    auth: &Auth,
    config: &ClientConfig,
) -> Result<Session, JmapError> {
    let url = stored_session_url(input)?;
    let (final_url, body) = get_following(&url, auth, config, MAX_SESSION_BYTES).await?;
    parse_session(&body, &final_url, &url)
}

/// Parses a session object. Relative URLs are resolved against `base`, the
/// URL it came from; every URL must be `https:`, and `apiUrl` must be a host
/// the credentials for `entered` may go to (its host, a subdomain, or a
/// sibling under a suffix we positively know), since every method call
/// carries the credentials there (#1172). The download and upload templates
/// are checked when used. None of `apiUrl`, `downloadUrl`, `uploadUrl` or
/// `eventSourceUrl` may carry a user name or password (#2567): a template
/// that resolves to one is refused here, before it is stored; one that
/// doesn't resolve as written is left to its check when used. A session whose tree could pass
/// [`crate::request::MAX_TREE_BYTES`] is [`JmapError::TooLarge`], refused
/// before it is parsed (#1519 review).
pub fn parse_session(
    body: &[u8],
    base: &url::Url,
    entered: &url::Url,
) -> Result<Session, JmapError> {
    crate::request::check_tree_cost(body)?;
    let v: Value = serde_json::from_slice(body).map_err(|_| JmapError::Malformed)?;
    let caps = v.get("capabilities").and_then(Value::as_object);
    if !caps.is_some_and(|c| c.contains_key(CAP_CORE) && c.contains_key(CAP_MAIL)) {
        return Err(JmapError::NotJmap);
    }
    let text = |key: &str| v.get(key).and_then(Value::as_str).map(str::to_owned);
    let api = text("apiUrl").ok_or(JmapError::Malformed)?;
    let api_url = base.join(&api).map_err(|_| JmapError::InvalidUrl)?;
    if api_url.scheme() != "https"
        || url_has_userinfo(&api_url)
        || !sends_credentials(entered, &api_url)
    {
        return Err(JmapError::InvalidUrl);
    }
    for key in ["downloadUrl", "uploadUrl", "eventSourceUrl"] {
        let given = text(key);
        let joined = given.as_deref().and_then(|g| api_url.join(g).ok());
        if joined.as_ref().is_some_and(url_has_userinfo) {
            return Err(JmapError::InvalidUrl);
        }
    }
    let mail_account_id = v
        .get("primaryAccounts")
        .and_then(|p| p.get(CAP_MAIL))
        .and_then(Value::as_str)
        .map(str::to_owned)
        .ok_or(JmapError::NotJmap)?;
    let max_objects_in_get = caps
        .and_then(|c| c.get(CAP_CORE))
        .and_then(|core| core.get("maxObjectsInGet"))
        .and_then(Value::as_u64)
        .and_then(|n| usize::try_from(n).ok())
        .filter(|n| *n > 0);
    let submission = caps.is_some_and(|c| c.contains_key(crate::CAP_SUBMISSION));
    Ok(Session {
        submission,
        entered_url: entered.clone(),
        api_url,
        max_objects_in_get,
        download_url: text("downloadUrl").unwrap_or_default(),
        upload_url: text("uploadUrl").unwrap_or_default(),
        username: text("username").unwrap_or_default(),
        mail_account_id,
        state: text("state").unwrap_or_default(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_urls() {
        assert_eq!(
            session_url("https://jmap.example.org").map(|u| u.to_string()),
            Ok("https://jmap.example.org/.well-known/jmap".to_owned())
        );
        assert_eq!(
            session_url("fastmail.com").map(|u| u.to_string()),
            Ok("https://fastmail.com/.well-known/jmap".to_owned())
        );
        assert_eq!(
            session_url(" https://api.example.org/jmap/session ").map(|u| u.to_string()),
            Ok("https://api.example.org/jmap/session".to_owned())
        );
        for bad in [
            "",
            "http://example.org",
            "ftp://x",
            "a b",
            "user@example.org",
            "x/y",
        ] {
            assert_eq!(session_url(bad), Err(JmapError::InvalidUrl), "{bad}");
        }
    }

    /// #2560: a URL with a user name or password is refused. The password
    /// would otherwise be stored with the account's session URL, in plain
    /// text outside the keystore.
    #[test]
    fn a_url_with_userinfo_is_refused() {
        for bad in [
            "https://u:p@jmap.example.org/",
            "https://u@jmap.example.org/",
            "https://:p@jmap.example.org/",
            "https://u:p@api.example.org/jmap/session",
            "HTTPS://u:p@jmap.example.org",
        ] {
            assert_eq!(session_url(bad), Err(JmapError::InvalidUrl), "{bad}");
        }
        // An account stored before that check still reaches its server,
        // without the user name or password.
        for stored in [
            "https://u:p@jmap.example.org/",
            "https://u@jmap.example.org",
        ] {
            assert_eq!(
                stored_session_url(stored).map(|u| u.to_string()),
                Ok("https://jmap.example.org/.well-known/jmap".to_owned()),
                "{stored}"
            );
        }
        // An @ in the path is not userinfo.
        assert_eq!(
            session_url("https://api.example.org/jmap/@me").map(|u| u.to_string()),
            Ok("https://api.example.org/jmap/@me".to_owned())
        );
    }

    /// #2570 review: a URL with a query or a fragment is refused, since a
    /// token in it would be stored in plain text with the account, as a
    /// password in the userinfo would. A stored one is read without the
    /// credential (#2577) and keeps its other parameters.
    #[test]
    fn a_url_with_a_query_or_a_fragment_is_refused() {
        for bad in [
            "https://jmap.example.org/session?access_token=tok-123",
            "https://jmap.example.org/?token=tok-123",
            "https://jmap.example.org/session?",
            "https://jmap.example.org/session#tok-123",
            "https://jmap.example.org/session#",
            "HTTPS://jmap.example.org/.well-known/jmap?password=p",
        ] {
            assert_eq!(session_url(bad), Err(JmapError::InvalidUrl), "{bad}");
        }
        assert_eq!(
            stored_session_url("https://jmap.example.org/session?access_token=tok-123&x=1")
                .map(|u| u.to_string()),
            Ok("https://jmap.example.org/session?x=1".to_owned())
        );
    }

    fn cleaned(input: &str) -> String {
        stored_session_url(input).expect("a URL").to_string()
    }

    /// #2577: credential-named parameters go, whatever the case or the
    /// encoding of their name; the others stay as written, in order.
    #[test]
    fn credential_named_query_parameters_are_dropped() {
        for (stored, want) in [
            (
                "https://h/jmap/session?access_token=t&x=1",
                "https://h/jmap/session?x=1",
            ),
            (
                "https://h/jmap/session?access_token=t",
                "https://h/jmap/session",
            ),
            (
                "https://h/jmap/session?Token=t&TOKEN=u",
                "https://h/jmap/session",
            ),
            (
                "https://h/jmap/session?%74oken=t&x=1",
                "https://h/jmap/session?x=1",
            ),
            (
                "https://h/jmap/session?token=&x=1",
                "https://h/jmap/session?x=1",
            ),
            ("https://h/jmap/session?token", "https://h/jmap/session"),
            (
                "https://h/jmap/session?x=1&token",
                "https://h/jmap/session?x=1",
            ),
            (
                "https://h/jmap/session?a=1&MyApiToken=t&b=a+b%20c&secret_x=1&c=2",
                "https://h/jmap/session?a=1&b=a+b%20c&c=2",
            ),
            (
                "https://h/jmap/session?password=p&sig=s&key=k&sid=1&session=2&pwd=3&auth=4",
                "https://h/jmap/session",
            ),
            // A fragment token is the same leak.
            (
                "https://h/jmap/session#access_token=x",
                "https://h/jmap/session",
            ),
            (
                "https://h/jmap/session?account=1#access_token=x",
                "https://h/jmap/session?account=1",
            ),
            // Only credentials on the root path: the well-known path, as
            // setup stores a bare host.
            ("https://h/?token=t", "https://h/.well-known/jmap"),
            // Not credentials: kept exactly.
            (
                "https://h/jmap/session?account=1",
                "https://h/jmap/session?account=1",
            ),
            (
                "https://h/jmap/session?format=json&a=%C3%A9&b=x+y",
                "https://h/jmap/session?format=json&a=%C3%A9&b=x+y",
            ),
            // A path is not a parameter.
            (
                "https://h/jmap/token/session",
                "https://h/jmap/token/session",
            ),
        ] {
            assert_eq!(cleaned(stored), want, "{stored}");
        }
    }

    /// #2577: the once-only clean-up of the saved text changes a URL only
    /// when a credential was dropped.
    #[test]
    fn the_saved_text_changes_only_when_a_credential_was_dropped() {
        assert_eq!(
            session_url_without_credentials("https://h/session?access_token=old"),
            Some("https://h/session".to_owned())
        );
        assert_eq!(
            session_url_without_credentials("https://h/session?x=1&token=t#f"),
            Some("https://h/session?x=1".to_owned())
        );
        for same in [
            "https://h/session",
            "https://h/session?account=1",
            "https://h/",
            "https://h/session#",
            "not a url",
            "",
        ] {
            assert_eq!(session_url_without_credentials(same), None, "{same}");
        }
    }

    proptest::proptest! {
        /// #2577: whatever mix of credential and other parameters a query
        /// holds, no credential-named one is left and the others stay in
        /// order.
        #[test]
        fn no_credential_parameter_survives(
            pairs in proptest::collection::vec(
                (
                    proptest::sample::select(&[
                        "token", "TOKEN", "Access_Token", "password", "x", "account",
                        "format", "apikey", "my_secret", "page", "%74oken",
                    ][..]),
                    proptest::sample::select(&["", "=", "=1", "=a%20b", "=a+b"][..]),
                ),
                0..8,
            )
        ) {
            let query: Vec<String> = pairs.iter().map(|(n, v)| format!("{n}{v}")).collect();
            let url = url::Url::parse(&format!("https://h/jmap/session?{}", query.join("&")))
                .expect("a URL");
            let clean = without_credential_params(&url);
            let want: Vec<&String> = pairs
                .iter()
                .zip(&query)
                .filter(|((n, _), _)| {
                    !["token", "TOKEN", "Access_Token", "password", "apikey", "my_secret", "%74oken"]
                        .contains(n)
                })
                .map(|(_, q)| q)
                .collect();
            let got: Vec<&str> = clean
                .query()
                .map_or(Vec::new(), |q| q.split('&').filter(|p| !p.is_empty()).collect());
            proptest::prop_assert_eq!(got, want);
        }
    }

    /// #1519 review: a session listing two thousand shared accounts, each
    /// with its capabilities, is under [`MAX_SESSION_BYTES`] and its tree
    /// budget, and parses; one whose tree could pass the budget is refused
    /// before it is parsed.
    #[test]
    fn a_session_with_two_thousand_shared_accounts_parses() {
        use serde_json::json;
        let account = |i: usize| {
            json!({
                "name": format!("shared-mailbox-{i}@example.org"),
                "isPersonal": false,
                "isReadOnly": false,
                "accountCapabilities": {
                    "urn:ietf:params:jmap:mail": {
                        "maxMailboxesPerEmail": null,
                        "maxMailboxDepth": 10,
                        "maxSizeMailboxName": 490,
                        "maxSizeAttachmentsPerEmail": 50_000_000,
                        "emailQuerySortOptions": ["receivedAt", "sentAt", "size", "from", "to", "subject", "hasKeyword", "allInThreadHaveKeyword", "someInThreadHaveKeyword"],
                        "mayCreateTopLevelMailbox": true,
                    },
                    "urn:ietf:params:jmap:submission": {"maxDelayedSend": 2_592_000, "submissionExtensions": {"FUTURERELEASE": ["2592000"], "SIZE": ["50000000"], "DSN": [], "REQUIRETLS": []}},
                    "urn:ietf:params:jmap:vacationresponse": {},
                    "urn:ietf:params:jmap:sieve": {"maxSizeScriptName": 512, "maxSizeScript": 1_048_576, "maxNumberScripts": 100, "maxNumberRedirects": 1, "sieveExtensions": ["body", "comparator-elbonia", "comparator-i;ascii-casemap", "comparator-i;ascii-numeric", "comparator-i;octet", "convert", "copy", "date", "duplicate", "editheader", "enclose", "encoded-character", "enotify", "envelope", "envelope-deliverby", "envelope-dsn", "environment", "ereject", "extlists", "extracttext", "fcc", "fileinto", "foreverypart", "ihave", "imap4flags", "imapsieve", "include", "index", "mailbox", "mailboxid", "mboxmetadata", "mime", "redirect-deliverby", "redirect-dsn", "regex", "reject", "relational", "replace", "servermetadata", "spamtest", "spamtestplus", "special-use", "subaddress", "vacation", "vacation-seconds", "variables", "virustest"], "notificationMethods": ["mailto"], "externalLists": null},
                    "urn:ietf:params:jmap:quota": {},
                    "urn:ietf:params:jmap:contacts": {"maxAddressBooksPerCard": null, "mayCreateAddressBook": false},
                    "urn:ietf:params:jmap:calendars": {"maxCalendarsPerEvent": null, "mayCreateCalendar": false, "maxParticipantsPerEvent": null, "minDateTime": "1970-01-01T00:00:00", "maxDateTime": "9999-12-31T23:59:59", "maxExpandedQueryDuration": "P52W1D"},
                },
            })
        };
        let accounts: serde_json::Map<String, Value> = (0..2000)
            .map(|i| (format!("a{i:08}"), account(i)))
            .collect();
        let body = serde_json::to_vec(&json!({
            "capabilities": {"urn:ietf:params:jmap:core": {}, "urn:ietf:params:jmap:mail": {}},
            "accounts": accounts,
            "apiUrl": "/jmap/api/",
            "downloadUrl": "/d/{accountId}/{blobId}",
            "uploadUrl": "/u/",
            "username": "admin@example.org",
            "primaryAccounts": {"urn:ietf:params:jmap:mail": "a00000000"},
            "state": "s1",
        }))
        .expect("json");
        assert!(body.len() > 2 * 1024 * 1024, "{} bytes", body.len());
        assert!(body.len() <= MAX_SESSION_BYTES, "{} bytes", body.len());
        let cost = crate::request::tree_cost(&body);
        assert!(
            cost <= crate::request::MAX_TREE_BYTES,
            "{cost} bytes of tree"
        );
        let base = url::Url::parse("https://mail.example.org/.well-known/jmap").expect("url");
        assert!(parse_session(&body, &base, &base).is_ok());

        let mut hostile = br#"{"accounts":["#.to_vec();
        while hostile.len() + 8 < MAX_SESSION_BYTES {
            hostile.extend_from_slice(br#"{"":0},"#);
        }
        hostile.extend_from_slice(b"0]}");
        assert_eq!(
            parse_session(&hostile, &base, &base).map(|_| ()),
            Err(JmapError::TooLarge)
        );
    }

    #[test]
    fn sessions_parse_and_are_checked() {
        let base = url::Url::parse("https://mail.example.org/.well-known/jmap").expect("url");
        let good =
            br#"{"capabilities":{"urn:ietf:params:jmap:core":{},"urn:ietf:params:jmap:mail":{}},
            "apiUrl":"/jmap/api/","downloadUrl":"https://mail.example.org/d/{accountId}/{blobId}",
            "uploadUrl":"/u/","username":"alice@example.org",
            "primaryAccounts":{"urn:ietf:params:jmap:mail":"A1"},"state":"s1"}"#;
        let s = parse_session(good, &base, &base).expect("session");
        assert_eq!(s.api_url.as_str(), "https://mail.example.org/jmap/api/");
        assert_eq!(s.mail_account_id, "A1");
        assert_eq!(s.username, "alice@example.org");

        let no_mail = br#"{"capabilities":{"urn:ietf:params:jmap:core":{}},"apiUrl":"/a"}"#;
        assert_eq!(
            parse_session(no_mail, &base, &base),
            Err(JmapError::NotJmap)
        );
        let http_api = br#"{"capabilities":{"urn:ietf:params:jmap:core":{},"urn:ietf:params:jmap:mail":{}},
            "apiUrl":"http://mail.example.org/api","primaryAccounts":{"urn:ietf:params:jmap:mail":"A1"}}"#;
        assert_eq!(
            parse_session(http_api, &base, &base),
            Err(JmapError::InvalidUrl)
        );
        assert_eq!(
            parse_session(b"not json", &base, &base),
            Err(JmapError::Malformed)
        );
    }

    /// #2567: a session whose `apiUrl`, download, upload or event-source
    /// URL carries a user name or password is refused, absolute or relative;
    /// the same session with clean URLs parses.
    #[test]
    fn a_session_url_with_userinfo_is_refused() {
        let base = url::Url::parse("https://mail.example.org/.well-known/jmap").expect("url");
        let body = |key: &str, value: &str| {
            let mut v: Value = serde_json::from_str(
                r#"{"capabilities":{"urn:ietf:params:jmap:core":{},"urn:ietf:params:jmap:mail":{}},
                "apiUrl":"/jmap/api/","downloadUrl":"/d/{accountId}/{blobId}/{name}?accept={type}",
                "uploadUrl":"/u/{accountId}/","eventSourceUrl":"/es?types={types}",
                "primaryAccounts":{"urn:ietf:params:jmap:mail":"A1"}}"#,
            )
            .expect("json");
            v[key] = Value::String(value.to_owned());
            serde_json::to_vec(&v).expect("bytes")
        };
        assert!(parse_session(&body("apiUrl", "/jmap/api/"), &base, &base).is_ok());
        for key in ["apiUrl", "downloadUrl", "uploadUrl", "eventSourceUrl"] {
            for bad in [
                "https://u:p@mail.example.org/x/{accountId}",
                "https://u@mail.example.org/x/",
                "https://:p@mail.example.org/x/",
                "https://%75:%70@mail.example.org/x/",
                "//u:p@mail.example.org/x/",
            ] {
                assert_eq!(
                    parse_session(&body(key, bad), &base, &base).map(|_| ()),
                    Err(JmapError::InvalidUrl),
                    "{key}: {bad}"
                );
            }
        }
        // An @ in the path is not userinfo.
        assert!(parse_session(&body("downloadUrl", "/d/@me/{blobId}"), &base, &base).is_ok());
    }

    /// #1191: on a shared hosting suffix another tenant's `apiUrl` is
    /// refused; the entered tenant's own is kept.
    #[test]
    fn the_api_stays_with_the_entered_tenant() {
        let body = |api: &str| {
            format!(
                r#"{{"capabilities":{{"urn:ietf:params:jmap:core":{{}},"urn:ietf:params:jmap:mail":{{}}}},
                "apiUrl":"{api}","primaryAccounts":{{"urn:ietf:params:jmap:mail":"A1"}}}}"#
            )
        };
        let entered = url::Url::parse("https://alice.pages.dev/.well-known/jmap").expect("url");
        assert_eq!(
            parse_session(
                body("https://mallory.pages.dev/jmap/").as_bytes(),
                &entered,
                &entered
            ),
            Err(JmapError::InvalidUrl)
        );
        assert!(parse_session(
            body("https://alice.pages.dev/jmap/").as_bytes(),
            &entered,
            &entered
        )
        .is_ok());
    }

    /// #1678, #1695: a PSL-only tenant's or a generic second level's
    /// sibling `apiUrl` is refused; the entered host's own subdomain is kept.
    #[test]
    fn the_api_stays_within_the_list_and_generic_second_levels() {
        let body = |api: &str| {
            format!(
                r#"{{"capabilities":{{"urn:ietf:params:jmap:core":{{}},"urn:ietf:params:jmap:mail":{{}}}},
                "apiUrl":"{api}","primaryAccounts":{{"urn:ietf:params:jmap:mail":"A1"}}}}"#
            )
        };
        for (entered, bad, own) in [
            (
                "https://alice.pythonanywhere.com/.well-known/jmap",
                "https://evil.pythonanywhere.com/jmap/",
                "https://jmap.alice.pythonanywhere.com/jmap/",
            ),
            (
                "https://alice.org.de/.well-known/jmap",
                "https://mallory.org.de/jmap/",
                "https://jmap.alice.org.de/jmap/",
            ),
        ] {
            let entered = url::Url::parse(entered).expect("url");
            assert_eq!(
                parse_session(body(bad).as_bytes(), &entered, &entered),
                Err(JmapError::InvalidUrl),
                "{bad}"
            );
            assert!(
                parse_session(body(own).as_bytes(), &entered, &entered).is_ok(),
                "{own}"
            );
        }
    }

    /// #1172, #1177: `apiUrl` must be a host the entered URL's credentials
    /// may go to, even when a redirect led to the session's own host.
    #[test]
    fn the_api_stays_with_the_entered_host() {
        let body = |api: &str| {
            format!(
                r#"{{"capabilities":{{"urn:ietf:params:jmap:core":{{}},"urn:ietf:params:jmap:mail":{{}}}},
                "apiUrl":"{api}","primaryAccounts":{{"urn:ietf:params:jmap:mail":"A1"}}}}"#
            )
        };
        let entered = url::Url::parse("https://example.org/.well-known/jmap").expect("url");
        let moved = url::Url::parse("https://jmap.other.example/session").expect("url");
        let s = parse_session(
            body("https://api.example.org/jmap/").as_bytes(),
            &moved,
            &entered,
        )
        .expect("a subdomain");
        assert_eq!(s.entered_url, entered);
        let sibling = url::Url::parse("https://jmap.example.org/.well-known/jmap").expect("url");
        assert!(parse_session(
            body("https://api.example.org/jmap/").as_bytes(),
            &sibling,
            &sibling
        )
        .is_ok());
        for bad in [
            "/jmap/api/",
            "https://jmap.other.example/api/",
            "https://example.org.other.example/api/",
        ] {
            assert_eq!(
                parse_session(body(bad).as_bytes(), &moved, &entered),
                Err(JmapError::InvalidUrl),
                "{bad}"
            );
        }
        // #1189: another port on the entered host is another origin.
        for bad in [
            "https://example.org:9999/jmap/api/",
            "https://api.example.org:8443/jmap/",
        ] {
            assert_eq!(
                parse_session(body(bad).as_bytes(), &entered, &entered),
                Err(JmapError::InvalidUrl),
                "{bad}"
            );
        }
        assert!(parse_session(
            body("https://example.org:443/jmap/api/").as_bytes(),
            &entered,
            &entered
        )
        .is_ok());
        let on_port = url::Url::parse("https://example.org:8443/.well-known/jmap").expect("url");
        assert!(parse_session(body("/jmap/api/").as_bytes(), &on_port, &on_port).is_ok());
        assert_eq!(
            parse_session(
                body("https://example.org/jmap/api/").as_bytes(),
                &on_port,
                &on_port
            ),
            Err(JmapError::InvalidUrl)
        );
        // Under a suffix we don't know, a sibling isn't trusted.
        let unknown = url::Url::parse("https://jmap.a.biz.pl/.well-known/jmap").expect("url");
        assert_eq!(
            parse_session(
                body("https://api.a.biz.pl/jmap/").as_bytes(),
                &unknown,
                &unknown
            ),
            Err(JmapError::InvalidUrl)
        );
    }
}
