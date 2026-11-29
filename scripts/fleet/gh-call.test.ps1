<#
.SYNOPSIS
Tests gh-call.ps1 (#960, #1019) with a fake gh: a 5xx then success is retried once and succeeds; a 4xx
isn't retried; a second 5xx gives up; every failure prints its HTTP status. Rate limits: a secondary-limit
403 waits (its Retry-After), retries once and succeeds; refused twice, the script stops with exit 3 and a
"rate-limited" line; a 429 is honoured the same way; a plain 403 isn't retried. Writes: at least 1 s
apart, at most 60 in any minute, and the 301st in one run stops the script with exit 3.

.EXAMPLE
scripts/fleet/gh-call.test.ps1
Prints one line per check and exits 0, or 1 when any check failed.
#>
. (Join-Path $PSScriptRoot 'gh-call.ps1')
$dir = Join-Path ([IO.Path]::GetTempPath()) "gh-call-test-$PID"
New-Item -ItemType Directory -Force $dir | Out-Null
$failed = 0
function Check([bool] $ok, [string] $what) {
    if ($ok) { Write-Output "ok   $what" } else { Write-Output "FAIL $what"; $script:failed++ }
}

# The fake gh: FAKE_PLAN is a comma list of answers, one per call: 'ok', or an HTTP status to fail with.
$fake = Join-Path $dir 'gh.ps1'
Set-Content -LiteralPath $fake -Encoding utf8 -Value @'
$count = Join-Path $env:FAKE_DIR 'calls.txt'
$n = if (Test-Path $count) { [int](Get-Content $count) } else { 0 }
Set-Content -LiteralPath $count -Value ($n + 1)
$plan = @($env:FAKE_PLAN -split ',')
$answer = if ($n -lt $plan.Count) { $plan[$n] } else { 'ok' }
if ($answer -eq 'ok') { 'the data'; exit 0 }
if ($answer -eq 'longwait') { [Console]::Error.WriteLine('HTTP 429: API rate limit exceeded. Retry-After: 99999999999'); exit 1 }
if ($answer -eq 'gql') { [Console]::Error.WriteLine('GraphQL: was submitted too quickly (addProjectV2ItemById)'); exit 1 }
if ($answer -eq 'rl403') { [Console]::Error.WriteLine('HTTP 403: You have exceeded a secondary rate limit. Retry-After: 0 (https://api.github.com/graphql)'); exit 1 }
[Console]::Error.WriteLine("HTTP ${answer}: Something (https://api.github.com/graphql)")
exit 1
'@

function Invoke-Plan([string] $Plan) {
    $env:FAKE_DIR = $dir
    $env:FAKE_PLAN = $Plan
    $env:FLEET_GH_RETRY_SECONDS = '0'
    $env:FLEET_GH_RATE_WAIT_SECONDS = '0'
    Remove-Item -LiteralPath (Join-Path $dir 'calls.txt') -ErrorAction SilentlyContinue
    # The helper writes to stderr; run it in a child so the test can read what it printed.
    # A script file, not -EncodedCommand: PowerShell reads an encoded child's output as serialised XML.
    $child = Join-Path $dir 'child.ps1'
    Set-Content -LiteralPath $child -Encoding utf8 -Value ("[Console]::SetError([Console]::Out)`n" +
        ". '$(Join-Path $PSScriptRoot 'gh-call.ps1')'`n" +
        "`$r = Invoke-GhCall 'powershell.exe' @('-NoProfile', '-File', '$fake', 'api', 'graphql')`n" +
        "if (`$null -eq `$r) { 'RESULT:null' } else { 'RESULT:' + `$r }")
    $out = (& powershell.exe -NoProfile -ExecutionPolicy Bypass -File $child 2>&1 | ForEach-Object { "$_" }) -join "`n"
    $exit = $LASTEXITCODE
    $calls = if (Test-Path (Join-Path $dir 'calls.txt')) { [int](Get-Content (Join-Path $dir 'calls.txt')) } else { 0 }
    [pscustomobject]@{ Out = $out; Calls = $calls; Exit = $exit }
}

try {
    $r = Invoke-Plan '504,ok'
    Check ($r.Calls -eq 2 -and $r.Out -match 'RESULT:the data') "a 5xx then success: retried once and succeeds (calls $($r.Calls)): $($r.Out)"
    Check ($r.Out -match 'failed \(HTTP 504\); trying again in 0 s') "the 5xx's status is printed with the retry: $($r.Out)"
    $r = Invoke-Plan '404'
    Check ($r.Calls -eq 1 -and $r.Out -match 'RESULT:null') "a 4xx isn't retried (calls $($r.Calls))"
    Check ($r.Out -match 'failed \(HTTP 404\)' -and $r.Out -notmatch 'trying again') "the 4xx's status is printed, with no retry: $($r.Out)"
    $r = Invoke-Plan '502,503'
    Check ($r.Calls -eq 2 -and $r.Out -match 'RESULT:null' -and $r.Out -match 'HTTP 503') "two 5xx in a row: one retry, then it gives up (calls $($r.Calls))"
    $r = Invoke-Plan 'ok'
    Check ($r.Calls -eq 1 -and $r.Out -match 'RESULT:the data' -and $r.Out -notmatch 'failed') 'a success is one call and prints nothing'

    # Rate limits (#1019, rule 128).
    $r = Invoke-Plan 'rl403,ok'
    Check ($r.Calls -eq 2 -and $r.Out -match 'RESULT:the data' -and $r.Out -match 'rate-limited \(HTTP 403\); waiting 0 s, then one more try') "a secondary-limit 403: waits its Retry-After, retries once, succeeds (calls $($r.Calls)): $($r.Out)"
    $r = Invoke-Plan 'rl403,rl403,ok'
    Check ($r.Calls -eq 2 -and $r.Exit -eq 3 -and $r.Out -match 'gh-call: rate-limited: gh .+ was refused again' -and $r.Out -notmatch 'RESULT:') "refused twice: the script stops with exit 3 and never goes on (calls $($r.Calls), exit $($r.Exit)): $($r.Out)"
    $r = Invoke-Plan '429,ok'
    Check ($r.Calls -eq 2 -and $r.Out -match 'RESULT:the data' -and $r.Out -match 'rate-limited \(HTTP 429\)') "a 429 is honoured: wait, then one retry (calls $($r.Calls))"
    $r = Invoke-Plan '429,429'
    Check ($r.Exit -eq 3 -and $r.Out -match 'gh-call: rate-limited') "a 429 twice stops the script with exit 3 (exit $($r.Exit))"
    $r = Invoke-Plan '403'
    Check ($r.Calls -eq 1 -and $r.Out -match 'RESULT:null' -and $r.Out -notmatch 'rate-limited') "a plain 403 (no permission) isn't retried (calls $($r.Calls))"
    $r = Invoke-Plan 'gql,ok'
    Check ($r.Calls -eq 2 -and $r.Out -match 'RESULT:the data' -and $r.Out -match 'rate-limited \(exit 1\)') "a GraphQL 'submitted too quickly' (no HTTP status) is a rate limit: wait, then one retry (calls $($r.Calls)): $($r.Out)"
    $r = Invoke-Plan 'longwait,ok'
    Check ($r.Calls -eq 1 -and $r.Exit -eq 3 -and $r.Out -match 'longer than 300 s; stopping') "a huge Retry-After isn't waited out: the job stops at once with exit 3 (calls $($r.Calls), exit $($r.Exit)): $($r.Out)"
    $r = Invoke-Plan 'gql,gql'
    Check ($r.Exit -eq 3) "a GraphQL rate limit twice stops the script with exit 3 (exit $($r.Exit))"

    # Write pacing, with a fake clock: sleeps move it on.
    $script:fakeNow = [datetime]'2026-11-29T17:00:00Z'
    $script:slept = 0
    $GhClock = { $script:fakeNow }
    $GhSleep = { param([int] $Milliseconds) $script:slept += $Milliseconds; $script:fakeNow = $script:fakeNow.AddMilliseconds($Milliseconds) }
    $GhWriteTimes.Clear()
    Wait-GhWrite; Wait-GhWrite
    Check ($script:slept -eq 1000) "two writes in a row: the second waits 1 s (slept $($script:slept) ms)"
    $GhWriteTimes.Clear(); $script:slept = 0; $GhWriteGapMs = 0
    for ($i = 0; $i -lt 60; $i++) { Wait-GhWrite }
    Check ($script:slept -eq 0) "60 writes in a minute: no wait (slept $($script:slept) ms)"
    Wait-GhWrite
    Check ($script:slept -eq 60000) "the 61st write in a minute waits until the first is a minute old (slept $($script:slept) ms)"
    $GhWriteGapMs = 1000

    # A write retried after a 5xx is paced and counted again (each attempt is a write).
    $GhWriteTimes.Clear(); $script:slept = 0
    $flaky = Join-Path $dir 'flaky.ps1'
    Set-Content -LiteralPath $flaky -Encoding utf8 -Value "if (-not (Test-Path '$dir\flaky.txt')) { Set-Content '$dir\flaky.txt' x; Write-Error 'HTTP 502: Bad Gateway'; exit 1 }; 'done'; exit 0"
    # exit 0 at the end: an in-process script that ends without exit leaves the last exit code (1) behind.
    $env:FLEET_GH_RETRY_SECONDS = '0'
    $flakyOut = Invoke-GhCall $flaky @('project', 'item-edit') -Write
    Check ($flakyOut -eq 'done' -and $GhWriteTimes.Count -eq 2 -and $script:slept -eq 1000) "a retried write counts twice and waits its 1 s (writes $($GhWriteTimes.Count), slept $($script:slept) ms, got [$flakyOut])"

    # -Once: a write that creates something isn't retried after a 5xx (it may have landed).
    Remove-Item -LiteralPath "$dir\flaky.txt" -ErrorAction SilentlyContinue
    $onceOut = Invoke-GhCall $flaky @('issue', 'comment') -Once
    Check ($null -eq $onceOut -and (Test-Path "$dir\flaky.txt")) "-Once: a 5xx isn't retried (got [$onceOut])"

    # The run cap: the 301st write stops the script with exit 3 (in a child: it exits).
    $capChild = Join-Path $dir 'cap.ps1'
    Set-Content -LiteralPath $capChild -Encoding utf8 -Value (". '$(Join-Path $PSScriptRoot 'gh-call.ps1')'`n" +
        "`$GhSleep = { param([int] `$Milliseconds) }`n`$GhWriteGapMs = 0`n`$GhWritesPerMinute = 100000`n" +
        "for (`$i = 1; `$i -le 301; `$i++) { Wait-GhWrite; if (`$i -eq 300) { 'WROTE 300' } }`n'NOT STOPPED'")
    $capOut = (& powershell.exe -NoProfile -ExecutionPolicy Bypass -File $capChild 2>&1 | ForEach-Object { "$_" }) -join "`n"
    Check ($LASTEXITCODE -eq 3 -and $capOut -match 'WROTE 300' -and $capOut -match '300 writes this run' -and $capOut -notmatch 'NOT STOPPED') "the 301st write in a run stops the script with exit 3 (exit $LASTEXITCODE): $capOut"
} finally {
    Remove-Item Env:FAKE_DIR, Env:FAKE_PLAN, Env:FLEET_GH_RETRY_SECONDS, Env:FLEET_GH_RATE_WAIT_SECONDS -ErrorAction SilentlyContinue
    Remove-Item -Recurse -Force -LiteralPath $dir -ErrorAction SilentlyContinue
}
if ($failed -gt 0) { Write-Output "$failed check(s) failed"; exit 1 }
Write-Output 'all checks passed'
exit 0
