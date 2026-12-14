<#
.SYNOPSIS
Counts the fleet's two escape hatches per day (#2291): qa-pass.ps1 -Force and a forced prepush.
Dot-sourced by retro.ps1 and pr-sweep.ps1 (-Report).

.DESCRIPTION
qa-pass.ps1 -Force records a QA pass on a head review hasn't cleared. It needs -AskedBy and -Ref, and its
verdict comment says "recorded with -Force before review cleared this head". Only the fleet account's own
comments count: another account can't forge the signal (rule 96).

MAILCRANE_PREPUSH_FORCE=1 (or prepush.ps1 -Force) skips the queued-run check. Each use appends
"<ISO time UTC> <seat> <branch> <head sha>" to .worktrees/prepush-force.log in the main checkout
(prepush.sh and prepush-queue.ps1). The log is local: an absent file means 0. Days are UTC days.
#>

$ForcedQaMarker = 'recorded with -Force before review cleared this head'

# A qa-pass -Force verdict: the fleet account's comment, signed by a seat, carrying the marker. No fleet
# account known: none counts.
function Test-ForcedQaPass([string] $Body, [string] $Login, [string] $Fleet) {
    if (-not $Fleet -or $Login -ne $Fleet) { return $false }
    return ($Body -match '^\s*\*\*mailbot\.[A-Za-z0-9._-]+:\*\*' -and $Body.Contains("($ForcedQaMarker, asked by mailbot."))
}

# Comments in the GraphQL shape (createdAt, body, author.login) -> an ordered table of UTC day -> count.
function Get-ForcedQaDays($Comments, [string] $Fleet, [datetime] $FromUtc, [datetime] $ToUtc) {
    $days = [ordered]@{}
    foreach ($c in @($Comments)) {
        if ($null -eq $c -or -not (Test-ForcedQaPass "$($c.body)" "$($c.author.login)" $Fleet)) { continue }
        $at = [datetime]::MinValue
        $styles = [Globalization.DateTimeStyles]::AssumeUniversal -bor [Globalization.DateTimeStyles]::AdjustToUniversal
        if (-not [datetime]::TryParse("$($c.createdAt)", [Globalization.CultureInfo]::InvariantCulture, $styles, [ref] $at)) { continue }
        if ($at -lt $FromUtc -or $at -gt $ToUtc) { continue }
        $day = $at.ToString('yyyy-MM-dd')
        $days[$day] = 1 + $(if ($days.Contains($day)) { $days[$day] } else { 0 })
    }
    return $days
}

# The force log: $env:MAILCRANE_PREPUSH_FORCE_LOG, else the main checkout's .worktrees/prepush-force.log
# (the checkout git's common dir belongs to, so a linked worktree reads the shared file). '' when unknown.
function Get-PrepushForceLogPath {
    if ($env:MAILCRANE_PREPUSH_FORCE_LOG) { return $env:MAILCRANE_PREPUSH_FORCE_LOG }
    $common = "$(& git -C $PSScriptRoot rev-parse --path-format=absolute --git-common-dir 2>$null)".Trim() -replace '\\', '/'
    if ($common -notmatch '/\.git$') { return '' }
    return ($common -replace '/\.git$', '') + '/.worktrees/prepush-force.log'
}

# The log's lines in the window -> an ordered table of UTC day -> count. CRLF is fine; a line that doesn't
# start with a time is skipped; an absent or unreadable file is 0.
function Get-PrepushForceDays([string] $Path, [datetime] $FromUtc, [datetime] $ToUtc) {
    $days = [ordered]@{}
    if (-not $Path -or -not (Test-Path -LiteralPath $Path -PathType Leaf)) { return $days }
    try {
        foreach ($line in [IO.File]::ReadLines($Path)) {
            if ($line -notmatch '^(\d{4}-\d\d-\d\dT\d\d:\d\d:\d\dZ)\s') { continue }
            $at = [datetime]::ParseExact($Matches[1], "yyyy-MM-dd'T'HH:mm:ss'Z'", [Globalization.CultureInfo]::InvariantCulture,
                [Globalization.DateTimeStyles]::AssumeUniversal -bor [Globalization.DateTimeStyles]::AdjustToUniversal)
            if ($at -lt $FromUtc -or $at -gt $ToUtc) { continue }
            $day = $at.ToString('yyyy-MM-dd')
            $days[$day] = 1 + $(if ($days.Contains($day)) { $days[$day] } else { 0 })
        }
    } catch { }
    return $days
}

function Measure-Days($Days) {
    $n = 0
    foreach ($k in @($Days.Keys)) { $n += [int]$Days[$k] }
    return $n
}

# "2026-12-13: 1, 2026-12-14: 2 (3 in all)", or "none".
function Format-Days($Days) {
    if ((Measure-Days $Days) -eq 0) { return 'none' }
    return (@($Days.Keys | ForEach-Object { "${_}: $($Days[$_])" }) -join ', ') + " ($(Measure-Days $Days) in all)"
}
