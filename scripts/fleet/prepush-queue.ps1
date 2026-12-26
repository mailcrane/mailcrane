<#
.SYNOPSIS
Cancels the branch's newest pull_request CI run when it is still queued, waits for it to leave the queue, then lets the
push through (#1051, rule 130; cancel instead of refuse, #2826).

.DESCRIPTION
During the 29 Nov runner starvation, seats re-pushed while their previous CI run was still waiting for a
runner (seven times between 18:09 and 19:49). Each re-push cancels that run and queues a new one of 7 to
9 jobs. So prepush.ps1 runs this last, after every other check has passed (a failed lint or test must leave the queued run alone), as the step before the push: one read of the branch's newest CI run (`gh run list --workflow
ci.yml --branch <b> --event pull_request --limit 1`, which must be for origin's tip of the branch; with --workflow, as without it gh returns the newest run of any workflow),
and when
that run is queued, pending, waiting or requested, the push would cancel it anyway and queue a new one of 7
to 9 jobs. Refusing the push (the check's first form) cost five stalls in one runner backlog (#2826), so
now this script cancels that run itself (`gh run cancel <id>`; if it still sits in the queue a third of the
way through the wait, a force-cancel: POST /actions/runs/<id>/force-cancel), polls `gh run view <id>` until
it is no longer queued, and lets the push through. The wait is bounded: 90 s
($env:MAILCRANE_PREPUSH_CANCEL_WAIT, polled every $env:MAILCRANE_PREPUSH_CANCEL_POLL = 45 s: two reads, rule 128, under the 120 s shell timeout). It exits 1 only
when the run is still queued after that wait. When the run can't be read while waiting, the push goes
through. Each auto-cancel appends a line "<UTC time> <seat> <branch> <run id>" to
.worktrees/prepush-cancel.log (like the force log; retro.ps1 counts them). A run in progress or finished
doesn't block and isn't touched: the push supersedes it, which is fine.

-Force, or MAILCRANE_PREPUSH_FORCE=1, lets the push through: for a fix review asked for. Each use appends a
line to .worktrees/prepush-force.log (#2291), which retro.ps1 counts. The git pre-push
hook runs prepush.sh, which reads only the variable, so the push itself is `MAILCRANE_PREPUSH_FORCE=1 git
push` (in PowerShell, set $env:MAILCRANE_PREPUSH_FORCE = '1' first). When the run can't be read (no gh, no
network, a detached HEAD, a rate limit), it says so and lets the push through: this check never blocks on
GitHub. It's one read with no retry, not gh-call.ps1: a rate-limit wait there would hold the push for
minutes and then refuse it (rule 128 is about loops and bulk writes; this is one read a push).

Exit codes: 0 push, 1 refused (still queued after the wait). $env:PREPUSH_GH swaps gh (prepush-queue.test.ps1).
#>
[CmdletBinding()]
param(
    [switch] $Force,
    # The branch; by default the one checked out.
    [string] $Branch = '',
    [string] $Repo = 'mailcrane/mailcrane',
    # The force log's file; by default the shared checkout's .worktrees/prepush-force.log (#2291).
    [string] $LogFile = ''
)
$gh = if ($env:PREPUSH_GH) { $env:PREPUSH_GH } else { 'gh' }

# #2291: each forced push leaves one line, "<UTC time> <seat> <branch> <head sha>", in the shared checkout's
# .worktrees/prepush-force.log (the same file prepush.sh's hook appends to; gitignored; capped at 1000 lines).
# A failed write never blocks the push. -LogFile or $env:MAILCRANE_PREPUSH_FORCE_LOG swaps the file (tests that force a push in a throwaway repo set it, so nothing is written into that repo).
function Add-ForceLog {
    try {
        $log = if ($LogFile) { $LogFile } else { $env:MAILCRANE_PREPUSH_FORCE_LOG }
        if (-not $log) {
            $common = "$(& git rev-parse --path-format=absolute --git-common-dir 2>$null)".Trim() -replace '\\', '/'
            if ($common -notmatch '/\.git$') { return }
            $log = ($common -replace '/\.git$', '') + '/.worktrees/prepush-force.log'
        }
        $seat = if ($env:DEV_SYNC_SEAT) { $env:DEV_SYNC_SEAT } else { Split-Path -Leaf "$(& git rev-parse --show-toplevel 2>$null)".Trim() }
        $seat = [regex]::Replace("$seat", '[^A-Za-z0-9._-]', '_')
        if (-not $seat) { $seat = 'unknown' }
        $branchName = if ($Branch) { $Branch } else { "$(& git rev-parse --abbrev-ref HEAD 2>$null)".Trim() }
        $branchName = [regex]::Replace($(if ($branchName) { $branchName } else { 'HEAD' }), '[^A-Za-z0-9._/-]', '_')
        $head = "$(& git rev-parse HEAD 2>$null)".Trim()
        if ($head -notmatch '^[0-9a-f]{40}$') { $head = 'unknown' }
        New-Item -ItemType Directory -Force -Path (Split-Path -Parent $log) | Out-Null
        $line = "$([datetime]::UtcNow.ToString('yyyy-MM-ddTHH:mm:ssZ')) $seat $branchName $head"
        [IO.File]::AppendAllText($log, "$line`n")
        $all = @(Get-Content -LiteralPath $log)
        if ($all.Count -gt 1000) { [IO.File]::WriteAllText($log, ((@($all | Select-Object -Last 1000)) -join "`n") + "`n") }
    } catch { }
}

# #2826: one line per auto-cancel, "<UTC time> <seat> <branch> <run id>", in the shared checkout's
# .worktrees/prepush-cancel.log (or $env:MAILCRANE_PREPUSH_CANCEL_LOG); capped at 1000 lines; a failed write
# never blocks the push.
function Add-CancelLog([string] $RunId) {
    try {
        $log = $env:MAILCRANE_PREPUSH_CANCEL_LOG
        if (-not $log) {
            $common = "$(& git rev-parse --path-format=absolute --git-common-dir 2>$null)".Trim() -replace '\\', '/'
            if ($common -notmatch '/\.git$') { return }
            $log = ($common -replace '/\.git$', '') + '/.worktrees/prepush-cancel.log'
        }
        $seat = if ($env:DEV_SYNC_SEAT) { $env:DEV_SYNC_SEAT } else { Split-Path -Leaf "$(& git rev-parse --show-toplevel 2>$null)".Trim() }
        $seat = [regex]::Replace("$seat", '[^A-Za-z0-9._-]', '_')
        if (-not $seat) { $seat = 'unknown' }
        $b = [regex]::Replace($Branch, '[^A-Za-z0-9._/-]', '_')
        New-Item -ItemType Directory -Force -Path (Split-Path -Parent $log) | Out-Null
        [IO.File]::AppendAllText($log, "$([datetime]::UtcNow.ToString('yyyy-MM-ddTHH:mm:ssZ')) $seat $b $RunId`n")
        $all = @(Get-Content -LiteralPath $log)
        if ($all.Count -gt 1000) { [IO.File]::WriteAllText($log, ((@($all | Select-Object -Last 1000)) -join "`n") + "`n") }
    } catch { }
}

if ($Force -or $env:MAILCRANE_PREPUSH_FORCE -eq '1') {
    Add-ForceLog
    Write-Host 'prepush: the queued-run check is skipped (-Force or MAILCRANE_PREPUSH_FORCE=1).'
    exit 0
}
if (-not $Branch) { $Branch = "$(& git rev-parse --abbrev-ref HEAD 2>$null)".Trim() }
if (-not $Branch -or $Branch -eq 'HEAD') { Write-Host "prepush: no branch checked out: the queued-run check is skipped."; exit 0 }
if (-not $env:PREPUSH_GH -and -not (Get-Command gh -ErrorAction SilentlyContinue)) {
    Write-Host "prepush: gh isn't on PATH: the queued-run check is skipped."
    exit 0
}

$ErrorActionPreference = 'Continue'
# Only the run this push would replace (#2826 review): ci.yml's concurrency group is ci-<event>-<ref>, so a push to a PR
# branch supersedes that PR's pull_request run, never a workflow_dispatch run, a merge_group run or a fork's run of a branch
# with the same name. The run must be for the branch's tip on origin (a fork's run, or one for another commit, is not it).
$remoteSha = "$(& git rev-parse --verify --quiet "refs/remotes/origin/$Branch^{commit}" 2>$null)".Trim()
if ($remoteSha -notmatch '^[0-9a-f]{40}$') { Write-Host "prepush: origin/$Branch isn't known here, so there is no CI run of it to replace: the queued-run check is skipped."; exit 0 }
$raw = (& $gh run list --repo $Repo --workflow ci.yml --branch $Branch --event pull_request --limit 1 --json status,url,databaseId,headSha,event 2>$null) -join "`n"
if ($LASTEXITCODE -ne 0 -or -not $raw) { Write-Host "prepush: couldn't read $Branch's CI runs: the queued-run check is skipped."; exit 0 }
$run = @($raw | ConvertFrom-Json) | ForEach-Object { $_ } | Select-Object -First 1
if ($run -and ("$($run.event)" -ne 'pull_request' -or "$($run.headSha)" -ne $remoteSha)) { $run = $null }
$queued = 'queued', 'pending', 'waiting', 'requested'
if ($run -and "$($run.status)" -in $queued) {
    $id = "$($run.databaseId)"
    $wait = 90; $poll = 45
    if ($env:MAILCRANE_PREPUSH_CANCEL_WAIT -match '^\d+$') { $wait = [int]$env:MAILCRANE_PREPUSH_CANCEL_WAIT }
    if ($env:MAILCRANE_PREPUSH_CANCEL_POLL -match '^\d+$') { $poll = [Math]::Max(1, [int]$env:MAILCRANE_PREPUSH_CANCEL_POLL) }
    if ($id -notmatch '^\d+$') {
        Write-Host "prepush: $Branch's last CI run is $($run.status) but its id can't be read: it can't be cancelled, so the push goes through."
        exit 0
    }
    Write-Host "prepush: $Branch's last CI run is still $($run.status) ($($run.url)): cancelling it, the push would anyway (rule 130)."
    & $gh run cancel $id --repo $Repo 2>&1 | Out-Null
    if ($LASTEXITCODE -ne 0) {
        # No wait on a run that wasn't cancelled: it would only sit there; the push goes through and replaces it as before.
        Write-Host "prepush: gh run cancel $id failed (exit $LASTEXITCODE): not waiting, the push goes through; retry the push if CI stays queued."
        exit 0
    }
    Add-CancelLog $id
    $start = [datetime]::UtcNow
    $forced = $false
    $status = "$($run.status)"
    while ($true) {
        $elapsed = ([datetime]::UtcNow - $start).TotalSeconds
        if ($elapsed -ge $wait) { break }
        Start-Sleep -Seconds ([Math]::Min($poll, [Math]::Max(1, [int][Math]::Ceiling($wait - $elapsed))))
        $one = (& $gh run view $id --repo $Repo --json status 2>$null) -join "`n"
        if ($LASTEXITCODE -ne 0 -or -not $one) { Write-Host "prepush: couldn't read run $id while waiting: the push goes through."; exit 0 }
        $status = "$(($one | ConvertFrom-Json).status)"
        if ($status -notin $queued) {
            Write-Host "prepush: run $id is $status now: the push goes through."
            exit 0
        }
        if (-not $forced -and ([datetime]::UtcNow - $start).TotalSeconds -ge ($wait / 3)) {
            $forced = $true
            Write-Host "prepush: run $id is still ${status}: force-cancelling it."
            & $gh api -X POST "repos/$Repo/actions/runs/$id/force-cancel" 2>&1 | Out-Null
        }
    }
    Write-Host "prepush: refused (rule 130): $Branch's last CI run is still $status after $wait s, though cancelled: $($run.url)"
    Write-Host "  GitHub hasn't let it go. Try again in a minute, or, for a fix review asked for, push with MAILCRANE_PREPUSH_FORCE=1 (the git hook reads only that)."
    exit 1
}
exit 0
