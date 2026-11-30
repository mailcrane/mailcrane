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

# $Body without its comments and code blocks.
function Remove-BodyNoise([string] $Body) {
    return [regex]::Replace("$Body", $script:BodyNoisePattern, '')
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
    return "its body names no issue: add 'Closes #n', 'Part of #n, remaining: <what's left>' or a 'No issue: <reason>' line (#1075)."
}
