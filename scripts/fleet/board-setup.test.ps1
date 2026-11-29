<#
.SYNOPSIS
Tests board-setup.ps1's plan (#1015): a missing fleet board is created, linked and given the app
board's Status and Seat options; a set-up board needs nothing; an empty board with GitHub's default
Status options gets them replaced; a board with items and other options is reported, not changed; a
board without a Seat field gets one; an unlinked board is linked.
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

if ($failed -gt 0) { Write-Host "$failed check(s) failed"; exit 1 }
Write-Host 'all checks passed'
exit 0
