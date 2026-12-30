<#
.SYNOPSIS
Tests qa-flow.ps1 (#2016) against a fake adb: a clean flow with screenshots, a failing step, a wait-text
timeout, a wait-text that succeeds after some polls, a non-emulator refusal (before any other call), bad
flow lines, restoring light and 1.0 after a failure, the 1 KB output limit, and the font step (#3070).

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
Add-Content -LiteralPath (Join-Path (Split-Path $env:FAKE_LOG) 'times.txt') -Value "$([DateTime]::UtcNow.Ticks)|$all"
$rest = @($args | Select-Object -Skip 2)
$j = $rest -join ' '
if ($rest[0] -eq 'get-state') { 'device' }
elseif ($j -eq 'shell getprop ro.kernel.qemu') { if ($env:FAKE_PHONE) { '' } else { '1' } }
elseif ($j -eq 'shell getprop ro.boot.qemu') { '' }
elseif ($j -eq 'shell dumpsys input_method') { if ($env:FAKE_IME) { '  mInputShown=true' } else { '  mInputShown=false' } }
elseif ($j -like 'shell input tap*') { if ($env:FAKE_TAP_FAIL) { exit 1 } }
elseif ($j -like 'exec-out uiautomator dump*') {
    $c = Join-Path (Split-Path $env:FAKE_LOG) 'dumps.txt'
    $n = 1 + $(if (Test-Path $c) { [int](Get-Content $c) } else { 0 })
    Set-Content $c $n
    $x = '<node text="Inbox" /><node content-desc="Compose" />'
    if ($env:FAKE_DUMP) { $x = $env:FAKE_DUMP; $env:FAKE_REPLY_AFTER = 'never' }
    if ($env:FAKE_IDLE_ERR) { $x = 'ERROR: could not get idle state.'; $env:FAKE_REPLY_AFTER = 'never' }
    $after = if ($env:FAKE_REPLY_AFTER) { $env:FAKE_REPLY_AFTER } else { '1' }
    if ($after -ne 'never' -and $n -ge [int]$after) { $x += '<node text="Reply &amp; forward" /><node content-desc="Reply" />' }
    $x
}
elseif ($j -eq 'shell settings get system font_scale') { if ($env:FAKE_FONT0) { $env:FAKE_FONT0 } }
elseif ($j -like 'shell settings put system font_scale*' -and $env:FAKE_FONT_PUT_FAIL) { exit 1 }
elseif ($j -eq 'shell settings get system accelerometer_rotation') { if ($env:FAKE_ACCEL_NULL) { 'null' } else { '1' } }
elseif ($j -like 'shell settings put system user_rotation*') { Set-Content (Join-Path (Split-Path $env:FAKE_LOG) 'rot.txt') $rest[-1] }
elseif ($j -eq 'shell dumpsys window' -and $env:FAKE_APP) {
    # The app's state lives in app.txt once FAKE_APP seeds it: running (focused), background, dead. FAKE_FOCUS_STUCK keeps the focus after HOME.
    $c = Join-Path (Split-Path $env:FAKE_LOG) 'app.txt'
    $st = if (Test-Path $c) { (Get-Content $c).Trim() } else { $env:FAKE_APP }
    if ($st -eq 'running' -and $env:FAKE_DIALOG) { '  mCurrentFocus=Window{3c u0 app.mailcrane.debug}' }
    elseif ($st -eq 'running') { '  mCurrentFocus=Window{1a u0 app.mailcrane.debug/app.mailcrane.MainActivity}' } else { '  mCurrentFocus=Window{2b u0 com.android.launcher3/com.android.launcher3.Launcher}' }
}
elseif ($j -eq 'shell input keyevent KEYCODE_HOME' -and $env:FAKE_APP) {
    $c = Join-Path (Split-Path $env:FAKE_LOG) 'app.txt'
    $st = if (Test-Path $c) { (Get-Content $c).Trim() } else { $env:FAKE_APP }
    if ($st -eq 'running' -and -not $env:FAKE_FOCUS_STUCK) { Set-Content $c 'background' } elseif (-not (Test-Path $c)) { Set-Content $c $st }
}
elseif ($j -eq 'shell pidof app.mailcrane.debug' -and $env:FAKE_APP) {
    $c = Join-Path (Split-Path $env:FAKE_LOG) 'app.txt'
    $st = if (Test-Path $c) { (Get-Content $c).Trim() } else { $env:FAKE_APP }
    if ($env:FAKE_PIDOF_ERR -eq 'always' -or ($env:FAKE_PIDOF_ERR -eq 'after' -and (Test-Path (Join-Path (Split-Path $env:FAKE_LOG) 'killed.txt')))) { exit 255 }
    # FAKE_PIDS: what pidof prints before the first am kill; FAKE_PIDS_AFTER: what it prints after it.
    if ($env:FAKE_PIDS_AFTER -and (Test-Path (Join-Path (Split-Path $env:FAKE_LOG) 'killed.txt'))) { $env:FAKE_PIDS_AFTER }
    elseif ($st -eq 'dead') { exit 1 }
    elseif ($env:FAKE_PIDS) { $env:FAKE_PIDS }
    else { '4242' }
}
elseif ($j -eq 'shell am kill app.mailcrane.debug') {
    $c = Join-Path (Split-Path $env:FAKE_LOG) 'app.txt'
    $k = Join-Path (Split-Path $env:FAKE_LOG) 'killed.txt'
    $n = if (Test-Path $k) { [int](Get-Content $k) } else { 0 }
    Set-Content $k ($n + 1)
    # FAKE_KILL_FIRST_NOOP: the first kill does nothing (the activity had not stopped yet), a second one works.
    if (-not $env:FAKE_KILL_FAILS -and -not ($env:FAKE_KILL_FIRST_NOOP -and $n -eq 0)) { Set-Content $c 'dead' }
}
elseif ($j -eq 'shell run-as app.mailcrane.debug kill -9 4242') { $c = Join-Path (Split-Path $env:FAKE_LOG) 'app.txt'; if ($env:FAKE_RUNAS_FAILS) { [Console]::Error.WriteLine('run-as: package not debuggable: app.mailcrane.debug'); exit 1 } elseif ($env:FAKE_RUNAS_ERROR_EXIT_0) { [Console]::Error.WriteLine("kill: 4242: Operation not permitted$([char]27)[31m") } elseif ($env:FAKE_RUNAS_NO_EFFECT) { } else { Set-Content $c 'dead' } }
elseif ($j -eq 'shell run-as app.mailcrane.debug kill -9 4243') { [Console]::Error.WriteLine('kill: 4243: No such process'); exit 1 }
elseif ($j -like 'shell monkey -p app.mailcrane.debug*') { $c = Join-Path (Split-Path $env:FAKE_LOG) 'app.txt'; if (-not $env:FAKE_LAUNCH_FAILS) { Set-Content $c 'running' } }
elseif ($j -eq 'shell dumpsys window') {
    $c = Join-Path (Split-Path $env:FAKE_LOG) 'rot.txt'
    $v = if ($env:FAKE_ROT_STUCK) { 0 } elseif (Test-Path $c) { [int](Get-Content $c) } else { 0 }
    "  mUserRotation=ROTATION_0"
    if ($env:FAKE_ROT_FORMAT -eq 'mRotation') { "  mRotation=ROTATION_$($v * 90)" }
    elseif ($env:FAKE_ROT_FORMAT -eq 'number') { "  mCurrentRotation=$v" }
    else { "  mCurrentRotation=ROTATION_$($v * 90)" }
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
$env:QA_FLOW_CLEAR_MS = '20'

$runCount = 0
function Run([string] $FlowText, [hashtable] $EnvVars = @{}, [string[]] $Extra = @('-Serial', '127.0.0.1:5557'), [string[]] $OutArgs = $null, [string] $Cwd = $null) {
    $script:runCount++
    $n = $script:runCount
    $work = Join-Path $dir "run$n"
    New-Item -ItemType Directory -Force $work | Out-Null
    $flow = Join-Path $work 'test.flow'
    Set-Content -LiteralPath $flow -Encoding utf8 -Value $FlowText
    $env:FAKE_LOG = Join-Path $work 'log.txt'
    Set-Content -LiteralPath $env:FAKE_LOG -Value ''
    foreach ($k in 'FAKE_PHONE', 'FAKE_TAP_FAIL', 'FAKE_REPLY_AFTER', 'FAKE_DUMP', 'FAKE_IDLE_ERR', 'FAKE_IME', 'FAKE_ROT_STUCK', 'FAKE_ROT_FORMAT', 'FAKE_ACCEL_NULL', 'QA_FLOW_ROTATE_S', 'FAKE_APP', 'FAKE_FOCUS_STUCK', 'FAKE_KILL_FAILS', 'FAKE_LAUNCH_FAILS', 'FAKE_DIALOG', 'FAKE_PIDOF_ERR', 'FAKE_KILL_FIRST_NOOP', 'FAKE_RUNAS_FAILS', 'FAKE_RUNAS_ERROR_EXIT_0', 'FAKE_RUNAS_NO_EFFECT', 'FAKE_PIDS', 'FAKE_PIDS_AFTER', 'QA_FLOW_KILL_S', 'QA_FLOW_LAUNCH_S', 'FAKE_FONT0', 'FAKE_FONT_PUT_FAIL') { Remove-Item "Env:$k" -ErrorAction SilentlyContinue }
    foreach ($k in $EnvVars.Keys) { Set-Item "Env:$k" $EnvVars[$k] }
    if ($null -eq $OutArgs) { $OutArgs = @('-OutDir', (Join-Path $work 'out')) }
    if ($Cwd) { Push-Location $Cwd }
    $out = & powershell -NoProfile -NonInteractive -ExecutionPolicy Bypass -File $script -Flow $flow @OutArgs @Extra 2>&1
    $code = $LASTEXITCODE
    if ($Cwd) { Pop-Location }
    return [pscustomobject]@{ Code = $code; Out = "$($out -join "`n")"; Log = "$(Get-Content -LiteralPath $env:FAKE_LOG -Raw)"; Work = $work }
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

# 8. wait-text matches a whole node text, case-sensitively (review of #2048, finding 1)
$r = Run "wait-text `"Reply`" 1" @{ FAKE_DUMP = '<node text="noreply@example.com" /><node text="reply" /><node content-desc="Reply all" />' }
CheckRun $r ($r.Code -eq 1 -and $r.Out -match 'timeout') 'Reply does not pass on noreply@example.com, reply or Reply all'
$r = Run "wait-text `"Reply`" 2" @{ FAKE_DUMP = '<node text="noreply" /><node content-desc="Reply" />' }
CheckRun $r ($r.Code -eq 0) 'Reply passes on a node whose whole content-desc is Reply'

# 9. text with an apostrophe and an ampersand, as Android writes it (finding 5)
$r = Run "wait-text `"Tom's & Co`" 2" @{ FAKE_DUMP = '<node text="Tom''s &amp; Co" />' }
CheckRun $r ($r.Code -eq 0) "wait-text finds Tom's & Co written with only & escaped"

# 10. a screen that never goes idle is named in the failure (finding 6)
$r = Run "wait-text `"Inbox`" 1" @{ FAKE_IDLE_ERR = '1' }
CheckRun $r ($r.Code -eq 1 -and $r.Out -match 'never went idle') 'the idle-state error is named in the timeout'

# 11. shots settles after putting font_scale back, before the next step (finding 2)
$r = Run "shots a`nkey BACK"
$t = @(Get-Content -LiteralPath (Join-Path $r.Work 'times.txt'))
$restore = ($t | Select-String -SimpleMatch 'font_scale 1.3' | Select-Object -First 1).LineNumber
$rest1 = $t[$restore..($t.Count - 1)] | Where-Object { $_ -match 'font_scale 1\.0' } | Select-Object -First 1
$key = $t | Where-Object { $_ -match 'keyevent' } | Select-Object -First 1
$gap = if ($rest1 -and $key) { ([long]($key -split '\|')[0] - [long]($rest1 -split '\|')[0]) / 10000 } else { -1 }
Check ($gap -ge 150) "the next step waits after the font_scale restore (gap $gap ms)"

# 12. outside a repository it refuses with exit 2, not a crash (finding 3), and a relative -OutDir works (finding 4)
$nogit = Join-Path $dir 'nogit'
New-Item -ItemType Directory -Force $nogit | Out-Null
$r = Run 'shot x' @{} @('-Serial', '127.0.0.1:5557') @([string[]]@()) $nogit
CheckRun $r ($r.Code -eq 2 -and $r.Out -match 'not inside the repository') "outside a repository it refuses with exit 2 (got $($r.Code))"
$r = Run 'shot x' @{} @('-Serial', '127.0.0.1:5557') @('-OutDir', 'relout') (Join-Path $dir 'run1')
CheckRun $r ($r.Code -eq 0 -and (Test-Path (Join-Path $dir 'run1/relout/x.png'))) 'a relative -OutDir lands where the script says'

# 13. tap-text, text-env and clear (#722): the dump fixture is what uiautomator writes (bounds last in the node)
$dump = '<hierarchy><node index="0" text="Server" content-desc="" bounds="[100,400][500,480]" />' +
    '<node index="1" text="Tom''s &amp; Co" bounds="[0,0][10,10]" /><node index="2" text="" content-desc="Add account" bounds="[200,1000][600,1100]" />' +
    '<node index="3" text="Server" bounds="[100,1500][500,1580]" /><node index="4" text="Nobounds" /></hierarchy>'
$r = Run "tap-text `"Add account`" 2`ntap-text `"Server`" 2`ntap-text `"Server`" 2 last`ntap-text `"Tom's & Co`" 2" @{ FAKE_DUMP = $dump }
CheckRun $r ($r.Code -eq 0 -and $r.Out -match 'ok, 4 steps') "tap-text finds nodes by text or content-desc (exit $($r.Code))"
$taps = @($r.Log -split "`n" | Where-Object { $_ -match 'shell input tap' } | ForEach-Object { ($_ -replace '^.*input tap ', '').Trim() })
Check (($taps -join '|') -eq '400 1050|300 440|300 1540|5 5') "it taps the centre of the bounds, the first or the last match (got $($taps -join '|'))"
$r = Run "tap-text `"Missing`" 1`nshot never" @{ FAKE_DUMP = $dump }
CheckRun $r ($r.Code -eq 1 -and $r.Out -match "FAIL step 1 .*timeout after 1 s: no node with the text 'Missing' to tap") 'tap-text fails with a clear line when the text never shows'
Check ($r.Log -notmatch 'input tap' -and -not (Test-Path (Join-Path $r.Work 'out/never.png'))) 'nothing is tapped and later steps do not run'
$r = Run "tap-text `"Server`" 1" @{ FAKE_DUMP = '<node text="Server" /><node text="Other" bounds="[0,0][4,4]" />' }
CheckRun $r ($r.Code -eq 1 -and $r.Out -match 'no bounds') 'a node without bounds is named, not tapped, among nodes that have them'
$r = Run "tap-text `"Server`" 1" @{ FAKE_DUMP = '<node text="Server" /><node text="Server" bounds="[10,10][30,30]" />' }
CheckRun $r ($r.Code -eq 0 -and $r.Log -match 'input tap 20 20') 'a first match without bounds does not hide a later one that has them'
$r = Run "tap-text `"Server`" 1" @{ FAKE_IDLE_ERR = '1' }
CheckRun $r ($r.Code -eq 1 -and $r.Out -match 'never went idle') 'tap-text names an idle-state error too'
$r = Run "tap-text Server" @{}
CheckRun $r ($r.Code -eq 2 -and $r.Out -match 'tap-text needs') 'tap-text without quotes is refused before any tap'
$r = Run "tap-text `"Server`" 2" @{ FAKE_PHONE = '1' }
CheckRun $r ($r.Code -eq 2 -and $r.Out -match 'not an emulator' -and $r.Log -notmatch 'uiautomator|input') 'tap-text never runs on a phone'
$r = Run "clear`ntext-env QA_TEST_SECRET" @{ QA_TEST_SECRET = 'sEcr3t.pw' }
CheckRun $r ($r.Code -eq 0 -and $r.Log -match 'input text sEcr3t.pw' -and $r.Log -match 'keyevent KEYCODE_MOVE_END\r?\n' -and $r.Log -match 'keyevent (KEYCODE_DEL ){63}KEYCODE_DEL') 'clear presses End in a call of its own, then 64 Delete; text-env types the variable'
$tt = @(Get-Content (Join-Path $r.Work 'times.txt') | Where-Object { $_ -match 'keyevent' } | ForEach-Object { [long]($_ -split '\|')[0] })
Check ($tt.Count -eq 2 -and (($tt[1] - $tt[0]) / 10000) -ge 15) "clear waits between End and the Deletes (QA_FLOW_CLEAR_MS=20)"
$r = Run "hide-keyboard`ntap 1 2" @{ FAKE_IME = '1' }
CheckRun $r ($r.Code -eq 0 -and $r.Log -match 'input keyevent KEYCODE_BACK') 'hide-keyboard presses BACK while the keyboard shows'
$r = Run "hide-keyboard`ntap 1 2"
CheckRun $r ($r.Code -eq 0 -and $r.Log -notmatch 'KEYCODE_BACK' -and $r.Log -match 'dumpsys input_method') 'hide-keyboard sends nothing when no keyboard shows'
$r = Run "hide-keyboard now"
CheckRun $r ($r.Code -eq 2 -and $r.Out -match 'hide-keyboard takes no argument') 'hide-keyboard takes no argument'
Check ($r.Out -notmatch 'sEcr3t') 'a text-env value is never printed'
$r = Run "text-env QA_TEST_UNSET`nshot never" @{}
CheckRun $r ($r.Code -eq 1 -and $r.Out -match 'FAIL step 1 \(text-env QA_TEST_UNSET\): environment variable QA_TEST_UNSET is unset') 'an unset text-env variable fails by name'
$r = Run "text-env QA_TEST_SECRET" @{ QA_TEST_SECRET = 'bad;value' }
CheckRun $r ($r.Code -eq 1 -and $r.Out -notmatch 'bad;value') 'a value text cannot type fails without printing it'
$r = Run "text-env lower" @{}
CheckRun $r ($r.Code -eq 2) 'a lower-case variable name is refused'
# a colon (a search operator such as in:Archive) is typed as is, by text and text-env (#3001)
$r = Run "text in:Archive report`ntext-env QA_TEST_SECRET" @{ QA_TEST_SECRET = 'is:unread' }
CheckRun $r ($r.Code -eq 0 -and $r.Log -match 'input text in:Archive%sreport\r?\n' -and $r.Log -match 'input text is:unread\r?\n') 'text and text-env type a colon unquoted'
foreach ($bad in 'text in:Archive;ls', 'text a:$(id)', 'text a:`id`') {
    $r = Run "tap 1 2`n$bad"
    CheckRun $r ($r.Code -eq 2 -and $r.Log -notmatch 'input') "a colon doesn't let shell characters through: '$bad'"
}
# a slash (a JMAP session URL) is typed as is, by text and text-env (#3122); every other refused character stays refused
$r = Run "text https://a/b`ntext-env QA_TEST_SECRET" @{ QA_TEST_SECRET = 'https://127.0.0.1:1443/jmap/session' }
CheckRun $r ($r.Code -eq 0 -and $r.Log -match 'input text https://a/b\r?\n' -and $r.Log -match 'input text https://127.0.0.1:1443/jmap/session\r?\n') 'text and text-env type a slash unquoted'
foreach ($c in ';', '&', '|', "'", '"', '`', '$', '\', '<', '>', '(', ')') {
    $r = Run "tap 1 2`ntext a/b${c}c"
    CheckRun $r ($r.Code -eq 2 -and $r.Log -notmatch 'input') "a slash doesn't let $c through in text"
    $r = Run "text-env QA_TEST_SECRET" @{ QA_TEST_SECRET = "a/b${c}c" }
    CheckRun $r ($r.Code -eq 1 -and $r.Log -notmatch 'input text' -and $r.Out -notmatch [regex]::Escape("b${c}c")) "a slash doesn't let $c through in text-env"
}
$r = Run "text-env QA_TEST_SECRET" @{ QA_TEST_SECRET = 'a/b c' }
CheckRun $r ($r.Code -eq 1 -and $r.Log -notmatch 'input text') 'text-env still refuses a space'

# 14. the dump comes from `exec-out`, and a dump with no node is an error naming its bytes (#2211)
$r = Run "tap-text `"Server`" 1" @{ FAKE_DUMP = $dump }
CheckRun $r ($r.Code -eq 0 -and $r.Log -match 'adb -s 127.0.0.1:5557 exec-out uiautomator dump /dev/tty' -and $r.Log -notmatch 'shell uiautomator') 'the screen is read with exec-out uiautomator dump, not shell'
$r = Run "tap-text `"Server`" 1" @{ FAKE_DUMP = 'UI hierarchy dumped to: /dev/tty' }
CheckRun $r ($r.Code -eq 1 -and $r.Out -match 'uiautomator gave no screen XML \(\d+ bytes' -and $r.Log -notmatch 'input tap') 'a status-line-only dump fails, naming its byte count'
$r = Run "wait-text `"Inbox`" 1" @{ FAKE_DUMP = ' ' }
CheckRun $r ($r.Code -eq 1 -and $r.Out -match 'no screen XML \(\d+ bytes') 'an empty dump is reported with its bytes by wait-text too'
$r = Run "tap-text `"Server`" 1" @{ FAKE_DUMP = ('UI hierarchy dumped to: /dev/tty' + $dump + 'UI hierarchy dumped to: /dev/tty') }
CheckRun $r ($r.Code -eq 0 -and $r.Log -match 'input tap 300 440') 'the status line before the XML is dropped; the saved XML gives the text its bounds'

# 15. tap-text-if: taps a dialog that shows, goes on when it doesn't (#2211); key takes a number
$r = Run "tap-text-if `"I understand`" 1`ntap 1 2" @{ FAKE_DUMP = '<node text="I understand" bounds="[10,10][30,30]" />' }
CheckRun $r ($r.Code -eq 0 -and $r.Log -match 'input tap 20 20') 'tap-text-if taps the dialog when it shows'
$r = Run "tap-text-if `"I understand`" 1`ntap 1 2" @{ FAKE_DUMP = $dump }
CheckRun $r ($r.Code -eq 0 -and $r.Out -match 'ok, 2 steps' -and $r.Log -match 'input tap 1 2') 'tap-text-if goes on when the dialog never shows'
$r = Run "tap-text-if `"Server`" 1" @{ FAKE_DUMP = '<node text="Server" />' }
CheckRun $r ($r.Code -eq 1 -and $r.Out -match 'no bounds') 'tap-text-if still fails for a node it cannot tap'
$r = Run "tap-text-if `"I understand`" 1" @{ FAKE_DUMP = 'UI hierarchy dumped to: /dev/tty' }
CheckRun $r ($r.Code -eq 1 -and $r.Out -match 'no screen XML') 'tap-text-if does not skip when uiautomator gave no screen at all'
$r = Run "key 111`nkey back"
CheckRun $r ($r.Code -eq 0 -and $r.Log -match 'keyevent 111' -and $r.Log -match 'keyevent KEYCODE_BACK') 'key 111 is sent as the number'

# 16. adb is found from ANDROID_HOME or ANDROID_SDK_ROOT when PATH has none (#2211)
$sdk = Join-Path $dir 'sdk'
$pt = Join-Path $sdk 'platform-tools'
New-Item -ItemType Directory -Force $pt, (Join-Path $dir 'emptypath') | Out-Null
Copy-Item (Join-Path $dir 'adb.ps1') (Join-Path $pt 'adb.ps1')
Set-Content -LiteralPath (Join-Path $pt 'adb.cmd') -Encoding ascii -Value "@echo off`r`n`"%SystemRoot%\System32\WindowsPowerShell\v1.0\powershell.exe`" -NoProfile -NonInteractive -ExecutionPolicy Bypass -File `"%~dp0adb.ps1`" %*`r`nexit /b %ERRORLEVEL%"
$ps = Join-Path $PSHOME 'powershell.exe'
function Run-NoPath([hashtable] $EnvVars) {
    $flow = Join-Path $dir 'nopath.flow'
    Set-Content -LiteralPath $flow -Value 'tap 1 2'
    $env:FAKE_LOG = Join-Path $dir 'nopath.log'
    Set-Content -LiteralPath $env:FAKE_LOG -Value ''
    foreach ($k in 'FAKE_PHONE', 'FAKE_DUMP', 'FAKE_IDLE_ERR', 'FAKE_TAP_FAIL') { Remove-Item "Env:$k" -ErrorAction SilentlyContinue }
    $saved = @{}
    foreach ($k in 'PATH', 'QA_FLOW_ADB', 'ANDROID_HOME', 'ANDROID_SDK_ROOT') { $saved[$k] = [Environment]::GetEnvironmentVariable($k); Remove-Item "Env:$k" -ErrorAction SilentlyContinue }
    $env:PATH = Join-Path $dir 'emptypath'
    foreach ($k in $EnvVars.Keys) { Set-Item "Env:$k" $EnvVars[$k] }
    try { $out = & $ps -NoProfile -NonInteractive -ExecutionPolicy Bypass -File $script -Flow $flow -Serial '127.0.0.1:5557' -OutDir (Join-Path $dir 'nopath-out') 2>&1 }
    finally { foreach ($k in $saved.Keys) { if ($null -eq $saved[$k]) { Remove-Item "Env:$k" -ErrorAction SilentlyContinue } else { Set-Item "Env:$k" $saved[$k] } } }
    return [pscustomobject]@{ Code = $LASTEXITCODE; Out = "$($out -join "`n")"; Log = "$(Get-Content -LiteralPath (Join-Path $dir 'nopath.log') -Raw)" }
}
$r = Run-NoPath @{ ANDROID_HOME = $sdk }
CheckRun $r ($r.Code -eq 0 -and $r.Log -match 'input tap 1 2') 'with no adb on PATH, platform-tools of ANDROID_HOME is used'
$r = Run-NoPath @{ ANDROID_SDK_ROOT = $sdk }
CheckRun $r ($r.Code -eq 0 -and $r.Log -match 'input tap 1 2') 'platform-tools of ANDROID_SDK_ROOT is used too'
$r = Run-NoPath @{}
CheckRun $r ($r.Code -eq 2 -and $r.Out -match 'ANDROID_HOME' -and $r.Out -match 'ANDROID_SDK_ROOT') 'with neither, the refusal names both variables'

# 12. rotate (#2878)
$r = Run "rotate landscape`nshot land`nrotate portrait"
CheckRun $r ($r.Code -eq 0 -and $r.Out -match 'qa-flow: ok, 3 steps, 1 shots') "rotate parses and runs (got $($r.Code))"
$ai = $r.Log.IndexOf('accelerometer_rotation 0'); $ul = $r.Log.IndexOf('user_rotation 1')
Check ($ai -ge 0 -and $ul -gt $ai) 'auto-rotate goes off before user_rotation 1 is set'
Check ($r.Log.TrimEnd().EndsWith('accelerometer_rotation 1')) 'auto-rotate is put back as it was (1) at the end'
$r = Run "rotate landscape`nkey BACK"
Check ($r.Log -match 'user_rotation 1[\s\S]*user_rotation 0[\s\S]*accelerometer_rotation 1\s*$') 'a flow that ends in landscape gets portrait back, then auto-rotate'
$r = Run "rotate sideways" 
CheckRun $r ($r.Code -eq 2 -and $r.Out -match 'rotate needs portrait or landscape and optionally seconds, 1 to 10 \(got ''sideways''\)' -and $r.Log -notmatch 'user_rotation') 'an unknown rotate value is refused before any setting'
$r = Run "rotate" 
Check ($r.Code -eq 2) 'rotate with no value is refused'
$r = Run "rotate landscape" @{ FAKE_PHONE = '1' }
CheckRun $r ($r.Code -eq 2 -and $r.Out -match 'not an emulator' -and $r.Log -notmatch 'rotation') 'rotate on a phone is refused before any setting'
$r = Run "rotate landscape`nshot never" @{ FAKE_ROT_STUCK = '1'; QA_FLOW_ROTATE_S = '1' }
CheckRun $r ($r.Code -eq 1 -and $r.Out -match 'FAIL step 1 .*timeout after 1 s: dumpsys window never reported rotation 1') 'rotate times out when dumpsys never reports it'
Check (-not (Test-Path (Join-Path $r.Work 'out/never.png')) -and $r.Log -match 'user_rotation 0[\s\S]*accelerometer_rotation 1\s*$') 'after a rotate failure the next step does not run and portrait is put back'

foreach ($fmt in 'mRotation', 'number') {
    $r = Run "rotate landscape`nrotate portrait" @{ FAKE_ROT_FORMAT = $fmt; QA_FLOW_ROTATE_S = '2' }
    CheckRun $r ($r.Code -eq 0) "rotate reads the $fmt dumpsys format (mUserRotation= is ignored)"
}
$r = Run "rotate landscape" @{ FAKE_ACCEL_NULL = '1' }
CheckRun $r ($r.Code -eq 0 -and $r.Out -match 'WARNING: could not read accelerometer_rotation' -and $r.Log -notmatch 'accelerometer_rotation (null|1)\s*$') 'an unreadable auto-rotate setting is warned about, not guessed'

# 13. rotate with its own timeout (#2957)
$sw = [Diagnostics.Stopwatch]::StartNew()
$r = Run "rotate landscape 5`nrotate portrait 5"
CheckRun $r ($r.Code -eq 0 -and $r.Out -match 'ok, 2 steps') 'rotate takes optional seconds'
Check ($sw.Elapsed.TotalSeconds -lt 20) 'a rotation that shows at once returns without waiting for the full seconds'
foreach ($bad in 'rotate landscape 0', 'rotate landscape 11') {
    $r = Run $bad
    CheckRun $r ($r.Code -eq 2 -and $r.Out -match 'rotate' -and $r.Log -notmatch 'user_rotation') "'$bad' is refused before any setting"
}
$r = Run "rotate landscape 2" @{ FAKE_ROT_STUCK = '1'; QA_FLOW_ROTATE_S = '60' }
CheckRun $r ($r.Code -eq 1 -and $r.Out -match 'timeout after 2 s: dumpsys window never reported rotation 1') 'the seconds given, not the default, bound the wait'

# 14. kill-app and relaunch (#2974)
$r = Run "kill-app`nrelaunch" @{ FAKE_APP = 'running' }
CheckRun $r ($r.Code -eq 0 -and $r.Out -match 'qa-flow: ok, 2 steps') "kill-app then relaunch runs (got $($r.Code))"
$h = $r.Log.IndexOf('keyevent KEYCODE_HOME'); $k = $r.Log.IndexOf('am kill app.mailcrane.debug'); $m = $r.Log.IndexOf('monkey -p app.mailcrane.debug')
Check ($h -ge 0 -and $k -gt $h -and $m -gt $k) 'HOME comes before am kill, and the relaunch after it'
Check ($r.Log -match 'pidof app.mailcrane.debug' -and ([regex]::Matches($r.Log, 'am kill')).Count -eq 1) 'pidof confirms the process is gone; am kill runs once'
Check ($r.Log -notmatch 'run-as') 'run-as is not used when am kill worked'
Check (@($r.Log -split "`n" | Where-Object { $_ -match '\bam kill' -and $_ -notmatch 'am kill app\.mailcrane\.debug\s*$' }).Count -eq 0) 'am kill only ever names the debug package'
$r = Run "kill-app" @{ FAKE_APP = 'running'; FAKE_KILL_FAILS = '1'; FAKE_RUNAS_FAILS = '1'; QA_FLOW_KILL_S = '1' }
CheckRun $r ($r.Code -eq 1 -and $r.Out -match 'FAIL step 1 \(kill-app\): timeout after 1 s: pidof still finds the process') 'a process pidof still finds after am kill and run-as fails the step'
# The window is 1 s and every fake adb call takes longer: run-as is still sent after the deadline and pidof is read once more (#3149 review).
Check ($r.Log -match 'run-as app\.mailcrane\.debug kill -9 4242' -and $r.Out -match 'run-as kill failed for pid 4242 \(exit 1: run-as: package not debuggable' -and $r.Out -notmatch 'SIGKILL was sent') 'a run-as the deadline overtook is still sent, and a refused one is reported as failed, not as a kill'
# #3053: am kill spares a foreground-service process: the step kills it by pid with run-as, says so, and passes.
$r = Run "kill-app`nrelaunch" @{ FAKE_APP = 'running'; FAKE_KILL_FAILS = '1'; QA_FLOW_KILL_S = '10' }
CheckRun $r ($r.Code -eq 0 -and $r.Out -match 'SIGKILL was sent by pid with run-as' -and $r.Log -match 'run-as app\.mailcrane\.debug kill -9 4242' -and $r.Log -notmatch 'force-stop') 'a process am kill spares is killed by pid with run-as, never force-stopped'
Check (([regex]::Matches($r.Log, 'run-as')).Count -eq 1) 'run-as kill runs once'
Check (([regex]::Matches($r.Log, 'pidof')).Count -gt 3 -and ([regex]::Matches($r.Log, 'am kill')).Count -eq 2) 'am kill is retried once, not on every poll'
# #3175: a failure says what each part did, and a refused kill that exits 0 is not counted as sent.
$r = Run "kill-app" @{ FAKE_APP = 'running'; FAKE_KILL_FAILS = '1'; FAKE_RUNAS_ERROR_EXIT_0 = '1'; QA_FLOW_KILL_S = '1' }
CheckRun $r ($r.Code -eq 1 -and $r.Out -notmatch 'SIGKILL was sent' -and $r.Out -match 'run-as kill failed for pid 4242 \(exit 0: kill: 4242: Operation not permitted') 'a run-as kill that prints an error and exits 0 is a refused kill, not a sent one'
Check (-not $r.Out.Contains([string][char]27)) 'control characters in the run-as output are not printed'
# Several processes: dead only when none of the old pids is left; a new pid is a restarted process. These share runs: each run is slow.
$r = Run "kill-app" @{ FAKE_APP = 'running'; FAKE_PIDS = '4242 4243'; FAKE_PIDS_AFTER = '4242'; FAKE_RUNAS_NO_EFFECT = '1'; QA_FLOW_KILL_S = '1' }
CheckRun $r ($r.Code -eq 1 -and $r.Out -match 'pidof still finds the process') 'one of two old processes still running is not "gone"'
Check ($r.Out -match 'am kill ran 2 time' -and $r.Out -match 'run-as kill -9 was sent to pid 4242 \(exit 0, no output\)' -and $r.Out -match 'last pidof: 4242') 'a kill that was sent and did nothing: the failure names am kill, the pid, the exit code and the last pidof'
$r = Run "kill-app" @{ FAKE_APP = 'running'; FAKE_PIDS = '4242 4243'; FAKE_KILL_FAILS = '1'; QA_FLOW_KILL_S = '1' }
CheckRun $r ($r.Code -eq 0 -and $r.Out -match 'SIGKILL was sent by pid with run-as' -and $r.Out -match 'run-as kill failed for pid 4243 \(exit 1: kill: 4243: No such process') 'one kill sent and one refused: the step passes and still says SIGKILL was sent, and names the refused pid'
$r = Run "kill-app" @{ FAKE_APP = 'running'; FAKE_PIDS = '4242 4243'; FAKE_PIDS_AFTER = '5000' }
CheckRun $r ($r.Code -eq 0 -and $r.Log -notmatch 'run-as') 'only a new pid left (the system restarted the service): the old process is dead'
$r = Run "kill-app" @{ FAKE_APP = 'running'; FAKE_FOCUS_STUCK = '1'; QA_FLOW_KILL_S = '1' }
CheckRun $r ($r.Code -eq 1 -and $r.Out -match 'still has the focus after HOME' -and $r.Log -notmatch 'am kill') 'an app that keeps the focus after HOME is never killed'
$r = Run "kill-app" @{ FAKE_APP = 'dead' }
CheckRun $r ($r.Code -eq 1 -and $r.Out -match 'is not running' -and $r.Log -notmatch 'am kill') 'kill-app on an app that is not running fails and kills nothing'
$r = Run "relaunch" @{ FAKE_APP = 'dead'; FAKE_LAUNCH_FAILS = '1'; QA_FLOW_LAUNCH_S = '1' }
CheckRun $r ($r.Code -eq 1 -and $r.Out -match 'never got the focus after the relaunch') 'a relaunch that never gets the focus fails'
# #2976 review: an adb failure is never "the process is gone"; a dialog has the focus; the first am kill can be a no-op.
$r = Run "kill-app" @{ FAKE_APP = 'running'; FAKE_PIDOF_ERR = 'always'; QA_FLOW_KILL_S = '1' }
CheckRun $r ($r.Code -eq 1 -and $r.Out -match 'pidof failed' -and $r.Log -notmatch 'am kill') 'pidof failing before the kill fails the step and kills nothing'
$r = Run "kill-app" @{ FAKE_APP = 'running'; FAKE_PIDOF_ERR = 'after'; FAKE_KILL_FAILS = '1'; QA_FLOW_KILL_S = '1' }
CheckRun $r ($r.Code -eq 1 -and $r.Out -match 'pidof failed \d+ time' -and $r.Out -match 'could not be confirmed gone') 'pidof failing after the kill (exit 255) is unknown, not gone: the step fails'
$r = Run "kill-app" @{ FAKE_APP = 'running'; FAKE_KILL_FIRST_NOOP = '1' }
CheckRun $r ($r.Code -eq 0 -and ([regex]::Matches($r.Log, 'am kill')).Count -eq 2) 'a first am kill that did nothing is sent once more and the step passes'
$r = Run "relaunch" @{ FAKE_APP = 'dead'; FAKE_DIALOG = '1' }
CheckRun $r ($r.Code -eq 0) 'a relaunch whose focus is a dialog (pkg}) counts as the app having the focus'
foreach ($bad in 'kill-app app.other', 'kill-app --user 0', 'relaunch x') {
    $r = Run $bad @{ FAKE_APP = 'running' }
    CheckRun $r ($r.Code -eq 2 -and $r.Out -match 'takes no argument' -and $r.Log -notmatch 'am kill|monkey') "an argument is refused at parse time: $bad"
}
foreach ($st in 'kill-app', 'relaunch') {
    $r = Run $st @{ FAKE_PHONE = '1'; FAKE_APP = 'running' }
    CheckRun $r ($r.Code -eq 2 -and $r.Out -match 'not an emulator' -and $r.Log -notmatch 'am kill|monkey|KEYCODE_HOME') "$st on a phone is refused before any change"
}

# 12. the font step (#3070): holds a scale, reads the original once, puts it back at the end, even after a failure
$r = Run "font 1.5`ntap 1 2`nfont 2.0`nshot big" @{ FAKE_FONT0 = '1.15' }
CheckRun $r ($r.Code -eq 0 -and $r.Out -match 'qa-flow: ok, 4 steps, 1 shots') "font steps parse and run (got $($r.Code))"
Check (([regex]::Matches($r.Log, 'settings get system font_scale')).Count -eq 1) 'the original font scale is read once, at the first font step'
$p15 = $r.Log.IndexOf('font_scale 1.5'); $tap = $r.Log.IndexOf('input tap'); $p20 = $r.Log.IndexOf('font_scale 2.0'); $cap = $r.Log.IndexOf('screencap')
Check ($p15 -ge 0 -and $p15 -lt $tap -and $tap -lt $p20 -and $p20 -lt $cap) 'each font step sets its scale before the steps after it'
Check ($r.Log.TrimEnd().EndsWith('settings put system font_scale 1.15')) 'the original scale (1.15) is put back at the end'
Check ($r.Log -notmatch 'night') 'a font step does not touch the night mode'
$r = Run "font 1.3`ntap 1 2`nshot never" @{ FAKE_FONT0 = '1.0'; FAKE_TAP_FAIL = '1' }
CheckRun $r ($r.Code -eq 1 -and $r.Log.TrimEnd().EndsWith('settings put system font_scale 1.0')) 'the original scale is put back after a failure'
$r = Run "font 1.3" @{ FAKE_FONT0 = 'null' }
CheckRun $r ($r.Code -eq 0 -and $r.Log.TrimEnd().EndsWith('settings delete system font_scale')) 'no scale set before (null): the end deletes it'
$r = Run "font 1.3"
CheckRun $r ($r.Code -eq 0 -and $r.Out -match 'WARNING: could not read the font scale' -and ([regex]::Matches($r.Log, 'put system font_scale')).Count -eq 1) 'an unreadable original is not guessed: a warning, no restore'
$r = Run "font 1.3`nshot never" @{ FAKE_FONT0 = '1.0'; FAKE_FONT_PUT_FAIL = '1' }
CheckRun $r ($r.Code -eq 1 -and $r.Out -match 'FAIL step 1' -and $r.Out -match 'could not put the font scale back') 'a failing put fails the step and the end warns'
$r = Run "tap 1 2"
Check ($r.Log -notmatch 'font_scale') 'a flow without a font step never reads or sets the font scale'
foreach ($bad in 'font 3.0', 'font 1,3', 'font none', 'font 1.30', 'font 1', 'font', 'font 1.0 1.3', 'font 1.0;ls') {
    $r = Run "tap 1 2`n$bad" @{ FAKE_FONT0 = '1.0' }
    CheckRun $r ($r.Code -eq 2 -and $r.Out -match 'flow line 2' -and $r.Log -notmatch 'input|font_scale') "bad font line '$bad' is refused before any adb change"
}
$r = Run "font 1.5`nshot a`nshots b" @{ FAKE_FONT0 = '1.0' }
CheckRun $r ($r.Code -eq 2 -and $r.Out -match 'flow line 3' -and $r.Out -match 'shots resets the font scale; use shot' -and $r.Log -notmatch 'font_scale|screencap') 'shots after a font step is refused before anything runs'
$r = Run "shots a`nfont 1.5`nshot b" @{ FAKE_FONT0 = '1.0' }
CheckRun $r ($r.Code -eq 0) 'shots before a font step is fine'
$r = Run "font 1.5`nshot a" @{ FAKE_PHONE = '1'; FAKE_FONT0 = '1.0' }
CheckRun $r ($r.Code -eq 2 -and $r.Log -notmatch 'font_scale') 'a font step on a phone is refused before any change'

Remove-Item -LiteralPath $dir -Recurse -Force
if ($failed -gt 0) { Write-Output "$failed check(s) failed"; exit 1 }
Write-Output 'all checks passed'
exit 0
