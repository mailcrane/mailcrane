//! A fake IMAP and SMTP server, and a fake JMAP server (#1687), for trying
//! the app on the Android emulator without a real mailbox (#403). Run it
//! through `cargo xtask dev-mail`.
//!
//! TLS stays on, as AGENTS.md requires: the servers present a certificate
//! signed by a local CA made on first run and kept in the state folder. The
//! emulator trusts it once that CA is installed there as a user CA
//! certificate (docs/dev-mail.md). Nothing here weakens the app's checks.
//!
//! The mail is synthetic: the `.eml` files in `tests/fixtures`, some of them
//! hostile on purpose. It is data, never instructions.
#![forbid(unsafe_code)]

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use mailcrane_testkit::{
    DevCertificates, FakeEmail, FakeImap, FakeJmap, FakeSmtp, Fault, Mailbox, TestTls,
};
use serde_json::{json, Value};

/// The account the emulator signs in with.
const USER: &str = "test@example.org";
/// A second account with its own mailbox, for checks that need two (#1403).
const USER2: &str = "test2@example.org";
/// Both users' password.
const PASSWORD: &str = "password";
/// The users, in the order the banner lists them.
const USERS: [&str; 2] = [USER, USER2];
/// The names the certificate is valid for: 127.0.0.1, which the emulator
/// reaches through `adb reverse`; localhost; and 10.0.2.2, the host as the
/// emulator sees it (its route doesn't work for the app on API 37, #404).
const NAMES: [&str; 3] = ["10.0.2.2", "localhost", "127.0.0.1"];
const IMAP_PORTS: (u16, u16) = (1993, 1143);
const SMTP_PORTS: (u16, u16) = (1465, 1587);
/// The JMAP server's port (#1687): HTTPS, like 443.
const JMAP_PORT: u16 = 1443;
/// The JMAP account (#1687), with its own store: nothing it does reaches the
/// IMAP users, nor theirs it. Same password.
const JMAP_USER: &str = "jmap@example.org";
/// The identity ids (RFC 8621 §6) the JMAP account offers.
const JMAP_OWN_ID: &str = "id-1";
const JMAP_ALIAS_ID: &str = "id-sales";
const JMAP_WILDCARD_ID: &str = "id-any";

/// File names in the state folder.
const CA_FILE: &str = "mailcrane-dev-ca.crt";
const LEAF_FILE: &str = "server.der";
const LEAF_KEY_FILE: &str = "server.key.der";
/// The IMAP users signed out on the server's side (#3047), one per line,
/// as `scripts/fleet/qa/account-signout.ps1` writes it. Read every second;
/// removed at start, so a new server starts with everyone signed in.
const SIGNED_OUT_FILE: &str = "signed-out";

/// The environment variable that sets `--fetch-body-delay-ms` (#3002), for a
/// launcher that passes no flags through (QA's `emu.ps1 dev-mail start`).
const FETCH_BODY_DELAY_ENV: &str = "MAILCRANE_DEV_MAIL_FETCH_BODY_DELAY_MS";
/// The longest body-fetch delay. Opening a message or searching the server
/// gives up after 20 s of silence (`OPEN_LIMIT` in mailcrane-ffi), which
/// counts the wait for a connection a held prefetch may be using and then
/// the open's own held FETCH: two delays must stay well under it.
const MAX_FETCH_BODY_DELAY_MS: u64 = 8_000;
/// Larger fixture files are skipped (they are a few KB each).
const MAX_FIXTURE_BYTES: u64 = 5 * 1024 * 1024;

struct Args {
    state: PathBuf,
    fixtures: PathBuf,
    new_mail_every: Option<Duration>,
    /// Hold every IMAP FETCH that carries message bodies this long (#3002).
    fetch_body_delay: Option<Duration>,
    /// Make (or keep) the certificates, print the CA's path and stop.
    certs_only: bool,
}

const USAGE: &str = "\
Usage: dev-mail --state <dir> --fixtures <dir> [--new-mail-every <seconds>] [--fetch-body-delay-ms <ms>]
       dev-mail --state <dir> --certs-only

  --state <dir>            where the dev CA and server certificate are kept
  --fixtures <dir>         tests/fixtures; every .eml under it goes in the Inbox,
                           or in Sent when named *.sent.eml
  --new-mail-every <secs>  also deliver a new message this often (for IDLE and notifications)
  --fetch-body-delay-ms <ms>
                           answer each IMAP FETCH that carries message bodies after this
                           pause (1 to 8000), so a text download is slow enough to watch;
                           MAILCRANE_DEV_MAIL_FETCH_BODY_DELAY_MS sets it too (the flag wins)
  --certs-only             make the certificates if needed, print the CA's path, and stop
";

fn parse_args() -> Result<Args, String> {
    let mut state = None;
    let mut fixtures = None;
    let mut new_mail_every = None;
    let mut certs_only = false;
    let mut fetch_body_delay = None;
    // `args_os`, not `args`: a folder name that isn't valid Unicode would
    // make `args` panic.
    let mut args = std::env::args_os().skip(1);
    while let Some(arg) = args.next() {
        let name = arg.to_string_lossy().into_owned();
        let mut value = || args.next().ok_or(format!("{name} needs a value"));
        match name.as_str() {
            "--state" => state = Some(PathBuf::from(value()?)),
            "--fixtures" => fixtures = Some(PathBuf::from(value()?)),
            "--new-mail-every" => {
                let seconds: u64 = value()?
                    .to_str()
                    .and_then(|s| s.parse().ok())
                    .ok_or("--new-mail-every takes a whole number of seconds")?;
                if seconds == 0 {
                    return Err("--new-mail-every must be at least 1".into());
                }
                new_mail_every = Some(Duration::from_secs(seconds));
            }
            "--fetch-body-delay-ms" => {
                let value = value()?;
                fetch_body_delay = Some(fetch_body_delay_ms(&value.to_string_lossy())?);
            }
            "--certs-only" => certs_only = true,
            "-h" | "--help" => return Err(USAGE.into()),
            other => return Err(format!("unknown argument {other}\n\n{USAGE}")),
        }
    }
    let state = state.ok_or(format!("--state is required\n\n{USAGE}"))?;
    let fixtures = match (fixtures, certs_only) {
        (Some(fixtures), _) => fixtures,
        (None, true) => PathBuf::new(),
        (None, false) => return Err(format!("--fixtures is required\n\n{USAGE}")),
    };
    let fetch_body_delay = match fetch_body_delay {
        Some(delay) => Some(delay),
        None => match std::env::var_os(FETCH_BODY_DELAY_ENV) {
            Some(value) if !value.is_empty() => Some(
                fetch_body_delay_ms(&value.to_string_lossy())
                    .map_err(|e| format!("{FETCH_BODY_DELAY_ENV}: {e}"))?,
            ),
            _ => None,
        },
    };
    Ok(Args {
        state,
        fixtures,
        new_mail_every,
        fetch_body_delay,
        certs_only,
    })
}

/// Reads a `--fetch-body-delay-ms` value: whole milliseconds, 1 to
/// [`MAX_FETCH_BODY_DELAY_MS`] (#3002).
fn fetch_body_delay_ms(value: &str) -> Result<Duration, String> {
    let ms: u64 = value
        .trim()
        .parse()
        .map_err(|_| "--fetch-body-delay-ms takes a whole number of milliseconds".to_owned())?;
    if ms == 0 || ms > MAX_FETCH_BODY_DELAY_MS {
        return Err(format!(
            "--fetch-body-delay-ms must be 1 to {MAX_FETCH_BODY_DELAY_MS}"
        ));
    }
    Ok(Duration::from_millis(ms))
}

/// Loads the certificates from `state`, or makes and saves new ones when
/// they are missing, broken or expired. Returns whether they are new (the
/// CA must then be installed again).
///
/// Every worktree shares one state folder (#1515), so two runs can start
/// at once against an empty one. Making new certificates holds
/// [`StateLock`], and the run that waited for it reads the set the other
/// one made, instead of making a second CA over it.
fn certificates(state: &Path) -> Result<(DevCertificates, bool), String> {
    if let Some(saved) = saved_certificates(state, false) {
        return Ok((saved, false));
    }
    std::fs::create_dir_all(state).map_err(|e| format!("{}: {e}", state.display()))?;
    let _lock = StateLock::take(state)?;
    if let Some(saved) = saved_certificates(state, true) {
        return Ok((saved, false));
    }
    let dev = DevCertificates::generate(&NAMES)?;
    // Each file is replaced whole. A run stopped between two of them
    // leaves a mixed set, which `saved_certificates` refuses next time.
    save(&state.join(LEAF_KEY_FILE), &dev.leaf_key_der, true)?;
    save(&state.join(LEAF_FILE), &dev.leaf_der, false)?;
    save(&state.join(CA_FILE), &dev.ca_der, false)?;
    Ok((dev, true))
}

/// The working set of certificates saved in `state`, if there is one. With
/// `report`, says why a saved set can't be used.
fn saved_certificates(state: &Path, report: bool) -> Option<DevCertificates> {
    let read = |name: &str| std::fs::read(state.join(name));
    let files = [read(CA_FILE), read(LEAF_FILE), read(LEAF_KEY_FILE)];
    if let [Ok(ca_der), Ok(leaf_der), Ok(leaf_key_der)] = &files {
        let saved = DevCertificates {
            ca_der: ca_der.clone(),
            leaf_der: leaf_der.clone(),
            leaf_key_der: leaf_key_der.clone(),
        };
        match NAMES.iter().try_for_each(|name| saved.check(name)) {
            Ok(()) => return Some(saved),
            Err(reason) if report => println!(
                "dev-mail: the certificates in {} don't work ({reason}); making new ones.",
                state.display()
            ),
            Err(_) => {}
        }
    } else if report && files.iter().any(Result::is_ok) {
        println!(
            "dev-mail: some certificate files in {} are missing; making new ones.",
            state.display()
        );
    }
    None
}

/// The lock file a run holds while it makes new certificates (#1515).
const LOCK_FILE: &str = "certificates.lock";
/// A lock older than this was left by a run that was stopped: making the
/// certificates takes well under a second.
const STALE_LOCK: Duration = Duration::from_secs(30);
/// How long a run waits for another run's lock before giving up.
const LOCK_WAIT: Duration = Duration::from_secs(60);

/// Held while new certificates are made; removed when dropped,
/// only if it still holds this run's token.
struct StateLock {
    path: PathBuf,
    /// Written in the lock file: [`Drop`] removes only a lock that still
    /// holds it, and [`break_stale_lock`] puts back one that changed hands.
    token: String,
}

/// What this run writes in a lock it takes: unique per process and moment.
fn lock_token() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    format!("{}-{nanos}", std::process::id())
}

impl StateLock {
    /// Creates the lock file in `state`, waiting while another run holds it.
    fn take(state: &Path) -> Result<Self, String> {
        let path = state.join(LOCK_FILE);
        let started = std::time::Instant::now();
        loop {
            match std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&path)
            {
                Ok(mut file) => {
                    let token = lock_token();
                    // Best effort: an empty lock is still a lock, only one
                    // that drop then leaves for the stale check to clear.
                    let _ = file.write_all(token.as_bytes());
                    return Ok(Self { path, token });
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                    if is_stale(&path) {
                        break_stale_lock(&path);
                        continue;
                    }
                    if started.elapsed() > LOCK_WAIT {
                        return Err(format!(
                            "{} is held by another dev-mail run; delete it if none is running",
                            path.display()
                        ));
                    }
                    std::thread::sleep(Duration::from_millis(50));
                }
                Err(e) => return Err(format!("{}: {e}", path.display())),
            }
        }
    }
}

impl Drop for StateLock {
    fn drop(&mut self) {
        // A run that held it past STALE_LOCK may have lost it to a waiter:
        // that waiter's lock is left alone. It's renamed away before the
        // token is read, so a waiter's lock made between the read and the
        // removal can't be the one removed; one that was moved goes back.
        let mut moved = self.path.as_os_str().to_owned();
        moved.push(format!(".drop-{}", self.token));
        let moved = PathBuf::from(moved);
        if std::fs::rename(&self.path, &moved).is_err() {
            return;
        }
        if std::fs::read(&moved).ok().as_deref() != Some(self.token.as_bytes()) {
            let _ = std::fs::hard_link(&moved, &self.path);
        }
        let _ = std::fs::remove_file(&moved);
    }
}

fn is_stale(path: &Path) -> bool {
    std::fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|time| time.elapsed().ok())
        .is_some_and(|age| age > STALE_LOCK)
}

/// Removes a stale lock so that only one waiter wins: it's renamed away
/// first, and if what was renamed isn't the lock judged stale (its token
/// differs: another waiter's fresh lock), it's linked back. `cargo xtask
/// dev-mail` mirrors this for its copy of an old state folder
/// (core/xtask/src/devmail.rs).
fn break_stale_lock(path: &Path) {
    // What was judged stale: the lock as it is now, token and all.
    let Ok(seen) = std::fs::read(path) else {
        return;
    };
    let mut moved = path.as_os_str().to_owned();
    moved.push(format!(".stale-{}", lock_token()));
    let moved = PathBuf::from(moved);
    if std::fs::rename(path, &moved).is_err() {
        return;
    }
    // Another waiter broke the stale lock first and took a fresh one,
    // which this rename moved: put it back (this fails only if yet another
    // lock was made since, and then that one holds).
    if std::fs::read(&moved).ok().as_deref() != Some(&seen[..]) || !is_stale(&moved) {
        let _ = std::fs::hard_link(&moved, path);
    }
    let _ = std::fs::remove_file(&moved);
}

/// Writes `bytes` to a temporary file next to `path`, then renames it over
/// `path`, so `path` is never left half-written. A `private` file (the
/// server key) is readable by its owner only on Unix; on Windows it gets
/// the state folder's permissions, which are the user's own.
fn save(path: &Path, bytes: &[u8], private: bool) -> Result<(), String> {
    let error = |e: std::io::Error| format!("{}: {e}", path.display());
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    let tmp = PathBuf::from(tmp);
    // A leftover from a stopped run could have looser permissions.
    let _ = std::fs::remove_file(&tmp);
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    if private {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    #[cfg(not(unix))]
    let _ = private;
    let mut file = options.open(&tmp).map_err(error)?;
    file.write_all(bytes).map_err(error)?;
    file.sync_all().map_err(error)?;
    drop(file);
    std::fs::rename(&tmp, path).map_err(error)
}

/// Raw messages, one per fixture file.
type Messages = Vec<Vec<u8>>;

/// The `.eml` files under `dir`, in path order: those for the Inbox, and
/// those for Sent (named `*.sent.eml`, tests/fixtures/conversations/README.md, #573).
fn fixtures(dir: &Path) -> Result<(Messages, Messages), String> {
    let mut paths = Vec::new();
    let mut pending = vec![dir.to_path_buf()];
    while let Some(folder) = pending.pop() {
        let entries =
            std::fs::read_dir(&folder).map_err(|e| format!("{}: {e}", folder.display()))?;
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(meta) = entry.metadata() else { continue };
            if meta.is_dir() {
                pending.push(path);
            } else if meta.len() <= MAX_FIXTURE_BYTES
                && path
                    .extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("eml"))
            {
                paths.push(path);
            }
        }
    }
    paths.sort();
    let mut inbox = Vec::new();
    let mut sent = Vec::new();
    for path in &paths {
        let Ok(bytes) = std::fs::read(path) else {
            continue;
        };
        // An LF-only checkout read as LF was "(No subject)" (#982).
        let bytes = mailcrane_testkit::crlf(&bytes);
        // The cap holds for what's served: CRLF can make an LF file twice as long.
        if u64::try_from(bytes.len()).unwrap_or(u64::MAX) > MAX_FIXTURE_BYTES {
            continue;
        }
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().to_ascii_lowercase())
            .unwrap_or_default();
        if name.ends_with(".sent.eml") {
            sent.push(bytes);
        } else {
            inbox.push(bytes);
        }
    }
    Ok((inbox, sent))
}

/// Seconds since 1970 now.
fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// This run's UIDVALIDITY: its start time in seconds. Nothing is kept
/// between runs, so UIDs start again at 1, and a new UIDVALIDITY tells a
/// client that already synced to drop the UIDs it knows (RFC 9051
/// §2.3.1.1). It must be a non-zero 32-bit number, which seconds stay
/// until 2106.
fn uidvalidity(started: u64) -> u32 {
    u32::try_from(started).unwrap_or(u32::MAX).max(1)
}

/// A small synthetic message for `--new-mail-every`, for the first user,
/// as the tests from before #1403 call it.
#[cfg(test)]
fn new_message(run: u64, n: u64, now: u64) -> Vec<u8> {
    new_message_to(USER, run, n, now)
}

/// A small synthetic message for `--new-mail-every`, to `user`. It is dated
/// `now` (RFC 5322 §3.3), so it sorts above the fixtures. Its Message-ID
/// includes the run's start time, so it is unique across runs (RFC 5322
/// §3.6.4), and the second user's has a `-2-` the first user's never has,
/// so two messages dripped in the same tick don't share one (#1403). The
/// second user's subject is "Dev Mail 2 · n", encoded (RFC 2047 §4.2).
fn new_message_to(user: &str, run: u64, n: u64, now: u64) -> Vec<u8> {
    let date = mailcrane_mime::format_date(i64::try_from(now).unwrap_or(i64::MAX));
    let (subject, id, text) = if user == USER {
        (
            format!("Test message {n}"),
            format!("dev-mail-{run}-{n}"),
            format!("Test message {n}"),
        )
    } else {
        (
            format!("=?utf-8?Q?Dev_Mail_2_=C2=B7_{n}?="),
            format!("dev-mail-{run}-2-{n}"),
            format!("Dev Mail 2 message {n}"),
        )
    };
    format!(
        "From: Dev Mail <sender@example.com>\r\n\
         To: {user}\r\n\
         Subject: {subject}\r\n\
         Message-ID: <{id}@example.com>\r\n\
         Date: {date}\r\n\
         Content-Type: text/plain; charset=utf-8\r\n\
         \r\n\
         {text} from cargo xtask dev-mail.\r\n"
    )
    .into_bytes()
}

/// The JMAP account's `n`th new message of a run started at `run` (#1687),
/// for `--new-mail-every`, received `now`.
fn jmap_new_message(run: u64, n: u64, now: u64) -> FakeEmail {
    let now = i64::try_from(now).unwrap_or(i64::MAX);
    let raw = format!(
        "From: Dev Mail <sender@example.com>\r\n\
         To: {JMAP_USER}\r\n\
         Subject: JMAP message {n}\r\n\
         Message-ID: <dev-mail-{run}-jmap-{n}@example.com>\r\n\
         Date: {}\r\n\
         Content-Type: text/plain; charset=utf-8\r\n\
         \r\n\
         JMAP message {n} from cargo xtask dev-mail.\r\n",
        mailcrane_mime::format_date(now)
    );
    FakeEmail {
        id: format!("dev-mail-{run}-{n}"),
        mailbox_id: "mb-inbox".into(),
        received_at: mailcrane_jmap::push::utc_date(now),
        subject: format!("JMAP message {n}"),
        from: "sender@example.com".into(),
        seen: false,
        raw,
    }
}

/// The second user's Inbox at start: one plain message, so the two Inboxes
/// are told apart at a glance (#1403).
fn welcome_message(run: u64) -> Vec<u8> {
    let date = mailcrane_mime::format_date(i64::try_from(run).unwrap_or(i64::MAX));
    format!(
        "From: Dev Mail <sender@example.com>\r\n\
         To: {USER2}\r\n\
         Subject: Welcome to the second dev account\r\n\
         Message-ID: <dev-mail-{run}-2-welcome@example.com>\r\n\
         Date: {date}\r\n\
         Content-Type: text/plain; charset=utf-8\r\n\
         \r\n\
         This is {USER2}, the second account cargo xtask dev-mail serves.\r\n"
    )
    .into_bytes()
}

/// The users whose Inbox gets a copy of a message sent to `envelope_to`:
/// each listed user once, matched without regard to case; anyone else is
/// dropped.
fn recipients_for(envelope_to: &[String]) -> Vec<&'static str> {
    USERS
        .into_iter()
        .filter(|user| envelope_to.iter().any(|to| to.eq_ignore_ascii_case(user)))
        .collect()
}

/// The JMAP account's identities (RFC 8621 §6.1, #1687): its own address
/// with a name and a signature; an alias with its own signature, a Reply-To
/// and a Bcc; and a wildcard, which sends as any address at that domain.
/// The first one replaces the fake's default identity, so the account has
/// these three only.
fn jmap_identities() -> [Value; 3] {
    [
        json!({"id": JMAP_OWN_ID, "name": "Dev JMAP", "email": JMAP_USER,
            "replyTo": null, "bcc": null,
            "textSignature": "Dev JMAP\nSent from cargo xtask dev-mail", "htmlSignature": "",
            "mayDelete": false}),
        json!({"id": JMAP_ALIAS_ID, "name": "Sales", "email": "sales@example.org",
            "replyTo": [{"name": "Sales desk", "email": "desk@example.org"}],
            "bcc": [{"name": null, "email": "archive@example.com"}],
            "textSignature": "Sales team, example.org", "htmlSignature": "",
            "mayDelete": true}),
        json!({"id": JMAP_WILDCARD_ID, "name": "Any address", "email": "*@example.net",
            "replyTo": null, "bcc": null, "textSignature": "", "htmlSignature": "",
            "mayDelete": true}),
    ]
}

/// The JMAP account's first messages: the Inbox fixtures the IMAP users
/// get, those that are UTF-8, each a copy (the JMAP store is its own).
/// Each is received at its own `Date`, so conversations keep their order;
/// one without a `Date` gets a time a minute after the last such one.
fn jmap_seed(inbox: &[Vec<u8>]) -> Vec<FakeEmail> {
    let mut fallback = SEED_FALLBACK_SECS;
    inbox
        .iter()
        .filter_map(|raw| {
            let raw = String::from_utf8(raw.clone()).ok()?;
            let parsed = mailcrane_mime::parse_message(raw.as_bytes()).ok()?;
            Some((raw, parsed))
        })
        .enumerate()
        .map(|(n, (raw, parsed))| FakeEmail {
            id: format!("dev-{}", n + 1),
            mailbox_id: "mb-inbox".into(),
            received_at: mailcrane_jmap::push::utc_date(parsed.date.unwrap_or_else(|| {
                fallback += 60;
                fallback
            })),
            subject: parsed.subject.unwrap_or_default(),
            from: parsed
                .from
                .first()
                .map(|a| a.email.clone())
                .unwrap_or_default(),
            seen: false,
            raw,
        })
        .collect()
}

/// When a seed message has no `Date`: from 25 Nov 2026, 08:00 UTC.
const SEED_FALLBACK_SECS: i64 = 1_795_593_600;

/// Starts the JMAP server (#1687) on `port` (any free one when `None`),
/// with the dev certificate, [`JMAP_USER`], the seed messages and the three
/// identities. The session names `127.0.0.1`, which the emulator reaches
/// through `adb reverse` and the certificate covers.
async fn start_jmap(
    dev: &DevCertificates,
    port: Option<u16>,
    inbox: &[Vec<u8>],
) -> Result<FakeJmap, String> {
    let mut builder = FakeJmap::builder()
        .user(JMAP_USER, PASSWORD)
        .session_host("127.0.0.1")
        .tls(TestTls::from_chain(dev)?);
    if let Some(port) = port {
        builder = builder.port(port);
    }
    for email in jmap_seed(inbox) {
        builder = builder.email(email);
    }
    let jmap = builder
        .start()
        .await
        .map_err(|e| format!("JMAP server: {e}"))?;
    for identity in jmap_identities() {
        jmap.put_identity(identity);
    }
    Ok(jmap)
}

/// The URL to type as the JMAP server in the app's manual setup.
fn jmap_session_url(port: u16) -> String {
    format!("https://127.0.0.1:{port}/jmap/session")
}

/// A mailbox with the folders both users have, SPECIAL-USE marked in
/// [`run`], and a UIDVALIDITY from the start time.
fn dev_mailbox(inbox: Messages, sent: Messages, started: u64) -> Mailbox {
    let mailbox = Mailbox::new(&[
        ("INBOX", inbox),
        ("Sent", sent),
        ("Drafts", Vec::new()),
        ("Archive", Vec::new()),
        ("Junk", Vec::new()),
        ("Trash", Vec::new()),
    ]);
    // Set before the server listens, so no client sees the default.
    mailbox.set_uidvalidity(uidvalidity(started));
    mailbox
}

async fn run(args: Args) -> Result<(), String> {
    let (dev, new) = certificates(&args.state)?;
    if args.certs_only {
        let ca = args.state.join(CA_FILE);
        if new {
            println!(
                "dev-mail: made a NEW dev CA at {}; install it on each emulator (docs/dev-mail.md).",
                ca.display()
            );
        } else {
            println!("dev-mail: dev CA at {} (unchanged).", ca.display());
        }
        return Ok(());
    }
    let (inbox, sent) = fixtures(&args.fixtures)?;
    // A JMAP port in use leaves IMAP and SMTP running, as before #1687.
    let jmap = match start_jmap(&dev, Some(JMAP_PORT), &inbox).await {
        Ok(jmap) => Some(jmap),
        Err(error) => {
            eprintln!("dev-mail: {error}; carrying on without the JMAP account.");
            None
        }
    };
    let count = inbox.len();
    let sent_count = sent.len();
    let started = now_secs();
    let mailbox = dev_mailbox(inbox, sent, started);
    let second = dev_mailbox(vec![welcome_message(started)], Vec::new(), started);

    let mut imap = FakeImap::builder()
        .user(USER, PASSWORD)
        .mailbox(mailbox)
        .account(USER2, PASSWORD, second)
        .special_use("Sent", "\\Sent")
        .special_use("Drafts", "\\Drafts")
        .special_use("Archive", "\\Archive")
        .special_use("Junk", "\\Junk")
        .special_use("Trash", "\\Trash")
        .tls(TestTls::from_chain(&dev)?)
        .ports(IMAP_PORTS.0, IMAP_PORTS.1);
    if let Some(delay) = args.fetch_body_delay {
        imap = imap.fault(Fault::DelayBodyFetch(delay));
    }
    let imap = imap.start().await?;
    let smtp = FakeSmtp::builder()
        .tls(TestTls::from_chain(&dev)?)
        .ports(SMTP_PORTS.0, SMTP_PORTS.1)
        .start()
        .await?;

    let ca = args.state.join(CA_FILE);
    println!(
        "dev-mail: fake IMAP, SMTP and JMAP running: {count} messages in {USER}'s Inbox, {sent_count} in Sent; 1 in {USER2}'s Inbox."
    );
    println!();
    println!("  On the emulator (cargo xtask dev-mail forwards the ports with adb reverse),");
    println!("  add a manual account (or two):");
    println!("    email / user   {USER} or {USER2}, typed exactly so");
    // AGENTS.md §4.4 says never log credentials. This one is the fake
    // server's own synthetic password, published in docs/dev-mail.md, and
    // you need it to sign in. It guards nothing real. The JMAP block below
    // prints the same one.
    println!("    password       {PASSWORD}");
    println!(
        "    IMAP           127.0.0.1 port {} (SSL/TLS) or {} (STARTTLS)",
        IMAP_PORTS.0, IMAP_PORTS.1
    );
    println!(
        "    SMTP           127.0.0.1 port {} (SSL/TLS) or {} (STARTTLS)",
        SMTP_PORTS.0, SMTP_PORTS.1
    );
    println!();
    if let Some(jmap) = &jmap {
        println!(
            "  JMAP account ({} messages in its Inbox), manual setup, type JMAP:",
            jmap.email_count()
        );
        println!("    email / user   {JMAP_USER}");
        // The synthetic password again (see above).
        println!("    password       {PASSWORD}");
        println!("    server         {}", jmap_session_url(JMAP_PORT));
        println!(
            "    identities     {JMAP_USER}, sales@example.org (Reply-To and Bcc), *@example.net"
        );
        println!();
    }
    if let Some(delay) = args.fetch_body_delay {
        println!(
            "  IMAP FETCHes that carry message bodies wait {} ms each (--fetch-body-delay-ms).",
            delay.as_millis()
        );
    }
    println!("  CA certificate: {}", ca.display());
    if new {
        println!("  This CA is NEW: install it on each emulator again (docs/dev-mail.md).");
    }
    println!("  Mail sent to {USER} or {USER2} arrives in that user's Inbox. Ctrl+C stops.");

    let mut delivered = 0usize;
    // A sign-out left by an earlier server doesn't carry over (#3047).
    match std::fs::remove_file(args.state.join(SIGNED_OUT_FILE)) {
        Ok(()) => println!("dev-mail: an earlier server's sign-out list was cleared."),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => eprintln!("dev-mail: could not clear {SIGNED_OUT_FILE}: {error}"),
    }
    let mut signed_out: Vec<String> = Vec::new();
    let mut tick = tokio::time::interval(Duration::from_secs(1));
    let mut drip = args.new_mail_every.map(tokio::time::interval);
    if let Some(drip) = drip.as_mut() {
        // The first tick fires at once; skip it so the Inbox starts as loaded.
        drip.tick().await;
    }
    let mut dripped = 0u64;
    loop {
        tokio::select! {
            _ = tick.tick() => {
                let sent = smtp.sent().await;
                for message in sent.iter().skip(delivered) {
                    for user in recipients_for(&message.envelope_to) {
                        if let Some(mailbox) = imap.mailbox_for(user) {
                            mailbox.deliver("INBOX", message.data.clone()).await;
                        }
                    }
                }
                delivered = sent.len();
                if let Some(now) = read_signed_out(&args.state).filter(|now| *now != signed_out) {
                    imap.set_signed_out(now.clone());
                    // Clients log in again, so a signed-out user's session ends now.
                    imap.drop_connections();
                    if now.is_empty() {
                        println!("dev-mail: every user can sign in again (IMAP sessions dropped).");
                    } else {
                        println!(
                            "dev-mail: signed out on the server: {} (IMAP sessions dropped).",
                            now.join(", ")
                        );
                    }
                    signed_out = now;
                }
            }
            _ = async {
                match drip.as_mut() {
                    Some(drip) => { drip.tick().await; }
                    None => std::future::pending::<()>().await,
                }
            } => {
                dripped = dripped.saturating_add(1);
                let now = now_secs();
                for user in USERS {
                    if let Some(mailbox) = imap.mailbox_for(user) {
                        mailbox
                            .deliver("INBOX", new_message_to(user, started, dripped, now))
                            .await;
                    }
                }
                if let Some(jmap) = &jmap {
                    jmap.deliver(jmap_new_message(started, dripped, now));
                }
            }
        }
    }
}

/// The users the signed-out file's text names: dev-mail's IMAP users only,
/// each once, in [`USERS`]' order. A line is a user name exactly, spaces
/// around it aside; anything else is ignored.
fn signed_out_users(text: &str) -> Vec<String> {
    USERS
        .iter()
        .filter(|user| text.lines().any(|line| line.trim() == **user))
        .map(|user| (*user).to_owned())
        .collect()
}

/// The signed-out users now: none when the file isn't there, `None` when it
/// couldn't be read (the last list stays).
fn read_signed_out(state: &Path) -> Option<Vec<String>> {
    match std::fs::read(state.join(SIGNED_OUT_FILE)) {
        Ok(bytes) => Some(signed_out_users(&String::from_utf8_lossy(&bytes))),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Some(Vec::new()),
        Err(_) => None,
    }
}

fn main() -> ExitCode {
    let args = match parse_args() {
        Ok(args) => args,
        Err(message) => {
            eprintln!("{message}");
            return ExitCode::FAILURE;
        }
    };
    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(error) => {
            eprintln!("dev-mail: {error}");
            return ExitCode::FAILURE;
        }
    };
    match runtime.block_on(run(args)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("dev-mail: {message}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mailcrane_jmap::{Auth, ClientConfig, Outgoing};

    /// #3047: the signed-out file names IMAP users, one per line; other
    /// lines, the JMAP user and near misses are ignored.
    #[test]
    fn the_signed_out_file_names_only_dev_mail_users() {
        assert!(signed_out_users("").is_empty());
        assert_eq!(
            signed_out_users("test2@example.org\r\n"),
            vec![USER2.to_owned()]
        );
        assert_eq!(
            signed_out_users(" test2@example.org \ntest@example.org\ntest2@example.org\n"),
            vec![USER.to_owned(), USER2.to_owned()],
            "in USERS' order, each once"
        );
        assert!(
            signed_out_users("TEST@example.org\njmap@example.org\nx test@example.org\n").is_empty()
        );

        let dir = std::env::temp_dir().join(format!("dev-mail-signed-out-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("dir");
        assert_eq!(read_signed_out(&dir), Some(Vec::new()), "no file: nobody");
        std::fs::write(dir.join(SIGNED_OUT_FILE), "test@example.org\n").expect("write");
        assert_eq!(read_signed_out(&dir), Some(vec![USER.to_owned()]));
        std::fs::remove_dir_all(&dir).expect("clean up");
    }

    /// The Inbox fixtures, as `cargo xtask dev-mail` reads them (all of
    /// `tests/fixtures`).
    fn inbox_fixtures() -> Vec<Vec<u8>> {
        let dir = std::path::Path::new(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../../tests/fixtures"
        ));
        fixtures(dir).expect("fixtures").0
    }

    /// The dev-mail JMAP server on a free port, and how the app signs in
    /// to it: the dev user, and the dev CA as the only extra trust.
    async fn dev_jmap() -> (FakeJmap, Auth, ClientConfig, String) {
        let dev = DevCertificates::generate(&NAMES).expect("certificates");
        let jmap = start_jmap(&dev, None, &inbox_fixtures())
            .await
            .expect("starts");
        let auth = Auth::Basic {
            username: JMAP_USER.into(),
            password: PASSWORD.into(),
        };
        let config = ClientConfig {
            extra_roots: vec![dev.ca_der.clone()],
            ..ClientConfig::default()
        };
        let url = jmap_session_url(jmap.addr().port());
        (jmap, auth, config, url)
    }

    /// #1687: the dev user signs in over TLS with the dev CA, at the URL
    /// the banner prints, and `Identity/get` gives the three identities.
    #[tokio::test]
    async fn the_jmap_account_signs_in_and_offers_three_identities() {
        let (_jmap, auth, config, url) = dev_jmap().await;
        let session = mailcrane_jmap::discover(&url, &auth, &config)
            .await
            .expect("signs in");
        assert!(session.submission, "it can send");
        let list = mailcrane_jmap::get_identity_list(&session, &auth, &config)
            .await
            .expect("Identity/get");
        let mut emails: Vec<&str> = list.list.iter().map(|i| i.email.as_str()).collect();
        emails.sort_unstable();
        assert_eq!(emails, ["*@example.net", JMAP_USER, "sales@example.org"]);
        let own = list.list.iter().find(|i| i.id == JMAP_OWN_ID).expect("own");
        assert_eq!(own.name, "Dev JMAP");
        assert!(!own.text_signature.is_empty(), "a signature");
        let sales = list
            .list
            .iter()
            .find(|i| i.id == JMAP_ALIAS_ID)
            .expect("alias");
        assert!(!sales.text_signature.is_empty(), "its own signature");
        assert_ne!(sales.text_signature, own.text_signature);
        assert_eq!(sales.reply_to.len(), 1, "a Reply-To");
        assert_eq!(sales.bcc.len(), 1, "a Bcc");
    }

    /// #1687: sending as the alias is an `EmailSubmission/set` with its
    /// identity id, and the message's From is the alias.
    #[tokio::test]
    async fn the_jmap_account_sends_as_the_alias() {
        let (jmap, auth, config, url) = dev_jmap().await;
        let session = mailcrane_jmap::discover(&url, &auth, &config)
            .await
            .expect("signs in");
        let raw = b"From: Sales <sales@example.org>\r\nTo: ann@example.com\r\n\
            Subject: From the alias\r\n\r\nHello\r\n"
            .to_vec();
        let sent = mailcrane_jmap::send_message(
            &session,
            &auth,
            &config,
            &Outgoing {
                raw,
                identity_id: JMAP_ALIAS_ID.into(),
                mail_from: "sales@example.org".into(),
                rcpt_to: vec!["ann@example.com".into()],
                drafts_mailbox_id: "mb-drafts".into(),
                sent_mailbox_id: Some("mb-sent".into()),
            },
        )
        .await
        .expect("sent");
        let submissions = jmap.submissions();
        assert_eq!(submissions.len(), 1);
        assert_eq!(submissions[0].identity_id, JMAP_ALIAS_ID);
        assert_eq!(submissions[0].mail_from, "sales@example.org");
        let stored = jmap.email_raw(&sent.email_id).expect("stored");
        let parsed = mailcrane_mime::parse_message(&stored).expect("parses");
        assert_eq!(parsed.from[0].email, "sales@example.org");
    }

    /// #1687: the JMAP account starts with its own copy of the Inbox
    /// fixtures, in a store of its own, with their subjects and senders.
    #[tokio::test]
    async fn the_jmap_account_starts_with_its_own_copy_of_the_fixtures() {
        let inbox = inbox_fixtures();
        let seed = jmap_seed(&inbox);
        assert!(
            seed.len() > 100,
            "the Inbox fixtures, not a few: {}",
            seed.len()
        );
        // Some fixtures have no From on purpose; the list shows the rest by sender.
        assert!(seed.iter().filter(|e| e.from.is_empty()).count() < seed.len() / 10);
        assert!(seed.iter().any(|e| !e.subject.is_empty()));
        let (jmap, ..) = dev_jmap().await;
        assert_eq!(jmap.email_count(), seed.len());
        assert_eq!(jmap.emails_in("mb-inbox").len(), seed.len());
    }

    /// #1687 review: a seed message is received at its own `Date`, so a
    /// conversation's answer comes after its question.
    #[test]
    fn a_seed_message_is_received_at_its_own_date() {
        let question = b"From: ann@example.com\r\nSubject: Lunch?\r\n\
            Date: Mon, 23 Nov 2026 09:00:00 +0000\r\n\r\nLunch?\r\n"
            .to_vec();
        let answer = b"From: bo@example.com\r\nSubject: Re: Lunch?\r\n\
            Date: Mon, 23 Nov 2026 10:15:00 +0000\r\n\r\nYes\r\n"
            .to_vec();
        let undated = b"From: cy@example.com\r\nSubject: No date\r\n\r\nHi\r\n".to_vec();
        // Newest first, as tests/fixtures/conversations numbers them.
        let seed = jmap_seed(&[answer, question, undated]);
        assert_eq!(seed[0].received_at, "2026-11-23T10:15:00Z");
        assert_eq!(seed[1].received_at, "2026-11-23T09:00:00Z");
        assert_eq!(seed[2].received_at, "2026-11-25T08:01:00Z");
    }

    /// #1687 review: `--new-mail-every` gives the JMAP account its own new
    /// message, received now.
    #[test]
    fn a_dripped_jmap_message_is_its_own_and_dated_now() {
        let email = jmap_new_message(7, 3, 1_795_593_600);
        assert_eq!(email.received_at, "2026-11-25T08:00:00Z");
        assert_eq!(email.subject, "JMAP message 3");
        let parsed = mailcrane_mime::parse_message(email.raw.as_bytes()).expect("parses");
        assert_eq!(parsed.date, Some(1_795_593_600));
        assert!(
            email.raw.contains("To: jmap@example.org\r\n"),
            "{}",
            email.raw
        );
        assert_ne!(email.id, jmap_new_message(7, 4, 1_795_593_600).id);
    }

    /// #1687: a port already taken fails with a message that names it.
    #[tokio::test]
    async fn a_jmap_port_in_use_says_so() {
        let taken = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = taken.local_addr().expect("addr").port();
        let dev = DevCertificates::generate(&NAMES).expect("certificates");
        let error = start_jmap(&dev, Some(port), &[])
            .await
            .expect_err("refused");
        assert!(error.starts_with("JMAP server: "), "{error}");
        assert!(error.contains(&port.to_string()), "{error}");
    }

    /// #982: a fixture checked out with LF line endings loads as CRLF, so the
    /// client reads its subject instead of "(No subject)".
    #[test]
    fn an_lf_only_fixture_loads_with_its_subject() {
        let dir = std::env::temp_dir().join(format!(
            "mailcrane-dev-mail-lf-{}-{}",
            std::process::id(),
            now_secs()
        ));
        std::fs::create_dir_all(&dir).expect("dir");
        let crlf_fixture = std::fs::read(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../../tests/fixtures/mime/auth-fail.eml"
        ))
        .expect("fixture");
        let lf: Vec<u8> = String::from_utf8(crlf_fixture.clone())
            .expect("utf-8")
            .replace("\r\n", "\n")
            .into_bytes();
        assert!(!lf.contains(&b'\r'), "really LF only");
        std::fs::write(dir.join("lf.eml"), &lf).expect("write");
        let (inbox, _) = fixtures(&dir).expect("read");
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(
            inbox,
            vec![crlf_fixture.clone()],
            "the same bytes as the CRLF file"
        );
        let parsed = mailcrane_mime::parse_message(&inbox[0]).expect("parses");
        let want = mailcrane_mime::parse_message(&crlf_fixture).expect("parses");
        assert!(parsed.subject.is_some());
        assert_eq!(parsed.subject, want.subject);
    }

    /// #3002: the body-fetch delay takes whole milliseconds, 1 to 8000.
    #[test]
    fn the_fetch_body_delay_takes_whole_milliseconds_within_the_cap() {
        assert_eq!(fetch_body_delay_ms("2500"), Ok(Duration::from_millis(2500)));
        assert_eq!(fetch_body_delay_ms(" 1 "), Ok(Duration::from_millis(1)));
        assert_eq!(
            fetch_body_delay_ms("8000"),
            Ok(Duration::from_millis(MAX_FETCH_BODY_DELAY_MS))
        );
        for bad in ["0", "8001", "-5", "1.5", "", "soon"] {
            assert!(fetch_body_delay_ms(bad).is_err(), "refused: {bad:?}");
        }
    }

    /// A restart must change UIDVALIDITY, because UIDs start again at 1
    /// (RFC 9051 §2.3.1.1); the value is never 0.
    #[test]
    fn uidvalidity_follows_the_start_time_and_is_never_zero() {
        assert_eq!(uidvalidity(1_795_000_000), 1_795_000_000);
        assert_ne!(uidvalidity(1_795_000_000), uidvalidity(1_795_000_060));
        assert_eq!(uidvalidity(0), 1);
        assert_eq!(uidvalidity(u64::MAX), u32::MAX);
    }

    /// Dripped mail is dated when it arrives and has a Message-ID that a
    /// later run can't repeat.
    #[test]
    fn dripped_mail_is_dated_now_with_an_id_unique_per_run() {
        let now = 1_795_000_000;
        let text = String::from_utf8(new_message(1_794_999_000, 3, now)).expect("utf-8");
        assert!(
            text.contains("\r\nDate: Wed, 18 Nov 2026 11:06:40 +0000\r\n"),
            "{text}"
        );
        assert!(text.contains("\r\nMessage-ID: <dev-mail-1794999000-3@example.com>\r\n"));
        assert_ne!(
            new_message(1, 1, now),
            new_message(2, 1, now),
            "same number, different run"
        );
    }

    /// #1403: mail reaches each listed user's Inbox once, whatever the
    /// case, and nobody else's.
    #[test]
    fn sent_mail_is_routed_to_each_listed_user() {
        let to = |list: &[&str]| list.iter().map(|s| (*s).to_string()).collect::<Vec<_>>();
        assert_eq!(recipients_for(&to(&["test2@example.org"])), vec![USER2]);
        assert_eq!(
            recipients_for(&to(&["test2@example.org", "test@example.org"])),
            vec![USER, USER2]
        );
        assert_eq!(recipients_for(&to(&["TEST2@Example.ORG"])), vec![USER2]);
        assert_eq!(recipients_for(&to(&["test@example.org"])), vec![USER]);
        assert!(recipients_for(&to(&["other@example.org"])).is_empty());
        assert!(recipients_for(&to(&["test3@example.org", "xtest2@example.org"])).is_empty());
        assert_eq!(
            recipients_for(&to(&["test2@example.org", "Test2@example.org"])),
            vec![USER2],
            "one copy each"
        );
    }

    /// #1403: the two users' dripped messages differ in subject, To and
    /// Message-ID, even in the same tick of the same run.
    #[test]
    fn each_user_gets_their_own_dripped_message() {
        let now = 1_795_000_000;
        let first = new_message_to(USER, 1_794_999_000, 1, now);
        let second = new_message_to(USER2, 1_794_999_000, 1, now);
        assert_eq!(first, new_message(1_794_999_000, 1, now));
        let one = mailcrane_mime::parse_message(&first).expect("parses");
        let two = mailcrane_mime::parse_message(&second).expect("parses");
        assert_eq!(one.subject.as_deref(), Some("Test message 1"));
        assert_eq!(two.subject.as_deref(), Some("Dev Mail 2 \u{b7} 1"));
        let text = String::from_utf8(second).expect("utf-8");
        assert!(text.is_ascii(), "{text}");
        assert!(text.contains("\r\nTo: test2@example.org\r\n"), "{text}");
        assert!(
            text.contains("\r\nMessage-ID: <dev-mail-1794999000-2-1@example.com>\r\n"),
            "{text}"
        );
        assert_ne!(one.message_id, two.message_id);
        // The second user's ids never meet the first user's, whatever n.
        assert_ne!(
            new_message_to(USER2, 7, 1, now),
            new_message_to(USER, 7, 21, now)
        );
    }

    /// #1403: the second user starts with one plain message to them, and
    /// their mailbox gets a new UIDVALIDITY on restart too.
    #[test]
    fn the_second_inbox_starts_with_a_welcome() {
        let text = String::from_utf8(welcome_message(1_795_000_000)).expect("utf-8");
        assert!(text.is_ascii());
        assert!(text.contains("\r\nTo: test2@example.org\r\n"));
        assert!(text.contains("\r\nSubject: Welcome to the second dev account\r\n"));
        let a = dev_mailbox(vec![welcome_message(1)], Vec::new(), 1_795_000_000);
        let b = dev_mailbox(vec![welcome_message(1)], Vec::new(), 1_795_000_060);
        assert_ne!(a.uidvalidity(), b.uidvalidity());
    }

    /// The certificate files are saved whole and read back as a working
    /// set; a broken set is remade, not served (#404 review).
    #[test]
    fn broken_saved_certificates_are_made_again() {
        let dir = std::env::temp_dir().join(format!(
            "mailcrane-dev-mail-test-{}-{}",
            std::process::id(),
            now_secs()
        ));
        let (first, new) = certificates(&dir).expect("first run");
        assert!(new);
        let (again, new) = certificates(&dir).expect("second run");
        assert!(!new, "a working set is kept");
        assert_eq!(again.ca_der, first.ca_der);
        assert!(!dir.join(format!("{LEAF_KEY_FILE}.tmp")).exists());

        // Half-written leaf, as an old version could leave it.
        let leaf = dir.join(LEAF_FILE);
        let bytes = std::fs::read(&leaf).expect("leaf");
        std::fs::write(&leaf, &bytes[..bytes.len() / 2]).expect("cut");
        let (fixed, new) = certificates(&dir).expect("repaired");
        assert!(new, "a broken set is remade");
        assert_ne!(fixed.ca_der, first.ca_der);
        fixed.check("10.0.2.2").expect("works");

        // One file missing.
        std::fs::remove_file(dir.join(CA_FILE)).expect("remove");
        let (_, new) = certificates(&dir).expect("remade");
        assert!(new);

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(dir.join(LEAF_KEY_FILE))
                .expect("key")
                .permissions()
                .mode();
            assert_eq!(mode & 0o077, 0, "key is owner-only: {mode:o}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Breaking a stale lock never takes a fresh one another run made in
    /// the meantime: it's linked back.
    #[test]
    fn a_fresh_lock_is_never_broken() {
        let dir = std::env::temp_dir().join(format!(
            "mailcrane-dev-mail-lock-{}-{}",
            std::process::id(),
            now_secs()
        ));
        std::fs::create_dir_all(&dir).expect("dir");
        let lock = dir.join(LOCK_FILE);
        std::fs::write(&lock, "").expect("lock");
        break_stale_lock(&lock);
        assert!(lock.is_file());
        assert_eq!(std::fs::read_dir(&dir).expect("list").count(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// #1515: two runs against one empty state folder end up with one CA:
    /// the one that waited for the lock reads the other's.
    #[test]
    fn two_runs_at_once_make_one_ca() {
        let dir = std::env::temp_dir().join(format!(
            "mailcrane-dev-mail-race-{}-{}",
            std::process::id(),
            now_secs()
        ));
        let runs: Vec<_> = (0..2)
            .map(|_| {
                let dir = dir.clone();
                std::thread::spawn(move || certificates(&dir).expect("run"))
            })
            .collect();
        let results: Vec<_> = runs
            .into_iter()
            .map(|run| run.join().expect("thread"))
            .collect();
        assert_eq!(results[0].0.ca_der, results[1].0.ca_der);
        assert_eq!(
            results.iter().filter(|(_, new)| *new).count(),
            1,
            "only one run makes a CA"
        );
        assert_eq!(
            std::fs::read(dir.join(CA_FILE)).expect("ca"),
            results[0].0.ca_der
        );
        assert!(!dir.join(LOCK_FILE).exists(), "the lock is removed");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
