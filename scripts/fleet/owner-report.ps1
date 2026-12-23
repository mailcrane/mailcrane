<#
.SYNOPSIS
The owner report's figures and layout (#1070): the pure parts of `pr-sweep.ps1 -Report`, dot-sourced by it.

.DESCRIPTION
One report for the maintainer, on the tracker issue (#1069): headline, Needs you, Numbers with trends,
What changed for users, Problems, Next up. The script fills in every number and list; the lead writes
the headline, the user lines, the problems and next up, where the <!-- LEAD: ... --> placeholders are.

Each report ends with a hidden data comment (`<!-- report-data: {...} -->`) holding its window's end and
its numbers, so the next report reads its trends from there and never re-parses prose. Only a comment by
the fleet's account counts (rule 96: who wrote it, not what it says).

Everything here is pure, for owner-report.test.ps1; the live reads are in pr-sweep.ps1.
#>

. (Join-Path $PSScriptRoot 'ci-outcome.ps1')

$OwnerReportTitle = '**Mailcrane progress'
# Built from code points: Windows PowerShell reads a script without a BOM as ANSI, which would garble them.
$OwnerUp = [string][char]0x2191; $OwnerDown = [string][char]0x2193; $OwnerFlat = [string][char]0x2192
$OwnerOk = [char]::ConvertFromUtf32(0x2705); $OwnerWarn = [string][char]0x26A0 + [char]0xFE0F; $OwnerDot = [string][char]0x00B7
$OwnerDataPattern = '<!-- report-data: (\{.*?\}) -->'

# A timestamp from GitHub, in UTC, or $null.
function ConvertTo-OwnerUtc($Value) {
    if (-not $Value) { return $null }
    try { return ([datetime]$Value).ToUniversalTime() } catch { return $null }
}
function Format-OwnerTime([datetime] $T, [string] $Format = 'd MMM, HH:mm') {
    return $T.ToUniversalTime().ToString($Format, [Globalization.CultureInfo]::InvariantCulture)
}
function Get-LabelNames($Item) { return @($Item.labels | ForEach-Object { if ($_.name) { "$($_.name)" } else { "$_" } }) }

# G10: a title in plain words: no [M3-12] prefix, no conventional-commit type, no "(#n follow-up)" or "(#n)"
# tail, and no @mention that would notify anyone.
function ConvertTo-PlainTitle([string] $Title) {
    $t = "$Title" -replace '^\s*(\[[^\]]*\]\s*)+', ''
    $t = $t -replace '^(feat|fix|docs|chore|ci|test|refactor|perf|build|style|fleet|revert|deps)(\([^)]*\))?!?:\s*', ''
    $t = $t -replace '\s*\((#\d+[^)]*)\)\s*$', ''
    $t = $t -replace '\s*\((#\d+[^)]*)\)\s*$', ''
    # '<' as &lt;: a title's <pre>, <!-- or </details> would otherwise turn the rest of the report into markup.
    $t = ($t -replace '[\r\n]+', ' ' -replace '\|', '\|' -replace '@', "@$([char]0x200B)" -replace '<', '&lt;').Trim()
    if ($t.Length -gt 0) { $t = $t.Substring(0, 1).ToUpperInvariant() + $t.Substring(1) }
    return $t
}

# The previous report's data, from the newest comment by the fleet's account with a data comment, posted
# before $At. With $Edition 'daily', the newest daily one. $null when there's none.
function Get-PreviousReportData($Comments, [string] $Fleet, [datetime] $At, [string] $Edition = '') {
    $at = $At.ToUniversalTime()
    $found = @()
    foreach ($c in @($Comments)) {
        if (-not $c -or -not $Fleet -or "$($c.user.login)" -ne $Fleet) { continue }
        $t = ConvertTo-OwnerUtc $c.created_at
        if ($null -eq $t -or $t -ge $at) { continue }
        if ("$($c.body)" -notmatch $OwnerDataPattern) { continue }
        try { $d = $Matches[1] | ConvertFrom-Json } catch { continue }
        if ($Edition -and "$($d.edition)" -ne $Edition) { continue }
        $found += [pscustomobject]@{ At = $t; Data = $d }
    }
    if ($found.Count -eq 0) { return $null }
    return ($found | Sort-Object At | Select-Object -Last 1).Data
}

# G1: the window's start. Hourly: since the previous report's end (any edition), else an hour. Daily: the
# 24 hours that end at the most recent 07:00 UTC (Get-OwnerWindowEnd), so every daily covers the same span.
function Get-OwnerWindowEnd([string] $Edition, [datetime] $At) {
    $at = $At.ToUniversalTime()
    if ($Edition -ne 'daily') { return $at }
    $today7 = [datetime]::SpecifyKind($at.Date.AddHours(7), [DateTimeKind]::Utc)
    if ($at -ge $today7) { return $today7 } else { return $today7.AddDays(-1) }
}
# #2687: a daily report started before 07:00 UTC would report the previous day's window. True only for the daily
# edition, a UTC time before that UTC day's 07:00, with neither -AllowEarly nor -Since (a dry run over a chosen day).
function Test-OwnerDailyTooEarly([string] $Edition, [datetime] $At, [switch] $AllowEarly, [bool] $HasSince = $false) {
    if ($Edition -ne 'daily' -or $AllowEarly -or $HasSince) { return $false }
    $at = $At.ToUniversalTime()
    return ($at -lt [datetime]::SpecifyKind($at.Date.AddHours(7), [DateTimeKind]::Utc))
}
function Get-OwnerWindow([string] $Edition, [datetime] $At, $Previous) {
    $at = $At.ToUniversalTime()
    if ($Edition -eq 'daily') {
        $today7 = [datetime]::SpecifyKind($at.Date.AddHours(7), [DateTimeKind]::Utc)
        $last7 = if ($at -ge $today7) { $today7 } else { $today7.AddDays(-1) }
        return $last7.AddDays(-1)
    }
    if ($Previous -and $Previous.to) {
        $end = ConvertTo-OwnerUtc $Previous.to
        if ($null -ne $end -and $end -lt $at) { return $end }
    }
    return $at.AddHours(-1)
}

# G4: #917's two sections. A fleet line ("- [ ] #975 ...") whose issue or PR is closed or merged counts as
# done even when it isn't ticked, and is listed as a stale tick. $States: number -> { state, createdAt }.
# Maintainer lines (bold first) that aren't ticked are returned for Needs you.
function Get-AlphaTally([string] $Body, $States) {
    $t = [ordered]@{ FleetDone = 0; FleetAll = 0; MaintainerDone = 0; MaintainerAll = 0; StaleTicks = @(); MaintainerOpen = @() }
    foreach ($line in ("$Body" -split "`r?`n")) {
        if ($line -notmatch '^\s*[-*]\s+\[([ xX])\]\s+(.*)$') { continue }
        $ticked = $Matches[1] -ne ' '
        $text = $Matches[2]
        if ($text -match '^#(\d+)') {
            $n = $Matches[1]
            $t.FleetAll++
            $state = if ($States -and $States.PSObject.Properties[$n]) { "$($States.$n.state)" } else { '' }
            $closed = $state -in 'CLOSED', 'MERGED'
            if ($ticked -or $closed) { $t.FleetDone++ }
            if (-not $ticked -and $closed) { $t.StaleTicks += "#$n" }
        } elseif ($text -match '^\*\*') {
            $t.MaintainerAll++
            if ($ticked) { $t.MaintainerDone++; continue }
            $title = if ($text -match '^\*\*(.+?)\*\*') { $Matches[1].Trim().TrimEnd(':', '.') } else { $text }
            $title = $title -replace '^#\d+\s+', ''
            $ref = if ($text -match '#(\d+)') { $Matches[1] } else { '' }
            $since = if ($ref -and $States -and $States.PSObject.Properties[$ref]) { ConvertTo-OwnerUtc $States.$ref.createdAt } else { $null }
            # Its issue already closed or merged: done in fact, only the tick is missing, so it isn't asked of anyone.
            if ($ref -and $States -and $States.PSObject.Properties[$ref] -and "$($States.$ref.state)" -in 'CLOSED', 'MERGED') { continue }
            $t.MaintainerOpen += [pscustomobject]@{ Title = (ConvertTo-PlainTitle $title); Ref = $ref; Since = $since }
        }
    }
    return [pscustomobject]$t
}

# G3: bugs found, fixed and open, and the serious open ones: open and labelled data-loss, or security and
# bug. $Bugs: issues labelled bug (open ones, and those closed in the window); $DataLoss: open data-loss issues.
function Get-BugFigures($Bugs, $DataLoss, [datetime] $Since, [datetime] $At) {
    $in = { param($v) $x = ConvertTo-OwnerUtc $v; $null -ne $x -and $x -ge $Since -and $x -le $At }
    $bugs = @($Bugs | Where-Object { $_ } | Sort-Object { [int]$_.number } -Unique)
    $open = @($bugs | Where-Object { "$($_.state)" -eq 'OPEN' })
    $serious = @{}
    foreach ($b in $open) { $l = Get-LabelNames $b; if ('security' -in $l) { $serious[[int]$b.number] = $b } }
    foreach ($d in @($DataLoss | Where-Object { $_ -and "$($_.state)" -ne 'CLOSED' })) { $serious[[int]$d.number] = $d }
    return [pscustomobject]@{
        Found   = @($bugs | Where-Object { & $in $_.createdAt }).Count
        # Closed as completed; a duplicate or 'not planned' isn't a fix.
        Fixed   = @($bugs | Where-Object { "$($_.state)" -eq 'CLOSED' -and "$($_.stateReason)" -notin 'NOT_PLANNED', 'DUPLICATE' -and (& $in $_.closedAt) }).Count
        Open    = $open.Count
        Serious = @($serious.Values | Sort-Object { [int]$_.number })
    }
}

# G5: minutes from opened to merged, median and 90th percentile, over the window's merged fleet PRs.
function Get-MergeTimes($Merged) {
    $mins = @($Merged | Where-Object { $_ -and ('fleet' -in (Get-LabelNames $_)) } | ForEach-Object {
            $o = ConvertTo-OwnerUtc $_.createdAt; $m = ConvertTo-OwnerUtc $_.mergedAt
            if ($null -ne $o -and $null -ne $m -and $m -ge $o) { ($m - $o).TotalMinutes }
        } | Sort-Object)
    if ($mins.Count -eq 0) { return [pscustomobject]@{ Count = 0; Median = $null; P90 = $null } }
    $pick = { param([double] $q) $mins[[math]::Min($mins.Count - 1, [math]::Max(0, [int][math]::Ceiling($q * $mins.Count) - 1))] }
    $median = if ($mins.Count % 2 -eq 1) { $mins[($mins.Count - 1) / 2] } else { ($mins[$mins.Count / 2 - 1] + $mins[$mins.Count / 2]) / 2 }
    return [pscustomobject]@{ Count = $mins.Count; Median = [math]::Round($median); P90 = [math]::Round((& $pick 0.9)) }
}

# G6: CI runs finished in the window: passed / (passed + failed), and wasted = cancelled / finished. A run's
# outcome comes from its jobs when it has them (ci-outcome.ps1, #1119): a run fast-fail cancelled after a job
# failed is a failure, not waste.
function Get-PipelineFigures($Runs) {
    $done = @($Runs | Where-Object { $_ -and "$($_.status)" -eq 'completed' })
    $outcomes = @($done | ForEach-Object { Get-CiRunOutcome "$($_.conclusion)" $_.jobs })
    $passed = @($outcomes | Where-Object { $_ -eq 'success' }).Count
    $failed = @($outcomes | Where-Object { $_ -eq 'failure' }).Count
    $cancelled = @($outcomes | Where-Object { $_ -eq 'cancelled' }).Count
    $pass = if ($passed + $failed -gt 0) { [math]::Round(100.0 * $passed / ($passed + $failed)) } else { $null }
    $wasted = if ($done.Count -gt 0) { [math]::Round(100.0 * $cancelled / $done.Count) } else { $null }
    return [pscustomobject]@{ Passed = $passed; Failed = $failed; Cancelled = $cancelled; Finished = $done.Count; PassPct = $pass; WastedPct = $wasted }
}

# G9: Needs you, oldest first: #917's unticked maintainer lines and open needs-human issues. An item with
# no known start goes last. Each has a stable key, so the next report can tell what's new.
function Get-NeedsYou($MaintainerOpen, $NeedsHuman) {
    $items = @()
    foreach ($m in @($MaintainerOpen | Where-Object { $_ })) {
        $items += [pscustomobject]@{ Key = "917:$($m.Title)"; Title = $m.Title; Ref = $m.Ref; Since = $m.Since }
    }
    foreach ($h in @($NeedsHuman | Where-Object { $_ })) {
        if (@($items | Where-Object { $_.Ref -eq "$($h.number)" }).Count -gt 0) { continue }
        $items += [pscustomobject]@{ Key = "#$($h.number)"; Title = (ConvertTo-PlainTitle $h.title); Ref = "$($h.number)"; Since = (ConvertTo-OwnerUtc $h.createdAt) }
    }
    $dated = @($items | Where-Object { $null -ne $_.Since } | Sort-Object Since)
    $undated = @($items | Where-Object { $null -eq $_.Since })
    return , @($dated + $undated)
}

# G2: the arrow against the previous figure, and the target mark.
function Format-Trend($Now, $Before) {
    if ($null -eq $Now -or $null -eq $Before -or "$Before" -eq '') { return '' }
    if ([double]$Now -gt [double]$Before) { return " $OwnerUp" }
    if ([double]$Now -lt [double]$Before) { return " $OwnerDown" }
    return " $OwnerFlat"
}
function Format-Target([bool] $Ok) { if ($Ok) { return " $OwnerOk" } else { return " $OwnerWarn" } }

# G11: whether there's anything to post: a merge, a new bug, a new serious bug, or a new Needs you item
# since the previous report.
function Test-OwnerNews($Figures, $Previous) {
    if ($Figures.Merged -gt 0 -or $Figures.Bugs.Found -gt 0) { return $true }
    $before = if ($Previous) { @($Previous.serious) } else { @() }
    if (@($Figures.Bugs.Serious | Where-Object { [int]$_.number -notin $before }).Count -gt 0) { return $true }
    $known = if ($Previous) { @($Previous.needs) } else { @() }
    if (@($Figures.NeedsYou | Where-Object { $_.Key -notin $known }).Count -gt 0) { return $true }
    return $false
}

# The report, as lines. $Figures: Merged, MergedList, Alpha, Bugs, Times, Pipeline, Busy, Helpers, DiskGB,
# NeedsYou, and optionally EscapeQa and EscapePrepush; $Previous: the previous report's data (or $null).
function Format-OwnerReport([string] $Edition, [datetime] $Since, [datetime] $At, $Figures, $Previous) {
    $at = $At.ToUniversalTime()
    $p = if ($Previous) { $Previous } else { [pscustomobject]@{} }
    $f = $Figures
    $out = [System.Collections.Generic.List[string]]::new()
    $out.Add("$OwnerReportTitle, $(Format-OwnerTime $at) UTC ($Edition edition)**")
    $out.Add('')
    $out.Add('<!-- LEAD: headline (at most 3 lines, the most important thing first) -->')
    $out.Add('')
    $out.Add('**Needs you** (oldest first)')
    if (@($f.NeedsYou).Count -eq 0) { $out.Add('Nothing needs you.') } else {
        $i = 0
        foreach ($n in $f.NeedsYou) {
            $i++
            $ref = if ($n.Ref) { " (#$($n.Ref))" } else { '' }
            $wait = if ($null -ne $n.Since) { " Waiting since $(Format-OwnerTime $n.Since 'd MMM')." } else { '' }
            $out.Add("$i. **$($n.Title)**$ref.$wait <!-- LEAD: what it takes -->")
        }
    }
    $out.Add('<!-- LEAD: open decision cards from Synapse (no script reads the bus) -->')
    $out.Add('')
    $vs = if ($Edition -eq 'daily') { 'against yesterday' } else { 'against the last report' }
    $span = if ($Since.ToUniversalTime().Date -eq $at.Date) { "$(Format-OwnerTime $Since 'HH:mm')-$(Format-OwnerTime $at 'HH:mm')" } else { "$(Format-OwnerTime $Since 'd MMM HH:mm') to $(Format-OwnerTime $at 'd MMM HH:mm')" }
    $out.Add("**Numbers** ($span UTC; $OwnerUp$OwnerDown $vs)")
    $a = $f.Alpha
    $stale = if (@($a.StaleTicks).Count -gt 0) { " (stale ticks on #917: $(@($a.StaleTicks) -join ', '))" } else { '' }
    $out.Add("- Alpha: **fleet $($a.FleetDone) of $($a.FleetAll) done**$(Format-Trend $a.FleetDone $p.fleetDone)$stale $OwnerDot **you: $($a.MaintainerDone) of $($a.MaintainerAll)**$(Format-Trend $a.MaintainerDone $p.youDone)")
    $time = if ($null -ne $f.Times.Median) { " $OwnerDot typically **$($f.Times.Median) min** from opened to merged$(Format-Trend $f.Times.Median $p.medianMin) (90% within $($f.Times.P90) min)" } else { '' }
    $out.Add("- Changes merged: **$($f.Merged)**$(Format-Trend $f.Merged $p.merged)$time")
    $b = $f.Bugs
    $names = if (@($b.Serious).Count -gt 0) { ': ' + (@($b.Serious | ForEach-Object { "#$($_.number) $(ConvertTo-PlainTitle $_.title)" }) -join '; ') } else { '' }
    $out.Add("- Bugs: **$($b.Found) found, $($b.Fixed) fixed, $($b.Open) open**$(Format-Trend $b.Open $p.bugsOpen) $OwnerDot **serious open: $(@($b.Serious).Count)**$(Format-Target (@($b.Serious).Count -eq 0))$names")
    $pl = $f.Pipeline
    if ($null -ne $pl.PassPct) {
        $out.Add("- Test runs passed: **$($pl.PassPct)%**$(Format-Trend $pl.PassPct $p.passPct)$(Format-Target ($pl.PassPct -ge 95)) $OwnerDot wasted runs: **$($pl.WastedPct)%**$(Format-Trend $pl.WastedPct $p.wastedPct)$(Format-Target ($pl.WastedPct -lt 10)) ($($pl.Cancelled) cancelled of $($pl.Finished)$(if ($f.PSObject.Properties['PipelineNote'] -and $f.PipelineNote) { "; $($f.PipelineNote)" }))")
    } else {
        $out.Add('- Test runs: none finished in this window.')
    }
    if ($null -ne $f.Busy) { $out.Add("- Helpers: **$($f.Busy) of $($f.Helpers) busy**") }
    if ($null -ne $f.DiskGB) { $out.Add("- Computer: **$([math]::Round($f.DiskGB)) GB free**$(Format-Target ($f.DiskGB -ge 20))") }
    # #2291: the escape hatches, shown only when one was used today (UTC): EscapeQa (qa-pass -Force verdicts)
    # and EscapePrepush (lines in the force log). Figures without them show nothing.
    $escQa = if ($f.PSObject.Properties['EscapeQa']) { [int]$f.EscapeQa } else { 0 }
    $escPush = if ($f.PSObject.Properties['EscapePrepush']) { [int]$f.EscapePrepush } else { 0 }
    # #2300: merge -AllowWorkflow (EscapeWorkflow) and start-fleet -Force (EscapeStart).
    $escWf = if ($f.PSObject.Properties['EscapeWorkflow']) { [int]$f.EscapeWorkflow } else { 0 }
    $escStart = if ($f.PSObject.Properties['EscapeStart']) { [int]$f.EscapeStart } else { 0 }
    if ($escQa + $escPush + $escWf + $escStart -gt 0) {
        $out.Add("- escape hatches: $escQa qa-pass -Force, $escPush prepush force$(if ($escWf + $escStart -gt 0) { ", $escWf merge -AllowWorkflow, $escStart start-fleet -Force" }) today")
    }
    $out.Add('')
    $out.Add('**What changed for users**')
    $out.Add('<!-- LEAD: users (what someone using the app would notice, in their words) -->')
    if (@($f.MergedList).Count -gt 0) {
        $out.Add('<details><summary>Merged in this window, for the lead</summary>')
        $out.Add('')
        foreach ($m in @($f.MergedList)) { $out.Add("- #$($m.number) $(ConvertTo-PlainTitle $m.title)") }
        $out.Add('</details>')
    }
    $out.Add('')
    $out.Add('**Problems**')
    $out.Add('<!-- LEAD: problems (what went wrong, the effect, what we did) -->')
    $out.Add('')
    $out.Add('**Next up**')
    $out.Add('<!-- LEAD: next up (3 to 5 things, in plain words) -->')
    $out.Add('')
    $data = [ordered]@{
        edition = $Edition; to = (Format-OwnerTime $at "yyyy-MM-dd'T'HH:mm:ss'Z'")
        merged = $f.Merged; medianMin = $f.Times.Median; bugsOpen = $b.Open; bugsFound = $b.Found; bugsFixed = $b.Fixed
        serious = @($b.Serious | ForEach-Object { [int]$_.number }); passPct = $pl.PassPct; wastedPct = $pl.WastedPct
        fleetDone = $a.FleetDone; youDone = $a.MaintainerDone; needs = @($f.NeedsYou | ForEach-Object { $_.Key })
    }
    # '>' as \u003e, so a title holding '-->' can't close the comment early (it stays valid JSON).
    $json = ($data | ConvertTo-Json -Compress -Depth 4) -replace '>', '\u003e'
    $out.Add("<!-- report-data: $json -->")
    return , $out.ToArray()
}

# The report for Discord (#1271): the report's lines without the hidden data comment, in messages of at most
# $Max characters (Discord's limit is 2,000). It breaks between blocks (blank-line groups: a heading stays with its
# lines); a block longer than $Max breaks between lines, never leaving a lone **heading** at the end of a message,
# and a single line longer than $Max is cut. Returns the messages, and the data comment on its own for #1069.
# Discord shows HTML as literal text, so the Discord text has none: the lead's `<!-- LEAD: ... -->` placeholders become
# `[LEAD: ... (at most N characters)]` fill-ins, and the GitHub-only `<details>` list of merged changes leaves the
# messages and comes back as Merged (for the lead, who needs it to write the users' part; not posted). The split
# measures each fill-in at its budget N, not at the placeholder's own length, so a message whose fill-ins are all
# filled up to their budgets is still at most $Max characters. A fill-in longer than its budget can overflow.
$OwnerLeadBudgets = [ordered]@{ headline = 400; what = 120; open = 300; users = 600; problems = 500; next = 400 }
function Split-OwnerReport($Lines, [int] $Max = 2000) {
    $data = @($Lines | Where-Object { "$_" -match '^<!-- report-data: ' })
    $merged = [System.Collections.Generic.List[string]]::new()
    $body = [System.Collections.Generic.List[string]]::new()
    $inDetails = $false
    foreach ($l in @($Lines | Where-Object { "$_" -notmatch '^<!-- report-data: ' })) {
        if ("$l" -match '^<details>') { $inDetails = $true; continue }
        if ("$l" -match '^</details>') { $inDetails = $false; continue }
        if ($inDetails) { if ("$l".Trim() -ne '') { $merged.Add("$l") }; continue }
        $body.Add("$l")
    }
    # Fill-ins: measured as a run of one private-use character per budget character, put back after the split.
    $fills = @{}
    $body = @($body | ForEach-Object {
        [regex]::Replace("$_", '<!-- LEAD: (.*?) -->', {
            param($m)
            $text = $m.Groups[1].Value
            $kind = ($text -split '[ :(]')[0]
            $budget = if ($OwnerLeadBudgets.Contains($kind)) { [int]$OwnerLeadBudgets[$kind] } else { 300 }
            $mark = [string][char](0xE000 + $fills.Count)
            $fills[$mark] = "[LEAD: $text, at most $budget characters]"
            $mark * $budget
        })
    })
    $blocks = [System.Collections.Generic.List[string[]]]::new()
    $cur = [System.Collections.Generic.List[string]]::new()
    foreach ($l in $body) {
        if ("$l".Trim() -eq '') { if ($cur.Count -gt 0) { $blocks.Add($cur.ToArray()); $cur = [System.Collections.Generic.List[string]]::new() } } else { $cur.Add("$l") }
    }
    if ($cur.Count -gt 0) { $blocks.Add($cur.ToArray()) }
    $isHeading = { param($t) $t -match '^(\*\*[^*]+\*\*|#{1,6} .*)$' }
    # Split one oversized block into pieces of at most $Max.
    $pieces = [System.Collections.Generic.List[string]]::new()
    foreach ($b in $blocks) {
        $text = $b -join "`n"
        if ($text.Length -le $Max) { $pieces.Add($text); continue }
        $acc = [System.Collections.Generic.List[string]]::new()
        $flush = {
            param([int] $NextLen)
            # A lone heading at the end moves to the next piece, if it fits there with the next line.
            $carry = $null
            if ($acc.Count -gt 1 -and (& $isHeading $acc[$acc.Count - 1]) -and $acc[$acc.Count - 1].Length + 1 + $NextLen -le $Max) { $carry = $acc[$acc.Count - 1]; $acc.RemoveAt($acc.Count - 1) }
            if ($acc.Count -gt 0) { $pieces.Add($acc -join "`n") }
            $acc.Clear()
            if ($null -ne $carry) { $acc.Add($carry) }
        }
        foreach ($l in $b) {
            $rest = $l
            while ($rest.Length -gt $Max) {
                if ($acc.Count -gt 0) { & $flush $Max }
                $cut = $Max
                # Not between the halves of a surrogate pair (an emoji).
                if ([char]::IsHighSurrogate($rest[$cut - 1])) { $cut-- }
                $pieces.Add($rest.Substring(0, $cut)); $rest = $rest.Substring($cut)
            }
            if ((($acc + $rest) -join "`n").Length -gt $Max) { & $flush $rest.Length }
            $acc.Add($rest)
        }
        if ($acc.Count -gt 0) { $pieces.Add($acc -join "`n") }
    }
    $parts = [System.Collections.Generic.List[string]]::new()
    $msg = ''
    foreach ($pc in $pieces) {
        if ($msg -eq '') { $msg = $pc }
        elseif (($msg + "`n`n" + $pc).Length -le $Max) { $msg = $msg + "`n`n" + $pc }
        else { $parts.Add($msg); $msg = $pc }
    }
    if ($msg -ne '') { $parts.Add($msg) }
    $final = @($parts | ForEach-Object { $t = $_; foreach ($k in $fills.Keys) { $t = [regex]::Replace($t, "$([regex]::Escape($k))+", { param($m) $fills[$k] }) }; $t })
    return [pscustomobject]@{ Parts = $final; Data = ($data -join "`n"); Merged = ($merged -join "`n") }
}
