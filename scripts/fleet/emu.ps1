<#
.SYNOPSIS
The one way a seat installs a debug APK on the QA emulator or runs dev-mail (#1950, rule 140): only on an
emulator named in qa-emulators.json that says it is one, and only the app id app.mailcrane.debug.

.DESCRIPTION
    scripts/fleet/emu.ps1 install -Apk <path> [-Emulator <name>]
    scripts/fleet/emu.ps1 dev-mail start [-NewMailEvery <s>] [-Emulator <name>]
    scripts/fleet/emu.ps1 dev-mail stop | status

The maintainer approved debug installs and dev-mail on the emulator for good (11 Dec). Raw `adb install`
stays denied in every seat; this script is allowlisted instead, so the script is the permission boundary:
no verb, parameter or environment variable reaches another device or another app id.

The device:
- comes only from qa-emulators.json beside this script: -Emulator picks an enabled entry by name, the
  default is the first enabled one. An unknown or disabled name exits 1 before any adb call.
- `adb connect <serial>` (remote entries only), then `adb -s <serial> get-state` must be `device`, then
  ro.kernel.qemu or ro.boot.qemu must be exactly 1. Anything else exits 1 and changes nothing.
- Every later adb call is `adb -s <serial> ...`, never a bare adb that picks whatever is attached.

install:
- The APK must be a file, and `aapt2 dump packagename` must print exactly app.mailcrane.debug (the release
  app.mailcrane, any other id, an aapt2 error or no aapt2 at all: refused, before the device check).
  aapt2 is the newest build-tools/*/aapt2 under ANDROID_HOME, ANDROID_SDK_ROOT or
  %LOCALAPPDATA%\Android\Sdk, in that order.
- Then `adb -s <serial> install -r <apk>`, no other flag. Success needs exit 0 and a `Success` line.
- Never uninstall or pm: a signature mismatch is reported, and QA clears it by hand.

dev-mail:
- start: the device check, then a hidden keeper process (this script's internal keep-dev-mail verb) runs
  `heavy.ps1 cargo xtask dev-mail [--new-mail-every <s>]` from the repo root, logging to
  .worktrees/emu-dev-mail.log. heavy builds in the slot, then runs the server outside it, and stops the
  server when the keeper goes away. The keeper's pid and start time are in .worktrees/emu-dev-mail.json
  (the main checkout's). start waits up to 10 minutes (a cold build) for port 1993, then prints the ports.
  A recorded keeper still alive: "already running", nothing new. Port 1993 taken by something else: exit 1.
- stop: stops the recorded keeper only if its pid, start time and command line (emu.ps1) still match, so
  a reused pid is never killed; waits up to 30 s for port 1993 to close (heavy.ps1 -Cancel is the
  fallback, which stops only this seat's own servers), then clears the record.
- status: the keeper is alive, heavy.ps1 -Status lists a dev-mail server, port 1993 listens. Exit 0 when
  all three hold, 1 otherwise.
- keep-dev-mail runs only with the one-time token start wrote to the record and passed in its
  environment, so no seat can use it to skip the device check.

.PARAMETER Verb
install, dev-mail, or keep-dev-mail (internal, started only by `dev-mail start`).

.PARAMETER Action
For dev-mail: start, stop or status. For install, the APK path may be given here instead of -Apk.

.PARAMETER Apk
The debug APK to install.

.PARAMETER Emulator
The name of an enabled entry in qa-emulators.json. Default: the first enabled one.

.PARAMETER NewMailEvery
dev-mail start: a new message every this many seconds (1 to 86400).

.EXAMPLE
scripts/fleet/emu.ps1 install -Apk .worktrees/qa-artifacts/apk/<sha>.apk
Installs that debug APK on vm1, after checking it is app.mailcrane.debug and vm1 is an emulator.

.NOTES
For the tests only: EMU_ADB, EMU_AAPT2, EMU_HEAVY, EMU_CONFIG, EMU_STATE_DIR, EMU_PORT and
EMU_WAIT_SECONDS swap the tools, the config, the record's folder, the port and the start wait. They are
honoured only when EMU_TEST=1 is set too, and the script then prints a warning line.
#>
param(
    [Parameter(Mandatory, Position = 0)] [ValidateSet('install', 'dev-mail', 'keep-dev-mail')] [string] $Verb,
    [Parameter(Position = 1)] [string] $Action,
    [string] $Apk,
    [string] $Emulator,
    [ValidateRange(1, 86400)] [int] $NewMailEvery
)
$ErrorActionPreference = 'Stop'

$DebugAppId = 'app.mailcrane.debug'
$Ports = 'IMAP 1993/1143, SMTP 1465/1587, JMAP 1443'

# Not Write-Error: under 'Stop' it throws instead of exiting 1.
function Exit-Refused([string] $Why) { [Console]::Error.WriteLine("emu: $Why"); exit 1 }

# The test overrides count only with EMU_TEST=1, and say so (#1950): otherwise a seat could point the
# script at another adb, config or device.
$testMode = $env:EMU_TEST -eq '1'
$overrideNames = @('EMU_ADB', 'EMU_AAPT2', 'EMU_HEAVY', 'EMU_CONFIG', 'EMU_STATE_DIR', 'EMU_PORT', 'EMU_WAIT_SECONDS')
if ($testMode) {
    $set = @($overrideNames | Where-Object { [Environment]::GetEnvironmentVariable($_) })
    if ($set.Count -gt 0) { Write-Output "emu: WARNING: EMU_TEST=1, test overrides in use: $($set -join ', ')." }
}
function Get-Override([string] $Name) {
    if (-not $testMode) { return $null }
    $v = [Environment]::GetEnvironmentVariable($Name)
    if ($v) { return $v } else { return $null }
}

$adbExe = Get-Override 'EMU_ADB'
if (-not $adbExe) { $adbExe = 'adb' }
$heavyScript = Get-Override 'EMU_HEAVY'
if (-not $heavyScript) { $heavyScript = Join-Path $PSScriptRoot 'heavy.ps1' }
$configPath = Get-Override 'EMU_CONFIG'
if (-not $configPath) { $configPath = Join-Path $PSScriptRoot 'qa-emulators.json' }
$port = 1993
$portOverride = Get-Override 'EMU_PORT'
if ($portOverride) { $port = [int]$portOverride }
$startWait = 600
$waitOverride = Get-Override 'EMU_WAIT_SECONDS'
if ($waitOverride) { $startWait = [int]$waitOverride }

$repoRoot = Split-Path (Split-Path $PSScriptRoot -Parent) -Parent
$stateDir = Get-Override 'EMU_STATE_DIR'
if (-not $stateDir) {
    # The main checkout's .worktrees, also from a seat's worktree inside it (as disk-watch finds it).
    $old = $ErrorActionPreference
    $ErrorActionPreference = 'Continue'
    $common = "$(& git -C $repoRoot rev-parse --path-format=absolute --git-common-dir 2>$null)".Trim()
    $gitOk = $LASTEXITCODE -eq 0
    $ErrorActionPreference = $old
    $main = if ($gitOk -and $common) { Split-Path $common -Parent } else { $repoRoot }
    $stateDir = Join-Path $main '.worktrees'
}
$statePath = Join-Path $stateDir 'emu-dev-mail.json'
$logPath = Join-Path $stateDir 'emu-dev-mail.log'

# Invoke-Native, Invoke-Adb, Test-DeviceState, Read-EmulatorConfig, Assert-EmulatorEntry, Get-Serial and
# Test-IsEmulator: the same guard qa-batch.ps1 uses.
. (Join-Path $PSScriptRoot 'emu-guard.ps1')

# ---- the device

# The config entry: -Emulator's, or the first enabled one. No adb call.
function Resolve-Emulator {
    $emus = @()
    # A config without an emulators array reads as one $null entry in Windows PowerShell: dropped here.
    try { $emus = @(Read-EmulatorConfig $configPath | Where-Object { $null -ne $_ }) }
    catch { Exit-Refused "can't read the emulator config $configPath ($($_.Exception.Message))." }
    if ($emus.Count -eq 0) { Exit-Refused "no enabled emulator in $configPath." }
    Assert-EmulatorEntry $emus
    if (-not $Emulator) { return $emus[0] }
    $hit = @($emus | Where-Object { $_.name -ceq $Emulator })
    if ($hit.Count -eq 0) {
        $names = ($emus | ForEach-Object { $_.name }) -join ', '
        Exit-Refused "no enabled emulator named '$Emulator' in $configPath. Enabled: $names."
    }
    return $hit[0]
}

# connect (remote only), get-state, then the qemu properties: before any other adb call (as qa-batch).
function Assert-Emulator($Entry) {
    $serial = Get-Serial $Entry
    if ($Entry.local -ne $true) { Invoke-Native $adbExe @('connect', $serial) | Out-Null }
    if (-not (Test-DeviceState $serial)) {
        Exit-Refused "$serial is offline or not connected (adb get-state isn't 'device'). Nothing was installed or changed."
    }
    if (-not (Test-IsEmulator $serial)) {
        Exit-Refused "$serial is not an emulator (ro.kernel.qemu / ro.boot.qemu isn't 1). Nothing was installed or changed."
    }
    return $serial
}

# ---- install

# The newest build-tools/*/aapt2 of the first SDK that has one, or $null.
function Find-Aapt2 {
    $override = Get-Override 'EMU_AAPT2'
    if ($override) { return $override }
    $sdks = @($env:ANDROID_HOME, $env:ANDROID_SDK_ROOT)
    if ($env:LOCALAPPDATA) { $sdks += (Join-Path $env:LOCALAPPDATA 'Android\Sdk') }
    foreach ($sdk in $sdks) {
        if (-not $sdk) { continue }
        $bt = Join-Path $sdk 'build-tools'
        if (-not (Test-Path -LiteralPath $bt -PathType Container)) { continue }
        $dirs = @(Get-ChildItem -LiteralPath $bt -Directory -ErrorAction SilentlyContinue | Sort-Object -Descending -Property @{
                Expression = { $v = $null; if ([version]::TryParse(($_.Name -replace '-.*$', ''), [ref]$v)) { $v } else { [version]'0.0' } }
            }, Name)
        foreach ($d in $dirs) {
            foreach ($n in 'aapt2.exe', 'aapt2') {
                $p = Join-Path $d.FullName $n
                if (Test-Path -LiteralPath $p -PathType Leaf) { return $p }
            }
        }
    }
    return $null
}

function Invoke-Install {
    $path = if ($Apk) { $Apk } else { $Action }
    if (-not $path) { Exit-Refused 'install needs -Apk <path to the debug APK>.' }
    $entry = Resolve-Emulator
    if (-not (Test-Path -LiteralPath $path -PathType Leaf)) { Exit-Refused "no APK file at '$path'. Nothing was installed." }
    $full = (Resolve-Path -LiteralPath $path).ProviderPath
    $aapt2 = Find-Aapt2
    if (-not $aapt2) {
        Exit-Refused "can't read the APK's app id: no aapt2 under ANDROID_HOME, ANDROID_SDK_ROOT or %LOCALAPPDATA%\Android\Sdk build-tools. Expected $DebugAppId; nothing was installed."
    }
    $r = Invoke-Native $aapt2 @('dump', 'packagename', $full)
    if ($r.Code -ne 0 -or -not $r.Out) {
        Exit-Refused "can't read the APK's app id (aapt2 exit $($r.Code), read '$($r.Out)'). Expected $DebugAppId; nothing was installed."
    }
    if ($r.Out -cne $DebugAppId) {
        Exit-Refused "the APK's app id is '$($r.Out)', not $DebugAppId. Only the debug app is installed here; nothing was installed."
    }
    $serial = Assert-Emulator $entry
    $res = Invoke-Adb $serial @('install', '-r', $full) -KeepErr
    $lines = @($res.Out -split "`n" | ForEach-Object { $_.Trim() } | Where-Object { $_ })
    if ($res.Code -eq 0 -and @($lines | Where-Object { $_ -ceq 'Success' }).Count -gt 0) {
        Write-Output "emu: installed $DebugAppId on $serial from $full."
        exit 0
    }
    $last = if ($lines.Count -gt 0) { $lines[-1] } else { '(no output)' }
    $why = "adb install failed on $serial (exit $($res.Code)): $last"
    if ($res.Out -match 'INSTALL_FAILED_UPDATE_INCOMPATIBLE|signatures do not match|INCONSISTENT_CERTIFICATES') {
        $why += " The installed $DebugAppId is signed with another key. This script never uninstalls: QA clears it by hand (docs/fleet.md, QA)."
    }
    Exit-Refused $why
}

# ---- dev-mail

function Test-PortOpen {
    $c = New-Object Net.Sockets.TcpClient
    try {
        $ar = $c.BeginConnect('127.0.0.1', $port, $null, $null)
        if (-not $ar.AsyncWaitHandle.WaitOne(500)) { return $false }
        $c.EndConnect($ar)
        return $true
    } catch { return $false }
    finally { $c.Close() }
}

function Read-State {
    if (-not (Test-Path -LiteralPath $statePath)) { return $null }
    try { return (Get-Content -Raw -LiteralPath $statePath | ConvertFrom-Json) } catch { return $null }
}
function Write-State($State) {
    New-Item -ItemType Directory -Force -Path $stateDir | Out-Null
    $tmp = "$statePath.$PID.tmp"
    $State | ConvertTo-Json -Compress | Set-Content -Encoding utf8 -LiteralPath $tmp
    Move-Item -Force -LiteralPath $tmp -Destination $statePath
}
function Clear-State { Remove-Item -Force -LiteralPath $statePath -ErrorAction SilentlyContinue }

# A process's start time in UTC ticks, or $null when it is gone.
function Get-StartTicks([int] $Id) {
    try { return (Get-Process -Id $Id -ErrorAction Stop).StartTime.ToUniversalTime().Ticks } catch { return $null }
}
# The recorded keeper, if that very process is still running: same pid, same start time, and a command line
# that runs emu.ps1. A pid Windows has given to another process never matches.
function Test-Keeper($State) {
    if (-not $State -or -not $State.pid -or -not $State.start) { return $false }
    $id = [int]$State.pid
    $ticks = Get-StartTicks $id
    if ($null -eq $ticks -or $ticks -ne [long]$State.start) { return $false }
    $cmd = $null
    try { $cmd = (Get-CimInstance Win32_Process -Filter "ProcessId = $id" -ErrorAction Stop).CommandLine } catch { $cmd = $null }
    return [bool]($cmd -and $cmd -like '*emu.ps1*')
}

function Write-LogTail {
    if (Test-Path -LiteralPath $logPath) {
        [Console]::Error.WriteLine("emu: the last lines of $($logPath):")
        Get-Content -LiteralPath $logPath -Tail 20 -ErrorAction SilentlyContinue | ForEach-Object { [Console]::Error.WriteLine("  $_") }
    }
}

function Start-DevMail {
    $entry = Resolve-Emulator
    $serial = Assert-Emulator $entry
    $st = Read-State
    if (Test-Keeper $st) {
        Write-Output "emu: dev-mail is already running (pid $($st.pid), started by $($st.seat)). Ports: $Ports."
        exit 0
    }
    if (Test-PortOpen) { Exit-Refused "port $port is in use (another seat's dev-mail?). Nothing was started." }
    $token = [guid]::NewGuid().ToString('N')
    $seat = if ($env:DEV_SYNC_SEAT) { $env:DEV_SYNC_SEAT } else { Split-Path -Leaf (Get-Location) }
    Write-State ([pscustomobject]@{ token = $token; seat = $seat; serial = $serial; created = [DateTime]::UtcNow.Ticks })
    $keeperArgs = @('-NoProfile', '-WindowStyle', 'Hidden', '-File', "`"$PSCommandPath`"", 'keep-dev-mail')
    if ($NewMailEvery) { $keeperArgs += @('-NewMailEvery', "$NewMailEvery") }
    $psExe = (Get-Process -Id $PID).Path
    $env:EMU_DEV_MAIL_TOKEN = $token
    try { $keeper = Start-Process -FilePath $psExe -ArgumentList $keeperArgs -WindowStyle Hidden -WorkingDirectory $repoRoot -PassThru }
    finally { Remove-Item Env:\EMU_DEV_MAIL_TOKEN -ErrorAction SilentlyContinue }
    # Read the handle now, so ExitCode is still there once it has exited.
    $null = $keeper.Handle
    Write-Output "emu: dev-mail starting (keeper pid $($keeper.Id)); a cold build can take minutes. Log: $logPath"
    $deadline = [DateTime]::UtcNow.AddSeconds($startWait)
    while ([DateTime]::UtcNow -lt $deadline) {
        if (Test-PortOpen) {
            Write-Output "emu: dev-mail is up for $serial. Ports: $Ports."
            exit 0
        }
        if ($keeper.HasExited) {
            $st = Read-State
            if ($st -and $st.token -eq $token) { Clear-State }
            [Console]::Error.WriteLine("emu: dev-mail's keeper exited (code $($keeper.ExitCode)) before port $port listened.")
            Write-LogTail
            exit 1
        }
        Start-Sleep -Milliseconds 500
    }
    [Console]::Error.WriteLine("emu: port $port didn't listen within $startWait s. The keeper (pid $($keeper.Id)) is still running: emu.ps1 dev-mail status, or dev-mail stop.")
    Write-LogTail
    exit 1
}

# heavy.ps1 -Status or -Cancel, from the repo root the keeper ran it in, so -Cancel finds this worktree's server.
function Invoke-Heavy([string] $Switch) {
    Push-Location -LiteralPath $repoRoot
    try { return (Invoke-Native $psExeForHeavy @('-NoProfile', '-File', $heavyScript, $Switch) -KeepErr) }
    finally { Pop-Location }
}

function Stop-DevMail {
    $st = Read-State
    if (-not (Test-Keeper $st)) {
        Clear-State
        Write-Output "emu: dev-mail isn't running (no live keeper recorded)."
        exit 0
    }
    $id = [int]$st.pid
    try { Stop-Process -Id $id -Force -ErrorAction Stop } catch { Exit-Refused "couldn't stop the keeper (pid $id): $($_.Exception.Message)" }
    Write-Output "emu: stopped the keeper (pid $id); waiting for port $port to close."
    $closed = $false
    $deadline = [DateTime]::UtcNow.AddSeconds(30)
    while ([DateTime]::UtcNow -lt $deadline) {
        if (-not (Test-PortOpen)) { $closed = $true; break }
        Start-Sleep -Milliseconds 500
    }
    if (-not $closed) {
        Write-Output "emu: port $port is still open; asking heavy.ps1 -Cancel to stop this seat's own server."
        $r = Invoke-Heavy '-Cancel'
        if ($r.Out) { Write-Output $r.Out }
        $deadline = [DateTime]::UtcNow.AddSeconds(10)
        while ([DateTime]::UtcNow -lt $deadline) {
            if (-not (Test-PortOpen)) { $closed = $true; break }
            Start-Sleep -Milliseconds 500
        }
    }
    Clear-State
    if ($closed) { Write-Output 'emu: dev-mail stopped.' }
    else { Write-Output "emu: the keeper is stopped, but port $port still listens (another seat's server?). heavy.ps1 -Status says whose." }
    exit 0
}

function Get-DevMailStatus {
    $st = Read-State
    $alive = Test-Keeper $st
    $r = Invoke-Heavy '-Status'
    $server = @($r.Out -split "`n" | Where-Object { $_ -match 'server outside the slot:.*dev-mail' })
    $open = Test-PortOpen
    $keeperLine = if ($alive) { "running (pid $($st.pid), started by $($st.seat))" } else { 'not running' }
    Write-Output "emu: keeper: $keeperLine"
    Write-Output "emu: heavy.ps1 -Status: $(if ($server.Count -gt 0) { $server[0].Trim() } else { 'no dev-mail server listed' })"
    Write-Output "emu: port ${port}: $(if ($open) { 'listening' } else { 'closed' })"
    if ($alive -and $server.Count -gt 0 -and $open) { exit 0 }
    exit 1
}

# The keeper: started hidden by Start-DevMail, never by a seat. It runs heavy.ps1 as its own child, so
# heavy's watchdog stops the server when the keeper goes away.
function Invoke-Keeper {
    $token = $env:EMU_DEV_MAIL_TOKEN
    Remove-Item Env:\EMU_DEV_MAIL_TOKEN -ErrorAction SilentlyContinue
    $st = Read-State
    # One-time and short-lived: start claims it within seconds, so an older token is never honoured.
    $fresh = $st -and $st.created -and ([DateTime]::UtcNow.Ticks - [long]$st.created) -lt [TimeSpan]::FromMinutes(2).Ticks
    if (-not $token -or -not $fresh -or -not $st.token -or $st.token -cne $token -or $st.pid) {
        Exit-Refused 'keep-dev-mail runs only when `emu.ps1 dev-mail start` starts it. Use that.'
    }
    $mine = Get-StartTicks $PID
    Write-State ([pscustomobject]@{ pid = $PID; start = $mine; seat = $st.seat; serial = $st.serial; since = [DateTime]::UtcNow.Ticks })
    $heavyArgs = @('cargo', 'xtask', 'dev-mail')
    if ($NewMailEvery) { $heavyArgs += @('--new-mail-every', "$NewMailEvery") }
    $psi = New-Object Diagnostics.ProcessStartInfo $psExeForHeavy
    $psi.Arguments = (@('-NoProfile', '-File', "`"$heavyScript`"") + $heavyArgs) -join ' '
    $psi.WorkingDirectory = $repoRoot
    $psi.UseShellExecute = $false
    $psi.CreateNoWindow = $true
    $psi.RedirectStandardOutput = $true
    $psi.RedirectStandardError = $true
    New-Item -ItemType Directory -Force -Path $stateDir | Out-Null
    $fs = [IO.File]::Open($logPath, 'Create', 'Write', 'ReadWrite')
    $w = New-Object IO.StreamWriter($fs)
    $w.AutoFlush = $true
    $code = 1
    try {
        $w.WriteLine("emu: $([DateTime]::UtcNow.ToString('u')) keeper pid $PID runs heavy.ps1 $($heavyArgs -join ' ')")
        $p = [Diagnostics.Process]::Start($psi)
        $errTask = $p.StandardError.ReadToEndAsync()
        while ($null -ne ($line = $p.StandardOutput.ReadLine())) { $w.WriteLine($line) }
        $p.WaitForExit()
        $w.Write($errTask.Result)
        $code = $p.ExitCode
        $w.WriteLine("emu: $([DateTime]::UtcNow.ToString('u')) heavy.ps1 exited $code")
    } finally {
        $w.Dispose()
        $now = Read-State
        if ($now -and [int]$now.pid -eq $PID) { Clear-State }
    }
    exit $code
}

$psExeForHeavy = (Get-Process -Id $PID).Path

switch ($Verb) {
    'install' { Invoke-Install }
    'keep-dev-mail' { Invoke-Keeper }
    'dev-mail' {
        switch ($Action) {
            'start' { Start-DevMail }
            'stop' { if ($Emulator) { $null = Resolve-Emulator }; Stop-DevMail }
            'status' { if ($Emulator) { $null = Resolve-Emulator }; Get-DevMailStatus }
            default { Exit-Refused 'dev-mail needs start, stop or status.' }
        }
    }
}
