# The project boards

Mailcrane has two project boards in the `mailcrane` organisation. They show who is doing what. GitHub's issues and pull requests are the record; the boards only mirror them (#538, #1015).

- **[Mailcrane](https://github.com/orgs/mailcrane/projects/1)**, the **app board**: the app and what it needs. Core, Android, the user docs and the website.
- **Mailcrane fleet**, the **fleet board**: the work that keeps the agent fleet running. CI and workflows, the fleet's scripts, the seats' instructions and `docs/fleet.md`. Find it in the organisation's **Projects** tab.

## What goes where

A script decides, the same way every time (`scripts/fleet/board-route.ps1`):

- **Labelled `area:ci`:** the fleet board, whatever else it's labelled.
- **A pull request:** the fleet board when every file it changes is fleet work (`.github/`, `scripts/fleet/`, `.claude/agents/`, `xtask/`, `docs/fleet.md` and the CI scripts in `scripts/`). Otherwise the app board. Changelog fragments don't count either way.
- **An issue:** the fleet board when it's labelled `fleet` and `area:docs` and is about the fleet's own docs or scripts. Otherwise the app board.

## Nothing to do by hand

The boards keep themselves up to date. `.github/workflows/board-sync.yml` runs every 15 minutes, and when a pull request is merged, closed, reopened, marked ready or turned back into a draft, or an issue is closed or reopened (#1203). A run started by one of those changes writes that item first and stops after 5 writes; the rest waits for the next scheduled run. It:

- puts each issue and pull request on its board, and takes it off the other one;
- sets its **Status** and **Seat** (below);
- sets **Done** when an issue is closed or a pull request is merged or closed. On 29 November, 137 finished items had stayed in Ready or In review, because this used to rely on a project setting that wasn't on;
- moves an open item that was marked Done back to Ready or Backlog.

Each run puts right anything a missed event or a hand edit left wrong.

## Status

| Status | Means |
|---|---|
| Backlog | Known, not ready to start. |
| Ready | Specified and free to take (`agent-ready`). |
| In progress | A seat is working on it: an open draft pull request, or an issue someone took. |
| In review | A pull request is ready for review. |
| QA | A pull request is waiting for QA to check it on the emulator. |
| Done | Closed or merged. |

## Seat

| Seat | Who |
|---|---|
| lead | Runs the fleet: sorts issues, hands out work, merges. |
| dev1 | Writes the code: one issue itself, up to 2 more through sub-agents in the dev2 and dev3 worktrees, all under dev1. |
| dev2, dev3 | Only when started as seats of their own (`start-fleet.ps1 -Seats dev2`); by default they are dev1's sub-agents. |
| review | Reviews every pull request. |
| qa | Checks app changes on the emulator. |
| spec | Writes the specs that make issues ready (the lead's sub-agent by default). |
| docs | Writes the user docs, the website and the fleet's docs (the lead's sub-agent by default). |
| coach | Watches the pipeline and suggests improvements (the lead's daily sub-agent by default). |
| windows | The Windows proof of concept. |
| human | A person, not a seat: you, or a contributor. |

The app board also has **Group** (a batch handed out together), **Phase** (M3 to M8, post-1.0) and **Priority** (P1 to P4). The fleet board has only Status and Seat.

## The views

The three views below are made by `.github/workflows/board-views.yml` (#1063), on both boards, every Monday and on request (Actions, **Board views**, **Run workflow**). It lists each board's views and creates only the ones whose name is missing, through GitHub's REST endpoint for new views, so a run with all three present writes nothing, and a view you changed by hand is never touched. It needs no click from you. The endpoint takes the layout, the filter, the "column by" field and the sort, so nothing is left to set in the browser. A view it can't build (the board lacks the Seat field, say) is reported in the run's log, not made half done.

- **Board**: a board layout, columns by **Status**.
- **By seat**: a board layout, columns by **Seat**, filter `-status:Done`, so only open work shows.
- **Ready queue**: a table, filter `status:Ready`, sorted by **Milestone**.

To change one, change it in the browser: the workflow keeps your version. To have the workflow rebuild one, delete it and run the workflow. To run it from a terminal, `scripts/fleet/board-setup.ps1 -DryRun` says what it would create; without `-DryRun` it needs a sign-in with the `project` scope.

**Hide Done items after 7 days (by hand)**

1. Open the board's **⋯** menu (top right), then **Workflows**.
2. Choose **Auto-archive items**. Set its filter to `is:closed updated:<@today-7d`, then **Save and turn on workflow**.

Archived items aren't deleted: they're listed under the board's **⋯** menu → **Archived items**.

You can turn off the board's older built-in workflows (**Item closed**, **Pull request merged**, **Item reopened**). board-sync does their job now, so leaving them on does no harm either.
