use crate::fault::{Fault, Quirk};
use crate::loopback::Loopback;
use crate::mailbox::Mailbox;
use crate::tls;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::{Mutex, RwLock};
use tokio::task::AbortHandle;

/// One user the server accepts, with the mailbox it sees after login.
struct Account {
    user: String,
    password: String,
    mailbox: Mailbox,
}

/// Per-server settings shared by every connection.
struct Shared {
    /// The users, the first one set by [`FakeImapBuilder::user`] and
    /// [`FakeImapBuilder::mailbox`], then each [`FakeImapBuilder::account`]
    /// (#1403). A connection uses the first one's mailbox until it logs in.
    accounts: Vec<Account>,
    faults: Vec<Fault>,
    quirks: Vec<Quirk>,
    /// The access token XOAUTH2 accepts for the first user, if it's offered.
    xoauth2_token: Option<String>,
    special_use: Vec<(String, String)>,
    /// Folders listed as `\Noselect` parents (RFC 9051 §7.3.1).
    noselect: Vec<String>,
    /// The personal namespace (RFC 2342) and its delimiter, if any. Without
    /// one, the delimiter is `/`.
    namespace: Option<(String, char)>,
    received: Arc<Mutex<Vec<String>>>,
    /// The items of every FETCH and UID FETCH, upper case (#2052).
    fetch_items: Arc<Mutex<Vec<String>>>,
    /// The UID set of every UID FETCH, as sent (#2683).
    uid_fetch_sets: Arc<Mutex<Vec<String>>>,
    /// The folder names SELECT and EXAMINE asked for, in order.
    selected: Arc<Mutex<Vec<String>>>,
    /// The `DropAfterCommandOnce`, `MalformedReplyOnce`, `SelectExistsOnce`,
    /// `SelectUidnextOnce`, `BeforeClosedOnce`, `QresyncSelectLinesOnce`,
    /// `FloodBeforeTaggedOnce`, `SearchWithoutAnswerOnce` and `EsearchUnreadableOnce` faults
    /// that have fired.
    fired: std::sync::Mutex<Vec<String>>,
    /// The APPENDs that armed a [`Fault::SearchWithoutAnswerAfterAppend`].
    appends_armed: AtomicUsize,
    /// The users whose right password is refused for now (#3047): see
    /// [`FakeImap::set_signed_out`].
    signed_out: Arc<std::sync::RwLock<Vec<String>>>,
}
use tokio::task::JoinHandle;

/// What one connection has selected and enabled.
#[derive(Debug, Default)]
struct ConnState {
    /// This connection's number, for keywords kept for its session only (#1112).
    id: u64,
    /// The index in `Shared::accounts` of the mailbox this connection uses:
    /// the first until a login picks another (#1403).
    account: usize,
    /// A `LOGIN` or `AUTHENTICATE` succeeded; another one is refused
    /// (RFC 9051 §6.2), so a session never mixes two users' mailboxes.
    logged_in: bool,
    selected: Option<String>,
    /// The literal sent with the current command, if any (RFC 9051 §4.3).
    literal: Option<Vec<u8>>,
    /// `ENABLE QRESYNC` succeeded (RFC 7162 §3.2.3).
    qresync: bool,
    /// The selected folder as this connection was last told about it (UIDs
    /// in sequence order, with mod-sequences): set by `SELECT`, brought up
    /// to date by `IDLE`. A real server keeps this per session and reports
    /// anything newer at the next chance (RFC 9051 §5.2), so mail delivered
    /// between a sync and `IDLE` is announced when `IDLE` starts.
    view: Option<Vec<(u32, u64)>>,
    /// An APPEND on this connection armed
    /// [`Fault::SearchWithoutAnswerAfterAppend`]: its next matching search
    /// gets no answer.
    search_unanswered: bool,
}

#[derive(Debug, Clone)]
pub struct FakeImap {
    addr: SocketAddr,
    starttls_addr: SocketAddr,
    root_cert_der: Vec<u8>,
    mailbox: Mailbox,
    /// Every user's name with their mailbox, the first user first.
    accounts: Vec<(String, Mailbox)>,
    received: Arc<Mutex<Vec<String>>>,
    fetch_items: Arc<Mutex<Vec<String>>>,
    uid_fetch_sets: Arc<Mutex<Vec<String>>>,
    selected: Arc<Mutex<Vec<String>>>,
    /// See [`FakeImap::set_signed_out`].
    signed_out: Arc<std::sync::RwLock<Vec<String>>>,
    shutdown: Arc<RwLock<Option<JoinHandle<()>>>>,
    connections: Arc<std::sync::Mutex<Vec<AbortHandle>>>,
    accepted: Arc<AtomicUsize>,
}

pub struct FakeImapBuilder {
    user: Option<(String, String)>,
    /// Further users, each with a mailbox of their own (#1403).
    accounts: Vec<(String, String, Mailbox)>,
    xoauth2_token: Option<String>,
    folders: Vec<(String, Vec<Vec<u8>>)>,
    faults: Vec<Fault>,
    quirks: Vec<Quirk>,
    special_use: Vec<(String, String)>,
    noselect: Vec<String>,
    namespace: Option<(String, char)>,
    mailbox: Option<Mailbox>,
    tls: Option<tls::TestTls>,
    ports: Option<(u16, u16)>,
}

impl FakeImapBuilder {
    /// Serves an existing mailbox, for example another server's, instead of
    /// one built from [`FakeImapBuilder::folder`]. Two servers with
    /// different faults can then share the same messages.
    pub fn mailbox(mut self, mailbox: Mailbox) -> Self {
        self.mailbox = Some(mailbox);
        self
    }

    /// Marks folder `name` with a SPECIAL-USE attribute such as `\Sent`
    /// (RFC 6154). Not sent when [`Quirk::NoSpecialUse`] is set.
    /// Advertises `NAMESPACE` with this personal namespace (RFC 2342), such
    /// as `("INBOX.", '.')`, and uses its delimiter in `LIST` and `RENAME`.
    /// Folder names are still given in full (`INBOX.Projects`).
    pub fn namespace(mut self, prefix: impl Into<String>, delimiter: char) -> Self {
        self.namespace = Some((prefix.into(), delimiter));
        self
    }

    pub fn special_use(mut self, name: impl Into<String>, attribute: impl Into<String>) -> Self {
        self.special_use.push((name.into(), attribute.into()));
        self
    }

    /// Lists `name` as a `\Noselect` parent: it holds other folders but
    /// can't be opened, and SELECT or EXAMINE of it is refused with
    /// `NO [NONEXISTENT]`, as Gmail does for `[Gmail]`.
    pub fn noselect(mut self, name: impl Into<String>) -> Self {
        self.noselect.push(name.into());
        self
    }

    /// Gmail's folder layout: a `[Gmail]` `\Noselect` parent whose children
    /// carry SPECIAL-USE attributes and have spaces in their names, plus
    /// `X-GM-EXT-1` ([`Quirk::GmailLabels`]). Each child starts empty.
    pub fn gmail_layout(mut self) -> Self {
        const CHILDREN: &[(&str, &str)] = &[
            ("[Gmail]/All Mail", "\\All"),
            ("[Gmail]/Drafts", "\\Drafts"),
            ("[Gmail]/Important", "\\Important"),
            ("[Gmail]/Sent Mail", "\\Sent"),
            ("[Gmail]/Spam", "\\Junk"),
            ("[Gmail]/Starred", "\\Flagged"),
            ("[Gmail]/Trash", "\\Trash"),
        ];
        self = self.noselect("[Gmail]");
        for (name, attribute) in CHILDREN {
            self = self
                .folder(*name, Vec::new())
                .special_use(*name, *attribute);
        }
        self.quirk(Quirk::GmailLabels)
    }

    /// Offers `AUTH=XOAUTH2` (Gmail, M3-02) and accepts `token` for the
    /// user. A wrong token gets Google's answer: a `+` with a base64 JSON
    /// error, then `NO` after the client's empty line.
    pub fn xoauth2_token(mut self, token: impl Into<String>) -> Self {
        self.xoauth2_token = Some(token.into());
        self
    }

    pub fn user(mut self, username: impl Into<String>, password: impl Into<String>) -> Self {
        self.user = Some((username.into(), password.into()));
        self
    }

    /// Adds a further user, who sees `mailbox` after `LOGIN` or
    /// `AUTHENTICATE PLAIN` with exactly this name and password (#1403).
    /// [`FakeImapBuilder::user`], [`FakeImapBuilder::mailbox`],
    /// [`FakeImapBuilder::folder`] and XOAUTH2 keep meaning the first user.
    pub fn account(
        mut self,
        username: impl Into<String>,
        password: impl Into<String>,
        mailbox: Mailbox,
    ) -> Self {
        self.accounts
            .push((username.into(), password.into(), mailbox));
        self
    }

    /// A folder holding `messages`, each loaded as CRLF ([`crate::crlf`], #982).
    /// A test that needs exact bytes delivers them with `Mailbox::deliver`.
    pub fn folder(mut self, name: impl Into<String>, messages: Vec<Vec<u8>>) -> Self {
        let messages = messages.iter().map(|m| crate::crlf(m)).collect();
        self.folders.push((name.into(), messages));
        self
    }

    pub fn fault(mut self, fault: Fault) -> Self {
        self.faults.push(fault);
        self
    }

    pub fn quirk(mut self, quirk: Quirk) -> Self {
        self.quirks.push(quirk);
        self
    }

    /// Serves this certificate instead of the shared self-signed one.
    pub fn tls(mut self, tls: tls::TestTls) -> Self {
        self.tls = Some(tls);
        self
    }

    /// Listens on these ports (implicit TLS, then STARTTLS) instead of free
    /// ones picked at random.
    pub fn ports(mut self, tls_port: u16, starttls_port: u16) -> Self {
        self.ports = Some((tls_port, starttls_port));
        self
    }

    pub async fn start(self) -> Result<FakeImap, String> {
        // The certificate is made once per process (see tls::generate).
        // Starting is quick (see `servers_start_in_under_100_ms`), but it is
        // not timed here: a busy machine would fail unrelated tests (#268).
        let tls = match self.tls {
            Some(tls) => tls,
            None => tls::generate()?,
        };
        // Like a real server (993 and 143), one port is implicit TLS and the
        // other starts in plain text for STARTTLS. Guessing the mode from
        // whether a TLS hello arrives in time fails when the client is slow
        // to build its TLS config (Windows' verifier often is).
        let tls_listener = Loopback::bind_or_any(self.ports.map(|p| p.0)).await?;
        let plain_listener = Loopback::bind_or_any(self.ports.map(|p| p.1)).await?;
        let addr = tls_listener.addr();
        let starttls_addr = plain_listener.addr();
        let mailbox = self.mailbox.unwrap_or_else(|| {
            Mailbox::new(
                &self
                    .folders
                    .iter()
                    .map(|(name, messages)| (name.as_str(), messages.clone()))
                    .collect::<Vec<_>>(),
            )
        });
        let (user, password) = self
            .user
            .unwrap_or_else(|| ("alice@example.org".into(), "password".into()));
        let mut accounts = vec![Account {
            user,
            password,
            mailbox: mailbox.clone(),
        }];
        accounts.extend(
            self.accounts
                .into_iter()
                .map(|(user, password, mailbox)| Account {
                    user,
                    password,
                    mailbox,
                }),
        );
        let named_accounts = accounts
            .iter()
            .map(|a| (a.user.clone(), a.mailbox.clone()))
            .collect();
        let received = Arc::new(Mutex::new(Vec::new()));
        let fetch_items = Arc::new(Mutex::new(Vec::new()));
        let uid_fetch_sets = Arc::new(Mutex::new(Vec::new()));
        let selected = Arc::new(Mutex::new(Vec::new()));
        let signed_out = Arc::new(std::sync::RwLock::new(Vec::new()));
        let shared = Arc::new(Shared {
            accounts,
            faults: self.faults,
            quirks: self.quirks,
            xoauth2_token: self.xoauth2_token,
            special_use: self.special_use,
            noselect: self.noselect,
            namespace: self.namespace,
            received: received.clone(),
            fetch_items: fetch_items.clone(),
            uid_fetch_sets: uid_fetch_sets.clone(),
            selected: selected.clone(),
            fired: std::sync::Mutex::new(Vec::new()),
            appends_armed: AtomicUsize::new(0),
            signed_out: signed_out.clone(),
        });
        let connections = Arc::new(std::sync::Mutex::new(Vec::<AbortHandle>::new()));
        let accepted = Arc::new(AtomicUsize::new(0));
        let (loop_connections, loop_accepted) = (connections.clone(), accepted.clone());
        let handle = tokio::spawn(async move {
            loop {
                let (stream, implicit_tls) = tokio::select! {
                    (stream, _) = tls_listener.accept() => (stream, true),
                    (stream, _) = plain_listener.accept() => (stream, false),
                };
                let tls_config = tls.config.clone();
                let shared = shared.clone();
                loop_accepted.fetch_add(1, Ordering::SeqCst);
                let task = tokio::spawn(async move {
                    let _ = handle_connection(stream, implicit_tls, tls_config, shared).await;
                });
                if let Ok(mut open) = loop_connections.lock() {
                    open.retain(|h| !h.is_finished());
                    open.push(task.abort_handle());
                }
            }
        });
        Ok(FakeImap {
            addr,
            starttls_addr,
            root_cert_der: tls.cert_der,
            mailbox,
            accounts: named_accounts,
            received,
            fetch_items,
            uid_fetch_sets,
            selected,
            signed_out,
            shutdown: Arc::new(RwLock::new(Some(handle))),
            connections,
            accepted,
        })
    }
}

impl FakeImap {
    pub fn builder() -> FakeImapBuilder {
        FakeImapBuilder {
            user: None,
            accounts: Vec::new(),
            xoauth2_token: None,
            folders: Vec::new(),
            faults: Vec::new(),
            quirks: Vec::new(),
            special_use: Vec::new(),
            noselect: Vec::new(),
            namespace: None,
            mailbox: None,
            tls: None,
            ports: None,
        }
    }

    /// The implicit TLS port (like 993).
    pub fn addr(&self) -> SocketAddr {
        self.addr
    }
    /// The port that starts in plain text and offers STARTTLS (like 143).
    pub fn starttls_addr(&self) -> SocketAddr {
        self.starttls_addr
    }
    pub fn root_cert_der(&self) -> &[u8] {
        &self.root_cert_der
    }
    pub fn mailbox(&self) -> Mailbox {
        self.mailbox.clone()
    }

    /// The mailbox user `user` sees after login: the first user's or one
    /// added with [`FakeImapBuilder::account`] (#1403).
    pub fn mailbox_for(&self, user: &str) -> Option<Mailbox> {
        self.accounts
            .iter()
            .find(|(name, _)| name == user)
            .map(|(_, mailbox)| mailbox.clone())
    }

    /// The command names (upper case, without arguments) the server has
    /// received on any connection, in order, including refused ones. `UID`
    /// commands include their subcommand, e.g. `UID FETCH`.
    pub async fn received_commands(&self) -> Vec<String> {
        self.received.lock().await.clone()
    }

    /// The items (upper case, after the message set) of every `FETCH` and
    /// `UID FETCH` the server has received, in order, such as
    /// `(UID BODY.PEEK[1]<0.262144>)` (#2052). Only FETCH commands are kept,
    /// never a LOGIN's arguments.
    pub async fn received_fetch_items(&self) -> Vec<String> {
        self.fetch_items.lock().await.clone()
    }

    /// The UID set (the argument after `UID FETCH`, as sent) of every `UID
    /// FETCH` the server has received, in order, such as `5,3000000:3001000`
    /// (#2683).
    pub async fn received_uid_fetch_sets(&self) -> Vec<String> {
        self.uid_fetch_sets.lock().await.clone()
    }

    /// The folder names SELECT and EXAMINE asked for, in order, unquoted.
    pub async fn selected_folders(&self) -> Vec<String> {
        self.selected.lock().await.clone()
    }

    /// How many connections the server has accepted so far, on either port.
    pub fn connections_accepted(&self) -> usize {
        self.accepted.load(Ordering::SeqCst)
    }

    /// Signs these users out on the server's side (#3047), as a password
    /// changed or revoked elsewhere would: from now on their right password
    /// gets `NO [AUTHENTICATIONFAILED]` (RFC 5530 §3), which a client takes
    /// as "sign in again". The list replaces the last one, so an empty one
    /// lets everyone in again. Sessions already logged in stay open: call
    /// [`FakeImap::drop_connections`] to make clients log in again.
    pub fn set_signed_out(&self, users: Vec<String>) {
        if let Ok(mut list) = self.signed_out.write() {
            *list = users;
        }
    }

    /// Closes every open connection at once, without a `BYE`, as a network
    /// drop or a server restart would. The server keeps accepting new ones.
    pub fn drop_connections(&self) {
        if let Ok(mut open) = self.connections.lock() {
            for handle in open.drain(..) {
                handle.abort();
            }
        }
    }

    pub async fn shutdown(&self) {
        if let Some(handle) = self.shutdown.write().await.take() {
            handle.abort();
        }
    }
}

impl Drop for FakeImap {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.shutdown.try_write() {
            if let Some(handle) = guard.take() {
                handle.abort();
            }
        }
    }
}

/// Splits a command line into tokens. A quoted string (RFC 9051 §4.3)
/// stays one token, quotes and escapes included, so names with spaces such
/// as `"[Gmail]/Sent Mail"` survive.
fn split_command(text: &str) -> Vec<&str> {
    let mut tokens = Vec::new();
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i].is_ascii_whitespace() {
            i += 1;
            continue;
        }
        let start = i;
        if bytes[i] == b'"' {
            i += 1;
            while i < bytes.len() && bytes[i] != b'"' {
                if bytes[i] == b'\\' {
                    i += 1;
                }
                i += 1;
            }
            i = (i + 1).min(bytes.len());
        } else {
            while i < bytes.len() && !bytes[i].is_ascii_whitespace() {
                i += 1;
            }
        }
        if let Some(token) = text.get(start..i) {
            tokens.push(token);
        }
    }
    tokens
}

/// A token without its quotes and escapes.
fn unquote(token: &str) -> String {
    let inner = token
        .strip_prefix('"')
        .and_then(|t| t.strip_suffix('"'))
        .unwrap_or(token);
    inner.replace("\\\"", "\"").replace("\\\\", "\\")
}

async fn record(shared: &Shared, parts: &[&str]) {
    let mut command = parts.get(1).copied().unwrap_or("").to_ascii_uppercase();
    if command == "UID" {
        if let Some(sub) = parts.get(2) {
            command.push(' ');
            command.push_str(&sub.to_ascii_uppercase());
        }
    }
    let items = match command.as_str() {
        "FETCH" => parts.get(3..),
        "UID FETCH" => parts.get(4..),
        _ => None,
    };
    if let Some(items) = items {
        shared
            .fetch_items
            .lock()
            .await
            .push(items.join(" ").to_ascii_uppercase());
    }
    if command == "UID FETCH" {
        if let Some(set) = parts.get(3) {
            shared.uid_fetch_sets.lock().await.push((*set).to_owned());
        }
    }
    shared.received.lock().await.push(command);
}

/// [`handle_connection_inner`], with the connection counted and its session's
/// keywords forgotten when it ends, by logout, drop or error (#1112).
async fn handle_connection(
    stream: tokio::net::TcpStream,
    implicit_tls: bool,
    tls_config: Arc<rustls::ServerConfig>,
    shared: Arc<Shared>,
) -> Result<(), String> {
    static NEXT_CONN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let id = NEXT_CONN.fetch_add(1, Ordering::Relaxed);
    let mut state = ConnState {
        id,
        ..ConnState::default()
    };
    let first = shared.accounts.first().map(|a| a.mailbox.clone());
    if let Some(mailbox) = &first {
        mailbox.connection_opened().await;
    }
    let result =
        handle_connection_inner(stream, implicit_tls, tls_config, shared.clone(), &mut state).await;
    // The session ends on the mailbox it used: a login may have moved it
    // off the first user's (#1403).
    if let Some(account) = shared.accounts.get(state.account) {
        account.mailbox.end_session(id).await;
    }
    result
}

async fn handle_connection_inner(
    mut stream: tokio::net::TcpStream,
    implicit_tls: bool,
    tls_config: Arc<rustls::ServerConfig>,
    shared: Arc<Shared>,
    state: &mut ConnState,
) -> Result<(), String> {
    let faults = &shared.faults;
    let command_count = Arc::new(AtomicUsize::new(0));
    let mut tls_stream = if implicit_tls {
        let mut tls_stream = tokio_rustls::TlsAcceptor::from(tls_config.clone())
            .accept(stream)
            .await
            .map_err(|error| error.to_string())?;
        tls_stream
            .write_all(b"* OK Mailcrane fake IMAP ready\r\n")
            .await
            .map_err(|error| error.to_string())?;
        tls_stream
    } else {
        stream
            .write_all(b"* OK Mailcrane fake IMAP ready\r\n")
            .await
            .map_err(|error| error.to_string())?;
        loop {
            let mut line = Vec::new();
            let mut byte = [0u8; 1];
            while stream.read_exact(&mut byte).await.is_ok() {
                line.push(byte[0]);
                if line.ends_with(b"\r\n") {
                    break;
                }
            }
            if line.is_empty() {
                return Ok(());
            }
            let text = String::from_utf8_lossy(&line);
            let parts: Vec<&str> = split_command(&text);
            let tag = parts.first().copied().unwrap_or("");
            let command = parts.get(1).copied().unwrap_or("").to_ascii_uppercase();
            record(&shared, &parts).await;
            if parts
                .get(1)
                .is_some_and(|value| value.eq_ignore_ascii_case("STARTTLS"))
            {
                if faults.contains(&Fault::NoStartTls) {
                    stream
                        .write_all(format!("{tag} NO STARTTLS unavailable\r\n").as_bytes())
                        .await
                        .map_err(|error| error.to_string())?;
                    continue;
                }
                stream
                    .write_all(format!("{tag} OK begin STARTTLS\r\n").as_bytes())
                    .await
                    .map_err(|error| error.to_string())?;
                break tokio_rustls::TlsAcceptor::from(tls_config)
                    .accept(stream)
                    .await
                    .map_err(|error| error.to_string())?;
            }
            if ["CAPABILITY", "NOOP", "LOGOUT"]
                .iter()
                .any(|allowed| *allowed == command)
            {
                handle_imap_command(
                    &mut stream,
                    parts.as_slice(),
                    &shared,
                    false,
                    &command_count,
                    state,
                )
                .await?;
            } else {
                stream
                    .write_all(format!("{tag} BAD command refused before STARTTLS\r\n").as_bytes())
                    .await
                    .map_err(|error| error.to_string())?;
            }
        }
    };

    loop {
        let mut line = Vec::new();
        let mut byte = [0u8; 1];
        state.literal = None;
        while tls_stream.read_exact(&mut byte).await.is_ok() {
            line.push(byte[0]);
            if line.ends_with(b"\r\n") {
                // A synchronizing literal `{n}`: say go ahead, read n bytes,
                // then the rest of the command line (RFC 9051 §4.3).
                if let Some(size) = literal_size(&line) {
                    line.truncate(line.len() - 2);
                    while line.last().is_some_and(|b| *b != b'{') {
                        line.pop();
                    }
                    line.pop();
                    line.extend_from_slice(b"{LITERAL}");
                    if tls_stream.write_all(b"+ go ahead\r\n").await.is_err()
                        || tls_stream.flush().await.is_err()
                    {
                        return Ok(());
                    }
                    let mut literal = vec![0u8; size];
                    if tls_stream.read_exact(&mut literal).await.is_err() {
                        return Ok(());
                    }
                    state.literal = Some(literal);
                    continue;
                }
                break;
            }
        }
        if line.is_empty() {
            break;
        }
        let text = String::from_utf8_lossy(&line);
        let parts: Vec<&str> = split_command(&text);
        record(&shared, &parts).await;
        if handle_imap_command(
            &mut tls_stream,
            parts.as_slice(),
            &shared,
            true,
            &command_count,
            state,
        )
        .await
        .is_err()
        {
            break;
        }
    }
    Ok(())
}

/// The account whose user name and password are exactly these bytes.
fn account_index(shared: &Shared, name: &[u8], pass: &[u8]) -> Option<usize> {
    shared
        .accounts
        .iter()
        .position(|a| a.user.as_bytes() == name && a.password.as_bytes() == pass)
}

/// Account `index` is signed out on the server's side (#3047).
fn signed_out(shared: &Shared, index: usize) -> bool {
    let Some(account) = shared.accounts.get(index) else {
        return false;
    };
    shared
        .signed_out
        .read()
        .is_ok_and(|list| list.contains(&account.user))
}

/// The reply to a right password of a signed-out user (#3047).
fn revoked(tag: &str) -> String {
    format!("{tag} NO [AUTHENTICATIONFAILED] credentials revoked\r\n")
}

/// A login as account `index` succeeded: the connection uses its mailbox
/// from now on, and is counted there instead of on the one it opened on.
async fn log_in(shared: &Shared, state: &mut ConnState, index: usize) {
    state.logged_in = true;
    if index == state.account {
        return;
    }
    if let (Some(old), Some(new)) = (
        shared.accounts.get(state.account),
        shared.accounts.get(index),
    ) {
        old.mailbox.connection_moved_away().await;
        new.mailbox.connection_opened().await;
    }
    state.account = index;
    state.selected = None;
    state.view = None;
}

async fn handle_imap_command(
    stream: &mut (impl AsyncReadExt + AsyncWriteExt + Unpin),
    parts: &[&str],
    shared: &Shared,
    secure: bool,
    command_count: &AtomicUsize,
    state: &mut ConnState,
) -> Result<(), String> {
    let Some(account) = shared.accounts.get(state.account) else {
        return Err("no account".into());
    };
    let (mailbox, faults, quirks) = (&account.mailbox, &shared.faults, &shared.quirks);
    let first_user = shared.accounts.first().map_or("", |a| a.user.as_str());
    let count = command_count.fetch_add(1, Ordering::SeqCst) + 1;
    let tag = parts.first().copied().unwrap_or("*");
    let command = parts.get(1).copied().unwrap_or("").to_ascii_uppercase();
    let line = parts
        .get(1..)
        .unwrap_or_default()
        .join(" ")
        .to_ascii_uppercase();
    for fault in faults {
        let refusal = match fault {
            Fault::RefuseCommand { folder, text } => {
                let in_folder = folder
                    .as_ref()
                    .is_none_or(|f| state.selected.as_deref() == Some(f.as_str()));
                (in_folder && line.contains(&text.to_ascii_uppercase()))
                    .then(|| format!("{tag} NO refused by the test\r\n"))
            }
            Fault::RefuseCommandWithCode { text, code } => line
                .contains(&text.to_ascii_uppercase())
                .then(|| format!("{tag} NO [{code}] refused by the test\r\n")),
            _ => None,
        };
        if let Some(refusal) = refusal {
            stream
                .write_all(refusal.as_bytes())
                .await
                .map_err(|error| error.to_string())?;
            stream.flush().await.map_err(|error| error.to_string())?;
            return Ok(());
        }
    }
    for fault in faults {
        if let Fault::HoldOnce { text, hold } = fault {
            let key = format!("hold:{text}");
            let first = line.contains(&text.to_ascii_uppercase())
                && match shared.fired.lock() {
                    Ok(mut fired) if !fired.contains(&key) => {
                        fired.push(key);
                        true
                    }
                    _ => false,
                };
            if first {
                hold.hold().await;
            }
        }
    }
    for fault in faults {
        if let Fault::MalformedReplyOnce(text) = fault {
            let key = format!("malformed:{text}");
            let first = line.contains(&text.to_ascii_uppercase())
                && match shared.fired.lock() {
                    Ok(mut fired) if !fired.contains(&key) => {
                        fired.push(key);
                        true
                    }
                    _ => false,
                };
            if first {
                stream
                    .write_all(b"\xFF\xFEgarbage\r\n")
                    .await
                    .map_err(|error| error.to_string())?;
                stream.flush().await.map_err(|error| error.to_string())?;
                return Ok(());
            }
        }
    }
    for fault in faults {
        let (text, unreadable) = match fault {
            Fault::SearchWithoutAnswerOnce(text) => (text, false),
            Fault::EsearchUnreadableOnce(text) => (text, true),
            _ => continue,
        };
        let key = format!("search-unanswered:{unreadable}:{text}");
        let first = line.starts_with("UID SEARCH")
            && line.contains(&text.to_ascii_uppercase())
            && match shared.fired.lock() {
                Ok(mut fired) if !fired.contains(&key) => {
                    fired.push(key);
                    true
                }
                _ => false,
            };
        if first {
            let answer = if unreadable {
                format!("* ESEARCH (TAG \"{tag}\") UID ALL 3:\r\n")
            } else {
                String::new()
            };
            stream
                .write_all(format!("{answer}{tag} OK UID SEARCH completed\r\n").as_bytes())
                .await
                .map_err(|error| error.to_string())?;
            stream.flush().await.map_err(|error| error.to_string())?;
            return Ok(());
        }
    }
    let after_append = state.search_unanswered
        && line.starts_with("UID SEARCH")
        && faults.iter().any(|fault| {
            matches!(fault, Fault::SearchWithoutAnswerAfterAppend { text, .. }
                if line.contains(&text.to_ascii_uppercase()))
        });
    if after_append {
        state.search_unanswered = false;
        stream
            .write_all(format!("{tag} OK UID SEARCH completed\r\n").as_bytes())
            .await
            .map_err(|error| error.to_string())?;
        stream.flush().await.map_err(|error| error.to_string())?;
        return Ok(());
    }
    for fault in faults {
        match fault {
            Fault::Delay(duration) => tokio::time::sleep(*duration).await,
            Fault::DelayBodyFetch(duration) if fetches_body(&line) => {
                tokio::time::sleep(*duration).await;
            }
            _ => {}
        }
    }
    if faults.contains(&Fault::MalformedResponse) {
        stream
            .write_all(b"\xFF\xFEgarbage\r\n")
            .await
            .map_err(|error| error.to_string())?;
        stream.flush().await.map_err(|error| error.to_string())?;
        return Ok(());
    }
    // A UID command's answer is bytes (FETCH literals hold message bytes as
    // stored, #902); every other answer is text.
    let mut uid_reply: Option<Vec<u8>> = None;
    let text_response = match command.as_str() {
        "CAPABILITY" => {
            // IMAP4rev2 includes MOVE and UID EXPUNGE (RFC 9051 §1), so a server
            // without either speaks only IMAP4rev1; it keeps SPECIAL-USE through
            // LIST-EXTENDED (RFC 6154 §5.1).
            let mut caps = if quirks.contains(&Quirk::Imap4Rev2Only) {
                "IMAP4rev2".to_string()
            } else if quirks.contains(&Quirk::NoMove) || quirks.contains(&Quirk::NoUidplus) {
                "IMAP4rev1 LIST-EXTENDED".to_string()
            } else {
                "IMAP4rev2 IMAP4rev1".to_string()
            };
            if secure {
                caps.push_str(" AUTH=PLAIN");
                if shared.xoauth2_token.is_some() {
                    caps.push_str(" AUTH=XOAUTH2");
                }
            } else {
                // RFC 9051 §6.2.1 and §7.2.2: offer STARTTLS, refuse login.
                if !faults.contains(&Fault::NoStartTls) {
                    caps.push_str(" STARTTLS");
                }
                caps.push_str(" LOGINDISABLED");
            }
            if !quirks.contains(&Quirk::NoCondstore) {
                caps.push_str(" CONDSTORE");
            }
            // QRESYNC needs CONDSTORE (RFC 7162 §3.2).
            if !quirks.contains(&Quirk::NoQresync) && !quirks.contains(&Quirk::NoCondstore) {
                caps.push_str(" QRESYNC");
            }
            if !quirks.contains(&Quirk::NoSpecialUse) {
                caps.push_str(" SPECIAL-USE");
            }
            if shared.namespace.is_some() {
                caps.push_str(" NAMESPACE");
            }
            if !quirks.contains(&Quirk::NoUidplus) {
                caps.push_str(" UIDPLUS");
            }
            if !quirks.contains(&Quirk::NoIdle) {
                caps.push_str(" IDLE");
            }
            if !quirks.contains(&Quirk::NoMove) {
                caps.push_str(" MOVE");
            }
            if quirks.contains(&Quirk::GmailLabels) {
                caps.push_str(" X-GM-EXT-1");
            }
            format!("* CAPABILITY {caps}\r\n{tag} OK CAPABILITY completed\r\n")
        }
        "LOGIN" | "AUTHENTICATE" if state.logged_in => {
            format!("{tag} BAD already authenticated\r\n")
        }
        "LOGIN" => {
            let refusal = login_refusal(tag, &faults[..]);
            let found = match (parts.get(2), parts.get(3)) {
                (Some(name), Some(pass)) => account_index(shared, name.as_bytes(), pass.as_bytes()),
                _ => None,
            };
            if let Some(no) = refusal {
                no
            } else if found.is_some_and(|index| signed_out(shared, index)) {
                revoked(tag)
            } else if let Some(index) = found {
                log_in(shared, state, index).await;
                format!("{tag} OK LOGIN completed\r\n")
            } else {
                format!("{tag} NO authentication failed\r\n")
            }
        }
        "AUTHENTICATE"
            if parts
                .get(2)
                .is_some_and(|m| m.eq_ignore_ascii_case("XOAUTH2")) =>
        {
            let Some(expected) = shared.xoauth2_token.as_deref() else {
                return stream
                    .write_all(format!("{tag} NO unsupported mechanism\r\n").as_bytes())
                    .await
                    .map_err(|error| error.to_string());
            };
            stream
                .write_all(b"+ \r\n")
                .await
                .map_err(|error| error.to_string())?;
            stream.flush().await.map_err(|error| error.to_string())?;
            let mut response = [0u8; 2048];
            let read = stream
                .read(&mut response)
                .await
                .map_err(|error| error.to_string())?;
            let line = String::from_utf8_lossy(response.get(..read).unwrap_or_default());
            let decoded = decode_base64(line.trim()).unwrap_or_default();
            let want = format!("user={first_user}\x01auth=Bearer {expected}\x01\x01");
            if decoded == want.as_bytes()
                && !faults.contains(&Fault::RejectLogin)
                && !signed_out(shared, 0)
            {
                log_in(shared, state, 0).await;
                format!("{tag} OK AUTHENTICATE completed\r\n")
            } else {
                // {"status":"401","schemes":"Bearer","scope":"https://mail.google.com/"}
                stream
                    .write_all(b"+ eyJzdGF0dXMiOiI0MDEiLCJzY2hlbWVzIjoiQmVhcmVyIiwic2NvcGUiOiJodHRwczovL21haWwuZ29vZ2xlLmNvbS8ifQ==\r\n")
                    .await
                    .map_err(|error| error.to_string())?;
                stream.flush().await.map_err(|error| error.to_string())?;
                let mut empty = [0u8; 16];
                let _ = stream
                    .read(&mut empty)
                    .await
                    .map_err(|error| error.to_string())?;
                format!("{tag} NO [AUTHENTICATIONFAILED] Invalid credentials (Failure)\r\n")
            }
        }
        "AUTHENTICATE" => {
            if let Some(no) = login_refusal(tag, &faults[..]) {
                no
            } else {
                stream
                    .write_all(b"+ \r\n")
                    .await
                    .map_err(|error| error.to_string())?;
                stream.flush().await.map_err(|error| error.to_string())?;
                let mut response = [0u8; 1024];
                let read = stream
                    .read(&mut response)
                    .await
                    .map_err(|error| error.to_string())?;
                if read == 0 {
                    return Err("AUTHENTICATE PLAIN closed before challenge".into());
                }
                // RFC 4616: authzid NUL authcid NUL passwd, base64 encoded.
                let line = String::from_utf8_lossy(response.get(..read).unwrap_or_default());
                let decoded = decode_base64(line.trim()).unwrap_or_default();
                let mut fields = decoded.split(|byte| *byte == 0).skip(1);
                let found = match (fields.next(), fields.next()) {
                    (Some(name), Some(pass)) => account_index(shared, name, pass),
                    _ => None,
                };
                if found.is_some_and(|index| signed_out(shared, index)) {
                    revoked(tag)
                } else if let Some(index) = found {
                    log_in(shared, state, index).await;
                    format!("{tag} OK AUTHENTICATE completed\r\n")
                } else {
                    format!("{tag} NO [AUTHENTICATIONFAILED] authentication failed\r\n")
                }
            }
        }
        "LIST" => {
            let mut listed = vec!["INBOX".to_string()];
            listed.extend(
                mailbox
                    .folder_names()
                    .await
                    .into_iter()
                    .filter(|name| name != "INBOX"),
            );
            let mut output = String::new();
            let delim = shared.namespace.as_ref().map_or('/', |(_, d)| *d);
            for name in &shared.noselect {
                let quoted = name.replace('\\', "\\\\").replace('"', "\\\"");
                output.push_str(&format!(
                    "* LIST (\\HasChildren \\Noselect) \"{delim}\" \"{quoted}\"\r\n"
                ));
            }
            for name in &listed {
                let prefix = format!("{name}{delim}");
                let mut attributes = if listed.iter().any(|other| other.starts_with(&prefix)) {
                    "\\HasChildren".to_string()
                } else {
                    "\\HasNoChildren".to_string()
                };
                if !quirks.contains(&Quirk::NoSpecialUse) {
                    for (folder, attribute) in &shared.special_use {
                        if folder == name {
                            attributes.push(' ');
                            attributes.push_str(attribute);
                        }
                    }
                }
                let quoted = name.replace('\\', "\\\\").replace('"', "\\\"");
                output.push_str(&format!(
                    "* LIST ({attributes}) \"{delim}\" \"{quoted}\"\r\n"
                ));
            }
            if quirks.contains(&Quirk::GmailLabels)
                && !listed.iter().any(|n| n == "[Gmail]/All Mail")
            {
                output.push_str("* LIST (\\All) \"/\" \"[Gmail]/All Mail\"\r\n");
                output.push_str("* XLIST (\\HasNoChildren) \"/\" \"[Gmail]/All Mail\"\r\n");
            }
            output.push_str(&format!("{tag} OK LIST completed\r\n"));
            output
        }
        "SELECT" | "EXAMINE" => {
            let unquoted = unquote(parts.get(2).copied().unwrap_or("INBOX"));
            let folder = unquoted.as_str();
            shared.selected.lock().await.push(unquoted.clone());
            let params = parts.get(3..).unwrap_or_default().join(" ");
            let qresync = qresync_params(&params);
            let refused = if shared.noselect.iter().any(|n| n == folder) {
                Some(format!(
                    "{tag} NO [NONEXISTENT] Unknown Mailbox: {folder} (Failure)\r\n"
                ))
            } else if folder != "INBOX" && !mailbox.folder_names().await.iter().any(|n| n == folder)
            {
                Some(format!("{tag} NO [NONEXISTENT] no such folder\r\n"))
            } else if !params.is_empty() && (qresync.is_none() || !state.qresync) {
                // RFC 7162 §3.2.5: QRESYNC parameters need ENABLE first.
                Some(format!("{tag} BAD unexpected SELECT parameters\r\n"))
            } else {
                None
            };
            if let Some(reply) = refused {
                // RFC 9051 §6.3.2: a failed SELECT leaves no folder selected,
                // so the next one has nothing to report `[CLOSED]` for.
                state.selected = None;
                reply
            } else {
                // RFC 7162 §3.2.11: with QRESYNC enabled, closing the folder
                // selected before is reported as `* OK [CLOSED]` ahead of the
                // new folder's answers (#1624).
                let closing = state.qresync && state.selected.is_some();
                state.selected = Some(folder.to_string());
                state.view = Some(snapshot(mailbox, folder).await);
                let with_qresync = qresync.is_some();
                let reply = select_response(mailbox, quirks, folder, qresync, tag, &command).await;
                let reply = select_exists_fault(shared, faults, reply);
                let reply = select_uidnext_fault(shared, faults, reply);
                let reply = if with_qresync {
                    qresync_select_lines_fault(shared, faults, reply)
                } else {
                    reply
                };
                if closing {
                    format!(
                        "{}* OK [CLOSED] Previous mailbox closed\r\n{reply}",
                        before_closed_fault(shared, faults)
                    )
                } else {
                    reply
                }
            }
        }
        "UID" => {
            let folder = state.selected.as_deref().unwrap_or("INBOX");
            // Bytes: an 8-bit message must go out as stored (#902).
            uid_reply = Some(handle_uid_command(parts, mailbox, quirks, folder, state.id).await);
            String::new()
        }
        "ENABLE" => {
            // RFC 5161 §3.1: list only the extensions that were enabled.
            let can_qresync =
                !quirks.contains(&Quirk::NoQresync) && !quirks.contains(&Quirk::NoCondstore);
            let mut enabled = Vec::new();
            for wanted in parts.get(2..).unwrap_or_default() {
                let wanted = wanted.to_ascii_uppercase();
                let ok = match wanted.as_str() {
                    "QRESYNC" => can_qresync,
                    "CONDSTORE" => !quirks.contains(&Quirk::NoCondstore),
                    _ => false,
                };
                if ok {
                    if wanted == "QRESYNC" {
                        state.qresync = true;
                    }
                    enabled.push(wanted);
                }
            }
            let list: String = enabled.iter().map(|e| format!(" {e}")).collect();
            format!("* ENABLED{list}\r\n{tag} OK ENABLE completed\r\n")
        }
        "EXPUNGE" => {
            // A plain EXPUNGE removes every \Deleted message (RFC 9051 §6.4.3).
            let folder = state.selected.as_deref().unwrap_or("INBOX");
            mailbox.expunge_deleted(folder, |_| true).await;
            format!("{tag} OK EXPUNGE completed\r\n")
        }
        "CREATE" => {
            // RFC 9051 §6.3.4; an existing name is refused with ALREADYEXISTS.
            let name = parts.get(2).copied().unwrap_or("").trim_matches('"');
            if name.is_empty() {
                format!(
                    "{tag} BAD CREATE needs a name
"
                )
            } else if shared
                .namespace
                .as_ref()
                .is_some_and(|(prefix, _)| !prefix.is_empty() && !name.starts_with(prefix.as_str()))
            {
                // A Courier-style server only takes folders under its personal namespace (#940).
                format!("{tag} NO [CANNOT] folders go under the personal namespace\r\n")
            } else if name.eq_ignore_ascii_case("INBOX")
                || mailbox.folder_names().await.iter().any(|n| n == name)
            {
                format!(
                    "{tag} NO [ALREADYEXISTS] folder exists
"
                )
            } else {
                mailbox.create_folder(name).await;
                format!(
                    "{tag} OK CREATE completed
"
                )
            }
        }
        "RENAME" => {
            // RFC 9051 §6.3.6: children move with it; INBOX and an existing
            // target are refused.
            let old = parts.get(2).copied().unwrap_or("").trim_matches('"');
            let new = parts.get(3).copied().unwrap_or("").trim_matches('"');
            let names = mailbox.folder_names().await;
            if old.is_empty() || new.is_empty() {
                format!("{tag} BAD RENAME needs two names\r\n")
            } else if old.eq_ignore_ascii_case("INBOX") || !names.iter().any(|n| n == old) {
                format!("{tag} NO [NONEXISTENT] no such folder\r\n")
            } else if new.eq_ignore_ascii_case("INBOX") || names.iter().any(|n| n == new) {
                format!("{tag} NO [ALREADYEXISTS] folder exists\r\n")
            } else {
                let delim = shared.namespace.as_ref().map_or('/', |(_, d)| *d);
                mailbox.rename_folder_with(old, new, delim).await;
                format!("{tag} OK RENAME completed\r\n")
            }
        }
        "DELETE" => {
            // RFC 9051 §6.3.5.
            let name = parts.get(2).copied().unwrap_or("").trim_matches('"');
            if name.eq_ignore_ascii_case("INBOX") {
                format!("{tag} NO [CANNOT] the inbox can't be deleted\r\n")
            } else if !mailbox.folder_names().await.iter().any(|n| n == name) {
                format!("{tag} NO [NONEXISTENT] no such folder\r\n")
            } else {
                mailbox.delete_folder(name).await;
                format!("{tag} OK DELETE completed\r\n")
            }
        }
        "NAMESPACE" => {
            // RFC 2342 §5: only a personal namespace, if one was set.
            let personal = match &shared.namespace {
                Some((prefix, delim)) => format!("((\"{prefix}\" \"{delim}\"))"),
                None => "NIL".to_string(),
            };
            format!("* NAMESPACE {personal} NIL NIL\r\n{tag} OK NAMESPACE completed\r\n")
        }
        "NOOP" => "* 0 RECENT\r\n".to_string() + &format!("{tag} OK NOOP completed\r\n"),
        "LOGOUT" => {
            mailbox.connection_logged_out(state.id).await;
            // RFC 9051 §6.1.3: the server MUST send BYE before the tagged OK.
            if faults.contains(&Fault::CloseAfterLogoutBye) {
                stream
                    .write_all(b"* BYE Logging out\r\n")
                    .await
                    .map_err(|error| error.to_string())?;
                stream.flush().await.map_err(|error| error.to_string())?;
                // Close the connection before the tagged reply (#1625). Like
                // the other drop faults it ends the connection task with
                // `Err`, which the accept loop discards.
                return Err("closed after BYE".into());
            }
            format!("* BYE Logging out\r\n{tag} OK LOGOUT completed\r\n")
        }
        "APPEND" => {
            // `APPEND <folder> [(<flags>)] ["<date-time>"] {LITERAL}` (RFC
            // 9051 §6.3.12).
            let folder = parts
                .get(2)
                .copied()
                .unwrap_or("")
                .trim_matches('"')
                .to_string();
            let args: Vec<&str> = parts
                .iter()
                .skip(3)
                .take_while(|p| **p != "{LITERAL}")
                .copied()
                .collect();
            let date = args.iter().find(|p| p.starts_with('"'));
            let internal_date = date.map(|d| parse_date_time(d.trim_matches('"')));
            let flags: Vec<String> = args
                .iter()
                .filter(|p| !p.starts_with('"'))
                .map(|p| p.trim_matches(|c| c == '(' || c == ')').to_string())
                .filter(|p| !p.is_empty())
                .collect();
            let folder_uidvalidity = mailbox.folder_uidvalidity(&folder).await;
            match (state.literal.take(), internal_date) {
                (None, _) => format!("{tag} BAD APPEND needs a message\r\n"),
                (Some(_), Some(None)) => format!("{tag} BAD invalid date-time\r\n"),
                (Some(raw), internal_date) => match mailbox
                    .append_dated(
                        &folder,
                        if quirks.contains(&Quirk::RewriteBodyOnAppend) {
                            rewrite_body_on_append(&raw)
                        } else if quirks.contains(&Quirk::RewriteOnAppend) {
                            rewrite_on_append(&raw)
                        } else {
                            raw
                        },
                        flags,
                        internal_date.flatten(),
                    )
                    .await
                    .inspect(|_| arm_search_after_append(shared, faults, state))
                {
                    None => format!("{tag} NO [TRYCREATE] no such folder\r\n"),
                    Some(uid) if !quirks.contains(&Quirk::NoUidplus) => format!(
                        "{tag} OK [APPENDUID {folder_uidvalidity} {uid}] APPEND completed\r\n",
                    ),
                    Some(_) => format!("{tag} OK APPEND completed\r\n"),
                },
            }
        }
        "IDLE" => {
            if quirks.contains(&Quirk::NoIdle) {
                format!("{tag} BAD IDLE disabled\r\n")
            } else {
                let folder = state.selected.clone().unwrap_or_else(|| "INBOX".into());
                idle(stream, tag, shared, mailbox, &folder, &mut state.view).await?
            }
        }
        _ => format!("{tag} BAD unknown command\r\n"),
    };
    let response: Vec<u8> = uid_reply.unwrap_or_else(|| text_response.into_bytes());
    let response = mailbox.spoil_flags(response).await;
    if let Some(flood) = flood_fault(shared, faults, &line, &response) {
        stream
            .write_all(flood.as_bytes())
            .await
            .map_err(|error| error.to_string())?;
        // Flushed: a drop fault next closes the stream, which would lose
        // what's still buffered.
        stream.flush().await.map_err(|error| error.to_string())?;
    }
    if faults.contains(&Fault::DropMidResponse) {
        if let Some(split) = response.len().checked_div(2) {
            stream
                .write_all(response.get(..split).unwrap_or_default())
                .await
                .map_err(|error| error.to_string())?;
            // Close the connection with the response unfinished.
            return Err("dropped mid-response".into());
        }
    }
    for fault in faults {
        if let Fault::DropAfterCommands(limit) = fault {
            if count >= *limit {
                // Close the connection without answering this command.
                return Err("dropped after commands".into());
            }
        }
        if let Fault::DropAfterCommandOnce(text) = fault {
            if line.contains(&text.to_ascii_uppercase()) {
                let first = match shared.fired.lock() {
                    Ok(mut fired) if !fired.contains(text) => {
                        fired.push(text.clone());
                        true
                    }
                    _ => false,
                };
                if first {
                    // Carried out above; the reply never arrives.
                    return Err("dropped after the command".into());
                }
            }
        }
    }
    if faults.contains(&Fault::TempFailure) {
        stream
            .write_all(format!("{tag} NO temporary failure\r\n").as_bytes())
            .await
            .map_err(|error| error.to_string())?;
        stream.flush().await.map_err(|error| error.to_string())?;
        return Ok(());
    }
    if let Some((chunk, every)) = trickle_fault(shared, faults, &line) {
        for part in response.chunks(chunk.max(1)) {
            tokio::time::sleep(every).await;
            stream
                .write_all(part)
                .await
                .map_err(|error| error.to_string())?;
            stream.flush().await.map_err(|error| error.to_string())?;
        }
        return Ok(());
    }
    stream
        .write_all(&response)
        .await
        .map_err(|error| error.to_string())?;
    stream.flush().await.map_err(|error| error.to_string())
}

/// `Fault::TrickleOnce` for this command line, the first time only: the
/// chunk size and the pause before each chunk.
fn trickle_fault(
    shared: &Shared,
    faults: &[Fault],
    line: &str,
) -> Option<(usize, std::time::Duration)> {
    faults.iter().find_map(|fault| {
        let Fault::TrickleOnce { text, chunk, every } = fault else {
            return None;
        };
        let key = format!("trickle:{text}");
        let first = line.contains(&text.to_ascii_uppercase())
            && match shared.fired.lock() {
                Ok(mut fired) if !fired.contains(&key) => {
                    fired.push(key);
                    true
                }
                _ => false,
            };
        first.then_some((*chunk, *every))
    })
}

/// `IDLE` (RFC 2177): answers `+`, then reports deliveries (`EXISTS`),
/// expunges (`EXPUNGE`) and flag changes (`FETCH`) in `folder` as they
/// happen, until the client sends `DONE`. Changes since the connection's
/// `view` (what it was last told) come first. Returns the tagged reply.
async fn idle(
    stream: &mut (impl AsyncReadExt + AsyncWriteExt + Unpin),
    tag: &str,
    shared: &Shared,
    mailbox: &Mailbox,
    folder: &str,
    view: &mut Option<Vec<(u32, u64)>>,
) -> Result<String, String> {
    stream
        .write_all(b"+ idling\r\n")
        .await
        .map_err(|error| error.to_string())?;
    stream.flush().await.map_err(|error| error.to_string())?;
    // What the client knows: UIDs in sequence order, with mod-sequences.
    let mut known = match view.take() {
        Some(known) => known,
        None => snapshot(mailbox, folder).await,
    };
    let mut line = Vec::new();
    loop {
        // Register before looking, so no change slips between the two.
        let notified = mailbox.notify.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();
        let now = mailbox.messages(folder).await;
        let mut out = String::new();
        // RFC 9051 §7.5.1: each EXPUNGE renumbers the ones after it.
        let mut index = 0;
        while let Some((uid, _)) = known.get(index).copied() {
            if now.iter().any(|m| m.uid == uid) {
                index += 1;
            } else {
                out.push_str(&format!("* {} EXPUNGE\r\n", index + 1));
                known.remove(index);
            }
        }
        for (index, (uid, modseq)) in known.iter_mut().enumerate() {
            if let Some(message) = now.iter().find(|m| m.uid == *uid) {
                if message.modseq != *modseq {
                    *modseq = message.modseq;
                    out.push_str(&format!(
                        "* {} FETCH (UID {} FLAGS ({}))\r\n",
                        index + 1,
                        uid,
                        message.flags.join(" ")
                    ));
                }
            }
        }
        let before = known.len();
        for message in &now {
            if !known.iter().any(|(uid, _)| *uid == message.uid) {
                known.push((message.uid, message.modseq));
            }
        }
        if known.len() != before {
            out.push_str(&format!("* {} EXISTS\r\n", known.len()));
        }
        if !out.is_empty() {
            stream
                .write_all(out.as_bytes())
                .await
                .map_err(|error| error.to_string())?;
            stream.flush().await.map_err(|error| error.to_string())?;
        }
        let mut byte = [0u8; 1];
        tokio::select! {
            () = &mut notified => {}
            read = stream.read(&mut byte) => match read {
                Ok(1) => {
                    line.push(byte[0]);
                    if line.ends_with(b"\r\n") {
                        let done = line.trim_ascii().eq_ignore_ascii_case(b"DONE");
                        shared.received.lock().await.push(
                            String::from_utf8_lossy(line.trim_ascii()).to_ascii_uppercase(),
                        );
                        *view = Some(known);
                        return Ok(if done {
                            format!("{tag} OK IDLE terminated\r\n")
                        } else {
                            format!("{tag} BAD expected DONE\r\n")
                        });
                    }
                }
                _ => return Err("connection closed during IDLE".into()),
            },
        }
    }
}

/// The folder's UIDs in sequence order, with their mod-sequences.
async fn snapshot(mailbox: &Mailbox, folder: &str) -> Vec<(u32, u64)> {
    mailbox
        .messages(folder)
        .await
        .iter()
        .map(|m| (m.uid, m.modseq))
        .collect()
}

/// `(QRESYNC (uidvalidity modseq [known-uids]))` (RFC 7162 §3.2.5) from
/// the text after the folder name.
struct QresyncParams {
    uidvalidity: u32,
    modseq: u64,
    known: Option<String>,
}

fn qresync_params(text: &str) -> Option<QresyncParams> {
    let inner = text.trim().strip_prefix('(')?.strip_suffix(')')?.trim();
    let keyword = inner.get(..7)?;
    if !keyword.eq_ignore_ascii_case("QRESYNC") {
        return None;
    }
    let inner = inner.get(7..)?.trim();
    let inner = inner.strip_prefix('(')?.strip_suffix(')')?;
    let mut words = inner.split_whitespace();
    let uidvalidity = words.next()?.parse().ok()?;
    let modseq = words.next()?.parse().ok()?;
    let known = words.next().map(str::to_string);
    Some(QresyncParams {
        uidvalidity,
        modseq,
        known,
    })
}

/// The extra untagged responses [`Fault::FloodBeforeTaggedOnce`] sends
/// before `response`, the answer to `line` (upper-cased), the first time it
/// matches.
fn flood_fault(shared: &Shared, faults: &[Fault], line: &str, response: &[u8]) -> Option<String> {
    faults.iter().find_map(|fault| {
        let Fault::FloodBeforeTaggedOnce { text, count, flags } = fault else {
            return None;
        };
        if !line.contains(&text.to_ascii_uppercase()) {
            return None;
        }
        // A key no command text can match (the other once-faults record theirs).
        let key = format!("\0flood:{text}");
        match shared.fired.lock() {
            Ok(mut fired) if !fired.contains(&key) => fired.push(key),
            _ => return None,
        }
        let one = if *flags == 0 {
            "* OK padding\r\n".to_string()
        } else {
            let keywords: Vec<String> = (0..*flags).map(|n| format!("$pad{n}")).collect();
            format!("* 1 FETCH (FLAGS ({}))\r\n", keywords.join(" "))
        };
        let usual = response
            .split(|b| *b == b'\n')
            .filter(|l| l.starts_with(b"* "))
            .count();
        Some(one.repeat(count.saturating_sub(usual)))
    })
}

/// An APPEND stored a message on this connection: while the server's
/// [`Fault::SearchWithoutAnswerAfterAppend`] has arms left, the
/// connection's next matching search goes unanswered.
fn arm_search_after_append(shared: &Shared, faults: &[Fault], state: &mut ConnState) {
    let Some(times) = faults.iter().find_map(|fault| match fault {
        Fault::SearchWithoutAnswerAfterAppend { times, .. } => Some(*times),
        _ => None,
    }) else {
        return;
    };
    let armed = shared.appends_armed.fetch_add(1, Ordering::SeqCst) < times;
    if armed {
        state.search_unanswered = true;
    }
}

/// Applies [`Fault::SelectExistsOnce`] to a successful SELECT's `reply`,
/// whose first line is the EXISTS count.
fn select_exists_fault(shared: &Shared, faults: &[Fault], reply: String) -> String {
    let Some(Fault::SelectExistsOnce(text)) = faults
        .iter()
        .find(|f| matches!(f, Fault::SelectExistsOnce(_)))
    else {
        return reply;
    };
    // A key no command text can match (the other once-faults record theirs).
    let key = "\0select-exists".to_string();
    let first = match shared.fired.lock() {
        Ok(mut fired) if !fired.contains(&key) => {
            fired.push(key);
            true
        }
        _ => false,
    };
    let Some((_, rest)) = reply.split_once("\r\n").filter(|_| first) else {
        return reply;
    };
    match text {
        Some(text) => format!("* {text} EXISTS\r\n{rest}"),
        None => rest.to_string(),
    }
}

/// Applies [`Fault::SelectUidnextOnce`] to a successful SELECT's `reply`.
fn select_uidnext_fault(shared: &Shared, faults: &[Fault], reply: String) -> String {
    let Some(Fault::SelectUidnextOnce(value)) = faults
        .iter()
        .find(|f| matches!(f, Fault::SelectUidnextOnce(_)))
    else {
        return reply;
    };
    const OPEN: &str = "* OK [UIDNEXT ";
    let Some(at) = reply.find(OPEN).map(|at| at + OPEN.len()) else {
        return reply;
    };
    let Some(len) = reply[at..].find(']') else {
        return reply;
    };
    // A key no command text can match (the other once-faults record theirs).
    let key = "\0select-uidnext".to_string();
    match shared.fired.lock() {
        Ok(mut fired) if !fired.contains(&key) => fired.push(key),
        _ => return reply,
    }
    format!("{}{value}{}", &reply[..at], &reply[at + len..])
}

/// Applies [`Fault::QresyncSelectLinesOnce`] to a successful QRESYNC
/// SELECT's `reply`: its lines go just before the tagged line, the last one.
fn qresync_select_lines_fault(shared: &Shared, faults: &[Fault], reply: String) -> String {
    let Some(Fault::QresyncSelectLinesOnce(lines)) = faults
        .iter()
        .find(|f| matches!(f, Fault::QresyncSelectLinesOnce(_)))
    else {
        return reply;
    };
    let body = reply.strip_suffix("\r\n").unwrap_or(&reply);
    let at = body.rfind("\r\n").map_or(0, |at| at + 2);
    // A key no command text can match (the other once-faults record theirs).
    let key = "\0qresync-select-lines".to_string();
    match shared.fired.lock() {
        Ok(mut fired) if !fired.contains(&key) => fired.push(key),
        _ => return reply,
    }
    format!("{}{lines}{}", &reply[..at], &reply[at..])
}

/// The lines of [`Fault::BeforeClosedOnce`] the first time a SELECT closes
/// another folder, and nothing after that.
fn before_closed_fault(shared: &Shared, faults: &[Fault]) -> String {
    let Ok(mut fired) = shared.fired.lock() else {
        return String::new();
    };
    // Several of them fire in the order given, one per closing SELECT.
    for fault in faults {
        if let Fault::BeforeClosedOnce(lines) = fault {
            // A key no command text can match (the other once-faults record
            // theirs).
            let key = format!("\0before-closed\0{lines}");
            if !fired.contains(&key) {
                fired.push(key);
                return lines.clone();
            }
        }
    }
    String::new()
}

async fn select_response(
    mailbox: &Mailbox,
    quirks: &[Quirk],
    folder: &str,
    qresync: Option<QresyncParams>,
    tag: &str,
    command: &str,
) -> String {
    let count = mailbox.exists(folder).await;
    let uidvalidity = mailbox.folder_uidvalidity(folder).await;
    let mut out = format!(
        "* {count} EXISTS\r\n* OK [UIDVALIDITY {uidvalidity}]\r\n* OK [UIDNEXT {}]\r\n",
        mailbox.selected_uidnext(folder).await
    );
    if quirks.contains(&Quirk::HugeFlagsLine) {
        out.push_str("* FLAGS (\\Seen \\Answered \\Flagged \\Deleted \\Draft");
        for i in 0..8_000 {
            out.push_str(&format!(" $kw{i:08}"));
        }
        out.push_str(")\r\n");
    }
    // RFC 9051 §7.1: `\*` means new keywords can be stored permanently.
    if quirks.contains(&Quirk::NoCustomKeywords)
        || quirks.contains(&Quirk::SessionOnlyKeywords)
        || mailbox.is_session_only(folder).await
    {
        out.push_str("* OK [PERMANENTFLAGS (\\Seen \\Answered \\Flagged \\Deleted \\Draft)]\r\n");
    } else {
        out.push_str(
            "* OK [PERMANENTFLAGS (\\Seen \\Answered \\Flagged \\Deleted \\Draft \\*)]\r\n",
        );
    }
    if quirks.contains(&Quirk::NoCondstore) {
        return out + &format!("{tag} OK {command} completed\r\n");
    }
    let highest = mailbox.highest_modseq(folder).await;
    match highest {
        // RFC 7162 §3.1.2.1 and §3.1.2.2.
        Some(highest) => out.push_str(&format!("* OK [HIGHESTMODSEQ {highest}]\r\n")),
        None => out.push_str("* OK [NOMODSEQ]\r\n"),
    }
    // RFC 7162 §3.2.5.2: changes only when UIDVALIDITY still matches.
    if let (Some(params), Some(_)) = (qresync, highest) {
        if params.uidvalidity == uidvalidity {
            let max = mailbox.uidnext(folder).await.saturating_sub(1);
            let known = |uid: u32| {
                params
                    .known
                    .as_deref()
                    .is_none_or(|set| in_uid_set(set, uid, max))
            };
            let changes = mailbox.changes_since(folder, params.modseq, known).await;
            if !changes.vanished.is_empty() {
                let list: Vec<String> = changes.vanished.iter().map(u32::to_string).collect();
                out.push_str(&format!("* VANISHED (EARLIER) {}\r\n", list.join(",")));
            }
            for (seq, message) in changes.changed {
                out.push_str(&format!(
                    "* {seq} FETCH (UID {} FLAGS ({}) MODSEQ ({}))\r\n",
                    message.uid,
                    message.flags.join(" "),
                    message.modseq
                ));
            }
        }
    }
    out + &format!("{tag} OK {command} completed\r\n")
}

/// Whether a command line (upper-cased, without its tag) is a `FETCH` or
/// `UID FETCH` that asks for message bytes beyond the header (#3002): a
/// `BODY[`, `BODY.PEEK[`, `BINARY[` or `BINARY.PEEK[` item whose section
/// doesn't start with `HEADER` (RFC 9051 §6.4.5), or `RFC822` or
/// `RFC822.TEXT` (RFC 3501 §6.4.5). `BINARY.SIZE`, `RFC822.SIZE` and
/// `RFC822.HEADER` carry no body bytes.
pub(crate) fn fetches_body(line: &str) -> bool {
    let Some(items) = line
        .strip_prefix("FETCH ")
        .or_else(|| line.strip_prefix("UID FETCH "))
    else {
        return false;
    };
    let section_item = ["BODY[", "BODY.PEEK[", "BINARY[", "BINARY.PEEK["]
        .iter()
        .any(|item| {
            items.match_indices(item).any(|(at, found)| {
                // `BODY[` must start an item, not end `X-BODY[`.
                let starts_item = items
                    .get(..at)
                    .and_then(|before| before.chars().last())
                    .is_none_or(|c| c == ' ' || c == '(');
                let section = items.get(at.saturating_add(found.len())..).unwrap_or("");
                starts_item && !section.starts_with("HEADER")
            })
        });
    section_item
        || items
            .split([' ', '(', ')'])
            .any(|token| token == "RFC822" || token == "RFC822.TEXT")
}

/// Decodes standard base64 (RFC 4648 §4); `None` if it is not valid.
fn decode_base64(text: &str) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    let mut acc: u32 = 0;
    let mut bits = 0;
    for byte in text.bytes().filter(|byte| *byte != b'=') {
        let value = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        };
        acc = ((acc << 6) | u32::from(value)) & 0xFFFF;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push(((acc >> bits) & 0xFF) as u8);
        }
    }
    Some(out)
}

/// Parses an IMAP set such as `1:5,9,12:*` against the UIDs present.
/// Whether `token` is a sequence set such as `1:4096`, `4097:*` or `3,5`.
fn is_sequence_set(token: &str) -> bool {
    !token.is_empty()
        && token
            .bytes()
            .all(|b| b.is_ascii_digit() || b == b':' || b == b',' || b == b'*')
}

fn in_uid_set(set: &str, uid: u32, max: u32) -> bool {
    set.split(',').any(|item| {
        let bound = |text: &str| {
            if text == "*" {
                Some(max)
            } else {
                text.parse::<u32>().ok()
            }
        };
        match item.split_once(':') {
            Some((a, b)) => match (bound(a), bound(b)) {
                (Some(a), Some(b)) => (a.min(b)..=a.max(b)).contains(&uid),
                _ => false,
            },
            None => bound(item) == Some(uid),
        }
    })
}

/// Whether message `m` matches every search key in `keys` (TEXT, FROM, TO,
/// SUBJECT with one-word values; KEYWORD; UNSEEN; FLAGGED). Case-insensitive
/// substring matches, like most servers.
fn search_keys_match(m: &crate::mailbox::Message, keys: &[&str]) -> bool {
    let text = String::from_utf8_lossy(&m.raw).to_lowercase();
    let mut i = 0;
    while let Some(key) = keys.get(i) {
        let value = keys.get(i + 1).map(|v| v.trim_matches('"').to_lowercase());
        let ok = match key.to_ascii_uppercase().as_str() {
            "TEXT" => value.as_ref().is_some_and(|v| text.contains(v.as_str())),
            "FROM" => value
                .as_ref()
                .is_some_and(|v| header_contains(&m.raw, "From", v)),
            "TO" => value
                .as_ref()
                .is_some_and(|v| header_contains(&m.raw, "To", v)),
            "SUBJECT" => value
                .as_ref()
                .is_some_and(|v| header_contains(&m.raw, "Subject", v)),
            "UNSEEN" => {
                i += 1;
                if m.flags.iter().any(|f| f == "\\Seen") {
                    return false;
                }
                continue;
            }
            "FLAGGED" => {
                i += 1;
                if !m.flags.iter().any(|f| f == "\\Flagged") {
                    return false;
                }
                continue;
            }
            // RFC 9051 §6.4.4: a keyword, matched without case.
            "KEYWORD" => value
                .as_ref()
                .is_some_and(|v| m.flags.iter().any(|f| f.eq_ignore_ascii_case(v))),
            _ => false,
        };
        if !ok {
            return false;
        }
        i += 2;
    }
    true
}

/// The size of a synchronizing literal `{n}` that ends a command line.
fn literal_size(line: &[u8]) -> Option<usize> {
    let text = std::str::from_utf8(line).ok()?.strip_suffix("\r\n")?;
    let open = text.rfind('{')?;
    text.get(open + 1..)?.strip_suffix('}')?.parse().ok()
}

/// Whether the message has header `name` containing `value`, both compared
/// ignoring case. Lines end in CRLF or a bare LF ([`header_lines`], #1469).
fn header_contains(raw: &[u8], name: &str, value: &str) -> bool {
    let value = value.to_ascii_lowercase();
    header_lines(raw)
        .map(String::from_utf8_lossy)
        .filter_map(|line| {
            line.split_once(':')
                .map(|(n, v)| (n.to_owned(), v.to_owned()))
        })
        .any(|(n, v)| {
            n.trim().eq_ignore_ascii_case(name) && v.to_ascii_lowercase().contains(&value)
        })
}

fn quoted(text: &str) -> String {
    text.replace('\\', "\\\\").replace('"', "\\\"")
}

/// The header block's lines, as the bytes stored (no CRLF), up to the blank
/// line.
fn header_lines(raw: &[u8]) -> impl Iterator<Item = &[u8]> {
    raw.split(|b| *b == b'\n')
        .map(|line| line.strip_suffix(b"\r").unwrap_or(line))
        .take_while(|line| !line.is_empty())
}

/// A header line's name, upper-cased (names are ASCII, RFC 5322 §2.2).
fn header_name(line: &[u8]) -> String {
    let name = line.split(|b| *b == b':').next().unwrap_or_default();
    String::from_utf8_lossy(name).trim().to_ascii_uppercase()
}

/// The header lines the client asked for with `HEADER.FIELDS`, as the bytes
/// stored: an 8-bit header comes back unchanged (#902).
fn header_fields(raw: &[u8], wanted: &[&str]) -> Vec<u8> {
    let mut out = Vec::new();
    for line in header_lines(raw) {
        if wanted.contains(&header_name(line).as_str()) {
            out.extend_from_slice(line);
            out.extend_from_slice(b"\r\n");
        }
    }
    out.extend_from_slice(b"\r\n");
    out
}

/// [`header_value`] as the bytes stored, unfolded and trimmed, with CR, LF
/// and NUL removed (#902).
fn header_value_bytes(raw: &[u8], name: &str) -> Option<Vec<u8>> {
    let mut found: Option<Vec<u8>> = None;
    for line in header_lines(raw) {
        if line.first().is_some_and(|b| *b == b' ' || *b == b'\t') {
            if let Some(value) = found.as_mut() {
                value.push(b' ');
                value.extend_from_slice(line.trim_ascii());
            }
            continue;
        }
        if found.is_some() {
            break;
        }
        if let Some(colon) = line.iter().position(|b| *b == b':') {
            if header_name(line) == name.to_ascii_uppercase() {
                found = Some(
                    line.get(colon + 1..)
                        .unwrap_or_default()
                        .trim_ascii()
                        .to_vec(),
                );
            }
        }
    }
    found
        .map(|v| {
            v.into_iter()
                .filter(|b| !matches!(b, b'\r' | b'\n' | 0))
                .collect::<Vec<u8>>()
        })
        .map(|v| v.trim_ascii().to_vec())
        .filter(|v| !v.is_empty())
}

/// The first `name` header of `raw`, unfolded (RFC 5322 §2.2.3) and
/// trimmed, with CR, LF and NUL removed; `None` when absent or empty. Lines
/// end in CRLF or a bare LF, as [`header_lines`] reads them: on a bare-LF
/// message, splitting on CRLF only made the whole block one line, so the
/// first header's value ran into every other header (#1469).
fn header_value(raw: &[u8], name: &str) -> Option<String> {
    header_value_bytes(raw, name).map(|v| String::from_utf8_lossy(&v).trim().to_string())
}

/// RFC 9051 §4.5 nstring: `NIL`, a quoted string, or for 8-bit bytes a
/// literal (`{n}` then the bytes as stored, #902), since a quoted string may
/// only hold 7-bit text without UTF8=ACCEPT (§4.3), as a real server sends it.
fn nstring(value: Option<&[u8]>) -> Vec<u8> {
    match value {
        None => b"NIL".to_vec(),
        Some(v) if !v.is_ascii() => {
            let mut out = format!("{{{}}}\r\n", v.len()).into_bytes();
            out.extend_from_slice(v);
            out
        }
        Some(v) => format!("\"{}\"", quoted(&String::from_utf8_lossy(v))).into_bytes(),
    }
}

/// [`nstring`] for text: lossless, since the input is already UTF-8.
fn nstring_text(value: Option<&str>) -> String {
    String::from_utf8_lossy(&nstring(value.map(str::as_bytes))).into_owned()
}

/// Splits an address list at commas outside quotes, angle brackets and
/// comments, and drops RFC 5322 §3.4 group syntax (`name: a, b;`).
fn split_addresses(value: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let mut current = String::new();
    let (mut in_quote, mut escaped, mut angle, mut comment) = (false, false, 0u32, 0u32);
    for c in value.chars() {
        if escaped {
            escaped = false;
            current.push(c);
            continue;
        }
        match c {
            '\\' if in_quote || comment > 0 => escaped = true,
            '"' if comment == 0 => in_quote = !in_quote,
            '<' if !in_quote && comment == 0 => angle = angle.saturating_add(1),
            '>' if !in_quote && comment == 0 => angle = angle.saturating_sub(1),
            '(' if !in_quote => comment = comment.saturating_add(1),
            ')' if !in_quote => comment = comment.saturating_sub(1),
            // A group's display name ends at ':'; its members follow.
            ':' if !in_quote && angle == 0 && comment == 0 => {
                current.clear();
                continue;
            }
            ',' | ';' if !in_quote && angle == 0 && comment == 0 => {
                parts.push(std::mem::take(&mut current));
                continue;
            }
            _ => {}
        }
        current.push(c);
    }
    parts.push(current);
    parts
        .into_iter()
        .map(|p| p.trim().to_string())
        .filter(|p| !p.is_empty())
        .collect()
}

/// `text` without its `(comments)`, trimmed. Inside a quoted string,
/// parentheses are plain text (RFC 5322 §3.2.4), so they're kept there.
fn without_comments(text: &str) -> String {
    let (mut depth, mut in_quote, mut escaped) = (0u32, false, false);
    let mut out = String::new();
    for c in text.chars() {
        if escaped {
            escaped = false;
            if depth == 0 {
                out.push(c);
            }
            continue;
        }
        match c {
            '\\' if in_quote || depth > 0 => {
                escaped = true;
                if depth == 0 {
                    out.push(c);
                }
                continue;
            }
            '"' if depth == 0 => in_quote = !in_quote,
            '(' if !in_quote => {
                depth = depth.saturating_add(1);
                continue;
            }
            ')' if !in_quote && depth > 0 => {
                depth = depth.saturating_sub(1);
                continue;
            }
            _ => {}
        }
        if depth == 0 {
            out.push(c);
        }
    }
    out.trim().to_string()
}

/// The byte offsets of the angle-addr `<...>` in a name-addr: the last `<`
/// outside quotes and comments, and the last `>` after it.
fn angle_addr(entry: &str) -> Option<(usize, usize)> {
    let (mut in_quote, mut escaped, mut comment) = (false, false, 0u32);
    let mut open = None;
    for (i, c) in entry.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        match c {
            '\\' if in_quote || comment > 0 => escaped = true,
            '"' if comment == 0 => in_quote = !in_quote,
            '(' if !in_quote => comment = comment.saturating_add(1),
            ')' if !in_quote => comment = comment.saturating_sub(1),
            '<' if !in_quote && comment == 0 => open = Some(i),
            _ => {}
        }
    }
    let open = open?;
    let close = entry.rfind('>').filter(|close| *close > open)?;
    Some((open, close))
}

/// A display name with its surrounding quotes removed and every
/// quoted-pair (`\x`, RFC 5322 §3.2.1) unescaped.
fn unquoted(name: &str) -> String {
    let Some(inner) = name.strip_prefix('"').and_then(|n| n.strip_suffix('"')) else {
        return name.to_string();
    };
    let mut out = String::new();
    let mut escaped = false;
    for c in inner.chars() {
        if escaped || c != '\\' {
            out.push(c);
            escaped = false;
        } else {
            escaped = true;
        }
    }
    out.trim().to_string()
}

/// One envelope address, `(name NIL mailbox host)` (RFC 9051 §7.5.2), from
/// `Name <local@host>`, `"Name" <local@host>` or a bare `local@host`.
/// `None` for an empty `<>`. A missing mailbox or host gets a placeholder,
/// as Dovecot does, since a NIL host would mark a group (§7.5.2).
fn envelope_address(entry: &str) -> Option<String> {
    let (name, address) = match angle_addr(entry) {
        Some((open, close)) => (
            entry.get(..open).map(without_comments).unwrap_or_default(),
            entry
                .get(open + 1..close)
                .unwrap_or_default()
                .trim()
                .to_string(),
        ),
        None => (String::new(), without_comments(entry)),
    };
    let name = unquoted(&name);
    if address.is_empty() && name.is_empty() {
        return None;
    }
    let (mailbox, host) = match address.rsplit_once('@') {
        Some((local, host)) => (local.to_string(), host.to_string()),
        None => (address, String::new()),
    };
    let or = |value: String, placeholder: &str| {
        if value.is_empty() {
            placeholder.to_string()
        } else {
            value
        }
    };
    Some(format!(
        "({} NIL {} {})",
        nstring_text(Some(name.as_str()).filter(|n| !n.is_empty())),
        nstring_text(Some(or(mailbox, "MISSING_MAILBOX").as_str())),
        nstring_text(Some(or(host, "MISSING_DOMAIN").as_str()))
    ))
}

/// An envelope address list, `((...)(...))`, or `NIL` when the header is
/// absent or names nobody.
fn envelope_addresses(value: Option<&str>) -> String {
    let list: Vec<String> = value
        .map(split_addresses)
        .unwrap_or_default()
        .iter()
        .filter_map(|entry| envelope_address(entry))
        .collect();
    if list.is_empty() {
        "NIL".to_string()
    } else {
        format!("({})", list.concat())
    }
}

/// The message's `ENVELOPE` (RFC 9051 §7.5.2), built from its own headers
/// as a real server does: date, subject, from, sender, reply-to, to, cc,
/// bcc, in-reply-to, message-id. Values are sent as written (encoded words
/// stay encoded). Sender and Reply-To default to From when absent. A
/// message without a Message-ID gets `<folder.uid@example.org>`, stable and
/// different in every folder (#416).
fn envelope(raw: &[u8], folder: &str, uid: u32) -> Vec<u8> {
    let field = |name: &str| header_value(raw, name);
    // Date, Subject and the ids as the bytes stored (#902); addresses are
    // parsed from text (RFC 5322 addresses are 7-bit without RFC 6532).
    let bytes = |name: &str| header_value_bytes(raw, name);
    let from = field("From");
    let sender = field("Sender").or_else(|| from.clone());
    let reply_to = field("Reply-To").or_else(|| from.clone());
    let message_id = field("Message-ID").unwrap_or_else(|| {
        let folder: String = folder
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
            .collect();
        format!("<{folder}.{uid}@example.org>")
    });
    let mut out = b"(".to_vec();
    let parts: [Vec<u8>; 10] = [
        nstring(bytes("Date").as_deref()),
        nstring(bytes("Subject").as_deref()),
        envelope_addresses(from.as_deref()).into_bytes(),
        envelope_addresses(sender.as_deref()).into_bytes(),
        envelope_addresses(reply_to.as_deref()).into_bytes(),
        envelope_addresses(field("To").as_deref()).into_bytes(),
        envelope_addresses(field("Cc").as_deref()).into_bytes(),
        envelope_addresses(field("Bcc").as_deref()).into_bytes(),
        nstring(bytes("In-Reply-To").as_deref()),
        nstring(Some(message_id.as_bytes())),
    ];
    for (n, part) in parts.iter().enumerate() {
        if n > 0 {
            out.push(b' ');
        }
        out.extend_from_slice(part);
    }
    out.push(b')');
    out
}

fn body_structure(raw: &[u8]) -> String {
    let text = String::from_utf8_lossy(raw);
    if let Some((_, after)) = text.split_once("Content-Disposition: attachment") {
        // The attachment's own quoted `filename`, as a server reports it
        // (#1441); `a.pdf` when it has none.
        let name = after
            .split_once("filename=\"")
            .and_then(|(_, rest)| rest.split_once('"'))
            .map_or("a.pdf", |(name, _)| name);
        format!(
            "BODYSTRUCTURE ((\"TEXT\" \"PLAIN\" (\"CHARSET\" \"UTF-8\") NIL NIL \"7BIT\" 4 1)(\"APPLICATION\" \"PDF\" (\"NAME\" \"{0}\") NIL NIL \"BASE64\" 8 NIL (\"ATTACHMENT\" (\"FILENAME\" \"{0}\")) NIL) \"MIXED\")",
            quoted(name)
        )
    } else if content_type(raw).0 == "MULTIPART" {
        // Its real tree, part by part, so a text-only download (#2052) asks
        // for the part numbers a real server gives.
        format!("BODYSTRUCTURE {}", mime_structure(raw, 0))
    } else {
        // The message's own charset and transfer encoding, as a real server
        // reports them (#902): 8-bit Latin-1 mail is `ISO-8859-1`, `8BIT`.
        let charset = header_value(raw, "Content-Type")
            .and_then(|ct| {
                ct.split(';').find_map(|p| {
                    let (k, v) = p.split_once('=')?;
                    k.trim()
                        .eq_ignore_ascii_case("charset")
                        .then(|| v.trim().trim_matches('"').to_ascii_uppercase())
                })
            })
            .unwrap_or_else(|| "UTF-8".into());
        let encoding = header_value(raw, "Content-Transfer-Encoding")
            .map(|e| e.trim().to_ascii_uppercase())
            .unwrap_or_else(|| "7BIT".into());
        let (kind, subtype, _) = content_type(raw);
        let lines = if kind == "TEXT" { " 1" } else { "" };
        format!(
            "BODYSTRUCTURE (\"{}\" \"{}\" (\"CHARSET\" \"{}\") NIL NIL \"{}\" {}{lines})",
            quoted(&kind),
            quoted(&subtype),
            quoted(&charset),
            quoted(&encoding),
            raw.len()
        )
    }
}

/// An entity's header block and body: split at the first blank line.
fn split_entity(raw: &[u8]) -> (&[u8], &[u8]) {
    for (gap, len) in [(&b"\r\n\r\n"[..], 4), (&b"\n\n"[..], 2)] {
        if let Some(at) = raw.windows(len).position(|w| w == gap) {
            return (
                raw.get(..at).unwrap_or_default(),
                raw.get(at + len..).unwrap_or_default(),
            );
        }
    }
    if raw.starts_with(b"\r\n") || raw.starts_with(b"\n") {
        let skip = if raw.starts_with(b"\r\n") { 2 } else { 1 };
        return (&[], raw.get(skip..).unwrap_or_default());
    }
    (raw, &[])
}

/// An entity's `Content-Type`: type and subtype upper-cased (`TEXT`,
/// `PLAIN` when it has none, RFC 2045 §5.2) and its parameters, keys
/// lower-cased, values unquoted. A test's fixtures only: `;` inside a
/// quoted value isn't handled.
fn content_type(raw: &[u8]) -> (String, String, Vec<(String, String)>) {
    let (header, _) = split_entity(raw);
    let Some(value) = header_value(header, "Content-Type") else {
        return ("TEXT".into(), "PLAIN".into(), Vec::new());
    };
    let mut pieces = value.split(';');
    let (kind, subtype) = pieces
        .next()
        .and_then(|t| t.trim().split_once('/'))
        .map_or(("TEXT".into(), "PLAIN".into()), |(k, s)| {
            (k.trim().to_ascii_uppercase(), s.trim().to_ascii_uppercase())
        });
    (kind, subtype, params(pieces))
}

/// `k=v` pieces as parameters, keys lower-cased, values unquoted.
fn params<'a>(pieces: impl Iterator<Item = &'a str>) -> Vec<(String, String)> {
    pieces
        .filter_map(|p| {
            let (k, v) = p.split_once('=')?;
            Some((
                k.trim().to_ascii_lowercase(),
                v.trim().trim_matches('"').to_string(),
            ))
        })
        .collect()
}

/// A BODYSTRUCTURE parameter list (RFC 9051 §9 `body-fld-param`).
fn param_list(params: &[(String, String)]) -> String {
    if params.is_empty() {
        return "NIL".into();
    }
    let pairs: Vec<String> = params
        .iter()
        .map(|(k, v)| format!("\"{}\" \"{}\"", quoted(&k.to_ascii_uppercase()), quoted(v)))
        .collect();
    format!("({})", pairs.join(" "))
}

/// The parts of a multipart body (RFC 2046 §5.1.1): what lies between its
/// `--boundary` lines, the line break before each one belonging to it.
fn mime_children<'a>(body: &'a [u8], boundary: &str) -> Vec<&'a [u8]> {
    let open = format!("--{boundary}");
    let close = format!("--{boundary}--");
    let mut out = Vec::new();
    let mut start: Option<usize> = None;
    let mut pos = 0usize;
    while pos < body.len() {
        let rest = body.get(pos..).unwrap_or_default();
        let end = rest
            .iter()
            .position(|b| *b == b'\n')
            .map_or(body.len(), |i| pos + i);
        let line = body.get(pos..end).unwrap_or_default();
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        let is_close = line == close.as_bytes();
        if is_close || line == open.as_bytes() {
            if let Some(from) = start {
                let before = body.get(..pos).unwrap_or_default();
                let before = before.strip_suffix(b"\n").unwrap_or(before);
                let before = before.strip_suffix(b"\r").unwrap_or(before);
                out.push(body.get(from..before.len().max(from)).unwrap_or_default());
            }
            if is_close {
                return out;
            }
            start = Some((end + 1).min(body.len()));
        }
        pos = end + 1;
    }
    if let Some(from) = start {
        out.push(body.get(from..).unwrap_or_default());
    }
    out
}

/// A multipart's parts, if `raw` is a multipart with a boundary.
fn multipart_children(raw: &[u8]) -> Option<(String, Vec<&[u8]>)> {
    let (kind, subtype, params) = content_type(raw);
    if kind != "MULTIPART" {
        return None;
    }
    let boundary = params.iter().find(|(k, _)| k == "boundary")?.1.clone();
    let parts = mime_children(split_entity(raw).1, &boundary);
    (!parts.is_empty()).then_some((subtype, parts))
}

/// The BODYSTRUCTURE of one entity, with its parts (RFC 9051 §7.5.2): a
/// multipart's parts then its subtype and parameters; a single part's
/// type, parameters, encoding, size, lines for text, and disposition.
fn mime_structure(raw: &[u8], depth: usize) -> String {
    if depth < 16 {
        if let Some((subtype, parts)) = multipart_children(raw) {
            let inner: String = parts.iter().map(|p| mime_structure(p, depth + 1)).collect();
            let (_, _, params) = content_type(raw);
            return format!(
                "({inner} \"{}\" {} NIL NIL NIL)",
                quoted(&subtype),
                param_list(&params)
            );
        }
    }
    let (header, body) = split_entity(raw);
    let (kind, subtype, type_params) = content_type(raw);
    let encoding = header_value(header, "Content-Transfer-Encoding")
        .map_or_else(|| "7BIT".into(), |e| e.trim().to_ascii_uppercase());
    let disposition = header_value(header, "Content-Disposition").map_or_else(
        || "NIL".to_string(),
        |d| {
            let mut pieces = d.split(';');
            let kind = pieces
                .next()
                .unwrap_or_default()
                .trim()
                .to_ascii_uppercase();
            format!("(\"{}\" {})", quoted(&kind), param_list(&params(pieces)))
        },
    );
    let lines = if kind == "TEXT" {
        format!(" {}", body.iter().filter(|b| **b == b'\n').count())
    } else {
        String::new()
    };
    format!(
        "(\"{}\" \"{}\" {} NIL NIL \"{}\" {}{lines} NIL {disposition} NIL)",
        quoted(&kind),
        quoted(&subtype),
        param_list(&type_params),
        quoted(&encoding),
        body.len()
    )
}

/// The body of part `section` of `raw` (RFC 9051 §6.4.5), as stored (still
/// in its transfer encoding): part 1 of a message of one part is its body.
fn mime_part<'a>(raw: &'a [u8], section: &str) -> Option<&'a [u8]> {
    let mut entity = raw;
    for number in section.split('.') {
        let number: usize = number.parse().ok()?;
        match multipart_children(entity) {
            Some((_, parts)) => entity = parts.get(number.checked_sub(1)?)?,
            None if number == 1 => return Some(split_entity(entity).1),
            None => return None,
        }
    }
    Some(split_entity(entity).1)
}

/// The part number and `<start.length>` of a `BODY[<part>]` or
/// `BODY.PEEK[<part>]` fetch in the (upper-cased) items, if there is one.
fn section_fetch(items: &str) -> Option<(String, Option<(usize, usize)>)> {
    let (_, rest) = items
        .split_once("BODY.PEEK[")
        .or_else(|| items.split_once("BODY["))?;
    let (section, after) = rest.split_once(']')?;
    if section.is_empty() || !section.bytes().all(|b| b.is_ascii_digit() || b == b'.') {
        return None;
    }
    let range = after.strip_prefix('<').and_then(|r| {
        let (range, _) = r.split_once('>')?;
        let (start, length) = range.split_once('.')?;
        Some((start.parse().ok()?, length.parse().ok()?))
    });
    Some((section.to_string(), range))
}

async fn max_uid(mailbox: &Mailbox, folder: &str) -> u32 {
    mailbox
        .messages(folder)
        .await
        .iter()
        .map(|m| m.uid)
        .max()
        .unwrap_or(0)
}

async fn handle_uid_command(
    parts: &[&str],
    mailbox: &Mailbox,
    quirks: &[Quirk],
    folder: &str,
    conn: u64,
) -> Vec<u8> {
    handle_uid_text(parts, mailbox, quirks, folder, conn).await
}

/// [`handle_uid_command`]'s answer: bytes, so a literal's `{n}` always
/// matches what is sent, 8-bit messages included (#902).
async fn handle_uid_text(
    parts: &[&str],
    mailbox: &Mailbox,
    quirks: &[Quirk],
    folder: &str,
    conn: u64,
) -> Vec<u8> {
    let tag = parts.first().copied().unwrap_or("*");
    let subcommand = parts.get(2).copied().unwrap_or("").to_ascii_uppercase();
    let text: String = match subcommand.as_str() {
        "FETCH" => {
            let set = parts.get(3).copied().unwrap_or("");
            let items = parts
                .get(4..)
                .unwrap_or_default()
                .join(" ")
                .to_ascii_uppercase();
            let messages = mailbox.messages(folder).await;
            let max = messages.iter().map(|m| m.uid).max().unwrap_or(0);
            let condstore = !quirks.contains(&Quirk::NoCondstore);
            // RFC 7162 §3.1.4: `(CHANGEDSINCE n)` limits the answer to
            // messages with a higher mod-sequence and implies MODSEQ.
            let changed_since: Option<u64> = items
                .split_once("CHANGEDSINCE ")
                .and_then(|(_, rest)| rest.trim_end_matches(')').trim().parse().ok());
            if changed_since.is_some() && !condstore {
                return format!("{tag} BAD CHANGEDSINCE unsupported\r\n").into_bytes();
            }
            let with_modseq = condstore && (changed_since.is_some() || items.contains("MODSEQ"));
            let mut out: Vec<u8> = Vec::new();
            for (index, message) in messages.iter().enumerate() {
                if !in_uid_set(set, message.uid, max) {
                    continue;
                }
                if changed_since.is_some_and(|m| message.modseq <= m) {
                    continue;
                }
                let mut line: Vec<u8> = format!("* {} FETCH (", index + 1).into_bytes();
                let items_at = line.len();
                if !message.uidless {
                    line.extend_from_slice(format!("UID {}", message.uid).as_bytes());
                }
                // `BODY[...]` without `.PEEK` sets `\Seen` (RFC 9051 §6.4.5).
                let marks_seen = items.contains("BODY[") || items.contains("RFC822 ");
                if marks_seen {
                    mailbox.add_flag(folder, message.uid, "\\Seen").await;
                }
                if items.contains("FLAGS") {
                    let mut flags = message.flags.clone();
                    if marks_seen && !flags.iter().any(|f| f == "\\Seen") {
                        flags.push("\\Seen".to_string());
                    }
                    line.extend_from_slice(format!(" FLAGS ({})", flags.join(" ")).as_bytes());
                }
                if with_modseq {
                    line.extend_from_slice(format!(" MODSEQ ({})", message.modseq).as_bytes());
                }
                if items.contains("INTERNALDATE") {
                    // When it was delivered (this run), so code that cares
                    // how recent mail is (notifications) can be tested, and
                    // the same in the folder it is copied or moved to.
                    line.extend_from_slice(
                        format!(" INTERNALDATE \"{}\"", internal_date(message.internal_date))
                            .as_bytes(),
                    );
                }
                if items.contains("RFC822.SIZE") {
                    line.extend_from_slice(
                        format!(" RFC822.SIZE {}", message.raw.len()).as_bytes(),
                    );
                }
                if items.contains("ENVELOPE") {
                    if message.corrupt_envelope {
                        line.extend_from_slice(b" ENVELOPE (\"only\" \"two\")");
                    } else {
                        line.extend_from_slice(b" ENVELOPE ");
                        line.extend_from_slice(&envelope(&message.raw, folder, message.uid));
                    }
                }
                if items.contains("BODYSTRUCTURE") {
                    line.push(b' ');
                    line.extend_from_slice(body_structure(&message.raw).as_bytes());
                }
                // Without its UID, the first item follows the parenthesis.
                if line.get(items_at) == Some(&b' ') {
                    line.remove(items_at);
                }
                out.extend_from_slice(&line);
                if items.contains("HEADER.FIELDS") {
                    // The fields the client asked for, as a real server answers (RFC 9051 §6.4.5).
                    let wanted: Vec<&str> = items
                        .split_once("HEADER.FIELDS (")
                        .and_then(|(_, rest)| rest.split_once(')'))
                        .map(|(names, _)| names.split_whitespace().collect())
                        .unwrap_or_default();
                    let fields = header_fields(&message.raw, &wanted);
                    out.extend_from_slice(
                        format!(
                            " BODY[HEADER.FIELDS ({})] {{{}}}\r\n",
                            wanted.join(" "),
                            fields.len()
                        )
                        .as_bytes(),
                    );
                    out.extend_from_slice(&fields);
                }
                if (items.contains("BODY[]") || items.contains("BODY.PEEK[]")) && message.nil_body {
                    // A server that can't read the message just then (#2466).
                    out.extend_from_slice(b" BODY[] NIL");
                } else if items.contains("BODY[]") || items.contains("BODY.PEEK[]") {
                    // A partial fetch, `BODY.PEEK[]<start.length>` (RFC 9051
                    // §6.4.5), answers with that range as `BODY[]<start>`.
                    match partial_range(&items) {
                        Some((start, length)) => {
                            let from = start.min(message.raw.len());
                            let to = from.saturating_add(length).min(message.raw.len());
                            let part = message.raw.get(from..to).unwrap_or_default();
                            out.extend_from_slice(
                                format!(" BODY[]<{start}> {{{}}}\r\n", part.len()).as_bytes(),
                            );
                            out.extend_from_slice(part);
                        }
                        None => {
                            out.extend_from_slice(
                                format!(" BODY[] {{{}}}\r\n", message.raw.len()).as_bytes(),
                            );
                            out.extend_from_slice(&message.raw);
                        }
                    }
                }
                if let Some((section, range)) = section_fetch(&items) {
                    // One part, `BODY[1.2]<0.n>`, answered as `BODY[1.2]<0>`.
                    let whole = mime_part(&message.raw, &section)
                        .filter(|_| !quirks.contains(&Quirk::PartBodyNil));
                    let part = match (whole, range) {
                        (Some(whole), Some((start, length))) => {
                            let from = start.min(whole.len());
                            let to = from.saturating_add(length).min(whole.len());
                            Some(whole.get(from..to).unwrap_or_default())
                        }
                        (whole, _) => whole,
                    };
                    let origin = range
                        .map(|(start, _)| format!("<{start}>"))
                        .unwrap_or_default();
                    match part {
                        Some(part) => {
                            out.extend_from_slice(
                                format!(" BODY[{section}]{origin} {{{}}}\r\n", part.len())
                                    .as_bytes(),
                            );
                            out.extend_from_slice(part);
                        }
                        None => out.extend_from_slice(format!(" BODY[{section}] NIL").as_bytes()),
                    }
                }
                out.extend_from_slice(b")\r\n");
            }
            out.extend_from_slice(format!("{tag} OK UID FETCH completed\r\n").as_bytes());
            // Sent as built: every `{n}` counts these very bytes (#902).
            return out;
        }
        "SEARCH" => {
            let mut messages = mailbox.messages(folder).await;
            // Message sequence numbers follow UID order (RFC 9051 §2.3.1.2).
            messages.sort_by_key(|m| m.uid);
            let max = messages.iter().map(|m| m.uid).max().unwrap_or(0);
            let count = u32::try_from(messages.len()).unwrap_or(u32::MAX);
            // `[CHARSET UTF-8] [<sequence set>] [keys]`.
            let mut args = parts.get(3..).unwrap_or_default();
            let charset = args
                .first()
                .is_some_and(|a| a.eq_ignore_ascii_case("CHARSET"));
            if charset {
                args = args.get(2..).unwrap_or_default();
            }
            let seqs = args.first().copied().filter(|a| is_sequence_set(a));
            if seqs.is_some() {
                args = args.get(1..).unwrap_or_default();
            }
            let uids: Vec<String> = messages
                .iter()
                .enumerate()
                .filter(|(index, _)| {
                    let seq = u32::try_from(index + 1).unwrap_or(u32::MAX);
                    seqs.is_none_or(|set| in_uid_set(set, seq, count))
                })
                .map(|(_, m)| m)
                .filter(
                    |m| match args.first().map(|p| p.to_ascii_uppercase()).as_deref() {
                        // `UID <set> [keys]`: after a `CHARSET UTF-8` the keys
                        // after the set must match as well (#1506).
                        Some("UID") => {
                            in_uid_set(args.get(1).copied().unwrap_or(""), m.uid, max)
                                && (!charset
                                    || search_keys_match(m, args.get(2..).unwrap_or_default()))
                        }
                        // `HEADER <name> <value> [DELETED | UNDELETED]`: a
                        // substring match on that header, case-insensitive,
                        // and with `DELETED` only among messages flagged
                        // \Deleted, with `UNDELETED` only among the others
                        // (RFC 9051 §6.4.4).
                        Some("HEADER") => {
                            let deleted =
                                m.flags.iter().any(|f| f.eq_ignore_ascii_case("\\Deleted"));
                            header_contains(
                                &m.raw,
                                args.get(1).copied().unwrap_or(""),
                                args.get(2).copied().unwrap_or("").trim_matches('"'),
                            ) && match args.get(3).map(|k| k.to_ascii_uppercase()).as_deref() {
                                Some("DELETED") => deleted,
                                Some("UNDELETED") => !deleted,
                                _ => true,
                            }
                        }
                        // `CHARSET UTF-8 <keys>`: every key must match.
                        Some(_) if charset => search_keys_match(m, args),
                        _ => true,
                    },
                )
                .map(|m| m.uid.to_string())
                .collect();
            if quirks.contains(&Quirk::SearchWithoutAnswer) {
                return format!("{tag} OK UID SEARCH completed\r\n").into_bytes();
            }
            if quirks.contains(&Quirk::SearchAnswersEmpty) {
                return format!("* SEARCH\r\n{tag} OK UID SEARCH completed\r\n").into_bytes();
            }
            if quirks.contains(&Quirk::EsearchUnreadable) {
                return format!(
                    "* ESEARCH (TAG \"{tag}\") UID ALL 3:\r\n{tag} OK UID SEARCH completed\r\n"
                )
                .into_bytes();
            }
            if quirks.contains(&Quirk::Esearch) || quirks.contains(&Quirk::EsearchOtherTag) {
                let all = if uids.is_empty() {
                    String::new()
                } else {
                    format!(" ALL {}", uids.join(","))
                };
                let to = if quirks.contains(&Quirk::EsearchOtherTag) {
                    format!("other-{tag}")
                } else {
                    tag.to_string()
                };
                return format!(
                    "* ESEARCH (TAG \"{to}\") UID{all}\r\n{tag} OK UID SEARCH completed\r\n"
                )
                .into_bytes();
            }
            let list = if uids.is_empty() {
                String::new()
            } else {
                format!(" {}", uids.join(" "))
            };
            format!("* SEARCH{list}\r\n{tag} OK UID SEARCH completed\r\n")
        }
        "STORE" => {
            // `UID STORE <set> (+|-)FLAGS[.SILENT] (<flags>)` (RFC 9051 §6.4.6).
            let set = parts.get(3).copied().unwrap_or("");
            let op = parts.get(4).copied().unwrap_or("").to_ascii_uppercase();
            let flags = parts.get(5..).unwrap_or_default().join(" ");
            let flags: Vec<&str> = flags
                .trim_matches(|c| c == '(' || c == ')')
                .split_whitespace()
                .collect();
            let add = op.starts_with('+');
            if !(add || op.starts_with('-')) || !op.contains("FLAGS") {
                return format!("{tag} BAD unsupported STORE\r\n").into_bytes();
            }
            let max = max_uid(mailbox, folder).await;
            // A refusal the test armed (#1112): `NO`, nothing stored.
            if add
                && flags
                    .iter()
                    .any(|f| f.to_ascii_lowercase().starts_with("$label"))
                && mailbox.take_keyword_refusal().await
            {
                return format!("{tag} NO [CANNOT] keyword refused\r\n").into_bytes();
            }
            let session_only = quirks.contains(&Quirk::SessionOnlyKeywords)
                || mailbox.is_session_only(folder).await;
            for flag in flags {
                // Without `\*` in PERMANENTFLAGS a new keyword isn't kept
                // (RFC 9051 §7.1): answered OK and dropped, as such servers
                // do. Removing one still works.
                if add && !flag.starts_with('\\') && quirks.contains(&Quirk::NoCustomKeywords) {
                    continue;
                }
                // Kept for this session only, and forgotten when the
                // connection ends (#1112).
                if add && !flag.starts_with('\\') && session_only {
                    mailbox
                        .store_session_keyword(conn, folder, |uid| in_uid_set(set, uid, max), flag)
                        .await;
                    continue;
                }
                mailbox
                    .store_flag(folder, |uid| in_uid_set(set, uid, max), flag, add)
                    .await;
            }
            format!("{tag} OK UID STORE completed\r\n")
        }
        "COPY" | "MOVE" => {
            let set = parts.get(3).copied().unwrap_or("");
            let to = parts.get(4).copied().unwrap_or("").trim_matches('"');
            if subcommand == "MOVE" && quirks.contains(&Quirk::NoMove) {
                return format!("{tag} BAD UID MOVE unsupported\r\n").into_bytes();
            }
            if !mailbox.folder_names().await.iter().any(|n| n == to) {
                // RFC 9051 §6.4.7: the target doesn't exist.
                return format!("{tag} NO [TRYCREATE] no such folder\r\n").into_bytes();
            }
            let max = max_uid(mailbox, folder).await;
            let pick = |uid| in_uid_set(set, uid, max);
            // COPYUID (RFC 4315 §3), with UIDPLUS: the copies get the
            // target's next UIDs, in order. For MOVE it comes in an untagged
            // OK before the tagged one (RFC 6851 §4.3).
            let picked: Vec<u32> = mailbox
                .messages(folder)
                .await
                .iter()
                .map(|m| m.uid)
                .filter(|uid| pick(*uid))
                .collect();
            let first = mailbox.uidnext(to).await;
            let to_uidvalidity = mailbox.folder_uidvalidity(to).await;
            let copyuid = (!quirks.contains(&Quirk::NoUidplus) && !picked.is_empty()).then(|| {
                let last = first
                    .saturating_add(u32::try_from(picked.len()).unwrap_or(1))
                    .saturating_sub(1);
                let targets = if first == last {
                    first.to_string()
                } else {
                    format!("{first}:{last}")
                };
                let sources = picked
                    .iter()
                    .map(u32::to_string)
                    .collect::<Vec<_>>()
                    .join(",");
                format!("[COPYUID {to_uidvalidity} {sources} {targets}] ")
            });
            if subcommand == "MOVE" {
                mailbox.move_messages(folder, pick, to).await;
                match copyuid {
                    Some(code) => format!("* OK {code}moved\r\n{tag} OK UID MOVE completed\r\n"),
                    None => format!("{tag} OK UID MOVE completed\r\n"),
                }
            } else {
                mailbox.copy(folder, pick, to).await;
                format!(
                    "{tag} OK {}UID COPY completed\r\n",
                    copyuid.unwrap_or_default()
                )
            }
        }
        "EXPUNGE" => {
            if quirks.contains(&Quirk::NoUidplus) {
                return format!("{tag} BAD UID EXPUNGE unsupported\r\n").into_bytes();
            }
            let set = parts.get(3).copied().unwrap_or("");
            let max = max_uid(mailbox, folder).await;
            mailbox
                .expunge_deleted(folder, |uid| in_uid_set(set, uid, max))
                .await;
            format!("{tag} OK UID EXPUNGE completed\r\n")
        }
        _ => format!("{tag} BAD unknown UID command\r\n"),
    };
    text.into_bytes()
}

/// The current time as an IMAP `date-time` (RFC 9051 §9), always in UTC:
/// `25-Nov-2026 10:46:51 +0000`.
/// The `<start.length>` of a `BODY[]` or `BODY.PEEK[]` partial fetch in
/// the (upper-cased) items, if there is one.
fn partial_range(items: &str) -> Option<(usize, usize)> {
    let (_, rest) = items.split_once("[]<")?;
    let (range, _) = rest.split_once('>')?;
    let (start, length) = range.split_once('.')?;
    Some((start.parse().ok()?, length.parse().ok()?))
}

/// An IMAP `date-time` (RFC 9051 §9, `DD-Mon-YYYY HH:MM:SS +HHMM`) as
/// seconds since 1970, or `None` if it isn't one (or is before 1970).
pub(crate) fn parse_date_time(text: &str) -> Option<u64> {
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let (date, rest) = text.trim().split_once(' ')?;
    let (time, zone) = rest.split_once(' ')?;
    let mut d = date.split('-');
    let day: i64 = d.next()?.trim().parse().ok()?;
    let month = d.next()?;
    let month = MONTHS.iter().position(|m| *m == month)?;
    let year: i64 = d.next()?.parse().ok()?;
    let mut t = time.split(':').map(|n| n.parse::<i64>().ok());
    let (h, m, s) = (t.next()??, t.next()??, t.next()??);
    let sign = match zone.get(..1)? {
        "+" => 1,
        "-" => -1,
        _ => return None,
    };
    let zone: i64 = zone.get(1..)?.parse().ok()?;
    let offset = sign * (zone / 100 * 3600 + zone % 100 * 60);
    // Days from civil (Howard Hinnant's algorithm).
    let month = i64::try_from(month).ok()? + 1;
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    u64::try_from(days * 86_400 + h * 3600 + m * 60 + s - offset).ok()
}

/// `secs` since 1970 as an IMAP `date-time` (RFC 3501 §9), in UTC.
fn internal_date(secs: u64) -> String {
    let days = i64::try_from(secs / 86_400).unwrap_or(0);
    let rem = secs % 86_400;
    // Civil date from days since 1970-01-01 (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let name = usize::try_from(month - 1)
        .ok()
        .and_then(|i| MONTHS.get(i))
        .copied()
        .unwrap_or("Jan");
    format!(
        "{day:02}-{name}-{year} {:02}:{:02}:{:02} +0000",
        rem / 3600,
        (rem % 3600) / 60,
        rem % 60
    )
}

/// The tagged refusal for a login under `faults`, or None to accept it.
fn login_refusal(tag: &str, faults: &[Fault]) -> Option<String> {
    for f in faults {
        match f {
            Fault::RejectLoginWith(code) => {
                return Some(format!("{tag} NO [{code}] login refused\r\n"))
            }
            Fault::RejectLoginWithAlert(text) => {
                return Some(format!("{tag} NO [ALERT] {text}\r\n"))
            }
            Fault::RejectLogin => return Some(format!("{tag} NO authentication failed\r\n")),
            _ => {}
        }
    }
    None
}

/// What a [`Quirk::RewriteOnAppend`] server stores for `raw` (#2227): a
/// header added on top, `Date` replaced and `Subject` folded again before
/// every word (RFC 5322 §2.2.3, so it unfolds to the same words), the rest
/// and the body as sent.
pub(crate) fn rewrite_on_append(raw: &[u8]) -> Vec<u8> {
    let end = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .map_or(raw.len(), |i| i.saturating_add(2));
    let (head, body) = raw.split_at(end);
    let mut fields: Vec<Vec<u8>> = Vec::new();
    for line in head.split_inclusive(|b| *b == b'\n') {
        match fields.last_mut() {
            Some(last) if line.starts_with(b" ") || line.starts_with(b"\t") => {
                last.extend_from_slice(line);
            }
            _ => fields.push(line.to_vec()),
        }
    }
    let mut out = b"X-Server-Seen: yes\r\n".to_vec();
    for field in fields {
        let name = |n: &[u8]| {
            field
                .get(..n.len())
                .is_some_and(|f| f.eq_ignore_ascii_case(n))
        };
        if name(b"date:") {
            out.extend_from_slice(b"Date: Thu, 01 Jan 2026 00:00:00 +0000\r\n");
        } else if name(b"subject:") {
            let value = String::from_utf8_lossy(field.get(8..).unwrap_or_default()).into_owned();
            out.extend_from_slice(b"Subject:");
            for (i, word) in value.split_whitespace().enumerate() {
                if i > 0 {
                    out.extend_from_slice(b"\r\n");
                }
                out.push(b' ');
                out.extend_from_slice(word.as_bytes());
            }
            out.extend_from_slice(b"\r\n");
        } else {
            out.extend_from_slice(&field);
        }
    }
    out.extend_from_slice(body);
    out
}

/// What a [`Quirk::RewriteBodyOnAppend`] server stores for `raw` (#2515): a
/// quoted-printable body decoded and labelled `8bit`; a message in another
/// encoding is stored as sent.
pub(crate) fn rewrite_body_on_append(raw: &[u8]) -> Vec<u8> {
    let Some(split) = raw.windows(4).position(|w| w == b"\r\n\r\n") else {
        return raw.to_vec();
    };
    let (head, body) = raw.split_at(split.saturating_add(4));
    let text = String::from_utf8_lossy(head).into_owned();
    let marker = "Content-Transfer-Encoding: quoted-printable";
    let Some(at) = text.to_ascii_lowercase().find(&marker.to_ascii_lowercase()) else {
        return raw.to_vec();
    };
    let mut out = text.get(..at).unwrap_or_default().as_bytes().to_vec();
    out.extend_from_slice(b"Content-Transfer-Encoding: 8bit");
    out.extend_from_slice(
        text.get(at.saturating_add(marker.len())..)
            .unwrap_or_default()
            .as_bytes(),
    );
    let mut i = 0;
    while let Some(&b) = body.get(i) {
        if b == b'=' {
            if body.get(i.saturating_add(1)..i.saturating_add(3)) == Some(b"\r\n") {
                i = i.saturating_add(3);
                continue;
            }
            let hex = body
                .get(i.saturating_add(1)..i.saturating_add(3))
                .and_then(|h| std::str::from_utf8(h).ok())
                .and_then(|h| u8::from_str_radix(h, 16).ok());
            if let Some(byte) = hex {
                out.push(byte);
                i = i.saturating_add(3);
                continue;
            }
        }
        out.push(b);
        i = i.saturating_add(1);
    }
    out
}

#[cfg(test)]
mod envelope_tests {

    /// [`super::envelope`] as text, for these ASCII and lossy-on-purpose inputs.
    fn envelope(raw: &[u8], folder: &str, uid: u32) -> String {
        String::from_utf8_lossy(&super::envelope(raw, folder, uid)).into_owned()
    }

    /// #416: the envelope describes the message itself, field by field.
    #[test]
    fn the_envelope_comes_from_the_message_headers() {
        let raw = b"Date: Tue, 03 Mar 2026 09:15:00 +0100\r\n\
            From: \"Ana B.\" <ana@example.org>\r\n\
            To: Bo <bo@example.net>, carl@example.com\r\n\
            Cc: =?UTF-8?Q?D=C3=A9?= <de@example.org>\r\n\
            Subject: Lunch\r\n\
            \tplans\r\n\
            In-Reply-To: <p1@example.org>\r\n\
            Message-ID: <m1@example.org>\r\n\
            \r\nBody\r\n";
        assert_eq!(
            envelope(raw, "INBOX", 7),
            "(\"Tue, 03 Mar 2026 09:15:00 +0100\" \"Lunch plans\" \
             ((\"Ana B.\" NIL \"ana\" \"example.org\")) \
             ((\"Ana B.\" NIL \"ana\" \"example.org\")) \
             ((\"Ana B.\" NIL \"ana\" \"example.org\")) \
             ((\"Bo\" NIL \"bo\" \"example.net\")(NIL NIL \"carl\" \"example.com\")) \
             ((\"=?UTF-8?Q?D=C3=A9?=\" NIL \"de\" \"example.org\")) \
             NIL \"<p1@example.org>\" \"<m1@example.org>\")"
        );
    }

    /// Sender and Reply-To default to From (RFC 9051 §7.5.2); absent fields
    /// are NIL; a fixture without a Message-ID keeps its stable fallback.
    #[test]
    fn missing_fields_are_nil_and_sender_and_reply_to_default_to_from() {
        assert_eq!(
            envelope(b"From: ana@example.org\r\n\r\nx", "INBOX", 3),
            "(NIL NIL ((NIL NIL \"ana\" \"example.org\")) ((NIL NIL \"ana\" \"example.org\")) \
             ((NIL NIL \"ana\" \"example.org\")) NIL NIL NIL NIL \"<INBOX.3@example.org>\")"
        );
        let raw = b"From: ana@example.org\r\nSender: list@example.net\r\n\
            Reply-To: Team <team@example.com>\r\nBcc: undisclosed-recipients:;\r\n\r\n";
        let env = envelope(raw, "INBOX", 1);
        assert!(env.contains(" ((NIL NIL \"list\" \"example.net\")) ((\"Team\" NIL \"team\" \"example.com\")) NIL NIL NIL NIL "), "{env}");
    }

    /// Quotes and backslashes in names are escaped; groups and comments
    /// work; odd input never panics.
    #[test]
    fn odd_headers_are_escaped_and_never_panic() {
        let raw = b"From: \"A \\\"Q\\\" B\" <a@example.org>\r\nTo: Team: x@example.org, (c) y@example.net;\r\n\r\nz";
        let env = envelope(raw, "INBOX", 1);
        assert!(
            env.contains("((\"A \\\"Q\\\" B\" NIL \"a\" \"example.org\"))"),
            "{env}"
        );
        assert!(
            env.contains("((NIL NIL \"x\" \"example.org\")(NIL NIL \"y\" \"example.net\"))"),
            "{env}"
        );
        for raw in [
            &b""[..],
            b"\r\n\r\n",
            b"From:\r\n\r\n",
            b"From: <>\r\n",
            b"From: >a@b<\r\n",
            b"From: \"unterminated <a@b>\r\n",
            b"From: a@b@c, ,,, ;;; ::: ((((\r\n",
            b"\tcontinuation without a header\r\nFrom: x@y\r\n",
            b"From: \"\\\r\n",
            b"From: ((\"<\r\n",
        ] {
            let env = envelope(raw, "INBOX", 9);
            assert!(env.starts_with('(') && env.ends_with(')'), "{env}");
            assert!(!env.contains('\r') && !env.contains('\n'), "{env}");
        }
        // 8-bit text (here, invalid UTF-8 made lossy) goes out as a literal.
        let env = envelope(b"To: \xff\xfe@\xff\r\n", "INBOX", 9);
        assert!(env.contains("{3}\r\n\u{fffd}"), "{env}");
    }

    /// #424 review: a `<` or parentheses inside a quoted display name are
    /// part of the name, and every quoted-pair is unescaped.
    #[test]
    fn quoted_names_keep_angle_brackets_and_parentheses() {
        let env = envelope(b"From: \"Sales <EU>\" <s@example.org>\r\n", "INBOX", 1);
        assert!(
            env.contains("((\"Sales <EU>\" NIL \"s\" \"example.org\"))"),
            "{env}"
        );
        let env = envelope(b"From: (a <comment>) Ana <ana@example.org>\r\n", "INBOX", 1);
        assert!(
            env.contains("((\"Ana\" NIL \"ana\" \"example.org\"))"),
            "{env}"
        );
        let env = envelope(
            b"From: \"Jane Doe (Acme)\" <jane@example.org>\r\n",
            "INBOX",
            1,
        );
        assert!(
            env.contains("((\"Jane Doe (Acme)\" NIL \"jane\" \"example.org\"))"),
            "{env}"
        );
        let env = envelope(b"From: \"A \\(B\\) \\a\" <a@example.org>\r\n", "INBOX", 1);
        assert!(
            env.contains("((\"A (B) a\" NIL \"a\" \"example.org\"))"),
            "{env}"
        );
    }

    /// #424 review: a missing mailbox or host gets a placeholder, never NIL,
    /// which would read as an RFC 9051 §7.5.2 group marker; `<>` is left out.
    #[test]
    fn missing_parts_get_placeholders_not_group_markers() {
        let env = envelope(b"From: root\r\nTo: <>, b@example.org\r\n", "INBOX", 1);
        assert!(
            env.contains("((NIL NIL \"root\" \"MISSING_DOMAIN\"))"),
            "{env}"
        );
        assert!(env.contains(" ((NIL NIL \"b\" \"example.org\")) "), "{env}");
        let env = envelope(b"From: Ana <@example.org>\r\n", "INBOX", 1);
        assert!(
            env.contains("((\"Ana\" NIL \"MISSING_MAILBOX\" \"example.org\"))"),
            "{env}"
        );
    }

    /// #424 review: folded values carry no stray spaces, and the fallback
    /// Message-ID differs between folders.
    #[test]
    fn folded_values_are_trimmed_and_fallback_ids_differ_by_folder() {
        let env = envelope(
            b"Subject:\r\n Lunch\r\n \r\nTo:\r\n  a@example.org,\r\n  b@example.org\r\n\r\n",
            "INBOX",
            1,
        );
        assert!(env.contains(" \"Lunch\" "), "{env}");
        assert!(
            env.contains("((NIL NIL \"a\" \"example.org\")(NIL NIL \"b\" \"example.org\"))"),
            "{env}"
        );
        assert!(envelope(b"From: a@example.org\r\n\r\n", "INBOX", 1)
            .contains("\"<INBOX.1@example.org>\""));
        assert!(envelope(b"From: a@example.org\r\n\r\n", "Sent Items", 1)
            .contains("\"<Sent-Items.1@example.org>\""));
    }

    /// #424 review: 8-bit header text is sent as a literal, as RFC 9051
    /// §4.3 requires without UTF8=ACCEPT.
    #[test]
    fn eight_bit_values_are_literals() {
        let raw = "Subject: Grüße\r\nFrom: Zoë <zoe@example.org>\r\n\r\n".as_bytes();
        let env = envelope(raw, "INBOX", 1);
        assert!(env.contains(" {7}\r\nGrüße "), "{env}");
        assert!(
            env.contains("(({4}\r\nZoë NIL \"zoe\" \"example.org\"))"),
            "{env}"
        );
    }
}

#[cfg(test)]
mod fetch_bytes_tests {
    //! #902: the fake sends 8-bit messages byte for byte, and every literal's `{n}` matches what
    //! follows it.
    use super::{handle_uid_command, split_command};
    use crate::Mailbox;

    fn fixture(name: &str) -> Vec<u8> {
        let path = format!(
            "{}/../../../tests/fixtures/mime/{name}",
            env!("CARGO_MANIFEST_DIR")
        );
        std::fs::read(&path).unwrap_or_else(|e| panic!("{path}: {e}"))
    }

    async fn fetch(raw: Vec<u8>, items: &str) -> Vec<u8> {
        let mailbox = Mailbox::new(&[("INBOX", vec![raw])]);
        let command = format!("a1 UID FETCH 1:* {items}");
        let parts = split_command(&command);
        handle_uid_command(&parts, &mailbox, &[], "INBOX", 0).await
    }

    /// Walks a response, skipping each `{n}\r\n` literal by its count, and returns the literals.
    /// Panics when a literal runs past the end, or isn't followed by ` ` or `)` as it must be in
    /// a FETCH response (RFC 9051 §4.3): a `{n}` shorter than what was sent shows up here.
    fn literals(response: &[u8]) -> Vec<Vec<u8>> {
        let mut found = Vec::new();
        let mut i = 0;
        while i < response.len() {
            if response[i] == b'{' {
                let digits: Vec<u8> = response[i + 1..]
                    .iter()
                    .copied()
                    .take_while(u8::is_ascii_digit)
                    .collect();
                let after = i + 1 + digits.len();
                if !digits.is_empty() && response[after..].starts_with(b"}\r\n") {
                    let n: usize = std::str::from_utf8(&digits).unwrap().parse().unwrap();
                    let start = after + 3;
                    let end = start + n;
                    assert!(
                        end <= response.len(),
                        "literal {{{n}}} runs past the response"
                    );
                    found.push(response[start..end].to_vec());
                    assert!(
                        matches!(response.get(end), Some(b' ' | b')')),
                        "after a {{{n}}} literal: {:?}",
                        String::from_utf8_lossy(&response[end..response.len().min(end + 20)])
                    );
                    i = end;
                    continue;
                }
            }
            i += 1;
        }
        found
    }

    fn contains(haystack: &[u8], needle: &[u8]) -> bool {
        haystack.windows(needle.len()).any(|w| w == needle)
    }

    #[tokio::test]
    async fn an_8bit_message_goes_out_byte_for_byte() {
        for name in ["iso-8859-1.eml", "windows-1252.eml", "shift-jis.eml"] {
            let raw = fixture(name);
            assert!(std::str::from_utf8(&raw).is_err(), "{name} is 8-bit");
            for items in ["(UID BODY.PEEK[])", "(UID FLAGS BODY[])"] {
                let response = fetch(raw.clone(), items).await;
                assert_eq!(
                    literals(&response),
                    std::slice::from_ref(&raw),
                    "{name} {items}"
                );
            }
        }
    }

    #[tokio::test]
    async fn bodystructure_reports_the_message_charset_and_8bit() {
        for (name, charset) in [
            ("iso-8859-1.eml", "ISO-8859-1"),
            ("windows-1252.eml", "WINDOWS-1252"),
            ("shift-jis.eml", "SHIFT_JIS"),
        ] {
            let response = fetch(fixture(name), "(UID BODYSTRUCTURE)").await;
            let want = format!("(\"CHARSET\" \"{charset}\") NIL NIL \"8BIT\"");
            assert!(
                contains(&response, want.as_bytes()),
                "{name}: {}",
                String::from_utf8_lossy(&response)
            );
        }
    }

    #[tokio::test]
    async fn header_fields_and_envelope_keep_8bit_header_bytes() {
        let raw = b"From: Ann <ann@example.org>\r\nSubject: caf\xe9 au lait\r\n\
            In-Reply-To: <p@example.org>\r\nList-ID: Caf\xe9 list <cafe.example.org>\r\n\
            Message-ID: <m@example.org>\r\n\r\nbody\r\n"
            .to_vec();
        let response = fetch(
            raw.clone(),
            "(UID BODY.PEEK[HEADER.FIELDS (IN-REPLY-TO LIST-ID)])",
        )
        .await;
        let found = literals(&response);
        assert_eq!(found.len(), 1);
        assert!(
            contains(&found[0], b"List-ID: Caf\xe9 list <cafe.example.org>\r\n"),
            "{:?}",
            found[0]
        );
        assert!(contains(&found[0], b"In-Reply-To: <p@example.org>\r\n"));
        // ENVELOPE: the subject's bytes as stored, in a literal whose count fits.
        let response = fetch(raw, "(UID ENVELOPE)").await;
        assert!(
            literals(&response).iter().any(|l| l == b"caf\xe9 au lait"),
            "{}",
            String::from_utf8_lossy(&response)
        );
    }
}

#[cfg(test)]
mod bare_lf_tests {
    //! #1469: header lines may end in a bare LF; the fake reads them as a
    //! real server does (RFC 9051 §7.5.2), not as one long line.
    use super::{body_structure, handle_uid_command, header_value, split_command};
    use crate::Mailbox;

    /// The issue's message, with a fake From in the body that must never be
    /// read as the sender.
    const LF: &str = "From: Alice Example <alice@example.net>\n\
        To: test@example.org\n\
        Subject: LF test\n\
        Message-ID: <lf1@example.net>\n\
        Content-Type: text/plain; charset=UTF-8\n\
        \n\
        From: evil@example.com\n\
        plain hello\n";

    fn envelope(raw: &str) -> String {
        String::from_utf8_lossy(&super::envelope(raw.as_bytes(), "INBOX", 1)).into_owned()
    }

    #[test]
    fn a_bare_lf_message_has_the_envelope_of_its_crlf_twin() {
        let crlf = LF.replace('\n', "\r\n");
        let mixed = LF.replacen('\n', "\r\n", 1);
        let env = envelope(LF);
        let alice = "((\"Alice Example\" NIL \"alice\" \"example.net\"))";
        assert!(
            env.contains(&format!(
                "\"LF test\" {alice} {alice} {alice} \
                ((NIL NIL \"test\" \"example.org\"))"
            )),
            "{env}"
        );
        assert!(env.contains("\"<lf1@example.net>\""), "{env}");
        assert!(!env.contains("evil"), "{env}");
        assert_eq!(env, envelope(&crlf));
        assert_eq!(env, envelope(&mixed));
    }

    #[test]
    fn bare_lf_headers_unfold_and_end_at_the_blank_line() {
        let raw = b"Subject: a\n b\nFrom: A\rB <a@example.net>\n\nSubject: body\n";
        assert_eq!(header_value(raw, "Subject").as_deref(), Some("a b"));
        assert_eq!(
            header_value(raw, "From").as_deref(),
            Some("AB <a@example.net>")
        );
        // Headers only, no blank line, no body: read to the end.
        assert_eq!(
            header_value(b"To: x@example.org\nSubject: s", "Subject").as_deref(),
            Some("s")
        );
        assert_eq!(header_value(b"", "From"), None);
        assert_eq!(header_value(b"\n\nFrom: x@example.org\n", "From"), None);
    }

    #[test]
    fn a_bare_lf_message_reports_its_charset() {
        let raw = LF.replace("UTF-8", "ISO-8859-1");
        assert!(body_structure(LF.as_bytes()).contains("(\"CHARSET\" \"UTF-8\")"));
        assert!(body_structure(raw.as_bytes()).contains("(\"CHARSET\" \"ISO-8859-1\")"));
    }

    #[tokio::test]
    async fn search_header_finds_a_bare_lf_message() {
        let mailbox = Mailbox::new(&[("INBOX", vec![LF.as_bytes().to_vec()])]);
        let search = |command: &'static str| {
            let mailbox = &mailbox;
            async move {
                let parts = split_command(command);
                let out = handle_uid_command(&parts, mailbox, &[], "INBOX", 0).await;
                String::from_utf8_lossy(&out).into_owned()
            }
        };
        let found = search("a1 UID SEARCH HEADER Message-ID <lf1@example.net>").await;
        assert!(found.starts_with("* SEARCH 1\r\n"), "{found}");
        let body = search("a2 UID SEARCH HEADER From evil@example.com").await;
        assert!(body.starts_with("* SEARCH\r\n"), "{body}");
    }
}

#[cfg(test)]
mod rewrite_tests {
    //! #2227: what a server that changes stored bytes keeps of an APPEND.
    use super::rewrite_on_append;

    #[test]
    fn rewrite_on_append_changes_headers_only() {
        let sent = b"Date: Mon, 2 Mar 2026 10:00:00 +0000\r\n\
            From: alice@example.org\r\n\
            Subject: Plans for\r\n Friday\r\n\
            Message-ID: <d1@example.org>\r\n\
            \r\n\
            Subject: in the body\r\nbye\r\n";
        let stored = String::from_utf8(rewrite_on_append(sent)).expect("ascii");
        assert_eq!(
            stored,
            "X-Server-Seen: yes\r\n\
             Date: Thu, 01 Jan 2026 00:00:00 +0000\r\n\
             From: alice@example.org\r\n\
             Subject: Plans\r\n for\r\n Friday\r\n\
             Message-ID: <d1@example.org>\r\n\
             \r\n\
             Subject: in the body\r\nbye\r\n"
        );
    }
}

#[cfg(test)]
mod append_date_tests {
    use super::{internal_date, parse_date_time};

    /// #3026: an APPEND's date-time is read for every month, and the zone
    /// is applied.
    #[test]
    fn append_dates_read_back() {
        for text in [
            "01-Jan-2024 10:00:00 +0000",
            "01-Feb-2024 10:00:00 +0000",
            "29-Feb-2000 00:00:00 +0000",
            "03-Dec-2026 12:00:00 +0000",
        ] {
            let secs = parse_date_time(text).expect(text);
            assert_eq!(internal_date(secs), text);
        }
        assert_eq!(
            parse_date_time(" 1-Feb-2024 12:00:00 +0200"),
            parse_date_time("01-Feb-2024 10:00:00 +0000")
        );
        assert_eq!(parse_date_time("01-Foo-2024 10:00:00 +0000"), None);
    }
}
