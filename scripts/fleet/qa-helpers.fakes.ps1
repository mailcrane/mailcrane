<#
.SYNOPSIS
The shared setup of the QA helper tests (#3095): a fake adb, gh and gradlew in a temp folder, the Run, Check and
CheckRun helpers, and Complete-QaTest. Dot-sourced by each scripts/fleet/qa-helpers-*.test.ps1; it is not a test
itself (its name has no .test.ps1), so the fleet runner never starts it on its own.

.DESCRIPTION
qa-helpers.test.ps1 became five files so each part finishes well inside the runner's per-file limit. Every part
dot-sources this file, which makes its own temp folder (qa-helpers-test-<pid>), so the parts can run in parallel or
in any order, and sets up everything its checks need.
#>
# A seat or hook may export GIT_DIR and the like; clear them before the git init below (#2392).
. (Join-Path $PSScriptRoot 'git-clean-env.ps1')
$null = Clear-GitEnv
$qa = Join-Path $PSScriptRoot 'qa'
$dir = Join-Path ([IO.Path]::GetTempPath()) "qa-helpers-test-$PID"
New-Item -ItemType Directory -Force $dir | Out-Null
$failed = 0
function Check([bool] $ok, [string] $what) {
    if ($ok) { Write-Output "ok   $what" } else { Write-Output "FAIL $what"; $script:failed++ }
}
function CheckRun($Run, [bool] $ok, [string] $what) {
    Check $ok $what
    if (-not $ok) { Write-Output "     exit $($Run.Code)"; Write-Output "     out: $($Run.Out)"; Write-Output "     log: $($Run.Log)" }
}

# Fake adb: logs each call. FAKE_PHONE=1 answers like a phone (no qemu property). FAKE_FOCUS is the focused
# window line (default: the debug app). FAKE_NIGHT0 and FAKE_SCALE0 are the original night mode and font
# scale. FAKE_PULL_FAIL=n fails the n-th `pull`. FAKE_INSTALL_FAIL=1 fails the install. FAKE_OFFLINE=1 makes
# get-state fail as for a device that is gone. FAKE_NOTICE=1 adds a stray line before the night and font reads. FAKE_FAIL is a regex: a call (without `-s <serial>`) that
# matches it prints an error and exits 1.
Set-Content -LiteralPath (Join-Path $dir 'adb.ps1') -Encoding utf8 -Value @'
$all = $args -join ' '
Add-Content -LiteralPath $env:FAKE_LOG -Value "adb $all"
$rest = @($args | Select-Object -Skip 2)
$j = $rest -join ' '
if ($env:FAKE_FAIL -and ($(if ($args[0] -eq '-s') { $j } else { $all })) -match $env:FAKE_FAIL) { 'error: fake failure'; exit 1 }
if ($args[0] -eq 'disconnect') { "disconnected $($args[1])" }
elseif ($rest[0] -eq 'get-state') { if ($env:FAKE_OFFLINE) { 'error: device offline'; exit 1 } else { 'device' } }
elseif ($j -eq 'shell getprop ro.kernel.qemu') { if ($env:FAKE_PHONE) { '' } else { '1' } }
elseif ($j -eq 'shell getprop ro.boot.qemu') { '' }
elseif ($j -eq 'shell dumpsys window') {
    if ($env:FAKE_FOCUS) { "  mCurrentFocus=$($env:FAKE_FOCUS)" } else { '  mCurrentFocus=Window{1a2b u0 app.mailcrane.debug/app.mailcrane.MainActivity}' }
}
elseif ($env:FAKE_OLD_ERR0 -and $j -match 'set-pin --old') { "Error: old credential doesn't match"; exit 0 }
elseif ($env:FAKE_CLEAR_NOPIN -and $j -match 'locksettings clear') { 'Old password: no password is set'; exit 1 }
elseif ($j -eq 'shell locksettings verify --old 1234') {
    # FAKE_VERIFY: ok (default, the AOSP success line), nomatch (exit 1 and the mismatch line), nomatch0 (the mismatch line with exit 0), silent (exit 0, no text), noisy (success line between warnings, CRLF).
    $plain = (Get-Content -LiteralPath $env:FAKE_LOG) -contains 'adb -s 127.0.0.1:5557 shell locksettings set-pin 1234'
    switch ($env:FAKE_VERIFY) {
        'afterplain' { if ($plain) { 'Lock credential verified successfully' } else { "Old password '1234' didn't match"; exit 1 } }
        'nomatch' { "Old password '1234' didn't match"; exit 1 }
        'nomatch0' { "Old password '1234' didn't match" }
        'silent' { }
        'noisyerr' { 'error: stray warning, fail to flush'; 'Lock credential verified successfully' }
        'offline' { 'error: device offline'; exit 1 }
        'noisy' { "WARNING: linker: stray`r"; "Lock credential verified successfully`r"; "note: trailing`r" }
        default { 'Lock credential verified successfully' }
    }
}
elseif ($j -eq 'shell cmd uimode night') { if ($env:FAKE_NOTICE) { 'note: a stray line' }; "Night mode: $(if ($env:FAKE_NIGHT0) { $env:FAKE_NIGHT0 } else { 'yes' })" }
elseif ($j -eq 'shell settings get system font_scale') { if ($env:FAKE_NOTICE) { 'note: a stray line' }; if ($env:FAKE_SCALE0) { $env:FAKE_SCALE0 } else { 'null' } }
elseif ($j -match '^shell cmd locale get-app-locales app\.mailcrane\.debug$') {
    # The per-app locale list lives in FAKE_LOCALE_FILE (empty or missing: none). FAKE_LOCALE_GARBAGE=1 answers with text that has no list.
    if ($env:FAKE_LOCALE_GARBAGE) { 'Error: Unknown command: get-app-locales'; exit 0 }
    $cur = if ($env:FAKE_LOCALE_FILE -and (Test-Path $env:FAKE_LOCALE_FILE)) { (Get-Content -LiteralPath $env:FAKE_LOCALE_FILE -Raw).Trim() } else { '' }
    "Locales for app.mailcrane.debug for user 0 are [$cur]"
}
elseif ($j -match '^shell cmd locale set-app-locales app\.mailcrane\.debug') {
    # FAKE_LOCALE_NOOP=1: exits 0 and changes nothing.
    if (-not $env:FAKE_LOCALE_NOOP) { $v = if ($j -match '--locales (\S+)$') { $Matches[1] } else { '' }; if ($env:FAKE_LOCALE_CANON -and $v -eq 'he') { $v = 'iw' }; Set-Content -LiteralPath $env:FAKE_LOCALE_FILE -Value $v }
}
elseif ($rest[0] -eq 'pull') {
    $c = Join-Path (Split-Path $env:FAKE_LOG) 'pulls.txt'
    $n = 1 + $(if (Test-Path $c) { [int](Get-Content $c) } else { 0 })
    Set-Content $c $n
    if ($env:FAKE_PULL_FAIL -and [int]$env:FAKE_PULL_FAIL -eq $n) { exit 1 }
    Set-Content -LiteralPath $rest[2] -Value 'png'
}
elseif ($rest[0] -eq 'install') {
    if ($env:FAKE_INSTALL_FAIL) { 'Failure [INSTALL_FAILED]'; exit 1 }
    'Performing Streamed Install'; 'Success'
}
exit 0
'@
Set-Content -LiteralPath (Join-Path $dir 'adb.cmd') -Encoding ascii -Value @"
@echo off
powershell -NoProfile -NonInteractive -ExecutionPolicy Bypass -File "%~dp0adb.ps1" %*
exit /b %ERRORLEVEL%
"@
# Fake gh. FAKE_HEAD is the PR's head (a second `pr view` answers FAKE_HEAD2 when set), FAKE_FORK=1 makes it a
# fork, FAKE_CROSS is the raw isCrossRepository JSON value (MISSING leaves the field out), FAKE_RUN_SHA is the head SHA the run list reports, FAKE_NOAPK=1 gives the run no artifact.
Set-Content -LiteralPath (Join-Path $dir 'gh.ps1') -Encoding utf8 -Value @'
Add-Content -LiteralPath $env:FAKE_LOG -Value "gh $($args -join ' ')"
if ($args[0] -eq 'pr' -and $args[1] -eq 'view') {
    $c = Join-Path (Split-Path $env:FAKE_LOG) 'views.txt'
    $n = 1 + $(if (Test-Path $c) { [int](Get-Content $c) } else { 0 })
    Set-Content $c $n
    $head = $env:FAKE_HEAD
    if ($n -gt 1 -and $env:FAKE_HEAD2) { $head = $env:FAKE_HEAD2 }
    '{"headRefOid":"' + $head + '",' + $(if ($env:FAKE_CROSS -eq 'MISSING') { '' } elseif ($env:FAKE_CROSS) { '"isCrossRepository":' + $env:FAKE_CROSS + ',' } else { '"isCrossRepository":' + $(if ($env:FAKE_FORK) { 'true' } else { 'false' }) + ',' }) + '"state":"OPEN"}'
}
elseif ($args[0] -eq 'run' -and $args[1] -eq 'list') {
    $skip = if ($env:FAKE_SKIP) { (1..[int]$env:FAKE_SKIP | ForEach-Object { '{"databaseId":' + (800 + $_) + ',"headSha":"' + ('c' * 40) + '","event":"push","headBranch":"main","createdAt":"2026-12-20T10:00:00Z"},' }) -join '' } else { '' }
    $two = if ($env:FAKE_TWO) { ',{"databaseId":778,"headSha":"' + $env:FAKE_RUN_SHA + '","event":"pull_request","headBranch":"x","createdAt":"2026-12-19T00:00:00Z"}' } else { '' }
    # FAKE_NEWER_SHA: a newer push run (779) that the list names after 777, so only the createdAt sort finds it first (#3212).
    $newer = if ($env:FAKE_NEWER_SHA) { ',{"databaseId":779,"headSha":"' + $env:FAKE_NEWER_SHA + '","event":"push","headBranch":"main","createdAt":"2026-12-19T12:00:00Z"}' } else { '' }
    '[' + $skip + '{"databaseId":777,"headSha":"' + $env:FAKE_RUN_SHA + '","event":"' + $(if ($env:FAKE_EVENT) { $env:FAKE_EVENT } else { 'push' }) + '","headBranch":"' + $(if ($env:FAKE_BRANCH) { $env:FAKE_BRANCH } else { 'main' }) + '","createdAt":"2026-12-19T00:00:00Z"}' + $two + $newer + ']'
}
elseif ($args[0] -eq 'api' -and "$args" -match 'commits/main') { if (-not $env:FAKE_MAIN_FAIL) { $env:FAKE_MAIN } }
elseif ($args[0] -eq 'api' -and "$args" -match '--jq') { if (-not $env:FAKE_NOAPK -and ("$args" -match 'runs/777/' -or -not $env:FAKE_SKIP)) { 'android-debug-apk' } }
elseif ($args[0] -eq 'api' -and "$args" -match 'actions/runs/(\d+)/artifacts$') {
    # install-pr reads artifact objects: FAKE_NOAPK_IDS is a regex of run ids with no artifact, FAKE_ART_SHA the sha the artifact says,
    # FAKE_ART_NAMES the comma-separated artifact names (android-debug-apk when unset, #3006).
    $id = $Matches[1]
    $names = if ($env:FAKE_ART_NAMES) { $env:FAKE_ART_NAMES -split ',' } else { @('android-debug-apk') }
    $one = ',"expired":' + $(if ($env:FAKE_ART_EXPIRED) { 'true' } else { 'false' }) + ',"workflow_run":{"head_sha":"' + $(if ($env:FAKE_ART_SHA) { $env:FAKE_ART_SHA } else { $env:FAKE_RUN_SHA }) + '"}}'
    if ($env:FAKE_NOAPK -or ($env:FAKE_NOAPK_IDS -and $id -match $env:FAKE_NOAPK_IDS)) { '{"artifacts":[]}' }
    else { '{"artifacts":[' + (($names | ForEach-Object { '{"name":"' + $_ + '"' + $one }) -join ',') + ']}' }
}
elseif ($args[0] -eq 'api' -and "$args" -match 'actions/runs/(\d+)$') {
    # One run, from the FAKE_RUN_* variables; FAKE_RUN_BODY replaces the whole answer (empty, bad JSON, null fields).
    $id = $Matches[1]
    if ($env:FAKE_RUN_404 -and $id -match $env:FAKE_RUN_404) { exit 1 }
    if ($null -ne $env:FAKE_RUN_BODY) { $env:FAKE_RUN_BODY; exit 0 }
    $repo = if ($env:FAKE_RUN_REPO) { $env:FAKE_RUN_REPO } else { 'mailcrane/mailcrane' }
    $hrepo = if ($env:FAKE_RUN_HEADREPO) { $env:FAKE_RUN_HEADREPO } else { 'mailcrane/mailcrane' }
    $ev = if ($env:FAKE_RUN_EVENT) { $env:FAKE_RUN_EVENT } else { 'pull_request' }
    if ($env:FAKE_RUN_EVENT_778 -and $id -eq '778') { $ev = $env:FAKE_RUN_EVENT_778 }
    '{"id":' + $id + ',"path":"' + $(if ($env:FAKE_RUN_PATH) { $env:FAKE_RUN_PATH } else { '.github/workflows/ci.yml' }) + '","head_sha":"' + $env:FAKE_RUN_SHA + '","status":"' + $(if ($env:FAKE_RUN_STATUS) { $env:FAKE_RUN_STATUS } else { 'completed' }) + '","conclusion":"' + $(if ($env:FAKE_RUN_CONCL) { $env:FAKE_RUN_CONCL } else { 'success' }) + '","event":"' + $ev + '","repository":{"full_name":"' + $repo + '"},"head_repository":' + $(if ($hrepo -eq 'null') { 'null' } else { '{"full_name":"' + $hrepo + '"}' }) + '}'
}
elseif ($args[0] -eq 'api') { }
elseif ($args[0] -eq 'run' -and $args[1] -eq 'download') {
    $d = $args[$args.IndexOf('-D') + 1]
    Set-Content -LiteralPath (Join-Path $d 'app-debug.apk') -Value 'apk'
}
exit 0
'@
Set-Content -LiteralPath (Join-Path $dir 'gh.cmd') -Encoding ascii -Value @"
@echo off
powershell -NoProfile -NonInteractive -ExecutionPolicy Bypass -File "%~dp0gh.ps1" %*
exit /b %ERRORLEVEL%
"@
# Fake gradlew: logs the call, never runs Gradle.
Set-Content -LiteralPath (Join-Path $dir 'gradlew.cmd') -Encoding ascii -Value @"
@echo off
echo gradlew %*>>"%FAKE_LOG%"
exit /b 0
"@
# The helpers get the fake .ps1 itself (#2970): through the .cmd shim every adb and gh call started a second powershell,
# about 1 s each. `& $adb` runs a script in process; the shim stays for a helper that starts adb as a process.
$env:QA_ADB = Join-Path $dir 'adb.ps1'
# teardown.ps1 restores a navigation mode navmode.ps1 saved (#3070): point it at an empty folder, never the real one.
$env:QA_NAVMODE_STATE_DIR = Join-Path $dir 'navstate'
$env:QA_GH = Join-Path $dir 'gh.ps1'
$env:QA_SETTLE_MS = '0'

$n = 0
function Run([string] $Helper, [string[]] $HelperArgs, [hashtable] $EnvVars = @{}) {
    $script:n++
    $work = Join-Path $dir "run$($script:n)"
    New-Item -ItemType Directory -Force $work | Out-Null
    $env:FAKE_LOG = Join-Path $work 'log.txt'
    Set-Content -LiteralPath $env:FAKE_LOG -Value ''
    foreach ($k in 'FAKE_PHONE', 'FAKE_NEWER_SHA', 'FAKE_FOCUS', 'FAKE_NIGHT0', 'FAKE_SCALE0', 'FAKE_PULL_FAIL', 'FAKE_INSTALL_FAIL', 'FAKE_OFFLINE', 'FAKE_FAIL', 'FAKE_VERIFY', 'FAKE_CLEAR_NOPIN', 'FAKE_OLD_ERR0', 'FAKE_NOTICE', 'FAKE_HEAD', 'FAKE_HEAD2', 'FAKE_FORK', 'FAKE_CROSS', 'FAKE_RUN_SHA', 'FAKE_NOAPK', 'FAKE_EVENT', 'FAKE_BRANCH', 'FAKE_MAIN', 'FAKE_MAIN_FAIL', 'FAKE_SKIP', 'FAKE_NOAPK_IDS', 'FAKE_ART_SHA', 'FAKE_ART_EXPIRED', 'FAKE_RUN_BODY', 'FAKE_RUN_404', 'FAKE_RUN_REPO', 'FAKE_RUN_HEADREPO', 'FAKE_RUN_EVENT', 'FAKE_RUN_EVENT_778', 'FAKE_RUN_PATH', 'FAKE_RUN_STATUS', 'FAKE_RUN_CONCL', 'FAKE_TWO', 'FAKE_ART_NAMES') {
        Remove-Item "Env:$k" -ErrorAction SilentlyContinue
    }
    foreach ($k in $EnvVars.Keys) { Set-Item "Env:$k" $EnvVars[$k] }
    $out = & powershell -NoProfile -NonInteractive -ExecutionPolicy Bypass -File (Join-Path $qa $Helper) @HelperArgs 2>&1
    $code = $LASTEXITCODE
    $log = @(Get-Content -LiteralPath $env:FAKE_LOG | Where-Object { $_ })
    return [pscustomobject]@{ Code = $code; Out = (@($out) -join "`n"); Log = $log; Work = $work }
}
$S = '127.0.0.1:5557'
$sha = 'a' * 40
$other = 'b' * 40

# #2934: a dispatched run, -Run, and the checks every run goes through.
$ip = @('-Serial', $S, '-Pr', '5')
$base = @{ FAKE_HEAD = $sha; FAKE_RUN_SHA = $sha }
function IpRun([string] $tag, [string[]] $more, [hashtable] $env) {
    $a = $ip + @('-ApkDir', (Join-Path $dir "ip-$tag")) + $more
    $e = $base.Clone(); foreach ($k in $env.Keys) { $e[$k] = $env[$k] }
    return (Run 'install-pr.ps1' $a $e)
}
function Refused($r) { return ($r.Code -eq 2 -and -not ($r.Log -match 'install -r')) }

# The end of a part: remove its temp folder, report, and exit 1 if any check failed.
function Complete-QaTest {
    Remove-Item -LiteralPath $dir -Recurse -Force -ErrorAction SilentlyContinue
    Remove-Item Env:QA_NAVMODE_STATE_DIR -ErrorAction SilentlyContinue
    if ($failed -gt 0) { Write-Output "$failed check(s) failed"; exit 1 }
    Write-Output 'ok'
    exit 0
}
