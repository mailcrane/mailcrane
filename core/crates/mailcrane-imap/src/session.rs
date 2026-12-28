//! Connecting, logging in, listing folders and logging out.

use crate::command::{self, Arg, Tags};
use crate::connection::{connect_tcp, within, Connection, Io};
use crate::error::ImapError;
use crate::parser::{Code, Condition, Limits, RespText, Response, StatusKind, Untagged};
use crate::{b64, mutf7, roles, tls, ImapAuth, Secret, ServerQuirk};
use mailcrane_store::{AccountId, DroppedOp, FolderId, FolderRole, NewFolder, Store, VirtualRole};
use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};
use zeroize::Zeroizing;

/// The longest personal namespace prefix kept.
const MAX_NAMESPACE_PREFIX: usize = 200;

/// The most folders one `LIST` may return (#1285); more fails with
/// [`ImapError::ResponseTooLarge`], as JMAP does past its `MAX_MAILBOXES`.
/// RFC 9051 §6.3.9 sets no limit, so this one is ours.
const MAX_FOLDERS: usize = 10_000;

/// The longest raw folder name kept, in bytes (#1286); a longer one is
/// skipped. Names are the server's to choose (RFC 9051 §5.1), so the limit
/// is ours, and no real server allows names close to it.
const MAX_FOLDER_NAME_BYTES: usize = 1_000;

/// How the connection is protected. There is no plain-text option.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImapSecurity {
    /// TLS from the first byte (RFC 8314), usually port 993.
    ImplicitTls,
    /// Start in clear text and upgrade with STARTTLS (RFC 9051 §6.2.1),
    /// usually port 143. Fails if the server does not offer it.
    StartTls,
}

/// Where to connect, and the limits to apply.
#[derive(Debug, Clone)]
pub struct ImapConfig {
    pub host: String,
    pub port: u16,
    pub security: ImapSecurity,
    /// Time allowed for the TCP connection. Default 30 s.
    pub connect_timeout: Duration,
    /// Time allowed for each command, from sending it to its tagged
    /// response, and for the TLS handshake. Default 60 s.
    pub command_timeout: Duration,
    /// Response size limits.
    pub limits: Limits,
    extra_root_certs: Vec<Vec<u8>>,
}

impl ImapConfig {
    /// A config with the default timeouts and limits.
    pub fn new(host: impl Into<String>, port: u16, security: ImapSecurity) -> Self {
        Self {
            host: host.into(),
            port,
            security,
            connect_timeout: Duration::from_secs(30),
            command_timeout: Duration::from_secs(60),
            limits: Limits::default(),
            extra_root_certs: Vec::new(),
        }
    }

    /// Trusts one more root certificate (DER) on top of the platform's.
    /// For tests against the testkit's servers. It only adds trust; it
    /// cannot turn certificate checking off. Ignored on Android, where the
    /// platform verifier does not support extra roots.
    pub fn with_extra_root_cert(mut self, der: impl Into<Vec<u8>>) -> Self {
        self.extra_root_certs.push(der.into());
        self
    }
}

/// A folder as listed by the server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImapFolder {
    /// Name exactly as the server sent it; use this in commands.
    pub raw_name: String,
    /// Name decoded from modified UTF-7, for display. Falls back to the raw
    /// name if it is not valid modified UTF-7.
    pub name: String,
    /// Hierarchy delimiter, if the server has one.
    pub delimiter: Option<char>,
    /// `LIST` attributes, e.g. `\HasChildren` or `\Sent`.
    pub attributes: Vec<String>,
    /// The folder's role, from SPECIAL-USE or its name.
    pub role: Option<FolderRole>,
    /// A virtual folder's kind, such as Gmail's Starred (#390). Only on a
    /// folder with no role.
    pub virtual_role: Option<VirtualRole>,
}

/// What [`Session::list_folders`] returns: the folders, and the names it
/// skipped for being too long (#1286) or holding a NUL (#2476).
/// [`save_folder_list`] keeps a stored folder whose name was skipped (one
/// holding a NUL marked not selectable, #2480), and removes one the server
/// no longer lists at all (#1286 review). It derefs to the folders, and one built
/// from folders alone skips nothing.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FolderList {
    /// The folders, in the order listed.
    pub folders: Vec<ImapFolder>,
    /// The raw names over the length limit (1,000 bytes) or holding a NUL
    /// that were valid UTF-8; one that isn't can't match a stored name.
    pub skipped: HashSet<String>,
}

impl std::ops::Deref for FolderList {
    type Target = [ImapFolder];

    fn deref(&self) -> &[ImapFolder] {
        &self.folders
    }
}

impl From<Vec<ImapFolder>> for FolderList {
    fn from(folders: Vec<ImapFolder>) -> Self {
        Self {
            folders,
            skipped: HashSet::new(),
        }
    }
}

impl FromIterator<ImapFolder> for FolderList {
    fn from_iter<I: IntoIterator<Item = ImapFolder>>(iter: I) -> Self {
        Vec::from_iter(iter).into()
    }
}

impl IntoIterator for FolderList {
    type Item = ImapFolder;
    type IntoIter = std::vec::IntoIter<ImapFolder>;

    fn into_iter(self) -> Self::IntoIter {
        self.folders.into_iter()
    }
}

impl<'a> IntoIterator for &'a FolderList {
    type Item = &'a ImapFolder;
    type IntoIter = std::slice::Iter<'a, ImapFolder>;

    fn into_iter(self) -> Self::IntoIter {
        self.folders.iter()
    }
}

/// An authenticated IMAP session over TLS.
pub struct Session {
    pub(crate) conn: Connection,
    caps: Vec<String>,
    pub(crate) tags: Tags,
    pub(crate) command_timeout: Duration,
    host: String,
    /// Whether `ENABLE QRESYNC` succeeded (RFC 7162 §3.2.3).
    pub(crate) qresync_enabled: bool,
    /// The last command sent, as a fixed label (see [`command_label`]).
    pub(crate) last_command: Option<&'static str>,
    /// The folder selected by the last successful [`Session::select`], with
    /// what it reported. Cleared by any command that may change or end the
    /// selection (SELECT, EXAMINE, CLOSE, UNSELECT, LOGOUT), so it is never
    /// stale about which folder is selected (RFC 9051 §6.3.2).
    pub(crate) selected: Option<(String, crate::fetch::SelectInfo)>,
    /// This connection's number (see [`Session::id`]).
    id: u64,
    /// The account it is logged in to (see [`server_key`]): ended sessions
    /// are counted per account (#1227).
    server: u64,
    /// Its `LOGOUT` was answered `BYE` or `OK` (#1129, #1625).
    logged_out: bool,
    /// It authenticated, so the server has a session for it and the
    /// registry knows it (see [`Session::register`]). A connection whose
    /// login was refused never had one, so it proves nothing when it ends
    /// (#1247).
    registered: bool,
    /// How far ahead of the system clock this connection records its drop
    /// (see [`Session::set_clock_ahead`]).
    clock_ahead: Duration,
}

/// How long a server keeps a session after its connection dropped without
/// `LOGOUT`: RFC 9051 §5.4 says an autologout timer, if a server has one, must
/// be at least 30 minutes (#1129). It's the RFC's floor, not a promise: a server
/// with no autologout timer can hold a half-open session longer, a documented
/// residual risk, as the server keeps a session-only keyword for that long.
pub const SERVER_AUTOLOGOUT: Duration = Duration::from_secs(30 * 60);

/// What this process knows of its connections, by [`Session::id`] (#1112,
/// #1129): what a server keeps for a session only lasts while that session
/// does, so a colour kept on this device is proven only once the server has
/// ended the session that kept it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Known {
    /// The connection is open.
    Open,
    /// Dropped without a clean `LOGOUT` at this instant: the server may hold
    /// the session until its autologout.
    Dropped(Instant),
    /// `LOGOUT` answered `BYE` or `OK` (RFC 9051 §6.1.3): the server ended
    /// the session.
    LoggedOut,
}

/// Past this many remembered connections, an ended one is forgotten to make
/// room: a clean logout, or a drop past [`SERVER_AUTOLOGOUT`]. An open
/// connection, or one dropped less than that ago, is never forgotten (they
/// are bounded by the real connections of the last half hour), so a
/// forgotten id of this run has surely ended (#1129, #1154 review).
const KNOWN_MAX: usize = 4096;

/// What this process knows of its connections (see [`Known`]).
#[derive(Debug, Default)]
struct Registry {
    /// Connection id, its account's [`server_key`], its state.
    all: Vec<(u64, u64, Known)>,
    /// Per account, the ended connections that were forgotten, so that
    /// [`Registry::ended_count`] never goes down.
    forgotten: Vec<(u64, usize)>,
}

impl Registry {
    const fn new() -> Self {
        Registry {
            all: Vec::new(),
            forgotten: Vec::new(),
        }
    }

    /// Records connection `id`'s state at `now`, forgetting one ended
    /// connection first when the list is full.
    fn note(&mut self, id: u64, server: u64, known: Known, now: Instant) {
        self.all.retain(|(k, _, _)| *k != id);
        if self.all.len() >= KNOWN_MAX {
            let ended = self.all.iter().position(|(_, _, s)| s.ended(now));
            if let Some(i) = ended {
                let (_, gone, _) = self.all.remove(i);
                match self.forgotten.iter_mut().find(|(k, _)| *k == gone) {
                    Some((_, n)) => *n = n.saturating_add(1),
                    None => self.forgotten.push((gone, 1)),
                }
            }
        }
        self.all.push((id, server, known));
    }

    /// Whether connection `id`'s session has surely ended at `now`. An id
    /// not in the list is this run's (`ours`) only if it was forgotten,
    /// which happens only once it ended; otherwise it's an earlier run's,
    /// ended once `earlier_ended`.
    fn ended(&self, id: u64, now: Instant, ours: bool, earlier_ended: bool) -> bool {
        match self
            .all
            .iter()
            .find(|(k, _, _)| *k == id)
            .map(|(_, _, s)| *s)
        {
            Some(Known::Open) => false,
            Some(Known::Dropped(at)) => dropped_ended(at, now),
            Some(Known::LoggedOut) => true,
            None => ours || earlier_ended,
        }
    }

    /// The sessions of account `server` that have surely ended at `now`
    /// (logged out, or dropped past the autologout), remembered or
    /// forgotten. It never goes down as `now` advances.
    fn ended_count(&self, server: u64, now: Instant) -> usize {
        let forgotten = self
            .forgotten
            .iter()
            .find(|(k, _)| *k == server)
            .map_or(0, |(_, n)| *n);
        self.all
            .iter()
            .filter(|(_, k, s)| *k == server && s.ended(now))
            .count()
            .saturating_add(forgotten)
    }
}

impl Known {
    /// Whether this connection's session has surely ended at `now`.
    fn ended(self, now: Instant) -> bool {
        match self {
            Known::LoggedOut => true,
            Known::Dropped(at) => dropped_ended(at, now),
            Known::Open => false,
        }
    }
}

/// The account a connection is logged in to, as a number: its server
/// (host and port) and user name. Sessions of other accounts, or of another
/// test's server in this process, never change what this one can prove
/// (#1227).
fn server_key(host: &str, port: u16, username: &str) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    (host, port, username).hash(&mut h);
    h.finish()
}

/// Whether a connection dropped at `at` has surely lost its session at `now`.
fn dropped_ended(at: Instant, now: Instant) -> bool {
    now.saturating_duration_since(at) >= SERVER_AUTOLOGOUT
}

static KNOWN: std::sync::Mutex<Registry> = std::sync::Mutex::new(Registry::new());

/// When this process made its first connection: every connection of an
/// earlier run died no later than that, without `LOGOUT`.
static FIRST_CONNECTION: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();

/// This run's id base and how many ids it has handed out (see
/// [`next_session_id`]).
static ID_BASE: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
static IDS_GIVEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Ids fit in an `i64` (see [`next_session_id`]).
const ID_MASK: u64 = i64::MAX as u64;

fn note(id: u64, server: u64, known: Known) {
    if let Ok(mut all) = KNOWN.lock() {
        all.note(id, server, known, Instant::now());
    }
}

/// Whether `id` is one this process handed out.
fn is_this_runs(id: u64) -> bool {
    ID_BASE.get().is_some_and(|base| {
        id.wrapping_sub(*base) & ID_MASK < IDS_GIVEN.load(std::sync::atomic::Ordering::Relaxed)
    })
}

/// Whether the server has surely ended the session of connection `id` at
/// `now` (#1129): its `LOGOUT` was answered `BYE` or `OK`, or it dropped at least
/// [`SERVER_AUTOLOGOUT`] ago. An id this process doesn't know is an earlier
/// run's: see [`earlier_run_ended`]. An open connection hasn't ended.
pub fn session_ended(id: u64, now: Instant) -> bool {
    let earlier = earlier_run_ended(now);
    KNOWN
        .lock()
        .is_ok_and(|all| all.ended(id, now, is_this_runs(id), earlier))
}

/// Whether every session of an earlier run of the app has surely ended at
/// `now`: [`SERVER_AUTOLOGOUT`] after this process's first connection (#1129).
pub fn earlier_run_ended(now: Instant) -> bool {
    let first = *FIRST_CONNECTION.get_or_init(Instant::now);
    now.saturating_duration_since(first) >= SERVER_AUTOLOGOUT
}

/// A number for a new connection: different from every other connection this
/// process makes and, with the start time mixed in, from a past run's (#1023).
/// It fits in an `i64`. It isn't registered until the connection
/// authenticates (see [`Session::register`], #1247).
fn next_session_id() -> u64 {
    use std::sync::atomic::Ordering;
    let base = *ID_BASE.get_or_init(|| {
        let micros = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_micros())
            .unwrap_or(0);
        u64::try_from(micros).unwrap_or(0).wrapping_shl(12)
    });
    FIRST_CONNECTION.get_or_init(Instant::now);
    base.wrapping_add(IDS_GIVEN.fetch_add(1, Ordering::Relaxed)) & ID_MASK
}

impl Drop for Session {
    /// The connection is gone. Unless its `LOGOUT` was answered `BYE` or `OK`, the
    /// server may keep the session until its autologout (#1129). One that
    /// never authenticated had no session to keep (#1247).
    fn drop(&mut self) {
        if self.registered && !self.logged_out {
            note(
                self.id,
                self.server,
                Known::Dropped(Instant::now() + self.clock_ahead),
            );
        }
    }
}

impl std::fmt::Debug for Session {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Session")
            .field("host", &self.host)
            .field("caps", &self.caps)
            .finish_non_exhaustive()
    }
}

/// The untagged responses and the tagged result of one command.
pub(crate) struct Done {
    /// The command's tag, which an `ESEARCH` answer names (RFC 9051
    /// §7.3.4).
    pub(crate) tag: String,
    pub(crate) untagged: Vec<Untagged>,
    pub(crate) status: StatusKind,
    pub(crate) text: RespText,
}

/// What a `SEARCH` answered (RFC 9051 §6.4.4): the numbers it found, or
/// that no answer could be read where the server had to send one (#1923,
/// #1924). Callers decide what an unknown answer means for them; none may
/// read it as "nothing matched".
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SearchAnswer {
    /// What matched, unsorted, with any repeats: empty when the server said
    /// nothing matched, or sent no answer where leaving out an empty one is
    /// what an IMAP4rev1 server does.
    Hits(Vec<u32>),
    /// No answer we could read, from a server that must send one.
    Unknown,
}

impl SearchAnswer {
    /// The hits, or `None` when the answer is unknown.
    pub fn hits(self) -> Option<Vec<u32>> {
        match self {
            Self::Hits(hits) => Some(hits),
            Self::Unknown => None,
        }
    }
}

impl Done {
    /// What a `UID SEARCH` found: the numbers of every `* SEARCH` (RFC
    /// 9051 §7.3.2) and of every `* ESEARCH (TAG "<this tag>") UID ALL ..`
    /// (§7.3.4), which an IMAP4rev2 server sends instead (#1753). One with
    /// no `(TAG ..)` counts too: the correlator is optional in the grammar
    /// (§9, `esearch-response`), and the session runs one command at a
    /// time. An ESEARCH for another command, or without `UID` (sequence
    /// numbers), is not an answer to this one. `None` if the answer held
    /// neither; [`Done::search_answer`] decides what that means. Unsorted,
    /// with any repeats; the ranges were counted against
    /// [`MAX_COMMAND_ITEMS`] as they arrived, so expanding them is bounded.
    fn search_hits(&self) -> Option<Vec<u32>> {
        let mut hits: Option<Vec<u32>> = None;
        for untagged in &self.untagged {
            match untagged {
                Untagged::Search(list) => hits.get_or_insert_with(Vec::new).extend_from_slice(list),
                Untagged::Esearch { tag, uid, all } if answers(tag.as_deref(), *uid, &self.tag) => {
                    let out = hits.get_or_insert_with(Vec::new);
                    for &(low, high) in all {
                        out.extend(low..=high);
                    }
                }
                _ => {}
            }
        }
        hits
    }

    /// What a `UID SEARCH` answered, the one rule for every caller (#1923,
    /// #1924). The hits of [`Done::search_hits`] when there are any (a
    /// `* SEARCH` beside an ESEARCH that can't be read still answers). With
    /// neither a `* SEARCH` nor this command's UID `* ESEARCH`, the answer
    /// is [`SearchAnswer::Unknown`] when any of these holds:
    ///
    /// 1. some other ESEARCH came: one for another tag, one without `UID`,
    ///    or one that can't be read. The server answers in ESEARCH, and this
    ///    answer went wrong. Or a `* SEARCH` came that can't be read, such as
    ///    one with a hit of 0 (#2734): the server answered, and the answer
    ///    went wrong.
    /// 2. the server is IMAP4rev2 only: `caps` lists `IMAP4rev2` and not
    ///    `IMAP4rev1`. It must answer every `SEARCH`, even with nothing
    ///    found (RFC 9051 §6.4.4, §7.3.4). The client never sends
    ///    `ENABLE IMAP4rev2`, so a server that lists both stays in rev1 mode
    ///    (§2.3) and answers with `* SEARCH`.
    /// 3. `must_hold`: the caller knows the searched set holds mail, such as
    ///    a window of sequence numbers below `EXISTS` with no search keys
    ///    (§2.3.1.2), so an answer can't be empty.
    ///
    /// With `must_hold`, an answer with no hits is [`SearchAnswer::Unknown`]
    /// too (#2681): such a set can't match nothing (RFC 3501 §6.4.4,
    /// §7.3.1), so an empty `* SEARCH` is a broken answer, not "it holds
    /// nothing", and a caller must not take its mail as expunged. So is an
    /// answer with no hits beside a `* SEARCH` that can't be read (#2734):
    /// the hits may have been on that line.
    ///
    /// Otherwise nothing matched: RFC 3501 §6.4.4 asks for `* SEARCH` even
    /// when empty, but some IMAP4rev1 servers leave it out, and reading that
    /// as unknown would stall every sparse folder, replay and Sent copy on
    /// them.
    pub(crate) fn search_answer(&self, caps: &[String], must_hold: bool) -> SearchAnswer {
        let bad_search = self
            .untagged
            .iter()
            .any(|u| matches!(u, Untagged::Other { name } if name == "SEARCH"));
        if bad_search {
            tracing::warn!("a UID SEARCH answer held a hit that is not a UID");
        }
        if let Some(hits) = self.search_hits() {
            if must_hold && hits.is_empty() {
                tracing::warn!("a UID SEARCH of a set that holds mail matched nothing");
                return SearchAnswer::Unknown;
            }
            if bad_search && hits.is_empty() {
                return SearchAnswer::Unknown;
            }
            return SearchAnswer::Hits(hits);
        }
        let other_esearch = self.untagged.iter().any(|u| match u {
            Untagged::Esearch { .. } => true,
            Untagged::Other { name } => name == "ESEARCH",
            _ => false,
        });
        let rev2_only = has_cap(caps, "IMAP4rev2") && !has_cap(caps, "IMAP4rev1");
        if other_esearch || bad_search || rev2_only || must_hold {
            SearchAnswer::Unknown
        } else {
            SearchAnswer::Hits(Vec::new())
        }
    }
}

/// Whether an `* ESEARCH` with `tag` and `uid` answers the UID search tagged
/// `ours` (RFC 9051 §7.3.4): it is in UIDs, and for that tag or none.
fn answers(tag: Option<&str>, uid: bool, ours: &str) -> bool {
    uid && tag.is_none_or(|t| t == ours)
}

fn valid_credential(value: &str) -> bool {
    !value.is_empty() && !value.contains(['\0', '\r', '\n'])
}

pub(crate) fn has_cap(caps: &[String], name: &str) -> bool {
    caps.iter().any(|c| c.eq_ignore_ascii_case(name))
}

fn caps_from_code(text: &RespText) -> Option<Vec<String>> {
    match &text.code {
        Some(Code::Capability(caps)) => Some(caps.clone()),
        _ => None,
    }
}

impl Session {
    /// This connection's number, the same for its whole life and different for
    /// every new connection (#1023): what a server keeps "for the remainder of
    /// the current session only" (RFC 9051 §7.1) is told apart by it.
    pub fn id(&self) -> u64 {
        self.id
    }

    /// How many sessions of this connection's account (same server, port
    /// and user) have surely ended at `now`: logged out cleanly, or dropped
    /// at least [`SERVER_AUTOLOGOUT`] ago (#1129), plus one once an earlier
    /// run's have (see [`earlier_run_ended`]). It never goes down as `now`
    /// advances (a forgotten one still counts), so a colour that wasn't
    /// provable is tried again only once this changes: no new ended session,
    /// no new proof. Per account (#1227): another account's logout proves
    /// nothing here. No high-water mark across calls: a caller judging a
    /// clock ahead (a test's `session_clock_ahead`) would freeze it for
    /// every other caller.
    pub fn sessions_ended(&self, now: Instant) -> usize {
        KNOWN
            .lock()
            .map_or(0, |all| all.ended_count(self.server, now))
            .saturating_add(usize::from(earlier_run_ended(now)))
    }

    /// Tests: this connection records its drop `ahead` of the system clock, the
    /// clock [`session_ended`] is then asked with (#1129). Zero by default.
    pub fn set_clock_ahead(&mut self, ahead: Duration) {
        self.clock_ahead = ahead;
    }

    /// Connects over TLS and logs in.
    ///
    /// Credentials are only ever sent after the TLS handshake has
    /// succeeded. With [`ImapSecurity::StartTls`], a server that does not
    /// offer STARTTLS fails with [`ImapError::StartTlsNotOffered`].
    pub async fn connect(
        config: &ImapConfig,
        username: &str,
        password: &Secret,
    ) -> Result<Session, ImapError> {
        Self::connect_auth(config, username, &ImapAuth::Password(password.clone())).await
    }

    /// [`Session::connect`] with a password or an OAuth access token.
    pub async fn connect_auth(
        config: &ImapConfig,
        username: &str,
        auth: &ImapAuth,
    ) -> Result<Session, ImapError> {
        Self::connect_reporting_alert(config, username, auth)
            .await
            .map_err(|failure| failure.error)
    }

    /// [`Session::connect_auth`], keeping the server's `[ALERT]` text when
    /// the login is refused (#885), for setup to show. The outcome still
    /// comes from the response code alone; the alert is display only.
    pub async fn connect_reporting_alert(
        config: &ImapConfig,
        username: &str,
        auth: &ImapAuth,
    ) -> Result<Session, crate::LoginFailure> {
        if config.host.is_empty() || config.host.chars().any(|c| c.is_control() || c == ' ') {
            return Err(ImapError::InvalidInput.into());
        }
        let secret = match auth {
            ImapAuth::Password(s) | ImapAuth::XOAuth2(s) => s,
        };
        if !valid_credential(username) || !valid_credential(secret.expose()) {
            return Err(ImapError::InvalidInput.into());
        }
        // XOAUTH2 separates its fields with ^A: neither may contain one.
        if matches!(auth, ImapAuth::XOAuth2(_))
            && (username.contains('\u{1}') || secret.expose().contains('\u{1}'))
        {
            return Err(ImapError::InvalidInput.into());
        }
        let host = config.host.as_str();
        let server = server_key(host, config.port, username);
        let timeout = config.command_timeout;
        let tcp = connect_tcp(host, config.port, config.connect_timeout).await?;
        tracing::debug!(host, port = config.port, "IMAP connected");

        let (conn, greeting) = match config.security {
            ImapSecurity::ImplicitTls => {
                let tls = tls::handshake(host, &config.extra_root_certs, timeout, tcp).await?;
                let mut conn = Connection::new(Box::new(tls), config.limits);
                let greeting = read_greeting(&mut conn, timeout).await?;
                (conn, greeting)
            }
            ImapSecurity::StartTls => {
                let conn = Connection::new(Box::new(tcp), config.limits);
                start_tls(conn, config).await?
            }
        };

        let mut session = Session {
            conn,
            caps: Vec::new(),
            tags: Tags::default(),
            command_timeout: timeout,
            host: config.host.clone(),
            qresync_enabled: false,
            last_command: None,
            selected: None,
            id: next_session_id(),
            server,
            logged_out: false,
            registered: false,
            clock_ahead: Duration::ZERO,
        };
        let (condition, greeting_text) = greeting;
        if condition == Condition::PreAuth {
            // RFC 9051 §7.1.4: the server holds a session from the greeting.
            session.register();
        }
        // RFC 9051 §6.2.1: after STARTTLS, forget anything learned before;
        // start_tls returns no greeting caps for that reason.
        session.caps = match caps_from_code(&greeting_text) {
            Some(caps) => caps,
            None => session.capability().await?,
        };
        if condition == Condition::PreAuth {
            // RFC 9051 §7.1.4: already authenticated, over TLS.
            return Ok(session);
        }
        session.login(username, auth).await?;
        session.register();
        tracing::debug!(host, "IMAP logged in");
        Ok(session)
    }

    /// The connection authenticated: the server now holds a session for
    /// it, open until it logs out or drops (#1129). Only from here is it
    /// in the registry, so a refused login never counts as an ended session
    /// (#1247).
    fn register(&mut self) {
        self.registered = true;
        note(self.id, self.server, Known::Open);
    }

    /// A logged-in session over `io`, for tests that script the server.
    #[cfg(test)]
    pub(crate) fn from_io(io: Box<dyn Io>, caps: &[&str], command_timeout: Duration) -> Session {
        Session::from_io_with_limits(io, caps, command_timeout, Limits::default())
    }

    /// [`Session::from_io`] with these limits.
    #[cfg(test)]
    pub(crate) fn from_io_with_limits(
        io: Box<dyn Io>,
        caps: &[&str],
        command_timeout: Duration,
        limits: Limits,
    ) -> Session {
        let mut session = Session {
            conn: Connection::new(io, limits),
            caps: caps.iter().map(|c| (*c).to_string()).collect(),
            tags: Tags::default(),
            command_timeout,
            host: "test.example.org".into(),
            qresync_enabled: false,
            last_command: None,
            selected: None,
            id: next_session_id(),
            server: 0,
            logged_out: false,
            registered: false,
            clock_ahead: Duration::ZERO,
        };
        session.register();
        session
    }

    /// The server's capabilities, as last reported.
    pub fn capabilities(&self) -> &[String] {
        &self.caps
    }

    /// The host name connected to.
    pub fn host(&self) -> &str {
        &self.host
    }

    /// Sends a command and collects its responses within the command
    /// timeout.
    async fn run(&mut self, name: &str, args: &[Arg<'_>]) -> Result<Done, ImapError> {
        // A poisoned connection is out of step (#614): nothing more is sent
        // on it, whether or not the caller checked (#1285 review).
        if self.conn.is_poisoned() {
            return Err(ImapError::ConnectionClosed);
        }
        self.last_command = Some(command_label(name, args));
        if ["SELECT", "EXAMINE", "CLOSE", "UNSELECT", "LOGOUT"]
            .iter()
            .any(|c| name.eq_ignore_ascii_case(c))
        {
            self.selected = None;
            // The new folder's count comes with its answer (#2341 review).
            self.conn.known_exists = None;
        }
        let cmd = command::build(self.tags.next(), name, args)?;
        let limit = self.command_timeout;
        // A LOGIN line carries the password: wiped after sending (#521).
        let wipe = if name.eq_ignore_ascii_case("LOGIN") {
            Wipe::Yes
        } else {
            Wipe::No
        };
        let result = within(limit, exchange(&mut self.conn, cmd.tag, cmd.segments, wipe)).await;
        // A timeout leaves the command's reply still to come (#614).
        self.conn.note_within(&result);
        self.poison_unless_read_only(command_label(name, args), &result);
        result?
    }

    /// After an answer over a limit that `exchange` read past, so the
    /// connection is in step, poisons the session unless the command is on
    /// [`READ_ONLY_COMMANDS`] (#1512). The caller gets an error and treats
    /// the command as not done, but the server may have done it (the reply
    /// was dropped with the rest, `OK` or not): after `ENABLE QRESYNC` it
    /// sends `VANISHED` (RFC 7162 §3.2.10, RFC 5161 §3.1), after `SELECT` it
    /// has the folder selected (RFC 9051 §6.3.2), after `LOGIN` or
    /// `AUTHENTICATE` the session may be logged in (§6.2). A session kept
    /// with the wrong state is worse than a reconnect, which re-reads it.
    fn poison_unless_read_only(
        &mut self,
        label: &str,
        result: &Result<Result<Done, ImapError>, ImapError>,
    ) {
        if matches!(
            result,
            Ok(Err(ImapError::ResponseTooLarge | ImapError::LineTooLong))
        ) && !READ_ONLY_COMMANDS.contains(&label)
        {
            self.conn.poison();
        }
    }

    pub(crate) async fn run_command(
        &mut self,
        name: &str,
        args: &[Arg<'_>],
    ) -> Result<Done, ImapError> {
        self.run(name, args).await
    }

    /// [`Session::run_command`] for a command that asked for data of a known
    /// size: a literal over `max_literal` bytes fails with
    /// [`ImapError::ResponseTooLarge`] before it is buffered (#1286). The
    /// session's own limits apply again afterwards, whatever the result.
    pub(crate) async fn run_capped(
        &mut self,
        name: &str,
        args: &[Arg<'_>],
        max_literal: usize,
    ) -> Result<Done, ImapError> {
        self.conn.cap_next_literals(max_literal);
        let result = self.run(name, args).await;
        self.conn.end_command();
        result
    }

    /// Whether an earlier error left this session's connection in an
    /// unknown state: it closed, a command timed out (its reply may still
    /// arrive), the server sent something unreadable (#614), or an answer
    /// over a limit was read past to a command that may have changed the
    /// server's state (#1512). Never cleared;
    /// such a session should be dropped, not used again.
    pub fn is_poisoned(&self) -> bool {
        self.conn.is_poisoned()
    }

    /// A shared count of the bytes read from the server on this connection
    /// so far, greeting and login included (#2340). It only grows. A caller
    /// waiting on a command can watch it to tell a server that is slow but
    /// still sending from one that went silent, and give up on silence
    /// sooner than the command timeout.
    pub fn received_bytes(&self) -> std::sync::Arc<std::sync::atomic::AtomicU64> {
        self.conn.received()
    }

    /// Whose FETCH lines over the line cap the last answer read past held
    /// (#1916): the UID at the start of each, `None` where it isn't known.
    pub(crate) fn long_lines(&self) -> &[Option<u32>] {
        self.conn.long_lines()
    }

    /// The last command sent on this session as a fixed label, e.g.
    /// `"SELECT"` or `"UID FETCH"`, for logging which step failed. Never
    /// holds arguments or server text.
    pub fn last_command(&self) -> Option<&'static str> {
        self.last_command
    }

    /// `CAPABILITY` (RFC 9051 §6.1.1).
    async fn capability(&mut self) -> Result<Vec<String>, ImapError> {
        let done = self.run("CAPABILITY", &[]).await?;
        expect_ok(&done)?;
        capabilities_in(&done).ok_or(ImapError::Protocol)
    }

    /// With a password: `AUTHENTICATE PLAIN` if offered (RFC 9051 §6.2.2,
    /// RFC 4616), otherwise `LOGIN` (§6.2.3) unless `LOGINDISABLED` is
    /// advertised. With a token: `AUTHENTICATE XOAUTH2`, which the server
    /// must offer.
    pub(crate) async fn login(
        &mut self,
        username: &str,
        auth: &ImapAuth,
    ) -> Result<(), crate::LoginFailure> {
        let password = match auth {
            ImapAuth::Password(password) => password,
            ImapAuth::XOAuth2(token) => {
                // No usable mechanism: not a rejection of the credentials
                // (#802 review), so it isn't "sign in again".
                if !has_cap(&self.caps, "AUTH=XOAUTH2") {
                    return Err(ImapError::AuthRejected.into());
                }
                let done = self.authenticate_xoauth2(username, token).await?;
                return self.after_login(done).await;
            }
        };
        let done = if has_cap(&self.caps, "AUTH=PLAIN") {
            self.authenticate_plain(username, password).await?
        } else if has_cap(&self.caps, "LOGINDISABLED") {
            return Err(ImapError::LoginDisabled.into());
        } else {
            self.run(
                "LOGIN",
                &[
                    Arg::Str(username.as_bytes()),
                    Arg::Str(password.expose().as_bytes()),
                ],
            )
            .await?
        };
        self.after_login(done).await
    }

    /// The end of a login: the server's answer, then its capabilities.
    async fn after_login(&mut self, done: Done) -> Result<(), crate::LoginFailure> {
        if done.status != StatusKind::Ok {
            return Err(crate::LoginFailure {
                error: login_refusal(&done),
                alert: alert_in(&done),
            });
        }
        // Capabilities may change after login (RFC 9051 §6.2.2).
        self.caps = match caps_from_code(&done.text).or_else(|| capabilities_in(&done)) {
            Some(caps) => caps,
            None => self.capability().await?,
        };
        Ok(())
    }

    /// Google's XOAUTH2 (developers.google.com/gmail/imap/xoauth2-protocol):
    /// the token after the server's `+`. A refused token comes back as a
    /// second `+` with an error description, which is answered with an
    /// empty line; the server then sends `NO`. The token is never logged.
    async fn authenticate_xoauth2(
        &mut self,
        username: &str,
        token: &Secret,
    ) -> Result<Done, ImapError> {
        self.last_command = Some("AUTHENTICATE");
        let tag = self.tags.next();
        let start = format!("{tag} AUTHENTICATE XOAUTH2\r\n").into_bytes();
        // The token's copies are wiped after use (#521): the payload, its
        // base64 and the line sent (`exchange` wipes every segment).
        let mut payload = Zeroizing::new(String::with_capacity(
            username.len() + token.expose().len() + 20,
        ));
        payload.push_str("user=");
        payload.push_str(username);
        payload.push_str("\x01auth=Bearer ");
        payload.push_str(token.expose());
        payload.push_str("\x01\x01");
        let response = line(&Zeroizing::new(b64::encode(payload.as_bytes())));
        let limit = self.command_timeout;
        let result = within(
            limit,
            exchange(
                &mut self.conn,
                tag,
                vec![start, response, b"\r\n".to_vec()],
                Wipe::Yes,
            ),
        )
        .await;
        // A timeout, or a refusal that broke off mid-exchange, leaves the
        // session in an unknown state (#614); so does an answer over a limit
        // that was read past: the server may have logged us in (#1512).
        self.conn.note_within(&result);
        self.poison_unless_read_only("AUTHENTICATE", &result);
        result?
    }

    async fn authenticate_plain(
        &mut self,
        username: &str,
        password: &Secret,
    ) -> Result<Done, ImapError> {
        self.last_command = Some("AUTHENTICATE");
        let tag = self.tags.next();
        let start = format!("{tag} AUTHENTICATE PLAIN\r\n").into_bytes();
        // RFC 4616 §2: empty authzid, NUL, authcid, NUL, passwd.
        // Sized up front, so it never grows and leaves a copy behind, and
        // wiped after use (#521).
        let mut payload = Zeroizing::new(Vec::with_capacity(
            username.len() + password.expose().len() + 2,
        ));
        payload.push(0);
        payload.extend_from_slice(username.as_bytes());
        payload.push(0);
        payload.extend_from_slice(password.expose().as_bytes());
        let response = line(&Zeroizing::new(b64::encode(&payload)));
        let limit = self.command_timeout;
        let result = within(
            limit,
            exchange(&mut self.conn, tag, vec![start, response], Wipe::Yes),
        )
        .await;
        self.conn.note_within(&result);
        // As for XOAUTH2: the server may have logged us in (#1512).
        self.poison_unless_read_only("AUTHENTICATE", &result);
        result?
    }

    /// The personal namespace prefix (RFC 2342), such as `INBOX.`, when the
    /// server advertises `NAMESPACE` (or IMAP4rev2, which includes it) and
    /// has one; `None` otherwise, and for an empty prefix. Personal folders
    /// are created under it. A prefix that isn't UTF-8, is too long or
    /// contains control characters is ignored.
    pub async fn personal_namespace(&mut self) -> Result<Option<String>, ImapError> {
        if !has_cap(&self.caps, "NAMESPACE") && !has_cap(&self.caps, "IMAP4rev2") {
            return Ok(None);
        }
        let done = self.run("NAMESPACE", &[]).await?;
        expect_ok(&done)?;
        let prefix = done.untagged.into_iter().find_map(|u| match u {
            Untagged::Namespace { personal } => personal,
            _ => None,
        });
        Ok(prefix
            .and_then(|(raw, _)| String::from_utf8(raw).ok())
            .filter(|p| {
                !p.is_empty() && p.len() <= MAX_NAMESPACE_PREFIX && !p.chars().any(char::is_control)
            }))
    }

    /// Lists every folder (`LIST "" "*"`, RFC 9051 §6.3.9), asking for
    /// SPECIAL-USE attributes when the server supports them (RFC 6154 §5.1),
    /// and works out each folder's role.
    pub async fn list_folders(&mut self) -> Result<FolderList, ImapError> {
        let special_use = has_cap(&self.caps, "SPECIAL-USE")
            && (has_cap(&self.caps, "LIST-EXTENDED") || has_cap(&self.caps, "IMAP4rev2"));
        let mut args = vec![Arg::Str(b""), Arg::Str(b"*")];
        if special_use {
            args.push(Arg::Raw("RETURN (SPECIAL-USE)"));
        }
        let done = self.run("LIST", &args).await?;
        expect_ok(&done)?;

        let mut folders: Vec<ImapFolder> = Vec::new();
        // A set, not a scan: a server may list 100,000 names (#1285).
        let mut seen: HashSet<String> = HashSet::new();
        let mut skipped = 0usize;
        let mut skipped_names: HashSet<String> = HashSet::new();
        for untagged in done.untagged {
            let Untagged::List(item) = untagged else {
                continue;
            };
            // RFC 5258 §3.4: a folder that does not exist.
            if item
                .attributes
                .iter()
                .any(|a| a.eq_ignore_ascii_case("\\NonExistent"))
            {
                continue;
            }
            // A NUL is never in a mailbox name (RFC 9051 §9): the entry is
            // skipped, as one that isn't UTF-8, rather than renamed into
            // another folder's name (#2476 review). One stored before (a
            // literal name was read as sent) is kept, as a long one is, not
            // removed with its messages.
            if item.name.contains(&0) {
                skipped += 1;
                if let Ok(name) = String::from_utf8(item.name) {
                    skipped_names.insert(name);
                }
                continue;
            }
            if item.name.len() > MAX_FOLDER_NAME_BYTES {
                skipped += 1;
                if let Ok(name) = String::from_utf8(item.name) {
                    skipped_names.insert(name);
                }
                continue;
            }
            let Ok(raw_name) = String::from_utf8(item.name) else {
                skipped += 1;
                continue;
            };
            // No name at all (`""`): nothing to select, so no folder.
            if raw_name.is_empty() {
                skipped += 1;
                continue;
            }
            // The first copy of a name wins.
            if seen.contains(&raw_name) {
                continue;
            }
            if folders.len() >= MAX_FOLDERS {
                return Err(ImapError::ResponseTooLarge);
            }
            seen.insert(raw_name.clone());
            // RFC 9051 §5.1: INBOX is case-insensitive.
            let name = if raw_name.eq_ignore_ascii_case("INBOX") {
                "INBOX".to_string()
            } else {
                mutf7::decode(&raw_name).unwrap_or_else(|_| raw_name.clone())
            };
            folders.push(ImapFolder {
                raw_name,
                name,
                delimiter: item.delimiter,
                attributes: item.attributes,
                role: None,
                virtual_role: None,
            });
        }
        if skipped > 0 {
            tracing::warn!(
                skipped,
                "skipped folders whose names are empty, hold a NUL, are not UTF-8 or are too long"
            );
        }

        let delimiters: Vec<Option<String>> = folders
            .iter()
            .map(|f| f.delimiter.map(String::from))
            .collect();
        let candidates: Vec<roles::Candidate<'_>> = folders
            .iter()
            .zip(&delimiters)
            .map(|(f, d)| roles::Candidate {
                name: &f.name,
                delimiter: d.as_deref(),
                attributes: &f.attributes,
            })
            .collect();
        let assigned = roles::assign(&candidates);
        let gmail = self.quirks().contains(&ServerQuirk::GmailLabels);
        for (folder, role) in folders.iter_mut().zip(assigned) {
            folder.role = role;
            folder.virtual_role = role
                .is_none()
                .then(|| roles::virtual_role(&folder.attributes, gmail))
                .flatten();
        }
        tracing::debug!(host = %self.host, count = folders.len(), "IMAP folders listed");
        Ok(FolderList {
            folders,
            skipped: skipped_names,
        })
    }

    /// Logs out and closes the connection, ignoring errors (RFC 9051 §6.1.3).
    pub async fn logout(mut self) {
        let _ = within(Duration::from_secs(5), async {
            // Only the server's `BYE` or `OK` proves it ended the session
            // (#1129). RFC 9051 §6.1.3: it MUST send an untagged `BYE` before
            // the tagged `OK`. The exchange stops at that `BYE` as soon as it
            // is read (`push_untagged`, the only source of `ServerBye` in a
            // command's answer), so it counts whatever follows: the `OK`, the
            // connection closing, or nothing until the limit here (#1625).
            // A `BYE` during any other command stays an error.
            let ended = match self.run("LOGOUT", &[]).await {
                Ok(done) => expect_ok(&done).is_ok(),
                Err(e) => matches!(e, ImapError::ServerBye),
            };
            if ended {
                self.logged_out = true;
                if self.registered {
                    note(self.id, self.server, Known::LoggedOut);
                }
            }
            self.conn.shutdown().await;
        })
        .await;
    }
}

/// What [`save_folder_list`] did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SavedFolders {
    /// The ids of the listed folders, in the order they were listed.
    pub ids: Vec<FolderId>,
    /// Folders the server no longer has, now removed with their messages.
    pub removed: Vec<FolderId>,
    /// Moves queued into the removed folders, and into folders just marked
    /// not selectable (#2513), undone and dropped (#1430), for the caller to
    /// report.
    pub dropped: Vec<DroppedOp>,
    /// Kept folders just marked not selectable because their name holds a
    /// NUL (#2480), for the caller to report as changed. Empty once marked.
    pub marked: Vec<FolderId>,
}

/// Saves listed folders to the store in one transaction, keyed by their
/// raw names. Sync state already stored (UIDVALIDITY, UIDNEXT,
/// HIGHESTMODSEQ, subscription) is kept. Returns the folder ids in the same
/// order as `folders`. On error nothing is saved. Folders the server no
/// longer lists are removed (see [`save_folder_list`]). It drops what
/// [`SavedFolders::dropped`] would report: the app's paths call
/// [`save_folder_list`] and report it (#1430).
pub fn save_folders(
    store: &Store,
    account: AccountId,
    folders: &FolderList,
) -> Result<Vec<FolderId>, ImapError> {
    Ok(save_folder_list(store, account, folders)?.ids)
}

/// [`save_folders`], also saying which folders were removed (#323).
///
/// `folders` must be a complete, successful `LIST`. Stored folders it
/// doesn't contain are gone from the server (deleted or renamed by another
/// client) and are removed with their messages and queued changes; rules
/// that moved mail to them are turned off with a note. Three exceptions: a
/// standard folder (a role from SPECIAL-USE or its name) that is gone under
/// its old name but whose role now belongs to a newly listed folder is
/// renamed to it instead, keeping its row; a virtual folder (#390), such as
/// Gmail's Starred, is renamed the same way by its virtual role, but only
/// when exactly one such folder is gone and exactly one is newly listed
/// (#461); and the Inbox is never removed.
/// An empty list removes nothing: a server always has an Inbox, so an empty
/// answer can't be trusted.
pub fn save_folder_list(
    store: &Store,
    account: AccountId,
    folders: &FolderList,
) -> Result<SavedFolders, ImapError> {
    let stored = store.list_folders(account)?;
    let listed: std::collections::HashSet<&str> =
        folders.iter().map(|f| f.raw_name.as_str()).collect();
    let mut existing: HashMap<String, NewFolder> = stored
        .iter()
        .map(|f| (f.details.remote_name.clone(), f.details.clone()))
        .collect();
    let gone: Vec<&mailcrane_store::Folder> = if folders.is_empty() {
        Vec::new()
    } else {
        stored
            .iter()
            .filter(|f| !listed.contains(f.details.remote_name.as_str()))
            .filter(|f| !f.details.remote_name.eq_ignore_ascii_case("INBOX"))
            // A name `list_folders` skipped for its length (#1286): the
            // folder is still there, just unknown, and keeps its messages.
            // One no longer listed at all is gone (#1286 review).
            .filter(|f| !folders.skipped.contains(&f.details.remote_name))
            .collect()
    };
    // A standard folder gone under its old name, whose role a newly listed
    // folder now has: the same folder, renamed elsewhere. A virtual folder
    // (#390) the same way, by its virtual role: Gmail renames
    // "[Gmail]/Starred" when its interface language changes, and the folder
    // keeps its messages and rules instead of being removed and fetched
    // again (#461).
    let mut renames: Vec<(FolderId, String, String)> = Vec::new();
    let mut removed = Vec::new();
    // Counts and sets, not scans: a server may list 10,000 folders that
    // all carry `\Junk` (#1285 review).
    let mut gone_virtual: HashMap<VirtualRole, usize> = HashMap::new();
    for kind in gone
        .iter()
        .filter(|f| f.details.role.is_none())
        .filter_map(|f| f.details.virtual_role)
    {
        let count = gone_virtual.entry(kind).or_default();
        *count = count.saturating_add(1);
    }
    // Rename targets already taken by an earlier gone folder.
    let mut claimed: HashSet<String> = HashSet::new();
    // Per role, how far into `folders` the search has gone: a folder passed
    // over was taken (an existing name or a rename target) and stays taken.
    let mut cursors: Vec<(mailcrane_store::FolderRole, usize)> = Vec::new();
    for f in gone {
        let found = match (f.details.role, f.details.virtual_role) {
            (Some(role), _) => {
                let at = match cursors.iter().position(|(r, _)| *r == role) {
                    Some(i) => i,
                    None => {
                        cursors.push((role, 0));
                        cursors.len().saturating_sub(1)
                    }
                };
                let start = cursors.get(at).map_or(folders.len(), |c| c.1);
                let hit = folders
                    .get(start..)
                    .unwrap_or_default()
                    .iter()
                    .position(|l| {
                        l.role == Some(role)
                            && !existing.contains_key(&l.raw_name)
                            && !claimed.contains(&l.raw_name)
                    })
                    .map(|i| start.saturating_add(i));
                if let Some(cursor) = cursors.get_mut(at) {
                    cursor.1 = hit.map_or(folders.len(), |i| i.saturating_add(1));
                }
                hit.and_then(|i| folders.get(i))
            }
            // Several folders can share a virtual role (every `\Flagged`
            // one), so only an unambiguous pair is the same folder renamed:
            // exactly one gone and exactly one newly listed (#482 review).
            (None, Some(kind)) if gone_virtual.get(&kind) == Some(&1) => {
                let mut listed = folders.iter().filter(|l| {
                    l.role.is_none()
                        && l.virtual_role == Some(kind)
                        && !existing.contains_key(&l.raw_name)
                        && !claimed.contains(&l.raw_name)
                });
                match (listed.next(), listed.next()) {
                    (Some(only), None) => Some(only),
                    _ => None,
                }
            }
            _ => None,
        };
        match found {
            Some(l) => {
                if let Some(old) = existing.remove(&f.details.remote_name) {
                    existing.insert(l.raw_name.clone(), old);
                }
                claimed.insert(l.raw_name.clone());
                renames.push((f.id, l.raw_name.clone(), l.name.clone()));
            }
            None => removed.push(f.id),
        }
    }
    let rows: Vec<NewFolder> = folders
        .iter()
        .map(|f| {
            let old = existing.get(&f.raw_name);
            NewFolder {
                account_id: account,
                remote_name: f.raw_name.clone(),
                display_name: f.name.clone(),
                delimiter: f.delimiter.map(String::from),
                role: f.role,
                uidvalidity: old.and_then(|o| o.uidvalidity),
                uidnext: old.and_then(|o| o.uidnext),
                highestmodseq: old.and_then(|o| o.highestmodseq),
                is_subscribed: old.is_none_or(|o| o.is_subscribed),
                selectable: !f
                    .attributes
                    .iter()
                    .any(|a| a.eq_ignore_ascii_case("\\Noselect")),
                // Starred and Gmail's Important (#390), from `list_folders`.
                virtual_role: f.virtual_role,
            }
        })
        .collect();
    // A stored name holding a NUL that `list_folders` skipped (#2476): the
    // folder is still there, but CHAR8 excludes NUL (RFC 9051 §4.3), so no
    // command can name it. It keeps its row and messages and is marked not
    // selectable, so a sync passes over it as over a `\Noselect` folder
    // instead of failing on it every pass (#2480). Nothing marks it
    // selectable again: it isn't in `rows`. Stored names are `String`s, so
    // one that isn't UTF-8 can't be stored and needs no case here. An empty
    // list marks nothing, as it removes nothing.
    let unselectable: Vec<FolderId> = if folders.is_empty() {
        Vec::new()
    } else {
        stored
            .iter()
            .filter(|f| f.details.selectable && f.details.remote_name.contains('\0'))
            .filter(|f| !listed.contains(f.details.remote_name.as_str()))
            .filter(|f| folders.skipped.contains(&f.details.remote_name))
            .map(|f| f.id)
            .collect()
    };
    let (ids, dropped) = store.apply_folder_list(&renames, &rows, &removed, &unselectable)?;
    Ok(SavedFolders {
        ids,
        removed,
        dropped,
        marked: unselectable,
    })
}

/// The commands whose answer over a limit, once read past, keeps the
/// session usable (#1512): the server's state doesn't change, and the
/// session tracks nothing from their untagged data, so dropping that data
/// loses nothing but this command's result, which the caller sees as an
/// error. Labels as [`command_label`] gives them, so `UID FETCH`, not `UID`.
/// Every other command poisons the session instead.
///
/// - `FETCH`, `UID FETCH`: the fetch paths ask for `BODY.PEEK[]` and
///   `BODY.PEEK[HEADER...]`, which don't set `\Seen` (RFC 9051 §6.4.5); a
///   flag change a non-peek fetch made would be re-read on the next sync.
///   Header batches are halved and prefetch batches skipped on this error
///   (`fetch.rs`), which needs the session kept.
/// - `SEARCH`, `UID SEARCH` (§6.4.4), `LIST` (§6.3.9), `STATUS` (§6.3.11),
///   `NAMESPACE` (§6.3.10): reads only.
///
/// Not on it, among others: `NOOP` (its `EXISTS` and `EXPUNGE` are what it
/// is for), `CAPABILITY` (its answer drives what the session does next),
/// `SELECT`, `EXAMINE`, `ENABLE`, `LOGIN`, `AUTHENTICATE`, and every command
/// that changes mail, whose callers already treat an error as "unknown".
pub(crate) const READ_ONLY_COMMANDS: &[&str] = &[
    "FETCH",
    "UID FETCH",
    "SEARCH",
    "UID SEARCH",
    "LIST",
    "STATUS",
    "NAMESPACE",
];

/// A fixed label for a command, safe to log: the command name, and for `UID`
/// its subcommand, e.g. `"UID FETCH"`. Never an argument. A name not in the
/// list becomes `"OTHER"`, so nothing that came from data can reach a log.
pub(crate) fn command_label(name: &str, args: &[Arg<'_>]) -> &'static str {
    const NAMES: &[&str] = &[
        "APPEND",
        "AUTHENTICATE",
        "CAPABILITY",
        "CLOSE",
        "CREATE",
        "DELETE",
        "ENABLE",
        "EXAMINE",
        "EXPUNGE",
        "FETCH",
        "ID",
        "IDLE",
        "LIST",
        "LOGIN",
        "LOGOUT",
        "NAMESPACE",
        "NOOP",
        "RENAME",
        "SEARCH",
        "SELECT",
        "STARTTLS",
        "STATUS",
        "STORE",
        "UNSELECT",
    ];
    const UID: &[&str] = &[
        "UID COPY",
        "UID EXPUNGE",
        "UID FETCH",
        "UID MOVE",
        "UID SEARCH",
        "UID STORE",
    ];
    if name.eq_ignore_ascii_case("UID") {
        let Some(Arg::Raw(sub)) = args.first() else {
            return "UID";
        };
        return UID
            .iter()
            .find(|label| {
                label
                    .strip_prefix("UID ")
                    .is_some_and(|l| l.eq_ignore_ascii_case(sub))
            })
            .copied()
            .unwrap_or("UID");
    }
    NAMES
        .iter()
        .find(|label| label.eq_ignore_ascii_case(name))
        .copied()
        .unwrap_or("OTHER")
}

pub(crate) fn expect_ok(done: &Done) -> Result<(), ImapError> {
    if done.status == StatusKind::Ok {
        Ok(())
    } else {
        Err(ImapError::CommandFailed)
    }
}

fn capabilities_in(done: &Done) -> Option<Vec<String>> {
    done.untagged.iter().find_map(|u| match u {
        Untagged::Capability(caps) => Some(caps.clone()),
        _ => None,
    })
}

/// Reads the server greeting (RFC 9051 §7.1).
async fn read_greeting(
    conn: &mut Connection,
    limit: Duration,
) -> Result<(Condition, RespText), ImapError> {
    match within(limit, conn.read_response()).await?? {
        Response::Untagged(Untagged::Condition { condition, text }) => match condition {
            Condition::Ok | Condition::PreAuth => Ok((condition, text)),
            Condition::Bye => Err(ImapError::ServerBye),
            Condition::No | Condition::Bad => Err(ImapError::Protocol),
        },
        _ => Err(ImapError::Protocol),
    }
}

/// The STARTTLS upgrade (RFC 9051 §6.2.1). Nothing but `CAPABILITY` and
/// `STARTTLS` is sent in clear text.
async fn start_tls(
    mut conn: Connection,
    config: &ImapConfig,
) -> Result<(Connection, (Condition, RespText)), ImapError> {
    let limit = config.command_timeout;
    let (condition, greeting) = read_greeting(&mut conn, limit).await?;
    if condition == Condition::PreAuth {
        // Already authenticated in clear text: STARTTLS is no longer
        // allowed, so we cannot secure this connection.
        return Err(ImapError::StartTlsNotOffered);
    }
    let mut tags = Tags::default();
    let caps = match caps_from_code(&greeting) {
        Some(caps) => caps,
        None => {
            let cmd = command::build(tags.next(), "CAPABILITY", &[])?;
            let done =
                within(limit, exchange(&mut conn, cmd.tag, cmd.segments, Wipe::No)).await??;
            expect_ok(&done)?;
            capabilities_in(&done).ok_or(ImapError::Protocol)?
        }
    };
    if !has_cap(&caps, "STARTTLS") {
        return Err(ImapError::StartTlsNotOffered);
    }
    let cmd = command::build(tags.next(), "STARTTLS", &[])?;
    let done = within(limit, exchange(&mut conn, cmd.tag, cmd.segments, Wipe::No)).await??;
    if done.status != StatusKind::Ok {
        return Err(ImapError::StartTlsNotOffered);
    }
    // Bytes after the tagged OK were sent before TLS and could have been
    // injected by someone in the middle (CVE-2011-0411 class); refuse them.
    if conn.has_buffered() {
        return Err(ImapError::TlsFailure);
    }
    let io: Box<dyn Io> = conn.into_io();
    let tls = tls::handshake(&config.host, &config.extra_root_certs, limit, io).await?;
    let conn = Connection::new(Box::new(tls), config.limits);
    // The greeting's text and code are from before TLS: drop them.
    let empty = RespText {
        code: None,
        text: String::new(),
    };
    Ok((conn, (Condition::Ok, empty)))
}

/// `text` and CRLF, as one line to send, in a buffer sized up front so it
/// never grows and leaves a copy of a secret behind (#521).
fn line(text: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(text.len() + 2);
    out.extend_from_slice(text.as_bytes());
    out.extend_from_slice(b"\r\n");
    out
}

/// Whether `exchange` wipes what it sent: only for a command carrying a
/// password or token (`LOGIN`, `AUTHENTICATE`), never for others such as a
/// large `APPEND` (#590 review).
#[derive(Clone, Copy, PartialEq, Eq)]
enum Wipe {
    Yes,
    No,
}

/// Sends `segments`, waiting for a `+` continuation between them, and
/// collects responses until the one tagged `tag`. Everything read counts
/// against [`Limits::max_command_bytes`] (#1286).
async fn exchange(
    conn: &mut Connection,
    tag: String,
    segments: Vec<Vec<u8>>,
    wipe: Wipe,
) -> Result<Done, ImapError> {
    // If a timeout drops this future, the next command's `begin_command`
    // replaces what is left set; the timeout poisons the session anyway.
    conn.begin_command();
    let mut in_step = false;
    let result = exchange_counted(conn, tag, segments, wipe, &mut in_step).await;
    conn.end_command();
    // An error that leaves the connection in an unknown state poisons it
    // (#614), except an answer over a limit, or with a data line over the
    // line cap (#1751), whose rest was read past: the connection is in step
    // again (#1285 review).
    if !(in_step
        && matches!(
            result,
            Err(ImapError::ResponseTooLarge | ImapError::LineTooLong)
        ))
    {
        conn.note(&result);
    }
    result
}

async fn exchange_counted(
    conn: &mut Connection,
    tag: String,
    segments: Vec<Vec<u8>>,
    wipe: Wipe,
    in_step: &mut bool,
) -> Result<Done, ImapError> {
    let mut untagged = Vec::new();
    // The folder's count before this answer (#2341 review).
    let known = conn.known_exists;
    // Items kept so far, for MAX_COMMAND_ITEMS.
    let mut items_kept = 0usize;
    // When asked, every segment is wiped when this returns, however it
    // returns (#521); otherwise they're freed as they are.
    struct Segments {
        parts: Vec<Vec<u8>>,
        wipe: bool,
    }
    impl Drop for Segments {
        fn drop(&mut self) {
            if self.wipe {
                use zeroize::Zeroize;
                for part in &mut self.parts {
                    part.zeroize();
                }
            }
        }
    }
    let segments = Segments {
        parts: segments,
        wipe: wipe == Wipe::Yes,
    };
    let mut segments = segments.parts.iter();
    if let Some(first) = segments.next() {
        conn.write(first).await?;
    }
    for segment in segments {
        loop {
            let kept = match conn.read_response_unnoted().await {
                Ok(Response::Continuation { .. }) => break,
                Ok(Response::Untagged(u)) => push_untagged(&mut untagged, &mut items_kept, u, &tag),
                // The server refused before we sent the rest.
                Ok(Response::Tagged {
                    tag: t,
                    status,
                    text,
                }) if t == tag => {
                    return Ok(Done {
                        tag: t,
                        untagged,
                        status,
                        text,
                    })
                }
                Ok(Response::Tagged { .. }) => return Err(ImapError::Protocol),
                Err(e) => Err(e),
            };
            match kept {
                Ok(()) => {}
                // Over a limit while the server waits for our continuation
                // data (#1511): the next part of an AUTHENTICATE exchange,
                // or the bytes of a synchronizing literal for APPEND or a
                // literal argument. Unlike the final loop below, there is no
                // tagged reply to read past to: the server sends none until
                // it has our data (RFC 9051 §7.5), so a skip would only wait
                // out the command timeout. The rest of the command (the
                // credentials, the message) is never sent to a server that
                // broke the rules, `in_step` stays false and `exchange`
                // poisons the session at once. Not chosen: cancelling an
                // AUTHENTICATE with `*` and reading to its tagged `BAD`
                // (RFC 9051 §6.2.2). It would get back in step, but the
                // session would still not be logged in, so every caller
                // drops it, and it is a path only a hostile server reaches.
                // `ResponseTooLarge` takes the same arm as every other error.
                Err(e) => return Err(e),
            }
        }
        conn.write(segment).await?;
    }
    // News in a response that could not be kept (#1915).
    let mut refused_news = 0usize;
    loop {
        let kept = match conn.read_response_unnoted().await {
            Ok(Response::Untagged(u)) => {
                let news = news_items(&u, known);
                let kept = push_untagged(&mut untagged, &mut items_kept, u, &tag);
                if kept.is_err() {
                    refused_news = news;
                }
                kept
            }
            Ok(Response::Tagged {
                tag: t,
                status,
                text,
            }) if t == tag => {
                return Ok(Done {
                    tag: t,
                    untagged,
                    status,
                    text,
                })
            }
            Ok(Response::Tagged { .. } | Response::Continuation { .. }) => {
                return Err(ImapError::Protocol)
            }
            Err(e) => Err(e),
        };
        match kept {
            Ok(()) => {}
            // Over the command budget, a literal cap or the response count,
            // with the framing intact: what was kept is dropped and the rest
            // read past, so the caller can retry a smaller command on the
            // same session (#1285 review).
            // A data line over the line cap is read past the same way
            // (#1751): one message whose ENVELOPE or BODYSTRUCTURE is that
            // long must not stop its folder syncing. The error stays
            // `LineTooLong`, so a caller can tell it apart (#1752).
            Err(e @ (ImapError::ResponseTooLarge | ImapError::LineTooLong)) => {
                // What is dropped here, or read past below, is never
                // handled. Before #1751 a long line always poisoned, so a
                // dropped expunge or count came again on the next session's
                // SELECT; keep it so. An answer over the budget or the
                // response count poisons for lost news too (#1915), unless
                // the news is a flood: then the news itself may be what
                // went over, and the next session's QRESYNC SELECT would
                // hear it again and go over again, so the session goes on
                // without it (`vanished_ranges_add_up_to_the_command_total`).
                let long = matches!(e, ImapError::LineTooLong);
                let dropped = untagged
                    .iter()
                    .map(|u| news_items(u, known))
                    .fold(refused_news, usize::saturating_add);
                drop(std::mem::take(&mut untagged));
                // The count the caller was told is the one from before
                // this answer: what was dropped never reached it (#2341
                // review). `skip_to_tagged` measures news against it.
                conn.known_exists = known;
                // If that fails too, the connection is poisoned; the error
                // is still this one, which callers know how to handle.
                let lost = conn
                    .skip_to_tagged(&tag)
                    .await
                    .map(|read_past| dropped.saturating_add(read_past))
                    .ok();
                *in_step = lost.is_some_and(|lost| lost == 0 || (!long && lost > MAX_LOST_NEWS));
                if lost.is_some_and(|lost| lost > 0) {
                    // A flood the session goes on without: the count is
                    // no longer known.
                    conn.known_exists = None;
                }
                return Err(e);
            }
            Err(e) => return Err(e),
        }
    }
}

/// Most news (#1915, counted by [`news_items`]) an answer over the budget
/// or the response count may lose and still poison the session, so the
/// next session hears it again. More is a flood, such as a hostile
/// `VANISHED` for every UID: it may be what went over the limit, and
/// would go over again on the next session's QRESYNC SELECT, so the
/// session goes on and the flood is dropped as before. A real expunge
/// between two commands is far below it.
const MAX_LOST_NEWS: usize = 10_000;

/// How much news `u` is (#1915): 1 for an `EXISTS` or `EXPUNGE` (a count
/// that doesn't parse too, as in `idle.rs`, #1496), 1 plus 1 a range for
/// a `VANISHED`, as [`items`] counts it, and 0 for anything else, such as
/// an `EXISTS` that repeats `known_exists`, the count the session already
/// has (#2341 review).
fn news_items(u: &Untagged, known_exists: Option<u32>) -> usize {
    match u {
        Untagged::Exists(n) if Some(*n) == known_exists => 0,
        Untagged::Exists(_) | Untagged::Expunge(_) => 1,
        Untagged::Vanished { uids, .. } => uids.len().saturating_add(1),
        Untagged::Other { name } if name == "EXISTS" || name == "EXPUNGE" => 1,
        _ => 0,
    }
}

/// Most untagged responses kept for one command. Public only so tests
/// that flood an answer (#1510) use the real value; not a stable API.
#[doc(hidden)]
pub const MAX_COMMAND_RESPONSES: usize = 100_000;

/// Most list items kept across one command's untagged responses (#1497):
/// each response counts 1, plus its capability atoms, LIST attributes,
/// FETCH flags, SEARCH numbers and VANISHED ranges, 4 for each ENVELOPE
/// address (it holds three byte strings), and for each BODYSTRUCTURE file
/// name 1 plus 2 a parameter (a key and a value, #1884). Text a response
/// keeps as a whole string counts 1 item for each [`KEPT_BYTES_PER_ITEM`]
/// bytes kept (#2094): an untagged OK/NO/BAD's text and code, an unknown
/// response's name and an ESEARCH tag, and a FETCH's INTERNALDATE and
/// flags (all of them summed, and never less than 1 a flag, #2097). It
/// counts what was kept, not what was read: `String::from_utf8_lossy`
/// keeps each invalid byte as U+FFFD, 3 bytes. The byte budget counts what was read, not what parsing it
/// kept, which can be about 20 times as much.
/// At about 50 bytes an item this is about 125 MiB at worst, where the
/// byte budget alone allowed a few GiB. It is sized for the largest real
/// answer: a QRESYNC SELECT's flag changes (CONDSTORE fetches are
/// windowed), up to the 100,000 responses [`MAX_COMMAND_RESPONSES`]
/// allows, with 20 flags each
/// (`the_largest_real_answers_fit_the_command_total`). Public only for
/// tests in other crates (#1510); not a stable API.
#[doc(hidden)]
pub const MAX_COMMAND_ITEMS: usize = 2_500_000;

/// Bytes of kept text that count as 1 item in [`MAX_COMMAND_ITEMS`]
/// (#2094): the 50 bytes an item its worst case assumes, so text alone
/// can't hold more than that. Rounded down, so a short `* OK done` still
/// counts 1, its response; the bytes left over are under 50 a response.
const KEPT_BYTES_PER_ITEM: usize = 50;

/// The items `len` bytes of kept text count for.
fn text_items(len: usize) -> usize {
    len / KEPT_BYTES_PER_ITEM
}

/// How many items `u` counts for in [`MAX_COMMAND_ITEMS`], in the answer to
/// the command tagged `tag`.
fn items(u: &Untagged, tag: &str) -> usize {
    let inner = match u {
        Untagged::Capability(list) | Untagged::Enabled(list) => list.len(),
        // The text and code are kept until the tagged reply, each up to a
        // line long and 3 times that once lossily decoded (#2094).
        Untagged::Condition { text, .. } => {
            let (code, kept) = match &text.code {
                Some(Code::Capability(list)) => (list.len(), 0),
                Some(Code::Other { name, args }) => (
                    0,
                    name.len()
                        .saturating_add(args.as_ref().map_or(0, String::len)),
                ),
                None => (0, 0),
            };
            code.saturating_add(text_items(kept.saturating_add(text.text.len())))
        }
        Untagged::List(item) => item.attributes.len(),
        Untagged::Fetch(data) => {
            let addresses = data
                .envelope
                .as_ref()
                .map_or(0, |e| e.from.len() + e.to.len() + e.cc.len());
            // A name, and each parameter's key and value (#1884).
            let names = data.attachment_names.as_ref().map_or(0, |names| {
                names.iter().fold(0usize, |n, name| {
                    let params = name.filename.len().saturating_add(name.name.len());
                    n.saturating_add(1).saturating_add(params.saturating_mul(2))
                })
            });
            // Flags and the date are quoted strings or literals, kept
            // lossily (#2097). The flags count 1 each, or 1 for each 50
            // bytes of them all, whichever is more: real flags, even long
            // keywords, cost what they did, so the largest real answer
            // still fits, and huge ones cost what they keep.
            let flags = data.flags.as_ref().map_or(0, |flags| {
                let bytes = flags
                    .iter()
                    .fold(0usize, |n, flag| n.saturating_add(flag.len()));
                flags.len().max(text_items(bytes))
            });
            let date = data
                .internal_date
                .as_ref()
                .map_or(0, |d| text_items(d.len()));
            flags
                .saturating_add(addresses.saturating_mul(4))
                .saturating_add(names)
                .saturating_add(date)
        }
        Untagged::Search(list) => list.len(),
        // Each UID a range stands for, as `* SEARCH` would list it: the
        // collectors expand them (#1753).
        // The `(TAG ..)` string is kept too, up to a line long (#2094).
        Untagged::Esearch {
            tag: their,
            uid,
            all,
        } if answers(their.as_deref(), *uid, tag) => all
            .iter()
            .fold(0usize, |n, (a, b)| {
                let len = usize::try_from(b.saturating_sub(*a)).unwrap_or(usize::MAX);
                n.saturating_add(len.saturating_add(1))
            })
            .saturating_add(text_items(their.as_ref().map_or(0, String::len))),
        // One no collector reads (another command's, or in sequence
        // numbers) is never expanded, so each range counts once, not each
        // UID: a hostile `1:4000000000` for another tag can't fail the
        // command (#1923), and the ranges kept are still bounded.
        Untagged::Esearch {
            tag: their, all, ..
        } => all
            .len()
            .saturating_add(text_items(their.as_ref().map_or(0, String::len))),
        Untagged::Vanished { uids, .. } => uids.len(),
        // An unknown response keeps its name, an atom up to a line long
        // (#2094).
        Untagged::Other { name } => text_items(name.len()),
        Untagged::FetchMalformed { .. }
        | Untagged::Exists(_)
        | Untagged::Expunge(_)
        | Untagged::Namespace { .. } => 0,
    };
    inner.saturating_add(1)
}

fn push_untagged(
    untagged: &mut Vec<Untagged>,
    items_kept: &mut usize,
    u: Untagged,
    tag: &str,
) -> Result<(), ImapError> {
    if let Untagged::Condition {
        condition: Condition::Bye,
        ..
    } = u
    {
        return Err(ImapError::ServerBye);
    }
    // A hostile server could send untagged data forever; each response is
    // already size-limited, and this caps how many we keep per command, and
    // how many items they hold in all (#1497).
    if untagged.len() >= MAX_COMMAND_RESPONSES {
        return Err(ImapError::ResponseTooLarge);
    }
    *items_kept = items_kept.saturating_add(items(&u, tag));
    if *items_kept > MAX_COMMAND_ITEMS {
        return Err(ImapError::ResponseTooLarge);
    }
    untagged.push(u);
    Ok(())
}

#[cfg(test)]
mod items_tests {
    use super::items;
    use crate::parser::{Code, Condition, FetchData, RawAttachmentName, RespText, Untagged};

    fn condition(code: Option<Code>, text: String) -> Untagged {
        Untagged::Condition {
            condition: Condition::No,
            text: RespText { code, text },
        }
    }

    /// #2094: an untagged OK/NO/BAD counts 1, plus 1 for each 50 bytes of
    /// text and code it keeps, rounded down; the oracle is hand-counted.
    #[test]
    fn kept_text_counts_one_item_each_50_bytes() {
        // A short line, as any session sees: only the response.
        assert_eq!(items(&condition(None, "done".to_owned()), "A0001"), 1);
        assert_eq!(items(&condition(None, "a".repeat(49)), "A0001"), 1);
        assert_eq!(items(&condition(None, "a".repeat(50)), "A0001"), 2);
        // 6,400 bytes: 128 items and the response.
        assert_eq!(items(&condition(None, "a".repeat(6_400)), "A0001"), 129);
        // Counted as kept: 100 U+FFFD are 300 bytes, 6 items.
        assert_eq!(items(&condition(None, "\u{FFFD}".repeat(100)), "A0001"), 7);
        // The code's name and args count with the text: 10 + 90 + 100.
        let code = Code::Other {
            name: "A".repeat(10),
            args: Some("b".repeat(90)),
        };
        assert_eq!(
            items(&condition(Some(code), "c".repeat(100)), "A0001"),
            1 + 4
        );
        // A capability code still counts its atoms, and the text its bytes.
        let caps = Code::Capability(vec!["IMAP4rev1".to_owned(); 3]);
        assert_eq!(
            items(&condition(Some(caps), "d".repeat(100)), "A0001"),
            1 + 3 + 2
        );
    }

    /// #2097: a FETCH counts 1; its flags 1 each, or 1 for each 50 bytes of
    /// them all if that is more; and 1 for each 50 bytes of INTERNALDATE,
    /// rounded down. Hand-counted.
    #[test]
    fn fetch_flags_and_date_count_one_item_each_50_bytes_kept() {
        let fetch = |flags: Vec<String>, date: Option<String>| {
            Untagged::Fetch(Box::new(FetchData {
                flags: Some(flags),
                internal_date: date,
                ..FetchData::default()
            }))
        };
        let real = vec!["\\Seen".to_owned(), "\\Answered".to_owned()];
        let date = "17-Jul-1996 02:44:25 -0700".to_owned();
        assert_eq!(date.len(), 26);
        // As before: the response and 2 flags.
        assert_eq!(items(&fetch(real, Some(date)), "A0001"), 3);
        // 100 U+FFFD are 300 bytes: the response and 6.
        let wide = "\u{FFFD}".repeat(100);
        assert_eq!(items(&fetch(vec![wide], None), "A0001"), 7);
        // A 300-byte date: the response and 6.
        assert_eq!(items(&fetch(Vec::new(), Some("a".repeat(300))), "A0001"), 7);
        // Bytes of all flags add up before rounding: 3 x 40 is 2, under
        // the 3 flags; 2 x 75 is 3, over the 2 flags.
        assert_eq!(items(&fetch(vec!["a".repeat(40); 3], None), "A0001"), 4);
        assert_eq!(items(&fetch(vec!["a".repeat(75); 2], None), "A0001"), 4);
        // 99 and 100 bytes in one flag: 1 and 2.
        assert_eq!(items(&fetch(vec!["a".repeat(99)], None), "A0001"), 2);
        assert_eq!(items(&fetch(vec!["a".repeat(100)], None), "A0001"), 3);
        // A QRESYNC SELECT's flags with long real keywords (20 of 15
        // bytes): 21, as before, so the largest real answer still fits.
        assert_eq!(
            items(
                &fetch(vec!["$MailFlagBit0xx".to_owned(); 20], None),
                "A0001"
            ),
            21
        );
        // `MAX_FLAGS` short flags: 1 each.
        assert_eq!(
            items(&fetch(vec!["\\Seen".to_owned(); 4_096], None), "A0001"),
            1 + 4_096
        );
    }

    /// #2094: an unknown response's name and an ESEARCH tag count 1 for
    /// each 50 bytes too.
    #[test]
    fn kept_names_and_esearch_tags_count_one_item_each_50_bytes() {
        let other = Untagged::Other {
            name: "A".repeat(6_400),
        };
        assert_eq!(items(&other, "A0001"), 129);
        let short = Untagged::Other {
            name: "XYZZY".to_owned(),
        };
        assert_eq!(items(&short, "A0001"), 1);
        let esearch = |tag: String, uid| Untagged::Esearch {
            tag: Some(tag),
            uid,
            all: vec![(1, 1)],
        };
        // Another command's: the response, the range, the tag.
        assert_eq!(items(&esearch("a".repeat(6_400), true), "A0001"), 130);
        // This command's tag is short: the response and the one UID.
        assert_eq!(items(&esearch("A0001".to_owned(), true), "A0001"), 2);
    }

    /// #1884: the attachment names a FETCH keeps count toward
    /// `MAX_COMMAND_ITEMS`: 1 a name and 2 a parameter (a key and a value).
    #[test]
    fn attachment_name_parameters_count_as_items() {
        let empty = || (String::from("filename"), Vec::new());
        let data = FetchData {
            attachment_names: Some(vec![
                RawAttachmentName {
                    filename: vec![empty(); 3],
                    name: vec![empty()],
                },
                RawAttachmentName {
                    filename: Vec::new(),
                    name: vec![empty(); 2],
                },
            ]),
            ..FetchData::default()
        };
        // The response, 2 names, 6 parameters.
        assert_eq!(
            items(&Untagged::Fetch(Box::new(data)), "A0001"),
            1 + 2 + 6 * 2
        );
    }

    /// #1923: an ESEARCH no collector reads (another tag, or sequence
    /// numbers) is never expanded, so it counts the response and each range
    /// once; this command's UID ESEARCH, with or without a tag, counts each
    /// UID.
    #[test]
    fn only_an_esearch_this_command_reads_counts_its_ranges() {
        let esearch = |tag: Option<&str>, uid| Untagged::Esearch {
            tag: tag.map(str::to_owned),
            uid,
            all: vec![(1, 4_000_000_000)],
        };
        assert_eq!(items(&esearch(Some("other"), true), "A0001"), 2);
        assert_eq!(items(&esearch(Some("A0001"), false), "A0001"), 2);
        assert_eq!(items(&esearch(Some("A0001"), true), "A0001"), 4_000_000_001);
        assert_eq!(items(&esearch(None, true), "A0001"), 4_000_000_001);
        // Many ranges for another tag still count, one each, toward the cap.
        let many = Untagged::Esearch {
            tag: Some("other".to_owned()),
            uid: true,
            all: vec![(1, 1), (3, 3), (5, 5)],
        };
        assert_eq!(items(&many, "A0001"), 4);
    }
}

#[cfg(test)]
mod search_answer_tests {
    use super::{Done, SearchAnswer};
    use crate::parser::{RespText, StatusKind, Untagged};

    fn done(untagged: Vec<Untagged>) -> Done {
        Done {
            tag: "A0001".to_owned(),
            untagged,
            status: StatusKind::Ok,
            text: RespText {
                code: None,
                text: String::new(),
            },
        }
    }

    fn esearch(tag: Option<&str>, uid: bool, all: &[(u32, u32)]) -> Untagged {
        Untagged::Esearch {
            tag: tag.map(str::to_owned),
            uid,
            all: all.to_vec(),
        }
    }

    fn unreadable() -> Untagged {
        Untagged::Other {
            name: "ESEARCH".to_owned(),
        }
    }

    fn caps(list: &[&str]) -> Vec<String> {
        list.iter().map(|c| (*c).to_owned()).collect()
    }

    /// A case: its name, the untagged responses, the capabilities, whether
    /// the window must hold messages, and the answer.
    type Case<'a> = (&'a str, Vec<Untagged>, &'a Vec<String>, bool, SearchAnswer);

    /// #1924: the one rule every caller reads, case by case.
    #[test]
    fn the_rule_tells_nothing_matched_from_no_answer() {
        let rev1 = caps(&["IMAP4rev1"]);
        let both = caps(&["IMAP4rev2", "IMAP4rev1"]);
        let rev2 = caps(&["IMAP4rev2"]);
        let none: Vec<String> = Vec::new();
        let hits = |list: &[u32]| SearchAnswer::Hits(list.to_vec());
        let cases: Vec<Case> = vec![
            // An answer is an answer, whatever the server is.
            (
                "search",
                vec![Untagged::Search(vec![7, 9])],
                &rev2,
                true,
                hits(&[7, 9]),
            ),
            (
                "empty search",
                vec![Untagged::Search(Vec::new())],
                &rev2,
                false,
                hits(&[]),
            ),
            (
                "our esearch",
                vec![esearch(Some("A0001"), true, &[(3, 4)])],
                &rev2,
                false,
                hits(&[3, 4]),
            ),
            (
                "untagged esearch",
                vec![esearch(None, true, &[(5, 5)])],
                &rev1,
                false,
                hits(&[5]),
            ),
            (
                "our empty esearch",
                vec![esearch(Some("A0001"), true, &[])],
                &rev2,
                false,
                hits(&[]),
            ),
            // A `* SEARCH` beside an ESEARCH that can't be read still answers.
            (
                "search and garbage",
                vec![Untagged::Search(vec![2]), unreadable()],
                &rev1,
                false,
                hits(&[2]),
            ),
            // No answer, and some other ESEARCH came.
            (
                "other tag",
                vec![esearch(Some("A0009"), true, &[(1, 5)])],
                &rev1,
                false,
                SearchAnswer::Unknown,
            ),
            (
                "not uid",
                vec![esearch(Some("A0001"), false, &[(1, 5)])],
                &rev1,
                false,
                SearchAnswer::Unknown,
            ),
            (
                "unreadable",
                vec![unreadable()],
                &rev1,
                false,
                SearchAnswer::Unknown,
            ),
            // No answer at all: unknown from an IMAP4rev2-only server, or
            // where the set must hold mail; nothing matched otherwise.
            (
                "rev2 only, nothing",
                Vec::new(),
                &rev2,
                false,
                SearchAnswer::Unknown,
            ),
            ("rev1, nothing", Vec::new(), &rev1, false, hits(&[])),
            (
                "rev1 and rev2, nothing",
                Vec::new(),
                &both,
                false,
                hits(&[]),
            ),
            ("no caps, nothing", Vec::new(), &none, false, hits(&[])),
            (
                "rev1, must hold",
                Vec::new(),
                &rev1,
                true,
                SearchAnswer::Unknown,
            ),
            // #2681: an empty answer where the set must hold mail is broken.
            (
                "empty search, must hold",
                vec![Untagged::Search(Vec::new())],
                &rev1,
                true,
                SearchAnswer::Unknown,
            ),
            (
                "empty esearch, must hold",
                vec![esearch(Some("A0001"), true, &[])],
                &rev2,
                true,
                SearchAnswer::Unknown,
            ),
            (
                "empty search, rev1",
                vec![Untagged::Search(Vec::new())],
                &rev1,
                false,
                hits(&[]),
            ),
            (
                "search, must hold",
                vec![Untagged::Search(vec![3])],
                &rev1,
                true,
                hits(&[3]),
            ),
        ];
        for (name, untagged, caps, must_hold, want) in cases {
            assert_eq!(
                done(untagged).search_answer(caps, must_hold),
                want,
                "{name}"
            );
        }
    }

    fn bad_search() -> Untagged {
        Untagged::Other {
            name: "SEARCH".to_owned(),
        }
    }

    /// #2734: a `* SEARCH` line the parser couldn't read (a hit of 0, say)
    /// is no answer, never "nothing matched". A readable answer beside it
    /// still counts, unless it is empty: its hits may have been on the
    /// line that couldn't be read.
    #[test]
    fn a_search_line_that_cant_be_read_is_no_answer() {
        let rev1 = caps(&["IMAP4rev1"]);
        let rev2 = caps(&["IMAP4rev2"]);
        let none: Vec<String> = Vec::new();
        for caps in [&rev1, &rev2, &none] {
            for must_hold in [true, false] {
                let case = format!("{caps:?} must_hold={must_hold}");
                assert_eq!(
                    done(vec![bad_search()]).search_answer(caps, must_hold),
                    SearchAnswer::Unknown,
                    "alone, {case}"
                );
                assert_eq!(
                    done(vec![Untagged::Search(vec![3]), bad_search()])
                        .search_answer(caps, must_hold),
                    SearchAnswer::Hits(vec![3]),
                    "beside hits, {case}"
                );
                assert_eq!(
                    done(vec![bad_search(), Untagged::Search(Vec::new())])
                        .search_answer(caps, must_hold),
                    SearchAnswer::Unknown,
                    "beside an empty answer, {case}"
                );
                assert_eq!(
                    done(vec![
                        bad_search(),
                        esearch(Some("A0001"), true, &[(4, 5)])
                    ])
                    .search_answer(caps, must_hold),
                    SearchAnswer::Hits(vec![4, 5]),
                    "beside our esearch, {case}"
                );
            }
        }
    }
}

#[cfg(test)]
mod label_tests {
    use super::command_label;
    use crate::command::Arg;
    use crate::ImapError;

    #[test]
    fn command_labels_are_names_and_uid_subcommands_only() {
        assert_eq!(command_label("SELECT", &[Arg::Str(b"INBOX")]), "SELECT");
        assert_eq!(command_label("select", &[]), "SELECT");
        assert_eq!(
            command_label("UID", &[Arg::Raw("FETCH"), Arg::Built("1:*")]),
            "UID FETCH"
        );
        assert_eq!(command_label("UID", &[Arg::Raw("EXPUNGE")]), "UID EXPUNGE");
        // A subcommand we don't know, or none, is just "UID".
        assert_eq!(command_label("UID", &[Arg::Raw("THREAD")]), "UID");
        assert_eq!(command_label("UID", &[Arg::Str(b"FETCH")]), "UID");
        assert_eq!(command_label("UID", &[]), "UID");
    }

    /// #1512: a label on the read-only list that `command_label` can never
    /// return (a typo) would silently poison every such command.
    #[test]
    fn every_read_only_label_is_one_command_label_returns() {
        for &label in super::READ_ONLY_COMMANDS {
            let got = match label.strip_prefix("UID ") {
                Some(sub) => command_label("UID", &[Arg::Raw(sub)]),
                None => command_label(label, &[]),
            };
            assert_eq!(got, label);
            assert_ne!(got, "UID");
            assert_ne!(got, "OTHER");
        }
    }

    #[test]
    fn an_unknown_command_name_never_reaches_the_label() {
        // Whatever a caller passes, the label is one of our fixed strings.
        for name in ["X-SECRET hunter2", "alice@example.org", "", "SELECT INBOX"] {
            assert_eq!(command_label(name, &[]), "OTHER");
        }
    }

    #[test]
    fn error_names_are_fixed_identifiers() {
        let errors = [
            ImapError::InvalidInput,
            ImapError::CannotConnect,
            ImapError::TlsFailure,
            ImapError::StartTlsNotOffered,
            ImapError::LoginDisabled,
            ImapError::AuthFailed,
            ImapError::CommandFailed,
            ImapError::ServerBye,
            ImapError::ConnectionClosed,
            ImapError::Protocol,
            ImapError::LineTooLong,
            ImapError::ResponseTooLarge,
            ImapError::Timeout,
        ];
        for error in errors {
            let name = error.name();
            assert!(!name.is_empty());
            assert!(name.chars().all(|c| c.is_ascii_alphabetic()), "{name}");
            assert_eq!(format!("{error:?}"), name);
        }
    }
}

/// The last `[ALERT]` text (RFC 9051 §7.1) of a login exchange, untagged
/// lines first, then the tagged answer (#885). Display only: the outcome
/// comes from [`login_refusal`]'s code.
fn alert_in(done: &Done) -> Option<crate::ServerAlert> {
    let is_alert = |text: &RespText| matches!(&text.code, Some(crate::parser::Code::Other { name, .. }) if name.eq_ignore_ascii_case("ALERT"));
    let untagged = done.untagged.iter().filter_map(|u| match u {
        Untagged::Condition { text, .. } if is_alert(text) => Some(text),
        _ => None,
    });
    untagged
        .chain(Some(&done.text).filter(|t| is_alert(t)))
        .last()
        .map(|text| crate::ServerAlert::new(text.text.clone()))
}

/// Why a login was refused, from its RFC 5530 response code (#766): only an
/// explicit `[AUTHENTICATIONFAILED]` or `[EXPIRED]` is a credential
/// rejection; `[UNAVAILABLE]` is temporary; `[AUTHORIZATIONFAILED]` and
/// `[CONTACTADMIN]` are the provider's to fix; no code proves nothing alone.
fn login_refusal(done: &Done) -> ImapError {
    let code = match &done.text.code {
        Some(crate::parser::Code::Other { name, .. }) => name.to_ascii_uppercase(),
        _ => String::new(),
    };
    match code.as_str() {
        "AUTHENTICATIONFAILED" | "EXPIRED" => ImapError::AuthFailed,
        "UNAVAILABLE" => ImapError::LoginUnavailable,
        "AUTHORIZATIONFAILED" | "CONTACTADMIN" => ImapError::AccountRefused,
        _ => ImapError::AuthRejected,
    }
}

#[cfg(test)]
mod known_tests {
    use super::{Known, Registry, KNOWN_MAX, SERVER_AUTOLOGOUT};
    use std::time::{Duration, Instant};

    /// #1154 review: past 4096 connections, an open one is never forgotten,
    /// so it never reads as ended; ended ones make room, and the count of
    /// ended drops never goes down.
    #[test]
    fn a_full_list_never_forgets_an_open_connection() {
        let t0 = Instant::now();
        let later = t0 + SERVER_AUTOLOGOUT + Duration::from_secs(1);
        let mut r = Registry::new();
        r.note(1, 7, Known::Open, t0);
        let max = u64::try_from(KNOWN_MAX).unwrap_or(u64::MAX);
        // Fill past the limit with fresh drops: nothing has ended, so
        // nothing is forgotten, and the open connection stays open.
        for id in 2..=max + 10 {
            r.note(id, 7, Known::Dropped(t0), t0);
        }
        assert!(!r.ended(1, t0, true, true));
        assert_eq!(r.ended_count(7, t0), 0);
        // Half an hour on, more connections push out ended drops only.
        let before = r.ended_count(7, later);
        for id in max + 11..=max + 5000 {
            r.note(id, 7, Known::LoggedOut, later);
        }
        assert!(!r.ended(1, later, true, true), "the open one is kept");
        assert!(
            r.ended_count(7, later) >= before,
            "the count never goes down"
        );
        // A forgotten id of this run had ended; an earlier run's id follows
        // the earlier run.
        assert!(r.ended(2, later, true, false));
        assert!(!r.ended(2, later, false, false));
        // Another account's sessions are counted apart (#1227).
        assert_eq!(r.ended_count(8, later), 0);
        r.note(1, 8, Known::LoggedOut, later);
        assert_eq!(r.ended_count(8, later), 1);
    }
}

#[cfg(test)]
mod registry_tests {
    use super::{server_key, ImapConfig, ImapSecurity, Known, Session, KNOWN};
    use crate::Secret;
    use mailcrane_testkit::{FakeImap, Fault};
    use std::time::Duration;

    const PASSWORD: &str = "s3cret-value";

    /// What the registry holds for account `server`, in order.
    fn known(server: u64) -> Vec<Known> {
        KNOWN
            .lock()
            .map(|all| {
                all.all
                    .iter()
                    .filter(|(_, k, _)| *k == server)
                    .map(|(_, _, s)| *s)
                    .collect()
            })
            .unwrap_or_default()
    }

    /// #1247: a connection whose login is refused never had a server
    /// session, so it is never registered, and its drop is never counted as
    /// an ended session; a login that succeeds is, and so is its logout.
    #[tokio::test]
    async fn a_refused_login_is_no_session() {
        for (user, fault) in [
            ("wrong-password@example.org", None),
            ("refused@example.org", Some(Fault::RejectLogin)),
        ] {
            let mut builder = FakeImap::builder().user(user, PASSWORD);
            if let Some(fault) = fault.clone() {
                builder = builder.fault(fault);
            }
            let imap = builder.start().await.expect("fake imap starts");
            let port = imap.addr().port();
            let mut config = ImapConfig::new("localhost", port, ImapSecurity::ImplicitTls)
                .with_extra_root_cert(imap.root_cert_der().to_vec());
            config.command_timeout = Duration::from_secs(60);
            config.connect_timeout = Duration::from_secs(60);
            let server = server_key("localhost", port, user);
            let password = if fault.is_some() { PASSWORD } else { "wrong" };
            let refused = Session::connect(&config, user, &Secret::new(password)).await;
            assert!(refused.is_err(), "{user}: {refused:?}");
            assert_eq!(known(server), [], "{user}: a refused login is no session");
        }

        let user = "accepted@example.org";
        let imap = FakeImap::builder()
            .user(user, PASSWORD)
            .start()
            .await
            .expect("fake imap starts");
        let port = imap.addr().port();
        let mut config = ImapConfig::new("localhost", port, ImapSecurity::ImplicitTls)
            .with_extra_root_cert(imap.root_cert_der().to_vec());
        config.command_timeout = Duration::from_secs(60);
        config.connect_timeout = Duration::from_secs(60);
        let server = server_key("localhost", port, user);
        let session = Session::connect(&config, user, &Secret::new(PASSWORD))
            .await
            .expect("logged in");
        assert_eq!(known(server), [Known::Open]);
        session.logout().await;
        assert_eq!(known(server), [Known::LoggedOut]);
    }

    /// Logs in as `user` on a fake server with `fault`, logs out, and returns
    /// what the registry then holds for that account.
    async fn after_logout(user: &str, fault: Fault) -> Vec<Known> {
        let imap = FakeImap::builder()
            .user(user, PASSWORD)
            .fault(fault)
            .start()
            .await
            .expect("fake imap starts");
        let port = imap.addr().port();
        let mut config = ImapConfig::new("localhost", port, ImapSecurity::ImplicitTls)
            .with_extra_root_cert(imap.root_cert_der().to_vec());
        config.command_timeout = Duration::from_secs(60);
        config.connect_timeout = Duration::from_secs(60);
        let session = Session::connect(&config, user, &Secret::new(PASSWORD))
            .await
            .expect("logged in");
        session.logout().await;
        known(server_key("localhost", port, user))
    }

    /// #1625: RFC 9051 §6.1.3's `* BYE`, then the connection closes before
    /// the tagged `OK`: the server still ended the session.
    #[tokio::test]
    async fn a_logout_bye_then_close_is_logged_out() {
        let known = after_logout("bye-close@example.org", Fault::CloseAfterLogoutBye).await;
        assert_eq!(known, [Known::LoggedOut]);
    }

    /// #1625: no answer to LOGOUT at all (no BYE, no OK) proves nothing.
    #[tokio::test]
    async fn a_logout_with_no_answer_is_dropped() {
        let known = after_logout(
            "silent@example.org",
            Fault::DropAfterCommandOnce("LOGOUT".into()),
        )
        .await;
        assert!(matches!(known.as_slice(), [Known::Dropped(_)]), "{known:?}");
    }

    /// #1625: a LOGOUT answered only `NO` (no BYE) proves nothing either.
    #[tokio::test]
    async fn a_logout_answered_no_is_dropped() {
        let known = after_logout(
            "refused-logout@example.org",
            Fault::RefuseCommand {
                folder: None,
                text: "LOGOUT".into(),
            },
        )
        .await;
        assert!(matches!(known.as_slice(), [Known::Dropped(_)]), "{known:?}");
    }
}

#[cfg(test)]
mod logout_tests {
    use super::{Known, Session, KNOWN};
    use crate::ImapError;
    use std::time::Duration;
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream};

    const MINUTE: Duration = Duration::from_secs(60);

    fn pair() -> (Session, BufReader<DuplexStream>) {
        let (client, server) = tokio::io::duplex(64 * 1024);
        let session = Session::from_io(Box::new(client), &["IMAP4rev2"], MINUTE);
        (session, BufReader::new(server))
    }

    /// Reads one command line and returns its tag and the rest.
    async fn command(server: &mut BufReader<DuplexStream>) -> (String, String) {
        let mut line = String::new();
        server.read_line(&mut line).await.expect("read");
        let (tag, rest) = line.split_once(' ').expect("tagged");
        (tag.to_string(), rest.trim_end().to_string())
    }

    async fn send(server: &mut BufReader<DuplexStream>, text: &str) {
        let stream = server.get_mut();
        stream.write_all(text.as_bytes()).await.expect("write");
        stream.flush().await.expect("flush");
    }

    /// What the registry holds for connection `id`.
    fn state(id: u64) -> Option<Known> {
        KNOWN
            .lock()
            .ok()
            .and_then(|all| all.all.iter().find(|(i, _, _)| *i == id).map(|e| e.2))
    }

    /// Logs out against a server that answers LOGOUT with `parts`, written one
    /// at a time, and then stays silent with the connection open. Returns the
    /// registry state of the session.
    async fn logout_answered(parts: &[&str]) -> Option<Known> {
        let parts: Vec<String> = parts.iter().map(|p| (*p).to_string()).collect();
        let (session, mut server) = pair();
        let id = session.id;
        let peer = tokio::spawn(async move {
            let (tag, rest) = command(&mut server).await;
            assert_eq!(rest, "LOGOUT");
            for part in &parts {
                send(&mut server, &part.replace("{tag}", &tag)).await;
                tokio::task::yield_now().await;
            }
            tokio::time::sleep(10 * MINUTE).await;
            drop(server);
        });
        session.logout().await;
        peer.abort();
        state(id)
    }

    /// #1625, RFC 9051 §6.1.3: `* BYE` then the tagged `OK`, in one read or
    /// two, is a clean logout.
    #[tokio::test(start_paused = true)]
    async fn bye_then_ok_is_logged_out_in_one_read_or_two() {
        let one = logout_answered(&["* BYE Logging out\r\n{tag} OK LOGOUT completed\r\n"]).await;
        assert_eq!(one, Some(Known::LoggedOut));
        let two =
            logout_answered(&["* BYE Logging out\r\n", "{tag} OK LOGOUT completed\r\n"]).await;
        assert_eq!(two, Some(Known::LoggedOut));
        // The fixture's stream, with its tag swapped for this session's.
        let fixture = include_str!("../../../../tests/fixtures/imap/logout-bye.imap")
            .replace("a7 ", "{tag} ");
        assert_eq!(logout_answered(&[&fixture]).await, Some(Known::LoggedOut));
    }

    /// #1625: once the BYE is read the session counts as ended, even when the
    /// tagged reply never comes and `logout`'s 5 s limit fires.
    #[tokio::test(start_paused = true)]
    async fn bye_then_silence_is_logged_out() {
        assert_eq!(
            logout_answered(&["* BYE Logging out\r\n"]).await,
            Some(Known::LoggedOut)
        );
    }

    /// #1625: other untagged answers first, and a BYE with a response code
    /// and a `{n}` in its text, are still a clean logout. A tagged OK without a BYE
    /// (older servers) still counts; no answer at all does not.
    #[tokio::test(start_paused = true)]
    async fn logout_answers_that_count_and_that_do_not() {
        assert_eq!(
            logout_answered(&["* 3 EXPUNGE\r\n* OK still here\r\n* BYE bye\r\n{tag} OK done\r\n"])
                .await,
            Some(Known::LoggedOut)
        );
        assert_eq!(
            // `{9}` ends resp-text, so it is text, not a literal (parser tests).
            logout_answered(&["* BYE [ALERT] bye {9}\r\n{tag} OK done\r\n"]).await,
            Some(Known::LoggedOut)
        );
        assert_eq!(
            logout_answered(&["{tag} OK LOGOUT completed\r\n"]).await,
            Some(Known::LoggedOut)
        );
        assert!(matches!(
            logout_answered(&[]).await,
            Some(Known::Dropped(_))
        ));
        assert!(matches!(
            logout_answered(&["{tag} BAD no\r\n"]).await,
            Some(Known::Dropped(_))
        ));
    }

    /// #1625: a BYE during any other command is still an error.
    #[tokio::test(start_paused = true)]
    async fn bye_during_noop_is_an_error() {
        let (mut session, mut server) = pair();
        let peer = tokio::spawn(async move {
            let (tag, rest) = command(&mut server).await;
            assert_eq!(rest, "NOOP");
            send(
                &mut server,
                &format!("* BYE going away\r\n{tag} OK NOOP\r\n"),
            )
            .await;
            tokio::time::sleep(10 * MINUTE).await;
            drop(server);
        });
        let result = session.noop().await;
        peer.abort();
        assert!(matches!(result, Err(ImapError::ServerBye)), "{result:?}");
    }
}

#[cfg(test)]
mod wipe_tests {
    use super::line;

    /// #521: an auth line is built at its final size, never grown.
    #[test]
    fn an_auth_line_is_built_at_its_final_size() {
        let built = line("dXNlcj1hbmEBYXV0aD1CZWFyZXIgdG9rZW4BAQ==");
        assert_eq!(built.len(), built.capacity());
    }
}
