<#
.SYNOPSIS
Checks the Synapse bus and restarts it once when it's down (#883). pr-sweep.ps1 runs it every sweep.

.DESCRIPTION
On 29 Nov the bus stopped at about 08:00 and nothing noticed until a wake failed. Its log has no
timestamps and no crash line, and Windows logged no crash or low-memory event, so something most likely
killed node.exe from outside. This script:

1. asks the bus's /api/health (2 s timeout; the host and port come from <SYNAPSE_HOME>/synapse.config.json);
2. when that fails, asks again after MAILCRANE_BUS_RECHECK_SECONDS (default 10), so a deliberate restart
   in progress isn't raced;
3. when it's still down, writes a snapshot to its log so the next outage names a suspect: every running
   node.exe and claude process (pid, parent, start time, command line, with anything that looks like a
   key, token, secret or password replaced by a short SHA-256), and the last 20 lines of bus.log;
4. restarts it once per outage (`node <SYNAPSE_HOME>/app/bin/synapse.mjs start --background`) and waits up
   to MAILCRANE_BUS_WAIT_SECONDS (default 30) for health. A second sweep in the same outage doesn't
   restart it again; it reports DOWN, for the lead to act on.

It prints one line starting "BUS:", and on a restart the line for the lead to post in `alerts`. Every check
that finds a problem is logged with UTC timestamps in %LOCALAPPDATA%\mailcrane\bus-watchdog.log, and the
latest state is kept in bus-watchdog.json next to it.

Exit code: 0 up, 1 it was down and is up again after a restart (post the alert), 2 down.

For the tests: MAILCRANE_BUS_HEALTH_SCRIPT and MAILCRANE_BUS_START_SCRIPT swap the health check and the
start command for scripts (the health script prints the health JSON and exits 0 when up), and
MAILCRANE_BUS_DIR moves the log and state file.

.EXAMPLE
scripts/fleet/bus-watchdog.ps1
#>
[CmdletBinding()]
param(
    # For the tests: print this text as the snapshot would write it (credentials hashed), and stop.
    [string] $ProtectOnly
)

$home_ = if ($env:SYNAPSE_HOME) { $env:SYNAPSE_HOME } else { Join-Path $env:USERPROFILE '.synapse' }
$dir = if ($env:MAILCRANE_BUS_DIR) { $env:MAILCRANE_BUS_DIR } else { Join-Path $env:LOCALAPPDATA 'mailcrane' }
New-Item -ItemType Directory -Force $dir | Out-Null
$logPath = Join-Path $dir 'bus-watchdog.log'
$statePath = Join-Path $dir 'bus-watchdog.json'
$recheck = if ($env:MAILCRANE_BUS_RECHECK_SECONDS) { [double]$env:MAILCRANE_BUS_RECHECK_SECONDS } else { 10 }
$waitUp = if ($env:MAILCRANE_BUS_WAIT_SECONDS) { [double]$env:MAILCRANE_BUS_WAIT_SECONDS } else { 30 }

function Get-Now { [datetime]::UtcNow }
function Format-Utc([datetime] $At) { $At.ToUniversalTime().ToString('yyyy-MM-ddTHH:mm:ssZ') }
function Write-Log([string[]] $Lines) {
    $stamp = Format-Utc (Get-Now)
    Add-Content -LiteralPath $logPath -Encoding utf8 -Value ($Lines | ForEach-Object { "$stamp $_" })
}

function Get-HealthUrl {
    $port = 4560
    $hostName = '127.0.0.1'
    try {
        $config = Get-Content -Raw -LiteralPath (Join-Path $home_ 'synapse.config.json') | ConvertFrom-Json
        if ($config.server.port) { $port = [int]$config.server.port }
        if ($config.server.host) { $hostName = "$($config.server.host)" }
    } catch {
        # The defaults are Synapse's own.
    }
    return "http://${hostName}:$port/api/health"
}

# The health answer, or $null when the bus doesn't answer as healthy.
function Get-Health {
    if ($env:MAILCRANE_BUS_HEALTH_SCRIPT) {
        $out = & $env:MAILCRANE_BUS_HEALTH_SCRIPT
        if ($LASTEXITCODE -ne 0) { return $null }
        try { $h = ($out -join "`n") | ConvertFrom-Json } catch { return $null }
    } else {
        try { $h = Invoke-RestMethod -Uri (Get-HealthUrl) -TimeoutSec 2 -ErrorAction Stop } catch { return $null }
    }
    if ("$($h.status)" -ne 'healthy') { return $null }
    return $h
}

# Anything that looks like a credential in a command line becomes a short hash: enough to tell two runs
# apart, nothing to reuse (AGENTS.md §4).
function Protect-CommandLine([string] $Text) {
    $sha = [Security.Cryptography.SHA256]::Create()
    $hash = { param($v) 'sha256:' + (($sha.ComputeHash([Text.Encoding]::UTF8.GetBytes($v))[0..3] | ForEach-Object { $_.ToString('x2') }) -join '') }
    # A value after a word that names a credential (--token x, PASSWORD=x, Bearer x).
    $named = '(?i)((?:key|token|secret|password|passwd|pat|bearer)[\w-]*\s*[=:\s]\s*)("[^"]*"|\S+)'
    $out = [regex]::Replace("$Text", $named, { param($m) $m.Groups[1].Value + (& $hash $m.Groups[2].Value) })
    # Bare token shapes with no such word before them: the same list as the /admin data's TOKEN (#858).
    $shapes = '\b(?:gh[pousr]_[A-Za-z0-9]{20,}|github_pat_[A-Za-z0-9_]{20,}|sk-[A-Za-z0-9_-]{20,}' +
        '|xox[abprs]-[A-Za-z0-9-]{10,}|AKIA[0-9A-Z]{16}|AIza[0-9A-Za-z_-]{35})'
    return [regex]::Replace($out, $shapes, { param($m) & $hash $m.Value })
}

if ($PSBoundParameters.ContainsKey('ProtectOnly')) {
    Write-Output (Protect-CommandLine $ProtectOnly)
    exit 0
}

function Get-Snapshot {
    $lines = @('snapshot: node.exe and claude processes (pid, parent, started, command line)')
    try {
        $procs = @(Get-CimInstance Win32_Process -ErrorAction Stop |
                Where-Object { $_.Name -in 'node.exe', 'claude.exe', 'claude' -or "$($_.CommandLine)" -match '(?i)\bclaude\b' })
        foreach ($p in ($procs | Sort-Object CreationDate)) {
            $started = if ($p.CreationDate) { Format-Utc $p.CreationDate } else { '?' }
            $lines += "  pid $($p.ProcessId) parent $($p.ParentProcessId) started $started $($p.Name): $(Protect-CommandLine "$($p.CommandLine)")"
        }
        if ($procs.Count -eq 0) { $lines += '  (none)' }
    } catch {
        $lines += "  (couldn't list processes: $($_.Exception.Message))"
    }
    $busLog = Join-Path $home_ 'data/bus.log'
    $lines += 'snapshot: the last 20 lines of bus.log'
    if (Test-Path -LiteralPath $busLog) {
        $lines += @(Get-Content -LiteralPath $busLog -Tail 20 | ForEach-Object { "  $_" })
    } else {
        $lines += "  (no $busLog)"
    }
    return $lines
}

function Read-State {
    if (-not (Test-Path -LiteralPath $statePath)) { return $null }
    try { return Get-Content -Raw -LiteralPath $statePath | ConvertFrom-Json } catch { return $null }
}
function Save-State([hashtable] $State) {
    $State | ConvertTo-Json | Set-Content -LiteralPath $statePath -Encoding utf8
}

function Start-Bus {
    if ($env:MAILCRANE_BUS_START_SCRIPT) {
        $out = & $env:MAILCRANE_BUS_START_SCRIPT 2>&1
    } else {
        $out = & node (Join-Path $home_ 'app/bin/synapse.mjs') start --background 2>&1
    }
    return [pscustomobject]@{ Code = $LASTEXITCODE; Out = (@($out | ForEach-Object { "$_" }) -join ' ') }
}

$state = Read-State
$health = Get-Health
if (-not $health) {
    Start-Sleep -Milliseconds ([int]($recheck * 1000))
    $health = Get-Health
}

if ($health) {
    $up = [TimeSpan]::FromSeconds([double]"$($health.busUptime)")
    Write-Output ("BUS: up (pid {0}, up {1}h{2:00}m)" -f $health.pid, [int][math]::Floor($up.TotalHours), $up.Minutes)
    if ($state -and $state.status -ne 'up') { Write-Log "up again (pid $($health.pid)), without a restart from here" }
    Save-State @{ status = 'up'; checkedAt = (Format-Utc (Get-Now)); pid = $health.pid; downSince = $null; lastRestartAt = $state.lastRestartAt }
    exit 0
}

# Down. Once per outage: a restart already tried since it went down isn't tried again.
$downSince = if ($state -and $state.status -ne 'up' -and $state.downSince) { "$($state.downSince)" } else { Format-Utc (Get-Now) }
$tried = $state -and $state.status -ne 'up' -and $state.lastRestartAt -and ("$($state.lastRestartAt)" -ge $downSince)
if ($tried) {
    Write-Output "BUS: DOWN since $downSince; the watchdog's restart at $($state.lastRestartAt) didn't hold. Start it by hand: node ~/.synapse/app/bin/synapse.mjs start --background, and check $logPath."
    Save-State @{ status = 'down'; checkedAt = (Format-Utc (Get-Now)); downSince = $downSince; lastRestartAt = $state.lastRestartAt }
    exit 2
}

Write-Log (@("down (no healthy answer from /api/health twice, $recheck s apart); restarting it once") + (Get-Snapshot))
$restartAt = Format-Utc (Get-Now)
$start = Start-Bus
Write-Log "start --background exited $($start.Code): $($start.Out)"
$deadline = (Get-Now).AddSeconds($waitUp)
do {
    $health = Get-Health
    if ($health) { break }
    Start-Sleep -Seconds 1
} while ((Get-Now) -lt $deadline)

if ($health) {
    Write-Log "up again after the restart (pid $($health.pid))"
    Save-State @{ status = 'up'; checkedAt = (Format-Utc (Get-Now)); pid = $health.pid; downSince = $null; lastRestartAt = $restartAt }
    Write-Output "BUS: RESTARTED at $restartAt (it was down; now pid $($health.pid)). Snapshot in $logPath."
    Write-Output "alerts: the Synapse bus was down (found at $downSince) and bus-watchdog restarted it at $restartAt; the process snapshot is in $logPath (#883)."
    exit 1
}
Write-Log "still down $waitUp s after the restart"
Save-State @{ status = 'down'; checkedAt = (Format-Utc (Get-Now)); downSince = $downSince; lastRestartAt = $restartAt }
Write-Output "BUS: DOWN since $downSince; restart at $restartAt didn't bring it up ($($start.Out)). See $logPath."
exit 2
