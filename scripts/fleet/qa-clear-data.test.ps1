<#
.SYNOPSIS
Tests scripts/fleet/qa/clear-data.ps1 (#3062) against a fake adb: `pm clear app.mailcrane.debug` is the only
destructive call, a phone is refused before it, an offline or missing device is exit 1, `Success` is exit 0 and
`Failed` (the debug app isn't installed) is exit 1, and no parameter or text names another package.

.EXAMPLE
scripts/fleet/qa-clear-data.test.ps1
Prints one line per check and exits 0, or 1 when any check failed.
#>
$script = Join-Path $PSScriptRoot 'qa\clear-data.ps1'
$dir = Join-Path ([IO.Path]::GetTempPath()) "qa-clear-data-test-$PID"
New-Item -ItemType Directory -Force $dir | Out-Null
$failed = 0
function Check([bool] $ok, [string] $what) {
    if ($ok) { Write-Output "ok   $what" } else { Write-Output "FAIL $what"; $script:failed++ }
}
function CheckRun($Run, [bool] $ok, [string] $what) {
    Check $ok $what
    if (-not $ok) { Write-Output "     exit $($Run.Code)"; Write-Output "     out: $($Run.Out)"; Write-Output "     log: $($Run.Log -join ' | ')" }
}

# Fake adb. FAKE_PHONE=1 answers like a phone; FAKE_OFFLINE=1 makes get-state say offline; FAKE_GONE=1 makes get-state
# fail with no device; FAKE_PM is what `pm clear` prints (default Success, -none- for nothing, lines split on |); FAKE_PM_EXIT its exit code (default 0).
Set-Content -LiteralPath (Join-Path $dir 'adb.ps1') -Encoding utf8 -Value @'
$all = $args -join ' '
Add-Content -LiteralPath $env:FAKE_LOG -Value "adb $all"
if ($args[0] -ne '-s') { [Console]::Error.WriteLine('no -s'); exit 1 }
$rest = @($args | Select-Object -Skip 2)
$j = $rest -join ' '
if ($rest[0] -eq 'get-state') {
    if ($env:FAKE_GONE) { [Console]::Error.WriteLine("error: device '$($args[1])' not found"); exit 1 }
    if ($env:FAKE_OFFLINE) { 'offline' } else { 'device' }
}
elseif ($j -eq 'shell getprop ro.kernel.qemu') { if ($env:FAKE_PHONE) { '' } else { '1' } }
elseif ($j -eq 'shell getprop ro.boot.qemu') { '' }
elseif ($rest[0] -eq 'shell' -and $rest[1] -eq 'pm' -and $rest[2] -eq 'clear') {
    $say = if ($null -ne $env:FAKE_PM) { $env:FAKE_PM } else { 'Success' }
    if ($say -and $say -ne "-none-") { foreach ($l in ($say -split '\|')) { $l } }
    if ($env:FAKE_PM_EXIT) { exit ([int]$env:FAKE_PM_EXIT) }
}
exit 0
'@
Set-Content -LiteralPath (Join-Path $dir 'adb.cmd') -Encoding ascii -Value @"
@echo off
powershell -NoProfile -NonInteractive -ExecutionPolicy Bypass -File "%~dp0adb.ps1" %*
exit /b %ERRORLEVEL%
"@
$env:QA_ADB = Join-Path $dir 'adb.cmd'

$n = 0
function Run([string[]] $HelperArgs, [hashtable] $EnvVars = @{}) {
    $script:n++
    $work = Join-Path $dir "run$($script:n)"
    New-Item -ItemType Directory -Force $work | Out-Null
    $env:FAKE_LOG = Join-Path $work 'log.txt'
    Set-Content -LiteralPath $env:FAKE_LOG -Value ''
    foreach ($k in 'FAKE_PHONE', 'FAKE_OFFLINE', 'FAKE_GONE', 'FAKE_PM', 'FAKE_PM_EXIT') { Remove-Item "Env:$k" -ErrorAction SilentlyContinue }
    foreach ($k in $EnvVars.Keys) { Set-Item "Env:$k" $EnvVars[$k] }
    $o = & powershell -NoProfile -NonInteractive -ExecutionPolicy Bypass -File $script @HelperArgs 2>&1
    $code = $LASTEXITCODE
    $log = @(Get-Content -LiteralPath $env:FAKE_LOG | Where-Object { $_ })
    return [pscustomobject]@{ Code = $code; Out = (@($o) -join "`n"); Log = $log }
}
# The calls that change the device: anything but the emulator check's get-state and getprop reads.
function Get-Writes($Run) { @($Run.Log | Where-Object { $_ -notmatch ' get-state$' -and $_ -notmatch ' shell getprop ro\.(kernel|boot)\.qemu$' }) }
$S = '127.0.0.1:5557'
try {
    # ---- the script exists (a run on main, before it was added, fails here)
    Check (Test-Path -LiteralPath $script) 'qa/clear-data.ps1 exists'

    # ---- Success: one pm clear of the debug app, with the serial, exit 0, and the re-add hint
    $r = Run @('-Serial', $S)
    $w = @(Get-Writes $r)
    CheckRun $r ($r.Code -eq 0) 'Success is exit 0'
    CheckRun $r ($w.Count -eq 1 -and $w[0] -ceq "adb -s $S shell pm clear app.mailcrane.debug") 'the only destructive call is pm clear app.mailcrane.debug, with the serial'
    CheckRun $r (@($r.Log | Where-Object { $_ -notmatch "^adb -s $([regex]::Escape($S)) " }).Count -eq 0) 'every adb call carries the serial'
    $lines = @($r.Out -split "`n" | Where-Object { $_.Trim() })
    CheckRun $r ($lines.Count -eq 1 -and $lines[0] -match 'cleared' -and $lines[0] -match 'first-run' -and $lines[0] -match 'qa/account\.ps1') 'one line says the data was cleared and to add the account with qa/account.ps1'
    # A remote emulator over a tunnel and a local one are both allowed.
    $r = Run @('-Serial', 'emulator-5554')
    CheckRun $r ($r.Code -eq 0 -and (Get-Writes $r) -ccontains 'adb -s emulator-5554 shell pm clear app.mailcrane.debug') 'a local emulator serial is allowed'
    # Success among adb's noise lines still counts; Success only inside another word does not.
    $r = Run @('-Serial', $S) @{ FAKE_PM = 'WARNING: linker: something|Success' }
    CheckRun $r ($r.Code -eq 0) 'a Success line after a warning is exit 0'
    $r = Run @('-Serial', $S) @{ FAKE_PM = 'NoSuccess here' }
    CheckRun $r ($r.Code -eq 1) 'Success only inside another line is not success'

    # ---- Failed: the debug app isn't installed (pm clear prints Failed, and adb shell may still exit 0)
    $r = Run @('-Serial', $S) @{ FAKE_PM = 'Failed' }
    CheckRun $r ($r.Code -eq 1 -and $r.Out -match 'Failed' -and $r.Out -match 'app\.mailcrane\.debug' -and $r.Out -match 'installed' -and $r.Out -notmatch 'cleared on') 'Failed is exit 1 and names the debug app not being installed'
    $r = Run @('-Serial', $S) @{ FAKE_PM = 'Success'; FAKE_PM_EXIT = '1' }
    CheckRun $r ($r.Code -eq 1) 'a failed adb exit is exit 1 even with Success printed'
    $r = Run @('-Serial', $S) @{ FAKE_PM = '-none-' }
    CheckRun $r ($r.Code -eq 1 -and $r.Out -match 'no answer|nothing') 'no answer from pm clear is exit 1'
    $r = Run @('-Serial', $S) @{ FAKE_PM = 'Exception occurred while executing ''clear'':|java.lang.SecurityException: denied' }
    CheckRun $r ($r.Code -eq 1 -and $r.Out -match 'SecurityException') 'an exception is exit 1 and shown'

    # ---- a phone is refused (exit 2) before pm clear
    $r = Run @('-Serial', $S) @{ FAKE_PHONE = '1' }
    CheckRun $r ($r.Code -eq 2 -and $r.Out -match 'not an emulator' -and (Get-Writes $r).Count -eq 0) 'a phone is refused with exit 2, nothing cleared'

    # ---- offline or missing: exit 1, a clear message, nothing cleared
    $r = Run @('-Serial', $S) @{ FAKE_OFFLINE = '1' }
    CheckRun $r ($r.Code -eq 1 -and $r.Out -match 'offline or not connected' -and $r.Out -match 'nothing' -and (Get-Writes $r).Count -eq 0) 'an offline device is exit 1, nothing cleared'
    $r = Run @('-Serial', $S) @{ FAKE_GONE = '1' }
    CheckRun $r ($r.Code -eq 1 -and $r.Out -match 'offline or not connected' -and (Get-Writes $r).Count -eq 0) 'a missing device is exit 1, nothing cleared'

    # ---- no other package: no parameter takes one, and odd input is refused before any adb call
    $r = Run @('-Serial', $S, '-Package', 'app.mailcrane')
    CheckRun $r ($r.Code -ne 0 -and $r.Log.Count -eq 0) 'a -Package parameter does not exist: nothing run'
    $r = Run @('app.mailcrane')
    CheckRun $r ($r.Code -ne 0 -and $r.Log.Count -eq 0) 'a positional package name is not taken: nothing run'
    $r = Run @('-Serial', 'x;pm clear app.mailcrane')
    CheckRun $r ($r.Code -eq 2 -and $r.Out -match 'odd serial' -and $r.Log.Count -eq 0) 'an odd serial is refused before any adb call'
    $cfg = Join-Path $dir 'none.json'
    Set-Content -LiteralPath $cfg -Value '{ "emulators": [] }'
    $r = Run @('-Config', $cfg)
    CheckRun $r ($r.Code -eq 2 -and $r.Out -match 'no enabled emulator' -and $r.Log.Count -eq 0) 'no emulator in the config is refused before any adb call'
    $cfg = Join-Path $dir 'one.json'
    Set-Content -LiteralPath $cfg -Value '{ "emulators": [ { "name": "vm1", "port": 5557, "host": "127.0.0.1", "enabled": true } ] }'
    $r = Run @('-Config', $cfg)
    CheckRun $r ($r.Code -eq 0 -and (Get-Writes $r) -ccontains 'adb -s 127.0.0.1:5557 shell pm clear app.mailcrane.debug') 'without -Serial the config picks the emulator'

    $text = Get-Content -LiteralPath $script -Raw
    $ast = [System.Management.Automation.Language.Parser]::ParseFile($script, [ref]$null, [ref]$null)
    $params = @($ast.ParamBlock.Parameters | ForEach-Object { $_.Name.VariablePath.UserPath })
    Check ((@($params) -join ',') -eq 'Serial,Config') "the only parameters are -Serial and -Config (got $($params -join ','))"
    Check (@([regex]::Matches($text, '\b(?:com|org|net|io|app)\.[a-z0-9_]+(?:\.[a-z0-9_]+)*') | Where-Object { $_.Value -cne 'app.mailcrane.debug' }).Count -eq 0) 'the script names no other package, the release app included'
    Check ($text -notmatch '\bpm\s+(uninstall|disable|hide|suspend|reset-permissions)' -and $text -notmatch "'(uninstall|install|reboot|rm)'") 'the script sends no other destructive command'
}
finally {
    Remove-Item Env:QA_ADB, Env:FAKE_LOG -ErrorAction SilentlyContinue
    Remove-Item -LiteralPath $dir -Recurse -Force -ErrorAction SilentlyContinue
}
if ($failed -gt 0) { Write-Output "$failed check(s) failed"; exit 1 }
Write-Output 'all checks passed'
exit 0
