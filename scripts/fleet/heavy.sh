#!/usr/bin/env sh
# Runs heavy commands (Gradle, or cargo build/test/clippy/xtask ci): two cargo jobs, or one other job, at a time
# on this machine (#602, #1539). The Git Bash twin of scripts/fleet/heavy.ps1: on
# Windows it hands over to heavy.ps1, so both share the same machine-wide
# mutexes; elsewhere it takes one flock (no second slot, no memory floor) and sets the same thread limits:
# CARGO_BUILD_JOBS=4 and --max-workers=2 after a gradlew command, unless set (#1971). See heavy.ps1 for details.
#
# Usage: scripts/fleet/heavy.sh ./gradlew ktlintCheck
set -eu

if [ "$#" -eq 0 ]; then
    echo "usage: scripts/fleet/heavy.sh <command...>" >&2
    exit 2
fi

here=$(cd "$(dirname "$0")" && pwd)
if command -v powershell.exe >/dev/null 2>&1; then
    script=$here/heavy.ps1
    if command -v cygpath >/dev/null 2>&1; then script=$(cygpath -w "$script"); fi
    exec powershell.exe -NoProfile -ExecutionPolicy Bypass -File "$script" "$@"
fi

lock=${XDG_RUNTIME_DIR:-/tmp}/mailcrane-heavy-job.lock
started_s=$(date +%s)
started_iso=$(date -u +%Y-%m-%dT%H:%M:%SZ)
exec 9>"$lock"
if ! flock -n 9; then
    echo "heavy: waiting for another run"
    flock 9
fi

export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-4}"
case "$1" in
    *gradlew|*gradlew.bat)
        case " $* ${GRADLE_OPTS:-} ${JAVA_OPTS:-} " in
            *--max-workers*|*org.gradle.workers.max*) ;;
            *) set -- "$@" --max-workers=2 ;;
        esac
        ;;
esac

held_s=$(date +%s)
code=0
"$@" || code=$?

for arg in "$@"; do
    case "$arg" in
        *gradlew*)
            # Daemons keep their memory after the build (rule 52).
            "$arg" --stop >/dev/null 2>&1 || true
            break
            ;;
    esac
done

# The heavy-job log (#737), as heavy.ps1 writes it: a class, never the command line; the memory columns stay
# empty here (no sampler). Written while the flock is still held, so rows never interleave.
heavy_class() {
    # As heavy.ps1's Get-HeavyCommandClass: for Gradle, the task words after the gradlew word (flags left out,
    # case ignored), in the same order of checks.
    tasks= seen=
    for w in "$@"; do
        if [ -n "$seen" ]; then
            case "$w" in -*) ;; *) tasks="$tasks $w" ;; esac
        else
            case "$w" in *gradlew*) seen=1 ;; esac
        fi
    done
    if [ -n "$seen" ]; then
        case "$(printf %s "$tasks" | tr 'A-Z' 'a-z')" in
            *roborazzi*) echo gradle-roborazzi ;;
            *connected*) echo gradle-connected ;;
            *lint*|*detekt*) echo gradle-lint ;;
            *assemble*|*bundle*) echo gradle-assemble ;;
            *test*) echo gradle-test ;;
            *build*|*compile*) echo gradle-assemble ;;
            *) echo other ;;
        esac
        return
    fi
    case "$1" in
        cargo|cargo.exe|*/cargo|*/cargo.exe)
            shift
            while [ "$#" -gt 0 ]; do
                case "$1" in -*|+*) shift ;; *) break ;; esac
            done
            case "${1:-}" in
                test|nextest|t) echo cargo-test ;;
                clippy) echo cargo-clippy ;;
                build|b|check|c|doc|bench|run|r) echo cargo-build ;;
                xtask) echo cargo-xtask ;;
                *) echo other ;;
            esac ;;
        *) echo other ;;
    esac
}
{
    log=${MAILCRANE_HEAVY_LOG_FILE:-}
    if [ -z "$log" ]; then
        common=$(git -C "$here" rev-parse --path-format=absolute --git-common-dir 2>/dev/null) || common=
        if [ -n "$common" ]; then log=$(dirname "$common")/.worktrees/heavy-log.csv; fi
    fi
    if [ -n "$log" ]; then
        mkdir -p "$(dirname "$log")"
        max=${MAILCRANE_HEAVY_LOG_MAX_BYTES:-5242880}
        if [ -f "$log" ] && [ "$(wc -c <"$log")" -ge "$max" ]; then mv -f "$log" "${log%.csv}.1.csv"; fi
        if [ ! -f "$log" ]; then
            echo "started_utc,seat,command_class,queue_wait_s,run_s,exit,peak_java_mb,free_mb_start,free_mb_min,outcome" >"$log"
        fi
        end_s=$(date +%s)
        seat=$(printf %s "${DEV_SYNC_SEAT:-$(basename "$PWD")}" | tr -c 'A-Za-z0-9._\n-' _)
        outcome=ok
        if [ "$code" -ne 0 ]; then outcome=failed; fi
        printf '%s,%s,%s,%s,%s,%s,,,,%s\n' "$started_iso" "$seat" "$(heavy_class "$@")" \
            "$((held_s - started_s))" "$((end_s - held_s))" "$code" "$outcome" >>"$log"
    fi
} || echo "heavy: couldn't write the heavy log row" >&2
exit "$code"
