<#
.SYNOPSIS
The pr-sweep rows that tell the lead to act before the maintainer has to ask (#2012): NIGHTLY-FAILED,
FLAKY-UNSPECCED, FINDINGS-STALE and TUNNEL-DOWN. Dot-sourced by pr-sweep.ps1; pure functions over data the
caller has read, so a failed read shows as an "unknown" row and never stops the sweep.

.DESCRIPTION
Each function returns rows of { Flag, Ref, Detail }. Detail ends with what to do.
- NIGHTLY-FAILED: the newest completed scheduled run of nightly.yml did not succeed (failure, timed_out, startup_failure or cancelled); the row has its link and
  the failing job. Its runs come from `gh run list --workflow nightly.yml --event schedule`; $null means that
  read failed, and the row says "unknown".
- FLAKY-UNSPECCED: an open issue with "flake" or "flaky" in its title, or the `flaky` label, over 30 minutes
  old and without `agent-ready` (issues held on purpose, by $Held, are left out).
- FINDINGS-STALE: a fleet PR whose newest unresolved review thread is newer than the head commit (nothing
  pushed since) and over 30 minutes old; at 90 minutes the row says to re-dispatch the owner. On the lead's live
  pr-sweep table sweep or with -Notify (#2591), Get-FindingsStaleActions gives the messages due: over 30 minutes one direct nudge to the
  owner seat, over 90 one alert to the lead in the alerts channel, each once per PR head (a ledger, pr-sweep-findings.json, keyed
  `<pr>|<head>|nudge` and `|alert`). A PR with no owner seat gets no nudge, and one with no head id nothing:
  its row says so.
- QUEUE BLOCKED (#2128): a PR cleared at its head, waiting on its owner or on auto-queue, not draft, wip or
  held, still not queued 10 min after auto-queue's note on that head (Add-HeadNote, #871: posted once per head,
  at merge.ps1's first refusal). The row has that first reason, the owner (the PR's board Seat, else `lead`) and the note's age. The note counts only from an
  app (a Bot author, as auto-queue's token is) or the fleet account: anyone can comment on a public PR.
- STAGE-WAIT (#2129): a PR that has waited too long for the seat owning its next step, where no older row
  names it: review (ready 90 min, or 90 min since its findings were answered, with no clearance or findings on
  the head; owner mailbot.review), queue (cleared
  60 min and not queued; the owner from Waiting: the dev seat, ci, or lead (auto-queue)) and push (review's
  or QA's findings on the head 120 min with no push; owner the dev seat). A PR that UNQUEUED or QUEUE
  BLOCKED already names gets no queue row, and one FINDINGS-STALE names gets no push row, nor a review
  row unless its findings were answered without a push.
- TUNNEL-DOWN: a cleared android/ PR is waiting on QA (the sweep row's Waiting is 'QA') while QA's emulator
  tunnel has been down for over 10 minutes. $Status is $null when emu.ps1 has no status command (skipped,
  quietly), else @{ Down = <bool>; Since = <datetime or $null> }.
- SEAT-BLOCKED (#1464): a running seat with a board item In progress (QA: In progress or QA) whose newest session
  log ends with a tool call that has no result and was last written over 20 minutes ago: it is waiting on a prompt
  or hung. The log is the newest transcript naming the seat (`"customTitle":"mailbot.<seat>"`); only its age and
  the last 512 KB are read. A pending Agent/Task call is left out (a sub-agent works while the main file is quiet).
  A log that can't be found or read gives an `unknown` row, never a guess.
- MAIN PUSH FAILED (#1464): the newest completed `ci.yml` push run on main did not succeed (failure, timed_out,
  startup_failure or cancelled); the row has its sha, link and failing job. $null runs: an `unknown` row.
#>

$AlertFlakyMinutes = 30
$AlertFindingsMinutes = 30   # the row and the owner's nudge (#2591; 45 before)
$AlertFindingsRedispatchMinutes = 90
$AlertTunnelMinutes = 10
# SEAT-BLOCKED (#1464): how long a tool call may sit with no result before the seat is flagged.
$SeatBlockedMinutes = 20
$SeatBlockedAgentCapMinutes = 60   # a pending Agent call with no sub-agent transcript this long is unknown, not silent (#2521)
# QUEUE BLOCKED (#2128): how long after auto-queue's note a head still not queued gets a row (as UNQUEUED).
$QueueBlockedMinutes = 10
# STAGE-WAIT thresholds (#2129), the lead's: a row at the threshold, none a minute under it.
$StageWaitReviewMinutes = 90
$StageWaitQueueMinutes = 60
$StageWaitPushMinutes = 120

function New-AlertRow([string] $Flag, $Ref, [string] $Detail) {
    [pscustomobject]@{ Flag = $Flag; Ref = "$Ref"; Detail = $Detail }
}

# $Runs: nightly.yml's scheduled runs (databaseId, status, conclusion, url, createdAt), or $null when the read
# failed. $FailedJobs: the newest failed run's failing job names, or $null when they couldn't be read.
function Get-NightlyRows($Runs, $FailedJobs) {
    if ($null -eq $Runs) {
        return @(New-AlertRow 'NIGHTLY-FAILED' 'nightly' 'unknown: gh could not list the nightly runs (failed or rate-limited); run `gh run list --workflow nightly.yml` by hand.')
    }
    $done = @(@($Runs) | Where-Object { $_ -and "$($_.status)" -eq 'completed' } | Sort-Object { [datetime]$_.createdAt } -Descending)
    if ($done.Count -eq 0 -or "$($done[0].conclusion)" -notin 'failure', 'timed_out', 'startup_failure', 'cancelled') { return @() }
    $run = $done[0]
    $jobs = if ($null -eq $FailedJobs) { 'failing job unknown (could not read the run)' } elseif (@($FailedJobs).Count -eq 0) { 'no failing job named' } else { "failing job: $(@($FailedJobs) -join ', ')" }
    return @(New-AlertRow 'NIGHTLY-FAILED' 'nightly' "the newest scheduled nightly ($($run.url)) ended $($run.conclusion); $jobs. Look at it and file or dispatch a fix before the maintainer asks.")
}

# $Issues: open issues (number, title, labels as names or {name}, createdAt), or $null when the read failed.
function Get-FlakyRows($Issues, [datetime] $At, [string[]] $Held = @(), [bool] $Truncated = $false) {
    if ($null -eq $Issues) {
        return @(New-AlertRow 'FLAKY-UNSPECCED' 'issues' 'unknown: gh could not list the open issues, so no flaky one was checked.')
    }
    $rows = @()
    foreach ($i in @($Issues)) {
        if (-not $i -or -not $i.number) { continue }
        $labels = @($i.labels | ForEach-Object { if ($_.name) { "$($_.name)" } else { "$_" } })
        if ($labels -notcontains 'flaky' -and "$($i.title)" -notmatch '(?i)\bflak(e|es|y|iness)\b') { continue }
        if ($labels -contains 'agent-ready' -or @($labels | Where-Object { $_ -in $Held }).Count -gt 0) { continue }
        if (-not $i.createdAt) { continue }
        $age = [int]($At - ([datetime]$i.createdAt).ToUniversalTime()).TotalMinutes
        if ($age -le $AlertFlakyMinutes) { continue }
        $rows += New-AlertRow 'FLAKY-UNSPECCED' "#$($i.number)" "flaky issue open $age min without agent-ready: send it to the spec seat, then label-ready.ps1 $($i.number)."
    }
    if ($Truncated) { $rows += New-AlertRow 'FLAKY-UNSPECCED' 'issues' 'unknown: a search hit its limit, so older flaky issues may be missed; run `gh issue list --search "flaky in:title"` by hand.' }
    return $rows
}

# $Data: the sweep's GraphQL answer. Each PR's reviewThreads (isResolved, comments' createdAt, body) and its
# head's push time. A thread is timed from the reviewer's newest comment (a body opening `**mailbot.review:**`
# or `**mailbot.qa:**`; the fleet shares one account, so the prefix is the only author), not from the owner's
# "Fixed in <sha>" reply; a thread whose last word is the owner's, at or after the head's push, is answered.
# A reviewer comment dated after $At (clock skew) is never stale. Drafts and PRs wip, held or in $Held are parked.
# Returns @{ Number; Head (headRefOid, '' when the data has none); Age (minutes) } per PR over $AlertFindingsMinutes.
function Get-FindingsStaleItems($Data, [datetime] $At, [string[]] $Held = @()) {
    $items = @()
    foreach ($pr in @($Data.data.repository.pullRequests.nodes)) {
        $labels = @($pr.labels.nodes | ForEach-Object { "$($_.name)" })
        if ($labels -notcontains 'fleet' -or $pr.isDraft) { continue }
        if (@($labels | Where-Object { $_ -in @('wip', 'hold') + $Held }).Count -gt 0) { continue }
        # When the head was pushed (a commit's own date is when it was made, not when it reached GitHub).
        $push = Get-PushTime $pr
        if (-not $push) { continue }
        $headAt = $push.At
        $times = @()
        foreach ($t in @($pr.reviewThreads.nodes)) {
            if (-not $t -or $t.isResolved) { continue }
            $cs = @(@($t.comments.nodes) | Where-Object { $_ -and $_.createdAt } | Sort-Object { [datetime]$_.createdAt })
            $isReviewer = { param($c) "$($c.body)" -match '^\s*\*\*mailbot\.(review|qa):\*\*' }
            $theirs = @($cs | Where-Object { & $isReviewer $_ })
            if ($theirs.Count -eq 0) { continue }
            $last = $cs[-1]
            if (-not (& $isReviewer $last) -and ([datetime]$last.createdAt).ToUniversalTime() -ge $headAt) { continue }
            $times += ([datetime]$theirs[-1].createdAt).ToUniversalTime()
        }
        if ($times.Count -eq 0) { continue }
        $newest = $times | Sort-Object | Select-Object -Last 1
        if ($newest -le $headAt) { continue }
        $age = [int]($At - $newest).TotalMinutes
        if ($age -le $AlertFindingsMinutes) { continue }
        $items += @{ Number = [int]$pr.number; Head = "$($pr.headRefOid)"; Age = $age }
    }
    return $items
}

# The FINDINGS-STALE rows (see Get-FindingsStaleItems). $Notes (PR number -> a sentence) adds what the notify step
# could not do for that PR (no owner seat, no head id).
function Get-FindingsStaleRows($Data, [datetime] $At, [string[]] $Held = @(), [hashtable] $Notes = @{}) {
    $rows = @()
    foreach ($i in @(Get-FindingsStaleItems $Data $At $Held)) {
        $age = $i.Age
        $what = if ($age -gt $AlertFindingsRedispatchMinutes) { "re-dispatch the owner (dev_wake) with the open threads" } else { 'wake the owner if it is not on it' }
        $note = if ($Notes -and $Notes.ContainsKey([int]$i.Number)) { " $($Notes[[int]$i.Number])" } else { '' }
        $rows += New-AlertRow 'FINDINGS-STALE' "#$($i.Number)" "an unanswered review thread has sat $age min with no push since: $what.$note"
    }
    return $rows
}

# The FINDINGS-STALE messages due (#2591), from Get-FindingsStaleItems' $Items, $PrSeat (PR number -> seat, as
# Get-AlertOwner reads it) and $Sent (the ledger: key -> when sent). Over $AlertFindingsMinutes: a nudge to the
# owner seat (`mailbot.<seat>`, only for dev<n>, docs, qa or spec, the seats that own PRs: a person's PR, Seat
# `human` from board-sync, or review or lead, counts as no owner seat). Over
# $AlertFindingsRedispatchMinutes: an alert for the lead, posted in the `alerts` channel (To = '#alerts'): pr-sweep
# sends as mailbot.lead, and the bus never hands a seat a direct message from itself. A channel post isn't echoed
# to its sender either: the lead reads it from history (dev_msg_history) at its next wake-up, as well as the row. Each goes once per PR head, keyed
# `<pr>|<head>|nudge` or `|alert`, so a push (a new head) starts both again; with no head id nothing can be keyed,
# so nothing is sent. Returns @{ Sends = @(@{ Key; Kind; Number; To; Content }); Notes = @{ number -> sentence } }.
# The texts hold only numbers, the seat and fixed words, all through Format-AlertText: no thread text.
function Get-FindingsStaleActions($Items, [hashtable] $PrSeat = @{}, [hashtable] $Sent = @{}) {
    $sends = @(); $notes = @{}
    foreach ($i in @($Items)) {
        if (-not $i) { continue }
        $n = [int]$i.Number; $head = "$($i.Head)".ToLowerInvariant(); $age = [int]$i.Age
        if ($head -notmatch '^[0-9a-f]{40}([0-9a-f]{24})?$') { $notes[$n] = 'No head commit id in the data, so no nudge or alert was sent.'; continue }
        $seat = if ($PrSeat -and $PrSeat.ContainsKey($n)) { "$($PrSeat[$n])" } else { '' }
        $to = if ($seat -match '^(dev\d{1,3}|docs|qa|spec)$') { "mailbot.$seat" } else { '' }
        if ($age -gt $AlertFindingsMinutes) {
            if (-not $to) { $notes[$n] = 'No owner seat, so no nudge.' }
            elseif (-not $Sent.ContainsKey("$n|$head|nudge")) {
                $sends += @{ Key = "$n|$head|nudge"; Kind = 'nudge'; Number = $n; To = $to
                    Content = (Format-AlertText "FINDINGS-STALE #${n} (pr-sweep): a review thread on your PR has sat $age min with no push since. Fix or answer each open thread (fixed in <sha>, or deferred to #N) and push, or tell the lead what blocks it." 400) }
            }
        }
        if ($age -gt $AlertFindingsRedispatchMinutes -and -not $Sent.ContainsKey("$n|$head|alert")) {
            $owner = if ($to) { "$to, nudged at $AlertFindingsMinutes min" } else { 'no owner seat' }
            $sends += @{ Key = "$n|$head|alert"; Kind = 'alert'; Number = $n; To = '#alerts'
                Content = (Format-AlertText "FINDINGS-STALE #${n} (pr-sweep, for the lead): a review thread has sat $age min with no push since (owner: $owner). Re-dispatch the owner (dev_wake) with the open threads." 400) }
        }
    }
    return @{ Sends = $sends; Notes = $notes }
}

# The FINDINGS-STALE ledger (#2591): { schema: 1, sent: { "<pr>|<head>|nudge|alert": "<ISO time>" } }. A missing,
# empty, corrupt or other-schema file reads as empty (it is rewritten on the next save), never an error.
function Read-FindingsLedger([string] $Path) {
    $sent = @{}
    if (-not $Path -or -not (Test-Path -LiteralPath $Path -PathType Leaf)) { return $sent }
    try { $o = Get-Content -Raw -LiteralPath $Path -ErrorAction Stop | ConvertFrom-Json -ErrorAction Stop } catch { return $sent }
    # A `sent` that isn't an object (a string, a list) has no property named like a key, so it reads as empty.
    if (-not $o -or "$($o.schema)" -ne '1' -or -not $o.sent) { return $sent }
    foreach ($p in $o.sent.PSObject.Properties) {
        if ($p.Name -notmatch '^\d{1,9}\|[0-9a-f]{40}([0-9a-f]{24})?\|(nudge|alert)$') { continue }
        $d = [datetime]::MinValue
        if ($p.Value -is [datetime]) { $sent[$p.Name] = $p.Value.ToUniversalTime() }
        elseif ([datetime]::TryParse("$($p.Value)", [Globalization.CultureInfo]::InvariantCulture, [Globalization.DateTimeStyles]::AdjustToUniversal -bor [Globalization.DateTimeStyles]::AssumeUniversal, [ref] $d)) { $sent[$p.Name] = $d }
    }
    return $sent
}

# Writes the ledger through a temp file and a rename, so a sweep killed mid-write or two sweeps at once never leave
# a torn file (a doubled nudge is acceptable, a lost ledger is not). Entries over 14 days old are dropped.
function Save-FindingsLedger([string] $Path, [hashtable] $Sent, [datetime] $At) {
    if (-not $Path) { return }
    $keep = [ordered]@{}
    foreach ($k in @($Sent.Keys | Sort-Object)) {
        $when = ([datetime]$Sent[$k]).ToUniversalTime()
        if (($At.ToUniversalTime() - $when).TotalDays -le 14) { $keep[$k] = $when.ToString('yyyy-MM-ddTHH:mm:ssZ', [Globalization.CultureInfo]::InvariantCulture) }
    }
    $json = ConvertTo-Json @{ schema = 1; sent = $keep } -Depth 4
    $tmp = "$Path.$PID.$([guid]::NewGuid().ToString('N').Substring(0, 8)).tmp"
    try {
        $dir = Split-Path $Path -Parent
        if ($dir -and -not (Test-Path -LiteralPath $dir)) { New-Item -ItemType Directory -Force $dir | Out-Null }
        [IO.File]::WriteAllText($tmp, $json, (New-Object Text.UTF8Encoding($false)))
        if ([IO.File]::Exists($Path)) { [IO.File]::Replace($tmp, $Path, [NullString]::Value) } else { [IO.File]::Move($tmp, $Path) }
    } catch {
        Write-Warning "pr-sweep: findings ledger not saved: $($_.Exception.Message)"
        Remove-Item -LiteralPath $tmp -Force -ErrorAction SilentlyContinue
    }
}

# Sends $Sends (Get-FindingsStaleActions) through Invoke-Bus (bus-client.ps1: 5 s, no retry, since a POST may
# already have been applied): a nudge as a direct message from mailbot.lead, an alert ('#alerts') as a post in the
# alerts channel. A send that succeeded goes in $Sent. One that failed before its request went out (a refusal, a
# failed proof, no key) does not, so the next sweep tries it again; one that failed after ('bus call failed',
# 'bus slow (call: ...)') may have reached the bus, so it is recorded too, rather than sent again on every sweep.
# After the first failure that is the bus's, not the message's (anything but an HTTP answer), the rest wait for the
# next sweep, so a stalled bus costs one timeout, not one per message. Returns one line per send for the notes.
function Send-FindingsStaleActions($Sends, [hashtable] $Sent, [datetime] $At) {
    $lines = @()
    $down = ''
    foreach ($s in @($Sends)) {
        if (-not $s) { continue }
        if ($down) { $lines += "findings-stale: #$($s.Number) $($s.Kind) to $($s.To) not sent (the bus failed earlier in this sweep); the next sweep tries again."; continue }
        try {
            if ("$($s.To)" -eq '#alerts') { $null = Invoke-Bus 'POST' 'message' @{ sender = 'mailbot.lead'; channel = 'alerts'; content = $s.Content } }
            else { $null = Invoke-Bus 'POST' 'message/direct' @{ from = 'mailbot.lead'; to = $s.To; content = $s.Content } }
            $Sent[$s.Key] = $At.ToUniversalTime()
            $lines += "findings-stale: #$($s.Number) $($s.Kind) sent to $($s.To)."
        } catch {
            $m = "$($_.Exception.Message)"
            $why = Format-AlertText $m 120
            if ($m -like 'bus call failed*' -or $m -like 'bus slow (call*') {
                $Sent[$s.Key] = $At.ToUniversalTime()
                $lines += "findings-stale: #$($s.Number) $($s.Kind) to $($s.To) may not have arrived ($why); it went out, so it is not sent again."
            } else {
                $lines += "findings-stale: #$($s.Number) $($s.Kind) to $($s.To) not sent ($why); the next sweep tries again."
            }
            if ($m -notlike 'bus answered HTTP*') { $down = $m }
        }
    }
    return $lines
}

# Whether a sweep sends the FINDINGS-STALE messages (#2591): the lead's live table sweep does (DEV_SYNC_SEAT lead,
# which start-fleet sets; not -Json, -Report, -NoAlerts, -NoBus, -Out json or a stand-in gh), so its plain
# pr-sweep.ps1 sends, while a dev seat or a person trying pr-sweep stays read-only; -Notify sends in any other mode
# or seat; -NoNotify and CI never.
function Test-FindingsNotify([switch] $Notify, [switch] $NoNotify, [switch] $NoAlerts, [switch] $Report, [bool] $Json,
    [switch] $NoBus, [bool] $FakeGh, [string] $Out = 'table', [bool] $Ci, [string] $Seat = 'lead') {
    if ($NoNotify -or $Ci) { return $false }
    if ($Notify) { return $true }
    return ($Seat -match '^(mailbot\.)?lead$' -and -not $NoAlerts -and -not $Report -and -not $Json -and -not $NoBus -and -not $FakeGh -and $Out -eq 'table')
}

# The FINDINGS-STALE step of a sweep: the rows, and with $Notify the messages due, sent and recorded in the ledger
# at $LedgerFile. Without $Notify nothing is sent and the ledger is neither read nor written. Returns @{ Rows; Lines }.
function Invoke-FindingsStaleStep($Data, [datetime] $At, [string[]] $Held, [hashtable] $PrSeat, [bool] $Notify, [string] $LedgerFile) {
    $items = @(Get-FindingsStaleItems $Data $At $Held)
    $acts = Get-FindingsStaleActions $items $PrSeat @{}
    $lines = @()
    if ($Notify -and $items.Count -gt 0) {
        if (-not $LedgerFile) { $lines += 'findings-stale: no ledger file (no repository), so nothing was sent.' }
        else {
            $sent = Read-FindingsLedger $LedgerFile
            $acts = Get-FindingsStaleActions $items $PrSeat $sent
            if (@($acts.Sends).Count -gt 0) {
                $lines += @(Send-FindingsStaleActions $acts.Sends $sent $At)
                Save-FindingsLedger $LedgerFile $sent $At
            }
        }
    }
    return @{ Rows = @(Get-FindingsStaleRows $Data $At $Held $acts.Notes); Lines = $lines }
}

# Text someone else wrote, made safe for one table cell: one line, no `|` (the summary table's separator),
# no @ (a pasted row then mentions no one), at most $Max characters.
function Format-AlertText([string] $Text, [int] $Max = 200) {
    $flat = ([regex]::Replace("$Text", '[\x00-\x1f\x7f\u2028\u2029]+', ' ') -replace '\|', '/' -replace '@', '' -replace '\s+', ' ').Trim()
    if ($flat.Length -gt $Max) { $flat = $flat.Substring(0, $Max) + '...' }
    return $flat
}

# auto-queue's note on the PR's current head (#871), as @{ Reason; At }, or $null. Only an app's comment (a
# Bot author: auto-queue posts with the roadmap app's token) or the fleet account's counts, since anyone can
# comment on a public PR; it must open as auto-queue's note does and carry the current head's marker.
function Get-QueueNote($Pr, [string] $Fleet = '') {
    $head = "$($Pr.headRefOid)"
    if (-not $head) { return $null }
    $marker = "<!-- auto-queue-note $head -->"
    $note = @(@($Pr.comments.nodes) | Where-Object {
            $_ -and $_.author -and ("$($_.author.__typename)" -eq 'Bot' -or ("$Fleet".Trim() -and "$($_.author.login)" -eq "$Fleet".Trim())) -and
            "$($_.body)".StartsWith('**auto-queue:** cleared at ') -and "$($_.body)".Contains($marker) -and $_.createdAt
        } | Sort-Object { [datetime]$_.createdAt }) | Select-Object -Last 1
    if (-not $note) { return $null }
    $body = "$($note.body)"
    $reason = if ($body -match "(?s)but not queued: (.*?) It's tried again on every run") { $Matches[1] } else { '(no reason in the note)' }
    return @{ Reason = (Format-AlertText $reason); At = ([datetime]$note.createdAt).ToUniversalTime() }
}

# The seat a PR's work falls to, for a row: `mailbot.<seat>` from $PrSeat (PR number -> board Seat, or the
# Owner line, as the seat tables read it), else `lead`.
function Get-AlertOwner($Number, [hashtable] $PrSeat) {
    if ($PrSeat -and $PrSeat.ContainsKey([int]$Number) -and "$($PrSeat[[int]$Number])") { return "mailbot.$($PrSeat[[int]$Number])" }
    return 'lead'
}

# Whether a PR is parked: a draft, wip, hold or a $Held label.
function Test-AlertParked($Pr, [string[]] $Held = @()) {
    if ($Pr.isDraft) { return $true }
    $labels = @($Pr.labels.nodes | ForEach-Object { "$($_.name)" })
    return (@($labels | Where-Object { $_ -in @('wip', 'hold') + $Held }).Count -gt 0)
}

# QUEUE BLOCKED rows (#2128). $SweepRows: Get-SweepRows' rows (Cleared, Waiting); $PrSeat: see Get-AlertOwner.
function Get-QueueBlockedRows($Data, $SweepRows, [datetime] $At, [hashtable] $PrSeat = @{}, [string] $Fleet = '', [string[]] $Held = @()) {
    $rows = @()
    $byNumber = @{}
    foreach ($r in @($SweepRows)) { if ($r) { $byNumber[[int]$r.PR] = $r } }
    foreach ($pr in @($Data.data.repository.pullRequests.nodes)) {
        if (-not $pr) { continue }
        $r = $byNumber[[int]$pr.number]
        # Only a head nothing else holds back: waiting on its owner or on auto-queue (lead). One waiting on QA
        # or CI is refused for that, which QA-STALL, TUNNEL-DOWN and the CI flags already cover.
        if (-not $r -or -not $r.Cleared -or "$($r.Waiting)" -notin 'owner', 'lead') { continue }
        if (Test-AlertParked $pr $Held) { continue }
        $note = Get-QueueNote $pr $Fleet
        if (-not $note) { continue }
        # auto-queue tries on every run; a head still refused $QueueBlockedMinutes after its note is stuck.
        $age = [int][Math]::Floor(($At - $note.At).TotalMinutes)
        if ($age -lt $QueueBlockedMinutes) { continue }
        $owner = Get-AlertOwner $pr.number $PrSeat
        $short = "$($pr.headRefOid)".Substring(0, [Math]::Min(7, "$($pr.headRefOid)".Length))
        $rows += New-AlertRow 'QUEUE BLOCKED' "#$($pr.number)" "cleared at $short, still not queued $age min after auto-queue's note; its first refusal of this head said: $($note.Reason) Owner: $owner; fix the cause, or say why it waits."
    }
    return $rows
}

# STAGE-WAIT rows (#2129), each for a stage no older row covers. $Existing: the alert rows so far (FINDINGS-
# STALE, QUEUE BLOCKED), so a PR they name gets no second row; UNQUEUED is read from the sweep row's Flags.
# Minutes are whole minutes down, so a stage a minute under its threshold has no row; a time in the future
# (clock skew) gives no row. Only fleet PRs; drafts, wip, hold and $Held labels, queued PRs and PRs from
# forks have none.
function Get-StageWaitRows($Data, $SweepRows, [datetime] $At, [hashtable] $PrSeat = @{}, $Existing = @(), [string[]] $Held = @()) {
    $rows = @()
    $named = @{}
    foreach ($e in @($Existing)) { if ($e -and "$($e.Ref)" -match '^#(\d+)$') { $named["$($e.Flag)|$($Matches[1])"] = $true } }
    $byNumber = @{}
    foreach ($pr in @($Data.data.repository.pullRequests.nodes)) { if ($pr) { $byNumber[[int]$pr.number] = $pr } }
    $minutes = { param($since) if (-not $since) { return $null }; $m = ($At - ([datetime]$since).ToUniversalTime()).TotalMinutes; if ($m -lt 0) { return $null }; [int][Math]::Floor($m) }
    $latest = { param([object[]] $times) @($times | Where-Object { $_ } | ForEach-Object { ([datetime]$_).ToUniversalTime() } | Sort-Object) | Select-Object -Last 1 }
    foreach ($r in @($SweepRows)) {
        if (-not $r) { continue }
        $n = [int]$r.PR
        $pr = $byNumber[$n]
        if (-not $pr -or $pr.isCrossRepository -or (Test-AlertParked $pr $Held)) { continue }
        # The fleet's pipeline stages: auto-queue and review take only fleet PRs.
        if (@($pr.labels.nodes | ForEach-Object { "$($_.name)" }) -notcontains 'fleet') { continue }
        $waiting = "$($r.Waiting)"
        if ($waiting -eq 'queue') { continue }
        $dev = Get-AlertOwner $n $PrSeat
        if ($waiting -eq 'review') {
            # FINDINGS-STALE names the owner for unresolved threads newer than the push: one row, not a second
            # naming review. Findings answered without a push (findings.ps1 -Answered) are review's turn even
            # with the threads still open, so that row stays.
            if ($named.ContainsKey("FINDINGS-STALE|$n") -and -not $r.ReviewAnsweredAt) { continue }
            # Review's turn from the latest of turning ready, the head's green ci-ok and findings answered without
            # a push (a push resets the first two).
            $since = & $latest @($r.ReadyAt, $r.GreenAt, $r.PushedAt, $r.ReviewAnsweredAt)
            $m = & $minutes $since
            if ($null -eq $m -or $m -lt $StageWaitReviewMinutes) { continue }
            $from = if ($r.ReviewAnsweredAt -and $since -eq ([datetime]$r.ReviewAnsweredAt).ToUniversalTime()) { ' since its findings were answered' }
                elseif ("$($r.ReadySource)" -eq 'opened' -and $r.ReadyAt -and $since -eq ([datetime]$r.ReadyAt).ToUniversalTime()) { ' (since opened)' } else { '' }
            $rows += New-AlertRow 'STAGE-WAIT' "#$n" "review: waiting $m min$from with no clearance or findings on the head. Owner: mailbot.review; review it."
        } elseif ($r.Cleared -and $r.ClearedAt -and $waiting -in 'owner', 'CI', 'lead') {
            if ("$($r.Flags)" -match '\bUNQUEUED\b' -or $named.ContainsKey("QUEUE BLOCKED|$n")) { continue }
            $m = & $minutes (& $latest @($r.ClearedAt, $r.PushedAt))
            if ($null -eq $m -or $m -lt $StageWaitQueueMinutes) { continue }
            $owner = switch ($waiting) { 'owner' { $dev } 'CI' { 'ci' } default { 'lead (auto-queue)' } }
            $rows += New-AlertRow 'STAGE-WAIT' "#$n" "queue: cleared $m min ago, not queued (waiting on $waiting). Owner: $owner; queue it or say why not."
        } elseif ($waiting -in 'owner (findings)', 'owner (QA findings)' -and $r.FindingsAt) {
            if ($named.ContainsKey("FINDINGS-STALE|$n")) { continue }
            # Findings set before the head was pushed aren't the head's (a stale status): no row.
            if ($r.PushedAt -and ([datetime]$r.FindingsAt).ToUniversalTime() -le ([datetime]$r.PushedAt).ToUniversalTime()) { continue }
            $m = & $minutes $r.FindingsAt
            if ($null -eq $m -or $m -lt $StageWaitPushMinutes) { continue }
            $whose = if ($waiting -eq 'owner (QA findings)') { "QA's" } else { "review's" }
            $rows += New-AlertRow 'STAGE-WAIT' "#$n" "push: $whose findings $m min old with no push since. Owner: $dev; push the fixes."
        }
    }
    return $rows
}

# $SweepRows: Get-SweepRows' rows. $Status: see the header; its Since is when the tunnel went down.
function Get-TunnelRows($SweepRows, $Status, [datetime] $At) {
    if ($null -eq $Status -or -not $Status.Down -or -not $Status.Since) { return @() }
    $down = [int]($At - ([datetime]$Status.Since).ToUniversalTime()).TotalMinutes
    if ($down -le $AlertTunnelMinutes) { return @() }
    $waiting = @($SweepRows | Where-Object { "$($_.Waiting)" -eq 'QA' })
    if ($waiting.Count -eq 0) { return @() }
    $prs = (@($waiting | ForEach-Object { "#$($_.PR)" }) -join ', ')
    return @(New-AlertRow 'TUNNEL-DOWN' $prs "QA's emulator tunnel has been down $down min while $prs wait on QA: QA runs `emu.ps1 restore`; wake it if it is not on it.")
}

# Remembers when the tunnel was first seen down, so a later sweep knows how long. $Path holds {downSince, lastSeen}; a gap of over an hour between sweeps starts a new outage.
# Returns when it went down, or $null when it is up or its state can't be kept.
function Update-TunnelState([string] $Path, [bool] $Down, [datetime] $At) {
    try {
        if (-not $Down) { Remove-Item -LiteralPath $Path -Force -ErrorAction SilentlyContinue; return $null }
        if (Test-Path -LiteralPath $Path) {
            $saved = Get-Content -Raw -LiteralPath $Path | ConvertFrom-Json
            # Seen down by a sweep within the last hour: the same outage. Older, or never seen up in between: a new one.
            if ($saved.downSince -and $saved.lastSeen -and ($At - ([datetime]$saved.lastSeen).ToUniversalTime()).TotalMinutes -le 60) {
                Set-Content -LiteralPath $Path -Encoding utf8 -Value (@{ downSince = $saved.downSince; lastSeen = $At.ToUniversalTime().ToString('o') } | ConvertTo-Json -Compress)
                return ([datetime]$saved.downSince).ToUniversalTime()
            }
        }
        $dir = Split-Path -Parent $Path
        if ($dir) { $null = New-Item -ItemType Directory -Force -Path $dir }
        Set-Content -LiteralPath $Path -Encoding utf8 -Value (@{ downSince = $At.ToUniversalTime().ToString('o'); lastSeen = $At.ToUniversalTime().ToString('o') } | ConvertTo-Json -Compress)
        return $At.ToUniversalTime()
    } catch { return $null }
}

# Remembers when the last live table sweep ran (#2640), so a sleeping machine shows. $Path holds {lastRun}.
# Writes $At back and returns the previous time (UTC), or $null: no file, an unreadable or future-dated one, or a
# failed write never throw and never give a gap.
function Update-SweepGapState([string] $Path, [datetime] $At) {
    $prev = $null
    try {
        if (Test-Path -LiteralPath $Path) {
            $raw = (Get-Content -Raw -LiteralPath $Path | ConvertFrom-Json).lastRun
            $t = if ($raw -is [datetime]) { $raw.ToUniversalTime() } else {
                [datetime]::Parse("$raw", [Globalization.CultureInfo]::InvariantCulture, [Globalization.DateTimeStyles]::AdjustToUniversal -bor [Globalization.DateTimeStyles]::AssumeUniversal) }
            if ($t -le $At.ToUniversalTime()) { $prev = $t }
        }
    } catch { $prev = $null }
    try {
        $dir = Split-Path -Parent $Path
        if ($dir) { $null = New-Item -ItemType Directory -Force -Path $dir }
        Set-Content -LiteralPath $Path -Encoding utf8 -Value (@{ lastRun = $At.ToUniversalTime().ToString('o') } | ConvertTo-Json -Compress)
    } catch { }
    return $prev
}

# GAP (no sweep for a while; the machine may have slept) when over 60 min passed since the previous live sweep; REPORT DUE as well when a 07:00 UTC fell in (Previous, At].
function Get-GapRows([Nullable[datetime]] $Previous, [datetime] $At) {
    if ($null -eq $Previous) { return @() }
    $prev = ([datetime]$Previous).ToUniversalTime(); $now = $At.ToUniversalTime()
    $mins = ($now - $prev).TotalMinutes
    if ($mins -le 60) { return @() }
    $hours = [math]::Round($mins / 60, 1).ToString('0.0', [Globalization.CultureInfo]::InvariantCulture)
    $minText = [int][math]::Floor($mins)
    $since = $prev.ToString('yyyy-MM-dd HH:mm', [Globalization.CultureInfo]::InvariantCulture)
    $rows = @(New-AlertRow 'GAP' '' "no sweep for $minText min ($hours h) since $since UTC: the machine may have slept or been off, so anything timed (the daily report, CI waits, QA waits) may be late; check what was missed.")
    $d = $prev.Date.AddHours(7)
    if ($d -le $prev) { $d = $d.AddDays(1) }
    if ($d -le $now) {
        $missed = [int][math]::Floor(($now - $d).TotalDays) + 1
        $count = if ($missed -gt 1) { "$missed missed; the newest one" } else { 'the one' }
        $rows += New-AlertRow 'REPORT DUE' '' "the daily report was due during the gap ($count at 07:00 UTC); if it did not go out, run scripts/fleet/pr-sweep.ps1 -Report -Edition daily"
    }
    return $rows
}

# Whether emu.ps1 has a status command (#2011): its Verb's ValidateSet names 'status'. Without one, TUNNEL-DOWN is skipped.
function Test-EmuHasStatus([string] $EmuPath) {
    try { return [bool]((Get-Content -Raw -LiteralPath $EmuPath) -match "ValidateSet\([^)]*'status'[^)]*\)\]\s*\[string\]\s*\`$Verb") } catch { return $false }
}

# Gradle daemons in a Win32_Process-shaped list (ProcessId, CommandLine, WorkingSetSize), for the memory row (#2066).
# Gradle's daemon JVM names org.gradle.launcher.daemon.bootstrap.GradleDaemon on its command line. Daemons are
# shared by Gradle version and JVM settings, not kept per worktree, so one `gradlew --stop` from any android/
# checkout stops them all. $null (the list wasn't read) gives $null.
function Get-GradleDaemons($Procs) {
    if ($null -eq $Procs) { return $null }
    $found = @(@($Procs) | Where-Object { $_ -and "$($_.CommandLine)" -match 'GradleDaemon' } |
        ForEach-Object { [pscustomobject]@{ Id = [int]$_.ProcessId; MB = [int]([double]$_.WorkingSetSize / 1MB) } })
    # A process whose command line couldn't be read (elevated, another user) might be a daemon: with none found, say unknown.
    if ($found.Count -eq 0 -and @(@($Procs) | Where-Object { $_ -and -not "$($_.CommandLine)" }).Count -gt 0) { return $null }
    return $found
}

# The MEMORY LOW row (#1971, #2066), or $null when memory is fine. Below $StopUnder (2.5 GB) it names the top
# users and says what to do: `gradlew --stop` when Gradle daemons run (or when they couldn't be counted); below
# $HoldUnder (2 GB) it also says to hold heavy jobs. $Top: strings "name pid MB". $Daemons: Get-GradleDaemons' rows or $null.
function Get-MemoryRow($AvailMB, [int] $HoldUnder, [int] $StopUnder, [string[]] $Top, $Daemons) {
    if ($null -eq $AvailMB -or [int]$AvailMB -ge [Math]::Max($HoldUnder, $StopUnder)) { return $null }
    $limit = if ([int]$AvailMB -lt $HoldUnder) { $HoldUnder } else { $StopUnder }
    $actions = @()
    if ($null -eq $Daemons) { $actions += 'run `gradlew --stop` in an android/ checkout if Gradle daemons run (they could not be counted)' }
    elseif (@($Daemons).Count -gt 0) {
        $mb = [int](@($Daemons) | Measure-Object -Property MB -Sum).Sum
        $actions += "$(@($Daemons).Count) Gradle daemon(s) hold $mb MB: run ``gradlew --stop`` in an android/ checkout (it stops them all, whichever worktree started them)"
    }
    if ([int]$AvailMB -lt $HoldUnder) { $actions += 'hold heavy jobs' }
    if ($actions.Count -eq 0) { $actions += 'no Gradle daemon is running: close the biggest user above or wait' }
    return "MEMORY LOW: $AvailMB MB available (under $limit); using the most: $(@($Top) -join '; '). Claude Code stops background processes when memory runs out: $($actions -join '; ') (#1971, #2066)."
}

# The open issues that may be flaky ones, by search (a plain list is newest-first and cut at its limit, and the
# repo has more open issues than that): the reads in $Reads (extra gh arguments), merged by number. $GhCall takes the
# gh arguments and gives stdout, or $null when gh failed. Returns { Issues; Truncated }, or $null when a read failed.
# An empty list ("[]") is a good answer, not a failure (#1979: a nested list made [int] fail and every sweep
# said "gh could not list the open issues").
function Read-FlakyIssueCandidates([scriptblock] $GhCall, [string] $Repo, $Reads) {
    $found = @{}
    $truncated = $false
    foreach ($q in $Reads) {
        $raw = & $GhCall (@('issue', 'list', '--repo', $Repo, '--state', 'open', '--limit', '200', '--json', 'number,title,labels,createdAt') + @($q))
        if ($null -eq $raw) { return $null }
        $list = ConvertFrom-JsonList $raw
        if ($list.Count -ge 200) { $truncated = $true }
        foreach ($i in $list) { if ($i) { $found[[int]$i.number] = $i } }
    }
    return [pscustomobject]@{ Issues = @($found.Values); Truncated = $truncated }
}

# MAIN PUSH FAILED (#1464). $Runs: ci.yml's push runs on main (databaseId, status, conclusion, url, createdAt,
# headSha), or $null when the read failed. $FailedJobs: the newest completed run's failing job names, or $null.
function Get-MainPushRows($Runs, $FailedJobs) {
    if ($null -eq $Runs) {
        return @(New-AlertRow 'MAIN PUSH FAILED' 'main' 'unknown: gh could not list the ci.yml push runs on main (failed or rate-limited); run `gh run list --workflow ci.yml --branch main --event push` by hand.')
    }
    $done = @(@($Runs) | Where-Object { $_ -and "$($_.status)" -eq 'completed' } | Sort-Object { [datetime]$_.createdAt } -Descending)
    if ($done.Count -eq 0 -or "$($done[0].conclusion)" -notin 'failure', 'timed_out', 'startup_failure', 'cancelled') { return @() }
    $run = $done[0]
    $sha = "$($run.headSha)"; $short = $sha.Substring(0, [Math]::Min(7, $sha.Length))
    $jobs = if ($null -eq $FailedJobs) { 'failing job unknown (could not read the run)' } elseif (@($FailedJobs).Count -eq 0) { 'no failing job named' } else { "failing job: $(Format-AlertText (@($FailedJobs) -join ', '))" }
    return @(New-AlertRow 'MAIN PUSH FAILED' 'main' "the newest ci.yml push run on main ($short, $($run.url)) ended $($run.conclusion); $jobs. Main has no APK or green build for that commit: re-run it or push a fix before QA or the maintainer needs it.")
}

# SEAT-BLOCKED (#1464). $Tasks: @{ Seat; Item } per running seat with a board item in progress. $Logs: seat ->
# Read-SeatLogState's answer ($null or a missing seat: unknown). One row per seat.
function Get-SeatBlockedRows($Tasks, $Logs, [datetime] $At) {
    $rows = @()
    foreach ($t in @($Tasks)) {
        if (-not $t -or -not $t.Seat) { continue }
        $seat = "$($t.Seat)"
        $log = if ($Logs -is [hashtable] -and $Logs.ContainsKey($seat)) { $Logs[$seat] } else { $null }
        if (-not $log -or -not $log.Found) {
            $rows += New-AlertRow 'SEAT-BLOCKED' "mailbot.$seat" "unknown: no readable session log for $seat (it has $($t.Item) in progress), so a pending prompt can't be seen; look at its window by hand."
            continue
        }
        if ($log.Unreadable) {
            $rows += New-AlertRow 'SEAT-BLOCKED' "mailbot.$seat" "unknown: the end of $seat's session log couldn't be read (it has $($t.Item) in progress); look at its window by hand."
            continue
        }
        # Pending: the tool calls with no result, comma-separated (a parallel batch has several); Agent and Task
        # calls alone are left out, but a sibling call in the same batch still counts.
        $tool = (@("$($log.Pending)" -split ',' | Where-Object { $_ -and $_ -notin 'Agent', 'Task' }) -join ', ')
        if (-not $tool) {
            # Only Agent/Task calls pending (#2521): the seat's own log is quiet while a foreground sub-agent works, so
            # look at the newest sub-agent transcript written since the call. Parallel sub-agents: the newest decides,
            # so one stuck beside one that works is not flagged (accepted).
            if (-not "$($log.Pending)") { continue }
            $sub = $log.Sub
            if (-not $sub) {
                # Assumes the <session id>/subagents/ layout (checked in Claude Code, 2026-12); a build that wrote sidechain
                # records only into the main log would show a long healthy sub-agent here as unknown after the cap (#2521).
                if (-not $log.PSObject.Properties['Sub']) { continue }   # a state without the field (an older caller): today's behaviour
                $callAt = if ($log.PSObject.Properties['AgentCallAt'] -and $log.AgentCallAt) { $log.AgentCallAt } else { $log.Modified }
                $callMins = if ($callAt) { ($At - ([datetime]$callAt).ToUniversalTime()).TotalMinutes } else { 0 }
                if ($callMins -gt $SeatBlockedAgentCapMinutes) {
                    $rows += New-AlertRow 'SEAT-BLOCKED' "mailbot.$seat" "unknown: $seat has had an Agent call with no result for $([int][Math]::Floor($callMins)) min and no sub-agent transcript was found (it has $($t.Item) in progress); look at its window by hand."
                }
                continue
            }
            # Unreadable: a half-flushed line or a new empty file is likely for the file being written now, so a file
            # written within the threshold is not yet unknown; one that can't be opened (no time) or is quiet is.
            if ($sub.Unreadable -and (-not $sub.SubModified -or ($At - ([datetime]$sub.SubModified).ToUniversalTime()).TotalMinutes -gt $SeatBlockedMinutes)) {
                $rows += New-AlertRow 'SEAT-BLOCKED' "mailbot.$seat" "unknown: the end of $seat's newest sub-agent transcript couldn't be read (it has $($t.Item) in progress); look at its window by hand."
                continue
            }
            if ($sub.Unreadable) { continue }
            # A nested Agent/Task call is a sub-agent working, as at the seat level.
            $subTool = (@("$($sub.SubPending)" -split ',' | Where-Object { $_ -and $_ -notin 'Agent', 'Task' }) -join ', ')
            if (-not $subTool) { continue }
            $subMins = ($At - ([datetime]$sub.SubModified).ToUniversalTime()).TotalMinutes
            if ($subMins -le $SeatBlockedMinutes) { continue }
            $rows += New-AlertRow 'SEAT-BLOCKED' "mailbot.$seat" "its newest sub-agent transcript ends with a $(Format-AlertText $subTool 40) call with no result for $([int][Math]::Floor($subMins)) min while $($t.Item) is in progress: the sub-agent is probably waiting on a prompt or hung. Look at $seat's window and answer it, or dev_wake it; restart per docs/fleet.md if it is stuck."
            continue
        }
        $mins = ($At - ([datetime]$log.Modified).ToUniversalTime()).TotalMinutes
        if ($mins -le $SeatBlockedMinutes) { continue }
        $rows += New-AlertRow 'SEAT-BLOCKED' "mailbot.$seat" "its newest session log ends with a $(Format-AlertText $tool 40) call with no result for $([int][Math]::Floor($mins)) min while $($t.Item) is in progress: it is probably waiting on a prompt or hung. Look at its window and answer it, or dev_wake it; restart per docs/fleet.md if it is stuck."
    }
    return $rows
}

# The seats that have a board item In progress (qa: also QA) among $Running, from the board (project write,
# never comment text): @{ Seat; Item }, one per seat (the lowest item number, with the others counted).
function Get-InProgressSeatTasks($Data, [string[]] $Running) {
    $by = @{}
    foreach ($it in @($Data.data.organization.projectV2.items.nodes | Where-Object { $_ -and $_.content.state -eq 'OPEN' })) {
        $seat = Get-BoardField $it 'Seat'
        $status = Get-BoardField $it 'Status'
        if (-not $seat -or $seat -notin $Running) { continue }
        $working = if ($seat -eq 'qa') { $status -in 'In progress', 'QA' } else { $status -eq 'In progress' }
        if ($working) { if (-not $by.ContainsKey($seat)) { $by[$seat] = @() }; $by[$seat] += [int]$it.content.number }
    }
    return @($by.Keys | Sort-Object | ForEach-Object {
            $n = @($by[$_] | Sort-Object)
            [pscustomobject]@{ Seat = $_; Item = "#$($n[0])$(if ($n.Count -gt 1) { " (+$($n.Count - 1) more)" })" }
        })
}

# The sub-agent transcripts of a session written at or after $Since (#2521): @{ SubModified (UTC); SubPending;
# Unreadable }, or $null when there is none. Transcripts live in <session id>/subagents/agent-*.jsonl next to the
# session's <session id>.jsonl; their conversation records carry isSidechain true. Same tail read (512 KB, shared) as
# the seat's own log. SubPending is the tool calls after the last result, else ''. Background agents and forked
# skills (a code-review) write to the same folder and can't be told from the foreground one, so the WORST file
# decides, not the newest: among the files that are unreadable or end with a pending non-Agent/Task call, the one
# quiet longest; with none, the newest file's state. An unreadable file is never skipped for an older one.
function Read-SubAgentFile($F) {
    try {
        $stream = [IO.File]::Open($F.FullName, 'Open', 'Read', 'ReadWrite')
        try {
            $take = [int][Math]::Min($stream.Length, 512KB)
            $null = $stream.Seek(-$take, 'End')
            $buf = New-Object byte[] $take
            $got = $stream.Read($buf, 0, $take)
            $text = [Text.Encoding]::UTF8.GetString($buf, 0, $got)
            $cut = $take -lt $stream.Length
        } finally { $stream.Dispose() }
        $lines = @($text.Split("`n"))
        if ($cut -and $lines.Count -gt 0) { $lines = @($lines | Select-Object -Skip 1) }
        Add-Type -AssemblyName System.Web.Extensions
        $parser = New-Object System.Web.Script.Serialization.JavaScriptSerializer
        $parser.MaxJsonLength = [int]::MaxValue
        $parser.RecursionLimit = 1000
        $tools = @()
        $found = $false
        for ($i = $lines.Count - 1; $i -ge 0; $i--) {
            $line = $lines[$i].Trim()
            if (-not ($line.StartsWith('{') -and ($line -match '"type":"(assistant|user)"'))) { continue }
            try { $rec = $parser.DeserializeObject($line) } catch { return [pscustomobject]@{ SubModified = $F.LastWriteTimeUtc; SubPending = ''; Unreadable = $true } }
            if ($rec -isnot [System.Collections.IDictionary] -or "$($rec['type'])" -notin 'assistant', 'user') { continue }
            $found = $true
            if ("$($rec['type'])" -eq 'user') { break }
            $msg = $rec['message']
            if ($msg -is [System.Collections.IDictionary] -and $msg['content'] -is [System.Collections.IEnumerable] -and $msg['content'] -isnot [string]) {
                foreach ($c in @($msg['content'])) { if ($c -is [System.Collections.IDictionary] -and "$($c['type'])" -eq 'tool_use') { $tools += "$($c['name'])" } }
            }
        }
        if (-not $found) { return [pscustomobject]@{ SubModified = $F.LastWriteTimeUtc; SubPending = ''; Unreadable = $true } }
        return [pscustomobject]@{ SubModified = $F.LastWriteTimeUtc; SubPending = ($tools -join ','); Unreadable = $false }
    } catch { return [pscustomobject]@{ SubModified = $null; SubPending = ''; Unreadable = $true } }
}

function Read-SubAgentState([string] $SessionDir, $Since) {
    if (-not $SessionDir -or -not (Test-Path -LiteralPath $SessionDir)) { return $null }
    $subs = @(Get-ChildItem -LiteralPath $SessionDir -Filter 'agent-*.jsonl' -File -ErrorAction SilentlyContinue |
            Where-Object { -not $Since -or $_.LastWriteTimeUtc -ge $Since } | Sort-Object LastWriteTimeUtc -Descending)
    if ($subs.Count -eq 0) { return $null }
    $states = @($subs | Select-Object -First 50 | ForEach-Object { Read-SubAgentFile $_ })
    $bad = @($states | Where-Object { $_.Unreadable -or @("$($_.SubPending)" -split ',' | Where-Object { $_ -and $_ -notin 'Agent', 'Task' }).Count -gt 0 })
    if ($bad.Count -eq 0) { return $states[0] }
    $nullTime = @($bad | Where-Object { -not $_.SubModified })
    if ($nullTime.Count -gt 0) { return $nullTime[0] }
    return @($bad | Sort-Object SubModified)[0]
}

# One seat's newest session log, read cheaply (#1464): @{ Found; Modified (UTC); Pending; Unreadable; Sub }. Sub is Read-SubAgentState's answer when only Agent/Task
# calls are pending (#2521), else $null. Pending is the
# names of the tool calls with no result, comma-separated (a parallel batch has several), else ''. $Root holds the
# project folders (~/.claude/projects). The log is the newest *.jsonl, in a folder named like mailcrane, whose first
# 40 lines hold `"customTitle":"mailbot.<seat>"` (as seat-memory.ps1 finds it). Only the last 512 KB is read; the
# file's end is bookkeeping lines (last-prompt, titles), so the last conversation line is the newest `assistant` or
# `user` record that isn't a sub-agent's (isSidechain). A log that can't be opened or parsed is Unreadable and is
# never skipped for an older one. Opened shared: the seat's own process holds it.
function Read-SeatLogState([string] $Root, [string] $Seat) {
    $none = [pscustomobject]@{ Found = $false; Modified = $null; Pending = ''; Unreadable = $false }
    if (-not $Root -or -not (Test-Path -LiteralPath $Root)) { return $none }
    $needle = '"customTitle":"mailbot.' + $Seat + '"'
    $files = @(Get-ChildItem -LiteralPath $Root -Directory -Filter '*mailcrane*' -ErrorAction SilentlyContinue | ForEach-Object {
            Get-ChildItem -LiteralPath $_.FullName -Filter '*.jsonl' -File -ErrorAction SilentlyContinue } | Sort-Object LastWriteTimeUtc -Descending)
    foreach ($f in $files) {
        try {
            $stream = [IO.File]::Open($f.FullName, 'Open', 'Read', 'ReadWrite')
            try {
                $named = $false
                $reader = New-Object IO.StreamReader($stream, [Text.Encoding]::UTF8, $false, 4096, $true)
                for ($i = 0; $i -lt 40 -and -not $reader.EndOfStream; $i++) { if ($reader.ReadLine().Contains($needle)) { $named = $true; break } }
                if (-not $named) { continue }
                $take = [int][Math]::Min($stream.Length, 512KB)
                $null = $stream.Seek(-$take, 'End')
                $buf = New-Object byte[] $take
                $got = $stream.Read($buf, 0, $take)
                $text = [Text.Encoding]::UTF8.GetString($buf, 0, $got)
                $cut = $take -lt $stream.Length
            } finally { $stream.Dispose() }
            $lines = @($text.Split("`n"))
            if ($cut -and $lines.Count -gt 0) { $lines = @($lines | Select-Object -Skip 1) }   # the first line is cut off
            # A case-sensitive parser (ConvertFrom-Json in 5.1 throws on keys that differ only in case); the top-level
            # type is read from the parsed record, since nested "type" keys (progress records) match a text search.
            Add-Type -AssemblyName System.Web.Extensions
            $parser = New-Object System.Web.Script.Serialization.JavaScriptSerializer
            $parser.MaxJsonLength = [int]::MaxValue
            $parser.RecursionLimit = 1000
            # Walk back from the end: the newest conversation record decides. A parallel batch is one assistant record per
            # call, with the results after the last call, so collect every tool call back to the newest user record.
            $tools = @()
            $agentSince = $null
            $found = $false
            for ($i = $lines.Count - 1; $i -ge 0; $i--) {
                $line = $lines[$i].Trim()
                if (-not ($line.StartsWith('{') -and ($line -match '"type":"(assistant|user)"'))) { continue }
                try { $rec = $parser.DeserializeObject($line) } catch { return [pscustomobject]@{ Found = $true; Modified = $f.LastWriteTimeUtc; Pending = ''; Unreadable = $true } }   # never fall back to an older line
                if ($rec -isnot [System.Collections.IDictionary] -or "$($rec['type'])" -notin 'assistant', 'user' -or $rec['isSidechain'] -eq $true) { continue }
                $found = $true
                if ("$($rec['type'])" -eq 'user') { break }
                $msg = $rec['message']
                if ($msg -is [System.Collections.IDictionary] -and $msg['content'] -is [System.Collections.IEnumerable] -and $msg['content'] -isnot [string]) {
                    foreach ($c in @($msg['content'])) {
                        if ($c -is [System.Collections.IDictionary] -and "$($c['type'])" -eq 'tool_use') {
                            $tools += "$($c['name'])"
                            if ("$($c['name'])" -in 'Agent', 'Task') { try { $agentSince = ([datetime]::Parse("$($rec['timestamp'])", [Globalization.CultureInfo]::InvariantCulture, 'RoundtripKind')).ToUniversalTime() } catch { } }   # an unparsable time keeps the earlier one (the walk goes backwards, so it ends as the oldest)
                        }
                    }
                }
            }
            if (-not $found) { return [pscustomobject]@{ Found = $true; Modified = $f.LastWriteTimeUtc; Pending = ''; Unreadable = $true } }
            $sub = $null
            if ($tools.Count -gt 0 -and -not @($tools | Where-Object { $_ -notin 'Agent', 'Task' })) {
                # The call time is the oldest pending Agent record (the walk goes backwards, so the last one set); an
                # older sub-agent file from earlier in the session doesn't count.
                # No parsable time at all: no filter (every transcript counts).
                $sub = Read-SubAgentState (Join-Path (Join-Path $f.DirectoryName $f.BaseName) 'subagents') $agentSince
            }
            return [pscustomobject]@{ Found = $true; Modified = $f.LastWriteTimeUtc; Pending = ($tools -join ','); Unreadable = $false; Sub = $sub; AgentCallAt = $agentSince }
        } catch { return [pscustomobject]@{ Found = $true; Modified = $null; Pending = ''; Unreadable = $true } }   # unreadable: never fall back to an older log
    }
    return $none
}

# The per-seat file for the last-sweep time (#2640): each seat sees its own gap, so one seat's sweep never uses up
# another's GAP and REPORT DUE. $Seat is DEV_SYNC_SEAT; unset, the file is the per-user one.
function Get-SweepGapStatePath([string] $Dir, [string] $Seat) {
    $safe = ("$Seat" -replace '[^A-Za-z0-9._-]', '_')
    if ($safe) { return (Join-Path $Dir "pr-sweep-last-run-$safe.json") }
    return (Join-Path $Dir 'pr-sweep-last-run.json')
}
