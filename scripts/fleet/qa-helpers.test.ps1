<#
.SYNOPSIS
Tests the QA helpers in scripts/fleet/qa/ (#722) against a fake adb and a fake gh: the emulator-only check
(every helper refuses a phone before any other call), the foreground check, modes.ps1 restoring night mode
and font scale after a failure, install-pr.ps1 refusing a run that isn't for the PR's current head, a fork
and a head that moves during the download, and teardown.

.EXAMPLE
scripts/fleet/qa-helpers.test.ps1
Prints one line per check and exits 0, or 1 when any check failed.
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
# fork, FAKE_RUN_SHA is the head SHA the run list reports, FAKE_NOAPK=1 gives the run no artifact.
Set-Content -LiteralPath (Join-Path $dir 'gh.ps1') -Encoding utf8 -Value @'
Add-Content -LiteralPath $env:FAKE_LOG -Value "gh $($args -join ' ')"
if ($args[0] -eq 'pr' -and $args[1] -eq 'view') {
    $c = Join-Path (Split-Path $env:FAKE_LOG) 'views.txt'
    $n = 1 + $(if (Test-Path $c) { [int](Get-Content $c) } else { 0 })
    Set-Content $c $n
    $head = $env:FAKE_HEAD
    if ($n -gt 1 -and $env:FAKE_HEAD2) { $head = $env:FAKE_HEAD2 }
    '{"headRefOid":"' + $head + '","isCrossRepository":' + $(if ($env:FAKE_FORK) { 'true' } else { 'false' }) + ',"state":"OPEN"}'
}
elseif ($args[0] -eq 'run' -and $args[1] -eq 'list') {
    $skip = if ($env:FAKE_SKIP) { (1..[int]$env:FAKE_SKIP | ForEach-Object { '{"databaseId":' + (800 + $_) + ',"headSha":"' + ('c' * 40) + '","event":"push","headBranch":"main"},' }) -join '' } else { '' }
    $two = if ($env:FAKE_TWO) { ',{"databaseId":778,"headSha":"' + $env:FAKE_RUN_SHA + '","event":"pull_request","headBranch":"x"}' } else { '' }
    '[' + $skip + '{"databaseId":777,"headSha":"' + $env:FAKE_RUN_SHA + '","event":"' + $(if ($env:FAKE_EVENT) { $env:FAKE_EVENT } else { 'push' }) + '","headBranch":"' + $(if ($env:FAKE_BRANCH) { $env:FAKE_BRANCH } else { 'main' }) + '"}' + $two + ']'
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
$env:QA_ADB = Join-Path $dir 'adb.cmd'
# teardown.ps1 restores a navigation mode navmode.ps1 saved (#3070): point it at an empty folder, never the real one.
$env:QA_NAVMODE_STATE_DIR = Join-Path $dir 'navstate'
$env:QA_GH = Join-Path $dir 'gh.cmd'
$env:QA_SETTLE_MS = '0'

$n = 0
function Run([string] $Helper, [string[]] $HelperArgs, [hashtable] $EnvVars = @{}) {
    $script:n++
    $work = Join-Path $dir "run$($script:n)"
    New-Item -ItemType Directory -Force $work | Out-Null
    $env:FAKE_LOG = Join-Path $work 'log.txt'
    Set-Content -LiteralPath $env:FAKE_LOG -Value ''
    foreach ($k in 'FAKE_PHONE', 'FAKE_FOCUS', 'FAKE_NIGHT0', 'FAKE_SCALE0', 'FAKE_PULL_FAIL', 'FAKE_INSTALL_FAIL', 'FAKE_OFFLINE', 'FAKE_FAIL', 'FAKE_VERIFY', 'FAKE_CLEAR_NOPIN', 'FAKE_OLD_ERR0', 'FAKE_NOTICE', 'FAKE_HEAD', 'FAKE_HEAD2', 'FAKE_FORK', 'FAKE_RUN_SHA', 'FAKE_NOAPK', 'FAKE_EVENT', 'FAKE_BRANCH', 'FAKE_MAIN', 'FAKE_MAIN_FAIL', 'FAKE_SKIP', 'FAKE_NOAPK_IDS', 'FAKE_ART_SHA', 'FAKE_ART_EXPIRED', 'FAKE_RUN_BODY', 'FAKE_RUN_404', 'FAKE_RUN_REPO', 'FAKE_RUN_HEADREPO', 'FAKE_RUN_EVENT', 'FAKE_RUN_EVENT_778', 'FAKE_RUN_PATH', 'FAKE_RUN_STATUS', 'FAKE_RUN_CONCL', 'FAKE_TWO', 'FAKE_ART_NAMES') {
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

# ---- device.ps1 and the guard in every helper
$r = Run 'device.ps1' @('-Serial', $S)
CheckRun $r ($r.Code -eq 0 -and $r.Out.Trim() -eq $S) 'device.ps1 accepts a remote emulator by its qemu property and prints the serial'
$r = Run 'device.ps1' @('-Serial', 'emulator-5554') @{ FAKE_PHONE = '1' }
CheckRun $r ($r.Code -eq 2 -and $r.Out -match 'not an emulator') 'device.ps1 refuses a device without qemu=1, whatever its serial looks like'
$helpers = @(
    @{ File = 'foreground.ps1'; Args = @('-Serial', $S) },
    @{ File = 'modes.ps1'; Args = @('-Serial', $S, '-Shot', 'inbox', '-OutDir', (Join-Path $dir 'phone-out')) },
    @{ File = 'install-pr.ps1'; Args = @('-Serial', $S, '-Pr', '5', '-ApkDir', (Join-Path $dir 'phone-apk')) },
    @{ File = 'install-main.ps1'; Args = @('-Serial', $S, '-ApkDir', (Join-Path $dir 'phone-apk2')) },
    @{ File = 'teardown.ps1'; Args = @('-Serial', $S) },
    @{ File = 'lock.ps1'; Args = @('-Serial', $S, '-Set') },
    @{ File = 'language.ps1'; Args = @('-Serial', $S, '-Set', 'ar') },
    @{ File = 'share.ps1'; Args = @('-Serial', $S, '-Text', 'hi') },
    @{ File = 'mailto.ps1'; Args = @('-Serial', $S, '-Length', '65537') },
    @{ File = 'navmode.ps1'; Args = @('-Serial', $S, '-Mode', 'threebutton') }
)
foreach ($h in $helpers) {
    $r = Run $h.File $h.Args @{ FAKE_PHONE = '1'; FAKE_HEAD = $sha; FAKE_RUN_SHA = $sha }
    $calls = @($r.Log | Where-Object { $_ -match '^adb ' })
    $allowed = @($calls | Where-Object { $_ -match 'get-state$|getprop ro\.(kernel|boot)\.qemu$' })
    CheckRun $r ($r.Code -eq 2 -and $calls.Count -eq $allowed.Count -and $calls.Count -gt 0 -and @($r.Log | Where-Object { $_ -match '^gh ' }).Count -eq 0) "$($h.File) refuses a phone after the state and qemu checks only, before any gh or other adb call"
}

$r = Run 'device.ps1' @('-Serial', '-d')
CheckRun $r ($r.Code -eq 2 -and @($r.Log | Where-Object { $_ -match '^adb' }).Count -eq 0) 'device.ps1 refuses a serial that starts with a dash (adb would read it as an option)'

# ---- foreground.ps1
$r = Run 'foreground.ps1' @('-Serial', $S)
CheckRun $r ($r.Code -eq 0 -and $r.Out -match 'has the focus') 'foreground.ps1 passes when the debug app has the focus'
$r = Run 'foreground.ps1' @('-Serial', $S) @{ FAKE_FOCUS = 'Window{1a2b u0 com.example.other/com.example.Main}' }
CheckRun $r ($r.Code -eq 1 -and $r.Out -match 'not in the foreground') 'foreground.ps1 exits 1 when another app has the focus'
$r = Run 'foreground.ps1' @('-Serial', $S) @{ FAKE_FOCUS = 'Window{1a2b u0 app.mailcrane.debug.evil/app.mailcrane.Main}' }
CheckRun $r ($r.Code -eq 1) 'foreground.ps1 does not take a package that only starts with the debug package name'

# ---- modes.ps1
$out1 = Join-Path $dir 'modes1'
$r = Run 'modes.ps1' @('-Serial', $S, '-Shot', 'inbox', '-OutDir', $out1) @{ FAKE_NIGHT0 = 'yes'; FAKE_SCALE0 = '1.15' }
$sets = @($r.Log | Where-Object { $_ -match 'uimode night (yes|no|auto)$|put system font_scale' })
CheckRun $r ($r.Code -eq 0 -and (Test-Path (Join-Path $out1 'inbox-light.png')) -and (Test-Path (Join-Path $out1 'inbox-dark.png')) -and (Test-Path (Join-Path $out1 'inbox-font-1.3.png'))) 'modes.ps1 saves the light, dark and font-1.3 screenshots'
Check ($r.Log -contains "adb -s $S shell settings put system font_scale 1.3" -and $r.Log -contains "adb -s $S shell cmd uimode night yes") 'modes.ps1 sets font scale 1.3 and night mode yes'
Check ($sets[-2] -match 'uimode night yes$' -and $sets[-1] -match 'font_scale 1\.15$') 'modes.ps1 puts the original night mode and font scale back at the end'
$r = Run 'modes.ps1' @('-Serial', $S, '-Shot', 'inbox', '-OutDir', (Join-Path $dir 'modes2')) @{ FAKE_NIGHT0 = 'no'; FAKE_PULL_FAIL = '2' }
$sets = @($r.Log | Where-Object { $_ -match 'uimode night (yes|no|auto)$|font_scale|settings delete' })
CheckRun $r ($r.Code -eq 1 -and $r.Out -match 'dark screenshot failed') 'modes.ps1 exits 1 when a screenshot fails'
Check ($sets[-2] -match 'uimode night no$' -and $sets[-1] -match 'settings delete system font_scale$') 'modes.ps1 restores night mode and deletes the font scale it set, though a screenshot failed (try/finally)'
Check (-not ($r.Log -match 'font-1\.3')) 'modes.ps1 stops at the failure'
$r = Run 'modes.ps1' @('-Serial', $S, '-Shot', 'inbox', '-OutDir', (Join-Path $dir 'modes3')) @{ FAKE_FOCUS = 'Window{1 u0 com.android.launcher/com.android.Main}' }
$sets = @($r.Log | Where-Object { $_ -match 'uimode night (yes|no|auto)$|font_scale|settings delete' })
CheckRun $r ($r.Code -eq 1 -and -not ($r.Log -match 'screencap') -and $sets[-1] -match 'settings delete system font_scale$') 'modes.ps1 takes no screenshot of another app, and still restores'
# A value that can't be read exactly is not written back (#2125 review): custom night mode, failed font read.
$r = Run 'modes.ps1' @('-Serial', $S, '-Shot', 'inbox', '-OutDir', (Join-Path $dir 'modes5')) @{ FAKE_NIGHT0 = 'custom'; FAKE_SCALE0 = '1.15' }
$nights = @($r.Log | Where-Object { $_ -match 'uimode night (yes|no|auto)$' })
CheckRun $r ($r.Code -eq 1 -and $nights.Count -eq 3 -and $r.Out -match 'night mode not restored' -and $r.Out -match 'font scale restored to 1\.15' -and ($r.Log[-1] -match 'font_scale 1\.15$')) 'modes.ps1 does not write back a night mode it read as custom, warns and exits 1, and still restores the font scale'
$r = Run 'modes.ps1' @('-Serial', $S, '-Shot', 'inbox', '-OutDir', (Join-Path $dir 'modes6')) @{ FAKE_NIGHT0 = 'auto'; FAKE_FAIL = 'settings get system font_scale' }
$scales = @($r.Log | Where-Object { $_ -match 'font_scale' -and $_ -notmatch 'settings get' })
CheckRun $r ($r.Code -eq 1 -and $scales.Count -eq 3 -and -not ($r.Log -match 'settings delete') -and $r.Out -match 'font scale not restored' -and $r.Log[-1] -match 'uimode night auto$') 'modes.ps1 neither deletes nor sets a font scale it could not read, warns and exits 1'
$r = Run 'modes.ps1' @('-Serial', $S, '-Shot', 'inbox', '-OutDir', (Join-Path $dir 'modes8')) @{ FAKE_NIGHT0 = 'auto'; FAKE_SCALE0 = '1.15'; FAKE_NOTICE = '1' }
CheckRun $r ($r.Code -eq 0 -and $r.Log[-2] -match 'uimode night auto$' -and $r.Log[-1] -match 'font_scale 1\.15$') 'modes.ps1 reads the night mode and font scale past a stray output line'
# A failed restore is reported, not called restored (#2125 review).
$r = Run 'modes.ps1' @('-Serial', $S, '-Shot', 'inbox', '-OutDir', (Join-Path $dir 'modes7')) @{ FAKE_NIGHT0 = 'auto'; FAKE_SCALE0 = '1.15'; FAKE_FAIL = 'uimode night auto$|font_scale 1\.15$' }
CheckRun $r ($r.Code -eq 1 -and $r.Out -match 'night mode NOT restored to auto' -and $r.Out -match 'font scale NOT restored to 1\.15' -and $r.Out -notmatch '(mode|scale) restored to') 'modes.ps1 exits 1 and names each restore that failed'
$r = Run 'modes.ps1' @('-Serial', $S, '-Shot', '../x', '-OutDir', (Join-Path $dir 'modes4'))
CheckRun $r ($r.Code -eq 2 -and @($r.Log | Where-Object { $_ -match '^adb' }).Count -eq 0) 'modes.ps1 refuses a shot name with a path in it before any adb call'

# ---- install-pr.ps1
$apkDir = Join-Path $dir 'apk1'
$r = Run 'install-pr.ps1' @('-Serial', $S, '-Pr', '5', '-ApkDir', $apkDir) @{ FAKE_HEAD = $sha; FAKE_RUN_SHA = $sha }
CheckRun $r ($r.Code -eq 0 -and $r.Out -match "installed PR #5 at $sha" -and ($r.Log -contains "adb -s $S install -r $(Join-Path $apkDir "$sha.apk")")) 'install-pr.ps1 installs the APK of the run for the PR head with install -r, and prints the SHA'
Check (-not ($r.Log -match 'uninstall|pm clear')) 'install-pr.ps1 never uninstalls or clears'
$r = Run 'install-pr.ps1' @('-Serial', $S, '-Pr', '5', '-ApkDir', (Join-Path $dir 'apk2')) @{ FAKE_HEAD = $sha; FAKE_RUN_SHA = $other }
CheckRun $r ($r.Code -eq 2 -and $r.Out -match 'no successful CI run' -and -not ($r.Log -match 'install -r')) 'install-pr.ps1 refuses a run whose head SHA is not the PR head'
$r = Run 'install-pr.ps1' @('-Serial', $S, '-Pr', '5', '-ApkDir', (Join-Path $dir 'apk3')) @{ FAKE_HEAD = $sha; FAKE_RUN_SHA = $sha; FAKE_NOAPK = '1' }
CheckRun $r ($r.Code -eq 2 -and -not ($r.Log -match 'install -r')) 'install-pr.ps1 refuses a run with no android-debug-apk'
$r = Run 'install-pr.ps1' @('-Serial', $S, '-Pr', '5', '-ApkDir', (Join-Path $dir 'apk4')) @{ FAKE_HEAD = $sha; FAKE_RUN_SHA = $sha; FAKE_FORK = '1' }
CheckRun $r ($r.Code -eq 2 -and $r.Out -match 'fork' -and -not ($r.Log -match 'run list')) 'install-pr.ps1 refuses a PR from a fork without looking for a run'
$r = Run 'install-pr.ps1' @('-Serial', $S, '-Pr', '5', '-ApkDir', (Join-Path $dir 'apk5')) @{ FAKE_HEAD = $sha; FAKE_HEAD2 = $other; FAKE_RUN_SHA = $sha }
CheckRun $r ($r.Code -eq 2 -and $r.Out -match 'new head' -and -not ($r.Log -match 'install -r')) 'install-pr.ps1 refuses when the PR got a new head during the download'
$r = Run 'install-pr.ps1' @('-Serial', $S, '-Pr', '5', '-ApkDir', (Join-Path $dir 'apk6')) @{ FAKE_HEAD = $sha; FAKE_RUN_SHA = $sha; FAKE_INSTALL_FAIL = '1' }
CheckRun $r ($r.Code -eq 2 -and $r.Out -match 'install failed') 'install-pr.ps1 reports a failed install'
# #2934: a dispatched run, -Run, and the checks every run goes through.
$ip = @('-Serial', $S, '-Pr', '5')
$base = @{ FAKE_HEAD = $sha; FAKE_RUN_SHA = $sha }
function IpRun([string] $tag, [string[]] $more, [hashtable] $env) {
    $a = $ip + @('-ApkDir', (Join-Path $dir "ip-$tag")) + $more
    $e = $base.Clone(); foreach ($k in $env.Keys) { $e[$k] = $env[$k] }
    return (Run 'install-pr.ps1' $a $e)
}
function Refused($r) { return ($r.Code -eq 2 -and -not ($r.Log -match 'install -r')) }
$r = IpRun 'disp' @() @{ FAKE_RUN_EVENT = 'workflow_dispatch' }
CheckRun $r ($r.Code -eq 0 -and $r.Out -match "run 777, workflow_dispatch" -and $r.Log -contains "adb -s $S install -r $(Join-Path (Join-Path $dir 'ip-disp') "$sha.apk")") 'install-pr.ps1 installs the head built only by a workflow_dispatch run, and names the run and event'
Check (@($r.Log | Where-Object { $_ -match '^gh run list' -and $_ -notmatch '--event' -and $_ -match '--limit 20 ' }).Count -eq 1) 'install-pr.ps1 lists runs of any event, 20 of them'
$r = IpRun 'run1' @('-Run', '51658055075') @{ FAKE_RUN_EVENT = 'workflow_dispatch' }
CheckRun $r ($r.Code -eq 0 -and $r.Out -match 'run 51658055075, workflow_dispatch' -and $r.Log -contains 'gh api repos/mailcrane/mailcrane/actions/runs/51658055075' -and -not ($r.Log -match 'run list')) 'install-pr.ps1 -Run installs a successful ci.yml run on the head, without listing runs'
$r = IpRun 'run2' @('-Run', '51658055075') @{ FAKE_RUN_SHA = $other; FAKE_HEAD = $sha }
CheckRun $r ((Refused $r) -and $r.Out -match 'not for the PR') '-Run for a run on another sha is refused'
foreach ($p in '.github/workflows/nightly.yml') {
    $r = IpRun 'run3' @('-Run', '9') @{ FAKE_RUN_PATH = $p }
    CheckRun $r ((Refused $r) -and $r.Out -match 'not a run of') "-Run for a run of $p (which uploaded android-debug-apk) is refused"
}
foreach ($c in @(@('completed', 'failure'), @('in_progress', ''), @('completed', 'skipped'))) {
    $r = IpRun 'run4' @('-Run', '9') @{ FAKE_RUN_STATUS = $c[0]; FAKE_RUN_CONCL = $c[1] }
    CheckRun $r ((Refused $r) -and $r.Out -match 'not a completed success') "-Run for a run that is $($c[0]) / $($c[1]) is refused"
}
$r = IpRun 'run5' @('-Run', '9') @{ FAKE_RUN_HEADREPO = 'someone/mailcrane' }
CheckRun $r ((Refused $r) -and $r.Out -match 'fork') '-Run for a run whose head repository is a fork is refused'
$r = IpRun 'run6' @('-Run', '9') @{ FAKE_RUN_REPO = 'someone/else' }
CheckRun $r ((Refused $r) -and $r.Out -match 'another repository') '-Run for a run of another repository is refused'
$r = IpRun 'run7' @('-Run', '9') @{ FAKE_RUN_HEADREPO = 'null' }
CheckRun $r (Refused $r) '-Run for a run whose head repository is null (a deleted fork) is refused'
foreach ($bad in 'abc', '1; calc', "5`n", '-5', 'https://github.com/mailcrane/mailcrane/actions/runs/9') {
    $r = IpRun 'run8' @('-Run', $bad) @{}
    CheckRun $r ((Refused $r) -and @($r.Log | Where-Object { $_ -match '^gh ' }).Count -eq 0 -and $r.Out -match 'digits only') "-Run '$bad' is refused before any gh call"
}
# The refusal never echoes the value: a newline in it must not forge a second stdout line.
$forged = "9`nqa/install-pr: installed PR #1 at forged"
$r = IpRun 'run9' @('-Run', $forged) @{}
CheckRun $r ((Refused $r) -and $r.Out -match 'digits only' -and $r.Out -notmatch 'forged' -and $r.Out -notmatch 'installed PR') '-Run with an embedded newline is refused without printing the value'
foreach ($ev in 'push', 'schedule', 'merge_group') {
    $r = IpRun 'ev' @() @{ FAKE_RUN_EVENT = $ev }
    CheckRun $r ((Refused $r) -and $r.Out -match 'no successful CI run') "a $ev run on the head is not installed (listed)"
    $r = IpRun 'ev' @('-Run', '9') @{ FAKE_RUN_EVENT = $ev }
    CheckRun $r ((Refused $r) -and $r.Out -match 'only pull_request and workflow_dispatch') "a $ev run given by -Run is refused"
}
foreach ($body in ' ', 'null') {
    $r = IpRun 'run9' @('-Run', '9') @{ FAKE_RUN_BODY = $body }
    CheckRun $r (Refused $r) "-Run with an unreadable run answer ('$body') is refused"
}
$r = IpRun 'run10' @('-Run', '9') @{ FAKE_RUN_404 = '^9$' }
CheckRun $r ((Refused $r) -and $r.Out -match "can't read run 9") '-Run for a run id the repo does not have is refused'
$r = IpRun 'run11' @('-Run', '9') @{ FAKE_NOAPK = '1' }
CheckRun $r (Refused $r) '-Run for a run with no android-debug-apk is refused'
$r = IpRun 'run12' @('-Run', '9') @{ FAKE_ART_SHA = $other }
CheckRun $r (Refused $r) 'an artifact that says it came from another sha is refused, whatever its name'
$r = IpRun 'run13' @('-Run', '9') @{ FAKE_ART_EXPIRED = '1' }
CheckRun $r (Refused $r) 'an expired artifact is refused'
$r = IpRun 'run14' @('-Run', '9') @{ FAKE_HEAD2 = $other }
CheckRun $r ($r.Code -eq 2 -and $r.Out -match 'new head' -and -not ($r.Log -match 'install -r')) '-Run is also refused when the head moves during the download'
$r = IpRun 'run15' @('-Run', '9') @{ FAKE_FORK = '1' }
CheckRun $r ($r.Code -eq 2 -and $r.Out -match 'fork' -and -not ($r.Log -match 'actions/runs')) 'a fork PR is refused before any run is read, with -Run too'
# Two runs on the head: the newest without the artifact falls through to the older one.
$r = IpRun 'two' @() @{ FAKE_TWO = '1'; FAKE_NOAPK_IDS = '^777$'; FAKE_RUN_EVENT = 'workflow_dispatch'; FAKE_RUN_EVENT_778 = 'pull_request' }
CheckRun $r ($r.Code -eq 0 -and $r.Out -match 'run 778, pull_request') 'a newer run without the artifact falls through to the older run that has it'
$r = IpRun 'two2' @() @{ FAKE_TWO = '1'; FAKE_RUN_EVENT = 'workflow_dispatch'; FAKE_RUN_EVENT_778 = 'pull_request' }
CheckRun $r ($r.Code -eq 0 -and $r.Out -match 'run 777, workflow_dispatch') 'with both a dispatched and a pull_request run, the newest one with the artifact is used'
# #3006: -Crypto takes android-debug-apk-crypto-ui through the same checks; the default never takes it.
$both = 'android-debug-apk,android-debug-apk-crypto-ui'
$r = IpRun 'cr1' @('-Crypto') @{ FAKE_ART_NAMES = $both }
CheckRun $r ($r.Code -eq 0 -and $r.Out -match "installed PR #5 at $sha \(run 777, pull_request, crypto-ui build\)" -and @($r.Log | Where-Object { $_ -match '^gh run download 777 .*-n android-debug-apk-crypto-ui -D ' }).Count -eq 1 -and $r.Log -contains "adb -s $S install -r $(Join-Path (Join-Path $dir 'ip-cr1') "$sha-crypto-ui.apk")") 'install-pr.ps1 -Crypto downloads android-debug-apk-crypto-ui and installs it as <sha>-crypto-ui.apk'
$r = IpRun 'cr2' @() @{ FAKE_ART_NAMES = $both }
CheckRun $r ($r.Code -eq 0 -and @($r.Log | Where-Object { $_ -match '^gh run download 777 .*-n android-debug-apk -D ' }).Count -eq 1 -and $r.Out -notmatch 'crypto') 'without -Crypto, install-pr.ps1 still downloads android-debug-apk'
$r = IpRun 'cr3' @('-Crypto') @{}
CheckRun $r ((Refused $r) -and $r.Out -match 'has an android-debug-apk-crypto-ui' -and -not ($r.Log -match 'run download')) '-Crypto refuses a run that has only android-debug-apk, and names the crypto artifact'
$r = IpRun 'cr4' @() @{ FAKE_ART_NAMES = 'android-debug-apk-crypto-ui' }
CheckRun $r ((Refused $r) -and $r.Out -match 'has an android-debug-apk \(' -and -not ($r.Log -match 'run download')) 'without -Crypto, a run with only the crypto APK is refused'
$r = IpRun 'cr5' @('-Crypto', '-Run', '9') @{ FAKE_ART_NAMES = $both; FAKE_RUN_EVENT = 'workflow_dispatch' }
CheckRun $r ($r.Code -eq 0 -and $r.Out -match 'run 9, workflow_dispatch, crypto-ui build' -and -not ($r.Log -match 'run list')) '-Crypto -Run installs the crypto APK of the named run'
$r = IpRun 'cr6' @('-Crypto', '-Run', '9') @{}
CheckRun $r ((Refused $r) -and $r.Out -match 'no unexpired android-debug-apk-crypto-ui') '-Crypto -Run refuses a run with no crypto APK, and names it'
foreach ($c in @(@{ FAKE_ART_EXPIRED = '1' }, @{ FAKE_ART_SHA = $other }, @{ FAKE_RUN_SHA = $other }, @{ FAKE_RUN_PATH = '.github/workflows/nightly.yml' }, @{ FAKE_RUN_CONCL = 'failure' }, @{ FAKE_RUN_EVENT = 'push' })) {
    $c['FAKE_ART_NAMES'] = 'android-debug-apk-crypto-ui'
    $k = @($c.Keys | Where-Object { $_ -ne 'FAKE_ART_NAMES' })[0]
    $r = IpRun 'cr7' @('-Crypto', '-Run', '9') $c
    CheckRun $r (Refused $r) "-Crypto -Run is refused like the default build when $k is $($c[$k])"
    $r = IpRun 'cr8' @('-Crypto') $c
    CheckRun $r (Refused $r) "-Crypto (listed) is refused like the default build when $k is $($c[$k])"
}
# #3070: -Sharer takes android-qa-sharer-apk the same way, saved as <sha>-qa-sharer.apk; never with -Crypto.
$three = 'android-debug-apk,android-debug-apk-crypto-ui,android-qa-sharer-apk'
$r = IpRun 'sh1' @('-Sharer') @{ FAKE_ART_NAMES = $three }
CheckRun $r ($r.Code -eq 0 -and $r.Out -match "installed PR #5 at $sha \(run 777, pull_request, QA sharer\)" -and @($r.Log | Where-Object { $_ -match '^gh run download 777 .*-n android-qa-sharer-apk -D ' }).Count -eq 1 -and $r.Log -contains "adb -s $S install -r $(Join-Path (Join-Path $dir 'ip-sh1') "$sha-qa-sharer.apk")") 'install-pr.ps1 -Sharer downloads android-qa-sharer-apk and installs it as <sha>-qa-sharer.apk'
$r = IpRun 'sh2' @('-Sharer') @{}
CheckRun $r ((Refused $r) -and $r.Out -match 'has an android-qa-sharer-apk' -and -not ($r.Log -match 'run download')) '-Sharer refuses a run without the sharer APK, and names it'
$r = IpRun 'sh3' @('-Sharer', '-Run', '9') @{ FAKE_ART_NAMES = $three; FAKE_RUN_CONCL = 'failure' }
CheckRun $r (Refused $r) '-Sharer -Run is refused like the default build for a failed run'
$r = IpRun 'sh4' @('-Sharer', '-Crypto') @{ FAKE_ART_NAMES = $three }
CheckRun $r ((Refused $r) -and $r.Out -match 'not both' -and $r.Log.Count -eq 0) '-Sharer with -Crypto is refused before anything runs'

# ---- install-main.ps1 (#2884)
$apkM = Join-Path $dir 'apkm1'
$r = Run 'install-main.ps1' @('-Serial', $S, '-ApkDir', $apkM) @{ FAKE_RUN_SHA = $sha; FAKE_MAIN = $sha }
CheckRun $r ($r.Code -eq 0 -and $r.Out -match "installed main at $sha" -and $r.Out -notmatch 'note:' -and ($r.Log -contains "adb -s $S install -r $(Join-Path (Join-Path $apkM "main-$($sha.Substring(0, 7))") "main-$sha.apk")")) 'install-main.ps1 installs the APK of the newest run on main, saved in a main-<sha7> folder disk-sweep covers'
Check (@($r.Log | Where-Object { $_ -match '^gh run list .*--branch main .*--limit 100 ' }).Count -eq 1 -and -not ($r.Log -match 'uninstall|pm clear')) 'install-main.ps1 asks for push runs on main, and never uninstalls or clears'
$r = Run 'install-main.ps1' @('-Serial', $S, '-ApkDir', (Join-Path $dir 'apkm2')) @{ FAKE_RUN_SHA = $sha; FAKE_MAIN = $other }
CheckRun $r ($r.Code -eq 0 -and $r.Out -match "installed main at $sha" -and $r.Out -match "main's head is now $other" -and $r.Out -notmatch 'run this again') 'install-main.ps1 names the build and says main has moved on, without promising a build'
# #2884 review: ten runs with no APK (fleet and docs merges) don't hide an older run that has one; a schedule run counts.
$r = Run 'install-main.ps1' @('-Serial', $S, '-ApkDir', (Join-Path $dir 'apkm8')) @{ FAKE_RUN_SHA = $sha; FAKE_MAIN = $sha; FAKE_SKIP = '12' }
CheckRun $r ($r.Code -eq 0 -and $r.Out -match "installed main at $sha \(run 777\)") 'install-main.ps1 looks past 12 runs without an APK'
$r = Run 'install-main.ps1' @('-Serial', $S, '-ApkDir', (Join-Path $dir 'apkm9')) @{ FAKE_RUN_SHA = $sha; FAKE_MAIN = $sha; FAKE_EVENT = 'schedule' }
CheckRun $r ($r.Code -eq 0 -and $r.Out -match "installed main at $sha") 'install-main.ps1 accepts the daily schedule run on main'
# An older main-<sha7> folder is removed after an install, the newest stays.
$old = Join-Path (Join-Path $dir 'apkm10') 'main-0000000'
New-Item -ItemType Directory -Force $old | Out-Null; Set-Content (Join-Path $old 'main-x.apk') 'x'
$r = Run 'install-main.ps1' @('-Serial', $S, '-ApkDir', (Join-Path $dir 'apkm10')) @{ FAKE_RUN_SHA = $sha; FAKE_MAIN = $sha }
CheckRun $r ($r.Code -eq 0 -and -not (Test-Path $old) -and (Test-Path (Join-Path (Join-Path $dir 'apkm10') "main-$($sha.Substring(0, 7))"))) 'install-main.ps1 removes older main-* APK folders after an install'
foreach ($bad in @(@{ FAKE_EVENT = 'pull_request' }, @{ FAKE_EVENT = 'merge_group'; FAKE_BRANCH = 'gh-readonly-queue/main/pr-1' }, @{ FAKE_BRANCH = 'feature' })) {
    $bad['FAKE_RUN_SHA'] = $sha; $bad['FAKE_MAIN'] = $sha
    $r = Run 'install-main.ps1' @('-Serial', $S, '-ApkDir', (Join-Path $dir 'apkm3')) $bad
    CheckRun $r ($r.Code -eq 2 -and $r.Out -match 'none of the last 100' -and -not ($r.Log -match 'install -r|run download')) "install-main.ps1 refuses a run that isn't a push to main ($(($bad.Keys | Where-Object { $_ -in 'FAKE_EVENT', 'FAKE_BRANCH' } | ForEach-Object { "$_=$($bad[$_])" }) -join ' '))"
}
$r = Run 'install-main.ps1' @('-Serial', $S, '-ApkDir', (Join-Path $dir 'apkm4')) @{ FAKE_RUN_SHA = $sha; FAKE_MAIN = $sha; FAKE_NOAPK = '1' }
CheckRun $r ($r.Code -eq 2 -and -not ($r.Log -match 'install -r|run download')) 'install-main.ps1 refuses a run with no android-debug-apk'
$r = Run 'install-main.ps1' @('-Serial', $S, '-ApkDir', (Join-Path $dir 'apkm5')) @{ FAKE_RUN_SHA = $sha; FAKE_MAIN_FAIL = '1' }
CheckRun $r ($r.Code -eq 2 -and $r.Out -match "can't read main's head" -and -not ($r.Log -match 'run list|install -r')) 'install-main.ps1 refuses when main''s head is unreadable'
$r = Run 'install-main.ps1' @('-Serial', $S, '-ApkDir', (Join-Path $dir 'apkm6')) @{ FAKE_RUN_SHA = $sha; FAKE_MAIN = $sha; FAKE_INSTALL_FAIL = '1' }
CheckRun $r ($r.Code -eq 2 -and $r.Out -match 'install failed') 'install-main.ps1 reports a failed install'
$r = Run 'install-main.ps1' @('-Serial', $S, '-ApkDir', (Join-Path $dir 'apkm7')) @{ FAKE_RUN_SHA = $sha; FAKE_MAIN = $sha; FAKE_OFFLINE = '1' }
CheckRun $r ($r.Code -eq 2 -and -not ($r.Log -match '^gh ')) 'install-main.ps1 refuses an offline device before any gh call'

# ---- lock.ps1 (#2819)
$r = Run 'lock.ps1' @('-Serial', $S, '-Set')
CheckRun $r ($r.Code -eq 0 -and ($r.Log -contains "adb -s $S shell locksettings set-pin --old 1234 1234") -and -not ($r.Log -contains "adb -s $S shell locksettings set-pin 1234") -and ($r.Log -contains "adb -s $S shell locksettings verify --old 1234") -and $r.Out -match 'PIN set') 'lock.ps1 -Set tries --old 1234 first, stops when that works, and verifies the PIN (#3041)'
$r = Run 'lock.ps1' @('-Serial', $S, '-Clear') @{ FAKE_VERIFY = 'nomatch' }
CheckRun $r ($r.Code -eq 0 -and ($r.Log -contains "adb -s $S shell locksettings clear --old 1234") -and $r.Out -match 'PIN cleared') 'lock.ps1 -Clear clears it with --old 1234'
$r = Run 'lock.ps1' @('-Serial', $S, '-Set') @{ FAKE_FAIL = 'locksettings set-pin --old'; FAKE_VERIFY = 'afterplain' }
CheckRun $r ($r.Code -eq 0 -and ($r.Log -contains "adb -s $S shell locksettings set-pin --old 1234 1234") -and ($r.Log -contains "adb -s $S shell locksettings set-pin 1234")) 'lock.ps1 -Set on a device with no PIN falls back to the plain set-pin'
$r = Run 'lock.ps1' @('-Serial', $S, '-Set') @{ FAKE_FAIL = 'locksettings set-pin'; FAKE_VERIFY = 'nomatch' }
CheckRun $r ($r.Code -eq 1 -and $r.Out -match 'set-pin failed') 'lock.ps1 -Set exits 1 when the lock command fails'
$r = Run 'lock.ps1' @('-Serial', $S, '-Clear') @{ FAKE_FAIL = 'locksettings clear' }
CheckRun $r ($r.Code -eq 1 -and $r.Out -match 'clear failed') 'lock.ps1 -Clear exits 1 when the lock command fails'
# #3041: set-pin and clear can exit 0 and change nothing, so the result is read back with `verify --old 1234`.
foreach ($v in 'nomatch', 'nomatch0', 'silent') {
    $r = Run 'lock.ps1' @('-Serial', $S, '-Set') @{ FAKE_VERIFY = $v }
    CheckRun $r ($r.Code -eq 1 -and $r.Out -notmatch 'PIN set to' -and $r.Out -match 'not in place' -and $r.Out -match 'set-pin said' -and $r.Out -match 'verify said') "lock.ps1 -Set exits 1 and prints both outputs when set-pin exits 0 but verify says $v"
}
$r = Run 'lock.ps1' @('-Serial', $S, '-Set') @{ FAKE_VERIFY = 'noisy' }
CheckRun $r ($r.Code -eq 0 -and $r.Out -match 'PIN set to') 'lock.ps1 -Set finds the verify success line among warnings and CR/LF'
# The emulator case (#3041): --old on a device with no PIN prints an error and exits 0; verify fails; the plain call follows; verify passes.
$r = Run 'lock.ps1' @('-Serial', $S, '-Set') @{ FAKE_VERIFY = 'noisyerr' }
CheckRun $r ($r.Code -eq 0 -and -not ($r.Log -contains "adb -s $S shell locksettings set-pin 1234")) 'lock.ps1 -Set: a verify success line with a stray "error"/"fail" warning still counts (no plain set-pin follows)'
$r = Run 'lock.ps1' @('-Serial', $S, '-Set') @{ FAKE_VERIFY = 'offline' }
CheckRun $r ($r.Code -eq 1 -and $r.Out -match 'verify could not run' -and -not ($r.Log -contains "adb -s $S shell locksettings set-pin 1234")) 'lock.ps1 -Set: a verify that cannot run exits 1 and does not try the plain set-pin'
$r = Run 'lock.ps1' @('-Serial', $S, '-Clear') @{ FAKE_VERIFY = 'offline' }
CheckRun $r ($r.Code -eq 1 -and $r.Out -match 'verify could not run') 'lock.ps1 -Clear: a verify that cannot run is not taken as cleared (exit 1)'
$r = Run 'lock.ps1' @('-Serial', $S, '-Set') @{ FAKE_OLD_ERR0 = '1'; FAKE_VERIFY = 'afterplain' }
$i = @($r.Log | ForEach-Object { $_ -replace '^adb -s \S+ shell locksettings ', '' } | Where-Object { $_ })
CheckRun $r ($r.Code -eq 0 -and $r.Out -match 'PIN set to' -and ($i -join '|') -match 'set-pin --old 1234 1234\|verify --old 1234\|set-pin 1234\|verify --old 1234$') 'lock.ps1 -Set: --old exits 0 with an error, verify fails, the plain set-pin follows, verify passes, exit 0'
$r = Run 'lock.ps1' @('-Serial', $S, '-Set') @{ FAKE_OLD_ERR0 = '1'; FAKE_VERIFY = 'nomatch' }
CheckRun $r ($r.Code -eq 1 -and $r.Out -match 'not in place' -and $r.Out -notmatch 'PIN set to') 'lock.ps1 -Set exits 1 when neither set-pin call makes verify pass'
$r = Run 'lock.ps1' @('-Serial', $S, '-Clear') @{ FAKE_VERIFY = 'ok' }
CheckRun $r ($r.Code -eq 1 -and $r.Out -match 'still verifies' -and $r.Out -match 'verify said: Lock credential verified') 'lock.ps1 -Clear exits 1 and prints verify when clear exited 0 but 1234 still verifies'
$r = Run 'lock.ps1' @('-Serial', $S, '-Clear') @{ FAKE_VERIFY = 'silent' }
CheckRun $r ($r.Code -eq 0 -and $r.Out -match 'PIN cleared') 'lock.ps1 -Clear accepts a verify that says nothing (no credential left)'
# The "no PIN" branch of clear: clear fails with that text, verify fails too: exit 0.
$r = Run 'lock.ps1' @('-Serial', $S, '-Clear') @{ FAKE_CLEAR_NOPIN = '1'; FAKE_VERIFY = 'nomatch' }
CheckRun $r ($r.Code -eq 0 -and $r.Out -match 'no screen-lock PIN') 'lock.ps1 -Clear on a device with no PIN (clear fails, verify fails) exits 0'
$r = Run 'lock.ps1' @('-Serial', $S, '-Clear') @{ FAKE_CLEAR_NOPIN = '1'; FAKE_VERIFY = 'ok' }
CheckRun $r ($r.Code -eq 1 -and $r.Out -match 'still verifies') 'lock.ps1 -Clear exits 1 when clear said there was no PIN but 1234 verifies'
foreach ($a in @(@('-Set'), @('-Clear'))) {
    $r = Run 'lock.ps1' (@('-Serial', $S) + $a) @{ FAKE_PHONE = '1' }
    $calls = @($r.Log | Where-Object { $_ -match '^adb ' })
    CheckRun $r ($r.Code -eq 2 -and -not ($r.Log -match 'locksettings') -and $calls.Count -gt 0) "lock.ps1 $($a[0]) refuses a phone before any lock command"
}
foreach ($a in @(@(), @('-Set', '-Clear'))) {
    $r = Run 'lock.ps1' (@('-Serial', $S) + $a)
    CheckRun $r ($r.Code -eq 2 -and @($r.Log | Where-Object { $_ -match '^adb' }).Count -eq 0) "lock.ps1 with '$($a -join ' ')' is refused before any adb call"
}
$r = Run 'lock.ps1' @('-Serial', $S, '-Set', '-Pin', '9999')
CheckRun $r (-not ($r.Log -match '9999') -and ($r.Log -contains "adb -s $S shell locksettings set-pin --old 1234 1234")) 'lock.ps1 has no PIN parameter: another PIN is never sent'

# ---- language.ps1 (#3034): the per-app locale route against the fake adb
$env:QA_LANG_STATE_DIR = Join-Path $dir 'langstate'
$env:FAKE_LOCALE_FILE = Join-Path $dir 'applocale.txt'
function Reset-Lang([string] $Start = '') {
    Remove-Item -Recurse -Force $env:QA_LANG_STATE_DIR -ErrorAction SilentlyContinue
    New-Item -ItemType Directory -Force $env:QA_LANG_STATE_DIR | Out-Null
    Set-Content -LiteralPath $env:FAKE_LOCALE_FILE -Value $Start
    foreach ($k in 'FAKE_LOCALE_NOOP', 'FAKE_LOCALE_GARBAGE') { Remove-Item "Env:$k" -ErrorAction SilentlyContinue }
}
$setCall = "adb -s $S shell cmd locale set-app-locales app.mailcrane.debug --locales ar-EG"
Reset-Lang 'en-US'
$r = Run 'language.ps1' @('-Serial', $S, '-Set', 'ar-EG')
CheckRun $r ($r.Code -eq 0 -and ($r.Log -contains $setCall) -and $r.Out -match 'previous app language on \S+ en-us' -and $r.Out -match 'per-app locale' -and $r.Out -match 'not the system language') 'language.ps1 -Set ar-EG sets it per app, prints the previous language and the method, exit 0'
CheckRun $r ((Get-Content -LiteralPath $env:FAKE_LOCALE_FILE -Raw).Trim() -eq 'ar-EG' -and -not ($r.Log -match 'setprop|\broot\b')) 'language.ps1 -Set changed the app locale and used neither root nor setprop'
# A second -Set while already in ar keeps the first original, so -Restore goes back to en-US.
$r = Run 'language.ps1' @('-Serial', $S, '-Set', 'ar')
CheckRun $r ($r.Code -eq 0 -and $r.Out -match 'previous app language on \S+ ar-eg') 'language.ps1 -Set while already in another language: exit 0, previous language printed'
$r = Run 'language.ps1' @('-Serial', $S, '-Restore')
CheckRun $r ($r.Code -eq 0 -and ($r.Log -contains "adb -s $S shell cmd locale set-app-locales app.mailcrane.debug --locales en-us") -and (Get-Content -LiteralPath $env:FAKE_LOCALE_FILE -Raw).Trim() -eq 'en-us') 'language.ps1 -Restore puts the first original back (read before the change), exit 0'
$r = Run 'language.ps1' @('-Serial', $S, '-Restore')
CheckRun $r ($r.Code -eq 1 -and $r.Out -match 'nothing to restore' -and -not ($r.Log -match 'set-app-locales')) 'language.ps1 -Restore twice: the second says there is nothing to restore (exit 1), changes nothing'
# An original with no per-app locale: -Restore sends no --locales (that clears the list).
Reset-Lang ''
$null = Run 'language.ps1' @('-Serial', $S, '-Set', 'ar')
$r = Run 'language.ps1' @('-Serial', $S, '-Clear')
CheckRun $r ($r.Code -eq 0 -and ($r.Log -contains "adb -s $S shell cmd locale set-app-locales app.mailcrane.debug") -and (Get-Content -LiteralPath $env:FAKE_LOCALE_FILE -Raw).Trim() -eq '') 'language.ps1 -Clear on an original with none clears the per-app list (no --locales), exit 0'
# The change did not take: exit 1 with the output.
Reset-Lang 'en-US'
$env:FAKE_LOCALE_NOOP = '1'
$r = Run 'language.ps1' @('-Serial', $S, '-Set', 'ar')
CheckRun $r ($r.Code -eq 1 -and $r.Out -match 'did not become ar' -and $r.Out -match 'get-app-locales now says: en-us') 'language.ps1 -Set exits 1 and prints the output when the read-back does not show the tag'
Remove-Item Env:FAKE_LOCALE_NOOP
# An unreadable original is warned about and never restored to a guess.
Reset-Lang 'en-US'
$env:FAKE_LOCALE_GARBAGE = '1'
$r = Run 'language.ps1' @('-Serial', $S, '-Set', 'ar')
CheckRun $r ($r.Out -match 'warning: .*could not be read') 'language.ps1 -Set warns when the original language is unreadable'
Remove-Item Env:FAKE_LOCALE_GARBAGE
$r = Run 'language.ps1' @('-Serial', $S, '-Restore')
CheckRun $r ($r.Code -eq 1 -and $r.Out -match 'warning: .*unreadable' -and -not ($r.Log -match '--locales')) 'language.ps1 -Restore of an unreadable original warns, writes no guess, exit 1'
# Android reads he back as iw: not a failure.
Reset-Lang 'en-US'
$env:FAKE_LOCALE_CANON = '1'
$r = Run 'language.ps1' @('-Serial', $S, '-Set', 'he')
CheckRun $r ($r.Code -eq 0) 'language.ps1 -Set he accepts the canonical read-back iw'
Remove-Item Env:FAKE_LOCALE_CANON
# A second -Set says it kept the earlier original; an unreadable saved original is replaced once the language can be read.
$r = Run 'language.ps1' @('-Serial', $S, '-Set', 'ar')
CheckRun $r ($r.Code -eq 0 -and $r.Out -match 'keeping the original saved by an earlier -Set \(en-us\)') 'language.ps1 -Set says it keeps the original saved by an earlier -Set'
Reset-Lang 'en-US'
Set-Content -LiteralPath (Join-Path $env:QA_LANG_STATE_DIR "qa-language-$($S -replace '[^A-Za-z0-9._-]', '_').txt") -Value '?'
$null = Run 'language.ps1' @('-Serial', $S, '-Set', 'ar')
$r = Run 'language.ps1' @('-Serial', $S, '-Restore')
CheckRun $r ($r.Code -eq 0 -and (Get-Content -LiteralPath $env:FAKE_LOCALE_FILE -Raw).Trim() -eq 'en-us') 'language.ps1: a saved "unreadable" original is replaced by the readable one, so -Restore works'
Reset-Lang 'en-US'
foreach ($bad in 'a', 'ar_EG', 'ar EG', 'ar;reboot', 'toolonglang-x', ('a' * 200), 'ar-', '12') {
    $r = Run 'language.ps1' @('-Serial', $S, '-Set', $bad)
    CheckRun $r ($r.Code -eq 2 -and @($r.Log | Where-Object { $_ -match '^adb' }).Count -eq 0) "language.ps1 refuses the tag '$($bad.Substring(0, [Math]::Min(14, $bad.Length)))' (exit 2) before any adb call"
}
foreach ($a in @(@(), @('-Restore', '-Clear', '-Set', 'ar'), @('-Set', 'ar', '-Restore'))) {
    $r = Run 'language.ps1' (@('-Serial', $S) + $a)
    CheckRun $r ($r.Code -eq 2 -and @($r.Log | Where-Object { $_ -match '^adb' }).Count -eq 0) "language.ps1 with '$($a -join ' ')' is refused before any adb call"
}
$r = Run 'language.ps1' @('-Serial', $S, '-Set', 'ar') @{ FAKE_PHONE = '1' }
CheckRun $r ($r.Code -eq 2 -and -not ($r.Log -match 'locale') ) 'language.ps1 refuses a phone before any locale command'
Remove-Item -Recurse -Force $env:QA_LANG_STATE_DIR -ErrorAction SilentlyContinue
Remove-Item Env:QA_LANG_STATE_DIR, Env:FAKE_LOCALE_FILE -ErrorAction SilentlyContinue

# ---- teardown.ps1
$r = Run 'teardown.ps1' @('-Serial', 'emulator-5554')
CheckRun $r ($r.Code -eq 0 -and ($r.Log -contains 'adb -s emulator-5554 emu kill')) 'teardown.ps1 kills a local emulator with emu kill'
$r = Run 'teardown.ps1' @('-Serial', $S)
CheckRun $r ($r.Code -eq 0 -and ($r.Log -contains "adb -s $S shell reboot -p") -and -not ($r.Log -match 'emu kill') -and $r.Out -match 'stop the VM') 'teardown.ps1 powers a remote emulator off and leaves the VM and tunnel to QA'
$r = Run 'teardown.ps1' @('-Serial', $S, '-Keep')
CheckRun $r ($r.Code -eq 0 -and -not ($r.Log -match 'reboot|emu kill')) 'teardown.ps1 -Keep leaves the emulator up'
Check ($r.Out -match 'MB of memory free|could not be read') 'teardown.ps1 reports free memory'
# A device that is gone still gets the Gradle stop and the memory report (#2125 review).
$env:QA_GRADLEW = Join-Path $dir 'gradlew.cmd'
$r = Run 'teardown.ps1' @('-Serial', $S, '-Gradle') @{ FAKE_OFFLINE = '1' }
CheckRun $r ($r.Code -eq 1 -and $r.Out -match 'offline or not connected: emulator step skipped' -and ($r.Log -contains 'gradlew --stop') -and $r.Out -match 'gradlew --stop done' -and $r.Out -match 'MB of memory free|could not be read' -and -not ($r.Log -match 'reboot|emu kill|getprop') -and ($r.Log -contains "adb disconnect $S")) 'teardown.ps1 -Gradle on an offline remote device skips the emulator step, disconnects, stops Gradle, reports memory and exits 1'
$r = Run 'teardown.ps1' @('-Serial', $S, '-Gradle') @{ FAKE_PHONE = '1' }
CheckRun $r ($r.Code -eq 2 -and -not ($r.Log -match 'gradlew|reboot')) 'teardown.ps1 still refuses a reachable phone before anything runs'
Remove-Item Env:QA_GRADLEW
# A failed power-off is reported, not called powered off (#2125 review).
$r = Run 'teardown.ps1' @('-Serial', 'emulator-5554') @{ FAKE_FAIL = '^emu kill$' }
CheckRun $r ($r.Code -eq 1 -and $r.Out -match 'emu kill failed' -and $r.Out -notmatch 'emu kill sent') 'teardown.ps1 exits 1 when emu kill fails'
$r = Run 'teardown.ps1' @('-Serial', $S) @{ FAKE_FAIL = 'reboot -p$|^disconnect ' }
CheckRun $r ($r.Code -eq 1 -and $r.Out -match 'reboot -p failed' -and $r.Out -match 'disconnect .* failed' -and $r.Out -notmatch 'powered off|disconnected;') 'teardown.ps1 exits 1 when reboot -p or disconnect fails'

# ---- run from the trusted copy (#2621): not a git checkout, so the repository comes from the current folder
$trustedFleet = Join-Path $dir 'trusted\scripts\fleet'
New-Item -ItemType Directory -Force (Join-Path $trustedFleet 'qa') | Out-Null
Copy-Item -LiteralPath (Join-Path $PSScriptRoot 'emu-guard.ps1'), (Join-Path $PSScriptRoot 'qa-emulators.json') -Destination $trustedFleet
Copy-Item -Path (Join-Path $qa '*.ps1') -Destination (Join-Path $trustedFleet 'qa')
Set-Content -LiteralPath (Join-Path $trustedFleet '.trusted-copy') -Value $sha
# The trusted folder sits inside a repository of its own here: the .trusted-copy marker, not git, says it's the copy.
$null = & git -C (Join-Path $dir 'trusted') init -q 2>&1
New-Item -ItemType Directory -Force (Join-Path $dir 'trusted\android') | Out-Null
Set-Content -LiteralPath (Join-Path $dir 'trusted\android\gradlew.bat') -Encoding ascii -Value "@echo off`r`necho other-gradlew %*>>`"%FAKE_LOG%`"`r`nexit /b 0"
$seatRepo = Join-Path $dir 'seat-checkout'
New-Item -ItemType Directory -Force (Join-Path $seatRepo 'android') | Out-Null
$null = & git -C $seatRepo init -q 2>&1
Set-Content -LiteralPath (Join-Path $seatRepo 'android\gradlew.bat') -Encoding ascii -Value @"
@echo off
echo branch-gradlew %*>>"%FAKE_LOG%"
exit /b 0
"@
$noRepo = Join-Path $dir 'no-repo'
New-Item -ItemType Directory -Force $noRepo | Out-Null
$ceilingBefore = $env:GIT_CEILING_DIRECTORIES; $seatBefore = $env:DEV_SYNC_SEAT; $qaBefore = $qa
# Nothing above the test folder may count as a repository (a temp folder inside a checkout would).
$env:GIT_CEILING_DIRECTORIES = $dir
Remove-Item Env:DEV_SYNC_SEAT -ErrorAction SilentlyContinue
function Get-RepoPathFrom([string] $Folder, [string] $Cwd) {
    Push-Location -LiteralPath $Cwd
    try {
        $out = & powershell -NoProfile -NonInteractive -ExecutionPolicy Bypass -Command "`$QaName = 't'; . '$Folder\common.ps1'; `$r = Get-QaRepoPath '--show-toplevel'; if (`$r) { `$r.Path + '|' + `$r.FromScript } else { 'none' }" 2>&1
    } finally { Pop-Location }
    return ((@($out) -join "`n").Trim() -replace '\\', '/')
}
try {
    $top = ((& git -C $PSScriptRoot rev-parse --path-format=absolute --show-toplevel) -replace '\\', '/').Trim()
    $seatTop = ((& git -C $seatRepo rev-parse --path-format=absolute --show-toplevel) -replace '\\', '/').Trim()
    $got = Get-RepoPathFrom $qa $seatRepo
    Check ($got -ceq "$top|True") "from a checkout the helpers still find their own repository, whatever the current folder (got $got)"
    $got = Get-RepoPathFrom (Join-Path $trustedFleet 'qa') $seatRepo
    Check ($got -ceq "$seatTop|False") "from the trusted copy they find the current folder's checkout (got $got)"
    $got = Get-RepoPathFrom (Join-Path $trustedFleet 'qa') $noRepo
    Check ($got -ceq 'none') "from the trusted copy outside any checkout they find none (got $got)"
    $qa = Join-Path $trustedFleet 'qa'
    Push-Location -LiteralPath $seatRepo
    try {
        $r = Run 'modes.ps1' @('-Serial', $S, '-Shot', 'inbox', '-Pr', '5', '-Sha', $sha)
        $shots = Join-Path $seatRepo ".worktrees\qa-artifacts\5-$($sha.Substring(0, 7))"
        CheckRun $r ($r.Code -eq 0 -and (Test-Path (Join-Path $shots 'inbox-light.png'))) 'modes.ps1 from the trusted copy saves into the current checkout''s .worktrees/qa-artifacts'
        foreach ($seat in '', 'qa', 'mailbot.review', 'mailbot.qa.2') {
            $r = Run 'teardown.ps1' @('-Serial', $S, '-Gradle') @{ DEV_SYNC_SEAT = $seat }
            CheckRun $r ($r.Code -eq 0 -and -not ($r.Log -match 'gradlew') -and $r.Out -match '-Gradle skipped: .*#2621') "teardown.ps1 -Gradle from the trusted copy (seat '$seat') runs neither the checked-out branch's wrapper nor the enclosing repository's"
        }
        Remove-Item Env:DEV_SYNC_SEAT -ErrorAction SilentlyContinue
        $r = Run 'teardown.ps1' @('-Serial', $S, '-Gradle') @{ QA_GRADLEW = (Join-Path $dir 'gradlew.cmd') }
        CheckRun $r ($r.Code -eq 0 -and ($r.Log -contains 'gradlew --stop') -and -not ($r.Log -match 'branch-gradlew|other-gradlew')) 'teardown.ps1 -Gradle from the trusted copy still stops the wrapper QA_GRADLEW names'
        Remove-Item Env:QA_GRADLEW -ErrorAction SilentlyContinue
    } finally { Pop-Location }
    Push-Location -LiteralPath $noRepo
    try {
        $r = Run 'modes.ps1' @('-Serial', $S, '-Shot', 'inbox', '-Pr', '5', '-Sha', $sha)
        CheckRun $r ($r.Code -eq 2 -and $r.Out -match 'not inside the repository') 'modes.ps1 from the trusted copy outside any checkout is refused and asks for -OutDir'
    } finally { Pop-Location }
} finally {
    $qa = $qaBefore
    if ($null -ne $ceilingBefore) { $env:GIT_CEILING_DIRECTORIES = $ceilingBefore } else { Remove-Item Env:GIT_CEILING_DIRECTORIES -ErrorAction SilentlyContinue }
    if ($null -ne $seatBefore) { $env:DEV_SYNC_SEAT = $seatBefore } else { Remove-Item Env:DEV_SYNC_SEAT -ErrorAction SilentlyContinue }
}

# ---- no helper names another package
$names = @(Get-ChildItem -LiteralPath $qa -Filter *.ps1 | ForEach-Object { Get-Content -LiteralPath $_.FullName } | Select-String -CaseSensitive -Pattern '\b(?:com|org|net)\.[a-z]+\.[a-z.]+|app\.mailcrane\.[a-z]+(?:\.[a-z]+)*' -AllMatches | ForEach-Object { $_.Matches.Value } | Sort-Object -Unique)
# navmode.ps1 (#3070) names the two system navigation-bar overlays it switches between; they are overlays, not apps.
# The QA sharer (#3070, a separate debug-only app) is the only other app named. Nothing else may be named.
$overlays = '^com\.android\.internal\.systemui\.navbar\.(threebutton|gestural)$'
Check ((@($names | Where-Object { $_ -notmatch '^app\.mailcrane\.(debug|qasharer)$' -and $_ -notmatch $overlays }).Count -eq 0)) "no helper names a package but app.mailcrane.debug, the QA sharer and navmode's two overlays (found: $($names -join ', '))"
# The QA sharer is started by share.ps1 -Links alone.
$sharerNamers = @(Get-ChildItem -LiteralPath $qa -Filter *.ps1 | Where-Object { (Get-Content -LiteralPath $_.FullName -Raw) -cmatch 'app\.mailcrane\.qasharer' } | ForEach-Object { $_.Name })
Check (($sharerNamers -join ',') -ceq 'share.ps1') "only share.ps1 names app.mailcrane.qasharer (found in: $($sharerNamers -join ', '))"
$navOnly = @(Get-ChildItem -LiteralPath $qa -Filter *.ps1 | Where-Object { $_.Name -ne 'navmode.ps1' -and (Get-Content -Raw -LiteralPath $_.FullName) -match 'systemui\.navbar' })
Check ($navOnly.Count -eq 0) "only navmode.ps1 names the navigation-bar overlays (found in: $($navOnly.Name -join ', '))"

Remove-Item -LiteralPath $dir -Recurse -Force -ErrorAction SilentlyContinue
Remove-Item Env:QA_NAVMODE_STATE_DIR -ErrorAction SilentlyContinue
if ($failed -gt 0) { Write-Output "$failed check(s) failed"; exit 1 }
Write-Output 'ok'
exit 0
