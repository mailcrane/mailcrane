<#
.SYNOPSIS
Marks a draft PR ready only once its head has a CI run; starts one itself when none appears (#2349).

.DESCRIPTION
`gh pr ready` starts no CI run (ci.yml triggers on opened, synchronize and reopened only), so a PR marked ready
seconds after a push, or after a push that raised no event or whose run was cancelled, can reach review with no
run and no `ci-ok`. This script closes that gap for the manual path (ci.yml's own `auto-ready` job cannot race).

1. Reads the PR: head sha, branch, draft flag, head repository. A fork PR is refused (exit 1) and nothing is
   dispatched: ci.yml on a branch name here would run another ref. A PR that is not a draft prints "already
   ready" and ends (exit 0): a ready PR with no run is the lead's rule 76. For an open draft it then reads the
   review threads (review-threads.ps1, #2366): any unresolved one, outdated included, is refused (exit 1, one
   line each), an unreadable or over-100 list exit 2; no run is looked up or dispatched for a refused PR. The
   read is made again just before `gh pr ready`.
2. A ci.yml run for that exact 40-hex sha (any status; a `cancelled` run counts only when it is not the only
   kind there is) means: mark ready at once, no wait, no dispatch.
3. Otherwise it polls every -PollSeconds for up to -WaitSeconds (the run list lags a few seconds behind a push).
4. Still none: `gh workflow run ci.yml --ref <branch>` once (no new commit, so review's clearance stands; a
   workflow_dispatch run skips the PR-only jobs `auto-ready` and `label`, but the checks attach to the head sha and
   `ci-ok` is produced, as in rule 76), then one more bounded poll for that run.
5. Run found: `gh pr ready`. Still no run: nothing is marked, exit 2, one line says what to do (rule 76).
If the head moves while waiting, the wait restarts on the new sha once; a second move exits 1. A second seat
running it finds the first one's dispatched run and doesn't dispatch. The dispatch is a one-shot write (no 5xx
retry, paced), and the run list is read again before anything is repeated. The whole script ends within
2 * WaitSeconds plus the calls' own time.

It checks that a run exists, not that it is green: ci.yml's `auto-ready` job keeps the green, `wip`, Self-review and
body gates, and the seat still needs them satisfied before marking ready.

Every gh call goes through gh-call.ps1 (rule 128). The branch name is passed as one argument, never interpolated.

Exit codes: 0 ready (or already ready, or -PrintOnly); 1 refused; 2 gh failed or no run appeared; 3 rate limit.

.PARAMETER Pr
The pull request.

.PARAMETER WaitSeconds
How long to wait for a run to appear, before and again after the dispatch. Default 120, 0 to 600.

.PARAMETER PollSeconds
Seconds between polls. Default 10, at least 1.

.PARAMETER Repo
owner/name. Default: mailcrane/mailcrane.

.PARAMETER NoDispatch
Never start a run; with none by the timeout, exit 2.

.PARAMETER PrintOnly
Change nothing and wait for nothing: name the run, or say what it would do.

.EXAMPLE
scripts/fleet/ready.ps1 -Pr 2349
#>
param(
    [int] $Pr,
    [int] $WaitSeconds = 120,
    [int] $PollSeconds = 10,
    [string] $Repo = 'mailcrane/mailcrane',
    [switch] $NoDispatch,
    [switch] $PrintOnly
)
$ErrorActionPreference = 'Stop'
$gh = if ($env:READY_GH) { $env:READY_GH } else { 'gh' }
. (Join-Path $PSScriptRoot 'gh-call.ps1')
. (Join-Path $PSScriptRoot 'review-threads.ps1')

function Stop-With([int] $Code, [string] $Why) {
    if ($Code -eq 0) { Write-Output "ready: $Why" } else { [Console]::Error.WriteLine("ready: $Why") }
    exit $Code
}

if ($Pr -le 0) { Stop-With 1 'give -Pr <number>.' }
if ($WaitSeconds -lt 0 -or $WaitSeconds -gt 600) { Stop-With 1 '-WaitSeconds must be 0 to 600.' }
if ($PollSeconds -lt 1) { Stop-With 1 '-PollSeconds must be at least 1.' }
$polls = [int][Math]::Ceiling($WaitSeconds / $PollSeconds)

function Get-PrState {
    $json = Invoke-GhCall $gh @('pr', 'view', "$Pr", '--repo', $Repo, '--json', 'headRefOid,headRefName,isDraft,isCrossRepository,headRepository,headRepositoryOwner,state')
    if (-not $json) { Stop-With 2 "gh pr view $Pr failed." }
    return ($json | ConvertFrom-Json)
}

# The newest-first ci.yml runs of exactly this sha; $null when the list call failed.
function Get-RunsFor([string] $Sha) {
    $json = Invoke-GhCall $gh @('run', 'list', '--repo', $Repo, '--workflow', 'ci.yml', '--commit', $Sha, '--limit', '20', '--json', 'databaseId,event,status,conclusion,headSha')
    if ($null -eq $json) { Stop-With 2 'gh run list failed.' }
    if (-not $json.Trim()) { return @() }
    return @(@($json | ConvertFrom-Json) | Where-Object { $_.headSha -eq $Sha })
}

# A run that counts: running, or finished with anything but `cancelled` (a cancelled run alone is no run).
function Find-Run([string] $Sha) {
    $live = @(Get-RunsFor $Sha | Where-Object { $_.status -ne 'completed' -or $_.conclusion -ne 'cancelled' })
    if ($live.Count -gt 0) { return $live[0] }
    return $null
}

# 'found' | 'moved' | 'none': up to $polls polls, one every -PollSeconds, watching the head too.
function Wait-ForRun([string] $Sha) {
    for ($i = 1; $i -le $polls; $i++) {
        Start-Sleep -Seconds $PollSeconds
        $st = Get-PrState
        # A moved head, or a PR closed or marked ready meanwhile: the caller's top-of-loop checks decide.
        if ($st.headRefOid -ne $Sha -or -not $st.isDraft -or "$($st.state)" -ne 'OPEN') { return 'moved' }
        if (Find-Run $Sha) { return 'found' }
    }
    return 'none'
}

# #2366: no ready while a review thread is open (clear.ps1's rule, #2128). Exit 2 on a read that failed or was
# cut short, exit 1 with one line per open thread. merge.ps1 stays the last guard.
function Assert-NoOpenThreads {
    $open = Get-UnresolvedThreads $gh $Repo $Pr 'marked ready'
    if ($open -is [string]) { Stop-With 2 "#$Pr stays a draft: $open" }
    if (@($open).Count -gt 0) {
        $lines = @($open | ForEach-Object { "  - $_" })
        Stop-With 1 ("#$Pr has $(@($open).Count) unresolved review thread(s); resolve or answer them first:`n" + ($lines -join "`n"))
    }
}

function Set-Ready {
    # Again just before the write: a thread may have been opened while the wait ran.
    Assert-NoOpenThreads
    $out = Invoke-GhCall $gh @('pr', 'ready', "$Pr", '--repo', $Repo) -Write
    if ($null -eq $out) { Stop-With 2 "gh pr ready $Pr failed." }
    Stop-With 0 "marked #$Pr ready."
}

$restarts = 0
while ($true) {
    $state = Get-PrState
    $sha = "$($state.headRefOid)"
    $branch = "$($state.headRefName)"
    if ($sha -notmatch '^[0-9a-f]{40}$') { Stop-With 2 "the head of #$Pr is not a 40-hex sha." }
    if ("$($state.state)" -ne 'OPEN') { Stop-With 1 "#$Pr is not open." }
    $owner = "$($state.headRepositoryOwner.login)/$($state.headRepository.name)"
    if ($state.isCrossRepository -or $owner -ne $Repo) { Stop-With 1 "#$Pr comes from a fork ($owner): not dispatching ci.yml for it." }
    if (-not $state.isDraft) { Stop-With 0 "#$Pr is already ready." }

    # Before any run lookup or dispatch: a refused PR costs no run and no polling. -PrintOnly says it would refuse.
    Assert-NoOpenThreads

    $run = Find-Run $sha
    if ($run) {
        if ($PrintOnly) { Stop-With 0 "run $($run.databaseId) exists for $sha; would mark #$Pr ready." }
        Write-Output "ready: run $($run.databaseId) found for $sha."
        Set-Ready
    }
    if ($PrintOnly) {
        Stop-With 0 "no ci.yml run for $sha; would wait up to $WaitSeconds s$(if (-not $NoDispatch) { ", then dispatch ci.yml --ref $branch" }) and mark #$Pr ready."
    }

    $w = Wait-ForRun $sha
    if ($w -eq 'none') {
        if ($NoDispatch) { Stop-With 2 "no ci.yml run for $sha after $WaitSeconds s and -NoDispatch is set; #$Pr stays a draft." }
        Write-Output "ready: no run for $sha after $WaitSeconds s; dispatching ci.yml on $branch."
        # Once: a 5xx may hide a request that landed; the run list is read again below instead of repeating it.
        $dispatched = Invoke-GhCall $gh @('workflow', 'run', 'ci.yml', '--repo', $Repo, '--ref', $branch) -Write -Once
        if ($null -eq $dispatched) {
            if (Find-Run $sha) { Write-Output "ready: the dispatch reported a failure but a run for $sha exists."; Set-Ready }
            Stop-With 2 "dispatching ci.yml on $branch failed; #$Pr stays a draft. Next: the lead's rule 76."
        }
        $w = Wait-ForRun $sha
    }
    if ($w -eq 'moved') {
        $restarts++
        if ($restarts -gt 1) { Stop-With 1 "the head of #$Pr moved again while waiting; run it again." }
        Write-Output 'ready: the head moved while waiting; starting over on the new head.'
        continue
    }
    if ($w -eq 'found') { Write-Output "ready: a run for $sha appeared."; Set-Ready }
    Stop-With 2 "no ci.yml run for $sha even after a dispatch; #$Pr stays a draft. Next: the lead's rule 76 (check 'gh run list --workflow ci.yml --commit $sha', then 'gh workflow run ci.yml --ref $branch')."
}
