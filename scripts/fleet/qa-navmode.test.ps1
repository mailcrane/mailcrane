<#
.SYNOPSIS
Tests scripts/fleet/qa/navmode.ps1 (#3070) against a fake adb: the -Mode checks, the emulator-only guard, the exact
`cmd overlay` and `settings` calls, the saved original (written once, never overwritten, read only as one of two
words), restore, the read-back and its exit codes, and teardown.ps1's best-effort restore.

.EXAMPLE
scripts/fleet/qa-navmode.test.ps1
Prints one line per check and exits 0, or 1 when any check failed.
#>
$qa = Join-Path $PSScriptRoot 'qa'
$dir = Join-Path ([IO.Path]::GetTempPath()) "qa-navmode-test-$PID"
New-Item -ItemType Directory -Force $dir | Out-Null
$failed = 0
function Check([bool] $ok, [string] $what) {
    if ($ok) { Write-Output "ok   $what" } else { Write-Output "FAIL $what"; $script:failed++ }
}
function CheckRun($Run, [bool] $ok, [string] $what) {
    Check $ok $what
    if (-not $ok) { Write-Output "     exit $($Run.Code)"; Write-Output "     out: $($Run.Out)"; Write-Output "     log: $($Run.Log -join ' | ')" }
}

# Fake adb: logs each call. The navigation mode (0, 1 or 2) lives in FAKE_NAV_FILE; enable-exclusive of one of the two
# overlays sets it. FAKE_PHONE=1 answers like a phone, FAKE_OFFLINE=1 fails get-state, FAKE_NAV_NOOP=1 makes
# enable-exclusive change nothing, FAKE_NAV_GARBAGE=1 makes the mode read answer `null`, FAKE_NOTICE=1 adds a stray
# line before the mode, FAKE_FAIL is a regex of calls (without `-s <serial>`) that print an error and exit 1.
Set-Content -LiteralPath (Join-Path $dir 'adb.ps1') -Encoding utf8 -Value @'
$all = $args -join ' '
Add-Content -LiteralPath $env:FAKE_LOG -Value "adb $all"
$rest = @($args | Select-Object -Skip 2)
$j = $rest -join ' '
if ($env:FAKE_FAIL -and ($(if ($args[0] -eq '-s') { $j } else { $all })) -match $env:FAKE_FAIL) { 'error: fake failure'; exit 1 }
if ($args[0] -eq 'disconnect') { "disconnected $($args[1])"; exit 0 }
if ($rest[0] -eq 'get-state') { if ($env:FAKE_OFFLINE) { 'error: device offline'; exit 1 }; 'device'; exit 0 }
if ($j -eq 'shell getprop ro.kernel.qemu') { if ($env:FAKE_PHONE) { '' } else { '1' }; exit 0 }
if ($j -eq 'shell getprop ro.boot.qemu') { ''; exit 0 }
if ($j -eq 'shell settings get secure navigation_mode') {
    if ($env:FAKE_NOTICE) { 'note: 7 stray' }
    if ($env:FAKE_NAV_GARBAGE) { 'null' } else { (Get-Content -LiteralPath $env:FAKE_NAV_FILE -Raw).Trim() }
    exit 0
}
if ($j -match '^shell cmd overlay enable-exclusive --category (\S+)$') {
    $o = $Matches[1]
    if (-not $env:FAKE_NAV_NOOP) {
        if ($o -ceq 'com.android.internal.systemui.navbar.threebutton') { Set-Content -LiteralPath $env:FAKE_NAV_FILE -Value '0' }
        elseif ($o -ceq 'com.android.internal.systemui.navbar.gestural') { Set-Content -LiteralPath $env:FAKE_NAV_FILE -Value '2' }
    }
    exit 0
}
exit 0
'@
$env:QA_ADB = Join-Path $dir 'adb.ps1'
$env:QA_SETTLE_MS = '0'
$state = Join-Path $dir 'state'
$env:QA_NAVMODE_STATE_DIR = $state
$stateFile = Join-Path $state 'navmode-was-127.0.0.1_5557.txt'
$otherFile = Join-Path $state 'navmode-was-emulator-5554.txt'
$env:FAKE_NAV_FILE = Join-Path $dir 'nav.txt'

$n = 0
function Run([string] $Script, [string[]] $HelperArgs, [hashtable] $EnvVars = @{}) {
    $script:n++
    $env:FAKE_LOG = Join-Path $dir "log$($script:n).txt"
    Set-Content -LiteralPath $env:FAKE_LOG -Value ''
    foreach ($k in 'FAKE_PHONE', 'FAKE_OFFLINE', 'FAKE_NAV_NOOP', 'FAKE_NAV_GARBAGE', 'FAKE_NOTICE', 'FAKE_FAIL') { Remove-Item "Env:$k" -ErrorAction SilentlyContinue }
    foreach ($k in $EnvVars.Keys) { Set-Item "Env:$k" $EnvVars[$k] }
    $out = & powershell -NoProfile -NonInteractive -ExecutionPolicy Bypass -File (Join-Path $qa $Script) @HelperArgs 2>&1
    $code = $LASTEXITCODE
    $log = @(Get-Content -LiteralPath $env:FAKE_LOG | Where-Object { $_ })
    return [pscustomobject]@{ Code = $code; Out = (@($out) -join "`n"); Log = $log }
}
function Nav { (Get-Content -LiteralPath $env:FAKE_NAV_FILE -Raw).Trim() }
function SetNav([string] $v) { Set-Content -LiteralPath $env:FAKE_NAV_FILE -Value $v }
function Saved { if (Test-Path -LiteralPath $stateFile) { [IO.File]::ReadAllText($stateFile) } else { $null } }
function ClearSaved { Remove-Item -LiteralPath $stateFile -Force -ErrorAction SilentlyContinue }
function Overlays($r) { , @($r.Log | Where-Object { $_ -match ' overlay ' }) }
$S = '127.0.0.1:5557'
$three = "adb -s $S shell cmd overlay enable-exclusive --category com.android.internal.systemui.navbar.threebutton"
$gest = "adb -s $S shell cmd overlay enable-exclusive --category com.android.internal.systemui.navbar.gestural"

# ---- -Mode checks: refused (exit 2) with no adb call
SetNav '2'
foreach ($m in 'Gesture', 'THREEBUTTON', 'Show', 'gestural', 'three-button', 'twobutton', 'com.android.internal.systemui.navbar.threebutton', 'restore;id', 'gesture ') {
    $r = Run 'navmode.ps1' @('-Mode', $m, '-Serial', $S)
    CheckRun $r ($r.Code -eq 2 -and $r.Log.Count -eq 0 -and $r.Out -match 'qa/navmode: refused') "-Mode '$m' is refused with no adb call"
}
$r = Run 'navmode.ps1' @('-Serial', $S)
CheckRun $r ($r.Code -eq 2 -and $r.Log.Count -eq 0) 'no -Mode is refused with no adb call'
$r = Run 'navmode.ps1' @('-Mode', 'show', 'extra', '-Serial', $S)
CheckRun $r ($r.Code -eq 2 -and $r.Log.Count -eq 0) 'a stray argument is refused with no adb call'

# ---- a phone or an offline device is refused before any cmd or settings call
foreach ($m in 'threebutton', 'gesture', 'show', 'restore') {
    Set-Content -LiteralPath (New-Item -ItemType Directory -Force $state | Join-Path -ChildPath (Split-Path -Leaf $stateFile)) -Value 'gesture'
    $r = Run 'navmode.ps1' @('-Mode', $m, '-Serial', $S) @{ FAKE_PHONE = '1' }
    $calls = @($r.Log | Where-Object { $_ -match '^adb ' })
    $allowed = @($calls | Where-Object { $_ -match 'get-state$|getprop ro\.(kernel|boot)\.qemu$' })
    CheckRun $r ($r.Code -eq 2 -and $r.Out -match 'not an emulator' -and $calls.Count -eq $allowed.Count -and $calls.Count -gt 0) "-Mode $m on a phone is refused after the state and qemu checks only"
    $r = Run 'navmode.ps1' @('-Mode', $m, '-Serial', $S) @{ FAKE_OFFLINE = '1' }
    CheckRun $r ($r.Code -eq 2 -and -not ($r.Log -match 'settings|overlay')) "-Mode $m on an offline device is refused"
}
Check ((Saved) -match '^gesture') 'a refused call leaves the saved original alone'
ClearSaved

# ---- show
SetNav '2'
$r = Run 'navmode.ps1' @('-Mode', 'show', '-Serial', $S)
CheckRun $r ($r.Code -eq 0 -and ($r.Out -split "`n")[0] -ceq 'gesture' -and (Overlays $r).Count -eq 0 -and $null -eq (Saved)) 'show prints gesture first, changes nothing and saves nothing'
SetNav '0'
$r = Run 'navmode.ps1' @('-Mode', 'show', '-Serial', $S) @{ FAKE_NOTICE = '1' }
CheckRun $r ($r.Code -eq 0 -and ($r.Out -split "`n")[0] -ceq 'threebutton') 'show prints threebutton (a stray line before the value is skipped)'
$r = Run 'navmode.ps1' @('-Mode', 'show', '-Serial', $S) @{ FAKE_NAV_GARBAGE = '1' }
CheckRun $r ($r.Code -eq 1 -and $r.Out -match 'could not be read') 'show exits 1 when the mode reads as null'

# ---- set, save once, restore
SetNav '2'
$r = Run 'navmode.ps1' @('-Mode', 'threebutton', '-Serial', $S)
$ov = Overlays $r
CheckRun $r ($r.Code -eq 0 -and $ov.Count -eq 1 -and $ov[0] -ceq $three -and (Nav) -eq '0' -and (Saved) -ceq 'gesture' -and $r.Out -match 'previous mode on .*: gesture' -and $r.Out -match 'threebutton navigation set') 'threebutton: saves gesture, runs enable-exclusive of the threebutton overlay, reads it back'
$iSave = [array]::IndexOf($r.Log, ($r.Log | Where-Object { $_ -match 'navigation_mode' } | Select-Object -First 1))
$iSet = [array]::IndexOf($r.Log, $three)
Check ($iSave -ge 0 -and $iSave -lt $iSet) 'the original is read before the change'
$r = Run 'navmode.ps1' @('-Mode', 'show', '-Serial', $S)
CheckRun $r ($r.Code -eq 0 -and ($r.Out -split "`n")[0] -ceq 'threebutton' -and $r.Out -match 'original saved for restore is gesture') 'show then prints threebutton and names the saved original'
$r = Run 'navmode.ps1' @('-Mode', 'gesture', '-Serial', $S)
CheckRun $r ($r.Code -eq 0 -and (Overlays $r)[0] -ceq $gest -and (Nav) -eq '2' -and (Saved) -ceq 'gesture' -and $r.Out -match 'keeping the original') 'gesture: sets the gestural overlay and keeps the saved original'
$r = Run 'navmode.ps1' @('-Mode', 'threebutton', '-Serial', $S)
CheckRun $r ($r.Code -eq 0 -and (Nav) -eq '0' -and (Saved) -ceq 'gesture') 'a second -Mode call (now from gesture) never overwrites the saved original'
SetNav '0'
$r = Run 'navmode.ps1' @('-Mode', 'restore', '-Serial', $S)
CheckRun $r ($r.Code -eq 0 -and (Overlays $r)[0] -ceq $gest -and (Nav) -eq '2' -and $null -eq (Saved) -and $r.Out -match 'restored gesture') 'restore sets the original back, reads it back and removes the state file'
$r = Run 'navmode.ps1' @('-Mode', 'restore', '-Serial', $S)
CheckRun $r ($r.Code -eq 1 -and (Overlays $r).Count -eq 0 -and $r.Out -match 'nothing to restore') 'restore with nothing saved exits 1 and changes nothing'

# A threebutton original, saved and restored the other way round.
SetNav '0'
$r = Run 'navmode.ps1' @('-Mode', 'gesture', '-Serial', $S)
CheckRun $r ($r.Code -eq 0 -and (Nav) -eq '2' -and (Saved) -ceq 'threebutton') 'gesture from threebutton saves threebutton'
$r = Run 'navmode.ps1' @('-Mode', 'restore', '-Serial', $S)
CheckRun $r ($r.Code -eq 0 -and (Overlays $r)[0] -ceq $three -and (Nav) -eq '0' -and $null -eq (Saved)) 'restore goes back to threebutton'

# ---- a state file left by a crash, and one that holds something else
SetNav '0'
New-Item -ItemType Directory -Force $state | Out-Null
[IO.File]::WriteAllText($stateFile, 'gesture')
$r = Run 'navmode.ps1' @('-Mode', 'gesture', '-Serial', $S)
CheckRun $r ($r.Code -eq 0 -and (Saved) -ceq 'gesture' -and $r.Out -match 'keeping the original') 'a state file left by a crash is kept, not replaced by the current mode'
ClearSaved
foreach ($junk in 'com.android.internal.systemui.navbar.threebutton', 'Gesture', "gesture`nthreebutton", '0', '; id') {
    [IO.File]::WriteAllText($stateFile, $junk)
    SetNav '2'
    $r = Run 'navmode.ps1' @('-Mode', 'restore', '-Serial', $S)
    CheckRun $r ($r.Code -eq 1 -and (Overlays $r).Count -eq 0 -and $null -eq (Saved) -and $r.Out -match 'no valid mode') "restore treats a saved '$($junk -replace "`n", '\n')' as absent: no overlay call, the file removed, exit 1"
    [IO.File]::WriteAllText($stateFile, $junk)
    SetNav '0'
    $r = Run 'navmode.ps1' @('-Mode', 'gesture', '-Serial', $S)
    CheckRun $r ($r.Code -eq 0 -and (Saved) -ceq 'threebutton') "a set over a saved '$($junk -replace "`n", '\n')' saves the real current mode"
    ClearSaved
}

# ---- an original that can't be restored, a failed read-back
SetNav '1'
$r = Run 'navmode.ps1' @('-Mode', 'gesture', '-Serial', $S)
CheckRun $r ($r.Code -eq 0 -and $null -eq (Saved) -and $r.Out -match 'twobutton; it is not saved') 'a two-button original is not saved, with a warning'
SetNav '2'
$r = Run 'navmode.ps1' @('-Mode', 'threebutton', '-Serial', $S) @{ FAKE_NAV_NOOP = '1' }
CheckRun $r ($r.Code -eq 1 -and $r.Out -match 'did not become threebutton' -and @($r.Log | Where-Object { $_ -match 'navigation_mode' }).Count -ge 10) 'a set whose read-back never shows the mode polls, then exits 1'
Check ((Saved) -ceq 'gesture') 'the original is saved even when the set then fails'
SetNav '0'
$r = Run 'navmode.ps1' @('-Mode', 'restore', '-Serial', $S) @{ FAKE_NAV_NOOP = '1' }
CheckRun $r ($r.Code -eq 1 -and (Saved) -ceq 'gesture' -and $r.Out -match 'did not come back') 'a restore whose read-back fails exits 1 and keeps the state file'
$r = Run 'navmode.ps1' @('-Mode', 'threebutton', '-Serial', $S) @{ FAKE_FAIL = 'overlay' }
CheckRun $r ($r.Code -eq 1 -and @($r.Log | Where-Object { $_ -match 'navigation_mode' }).Count -eq 2 -and $r.Out -match 'fake failure') 'a failing cmd overlay call exits 1 with its output, even when the mode already reads as asked'
ClearSaved

# ---- only the two overlay names ever reach cmd overlay, and only the navigation setting is read
$all = @(Get-ChildItem -LiteralPath $dir -Filter 'log*.txt' | ForEach-Object { Get-Content -LiteralPath $_.FullName } | Where-Object { $_ -match ' shell ' })
$odd = @($all | Where-Object { $_ -notmatch ' shell getprop ro\.(kernel|boot)\.qemu$' -and $_ -cne $three -and $_ -cne $gest -and $_ -cne "adb -s $S shell settings get secure navigation_mode" })
Check ($all.Count -gt 0 -and $odd.Count -eq 0) "no other shell call was made (saw: $($odd -join '; '))"

# ---- teardown.ps1 restores when the file exists (best effort)
SetNav '0'
[IO.File]::WriteAllText($stateFile, 'gesture')
$r = Run 'teardown.ps1' @('-Serial', $S, '-Keep')
CheckRun $r ($r.Code -eq 0 -and (Nav) -eq '2' -and $null -eq (Saved) -and $r.Out -match 'restored gesture' -and $r.Out -match '-Keep') 'teardown restores the saved navigation mode'
$r = Run 'teardown.ps1' @('-Serial', $S, '-Keep')
CheckRun $r ($r.Code -eq 0 -and (Overlays $r).Count -eq 0 -and -not ($r.Log -match 'navigation_mode')) 'teardown with no saved mode makes no navigation call'
[IO.File]::WriteAllText($stateFile, 'gesture')
SetNav '0'
$r = Run 'teardown.ps1' @('-Serial', $S, '-Keep') @{ FAKE_NAV_NOOP = '1' }
CheckRun $r ($r.Code -eq 0 -and $r.Out -match 'warning: the navigation mode was not restored' -and (Saved) -ceq 'gesture') 'a failed restore in teardown is a warning, not a failure, and keeps the file'
$r = Run 'teardown.ps1' @('-Serial', $S) @{ FAKE_NAV_NOOP = '1' }
CheckRun $r ($r.Code -eq 0 -and $r.Out -match 'warning: the navigation mode' -and ($r.Log -contains "adb -s $S shell reboot -p")) 'teardown still powers the emulator off after a failed restore'
$r = Run 'teardown.ps1' @('-Serial', $S) @{ FAKE_OFFLINE = '1' }
CheckRun $r ($r.Code -eq 1 -and $r.Out -match 'not restored .*offline' -and (Overlays $r).Count -eq 0 -and (Saved) -ceq 'gesture') 'teardown on an offline device warns that the mode was not restored and keeps the file'
$r = Run 'teardown.ps1' @('-Serial', $S) @{ FAKE_PHONE = '1' }
CheckRun $r ($r.Code -eq 2 -and (Overlays $r).Count -eq 0 -and (Saved) -ceq 'gesture') 'teardown still refuses a phone before any restore'
ClearSaved

# ---- another emulator's saved original never applies to this one
SetNav '0'
[IO.File]::WriteAllText($otherFile, 'threebutton')
$r = Run 'navmode.ps1' @('-Mode', 'restore', '-Serial', $S)
CheckRun $r ($r.Code -eq 1 -and (Overlays $r).Count -eq 0 -and [IO.File]::ReadAllText($otherFile) -ceq 'threebutton') "restore on $S ignores another serial's saved file and leaves it"
$r = Run 'teardown.ps1' @('-Serial', $S, '-Keep')
CheckRun $r ($r.Code -eq 0 -and (Overlays $r).Count -eq 0 -and (Test-Path -LiteralPath $otherFile)) "teardown of $S doesn't restore or remove another serial's saved mode"
SetNav '2'
$r = Run 'navmode.ps1' @('-Mode', 'threebutton', '-Serial', $S)
CheckRun $r ($r.Code -eq 0 -and (Saved) -ceq 'gesture' -and -not ($r.Out -match 'keeping the original') -and [IO.File]::ReadAllText($otherFile) -ceq 'threebutton') "a set on $S saves its own original beside another serial's"
ClearSaved
Remove-Item -LiteralPath $otherFile -Force -ErrorAction SilentlyContinue

Remove-Item -Recurse -Force $dir -ErrorAction SilentlyContinue
Remove-Item Env:QA_ADB, Env:QA_SETTLE_MS, Env:QA_NAVMODE_STATE_DIR, Env:FAKE_NAV_FILE, Env:FAKE_LOG -ErrorAction SilentlyContinue
if ($failed) { Write-Output "$failed check(s) failed"; exit 1 }
Write-Output 'all checks passed'
exit 0
