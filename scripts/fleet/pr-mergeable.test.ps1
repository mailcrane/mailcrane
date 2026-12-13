<#
.SYNOPSIS
Tests pr-mergeable.ps1 (#878) with a fake `gh`.

.DESCRIPTION
MERGEABLE passes; CONFLICTING exits 1 and posts one note (none when it is already there); UNKNOWN is read
up to 3 more times and follows the answer; UNKNOWN every time goes ahead; an unreadable PR exits 2.

.EXAMPLE
scripts/fleet/pr-mergeable.test.ps1
Prints "ok" and exits 0, or the failed checks and exits 1.
#>
$script = Join-Path $PSScriptRoot 'pr-mergeable.ps1'
$dir = Join-Path ([IO.Path]::GetTempPath()) "pr-mergeable-test-$PID"
New-Item -ItemType Directory -Force $dir | Out-Null
$failed = 0
function Check([bool] $Ok, [string] $What) { if (-not $Ok) { Write-Host "FAIL: $What" -ForegroundColor Red; $script:failed++ } }
# The fake gh: `pr view` pops the next answer from states.txt (the last one repeats); `pr comment` is logged.
$fake = Join-Path $dir 'gh.ps1'
Set-Content -LiteralPath $fake -Encoding utf8 -Value @'
$d = $env:FAKE_DIR
if ($args[0] -eq 'pr' -and $args[1] -eq 'view') {
    $f = Join-Path $d 'states.txt'
    $lines = @(Get-Content $f | ForEach-Object { "$_" })
    if ($lines.Count -eq 0) { exit 1 }
    $first = $lines[0]
    if ($lines.Count -gt 1) { [IO.File]::WriteAllLines($f, [string[]]$lines[1..($lines.Count - 1)]) }
    if ($first -eq 'FAIL') { exit 1 }
    $c = if (Test-Path (Join-Path $d 'told')) { @(@{ body = (Get-Content (Join-Path $d 'told') | Select-Object -First 1) }) } else { @() }
    @{ mergeable = $first; comments = $c; headRefOid = 'abc123' } | ConvertTo-Json -Depth 4 -Compress
    exit 0
}
if ($args[0] -eq 'pr' -and $args[1] -eq 'comment') { Add-Content (Join-Path $d 'comments.txt') ($args -join ' '); exit 0 }
exit 1
'@
$env:PR_MERGEABLE_GH = $fake
$env:FAKE_DIR = $dir
$env:FLEET_GH_RETRY_SECONDS = '0'
function Run([string[]] $States, [string] $Told = '') {
    Set-Content (Join-Path $dir 'states.txt') $States
    Remove-Item (Join-Path $dir 'comments.txt'), (Join-Path $dir 'told') -ErrorAction SilentlyContinue
    if ($Told) { Set-Content (Join-Path $dir 'told') $Told }
    $out = (& powershell.exe -NoProfile -ExecutionPolicy Bypass -File $script -Pr 873 -Repo o/r -RetrySeconds 0 2>&1 | ForEach-Object { "$_" }) -join "`n"
    $c = if (Test-Path (Join-Path $dir 'comments.txt')) { @(Get-Content (Join-Path $dir 'comments.txt') | Where-Object { $_ -match "^pr comment" }).Count } else { 0 }
    [pscustomobject]@{ Code = $LASTEXITCODE; Out = $out; Comments = $c }
}
try {
    $r = Run @('MERGEABLE')
    Check ($r.Code -eq 0 -and $r.Comments -eq 0) "mergeable passes without a note (got $($r.Code))"
    $r = Run @('CONFLICTING')
    Check ($r.Code -eq 1 -and $r.Comments -eq 1 -and $r.Out -match 'rebase on main first, then run record-goldens again') "conflicting: refused with one note (got $($r.Code), $($r.Comments) notes)"
    $r = Run @('CONFLICTING') -Told 'x <!-- push-goldens-conflict abc123 -->'
    Check ($r.Code -eq 1 -and $r.Comments -eq 0) 'conflicting again: refused, no second note'
    $r = Run @('CONFLICTING') -Told 'x <!-- push-goldens-conflict oldsha -->'
    Check ($r.Code -eq 1 -and $r.Comments -eq 1) 'a note for an earlier head does not count: told again'
    $r = Run @('UNKNOWN', 'UNKNOWN', 'UNKNOWN', 'CONFLICTING')
    Check ($r.Code -eq 1) 'unknown three times, then conflicting: refused'
    $r = Run @('UNKNOWN', 'CONFLICTING')
    Check ($r.Code -eq 1) 'unknown, then conflicting: refused'
    $r = Run @('UNKNOWN', 'MERGEABLE')
    Check ($r.Code -eq 0 -and $r.Comments -eq 0) 'unknown, then mergeable: passes'
    $r = Run @('UNKNOWN', 'UNKNOWN', 'UNKNOWN', 'UNKNOWN')
    Check ($r.Code -eq 0 -and $r.Out -match 'going ahead') 'unknown four times: goes ahead'
    $r = Run @('FAIL')
    Check ($r.Code -eq 2) "an unreadable PR: exit 2 (got $($r.Code))"
} finally {
    Remove-Item Env:\PR_MERGEABLE_GH, Env:\FAKE_DIR, Env:\FLEET_GH_RETRY_SECONDS -ErrorAction SilentlyContinue
    Remove-Item -Recurse -Force -LiteralPath $dir -ErrorAction SilentlyContinue
}
if ($failed -gt 0) { exit 1 }
Write-Host 'ok'
exit 0
