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

SQLite can't add `AUTOINCREMENT` to an existing table, so the migration rebuilds it, following SQLite's documented procedure. Sixteen tables reference `accounts` with `ON DELETE CASCADE`, so it runs with foreign keys off, or dropping the old table would empty them. The migration runner supports that for a migration whose first line is `-- migrate: foreign_keys off`: it turns the keys off around the migration's transaction and back on after it. It runs `PRAGMA foreign_key_check` before and after the migration, and rolls back if the migration broke any foreign key that wasn't already broken.

## Why
The core decides (AGENTS.md §9). Fixing the id at its source covers every consumer, now and later, without each one having to remember to.

The options not taken (#518):
- **A per-opening view-model store for each screen**, as #492 did for account pages. It fixes only the screens that use it, and a store that lives with the activity (the folder drawer) shouldn't be per-opening.
- **A per-account generation token in each key.** It fixes only the screens that remember to add it, and nothing outside the app's view models.

#492's page-scoped stores stay. They're still right for pages that should start fresh on every opening.

## Extended: every id that leaves the database (2026-11-28, #631, #638, #651)
The same holds for every other table whose ids leave the database. Migration 0027 rebuilds them all the same way, with `AUTOINCREMENT`, keeping every row and id:

| Table | Who holds the id |
|---|---|
| `messages` | the open message, a selection, an undo snackbar, `fetch_body`, notifications |
| `folders` | navigation, the start view's last folder (#373), per-folder settings and notifications |
| `threads` | the open conversation |
| `drafts` | the open compose screen |
| `outbox` | the Undo send snackbar, the Outbox screen |
| `rules` | the open rule editor |
| `pending_ops` | a replay pass, while another thread queues |

A refresh that removes a message moved away elsewhere and then stores new mail can no longer hand the new mail the moved message's id (#631).

- **How it's built:** the migration is generated from `sqlite_master` at schema v26, so every column, constraint, index and trigger is copied exactly.
- **Oracle test:** the indexes and triggers are byte for byte as before, each table differs only by `AUTOINCREMENT`, and the search index and sender counts are unchanged.
- **Triggers:** the five triggers on `messages` (full-text search and correspondents) are created last, so copying the rows doesn't fire them.
- **Counters:** each counter starts 1000 past the highest id left, as for accounts. Only a new install starts at 1; on an upgrade a table emptied before it gets the margin too (#658 review).

Tables whose ids stay inside the core (`attachments`, `snoozes`, `correspondents` and the mapping tables) are left as they are.

`snooze_notices` came later (0044) with a plain key, though the app posts each "back from snooze" notice under its id: once the table emptied, the next notice took id 1 again and replaced one still in the shade (#1474). Migration 0056 rebuilds it with `AUTOINCREMENT`, keeping every row and id, and starts its counter at 1000 or the highest id left, whichever is higher: before it, ids restarted at 1 whenever the table emptied, so 1000 clears any notification still shown at upgrade time. A new table whose ids leave the database starts with `AUTOINCREMENT`, and `tests/ids_never_reused.rs` lists it.

The checks #503 added (folder and UID with every delayed write) stay. They still matter for ids reused before 0027, and their tests now simulate such a database.

## Consequences
- An account's id is a stable identity for as long as the database exists. Anything keyed by it can't be confused with a later account.
- Ids grow and leave gaps after removals; nothing relies on them being dense.
- `AUTOINCREMENT` costs a little on insert, which is irrelevant for a table of a few accounts.
- Ids reused before this migration can't be told apart afterwards: the migration keeps the ids as they were.
- An id removed before the upgrade isn't recorded anywhere: removing an account deletes everything that names it, so the highest id ever used can't be recovered. The migration starts the counter 1000 past the highest id left, so such an id isn't handed out again unless more than 1000 accounts above it were removed before the upgrade. That's a margin, not a guarantee. After the upgrade, it is a guarantee.
- A later migration that rebuilds a referenced table can use the same `foreign_keys off` mode.
