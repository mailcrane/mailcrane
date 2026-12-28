#!/usr/bin/env sh
# The light check every dev seat runs before each push (#564, docs/fleet.md):
# ktlint on the Kotlin files the branch changes, and `cargo fmt --check` when
# Rust changed, then clippy on the changed crates through heavy.ps1
# (prepush-clippy.ps1, #908). No Gradle; clippy waits for heavy.ps1's slot
# for at most two minutes, else the push fails, unless
# MAILCRANE_PREPUSH_SKIP_CLIPPY=1 lets it through and records the skip on the
# PR, so review waits for CI's lint job (#2130). Then actionlint
# on the workflow files when one changed and it's on PATH (#1201).
# scripts/fleet/prepush.ps1 is the PowerShell twin.
#
# ktlint is the standalone CLI at the same version as the Gradle plugin's
# (the ktlint block in android/app/build.gradle.kts). `cargo xtask ci` checks
# that the three pins match. It is downloaded once from Maven Central into a
# per-user cache and checked against its SHA-256 before every run.
#
# Last, once every check has passed, when the branch's newest CI run is still queued (#1051, rule 130: a re-push
# cancels that run and queues a new one), it cancels that run itself, waits up to 90 s for
# it to leave the queue and lets the push through; it refuses only a run still queued after
# that wait (#2826). Each auto-cancel is logged to .worktrees/prepush-cancel.log.
# MAILCRANE_PREPUSH_FORCE=1 skips the check, for a fix review asked for; each use is logged (#2291).
#
# Usage: scripts/fleet/prepush.sh [base]   (base defaults to origin/main)
# The git pre-push hook gives it the pushed refs on stdin and sets MAILCRANE_PREPUSH_HOOK=1; then stdin is
# read in full. Otherwise (#1146) stdin is read for at most 2 seconds: a hook installed before #1146 still
# delivers its refs at once, while a run by hand, in the background or by an agent with an open stdin pipe
# that never closes moves on instead of waiting forever.
set -eu

# Rule 130 (#1051): one read of each pushed branch's newest CI run. As the git
# pre-push hook, the branches are the refs git is pushing (on stdin): a tag or
# a branch deletion checks nothing. Run by hand, it's the checked-out branch.
# A run that can't be read (no gh, no network, a detached HEAD) never blocks.
# The same refs give each pushed branch and its commit, with or without
# MAILCRANE_PREPUSH_FORCE, so a clippy skip is marked on what is pushed
# (#2130): prepush-clippy.ps1 gets them as MAILCRANE_PREPUSH_REFS ("<sha>
# <branch>" lines). The check itself is the block at the end, run only when every other check passed; prepush-queue.test.ps1 runs both alone.
pushed=""
if [ "${MAILCRANE_PREPUSH_FORCE:-}" != 1 ]; then
    gh_cmd=${PREPUSH_GH:-gh}
    branches=""
    had_refs=0
    refs=""
    if [ "${MAILCRANE_PREPUSH_HOOK:-}" = 1 ]; then
        refs=$(cat)
    elif [ ! -t 0 ] && command -v timeout >/dev/null 2>&1; then
        refs=$(timeout 2 cat 2>/dev/null || true)
    fi
    if [ -n "$refs" ]; then
        while read -r _lref lsha rref _rsha; do
            [ -n "${rref:-}" ] || continue
            had_refs=1
            case "$lsha" in *[!0]*) ;; *) continue ;; esac
            case "$rref" in
                refs/heads/*)
                    branches="$branches ${rref#refs/heads/}"
                    pushed="$pushed$lsha ${rref#refs/heads/}
"
                    ;;
            esac
        done <<EOF
$refs
EOF
    fi
    if [ "$had_refs" = 0 ]; then
        current=$(git rev-parse --abbrev-ref HEAD 2>/dev/null || true)
        [ -n "$current" ] && [ "$current" != HEAD ] && branches=$current
    fi
else
    echo "prepush: the queued-run check is skipped (MAILCRANE_PREPUSH_FORCE=1)."
    # The same stdin read as above: a hook from before #1146 sends the refs
    # without MAILCRANE_PREPUSH_HOOK. No refs: prepush-clippy.ps1 uses HEAD.
    refs=""
    if [ "${MAILCRANE_PREPUSH_HOOK:-}" = 1 ]; then
        refs=$(cat)
    elif [ ! -t 0 ] && command -v timeout >/dev/null 2>&1; then
        refs=$(timeout 2 cat 2>/dev/null || true)
    fi
    if [ -n "$refs" ]; then
        while read -r _lref lsha rref _rsha; do
            case "$lsha" in *[!0]*) ;; *) continue ;; esac
            case "${rref:-}" in
                refs/heads/*)
                    pushed="$pushed$lsha ${rref#refs/heads/}
"
                    ;;
            esac
        done <<EOF
$refs
EOF
    fi
    # #2291: each forced push leaves one line, "<UTC time> <seat> <branch> <head sha>", in the shared
    # checkout's .worktrees/prepush-force.log (gitignored; the main checkout, so every worktree's lines
    # are in one file for retro.ps1). A tag push or a deletion has no branch: no line. Capped at 1000 lines. A failed write never blocks the push.
    {
        gcd=$(git rev-parse --path-format=absolute --git-common-dir 2>/dev/null) || gcd=""
        case "$gcd" in */.git) logf="${gcd%/.git}/.worktrees/prepush-force.log" ;; *) logf="" ;; esac
        # MAILCRANE_PREPUSH_FORCE_LOG swaps the file (tests that force a push in a throwaway repo).
        [ -z "${MAILCRANE_PREPUSH_FORCE_LOG:-}" ] || logf=$MAILCRANE_PREPUSH_FORCE_LOG
        seat=${DEV_SYNC_SEAT:-$(basename "$(git rev-parse --show-toplevel 2>/dev/null)" 2>/dev/null)}
        seat=$(printf %s "${seat:-unknown}" | tr -c 'A-Za-z0-9._-' '_')
        entries=$pushed
        [ -n "$entries" ] || [ -n "${refs:-}" ] || entries="$(git rev-parse HEAD 2>/dev/null) $(git rev-parse --abbrev-ref HEAD 2>/dev/null)
"
        if [ -n "$logf" ]; then
            mkdir -p "${logf%/*}" && printf '%s' "$entries" | while read -r esha ebranch; do
                [ -n "${esha:-}" ] || continue
                printf '%s %s %s %s\n' "$(date -u +%Y-%m-%dT%H:%M:%SZ)" "$seat" \
                    "$(printf %s "${ebranch:-HEAD}" | tr -c 'A-Za-z0-9._/-' '_')" "$esha" >> "$logf"
            done && tail -n 1000 "$logf" > "$logf.tmp" && mv -f "$logf.tmp" "$logf"
        fi
    } 2>/dev/null || true
fi
if [ -n "$pushed" ]; then
    MAILCRANE_PREPUSH_REFS=$pushed
    export MAILCRANE_PREPUSH_REFS
elif [ -n "${refs:-}" ]; then
    # Refs came in but none is a branch (a tag, a deletion): nothing to mark, not HEAD.
    MAILCRANE_PREPUSH_REFS=none
    export MAILCRANE_PREPUSH_REFS
else
    unset MAILCRANE_PREPUSH_REFS
fi

KTLINT_VERSION=1.5.0
KTLINT_SHA256=a27854622198800f50971a049dcdba38f2105d47e7e7258786c7d28045c5735d
KTLINT_URL="https://repo1.maven.org/maven2/com/pinterest/ktlint/ktlint-cli/$KTLINT_VERSION/ktlint-cli-$KTLINT_VERSION-all.jar"

base=${1:-origin/main}
root=$(git rev-parse --show-toplevel)
cd "$root"

# The branch's changes against the base, plus anything not committed yet:
# changed files and new files git doesn't track yet (#596).
# A failed diff (no merge base: a shallow clone, a stale or missing origin/main) would leave an empty list and
# pass the push unchecked, so it stops here (#1289). It runs on its own: in the pipeline below set -e can't see it.
since_base=$(git diff --name-only --diff-filter=ACMR "$base"...HEAD 2>/dev/null) || {
    echo "prepush: no merge base with $base; fetch it (git fetch origin main) and run again"
    exit 2
}
changed=$( {
    printf '%s\n' "$since_base"
    git diff --name-only --diff-filter=ACMR HEAD
    git ls-files --others --exclude-standard
} | sort -u)

kotlin=$(printf '%s\n' "$changed" | grep -E '^android/.*\.kts?$' | grep -v '/build/' || true)
rust=$(printf '%s\n' "$changed" | grep -E '^core/' || true)
failed=0

if [ -n "$kotlin" ]; then
    cache=${XDG_CACHE_HOME:-$HOME/.cache}/mailcrane
    if [ -n "${LOCALAPPDATA:-}" ]; then cache=$LOCALAPPDATA/mailcrane/tools; fi
    jar=$cache/ktlint-cli-$KTLINT_VERSION-all.jar
    if command -v sha256sum >/dev/null 2>&1; then hasher="sha256sum"; else hasher="shasum -a 256"; fi
    # From stdin, so the output is only the hash (no escaped file name).
    sum() { $hasher < "$1" | cut -d' ' -f1; }
    if [ ! -f "$jar" ] || [ "$(sum "$jar")" != "$KTLINT_SHA256" ]; then
        mkdir -p "$cache"
        echo "prepush: downloading ktlint $KTLINT_VERSION"
        curl -sfL "$KTLINT_URL" -o "$jar.part"
        if [ "$(sum "$jar.part")" != "$KTLINT_SHA256" ]; then
            rm -f "$jar.part"
            echo "prepush: the downloaded ktlint doesn't match its pinned SHA-256; not running it." >&2
            exit 2
        fi
        mv "$jar.part" "$jar"
    fi
    java=java
    if [ -n "${JAVA_HOME:-}" ]; then
        java=$JAVA_HOME/bin/java
    elif ! command -v java >/dev/null 2>&1; then
        # Android Studio's bundled runtime, where most seats have one.
        for candidate in \
            "/c/Program Files/Android/Android Studio/jbr/bin/java.exe" \
            "/Applications/Android Studio.app/Contents/jbr/Contents/Home/bin/java"; do
            if [ -x "$candidate" ]; then java=$candidate; break; fi
        done
    fi
    # shellcheck disable=SC2086 # one path per word: repo paths have no spaces
    if "$java" -jar "$jar" --relative $kotlin; then
        echo "prepush: ktlint ok ($(printf '%s\n' "$kotlin" | wc -l | tr -d ' ') file(s))"
    else
        echo "prepush: ktlint failed. Fix the lines above (or run ktlint --format on them)." >&2
        failed=1
    fi
fi

if [ -n "$rust" ]; then
    if (cd core && cargo fmt --all --check); then
        echo "prepush: cargo fmt ok"
    else
        echo "prepush: cargo fmt failed. Run 'cargo fmt --all' in core/." >&2
        failed=1
    fi
    # Clippy on the changed crates, through heavy.ps1 (#908); not worth its
    # minutes when fmt already failed. heavy.ps1 needs PowerShell. Any non-zero
    # exit fails the push, 4 included: heavy.ps1 busy without
    # MAILCRANE_PREPUSH_SKIP_CLIPPY=1 (#2130).
    if [ "$failed" = 0 ]; then
        ps=""
        if command -v powershell.exe >/dev/null 2>&1; then ps=powershell.exe
        elif command -v pwsh >/dev/null 2>&1; then ps=pwsh; fi
        if [ -n "$ps" ]; then
            "$ps" -NoProfile -ExecutionPolicy Bypass -File "$root/scripts/fleet/prepush-clippy.ps1" -Base "$base" || failed=1
        else
            echo "prepush: clippy skipped: no PowerShell to run heavy.ps1 with. CI runs it."
        fi
    fi
fi

# actionlint on every workflow file when the branch changes a workflow, an
# action or .github/actionlint.yaml, and actionlint is on PATH; otherwise one
# line says CI checks them (#1201, prepush-actionlint.ps1's twin). A deleted
# file leaves nothing new to lint. CI's versions decide (ACTIONLINT_VERSION and
# SHELLCHECK_VERSION in ci.yml): shellcheck runs only at CI's version, and a
# finding blocks the push only from CI's version of actionlint.
count=0
for f in $(printf '%s\n' "$changed" | grep -E '^\.github/(workflows/[^/]+\.ya?ml|actions/.+|actionlint\.yaml)$' || true); do
    if [ -f "$f" ]; then
        count=$((count + 1))
    fi
done
if [ "$count" -gt 0 ]; then
    if command -v actionlint >/dev/null 2>&1; then
        pin() { sed -n "s/^ *$1_VERSION: \"\([^\"]*\)\".*/\1/p" .github/workflows/ci.yml | head -n 1; }
        ver() { "$@" 2>/dev/null | grep -oE '[0-9]+\.[0-9]+\.[0-9]+' | head -n 1; }
        al_pin=$(pin ACTIONLINT)
        sc_pin=$(pin SHELLCHECK)
        al_ver=$(ver actionlint -version)
        # An empty -shellcheck= turns shellcheck off.
        sc_arg="-shellcheck="
        if command -v shellcheck >/dev/null 2>&1; then
            sc_ver=$(ver shellcheck --version)
            if [ -n "$sc_pin" ] && [ "$sc_ver" = "$sc_pin" ]; then
                sc_arg="-shellcheck=$(command -v shellcheck)"
            else
                echo "prepush: shellcheck $sc_ver isn't CI's $sc_pin, so CI checks the run: blocks."
            fi
        fi
        # With no file arguments actionlint lints every workflow in .github/workflows.
        al_code=0
        actionlint -no-color "$sc_arg" || al_code=$?
        if [ "$al_code" = 0 ]; then
            echo "prepush: actionlint ok (every workflow file)"
        # Only exit 1 means findings: 2 (a bad option) and 3 (a fatal error,
        # such as a broken .github/actionlint.yaml) fail in CI too.
        elif [ "$al_code" = 1 ] && { [ -z "$al_pin" ] || [ "$al_ver" != "$al_pin" ]; }; then
            echo "prepush: warning: actionlint $al_ver isn't CI's $al_pin, so its findings above don't block the push; CI's actionlint job decides."
        else
            echo "prepush: actionlint failed (exit $al_code). Fix the findings above; CI's actionlint job would fail the same way." >&2
            failed=1
        fi
    else
        echo "prepush: actionlint isn't on PATH, so CI's actionlint job checks the workflow files ($count changed file(s))."
    fi
fi

# When the branch changes a fleet test or a time file in test-times.d, the shard plan must fit CI's limit (#2092,
# prepush.ps1's twin): only the plan runs, no test. A test with no time file only warns (#2127). The shard count is
# the one ci.yml gives run-fleet-tests.ps1.
fleet_tests=$(printf '%s\n' "$changed" | grep -E '^scripts/fleet/([^/]+\.test\.ps1|test-[^/]+\.ps1|test-times\.d/[^/]+\.json)$' || true)
if [ -n "$fleet_tests" ]; then
    ps=""
    if command -v powershell.exe >/dev/null 2>&1; then ps=powershell.exe
    elif command -v pwsh >/dev/null 2>&1; then ps=pwsh; fi
    if [ -z "$ps" ]; then
        echo "prepush: no PowerShell on PATH, so CI's fleet job checks the fleet test plan."
    else
        shards=$(sed -n 's/.*run-fleet-tests\.ps1.* -Shards \([0-9][0-9]*\).*/\1/p' .github/workflows/ci.yml 2>/dev/null | head -n 1)
        "$ps" -NoProfile -ExecutionPolicy Bypass -File "$(cd "$(dirname "$0")" && pwd)/run-fleet-tests.ps1" -CheckTimes -Dir "$root/scripts/fleet" -Shards "${shards:-5}" || failed=1
    fi
fi
# The fleet tests that belong to the changed scripts/fleet/*.ps1 or *.sh (#1588, prepush.ps1's twin), within a time budget.
fleet_scripts=$(printf '%s\n' "$changed" | grep -E '^scripts/fleet/[^/]+\.(ps1|sh)$' | paste -sd, - || true)
if [ -n "$fleet_scripts" ]; then
    # run-fleet-tests.ps1 needs powershell.exe, cmd.exe and Windows job objects: with only pwsh (Linux, macOS) the tests
    # are left to CI, which is a notice, not a refusal.
    if ! command -v powershell.exe >/dev/null 2>&1; then
        echo "prepush: no powershell.exe on PATH (the fleet test runner is Windows-only), so CI's fleet job runs the fleet tests of the changed scripts."
    else
        # The branch's own copy when it has one (the tests come from its folder too), else this script's.
        fleet_tests="$root/scripts/fleet/prepush-fleet-tests.ps1"
        [ -f "$fleet_tests" ] || fleet_tests="$(cd "$(dirname "$0")" && pwd)/prepush-fleet-tests.ps1"
        powershell.exe -NoProfile -ExecutionPolicy Bypass -File "$fleet_tests" -Dir "$root/scripts/fleet" -Base "$base" -Files "$fleet_scripts" || failed=1
    fi
fi
if [ -z "$kotlin" ] && [ -z "$rust" ]; then
    echo "prepush: no Kotlin or Rust changes against $base"
fi
# Rule 130 (#1051, #2826), last: only when every check above passed, a queued pull_request CI run of each pushed branch
# (origin's tip of it, the run this push would cancel) is cancelled and waited for, at most 90 s with two reads (rule 128).
if [ "${failed:-0}" = 0 ] && [ "${MAILCRANE_PREPUSH_FORCE:-}" != 1 ] && [ -n "${branches:-}" ] && command -v "${gh_cmd:-gh}" >/dev/null 2>&1; then
    for branch in $branches; do
        # Only the run this push replaces (#2826 review): ci.yml's group is ci-<event>-<ref>, so a pull_request run for
        # origin's tip of this branch; never a workflow_dispatch, merge_group or fork run.
        rsha=$(git rev-parse --verify --quiet "refs/remotes/origin/$branch^{commit}" 2>/dev/null || true)
        case "$rsha" in '' | *[!0-9a-f]*) continue ;; esac
        last=$("$gh_cmd" run list --repo mailcrane/mailcrane --workflow ci.yml --branch "$branch" --event pull_request --limit 1 \
            --json status,url,databaseId,headSha --jq '.[0] | "\(.status) \(.url) \(.databaseId) \(.headSha)"' 2>/dev/null || true)
        [ "${last##* }" = "$rsha" ] || continue
        last=${last% *}
        case "${last%% *}" in
            queued | pending | waiting | requested)
                # #2826: the push would cancel this run anyway, so cancel it here, wait (at most
                # MAILCRANE_PREPUSH_CANCEL_WAIT, 90 s) for it to leave the queue, and let the push through.
                # Only a run still queued after that wait refuses it. An unreadable run never blocks.
                qstatus=${last%% *}
                qid=${last##* }
                qurl=${last#* }
                qurl=${qurl% *}
                case "$qid" in
                    '' | *[!0-9]*)
                        echo "prepush: $branch's last CI run is $qstatus but its id can't be read: it can't be cancelled, so the push goes through."
                        continue
                        ;;
                esac
                echo "prepush: $branch's last CI run is still $qstatus ($qurl): cancelling it, the push would anyway (rule 130)."
                if ! "$gh_cmd" run cancel "$qid" --repo mailcrane/mailcrane >/dev/null 2>&1; then
                    # No wait on a run that wasn't cancelled: the push goes through and replaces it as before.
                    echo "prepush: gh run cancel $qid failed: not waiting, the push goes through; retry the push if CI stays queued."
                    continue
                fi
                {
                    gcd=$(git rev-parse --path-format=absolute --git-common-dir 2>/dev/null) || gcd=""
                    case "$gcd" in */.git) clog="${gcd%/.git}/.worktrees/prepush-cancel.log" ;; *) clog="" ;; esac
                    [ -z "${MAILCRANE_PREPUSH_CANCEL_LOG:-}" ] || clog=$MAILCRANE_PREPUSH_CANCEL_LOG
                    cseat=${DEV_SYNC_SEAT:-$(basename "$(git rev-parse --show-toplevel 2>/dev/null)" 2>/dev/null)}
                    cseat=$(printf %s "${cseat:-unknown}" | tr -c 'A-Za-z0-9._-' '_')
                    if [ -n "$clog" ]; then
                        mkdir -p "${clog%/*}" && printf '%s %s %s %s\n' "$(date -u +%Y-%m-%dT%H:%M:%SZ)" "$cseat" \
                            "$(printf %s "$branch" | tr -c 'A-Za-z0-9._/-' '_')" "$qid" >> "$clog" \
                            && tail -n 1000 "$clog" > "$clog.tmp" && mv -f "$clog.tmp" "$clog"
                    fi
                } 2>/dev/null || true
                cwait=${MAILCRANE_PREPUSH_CANCEL_WAIT:-90}
                cpoll=${MAILCRANE_PREPUSH_CANCEL_POLL:-45}
                case "$cwait" in '' | *[!0-9]*) cwait=90 ;; esac
                case "$cpoll" in '' | *[!0-9]* | 0) cpoll=45 ;; esac
                waited=0
                forced=0
                gone=0
                while [ "$waited" -lt "$cwait" ]; do
                    sleep "$cpoll"
                    waited=$((waited + cpoll))
                    if ! now=$("$gh_cmd" run view "$qid" --repo mailcrane/mailcrane --json status --jq .status 2>/dev/null) || [ -z "$now" ]; then
                        echo "prepush: couldn't read run $qid while waiting: the push goes through."
                        gone=1
                        break
                    fi
                    qstatus=$now
                    case "$now" in
                        queued | pending | waiting | requested) ;;
                        *)
                            echo "prepush: run $qid is $now now: the push goes through."
                            gone=1
                            break
                            ;;
                    esac
                    if [ "$forced" = 0 ] && [ $((waited * 3)) -ge "$cwait" ]; then
                        forced=1
                        echo "prepush: run $qid is still $now: force-cancelling it."
                        "$gh_cmd" api -X POST "repos/mailcrane/mailcrane/actions/runs/$qid/force-cancel" >/dev/null 2>&1 || true
                    fi
                done
                if [ "$gone" = 0 ]; then
                    echo "prepush: refused (rule 130): $branch's last CI run is still $qstatus after $cwait s, though cancelled: $qurl"
                    echo "  GitHub hasn't let it go. Try again in a minute, or, for a fix review asked for, push with MAILCRANE_PREPUSH_FORCE=1 git push."
                    exit 1
                fi
                ;;
        esac
    done
fi
exit $failed
