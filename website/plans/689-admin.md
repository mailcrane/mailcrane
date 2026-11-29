# /admin redesign: plan (#689, folds in #660)

Status: plan for review and coach. Nothing is built yet. The build PR deletes this file.

## What the maintainer gets

One screen that answers "is the fleet healthy, and what's stuck?" in a few seconds. It reads top to bottom: the summary, then what's moving, then history.

```
[Merged today 23 ▁▃▅█▆▂] [Open PRs 9, 2 flagged] [CI on main: green] [QA queue 1] [Nightly 11-28] [Data 6 min old]

Pipeline   In progress     | Review           | QA | Merge queue | Merged today
           #840 dev2, 2 h  | #836             |    | #803        | #832 #833 ...
           CONFLICT        | cleared at head  |    |             |
Milestones M0 [##########] 100%   M1 [########--] 80%   ...   Alpha checklist 7/9
Seats      dev1 #838 . dev2 #840 . dev3 - . docs #689 . qa -
Reports    the latest report expanded; older ones grouped by day, "Load older"
Rules      #474: 103 rules; 6 added in the last 7 days
```

## Sections (the final set I propose)

| Section | Shows | Source (all public) |
|---|---|---|
| Top cards | merged today (with a 7-day sparkline), open PRs (flagged count), `ci-ok` on main's latest commit (the first failed step when red, rule 82), the QA queue (`needs-qa` with no pass on the head), the latest nightly, and the data's age | REST and GraphQL |
| Pipeline board | columns In progress, Review, QA, Merge queue, Merged today. A card: number, title, owner seat, age, base (main or website), and flags: CONFLICT, CI-FAIL, NO-CI (no `ci-ok` on the head), UNKNOWN, QUEUE-EJECTED, IDLE | the same rules as `pr-sweep.ps1` (#687), see "One decision module" |
| Throughput | merges per hour today and per day for 7 days | `mergedAt` |
| Milestones | M0 to M6 progress bars, and the alpha checklist | `website/data/roadmap.json` (already generated at build) |
| Seats | who holds which PR or issue | the seat named in the fleet account's own `/claim` and signed comments (`**mailbot.<seat>:**`), the same Owner rule as the rebase fan-out (rule 96: only the fleet account, never an outsider's text). Not the project board (private, see below); never Synapse |
| Reports | the latest #561 report expanded; the rest grouped by day with "Load older" (#660) | #561 comments by the fleet account only (as today) |
| Rules ledger | the rule count and the latest five rules (number and first sentence) | #474 comments by the fleet account |
| Downloads, release workflow | as today | as today |

Dropped from today's page: the separate "Open fleet pull requests" and "Merged in the last 24 hours" lists. The board covers both.

## Data: built every 15 minutes, never committed

`admin-data.json` is generated **in the website build** and deployed with the site, like `roadmap.json` and `nightly.json`. Nothing is committed, so there are no commit storms on `website` (spec, point 1).

- **What runs it:** scheduled workflows run only from the default branch. So a small workflow on **main** runs every 15 minutes and on push to main, and starts `website.yml` on the `website` ref. That dispatcher has one job with `permissions: actions: write` and nothing else, runs no checkout and no repository code, and only calls `gh workflow run website.yml --ref website`. Its actions are pinned by SHA and it must pass zizmor (#608).
- **No cancelled deploys:** `website.yml` today has `cancel-in-progress: true` in one group per ref, so a data run started every 15 minutes could cancel a content deploy from a push to `website`. The change: cancel only on pull requests (`cancel-in-progress: ${{ github.event_name == 'pull_request' }}`). Pushes and dispatches queue in the same group and never race or cancel each other. #844 proposes the same shape to remove roadmap-sync's duplicate build, so I'd do #844 first and reuse it here.
- **Cost:** about 96 builds a day of about 2 minutes each. Actions minutes are free for a public repository.
- **Token:** the build's `GITHUB_TOKEN` with `contents: read`, `issues: read`, `pull-requests: read`, `actions: read` and `statuses: read`. Public data only. It can't read the organisation's project board (private) or `gh api user`, which the plan accounts for below.
- **The generator:** `website/scripts/update_admin.py`. It writes only the fields listed in `website/data/admin-schema.json` (spec, point 2):
  - numbers, states, label names, seat names from the board field, CI step names, SHAs and timestamps;
  - PR and issue titles (already public on GitHub, and treated as attacker-controlled text);
  - report bodies from #561 and rule lines from #474, by the fleet account only, as the page shows today. The JSON is a public file, so these go through the same schema test: a length limit, and a check that refuses an email address, a token-shaped string or a Synapse message id. If one is found, the build drops that report and says so, rather than publishing it.
  - Never: other bodies or comments, emails, review text, or anything from Synapse.
- **If the generator fails,** the build still deploys, with `"error": "..."` in the JSON, and the page says so. The age card turns amber after 30 minutes and red after 60 (spec, point 4).

## One decision module (rule 72)

The board must never disagree with the lead's sweep. The stage and flag rules (the review status on the head, #690; `ci-ok` on the head; a mergeable UNKNOWN re-queried; a base other than main; drafts and `wip`) live once, in `scripts/fleet/pr-sweep.ps1`. I propose:

1. `pr-sweep.ps1` gains `-Out json`: the rows it already computes, as JSON. It's dev3's script, so this is a small issue for them.
2. The website build runs `pwsh .main/scripts/fleet/pr-sweep.ps1 -Out json -NoBoard` from a read-only sparse checkout of **main's** `scripts/fleet/` only (never the website branch's or a PR's copy), and `update_admin.py` copies its rows into the schema. PowerShell 7 is installed on GitHub's Ubuntu runners.
   - `MERGE_FLEET_ACCOUNT` is set in the workflow's `env` to the fleet account's login, because `gh api user` fails with `GITHUB_TOKEN` and pr-sweep then exits 2 (#831).
   - `-NoBoard` (new, with `-Out json`) skips the `projectV2` part of the query, which `GITHUB_TOKEN` can't read. A Projects-read app token would need a new secret, which is the maintainer's call; the seats come from the fleet account's comments instead.

So there's no second copy of the rules in Python or JavaScript. If the lead prefers, phase 1 can ship without the board, and the board follows once `-Out json` exists.

## The page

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
2. A workflow on main that starts the website build every 15 minutes and on push to main, and `website.yml`'s cancel-on-PRs-only change (`area:ci`).
3. `update_admin.py`, the schema and the fixture tests, with the top cards, milestones, reports (#660) and the rules ledger.
4. `pr-sweep.ps1 -Out json -NoBoard` (dev3), then the pipeline board, the seats and throughput.
5. Delete this plan file.

## Questions for the lead

1. Is a 15-minute rebuild of the whole site acceptable? The alternative is an `admin-data` branch force-pushed with one commit, which the page reads from raw.githubusercontent.com, a second outside origin. I recommend the rebuild: one origin, and the data is always as fresh as the site.
2. May the board wait for `pr-sweep.ps1 -Out json -NoBoard`, rather than copying its rules?
3. The rules ledger: are the latest five rules enough, or do you want the full list with a search?
