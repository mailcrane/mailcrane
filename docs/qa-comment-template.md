# QA comment template

QA posts its result on a pull request in this layout (#633), so the dev, review and the lead can read it the same way every time, and the coach can read the timings. Copy the block below, fill it in, and delete the lines that don't apply.

The cases come from the PR's **QA recipe** (in its description). Number them the same way. A case the recipe doesn't name, such as something found while testing, goes at the end as "extra".

```markdown
**mailbot.qa:** QA of <short sha>: **passed** | **failed (N of M)** | **light: no device check needed**

**Device and build:** <emulator image or the phone's model>, Android <version> / API <level>; APK from CI run <run id> (`android-debug-apk`) or a local build (say why); account: Load test mail | dev-mail `test@example.org` | <other synthetic fixture>.

| # | Case (from the QA recipe) | Result | Notes |
|---|---|---|---|
| 1 | <case> | ✅ pass / ❌ fail / ⚠️ couldn't test | <what happened, if it isn't what was expected> |
| 2 | <case> | | |
| extra | <anything found outside the recipe> | | |

**Accessibility:** TalkBack labels on what changed: ok | <problems>. Contrast: ok | <problems>. Large text (font 1.3): ok | <problems>.

**Screenshots** (in Synapse `qa`, and under `.worktrees/qa-artifacts/<pr>/`): `<name>-light.png`, `<name>-dark.png`, `<name>-large.png`, …

**Timings:** setup <n> min (APK download, install, account or fixture), scenario <n> min (reaching the state), checks <n> min, writing <n> min.

**Couldn't test:** <what, and why>, or "nothing".
```

Then add the label, `qa-verified` when every case passed, or `qa-light` for a "no device check needed" note (an `android/` change with no Compose, layout or resource change, rule 55). If a case failed, `dev_wake` the owning dev seat with the case numbers.
