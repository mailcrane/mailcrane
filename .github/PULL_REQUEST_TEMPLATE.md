Closes #
Owner: mailbot.<seat>
<!-- Fleet PRs: the seat that opened it (dev1, dev2, dev3, docs...). The project board's Seat comes from this line (#753); people's PRs can drop it. -->
<!-- For a stacked PR, also add: Builds on #<n> -->

## What this changes

<!-- A few sentences: what and why. -->

## How I tested it

<!-- Be honest, and say what you did NOT test. -->

- [ ] `cargo xtask ci` passes locally
- [ ] Tested on a device or emulator: <!-- device, OS version -->
- [ ] Tested against a real provider: <!-- provider name only, never account details -->
- [ ] UI change: screenshots attached (light, dark, large text)

## QA recipe

<!-- Only for a change under android/; delete this section otherwise. QA follows it step by step (#633), so
     make it exact: no guessing how to reach the state under test.
     - Setup: the build (CI's APK), the account or fixture (Load test mail, or dev-mail test@example.org),
       and every step to reach the state under test (for example how to keep a message waking: cut IMAP
       with `adb reverse --remove tcp:1993`, then set its snooze row to to_wake, step 1).
     - One row per case: the steps, then the expected result. Take the cases from the tests you wrote.
     - If no device check is needed (no Compose, layout or resource change), say why, for qa-light. -->

**Setup:**

| # | Steps | Expected |
|---|---|---|
| 1 |  |  |

## AI use

- [ ] AI-assisted. Tool and model: <!-- e.g. Claude Code (Claude Opus 5.5) -->
- [ ] I have read the whole diff myself

## Checklist

- [ ] No real email addresses, messages, passwords, tokens or keys anywhere
- [ ] No message content or credentials logged
- [ ] Changelog fragment added in `docs/changelog.d/`
- [ ] New user-visible text is in the strings files
- [ ] Touches sign-in, credentials, TLS, encryption or the sanitiser → labelled `security`
