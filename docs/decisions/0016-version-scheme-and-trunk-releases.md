# 16. Version scheme and trunk-based releases

- Status: accepted (the maintainer approved the plan on #1018, 2026-11-29)
- Issue: #1018 (plan), #1073 (this record), #1017 (the versionCode formula), #1072 (release pieces)

## Context

The first alpha was close, and nothing said how versions are numbered, where work goes during a test
phase, or what happens when an alpha is bad. The app said `0.0.0` (code 1). Android installs an update only
when its versionCode is higher, and the old formula gave `alpha.1` and `alpha.2` the same code. Nine fleet
seats merge many small changes a day through the merge queue on `main`.

## Decision

- **Versions:** every test release is a pre-release of 1.0: `1.0.0-alpha.N`, then `1.0.0-beta.N`, then
  `1.0.0-rc.N`, then `1.0.0`. After that: `1.0.1` for fixes, `1.1.0` for features, `2.0.0` for a big change.
- **versionCode** is computed from the tag, never typed: `MAJOR × 1,000,000 + MINOR × 10,000 + PATCH × 100 +
  STAGE`, where STAGE is N for `alpha.N` (1–39), 40 + N for `beta.N` (1–29), 70 + N for `rc.N` (1–28) and
  99 for a release (#1017, `core/xtask/src/release.rs`).
- **Who moves what:** the fleet bumps the last number on each tag. Alpha → beta → 1.0 is the maintainer's
  call.
- **Trunk-based:** all work lands on `main` through the merge queue. A release is a tag on a tested commit of
  `main`. A short-lived `release/…` branch exists only for a hotfix to a shipped alpha while `main` isn't
  taggable; the fix is made on `main` and copied onto it (#1072).
- **Before a tag:** a 24-hour fixes-only window (only `bug` PRs queue), #917 clear, CI green, QA's
  regression pass on the debug app, plain-words release notes from `docs/changelog.d/`, and the maintainer
  approves signing and publishes.
- **Unfinished features ship switched off** behind a feature flag in release builds.
- **Migrations are never undone.** A bad alpha is fixed by the next one, keeping the new database layout.
- **Nightlies** are signed with the development key, a separate track from the release key.

## Why

- **One line of history:** with many small merges a day, an alpha branch would need a large merge back at
  every release, at the worst moment, and fixes made twice. `release.yml` already refuses a tag that isn't
  on `main`, and every seat already targets `main`.
- **`1.0.0-alpha.N`, not `0.1.0-alpha.N`:** an alpha is a test of 1.0, and "0.1.0 final" would mean nothing.
  It's also the version the engine will carry if other apps embed it (#997).
- **A computed versionCode** can't be mistyped, and is always higher for a later release.
- **No rollback:** Android never installs a lower versionCode, and undoing a migration would leave phones
  that already upgraded with a database the older code can't read.
- **Rejected:** working on an `alpha.2` branch and merging into `main` at release (merge conflicts, drift,
  workflow changes, every seat tracking which branch to target); a long feature freeze (the 24-hour
  fixes-only window and feature flags give the same safety without stopping work).

## Consequences

- Half-finished work must be behind a flag before each tag; a feature that isn't done is off, never
  half-visible.
- The lead runs the fixes-only window (with #1072, auto-queue honours a `release-window` label).
- A hotfix needs the `release/*` branch support in `release.yml` and a `release/*` rule in the `release`
  environment (a maintainer step).
- A nightly and an alpha can't replace each other on a phone; switching means reinstalling.
- The scheme leaves room for 39 alphas, 29 betas and 28 release candidates per version.
