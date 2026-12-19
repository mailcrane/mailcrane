<#
.SYNOPSIS
Review's clearance of one commit (#690), shared by merge.ps1 and auto-queue.ps1.

.DESCRIPTION
Review clears a head by setting the commit status `mailbot-review/cleared` to success on that exact SHA.
Only a token with write access to the repository can set a commit status, so, unlike a comment on this
public repository, nobody else can fake one. It belongs to the commit, so a push needs a new one.

Dot-source this file. It needs Invoke-Gh (gh's stdout, or $null when gh fails) in the caller's scope.
#>

$ReviewStatusContext = 'mailbot-review/cleared'

# Marks "-Statuses not given" (#1838), apart from $null, which is a failed read.
$script:NoStatuses = [pscustomobject]@{ NoStatuses = $true }

# The statuses a helper decides from: the caller's list (@() or more; $null for a failed read) when -Statuses
# was given, else read now. Newest first, per_page=100 (not paged: the newest of each context is there).
function Resolve-HeadStatuses([string] $Repo, [string] $Head, $Statuses) {
    if (-not [object]::ReferenceEquals($Statuses, $script:NoStatuses)) { return $Statuses }
    return (Read-HeadStatuses $Repo $Head)
}

# When review cleared $Head, as a UTC DateTime, or $null when it hasn't: the newest
# mailbot-review/cleared status on the commit must be success and set by $Account, the fleet's account.
# With no account there's nothing to check the creator against, so nothing clears (#830): any writer
# could set the status.
# -Statuses (#1838): the head's statuses already read (Read-HeadStatuses), so pr-sweep reads them once per
# head; without it the statuses are read here. A $null -Statuses (a failed read) is not cleared.
function Get-ReviewClearance([string] $Repo, [string] $Head, [string] $Account, $Statuses = $script:NoStatuses) {
    if (-not "$Account".Trim()) { return $null }
    $list = Resolve-HeadStatuses $Repo $Head $Statuses
    if ($null -eq $list) { return $null }
    # Newest first; the newest one for the context decides (a later failure takes a clearance back).
    foreach ($s in $list) {
        if ($s.context -ne $ReviewStatusContext) { continue }
        if ($s.state -ne 'success') { return $null }
        if ("$($s.creator.login)" -ne "$Account".Trim()) { return $null }
        return ([datetime]$s.created_at).ToUniversalTime()
    }
    return $null
}

# Whether a check run is still going: a status other than COMPLETED, or, with no status, no conclusion.
function Test-RunUnfinished($Run) {
    if ("$($Run.status)") { return "$($Run.status)" -ne 'COMPLETED' }
    return -not "$($Run.conclusion)"
}

# A check run's time for "newest" (#968): when it completed, else when it started. GitHub reports an
# unfinished run's completedAt as 0001-01-01, which counts as not completed.
function Get-RunTime($Run) {
    foreach ($field in 'completedAt', 'startedAt') {
        $v = $Run.$field
        if (-not $v) { continue }
        try { $t = ([datetime]$v).ToUniversalTime() } catch { continue }
        if ($t.Year -gt 2000) { return $t }
    }
    return [datetime]::MinValue
}

# The newest of several runs of one check (#968): a head can carry two ci-ok runs when a run is
# cancelled by a newer one on the same commit, and the older one's failure must not decide.
# Any run still going wins: it's pending, whatever finished. Its start and another run's completion
# can't be compared (review on #969: an older success finishing at 14:30 would beat a newer run started
# at 14:10). Among finished runs, the latest completion; ties (no times, or the same time) go to a run
# that isn't a success, so not knowing never passes.
function Select-NewestRun($Runs) {
    $runs = @($Runs | Where-Object { $_ })
    if ($runs.Count -eq 0) { return $null }
    $going = @($runs | Where-Object { Test-RunUnfinished $_ })
    if ($going.Count -gt 0) { $runs = $going }
    $latest = ($runs | ForEach-Object { Get-RunTime $_ } | Measure-Object -Maximum).Maximum
    $newest = @($runs | Where-Object { (Get-RunTime $_) -eq $latest })
    $notOk = @($newest | Where-Object { "$($_.conclusion)" -ne 'SUCCESS' })
    if ($notOk.Count -gt 0) { return $notOk[0] }
    return $newest[0]
}

# The one workflow file whose ci-ok counts (#2447, #2531): the constant lives here only.
$CiWorkflowPath = '.github/workflows/ci.yml'

# The Actions run id in a check's details_url (.../actions/runs/<id>/job/<job>), or $null for anything else (a
# third-party status, an empty or malformed url, an id with non-digits).
function Get-RunId([string] $DetailsUrl) {
    if ("$DetailsUrl" -match '^https://github\.com/[^/]+/[^/]+/actions/runs/([1-9]\d*)(/|$)') { return $Matches[1] }
    return $null
}

# The workflow file a run belongs to (its `path`, e.g. .github/workflows/ci.yml), or $null when the lookup fails or
# answers nothing. $Cache (run id -> path) makes each run id one call.
function Get-RunWorkflowPath([string] $Repo, [string] $RunId, [hashtable] $Cache) {
    if (-not $Cache.ContainsKey($RunId)) {
        $p = Invoke-Gh @('api', "repos/$Repo/actions/runs/$RunId", '--jq', '.path')
        # A failure is not cached: a hiccup must not fail every later check of the same run.
        if ($null -eq $p -or -not "$p".Trim()) { return $null }
        $Cache[$RunId] = "$p".Trim()
    }
    return $Cache[$RunId]
}

# The rollup's runs (#2531) that belong to $Workflow, so a pull_request run of another workflow with a job named
# ci-ok can't pass the gate. A run whose details_url is no Actions run is dropped; a failed lookup returns $null
# (the caller refuses or reads it as not green, never as a pass). The path is an exact match, as in Read-HeadCiRuns.
function Select-CiWorkflowRuns([string] $Repo, $Runs, [hashtable] $Cache = @{}, [string] $Workflow = $CiWorkflowPath) {
    $kept = New-Object System.Collections.Generic.List[object]
    foreach ($run in @($Runs | Where-Object { $_ })) {
        $id = Get-RunId "$($run.detailsUrl)"
        if ($null -eq $id) { continue }
        # A run of another repository (a fork, a required workflow) is not ci.yml's: dropped, not looked up (it would 404).
        if ("$($run.detailsUrl)" -notmatch "^https://github\.com/$([regex]::Escape($Repo))/actions/runs/") { continue }
        $path = Get-RunWorkflowPath $Repo $id $Cache
        if ($null -eq $path) { return $null }
        if ($path -eq $Workflow) { $kept.Add($run) }
    }
    return , $kept.ToArray()
}

# The head commit's check runs named $Name (#2441), as Select-NewestRun reads them (the shape of a PR's
# statusCheckRollup: upper-case status and conclusion, startedAt, completedAt, detailsUrl), or $null when the read
# failed or can't be parsed (never "no runs": that is an empty list). A PR's rollup leaves out a run started by
# `gh workflow run ci.yml --ref <branch>` (rule 76, ready.ps1's fallback) although it is a check run on the
# commit, so merge.ps1 and pr-sweep.ps1 read both. Kept: runs on exactly $Head from the github-actions app. Not
# trusted: the run's event or branch (anyone who can push a branch controls its own ci.yml; review and the merge
# queue's run on merge_group close that, as they do for a pull_request run). Also kept only when the run's
# workflow file is $Workflow (#2447), so a job named ci-ok in another workflow can't stand in for it. --paginate reads every page, so
# 100+ runs of one name are never cut at the first page. The jq filter holds no double quotes (Windows
# PowerShell 5.1 drops them from a native argument): each run is one JSON line, made by @json.
function Read-HeadCiRuns([string] $Repo, [string] $Head, [string] $Name, [string] $Workflow = $CiWorkflowPath) {
    $filter = '.check_runs[] | {name: .name, status: .status, conclusion: .conclusion, started_at: .started_at, completed_at: .completed_at, details_url: .details_url, head_sha: .head_sha, slug: .app.slug} | @json'
    $raw = Invoke-Gh @('api', '--paginate', "repos/$Repo/commits/$Head/check-runs?check_name=$Name&per_page=100", '--jq', $filter)
    if ($null -eq $raw) { return $null }
    $runs = New-Object System.Collections.Generic.List[object]
    $paths = @{}
    foreach ($line in @("$raw" -split "\r?\n" | Where-Object { $_.Trim() })) {
        try { $r = $line | ConvertFrom-Json -ErrorAction Stop } catch { return $null }
        if ($null -eq $r -or $r -isnot [pscustomobject]) { return $null }
        if ("$($r.head_sha)" -ne $Head -or "$($r.slug)" -ne 'github-actions' -or "$($r.name)" -ne $Name) { continue }
        # Only a run of ci.yml (#2447): another workflow's job named like it must not pass the gate. A details_url
        # with no run id, or a lookup that fails, fails the read.
        $runId = Get-RunId "$($r.details_url)"
        if ($null -eq $runId) { return $null }
        $path = Get-RunWorkflowPath $Repo $runId $paths
        if ($null -eq $path) { return $null }
        if ($path -ne $Workflow) { continue }
        $runs.Add([pscustomobject]@{
                name = "$($r.name)"; status = "$($r.status)".ToUpperInvariant(); conclusion = "$($r.conclusion)".ToUpperInvariant()
                startedAt = "$($r.started_at)"; completedAt = "$($r.completed_at)"; detailsUrl = "$($r.details_url)"; workflowName = ''
            })
    }
    return , $runs.ToArray()
}

# The rollup's runs plus Read-HeadCiRuns' extra ones, minus any already in the rollup (the same detailsUrl).
function Merge-CiRuns($Rollup, $Extra) {
    $have = @(@($Rollup) | Where-Object { $_ -and "$($_.detailsUrl)" } | ForEach-Object { "$($_.detailsUrl)" })
    return @(@($Rollup | Where-Object { $_ }) + @(@($Extra) | Where-Object { $_ -and $have -notcontains "$($_.detailsUrl)" }))
}

$QaStatusContext = 'mailbot-qa/passed'

# When QA passed $Head (#762), as @{ At; Level }, or $null: the newest mailbot-qa/passed status on the
# commit must be success and set by $Account; with no account, nothing passes (#830). Like review's
# clearance, it belongs to the commit QA tested, so it can't pass a head QA never saw (rule 100).
function Get-QaPass([string] $Repo, [string] $Head, [string] $Account, $Statuses = $script:NoStatuses) {
    if (-not "$Account".Trim()) { return $null }
    $list = Resolve-HeadStatuses $Repo $Head $Statuses
    if ($null -eq $list) { return $null }
    foreach ($s in $list) {
        if ($s.context -ne $QaStatusContext) { continue }
        if ($s.state -ne 'success') { return $null }
        if ("$($s.creator.login)" -ne "$Account".Trim()) { return $null }
        return @{ At = ([datetime]$s.created_at).ToUniversalTime(); Level = "$($s.description)" }
    }
    return $null
}

# $Head's statuses, newest first, or $null when the read failed (review of #1837). A commit with no statuses
# is an empty list, not $null, so a guard that must fail closed can tell "nothing set" from "couldn't read".
function Read-HeadStatuses([string] $Repo, [string] $Head) {
    $raw = Invoke-Gh @('api', "repos/$Repo/commits/$Head/statuses?per_page=100")
    if ($null -eq $raw) { return $null }
    try { $parsed = $raw | ConvertFrom-Json -ErrorAction Stop } catch { return $null }
    # Windows PowerShell hands a JSON array on as one object: foreach unrolls it.
    $list = @(foreach ($s in $parsed) { $s })
    return , $list
}

# The newest status of $Context in $Statuses (Read-HeadStatuses' list) when it's in $State and set by
# $Account, else $null. The newest one for the context decides; with no account nothing counts (#830).
function Find-FleetStatus($Statuses, [string] $Context, [string] $State, [string] $Account) {
    if (-not "$Account".Trim()) { return $null }
    foreach ($s in @($Statuses)) {
        if ($s.context -ne $Context) { continue }
        if ($s.state -ne $State) { return $null }
        if ("$($s.creator.login)" -ne "$Account".Trim()) { return $null }
        return $s
    }
    return $null
}

$ReviewFindingsContext = 'mailbot-review/findings'
$QaFindingsContext = 'mailbot-qa/findings'

# The state of the findings recorded on $Head in $Context (#1822), or $null when there are none to show:
# @{ At; Description } when the newest status of the context is a failure set by $Account (open findings),
# @{ AnsweredAt } when it's a success set by $Account (answered without a push). Another creator, or no
# account (#830), gives $null. A $SettledBy success by $Account newer than the findings (review's clearance,
# QA's pass) settles them, and they stay settled if it's revoked later: a revoke asks for a new look, not
# for the old findings back (review of #1837). A failed read gives $null. Only pr-sweep reads this: no gate
# does, so a forged one can only relabel whose turn a PR is.
function Get-FindingsState([string] $Repo, [string] $Head, [string] $Account, [string] $Context, [string] $SettledBy, $Statuses = $script:NoStatuses) {
    if (-not "$Account".Trim()) { return $null }
    $statuses = Resolve-HeadStatuses $Repo $Head $Statuses
    if ($null -eq $statuses) { return $null }
    # Newest first; the newest one for the context decides (a second round, or -Answered).
    foreach ($s in $statuses) {
        $byFleet = "$($s.creator.login)" -eq "$Account".Trim()
        if ($s.context -eq $SettledBy -and $s.state -eq 'success' -and $byFleet) { return $null }
        if ($s.context -ne $Context) { continue }
        if (-not $byFleet) { return $null }
        $at = ([datetime]$s.created_at).ToUniversalTime()
        if ($s.state -eq 'failure') { return @{ At = $at; Description = "$($s.description)" } }
        if ($s.state -eq 'success') { return @{ AnsweredAt = $at } }
        return $null
    }
    return $null
}

# Open findings on $Head in $Context, as @{ At; Description }, or $null (see Get-FindingsState).
function Get-FindingsStatus([string] $Repo, [string] $Head, [string] $Account, [string] $Context, [string] $SettledBy, $Statuses = $script:NoStatuses) {
    $state = Get-FindingsState $Repo $Head $Account $Context $SettledBy $Statuses
    if ($state -and $state.ContainsKey('At')) { return $state }
    return $null
}

# Review's findings on $Head (findings.ps1's mailbot-review/findings); a clearance settles them.
function Get-ReviewFindings([string] $Repo, [string] $Head, [string] $Account, $Statuses = $script:NoStatuses) {
    return (Get-FindingsStatus $Repo $Head $Account $ReviewFindingsContext $ReviewStatusContext $Statuses)
}

# QA's findings on $Head (qa-pass.ps1 -Fail's mailbot-qa/findings); a QA pass settles them.
function Get-QaFindings([string] $Repo, [string] $Head, [string] $Account, $Statuses = $script:NoStatuses) {
    return (Get-FindingsStatus $Repo $Head $Account $QaFindingsContext $QaStatusContext $Statuses)
}

# QA's findings on $Head for pr-sweep: open (@{ At; Description }), answered without a push (@{ AnsweredAt },
# which restarts the QA-STALL clock), or $null.
function Get-QaFindingsState([string] $Repo, [string] $Head, [string] $Account, $Statuses = $script:NoStatuses) {
    return (Get-FindingsState $Repo $Head $Account $QaFindingsContext $QaStatusContext $Statuses)
}