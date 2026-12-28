<#
.SYNOPSIS
Tests emu.ps1 (#1950) against a fake adb, aapt2 and heavy.ps1: only an emulator from the config that says
it is one, only app.mailcrane.debug, exactly `install -r <apk>`, one dev-mail keeper, a reused pid never
killed, and the test overrides and the keeper verb closed to a seat. The direct dev-mail run is in
emu-direct.test.ps1, restore and shutdown in emu-restore.test.ps1.

.EXAMPLE
scripts/fleet/emu.test.ps1
Prints one line per check and exits 0, or 1 when any check failed.
#>
. (Join-Path $PSScriptRoot 'emu-test-lib.ps1')
# ---- install
Set-TestEnv
# 0. the happy path, and the warning that the overrides are on
$r = Run @('install', '-Apk', $apk)
CheckRun $r ($r.Code -eq 0 -and $r.Out -match 'installed app\.mailcrane\.debug on 127\.0\.0\.1:5557') 'a debug APK on an emulator installs (exit 0)'
CheckRun $r ($r.Out -match 'WARNING: EMU_TEST=1') 'the test overrides print a warning'
$lines = Get-LogLines $r
CheckRun $r ($lines[0] -like 'aapt2 dump packagename *') "aapt2 reads the package name first (got '$($lines[0])')"
CheckRun $r (Test-PrivateCopy $r 'my app.apk') 'aapt2 and adb install read the same private copy, deleted afterwards'
# 7. order: connect, get-state, the qemu check, then install
$adb = @($lines | Where-Object { $_ -like 'adb *' })
CheckRun $r ($adb[-1] -ceq 'adb disconnect 127.0.0.1:5557') 'the connection install made is dropped last (#1962)'
$adb = @($adb | Select-Object -SkipLast 1)
$copy = @((Get-ReadPaths $r).Install)[0]
$expected = @('adb connect 127.0.0.1:5557', 'adb -s 127.0.0.1:5557 get-state', 'adb -s 127.0.0.1:5557 shell getprop ro.kernel.qemu', 'adb -s 127.0.0.1:5557 shell getprop ro.boot.qemu', "$installPrefix$copy")
CheckRun $r (($adb -join '|') -ceq ($expected -join '|')) "adb: connect, get-state, the qemu check, then install (got $($adb -join ' | '))"
# 8. exactly -r and the path, as one argument with its space; every call but connect is -s <serial>
CheckRun $r (@($adb | Where-Object { $_ -like '*install*' }).Count -eq 1 -and $adb[-1] -ceq "$installPrefix$copy" -and $r.Log -match 'adb-content apk') 'install gets exactly -r and the path, and installs the checked content'
CheckRun $r (@($adb | Where-Object { $_ -ne 'adb connect 127.0.0.1:5557' -and $_ -ne 'adb disconnect 127.0.0.1:5557' -and $_ -notlike 'adb -s 127.0.0.1:5557 *' }).Count -eq 0) 'every other adb call is -s <serial>'
# The path as given on the command line: relative works too.
Push-Location $dir
$r = Run @('install', 'my app.apk')
Pop-Location
CheckRun $r ($r.Code -eq 0 -and (Test-PrivateCopy $r 'my app.apk') -and $r.Out -match [regex]::Escape("from $apk")) 'a relative APK path, given positionally, is installed by its full path'

# The file swapped after aapt2 read it: what gets installed is still what aapt2 checked.
$swap = Join-Path $dir 'swap.apk'
Set-Content -LiteralPath $swap -Value 'debug'
$env:FAKE_SWAP = $swap
$r = Run @('install', '-Apk', $swap)
Remove-Item Env:\FAKE_SWAP
CheckRun $r ((Get-Content -Raw -LiteralPath $swap).Trim() -eq 'release') 'the fake aapt2 swapped the APK after answering'
CheckRun $r ($r.Code -eq 0 -and $r.Log -match 'adb-content debug' -and -not ($r.Log -match 'adb-content release')) 'a file swapped after the app-id check is not what gets installed'
CheckRun $r ($r.Log -match 'aapt2-swap-read-path refused' -and (Test-PrivateCopy $r 'swap.apk')) 'the private copy is held read-only until the install ends, then deleted'

# 1. a phone: no qemu property
$env:FAKE_KERNEL = 'EMPTY'
$r = Run @('install', '-Apk', $apk)
CheckRun $r ($r.Code -eq 1 -and $r.Out -match [regex]::Escape("127.0.0.1:5557 is not an emulator (ro.kernel.qemu / ro.boot.qemu isn't 1). Nothing was installed or changed.")) 'a phone is refused with the message'
CheckRun $r (-not ($r.Log -match ' install ')) 'a phone gets no install'
foreach ($v in '0', 'true', '1 x') {
    $env:FAKE_KERNEL = $v
    $r = Run @('install', '-Apk', $apk)
    CheckRun $r ($r.Code -eq 1 -and -not ($r.Log -match ' install ')) "ro.kernel.qemu '$v' is refused"
}
$env:FAKE_KERNEL = '1 '
$r = Run @('install', '-Apk', $apk)
CheckRun $r ($r.Code -eq 0) "ro.kernel.qemu '1 ' with CRLF is trimmed and allowed"
# 2. ro.boot.qemu alone
$env:FAKE_KERNEL = 'EMPTY'; $env:FAKE_BOOT = '1'
$r = Run @('install', '-Apk', $apk)
CheckRun $r ($r.Code -eq 0 -and $r.Log -match ' install ') 'ro.boot.qemu 1 with ro.kernel.qemu empty is allowed'
Set-TestEnv
# offline
$env:FAKE_STATE = 'offline'
$r = Run @('install', '-Apk', $apk)
CheckRun $r ($r.Code -eq 1 -and $r.Out -match 'offline or not connected' -and -not ($r.Log -match 'getprop|install')) 'an offline device exits 1 before the qemu check'
Set-TestEnv

# 3, 4. other app ids
foreach ($id in 'app.mailcrane', 'app.mailcrane.debugx', 'app.mailcrane.debug.test', 'App.Mailcrane.Debug', 'com.example') {
    $env:FAKE_PKG = $id
    $r = Run @('install', '-Apk', $apk)
    CheckRun $r ($r.Code -eq 1 -and $r.Out -match [regex]::Escape("'$id', not app.mailcrane.debug")) "app id '$id' is refused, naming both"
    CheckRun $r (-not ($r.Log -match 'adb ')) "app id '$id' gets no adb call at all"
}
Set-TestEnv
# 5. aapt2 failing, empty or missing
$env:FAKE_AAPT2_EXIT = '1'
$r = Run @('install', '-Apk', $apk)
CheckRun $r ($r.Code -eq 1 -and $r.Out -match "can't read the APK's app id" -and -not ($r.Log -match 'adb ')) 'aapt2 exiting 1 is refused'
Set-TestEnv
Remove-Item Env:\FAKE_PKG
$r = Run @('install', '-Apk', $apk)
CheckRun $r ($r.Code -eq 1 -and $r.Out -match "can't read the APK's app id" -and -not ($r.Log -match 'adb ')) 'empty aapt2 output is refused'
Set-TestEnv
$env:EMU_AAPT2 = Join-Path $dir 'no-such-aapt2.exe'
$r = Run @('install', '-Apk', $apk)
CheckRun $r ($r.Code -eq 1 -and -not ($r.Log -match 'adb ')) 'a missing aapt2 is refused'
Set-TestEnv
# no APK, a directory
foreach ($p in (Join-Path $dir 'none.apk'), $state) {
    $r = Run @('install', '-Apk', $p)
    CheckRun $r ($r.Code -eq 1 -and $r.Out -match 'no APK file' -and -not $r.Log) "'$p' isn't an APK file: refused before aapt2 and adb"
}

# 6. unknown, disabled, empty config
$r = Run @('install', '-Apk', $apk, '-Emulator', 'nope')
CheckRun $r ($r.Code -eq 1 -and $r.Out -match "no enabled emulator named 'nope'.*Enabled: vm1" -and -not $r.Log) '-Emulator nope exits 1, names the config, and calls nothing'
$env:EMU_CONFIG = $cfgMany
$r = Run @('install', '-Apk', $apk, '-Emulator', 'off')
CheckRun $r ($r.Code -eq 1 -and -not $r.Log) 'a disabled entry is refused by -Emulator'
$r = Run @('install', '-Apk', $apk)
CheckRun $r ($r.Code -eq 0 -and $r.Log -match 'adb -s 127\.0\.0\.1:5557 install') 'the default is the first enabled entry'
$r = Run @('install', '-Apk', $apk, '-Emulator', 'vm2')
CheckRun $r ($r.Code -eq 0 -and $r.Log -match 'adb connect 10\.0\.0\.2:5558' -and $r.Log -match 'adb -s 10\.0\.0\.2:5558 install -r') '-Emulator picks the named entry and its host'
$env:EMU_CONFIG = $cfgEmpty
$r = Run @('install', '-Apk', $apk)
CheckRun $r ($r.Code -eq 1 -and $r.Out -match 'no enabled emulator in' -and $r.Out -match 'empty\.json' -and -not $r.Log) 'a config with no emulators exits 1 naming the file'
Set-TestEnv

# 9. a failed install
$env:FAKE_INSTALL = 'Failure [INSTALL_FAILED_UPDATE_INCOMPATIBLE: Package app.mailcrane.debug signatures do not match]'
$env:FAKE_INSTALL_EXIT = '1'
$r = Run @('install', '-Apk', $apk)
CheckRun $r ($r.Code -eq 1 -and $r.Out -match 'INSTALL_FAILED_UPDATE_INCOMPATIBLE' -and $r.Out -match 'never uninstalls') 'a signature mismatch exits 1 and points to QA'
CheckRun $r (-not ($r.Log -match 'uninstall| pm ')) 'never uninstall or pm'
$env:FAKE_INSTALL_EXIT = '0'
$env:FAKE_INSTALL = 'Failure [INSTALL_FAILED_INSUFFICIENT_STORAGE]'
$r = Run @('install', '-Apk', $apk)
CheckRun $r ($r.Code -eq 1) 'exit 0 without a Success line is a failure'
Set-TestEnv

# 12. the overrides need EMU_TEST=1
Remove-Item Env:\EMU_TEST
$fakeOnly = Join-Path $dir 'fakeonly.json'
Set-Content -LiteralPath $fakeOnly -Value '{"emulators":[{"name":"fakeonly","port":5557}]}'
$env:EMU_CONFIG = $fakeOnly
$r = Run @('install', '-Apk', $apk, '-Emulator', 'fakeonly')
CheckRun $r ($r.Code -eq 1 -and $r.Out -match "no enabled emulator named 'fakeonly'" -and $r.Out -match 'qa-emulators\.json') 'without EMU_TEST=1, EMU_CONFIG is ignored (the real config is read)'
CheckRun $r (-not $r.Log -and -not ($r.Out -match 'WARNING')) 'without EMU_TEST=1, no fake tool runs and no warning'
$env:EMU_TEST = 'true'
$r = Run @('install', '-Apk', $apk, '-Emulator', 'fakeonly')
CheckRun $r ($r.Code -eq 1 -and $r.Out -match 'qa-emulators\.json' -and -not $r.Log) "EMU_TEST must be exactly 1 ('true' isn't)"
Set-TestEnv

# ---- capture (#2886)
Set-TestEnv
$r = Run @('capture', 'on')
$adb = @(Get-LogLines $r | Where-Object { $_ -like 'adb -s *' })
CheckRun $r ($adb -contains 'adb -s 127.0.0.1:5557 shell run-as app.mailcrane.debug mkdir -p files') 'capture on makes files/ first, for a fresh install'
CheckRun $r ($r.Code -eq 0 -and $r.Out -match 'capture on for app\.mailcrane\.debug on 127\.0\.0\.1:5557') 'capture on works on an emulator'
CheckRun $r ($adb[-2] -ceq 'adb -s 127.0.0.1:5557 shell run-as app.mailcrane.debug touch files/qa-capture' -and $adb[-1] -ceq 'adb -s 127.0.0.1:5557 shell am force-stop app.mailcrane.debug') 'capture on is exactly run-as touch, then force-stop, on the debug app id'
$r = Run @('capture', 'off')
$adb = @(Get-LogLines $r | Where-Object { $_ -like 'adb -s *' })
CheckRun $r ($r.Code -eq 0 -and $adb[-2] -ceq 'adb -s 127.0.0.1:5557 shell run-as app.mailcrane.debug rm -f files/qa-capture') 'capture off is exactly run-as rm -f'
$r = Run @('capture', 'status')
CheckRun $r ($r.Code -eq 0 -and $r.Out -match 'capture is on for' -and $r.Log -match 'run-as app\.mailcrane\.debug ls files/qa-capture') 'capture status reads the file'
$env:FAKE_LS_EXIT = '1'
$r = Run @('capture', 'status')
CheckRun $r ($r.Code -eq 0 -and $r.Out -match 'capture is off for') 'capture status says off with no file'
$env:FAKE_LS_EXIT = '1'
$env:FAKE_LS_OUT = 'run-as: package not debuggable: app.mailcrane.debug'
$r = Run @('capture', 'status')
CheckRun $r ($r.Code -eq 1 -and $r.Out -match "can't read the capture flag") 'capture status with run-as failing is an error, not off'
Remove-Item Env:\FAKE_LS_OUT
Remove-Item Env:\FAKE_LS_EXIT
$env:FAKE_FORCESTOP_EXIT = '1'
$r = Run @('capture', 'on')
$adb = @(Get-LogLines $r | Where-Object { $_ -like 'adb *' })
CheckRun $r ($r.Code -eq 1 -and $r.Out -match 'flag file is written' -and $r.Out -match 'app was not stopped' -and $r.Out -match 'exit 1' -and -not ($r.Out -match 'app stopped\)')) 'capture on with a failing force-stop is refused'
CheckRun $r ($adb[-1] -ceq 'adb disconnect 127.0.0.1:5557' -and $adb[-2] -ceq 'adb -s 127.0.0.1:5557 shell am force-stop app.mailcrane.debug') 'capture on refused after force-stop still drops the connection it made'
$r = Run @('capture', 'off')
$adb = @(Get-LogLines $r | Where-Object { $_ -like 'adb *' })
CheckRun $r ($r.Code -eq 1 -and $r.Out -match 'flag file is gone' -and $r.Out -match 'still running' -and -not ($r.Out -match 'app stopped')) 'capture off with a failing force-stop says the app still runs'
CheckRun $r ($adb[-1] -ceq 'adb disconnect 127.0.0.1:5557' -and $adb[-3] -ceq 'adb -s 127.0.0.1:5557 shell run-as app.mailcrane.debug rm -f files/qa-capture') 'capture off refused after force-stop drops the connection, rm -f ran first'
Remove-Item Env:\FAKE_FORCESTOP_EXIT
foreach ($v in 'EMPTY', '0') {
    $env:FAKE_KERNEL = $v
    foreach ($a in 'on', 'off') {
        $r = Run @('capture', $a)
        CheckRun $r ($r.Code -eq 1 -and $r.Out -match 'is not an emulator' -and -not ($r.Log -match 'run-as|force-stop')) "capture $a on a non-emulator (qemu '$v') is refused, nothing written"
        CheckRun $r (@(Get-LogLines $r | Where-Object { $_ -like 'adb *' })[-1] -ceq 'adb disconnect 127.0.0.1:5557') "capture $a refused on a non-emulator still drops the connection it made"
    }
}
Set-TestEnv
$env:FAKE_STATE = 'offline'
$r = Run @('capture', 'on')
CheckRun $r ($r.Code -eq 1 -and -not ($r.Log -match 'run-as')) 'capture on an offline device is refused, nothing written'
CheckRun $r (@(Get-LogLines $r | Where-Object { $_ -like 'adb *' }).Count -eq 0 -or @(Get-LogLines $r | Where-Object { $_ -like 'adb *' })[-1] -ceq 'adb disconnect 127.0.0.1:5557') 'capture refused offline leaves no connection open'
Set-TestEnv
$r = Run @('capture', 'on', '-Emulator', 'nope')
CheckRun $r ($r.Code -eq 1 -and $r.Out -match "no enabled emulator named 'nope'" -and -not $r.Log) 'capture -Emulator nope exits 1 and calls nothing'
foreach ($bad in 'sideways', 'on; id') {
    $r = Run @('capture', $bad)
    CheckRun $r ($r.Code -eq 1 -and -not ($r.Log -match 'run-as')) "capture '$bad' is not an action: refused, nothing written"
}
$r = Run @('capture')
CheckRun $r ($r.Code -eq 1 -and -not ($r.Log -match 'run-as')) 'capture with no action is refused, nothing written'
$src = Get-Content -Raw -LiteralPath (Join-Path $PSScriptRoot 'emu.ps1')
CheckRun (Run @('capture')) ($src -notmatch "run-as app\.mailcrane[ '`"]") 'no run-as on the release app id appears in emu.ps1'

# ---- dev-mail

# 13. the keeper without start's token. The record holds only the token's SHA-256.
$abcHash = -join ([Security.Cryptography.SHA256]::Create().ComputeHash([Text.Encoding]::UTF8.GetBytes('abc')) | ForEach-Object { $_.ToString('x2') })
$r = Run @('keep-dev-mail')
CheckRun $r ($r.Code -eq 1 -and $r.Out -match 'runs only when') 'keep-dev-mail without a token is refused'
Set-Content -LiteralPath (Join-Path $state 'emu-dev-mail.json') -Value ('{"tokenHash":"' + $abcHash + '","created":' + [DateTime]::UtcNow.Ticks + '}')
$env:EMU_DEV_MAIL_TOKEN = 'abd'
$r = Run @('keep-dev-mail')
CheckRun $r ($r.Code -eq 1 -and $r.Out -match 'runs only when') 'keep-dev-mail with the wrong token is refused'
Set-Content -LiteralPath (Join-Path $state 'emu-dev-mail.json') -Value ('{"tokenHash":"' + $abcHash + '","created":' + [DateTime]::UtcNow.AddMinutes(-5).Ticks + '}')
$env:EMU_DEV_MAIL_TOKEN = 'abc'
$r = Run @('keep-dev-mail')
CheckRun $r ($r.Code -eq 1 -and $r.Out -match 'runs only when') 'keep-dev-mail with a stale token is refused'
Check (-not (Get-Content -Raw -LiteralPath $heavyLog)) 'a refused keeper never runs heavy'
Remove-Item -Force (Join-Path $state 'emu-dev-mail.json')
Set-TestEnv

$r = Run @('dev-mail', 'stop')
CheckRun $r ($r.Code -eq 0 -and $r.Out -match "dev-mail isn't running") 'stop with no record: not running, exit 0'
$r = Run @('dev-mail', 'status')
CheckRun $r ($r.Code -eq 1 -and $r.Out -match 'keeper: not running' -and $r.Out -match 'closed') 'status with nothing running exits 1'

# a phone: start refused, nothing launched
$env:FAKE_KERNEL = 'EMPTY'
$r = Run @('dev-mail', 'start')
CheckRun $r ($r.Code -eq 1 -and $r.Out -match 'is not an emulator' -and @(Get-Keepers).Count -eq 0 -and -not (Read-StateFile)) 'dev-mail start on a phone starts nothing'
Set-TestEnv

$r = Run @('dev-mail', 'stop')
Set-TestEnv
[IO.File]::WriteAllText($heavyLog, '')

# 10. start twice: one keeper
$r = Run @('dev-mail', 'start', '-NewMailEvery', '30')
CheckRun $r ($r.Code -eq 0 -and $r.Out -match 'IMAP 1993/1143, SMTP 1465/1587, JMAP 1443') 'dev-mail start waits for the port and prints the ports'
$st = Read-StateFile
Check ($st -and $st.pid -and $st.start -and -not $st.token -and -not $st.tokenHash) "the keeper recorded its pid and start time and cleared the token (got $($st | ConvertTo-Json -Compress))"
$hl = @((Get-Content -LiteralPath $heavyLog) | Where-Object { $_ -like 'heavy -Priority cargo*' })
Check ($hl.Count -eq 1 -and $hl[0] -like 'heavy -Priority cargo xtask dev-mail --new-mail-every 30 --serial 127.0.0.1:5557 in *') "the keeper runs heavy.ps1 -Priority cargo xtask dev-mail --new-mail-every 30 --serial 127.0.0.1:5557 (got $($hl -join ' | '))"
$r = Run @('dev-mail', 'start')
CheckRun $r ($r.Code -eq 0 -and $r.Out -match "dev-mail is already running \(pid $($st.pid)") 'a second start says already running'
$hl = @((Get-Content -LiteralPath $heavyLog) | Where-Object { $_ -like 'heavy -Priority cargo*' })
Check ($hl.Count -eq 1 -and @(Get-Keepers).Count -eq 1 -and (Read-StateFile).pid -eq $st.pid) "a second start starts no second keeper (heavy runs: $($hl.Count), keepers: $(@(Get-Keepers).Count))"
$r = Run @('dev-mail', 'status')
CheckRun $r ($r.Code -eq 0 -and $r.Out -match 'keeper: running' -and $r.Out -match 'server outside the slot' -and $r.Out -match 'listening') 'status: all three facts hold, exit 0'
$r = Run @('dev-mail', 'stop')
CheckRun $r ($r.Code -eq 0 -and $r.Out -match 'dev-mail stopped') 'stop stops the keeper and the port closes'
Start-Sleep -Milliseconds 500
Check (@(Get-Keepers).Count -eq 0 -and -not (Read-StateFile)) 'after stop: no keeper, no record'
$r = Run @('dev-mail', 'stop')
CheckRun $r ($r.Code -eq 0 -and $r.Out -match "isn't running") 'a second stop does nothing'

# Two starts at once: the second waits for the first and finds its keeper.
[IO.File]::WriteAllText($heavyLog, '')
$env:FAKE_LOG = Join-Path $dir 'log-race.txt'
# Each handle is read the moment its process starts: PowerShell 5.1 has no ExitCode for a process that
# exited before its handle was opened, and the second start can finish while the first is still awaited.
$racers = foreach ($n in 1, 2) {
    $p = Start-Process -FilePath powershell -ArgumentList @('-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', "`"$script`"", 'dev-mail', 'start') -WindowStyle Hidden -WorkingDirectory $dir -PassThru -RedirectStandardOutput (Join-Path $dir "race-$n.txt")
    $null = $p.Handle
    $p
}
foreach ($p in $racers) { $p.WaitForExit() }
$hl = @((Get-Content -LiteralPath $heavyLog) | Where-Object { $_ -like 'heavy -Priority cargo*' })
Check ($hl.Count -eq 1 -and @(Get-Keepers).Count -eq 1 -and @($racers | Where-Object { $_.ExitCode -ne 0 }).Count -eq 0) "two starts at once: both exit 0, one keeper (heavy runs: $($hl.Count), keepers: $(@(Get-Keepers).Count), exits: $(($racers | ForEach-Object { $_.ExitCode }) -join ','))"
$r = Run @('dev-mail', 'stop')
CheckRun $r ($r.Code -eq 0 -and $r.Out -match 'dev-mail stopped') 'and one stop stops it'

# A stop while a start is still going: it waits for the start, then stops what it started; never "isn't
# running" with dev-mail coming up after it. The keeper waits 3 s before it reads start's token record.
[IO.File]::WriteAllText($heavyLog, '')
$env:EMU_KEEPER_DELAY_MS = '3000'
$starter = Start-Process -FilePath powershell -ArgumentList @('-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', "`"$script`"", 'dev-mail', 'start') -WindowStyle Hidden -WorkingDirectory $dir -PassThru -RedirectStandardOutput (Join-Path $dir 'start-during-stop.txt')
$null = $starter.Handle
for ($i = 0; $i -lt 200 -and -not (Read-StateFile).tokenHash; $i++) { Start-Sleep -Milliseconds 50 }
$tokenSeen = [bool](Read-StateFile).tokenHash
$tokenPlain = [bool](Read-StateFile).token
$r = Run @('dev-mail', 'stop')
$starter.WaitForExit()
Remove-Item Env:\EMU_KEEPER_DELAY_MS
Start-Sleep -Milliseconds 500
Check ($tokenSeen -and -not $tokenPlain) 'the stop below ran while start had only written its token record (its hash, never the token)'
CheckRun $r ($r.Code -eq 0 -and $r.Out -match 'dev-mail stopped' -and -not ($r.Out -match "isn't running")) 'a stop during a start waits for it and stops it'
Check (@(Get-Keepers).Count -eq 0 -and -not (Read-StateFile) -and -not (Test-TestPort)) "after that stop: no keeper, no record, port closed (keepers: $(@(Get-Keepers).Count))"

# The port still open after the keeper and its heavy run are stopped: exit 1, and the record is kept.
[IO.File]::WriteAllText($heavyLog, '')
$env:FAKE_HEAVY_ORPHAN = '1'
$env:EMU_STOP_WAIT_SECONDS = '3'
$r = Run @('dev-mail', 'start')
$orphanFile = Join-Path $dir 'orphan.pid'
$r = Run @('dev-mail', 'stop')
CheckRun $r ($r.Code -eq 1 -and $r.Out -match 'may still be held' -and (Read-StateFile).heavyPid) 'a stop that leaves the port open exits 1 and keeps the record'
Remove-Item Env:\FAKE_HEAVY_ORPHAN, Env:\EMU_STOP_WAIT_SECONDS
$r = Run @('dev-mail', 'stop')
CheckRun $r ($r.Code -eq 1 -and $r.Out -match 'still listens' -and $r.Out -match 'not a process this script started' -and -not (Read-StateFile)) 'a retry with nothing of ours left: exit 1 (port still open), record cleared'
if (Test-Path -LiteralPath $orphanFile) { Stop-Process -Id ([int](Get-Content $orphanFile)) -Force -ErrorAction SilentlyContinue; Remove-Item -Force $orphanFile }
Start-Sleep -Milliseconds 300
$r = Run @('dev-mail', 'stop')
CheckRun $r ($r.Code -eq 0 -and $r.Out -match "isn't running") 'once the port is closed, stop says not running'

# The keeper killed by hand: status says so; the next start starts a new one.
[IO.File]::WriteAllText($heavyLog, '')
$r = Run @('dev-mail', 'start')
$st = Read-StateFile
if ($st) { Stop-Process -Id ([int]$st.pid) -Force -ErrorAction SilentlyContinue }
for ($i = 0; $i -lt 240 -and (Test-Path -LiteralPath $serverPidFile) -and (Get-Process -Id ([int](Get-Content $serverPidFile)) -ErrorAction SilentlyContinue); $i++) { Start-Sleep -Milliseconds 250 }
$r = Run @('dev-mail', 'status')
CheckRun $r ($r.Code -eq 1 -and $r.Out -match 'keeper: not running') 'a keeper killed by hand: status exits 1'
$r = Run @('dev-mail', 'start')
CheckRun $r ($r.Code -eq 0 -and (Read-StateFile).pid -ne $st.pid) 'the next start starts a new keeper'
$r = Run @('dev-mail', 'stop')
CheckRun $r ($r.Code -eq 0) 'and stop stops it'

# A failing build: the keeper exits, start shows its log.
$env:FAKE_HEAVY_FAIL = '1'
$r = Run @('dev-mail', 'start')
CheckRun $r ($r.Code -eq 1 -and $r.Out -match 'keeper exited' -and $r.Out -match 'could not compile') 'a keeper that exits before the port listens: exit 1 with its log'
Check (-not (Read-StateFile)) 'and leaves no record'
Set-TestEnv

# The port taken by something that isn't ours.
$l = New-Object Net.Sockets.TcpListener([Net.IPAddress]::Loopback, $testPort)
$l.Start()
try {
    $r = Run @('dev-mail', 'start')
    CheckRun $r ($r.Code -eq 1 -and $r.Out -match "port $testPort is in use \(another seat's dev-mail\?\)" -and @(Get-Keepers).Count -eq 0) 'a port in use with no keeper of ours: exit 1, nothing started'
} finally { $l.Stop() }

# 11. stop with a recorded pid whose start time differs: nothing killed, even with emu.ps1 in its command line.
$decoy = Start-Process -FilePath powershell -ArgumentList @('-NoProfile', '-Command', 'Start-Sleep 60 # emu.ps1 keep-dev-mail') -WindowStyle Hidden -PassThru
Start-Sleep -Milliseconds 500
$ticks = (Get-Process -Id $decoy.Id).StartTime.ToUniversalTime().Ticks
Set-Content -LiteralPath (Join-Path $state 'emu-dev-mail.json') -Value ('{"pid":' + $decoy.Id + ',"start":' + ($ticks - 10000000) + '}')
$r = Run @('dev-mail', 'stop')
CheckRun $r ($r.Code -eq 0 -and $r.Out -match "isn't running") 'stop with a reused pid: not running'
Check (-not $decoy.HasExited) 'the reused pid is not killed'
# The same pid and start time, but a command line without emu.ps1: never killed either.
$other = Start-Process -FilePath powershell -ArgumentList @('-NoProfile', '-Command', 'Start-Sleep 60') -WindowStyle Hidden -PassThru
Start-Sleep -Milliseconds 500
$ticks = (Get-Process -Id $other.Id).StartTime.ToUniversalTime().Ticks
Set-Content -LiteralPath (Join-Path $state 'emu-dev-mail.json') -Value ('{"pid":' + $other.Id + ',"start":' + $ticks + '}')
$r = Run @('dev-mail', 'stop')
Check (-not $other.HasExited -and $r.Out -match "isn't running") 'a process whose command line is not emu.ps1 is not killed'
foreach ($p in $decoy, $other) { Stop-Process -Id $p.Id -Force -ErrorAction SilentlyContinue }

# -NewMailEvery is a validated integer.
foreach ($v in '0', '86401', '5; calc', 'x') {
    $r = Run @('dev-mail', 'start', '-NewMailEvery', $v)
    CheckRun $r ($r.Code -ne 0 -and -not $r.Log -and @(Get-Keepers).Count -eq 0) "-NewMailEvery '$v' is refused by the parameter"
}
# No pass-through parameter.
$r = Run @('install', '-Apk', $apk, '-Serial', 'R58M123')
CheckRun $r ($r.Code -ne 0 -and -not $r.Log) 'there is no -Serial parameter'

# ---- #1962: the override paths, and who disconnects
Set-TestEnv
# An override outside the temp folder is refused when EMU_TEST=1 is on (without it the overrides are ignored, test 12), and nothing runs.
$outside = Join-Path ([IO.Path]::GetPathRoot($dir)) 'emu-outside\adb.cmd'
$env:EMU_ADB = $outside
$r = Run @('install', '-Apk', $apk)
CheckRun $r ($r.Code -eq 1 -and $r.Out -match 'EMU_ADB' -and $r.Out -match 'temp folder' -and -not $r.Log) 'an EMU_ADB outside the temp folder is refused, and no fake runs'
$tempParent = (Join-Path ([Environment]::GetFolderPath('LocalApplicationData')) 'Temp').TrimEnd('\', '/')
$env:EMU_ADB = "$tempParent-sibling\adb.cmd"
$r = Run @('install', '-Apk', $apk)
CheckRun $r ($r.Code -eq 1 -and $r.Out -match 'temp folder' -and -not $r.Log) 'a folder that only starts with the temp path is outside it'
$env:EMU_ADB = Join-Path $dir '..\..\adb.cmd'
$r = Run @('install', '-Apk', $apk)
CheckRun $r ($r.Code -eq 1 -and $r.Out -match 'temp folder' -and -not $r.Log) 'a .. that climbs out of the temp folder is refused'
Set-TestEnv
# #2072: the temp folder comes from the profile, not from TMP/TEMP, and a link under it doesn't count as under it.
$savedTmp = @{ TMP = $env:TMP; TEMP = $env:TEMP }
$env:TMP = [IO.Path]::GetPathRoot($dir); $env:TEMP = $env:TMP
$env:EMU_ADB = Join-Path ([IO.Path]::GetPathRoot($dir)) 'emu-any\prog.exe'
$r = Run @('install', '-Apk', $apk)
CheckRun $r ($r.Code -eq 1 -and $r.Out -match 'EMU_ADB' -and $r.Out -match 'temp folder' -and -not $r.Log) 'TMP and TEMP set to the drive root do not make an EMU_ADB there pass (#2072)'
$env:TMP = $savedTmp.TMP; $env:TEMP = $savedTmp.TEMP
Set-TestEnv
$linkTarget = Join-Path $env:LOCALAPPDATA "emu-link-target-$PID"
$linkDir = Join-Path $dir 'link'
New-Item -ItemType Directory -Force -Path $linkTarget | Out-Null
Copy-Item -LiteralPath $env:EMU_ADB -Destination (Join-Path $linkTarget 'adb.cmd')
New-Item -ItemType Junction -Path $linkDir -Target $linkTarget | Out-Null
try {
    $env:EMU_ADB = Join-Path $linkDir 'adb.cmd'
    $r = Run @('install', '-Apk', $apk)
    CheckRun $r ($r.Code -eq 1 -and $r.Out -match 'EMU_ADB' -and $r.Out -match 'link' -and -not $r.Log) 'an EMU_ADB through a junction under the temp folder is refused (#2072)'
} finally {
    (Get-Item -LiteralPath $linkDir).Delete()
    Remove-Item -Recurse -Force -LiteralPath $linkTarget -ErrorAction SilentlyContinue
}
Set-TestEnv

# install: it disconnects the link it made, on success and on failure; an existing link is left alone.
$r = Run @('install', '-Apk', $apk)
$adb = @(Get-LogLines $r | Where-Object { $_ -like 'adb *' })
CheckRun $r ($r.Code -eq 0 -and $adb[-1] -ceq 'adb disconnect 127.0.0.1:5557') "install drops the connection it made (got $($adb[-1]))"
$env:FAKE_INSTALL = 'Failure [INSTALL_FAILED_X]'
$r = Run @('install', '-Apk', $apk)
$adb = @(Get-LogLines $r | Where-Object { $_ -like 'adb *' })
CheckRun $r ($r.Code -eq 1 -and $adb[-1] -ceq 'adb disconnect 127.0.0.1:5557') 'a failed install drops it too'
Set-TestEnv
$env:FAKE_CONNECT = 'already'
$r = Run @('install', '-Apk', $apk)
CheckRun $r ($r.Code -eq 0 -and $r.Log -notmatch 'adb disconnect') 'an already-connected link is not dropped'
Set-TestEnv
$cfgLocal = Join-Path $dir 'local.json'
Set-Content -LiteralPath $cfgLocal -Value '{"emulators":[{"name":"loc","port":5554,"local":true}]}'
$env:EMU_CONFIG = $cfgLocal
$r = Run @('install', '-Apk', $apk)
CheckRun $r ($r.Code -eq 0 -and $r.Log -notmatch 'adb connect' -and $r.Log -notmatch 'adb disconnect') 'a local entry makes no connect and no disconnect'
Set-TestEnv

# dev-mail: start records that it connected, stop disconnects; an existing link is not dropped.
$r = Run @('dev-mail', 'start')
$st = Read-StateFile
CheckRun $r ($r.Code -eq 0 -and $r.Log -notmatch 'adb disconnect' -and $st.connectedByUs -eq $true) "dev-mail start keeps the link and records connectedByUs (got $($st | ConvertTo-Json -Compress))"
$r = Run @('dev-mail', 'stop')
CheckRun $r ($r.Code -eq 0 -and $r.Log -match 'adb disconnect 127\.0\.0\.1:5557') 'dev-mail stop drops the link start made'
Set-TestEnv
$env:FAKE_CONNECT = 'already'
$r = Run @('dev-mail', 'start')
$st = Read-StateFile
CheckRun $r ($r.Code -eq 0 -and $st.connectedByUs -ne $true) 'an already-connected start records no connectedByUs'
$r = Run @('dev-mail', 'stop')
CheckRun $r ($r.Code -eq 0 -and $r.Log -notmatch 'adb disconnect') 'and stop then leaves the link alone'
Set-TestEnv
# #2650: a server that lets its port go 1 s after its keeper: stop returns only once the port refuses connects,
# and the next start finds it free.
$env:FAKE_HEAVY_LATE_CLOSE_MS = '1000'
$r = Run @('dev-mail', 'start')
$r = Run @('dev-mail', 'stop')
$freeAfterStop = -not (Test-TestPort)
CheckRun $r ($r.Code -eq 0 -and $freeAfterStop -and -not (Read-StateFile)) "a stop waits for a server slow to close its port (port free after stop: $freeAfterStop)"
Set-TestEnv
$r = Run @('dev-mail', 'start')
CheckRun $r ($r.Code -eq 0 -and (Test-TestPort)) 'and the start after it starts'
$r = Run @('dev-mail', 'stop')
Set-TestEnv
# #2650: a server still listening whose full queue refuses connects isn't closed: stop waits until it lets the port
# go. Main's stop read the refusal's timeout as closed and returned while the server still listened.
$env:FAKE_HEAVY_LATE_CLOSE_MS = '3000'
$env:FAKE_HEAVY_BACKLOG = '1'
$r = Run @('dev-mail', 'start')
$r = Run @('dev-mail', 'stop')
$listening = @(Get-NetTCPConnection -State Listen -LocalPort $testPort -ErrorAction SilentlyContinue).Count
CheckRun $r ($r.Code -eq 0 -and $listening -eq 0) "a stop waits for a server whose full queue refuses connects (listeners on the port after stop: $listening)"
Set-TestEnv
# #2083: stop only tidies the link up: without adb it warns, carries on and still clears the record.
$r = Run @('dev-mail', 'start')
$goodAdb = $env:EMU_ADB
$env:EMU_ADB = Join-Path $dir 'no-such-adb.exe'
$r = Run @('dev-mail', 'stop')
CheckRun $r ($r.Code -eq 0 -and $r.Out -match 'WARNING: adb not found' -and $r.Out -match 'Looked in: EMU_ADB \(.*no-such-adb' -and $r.Out -match 'dev-mail stopped' -and -not (Read-StateFile)) 'dev-mail stop without adb warns, names where it looked, and still stops (#2083)'
$env:EMU_ADB = $goodAdb
Set-TestEnv

# Two seats at once (#1962 review): a start that connected (`connected to`) finds a keeper another start launched
# on an `already connected` link. It must not drop that link, and it records nothing of it.
$env:FAKE_CONNECT = 'already'
$r = Run @('dev-mail', 'start')
Remove-Item Env:\FAKE_CONNECT
$r = Run @('dev-mail', 'start')
CheckRun $r ($r.Code -eq 0 -and $r.Out -match 'already running' -and $r.Log -notmatch 'adb disconnect') 'a start that connected leaves the link a live keeper uses (no adb disconnect)'

# A keeper serves one emulator: a start for another one is refused, non-zero, with a message; the keeper stays.
$cfgTwo = Join-Path $dir 'two.json'
Set-Content -LiteralPath $cfgTwo -Value '{"emulators":[{"name":"vm1","port":5557},{"name":"vm2","port":5558,"host":"10.0.0.2"}]}'
$env:EMU_CONFIG = $cfgTwo
$before = (Read-StateFile).pid
$r = Run @('dev-mail', 'start', '-Emulator', 'vm2')
CheckRun $r ($r.Code -eq 1 -and $r.Out -match 'serves 127\.0\.0\.1:5557, not 10\.0\.0\.2:5558' -and (Read-StateFile).pid -eq $before -and @(Get-Keepers).Count -eq 1) 'a start for another emulator is refused while the keeper serves the first'
Set-TestEnv
$r = Run @('dev-mail', 'stop')
CheckRun $r ($r.Code -eq 0) 'and stop stops it'

Complete-EmuTest
