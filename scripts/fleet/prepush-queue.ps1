<#
.SYNOPSIS
Refuses a push while the branch's newest CI run is still queued (#1051, rule 130).

.DESCRIPTION
During the 29 Nov runner starvation, seats re-pushed while their previous CI run was still waiting for a
runner (seven times between 18:09 and 19:49). Each re-push cancels that run and queues a new one of 7 to
9 jobs. So prepush.ps1 runs this first: one read of the branch's newest CI run (`gh run list --workflow
ci.yml --branch <b> --limit 1`, through gh-call.ps1, so rule 128's backoff applies), and it exits 1 when
that run is queued, pending, waiting or requested. A run in progress or finished doesn't block: the push
supersedes it, which is fine.

-Force, or MAILCRANE_PREPUSH_FORCE=1 (the git hook can't pass a flag), lets the push through: for a fix
review asked for. When the run can't be read (no gh, no network, a detached HEAD), it warns and lets the
push through: this check never blocks on GitHub being down.

Exit codes: 0 push, 1 refused. $env:PREPUSH_GH swaps gh (prepush-queue.test.ps1).
#>
[CmdletBinding()]
param(
    [switch] $Force,
    # The branch; by default the one checked out.
    [string] $Branch = '',
    [string] $Repo = 'mailcrane/mailcrane'
)
. (Join-Path $PSScriptRoot 'gh-call.ps1')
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

$raw = Invoke-GhCall $gh @('run', 'list', '--repo', $Repo, '--workflow', 'ci.yml', '--branch', $Branch, '--limit', '1', '--json', 'status,url')
if ($null -eq $raw) { Write-Host "prepush: couldn't read $Branch's CI runs: the queued-run check is skipped."; exit 0 }
$run = @($raw | ConvertFrom-Json) | ForEach-Object { $_ } | Select-Object -First 1
if ($run -and "$($run.status)" -in 'queued', 'pending', 'waiting', 'requested') {
    Write-Host "prepush: refused (rule 130): $Branch's last CI run is still $($run.status): $($run.url)"
    Write-Host "  Pushing now would cancel it and queue a new one. Push once it has started, or, for a fix review asked for, use -Force (MAILCRANE_PREPUSH_FORCE=1)."
    exit 1
}
exit 0
