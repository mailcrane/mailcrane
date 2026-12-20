<#
.SYNOPSIS
Puts an issue or pull request on its project board, the app board or the fleet board (#1015), and sets
its fields.

.DESCRIPTION
See docs/fleet.md ("The project board"). The lead runs it on dispatch and at
hand-offs, so the board shows who has what. GitHub stays the record and the
Synapse board stays the live layer; this only mirrors the state onto the
project. Adding an item that's already on the board is harmless.

GitHub limits how fast one login may edit (a secondary rate limit, shared by every seat; rule 128,
#1019). So it reads the item's fields on that board once and writes only the ones that differ (an
unchanged item costs no write), its writes go through gh-call.ps1 (at least 1 s apart, at most 60 a
minute), and when GitHub's limit refuses a write twice it stops with exit code 3: a loop calling it for
many items must stop on that too. $env:PROJECT_SYNC_GH swaps gh (project-sync.test.ps1).

Which board (-Board auto, the default): the one board-route.ps1's Get-ItemBoard picks from the item's
labels, body and (for a pull request) changed files, as board-sync does, so the two never disagree.
-Board app or -Board fleet overrides it. The fleet board is found by title ("Mailcrane fleet"); without
one, the app board is used. Phase, Priority and Group exist only on the app board, so they're skipped,
with a note, on the fleet board.

Uses your existing `gh` sign-in, which needs the `project` scope
(`gh auth refresh -s project`, done once by the maintainer). No secrets.

.EXAMPLE
scripts/fleet/project-sync.ps1 -Item 538 -Status 'In progress' -Seat dev3
Adds #538 (an issue or a pull request) to the board, in progress, held by dev3.

.EXAMPLE
scripts/fleet/project-sync.ps1 -Item 522 -Status 'In review' -Group G6 -Phase M4
#>
[CmdletBinding(PositionalBinding = $false)]
param(
    [Parameter(Mandatory)] [int] $Item,
    [ValidateSet('Backlog', 'Ready', 'In progress', 'In review', 'QA', 'Done')]
    [string] $Status,
    [ValidateSet('dev1', 'dev2', 'dev3', 'review', 'qa', 'spec', 'docs', 'coach', 'lead', 'windows', 'human')]
    [string] $Seat,
    # Grouped dispatch, for example G6 (docs/fleet.md). '-' clears it.
    [string] $Group,
    [ValidateSet('M3', 'M4', 'M5', 'M6', 'M7', 'M8', 'post-1.0')]
    [string] $Phase,
    [ValidateSet('P1', 'P2', 'P3', 'P4')]
    [string] $Priority,
    [string] $Repo = 'mailcrane/mailcrane',
    # The org board (#624); the old user board at users/level-98/projects/1 is retired.
    [string] $Owner = 'mailcrane',
    # The app board (project 1); the fleet board is found by title.
    [int] $Project = 1,
    [ValidateSet('auto', 'app', 'fleet')]
    [string] $Board = 'auto'
)
. (Join-Path $PSScriptRoot 'board-route.ps1')
. (Join-Path $PSScriptRoot 'gh-call.ps1')
$gh = if ($env:PROJECT_SYNC_GH) { $env:PROJECT_SYNC_GH } else { 'gh' }

# Not 'Stop': in Windows PowerShell that turns any stderr line from gh into a
# terminating error when the output is redirected. Exit codes are checked.

function Stop-Sync([string] $Message) {
    Write-Host "project-sync: $Message" -ForegroundColor Red
    exit 1
}

if (-not $env:PROJECT_SYNC_GH -and -not (Get-Command gh -ErrorAction SilentlyContinue)) { Stop-Sync "'gh' is not on PATH." }

# The issue API answers for pull requests too, with the pull request's URL.
$ghEnc = Enter-GhUtf8; try { $url = & $gh api "repos/$Repo/issues/$Item" --jq .html_url 2>$null; $code = $LASTEXITCODE } finally { Exit-GhUtf8 $ghEnc }
if ($code -ne 0 -or -not $url) { Stop-Sync "#$Item not found in $Repo." }

# Which board (#1015).
$target = $Board
if ($target -eq 'auto') {
    $ghEnc = Enter-GhUtf8; try { $issueJson = & $gh api "repos/$Repo/issues/$Item" 2>$null } finally { Exit-GhUtf8 $ghEnc }
    $issue = if ($issueJson) { ($issueJson -join "`n") | ConvertFrom-Json } else { $null }
    $labels = @($issue.labels | ForEach-Object { $_.name })
    $files = $null
    if ($issue -and $issue.pull_request) {
        $ghEnc = Enter-GhUtf8; try { $files = @(& $gh api "repos/$Repo/pulls/$Item/files" --paginate --jq '.[].filename' 2>$null) } finally { Exit-GhUtf8 $ghEnc }
        # board-sync sees at most 100 files: route a PR with more by its labels, as it does.
        if ($files.Count -ge 100) { $files = $null }
    }
    # The alpha path (#917 and the release items) stays on the app board, as board-sync decides.
    $ghEnc = Enter-GhUtf8; try { $checklist = & $gh api "repos/$Repo/issues/$AlphaChecklistIssue" --jq .body 2>$null } finally { Exit-GhUtf8 $ghEnc }
    $alpha = Get-AlphaNumbers "$($checklist -join "`n")"
    $closes = @([regex]::Matches("$($issue.body)", '(?i)\b(?:close[sd]?|fix(?:e[sd])?|resolve[sd]?)\s*:?\s+#(\d+)') | ForEach-Object { [int]$_.Groups[1].Value })
    # A PR closing an alpha item: by whether it's a PR, not by its file list (a PR with 100 or more files has
    # none here), as board-sync decides.
    $alphaPath = $alpha.ContainsKey($Item) -or ($issue -and $issue.pull_request -and @($closes | Where-Object { $alpha.ContainsKey($_) }).Count -gt 0)
    $target = Get-ItemBoard $labels $files "$($issue.body)" $alphaPath "$($issue.milestone.title)"
}
if ($target -eq 'fleet') {
    $ghEnc = Enter-GhUtf8; try { $list = & $gh project list --owner $Owner --format json --limit 50 2>$null } finally { Exit-GhUtf8 $ghEnc }
    $fleetNumber = if ($list) { @((($list -join "`n") | ConvertFrom-Json).projects | Where-Object { $_.title -eq $FleetBoardTitle -and -not $_.closed } | ForEach-Object { $_.number }) | Select-Object -First 1 } else { $null }
    if ($fleetNumber) {
        $Project = [int]$fleetNumber
    } else {
        Write-Host "project-sync: no '$FleetBoardTitle' project yet (scripts/fleet/board-setup.ps1): using the app board."
        $target = 'app'
    }
}
if ($target -eq 'fleet') {
    foreach ($skip in @('Phase', 'Priority', 'Group')) {
        if ((Get-Variable $skip -ValueOnly)) { Write-Host "project-sync: $skip exists only on the app board: skipped on the fleet board." }
    }
    $Phase = $null; $Priority = $null; $Group = $null
}

# What the item has on that board now (#1019, rule 128): read once, so only the fields that differ are
# written and an unchanged item costs no write.
$owner2, $name2 = $Repo.Split('/', 2)
$valuesFragment = 'project { number } fieldValues(first: 30) { nodes { ... on ProjectV2ItemFieldSingleSelectValue { name field { ... on ProjectV2SingleSelectField { name } } } ... on ProjectV2ItemFieldTextValue { text field { ... on ProjectV2Field { name } } } } }'
$currentQuery = "query(`$o: String!, `$n: String!, `$i: Int!) { repository(owner: `$o, name: `$n) { issueOrPullRequest(number: `$i) { ... on Issue { projectItems(first: 20) { nodes { $valuesFragment } } } ... on PullRequest { projectItems(first: 20) { nodes { $valuesFragment } } } } } }"
$currentRaw = Invoke-GhCall $gh @('api', 'graphql', '-f', "query=$currentQuery", '-f', "o=$owner2", '-f', "n=$name2", '-F', "i=$Item")
if ($null -eq $currentRaw) { Stop-Sync "could not read #$Item's board fields." }
$nodes = @((($currentRaw | ConvertFrom-Json).data.repository.issueOrPullRequest.projectItems.nodes) | Where-Object { $_ -and [int]$_.project.number -eq $Project })
$onBoard = $nodes.Count -gt 0
$current = @{}
foreach ($v in @($nodes | ForEach-Object { $_.fieldValues.nodes })) {
    if (-not $v -or -not $v.field.name) { continue }
    $current[$v.field.name] = if ($null -ne $v.text) { "$($v.text)" } else { "$($v.name)" }
}

if (-not $onBoard) {
    $added = Invoke-GhCall $gh @('project', 'item-add', "$Project", '--owner', $Owner, '--url', $url, '--format', 'json', '--jq', '.id') -Write
    if ($null -eq $added) { Stop-Sync "could not add $url to project $Project. Does gh have the 'project' scope? (gh auth status)" }
}

# One field per call: gh edits a single field of an issue's item at a time. Only those that differ.
$fields = [ordered]@{ Status = $Status; Seat = $Seat; Phase = $Phase; Priority = $Priority }
$set = @()
$same = @()
foreach ($name in $fields.Keys) {
    $value = $fields[$name]
    if (-not $value) { continue }
    if ($current[$name] -eq $value) { $same += $name; continue }
    $ok = Invoke-GhCall $gh @('project', 'item-edit', "$Project", '--owner', $Owner, '--url', $url, '--field', $name, '--value', $value) -Write
    if ($null -eq $ok) {
        $hint = if ($name -eq 'Seat') { " If it's a new seat, the board's Seat field may not have the option yet: add it in the project's settings (#584)." } else { '' }
        Stop-Sync "could not set $name to '$value' on #$Item.$hint"
    }
    $set += "$name=$value"
}
if ($Group -eq '-') {
    if ($current['Group']) {
        if ($null -eq (Invoke-GhCall $gh @('project', 'item-edit', "$Project", '--owner', $Owner, '--url', $url, '--field', 'Group', '--clear') -Write)) { Stop-Sync "could not clear Group on #$Item." }
        $set += 'Group cleared'
    } else { $same += 'Group' }
} elseif ($Group) {
    if ($current['Group'] -eq $Group) { $same += 'Group' }
    else {
        if ($null -eq (Invoke-GhCall $gh @('project', 'item-edit', "$Project", '--owner', $Owner, '--url', $url, '--field', 'Group', '--text', $Group) -Write)) { Stop-Sync "could not set Group on #$Item." }
        $set += "Group=$Group"
    }
}

$parts = @()
if (-not $onBoard) { $parts += 'added' }
if ($set) { $parts += $set }
if ($same) { $parts += "already right: $($same -join ', ')" }
Write-Host "project-sync: #$Item on the $target board (project $Project)$(if ($parts) { ': ' + ($parts -join '; ') } else { ': nothing to write' })"
