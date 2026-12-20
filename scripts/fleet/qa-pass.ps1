<#
.SYNOPSIS
The only way QA records a pass on a PR head (#762): sets the `mailbot-qa/passed` commit status on the exact
commit QA tested, adds the matching label and posts the verdict, and refuses when the PR's head is no longer
that commit.

.DESCRIPTION
A label belongs to the PR, not to the commit QA tested: on #679 `qa-light` stayed on while app code changed,
and the android/ gate passed on code QA never saw (rule 100). So the gate reads this status on the current
head (review-clearance.ps1's Get-QaPass), and this script:
1. reads the PR and refuses unless it's open and its current head starts with -Sha (at least 7 hex),
   and unless review has cleared that head (the fleet account's `mailbot-review/cleared`, rule 113):
   a pass on a head review hasn't cleared is usually thrown away by the next push (#928). -Force records
   it anyway, with a warning and a note in the verdict, for when the lead asks, and only with -AskedBy <seat>
   and -Ref <message or comment id> (#2291): both go in the status description and the verdict;
2. sets `mailbot-qa/passed` to success on that full SHA, with the level (verified or light) as its
   description;
3. reads the head again: if it moved meanwhile, it takes the QA labels off, says so and exits 2. The status
   stays on the tested commit, where it's true; the gate reads the head's own statuses, so it can't pass
   the new head;
4. otherwise adds `qa-verified` or `qa-light` (display only) and posts the verdict.

-Force when review has already cleared the head is ignored and needs nothing. retro.ps1 counts the
verdicts that say "recorded with -Force" per day (#2291).

-Revoke takes a pass back: the status on -Sha becomes failure, and the comment gives -Reason.

-Fail records that QA found problems on -Sha (#1822): with the same head checks as a pass (but no
clearance check), and only on a PR that touches android/ (the only PRs pr-sweep reads QA's findings on), it
sets `mailbot-qa/findings` to failure on that full SHA and posts -Reason. pr-sweep then shows the PR as
waiting on its owner, `owner (QA findings)`, not on QA (and no QA-STALL), until a push leaves the status on
the old commit, a pass, or the owner's `findings.ps1 -Qa -Answered` (answered without a push). A head that
has QA's pass is refused: -Revoke it first, since auto-queue and the queue gate read only the pass; so is a
head whose pass can't be ruled out (no fleet account, or its statuses couldn't be read). It takes no
-Level, -Note or -Force. The red status means "QA has findings", not a CI failure: no gate reads it.

Exit codes: 0 done, 2 refused (the reason is printed), 1 an error.

The `gh` it runs can be swapped for a fake through $env:QA_PASS_GH (a script path), which is how
qa-pass.test.ps1 checks each case.

.EXAMPLE
scripts/fleet/qa-pass.ps1 -Pr 679 -Sha a75f98b -Level verified
scripts/fleet/qa-pass.ps1 -Pr 650 -Sha a3da672 -Level light -Note "no device check needed: flows only"
scripts/fleet/qa-pass.ps1 -Pr 679 -Sha a75f98b -Revoke -Reason "tested the wrong APK"
scripts/fleet/qa-pass.ps1 -Pr 679 -Sha a75f98b -Fail -Reason "the reader crashes on rotate"
scripts/fleet/qa-pass.ps1 -Pr 857 -Sha d0530bc -Level light -Force -AskedBy mailbot.lead -Ref "#123" -Note "the lead asked before review"
#>
[CmdletBinding(PositionalBinding = $false)]
param(
    [Parameter(Mandatory)] [int] $Pr,
    # The commit QA tested: the full SHA or its start (at least 7 hex characters).
    [Parameter(Mandatory)] [string] $Sha,
    # verified: checked on a device or emulator; light: no device check needed, or couldn't test.
    [ValidateSet('verified', 'light')] [string] $Level,
    # Added to the verdict comment.
    [string] $Note,
    [switch] $Revoke,
    # QA found problems on -Sha (#1822): the owner's turn. Needs -Reason.
    [switch] $Fail,
    [string] $Reason,
    # Record the pass although review hasn't cleared the head (rule 113): only when the lead asks.
    [switch] $Force,
    # With -Force (#2291): who asked (mailbot.<seat>) and where (a message or comment id): both are recorded.
    [string] $AskedBy,
    [string] $Ref,
    [string] $Repo = 'mailcrane/mailcrane'
)

# Not 'Stop': in Windows PowerShell that turns any stderr line from gh into a terminating error.
# Exit codes are checked instead.

$gh = if ($env:QA_PASS_GH) { $env:QA_PASS_GH } else { 'gh' }
$context = 'mailbot-qa/passed'
$seat = if ($env:DEV_SYNC_SEAT) { $env:DEV_SYNC_SEAT } else { 'mailbot.qa' }

function Exit-Refused([string] $Why) {
    Write-Output "qa-pass: #$Pr refused: $Why"
    exit 2
}

function Exit-Error([string] $Why) {
    Write-Output "qa-pass: error: $Why"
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

# A display step (the label, the comment) after the status that decides: tried once more after a short
# pause when gh fails, since those failures have been transient (three in half an hour on 29 Nov, with
# the rate limit fine). The status itself is never retried here: it's the step that decides.
function Invoke-Retried([scriptblock] $Step) {
    $r = & $Step
    if ($null -ne $r) { return $r }
    Start-Sleep -Seconds $(if ($env:FLEET_RETRY_SECONDS) { [int]$env:FLEET_RETRY_SECONDS } else { 2 })
    return (& $Step)
}

# A PR comment through a file: Windows PowerShell splits a native argument that holds double quotes,
# so a comment body never goes on the command line (#811).
function Add-Comment([string] $Body) {
    $file = [IO.Path]::GetTempFileName()
    try {
        [IO.File]::WriteAllText($file, $Body)
        return (Invoke-Gh @('pr', 'comment', "$Pr", '--repo', $Repo, '--body-file', $file))
    } finally {
        Remove-Item -Force -LiteralPath $file -ErrorAction SilentlyContinue
    }
}

# $After: what was already set when this is the re-read, so a failed read doesn't hide it.
# -Fail also reads the PR's files: pr-sweep reads QA's findings only on a PR that touches android/.
function Get-Head([string] $After = '') {
    $fields = if ($Fail) { 'state,headRefOid,labels,files,changedFiles' } else { 'state,headRefOid,labels' }
    $json = Invoke-Gh @('pr', 'view', "$Pr", '--repo', $Repo, '--json', $fields)
    if (-not $json) { Exit-Error $(if ($After) { "$After is set, but #$Pr couldn't be read again to check its head hadn't moved" } else { "#$Pr couldn't be read" }) }
    return ($json | ConvertFrom-Json)
}

$Sha = $Sha.Trim().ToLowerInvariant()
if ($Sha -notmatch '^[0-9a-f]{7,40}$') { Exit-Refused "-Sha must be 7 to 40 hex characters, not '$Sha'" }
if ($Revoke -and -not "$Reason".Trim()) { Exit-Refused '-Revoke needs -Reason "why"' }
if ($Fail -and $Revoke) { Exit-Refused '-Fail and -Revoke are separate: -Revoke takes a pass back, -Fail records findings' }
if ($Fail -and ($Level -or "$Note".Trim() -or $Force)) { Exit-Refused '-Fail takes no -Level, -Note or -Force: put what QA found in -Reason' }
if ($Fail -and -not "$Reason".Trim()) { Exit-Refused '-Fail needs -Reason "what QA found"' }
if (-not $Revoke -and -not $Fail -and -not $Level) { Exit-Refused '-Level verified or -Level light is required' }
$label = if ($Level -eq 'light') { 'qa-light' } else { 'qa-verified' }

$view = Get-Head
$head = "$($view.headRefOid)".ToLowerInvariant()

if ($Revoke) {
    # The SHA to revoke: the head when it matches, otherwise -Sha must be a full SHA.
    $target = if ($head.StartsWith($Sha)) { $head } elseif ($Sha.Length -eq 40) { $Sha } else { '' }
    if (-not $target) { Exit-Refused "the head is $($head.Substring(0, 7)) now; give the full 40-character SHA to revoke an older one" }
    $short = $target.Substring(0, 7)
    if ($null -eq (Invoke-Gh @('api', "repos/$Repo/statuses/$target", '-f', 'state=failure', '-f', "context=$context",
                '-f', "description=QA pass of $short taken back"))) {
        Exit-Error "the failure status couldn't be set on $short"
    }
    # The label stands for the current head: revoking an older commit leaves it alone.
    if ($target -eq $head) { [void](Invoke-Gh @('pr', 'edit', "$Pr", '--repo', $Repo, '--remove-label', 'qa-verified', '--remove-label', 'qa-light')) }
    [void](Add-Comment "**${seat}:** #$Pr ${short}: QA pass taken back: $($Reason.Trim())")
    Write-Output "qa-pass: #$Pr $short QA pass taken back."
    exit 0
}

if ($view.state -ne 'OPEN') { Exit-Refused "it's $("$($view.state)".ToLowerInvariant()), not open" }
if (-not $head.StartsWith($Sha)) {
    Exit-Refused "its head is $($head.Substring(0, 7)), not $($Sha.Substring(0, [Math]::Min(7, $Sha.Length))): test the new head first"
}
$short = $head.Substring(0, 7)

if ($Fail) {
    # pr-sweep reads QA's findings only on a PR that touches android/ (no QA otherwise), so findings on any
    # other PR would show nowhere while it's queued (review of #1837). Files that couldn't be read refuse too.
    if ($null -eq $view.PSObject.Properties['files']) { Exit-Refused "its files couldn't be read, so it can't be checked for android/ changes" }
    # gh lists at most 100 files (#2436): for a longer PR the full list comes from the REST API (Resolve-PrFiles), and a
    # renamed file's old path counts. If that read fails, the list stays cut short and the PR is taken as touching
    # android/ (the refusal exists only to stop findings on a PR with no QA step, so doubt goes to accepting).
    $paths = @($view.files | ForEach-Object { "$($_.path)" })
    $total = if ($null -ne $view.PSObject.Properties['changedFiles']) { [int]$view.changedFiles } else { $paths.Count }
    $listCut = $false
    if ($total -gt $paths.Count) {
        . (Join-Path $PSScriptRoot 'queued-rules.ps1')
        $resolved = Resolve-PrFiles $Repo $Pr $paths $total
        $paths = @($resolved.Files) + @($resolved.Previous)
        if (-not $resolved.Full) {
            $listCut = $true
            Write-Output "qa-pass: #$Pr has $total files and only $(@($resolved.Files).Count) could be read (the list is cut short), so it is taken as touching android/."
        }
    }
    if (-not $listCut -and -not @($paths | Where-Object { $_ -like 'android/*' })) {
        Exit-Refused "it touches no android/ files, so it has no QA step and pr-sweep never reads QA's findings on it. Tell its owner and review instead."
    }
    # A pass on this head would still let it merge (auto-queue and the queue gate read only the pass): take it
    # back first, so the two never disagree. The check fails closed (review of #1837): with no fleet account,
    # or statuses that couldn't be read, a pass can't be ruled out, so nothing is set.
    . (Join-Path $PSScriptRoot 'review-clearance.ps1')
    $account = if ($env:MERGE_FLEET_ACCOUNT) { $env:MERGE_FLEET_ACCOUNT } else { "$(Invoke-Gh @('api', 'user', '--jq', '.login'))".Trim() }
    if (-not $account) { Exit-Error "the fleet account couldn't be read (MERGE_FLEET_ACCOUNT unset and gh api user failed), so $short can't be checked for a QA pass; nothing is set" }
    $statuses = Read-HeadStatuses $Repo $head
    if ($null -eq $statuses) { Exit-Error "the statuses of $short couldn't be read, so it can't be checked for a QA pass; nothing is set" }
    if (Find-FleetStatus $statuses $QaStatusContext 'success' $account) {
        Exit-Refused "$short has a QA pass. Take it back first (qa-pass.ps1 -Pr $Pr -Sha $short -Revoke -Reason ""...""), then record the findings."
    }
    # The findings go on the tested commit by its full SHA; the description holds no free text (#811).
    if ($null -eq (Invoke-Gh @('api', "repos/$Repo/statuses/$head", '-f', 'state=failure', '-f', 'context=mailbot-qa/findings',
                '-f', "description=QA found problems at $short"))) {
        Exit-Error "the findings status couldn't be set on $short"
    }
    $now = "$((Get-Head "the QA findings status on $short").headRefOid)".ToLowerInvariant()
    if ($now -ne $head) {
        Exit-Refused "the head moved to $($now.Substring(0, [Math]::Min(7, $now.Length))) while $short was being marked. $short keeps its findings status (it was tested); the new head has none, so test it."
    }
    if ($null -eq (Invoke-Retried { Add-Comment "**${seat}:** #$Pr ${short}: QA found problems: $($Reason.Trim())" })) {
        Exit-Error "#$Pr $short has its QA findings status, but the comment couldn't be posted"
    }
    Write-Output "qa-pass: #$Pr $short QA findings recorded (status on $head, comment); waiting on its owner."
    exit 0
}

# force-qa (#1080 review): review or the lead want a device check, so a light pass doesn't count. The
# labels come with the head; without them (an older gh, a cut answer) a light pass is refused too.
if (-not $Revoke -and $Level -eq 'light') {
    if ($null -eq $view.PSObject.Properties['labels']) { Exit-Refused "its labels couldn't be read, so a light pass can't be checked against force-qa" }
    if (@($view.labels | ForEach-Object { "$($_.name)" }) -contains 'force-qa') {
        Exit-Refused "it has force-qa: only -Level verified (a device check) passes it"
    }
}

# Rule 113 (#928): QA passes only a head review has cleared. The clearance is the fleet account's
# mailbot-review/cleared status on this exact commit, read the same way merge.ps1 and auto-queue do.
. (Join-Path $PSScriptRoot 'review-clearance.ps1')
$account = if ($env:MERGE_FLEET_ACCOUNT) { $env:MERGE_FLEET_ACCOUNT } else { "$(Invoke-Gh @('api', 'user', '--jq', '.login'))".Trim() }
$forced = $false
if (-not (Get-ReviewClearance $Repo $head $account)) {
    if (-not $Force) {
        Exit-Refused "review hasn't cleared $short yet (no mailbot-review/cleared from $(if ($account) { $account } else { 'the fleet account' }) on it). QA checks cleared heads only (rule 113): a later push would throw this pass away. -Force records it anyway, when the lead asks."
    }
    # #2291: the hatch needs a reason and leaves a record. Strict patterns: both end up in a comment that
    # carries a seat signature, so no newline, markdown or free text gets through.
    if (-not "$AskedBy".Trim() -or -not "$Ref".Trim()) {
        Exit-Refused '-Force needs -AskedBy <seat> and -Ref <message or comment id> (who asked, and where), e.g. -Force -AskedBy mailbot.lead -Ref "#123"'
    }
    if ($AskedBy -cnotmatch '^mailbot\.[a-z0-9][a-z0-9.-]{0,29}\z') { Exit-Refused "-AskedBy must be a seat name like mailbot.lead, not '$AskedBy'" }
    if ($Ref -cnotmatch '^[A-Za-z0-9#:/_.-]{1,80}\z') { Exit-Refused '-Ref must be 1 to 80 characters of letters, digits and # : / _ . - (a message or comment id)' }
    $forced = $true
    Write-Output "qa-pass: warning: #$Pr $short isn't cleared by review; recording the pass because of -Force (rule 113)."
}

# The status goes on the tested commit by its full SHA, never on whatever the head is by then.
# A forced pass names who asked and where; GitHub cuts a description at 140 characters, so when both
# don't fit, the status keeps the seat and the comment keeps the whole.
$description = $Level
if ($forced) {
    $description = "$Level, forced by $AskedBy, ref $Ref"
    if ($description.Length -gt 140) { $description = "$Level, forced by $AskedBy" }
}
if ($null -eq (Invoke-Gh @('api', "repos/$Repo/statuses/$head", '-f', 'state=success', '-f', "context=$context",
            '-f', "description=$description"))) {
    Exit-Error "the status couldn't be set on $short, so no pass is recorded"
}

# The head may have moved while the status was set.
$now = "$((Get-Head "the QA pass status on $short").headRefOid)".ToLowerInvariant()
if ($now -ne $head) {
    [void](Invoke-Gh @('pr', 'edit', "$Pr", '--repo', $Repo, '--remove-label', 'qa-verified', '--remove-label', 'qa-light'))
    Exit-Refused "the head moved to $($now.Substring(0, 7)) while $short was being passed. $short keeps its status (it was tested); the new head has no QA pass, so test it."
}

if ($null -eq (Invoke-Retried { Invoke-Gh @('pr', 'edit', "$Pr", '--repo', $Repo, '--add-label', $label) })) {
    Exit-Error "the status is set on $short, but the $label label couldn't be added"
}
$text = "QA $Level at $short" + $(if ("$Note".Trim()) { ": $($Note.Trim())" } else { '' }) +
    $(if ($forced) { " (recorded with -Force before review cleared this head, asked by $AskedBy, ref $Ref, rule 113)" } else { '' })
$verdict = "**${seat}:** #$Pr ${short}: $text"
if ($null -eq (Invoke-Retried { Add-Comment $verdict })) {
    Exit-Error "#$Pr $short has its QA pass (status and label), but the comment couldn't be posted"
}
Write-Output "qa-pass: #$Pr $short passed QA ($Level; status on $head, label, comment)."
exit 0
