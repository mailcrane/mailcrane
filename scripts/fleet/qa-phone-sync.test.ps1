<#
.SYNOPSIS
Tests qa/phone-sync.ps1 (#2688) against a fake adb, gh and aapt2: a phone at an older sha gets one `install -r`
and its sha recorded; a second run says "current"; no phone, only an emulator, an unauthorized or offline phone,
two phones, a failed install, a wrong package and a missing artifact install nothing and leave the state alone.

.EXAMPLE
scripts/fleet/qa-phone-sync.test.ps1
Prints one line per check and exits 0, or 1 when any check failed.
#>
. (Join-Path $PSScriptRoot 'git-clean-env.ps1')
$null = Clear-GitEnv
$script = Join-Path $PSScriptRoot 'qa/phone-sync.ps1'
$dir = Join-Path ([IO.Path]::GetTempPath()) "qa-phone-sync-test-$PID"
New-Item -ItemType Directory -Force $dir | Out-Null
$failed = 0
function Check([bool] $ok, [string] $what) {
    if ($ok) { Write-Output "ok   $what" } else { Write-Output "FAIL $what"; $script:failed++ }
}
function CheckRun($Run, [bool] $ok, [string] $what) {
    Check $ok $what
    if (-not $ok) { Write-Output "     exit $($Run.Code)"; Write-Output "     output: $($Run.Out)"; Write-Output "     log: $($Run.Log)" }
}
$new = 'c' * 40   # main's newest push run, whose APK job was skipped (a docs-only push)
$cur = 'd' * 40   # the newest run that has the artifact
$old = 'e' * 40

# The fakes are plain .cmd files (no second PowerShell per call: the fleet shards have no room for a slow test).
# They write to stderr like the real tools. adb: FAKE_DEVICES names a file of `serial<TAB>state` lines; a serial
# starting with 127 answers as an emulator (ro.kernel.qemu 1), any other as a phone; FAKE_INSTALL_FAIL makes the
# install print that failure. gh: run list prints runs.json; run 600 has the artifact (700, a docs-only push, has none).
Set-Content -LiteralPath (Join-Path $dir 'adb.cmd') -Encoding ascii -Value @'
@echo off
echo * adb note on stderr 1>&2
echo adb %*>>"%FAKE_LOG%"
if "%1"=="devices" if defined FAKE_HANG (ping -n 30 127.0.0.1 >nul)
if "%1"=="devices" (echo List of devices attached& type "%FAKE_DEVICES%"& exit /b 0)
if "%3"=="get-state" (echo device& exit /b 0)
if "%4"=="getprop" if defined FAKE_GETPROP_HANG (ping -n 30 127.0.0.1 >nul)
if "%4"=="getprop" if defined FAKE_GETPROP_FAIL (echo error: closed 1>&2& exit /b 1)
if "%5"=="ro.kernel.qemu" (echo %2| findstr /b 127 >nul && (echo 1) || (echo.)& exit /b 0)
if "%5"=="ro.boot.qemu" (echo.& exit /b 0)
if "%3"=="install" (
  echo Performing Streamed Install
  if defined FAKE_INSTALL_FAIL (echo Failure [%FAKE_INSTALL_FAIL%]& exit /b 1)
  echo Success& exit /b 0
)
exit /b 0
'@
Set-Content -LiteralPath (Join-Path $dir 'gh.cmd') -Encoding ascii -Value @'
@echo off
echo * gh note on stderr 1>&2
if "%1 %2"=="run download" (
  echo gh %*>>"%FAKE_LOG%"
  mkdir "%9" 2>nul
  echo apk of run %3>"%9\app-debug.apk"
  exit /b 0
)
if "%1 %2"=="run list" (if defined FAKE_NO_RUNS (echo []) else (type "%FAKE_RUNS%")& exit /b 0)
if "%1"=="api" (
  if defined FAKE_NO_ARTIFACT (echo screenshot-diffs& exit /b 0)
  echo %2| findstr /c:"/runs/600/" >nul && (echo android-debug-apk) || (echo screenshot-diffs)
  exit /b 0
)
exit /b 0
'@
Set-Content -LiteralPath (Join-Path $dir 'aapt2.cmd') -Encoding ascii -Value @'
@echo off
if defined FAKE_PKG (echo %FAKE_PKG%) else (echo app.mailcrane.debug)
'@
Set-Content -LiteralPath (Join-Path $dir 'runs.json') -Encoding ascii -Value ('[{"databaseId":700,"headSha":"' + $new + '","headBranch":"main","event":"push","conclusion":"success"},{"databaseId":600,"headSha":"' + $cur + '","headBranch":"main","event":"push","conclusion":"success"}]')
$env:FAKE_RUNS = Join-Path $dir 'runs.json'
$env:QA_ADB = Join-Path $dir 'adb.cmd'
$env:QA_GH = Join-Path $dir 'gh.cmd'
$env:QA_AAPT2 = Join-Path $dir 'aapt2.cmd'

$n = 0
function Run([hashtable] $EnvVars, [string] $State, [string[]] $ScriptArgs = @()) {
    $script:n++
    $env:FAKE_LOG = Join-Path $dir "log-$($script:n).txt"
    [IO.File]::WriteAllText($env:FAKE_LOG, '')
    foreach ($k in 'FAKE_DEVICES', 'FAKE_PHONES', 'FAKE_INSTALL_FAIL', 'FAKE_NO_RUNS', 'FAKE_NO_ARTIFACT', 'FAKE_PKG', 'FAKE_GETPROP_FAIL', 'FAKE_HANG', 'FAKE_GETPROP_HANG') { Remove-Item "Env:$k" -ErrorAction SilentlyContinue }
    $devFile = Join-Path $dir 'devices.txt'
    [IO.File]::WriteAllText($devFile, '')
    foreach ($k in $EnvVars.Keys) { Set-Item "Env:$k" $EnvVars[$k] }
    if ($env:FAKE_DEVICES) {
        $lines = foreach ($p in ($env:FAKE_DEVICES -split ';')) { $i = $p.LastIndexOf(':'); $p.Substring(0, $i) + "`t" + $p.Substring($i + 1) }
        [IO.File]::WriteAllText($devFile, ((@($lines) -join "`r`n") + "`r`n"))
        $env:FAKE_DEVICES = $devFile
    } else { $env:FAKE_DEVICES = $devFile }
    $out = & powershell -NoProfile -NonInteractive -ExecutionPolicy Bypass -File $script -ArtifactDir $dir -StateFile $State @ScriptArgs 2>&1
    $code = $LASTEXITCODE
    [pscustomobject]@{ Code = $code; Out = "$($out -join "`n")"; Log = "$(Get-Content -LiteralPath $env:FAKE_LOG -Raw)" }
}
function State([string] $Name, $Content) {
    $p = Join-Path $dir $Name
    Remove-Item -LiteralPath $p -ErrorAction SilentlyContinue
    if ($null -ne $Content) { [IO.File]::WriteAllText($p, $Content) }
    $p
}
function StateText([string] $P) { if (Test-Path -LiteralPath $P) { [IO.File]::ReadAllText($P).Trim() } else { '<none>' } }
$phone = @{ FAKE_DEVICES = 'R5CT123:device'; FAKE_PHONES = 'R5CT123' }

# 1. a phone at an older sha: one install -r, the sha recorded; a second run is current.
$st = State 's1' "$old`n"
$r = Run $phone $st
CheckRun $r ($r.Code -eq 0 -and $r.Out -match 'installed') "an older sha installs and exits 0 ($($r.Code))"
CheckRun $r ([regex]::Matches($r.Log, 'adb -s R5CT123 install -r ').Count -eq 1) 'exactly one install -r on the phone'
CheckRun $r ($r.Log -notmatch 'uninstall|pm clear|shell pm|app\.mailcrane\b(?!\.debug)') 'no uninstall, pm clear or other package'
CheckRun $r ((StateText $st) -eq "R5CT123 $cur") "the state file holds the newest sha that has the artifact, not the artifact-less run (got $(StateText $st))"
CheckRun $r ($r.Log -match 'run download 600 ') 'the run with the artifact is downloaded (the docs-only run 700 has none)'
$r = Run $phone $st
CheckRun $r ((StateText $st) -eq "R5CT123 $cur") "the state file holds the serial and the sha (got $(StateText $st))"
CheckRun $r ($r.Code -eq 0 -and $r.Out -match 'current' -and $r.Log -notmatch ' install ') 'run again at once: current, no install'

# 2. state missing, empty, short: all install.
foreach ($case in @(@('missing', $null), @('short', "abc123`n"))) {
    $st = State "s2-$($case[0])" $case[1]
    $r = Run $phone $st
    CheckRun $r ($r.Code -eq 0 -and $r.Log -match ' install -r ' -and (StateText $st) -eq "R5CT123 $cur") "a $($case[0]) state file installs and is rewritten"
}

# 3. no phone: nothing installed, state unchanged.
$st = State 's3' "$old`n"
foreach ($case in @(
        @('no device', @{}),
        @('only an emulator', @{ FAKE_DEVICES = '127.0.0.1:5557:device' }),
        @('an offline phone', @{ FAKE_DEVICES = 'R5CT123:offline' }))) {
    $r = Run $case[1] $st
    CheckRun $r ($r.Code -eq 0 -and $r.Log -notmatch ' install ' -and $r.Log -notmatch 'run download' -and (StateText $st) -eq $old) "$($case[0]): exit 0, no install, state unchanged"
}
$r = Run @{ FAKE_DEVICES = '127.0.0.1:5557:unauthorized' } $st
CheckRun $r ($r.Code -eq 0 -and $r.Out -match 'unauthorized' -and $r.Out -notmatch 'unlock' -and $r.Log -notmatch ' install ' -and (StateText $st) -eq $old) 'an unauthorized device and no phone: not ready, exit 0, no install, state unchanged'
$r = Run @{ FAKE_DEVICES = 'R5CT123:device'; FAKE_PHONES = 'R5CT123'; FAKE_GETPROP_FAIL = '1' } $st
CheckRun $r ($r.Code -eq 0 -and $r.Out -match 'not answering' -and $r.Log -notmatch ' install ' -and $r.Log -notmatch 'run download' -and (StateText $st) -eq $old) 'a device whose getprop fails is not taken for the phone: not ready, no install, state unchanged'
$st7 = State 's7' "R5CT999 $cur`n"
$r = Run $phone $st7
CheckRun $r ($r.Code -eq 0 -and $r.Log -match 'adb -s R5CT123 install -r ' -and (StateText $st7) -eq "R5CT123 $cur") 'another phone than the recorded serial gets the install'
$r = Run @{ FAKE_DEVICES = 'R5CT123:device;R5CT456:device'; FAKE_PHONES = 'R5CT123;R5CT456' } $st
CheckRun $r ($r.Code -eq 2 -and $r.Out -match 'two phones' -and $r.Log -notmatch ' install ') 'two phones: refused, no install'
$r = Run @{ FAKE_DEVICES = '127.0.0.1:5557:device;R5CT123:device'; FAKE_PHONES = 'R5CT123' } $st
CheckRun $r ($r.Code -eq 0 -and $r.Log -match 'adb -s R5CT123 install -r ' -and $r.Log -notmatch 'adb -s 127\.0\.0\.1:5557 install') 'a phone beside an emulator: only the phone is installed on'

# 3b. #2642: no phone prints PHONE: absent; a hung adb devices is killed after 5 s and counts as absent, exit 0.
$st = State 's3b' "$old`n"
$r = Run @{} $st
CheckRun $r ($r.Code -eq 0 -and $r.Out -match 'PHONE: absent') 'no device prints PHONE: absent'
$sw = [Diagnostics.Stopwatch]::StartNew()
$r = Run @{ FAKE_HANG = '1'; FAKE_DEVICES = 'R5CT123:device'; FAKE_PHONES = 'R5CT123' } $st
CheckRun $r ($r.Code -eq 0 -and $r.Out -match 'PHONE: absent.*did not answer in 5 s' -and $r.Log -notmatch ' install ' -and (StateText $st) -eq $old -and $sw.Elapsed.TotalSeconds -lt 25) "a hung adb is killed after 5 s: absent, exit 0, no install ($([int]$sw.Elapsed.TotalSeconds) s)"
$r = Run @{ FAKE_GETPROP_HANG = '1'; FAKE_DEVICES = 'R5CT123:device'; FAKE_PHONES = 'R5CT123' } $st
CheckRun $r ($r.Code -eq 0 -and $r.Out -match 'not answering' -and $r.Log -notmatch ' install ' -and (StateText $st) -eq $old) 'a hung getprop is killed after 5 s: not ready, exit 0, no install'

# 4. a failed install: exit 2, state unchanged.
$st = State 's4' "$old`n"
$r = Run ($phone + @{ FAKE_INSTALL_FAIL = 'INSTALL_FAILED_UPDATE_INCOMPATIBLE' }) $st
CheckRun $r ($r.Code -eq 2 -and $r.Out -match 'INSTALL_FAILED' -and (StateText $st) -eq $old) 'a failed install: exit 2, state unchanged'

# 5. a wrong package and a missing artifact: refused, nothing installed.
$r = Run ($phone + @{ FAKE_PKG = 'app.mailcrane' }) $st
CheckRun $r ($r.Code -eq 2 -and $r.Log -notmatch ' install ' -and (StateText $st) -eq $old) 'the release package is refused, nothing installed'
$r = Run ($phone + @{ FAKE_NO_ARTIFACT = '1' }) $st
CheckRun $r ($r.Code -eq 2 -and $r.Log -notmatch ' install ' -and (StateText $st) -eq $old) 'no run has the artifact: refused, nothing installed'

# 6. -DryRun changes nothing.
$r = Run $phone $st @('-DryRun')
CheckRun $r ($r.Code -eq 0 -and $r.Out -match 'dry run' -and $r.Log -notmatch ' install ' -and $r.Log -notmatch 'run download' -and (StateText $st) -eq $old) '-DryRun prints the plan and changes nothing'

Remove-Item -LiteralPath $dir -Recurse -Force -ErrorAction SilentlyContinue
if ($failed -gt 0) { Write-Output "$failed check(s) failed"; exit 1 }
Write-Output 'ok'
