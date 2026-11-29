<#
.SYNOPSIS
Keeps the project board's Status and Seat current from GitHub's own state (#753). No manual step.

.DESCRIPTION
Run by .github/workflows/board-sync.yml on PR and issue events and every 30 minutes. Each run
reconciles the whole board, so a missed event or a field changed by hand is put right on the next run.
It's idempotent: a field is written only when it differs.

For an open pull request:
- Status: draft -> In progress; open with `needs-qa` and neither `qa-verified` nor `qa-light` -> QA;
  otherwise -> In review. (Closed and merged PRs are moved to Done by the board's own workflows.)
- Seat: the body's `Owner: mailbot.<seat>` line, counted only when the PR's author is the fleet
  account and nobody else edited the body (rule 96: the body is then the fleet's own field). A
  person's PR -> human; Renovate's -> left empty. A seat that isn't one of the field's options is
  ignored and logged.

For an open issue:
- with an open fleet PR that closes it ("Closes/Fixes #N" in that PR's body): the PR's Status and Seat;
- otherwise, labelled `agent-ready` -> Ready, and with no Status yet -> Backlog. A Status set by hand
  (In progress, In review, QA) is left alone, so a lead's correction isn't undone.

Every decision is printed. Exit code: 0, or 1 when the board has no option for a value. When the
project can't be read or a write is refused (the token lacks Projects write, #753), it warns once and
exits 0, so a missing permission doesn't fail every run.

The `gh` it runs can be swapped through $env:BOARD_SYNC_GH, which is how board-sync.test.ps1 checks it.
It needs a token with Projects (read and write) on the organisation and read access to the repository:
the workflow mints the roadmap app's.

.EXAMPLE
scripts/fleet/board-sync.ps1 -DryRun
#>
[CmdletBinding(PositionalBinding = $false)]
param(
    [string] $Repo = 'mailcrane/mailcrane',
    [string] $Owner = 'mailcrane',
    [int] $Project = 1,
    # The fleet's account: the only author whose Owner: line counts.
    [string] $FleetAccount = $env:FLEET_ACCOUNT,
    # Say what would change without writing.
    [switch] $DryRun
)

$gh = if ($env:BOARD_SYNC_GH) { $env:BOARD_SYNC_GH } else { 'gh' }

function Invoke-Gh([string[]] $Arguments) {
    # Windows PowerShell turns a native program's stderr into errors; read only stdout and the exit code.
    $ErrorActionPreference = 'Continue'
    $out = & $gh @Arguments 2>$null
    if ($LASTEXITCODE -ne 0) { return $null }
    return ($out -join "`n")
}

# A GraphQL call with the query in a file (a multi-line argument doesn't survive Windows PowerShell).
function Invoke-GraphQL([string] $Query, [string[]] $Variables) {
    $file = [IO.Path]::GetTempFileName()
    [IO.File]::WriteAllText($file, $Query)
    try {
        return Invoke-Gh (@('api', 'graphql', '-F', "query=@$file") + $Variables)
    } finally {
        Remove-Item -Force -LiteralPath $file -ErrorAction SilentlyContinue
    }
}

# The issue numbers a PR body closes with a keyword (Closes/Fixes/Resolves #N).
function Get-ClosedRefs([string] $Body) {
    @([regex]::Matches($Body, '(?i)\b(?:close[sd]?|fix(?:e[sd])?|resolve[sd]?)\s*:?\s+#(\d+)') | ForEach-Object { [int]$_.Groups[1].Value }) |
        Select-Object -Unique
}

# The seat a PR's body names, if it may be trusted: "Owner: mailbot.<seat>" on its own line.
function Get-PrSeat($Pr, [string] $Fleet, [string[]] $Options) {
    $author = "$($Pr.author.login)"
    if ($author -match '^(app/)?renovate(\[bot\])?$') { return @{ Seat = $null; Note = 'Renovate: no seat' } }
    if (-not $Fleet -or $author -ne $Fleet) { return @{ Seat = 'human'; Note = "opened by $author" } }
    if ($Pr.editor -and "$($Pr.editor.login)" -ne $Fleet) {
        return @{ Seat = $null; Note = "body last edited by $($Pr.editor.login), not the fleet account: Owner line ignored" }
    }
    $m = [regex]::Match("$($Pr.body)", '(?im)^\s*Owner:\s*mailbot\.([a-z0-9]+)\s*$')
    if (-not $m.Success) { return @{ Seat = $null; Note = 'no Owner: line' } }
    $seat = $m.Groups[1].Value
    if ($Options -notcontains $seat) { return @{ Seat = $null; Note = "Owner: mailbot.$seat isn't a Seat option: ignored" } }
    return @{ Seat = $seat; Note = "Owner: mailbot.$seat" }
}

# The Status an open PR should have.
function Get-PrStatus($Pr) {
    if ($Pr.isDraft) { return 'In progress' }
    $labels = @($Pr.labels.nodes | ForEach-Object { $_.name })
    if ($labels -contains 'needs-qa' -and -not ($labels -contains 'qa-verified' -or $labels -contains 'qa-light')) { return 'QA' }
    return 'In review'
}

# What every item should look like: a list of @{ Number; NodeId; Status; Seat; Why }. Pure.
# $Current maps an item number to its present @{ Status; Seat } on the board.
function Get-Desired($Data, [string] $Fleet, [string[]] $SeatOptions, [hashtable] $Current) {
    $repo = $Data.data.repository
    $want = [ordered]@{}
    $fromPr = @{}
    foreach ($pr in $repo.pullRequests.nodes) {
        $labels = @($pr.labels.nodes | ForEach-Object { $_.name })
        if ($labels -notcontains 'fleet') { continue }
        $status = Get-PrStatus $pr
        $seat = Get-PrSeat $pr $Fleet $SeatOptions
        # String keys: an ordered dictionary takes an integer index as a position.
        $want["$($pr.number)"] = @{ Number = [int]$pr.number; NodeId = $pr.id; Status = $status; Seat = $seat.Seat
            Why = "PR: $status; seat: $($seat.Note)" }
        foreach ($n in (Get-ClosedRefs "$($pr.body)")) {
            if (-not $fromPr.ContainsKey($n)) { $fromPr[$n] = @{ Status = $status; Seat = $seat.Seat; Pr = [int]$pr.number } }
        }
    }
    foreach ($issue in $repo.issues.nodes) {
        $n = [int]$issue.number
        if ($want.Contains("$n")) { continue }
        if ($fromPr.ContainsKey($n)) {
            $p = $fromPr[$n]
            $want["$n"] = @{ Number = $n; NodeId = $issue.id; Status = $p.Status; Seat = $p.Seat; Why = "issue: follows #$($p.Pr)" }
            continue
        }
        $labels = @($issue.labels.nodes | ForEach-Object { $_.name })
        $now = if ($Current.ContainsKey($n)) { $Current[$n].Status } else { $null }
        if ($now -in 'In progress', 'In review', 'QA') { continue }   # set by hand: left alone
        if ($labels -contains 'agent-ready') {
            $want["$n"] = @{ Number = $n; NodeId = $issue.id; Status = 'Ready'; Seat = $null; Why = 'issue: agent-ready' }
        } elseif (-not $now -and $Current.ContainsKey($n)) {
            $want["$n"] = @{ Number = $n; NodeId = $issue.id; Status = 'Backlog'; Seat = $null; Why = 'issue: no Status yet' }
        }
    }
    return , @($want.Values)
}

$query = @'
query($o: String!, $n: String!, $p: Int!) {
  repository(owner: $o, name: $n) {
    pullRequests(states: OPEN, first: 100) {
      nodes { id number isDraft body author { login } editor { login } labels(first: 30) { nodes { name } } }
    }
    issues(states: OPEN, first: 100, orderBy: {field: UPDATED_AT, direction: DESC}) {
      nodes { id number labels(first: 30) { nodes { name } } }
    }
  }
  organization(login: $o) {
    projectV2(number: $p) {
      id
      fields(first: 30) { nodes { ... on ProjectV2SingleSelectField { id name options { id name } } } }
      items(first: 100) {
        nodes {
          id
          content { ... on Issue { number } ... on PullRequest { number } }
          fieldValues(first: 20) {
            nodes { ... on ProjectV2ItemFieldSingleSelectValue { name field { ... on ProjectV2SingleSelectField { name } } } }
          }
        }
      }
    }
  }
}
'@

if ($env:BOARD_SYNC_LIB) { return }

$owner, $name = $Repo.Split('/', 2)
$raw = Invoke-GraphQL $query @('-f', "o=$owner", '-f', "n=$name", '-F', "p=$Project")
# Without Projects permission the read fails: one warning, and the run passes (#753).
if (-not $raw) { Write-Output "::warning::board-sync: can't read $Repo or project $Owner/$Project (Projects permission missing? see #753): nothing synced."; exit 0 }
$data = $raw | ConvertFrom-Json
$board = $data.data.organization.projectV2
if (-not $board) { Write-Output "::warning::board-sync: project $Owner/$Project isn't readable with this token (Projects permission missing? see #753): nothing synced."; exit 0 }

$statusField = $board.fields.nodes | Where-Object { $_.name -eq 'Status' }
$seatField = $board.fields.nodes | Where-Object { $_.name -eq 'Seat' }
$seatOptions = @($seatField.options | ForEach-Object { $_.name })

$current = @{}
$itemId = @{}
foreach ($it in $board.items.nodes) {
    if (-not $it.content.number) { continue }
    $f = @{ Status = $null; Seat = $null }
    foreach ($v in $it.fieldValues.nodes) {
        if ($v.field.name -eq 'Status') { $f.Status = "$($v.name)" }
        if ($v.field.name -eq 'Seat') { $f.Seat = "$($v.name)" }
    }
    $current[[int]$it.content.number] = $f
    $itemId[[int]$it.content.number] = $it.id
}

$addItem = 'mutation($p: ID!, $c: ID!) { addProjectV2ItemById(input: {projectId: $p, contentId: $c}) { item { id } } }'
$setField = 'mutation($p: ID!, $i: ID!, $f: ID!, $o: String!) { updateProjectV2ItemFieldValue(input: {projectId: $p, itemId: $i, fieldId: $f, value: {singleSelectOptionId: $o}}) { projectV2Item { id } } }'
$errors = 0
foreach ($w in (Get-Desired $data $FleetAccount $seatOptions $current)) {
    $n = $w.Number
    $have = if ($current.ContainsKey($n)) { $current[$n] } else { @{ Status = $null; Seat = $null } }
    $changes = @()
    if ($w.Status -and $w.Status -ne $have.Status) { $changes += , @('Status', $statusField, $w.Status) }
    if ($w.Seat -and $w.Seat -ne $have.Seat) { $changes += , @('Seat', $seatField, $w.Seat) }
    if ($changes.Count -eq 0) { continue }
    $what = ($changes | ForEach-Object { "$($_[0]) $($_[2])" }) -join ', '
    Write-Output "board-sync: #$n -> $what ($($w.Why))"
    if ($DryRun) { continue }
    if (-not $itemId.ContainsKey($n)) {
        $added = Invoke-GraphQL $addItem @('-f', "p=$($board.id)", '-f', "c=$($w.NodeId)")
        if (-not $added) { Write-Output "::warning::board-sync: #$n couldn't be added to the board (Projects write permission missing? see #753): stopping."; exit 0 }
        $itemId[$n] = ($added | ConvertFrom-Json).data.addProjectV2ItemById.item.id
    }
    foreach ($c in $changes) {
        $option = $c[1].options | Where-Object { $_.name -eq $c[2] } | Select-Object -First 1
        if (-not $option) { Write-Output "board-sync: #$n $($c[0]) has no option '$($c[2])'."; $errors++; continue }
        $ok = Invoke-GraphQL $setField @('-f', "p=$($board.id)", '-f', "i=$($itemId[$n])", '-f', "f=$($c[1].id)", '-f', "o=$($option.id)")
        if (-not $ok) { Write-Output "::warning::board-sync: #$n couldn't set $($c[0]) (Projects write permission missing? see #753): stopping."; exit 0 }
    }
}
if ($errors -gt 0) { exit 1 }
exit 0
