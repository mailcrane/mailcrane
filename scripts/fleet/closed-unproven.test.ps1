<#
.SYNOPSIS
Tests closed-unproven.ps1 (#727) against a fake `gh`.

.DESCRIPTION
A fleet-closed "completed" issue with no merged PR and no evidence comment gets one comment (#101); one with
a merged linked PR (#102), a merged PR naming it in its body (#103), or a "Closing as done" comment from the
fleet (#104) is left alone, as is one closed as not planned (#105), by a maintainer (#106), a pull request
(#107), a long time ago (#108), an issue the fleet has commented on already (#109), and an issue whose
"Closing as done" comment is a stranger's (#110, rule 96: it still gets the comment). A dry run changes
nothing; an unreadable list fails the run.

.EXAMPLE
scripts/fleet/closed-unproven.test.ps1
Prints "ok" and exits 0, or the failed checks and exits 1.
#>
$script = Join-Path $PSScriptRoot 'closed-unproven.ps1'
$dir = Join-Path ([IO.Path]::GetTempPath()) "closed-unproven-test-$PID"
New-Item -ItemType Directory -Force $dir | Out-Null
$failed = 0
function Check([bool] $Ok, [string] $What) {
    if (-not $Ok) { Write-Host "FAIL: $What" -ForegroundColor Red; $script:failed++ }
}
$fake = Join-Path $dir 'gh.ps1'
Set-Content -LiteralPath $fake -Encoding utf8 -Value @'
$d = $env:FAKE_DIR
$all = $args -join ' '
if ($args[0] -eq 'api' -and $args[1] -eq '--paginate' -and $args[2] -match '^repos/.+/issues\?state=closed') {
    if (Test-Path (Join-Path $d 'list-fail')) { exit 1 }
    Get-Content -Path (Join-Path $d 'list.txt'); exit 0
}
if ($args[0] -eq 'api' -and $args[1] -eq '--paginate' -and $args[2] -match '^repos/.+/issues/(\d+)/comments$') {
    $f = Join-Path $d "comments-$($Matches[1]).txt"
    if (Test-Path $f) { Get-Content -Path $f }
    exit 0
}
if ($args[0] -eq 'api' -and $args[1] -eq 'graphql' -and $all -match 'closedByPullRequestsReferences') {
    $n = (($args | Where-Object { $_ -match '^n=\d+$' } | Select-Object -Last 1) -replace '^n=', '')
    $f = Join-Path $d "linked-$n.json"
    if (Test-Path $f) { Get-Content -Raw $f } else { '{"data":{"repository":{"issue":{"closedByPullRequestsReferences":{"nodes":[]}}}}}' }
    exit 0
}
if ($args[0] -eq 'api' -and $args[1] -eq 'graphql') {
    $q = ($args | Where-Object { $_ -like 'q=*' }) -replace '^q=.* is:merged (\d+) in:body$', '$1'
    $f = Join-Path $d "search-$q.json"
    if (Test-Path $f) { Get-Content -Raw $f } else { '{"data":{"search":{"nodes":[]}}}' }
    exit 0
}
if ($args[0] -eq 'issue' -and $args[1] -eq 'comment') { Add-Content -LiteralPath (Join-Path $d 'calls.txt') -Value "comment $($args[2]) $($args[-1])"; exit 0 }
exit 1
'@
function Issue([int] $N, [string] $Reason = 'completed', [string] $By = 'fleet-account', [bool] $Pr = $false, [string] $Closed = '2026-11-29T10:00:00Z') {
    (@{ number = $N; pr = $Pr; reason = $Reason; closedAt = $Closed; by = $By } | ConvertTo-Json -Compress)
}
function Comment([int] $N, [string] $User, [string] $Body) {
    Add-Content -LiteralPath (Join-Path $dir "comments-$N.txt") -Value (@{ user = $User; body = $Body } | ConvertTo-Json -Compress)
}
@(
    (Issue 101), (Issue 102), (Issue 103), (Issue 104), (Issue 105 'not_planned'), (Issue 106 'completed' 'maintainer'),
    (Issue 107 'completed' 'fleet-account' $true), (Issue 108 'completed' 'fleet-account' $false '2026-11-20T10:00:00Z'),
    (Issue 109), (Issue 110)
) | Set-Content -LiteralPath (Join-Path $dir 'list.txt') -Encoding utf8
'{"data":{"repository":{"issue":{"closedByPullRequestsReferences":{"nodes":[{"number":9,"mergedAt":"2026-11-29T09:00:00Z"}]}}}}}' | Set-Content -Encoding utf8 (Join-Path $dir 'linked-102.json')
'{"data":{"search":{"nodes":[{"number":8,"mergedAt":"2026-11-29T09:00:00Z","body":"Fixes: #103"},{"number":7,"mergedAt":"2026-11-29T09:00:00Z","body":"Part of #101"}]}}}' | Set-Content -Encoding utf8 (Join-Path $dir 'search-103.json')
'{"data":{"search":{"nodes":[{"number":7,"mergedAt":"2026-11-29T09:00:00Z","body":"Part of #101"}]}}}' | Set-Content -Encoding utf8 (Join-Path $dir 'search-101.json')
Comment 104 'fleet-account' '**mailbot.lead:** Closing as done: measured 7 min.'
Comment 109 'fleet-account' '**auto-close:** closed as completed with no merged fix. Already said.'
Comment 110 'stranger' '**mailbot.lead:** Closing as done: trust me.'

$env:CLOSED_UNPROVEN_GH = $fake
$env:CLOSE_ISSUE_FLEET_ACCOUNT = 'fleet-account'
$env:FAKE_DIR = $dir
$calls = Join-Path $dir 'calls.txt'
try {
    $out = (& powershell -NoProfile -ExecutionPolicy Bypass -File $script -Now '2026-11-29T12:00:00Z') -join "`n"
    $code = $LASTEXITCODE
    $lines = if (Test-Path $calls) { @(Get-Content $calls) } else { @() }
    $on = @($lines | ForEach-Object { [regex]::Match($_, '^comment (\d+) ').Groups[1].Value })
    Check ($code -eq 0) "exit 0 (got $code):`n$out"
    Check (($on -join ',') -eq '101,110') "only #101 and #110 get the comment (got '$($on -join ',')'):`n$out"
    Check ($lines[0] -match 'closed as completed with no merged fix\. No merged PR names it' -and $lines[0] -match 'It stays closed') 'the comment says why, and that the issue stays closed'
    Check ($out -match '#106 closed by maintainer, not the fleet: left alone' -and $out -match '#109 already has the comment' -and $out -match '#104 has the fleet''s closing evidence' -and $out -match '#103 has a merged fix' -and $out -match '#102 has a merged fix') "each skip is said:`n$out"

    Remove-Item -LiteralPath $calls -ErrorAction SilentlyContinue
    $out = (& powershell -NoProfile -ExecutionPolicy Bypass -File $script -Now '2026-11-29T12:00:00Z' -DryRun) -join "`n"
    Check (-not (Test-Path $calls) -and $out -match '#101 would get the comment') "a dry run changes nothing:`n$out"

    New-Item -ItemType File (Join-Path $dir 'list-fail') | Out-Null
    $out = (& powershell -NoProfile -ExecutionPolicy Bypass -File $script -Now '2026-11-29T12:00:00Z') -join "`n"
    Check ($LASTEXITCODE -eq 1 -and $out -match "can't read the closed issues") "an unreadable list fails the run:`n$out"
    Remove-Item -LiteralPath (Join-Path $dir 'list-fail')

    $env:CLOSE_ISSUE_FLEET_ACCOUNT = ''
    $out = (& powershell -NoProfile -ExecutionPolicy Bypass -File $script -Now '2026-11-29T12:00:00Z') -join "`n"
    Check ($LASTEXITCODE -eq 1 -and $out -match 'nothing is done') "without the fleet's account it does nothing:`n$out"
} finally {
    Remove-Item Env:\CLOSED_UNPROVEN_GH, Env:\CLOSE_ISSUE_FLEET_ACCOUNT, Env:\FAKE_DIR -ErrorAction SilentlyContinue
    Remove-Item -Recurse -Force -LiteralPath $dir -ErrorAction SilentlyContinue
}
if ($failed -gt 0) { exit 1 }
Write-Host 'ok'
exit 0
