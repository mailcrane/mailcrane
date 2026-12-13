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
  pushed since) and over 45 minutes old; at 90 minutes the row says to re-dispatch the owner.
- TUNNEL-DOWN: a cleared android/ PR is waiting on QA (the sweep row's Waiting is 'QA') while QA's emulator
  tunnel has been down for over 10 minutes. $Status is $null when emu.ps1 has no status command (skipped,
  quietly), else @{ Down = <bool>; Since = <datetime or $null> }.
#>

$AlertFlakyMinutes = 30
$AlertFindingsMinutes = 45
$AlertFindingsRedispatchMinutes = 90
$AlertTunnelMinutes = 10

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
function Get-FindingsStaleRows($Data, [datetime] $At, [string[]] $Held = @()) {
    $rows = @()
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
        $what = if ($age -gt $AlertFindingsRedispatchMinutes) { "re-dispatch the owner (dev_wake) with the open threads" } else { 'wake the owner if it is not on it' }
        $rows += New-AlertRow 'FINDINGS-STALE' "#$($pr.number)" "an unanswered review thread has sat $age min with no push since: $what."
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
