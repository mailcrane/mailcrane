<#
.SYNOPSIS
Tests review-comment-prefix.ps1 (#718) against a fake `gh` with recorded comments: this run's unprefixed
fleet comments get the prefix; an already prefixed one, a person's comment and an earlier run's comment
are untouched; a second run changes nothing.

.EXAMPLE
scripts/fleet/review-comment-prefix.test.ps1
Prints one line per check and exits 0, or 1 when any check failed.
#>
$script = Join-Path $PSScriptRoot 'review-comment-prefix.ps1'
$dir = Join-Path ([IO.Path]::GetTempPath()) "review-prefix-test-$PID"
New-Item -ItemType Directory -Force $dir | Out-Null
$failed = 0
function Check([bool] $ok, [string] $what) {
    if ($ok) { Write-Output "ok   $what" } else { Write-Output "FAIL $what"; $script:failed++ }
}

# Recorded comments, one JSON object per line, as `gh api --jq '... | @json'` prints them.
$comments = @(
    @{ id = 1; body = 'Off by one in the loop bound.'; created_at = '2026-11-28T23:00:05Z'; pull_request_review_id = 900; login = 'fleet-account' },
    @{ id = 2; body = 'This test never fails.'; created_at = '2026-11-28T23:00:06Z'; pull_request_review_id = 900; login = 'fleet-account' },
    @{ id = 3; body = '**mailbot.review:** already signed.'; created_at = '2026-11-28T23:00:07Z'; pull_request_review_id = 900; login = 'fleet-account' },
    @{ id = 4; body = 'A person asking a question.'; created_at = '2026-11-28T23:00:08Z'; pull_request_review_id = 901; login = 'someone-else' },
    @{ id = 5; body = 'From an earlier run.'; created_at = '2026-11-28T21:00:00Z'; pull_request_review_id = 800; login = 'fleet-account' },
    @{ id = 6; body = '**mailbot.dev1:** fixed in abc1234.'; created_at = '2026-11-28T23:00:09Z'; pull_request_review_id = 902; login = 'fleet-account' },
    @{ id = 7; body = 'Use `Get-Item "C: b"` here; it says "fine".'; created_at = '2026-11-28T23:00:10Z'; pull_request_review_id = 900; login = 'fleet-account' }
)
$commentsFile = Join-Path $dir 'comments.txt'
($comments | ForEach-Object { $_ | ConvertTo-Json -Compress }) -join "`n" | Set-Content -LiteralPath $commentsFile -Encoding utf8

# The fake gh: answers `api user` and the comment listing; a PATCH is logged and also applied to the
# recorded comments, so a second run sees the edited bodies.
$fake = Join-Path $dir 'gh.ps1'
Set-Content -LiteralPath $fake -Encoding utf8 -Value @'
$all = $args -join ' '
$file = Join-Path $env:FAKE_DIR 'comments.txt'
if ($args[0] -eq 'api' -and $args[1] -eq 'user') { 'fleet-account'; exit 0 }
if ($args[0] -eq 'api' -and $args[1] -eq '--paginate') { Get-Content -LiteralPath $file; exit 0 }
if ($args[0] -eq 'api' -and $args[1] -eq '-X' -and $args[2] -eq 'PATCH') {
    $id = [int](($args[3] -split '/')[-1])
    $ref = ($args | Where-Object { $_ -like 'body=@*' } | Select-Object -First 1).Substring(6)
    $body = [IO.File]::ReadAllText($ref)
    # Retried, then exit 97: a lost call line fails the run rather than reading as "no call" (#1634).
    for ($try = 1; $try -le 10; $try++) {
        try { [IO.File]::AppendAllText($env:FAKE_CALLS, "PATCH $id $body`r`n"); break } catch { Start-Sleep -Milliseconds 50 }
    }
    if ($try -gt 10) { [Console]::Error.WriteLine("fake: couldn't write the calls file (PATCH $id)"); exit 97 }
    $lines = Get-Content -LiteralPath $file | ForEach-Object {
        $c = $_ | ConvertFrom-Json
        if ($c.id -eq $id) { $c.body = $body }
        $c | ConvertTo-Json -Compress
    }
    $lines -join "`n" | Set-Content -LiteralPath $file -Encoding utf8
    exit 0
}
exit 1
'@

$caseCount = 0
function Invoke-Prefix([string[]] $Arguments) {
    $env:REVIEW_PREFIX_GH = $fake
    $env:FAKE_DIR = $dir
    # A fresh calls file per case, so a case never reads the calls of an earlier one (#1634).
    $script:caseCount++
    $env:FAKE_CALLS = Join-Path $dir "calls-$($script:caseCount).txt"
    $out = & powershell.exe -NoProfile -ExecutionPolicy Bypass -File $script @Arguments 2>&1
    $code = $LASTEXITCODE
    $calls = if (Test-Path $env:FAKE_CALLS) { Get-Content $env:FAKE_CALLS -Raw } else { '' }
    [pscustomobject]@{ Code = $code; Out = ($out -join "`n"); Calls = $calls }
}

# 1. Neither -Since nor -ReviewId: refused, so nothing older can be touched by accident.
$r = Invoke-Prefix @('-Pr', '7')
Check ($r.Code -eq 1 -and -not $r.Calls) 'without -Since or -ReviewId it refuses'

# 2. -DryRun lists, edits nothing.
$r = Invoke-Prefix @('-Pr', '7', '-Since', '2026-11-28T23:00:00Z', '-DryRun')
Check ($r.Code -eq 0 -and -not $r.Calls -and $r.Out -match 'would prefix 3') '-DryRun edits nothing and counts 3'

# 3. This run by time: comments 1 and 2 get the prefix; 3, 4 and 5 are untouched.
$r = Invoke-Prefix @('-Pr', '7', '-Since', '2026-11-28T23:00:00Z')
Check ($r.Code -eq 0 -and $r.Calls -match 'PATCH 1 \*\*mailbot\.review:\*\* Off by one' -and $r.Calls -match 'PATCH 2 \*\*mailbot\.review:\*\* This test') "this run's unprefixed comments are prefixed"
Check ($r.Calls -notmatch 'PATCH 3') 'an already prefixed comment is untouched'
Check ($r.Calls -notmatch 'PATCH 4') "a person's comment is never edited"
Check ($r.Calls -notmatch 'PATCH 5') "an earlier run's comment is untouched"
Check ($r.Calls -notmatch 'PATCH 6') "a dev seat's reply posted as the fleet account in the window keeps its own prefix"
Check ($r.Calls -match [regex]::Escape('PATCH 7 **mailbot.review:** Use `Get-Item "C: b"` here; it says "fine".')) 'a body with double quotes and backticks arrives whole (#811)'

# 4. Idempotent: a second run changes nothing.
$r = Invoke-Prefix @('-Pr', '7', '-Since', '2026-11-28T23:00:00Z')
Check ($r.Code -eq 0 -and -not $r.Calls -and $r.Out -match 'prefixed 0') 'a second run changes nothing'

# 5. By review id: only that review's fleet comments (none left unprefixed after step 3), and the
#    person's review 901 stays untouched even when named.
$r = Invoke-Prefix @('-Pr', '7', '-ReviewId', '901')
Check ($r.Code -eq 0 -and -not $r.Calls) "-ReviewId of a person's review touches nothing"

# 6. A bad time is an error.
$r = Invoke-Prefix @('-Pr', '7', '-Since', 'yesterday-ish')
Check ($r.Code -eq 1 -and -not $r.Calls) 'a -Since that is not a time is an error'

Remove-Item -Recurse -Force $dir -ErrorAction SilentlyContinue
if ($failed -gt 0) { Write-Output "$failed check(s) failed"; exit 1 }
Write-Output 'all checks passed'
exit 0
