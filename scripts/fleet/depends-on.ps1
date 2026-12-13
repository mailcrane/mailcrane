<#
.SYNOPSIS
"Depends on #N" in a PR body (#647), shared by merge.ps1 and anything else that needs it.

.DESCRIPTION
The PR template's line reads "Depends on #<n>, #<m>". Every number in it counts: "Depends on #12, #13
and #14", with ",", "and" or "&", and "owner/repo#N", which is looked up in that repository. A
dependency is done when it's a merged PR or a closed issue. The body is the PR author's own field, so
reading it fits rule 96.

Dot-source this file. It needs Invoke-Gh (gh's stdout, or $null when gh fails) in the caller's scope.
#>

# A negated mention ("Nothing here depends on #N") doesn't count (#1866).
# The dependencies in $Body that aren't done yet, as "#N" (or "owner/repo#N"), in order. "Depends on:" with a
# colon counts too (a spec's line, #734). With -IssuesNeedCompleted an issue closed as not planned isn't done:
# it comes back as "#N (not planned)" (issue-blocked.ps1); a PR's own dependencies keep the plain rule.
function Get-OpenDependencies([string] $Repo, [string] $Body, [switch] $IssuesNeedCompleted) {
    $refs = @()
    foreach ($m in [regex]::Matches($Body, '(?im)\bdepends\s+on[*_]*:?[*_]*\s+((?:[\w.-]+/[\w.-]+)?#\d+(?:\s*(?:,|and|&)\s*(?:[\w.-]+/[\w.-]+)?#\d+)*)')) {
        # A negated sentence ("Nothing here depends on #N") is no dependency (#1866).
        # Only a negated subject that directly governs "depends on" cancels it, and only the clause's own start:
        # "Nothing here", "Nobody", "None of this PR", "No other PR" (then a few filler words) before it, with no
        # conjunction or punctuation in between. Every unclear case ("No hurry depends on #N", "Not tested yet
        # but depends on #N", a sentence wrapped onto the next line) stays a dependency: a wrong refusal is
        # harmless, a wrong pass is not. ASCII-only: the dashes are \u escapes (Windows PowerShell 5.1 reads
        # a BOM-less file as ANSI).
        $lineStart = $Body.LastIndexOf([char]10, [Math]::Max(0, $m.Index - 1)) + 1
        if ($m.Index -lt $lineStart) { $lineStart = 0 }
        $before = $Body.Substring($lineStart, $m.Index - $lineStart)
        $clause = ($before -split '[.;:,!?()]|\s[-\u2013\u2014]\s')[-1]
        $clause = ($clause -split '(?i)\b(?:and|but|so|yet|which|because|though|although|while|whereas|then|however|also|or)\b')[-1]
        $subject = '(?:nothing|nobody|no\s+one|none(?:\s+of)?|no\s+(?:other\s+)?(?:pr|pull\s+request|issue|change|file|code|work)s?)'
        $filler = '(?:here|else|in|of|on|at|all|this|that|the|our|pr|pull|request|change|diff|branch|patch|work|code|anywhere|whatsoever)'
        if ($clause -match "(?i)^[\s*_>#-]*$subject(?:[\s*_]+$filler)*[\s*_]*$") { continue }
        foreach ($ref in [regex]::Matches($m.Groups[1].Value, '(?:([\w.-]+/[\w.-]+))?#(\d+)')) {
            $where = if ($ref.Groups[1].Success) { $ref.Groups[1].Value } else { $Repo }
            $refs += , @($where, $ref.Groups[2].Value)
        }
    }
    $open = @()
    $seen = @{}
    foreach ($dep in $refs) {
        $label = if ($dep[0] -eq $Repo) { "#$($dep[1])" } else { "$($dep[0])#$($dep[1])" }
        if ($seen.ContainsKey($label)) { continue }
        $seen[$label] = $true
        $raw = Invoke-Gh @('api', "repos/$($dep[0])/issues/$($dep[1])")
        if (-not $raw) { $open += "$label (unreadable)"; continue }
        $item = $raw | ConvertFrom-Json
        $done = $item.state -eq 'closed'
        if ($item.pull_request) { $done = [bool]$item.pull_request.merged_at }
        if (-not $done) { $open += $label }
        elseif ($IssuesNeedCompleted -and -not $item.pull_request -and $item.state_reason -eq 'not_planned') { $open += "$label (not planned)" }
    }
    return , $open
}
