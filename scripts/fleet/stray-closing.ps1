<#
.SYNOPSIS
Fails when a PR in a merge group no longer passes the rules merge.ps1 queued it under (#1650, #2192-#2195).

.DESCRIPTION
Run by ci.yml's queue gate (merge_group) from main's checkout, on each PR the group holds, with the PR's
`gh pr view --json number,author,labels,baseRefName,files,changedFiles,body,closingIssuesReferences` saved in -PrJson.
merge.ps1 checks these when it queues a PR, but a body edited after that, a Development-sidebar link, a label taken off,
a dependency reopened or a release window opened later was never read again. The rules are the functions merge.ps1
calls (queued-rules.ps1 and the files it reads: Get-StrayClosingOf, Test-IssueRefs, Get-SelfReviewProblem,
Get-DependsProblem, Get-ReleaseWindowProblem), so the two can't drift. The body is read as data (regular expressions
only) and only issue numbers and the rules' own text are printed, one line per problem.

Only the fleet's PRs are checked, as merge.ps1 only gates those: the `fleet` label or an author equal to -FleetAccount; a
person's own PR is theirs. Renovate's PRs are exempt from the body rules, as in merge.ps1 (the dependency and release-window
rules still apply to them). A file without a readable `body` (the key missing or null, not an empty string) fails closed;
so does a dependency gh can't read, and a release window gh can't answer counts as open (as Test-ReleaseWindow does).
-EarlierInGroup lists the PRs ahead of this one in the merge group: a dependency on one of them is done (they merge
first), one behind it or outside the group is not. A dependency on the PR itself is never done.
The release window reads the RELEASE_WINDOW variable (the workflow passes vars.RELEASE_WINDOW) and the open
`release-window` issue through gh, whose path $env:QUEUE_GATE_GH may swap (the tests).

Exit codes: 0 nothing wrong (or Renovate's, or not a fleet PR); 1 a problem, one line each; 2 the PR data can't be read.
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory)] [string] $PrJson,
    [string] $Repo = 'mailcrane/mailcrane',
    [string] $FleetAccount = '',
    # Numbers of the PRs ahead of this one in the merge group, space or comma separated.
    [string] $EarlierInGroup = ''
)
$gh = if ($env:QUEUE_GATE_GH) { $env:QUEUE_GATE_GH } else { 'gh' }
. (Join-Path $PSScriptRoot 'gh-call.ps1')
function Invoke-Gh([string[]] $Arguments, [switch] $Once) { Invoke-GhCall $gh $Arguments -Once:$Once }
. (Join-Path $PSScriptRoot 'queued-rules.ps1')
try { $pr = Get-Content -Raw -LiteralPath $PrJson -ErrorAction Stop | ConvertFrom-Json -ErrorAction Stop } catch { $pr = $null }
if ($null -eq $pr -or -not ($pr.PSObject.Properties.Name -contains 'body') -or $null -eq $pr.body) {
    Write-Output "can't read the PR's body, so the closing-reference check fails closed (#1650)."
    exit 2
}
$isFleet = (@($pr.labels | Where-Object { $_.name -eq 'fleet' }).Count -gt 0) -or ($FleetAccount -and "$($pr.author.login)" -eq $FleetAccount)
if (-not $isFleet) { exit 0 }
$earlier = @("$EarlierInGroup" -split '[\s,]+' | Where-Object { $_ -match '^\d+$' } | ForEach-Object { "#$_" })
$files = @($pr.files | ForEach-Object { $_.path })
$info = [pscustomobject]@{
    Number = $(if ($pr.number) { [int]$pr.number } else { 0 }); Body = "$($pr.body)"; Author = "$($pr.author.login)"
    Base = "$($pr.baseRefName)"; Labels = @($pr.labels | ForEach-Object { $_.name }); Files = $files
    Total = $(if ($pr.changedFiles) { [int]$pr.changedFiles } else { $files.Count }); Linked = @($pr.closingIssuesReferences)
}
$problems = @(Get-QueuedProblems $info $Repo { Get-ReleaseWindow $Repo } $earlier -FailClosed)
if ($problems.Count -eq 0) { exit 0 }
foreach ($p in $problems) { Write-Output $p.Text }
exit 1
