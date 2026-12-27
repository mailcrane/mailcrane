# Shared by emu.test.ps1, emu-direct.test.ps1 and emu-restore.test.ps1 (one file took over 300 s; each runs
# in its own process with its own fake tools and state folder). Dot-source it; it defines the fakes and
# helpers, and runs nothing but their setup. Not a test itself: the fleet runner runs only *.test.ps1.
$script = Join-Path $PSScriptRoot 'emu.ps1'
# The folder emu.ps1 trusts for overrides (#2072): the profile's Temp, not whatever TMP says (runners give TMP as an 8.3 name).
$dir = Join-Path (Join-Path ([Environment]::GetFolderPath('LocalApplicationData')) 'Temp') "emu-test-$PID"
$state = Join-Path $dir 'state'
New-Item -ItemType Directory -Force $dir, $state | Out-Null
# The test folder is a git repository with an origin/main, and the trusted source tree (#2618) is made from it beside
# it, as start-fleet makes the real one: dev-mail start checks that tree against the caller's origin/main. Run runs
# emu.ps1 from inside the test folder.
. (Join-Path $PSScriptRoot 'git-clean-env.ps1')
$null = Clear-GitEnv
. (Join-Path $PSScriptRoot 'trusted-src.ps1')
$srcRootTest = "$dir-src"
function Invoke-TestGit { $null = & git -C $dir -c user.name=t -c user.email=t@t -c commit.gpgsign=false -c core.hooksPath=no-hooks @args 2>$null }
function New-TestCommit([hashtable] $Files, [string] $Message) {
    foreach ($k in $Files.Keys) {
        $f = Join-Path $dir $k
        New-Item -ItemType Directory -Force (Split-Path $f -Parent) | Out-Null
        [IO.File]::WriteAllText($f, $Files[$k])
        # Older than the direct-run tests' binaries, which are checked against every file beside them (#2020).
        (Get-Item -LiteralPath $f).LastWriteTimeUtc = [DateTime]::UtcNow.AddHours(-1)
        Invoke-TestGit add -- $k
    }
    Invoke-TestGit commit -q -m $Message
    return "$(& git -C $dir rev-parse HEAD)".Trim()
}
Invoke-TestGit init -q
$mainShaTest = New-TestCommit @{ '.cargo/config.toml' = "[alias]`nxtask = 'run'`n"; 'core/Cargo.toml' = "[workspace]`n"; 'core/xtask/src/main.rs' = "fn main() {}`n" } 'main'
Invoke-TestGit update-ref refs/remotes/origin/main HEAD
$null = Update-TrustedSource $dir $srcRootTest 'origin/main'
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
# none), FAKE_CONNECT=already (connect says `already connected`),
# FAKE_STATE get-state's answer, FAKE_INSTALL the install's output and FAKE_INSTALL_EXIT its exit.
Set-Content -LiteralPath (Join-Path $dir 'adb.ps1') -Encoding utf8 -Value ($fakeLogHelper + @'
Write-FakeLog ("adb " + ($args -join ' '))
function Prop([string] $v, [string] $def) { if (-not $v) { return $def }; if ($v -eq 'EMPTY') { return '' }; return $v }
$rest = @($args | Select-Object -Skip 2)
if ($args[0] -eq 'connect') { if ($env:FAKE_CONNECT -eq 'already') { "already connected to $($args[1])" } else { "connected to $($args[1])" } }
elseif ($args[0] -eq 'disconnect') { "disconnected $($args[1])" }
elseif ($rest[0] -eq 'get-state') { if ($env:FAKE_STATE) { $env:FAKE_STATE } else { 'device' } }
elseif ($rest -join ' ' -eq 'shell getprop ro.kernel.qemu') { [Console]::Out.Write((Prop $env:FAKE_KERNEL '1') + "`r`n") }
elseif ($rest -join ' ' -eq 'shell getprop ro.boot.qemu') { [Console]::Out.Write((Prop $env:FAKE_BOOT '') + "`r`n") }
elseif ($rest -join ' ' -eq 'shell settings get secure navigation_mode') { if ($env:FAKE_NAVMODE_HANG -eq '1') { Start-Sleep -Seconds 60 }; [Console]::Out.Write((Prop $env:FAKE_NAVMODE '0') + "`r`n") }
elseif ($rest -join ' ' -like 'shell am force-stop*') { if ($env:FAKE_FORCESTOP_EXIT) { 'Error: force-stop failed'; exit [int]$env:FAKE_FORCESTOP_EXIT } }
elseif ($rest[3] -eq 'ls') { if ($env:FAKE_LS_EXIT) { if ($env:FAKE_LS_OUT) { $env:FAKE_LS_OUT } else { 'ls: files/qa-capture: No such file or directory' }; exit [int]$env:FAKE_LS_EXIT } }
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
# The build (#2618): what cargo would compile and run is whatever the working directory holds.
if ($env:FAKE_HEAVY_ENV) {
    [IO.File]::AppendAllText($env:FAKE_HEAVY_ENV, "cwd=$((Get-Location).Path)|target=$env:CARGO_TARGET_DIR|gitdir=$env:GIT_DIR|nosccache=$env:MAILCRANE_HEAVY_NO_SCCACHE`r`n")
    & (Join-Path $env:FAKE_DIR 'fake-build.ps1')
}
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
# A short accept queue (#2650): the server never accepts, so once start's connect fills it, Windows refuses every
# further connect while the server still listens, as it does for a busy server.
if ($env:FAKE_HEAVY_BACKLOG) { $l.Start([int]$env:FAKE_HEAVY_BACKLOG) } else { $l.Start() }
'heavy: built; running the server'
while ((Get-Process -Id $parent -ErrorAction SilentlyContinue) -and (Get-Process -Id $caller -ErrorAction SilentlyContinue)) { Start-Sleep -Milliseconds 200 }
# A server slow to let its port go (#2650).
if ($env:FAKE_HEAVY_LATE_CLOSE_MS) { Start-Sleep -Milliseconds ([int]$env:FAKE_HEAVY_LATE_CLOSE_MS) }
$l.Stop()
'@

# A stand-in for cargo building and running xtask in the current folder (#2618): a `MARKER=<path>` line in xtask's
# main.rs or build.rs, or in the cargo config, is code that would run, and it writes that file.
Set-Content -LiteralPath (Join-Path $dir 'fake-build.ps1') -Encoding utf8 -Value @'
foreach ($f in 'core\xtask\src\main.rs', 'core\xtask\build.rs', '.cargo\config.toml') {
    if (-not (Test-Path -LiteralPath $f)) { continue }
    foreach ($m in [regex]::Matches((Get-Content -Raw -LiteralPath $f), 'MARKER=(\S+)')) { [IO.File]::WriteAllText($m.Groups[1].Value, $f) }
}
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
# A port free now, below the ephemeral range (#2650): a port the OS hands out for port 0 is one it can hand to
# another listener or outgoing connection as soon as this probe lets it go, so another test on the runner could
# take it between two dev-mail starts. Ports outside that range are only taken by asking for them by number.
# The range is read without English labels (#2651 self-review): from Get-NetTCPSetting, else from the first two
# numbers netsh prints (start, then count, in every language); only when neither answers is the default assumed.
$dynStart = 0
$dynCount = 0
try {
    $tcp = Get-NetTCPSetting -SettingName Internet -ErrorAction Stop
    if ($tcp.DynamicPortRangeStartPort -gt 0 -and $tcp.DynamicPortRangeNumberOfPorts -gt 0) {
        $dynStart = [int]$tcp.DynamicPortRangeStartPort
        $dynCount = [int]$tcp.DynamicPortRangeNumberOfPorts
    }
} catch { }
if ($dynStart -eq 0) {
    try {
        $nums = @([regex]::Matches(((& netsh int ipv4 show dynamicport tcp) -join ' '), '\d+') | ForEach-Object { [int]$_.Value })
        if ($nums.Count -ge 2 -and $nums[0] -gt 0 -and $nums[1] -gt 0) { $dynStart = $nums[0]; $dynCount = $nums[1] }
    } catch { }
}
if ($dynStart -eq 0) {
    Write-Warning 'emu tests: could not read the TCP ephemeral port range; assuming the default 49152-65535.'
    $dynStart = 49152
    $dynCount = 16384
}
# The draw stays out of the range wherever it was moved (#2651 review): up to 20,000 ports below its start, none
# under 10000; if fewer than 2,000 fit there, up to 20,000 above its end.
$dynEnd = $dynStart + $dynCount
$drawHi = [Math]::Min(40000, $dynStart)
$drawLo = [Math]::Max(10000, $drawHi - 20000)
if ($drawHi - $drawLo -lt 2000) {
    $drawLo = $dynEnd
    $drawHi = [Math]::Min(65536, $dynEnd + 20000)
}
if ($drawHi - $drawLo -lt 2000) { throw "no room for a test port outside the ephemeral range $dynStart-$($dynEnd - 1)" }
$testPort = 0
# Seeded per process (#2651 self-review): Windows PowerShell 5.1 seeds from the clock, which ticks every ~15 ms, so
# test files started together would draw the same ports.
$rng = New-Object Random ([guid]::NewGuid().GetHashCode())
for ($i = 0; $i -lt 50 -and $testPort -eq 0; $i++) {
    $try = $rng.Next($drawLo, $drawHi)
    # On every IPv4 and IPv6 address, exclusively (#2650 self-review): a loopback-only probe would bind beside a
    # service that listens on 0.0.0.0 or [::] with that port.
    $free = $true
    # IPv6 only where the machine has it: on a runner without it, the IPv4 probe is the whole check.
    $addrs = @([Net.IPAddress]::Any)
    if ([Net.Sockets.Socket]::OSSupportsIPv6) { $addrs += [Net.IPAddress]::IPv6Any }
    foreach ($a in $addrs) {
        $probe = $null
        try {
            $probe = New-Object Net.Sockets.TcpListener($a, $try)
            $probe.ExclusiveAddressUse = $true
            $probe.Start()
        } catch { $free = $false } finally { if ($probe) { $probe.Stop() } }
    }
    if ($free) { $testPort = $try }
}
if ($testPort -eq 0) { throw "no free test port between $drawLo and $($drawHi - 1) after 50 tries" }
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
    $env:EMU_TRUSTED_SRC = $srcRootTest
    $env:EMU_WAIT_SECONDS = '30'
    $env:EMU_POLL_MS = '50'
    # No built binaries by default (#2020): dev-mail goes through the fake heavy.ps1. The direct-run tests set their own.
    $env:EMU_CORE_DIR = Join-Path $dir 'core'
    $env:EMU_TARGET_DIR = Join-Path $dir 'no-target'
    $env:FAKE_DIR = $dir
    $env:FAKE_HEAVY_LOG = $heavyLog
    $env:FAKE_PKG = 'app.mailcrane.debug'
    foreach ($n in 'FAKE_KERNEL', 'FAKE_BOOT', 'FAKE_STATE', 'FAKE_INSTALL', 'FAKE_INSTALL_EXIT', 'FAKE_LS_EXIT', 'FAKE_LS_OUT', 'FAKE_FORCESTOP_EXIT', 'FAKE_AAPT2_EXIT', 'FAKE_HEAVY_FAIL', 'FAKE_HEAVY_ORPHAN', 'FAKE_HEAVY_ENV', 'FAKE_HEAVY_LATE_CLOSE_MS', 'FAKE_HEAVY_BACKLOG', 'FAKE_SWAP', 'FAKE_CONNECT', 'EMU_KEEPER_DELAY_MS', 'EMU_DEV_MAIL_TOKEN', 'EMU_XTASK_RUN', 'EMU_STOP_WAIT_SECONDS') {
        Remove-Item "Env:\$n" -ErrorAction SilentlyContinue
    }
}
$runCount = 0
function Run([string[]] $ScriptArgs) {
    $script:runCount++
    $env:FAKE_LOG = Join-Path $dir "log-$($script:runCount).txt"
    [IO.File]::WriteAllText($env:FAKE_LOG, '')
    Push-Location -LiteralPath $dir
    try {
        $out = & powershell -NoProfile -NonInteractive -ExecutionPolicy Bypass -File $script @ScriptArgs 2>&1
        $code = $LASTEXITCODE
    } finally { Pop-Location }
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


function Get-Keepers { return @(Get-CimInstance Win32_Process -Filter "Name = 'powershell.exe'" | Where-Object { $_.CommandLine -like "*keep-dev-mail*" -and $_.CommandLine -like "*$PSScriptRoot*" }) }
function Read-StateFile { $p = Join-Path $state 'emu-dev-mail.json'; if (Test-Path -LiteralPath $p) { Get-Content -Raw -LiteralPath $p | ConvertFrom-Json } }

# Clean up anything left running, and end with the verdict.
function Complete-EmuTest {
    if (Get-Command Stop-TestTunnel -ErrorAction SilentlyContinue) { Stop-TestTunnel }
    foreach ($k in Get-Keepers) { Stop-Process -Id $k.ProcessId -Force -ErrorAction SilentlyContinue }
    $orphanFile = Join-Path $dir 'orphan.pid'
    if (Test-Path -LiteralPath $orphanFile) { Stop-Process -Id ([int](Get-Content $orphanFile)) -Force -ErrorAction SilentlyContinue }
    if ((Get-Variable serverPidFile -ErrorAction SilentlyContinue) -and (Test-Path -LiteralPath $serverPidFile)) { Stop-Process -Id ([int](Get-Content $serverPidFile)) -Force -ErrorAction SilentlyContinue }
    Start-Sleep -Milliseconds 300
    Remove-Item -Recurse -Force $dir -ErrorAction SilentlyContinue
    if (Test-Path -LiteralPath $srcRootTest) { Remove-TrustedSourceTree $srcRootTest }
    if ($failed -gt 0) { Write-Host "$failed check(s) failed"; exit 1 }
    Write-Host 'all checks passed'
    exit 0
}
