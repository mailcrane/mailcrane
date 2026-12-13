<#
.SYNOPSIS
Fails when merging a queued PR would close an issue no Closes line at the top of its body names (#1650).

.DESCRIPTION
Run by ci.yml's queue gate (merge_group) from main's checkout, on each PR the group holds, with the PR's
`gh pr view --json author,body,closingIssuesReferences` saved in -PrJson. merge.ps1 checks this when it queues
a PR (#1516), but a body edited after that, or a Development-sidebar link added then, was never read again.
The rule is Get-StrayClosingOf in issue-refs.ps1, the same function merge.ps1 and auto-queue.ps1 use. The body
is read as data (regular expressions only) and only issue numbers are printed.

Renovate's PRs are exempt, as in merge.ps1. A file without a readable `body` (the key missing or null, not an
empty string) fails closed.

Exit codes: 0 nothing stray (or Renovate's); 1 stray issues, named on one line; 2 the PR data can't be read.
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory)] [string] $PrJson,
    [string] $Repo = 'mailcrane/mailcrane'
)
. (Join-Path $PSScriptRoot 'issue-refs.ps1')
try { $pr = Get-Content -Raw -LiteralPath $PrJson -ErrorAction Stop | ConvertFrom-Json -ErrorAction Stop } catch { $pr = $null }
if ($null -eq $pr -or -not ($pr.PSObject.Properties.Name -contains 'body') -or $null -eq $pr.body) {
    Write-Output "can't read the PR's body, so the closing-reference check fails closed (#1650)."
    exit 2
}
if ("$($pr.author.login)" -in 'renovate', 'app/renovate') { exit 0 }
$stray = @((Get-StrayClosingOf $pr $Repo).Stray)
if ($stray.Count -eq 0) { exit 0 }
Write-Output "its merge would also close $($stray -join ', '), which no Closes line at the top of its body names: name it there, or reword the mention (``deferred to #n``) or unlink it (#1516, #1650)."
exit 1
