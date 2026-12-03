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

## Setting up the views (once, by hand)

GitHub can't create or change a board's views through its API, so these steps are by hand, in a web browser, signed in as an organisation owner. Do them on **each** board. This page describes where to click in words; there are no screenshots.

**1. "Board": columns by Status**

1. Open the board. Click the first view's tab name (often "View 1"), then **Rename** in its menu, and type `Board`.
2. Open the view's menu (the **▾** next to its name). Under **Layout**, choose **Board**.
3. In the same menu, under **Column by**, choose **Status**.
4. Click **Save** (top right of the view).

**2. "By seat": columns by Seat**

1. Click **+ New view** (next to the view tabs).
2. Open its menu. Under **Layout**, choose **Board**, not Table, so each seat gets a column.
3. Under **Column by**, choose **Seat**.
4. In the filter bar at the top, type `-status:Done`, so only open work shows.
5. Rename the view `By seat`, then click **Save**.

**3. "Ready queue": what can be started next**

1. Click **+ New view**. Leave the layout as **Table**.
2. In the filter bar, type `status:Ready`.
3. Open the view's menu, choose **Sort by**, and pick **Milestone**.
4. Rename the view `Ready queue`, then click **Save**.

**4. Hide Done items after 7 days**

1. Open the board's **⋯** menu (top right), then **Workflows**.
2. Choose **Auto-archive items**. Set its filter to `is:closed updated:<@today-7d`, then **Save and turn on workflow**.

Archived items aren't deleted: they're listed under the board's **⋯** menu → **Archived items**.

You can turn off the board's older built-in workflows (**Item closed**, **Pull request merged**, **Item reopened**). board-sync does their job now, so leaving them on does no harm either.
