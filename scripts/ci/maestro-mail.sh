#!/usr/bin/env bash
# The Maestro flows that need a mail server (#2252), run inside maestro.yml's
# flows-mail job once the emulator is up: install the APK, start dev-mail (built
# before the emulator, `xtask dev-mail --no-build`), which installs its CA on the
# emulator and runs `adb reverse` for its ports, wait for it, then run the flows
# listed in maestro-flows-mail.txt with the account from the step's env.
#
# The emulator runner hands its `script:` to sh one line at a time, so this is a
# file of its own. Everything it writes goes to $GITHUB_WORKSPACE, which the
# job uploads pass or fail.
#
# Usage: bash scripts/ci/maestro-mail.sh   (env: MAIL_USER, MAIL_PASSWORD)
set -euo pipefail

out="${GITHUB_WORKSPACE:-$PWD}"
log="$out/dev-mail.log"
xtask="core/target/debug/xtask"
: "${MAIL_USER:?MAIL_USER is not set}"
: "${MAIL_PASSWORD:?MAIL_PASSWORD is not set}"

fail() {
    echo "::error::$1"
    echo "---- dev-mail.log"
    cat "$log" 2>/dev/null || echo "(no log)"
    exit 1
}

adb install -r android/app/build/outputs/apk/debug/app-debug.apk

[ -x "$xtask" ] || fail "$xtask is missing: the job builds it before the emulator starts"
"$xtask" dev-mail --no-build > "$log" 2>&1 &
server=$!
# Stopped when the flows end, pass or fail; the runner kills the emulator after.
trap 'kill "$server" 2>/dev/null || true' EXIT

# Ready once IMAP's SSL port listens: the CA install and `adb reverse` come
# before the server starts (core/xtask/src/devmail.rs), so they are done too.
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

# Without the CA in the emulator's store the sign-in fails on TLS: say that here,
# not in a flow's timeout. A Google Play image has no `adb root`, so no install.
if ! grep -Eq "installed the CA on|the CA was already installed on|the CA was installed on" "$log"; then
    fail "dev-mail did not install its CA on the emulator (does the image allow adb root?)"
fi
grep -E "^dev-mail: .*CA" "$log" || true

# The app must start again to read a CA installed while it ran; the flows'
# clearState launch does that too.
adb shell am force-stop app.mailcrane.debug

# The paths in the list passed scripts/maestro_flows.py's fixed pattern, so the
# unquoted expansion splits only between them.
# shellcheck disable=SC2046
maestro test $(cat "$out/maestro-flows-mail.txt") \
    -e "MAIL_USER=$MAIL_USER" -e "MAIL_PASSWORD=$MAIL_PASSWORD" \
    --format junit --output "$out/maestro-mail-report.xml" \
    --debug-output "$out/maestro-mail-debug" --flatten-debug-output
