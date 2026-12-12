<#
.SYNOPSIS
Tests qa-flow.ps1 (#2016) against a fake adb: a clean flow with screenshots, a failing step, a wait-text
timeout, a wait-text that succeeds after some polls, a non-emulator refusal (before any other call), bad
flow lines, restoring light and 1.0 after a failure, and the 1 KB output limit.

.EXAMPLE
scripts/fleet/qa-flow.test.ps1
Prints one line per check and exits 0, or 1 when any check failed.
#>
$script = Join-Path $PSScriptRoot 'qa-flow.ps1'
$dir = Join-Path ([IO.Path]::GetTempPath()) "qa-flow-test-$PID"
New-Item -ItemType Directory -Force $dir | Out-Null
$failed = 0
function Check([bool] $ok, [string] $what) {
    if ($ok) { Write-Output "ok   $what" } else { Write-Output "FAIL $what"; $script:failed++ }
}
function CheckRun($Run, [bool] $ok, [string] $what) {
    Check $ok $what
    if (-not $ok) { Write-Output "     exit $($Run.Code)"; Write-Output "     out: $($Run.Out)"; Write-Output "     log: $($Run.Log)" }
}

# Fake adb: logs each call. FAKE_PHONE=1 answers like a phone. FAKE_TAP_FAIL=1 fails `input tap`.
# uiautomator dump shows "Inbox" from the start, and "Reply" only after FAKE_REPLY_AFTER dumps (default 1;
# "never" for a timeout).
Set-Content -LiteralPath (Join-Path $dir 'adb.ps1') -Encoding utf8 -Value @'
$all = $args -join ' '
Add-Content -LiteralPath $env:FAKE_LOG -Value "adb $all"
$rest = @($args | Select-Object -Skip 2)
$j = $rest -join ' '
if ($rest[0] -eq 'get-state') { 'device' }
elseif ($j -eq 'shell getprop ro.kernel.qemu') { if ($env:FAKE_PHONE) { '' } else { '1' } }
elseif ($j -eq 'shell getprop ro.boot.qemu') { '' }
elseif ($j -like 'shell input tap*') { if ($env:FAKE_TAP_FAIL) { exit 1 } }
elseif ($j -like 'shell uiautomator dump*') {
    $c = Join-Path (Split-Path $env:FAKE_LOG) 'dumps.txt'
    $n = 1 + $(if (Test-Path $c) { [int](Get-Content $c) } else { 0 })
    Set-Content $c $n
    $x = '<node text="Inbox" /><node content-desc="Compose" />'
    $after = if ($env:FAKE_REPLY_AFTER) { $env:FAKE_REPLY_AFTER } else { '1' }
    if ($after -ne 'never' -and $n -ge [int]$after) { $x += '<node text="Reply &amp; forward" />' }
    $x
}
elseif ($rest[0] -eq 'pull') { Set-Content -LiteralPath $rest[2] -Value 'png' }
'@
Set-Content -LiteralPath (Join-Path $dir 'adb.cmd') -Encoding ascii -Value @"
@echo off
echo * adb note on stderr 1>&2
powershell -NoProfile -NonInteractive -ExecutionPolicy Bypass -File "%~dp0adb.ps1" %*
exit /b %ERRORLEVEL%
"@
$env:QA_FLOW_ADB = Join-Path $dir 'adb.cmd'
$env:QA_FLOW_POLL_MS = '20'

$runCount = 0
function Run([string] $FlowText, [hashtable] $EnvVars = @{}, [string[]] $Extra = @('-Serial', '127.0.0.1:5557')) {
    $script:runCount++
    $n = $script:runCount
    $work = Join-Path $dir "run$n"
    New-Item -ItemType Directory -Force $work | Out-Null
    $flow = Join-Path $work 'test.flow'
    Set-Content -LiteralPath $flow -Encoding utf8 -Value $FlowText
    $env:FAKE_LOG = Join-Path $work 'log.txt'
    Set-Content -LiteralPath $env:FAKE_LOG -Value ''
    foreach ($k in 'FAKE_PHONE', 'FAKE_TAP_FAIL', 'FAKE_REPLY_AFTER') { Remove-Item "Env:$k" -ErrorAction SilentlyContinue }
    foreach ($k in $EnvVars.Keys) { Set-Item "Env:$k" $EnvVars[$k] }
    $out = & powershell -NoProfile -NonInteractive -ExecutionPolicy Bypass -File $script -Flow $flow -OutDir (Join-Path $work 'out') @Extra 2>&1
    return [pscustomobject]@{ Code = $LASTEXITCODE; Out = "$($out -join "`n")"; Log = "$(Get-Content -LiteralPath $env:FAKE_LOG -Raw)"; Work = $work }
}

# 1. a clean flow
$r = Run @'
# open a message
wait-text "Inbox" 5
tap 540 520
wait-text "Reply & forward" 5
sleep 0
text hi there
key BACK
shot one
shots msg
'@ @{ FAKE_REPLY_AFTER = '3' }
CheckRun $r ($r.Code -eq 0) "a clean flow exits 0 (got $($r.Code))"
CheckRun $r ($r.Out -match 'qa-flow: ok, 8 steps, 4 shots') 'the summary counts steps and shots'
foreach ($f in 'one', 'msg-light', 'msg-dark', 'msg-large') { Check (Test-Path (Join-Path $r.Work "out/$f.png")) "$f.png was saved" }
Check ([Text.Encoding]::UTF8.GetByteCount($r.Out) -lt 1024) 'a clean run prints under 1 KB'
Check (@($r.Out -split "`n" | Where-Object { $_ -match 'png$' }).Count -eq 4) 'the screenshot paths are listed'
CheckRun $r ($r.Log -match 'input text hi%sthere' -and $r.Log -match 'keyevent KEYCODE_BACK') 'text escapes spaces and key gets KEYCODE_'
Check ((Get-Content (Join-Path $r.Work 'dumps.txt')) -eq '3') 'wait-text polled inside the script (Inbox once, Reply twice more)'
$q = $r.Log.IndexOf('getprop ro.kernel.qemu'); $t = $r.Log.IndexOf('input tap')
Check ($q -ge 0 -and $q -lt $t) 'the emulator check comes before the first input'
Check ($r.Log.TrimEnd().EndsWith('settings put system font_scale 1.0') -and $r.Log -match 'night no') 'light and 1.0 are put back at the end'

# 2. a failing step stops the flow, names the step, and still restores light
$r = Run @'
shots a
tap 1 2
shot never
'@ @{ FAKE_TAP_FAIL = '1' }
CheckRun $r ($r.Code -eq 1 -and $r.Out -match 'FAIL step 2 \(tap 1 2\)') "a failing step exits 1 and names it (got $($r.Code))"
Check (-not (Test-Path (Join-Path $r.Work 'out/never.png'))) 'steps after the failure do not run'
Check ($r.Log.TrimEnd().EndsWith('settings put system font_scale 1.0')) 'light and 1.0 are put back after a failure'

# 3. a timeout
$sw = [Diagnostics.Stopwatch]::StartNew()
$r = Run @'
wait-text "Reply" 1
shot never
'@ @{ FAKE_REPLY_AFTER = 'never' }
CheckRun $r ($r.Code -eq 1 -and $r.Out -match "FAIL step 1 .*timeout after 1 s waiting for text 'Reply'") 'wait-text times out with a clear line'
Check ($sw.Elapsed.TotalSeconds -lt 30) 'the timeout is the one asked for'

# 4. a non-emulator is refused before any other adb call
$r = Run "tap 1 2`nshot x" @{ FAKE_PHONE = '1' }
CheckRun $r ($r.Code -eq 2 -and $r.Out -match 'not an emulator') "a phone is refused with exit 2 (got $($r.Code))"
Check ($r.Log -notmatch 'input' -and $r.Log -notmatch 'screencap' -and $r.Log -notmatch 'settings') 'no input, screenshot or setting ran on the phone'

# 5. bad flows are refused before the first tap
foreach ($bad in @('jump 1', 'tap 1', 'text rm -rf; ls', 'sleep 90', 'wait-text Inbox', 'shot ../x')) {
    $r = Run "tap 1 2`n$bad"
    CheckRun $r ($r.Code -eq 2 -and $r.Out -match 'flow line 2' -and $r.Log -notmatch 'input') "bad line '$bad' is refused before any tap"
}
$r = Run '# only comments'
Check ($r.Code -eq 2 -and $r.Out -match 'no steps') 'an empty flow is refused'

# 5b. aligned columns still parse
$r = Run "tap 540  520"
Check ($r.Code -eq 0) 'a doubled space in a step is fine'

# 6. the device config: no -Serial uses the first enabled emulator of -Config
$cfg = Join-Path $dir 'emus.json'
Set-Content -LiteralPath $cfg '{"emulators":[{"name":"off","port":5560,"enabled":false},{"name":"vm1","port":5557}]}'
$r = Run 'tap 1 2' @{} @('-Config', $cfg)
CheckRun $r ($r.Code -eq 0 -and $r.Log -match 'adb -s 127.0.0.1:5557 ') 'without -Serial the first enabled emulator is used'

# 7. the shipped example parses (a dry check: every line is a known step)
$ex = Join-Path $PSScriptRoot 'qa-flows/open-message.flow'
Check (Test-Path $ex) 'the example flow exists'
$r = Run (Get-Content -Raw $ex) @{ FAKE_REPLY_AFTER = '1' }
CheckRun $r ($r.Code -eq 0 -and $r.Out -match '3 shots') 'the example flow runs against the fake'

Remove-Item -LiteralPath $dir -Recurse -Force
if ($failed -gt 0) { Write-Output "$failed check(s) failed"; exit 1 }
Write-Output 'all checks passed'
exit 0
