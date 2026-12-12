<#
.SYNOPSIS
Wake-gate (#2014): a seat's first step on every wake-up. Prints one line, `NO CHANGE` or `CHANGED: <what>`,
so a seat with nothing new goes straight back to sleep instead of re-reading the board, the PRs and the bus.

.DESCRIPTION
Wake-ups that found nothing cost about 4.5M tokens a day (review 29 a day, QA 21, the lead 13, dev1 6, at
56-88k each). This script is the cheap check: it reads, without a model turn,

- the board tasks the seat cares about (the lead and coach: every task; any other seat: its own);
- the open `fleet` PRs it cares about, each with its head, draft state, labels and check states (review: the
  ready ones; QA: those labelled `needs-qa`; a dev seat: those whose body says `Owner: mailbot.<seat>`; every
  other seat: all of them);
- the seat's direct messages (a `dev_wake` is one) with an id above the last one it saw.

It hashes the first two and compares them with the state file left by the previous run, per seat, in
%LOCALAPPDATA%\mailcrane\wake-gate-<seat>.json. The state it saves is what it observed at that moment, never
a later re-read, so a change that lands between the check and the sleep differs from the saved state and the
next wake reports it (the tricky input in #2014).

CHANGED when: there is no state file (a first run, or a seat that has just restarted), the board hash moved,
the PR hash moved, a new direct message arrived, -Woken is given (the wake came from a message or a lead
wake, not the timer: it always counts), or anything can't be read (gh or the bus failing is a wake, never a
silent sleep). On CHANGED the state is saved; on an unreadable source it is not, so the next run still
compares with the last good one. The line is under 200 bytes. Exit code 0 either way.

Test hooks: MAILCRANE_WAKE_DIR moves the state file; WAKE_GATE_GH is a script that stands in for `gh`;
WAKE_GATE_BUS is a script called with the bus path (`tasks` or `messages`) and the seat, printing its JSON.
The bus is read over HTTP with the seat's key from $env:SYNAPSE_KEY_MAILCRANE (X-Dev-Key), as the Synapse
client does.

.PARAMETER Seat
The seat name: `review`, `qa`, `lead`, `dev1`, `mailbot.dev1`, ... A bare name gets the `mailbot.` prefix on the bus.

.PARAMETER Woken
The wake was a message or a lead wake, not the timer: print CHANGED whatever the state says.

.EXAMPLE
scripts/fleet/wake-gate.ps1 -Seat review
NO CHANGE
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory)] [string] $Seat,
    [switch] $Woken
)

$bare = ($Seat -replace '^mailbot\.', '').ToLowerInvariant()
if ($bare -notmatch '^[a-z0-9][a-z0-9_-]*$') { Write-Output 'CHANGED: bad seat name'; exit 0 }
$full = "mailbot.$bare"
$dir = if ($env:MAILCRANE_WAKE_DIR) { $env:MAILCRANE_WAKE_DIR } else { Join-Path $env:LOCALAPPDATA 'mailcrane' }
$statePath = Join-Path $dir "wake-gate-$bare.json"

function Get-Sha([string] $Text) {
    $sha = [Security.Cryptography.SHA256]::Create()
    try { return ([BitConverter]::ToString($sha.ComputeHash([Text.Encoding]::UTF8.GetBytes($Text))) -replace '-', '').ToLowerInvariant() }
    finally { $sha.Dispose() }
}

# The number in a bus message id (`msg-17` -> 17), or $null for an id of another shape.
function Get-MsgNumber($Id) {
    $s = "$Id" -replace '^msg-', ''
    if ($s -match '^\d{1,15}$') { return [long]$s }
    return $null
}

function Read-Bus([string] $What) {
    if ($env:WAKE_GATE_BUS) {
        $out = & $env:WAKE_GATE_BUS $What $full
        if ($LASTEXITCODE -ne 0) { throw 'bus script failed' }
        return ($out -join "`n") | ConvertFrom-Json
    }
    $configPath = Join-Path $(if ($env:SYNAPSE_HOME) { $env:SYNAPSE_HOME } else { Join-Path $env:USERPROFILE '.synapse' }) 'synapse.config.json'
    $port = 4560; $hostName = '127.0.0.1'
    try {
        $c = Get-Content -Raw -LiteralPath $configPath | ConvertFrom-Json
        if ($c.server.port) { $port = [int]$c.server.port }
        if ($c.server.host) { $hostName = "$($c.server.host)" }
    } catch { }
    # The key goes in a header over plain http: only to this machine.
    if ($hostName -notin '127.0.0.1', 'localhost', '::1') { throw 'bus host is not loopback' }
    $query = if ($What -eq 'tasks') { 'tasks' } else { "messages?channel=direct&limit=50&developer=$([uri]::EscapeDataString($full))" }
    $headers = @{ 'X-Dev-Key' = "$env:SYNAPSE_KEY_MAILCRANE"; 'X-Dev-Project' = 'mailcrane' }
    return Invoke-RestMethod -Uri "http://${hostName}:$port/api/$query" -Headers $headers -TimeoutSec 5 -ErrorAction Stop
}

function Read-Gh {
    $ghArgs = @('pr', 'list', '--label', 'fleet', '--state', 'open', '--limit', '100', '--json', 'number,isDraft,headRefOid,labels,body,statusCheckRollup')
    if ($env:WAKE_GATE_GH) { $out = & $env:WAKE_GATE_GH @ghArgs } else { $out = & gh @ghArgs 2>$null }
    if ($LASTEXITCODE -ne 0) { return $null }
    return ($out -join "`n") | ConvertFrom-Json
}

function Out-Line([string] $Text) {
    # Under 200 bytes: everything here is ASCII, so characters are bytes.
    if ($Text.Length -gt 190) { $Text = $Text.Substring(0, 187) + '...' }
    Write-Output $Text
}

$why = [Collections.Generic.List[string]]::new()
$unreadable = $false

# Board tasks.
$boardLines = @()
try {
    $t = Read-Bus 'tasks'
    $mine = @($t.tasks | Where-Object { $bare -in 'lead', 'coach' -or "$($_.owner)" -in $full, $bare })
    $boardLines = @($mine | ForEach-Object { "$($_.id)|$($_.status)|$($_.owner)|$($_.title)" } | Sort-Object)
} catch { $unreadable = $true; $why.Add('bus unreadable') }

# Direct messages above the cursor.
$maxDm = $null; $newDms = 0
$state = $null
if (Test-Path -LiteralPath $statePath) { try { $state = Get-Content -Raw -LiteralPath $statePath | ConvertFrom-Json } catch { $state = $null } }
if (-not $unreadable) {
    try {
        $m = Read-Bus 'messages'
        $ids = @($m.messages | Where-Object { "$($_.sender)" -ne $full } | ForEach-Object { Get-MsgNumber $_.id } | Where-Object { $null -ne $_ })
        if ($ids.Count -gt 0) { $maxDm = ($ids | Measure-Object -Maximum).Maximum }
        if ($state -and $null -ne $state.dm -and $null -ne $maxDm) { $newDms = @($ids | Where-Object { $_ -gt [long]$state.dm }).Count }
    } catch { $unreadable = $true; $why.Add('bus unreadable') }
}

# PRs.
$prLines = @()
$prs = Read-Gh
if ($null -eq $prs) { $unreadable = $true; $why.Add('gh unreadable') }
else {
    $mineOnly = $bare -match '^dev\d*$'
    foreach ($p in @($prs)) {
        $labels = @($p.labels | ForEach-Object { $_.name })
        if ($bare -eq 'review' -and $p.isDraft) { continue }
        if ($bare -eq 'qa' -and 'needs-qa' -notin $labels) { continue }
        if ($mineOnly -and "$($p.body)" -notmatch "(?m)^\s*\**Owner:?\**\s*\**$([regex]::Escape($full))(?![\w.-])") { continue }
        $checks = @($p.statusCheckRollup | ForEach-Object {
                $n = if ($_.name) { $_.name } else { $_.context }
                $s = if ($_.conclusion) { $_.conclusion } elseif ($_.state) { $_.state } else { $_.status }
                "$n=$s"
            } | Sort-Object)
        $prLines += "#$($p.number)|$($p.headRefOid)|$($p.isDraft)|$((($labels | Sort-Object) -join ','))|$($checks -join ',')"
    }
    $prLines = @($prLines | Sort-Object)
}

$boardHash = Get-Sha ($boardLines -join "`n")
$prHash = Get-Sha ($prLines -join "`n")

if (-not $unreadable) {
    if (-not $state) { $why.Add('no saved state') }
    else {
        if ("$($state.board)" -ne $boardHash) { $why.Add('board') }
        if ("$($state.prs)" -ne $prHash) {
            $old = @("$($state.prHeads)" -split ',' | Where-Object { $_ })
            $now = @($prLines | ForEach-Object { ($_ -split '\|')[0, 1] -join ':' })
            $changed = @($now | Where-Object { $_ -notin $old } | ForEach-Object { ($_ -split ':')[0] })
            $gone = @($old | ForEach-Object { ($_ -split ':')[0] } | Where-Object { $_ -notin @($now | ForEach-Object { ($_ -split ':')[0] }) })
            $why.Add($(if ($changed.Count -gt 0) { 'PR ' + (($changed | Select-Object -First 5) -join ' ') } elseif ($gone.Count -gt 0) { 'PR closed ' + (($gone | Select-Object -First 5) -join ' ') } else { 'PR checks or labels' }))
        }
        if ($newDms -gt 0) { $why.Add("$newDms new DM") }
    }
    if ($Woken -and $why.Count -eq 0) { $why.Add('woken by a message') }
    # Save what was observed now (not a later re-read), so a change after this point shows up next time.
    try {
        New-Item -ItemType Directory -Force $dir | Out-Null
        $heads = @($prLines | ForEach-Object { ($_ -split '\|')[0, 1] -join ':' }) -join ','
        $obj = [ordered]@{ board = $boardHash; prs = $prHash; prHeads = $heads; dm = $(if ($null -ne $maxDm) { $maxDm } elseif ($state -and $null -ne $state.dm) { $state.dm } else { 0 }); at = [datetime]::UtcNow.ToString('o') }
        Set-Content -LiteralPath $statePath -Encoding utf8 -Value ($obj | ConvertTo-Json -Compress)
    } catch { }
}

if ($why.Count -eq 0) { Write-Output 'NO CHANGE' } else { Out-Line ('CHANGED: ' + ($why -join ', ')) }
exit 0
