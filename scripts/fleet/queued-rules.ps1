<#
.SYNOPSIS
The rules merge.ps1 judges a PR by when it queues it, as functions, so the re-checks after queueing read the same ones
(#2192 self-review line, #2193 Depends on, #2194 issue references, #2195 release window; #1650 closing references).

.DESCRIPTION
Dot-source this file. It needs Invoke-Gh (gh's stdout, or $null when gh fails) in the caller's scope. merge.ps1 calls the
single rules and refuses with their text; auto-queue.ps1 (an armed or queued PR) and ci.yml's queue gate
(stray-closing.ps1, through main's checkout) call Get-QueuedProblems, which runs them all. A body, a label or a
dependency can change with no new commit, so a PR that passed at queue time is judged again by the same rule.

The body and labels are the PR author's and a writer's; they are read as data (regular expressions) and nothing here
runs them. Only issue numbers and the rule's own fixed text are printed.
#>
$script:QueuedRulesDir = $PSScriptRoot
. (Join-Path $PSScriptRoot 'issue-refs.ps1')
. (Join-Path $PSScriptRoot 'depends-on.ps1')
. (Join-Path $PSScriptRoot 'release-window.ps1')

# The self-review line (#981, rule 117), or why it is missing; $null when the PR passes. Exempt: Renovate's, and a
# docs-only PR (docs/, website/, .claude/agents/ and top-level *.md files). $ListFull says $Files is the whole list: gh
# lists at most 100 files, so a list that long may be cut short and doesn't count as docs-only. HTML comments in the
# body (the template's) are dropped before matching. The pattern is self-review.pattern, which pr_checks.py and
# auto-ready read too (#1200). A missing or empty file refuses, as auto-ready does: an empty pattern would match any
# body (#1223). -cnotmatch: case-sensitive, as Python and grep -E read the pattern.
function Get-SelfReviewProblem([string] $Body, [bool] $Renovate, [string[]] $Files, [bool] $ListFull, [string] $Repo = '') {
    if ($Renovate) { return $null }
    $Body = Remove-BodyBom $Body
    $files = @($Files | Where-Object { $_ })
    $docsOnly = $files.Count -gt 0 -and $ListFull -and
        @($files | Where-Object { $_ -notlike 'docs/*' -and $_ -notlike 'website/*' -and $_ -notlike '.claude/agents/*' -and $_ -notmatch '^[^/]+\.md$' }).Count -eq 0
    if ($docsOnly) { return $null }
    # The pattern is main's copy, as auto-ready reads it, so a pattern change that just merged counts before this
    # checkout has pulled it, and a PR branch can't loosen its own rule (#1620). Tests swap gh
    # for a fake. Unreadable or empty: this checkout's file, and a refusal says so; an
    # unreadable main copy never refuses a PR by itself.
    $pattern = ''
    $fromMain = $false
    if ($Repo) {
        $raw = Invoke-Gh @('api', "repos/$Repo/contents/scripts/fleet/self-review.pattern?ref=main", '-H', 'Accept: application/vnd.github.raw')
        if ($raw) { $pattern = ("$raw" -replace '^\uFEFF', '').Trim() }
    }
    if ($pattern) { $fromMain = $true } else {
        $patternFile = Join-Path $script:QueuedRulesDir 'self-review.pattern'
        $pattern = if (Test-Path -LiteralPath $patternFile) { "$(Get-Content -Raw -Encoding UTF8 -LiteralPath $patternFile)".Trim() } else { '' }
    }
    if (-not $pattern) {
        return "scripts/fleet/self-review.pattern is missing or empty, so the self-review line can't be checked (#1223)."
    }
    if (("$Body" -replace '(?s)<!--.*?-->', '') -cnotmatch "(?m)$pattern") {
        $staleHint = if (-not $fromMain) { " (this checkout's pattern copy, main's couldn't be read; pull and retry if the line looks right)" } else { '' }
        return "its body has no 'Self-review: done (<level>, <n> findings, <m> fixed)' line of its own, for example 'Self-review: done (medium, 4 findings, 4 fixed)' (the level is the one /code-review ran at: low, medium, high, xhigh, max or ultra; the older form without a level is accepted too): once the /code-review fixes are committed, fill the line in BEFORE you push them, because a body edit starts no CI run; remarks go on the next line; on a PR that is already pushed, edit the body and run gh pr ready (#981, #1200).$staleHint"
    }
    return $null
}

# The fixes-only release window (#1018, #1072): only `bug` PRs queue into main, and the version PR (`release`).
# $WindowOpen is a script block, run only when the labels don't already settle it (it may ask gh): $true, $false, or
# $null when unknown, which the caller decides ($UnknownIsOpen, as Test-ReleaseWindow treats it).
function Get-ReleaseWindowProblem([string[]] $Labels, [bool] $Website, [scriptblock] $WindowOpen, [bool] $UnknownIsOpen = $true) {
    if ($Website -or $Labels -contains 'bug' -or $Labels -contains 'release') { return $null }
    $open = & $WindowOpen
    if ($null -eq $open) { $open = $UnknownIsOpen }
    if (-not $open) { return $null }
    return 'release window: fixes only (#1018). It queues after the tag, or once it carries the bug label (the version PR: release).'
}

# "Depends on #N" lines whose dependency isn't merged or closed (#647), as merge.ps1's refusal says it, or $null.
# $Self is the PR's own number: a dependency on itself is never done, and the text says so. $Done lists "#N" that
# count as done anyway (the PRs ahead of this one in a merge group, which merge before it). With $SkipUnreadable a
# dependency gh couldn't read (a GitHub hiccup) is no reason to act (auto-queue); without, it is open.
function Get-DependsProblem([string] $Repo, [string] $Body, [int] $Self = 0, [string[]] $Done = @(), [switch] $SkipUnreadable) {
    $deps = @((Get-OpenDependencies $Repo (Remove-BodyBom $Body)) | Where-Object { $_ -and $Done -notcontains $_ })
    if ($SkipUnreadable) { $deps = @($deps | Where-Object { $_ -notmatch '\(unreadable\)$' }) }
    if ($deps.Count -eq 0) { return $null }
    $text = "it depends on $($deps -join ', '), not merged or closed yet."
    if ($Self -gt 0 -and $deps -contains "#$Self") { $text += " (#$Self is this PR itself: a PR can't wait for itself, so remove that line.)" }
    return $text
}

# The files of a PR: gh lists at most 100, and when the PR has more, the full list comes from the REST API (#2177, as
# merge.ps1 reads it; #2435, as auto-queue's android/ check reads it). Returns Files (the new paths), Previous (the
# old paths of renamed files, which a move out of android/ leaves there: a read of the REST list only), Statuses (the
# REST `status` of each file in Files, in order: added, modified, renamed ...; empty when unknown; #2436) and Full (the
# list is the whole one). A failed or short read, or one that stops at the REST list's 3000-file cap, leaves the list
# cut short: never docs-only, and counted as touching android/.
function Resolve-PrFiles([string] $Repo, [int] $Pr, [string[]] $Files, [int] $Total) {
    $files = @($Files | Where-Object { $_ })
    if ($Total -le $files.Count) { return [pscustomobject]@{ Files = $files; Previous = @(); Statuses = @(); Full = $true } }
    # One line per file: the new path, a tab, the REST status (added, renamed ...), and when it was renamed a tab and the old path (no double quotes in the filter: Windows
    # PowerShell 5.1 drops them from a native argument).
    $raw = Invoke-Gh @('api', '--paginate', "repos/$Repo/pulls/$Pr/files", '--jq', '.[] | [.filename, .status, (.previous_filename // empty)] | @tsv')
    $rows = @("$raw" -split "\r?\n" | Where-Object { $_ })
    $parts = @($rows | ForEach-Object { , @($_ -split "`t", 3) })
    $all = @($parts | ForEach-Object { $_[0] })
    $statuses = @($parts | ForEach-Object { if ($_.Count -gt 1) { $_[1] } else { '' } })
    $previous = @($parts | ForEach-Object { if ($_.Count -gt 2 -and $_[2]) { $_[2] } })
    if ($all.Count -ge $Total) { return [pscustomobject]@{ Files = $all; Previous = $previous; Statuses = $statuses; Full = $true } }
    return [pscustomobject]@{ Files = $files; Previous = @(); Statuses = @(); Full = $false }
}

# Every rule above plus the issue references (#1075) and closing references (#1516, #1650) on one PR already queued
# or armed, for auto-queue.ps1 and ci.yml's queue gate. $Pr is a PSObject with: Number, Body, Author (login), Labels
# (names), Base (branch), Files, Total (the PR's file count), Linked (closingIssuesReferences as an array of
# {number, repository}), and for the window -Window, a script block giving $true, $false or $null.
# Returns the problems, each { Key; Text; Short }: Text is the rule's own refusal, Short a one-line form for a note.
# $null when the PR's body isn't known (never a reason to act). -FailClosed is the gate's: an unreadable dependency
# or window then counts against the PR; auto-queue leaves such a PR as it is.
function Get-QueuedProblems($Pr, [string] $Repo, [scriptblock] $Window, [string[]] $EarlierInGroup = @(), [switch] $FailClosed) {
    if ($null -eq $Pr.Body) { return $null }
    $body = Remove-BodyBom "$($Pr.Body)"
    $renovate = "$($Pr.Author)" -in 'renovate', 'app/renovate'
    $problems = New-Object System.Collections.Generic.List[object]
    function Add-Problem([string] $Key, [string] $Text, [string] $Short = '') {
        $problems.Add([pscustomobject]@{ Key = $Key; Text = $Text; Short = $(if ($Short) { $Short } else { $Text }) })
    }
    $site = "$($Pr.Base)" -eq 'website'
    $w = Get-ReleaseWindowProblem @($Pr.Labels) $site $Window ([bool]$FailClosed)
    if ($w) { Add-Problem 'window' $w }
    $d = Get-DependsProblem $Repo $body ([int]$Pr.Number) $EarlierInGroup -SkipUnreadable:(-not $FailClosed)
    if ($d) { Add-Problem 'depends' $d }
    if (-not $renovate) {
        $resolved = Resolve-PrFiles $Repo ([int]$Pr.Number) @($Pr.Files) ([int]$Pr.Total)
        # A file list cut short (the REST read failed) can't show a docs-only PR: the gate counts that against it, auto-queue
        # leaves the PR as it is.
        $sr = if ($resolved.Full -or $FailClosed) { Get-SelfReviewProblem $body $false $resolved.Files $resolved.Full $Repo } else { $null }
        if ($sr) { Add-Problem 'self-review' $sr }
        $refs = Test-IssueRefs $body $Repo
        if ($refs) { Add-Problem 'issue-refs' $refs }
        $info = [pscustomobject]@{ body = $body; closingIssuesReferences = @($Pr.Linked) }
        $stray = @((Get-StrayClosingOf $info $Repo).Stray)
        if ($stray.Count -gt 0) {
            $list = $stray -join ', '
            Add-Problem "stray=$($stray -join ',')" "its merge would also close $list, which no Closes line at the top of its body names: name it there, or reword the mention (``deferred to #n``) or unlink it (#1516, #1650)." "its merge would also close $list, which no Closes line at the top names"
        }
    }
    return $problems.ToArray()
}
