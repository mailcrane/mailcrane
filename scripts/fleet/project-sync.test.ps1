<#
.SYNOPSIS
Tests project-sync.ps1's writes (#1019, rule 128) with a fake gh: an unchanged item costs no write; only
the fields that differ are written; an item not on the board is added first; Group is written only when
it differs, and cleared only when set; a write GitHub's rate limit refuses twice stops the script with
exit code 3.
#>
$script = Join-Path $PSScriptRoot 'project-sync.ps1'
$dir = Join-Path ([IO.Path]::GetTempPath()) "project-sync-test-$PID"
New-Item -ItemType Directory -Force $dir | Out-Null
$failed = 0
function Check([bool] $Ok, [string] $What) { if (-not $Ok) { Write-Host "FAIL: $What" -ForegroundColor Red; $script:failed++ } }

# The fake gh, run in-process by project-sync (so an error must go through Write-Error, which gh-call's
# 2> capture reads). It records every call, and adds and edits as writes.
$fake = Join-Path $dir 'gh.ps1'
Set-Content -LiteralPath $fake -Encoding utf8 -Value @'
$all = $args -join ' '
$d = $env:FAKE_DIR
Add-Content -LiteralPath (Join-Path $d 'calls.txt') -Value $all
if ($args[0] -eq 'api' -and $args[1] -match '^repos/.+/issues/\d+$' -and $all -match '--jq \.html_url') { 'https://github.com/o/n/issues/5'; exit 0 }
if ($args[0] -eq 'api' -and $args[1] -eq 'graphql') { Get-Content -Raw (Join-Path $d 'current.json'); exit 0 }
if ($args[0] -eq 'project' -and $args[1] -eq 'item-add') { Add-Content -LiteralPath (Join-Path $d 'writes.txt') -Value 'add'; 'ITEM-1'; exit 0 }
if ($args[0] -eq 'project' -and $args[1] -eq 'item-edit') {
    if (Test-Path (Join-Path $d 'ratelimit')) { Write-Error -Message 'HTTP 429: API rate limit exceeded (https://api.github.com/graphql)'; exit 1 }
    $i = [array]::IndexOf($args, '--field')
    $rest = $args[($i + 1)..($args.Count - 1)] -join ' '
    Add-Content -LiteralPath (Join-Path $d 'writes.txt') -Value "edit $rest"; exit 0
}
exit 1
'@

function Set-Current([object[]] $Values, [bool] $OnBoard = $true) {
    $nodes = if ($OnBoard) { @(@{ project = @{ number = 1 }; fieldValues = @{ nodes = $Values } }) } else { @(@{ project = @{ number = 9 }; fieldValues = @{ nodes = @() } }) }
    @{ data = @{ repository = @{ issueOrPullRequest = @{ projectItems = @{ nodes = $nodes } } } } } | ConvertTo-Json -Depth 20 |
        Set-Content -Encoding utf8 (Join-Path $dir 'current.json')
}
function Select-Value([string] $Field, [string] $Value) { @{ name = $Value; field = @{ name = $Field } } }
function Text-Value([string] $Field, [string] $Value) { @{ text = $Value; field = @{ name = $Field } } }
function Invoke-Sync([string[]] $Extra) {
    Remove-Item -LiteralPath (Join-Path $dir 'writes.txt'), (Join-Path $dir 'calls.txt') -ErrorAction SilentlyContinue
    $out = (& powershell.exe -NoProfile -ExecutionPolicy Bypass -File $script -Item 5 -Repo 'o/n' -Board app @Extra 2>&1 | ForEach-Object { "$_" }) -join "`n"
    $code = $LASTEXITCODE
    $writes = if (Test-Path (Join-Path $dir 'writes.txt')) { @(Get-Content (Join-Path $dir 'writes.txt')) } else { @() }
    $calls = if (Test-Path (Join-Path $dir 'calls.txt')) { @(Get-Content (Join-Path $dir 'calls.txt')) } else { @() }
    [pscustomobject]@{ Out = $out; Code = $code; Writes = $writes; Calls = $calls }
}

$env:PROJECT_SYNC_GH = $fake
$env:FAKE_DIR = $dir
$env:FLEET_GH_RATE_WAIT_SECONDS = '0'
try {
    $onBoard = @((Select-Value 'Status' 'In progress'), (Select-Value 'Seat' 'dev3'), (Text-Value 'Group' 'G6'))
    Set-Current $onBoard
    $r = Invoke-Sync @('-Status', 'In progress', '-Seat', 'dev3', '-Group', 'G6')
    Check ($r.Code -eq 0 -and $r.Writes.Count -eq 0 -and $r.Out -match 'already right: Status, Seat, Group') "an unchanged item costs no write (exit $($r.Code), writes: $($r.Writes -join ' | ')): $($r.Out)"
    $r = Invoke-Sync @('-Status', 'QA', '-Seat', 'dev3')
    Check ($r.Code -eq 0 -and ($r.Writes -join '|') -eq 'edit Status --value QA' -and $r.Out -match 'Status=QA; already right: Seat') "only the field that differs is written (writes: $($r.Writes -join ' | '))"
    Set-Current @() -OnBoard $false
    $r = Invoke-Sync @('-Status', 'Ready', '-Seat', 'docs')
    Check ($r.Code -eq 0 -and ($r.Writes -join '|') -eq 'add|edit Status --value Ready|edit Seat --value docs' -and $r.Out -match 'added') "an item not on the board is added, then its fields set (writes: $($r.Writes -join ' | '))"
    Set-Current @((Select-Value 'Status' 'Ready'))
    $r = Invoke-Sync @('-Group:-')
    Check ($r.Writes.Count -eq 0 -and $r.Out -match 'already right: Group') "clearing a Group that isn't set writes nothing (exit $($r.Code), writes: $($r.Writes -join ' | ')): $($r.Out)"
    Set-Current $onBoard
    $r = Invoke-Sync @('-Group:-')
    Check (($r.Writes -join '|') -eq 'edit Group --clear') "a set Group is cleared (writes: $($r.Writes -join ' | '))"

    # Rule 128: a write GitHub's rate limit refuses twice stops the script with exit code 3.
    Set-Content -LiteralPath (Join-Path $dir 'ratelimit') -Value 'x'
    $r = Invoke-Sync @('-Status', 'QA')
    Remove-Item -LiteralPath (Join-Path $dir 'ratelimit')
    $edits = @($r.Calls | Where-Object { $_ -match '^project item-edit' })
    Check ($r.Code -eq 3 -and $edits.Count -eq 2 -and $r.Out -match 'gh-call: rate-limited') "a rate-limited write: one retry, then exit 3 (exit $($r.Code), edit calls $($edits.Count)): $($r.Out)"
} finally {
    Remove-Item Env:PROJECT_SYNC_GH, Env:FAKE_DIR, Env:FLEET_GH_RATE_WAIT_SECONDS -ErrorAction SilentlyContinue
    Remove-Item -Recurse -Force -LiteralPath $dir -ErrorAction SilentlyContinue
}
if ($failed -gt 0) { Write-Host "$failed check(s) failed"; exit 1 }
Write-Host 'all checks passed'
exit 0
