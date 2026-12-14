<#
.SYNOPSIS
How a fleet PR's body names its issue (#1075): shared by merge.ps1 (the gate) and close-merged.ps1.

.DESCRIPTION
Dot-source it. A fleet PR's body must have one of these, outside HTML comments and code blocks:
- "Closes #n" (or Fixes, Resolves; any tense or case; an optional colon; or "<this repo>#n");
- "Part of #n" followed on its line by "remaining: <what's left>" (close-merged posts it on the issue
  when the PR merges) or, before any "remaining:", "item N" (also "items 2 and 4", "items 1-3"), which
  close-merged ticks in the issue's checklist;
- "No issue: <reason>" with the reason on the same line.
CI's auto-ready step mirrors Test-IssueRefs in bash (it checks nothing out); change both together.
#>

# HTML comments (the template's) and fenced code blocks (``` or ~~~), where examples live.
$script:BodyNoisePattern = '(?s)<!--.*?-->|(?ms)^[ \t]*(```|~~~).*?^[ \t]*\1[^\r\n]*'

# $Body without a leading byte order mark (#2365): a body written with Windows PowerShell 5.1's
# `Set-Content -Encoding utf8` starts with U+FEFF, which GitHub keeps, and which no `^` match steps over. Only the
# very start is trimmed (all of them, for a file saved twice); a U+FEFF inside the text stays as written. Every
# reader of a PR body goes through this, so one body gets one verdict at every stage. $null is empty.
function Remove-BodyBom([string] $Body) {
    return "$Body".TrimStart([char]0xFEFF)
}

# $Body without its comments and code blocks (and its leading byte order mark).
function Remove-BodyNoise([string] $Body) {
    return [regex]::Replace((Remove-BodyBom $Body), $script:BodyNoisePattern, '')
}

# The pattern for an issue in this repository: "#n" or "owner/name#n".
function Get-IssueRefPattern([string] $Repo) {
    return "(?:$([regex]::Escape($Repo)))?#(\d+)\b"
}

# Every item number in "item 3", "items 2 and 4", "items 1, 2, and 4", "item 3 and item 5", "items 1-3".
function Get-ItemNumbers([string] $Text) {
    $out = @()
    if ($Text -notmatch '(?i)\bitems?\s+(\d+(?:\s*(?:,\s*(?:and|&)?|and|&|-|–)\s*(?:items?\s+)?\d+)*)') { return , $out }
    foreach ($part in [regex]::Matches($Matches[1], '(\d+)\s*[-–]\s*(\d+)|(\d+)')) {
        if ($part.Groups[1].Success) {
            $from = [int]$part.Groups[1].Value; $to = [int]$part.Groups[2].Value
            if ($to -ge $from -and $to - $from -lt 100) { $out += $from..$to }
        } else { $out += [int]$part.Groups[3].Value }
    }
    return , @($out | Select-Object -Unique)
}

# "Part of #n" references: the issue, the text after "remaining:" on that line, and the items named
# before it.
function Get-PartRefs([string] $Body, [string] $Repo) {
    $refs = @()
    $ref = Get-IssueRefPattern $Repo
    foreach ($m in [regex]::Matches((Remove-BodyNoise $Body), "(?im)\bpart of[ \t]*:?[ \t]+$ref([^\r\n]*)")) {
        $rest = $m.Groups[2].Value
        $cut = [regex]::Match($rest, '(?i)\bremaining[ \t]*:')
        $before = if ($cut.Success) { $rest.Substring(0, $cut.Index) } else { $rest }
        $remaining = if ($cut.Success) { $rest.Substring($cut.Index + $cut.Length).Trim() } else { '' }
        $refs += [pscustomobject]@{ Issue = [int]$m.Groups[1].Value; Remaining = $remaining; Items = (Get-ItemNumbers $before) }
    }
    return , $refs
}

# The issues a PR body closes, in order, each once, as close-merged.ps1 closes them: this repository's only,
# outside HTML comments and code blocks, the keyword and issue on one line, anywhere in the body.
function Get-ClosedIssues([string] $Body, [string] $Repo) {
    $pattern = "(?im)\b(?:close[sd]?|fix(?:e[sd])?|resolve[sd]?)[ \t]*:?[ \t]+$(Get-IssueRefPattern $Repo)"
    $seen = @()
    foreach ($m in [regex]::Matches((Remove-BodyNoise $Body), $pattern)) {
        $n = [int]$m.Groups[1].Value
        if ($seen -notcontains $n) { $seen += $n }
    }
    return , $seen
}

# The issues named on a closing line of the body's opening section (#1516), as "#n" for this repository
# and "owner/name#n" for another. The opening section is the lines before the first heading (# or a setext
# underline) or thematic break. A closing line starts (after an optional list marker) with a run of
# "Closes #n" pairs (Fixes, Resolves; any tense or case; an optional colon), joined by a comma, ";", "&",
# "and" or ", and"; what follows the run is prose and names nothing ("Closes #527 (the last parts)" names
# #527, "Closes #1497; it needs its own fix: #1510" only #1497). A closing keyword anywhere in the body
# closes its issue ("its own fix: #1510" closed #1510), so merge.ps1 checks every issue the merge would
# close is named here.
function Get-ClosingLineIssues([string] $Body, [string] $Repo) {
    $pair = '(?:close[sd]?|fix(?:e[sd])?|resolve[sd]?)[ \t]*:?[ \t]+([\w.-]+/[\w.-]+)?#(\d+)\b'
    $run = "(?i)^[ \t]*(?:[-*+][ \t]+)?$pair(?:[ \t]*(?:,[ \t]*(?:and\b|&)?|;|&|\band\b)[ \t]*$pair)*"
    $out = @()
    foreach ($l in ((Remove-BodyNoise $Body) -split '\r?\n')) {
        if ($l -match '^[ \t]{0,3}(?:#{1,6}(?:[ \t]|$)|=+[ \t]*$|(?:-[ \t]*){3,}$|(?:\*[ \t]*){3,}$|(?:_[ \t]*){3,}$)') { break }
        $m = [regex]::Match($l, $run)
        if (-not $m.Success) { continue }
        foreach ($p in [regex]::Matches($m.Value, "(?i)$pair")) {
            $where = $p.Groups[1].Value
            $out += if (-not $where -or $where -eq $Repo) { "#$($p.Groups[2].Value)" } else { "$where#$($p.Groups[2].Value)" }
        }
    }
    return , @($out | Select-Object -Unique)
}

# The issues in $Closing ("#n" or "owner/name#n": what the merge would close, by a keyword or GitHub's
# sidebar link) that no closing line of the body's opening section names (#1516). merge.ps1 refuses a PR with
# any, and pr-body-lint.ps1 (#2091) reports them before it goes ready.
function Get-StrayClosing([string[]] $Closing, [string] $Body, [string] $Repo) {
    $named = @((Get-ClosingLineIssues $Body $Repo))
    return , @(@($Closing) | Where-Object { $_ -and $named -notcontains $_ })
}

# What merging a PR would close and which of it no closing line names (#1650): the one place merge.ps1 (when it
# queues), auto-queue.ps1 (on an armed PR), ci.yml's queue gate (stray-closing.ps1) and the tests all read it, so a
# body edited after the queueing is judged by the rule it was queued under. $Info has `body` and
# `closingIssuesReferences` as `gh pr view --json` gives them (an array of {number, repository{name, owner{login}}});
# the merge closes what GitHub links (closingIssuesReferences, into main only, and any Development-sidebar link)
# and, through close-merged.ps1, every closing keyword in the body. Returns Closing (both, each once), ByKeyword,
# ByGitHub and Stray (Closing without a closing line in the opening section), as "#n" or "owner/name#n".
function Get-StrayClosingOf($Info, [string] $Repo) {
    $body = Remove-BodyBom "$($Info.body)"
    $byGitHub = @(@($Info.closingIssuesReferences) | Where-Object { $_ } | ForEach-Object {
            $where = "$($_.repository.owner.login)/$($_.repository.name)"
            if ($where -eq $Repo) { "#$($_.number)" } else { "$where#$($_.number)" }
        })
    $byKeyword = @((Get-ClosedIssues $body $Repo) | ForEach-Object { "#$_" })
    $closing = @(@($byGitHub) + @($byKeyword) | Select-Object -Unique)
    return [pscustomobject]@{
        Closing   = $closing
        ByKeyword = $byKeyword
        ByGitHub  = $byGitHub
        Stray     = @((Get-StrayClosing $closing $body $Repo))
    }
}

# Why this body names no issue, or $null when it does.
function Test-IssueRefs([string] $Body, [string] $Repo) {
    $b = Remove-BodyNoise $Body
    $ref = Get-IssueRefPattern $Repo
    if ($b -match "(?im)\b(?:close[sd]?|fix(?:e[sd])?|resolve[sd]?)[ \t]*:?[ \t]+$ref") { return $null }
    if ($b -match '(?im)^[ \t]*no issue[ \t]*:[ \t]*\S') { return $null }
    $parts = Get-PartRefs $Body $Repo
    if (@($parts | Where-Object { $_.Remaining -or $_.Items.Count -gt 0 }).Count -gt 0) { return $null }
    if ($parts.Count -gt 0) {
        return "its body says 'Part of #n' but not what's left: write 'Part of #n, remaining: <what's left>' or 'Part of #n, item N' (#1075)."
    }
    $mention = [regex]::Match($b, "(?im)\b(?:refs?|references?|related[ \t]+to)[ \t]*:?[ \t]+$ref")
    if ($mention.Success) {
        # Only the digits are echoed: the lint posts this text in a comment, so no body text goes into it (#2292).
        $n = $mention.Groups[1].Value
        $all = @([regex]::Matches($b, "(?im)\b(?:refs?|references?|related[ \t]+to)[ \t]*:?[ \t]+$ref") | ForEach-Object { $_.Groups[1].Value } | Select-Object -Unique)
        if ($all.Count -gt 1) {
            return "its body only mentions #$($all -join ', #') ('Refs' closes nothing and names no issue): for each, write 'Part of #n, remaining: <what is left>' (the work is not finished) or 'Closes #n' (it is), or add a 'No issue: <reason>' line (#1075)."
        }
        return "its body only mentions #$n ('Refs' closes nothing and names no issue): replace it with 'Part of #$n, remaining: <what is left>' (the work is not finished) or 'Closes #$n' (it is), or add a 'No issue: <reason>' line (#1075)."
    }
    return "its body names no issue: add 'Closes #n', 'Part of #n, remaining: <what's left>' or a 'No issue: <reason>' line (#1075)."
}
