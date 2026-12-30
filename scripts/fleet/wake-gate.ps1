<#
.SYNOPSIS
Wake-gate (#2014): a seat's first step on every wake-up. Prints a result line, `NO CHANGE` or `CHANGED: <what>`,
so a seat with nothing new goes straight back to sleep instead of re-reading the board, the PRs and the bus, and
then `NEXT: ScheduleWakeup <=1800 s, then stop.` (#3257), how every wake-up ends.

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
re-read) to wake-gate-<seat>.pending.json; the committed observation only moves when the wake-up finishes and calls
`wake-gate.ps1 -Seat <seat> -Commit`, which promotes the pending observation. A wake-up that is killed or
rate-limited before its commit therefore sees the same change again on the next run. A change that lands
between the check and the commit differs from the committed state too and is reported next time (#2014).
start-fleet deletes both files when it starts a seat, so a restarted seat's first check is CHANGED.

CHANGED when: there is no committed state (a first run, or a seat that has just restarted), the board hash
moved, the PR hash moved, (lead and coach) the issue or main CI hash moved, a new direct message addressed to
this seat arrived (broadcasts and messages to the base `mailbot` name are not counted), -Woken is given (the
wake came from a message or a lead wake, not the timer: it always counts), or anything can't be read (gh or
the bus failing is a wake, never a silent sleep). On an unreadable source nothing is written, so the next run
still compares with the last good observation. The result line is under 200 bytes. Exit code 0 either way.

A wake-up that ends without ScheduleWakeup leaves its seat silent for good (#3257), so the committed state also holds
`nextWakeDue`, now + 65 min, for the always-on seats only (wake-due.ps1: lead, dev1, review, qa; the others stop on an
empty queue by design). Every run sets it: NO CHANGE, CHANGED (only this field: the observation still waits for -Commit)
and -Commit, also on NOTHING PENDING. A run that couldn't read gh or the bus doesn't. A run that finds
the time passed (the old time, before it moves) prints `LATE: previous wake-up never scheduled the next` before the result line. It is a hint, not a
failure (a rate-limit pause or a long wake-up shows it too). pr-sweep.ps1 reads the same field for its OVERDUE-WAKE row.

A bus read has 20 s and, after a timeout or a dropped connection, one more try from a fresh proof (#2591): a busy
bus that answers in 10 s reads normally. A bus that took the connection and still gave no answer in time is
`bus slow`; a refusal, a failed proof or a missing key is `bus unreadable`. Either one is CHANGED with nothing
written, and after a failed board read the messages are not read.

Test hooks: MAILCRANE_WAKE_DIR moves the state file; WAKE_GATE_GH is a script that stands in for `gh`;
WAKE_GATE_BUS is a script called with the bus path (`tasks` or `messages`) and the seat, printing its JSON;
WAKE_GATE_BUS_TIMEOUT_MS (digits, under 20000) shortens the bus read's limit (each attempt; both reads together get twice it).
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
The wake-up is done: promote the pending observation to the committed state and set when the next wake-up is due.
Prints `COMMITTED` (or `NOTHING PENDING`), then the NEXT line. Call it as the last step of a wake-up.

.EXAMPLE
scripts/fleet/wake-gate.ps1 -Seat review
NO CHANGE
NEXT: ScheduleWakeup <=1800 s, then stop.
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory)] [string] $Seat,
    [switch] $Woken,
    [switch] $Commit
)

# The last line of every path (#3257).
$nextLine = 'NEXT: ScheduleWakeup <=1800 s, then stop.'
$bare = ($Seat -replace '^mailbot\.', '').ToLowerInvariant()
if ($bare -notmatch '^[a-z0-9][a-z0-9_-]*$') { Write-Output 'CHANGED: bad seat name'; Write-Output $nextLine; exit 0 }
$full = "mailbot.$bare"
. (Join-Path $PSScriptRoot 'wake-due.ps1')
$dir = Get-WakeDir
$statePath = Join-Path $dir "wake-gate-$bare.json"
$pendingPath = Join-Path $dir "wake-gate-$bare.pending.json"

# Sets an always-on seat's nextWakeDue to now + 65 min in one of its state files and keeps every other field as it was.
# With no readable state the file holds only the new time. Written beside it and moved in, so pr-sweep never reads half
# a file. Throws when it can't write; the file is then as it was.
function Set-NextWakeDue([string] $Path) {
    if ($bare -notin $WakeSeats) { return }
    $tmp = "$Path.$PID.tmp"
    try {
        $new = [ordered]@{}
        $old = Read-WakeState $Path
        if ($old) {
            # PowerShell 7 reads `at` as a date: 'o' gives back the text this script wrote.
            foreach ($p in $old.PSObject.Properties) { $new[$p.Name] = if ($p.Value -is [datetime]) { $p.Value.ToString('o') } else { $p.Value } }
        }
        $new['nextWakeDue'] = [datetime]::UtcNow.AddMinutes($WakeDueMinutes).ToString('o')
        New-Item -ItemType Directory -Force $dir -ErrorAction Stop | Out-Null
        Set-Content -LiteralPath $tmp -Encoding utf8 -Value ($new | ConvertTo-Json -Compress) -ErrorAction Stop
        Move-Item -LiteralPath $tmp -Destination $Path -Force -ErrorAction Stop
    } catch { Remove-Item -LiteralPath $tmp -Force -ErrorAction SilentlyContinue; throw }
}

if ($Commit) {
    try {
        if (Test-Path -LiteralPath $pendingPath) {
            # Before the move, so a failed write keeps the old state with its old time (it then shows as LATE).
            Set-NextWakeDue $pendingPath
            Move-Item -LiteralPath $pendingPath -Destination $statePath -Force -ErrorAction Stop
            $done = 'COMMITTED'
        } else { Set-NextWakeDue $statePath; $done = 'NOTHING PENDING' }
    } catch { $done = 'COMMIT FAILED' }
    Write-Output $done
    Write-Output $nextLine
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

# Proof of bus and the seat's key: scripts/fleet/bus-client.ps1 (shared with board-tasks.ps1).
. (Join-Path $PSScriptRoot 'bus-client.ps1')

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
    $query = if ($What -eq 'tasks') { 'tasks' } else { "messages?channel=direct&limit=50&developer=$([uri]::EscapeDataString($full))" }
    $key = Get-BusKey $synapseHome $full
    if (-not $key) { throw 'no bus key' }
    # Proof of bus and the keyed read on one connection (#2169): the key reaches only the process that proved itself.
    # 20 s and one retry (#2591): a busy bus can take 10 s to answer; the hook only shortens it, for the tests. Both
    # reads together get at most twice that, however many addresses and tries, so a stalled bus costs the gate 40 s.
    $limit = 20000
    if ("$env:WAKE_GATE_BUS_TIMEOUT_MS" -match '^\d{1,5}\z' -and [int]$env:WAKE_GATE_BUS_TIMEOUT_MS -ge 1 -and [int]$env:WAKE_GATE_BUS_TIMEOUT_MS -lt $limit) { $limit = [int]$env:WAKE_GATE_BUS_TIMEOUT_MS }
    if ($null -eq $script:busClock) { $script:busClock = [Diagnostics.Stopwatch]::StartNew() }
    $left = [int](2 * $limit - $script:busClock.ElapsedMilliseconds)
    if ($left -lt 1000) { throw 'bus slow (proof: timed out)' }
    return Invoke-BusKeyed $synapseHome $hostName $port $key 'GET' $query $null 'mailcrane' -TimeoutMs $limit -Retry -TotalMs $left
}
$script:busClock = $null

# What a failed bus read adds to the line: 'bus slow' when the bus took the connection but gave no answer in time
# (bus-client.ps1's 'bus slow (...)'), else 'bus unreadable' (refused, failed proof, no key, a bad answer).
function Get-BusFailure([string] $Message) {
    if ($Message -like 'bus slow*') { return 'bus slow' }
    return 'bus unreadable'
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

# The committed state. Its due time is read before anything is rewritten; a file with only that field is no saved state.
$state = Read-WakeState $statePath
$due = if ($bare -in $WakeSeats) { Get-WakeDue $state } else { $null }
$late = $null -ne $due -and $due -lt [datetime]::UtcNow
if ($state -and -not $state.board) { $state = $null }

# Board tasks.
$boardLines = @()
try {
    $t = Read-Bus 'tasks'
    $mine = @($t.tasks | Where-Object { $bare -in 'lead', 'coach' -or "$($_.owner)" -in $full, $bare })
    $boardLines = @($mine | ForEach-Object { "$($_.id)|$($_.status)|$($_.owner)|$($_.title)" } | Sort-Object)
} catch { $unreadable = $true; $why.Add((Get-BusFailure "$($_.Exception.Message)")) }

# Direct messages above the cursor.
$maxDm = $null; $newDms = 0
if (-not $unreadable) {
    try {
        $m = Read-Bus 'messages'
        $ids = @($m.messages | Where-Object { "$($_.channel)" -eq 'direct' -and "$($_.to)" -eq $full -and "$($_.sender)" -ne $full } | ForEach-Object { Get-MsgNumber $_.id } | Where-Object { $null -ne $_ })
        if ($ids.Count -gt 0) { $maxDm = ($ids | Measure-Object -Maximum).Maximum }
        if ($state -and $null -ne $state.dm -and $null -ne $maxDm) { $newDms = @($ids | Where-Object { $_ -gt [long]$state.dm }).Count }
    } catch { $unreadable = $true; $why.Add((Get-BusFailure "$($_.Exception.Message)")) }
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
        if ($mineOnly -and ("$($p.body)").TrimStart([char]0xFEFF) -notmatch "(?m)^\s*\**Owner:?\**\s*\**$([regex]::Escape($full))(?![\w.-])") { continue }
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

if ($late) { Write-Output 'LATE: previous wake-up never scheduled the next' }
# A failed write keeps the old time, which then shows as LATE.
if (-not $unreadable) { try { Set-NextWakeDue $statePath } catch { } }
if ($why.Count -eq 0) { Write-Output 'NO CHANGE' } else { Out-Line ('CHANGED: ' + ($why -join ', ')) }
Write-Output $nextLine
exit 0
