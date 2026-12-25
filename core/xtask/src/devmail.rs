//! `cargo xtask dev-mail`: the fake IMAP, SMTP and JMAP (#1687) servers for
//! the Android emulator (#403, docs/dev-mail.md). The server itself is the testkit's
//! `dev-mail` binary; this finds the paths, installs the CA certificate on any
//! running emulator where `adb root` works (#1515), and starts it.

use std::ffi::OsStr;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::subject_hash::{certificate_der, md5, subject_hash_old};
use crate::{cargo, say, Ctx, Error};

/// Where the copied CA lands on the emulator, for Settings to install.
const DEVICE_CA: &str = "/sdcard/Download/mailcrane-dev-ca.crt";

/// The fixed ports of the `dev-mail` binary (IMAP TLS and STARTTLS, SMTP
/// TLS and submission, JMAP over HTTPS since #1687). They must match
/// `IMAP_PORTS`, `SMTP_PORTS` and `JMAP_PORT` in
/// `mailcrane-testkit/src/bin/dev-mail.rs`; a test checks they do.
const PORTS: [u16; 5] = [1993, 1143, 1465, 1587, 1443];

/// What `dev-mail` was asked: the arguments for the server, and the one serial to set up (#1962).
#[derive(Debug, PartialEq)]
struct Args {
    extra: Vec<String>,
    serial: Option<String>,
    /// `--no-build` (#2035): run the built binary, never cargo.
    no_build: bool,
}

fn parse_args(mut args: impl Iterator<Item = String>) -> Result<Args, Error> {
    let mut extra = Vec::new();
    let mut serial: Option<String> = None;
    let mut no_build = false;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--new-mail-every" => {
                let value = args
                    .next()
                    .ok_or("--new-mail-every needs a number of seconds")?;
                extra.push(arg);
                extra.push(value);
            }
            // #3002: passed to the server, which checks the value.
            "--fetch-body-delay-ms" => {
                let value = args
                    .next()
                    .ok_or("--fetch-body-delay-ms needs a number of milliseconds")?;
                extra.push(arg);
                extra.push(value);
            }
            "--serial" => {
                let value = args
                    .next()
                    .filter(|v| !v.is_empty() && !v.starts_with("--"))
                    .ok_or("--serial needs a device serial")?;
                if serial.replace(value).is_some() {
                    return Err("--serial is given once".into());
                }
            }
            "--no-build" => {
                if std::mem::replace(&mut no_build, true) {
                    return Err("--no-build is given once".into());
                }
            }
            other => return Err(format!("unknown argument `{other}` for dev-mail")),
        }
    }
    Ok(Args {
        extra,
        serial,
        no_build,
    })
}

/// What starts the server: a program and the arguments that come before `--state`.
#[derive(Debug, PartialEq)]
struct Launcher {
    program: std::ffi::OsString,
    prefix: Vec<&'static str>,
}

/// The built `dev-mail` binary: `CARGO_TARGET_DIR` if set, else `<core>/target`, then `debug/`.
/// It never asks cargo, so `--no-build` can't start one (#2035).
fn built_binary(core: &Path, target_dir: Option<std::ffi::OsString>) -> PathBuf {
    let target = target_dir.filter(|t| !t.is_empty()).map_or_else(
        || core.join("target"),
        |t| {
            // The server is spawned in `core`, cargo resolves a relative one against the cwd.
            std::path::absolute(PathBuf::from(t)).unwrap_or_default()
        },
    );
    target
        .join("debug")
        .join(format!("dev-mail{}", std::env::consts::EXE_SUFFIX))
}

/// `cargo run` of the testkit's binary, or with `no_build` the built binary itself (whatever its age).
/// A missing binary is an error that says how to build it; a half-written one fails when it starts.
fn launcher(
    no_build: bool,
    core: &Path,
    target_dir: Option<std::ffi::OsString>,
) -> Result<Launcher, Error> {
    if !no_build {
        return Ok(Launcher {
            program: cargo().into(),
            prefix: vec![
                "run",
                "--quiet",
                "-p",
                "mailcrane-testkit",
                "--bin",
                "dev-mail",
                "--",
            ],
        });
    }
    let bin = built_binary(core, target_dir);
    if !bin.is_file() {
        return Err(format!(
            "--no-build: {} doesn't exist; build it first with \
             `cargo build -p mailcrane-testkit --bin dev-mail`",
            bin.display()
        ));
    }
    Ok(Launcher {
        program: bin.into_os_string(),
        prefix: Vec::new(),
    })
}

/// Runs `program` in `dir` with stdio inherited; `Err` when it can't start.
fn run_os(dir: &Path, program: &OsStr, args: &[&OsStr]) -> Result<bool, Error> {
    let status = Command::new(program)
        .args(args)
        .current_dir(dir)
        .status()
        .map_err(|e| format!("could not start `{}`: {e}", program.to_string_lossy()))?;
    Ok(status.success())
}

pub fn run_server(ctx: &Ctx, args: impl Iterator<Item = String>) -> Result<ExitCode, Error> {
    let Args {
        extra,
        serial,
        no_build,
    } = parse_args(args)?;
    // Before any step: a missing binary stops here, with no emulator touched.
    let launch = launcher(no_build, &ctx.core, std::env::var_os("CARGO_TARGET_DIR"))?;

    let state = state_dir(ctx);
    let old = ctx.root.join(OLD_STATE_DIR);
    match migrate(&old, &state) {
        Ok(true) => say(format_args!(
            "dev-mail: copied the CA from {} to {}, which every worktree shares (#1515).",
            old.display(),
            state.display()
        )),
        Ok(false) => {}
        Err(e) => say(format_args!(
            "dev-mail: couldn't copy the CA from {} to {} ({e}); if no CA is there yet, \
             the server makes a new one.",
            old.display(),
            state.display()
        )),
    }
    let fixtures = ctx.root.join("tests").join("fixtures");
    let ca = state.join(CA_FILE);
    // Paths go through as `OsStr`, so a folder name that isn't valid
    // Unicode still works.
    let bin: Vec<&OsStr> = launch
        .prefix
        .iter()
        .copied()
        .chain(["--state"])
        .map(OsStr::new)
        .chain([state.as_os_str()])
        .collect();

    // Make the certificates first, so the CA can be copied before serving.
    let before = std::fs::read(&ca).ok();
    let mut certs = bin.clone();
    certs.push(OsStr::new("--certs-only"));
    if !run_os(&ctx.core, &launch.program, &certs)? {
        return Err("could not make the dev mail certificates".into());
    }
    // The server's own banner can't tell that this step just made the CA,
    // so say it here, before the emulator steps.
    let after = std::fs::read(&ca).ok();
    if after.is_some() && after != before {
        say(
            "dev-mail: this is a NEW CA. Emulators where adb root works get it below; \
             install it on any other emulator again (docs/dev-mail.md).",
        );
    }
    prepare_emulators_for(
        &mut RealAdb(adb()),
        &ca,
        &after.unwrap_or_default(),
        &state,
        serial.as_deref(),
    );

    let mut serve = bin;
    serve.push(OsStr::new("--fixtures"));
    serve.push(fixtures.as_os_str());
    serve.extend(extra.iter().map(OsStr::new));
    Ok(if run_os(&ctx.core, &launch.program, &serve)? {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}

/// The state folder of a single checkout, before #1515, relative to its
/// root. Still the fallback when git can't name the shared one.
const OLD_STATE_DIR: &str = ".dev-mail";

/// The state folder's name inside the git directory every checkout of the
/// repository shares (#1515).
const SHARED_STATE_DIR: &str = "mailcrane-dev-mail";

/// The CA file in the state folder. The state files must match `CA_FILE`,
/// `LEAF_FILE` and `LEAF_KEY_FILE` in
/// `mailcrane-testkit/src/bin/dev-mail.rs`; a test checks they do.
const CA_FILE: &str = "mailcrane-dev-ca.crt";

/// Every file of the state folder, the CA last: a run that reads the
/// folder while it's being copied finds no CA and waits for the set
/// rather than taking half of it.
const STATE_FILES: [&str; 3] = ["server.key.der", "server.der", CA_FILE];

/// The dev-mail state folder: one for the main checkout and every worktree
/// (#1515), inside the git directory they share, so one CA serves them all
/// until it expires. Each worktree used to make its own CA, and an emulator
/// that trusted one CA failed TLS against a server started from another.
fn state_dir(ctx: &Ctx) -> PathBuf {
    let git = Command::new("git")
        .arg("-C")
        .arg(&ctx.root)
        .args(["rev-parse", "--path-format=absolute", "--git-common-dir"])
        .output()
        .ok()
        .filter(|out| out.status.success())
        .map(|out| out.stdout);
    if git
        .as_deref()
        .is_some_and(|out| std::str::from_utf8(out).is_err())
    {
        say(format_args!(
            "dev-mail: git's directory path isn't valid Unicode, so this checkout's own {OLD_STATE_DIR} \
             is used instead of the folder every worktree shares."
        ));
    }
    shared_state_dir(&ctx.root, git.as_deref())
}

/// [`state_dir`] from `git rev-parse --git-common-dir`'s output, which is
/// the same for every checkout, or `None` when git couldn't give it: then
/// the checkout's own `.dev-mail`, as before.
fn shared_state_dir(root: &Path, git_output: Option<&[u8]>) -> PathBuf {
    // The last line: a git older than 2.31 doesn't know `--path-format`,
    // echoes it on a line of its own, then prints the path relative to
    // `root` (or absolute from a linked worktree).
    let common = git_output
        .and_then(|out| std::str::from_utf8(out).ok())
        .and_then(|out| out.lines().map(str::trim).rfind(|line| !line.is_empty()));
    match common {
        Some(dir) => root.join(dir).join(SHARED_STATE_DIR),
        None => root.join(OLD_STATE_DIR),
    }
}

/// Copies the checkout's own state folder (`old`, from before #1515) into
/// the shared one (`new`) when only the old one has a CA, so the CA
/// already installed on an emulator keeps working. A shared folder with a
/// CA is left alone. Returns whether it copied.
fn migrate(old: &Path, new: &Path) -> std::io::Result<bool> {
    if old == new || new.join(CA_FILE).exists() || !old.join(CA_FILE).is_file() {
        return Ok(false);
    }
    std::fs::create_dir_all(new)?;
    // The lock the testkit takes while it makes certificates: another run
    // never makes or copies a set while this one copies.
    let _lock = StateLock::take(new)?;
    if new.join(CA_FILE).exists() {
        return Ok(false);
    }
    for name in STATE_FILES {
        let from = old.join(name);
        if from.is_file() {
            // Copied beside it, then renamed: another run never reads half
            // a file.
            let tmp = new.join(format!("{name}.migrating-{}", std::process::id()));
            std::fs::copy(&from, &tmp)?;
            std::fs::rename(&tmp, new.join(name))?;
        }
    }
    Ok(true)
}

/// The state folder's lock file. It must match `LOCK_FILE` in
/// `mailcrane-testkit/src/bin/dev-mail.rs`, whose `StateLock` this one
/// mirrors (xtask can't depend on the testkit); a test checks the names.
const LOCK_FILE: &str = "certificates.lock";
/// A lock older than this was left by a run that was stopped.
const STALE_LOCK: Duration = Duration::from_secs(30);
/// How long to wait for another run's lock.
const LOCK_WAIT: Duration = Duration::from_secs(60);

/// Held while the state folder is written; removed when dropped,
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
    fn take(state: &Path) -> std::io::Result<Self> {
        Self::take_file(state.join(LOCK_FILE), STALE_LOCK, LOCK_WAIT)
    }

    /// Creates the lock file `path`, waiting up to `wait` while another run
    /// holds it, and breaking it once it's older than `stale`.
    fn take_file(path: PathBuf, stale: Duration, wait: Duration) -> std::io::Result<Self> {
        let started = Instant::now();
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
                    if is_stale(&path, stale) {
                        break_stale_lock(&path, stale);
                        continue;
                    }
                    if started.elapsed() > wait {
                        return Err(std::io::Error::other(format!(
                            "{} is held by another dev-mail run; delete it if none is running",
                            path.display()
                        )));
                    }
                    std::thread::sleep(Duration::from_millis(50));
                }
                Err(e) => return Err(e),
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

fn is_stale(path: &Path, stale: Duration) -> bool {
    std::fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|time| time.elapsed().ok())
        .is_some_and(|age| age > stale)
}

/// Removes a stale lock so that only one waiter wins: it's renamed away
/// first, and if what was renamed isn't the lock judged stale (its token
/// differs: another waiter's fresh lock), it's linked back.
fn break_stale_lock(path: &Path, stale: Duration) {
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
    if std::fs::read(&moved).ok().as_deref() != Some(&seen[..]) || !is_stale(&moved, stale) {
        let _ = std::fs::hard_link(&moved, path);
    }
    let _ = std::fs::remove_file(&moved);
}

/// What one `adb` command answered.
#[derive(Clone, Debug, Default, PartialEq)]
struct Reply {
    /// It ran and exited 0.
    ok: bool,
    /// Its stdout.
    out: Vec<u8>,
    /// Its stderr.
    err: Vec<u8>,
}

impl Reply {
    /// Stdout then stderr, as text: what adb said.
    fn text(&self) -> String {
        let mut all = self.out.clone();
        all.extend_from_slice(&self.err);
        String::from_utf8_lossy(&all).into_owned()
    }
}

/// Runs `adb`. A trait, so the tests can script the device's answers and
/// check the exact commands, as they did for the emulator check (#575).
trait Adb {
    /// `adb <args>`.
    fn run(&mut self, args: &[&str]) -> Reply;
    /// `adb -s <serial> push <local> <remote>`, with the local path as it
    /// is, valid Unicode or not.
    fn push(&mut self, serial: &str, local: &Path, remote: &str) -> Reply;
    /// Waits a moment, while adbd restarts or a TCP device reconnects.
    fn pause(&mut self);
}

/// The real `adb`.
struct RealAdb(PathBuf);

/// The longest one adb command may take: `wait-for-device` waits forever
/// for a device that never comes back.
const ADB_TIMEOUT: Duration = Duration::from_secs(60);

impl RealAdb {
    fn output(&self, command: &mut Command) -> Reply {
        let child = command
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn();
        let mut child = match child {
            Ok(child) => child,
            Err(e) => {
                return Reply {
                    ok: false,
                    out: Vec::new(),
                    err: format!("{}: {e}", self.0.display()).into_bytes(),
                }
            }
        };
        // Read both pipes while waiting, so a full pipe can't stall adb.
        let readers = [
            child
                .stdout
                .take()
                .map(|p| Box::new(p) as Box<dyn Read + Send>),
            child
                .stderr
                .take()
                .map(|p| Box::new(p) as Box<dyn Read + Send>),
        ]
        .map(|pipe| {
            pipe.map(|mut pipe| {
                std::thread::spawn(move || {
                    let mut bytes = Vec::new();
                    let _ = pipe.read_to_end(&mut bytes);
                    bytes
                })
            })
        });
        let started = Instant::now();
        let ok = loop {
            match child.try_wait() {
                Ok(Some(status)) => break status.success(),
                Ok(None) if started.elapsed() < ADB_TIMEOUT => {
                    std::thread::sleep(Duration::from_millis(50));
                }
                _ => {
                    let _ = child.kill();
                    let _ = child.wait();
                    break false;
                }
            }
        };
        let [out, err] = readers.map(|reader| {
            reader
                .and_then(|reader| reader.join().ok())
                .unwrap_or_default()
        });
        Reply { ok, out, err }
    }
}

impl Adb for RealAdb {
    fn run(&mut self, args: &[&str]) -> Reply {
        self.output(Command::new(&self.0).args(args))
    }

    fn push(&mut self, serial: &str, local: &Path, remote: &str) -> Reply {
        self.output(
            Command::new(&self.0)
                .args(["-s", serial, "push"])
                .arg(local)
                .arg(remote),
        )
    }

    fn pause(&mut self) {
        std::thread::sleep(Duration::from_secs(1));
    }
}

/// `adb` from the SDK when it's there, otherwise from PATH.
fn adb() -> PathBuf {
    for var in ["ANDROID_HOME", "ANDROID_SDK_ROOT"] {
        if let Ok(sdk) = std::env::var(var) {
            let tools = Path::new(&sdk).join("platform-tools");
            for name in ["adb.exe", "adb"] {
                let candidate = tools.join(name);
                if candidate.is_file() {
                    return candidate;
                }
            }
        }
    }
    PathBuf::from("adb")
}

/// Gets every running emulator ready: installs the CA in its user CA store
/// when `adb root` works there (#1515), otherwise copies it over for
/// Settings, and forwards the server's ports with `adb reverse`, so the app
/// reaches the server at `127.0.0.1`. On API 37 the app's connections to
/// `10.0.2.2`, the emulator's alias for the host, never arrive (#404 QA),
/// while `adb reverse` works. Never a physical phone: a CA on a real device
/// would let whoever holds the server key read its traffic, so only devices
/// that say they are emulators (`ro.kernel.qemu` or `ro.boot.qemu` is `1`)
/// are touched, whatever their serial: a remote emulator's is
/// `127.0.0.1:5557`, not `emulator-NNNN` (#575, docs/fleet.md).
///
/// `state` is the state folder, where a lock per emulator keeps two runs
/// from restarting its adbd at once.
#[cfg(test)]
fn prepare_emulators(adb: &mut dyn Adb, ca: &Path, ca_der: &[u8], state: &Path) {
    prepare_emulators_for(adb, ca, ca_der, state, None);
}

/// [`prepare_emulators`], or with `only` (`--serial`, #1962) just that one
/// device: every other device is left alone, with no line for it, so a second
/// emulator someone else is using isn't restarted under them.
fn prepare_emulators_for(
    adb: &mut dyn Adb,
    ca: &Path,
    ca_der: &[u8],
    state: &Path,
    only: Option<&str>,
) {
    let listing = adb.run(&["devices"]);
    if !listing.ok {
        say(format_args!(
            "dev-mail: adb isn't there or `adb devices` failed ({}). Install the CA on the \
             emulator yourself, and run:",
            listing.text().trim()
        ));
        say_reverse_commands(UNKNOWN_SERIAL);
        return;
    }
    // Stdout only: a warning the adb client prints on stderr isn't a device.
    let listing = String::from_utf8_lossy(&listing.out);
    let (mut ready, mut not_ready) = devices(&listing);
    if let Some(only) = only {
        ready.retain(|serial| *serial == only);
        not_ready.retain(|(serial, _)| *serial == only);
        if ready.is_empty() && not_ready.is_empty() {
            say(format_args!(
                "dev-mail: {only} isn't listed by `adb devices`, so nothing was set up."
            ));
            return;
        }
    }
    for (serial, state) in &not_ready {
        say(format_args!(
            "dev-mail: {serial} is {state}, so it wasn't checked or set up. If it's an \
             emulator, wait for it to boot, then run this again."
        ));
    }
    let (emulators, others) =
        emulators_among(&ready, |serial, name| device_prop(&mut *adb, serial, name));
    for serial in &others {
        say(format_args!(
            "dev-mail: {serial} isn't an emulator (neither ro.kernel.qemu nor ro.boot.qemu is 1), \
             so it was left alone."
        ));
    }
    if emulators.is_empty() {
        if not_ready.is_empty() {
            say("dev-mail: no running emulator; start one and run this again to set it up.");
        }
        return;
    }
    let hash = subject_hash_old(ca_der);
    for serial in emulators {
        // The emulator's lock, when the install took it: held until the
        // ports are forwarded, so a waiting run's adbd restart can't drop
        // them.
        let mut held = None;
        let installed = match &hash {
            Some(hash) => install_ca(&mut *adb, serial, ca, ca_der, hash, state, &mut held),
            None => Install::Failed(format!("{} isn't a certificate", ca.display())),
        };
        match installed {
            Install::Installed => say(format_args!(
                "dev-mail: installed the CA on {serial}. If the app was running there, \
                 force-stop it, so it reads the new CA."
            )),
            Install::Recorded => {
                say(format_args!(
                    "dev-mail: the CA was installed on {serial} since it last booted, so adbd \
                     wasn't restarted. If you removed it since, run `adb -s {serial} shell \
                     setprop {CA_MARK} ''` and run this again."
                ));
            }
            Install::AlreadyThere => {
                say(format_args!(
                    "dev-mail: the CA was already installed on {serial}."
                ));
            }
            Install::NoRoot => copy_ca(&mut *adb, serial, ca),
            Install::Failed(why) => {
                say(format_args!(
                    "dev-mail: couldn't install the CA on {serial} ({why})."
                ));
                copy_ca(&mut *adb, serial, ca);
            }
        }
        // Last: `adb root` and `adb unroot` restart adbd, which drops every
        // reverse made before.
        reverse_ports(&mut *adb, serial);
        drop(held);
    }
}

/// Where Android keeps the CAs the user installed: one file per CA, named
/// `<subject_hash_old>.<n>`.
const USER_CA_STORE: &str = "/data/misc/user/0/cacerts-added";

/// How many times `adb connect` is tried for a TCP device that adbd's
/// restart dropped.
const CONNECT_TRIES: usize = 5;

/// What [`install_ca`] did.
#[derive(Debug, PartialEq)]
enum Install {
    Installed,
    AlreadyThere,
    /// [`CA_MARK`] says this CA went in since the emulator booted: nothing
    /// was asked of the store, and adbd wasn't restarted.
    Recorded,
    /// `adb root` isn't available (a production image): Settings it is.
    NoRoot,
    /// Root worked but the install didn't; says why.
    Failed(String),
}

/// A property set on the emulator once the CA is in its store (#1515
/// review): the CA's MD5. Where the shell user can't read the store
/// (standard images), it's how a later run knows the CA is there without
/// `adb root`, whose adbd restart drops every other adb session on the
/// emulator, QA's too. The shell user may set and read `debug.*`
/// properties. They live in memory: a reboot or a wipe clears this one,
/// and loading a snapshot brings back the value it was saved with, so it's
/// never there for a CA that isn't.
const CA_MARK: &str = "debug.mailcrane.dev_ca";

/// How long a run waits for another run to finish with one emulator's adbd.
const EMULATOR_LOCK_WAIT: Duration = Duration::from_secs(300);
/// When an emulator's lock counts as left by a stopped run: longer than a
/// run can hold it, about 40 adb commands of up to [`ADB_TIMEOUT`] each
/// (root, reconnects, `id -u`, the store, unroot, reconnects, the forwards).
const EMULATOR_LOCK_STALE: Duration = Duration::from_secs(60 * ADB_TIMEOUT.as_secs());

/// How many times `id -u` is asked after `adb root`, a pause between each,
/// before adbd counts as not restarted as root.
const ROOT_TRIES: usize = 10;

/// The CA as [`CA_MARK`] holds it.
fn ca_mark(ca_der: &[u8]) -> String {
    use std::fmt::Write as _;
    md5(ca_der).iter().fold(String::new(), |mut hex, b| {
        let _ = write!(hex, "{b:02x}");
        hex
    })
}

/// Whether [`CA_MARK`] on `serial` names this CA.
fn marked(adb: &mut dyn Adb, serial: &str, mark: &str) -> bool {
    device_prop(adb, serial, CA_MARK).is_some_and(|value| value.trim() == mark)
}

/// `serial` as part of a file name.
fn file_safe(serial: &str) -> String {
    serial
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect()
}

/// Installs the CA in emulator `serial`'s user CA store as
/// `<hash>.<lowest free n>`, unless a file there already holds it (#1515).
/// Older CAs stay: their keys were thrown away, so they are harmless. Runs
/// as root and puts adbd back as it was; the caller forwards the ports
/// afterwards. The caller has checked that `serial` is an emulator.
///
/// adbd is restarted at most once per boot of the emulator for one CA:
/// never when [`CA_MARK`] already names it, and one run at a time, under a
/// lock per emulator in `state`, which is left in `held` for the caller to
/// release after forwarding the ports.
fn install_ca(
    adb: &mut dyn Adb,
    serial: &str,
    ca: &Path,
    ca_der: &[u8],
    hash: &str,
    state: &Path,
    held: &mut Option<StateLock>,
) -> Install {
    let mark = ca_mark(ca_der);
    if marked(adb, serial, &mark) {
        return Install::Recorded;
    }
    // Where the shell user may read the store, an installed CA is found
    // without restarting adbd.
    if matches!(look(adb, serial, hash, ca_der), Store::Holds) {
        set_mark(adb, serial, &mark);
        return Install::AlreadyThere;
    }
    let lock = std::fs::create_dir_all(state).and_then(|()| {
        StateLock::take_file(
            state.join(format!("adb-{}.lock", file_safe(serial))),
            EMULATOR_LOCK_STALE,
            EMULATOR_LOCK_WAIT,
        )
    });
    match lock {
        Ok(lock) => *held = Some(lock),
        // Still held after the wait: the other run may have installed it.
        Err(_) if marked(adb, serial, &mark) => return Install::Recorded,
        Err(e) => return Install::Failed(e.to_string()),
    }
    // Another run may have installed it while this one waited.
    if marked(adb, serial, &mark) {
        return Install::Recorded;
    }
    let root = adb.run(&["-s", serial, "root"]);
    let said = root.text();
    // "adbd cannot run as root in production builds"
    if !root.ok || said.contains("cannot run as root") {
        return Install::NoRoot;
    }
    let was_root = said.contains("already running as root");
    let installed = if was_root || (reconnect(adb, serial) && runs_as_root(adb, serial)) {
        install_as_root(adb, serial, ca, ca_der, hash)
    } else {
        Install::Failed(format!("{serial} didn't come back as root after adb root"))
    };
    if !was_root {
        // Even when it didn't come back: it may later, and must not as root.
        adb.run(&["-s", serial, "unroot"]);
        // If it doesn't come back, `adb reverse` fails next and says so.
        reconnect(adb, serial);
    }
    if matches!(installed, Install::Installed | Install::AlreadyThere) {
        set_mark(adb, serial, &mark);
    }
    installed
}

/// Sets [`CA_MARK`]; best effort: without it, the next run looks again.
fn set_mark(adb: &mut dyn Adb, serial: &str, mark: &str) {
    adb.run(&["-s", serial, "shell", "setprop", CA_MARK, mark]);
}

/// Whether adbd on `serial` runs as root by now. `wait-for-device` can
/// answer before the old adbd has gone, so the answer is checked: `id -u`
/// is `0`, asked again after a pause until it is.
fn runs_as_root(adb: &mut dyn Adb, serial: &str) -> bool {
    for tried in 1..=ROOT_TRIES {
        let id = adb.run(&["-s", serial, "shell", "id", "-u"]);
        if id.ok && String::from_utf8_lossy(&id.out).trim() == "0" {
            return true;
        }
        if tried < ROOT_TRIES {
            adb.pause();
        }
    }
    false
}

/// What [`look`] found in the user CA store.
enum Store {
    /// A file there holds the CA.
    Holds,
    /// It doesn't; these numbers are taken for the hash.
    Without(Vec<u32>),
    /// The store couldn't be listed.
    Unlisted,
}

/// Lists the user CA store and reads each `<hash>.<n>` in it.
fn look(adb: &mut dyn Adb, serial: &str, hash: &str, ca_der: &[u8]) -> Store {
    let listing = adb.run(&["-s", serial, "shell", "ls", USER_CA_STORE]);
    if !listing.ok {
        return Store::Unlisted;
    }
    let names: Vec<String> = String::from_utf8_lossy(&listing.out)
        .split_whitespace()
        .map(str::to_owned)
        .collect();
    let taken = numbers_taken(&names, hash);
    for n in &taken {
        let path = format!("{USER_CA_STORE}/{hash}.{n}");
        let held = adb.run(&["-s", serial, "exec-out", "cat", &path]);
        // Stdout only: a warning from the adb client is not the file.
        if held.ok && certificate_der(&held.out).as_deref() == Some(ca_der) {
            return Store::Holds;
        }
    }
    Store::Without(taken)
}

/// The store steps of [`install_ca`], with adbd running as root. Never
/// writes over a file that is there.
fn install_as_root(
    adb: &mut dyn Adb,
    serial: &str,
    ca: &Path,
    ca_der: &[u8],
    hash: &str,
) -> Install {
    let shell = |adb: &mut dyn Adb, args: &[&str]| {
        let mut full = vec!["-s", serial, "shell"];
        full.extend_from_slice(args);
        adb.run(&full).ok
    };
    let taken = match look(adb, serial, hash, ca_der) {
        Store::Holds => return Install::AlreadyThere,
        Store::Without(taken) => taken,
        // Listing failed though the folder is there: its names are unknown,
        // so nothing is written rather than risk replacing a CA.
        Store::Unlisted if shell(adb, &["test", "-d", USER_CA_STORE]) => {
            return Install::Failed(format!("couldn't list {USER_CA_STORE}"));
        }
        Store::Unlisted => {
            // No user CA was ever installed: make the folder as Android does.
            let made = shell(adb, &["mkdir", "-p", USER_CA_STORE])
                && shell(adb, &["chown", "system:system", USER_CA_STORE])
                && shell(adb, &["chmod", "755", USER_CA_STORE]);
            if !made {
                return Install::Failed(format!("couldn't make {USER_CA_STORE}"));
            }
            Vec::new()
        }
    };
    let target = format!("{USER_CA_STORE}/{hash}.{}", next_free(&taken));
    if !adb.push(serial, ca, &target).ok {
        return Install::Failed(format!("couldn't write {target}"));
    }
    if !(shell(adb, &["chown", "system:system", &target]) && shell(adb, &["chmod", "644", &target]))
    {
        return Install::Failed(format!("couldn't set the owner and mode of {target}"));
    }
    // The SELinux label Android's own files get; best effort.
    shell(adb, &["restorecon", &target]);
    Install::Installed
}

/// The `n` of every `<hash>.<n>` among `names`, in order.
fn numbers_taken(names: &[String], hash: &str) -> Vec<u32> {
    let prefix = format!("{hash}.");
    let mut taken: Vec<u32> = names
        .iter()
        .filter_map(|name| name.strip_prefix(&prefix)?.parse().ok())
        .collect();
    taken.sort_unstable();
    taken
}

/// The lowest number not in `taken`.
fn next_free(taken: &[u32]) -> u32 {
    (0..).find(|n| !taken.contains(n)).unwrap_or(0)
}

/// Waits for `serial` after adbd restarted. A TCP serial such as
/// `127.0.0.1:5557` drops then and is connected again by the same serial,
/// never by picking another device. False if it didn't come back.
fn reconnect(adb: &mut dyn Adb, serial: &str) -> bool {
    adb.pause();
    if serial.contains(':') {
        let mut connected = false;
        for _ in 0..CONNECT_TRIES {
            let reply = adb.run(&["connect", serial]);
            // "connected to …" or "already connected to …".
            if reply.ok && reply.text().contains("connected to") {
                connected = true;
                break;
            }
            adb.pause();
        }
        if !connected {
            return false;
        }
    }
    adb.run(&["-s", serial, "wait-for-device"]).ok
}

/// The fallback without root: copies the CA to the emulator's Download
/// folder, for Settings to install.
fn copy_ca(adb: &mut dyn Adb, serial: &str, ca: &Path) {
    if adb.push(serial, ca, DEVICE_CA).ok {
        say(format_args!(
            "dev-mail: copied the CA to {serial} as Download/mailcrane-dev-ca.crt. \
             Install it once: {SETTINGS_PATH} (docs/dev-mail.md)."
        ));
    } else {
        say(format_args!("dev-mail: could not copy the CA to {serial}."));
    }
}

/// `adb -s <serial> reverse tcp:P tcp:P` for each server port: on the
/// emulator, `127.0.0.1:P` then reaches `127.0.0.1:P` on this machine.
fn reverse_ports(adb: &mut dyn Adb, serial: &str) {
    let failed: Vec<u16> = PORTS
        .iter()
        .copied()
        .filter(|port| {
            let spec = format!("tcp:{port}");
            !adb.run(&["-s", serial, "reverse", &spec, &spec]).ok
        })
        .collect();
    if failed.is_empty() {
        say(format_args!(
            "dev-mail: forwarded ports {} on {serial} to this machine (adb reverse); \
             use 127.0.0.1 as the server in the app.",
            port_list()
        ));
    } else {
        say(format_args!(
            "dev-mail: adb reverse failed on {serial} for port(s) {failed:?}; run:"
        ));
        say_reverse_commands(serial);
    }
}

/// Stands in for the serial when adb couldn't list the emulators.
const UNKNOWN_SERIAL: &str = "emulator-NNNN";

/// Prints the `adb reverse` commands for setting up emulator `serial` by
/// hand.
fn say_reverse_commands(serial: &str) {
    for line in reverse_commands(serial) {
        say(format_args!("    {line}"));
    }
}

fn reverse_commands(serial: &str) -> Vec<String> {
    PORTS
        .iter()
        .map(|port| format!("adb -s {serial} reverse tcp:{port} tcp:{port}"))
        .collect()
}

fn port_list() -> String {
    PORTS.map(|p| p.to_string()).join(", ")
}

/// Where to install a CA certificate in the emulator's Settings, as
/// docs/dev-mail.md gives it.
const SETTINGS_PATH: &str = "Settings > Security & privacy > More security settings > \
     Encryption & credentials > Install a certificate > CA certificate \
     (or search Settings for \"CA certificate\")";

/// From `adb devices` output: the devices that are ready, and the ones that
/// aren't (`offline`, `unauthorized`), with their state. Emulators and phones
/// alike: which is which is asked of each ready device ([`emulators_among`]),
/// never guessed from the serial.
fn devices(listing: &str) -> (Vec<&str>, Vec<(&str, &str)>) {
    let mut ready = Vec::new();
    let mut not_ready = Vec::new();
    for line in listing.lines() {
        let line = line.trim();
        // The header, and adb's own notes such as "* daemon started successfully".
        if line.starts_with("List of devices") || line.starts_with('*') {
            continue;
        }
        let mut parts = line.split_whitespace();
        if let (Some(serial), Some(state)) = (parts.next(), parts.next()) {
            if state == "device" {
                ready.push(serial);
            } else {
                not_ready.push((serial, state));
            }
        }
    }
    (ready, not_ready)
}

/// The properties an emulator sets to `1`. Older images set
/// `ro.kernel.qemu`, newer ones may only set `ro.boot.qemu`; a phone sets
/// neither (#575).
const QEMU_PROPS: [&str; 2] = ["ro.kernel.qemu", "ro.boot.qemu"];

/// Splits ready devices into emulators and everything else. A device is an
/// emulator only if one of [`QEMU_PROPS`], read with `prop(serial, name)`,
/// is `1`. A device where neither is, or that can't be asked, is treated as
/// a phone and never gets the CA (#575): it fails closed.
fn emulators_among<'a>(
    ready: &[&'a str],
    mut prop: impl FnMut(&str, &str) -> Option<String>,
) -> (Vec<&'a str>, Vec<&'a str>) {
    ready.iter().copied().partition(|serial| {
        QEMU_PROPS
            .iter()
            .any(|name| prop(serial, name).is_some_and(|value| value.trim() == "1"))
    })
}

/// `adb -s <serial> shell getprop <name>`, or `None` if adb failed.
/// Stdout only: a warning the adb client prints on stderr isn't the value.
fn device_prop(adb: &mut dyn Adb, serial: &str, name: &str) -> Option<String> {
    let reply = adb.run(&["-s", serial, "shell", "getprop", name]);
    reply
        .ok
        .then(|| String::from_utf8_lossy(&reply.out).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::subject_hash::tests::TEST_CA_PEM;

    /// Scripted adb: logs each command as one line (`push` as
    /// `-s <serial> push <remote>`) and answers it with `answer`.
    struct FakeAdb<F: FnMut(&str) -> Reply> {
        log: Vec<String>,
        answer: F,
    }

    impl<F: FnMut(&str) -> Reply> Adb for FakeAdb<F> {
        fn run(&mut self, args: &[&str]) -> Reply {
            let line = args.join(" ");
            self.log.push(line.clone());
            (self.answer)(&line)
        }

        fn push(&mut self, serial: &str, _local: &Path, remote: &str) -> Reply {
            let line = format!("-s {serial} push {remote}");
            self.log.push(line.clone());
            (self.answer)(&line)
        }

        fn pause(&mut self) {}
    }

    fn ok(out: impl Into<Vec<u8>>) -> Reply {
        Reply {
            ok: true,
            out: out.into(),
            err: Vec::new(),
        }
    }

    fn failed(err: &str) -> Reply {
        Reply {
            ok: false,
            out: Vec::new(),
            err: err.into(),
        }
    }

    fn test_ca() -> Vec<u8> {
        certificate_der(TEST_CA_PEM.as_bytes()).expect("test CA")
    }

    /// The test CA's `subject_hash_old` (`subject_hash.rs` pins it).
    const HASH: &str = "4588cdb0";

    /// An emulator at `serial` on a userdebug image: it says qemu, `adb
    /// root` works, and the store lists `store` (or doesn't exist, for
    /// `None`), each file holding `held(name)`. The shell user may read the
    /// store only if `shell_reads`; root always may. Other commands succeed.
    fn emulator<'a>(
        serial: &'a str,
        shell_reads: bool,
        store: Option<&'a str>,
        held: impl Fn(&str) -> Vec<u8> + 'a,
    ) -> impl FnMut(&str) -> Reply + 'a {
        let mut rooted = false;
        // The value of CA_MARK, which a reboot would clear.
        let mut mark = String::new();
        move |line| {
            let rest = line.strip_prefix(&format!("-s {serial} ")).unwrap_or(line);
            let reads = rooted || shell_reads;
            if let Some(value) = rest.strip_prefix(&format!("shell setprop {CA_MARK} ")) {
                value.clone_into(&mut mark);
                ok("")
            } else if rest == format!("shell getprop {CA_MARK}") {
                ok(format!("{mark}\n"))
            } else if rest == "shell id -u" {
                ok(if rooted { "0\n" } else { "2000\n" })
            } else if line == "devices" {
                ok(format!("List of devices attached\n{serial}\tdevice\n"))
            } else if rest == "shell getprop ro.kernel.qemu" {
                ok("1\n")
            } else if rest == "root" {
                rooted = true;
                ok("restarting adbd as root\n")
            } else if rest == "unroot" {
                rooted = false;
                ok("restarting adbd as non root\n")
            } else if line.starts_with("connect ") {
                ok(format!("connected to {serial}\n"))
            } else if rest == format!("shell ls {USER_CA_STORE}") {
                match store {
                    Some(_) if !reads => {
                        failed("ls: /data/misc/user/0/cacerts-added: Permission denied")
                    }
                    Some(names) => ok(names),
                    None => {
                        failed("ls: /data/misc/user/0/cacerts-added: No such file or directory")
                    }
                }
            } else if rest == format!("shell test -d {USER_CA_STORE}") {
                if store.is_some() {
                    ok("")
                } else {
                    failed("")
                }
            } else if let Some(path) = rest.strip_prefix("exec-out cat ") {
                if reads {
                    ok(held(path.rsplit('/').next().unwrap_or_default()))
                } else {
                    failed("Permission denied")
                }
            } else {
                ok("")
            }
        }
    }

    fn reverses(serial: &str) -> Vec<String> {
        PORTS
            .iter()
            .map(|p| format!("-s {serial} reverse tcp:{p} tcp:{p}"))
            .collect()
    }

    fn lines(serial: &str, steps: &[&str]) -> Vec<String> {
        steps
            .iter()
            .map(|step| match step.strip_prefix('!') {
                // A command without `-s <serial>`.
                Some(bare) => bare.to_owned(),
                None => format!("-s {serial} {step}"),
            })
            .collect()
    }

    /// Two emulators answering one `adb`: `devices` lists both, anything else goes to the one it names.
    fn two_emulators<'a>(first: &'a str, second: &'a str) -> impl FnMut(&str) -> Reply + 'a {
        let mut one = emulator(first, false, Some(""), |_| Vec::new());
        let mut two = emulator(second, false, Some(""), |_| Vec::new());
        move |line| {
            if line == "devices" {
                ok(format!(
                    "List of devices attached\n{first}\tdevice\n{second}\tdevice\n"
                ))
            } else if line.starts_with(&format!("-s {second} ")) {
                two(line)
            } else {
                one(line)
            }
        }
    }

    /// #1962: with `--serial`, root, the CA and the port forwards go to that serial only.
    #[test]
    fn with_a_serial_only_that_emulator_is_set_up() {
        let mut adb = FakeAdb {
            log: Vec::new(),
            answer: two_emulators("emulator-5554", "emulator-5556"),
        };
        prepare_emulators_for(
            &mut adb,
            Path::new("ca.crt"),
            &test_ca(),
            &temp_dir("adb-serial"),
            Some("emulator-5556"),
        );
        assert!(
            adb.log.iter().any(|l| l == "-s emulator-5556 root"),
            "{:?}",
            adb.log
        );
        for port in PORTS {
            let line = format!("-s emulator-5556 reverse tcp:{port} tcp:{port}");
            assert!(adb.log.contains(&line), "{line} missing: {:?}", adb.log);
        }
        assert!(
            adb.log
                .iter()
                .all(|l| l == "devices" || l.starts_with("-s emulator-5556 ")),
            "another device was touched: {:?}",
            adb.log
        );
    }

    /// #1962: without `--serial`, every ready emulator gets them, as before.
    #[test]
    fn without_a_serial_both_emulators_are_set_up() {
        let mut adb = FakeAdb {
            log: Vec::new(),
            answer: two_emulators("emulator-5554", "emulator-5556"),
        };
        prepare_emulators(
            &mut adb,
            Path::new("ca.crt"),
            &test_ca(),
            &temp_dir("adb-both"),
        );
        for serial in ["emulator-5554", "emulator-5556"] {
            assert!(
                adb.log.contains(&format!("-s {serial} root")),
                "{serial} not rooted: {:?}",
                adb.log
            );
            assert!(
                adb.log
                    .contains(&format!("-s {serial} reverse tcp:1993 tcp:1993")),
                "{serial} not forwarded: {:?}",
                adb.log
            );
        }
    }

    /// #1962: a serial `adb devices` doesn't list: one line, and nothing but `adb devices` runs.
    #[test]
    fn an_unlisted_serial_calls_only_adb_devices() {
        let mut adb = FakeAdb {
            log: Vec::new(),
            answer: two_emulators("emulator-5554", "emulator-5556"),
        };
        prepare_emulators_for(
            &mut adb,
            Path::new("ca.crt"),
            &test_ca(),
            &temp_dir("adb-unlisted"),
            Some("emulator-5558"),
        );
        assert_eq!(adb.log, vec!["devices".to_owned()]);
    }

    fn args(list: &[&str]) -> impl Iterator<Item = String> {
        list.iter()
            .map(|a| (*a).to_owned())
            .collect::<Vec<_>>()
            .into_iter()
    }

    /// #1962: `--serial` takes one value, once.
    #[test]
    fn the_serial_argument_is_checked_before_the_server_starts() {
        assert_eq!(
            parse_args(args(&[
                "--serial",
                "127.0.0.1:5557",
                "--new-mail-every",
                "30"
            ])),
            Ok(Args {
                extra: vec!["--new-mail-every".to_owned(), "30".to_owned()],
                serial: Some("127.0.0.1:5557".to_owned()),
                no_build: false,
            })
        );
        assert_eq!(parse_args(args(&[])).map(|a| a.serial), Ok(None));
        for bad in [
            &["--serial"][..],
            &["--serial", ""],
            &["--serial", "--new-mail-every", "5"],
            &["--serial", "a", "--serial", "b"],
            &["--serial", "a", "--serial", "a"],
        ] {
            assert!(parse_args(args(bad)).is_err(), "{bad:?} was accepted");
        }
    }

    /// #2035: `--no-build` runs the built binary and never cargo; a missing binary is an error that names it.
    #[test]
    fn no_build_runs_the_binary_and_never_cargo() {
        let a = parse_args(args(&["--no-build", "--new-mail-every", "5"])).unwrap();
        assert!(a.no_build);
        assert_eq!(a.extra, ["--new-mail-every", "5"]);
        assert!(!parse_args(args(&[])).unwrap().no_build);
        assert!(parse_args(args(&["--no-build", "--no-build"])).is_err());
        assert!(parse_args(args(&["--no-build", "--bogus"])).is_err());
        // #3002: the body-fetch delay goes to the server as given.
        let a = parse_args(args(&["--fetch-body-delay-ms", "3000", "--no-build"])).unwrap();
        assert_eq!(a.extra, ["--fetch-body-delay-ms", "3000"]);
        assert!(parse_args(args(&["--fetch-body-delay-ms"])).is_err());

        let dir = std::env::temp_dir().join(format!("xtask-nobuild-{}", std::process::id()));
        let debug = dir.join("target").join("debug");
        let bin = debug.join(format!("dev-mail{}", std::env::consts::EXE_SUFFIX));
        let _ = std::fs::remove_dir_all(&dir);
        // Missing: the message names the path and the build command; nothing is launched.
        let e = launcher(true, &dir, None).unwrap_err();
        assert!(e.contains(&bin.display().to_string()), "{e}");
        assert!(
            e.contains("cargo build -p mailcrane-testkit --bin dev-mail"),
            "{e}"
        );
        std::fs::create_dir_all(&debug).unwrap();
        std::fs::write(&bin, b"x").unwrap();
        let l = launcher(true, &dir, None).unwrap();
        assert_eq!(
            l,
            Launcher {
                program: bin.clone().into_os_string(),
                prefix: vec![]
            }
        );
        // CARGO_TARGET_DIR wins over core/target.
        let other = dir.join("other");
        let e = launcher(true, &dir, Some(other.clone().into_os_string())).unwrap_err();
        assert!(e.contains(&other.display().to_string()), "{e}");
        // Without the option: cargo run, as before.
        let l = launcher(false, &dir, None).unwrap();
        assert_eq!(l.prefix[0], "run");
        assert_eq!(l.prefix.last(), Some(&"--"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// #1515: on a TCP emulator where root works and the store holds two
    /// other CAs of the same name, the CA goes in as `.2`: root, connect
    /// again, wait, push, chown and chmod, unroot, connect again, wait, and
    /// the port forwards last.
    #[test]
    fn root_installs_the_ca_as_the_next_free_number_then_forwards_ports() {
        let serial = "127.0.0.1:5557";
        let other = b"an older CA with the same subject".to_vec();
        let store = format!("{HASH}.0\n{HASH}.1\n");
        let mut adb = FakeAdb {
            log: Vec::new(),
            answer: emulator(serial, false, Some(&store), move |_| other.clone()),
        };
        prepare_emulators(
            &mut adb,
            Path::new("ca.crt"),
            &test_ca(),
            &temp_dir("adb-lock"),
        );
        let store = USER_CA_STORE;
        let mark = ca_mark(&test_ca());
        let mut want = vec![
            "!devices".to_owned(),
            "shell getprop ro.kernel.qemu".to_owned(),
        ];
        want.extend(
            [
                // Not installed since the emulator booted.
                &format!("shell getprop {CA_MARK}"),
                // As the shell user first: denied here.
                &format!("shell ls {store}"),
                // Again under the emulator's lock: no other run installed it meanwhile.
                &format!("shell getprop {CA_MARK}"),
                "root",
                &format!("!connect {serial}"),
                "wait-for-device",
                "shell id -u",
                &format!("shell ls {store}"),
                &format!("exec-out cat {store}/{HASH}.0"),
                &format!("exec-out cat {store}/{HASH}.1"),
                &format!("push {store}/{HASH}.2"),
                &format!("shell chown system:system {store}/{HASH}.2"),
                &format!("shell chmod 644 {store}/{HASH}.2"),
                &format!("shell restorecon {store}/{HASH}.2"),
                "unroot",
                &format!("!connect {serial}"),
                "wait-for-device",
                &format!("shell setprop {CA_MARK} {mark}"),
            ]
            .map(str::to_owned),
        );
        let mut want = lines(serial, &want.iter().map(String::as_str).collect::<Vec<_>>());
        want.extend(reverses(serial));
        assert_eq!(adb.log, want);
    }

    /// A file in the store already holds the CA (as PEM, as one installed
    /// by hand might): nothing is pushed, and the CA is never copied to
    /// Download. A local serial needs no `adb connect`.
    #[test]
    fn a_ca_already_in_the_store_is_not_pushed_again() {
        let serial = "emulator-5554";
        let store = format!("{HASH}.0 {HASH}.1 0123abcd.0");
        let mut adb = FakeAdb {
            log: Vec::new(),
            answer: emulator(serial, false, Some(&store), |name| {
                if name == format!("{HASH}.1") {
                    TEST_CA_PEM.as_bytes().to_vec()
                } else {
                    b"another CA".to_vec()
                }
            }),
        };
        prepare_emulators(
            &mut adb,
            Path::new("ca.crt"),
            &test_ca(),
            &temp_dir("adb-lock"),
        );
        assert!(
            !adb.log.iter().any(|l| l.contains(" push ")),
            "{:?}",
            adb.log
        );
        assert!(
            !adb.log.iter().any(|l| l.starts_with("connect")),
            "{:?}",
            adb.log
        );
        assert!(adb.log.contains(&format!("-s {serial} unroot")));
        assert_eq!(adb.log[adb.log.len() - PORTS.len()..], reverses(serial)[..]);
    }

    /// No user CA was ever installed: the store is made as Android makes
    /// it, and the CA goes in as `.0`.
    #[test]
    fn a_missing_store_is_made_first() {
        let serial = "emulator-5554";
        let mut adb = FakeAdb {
            log: Vec::new(),
            answer: emulator(serial, false, None, |_| Vec::new()),
        };
        prepare_emulators(
            &mut adb,
            Path::new("ca.crt"),
            &test_ca(),
            &temp_dir("adb-lock"),
        );
        let store = USER_CA_STORE;
        let want = lines(
            serial,
            &[
                &format!("shell mkdir -p {store}"),
                &format!("shell chown system:system {store}"),
                &format!("shell chmod 755 {store}"),
                &format!("push {store}/{HASH}.0"),
            ],
        );
        let at = adb.log.iter().position(|l| l == &want[0]).expect("mkdir");
        assert_eq!(adb.log[at..at + want.len()], want[..]);
    }

    /// A production image refuses `adb root`: only the old fallback runs,
    /// the copy to Download and the port forwards.
    #[test]
    fn root_refused_falls_back_to_the_settings_copy() {
        let serial = "127.0.0.1:5557";
        let mut emulator = emulator(serial, false, Some(""), |_| Vec::new());
        let mut adb = FakeAdb {
            log: Vec::new(),
            answer: |line: &str| {
                if line.ends_with(" root") {
                    // adb exits 0 here on some versions, 1 on others.
                    ok("adbd cannot run as root in production builds\n")
                } else {
                    emulator(line)
                }
            },
        };
        prepare_emulators(
            &mut adb,
            Path::new("ca.crt"),
            &test_ca(),
            &temp_dir("adb-lock"),
        );
        let mut want = lines(
            serial,
            &[
                "!devices",
                "shell getprop ro.kernel.qemu",
                &format!("shell getprop {CA_MARK}"),
                &format!("shell ls {USER_CA_STORE}"),
                &format!("shell getprop {CA_MARK}"),
                "root",
                &format!("push {DEVICE_CA}"),
            ],
        );
        want.extend(reverses(serial));
        assert_eq!(adb.log, want);
    }

    /// Root works but `/data` can't be written: adbd is put back, then the
    /// fallback copy runs, then the forwards.
    #[test]
    fn a_failed_push_falls_back_after_unroot() {
        let serial = "emulator-5554";
        let mut emulator = emulator(serial, false, Some(""), |_| Vec::new());
        let mut adb = FakeAdb {
            log: Vec::new(),
            answer: |line: &str| {
                if line.contains(&format!("push {USER_CA_STORE}")) {
                    failed("Read-only file system")
                } else {
                    emulator(line)
                }
            },
        };
        prepare_emulators(
            &mut adb,
            Path::new("ca.crt"),
            &test_ca(),
            &temp_dir("adb-lock"),
        );
        let tail = lines(
            serial,
            &[
                &format!("push {USER_CA_STORE}/{HASH}.0"),
                "unroot",
                "wait-for-device",
                &format!("push {DEVICE_CA}"),
            ],
        );
        let at = adb.log.iter().position(|l| l == &tail[0]).expect("push");
        assert_eq!(adb.log[at..at + tail.len()], tail[..]);
        assert_eq!(adb.log[at + tail.len()..], reverses(serial)[..]);
    }

    /// #575 with #1515: a device whose qemu properties aren't `1` gets no
    /// command at all beyond the two property reads: no root, no push, no
    /// reverse.
    #[test]
    fn a_phone_gets_nothing_beyond_the_property_reads() {
        let serial = "R5CT0000001";
        let mut adb = FakeAdb {
            log: Vec::new(),
            answer: |line: &str| {
                if line == "devices" {
                    ok(format!("List of devices attached\n{serial}\tdevice\n"))
                } else if line.contains("getprop") {
                    ok("0\n")
                } else {
                    ok("")
                }
            },
        };
        prepare_emulators(
            &mut adb,
            Path::new("ca.crt"),
            &test_ca(),
            &temp_dir("adb-lock"),
        );
        assert_eq!(
            adb.log,
            lines(
                serial,
                &[
                    "!devices",
                    "shell getprop ro.kernel.qemu",
                    "shell getprop ro.boot.qemu",
                ]
            )
        );
    }

    /// A TCP device that never reconnects after `adb root`: no store
    /// command is sent to whatever else answers, and the CA is copied for
    /// Settings instead.
    #[test]
    fn a_device_that_never_comes_back_is_not_guessed() {
        let serial = "127.0.0.1:5557";
        let mut emulator = emulator(serial, false, Some(""), |_| Vec::new());
        let mut adb = FakeAdb {
            log: Vec::new(),
            answer: |line: &str| {
                if line.starts_with("connect ") {
                    ok(format!("failed to connect to {serial}\n"))
                } else {
                    emulator(line)
                }
            },
        };
        prepare_emulators(
            &mut adb,
            Path::new("ca.crt"),
            &test_ca(),
            &temp_dir("adb-lock"),
        );
        let connects = adb.log.iter().filter(|l| l.starts_with("connect ")).count();
        // After root, then after the unroot that follows anyway.
        assert_eq!(connects, 2 * CONNECT_TRIES);
        let root = adb
            .log
            .iter()
            .position(|l| l == &format!("-s {serial} root"))
            .expect("root");
        assert!(
            !adb.log[root..].iter().any(|l| l.contains(USER_CA_STORE)),
            "{:?}",
            adb.log
        );
        assert!(adb.log.contains(&format!("-s {serial} unroot")));
        assert!(adb.log.contains(&format!("-s {serial} push {DEVICE_CA}")));
    }

    /// Where the shell user may read the store and the CA is there, adbd
    /// isn't restarted: that would drop every other adb session on the
    /// emulator.
    #[test]
    fn a_ca_found_without_root_needs_no_restart() {
        let serial = "emulator-5554";
        let mut adb = FakeAdb {
            log: Vec::new(),
            answer: emulator(serial, true, Some("4588cdb0.0\n"), |_| test_ca()),
        };
        prepare_emulators(
            &mut adb,
            Path::new("ca.crt"),
            &test_ca(),
            &temp_dir("adb-lock"),
        );
        let mut want = lines(
            serial,
            &[
                "!devices",
                "shell getprop ro.kernel.qemu",
                &format!("shell getprop {CA_MARK}"),
                &format!("shell ls {USER_CA_STORE}"),
                &format!("exec-out cat {USER_CA_STORE}/{HASH}.0"),
                &format!("shell setprop {CA_MARK} {}", ca_mark(&test_ca())),
            ],
        );
        want.extend(reverses(serial));
        assert_eq!(adb.log, want);
    }

    /// A warning the adb client prints on stderr isn't part of the file.
    #[test]
    fn adb_warnings_dont_hide_an_installed_ca() {
        let serial = "emulator-5554";
        let mut emulator = emulator(serial, false, Some("4588cdb0.0\n"), |_| test_ca());
        let mut adb = FakeAdb {
            log: Vec::new(),
            answer: |line: &str| {
                let mut reply = emulator(line);
                reply
                    .err
                    .extend_from_slice(b"adb: warning: client and server differ\n");
                reply
            },
        };
        prepare_emulators(
            &mut adb,
            Path::new("ca.crt"),
            &test_ca(),
            &temp_dir("adb-lock"),
        );
        assert!(
            !adb.log.iter().any(|l| l.contains(" push ")),
            "{:?}",
            adb.log
        );
        // #1515 review: the warning didn't make the emulator look like a
        // phone: its getprop value is read from stdout, so it still gets
        // its port forwards.
        assert_eq!(adb.log[adb.log.len() - PORTS.len()..], reverses(serial)[..]);
    }

    /// #1515 review: a second run on an emulator where the shell user can't
    /// read the store doesn't restart adbd again: the mark the first run set
    /// says the CA is there. Other adb sessions on it (QA's) keep running.
    #[test]
    fn a_second_run_after_an_install_doesnt_restart_adbd() {
        let serial = "127.0.0.1:5557";
        let mut adb = FakeAdb {
            log: Vec::new(),
            answer: emulator(serial, false, Some(""), |_| Vec::new()),
        };
        let state = temp_dir("adb-twice");
        prepare_emulators(&mut adb, Path::new("ca.crt"), &test_ca(), &state);
        let first = adb.log.len();
        prepare_emulators(&mut adb, Path::new("ca.crt"), &test_ca(), &state);
        let roots = |log: &[String]| log.iter().filter(|l| l.ends_with(" root")).count();
        assert_eq!(roots(&adb.log[..first]), 1, "{:?}", adb.log);
        assert_eq!(roots(&adb.log[first..]), 0, "{:?}", adb.log);
        assert!(
            !adb.log[first..]
                .iter()
                .any(|l| l.contains(" ls ") || l.contains("unroot")),
            "{:?}",
            adb.log
        );
        let _ = std::fs::remove_dir_all(&state);
    }

    /// #1515 review: `wait-for-device` can answer before adbd restarted;
    /// the install waits until `id -u` says root.
    #[test]
    fn the_install_waits_for_adbd_to_run_as_root() {
        let serial = "emulator-5554";
        let mut asked = 0;
        let mut emulator = emulator(serial, false, Some(""), |_| Vec::new());
        let mut adb = FakeAdb {
            log: Vec::new(),
            answer: |line: &str| {
                if line.ends_with("shell id -u") {
                    asked += 1;
                    if asked < 3 {
                        return ok("2000\n");
                    }
                }
                emulator(line)
            },
        };
        prepare_emulators(
            &mut adb,
            Path::new("ca.crt"),
            &test_ca(),
            &temp_dir("adb-wait"),
        );
        let ids = adb.log.iter().filter(|l| l.ends_with("id -u")).count();
        assert_eq!(ids, 3, "{:?}", adb.log);
        assert!(adb
            .log
            .contains(&format!("-s {serial} push {USER_CA_STORE}/{HASH}.0")));
    }

    /// If adbd never runs as root after `adb root`, nothing is written, it's
    /// put back, and no mark is set.
    #[test]
    fn adbd_that_never_runs_as_root_gets_nothing_written() {
        let serial = "emulator-5554";
        let mut emulator = emulator(serial, false, Some(""), |_| Vec::new());
        let mut adb = FakeAdb {
            log: Vec::new(),
            answer: |line: &str| {
                if line.ends_with("shell id -u") {
                    ok("2000\n")
                } else {
                    emulator(line)
                }
            },
        };
        prepare_emulators(
            &mut adb,
            Path::new("ca.crt"),
            &test_ca(),
            &temp_dir("adb-never"),
        );
        assert!(
            !adb.log
                .iter()
                .any(|l| l.contains(&format!("push {USER_CA_STORE}")) || l.contains("setprop")),
            "{:?}",
            adb.log
        );
        assert!(adb.log.contains(&format!("-s {serial} unroot")));
        assert!(adb.log.contains(&format!("-s {serial} push {DEVICE_CA}")));
    }

    /// #1515 review: a run that held a lock past [`STALE_LOCK`] and lost it
    /// to a waiter leaves the waiter's lock alone when it drops its own.
    #[test]
    fn a_lock_that_changed_hands_is_left_alone() {
        let dir = temp_dir("lock-hands");
        std::fs::create_dir_all(&dir).expect("dir");
        let lock = dir.join(LOCK_FILE);
        let taken = StateLock::take(&dir).expect("free");
        std::fs::write(&lock, "another run's token").expect("taken over");
        drop(taken);
        assert_eq!(std::fs::read(&lock).expect("kept"), b"another run's token");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A stale lock is broken: the next run takes it, and nothing is left.
    #[test]
    fn a_stale_lock_is_broken() {
        let dir = temp_dir("lock-stale");
        std::fs::create_dir_all(&dir).expect("dir");
        let lock = dir.join(LOCK_FILE);
        std::fs::write(&lock, "a stopped run's token").expect("lock");
        let old = SystemTime::now() - Duration::from_secs(3600);
        std::fs::File::options()
            .write(true)
            .open(&lock)
            .and_then(|f| f.set_modified(old))
            .expect("age");
        let taken = StateLock::take(&dir).expect("broken");
        assert_eq!(std::fs::read(&lock).expect("ours"), taken.token.as_bytes());
        drop(taken);
        assert!(!lock.exists());
        assert_eq!(std::fs::read_dir(&dir).expect("list").count(), 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The store is there but can't be listed: its names are unknown, so
    /// nothing is written in it (it could replace a CA) and no folder is
    /// made; the CA is copied for Settings instead.
    #[test]
    fn a_store_that_cant_be_listed_is_not_written() {
        let serial = "emulator-5554";
        let mut emulator = emulator(serial, false, Some("4588cdb0.0\n"), |_| Vec::new());
        let mut adb = FakeAdb {
            log: Vec::new(),
            answer: |line: &str| {
                if line.ends_with(&format!("shell ls {USER_CA_STORE}")) {
                    failed("ls: 4588cdb0.0: I/O error")
                } else {
                    emulator(line)
                }
            },
        };
        prepare_emulators(
            &mut adb,
            Path::new("ca.crt"),
            &test_ca(),
            &temp_dir("adb-lock"),
        );
        assert!(adb
            .log
            .contains(&format!("-s {serial} shell test -d {USER_CA_STORE}")));
        assert!(
            !adb.log
                .iter()
                .any(|l| l.contains("mkdir") || l.contains(&format!("push {USER_CA_STORE}"))),
            "{:?}",
            adb.log
        );
        assert!(adb.log.contains(&format!("-s {serial} unroot")));
        assert!(adb.log.contains(&format!("-s {serial} push {DEVICE_CA}")));
    }

    /// Breaking a stale lock never takes a fresh one: what was renamed
    /// away is linked back when it turns out to be fresh.
    #[test]
    fn a_fresh_lock_is_never_broken() {
        let dir = temp_dir("lock");
        std::fs::create_dir_all(&dir).expect("dir");
        let lock = dir.join(LOCK_FILE);
        std::fs::write(&lock, "").expect("lock");
        break_stale_lock(&lock, STALE_LOCK);
        assert!(lock.is_file());
        assert_eq!(std::fs::read_dir(&dir).expect("list").count(), 1);
        std::fs::remove_file(&lock).expect("unlock");
        let taken = StateLock::take(&dir).expect("free");
        assert!(lock.is_file());
        drop(taken);
        assert!(!lock.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_next_free_number_fills_the_lowest_gap() {
        let names = |list: &[&str]| list.iter().map(|n| (*n).to_owned()).collect::<Vec<_>>();
        let taken = numbers_taken(
            &names(&["150f76ff.1", "150f76ff.0", "0123abcd.4"]),
            "150f76ff",
        );
        assert_eq!(taken, [0, 1]);
        assert_eq!(next_free(&taken), 2);
        assert_eq!(
            next_free(&numbers_taken(&names(&["150f76ff.1"]), "150f76ff")),
            0
        );
        assert_eq!(next_free(&[]), 0);
        // Not ours: another prefix, or not a number.
        assert!(numbers_taken(&names(&["150f76ff.x", "150f76ff0.1"]), "150f76ff").is_empty());
    }

    /// #1515: the main checkout and a worktree get the same state folder,
    /// as git names one common directory for both.
    #[test]
    fn every_checkout_shares_one_state_folder() {
        // Absolute on every platform, as git's answer is.
        let main = std::env::temp_dir().join("mailcrane");
        let worktree = main.join(".worktrees").join("dev3");
        let git_dir = main.join(".git");
        let lf = format!("{}\n", git_dir.display());
        let crlf = format!("{}\r\n", git_dir.display());
        let from_main = shared_state_dir(&main, Some(lf.as_bytes()));
        assert_eq!(from_main, git_dir.join(SHARED_STATE_DIR));
        // Git on Windows may end with CRLF.
        assert_eq!(
            shared_state_dir(&worktree, Some(crlf.as_bytes())),
            from_main
        );
        // A git too old for --path-format answers relative to the checkout.
        assert_eq!(
            shared_state_dir(&main, Some(b".git\n")),
            main.join(".git").join(SHARED_STATE_DIR)
        );
        // Older than 2.31, git echoes the unknown flag first.
        assert_eq!(
            shared_state_dir(&main, Some(b"--path-format=absolute\n.git\n")),
            main.join(".git").join(SHARED_STATE_DIR)
        );
        // No git: the checkout's own folder, as before.
        assert_eq!(
            shared_state_dir(&worktree, None),
            worktree.join(OLD_STATE_DIR)
        );
        assert_eq!(
            shared_state_dir(&worktree, Some(b"\n")),
            worktree.join(OLD_STATE_DIR)
        );
    }

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "mailcrane-xtask-{name}-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn the_old_folder_is_copied_into_an_empty_shared_one() {
        let dir = temp_dir("migrate");
        let (old, new) = (dir.join("old"), dir.join("new"));
        std::fs::create_dir_all(&old).expect("old");
        for name in STATE_FILES {
            std::fs::write(old.join(name), name).expect("write");
        }
        assert!(migrate(&old, &new).expect("migrate"));
        for name in STATE_FILES {
            assert_eq!(
                std::fs::read(new.join(name)).expect("copied"),
                name.as_bytes()
            );
        }
        // Copied, not moved, and no temporary file left.
        assert!(old.join(CA_FILE).is_file());
        assert_eq!(
            std::fs::read_dir(&new).expect("list").count(),
            STATE_FILES.len()
        );
        // Once the shared folder has a CA, it's left alone.
        std::fs::write(old.join(CA_FILE), "a newer CA").expect("write");
        assert!(!migrate(&old, &new).expect("again"));
        assert_eq!(
            std::fs::read(new.join(CA_FILE)).expect("ca"),
            CA_FILE.as_bytes()
        );
        // Nothing to copy, or the same folder: nothing happens.
        assert!(!migrate(&dir.join("none"), &dir.join("other")).expect("none"));
        assert!(!dir.join("other").exists());
        assert!(!migrate(&new, &new).expect("same"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_state_files_are_the_servers() {
        let server = include_str!("../../crates/mailcrane-testkit/src/bin/dev-mail.rs");
        for (constant, name) in ["LEAF_KEY_FILE", "LEAF_FILE", "CA_FILE"]
            .iter()
            .zip(STATE_FILES)
        {
            let line = format!("const {constant}: &str = \"{name}\";");
            assert!(server.contains(&line), "{line}");
        }
        let lock = format!("const LOCK_FILE: &str = \"{LOCK_FILE}\";");
        assert!(server.contains(&lock), "{lock}");
    }

    #[test]
    fn every_device_is_listed_whatever_its_serial() {
        let listing = "* daemon started successfully\n\
                       List of devices attached\n\
                       emulator-5554\tdevice\n\
                       127.0.0.1:5557\tdevice\n\
                       emulator-5556\toffline\n\
                       R5CT0000000\tunauthorized\n\
                       R5CT0000001\tdevice\n\
                       \n";
        let (ready, not_ready) = devices(listing);
        assert_eq!(ready, ["emulator-5554", "127.0.0.1:5557", "R5CT0000001"]);
        assert_eq!(
            not_ready,
            [
                ("emulator-5556", "offline"),
                ("R5CT0000000", "unauthorized")
            ]
        );
        assert_eq!(devices("List of devices attached\n\n"), (vec![], vec![]));
        // adb on Windows ends lines with CRLF.
        let crlf = "List of devices attached\r\n127.0.0.1:5557\tdevice\r\n\r\n";
        assert_eq!(devices(crlf), (vec!["127.0.0.1:5557"], vec![]));
    }

    /// #575: a device is an emulator only if `ro.kernel.qemu` or
    /// `ro.boot.qemu` is 1. Either alone is enough; a remote emulator
    /// (`127.0.0.1:5557`) counts. Neither set, or a device that can't be
    /// asked, is a phone and never gets the CA, whatever its serial.
    #[test]
    fn only_devices_that_say_qemu_are_emulators() {
        let ready = [
            "emulator-5554",
            "127.0.0.1:5557",
            "R5CT0000001",
            "emulator-5560",
            "10.0.0.9:5555",
        ];
        let (emulators, others) = emulators_among(&ready, |serial, name| {
            match (serial, name) {
                // An older image: only ro.kernel.qemu.
                ("emulator-5554", "ro.kernel.qemu") => Some("1\n".into()),
                // A newer image: only ro.boot.qemu, with adb's CRLF.
                ("127.0.0.1:5557", "ro.boot.qemu") => Some("1\r\n".into()),
                // Named like an emulator, but adb couldn't ask it.
                ("emulator-5560", _) => None,
                // A phone, and everything else unset, answers empty or 0.
                ("10.0.0.9:5555", _) => Some("0\n".into()),
                _ => Some("\n".into()),
            }
        });
        assert_eq!(emulators, ["emulator-5554", "127.0.0.1:5557"]);
        assert_eq!(others, ["R5CT0000001", "emulator-5560", "10.0.0.9:5555"]);
    }

    /// Neither property set (both empty): a phone.
    #[test]
    fn both_properties_empty_is_a_phone() {
        let (emulators, others) = emulators_among(&["R5CT0000002"], |_, _| Some(String::new()));
        assert!(emulators.is_empty());
        assert_eq!(others, ["R5CT0000002"]);
    }

    #[test]
    fn the_fallback_commands_name_the_emulator_that_failed() {
        assert_eq!(
            reverse_commands("emulator-5556"),
            [
                "adb -s emulator-5556 reverse tcp:1993 tcp:1993",
                "adb -s emulator-5556 reverse tcp:1143 tcp:1143",
                "adb -s emulator-5556 reverse tcp:1465 tcp:1465",
                "adb -s emulator-5556 reverse tcp:1587 tcp:1587",
                "adb -s emulator-5556 reverse tcp:1443 tcp:1443",
            ]
        );
    }

    #[test]
    fn the_forwarded_ports_are_the_servers_ports() {
        let server = include_str!("../../crates/mailcrane-testkit/src/bin/dev-mail.rs");
        let imap = format!("IMAP_PORTS: (u16, u16) = ({}, {});", PORTS[0], PORTS[1]);
        let smtp = format!("SMTP_PORTS: (u16, u16) = ({}, {});", PORTS[2], PORTS[3]);
        let jmap = format!("JMAP_PORT: u16 = {};", PORTS[4]);
        assert!(server.contains(&imap), "{imap}");
        assert!(server.contains(&smtp), "{smtp}");
        assert!(server.contains(&jmap), "{jmap}");
    }

    #[test]
    fn the_settings_path_matches_the_docs() {
        let docs = include_str!("../../../docs/dev-mail.md");
        let path = SETTINGS_PATH
            .split(" (")
            .next()
            .unwrap_or_default()
            .replace(" > ", " → ");
        assert!(docs.contains(&path), "{path}");
    }
}
