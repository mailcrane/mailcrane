<#
.SYNOPSIS
Tests board-sync.ps1 (#753) against a fake `gh` serving a recorded board and repository, and recording
every mutation.

.DESCRIPTION
Status: a draft -> In progress; ready -> In review; needs-qa -> QA; needs-qa with qa-verified -> In
review; an issue labelled agent-ready -> Ready; an issue a fleet PR closes follows that PR; a Status set
by hand on an issue is left alone; a wrong Status on a PR is repaired. Seat: a fleet PR's Owner: line ->
that seat; the same line on an outsider's PR -> human; an unknown seat -> ignored and logged; a body
edited by someone else -> ignored. A PR not on the board yet is added. Nothing is written when nothing
differs, or in a dry run.

.EXAMPLE
scripts/fleet/board-sync.test.ps1
Prints "ok" and exits 0, or the failed checks and exits 1.
#>
$script = Join-Path $PSScriptRoot 'board-sync.ps1'
$dir = Join-Path ([IO.Path]::GetTempPath()) "board-sync-test-$PID"
New-Item -ItemType Directory -Force $dir | Out-Null
$failed = 0
function Check([bool] $Ok, [string] $What) {
    if (-not $Ok) { Write-Host "FAIL: $What" -ForegroundColor Red; $script:failed++ }
}

$fake = Join-Path $dir 'gh.ps1'
Set-Content -LiteralPath $fake -Encoding utf8 -Value @'
$d = $env:FAKE_DIR
$q = ''
foreach ($a in $args) { if ($a -match '^query=@(.+)$') { $q = Get-Content -Raw $Matches[1] } }
$vars = ($args | Where-Object { $_ -match '^[a-z]=' }) -join ' '
if ($env:FAKE_FAIL_WRITES -and $q -match 'mutation') { exit 1 }
if ($q -match 'addProjectV2ItemById') {
    Add-Content (Join-Path $d 'writes.txt') "add $vars"
    $c = ($args | Where-Object { $_ -match '^c=' } | Select-Object -First 1).Substring(2)
    '{"data":{"addProjectV2ItemById":{"item":{"id":"NEW-' + $c + '"}}}}'; exit 0
}
if ($q -match 'updateProjectV2ItemFieldValue') { Add-Content (Join-Path $d 'writes.txt') "set $vars"; '{}'; exit 0 }
if ($q) { Get-Content -Raw (Join-Path $d 'data.json'); exit 0 }
exit 1
'@

function Labels([string[]] $L) { @{ nodes = @($L | ForEach-Object { @{ name = $_ } }) } }
function Pr([int] $N, [bool] $Draft = $false, [string[]] $L = @('fleet'), [string] $Body = '', [string] $Author = 'fleet-account', [string] $Editor = $null) {
    @{ id = "PR$N"; number = $N; isDraft = $Draft; body = $Body; author = @{ login = $Author }
        editor = $(if ($Editor) { @{ login = $Editor } } else { $null }); labels = (Labels $L) }
}
function Issue([int] $N, [string[]] $L = @()) { @{ id = "I$N"; number = $N; labels = (Labels $L) } }
function Item([int] $N, [string] $Status, [string] $Seat) {
    $v = @()
    if ($Status) { $v += @{ name = $Status; field = @{ name = 'Status' } } }
    if ($Seat) { $v += @{ name = $Seat; field = @{ name = 'Seat' } } }
    @{ id = "ITEM$N"; content = @{ number = $N }; fieldValues = @{ nodes = $v } }
}
$statusOpts = 'Backlog', 'Ready', 'In progress', 'In review', 'QA', 'Done' | ForEach-Object { @{ id = "S-$_"; name = $_ } }
$seatOpts = 'dev1', 'dev2', 'dev3', 'review', 'qa', 'lead', 'windows', 'human' | ForEach-Object { @{ id = "T-$_"; name = $_ } }
$data = @{
    data = @{
        repository = @{
            pullRequests = @{ nodes = @(
                    (Pr 1 -Draft $true -Body "Closes #101`n`nOwner: mailbot.dev2"),          # draft, dev2; closes #101
                    (Pr 2 -Body 'Owner: mailbot.dev3'),                                       # ready, already right on the board
                    (Pr 3 -L @('fleet', 'needs-qa') -Body 'Owner: mailbot.dev1'),             # waiting for QA
                    (Pr 4 -L @('fleet', 'needs-qa', 'qa-verified') -Body 'Owner: mailbot.dev1'),  # QA done
                    (Pr 5 -L @() -Body 'Owner: mailbot.dev2' -Author 'an-outsider'),               # outsider's PR (no fleet label)
                    (Pr 6 -L @('fleet') -Body 'Owner: mailbot.dev2' -Author 'a-person'),      # a person's fleet-labelled PR
                    (Pr 7 -Body 'Owner: mailbot.nobody'),                                     # unknown seat
                    (Pr 8 -Body 'Owner: mailbot.dev3' -Editor 'an-outsider'),                 # body edited by someone else
                    (Pr 9 -Body 'Owner: mailbot.dev1')) }                                     # wrong Status on the board: repaired
            issues = @{ nodes = @(
                    (Issue 101),                         # follows #1
                    (Issue 102 @('agent-ready')),        # Ready
                    (Issue 103 @('agent-ready')),        # set by hand to In progress: left alone
                    (Issue 104)) }                       # on the board with no Status: Backlog
        }
        organization = @{ projectV2 = @{
                id = 'PROJ'
                fields = @{ nodes = @(@{ id = 'F-Status'; name = 'Status'; options = $statusOpts }, @{ id = 'F-Seat'; name = 'Seat'; options = $seatOpts }) }
                items = @{ nodes = @(
                        (Item 2 'In review' 'dev3'),
                        (Item 3 'In review' ''),
                        (Item 9 'Done' 'dev1'),
                        (Item 103 'In progress' 'dev1'),
                        (Item 104 '' '')) }
            } }
    }
}
$data | ConvertTo-Json -Depth 20 | Set-Content -Encoding utf8 (Join-Path $dir 'data.json')

$env:BOARD_SYNC_GH = $fake
$env:FAKE_DIR = $dir
try {
    $writes = Join-Path $dir 'writes.txt'
    Remove-Item -LiteralPath $writes -ErrorAction SilentlyContinue
    $out = (& powershell -NoProfile -ExecutionPolicy Bypass -File $script -FleetAccount fleet-account) -join "`n"
    $code = $LASTEXITCODE
    $w = if (Test-Path $writes) { @(Get-Content $writes) } else { @() }
    function Wrote([string] $Item, [string] $Field, [string] $Option) { @($w | Where-Object { $_ -match "^set p=PROJ i=$Item f=$Field o=$([regex]::Escape($Option))$" }).Count -eq 1 }
    Check ($code -eq 0) "exit 0 (got $code):`n$out"
    Check (@($w | Where-Object { $_ -eq 'add p=PROJ c=PR1' }).Count -eq 1) 'a PR not on the board is added'
    Check ((Wrote 'NEW-PR1' 'F-Status' 'S-In progress') -and (Wrote 'NEW-PR1' 'F-Seat' 'T-dev2')) 'a draft fleet PR -> In progress, Seat from its Owner: line'
    Check (-not ($w -match 'i=ITEM2 ')) 'an item already right is not written'
    Check ((Wrote 'ITEM3' 'F-Status' 'S-QA') -and (Wrote 'ITEM3' 'F-Seat' 'T-dev1')) 'needs-qa without a QA label -> QA'
    Check ($out -match '#4 -> Status In review') 'needs-qa with qa-verified -> In review'
    Check (-not ($out -match '#5 ')) "a PR without the fleet label isn't touched"
    Check ($out -match '#6 -> Status In review, Seat human') "a person's PR -> Seat human, whatever its Owner: line"
    Check ($out -match "#7 -> Status In review \(PR: In review; seat: Owner: mailbot.nobody isn't a Seat option: ignored\)") 'an unknown seat is ignored and logged'
    Check ($out -match '#8 -> Status In review \(PR: In review; seat: body last edited by an-outsider') 'a body edited by someone else: Owner line ignored'
    Check ((Wrote 'ITEM9' 'F-Status' 'S-In review') -and -not ($w -match 'i=ITEM9 f=F-Seat')) 'a wrong Status set by hand on a PR is repaired'
    Check ($out -match '#101 -> Status In progress, Seat dev2 \(issue: follows #1\)') 'an issue follows the fleet PR that closes it'
    Check ($out -match '#102 -> Status Ready \(issue: agent-ready\)') 'an agent-ready issue -> Ready'
    Check (-not ($out -match '#103 ')) 'a Status set by hand on an issue is left alone'
    Check ($out -match '#104 -> Status Backlog') 'an issue with no Status -> Backlog'

    # Without Projects write (#753), the first refused write warns once and the run passes.
    $env:FAKE_FAIL_WRITES = '1'
    $out = (& powershell -NoProfile -ExecutionPolicy Bypass -File $script -FleetAccount fleet-account) -join "`n"
    $code = $LASTEXITCODE
    Remove-Item Env:\FAKE_FAIL_WRITES
    Check ($code -eq 0 -and @($out -split "`n" | Where-Object { $_ -match '^::warning::' }).Count -eq 1 -and $out -match 'see #753') "a refused write warns once and exits 0 (exit $code)"

    Remove-Item -LiteralPath $writes -ErrorAction SilentlyContinue
    $out = (& powershell -NoProfile -ExecutionPolicy Bypass -File $script -FleetAccount fleet-account -DryRun) -join "`n"
    Check (-not (Test-Path $writes) -and $out -match '#3 -> Status QA') "a dry run says what it would do and writes nothing:`n$out"
} finally {
    Remove-Item Env:\BOARD_SYNC_GH, Env:\FAKE_DIR -ErrorAction SilentlyContinue
    Remove-Item -Recurse -Force -LiteralPath $dir -ErrorAction SilentlyContinue
}
if ($failed -gt 0) { exit 1 }
Write-Host 'ok'
exit 0
