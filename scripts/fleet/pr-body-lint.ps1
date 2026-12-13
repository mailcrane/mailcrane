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
  Get-StrayClosing in issue-refs.ps1, the check merge.ps1 makes too.
CI's auto-ready job runs it before it marks a draft ready; a bad body stays a draft with one comment.

Exit codes: 0 clean; 1 problems (one `pr-body-lint: <problem>` line each); 2 wrong arguments or gh failed.

.PARAMETER Pr
The pull request number.

.PARAMETER BodyFile
A file holding the body, instead of -Pr (tests, or a draft body).

.PARAMETER Repo
owner/name. Default: mailcrane/mailcrane.

.PARAMETER BugIssues
With -BodyFile: the issue numbers to treat as bug or flaky issues. With -Pr they're read from GitHub.

.PARAMETER SelfReviewExempt
Skip the Self-review check, as for a docs-only PR (CI passes it: auto-ready checks that line itself). With -Pr docs-only and Renovate PRs are exempt anyway.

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

# The problems in a body, one string each; none when it's clean. $ByGitHub: the issues GitHub's sidebar
# links as closed ("#n"), which close like a keyword does.
function Get-BodyProblems([string] $Body, [string] $Repo, [int[]] $BugIssues, [bool] $SelfReviewExempt, [string] $SelfReviewPattern, [string[]] $ByGitHub = @(), [bool] $SkipClosing = $false) {
    $problems = @()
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
            $problems += "its body has no 'Self-review: done (<n> findings, <m> fixed)' line of its own, in exactly that form; remarks go on the next line (#981, #1200)."
        }
    }

    # Renovate bodies quote upstream release notes ("fixes #12"): merge.ps1 skips this check for them too.
    $stray = if ($SkipClosing) { @() } else { @((Get-StrayClosing $closing $Body $Repo)) }
    if ($stray.Count -gt 0) {
        $viaSidebar = @($stray | Where-Object { $byKeyword -notcontains $_ }).Count -gt 0
        $problems += "the merge would also close $($stray -join ', '), which no Closes line at the top names: a closing keyword anywhere in the body (fix: #n, closes #n)$(if ($viaSidebar) { ' or a link in the Development sidebar' }) closes it. Name it on a 'Closes #n' line at the top, or reword the mention (deferred to #n)$(if ($viaSidebar) { ' or unlink it' }) (#1516)."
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
$renovate = $false
$sidebar = @()
if ($BodyFile) {
    if (-not (Test-Path -LiteralPath $BodyFile)) { Stop-Lint "$BodyFile doesn't exist." }
    $body = Get-Content -Raw -Encoding UTF8 -LiteralPath $BodyFile
} else {
    $json = & gh pr view $Pr --repo $Repo --json body,closingIssuesReferences,files,author
    if ($LASTEXITCODE -ne 0) { Stop-Lint "gh pr view $Pr failed (exit $LASTEXITCODE)." }
    $info = $json | ConvertFrom-Json
    $body = "$($info.body)"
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
    $BugIssues = @()
    foreach ($n in @((@((Get-ClosingLineIssues $body $Repo)) + @((Get-ClosedIssues $body $Repo) | ForEach-Object { "#$_" }) + @($sidebar)) | Select-Object -Unique | ForEach-Object { $m = [regex]::Match("$_", '^#(\d+)$'); if ($m.Success) { [int]$m.Groups[1].Value } })) {
        $issueJson = & gh issue view $n --repo $Repo --json labels,title
        if ($LASTEXITCODE -ne 0) { Stop-Lint "gh issue view $n failed (exit $LASTEXITCODE)." }
        $issue = $issueJson | ConvertFrom-Json
        $labels = @($issue.labels | ForEach-Object { $_.name })
        if ($labels -contains 'bug' -or $labels -contains 'flaky' -or "$($issue.title)" -match '(?i)\bflaky\b') { $BugIssues += $n }
    }
}

$problems = @(Get-BodyProblems -Body $body -Repo $Repo -BugIssues $BugIssues -SelfReviewExempt $exempt -SelfReviewPattern $pattern -ByGitHub $sidebar -SkipClosing $renovate)
if ($problems.Count -eq 0) { Write-Output 'pr-body-lint: ok'; exit 0 }
foreach ($p in $problems) { Write-Output "pr-body-lint: $p" }
exit 1
