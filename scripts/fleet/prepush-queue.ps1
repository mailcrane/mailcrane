<#
.SYNOPSIS
Refuses a push while the branch's newest CI run is still queued (#1051, rule 130).

.DESCRIPTION
During the 29 Nov runner starvation, seats re-pushed while their previous CI run was still waiting for a
runner (seven times between 18:09 and 19:49). Each re-push cancels that run and queues a new one of 7 to
9 jobs. So prepush.ps1 runs this first: one read of the branch's newest CI run (`gh run list --workflow
ci.yml --branch <b> --limit 1`; with --workflow, as without it gh returns the newest run of any workflow),
and it exits 1 when
that run is queued, pending, waiting or requested. A run in progress or finished doesn't block: the push
supersedes it, which is fine.

-Force, or MAILCRANE_PREPUSH_FORCE=1, lets the push through: for a fix review asked for. The git pre-push
hook runs prepush.sh, which reads only the variable, so the push itself is `MAILCRANE_PREPUSH_FORCE=1 git
push` (in PowerShell, set $env:MAILCRANE_PREPUSH_FORCE = '1' first). When the run can't be read (no gh, no
network, a detached HEAD, a rate limit), it says so and lets the push through: this check never blocks on
GitHub. It's one read with no retry, not gh-call.ps1: a rate-limit wait there would hold the push for
minutes and then refuse it (rule 128 is about loops and bulk writes; this is one read a push).

Exit codes: 0 push, 1 refused. $env:PREPUSH_GH swaps gh (prepush-queue.test.ps1).
#>
[CmdletBinding()]
param(
    [switch] $Force,
    # The branch; by default the one checked out.
    [string] $Branch = '',
    [string] $Repo = 'mailcrane/mailcrane'
)
$gh = if ($env:PREPUSH_GH) { $env:PREPUSH_GH } else { 'gh' }

if ($Force -or $env:MAILCRANE_PREPUSH_FORCE -eq '1') {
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
$raw = (& $gh run list --repo $Repo --workflow ci.yml --branch $Branch --limit 1 --json status,url 2>$null) -join "`n"
if ($LASTEXITCODE -ne 0 -or -not $raw) { Write-Host "prepush: couldn't read $Branch's CI runs: the queued-run check is skipped."; exit 0 }
$run = @($raw | ConvertFrom-Json) | ForEach-Object { $_ } | Select-Object -First 1
if ($run -and "$($run.status)" -in 'queued', 'pending', 'waiting', 'requested') {
    Write-Host "prepush: refused (rule 130): $Branch's last CI run is still $($run.status): $($run.url)"
    Write-Host "  Pushing now would cancel it and queue a new one. Push once it has started, or, for a fix review asked for, push with MAILCRANE_PREPUSH_FORCE=1 (the git hook reads only that)."
    exit 1
}
exit 0
