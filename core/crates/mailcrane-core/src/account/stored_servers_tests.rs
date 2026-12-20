//! Moving a password account to new servers (#1460), against the testkit's
//! fake IMAP and SMTP servers. Never a real mailbox.

use super::*;
use crate::account::setup::{
    AddAccountError, Field, FieldError, FieldProblem, Protocol, Security as SetupSecurity,
    ServerConfig, SetupOptions,
};
use crate::secrets::{Secret as StoredSecret, SecretError, SecretKey};
use mailcrane_store::{NewAccount, NewFolder, OpKind, OpMessage, Security, SignInScope};
use mailcrane_testkit::{FakeImap, FakeSmtp, Fault};
use std::sync::Mutex;

const USER: &str = "alice@example.org";
const PASSWORD: &str = "s3cret-value";
const OLD_HOST: &str = "imap.old.example";
const OLD_SMTP: &str = "smtp.old.example";

/// Only a hang guard: a busy machine can stall the fake servers (#409).
const HANG_GUARD: std::time::Duration = std::time::Duration::from_secs(60);

type R = Result<(), Box<dyn std::error::Error>>;

/// Secrets in memory. `put` can be made to fail, or to run `then` right after
/// storing (a removal or a second save finishing then), or to fail every put
/// after the next one (`fail_later`).
#[derive(Default)]
struct Secrets {
    values: Mutex<Vec<(String, Vec<u8>)>>,
    fail_puts: Mutex<bool>,
    fail_later: Mutex<bool>,
    #[allow(clippy::type_complexity)]
    then: Mutex<Option<Box<dyn Fn() + Send + Sync>>>,
}

impl Secrets {
    fn keys(&self) -> Vec<String> {
        let mut keys: Vec<String> = self
            .values
            .lock()
            .expect("lock")
            .iter()
            .map(|(k, _)| k.clone())
            .collect();
        keys.sort();
        keys
    }

    fn password(&self, account: AccountId) -> Option<Vec<u8>> {
        self.get(&SecretKey::account_password(account.0))
            .expect("get")
            .map(|s| s.expose().to_vec())
    }
}

impl SecretStore for Secrets {
    // Not shared: work runs in the caller (#1816).
    fn shared(&self) -> Option<std::sync::Arc<dyn SecretStore>> {
        None
    }
    fn put(&self, key: &SecretKey, value: &StoredSecret) -> Result<(), SecretError> {
        if *self.fail_puts.lock().expect("lock") {
            return Err(SecretError::Unavailable);
        }
        {
            let mut all = self.values.lock().expect("lock");
            all.retain(|(k, _)| k != key.as_str());
            all.push((key.as_str().to_owned(), value.expose().to_vec()));
        }
        if let Some(then) = self.then.lock().expect("lock").take() {
            then();
        }
        if *self.fail_later.lock().expect("lock") {
            *self.fail_puts.lock().expect("lock") = true;
        }
        Ok(())
    }
    fn get(&self, key: &SecretKey) -> Result<Option<StoredSecret>, SecretError> {
        Ok(self
            .values
            .lock()
            .expect("lock")
            .iter()
            .find(|(k, _)| k == key.as_str())
            .map(|(_, v)| StoredSecret::new(v.clone())))
    }
    fn delete(&self, key: &SecretKey) -> Result<(), SecretError> {
        self.values
            .lock()
            .expect("lock")
            .retain(|(k, _)| k != key.as_str());
        Ok(())
    }
}

/// Fails every call, so a test sees whether a secret was touched.
struct NoReads;

impl SecretStore for NoReads {
    // Not shared: work runs in the caller (#1816).
    fn shared(&self) -> Option<std::sync::Arc<dyn SecretStore>> {
        None
    }
    fn put(&self, _: &SecretKey, _: &StoredSecret) -> Result<(), SecretError> {
        panic!("no secret may be written");
    }
    fn get(&self, _: &SecretKey) -> Result<Option<StoredSecret>, SecretError> {
        panic!("no secret may be read");
    }
    fn delete(&self, _: &SecretKey) -> Result<(), SecretError> {
        panic!("no secret may be deleted");
    }
}

/// A port nothing may connect to: [`Listener::connected`] says whether
/// something did. The oracle for "no login was sent there".
struct Listener(std::net::TcpListener);

impl Listener {
    fn new() -> Self {
        let l = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
        l.set_nonblocking(true).expect("nonblocking");
        Self(l)
    }
    fn port(&self) -> u32 {
        u32::from(self.0.local_addr().expect("addr").port())
    }
    fn connected(&self) -> bool {
        self.0.accept().is_ok()
    }
}

struct Servers {
    imap: FakeImap,
    smtp: FakeSmtp,
}

impl Servers {
    async fn start(smtp_faults: &[Fault]) -> Self {
        let imap = FakeImap::builder()
            .user(USER, PASSWORD)
            .start()
            .await
            .expect("fake imap");
        let mut smtp = FakeSmtp::builder();
        for fault in smtp_faults {
            smtp = smtp.fault(fault.clone());
        }
        let smtp = smtp.start().await.expect("fake smtp");
        Self { imap, smtp }
    }

    fn options(&self) -> SetupOptions {
        SetupOptions {
            timeout: HANG_GUARD,
            extra_root_certs: vec![
                self.imap.root_cert_der().to_vec(),
                self.smtp.root_cert_der().to_vec(),
            ],
        }
    }

    /// IMAP over TLS on `localhost`.
    fn imap_tls(&self) -> ServerConfig {
        server("localhost", self.imap.addr().port(), SetupSecurity::Tls)
    }
    fn imap_starttls(&self) -> ServerConfig {
        server(
            "localhost",
            self.imap.starttls_addr().port(),
            SetupSecurity::StartTls,
        )
    }
    fn smtp_tls(&self) -> ServerConfig {
        server("localhost", self.smtp.addr().port(), SetupSecurity::Tls)
    }
    fn smtp_starttls(&self) -> ServerConfig {
        server(
            "localhost",
            self.smtp.starttls_addr().port(),
            SetupSecurity::StartTls,
        )
    }
}

fn server(host: &str, port: u16, security: SetupSecurity) -> ServerConfig {
    ServerConfig {
        host: host.into(),
        port: u32::from(port),
        security,
    }
}

fn row(imap: &ServerConfig, smtp: &ServerConfig) -> NewAccount {
    let security = |s| match s {
        SetupSecurity::Tls => Security::Tls,
        SetupSecurity::StartTls => Security::Starttls,
    };
    NewAccount {
        display_name: "Alice".into(),
        email: USER.into(),
        imap_host: imap.host.clone(),
        imap_port: u16::try_from(imap.port).expect("port"),
        imap_security: security(imap.security),
        smtp_host: smtp.host.clone(),
        smtp_port: u16::try_from(smtp.port).expect("port"),
        smtp_security: security(smtp.security),
        username: USER.into(),
    }
}

/// The old servers: hosts no test may contact.
fn old_imap() -> ServerConfig {
    server(OLD_HOST, 993, SetupSecurity::Tls)
}
fn old_smtp() -> ServerConfig {
    server(OLD_SMTP, 465, SetupSecurity::Tls)
}

/// A database file (so a second connection can race the save), and an
/// account on `imap`/`smtp` with `password` stored, an inbox with a cached
/// message and a queued action on it.
struct Fixture {
    _dir: tempfile::TempDir,
    path: String,
    store: Store,
    secrets: Secrets,
    id: AccountId,
    inbox: FolderId,
}

impl Fixture {
    fn new(imap: &ServerConfig, smtp: &ServerConfig, password: &str) -> Self {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("mail.db").to_string_lossy().into_owned();
        let store = Store::open(&path).expect("store");
        let id = store.insert_account(&row(imap, smtp)).expect("account");
        let secrets = Secrets::default();
        secrets
            .put(
                &SecretKey::account_password(id.0),
                &StoredSecret::new(password.as_bytes().to_vec()),
            )
            .expect("password");
        let inbox = store
            .upsert_folder(&NewFolder {
                account_id: id,
                remote_name: "INBOX".into(),
                display_name: "INBOX".into(),
                delimiter: Some("/".into()),
                role: None,
                uidvalidity: Some(1),
                uidnext: Some(10),
                highestmodseq: None,
                is_subscribed: true,
                selectable: true,
                virtual_role: None,
            })
            .expect("inbox");
        let message_id = store
            .upsert_message_header(&mailcrane_store::NewMessageHeader {
                folder_id: inbox,
                uid: 7,
                message_id_header: Some("<7@example.org>".into()),
                in_reply_to: None,
                references_json: "[]".into(),
                thread_id: None,
                subject: "Hello".into(),
                from_name: None,
                from_addr: Some("bob@example.org".into()),
                to_json: "[]".into(),
                cc_json: "[]".into(),
                date: 1_700_000_000,
                internal_date: 1_700_000_000,
                size: 10,
                flags: mailcrane_store::Flags::default(),
                keywords_json: "[]".into(),
                has_attachments: false,
                snippet: String::new(),
                attachment_names: None,
            })
            .expect("message");
        store
            .queue_op(
                id,
                OpKind::MarkRead,
                inbox,
                None,
                &[OpMessage { message_id, uid: 7 }],
                1,
            )
            .expect("queue")
            .expect("queued");
        Self {
            _dir: dir,
            path,
            store,
            secrets,
            id,
            inbox,
        }
    }

    fn details(&self) -> NewAccount {
        self.store
            .get_account(self.id)
            .expect("read")
            .expect("account")
            .details
    }

    /// Cached messages and queued actions.
    fn cached(&self) -> (usize, usize) {
        (
            self.store
                .list_messages(self.inbox, 100, 0)
                .expect("messages")
                .len(),
            self.store.pending_ops(self.id).expect("ops").len(),
        )
    }

    async fn update(
        &self,
        imap: ServerConfig,
        smtp: ServerConfig,
        password: Option<&str>,
        options: &SetupOptions,
    ) -> Result<(), AddAccountError> {
        let password = password.map(|p| StoredSecret::new(p.as_bytes().to_vec()));
        update_servers(
            &self.store,
            &self.secrets,
            self.id,
            imap,
            smtp,
            password.as_ref(),
            options,
        )
        .await
        .map(drop)
    }
}

fn password_needed() -> AddAccountError {
    AddAccountError::Invalid(vec![FieldError {
        field: Field::Password,
        problem: FieldProblem::Empty,
    }])
}

#[tokio::test]
async fn update_servers_a_port_and_security_change_uses_the_stored_password() -> R {
    let s = Servers::start(&[]).await;
    let f = Fixture::new(&s.imap_tls(), &s.smtp_tls(), PASSWORD);
    f.store
        .set_sign_in_needed(
            f.id,
            SignInScope::Receiving,
            mailcrane_store::SignInMethod::Password,
            1,
        )
        .expect("signed out");

    f.update(s.imap_starttls(), s.smtp_starttls(), None, &s.options())
        .await?;

    assert_eq!(f.details(), row(&s.imap_starttls(), &s.smtp_starttls()));
    assert_eq!(f.cached(), (1, 1), "same host: nothing downloaded again");
    assert_eq!(f.secrets.keys(), [format!("account/{}/password", f.id.0)]);
    assert_eq!(f.secrets.password(f.id), Some(PASSWORD.as_bytes().to_vec()));
    assert!(
        f.store.sign_in_needed(f.id)?.is_empty(),
        "a saved account syncs again"
    );
    Ok(())
}

#[tokio::test]
async fn update_servers_a_typed_password_is_checked_and_replaces_the_stored_one() -> R {
    let s = Servers::start(&[]).await;
    let f = Fixture::new(&s.imap_tls(), &s.smtp_tls(), "an-old-password");

    f.update(
        s.imap_starttls(),
        s.smtp_tls(),
        Some(PASSWORD),
        &s.options(),
    )
    .await?;

    assert_eq!(f.details(), row(&s.imap_starttls(), &s.smtp_tls()));
    assert_eq!(f.secrets.keys(), [format!("account/{}/password", f.id.0)]);
    assert_eq!(f.secrets.password(f.id), Some(PASSWORD.as_bytes().to_vec()));
    Ok(())
}

#[tokio::test]
async fn update_servers_a_host_change_needs_the_password_typed_before_connecting() -> R {
    // The stored password never goes to a host it wasn't saved for.
    let f = Fixture::new(&old_imap(), &old_smtp(), PASSWORD);
    let (imap, smtp) = (Listener::new(), Listener::new());
    let options = SetupOptions {
        timeout: HANG_GUARD,
        extra_root_certs: Vec::new(),
    };
    let new_imap = || server("localhost", imap.port() as u16, SetupSecurity::Tls);
    let new_smtp = || server("localhost", smtp.port() as u16, SetupSecurity::Tls);

    for (i, s) in [
        (new_imap(), new_smtp()),
        (new_imap(), old_smtp()),
        // Only the outgoing host: the password would go there too.
        (old_imap(), new_smtp()),
    ] {
        assert_eq!(f.update(i, s, None, &options).await, Err(password_needed()));
    }
    assert!(!imap.connected(), "no connection to the new IMAP host");
    assert!(!smtp.connected(), "no connection to the new SMTP host");
    assert_eq!(f.details(), row(&old_imap(), &old_smtp()));
    Ok(())
}

#[tokio::test]
async fn update_servers_a_new_incoming_host_is_a_new_mailbox() -> R {
    let s = Servers::start(&[]).await;
    let f = Fixture::new(&old_imap(), &old_smtp(), "an-old-password");

    f.update(s.imap_tls(), s.smtp_tls(), Some(PASSWORD), &s.options())
        .await?;

    assert_eq!(f.details(), row(&s.imap_tls(), &s.smtp_tls()));
    assert_eq!(f.cached(), (0, 0), "cached mail and queued actions go");
    let inbox = f.store.get_folder(f.inbox)?.ok_or("the folder row stays")?;
    assert_eq!(inbox.details.uidvalidity, None, "downloaded again");
    assert_eq!(f.secrets.password(f.id), Some(PASSWORD.as_bytes().to_vec()));
    Ok(())
}

#[tokio::test]
async fn update_servers_only_a_new_outgoing_host_keeps_the_mailbox() -> R {
    let s = Servers::start(&[]).await;
    let f = Fixture::new(&s.imap_tls(), &old_smtp(), PASSWORD);

    f.update(s.imap_tls(), s.smtp_tls(), Some(PASSWORD), &s.options())
        .await?;

    assert_eq!(f.details(), row(&s.imap_tls(), &s.smtp_tls()));
    assert_eq!(f.cached(), (1, 1));
    Ok(())
}

#[tokio::test]
async fn update_servers_a_refused_check_changes_nothing() -> R {
    let s = Servers::start(&[]).await;
    let no_starttls = Servers::start(&[Fault::NoStartTls]).await;
    let refusing = Servers::start(&[Fault::RejectLogin]).await;
    // A port nothing listens on: the connection is refused at once. Held
    // for the whole test, so no parallel test's server takes it (#2546).
    let closed_port = mailcrane_testkit::ClosedPort::new()?;
    let closed = closed_port.port();
    let mut options = s.options();
    options
        .extra_root_certs
        .extend(no_starttls.options().extra_root_certs);
    options
        .extra_root_certs
        .extend(refusing.options().extra_root_certs);
    let f = Fixture::new(&s.imap_tls(), &s.smtp_tls(), PASSWORD);
    let before = (f.details(), f.secrets.keys(), f.cached());

    let cases: Vec<(ServerConfig, ServerConfig, Option<&str>, AddAccountError)> = vec![
        (
            server("localhost", closed, SetupSecurity::Tls),
            s.smtp_tls(),
            None,
            AddAccountError::CannotConnect {
                server: Protocol::Imap,
            },
        ),
        (
            s.imap_starttls(),
            s.smtp_tls(),
            Some("not-the-password"),
            AddAccountError::AuthFailed {
                server: Protocol::Imap,
            },
        ),
        (
            s.imap_starttls(),
            refusing.smtp_tls(),
            Some(PASSWORD),
            AddAccountError::AuthFailed {
                server: Protocol::Smtp,
            },
        ),
        (
            s.imap_starttls(),
            no_starttls.smtp_starttls(),
            Some(PASSWORD),
            AddAccountError::StartTlsNotOffered {
                server: Protocol::Smtp,
            },
        ),
        (
            server("localhost", 0, SetupSecurity::Tls),
            server("imaps://localhost", 465, SetupSecurity::Tls),
            None,
            AddAccountError::Invalid(vec![
                FieldError {
                    field: Field::ImapPort,
                    problem: FieldProblem::PortOutOfRange,
                },
                FieldError {
                    field: Field::SmtpHost,
                    problem: FieldProblem::HasScheme,
                },
            ]),
        ),
    ];
    for (imap, smtp, password, expected) in cases {
        assert_eq!(
            f.update(imap, smtp, password, &options).await,
            Err(expected)
        );
        assert_eq!((f.details(), f.secrets.keys(), f.cached()), before);
        assert_eq!(f.secrets.password(f.id), Some(PASSWORD.as_bytes().to_vec()));
    }
    Ok(())
}

#[tokio::test]
async fn update_servers_refuses_oauth_jmap_local_and_missing_accounts_untouched() -> R {
    let store = Store::open_in_memory()?;
    let listener = Listener::new();
    let new_imap = || server("localhost", listener.port() as u16, SetupSecurity::Tls);
    let base = row(&old_imap(), &old_smtp());
    let oauth = store.insert_account(&base)?;
    store.set_oauth_provider(oauth, Some("google"))?;
    let jmap = store.insert_jmap_account(&base, "https://jmap.example.org/session")?;
    let local = store.insert_local_account(&base)?;
    let options = SetupOptions {
        timeout: HANG_GUARD,
        extra_root_certs: Vec::new(),
    };
    for id in [oauth, jmap, local, AccountId(99)] {
        let before = store.get_account(id)?;
        let typed = StoredSecret::new(PASSWORD.as_bytes().to_vec());
        for password in [None, Some(&typed)] {
            assert_eq!(
                update_servers(
                    &store,
                    &NoReads,
                    id,
                    new_imap(),
                    old_smtp(),
                    password,
                    &options
                )
                .await,
                Err(AddAccountError::SaveFailed)
            );
        }
        assert_eq!(store.get_account(id)?, before);
    }
    assert!(!listener.connected(), "no connection for any of them");
    Ok(())
}

#[tokio::test]
async fn update_servers_an_unchanged_form_connects_nowhere() -> R {
    let store = Store::open_in_memory()?;
    let id = store.insert_account(&row(&old_imap(), &old_smtp()))?;
    update_servers(
        &store,
        &NoReads,
        id,
        old_imap(),
        old_smtp(),
        None,
        &SetupOptions::default(),
    )
    .await?;
    assert_eq!(
        store.get_account(id)?.ok_or("account")?.details,
        row(&old_imap(), &old_smtp())
    );
    Ok(())
}

#[tokio::test]
async fn update_servers_another_accounts_mailbox_is_already_added() -> R {
    let listener = Listener::new();
    let target = server("localhost", listener.port() as u16, SetupSecurity::Tls);
    let f = Fixture::new(&old_imap(), &old_smtp(), PASSWORD);
    let mut other = row(&target, &old_smtp());
    other.email = "someone@example.org".into();
    // The same username on the target host, in another case.
    other.username = USER.to_uppercase();
    other.imap_host = "LOCALHOST.".into();
    f.store.insert_account(&other)?;

    assert_eq!(
        f.update(target, old_smtp(), Some(PASSWORD), &SetupOptions::default())
            .await,
        Err(AddAccountError::AlreadyAdded)
    );
    assert!(!listener.connected());
    assert_eq!(f.details(), row(&old_imap(), &old_smtp()));
    Ok(())
}

/// Plans a move to `s`'s servers with `password` typed, as
/// [`update_servers`] does before its check.
fn planned(f: &Fixture, s: &Servers, password: Option<&str>) -> ServerMove {
    let password = password.map(|p| StoredSecret::new(p.as_bytes().to_vec()));
    plan_server_move(
        &f.store,
        &f.secrets,
        f.id,
        s.imap_tls(),
        s.smtp_tls(),
        password.as_ref(),
    )
    .expect("planned")
    .expect("a change")
}

#[tokio::test]
async fn update_servers_an_account_removed_during_the_check_keeps_nothing() -> R {
    // #1416's race, for this save too.
    let s = Servers::start(&[]).await;
    let f = Fixture::new(&old_imap(), &old_smtp(), "an-old-password");
    let plan = planned(&f, &s, Some(PASSWORD));
    assert!(f.store.delete_account(f.id)?);
    f.secrets.delete(&SecretKey::account_password(f.id.0))?;

    assert_eq!(
        save_server_move(&f.store, &f.secrets, &plan),
        Err(AddAccountError::SaveFailed)
    );
    assert!(
        f.secrets.keys().is_empty(),
        "no password outlives the account"
    );
    Ok(())
}

#[tokio::test]
async fn update_servers_an_account_removed_while_the_password_is_written_keeps_nothing() -> R {
    let s = Servers::start(&[]).await;
    let f = Fixture::new(&old_imap(), &old_smtp(), "an-old-password");
    let plan = planned(&f, &s, Some(PASSWORD));
    let (path, id) = (f.path.clone(), f.id);
    *f.secrets.then.lock().expect("lock") = Some(Box::new(move || {
        Store::open(&path)
            .expect("store")
            .delete_account(id)
            .expect("removed");
    }));

    assert_eq!(
        save_server_move(&f.store, &f.secrets, &plan),
        Err(AddAccountError::SaveFailed)
    );
    assert_eq!(f.secrets.password(f.id), None);
    Ok(())
}

#[tokio::test]
async fn update_servers_a_second_save_checked_against_stale_servers_writes_nothing() -> R {
    let s = Servers::start(&[]).await;
    let f = Fixture::new(&old_imap(), &old_smtp(), "an-old-password");
    let first = planned(&f, &s, Some(PASSWORD));
    let mut second = planned(&f, &s, Some("second-password"));
    second.new.smtp_port = 2525;

    save_server_move(&f.store, &f.secrets, &first)?;
    assert_eq!(
        save_server_move(&f.store, &f.secrets, &second),
        Err(AddAccountError::SaveFailed)
    );

    assert_eq!(
        f.details(),
        row(&s.imap_tls(), &s.smtp_tls()),
        "never a mix"
    );
    assert_eq!(f.secrets.password(f.id), Some(PASSWORD.as_bytes().to_vec()));
    Ok(())
}

#[tokio::test]
async fn update_servers_a_failed_secret_write_keeps_the_old_servers_and_password() -> R {
    let s = Servers::start(&[]).await;
    let f = Fixture::new(&old_imap(), &old_smtp(), "an-old-password");
    let plan = planned(&f, &s, Some(PASSWORD));
    *f.secrets.fail_puts.lock().expect("lock") = true;

    assert_eq!(
        save_server_move(&f.store, &f.secrets, &plan),
        Err(AddAccountError::SaveFailed)
    );
    assert_eq!(f.details(), row(&old_imap(), &old_smtp()));
    assert_eq!(f.cached(), (1, 1));
    assert_eq!(f.secrets.password(f.id), Some(b"an-old-password".to_vec()));
    assert!(
        f.store.sign_in_needed(f.id)?.is_empty(),
        "not left signed out"
    );
    Ok(())
}

#[tokio::test]
async fn update_servers_a_failed_row_write_puts_the_old_password_back() -> R {
    // The servers change (another save) just as the password is written, so
    // the guarded row write finds other values and writes nothing.
    let s = Servers::start(&[]).await;
    let f = Fixture::new(&old_imap(), &old_smtp(), "an-old-password");
    let plan = planned(&f, &s, Some(PASSWORD));
    // Signed out of sending before: still so after.
    f.store.set_sign_in_needed(
        f.id,
        SignInScope::Sending,
        mailcrane_store::SignInMethod::Password,
        5,
    )?;
    let earlier = f.store.sign_in_needed(f.id)?;
    let (path, id) = (f.path.clone(), f.id);
    let mut elsewhere = row(&old_imap(), &old_smtp());
    elsewhere.smtp_port = 2525;
    let expected = elsewhere.clone();
    *f.secrets.then.lock().expect("lock") = Some(Box::new(move || {
        let store = Store::open(&path).expect("store");
        // #1747 review: no login while the new password is stored.
        assert!(store
            .needs_sign_in_for(id, SignInScope::Receiving)
            .expect("read"));
        assert!(store
            .update_account_servers(id, &row(&old_imap(), &old_smtp()), &elsewhere, false)
            .expect("write")
            .is_some());
    }));

    assert_eq!(
        save_server_move(&f.store, &f.secrets, &plan),
        Err(AddAccountError::SaveFailed)
    );
    assert_eq!(f.details(), expected);
    assert_eq!(f.cached(), (1, 1));
    assert_eq!(f.secrets.password(f.id), Some(b"an-old-password".to_vec()));
    assert_eq!(f.store.sign_in_needed(f.id)?, earlier);
    Ok(())
}

#[tokio::test]
async fn update_servers_a_password_that_cant_be_put_back_signs_the_account_out() -> R {
    // #1747 review: the row write and the put back both fail, leaving the old
    // servers with the new password. It must never be sent to them.
    let s = Servers::start(&[]).await;
    let f = Fixture::new(&old_imap(), &old_smtp(), "an-old-password");
    let plan = planned(&f, &s, Some(PASSWORD));
    let (path, id) = (f.path.clone(), f.id);
    let mut elsewhere = row(&old_imap(), &old_smtp());
    elsewhere.smtp_port = 2525;
    *f.secrets.then.lock().expect("lock") = Some(Box::new(move || {
        assert!(Store::open(&path)
            .expect("store")
            .update_account_servers(id, &row(&old_imap(), &old_smtp()), &elsewhere, false)
            .expect("write")
            .is_some());
    }));
    *f.secrets.fail_later.lock().expect("lock") = true;

    assert_eq!(
        save_server_move(&f.store, &f.secrets, &plan),
        Err(AddAccountError::SaveFailed)
    );
    assert_eq!(f.secrets.password(f.id), Some(PASSWORD.as_bytes().to_vec()));
    for scope in [SignInScope::Receiving, SignInScope::Sending] {
        assert!(
            f.store.needs_sign_in_for(f.id, scope)?,
            "asked to sign in again: {scope:?}"
        );
    }
    Ok(())
}

#[test]
fn update_servers_a_port_change_is_allowed_for_an_account_added_twice() -> R {
    // #1747 review: added twice before the check existed; only a new
    // incoming host is checked against the other accounts.
    let f = Fixture::new(&old_imap(), &old_smtp(), PASSWORD);
    let mut twin = row(&old_imap(), &old_smtp());
    twin.email = "someone@example.org".into();
    f.store.insert_account(&twin)?;

    let plan = plan_server_move(
        &f.store,
        &f.secrets,
        f.id,
        server(OLD_HOST, 143, SetupSecurity::StartTls),
        old_smtp(),
        None,
    );
    assert!(matches!(plan, Ok(Some(_))), "planned: {:?}", plan.err());
    Ok(())
}

#[tokio::test]
async fn update_servers_a_missing_stored_password_is_asked_for() -> R {
    let s = Servers::start(&[]).await;
    let f = Fixture::new(&s.imap_tls(), &s.smtp_tls(), PASSWORD);
    f.secrets.delete(&SecretKey::account_password(f.id.0))?;
    assert_eq!(
        f.update(s.imap_starttls(), s.smtp_tls(), None, &s.options())
            .await,
        Err(password_needed())
    );
    assert_eq!(f.details(), row(&s.imap_tls(), &s.smtp_tls()));
    Ok(())
}
