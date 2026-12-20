<#
.SYNOPSIS
Comments once on an issue the fleet closed as completed with nothing to show for it (#727).

.DESCRIPTION
Run hourly by .github/workflows/closed-unproven.yml. It reads the issues closed in the last -Hours (24)
and picks those that are all of:
  - closed as completed (not "not planned", not a duplicate);
  - closed by the fleet's account (CLOSE_ISSUE_FLEET_ACCOUNT) or, when set, the roadmap app
    (CLOSED_UNPROVEN_ACTORS, comma-separated): an issue a maintainer closed by hand is never touched;
  - with no proof: no merged PR that closes it (GitHub's link, or a merged PR whose body names it with a
    closing keyword, as close-issue.ps1 reads them), and no evidence comment from the fleet account
    ("Closing: fixed by #n ..." or "Closing as done: ..." as close-issue.ps1 writes, rule 96: only that
    account's comments count).
It does NOT reopen: a person may have closed it on purpose. It posts one comment (the marker below is the
record, so a later run does nothing) asking the owner to check, and pr-sweep.ps1's ISSUE-CLOSED-WITHOUT-FIX
row (#716) is the lead's flag. Exit 0, or 1 when GitHub couldn't be read.

The `gh` it runs can be swapped through $env:CLOSED_UNPROVEN_GH, which closed-unproven.test.ps1 uses.

.EXAMPLE
scripts/fleet/closed-unproven.ps1 -DryRun
#>
[CmdletBinding()]
param(
    [string] $Repo = 'mailcrane/mailcrane',
    [int] $Hours = 24,
    [string] $Now,
    [switch] $DryRun
)

$gh = if ($env:CLOSED_UNPROVEN_GH) { $env:CLOSED_UNPROVEN_GH } else { 'gh' }
. (Join-Path $PSScriptRoot 'gh-call.ps1')
function Invoke-Gh([string[]] $Arguments) {
    # gh's output is UTF-8; read it as such (#2603).
    $savedEnc = Enter-GhUtf8
    try { $out = & $gh @Arguments 2>$null; $code = $LASTEXITCODE } finally { Exit-GhUtf8 $savedEnc }
    if ($code -ne 0) { return $null }
    return ($out -join "`n")
}

$fleet = "$env:CLOSE_ISSUE_FLEET_ACCOUNT".Trim()
if (-not $fleet) { Write-Output 'closed-unproven: CLOSE_ISSUE_FLEET_ACCOUNT is not set: nothing can be trusted, so nothing is done.'; exit 1 }
$actors = @($fleet) + @("$env:CLOSED_UNPROVEN_ACTORS" -split ',' | ForEach-Object { $_.Trim() } | Where-Object { $_ })
$at = if ($Now) { ([datetime]$Now).ToUniversalTime() } else { (Get-Date).ToUniversalTime() }
$since = $at.AddHours(-$Hours)
$marker = '**auto-close:** closed as completed with no merged fix.'
$owner, $name = $Repo -split '/', 2

$raw = Invoke-Gh @('api', '--paginate', "repos/$Repo/issues?state=closed&since=$($since.ToString('yyyy-MM-ddTHH:mm:ssZ'))&per_page=100", '--jq', '.[] | {number, pr: (.pull_request != null), reason: .state_reason, closedAt: .closed_at, by: .closed_by.login}')
if ($null -eq $raw) { Write-Output "closed-unproven: can't read the closed issues."; exit 1 }
$errors = 0
foreach ($line in @($raw -split "`n" | Where-Object { $_.Trim() })) {
    $i = $line | ConvertFrom-Json
    $n = [int]$i.number
    if ($i.pr -or "$($i.reason)" -ne 'completed' -or -not $i.closedAt) { continue }
    if (([datetime]$i.closedAt).ToUniversalTime() -lt $since) { continue }
    # GitHub's search lags a merge by minutes: an issue closed a moment ago may have a fix not indexed yet.
    if (([datetime]$i.closedAt).ToUniversalTime() -gt $at.AddMinutes(-10)) { continue }
    if (-not "$($i.by)") { Write-Output "closed-unproven: #$n has no closed_by in the list: left alone."; continue }
    if ("$($i.by)" -notin $actors) { Write-Output "closed-unproven: #$n closed by $($i.by), not the fleet: left alone."; continue }

    # The fleet's own comments: the closing evidence and our marker.
    $comments = Invoke-Gh @('api', '--paginate', "repos/$Repo/issues/$n/comments", '--jq', '.[] | {user: .user.login, body: .body}')
    if ($null -eq $comments) { Write-Output "closed-unproven: can't read #$n's comments."; $errors++; continue }
    $bodies = @($comments -split "`n" | Where-Object { $_.Trim() } | ForEach-Object { $_ | ConvertFrom-Json })
    if (@($bodies | Where-Object { "$($_.body)".StartsWith($marker) }).Count -gt 0) { Write-Output "closed-unproven: #$n already has the comment."; continue }
    $evidence = @($bodies | Where-Object { "$($_.user)" -in $actors -and "$($_.body)" -match '(?m)^\*\*[^*\r\n]+:\*\*\s+Closing(: fixed by #\d+| as done:)' })
    if ($evidence.Count -gt 0) { Write-Output "closed-unproven: #$n has the fleet's closing evidence."; continue }

    # A merged PR that closes it: GitHub's link (any base), or a merged PR whose body names it.
    $fields = 'number mergedAt'
    $q1 = "query(`$owner:String!,`$name:String!,`$n:Int!){repository(owner:`$owner,name:`$name){issue(number:`$n){closedByPullRequestsReferences(first:20,includeClosedPrs:true){nodes{$fields}}}}}"
    $linked = Invoke-Gh @('api', 'graphql', '-f', "query=$q1", '-f', "owner=$owner", '-f', "name=$name", '-F', "n=$n")
    if ($null -eq $linked) { Write-Output "closed-unproven: can't read the PRs linked to #$n."; $errors++; continue }
    $prs = @(($linked | ConvertFrom-Json).data.repository.issue.closedByPullRequestsReferences.nodes)
    $q2 = "query(`$q:String!){search(type:ISSUE,first:50,query:`$q){nodes{... on PullRequest{$fields body}}}}"
    $found = Invoke-Gh @('api', 'graphql', '-f', "query=$q2", '-f', "q=repo:$Repo is:pr is:merged $n in:body")
    if ($null -eq $found) { Write-Output "closed-unproven: can't search the merged PRs naming #$n."; $errors++; continue }
    $keyword = "(?i)\b(close[sd]?|fix(e[sd])?|resolve[sd]?)\s*:?\s+#$n\b"
    foreach ($pr in @(($found | ConvertFrom-Json).data.search.nodes)) { if ($pr -and $pr.body -match $keyword) { $prs += $pr } }
    if (@($prs | Where-Object { $_ -and $_.mergedAt }).Count -gt 0) { Write-Output "closed-unproven: #$n has a merged fix."; continue }

    $note = "$marker No merged PR names it and no closing evidence was posted. It stays closed: if it is done, add the evidence (scripts/fleet/close-issue.ps1 -Done -Evidence ""..."" reads as one); if it is not, reopen it."
    if ($DryRun) { Write-Output "closed-unproven: #$n would get the comment."; continue }
    if ($null -eq (Invoke-Gh @('issue', 'comment', "$n", '--repo', $Repo, '--body', $note))) { Write-Output "closed-unproven: can't post on #$n."; $errors++; continue }
    Write-Output "closed-unproven: commented on #$n."
}
if ($errors -gt 0) { exit 1 }
exit 0
