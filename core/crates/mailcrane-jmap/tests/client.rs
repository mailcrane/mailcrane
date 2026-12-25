//! The JMAP client (M3-04 part 1) against the testkit's fake server.

// Lets clippy's test allowances (clippy.toml) cover the helpers too.
#![cfg(test)]

use mailcrane_jmap::{
    call, discover, get_mailboxes, Auth, ClientConfig, JmapError, MailboxRole, MethodCall,
    MAX_CALL_RESPONSE_BYTES, MAX_MAILBOX_RESPONSE_BYTES,
};
use mailcrane_testkit::FakeJmap;
use serde_json::json;
use std::time::Duration;

/// Each request's limit (connect to last byte). Only a hang guard: a busy
/// machine can stall a request against the fake for seconds, and the same
/// 5 s limit is the likely cause of the actions tests' failures (#362).
const HANG_GUARD: Duration = Duration::from_secs(60);

fn config(server: &FakeJmap) -> ClientConfig {
    ClientConfig {
        timeout: HANG_GUARD,
        extra_roots: vec![server.root_cert_der().to_vec()],
    }
}

fn alice() -> Auth {
    Auth::Basic {
        username: "alice@example.org".into(),
        password: "app-password".into(),
    }
}

#[tokio::test]
async fn discovery_follows_the_well_known_redirect_and_lists_mailboxes() {
    let server = FakeJmap::builder()
        .user("alice@example.org", "app-password")
        .redirect_session()
        .mailbox("i", "Inbox", Some("inbox"), None)
        .mailbox("p", "Projects", None, Some("i"))
        .mailbox("t", "Bin", Some("trash"), None)
        .start()
        .await
        .expect("server");
    let cfg = config(&server);
    let input = format!("{}/.well-known/jmap", server.base_url());
    let session = discover(&input, &alice(), &cfg).await.expect("session");
    assert_eq!(session.mail_account_id, "A1");
    assert_eq!(session.username, "alice@example.org");
    assert_eq!(
        session.api_url.as_str(),
        format!("{}/api", server.base_url())
    );
    let paths: Vec<String> = server
        .requests()
        .await
        .into_iter()
        .map(|r| r.path)
        .collect();
    assert_eq!(paths, ["/.well-known/jmap", "/jmap/session"]);

    let (state, mailboxes) = get_mailboxes(&session, &alice(), &cfg)
        .await
        .expect("mailboxes");
    assert_eq!(state, "mb-state-1");
    let roles: Vec<(String, Option<MailboxRole>)> =
        mailboxes.iter().map(|m| (m.name.clone(), m.role)).collect();
    assert_eq!(
        roles,
        [
            ("Inbox".into(), Some(MailboxRole::Inbox)),
            ("Projects".into(), None),
            ("Bin".into(), Some(MailboxRole::Trash)),
        ]
    );
    assert_eq!(mailboxes[1].parent_id.as_deref(), Some("i"));
}

#[tokio::test]
async fn wrong_credentials_are_unauthorized() {
    let server = FakeJmap::builder()
        .user("alice@example.org", "app-password")
        .start()
        .await
        .expect("server");
    let wrong = Auth::Basic {
        username: "alice@example.org".into(),
        password: "nope".into(),
    };
    let err = discover(&server.base_url(), &wrong, &config(&server))
        .await
        .expect_err("refused");
    assert_eq!(err, JmapError::Unauthorized);
}

#[tokio::test]
async fn an_untrusted_certificate_is_refused() {
    let server = FakeJmap::builder().start().await.expect("server");
    let err = discover(&server.base_url(), &alice(), &ClientConfig::default())
        .await
        .expect_err("untrusted");
    assert_eq!(err, JmapError::Tls);
    assert!(server.requests().await.is_empty(), "nothing sent");
}

#[tokio::test]
async fn method_errors_come_back_per_call() {
    let server = FakeJmap::builder().start().await.expect("server");
    let cfg = config(&server);
    let session = discover(&server.base_url(), &Auth::Bearer("t".into()), &cfg)
        .await
        .expect("session");
    let responses = call(
        &session,
        &Auth::Bearer("t".into()),
        &cfg,
        &[
            MethodCall {
                name: "Mailbox/get".into(),
                args: json!({"accountId": "A1"}),
                id: "a".into(),
            },
            MethodCall {
                name: "Thing/explode".into(),
                args: json!({}),
                id: "b".into(),
            },
        ],
    )
    .await
    .expect("call");
    assert_eq!(responses.len(), 2);
    assert_eq!(responses[0].id, "a");
    assert_eq!(
        responses[1].clone().into_result(),
        Err(JmapError::Method("unknownMethod".into()))
    );
}

#[tokio::test]
async fn http_urls_are_refused() {
    let err = discover("http://localhost:1/", &alice(), &ClientConfig::default())
        .await
        .expect_err("http");
    assert_eq!(err, JmapError::InvalidUrl);
}

/// #1177: `localhost` redirects discovery to `127.0.0.1`, another
/// organisation, whose session (served without credentials, as a hostile
/// server would) names an `apiUrl` there too. The credentials never go to
/// `127.0.0.1`, no method call is made, and discovery fails.
#[tokio::test]
async fn a_cross_organisation_redirect_never_gets_the_credentials() {
    let server = FakeJmap::builder()
        .user("alice@example.org", "app-password")
        .redirect_session_to_host("127.0.0.1")
        .session_host("127.0.0.1")
        .open_session()
        .start()
        .await
        .expect("server");
    let err = discover(&server.base_url(), &alice(), &config(&server))
        .await
        .expect_err("apiUrl on another organisation");
    assert_eq!(err, JmapError::InvalidUrl);
    let requests = server.requests().await;
    let elsewhere: Vec<_> = requests
        .iter()
        .filter(|r| r.host.starts_with("127.0.0.1"))
        .collect();
    assert!(
        !elsewhere.is_empty(),
        "the redirect was followed: {requests:?}"
    );
    assert!(
        elsewhere.iter().all(|r| !r.authorized),
        "credentials went to 127.0.0.1: {requests:?}"
    );
    assert!(requests.iter().all(|r| r.path != "/api"), "{requests:?}");
}

/// #1172 self-review: a session served without credentials by another
/// organisation is refused even when its `apiUrl` points back at the
/// entered host, since that hop could write any account id or template.
#[tokio::test]
async fn an_unauthenticated_session_from_elsewhere_is_refused() {
    let server = FakeJmap::builder()
        .user("alice@example.org", "app-password")
        .redirect_session_to_host("127.0.0.1")
        .open_session()
        .start()
        .await
        .expect("server");
    let err = discover(&server.base_url(), &alice(), &config(&server))
        .await
        .expect_err("session written by another organisation");
    assert_eq!(err, JmapError::InvalidUrl);
    let requests = server.requests().await;
    assert!(requests.iter().all(|r| r.path != "/api"), "{requests:?}");
}

/// #1177: the same redirect to a session that asks for credentials gets
/// none, and discovery fails with `InvalidUrl`, not as a wrong password.
#[tokio::test]
async fn a_cross_organisation_session_asking_for_credentials_gets_none() {
    let server = FakeJmap::builder()
        .user("alice@example.org", "app-password")
        .redirect_session_to_host("127.0.0.1")
        .session_host("127.0.0.1")
        .start()
        .await
        .expect("server");
    let err = discover(&server.base_url(), &alice(), &config(&server))
        .await
        .expect_err("no credentials for 127.0.0.1");
    assert_eq!(err, JmapError::InvalidUrl);
    let requests = server.requests().await;
    assert!(
        requests
            .iter()
            .filter(|r| r.host.starts_with("127.0.0.1"))
            .all(|r| !r.authorized),
        "{requests:?}"
    );
}

/// #1189: the entered server redirects discovery to the same host on
/// another port, where another tenant or service may listen. That hop gets
/// no `Authorization` header, and discovery fails with `InvalidUrl` (the
/// server's address is the problem), not `Unauthorized`.
#[tokio::test]
async fn a_redirect_to_another_port_never_gets_the_credentials() {
    let other = FakeJmap::builder()
        .user("alice@example.org", "app-password")
        .start()
        .await
        .expect("other server");
    let server = FakeJmap::builder()
        .user("alice@example.org", "app-password")
        .redirect_session_to_host(&format!("localhost:{}", other.addr().port()))
        .start()
        .await
        .expect("server");
    let cfg = ClientConfig {
        timeout: HANG_GUARD,
        extra_roots: vec![
            server.root_cert_der().to_vec(),
            other.root_cert_der().to_vec(),
        ],
    };
    let err = discover(&server.base_url(), &alice(), &cfg)
        .await
        .expect_err("another port");
    assert_eq!(err, JmapError::InvalidUrl);
    let entered = server.requests().await;
    assert!(
        entered.iter().all(|r| r.path == "/.well-known/jmap"),
        "{entered:?}"
    );
    let elsewhere = other.requests().await;
    assert!(
        !elsewhere.is_empty(),
        "the redirect was followed: {elsewhere:?}"
    );
    assert!(
        elsewhere.iter().all(|r| !r.authorized),
        "credentials went to another port: {elsewhere:?}"
    );
}

/// #2567: a redirect whose `Location` carries a user name and password is
/// refused before it is followed, so no later URL (a relative `apiUrl` or
/// template resolved against that hop) can keep the userinfo.
#[tokio::test]
async fn a_redirect_with_a_user_name_or_password_is_refused() {
    let other = FakeJmap::builder()
        .user("alice@example.org", "app-password")
        .start()
        .await
        .expect("other server");
    let server = FakeJmap::builder()
        .user("alice@example.org", "app-password")
        .redirect_session_to_url(&format!(
            "https://x:y@localhost:{}/jmap/session",
            other.addr().port()
        ))
        .start()
        .await
        .expect("server");
    let cfg = ClientConfig {
        timeout: HANG_GUARD,
        extra_roots: vec![
            server.root_cert_der().to_vec(),
            other.root_cert_der().to_vec(),
        ],
    };
    let err = discover(&server.base_url(), &alice(), &cfg)
        .await
        .expect_err("userinfo in the redirect");
    assert_eq!(err, JmapError::InvalidUrl);
    let entered = server.requests().await;
    assert!(
        entered.iter().all(|r| r.path == "/.well-known/jmap"),
        "{entered:?}"
    );
    let elsewhere = other.requests().await;
    assert!(
        elsewhere.is_empty(),
        "the redirect was followed: {elsewhere:?}"
    );
}

/// #1189: an absolute redirect to the entered host and port keeps the
/// credentials on every hop, as before.
#[tokio::test]
async fn a_redirect_on_the_entered_port_keeps_the_credentials() {
    let server = FakeJmap::builder()
        .user("alice@example.org", "app-password")
        .redirect_session_to_host("localhost")
        .start()
        .await
        .expect("server");
    let session = discover(&server.base_url(), &alice(), &config(&server))
        .await
        .expect("session");
    assert_eq!(
        session.api_url.as_str(),
        format!("{}/api", server.base_url())
    );
    let requests = server.requests().await;
    assert!(requests.iter().all(|r| r.authorized), "{requests:?}");
}

/// An account of 10,000 folders (the most read) whose names take `chars`
/// characters of three bytes each, and the size of its `Mailbox/get` list.
async fn many_folders(chars: usize) -> (FakeJmap, usize) {
    let mut builder = FakeJmap::builder();
    let mut rows = Vec::new();
    for n in 0..10_000 {
        let id = format!("mb-{n:05}");
        let name = format!("{n:05} {}", "\u{65E5}".repeat(chars));
        rows.push(
            json!({"id": id, "name": name, "role": null, "parentId": null,
            "totalEmails": 0, "unreadEmails": 0, "sortOrder": 0}),
        );
        builder = builder.mailbox(&id, &name, None, None);
    }
    let size = serde_json::to_vec(&rows).expect("json").len();
    (builder.start().await.expect("server"), size)
}

/// #2455: the folder list has its own cap (`MAX_MAILBOX_RESPONSE_BYTES`,
/// 8 MiB), since it can't be split into calls: 10,000 folders with long
/// names, about 6 MiB, all come in where the 4 MiB call cap refused them;
/// the same folders with longer names, over 8 MiB, are still `TooLarge`.
#[tokio::test]
async fn a_folder_list_over_the_call_cap_is_read_up_to_its_own_cap() {
    let (server, size) = many_folders(180).await;
    assert!(
        size > MAX_CALL_RESPONSE_BYTES + MAX_CALL_RESPONSE_BYTES / 2
            && size < MAX_MAILBOX_RESPONSE_BYTES,
        "{size}"
    );
    let cfg = config(&server);
    let session = discover(&server.base_url(), &alice(), &cfg)
        .await
        .expect("session");
    let (_, mailboxes) = get_mailboxes(&session, &alice(), &cfg)
        .await
        .expect("mailboxes");
    assert_eq!(mailboxes.len(), 10_000);
    assert_eq!(mailboxes[9_999].id, "mb-09999");
    assert!(mailboxes[9_999].name.starts_with("09999 \u{65E5}"));

    let (server, size) = many_folders(290).await;
    assert!(size > MAX_MAILBOX_RESPONSE_BYTES, "{size}");
    let cfg = config(&server);
    let session = discover(&server.base_url(), &alice(), &cfg)
        .await
        .expect("session");
    assert_eq!(
        get_mailboxes(&session, &alice(), &cfg).await.map(|_| ()),
        Err(JmapError::TooLarge)
    );
}
