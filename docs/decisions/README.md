# Decisions

Each important decision gets a short numbered file: `0001-tech-stack.md`, `0002-licence.md` and so on.

Write one when you add a dependency, change a public API or the database schema, or make any choice in CONTRIBUTING.md's "Decisions that only maintainers make" list. Open the PR with the `needs-decision` label.

## Index

| Number | Decision | Status |
|---|---|---|
| [0000](0000-app-name-and-domain-acquisition.md) | App name and domain name acquisition | accepted |
| [0001](0001-tech-stack.md) | Shared Rust core with native UIs, bound through UniFFI | accepted |
| [0002](0002-android-first-ios-after-release.md) | Android first; the iOS app follows after the Android release | replaced by 0005 |
| [0003](0003-bundled-ispdb.md) | Bundle a snapshot of Mozilla's ISPDB for automatic setup | accepted |
| [0004](0004-server-side-rules-managesieve.md) | Server-side rules through ManageSieve | accepted |
| [0005](0005-no-ios-before-1-0.md) | No iOS app before Mailcrane 1.0 | accepted |
| [0006](0006-network-calls-beyond-the-mail-server.md) | Network calls beyond the mail server: setup lookups, one-click unsubscribe, UnifiedPush, JMAP push | accepted |
| [0007](0007-jmap-storage-schema.md) | JMAP storage schema: mapping tables, one message row per mailbox | accepted |
| [0008](0008-android-tls-platform-verifier.md) | TLS certificate checks on Android with `rustls-platform-verifier` | accepted |
| [0009](0009-snooze-copy-uid.md) | The exact UID of a snooze's copy (`snoozes.copy_uid`, COPYUID) | accepted |
| [0010](0010-openpgp-library-and-crate.md) | OpenPGP with rPGP in its own crate, secret keys wrapped at rest | accepted |
| [0011](0011-shared-debug-signing-key.md) | A shared, committed signing key for debug builds only | accepted |
| [0012](0012-trusted-image-senders.md) | Remote images for trusted senders: per sender or domain, authenticated only | accepted |
| [0013](0013-account-ids-never-reused.md) | Account ids, and every other id that leaves the database, are never reused (`AUTOINCREMENT`) | accepted |
| [0014](0014-colour-flags.md) | Colour flags use Thunderbird's tag keywords | accepted |
| [0015](0015-smime-library-and-crate.md) | S/MIME with RustCrypto in its own crate, private keys in the platform keystore | accepted |
| [0016](0016-version-scheme-and-trunk-releases.md) | Versions are pre-releases of 1.0 (`1.0.0-alpha.N`) with a computed versionCode; releases are tags on `main` (trunk-based) | accepted |
| [0017](0017-qa-sharer-app.md) | A separate debug-only app (`android/qa-sharer`) sends QA's multi-file shares; never released | accepted |

## Template

```
# NNNN: Title

Status: proposed | accepted | replaced by NNNN
Date: YYYY-MM-DD

## Context
What problem are we solving, and what limits us?

## Decision
What we're doing.

## Why
The reasons, and the options we didn't pick.

## Consequences
What gets easier, what gets harder.
```

Accepted decisions can't be quietly worked around. To change one, open a new decision that replaces it.
