//! Manual account setup against the testkit's fake IMAP and SMTP servers.
//! Never a real mailbox.
//!
//! These live here rather than next to the code because the testkit depends
//! on `mailcrane-core`; only an integration test sees one copy of
//! `SecretStore`. Nested in `account::setup` so that
//! `cargo test -p mailcrane-core account::setup` runs them too.

// Lets clippy's test allowances (clippy.toml) cover the helpers too.
#![cfg(test)]

mod account {
    mod setup {

        use std::time::Duration;

        use mailcrane_core::account::setup::*;
        use mailcrane_core::secrets::{Secret, SecretKey, SecretStore};
        use mailcrane_store::{AccountId, Store};
        use mailcrane_testkit::{FakeImap, FakeSmtp, Fault, MemorySecretStore};

        /// Only a hang guard: a busy machine (a Gradle build, disk or memory
        /// pressure) can stall the fake servers for seconds, and a short limit
        /// would fail the test for that alone (#409, as in #362).
        const HANG_GUARD: Duration = Duration::from_secs(60);

        const USER: &str = "alice@example.org";
        const PASSWORD: &str = "s3cret-value";

        fn good_config() -> ManualAccountConfig {
            ManualAccountConfig {
                email: "alice@example.org".into(),
                display_name: "Alice Example".into(),
                imap: ServerConfig {
                    host: "imap.example.org".into(),
                    port: 993,
                    security: Security::Tls,
                },
                smtp: ServerConfig {
                    host: "smtp.example.org".into(),
                    port: 465,
                    security: Security::Tls,
                },
                username: USER.into(),
            }
        }

        fn err(field: Field, problem: FieldProblem) -> FieldError {
            FieldError { field, problem }
        }

        fn stored(security: Security) -> mailcrane_store::Security {
            match security {
                Security::Tls => mailcrane_store::Security::Tls,
                Security::StartTls => mailcrane_store::Security::Starttls,
            }
        }

        struct Servers {
            imap: FakeImap,
            smtp: FakeSmtp,
        }

        async fn servers(imap_faults: &[Fault], smtp_faults: &[Fault]) -> Servers {
            let mut imap = FakeImap::builder().user(USER, PASSWORD);
            for fault in imap_faults {
                imap = imap.fault(fault.clone());
            }
            let mut smtp = FakeSmtp::builder();
            for fault in smtp_faults {
                smtp = smtp.fault(fault.clone());
            }
            Servers {
                imap: imap.start().await.expect("fake imap"),
                smtp: smtp.start().await.expect("fake smtp"),
            }
        }

        /// The fake IMAP server's port for `security`: implicit TLS and
        /// STARTTLS are separate ports, as on a real server.
        fn imap_port(servers: &Servers, security: Security) -> u16 {
            match security {
                Security::Tls => servers.imap.addr().port(),
                Security::StartTls => servers.imap.starttls_addr().port(),
            }
        }

        fn smtp_port(servers: &Servers, security: Security) -> u16 {
            match security {
                Security::Tls => servers.smtp.addr().port(),
                Security::StartTls => servers.smtp.starttls_addr().port(),
            }
        }

        fn config_for(servers: &Servers, imap: Security, smtp: Security) -> ManualAccountConfig {
            let mut config = good_config();
            config.imap = ServerConfig {
                host: "localhost".into(),
                port: u32::from(imap_port(servers, imap)),
                security: imap,
            };
            config.smtp = ServerConfig {
                host: "localhost".into(),
                port: u32::from(smtp_port(servers, smtp)),
                security: smtp,
            };
            config
        }

        fn options_for(servers: &Servers) -> SetupOptions {
            SetupOptions {
                timeout: HANG_GUARD,
                extra_root_certs: vec![
                    servers.imap.root_cert_der().to_vec(),
                    servers.smtp.root_cert_der().to_vec(),
                ],
            }
        }

        fn pw(value: &str) -> Secret {
            Secret::from_string(value.to_owned())
        }

        async fn add(
            store: &Store,
            secrets: &MemorySecretStore,
            config: &ManualAccountConfig,
            password: &str,
            options: &SetupOptions,
        ) -> Result<AccountId, AddAccountError> {
            // Any hang is a failure: setup's own timeout must fire first.
            tokio::time::timeout(
                2 * HANG_GUARD,
                add_account_manual_with(store, secrets, config, pw(password), options),
            )
            .await
            .expect("setup must not hang")
        }

        fn assert_nothing_saved(store: &Store, secrets: &MemorySecretStore) {
            assert!(store.list_accounts().expect("list").is_empty());
            assert!(secrets.keys().is_empty());
        }

        #[tokio::test]
        async fn correct_settings_save_account_and_password_goes_to_secret_store() {
            for (imap_sec, smtp_sec) in [
                (Security::Tls, Security::Tls),
                (Security::StartTls, Security::StartTls),
                (Security::Tls, Security::StartTls),
            ] {
                let servers = servers(&[], &[]).await;
                let store = Store::open_in_memory().expect("store");
                let secrets = MemorySecretStore::new();
                let config = config_for(&servers, imap_sec, smtp_sec);
                let id = add(&store, &secrets, &config, PASSWORD, &options_for(&servers))
                    .await
                    .expect("account added");

                let account = store.get_account(id).expect("get").expect("saved");
                assert_eq!(account.details.email, "alice@example.org");
                assert_eq!(account.details.username, USER);
                assert_eq!(account.details.imap_port, imap_port(&servers, imap_sec));
                assert_eq!(account.details.imap_security, stored(imap_sec));
                assert_eq!(account.details.smtp_security, stored(smtp_sec));

                // The password is in the secret store under the account's key...
                let key = SecretKey::account_password(id.0);
                assert_eq!(secrets.keys(), vec![key.as_str().to_owned()]);
                let stored = secrets.get(&key).expect("get").expect("present");
                assert_eq!(stored.expose(), PASSWORD.as_bytes());
                // ...and nowhere in the account row.
                assert!(!format!("{account:?}").contains(PASSWORD));
            }
        }

        #[tokio::test]
        async fn the_same_account_cannot_be_added_twice() {
            // #346: added once, then again with the same details.
            let servers = servers(&[], &[]).await;
            let store = Store::open_in_memory().expect("store");
            let secrets = MemorySecretStore::new();
            let config = config_for(&servers, Security::Tls, Security::Tls);
            let options = options_for(&servers);
            let first = add(&store, &secrets, &config, PASSWORD, &options)
                .await
                .expect("first add");
            let connections = servers.imap.connections_accepted();
            assert_eq!(
                add(&store, &secrets, &config, PASSWORD, &options).await,
                Err(AddAccountError::AlreadyAdded)
            );
            // Refused before any server was contacted, and nothing more saved.
            assert_eq!(servers.imap.connections_accepted(), connections);
            assert_eq!(store.list_accounts().expect("list").len(), 1);
            assert_eq!(
                secrets.keys(),
                vec![SecretKey::account_password(first.0).as_str().to_owned()]
            );
        }

        #[test]
        fn duplicates_match_the_server_and_the_username_or_address_ignoring_case() {
            let store = Store::open_in_memory().expect("store");
            let secrets = MemorySecretStore::new();
            let mut config = good_config();
            save_account(&store, &secrets, &config, &pw(PASSWORD)).expect("saved");

            // Same mailbox, typed differently.
            config.imap.host = "IMAP.Example.org.".into();
            config.username = "Alice@Example.ORG".into();
            assert_eq!(
                save_account(&store, &secrets, &config, &pw(PASSWORD)),
                Err(AddAccountError::AlreadyAdded)
            );
            // The same address with another username on that server.
            config.username = "alice".into();
            assert_eq!(
                save_account(&store, &secrets, &config, &pw(PASSWORD)),
                Err(AddAccountError::AlreadyAdded)
            );
            // Another mailbox on the same server is fine.
            let mut other = good_config();
            other.email = "bob@example.org".into();
            other.username = "bob@example.org".into();
            save_account(&store, &secrets, &other, &pw(PASSWORD)).expect("another user");
            // So is the same address on another server.
            let mut elsewhere = good_config();
            elsewhere.imap.host = "imap.example.net".into();
            save_account(&store, &secrets, &elsewhere, &pw(PASSWORD)).expect("another server");
            assert_eq!(store.list_accounts().expect("list").len(), 3);
        }

        #[test]
        fn a_local_only_account_is_not_a_duplicate() {
            // The debug fixtures account (#289) uses whatever address it likes.
            let store = Store::open_in_memory().expect("store");
            let secrets = MemorySecretStore::new();
            let config = good_config();
            store
                .insert_local_account(&mailcrane_store::NewAccount {
                    display_name: String::new(),
                    email: config.email.clone(),
                    imap_host: config.imap.host.clone(),
                    imap_port: 993,
                    imap_security: mailcrane_store::Security::Tls,
                    smtp_host: config.smtp.host.clone(),
                    smtp_port: 465,
                    smtp_security: mailcrane_store::Security::Tls,
                    username: config.username.clone(),
                })
                .expect("local");
            save_account(&store, &secrets, &config, &pw(PASSWORD)).expect("not a duplicate");
        }

        #[test]
        fn the_same_jmap_account_cannot_be_added_twice() {
            use mailcrane_core::account::jmap::{
                save_jmap_account, CheckedJmap, JmapAccountConfig,
            };
            let checked = |url: &str| CheckedJmap {
                session_url: url.into(),
                signs_in_with_token: false,
            };
            let store = Store::open_in_memory().expect("store");
            let secrets = MemorySecretStore::new();
            let config = JmapAccountConfig {
                email: "alice@example.org".into(),
                display_name: String::new(),
                server: "example.org".into(),
                username: "alice@example.org".into(),
            };
            let url = checked("https://jmap.example.org/session");
            save_jmap_account(&store, &secrets, &config, &url, &pw(PASSWORD)).expect("first");
            assert_eq!(
                save_jmap_account(
                    &store,
                    &secrets,
                    &config,
                    &checked("HTTPS://jmap.example.org/session"),
                    &pw(PASSWORD)
                ),
                Err(AddAccountError::AlreadyAdded)
            );
            // An IMAP account with that address isn't the same mailbox.
            save_account(&store, &secrets, &good_config(), &pw(PASSWORD)).expect("imap");
        }

        #[tokio::test]
        async fn wrong_password_is_auth_failed_and_nothing_saved() {
            let servers = servers(&[], &[]).await;
            let store = Store::open_in_memory().expect("store");
            let secrets = MemorySecretStore::new();
            let config = config_for(&servers, Security::Tls, Security::Tls);
            let got = add(&store, &secrets, &config, "wrong", &options_for(&servers)).await;
            assert_eq!(
                got,
                Err(AddAccountError::AuthFailed {
                    server: Protocol::Imap
                })
            );
            assert_nothing_saved(&store, &secrets);
        }

        #[tokio::test]
        async fn smtp_login_refused_is_auth_failed_and_nothing_saved() {
            let servers = servers(&[], &[Fault::RejectLogin]).await;
            let store = Store::open_in_memory().expect("store");
            let secrets = MemorySecretStore::new();
            let config = config_for(&servers, Security::Tls, Security::StartTls);
            let got = add(&store, &secrets, &config, PASSWORD, &options_for(&servers)).await;
            assert_eq!(
                got,
                Err(AddAccountError::AuthFailed {
                    server: Protocol::Smtp
                })
            );
            assert_nothing_saved(&store, &secrets);
        }

        /// Records every field and message of every tracing event, to prove
        /// a server's alert never reaches a log line (#885). Hand-written:
        /// no new dependency.
        #[derive(Default, Clone)]
        struct LogCapture(std::sync::Arc<std::sync::Mutex<String>>);

        struct Fields<'a>(&'a mut String);

        impl tracing::field::Visit for Fields<'_> {
            fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
                self.0.push_str(&format!("{}={:?} ", field.name(), value));
            }
        }

        impl tracing::Subscriber for LogCapture {
            fn enabled(&self, _: &tracing::Metadata<'_>) -> bool {
                true
            }
            fn new_span(&self, span: &tracing::span::Attributes<'_>) -> tracing::span::Id {
                if let Ok(mut log) = self.0.lock() {
                    span.record(&mut Fields(&mut log));
                }
                tracing::span::Id::from_u64(1)
            }
            fn record(&self, _: &tracing::span::Id, values: &tracing::span::Record<'_>) {
                if let Ok(mut log) = self.0.lock() {
                    values.record(&mut Fields(&mut log));
                }
            }
            fn record_follows_from(&self, _: &tracing::span::Id, _: &tracing::span::Id) {}
            fn event(&self, event: &tracing::Event<'_>) {
                if let Ok(mut log) = self.0.lock() {
                    event.record(&mut Fields(&mut log));
                    log.push('\n');
                }
            }
            fn enter(&self, _: &tracing::span::Id) {}
            fn exit(&self, _: &tracing::span::Id) {}
        }

        /// The capture, installed as this test binary's global subscriber on first use.
        fn global_capture() -> LogCapture {
            static CAPTURE: std::sync::OnceLock<LogCapture> = std::sync::OnceLock::new();
            CAPTURE
                .get_or_init(|| {
                    let capture = LogCapture::default();
                    tracing::subscriber::set_global_default(capture.clone())
                        .expect("no other global subscriber in this test binary");
                    capture
                })
                .clone()
        }

        const ALERT: &str = "Application-specific password required";

        #[tokio::test]
        async fn an_imap_alert_comes_beside_the_refusal_and_never_reaches_a_log() {
            // #885: Gmail's `NO [ALERT] …` has no RFC 5530 code, so the outcome stays the
            // generic credentials failure; the server's words come beside it, cleaned.
            // The binary's global subscriber, installed once: a per-thread one misses
            // events when tests run on parallel threads (seen on Windows CI).
            let capture = global_capture();
            let servers = servers(&[Fault::RejectLoginWithAlert(ALERT.into())], &[]).await;
            let config = config_for(&servers, Security::Tls, Security::StartTls);
            let refusal = check_account_reporting(&config, &pw(PASSWORD), &options_for(&servers))
                .await
                .expect_err("refused");
            assert_eq!(
                refusal.error,
                AddAccountError::AuthFailed {
                    server: Protocol::Imap
                }
            );
            assert_eq!(refusal.server_message.as_deref(), Some(ALERT));
            // Debug never shows it either.
            assert!(!format!("{refusal:?}").contains("Application-specific"));
            let log = capture.0.lock().expect("log").clone();
            assert!(!log.is_empty(), "the capture saw the setup's events");
            assert!(!log.contains("Application-specific"), "{log}");
        }

        #[tokio::test]
        async fn a_refusal_without_an_alert_has_no_server_message() {
            let servers = servers(&[Fault::RejectLogin], &[]).await;
            let config = config_for(&servers, Security::Tls, Security::StartTls);
            let refusal = check_account_reporting(&config, &pw(PASSWORD), &options_for(&servers))
                .await
                .expect_err("refused");
            assert_eq!(refusal.server_message, None);
        }

        #[tokio::test]
        async fn smtp_asking_for_an_app_password_says_so_and_nothing_saved() {
            // #814: SMTP 534 (RFC 4954 §6) names app passwords at setup, not "wrong password".
            let servers = servers(&[], &[Fault::RejectLoginWith("534".into())]).await;
            let store = Store::open_in_memory().expect("store");
            let secrets = MemorySecretStore::new();
            let config = config_for(&servers, Security::Tls, Security::StartTls);
            let got = add(&store, &secrets, &config, PASSWORD, &options_for(&servers)).await;
            assert_eq!(
                got,
                Err(AddAccountError::AppPasswordRequired {
                    server: Protocol::Smtp
                })
            );
            assert_nothing_saved(&store, &secrets);
        }

        #[tokio::test]
        async fn wrong_port_is_cannot_connect_and_nothing_saved() {
            // IMAP pointed at the SMTP server's port: something answers, but not IMAP.
            let servers = servers(&[], &[]).await;
            let store = Store::open_in_memory().expect("store");
            let secrets = MemorySecretStore::new();
            let mut config = config_for(&servers, Security::Tls, Security::Tls);
            config.imap.port = u32::from(servers.smtp.addr().port());
            let got = add(&store, &secrets, &config, PASSWORD, &options_for(&servers)).await;
            assert_eq!(
                got,
                Err(AddAccountError::CannotConnect {
                    server: Protocol::Imap
                })
            );
            assert_nothing_saved(&store, &secrets);
        }

        #[tokio::test]
        async fn unreachable_host_is_cannot_connect_and_nothing_saved() {
            let servers = servers(&[], &[]).await;
            // A port nothing listens on, held for the whole test so no
            // parallel test's server can take it (#2546).
            let closed_port = mailcrane_testkit::ClosedPort::new().expect("free port");
            let closed = closed_port.port();
            let store = Store::open_in_memory().expect("store");
            let secrets = MemorySecretStore::new();
            let mut config = config_for(&servers, Security::Tls, Security::Tls);
            config.smtp.host = "127.0.0.1".into();
            config.smtp.port = u32::from(closed);
            let got = add(&store, &secrets, &config, PASSWORD, &options_for(&servers)).await;
            assert_eq!(
                got,
                Err(AddAccountError::CannotConnect {
                    server: Protocol::Smtp
                })
            );
            assert_nothing_saved(&store, &secrets);
        }

        #[tokio::test]
        async fn untrusted_certificate_is_tls_failure_and_nothing_saved() {
            let servers = servers(&[], &[]).await;
            for security in [Security::Tls, Security::StartTls] {
                let store = Store::open_in_memory().expect("store");
                let secrets = MemorySecretStore::new();
                let config = config_for(&servers, security, security);
                let mut options = options_for(&servers);
                options.extra_root_certs.clear();
                let got = add(&store, &secrets, &config, PASSWORD, &options).await;
                assert_eq!(
                    got,
                    Err(AddAccountError::TlsFailure {
                        server: Protocol::Imap
                    }),
                    "{security:?}"
                );
                assert_nothing_saved(&store, &secrets);
            }
        }

        #[tokio::test]
        async fn missing_starttls_is_reported_and_nothing_saved() {
            for (imap_faults, smtp_faults, server) in [
                (&[Fault::NoStartTls][..], &[][..], Protocol::Imap),
                (&[][..], &[Fault::NoStartTls][..], Protocol::Smtp),
            ] {
                let servers = servers(imap_faults, smtp_faults).await;
                let store = Store::open_in_memory().expect("store");
                let secrets = MemorySecretStore::new();
                let config = config_for(&servers, Security::StartTls, Security::StartTls);
                let got = add(&store, &secrets, &config, PASSWORD, &options_for(&servers)).await;
                assert_eq!(got, Err(AddAccountError::StartTlsNotOffered { server }));
                assert_nothing_saved(&store, &secrets);
            }
        }

        #[tokio::test]
        async fn slow_server_times_out_and_nothing_saved() {
            for (imap_faults, smtp_faults, server) in [
                (
                    &[Fault::Delay(Duration::from_secs(20))][..],
                    &[][..],
                    Protocol::Imap,
                ),
                (
                    &[][..],
                    &[Fault::Delay(Duration::from_secs(20))][..],
                    Protocol::Smtp,
                ),
            ] {
                let servers = servers(imap_faults, smtp_faults).await;
                let store = Store::open_in_memory().expect("store");
                let secrets = MemorySecretStore::new();
                let config = config_for(&servers, Security::Tls, Security::Tls);
                let mut options = options_for(&servers);
                // Long enough for the healthy server to answer (Windows spends ~2 s
                // trying ::1 for "localhost" first), well short of the delay.
                options.timeout = Duration::from_secs(4);
                let started = std::time::Instant::now();
                let got = add(&store, &secrets, &config, PASSWORD, &options).await;
                assert_eq!(got, Err(AddAccountError::Timeout { server }));
                // Ended by our own limit, not by the slow server's answer at 20 s (#673:
                // no tighter bound, which a loaded runner can miss).
                assert!(started.elapsed() < Duration::from_secs(20));
                assert_nothing_saved(&store, &secrets);
            }
        }

        #[tokio::test]
        async fn invalid_input_never_contacts_a_server() {
            let servers = servers(&[], &[]).await;
            let store = Store::open_in_memory().expect("store");
            let secrets = MemorySecretStore::new();
            let mut config = config_for(&servers, Security::Tls, Security::Tls);
            config.email = "not-an-email".into();
            let got = add(&store, &secrets, &config, "", &options_for(&servers)).await;
            assert_eq!(
                got,
                Err(AddAccountError::Invalid(vec![
                    err(Field::Email, FieldProblem::MalformedEmail),
                    err(Field::Password, FieldProblem::Empty),
                ]))
            );
            assert!(servers.imap.received_commands().await.is_empty());
            assert!(servers.smtp.sent().await.is_empty());
            assert_nothing_saved(&store, &secrets);
        }

        #[tokio::test]
        async fn password_with_line_break_is_rejected_before_sending() {
            let servers = servers(&[], &[]).await;
            let store = Store::open_in_memory().expect("store");
            let secrets = MemorySecretStore::new();
            let config = config_for(&servers, Security::Tls, Security::Tls);
            let got = add(
                &store,
                &secrets,
                &config,
                "pw\r\nA1 LOGOUT",
                &options_for(&servers),
            )
            .await;
            assert_eq!(
                got,
                Err(AddAccountError::Invalid(vec![err(
                    Field::Password,
                    FieldProblem::InvalidCharacters
                )]))
            );
            assert!(servers.imap.received_commands().await.is_empty());
            assert_nothing_saved(&store, &secrets);
        }

        #[tokio::test]
        async fn secret_store_failure_removes_the_account_row() {
            let servers = servers(&[], &[]).await;
            let store = Store::open_in_memory().expect("store");
            let secrets = MemorySecretStore::new();
            secrets.fail_with(Some(mailcrane_core::secrets::SecretError::Unavailable));
            let config = config_for(&servers, Security::Tls, Security::Tls);
            let got = add(&store, &secrets, &config, PASSWORD, &options_for(&servers)).await;
            assert_eq!(got, Err(AddAccountError::SaveFailed));
            secrets.fail_with(None);
            assert_nothing_saved(&store, &secrets);
        }
    }
}
