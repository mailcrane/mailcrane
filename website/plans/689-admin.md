# /admin redesign: plan (#689, folds in #660)

Status: decided. The lead's decisions and coach's input (both comments on #845, 03:02 to 03:05) are folded in below; review cleared the security points. Nothing is built yet. The build PR deletes this file.

## What the maintainer gets

One screen that answers "is the fleet healthy, and what's stuck?" in a few seconds. It reads top to bottom: the summary, then what's moving, then history.

```
[Needs Alex 1, 3 h] [needs-lead 2, oldest 40 min] [Blocked over 15 min: 1 conflict, 0 ejected, 0 CI-fail, 1 unqueued]
[Merged today 23 ▁▃▅█▆▂] [Open to merge: median 52 min, p90 3 h] [CI: median 14 min, 4 % fail] [Nightly 11-28] [Data 6 min old]

Pipeline   In progress     | Review           | QA | Merge queue | Merged today
           #840, 2 h       | #836             |    | #803        | #832 #833 ...
           CONFLICT        | cleared at head  |    |             |
Exit criteria  lead wait p90 25 min (target 30)  .  avoidable CI failures 3 % (target 5)  .  waiting over 15 min: 1 (target 0)
Milestones     M0 [##########] 100%   M1 [########--] 80%   ...   Alpha checklist 7/9
Reports        the latest report expanded; older ones grouped by day, "Load older"
Rules          the latest 10 rules; "Show all" with a search
```

## Sections (decided)

| Section | Shows | Source (all public) |
|---|---|---|
| Needs a person (first row) | **Needs Alex** (`needs-human` or `needs-decision`, each with its age), then `needs-lead` with ages, then PRs blocked for over 15 minutes, by reason: conflict, ejected from the queue, CI failing, clean but not queued | labels and `pr-sweep.ps1`'s flags (#687) |
| Top cards (second row) | merged today with a 7-day sparkline; open to merge, median and p90; CI health; the latest nightly; the data's age | REST and GraphQL |
| CI health | median wall time and failure rate of CI runs on main and PRs, `qa-gate` excluded, from **run-level timings only** (job-level timings cost about 300 API calls per build); the first failed step of main's latest red run (rule 82) | the runs list |
| Pipeline board | columns In progress, Review, QA, Merge queue, Merged today. A card: number, title, age, base (main or website), and flags: CONFLICT, CI-FAIL, NO-CI (no `ci-ok` on the head), UNKNOWN, QUEUE-EJECTED, IDLE | `pr-sweep.ps1 -Out json`, see "One decision module" |
| Throughput | merges per hour today and per day for 7 days; open to merge, median and p90 | `createdAt` and `mergedAt` |
| Exit criteria | lead-wait p90, the avoidable and real CI failure rates, conflicts or ejections waiting over 15 minutes, each against its target | the same public data; targets in `website/data/admin-targets.json`, set by the lead |
| Milestones | M0 to M6 progress bars, and the alpha checklist | `website/data/roadmap.json` (already generated at build) |
| Reports | the latest #561 report expanded; the rest grouped by day with "Load older" (#660) | #561 comments by the fleet account only (as today) |
| Rules | the latest 10 rules (number and first sentence), and "Show all" with a search, from the same data file | #474 comments by the fleet account |
| Downloads, release workflow | as today | as today |

**Deferred:** the Seats card, until board sync (#756) is live with data. **Dropped:** the separate "Open fleet pull requests" and "Merged in the last 24 hours" lists; the board covers both.

## Data: built every 30 minutes and on push to main, never committed

`admin-data.json` is generated **in the website build** and deployed with the site, like `roadmap.json` and `nightly.json`. Nothing is committed, so there are no commit storms on `website` (spec, point 1).

- **What runs it:** scheduled workflows run only from the default branch. So a small workflow on **main** runs every 30 minutes and on push to main, and starts `website.yml` on the `website` ref. That dispatcher has one job with `permissions: actions: write` and nothing else, runs no checkout and no repository code, and only calls `gh workflow run website.yml --ref website -f data_only=true`. Its actions are pinned by SHA and it must pass zizmor (#608).
- **No cancelled deploys:** `website.yml` today has `cancel-in-progress: true` in one group per ref, so a scheduled data run could cancel a content deploy from a push to `website`. The change: cancel only on pull requests (`cancel-in-progress: ${{ github.event_name == 'pull_request' }}`). Pushes and dispatches queue in the same group and never race or cancel each other. #844 proposes the same shape to remove roadmap-sync's duplicate build, so I'd do #844 first and reuse it here.
- **Skip when nothing changed:** the build hashes the generator's inputs (the API answers, with timestamps such as "data age" left out) and compares the hash with the one in the deployed `/admin-data.json`. If they match, it skips the upload and deploy steps, so a quiet night doesn't redeploy 48 times. **Only the admin scheduler's runs may skip:** it dispatches `website.yml` with a boolean input `data_only: true`, and the skip step runs only when that input is true. Every other build always deploys: a push to `website`, and other dispatches such as roadmap-sync's (#849), whose inputs (`roadmap.json`, `privacy.md`, the goldens) aren't in the admin hash. `data_only` is a fixed literal in the scheduler, never taken from an event. Even then, it skips only when **the website commit being built equals the deployed one** (`/admin-data.json` records the `website` SHA it was built from) **and** the admin hash matches. GitHub replaces a pending run in a concurrency group with a newer one, so a queued push deploy can be swapped for a `data_only` run, which must then deploy the new content. The hash check runs in the website build, so the dispatcher still runs no code.
- **Cost:** 48 scheduled builds a day at most, most of them stopping after the data step: under 1 hour of runner time a day (coach's estimate for 15 minutes without the skip was about 3 hours). Actions minutes are free for a public repository anyway.
- **Token:** the build's `GITHUB_TOKEN` with `contents: read`, `issues: read`, `pull-requests: read`, `actions: read` and `statuses: read`. Public data only. It can't read the organisation's project board (private) or `gh api user`, which the plan accounts for below.
- **The generator:** `website/scripts/update_admin.py`. It writes only the fields listed in `website/data/admin-schema.json` (spec, point 2):
  - numbers, states, label names, CI step names, run timings, SHAs and timestamps;
  - PR and issue titles (already public on GitHub, and treated as attacker-controlled text);
  - report bodies from #561 and rule lines from #474, by the fleet account only, as the page shows today. The JSON is a public file, so these go through the same schema test: a length limit, and a check that refuses an email address, a token-shaped string or a Synapse message id. If one is found, the build drops that report and says so, rather than publishing it.
  - Never: other bodies or comments, emails, review text, or anything from Synapse, Claude Docs or seat memory. The schema file says so in a comment at the top, so no later change adds such a field.
- **If the generator fails,** the build still deploys, with `"error": "..."` in the JSON, and the page says so. The age card turns amber after 30 minutes and red after 60 (spec, point 4).

## One decision module (rule 72)

The board must never disagree with the lead's sweep. The stage and flag rules (the review status on the head, #690; `ci-ok` on the head; a mergeable UNKNOWN re-queried; a base other than main; drafts and `wip`) live once, in `scripts/fleet/pr-sweep.ps1`. I propose:

1. `pr-sweep.ps1` gains `-Out json`: the rows it already computes, as JSON. It's dev3's script, so this is a small issue for them.
2. The website build runs `pwsh .main/scripts/fleet/pr-sweep.ps1 -Out json -NoBoard` from a read-only sparse checkout of **main's** `scripts/fleet/` only (never the website branch's or a PR's copy), and `update_admin.py` copies its rows into the schema. PowerShell 7 is installed on GitHub's Ubuntu runners.
   - `MERGE_FLEET_ACCOUNT` is set in the workflow's `env` to the fleet account's login, because `gh api user` fails with `GITHUB_TOKEN` and pr-sweep then exits 2 (#831).
   - `-NoBoard` (new, with `-Out json`) skips the `projectV2` part of the query, which `GITHUB_TOKEN` can't read. The Seats card that would need the board is deferred until board sync (#756) has data.

So there's no second copy of the rules in Python or JavaScript. If the lead prefers, phase 1 can ship without the board, and the board follows once `-Out json` exists.

## The page

- **If `pr-sweep.ps1` fails** (for example `FLEET_ACCOUNT` is missing and it exits 2), the board shows that error, never empty columns. A fixture covers it.
- **Rendering:** `admin.js` keeps its rule: every string goes in through `textContent`, never `innerHTML`, titles included (spec, point 3).
- **Loading:** one same-origin `fetch("/admin-data.json")`. No GitHub calls on load.
- **Refresh:** "Refresh" fetches the JSON again. A "Live" toggle keeps today's direct GitHub calls, with the 50-call budget, debounce and limit messages. `api.github.com` stays the only outside origin (#688's check).
- **Charts:** inline SVG from a small local function (a sparkline and bars). No chart library and no third-party scripts.
- **Layout:** light and dark from the site's tokens. On a phone, cards wrap two per row and the board's columns stack.
- **Unchanged:** `noindex`, not linked, not in the sitemap.

## Tests (the spec's oracle)

- `update_admin.py` on **fixture API answers** gives a snapshot JSON (`website/tests/fixtures/admin/`). The fixtures include a PR cleared at its head, one cleared only at an older head, one with a look-alike "cleared" comment and no status, a mergeable UNKNOWN, a website-base PR, and a non-fleet PR.
- **Schema test:** the output has no field outside `admin-schema.json`, and an email and Synapse text planted in the fixtures are absent.
- **DOM test:** `admin.js` renders the fixture JSON under `node --test` with a small local DOM shim (`createElement`, `textContent`, `appendChild`, attributes), not jsdom: a new dependency is the maintainer's call. It includes a title of `<img src=x onerror=alert(1)>`, and the test checks that it appears as text and no `img` element exists.
- The data-age states: fresh, amber, red, and the `error` field.

## Build order (each a PR to `website`, except where noted)

1. #844 on main (one build definition), dev2's lane.
2. A workflow on main that starts the website build every 30 minutes and on push to main, and `website.yml`'s cancel-on-PRs-only change (`area:ci`).
3. `update_admin.py`, the schema, the input-hash skip and the fixture tests, with the needs-a-person row, the top cards, CI health, throughput, exit criteria, milestones, reports (#660) and rules.
4. `pr-sweep.ps1 -Out json -NoBoard` (dev3, after #837), then the pipeline board and the blocked-PR counts that come from it.
5. Delete this plan file.

## Decided (#845)

1. **The rebuild:** one origin, whole-site rebuild, every 30 minutes and on push to main, skipping the deploy when the input hash is unchanged.
2. **The board waits for `pr-sweep.ps1 -Out json`:** one source of the rules, no copying.
3. **Rules:** the latest 10 and "Show all" with a search. Coach's exit-criteria card is added as its own section.
