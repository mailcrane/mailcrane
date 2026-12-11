# F-Droid

Mailcrane is meant to be on F-Droid, built from source by F-Droid with no proprietary parts (M6-04, issue #71). This page covers what the build already guarantees, what reproducible builds still need, and a draft recipe for the `fdroiddata` merge request. Submitting it and answering the reviewers is a maintainer task.

## What the build guarantees

- **Only free dependencies.** `./gradlew checkFreeDependencies` (run by `cargo xtask ci` and by `./gradlew check`) fails if the release classpath contains Google Play Services, Firebase, ML Kit, Play Core or billing, or a known closed analytics, ads or crash SDK. It fails too if the app's sources contain a prebuilt `.jar`, `.aar`, `.so`, `.dex` or `.apk`. Native code comes only from the Rust core, built from source by `cargo-ndk`, and Java libraries only from Maven Central and Google's Maven repository (AndroidX, Hilt).
- **Free native libraries from Maven.** JNA and rustls-platform-verifier ship native code in their Maven artifacts. Both are open source (JNA: Apache-2.0/LGPL-2.1; rustls-platform-verifier: Apache-2.0/MIT), which F-Droid accepts.
- **Licence notices without proprietary tools.** The in-app "Open-source licences" list (#366) is `assets/licences.json`, built by the `generateLicences` Gradle task. For the Rust crates it uses the committed `android/app/licences/rust-licences.txt`, which `cargo xtask licences` makes with cargo-about and `cargo xtask ci` keeps current. For the Android libraries it reads each release dependency's Maven POM. Third-party data compiled into the core outside any crate (Mozilla's ISPDB, the Public Suffix List, both MPL-2.0) comes from the committed `android/app/licences/bundled-data.toml`, listed with its version and source; `cargo xtask ci` fails when the core compiles in a file (other than Rust source and test fixtures) that the list doesn't cover or a listed version no longer matches the vendored file. No Google `oss-licenses` plugin is involved, F-Droid's build needs no extra tool, and the output depends only on the sources and the pinned dependencies. The build fails if a release library's licence is missing, unknown, or not in `core/deny.toml`'s `allow` list.
- **No Google signing block.** `dependenciesInfo` is off, so AGP doesn't add its encrypted dependency-metadata block, which F-Droid's scanner flags.
- **No git metadata in the APK.** `vcsInfo` is off for release builds. The only trace of git is the short commit hash shown in Settings → About Mailcrane (`BuildConfig.GIT_COMMIT`), which is the same for every checkout of a commit, so it doesn't break reproducibility. A build without git says "unknown" there, so build from a git checkout when comparing.
- **Only the ABIs the core is built for.** `abiFilters` limits the APK to arm64-v8a and x86_64, the targets `cargo-ndk` builds. Before, JNA added armeabi-v7a, armeabi and mips folders, so the app would have installed on 32-bit phones and crashed there.
- **Unsigned release builds work.** `./gradlew assembleRelease` needs no signing secrets: the release build type has no signing config, so it produces an unsigned APK for F-Droid to sign, or to compare with ours. Our signed builds are signed outside Gradle, by the release workflow ([docs/releasing.md](releasing.md)), so this stays true.
- **No anti-features.** No tracking and no ads. The app talks to the user's own mail servers, plus the few calls [ADR 0006](decisions/0006-network-calls-beyond-the-mail-server.md) allows (setup lookups, one-click unsubscribe, the user's UnifiedPush distributor, JMAP push to the user's own server). Sign in with Google (#376) is built and waiting for Google's verification (#44). It uses Google's sign-in servers for the user's own Gmail account. See the open question below.

### Open question: the Google OAuth client ID

Sign in with Google is on in release builds (`GOOGLE_SIGN_IN` in `android/app/build.gradle.kts`), and the app ships Mailcrane's Google OAuth client ID (`mailcrane-core/src/oauth/providers/google.rs`). The question for the F-Droid submission is whether that counts as an anti-feature, most likely `NonFreeNet` (the app relies on a non-free network service). On one side, the service is the user's own mail provider, which the app needs anyway to read Gmail, and an app password still works without it. On the other, the sign-in step depends on Google's servers and on Google accepting this client ID. **Not decided here:** the maintainer settles it with F-Droid when submitting (M6-04), and the recipe below gets the answer.

## Reproducible builds

F-Droid can publish our own signed APK if its build from the same tag produces the same bytes. Done so far:

- Release builds remap the paths Rust would embed (the checkout and the cargo registry) to fixed prefixes (`--remap-path-prefix`, in `cargoNdkBuild`).
- No build time in the APK, and no git data except the commit hash for Settings → About Mailcrane (identical for any checkout of the commit).
- Gradle and every library are pinned (`gradle/wrapper`, `gradle/libs.versions.toml`); Rust crates are pinned by `core/Cargo.lock`.
- The tools that make the native code are pinned too:

| What | Version | Where it's set | Also update |
|---|---|---|---|
| Rust | 1.100.0 | `rust-toolchain.toml` (rustup reads it for every `cargo` run) | `toolchain:` in `.github/workflows/ci.yml` (both jobs); the recipe's `--default-toolchain` |
| Android NDK | 30.0.16248370 | `ndkVersion` in `android/app/build.gradle.kts`; `cargoNdkBuild` passes the same NDK to cargo-ndk | `NDK_VERSION` in `ci.yml`; the recipe's `ndk:`; `android/README.md` |
| cargo-ndk | 4.1.2 | `cargo-ndk@4.1.2` in `ci.yml` | the recipe's `cargo install`; `android/README.md` |

Then build twice on different machines (or once locally and once with `fdroid build`) and compare with `apksigcopier compare`, or `diffoscope` for detail. Record the result in issue #71.

### Updating a pin

Change every place in its row in one PR, so CI, developers and F-Droid keep building with the same tools. After a Rust update, run `cargo xtask ci` and fix any new clippy warnings in the same PR. Developers need nothing more for Rust: rustup installs the new version on the next `cargo` run. For a new NDK they run `sdkmanager "ndk;<version>"`; until they do, Gradle stops and names the missing NDK (or downloads it, where the SDK licences are accepted). On F-Droid a pin change takes effect with the next release's recipe entry, so update the recipe when that release is submitted.

## Draft recipe for fdroiddata

`metadata/app.mailcrane.yml`, to adapt when the merge request is opened. The versions match the pins above; keep them in step.

```yaml
Categories:
  - Email
License: MPL-2.0
AuthorName: Mailcrane contributors
WebSite: https://mailcrane.app
SourceCode: https://github.com/mailcrane/mailcrane
IssueTracker: https://github.com/mailcrane/mailcrane/issues
Changelog: https://github.com/mailcrane/mailcrane/blob/main/CHANGELOG.md

AutoName: Mailcrane

RepoType: git
Repo: https://github.com/mailcrane/mailcrane.git

Builds:
  - versionName: 0.1.0
    versionCode: 10099
    commit: v0.1.0
    subdir: android/app
    sudo:
      - apt-get update
      - apt-get install -y build-essential
    gradle:
      - yes
    srclibs:
      - rustup@1.27.1
    prebuild:
      - $$rustup$$/rustup-init.sh -y --default-toolchain 1.100.0 --profile minimal --target aarch64-linux-android,x86_64-linux-android
      - source $HOME/.cargo/env
      - cargo install cargo-ndk --version 4.1.2 --locked
    ndk: 30.0.16248370
    output: build/outputs/apk/release/app-release-unsigned.apk

AutoUpdateMode: Version
UpdateCheckMode: Tags
CurrentVersion: 0.1.0
CurrentVersionCode: 10099
```

The store listing (title, descriptions, icon, per-version changelogs) is read from `fastlane/metadata/android/en-US/` in this repository; fdroiddata doesn't need a copy.

## Store listing files

- `fastlane/metadata/android/en-US/title.txt`, `short_description.txt` (80 characters at most), `full_description.txt` (4000 at most), `images/icon.png` (512 px, from `design/app-icon/android/playstore-icon-512.png`).
- `changelogs/<versionCode>.txt` (500 characters at most): for each release, `python scripts/release_notes.py <version> --fastlane <versionCode>` writes it from the changelog fragments, with internal ones left out, before `--apply` removes them. The first release's notes were written by hand. The versionCode follows `docs/releasing.md` (`v0.1.0` → `10099`, `v1.0.0-alpha.1` → `1000001`; #1017), and the file must carry the code of the release it describes.
- `images/phoneScreenshots/`: still to add, from a phone or the emulator with test data only. A maintainer task.

## Maintainer steps

1. Tag the first release (see the release process, #70).
2. Add screenshots.
3. Run `fdroid lint` and `fdroid build -v -l app.mailcrane` with the recipe (F-Droid's server tools in Docker), and install the result.
4. Open the merge request to `fdroid/fdroiddata`, and answer the reviewers.
5. Record the reproducibility result in #71.
