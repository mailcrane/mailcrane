<#
.SYNOPSIS
Tests qa-batch.ps1 (#1082) against a fake adb, gh and maestro: the emulator check comes first, each PR
installs its own head's APK, the mapped screens get light, dark and 2.0x screenshots, two emulators share
the PRs, and the emulators are always put back and killed.

.EXAMPLE
scripts/fleet/qa-batch.test.ps1
Prints one line per check and exits 0, or 1 when any check failed.
#>
. (Join-Path $PSScriptRoot 'git-clean-env.ps1')
$null = Clear-GitEnv   # a hook's GIT_DIR and friends would send this test's git calls to the real repository (#2392)
$script = Join-Path $PSScriptRoot 'qa-batch.ps1'
$dir = Join-Path ([IO.Path]::GetTempPath()) "qa-batch-test-$PID"
New-Item -ItemType Directory -Force $dir, (Join-Path $dir 'apk'), (Join-Path $dir 'root') | Out-Null
$failed = 0
function Check([bool] $ok, [string] $what) {
    if ($ok) { Write-Output "ok   $what" } else { Write-Output "FAIL $what"; $script:failed++ }
}
# A check on a run: when it fails, the run's exit code, output and fake log follow the FAIL line, so a CI
# flake has a reason (#1634).
function CheckRun($Run, [bool] $ok, [string] $what) {
    Check $ok $what
    if (-not $ok) {
        Write-Output "     exit $($Run.Code)"
        Write-Output "     output:"; @("$($Run.Out)" -split "`n") | ForEach-Object { "       $_" }
        Write-Output "     log:"; @("$($Run.Log)" -split "`r?`n") | ForEach-Object { "       $_" }
        if ($Run.Lost) { Write-Output "     lost log lines: $($Run.Lost)" }
    }
}
$sha1 = 'a' * 40
$sha2 = 'b' * 40
foreach ($s in $sha1, $sha2) { Set-Content -LiteralPath (Join-Path $dir "apk/$s.apk") -Value 'apk' }

# The fakes log through Write-FakeLog: a write that fails 10 times, 50 ms apart, ends the fake with exit 97
# and leaves a note in <log>.lost, so a lost line is a visible failure, never a silent one (#1634).
$fakeLogHelper = @'
function Write-FakeLog([string] $Line) {
    for ($try = 1; $try -le 10; $try++) {
        try { [IO.File]::AppendAllText($env:FAKE_LOG, "$Line`r`n"); return } catch { Start-Sleep -Milliseconds 50 }
    }
    $note = "fake: couldn't write the log ($Line)"
    try { [IO.File]::AppendAllText("$($env:FAKE_LOG).lost", "$note`r`n") } catch {}
    [Console]::Error.WriteLine($note)
    exit 97
}
'@
# adb: logs every call; FAKE_PHONE=<serial> makes that device answer like a phone (no qemu property).
# get-state: FAKE_STATE_NOISE adds a stray line before the state, FAKE_STATE_OFFLINE answers "device offline".
Set-Content -LiteralPath (Join-Path $dir 'adb.ps1') -Encoding utf8 -Value ($fakeLogHelper + @'
$all = $args -join ' '
Write-FakeLog "adb $all"
$serial = $args[1]
$rest = @($args | Select-Object -Skip 2)
if ($rest[0] -eq 'get-state') {
    if ($env:FAKE_DOWN -and $serial -like "*$($env:FAKE_DOWN)") { exit 1 }
    if ($env:FAKE_STATE_NOISE) { '* daemon started successfully' }
    if ($env:FAKE_STATE_OFFLINE) { 'device offline' } else { 'device' }
}
elseif ($rest -join ' ' -like 'shell getprop ro.kernel.qemu') { if ($env:FAKE_PHONE -eq $serial) { '' } else { '1' } }
elseif ($rest -join ' ' -like 'shell getprop ro.boot.qemu') { '' }
elseif ($rest[0] -eq 'install') { 'Success' }
elseif ($rest -join ' ' -eq 'reverse --list') { if ($env:FAKE_NO_REVERSE -ne $serial) { "host-19 tcp:1993 tcp:1993"; "host-19 tcp:1465 tcp:1465" } }
elseif ($rest -join ' ' -like 'shell screencap*') { if ($env:FAKE_FAIL_SHOT -and $rest[3] -like "*$($env:FAKE_FAIL_SHOT)*") { exit 1 } }
elseif ($rest[0] -eq 'pull') {
    if ($env:FAKE_FAIL_SHOT -and $rest[1] -like "*$($env:FAKE_FAIL_SHOT)*") { exit 1 }
    Set-Content -LiteralPath $rest[2] -Value 'png'
}
'@)
# The real tools write to stderr (adb's "daemon not running", gh's hints): each fake is a .cmd that does
# too, then hands over to the .ps1. Windows PowerShell 5.1 under 'Stop' dies on that if the script lets it.
foreach ($tool in 'adb', 'gh', 'maestro') {
    Set-Content -LiteralPath (Join-Path $dir "$tool.cmd") -Encoding ascii -Value @"
@echo off
echo * $tool note on stderr 1>&2
powershell -NoProfile -NonInteractive -ExecutionPolicy Bypass -File "%~dp0$tool.ps1" %*
exit /b %ERRORLEVEL%
"@
}
# gh: answers PR heads, diffs and CI runs; logs only `run download`, which writes the APK. #5's head and
# main's newest push run (602) passed without an APK (#2054): the run before each (501, 601) has it.
Set-Content -LiteralPath (Join-Path $dir 'gh.ps1') -Encoding utf8 -Value ($fakeLogHelper + @'
$all = $args -join ' '
if ($all -like 'run download *') {
    Write-FakeLog "gh $all"
    $to = $args[[array]::IndexOf($args, '-D') + 1]
    New-Item -ItemType Directory -Force $to | Out-Null
    Set-Content -LiteralPath (Join-Path $to 'app-debug.apk') -Value "apk of run $($args[2])"
}
elseif ($all -like "run list * --workflow maestro.yml --commit $('a' * 40) *") { '[{"databaseId":124000,"status":"completed","conclusion":"cancelled","event":"push","url":"https://example.test/cancelled"},{"databaseId":123456,"status":"completed","conclusion":"success","event":"push","url":"https://example.test/123456"}]' }
elseif ($all -like "run list * --workflow maestro.yml --commit $('b' * 40) *") { '[]' }
elseif ($all -like "run list * --workflow maestro.yml --commit $('6' * 40) *") { exit 1 }
elseif ($all -like 'run list * --workflow maestro.yml --branch main *') { '[{"databaseId":999,"status":"completed","conclusion":"success","event":"push","url":"https://example.test/999"}]' }
elseif ($all -like 'run view 123456 *') { '{"jobs":[{"name":"flows","status":"completed","conclusion":"success"},{"name":"flows-mail","status":"completed","conclusion":"success"}]}' }
elseif ($all -like "run list * --commit $('d' * 40) *") { '502'; '501' }
elseif ($all -like 'run list * --branch main *') {
    if ($env:FAKE_MAIN_NONE) { '[]' } else { '[{"databaseId":602,"headSha":"' + ('e' * 40) + '"},{"databaseId":601,"headSha":"' + ('f' * 40) + '"}]' }
}
elseif ($all -like 'api repos/*/actions/runs/*/artifacts *') {
    if ($env:FAKE_ART_FAIL -and $all -match "/runs/$($env:FAKE_ART_FAIL)/") { exit 1 }
    if ($all -match '/runs/(501|601)/' -and -not $env:FAKE_MAIN_NONE) { 'screenshot-diffs'; 'android-debug-apk' } else { 'screenshot-diffs' }
}
elseif ($all -like 'pr view 1 *') { 'a' * 40 }
elseif ($all -like 'pr view 2 *') { 'b' * 40 }
elseif ($all -like 'pr diff 1 *') { 'android/app/src/main/java/app/mailcrane/ui/message/MessageScreen.kt' }
elseif ($all -like 'pr diff 2 *') { 'docs/readme.md' }
elseif ($all -like 'pr view 3 *') { exit 1 }
elseif ($all -like 'pr view 4 *') { 'c' * 40 }
elseif ($all -like 'pr diff 4 *') { 'docs/readme.md' }
elseif ($all -like 'pr view 5 *') { 'd' * 40 }
elseif ($all -like 'pr diff 5 *') { 'docs/readme.md' }
elseif ($all -like 'pr view 6 *') { '6' * 40 }
elseif ($all -like 'pr diff 6 *') { 'android/app/src/main/java/app/mailcrane/ui/search/SearchScreen.kt' }
elseif ($all -like 'pr view 7 *') { '7' * 40 }
elseif ($all -like 'pr diff 7 *') { 'android/app/src/main/java/app/mailcrane/ui/compose/ComposeScreen.kt' }
elseif ($all -like 'pr view 8 *') { '8' * 40 }
elseif ($all -like 'pr view 9 *') { '9' * 40 }
elseif ($all -like 'pr diff 9 *') { 'android/app/src/main/java/app/mailcrane/ui/compose/ComposeScreen.kt' }
elseif ($all -like 'pr diff 8 *') { 'android/app/src/main/java/app/mailcrane/ui/search/SearchScreen.kt'; 'android/app/src/main/java/app/mailcrane/ui/messagelist/MessageListScreen.kt'; 'android/app/src/main/java/app/mailcrane/ui/search/SearchViewModel.kt' }
'@)
Set-Content -LiteralPath (Join-Path $dir 'maestro.ps1') -Encoding utf8 -Value ($fakeLogHelper + @'
Write-FakeLog ("maestro " + ($args -join ' '))
exit 0
'@)
# emu.ps1: only `dev-mail status` is asked; FAKE_DEVMAIL_DOWN makes it say down (#2252).
Set-Content -LiteralPath (Join-Path $dir 'emu.ps1') -Encoding utf8 -Value ($fakeLogHelper + @'
Write-FakeLog ("emu " + ($args -join ' '))
if ($env:FAKE_DEVMAIL_DOWN) { exit 1 } else { exit 0 }
'@)
# java: prints its version on stderr like the real one; FAKE_JAVA_VERSION picks it (default 17.0.9).
Set-Content -LiteralPath (Join-Path $dir 'java.cmd') -Encoding ascii -Value @'
@echo off
if "%FAKE_JAVA_VERSION%"=="" (echo openjdk version "17.0.9" 2024-10-15 1>&2) else (echo %FAKE_JAVA_VERSION% 1>&2)
exit /b 0
'@
$cfgOne = Join-Path $dir 'one.json'
Set-Content -LiteralPath $cfgOne -Value '{"emulators":[{"name":"vm1","port":5557}]}'
$cfgTwo = Join-Path $dir 'two.json'
Set-Content -LiteralPath $cfgTwo -Value '{"emulators":[{"name":"vm1","port":5556},{"name":"vm2","port":5558,"fallback":true},{"name":"off","port":5560,"enabled":false}]}'

$env:QA_BATCH_ADB = Join-Path $dir 'adb.cmd'
$env:QA_BATCH_GH = Join-Path $dir 'gh.cmd'
$env:QA_BATCH_MAESTRO = Join-Path $dir 'maestro.cmd'
$env:QA_BATCH_EMU = Join-Path $dir 'emu.ps1'
$env:QA_BATCH_ROOT = Join-Path $dir 'root'
$env:QA_BATCH_JAVA = Join-Path $dir 'java.cmd'

# Each run logs to a fresh file, so it can never read an earlier run's log (#1634). -HoldLog keeps that
# file open for reading only during the run, as a scanner or indexer might: the fakes can't write it.
$runCount = 0
function Run([string[]] $ScriptArgs, [switch] $HoldLog) {
    $script:runCount++
    $env:FAKE_LOG = Join-Path $dir "log-$($script:runCount).txt"
    [IO.File]::WriteAllText($env:FAKE_LOG, '')
    $held = if ($HoldLog) { [IO.File]::Open($env:FAKE_LOG, 'Open', 'Read', 'Read') }
    try {
        $out = & powershell -NoProfile -NonInteractive -ExecutionPolicy Bypass -File $script @ScriptArgs 2>&1
        $code = $LASTEXITCODE
    } finally { if ($held) { $held.Dispose() } }
    $lostFile = "$($env:FAKE_LOG).lost"
    $lost = if (Test-Path -LiteralPath $lostFile) { (Get-Content -LiteralPath $lostFile) -join ' | ' } else { '' }
    return [pscustomobject]@{ Code = $code; Out = "$($out -join "`n")"; Log = "$(Get-Content -LiteralPath $env:FAKE_LOG -Raw)"; Lost = $lost }
}

# 1. one emulator, two PRs
$r = Run @('-Pr', '1,2', '-Config', $cfgOne, '-ApkDir', (Join-Path $dir 'apk'))
CheckRun $r ($r.Code -eq 0) "a clean run exits 0 (got $($r.Code)): $($r.Out)"
CheckRun $r ($r.Log -match "install -r .*$sha1\.apk" -and $r.Log -match "install -r .*$sha2\.apk") 'each PR installs the APK of its own head'
$q = $r.Log.IndexOf('getprop ro.kernel.qemu'); $i = $r.Log.IndexOf('install -r')
Check ($q -ge 0 -and $q -lt $i) 'the emulator check comes before the first install'
foreach ($m in 'light', 'dark', '2.0x') {
    Check (Test-Path (Join-Path $dir "root/1/message-$m.png")) "PR 1 gets message-$m.png (its path maps to the message screen)"
}
Check (Test-Path (Join-Path $dir 'root/2/inbox-light.png')) 'a PR with no mapped path gets the inbox smoke screenshots'
CheckRun $r ($r.Log -match 'font_scale 2.0' -and $r.Log -match 'uimode night yes') 'the dark and 2.0x settings are applied'
CheckRun $r ($r.Log -match 'maestro --device 127.0.0.1:5557 test .*open-thread.yaml') 'PR 1 runs the mapped open-thread flow'
CheckRun $r (-not ($r.Log -match 'emu kill')) 'a remote emulator never gets `emu kill` (needs an emulator-NNNN serial)'
CheckRun $r (($r.Log -split "`n" | Where-Object { $_ -match 'shell reboot -p' }).Count -eq 1) 'the remote emulator is powered off once at the end'
CheckRun $r ($r.Log.TrimEnd() -match 'reboot -p\s+adb disconnect \S+$') 'the power-off is followed only by the disconnect'
Check ((Test-Path (Join-Path $dir 'root/batch-summary.txt'))) 'the summary file is written'
CheckRun $r ($r.Out -match "qa-pass.ps1 -Pr 1 -Sha $sha1") 'the summary names the qa-pass command on the exact head'
CheckRun $r (-not ($r.Log -match 'qa-pass')) 'the script never records a pass itself'

# 1b. a live run leaves the tool names bare: `adb` and `gh` must reach the tools on PATH, not a script
#     function of the same name (#1288: that recursed until CallDepthOverflow). The fakes go first on PATH.
$savedPath = $env:PATH
$env:PATH = "$dir;$env:PATH"
Remove-Item Env:QA_BATCH_ADB, Env:QA_BATCH_GH, Env:QA_BATCH_MAESTRO
$r = Run @('-Pr', '1', '-Config', $cfgOne, '-ApkDir', (Join-Path $dir 'apk'))
$env:PATH = $savedPath
$env:QA_BATCH_ADB = Join-Path $dir 'adb.cmd'
$env:QA_BATCH_GH = Join-Path $dir 'gh.cmd'
$env:QA_BATCH_MAESTRO = Join-Path $dir 'maestro.cmd'
CheckRun $r ($r.Code -eq 0 -and $r.Out -notmatch 'CallDepthOverflow|call depth') "bare adb and gh run the tools on PATH (got $($r.Code)): $($r.Out)"
CheckRun $r ($r.Log -match "install -r .*$sha1\.apk" -and $r.Log -match 'maestro --device') 'with bare names the run still installs and drives the emulator'

# 2a. with the fallback emulator down, the default run uses vm1 alone and never installs on or powers off vm2
$env:FAKE_DOWN = ':5558'
$r = Run @('-Pr', '1,2', '-Config', $cfgTwo, '-ApkDir', (Join-Path $dir 'apk'))
Remove-Item Env:FAKE_DOWN
CheckRun $r ($r.Log -match '-s 127.0.0.1:5556 install' -and -not ($r.Log -match '5558 (install|shell)') -and -not ($r.Log -match '5560')) 'vm2 down: the default run uses vm1 alone'
# 2a2. with both up, the default run shares the PRs: vm1 first, vm2 second
$r = Run @('-Pr', '1,2', '-Config', $cfgTwo, '-ApkDir', (Join-Path $dir 'apk'))
CheckRun $r ($r.Log -match '-s 127.0.0.1:5556 install' -and $r.Log -match '-s 127.0.0.1:5558 install' -and -not ($r.Log -match '5560')) 'both up: the default run uses vm1 and vm2'
# 2a3. a stray line before `device` (a daemon note) still counts as up (#1634)
$env:FAKE_STATE_NOISE = '1'
$r = Run @('-Pr', '1', '-Config', $cfgOne, '-ApkDir', (Join-Path $dir 'apk'))
Remove-Item Env:FAKE_STATE_NOISE
CheckRun $r ($r.Code -eq 0 -and $r.Log -match "install -r .*$sha1\.apk") 'a stray line before `device` still counts as up'
# 2a4. "device offline" is not up: the run stops before any install
$env:FAKE_STATE_OFFLINE = '1'
$r = Run @('-Pr', '1', '-Config', $cfgOne, '-ApkDir', (Join-Path $dir 'apk'))
Remove-Item Env:FAKE_STATE_OFFLINE
CheckRun $r ($r.Code -ne 0 -and $r.Log -notmatch 'install') '"device offline" is refused before any install'
# 2a5. a fake that can't write its log fails loudly (exit 97, a note), never as a silent empty log
$r = Run @('-Pr', '1', '-Config', $cfgOne, '-ApkDir', (Join-Path $dir 'apk')) -HoldLog
CheckRun $r ($r.Lost -match "fake: couldn't write the log" -and $r.Code -ne 0) 'a lost log line is reported, not silent'

# 2. with the fallback named, two emulators share the PRs; the disabled one is never used
$r = Run @('-Pr', '1,2', '-Config', $cfgTwo, '-Emulator', 'vm1,vm2', '-ApkDir', (Join-Path $dir 'apk'))
CheckRun $r ($r.Log -match '-s 127.0.0.1:5556 install' -and $r.Log -match '-s 127.0.0.1:5558 install') 'two PRs go to two emulators'
CheckRun $r (-not ($r.Log -match '127.0.0.1:5560')) 'a disabled emulator is never touched'
CheckRun $r (($r.Log -split "`n" | Where-Object { $_ -match 'shell reboot -p' }).Count -eq 2) 'both emulators are powered off'

# 2b. a failed capture leaves no stale image, and one bad PR doesn't stop the rest
$stale = Join-Path $dir 'root/1/message-dark.png'
Set-Content -LiteralPath $stale -Value 'old head'
$staleThree = Join-Path $dir 'root/3/inbox-light.png'
New-Item -ItemType Directory -Force (Split-Path $staleThree) | Out-Null
Set-Content -LiteralPath $staleThree -Value 'old head'
$env:FAKE_FAIL_SHOT = 'message-dark'
$r = Run @('-Pr', '3,1,4', '-Config', $cfgOne, '-ApkDir', (Join-Path $dir 'apk'))
Remove-Item Env:FAKE_FAIL_SHOT
Check (-not (Test-Path $stale)) 'a failed dark capture leaves no image from an earlier run'
Check (Test-Path (Join-Path $dir 'root/1/message-light.png')) 'the other modes of that PR are still taken'
CheckRun $r ($r.Out -match '#1 .*PROBLEMS: .*message dark \(screencap failed\)') 'the summary says which capture failed'
CheckRun $r ($r.Out -match '#3: SKIPPED, head not readable') 'a PR whose head can''t be read is skipped'
Check (-not (Test-Path $staleThree)) 'a PR skipped as unreadable keeps no screenshot from an earlier head'
CheckRun $r ($r.Out -match '#4 \(ccccccc.*SKIPPED, no CI APK') 'the PR after the bad ones is still handled'
CheckRun $r ($r.Code -ne 0) 'a run with a problem exits non-zero'

# 2b2. a head whose newest successful run skipped android-apk takes the newest run that has the APK (#2054)
$apkDir5 = Join-Path $dir 'apk5'
$r = Run @('-Pr', '5', '-Config', $cfgOne, '-ApkDir', $apkDir5)
CheckRun $r ($r.Code -eq 0 -and $r.Log -match 'gh run download 501 ' -and $r.Log -notmatch 'run download 502') 'a head''s APK comes from the newest run that has one, not the newest run'
CheckRun $r ($r.Log -match "install -r .*$('d' * 40)\.apk") 'that APK is installed'

# 2b3. -LatestMain: main's newest push run without an APK (a fleet-only merge) is skipped (#2054)
$apkMain = Join-Path $dir 'apkmain'
$r = Run @('-LatestMain', '-ApkDir', $apkMain)
$mainApk = Join-Path $apkMain "$('f' * 40).apk"
CheckRun $r ($r.Code -eq 0 -and $r.Log -match 'gh run download 601 ' -and $r.Log -notmatch 'run download 602') '-LatestMain downloads from the newest main run that has the APK'
CheckRun $r ((Test-Path -LiteralPath $mainApk) -and $r.Out.Trim().EndsWith($mainApk) -and $r.Out -match 'skipped 1 newer run') '-LatestMain prints the APK''s path and says it skipped a run'
CheckRun $r ($r.Log -notmatch '(?m)^(adb|maestro) ') '-LatestMain touches no emulator'
$r = Run @('-LatestMain', '-ApkDir', (Join-Path $dir 'apkdry'), '-DryRun')
CheckRun $r ($r.Code -eq 0 -and $r.Out -match 'run 601 \(fffffff' -and [string]::IsNullOrWhiteSpace($r.Log)) '-LatestMain -DryRun names the run and downloads nothing'
$env:FAKE_MAIN_NONE = '1'
$r = Run @('-LatestMain', '-ApkDir', (Join-Path $dir 'apknone'))
Remove-Item Env:FAKE_MAIN_NONE
CheckRun $r ($r.Code -ne 0 -and $r.Out -match 'android-debug-apk' -and [string]::IsNullOrWhiteSpace($r.Log)) '-LatestMain with no APK on main refuses and downloads nothing'
# A failed artifacts call (a 5xx, a rate limit) is not "no APK": it refuses instead of taking an older run.
$env:FAKE_ART_FAIL = '602'
$r = Run @('-LatestMain', '-ApkDir', (Join-Path $dir 'apkfail'))
CheckRun $r ($r.Code -ne 0 -and $r.Out -match "run 602" -and $r.Out -match 'artifacts' -and $r.Log -notmatch 'run download') '-LatestMain refuses when the artifacts call fails, without falling back to an older run'
$env:FAKE_ART_FAIL = '502'
$r = Run @('-Pr', '5', '-Config', $cfgOne, '-ApkDir', (Join-Path $dir 'apk5fail'))
CheckRun $r ($r.Code -ne 0 -and $r.Log -notmatch 'run download') '-Pr refuses likewise when a run''s artifacts call fails'
Remove-Item Env:FAKE_ART_FAIL

# 2c. a local emulator that was already running is not killed
$cfgLocal = Join-Path $dir 'local.json'
Set-Content -LiteralPath $cfgLocal -Value '{"emulators":[{"name":"l1","port":5554,"local":true}]}'
$r = Run @('-Pr', '1', '-Config', $cfgLocal, '-ApkDir', (Join-Path $dir 'apk'))
CheckRun $r ($r.Log -match 'emulator-5554 install' -and -not ($r.Log -match 'emu kill')) 'a local emulator the run did not boot is left running'

# 3. a device that isn't an emulator stops everything before any change
$env:FAKE_PHONE = '127.0.0.1:5557'
$r = Run @('-Pr', '1', '-Config', $cfgOne, '-ApkDir', (Join-Path $dir 'apk'))
Remove-Item Env:FAKE_PHONE
CheckRun $r ($r.Code -ne 0 -and $r.Out -match 'not an emulator') 'a device without the qemu property is refused'
CheckRun $r (-not ($r.Log -match 'install' -or $r.Log -match 'settings put' -or $r.Log -match 'emu kill')) 'a refused device gets no install, no setting and no kill'

# 4. a bad port is refused, and a local emulator needs an even console port
$bad = Join-Path $dir 'bad.json'
Set-Content -LiteralPath $bad -Value '{"emulators":[{"name":"x","port":80}]}'
$r = Run @('-Pr', '1', '-Config', $bad)
CheckRun $r ($r.Code -ne 0 -and $r.Out -match 'port from 1024') 'a port below 1024 is refused'
Set-Content -LiteralPath $bad -Value '{"emulators":[{"name":"l","port":5555,"local":true}]}'
$r = Run @('-Pr', '1', '-Config', $bad)
CheckRun $r ($r.Code -ne 0 -and $r.Out -match 'even console port') 'a local emulator on an odd port is refused'

# 4b. the real emulator list is vm1 alone (VM 104 is gone), and the delete-for-good flow maps to the files it uses
$realCfg = Get-Content -LiteralPath (Join-Path $PSScriptRoot 'qa-emulators.json') -Raw | ConvertFrom-Json
Check (@($realCfg.emulators).Count -eq 1 -and $realCfg.emulators[0].name -eq 'vm1') 'qa-emulators.json lists vm1 only'
$realScreens = Get-Content -LiteralPath (Join-Path $PSScriptRoot '../../android/maestro/screens.json') -Raw | ConvertFrom-Json
foreach ($f in 'MessageListScreen.kt', 'MessageListViewModel.kt', 'SelectionBar.kt', 'ThreadRow.kt') {
    $rule = @($realScreens.paths | Where-Object { $_.match -like "*/$f" })
    Check ($rule.Count -eq 1 -and @($rule[0].flows) -contains 'delete-for-good') "$f maps to the delete-for-good flow"
}
$repoRoot = (Resolve-Path (Join-Path $PSScriptRoot '..\..')).Path
# 4c. search and compose paths map to their screen and flow (#1083); a PR on search and the message list gets
#     both screens and the union of flows, each once
$r = Run @('-Pr', '6', '-Config', $cfgOne, '-DryRun')
CheckRun $r (([regex]::Matches($r.Out, '(?m)^  3\. search, light')).Count -eq 1 -and $r.Out -notmatch '3\. (inbox|compose|message),' -and $r.Out -match 'maestro test android/maestro/search-finds-message.yaml' -and $r.Out -notmatch 'compose-opens') 'a ui/search change maps to the search screen and the search-finds-message flow'
$r = Run @('-Pr', '7', '-Config', $cfgOne, '-DryRun')
CheckRun $r (([regex]::Matches($r.Out, '(?m)^  3\. compose, light')).Count -eq 1 -and $r.Out -notmatch '3\. (inbox|search|message),' -and $r.Out -match 'maestro test android/maestro/compose-opens.yaml' -and $r.Out -notmatch 'search-finds-message') 'a ui/compose change maps to the compose screen and the compose-opens flow'
$r = Run @('-Pr', '8', '-Config', $cfgOne, '-DryRun')
$flowLines = @($r.Out -split "`n" | Where-Object { $_ -match 'maestro test' })
CheckRun $r (([regex]::Matches($r.Out, '(?m)^  3\. search, light')).Count -eq 1 -and ([regex]::Matches($r.Out, '(?m)^  3\. inbox, light')).Count -eq 1 -and $flowLines.Count -eq @($flowLines | Select-Object -Unique).Count -and $r.Out -match 'search-finds-message' -and $r.Out -match 'delete-for-good') 'search and message-list paths give both screens and the union of flows, once each'

# 4d. every selector the new flows use is real (#1083): a tapped or asserted text is a string in strings.xml
#     (English) or a Fixtures subject, and a tag is a testTag in the source. Reads `tapOn`, `assertVisible`,
#     `extendedWaitUntil: visible` and `scrollUntilVisible: element` lines; strips `.*` wrappers; skips values
#     that are regexes beyond that.
function Get-FlowSelectors([string] $Path) {
    $lines = @(Get-Content -LiteralPath $Path)
    $out = New-Object Collections.Generic.List[string]
    for ($i = 0; $i -lt $lines.Count; $i++) {
        $l = $lines[$i]
        if ($l -match '^\s*-?\s*(tapOn|assertVisible):\s*"(.*)"\s*$') { $out.Add($Matches[2]) }
        elseif ($l -match '^\s*(visible|element):\s*"(.*)"\s*$') { $out.Add($Matches[2]) }
        elseif ($l -match '^\s*-?\s*(tapOn|assertVisible):\s*\n?$' -and $i + 1 -lt $lines.Count -and $lines[$i + 1] -match '^\s*id:\s*"(.*)"') { $out.Add('id:' + $Matches[1]) }
    }
    return @($out)
}
function Test-SelectorsReal([string] $FlowPath, [string] $Root, [string[]] $Extra = @()) {
    $strings = Get-Content -LiteralPath (Join-Path $Root 'android/app/src/main/res/values/strings.xml') -Raw
    $texts = @([regex]::Matches($strings, '<string [^>]*>(.*?)</string>') | ForEach-Object { [Net.WebUtility]::HtmlDecode($_.Groups[1].Value).Replace("\'", "'").Replace('\"', '"') })
    $texts += 'Lunch on Friday', 'Release plans', 'Load test mail'
    $texts += $Extra
    $kotlin = (& git -C $Root ls-files 'android/app/src/main') | Where-Object { $_ -like '*.kt' } | ForEach-Object { Get-Content -LiteralPath (Join-Path $Root $_) -Raw }
    $bad = @()
    foreach ($sel in Get-FlowSelectors $FlowPath) {
        if ($sel.StartsWith('id:')) {
            $tag = $sel.Substring(3)
            if (-not (($kotlin -join "`n").Contains("testTag(`"$tag`")"))) { $bad += $sel }
            continue
        }
        $plain = $sel
        $wrapped = $sel.StartsWith('.*') -or $sel.EndsWith('.*')
        while ($plain.StartsWith('.*')) { $plain = $plain.Substring(2) }
        while ($plain.EndsWith('.*')) { $plain = $plain.Substring(0, $plain.Length - 2) }
        if ($plain -match '[\\\[\](){}|?+^$*]') { continue }   # a regex beyond the wrappers
        # Maestro full-matches: a bare text must be a whole string, only a `.*` wrapper may match part of one.
        $hits = if ($wrapped) { @($texts | Where-Object { $_.Contains($plain) }) } else { @($texts | Where-Object { $_ -ceq $plain }) }
        if (-not $hits.Count) { $bad += $sel }
    }
    return $bad
}
foreach ($flow in 'search-finds-message', 'compose-opens') {
    $bad = Test-SelectorsReal (Join-Path $repoRoot "android/maestro/$flow.yaml") $repoRoot
    Check ($bad.Count -eq 0) "every selector in $flow.yaml is a string in strings.xml, a fixture subject or a testTag$(if ($bad.Count) { ': ' + ($bad -join ', ') })"
}
# The mail flows (#2252) and their sign-in: the same check. Beyond strings.xml they may name the text the flow
# types itself, a wait for text that never shows (a pause, never a sleep), and the remote-image fixture's
# subject and first line (tests/fixtures/mime/hidden-remote-image.eml), named here like the fixture subjects
# above: reading the file would make ci.yml's pick step run the fleet jobs for tests/fixtures too.
$mailExtra = @('Maestro undo body', 'Maestro archive body', '1993', '1465', 'maestro-never-shown-text', 'Synthetic: remote images hidden by layout tricks (#1003)', 'Each block below hides a remote image')
$mailFlows = @(Get-ChildItem -LiteralPath (Join-Path $repoRoot 'android/maestro/mail') -Filter *.yaml | ForEach-Object { "android/maestro/mail/$($_.Name)" })
Check ($mailFlows.Count -eq 4) "android/maestro/mail has the four mail flows (got $($mailFlows.Count))"
foreach ($flow in @($mailFlows) + 'android/maestro/common/start-with-dev-mail.yaml' + 'android/maestro/common/dismiss-contacts-prompt.yaml') {
    $bad = Test-SelectorsReal (Join-Path $repoRoot $flow) $repoRoot $mailExtra
    Check ($bad.Count -eq 0) "every selector in $flow is a string in strings.xml, a fixture text or a testTag$(if ($bad.Count) { ': ' + ($bad -join ', ') })"
}
$typo = Join-Path $dir 'typo.yaml'
(Get-Content -LiteralPath (Join-Path $repoRoot 'android/maestro/compose-opens.yaml')) -replace 'tapOn: "Compose"', 'tapOn: "Compoze"' | Set-Content -LiteralPath $typo
Check ((Test-SelectorsReal $typo $repoRoot) -contains 'Compoze') 'the selector check fails for a flow that taps text the app does not have'

# 4e. flows that need dev-mail (#2252): run with the docs/dev-mail.md account when emu.ps1 says it is up,
#     skipped with the reason (not failed) when it is down, and status is asked once per run
$r = Run @('-Pr', '9', '-Config', $cfgOne, '-ApkDir', (Join-Path $dir 'apk9'), '-DryRun')
CheckRun $r ($r.Code -eq 0 -and $r.Out -match 'maestro test android/maestro/compose-opens.yaml\s' -and $r.Out -match 'maestro test android/maestro/mail/send-to-self.yaml \(needs dev-mail' -and $r.Out -match 'mail/undo-send.yaml \(needs dev-mail' -and [string]::IsNullOrWhiteSpace($r.Log)) 'the dry run names the mail flows as needing dev-mail and asks nothing'
Set-Content -LiteralPath (Join-Path $dir "apk/$('9' * 40).apk") -Value 'apk'
$r = Run @('-Pr', '9', '-Config', $cfgOne, '-ApkDir', (Join-Path $dir 'apk'))
CheckRun $r ($r.Code -eq 0 -and $r.Log -match 'maestro --device 127.0.0.1:5557 test -e MAIL_USER=test@example.org -e MAIL_PASSWORD=password \S*send-to-self.yaml' -and $r.Log -match 'MAIL_PASSWORD=password \S*undo-send.yaml') 'dev-mail up: the mail flows run with the account from docs/dev-mail.md'
CheckRun $r ($r.Log -match 'test \S*compose-opens.yaml' -and $r.Log -notmatch 'MAIL_USER=\S+ -e MAIL_PASSWORD=\S+ \S*compose-opens') 'a flow without needs gets no account'
CheckRun $r (@($r.Log -split "`n" | Where-Object { $_ -match '^emu dev-mail status' }).Count -eq 1) 'dev-mail status is asked once per run'
CheckRun $r ($r.Out -match '3/3 flow\(s\) passed' -and $r.Out -notmatch 'skipped') 'all three flows count as run'
$env:FAKE_DEVMAIL_DOWN = '1'
$r = Run @('-Pr', '9', '-Config', $cfgOne, '-ApkDir', (Join-Path $dir 'apk'))
Remove-Item Env:FAKE_DEVMAIL_DOWN
CheckRun $r ($r.Code -eq 0 -and $r.Log -notmatch 'MAIL_USER' -and $r.Log -match 'test \S*compose-opens.yaml') 'dev-mail down: the mail flows are not run, the others are'
CheckRun $r ($r.Out -match '1/1 flow\(s\) passed: ready for QA' -and $r.Out -match 'skipped, not failed: flow send-to-self \(dev-mail is not running\); flow undo-send \(dev-mail is not running\)') 'dev-mail down: the summary names each skipped flow and why'
# an emulator dev-mail didn't set up (no adb reverse) skips its mail flows with the serial, not fails them
$env:FAKE_NO_REVERSE = '127.0.0.1:5557'
$r = Run @('-Pr', '9', '-Config', $cfgOne, '-ApkDir', (Join-Path $dir 'apk'))
Remove-Item Env:FAKE_NO_REVERSE
CheckRun $r ($r.Code -eq 0 -and $r.Log -notmatch 'MAIL_USER' -and $r.Log -match 'test \S*compose-opens.yaml' -and $r.Out -match '1/1 flow\(s\) passed: ready for QA' -and $r.Out -match 'flow send-to-self \(dev-mail ports are not reversed to 127\.0\.0\.1:5557\)') 'no adb reverse on the emulator: its mail flows are skipped with the serial'
CheckRun $r (@($r.Log -split "`n" | Where-Object { $_ -match 'reverse --list' }).Count -eq 1) 'adb reverse --list is asked once per emulator'
# an unknown need is skipped with a warning, never run
$mapUnknown = Join-Path $dir 'screens-unknown.json'
$m = Get-Content -LiteralPath (Join-Path $repoRoot 'android/maestro/screens.json') -Raw | ConvertFrom-Json
$m.flows.'send-to-self'.needs = 'jmap-server'
$m | ConvertTo-Json -Depth 10 | Set-Content -LiteralPath $mapUnknown -Encoding utf8
$env:QA_BATCH_MAP = $mapUnknown
$r = Run @('-Pr', '9', '-Config', $cfgOne, '-ApkDir', (Join-Path $dir 'apk'))
Remove-Item Env:QA_BATCH_MAP
CheckRun $r ($r.Code -eq 0 -and $r.Log -notmatch 'send-to-self' -and $r.Log -match 'MAIL_PASSWORD=password \S*undo-send.yaml' -and $r.Out -match "flow send-to-self \(unknown need 'jmap-server'\)") 'an unknown need is skipped with its name, never run'

# 5. a dry run runs nothing
$r = Run @('-Pr', '1', '-Config', $cfgOne, '-DryRun')
CheckRun $r ($r.Code -eq 0 -and $r.Out -match "head $sha1" -and $r.Out -match 'screencap -> qa-artifacts/1/message-dark.png') 'the dry run shows the head and the screenshot set'
CheckRun $r ([string]::IsNullOrWhiteSpace($r.Log)) 'the dry run calls no adb and no maestro'

# 6. every path rule in the real screens.json matches a tracked file (a rule on a folder that doesn't exist
#    would silently fall back to the inbox screen), and every screen and flow it names exists
$repoRoot = (Resolve-Path (Join-Path $PSScriptRoot '..\..')).Path
$realMap = Get-Content -LiteralPath (Join-Path $repoRoot 'android/maestro/screens.json') -Raw | ConvertFrom-Json
$tracked = @(& git -C $repoRoot ls-files 'android/app/src/main')
foreach ($rule in $realMap.paths) {
    $re = '^' + [regex]::Escape($rule.match).Replace('\*\*', '.*').Replace('\*', '[^/]*') + '$'
    Check (@($tracked | Where-Object { $_ -match $re }).Count -gt 0) "screens.json rule $($rule.match) matches a file"
    foreach ($sc in @($rule.screens | Where-Object { $_ })) { Check ($null -ne $realMap.screens.$sc) "screen $sc is defined" }
    foreach ($fl in @($rule.flows | Where-Object { $_ })) {
        # An entry is a path, or {file, needs} for a flow that needs dev-mail (#2252).
        $entry = $realMap.flows.$fl
        $file = if ($entry -is [string]) { $entry } else { "$($entry.file)" }
        Check ($null -ne $entry -and $file -and (Test-Path (Join-Path $repoRoot $file))) "flow $fl is defined and its file exists"
        if ($entry -isnot [string]) { Check ($entry.needs -eq 'dev-mail') "flow $fl needs a word qa-batch.ps1 knows (got '$($entry.needs)')" }
    }
}

# 7. preflight (#2321): a missing Maestro or Java stops the run before any device is touched
$wfText = Get-Content -LiteralPath (Join-Path $repoRoot '.github/workflows/maestro.yml') -Raw
$pinned = [regex]::Match($wfText, 'MAESTRO_VERSION:\s*"?([^"\s]+)').Groups[1].Value
Check ($pinned -ne '') 'the test reads the pinned Maestro version from maestro.yml'
$summaryFile = Join-Path $dir 'root/batch-summary.txt'
Set-Content -LiteralPath $summaryFile -Value 'earlier batch' -Encoding utf8
$before = [IO.File]::ReadAllBytes($summaryFile)
$savedMaestro = $env:QA_BATCH_MAESTRO
$env:QA_BATCH_MAESTRO = Join-Path $dir 'no-such-maestro'
$r = Run @('-Pr', '1,2,6', '-Config', $cfgTwo, '-ApkDir', (Join-Path $dir 'apk'))
CheckRun $r ($r.Code -eq 2) "missing Maestro exits 2 (got $($r.Code))"
CheckRun $r ($r.Out -match 'maestro' -and $r.Out.Contains($pinned) -and $r.Out -match 'releases' -and $r.Out -notmatch 'Java 17 or newer: not found') 'the message names maestro, the pinned version and the releases page'
CheckRun $r ([string]::IsNullOrWhiteSpace($r.Log)) 'a refused run (even with a fallback emulator in the config) makes no adb connect, install or boot, and runs no maestro'
Check ([Linq.Enumerable]::SequenceEqual([byte[]]$before, [byte[]][IO.File]::ReadAllBytes($summaryFile))) 'an earlier batch-summary.txt is unchanged after a refused run'
CheckRun $r ($r.Out -match '#1 \(aaaaaaa\): maestro\.yml run 123456 success: flows success, flows-mail success https://example\.test/123456') 'the fallback shows the SHA, the newest non-cancelled run and each job'
CheckRun $r ($r.Out -match 'no maestro\.yml run for bbbbbbb' -and $r.Out -match "main's, not this PR's\): run 999") 'a PR with no run says so and labels main''s run as main''s'
CheckRun $r ($r.Out -match "#6 \(6666666\): can't read the CI runs \(gh failed\)" -and $r.Out -match '#1 \(aaaaaaa\)') 'a gh failure for one PR does not stop the others'
CheckRun $r ($r.Out -match 'not a QA pass' -and $r.Out -notmatch 'qa-pass\.ps1') 'the output says CI is not a QA pass and suggests no qa-pass command'
$r = Run @('-Pr', '1', '-Config', $cfgOne, '-DryRun')
CheckRun $r ($r.Code -eq 0 -and $r.Out -match 'maestro\.yml run 123456') 'a dry run with Maestro missing exits 0 and shows the preflight'
$r = Run @('-LatestMain', '-DryRun')
CheckRun $r ($r.Code -eq 0 -and $r.Out -notmatch 'not ready') '-LatestMain is not preflighted'
$env:QA_BATCH_MAESTRO = $savedMaestro

foreach ($ver in 'openjdk version "11.0.2" 2019-01-15', 'java version "1.8.0_391"') {
    $env:FAKE_JAVA_VERSION = $ver
    $r = Run @('-Pr', '1', '-Config', $cfgOne, '-ApkDir', (Join-Path $dir 'apk'))
    CheckRun $r ($r.Code -eq 2 -and $r.Out -match 'Java 17' -and $r.Out -notmatch 'the Maestro CLI isn''t found') "Java ($ver) is too old: exit 2 naming Java 17"
}
foreach ($ver in 'openjdk version "17.0.9" 2023-10-17', 'openjdk version "21" 2023-09-19') {
    $env:FAKE_JAVA_VERSION = $ver
    $r = Run @('-Pr', '1', '-Config', $cfgOne, '-ApkDir', (Join-Path $dir 'apk'))
    CheckRun $r ($r.Code -eq 0) "Java ($ver) passes the check"
}
$env:FAKE_JAVA_VERSION = 'no version here'
$r = Run @('-Pr', '1', '-Config', $cfgOne, '-ApkDir', (Join-Path $dir 'apk'))
CheckRun $r ($r.Code -eq 2) 'unreadable java output counts as not ready'
$env:QA_BATCH_MAESTRO = Join-Path $dir 'no-such-maestro'
$env:FAKE_JAVA_VERSION = 'openjdk version "11.0.2"'
$r = Run @('-Pr', '1', '-Config', $cfgOne, '-ApkDir', (Join-Path $dir 'apk'))
CheckRun $r ($r.Code -eq 2 -and $r.Out -match 'maestro: the Maestro CLI' -and $r.Out -match 'Java 17 or newer') 'with both missing, both are named in one message'
$env:QA_BATCH_MAESTRO = $savedMaestro
Remove-Item Env:FAKE_JAVA_VERSION
$r = Run @('-Pr', '1,2', '-Config', $cfgOne, '-ApkDir', (Join-Path $dir 'apk'))
CheckRun $r ($r.Code -eq 0 -and $r.Log -match "install -r .*$sha1\.apk" -and $r.Log -match "install -r .*$sha2\.apk") 'with both present each PR still installs its own head''s APK'

Remove-Item -LiteralPath $dir -Recurse -Force
if ($failed -gt 0) { Write-Output "$failed check(s) failed"; exit 1 }
Write-Output 'all checks passed'
exit 0
