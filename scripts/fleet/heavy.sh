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
exit "$code"
