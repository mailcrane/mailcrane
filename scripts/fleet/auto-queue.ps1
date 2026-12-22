<#
.SYNOPSIS
Queues every fleet PR that review cleared at its head and that passes merge.ps1's guards (#690).

.DESCRIPTION
The lead's merge step, run automatically by .github/workflows/auto-queue.yml. For each open PR with the
fleet PR (into main or website) it checks, in order:

1. it has the `fleet` label, and no `wip` or `hold`;
2. it isn't already in the merge queue or set to auto-merge. One that is, on a head newer than the arm, is
   re-checked (#1111): without review's clearance (and QA's pass for android/) on that head, auto-merge goes
   off and it leaves the queue, with one note. One armed on its current head (by hand, or merge.ps1) is left
   alone, as before;
3. review cleared its current head: the commit status `mailbot-review/cleared` is success on that SHA,
   set by the fleet's account. That status is the only clearance: it needs write access, so nobody
   outside can fake one on this public repository, and it belongs to the commit, so it can't go stale
   when the head moves: a head pushed after clearance has no status and isn't queued (#1078; pinned by
   auto-queue.test.ps1's node 15, "cleared at an older commit; the head moved on"). Only review carries
   a clearance forward, with clear.ps1, after merge-check.ps1 reports an unedited merge or rebase. The
   `review-cleared` label is for people to see; it decides nothing (#758);
4. the merge queue hasn't ejected it since that clearance (compared by time, so a broken PR can't loop
   through the queue). A deliberate dequeue (reason `manual`) isn't an ejection: that PR is held by its
   `wip` or `hold` label and queued again once the label comes off (#927). The first run that sees the removal also takes the `review-cleared` label off
   and posts the one note about it; later runs skip the PR quietly;
5. it shares no file with a PR in the merge queue (or one this run queued) on the same base (#2361): the queue
   builds each entry on the one ahead, and two that change one file can go UNMERGEABLE inside it. It waits
   (a printed line, one note per head, no label change) and is queued by the run that finds the one ahead
   gone. Files are compared by path, the first 100 of each PR; a rename's old path isn't listed, so a
   rename against an edit isn't seen. A queued PR in state UNMERGEABLE, or one a re-check just took out,
   holds nobody; a waiting PR holds nobody either;
6. no older cleared PR changes one of its Rust or Kotlin source files (#2686): of two cleared PRs on one file only the
   older is queued (pr-overlap.ps1), even while it is still held by CI, QA or a thread; the newer prints "waits for
   #<m>, overlapping files", gets one note per head and is queued by the run that finds the older gone. A candidate
   cleared over 24 hours ago stops holding anyone. A PR whose full file list can't be read makes no claim either way;
and then hands over to merge.ps1 -Pr <n> -ReviewedHead <head>, which checks everything else (open, base
main or website, author, the clearance again, every "Depends on #N" done (#647), not a draft, CI green
on the head, no conflict, no open threads, the android/ QA gate, website PRs only touching the site) and queues it, or squash-merges a
website PR, with --match-head-commit. merge.ps1 stays the one place those guards live; the lead still
runs it by hand.

Every decision is printed, one line per PR. A refusal, or an error queueing one PR (merge.ps1 exit 1,
such as gh pr merge failing), belongs to that PR, not to the run (#871): it is printed, an error also
as a workflow warning, and the PR gets one note per head saying why; the loop goes on to the next PR,
and the PR is looked at again on the next run. Exit code: 0, or 1 only when the PR list couldn't be read
or merge.ps1 ended in a way it never does (a crash), so one PR's problem doesn't turn every run red.

The `gh` it runs can be swapped through $env:AUTO_QUEUE_GH, and merge.ps1's through $env:MERGE_PS1_GH,
which is how auto-queue.test.ps1 checks each case.

.EXAMPLE
scripts/fleet/auto-queue.ps1 -DryRun
#>
[CmdletBinding(PositionalBinding = $false)]
param(
    [string] $Repo = 'mailcrane/mailcrane',
    # Check everything and say what would be queued, without queueing or changing labels.
    [switch] $DryRun
)

$gh = if ($env:AUTO_QUEUE_GH) { $env:AUTO_QUEUE_GH } else { 'gh' }
$merge = Join-Path $PSScriptRoot 'merge.ps1'
$account = "$env:MERGE_FLEET_ACCOUNT".Trim()
# Without the fleet's account no clearance can be checked (#830). Its workflow sets it from FLEET_ACCOUNT;
# an empty one queues nothing.
if (-not $account) { Write-Output "auto-queue: MERGE_FLEET_ACCOUNT is empty, so no clearance can be checked: nothing queued."; exit 2 }

# gh, with one retry on an HTTP 5xx and its status printed on any failure (gh-call.ps1, #960).
. (Join-Path $PSScriptRoot 'gh-call.ps1')
# -Once: no 5xx retry, for a comment, which a retry could post twice.
function Invoke-Gh([string[]] $Arguments, [switch] $Once) { Invoke-GhCall $gh $Arguments -Once:$Once }
. (Join-Path $PSScriptRoot 'review-clearance.ps1')
. (Join-Path $PSScriptRoot 'release-window.ps1')
. (Join-Path $PSScriptRoot 'issue-refs.ps1')
. (Join-Path $PSScriptRoot 'queued-rules.ps1')
. (Join-Path $PSScriptRoot 'pr-overlap.ps1')   # Get-SourceOverlaps (#2686)

$query = @'
query($o: String!, $n: String!) {
  repository(owner: $o, name: $n) {
    pullRequests(states: OPEN, labels: ["fleet"], first: 100) {
      nodes {
        id number baseRefName headRefOid isDraft body
        author { login }
        closingIssuesReferences(first: 50) { nodes { number repository { name owner { login } } } }
        labels(first: 30) { nodes { name } }
        files(first: 100) { totalCount nodes { path } }
        commits(last: 1) { nodes { commit { committedDate } } }
        mergeQueueEntry { state enqueuedAt }
        autoMergeRequest { enabledAt }
        timelineItems(last: 5, itemTypes: [REMOVED_FROM_MERGE_QUEUE_EVENT]) {
          nodes { ... on RemovedFromMergeQueueEvent { createdAt reason } }
        }
      }
    }
  }
}
'@
$owner, $name = $Repo.Split('/', 2)
# The query goes in a file: a multi-line argument doesn't survive Windows PowerShell's native calls.
$queryFile = [IO.Path]::GetTempFileName()
[IO.File]::WriteAllText($queryFile, $query)
try {
    $raw = Invoke-Gh @('api', 'graphql', '-F', "query=@$queryFile", '-f', "o=$owner", '-f', "n=$name")
} finally {
    Remove-Item -Force -LiteralPath $queryFile -ErrorAction SilentlyContinue
}
if ($null -eq $raw) { Write-Output "auto-queue: can't list $Repo's pull requests."; exit 1 }
$prs = @(($raw | ConvertFrom-Json).data.repository.pullRequests.nodes)
if ($prs.Count -eq 0) { Write-Output 'auto-queue: no open fleet PR.'; exit 0 }

# Through a file: Windows PowerShell splits a native argument holding double quotes (#811).
function Add-Comment([int] $Number, [string] $Body) {
    $file = [IO.Path]::GetTempFileName()
    try {
        [IO.File]::WriteAllText($file, $Body, (New-Object Text.UTF8Encoding $false))
        Invoke-Gh @('pr', 'comment', "$Number", '--repo', $Repo, '--body-file', $file) -Once | Out-Null
    } finally {
        Remove-Item -Force -LiteralPath $file -ErrorAction SilentlyContinue
    }
}

# Says once per head why a cleared PR wasn't queued (#871). The marker only stops a repeat note: someone
# who writes it in a comment can at most silence this note, never queue or block anything (rule 96), so
# the comment's author isn't checked. When the comments can't be read, no note: better none than one a run.
function Add-HeadNote([int] $Number, [string] $Head, [string] $Reason, [string] $Kind = 'note') {
    # A wait has its own marker (#2361): a refusal on the same head, once the PR ahead has merged, still gets its note.
    $marker = "<!-- auto-queue-$Kind $Head -->"
    $raw = Invoke-Gh @('pr', 'view', "$Number", '--repo', $Repo, '--json', 'comments')
    if ($null -eq $raw) { Write-Output "auto-queue: #$Number | can't read its comments, so no note this run."; return }
    $comments = @(($raw | ConvertFrom-Json).comments)
    if (@($comments | Where-Object { "$($_.body)".Contains($marker) }).Count -gt 0) { return }
    Add-Comment $Number "**auto-queue:** cleared at $($Head.Substring(0, 7)), but not queued: $Reason It's tried again on every run; this note isn't repeated for this head (#871).`n`n$marker"
}

# Why a PR that's queued or armed for auto-merge mustn't stay so, or $null (#1111): review's clearance and,
# for an android/ diff, QA's pass must be on its current head, as merge.ps1 checked them on the head it
# queued. A later head (a merge of main) keeps auto-merge armed; this re-checks it every run, as a backstop
# for the head-moved job, and ci-ok's queue gate is the last word. The GraphQL list holds 100 files: for a
# longer one the full list is read from the REST API (Resolve-PrFiles, #2435), and only a list that can't be read
# in full (a failed or short read) is counted as touching android/.
# Returns $null when it's covered, the reason when it isn't, or '?' when the statuses can't be read (a
# GitHub hiccup is never a reason to disarm). One read of the head's statuses serves both checks, with the
# rules of review-clearance.ps1's helpers: the newest status of each context decides, success by the fleet's
# account.
function Get-ArmedProblem($Pr) {
    $short = "$($Pr.headRefOid)".Substring(0, 7)
    $raw = Invoke-Gh @('api', "repos/$Repo/commits/$($Pr.headRefOid)/statuses?per_page=100")
    if ($null -eq $raw) { return '?' }
    # Enumerated: Windows PowerShell's ConvertFrom-Json hands a JSON array over as one object.
    $statuses = @(($raw | ConvertFrom-Json) | ForEach-Object { $_ })
    $passed = {
        param([string] $Context)
        $s = @($statuses | Where-Object { $_.context -eq $Context }) | Select-Object -First 1
        $s -and $s.state -eq 'success' -and "$($s.creator.login)" -eq "$account".Trim()
    }
    if (-not (& $passed $ReviewStatusContext)) { return "review hasn't cleared its head $short" }
    $paths = @($Pr.files.nodes | ForEach-Object { "$($_.path)" })
    # More files than listed: read them all (no call for a PR of 100 files or fewer), never for website, whose own
    # rule keeps a PR to website/ and changelog fragments. A list that can't be read in full may hide android/ files,
    # as merge.ps1 counts it; a renamed file's old path counts too.
    $cutShort = $false
    if ($Pr.baseRefName -ne 'website' -and [int]$Pr.files.totalCount -gt $paths.Count) {
        $resolved = Resolve-PrFiles $Repo ([int]$Pr.number) $paths ([int]$Pr.files.totalCount)
        $paths = @($resolved.Files) + @($resolved.Previous)
        $cutShort = -not $resolved.Full
    }
    $android = $cutShort -or @($paths | Where-Object { $_ -like 'android/*' }).Count -gt 0
    if ($android -and -not (& $passed $QaStatusContext)) { return "QA hasn't passed its head $short" }
    return $null
}

# Takes a PR out of auto-merge and the queue, with one note per head (#1111). The note's marker only stops a
# repeat (rule 96).
# One PR's failure is that PR's (#871): a warning, not a red run. The note says only what was done.
function Clear-Armed($Pr, [string] $Why, [string] $BodyTag = '') {
    $n = $Pr.number
    $done = @()
    if ($Pr.autoMergeRequest) {
        if ($null -eq (Invoke-Gh @('pr', 'merge', "$n", '--repo', $Repo, '--disable-auto'))) {
            Write-Output "::warning title=auto-queue: #$n::can't turn auto-merge off (#1111)."
        } else { $done += 'auto-merge is off' }
    }
    if ($Pr.mergeQueueEntry) {
        $mutation = 'mutation($id: ID!) { dequeuePullRequest(input: { id: $id }) { clientMutationId } }'
        if ($null -eq (Invoke-Gh @('api', 'graphql', '-f', "query=$mutation", '-f', "id=$($Pr.id)"))) {
            Write-Output "::warning title=auto-queue: #$n::can't take it out of the merge queue (#1111)."
        } else { $done += "it's out of the queue" }
    }
    if ($done.Count -eq 0) { return }
    $marker = "<!-- $DisarmMarker $($Pr.headRefOid) -->"
    $raw = Invoke-Gh @('pr', 'view', "$n", '--repo', $Repo, '--json', 'comments')
    if ($null -eq $raw) { return }
    $comments = @((($raw | ConvertFrom-Json).comments))
    if ($BodyTag) {
        # A body edit (#1650): a note for every real disarm (a repeat run finds nothing left to turn off and returns
        # above). A note is needed each time: Test-OwnDequeue reads its base marker, so this dequeue isn't taken for
        # an ejection when the body goes stray again on the same head. The tag names the stray set.
        $tagMarker = "<!-- auto-queue-body $($Pr.headRefOid) $BodyTag -->"
        Add-Comment $n "**auto-queue:** $Why, so $($done -join ' and '). Fix what it names (for a closing reference, name the issue on a ``Closes #n`` line at the top of the body, or reword the mention or unlink it); auto-queue re-queues the PR by itself once it is right, with no new commit (#1650, #2192, #2193, #2194, #2195).`n`n$marker$tagMarker"
        return
    }
    # One note per head, whichever of the two wrote it (the head-moved job's marker counts too).
    $other = "<!-- $HeadMovedMarker $($Pr.headRefOid) -->"
    if (@($comments | Where-Object { "$($_.body)".Contains($marker) -or "$($_.body)".Contains($other) }).Count -gt 0) { return }
    Add-Comment $n "**auto-queue:** new head $("$($Pr.headRefOid)".Substring(0, 7)): $Why, so $($done -join ' and ') until review and QA cover it. auto-queue re-queues it by itself (#1111, #690).`n`n$marker"
}

# The re-check of a queued or armed PR (#1650, #2192-#2195): what merge.ps1 judged when it queued the PR can change
# with no new commit (the body, the labels, a dependency, the release window). The same rules as merge.ps1, through
# Get-QueuedProblems. Returns the problems ({Key; Text; Short}), @() when none, or $null when the body wasn't in the
# answer (never a reason to disarm). An unreadable dependency or window is no reason either: the PR stays as it is.
function Get-ArmedProblems($Pr) {
    if ($null -eq $Pr.body) { return $null }
    $files = @($Pr.files.nodes | ForEach-Object { $_.path })
    $info = [pscustomobject]@{
        Number = [int]$Pr.number; Body = "$($Pr.body)"; Author = "$($Pr.author.login)"; Base = "$($Pr.baseRefName)"
        Labels = @($Pr.labels.nodes | ForEach-Object { $_.name }); Files = $files
        Total = $(if ($null -ne $Pr.files.totalCount) { [int]$Pr.files.totalCount } else { $files.Count })
        Linked = @($Pr.closingIssuesReferences.nodes)
    }
    # The window was asked once for this run, and a failed ask is $null: no PR is disarmed on it.
    return , @(Get-QueuedProblems $info $Repo { $script:windowState })
}

# The markers of auto-queue's own dequeues (this script's and the head-moved job's): the removal `$At` was
# auto-queue's own when one of their notes for this head was posted within two minutes of it, by a bot (the
# app or github-actions) or the fleet's account (#1111). Anyone else's comment, or an old note, never counts
# (rule 96): a later real ejection of the same head is still one.
$DisarmMarker = 'auto-queue-disarmed'
$HeadMovedMarker = 'auto-queue-head-moved'
function Test-OwnDequeue([int] $Number, [string] $Head, [datetime] $At) {
    $raw = Invoke-Gh @('pr', 'view', "$Number", '--repo', $Repo, '--json', 'comments')
    if ($null -eq $raw) { return $false }
    foreach ($c in @(($raw | ConvertFrom-Json).comments)) {
        $body = "$($c.body)"
        if (-not ($body.Contains("<!-- $DisarmMarker $Head -->") -or $body.Contains("<!-- $HeadMovedMarker $Head -->"))) { continue }
        $login = "$($c.author.login)"
        if (-not ($login -eq 'github-actions' -or $login -match '\[bot\]$' -or $login -match '^app/' -or $login -eq "$account".Trim())) { continue }
        if (-not $c.createdAt) { continue }
        $gap = ([datetime]$c.createdAt).ToUniversalTime() - $At
        if ([math]::Abs($gap.TotalMinutes) -le 2) { return $true }
    }
    return $false
}

# Whether the PR's head is newer than its arm or queue entry: a push after merge.ps1 queued it (#1111). One
# armed on its current head (by hand, or merge.ps1) is left alone: the maintainer and the fleet share one
# account, so the arm's author can't tell them apart. Unknown times count as newer.
function Test-MovedSinceArmed($Pr) {
    $armed = if ($Pr.autoMergeRequest.enabledAt) { $Pr.autoMergeRequest.enabledAt } else { $Pr.mergeQueueEntry.enqueuedAt }
    $committed = @($Pr.commits.nodes)[0].commit.committedDate
    if (-not $armed -or -not $committed) { return $true }
    return ([datetime]$committed).ToUniversalTime() -gt ([datetime]$armed).ToUniversalTime()
}

# The release window is the same for every PR: one gh call per run, and merge.ps1 takes the answer. Set
# only around each merge.ps1 call, so a local run never leaves a stale answer in the caller's shell.
$windowState = Get-ReleaseWindow $Repo
$releaseWindow = if ($null -eq $windowState -or $windowState) { '1' } else { '0' }

$errors = 0
# The files held by PRs in the merge queue (or armed, #2686), or queued by this run (#2361): {Pr; Base; Paths}. A PR already in the
# queue counts unless the queue is on its way to ejecting it (UNMERGEABLE). Slashes are normalised, nothing else:
# git compares paths case-sensitively.
function Get-PrPaths($Pr) { @($Pr.files.nodes | ForEach-Object { "$($_.path)" -replace '\\', '/' } | Where-Object { $_ }) }
$queuedFiles = New-Object System.Collections.Generic.List[object]
foreach ($q in $prs) {
    # A PR armed for auto-merge but not yet in the queue (its checks still run) holds its files as well (#2686): it
    # enters the queue as soon as they pass, and a newer PR queued meanwhile would land ahead of it.
    if (($q.mergeQueueEntry -and "$($q.mergeQueueEntry.state)" -ne 'UNMERGEABLE') -or (-not $q.mergeQueueEntry -and $q.autoMergeRequest)) {
        $queuedFiles.Add([pscustomobject]@{ Pr = [int]$q.number; Base = "$($q.baseRefName)"; Paths = @(Get-PrPaths $q) })
    }
}
# The queue's removal of a PR after review cleared it, or $null (the rules are in the loop below): shared by the
# candidate pass and the loop, each PR's answer kept in $ejection so Test-OwnDequeue's comment read happens once.
function Get-Ejection($Pr, [datetime] $ClearedAt) {
    $notEjections = @('manual', 'merged')
    $removed = @($Pr.timelineItems.nodes | Where-Object { $_.createdAt -and "$($_.reason)" -notin $notEjections } |
            Sort-Object { [datetime]$_.createdAt }) | Select-Object -Last 1
    # auto-queue's own dequeue of this head (a re-check, or the head-moved job) isn't an ejection (#1111).
    if ($removed -and ([datetime]$removed.createdAt).ToUniversalTime() -gt $ClearedAt -and
        -not (Test-OwnDequeue ([int]$Pr.number) "$($Pr.headRefOid)" ([datetime]$removed.createdAt).ToUniversalTime())) {
        return $removed
    }
    return $null
}
# The cleared candidates (#2686): fleet label, no wip/hold, not a draft, not queued or armed, review's clearance on
# the head, not ejected since. Each PR's status lookup is kept in $clearance for the loop. A candidate's files are
# the first 100, or the full list when it has more (Resolve-PrFiles); a list that can't be read in full is $null: no
# claim either way. $overlaps: one row per PR that waits for an older candidate, from pr-overlap.ps1.
$clearance = @{}
$ejection = @{}
$candidates = New-Object System.Collections.Generic.List[object]
foreach ($c in $prs) {
    $cn = [int]$c.number
    if ($clearance.ContainsKey($cn)) { continue }
    $cl = @($c.labels.nodes | ForEach-Object { $_.name })
    if ($cl -notcontains 'fleet' -or $c.mergeQueueEntry -or $c.autoMergeRequest -or $c.isDraft) { continue }
    if (@($cl | Where-Object { $_ -in 'wip', 'hold' }).Count -gt 0) { continue }
    $at = Get-ReviewClearance $Repo $c.headRefOid $account
    $clearance[$cn] = $at
    if (-not $at) { continue }
    $ej = Get-Ejection $c $at
    $ejection[$cn] = $ej
    if ($ej) { continue }
    $cp = @($c.files.nodes | ForEach-Object { "$($_.path)" } | Where-Object { $_ })
    if ($c.baseRefName -ne 'website' -and [int]$c.files.totalCount -gt $cp.Count) {
        $res = Resolve-PrFiles $Repo $cn $cp ([int]$c.files.totalCount)
        $cp = if ($res.Full) { @($res.Files) } else { $null }
    }
    # The open PRs its body says it depends on: merge.ps1 refuses it until they merge, so it holds none of them (#2686).
    $deps = @()
    if ("$($c.body)" -match '(?i)depends\s+on') {
        $deps = @((Get-OpenDependencies $Repo "$($c.body)") | ForEach-Object { "$_" } | Where-Object { $_ -match '^#(\d+)$' } | ForEach-Object { [int]($_.Substring(1)) })
    }
    $candidates.Add([pscustomobject]@{ Number = $cn; Base = "$($c.baseRefName)"; Paths = $cp; ClearedAt = ([datetime]$at).ToUniversalTime(); DependsOn = $deps })
}
$overlaps = @(Get-SourceOverlaps $candidates.ToArray())
# One row per PR not queued, for the job summary: the coach counts refusals per PR from it (#871).
$notQueued = New-Object System.Collections.Generic.List[string]
# Each queued PR changes main for the next, so in ascending order, like the lead.
foreach ($pr in ($prs | Sort-Object number)) {
    $n = $pr.number
    $short = "$($pr.headRefOid)".Substring(0, 7)
    $labels = @($pr.labels.nodes | ForEach-Object { $_.name })
    if ($labels -notcontains 'fleet') { Write-Output "auto-queue: #$n skipped: no fleet label."; continue }
    if ($pr.mergeQueueEntry -or $pr.autoMergeRequest) {
        # What merge.ps1 judged first (#1650, #2192-#2195): the body, the labels and the dependencies change with no
        # new commit, so the armed-on-this-head skip below must not hide it. A hold label doesn't excuse it either.
        $problems = Get-ArmedProblems $pr
        if ($null -ne $problems -and @($problems).Count -gt 0) {
            $why = (@($problems | ForEach-Object { "$($_.Short)".TrimEnd('.') }) -join '; ')
            $tag = (@($problems | ForEach-Object { $_.Key }) -join ',')
            Write-Output "auto-queue: #$n disarmed: $why."
            if (-not $DryRun) { Clear-Armed $pr $why $tag }
            [void]$queuedFiles.RemoveAll([Predicate[object]] { param($h) $h.Pr -eq [int]$n })
            continue
        }
        # Re-checked on its current head, not skipped, held or not (#1111).
        if (-not (Test-MovedSinceArmed $pr)) { Write-Output "auto-queue: #$n skipped: already queued (armed on this head)."; continue }
        $why = Get-ArmedProblem $pr
        if (-not $why) { Write-Output "auto-queue: #$n skipped: already queued."; continue }
        if ($why -eq '?') { Write-Output "auto-queue: #$n skipped: queued, and its head's statuses can't be read this run."; continue }
        Write-Output "auto-queue: #$n disarmed: $why."
        if (-not $DryRun) { Clear-Armed $pr $why }
        [void]$queuedFiles.RemoveAll([Predicate[object]] { param($h) $h.Pr -eq [int]$n })
        continue
    }
    $hold = @($labels | Where-Object { $_ -in 'wip', 'hold' })
    if ($hold.Count -gt 0) { Write-Output "auto-queue: #$n skipped: labelled $($hold -join ', ')."; continue }
    # A draft can't be queued; it isn't worth a status lookup.
    if ($pr.isDraft) { continue }

    $clearedAt = if ($clearance.ContainsKey([int]$n)) { $clearance[[int]$n] } else { Get-ReviewClearance $Repo $pr.headRefOid $account }
    if (-not $clearedAt) {
        # Only worth a line when the label says otherwise: most open PRs simply aren't cleared yet.
        if ($labels -contains 'review-cleared') {
            Write-Output "auto-queue: #$n skipped: labelled review-cleared, but no $ReviewStatusContext status clears its head $short."
        }
        continue
    }

    # Only an ejection counts (failed checks, a conflict, a failed merge group). A deliberate dequeue
    # (`manual`, rule 105) isn't one: a PR held back that way stays out by its `wip` or `hold` label, and is
    # queued again once the label comes off, on the same cleared head (#927). `merged` is the queue's own
    # removal of a PR it merged. The reasons are GitHub's RemovedFromMergeQueueEvent.reason values.
    $removed = if ($ejection.ContainsKey([int]$n)) { $ejection[[int]$n] } else { Get-Ejection $pr $clearedAt }
    if ($removed) {
        Write-Output "auto-queue: #$n skipped: the merge queue removed it ($($removed.reason)) after review cleared $short; it needs a fix and a new clearance."
        # The label still on means this is the first run to see it: take it off and post the one note.
        if (-not $DryRun -and $labels -contains 'review-cleared') {
            Invoke-Gh @('pr', 'edit', "$n", '--repo', $Repo, '--remove-label', 'review-cleared') | Out-Null
            # The one note about an eviction (the rebase fan-out, #701, posts none).
            Add-Comment $n "**auto-queue:** the merge queue removed this PR ($($removed.reason)) after review cleared $short. Fix it and push; review re-clears the new head, and auto-queue re-queues it (#690)."
        }
        continue
    }

    # A PR ahead in the queue that changes one of its files: wait for it, as a wait and not a refusal (#2361).
    $mine = @(Get-PrPaths $pr)
    $ahead = $null; $sharedFile = $null
    foreach ($h in @($queuedFiles | Where-Object { $_.Base -eq "$($pr.baseRefName)" -and $_.Pr -ne [int]$n } | Sort-Object Pr)) {
        $hit = @($mine | Where-Object { $h.Paths -ccontains $_ }) | Select-Object -First 1
        if ($hit) { $ahead = $h.Pr; $sharedFile = $hit; break }
    }
    if ($ahead) {
        Write-Output "auto-queue: #$n waits for #$ahead (queued, same file $sharedFile)."
        $notQueued.Add("| #$n | $short | waits | #$ahead is queued, same file $(("$sharedFile") -replace '\|', '/') |")
        if (-not $DryRun) { Add-HeadNote $n "$($pr.headRefOid)" "it changes ``$sharedFile``, as #$ahead does, and #$ahead is in the merge queue ahead of it, so the queue could not merge both. It is queued once #$ahead has merged (#2361)." 'wait' }
        continue
    }

    # An older cleared PR, not queued yet, that changes one of its source files: wait for it (#2686).
    $overlap = @($overlaps | Where-Object { $_.Newer -eq [int]$n }) | Select-Object -First 1
    if ($overlap) {
        Write-Output "auto-queue: #$n waits for #$($overlap.Older), overlapping files ($($overlap.File))."
        $notQueued.Add("| #$n | $short | waits | #$($overlap.Older) is cleared and changes the same file $(("$($overlap.File)") -replace '\|', '/') |")
        if (-not $DryRun) { Add-HeadNote $n "$($pr.headRefOid)" "it changes ``$($overlap.File)``, as #$($overlap.Older) does, and #$($overlap.Older) is cleared and older, so only it is queued first. It waits for #$($overlap.Older), overlapping files, and is queued once #$($overlap.Older) has merged (#2686)." 'wait' }
        continue
    }

    $hostExe = (Get-Process -Id $PID).Path
    # One array, so -DryRun goes through as one argument (splatting a lone string doesn't).
    [string[]] $mergeArgs = @('-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', $merge,
        '-Pr', "$n", '-ReviewedHead', "$($pr.headRefOid)", '-Repo', $Repo)
    if ($DryRun) { $mergeArgs += '-DryRun' }
    $savedWindow = $env:RELEASE_WINDOW
    $savedKnown = $env:RELEASE_WINDOW_KNOWN
    try {
        $env:RELEASE_WINDOW = $releaseWindow
        $env:RELEASE_WINDOW_KNOWN = '1'
        $out = & $hostExe @mergeArgs
        $code = $LASTEXITCODE
    } finally {
        $env:RELEASE_WINDOW = $savedWindow
        $env:RELEASE_WINDOW_KNOWN = $savedKnown
    }
    $out | ForEach-Object { Write-Output "auto-queue: #$n | $_" }
    if ($code -eq $GhRateLimitedExit) {
        # GitHub's rate limit stopped merge.ps1 (#1019, rule 128): no more calls this run, so the limit can
        # clear; the next run picks up where this one stopped.
        Write-Output "::warning title=auto-queue: rate-limited::GitHub's rate limit stopped merge.ps1 on #${n}: no more PRs this run (rule 128)."
        break
    }
    if ($code -eq 1 -or $code -eq 2) {
        # merge.ps1's own reason line: "merge: #<n> refused: ..." or "merge: error: ...".
        $reason = @($out | ForEach-Object { "$_" } | Where-Object { $_ -match '^merge: (#\d+ refused|error): ' }) | Select-Object -Last 1
        if (-not $reason) { $reason = "merge.ps1 exited $code without saying why." }
        $reason = $reason -replace '^merge: (#\d+ refused: )?', ''
        if ($code -eq 1) { Write-Output "::warning title=auto-queue: #$n not queued::$reason" }
        $kind = if ($code -eq 1) { 'error' } else { 'refused' }
        $notQueued.Add("| #$n | $short | $kind | $($reason -replace '\|', '/') |")
        if (-not $DryRun) { Add-HeadNote $n "$($pr.headRefOid)" $reason }
    } elseif ($code -ne 0) {
        $errors++
    } elseif (-not $DryRun) {
        # Queued by this run: the PRs after it in the list wait for it (#2361).
        $queuedFiles.Add([pscustomobject]@{ Pr = [int]$n; Base = "$($pr.baseRefName)"; Paths = $mine })
    }
}
if ($env:GITHUB_STEP_SUMMARY -and $notQueued.Count -gt 0) {
    $summary = @('### Cleared but not queued', '', '| PR | Head | Kind | Reason |', '|---|---|---|---|') + $notQueued
    Add-Content -LiteralPath $env:GITHUB_STEP_SUMMARY -Value $summary -Encoding utf8
}
if ($errors -gt 0) { exit 1 }
exit 0
