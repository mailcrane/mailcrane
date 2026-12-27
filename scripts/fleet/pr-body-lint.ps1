<#
.SYNOPSIS
Checks a fleet PR's body before it goes ready (#2091): one line per problem, exit 1 when there is any.

.DESCRIPTION
Helper PRs came back to the lead for a missing or loose Fails-without-fix line, a malformed Self-review line
and a closing keyword next to an issue the PR doesn't fix (merge.ps1 refused #2087). This reads the body
(-Pr: from GitHub; -BodyFile: a file, for tests) and reports:
- a PR that closes a bug or flaky issue (label bug or flaky, or flak(y|e) in the title) has no
  `Fails-without-fix: <test> failed on <sha or main> with <what>` line (docs/fleet.md, Pipeline rules; a
  placeholder starting with `<` or an empty line doesn't count);
- the Self-review line doesn't match scripts/fleet/self-review.pattern, the pattern merge.ps1, auto-ready and
  the self-review check read (docs-only and Renovate PRs are exempt, as there);
- a closing keyword that closes an issue no `Closes #n` line at the top of the body names (#1516):
  Get-StrayClosing in issue-refs.ps1, the check merge.ps1 makes too;
- a code PR has no `Self-check:` section answering the five questions behind the review findings that repeat
  (#2181); docs-only and Renovate PRs are exempt;
- a `Reviewed head: <sha>` line (outside comments and code blocks) whose sha is neither the PR head nor one of
  its ancestors, with how many commits came after it (#2182, scripts/fleet/reviewed-head.ps1 writes the line).
  Only with -Pr, which asks GitHub to compare; a body without the line is left alone.
CI's auto-ready job runs it before it marks a draft ready; a bad body stays a draft with one comment.

Exit codes: 0 clean; 1 problems (one `pr-body-lint: <problem>` line each); 2 wrong arguments or gh failed; 3 GitHub rate-limited a gh call (Invoke-GhCall stops the script, rule 128).

.PARAMETER Pr
The pull request number.

.PARAMETER BodyFile
A file holding the body, instead of -Pr (tests, or a draft body).

.PARAMETER Repo
owner/name. Default: mailcrane/mailcrane.

.PARAMETER BugIssues
With -BodyFile: the issue numbers to treat as bug or flaky issues. With -Pr they're read from GitHub.

.PARAMETER SelfReviewExempt
Skip the Self-review check, as for a docs-only PR (CI passes it: auto-ready checks that line itself). With -Pr docs-only and Renovate PRs are exempt anyway. It does NOT skip the Self-check section with -Pr (CI passes it, and the section still has to be checked there); with -BodyFile it skips both.

.EXAMPLE
scripts/fleet/pr-body-lint.ps1 -Pr 2096
#>
param(
    [int] $Pr,
    [string] $BodyFile,
    [string] $Repo = 'mailcrane/mailcrane',
    [int[]] $BugIssues = @(),
    [switch] $SelfReviewExempt
)
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'issue-refs.ps1')
# gh calls go through Invoke-GhCall (#2352): gh 2.105 prints a hint on stderr, which Windows PowerShell 5.1 raises as an error under Stop. PR_BODY_LINT_GH swaps gh in tests.
. (Join-Path $PSScriptRoot 'gh-call.ps1')
$gh = if ($env:PR_BODY_LINT_GH) { $env:PR_BODY_LINT_GH } else { 'gh' }

# The problems in a body, one string each; none when it's clean. $ByGitHub: the issues GitHub's sidebar
# links as closed ("#n"), which close like a keyword does.
function Get-BodyProblems([string] $Body, [string] $Repo, [int[]] $BugIssues, [bool] $SelfReviewExempt, [string] $SelfReviewPattern, [string[]] $ByGitHub = @(), [bool] $SkipClosing = $false,
    [bool] $SelfCheckExempt = $false, [string] $HeadSha = '', [scriptblock] $CompareHead = $null, [bool] $SkipRefs = $false) {
    $problems = @()
    $Body = Remove-BodyBom $Body
    $clean = Remove-BodyNoise $Body

    # Every issue the merge would close (top Closes lines, a keyword anywhere, the sidebar), as merge.ps1 sees them.
    $byKeyword = @((Get-ClosedIssues $Body $Repo) | ForEach-Object { "#$_" })
    $closing = @(@((Get-ClosingLineIssues $Body $Repo)) + @($ByGitHub) + @($byKeyword) | Where-Object { $_ } | Select-Object -Unique)
    $bugs = @($closing | Where-Object { $m = [regex]::Match("$_", '^#(\d+)$'); $m.Success -and $BugIssues -contains [int]$m.Groups[1].Value })
    if ($bugs.Count -gt 0 -and $clean -notmatch '(?im)^[ \t]*Fails-without-fix:[ \t]*[^<\s]') {
        $problems += "closes $($bugs -join ', '), a bug or flaky issue, but has no 'Fails-without-fix:' line: add 'Fails-without-fix: <test> failed on <sha or main> with <what it showed>' from your run of the new test against the old code (docs/fleet.md, Pipeline rules)."
    }

    if (-not $SelfReviewExempt) {
        if (-not $SelfReviewPattern) {
            $problems += "scripts/fleet/self-review.pattern is missing or empty, so the Self-review line can't be checked."
        } elseif (($Body -replace '(?s)<!--.*?-->', '') -cnotmatch "(?m)$SelfReviewPattern") {
            $problems += "its body has no 'Self-review: done (<level>, <n> findings, <m> fixed)' line of its own, for example 'Self-review: done (medium, 4 findings, 4 fixed)' (the level is the one /code-review ran at: low, medium, high, xhigh, max or ultra; the older form without a level is accepted too): once the /code-review fixes are committed, fill the line in BEFORE you push them, because a body edit starts no CI run; remarks go on the next line (#981, #1200)."
        }
    }

    # The Self-check section (#2181): the five questions behind the findings that repeat, one keyed line each.
    # Outside comments and code blocks (the template ships it commented out); "- " or "* " bullets, keys in
    # any case; an answer is non-empty, not a "<" placeholder, and "n/a" only with a reason ("n/a: <reason>").
    if (-not $SelfCheckExempt) {
        $keys = @(
            @('On an error or failed read', 'On an error or failed read'),
            @('On a double call or a race', 'On a double call or a race'),
            @('On stale or newer state', 'On stale or newer state'),
            @('Past a paging limit', 'Past a paging limit'),
            @('Docs rules touched', 'Docs rules touched'))
        if ($clean -notmatch '(?im)^[ \t]*Self-check:[ \t]*\r?$') {
            $problems += "its body has no 'Self-check:' section answering, one line each: $(($keys | ForEach-Object { $_[0] }) -join '; '). Add it (template: .github/PULL_REQUEST_TEMPLATE.md), 'n/a: <reason>' is an answer (#2181)."
        } else {
            $missing = @()
            foreach ($k in $keys) {
                $m = [regex]::Match($clean, "(?im)^[ \t]*[-*][ \t]+$([regex]::Escape($k[0]))[ \t]*:[ \t]*([^\r\n]*)")
                $answer = if ($m.Success) { $m.Groups[1].Value.Trim() } else { '' }
                if (-not $m.Success -or $answer -eq '' -or $answer.StartsWith('<') -or $answer -match '(?i)^n/a[\s:.!-]*$') { $missing += $k[0] }
            }
            if ($missing.Count -gt 0) {
                $problems += "its 'Self-check:' section has no answer for: $($missing -join '; ') (a line '- <question>: <what happens>'; 'n/a: <reason>' counts, a bare 'n/a' or a '<' placeholder doesn't) (#2181)."
            }
        }
    }

    # The Reviewed head line (#2182): the last one outside comments and code blocks, "> " quotes allowed.
    if ($HeadSha -and $CompareHead) {
        $rh = @([regex]::Matches($clean, '(?im)^[ \t>]*Reviewed head:[ \t]*([^\r\n]*)'))
        if ($rh.Count -gt 0) {
            $sha = $rh[$rh.Count - 1].Groups[1].Value.Trim().ToLowerInvariant()
            if ($sha -notmatch '^[0-9a-f]{7,40}$') {
                $problems += "its 'Reviewed head:' line holds '$sha', not a commit sha of 7 to 40 hex characters: scripts/fleet/reviewed-head.ps1 writes it (#2182)."
            } else {
                $cmp = & $CompareHead $sha $HeadSha
                $short = $sha.Substring(0, 7)
                $headShort = $HeadSha.Substring(0, [Math]::Min(7, $HeadSha.Length))
                if (-not $cmp -or "$($cmp.status)" -in @('diverged', 'behind')) {
                    $problems += "Reviewed head: $short is not an ancestor of the head $headShort (rebased or force-pushed, or not found): review again and run scripts/fleet/reviewed-head.ps1 (#2182)."
                } elseif ("$($cmp.status)" -ne 'identical' -and [int]$cmp.ahead_by -gt 0) {
                    $problems += "Reviewed head: $short is $([int]$cmp.ahead_by) commit(s) before the head ${headShort}: review will read them unreviewed (#2182)."
                }
            }
        }
    }

    # Renovate bodies quote upstream release notes ("fixes #12"): merge.ps1 skips this check for them too.
    $stray = if ($SkipClosing) { @() } else { @((Get-StrayClosing $closing $Body $Repo)) }
    if ($stray.Count -gt 0) {
        $viaSidebar = @($stray | Where-Object { $byKeyword -notcontains $_ }).Count -gt 0
        $problems += "the merge would also close $($stray -join ', '), which no Closes line at the top names: a closing keyword anywhere in the body (fix: #n, closes #n)$(if ($viaSidebar) { ' or a link in the Development sidebar' }) closes it. Name it on a 'Closes #n' line at the top, or reword the mention (deferred to #n)$(if ($viaSidebar) { ' or unlink it' }) (#1516)."
    }
    # A body naming no issue: merge.ps1 refuses it (#1075), so the lint says so while the PR is a draft (#2292).
    # Renovate's bodies are skipped there too. The same Test-IssueRefs, so the two can't drift apart.
    if (-not $SkipRefs) {
        $refsProblem = Test-IssueRefs $Body $Repo
        if ($refsProblem) { $problems += $refsProblem }
    }
    return $problems
}

if ($env:PR_BODY_LINT_LIB -eq '1') { return }

function Stop-Lint([string] $Message) {
    [Console]::Error.WriteLine("pr-body-lint: $Message")
    exit 2
}
if (-not $Pr -and -not $BodyFile) { Stop-Lint 'give -Pr <number> or -BodyFile <path>.' }

$patternFile = Join-Path $PSScriptRoot 'self-review.pattern'
$pattern = if (Test-Path -LiteralPath $patternFile) { "$(Get-Content -Raw -Encoding UTF8 -LiteralPath $patternFile)".Trim() } else { '' }
$exempt = [bool] $SelfReviewExempt
$selfCheckExempt = [bool] $SelfReviewExempt
$headSha = ''
$renovate = $false
$sidebar = @()
if ($BodyFile) {
    if (-not (Test-Path -LiteralPath $BodyFile)) { Stop-Lint "$BodyFile doesn't exist." }
    $body = Remove-BodyBom (Get-Content -Raw -Encoding UTF8 -LiteralPath $BodyFile)
} else {
    $json = Invoke-GhCall $gh @('pr', 'view', "$Pr", '--repo', $Repo, '--json', 'body,closingIssuesReferences,files,author,headRefOid')
    if (-not $json) { Stop-Lint "gh pr view $Pr failed." }
    $info = $json | ConvertFrom-Json
    $body = Remove-BodyBom "$($info.body)"
    $sidebar = @($info.closingIssuesReferences | Where-Object { $_ } | ForEach-Object {
            $where = "$($_.repository.owner.login)/$($_.repository.name)"
            if ($where -eq $Repo) { "#$($_.number)" } else { "$where#$($_.number)" }
        })
    $files = @($info.files | ForEach-Object { $_.path })
    # As merge.ps1 and auto-ready: docs-only PRs (a list of 100 may be cut short) and Renovate's are exempt.
    $docsOnly = $files.Count -gt 0 -and $files.Count -lt 100 -and
        @($files | Where-Object { $_ -notlike 'docs/*' -and $_ -notlike 'website/*' -and $_ -notlike '.claude/agents/*' -and $_ -notmatch '^[^/]+\.md$' }).Count -eq 0
    $renovate = "$($info.author.login)" -eq 'app/renovate'
    if ($docsOnly -or $renovate) { $exempt = $true }
    # CI passes -SelfReviewExempt (auto-ready checks that line itself) but the Self-check section is checked
    # there: only docs-only and Renovate PRs skip it.
    $selfCheckExempt = $docsOnly -or $renovate
    $headSha = "$($info.headRefOid)"
    $BugIssues = @()
    foreach ($n in @((@((Get-ClosingLineIssues $body $Repo)) + @((Get-ClosedIssues $body $Repo) | ForEach-Object { "#$_" }) + @($sidebar)) | Select-Object -Unique | ForEach-Object { $m = [regex]::Match("$_", '^#(\d+)$'); if ($m.Success) { [int]$m.Groups[1].Value } })) {
        $issueJson = Invoke-GhCall $gh @('issue', 'view', "$n", '--repo', $Repo, '--json', 'labels,title')
        if (-not $issueJson) { Stop-Lint "gh issue view $n failed." }
        $issue = $issueJson | ConvertFrom-Json
        $labels = @($issue.labels | ForEach-Object { $_.name })
        if ($labels -contains 'bug' -or $labels -contains 'flaky' -or "$($issue.title)" -match '(?i)\bflaky\b') { $BugIssues += $n }
    }
}

# gh api compare <reviewed>...<head> (#2182): the status and ahead_by; $null when GitHub doesn't know the sha
# (404, a force-pushed or fork-only commit); anything else that fails stops the lint with exit 2, never a false "clean".
$compare = {
    param([string] $Reviewed, [string] $Head)
    $oldPref = $ErrorActionPreference
    $ErrorActionPreference = 'Continue'
    $out = @(& gh api "repos/$Repo/compare/$Reviewed...$Head" --jq '{status: .status, ahead_by: .ahead_by}' 2>&1 | ForEach-Object { "$_" })
    $rc = $LASTEXITCODE
    $ErrorActionPreference = $oldPref
    if ($rc -ne 0) {
        if (($out -join ' ') -match 'HTTP 404|HTTP 422|Not Found|No commit found|ambiguous') { return $null }
        Stop-Lint "gh api compare $Reviewed...$Head failed (exit $rc)."
    }
    return ($out -join '' | ConvertFrom-Json)
}
$problems = @(Get-BodyProblems -Body $body -Repo $Repo -BugIssues $BugIssues -SelfReviewExempt $exempt -SelfReviewPattern $pattern -ByGitHub $sidebar -SkipClosing $renovate `
        -SelfCheckExempt $selfCheckExempt -HeadSha $headSha -CompareHead $compare -SkipRefs $renovate)
if ($problems.Count -eq 0) { Write-Output 'pr-body-lint: ok'; exit 0 }
foreach ($p in $problems) { Write-Output "pr-body-lint: $p" }
exit 1
