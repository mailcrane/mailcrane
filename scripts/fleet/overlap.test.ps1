<#
.SYNOPSIS
Tests overlap.ps1 (#647) against a fake `gh`: the hot-file table (only files
in two or more PRs, the most shared first, owners from seat signatures in
either kind of comment), -Files with a bare name, and -Issue reading paths
from a spec.

.EXAMPLE
scripts/fleet/overlap.test.ps1
Prints "ok" and exits 0, or the failed checks and exits 1.
#>
$overlap = Join-Path $PSScriptRoot 'overlap.ps1'
$dir = Join-Path ([IO.Path]::GetTempPath()) "overlap-test-$PID"
New-Item -ItemType Directory -Force $dir | Out-Null
$failed = 0

# Three open fleet PRs: a.kt in all three, b.rs in #11 and #12, c.md in #12 only.
$prs = @(
    @{ number = 10; title = 'ten'; files = @(@{ path = 'app/src/a.kt' }) },
    @{ number = 11; title = 'eleven'; files = @(@{ path = 'app/src/a.kt' }, @{ path = 'core/b.rs' }) },
    @{ number = 12; title = 'twelve'; files = @(@{ path = 'app/src/a.kt' }, @{ path = 'core/b.rs' }, @{ path = 'docs/c.md' }) },
    # 110 files: only the first 100 are listed, and app/src/a.kt is the 110th.
    @{ number = 13; title = 'thirteen'; changedFiles = 110; files = @(1..100 | ForEach-Object { @{ path = "x$_.rs" } }) }
) | ConvertTo-Json -Depth 5 -Compress

# The fake gh. #10's seat signs a conversation comment; #11's only a review-thread reply (after a
# reviewer's comment, which must not count); #12 has no seat signature at all.
$fake = Join-Path $dir 'gh.ps1'
Set-Content -LiteralPath $fake -Encoding utf8 -Value @"
`$all = `$args -join ' '
if (`$args[0] -eq 'pr' -and `$args[1] -eq 'list') { '$prs'; exit 0 }
if (`$args[0] -eq 'api' -and `$args[1] -eq '--paginate' -and `$all -match 'pulls/(\d+)/files') {
    Add-Content -LiteralPath (Join-Path `$env:FAKE_DIR 'files-calls.txt') -Value `$Matches[1]
    if (`$env:FAKE_FILES_FAIL) { exit 1 }
    if (`$Matches[1] -eq '13') { (@(1..109 | ForEach-Object { "x`$_.rs``tmodified" }) + @("app/src/a.kt``tmodified")) -join "``n"; exit 0 }
    exit 1
}
if (`$args[0] -eq 'pr' -and `$args[1] -eq 'view' -and `$args[2] -eq '10') { '{"comments":[{"createdAt":"2026-01-01T00:00:00Z","body":"**mailbot.dev2:** ready"}]}'; exit 0 }
if (`$args[0] -eq 'pr' -and `$args[1] -eq 'view') { '{"comments":[{"createdAt":"2026-01-01T00:00:00Z","body":"**mailbot.review:** 2 findings"}]}'; exit 0 }
if (`$args[0] -eq 'api' -and `$all -match 'pulls/11/comments') { '[{"created_at":"2026-01-02T00:00:00Z","body":"**mailbot.dev1:** fixed in abc"}]'; exit 0 }
if (`$args[0] -eq 'api' -and `$all -match 'pulls/\d+/comments') { '[]'; exit 0 }
if (`$args[0] -eq 'issue' -and `$args[1] -eq 'view') { '{"body":"## Files\n- ``core/b.rs``: the store\n- MissingFile.kt:12 and a.kt","comments":[{"body":"also docs/c.md"}]}'; exit 0 }
exit 1
"@

function Test-Overlap([string] $What, [string[]] $Arguments, [string[]] $Expect, [string[]] $Absent = @()) {
    $env:OVERLAP_PS1_GH = $fake
    $env:FAKE_DIR = $dir
    Remove-Item -LiteralPath (Join-Path $dir 'files-calls.txt') -ErrorAction SilentlyContinue
    $out = (& powershell -NoProfile -File $overlap @Arguments) -join "`n"
    $bad = @($Expect | Where-Object { $out -notmatch $_ }) + @($Absent | Where-Object { $out -match $_ })
    if ($LASTEXITCODE -ne 0 -or $bad) {
        Write-Host "FAIL: $What (exit $LASTEXITCODE; wrong: $($bad -join ' | ')):`n$out" -ForegroundColor Red
        $script:failed++
    }
}

try {
    Test-Overlap 'the hot-file table' @() @(
        'Files in 2\+ of the 4 open fleet PRs:',
        '(?m)^ 4  app/src/a\.kt  <-  #10 \(mailbot\.dev2\), #11 \(mailbot\.dev1\), #12 \(\?\), #13 \(\?\)$',
        '(?m)^ 2  core/b\.rs  <-  #11 \(mailbot\.dev1\), #12 \(\?\)$',
        # The most shared first.
        '(?s)a\.kt.*core/b\.rs'
    ) @('docs/c\.md', 'mailbot\.review')
    Test-Overlap '-Files with a path and a bare name' @('-Files', 'docs/c.md,b.rs') @(
        '(?m)^docs/c\.md  <-  #12 \(\?\)$',
        '(?m)^core/b\.rs  <-  #11 \(mailbot\.dev1\), #12 \(\?\)$'
    ) @('a\.kt')
    Test-Overlap '-Files that no PR changes' @('-Files', 'nowhere/x.kt') @('no open fleet PR changes these 1 file')
    Test-Overlap '-Issue reads paths from the spec and its comments' @('-Issue', '5') @(
        '(?m)^core/b\.rs  <-',
        '(?m)^app/src/a\.kt  <-',
        '(?m)^docs/c\.md  <-'
    ) @('MissingFile')
    # #2436: only a PR whose file list was cut short (#13: 110 files, 100 listed) costs a read; the others cost none.
    $calls = @(if (Test-Path -LiteralPath (Join-Path $dir 'files-calls.txt')) { Get-Content (Join-Path $dir 'files-calls.txt') })
    if ($calls.Count -ne 1 -or $calls[0] -ne '13') { Write-Host "FAIL: the full list is read for #13 only (got: $($calls -join ','))" -ForegroundColor Red; $failed++ }
    # A failed read keeps the first 100 and prints one note.
    $env:FAKE_FILES_FAIL = '1'
    Test-Overlap 'a failed full-list read keeps the first 100 and says so' @() @(
        "(?m)^overlap: note: #13's file list is cut short"
    ) @('#13 \(\?\)$')
    Remove-Item Env:FAKE_FILES_FAIL -ErrorAction SilentlyContinue
} finally {
    Remove-Item -Recurse -Force -LiteralPath $dir -ErrorAction SilentlyContinue
    Remove-Item Env:OVERLAP_PS1_GH -ErrorAction SilentlyContinue
}

if ($failed) { Write-Host "$failed check(s) failed" -ForegroundColor Red; exit 1 }
Write-Output 'ok'
exit 0
