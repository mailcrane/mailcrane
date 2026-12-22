<#
.SYNOPSIS
Tests owner-report.ps1 (#1070): each figure, G1 to G11, against a small fixture, and the layout.
#>
$failed = 0
function Check([bool] $Ok, [string] $What) { if (-not $Ok) { Write-Host "FAIL: $What" -ForegroundColor Red; $script:failed++ } }
. (Join-Path $PSScriptRoot 'owner-report.ps1')

$at = [datetime]::SpecifyKind([datetime]'2026-11-29T21:20:00', 'Utc')
$fleet = 'mailbot-fleet'
function Lbl([string[]] $Names) { return @($Names | ForEach-Object { [pscustomobject]@{ name = $_ } }) }

# G10: plain titles.
Check ((ConvertTo-PlainTitle '[M3-12] feat(core): remote images for trusted senders (#555 part A)') -eq 'Remote images for trusted senders') "G10: prefix, type and (#n ...) tail stripped (got '$(ConvertTo-PlainTitle '[M3-12] feat(core): remote images for trusted senders (#555 part A)')')"
Check ((ConvertTo-PlainTitle 'fix: unsubscribe draft (#1057 follow-up)') -eq 'Unsubscribe draft') "G10: a follow-up tail is stripped"
Check ((ConvertTo-PlainTitle 'ping @someone') -notmatch '@s') "G10: an @mention can't notify"

# G2 + G1: the previous report's data, and the window.
$data1 = '<!-- report-data: {"edition":"hourly","to":"2026-11-29T20:15:00Z","merged":4,"medianMin":50,"bugsOpen":12,"serious":[],"passPct":97,"wastedPct":20,"fleetDone":10,"youDone":0,"needs":["917:Add the release signing key"]} -->'
$data0 = '<!-- report-data: {"edition":"daily","to":"2026-11-29T07:00:00Z","merged":96,"medianMin":53,"bugsOpen":15,"serious":[],"passPct":96,"wastedPct":5,"fleetDone":9,"youDone":0,"needs":[]} -->'
$comments = @(
    [pscustomobject]@{ user = @{ login = $fleet }; created_at = '2026-11-29T07:02:00Z'; body = "**Mailcrane progress ...`n$data0" },
    [pscustomobject]@{ user = @{ login = $fleet }; created_at = '2026-11-29T20:16:00Z'; body = "**Mailcrane progress ...`n$data1" },
    [pscustomobject]@{ user = @{ login = 'someone-else' }; created_at = '2026-11-29T21:00:00Z'; body = '<!-- report-data: {"edition":"hourly","to":"2026-11-29T21:00:00Z","merged":999} -->' },
    [pscustomobject]@{ user = @{ login = $fleet }; created_at = '2026-11-29T22:00:00Z'; body = '<!-- report-data: {"edition":"hourly","to":"2026-11-29T22:00:00Z","merged":1} -->' })
$prev = Get-PreviousReportData $comments $fleet $at
Check ($prev -and $prev.merged -eq 4) "G2: the newest fleet report before now is read; another account's and a later one are ignored (got merged=$($prev.merged))"
$prevDaily = Get-PreviousReportData $comments $fleet $at 'daily'
Check ($prevDaily -and $prevDaily.merged -eq 96) "G2: the daily edition compares with the previous daily one"
$since = Get-OwnerWindow 'hourly' $at $prev
Check ($since -eq [datetime]::SpecifyKind([datetime]'2026-11-29T20:15:00', 'Utc')) "G1: hourly starts at the previous report's end (got $since)"
Check ((Get-OwnerWindow 'hourly' $at $null) -eq $at.AddHours(-1)) "G1: with no report, an hour"
Check ((Get-OwnerWindow 'daily' $at $prev) -eq [datetime]::SpecifyKind([datetime]'2026-11-28T07:00:00', 'Utc')) "G1: daily at 21:20 starts at 07:00 the day before"
Check ((Get-OwnerWindow 'daily' ([datetime]::SpecifyKind([datetime]'2026-11-29T06:00:00', 'Utc')) $null) -eq [datetime]::SpecifyKind([datetime]'2026-11-27T07:00:00', 'Utc')) "G1: daily before 07:00 starts 07:00 two days back"

# G4: #917, corrected for closed issues.
$body = @"
## Fleet
- [x] #989 Undo send keeps attachments
- [ ] #975 attachments lost on Undo
- [ ] #1000 phones refuse test updates
- [ ] #1073 releasing docs
## You
- [ ] **Add the release signing key** (#70): about an hour
- [x] **Approve the privacy policy** (#75)
- [ ] **Google sign-in client**: after the key
"@
$states = [pscustomobject]@{
    '975' = [pscustomobject]@{ state = 'CLOSED'; createdAt = '2026-11-28T10:00:00Z' }
    '1000' = [pscustomobject]@{ state = 'MERGED'; createdAt = '2026-11-28T11:00:00Z' }
    '1073' = [pscustomobject]@{ state = 'OPEN'; createdAt = '2026-11-29T20:00:00Z' }
    '70' = [pscustomobject]@{ state = 'OPEN'; createdAt = '2026-11-24T09:00:00Z' } }
$alpha = Get-AlphaTally $body $states
Check ($alpha.FleetDone -eq 3 -and $alpha.FleetAll -eq 4) "G4: closed #975 and merged #1000 count as done (got $($alpha.FleetDone) of $($alpha.FleetAll))"
Check ((@($alpha.StaleTicks) -join ',') -eq '#975,#1000') "G4: the stale ticks are named (got $(@($alpha.StaleTicks) -join ','))"
Check ($alpha.MaintainerDone -eq 1 -and $alpha.MaintainerAll -eq 3 -and @($alpha.MaintainerOpen).Count -eq 2) "G4: the maintainer's section is counted apart (got $($alpha.MaintainerDone) of $($alpha.MaintainerAll))"

# G3: bugs.
$since2 = [datetime]::SpecifyKind([datetime]'2026-11-29T20:15:00', 'Utc')
$bugs = @(
    [pscustomobject]@{ number = 1; title = 'old open'; state = 'OPEN'; createdAt = '2026-11-20T00:00:00Z'; closedAt = $null; labels = (Lbl 'bug') },
    [pscustomobject]@{ number = 2; title = 'new open'; state = 'OPEN'; createdAt = '2026-11-29T20:30:00Z'; closedAt = $null; labels = (Lbl 'bug') },
    [pscustomobject]@{ number = 3; title = 'fixed now'; state = 'CLOSED'; createdAt = '2026-11-25T00:00:00Z'; closedAt = '2026-11-29T21:00:00Z'; labels = (Lbl 'bug') },
    [pscustomobject]@{ number = 4; title = 'open security area'; state = 'OPEN'; createdAt = '2026-11-21T00:00:00Z'; closedAt = $null; labels = (Lbl 'bug', 'security') },
    [pscustomobject]@{ number = 5; title = 'found and fixed'; state = 'CLOSED'; createdAt = '2026-11-29T20:20:00Z'; closedAt = '2026-11-29T20:50:00Z'; labels = (Lbl 'bug') })
$dataLoss = @([pscustomobject]@{ number = 6; title = 'drafts lost'; state = 'OPEN'; createdAt = '2026-11-29T19:00:00Z'; labels = (Lbl 'data-loss') })
$bf = Get-BugFigures $bugs $dataLoss $since2 $at
Check ($bf.Found -eq 2 -and $bf.Fixed -eq 2 -and $bf.Open -eq 3) "G3: found 2, fixed 2, open 3 (got $($bf.Found), $($bf.Fixed), $($bf.Open))"
Check ((@($bf.Serious | ForEach-Object { $_.number }) -join ',') -eq '4,6') "G3: serious = open security bugs and open data-loss (got $(@($bf.Serious | ForEach-Object { $_.number }) -join ','))"

# G5: merge times over fleet PRs.
$merged = @(
    [pscustomobject]@{ number = 10; title = 'a'; createdAt = '2026-11-29T20:00:00Z'; mergedAt = '2026-11-29T20:30:00Z'; labels = (Lbl 'fleet') },
    [pscustomobject]@{ number = 11; title = 'b'; createdAt = '2026-11-29T19:00:00Z'; mergedAt = '2026-11-29T20:40:00Z'; labels = (Lbl 'fleet') },
    [pscustomobject]@{ number = 12; title = 'c'; createdAt = '2026-11-29T20:30:00Z'; mergedAt = '2026-11-29T20:50:00Z'; labels = (Lbl 'fleet') },
    [pscustomobject]@{ number = 13; title = 'renovate'; createdAt = '2026-11-01T00:00:00Z'; mergedAt = '2026-11-29T21:00:00Z'; labels = (Lbl 'dependencies') })
$mt = Get-MergeTimes $merged
Check ($mt.Count -eq 3 -and $mt.Median -eq 30 -and $mt.P90 -eq 100) "G5: median 30 and p90 100 over the 3 fleet PRs (got $($mt.Count), $($mt.Median), $($mt.P90))"

# G6: pipeline.
$runs = @(
    @{ status = 'completed'; conclusion = 'success' }, @{ status = 'completed'; conclusion = 'success' }, @{ status = 'completed'; conclusion = 'success' },
    @{ status = 'completed'; conclusion = 'failure' }, @{ status = 'completed'; conclusion = 'cancelled' }, @{ status = 'in_progress'; conclusion = $null }) |
    ForEach-Object { [pscustomobject]$_ }
$pl = Get-PipelineFigures $runs
Check ($pl.PassPct -eq 75 -and $pl.WastedPct -eq 20 -and $pl.Finished -eq 5) "G6: passed 75%, wasted 20% of 5 finished (got $($pl.PassPct), $($pl.WastedPct), $($pl.Finished))"

# G9: Needs you, oldest first.
$needsHuman = @(
    [pscustomobject]@{ number = 474; title = 'fleet: post the unattended test result'; createdAt = '2026-11-29T22:00:00Z' },
    [pscustomobject]@{ number = 70; title = 'signing key'; createdAt = '2026-11-24T09:00:00Z' })
$needs = Get-NeedsYou $alpha.MaintainerOpen $needsHuman
Check ((@($needs | ForEach-Object { $_.Key }) -join '|') -eq '917:Add the release signing key|#474|917:Google sign-in client') "G9: oldest first, #70 not listed twice, the undated item last (got $(@($needs | ForEach-Object { $_.Key }) -join '|'))"

# G11: news.
$fig = [pscustomobject]@{ Merged = 0; MergedList = @(); Alpha = $alpha; Bugs = [pscustomobject]@{ Found = 0; Fixed = 0; Open = 3; Serious = @() }; Times = $mt; Pipeline = $pl; Busy = 6; Helpers = 8; DiskGB = 76.4; NeedsYou = @($needs | Where-Object { $_.Key -eq '917:Add the release signing key' }) }
Check (-not (Test-OwnerNews $fig $prev)) "G11: no merge, no new bug, nothing new needing you: nothing to post"
$fig.Merged = 1
Check (Test-OwnerNews $fig $prev) "G11: a merge is news"
$fig.Merged = 0
$fig.NeedsYou = $needs
Check (Test-OwnerNews $fig $prev) "G11: a new Needs you item is news"

# The layout, and G7, G8 and the data comment.
$fig = [pscustomobject]@{ Merged = 3; MergedList = @($merged[0..2]); Alpha = $alpha; Bugs = $bf; Times = $mt; Pipeline = $pl; Busy = 6; Helpers = 8; DiskGB = 76.4; NeedsYou = $needs }
$lines = Format-OwnerReport 'hourly' $since2 $at $fig $prev
$text = $lines -join "`n"
Check ($lines[0] -eq '**Mailcrane progress, 29 Nov, 21:20 UTC (hourly edition)**') "the title line (got '$($lines[0])')"
$order = @('LEAD: headline', '**Needs you**', '**Numbers**', '**What changed for users**', '**Problems**', '**Next up**', '<!-- report-data:') | ForEach-Object { $text.IndexOf($_) }
Check (($order | Where-Object { $_ -lt 0 }).Count -eq 0 -and (($order -join ',') -eq (($order | Sort-Object) -join ','))) "the sections come in the design's order (at $($order -join ','))"
Check ($text -match "1\. \*\*Add the release signing key\*\* \(#70\)\. Waiting since 24 Nov\.") "Needs you: the oldest item first, with its link and since when"
Check ($text -match "fleet 3 of 4 done\*\* $OwnerDown \(stale ticks on #917: #975, #1000\)") "Numbers: the alpha tally with its trend and the stale ticks"
Check ($text -match "Changes merged: \*\*3\*\* $OwnerDown" -and $text -match "typically \*\*30 min\*\* from opened to merged $OwnerDown") "Numbers: merged and the median, with arrows against the last report"
Check ($text -match "serious open: 2\*\* $([regex]::Escape($OwnerWarn)): #4 Open security area; #6 Drafts lost") "Numbers: serious open bugs are named, with a warning"
Check ($text -match "Test runs passed: \*\*75%\*\* $OwnerDown $([regex]::Escape($OwnerWarn))" -and $text -match "wasted runs: \*\*20%\*\* $OwnerFlat") "Numbers: the pass rate and wasted runs with their targets"
Check ($text -match 'Helpers: \*\*6 of 8 busy\*\*' -and $text -match "Computer: \*\*76 GB free\*\* $OwnerOk") "Numbers: helpers (G7) and disk (G8)"
Check ($text -match '- #10 A' -and $text -match 'Merged in this window') "the merged list is there for the lead"
$m = [regex]::Match($text, '<!-- report-data: (\{.*\}) -->')
$d = if ($m.Success) { $m.Groups[1].Value | ConvertFrom-Json } else { $null }
Check ($d -and $d.to -eq '2026-11-29T21:20:00Z' -and $d.merged -eq 3 -and $d.bugsOpen -eq 3 -and (@($d.serious) -join ',') -eq '4,6' -and @($d.needs).Count -eq 3) "the data comment holds the numbers for the next report's trends"
$again = Get-PreviousReportData @([pscustomobject]@{ user = @{ login = $fleet }; created_at = '2026-11-29T21:21:00Z'; body = $text }) $fleet $at.AddHours(1)
Check ($again -and $again.merged -eq 3) "a report's own data comment is read back by the next one"
$noDisk = $fig.PSObject.Copy(); $noDisk.DiskGB = $null
Check (((Format-OwnerReport 'hourly' $since2 $at $noDisk $prev) -join "`n") -notmatch 'Computer:') "G8: no disk line when it isn't measured (not on the fleet machine)"

# Self-review fixes: the repo's own prefix; duplicates aren't fixes; a title with '-->' can't break the data
# comment; an hourly report's trends compare with the last hourly, not a daily.
Check ((ConvertTo-PlainTitle 'fleet: prepush refuses a push (#1051)') -eq 'Prepush refuses a push') "G10: the repo's own fleet: prefix is stripped"
$dup = @([pscustomobject]@{ number = 7; title = 'dup'; state = 'CLOSED'; stateReason = 'DUPLICATE'; createdAt = '2026-11-01T00:00:00Z'; closedAt = '2026-11-29T21:00:00Z'; labels = (Lbl 'bug') },
    [pscustomobject]@{ number = 8; title = 'done'; state = 'CLOSED'; stateReason = 'COMPLETED'; createdAt = '2026-11-01T00:00:00Z'; closedAt = '2026-11-29T21:00:00Z'; labels = (Lbl 'bug') })
Check ((Get-BugFigures $dup @() $since2 $at).Fixed -eq 1) "G3: a bug closed as a duplicate isn't counted as fixed"
$arrowFig = $fig.PSObject.Copy()
$arrowFig.NeedsYou = @([pscustomobject]@{ Key = '917:Decide A --> B'; Title = 'Decide A --> B'; Ref = ''; Since = $null })
$arrowText = (Format-OwnerReport 'hourly' $since2 $at $arrowFig $prev) -join "`n"
$back = Get-PreviousReportData @([pscustomobject]@{ user = @{ login = $fleet }; created_at = '2026-11-29T21:21:00Z'; body = $arrowText }) $fleet $at.AddHours(1)
Check ($back -and (@($back.needs) -contains '917:Decide A --> B') -and ([regex]::Matches($arrowText, '-->').Count -eq ([regex]::Matches($arrowText, '<!--').Count + 1))) "a title with '-->' stays inside the data comment and reads back"
$mixed = @($comments[1], [pscustomobject]@{ user = @{ login = $fleet }; created_at = '2026-11-29T21:00:00Z'; body = '<!-- report-data: {"edition":"daily","to":"2026-11-29T21:00:00Z","merged":96} -->' })
Check ((Get-PreviousReportData $mixed $fleet $at 'hourly').merged -eq 4 -and (Get-PreviousReportData $mixed $fleet $at).merged -eq 96) "trends compare with the last report of the same edition; the window with the last of either"

# Review round 1 on #1102: HTML in a title; the daily window's end; a closed maintainer item.
$html = ConvertTo-PlainTitle 'fix(ui): a <br> in the quote and a <pre> keeps its lines (#460)'
Check ($html -eq 'A &lt;br> in the quote and a &lt;pre> keeps its lines' -and $html -notmatch '<') "G10: '<' is escaped, so HTML in a title stays text (got '$html')"
Check ((Get-OwnerWindowEnd 'daily' $at) -eq [datetime]::SpecifyKind([datetime]'2026-11-29T07:00:00', 'Utc') -and (Get-OwnerWindowEnd 'hourly' $at) -eq $at) "G1: a daily window ends at the latest 07:00, so it's always 24 hours; an hourly ends now"
# #2687: the daily edition refuses before 07:00 UTC unless -AllowEarly or -Since.
$utcAt = { param([string] $T) [datetime]::Parse($T, [Globalization.CultureInfo]::InvariantCulture, [Globalization.DateTimeStyles]::AssumeUniversal -bor [Globalization.DateTimeStyles]::AdjustToUniversal) }
Check (Test-OwnerDailyTooEarly 'daily' (& $utcAt '2026-12-22T06:59:59.999')) "#2687: 06:59:59.999 is too early for daily"
Check (-not (Test-OwnerDailyTooEarly 'daily' (& $utcAt '2026-12-22T07:00:00'))) "#2687: exactly 07:00 is not too early"
Check (Test-OwnerDailyTooEarly 'daily' (& $utcAt '2026-12-22T00:00:00')) "#2687: midnight is too early for daily"
Check (-not (Test-OwnerDailyTooEarly 'daily' (& $utcAt '2026-12-22T23:59:59'))) "#2687: late evening is not too early"
Check (-not (Test-OwnerDailyTooEarly 'hourly' (& $utcAt '2026-12-22T03:00:00'))) "#2687: hourly is never too early"
Check (-not (Test-OwnerDailyTooEarly 'daily' (& $utcAt '2026-12-22T03:00:00') -AllowEarly)) "#2687: -AllowEarly lets a daily run early"
Check (-not (Test-OwnerDailyTooEarly 'daily' (& $utcAt '2026-12-22T03:00:00') -HasSince $true)) "#2687: -Since lets a daily run early"
Check (-not (Test-OwnerDailyTooEarly 'daily' (& $utcAt '2026-12-22T03:00:00') -AllowEarly -HasSince $true)) "#2687: both together run"
Check (Test-OwnerDailyTooEarly 'daily' ([datetime]'2026-12-22T08:30:00+02:00')) "#2687: an offset time (06:30 UTC) is judged in UTC"
$unspec = [datetime]::SpecifyKind([datetime]'2026-12-22T06:30:00', 'Unspecified')
$expectEarly = $unspec.ToUniversalTime() -lt [datetime]::SpecifyKind($unspec.ToUniversalTime().Date.AddHours(7), 'Utc')
Check ((Test-OwnerDailyTooEarly 'daily' $unspec) -eq $expectEarly) "#2687: an Unspecified kind is read as local time, like the other windows"
$closedStates = [pscustomobject]@{ '70' = [pscustomobject]@{ state = 'CLOSED'; createdAt = '2026-11-24T09:00:00Z' } }
$closedAlpha = Get-AlphaTally "- [ ] **Add the release signing key** (#70)`n- [ ] **Google sign-in client**" $closedStates
Check ((@($closedAlpha.MaintainerOpen | ForEach-Object { $_.Title }) -join '|') -eq 'Google sign-in client') "G9: a maintainer line whose issue is closed isn't listed under Needs you"

# #1119: a run fast-fail cancelled after a job failed is a failure, not waste; cancelled with nothing failed is waste.
$jobRuns = @(
    [pscustomobject]@{ status = 'completed'; conclusion = 'success' },
    [pscustomobject]@{ status = 'completed'; conclusion = 'cancelled'; jobs = @([pscustomobject]@{ name = 'android-test'; conclusion = 'failure' }, [pscustomobject]@{ name = 'lint'; conclusion = 'cancelled' }, [pscustomobject]@{ name = 'ci-ok'; conclusion = 'cancelled' }) },
    [pscustomobject]@{ status = 'completed'; conclusion = 'cancelled'; jobs = @([pscustomobject]@{ name = 'lint'; conclusion = 'cancelled' }, [pscustomobject]@{ name = 'ci-ok'; conclusion = 'cancelled' }) })
$jp = Get-PipelineFigures $jobRuns
Check ($jp.Passed -eq 1 -and $jp.Failed -eq 1 -and $jp.Cancelled -eq 1 -and $jp.PassPct -eq 50) "G6 (#1119): a fast-fail-cancelled run with a failed job counts as failed, a plain cancel as wasted (got $($jp.Passed)/$($jp.Failed)/$($jp.Cancelled), $($jp.PassPct)%)"

Check ((Get-CiRunOutcome 'cancelled' @([pscustomobject]@{ name = 'label'; conclusion = 'failure' }, [pscustomobject]@{ name = 'ci-ok'; conclusion = 'cancelled' })) -eq 'cancelled') "#1119: a failed helper job (the labeller) doesn't make a cancelled run a failure"
Check ((Get-CiRunOutcome 'cancelled' @([pscustomobject]@{ name = 'lint'; conclusion = 'cancelled' }, [pscustomobject]@{ name = 'ci-ok'; conclusion = 'failure' })) -eq 'cancelled') "#1119: ci-ok ending FAILURE after a cancel (if: always()) with only cancelled build jobs is a cancel"
Check ((Get-CiRunOutcome 'failure' @([pscustomobject]@{ name = 'label'; conclusion = 'failure' }, [pscustomobject]@{ name = 'lint'; conclusion = 'success' }, [pscustomobject]@{ name = 'ci-ok'; conclusion = 'success' })) -eq 'success') "#1119: a labeller failure alone isn't a CI failure, though the run's own conclusion is failure"
Check ((Get-CiRunOutcome 'failure' @([pscustomobject]@{ name = 'lint'; conclusion = 'success' }, [pscustomobject]@{ name = 'ci-ok'; conclusion = 'failure' })) -eq 'failure') "#1119: ci-ok failing alone, with nothing cancelled, is still a failure"
# #1108 / #1121 review: the cancel-on-<job> jobs are helpers, like fast-fail before them: their own cancel or a
# timeout is never a failed or cancelled build.
Check ((Get-CiRunOutcome 'cancelled' @([pscustomobject]@{ name = 'android-test'; conclusion = 'failure' }, [pscustomobject]@{ name = 'cancel-on-android-test'; conclusion = 'cancelled' }, [pscustomobject]@{ name = 'lint'; conclusion = 'cancelled' })) -eq 'failure') "#1121: a build failure with its cancel job cancelled is a failure"
Check ((Get-CiRunOutcome 'failure' @([pscustomobject]@{ name = 'lint'; conclusion = 'success' }, [pscustomobject]@{ name = 'cancel-on-lint'; conclusion = 'timed_out' }, [pscustomobject]@{ name = 'ci-ok'; conclusion = 'success' })) -eq 'success') "#1121: a cancel job timing out alone isn't a CI failure"
Check (@(Select-CiFailedJobs 'cancelled' @([pscustomobject]@{ name = 'cancel-on-test'; conclusion = 'cancelled' }, [pscustomobject]@{ name = 'test'; conclusion = 'failure' })).name -join ',' -eq 'test') "#1121: the failed job named is the build, never its cancel job"

# #1271: Split-OwnerReport makes Discord messages of at most 2,000 characters and sets the data comment apart.
$dataLine = '<!-- report-data: {"merged":1} -->'
$longBlock = @('**Merged**') + @(1..120 | ForEach-Object { "- #$_ a merged change with a title of some length" })
$splitIn = @('**Title**', '', 'headline') + @('') + @('**Needs you**', '1. thing') + @('') + $longBlock + @('', '**Next up**', 'soon', '', $dataLine)
$sp = Split-OwnerReport $splitIn 2000
Check ($sp.Parts.Count -ge 3) "#1271: a report over 4,000 characters gives 3 or more messages (got $($sp.Parts.Count))"
Check (@($sp.Parts | Where-Object { $_.Length -gt 2000 }).Count -eq 0) "#1271: every message is at most 2,000 characters"
Check ($sp.Data -eq $dataLine -and ($sp.Parts -join "`n") -notmatch 'report-data') "#1271: the data comment is kept apart from the messages"
Check ((@($sp.Parts | ForEach-Object { ($_ -split "`n")[-1] }) | Where-Object { $_ -match '^\*\*[^*]+\*\*$' }).Count -eq 0) "#1271: no message ends on a lone section heading"
Check (($sp.Parts -join "`n") -match '#120 a merged change' -and ($sp.Parts -join "`n") -match 'soon') "#1271: no line is lost across the parts"
# A heading that would fall as the last line of a part moves to the next part.
$pad = @(1..40 | ForEach-Object { "x" * 48 })
$edge = Split-OwnerReport (@('**First**') + $pad + @("**Second heading**", ("b" * 30))) 2000
Check (@($edge.Parts).Count -eq 2 -and $edge.Parts[1] -match '^\*\*Second heading\*\*\nb{30}' -and $edge.Parts[0] -notmatch 'Second heading') "#1271: a heading at a part boundary starts the next part with its lines (got $(@($edge.Parts | ForEach-Object { $_.Length }) -join ', '))"
$near = Split-OwnerReport (@('**H**', ('y' * 10), ('w' * 1995))) 2000
Check (@($near.Parts | Where-Object { $_.Length -gt 2000 }).Count -eq 0) "#1271: a heading carried to the next part never pushes it over the limit"
$one = Split-OwnerReport @('**x**', 'y') 2000
Check (@($one.Parts).Count -eq 1 -and $one.Data -eq '') "#1271: a short report is one message, with no data line when there is none (the first report: no previous data comment)"
$cut = Split-OwnerReport @('z' * 4500) 2000
Check (@($cut.Parts).Count -eq 3 -and @($cut.Parts | Where-Object { $_.Length -gt 2000 }).Count -eq 0) "#1271: one line longer than the limit is cut"

# #1271: no HTML reaches Discord; placeholders become fill-ins measured at their budgets; the merged list is set apart.
$htmlIn = @('**Title**', '', '<!-- LEAD: headline (at most 3 lines) -->', '', '**Needs you**', '1. **A** (#1). <!-- LEAD: what it takes -->', '<!-- LEAD: open decision cards from Synapse -->', '',
    '**What changed for users**', '<!-- LEAD: users (x) -->', '<details><summary>Merged in this window, for the lead</summary>', '', '- #5 Thing', '</details>', '', '**Next up**', '<!-- LEAD: next up (x) -->', '', $dataLine)
$h = Split-OwnerReport $htmlIn 2000
$hText = $h.Parts -join "`n"
Check ($hText -notmatch '<details|</details|<summary|<!--') "#1271: the Discord text has no HTML tag or comment"
Check ($hText -match '\[LEAD: headline \(at most 3 lines\), at most 400 characters\]' -and $hText -match '1\. \*\*A\*\* \(#1\)\. \[LEAD: what it takes, at most 120 characters\]') "#1271: a placeholder becomes a [LEAD: ...] fill-in with its budget"
Check ($h.Merged -eq '- #5 Thing' -and $hText -notmatch '#5 Thing') "#1271: the merged list is set apart, not in the messages"
# Fill-ins sized at their budgets: a message packed to the brim around them still fits once they are filled.
$packed = @('**Title**', '') + @(1..30 | ForEach-Object { "p$_ " + ('q' * 40) }) + @('', '<!-- LEAD: problems (x) -->', '', '<!-- LEAD: next up (x) -->', '', '<!-- LEAD: users (x) -->')
$pk = Split-OwnerReport $packed 2000
$filled = @($pk.Parts | ForEach-Object { [regex]::Replace($_, '\[LEAD: [^\]]*?at most (\d+) characters\]', { param($m) 'x' * [int]$m.Groups[1].Value }) })
Check (@($filled | Where-Object { $_.Length -gt 2000 }).Count -eq 0 -and @($pk.Parts).Count -ge 2) "#1271: fill-ins filled to their budgets keep every message at most 2,000 characters ($(@($filled | ForEach-Object { $_.Length }) -join ', '))"

if ($failed -gt 0) { Write-Host "$failed check(s) failed"; exit 1 }
Write-Host 'all checks passed'
exit 0
