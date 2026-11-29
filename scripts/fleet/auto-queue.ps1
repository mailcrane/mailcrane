<#
.SYNOPSIS
Queues every fleet PR that review cleared at its head and that passes merge.ps1's guards (#690).

.DESCRIPTION
The lead's merge step, run automatically by .github/workflows/auto-queue.yml. For each open PR with the
fleet PR (into main or website) it checks, in order:

1. it has the `fleet` label, and no `wip` or `hold`;
2. it isn't already in the merge queue or set to auto-merge (nothing to do; queueing again would only
   repeat the request);
3. review cleared its current head: the commit status `mailbot-review/cleared` is success on that SHA,
   set by the fleet's account. That status is the only clearance: it needs write access, so nobody
   outside can fake one on this public repository, and it belongs to the commit, so it can't go stale
   when the head moves. The `review-cleared` label is for people to see; it decides nothing (#758);
4. the merge queue hasn't removed it since that clearance (compared by time, so a broken PR can't loop
   through the queue). The first run that sees the removal also takes the `review-cleared` label off
   and posts the one note about it; later runs skip the PR quietly;
and then hands over to merge.ps1 -Pr <n> -ReviewedHead <head>, which checks everything else (open, base
main or website, author, the clearance again, every "Depends on #N" done (#647), not a draft, CI green
on the head, no conflict, no open threads, the android/ QA gate, website PRs only touching the site) and queues it, or squash-merges a
website PR, with --match-head-commit. merge.ps1 stays the one place those guards live; the lead still
runs it by hand.

Every decision is printed, one line per PR. A refusal isn't an error: the PR is looked at again on the
next run. Exit code: 0, or 1 when GitHub couldn't be read or merge.ps1 hit an error.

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

function Invoke-Gh([string[]] $Arguments) {
    # Windows PowerShell turns a native program's stderr into errors; read only stdout and the exit code.
    $ErrorActionPreference = 'Continue'
    $out = & $gh @Arguments 2>$null
    if ($LASTEXITCODE -ne 0) { return $null }
    return ($out -join "`n")
}
. (Join-Path $PSScriptRoot 'review-clearance.ps1')

$query = @'
query($o: String!, $n: String!) {
  repository(owner: $o, name: $n) {
    pullRequests(states: OPEN, labels: ["fleet"], first: 100) {
      nodes {
        number baseRefName headRefOid isDraft
        labels(first: 30) { nodes { name } }
        mergeQueueEntry { state }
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

$errors = 0
# Each queued PR changes main for the next, so in ascending order, like the lead.
foreach ($pr in ($prs | Sort-Object number)) {
    $n = $pr.number
    $short = "$($pr.headRefOid)".Substring(0, 7)
    $labels = @($pr.labels.nodes | ForEach-Object { $_.name })
    if ($labels -notcontains 'fleet') { Write-Output "auto-queue: #$n skipped: no fleet label."; continue }
    $hold = @($labels | Where-Object { $_ -in 'wip', 'hold' })
    if ($hold.Count -gt 0) { Write-Output "auto-queue: #$n skipped: labelled $($hold -join ', ')."; continue }
    if ($pr.mergeQueueEntry -or $pr.autoMergeRequest) { Write-Output "auto-queue: #$n skipped: already queued."; continue }
    # A draft can't be queued; it isn't worth a status lookup.
    if ($pr.isDraft) { continue }

    $clearedAt = Get-ReviewClearance $Repo $pr.headRefOid $account
    if (-not $clearedAt) {
        # Only worth a line when the label says otherwise: most open PRs simply aren't cleared yet.
        if ($labels -contains 'review-cleared') {
            Write-Output "auto-queue: #$n skipped: labelled review-cleared, but no $ReviewStatusContext status clears its head $short."
        }
        continue
    }

    $removed = @($pr.timelineItems.nodes | Where-Object { $_.createdAt } | Sort-Object { [datetime]$_.createdAt }) | Select-Object -Last 1
    if ($removed -and ([datetime]$removed.createdAt).ToUniversalTime() -gt $clearedAt) {
        Write-Output "auto-queue: #$n skipped: the merge queue removed it ($($removed.reason)) after review cleared $short; it needs a fix and a new clearance."
        # The label still on means this is the first run to see it: take it off and post the one note.
        if (-not $DryRun -and $labels -contains 'review-cleared') {
            Invoke-Gh @('pr', 'edit', "$n", '--repo', $Repo, '--remove-label', 'review-cleared') | Out-Null
            # The one note about an eviction (the rebase fan-out, #701, posts none).
            $note = "**auto-queue:** the merge queue removed this PR ($($removed.reason)) after review cleared $short. Fix it and push; review re-clears the new head, and auto-queue re-queues it (#690)."
            # Through a file: Windows PowerShell splits a native argument holding double quotes (#811).
            $noteFile = [IO.Path]::GetTempFileName()
            try {
                [IO.File]::WriteAllText($noteFile, $note, (New-Object Text.UTF8Encoding $false))
                Invoke-Gh @('pr', 'comment', "$n", '--repo', $Repo, '--body-file', $noteFile) | Out-Null
            } finally {
                Remove-Item -Force -LiteralPath $noteFile -ErrorAction SilentlyContinue
            }
        }
        continue
    }

    $hostExe = (Get-Process -Id $PID).Path
    # One array, so -DryRun goes through as one argument (splatting a lone string doesn't).
    [string[]] $mergeArgs = @('-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', $merge,
        '-Pr', "$n", '-ReviewedHead', "$($pr.headRefOid)", '-Repo', $Repo)
    if ($DryRun) { $mergeArgs += '-DryRun' }
    $out = & $hostExe @mergeArgs
    $code = $LASTEXITCODE
    $out | ForEach-Object { Write-Output "auto-queue: #$n | $_" }
    if ($code -eq 1) { $errors++ }
}
if ($errors -gt 0) { exit 1 }
exit 0
