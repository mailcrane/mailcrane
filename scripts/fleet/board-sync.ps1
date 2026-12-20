<#
.SYNOPSIS
Keeps both project boards current from GitHub's own state (#753, #1015): each item on the right board,
with its Status and Seat, and Done once it's closed or merged. No manual step.

.DESCRIPTION
Run by .github/workflows/board-sync.yml every 15 minutes and on PR and issue state changes (a merge or
close, reopen, ready or draft: #1203). Each run reconciles the whole board, so a missed event or a field changed by hand is put right on the next run.
It's idempotent: a field is written only when it differs.

For an open pull request:
- Status: draft -> In progress; open with `needs-qa` whose head commit has no `mailbot-qa/passed`
  status in state SUCCESS -> QA (#2231; the qa-verified and qa-light labels no longer count);
  otherwise -> In review.
- Seat: the body's `Owner: mailbot.<seat>` line, counted only when the PR's author is the fleet
  account and nobody else edited the body (rule 96: the body is then the fleet's own field). A
  person's PR -> human; Renovate's -> left empty. A seat that isn't one of the field's options is
  ignored and logged.

For an open issue:
- with an open fleet PR that closes it ("Closes/Fixes #N" in that PR's body): the PR's Status and Seat;
- otherwise, labelled `agent-ready` -> Ready, and with no Status yet -> Backlog. A Status set by hand
  (In progress, In review, QA) is left alone, so a lead's correction isn't undone, until it has stood
  for -StuckHours (48) with no open PR: then it goes back to Ready (agent-ready) or Backlog (#1064, gap C).
  The 48 h run from the Status value's own updatedAt. Those writes are planned and printed on every run
  but made only with -Unstick; the cron and dispatch runs of board-sync.yml pass it, an event run doesn't (#1064).

Two boards (#1015): the app board (project -Project, "Mailcrane") and the fleet board ("Mailcrane
fleet", found by title; board-setup.ps1 creates it). board-route.ps1's Get-ItemBoard says which board an
item belongs on; it's added there and removed from the other. Closed issues and merged or closed PRs
get Done on their board (the project's built-in "closed -> Done" workflow isn't relied on: 137 closed
items had stayed in Ready or In review by 29 Nov). An open item marked Done goes back to Ready or
Backlog. Both boards are read in full, every page. Without a fleet board, everything stays on the app
board. Writes follow rule 128: at least 1.1 s apart, at most -MaxWrites (60; an event run passes 5) a run, and the first refused
write stops the run (a secondary-limit refusal included), so a big move spreads over several runs.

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
    [switch] $DryRun,
    # Rule 128 (#1019): writes at least 1 s apart (1.1 s keeps under 60 a minute), and at most
    # -MaxWrites a run: the workflow's cron runs every 15 minutes (#1031), so 60 keeps those under 240 an hour,
    # and its event runs (a merge, a close, ready or draft: #1203) pass 5, inside the 300 an hour. A big move (the first run after #1015)
    # spreads over runs by itself: each run carries on from the boards' state.
    [int] $WritePauseMs = 1100,
    [int] $MaxWrites = 60,
    # With -DryRun and no fleet board yet: plan as if an empty one existed, to see the first move
    # before board-setup.ps1 creates it.
    [switch] $PlanFleet,
    # Gap C of #1064: write the un-sticking of a hand-set In progress, In review or QA with no open PR after
    # -StuckHours. Without it the run only says what it would do (the cron and dispatch runs pass it, an event run doesn't).
    [switch] $Unstick,
    [int] $StuckHours = 48,
    # Gap B of #1064: archive Done items closed over -ArchiveDays ago. Without -Archive the run only says what it
    # would archive (board-archive.ps1): the cron and dispatch runs pass it, an event run doesn't.
    [switch] $Archive,
    [int] $ArchiveDays = 14,
    # Gap D of #1064: set Phase from the milestone on the app board (Priority, gap E, is dropped: no P labels) (board-fields.ps1).
    # Without -Fields the run only says what it would set or clear: the cron and dispatch runs pass it, an event run doesn't.
    [switch] $Fields,
    # Only this item (and the issues its PR closes), from -Item or BOARD_SYNC_ITEM, for a run by hand. The
    # workflow no longer passes it (#1203): its event runs share one queued concurrency group, where a newer
    # event replaces the queued run, so a run for one item would drop the replaced run's item.
    [int] $Item = $(if ($env:BOARD_SYNC_ITEM -match '^\d+$') { [int]$env:BOARD_SYNC_ITEM } else { 0 }),
    # This item first (and the issues its PR closes), from -First or BOARD_SYNC_FIRST: an event run's own PR
    # or issue (#1203). The whole board is still planned; these items' writes just come before the rest,
    # so a 5-write event run spends them on the merge or close that started it.
    [int] $First = $(if ($env:BOARD_SYNC_FIRST -match '^\d+$') { [int]$env:BOARD_SYNC_FIRST } else { 0 })
)
. (Join-Path $PSScriptRoot 'board-route.ps1')
. (Join-Path $PSScriptRoot 'board-archive.ps1')
. (Join-Path $PSScriptRoot 'board-fields.ps1')
. (Join-Path $PSScriptRoot 'issue-refs.ps1')   # Remove-BodyBom (#2372)
. (Join-Path $PSScriptRoot 'gh-call.ps1')   # Enter-GhUtf8 (#2603)

$gh = if ($env:BOARD_SYNC_GH) { $env:BOARD_SYNC_GH } else { 'gh' }

function Invoke-Gh([string[]] $Arguments) {
    # Windows PowerShell turns a native program's stderr into errors; keep it in a file, for the reason.
    $ErrorActionPreference = 'Continue'
    $errFile = [IO.Path]::GetTempFileName()
    $savedEnc = Enter-GhUtf8
    try {
        $out = & $gh @Arguments 2>$errFile
        $code = $LASTEXITCODE
        $script:LastGhError = [IO.File]::ReadAllText($errFile)
    } finally { Exit-GhUtf8 $savedEnc; Remove-Item -LiteralPath $errFile -Force -ErrorAction SilentlyContinue }
    if ($code -ne 0) { return $null }
    return ($out -join "`n")
}

# Why the last write was refused, for its warning: GitHub's rate limit (rule 128) or, otherwise, the
# token's Projects permission (#753).
function Get-RefusalReason {
    if ("$script:LastGhError" -match '(?i)rate limit|submitted too quickly|RATE_LIMITED|HTTP 429') {
        return "rate-limited by GitHub (rule 128): the next run carries on"
    }
    return 'Projects write permission missing? see #753'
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
    @([regex]::Matches((Remove-BodyBom $Body), '(?i)\b(?:close[sd]?|fix(?:e[sd])?|resolve[sd]?)\s*:?\s+#(\d+)') | ForEach-Object { [int]$_.Groups[1].Value }) |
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
    $m = [regex]::Match((Remove-BodyBom "$($Pr.body)"), '(?im)^\s*Owner:\s*mailbot\.([a-z0-9]+)\s*$')
    if (-not $m.Success) { return @{ Seat = $null; Note = 'no Owner: line' } }
    $seat = $m.Groups[1].Value
    if ($Options -notcontains $seat) { return @{ Seat = $null; Note = "Owner: mailbot.$seat isn't a Seat option: ignored" } }
    return @{ Seat = $seat; Note = "Owner: mailbot.$seat" }
}

# The Status an open PR should have.
function Get-PrStatus($Pr) {
    if ($Pr.isDraft) { return 'In progress' }
    $labels = @($Pr.labels.nodes | ForEach-Object { $_.name })
    if ($labels -contains 'needs-qa') {
        # QA's pass is the `mailbot-qa/passed` status on the head commit (the signal merge.ps1 trusts, #2231): any
        # SUCCESS context of exactly that name counts; a null status, FAILURE or PENDING alone, or a similar name doesn't.
        $head = @($Pr.commits.nodes) | Select-Object -First 1
        $contexts = @($head.commit.status.contexts)
        $passed = @($contexts | Where-Object { $_ -and $_.context -ceq 'mailbot-qa/passed' -and "$($_.state)" -ieq 'SUCCESS' }).Count -gt 0
        if (-not $passed) { return 'QA' }
    }
    return 'In review'
}

# What every item should look like: a list of @{ Number; NodeId; Status; Seat; Why }. Pure.
# $Current maps an item number to its present @{ Status; Seat } on the board.
function Get-Desired($Data, [string] $Fleet, [string[]] $SeatOptions, [hashtable] $Current, [datetime] $StaleBefore = [datetime]::MinValue) {
    $repo = $Data.data.repository
    $want = [ordered]@{}
    $fromPr = @{}
    # Numbers any open PR closes or names (Closes, Part of, Refs), whatever its labels: they have a PR, so aren't stuck.
    $partOf = @{}
    foreach ($pr in $repo.pullRequests.nodes) {
        foreach ($m in [regex]::Matches((Remove-BodyBom "$($pr.body)"), '(?im)\b(?:part of|refs?|related to)\s+#(\d+)')) { $partOf[[int]$m.Groups[1].Value] = $true }
        foreach ($n in (Get-ClosedRefs "$($pr.body)")) { $partOf[[int]$n] = $true }
    }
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
        $stuck = $false
        if ($now -in 'In progress', 'In review', 'QA') {
            # Set by hand: left alone, until it has stood past $StaleBefore with no open PR (#1064, gap C). No
            # timestamp (an older read) never counts as stale.
            $at = $Current[$n].StatusAt
            if ($null -eq $at -or $at -ge $StaleBefore -or $partOf.ContainsKey($n)) { continue }
            $stuck = $true   # its Seat is kept: the old owner stays visible until someone sets it
        }
        if ($labels -contains 'agent-ready') {
            $want["$n"] = @{ Number = $n; NodeId = $issue.id; Status = 'Ready'; Seat = $null; Unstick = $stuck
                Why = $(if ($stuck) { "issue: stuck in $now with no open PR, agent-ready" } else { 'issue: agent-ready' }) }
        } elseif ($stuck) {
            $want["$n"] = @{ Number = $n; NodeId = $issue.id; Status = 'Backlog'; Seat = $null; Unstick = $true; Why = "issue: stuck in $now with no open PR" }
        } elseif (-not $now -and $Current.ContainsKey($n)) {
            $want["$n"] = @{ Number = $n; NodeId = $issue.id; Status = 'Backlog'; Seat = $null; Why = 'issue: no Status yet' }
        }
    }
    return , @($want.Values)
}

# Every action that brings both boards in line (#1015), as a list of
# @{ Kind = add|delete|set; Board = app|fleet; Number; ContentId; ItemId; Field; Value; Why }. Pure, for
# the tests. $Open is the repository's open PRs and issues (the query's data); $Boards maps app and
# fleet to a list of items @{ Number; ItemId; Status; Seat; Content } (Content: the issue or PR with
# state, labels, body and, for a PR, files). Without a fleet board ($Boards.fleet is $null) everything
# is on the app board.
# - Open items: Status and Seat as Get-Desired says, on the board Get-ItemBoard picks; on the other
#   board they're removed. An open item marked Done goes back to Ready (agent-ready) or Backlog.
# - Closed issues and merged or closed PRs on a board: Done, on the board they belong on (moved there
#   if they're on the other one). Ones on no board are left off.
function Get-BoardPlan($Open, [hashtable] $Boards, [string] $Fleet, [string[]] $SeatOptions, [hashtable] $Alpha = @{}, [datetime] $StaleBefore = [datetime]::MinValue) {
    $hasFleet = $null -ne $Boards.fleet
    $where = @{}   # number -> @{ app = item; fleet = item }
    foreach ($b in @('app', 'fleet')) {
        foreach ($it in @($Boards[$b])) {
            if (-not $it) { continue }
            if (-not $where.ContainsKey($it.Number)) { $where[$it.Number] = @{} }
            $where[$it.Number][$b] = $it
        }
    }
    # The Status each item has now, on whichever board, for Get-Desired's "set by hand" rule.
    # On both boards (a move a capped or refused run left half done), the non-empty values count.
    $current = @{}
    foreach ($n in $where.Keys) {
        $both = @($where[$n].fleet, $where[$n].app) | Where-Object { $_ }
        $st = @($both | Where-Object { $_.Status } | Select-Object -First 1)
        $se = @($both | Where-Object { $_.Seat } | Select-Object -First 1)
        $current[$n] = @{ Status = $(if ($st) { $st[0].Status } else { $null }); Seat = $(if ($se) { $se[0].Seat } else { $null })
            StatusAt = $(if ($st -and $st[0].StatusAt) { $st[0].StatusAt } else { $null }) }
    }
    $desired = @{}
    foreach ($w in (Get-Desired $Open $Fleet $SeatOptions $current $StaleBefore)) { $desired[[int]$w.Number] = $w }

    $content = @{}
    $repo = $Open.data.repository
    foreach ($pr in @($repo.pullRequests.nodes)) { $content[[int]$pr.number] = $pr }
    foreach ($is in @($repo.issues.nodes)) { $content[[int]$is.number] = $is }
    foreach ($n in $where.Keys) {
        if ($content.ContainsKey($n)) { continue }
        $it = if ($where[$n].app) { $where[$n].app } else { $where[$n].fleet }
        $content[$n] = $it.Content
    }

    $plan = [System.Collections.Generic.List[object]]::new()
    $numbers = @(@($desired.Keys) + @($where.Keys) | Sort-Object -Unique)
    foreach ($n in $numbers) {
        $c = $content[$n]
        if (-not $c) { continue }
        $labels = @($c.labels.nodes | ForEach-Object { $_.name })
        $files = if ($null -ne $c.files) { @($c.files.nodes | ForEach-Object { $_.path }) } else { $null }
        # GitHub lists at most 100 files here: a PR showing 100 may have more, so it goes by its labels,
        # as project-sync decides too.
        if ($null -ne $files -and $files.Count -ge 100) { $files = $null }
        # On the alpha path: listed (or a release item), or a PR closing one that is.
        $alphaPath = $Alpha.ContainsKey($n) -or ($null -ne $c.files -and @(Get-ClosedRefs "$($c.body)" | Where-Object { $Alpha.ContainsKey([int]$_) }).Count -gt 0)
        $target = if ($hasFleet) { Get-ItemBoard $labels $files (Remove-BodyBom "$($c.body)") $alphaPath "$($c.milestone.title)" } else { 'app' }
        $other = if ($target -eq 'app') { 'fleet' } else { 'app' }
        $on = if ($where.ContainsKey($n)) { $where[$n] } else { @{} }
        $state = "$($c.state)"
        $closed = $state -and $state -ne 'OPEN'
        if ($closed -and -not $on.app -and -not $on.fleet) { continue }

        $have = $on[$target]
        $from = $on[$other]
        $why = if ($desired.ContainsKey($n)) { $desired[$n].Why } elseif ($closed) { "$("$state".ToLowerInvariant())" } else { 'kept' }
        if (-not $have) {
            $plan.Add(@{ Kind = 'add'; Board = $target; Number = $n; ContentId = $c.id; Why = $(if ($from) { "moved from the $other board" } else { 'not on its board yet' }) })
        }
        # An open item that was archived (closed, then reopened) comes back first: an archived item is hidden from the board.
        if ($have -and $have.IsArchived -and -not $closed) {
            $plan.Add(@{ Kind = 'unarchive'; Board = $target; Number = $n; ItemId = $have.ItemId; Why = 'open again, but archived' })
        }
        $nowStatus = if ($have -and $have.Status) { $have.Status } elseif ($from) { $from.Status } else { $null }
        $nowSeat = if ($have) { $have.Seat } else { $null }
        $carrySeat = if ((-not $have -or -not $have.Seat) -and $from) { $from.Seat } else { $null }

        $wantStatus = $null; $wantSeat = $null
        if ($closed) {
            $wantStatus = 'Done'
        } elseif ($desired.ContainsKey($n)) {
            $wantStatus = $desired[$n].Status; $wantSeat = $desired[$n].Seat
        } elseif ($nowStatus -eq 'Done') {
            $wantStatus = if ($labels -contains 'agent-ready') { 'Ready' } else { 'Backlog' }
            $why = 'open but marked Done'
        } else {
            # Moved, or kept as set by hand: the same Status on the new board.
            $wantStatus = $nowStatus
        }
        if (-not $wantSeat -and $carrySeat) { $wantSeat = $carrySeat }
        $statusNow = if ($have) { $have.Status } else { $null }
        if ($wantStatus -and $wantStatus -ne $statusNow) {
            $plan.Add(@{ Kind = 'set'; Board = $target; Number = $n; Field = 'Status'; Value = $wantStatus; Why = $why
                Gated = [bool]($desired.ContainsKey($n) -and $desired[$n].Unstick) })
        }
        if ($wantSeat -and $wantSeat -ne $nowSeat) {
            $plan.Add(@{ Kind = 'set'; Board = $target; Number = $n; Field = 'Seat'; Value = $wantSeat; Why = $why })
        }
        # The old board's item goes last, once its values are on the new one: a run that stops part-way
        # leaves the item on both boards, and the next run finishes the move without losing them.
        if ($from -and $hasFleet) {
            $plan.Add(@{ Kind = 'delete'; Board = $other; Number = $n; ItemId = $from.ItemId; Why = "belongs on the $target board" })
        }
    }
    return , $plan.ToArray()
}

$query = @'
query($o: String!, $n: String!, $p: Int!) {
  repository(owner: $o, name: $n) {
    pullRequests(states: OPEN, first: 100) {
      nodes { id number state isDraft milestone { title } body author { login } editor { login } labels(first: 30) { nodes { name } } commits(last: 1) { nodes { commit { status { contexts { context state } } } } } files(first: 100) { nodes { path } } }
    }
    issues(states: OPEN, first: 100, orderBy: {field: UPDATED_AT, direction: DESC}) {
      nodes { id number state milestone { title } body labels(first: 30) { nodes { name } } }
    }
    alphaChecklist: issue(number: 917) { body }
  }
  organization(login: $o) {
    appBoard: projectV2(number: $p) {
      id number title closed
      fields(first: 30) { nodes { ... on ProjectV2SingleSelectField { id name options { id name } } } }
    }
    fleetBoards: projectsV2(first: 20, query: "Mailcrane fleet") {
      nodes {
        id number title closed
        fields(first: 30) { nodes { ... on ProjectV2SingleSelectField { id name options { id name } } } }
      }
    }
  }
}
'@

# One page of a board's items, with each item's issue or PR (state, labels, body, files).
$itemsQuery = @'
query($p: ID!, $after: String) {
  node(id: $p) {
    ... on ProjectV2 {
      items(first: 100, after: $after) {
        pageInfo { hasNextPage endCursor }
        nodes {
          id
          isArchived
          content {
            ... on Issue { id number state closedAt milestone { title } body repository { nameWithOwner } labels(first: 30) { nodes { name } } }
            ... on PullRequest { id number state closedAt milestone { title } body repository { nameWithOwner } labels(first: 30) { nodes { name } } files(first: 100) { nodes { path } } }
          }
          fieldValues(first: 20) {
            nodes { ... on ProjectV2ItemFieldSingleSelectValue { name updatedAt field { ... on ProjectV2SingleSelectField { name } } } }
          }
        }
      }
    }
  }
}
'@

# A timestamp as UTC: ConvertFrom-Json already turns an ISO string into a DateTime (Windows PowerShell and 7), but a
# string is parsed too. $null when there is none or it doesn't parse.
function ConvertTo-UtcDate($Value) {
    if ($null -eq $Value -or "$Value" -eq '') { return $null }
    if ($Value -is [datetime]) { return $Value.ToUniversalTime() }
    $d = [datetime]::MinValue
    if ([datetime]::TryParse("$Value", [Globalization.CultureInfo]::InvariantCulture, 'AdjustToUniversal,AssumeUniversal', [ref] $d)) { return $d }
    return $null
}

# A board's items, every page (boards hold more than 100; #964), as @{ Number; ItemId; Status; Seat;
# Content }, or $null when it can't be read. At most 30 pages.
function Get-BoardItems([string] $ProjectId) {
    $out = @()
    $after = $null
    for ($i = 0; $i -lt 30; $i++) {
        $vars = @('-f', "p=$ProjectId")
        if ($after) { $vars += @('-f', "after=$after") }
        $raw = Invoke-GraphQL $itemsQuery $vars
        if (-not $raw) { return $null }
        $items = ($raw | ConvertFrom-Json).data.node.items
        foreach ($it in @($items.nodes)) {
            if (-not $it.content.number) { continue }
            # Only this repository's items: a board can hold another repository's #12 too, and items are
            # matched by number.
            if ("$($it.content.repository.nameWithOwner)" -and "$($it.content.repository.nameWithOwner)" -ne $Repo) { continue }
            $f = @{ Status = $null; Seat = $null; StatusAt = $null; Phase = $null }
            foreach ($v in @($it.fieldValues.nodes)) {
                if ($v.field.name -eq 'Status') { $f.Status = "$($v.name)"; $f.StatusAt = ConvertTo-UtcDate $v.updatedAt }
                if ($v.field.name -eq 'Seat') { $f.Seat = "$($v.name)" }
                if ($v.field.name -eq 'Phase') { $f.Phase = "$($v.name)" }
            }
            $out += @{ Number = [int]$it.content.number; ItemId = $it.id; Status = $f.Status; StatusAt = $f.StatusAt; Seat = $f.Seat; Content = $it.content; IsArchived = ($it.isArchived -eq $true); ClosedAt = (ConvertTo-UtcDate $it.content.closedAt); Fields = @{ Phase = $f.Phase } }
        }
        if (-not $items.pageInfo.hasNextPage) { break }
        $after = $items.pageInfo.endCursor
    }
    return , $out
}

if ($env:BOARD_SYNC_LIB) { return }

$owner, $name = $Repo.Split('/', 2)
$raw = Invoke-GraphQL $query @('-f', "o=$owner", '-f', "n=$name", '-F', "p=$Project")
# Without Projects permission the read fails: one warning, and the run passes (#753).
if (-not $raw) { Write-Output "::warning::board-sync: can't read $Repo or the $Owner projects (Projects permission missing? see #753): nothing synced."; exit 0 }
$data = $raw | ConvertFrom-Json
$appBoard = $data.data.organization.appBoard
$fleetBoard = @($data.data.organization.fleetBoards.nodes | Where-Object { $_ -and $_.title -eq $FleetBoardTitle -and -not $_.closed }) | Select-Object -First 1
if (-not $appBoard) { Write-Output "::warning::board-sync: project $Owner/$Project isn't readable with this token (Projects permission missing? see #753): nothing synced."; exit 0 }
if (-not $fleetBoard) { Write-Output "board-sync: no '$FleetBoardTitle' project yet (scripts/fleet/board-setup.ps1 creates it): everything stays on the app board." }

$meta = @{ app = $appBoard; fleet = $fleetBoard }
$boards = @{ app = $null; fleet = $null }
if (-not $fleetBoard -and $PlanFleet) {
    if (-not $DryRun) { Write-Output 'board-sync: -PlanFleet works only with -DryRun.'; exit 1 }
    $boards.fleet = @()
    Write-Output "board-sync: planning as if an empty '$FleetBoardTitle' board existed (-PlanFleet)."
}
foreach ($b in @('app', 'fleet')) {
    if (-not $meta[$b]) { continue }   # -PlanFleet's empty board stays empty
    $items = Get-BoardItems $meta[$b].id
    if ($null -eq $items) { Write-Output "::warning::board-sync: can't read the $b board's items: nothing synced."; exit 0 }
    $boards[$b] = $items
}
# Seat options: the app board's (the fleet board is created with the same ones).
$seatField = $appBoard.fields.nodes | Where-Object { $_.name -eq 'Seat' }
$seatOptions = @($seatField.options | ForEach-Object { $_.name })

$addItem = 'mutation($p: ID!, $c: ID!) { addProjectV2ItemById(input: {projectId: $p, contentId: $c}) { item { id } } }'
$deleteItem = 'mutation($p: ID!, $i: ID!) { deleteProjectV2Item(input: {projectId: $p, itemId: $i}) { deletedItemId } }'
$archiveItem = 'mutation($p: ID!, $i: ID!) { archiveProjectV2Item(input: {projectId: $p, itemId: $i}) { item { id } } }'
$unarchiveItem = 'mutation($p: ID!, $i: ID!) { unarchiveProjectV2Item(input: {projectId: $p, itemId: $i}) { item { id } } }'
$clearField = 'mutation($p: ID!, $i: ID!, $f: ID!) { clearProjectV2ItemFieldValue(input: {projectId: $p, itemId: $i, fieldId: $f}) { projectV2Item { id } } }'
$setField = 'mutation($p: ID!, $i: ID!, $f: ID!, $o: String!) { updateProjectV2ItemFieldValue(input: {projectId: $p, itemId: $i, fieldId: $f, value: {singleSelectOptionId: $o}}) { projectV2Item { id } } }'

$alpha = Get-AlphaNumbers "$($data.data.repository.alphaChecklist.body)"
$plan = Get-BoardPlan $data $boards $FleetAccount $seatOptions $alpha ([datetime]::UtcNow.AddHours(-$StuckHours))
# Gap B (#1064): Done items long closed, last in the plan, and only those the plan leaves alone.
$busy = @{}; foreach ($a in $plan) { $busy[[int]$a.Number] = $true }
$extra = Get-ArchivePlan $boards ([datetime]::UtcNow.AddDays(-$ArchiveDays)) $busy   # a wrapped array: piped to unwrap, so an empty one adds nothing
$plan = @($plan) + @($extra | ForEach-Object { $_ })
# Gap D (#1064): Phase on the app board, for items the plan leaves alone.
$busy = @{}; foreach ($a in $plan) { $busy[[int]$a.Number] = $true }
$extra = Get-FieldPlan @($boards.app) $busy   # a wrapped array: piped to unwrap, so an empty one adds nothing
$plan = @($plan) + @($extra | ForEach-Object { $_ })
if ($Item -gt 0) {
    # A run for one item (-Item, by hand): it, and the issues it closes if it's an open PR.
    $keep = @($Item)
    $pr = @($data.data.repository.pullRequests.nodes | Where-Object { [int]$_.number -eq $Item }) | Select-Object -First 1
    if ($pr) { $keep += @(Get-ClosedRefs "$($pr.body)") }
    $plan = @($plan | Where-Object { $keep -contains [int]$_.Number })
    Write-Output "board-sync: a run for #${Item}: only $(($keep | ForEach-Object { "#$_" }) -join ', ')."
}
if ($First -gt 0 -and $Item -eq 0) {
    # The PR's body, from the open PRs or (merged or closed) from its board item.
    $front = @($First)
    $body = @($data.data.repository.pullRequests.nodes | Where-Object { [int]$_.number -eq $First } | ForEach-Object { "$($_.body)" }) +
        @(foreach ($b in $boards.Keys) { @($boards[$b]) | Where-Object { $_.Number -eq $First -and $_.Content.body } | ForEach-Object { "$($_.Content.body)" } })
    foreach ($text in $body) { $front += @(Get-ClosedRefs $text) }
    $front = @($front | Sort-Object -Unique)
    $plan = @(@($plan | Where-Object { $front -contains [int]$_.Number }) + @($plan | Where-Object { $front -notcontains [int]$_.Number }))
    Write-Output "board-sync: $(($front | ForEach-Object { "#$_" }) -join ', ') first."
}
# Rule 128: only real writes count and wait (GitHub's secondary limit tripped on a burst at 17:20, 29 Nov).
function Wait-Write {
    if ($script:writes -gt 0 -and $WritePauseMs -gt 0) { Start-Sleep -Milliseconds $WritePauseMs }
    $script:writes++
}
$newItem = @{}   # "board/number" -> item id of an item added this run
$setFailed = @{} # numbers with a field that couldn't be set: their old board's item isn't deleted
$errors = 0
$writes = 0
# A stuck item's whole plan waits for -Unstick (its add and delete too, so a move can't drop its Status).
$gatedNumbers = @{}
foreach ($a in $plan) { if ($a.Gated) { $gatedNumbers[[int]$a.Number] = $true } }
$held = 0
$heldBy = @{}   # the opt-in flags that held something back, for the dry-run line
foreach ($a in $plan) {
    $board = $meta[$a.Board]
    $text = switch ($a.Kind) { 'add' { "add to the $($a.Board) board" } 'delete' { "remove from the $($a.Board) board" } 'archive' { "archive from the $($a.Board) board" } 'unarchive' { "unarchive on the $($a.Board) board" } 'field' { "$($a.Field) $($a.Value) on the $($a.Board) board" } 'clear' { "clear $($a.Field) (was $($a.Value)) on the $($a.Board) board" } default { "$($a.Field) $($a.Value) on the $($a.Board) board" } }
    Write-Output "board-sync: #$($a.Number) -> $text ($($a.Why))"
    if ($gatedNumbers.ContainsKey([int]$a.Number) -and -not $Unstick) {
        $held++; $heldBy['-Unstick'] = $true
        if ($a.Gated) { Write-Output "board-sync: #$($a.Number) not written: un-sticking is opt-in (-Unstick, #1064)." }
        continue
    }
    if ($a.Kind -eq 'archive' -and -not $Archive) { $held++; $heldBy['-Archive'] = $true; Write-Output "board-sync: #$($a.Number) not written: archiving is opt-in (-Archive, #1064)."; continue }
    if ($a.Kind -in 'field', 'clear' -and -not $Fields) { $held++; $heldBy['-Fields'] = $true; Write-Output "board-sync: #$($a.Number) not written: Phase is opt-in (-Fields, #1064)."; continue }
    if ($DryRun) { continue }
    if ($writes -ge $MaxWrites) {
        Write-Output "board-sync: $MaxWrites writes this run (rule 128): the rest waits for the next run."
        break
    }
    switch ($a.Kind) {
        'add' {
            Wait-Write
            $added = Invoke-GraphQL $addItem @('-f', "p=$($board.id)", '-f', "c=$($a.ContentId)")
            if (-not $added) { Write-Output "::warning::board-sync: #$($a.Number) couldn't be added to the $($a.Board) board ($(Get-RefusalReason)): stopping."; exit 0 }
            $newItem["$($a.Board)/$($a.Number)"] = ($added | ConvertFrom-Json).data.addProjectV2ItemById.item.id
        }
        'delete' {
            if ($setFailed.ContainsKey([int]$a.Number)) {
                Write-Output "board-sync: #$($a.Number) stays on the $($a.Board) board too: a field couldn't be set on its new board, so nothing is lost (add the option there; the next run finishes the move)."
                continue
            }
            Wait-Write
            $gone = Invoke-GraphQL $deleteItem @('-f', "p=$($board.id)", '-f', "i=$($a.ItemId)")
            if (-not $gone) { Write-Output "::warning::board-sync: #$($a.Number) couldn't be removed from the $($a.Board) board ($(Get-RefusalReason)): stopping."; exit 0 }
        }
        'archive' {
            Wait-Write
            $ok = Invoke-GraphQL $archiveItem @('-f', "p=$($board.id)", '-f', "i=$($a.ItemId)")
            if (-not $ok) { Write-Output "::warning::board-sync: #$($a.Number) couldn't be archived ($(Get-RefusalReason)): stopping."; exit 0 }
        }
        'unarchive' {
            Wait-Write
            $ok = Invoke-GraphQL $unarchiveItem @('-f', "p=$($board.id)", '-f', "i=$($a.ItemId)")
            if (-not $ok) { Write-Output "::warning::board-sync: #$($a.Number) couldn't be unarchived ($(Get-RefusalReason)): stopping."; exit 0 }
        }
        'field' {
            $field = $board.fields.nodes | Where-Object { $_.name -eq $a.Field }
            $option = $field.options | Where-Object { $_.name -eq $a.Value } | Select-Object -First 1
            if (-not $field -or -not $option) { Write-Output "board-sync: #$($a.Number) $($a.Field) has no option '$($a.Value)' on the $($a.Board) board: skipped."; $held++; continue }
            Wait-Write
            $ok = Invoke-GraphQL $setField @('-f', "p=$($board.id)", '-f', "i=$($a.ItemId)", '-f', "f=$($field.id)", '-f', "o=$($option.id)")
            if (-not $ok) { Write-Output "::warning::board-sync: #$($a.Number) couldn't set $($a.Field) ($(Get-RefusalReason)): stopping."; exit 0 }
        }
        'clear' {
            $field = $board.fields.nodes | Where-Object { $_.name -eq $a.Field }
            if (-not $field) { $held++; continue }
            Wait-Write
            $ok = Invoke-GraphQL $clearField @('-f', "p=$($board.id)", '-f', "i=$($a.ItemId)", '-f', "f=$($field.id)")
            if (-not $ok) { Write-Output "::warning::board-sync: #$($a.Number) couldn't clear $($a.Field) ($(Get-RefusalReason)): stopping."; exit 0 }
        }
        'set' {
            $itemId = $newItem["$($a.Board)/$($a.Number)"]
            if (-not $itemId) { $itemId = (@($boards[$a.Board]) | Where-Object { $_.Number -eq $a.Number } | Select-Object -First 1).ItemId }
            $field = $board.fields.nodes | Where-Object { $_.name -eq $a.Field }
            $option = $field.options | Where-Object { $_.name -eq $a.Value } | Select-Object -First 1
            if (-not $option) { Write-Output "board-sync: #$($a.Number) $($a.Field) has no option '$($a.Value)' on the $($a.Board) board."; $errors++; $setFailed[[int]$a.Number] = $true; continue }
            Wait-Write
            $ok = Invoke-GraphQL $setField @('-f', "p=$($board.id)", '-f', "i=$itemId", '-f', "f=$($field.id)", '-f', "o=$($option.id)")
            if (-not $ok) { Write-Output "::warning::board-sync: #$($a.Number) couldn't set $($a.Field) ($(Get-RefusalReason)): stopping."; exit 0 }
        }
    }
}
$todo = $plan.Count - $held
if ($DryRun) { Write-Output "board-sync: $todo change(s) planned (dry run: none written)$(if ($held) { "; $held held back$(if ($heldBy.Count) { " (opt-in: $(@($heldBy.Keys | Sort-Object) -join ', '))" })" })." }
else { Write-Output "board-sync: $writes written$(if ($todo -gt $writes) { ", up to $($todo - $writes) left for the next run" })." }
if ($errors -gt 0) { exit 1 }
exit 0
