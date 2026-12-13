<#
.SYNOPSIS
Tests pr-body-lint.ps1 (#2091): one line per problem in a PR body: a bug fix without a Fails-without-fix line,
a Self-review line that doesn't match self-review.pattern, a closing keyword outside the top Closes lines. Body
fixtures for each case, and the shared Get-StrayClosing merge.ps1 uses (#1516).

.EXAMPLE
scripts/fleet/pr-body-lint.test.ps1
Prints "ok" and exits 0, or the failed checks and exits 1.
#>
$env:PR_BODY_LINT_LIB = '1'
. (Join-Path $PSScriptRoot 'pr-body-lint.ps1')
Remove-Item Env:PR_BODY_LINT_LIB
$failed = 0
function Check([bool] $Ok, [string] $What) {
    if (-not $Ok) { Write-Host "FAIL: $What" -ForegroundColor Red; $script:failed++ }
}
$repo = 'mailcrane/mailcrane'
$pattern = "$(Get-Content -Raw -Encoding UTF8 -LiteralPath (Join-Path $PSScriptRoot 'self-review.pattern'))".Trim()
$review = 'Self-review: done (5 findings, 4 fixed)'
function Lint([string] $Body, [int[]] $Bugs = @(), [switch] $Exempt, [string[]] $Sidebar = @()) {
    return , @(Get-BodyProblems -Body $Body -Repo $repo -BugIssues $Bugs -SelfReviewExempt:$Exempt -SelfReviewPattern $pattern -ByGitHub $Sidebar)
}

# A clean body, and a clean bug fix.
Check ((Lint "Closes #10`nOwner: helper`n$review`n").Count -eq 0) 'a clean body has no problems'
$fix = "Closes #11`nOwner: helper`n$review`nFails-without-fix: foo.test.ps1 failed on 1a2b3c4 with exit 0, not 2`n"
Check ((Lint $fix @(11)).Count -eq 0) 'a bug fix with its Fails-without-fix line is clean'

# Fails-without-fix.
$p = Lint "Closes #11`n$review`n" @(11)
Check ($p.Count -eq 1 -and $p[0] -match "closes #11, a bug or flaky issue, but has no 'Fails-without-fix:' line") "a bug fix without the line: one problem (got $($p -join ' | '))"
$p = Lint "Closes #11`n$review`nFails-without-fix: <test> failed on <sha>`n" @(11)
Check ($p.Count -eq 1 -and $p[0] -match 'Fails-without-fix') "a template placeholder doesn't count (got $($p -join ' | '))"
$p = Lint "Closes #11`n$review`n<!-- Fails-without-fix: foo failed -->`n" @(11)
Check ($p.Count -eq 1) 'a line inside an HTML comment does not count'
$p = Lint "Closes #11`n$review`nFails-without-fix:`n" @(11)
Check ($p.Count -eq 1) 'an empty line does not count'
Check ((Lint "Closes #12`n$review`n" @(11)).Count -eq 0) "a PR that closes a feature issue needs no Fails-without-fix line"
$p = Lint "Closes #11`nCloses #12`n$review`n" @(12)
Check ($p.Count -eq 1 -and $p[0] -match '#12') 'with two closed issues, the bug one is named'

# Self-review.
$p = Lint "Closes #10`nSelf-review: done (medium 5 findings)`n"
Check ($p.Count -eq 1 -and $p[0] -match "no 'Self-review: done \(<n> findings, <m> fixed\)' line") "a malformed Self-review line (got $($p -join ' | '))"
Check ((Lint "Closes #10`nSelf-review: done (medium, 5 findings, 4 fixed)`n").Count -eq 0) 'the level word is what self-review.pattern allows, so it passes'
Check ((Lint "Closes #10`nSelf-review: done (<n> findings, <m> fixed)`n").Count -eq 1) 'the template placeholder is not a line'
Check ((Lint "Closes #10`n<!-- Self-review: done (5 findings, 4 fixed) -->`n").Count -eq 1) 'a line inside an HTML comment does not count'
Check ((Lint "Closes #10`n" -Exempt).Count -eq 0) 'a docs-only or Renovate PR is exempt'

# Closing keywords.
$p = Lint "Closes #10`n$review`n`n## Notes`nIt needs its own fix: #20`n"
Check ($p.Count -eq 1 -and $p[0] -match '#20' -and $p[0] -match 'deferred to') "a closing keyword in the notes (got $($p -join ' | '))"
Check ((Lint "Closes #10`n$review`nSee #20 for the rest`n").Count -eq 0) 'a plain mention closes nothing'
$p = Lint "Closes #10`n$review`n" -Sidebar @('#30')
Check ($p.Count -eq 1 -and $p[0] -match '#30' -and $p[0] -match 'Development sidebar') "an issue linked in the sidebar (got $($p -join ' | '))"
Check ((Lint "Closes #10`nCloses #11`n$review`n" @(11)).Count -eq 1) 'Closes lines on their own lines: the bug one still needs its line'

# A bug issue closed by a keyword in the notes, or by the sidebar, needs the line too.
$p = Lint "Closes #10`n$review`nAlso fixes #11`n" @(11)
Check (@($p | Where-Object { $_ -match 'Fails-without-fix' }).Count -eq 1) 'a bug closed by a keyword in the notes needs the line'
$p = Lint "Closes #10`n$review`n" @(11) -Sidebar @('#11')
Check (@($p | Where-Object { $_ -match 'Fails-without-fix' }).Count -eq 1) 'a bug linked in the sidebar needs the line'
# Renovate bodies quote release notes: no stray-closing problem.
$p = @(Get-BodyProblems -Body "Bump x`nfixes #12`n" -Repo $repo -BugIssues @() -SelfReviewExempt $true -SelfReviewPattern $pattern -SkipClosing $true)
Check ($p.Count -eq 0) 'a Renovate body is not checked for closing keywords'
# The shared check, as merge.ps1 calls it.
$stray = @((Get-StrayClosing @('#10', '#20') "Closes #10`nand fixes #20`n" $repo))
Check ($stray.Count -eq 0 -or $stray -contains '#20') 'Get-StrayClosing returns the issues the Closes lines do not name'
Check ((@((Get-StrayClosing @('#10') "Closes #10`n" $repo))).Count -eq 0) 'Get-StrayClosing: all named'

# The script itself: a body file, the exit code and one line per problem.
$ErrorActionPreference = 'Continue'
$dir = Join-Path ([IO.Path]::GetTempPath()) "pr-body-lint-test-$PID"
New-Item -ItemType Directory -Force $dir | Out-Null
try {
    $bad = Join-Path $dir 'bad.md'
    [IO.File]::WriteAllText($bad, "Closes #10`nSelf-review: nope`n`n## Notes`nfixes #20`n", (New-Object Text.UTF8Encoding $false))
    $out = @(& powershell.exe -NoProfile -ExecutionPolicy Bypass -File (Join-Path $PSScriptRoot 'pr-body-lint.ps1') -BodyFile $bad 2>&1 | ForEach-Object { "$_" })
    Check ($LASTEXITCODE -eq 1 -and $out.Count -eq 2 -and @($out | Where-Object { $_ -match '^pr-body-lint: ' }).Count -eq 2) "-BodyFile with 2 problems: exit 1, two lines (got $LASTEXITCODE, $($out -join ' | '))"
    $good = Join-Path $dir 'good.md'
    [IO.File]::WriteAllText($good, "Closes #10`n$review`n", (New-Object Text.UTF8Encoding $false))
    $out = @(& powershell.exe -NoProfile -ExecutionPolicy Bypass -File (Join-Path $PSScriptRoot 'pr-body-lint.ps1') -BodyFile $good 2>&1 | ForEach-Object { "$_" })
    Check ($LASTEXITCODE -eq 0 -and "$out" -match 'ok') "-BodyFile clean: exit 0 (got $LASTEXITCODE, $($out -join ' | '))"
    $out = @(& powershell.exe -NoProfile -ExecutionPolicy Bypass -File (Join-Path $PSScriptRoot 'pr-body-lint.ps1') 2>&1 | ForEach-Object { "$_" })
    Check ($LASTEXITCODE -eq 2 -and "$out" -match '-Pr') "no -Pr or -BodyFile: exit 2 (got $LASTEXITCODE, $($out -join ' | '))"
} finally {
    Remove-Item -Recurse -Force $dir -ErrorAction SilentlyContinue
}
if ($failed -gt 0) { Write-Host "$failed check(s) failed"; exit 1 }
Write-Host 'ok'
exit 0
