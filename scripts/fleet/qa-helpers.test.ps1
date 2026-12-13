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
# scale. FAKE_PULL_FAIL=n fails the n-th `pull`. FAKE_INSTALL_FAIL=1 fails the install.
Set-Content -LiteralPath (Join-Path $dir 'adb.ps1') -Encoding utf8 -Value @'
$all = $args -join ' '
Add-Content -LiteralPath $env:FAKE_LOG -Value "adb $all"
$rest = @($args | Select-Object -Skip 2)
$j = $rest -join ' '
if ($args[0] -eq 'disconnect') { "disconnected $($args[1])" }
elseif ($rest[0] -eq 'get-state') { 'device' }
elseif ($j -eq 'shell getprop ro.kernel.qemu') { if ($env:FAKE_PHONE) { '' } else { '1' } }
elseif ($j -eq 'shell getprop ro.boot.qemu') { '' }
elseif ($j -eq 'shell dumpsys window') {
    if ($env:FAKE_FOCUS) { "  mCurrentFocus=$($env:FAKE_FOCUS)" } else { '  mCurrentFocus=Window{1a2b u0 app.mailcrane.debug/app.mailcrane.MainActivity}' }
}
elseif ($j -eq 'shell cmd uimode night') { "Night mode: $(if ($env:FAKE_NIGHT0) { $env:FAKE_NIGHT0 } else { 'yes' })" }
elseif ($j -eq 'shell settings get system font_scale') { if ($env:FAKE_SCALE0) { $env:FAKE_SCALE0 } else { 'null' } }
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
elseif ($args[0] -eq 'run' -and $args[1] -eq 'list') { '[{"databaseId":777,"headSha":"' + $env:FAKE_RUN_SHA + '"}]' }
elseif ($args[0] -eq 'api') { if (-not $env:FAKE_NOAPK) { 'android-debug-apk' } }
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
$env:QA_ADB = Join-Path $dir 'adb.cmd'
$env:QA_GH = Join-Path $dir 'gh.cmd'
$env:QA_SETTLE_MS = '0'

$n = 0
function Run([string] $Helper, [string[]] $HelperArgs, [hashtable] $EnvVars = @{}) {
    $script:n++
    $work = Join-Path $dir "run$($script:n)"
    New-Item -ItemType Directory -Force $work | Out-Null
    $env:FAKE_LOG = Join-Path $work 'log.txt'
    Set-Content -LiteralPath $env:FAKE_LOG -Value ''
    foreach ($k in 'FAKE_PHONE', 'FAKE_FOCUS', 'FAKE_NIGHT0', 'FAKE_SCALE0', 'FAKE_PULL_FAIL', 'FAKE_INSTALL_FAIL', 'FAKE_HEAD', 'FAKE_HEAD2', 'FAKE_FORK', 'FAKE_RUN_SHA', 'FAKE_NOAPK') {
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
    @{ File = 'teardown.ps1'; Args = @('-Serial', $S) }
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

# ---- teardown.ps1
$r = Run 'teardown.ps1' @('-Serial', 'emulator-5554')
CheckRun $r ($r.Code -eq 0 -and ($r.Log -contains 'adb -s emulator-5554 emu kill')) 'teardown.ps1 kills a local emulator with emu kill'
$r = Run 'teardown.ps1' @('-Serial', $S)
CheckRun $r ($r.Code -eq 0 -and ($r.Log -contains "adb -s $S shell reboot -p") -and -not ($r.Log -match 'emu kill') -and $r.Out -match 'stop the VM') 'teardown.ps1 powers a remote emulator off and leaves the VM and tunnel to QA'
$r = Run 'teardown.ps1' @('-Serial', $S, '-Keep')
CheckRun $r ($r.Code -eq 0 -and -not ($r.Log -match 'reboot|emu kill')) 'teardown.ps1 -Keep leaves the emulator up'
Check ($r.Out -match 'MB of memory free|could not be read') 'teardown.ps1 reports free memory'

# ---- no helper names another package
$names = @(Get-ChildItem -LiteralPath $qa -Filter *.ps1 | ForEach-Object { Get-Content -LiteralPath $_.FullName } | Select-String -Pattern '\b(?:com|org|net)\.[a-z]+\.[a-z.]+|app\.mailcrane\.[a-z]+(?:\.[a-z]+)*' -AllMatches | ForEach-Object { $_.Matches.Value } | Sort-Object -Unique)
Check ((@($names | Where-Object { $_ -notmatch '^app\.mailcrane\.debug$' }).Count -eq 0)) "no helper names a package but app.mailcrane.debug (found: $($names -join ', '))"

Remove-Item -LiteralPath $dir -Recurse -Force -ErrorAction SilentlyContinue
if ($failed -gt 0) { Write-Output "$failed check(s) failed"; exit 1 }
Write-Output 'ok'
exit 0
