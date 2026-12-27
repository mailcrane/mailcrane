//! What an account's settings page shows about how it connects (#775): its
//! protocol, servers, login name and how it signs in. Read-only, from the
//! local database only: no network, and never a password, token or other
//! secret (none is read here).

use mailcrane_store::{AccountId, Protocol, Security, Store};

use crate::account::{ConnectionSecurity, ServerConfig};
use crate::sync::{SyncErrorKind, SyncFailure};

/// How the account reaches its mail.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum AccountProtocol {
    /// IMAP for mail, SMTP for sending.
    Imap,
    /// JMAP (RFC 8620).
    Jmap,
}

/// How the account signs in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum SignInKind {
    /// A password the user typed (kept in secure storage, never shown).
    Password,
    /// OAuth with a provider (Google so far).
    Oauth,
    /// An app token a JMAP server issued, such as Fastmail's API tokens,
    /// sent as a Bearer token (#1194, #1854); kept like a password.
    Token,
}

/// An account's connection details, for the read-only server view.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct AccountDetails {
    pub protocol: AccountProtocol,
    pub sign_in: SignInKind,
    /// The login name.
    pub username: String,
    /// IMAP's server, or for JMAP the session URL's host.
    pub incoming: ServerConfig,
    /// SMTP's server; none for JMAP, which sends through the same server.
    pub outgoing: Option<ServerConfig>,
    /// A local-only account (#289): it has no server, so its servers can't
    /// be changed (#1460).
    pub local_only: bool,
}

/// The account's connection details, or `None` if there is no such account.
#[uniffi::export]
pub fn account_details(
    db_path: String,
    account_id: i64,
) -> Result<Option<AccountDetails>, SyncFailure> {
    let storage = || SyncFailure::Failed {
        kind: SyncErrorKind::Storage,
    };
    let store = Store::open(&db_path).map_err(|_| storage())?;
    details_of(&store, AccountId(account_id)).map_err(|_| storage())
}

pub(crate) fn details_of(
    store: &Store,
    id: AccountId,
) -> Result<Option<AccountDetails>, mailcrane_store::StoreError> {
    let Some(account) = store.get_account(id)? else {
        return Ok(None);
    };
    let Some(protocol) = store.account_protocol(id)? else {
        return Ok(None);
    };
    let sign_in = if store.oauth_provider(id)?.is_some() {
        SignInKind::Oauth
    } else if matches!(protocol, Protocol::Jmap { .. }) && store.jmap_signs_in_with_token(id)? {
        SignInKind::Token
    } else {
        SignInKind::Password
    };
    let local_only = store.is_local_account(id)?;
    let a = account.details;
    let server = |host: String, port: u16, security: Security| ServerConfig {
        host,
        port: u32::from(port),
        security: match security {
            Security::Tls => ConnectionSecurity::Tls,
            Security::Starttls => ConnectionSecurity::StartTls,
        },
    };
    Ok(Some(match protocol {
        Protocol::Imap => AccountDetails {
            protocol: AccountProtocol::Imap,
            sign_in,
            username: a.username,
            incoming: server(a.imap_host, a.imap_port, a.imap_security),
            outgoing: Some(server(a.smtp_host, a.smtp_port, a.smtp_security)),
            local_only,
        },
        Protocol::Jmap { session_url } => {
            let (host, port) = url_host_port(&session_url);
            AccountDetails {
                protocol: AccountProtocol::Jmap,
                sign_in,
                username: a.username,
                incoming: ServerConfig {
                    host,
                    port,
                    security: ConnectionSecurity::Tls,
                },
                outgoing: None,
                local_only,
            }
        }
    }))
}

/// The host and port of an `https://` URL. Any `user:password@` part is
/// dropped, so a secret written into the URL is never shown.
fn url_host_port(url: &str) -> (String, u32) {
    let rest = url.split_once("://").map_or(url, |(_, r)| r);
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host_port = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
    // An IPv6 literal keeps its brackets; the port follows the last colon after them.
    let (host, port) = match host_port.rsplit_once(':') {
        Some((host, port)) if !port.contains(']') => (host, Some(port)),
        _ => (host_port, None),
    };
    match port.map(str::parse::<u32>) {
        Some(Ok(port)) => (host.to_string(), port),
        Some(Err(_)) => (host_port.to_string(), 443),
        None => (host.to_string(), 443),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mailcrane_store::NewAccount;

    fn new_account(username: &str) -> NewAccount {
        NewAccount {
            display_name: "Ana".into(),
            email: "ana@example.org".into(),
            imap_host: "imap.example.org".into(),
            imap_port: 993,
            imap_security: Security::Tls,
            smtp_host: "smtp.example.org".into(),
            smtp_port: 587,
            smtp_security: Security::Starttls,
            username: username.into(),
        }
    }

    #[test]
    fn an_imap_account_shows_both_servers_and_signs_in_with_a_password() {
        let store = Store::open_in_memory().expect("store");
        let id = store
            .insert_account(&new_account("ana@example.org"))
            .expect("account");
        let details = details_of(&store, id).expect("reads").expect("exists");
        assert_eq!(details.protocol, AccountProtocol::Imap);
        assert_eq!(details.sign_in, SignInKind::Password);
        assert_eq!(details.username, "ana@example.org");
        assert_eq!(
            details.incoming,
            ServerConfig {
                host: "imap.example.org".into(),
                port: 993,
                security: ConnectionSecurity::Tls
            }
        );
        assert_eq!(
            details.outgoing,
            Some(ServerConfig {
                host: "smtp.example.org".into(),
                port: 587,
                security: ConnectionSecurity::StartTls
            })
        );
        assert!(!details.local_only);
    }

    #[test]
    fn a_local_only_account_says_so() {
        // #1460: it has no server, so the app keeps its servers read-only.
        let store = Store::open_in_memory().expect("store");
        let id = store
            .insert_local_account(&new_account("ana@example.org"))
            .expect("account");
        let details = details_of(&store, id).expect("reads").expect("exists");
        assert!(details.local_only);
    }

    #[test]
    fn an_oauth_account_says_so() {
        let store = Store::open_in_memory().expect("store");
        let id = store
            .insert_account(&new_account("ana@example.org"))
            .expect("account");
        store
            .set_oauth_provider(id, Some("google"))
            .expect("provider");
        let details = details_of(&store, id).expect("reads").expect("exists");
        assert_eq!(details.sign_in, SignInKind::Oauth);
    }

    #[test]
    fn a_jmap_account_shows_its_session_host_and_no_smtp() {
        let store = Store::open_in_memory().expect("store");
        let id = store
            .insert_jmap_account(
                &new_account("ana@example.org"),
                "https://jmap.example.org:8443/.well-known/jmap",
            )
            .expect("account");
        let details = details_of(&store, id).expect("reads").expect("exists");
        assert_eq!(details.protocol, AccountProtocol::Jmap);
        assert_eq!(details.incoming.host, "jmap.example.org");
        assert_eq!(details.incoming.port, 8443);
        assert_eq!(details.outgoing, None);
    }

    #[test]
    fn a_jmap_account_says_whether_it_signs_in_with_a_token() {
        // #1854: the account page names an app token, not a password.
        let store = Store::open_in_memory().expect("store");
        let id = store
            .insert_jmap_account(
                &new_account("ana@example.org"),
                "https://jmap.example.org/.well-known/jmap",
            )
            .expect("account");
        let sign_in = |store: &Store| {
            details_of(store, id)
                .expect("reads")
                .expect("exists")
                .sign_in
        };
        assert_eq!(sign_in(&store), SignInKind::Password);
        store.set_jmap_signs_in_with_token(id, true).expect("kind");
        assert_eq!(sign_in(&store), SignInKind::Token);
        store.set_jmap_signs_in_with_token(id, false).expect("kind");
        assert_eq!(sign_in(&store), SignInKind::Password);
    }

    #[test]
    fn a_missing_account_has_no_details() {
        let store = Store::open_in_memory().expect("store");
        assert_eq!(details_of(&store, AccountId(42)).expect("reads"), None);
    }

    /// The lead's condition (#775): never a password, token or other secret,
    /// even one written into a JMAP session URL.
    #[test]
    fn details_never_carry_a_secret() {
        let store = Store::open_in_memory().expect("store");
        let id = store
            .insert_jmap_account(
                &new_account("ana@example.org"),
                "https://ana:s3cret-pass@jmap.example.org/session?access_token=tok-123",
            )
            .expect("account");
        let shown = format!("{:?}", details_of(&store, id).expect("reads"));
        for secret in ["s3cret-pass", "tok-123", "access_token", "ana:"] {
            assert!(!shown.contains(secret), "{secret} shown in {shown}");
        }
        assert_eq!(
            url_host_port("https://[2001:db8::1]:9443/x"),
            ("[2001:db8::1]".into(), 9443)
        );
        assert_eq!(
            url_host_port("https://jmap.example.org"),
            ("jmap.example.org".into(), 443)
        );
    }
}
