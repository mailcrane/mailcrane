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

For the lead and coach it also reads the open issues (number, labels, updatedAt: a new or relabelled issue, a
maintainer comment) and the latest `main` ci.yml run (id, status, conclusion: a red main).

It hashes these and compares them with the COMMITTED state, per seat, in
%LOCALAPPDATA%\mailcrane\wake-gate-<seat>.json. Each run writes what it observed at that moment (never a later
re-read) to wake-gate-<seat>.pending.json; the committed state only moves when the wake-up finishes and calls
`wake-gate.ps1 -Seat <seat> -Commit`, which promotes the pending observation. A wake-up that is killed or
rate-limited before its commit therefore sees the same change again on the next run. A change that lands
between the check and the commit differs from the committed state too and is reported next time (#2014).
start-fleet deletes both files when it starts a seat, so a restarted seat's first check is CHANGED.

CHANGED when: there is no committed state (a first run, or a seat that has just restarted), the board hash
moved, the PR hash moved, (lead and coach) the issue or main CI hash moved, a new direct message addressed to
this seat arrived (broadcasts and messages to the base `mailbot` name are not counted), -Woken is given (the
wake came from a message or a lead wake, not the timer: it always counts), or anything can't be read (gh or
the bus failing is a wake, never a silent sleep). On an unreadable source nothing is written, so the next run
still compares with the last good observation. The line is under 200 bytes. Exit code 0 either way.

Test hooks: MAILCRANE_WAKE_DIR moves the state file; WAKE_GATE_GH is a script that stands in for `gh`;
WAKE_GATE_BUS is a script called with the bus path (`tasks` or `messages`) and the seat, printing its JSON.
The bus is read over HTTP with the seat's key (X-Dev-Key), found as the Synapse client does: the variable the
registry binds (default SYNAPSE_KEY_MAILCRANE) from the environment, else from <SYNAPSE_HOME>/.env (#2051). The
key is never printed or stored. A missing key is `bus unreadable`. It is sent only after the same proof of bus
(shared/bus-proof.cjs in the Synapse install): the process on the port must answer a fresh nonce with an HMAC under the install's bus secret. A failed proof is `bus
unreadable` and the key is never sent.

.PARAMETER Seat
The seat name: `review`, `qa`, `lead`, `dev1`, `mailbot.dev1`, ... A bare name gets the `mailbot.` prefix on the bus.

.PARAMETER Woken
The wake was a message or a lead wake, not the timer: print CHANGED whatever the state says.

.PARAMETER Commit
The wake-up is done: promote the pending observation to the committed state. Prints `COMMITTED` (or
`NOTHING PENDING`). Call it as the last step of a wake-up.

.EXAMPLE
scripts/fleet/wake-gate.ps1 -Seat review
NO CHANGE
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory)] [string] $Seat,
    [switch] $Woken,
    [switch] $Commit
)

$bare = ($Seat -replace '^mailbot\.', '').ToLowerInvariant()
if ($bare -notmatch '^[a-z0-9][a-z0-9_-]*$') { Write-Output 'CHANGED: bad seat name'; exit 0 }
$full = "mailbot.$bare"
$dir = if ($env:MAILCRANE_WAKE_DIR) { $env:MAILCRANE_WAKE_DIR } else { Join-Path $env:LOCALAPPDATA 'mailcrane' }
$statePath = Join-Path $dir "wake-gate-$bare.json"
$pendingPath = Join-Path $dir "wake-gate-$bare.pending.json"

if ($Commit) {
    try {
        if (Test-Path -LiteralPath $pendingPath) {
            Move-Item -LiteralPath $pendingPath -Destination $statePath -Force -ErrorAction Stop
            Write-Output 'COMMITTED'
        } else { Write-Output 'NOTHING PENDING' }
    } catch { Write-Output 'COMMIT FAILED' }
    exit 0
}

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

# Proof of bus, as shared/bus-proof.cjs proveBus does it: the process on the port must answer a fresh nonce with
# HMAC-SHA256(secret, "synapse-bus-proof-v1\n<nonce>\n<pid>\n<instance>"), the secret being the install's
# <home>/data/bus-secret. No key is sent here.
function Test-BusProof([string] $BaseUrl, [string] $SynapseHome) {
    $file = Get-Item -LiteralPath (Join-Path $SynapseHome 'data\bus-secret') -Force -ErrorAction Stop
    if ($file.PSIsContainer -or ($file.Attributes -band [IO.FileAttributes]::ReparsePoint)) { return $false }
    $secret = (Get-Content -Raw -LiteralPath $file.FullName).Trim()
    if ($secret -notmatch '^[0-9a-f]{64}$') { return $false }
    $bytes = New-Object byte[] 32
    $rng = [Security.Cryptography.RandomNumberGenerator]::Create()
    try { $rng.GetBytes($bytes) } finally { $rng.Dispose() }
    $nonce = ([BitConverter]::ToString($bytes) -replace '-', '').ToLowerInvariant()
    $r = Invoke-RestMethod -Uri "$BaseUrl/api/bus-proof?nonce=$nonce" -TimeoutSec 5 -ErrorAction Stop
    if (-not $r -or "$($r.proof)" -notmatch '^[0-9a-f]{64}$' -or "$($r.pid)" -notmatch '^\d{1,10}$' -or -not "$($r.instance)" -or "$($r.instance)".Length -gt 64) { return $false }
    $h = New-Object Security.Cryptography.HMACSHA256 (, [Text.Encoding]::UTF8.GetBytes($secret))
    try { $want = ([BitConverter]::ToString($h.ComputeHash([Text.Encoding]::UTF8.GetBytes("synapse-bus-proof-v1`n$nonce`n$($r.pid)`n$($r.instance)"))) -replace '-', '').ToLowerInvariant() }
    finally { $h.Dispose() }
    $got = "$($r.proof)"
    $diff = 0
    for ($i = 0; $i -lt 64; $i++) { $diff = $diff -bor ([int][char]$want[$i] -bxor [int][char]$got[$i]) }
    return ($diff -eq 0)
}

# The seat's bus key, found as the Synapse client does (app/client/index.js): the variable the registry binds for the
# project (projects.json: the seat base's roster keyEnv, else the project's, else SYNAPSE_KEY_MAILCRANE), taken from the
# environment, else from the KEY=value lines of <home>/.env. An environment value wins over the file. The value is only
# returned to the caller's header: never printed, logged or stored. $null when there is none.
function Get-BusKey([string] $SynapseHome) {
    $name = 'SYNAPSE_KEY_MAILCRANE'
    try {
        $reg = Get-Content -Raw -LiteralPath (Join-Path $SynapseHome 'projects.json') -ErrorAction Stop | ConvertFrom-Json
        $proj = $reg.projects.mailcrane
        $cand = $null
        if ($proj) {
            $baseDev = ($full -split '\.')[0]
            $own = $proj.roster.$baseDev
            $cand = if ($own -and "$($own.keyEnv)") { "$($own.keyEnv)" } else { "$($proj.keyEnv)" }
        }
        if ($cand -cmatch '^[A-Z_][A-Z0-9_]*$') { $name = $cand }
    } catch { }
    $fromEnv = [Environment]::GetEnvironmentVariable($name)
    if ($fromEnv -and $fromEnv.Trim()) { return $fromEnv.Trim() }
    try { $text = Get-Content -Raw -LiteralPath (Join-Path $SynapseHome '.env') -ErrorAction Stop } catch { return $null }
    $found = $null
    foreach ($raw in ("$text" -split '\r?\n')) {
        $line = $raw.Trim().TrimStart([char]0xFEFF).Trim()
        if (-not $line -or $line.StartsWith('#')) { continue }
        $m = [regex]::Match($line, '^(?:export\s+)?([A-Za-z_][A-Za-z0-9_]*)\s*=\s*(.*)$')
        if (-not $m.Success -or $m.Groups[1].Value -cne $name) { continue }
        $v = $m.Groups[2].Value.Trim()
        if ($v.Length -ge 2 -and (($v.StartsWith('"') -and $v.EndsWith('"')) -or ($v.StartsWith("'") -and $v.EndsWith("'")))) { $v = $v.Substring(1, $v.Length - 2) }
        if ($null -eq $found) { $found = $v }   # the first line wins, as the client sets a variable only while it is unset
    }
    if ($found) { return $found }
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
    $synapseHome = if ($env:SYNAPSE_HOME) { $env:SYNAPSE_HOME } else { Join-Path $env:USERPROFILE '.synapse' }
    if (-not (Test-BusProof "http://${hostName}:$port" $synapseHome)) { throw 'bus proof failed' }
    $query = if ($What -eq 'tasks') { 'tasks' } else { "messages?channel=direct&limit=50&developer=$([uri]::EscapeDataString($full))" }
    $key = Get-BusKey $synapseHome
    if (-not $key) { throw 'no bus key' }
    $headers = @{ 'X-Dev-Key' = $key; 'X-Dev-Project' = 'mailcrane' }
    return Invoke-RestMethod -Uri "http://${hostName}:$port/api/$query" -Headers $headers -TimeoutSec 5 -ErrorAction Stop
}

function Read-Gh([string[]] $ghArgs) {
    if ($env:WAKE_GATE_GH) { $out = & $env:WAKE_GATE_GH @ghArgs } else { $out = & gh @ghArgs 2>$null }
    if ($LASTEXITCODE -ne 0) { return $null }
    return ($out -join "`n") | ConvertFrom-Json
}

function Out-Line([string] $Text) {
    # Under 200 bytes: everything here is ASCII, so characters are bytes.
    if ($Text.Length -gt 190) { $Text = $Text.Substring(0, 187) + '...' }
    Write-Output $Text
}

# An older pending observation must not be promoted by a -Commit that follows an unreadable run.
Remove-Item -LiteralPath $pendingPath -Force -ErrorAction SilentlyContinue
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
        $ids = @($m.messages | Where-Object { "$($_.channel)" -eq 'direct' -and "$($_.to)" -eq $full -and "$($_.sender)" -ne $full } | ForEach-Object { Get-MsgNumber $_.id } | Where-Object { $null -ne $_ })
        if ($ids.Count -gt 0) { $maxDm = ($ids | Measure-Object -Maximum).Maximum }
        if ($state -and $null -ne $state.dm -and $null -ne $maxDm) { $newDms = @($ids | Where-Object { $_ -gt [long]$state.dm }).Count }
    } catch { $unreadable = $true; $why.Add('bus unreadable') }
}

# PRs.
$prLines = @()
$prs = Read-Gh @('pr', 'list', '--label', 'fleet', '--state', 'open', '--limit', '100', '--json', 'number,isDraft,headRefOid,labels,body,statusCheckRollup')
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

# Lead and coach: open issues (a new or relabelled one; a maintainer comment bumps updatedAt) and main's latest CI run.
$issueLines = @(); $ciLines = @()
if ($bare -in 'lead', 'coach') {
    $issues = Read-Gh @('issue', 'list', '--state', 'open', '--limit', '200', '--json', 'number,labels,updatedAt')
    $runs = Read-Gh @('run', 'list', '--workflow', 'ci.yml', '--branch', 'main', '--limit', '1', '--json', 'databaseId,status,conclusion')
    if ($null -eq $issues -or $null -eq $runs) { $unreadable = $true; if ('gh unreadable' -notin $why) { $why.Add('gh unreadable') } }
    else {
        $issueLines = @(@($issues) | ForEach-Object { "#$($_.number)|$((@($_.labels | ForEach-Object { $_.name }) | Sort-Object) -join ',')|$($_.updatedAt)" } | Sort-Object)
        $ciLines = @(@($runs) | ForEach-Object { "$($_.databaseId)|$($_.status)|$($_.conclusion)" })
    }
}
$issueHash = Get-Sha ($issueLines -join "`n")
$ciHash = Get-Sha ($ciLines -join "`n")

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
        if ("$($state.issues)" -ne $issueHash) { $why.Add('issues') }
        if ("$($state.ci)" -ne $ciHash) { $why.Add('main CI') }
        if ($newDms -gt 0) { $why.Add("$newDms new DM") }
    }
    if ($Woken -and $why.Count -eq 0) { $why.Add('woken by a message') }
    # Write what was observed now (not a later re-read) as pending; -Commit promotes it when the wake-up is done.
    try {
        New-Item -ItemType Directory -Force $dir | Out-Null
        $heads = @($prLines | ForEach-Object { ($_ -split '\|')[0, 1] -join ':' }) -join ','
        $obj = [ordered]@{ board = $boardHash; prs = $prHash; issues = $issueHash; ci = $ciHash; prHeads = $heads; dm = $(if ($null -ne $maxDm) { $maxDm } elseif ($state -and $null -ne $state.dm) { $state.dm } else { 0 }); at = [datetime]::UtcNow.ToString('o') }
        Set-Content -LiteralPath $pendingPath -Encoding utf8 -Value ($obj | ConvertTo-Json -Compress)
    } catch { }
}

if ($why.Count -eq 0) { Write-Output 'NO CHANGE' } else { Out-Line ('CHANGED: ' + ($why -join ', ')) }
exit 0
