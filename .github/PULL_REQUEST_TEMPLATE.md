Closes #
<!-- Fleet PRs need one of these (#1075; auto-ready keeps the PR a draft and merge.ps1 refuses it without): "Closes #n" (or Fixes,
     Resolves); for part of an issue, "Part of #n, remaining: <what's left>" (posted on the issue when this merges) or
     "Part of #n, item N" (ticks that checklist box); with no issue, "No issue: <reason>". -->
Owner: mailbot.<seat>
<!-- Fleet PRs: the seat that opened it (dev1, dev2, dev3, docs...). The project board's Seat comes from this line (#753); people's PRs can drop it. -->
Self-review: done (medium, <n> findings, <m> fixed)
<!-- Fleet PRs: scripts read the line above (scripts/fleet/self-review.pattern; merge.ps1, auto-ready and the
     self-review check), so keep it exactly in this form on a line of its own, and put remarks (kept findings, notes) on
     the next line, never inside the brackets (#1200). "medium" is the /code-review level (#1615, #2015); the
     older form without a level, "Self-review: done (4 findings, 4 fixed)", still passes. Once your /code-review medium of
     the whole diff against origin/main has run and its fixes are committed, fill in the numbers, for example
     "Self-review: done (medium, 4 findings, 4 fixed)", BEFORE you push those fixes: a body edit starts no CI run, so
     auto-ready only sees the line on the next push's green ci-ok. Until the line has numbers, auto-ready keeps the PR a
     draft and merge.ps1 won't queue it (#981, rule 117). Push new code later? Review it again and update the line.
     Exempt: docs-only PRs (every file under docs/, website/, .claude/agents/ or a top-level *.md). -->
Self-check:
- On an error or failed read: <what happens>
- On a double call or a race: <what happens>
- On stale or newer state: <what happens>
- Past a paging limit: <what happens>
- Docs rules touched: <rule or file, found by grepping docs/ and AGENTS.md>
<!-- Fleet code PRs (#2181): answer these five in one line each before you mark the PR ready; they are the questions
     behind the review findings that repeat. Keep the heading and the five keys as they are, a "- " or "* " bullet each.
     An answer says what happens ("n/a: <reason>" is a valid answer, a bare "n/a" or a "<...>" placeholder is not).
     scripts/fleet/pr-body-lint.ps1 checks that the section is there and filled in, not that it is true: review reads it.
     Exempt: docs-only PRs and Renovate's. -->
<!-- Reviewed head (#2182): run scripts/fleet/reviewed-head.ps1 -Pr <n> after the self-review fixes are committed and
     before you push; it writes the line "Reviewed head: <40-hex sha>" from your worktree's HEAD. pr-body-lint.ps1 flags a
     sha that is not the PR head or one of its ancestors, with how many commits came after it. -->
<!-- A PR that closes a bug or flaky issue (label bug or flaky, or flaky in the title) needs one line of its own, in this form, from your run of the new test against the old code (#2091; auto-ready keeps the PR a draft without it, and `scripts/fleet/pr-body-lint.ps1 -Pr <n>` checks it, with the Self-review line and stray closing keywords):
     Fails-without-fix: <test name> failed on <sha7 or main> with <what it showed>
     Leave it out for a feature PR; a line that is empty or starts with < does not count. -->
<!-- For a stacked PR, also add: Builds on #<n> -->
<!-- If other PRs or issues must merge or close first, add a line in exactly this form (no colon), so
     merge.ps1, auto-queue and QA wait for them (#647):
     Depends on #<n>, #<m> -->

## What this changes

<!-- A few sentences: what and why. -->

## How I tested it

<!-- Be honest, and say what you did NOT test. -->

- [ ] `cargo xtask ci` passes locally
- [ ] Tested on a device or emulator: <!-- device, OS version -->
- [ ] Tested against a real provider: <!-- provider name only, never account details -->
- [ ] UI change: screenshots attached (light, dark, large text)

## Path coverage

<!-- Fleet rule 123 (#1077). Required, and checked by CI, when the PR adds a store migration, closes an
     issue whose spec lists "**Paths (rule 123)**", or adds a pub field or pub enum variant to an existing
     type in store, core or ffi (the no-new-field label waives only that last one). One row per path that
     must carry the new field, the last column naming the test that covers it. Delete the section otherwise.

| path | test |
|---|---|
| drafts save/get | drafts::tests::priority_round_trips |
-->

## QA recipe

<!-- Only for a change under android/; delete this section otherwise. QA follows it step by step (#633), so
     make it exact: no guessing how to reach the state under test.
     - Setup: the build (CI's APK), the account or fixture (Load test mail, or dev-mail test@example.org),
       and every step to reach the state under test (for example how to keep a message waking: cut IMAP
       with `adb reverse --remove tcp:1993`, then set its snooze row to to_wake, step 1).
     - One row per case: the steps, then the expected result. Take the cases from the tests you wrote.
     - If no device check is needed (no Compose, layout or resource change), say why, for qa-light.
     - needs, destroys and adb-testable let QA plan a session (#719): checks that need the same state go
       together, and checks that destroy state go last. Examples:
       needs: dev-mail test@example.org account | Load test mail | a waking snooze | none
       destroys: app data (pm clear, or a first-run recipe) | every account (an instrumented run,
         connectedDebugAndroidTest, uninstalls the debug app) | the test account | nothing
       adb-testable: yes (all steps scriptable with adb or Maestro) | partly (the swipe isn't) | no (why)
       For each case that is adb-testable: yes, name its flow file, android/maestro/pr/<pr-number>-<slug>.yaml
       (see android/maestro/pr/README.md); CI runs it with the smoke flows (#736). -->

**needs:**
**destroys:**
**adb-testable:**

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
