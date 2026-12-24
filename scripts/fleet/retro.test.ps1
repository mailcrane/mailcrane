<#
.SYNOPSIS
Tests retro.ps1's rule for "a push review asked for" (#598, review's finding on #787) with real comment
texts: a review comment that isn't a clearance asks; a clearance asks only when it offers a nit; a
clearance's own words ("no blocking findings", "fix verified", "Nit, not blocking") don't; and only the
fleet account's comments count.

.EXAMPLE
scripts/fleet/retro.test.ps1
Prints one line per check and exits 0, or 1 when any check failed.
#>
$failed = 0
function Check([bool] $ok, [string] $what) {
    if ($ok) { Write-Output "ok   $what" } else { Write-Output "FAIL $what"; $script:failed++ }
}

$env:MAILCRANE_RETRO_LIB = '1'
. (Join-Path $PSScriptRoot 'retro.ps1')
Remove-Item Env:MAILCRANE_RETRO_LIB

$f = 'fleet-account'
$cases = @(
    @{ body = '**mailbot.review:** Review of ccbe0c5: 5 findings. 3 must be fixed before this merges.'; login = $f; ask = $true; what = 'a findings round asks' },
    @{ body = '**mailbot.review:** Review of d0224b5 (round 2): all 3 data-risk findings are fixed. One changelog line still claims the reverted change; please fix it.'; login = $f; ask = $true; what = 'a round-2 comment asking for a fix asks' },
    @{ body = '**mailbot.review:** Review of 217c59a: no findings that block the merge, 1 optional nit.'; login = $f; ask = $true; what = 'a clearance offering "1 optional nit" asks' },
    @{ body = '**mailbot.review:** #744 9c0171e0 (clear.ps1): no blocking findings, cleared. One fail-safe nit: -Revoke of an older commit should keep the label.'; login = $f; ask = $true; what = 'a clearance offering "one fail-safe nit" asks' },
    @{ body = "**mailbot.review:** Review of d0224b5 (round 2): all 3 data-risk findings are fixed. One changelog sentence must be corrected before merging (wording only); then it's cleared."; login = $f; ask = $true; what = "#585's conditional clearance ('must ... before merging; then it's cleared') asks" },
    @{ body = '**mailbot.review:** #744 9c0171e0: no findings that block, **cleared**. Nit, please fold in when convenient (it fails safe, so no block).'; login = $f; ask = $true; what = "#744's 'Nit, please fold in' asks" },
    @{ body = '**mailbot.review:** #603 d9b27ce: no blocking findings, cleared. Nit, not blocking: a typo in the PR body.'; login = $f; ask = $false; what = '"Nit, not blocking" in a clearance does not ask' },
    @{ body = '**mailbot.review:** #777 588f87bd: fix verified, no findings, cleared.'; login = $f; ask = $false; what = '"fix verified" in a clearance does not ask' },
    @{ body = '**mailbot.review:** #780 718a993d: no blocking findings, cleared.'; login = $f; ask = $false; what = '"no blocking findings" does not ask' },
    @{ body = '**mailbot.review:** Review of abc1234: 2 findings, please fix both.'; login = 'outsider'; ask = $false; what = "someone else's comment with the prefix never counts" },
    @{ body = 'Please fix the loop bound.'; login = $f; ask = $false; what = 'a fleet comment without the review prefix does not count' }
)
Check (-not (Test-ReviewAsk '**mailbot.review:** Review of abc1234: 2 findings, please fix both.' $f '')) 'with no fleet account known, nothing counts as a request (#806)'

# #1119: the jobs whose causes are read. A run fast-fail cancelled after android-test failed gives that job,
# not the jobs fast-fail cancelled; a run cancelled with nothing failed gives none.
$ffJobs = @(@{ name = 'android-test'; conclusion = 'failure' }, @{ name = 'lint'; conclusion = 'cancelled' }, @{ name = 'ci-ok'; conclusion = 'cancelled' }) | ForEach-Object { [pscustomobject]$_ }
$picked = Select-CiFailedJobs 'cancelled' $ffJobs
Check ((@($picked | ForEach-Object { $_.name }) -join ',') -eq 'android-test') "a fast-fail-cancelled run's failed job is read for its cause (got $(@($picked | ForEach-Object { $_.name }) -join ','))"
Check ((Select-CiFailedJobs 'cancelled' @([pscustomobject]@{ name = 'lint'; conclusion = 'cancelled' })).Count -eq 0) 'a run cancelled with nothing failed adds no cause'
$withFlake = Select-CiFailedJobs 'failure' @([pscustomobject]@{ name = 'android-test'; conclusion = 'failure' }, [pscustomobject]@{ name = 'label'; conclusion = 'failure' }) -IncludeHelpers
Check ((@($withFlake | ForEach-Object { $_.name }) -join ',') -eq 'android-test,label') "retro still counts the labeller's flake next to a build failure (#960)"
$alone = Select-CiFailedJobs 'failure' @([pscustomobject]@{ name = 'lint'; conclusion = 'success' }, [pscustomobject]@{ name = 'ci-ok'; conclusion = 'failure' })
Check ((@($alone | ForEach-Object { $_.name }) -join ',') -eq 'ci-ok') 'ci-ok failing alone is still read, as before'
# #1616: ready-gate failing because a build did is a summary, never a flake; failing with every build green
# (a runner fault) is one, and isn't a CI failure.
$gateAfterBuild = Select-CiFailedJobs 'failure' @([pscustomobject]@{ name = 'test'; conclusion = 'failure' }, [pscustomobject]@{ name = 'ready-gate'; conclusion = 'failure' }) -IncludeHelpers
Check ((@($gateAfterBuild | ForEach-Object { $_.name }) -join ',') -eq 'test') "#1616: a ready-gate failing after a build isn't counted as a flake (got $(@($gateAfterBuild | ForEach-Object { $_.name }) -join ','))"
$gateAfterCancel = Select-CiFailedJobs 'cancelled' @([pscustomobject]@{ name = 'test'; conclusion = 'cancelled' }, [pscustomobject]@{ name = 'ready-gate'; conclusion = 'failure' }) -IncludeHelpers
Check (@($gateAfterCancel).Count -eq 0) '#1616: a ready-gate failing after a cancel is no flake'
$gateAlone = @([pscustomobject]@{ name = 'test'; conclusion = 'success' }, [pscustomobject]@{ name = 'ready-gate'; conclusion = 'timed_out' }, [pscustomobject]@{ name = 'ci-ok'; conclusion = 'success' })
Check ((@((Select-CiFailedJobs 'failure' $gateAlone -IncludeHelpers)) | ForEach-Object { $_.name }) -join ',' -eq 'ready-gate') '#1616: a ready-gate failing alone is a flake retro counts'
Check (@((Select-CiFailedJobs 'failure' $gateAlone)).Count -eq 0 -and (Get-CiRunOutcome 'failure' $gateAlone) -eq 'success') '#1616: a ready-gate failing alone is no CI failure'

foreach ($c in $cases) {
    Check ((Test-ReviewAsk $c.body $c.login $f) -eq $c.ask) $c.what
}

# #1206: causes from saved log tails. The first two are trimmed from real runs on #1182's branch
# (jobs 141781609887 and 141770810413) from before xtask printed `XTASK FAILED`; the old parser read
# both as "cause not found", because CI's table says `android-test`, not `android`.
$t = '2026-11-30T10:26:18.0102681Z'
$robo = "$t > Task :app:testDebugUnitTest FAILED`n$t Summary`n$t   android-test FAILED: ``./gradlew verifyRoborazziDebug`` failed`n"
Check ((@(Get-LogCauses $robo) -join ',') -eq 'Android unit test') "an android-test table row gives its Gradle cause (got $(@(Get-LogCauses $robo) -join ','))"
$apk = "$t > Task :app:compileDebugKotlin FAILED`n$t Summary`n$t   android-apk FAILED: ``./gradlew assembleDebug checkFreeDependencies`` failed`n"
Check ((@(Get-LogCauses $apk) -join ',') -eq 'Kotlin compile error') "an android-apk table row gives its Gradle cause (got $(@(Get-LogCauses $apk) -join ','))"
# #1542: the release build is its own part; an R8 failure has no named cause, so it reads as "other".
$r8 = "$t > Task :app:minifyReleaseWithR8 FAILED`n$t Summary`n$t   android-release FAILED: ``./gradlew assembleRelease`` failed`n"
Check ((@(Get-LogCauses $r8) -join ',') -eq 'android build (other)') "an android-release table row is an Android failure (got $(@(Get-LogCauses $r8) -join ','))"
$marked = "$t Summary`n$t   fmt        FAILED: x`n$t   test       FAILED: ``cargo test`` failed`n$t ::error title=xtask ci%3A test::``cargo test`` failed`n$t XTASK FAILED: test, deny`r`n"
Check ((@(Get-LogCauses $marked) -join ',') -eq 'Rust test failure,cargo deny / licences') "the XTASK FAILED line wins over the table (got $(@(Get-LogCauses $marked) -join ','))"
$quoted = "$t   test       FAILED: x`n$t assert!(line.contains(`"XTASK FAILED: deny`"));`n"
Check ((@(Get-LogCauses $quoted) -join ',') -eq 'Rust test failure') "XTASK FAILED inside other text is not the marker line (got $(@(Get-LogCauses $quoted) -join ','))"
Check (@(Get-LogCauses "$t Summary`n$t   fmt        passed`n").Count -eq 0) 'a log with nothing failed gives no cause'

# #2012: the maintainer-ping count (dev_notify_human tool calls inside the window, in transcripts) and the
# memory-kill count (heavy job records that ended killed inside the window).
$rtDir = Join-Path ([IO.Path]::GetTempPath()) "retro-test-$PID"
$null = New-Item -ItemType Directory -Force (Join-Path $rtDir 'proj')
try {
    $from = [datetime]::Parse('2026-12-12T10:00:00Z').ToUniversalTime(); $to = [datetime]::Parse('2026-12-12T12:00:00Z').ToUniversalTime()
    $tool = '{"type":"assistant","message":{"content":[{"type":"tool_use","name":"mcp__synapse__dev_notify_human","input":{}}]},"timestamp":"%T%"}'
    $lines = @(
        $tool.Replace('%T%', '2026-12-12T11:00:00.000Z'), $tool.Replace('%T%', '2026-12-12T09:00:00.000Z'),
        $tool.Replace('%T%', '2026-12-12T11:30:00.000Z'),
        '{"type":"user","message":{"content":"call dev_notify_human please"},"timestamp":"2026-12-12T11:10:00.000Z"}')
    Set-Content -LiteralPath (Join-Path $rtDir 'proj\a.jsonl') -Value $lines -Encoding utf8
    Check ((Get-NotifyPingCount @((Join-Path $rtDir 'proj')) $from $to) -eq 2) 'two notify calls in the window count; one before it and a mention in text do not'
    Check ((Get-NotifyPingCount @((Join-Path $rtDir 'missing')) $from $to) -eq 0) 'a missing transcript folder counts nothing'
    $lock = Join-Path $rtDir 'heavy.lock'
    $rec = { param($exit, $ended) (@{ exit = $exit; endedTicks = $ended } | ConvertTo-Json -Compress) }
    Set-Content -LiteralPath "$lock.job-1.json" -Value (& $rec 'killed' $from.AddMinutes(30).Ticks)
    Set-Content -LiteralPath "$lock.job-2.json" -Value (& $rec 'killed' $from.AddHours(-3).Ticks)
    Set-Content -LiteralPath "$lock.job-3.json" -Value (& $rec '0' $from.AddMinutes(40).Ticks)
    Set-Content -LiteralPath "$lock.job-4.json" -Value '{"exit":"killed"}'
    Check ((Get-MemoryKillCount $lock $from $to) -eq 1) 'one job killed inside the window counts; one outside, a finished one and an unfinished record do not'
} finally { Remove-Item -Recurse -Force -LiteralPath $rtDir -ErrorAction SilentlyContinue }

# #2291: the escape hatches, per UTC day. Only the fleet account's own verdicts count as qa-pass -Force uses.
$qaForced = '**mailbot.lead:** #7 aaaaaaa: QA light at aaaaaaa (recorded with -Force before review cleared this head, asked by mailbot.lead, ref #123, rule 113)'
$qaDotted = '**mailbot.qa.2:** #7 aaaaaaa: QA light at aaaaaaa (recorded with -Force before review cleared this head, asked by mailbot.lead, ref #123, rule 113)'
$qaQuote = "**mailbot.qa:** #7 aaaaaaa: QA light at aaaaaaa, see the earlier 'recorded with -Force before review cleared this head' comment"
$qaPlain = '**mailbot.qa:** #7 aaaaaaa: QA light at aaaaaaa'
$ehFrom = [datetime]::Parse('2026-12-13T00:00:00Z').ToUniversalTime(); $ehTo = [datetime]::Parse('2026-12-14T12:00:00Z').ToUniversalTime()
$ehComments = @(
    @{ createdAt = '2026-12-13T09:00:00Z'; body = $qaForced; author = @{ login = $f } },
    @{ createdAt = '2026-12-14T08:00:00Z'; body = $qaForced; author = @{ login = $f } },
    @{ createdAt = '2026-12-14T08:30:00Z'; body = $qaForced; author = @{ login = $f } },
    @{ createdAt = '2026-12-14T09:05:00Z'; body = $qaQuote; author = @{ login = $f } },
    @{ createdAt = '2026-12-13T10:00:00Z'; body = $qaDotted; author = @{ login = $f } },
    @{ createdAt = '2026-12-14T09:00:00Z'; body = $qaPlain; author = @{ login = $f } },
    @{ createdAt = '2026-12-14T09:10:00Z'; body = $qaForced; author = @{ login = 'outsider' } },
    @{ createdAt = '2026-12-14T09:20:00Z'; body = "a human quoting: recorded with -Force before review cleared this head"; author = @{ login = $f } },
    @{ createdAt = '2026-12-12T09:00:00Z'; body = $qaForced; author = @{ login = $f } })
$days = Get-ForcedQaDays $ehComments $f $ehFrom $ehTo
Check ((Measure-Days $days) -eq 4 -and $days['2026-12-13'] -eq 2 -and $days['2026-12-14'] -eq 2) "qa-pass -Force verdicts are counted per day: the fleet account's own, signed by a seat, inside the window (got $(Format-Days $days))"
Check ((Measure-Days (Get-ForcedQaDays $ehComments '' $ehFrom $ehTo)) -eq 0) 'no fleet account known: none counts'
Check ((Format-Days ([ordered]@{})) -eq 'none') 'no uses read as "none"'
Check ((Format-Days $days) -eq '2026-12-13: 2, 2026-12-14: 2 (4 in all)') "the days read as a line (got $(Format-Days $days))"
$ehLog = Join-Path ([IO.Path]::GetTempPath()) "retro-force-log-$PID.log"
try {
    [IO.File]::WriteAllText($ehLog, ("2026-12-13T10:00:00Z mailbot.dev1 b1 $('a' * 40)`r`n2026-12-14T10:00:00Z mailbot.dev2 b2 $('b' * 40)`r`n2026-12-14T10:00:00Z mailbot.dev3 b3 $('c' * 40)`r`n" +
            "2026-12-10T10:00:00Z mailbot.dev1 old $('d' * 40)`r`ngarbage line`r`n"))
    $pd = Get-PrepushForceDays $ehLog $ehFrom $ehTo
    Check ((Measure-Days $pd) -eq 3 -and $pd['2026-12-13'] -eq 1 -and $pd['2026-12-14'] -eq 2) "the force log's lines are counted per day, CRLF and two in one second included (got $(Format-Days $pd))"
} finally { Remove-Item -Force -LiteralPath $ehLog -ErrorAction SilentlyContinue }
Check ((Measure-Days (Get-PrepushForceDays (Join-Path ([IO.Path]::GetTempPath()) "no-such-log-$PID.log") $ehFrom $ehTo)) -eq 0) 'an absent log is 0'
Check ((Measure-Days (Get-PrepushForceDays '' $ehFrom $ehTo)) -eq 0) 'no log path is 0'
$env:MAILCRANE_PREPUSH_FORCE_LOG = 'X:/some/log'
Check ((Get-PrepushForceLogPath) -eq 'X:/some/log') 'MAILCRANE_PREPUSH_FORCE_LOG swaps the log'
Remove-Item Env:MAILCRANE_PREPUSH_FORCE_LOG
$env:MAILCRANE_PREPUSH_CANCEL_LOG = 'X:/some/cancel'
Check ((Get-PrepushCancelLogPath) -eq 'X:/some/cancel') 'MAILCRANE_PREPUSH_CANCEL_LOG swaps the auto-cancel log'
Remove-Item Env:MAILCRANE_PREPUSH_CANCEL_LOG
Check ((Get-PrepushCancelLogPath) -match '/\.worktrees/prepush-cancel\.log$') "the auto-cancel log is the main checkout's .worktrees/prepush-cancel.log (got $(Get-PrepushCancelLogPath))"
Check ((Get-PrepushForceLogPath) -match '/\.worktrees/prepush-force\.log$') "the log is the main checkout's .worktrees/prepush-force.log (got $(Get-PrepushForceLogPath))"

# #2300: merge -AllowWorkflow's record, counted per UTC day. The expected days are the ones written here.
$wfRec = '**mailbot.lead:** merged with -AllowWorkflow, asked by mailbot.lead, ref #2300 (a change to .github/workflows/website.yml merged into website; the lead read it, #1145)'
$wfMention = '**mailbot.lead:** I did not use merged with -AllowWorkflow, asked by mailbot.lead, ref #1 here'
$wfComments = @(
    @{ createdAt = '2026-12-13T09:00:00Z'; body = $wfRec; author = @{ login = $f } },
    @{ createdAt = '2026-12-14T08:00:00Z'; body = $wfRec; author = @{ login = $f } },
    @{ createdAt = '2026-12-14T08:10:00Z'; body = $wfRec; author = @{ login = 'outsider' } },
    @{ createdAt = '2026-12-14T08:20:00Z'; body = ('merged with -AllowWorkflow, asked by mailbot.lead, ref #5'); author = @{ login = $f } },
    @{ createdAt = '2026-12-14T08:30:00Z'; body = $wfMention; author = @{ login = $f } },
    @{ createdAt = '2026-12-14T08:40:00Z'; body = "a human quoting`n$wfRec"; author = @{ login = $f } },
    @{ createdAt = '2026-12-12T09:00:00Z'; body = $wfRec; author = @{ login = $f } })
$wd = Get-ForcedWorkflowDays $wfComments $f $ehFrom $ehTo
Check ((Measure-Days $wd) -eq 2 -and $wd['2026-12-13'] -eq 1 -and $wd['2026-12-14'] -eq 1) "-AllowWorkflow records count per day: the fleet account's own, the phrase right after a seat's signature (got $(Format-Days $wd))"
Check ((Measure-Days (Get-ForcedWorkflowDays @(@{ createdAt = '2026-12-14T08:00:00Z'; body = $wfRec; author = @{ login = 'outsider' } }) $f $ehFrom $ehTo)) -eq 0) 'a comment by anyone but the fleet account adds 0'
Check ((Measure-Days (Get-ForcedWorkflowDays @(@{ createdAt = '2026-12-14T08:30:00Z'; body = $wfMention; author = @{ login = $f } }) $f $ehFrom $ehTo)) -eq 0) 'a comment that merely mentions the phrase adds 0'
Check ((Measure-Days (Get-ForcedWorkflowDays $wfComments '' $ehFrom $ehTo)) -eq 0) 'no fleet account known: none counts'
Check ((Format-AllowWorkflowRecord 'mailbot.lead' 'mailbot.lead' '#2300') -eq $wfRec) 'the writer produces the wording the counter reads'
Check (Test-AllowWorkflowRecorded $wfComments $f 'mailbot.lead' '#2300') 'the same asked-by and ref are recorded'
Check (-not (Test-AllowWorkflowRecorded $wfComments $f 'mailbot.lead' '#23')) 'a ref that only starts the same is not recorded'
Check (-not (Test-AllowWorkflowRecorded $wfComments $f 'mailbot.dev1' '#2300')) 'another asker is not recorded'
# start-fleet's force log: the same line shape, an absent file is 0.
$sfLog = Join-Path ([IO.Path]::GetTempPath()) "retro-start-log-$PID.log"
try {
    [IO.File]::WriteAllText($sfLog, "2026-12-13T10:00:00Z dev1,review 3000`r`n2026-12-14T10:00:00Z lead 2500`r`nnot a time`r`n2026-12-10T10:00:00Z lead 100`r`n")
    $sd2 = Get-StartForceDays $sfLog $ehFrom $ehTo
    Check ((Measure-Days $sd2) -eq 2 -and $sd2['2026-12-13'] -eq 1 -and $sd2['2026-12-14'] -eq 1) "the start-fleet force log is counted per day (got $(Format-Days $sd2))"
} finally { Remove-Item -Force -LiteralPath $sfLog -ErrorAction SilentlyContinue }
Check ((Measure-Days (Get-StartForceDays (Join-Path ([IO.Path]::GetTempPath()) "no-such-start-$PID.log") $ehFrom $ehTo)) -eq 0) 'an absent start-fleet force log is 0'
$env:MAILCRANE_START_FORCE_LOG = 'X:/some/start.log'
Check ((Get-StartForceLogPath) -eq 'X:/some/start.log') 'MAILCRANE_START_FORCE_LOG swaps the log'
Remove-Item Env:MAILCRANE_START_FORCE_LOG
Check ((Get-StartForceLogPath) -match '/\.worktrees/start-fleet-force\.log$') "the log is the main checkout's .worktrees/start-fleet-force.log (got $(Get-StartForceLogPath))"

if ($failed -gt 0) { Write-Output "$failed check(s) failed"; exit 1 }
Write-Output 'all checks passed'
exit 0
