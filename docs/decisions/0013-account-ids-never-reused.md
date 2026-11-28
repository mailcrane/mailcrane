# 0013: Account ids are never reused

Status: accepted (2026-11-28, the lead's decision on #518)

## Context
`accounts.id` was a plain `INTEGER PRIMARY KEY`. SQLite gives a new row the highest id plus one, so removing the newest account and adding another gave the new account the removed one's id.

Inside the database that's harmless: removing an account deletes everything that references it. Outside it, a lot is kept by account id:
- the Android app's view models, in the activity's store under keys like `folders-<id>` (#500, #518);
- WorkManager jobs and notification channels;
- per-account preferences;
- later, the Windows client.

With a reused id, all of that can attach a removed account's state to a new one. #500 found the account settings page showing the old account's signature and colour, and saving would have written them into the new account. Manage folders could show, and act on, the old account's folder ids.

## Decision
Account ids are never reused. Migration 0026 rebuilds `accounts` with `INTEGER PRIMARY KEY AUTOINCREMENT`, keeping every row, id and constraint. From then on, SQLite records the highest id ever used (in `sqlite_sequence`) and never hands it out again, even after a delete or a restart.

SQLite can't add `AUTOINCREMENT` to an existing table, so the migration rebuilds it, following SQLite's documented procedure. Sixteen tables reference `accounts` with `ON DELETE CASCADE`, so it runs with foreign keys off, or dropping the old table would empty them. The migration runner supports that for a migration whose first line is `-- migrate: foreign_keys off`: it turns the keys off around the migration's transaction, runs `PRAGMA foreign_key_check` before committing (rolling back if anything is broken), and turns them back on.

## Why
The core decides (AGENTS.md §9). Fixing the id at its source covers every consumer, now and later, without each one having to remember to.

The options not taken (#518):
- **A per-opening view-model store for each screen**, as #492 did for account pages. It fixes only the screens that use it, and a store that lives with the activity (the folder drawer) shouldn't be per-opening.
- **A per-account generation token in each key.** It fixes only the screens that remember to add it, and nothing outside the app's view models.

#492's page-scoped stores stay. They're still right for pages that should start fresh on every opening.

## Consequences
- An account's id is a stable identity for as long as the database exists. Anything keyed by it can't be confused with a later account.
- Ids grow and leave gaps after removals; nothing relies on them being dense.
- `AUTOINCREMENT` costs a little on insert, which is irrelevant for a table of a few accounts.
- Ids reused before this migration can't be told apart afterwards: the migration keeps the ids as they were.
- An id removed before the upgrade isn't recorded anywhere: removing an account deletes everything that names it, so the highest id ever used can't be recovered. The migration starts the counter 1000 past the highest id left, so such an id isn't handed out again unless more than 1000 accounts above it were removed before the upgrade. That's a margin, not a guarantee. After the upgrade, it is a guarantee.
- A later migration that rebuilds a referenced table can use the same `foreign_keys off` mode.
