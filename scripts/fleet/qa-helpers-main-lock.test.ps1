<#
.SYNOPSIS
Tests qa/install-main.ps1 (#2884) and qa/lock.ps1 (#2819, #3041) against a fake adb and gh.

.DESCRIPTION
One of five parts of the former qa-helpers.test.ps1 (#3095); the shared fakes are in qa-helpers.fakes.ps1.

.EXAMPLE
scripts/fleet/qa-helpers-main-lock.test.ps1
Prints one line per check and exits 0, or 1 when any check failed.
#>
. (Join-Path $PSScriptRoot 'qa-helpers.fakes.ps1')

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
# #3212: the list names the older run 777 first and the newer 779 after it; the newest by createdAt is installed.
$newer = 'f' * 40
$r = Run 'install-main.ps1' @('-Serial', $S, '-ApkDir', (Join-Path $dir 'apkm11')) @{ FAKE_RUN_SHA = $sha; FAKE_NEWER_SHA = $newer; FAKE_MAIN = $newer }
CheckRun $r ($r.Code -eq 0 -and $r.Out -match "installed main at $newer \(run 779\)") 'install-main.ps1 takes the run with the newest createdAt, not the first row listed'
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


Complete-QaTest
