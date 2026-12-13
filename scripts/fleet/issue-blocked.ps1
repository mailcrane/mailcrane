<#
.SYNOPSIS
Sets the `blocked` label on open fleet issues whose spec says "Depends on: #N" while #N isn't done, and takes it
off when everything listed is done (#734).

.DESCRIPTION
For each open issue labelled `fleet`, the latest spec comment by the fleet account (the rule spec-lint.ps1
uses, spec-text.ps1) is read, and its last "Depends on:" line goes to Get-OpenDependencies in depends-on.ps1,
the parser merge.ps1 and auto-queue.ps1 share. Only the fleet account's spec counts (rule 96): anyone else's
"Depends on:" is ignored. A dependency is done when it is a merged PR, or an issue closed as completed.

- something not done: `blocked` is added (and the label is created if the repository lacks it);
- all done: `blocked` is removed and one comment names what is done, so the spec seat's drift check and the
  lead's dispatch see it;
- "Depends on: none", or no "Depends on:" line: `blocked` is left as it is (a hand-set label stays);
- an issue closed as not planned keeps the issue blocked and gets one note for the lead (a marker comment
  stops a second one);
- a dependency gh can't read changes nothing for that issue until the next run.
It only writes when the label's state changes, so a run that has nothing to do changes nothing and never flaps.

.PARAMETER Repo
owner/name. Default: mailcrane/mailcrane.

.PARAMETER DryRun
Say what would change, change nothing.

.NOTES
Needs MERGE_FLEET_ACCOUNT (the fleet account's login; issue-blocked.yml sets it from FLEET_ACCOUNT) and a
token that can write issues. ISSUE_BLOCKED_GH swaps gh for a fake script in the tests.

.EXAMPLE
scripts/fleet/issue-blocked.ps1 -DryRun
#>
[CmdletBinding(PositionalBinding = $false)]
param(
    [string] $Repo = 'mailcrane/mailcrane',
    [switch] $DryRun
)
$gh = if ($env:ISSUE_BLOCKED_GH) { $env:ISSUE_BLOCKED_GH } else { 'gh' }
$account = "$env:MERGE_FLEET_ACCOUNT".Trim()
if (-not $account) { Write-Output 'issue-blocked: MERGE_FLEET_ACCOUNT is empty, so no spec can be told from anyone else''s: nothing changed.'; exit 2 }

. (Join-Path $PSScriptRoot 'gh-call.ps1')
function Invoke-Gh([string[]] $Arguments, [switch] $Write, [switch] $Once) { Invoke-GhCall $gh $Arguments -Write:$Write -Once:$Once }
. (Join-Path $PSScriptRoot 'depends-on.ps1')
. (Join-Path $PSScriptRoot 'spec-text.ps1')

$raw = Invoke-Gh @('issue', 'list', '--repo', $Repo, '--label', 'fleet', '--state', 'open', '--limit', '300', '--json', 'number,labels,comments,body,author')
if (-not $raw) { Write-Output "issue-blocked: can't list the open fleet issues."; exit 1 }
# Windows PowerShell hands a JSON array on as one object; the loop unrolls it.
$issues = @(($raw | ConvertFrom-Json) | ForEach-Object { $_ })

$labelReady = $false
function Add-BlockedLabel([int] $Number) {
    if (-not $script:labelReady) {
        Invoke-Gh @('label', 'create', 'blocked', '--repo', $Repo, '--color', 'B60205', '--description', 'Its spec says Depends on: an item that is not done yet', '--force') -Write | Out-Null
        $script:labelReady = $true
    }
    Invoke-Gh @('issue', 'edit', "$Number", '--repo', $Repo, '--add-label', 'blocked') -Write | Out-Null
}
function Send-Comment([int] $Number, [string] $Text) {
    $file = [IO.Path]::GetTempFileName()
    try {
        [IO.File]::WriteAllText($file, $Text)
        Invoke-Gh @('issue', 'comment', "$Number", '--repo', $Repo, '--body-file', $file) -Write -Once | Out-Null
    } finally { Remove-Item -LiteralPath $file -Force -ErrorAction SilentlyContinue }
}

$changed = 0
foreach ($issue in $issues) {
    $n = [int]$issue.number
    $spec = $null
    foreach ($c in @($issue.comments)) {
        if ("$($c.author.login)" -ieq $account -and (Test-SpecText "$($c.body)")) { $spec = "$($c.body)" }   # the last one wins
    }
    if (-not $spec -and "$($issue.author.login)" -ieq $account -and (Test-SpecText "$($issue.body)")) { $spec = "$($issue.body)" }
    if (-not $spec) { continue }
    # Every "Depends on" line (a list marker or bold may open it); none, or none naming an item ("Depends on:
    # none"), means the spec doesn't block, and a hand-set label stays.
    $line = (@($spec -split "`r?`n" | Where-Object { $_ -match '^[\s>*_-]*depends\s+on\b' }) -join "`n")
    if (-not [regex]::IsMatch($line, '#\d+')) { continue }

    $has = @($issue.labels | Where-Object { $_.name -eq 'blocked' }).Count -gt 0
    # Each #N the line names is checked on its own: Get-OpenDependencies reads only the run of refs right after
    # "depends on" (so `**Depends on #1804** (...) and on **#1831**` would give #1804 alone), and a ref it didn't
    # read must not count as done (review on #2105).
    $open = @()
    foreach ($ref in @([regex]::Matches($line, '(?:[\w.-]+/[\w.-]+)?#\d+') | ForEach-Object { $_.Value } | Select-Object -Unique)) {
        $open += @(Get-OpenDependencies $Repo "Depends on $ref" -IssuesNeedCompleted | ForEach-Object { $_ } | Where-Object { $_ })   # an array, wrapped once by its `return ,`
    }
    $unreadable = @($open | Where-Object { $_ -match '\(unreadable\)' })
    if ($unreadable.Count -gt 0 -and $unreadable.Count -eq $open.Count) {
        Write-Output "issue-blocked: #${n}: can't read $($open -join ', '); left as it is."
        continue
    }
    # Something readable is still open (an unreadable one beside it only holds back the unblock below).
    if ($open.Count -gt 0) {
        if (-not $has) {
            Write-Output "issue-blocked: #${n}: blocked by $($open -join ', ')$(if ($DryRun) { ' (dry run)' })."
            if (-not $DryRun) { Add-BlockedLabel $n }
            $changed++
        }
        foreach ($o in @($open | Where-Object { $_ -match '^(?:[\w.-]+/[\w.-]+)?#\d+ \(not planned\)$' })) {
            $dep = ($o -replace ' \(not planned\)$', '')
            $marker = "<!-- issue-blocked-not-planned $($dep -replace '^#', '') -->"
            if (@($issue.comments | Where-Object { "$($_.body)".Contains($marker) }).Count -gt 0) { continue }
            Write-Output "issue-blocked: #${n}: $dep was closed as not planned; noting it for the lead$(if ($DryRun) { ' (dry run)' })."
            if (-not $DryRun) {
                Send-Comment $n "**issue-blocked:** $dep was closed as not planned, so #$n stays blocked. The lead decides: change the spec's ``Depends on:`` line or close this issue.`n`n$marker"
            }
            $changed++
        }
        continue
    }
    if ($has) {
        $deps = @([regex]::Matches($line, '(?:[\w.-]+/[\w.-]+)?#\d+') | ForEach-Object { $_.Value } | Select-Object -Unique)
        Write-Output "issue-blocked: #${n}: unblocked, $($deps -join ', ') done$(if ($DryRun) { ' (dry run)' })."
        if (-not $DryRun) {
            Invoke-Gh @('issue', 'edit', "$n", '--repo', $Repo, '--remove-label', 'blocked') -Write | Out-Null
            if ($deps.Count -gt 0) { Send-Comment $n "**issue-blocked:** $($deps -join ', ') done, so ``blocked`` is off #$n.`n`n<!-- issue-blocked-cleared -->" }
        }
        $changed++
    }
}
Write-Output "issue-blocked: $($issues.Count) open fleet issue(s) read, $changed change(s)$(if ($DryRun) { ' (dry run)' })."
exit 0
