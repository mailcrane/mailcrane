<#
.SYNOPSIS
Creates the fleet board, "Mailcrane fleet" (#1015), with the same Status and Seat options as the app
board, and links it to the repository. Safe to run again: it only adds what's missing.

.DESCRIPTION
The app board is org project -AppProject ("Mailcrane"); board-sync.ps1 routes pipeline work to the fleet
board, which it finds by title (board-route.ps1). This makes that board:
- the project, if there's none with that title, linked to -Repo;
- its built-in Status field with the app board's options (Backlog, Ready, In progress, In review, QA,
  Done), names, colours and descriptions, replacing GitHub's default Todo/In Progress/Done; only while
  the board is empty, because replacing options clears values already set (a board with items and other
  options is reported, not changed);
- a Seat field with the app board's Seat options, if it has none.
Views can't be made through the API: docs/board.md has the checklist for the maintainer.

Every step is printed; -DryRun prints them without writing. Exit codes: 0 done (or nothing to do), 1 an
error (the app board can't be read, or a write was refused). Uses your gh sign-in, which needs the
`project` scope. The decision is Get-SetupPlan, pure, which board-setup.test.ps1 checks;
$env:BOARD_SETUP_GH swaps gh.

.EXAMPLE
scripts/fleet/board-setup.ps1 -DryRun
#>
[CmdletBinding(PositionalBinding = $false)]
param(
    [string] $Repo = 'mailcrane/mailcrane',
    [string] $Owner = 'mailcrane',
    [int] $AppProject = 1,
    [switch] $DryRun
)
. (Join-Path $PSScriptRoot 'board-route.ps1')
$gh = if ($env:BOARD_SETUP_GH) { $env:BOARD_SETUP_GH } else { 'gh' }

function Invoke-GraphQL([string] $Query, [string[]] $Variables) {
    $ErrorActionPreference = 'Continue'
    $file = [IO.Path]::GetTempFileName()
    [IO.File]::WriteAllText($file, $Query)
    try {
        $out = & $gh @(@('api', 'graphql', '-F', "query=@$file") + $Variables) 2>$null
        if ($LASTEXITCODE -ne 0) { return $null }
        return ($out -join "`n")
    } finally { Remove-Item -Force -LiteralPath $file -ErrorAction SilentlyContinue }
}

# The steps to make, as a list of @{ Kind = create|link|status|seat|report; Why }. Pure. $Fleet is the
# existing fleet board (fields and item count) or $null; $App is the app board's fields.
function Get-SetupPlan($Fleet, $App) {
    $plan = @()
    $appStatus = @($App.fields.nodes | Where-Object { $_.name -eq 'Status' } | Select-Object -First 1)
    $appSeat = @($App.fields.nodes | Where-Object { $_.name -eq 'Seat' } | Select-Object -First 1)
    $want = @($appStatus.options | ForEach-Object { $_.name }) -join ','
    # Nothing to copy (GitHub refuses a single-select field with no options): said, never half done.
    if (-not $want) { return @(@{ Kind = 'report'; Why = "the app board's Status field has no options to copy" }) }
    if (@($appSeat.options).Count -eq 0) { return @(@{ Kind = 'report'; Why = "the app board has no Seat field with options to copy" }) }
    if (-not $Fleet) {
        return @(@{ Kind = 'create'; Why = "no '$FleetBoardTitle' project" }, @{ Kind = 'link'; Why = 'new project' },
            @{ Kind = 'status'; Why = "Status options: $want" }, @{ Kind = 'seat'; Why = 'Seat field' })
    }
    if (-not $Fleet.linked) { $plan += @{ Kind = 'link'; Why = 'not linked to the repository' } }
    $status = @($Fleet.fields.nodes | Where-Object { $_.name -eq 'Status' } | Select-Object -First 1)
    $have = @($status.options | ForEach-Object { $_.name }) -join ','
    if ($have -ne $want) {
        if ([int]$Fleet.itemCount -eq 0) { $plan += @{ Kind = 'status'; Why = "Status options '$have' -> '$want'" } }
        else { $plan += @{ Kind = 'report'; Why = "Status options are '$have', not '$want', and the board has items: set them by hand (replacing them would clear its Status values)" } }
    }
    if (-not @($Fleet.fields.nodes | Where-Object { $_.name -eq 'Seat' }).Count) { $plan += @{ Kind = 'seat'; Why = 'Seat field' } }
    return , $plan
}

$fieldsFragment = 'fields(first: 30) { nodes { ... on ProjectV2SingleSelectField { id name options { id name color description } } } }'
$readQuery = "query(`$o: String!, `$ro: String!, `$n: String!, `$p: Int!) { repository(owner: `$ro, name: `$n) { id } organization(login: `$o) { id projectV2(number: `$p) { id title $fieldsFragment } projectsV2(first: 20, query: `"$FleetBoardTitle`") { nodes { id number title closed items(first: 1) { totalCount } repositories(first: 10) { nodes { nameWithOwner } } $fieldsFragment } } } }"

if ($env:BOARD_SETUP_LIB) { return }

$ro, $n = $Repo.Split('/', 2)
$raw = Invoke-GraphQL $readQuery @('-f', "o=$Owner", '-f', "ro=$ro", '-f', "n=$n", '-F', "p=$AppProject")
if (-not $raw) { Write-Output "board-setup: can't read $Owner's projects (gh needs the project scope)."; exit 1 }
$data = ($raw | ConvertFrom-Json).data
$app = $data.organization.projectV2
if (-not $app) { Write-Output "board-setup: project $Owner/$AppProject can't be read."; exit 1 }
$fleetNode = @($data.organization.projectsV2.nodes | Where-Object { $_.title -eq $FleetBoardTitle -and -not $_.closed }) | Select-Object -First 1
$fleet = if ($fleetNode) {
    [pscustomobject]@{ id = $fleetNode.id; number = $fleetNode.number; fields = $fleetNode.fields; itemCount = $fleetNode.items.totalCount
        linked = @($fleetNode.repositories.nodes | Where-Object { $_.nameWithOwner -eq $Repo }).Count -gt 0 }
} else { $null }

$plan = Get-SetupPlan $fleet $app
if ($plan.Count -eq 0) { Write-Output "board-setup: '$FleetBoardTitle' (project $($fleet.number)) is set up; nothing to do."; exit 0 }
foreach ($s in $plan) { Write-Output "board-setup: $($s.Kind): $($s.Why)" }
if ($DryRun) { Write-Output 'board-setup: dry run, nothing written.'; exit 0 }

# The app board's options as input: name, colour, description.
function ConvertTo-OptionsJson($Field) {
    return '[' + ((@($Field.options) | ForEach-Object { '{name:' + ($_.name | ConvertTo-Json) + ',color:' + $_.color + ',description:' + ("$($_.description)" | ConvertTo-Json) + '}' }) -join ',') + ']'
}
$appStatus = $app.fields.nodes | Where-Object { $_.name -eq 'Status' } | Select-Object -First 1
$appSeat = $app.fields.nodes | Where-Object { $_.name -eq 'Seat' } | Select-Object -First 1
$projectId = if ($fleet) { $fleet.id } else { $null }
foreach ($s in $plan) {
    switch ($s.Kind) {
        'create' {
            $r = Invoke-GraphQL 'mutation($owner: ID!, $title: String!) { createProjectV2(input: {ownerId: $owner, title: $title}) { projectV2 { id number fields(first: 30) { nodes { ... on ProjectV2SingleSelectField { id name } } } } } }' @('-f', "owner=$($data.organization.id)", '-f', "title=$FleetBoardTitle")
            if (-not $r) { Write-Output "board-setup: couldn't create '$FleetBoardTitle'."; exit 1 }
            $created = ($r | ConvertFrom-Json).data.createProjectV2.projectV2
            $projectId = $created.id
            $fleet = [pscustomobject]@{ id = $created.id; number = $created.number; fields = $created.fields; itemCount = 0; linked = $false }
            Write-Output "board-setup: created '$FleetBoardTitle' as project $($created.number)."
        }
        'link' {
            $r = Invoke-GraphQL 'mutation($p: ID!, $r: ID!) { linkProjectV2ToRepository(input: {projectId: $p, repositoryId: $r}) { repository { id } } }' @('-f', "p=$projectId", '-f', "r=$($data.repository.id)")
            if (-not $r) { Write-Output "board-setup: couldn't link the project to $Repo."; exit 1 }
        }
        'status' {
            $statusId = ($fleet.fields.nodes | Where-Object { $_.name -eq 'Status' } | Select-Object -First 1).id
            $q = "mutation(`$f: ID!) { updateProjectV2Field(input: {fieldId: `$f, singleSelectOptions: $(ConvertTo-OptionsJson $appStatus)}) { projectV2Field { ... on ProjectV2SingleSelectField { id } } } }"
            if (-not (Invoke-GraphQL $q @('-f', "f=$statusId"))) { Write-Output "board-setup: couldn't set the Status options."; exit 1 }
        }
        'seat' {
            $q = "mutation(`$p: ID!) { createProjectV2Field(input: {projectId: `$p, dataType: SINGLE_SELECT, name: `"Seat`", singleSelectOptions: $(ConvertTo-OptionsJson $appSeat)}) { projectV2Field { ... on ProjectV2SingleSelectField { id } } } }"
            if (-not (Invoke-GraphQL $q @('-f', "p=$projectId"))) { Write-Output "board-setup: couldn't create the Seat field."; exit 1 }
        }
        'report' { }
    }
}
Write-Output "board-setup: done. Set its views by hand: docs/board.md."
exit 0
