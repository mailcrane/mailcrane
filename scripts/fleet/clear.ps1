<#
.SYNOPSIS
The only way review clears a PR head (#743): sets the `mailbot-review/cleared` commit status on the exact
commit review read, adds the `review-cleared` label and posts the clearance comment, and refuses when the
PR's head is no longer that commit.

.DESCRIPTION
During a status backfill a head moved between review's listing and its status call, and a clearance sat
on a commit nobody had reviewed for 26 s (#743). So this script:

1. reads the PR and refuses unless it's open and its current head starts with -Sha (at least 7 hex);
2. sets the status on that full SHA, never on "the head", with the SHA in its description;
3. reads the head again: if it moved meanwhile, it takes the label off, says so and exits 2. The status
   stays on the reviewed commit, where it's true; auto-queue and merge.ps1 read the head's own statuses
   (review-clearance.ps1), so it can't clear the new head;
4. otherwise adds `review-cleared` and posts the comment ("#612 3c6a670: no findings, cleared").

-Revoke takes a clearance back: the status on -Sha becomes failure, and the comment gives -Reason. The
label comes off only when -Sha is the current head; revoking an older commit leaves the head's label.

Exit codes: 0 done, 2 refused (the reason is printed), 1 an error.

The `gh` it runs can be swapped for a fake through $env:CLEAR_GH (a script path), which is how
clear.test.ps1 checks each case.

.EXAMPLE
scripts/fleet/clear.ps1 -Pr 612 -Sha 3c6a670
scripts/fleet/clear.ps1 -Pr 612 -Sha 3c6a670 -Note "light pass, no findings; deferral #700 exists"
scripts/fleet/clear.ps1 -Pr 612 -Sha 3c6a670 -Revoke -Reason "cleared the wrong head"
#>
[CmdletBinding(PositionalBinding = $false)]
param(
    [Parameter(Mandatory)] [int] $Pr,
    # The commit review read: the full SHA or its start (at least 7 hex characters).
    [Parameter(Mandatory)] [string] $Sha,
    # Replaces "no findings, cleared" in the comment.
    [string] $Note,
    [switch] $Revoke,
    [string] $Reason,
    [string] $Repo = 'mailcrane/mailcrane'
)

# Not 'Stop': in Windows PowerShell that turns any stderr line from gh into a terminating error.
# Exit codes are checked instead.

$gh = if ($env:CLEAR_GH) { $env:CLEAR_GH } else { 'gh' }
$context = 'mailbot-review/cleared'
$seat = if ($env:DEV_SYNC_SEAT) { $env:DEV_SYNC_SEAT } else { 'mailbot.review' }

function Exit-Refused([string] $Why) {
    Write-Output "clear: #$Pr refused: $Why"
    exit 2
}

function Exit-Error([string] $Why) {
    Write-Output "clear: error: $Why"
    exit 1
}

# gh, with its output as text; $null when it failed.
function Invoke-Gh([string[]] $Arguments) {
    $out = & $gh @Arguments 2>$null
    if ($LASTEXITCODE -ne 0) { return $null }
    return ($out -join "`n")
}

# Free text goes to gh through a file, never as an argument: Windows PowerShell 5.1 doesn't escape
# embedded double quotes for native programs, so a body with " was split (#811).
function New-BodyFile([string] $Text) {
    $path = [IO.Path]::GetTempFileName()
    [IO.File]::WriteAllText($path, $Text, (New-Object Text.UTF8Encoding $false))
    return $path
}

# A display step (the label, the comment) after the status that decides: tried once more after a short
# pause when gh fails, since those failures have been transient (three in half an hour on 29 Nov, with
# the rate limit fine). The status itself is never retried here: it's the step that decides.
function Invoke-Retried([scriptblock] $Step) {
    $r = & $Step
    if ($null -ne $r) { return $r }
    Start-Sleep -Seconds $(if ($env:FLEET_RETRY_SECONDS) { [int]$env:FLEET_RETRY_SECONDS } else { 2 })
    return (& $Step)
}

# A PR comment, its body passed through a file. $null when gh failed.
function Add-PrComment([string] $Text) {
    $file = New-BodyFile $Text
    $r = Invoke-Gh @('pr', 'comment', "$Pr", '--repo', $Repo, '--body-file', $file)
    Remove-Item -LiteralPath $file -ErrorAction SilentlyContinue
    return $r
}

function Get-Head {
    $json = Invoke-Gh @('pr', 'view', "$Pr", '--repo', $Repo, '--json', 'state,headRefOid')
    if (-not $json) { Exit-Error "#$Pr couldn't be read" }
    return ($json | ConvertFrom-Json)
}

$Sha = $Sha.Trim().ToLowerInvariant()
if ($Sha -notmatch '^[0-9a-f]{7,40}$') { Exit-Refused "-Sha must be 7 to 40 hex characters, not '$Sha'" }
if ($Revoke -and -not "$Reason".Trim()) { Exit-Refused '-Revoke needs -Reason "why"' }

$view = Get-Head
$head = "$($view.headRefOid)".ToLowerInvariant()

if ($Revoke) {
    # The SHA to revoke: the head when it matches, otherwise -Sha must be a full SHA.
    $target = if ($head.StartsWith($Sha)) { $head } elseif ($Sha.Length -eq 40) { $Sha } else { '' }
    if (-not $target) { Exit-Refused "the head is $($head.Substring(0, 7)) now; give the full 40-character SHA to revoke an older one" }
    $short = $target.Substring(0, 7)
    if ($null -eq (Invoke-Gh @('api', "repos/$Repo/statuses/$target", '-f', 'state=failure', '-f', "context=$context",
                '-f', "description=Clearance of $short taken back"))) {
        Exit-Error "the failure status couldn't be set on $short"
    }
    # The label stands for the current head: revoking an older commit leaves it alone.
    if ($target -eq $head) { [void](Invoke-Gh @('pr', 'edit', "$Pr", '--repo', $Repo, '--remove-label', 'review-cleared')) }
    [void](Add-PrComment "**${seat}:** #$Pr ${short}: clearance taken back: $($Reason.Trim())")
    Write-Output "clear: #$Pr $short clearance taken back."
    exit 0
}

if ($view.state -ne 'OPEN') { Exit-Refused "it's $("$($view.state)".ToLowerInvariant()), not open" }
if (-not $head.StartsWith($Sha)) {
    Exit-Refused "its head is $($head.Substring(0, 7)), not $($Sha.Substring(0, [Math]::Min(7, $Sha.Length))): review the new head first"
}
$short = $head.Substring(0, 7)

# The status goes on the reviewed commit by its full SHA, never on whatever the head is by then.
if ($null -eq (Invoke-Gh @('api', "repos/$Repo/statuses/$head", '-f', 'state=success', '-f', "context=$context",
            '-f', "description=Review cleared $short"))) {
    Exit-Error "the status couldn't be set on $short, so nothing is cleared"
}

# The head may have moved while the status was set.
$now = "$((Get-Head).headRefOid)".ToLowerInvariant()
if ($now -ne $head) {
    [void](Invoke-Gh @('pr', 'edit', "$Pr", '--repo', $Repo, '--remove-label', 'review-cleared'))
    Exit-Refused "the head moved to $($now.Substring(0, 7)) while $short was being cleared. $short keeps its status (it was reviewed); the new head isn't cleared, so review it."
}

if ($null -eq (Invoke-Retried { Invoke-Gh @('pr', 'edit', "$Pr", '--repo', $Repo, '--add-label', 'review-cleared') })) {
    Exit-Error "the status is set on $short, but the review-cleared label couldn't be added"
}
$text = if ("$Note".Trim()) { $Note.Trim() } else { 'no findings, cleared' }
$comment = "**${seat}:** #$Pr ${short}: $text"
if ($null -eq (Invoke-Retried { Add-PrComment $comment })) {
    Exit-Error "#$Pr $short is cleared (status and label), but the comment couldn't be posted"
}
Write-Output "clear: #$Pr $short cleared (status on $head, label, comment)."
exit 0
