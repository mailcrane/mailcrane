<#
.SYNOPSIS
Tests emu.ps1 (#1950) against a fake adb, aapt2 and heavy.ps1: only an emulator from the config that says
it is one, only app.mailcrane.debug, exactly `install -r <apk>`, one dev-mail keeper, a reused pid never
killed, and the test overrides and the keeper verb closed to a seat.

.EXAMPLE
scripts/fleet/emu.test.ps1
Prints one line per check and exits 0, or 1 when any check failed.
#>
$script = Join-Path $PSScriptRoot 'emu.ps1'
$dir = Join-Path ([IO.Path]::GetTempPath()) "emu-test-$PID"
$state = Join-Path $dir 'state'
New-Item -ItemType Directory -Force $dir, $state | Out-Null
$failed = 0
function Check([bool] $ok, [string] $what) {
    if ($ok) { Write-Output "ok   $what" } else { Write-Output "FAIL $what"; $script:failed++ }
}
function CheckRun($Run, [bool] $ok, [string] $what) {
    Check $ok $what
    if (-not $ok) {
        Write-Output "     exit $($Run.Code)"
        Write-Output "     output:"; @("$($Run.Out)" -split "`n") | ForEach-Object { "       $_" }
        Write-Output "     log:"; @("$($Run.Log)" -split "`r?`n") | ForEach-Object { "       $_" }
    }
}

$fakeLogHelper = @'
function Write-FakeLog([string] $Line) {
    for ($try = 1; $try -le 20; $try++) {
        try { [IO.File]::AppendAllText($env:FAKE_LOG, "$Line`r`n"); return } catch { Start-Sleep -Milliseconds 50 }
    }
    exit 97
}
'@
# adb: logs every call. FAKE_KERNEL and FAKE_BOOT are the qemu properties ('EMPTY' for none; defaults 1 and
# none), FAKE_STATE get-state's answer, FAKE_INSTALL the install's output and FAKE_INSTALL_EXIT its exit.
Set-Content -LiteralPath (Join-Path $dir 'adb.ps1') -Encoding utf8 -Value ($fakeLogHelper + @'
Write-FakeLog ("adb " + ($args -join ' '))
function Prop([string] $v, [string] $def) { if (-not $v) { return $def }; if ($v -eq 'EMPTY') { return '' }; return $v }
$rest = @($args | Select-Object -Skip 2)
if ($args[0] -eq 'connect') { "connected to $($args[1])" }
elseif ($rest[0] -eq 'get-state') { if ($env:FAKE_STATE) { $env:FAKE_STATE } else { 'device' } }
elseif ($rest -join ' ' -eq 'shell getprop ro.kernel.qemu') { [Console]::Out.Write((Prop $env:FAKE_KERNEL '1') + "`r`n") }
elseif ($rest -join ' ' -eq 'shell getprop ro.boot.qemu') { [Console]::Out.Write((Prop $env:FAKE_BOOT '') + "`r`n") }
elseif ($rest[0] -eq 'install') {
    # What it installs: the file's content at the moment adb reads it.
    Write-FakeLog ("adb-content " + "$(Get-Content -Raw -LiteralPath $args[-1])".Trim())
    'Performing Streamed Install'
    if ($env:FAKE_INSTALL) { $env:FAKE_INSTALL } else { 'Success' }
    if ($env:FAKE_INSTALL_EXIT) { exit [int]$env:FAKE_INSTALL_EXIT }
}
exit 0
'@)
# aapt2: logs, prints FAKE_PKG and exits FAKE_AAPT2_EXIT. FAKE_SWAP: once it has answered, it writes
# 'release' over that file (the APK path given to emu.ps1) and tries the same on the path it read.
Set-Content -LiteralPath (Join-Path $dir 'aapt2.ps1') -Encoding utf8 -Value ($fakeLogHelper + @'
Write-FakeLog ("aapt2 " + ($args -join ' '))
if ($env:FAKE_PKG) { $env:FAKE_PKG }
if ($env:FAKE_SWAP) {
    [IO.File]::WriteAllText($env:FAKE_SWAP, 'release')
    try { [IO.File]::WriteAllText($args[-1], 'release'); Write-FakeLog 'aapt2-swap-read-path ok' } catch { Write-FakeLog 'aapt2-swap-read-path refused' }
}
if ($env:FAKE_AAPT2_EXIT) { exit [int]$env:FAKE_AAPT2_EXIT }
exit 0
'@)
foreach ($tool in 'adb', 'aapt2') {
    Set-Content -LiteralPath (Join-Path $dir "$tool.cmd") -Encoding ascii -Value @"
@echo off
echo * $tool note on stderr 1>&2
powershell -NoProfile -NonInteractive -ExecutionPolicy Bypass -File "%~dp0$tool.ps1" %*
exit /b %ERRORLEVEL%
"@
}
# heavy.ps1: like the real one, a run first relaunches itself in a child powershell, and only that child
# writes the server record, so -Status names the child's pid. `cargo xtask dev-mail ...` logs to
# FAKE_HEAVY_LOG, listens on EMU_PORT and runs until its caller (the keeper) is gone, as the real one stops
# its server; FAKE_HEAVY_FAIL=1 fails the build. FAKE_HEAVY_ORPHAN=1 leaves the port to a detached process
# (its pid in orphan.pid) that outlives the run. -Status lists the server while it runs, -Cancel stops it.
$serverPidFile = Join-Path $dir 'server.pid'
Set-Content -LiteralPath (Join-Path $dir 'heavy.ps1') -Encoding utf8 -Value @'
$pidFile = Join-Path $env:FAKE_DIR 'server.pid'
function Get-Server {
    if (-not (Test-Path -LiteralPath $pidFile)) { return $null }
    $id = [int](Get-Content -LiteralPath $pidFile)
    return (Get-Process -Id $id -ErrorAction SilentlyContinue)
}
if ($args[0] -eq '-Status') {
    "heavy: server outside the slot: other (pid 1) running cargo xtask dev-mail since 00:00:00"
    $s = Get-Server
    if ($s) { "heavy: server outside the slot: test (pid $($s.Id)) running cargo xtask dev-mail since 00:00:00" }
    exit 0
}
if ($args[0] -eq '-Cancel') {
    [IO.File]::AppendAllText($env:FAKE_HEAVY_LOG, "heavy -Cancel`r`n")
    $s = Get-Server
    if ($s) { Stop-Process -Id $s.Id -Force }
    exit 0
}
$parent = (Get-CimInstance Win32_Process -Filter "ProcessId = $PID").ParentProcessId
if ($env:FAKE_HEAVY_PARENT -ne "$parent") {
    $env:FAKE_HEAVY_PARENT = "$PID"
    $env:FAKE_HEAVY_CALLER = "$parent"
    & powershell.exe -NoProfile -ExecutionPolicy Bypass -File $PSCommandPath @args
    exit $LASTEXITCODE
}
[IO.File]::AppendAllText($env:FAKE_HEAVY_LOG, ("heavy " + ($args -join ' ') + " in " + (Get-Location).Path + "`r`n"))
if ($env:FAKE_HEAVY_FAIL -eq '1') { 'error: could not compile'; exit 101 }
$caller = [int]$env:FAKE_HEAVY_CALLER
Set-Content -LiteralPath $pidFile -Value $PID
if ($env:FAKE_HEAVY_ORPHAN -eq '1') {
    $code = "`$l = New-Object Net.Sockets.TcpListener([Net.IPAddress]::Loopback, $($env:EMU_PORT)); `$l.Start(); while (`$true) { Start-Sleep 1 }"
    $o = Start-Process -FilePath powershell.exe -ArgumentList @('-NoProfile', '-Command', $code) -WindowStyle Hidden -PassThru
    Set-Content -LiteralPath (Join-Path $env:FAKE_DIR 'orphan.pid') -Value $o.Id
    'heavy: built; running the server'
    while ((Get-Process -Id $parent -ErrorAction SilentlyContinue) -and (Get-Process -Id $caller -ErrorAction SilentlyContinue)) { Start-Sleep -Milliseconds 200 }
    exit 0
}
$l = New-Object Net.Sockets.TcpListener([Net.IPAddress]::Loopback, [int]$env:EMU_PORT)
$l.Start()
'heavy: built; running the server'
while ((Get-Process -Id $parent -ErrorAction SilentlyContinue) -and (Get-Process -Id $caller -ErrorAction SilentlyContinue)) { Start-Sleep -Milliseconds 200 }
$l.Stop()
'@

$cfgOne = Join-Path $dir 'one.json'
Set-Content -LiteralPath $cfgOne -Value '{"emulators":[{"name":"vm1","port":5557}]}'
$cfgMany = Join-Path $dir 'many.json'
Set-Content -LiteralPath $cfgMany -Value '{"emulators":[{"name":"off","port":5560,"enabled":false},{"name":"vm1","port":5557},{"name":"vm2","port":5558,"host":"10.0.0.2"}]}'
$cfgEmpty = Join-Path $dir 'empty.json'
Set-Content -LiteralPath $cfgEmpty -Value '{}'

$apk = Join-Path $dir 'my app.apk'
Set-Content -LiteralPath $apk -Value 'apk'
$heavyLog = Join-Path $dir 'heavy-log.txt'
[IO.File]::WriteAllText($heavyLog, '')
# A port the OS says is free now, not one picked from the pid that something may already hold.
$probe = New-Object Net.Sockets.TcpListener([Net.IPAddress]::Loopback, 0)
$probe.Start()
$testPort = $probe.LocalEndpoint.Port
$probe.Stop()
function Test-TestPort {
    $c = New-Object Net.Sockets.TcpClient
    try { $c.Connect('127.0.0.1', $testPort); return $true } catch { return $false } finally { $c.Close() }
}

function Set-TestEnv {
    $env:EMU_TEST = '1'
    $env:EMU_ADB = Join-Path $dir 'adb.cmd'
    $env:EMU_AAPT2 = Join-Path $dir 'aapt2.cmd'
    $env:EMU_HEAVY = Join-Path $dir 'heavy.ps1'
    $env:EMU_CONFIG = $cfgOne
    $env:EMU_STATE_DIR = $state
    $env:EMU_PORT = "$testPort"
    $env:EMU_WAIT_SECONDS = '30'
    # No built binaries by default (#2020): dev-mail goes through the fake heavy.ps1. The direct-run tests set their own.
    $env:EMU_CORE_DIR = Join-Path $dir 'core'
    $env:EMU_TARGET_DIR = Join-Path $dir 'no-target'
    $env:FAKE_DIR = $dir
    $env:FAKE_HEAVY_LOG = $heavyLog
    $env:FAKE_PKG = 'app.mailcrane.debug'
    foreach ($n in 'FAKE_KERNEL', 'FAKE_BOOT', 'FAKE_STATE', 'FAKE_INSTALL', 'FAKE_INSTALL_EXIT', 'FAKE_AAPT2_EXIT', 'FAKE_HEAVY_FAIL', 'FAKE_HEAVY_ORPHAN', 'FAKE_SWAP', 'EMU_KEEPER_DELAY_MS', 'EMU_DEV_MAIL_TOKEN', 'EMU_XTASK_RUN') {
        Remove-Item "Env:\$n" -ErrorAction SilentlyContinue
    }
}
$runCount = 0
function Run([string[]] $ScriptArgs) {
    $script:runCount++
    $env:FAKE_LOG = Join-Path $dir "log-$($script:runCount).txt"
    [IO.File]::WriteAllText($env:FAKE_LOG, '')
    $out = & powershell -NoProfile -NonInteractive -ExecutionPolicy Bypass -File $script @ScriptArgs 2>&1
    $code = $LASTEXITCODE
    return [pscustomobject]@{ Code = $code; Out = "$($out -join "`n")"; Log = "$(Get-Content -LiteralPath $env:FAKE_LOG -Raw)" }
}
function Get-LogLines($Run) { return @("$($Run.Log)" -split "`r?`n" | Where-Object { $_ }) }
# aapt2 and adb install read one private copy of the APK, never the path given twice (#1958 review).
function Get-ReadPaths($Run) {
    $lines = Get-LogLines $Run
    $a = @($lines | Where-Object { $_ -like 'aapt2 dump packagename *' } | ForEach-Object { $_.Substring('aapt2 dump packagename '.Length) })
    $i = @($lines | Where-Object { $_ -like 'adb -s * install -r *' } | ForEach-Object { $_ -replace '^adb -s \S+ install -r ', '' })
    return [pscustomobject]@{ Aapt2 = $a; Install = $i }
}
function Test-PrivateCopy($Run, [string] $Leaf) {
    $p = Get-ReadPaths $Run
    if ($p.Aapt2.Count -ne 1 -or $p.Install.Count -ne 1 -or $p.Aapt2[0] -cne $p.Install[0]) { return $false }
    $c = $p.Install[0]
    return ((Split-Path -Leaf $c) -ceq $Leaf -and (Split-Path -Leaf (Split-Path -Parent $c)) -like 'emu-apk-*' -and -not (Test-Path -LiteralPath (Split-Path -Parent $c)))
}
$installPrefix = 'adb -s 127.0.0.1:5557 install -r '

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
$copy = @((Get-ReadPaths $r).Install)[0]
$expected = @('adb connect 127.0.0.1:5557', 'adb -s 127.0.0.1:5557 get-state', 'adb -s 127.0.0.1:5557 shell getprop ro.kernel.qemu', 'adb -s 127.0.0.1:5557 shell getprop ro.boot.qemu', "$installPrefix$copy")
CheckRun $r (($adb -join '|') -ceq ($expected -join '|')) "adb: connect, get-state, the qemu check, then install (got $($adb -join ' | '))"
# 8. exactly -r and the path, as one argument with its space; every call but connect is -s <serial>
CheckRun $r (@($adb | Where-Object { $_ -like '*install*' }).Count -eq 1 -and $adb[-1] -ceq "$installPrefix$copy" -and $r.Log -match 'adb-content apk') 'install gets exactly -r and the path, and installs the checked content'
CheckRun $r (@($adb | Where-Object { $_ -ne 'adb connect 127.0.0.1:5557' -and $_ -notlike 'adb -s 127.0.0.1:5557 *' }).Count -eq 0) 'every other adb call is -s <serial>'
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

# ---- dev-mail
function Get-Keepers { return @(Get-CimInstance Win32_Process -Filter "Name = 'powershell.exe'" | Where-Object { $_.CommandLine -like "*keep-dev-mail*" -and $_.CommandLine -like "*$PSScriptRoot*" }) }
function Read-StateFile { $p = Join-Path $state 'emu-dev-mail.json'; if (Test-Path -LiteralPath $p) { Get-Content -Raw -LiteralPath $p | ConvertFrom-Json } }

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

# ---- dev-mail run directly when its binaries are current (#2020)
# A fake workspace: sources under core/, and target/debug/{xtask,dev-mail}.exe (their content is never run:
# EMU_XTASK_RUN is the fake launcher, which listens on the port like the server).
$coreFake = Join-Path $dir 'core'
$tgtFake = Join-Path $dir 'target-fake'
New-Item -ItemType Directory -Force (Join-Path $coreFake 'crates\a\src'), (Join-Path $tgtFake 'debug') | Out-Null
$srcFile = Join-Path $coreFake 'crates\a\src\lib.rs'
$lockFile = Join-Path $coreFake 'Cargo.lock'
Set-Content -LiteralPath $srcFile -Value 'fn a() {}'
Set-Content -LiteralPath $lockFile -Value 'lock'
$xtaskBin = Join-Path $tgtFake 'debug\xtask.exe'
$devBin = Join-Path $tgtFake 'debug\dev-mail.exe'
# xtask bakes its manifest folder (core\xtask) into the binary; the direct run checks for it.
function Set-XtaskContent([string] $Root) { Set-Content -LiteralPath $xtaskBin -Value "x $(Join-Path $Root 'xtask') x" }
Set-XtaskContent $coreFake
Set-Content -LiteralPath $devBin -Value 'd'
# The fake launcher (named xtask so the record finds it): logs, listens, runs until the keeper is gone.
Set-Content -LiteralPath (Join-Path $dir 'xtask.ps1') -Encoding utf8 -Value @'
[IO.File]::AppendAllText($env:FAKE_HEAVY_LOG, ("xtask " + ($args -join ' ') + "`
`
"))
if ($env:FAKE_XTASK_FAIL -eq '1') { 'error: cannot run'; exit 101 }
if ($env:FAKE_XTASK_COMPILE -eq '1') { Start-Process -FilePath $env:FAKE_RUSTC -ArgumentList '/c', 'ping -n 60 127.0.0.1 > nul' -WindowStyle Hidden; Start-Sleep -Seconds 60; exit 0 }
$keeper = (Get-CimInstance Win32_Process -Filter "ProcessId = $((Get-CimInstance Win32_Process -Filter "ProcessId = $PID").ParentProcessId)").ParentProcessId
$l = New-Object Net.Sockets.TcpListener([Net.IPAddress]::Loopback, [int]$env:EMU_PORT)
$l.Start()
while (Get-Process -Id $keeper -ErrorAction SilentlyContinue) { Start-Sleep -Milliseconds 200 }
$l.Stop()
'@
Set-Content -LiteralPath (Join-Path $dir 'xtask.cmd') -Encoding ascii -Value @"
@echo off
powershell -NoProfile -NonInteractive -ExecutionPolicy Bypass -File "%~dp0xtask.ps1" %*
exit /b %ERRORLEVEL%
"@
function Set-Direct {
    Set-TestEnv
    $env:EMU_CORE_DIR = $coreFake
    $env:EMU_TARGET_DIR = $tgtFake
    $env:EMU_XTASK_RUN = Join-Path $dir 'xtask.cmd'
    Remove-Item Env:\FAKE_XTASK_FAIL, Env:\FAKE_XTASK_COMPILE -ErrorAction SilentlyContinue
}
function Set-Fresh {
    $old = (Get-Date).AddMinutes(-10)
    foreach ($f in $srcFile, $lockFile) { (Get-Item $f).LastWriteTimeUtc = $old.ToUniversalTime() }
    foreach ($f in $xtaskBin, $devBin) { (Get-Item $f).LastWriteTimeUtc = [DateTime]::UtcNow.AddMinutes(-5) }
}
function Get-HeavyCalls { return @((Get-Content -LiteralPath $heavyLog) | Where-Object { $_ -like 'heavy *' }) }

# Fresh: the binary runs, heavy is never called.
Set-Direct; Set-Fresh
[IO.File]::WriteAllText($heavyLog, '')
$r = Run @('dev-mail', 'start', '-NewMailEvery', '7')
CheckRun $r ($r.Code -eq 0 -and $r.Out -match 'dev-mail is up') 'current binaries: dev-mail start comes up'
$calls = @(Get-Content -LiteralPath $heavyLog | Where-Object { $_ })
Check ((Get-HeavyCalls).Count -eq 0 -and $calls.Count -eq 1 -and $calls[0] -like 'xtask dev-mail --new-mail-every 7*') "current binaries: xtask runs directly with no heavy.ps1 call (got $($calls -join ' | '))"
$st = Read-StateFile
Check ($st.mode -eq 'direct' -and $st.runPid) "the record names the direct run (got $($st | ConvertTo-Json -Compress))"
$r = Run @('dev-mail', 'status')
CheckRun $r ($r.Code -eq 0 -and $r.Out -match 'direct run' -and $r.Out -match 'listening') 'status works for a direct run (exit 0)'
$runPid = [int]$st.runPid
$r = Run @('dev-mail', 'stop')
CheckRun $r ($r.Code -eq 0 -and $r.Out -match 'dev-mail stopped') 'stop works for a direct run'
Check (-not (Test-TestPort) -and -not (Get-Process -Id $runPid -ErrorAction SilentlyContinue)) 'and the direct run is gone, the port closed'

# Stale or missing: heavy, with the priority flag.
foreach ($case in @(
        @{ Name = 'a source newer than the binary'; Setup = { Set-Fresh; (Get-Item $srcFile).LastWriteTimeUtc = [DateTime]::UtcNow } },
        @{ Name = 'Cargo.lock newer than the binary'; Setup = { Set-Fresh; (Get-Item $lockFile).LastWriteTimeUtc = [DateTime]::UtcNow } },
        @{ Name = 'dev-mail.exe older than a source'; Setup = { Set-Fresh; (Get-Item $devBin).LastWriteTimeUtc = [DateTime]::UtcNow.AddMinutes(-20) } },
        @{ Name = 'xtask.exe missing'; Setup = { Set-Fresh; Rename-Item $xtaskBin 'xtask.gone' } },
        @{ Name = 'xtask.exe built from another checkout'; Setup = { Set-XtaskContent (Join-Path $dir 'other-checkout'); Set-Fresh } })) {
    Set-Direct
    & $case.Setup
    [IO.File]::WriteAllText($heavyLog, '')
    $r = Run @('dev-mail', 'start')
    $hc = @(Get-HeavyCalls)
    CheckRun $r ($r.Code -eq 0 -and $hc.Count -eq 1 -and $hc[0] -like 'heavy -Priority cargo xtask dev-mail*' -and @(Get-Content -LiteralPath $heavyLog | Where-Object { $_ -like 'xtask *' }).Count -eq 0) "$($case.Name): the build goes through heavy.ps1 -Priority, no direct run"
    $r = Run @('dev-mail', 'stop')
    CheckRun $r ($r.Code -eq 0) "$($case.Name): stop works for the heavy run"
    if (Test-Path (Join-Path $tgtFake 'debug\xtask.gone')) { Rename-Item (Join-Path $tgtFake 'debug\xtask.gone') 'xtask.exe' }
    Set-XtaskContent $coreFake
}

# A direct run that starts compiling (cargo saw a change the time check can't): stopped at once, built in the slot.
Set-Direct; Set-Fresh
# cargo run --quiet prints nothing: the fake starts a child named rustc.exe (a copy of cmd.exe) and stays silent.
$fakeRustc = Join-Path $dir 'rustc.exe'
Copy-Item -LiteralPath "$env:SystemRoot\System32\cmd.exe" -Destination $fakeRustc -Force
$env:FAKE_RUSTC = $fakeRustc
$env:FAKE_XTASK_COMPILE = '1'
[IO.File]::WriteAllText($heavyLog, '')
$sw = [Diagnostics.Stopwatch]::StartNew()
$r = Run @('dev-mail', 'start')
CheckRun $r ($r.Code -eq 0 -and (Get-HeavyCalls).Count -eq 1 -and $sw.Elapsed.TotalSeconds -lt 50) 'a direct run whose job gets a compiler process is stopped and built through heavy.ps1'
Check ((Get-Content -LiteralPath (Join-Path $state 'emu-dev-mail.log') -Raw -ErrorAction SilentlyContinue) -match 'cargo started a compiler or build script') 'and the keeper log says why'
$r = Run @('dev-mail', 'stop')
Remove-Item Env:\FAKE_XTASK_COMPILE, Env:\FAKE_RUSTC -ErrorAction SilentlyContinue

# A keeper killed from outside takes its direct run with it (job object), so the server never outlives it.
Set-Direct; Set-Fresh
[IO.File]::WriteAllText($heavyLog, '')
$r = Run @('dev-mail', 'start')
$st = Read-StateFile
Check ($r.Code -eq 0 -and $st.mode -eq 'direct' -and (Test-TestPort)) 'direct run is up before the keeper is killed'
$kp = [int]$st.pid
Stop-Process -Id $kp -Force -ErrorAction SilentlyContinue
$until = (Get-Date).AddSeconds(15)
while ((Test-TestPort) -and (Get-Date) -lt $until) { Start-Sleep -Milliseconds 300 }
Check (-not (Test-TestPort) -and -not (Get-Process -Id ([int]$st.runPid) -ErrorAction SilentlyContinue)) 'a killed keeper takes the direct run and its server with it'
$r = Run @('dev-mail', 'stop')

# A binary being rewritten at that moment (open for writing): not run, built through heavy.
Set-Direct; Set-Fresh
[IO.File]::WriteAllText($heavyLog, '')
$writer = [IO.File]::Open($xtaskBin, 'Open', 'Write', 'Read')
try {
    $r = Run @('dev-mail', 'start')
    CheckRun $r ($r.Code -eq 0 -and (Get-HeavyCalls).Count -eq 1 -and @(Get-Content -LiteralPath $heavyLog | Where-Object { $_ -like 'xtask *' }).Count -eq 0) 'a binary open for writing is never run: the build goes through heavy.ps1'
} finally { $writer.Dispose() }
$r = Run @('dev-mail', 'stop')

# A direct run that fails at once (a half-written exe): falls back to heavy.
Set-Direct; Set-Fresh
$env:FAKE_XTASK_FAIL = '1'
[IO.File]::WriteAllText($heavyLog, '')
$r = Run @('dev-mail', 'start')
CheckRun $r ($r.Code -eq 0 -and (Get-HeavyCalls).Count -eq 1) 'a direct run that fails at once falls back to heavy.ps1'
$r = Run @('dev-mail', 'stop')
Set-TestEnv
[IO.File]::WriteAllText($heavyLog, '')

# 10. start twice: one keeper
$r = Run @('dev-mail', 'start', '-NewMailEvery', '30')
CheckRun $r ($r.Code -eq 0 -and $r.Out -match 'IMAP 1993/1143, SMTP 1465/1587, JMAP 1443') 'dev-mail start waits for the port and prints the ports'
$st = Read-StateFile
Check ($st -and $st.pid -and $st.start -and -not $st.token -and -not $st.tokenHash) "the keeper recorded its pid and start time and cleared the token (got $($st | ConvertTo-Json -Compress))"
$hl = @((Get-Content -LiteralPath $heavyLog) | Where-Object { $_ -like 'heavy -Priority cargo*' })
Check ($hl.Count -eq 1 -and $hl[0] -like 'heavy -Priority cargo xtask dev-mail --new-mail-every 30 in *') "the keeper runs heavy.ps1 -Priority cargo xtask dev-mail --new-mail-every 30 (got $($hl -join ' | '))"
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
    $p = Start-Process -FilePath powershell -ArgumentList @('-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', "`"$script`"", 'dev-mail', 'start') -WindowStyle Hidden -PassThru -RedirectStandardOutput (Join-Path $dir "race-$n.txt")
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
$starter = Start-Process -FilePath powershell -ArgumentList @('-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', "`"$script`"", 'dev-mail', 'start') -WindowStyle Hidden -PassThru -RedirectStandardOutput (Join-Path $dir 'start-during-stop.txt')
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
$r = Run @('dev-mail', 'start')
$orphanFile = Join-Path $dir 'orphan.pid'
$r = Run @('dev-mail', 'stop')
CheckRun $r ($r.Code -eq 1 -and $r.Out -match 'still listens' -and (Read-StateFile).heavyPid) 'a stop that leaves the port open exits 1 and keeps the record'
Remove-Item Env:\FAKE_HEAVY_ORPHAN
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
for ($i = 0; $i -lt 40 -and (Test-Path -LiteralPath $serverPidFile) -and (Get-Process -Id ([int](Get-Content $serverPidFile)) -ErrorAction SilentlyContinue); $i++) { Start-Sleep -Milliseconds 250 }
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

# ---- restore and shutdown (#2011)
# ssh: logs every call. `qa-host status|start|stop` read and write the VM's state in vm.txt
# (FAKE_VM_NOSTART=1: start does nothing). A `-N` call is the tunnel: it listens on the -L spec's local port
# until it is killed (FAKE_TUNNEL_FAIL=1: it exits at once, as ssh does when the VM isn't up).
$vmFile = Join-Path $dir 'vm.txt'
Set-Content -LiteralPath (Join-Path $dir 'ssh.ps1') -Encoding utf8 -Value ($fakeLogHelper + @'
$vm = Join-Path $env:FAKE_DIR 'vm.txt'
if ($args -contains '-N') {
    $spec = $args[[array]::IndexOf($args, '-L') + 1]
    [IO.File]::AppendAllText((Join-Path $env:FAKE_DIR 'tunnel-log.txt'), "ssh tunnel -L $spec $($args[-1])`r`n")
    if ($env:FAKE_TUNNEL_FAIL -eq '1') { exit 255 }
    $l = New-Object Net.Sockets.TcpListener([Net.IPAddress]::Loopback, [int]($spec -split ':')[0])
    $l.Start()
    while ($true) { Start-Sleep 1 }
}
Write-FakeLog ("ssh " + ($args -join ' '))
$verb = $args[-1]
if ($args[-2] -ne 'qa-host') { 'unknown host'; exit 255 }
$now = if (Test-Path -LiteralPath $vm) { (Get-Content -Raw -LiteralPath $vm).Trim() } else { 'stopped' }
switch ($verb) {
    'status' {
        # FAKE_STATUS_FAILS=n: the first n status calls fail, as an ssh timeout does.
        $cnt = Join-Path $env:FAKE_DIR 'status-count.txt'
        $done = if (Test-Path -LiteralPath $cnt) { [int](Get-Content -Raw -LiteralPath $cnt) } else { 0 }
        if ($done -lt [int]$env:FAKE_STATUS_FAILS) { Set-Content -LiteralPath $cnt -Value ($done + 1); exit 255 }
        "status: $now"
    }
    'start' { if ($env:FAKE_VM_NOSTART -ne '1') { Set-Content -LiteralPath $vm -Value 'running' } }
    'stop' { Set-Content -LiteralPath $vm -Value 'stopped' }
    default { exit 1 }
}
exit 0
'@)
Set-Content -LiteralPath (Join-Path $dir 'ssh.cmd') -Encoding ascii -Value @"
@echo off
powershell -NoProfile -NonInteractive -ExecutionPolicy Bypass -File "%~dp0ssh.ps1" %*
exit /b %ERRORLEVEL%
"@
$sshConf = Join-Path $dir 'qa-ssh.conf'
Set-Content -LiteralPath $sshConf -Value "Host qa-host`nHost qa-vm"
$probe = New-Object Net.Sockets.TcpListener([Net.IPAddress]::Loopback, 0)
$probe.Start()
$tunnelPort = $probe.LocalEndpoint.Port
$probe.Stop()
$cfgVm = Join-Path $dir 'vm.json'
Set-Content -LiteralPath $cfgVm -Value ('{"emulators":[{"name":"vm1","port":' + $tunnelPort + '}]}')
$cfgLocal = Join-Path $dir 'local.json'
Set-Content -LiteralPath $cfgLocal -Value '{"emulators":[{"name":"avd","port":5554,"local":true}]}'
$tunnelFile = Join-Path $state 'emu-tunnel.json'
function Set-RestoreEnv {
    Set-TestEnv
    $env:EMU_SSH = Join-Path $dir 'ssh.cmd'
    $env:EMU_SSH_CONFIG = $sshConf
    $env:EMU_CONFIG = $cfgVm
    $env:EMU_FREE_MB = '4096'
    $env:EMU_WAIT_SECONDS = '20'
    $env:DEV_SYNC_SEAT = 'mailbot.qa'
    Remove-Item -Force -LiteralPath (Join-Path $dir 'status-count.txt') -ErrorAction SilentlyContinue
    foreach ($n in 'FAKE_VM_NOSTART', 'FAKE_TUNNEL_FAIL', 'FAKE_STATUS_FAILS') { Remove-Item "Env:\$n" -ErrorAction SilentlyContinue }
}
function Get-TunnelRecord { if (Test-Path -LiteralPath $tunnelFile) { return (Get-Content -Raw -LiteralPath $tunnelFile | ConvertFrom-Json) } }
function Stop-TestTunnel {
    $t = Get-TunnelRecord
    if ($t) { & taskkill.exe /T /F /PID ([int]$t.pid) 2>&1 | Out-Null }
    for ($i = 0; $i -lt 40 -and (Test-PortAt $tunnelPort); $i++) { Start-Sleep -Milliseconds 250 }
}
function Test-PortAt([int] $P) {
    $c = New-Object Net.Sockets.TcpClient
    try { $c.Connect('127.0.0.1', $P); return $true } catch { return $false } finally { $c.Close() }
}
function Get-SshCalls($Run) { return @(Get-LogLines $Run | Where-Object { $_ -like 'ssh *' } | ForEach-Object { ($_ -split ' ')[-1] }) }
$tunnelLog = Join-Path $dir 'tunnel-log.txt'
function Get-TunnelStarts { if (Test-Path -LiteralPath $tunnelLog) { return @(Get-Content -LiteralPath $tunnelLog | Where-Object { $_ }) } else { return @() } }

Set-RestoreEnv
Set-Content -LiteralPath $vmFile -Value 'stopped'
# Everything down: the VM is started, the tunnel opened, the device checked; nothing else.
$r = Run @('restore', '-NoDevMail')
CheckRun $r ($r.Code -eq 0 -and $r.Out -match 'vm: started' -and $r.Out -match "tunnel: open on 127\.0\.0\.1:$tunnelPort" -and $r.Out -match 'restored') 'restore with all down: exit 0, VM started, tunnel open'
CheckRun $r ((Get-SshCalls $r)[0..1] -join ',' -ceq 'status,start') "restore asks the VM's status, then starts it (got $((Get-SshCalls $r) -join ','))"
CheckRun $r ($r.Log -match '(?m)^ssh -F \S+ -o BatchMode=yes -o ConnectTimeout=15 qa-host status') 'ssh runs with -F <config>, never naming a key'
Check (Test-PortAt $tunnelPort) 'the tunnel listens afterwards'
Check ((Get-TunnelStarts) -ccontains "ssh tunnel -L ${tunnelPort}:127.0.0.1:5555 qa-vm") 'the tunnel forwards the entry port to adb in the VM'
$adb = @(Get-LogLines $r | Where-Object { $_ -like 'adb *' })
CheckRun $r ($adb -ccontains "adb -s 127.0.0.1:$tunnelPort shell getprop ro.kernel.qemu") 'restore runs the qemu check'
CheckRun $r (-not ($r.Log -match 'heavy') -and -not (Test-TestPort)) '-NoDevMail starts no dev-mail'
$first = Get-TunnelRecord

# Run twice: nothing new.
$r = Run @('restore', '-NoDevMail')
CheckRun $r ($r.Code -eq 0 -and $r.Out -match 'vm: already running' -and $r.Out -match 'tunnel: already open') 'a second restore: exit 0, VM and tunnel already up'
CheckRun $r (-not ((Get-SshCalls $r) -contains 'start') -and (Get-TunnelRecord).pid -eq $first.pid -and (Get-TunnelStarts).Count -eq 1) 'a second restore starts no VM and no tunnel'

# The tunnel killed (a memory kill), the VM up: only the tunnel comes back.
Stop-TestTunnel
$r = Run @('restore', '-NoDevMail')
CheckRun $r ($r.Code -eq 0 -and $r.Out -match 'vm: already running' -and $r.Out -match 'tunnel: open on' -and -not ((Get-SshCalls $r) -contains 'start')) 'tunnel killed, VM up: restore reopens only the tunnel'
Check ((Test-PortAt $tunnelPort) -and (Get-TunnelRecord).pid -ne $first.pid) 'a new tunnel listens'

# The VM stopped, the tunnel still ours and open: the VM starts, and the old tunnel (which ended at the
# old VM's sshd) is replaced rather than waited on.
$keep = (Get-TunnelRecord).pid
Set-Content -LiteralPath $vmFile -Value 'stopped'
$r = Run @('restore', '-NoDevMail')
CheckRun $r ($r.Code -eq 0 -and $r.Out -match 'vm: started' -and $r.Out -match "tunnel: stopped \(pid $keep\)" -and $r.Out -match 'tunnel: open on' -and (Get-TunnelRecord).pid -ne $keep) 'VM down, tunnel up: restore starts the VM and replaces the tunnel'
Check (-not (Get-Process -Id $keep -ErrorAction SilentlyContinue) -and (Test-PortAt $tunnelPort)) 'the old tunnel is gone, the new one listens'

# A status that says 'not running' is read as stopped, never as running.
Set-Content -LiteralPath $vmFile -Value 'not running'
$r = Run @('restore', '-NoDevMail')
CheckRun $r ($r.Code -eq 0 -and $r.Out -match 'vm: started' -and (Get-SshCalls $r) -contains 'start') "a VM whose status says 'not running' is started"

# Under the 2 GB floor: nothing restarted, exit 3, the reason for qa.
Stop-TestTunnel
Set-Content -LiteralPath $vmFile -Value 'stopped'
$env:EMU_FREE_MB = '1500'
$r = Run @('restore')
CheckRun $r ($r.Code -eq 3 -and $r.Out -match '1500 MB' -and $r.Out -match 'post the reason in qa' -and (Get-SshCalls $r).Count -eq 0 -and -not (Test-PortAt $tunnelPort)) 'under 2 GB: exit 3, no ssh, no tunnel'
$env:EMU_FREE_MB = '4096'

# A second restore while one runs: exit 2 at once, nothing done.
$sha = [Security.Cryptography.SHA256]::Create()
$hash = -join ($sha.ComputeHash([Text.Encoding]::UTF8.GetBytes($tunnelFile.ToLowerInvariant())) | Select-Object -First 8 | ForEach-Object { $_.ToString('x2') })
$held = New-Object Threading.Mutex($true, "Global\mailcrane-emu-restore-$hash")
try {
    $r = Run @('restore', '-NoDevMail')
    CheckRun $r ($r.Code -eq 2 -and $r.Out -match 'another restore or shutdown is running' -and (Get-SshCalls $r).Count -eq 0) 'a restore during another: exit 2, nothing done'
    $r = Run @('shutdown')
    CheckRun $r ($r.Code -eq 2 -and (Get-SshCalls $r).Count -eq 0) 'a shutdown during a restore: exit 2, nothing done'
} finally { $held.ReleaseMutex(); $held.Dispose() }

# The VM never comes up: exit 1, no tunnel.
$env:FAKE_VM_NOSTART = '1'
$env:EMU_WAIT_SECONDS = '2'
$r = Run @('restore', '-NoDevMail')
CheckRun $r ($r.Code -eq 1 -and $r.Out -match "didn't report running" -and -not (Test-PortAt $tunnelPort)) 'a VM that never runs: exit 1, no tunnel'
Set-RestoreEnv

# The tunnel can't open: exit 1.
$env:FAKE_TUNNEL_FAIL = '1'
$env:EMU_WAIT_SECONDS = '2'
$r = Run @('restore', '-NoDevMail')
CheckRun $r ($r.Code -eq 1 -and $r.Out -match "tunnel to the VM \(qa-vm\) didn't open") 'a tunnel that never opens: exit 1'
Set-RestoreEnv

# The port held by something this script didn't start: exit 1, and it isn't touched.
Remove-Item -Force -LiteralPath $tunnelFile -ErrorAction SilentlyContinue
$l = New-Object Net.Sockets.TcpListener([Net.IPAddress]::Loopback, $tunnelPort)
$l.Start()
try {
    $r = Run @('restore', '-NoDevMail')
    CheckRun $r ($r.Code -eq 1 -and $r.Out -match "port $tunnelPort listens, but not through a tunnel this script opened") 'a foreign listener on the tunnel port: exit 1'
    Check (Test-PortAt $tunnelPort) 'the foreign listener is left alone'
} finally { $l.Stop() }

# Not an emulator behind the tunnel: exit 1 before dev-mail.
$env:FAKE_KERNEL = '0'
$r = Run @('restore')
CheckRun $r ($r.Code -eq 1 -and $r.Out -match 'is not an emulator' -and -not (Test-TestPort)) 'restore to a device that is not an emulator: exit 1, no dev-mail'
Check (-not (Test-PortAt $tunnelPort) -and -not (Test-Path -LiteralPath $tunnelFile)) 'a restore that fails after opening the tunnel closes it again'
Set-RestoreEnv

# A local entry, or no ssh config: refused before any ssh.
$env:EMU_CONFIG = $cfgLocal
$r = Run @('restore')
CheckRun $r ($r.Code -eq 1 -and $r.Out -match 'local emulator' -and -not $r.Log) 'restore refuses a local emulator'
Set-RestoreEnv
$env:EMU_SSH_CONFIG = Join-Path $dir 'missing.conf'
$r = Run @('restore')
CheckRun $r ($r.Code -eq 1 -and $r.Out -match 'no ssh config' -and -not $r.Log) 'restore refuses without the ssh config'
Set-RestoreEnv

# With dev-mail: all three come back; again: all already up.
[IO.File]::WriteAllText($heavyLog, '')
$r = Run @('restore')
CheckRun $r ($r.Code -eq 0 -and $r.Out -match 'dev-mail is up' -and $r.Out -match 'dev-mail up' -and (Test-TestPort)) 'restore brings dev-mail back too'
$r = Run @('restore', '-NewMailEvery', '5')
CheckRun $r ($r.Code -eq 0 -and $r.Out -match 'dev-mail is already running' -and $r.Out -match 'tunnel: already open') 'a second restore leaves dev-mail running'
CheckRun $r ($r.Out -match '-NewMailEvery 5 was not applied') 'restore says a running dev-mail keeps its interval'

# shutdown: dev-mail stopped, disconnect, tunnel closed, VM stopped; again: still exit 0.
$r = Run @('shutdown')
CheckRun $r ($r.Code -eq 0 -and $r.Out -match 'shut down' -and $r.Out -match 'dev-mail stopped' -and (Get-SshCalls $r) -contains 'stop' -and (Get-LogLines $r) -ccontains "adb disconnect 127.0.0.1:$tunnelPort") 'shutdown: exit 0, dev-mail stopped, adb disconnected, VM stopped'
for ($i = 0; $i -lt 20 -and ((Test-PortAt $tunnelPort) -or (Test-TestPort)); $i++) { Start-Sleep -Milliseconds 250 }
Check (-not (Test-PortAt $tunnelPort) -and -not (Test-Path -LiteralPath $tunnelFile) -and (Get-Content -Raw $vmFile).Trim() -eq 'stopped') 'after shutdown: tunnel closed, no record, VM stopped'
Check (-not (Test-TestPort) -and @(Get-Keepers).Count -eq 0) 'after shutdown: no dev-mail keeper or server left'
$r = Run @('shutdown')
CheckRun $r ($r.Code -eq 0 -and -not ((Get-SshCalls $r) -contains 'stop')) 'a second shutdown: exit 0, no stop sent'

# A tunnel opened by hand (no record): shutdown stops the VM but says the port still listens, exit 1.
Set-Content -LiteralPath $vmFile -Value 'running'
$l = New-Object Net.Sockets.TcpListener([Net.IPAddress]::Loopback, $tunnelPort)
$l.Start()
try {
    $r = Run @('shutdown')
    CheckRun $r ($r.Code -eq 1 -and $r.Out -match "port $tunnelPort still listens" -and -not ($r.Out -match 'shut down:') -and (Get-Content -Raw $vmFile).Trim() -eq 'stopped') 'shutdown with a hand-opened tunnel: VM stopped, exit 1, port reported'
    Check (Test-PortAt $tunnelPort) 'the hand-opened listener is left alone'
} finally { $l.Stop() }

# Only the QA seat: a dev seat's restore and shutdown, and either with -Emulator, do nothing.
Set-RestoreEnv
foreach ($seat in 'mailbot.dev1', 'dev3', '') {
    if ($seat) { $env:DEV_SYNC_SEAT = $seat } else { Remove-Item Env:\DEV_SYNC_SEAT -ErrorAction SilentlyContinue }
    foreach ($v in 'restore', 'shutdown') {
        $r = Run @($v)
        CheckRun $r ($r.Code -eq 1 -and $r.Out -match 'QA seat only' -and -not $r.Log -and -not (Test-PortAt $tunnelPort)) "$v as seat '$seat': refused, nothing run"
    }
}
Set-RestoreEnv
foreach ($v in 'restore', 'shutdown') {
    $r = Run @($v, '-Emulator', 'vm1')
    CheckRun $r ($r.Code -eq 1 -and $r.Out -match 'no -Emulator' -and -not $r.Log) "$v with -Emulator: refused, nothing run"
}

# One failed `status` (an ssh timeout) is not a stopped VM: retried, and a running VM and its tunnel are left alone.
Set-RestoreEnv
Set-Content -LiteralPath $vmFile -Value 'running'
$r = Run @('restore', '-NoDevMail')
CheckRun $r ($r.Code -eq 0 -and $r.Out -match 'tunnel: open on') 'status test: a first restore brings the tunnel up'
$first = Get-TunnelRecord
$starts = (Get-TunnelStarts).Count
$env:FAKE_STATUS_FAILS = '1'
Remove-Item -Force -LiteralPath (Join-Path $dir 'status-count.txt') -ErrorAction SilentlyContinue
$r = Run @('restore', '-NoDevMail')
CheckRun $r ($r.Code -eq 0 -and $r.Out -match 'vm: already running' -and -not ((Get-SshCalls $r) -contains 'start')) 'a failed first status is retried: no start sent'
Check ((Get-TunnelRecord).pid -eq $first.pid -and (Get-TunnelStarts).Count -eq $starts -and (Test-PortAt $tunnelPort)) 'a failed first status leaves the working tunnel alone'
# Every status fails: nothing is touched, exit 1.
$env:FAKE_STATUS_FAILS = '99'
Remove-Item -Force -LiteralPath (Join-Path $dir 'status-count.txt') -ErrorAction SilentlyContinue
$r = Run @('restore', '-NoDevMail')
CheckRun $r ($r.Code -eq 1 -and $r.Out -match "can't read the VM's state" -and -not ((Get-SshCalls $r) -contains 'start') -and (Get-TunnelRecord).pid -eq $first.pid -and (Test-PortAt $tunnelPort)) 'a status that never answers: exit 1, no start, tunnel untouched'
Set-RestoreEnv

# shutdown leaves a dev seat's dev-mail running; the tunnel and VM still go.
$r = Run @('restore', '-NoDevMail')
$env:DEV_SYNC_SEAT = 'mailbot.dev1'
$r = Run @('dev-mail', 'start')
CheckRun $r ($r.Code -eq 0 -and (Test-TestPort)) 'dev seat test: a dev seat starts dev-mail'
$env:DEV_SYNC_SEAT = 'mailbot.qa'
$r = Run @('shutdown')
CheckRun $r ($r.Code -eq 0 -and $r.Out -match 'started by mailbot\.dev1, not QA: left running' -and (Get-SshCalls $r) -contains 'stop') "shutdown leaves another seat's dev-mail running"
Check ((Test-TestPort) -and @(Get-Keepers).Count -ge 1 -and -not (Test-PortAt $tunnelPort) -and (Get-Content -Raw $vmFile).Trim() -eq 'stopped') "the dev seat's dev-mail is still up; tunnel closed, VM stopped"
$r = Run @('dev-mail', 'stop')
CheckRun $r ($r.Code -eq 0) 'the dev seat stops its own dev-mail'
for ($i = 0; $i -lt 20 -and (Test-TestPort); $i++) { Start-Sleep -Milliseconds 250 }
Set-TestEnv
foreach ($n in 'EMU_SSH', 'EMU_SSH_CONFIG', 'EMU_FREE_MB', 'DEV_SYNC_SEAT', 'FAKE_STATUS_FAILS') { Remove-Item "Env:\$n" -ErrorAction SilentlyContinue }

# Clean up anything left running.
Stop-TestTunnel
foreach ($k in Get-Keepers) { Stop-Process -Id $k.ProcessId -Force -ErrorAction SilentlyContinue }
$orphanFile = Join-Path $dir 'orphan.pid'
if (Test-Path -LiteralPath $orphanFile) { Stop-Process -Id ([int](Get-Content $orphanFile)) -Force -ErrorAction SilentlyContinue }
if (Test-Path -LiteralPath $serverPidFile) { Stop-Process -Id ([int](Get-Content $serverPidFile)) -Force -ErrorAction SilentlyContinue }
Start-Sleep -Milliseconds 300
Remove-Item -Recurse -Force $dir -ErrorAction SilentlyContinue
if ($failed -gt 0) { Write-Host "$failed check(s) failed"; exit 1 }
Write-Host 'all checks passed'
exit 0
