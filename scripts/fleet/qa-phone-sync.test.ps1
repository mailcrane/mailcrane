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

# adb: FAKE_DEVICES is `serial:state` pairs separated by `;`; FAKE_PHONES lists the serials that answer like a
# phone (no qemu property); FAKE_INSTALL_FAIL makes the install print a failure.
Set-Content -LiteralPath (Join-Path $dir 'adb.ps1') -Encoding utf8 -Value @'
[IO.File]::AppendAllText($env:FAKE_LOG, "adb $($args -join ' ')`r`n")
if ($args[0] -eq 'devices') {
    'List of devices attached'
    foreach ($p in ($env:FAKE_DEVICES -split ';' | Where-Object { $_ })) { $a = $p -split ':', 2; "$($a[0])`t$($a[1])" }
    exit 0
}
$serial = $args[1]
$rest = @($args | Select-Object -Skip 2)
if ($rest[0] -eq 'get-state') { 'device' }
elseif ($rest -join ' ' -like 'shell getprop ro.kernel.qemu') { if (@($env:FAKE_PHONES -split ';') -contains $serial) { '' } else { '1' } }
elseif ($rest -join ' ' -like 'shell getprop ro.boot.qemu') { '' }
elseif ($rest[0] -eq 'install') {
    if ($env:FAKE_INSTALL_FAIL) { 'Performing Streamed Install'; "Failure [$($env:FAKE_INSTALL_FAIL)]"; exit 1 }
    'Performing Streamed Install'; 'Success'
}
'@
Set-Content -LiteralPath (Join-Path $dir 'gh.ps1') -Encoding utf8 -Value @'
$all = $args -join ' '
if ($all -like 'run download *') {
    [IO.File]::AppendAllText($env:FAKE_LOG, "gh $all`r`n")
    $to = $args[[array]::IndexOf($args, '-D') + 1]
    New-Item -ItemType Directory -Force $to | Out-Null
    Set-Content -LiteralPath (Join-Path $to 'app-debug.apk') -Value "apk of run $($args[2])"
}
elseif ($all -like 'run list *') {
    if ($env:FAKE_NO_RUNS) { '[]'; exit 0 }
    '[{"databaseId":700,"headSha":"' + ('c' * 40) + '","headBranch":"main","event":"push","conclusion":"success"},{"databaseId":600,"headSha":"' + ('d' * 40) + '","headBranch":"main","event":"push","conclusion":"success"}]'
}
elseif ($all -like 'api repos/*/actions/runs/*/artifacts *') {
    if ($all -match '/runs/600/' -and -not $env:FAKE_NO_ARTIFACT) { 'android-debug-apk' } else { 'screenshot-diffs' }
}
'@
Set-Content -LiteralPath (Join-Path $dir 'aapt2.ps1') -Encoding utf8 -Value @'
if ($env:FAKE_PKG) { $env:FAKE_PKG } else { 'app.mailcrane.debug' }
'@
foreach ($tool in 'adb', 'gh', 'aapt2') {
    Set-Content -LiteralPath (Join-Path $dir "$tool.cmd") -Encoding ascii -Value @"
@echo off
echo * $tool note on stderr 1>&2
powershell -NoProfile -NonInteractive -ExecutionPolicy Bypass -File "%~dp0$tool.ps1" %*
exit /b %ERRORLEVEL%
"@
}
$env:QA_ADB = Join-Path $dir 'adb.cmd'
$env:QA_GH = Join-Path $dir 'gh.cmd'
$env:QA_AAPT2 = Join-Path $dir 'aapt2.cmd'

$n = 0
function Run([hashtable] $EnvVars, [string] $State, [string[]] $ScriptArgs = @()) {
    $script:n++
    $env:FAKE_LOG = Join-Path $dir "log-$($script:n).txt"
    [IO.File]::WriteAllText($env:FAKE_LOG, '')
    foreach ($k in 'FAKE_DEVICES', 'FAKE_PHONES', 'FAKE_INSTALL_FAIL', 'FAKE_NO_RUNS', 'FAKE_NO_ARTIFACT', 'FAKE_PKG') { Remove-Item "Env:$k" -ErrorAction SilentlyContinue }
    foreach ($k in $EnvVars.Keys) { Set-Item "Env:$k" $EnvVars[$k] }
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
CheckRun $r ((StateText $st) -eq $cur) "the state file holds the newest sha that has the artifact, not the artifact-less run (got $(StateText $st))"
CheckRun $r ($r.Log -match 'run download 600 ') 'the run with the artifact is downloaded (the docs-only run 700 has none)'
$r = Run $phone $st
CheckRun $r ($r.Code -eq 0 -and $r.Out -match 'current' -and $r.Log -notmatch ' install ') 'run again at once: current, no install'

# 2. state missing, empty, short: all install.
foreach ($case in @(@('missing', $null), @('empty', ''), @('short', "abc123`n"))) {
    $st = State "s2-$($case[0])" $case[1]
    $r = Run $phone $st
    CheckRun $r ($r.Code -eq 0 -and $r.Log -match ' install -r ' -and (StateText $st) -eq $cur) "a $($case[0]) state file installs and is rewritten"
}

# 3. no phone: nothing installed, state unchanged.
$st = State 's3' "$old`n"
foreach ($case in @(
        @('no device', @{}),
        @('only an emulator', @{ FAKE_DEVICES = '127.0.0.1:5557:device' }),
        @('an offline phone', @{ FAKE_DEVICES = 'R5CT123:offline'; FAKE_PHONES = 'R5CT123' }))) {
    $r = Run $case[1] $st
    CheckRun $r ($r.Code -eq 0 -and $r.Log -notmatch ' install ' -and $r.Log -notmatch 'run download' -and (StateText $st) -eq $old) "$($case[0]): exit 0, no install, state unchanged"
}
$r = Run @{ FAKE_DEVICES = 'R5CT123:unauthorized' } $st
CheckRun $r ($r.Code -eq 2 -and $r.Out -match 'unauthorized' -and $r.Log -notmatch ' install ' -and (StateText $st) -eq $old) 'an unauthorized phone: exit 2 with a reason, no install, state unchanged'
$r = Run @{ FAKE_DEVICES = 'R5CT123:device;R5CT456:device'; FAKE_PHONES = 'R5CT123;R5CT456' } $st
CheckRun $r ($r.Code -eq 2 -and $r.Out -match 'two phones' -and $r.Log -notmatch ' install ') 'two phones: refused, no install'
$r = Run @{ FAKE_DEVICES = '127.0.0.1:5557:device;R5CT123:device'; FAKE_PHONES = 'R5CT123' } $st
CheckRun $r ($r.Code -eq 0 -and $r.Log -match 'adb -s R5CT123 install -r ' -and $r.Log -notmatch 'adb -s 127\.0\.0\.1:5557 install') 'a phone beside an emulator: only the phone is installed on'

# 4. a failed install: exit 2, state unchanged.
$st = State 's4' "$old`n"
$r = Run ($phone + @{ FAKE_INSTALL_FAIL = 'INSTALL_FAILED_UPDATE_INCOMPATIBLE' }) $st
CheckRun $r ($r.Code -eq 2 -and $r.Out -match 'INSTALL_FAILED' -and (StateText $st) -eq $old) 'a failed install: exit 2, state unchanged'

# 5. a wrong package and a missing artifact: refused, nothing installed.
$r = Run ($phone + @{ FAKE_PKG = 'app.mailcrane' }) $st
CheckRun $r ($r.Code -eq 2 -and $r.Log -notmatch ' install ' -and (StateText $st) -eq $old) 'the release package is refused, nothing installed'
$r = Run ($phone + @{ FAKE_NO_ARTIFACT = '1' }) $st
CheckRun $r ($r.Code -eq 2 -and $r.Log -notmatch ' install ' -and (StateText $st) -eq $old) 'no run has the artifact: refused, nothing installed'
$r = Run ($phone + @{ FAKE_NO_RUNS = '1' }) $st
CheckRun $r ($r.Code -eq 2 -and $r.Log -notmatch ' install ') 'no main run at all: refused, nothing installed'

# 6. -DryRun changes nothing.
$r = Run $phone $st @('-DryRun')
CheckRun $r ($r.Code -eq 0 -and $r.Out -match 'dry run' -and $r.Log -notmatch ' install ' -and $r.Log -notmatch 'run download' -and (StateText $st) -eq $old) '-DryRun prints the plan and changes nothing'

Remove-Item -LiteralPath $dir -Recurse -Force -ErrorAction SilentlyContinue
if ($failed -gt 0) { Write-Output "$failed check(s) failed"; exit 1 }
Write-Output 'ok'
