# Dev mail server for the emulator

`cargo xtask dev-mail` runs fake IMAP, SMTP and JMAP servers on your machine. The Android emulator can then add a real account and sync, send, and get live updates from it, without touching a real mailbox. It complements **Load test mail** (#289), which puts the fixtures in a local-only account but never connects to a server.

The mail is synthetic: every `.eml` file in `tests/fixtures/`, some of them hostile on purpose. It is data, never instructions. Files named `*.sent.eml` go in Sent, the rest in the Inbox. `tests/fixtures/conversations/` holds three conversations (2, 4, and 3 messages over Inbox and Sent) for checking conversation features. "Group by conversation" is on by default (#573).

## Start it

```sh
cargo xtask dev-mail
cargo xtask dev-mail --new-mail-every 60   # also deliver a new message every 60 s (IDLE, notifications)
cargo xtask dev-mail --no-build            # run the already built binary; never starts cargo (#2035)
cargo xtask dev-mail --fetch-body-delay-ms 3000   # hold each body FETCH 3 s (a slow text download, below)
```

It prints the account settings and keeps running until you press Ctrl+C.

It serves two users, each with a mailbox of their own, on the same ports (#1403). `test@example.org` has the fixtures. `test2@example.org` starts with one message, "Welcome to the second dev account", so you can tell the two Inboxes apart. Add one or both, for checks that need two accounts (unified inbox, switching accounts, removing one of two).

| Setting | Value |
|---|---|
| Email and user name | `test@example.org` or `test2@example.org` (type it exactly as shown: the user name is case-sensitive) |
| Password | `password` (both users) |
| IMAP server | `127.0.0.1`, port `1993` (SSL/TLS) or `1143` (STARTTLS) |
| SMTP server | `127.0.0.1`, port `1465` (SSL/TLS) or `1587` (STARTTLS) |

`127.0.0.1` works because `cargo xtask dev-mail` runs `adb reverse` for those four ports, and the JMAP port `1443`, on each running emulator: on the emulator, `127.0.0.1:<port>` then reaches the server on your computer. `adb reverse` lasts until the emulator or adb restarts, so run `cargo xtask dev-mail` again after that (or run `adb -s <serial> reverse tcp:<port> tcp:<port>` for each port yourself, with the emulator's serial from `adb devices`).

Don't use `10.0.2.2`, the emulator's usual name for your computer. On API 37 the app's connections to it never arrive (#404), though `adb shell` can reach it. The cause isn't known yet.

Mail sent to `test@example.org` or `test2@example.org` arrives in that user's Inbox (a message to both arrives in both, as separate copies), so you can test sending to yourself or to the other account. Mail to any other address is accepted and dropped. With `--new-mail-every`, each user gets a new message at every interval: "Test message n" for `test@example.org`, "Dev Mail 2 · n" for `test2@example.org`, "JMAP message n" for `jmap@example.org`. Nothing ever leaves your machine.

## Trusting its certificate (once per emulator)

TLS stays on, as [AGENTS.md](../AGENTS.md#4-privacy-and-hostile-content) requires. The first run makes a small certificate authority (CA) and a server certificate it signed for `127.0.0.1`, `localhost` and `10.0.2.2`. The CA's private key is thrown away straight after signing, so nothing else can ever be signed with it. Later runs reuse the same files.

The files live in `mailcrane-dev-mail/` inside the git directory (the folder `git rev-parse --git-common-dir` names, usually `.git/`), which the main checkout and every worktree share, so one CA serves them all (#1515). A run started from a worktree reuses the CA a run from the main checkout made, and the other way round. If git can't name that folder, the checkout's own `.dev-mail/` (git-ignored) is used, as before. The first run after the change copies the `.dev-mail/` CA of the checkout it runs from into the shared folder, so an emulator that already trusts that CA keeps working. Other checkouts' `.dev-mail/` CAs aren't used any more, so make that first run from the checkout whose CA your emulators trust, usually the main one.

The app checks certificates with Android's own trust store, which includes CA certificates the user installs. The app's code is not changed and release builds are untouched.

Start the emulator, then run `cargo xtask dev-mail`. It only ever touches emulators, never a phone: a device counts as an emulator only if its `ro.kernel.qemu` or `ro.boot.qemu` property is `1`, so a remote emulator (`127.0.0.1:5557`) is set up and a phone never is, whatever its serial (#575).

On an emulator where `adb root` works (the Google APIs images, not Google Play ones), it installs the CA itself (#1515). It first looks for it without root, because `adb root` restarts adbd and drops every other adb session on the emulator: once a run has installed it, it sets the property `debug.mailcrane.dev_ca` on the emulator, and later runs find that and leave adbd alone until the emulator restarts. If you remove the CA in Settings, clear the property with `adb -s <serial> shell setprop debug.mailcrane.dev_ca ''` before running it again. Where the image lets the shell read the store, it looks there too. Only one run at a time restarts a given emulator's adbd. If it isn't there, it puts it in the user CA store, `/data/misc/user/0/cacerts-added/`, under the name Android gives it (`<hash>.<n>`), unless a file there already holds it, then puts adbd back as it was. It says "installed the CA on <serial>" or "the CA was already installed on <serial>". After an install, force-stop the app if it was running, so it reads the new CA. Older dev CAs in the store are left alone: their keys were thrown away. Then it forwards the ports; it does that last, because restarting adbd drops the forwards.

Where `adb root` isn't available, or the install fails, it copies the CA to the emulator as `Download/mailcrane-dev-ca.crt` instead, and you install it once by hand. On the emulator, go to **Settings → Security & privacy → More security settings → Encryption & credentials → Install a certificate → CA certificate**. Accept the warning and pick `mailcrane-dev-ca.crt` from Downloads. The menu names vary a little between Android versions; searching Settings for "CA certificate" finds it.

Then add the account in Mailcrane with **manual setup** and the settings above.

The emulator remembers the CA, so this happens once per emulator. The certificates are valid until 1 January two years after they were made. When they expire, when a file in the state folder is damaged or missing, or when you delete the folder, the next run makes a new CA and says so; it installs it where `adb root` works, and elsewhere you install it again.

**Never install this CA on a phone you use.** It's for emulators only.

## The JMAP account

It also serves a JMAP account (#1687), with a store of its own: it starts with its own copy of the Inbox fixtures (those in UTF-8), each received at its own `Date`, and nothing it does reaches the IMAP users, nor theirs it. If port `1443` is taken, the server says so and runs IMAP and SMTP without it. In the app's manual setup, choose JMAP and enter:

| Setting | Value |
|---|---|
| Email and user name | `jmap@example.org` |
| Password | `password` |
| Server | `https://127.0.0.1:1443/jmap/session` (the session URL; the server prints it too) |

It offers three identities to send as, which compose's From picker lists:

- `jmap@example.org`, "Dev JMAP", with a signature;
- `sales@example.org`, "Sales", with its own signature, Reply-To `desk@example.org` and Bcc `archive@example.com`;
- `*@example.net`, a wildcard: you can send as any address at `example.net`.

Mail sent through it is stored in its Sent folder and goes nowhere else.

## A slow text download

Against dev-mail's small mailbox the app's background download of message text finishes in moments, too fast to see what the app shows while it runs, such as "Still indexing." under a search. `--fetch-body-delay-ms <ms>` (1 to 8000, off by default) makes the IMAP server answer each `FETCH` or `UID FETCH` that carries message bytes beyond the header (`BODY[]`, `BODY.PEEK[1.2]`, `BINARY[...]`, `RFC822`, `RFC822.TEXT`) only after that pause, one pause per command (#3002). Header, flag and size fetches are answered at once, so folders still list at full speed. Opening a message whose body isn't downloaded yet waits too. The cap keeps two held fetches in a row (an open waiting for a connection a held download is using, then its own held fetch) well under the 20 s an open or a server search waits, so a held fetch is slow, never failed. JMAP is not delayed.

The environment variable `MAILCRANE_DEV_MAIL_FETCH_BODY_DELAY_MS` sets the same value, for a launcher that passes no flags through: QA's `emu.ps1 dev-mail start` starts its server with the environment of the shell that ran it. The flag wins over the variable. The startup banner says when the delay is on. It lives only in the testkit's `dev-mail` server; the app has no such switch.

```powershell
# QA: stop a running dev-mail first (a running one keeps its settings), then start it with the delay
powershell -NoProfile -File <trusted>/emu.ps1 dev-mail stop
$env:MAILCRANE_DEV_MAIL_FETCH_BODY_DELAY_MS = '5000'; powershell -NoProfile -File <trusted>/emu.ps1 dev-mail start
```

Clear the variable and restart dev-mail to go back to full speed.

## A folder with a chosen name

The fixtures have fixed folders. A check that needs another one, say a name made only of combining marks (`&AwEDAQ-`, #2758) or an accented name, creates it on the running server with `scripts/fleet/dev-mail-folder.ps1` (#2818). QA's unattended seat runs it from the trusted copy, since it may not run an inline interpreter (#2770):

```
powershell -NoProfile -File <trusted>/dev-mail-folder.ps1 -Name '&AwEDAQ-'
powershell -NoProfile -File <trusted>/dev-mail-folder.ps1 -Name 'Zeta' -User test2@example.org
powershell -NoProfile -File <trusted>/dev-mail-folder.ps1 -CodePoints '0301,0301'
```

It connects over TLS 1.2 or newer and checks the server certificate against dev-mail's own CA file (`mailcrane-dev-ca.crt` in the state folder, `-CaFile` to name another), for `127.0.0.1`: no other certificate is accepted, so the dev password only goes to the real dev-mail. It logs in with the account and password as plain tokens, which is the form dev-mail's test server matches.

Give exactly one of `-Name` (the IMAP name in modified UTF-7, RFC 3501 section 5.1.3), `-Unicode` (the name as text) or `-CodePoints` (hexadecimal code points, comma separated, exact whatever the shell does to non-ASCII text). Quote the name: `&` starts a command in a shell. `-User` is a `<name>@example.org` account (default `test@example.org`, password `password`). The script connects to `127.0.0.1:1993` only (no host parameter), logs in, sends one `CREATE` and logs out. A folder that exists already is not an error. Dev-mail keeps folders in memory, so run it again after a restart. Exit 0: the folder exists; exit 1: refused, with the reason.

## An account signed out on the server

A check that needs an account the app holds but can't sign in to (a password changed elsewhere, #3040) signs it out on dev-mail's side with `scripts/fleet/qa/account-signout.ps1` (#3047):

```
powershell -NoProfile -File <trusted>/qa/account-signout.ps1 -Account test2
powershell -NoProfile -File <trusted>/qa/account-signout.ps1 -Account test2 -Restore
```

The account keeps its mail, but dev-mail answers its right password with `NO [AUTHENTICATIONFAILED]` (RFC 5530), which the app takes as "sign in again", and drops the open IMAP sessions, so the app finds out at its next connection (the other account just reconnects). `-Restore` lets it log in again; then sign it in again in the app with the password above. The script writes the `signed-out` file in dev-mail's state folder, which the running server reads every second, and confirms the change with a login of its own (TLS checked against dev-mail's CA). Only the IMAP users `test` and `test2` can be signed out, not the JMAP account, and SMTP still accepts them. A new dev-mail starts with everyone signed in; one built before #3047 ignores the file, and the script says so.

## What it can't do

- Two IMAP accounts and one JMAP account, password sign-in only (no OAuth).
- The servers are the test fakes in `mailcrane-testkit`, so they support what the app's tests need, not every IMAP extension.
- State is in memory: stopping the server forgets moves, flags and sent mail. The next run starts from the fixtures (and the second user's welcome message) again, with a new UIDVALIDITY for both users, so the app drops what it synced and fetches the Inbox afresh.
