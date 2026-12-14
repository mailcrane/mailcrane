<#
.SYNOPSIS
A PR's unresolved review threads, for the scripts that must not move a PR on while one is open (#2128, #2366).

.DESCRIPTION
Dot-source this file (after gh-call.ps1). clear.ps1 refuses a clearance and ready.ps1 refuses to mark a draft
ready while Get-UnresolvedThreads lists anything. merge.ps1 keeps its own count as the last guard.
#>

# Thread text, written by anyone who can comment, made safe to print: one line, no @ (so a log or comment
# that quotes it mentions no one), at most $Max characters.
function Format-ThreadQuote([string] $Text, [int] $Max = 60) {
    $flat = ([regex]::Replace("$Text", '[\x00-\x1f\x7f\u2028\u2029]+', ' ') -replace '@', '' -replace '\s+', ' ').Trim()
    if ($flat.Length -gt $Max) { $flat = $flat.Substring(0, $Max) + '...' }
    return $flat
}

# The PR's unresolved review threads, one display line each, or a string saying why they couldn't be read
# (the caller refuses on it: no move on a read it couldn't make). Outdated threads are included.
# $Gh is the gh program, $Action the verb for the message ("cleared", "marked ready").
function Get-UnresolvedThreads([string] $Gh, [string] $Repo, [int] $Pr, [string] $Action = 'cleared') {
    $parts = $Repo -split '/', 2
    $query = 'query($o: String!, $n: String!, $p: Int!) { repository(owner: $o, name: $n) { pullRequest(number: $p) { reviewThreads(first: 100) { pageInfo { hasNextPage } nodes { isResolved isOutdated path line comments(first: 1) { nodes { url body } } } } } } }'
    $raw = Invoke-GhCall $Gh @('api', 'graphql', '-f', "query=$query", '-f', "o=$($parts[0])", '-f', "n=$($parts[1])", '-F', "p=$Pr")
    if (-not $raw) { return "its review threads couldn't be read, so it isn't $Action; try again." }
    try { $threads = ($raw | ConvertFrom-Json).data.repository.pullRequest.reviewThreads } catch { $threads = $null }
    if (-not $threads -or $null -eq $threads.nodes) { return "its review threads couldn't be read, so it isn't $Action; try again." }
    if ($threads.pageInfo -and $threads.pageInfo.hasNextPage) { return "it has over 100 review threads, more than one read shows, so it isn't $Action; check them by hand." }
    $out = @()
    foreach ($t in @($threads.nodes)) {
        if (-not $t -or $t.isResolved) { continue }
        $first = @($t.comments.nodes) | Select-Object -First 1
        $where = if ("$($t.path)") { "$($t.path):$(if ($null -ne $t.line) { $t.line } else { '?' })" } else { '(no file)' }
        $outdated = if ($t.isOutdated) { ' (outdated)' } else { '' }
        $out += "$(Format-ThreadQuote $where 200)$outdated $(Format-ThreadQuote "$($first.url)" 200) `"$(Format-ThreadQuote "$($first.body)")`""
    }
    return , $out
}
