<#
.SYNOPSIS
Tests qa-batch.ps1 (#1082) against a fake adb, gh and maestro: the emulator check comes first, each PR
installs its own head's APK, the mapped screens get light, dark and 2.0x screenshots, two emulators share
the PRs, and the emulators are always put back and killed.

.EXAMPLE
scripts/fleet/qa-batch.test.ps1
Prints one line per check and exits 0, or 1 when any check failed.
#>
$script = Join-Path $PSScriptRoot 'qa-batch.ps1'
$dir = Join-Path ([IO.Path]::GetTempPath()) "qa-batch-test-$PID"
New-Item -ItemType Directory -Force $dir, (Join-Path $dir 'apk'), (Join-Path $dir 'root') | Out-Null
$failed = 0
function Check([bool] $ok, [string] $what) {
    if ($ok) { Write-Output "ok   $what" } else { Write-Output "FAIL $what"; $script:failed++ }
}
$sha1 = 'a' * 40
$sha2 = 'b' * 40
foreach ($s in $sha1, $sha2) { Set-Content -LiteralPath (Join-Path $dir "apk/$s.apk") -Value 'apk' }

# adb: logs every call; FAKE_PHONE=<serial> makes that device answer like a phone (no qemu property).
Set-Content -LiteralPath (Join-Path $dir 'adb.ps1') -Encoding utf8 -Value @'
$all = $args -join ' '
Add-Content -LiteralPath $env:FAKE_LOG -Value "adb $all"
$serial = $args[1]
$rest = @($args | Select-Object -Skip 2)
if ($rest[0] -eq 'get-state') { if ($env:FAKE_DOWN -and $serial -like "*$($env:FAKE_DOWN)") { exit 1 } else { 'device' } }
elseif ($rest -join ' ' -like 'shell getprop ro.kernel.qemu') { if ($env:FAKE_PHONE -eq $serial) { '' } else { '1' } }
elseif ($rest -join ' ' -like 'shell getprop ro.boot.qemu') { '' }
elseif ($rest[0] -eq 'install') { 'Success' }
elseif ($rest -join ' ' -like 'shell screencap*') { if ($env:FAKE_FAIL_SHOT -and $rest[3] -like "*$($env:FAKE_FAIL_SHOT)*") { exit 1 } }
elseif ($rest[0] -eq 'pull') {
    if ($env:FAKE_FAIL_SHOT -and $rest[1] -like "*$($env:FAKE_FAIL_SHOT)*") { exit 1 }
    Set-Content -LiteralPath $rest[2] -Value 'png'
}
'@
# The real tools write to stderr (adb's "daemon not running", gh's hints): each fake is a .cmd that does
# too, then hands over to the .ps1. Windows PowerShell 5.1 under 'Stop' dies on that if the script lets it.
foreach ($tool in 'adb', 'gh', 'maestro') {
    Set-Content -LiteralPath (Join-Path $dir "$tool.cmd") -Encoding ascii -Value @"
@echo off
echo * $tool note on stderr 1>&2
powershell -NoProfile -File "%~dp0$tool.ps1" %*
exit /b %ERRORLEVEL%
"@
}
Set-Content -LiteralPath (Join-Path $dir 'gh.ps1') -Encoding utf8 -Value @'
$all = $args -join ' '
if ($all -like 'pr view 1 *') { 'a' * 40 }
elseif ($all -like 'pr view 2 *') { 'b' * 40 }
elseif ($all -like 'pr diff 1 *') { 'android/app/src/main/java/app/mailcrane/ui/message/MessageScreen.kt' }
elseif ($all -like 'pr diff 2 *') { 'docs/readme.md' }
elseif ($all -like 'pr view 3 *') { exit 1 }
elseif ($all -like 'pr view 4 *') { 'c' * 40 }
elseif ($all -like 'pr diff 4 *') { 'docs/readme.md' }
'@
Set-Content -LiteralPath (Join-Path $dir 'maestro.ps1') -Encoding utf8 -Value @'
Add-Content -LiteralPath $env:FAKE_LOG -Value ("maestro " + ($args -join ' '))
exit 0
'@
$cfgOne = Join-Path $dir 'one.json'
Set-Content -LiteralPath $cfgOne -Value '{"emulators":[{"name":"vm1","port":5557}]}'
$cfgTwo = Join-Path $dir 'two.json'
Set-Content -LiteralPath $cfgTwo -Value '{"emulators":[{"name":"vm1","port":5556},{"name":"vm2","port":5558,"fallback":true},{"name":"off","port":5560,"enabled":false}]}'

$env:QA_BATCH_ADB = Join-Path $dir 'adb.cmd'
$env:QA_BATCH_GH = Join-Path $dir 'gh.cmd'
$env:QA_BATCH_MAESTRO = Join-Path $dir 'maestro.cmd'
$env:QA_BATCH_ROOT = Join-Path $dir 'root'
$env:FAKE_LOG = Join-Path $dir 'log.txt'

function Run([string[]] $ScriptArgs) {
    Set-Content -LiteralPath $env:FAKE_LOG -Value ''
    $out = & powershell -NoProfile -File $script @ScriptArgs 2>&1
    return [pscustomobject]@{ Code = $LASTEXITCODE; Out = "$($out -join "`n")"; Log = (Get-Content -LiteralPath $env:FAKE_LOG -Raw) }
}

# 1. one emulator, two PRs
$r = Run @('-Pr', '1,2', '-Config', $cfgOne, '-ApkDir', (Join-Path $dir 'apk'))
Check ($r.Code -eq 0) "a clean run exits 0 (got $($r.Code)): $($r.Out)"
Check ($r.Log -match "install -r .*$sha1\.apk" -and $r.Log -match "install -r .*$sha2\.apk") 'each PR installs the APK of its own head'
$q = $r.Log.IndexOf('getprop ro.kernel.qemu'); $i = $r.Log.IndexOf('install -r')
Check ($q -ge 0 -and $q -lt $i) 'the emulator check comes before the first install'
foreach ($m in 'light', 'dark', '2.0x') {
    Check (Test-Path (Join-Path $dir "root/1/message-$m.png")) "PR 1 gets message-$m.png (its path maps to the message screen)"
}
Check (Test-Path (Join-Path $dir 'root/2/inbox-light.png')) 'a PR with no mapped path gets the inbox smoke screenshots'
Check ($r.Log -match 'font_scale 2.0' -and $r.Log -match 'uimode night yes') 'the dark and 2.0x settings are applied'
Check ($r.Log -match 'maestro --device 127.0.0.1:5557 test .*open-thread.yaml') 'PR 1 runs the mapped open-thread flow'
Check (-not ($r.Log -match 'emu kill')) 'a remote emulator never gets `emu kill` (needs an emulator-NNNN serial)'
Check (($r.Log -split "`n" | Where-Object { $_ -match 'shell reboot -p' }).Count -eq 1) 'the remote emulator is powered off once at the end'
Check ($r.Log.TrimEnd() -match 'reboot -p\s+adb disconnect \S+$') 'the power-off is followed only by the disconnect'
Check ((Test-Path (Join-Path $dir 'root/batch-summary.txt'))) 'the summary file is written'
Check ($r.Out -match "qa-pass.ps1 -Pr 1 -Sha $sha1") 'the summary names the qa-pass command on the exact head'
Check (-not ($r.Log -match 'qa-pass')) 'the script never records a pass itself'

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
Check ($r.Code -eq 0 -and $r.Out -notmatch 'CallDepthOverflow|call depth') "bare adb and gh run the tools on PATH (got $($r.Code)): $($r.Out)"
Check ($r.Log -match "install -r .*$sha1\.apk" -and $r.Log -match 'maestro --device') 'with bare names the run still installs and drives the emulator'

# 2a. with the fallback emulator down, the default run uses vm1 alone and never installs on or powers off vm2
$env:FAKE_DOWN = ':5558'
$r = Run @('-Pr', '1,2', '-Config', $cfgTwo, '-ApkDir', (Join-Path $dir 'apk'))
Remove-Item Env:FAKE_DOWN
Check ($r.Log -match '-s 127.0.0.1:5556 install' -and -not ($r.Log -match '5558 (install|shell)') -and -not ($r.Log -match '5560')) 'vm2 down: the default run uses vm1 alone'
# 2a2. with both up, the default run shares the PRs: vm1 first, vm2 second
$r = Run @('-Pr', '1,2', '-Config', $cfgTwo, '-ApkDir', (Join-Path $dir 'apk'))
Check ($r.Log -match '-s 127.0.0.1:5556 install' -and $r.Log -match '-s 127.0.0.1:5558 install' -and -not ($r.Log -match '5560')) 'both up: the default run uses vm1 and vm2'

# 2. with the fallback named, two emulators share the PRs; the disabled one is never used
$r = Run @('-Pr', '1,2', '-Config', $cfgTwo, '-Emulator', 'vm1,vm2', '-ApkDir', (Join-Path $dir 'apk'))
Check ($r.Log -match '-s 127.0.0.1:5556 install' -and $r.Log -match '-s 127.0.0.1:5558 install') 'two PRs go to two emulators'
Check (-not ($r.Log -match '127.0.0.1:5560')) 'a disabled emulator is never touched'
Check (($r.Log -split "`n" | Where-Object { $_ -match 'shell reboot -p' }).Count -eq 2) 'both emulators are powered off'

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
Check ($r.Out -match '#1 .*PROBLEMS: .*message dark \(screencap failed\)') 'the summary says which capture failed'
Check ($r.Out -match '#3: SKIPPED, head not readable') 'a PR whose head can''t be read is skipped'
Check (-not (Test-Path $staleThree)) 'a PR skipped as unreadable keeps no screenshot from an earlier head'
Check ($r.Out -match '#4 \(ccccccc.*SKIPPED, no CI APK') 'the PR after the bad ones is still handled'
Check ($r.Code -ne 0) 'a run with a problem exits non-zero'

# 2c. a local emulator that was already running is not killed
$cfgLocal = Join-Path $dir 'local.json'
Set-Content -LiteralPath $cfgLocal -Value '{"emulators":[{"name":"l1","port":5554,"local":true}]}'
$r = Run @('-Pr', '1', '-Config', $cfgLocal, '-ApkDir', (Join-Path $dir 'apk'))
Check ($r.Log -match 'emulator-5554 install' -and -not ($r.Log -match 'emu kill')) 'a local emulator the run did not boot is left running'

# 3. a device that isn't an emulator stops everything before any change
$env:FAKE_PHONE = '127.0.0.1:5557'
$r = Run @('-Pr', '1', '-Config', $cfgOne, '-ApkDir', (Join-Path $dir 'apk'))
Remove-Item Env:FAKE_PHONE
Check ($r.Code -ne 0 -and $r.Out -match 'not an emulator') 'a device without the qemu property is refused'
Check (-not ($r.Log -match 'install' -or $r.Log -match 'settings put' -or $r.Log -match 'emu kill')) 'a refused device gets no install, no setting and no kill'

# 4. a bad port is refused, and a local emulator needs an even console port
$bad = Join-Path $dir 'bad.json'
Set-Content -LiteralPath $bad -Value '{"emulators":[{"name":"x","port":80}]}'
$r = Run @('-Pr', '1', '-Config', $bad)
Check ($r.Code -ne 0 -and $r.Out -match 'port from 1024') 'a port below 1024 is refused'
Set-Content -LiteralPath $bad -Value '{"emulators":[{"name":"l","port":5555,"local":true}]}'
$r = Run @('-Pr', '1', '-Config', $bad)
Check ($r.Code -ne 0 -and $r.Out -match 'even console port') 'a local emulator on an odd port is refused'

# 4b. the real emulator list is vm1 alone (VM 104 is gone), and the delete-for-good flow maps to the files it uses
$realCfg = Get-Content -LiteralPath (Join-Path $PSScriptRoot 'qa-emulators.json') -Raw | ConvertFrom-Json
Check (@($realCfg.emulators).Count -eq 1 -and $realCfg.emulators[0].name -eq 'vm1') 'qa-emulators.json lists vm1 only'
$realScreens = Get-Content -LiteralPath (Join-Path $PSScriptRoot '../../android/maestro/screens.json') -Raw | ConvertFrom-Json
foreach ($f in 'MessageListScreen.kt', 'MessageListViewModel.kt', 'SelectionBar.kt', 'ThreadRow.kt') {
    $rule = @($realScreens.paths | Where-Object { $_.match -like "*/$f" })
    Check ($rule.Count -eq 1 -and @($rule[0].flows) -contains 'delete-for-good') "$f maps to the delete-for-good flow"
}
# 5. a dry run runs nothing
$r = Run @('-Pr', '1', '-Config', $cfgOne, '-DryRun')
Check ($r.Code -eq 0 -and $r.Out -match "head $sha1" -and $r.Out -match 'screencap -> qa-artifacts/1/message-dark.png') 'the dry run shows the head and the screenshot set'
Check ([string]::IsNullOrWhiteSpace($r.Log)) 'the dry run calls no adb and no maestro'

# 6. every path rule in the real screens.json matches a tracked file (a rule on a folder that doesn't exist
#    would silently fall back to the inbox screen), and every screen and flow it names exists
$repoRoot = (Resolve-Path (Join-Path $PSScriptRoot '..\..')).Path
$realMap = Get-Content -LiteralPath (Join-Path $repoRoot 'android/maestro/screens.json') -Raw | ConvertFrom-Json
$tracked = @(& git -C $repoRoot ls-files 'android/app/src/main')
foreach ($rule in $realMap.paths) {
    $re = '^' + [regex]::Escape($rule.match).Replace('\*\*', '.*').Replace('\*', '[^/]*') + '$'
    Check (@($tracked | Where-Object { $_ -match $re }).Count -gt 0) "screens.json rule $($rule.match) matches a file"
    foreach ($sc in @($rule.screens | Where-Object { $_ })) { Check ($null -ne $realMap.screens.$sc) "screen $sc is defined" }
    foreach ($fl in @($rule.flows | Where-Object { $_ })) { Check ($null -ne $realMap.flows.$fl -and (Test-Path (Join-Path $repoRoot $realMap.flows.$fl))) "flow $fl is defined and its file exists" }
}

Remove-Item -LiteralPath $dir -Recurse -Force
if ($failed -gt 0) { Write-Output "$failed check(s) failed"; exit 1 }
Write-Output 'all checks passed'
exit 0
