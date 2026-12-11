<#
.SYNOPSIS
The one way a seat installs a debug APK on the QA emulator or runs dev-mail (#1950): only on an
emulator named in qa-emulators.json that says it is one, and only the app id app.mailcrane.debug.

.DESCRIPTION
    scripts/fleet/emu.ps1 install -Apk <path> [-Emulator <name>]
    scripts/fleet/emu.ps1 dev-mail start [-NewMailEvery <s>] [-Emulator <name>]
    scripts/fleet/emu.ps1 dev-mail stop | status
From Git Bash, which can't run a .ps1 itself: powershell -NoProfile -File scripts/fleet/emu.ps1 ...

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
- The APK is first copied to a private temp folder and held open read-only: aapt2 and the install both
  read that copy, so a file swapped after the check is never what gets installed. Deleted afterwards.
- Then `adb -s <serial> install -r <copy>`, no other flag. Success needs exit 0 and a `Success` line.
- Never uninstall or pm: a signature mismatch is reported, and QA clears it by hand.

dev-mail:
- start: the device check, then a hidden keeper process (this script's internal keep-dev-mail verb) runs
  `heavy.ps1 cargo xtask dev-mail [--new-mail-every <s>]` from the repo root, logging to
  .worktrees/emu-dev-mail.log. heavy builds in the slot, then runs the server outside it, and stops the
  server when the keeper goes away. The keeper's pid and start time are in .worktrees/emu-dev-mail.json
  (the main checkout's). start waits up to 10 minutes (a cold build) for port 1993, then prints the ports.
  A recorded keeper still alive: "already running" once the port listens, nothing new. Port 1993 taken by
  something else: exit 1. Two starts at once: the second waits for the first (a mutex), then finds its keeper.
- stop: takes the same mutex, so a stop during a start waits for it, then stops what it started. Stops the
  recorded keeper only if its pid, start time and command line (emu.ps1) still match, so a reused pid is
  never killed; waits up to 30 s for port 1993 to close (the fallback stops the keeper's own recorded
  heavy.ps1 run and its relaunched child, never `heavy.ps1 -Cancel`, which would cancel the seat's build),
  then clears the record. Port 1993 still open: exit 1, the record kept for a retry. When WMI can't tell
  whether the keeper runs, it keeps the record and exits 1.
- status: the keeper is alive, heavy.ps1 -Status lists the keeper's dev-mail server (heavy relaunches
  itself, so that is the server record of the recorded heavy run or its child), port 1993 listens. Exit 0
  when all three hold, 1 otherwise.
- keep-dev-mail runs only with the one-time token start passed in its environment (the record holds only
  its SHA-256, so reading the shared record doesn't give it away), and only within 2 minutes of the start
  that wrote it, so no seat can use it to skip the device check.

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
EMU_WAIT_SECONDS swap the tools, the config, the record's folder, the port and the start wait;
EMU_KEEPER_DELAY_MS makes the keeper wait before it reads start's record (the stop-during-start test). They are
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
$overrideNames = @('EMU_ADB', 'EMU_AAPT2', 'EMU_HEAVY', 'EMU_CONFIG', 'EMU_STATE_DIR', 'EMU_PORT', 'EMU_WAIT_SECONDS', 'EMU_KEEPER_DELAY_MS')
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
    try { $emus = @(Read-EmulatorConfig $configPath) }
    catch { Exit-Refused "can't read the emulator config $configPath ($($_.Exception.Message))." }
    if ($emus.Count -eq 0) { Exit-Refused "no enabled emulator in $configPath." }
    Assert-EmulatorEntry $emus
    if (-not $Emulator) { return $emus[0] }
    $hit = @($emus | Where-Object { $_.name -eq $Emulator })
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
    # One private copy, held open read-only from the check to the end of the install: aapt2 and adb read the
    # same bytes, and no other process can change or replace them in between (#1958 review).
    $copyDir = Join-Path ([IO.Path]::GetTempPath()) "emu-apk-$([guid]::NewGuid().ToString('N'))"
    New-Item -ItemType Directory -Path $copyDir | Out-Null
    $copy = Join-Path $copyDir (Split-Path -Leaf $full)
    $hold = $null
    try {
        Copy-Item -LiteralPath $full -Destination $copy
        $hold = [IO.File]::Open($copy, 'Open', 'Read', 'Read')
        Install-Copy $aapt2 $copy $full $entry
    } finally {
        if ($hold) { $hold.Dispose() }
        Remove-Item -Recurse -Force -LiteralPath $copyDir -ErrorAction SilentlyContinue
    }
}

# The app-id check, the device check and the install, all on the held copy. It exits the script; the
# caller's finally still deletes the copy.
function Install-Copy([string] $Aapt2, [string] $Copy, [string] $Full, $Entry) {
    $r = Invoke-Native $Aapt2 @('dump', 'packagename', $Copy)
    if ($r.Code -ne 0 -or -not $r.Out) {
        Exit-Refused "can't read the APK's app id (aapt2 exit $($r.Code), read '$($r.Out)'). Expected $DebugAppId; nothing was installed."
    }
    if ($r.Out -cne $DebugAppId) {
        Exit-Refused "the APK's app id is '$($r.Out)', not $DebugAppId. Only the debug app is installed here; nothing was installed."
    }
    $serial = Assert-Emulator $Entry
    $res = Invoke-Adb $serial @('install', '-r', $Copy) -KeepErr
    $lines = @($res.Out -split "`n" | ForEach-Object { $_.Trim() } | Where-Object { $_ })
    if ($res.Code -eq 0 -and @($lines | Where-Object { $_ -ceq 'Success' }).Count -gt 0) {
        Write-Output "emu: installed $DebugAppId on $serial from $Full."
        exit 0
    }
    $last = if ($lines.Count -gt 0) { $lines[-1] } else { '(no output)' }
    $why = "adb install failed on $serial (exit $($res.Code)): $last"
    if ($res.Out -match 'INSTALL_FAILED_UPDATE_INCOMPATIBLE|signatures do not match|INCONSISTENT_CERTIFICATES') {
        $why += " The installed $DebugAppId is signed with another key. This script never uninstalls: the QA seat clears it by hand."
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

# Read and replaced with retries: the keeper, start, stop and status (which takes no lock) all touch it.
# Read with every share mode, so a reader never blocks the replace; replaced with File.Replace, so a reader
# never finds it missing in between.
function Read-State {
    for ($try = 1; $try -le 20; $try++) {
        if (-not (Test-Path -LiteralPath $statePath)) { return $null }
        try {
            $fs = [IO.File]::Open($statePath, 'Open', 'Read', 'ReadWrite, Delete')
            try { $text = (New-Object IO.StreamReader($fs)).ReadToEnd() } finally { $fs.Dispose() }
            return ($text | ConvertFrom-Json)
        } catch [IO.FileNotFoundException] { return $null }
        catch [IO.IOException] { Start-Sleep -Milliseconds 50 }
        catch { return $null }
    }
    return $null
}
function Write-State($State) {
    New-Item -ItemType Directory -Force -Path $stateDir | Out-Null
    $tmp = "$statePath.$PID.tmp"
    [IO.File]::WriteAllText($tmp, ($State | ConvertTo-Json -Compress))
    for ($try = 1; $try -le 20; $try++) {
        try {
            if ([IO.File]::Exists($statePath)) { [IO.File]::Replace($tmp, $statePath, [NullString]::Value) } else { [IO.File]::Move($tmp, $statePath) }
            return
        } catch { if ($try -eq 20) { Remove-Item -Force -LiteralPath $tmp -ErrorAction SilentlyContinue; throw }; Start-Sleep -Milliseconds 50 }
    }
}
function Get-TokenHash([string] $Token) {
    $sha = [Security.Cryptography.SHA256]::Create()
    return (-join ($sha.ComputeHash([Text.Encoding]::UTF8.GetBytes($Token)) | ForEach-Object { $_.ToString('x2') }))
}
function Clear-State { Remove-Item -Force -LiteralPath $statePath -ErrorAction SilentlyContinue }

# A process's start time in UTC ticks, or $null when it is gone.
function Get-StartTicks([int] $Id) {
    try { return (Get-Process -Id $Id -ErrorAction Stop).StartTime.ToUniversalTime().Ticks } catch { return $null }
}
# Whether a recorded process is that very process still running: same pid, same start time, and a command
# line matching $Like. A pid Windows has given to another process never matches. 'yes', 'no', or 'unknown'
# when WMI didn't answer three times (it fails now and then, as heavy.ps1 knows): never read as dead.
function Test-Recorded($Id, $Start, [string] $Like) {
    if (-not $Id -or -not $Start) { return 'no' }
    $ticks = Get-StartTicks ([int]$Id)
    if ($null -eq $ticks -or $ticks -ne [long]$Start) { return 'no' }
    for ($try = 1; $try -le 3; $try++) {
        try {
            $p = Get-CimInstance Win32_Process -Filter "ProcessId = $([int]$Id)" -ErrorAction Stop
            if (-not $p) { return 'no' }
            if ($p.CommandLine -and $p.CommandLine -like $Like) { return 'yes' } else { return 'no' }
        } catch { Start-Sleep -Milliseconds 300 }
    }
    return 'unknown'
}
function Test-Keeper($State) {
    if (-not $State) { return 'no' }
    return (Test-Recorded $State.pid $State.start '*emu.ps1*')
}
# The keeper's heavy.ps1 run as it is now: the recorded pid (if it is still that process) and the children
# it started after it. heavy relaunches itself in a child powershell, and only that child writes the server
# record that -Status prints, so its pid is the one to look for (#1958 review). Empty when the run is gone
# or WMI didn't answer: never a guess.
function Get-HeavyRunIds($State) {
    if (-not $State -or -not $State.heavyPid) { return @() }
    if ((Test-Recorded $State.heavyPid $State.heavyStart '*heavy*') -ne 'yes') { return @() }
    $ids = @([int]$State.heavyPid)
    $kids = @()
    try { $kids = @(Get-CimInstance Win32_Process -Filter "ParentProcessId = $([int]$State.heavyPid)" -ErrorAction Stop) } catch { }
    foreach ($k in $kids) {
        # A child older than the run has a parent id Windows gave out before: not this run's (heavy.ps1's
        # 1 ms tolerance).
        if ($k.CreationDate -and $k.CreationDate.ToUniversalTime().Ticks -ge [long]$State.heavyStart - 10000) { $ids += [int]$k.ProcessId }
    }
    return $ids
}

# One start or stop at a time, per record: held from reading the record until the server listens or start
# gives up, so a second start waits and then finds the first one's keeper, never launching another, and a
# stop during a start waits and then stops what it started. Global, like heavy.ps1's lock: the record is the
# whole machine's, whichever logon session a seat runs in.
function Enter-StartLock {
    $sha = [Security.Cryptography.SHA256]::Create()
    $hash = -join ($sha.ComputeHash([Text.Encoding]::UTF8.GetBytes($statePath.ToLowerInvariant())) | Select-Object -First 8 | ForEach-Object { $_.ToString('x2') })
    $script:startLock = New-Object Threading.Mutex($false, "Global\mailcrane-emu-dev-mail-$hash")
    $got = $false
    try { $got = $script:startLock.WaitOne([TimeSpan]::FromSeconds($startWait + 60)) }
    catch [Threading.AbandonedMutexException] { $got = $true }
    if (-not $got) { Exit-Refused 'another dev-mail start or stop is still running; try again later.' }
}

# Waits for the port; $Keeper, when given, is the process whose exit ends the wait early.
function Wait-Port([int] $Seconds, $Keeper) {
    $deadline = [DateTime]::UtcNow.AddSeconds($Seconds)
    while ([DateTime]::UtcNow -lt $deadline) {
        if (Test-PortOpen) { return 'open' }
        if ($Keeper -and $Keeper.HasExited) { return 'exited' }
        Start-Sleep -Milliseconds 500
    }
    return 'timeout'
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
    Enter-StartLock
    $st = Read-State
    $alive = Test-Keeper $st
    if ($alive -eq 'unknown') { Exit-Refused "can't tell whether the recorded keeper (pid $($st.pid)) still runs (WMI didn't answer). Nothing was started." }
    if ($alive -eq 'yes') {
        # Its build may still be running (an earlier start that gave up): the ports only once they listen.
        $kp = Get-Process -Id ([int]$st.pid) -ErrorAction SilentlyContinue
        if ((Wait-Port $startWait $kp) -ne 'open') {
            Exit-Refused "dev-mail's keeper is running (pid $($st.pid), started by $($st.seat)), but port $port doesn't listen yet. Log: $logPath"
        }
        Write-Output "emu: dev-mail is already running (pid $($st.pid), started by $($st.seat)). Ports: $Ports."
        exit 0
    }
    if (Test-PortOpen) { Exit-Refused "port $port is in use (another seat's dev-mail?). Nothing was started." }
    $token = [guid]::NewGuid().ToString('N')
    $seat = if ($env:DEV_SYNC_SEAT) { $env:DEV_SYNC_SEAT } else { Split-Path -Leaf (Get-Location) }
    Write-State ([pscustomobject]@{ tokenHash = (Get-TokenHash $token); seat = $seat; serial = $serial; created = [DateTime]::UtcNow.Ticks })
    $keeperArgs = @('-NoProfile', '-WindowStyle', 'Hidden', '-File', "`"$PSCommandPath`"", 'keep-dev-mail')
    if ($NewMailEvery) { $keeperArgs += @('-NewMailEvery', "$NewMailEvery") }
    $psExe = (Get-Process -Id $PID).Path
    $env:EMU_DEV_MAIL_TOKEN = $token
    try { $keeper = Start-Process -FilePath $psExe -ArgumentList $keeperArgs -WindowStyle Hidden -WorkingDirectory $repoRoot -PassThru }
    finally { Remove-Item Env:\EMU_DEV_MAIL_TOKEN -ErrorAction SilentlyContinue }
    # Read the handle now, so ExitCode is still there once it has exited.
    $null = $keeper.Handle
    Write-Output "emu: dev-mail starting (keeper pid $($keeper.Id)); a cold build can take minutes. Log: $logPath"
    $waited = Wait-Port $startWait $keeper
    if ($waited -eq 'open') {
        Write-Output "emu: dev-mail is up for $serial. Ports: $Ports."
        exit 0
    }
    if ($waited -eq 'exited') {
        $st = Read-State
        if ($st -and $st.tokenHash -eq (Get-TokenHash $token)) { Clear-State }
        [Console]::Error.WriteLine("emu: dev-mail's keeper exited (code $($keeper.ExitCode)) before port $port listened.")
        Write-LogTail
        exit 1
    }
    [Console]::Error.WriteLine("emu: port $port didn't listen within $startWait s. The keeper (pid $($keeper.Id)) is still running: emu.ps1 dev-mail status, or dev-mail stop.")
    Write-LogTail
    exit 1
}

function Invoke-HeavyStatus {
    Push-Location -LiteralPath $repoRoot
    try { return (Invoke-Native $psExeForHeavy @('-NoProfile', '-File', $heavyScript, '-Status') -KeepErr) }
    finally { Pop-Location }
}

function Wait-PortClosed([int] $Seconds) {
    $deadline = [DateTime]::UtcNow.AddSeconds($Seconds)
    while ([DateTime]::UtcNow -lt $deadline) {
        if (-not (Test-PortOpen)) { return $true }
        Start-Sleep -Milliseconds 500
    }
    return (-not (Test-PortOpen))
}

function Stop-DevMail {
    Enter-StartLock
    $st = Read-State
    $alive = Test-Keeper $st
    if ($alive -eq 'unknown') { Exit-Refused "can't tell whether the recorded keeper (pid $($st.pid)) still runs (WMI didn't answer); the record is kept. Try again." }
    $run = @(Get-HeavyRunIds $st)
    if ($alive -eq 'no' -and $run.Count -eq 0) {
        # Nothing of ours is left to stop, so the record goes; a port still open is someone else's server.
        Clear-State
        if (Test-PortOpen) { Exit-Refused "dev-mail's keeper and heavy run are gone, but port $port still listens: not a process this script started. heavy.ps1 -Status says whose server it is." }
        Write-Output "emu: dev-mail isn't running (no live keeper recorded)."
        exit 0
    }
    $closed = $false
    if ($alive -eq 'yes') {
        $id = [int]$st.pid
        try { Stop-Process -Id $id -Force -ErrorAction Stop } catch { Exit-Refused "couldn't stop the keeper (pid $id): $($_.Exception.Message)" }
        Write-Output "emu: stopped the keeper (pid $id); waiting for port $port to close."
        $closed = Wait-PortClosed 30
    }
    # heavy stops its server when the keeper goes. If it hasn't, stop the keeper's own heavy run (recorded
    # pid and start time, and its relaunched child), never `heavy.ps1 -Cancel`, which would cancel this
    # seat's build or test instead.
    if (-not $closed) {
        $run = @(Get-HeavyRunIds $st)
        if ($run.Count -gt 0) {
            Write-Output "emu: port $port is still open; stopping the keeper's heavy.ps1 run (pid $($run -join ', '))."
            foreach ($h in $run) { Stop-Process -Id $h -Force -ErrorAction SilentlyContinue }
        }
        $closed = Wait-PortClosed 10
    }
    if (-not $closed) {
        # Kept, so a retry can still reach the run while it lives.
        Exit-Refused "the keeper is stopped, but port $port still listens; the record is kept. heavy.ps1 -Status says whose server it is; run stop again once it is down."
    }
    Clear-State
    Write-Output 'emu: dev-mail stopped.'
    exit 0
}

function Get-DevMailStatus {
    $st = Read-State
    $keeper = Test-Keeper $st
    $alive = $keeper -eq 'yes'
    $r = Invoke-HeavyStatus
    # The keeper's own server: heavy's record names the heavy.ps1 run the keeper started, or its child.
    $server = @()
    foreach ($id in @(Get-HeavyRunIds $st)) {
        $server += @($r.Out -split "`n" | Where-Object { $_ -match 'server outside the slot:.*dev-mail' -and $_ -match "\(pid $id\)" })
    }
    $open = Test-PortOpen
    $keeperLine = if ($alive) { "running (pid $($st.pid), started by $($st.seat))" } elseif ($keeper -eq 'unknown') { "unknown: WMI didn't answer (pid $($st.pid)); try again" } else { 'not running' }
    Write-Output "emu: keeper: $keeperLine"
    Write-Output "emu: heavy.ps1 -Status: $(if ($server.Count -gt 0) { $server[0].Trim() } else { "no dev-mail server of this keeper's listed" })"
    Write-Output "emu: port ${port}: $(if ($open) { 'listening' } else { 'closed' })"
    if ($alive -and $server.Count -gt 0 -and $open) { exit 0 }
    exit 1
}

# The keeper: started hidden by Start-DevMail, never by a seat. It runs heavy.ps1 as its own child, so
# heavy's watchdog stops the server when the keeper goes away.
function Invoke-Keeper {
    $token = $env:EMU_DEV_MAIL_TOKEN
    Remove-Item Env:\EMU_DEV_MAIL_TOKEN -ErrorAction SilentlyContinue
    $delay = Get-Override 'EMU_KEEPER_DELAY_MS'
    if ($delay) { Start-Sleep -Milliseconds ([int]$delay) }
    $st = Read-State
    # One-time and short-lived: start claims it within seconds, so an older token is never honoured.
    $fresh = $st -and $st.created -and ([DateTime]::UtcNow.Ticks - [long]$st.created) -lt [TimeSpan]::FromMinutes(2).Ticks
    if (-not $token -or -not $fresh -or -not $st.tokenHash -or $st.tokenHash -cne (Get-TokenHash $token) -or $st.pid) {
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
        # Its pid and start time, so stop can find this run and status its server line.
        Write-State ([pscustomobject]@{ pid = $PID; start = $mine; seat = $st.seat; serial = $st.serial; since = [DateTime]::UtcNow.Ticks
                heavyPid = $p.Id; heavyStart = (Get-StartTicks $p.Id) })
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
