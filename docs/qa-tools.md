# Trusted QA tools

What QA's helper scripts and `qa-flow` steps are for, so QA looks here before asking for a tool. This is an index, not a manual. Each line comes from the script's own `.SYNOPSIS` line. For flags and details read the script's usage header (`Get-Help <script>` or its first lines).

Paths are `<trusted>/qa/<name>.ps1` and `<trusted>/<name>.ps1`, as in [fleet.md](fleet.md#qa). All the `qa/` helpers run on an emulator only, except `phone-sync`, which is for the maintainer's phone. `qa-flow.ps1` and `emu.ps1` refuse a device that is not an emulator too.

**Adding a helper:** add one line here when a file lands in `scripts/fleet/qa/` (or a step in `qa-flow.ps1`). `scripts/fleet/qa-tools-doc.test.ps1` fails when a `qa/` script or a `qa-flow` step is missing from this file.

## Helpers in `qa/`

- `account.ps1`: adds the dev-mail test account to the debug app through the real setup screens (#722). `-Account test2` adds the second IMAP account, and `-Account jmap` adds the JMAP account (#3122).
- `account-signout.ps1`: signs one dev-mail account out of the app from the server's side, and lets it back in with `-Restore` (#3047).
- `clear-data.ps1`: clears the debug app's data (`pm clear`) to get a clean app, for example when stuck on the lock screen (#3062).
- `deliver.ps1`: delivers a PR's `.eml` fixtures, read from the PR's head commit, into dev-mail's mailbox (#2962).
- `dev-mail-folder.ps1`: creates or deletes one dev-mail folder under the exact name given (#2990).
- `dev-mail-move.ps1`: moves the dev-mail messages whose subject holds the text given from one folder to another, on the server (#3104).
- `dev-mail-thread.ps1`: puts N synthetic messages, some unseen, into one thread of the Inbox (#2948).
- `device-state.ps1`: reboots the emulator, forces Doze, reads the app's notification and service state (#3044).
- `fill-storage.ps1`: fills the emulator's /data to a chosen free space, for "storage full" checks (#3246). Run it with `-Undo` before any install and before the session ends: a full /data can stop the app, `adb install` and the dev-mail state, and `teardown.ps1` doesn't remove the filler.
- `foreground.ps1`: asserts the debug app is in the foreground before any tap or text (#722).
- `install-main.ps1`: installs main's newest debug APK, for a device check after a merge (#2884).
- `install-pr.ps1`: installs a PR's debug APK from the CI run for its current head (#722).
- `language.ps1`: sets the debug app's own language and puts it back, for RTL and locale cases (#3034).
- `lock.ps1`: sets or clears the emulator's screen-lock PIN (#2819).
- `logcat.ps1`: dumps the debug app's logcat, and a thread dump with `-ThreadDump`, into QA's capture folder with tokens and passwords redacted (#2982, #2984).
- `mailto.ps1`: opens a generated `mailto:` link in the debug app, for long-link and many-recipient checks (#3070).
- `modes.ps1`: takes one screen's light, dark and font-1.3 screenshots, then restores both settings (#722).
- `navmode.ps1`: switches the emulator between 3-button and gesture navigation and puts the original back (#3070).
- `pgp-fixture.ps1`: puts a throwaway PGP key on the emulator and an encrypted message in dev-mail (#2975, #2777).
- `phone-sync.ps1`: keeps the maintainer's phone on main's newest debug APK (#2688).
- `push-files.ps1`: puts N synthetic files in the emulator's Download folder, or removes them (#2867).
- `share.ps1`: sends an ACTION_SEND or ACTION_SEND_MULTIPLE share to the debug app (#3037).
- `slow-image.ps1`: delivers an HTML message whose remote image never answers until a set time (#2950).
- `teardown.ps1`: ends a QA session: stops the emulator, optionally Gradle, reports free memory (#722).
- `common.ps1`, `device.ps1`: plumbing, dot-sourced by the others, never run.

## `qa-flow.ps1` steps

One flow file, one call (#2016). Each step is for:

- Input: `tap`, `swipe`, `text`, `text-env`, `key`, `clear`, `hide-keyboard`.
- Waits: `sleep`, `wait-text`, `tap-text`, `tap-text-if`.
- Device state: `font` (holds one font scale for the steps after it), `rotate` (portrait or landscape), `kill-app` (process death of the debug app), `relaunch` (start it again after process death, to check restored state).
- Evidence: `shot` (one screenshot), `shots` (light, dark and large text).

## Scripts one level up

- `emu.ps1`: installs a debug APK or runs dev-mail, only on a named emulator and only the debug app id (#1950).
- `qa-batch.ps1`: tests every PR waiting on QA in one emulator session (#1082).
- `qa-pass.ps1`: the only way QA records a pass on a PR head (#762).
- `qa-shots.ps1`: puts QA's screenshots inline on a PR or issue (#915).
- `wake-gate.ps1`: a seat's first step on a wake-up: `NO CHANGE` or `CHANGED: <what>` (#2014), then a `NEXT:` line. A `LATE:` line first is a hint that the last wake-up scheduled no next one (#3257).
- `record-goldens.ps1`: dispatches record-goldens.yml for a branch and prints the run id (#2090).
