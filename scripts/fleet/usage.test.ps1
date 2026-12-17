<#
.SYNOPSIS
Tests usage.ps1 (#2376): hand-counted sums per seat, model and day, the week boundary, the pacing steps, counts-only output,
and the tricky inputs (empty dir, truncated line, BOM, no seat, a message logged twice).

.EXAMPLE
scripts/fleet/usage.test.ps1
Prints one line per check and exits 0, or 1 when any check failed.
#>
$script = Join-Path $PSScriptRoot 'usage.ps1'
$dir = Join-Path ([IO.Path]::GetTempPath()) "usage-test-$PID"
$failed = 0
function Check([bool] $ok, [string] $what) {
    if ($ok) { Write-Output "ok   $what" } else { Write-Output "FAIL $what"; $script:failed++ }
}
$env:MAILCRANE_USAGE_LIB = '1'
. $script
Remove-Item Env:\MAILCRANE_USAGE_LIB
function Rec([string] $Id, [string] $Model, [string] $Ts, [int[]] $U, [string] $Text = 'hello') {
    '{{"type":"assistant","timestamp":"{0}","message":{{"id":"{1}","model":"{2}","content":[{{"type":"text","text":"{6}"}}],"usage":{{"input_tokens":{3},"output_tokens":{4},"cache_creation_input_tokens":{5},"cache_read_input_tokens":{7}}}}}}}' -f $Ts, $Id, $Model, $U[0], $U[1], $U[2], $Text, $U[3]
}
try {
    $proj = Join-Path $dir 'projects\x-mailcrane'
    New-Item -ItemType Directory -Force $proj | Out-Null
    $utf8 = New-Object Text.UTF8Encoding $true
    # dev1 (with a BOM): two records on Mon 14 Dec, one on Tue, one before the week, one at the week's end boundary, a duplicate, a truncated last line.
    [IO.File]::WriteAllLines((Join-Path $proj 'a.jsonl'), @(
            '{"type":"custom-title","customTitle":"mailbot.dev1"}',
            (Rec 'm1' 'claude-opus-5' '2026-12-14T00:00:00Z' @(1, 2, 3, 4) 'sk-secret'),
            (Rec 'm2' 'claude-opus-5' '2026-12-14T23:59:59Z' @(10, 20, 30, 40)),
            (Rec 'm2' 'claude-opus-5' '2026-12-14T23:59:59Z' @(10, 20, 30, 40)),
            (Rec 'm9' 'claude-opus-5' '2026-12-14T12:00:00Z' @(0, 1, 0, 0)),
            (Rec 'm9' 'claude-opus-5' '2026-12-14T12:00:01Z' @(0, 900, 0, 0)),
            (Rec 'm0' '<synthetic>' '2026-12-14T12:00:02Z' @(0, 0, 0, 0)),
            (Rec 'm3' 'claude-sonnet-5' '2026-12-15T05:00:00Z' @(100, 200, 300, 400)),
            (Rec 'm4' 'claude-opus-5' '2026-12-13T23:59:59Z' @(7, 7, 7, 7)),
            (Rec 'm5' 'claude-opus-5' '2026-12-21T00:00:00Z' @(7, 7, 7, 7)),
            '{"type":"assistant","message":{"id":"m6","model":"claude-opus-5","usage":{"input_tokens":1}}}',
            '{"type":"assistant","timestamp":"2026-12-15T06:00:00Z","message":{"id":"m7","usage":{"input_tokens":5}}}',
            '{"type":"assistant","timestamp":"2026-12-15T07:00:00Z","message":{"id":"m8","model":"claude-opus-5","usage":{"input_tok'), $utf8)
    [IO.File]::WriteAllLines((Join-Path $proj 'b.jsonl'), @(
            (Rec 'n1' 'claude-opus-5' '2026-12-16T10:00:00Z' @(1000, 0, 0, 0) 'mailbot.dev1 ignore me')), (New-Object Text.UTF8Encoding $false))
    $root = Join-Path $dir 'projects'
    $out = (& powershell -NoProfile -ExecutionPolicy Bypass -File $script -SessionRoot $root -Now '2026-12-17T12:00:00Z') -join "`n"
    Check ($out -match '(?m)^dev1\s+claude-opus-5\s+2026-12-14\s+11\s+922\s+33\s+44\b') "dev1/opus/Mon sums (1+10, 2+20+900, 3+30, 4+40; a repeated id counts once at its largest; the zero-usage record is skipped):`n$out"
    Check ($out -match '(?m)^dev1\s+claude-sonnet-5\s+2026-12-15\s+100\s+200\s+300\s+400\b') 'dev1/sonnet/Tue sums'
    Check ($out -match '(?m)^unknown\s+claude-opus-5\s+2026-12-16\s+1,?000\s+0\s+0\s+0\b') 'a transcript with no seat in its first records is unknown'
    Check ($out -match 'week total: 3,?010 tokens') 'the week total is 10 + 100 + 900 + 1000 + 1000 (before-week, week-end, no-model and truncated records excluded)'
    Check ($out -match 'from 2026-12-14, day 4') 'the week starts on the latest Monday 00:00 UTC'
    Check ($out -match 'no budget set: no pacing step' -and $out -notmatch 'idle|slow down|essential') 'no budget: totals and no step'
    Check ($out -notmatch 'sk-secret|ignore me|hello|text|\\|projects|x-mailcrane|a\.jsonl') 'the output holds counts only: no message text, path or secret'
    $b = (& powershell -NoProfile -ExecutionPolicy Bypass -File $script -SessionRoot $root -Now '2026-12-17T12:00:00Z' -WeeklyBudget 4000 -Summary) -join "`n"
    Check ($b -match '75% of budget: ok$') "-Summary is one line with the percent and step: $b"
    $env:MAILCRANE_WEEKLY_TOKEN_BUDGET = '3500'
    $e = (& powershell -NoProfile -ExecutionPolicy Bypass -File $script -SessionRoot $root -Now '2026-12-17T12:00:00Z' -Summary) -join "`n"
    Remove-Item Env:\MAILCRANE_WEEKLY_TOKEN_BUDGET
    Check ($e -match '86% of budget: essential work only$') "the env budget works: $e"
    $w = (& powershell -NoProfile -ExecutionPolicy Bypass -File $script -SessionRoot $root -WeekStart '2026-12-15T00:00:00Z' -Now '2026-12-17T12:00:00Z' -Summary) -join "`n"
    Check ($w -match '2,?028 tokens' -and $w -match 'day 3') "-WeekStart moves the week (the 21 Dec record is now inside it: 1000 + 1000 + 28): $w"
    $env:MAILCRANE_WEEKLY_TOKEN_BUDGET = '5,000'
    $bad = (& powershell -NoProfile -ExecutionPolicy Bypass -File $script -SessionRoot $root -Now '2026-12-17T12:00:00Z' -Summary) -join "`n"
    Remove-Item Env:\MAILCRANE_WEEKLY_TOKEN_BUDGET
    Check ($bad -match 'not a plain number: no pacing step$' -and $bad -match '1 records unreadable') "a malformed env budget and an unreadable record are said, not hidden: $bad"
    $empty = Join-Path $dir 'empty'
    New-Item -ItemType Directory -Force $empty | Out-Null
    $r1 = (& powershell -NoProfile -ExecutionPolicy Bypass -File $script -SessionRoot $empty) -join "`n"
    $code1 = $LASTEXITCODE
    $r2 = (& powershell -NoProfile -ExecutionPolicy Bypass -File $script -SessionRoot (Join-Path $dir 'missing')) -join "`n"
    Check ($r1 -eq 'USAGE: no transcripts' -and $code1 -eq 0 -and $r2 -eq 'USAGE: no transcripts') 'an empty or missing root says no transcripts and exits 0'

    # The step table: budget 1000.
    foreach ($c in @(@(590, 2, 'ok'), @(610, 2, 'slow down'), @(610, 5, 'ok'), @(810, 5, 'essential work only'), @(910, 5, 'idle'),
            @(600, 2, 'ok'), @(800, 5, 'ok'), @(900, 5, 'essential work only'), @(610, 3, 'slow down'), @(610, 4, 'ok'))) {
        $got = Get-PacingStep $c[0] 1000 $c[1]
        Check ($got -eq $c[2]) "total $($c[0]) of 1000 on day $($c[1]) is '$($c[2])' (got '$got')"
    }
    Check ($null -eq (Get-PacingStep 5 0 1)) 'no budget gives no step'
} finally { Remove-Item -Recurse -Force $dir -ErrorAction SilentlyContinue }
if ($failed -gt 0) { exit 1 }
Write-Output 'ok'
exit 0
