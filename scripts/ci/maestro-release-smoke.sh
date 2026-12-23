#!/usr/bin/env bash
# The nightly's smoke check (#2645), run inside nightly.yml's smoke job once the emulator is up: install
# the R8-shrunk release APK the nightly would ship (signed with a throw-away key, see the job), start
# dev-mail (as scripts/ci/maestro-mail.sh does), then run every android/maestro/release-smoke/*.yaml
# flow on its own: each opens one screen that is on only in the nightly (today the OpenPGP and S/MIME
# screens, mailcraneNightlyCryptoUi). A flow gets one retry, no more (the emulator is flaky by nature);
# a crash of the app (crash buffer) fails the flow at once, with no retry, even if a retry would pass;
# a flow that fails twice is named in an error line and fails the job, and then the nightly isn't
# published. A second nightly-only flag adds its flows to that folder; nothing here changes.
#
# The emulator runner hands its `script:` to sh one line at a time, so this is a file of its own.
#
# Usage: bash scripts/ci/maestro-release-smoke.sh <signed apk>   (env: MAIL_USER, MAIL_PASSWORD)
set -euo pipefail

apk="${1:?usage: maestro-release-smoke.sh <signed apk>}"
out="${GITHUB_WORKSPACE:-$PWD}"
log="$out/dev-mail.log"
xtask="core/target/debug/xtask"
app_id="app.mailcrane"
: "${MAIL_USER:?MAIL_USER is not set}"
: "${MAIL_PASSWORD:?MAIL_PASSWORD is not set}"

fail() {
    echo "::error::$1"
    echo "---- dev-mail.log"
    cat "$log" 2>/dev/null || echo "(no log)"
    exit 1
}

adb install -r "$apk"

[ -x "$xtask" ] || fail "$xtask is missing: the job builds it before the emulator starts"
"$xtask" dev-mail --no-build > "$log" 2>&1 &
server=$!
trap 'kill "$server" 2>/dev/null || true' EXIT

up=""
for _ in $(seq 1 60); do
    if ! kill -0 "$server" 2>/dev/null; then
        fail "dev-mail did not open port 1993: it exited first"
    fi
    if (exec 3<>/dev/tcp/127.0.0.1/1993) 2>/dev/null; then
        up=1
        break
    fi
    sleep 2
done
[ -n "$up" ] || fail "dev-mail did not open port 1993 in 120 s"

if ! grep -Eq "installed the CA on|the CA was already installed on|the CA was installed on" "$log"; then
    fail "dev-mail did not install its CA on the emulator (does the image allow adb root?)"
fi

# The app must start again to read a CA installed while it ran.
adb shell am force-stop "$app_id"

shopt -s nullglob
flows=(android/maestro/release-smoke/*.yaml)
[ "${#flows[@]}" -gt 0 ] || fail "no flows in android/maestro/release-smoke"

# A crash of the app in the crash buffer: a Java exception or a native signal, in this app's process.
crashed() {
    local buf
    buf="$(adb logcat -d -b crash 2>/dev/null || true)"
    # Within one entry: "Process: app.mailcrane" for a Java crash, ">>> app.mailcrane <<<" for a native one.
    grep -Eq "Process: ${app_id}[,[:space:]]|>>> ${app_id} <<<" <<< "$buf"
}

failed=()
for flow in "${flows[@]}"; do
    name="$(basename "$flow" .yaml)"
    ok=""
    crash=""
    for attempt in 1 2; do
        echo "---- $name, attempt $attempt"
        adb logcat -c || true
        dir="$out/maestro-release-smoke-debug/$name-$attempt"
        mkdir -p "$dir"
        adb shell am force-stop "$app_id" || true
        passed=""
        if maestro test "$flow" \
            -e "MAIL_USER=$MAIL_USER" -e "MAIL_PASSWORD=$MAIL_PASSWORD" \
            --format junit --output "$out/maestro-release-smoke-$name-$attempt.xml" \
            --debug-output "$dir" --flatten-debug-output; then
            passed=1
        fi
        # The whole logcat, kept for the artifact, pass or fail.
        adb logcat -d > "$dir/logcat.txt" 2>&1 || true
        # A crash fails the flow at once, with no retry, even if the screen then opened or the next
        # attempt would pass: a crash that depends on timing would ship all the same (#2645 review).
        if crashed; then
            echo "---- crash buffer ($name, attempt $attempt)"
            adb logcat -d -b crash 2>&1 | tail -n 80 || true
            crash=1
            break
        fi
        if [ -n "$passed" ]; then
            ok=1
            [ "$attempt" = 1 ] || echo "::warning title=Release smoke needed a retry::$name opened only on its second attempt: look at maestro-release-smoke-debug/$name-1."
            break
        fi
    done
    if [ -n "$crash" ]; then
        echo "::error title=Release smoke crashed::$name: the app crashed in the R8-shrunk nightly build (see the crash buffer above and logcat.txt in maestro-release-smoke-debug/$name-$attempt). A keep rule may be missing."
        failed+=("$name")
    elif [ -z "$ok" ]; then
        echo "::error title=Release smoke failed::$name: the screen did not open in the R8-shrunk nightly build (twice): see maestro-release-smoke-debug/$name-2."
        failed+=("$name")
    fi
done

if [ "${#failed[@]}" -gt 0 ]; then
    echo "Failed screens: ${failed[*]}"
    exit 1
fi
echo "Every nightly-only screen opened: ${#flows[@]} flows."
