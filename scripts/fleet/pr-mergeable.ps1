<#
.SYNOPSIS
Refuses a PR that conflicts with main, before push-goldens.yml records goldens to it (#878).

.DESCRIPTION
GitHub creates no `pull_request` CI run for a PR that can't be merged, so a goldens commit pushed to a
conflicting PR can never get `ci-ok` (#873). This reads the PR's `mergeable` state:
- MERGEABLE: exit 0, prints "mergeable".
- CONFLICTING: posts one PR note, "rebase on main first, then run record-goldens again" (not again if the
  PR already has it for this head commit), prints it, and exits 1. Nothing is pushed.
- UNKNOWN (GitHub is still working it out): read up to 3 more times, -RetrySeconds apart; if it is still
  UNKNOWN the PR is let through (exit 0, "unknown"), as the push can't be shown to be wrong.
- Unreadable (gh failed): exit 2.

push-goldens.yml runs this from main's copy of the scripts (a second, sparse checkout), before it checks
out any PR code.

.PARAMETER Pr
The PR number.

.PARAMETER Repo
owner/name. Default: $env:GITHUB_REPOSITORY, else mailcrane/mailcrane.

.PARAMETER RetrySeconds
Wait before the one retry when the state is UNKNOWN. Default 10.

.EXAMPLE
scripts/fleet/pr-mergeable.ps1 -Pr 873
mergeable
#>
[CmdletBinding(PositionalBinding = $false)]
param(
    [Parameter(Mandatory)] [int] $Pr,
    [string] $Repo = $(if ($env:GITHUB_REPOSITORY) { $env:GITHUB_REPOSITORY } else { 'mailcrane/mailcrane' }),
    [int] $RetrySeconds = 10
)
$gh = if ($env:PR_MERGEABLE_GH) { $env:PR_MERGEABLE_GH } else { 'gh' }
. (Join-Path $PSScriptRoot 'gh-call.ps1')

function Get-State {
    $raw = Invoke-GhCall $gh @('pr', 'view', "$Pr", '--repo', $Repo, '--json', 'mergeable,comments,headRefOid')
    if (-not $raw) { return $null }
    try { return ($raw | ConvertFrom-Json) } catch { return $null }
}

$s = Get-State
if (-not $s) { Write-Output "pr-mergeable: can't read #$Pr."; exit 2 }
# GitHub can need a while after main moves: read again up to 3 more times, -RetrySeconds apart.
for ($try = 0; $try -lt 3 -and "$($s.mergeable)" -eq 'UNKNOWN'; $try++) {
    if ($RetrySeconds -gt 0) { Start-Sleep -Seconds $RetrySeconds }
    $s = Get-State
    if (-not $s) { Write-Output "pr-mergeable: can't read #$Pr."; exit 2 }
}
switch ("$($s.mergeable)") {
    'CONFLICTING' {
        $msg = "#$Pr conflicts with main: rebase on main first, then run record-goldens again. Nothing was pushed (GitHub starts no CI on a PR it can't merge, so the goldens commit could never get ci-ok)."
        $marker = "<!-- push-goldens-conflict $($s.headRefOid) -->"   # one note per head: a rebase that conflicts again is told again
        $told = @(@($s.comments) | Where-Object { "$($_.body)".Contains($marker) }).Count -gt 0
        if (-not $told) {
            Invoke-GhCall $gh @('pr', 'comment', "$Pr", '--repo', $Repo, '--body', "**push-goldens:** $msg`n`n$marker") -Write -Once | Out-Null
        }
        Write-Output "pr-mergeable: $msg"
        exit 1
    }
    'MERGEABLE' { Write-Output 'mergeable'; exit 0 }
    default { Write-Output "unknown: GitHub reports '$($s.mergeable)' for #$Pr; going ahead."; exit 0 }
}
