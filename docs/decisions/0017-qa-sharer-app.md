# 0017: A separate debug-only app sends QA's multi-file shares

Status: accepted
Date: 2026-12-26

## Context

QA has to check how the app takes a share of many files: the notice for files left out (#2852), a link over 1,024 characters, a file over the 35 MB limit, a provider that stops answering for over two minutes (#2855), a share without the read grant. A real app shares an `ACTION_SEND_MULTIPLE` whose `EXTRA_STREAM` is an `ArrayList<Uri>`, with the links in its `ClipData` and `FLAG_GRANT_READ_URI_PERMISSION`. `adb shell am` can only put strings in an extra (`--esal`), so the app reads none of the files: the cases couldn't be checked on the emulator, and two PRs waited in QA (#3070).

A sender inside the debug app doesn't work either. The app refuses a link whose provider belongs to its own package or UID (`AttachmentReader.mayRead`, so a share can't make it read its own private files), and a grant to its own UID means nothing. Only another app, with its own UID, shares the way a real one does.

The maintainer delegated the choice to the fleet lead, who chose this on 2026-12-26 (#3070).

## Decision

- A second Gradle module, `android/qa-sharer`: the app `app.mailcrane.qasharer`, with its own UID, signed with the shared debug key (ADR 0011). It has no screen and no launcher icon, and no run-time dependency beyond the Android SDK.
- `SendActivity` is exported only to callers holding `android.permission.DUMP` (the adb shell has it; ordinary apps can't get it). It reads a few Int extras (how many links, how many long, how many nulls, the file size, the stall, whether to grant), refuses anything else, and shares to `app.mailcrane.debug` only, with a real `ArrayList<Uri>`, every link in the `ClipData` and the read grant. It catches and logs a failed `startActivity`.
- `FilesProvider` is not exported (`grantUriPermissions` only) and serves made-up text files of the size asked for, after the stall asked for (up to 180 s). The caps (200 links, 20 long, 20 nulls) keep one share under about 250 KB, well inside the 1 MB Binder buffer.
- `scripts/fleet/qa/share.ps1 -Links` starts it from the adb shell; `scripts/fleet/qa/install-pr.ps1 -Sharer` installs it from CI's `android-qa-sharer-apk` artifact. QA installs it on the emulator only, like the debug app.
- **It is never released.** The module has no release variant (`androidComponents.beforeVariants` disables it), so `assembleRelease` and `bundleRelease` (release.yml) make nothing for it; F-Droid's recipe builds `android/app` alone (docs/fdroid.md); the app doesn't depend on it.

## Why

- A separate UID is the only way the app treats the links as another app's, so the checks cover the same path a real share takes: the grant check, `mayRead`, the system opening the provider.
- The DUMP guard lets the adb shell start it (the shell holds DUMP) while other apps on the device can't: DUMP is a signature and privileged permission, which an ordinary app is never granted.
- Made-up files from a provider need nothing pushed to the device and can be any size, stall on demand, or have links past the app's length limit.

Options we didn't pick:

- **A sender inside the debug app:** its links are its own, which `mayRead` refuses, and a grant to itself is not a real grant.
- **A third-party sharing app on the emulator:** not reproducible, can't stall or make long links, and not a free-software build we control.
- **Instrumented tests only:** they don't let QA look at the notice, rotate, or check light, dark and large text on the device.

## Consequences

- QA can check the multi-file share cases on the emulator, reproducibly, from a script.
- One more module to keep building: CI's debug build compiles it and runs its unit tests. It uses the same compile and target SDK as the app.
- Its APK must be installed once per emulator (and again when it changes) with `install-pr.ps1 -Sharer`.
- Anything added to the module must stay debug-only; a release variant for it would need a new decision.
