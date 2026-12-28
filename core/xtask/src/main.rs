//! `cargo xtask`: the one place every check lives. CI runs `cargo xtask ci --strict`.
//!
//! Std only, no dependencies, and no panics: every failure is an `Err` or a
//! failed step, never an unwind.
#![forbid(unsafe_code)]

mod apk;
mod bundled_data;
mod devmail;
mod init_order;
mod ispdb;
mod licences;
mod prepush;
mod release;
mod strings;
mod subject_hash;
mod top_bar;

use std::env;
use std::ffi::OsStr;
use std::fmt::Display;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::sync::{mpsc, Mutex};
use std::thread;
use std::time::Duration;

type Error = String;

/// How one step ended.
enum Outcome {
    Passed,
    Failed(String),
    Skipped(String),
}

struct Step {
    name: &'static str,
    run: fn(&Ctx) -> Result<Outcome, Error>,
}

/// Steps in the order `ci` runs them. `bindings` is not part of `ci`.
const CI_STEPS: [Step; 7] = [
    Step {
        name: "design",
        run: design,
    },
    Step {
        name: "fmt",
        run: fmt,
    },
    Step {
        name: "lint",
        run: lint,
    },
    Step {
        name: "test",
        run: test,
    },
    Step {
        name: "deny",
        run: deny,
    },
    // Its own step (#1016): a RustSec advisory published today can fail it on
    // every branch at once (RUSTSEC-2026-0620, rule 127), so CI can run it as
    // a separate job outside the fast fail (the cancel-on-<job> jobs), once ci.yml gives it one (for
    // now it stays in the lint job). A plain `ci` still runs it.
    Step {
        name: "advisories",
        run: advisories,
    },
    Step {
        name: "android",
        run: android,
    },
];

/// The `android` step in four parts, for CI's parallel jobs (#604):
/// `--only android-lint,android-test,android-apk,android-release` checks what
/// `android` checks. A plain `ci` runs `android` instead, in one Gradle run.
/// CI runs `android-release` only in the merge queue, on main and when started by hand (#1542).
const ANDROID_PARTS: [Step; 4] = [
    Step {
        name: "android-lint",
        run: android_lint,
    },
    Step {
        name: "android-test",
        run: android_test,
    },
    Step {
        name: "android-apk",
        run: android_apk,
    },
    Step {
        name: "android-release",
        run: android_release,
    },
];

const BINDINGS: Step = Step {
    name: "bindings",
    run: bindings,
};

const USAGE: &str = "\
Usage: cargo xtask <command> [--strict] [--only <step>]... [--skip <step>]...

Commands:
  ci        every step below except bindings, then a summary table
  design    generated theme check, its unit tests, and the release scripts' tests
  fmt       cargo fmt --all --check
  lint      release guard (#289), translated strings keep their placeholders (#69),
            cargo clippy --workspace --all-targets -- -D warnings,
            and clippy on mailcrane-ffi with --features debug-fixtures and on
            mailcrane-core's fixture tests (#1666)
  test      cargo nextest run --workspace --no-fail-fast and the doctests (plain cargo test
            when cargo-nextest isn't installed), then the fixture loader tests (#289), with
            PROPTEST_RNG_SEED pinned unless it is set (#1311); NEXTEST_PROFILE picks the
            profile in core/.config/nextest.toml, local by default (#1541);
            MAILCRANE_TEST_PARTITION=m/n runs part m of n (#1617)
  deny      android/app/licences/bundled-data.toml covers the data compiled in from
            crates' data/ folders (#1655); cargo deny check bans licenses sources, then a
            check that android/app/licences/rust-licences.txt is current (needs
            cargo-about 0.9.3)
  advisories
            cargo deny check advisories: RustSec advisories against the locked
            dependencies, its own step so CI can run it outside the fast fail (#1016)
  android   ktlintCheck, lintDebug, verifyRoborazziDebug (the unit tests and screenshot
            tests), assembleDebug, assembleDebugAndroidTest (#1494) and checkFreeDependencies
            through Gradle; then assembleRelease and assembleDebug, and a check that
            each APK packages its own core (the debug one has the fixture loader)
  android-lint, android-test, android-apk, android-release
            the android step in four parts, for CI's parallel jobs (#604): ktlintCheck
            then lintDebug; verifyRoborazziDebug; assembleDebug, assembleDebugAndroidTest,
            checkFreeDependencies and the debug APK's core check; and the release build with
            both APKs' core checks (CI runs it only in the merge queue, on main and by hand, #1542). The first three
            also run resolve-only tasks (resolveUnitTestClasspath, loadKtlintReporters, the two lint models,
            resolveLintTool and resolveKtlintRuntime, #2720, #2784, #2790, #3089) so each job's Gradle home
            serves the others. Only with
            --only (or as a command); a plain ci runs android
  bindings  generate Kotlin and Swift bindings into core/target/bindings/
  fuzz <target> [--seconds N]
            run a fuzz target (default 60 s); needs nightly and cargo-fuzz.
            Not part of ci. Targets: mime_parse, imap_response, html_sanitize, address_list, sieve_response, pgp_key_parse, pgp_mime_parse,
            ics_parse, autocrypt_header, smime_cert_parse, smime_cms_parse, smime_pkcs12_parse,
            smime_mime_parse
  licences  regenerate android/app/licences/rust-licences.txt, the Rust crates' licences
            for the in-app list (#366), with cargo-about. Not part of ci.
  release-check <tag>
            check that a release tag (vMAJOR.MINOR.PATCH[-pre]) matches versionName and
            versionCode in android/app/build.gradle.kts (docs/releasing.md). Not part of ci.
  nightly-version [--date YYYYMMDD] [--apply]
            a nightly build's versionName (<next pre-release>-nightly.<date>) and versionCode
            (one below that release's), from the newest v* tag (#1072); --apply writes them
            into the working copy's build.gradle.kts. For nightly.yml. Not part of ci.
  dev-mail [--new-mail-every <seconds>] [--fetch-body-delay-ms <ms>] [--no-build]
            run a fake IMAP and SMTP server for the Android emulator, seeded with tests/fixtures;
            copy its CA certificate to running emulators and forward its ports with adb reverse,
            so the app reaches it at 127.0.0.1 (docs/dev-mail.md). --no-build runs the already built
            dev-mail binary (CARGO_TARGET_DIR or core/target, debug/) and never starts cargo, even if
            it is older than the sources; with it, a missing binary is an error (without it, it is built). Not part of ci.
  ispdb <checkout>
            import the ISPDB snapshot from a thunderbird/autoconfig checkout into
            mailcrane-core/data/ispdb/ and regenerate its index (ADR 0003). Not part of ci.

Flags (for ci):
  --strict       a skipped step counts as a failure
  --only <step>  run only this step (repeatable, or a comma-separated list)
  --skip <step>  leave this step out (repeatable, or a comma-separated list)
";

struct Ctx {
    /// The repository root.
    root: PathBuf,
    /// The Cargo workspace, `<root>/core`.
    core: PathBuf,
}

#[derive(Default)]
struct Options {
    strict: bool,
    only: Vec<String>,
    skip: Vec<String>,
}

fn main() -> ExitCode {
    match real_main() {
        Ok(code) => code,
        Err(message) => {
            say(format_args!("error: {message}"));
            ExitCode::from(2)
        }
    }
}

/// Prints a line to stdout, ignoring a closed pipe instead of panicking.
fn say(line: impl Display) {
    let _ = writeln!(io::stdout(), "{line}");
}

fn real_main() -> Result<ExitCode, Error> {
    let mut args = env::args().skip(1);
    let Some(command) = args.next() else {
        say(USAGE);
        return Ok(ExitCode::from(2));
    };
    if command == "help" || command == "--help" || command == "-h" {
        say(USAGE);
        return Ok(ExitCode::SUCCESS);
    }
    if command == "fuzz" {
        return fuzz(&context()?, args);
    }
    if command == "licences" {
        licences::write(&context()?)?;
        return Ok(ExitCode::SUCCESS);
    }
    if command == "release-check" {
        release::run(&context()?, args)?;
        return Ok(ExitCode::SUCCESS);
    }
    if command == "nightly-version" {
        release::run_nightly(&context()?, args)?;
        return Ok(ExitCode::SUCCESS);
    }
    if command == "dev-mail" {
        return devmail::run_server(&context()?, args);
    }
    if command == "ispdb" {
        ispdb::import(&context()?, args)?;
        return Ok(ExitCode::SUCCESS);
    }
    let options = parse_options(args)?;
    let ctx = context()?;

    let steps: Vec<&Step> = if command == "ci" {
        select_steps(&options)?
    } else if command == "bindings" {
        vec![&BINDINGS]
    } else if let Some(step) = CI_STEPS
        .iter()
        .chain(&ANDROID_PARTS)
        .find(|s| s.name == command)
    {
        vec![step]
    } else {
        return Err(format!(
            "unknown command `{command}` (see `cargo xtask help`)"
        ));
    };

    let mut results = Vec::new();
    for step in steps {
        say(format_args!("\n==> {}", step.name));
        let _ = take_first_error();
        let result = (step.run)(&ctx);
        // Taken after every step, so a cause never moves on to the next one.
        let cause = take_first_error();
        let outcome = match result {
            Ok(Outcome::Failed(why)) => Outcome::Failed(with_cause(why, cause)),
            Ok(outcome) => outcome,
            Err(message) => Outcome::Failed(message),
        };
        results.push((step.name, outcome));
    }
    Ok(summarise(&results, options.strict))
}

/// The steps `ci` runs with these options: every step of [`CI_STEPS`], or
/// with `--only` the named ones, which may also be [`ANDROID_PARTS`]; less
/// any `--skip`ped. In table order.
fn select_steps(options: &Options) -> Result<Vec<&'static Step>, Error> {
    let known = || CI_STEPS.iter().chain(&ANDROID_PARTS);
    for name in options.only.iter().chain(&options.skip) {
        if !known().any(|s| s.name == name) {
            return Err(format!("unknown step `{name}` (see `cargo xtask help`)"));
        }
    }
    let chosen: Vec<&'static Step> = if options.only.is_empty() {
        CI_STEPS.iter().collect()
    } else {
        known()
            .filter(|s| options.only.iter().any(|o| o == s.name))
            .collect()
    };
    Ok(chosen
        .into_iter()
        .filter(|s| !options.skip.iter().any(|o| o == s.name))
        .collect())
}

fn parse_options(args: impl Iterator<Item = String>) -> Result<Options, Error> {
    let mut options = Options::default();
    let mut args = args;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--strict" => options.strict = true,
            "--only" | "--skip" => {
                let value = args
                    .next()
                    .ok_or_else(|| format!("{arg} needs a step name"))?;
                // `--only fmt,lint,test` is the same as three `--only`s.
                let names = value
                    .split(',')
                    .map(str::trim)
                    .filter(|n| !n.is_empty())
                    .map(String::from);
                if arg == "--only" {
                    options.only.extend(names);
                } else {
                    options.skip.extend(names);
                }
            }
            other => {
                return Err(format!(
                    "unknown argument `{other}` (see `cargo xtask help`)"
                ))
            }
        }
    }
    Ok(options)
}

/// Finds the repo root from this crate's location, so it works from any directory.
fn context() -> Result<Ctx, Error> {
    let xtask_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let core = xtask_dir
        .parent()
        .ok_or("cannot find the core/ directory")?
        .to_path_buf();
    let root = core
        .parent()
        .ok_or("cannot find the repository root")?
        .to_path_buf();
    Ok(Ctx { root, core })
}

/// Prints the table and returns the exit code: 0 only if nothing failed
/// (and, with `--strict`, nothing was skipped).
fn summarise(results: &[(&'static str, Outcome)], strict: bool) -> ExitCode {
    say("\nSummary");
    let mut bad = false;
    for (name, outcome) in results {
        let (label, detail) = match outcome {
            Outcome::Passed => ("passed", String::new()),
            Outcome::Failed(why) => {
                bad = true;
                ("FAILED", format!(": {why}"))
            }
            Outcome::Skipped(why) => {
                if strict {
                    bad = true;
                    ("FAILED", format!(": skipped in --strict mode ({why})"))
                } else {
                    ("skipped", format!(": {why}"))
                }
            }
        };
        say(format_args!("  {name:<10} {label}{detail}"));
    }
    let annotate = std::env::var_os("GITHUB_ACTIONS").is_some_and(|v| v == "true");
    for line in failure_lines(results, strict, annotate) {
        say(line);
    }
    if bad {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}

/// What a failed run prints after the table (#1206): with `annotate` (on
/// GitHub Actions), one `::error` annotation per failed check, which the run
/// page shows at the top; then always one `XTASK FAILED: a, b` line naming the
/// failed checks, which retro.ps1 reads instead of guessing from the table.
/// Nothing when every check passed.
fn failure_lines(results: &[(&'static str, Outcome)], strict: bool, annotate: bool) -> Vec<String> {
    let failed: Vec<(&str, String)> = results
        .iter()
        .filter_map(|(name, outcome)| match outcome {
            Outcome::Passed => None,
            Outcome::Failed(why) => Some((*name, why.clone())),
            Outcome::Skipped(why) if strict => {
                Some((*name, format!("skipped in --strict mode ({why})")))
            }
            Outcome::Skipped(_) => None,
        })
        .collect();
    if failed.is_empty() {
        return Vec::new();
    }
    let mut lines = Vec::new();
    if annotate {
        for (name, why) in &failed {
            // Workflow-command escaping: `%`, CR and LF everywhere; `:` and `,`
            // too inside a property such as `title`.
            let title = escape_annotation(&format!("xtask ci: {name}"), true);
            let message = escape_annotation(why, false);
            lines.push(format!("::error title={title}::{message}"));
        }
    }
    let names: Vec<&str> = failed.iter().map(|(name, _)| *name).collect();
    lines.push(format!("XTASK FAILED: {}", names.join(", ")));
    lines
}

/// Escapes text for a GitHub Actions workflow command.
fn escape_annotation(text: &str, property: bool) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '%' => out.push_str("%25"),
            '\r' => out.push_str("%0D"),
            '\n' => out.push_str("%0A"),
            ':' if property => out.push_str("%3A"),
            ',' if property => out.push_str("%2C"),
            c => out.push(c),
        }
    }
    out
}

// ---------------------------------------------------------------- helpers

/// The first error line the last command printed (#1206), set by [`run_env`] on
/// GitHub Actions, where its output is read as it is passed on.
static FIRST_ERROR: Mutex<Option<String>> = Mutex::new(None);

/// Keeps the first one a step sees: a step that runs several commands names the first cause.
fn set_first_error(line: Option<String>) {
    if let Ok(mut slot) = FIRST_ERROR.lock() {
        if slot.is_none() {
            *slot = line;
        }
    }
}

fn take_first_error() -> Option<String> {
    FIRST_ERROR.lock().ok().and_then(|mut slot| slot.take())
}

/// `why` with the first error line of the failed command after it, so the
/// annotation and ci-ok's summary say what went wrong and not only which
/// check. Only a generic "`...` failed": a message that names its own cause
/// stays as it is.
fn with_cause(why: String, cause: Option<String>) -> String {
    match cause {
        Some(line) if why.ends_with(" failed") => format!("{why}: {line}"),
        _ => why,
    }
}

/// `line` without ANSI colour codes.
fn strip_ansi(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        if c != '\u{1b}' {
            out.push(c);
        } else if chars.next() == Some('[') {
            // A CSI sequence ends at its first byte in `@`..=`~`.
            for c in chars.by_ref() {
                if ('@'..='~').contains(&c) {
                    break;
                }
            }
        }
    }
    out
}

/// The line, when it reads as an error from cargo, rustc, clippy, rustfmt,
/// nextest, Kotlin or Gradle (at most 200 characters); else `None`.
fn first_error_line(line: &str) -> Option<String> {
    let line = strip_ansi(line);
    let line = line.trim();
    let is_error = line.starts_with("error:")
        || line.starts_with("error[")
        || line.starts_with("FAIL [")
        || line.starts_with("Diff in ")
        || line.starts_with("e: ")
        || line.contains("panicked at")
        || line.ends_with(" FAILED");
    is_error.then(|| line.chars().take(200).collect())
}

/// Copies `reader` to `sink` as it comes (nothing is held back or changed),
/// and returns the first line [`first_error_line`] accepts.
fn forward(mut reader: impl Read, mut sink: impl Write) -> Option<String> {
    let mut first = None;
    let mut pending = Vec::new();
    let mut buf = [0u8; 8192];
    loop {
        let n = match reader.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => n,
        };
        let _ = sink.write_all(&buf[..n]);
        let _ = sink.flush();
        if first.is_some() {
            continue;
        }
        pending.extend_from_slice(&buf[..n]);
        // A line that never ends (a progress bar) is not kept for ever.
        if pending.len() > 65_536 {
            pending.clear();
        }
        while let Some(end) = pending.iter().position(|&b| b == b'\n' || b == b'\r') {
            let line: Vec<u8> = pending.drain(..=end).collect();
            first = first.or_else(|| first_error_line(&String::from_utf8_lossy(&line)));
        }
    }
    first.or_else(|| first_error_line(&String::from_utf8_lossy(&pending)))
}

/// Runs a command in `dir`, inheriting stdio. Failure to start is an `Err`.
fn run<S: AsRef<OsStr>>(dir: &Path, program: &str, args: &[S]) -> Result<bool, Error> {
    run_env(dir, program, args, &[])
}

/// [`run`], with `env` added to the environment.
fn run_env<S: AsRef<OsStr>>(
    dir: &Path,
    program: &str,
    args: &[S],
    env: &[(&str, &str)],
) -> Result<bool, Error> {
    let mut command = Command::new(program);
    command
        .args(args)
        .envs(env.iter().copied())
        .current_dir(dir);
    // On GitHub Actions the output is passed on as it comes and read for the
    // first error line (#1206); elsewhere it stays the terminal's own.
    if !env::var_os("GITHUB_ACTIONS").is_some_and(|v| v == "true") {
        let status = command
            .status()
            .map_err(|e| format!("could not start `{program}`: {e}"))?;
        return Ok(status.success());
    }
    let mut child = command
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("could not start `{program}`: {e}"))?;
    let (out_tx, out_rx) = mpsc::channel();
    let (err_tx, err_rx) = mpsc::channel();
    if let Some(r) = child.stdout.take() {
        thread::spawn(move || {
            let _ = out_tx.send(forward(r, io::stdout()));
        });
    }
    if let Some(r) = child.stderr.take() {
        thread::spawn(move || {
            let _ = err_tx.send(forward(r, io::stderr()));
        });
    }
    let status = child
        .wait()
        .map_err(|e| format!("could not wait for `{program}`: {e}"))?;
    // A daemon the command started may keep a pipe open for ever: wait a few
    // seconds for the rest of the output, not until the job times out.
    let wait = Duration::from_secs(5);
    // stderr first: rustc and cargo put their errors there.
    let err = err_rx.recv_timeout(wait).ok().flatten();
    let out = out_rx.recv_timeout(wait).ok().flatten();
    set_first_error(err.or(out).filter(|_| !status.success()));
    Ok(status.success())
}

fn outcome(ok: bool, what: &str) -> Outcome {
    if ok {
        Outcome::Passed
    } else {
        Outcome::Failed(format!("`{what}` failed"))
    }
}

/// Whether `program --version` runs.
fn has_tool(program: &str, version_arg: &str) -> bool {
    Command::new(program)
        .arg(version_arg)
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

fn cargo() -> String {
    env::var("CARGO").unwrap_or_else(|_| "cargo".to_string())
}

// ------------------------------------------------------------------ steps

fn design(ctx: &Ctx) -> Result<Outcome, Error> {
    // On Windows `python3` is often missing; the `py -3` launcher is the
    // reliable way to start Python 3 there.
    let (python, prefix): (&str, &[&str]) = if cfg!(windows) {
        ("py", &["-3"])
    } else {
        ("python3", &[])
    };
    if !has_tool(python, "--version") {
        return Ok(Outcome::Skipped(format!("{python} is not installed")));
    }
    let check: Vec<&str> = [prefix, &["design/gen_theme.py", "--check"]].concat();
    if !run(&ctx.root, python, &check)? {
        return Ok(Outcome::Failed(
            "`design/gen_theme.py --check` failed".into(),
        ));
    }
    let tests: Vec<&str> = [prefix, &["-m", "unittest", "design/test_gen_theme.py"]].concat();
    if !run(&ctx.root, python, &tests)? {
        return Ok(Outcome::Failed(
            "`python -m unittest design/test_gen_theme.py` failed".into(),
        ));
    }
    // The release tooling's and CI scripts' tests run here too: this is CI's Python step. They
    // are found by glob, so a new test file can't be left out (#2289).
    let found = python_test_files(&ctx.root);
    // A moved or unreadable folder must not hide its tests: each one needs at least one file.
    for prefix_dir in ["scripts/test_", "scripts/ci/test_"] {
        if !found.iter().any(|f| f.starts_with(prefix_dir)) {
            return Ok(Outcome::Failed(format!(
                "no {prefix_dir}*.py found, so those scripts are not tested"
            )));
        }
    }
    println!("python tests ({}): {}", found.len(), found.join(" "));
    // File paths: unittest imports them as namespace-package modules, so neither folder may get
    // an `__init__.py`, and a test file name must be a valid module name.
    let mut args: Vec<&str> = [prefix, &["-m", "unittest"]].concat();
    args.extend(found.iter().map(String::as_str));
    let ok = run(&ctx.root, python, &args)?;
    Ok(outcome(
        ok,
        "python -m unittest scripts/test_*.py scripts/ci/test_*.py",
    ))
}

/// The Python test files of the two script folders, as `/`-separated paths below `root`,
/// sorted. Only these two depths count; a symlink or a directory called `test_x.py` doesn't.
fn python_test_files(root: &Path) -> Vec<String> {
    let mut found = Vec::new();
    for dir in ["scripts", "scripts/ci"] {
        let Ok(entries) = std::fs::read_dir(root.join(dir)) else {
            continue;
        };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let is_file = entry.file_type().map(|t| t.is_file()).unwrap_or(false);
            if is_file && name.starts_with("test_") && name.ends_with(".py") {
                found.push(format!("{dir}/{name}"));
            }
        }
    }
    found.sort();
    found
}

fn fmt(ctx: &Ctx) -> Result<Outcome, Error> {
    let ok = run(&ctx.core, &cargo(), &["fmt", "--all", "--check"])?;
    Ok(outcome(ok, "cargo fmt --all --check"))
}

fn lint(ctx: &Ctx) -> Result<Outcome, Error> {
    if let Err(problem) = release_guard(ctx) {
        return Ok(Outcome::Failed(format!("release guard: {problem}")));
    }
    // The pre-push ktlint is the Gradle plugin's version (#564).
    let read = |path: &str| std::fs::read_to_string(ctx.root.join(path)).unwrap_or_default();
    match prepush::check_pins(
        &read("android/app/build.gradle.kts"),
        &read("scripts/fleet/prepush.sh"),
        &read("scripts/fleet/prepush.ps1"),
    ) {
        Ok(version) => say(format_args!(
            "ktlint: Gradle and the pre-push scripts pin {version}"
        )),
        Err(problem) => return Ok(Outcome::Failed(format!("ktlint pins: {problem}"))),
    }
    // Translations from Weblate keep the English placeholders (#69).
    match strings::check_dir(&ctx.root.join("android/app/src/main/res")) {
        Ok(n) => say(format_args!(
            "strings: {n} translation(s) keep their placeholders"
        )),
        Err(problem) => return Ok(Outcome::Failed(format!("strings: {problem}"))),
    }
    // Kotlin properties are declared above `init` (rule 122, #970).
    match init_order::check_dir(&ctx.root.join("android/app/src")) {
        Ok(n) => say(format_args!(
            "init order: {n} Kotlin file(s) checked, no property below an `init`"
        )),
        Err(problem) => return Ok(Outcome::Failed(format!("init order: {problem}"))),
    }
    // Every top bar is MailcraneTopBar, which grows with the font (#1084).
    match top_bar::check_dir(&ctx.root.join("android/app/src/main")) {
        Ok(n) => say(format_args!(
            "top bars: {n} Kotlin file(s) checked, no direct TopAppBar("
        )),
        Err(problem) => return Ok(Outcome::Failed(format!("top bars: {problem}"))),
    }
    let args = [
        "clippy",
        "--workspace",
        "--all-targets",
        "--",
        "-D",
        "warnings",
    ];
    if !run(&ctx.core, &cargo(), &args)? {
        return Ok(Outcome::Failed("`cargo clippy` failed".into()));
    }
    // The debug-only fixture loader (#289) is behind a feature the workspace
    // run leaves off; lint it too.
    let fixtures = [
        "clippy",
        "-p",
        "mailcrane-ffi",
        "--all-targets",
        "--features",
        DEBUG_FIXTURES,
        "--",
        "-D",
        "warnings",
    ];
    if !run(&ctx.core, &cargo(), &fixtures)? {
        return Ok(Outcome::Failed(
            "`cargo clippy -p mailcrane-ffi --features debug-fixtures` failed".into(),
        ));
    }
    // And mailcrane-core's fixture integration tests (#1666), which neither run builds.
    let mut core = vec!["clippy", "-p", "mailcrane-core", "--features", "fixtures"];
    for test in FIXTURE_INTEGRATION_TESTS {
        core.extend(["--test", test]);
    }
    core.extend(["--", "-D", "warnings"]);
    Ok(outcome(
        run(&ctx.core, &cargo(), &core)?,
        "cargo clippy -p mailcrane-core --features fixtures --test fixtures_pgp",
    ))
}

/// The variable proptest reads its seed from.
const PROPTEST_SEED_VAR: &str = "PROPTEST_RNG_SEED";

/// The seed the test step gives proptest when [`PROPTEST_SEED_VAR`] isn't set
/// (#1311). With a random seed, any pull request or merge-queue run could
/// meet a case some property test doesn't handle yet and turn red for a
/// change it has nothing to do with (#1230, #1309). The nightly run sets a
/// new seed each night and files what it finds.
const PROPTEST_SEED: &str = "1311";

/// The seed to set for the test step: [`PROPTEST_SEED`], unless the caller
/// set one. A value that isn't a `u64` counts as unset, the empty one
/// included: proptest only warns about it and takes a random seed (#1329
/// review).
fn pinned_seed(current: Option<&OsStr>) -> Option<&'static str> {
    match current.and_then(OsStr::to_str).map(str::parse::<u64>) {
        Some(Ok(_)) => None,
        _ => Some(PROPTEST_SEED),
    }
}

/// nextest's own variable for the profile in `core/.config/nextest.toml` (#1541). CI sets it
/// to `ci`; the test step sets [`NEXTEST_LOCAL_PROFILE`] when it's unset.
const NEXTEST_PROFILE_VAR: &str = "NEXTEST_PROFILE";

/// The profile a local run gets: four test processes at a time, so it stays within the fleet
/// machine's memory gate.
const NEXTEST_LOCAL_PROFILE: &str = "local";

/// The profiles CI runs (`ci` in ci.yml and release.yml, `nightly` in nightly.yml's proptest
/// job): a runner has nothing else to run, so they use every CPU.
const NEXTEST_CI_PROFILES: [&str; 2] = ["ci", "nightly"];

/// The cargo arguments that run tests: `nextest run` when cargo-nextest is installed (a
/// process per test, binaries side by side, #1541), else `test` (one binary at a time).
fn test_args<'a>(nextest: bool, rest: &[&'a str]) -> Vec<&'a str> {
    let runner: &[&'a str] = if nextest {
        &["nextest", "run"]
    } else {
        &["test"]
    };
    runner.iter().chain(rest).copied().collect()
}

/// How the test step runs the tests (#1541).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TestRunner<'a> {
    /// cargo-nextest with this profile; `set` when the step sets [`NEXTEST_PROFILE_VAR`]
    /// itself because it was unset.
    Nextest { profile: &'a str, set: bool },
    /// Plain `cargo test`: nextest isn't installed and no profile was asked for.
    CargoTest,
}

/// The runner from whether cargo-nextest is installed and the [`NEXTEST_PROFILE_VAR`] value.
/// A profile set without nextest is an error: CI sets it, and falling back there would drop
/// the ci profile's hang guard without anyone noticing.
fn test_runner(nextest: bool, profile: Option<&str>) -> Result<TestRunner<'_>, String> {
    let profile = profile.map(str::trim).filter(|p| !p.is_empty());
    match (nextest, profile) {
        (true, Some(profile)) => Ok(TestRunner::Nextest {
            profile,
            set: false,
        }),
        (true, None) => Ok(TestRunner::Nextest {
            profile: NEXTEST_LOCAL_PROFILE,
            set: true,
        }),
        (false, Some(asked)) => Err(format!(
            "{NEXTEST_PROFILE_VAR}={asked} is set but cargo-nextest isn't installed"
        )),
        (false, None) => Ok(TestRunner::CargoTest),
    }
}

/// Runs one part of the tests (#1617), so CI's windows job can spread them over parallel
/// runners: `m/n` runs nextest's `--partition hash:m/n` of the workspace tests and of each
/// fixture lib run (#2543), and the doctests only in the last part, so every test runs in
/// exactly one part. The last, because the slowest test (colour_flags_hold_their_invariants,
/// 394 to 444 s on Windows with 96 cases before #3178 cut CI to 32) hashes to part 1 of 2. The fixture runs are split too: all of
/// them in the last part took 15 minutes there. Unset or empty runs every test.
const TEST_PARTITION_VAR: &str = "MAILCRANE_TEST_PARTITION";

/// Part `part` of `of` (both from 1), from [`TEST_PARTITION_VAR`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Partition {
    part: u32,
    of: u32,
}

/// Whether this run also runs the doctests: every run but a partitioned one's earlier
/// parts, so they run exactly once, in the last part (#1617). The fixture lib runs are
/// partitioned instead (#2543).
fn runs_extras(partition: Option<Partition>) -> bool {
    partition.is_none_or(|p| p.part == p.of)
}

/// The partition [`TEST_PARTITION_VAR`] asks for, or `None` for every test. Anything but
/// `m/n` with 1 <= m <= n is an error, and so is a partition without nextest: plain cargo
/// test can't split, and running every test in each part would hide nothing but waste the
/// split.
fn test_partition(value: Option<&str>, nextest: bool) -> Result<Option<Partition>, String> {
    let Some(value) = value.map(str::trim).filter(|v| !v.is_empty()) else {
        return Ok(None);
    };
    let parsed = value
        .split_once('/')
        .and_then(|(m, n)| Some((m.trim().parse::<u32>().ok()?, n.trim().parse::<u32>().ok()?)))
        .filter(|&(m, n)| m >= 1 && m <= n);
    let Some((part, of)) = parsed else {
        return Err(format!(
            "{TEST_PARTITION_VAR}={value} isn't m/n with 1 <= m <= n"
        ));
    };
    if !nextest {
        return Err(format!(
            "{TEST_PARTITION_VAR}={value} is set but cargo-nextest isn't installed"
        ));
    }
    Ok(Some(Partition { part, of }))
}

/// The doctests' cargo arguments: nextest doesn't run doctests, so they run through
/// `cargo test --doc`. Outside CI's profiles they get the same four threads as the
/// nextest processes of `default` and `local` (`core/.config/nextest.toml`).
fn doc_test_args(profile: &str) -> Vec<&'static str> {
    let mut args = vec!["test", "--doc", "--workspace", "--no-fail-fast"];
    if !NEXTEST_CI_PROFILES.contains(&profile) {
        args.extend(["--", "--test-threads=4"]);
    }
    args
}

/// The step's failure message from each cargo command and whether it passed, or `None`
/// when all passed: every failed command is named, not only the first.
fn failed_commands(results: &[(&[&str], bool)]) -> Option<String> {
    let failed: Vec<String> = results
        .iter()
        .filter(|(_, ok)| !ok)
        .map(|(args, _)| format!("`cargo {}`", args.join(" ")))
        .collect();
    (!failed.is_empty()).then(|| format!("{} failed", failed.join(" and ")))
}

fn test(ctx: &Ctx) -> Result<Outcome, Error> {
    let current = env::var_os(PROPTEST_SEED_VAR);
    let seed = pinned_seed(current.as_deref());
    let mut env: Vec<(&str, &str)> = seed.map(|s| (PROPTEST_SEED_VAR, s)).into_iter().collect();
    match seed {
        Some(s) if current.as_ref().is_some_and(|v| !v.is_empty()) => {
            say(format_args!(
                "{PROPTEST_SEED_VAR} isn't a u64 seed; proptest seed {s}, pinned (#1311)"
            ));
        }
        Some(s) => say(format_args!(
            "proptest seed {s}, pinned (#1311); set {PROPTEST_SEED_VAR} for another"
        )),
        None => say(format_args!("proptest seed from {PROPTEST_SEED_VAR}")),
    }
    let profile = env::var(NEXTEST_PROFILE_VAR).ok();
    let runner = match test_runner(
        has_tool_args(&cargo(), &["nextest", "--version"]),
        profile.as_deref(),
    ) {
        Ok(runner) => runner,
        Err(why) => return Ok(Outcome::Failed(why)),
    };
    let nextest = matches!(runner, TestRunner::Nextest { .. });
    match runner {
        TestRunner::Nextest { profile, set } => {
            if set {
                env.push((NEXTEST_PROFILE_VAR, profile));
            }
            say(format_args!("cargo-nextest, profile {profile} (#1541)"));
        }
        TestRunner::CargoTest => say(
            "cargo-nextest isn't installed, so cargo test runs the test binaries one at a time; \
             `cargo install cargo-nextest --locked` runs them side by side (#1541)",
        ),
    }
    let partition = match test_partition(env::var(TEST_PARTITION_VAR).ok().as_deref(), nextest) {
        Ok(partition) => partition,
        Err(why) => return Ok(Outcome::Failed(why)),
    };
    let hash = partition.map(|p| format!("hash:{}/{}", p.part, p.of));
    let extras = runs_extras(partition);
    if let Some(p) = partition {
        say(format_args!(
            "{TEST_PARTITION_VAR}: part {} of {} of the workspace tests{} (#1617)",
            p.part,
            p.of,
            if extras {
                ", the same part of each fixture lib run, then the doctests (#2543)"
            } else {
                ", the same part of each fixture lib run; the doctests run in the last part"
            }
        ));
    }
    let run = |dir: &Path, program: &str, args: &[&str]| run_env(dir, program, args, &env);
    // Every failing test binary, not only the first: the nightly run files
    // them all (#1311).
    let mut rest = vec!["--workspace", "--no-fail-fast"];
    if let Some(hash) = &hash {
        rest.extend(["--partition", hash.as_str()]);
    }
    let workspace = test_args(nextest, &rest);
    // nextest doesn't run doctests; without it, cargo test above already did.
    let doc = match runner {
        TestRunner::Nextest { profile, .. } if extras => Some(doc_test_args(profile)),
        TestRunner::Nextest { .. } | TestRunner::CargoTest => None,
    };
    let fixtures = fixture_test_args(nextest, hash.as_deref());
    // Each command runs even when one before it failed, as the doctests did
    // when one cargo test ran them all, and the step names every one that
    // failed, so one run shows every broken test.
    let mut results: Vec<(&[&str], bool)> = Vec::new();
    for args in std::iter::once(&workspace)
        .chain(doc.as_ref())
        .chain(&fixtures)
    {
        results.push((args.as_slice(), run(&ctx.core, &cargo(), args)?));
    }
    Ok(failed_commands(&results).map_or(Outcome::Passed, Outcome::Failed))
}

/// The tests that need a fixtures feature (#289, #1724), in the core and through the
/// FFI: all of each crate's lib tests with the feature on, with no name filter, so a
/// gated test whose path lacks `fixtures` is not skipped. The workspace run has the
/// feature off, so it never ran them. With a partition (`hash:m/n`, nextest only) each part
/// runs its share of them (#2543).
fn fixture_test_args(nextest: bool, hash: Option<&str>) -> [Vec<&str>; 2] {
    [
        ("mailcrane-core", "fixtures", FIXTURE_INTEGRATION_TESTS),
        ("mailcrane-ffi", DEBUG_FIXTURES, &[][..]),
    ]
    .map(|(krate, feature, tests)| {
        let mut rest = vec!["-p", krate, "--features", feature, "--lib"];
        for test in tests {
            rest.extend(["--test", test]);
        }
        rest.push("--no-fail-fast");
        if let Some(hash) = hash {
            rest.extend(["--partition", hash]);
        }
        test_args(nextest, &rest)
    })
}

/// mailcrane-core's integration tests that need the `fixtures` feature: they use the
/// testkit's key wrap, which a lib test can't (#1666). The workspace run leaves the feature
/// off, so the fixture run and the fixture clippy name them.
const FIXTURE_INTEGRATION_TESTS: &[&str] = &["fixtures_pgp"];

// ---------------------------------------------------------- release guard

/// The feature behind "Load test mail" (#289). Debug Android builds only.
const DEBUG_FIXTURES: &str = "debug-fixtures";

/// The one line in `android/app/build.gradle.kts` that may turn on
/// [`DEBUG_FIXTURES`]: only when the build is not a release build.
const GRADLE_FEATURE_LINE: &str = r#"val rustFeatures = if (rustRelease) emptyList() else listOf("--features", "debug-fixtures")"#;

/// The Gradle check that refuses to package a release APK with a core built
/// for debug (and so with the loader in it).
const GRADLE_GUARD: &str = "checkNoDebugCoreInRelease";

/// Checks that no release build can contain the fixture loader (#289):
/// it is never a default feature, no crate turns it on, the Android build
/// enables it only for debug and refuses to mix a debug core into a release
/// APK, and only the debug source set calls it.
fn release_guard(ctx: &Ctx) -> Result<(), String> {
    let read = |p: &Path| {
        std::fs::read_to_string(p).map_err(|e| format!("can't read {}: {e}", p.display()))
    };
    let crates = ctx.core.join("crates");
    let mut manifests = Vec::new();
    let entries = std::fs::read_dir(&crates).map_err(|e| format!("can't list crates: {e}"))?;
    for entry in entries.flatten() {
        let manifest = entry.path().join("Cargo.toml");
        if manifest.is_file() {
            let name = entry.file_name().to_string_lossy().into_owned();
            manifests.push((name, read(&manifest)?));
        }
    }
    let app = ctx.root.join("android/app");
    let gradle = read(&app.join("build.gradle.kts"))?;
    let mut release_sources = Vec::new();
    for set in ["main", "release"] {
        collect_kotlin(&app.join("src").join(set), &mut release_sources)?;
    }
    check_release_guard(&manifests, &gradle, &release_sources)
}

/// Every `.kt` file under `dir`, as (path, contents). A missing `dir` is
/// fine (there may be no `release` source set).
fn collect_kotlin(dir: &Path, out: &mut Vec<(String, String)>) -> Result<(), String> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Ok(());
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_kotlin(&path, out)?;
        } else if path.extension().is_some_and(|e| e == "kt") {
            let text = std::fs::read_to_string(&path)
                .map_err(|e| format!("can't read {}: {e}", path.display()))?;
            out.push((path.display().to_string(), text));
        }
    }
    Ok(())
}

/// The checks of [`release_guard`] on file contents, so they can be tested.
fn check_release_guard(
    manifests: &[(String, String)],
    gradle: &str,
    release_sources: &[(String, String)],
) -> Result<(), String> {
    for (name, text) in manifests {
        for line in text.lines() {
            let line = line.trim();
            if line.starts_with('#') {
                continue;
            }
            if line.starts_with("default") && line.contains('=') && line.contains("fixtures") {
                return Err(format!("{name}: a `fixtures` feature is in `default`"));
            }
            let defines_it = name == "mailcrane-ffi"
                && line == r#"debug-fixtures = ["mailcrane-core/fixtures"]"#;
            let enables = line.contains(DEBUG_FIXTURES) || line.contains("mailcrane-core/fixtures");
            if enables && !defines_it {
                return Err(format!("{name}: `{line}` turns on the fixture loader"));
            }
            if line.starts_with("mailcrane-core") && line.contains("fixtures") {
                return Err(format!("{name}: depends on mailcrane-core with `fixtures`"));
            }
        }
    }
    let mentions = gradle.matches(DEBUG_FIXTURES).count();
    if !gradle.lines().any(|l| l.trim() == GRADLE_FEATURE_LINE) || mentions != 1 {
        return Err(format!(
            "android/app/build.gradle.kts must turn on `{DEBUG_FIXTURES}` only through              `{GRADLE_FEATURE_LINE}`"
        ));
    }
    if !gradle.contains(GRADLE_GUARD) {
        return Err(format!(
            "android/app/build.gradle.kts lost its `{GRADLE_GUARD}` check"
        ));
    }
    for (path, text) in release_sources {
        if text.contains("loadTestMail")
            || text.contains("loadTestPgpKeys")
            || text.contains("FixtureFile")
        {
            return Err(format!(
                "{path} uses the fixture loader; only the debug source set may"
            ));
        }
    }
    Ok(())
}

/// `deny`'s check: bans, licences and sources, never advisories (#1016).
const DENY_ARGS: [&str; 5] = ["deny", "check", "bans", "licenses", "sources"];
/// `advisories`'s check.
const ADVISORIES_ARGS: [&str; 3] = ["deny", "check", "advisories"];

/// Why `cargo deny` can't run here, if it can't.
fn deny_missing(ctx: &Ctx) -> Option<Outcome> {
    if !ctx.core.join("deny.toml").is_file() {
        return Some(Outcome::Skipped("core/deny.toml does not exist yet".into()));
    }
    if !has_tool("cargo-deny", "--version") {
        return Some(Outcome::Skipped("cargo-deny is not installed".into()));
    }
    None
}

/// What we decide: banned crates, licences and sources. Advisories are the
/// `advisories` step (#1016).
fn deny(ctx: &Ctx) -> Result<Outcome, Error> {
    // Data compiled in outside any crate (#1655): needs no tool, so it runs
    // even where cargo-deny or cargo-about is missing.
    match bundled_data::check(&ctx.root) {
        Ok(own) => {
            for file in own {
                say(format_args!(
                    "bundled data: {file} is listed as our own (our data, or a build script that reads only our files), not in the licences screen"
                ));
            }
        }
        Err(e) => return Ok(Outcome::Failed(e)),
    }
    if let Some(skipped) = deny_missing(ctx) {
        return Ok(skipped);
    }
    if !run(&ctx.core, &cargo(), &DENY_ARGS)? {
        return Ok(Outcome::Failed(
            "`cargo deny check bans licenses sources` failed".into(),
        ));
    }
    // The open-source licences list (#366) uses the same allowed licences.
    licences::check(ctx)
}

/// RustSec advisories against the locked dependencies (#1016): what the world
/// publishes, which can change without a commit here.
fn advisories(ctx: &Ctx) -> Result<Outcome, Error> {
    if let Some(skipped) = deny_missing(ctx) {
        return Ok(skipped);
    }
    if !run(&ctx.core, &cargo(), &ADVISORIES_ARGS)? {
        return Ok(Outcome::Failed(
            "`cargo deny check advisories` failed".into(),
        ));
    }
    Ok(Outcome::Passed)
}

/// The Gradle wrapper in `android/` and that directory, or why the Android
/// steps are skipped on this machine.
fn gradle_wrapper(ctx: &Ctx) -> Result<(PathBuf, String), Outcome> {
    let dir = ctx.root.join("android");
    let gradlew = dir.join("gradlew");
    if !gradlew.is_file() {
        return Err(Outcome::Skipped(
            "android/gradlew does not exist yet".into(),
        ));
    }
    let has_sdk = ["ANDROID_HOME", "ANDROID_SDK_ROOT"]
        .iter()
        .any(|v| env::var_os(v).is_some_and(|s| !s.is_empty()));
    if !has_sdk {
        return Err(Outcome::Skipped(
            "neither ANDROID_HOME nor ANDROID_SDK_ROOT is set".into(),
        ));
    }
    // Windows can't run the `gradlew` shell script; it has `gradlew.bat`.
    let wrapper = if cfg!(windows) {
        dir.join("gradlew.bat")
    } else {
        gradlew
    };
    let wrapper = wrapper.display().to_string();
    Ok((dir, wrapper))
}

/// Runs `./gradlew <tasks>` in `dir`; the failure names the command.
fn gradle_run(dir: &Path, wrapper: &str, tasks: &[&str]) -> Result<Option<Outcome>, Error> {
    if run(dir, wrapper, tasks)? {
        Ok(None)
    } else {
        Ok(Some(Outcome::Failed(format!(
            "`./gradlew {}` failed",
            tasks.join(" ")
        ))))
    }
}

fn android(ctx: &Ctx) -> Result<Outcome, Error> {
    let (dir, wrapper) = match gradle_wrapper(ctx) {
        Ok(found) => found,
        Err(skipped) => return Ok(skipped),
    };
    // assembleDebug cross-compiles the core for both ABIs (the buildRust task)
    // and proves the app really builds, not only that it lints and tests.
    // checkFreeDependencies (M6-04): the release build is free software
    // only, as F-Droid requires.
    // verifyRoborazziDebug is testDebugUnitTest that also compares the
    // screenshot tests with their goldens (#605), failing on a diff.
    let args = [
        "ktlintCheck",
        "lintDebug",
        "verifyRoborazziDebug",
        QA_SHARER_TESTS,
        "assembleDebug",
        "assembleDebugAndroidTest",
        "checkFreeDependencies",
    ];
    if let Some(failed) = gradle_run(&dir, &wrapper, &args)? {
        return Ok(failed);
    }
    apk_checks(&dir, &wrapper)
}

/// `android`'s formatting and lint (#604): ktlint first, on its own, so a
/// formatting error fails before anything is compiled.
fn android_lint(ctx: &Ctx) -> Result<Outcome, Error> {
    let (dir, wrapper) = match gradle_wrapper(ctx) {
        Ok(found) => found,
        Err(skipped) => return Ok(skipped),
    };
    for tasks in android_lint_steps() {
        if let Some(failed) = gradle_run(&dir, &wrapper, &tasks)? {
            return Ok(failed);
        }
    }
    Ok(Outcome::Passed)
}

/// [`android_lint`]'s Gradle calls, in order.
fn android_lint_steps() -> Vec<Vec<&'static str>> {
    // The warm tasks last: the home entry this job saves must serve the other jobs too (#2784), and must keep ktlint's
    // own jars even when ktlintCheck came from the build cache and read none of them (#3089).
    vec![
        vec!["ktlintCheck"],
        vec!["lintDebug"],
        GRADLE_WARM_TASKS.to_vec(),
    ]
}

/// `android`'s unit tests (#604), with the screenshot tests compared against
/// their goldens (#605): `verifyRoborazziDebug` is `testDebugUnitTest` that
/// also fails on a screenshot diff.
fn android_test(ctx: &Ctx) -> Result<Outcome, Error> {
    let (dir, wrapper) = match gradle_wrapper(ctx) {
        Ok(found) => found,
        Err(skipped) => return Ok(skipped),
    };
    // The Gradle home this job saves holds what the other jobs need too, so whichever job's entry is the newest on
    // main (the one a job without its own entry restores) has it (#2784, `GRADLE_WARM_TASKS`).
    let mut args = vec!["verifyRoborazziDebug", QA_SHARER_TESTS];
    args.extend(GRADLE_WARM_TASKS);
    Ok(gradle_run(&dir, &wrapper, &args)?.unwrap_or(Outcome::Passed))
}

/// The QA sharer's unit tests (#3070): `verifyRoborazziDebug` runs only in projects with the Roborazzi plugin, which
/// android/qa-sharer (a small debug-only helper app with no screens) doesn't apply, so its tests are named here.
const QA_SHARER_TESTS: &str = ":qa-sharer:testDebugUnitTest";

/// Gradle tasks that fetch jars and write models but run no check: the unit-test classpath (#2720), ktlint's
/// reporters and the two lint models' dependencies (#2784). All three Android jobs run all of them, android-lint after
/// its ktlintCheck and lintDebug (#3089). Each job that
/// saves a Gradle home on main (in ci.yml and cache-warm.yml) therefore holds what android-test and android-lint need,
/// because a job without a home entry of its own restores the NEWEST one any job saved, and which job that is depends
/// on which finished last (android-test, at about 10 minutes, usually after android-apk, at about 7). android-apk's
/// own androidTest packaging is the one thing the others' entries lack; its build compiles the same app. android-lint's
/// own runtime (`lint-gradle` and its jars) is resolved by `lintDebug`, which only that job runs, so
/// `resolveLintTool` fetches it for the other two (#2790). ktlint's engine and rule sets are resolved only by a
/// runKtlintCheck task that really runs, never by one taken from the build cache, so `resolveKtlintRuntime` fetches
/// them for every job, android-lint included (#3089). Every `resolve…` task in build.gradle.kts belongs here; a test
/// checks it.
const GRADLE_WARM_TASKS: [&str; 6] = [
    "resolveUnitTestClasspath",
    "loadKtlintReporters",
    "generateDebugLintModel",
    "generateDebugUnitTestLintModel",
    "resolveLintTool",
    "resolveKtlintRuntime",
];

/// `android`'s debug build (#604): the debug APK, the device-test APK (#1494), the free-dependencies
/// check, and that the debug APK packages the debug core. The release build
/// is [`android_release`], which pull request CI skips (#1542).
fn android_apk(ctx: &Ctx) -> Result<Outcome, Error> {
    let (dir, wrapper) = match gradle_wrapper(ctx) {
        Ok(found) => found,
        Err(skipped) => return Ok(skipped),
    };
    // assembleDebugAndroidTest compiles the device tests and packages their APK (#1494): a test
    // that does not compile fails the job, and QA runs the APK without a local Gradle. It shares
    // this call's daemon and the debug build's outputs.
    // GRADLE_WARM_TASKS (#2720, #2784): the dependencies the other Android jobs need, so the home entry this job
    // saves serves them when it is the newest on main and theirs is gone. They run no test and no lint.
    let mut args = vec![
        "assembleDebug",
        "assembleDebugAndroidTest",
        "checkFreeDependencies",
    ];
    args.extend(GRADLE_WARM_TASKS);
    if let Some(failed) = gradle_run(&dir, &wrapper, &args)? {
        return Ok(failed);
    }
    let apk = dir.join("app/build/outputs/apk/debug/app-debug.apk");
    Ok(match check_apk_core(&apk, true) {
        Ok(()) => Outcome::Passed,
        Err(e) => Outcome::Failed(e),
    })
}

/// `android`'s release build (#1542): [`apk_checks`], which builds release
/// and then debug again and checks each APK's core. CI runs it in the merge
/// queue, on main and when started by hand, not on pull requests: the
/// release build (two ABIs, fat LTO, R8) took about 5 minutes of each run.
fn android_release(ctx: &Ctx) -> Result<Outcome, Error> {
    let (dir, wrapper) = match gradle_wrapper(ctx) {
        Ok(found) => found,
        Err(skipped) => return Ok(skipped),
    };
    apk_checks(&dir, &wrapper)
}

/// Each APK must package its own core: a debug APK built after a release
/// build once shipped the release core and crashed at launch (#71 review).
/// Release, then debug again, in that order: a debug build that follows a
/// release build must still package the debug core, and only that order
/// checks it, so keep the second debug build.
fn apk_checks(dir: &Path, wrapper: &str) -> Result<Outcome, Error> {
    for task in ["assembleRelease", "assembleDebug"] {
        if let Some(failed) = gradle_run(dir, wrapper, &[task])? {
            return Ok(failed);
        }
    }
    let outputs = dir.join("app/build/outputs/apk");
    for (apk, debug) in [
        ("release/app-release-unsigned.apk", false),
        ("debug/app-debug.apk", true),
    ] {
        if let Err(e) = check_apk_core(&outputs.join(apk), debug) {
            return Ok(Outcome::Failed(e));
        }
    }
    Ok(Outcome::Passed)
}

/// Checks that the APK at `path` packages the debug core (with the fixture
/// loader, #289) if `debug`, and the release core (without it) otherwise.
fn check_apk_core(path: &Path, debug: bool) -> Result<(), Error> {
    let bytes = std::fs::read(path).map_err(|e| format!("can't read {}: {e}", path.display()))?;
    let core = apk::stored_entry(&bytes, apk::CORE_ENTRY)
        .map_err(|e| format!("{}: {e}", path.display()))?;
    let has_loader = apk::contains(core, apk::DEBUG_ONLY_SYMBOL);
    match (debug, has_loader) {
        (true, false) => {
            return Err(format!(
                "{} packages a release core (no fixture loader): it would crash at launch",
                path.display()
            ))
        }
        (false, true) => {
            return Err(format!(
                "{} packages a debug core with the fixture loader (#289)",
                path.display()
            ))
        }
        _ => {}
    }
    if debug {
        // The positive control for the release scan below (#2886): the debug dex must hold the QA capture
        // switch's marker, so a release scan can't read clean by looking in the wrong place.
        let found = apk::dex_contains(&bytes, apk::QA_CAPTURE_MARKER)
            .map_err(|e| format!("{}: {e}", path.display()))?;
        if !found {
            return Err(format!(
                "{} holds no `qa-capture` in its dex, so the release scan for it would prove nothing (#2886)",
                path.display()
            ));
        }
    }
    if !debug {
        check_release_apk(&bytes, core).map_err(|e| format!("{}: {e}", path.display()))?;
    }
    Ok(())
}

/// A release APK's core exports none of the debug-only loaders, the APK
/// carries none of the test OpenPGP keys (#1666), and no dex names the debug-only QA capture
/// switch's flag file (#2886: it lifts FLAG_SECURE, so it must not ship).
fn check_release_apk(apk_bytes: &[u8], core: &[u8]) -> Result<(), String> {
    for symbol in apk::DEBUG_ONLY_SYMBOLS {
        if apk::contains(core, symbol) {
            return Err(format!(
                "the core exports the debug-only `{}`",
                String::from_utf8_lossy(symbol)
            ));
        }
    }
    let keys = apk::names_under(apk_bytes, apk::TEST_KEYS_PREFIX)?;
    if !keys.is_empty() {
        return Err(format!("carries the test keys {keys:?} (#1666)"));
    }
    if apk::dex_contains(apk_bytes, apk::QA_CAPTURE_MARKER)? {
        return Err("a dex holds `qa-capture`, the debug-only QA capture switch (#2886)".into());
    }
    let capture_entries = apk::names_under(apk_bytes, "assets/qa-capture")?;
    if !capture_entries.is_empty() {
        return Err(format!(
            "carries {capture_entries:?}, the QA capture switch (#2886)"
        ));
    }
    Ok(())
}

/// Cargo's output directory. Steps run Cargo from `core/`, so a relative
/// `CARGO_TARGET_DIR` is relative to `core/`, as Cargo itself treats it.
fn target_dir(ctx: &Ctx) -> PathBuf {
    match env::var_os("CARGO_TARGET_DIR").filter(|v| !v.is_empty()) {
        Some(dir) => ctx.core.join(dir),
        None => ctx.core.join("target"),
    }
}

// ------------------------------------------------------------------- fuzz

/// Fuzz targets in `core/fuzz/fuzz_targets/`, each with the fixture folder
/// (under `tests/fixtures/`) and file extension its seed corpus comes from.
const FUZZ_TARGETS: [(&str, &str, &str); 15] = [
    ("mime_parse", "mime", "eml"),
    ("imap_response", "imap", "imap"),
    ("html_sanitize", "html", "html"),
    ("address_list", "address", "txt"),
    ("sieve_response", "sieve", "sieve"),
    ("pgp_key_parse", "pgp", "asc"),
    ("pgp_mime_parse", "pgp", "eml"),
    ("ics_parse", "calendar", "ics"),
    ("autocrypt_header", "autocrypt", "eml"),
    ("smime_cert_parse", "smime", "der"),
    ("smime_cms_parse", "smime", "der"),
    ("smime_pkcs12_parse", "smime", "p12"),
    ("smime_mime_parse", "smime/messages", "eml"),
    ("photo_details", "photos", "jpg"),
    ("photo_details_heif", "photos", "heic"),
];

/// `cargo xtask fuzz <target> [--seconds N]`. Seeds `core/fuzz/corpus/<target>/`
/// from the fixtures (the corpus is never committed), then runs
/// `cargo +nightly fuzz run` for N seconds. Exit code 0 only if no crash.
fn fuzz(ctx: &Ctx, args: impl Iterator<Item = String>) -> Result<ExitCode, Error> {
    let mut target = None;
    let mut seconds: u64 = 60;
    let mut args = args;
    while let Some(arg) = args.next() {
        if arg == "--seconds" {
            let value = args.next().ok_or("--seconds needs a number")?;
            seconds = value
                .parse()
                .map_err(|_| format!("--seconds needs a whole number, not `{value}`"))?;
        } else if target.is_none() && !arg.starts_with('-') {
            target = Some(arg);
        } else {
            return Err(format!("unknown argument `{arg}` (see `cargo xtask help`)"));
        }
    }
    let names: Vec<&str> = FUZZ_TARGETS.iter().map(|t| t.0).collect();
    let target = target.ok_or_else(|| format!("name a target: {}", names.join(", ")))?;
    let (_, fixtures, ext) = FUZZ_TARGETS
        .iter()
        .find(|t| t.0 == target)
        .ok_or_else(|| format!("unknown target `{target}` (targets: {})", names.join(", ")))?;

    // Through the rustup proxy, not $CARGO: that points at the stable cargo
    // running xtask, which ignores `+nightly`.
    if !has_tool_args("cargo", &["+nightly", "--version"]) {
        return Err(
            "fuzzing needs the nightly toolchain: `rustup toolchain install nightly`".into(),
        );
    }
    if !has_tool_args("cargo", &["+nightly", "fuzz", "--version"]) {
        return Err("fuzzing needs cargo-fuzz: `cargo install cargo-fuzz`".into());
    }

    let fuzz_dir = ctx.core.join("fuzz");
    let corpus = fuzz_dir.join("corpus").join(target.as_str());
    let seeded = seed_corpus(
        &ctx.root.join("tests").join("fixtures").join(fixtures),
        ext,
        &corpus,
    )?;
    say(format_args!(
        "seeded {seeded} file(s) into core/fuzz/corpus/{target}/"
    ));

    // cargo-fuzz defaults `--target` to the platform it was itself built for.
    // Prebuilt Linux copies (as `taiki-e/install-action` installs) are musl
    // builds, and AddressSanitizer cannot link against static musl, so always
    // build for the machine's own platform. Linux only: on Windows the nightly
    // host can be `-gnu` while libFuzzer needs the MSVC target cargo-fuzz uses.
    let mut run_args = vec!["+nightly".to_string(), "fuzz".into(), "run".into()];
    if cfg!(target_os = "linux") {
        run_args.extend(["--target".into(), nightly_host()?]);
    }
    run_args.extend([
        target.clone(),
        "--".into(),
        format!("-max_total_time={seconds}"),
        // A single input taking this long is a hang worth reporting.
        "-timeout=10".into(),
    ]);
    // `cargo xtask` runs under stable, and the stable cargo and rustup set
    // variables that would make the nightly build use the stable compiler.
    let ok = Command::new("cargo")
        .args(&run_args)
        .current_dir(&fuzz_dir)
        .env_remove("RUSTUP_TOOLCHAIN")
        .env_remove("RUSTC")
        .env_remove("RUSTDOC")
        .env_remove("CARGO")
        .env_remove("CARGO_TARGET_DIR")
        .status()
        .map_err(|e| format!("could not start `cargo +nightly fuzz`: {e}"))?
        .success();
    if ok {
        say(format_args!("\n{target}: no crash in {seconds} s"));
        Ok(ExitCode::SUCCESS)
    } else {
        if cfg!(windows) {
            // libFuzzer on Windows only links with AddressSanitizer, whose
            // runtime DLL ships with MSVC but is not on PATH by default.
            say(
                "\nOn Windows, exit code 0xc0000135 means clang_rt.asan_dynamic-x86_64.dll \
                 is not on PATH. Add the MSVC folder that holds it, for example \
                 <Visual Studio>\\VC\\Tools\\MSVC\\<version>\\bin\\Hostx64\\x64.",
            );
        }
        let crashes = std::fs::read_dir(fuzz_dir.join("artifacts").join(target.as_str()))
            .map(|entries| entries.count())
            .unwrap_or(0);
        if crashes > 0 {
            say(format_args!(
                "\n{target}: crash. {crashes} input(s) in core/fuzz/artifacts/{target}/; \
                 see core/fuzz/README.md for turning one into a regression test."
            ));
        } else {
            say(format_args!(
                "\n{target}: `cargo fuzz run` failed without saving a crashing input; \
                 see the build output above."
            ));
        }
        Ok(ExitCode::FAILURE)
    }
}

/// Copies `<fixtures>/*.<ext>` into `corpus`, creating it. Returns how many.
fn seed_corpus(fixtures: &Path, ext: &str, corpus: &Path) -> Result<usize, Error> {
    std::fs::create_dir_all(corpus)
        .map_err(|e| format!("cannot create {}: {e}", corpus.display()))?;
    let entries = std::fs::read_dir(fixtures)
        .map_err(|e| format!("cannot read {}: {e}", fixtures.display()))?;
    let mut count = 0;
    for entry in entries {
        let path = entry
            .map_err(|e| format!("cannot read {}: {e}", fixtures.display()))?
            .path();
        if path.extension() != Some(OsStr::new(ext)) {
            continue;
        }
        let Some(name) = path.file_name() else {
            continue;
        };
        std::fs::copy(&path, corpus.join(name))
            .map_err(|e| format!("cannot copy {}: {e}", path.display()))?;
        count += 1;
    }
    Ok(count)
}

/// The host platform of the nightly compiler, e.g. `x86_64-unknown-linux-gnu`,
/// from the `host:` line of `rustc +nightly -vV`.
fn nightly_host() -> Result<String, Error> {
    let out = Command::new("rustc")
        .args(["+nightly", "-vV"])
        .env_remove("RUSTUP_TOOLCHAIN")
        .env_remove("RUSTC")
        .output()
        .map_err(|e| format!("could not start `rustc +nightly -vV`: {e}"))?;
    if !out.status.success() {
        return Err("`rustc +nightly -vV` failed".into());
    }
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .find_map(|line| line.strip_prefix("host: "))
        .map(|host| host.trim().to_string())
        .ok_or_else(|| "`rustc +nightly -vV` printed no `host:` line".into())
}

/// Whether `program args...` runs and succeeds.
fn has_tool_args(program: &str, args: &[&str]) -> bool {
    Command::new(program)
        .args(args)
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

fn bindings(ctx: &Ctx) -> Result<Outcome, Error> {
    let cargo = cargo();
    let build = ["build", "-p", "mailcrane-ffi", "--features", "bindgen"];
    if !run(&ctx.core, &cargo, &build)? {
        return Ok(Outcome::Failed("building mailcrane-ffi failed".into()));
    }
    let target_dir = target_dir(ctx);
    let lib_name = if cfg!(target_os = "macos") {
        "libmailcrane_ffi.dylib"
    } else if cfg!(target_os = "windows") {
        "mailcrane_ffi.dll"
    } else {
        "libmailcrane_ffi.so"
    };
    let lib = target_dir.join("debug").join(lib_name);
    for lang in ["kotlin", "swift"] {
        let out = target_dir.join("bindings").join(lang);
        let args: Vec<String> = vec![
            "run".into(),
            "-q".into(),
            "-p".into(),
            "mailcrane-ffi".into(),
            "--features".into(),
            "bindgen".into(),
            "--bin".into(),
            "uniffi-bindgen".into(),
            "--".into(),
            "generate".into(),
            "--library".into(),
            lib.display().to_string(),
            "--language".into(),
            lang.into(),
            "--out-dir".into(),
            out.display().to_string(),
        ];
        if !run(&ctx.core, &cargo, &args)? {
            return Ok(Outcome::Failed(format!(
                "generating {lang} bindings failed"
            )));
        }
    }
    Ok(Outcome::Passed)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ffi_manifest() -> (String, String) {
        (
            "mailcrane-ffi".to_string(),
            "[features]\nbindgen = [\"uniffi/cli\"]\n\
             # Debug only; never in default.\n\
             debug-fixtures = [\"mailcrane-core/fixtures\"]\n"
                .to_string(),
        )
    }

    /// The `resolve…` tasks registered in `android/app/build.gradle.kts`.
    fn gradle_resolve_tasks() -> Vec<String> {
        let gradle = std::fs::read_to_string(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../android/app/build.gradle.kts"),
        )
        .unwrap();
        gradle
            .lines()
            .filter_map(|line| line.strip_prefix("val resolve"))
            .filter_map(|rest| rest.split_once(" by tasks.registering"))
            .map(|(name, _)| format!("resolve{name}"))
            .collect()
    }

    /// #3089: every resolve-only task the app registers is a warm task, so each Android job's saved Gradle home
    /// holds its files; ktlint's engine and rule sets (resolveKtlintRuntime) were the gap a 429 fell into.
    #[test]
    fn every_resolve_task_is_a_warm_task() {
        let tasks = gradle_resolve_tasks();
        assert!(
            tasks.iter().any(|t| t == "resolveKtlintRuntime"),
            "build.gradle.kts registers resolveKtlintRuntime: {tasks:?}"
        );
        for task in &tasks {
            assert!(
                GRADLE_WARM_TASKS.contains(&task.as_str()),
                "{task} is registered in build.gradle.kts but missing from GRADLE_WARM_TASKS"
            );
        }
    }

    /// #3089: android-lint runs every warm task too. Its own ktlint task can come FROM-CACHE on main, which
    /// resolves no ktlint jar, and setup-gradle's cleanup then drops what the run didn't read.
    #[test]
    fn android_lint_runs_every_warm_task() {
        let steps = android_lint_steps();
        assert_eq!(steps[0], ["ktlintCheck"], "ktlint first, on its own");
        let run: Vec<&str> = steps.iter().flatten().copied().collect();
        for task in GRADLE_WARM_TASKS {
            assert!(run.contains(&task), "android-lint doesn't run {task}");
        }
    }

    /// #2289: the Python tests of `scripts/` and `scripts/ci/` are found by glob.
    #[test]
    fn python_tests_are_found_in_the_two_script_folders() {
        let root = std::env::temp_dir().join(format!("xtask-pytests-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let ci = root.join("scripts/ci");
        std::fs::create_dir_all(ci.join("__pycache__")).unwrap();
        std::fs::create_dir_all(root.join("scripts/deeper")).unwrap();
        std::fs::create_dir_all(root.join("scripts/test_dir.py")).unwrap();
        for f in [
            "scripts/test_a.py",
            "scripts/ci/test_b.py",
            "scripts/ci/helper.py",
            "scripts/test_notes.txt",
            "scripts/deeper/test_c.py",
            "scripts/ci/__pycache__/test_d.py",
        ] {
            std::fs::write(root.join(f), "").unwrap();
        }
        assert_eq!(
            python_test_files(&root),
            ["scripts/ci/test_b.py", "scripts/test_a.py"]
        );
        std::fs::remove_dir_all(&root).unwrap();
        assert!(python_test_files(&root).is_empty(), "no folder: no files");
    }

    /// #1541: with cargo-nextest the same arguments go to `nextest run`; without it, to
    /// `test`, so a machine without nextest still runs every test.
    #[test]
    fn the_test_step_runs_nextest_when_installed_and_cargo_test_otherwise() {
        let rest = ["-p", "mailcrane-core", "--lib", "fixtures"];
        assert_eq!(
            test_args(true, &rest),
            [
                "nextest",
                "run",
                "-p",
                "mailcrane-core",
                "--lib",
                "fixtures"
            ]
        );
        assert_eq!(
            test_args(false, &rest),
            ["test", "-p", "mailcrane-core", "--lib", "fixtures"]
        );
    }

    /// #1724: the feature-gated tests run without a name filter, so one named without
    /// "fixtures" is not skipped.
    #[test]
    fn the_fixture_commands_carry_no_name_filter() {
        for nextest in [true, false] {
            let [core, ffi] = fixture_test_args(nextest, None);
            let head: &[&str] = if nextest {
                &["nextest", "run"]
            } else {
                &["test"]
            };
            for (got, krate, feature, tests) in [
                (
                    core,
                    "mailcrane-core",
                    "fixtures",
                    &["--test", "fixtures_pgp"][..],
                ),
                (ffi, "mailcrane-ffi", "debug-fixtures", &[][..]),
            ] {
                let tail = ["-p", krate, "--features", feature, "--lib"];
                let want: Vec<&str> = head
                    .iter()
                    .copied()
                    .chain(tail)
                    .chain(tests.iter().copied())
                    .chain(["--no-fail-fast"])
                    .collect();
                assert_eq!(got, want);
            }
        }
    }

    /// #2543: with a partition every part's fixture runs carry `--partition hash:m/n`.
    #[test]
    fn the_fixture_commands_carry_the_partition() {
        for part in 1..=3 {
            let hash = format!("hash:{part}/3");
            let [core, ffi] = fixture_test_args(true, Some(&hash));
            for (got, krate) in [(core, "mailcrane-core"), (ffi, "mailcrane-ffi")] {
                assert_eq!(got[0..2], ["nextest", "run"]);
                assert!(got.contains(&krate));
                assert_eq!(got[got.len() - 2..], ["--partition", hash.as_str()]);
            }
        }
        let [core, ffi] = fixture_test_args(true, None);
        assert!(!core.contains(&"--partition") && !ffi.contains(&"--partition"));
    }

    /// #1617: the doctests run in exactly one part, the last.
    #[test]
    fn the_extras_run_once_in_the_last_part() {
        assert!(runs_extras(None));
        for of in 1..=4 {
            let parts: Vec<bool> = (1..=of)
                .map(|part| runs_extras(Some(Partition { part, of })))
                .collect();
            assert_eq!(parts.iter().filter(|&&x| x).count(), 1, "{of} parts");
            assert!(parts[parts.len() - 1], "the last of {of} parts");
        }
    }

    /// #1617: `m/n` is a partition, unset or blank is every test, and anything else, or a
    /// partition without nextest, fails instead of running every test in each part.
    #[test]
    fn the_test_partition_is_m_of_n_and_needs_nextest() {
        for unset in [None, Some(""), Some("  ")] {
            assert_eq!(test_partition(unset, true), Ok(None));
            assert_eq!(test_partition(unset, false), Ok(None));
        }
        assert_eq!(
            test_partition(Some("1/2"), true),
            Ok(Some(Partition { part: 1, of: 2 }))
        );
        assert_eq!(
            test_partition(Some(" 2 / 2 "), true),
            Ok(Some(Partition { part: 2, of: 2 }))
        );
        for bad in ["0/2", "3/2", "1/0", "2", "a/b", "1/2/3", "-1/2", "1/"] {
            let why = test_partition(Some(bad), true).unwrap_err();
            assert!(why.contains(TEST_PARTITION_VAR), "{bad}: {why}");
        }
        let why = test_partition(Some("1/2"), false).unwrap_err();
        assert!(why.contains("cargo-nextest"), "{why}");
    }

    /// #1541: a set profile is kept, an unset one becomes `local` (set by the step), and a
    /// profile without nextest fails instead of quietly running cargo test.
    #[test]
    fn the_test_step_picks_its_runner_from_nextest_and_the_profile() {
        assert_eq!(
            test_runner(true, Some("ci")),
            Ok(TestRunner::Nextest {
                profile: "ci",
                set: false
            })
        );
        for unset in [None, Some(""), Some(" ")] {
            assert_eq!(
                test_runner(true, unset),
                Ok(TestRunner::Nextest {
                    profile: NEXTEST_LOCAL_PROFILE,
                    set: true
                })
            );
            assert_eq!(test_runner(false, unset), Ok(TestRunner::CargoTest));
        }
        let missing = test_runner(false, Some("ci")).unwrap_err();
        assert!(missing.contains("NEXTEST_PROFILE=ci"), "{missing}");
    }

    /// #1541: outside CI's profiles the doctests get four threads, like nextest's
    /// processes there; CI's profiles use every CPU.
    #[test]
    fn local_doctests_run_four_at_a_time() {
        assert_eq!(
            doc_test_args(NEXTEST_LOCAL_PROFILE),
            [
                "test",
                "--doc",
                "--workspace",
                "--no-fail-fast",
                "--",
                "--test-threads=4"
            ]
        );
        assert_eq!(
            doc_test_args("default"),
            doc_test_args(NEXTEST_LOCAL_PROFILE)
        );
        for ci in NEXTEST_CI_PROFILES {
            assert_eq!(
                doc_test_args(ci),
                ["test", "--doc", "--workspace", "--no-fail-fast"]
            );
        }
    }

    /// #1541: the doctests run after failed tests, and the step names every command that
    /// failed.
    #[test]
    fn the_test_step_names_every_failed_command() {
        let tests: &[&str] = &["nextest", "run"];
        let doc: &[&str] = &["test", "--doc"];
        assert_eq!(failed_commands(&[(tests, true), (doc, true)]), None);
        assert_eq!(
            failed_commands(&[(tests, false), (doc, true)]).as_deref(),
            Some("`cargo nextest run` failed")
        );
        assert_eq!(
            failed_commands(&[(tests, true), (doc, false)]).as_deref(),
            Some("`cargo test --doc` failed")
        );
        assert_eq!(
            failed_commands(&[(tests, false), (doc, false)]).as_deref(),
            Some("`cargo nextest run` and `cargo test --doc` failed")
        );
    }
    /// #1311: the test step pins the proptest seed, unless the caller set
    /// one (the nightly run does), and the pinned one is a seed proptest
    /// reads.
    #[test]
    fn the_test_step_pins_the_proptest_seed_unless_one_is_set() {
        assert_eq!(pinned_seed(None), Some(PROPTEST_SEED));
        assert_eq!(pinned_seed(Some(OsStr::new(""))), Some(PROPTEST_SEED));
        assert_eq!(pinned_seed(Some(OsStr::new("42"))), None);
        // proptest would warn and take a random seed for these.
        assert_eq!(pinned_seed(Some(OsStr::new("0x529"))), Some(PROPTEST_SEED));
        assert_eq!(pinned_seed(Some(OsStr::new(" 42"))), Some(PROPTEST_SEED));
        assert_eq!(pinned_seed(Some(OsStr::new("-1"))), Some(PROPTEST_SEED));
        assert!(PROPTEST_SEED.parse::<u64>().is_ok());
    }

    fn gradle() -> String {
        format!("val x = 1\n    {GRADLE_FEATURE_LINE}\ntasks.register(\"{GRADLE_GUARD}\")\n")
    }

    #[test]
    fn release_guard_accepts_the_intended_setup() {
        // Main code reaches the loader only through the DebugTools
        // interface, whose release implementation does nothing.
        let main = vec![(
            "Settings.kt".to_string(),
            "debugTools.loadFixtures()".to_string(),
        )];
        assert_eq!(
            check_release_guard(&[ffi_manifest()], &gradle(), &main),
            Ok(())
        );
    }

    #[test]
    fn release_guard_rejects_each_way_in() {
        let m = |name: &str, text: &str| vec![(name.to_string(), text.to_string())];
        let g = gradle();
        // A default feature.
        assert!(check_release_guard(
            &m("mailcrane-ffi", "default = [\"debug-fixtures\"]"),
            &g,
            &[]
        )
        .is_err());
        assert!(
            check_release_guard(&m("mailcrane-core", "default = [\"fixtures\"]"), &g, &[]).is_err()
        );
        // Another crate turning it on.
        assert!(check_release_guard(
            &m(
                "mailcrane-x",
                "mailcrane-ffi = { path = \"../mailcrane-ffi\", features = [\"debug-fixtures\"] }"
            ),
            &g,
            &[]
        )
        .is_err());
        assert!(check_release_guard(
            &m(
                "mailcrane-x",
                "mailcrane-core = { path = \"../mailcrane-core\", features = [\"fixtures\"] }"
            ),
            &g,
            &[]
        )
        .is_err());
        // Gradle enabling it unconditionally, twice, or without the guard.
        let always = "listOf(\"--features\", \"debug-fixtures\")\ncheckNoDebugCoreInRelease";
        assert!(check_release_guard(&[ffi_manifest()], always, &[]).is_err());
        let twice = format!("{g}\n// debug-fixtures\n");
        assert!(check_release_guard(&[ffi_manifest()], &twice, &[]).is_err());
        let unguarded = format!("{GRADLE_FEATURE_LINE}\n");
        assert!(check_release_guard(&[ffi_manifest()], &unguarded, &[]).is_err());
        // Main or release Kotlin calling the FFI function.
        let src = m("MainScreen.kt", "loadTestMail(path, listOf<FixtureFile>())");
        assert!(check_release_guard(&[ffi_manifest()], &g, &src).is_err());
        let src = m("Settings.kt", "loadTestPgpKeys(path, keys)");
        assert!(check_release_guard(&[ffi_manifest()], &g, &src).is_err());
    }

    #[test]
    fn a_release_apk_has_no_test_key_loader_and_no_test_keys() {
        let core = b"\0uniffi_mailcrane_ffi_fn_func_load_test_pgp_keys\0";
        assert!(check_release_apk(&[], core).is_err_and(|e| e.contains("load_test_pgp_keys")));
        // An APK of one compressed entry, the way the test keys would land.
        let name = b"assets/test-keys/pgp/alice.sec.asc";
        let mut zip = Vec::new();
        let mut central = vec![0x50, 0x4b, 0x01, 0x02, 20, 0, 20, 0, 0, 0, 8, 0];
        central.extend_from_slice(&[0; 8]);
        central.extend_from_slice(&[0; 8]);
        central.extend_from_slice(&(name.len() as u16).to_le_bytes());
        central.extend_from_slice(&[0; 12]);
        central.extend_from_slice(&[0; 4]);
        central.extend_from_slice(name);
        zip.extend_from_slice(&central);
        zip.extend_from_slice(&[0x50, 0x4b, 0x05, 0x06, 0, 0, 0, 0, 1, 0, 1, 0]);
        zip.extend_from_slice(&(central.len() as u32).to_le_bytes());
        zip.extend_from_slice(&0u32.to_le_bytes());
        zip.extend_from_slice(&[0, 0]);
        assert!(check_release_apk(&zip, b"release core").is_err_and(|e| e.contains("test keys")));
    }

    #[test]
    fn a_release_apk_has_no_qa_capture_switch_but_the_debug_one_must() {
        use apk::tests::{unhex, zip, DYNAMIC};
        let core = b"release core";
        // DYNAMIC inflates to text holding `qa-capture`: the switch's flag file name in a deflated dex.
        let planted = zip(&[("classes.dex", &unhex(DYNAMIC), 8)]);
        assert!(check_release_apk(&planted, core).is_err_and(|e| e.contains("qa-capture")));
        let clean = zip(&[
            ("classes.dex", b"dex 035 nothing", 0),
            ("classes2.dex", b"x", 0),
        ]);
        assert_eq!(check_release_apk(&clean, core), Ok(()));
        // In a second dex, and as an asset entry name, it fails too.
        let second = zip(&[
            ("classes.dex", b"x", 0),
            ("classes2.dex", &unhex(DYNAMIC), 8),
        ]);
        assert!(check_release_apk(&second, core).is_err());
        let asset = zip(&[("classes.dex", b"x", 0), ("assets/qa-capture", b"x", 0)]);
        assert!(check_release_apk(&asset, core).is_err_and(|e| e.contains("assets/qa-capture")));
        // An APK with no dex can't be called clean.
        let nodex = zip(&[("other", b"x", 0)]);
        assert!(check_release_apk(&nodex, core).is_err());
    }

    #[test]
    fn the_debug_apk_must_hold_the_qa_capture_marker() {
        use apk::tests::{unhex, zip, DYNAMIC};
        let dir = std::env::temp_dir().join(format!("xtask-qa-capture-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let core = b"debug core uniffi_mailcrane_ffi_fn_func_load_test_mail";
        let with_marker = |dex: &[u8], method: u16| {
            let z = zip(&[("classes.dex", dex, method), (apk::CORE_ENTRY, core, 0)]);
            let p = dir.join("app-debug.apk");
            std::fs::write(&p, z).unwrap();
            check_apk_core(&p, true)
        };
        assert_eq!(with_marker(&unhex(DYNAMIC), 8), Ok(()));
        assert!(with_marker(b"dex 035 nothing", 0).is_err_and(|e| e.contains("qa-capture")));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_failed_check_is_named_in_an_annotation_and_the_last_line() {
        let results = [
            ("fmt", Outcome::Passed),
            ("test", Outcome::Failed("`cargo test` failed".into())),
            (
                "android-apk",
                Outcome::Failed("50% done\nthen: a, b".into()),
            ),
        ];
        assert_eq!(
            failure_lines(&results, false, true),
            [
                "::error title=xtask ci%3A test::`cargo test` failed",
                "::error title=xtask ci%3A android-apk::50%25 done%0Athen: a, b",
                "XTASK FAILED: test, android-apk",
            ]
        );
    }

    #[test]
    fn off_github_only_the_last_line_is_printed() {
        let results = [("lint", Outcome::Failed("`cargo clippy` failed".into()))];
        assert_eq!(
            failure_lines(&results, false, false),
            ["XTASK FAILED: lint"]
        );
    }

    #[test]
    fn a_skip_fails_only_in_strict_mode() {
        let results = [
            ("design", Outcome::Passed),
            (
                "deny",
                Outcome::Skipped("cargo-deny is not installed".into()),
            ),
        ];
        assert!(failure_lines(&results, false, true).is_empty());
        assert_eq!(
            failure_lines(&results, true, true),
            [
                "::error title=xtask ci%3A deny::skipped in --strict mode (cargo-deny is not installed)",
                "XTASK FAILED: deny",
            ]
        );
    }

    #[test]
    fn every_check_can_be_named() {
        // One failing result per check and Android part: each shows in its
        // annotation and in the last line, in order.
        let names: Vec<&'static str> = CI_STEPS
            .iter()
            .map(|s| s.name)
            .chain(ANDROID_PARTS.iter().map(|p| p.name))
            .collect();
        for name in &names {
            let lines = failure_lines(&[(name, Outcome::Failed("broke".into()))], false, true);
            assert_eq!(
                lines,
                [
                    format!("::error title=xtask ci%3A {name}::broke"),
                    format!("XTASK FAILED: {name}"),
                ]
            );
        }
    }

    fn parse(args: &[&str]) -> Result<Options, Error> {
        parse_options(args.iter().map(|a| a.to_string()))
    }

    #[test]
    fn only_takes_a_comma_separated_list() {
        let o = parse(&["--strict", "--only", "fmt,lint, test"]).unwrap();
        assert!(o.strict);
        assert_eq!(o.only, ["fmt", "lint", "test"]);
    }

    #[test]
    fn lists_and_repeats_combine() {
        let o = parse(&["--skip", "design", "--skip", "deny,android,"]).unwrap();
        assert_eq!(o.skip, ["design", "deny", "android"]);
        assert!(o.only.is_empty());
    }

    fn names(options: &Options) -> Vec<&'static str> {
        select_steps(options)
            .unwrap()
            .into_iter()
            .map(|s| s.name)
            .collect()
    }

    /// #604: a plain `ci` still runs everything, `android` in one piece; the
    /// parts run only when named.
    #[test]
    fn ci_runs_every_step_and_android_whole() {
        let all = names(&parse(&["--strict"]).unwrap());
        assert_eq!(
            all,
            [
                "design",
                "fmt",
                "lint",
                "test",
                "deny",
                "advisories",
                "android"
            ]
        );
    }

    #[test]
    fn only_picks_the_android_parts_in_table_order() {
        let o = parse(&["--only", "android-apk,android-lint"]).unwrap();
        assert_eq!(names(&o), ["android-lint", "android-apk"]);
        let o = parse(&["--only", "design,fmt,lint,deny"]).unwrap();
        assert_eq!(names(&o), ["design", "fmt", "lint", "deny"]);
    }

    /// #1542: the release build is a part of its own, after the debug build,
    /// so CI can run it only in the merge queue, on main and by hand.
    #[test]
    fn android_release_is_its_own_part_after_the_debug_build() {
        let o = parse(&["--only", "android-release,android-apk"]).unwrap();
        assert_eq!(names(&o), ["android-apk", "android-release"]);
        let o = parse(&["--only", "android-release"]).unwrap();
        assert_eq!(names(&o), ["android-release"]);
    }

    /// #1016: advisories run on their own, and `deny` no longer includes them.
    #[test]
    fn only_advisories_runs_just_that_check() {
        let o = parse(&["--only", "advisories"]).unwrap();
        assert_eq!(names(&o), ["advisories"]);
        let o = parse(&["--skip", "advisories"]).unwrap();
        assert!(names(&o).contains(&"deny") && !names(&o).contains(&"advisories"));
        // `deny` itself never checks advisories, so one isn't checked twice (#1034 review).
        assert!(!DENY_ARGS.contains(&"advisories"));
        assert_eq!(ADVISORIES_ARGS, ["deny", "check", "advisories"]);
    }

    #[test]
    fn an_unknown_step_is_an_error() {
        let o = parse(&["--only", "android-bogus"]).unwrap();
        assert!(select_steps(&o).is_err());
        let o = parse(&["--skip", "nope"]).unwrap();
        assert!(select_steps(&o).is_err());
    }

    #[test]
    fn a_flag_without_a_value_is_an_error() {
        assert!(parse(&["--only"]).is_err());
        assert!(parse(&["--bogus"]).is_err());
    }
    /// #1206: the first error line of a failed command names the cause in the annotation.
    #[test]
    fn the_first_error_line_is_found_in_each_tools_output() {
        for (line, want) in [
            ("error[E0425]: cannot find value `x` in this scope", true),
            ("error: unused variable: `y`", true),
            ("\x1b[1m\x1b[31merror\x1b[0m\x1b[1m: boom\x1b[0m", true),
            (
                "        FAIL [   0.012s] mailcrane-core imap::tests::a",
                true,
            ),
            ("Diff in /w/core/src/lib.rs:3:", true),
            ("e: file:///w/Main.kt:1:2 Unresolved reference: x", true),
            ("> Task :app:lintDebug FAILED", true),
            ("test mime::parse ... FAILED", true),
            ("thread 'x' panicked at src/a.rs:1:2:", true),
            ("warning: unused import: `z`", false),
            ("   Compiling xtask v0.1.0", false),
            ("test result: FAILED. 1 passed; 1 failed", false),
            ("note: the error was here", false),
            ("", false),
        ] {
            assert_eq!(first_error_line(line).is_some(), want, "{line:?}");
        }
        assert_eq!(
            first_error_line("\x1b[31merror\x1b[0m: boom").as_deref(),
            Some("error: boom")
        );
        // A very long line is cut, on a character boundary.
        let long = format!("error: {}", "é".repeat(500));
        assert_eq!(
            first_error_line(&long).map(|l| l.chars().count()),
            Some(200)
        );
    }

    #[test]
    fn a_carriage_return_ends_a_line_and_an_endless_one_is_dropped() {
        let mut sink = Vec::new();
        let first = forward(&b"Building 3/10\rerror: could not compile\r"[..], &mut sink);
        assert_eq!(first.as_deref(), Some("error: could not compile"));
        let endless = vec![b'x'; 200_000];
        assert_eq!(forward(&endless[..], &mut Vec::new()), None);
    }

    #[test]
    fn forwarding_copies_every_byte_and_returns_the_first_error_line() {
        let input: &[u8] =
            b"   Compiling a\nwarning: x\nerror[E0308]: mismatched\nerror: second\n\xff\xfe bad utf8\nlast without newline";
        let mut sink = Vec::new();
        let first = forward(input, &mut sink);
        assert_eq!(sink, input);
        assert_eq!(first.as_deref(), Some("error[E0308]: mismatched"));
        let mut sink = Vec::new();
        assert_eq!(forward(&b"all fine\n"[..], &mut sink), None);
        assert_eq!(sink, b"all fine\n");
    }

    #[test]
    fn a_generic_failure_gets_its_cause_and_a_specific_one_does_not() {
        let cause = Some("error: unused variable: `y`".to_string());
        assert_eq!(
            with_cause("`cargo clippy` failed".into(), cause.clone()),
            "`cargo clippy` failed: error: unused variable: `y`"
        );
        assert_eq!(
            with_cause("strings: a.xml has no b".into(), cause.clone()),
            "strings: a.xml has no b"
        );
        assert_eq!(
            with_cause("`cargo test` failed".into(), None),
            "`cargo test` failed"
        );
        // In the annotation the cause is one escaped line after the check's name.
        let results = [(
            "lint",
            Outcome::Failed(with_cause("`cargo clippy` failed".into(), cause)),
        )];
        assert_eq!(
            failure_lines(&results, false, true)[0],
            "::error title=xtask ci%3A lint::`cargo clippy` failed: error: unused variable: `y`"
        );
    }
}
