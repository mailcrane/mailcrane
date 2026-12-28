<#
.SYNOPSIS
Counts the fleet's escape hatches per day (#2291, #2300): qa-pass.ps1 -Force, a forced prepush,
merge.ps1 -AllowWorkflow and start-fleet.ps1 -Force.
Dot-sourced by retro.ps1 and pr-sweep.ps1 (-Report).

.DESCRIPTION
qa-pass.ps1 -Force records a QA pass on a head review hasn't cleared. It needs -AskedBy and -Ref, and its
verdict comment says "recorded with -Force before review cleared this head". Only the fleet account's own
comments count: another account can't forge the signal (rule 96).

MAILCRANE_PREPUSH_FORCE=1 (or prepush.ps1 -Force) skips the queued-run check. Each use appends
"<ISO time UTC> <seat> <branch> <head sha>" to .worktrees/prepush-force.log in the main checkout
(prepush.sh and prepush-queue.ps1). The log is local: an absent file means 0. Days are UTC days.

merge.ps1 -AllowWorkflow (the lead merges a change to the site's build workflow into website) needs -AskedBy
and -Ref and, once the merge is read back, posts a comment signed by a seat that opens with the
$AllowWorkflowMarker phrase. Only the fleet account's own comments count (rule 96). Like qa-pass's, the count
reads each PR's newest comments only (pr-sweep's comments(last: 30)), so a very busy PR can push it out.

start-fleet.ps1 -Force, when it is what lets a start through under 4 GB of free memory, appends
"<ISO time UTC> <seat list> <free MB>" to .worktrees/start-fleet-force.log in the main checkout
($env:MAILCRANE_START_FORCE_LOG swaps the file in tests). -Restart skips the gate and logs nothing.
#>

$ForcedQaMarker = 'recorded with -Force before review cleared this head'

# A qa-pass -Force verdict: the fleet account's comment, signed by a seat, carrying the marker. No fleet
# account known: none counts.
function Test-ForcedQaPass([string] $Body, [string] $Login, [string] $Fleet) {
    if (-not $Fleet -or $Login -ne $Fleet) { return $false }
    return ($Body -match '^\s*\*\*mailbot\.[A-Za-z0-9._-]+:\*\*' -and $Body.Contains("($ForcedQaMarker, asked by mailbot."))
}

# merge.ps1 -AllowWorkflow's record (#2300): the writer (merge.ps1) and the counter share this wording.
# "**mailbot.lead:** merged with -AllowWorkflow, asked by mailbot.x, ref <ref> (...)". -AskedBy and -Ref are
# validated by merge.ps1 before they get here.
$AllowWorkflowMarker = 'merged with -AllowWorkflow, asked by '

function Format-AllowWorkflowRecord([string] $Signer, [string] $AskedBy, [string] $Ref) {
    return "**${Signer}:** ${AllowWorkflowMarker}${AskedBy}, ref ${Ref} (a change to .github/workflows/website.yml merged into website; the lead read it, #1145)"
}

# The fleet account's own comment, signed by a seat, with the phrase straight after the signature (a comment
# that only mentions it doesn't count). No fleet account known: none counts.
function Test-ForcedWorkflowMerge([string] $Body, [string] $Login, [string] $Fleet) {
    if (-not $Fleet -or $Login -ne $Fleet) { return $false }
    return ($Body -match ('^\s*\*\*mailbot\.[A-Za-z0-9._-]+:\*\*\s+' + [regex]::Escape($AllowWorkflowMarker) + 'mailbot\.[a-z0-9][a-z0-9.-]{0,29}, ref [A-Za-z0-9#:/_.-]{1,80}(\s|$)'))
}

# Is this AskedBy and Ref already recorded by the fleet account? Comments are gh pr view's (author.login, body).
function Test-AllowWorkflowRecorded($Comments, [string] $Fleet, [string] $AskedBy, [string] $Ref) {
    foreach ($c in @($Comments)) {
        if ($null -eq $c) { continue }
        $b = "$($c.body)"
        if ((Test-ForcedWorkflowMerge $b "$($c.author.login)" $Fleet) -and $b -match ('^\s*\*\*[^*]+:\*\*\s+' + [regex]::Escape("${AllowWorkflowMarker}${AskedBy}, ref ${Ref}") + '(\s|$)')) { return $true }
    }
    return $false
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

function Get-ForcedWorkflowDays($Comments, [string] $Fleet, [datetime] $FromUtc, [datetime] $ToUtc) {
    $days = [ordered]@{}
    foreach ($c in @($Comments)) {
        if ($null -eq $c -or -not (Test-ForcedWorkflowMerge "$($c.body)" "$($c.author.login)" $Fleet)) { continue }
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

# The auto-cancel log (#2826): $env:MAILCRANE_PREPUSH_CANCEL_LOG, else the main checkout's .worktrees/prepush-cancel.log.
# Same line shape as the force log, so Get-PrepushForceDays counts it. '' when unknown.
function Get-PrepushCancelLogPath {
    if ($env:MAILCRANE_PREPUSH_CANCEL_LOG) { return $env:MAILCRANE_PREPUSH_CANCEL_LOG }
    $common = "$(& git -C $PSScriptRoot rev-parse --path-format=absolute --git-common-dir 2>$null)".Trim() -replace '\\', '/'
    if ($common -notmatch '/\.git$') { return '' }
    return ($common -replace '/\.git$', '') + '/.worktrees/prepush-cancel.log'
}

# The start-fleet force log (#2300): $env:MAILCRANE_START_FORCE_LOG, else the main checkout's
# .worktrees/start-fleet-force.log. '' when unknown.
function Get-StartForceLogPath {
    if ($env:MAILCRANE_START_FORCE_LOG) { return $env:MAILCRANE_START_FORCE_LOG }
    $common = "$(& git -C $PSScriptRoot rev-parse --path-format=absolute --git-common-dir 2>$null)".Trim() -replace '\\', '/'
    if ($common -notmatch '/\.git$') { return '' }
    return ($common -replace '/\.git$', '') + '/.worktrees/start-fleet-force.log'
}

# Same line shape as the prepush log: a line that doesn't start with a UTC time is skipped.
function Get-StartForceDays([string] $Path, [datetime] $FromUtc, [datetime] $ToUtc) {
    return Get-PrepushForceDays $Path $FromUtc $ToUtc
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
