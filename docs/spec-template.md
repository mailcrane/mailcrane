# Spec template

Every spec is one issue comment by the fleet account, written by the spec seat or, when it isn't running, by the lead. It opens with the writer's own seat name, like every comment (`**mailbot.spec:**` or `**mailbot.lead:**`), and holds the line `<!-- mailcrane:spec -->` on a line of its own. The marker, not the opening, makes it a spec: the lint, pr-sweep's SPECCED-UNLABELLED and label-ready all use the rule in `scripts/fleet/spec-text.ps1`. A later note without the marker (a drift note, a question) doesn't replace the spec. To decline a spec, the lead posts a comment that opens with `**mailbot.lead:**` and holds the line `<!-- mailcrane:declined -->` on a line of its own: until a new spec with every heading is posted, pr-sweep doesn't list the issue and `label-ready.ps1` refuses it (`-Force` overrides, #3256). Without that marker no decision holds an issue back. A heading must begin its line. The lint counts only comments by the account the running `gh` is logged in as, so run it under the fleet account's login. `scripts/fleet/spec-lint.ps1 -Issue <n>` checks that the headings are there (#732). It checks the shape only. The lead still reads the spec.

Use each heading below, as `##`, bold or a plain line. Keep each section short. Write "none" when a section has nothing to say, so a missing heading always means a forgotten one.

## Goal
One or two sentences: what is wrong or missing, and what is true when it's done.

## Files
The files to change, each with the reason. Name the ones to leave alone.

## Acceptance criteria
A checklist the dev can tick. Each item is something you can see or run, not "works well".

## Tricky inputs
The inputs that will break a lazy fix: empty, huge, hostile, non-ASCII, a second run, the other account.

## Who can forge or replay this input, and what does the user see?
Who can write or resend this input (anyone on a public repository, a mail sender, another app, a stale client), and what the user sees when they do. Required in every spec.

## Which fields does this automation trust, and who can write them?
Only for scripts and workflows (`area:ci`). For each field the script reads, say who can write it. Comment text and PR bodies are written by anyone.

## Same root cause elsewhere (rule 72)
Only for bugs (`bug`). Where else the same mistake could live, and the test for each place.

## Test oracle
How the test knows the result is right. Name the value it compares against, and say where that value comes from (not from the code under test).

## QA recipe
Only for specs labelled `area:android`. Three lines:
- `needs:` the state the check starts from (an account, a message, a setting).
- `destroys:` what it changes for good (a data clear, a removed account), or `none`.
- `adb-testable:` `yes` when adb or Maestro can run it, otherwise `no` and why.

## Test steps
The commands to run and what each should print.

## Emulator
`yes` or `no`. Say `yes` only when the check needs a screen, a sensor or the system's own UI.
