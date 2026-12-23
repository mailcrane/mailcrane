# Releasing the Android app

How a maintainer makes a signed release (M6-03, issue #70). The workflow is [.github/workflows/release.yml](../.github/workflows/release.yml). Google Play upload comes later (#72) and isn't covered yet.

## What happens on a tag

Pushing a tag such as `v1.0.0-alpha.1` runs two jobs:

1. **build** (no secrets): checks that the tag is on `main` (or on a `release/*` branch, for a hotfix) and matches the version in Gradle (`cargo xtask release-check`), runs `cargo xtask ci --strict`, builds the unsigned release APK and AAB (with `checkFreeDependencies`, so nothing non-free gets in) and the release notes from `docs/changelog.d/`.
2. **sign** (the `release` environment): waits for a maintainer to approve it, signs the APK (`apksigner`) and AAB (`jarsigner`), writes `SHA256SUMS`, and makes a **draft** GitHub Release with the APK, AAB, checksums and notes. You read the draft and press Publish.

The signing key is only ever on the runner of the sign job, which builds nothing, so no build script or library code runs next to it. The keystore is written to a temporary file and deleted at the end, even if signing fails. GitHub masks the secrets in logs, and the workflow never prints them.

If the secrets are missing (a fork, or before the setup below), the sign job says "Release not signed", keeps the unsigned files as a workflow artifact, and makes no GitHub Release. Pull requests that change the workflow run only the build job, never signing.

**Run workflow** (Actions → Release) builds and signs the chosen branch the same way and keeps the files as a workflow artifact for 30 days, without a GitHub Release. Useful for testing a signed build before tagging.

## One-time setup (maintainer)

Do these once. None of it goes in the repository.

### 1. Decide on Play App Signing

Google Play re-signs apps with its own **app signing key** unless you give it yours. If Google holds a key of its own, copies from Google Play and copies from GitHub or F-Droid have different signatures, and Android won't update one with the other: users would have to uninstall (and lose their local data) to switch. So when you enrol in Play App Signing (#72), choose **"Use my own key"** and upload the key made below, so every channel shares one signature. This is a maintainer decision; the rest of this guide works either way.

### 2. Create the key

On your own computer, with the JDK's `keytool` (Android Studio includes one, under `jbr\bin`):

```powershell
keytool -genkeypair -v -keystore mailcrane-release.p12 -storetype PKCS12 -alias mailcrane -keyalg RSA -keysize 4096 -validity 10000 -dname "CN=Mailcrane"
```

It asks for a password. A PKCS12 keystore uses the same password for the store and the key, so `ANDROID_KEYSTORE_PASSWORD` and `ANDROID_KEY_PASSWORD` below are the same value. Use a long random password from a password manager.

**Back it up now.** Losing this file or its password means no more updates for anyone who installed the app: Android only accepts updates signed with the same key. Keep at least two encrypted copies offline (for example an encrypted USB stick and your password manager's file storage), with the password stored separately. Never commit it, email it or put it in a chat.

### 3. Create the `release` environment

GitHub → the repository → **Settings → Environments → New environment**, named `release`:

- **Required reviewers:** the maintainers. Each signing run then waits for one of you to approve it.
- **Deployment branches and tags:** "Selected branches and tags", then add a **tag** rule `v*` and a **branch** rule `main`. Runs from other branches can't reach the secrets. A hotfix tag on a `release/*` branch is still a `v*` tag run, so it needs no other rule: never add a `release/*` branch rule, which would let any push to such a branch reach the key.
- Optional but recommended: a repository ruleset (Settings → Rules → Rulesets) that lets only maintainers create tags matching `v*`.

### 4. Add the secrets to the environment

In the `release` environment, under **Environment secrets** (not repository secrets, which every workflow can read), add:

| Secret | Value |
|---|---|
| `ANDROID_KEYSTORE_BASE64` | the keystore file, base64-encoded |
| `ANDROID_KEYSTORE_PASSWORD` | the keystore password |
| `ANDROID_KEY_ALIAS` | `mailcrane` (the `-alias` above) |
| `ANDROID_KEY_PASSWORD` | the key password (the same as the keystore password for PKCS12) |

With the GitHub CLI, from the folder holding the keystore. The base64 text goes straight from the file to GitHub, and the password prompts don't show what you type:

```powershell
[Convert]::ToBase64String([IO.File]::ReadAllBytes("$PWD\mailcrane-release.p12")) | gh secret set ANDROID_KEYSTORE_BASE64 --env release --repo mailcrane/mailcrane
```

```powershell
gh secret set ANDROID_KEYSTORE_PASSWORD --env release --repo mailcrane/mailcrane
```

```powershell
gh secret set ANDROID_KEY_ALIAS --env release --repo mailcrane/mailcrane --body mailcrane
```

```powershell
gh secret set ANDROID_KEY_PASSWORD --env release --repo mailcrane/mailcrane
```

Or paste them in the web page. Then delete any base64 copy you made; keep only the backed-up keystore.

### 5. Try it

Actions → Release → **Run workflow** on `main`, approve the sign job, and check that its log ends with "Signed and verified." and shows the certificate's SHA-256 digest. Write that digest down: it's the app's public fingerprint, which F-Droid's reproducible-build check and careful users compare against. It's safe to publish.

## Versions and the alpha

The plan the maintainer approved on 29 Nov (#1018), in plain words. Numbers marked **proposed by the fleet** are the fleet's suggestion, not something the maintainer set. The record of the decision is [ADR 0016](decisions/0016-version-scheme-and-trunk-releases.md).

### The short version

- **Version numbers:** every test release is a pre-release of 1.0: `1.0.0-alpha.1`, `1.0.0-alpha.2`, and so on, then `1.0.0-beta.1`, then `1.0.0`. Each one installs over the one before.
- **Branches:** all work goes into `main`, as it does today. A release is a label (a "tag") on a tested point of `main`. There's no long-lived alpha branch.
- **What's in an alpha:** whatever is on `main` when it's tagged. Anything half-finished stays switched off behind a feature flag. For one day before a tag, only fixes go in.
- **Testers:** get a new alpha every week (proposed by the fleet) from the GitHub Releases page, with short notes in plain words.
- **If an alpha is bad:** we don't go back. We ship the next number quickly, with the problem fixed or the change taken out.

### The flow

```
main ──●──●──●──●──●──●──●──●──●──●──●──●──●──▶  (all work lands here, every day)
             │           │              │
           tag         tag            tag
       1.0.0-alpha.1  alpha.2      alpha.3 …  →  beta.1 …  →  1.0.0
             │
             └── release/1.0.0-alpha.1 ──●  ← only if a shipped alpha needs an urgent fix
                 (short-lived, deleted after)    and main isn't ready to tag
```

### The stages

| Stage | Example | Means |
|---|---|---|
| Alpha | `1.0.0-alpha.1`, `-alpha.2` … | For testers who expect rough edges. Features still arrive. |
| Beta | `1.0.0-beta.1` … | Feature-complete; fixes only. A wider group of testers. |
| Release candidate | `1.0.0-rc.1` … | "This could be 1.0": nothing changes unless it's a serious bug. |
| Release | `1.0.0` | The first public version. Then `1.0.1` for fixes, `1.1.0` for new features, and `2.0.0` only for a big change. |

An alpha is a test version **of 1.0**, so it's `1.0.0-alpha.1`, not `0.1.0-alpha.1`.

**Who moves what:** the fleet moves the last number on each tag (`alpha.1` → `alpha.2`). Moving from alpha to beta, and from beta to 1.0, is the maintainer's call: it tells users how ready the app is. The fleet proposes it when the checklist (#917) says so.

**The number Android uses ("versionCode").** Android installs an update only if this hidden number is higher than the installed one. It's worked out from the version automatically (see [Version numbers](#version-numbers)), so nobody types it:

| Version | versionCode |
|---|---|
| 1.0.0-alpha.1 | 1000001 |
| 1.0.0-alpha.2 | 1000002 |
| 1.0.0-beta.1 | 1000041 |
| 1.0.0-rc.1 | 1000071 |
| 1.0.0 | 1000099 |
| 1.0.1 | 1000199 |

There's room for 39 alphas, 29 betas and 28 release candidates per version.

**Nightly test builds** are signed with the development key, never the release key, so a nightly and an alpha can't replace each other on a phone. Once #1072 lands, a nightly shows its base and date, like `1.0.0-alpha.3-nightly.20261130` (proposed by the fleet), so a bug report says exactly what was tested.

### Branches: trunk-based

All work lands on `main` through the merge queue, and a release is a tag on a tested commit of `main`. `release.yml` already refuses a tag that isn't on `main`. With the fleet merging many small changes a day, one line of history is far safer than an alpha branch that has to be merged back at every release.

**The one exception:** a short `release/…` branch for an urgent fix to a shipped alpha when `main` isn't ready to tag. The fix is made on `main` first and copied onto the branch; the branch is tagged, then deleted. This arrives with #1072, which lets `release.yml` accept a tag on a `release/*` branch. The maintainer adds a `release/*` rule to the `release` environment.

### What goes in an alpha

- **No long freeze.** Instead, a **24-hour fixes-only window** before each tag (proposed by the fleet): only `bug` PRs queue. Seats keep opening feature PRs, which queue after the tag. With #1072, auto-queue enforces it through a `release-window` label.
- **Unfinished features ship switched off** behind a feature flag in release builds, as OpenPGP and S/MIME are today (on only in the nightly test build). A feature that isn't done by a tag must be off, never half-visible.
- **A database change (a migration) is never undone.** A bad alpha is fixed by the next alpha, which keeps the new database layout and fixes the code around it.

**The checklist before a tag:**

1. The alpha checklist #917 has nothing open marked "blocks this alpha".
2. CI is green on the commit to tag.
3. QA's regression pass on the emulator: sign in, sync, read, send, search, swipe and settings, at normal and large text and in dark mode. Phone checks use the debug app only.
4. Release notes generated from `docs/changelog.d/` (`scripts/release_notes.py`), then rewritten in plain words for testers by the docs seat.
5. The version and versionCode set by the release PR (`cargo xtask release-check` checks them).
6. The maintainer approves the signing step and publishes the release. Publishing is always the maintainer's.

### Testers

- **Where they get it:** the GitHub Releases page, where each alpha is marked "pre-release". The open-source Obtainium app can watch that page and offer each update. Google Play closed testing can come later (#72).
- **How often:** weekly (proposed by the fleet), plus a fix release within a day if an alpha has a serious bug.
- **Release notes:** a short "What's new / What's fixed / Known problems" list in plain words.
- **Bug reports:** the **Alpha bug report** form on GitHub. It asks for the version (Settings → About shows "Version 1.0.0-alpha.1 (1000001)"), the steps and what happened, and it warns never to paste real emails or addresses. A contact address for testers without a GitHub account is the maintainer's choice, later.
- **Switching between a nightly and an alpha** means uninstalling, which deletes the phone's copy of the mail. The mail stays on the server, but accounts must be added again. The release notes say so.

### If an alpha is bad

Android never installs a lower versionCode, so "rollback" always means a newer version without the problem:

1. Mark the bad release on GitHub as "do not install" (edit its notes), so new testers don't take it.
2. Fix it on `main`, or undo the change there (a revert), and tag the next alpha the same day.
3. If `main` has other unfinished work, use a short `release/…` branch (above).

## Version numbers

Tags are `vMAJOR.MINOR.PATCH`, with an optional pre-release suffix: `v1.0.0-alpha.1`, `v1.0.0-rc.1`, `v1.0.0`. The first tag is `v1.0.0-alpha.1` or later: nightlies before any tag already use code 1000000, so `release-check` refuses anything lower (#1072). In `android/app/build.gradle.kts`:

- `versionName` is the tag without the `v` (`1.0.0-rc.1`).
- `versionCode` is `MAJOR × 1000000 + MINOR × 10000 + PATCH × 100 + STAGE`, so MINOR and PATCH stay below 100. STAGE is N for `alpha.N` (N 1–39), 40 + N for `beta.N` (1–29), 70 + N for `rc.N` (1–28) and 99 for the release: `v1.0.0-alpha.2` → `1000002`, `v1.0.0-rc.1` → `1000071`, `v1.0.0` → `1000099`. Every tag gets its own code, in release order, so phones take each alpha, beta or candidate as an update, and the release replaces them. `cargo xtask release-check` refuses any other pre-release suffix.

`cargo xtask release-check v1.0.0-alpha.1` checks both locally. A tag with Gradle values that don't match fails at once, before the long build.

## Making a release

1. Make a PR that sets `versionName` and `versionCode`, runs `python scripts/release_notes.py <version> --apply --fastlane <versionCode>` (writes `CHANGELOG.md`, removes the used fragments, and writes the store notes), and updates the F-Droid recipe versions in `docs/fdroid.md` if needed. Merge it.
2. Tag that merge commit on `main` and push the tag:

   ```powershell
   git tag -a v1.0.0-alpha.1 -m "Mailcrane 1.0.0-alpha.1"
   ```

   ```powershell
   git push origin v1.0.0-alpha.1
   ```

3. Watch Actions → Release. When the build job has passed, approve the sign job.
4. Open the draft release, read the notes, check that the APK, AAB and `SHA256SUMS` are attached, and publish it. Tags with a `-` are marked as pre-releases.
5. Optional check on your own computer: `sha256sum -c SHA256SUMS`, and `apksigner verify --print-certs mailcrane-1.0.0-alpha.1.apk` shows the digest from step 5 of the setup.

**A hotfix to a shipped alpha** (#1018, #1072), when `main` can't be tagged yet. The hotfix takes the next number after the newest tag (`alpha.4` after `alpha.3`), and `main`'s next release takes the one after that (`alpha.5`), which is also what the nightlies then lead up to.

1. Merge the fix into `main` first, as usual.
2. Make a branch `release/<hotfix version>` from the shipped tag and cherry-pick the fix's commit (`git switch -c release/1.0.0-alpha.4 v1.0.0-alpha.3`, then `git cherry-pick -x <commit>`).
3. On that branch, one commit that only sets `versionName` and `versionCode` for the hotfix and runs `python scripts/release_notes.py <version> --apply --fastlane <versionCode>`, which deletes the fragments the picks brought; the commit may not add or edit one. Push the branch, then tag that commit and push the tag as in step 2 above.
4. Afterwards, a PR on `main` that adds the hotfix's `CHANGELOG.md` section and removes the fragments it used, so `main`'s next release doesn't list the fix again.

The build accepts a tag on a `release/*` branch only when everything on it besides the shipped release is a cherry-pick of a commit on `main` or that version-bump commit. A pick counts when it was made with `git cherry-pick -x`, whose `(cherry picked from commit …)` line names a commit on `main`, (for a merge on `main`, `git cherry-pick -x -m 1`), and every hunk it makes is, byte for byte, one that commit makes, with the same three lines of context. Leaving part of the fix out is fine; a new, changed or moved line isn't, even whitespace or line endings, so a pick that needed adjusting (a resolved conflict) doesn't count, and nor does a change with no lines to compare (a binary file, a mode change, a symlink or an empty file). A hotfix that needs one ships from `main` instead. The branch may have no merge commits. The build runs `scripts/release_tag_check.py` as `main` has it, so a branch can't loosen the check; it does run the tag's own `release.yml`, though, so the `release` environment's required reviewer stays the backstop for a branch that edits the workflow.

If the release job fails, fix the cause on `main` and tag again with a new PATCH, or delete the tag and the draft and push the tag again. Re-running a failed sign job replaces the files on the existing draft and keeps its text.

## Nightly test builds

[.github/workflows/nightly.yml](../.github/workflows/nightly.yml) (#425) makes an unofficial test build of `main` every night at 02:30 UTC, and on **Run workflow** (Actions → Nightly test build). No agent publishes anything: GitHub Actions does it, once you've done the setup below.

1. **check** skips the night if `main` hasn't changed since the newest `test-build-*` release.
2. **build** is the build job of `release.yml`, called with `build_only`: the same `cargo xtask ci --strict` and Gradle release build as a release.
3. **smoke** (no secrets, #2645) installs the build's release APK, signed with a throw-away key, on an emulator, signs in to dev-mail and opens the OpenPGP and S/MIME screens (`android/maestro/release-smoke`, `scripts/ci/maestro-release-smoke.sh`), so an R8 keep rule missing for them shows here and not in the published build. `sign` needs it, so a failure means nothing is published. It runs only on this path: tagged releases never get it.
4. **sign** runs in the `nightly` environment with the **development key** that the earlier test builds used, never the release key. It only downloads the APK, then zipaligns and signs it. Without the secrets it prints "No test build published" and stops.
5. **publish** (no secrets, `main` only) makes a pre-release named `test-build-<YYYYMMDD>-nightly` with the APK, its SHA-256 and the commits since the last test build. It's never a `v*` tag, a normal release or "latest". Then it deletes test builds beyond the newest 7 (`scripts/prune_test_builds.py`, which can only delete `test-build-*` pre-releases; `--dry-run` lists what it would delete).

The APK's `versionName` is the release it leads up to, `<next pre-release>-nightly.<YYYYMMDD>` (`1.0.0-alpha.2-nightly.20261129` after `v1.0.0-alpha.1`; `1.0.0-alpha.1-nightly.…` before any tag), and its `versionCode` is one below that release's, so the codes follow release order (`cargo xtask nightly-version`, #1072). Right after `alpha.N` is tagged, that night's code equals `alpha.N`'s. That doesn't matter: nightlies are signed with the development key, so a release never installs over a nightly or the other way round.

The nightly has the OpenPGP and S/MIME screens on (#2644), so they get tested every day before their QA pass. Every tagged release, F-Droid build and hand-started release without `nightly` keeps them off until #670: `release.yml` passes `-PmailcraneNightlyCryptoUi=true` only on its nightly path, and `build.gradle.kts` refuses that property unless the `versionName` is a nightly's.

A development-key build installs over earlier test builds, not over a store or release version.

### Setup (maintainer, once)

1. **Settings → Environments → New environment**, named `nightly`. Under **Deployment branches and tags**, choose **Selected branches and tags** and add `main`. No required reviewers: that's the point of a nightly. The first run on `main` creates the environment automatically if it doesn't exist, without the branch rule, so add the rule either way.
2. Add these environment secrets for the development keystore (the standard Android debug keystore, alias `androiddebugkey`; QA can tell you which file the earlier test builds used):
   - `NIGHTLY_KEYSTORE_B64`: the keystore file, base64-encoded (`[Convert]::ToBase64String([IO.File]::ReadAllBytes("debug.keystore"))` in PowerShell);
   - `NIGHTLY_KEYSTORE_PASSWORD` and `NIGHTLY_KEY_PASSWORD`: `android` for the standard debug keystore;
   - `NIGHTLY_KEY_ALIAS`: `androiddebugkey`.
3. Start **Run workflow** once on `main` and check that a `test-build-…-nightly` pre-release appears.

To stop nightly builds, disable the workflow (Actions → Nightly test build → ⋯ → Disable workflow) or delete the environment's secrets.

## The fixes-only window

For a few days before an alpha tag (#1018), `main` takes only fixes: the merge queue then refuses any PR without the `bug` label (`scripts/fleet/merge.ps1`; `website` PRs aren't affected). Open the window either way:

- **Label an issue:** put the `release-window` label on the alpha's tracking issue. The window is open while any open issue carries it, so closing the issue or removing the label closes it.
- **Set the variable:** Settings → Secrets and variables → Actions → Variables, `RELEASE_WINDOW` = `1`. Delete it, or set it to `0`, to close the window. The auto-queue workflow reads it.

Dev seats add `bug` to a PR that fixes a bug, so it can still merge while the window is open; the release's version PR carries `release` and merges too. Close the window once the tag is pushed.

## Checklist

- [ ] Version PR merged; `cargo xtask release-check <tag>` passes on `main`
- [ ] Tag pushed from `main`
- [ ] Build job green, sign job approved and green ("Signed and verified.")
- [ ] Certificate digest in the log matches the recorded one
- [ ] Draft release has the APK, AAB, `SHA256SUMS` and readable notes; published
- [ ] Store uploads (Play internal track, F-Droid recipe), once #72 and #71 are set up
