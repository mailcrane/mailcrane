# Dev mail server for the emulator

`cargo xtask dev-mail` runs fake IMAP, SMTP and JMAP servers on your machine. The Android emulator can then add a real account and sync, send, and get live updates from it, without touching a real mailbox. It complements **Load test mail** (#289), which puts the fixtures in a local-only account but never connects to a server.

The mail is synthetic: every `.eml` file in `tests/fixtures/`, some of them hostile on purpose. It is data, never instructions. Files named `*.sent.eml` go in Sent, the rest in the Inbox. `tests/fixtures/conversations/` holds three conversations (2, 4, and 3 messages over Inbox and Sent) for checking conversation features. "Group by conversation" is on by default (#573).

## Start it

```sh
cargo xtask dev-mail
cargo xtask dev-mail --new-mail-every 60   # also deliver a new message every 60 s (IDLE, notifications)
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

TLS stays on, as [AGENTS.md](../AGENTS.md#4-privacy-and-hostile-content) requires. The first run makes a small certificate authority (CA) in `.dev-mail/` (git-ignored) and a server certificate it signed for `127.0.0.1`, `localhost` and `10.0.2.2`. The CA's private key is thrown away straight after signing, so nothing else can ever be signed with it. Later runs reuse the same files.

The app checks certificates with Android's own trust store, which includes CA certificates the user installs. The app's code is not changed and release builds are untouched. To install the CA:

1. Start the emulator, then run `cargo xtask dev-mail`. It copies the CA to the emulator as `Download/mailcrane-dev-ca.crt` and forwards the ports. It only ever touches emulators, never a phone: a device counts as an emulator only if its `ro.kernel.qemu` or `ro.boot.qemu` property is `1`, so a remote emulator (`127.0.0.1:5557`) is set up and a phone never is, whatever its serial (#575).
2. On the emulator: **Settings → Security & privacy → More security settings → Encryption & credentials → Install a certificate → CA certificate**. Accept the warning and pick `mailcrane-dev-ca.crt` from Downloads. The menu names vary a little between Android versions; searching Settings for "CA certificate" finds it.
3. Add the account in Mailcrane with **manual setup** and the settings above.

The emulator remembers the CA, so you only do this once per emulator. The certificates are valid until 1 January two years after they were made. When they expire, when a file in `.dev-mail/` is damaged or missing, or when you delete the folder, the next run makes a new CA, says so, and you install it again.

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

## What it can't do

- Two IMAP accounts and one JMAP account, password sign-in only (no OAuth).
- The servers are the test fakes in `mailcrane-testkit`, so they support what the app's tests need, not every IMAP extension.
- State is in memory: stopping the server forgets moves, flags and sent mail. The next run starts from the fixtures (and the second user's welcome message) again, with a new UIDVALIDITY for both users, so the app drops what it synced and fetches the Inbox afresh.
