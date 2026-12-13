<#
.SYNOPSIS
Tests board-setup.ps1's plan (#1015): a missing fleet board is created, linked and given the app
board's Status and Seat options; a set-up board needs nothing; an empty board with GitHub's default
Status options gets them replaced; a board with items and other options is reported, not changed; a
board without a Seat field gets one; an unlinked board is linked.

Views (#1063, gap A of #1062): the plan creates the missing ones of Board, By seat and Ready queue with the layout,
filter, column-by and sort the docs describe; an existing one (any case) is left alone; one whose field is missing is
reported, not made without it. Then the whole script against a fake gh: dry run writes nothing, a run POSTs only the
missing views, a second run POSTs none, a refused POST exits 1. Never touches a live board.
#>
$failed = 0
function Check([bool] $Ok, [string] $What) { if (-not $Ok) { Write-Host "FAIL: $What" -ForegroundColor Red; $script:failed++ } }

$env:BOARD_SETUP_LIB = '1'
. (Join-Path $PSScriptRoot 'board-setup.ps1')
Remove-Item Env:BOARD_SETUP_LIB

function Field([string] $Name, [string[]] $Options) { @{ name = $Name; options = @($Options | ForEach-Object { @{ name = $_ } }) } }
$statusNames = 'Backlog', 'Ready', 'In progress', 'In review', 'QA', 'Done'
$app = @{ fields = @{ nodes = @((Field 'Status' $statusNames), (Field 'Seat' @('dev1', 'docs'))) } }
function Fleet([string[]] $Status, [bool] $Seat = $true, [int] $Items = 0, [bool] $Linked = $true) {
    $f = @((Field 'Status' $Status))
    if ($Seat) { $f += (Field 'Seat' @('dev1', 'docs')) }
    [pscustomobject]@{ fields = @{ nodes = $f }; itemCount = $Items; linked = $Linked }
}
function Kinds($Plan) { (@($Plan) | ForEach-Object { $_.Kind }) -join ',' }

Check ((Kinds (Get-SetupPlan $null $app)) -eq 'create,link,status,seat') 'no fleet board: create, link, Status options, Seat field'
Check ((Kinds (Get-SetupPlan (Fleet $statusNames) $app)) -eq '') 'a set-up board: nothing to do'
Check ((Kinds (Get-SetupPlan (Fleet @('Todo', 'In Progress', 'Done')) $app)) -eq 'status') "an empty board with GitHub's default options: replaced"
$busy = Get-SetupPlan (Fleet @('Todo', 'In Progress', 'Done') -Items 3) $app
Check ((Kinds $busy) -eq 'report' -and $busy[0].Why -match 'set them by hand') 'a board with items and other options: reported, not changed'
Check ((Kinds (Get-SetupPlan (Fleet $statusNames -Seat $false) $app)) -eq 'seat') 'no Seat field: created'
Check ((Kinds (Get-SetupPlan (Fleet $statusNames -Linked $false) $app)) -eq 'link') 'not linked to the repository: linked'

# --- Views (#1063) ---
$ids = @{ Status = 11; Seat = 12; Milestone = 13 }
function Views($Plan) { (@($Plan) | ForEach-Object { "$($_.Kind):$($_.Name)" }) -join ',' }
$all = Get-ViewPlan @() $ids
Check ((Views $all) -eq 'create:Board,create:By seat,create:Ready queue') "no views: all three created (got $(Views $all))"
$board = ($all | Where-Object Name -eq 'Board').Body | ConvertFrom-Json
Check ($board.layout -eq 'board' -and $board.vertical_group_by[0] -eq 11 -and -not $board.filter) "Board: layout board, columns by Status (11), no filter"
$seat = ($all | Where-Object Name -eq 'By seat').Body | ConvertFrom-Json
Check ($seat.layout -eq 'board' -and $seat.vertical_group_by[0] -eq 12 -and $seat.filter -eq '-status:Done') "By seat: layout board, columns by Seat (12), filter -status:Done"
$ready = ($all | Where-Object Name -eq 'Ready queue').Body | ConvertFrom-Json
Check ($ready.layout -eq 'table' -and $ready.filter -eq 'status:Ready' -and $ready.sort_by[0][0] -eq 13 -and $ready.sort_by[0][1] -eq 'asc' -and -not $ready.vertical_group_by) "Ready queue: table, status:Ready, sorted by Milestone (13) ascending"
Check ((Views (Get-ViewPlan @('Board', 'By seat', 'Ready queue') $ids)) -eq '') 'all three there: nothing to do'
Check ((Views (Get-ViewPlan @('board', 'BY SEAT', 'View 1', 'Needs Alex') $ids)) -eq 'create:Ready queue') 'names match in any case; other views are left alone'
$noSeat = Get-ViewPlan @() @{ Status = 11; Milestone = 13 }
Check ((Views $noSeat) -eq 'create:Board,report:By seat,create:Ready queue') "no Seat field: By seat is reported, not made without its columns (got $(Views $noSeat))"
Check ((Views (Get-ViewPlan @() @{})) -eq 'report:Board,report:By seat,report:Ready queue') 'no fields read: all reported'

# The whole script against a fake gh (BOARD_SETUP_GH): the GraphQL read, the REST fields list and the REST POSTs.
$work = Join-Path ([IO.Path]::GetTempPath()) "board-setup-test-$([guid]::NewGuid().ToString('N'))"
New-Item -ItemType Directory -Force -Path $work | Out-Null
$fake = Join-Path $work 'fakegh.ps1'
Set-Content -LiteralPath $fake -Encoding utf8 -Value @'
param()
$log = Join-Path $PSScriptRoot 'calls.log'
$mode = (Get-Content -Raw -LiteralPath (Join-Path $PSScriptRoot 'mode.txt')).Trim()
$a = @($args | ForEach-Object { $_ })   # the script passes its GraphQL arguments as one array
if ($a[0] -eq 'api' -and $a[1] -eq 'graphql') {
    $views = if ($mode -in 'have', 'unlinked') { '[{"name":"Board"},{"name":"By seat"},{"name":"Ready queue"}]' } else { '[{"name":"Board"}]' }
    $f = '[{"name":"Status","options":[{"name":"Backlog"},{"name":"Ready"},{"name":"In progress"},{"name":"In review"},{"name":"QA"},{"name":"Done"}]},{"name":"Seat","options":[{"name":"dev1"}]}]'
    $proj = '{"id":"P1","title":"Mailcrane","views":{"nodes":' + $views + '},"fields":{"nodes":' + $f + '}}'
    $repos = if ($mode -eq 'unlinked') { '[]' } else { '[{"nameWithOwner":"mailcrane/mailcrane"}]' }
    $fleet = '{"id":"P2","number":2,"title":"Mailcrane fleet","closed":false,"items":{"totalCount":0},"repositories":{"nodes":' + $repos + '},"views":{"nodes":' + $views + '},"fields":{"nodes":' + $f + '}}'
    '{"data":{"repository":{"id":"R"},"organization":{"id":"O","projectV2":' + $proj + ',"projectsV2":{"nodes":[' + $fleet + ']}}}}'
    exit 0
}
if ($a -contains '--jq') {   # the REST fields list
    if ($mode -eq 'nofields') { Write-Error 'gh: Resource not accessible by integration (HTTP 403)'; exit 1 }
    "11`tStatus"; "12`tSeat"; "13`tMilestone"; exit 0
}
if ($a -contains '--input') {   # a view POST
    $body = Get-Content -Raw -LiteralPath $a[$a.IndexOf('--input') + 1]
    Add-Content -LiteralPath $log -Value ("POST " + ($a | Where-Object { $_ -like 'orgs/*' }) + " " + $body.Trim())
    if ($mode -eq 'refuse') { exit 1 }
    exit 0
}
exit 0
'@
function Invoke-Setup([string] $Mode, [string[]] $More = @()) {
    Set-Content -LiteralPath (Join-Path $work 'mode.txt') -Value $Mode
    Remove-Item -LiteralPath (Join-Path $work 'calls.log') -ErrorAction SilentlyContinue
    $env:BOARD_SETUP_GH = $fake
    try { $out = & powershell -NoProfile -ExecutionPolicy Bypass -File (Join-Path $PSScriptRoot 'board-setup.ps1') @More 2>&1 | Out-String; $code = $LASTEXITCODE }
    finally { Remove-Item Env:BOARD_SETUP_GH -ErrorAction SilentlyContinue }
    $log = Join-Path $work 'calls.log'
    @{ Out = $out; Code = $code; Posts = @(if (Test-Path -LiteralPath $log) { Get-Content -LiteralPath $log }) }
}
try {
    $r = Invoke-Setup 'one' @('-DryRun')
    Check ($r.Code -eq 0 -and $r.Posts.Count -eq 0 -and $r.Out -match 'view: create "By seat"') "dry run: says what it would create, POSTs nothing (code $($r.Code): $($r.Out))"
    $r = Invoke-Setup 'one'
    Check ($r.Code -eq 0 -and $r.Posts.Count -eq 4) "two views missing on each of two boards: 4 POSTs (got $($r.Posts.Count): $($r.Out))"
    Check (@($r.Posts | Where-Object { $_ -match 'orgs/mailcrane/projectsV2/1/views ' }).Count -eq 2 -and @($r.Posts | Where-Object { $_ -match 'orgs/mailcrane/projectsV2/2/views ' }).Count -eq 2) 'both boards, by project number'
    Check (-not ($r.Posts -match '"name":"Board"')) 'the existing Board view is not created again'
    $r = Invoke-Setup 'have'
    Check ($r.Code -eq 0 -and $r.Posts.Count -eq 0 -and $r.Out -match 'nothing to do') "a second run with all views present: no POST (got $($r.Posts.Count): $($r.Out))"
    # The review of #1063: a setup step (here the link) must not blank the views already read, or they'd be made twice.
    $r = Invoke-Setup 'unlinked'
    Check ($r.Code -eq 0 -and $r.Out -match 'link:' -and $r.Posts.Count -eq 0) "an unlinked fleet board that has its views: linked, no view POSTed (got $($r.Posts.Count): $($r.Out))"
    $r = Invoke-Setup 'nofields'
    Check ($r.Code -eq 1 -and $r.Posts.Count -eq 0 -and $r.Out -match "couldn't read the fields of the app board: .*Resource not accessible by integration \(HTTP 403\)") "a failed fields read: gh's message printed, no POST, exit 1 (code $($r.Code): $($r.Out))"
    $r = Invoke-Setup 'refuse'
    Check ($r.Code -eq 1 -and $r.Out -match "couldn't create view") "a refused POST: said, exit 1 (code $($r.Code): $($r.Out))"
} finally { Remove-Item -Recurse -Force -LiteralPath $work -ErrorAction SilentlyContinue }

if ($failed -gt 0) { Write-Host "$failed check(s) failed"; exit 1 }
Write-Host 'all checks passed'
exit 0
