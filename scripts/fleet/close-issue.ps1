<#
.SYNOPSIS
Closes a GitHub issue only when the record says it's done (#716): a merged PR that references it, or
an explicit reason given here. The fleet closes issues only through this script; close-guard.ps1
refuses `gh issue close` and its API forms in seat sessions.

.DESCRIPTION
It re-reads the issue and its pull requests from GitHub in the same call, never from memory or prose
("fixed in #686" is not a merge). It closes the issue when one of these holds:

  (default)                 a PR with mergedAt set, into any base (main, website or a stacked parent),
                            that references the issue: GitHub links it as closing the issue, or its
                            body says "Closes #n", "Fixes #n" or "Resolves #n". Because a body can be
                            edited after the merge, the PR must be the fleet account's, or its body
                            unedited since the merge (rule 96, #730). Closing as completed.
  -Duplicate <m>            issue #m exists. Closing as duplicate.
  -NotPlanned -Reason "…"   Closing as not planned.
  -Done -Evidence "…"       for a task with no code change (a measurement, a setting). Closing as completed.

It posts the evidence as the closing comment (the merged PR, the duplicate, the reason), signed with the
seat name from DEV_SYNC_SEAT, then sets the issue's state and state_reason.

Exit codes: 0 closed (or already closed), 2 refused (the reason is printed), 1 an error.

The `gh` it runs can be swapped for a fake through $env:CLOSE_ISSUE_GH (a script path), which is how
close-issue.test.ps1 checks each case. $env:CLOSE_ISSUE_FLEET_ACCOUNT names the fleet's account where gh
isn't signed in as a user (a workflow token, #897).

.EXAMPLE
scripts/fleet/close-issue.ps1 649
scripts/fleet/close-issue.ps1 623 -Done -Evidence "Warm CI measured at 7m09-7m42, under the 8 min target"
scripts/fleet/close-issue.ps1 698 -Duplicate 649
#>
[CmdletBinding(PositionalBinding = $false)]
param(
    [Parameter(Mandatory, Position = 0)] [int] $Issue,
    [int] $Duplicate,
    [switch] $NotPlanned,
    [string] $Reason,
    [switch] $Done,
    [string] $Evidence,
    [string] $Repo = 'mailcrane/mailcrane',
    # Check everything and print what it would do, without commenting or closing.
    [switch] $DryRun
)

# Not 'Stop': in Windows PowerShell that turns any stderr line from gh into a terminating error.
# Exit codes are checked instead.

$gh = if ($env:CLOSE_ISSUE_GH) { $env:CLOSE_ISSUE_GH } else { 'gh' }
$seat = if ($env:DEV_SYNC_SEAT) { $env:DEV_SYNC_SEAT } else { 'fleet' }

function Exit-Refused([string] $Why) {
    Write-Output "close-issue: #$Issue refused: $Why"
    exit 2
}

function Exit-Error([string] $Why) {
    Write-Output "close-issue: error: $Why"
    exit 1
}

# gh, with its output as text; $null when it failed.
# gh, with one retry on an HTTP 5xx and its status printed on any failure (gh-call.ps1, #960).
. (Join-Path $PSScriptRoot 'gh-call.ps1')
. (Join-Path $PSScriptRoot 'issue-refs.ps1')   # Remove-BodyBom (#2372)
# -Once: no 5xx retry, for a comment, which a retry could post twice.
function Invoke-Gh([string[]] $Arguments, [switch] $Once) { Invoke-GhCall $gh $Arguments -Once:$Once }

# Free text goes to gh through a file, never as an argument: Windows PowerShell 5.1 doesn't escape
# embedded double quotes for native programs, so a body with " was split (#811).
function New-BodyFile([string] $Text) {
    $path = [IO.Path]::GetTempFileName()
    [IO.File]::WriteAllText($path, $Text, (New-Object Text.UTF8Encoding $false))
    return $path
}

$modes = @(@(($Duplicate -gt 0), $NotPlanned.IsPresent, $Done.IsPresent) | Where-Object { $_ }).Count
if ($modes -gt 1) { Exit-Refused 'give at most one of -Duplicate, -NotPlanned and -Done' }
if ($NotPlanned -and -not $Reason.Trim()) { Exit-Refused '-NotPlanned needs -Reason "why"' }
if ($Done -and -not $Evidence.Trim()) { Exit-Refused '-Done needs -Evidence "what shows it is done"' }
if ($Duplicate -eq $Issue) { Exit-Refused 'an issue cannot duplicate itself' }

$owner, $name = $Repo -split '/', 2
$issueJson = Invoke-Gh @('issue', 'view', "$Issue", '--repo', $Repo, '--json', 'state,title')
if (-not $issueJson) { Exit-Error "issue #$Issue couldn't be read" }
$found = $issueJson | ConvertFrom-Json
if ($found.state -ne 'OPEN') {
    Write-Output "close-issue: #$Issue is already closed; nothing to do."
    exit 0
}

$stateReason = 'completed'
if ($Duplicate -gt 0) {
    $dupJson = Invoke-Gh @('issue', 'view', "$Duplicate", '--repo', $Repo, '--json', 'number')
    if (-not $dupJson) { Exit-Refused "issue #$Duplicate doesn't exist, so #$Issue can't be its duplicate" }
    $stateReason = 'duplicate'
    $comment = "Closing as a duplicate of #$Duplicate."
} elseif ($NotPlanned) {
    $stateReason = 'not_planned'
    $comment = "Closing as not planned: $($Reason.Trim())"
} elseif ($Done) {
    $comment = "Closing as done: $($Evidence.Trim())"
} else {
    # PRs GitHub links as closing this issue (any state), plus merged PRs whose body names it with a
    # closing keyword: GitHub links those only for the default branch, so a PR into website or a
    # stacked parent would otherwise be missed (#703).
    $fields = 'number mergedAt baseRefName lastEditedAt author{login}'
    $query = "query(`$owner:String!,`$name:String!,`$n:Int!){repository(owner:`$owner,name:`$name){issue(number:`$n){closedByPullRequestsReferences(first:20,includeClosedPrs:true){nodes{$fields}}}}}"
    $linkedJson = Invoke-Gh @('api', 'graphql', '-f', "query=$query", '-f', "owner=$owner", '-f', "name=$name", '-F', "n=$Issue")
    if (-not $linkedJson) { Exit-Error "the PRs linked to #$Issue couldn't be read" }
    $prs = @(($linkedJson | ConvertFrom-Json).data.repository.issue.closedByPullRequestsReferences.nodes)

    $search = "query(`$q:String!){search(type:ISSUE,first:50,query:`$q){nodes{... on PullRequest{$fields body}}}}"
    $searchJson = Invoke-Gh @('api', 'graphql', '-f', "query=$search", '-f', "q=repo:$Repo is:pr is:merged $Issue in:body")
    if (-not $searchJson) { Exit-Error "merged PRs naming #$Issue couldn't be searched" }
    $keyword = "(?i)\b(close[sd]?|fix(e[sd])?|resolve[sd]?)\s*:?\s+#$Issue\b"
    foreach ($pr in @(($searchJson | ConvertFrom-Json).data.search.nodes)) {
        if ($pr -and (Remove-BodyBom "$($pr.body)") -match $keyword) { $prs += $pr }
    }

    # Rule 96 (#730): which issue a PR fixes comes from its body, which its author can edit after the
    # merge. Trust it only from the fleet account's PRs, or from a body nobody edited after the merge,
    # so the closing line was there when a maintainer merged it.
    # CLOSE_ISSUE_FLEET_ACCOUNT where gh runs as a workflow token that has no user (close-merged.yml, #897).
    $fleet = if ($env:CLOSE_ISSUE_FLEET_ACCOUNT) { $env:CLOSE_ISSUE_FLEET_ACCOUNT.Trim() } else { "$(Invoke-Gh @('api', 'user', '--jq', '.login'))".Trim() }
    # Without it, which PRs are the fleet's can't be told (#830): refuse rather than guess.
    if (-not $fleet) { Exit-Error "can't tell the fleet's account (gh api user failed): sign gh in, then run it again." }
    $trusted = {
        param($Pr)
        if ($Pr.author -and $Pr.author.login -eq $fleet) { return $true }
        if (-not $Pr.lastEditedAt) { return $true }
        return ([datetime]$Pr.lastEditedAt) -le ([datetime]$Pr.mergedAt)
    }

    $merged = @($prs | Where-Object { $_ -and $_.mergedAt } | Sort-Object { [datetime]$_.mergedAt })
    if ($merged.Count -eq 0) {
        $open = @($prs | Where-Object { $_ -and -not $_.mergedAt } | ForEach-Object { "#$($_.number)" } | Select-Object -Unique)
        $which = if ($open.Count -gt 0) { " ($($open -join ', ') not merged yet)" } else { '' }
        Exit-Refused "no merged PR references it$which. Wait for the merge, or give -Duplicate, -NotPlanned -Reason or -Done -Evidence."
    }
    $untrusted = @($merged | Where-Object { -not (& $trusted $_) })
    $merged = @($merged | Where-Object { & $trusted $_ })
    if ($merged.Count -eq 0) {
        $list = ($untrusted | ForEach-Object { "#$($_.number)" } | Select-Object -Unique) -join ', '
        Exit-Refused "$list merged, but it isn't the fleet account's PR and its body was edited after the merge, so its closing line can't be trusted (rule 96). Check it, then use -Done -Evidence `"…`"."
    }
    $fix = $merged[0]
    $when = ([datetime]$fix.mergedAt).ToUniversalTime().ToString('yyyy-MM-dd HH:mm')
    $comment = "Closing: fixed by #$($fix.number), merged into ``$($fix.baseRefName)`` at $when UTC."
}

$body = "**${seat}:** $comment"
if ($DryRun) {
    Write-Output "close-issue: #$Issue would close as $stateReason with the comment: $body"
    exit 0
}
$file = New-BodyFile $body
$posted = $null -ne (Invoke-Gh @('issue', 'comment', "$Issue", '--repo', $Repo, '--body-file', $file) -Once)
Remove-Item -LiteralPath $file -ErrorAction SilentlyContinue
if (-not $posted) {
    Exit-Error "the closing comment couldn't be posted, so #$Issue stays open"
}
if ($null -eq (Invoke-Gh @('api', '-X', 'PATCH', "repos/$Repo/issues/$Issue", '-f', 'state=closed', '-f', "state_reason=$stateReason"))) {
    Exit-Error "#$Issue couldn't be closed (the comment is posted)"
}
Write-Output "close-issue: #$Issue closed as $stateReason. $comment"
exit 0
