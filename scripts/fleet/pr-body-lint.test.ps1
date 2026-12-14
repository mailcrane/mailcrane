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
# A full Self-check section (#2181): the older cases get it unless they test it.
$selfCheck = "Self-check:`n- On an error or failed read: it refuses`n- On a double call or a race: n/a: a pure function`n- On stale or newer state: the head is re-read`n- Past a paging limit: n/a: one call`n- Docs rules touched: docs/fleet.md rule 117`n"
function Lint([string] $Body, [int[]] $Bugs = @(), [switch] $Exempt, [string[]] $Sidebar = @(), [switch] $NoSelfCheck, [string] $Head = '', [scriptblock] $Compare = $null) {
    if (-not $NoSelfCheck) { $Body = "$Body$selfCheck" }
    return , @(Get-BodyProblems -Body $Body -Repo $repo -BugIssues $Bugs -SelfReviewExempt:$Exempt -SelfReviewPattern $pattern -ByGitHub $Sidebar -SelfCheckExempt:$Exempt -HeadSha $Head -CompareHead $Compare)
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
$p = @(Get-BodyProblems -Body "Bump x`nfixes #12`n" -Repo $repo -BugIssues @() -SelfReviewExempt $true -SelfReviewPattern $pattern -SkipClosing $true -SelfCheckExempt $true)
Check ($p.Count -eq 0) 'a Renovate body is not checked for closing keywords'
# The shared check, as merge.ps1 calls it.
$stray = @((Get-StrayClosing @('#10', '#20') "Closes #10`nand fixes #20`n" $repo))
Check ($stray.Count -eq 0 -or $stray -contains '#20') 'Get-StrayClosing returns the issues the Closes lines do not name'
Check ((@((Get-StrayClosing @('#10') "Closes #10`n" $repo))).Count -eq 0) 'Get-StrayClosing: all named'


# Self-check (#2181). Fixed literals: the section is checked outside comments and code blocks.
$base = "Closes #10`n$review`n"
$p = Lint $base -NoSelfCheck
Check ($p.Count -eq 1 -and $p[0] -match "no 'Self-check:' section" -and $p[0] -match 'On an error or failed read' -and $p[0] -match 'Past a paging limit') "no section: one problem naming the questions (got $($p -join ' | '))"
Check ((Lint $base).Count -eq 0) 'a full section is clean'
Check ((Lint $base -NoSelfCheck -Exempt).Count -eq 0) 'a docs-only or Renovate PR needs no section'
Check ((Lint ($base + ($selfCheck -replace "`n", "`r`n")) -NoSelfCheck).Count -eq 0) 'a CRLF body, as gh returns it, is clean'
Check ((Lint ($base + ($selfCheck.ToUpper().Replace('N/A', 'n/a').Replace('- ', '* '))) -NoSelfCheck).Count -eq 0) 'keys in any case and * bullets are clean'
Check ((Lint "$base<!--`n$selfCheck-->`n" -NoSelfCheck).Count -eq 1) 'the section inside an HTML comment (as the template ships a copy) does not count'
Check ((Lint "$base``````n$selfCheck``````n" -NoSelfCheck).Count -eq 1) 'the section inside a fenced code block does not count'
Check ((Lint 'Closes #1' -NoSelfCheck -Exempt).Count -eq 0) 'a body naming its issue, exempt'
$tmpl = "Self-check:`n- On an error or failed read: <what happens>`n- On a double call or a race: <what happens>`n- On stale or newer state: <what happens>`n- Past a paging limit: <what happens>`n- Docs rules touched: <rule or file>`n"
$p = Lint ($base + $tmpl) -NoSelfCheck
Check ($p.Count -eq 1 -and $p[0] -match 'no answer for: On an error or failed read; On a double call or a race; On stale or newer state; Past a paging limit; Docs rules touched') "the template's own placeholders do not pass (got $($p -join ' | '))"
$p = Lint ($base + ($selfCheck -replace '- On an error or failed read: it refuses', '- On an error or failed read:   ')) -NoSelfCheck
Check ($p.Count -eq 1 -and $p[0] -match 'no answer for: On an error or failed read\s*\(') "a whitespace-only answer is missing, naming that key only (got $($p -join ' | '))"
$p = Lint ($base + ($selfCheck -replace '- Past a paging limit: n/a: one call\r?\n', '')) -NoSelfCheck
Check ($p.Count -eq 1 -and $p[0] -match 'no answer for: Past a paging limit\s*\(') "a missing key line is named (got $($p -join ' | '))"
$p = Lint ($base + ($selfCheck -replace 'n/a: one call', 'n/a:')) -NoSelfCheck
Check ($p.Count -eq 1 -and $p[0] -match 'Past a paging limit') 'n/a with an empty reason is not an answer'
$p = Lint ($base + ($selfCheck -replace 'n/a: one call', 'n/a')) -NoSelfCheck
Check ($p.Count -eq 1 -and $p[0] -match 'Past a paging limit') "a bare n/a is not an answer (got $($p -join ' | '))"
$p = Lint ($base + ($selfCheck -replace 'n/a: one call', 'n/a: one call')) -NoSelfCheck
Check ($p.Count -eq 0) 'n/a: <reason> is an answer'

# Reviewed head (#2182): the compare is a fake; each case fixes what GitHub would answer.
$head = 'b' * 40
$sha = 'a' * 40
$same = { param($r, $h) [pscustomobject]@{ status = 'identical'; ahead_by = 0 } }
$ahead2 = { param($r, $h) [pscustomobject]@{ status = 'ahead'; ahead_by = 2 } }
$diverged = { param($r, $h) [pscustomobject]@{ status = 'diverged'; ahead_by = 3 } }
$notFound = { param($r, $h) $null }
$rh = "`nReviewed head: $sha`n"
Check ((Lint ($base + $rh) -Head $head -Compare $same).Count -eq 0) 'Reviewed head equal to the head: clean'
$p = Lint ($base + $rh) -Head $head -Compare $ahead2
Check ($p.Count -eq 1 -and $p[0] -eq 'Reviewed head: aaaaaaa is 2 commit(s) before the head bbbbbbb: review will read them unreviewed (#2182).') "an ancestor 2 commits behind (got $($p -join ' | '))"
$p = Lint ($base + $rh) -Head $head -Compare $diverged
Check ($p.Count -eq 1 -and $p[0] -match 'not an ancestor of the head bbbbbbb \(rebased or force-pushed') "diverged is not an ancestor (got $($p -join ' | '))"
$p = Lint ($base + $rh) -Head $head -Compare $notFound
Check ($p.Count -eq 1 -and $p[0] -match 'not an ancestor') 'a sha GitHub does not know is not an ancestor'
$p = Lint ($base + $rh) -Head $head -Compare { param($r, $h) [pscustomobject]@{ status = 'behind'; ahead_by = 0 } }
Check ($p.Count -eq 1 -and $p[0] -match 'not an ancestor') 'a reviewed sha ahead of the head is not an ancestor'
Check ((Lint $base -Head $head -Compare $ahead2).Count -eq 0) 'a body without the line: unchanged'
Check ((Lint ($base + "<!-- Reviewed head: $sha -->`n") -Head $head -Compare $ahead2).Count -eq 0) 'the line inside an HTML comment is ignored'
$p = Lint ($base + "`nReviewed head: not-a-sha`n") -Head $head -Compare $same
Check ($p.Count -eq 1 -and $p[0] -match "holds 'not-a-sha'") "a non-hex value is a problem, not a crash (got $($p -join ' | '))"
Check ((Lint ($base + "`nReviewed head: $($sha.Substring(0, 7))`n") -Head $head -Compare $same).Count -eq 0) 'a 7-hex sha is accepted'
Check ((Lint ($base + "`n> Reviewed head: $sha   `n") -Head $head -Compare $same).Count -eq 0) 'a quoted line with trailing spaces is read'
$p = Lint ($base + "`nReviewed head: $('c' * 40)`nReviewed head: $sha`n") -Head $head -Compare $ahead2
Check ($p.Count -eq 1 -and $p[0] -match 'Reviewed head: aaaaaaa ') 'with two lines the last one is checked'
Check ((Lint ($base + $rh) -Head $head).Count -eq 0) 'without a compare function (-BodyFile) the line is not checked'
Check ((Lint ($base + $rh -replace "`n", "`r`n") -Head $head -Compare $same).Count -eq 0) 'a CRLF body is read'

# #2365: a leading byte order mark changes no verdict (the same body without it is the oracle).
$bom = [string][char]0xFEFF
foreach ($b in @("Closes #10`nOwner: helper`n$review`n", "$review`nCloses #10`n", "Closes #11`n$review`n", "Closes #10`r`n$review`r`n", "Closes #10`nSelf-review: nope`n", "Closes #10`n`n## Notes`nfixes #20`n$review`n", '')) {
    $plain = (Lint $b @(11)) -join ' | '
    $marked = (Lint "$bom$b" @(11)) -join ' | '
    Check ($marked -eq $plain) "a BOM before '$($b -replace "`r?`n", '|')' gives the same problems (plain '$plain', marked '$marked')"
}
Check ((Lint "${bom}Closes #10`n$review`n").Count -eq 0) 'a BOM then Closes on line 1 is clean'
Check ((Lint "${bom}$review`nCloses #10`n").Count -eq 0) 'a BOM then the Self-review line on line 1 is clean'
$p = Lint "${bom}Closes #11`n$review`n" @(11)
Check ($p.Count -eq 1 -and $p[0] -match 'Fails-without-fix') 'a BOM hides no missing Fails-without-fix line'
Check ((Lint $bom).Count -ge 1 -and (Lint "$bom$bom").Count -eq (Lint $bom).Count) 'a body of only BOMs does not throw'

# The script itself: a body file, the exit code and one line per problem.# The script itself: a body file, the exit code and one line per problem.
$ErrorActionPreference = 'Continue'
$dir = Join-Path ([IO.Path]::GetTempPath()) "pr-body-lint-test-$PID"
New-Item -ItemType Directory -Force $dir | Out-Null
$utf8 = New-Object Text.UTF8Encoding $false
try {
    $bad = Join-Path $dir 'bad.md'
    [IO.File]::WriteAllText($bad, "Closes #10`nSelf-review: nope`n`n## Notes`nfixes #20`n$selfCheck", (New-Object Text.UTF8Encoding $false))
    $out = @(& powershell.exe -NoProfile -ExecutionPolicy Bypass -File (Join-Path $PSScriptRoot 'pr-body-lint.ps1') -BodyFile $bad 2>&1 | ForEach-Object { "$_" })
    Check ($LASTEXITCODE -eq 1 -and $out.Count -eq 2 -and @($out | Where-Object { $_ -match '^pr-body-lint: ' }).Count -eq 2) "-BodyFile with 2 problems: exit 1, two lines (got $LASTEXITCODE, $($out -join ' | '))"
    $good = Join-Path $dir 'good.md'
    [IO.File]::WriteAllText($good, "Closes #10`n$review`n$selfCheck", (New-Object Text.UTF8Encoding $false))
    $out = @(& powershell.exe -NoProfile -ExecutionPolicy Bypass -File (Join-Path $PSScriptRoot 'pr-body-lint.ps1') -BodyFile $good 2>&1 | ForEach-Object { "$_" })
    Check ($LASTEXITCODE -eq 0 -and "$out" -match 'ok') "-BodyFile clean: exit 0 (got $LASTEXITCODE, $($out -join ' | '))"
    $marked = Join-Path $dir 'marked.md'
    [IO.File]::WriteAllText($marked, "Closes #10`n$review`n$selfCheck", (New-Object Text.UTF8Encoding $true))
    $out = @(& powershell.exe -NoProfile -ExecutionPolicy Bypass -File (Join-Path $PSScriptRoot 'pr-body-lint.ps1') -BodyFile $marked 2>&1 | ForEach-Object { "$_" })
    Check ($LASTEXITCODE -eq 0 -and "$out" -match 'ok') "-BodyFile written with a BOM: same result as without (got $LASTEXITCODE, $($out -join ' | '))"
    [IO.File]::WriteAllText($marked, "$bom$bom" + "Closes #10`n$review`n$selfCheck", $utf8)
    $out = @(& powershell.exe -NoProfile -ExecutionPolicy Bypass -File (Join-Path $PSScriptRoot 'pr-body-lint.ps1') -BodyFile $marked 2>&1 | ForEach-Object { "$_" })
    Check ($LASTEXITCODE -eq 0 -and "$out" -match 'ok') "-BodyFile with two U+FEFF in the text: same result (got $LASTEXITCODE, $($out -join ' | '))"
    $out = @(& powershell.exe -NoProfile -ExecutionPolicy Bypass -File (Join-Path $PSScriptRoot 'pr-body-lint.ps1') 2>&1 | ForEach-Object { "$_" })
    Check ($LASTEXITCODE -eq 2 -and "$out" -match '-Pr') "no -Pr or -BodyFile: exit 2 (got $LASTEXITCODE, $($out -join ' | '))"
} finally {
    Remove-Item -Recurse -Force $dir -ErrorAction SilentlyContinue
}

# #2292: a body that names no issue is refused by merge.ps1 (#1075), so the lint says so, with the fix line.
function RefsProblems([string] $Body, [bool] $Skip = $false) {
    @(Get-BodyProblems -Body "$Body`nOwner: helper`n$review`n$selfCheck" -Repo $repo -BugIssues @() -SelfReviewExempt $false -SelfReviewPattern $pattern -SkipRefs $Skip)
}
$p = @(RefsProblems 'Refs #12')
Check ($p.Count -eq 1 -and $p[0] -match 'Part of #12, remaining:' -and $p[0] -match 'Closes #12') "a Refs-only body gets the fix line (got: $($p -join ' | '))"
Check ((RefsProblems "Refs #12`nCloses #34").Count -eq 0) 'Refs plus Closes names an issue'
Check ((RefsProblems 'Part of #12, remaining: the Android half.').Count -eq 0) 'Part of with remaining is clean'
Check ((@(RefsProblems 'Part of #12.') -join '|') -match "not what's left") 'Part of without remaining says what to add'
Check ((RefsProblems 'No issue: a docs note.').Count -eq 0) 'No issue: with a reason is clean'
Check ((RefsProblems 'No issue:').Count -eq 1) 'an empty No issue: fails'
Check ((RefsProblems 'Refs #12' $true).Count -eq 0) 'a Renovate body (SkipRefs) never gets the problem'
Check ((@(RefsProblems 'refs #12') -join '|') -match 'Part of #12, remaining:') 'lowercase refs'
Check ((@(RefsProblems "<!-- Refs #12 -->`nText") -join '|') -match 'names no issue: add') 'Refs in a comment is noise: the generic message'
Check ((@(RefsProblems "``````text`nRefs #12`n``````") -join '|') -match 'names no issue: add') 'Refs in a code block is noise: the generic message'
Check ((@(RefsProblems 'Refs other/repo#12') -join '|') -match 'names no issue: add') 'Refs in another repository is not this one'
Check ((@(RefsProblems "Refs mailcrane/mailcrane#12") -join '|') -match 'Part of #12, remaining:') 'Refs with this repository named'
Check ((RefsProblems "Refs #12`r`nCloses #3`r`n").Count -eq 0) 'CRLF'
Check ((RefsProblems "``````text`nCloses #12`n``````").Count -eq 1) 'a Closes only in a code block names no issue'
Check ((@(RefsProblems 'Refs #12 <script>x</script>') -join '|') -notmatch 'script') 'no body text is echoed'
Check ((@(RefsProblems "Refs #1`nRefs #2") -join '|') -match 'for each') 'two Refs: the hint covers each'
Check (@(Get-BodyProblems -Body '' -Repo $repo -BugIssues @() -SelfReviewExempt $true -SelfReviewPattern $pattern -SelfCheckExempt $true).Count -eq 1) 'an empty exempt body gets only the no-issue problem (docs-only PRs need an issue line too)'
# The lint and merge.ps1 agree on every body of issue-refs.test.ps1's table.
. (Join-Path $PSScriptRoot 'issue-refs.ps1')
foreach ($b in @('Closes #12.', 'fixes: #3', 'Part of #748, remaining: the Android half.', 'Part of #579, item 3', 'No issue: a docs note.',
        '', 'Tidies the parser. See #12.', 'Part of #748.', "No issue:`
`
## What this changes", '<!-- Closes #1 -->', 'Refs #12', 'Closes other/repo#5')) {
    $viaRule = $null -eq (Test-IssueRefs $b $repo)
    $viaLint = @(Get-BodyProblems -Body $b -Repo $repo -BugIssues @() -SelfReviewExempt $true -SelfReviewPattern $pattern -SelfCheckExempt $true | Where-Object { $_ -match '#1075' }).Count -eq 0
    Check ($viaRule -eq $viaLint) "lint and merge agree on '$b'"
}
if ($failed -gt 0) { Write-Host "$failed check(s) failed"; exit 1 }
Write-Host 'ok'
exit 0
