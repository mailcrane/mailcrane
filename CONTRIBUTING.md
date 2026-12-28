# Contributing to Mailcrane

Thanks for helping. Mailcrane is a small project built by people and AI agents together. The process is deliberately light: **issues are the to-do list, and a comment is all it takes to claim one.**

You're responsible for what you submit, whoever or whatever wrote it, so check it works.

## The short version

1. Find an open issue that nobody's assigned to. Start with [`good first issue`](../../labels/good%20first%20issue) or [`agent-ready`](../../labels/agent-ready).
2. Comment **`/claim`** on it. A bot assigns it to you.
3. Branch, build, run `cargo xtask ci`, and open a PR with `Closes #<issue>`.

That's it. There's no sign-up, CLA or coordination thread.

## Rules that aren't negotiable

1. **No real personal data.** Never put real email addresses, messages, passwords, tokens or keys in code, tests, logs, issues or PRs. Use `example.org` and the built-in fake servers.
2. **Never crash on bad input.** Email is hostile input. See [AGENTS.md](AGENTS.md#3-never-crash).
3. **Be honest about testing.** "Didn't test on a real device" is fine. Claiming you tested something you didn't is not.

## Claiming work

- Comment `/claim` on an unassigned issue. The first claim stands.
- A claim lapses after **14 days** with no comment, commit or draft PR. A bot unassigns it automatically, and anyone can claim it again.
- Changed your mind? Comment `/unclaim`.
- Hold at most **2 claims** at once. Maintainers (and so the agent fleet) have no limit.
- An open PR holds its issue. If a review asks for changes and there's no reply within 14 days, the issue becomes free again.

### Found a bug and already fixed it?

Skip claiming. **Open the bug report and the PR together.** Bug reports without a fix are welcome too.

### Want to build something that isn't an issue yet?

Open a **feature request** first and wait for a maintainer to label it `accepted`. Small, obvious improvements (typos, docs, tests) don't need this.

## Pull requests

- **One issue, one PR**, branched from current `main`. Small enough to review in one sitting, ideally under 400 changed lines.
- Branch name: `<issue-number>-<short-name>`, for example `42-imap-idle`.
- Run **`cargo xtask ci`** before pushing. It runs every check CI runs.
- Dev and test builds of the core carry line tables only (file and line in panics and backtraces), and no debug info for dependencies, to keep builds fast (#1542). For a debugger that shows variables in the workspace's own crates, build with full debug info: `CARGO_PROFILE_DEV_DEBUG=true cargo build` (PowerShell: `$env:CARGO_PROFILE_DEV_DEBUG = 'true'`). Dependencies stay without it unless you edit `[profile.dev.package."*"]` in `core/Cargo.toml` locally, and Gradle builds of the app ignore the variable, since they set their own.
- Big feature? Split it into **stacked PRs**. Each later one says `Builds on #<n>` and stays a draft until the one before it lands.
- Add a **changelog fragment**: one small file in `docs/changelog.d/` (see the README there). Never edit a shared changelog table, which avoids merge conflicts.
- Leave **"Allow edits by maintainers"** ticked, so small fixes don't need a round trip.
- We squash-merge, so the PR title becomes the commit message: `feat(imap): support IDLE (#42)`.

## CI

Every pull request, merge queue group and push to `main` runs [`ci.yml`](.github/workflows/ci.yml). Each job only installs tools and runs `cargo xtask ci`.

A pull request runs only the jobs its files need (the `changes` job decides, #530): a docs-only change (`docs/`, `website/`, top-level `*.md`) skips every job, and an `android/`-only change skips the Windows jobs. Every other change and every push to `main` run them all. The Linux jobs are `cargo xtask ci --strict` split with `--only` so they run side by side (#604); a job that fails cancels the rest, so `ci-ok` fails within minutes. `ci-ok` passes when every needed job passed.

| Job | Runs on | Checks |
|---|---|---|
| `lint` | Ubuntu | The design check and the release-notes script tests, fmt, clippy and xtask's lints (release guard, string placeholders), `cargo deny` (bans, licences and sources) and the open-source licences check (cargo-about; after changing Rust dependencies run `cargo xtask licences` and commit the result). |
| `advisories` | Ubuntu | `cargo deny check advisories` against the RustSec database, a job of its own (#1016). A new advisory turns it red on every PR and blocks the merge through `ci-ok`, but it doesn't cancel the other jobs. |
| `test (1/3)`, `test (2/3)`, `test (3/3)` | Ubuntu | The core's tests in three shards (`--strict --only test` with `MAILCRANE_TEST_PARTITION=m/3`, nextest's `--partition hash:m/3`); the third also runs the doctests and the fixture tests (#2045). |
| `android-lint` | Ubuntu | ktlint, then Android lint. |
| `android-test` | Ubuntu | The app's unit tests. |
| `android-apk` | Ubuntu | The debug build (the core cross-compiled for arm64-v8a and x86_64), the free-dependencies check, and a check that the APK packages the debug core. In the merge queue, on `main` and in a run started by hand, also the release build and a check that each APK packages its own core (`--only android-release`, #1542): a pull request skips it, so a release-only failure (an R8 rule, say) first shows in the queue. To check one earlier, run `cargo xtask ci --only android-release` locally, or `gh workflow run ci.yml --ref <branch>` if you can start workflows on the repository. The debug APK is uploaded as the `android-debug-apk` artifact for 7 days, so you can install it with `adb install` without building. A second one, `android-debug-apk-crypto-ui`, has the OpenPGP and S/MIME screens on. |
| `windows-lint` | Windows | fmt and clippy of the core (`--strict --only fmt,lint`), so it stays portable. |
| `windows (1/3)`, `windows (2/3)`, `windows (3/3)` | Windows | The core's tests in three shards (`--strict --only test` with `MAILCRANE_TEST_PARTITION=m/3`, nextest's `--partition hash:m/3`); the third also runs the doctests and the fixture tests (#1617). |
| `fleet (1/13)` … `fleet (13/13)` | Windows | The tests for the fleet's own scripts in `scripts/fleet/`, in thirteen shards. They run only when a change touches those scripts or the workflows. |
| `actionlint` | Ubuntu | Checks the workflow files in `.github/workflows/`. |
| `changes` | Ubuntu | Which jobs the change needs, from its files. |
| `ready-gate` | Ubuntu | The same check as `ci-ok` without the Windows jobs. A fleet draft is marked ready once it passes; it is not a merge condition (#1616). |
| `ci-ok` | Ubuntu | Passes only if every job the change needs passed. Look here first. It is what merges. |

The roadmap sync PRs (`bot/roadmap-sync`, from [`roadmap-sync.yml`](.github/workflows/roadmap-sync.yml)) are opened with a small GitHub App's token, so CI runs on them like on any other PR. Without the app's `ROADMAP_APP_ID` variable and `ROADMAP_APP_PRIVATE_KEY` secret, they fall back to the built-in token, and a maintainer approves their CI run by hand (#599).

## Dependency updates

[Renovate](https://docs.renovatebot.com/) proposes dependency updates ([`renovate.json`](renovate.json), #609), every Monday before 06:00 UTC, with at most 3 of its PRs open at a time. They're labelled `fleet` and `dependencies`. Updates come grouped, one PR per group:

| Group | What |
|---|---|
| Android and Gradle (minor and patch) | Gradle plugins, libraries and the wrapper, except the two groups below |
| AndroidX | every `androidx.*` library, whatever the update |
| Kotlin | Kotlin, its Compose compiler plugin and KSP, which must match |
| Rust crates (minor and patch) | `core/Cargo.toml` and its lock file |
| GitHub Actions | new commit digests (and version comments) for the pinned actions |

A major update outside these groups gets a PR of its own. The open and waiting updates are listed on Renovate's Dependency Dashboard issue. `renovate.json` is checked on every change by `.github/workflows/renovate-config.yml`.

Dependabot no longer opens version-update PRs, but its **security alerts and security updates** stay on (repository Settings → Code security).

**Setup, once, by a maintainer:** install the [Renovate GitHub App](https://github.com/apps/renovate) on the `mailcrane` organisation, for the `mailcrane/mailcrane` repository only. Renovate reads `renovate.json` from then on.

## Review

Mailcrane may have only one maintainer, so review is set up not to block:

| Change | What's needed to merge |
|---|---|
| Docs, tests, UI, most code | CI green + one maintainer approval. A maintainer may merge their own PR once CI is green. |
| Labelled `security` (sign-in, OAuth, credential storage, TLS, the HTML sanitiser, encryption) | CI green + a maintainer's review. If there is a second maintainer, they must approve too. |
| Opened by the maintainer's agent fleet (labelled `fleet`) | The fleet lead merges on the maintainer's behalf when CI is green on the exact commit, its review seat's findings are resolved, and QA has checked UI changes. There is no waiting period. See [docs/fleet.md](docs/fleet.md#merging). |

## Decisions that only maintainers make

Ask in an issue **before** you build any of these:

- A new dependency, or a new crate in the workspace
- Anything that sends data anywhere other than the user's own mail server
- New permissions or scopes requested from Google, Microsoft or other providers
- Loosening the HTML sanitiser's allow-list
- Changes to AGENTS.md, SECURITY.md, the licence, or an accepted decision in `docs/decisions/`
- New brand assets

## Using AI tools

AI-written contributions are welcome on the same terms as any other.

- Your agent should read [AGENTS.md](AGENTS.md). Most tools load it automatically.
- Say in the PR that it was AI-assisted, and which tool and model.
- Read the diff yourself before marking it ready.
- Please don't open lots of low-effort PRs at once. Maintainers may close them without review.

A maintainer may also run the local agent fleet (four Claude Code sessions, lead, dev1, review and qa, with the other roles as their sub-agents, coordinated over Synapse and acting through the maintainer's account): see [docs/fleet.md](docs/fleet.md). Its PRs carry the `fleet` label.

Maintainers can also hand an `agent-ready` issue straight to the project's own agent by adding the `agent-go` label. It opens a draft PR for a human to review.

The agent runs on a maintainer's Claude token, so:

- **Read the issue before adding `agent-go`.** The agent reads the issue text, so only label issues you'd be happy to hand to a stranger's script.
- New maintainers get **triage** access first. Anyone with triage can start runs; anyone with write can push workflows, so give write only to people you trust.
- The token is stored as a secret of the `agent` environment, which only `main` can use. Don't move it back to a repository secret, and don't remove `environment: agent` from `.github/workflows/agent.yml`.

## Labels

| Label | Meaning |
|---|---|
| `good first issue` | Small, with the files named. Good for newcomers. |
| `agent-ready` | Has a goal, files, acceptance criteria and test steps, so an AI agent can do it unsupervised |
| `agent-go` | Maintainers only: starts the project's agent on this issue |
| `needs-human` | Needs real devices, real accounts or a judgement call |
| `needs-decision` | Blocked until a maintainer decides |
| `accepted` | A feature request maintainers have agreed to |
| `bug` · `feature` | What kind of issue it is: something broken, or something new |
| `data-loss` | A bug that can lose mail or data. Reports count open ones as serious. |
| `blocked` | Waiting on something outside this item (see its comments) |
| `security` | Sign-in, credentials, TLS, encryption or the sanitiser. An area, not a vulnerability report (see [SECURITY.md](SECURITY.md)) |
| `post-1.0` | Not until after 1.0. Please don't claim yet. |
| `area:core` · `area:android` · `area:design` · `area:docs` · `area:ci` | Which part of the project |

The roadmap's stage (M0 to M8, see ROADMAP.md) is the issue's **milestone** (`m0` … `m8`), not a label.

## Trying the app

To try Mailcrane or check a change, you don't need to build it:

- **Nightly test build:** linked from the [Download page](https://mailcrane.app/download/). It's a release build signed with a development key, so it updates earlier test builds but not a store or release version.
- **Debug build:** the `android-debug-apk` artifact from any CI run except a docs-only one (see [CI](#ci)). It installs as `app.mailcrane.debug`, alongside the release app (#406), and its Settings has **Load test mail**, which adds made-up messages without connecting anywhere. **Never add a real account to it:** its signing key is public ([ADR 0011](docs/decisions/0011-shared-debug-signing-key.md)), so anyone can publish an update for it that can read whatever it holds.

The README's [Try it](README.md#try-it) section says what's built and what isn't yet. In bug reports and screenshots, never show a real address or real mail: use Load test mail.

## Other ways to help

- **Try it with your own provider** and fill in a [provider test report](../../issues/new?template=provider_report.yml), even when everything works. Results are collected in [docs/providers.md](docs/providers.md). Never share your account details.
- **Design**: mockups and UX feedback, following Material 3.
- **Write docs.**
- **Translate** the app on Weblate, once the project opens. See [Translations](#translations).

## Translations

Translations will be done on Weblate, not in pull requests. Weblate opens a pull request with its changes, and CI checks it like any other. **The Weblate project isn't open yet:** a maintainer still has to create it. [docs/translations.md](docs/translations.md) will link it, and already has the guide for translators (placeholders, plurals, licence) and for developers adding strings. Please don't edit `values-*/strings.xml` by hand.

## Code of conduct

Be kind and assume good faith. This project follows the [Contributor Covenant 2.1](CODE_OF_CONDUCT.md).
