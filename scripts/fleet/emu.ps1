<#
.SYNOPSIS
The one way a seat installs a debug APK on the QA emulator or runs dev-mail (#1950): only on an
emulator named in qa-emulators.json that says it is one, and only the app id app.mailcrane.debug.

.DESCRIPTION
    scripts/fleet/emu.ps1 install -Apk <path> [-Emulator <name>]
    scripts/fleet/emu.ps1 capture on|off|status [-Emulator <name>]
    scripts/fleet/emu.ps1 dev-mail start [-NewMailEvery <s>] [-Emulator <name>]
    scripts/fleet/emu.ps1 dev-mail stop | status
    scripts/fleet/emu.ps1 restore [-NoDevMail] [-NewMailEvery <s>] [-Emulator <name>]
    scripts/fleet/emu.ps1 shutdown [-Emulator <name>]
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

capture (#2886): the debug app's QA switch that lets the emulator screenshot the screens FLAG_SECURE blocks (the
password fields). `on` makes the file files/qa-capture in app.mailcrane.debug's private folder, then stops the app
(`am force-stop`), because the app reads the file once, at a cold start; `off` removes it; `status` says which.
- The same device rules as install, checked first: the config's emulator, `get-state` is `device`, ro.kernel.qemu or
  ro.boot.qemu is exactly 1. A phone or anything else exits 1 before any write.
- Only fixed commands, on the constant app id app.mailcrane.debug (never a release id, never a parameter):
  `adb -s <serial> shell run-as app.mailcrane.debug touch files/qa-capture` (on), `rm -f files/qa-capture` (off),
  `ls files/qa-capture` (status). The debug app also checks for an emulator itself, and the release app has no
  such code (cargo xtask ci --only android-release scans its dex).
- Use it for the shot, then `capture off`: the app lock's own secure window is never lifted by it.

dev-mail:
- start: the device check, then the source check (#2618): dev-mail is built only from the trusted source tree,
  <trusted folder>-src\tree (trusted-src.ps1), a read-only copy of origin/main's core/, .cargo/, toolchain and
  fixtures that start-fleet.ps1 makes and verifies at each start and restart, never from the caller's checkout,
  which may be a branch nobody has read. The tree must be there, stamped (.trusted-src) with a commit that is
  origin/main or behind it, and match that commit file by file; otherwise start refuses (exit 1), starts nothing
  and never falls back to the checkout. Then a hidden keeper process (this script's internal keep-dev-mail verb)
  runs `heavy.ps1 -Priority cargo xtask dev-mail [--new-mail-every <s>]` in that tree, with CARGO_TARGET_DIR
  <trusted folder>-src\target (writable, outside every worktree, not verified, so the build stays warm) and
  GIT_DIR the caller's git directory (dev-mail's CA stays the one every checkout shares), logging to
  .worktrees/emu-dev-mail.log. start and status print the commit. ~/.cargo/config.toml and CARGO_* variables
  still apply: they are the maintainer's. Test override: EMU_TRUSTED_SRC (the folder holding tree and target).
  When xtask.exe and dev-mail.exe are both newer than every file under core/
  and not being written (#2020), the keeper runs `xtask dev-mail --no-build ...` directly instead, outside the heavy slot, so it can never compile (#2035) (the
  record says mode direct; stop and status handle it); otherwise -Priority puts the build ahead of queued
  dev jobs in the slot. Test overrides: EMU_CORE_DIR, EMU_TARGET_DIR, EMU_XTASK_RUN.
  On the heavy path, heavy builds in the slot, then runs the server outside it, and stops the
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

restore (#2011): brings the remote VM, its SSH tunnel and dev-mail back, for instance after a low-memory
kill. The maintainer said on 11 Dec that this needs no person, and this script is allowlisted, so it runs
without a prompt. Safe to run twice: each part that is already up is left alone.
- Only for a remote entry reached through the tunnel (no host, or 127.0.0.1): a local one exits 1.
- Under 2 GB of available memory (the floor of #1971) it restarts nothing and exits 3: wait, post the
  reason in qa, and run it again.
- A second restore or shutdown while one runs exits 2 at once, doing nothing.
- QA's seat only (DEV_SYNC_SEAT qa or mailbot.qa), and no -Emulator: any other seat exits 1, doing nothing.
- A VM state that can't be read (3 tries of `status`) exits 1 and touches nothing. A restore that fails
  after opening the tunnel closes it again. shutdown stops only a dev-mail that QA's seat started, and
  stops the VM even when the tunnel won't close (then exits 1).
- The VM: `ssh -F <config> qa-host status`, and `start` unless it says running, then status until it does
  (up to 5 minutes). The config is %LOCALAPPDATA%\mailcrane\qa-ssh.conf, the maintainer's: it names the key,
  and the host's key runs only start, stop and status.
- The tunnel: `ssh -F <config> -N -L <entry port>:127.0.0.1:5555 qa-vm`, hidden, its pid and start time in
  .worktrees/emu-tunnel.json. Kept when that recorded process still runs, the port listens and the VM
  didn't need starting (a tunnel from before the VM started is replaced). A port held by anything else
  exits 1 (nothing is killed that this script didn't start); WMI not answering exits 1 and keeps the record.
- The device: `adb disconnect` of a stale transport, then `adb connect` until get-state is `device` (up to
  3 minutes; an old tunnel that gets no answer is replaced once), then the same qemu check as install. Not
  an emulator: exit 1.
- dev-mail: `emu.ps1 dev-mail start` (above), unless -NoDevMail. A dev-mail already running keeps its own
  interval: -NewMailEvery then isn't applied (restore says so; `dev-mail stop` first to change it).

shutdown: the end of a QA session: a navigation mode qa/navmode.ps1 switched put back first
(`navmode.ps1 -Mode restore` when its navmode-was-<serial>.txt is there; best effort, a failure is a warning, #3070),
`dev-mail stop`, `adb disconnect`, the recorded tunnel stopped (and confirmed gone), the VM stopped and confirmed
`stopped`. restore warns while such a file is there. Exits 1 if the tunnel port still listens afterwards (a tunnel
this script didn't open) or dev-mail didn't stop.

.PARAMETER Verb
install, capture, dev-mail, restore, shutdown, or keep-dev-mail (internal, started only by `dev-mail start`).

.PARAMETER Action
For dev-mail: start, stop or status. For capture: on, off or status. For install, the APK path may be given here instead of -Apk.

.PARAMETER Apk
The debug APK to install.

.PARAMETER Emulator
The name of an enabled entry in qa-emulators.json. Default: the first enabled one.

.PARAMETER NewMailEvery
dev-mail start and restore: a new message every this many seconds (1 to 86400).

.PARAMETER NoDevMail
restore: bring back the VM and the tunnel only.

.EXAMPLE
scripts/fleet/emu.ps1 install -Apk .worktrees/qa-artifacts/apk/<sha>.apk
Installs that debug APK on vm1, after checking it is app.mailcrane.debug and vm1 is an emulator.

.NOTES
For the tests only: EMU_ADB, EMU_AAPT2, EMU_HEAVY, EMU_CONFIG, EMU_STATE_DIR, EMU_PORT and
EMU_WAIT_SECONDS swap the tools, the config, the record's folder, the port and the start wait;
EMU_POLL_MS shortens the port polls and EMU_STOP_WAIT_SECONDS caps stop's waits for the port to close;
EMU_KEEPER_DELAY_MS makes the keeper wait before it reads start's record (the stop-during-start test);
EMU_SSH, EMU_SSH_CONFIG and EMU_FREE_MB swap ssh, its config and the memory reading (EMU_WAIT_SECONDS also
caps restore's waits and polls fast). They are
honoured only when EMU_TEST=1 is set too, and the script then prints a warning line. The overrides that name a
program, a file or a folder (all but EMU_PORT, EMU_WAIT_SECONDS, EMU_KEEPER_DELAY_MS, EMU_FREE_MB, EMU_POLL_MS and
EMU_STOP_WAIT_SECONDS) must also lie under the temp folder (%LOCALAPPDATA%\Temp, never TMP or TEMP) with no link on the way, or the run is refused (#1962, #2072).
#>
param(
    [Parameter(Mandatory, Position = 0)] [ValidateSet('install', 'capture', 'dev-mail', 'keep-dev-mail', 'restore', 'shutdown')] [string] $Verb,
    [Parameter(Position = 1)] [string] $Action,
    [string] $Apk,
    [string] $Emulator,
    [ValidateRange(1, 86400)] [int] $NewMailEvery,
    [switch] $NoDevMail
)
$ErrorActionPreference = 'Stop'

$DebugAppId = 'app.mailcrane.debug'
$Ports = 'IMAP 1993/1143, SMTP 1465/1587, JMAP 1443'

# Not Write-Error: under 'Stop' it throws instead of exiting 1.
# $script:onRefuse: a cleanup restore sets once it has opened something, run once before the exit.
function Exit-Refused([string] $Why) {
    [Console]::Error.WriteLine("emu: $Why")
    $hook = $script:onRefuse
    $script:onRefuse = $null
    if ($hook) { & $hook }
    exit 1
}

# The test overrides count only with EMU_TEST=1, and say so (#1950): otherwise a seat could point the
# script at another adb, config or device.
$testMode = $env:EMU_TEST -eq '1'
$overrideNames = @('EMU_ADB', 'EMU_AAPT2', 'EMU_HEAVY', 'EMU_CONFIG', 'EMU_STATE_DIR', 'EMU_PORT', 'EMU_WAIT_SECONDS', 'EMU_KEEPER_DELAY_MS', 'EMU_SSH', 'EMU_SSH_CONFIG', 'EMU_FREE_MB', 'EMU_CORE_DIR', 'EMU_TARGET_DIR', 'EMU_XTASK_RUN', 'EMU_POLL_MS', 'EMU_STOP_WAIT_SECONDS', 'EMU_TRUSTED_SRC', 'EMU_NAVMODE_SECONDS')
# A path override counts only under the temp folder, where the tests put their fakes (#1962): one variable can no
# longer point the script at any program. Resolved with GetFullPath and compared case-insensitively with a
# trailing separator, so C:\Temp2 isn't under C:\Temp.
$pathOverrideNames = @('EMU_ADB', 'EMU_AAPT2', 'EMU_HEAVY', 'EMU_CONFIG', 'EMU_STATE_DIR', 'EMU_SSH', 'EMU_SSH_CONFIG', 'EMU_CORE_DIR', 'EMU_TARGET_DIR', 'EMU_XTASK_RUN', 'EMU_TRUSTED_SRC')
# The root is the profile's own Temp folder, not GetTempPath(): TMP and TEMP sit in the same environment as EMU_ADB,
# so a caller could move the root to C:\ along with the override (#2072). No part of an override below the root may
# be a link (junction or symlink): GetFullPath doesn't resolve them, so one pointing elsewhere would pass.
if ($testMode) {
    if (-not [IO.Path]::IsPathRooted([Environment]::GetFolderPath('LocalApplicationData'))) { Exit-Refused "this account has no profile Temp folder (LocalApplicationData), so the test overrides are refused. Nothing was run." }
    $tempRoot = [IO.Path]::GetFullPath((Join-Path ([Environment]::GetFolderPath('LocalApplicationData')) 'Temp')).TrimEnd('\', '/') + '\'
    foreach ($n in $pathOverrideNames) {
        $v = [Environment]::GetEnvironmentVariable($n)
        if (-not $v) { continue }
        $full = $null
        try { $full = [IO.Path]::GetFullPath($v) } catch { }
        if (-not $full -or -not $full.StartsWith($tempRoot, [StringComparison]::OrdinalIgnoreCase)) {
            Exit-Refused "$n ($v) isn't under the temp folder ($tempRoot), so the test overrides are refused. Nothing was run."
        }
        $walk = $tempRoot.TrimEnd('\')
        foreach ($part in $full.Substring($tempRoot.Length).Split('\') | Where-Object { $_ }) {
            $walk = Join-Path $walk $part
            # Fails closed: a component that exists but can't be read is refused, only a missing one ends the walk.
            $attr = $null
            try { $attr = [IO.File]::GetAttributes($walk) }
            catch [IO.FileNotFoundException], [IO.DirectoryNotFoundException] { break }
            catch { Exit-Refused "$n ($v): can't read $walk ($($_.Exception.Message)), so the test overrides are refused. Nothing was run." }
            if ($attr -band [IO.FileAttributes]::ReparsePoint) {
                Exit-Refused "$n ($v) goes through a link ($walk) under the temp folder, so the test overrides are refused. Nothing was run."
            }
        }
    }
}
if ($testMode) {
    $set = @($overrideNames | Where-Object { [Environment]::GetEnvironmentVariable($_) })
    if ($set.Count -gt 0) { Write-Output "emu: WARNING: EMU_TEST=1, test overrides in use: $($set -join ', ')." }
}
function Get-Override([string] $Name) {
    if (-not $testMode) { return $null }
    $v = [Environment]::GetEnvironmentVariable($Name)
    if ($v) { return $v } else { return $null }
}

# adb: EMU_ADB (tests only), then platform-tools of the first SDK that has one (ANDROID_HOME, ANDROID_SDK_ROOT,
# %LOCALAPPDATA%\Android\Sdk; as for aapt2), then whatever PATH says (#2081).
function Find-Adb {
    $override = Get-Override 'EMU_ADB'
    if ($override) { return $override }
    $sdks = @($env:ANDROID_HOME, $env:ANDROID_SDK_ROOT)
    if ($env:LOCALAPPDATA) { $sdks += (Join-Path $env:LOCALAPPDATA 'Android\Sdk') }
    foreach ($sdk in $sdks) {
        if (-not $sdk) { continue }
        foreach ($n in 'adb.exe', 'adb') {
            $p = Join-Path (Join-Path $sdk 'platform-tools') $n
            if (Test-Path -LiteralPath $p -PathType Leaf) { return $p }
        }
    }
    return 'adb'
}
$adbExe = Find-Adb
# Where Find-Adb looked, for the messages when it found nothing runnable (#2083).
function Get-AdbLooked {
    $override = Get-Override 'EMU_ADB'
    if ($override) { return "EMU_ADB ($override)" }
    $sdks = @($env:ANDROID_HOME, $env:ANDROID_SDK_ROOT)
    if ($env:LOCALAPPDATA) { $sdks += (Join-Path $env:LOCALAPPDATA 'Android\Sdk') }
    $dirs = @($sdks | Where-Object { $_ } | ForEach-Object { Join-Path $_ 'platform-tools' })
    return "EMU_ADB (tests only, not set), platform-tools of ANDROID_HOME, ANDROID_SDK_ROOT and %LOCALAPPDATA%\Android\Sdk ($($dirs -join '; ')), then PATH"
}
# Whether the adb Find-Adb picked can run: a file for a path, a PATH entry for the bare name.
function Test-AdbRunnable {
    if ($adbExe -match '[\\/]') { return (Test-Path -LiteralPath $adbExe -PathType Leaf) }
    return [bool](Get-Command $adbExe -CommandType Application -ErrorAction SilentlyContinue)
}
# A verb that needs adb refuses without it, naming where it looked (#2083).
function Assert-AdbRunnable {
    if (-not (Test-AdbRunnable)) { Exit-Refused "adb not found or not runnable ($adbExe). Looked in: $(Get-AdbLooked). Set ANDROID_HOME or put platform-tools on PATH." }
}
$heavyScript = Get-Override 'EMU_HEAVY'
if (-not $heavyScript) { $heavyScript = Join-Path $PSScriptRoot 'heavy.ps1' }
$configPath = Get-Override 'EMU_CONFIG'
if (-not $configPath) { $configPath = Join-Path $PSScriptRoot 'qa-emulators.json' }
$port = 1993
$portOverride = Get-Override 'EMU_PORT'
if ($portOverride) { $port = [int]$portOverride }
$startWait = 600
# Test-only pacing: the port polls, the settle check of the built binaries, and stop's waits for the port to close.
$portPollMs = 500
if (Get-Override 'EMU_POLL_MS') { $portPollMs = [Math]::Max(10, [int](Get-Override 'EMU_POLL_MS')) }
$stopWait = $null
if (Get-Override 'EMU_STOP_WAIT_SECONDS') { $stopWait = [int](Get-Override 'EMU_STOP_WAIT_SECONDS') }
# shutdown's navmode.ps1 restore (#3070): ten read-backs QA_SETTLE_MS apart and a few adb calls fit well inside it.
$navWait = 90
if (Get-Override 'EMU_NAVMODE_SECONDS') { $navWait = [int](Get-Override 'EMU_NAVMODE_SECONDS') }
$waitOverride = Get-Override 'EMU_WAIT_SECONDS'
if ($waitOverride) { $startWait = [int]$waitOverride }
# restore and shutdown (#2011): the maintainer's ssh config names the key, so no command here names it.
$sshExe = Get-Override 'EMU_SSH'
if (-not $sshExe) { $sshExe = 'ssh' }
$sshConfig = Get-Override 'EMU_SSH_CONFIG'
if (-not $sshConfig) { $sshConfig = Join-Path $env:LOCALAPPDATA 'mailcrane\qa-ssh.conf' }
$VmHostAlias = 'qa-host'     # the VM host; its key runs only start, stop and status
$VmTunnelAlias = 'qa-vm'     # the VM itself, for the tunnel
$VmAdbPort = 5555            # adb inside the VM
$MinRestoreMB = 2048         # the 2 GB floor (#1971)
$vmWait = 300
$deviceWait = 180
$pollMs = 5000
if ($waitOverride) { $vmWait = $startWait; $deviceWait = $startWait; $pollMs = 200 }

$repoRoot = Split-Path (Split-Path $PSScriptRoot -Parent) -Parent
$fromTrustedCopy = Test-Path -LiteralPath (Join-Path $PSScriptRoot '.trusted-copy') -PathType Leaf
# Run from the trusted copy of scripts/fleet (#2594, start-fleet.ps1): its folder is no checkout, so the repository is
# the caller's, found from the working directory. The helpers (heavy.ps1, emu-guard.ps1, qa-emulators.json) stay the
# trusted copy's; dev-mail's source is the trusted source tree beside it (#2618), never the caller's checkout.
if ($fromTrustedCopy) {
    $old = $ErrorActionPreference
    $ErrorActionPreference = 'Continue'
    $top = "$(& git rev-parse --show-toplevel 2>$null)".Trim()
    $topOk = $LASTEXITCODE -eq 0
    $ErrorActionPreference = $old
    if (-not $topOk -or -not $top) { Exit-Refused "run emu.ps1 from inside a mailcrane checkout (its trusted copy finds the repository from the working directory)." }
    $repoRoot = $top -replace '/', '\'
}
# The trusted source tree (#2618, trusted-src.ps1): beside the trusted copy this script was run from, else beside the
# trusted folder start-fleet uses (MAILCRANE_TRUSTED_DIR or %LOCALAPPDATA%\mailcrane\fleet-trusted).
. (Join-Path $PSScriptRoot 'trusted-src.ps1')
$srcRoot = Get-Override 'EMU_TRUSTED_SRC'
if (-not $srcRoot) { $srcRoot = if ($fromTrustedCopy) { Get-TrustedSourceRoot (Split-Path (Split-Path $PSScriptRoot -Parent) -Parent) } else { Get-TrustedSourceRoot } }
$srcTree = Join-Path $srcRoot 'tree'
# The dev-mail binaries (#2020): cargo's workspace is the tree's core/, and its target folder the trusted one, never
# the seat's CARGO_TARGET_DIR (a branch's build writes there).
$coreDir = Get-Override 'EMU_CORE_DIR'
if (-not $coreDir) { $coreDir = Join-Path $srcTree 'core' }
$targetDir = Get-Override 'EMU_TARGET_DIR'
if (-not $targetDir) { $targetDir = Join-Path $srcRoot 'target' }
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
$tunnelPath = Join-Path $stateDir 'emu-tunnel.json'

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

# Drops the link this run made (adb disconnect), if it made one; the connection is never ours otherwise.
$script:connectedByUs = $false
$script:connectedSerial = $null
function Disconnect-Ours {
    if ($script:connectedByUs -and $script:connectedSerial) {
        # The link is shared by every seat (#1962 review): never drop a serial that a live keeper's record names,
        # whoever connected first. It is that keeper's (or its stop's) to drop.
        $rec = Read-State
        if ($rec -and "$($rec.serial)" -ceq $script:connectedSerial -and (Test-Keeper $rec) -ne 'no') {
            $script:connectedByUs = $false
            return
        }
        Invoke-Native $adbExe @('disconnect', $script:connectedSerial) | Out-Null
        $script:connectedByUs = $false
    }
}

# connect (remote only), get-state, then the qemu properties: before any other adb call (as qa-batch).
function Assert-Emulator($Entry) {
    $serial = Get-Serial $Entry
    if ($Entry.local -ne $true) {
        $c = Invoke-Native $adbExe @('connect', $serial)
        # adb says `connected to <serial>` for a new link and `already connected to <serial>` otherwise (#1962).
        if (@($c.Out -split "`n" | Where-Object { $_.Trim() -match '^connected to ' }).Count -gt 0) {
            $script:connectedByUs = $true
            $script:connectedSerial = $serial
        }
    }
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
    $script:onRefuse = { Disconnect-Ours }
    $serial = Assert-Emulator $Entry
    $res = Invoke-Adb $serial @('install', '-r', $Copy) -KeepErr
    $lines = @($res.Out -split "`n" | ForEach-Object { $_.Trim() } | Where-Object { $_ })
    if ($res.Code -eq 0 -and @($lines | Where-Object { $_ -ceq 'Success' }).Count -gt 0) {
        Write-Output "emu: installed $DebugAppId on $serial from $Full."
        Disconnect-Ours
        exit 0
    }
    $last = if ($lines.Count -gt 0) { $lines[-1] } else { '(no output)' }
    $why = "adb install failed on $serial (exit $($res.Code)): $last"
    if ($res.Out -match 'INSTALL_FAILED_UPDATE_INCOMPATIBLE|signatures do not match|INCONSISTENT_CERTIFICATES') {
        $why += " The installed $DebugAppId is signed with another key. This script never uninstalls: the QA seat clears it by hand."
    }
    Exit-Refused $why
}

# ---- capture (#2886)

# The flag file, relative to the app's private folder (run-as starts there).
$CaptureFlag = 'files/qa-capture'

function Invoke-Capture {
    if (@('on', 'off', 'status') -cnotcontains $Action) { Exit-Refused 'capture needs on, off or status.' }
    $entry = Resolve-Emulator
    # A refusal after the connect (a phone, a failed write) closes the link this run opened, as install does.
    $script:onRefuse = { Disconnect-Ours }
    $serial = Assert-Emulator $entry
    # Fixed argument lists: nothing the caller typed goes to the device.
    $runAs = @('shell', 'run-as', $DebugAppId)
    switch ($Action) {
        'on' {
            # files/ is made by the app's first run; a fixed mkdir first, so a fresh install works.
            $null = Invoke-Adb $serial ($runAs + @('mkdir', '-p', 'files')) -KeepErr
            $r = Invoke-Adb $serial ($runAs + @('touch', $CaptureFlag)) -KeepErr
            if ($r.Code -ne 0) { Exit-Refused "capture on failed on $serial (exit $($r.Code)): $($r.Out.Trim()). Is $DebugAppId installed as a debug build?" }
            # The app reads the file once, at a cold start.
            $s = Invoke-Adb $serial @('shell', 'am', 'force-stop', $DebugAppId) -KeepErr
            if ($s.Code -ne 0) { Exit-Refused "capture on: the flag file is written on $serial but the app was not stopped (am force-stop exit $($s.Code): $($s.Out.Trim())). It is not on until the app starts again: stop it by hand (or run capture on again)." }
            Write-Output "emu: capture on for $DebugAppId on $serial (app stopped; open it again). Run 'capture off' when done."
        }
        'off' {
            $r = Invoke-Adb $serial ($runAs + @('rm', '-f', $CaptureFlag)) -KeepErr
            if ($r.Code -ne 0) { Exit-Refused "capture off failed on $serial (exit $($r.Code)): $($r.Out.Trim())." }
            $s = Invoke-Adb $serial @('shell', 'am', 'force-stop', $DebugAppId) -KeepErr
            if ($s.Code -ne 0) { Exit-Refused "capture off: the flag file is gone on $serial but the app is still running (am force-stop exit $($s.Code): $($s.Out.Trim())), so its windows keep FLAG_SECURE off until it restarts. Stop it (am force-stop $DebugAppId) before relying on the protection." }
            Write-Output "emu: capture off for $DebugAppId on $serial (app stopped)."
        }
        'status' {
            $r = Invoke-Adb $serial ($runAs + @('ls', $CaptureFlag)) -KeepErr
            # Only a plain missing file is "off": run-as failing (app not installed, not debuggable) is an error.
            $state = if ($r.Code -eq 0) { 'on' } elseif ($r.Out -match 'No such file or directory') { 'off' } else { $null }
            if (-not $state) { Exit-Refused "can't read the capture flag on $serial (exit $($r.Code)): $($r.Out.Trim()). Is $DebugAppId installed as a debug build?" }
            Write-Output "emu: capture is $state for $DebugAppId on $serial."
        }
    }
    Disconnect-Ours
    exit 0
}

# ---- dev-mail

# dev-mail's port, or -Port's (the tunnel's local end).
function Test-PortOpen([int] $Port = $script:port) {
    $c = New-Object Net.Sockets.TcpClient
    try {
        $ar = $c.BeginConnect('127.0.0.1', $Port, $null, $null)
        if (-not $ar.AsyncWaitHandle.WaitOne(500)) { return $false }
        $c.EndConnect($ar)
        return $true
    } catch { return $false }
    finally { $c.Close() }
}

# Whether dev-mail's port (or -Port) is 'open', 'closed' or 'unknown' (#2650). 'closed' only on a refused connect:
# Test-PortOpen's timeout reads a live listener as closed when the machine is busy, so stop could return while the
# server still held the port. A connect that hasn't finished in $TimeoutMs, or fails another way, is 'unknown'.
# The SYN isn't retried (SIO_TCP_INITIAL_RTO, TCP_INITIAL_RTO_NO_SYN_RETRANSMISSIONS): Windows otherwise answers
# a refused loopback connect only after about 2 s of retries. Where the option is refused, the retries stay.
# Windows also refuses a connect to a live server whose accept backlog is full (#2650 self-review), so a refused
# connect is 'closed' only when no socket a 127.0.0.1 connect reaches listens on the port (Test-PortListener); one
# that does is 'open', and one WMI can't tell about is 'refused' (#2651 self-review), which Wait-PortClosed weighs
# on its own.
function Get-PortState([int] $Port = $script:port, [int] $TimeoutMs = 5000, $State = $null) {
    $c = New-Object Net.Sockets.TcpClient
    try {
        try { $null = $c.Client.IOControl([int]-1744830447, [byte[]](0xFF, 0xFF, 0xFE, 0), $null) } catch { }
        $ar = $c.BeginConnect('127.0.0.1', $Port, $null, $null)
        if (-not $ar.AsyncWaitHandle.WaitOne($TimeoutMs)) { return 'unknown' }
        $c.EndConnect($ar)
        return 'open'
    } catch {
        $e = $_.Exception
        while ($e -and -not ($e -is [Net.Sockets.SocketException])) { $e = $e.InnerException }
        if (-not ($e -and $e.SocketErrorCode -eq [Net.Sockets.SocketError]::ConnectionRefused)) { return 'unknown' }
    } finally { $c.Close() }
    switch (Test-PortListener $Port ([Math]::Max(1, [int][Math]::Ceiling($TimeoutMs / 1000))) $State) {
        'no' { return 'closed' }
        'yes' { return 'open' }
        default { return 'refused' }
    }
}

# The OperationTimeoutSec of a WMI call made while a port wait runs (#2740 review): what is left of the wait's
# deadline (at least 1 s, at most 10), so a hanging WMI can't run the wait far past it; 10 s outside a wait.
$script:wmiDeadline = $null
$script:portOrphan = $false
function Get-WmiTimeoutSec {
    if (-not $script:wmiDeadline) { return 10 }
    return [int][Math]::Max(1, [Math]::Min(10, [Math]::Ceiling(($script:wmiDeadline - [DateTime]::UtcNow).TotalSeconds)))
}
# Whether a socket a 127.0.0.1 connect reaches listens on $Port: 'yes', 'no', or 'unknown' when WMI fails or hasn't
# answered in $TimeoutSec (#2650 self-review; Test-Keeper meets the same). That is one on 127.0.0.1 or 0.0.0.0 (any
# owner: someone else's server still holds the port; ::ffff:127.0.0.1 is the same, #2651 self-review), or a
# dual-mode one on [::] (WMI shows it as '::'). WMI can't tell a dual-mode [::] from an IPv6-only one, so the owner decides
# (#2740): with a record ($State), such a row counts only when its owner is the recorded keeper or run or one of
# their descendants; an IPv6-only listener of another process doesn't hold dev-mail's port. With no record, every
# such row counts, as before. An owner WMI can't place makes the answer 'unknown'. A listener on [::1] or another
# address never counts. The query is Get-NetTCPConnection's own class, with a timeout: that cmdlet has none, and no
# listener is no rows, not an error.
function Test-PortListener([int] $Port, [int] $TimeoutSec = 5, $State = $null) {
    try {
        $ls = @(Get-CimInstance -Namespace root/StandardCimv2 -ClassName MSFT_NetTCPConnection -Filter "LocalPort = $Port AND State = 2" -OperationTimeoutSec $TimeoutSec -ErrorAction Stop |
            Where-Object { $_.LocalAddress -in '127.0.0.1', '0.0.0.0', '::', '::ffff:127.0.0.1' })
    } catch { $script:portWmiUnknown = $true; return 'unknown' }
    # A v4-mapped loopback listener is reached by any 127.0.0.1 connect: not ambiguous, any owner counts.
    if (@($ls | Where-Object { $_.LocalAddress -in '127.0.0.1', '0.0.0.0', '::ffff:127.0.0.1' }).Count -gt 0) { return 'yes' }
    $unknown = $false
    $ctx = @{}
    foreach ($row in $ls) {
        switch (Test-RecordedOwner $row.OwningProcess $State $ctx) {
            'yes' { return 'yes' }
            'orphan' { $unknown = $true; $script:portOrphan = $true }
            'unknown' { $unknown = $true }
        }
    }
    if ($unknown) { $script:portWmiUnknown = $true; return 'unknown' }
    return 'no'
}

# Whether process $Owner is the recorded keeper, the recorded run (heavy.ps1 and its children, or a direct run) or
# started by one of them: 'yes', 'no', or 'unknown' when WMI didn't answer. With no record, 'yes' (#2740). The
# keeper and the run are the live ones Test-Keeper and Get-HeavyRunIds vouch for (start time and command line, never
# the pid alone). The walk up the parent chain is bounded by creation times (#2740 review): a descendant is never
# older than the record's earliest start, so the first process older than that ends the walk with 'no' (an app
# started from Explorer reaches explorer.exe, which is older, long before userinit.exe is gone); a parent pid that
# now belongs to a newer process was reused and is read as gone; and a link to a recorded pid counts only when the
# child is not older than that process's start. A chain that ends in a gone parent after the record's start could
# be an orphan of the run (its keeper and heavy run were killed first): 'orphan' (Test-PortListener reads it as
# unknown and sets $script:portOrphan, so Wait-PortClosed never takes three refusals as closed), never 'no'.
function Test-RecordedOwner($Owner, $State, $Ctx = @{}) {
    if (-not $State) { return 'yes' }
    # The keeper and the run are looked up once per listener check ($Ctx), not once per row.
    if (-not $Ctx.ContainsKey('keeper')) {
        $Ctx.keeper = Test-Keeper $State
        $script:directUnknown = $false
        $ids = @(Get-HeavyRunIds $State)
        $Ctx.directUnknown = [bool]$script:directUnknown
        $runStart = if ($State.mode -eq 'direct') { $State.runStart } else { $State.heavyStart }
        $Ctx.floor = @{}
        foreach ($i in $ids) { if ($runStart) { $Ctx.floor[[int]$i] = [long]$runStart } }
        if ($Ctx.keeper -eq 'yes' -and $State.start) { $Ctx.floor[[int]$State.pid] = [long]$State.start }
        $starts = @(@($State.start, $State.heavyStart, $State.runStart) | Where-Object { $_ } | ForEach-Object { [long]$_ })
        $Ctx.min = if ($starts.Count -gt 0) { ($starts | Measure-Object -Minimum).Minimum } else { 0 }
    }
    if ($Ctx.keeper -eq 'unknown' -or $Ctx.directUnknown) { return 'unknown' }
    $floor = $Ctx.floor
    $p = [int]$Owner
    if ($floor.ContainsKey($p)) { return 'yes' }
    $tol = 10000
    $childBorn = $null
    for ($depth = 0; $depth -lt 8 -and $p -gt 0; $depth++) {
        if ($script:wmiDeadline -and [DateTime]::UtcNow -ge $script:wmiDeadline) { return 'unknown' }
        try { $w = Get-CimInstance Win32_Process -Filter "ProcessId = $p" -OperationTimeoutSec (Get-WmiTimeoutSec) -ErrorAction Stop } catch { return 'unknown' }
        if (-not $w) { if ($depth -eq 0) { return 'no' } else { return 'orphan' } }
        $born = if ($w.CreationDate) { $w.CreationDate.ToUniversalTime().Ticks } else { $null }
        if ($null -eq $born) { return 'unknown' }
        # A parent newer than its child holds a reused pid: the real parent is gone.
        if ($null -ne $childBorn -and $born -gt $childBorn) { return 'orphan' }
        # Older than every recorded start: not a descendant of the keeper or the run, nor are its ancestors.
        if ($Ctx.min -gt 0 -and $born -lt $Ctx.min - $tol) { return 'no' }
        $pp = [int]$w.ParentProcessId
        if ($floor.ContainsKey($pp) -and $born -ge $floor[$pp] - $tol) { return 'yes' }
        $childBorn = $born
        $p = $pp
    }
    # The walk ran out of steps (eight) without reaching an older process: not placed, never 'no'.
    return 'orphan'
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
# qa/navmode.ps1's saved original navigation mode for a serial (#3070): the file it writes under qa-artifacts, beside
# this script's state. A switched mode outlives the session, also across the VM's reboot, until it is put back.
function Get-NavModeFile([string] $Serial) {
    return (Join-Path (Join-Path $stateDir 'qa-artifacts') ('navmode-was-' + ($Serial -replace '[^A-Za-z0-9._-]', '_') + '.txt'))
}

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
            $p = Get-CimInstance Win32_Process -Filter "ProcessId = $([int]$Id)" -OperationTimeoutSec (Get-WmiTimeoutSec) -ErrorAction Stop
            if (-not $p) { return 'no' }
            if ($p.CommandLine -and $p.CommandLine -like $Like) { return 'yes' } else { return 'no' }
        } catch { if ($script:wmiDeadline -and [DateTime]::UtcNow -ge $script:wmiDeadline) { break }; Start-Sleep -Milliseconds 300 }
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
    if ($State -and $State.mode -eq 'direct') { return @(Get-DirectRunIds $State) }
    $script:directUnknown = $false
    if (-not $State -or -not $State.heavyPid) { return @() }
    # WMI not answering is not the run being gone: flagged like a direct run's, so callers keep the record (#2740 review).
    $rec = Test-Recorded $State.heavyPid $State.heavyStart '*heavy*'
    if ($rec -eq 'unknown') { $script:directUnknown = $true; return @() }
    if ($rec -ne 'yes') { return @() }
    $ids = @([int]$State.heavyPid)
    $kids = @()
    try { $kids = @(Get-CimInstance Win32_Process -Filter "ParentProcessId = $([int]$State.heavyPid)" -OperationTimeoutSec (Get-WmiTimeoutSec) -ErrorAction Stop) } catch { $script:directUnknown = $true; return @() }
    foreach ($k in $kids) {
        # A child older than the run has a parent id Windows gave out before: not this run's (heavy.ps1's
        # 1 ms tolerance).
        if ($k.CreationDate -and $k.CreationDate.ToUniversalTime().Ticks -ge [long]$State.heavyStart - 10000) { $ids += [int]$k.ProcessId }
    }
    return $ids
}
# A direct run (#2020), started by the keeper without heavy.ps1: the recorded xtask process (if it is still
# that one) and everything under it, each started after its parent. Empty when it is gone, or when WMI didn't
# answer: then $script:directUnknown is set, and callers refuse (keeping the record) instead of a partial kill
# that would leave dev-mail.exe on its port (#2029 review).
$script:directUnknown = $false
function Get-DirectRunIds($State) {
    $script:directUnknown = $false
    if (-not $State -or -not $State.runPid) { return @() }
    $rec = Test-Recorded $State.runPid $State.runStart '*xtask*'
    if ($rec -eq 'unknown') { $script:directUnknown = $true; return @() }
    if ($rec -ne 'yes') { return @() }
    $all = @()
    try { $all = @(Get-CimInstance Win32_Process -OperationTimeoutSec (Get-WmiTimeoutSec) -ErrorAction Stop) } catch { $script:directUnknown = $true; return @() }
    $ids = @([int]$State.runPid)
    $from = @{ ([int]$State.runPid) = [long]$State.runStart }
    $queue = [Collections.Generic.Queue[int]]::new()
    $queue.Enqueue([int]$State.runPid)
    while ($queue.Count -gt 0) {
        $parent = $queue.Dequeue()
        foreach ($k in @($all | Where-Object { [int]$_.ParentProcessId -eq $parent })) {
            if ($ids -contains [int]$k.ProcessId) { continue }
            if ($k.CreationDate -and $k.CreationDate.ToUniversalTime().Ticks -ge $from[$parent] - 10000) {
                $ids += [int]$k.ProcessId
                $from[[int]$k.ProcessId] = $k.CreationDate.ToUniversalTime().Ticks
                $queue.Enqueue([int]$k.ProcessId)
            }
        }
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
        Start-Sleep -Milliseconds $portPollMs
    }
    return 'timeout'
}

function Write-LogTail {
    if (Test-Path -LiteralPath $logPath) {
        [Console]::Error.WriteLine("emu: the last lines of $($logPath):")
        Get-Content -LiteralPath $logPath -Tail 20 -ErrorAction SilentlyContinue | ForEach-Object { [Console]::Error.WriteLine("  $_") }
    }
}

# What dev-mail start builds from (#2618): the trusted source tree, stamped with a commit that is origin/main or behind
# it (both are merged code; a tree stays usable between a merge and the next restart), its files exactly that
# commit's. The caller's checkout gives only the repository git answers for; nothing is read from it. Anything
# else refuses, with no fallback. Returns the commit, origin/main, the repository and its git directory.
function Assert-TrustedSource {
    $how = 'start-fleet.ps1 makes it from origin/main at each start and restart (restart this seat), and dev-mail never builds from the checkout instead. Nothing was started.'
    if (-not (Test-Path -LiteralPath $srcTree -PathType Container)) { Exit-Refused "dev-mail builds only from the trusted source tree, and there is none at $srcTree; $how" }
    $sha = Get-TrustedSourceStamp $srcTree
    if (-not $sha) { Exit-Refused "the trusted source tree $srcTree has no stamp ($TrustedSourceStamp naming its commit), so what it holds is unknown; $how" }
    $old = $ErrorActionPreference
    $ErrorActionPreference = 'Continue'
    # git by its full path from PATH, never one in the checkout (#2618 review, Get-TrustedGitExe).
    $git = $null
    try { $git = Get-TrustedGitExe (Get-Location).ProviderPath } catch { Exit-Refused "$($_.Exception.Message). Nothing was started." }
    try {
        $top = "$(& $git rev-parse --show-toplevel 2>$null)".Trim()
        $topOk = $LASTEXITCODE -eq 0 -and $top
        if ($topOk) {
            $repo = $top -replace '/', '\'
            $gitBad = $null
            try { $git = Get-TrustedGitExe $repo } catch { $gitBad = $_.Exception.Message }
            if ($gitBad) { Exit-Refused "$gitBad. Nothing was started." }
            $main = "$(& $git -C $repo rev-parse --verify --quiet 'refs/remotes/origin/main^{commit}' 2>$null)".Trim()
            $mainOk = $LASTEXITCODE -eq 0 -and $main
            $gitDir = "$(& $git -C $repo rev-parse --path-format=absolute --git-common-dir 2>$null)".Trim()
            if ($LASTEXITCODE -ne 0) { $gitDir = '' }
            $onMain = 1
            if ($mainOk) {
                if ($sha -ceq $main) { $onMain = 0 }
                else { $null = & $git -C $repo merge-base --is-ancestor $sha $main 2>$null; $onMain = $LASTEXITCODE }
            }
        }
    } finally { $ErrorActionPreference = $old }
    if (-not $topOk) { Exit-Refused "run emu.ps1 from inside a mailcrane checkout: the trusted source tree is checked against its origin/main. Nothing was started." }
    if (-not $mainOk) { Exit-Refused "this checkout ($repo) has no origin/main to check the trusted source tree against (git fetch origin). Nothing was started." }
    if ($onMain -ne 0) { Exit-Refused "the trusted source tree $srcTree is stamped $sha, which isn't origin/main ($main) or behind it; $how" }
    $bad = $null
    try { $bad = Test-TrustedSourceTree $repo $srcTree $sha } catch { $bad = $_.Exception.Message }
    if ($bad) { Exit-Refused "the trusted source tree $srcTree doesn't match its commit $($sha.Substring(0, 9)): $bad; $how" }
    # xtask keeps the dev CA in the git directory every checkout shares; without it, it would write one into the tree.
    if (-not $gitDir -or -not [IO.Path]::IsPathRooted($gitDir) -or -not (Test-Path -LiteralPath $gitDir -PathType Container)) {
        Exit-Refused "can't find this checkout's git directory (git rev-parse --path-format=absolute --git-common-dir gave '$gitDir'; git 2.31 or later is needed), where dev-mail keeps the CA every checkout shares. Nothing was started."
    }
    return [pscustomobject]@{ Sha = $sha; Main = $main; Repo = $repo; GitDir = $gitDir }
}

function Start-DevMail {
    $entry = Resolve-Emulator
    $script:onRefuse = { Disconnect-Ours }
    $serial = Assert-Emulator $entry
    Enter-StartLock
    $st = Read-State
    $alive = Test-Keeper $st
    if ($alive -eq 'unknown') { Exit-Refused "can't tell whether the recorded keeper (pid $($st.pid)) still runs (WMI didn't answer). Nothing was started." }
    if ($alive -eq 'yes') {
        # The keeper serves one emulator (--serial): another one gets no ports and no CA from it (#1962 review).
        if ("$($st.serial)" -cne $serial) {
            Exit-Refused "dev-mail's keeper (pid $($st.pid), started by $($st.seat)) serves $($st.serial), not $serial, so $serial would get no ports and no CA. Run 'emu.ps1 dev-mail stop' first, then start it for $serial."
        }
        # Its build may still be running (an earlier start that gave up): the ports only once they listen.
        $kp = Get-Process -Id ([int]$st.pid) -ErrorAction SilentlyContinue
        if ((Wait-Port $startWait $kp) -ne 'open') {
            Exit-Refused "dev-mail's keeper is running (pid $($st.pid), started by $($st.seat)), but port $port doesn't listen yet. Log: $logPath"
        }
        Write-Output "emu: dev-mail is already running (pid $($st.pid), started by $($st.seat)). Ports: $Ports."
        Disconnect-Ours   # a link this start made isn't recorded anywhere, so nothing else would drop it
        exit 0
    }
    # A keeper killed from outside leaves its direct run listening (no heavy.ps1 watchdog to stop it): stop it first.
    if ($st -and $st.mode -eq 'direct') {
        $left = @(Get-DirectRunIds $st)
        if ($script:directUnknown) { Exit-Refused "can't list the processes of the earlier direct dev-mail run (WMI didn't answer); the record is kept. Nothing was started. Try again." }
        foreach ($id in $left) { Stop-Process -Id $id -Force -ErrorAction SilentlyContinue }
        $null = Wait-PortClosed 10 $st
    }
    if (Test-PortOpen) { Exit-Refused "port $port is in use (another seat's dev-mail?). Nothing was started." }
    $src = Assert-TrustedSource
    $behind = if ($src.Sha -cne $src.Main) { " (origin/main has moved on to $($src.Main.Substring(0, 9)): the tree follows at the next start-fleet start or restart)" } else { '' }
    Write-Output "emu: dev-mail builds from the trusted source tree $srcTree at origin/main $($src.Sha)$behind, not from this checkout."
    $token = [guid]::NewGuid().ToString('N')
    $seat = if ($env:DEV_SYNC_SEAT) { $env:DEV_SYNC_SEAT } else { Split-Path -Leaf (Get-Location) }
    Write-State ([pscustomobject]@{ tokenHash = (Get-TokenHash $token); seat = $seat; serial = $serial; connectedByUs = $script:connectedByUs; created = [DateTime]::UtcNow.Ticks; sourceSha = $src.Sha; gitDir = $src.GitDir })
    $keeperArgs = @('-NoProfile', '-WindowStyle', 'Hidden', '-File', "`"$PSCommandPath`"", 'keep-dev-mail')
    if ($NewMailEvery) { $keeperArgs += @('-NewMailEvery', "$NewMailEvery") }
    $psExe = (Get-Process -Id $PID).Path
    $env:EMU_DEV_MAIL_TOKEN = $token
    try { $keeper = Start-Process -FilePath $psExe -ArgumentList $keeperArgs -WindowStyle Hidden -WorkingDirectory $src.Repo -PassThru }
    finally { Remove-Item Env:\EMU_DEV_MAIL_TOKEN -ErrorAction SilentlyContinue }
    # Read the handle now, so ExitCode is still there once it has exited.
    $null = $keeper.Handle
    # The keeper is up: the link stays for adb reverse, and stop drops it (its record says whether it's ours).
    $script:onRefuse = $null
    Write-Output "emu: dev-mail starting (keeper pid $($keeper.Id)); a first build in the trusted tree is a cold one and can take many minutes (up to $startWait s are waited for). Log: $logPath"
    $waited = Wait-Port $startWait $keeper
    if ($waited -eq 'open') {
        Write-Output "emu: dev-mail is up for $serial. Ports: $Ports."
        exit 0
    }
    if ($waited -eq 'exited') {
        $st = Read-State
        if ($st -and $st.tokenHash -eq (Get-TokenHash $token)) { Clear-State }
        Disconnect-Ours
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

# True once two reads find the port closed with no 'open' or 'unknown' read between them (#2650): a refused
# connect, never a timeout (Get-PortState). A refused connect WMI couldn't confirm ('refused') keeps that count as
# it is (#2651 self-review), and three refusals in a row count as closed even with WMI never answering, so a slow
# WMI can't fail a stop whose server is gone ($script:portClosedByRefusals says so). An 'open' or 'unknown' read
# starts both counts again. A count one read short at the deadline gets one more read. Each connect waits at most
# the time left (at least 250 ms), and so does the WMI query after a refused one (at least 1 s), so the wait ends
# near $Seconds (#2650 self-review). A full accept queue refuses connects too, so with a record ($State) the third
# refusal counts only when its keeper and run are gone; a live one starts the count again (#2740).
# $script:portConfirmedClosed says WMI confirmed 'closed' at least once.
function Wait-PortClosed([int] $Seconds, $Record = $null) {
    if ($null -ne $stopWait) { $Seconds = [Math]::Min($Seconds, $stopWait) }
    $deadline = [DateTime]::UtcNow.AddSeconds($Seconds)
    $script:wmiDeadline = $deadline
    try {
    $closedReads = 0
    $refusedReads = 0
    # Each wait says its own: stop makes two.
    $script:portConfirmedClosed = $false
    $script:portClosedByRefusals = $false
    do {
        $left = [int]($deadline - [DateTime]::UtcNow).TotalMilliseconds
        $script:portOrphan = $false
        $state = Get-PortState -TimeoutMs ([Math]::Min(5000, [Math]::Max(250, $left))) -State $Record
        if ($state -eq 'closed' -or $state -eq 'refused') {
            if ($state -eq 'closed') { $closedReads++ }
            $refusedReads++
            if ($state -eq 'closed') { $script:portConfirmedClosed = $true }
            if ($closedReads -ge 2) { return $true }
            if ($refusedReads -ge 3) {
                $script:directUnknown = $false
                if ($Record -and ($script:portOrphan -or (Test-Keeper $Record) -ne 'no' -or @(Get-HeavyRunIds $Record).Count -gt 0 -or $script:directUnknown)) {
                    $refusedReads = 0
                    $closedReads = 0
                } else { $script:portClosedByRefusals = $true; return $true }
            }
        } else { $closedReads = 0; $refusedReads = 0 }
        Start-Sleep -Milliseconds $portPollMs
    } while ([DateTime]::UtcNow -lt $deadline -or $closedReads -eq 1 -or $refusedReads -eq 2)
    return $false
    } finally { $script:wmiDeadline = $null }
}

# The link start made, from the record (also when its keeper was killed without stop): adb disconnect <serial>.
function Disconnect-Recorded($St) {
    if ($St -and $St.connectedByUs -eq $true -and "$($St.serial)" -match ':') {
        # Only tidying up (#2083): without adb it warns and stop carries on.
        if (-not (Test-AdbRunnable)) { Write-Output "emu: WARNING: adb not found or not runnable ($adbExe), so the link to $($St.serial) was not disconnected and is no longer tracked. Looked in: $(Get-AdbLooked). Run adb disconnect yourself."; return }
        Invoke-Native $adbExe @('disconnect', "$($St.serial)") | Out-Null
    }
}

function Stop-DevMail {
    Enter-StartLock
    $st = Read-State
    $alive = Test-Keeper $st
    if ($alive -eq 'unknown') { Exit-Refused "can't tell whether the recorded keeper (pid $($st.pid)) still runs (WMI didn't answer); the record is kept. Try again." }
    $run = @(Get-HeavyRunIds $st)
    # A keeper that is still alive is stopped first, and takes its direct run with it (its job object).
    if ($script:directUnknown -and $alive -ne 'yes') { Exit-Refused "can't list the processes of the dev-mail run (WMI didn't answer); the record is kept. Try again." }
    if ($alive -eq 'no' -and $run.Count -eq 0) {
        # Nothing of ours is left to stop, so the record goes; a port still open is someone else's server.
        Disconnect-Recorded $st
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
        # A direct run (#2020) has no heavy.ps1 watchdog: it is stopped here, with what it started.
        if ($st.mode -eq 'direct') { foreach ($h in $run) { Stop-Process -Id $h -Force -ErrorAction SilentlyContinue } }
        $closed = Wait-PortClosed 30 $st
    }
    # heavy stops its server when the keeper goes. If it hasn't, stop the keeper's own heavy run (recorded
    # pid and start time, and its relaunched child), never `heavy.ps1 -Cancel`, which would cancel this
    # seat's build or test instead.
    if (-not $closed) {
        $run = @(Get-HeavyRunIds $st)
        if ($run.Count -gt 0) {
            Write-Output "emu: port $port is still open; stopping the keeper's $(if ($st.mode -eq 'direct') { 'direct run' } else { 'heavy.ps1 run' }) (pid $($run -join ', '))."
            foreach ($h in $run) { Stop-Process -Id $h -Force -ErrorAction SilentlyContinue }
        }
        $closed = Wait-PortClosed 10 $st
    }
    if (-not $closed) {
        # Kept, so a retry can still reach the run while it lives.
        $why = if ($script:portWmiUnknown) { "it never refused two connects in a row with WMI saying nothing listens; WMI didn't always answer" } else { 'it never refused two connects in a row' }
        Exit-Refused "the keeper is stopped, but port $port may still be held ($why); the record is kept. heavy.ps1 -Status says whose server it is; run stop again once it is down."
    }
    Disconnect-Recorded $st
    Clear-State
    if ($script:portClosedByRefusals) {
        $wmi = if ($script:portConfirmedClosed) { 'WMI confirmed nothing listens there only once' } else { 'WMI never confirmed nothing listens there' }
        Write-Output "emu: WARNING: port $port refused three connects in a row, but $wmi; taken as closed."
    }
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
    if ($st -and $st.mode -eq 'direct') {
        # Outside the heavy slot (#2020): heavy.ps1 knows nothing of it, so the record is the answer.
        if (@(Get-DirectRunIds $st).Count -gt 0) { $server += "direct run: xtask dev-mail (pid $($st.runPid)), outside the heavy slot" }
    } else {
    foreach ($id in @(Get-HeavyRunIds $st)) {
        $server += @($r.Out -split "`n" | Where-Object { $_ -match 'server outside the slot:.*dev-mail' -and $_ -match "\(pid $id\)" })
    }
    }
    $open = Test-PortOpen
    $keeperLine = if ($alive) { "running (pid $($st.pid), started by $($st.seat))" } elseif ($keeper -eq 'unknown') { "unknown: WMI didn't answer (pid $($st.pid)); try again" } else { 'not running' }
    Write-Output "emu: keeper: $keeperLine"
    Write-Output "emu: $(if ($st -and $st.mode -eq 'direct') { 'run' } else { 'heavy.ps1 -Status' }): $(if ($server.Count -gt 0) { $server[0].Trim() } else { "no dev-mail server of this keeper's listed" })"
    Write-Output "emu: port ${port}: $(if ($open) { 'listening' } else { 'closed' })"
    if ($st -and $st.sourceSha) { Write-Output "emu: built from: the trusted source tree $srcTree at origin/main $($st.sourceSha)" }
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
    Write-State ([pscustomobject]@{ pid = $PID; start = $mine; seat = $st.seat; serial = $st.serial; connectedByUs = $st.connectedByUs; since = [DateTime]::UtcNow.Ticks; sourceSha = $st.sourceSha; gitDir = $st.gitDir })
    $devArgs = @('dev-mail')
    if ($NewMailEvery) { $devArgs += @('--new-mail-every', "$NewMailEvery") }
    # Only the checked device is set up (#1962): xtask's emulator step would otherwise restart every emulator adb lists.
    if ($st.serial) { $devArgs += @('--serial', "$($st.serial)") }
    New-Item -ItemType Directory -Force -Path $stateDir | Out-Null
    $fs = [IO.File]::Open($logPath, 'Create', 'Write', 'ReadWrite')
    $w = New-Object IO.StreamWriter($fs)
    $w.AutoFlush = $true
    $code = 1
    try {
        # A built, current dev-mail runs at once, outside the heavy slot (#2020); anything else is built in it.
        $why = ''
        $script:treeChanged = $false
        $xtaskExe = Get-FreshXtask ([ref]$why)
        $ran = $false
        if ($xtaskExe) {
            $directArgs = @('dev-mail', '--no-build') + @($devArgs | Select-Object -Skip 1)
            $w.WriteLine("emu: $([DateTime]::UtcNow.ToString('u')) keeper pid ${PID}: the dev-mail binaries are current ($why); running $xtaskExe $($directArgs -join ' ') outside the heavy slot")
            $started = [DateTime]::UtcNow
            $script:directFallback = $null
            $code = Invoke-KeeperRun $w $mine $st $true $xtaskExe $directArgs
            if ($script:treeChanged) {
                # Logged by Invoke-KeeperRun; nothing is built from a changed tree.
            } elseif ($script:directFallback) {
                # Cargo started compiling (a change the freshness check can't see), or there was no job object: the
                # build belongs in the slot, with its memory gate.
                $w.WriteLine("emu: $([DateTime]::UtcNow.ToString('u')) the direct run was stopped ($($script:directFallback)); building through heavy.ps1")
            } elseif ($code -ne 0 -and ([DateTime]::UtcNow - $started).TotalSeconds -lt 60 -and -not (Test-PortOpen)) {
                # It stopped within a minute with an error: a binary half-written or not runnable. The build, in the slot.
                $w.WriteLine("emu: $([DateTime]::UtcNow.ToString('u')) the direct run exited $code within a minute; building through heavy.ps1")
            } else { $ran = $true }
        } else {
            $w.WriteLine("emu: $([DateTime]::UtcNow.ToString('u')) keeper pid ${PID}: $why; building through heavy.ps1")
        }
        if (-not $ran -and -not $script:treeChanged) {
            # -Priority: QA's request goes ahead of queued dev jobs, never ahead of the one running (#2020).
            $code = Invoke-KeeperRun $w $mine $st $false $heavyScript (@('-Priority', 'cargo', 'xtask') + $devArgs)
        }
    } finally {
        $w.Dispose()
        $now = Read-State
        if ($now -and [int]$now.pid -eq $PID) { Clear-State }
    }
    exit $code
}

# One run of the server for the keeper: heavy.ps1 (it builds in the slot and runs the server outside it) or,
# $Direct, the xtask binary itself, as the keeper's child. Logs its output, records its pid and start time,
# and returns its exit code. A direct run is stopped with the keeper (Stop-DevMail does it) or, here, when
# the keeper ends in any way it can still run code.
function Invoke-KeeperRun($W, $Mine, $St, [bool] $Direct, [string] $File, [string[]] $RunArgs) {
    $job = [IntPtr]::Zero
    if ($Direct) {
        # The run lives in a job object that closes with this keeper, so a keeper killed from outside takes
        # xtask, cargo and the server with it, as heavy's watchdog does on the heavy path (#2029 review).
        $job = New-KillOnCloseJob
        if ($job -eq [IntPtr]::Zero) { $script:directFallback = 'no job object'; return 1 }
    }
    # The tree is checked again just before each run (#2618 review): start checked it, but the build comes later.
    $bad = $null
    try {
        if ((Get-TrustedSourceStamp $srcTree) -cne "$($St.sourceSha)") { $bad = "its stamp is no longer $($St.sourceSha)" }
        elseif (-not $St.gitDir) { $bad = 'no git directory is recorded' }
        else { $bad = Test-TrustedSourceTree "$($St.gitDir)" $srcTree "$($St.sourceSha)" }
    } catch { $bad = $_.Exception.Message }
    if ($bad) {
        $W.WriteLine("emu: $([DateTime]::UtcNow.ToString('u')) keeper pid ${PID}: the trusted source tree $srcTree changed since dev-mail start checked it ($bad), so nothing was built or run; run 'emu.ps1 dev-mail start' again")
        $script:directFallback = $null
        $script:treeChanged = $true
        return 1
    }
    $psi = New-Object Diagnostics.ProcessStartInfo
    if ($Direct) {
        $psi.FileName = $File
        $psi.Arguments = $RunArgs -join ' '
    } else {
        $psi.FileName = $psExeForHeavy
        $psi.Arguments = (@('-NoProfile', '-File', "`"$File`"") + $RunArgs) -join ' '
    }
    # In the trusted tree, with its own target (#2618): cargo reads that tree's .cargo and toolchain, not the seat's
    # checkout's. GIT_DIR is the caller's git directory, so xtask finds the CA folder every checkout shares.
    $psi.WorkingDirectory = $srcTree
    $psi.EnvironmentVariables['CARGO_TARGET_DIR'] = $targetDir
    if ($St.gitDir) { $psi.EnvironmentVariables['GIT_DIR'] = "$($St.gitDir)" }
    # Not through the compiler cache every seat's builds write to (#2618 review): a branch's build could put an entry
    # there that this build would take as its own. heavy.ps1 drops an sccache wrapper for the run.
    $psi.EnvironmentVariables['MAILCRANE_HEAVY_NO_SCCACHE'] = '1'
    $psi.UseShellExecute = $false
    $psi.CreateNoWindow = $true
    $psi.RedirectStandardOutput = $true
    $psi.RedirectStandardError = $true
    $code = 1
    $p = $null
    try {
        if (-not $Direct) { $W.WriteLine("emu: $([DateTime]::UtcNow.ToString('u')) keeper pid $PID runs heavy.ps1 $($RunArgs -join ' ')") }
        $p = [Diagnostics.Process]::Start($psi)
        if ($Direct -and -not [EmuDirectJob]::Assign($job, $p.Handle, $p.Id)) {
            try { $p.Kill() } catch { }
            $script:directFallback = 'could not put it in a job object'
            return 1
        }
        # Its pid and start time, so stop can find this run and status its server line.
        $rec = [ordered]@{ pid = $PID; start = $Mine; seat = $St.seat; serial = $St.serial; connectedByUs = $St.connectedByUs; since = [DateTime]::UtcNow.Ticks; sourceSha = $St.sourceSha; gitDir = $St.gitDir }
        if ($Direct) { $rec.mode = 'direct'; $rec.runPid = $p.Id; $rec.runStart = (Get-StartTicks $p.Id) }
        else { $rec.heavyPid = $p.Id; $rec.heavyStart = (Get-StartTicks $p.Id) }
        Write-State ([pscustomobject]$rec)
        # Both streams are logged line by line, and the job's processes are watched every 200 ms. The direct run is
        # for built binaries only: xtask runs `cargo run --quiet`, which prints no Compiling lines, so a rebuild it
        # starts (a deleted source, other features, a toolchain update) shows as a compiler or build script in the
        # job. It is stopped at the first one, and the build goes through heavy.ps1 (#2029 review).
        $outT = $p.StandardOutput.ReadLineAsync()
        $errT = $p.StandardError.ReadLineAsync()
        $compiling = $false
        while ($outT -or $errT) {
            $pending = [Threading.Tasks.Task[]]@(@($outT, $errT) | Where-Object { $_ })
            $i = [Threading.Tasks.Task]::WaitAny($pending, 200)
            if ($Direct -and (Test-JobCompiling $job)) { $compiling = $true; break }
            if ($i -lt 0) { continue }
            $done = $pending[$i]
            $isOut = [object]::ReferenceEquals($done, $outT)
            $line = $done.Result
            if ($null -eq $line) { if ($isOut) { $outT = $null } else { $errT = $null }; continue }
            $W.WriteLine($line)
            if ($isOut) { $outT = $p.StandardOutput.ReadLineAsync() } else { $errT = $p.StandardError.ReadLineAsync() }
        }
        if ($compiling) {
            [void][EmuDirectJob]::Terminate($job)
            $null = $p.WaitForExit(10000)
            $script:directFallback = 'cargo started a compiler or build script'
            $code = 1
        } else {
            $p.WaitForExit()
            $code = $p.ExitCode
        }
        $W.WriteLine("emu: $([DateTime]::UtcNow.ToString('u')) $(if ($Direct) { 'the direct run' } else { 'heavy.ps1' }) exited $code")
    } finally {
        if ($Direct -and $p -and -not $p.HasExited) { [void][EmuDirectJob]::Terminate($job) }
    }
    return $code
}

# ---- the direct run (#2020)

# A job object that kills what is in it when its last handle closes (the keeper's exit, however it ends).
# The handle, or [IntPtr]::Zero when there can't be one.
function New-KillOnCloseJob {
    if (-not ('EmuDirectJob' -as [type])) {
        try {
            Add-Type -ErrorAction Stop -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
public static class EmuDirectJob {
    [DllImport("kernel32.dll", SetLastError = true)] static extern IntPtr CreateJobObject(IntPtr attributes, string name);
    [DllImport("kernel32.dll", SetLastError = true)] static extern bool SetInformationJobObject(IntPtr job, int infoClass, IntPtr info, int length);
    [DllImport("kernel32.dll", SetLastError = true)] static extern bool AssignProcessToJobObject(IntPtr job, IntPtr process);
    [DllImport("kernel32.dll", SetLastError = true)] static extern bool TerminateJobObject(IntPtr job, uint code);
    // JOBOBJECT_EXTENDED_LIMIT_INFORMATION with only JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE (0x2000) set.
    public static IntPtr Create() {
        IntPtr job = CreateJobObject(IntPtr.Zero, null);
        if (job == IntPtr.Zero) return IntPtr.Zero;
        int size = IntPtr.Size == 8 ? 144 : 112;
        IntPtr info = Marshal.AllocHGlobal(size);
        try {
            for (int i = 0; i < size; i++) Marshal.WriteByte(info, i, 0);
            Marshal.WriteInt32(info, 16, 0x2000);
            if (!SetInformationJobObject(job, 9, info, size)) return IntPtr.Zero;
        } finally { Marshal.FreeHGlobal(info); }
        return job;
    }
    [DllImport("kernel32.dll", SetLastError = true)] static extern bool QueryInformationJobObject(IntPtr job, int infoClass, IntPtr info, int length, IntPtr returned);
    [DllImport("kernel32.dll", SetLastError = true)] static extern IntPtr OpenProcess(uint access, bool inherit, int id);
    [DllImport("kernel32.dll", SetLastError = true)] static extern bool CloseHandle(IntPtr handle);
    [DllImport("kernel32.dll", SetLastError = true, CharSet = CharSet.Unicode)] static extern bool QueryFullProcessImageName(IntPtr process, int flags, System.Text.StringBuilder name, ref int size);
    [DllImport("kernel32.dll", SetLastError = true)] static extern IntPtr CreateToolhelp32Snapshot(uint flags, uint pid);
    [DllImport("kernel32.dll", SetLastError = true, CharSet = CharSet.Unicode)] static extern bool Process32FirstW(IntPtr snap, ref ProcessEntry entry);
    [DllImport("kernel32.dll", SetLastError = true, CharSet = CharSet.Unicode)] static extern bool Process32NextW(IntPtr snap, ref ProcessEntry entry);
    [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
    struct ProcessEntry {
        public uint size, usage, pid; public IntPtr heap; public uint module, threads, parent; public int priority; public uint flags;
        [MarshalAs(UnmanagedType.ByValTStr, SizeConst = 260)] public string exe;
    }
    // Puts the process in the job, then every process already started under it (a child it spawned before
    // this call), so no child escapes in the gap between Start and Assign. False when the process isn't in.
    public static bool Assign(IntPtr job, IntPtr process, int pid) {
        if (!AssignProcessToJobObject(job, process)) return false;
        IntPtr snap = CreateToolhelp32Snapshot(2, 0);
        if (snap == IntPtr.Zero || snap == (IntPtr)(-1)) return true;
        try {
            var all = new System.Collections.Generic.List<uint[]>();
            var e = new ProcessEntry(); e.size = (uint)Marshal.SizeOf(typeof(ProcessEntry));
            for (bool ok = Process32FirstW(snap, ref e); ok; ok = Process32NextW(snap, ref e)) all.Add(new uint[] { e.pid, e.parent });
            var known = new System.Collections.Generic.HashSet<uint> { (uint)pid };
            for (bool grew = true; grew; ) {
                grew = false;
                foreach (var pp in all) {
                    if (known.Contains(pp[0]) || !known.Contains(pp[1])) continue;
                    known.Add(pp[0]); grew = true;
                    IntPtr h = OpenProcess(0x0500, false, (int)pp[0]); // SET_QUOTA | TERMINATE
                    if (h != IntPtr.Zero) { AssignProcessToJobObject(job, h); CloseHandle(h); }
                }
            }
        } finally { CloseHandle(snap); }
        return true;
    }
    public static bool Terminate(IntPtr job) { return TerminateJobObject(job, 1); }
    // The image names (no folder) of the processes in the job now.
    public static string[] Names(IntPtr job) {
        int slots = 1024;
        int size = 8 + slots * IntPtr.Size;
        IntPtr buffer = Marshal.AllocHGlobal(size);
        var names = new System.Collections.Generic.List<string>();
        try {
            if (!QueryInformationJobObject(job, 3, buffer, size, IntPtr.Zero)) return new string[0];
            int count = Marshal.ReadInt32(buffer, 4);
            for (int i = 0; i < count && i < slots; i++) {
                int id = (int)Marshal.ReadIntPtr(buffer, 8 + i * IntPtr.Size).ToInt64();
                IntPtr p = OpenProcess(0x1000, false, id); // QUERY_LIMITED_INFORMATION
                if (p == IntPtr.Zero) continue;
                try {
                    var sb = new System.Text.StringBuilder(1024); int len = sb.Capacity;
                    if (QueryFullProcessImageName(p, 0, sb, ref len)) names.Add(System.IO.Path.GetFileName(sb.ToString()));
                } finally { CloseHandle(p); }
            }
        } finally { Marshal.FreeHGlobal(buffer); }
        return names.ToArray();
    }
}
'@
        } catch { return [IntPtr]::Zero }
    }
    try { return [EmuDirectJob]::Create() } catch { return [IntPtr]::Zero }
}

# Whether a compiler or build script runs in the job: rustc, a build script (build_script_build-<hash>.exe),
# the linker, or the compiler cache wrapper. cargo, xtask and dev-mail itself are not.
function Test-JobCompiling([IntPtr] $Job) {
    try {
        foreach ($n in [EmuDirectJob]::Names($Job)) {
            if ($n -match '^(rustc|rustdoc|clippy-driver|sccache|link|lld-link|cl|cc|gcc|clang|ld)\.exe$' -or $n -match '^build[-_]script[-_]') { return $true }
        }
    } catch { }
    return $false
}

# Whether the xtask binary was built from this checkout: xtask bakes its manifest folder in at compile time
# (CARGO_MANIFEST_DIR, core/xtask), and a seat's target folder is shared by all its worktrees, so a binary
# built from a PR's worktree is newer than main's sources and would pass the time check (#2029 review).
function Test-BuiltHere([string] $XtaskExe) {
    try {
        $latin1 = [Text.Encoding]::GetEncoding(28591)
        $needle = $latin1.GetString([Text.Encoding]::UTF8.GetBytes((Join-Path $coreDir 'xtask')))
        $text = $latin1.GetString([IO.File]::ReadAllBytes($XtaskExe))
        return ($text.IndexOf($needle, [StringComparison]::OrdinalIgnoreCase) -ge 0)
    } catch { return $false }
}

# The newest write time under core/, except target folders and .git: every file cargo may rebuild xtask or
# dev-mail from (sources, Cargo.toml and Cargo.lock of each crate, build scripts and what they include). More
# than cargo reads, on purpose: a file touched but not changed only costs a build in the slot, while a missed
# input would run an old dev-mail. $null when core/ can't be read.
function Get-NewestInput {
    $newest = [DateTime]::MinValue
    $stack = [Collections.Generic.Stack[string]]::new()
    if (-not [IO.Directory]::Exists($coreDir)) { return $null }
    $stack.Push($coreDir)
    try {
        while ($stack.Count -gt 0) {
            $d = $stack.Pop()
            foreach ($f in [IO.Directory]::EnumerateFiles($d)) {
                $t = [IO.File]::GetLastWriteTimeUtc($f)
                if ($t -gt $newest) { $newest = $t }
            }
            foreach ($sub in [IO.Directory]::EnumerateDirectories($d)) {
                $leaf = Split-Path -Leaf $sub
                if ($leaf -ieq 'target' -or $leaf -ieq '.git') { continue }
                $stack.Push($sub)
            }
        }
    } catch { return $null }
    # What cargo also reads from outside core/: the alias, the toolchain pin. Beside core/, so a fake core
    # folder (the tests) has its own, and a fresh checkout's file times never fail them.
    $base = Split-Path -Parent $coreDir
    foreach ($extra in '.cargo\config.toml', 'rust-toolchain.toml', 'rust-toolchain', 'core\rust-toolchain.toml') {
        $f = Join-Path $base $extra
        if ([IO.File]::Exists($f)) { $t = [IO.File]::GetLastWriteTimeUtc($f); if ($t -gt $newest) { $newest = $t } }
    }
    return $newest
}

# The xtask binary to run directly, or $null with the reason in $Why: both binaries exist, each is newer than
# every input, and neither is being written (it opens for reading, and its size and time hold for half a second).
function Get-FreshXtask([ref] $Why) {
    $dir = Join-Path $targetDir 'debug'
    $xtask = Join-Path $dir 'xtask.exe'
    $devmail = Join-Path $dir 'dev-mail.exe'
    foreach ($f in $xtask, $devmail) {
        if (-not [IO.File]::Exists($f)) { $Why.Value = "$f is missing"; return $null }
    }
    $newest = Get-NewestInput
    if ($null -eq $newest) { $Why.Value = "the inputs under $coreDir can't be read"; return $null }
    foreach ($f in $xtask, $devmail) {
        if ([IO.File]::GetLastWriteTimeUtc($f) -lt $newest) { $Why.Value = "$f is older than the newest input ($($newest.ToString('u')))"; return $null }
    }
    if (-not (Test-BuiltHere $xtask)) { $Why.Value = "$xtask wasn't built from $coreDir (another checkout shares this target folder)"; return $null }
    $before = foreach ($f in $xtask, $devmail) { $i = New-Object IO.FileInfo $f; "$($i.Length)/$($i.LastWriteTimeUtc.Ticks)" }
    Start-Sleep -Milliseconds $portPollMs
    foreach ($f in $xtask, $devmail) {
        try { $fs = [IO.File]::Open($f, 'Open', 'Read', 'Read'); $fs.Dispose() }
        catch { $Why.Value = "$f is open for writing (a build is replacing it)"; return $null }
    }
    $after = foreach ($f in $xtask, $devmail) { $i = New-Object IO.FileInfo $f; "$($i.Length)/$($i.LastWriteTimeUtc.Ticks)" }
    if (($before -join '|') -ne ($after -join '|')) { $Why.Value = 'a build is replacing the binaries'; return $null }
    $Why.Value = "newer than every input under $coreDir"
    $run = Get-Override 'EMU_XTASK_RUN'
    if ($run) { return $run }
    return $xtask
}

# ---- restore and shutdown: the VM, the tunnel (and dev-mail) as one command (#2011)

# Available memory in MB, as heavy.ps1 reads it (free plus the standby cache), or $null when unknown.
function Get-AvailableMB {
    $o = Get-Override 'EMU_FREE_MB'
    if ($o) { return [int]$o }
    for ($try = 1; $try -le 3; $try++) {
        try {
            $perf = Get-CimInstance Win32_PerfFormattedData_PerfOS_Memory -ErrorAction Stop
            if ($perf -and [int]$perf.AvailableMBytes -gt 0) { return [int]$perf.AvailableMBytes }
        } catch { }
        if ($try -lt 3) { Start-Sleep -Milliseconds 500 }
    }
    try {
        $os = Get-CimInstance Win32_OperatingSystem -ErrorAction Stop
        if ($os -and [int]($os.FreePhysicalMemory / 1024) -gt 0) { return [int]($os.FreePhysicalMemory / 1024) }
    } catch { }
    return $null
}

function Invoke-Ssh([string[]] $SshArgs) {
    return (Invoke-Native $sshExe (@('-F', $sshConfig, '-o', 'BatchMode=yes', '-o', 'ConnectTimeout=15') + $SshArgs) -KeepErr)
}
# The VM's power state from the host's restricted `status`: 'running', 'stopped' or 'unknown'.
function Get-VmState {
    $r = Invoke-Ssh @($VmHostAlias, 'status')
    if ($r.Code -ne 0) { return 'unknown' }
    # Exactly one of the two words, so 'not running' or 'stopped (was running)' is never read as running.
    $out = "$($r.Out)"
    $stopped = $out -match '\bstopped\b|\bnot running\b'
    $running = ($out -replace '\bnot running\b', '') -match '\brunning\b'
    if ($running -and -not $stopped) { return 'running' }
    if ($stopped -and -not $running) { return 'stopped' }
    return 'unknown'
}
# Get-VmState, read again while it says 'unknown' (one ssh timeout under memory pressure is not a stopped VM).
function Get-VmStateRetry {
    for ($i = 0; $i -lt 3; $i++) {
        $v = Get-VmState
        if ($v -ne 'unknown') { return $v }
        if ($i -lt 2) { Start-Sleep -Milliseconds $pollMs }
    }
    return 'unknown'
}
function Wait-VmState([string] $Want, [int] $Seconds) {
    $deadline = [DateTime]::UtcNow.AddSeconds($Seconds)
    do {
        if ((Get-VmState) -eq $Want) { return $true }
        Start-Sleep -Milliseconds $pollMs
    } while ([DateTime]::UtcNow -lt $deadline)
    return ((Get-VmState) -eq $Want)
}

function Read-TunnelState {
    if (-not (Test-Path -LiteralPath $tunnelPath)) { return $null }
    try { return (Get-Content -Raw -LiteralPath $tunnelPath | ConvertFrom-Json) } catch { return $null }
}
# Stops the recorded tunnel, only if its pid, start time and command line (ssh) still match, and its
# children (a test's ssh is a .cmd). A pid Windows gave to another process is never touched.
function Stop-Tunnel([switch] $Soft) {
    $t = Read-TunnelState
    if (-not $t) { return $true }
    $ours = Test-Recorded $t.pid $t.start '*ssh*'
    # WMI didn't answer: the record is kept, so a retry can still stop that process (the dev-mail rule).
    if ($ours -eq 'unknown') {
        $why = "can't tell whether the recorded tunnel (pid $($t.pid)) still runs (WMI didn't answer); the record is kept. Try again."
        if ($Soft) { [Console]::Error.WriteLine("emu: $why"); return $false }
        Exit-Refused $why
    }
    if ($ours -eq 'yes') {
        $old = $ErrorActionPreference
        $ErrorActionPreference = 'Continue'
        & taskkill.exe /T /F /PID ([int]$t.pid) 2>&1 | Out-Null
        $ErrorActionPreference = $old
        $gone = $false
        for ($i = 0; $i -lt 20; $i++) {
            if ((Test-Recorded $t.pid $t.start '*ssh*') -eq 'no') { $gone = $true; break }
            Start-Sleep -Milliseconds 250
        }
        if (-not $gone) {
            $why = "the tunnel (pid $($t.pid)) didn't stop; the record is kept. Try again."
            if ($Soft) { [Console]::Error.WriteLine("emu: $why"); return $false }
            Exit-Refused $why
        }
        Write-Host "emu: tunnel: stopped (pid $($t.pid))."
    }
    Remove-Item -Force -LiteralPath $tunnelPath -ErrorAction SilentlyContinue
    return $true
}
# Opens the tunnel and waits for its local port, retrying while the VM's sshd comes up: its pid once the port
# listens, or $null. Prints nothing (the caller does), so the pid is its only output.
function Start-Tunnel([int] $Port, [int] $Seconds) {
    $deadline = [DateTime]::UtcNow.AddSeconds($Seconds)
    $sshArgs = @('-F', "`"$sshConfig`"", '-N', '-o', 'BatchMode=yes', '-o', 'ExitOnForwardFailure=yes', '-o', 'ServerAliveInterval=30',
        '-o', 'ServerAliveCountMax=3', '-L', "${Port}:127.0.0.1:$VmAdbPort", $VmTunnelAlias)
    do {
        $p = Start-Process -FilePath $sshExe -ArgumentList $sshArgs -WindowStyle Hidden -PassThru
        $null = $p.Handle
        New-Item -ItemType Directory -Force -Path $stateDir | Out-Null
        [IO.File]::WriteAllText($tunnelPath, (([pscustomobject]@{ pid = $p.Id; start = (Get-StartTicks $p.Id); port = $Port }) | ConvertTo-Json -Compress))
        $up = $false
        for ($i = 0; $i -lt 60 -and -not $p.HasExited; $i++) {
            if (Test-PortOpen $Port) { $up = $true; break }
            Start-Sleep -Milliseconds 500
        }
        if ($up) { return $p.Id }
        # ssh exited at once (ExitOnForwardFailure) because something took the port after the check: say so now.
        if ($p.HasExited -and (Test-PortOpen $Port)) {
            Stop-Tunnel | Out-Null
            Exit-Refused "port $Port is in use: something else took it while the tunnel was starting. Close that process and run restore again."
        }
        Stop-Tunnel | Out-Null
        Start-Sleep -Milliseconds $pollMs
    } while ([DateTime]::UtcNow -lt $deadline)
    return $null
}
function Open-Tunnel([int] $Port) {
    $id = Start-Tunnel $Port $vmWait
    if (-not $id) { Exit-Refused "the tunnel to the VM ($VmTunnelAlias) didn't open within $vmWait s." }
    Write-Output "emu: tunnel: open on 127.0.0.1:$Port (pid $id)."
}
function Wait-Device([string] $Serial, [int] $Seconds) {
    Assert-AdbRunnable
    $deadline = [DateTime]::UtcNow.AddSeconds($Seconds)
    # adb keeps a dropped TCP transport as offline and answers 'already connected' to a new connect, so
    # the old one goes first (a device that already answers is left connected).
    if (-not (Test-DeviceState $Serial)) { Invoke-Native $adbExe @('disconnect', $Serial) | Out-Null }
    do {
        Invoke-Native $adbExe @('connect', $Serial) | Out-Null
        if (Test-DeviceState $Serial) { return $true }
        Start-Sleep -Milliseconds $pollMs
    } while ([DateTime]::UtcNow -lt $deadline)
    return $false
}

# One restore or shutdown at a time. A second one doesn't wait (a wake-up would block for minutes): it
# exits 2 and the caller checks again on its next wake-up.
function Enter-RestoreLock {
    $sha = [Security.Cryptography.SHA256]::Create()
    $hash = -join ($sha.ComputeHash([Text.Encoding]::UTF8.GetBytes($tunnelPath.ToLowerInvariant())) | Select-Object -First 8 | ForEach-Object { $_.ToString('x2') })
    $script:restoreLock = New-Object Threading.Mutex($false, "Global\mailcrane-emu-restore-$hash")
    $got = $false
    try { $got = $script:restoreLock.WaitOne(0) }
    catch [Threading.AbandonedMutexException] { $got = $true }
    if (-not $got) {
        [Console]::Error.WriteLine('emu: another restore or shutdown is running; nothing was done. Check again on the next wake-up.')
        exit 2
    }
}

# The remote VM entry and the ssh config, or exit 1 before anything runs.
function Resolve-VmEntry {
    # QA's seat only (#2011): a dev seat's restore would start the VM outside rule 12, and its shutdown would
    # stop the VM and tunnel under a QA session. The seat is the one start-fleet sets in DEV_SYNC_SEAT.
    if ($env:DEV_SYNC_SEAT -notmatch '^(mailbot\.)?qa$') {
        Exit-Refused "restore and shutdown are for the QA seat only (DEV_SYNC_SEAT is '$($env:DEV_SYNC_SEAT)'). Nothing was done."
    }
    # The ssh aliases and the tunnel record are one VM's, not per entry.
    if ($Emulator) { Exit-Refused 'restore and shutdown take no -Emulator: they act on the one remote VM.' }
    $entry = Resolve-Emulator
    if ($entry.local -eq $true) { Exit-Refused "'$($entry.name)' is a local emulator: restore and shutdown are for the remote VM (start a local one inside heavy.ps1)." }
    if ($entry.host -and $entry.host -notin @('127.0.0.1', 'localhost')) { Exit-Refused "'$($entry.name)' isn't reached through the tunnel (host $($entry.host)): restore and shutdown are for the tunnelled VM." }
    if (-not (Test-Path -LiteralPath $sshConfig -PathType Leaf)) { Exit-Refused "no ssh config at $sshConfig (Host $VmHostAlias and Host $VmTunnelAlias); nothing was done." }
    return $entry
}

function Invoke-Restore {
    $entry = Resolve-VmEntry
    $serial = Get-Serial $entry
    $tport = [int]$entry.port
    Assert-AdbRunnable
    Enter-RestoreLock
    # The 2 GB floor (#1971): under it Claude Code kills background processes again, the tunnel first.
    $mb = Get-AvailableMB
    if ($null -ne $mb -and $mb -lt $MinRestoreMB) {
        [Console]::Error.WriteLine("emu: only $mb MB of memory is available, under the $MinRestoreMB MB floor: nothing was restarted. Wait for memory, run restore again, and post the reason in qa.")
        exit 3
    }
    # 1. The VM.
    $vm = Get-VmStateRetry
    $vmStarted = $false
    if ($vm -eq 'unknown') { Exit-Refused "can't read the VM's state (qa-host status failed or was unclear, 3 tries); nothing was touched. Run restore again." }
    if ($vm -eq 'running') { Write-Output 'emu: vm: already running.' }
    else {
        $r = Invoke-Ssh @($VmHostAlias, 'start')
        if (-not (Wait-VmState 'running' $vmWait)) {
            Exit-Refused "the VM didn't report running within $vmWait s (start exit $($r.Code): $($r.Out)). Nothing else was started."
        }
        $vmStarted = $true
        Write-Output 'emu: vm: started, running.'
    }
    # 2. The tunnel: ours and listening, or a new one. A tunnel from before the VM started ended at the
    # old VM's sshd, so it is replaced rather than waited on.
    $t = Read-TunnelState
    $rec = if ($t) { Test-Recorded $t.pid $t.start '*ssh*' } else { 'no' }
    if ($rec -eq 'unknown') { Exit-Refused "can't tell whether the recorded tunnel (pid $($t.pid)) still runs (WMI didn't answer); the record is kept. Run restore again." }
    $ours = $rec -eq 'yes'
    $fresh = $false
    if ($ours -and -not $vmStarted -and (Test-PortOpen $tport)) { Write-Output "emu: tunnel: already open on 127.0.0.1:$tport (pid $($t.pid))." }
    else {
        if ($ours) { $null = Stop-Tunnel }
        if (Test-PortOpen $tport) { Exit-Refused "port $tport listens, but not through a tunnel this script opened. Close that process (or the tunnel you opened by hand) and run restore again." }
        Open-Tunnel $tport
        $fresh = $true
        $script:onRefuse = { $null = Stop-Tunnel -Soft; Write-Output "emu: restore failed after opening the tunnel: it was closed again; the VM $(if ($vmStarted) { 'was started by this run and is left running' } else { 'was already running' })." }
    }
    # 3. The device: adb answers through the tunnel. A tunnel left from before the VM restarted can hold
    # the port with nothing behind it, so an old one is replaced once.
    if (-not (Wait-Device $serial $deviceWait)) {
        if ($fresh) { Exit-Refused "$serial didn't come up as an adb device within $deviceWait s." }
        Write-Output "emu: $serial doesn't answer through the old tunnel; opening a new one."
        $null = Stop-Tunnel
        Open-Tunnel $tport
        $script:onRefuse = { $null = Stop-Tunnel -Soft; Write-Output "emu: restore failed after opening the tunnel: it was closed again; the VM $(if ($vmStarted) { 'was started by this run and is left running' } else { 'was already running' })." }
        if (-not (Wait-Device $serial $deviceWait)) { Exit-Refused "$serial didn't come up as an adb device within $deviceWait s." }
    }
    $null = Assert-Emulator $entry
    Write-Output "emu: device: $serial is up and is an emulator."
    $script:onRefuse = $null
    # 4. dev-mail, through its own verb (one keeper, the device check, its own lock).
    if (-not $NoDevMail) {
        $dmArgs = @('-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', $PSCommandPath, 'dev-mail', 'start', '-Emulator', $entry.name)
        if ($NewMailEvery) { $dmArgs += @('-NewMailEvery', "$NewMailEvery") }
        $wasRunning = (Test-Keeper (Read-State)) -eq 'yes'
        & $psExeForHeavy @dmArgs
        if ($LASTEXITCODE -ne 0) { Exit-Refused 'the VM and the tunnel are up, but dev-mail did not start (above).' }
        if ($NewMailEvery -and $wasRunning) {
            Write-Output "emu: dev-mail was already running and keeps its own interval: -NewMailEvery $NewMailEvery was not applied (run dev-mail stop, then restore again)."
        }
    }
    if (Test-Path -LiteralPath (Get-NavModeFile $serial)) {
        Write-Output "emu: WARNING: navmode.ps1 saved an original navigation mode for $serial that was never put back: the device may still be in the switched mode. Run qa/navmode.ps1 -Mode restore (shutdown runs it too)."
    }
    Write-Output "emu: restored: VM running, tunnel open, $serial ready$(if (-not $NoDevMail) { ', dev-mail up' })."
    exit 0
}

function Invoke-Shutdown {
    $entry = Resolve-VmEntry
    $serial = Get-Serial $entry
    Enter-RestoreLock
    # A navigation mode navmode.ps1 switched (#3070) is put back first, while the device still answers (dev-mail's stop
    # drops the adb link too): best effort, a failure is a warning and doesn't change the exit code. Its saved file and
    # adb are this script's, so both agree. It runs as a child with a deadline ($navWait s), its output in files: a
    # wedged device that hangs an adb call can't hold the VM up or the lock, and a stderr line can't throw here.
    $navFile = Get-NavModeFile $serial
    if (Test-Path -LiteralPath $navFile) {
        $navKeep = @{ QA_NAVMODE_STATE_DIR = $env:QA_NAVMODE_STATE_DIR; QA_ADB = $env:QA_ADB }
        $navLogs = @([IO.Path]::GetTempFileName(), [IO.Path]::GetTempFileName())
        $navCode = 'none'
        try {
            $env:QA_NAVMODE_STATE_DIR = Split-Path $navFile -Parent
            $env:QA_ADB = $adbExe
            $np = Start-Process -FilePath $psExeForHeavy -PassThru -WindowStyle Hidden -RedirectStandardOutput $navLogs[0] -RedirectStandardError $navLogs[1] `
                -ArgumentList @('-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', ('"' + (Join-Path $PSScriptRoot 'qa/navmode.ps1') + '"'), '-Mode', 'restore', '-Serial', $serial)
            $null = $np.Handle
            if ($np.WaitForExit($navWait * 1000)) { $np.WaitForExit(); $navCode = $np.ExitCode }
            else {
                # Only the child this call started, and what it started (its adb call): by its own id.
                $null = Invoke-Native 'taskkill.exe' @('/T', '/F', '/PID', "$($np.Id)")
                $navCode = "none: stopped after $navWait s"
            }
            foreach ($log in $navLogs) {
                foreach ($line in @(Get-Content -LiteralPath $log -ErrorAction SilentlyContinue)) { if ("$line".Trim()) { Write-Output "$line" } }
            }
        } catch { Write-Output "emu: navmode.ps1 could not run: $($_.Exception.Message)" }
        finally {
            foreach ($k in $navKeep.Keys) { [Environment]::SetEnvironmentVariable($k, $navKeep[$k]) }
            foreach ($log in $navLogs) { Remove-Item -Force -LiteralPath $log -ErrorAction SilentlyContinue }
        }
        if ("$navCode" -ne '0') { Write-Output "emu: WARNING: the navigation mode was not put back (navmode.ps1 exit $navCode); the next session should run qa/navmode.ps1 -Mode restore, then -Mode show." }
    }
    # dev-mail next, through its own verb, but only one QA (or restore) started: a dev seat's keeper is
    # still serving that seat's test. Its keeper and server would otherwise outlive the session and hold the
    # memory the floor protects.
    $st = Read-State
    $dmSkipped = $null
    $dmFailed = $false
    if ($st -and $st.seat -and "$($st.seat)" -notmatch '^(mailbot\.)?qa$' -and (Test-Keeper $st) -ne 'no') {
        $dmSkipped = "$($st.seat)"
        Write-Output "emu: dev-mail was started by $dmSkipped, not QA: left running."
    } else {
        & $psExeForHeavy -NoProfile -ExecutionPolicy Bypass -File $PSCommandPath dev-mail stop -Emulator $entry.name
        $dmFailed = $LASTEXITCODE -ne 0
    }
    # A missing or failing adb only costs this step (#2081): the tunnel and the VM still go, and the exit is 1.
    $adbFailed = $false
    $adbNote = "adb disconnected ($adbExe)"
    try {
        $d = Invoke-Native $adbExe @('disconnect', $serial)
        # A non-zero exit is not a failure: adb says so for a link that is already gone ("no such device").
        if ($d.Code -ne 0) { $adbNote = "adb disconnect ($adbExe) exited $($d.Code)"; Write-Output "emu: WARNING: $adbNote`: $($d.Out)" }
    } catch {
        $adbFailed = $true
        Write-Output "emu: WARNING: adb not found or not runnable ($adbExe): $($_.Exception.Message). Set ANDROID_HOME or put platform-tools on PATH. Carrying on with the tunnel and the VM."
    }
    # A tunnel that won't stop doesn't keep the VM up overnight: note it, stop the VM, exit 1 at the end.
    $tunnelOk = Stop-Tunnel -Soft
    $tport = [int]$entry.port
    $portOpen = Test-PortOpen $tport
    $vm = Get-VmStateRetry
    if ($vm -ne 'stopped') {
        $r = Invoke-Ssh @($VmHostAlias, 'stop')
        if (-not (Wait-VmState 'stopped' $vmWait)) { Exit-Refused "the VM didn't report stopped within $vmWait s (stop exit $($r.Code): $($r.Out)). Check it again." }
    }
    if (-not $tunnelOk) { Exit-Refused 'the VM is stopped, but the tunnel was not closed (above). Try shutdown again.' }
    if ($portOpen) { Exit-Refused "the VM is stopped, but port $tport still listens: not a tunnel this script opened (one opened by hand?). Close it yourself." }
    if ($dmFailed) { Exit-Refused 'the VM is stopped and the tunnel closed, but dev-mail did not stop (above).' }
    if ($adbFailed) { Exit-Refused 'the VM is stopped and the tunnel closed, but adb disconnect failed (above): run adb disconnect yourself.' }
    $dmNote = if ($dmSkipped) { "dev-mail left running (started by $dmSkipped)" } else { 'dev-mail stopped' }
    Write-Output "emu: shut down: $dmNote, $adbNote, tunnel closed, VM stopped."
    exit 0
}

$psExeForHeavy = (Get-Process -Id $PID).Path

switch ($Verb) {
    'restore' { Invoke-Restore }
    'shutdown' { Invoke-Shutdown }
    'install' { Invoke-Install }
    'capture' { Invoke-Capture }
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
