<#
.SYNOPSIS
Records a review round with findings on the exact commit review read (#1822): sets the commit status
`mailbot-review/findings` to failure on that full SHA, so pr-sweep shows the PR as waiting on its owner,
`owner (findings)`, instead of on review.

.DESCRIPTION
Findings used to exist only as comment text, which automation must not trust (rule 96), so pr-sweep showed
every uncleared PR as waiting on review, even while its owner had the findings (#1809 and #1817 on 10 Dec).
This script:

1. reads the PR and refuses unless it's open and its current head starts with -Sha (at least 7 hex), and
   unless review hasn't cleared that head: findings on a cleared head would be read by nothing (pr-sweep
   asks only uncleared heads, auto-queue and merge.ps1 read only the clearance), so `clear.ps1 -Revoke`
   comes first. The check fails closed: no fleet account, or statuses that couldn't be read, set nothing;
2. sets `mailbot-review/findings` to failure on that full SHA, never on "the head" or a prefix, with the
   description "<Count> findings, <Blocking> blocking" (only numbers, so no free text reaches gh);
3. reads the head again: if it moved meanwhile, it says so, naming both SHAs, and exits 2. The status stays
   on the reviewed commit, where it's true; pr-sweep reads the head's own statuses, so a new head goes back
   to `review` by itself.

It posts no comment: review's round summary is the comment.

-Answered is for the owner, after answering every finding without a push: it sets the same context to
success on -Sha ("answered without a push: back to review"), and pr-sweep shows the PR as waiting on
review again. -Qa -Answered does the same for QA's findings (`qa-pass.ps1 -Fail`'s `mailbot-qa/findings`,
"answered without a push: back to QA"), and pr-sweep shows the PR as waiting on QA again. QA itself records
findings with qa-pass.ps1 -Fail, so -Qa goes only with -Answered. -Answered refuses unless the newest status of its context on -Sha is a failure by the fleet account
("no findings recorded on <short>"), or
if a clearance (QA's pass for -Qa) already settled them, so a mistyped -Pr or -Sha sets nothing (#1838).

The red status this leaves on the PR page means "review has findings", not a CI failure. No gate reads it:
ci-ok, qa-gate, auto-queue and merge.ps1 read CheckRuns or their own named contexts only (rule 107).

Exit codes: 0 done, 2 refused (the reason is printed), 1 an error.

The `gh` it runs can be swapped for a fake through $env:FINDINGS_GH (a script path), which is how
findings.test.ps1 checks each case.

.EXAMPLE
scripts/fleet/findings.ps1 -Pr 1809 -Sha 3c6a670 -Count 6 -Blocking 2
scripts/fleet/findings.ps1 -Pr 1809 -Sha 3c6a670 -Answered
scripts/fleet/findings.ps1 -Pr 1809 -Sha 3c6a670 -Qa -Answered
#>
[CmdletBinding(PositionalBinding = $false)]
param(
    [Parameter(Mandatory)] [int] $Pr,
    # The commit review read: the full SHA or its start (at least 7 hex characters).
    [Parameter(Mandatory)] [string] $Sha,
    # The round's findings, and how many of them block.
    [int] $Count = -1,
    [int] $Blocking = -1,
    # Run by the owner: every finding is answered without a push, so the PR is review's turn again.
    [switch] $Answered,
    # With -Answered: QA's findings (mailbot-qa/findings) instead of review's.
    [switch] $Qa,
    [string] $Repo = 'mailcrane/mailcrane'
)

# Not 'Stop': in Windows PowerShell that turns any stderr line from gh into a terminating error.
# Exit codes are checked instead.

$gh = if ($env:FINDINGS_GH) { $env:FINDINGS_GH } else { 'gh' }
$context = if ($Qa) { 'mailbot-qa/findings' } else { 'mailbot-review/findings' }

function Exit-Refused([string] $Why) {
    Write-Output "findings: #$Pr refused: $Why"
    exit 2
}

function Exit-Error([string] $Why) {
    Write-Output "findings: error: $Why"
    exit 1
}

# gh, with its output as text; $null when it failed.
. (Join-Path $PSScriptRoot 'gh-call.ps1')
function Invoke-Gh([string[]] $Arguments) {
    # gh's output is UTF-8; read it as such (#2603).
    $savedEnc = Enter-GhUtf8
    try { $out = & $gh @Arguments 2>$null; $code = $LASTEXITCODE } finally { Exit-GhUtf8 $savedEnc }
    if ($code -ne 0) { return $null }
    return ($out -join "`n")
}

# $After: what was already set when this is the re-read, so a failed read doesn't hide it.
function Get-Head([string] $After = '') {
    $json = Invoke-Gh @('pr', 'view', "$Pr", '--repo', $Repo, '--json', 'state,headRefOid')
    if (-not $json) { Exit-Error $(if ($After) { "$After is set, but #$Pr couldn't be read again to check its head hadn't moved" } else { "#$Pr couldn't be read" }) }
    return ($json | ConvertFrom-Json)
}

$Sha = $Sha.Trim().ToLowerInvariant()
if ($Sha -notmatch '^[0-9a-f]{7,40}$') { Exit-Refused "-Sha must be 7 to 40 hex characters, not '$Sha'" }
if ($Qa -and -not $Answered) { Exit-Refused '-Qa goes only with -Answered: QA records its findings with qa-pass.ps1 -Fail' }
if ($Answered) {
    if ($PSBoundParameters.ContainsKey('Count') -or $PSBoundParameters.ContainsKey('Blocking')) { Exit-Refused '-Answered takes no -Count or -Blocking' }
    $state = 'success'
    $back = if ($Qa) { 'QA' } else { 'review' }
    $description = "answered without a push: back to $back"
} else {
    if (-not $PSBoundParameters.ContainsKey('Count') -or -not $PSBoundParameters.ContainsKey('Blocking')) { Exit-Refused '-Count and -Blocking are required (or -Answered)' }
    if ($Count -lt 1) { Exit-Refused "-Count must be at least 1, not ${Count}: a round with no findings is a clearance (clear.ps1)" }
    if ($Blocking -lt 0) { Exit-Refused "-Blocking can't be negative ($Blocking)" }
    if ($Blocking -gt $Count) { Exit-Refused "-Blocking ($Blocking) can't be more than -Count ($Count)" }
    $state = 'failure'
    $description = "$Count finding$(if ($Count -ne 1) { 's' }), $Blocking blocking"
}

$view = Get-Head
$head = "$($view.headRefOid)".ToLowerInvariant()
if ($view.state -ne 'OPEN') { Exit-Refused "it's $("$($view.state)".ToLowerInvariant()), not open" }
if ($head -notmatch '^[0-9a-f]{40}$') { Exit-Error "#$Pr's head couldn't be read ('$head')" }
if (-not $head.StartsWith($Sha)) {
    Exit-Refused "its head is $($head.Substring(0, 7)), not $($Sha.Substring(0, [Math]::Min(7, $Sha.Length))): the findings belong to the commit review read"
}
$short = $head.Substring(0, 7)

# Both guards read the fleet account and the head's statuses, and fail closed: without them nothing is set.
. (Join-Path $PSScriptRoot 'review-clearance.ps1')
$account = if ($env:MERGE_FLEET_ACCOUNT) { $env:MERGE_FLEET_ACCOUNT } else { "$(Invoke-Gh @('api', 'user', '--jq', '.login'))".Trim() }
if (-not $account) { Exit-Error "the fleet account couldn't be read (MERGE_FLEET_ACCOUNT unset and gh api user failed), so $short can't be checked; nothing is set" }
# per_page=100, newest first, so the newest status of each context is there; not paged (#1838).
$statuses = Read-HeadStatuses $Repo $head
if ($null -eq $statuses) { Exit-Error "the statuses of $short couldn't be read, so it can't be checked; nothing is set" }
if ($Answered) {
    # -Answered ends a round of findings: with none open on this head (a mistyped -Pr or -Sha, already
    # answered, or set by another account) it would leave a green "answered" where there was nothing (#1838).
    # Findings a clearance (or QA's pass) already settled count as closed, as in pr-sweep.
    $settledBy = if ($Qa) { $QaStatusContext } else { $ReviewStatusContext }
    if (-not (Get-FindingsStatus $Repo $head $account $context $settledBy $statuses)) {
        Exit-Refused "no $(if ($Qa) { 'QA ' })findings recorded on $short (no open $context failure by the fleet account), so there is nothing to answer"
    }
} elseif (Find-FleetStatus $statuses $ReviewStatusContext 'success' $account) {
    # Findings on a head review has cleared would be read by nothing, and it could still merge (review of #1837).
    Exit-Refused "review has cleared $short, so findings on it would be read by nothing. Take the clearance back first (clear.ps1 -Pr $Pr -Sha $short -Revoke -Reason ""...""), then record them."
}

# The status goes on the reviewed commit by its full SHA, never on whatever the head is by then.
if ($null -eq (Invoke-Gh @('api', "repos/$Repo/statuses/$head", '-f', "state=$state", '-f', "context=$context",
            '-f', "description=$description"))) {
    Exit-Error "the status couldn't be set on $short"
}

# The head may have moved while the status was set.
$now = "$((Get-Head "the $context status on $short").headRefOid)".ToLowerInvariant()
if ($now -ne $head) {
    $nowShort = if ($now.Length -ge 7) { $now.Substring(0, 7) } else { "'$now'" }
    Exit-Refused "the head moved to $nowShort while $short was being marked. $short keeps its status (it was reviewed); the new head has none, so pr-sweep shows it waiting on review."
}

$what = if ($Answered) { "$(if ($Qa) { 'QA findings' } else { 'findings' }) answered, back to $back" } else { "$description, waiting on its owner" }
Write-Output "findings: #$Pr ${short}: $what (status on $head)."
exit 0
