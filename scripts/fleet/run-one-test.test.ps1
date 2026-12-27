<#
.SYNOPSIS
Tests run-one-test.ps1 (#2262, rule 148): bad arguments are refused before any gh call, the dispatch arguments are
exact, the new run is found, the wait ends in the right exit code (0 pass, 1 fail or no match, 2 timeout or
cancelled, 3 rate limit), and a 404 says to rebase. A fake gh stands in.

.EXAMPLE
scripts/fleet/run-one-test.test.ps1
Prints "ok" and exits 0, or the failed checks and exits 1.
#>
$script = Join-Path $PSScriptRoot 'run-one-test.ps1'
$dir = Join-Path ([IO.Path]::GetTempPath()) "run-one-test-test-$PID"
New-Item -ItemType Directory -Force $dir | Out-Null
$failed = 0
function Check([bool] $Ok, [string] $What) {
    if (-not $Ok) { Write-Host "FAIL: $What" -ForegroundColor Red; $script:failed++ }
}

# The fake gh: a .cmd that runs fake-gh.ps1 with the arguments. FAKE_GH_MODE: ok | hang-dispatch | hang-list |
# no-new | fail-dispatch | notfound | ratelimit. FAKE_GH_RUN: success | failure | cancelled | running |
# hang-view | no-download. FAKE_GH_VIEW is the raw `pr view` answer. A dispatch writes a flag file; the run list shows run 111, and 222 too once the flag exists.
$ghCmd = Join-Path $dir 'fake-gh.cmd'
[IO.File]::WriteAllText($ghCmd, "@powershell.exe -NoProfile -ExecutionPolicy Bypass -File `"$dir\fake-gh.ps1`" %*`r`n@exit /b %ERRORLEVEL%`r`n", (New-Object Text.ASCIIEncoding))
$fake = @'
$log = $env:FAKE_GH_LOG
Add-Content -LiteralPath $log -Value ($args -join ' ')
$flag = "$log.dispatched"
$a = "$($args[0]) $($args[1])"
$mode = $env:FAKE_GH_MODE
switch ($a) {
    'pr view' { if ($env:FAKE_GH_VIEW) { $env:FAKE_GH_VIEW } else { '{"headRefName":"feat-x","isCrossRepository":false}' }; exit 0 }
    'workflow run' {
        if ($mode -eq 'hang-dispatch') { Start-Sleep -Seconds 120 }
        if ($mode -eq 'fail-dispatch') { [Console]::Error.WriteLine('HTTP 422: nope'); exit 1 }
        if ($mode -eq 'notfound') { [Console]::Error.WriteLine('HTTP 404: Not Found (https://api.github.com/x)'); exit 1 }
        if ($mode -eq 'ratelimit') { [Console]::Error.WriteLine('HTTP 429: API rate limit exceeded'); exit 1 }
        Set-Content -LiteralPath $flag -Value 1
        exit 0
    }
    'run list' {
        $after = (Test-Path -LiteralPath $flag) -and $mode -ne 'no-new'
        if ((Test-Path -LiteralPath $flag) -and $mode -eq 'hang-list') { Start-Sleep -Seconds 120 }
        if ($after) { "[{`"databaseId`":222,`"url`":`"https://example/runs/222`",`"displayTitle`":`"One test: $($env:FAKE_GH_KIND) on feat-x`"},{`"databaseId`":111,`"url`":`"https://example/runs/111`",`"displayTitle`":`"One test: android on feat-x`"}]" }
        else { '[{"databaseId":111,"url":"https://example/runs/111"}]' }
        exit 0
    }
    'run view' {
        $r = $env:FAKE_GH_RUN
        if ($r -eq 'hang-view') { Start-Sleep -Seconds 120 }
        if ($r -eq 'running') { '{"status":"in_progress","conclusion":""}'; exit 0 }
        "{`"status`":`"completed`",`"conclusion`":`"$r`"}"; exit 0
    }
    'run download' {
        if ($env:FAKE_GH_RUN -eq 'no-download') { [Console]::Error.WriteLine('no artifact'); exit 1 }
        $d = $args[[array]::IndexOf($args, '-D') + 1]
        New-Item -ItemType Directory -Force $d | Out-Null
        Set-Content -LiteralPath (Join-Path $d 'result.md') -Value "RESULT-MD-TEXT $($env:FAKE_GH_RUN)"
        exit 0
    }
}
exit 0
'@
[IO.File]::WriteAllText((Join-Path $dir 'fake-gh.ps1'), $fake)
$env:FAKE_GH_LOG = Join-Path $dir 'gh.log'
$env:FLEET_GH_RATE_WAIT_SECONDS = '1'
$env:FLEET_GH_RETRY_SECONDS = '1'

function Invoke-Script([string] $Mode, [string] $RunMode, [string[]] $Extra) {
    $env:FAKE_GH_MODE = $Mode
    $env:FAKE_GH_RUN = $RunMode
    $env:FAKE_GH_KIND = if ($Extra -contains '-Rust') { 'rust' } else { 'android' }
    Remove-Item -LiteralPath $env:FAKE_GH_LOG, "$($env:FAKE_GH_LOG).dispatched" -ErrorAction SilentlyContinue
    $psi = New-Object Diagnostics.ProcessStartInfo
    $psi.FileName = 'powershell.exe'
    $psi.Arguments = "-NoProfile -ExecutionPolicy Bypass -File `"$script`" -Gh `"$ghCmd`" -PollSeconds 1 $($Extra -join ' ')"
    $psi.UseShellExecute = $false
    $psi.RedirectStandardOutput = $true
    $psi.RedirectStandardError = $true
    $watch = [Diagnostics.Stopwatch]::StartNew()
    $proc = [Diagnostics.Process]::Start($psi)
    $out = $proc.StandardOutput.ReadToEndAsync()
    $err = $proc.StandardError.ReadToEndAsync()
    $ended = $proc.WaitForExit(120000)
    if (-not $ended) { try { $null = & taskkill.exe /PID $proc.Id /T /F 2>&1 } catch { } }
    $code = if ($ended) { $proc.ExitCode } else { -1 }
    $log = if (Test-Path -LiteralPath $env:FAKE_GH_LOG) { Get-Content -Raw -LiteralPath $env:FAKE_GH_LOG } else { '' }
    [pscustomobject]@{ Ended = $ended; Code = $code; Out = $out.Result; Err = $err.Result; Secs = $watch.Elapsed.TotalSeconds; Log = $log }
}

try {
    # Bad arguments: exit 1 and no gh call at all.
    $bad = @(
        @('-Branch', 'b'),
        @('-Branch', 'b', '-Android', 'A', '-Rust', 'c', '-Filter', 'f'),
        @('-Branch', 'b', '-Android', ''),
        @('-Branch', 'b', '-Android', "'-Dx'"),
        @('-Branch', 'b', '-Android', "'--tests'"),
        @('-Branch', 'b', '-Android', "'a b'"),
        @('-Branch', 'b', '-Android', "'a;b'"),
        @('-Branch', 'b', '-Android', "'a``b'"),
        @('-Branch', 'b', '-Android', "'a|b'"),
        @('-Branch', 'b', '-Android', "'a&b'"),
        @('-Branch', 'b', '-Android', "'a/b'"),
        @('-Branch', 'b', '-Android', "'a..b'"),
        @('-Branch', 'b', '-Android', "'*Test'"),
        @('-Branch', 'b', '-Android', "'a::b'"),
        @('-Branch', 'b', '-Android', ('a' * 201)),
        @('-Branch', 'b', '-Android', "'a$(([char]0x2024))b'"),
        @('-Branch', 'b', '-Android', "'$(([char]0x0430))b'"),
        @('-Branch', 'b', '-Rust', 'mailcrane-core'),
        @('-Branch', 'b', '-Rust', 'mailcrane-core', '-Filter', "'a.b'"),
        @('-Branch', 'b', '-Rust', 'mailcrane-core', '-Filter', "'-p x'"),
        @('-Branch', 'b', '-Rust', 'Bad', '-Filter', 'x'),
        @('-Branch', 'b', '-Rust', "'-p'", '-Filter', 'x'),
        @('-Branch', 'b', '-Rust', "'a;b'", '-Filter', 'x'),
        @('-Branch', 'b', '-Rust', 'mailcrane-core', '-Filter', "'a;b'"),
        @('-Branch', 'main', '-Android', 'A')
    )
    foreach ($b in $bad) {
        $r = Invoke-Script 'ok' 'success' $b
        Check ($r.Code -eq 1 -and $r.Log -eq '') "refused before any gh call: $($b -join ' ') (got $($r.Code), log '$($r.Log)', err: $($r.Err))"
    }

    # A pass: the exact dispatch arguments, the run id, the result, exit 0.
    $r = Invoke-Script 'ok' 'success' @('-Branch', 'feat-x', '-Android', 'app.mailcrane.ui.message.ContentHeightTest')
    Check ($r.Code -eq 0 -and $r.Out -match 'run 222 https://example/runs/222' -and $r.Out -match 'RESULT-MD-TEXT success') "pass: exit 0, run id and result printed (got $($r.Code): $($r.Out) $($r.Err))"
    Check ($r.Log -match '(?m)^workflow run run-one-test\.yml --ref feat-x -f kind=android -f crate= -f filter=app\.mailcrane\.ui\.message\.ContentHeightTest --repo mailcrane/mailcrane\r?$') "pass: dispatch arguments (log: $($r.Log))"
    Check ($r.Log -match '(?m)^run view 222 ') 'pass: polls the new run'

    $r = Invoke-Script 'ok' 'success' @('-Pr', '77', '-Rust', 'mailcrane-core', '-Filter', 'links::check::tests::whole_script_latin_lookalikes_show_in_punycode')
    Check ($r.Code -eq 0 -and $r.Log -match '--ref feat-x -f kind=rust -f crate=mailcrane-core -f filter=links::check::tests::whole_script_latin_lookalikes_show_in_punycode') "-Pr + Rust: reads the branch, dispatches the rust inputs (got $($r.Code): $($r.Log) $($r.Err))"

    # The help's examples are tests that run with no feature (#2271).
    Check ((Get-Content -Raw -LiteralPath $script) -notmatch 'fixtures::tests::long') 'help text does not name the feature-gated fixtures::tests::long'

    # A failure: the summary is printed, exit 1.
    $r = Invoke-Script 'ok' 'failure' @('-Branch', 'feat-x', '-Android', 'A')
    Check ($r.Code -eq 1 -and $r.Out -match 'RESULT-MD-TEXT failure') "failure: exit 1 with the result printed (got $($r.Code): $($r.Out) $($r.Err))"

    # Cancelled by a newer run: exit 2, not a pass.
    $r = Invoke-Script 'ok' 'cancelled' @('-Branch', 'feat-x', '-Android', 'A')
    Check ($r.Code -eq 2 -and $r.Err -match 'cancelled by a newer run') "cancelled: exit 2 (got $($r.Code): $($r.Err))"

    # No artifact: still the run's own verdict.
    $r = Invoke-Script 'ok' 'no-download' @('-Branch', 'feat-x', '-Android', 'A')
    Check ($r.Code -eq 1 -and $r.Out -match 'no result\.md') "no artifact: exit by the conclusion, a note printed (got $($r.Code): $($r.Out))"

    # Still running at the deadline: exit 2 with the URL.
    $r = Invoke-Script 'ok' 'running' @('-Branch', 'feat-x', '-Android', 'A', '-DeadlineSeconds', '3')
    Check ($r.Code -eq 2 -and $r.Err -match 'still in_progress after 3 s' -and $r.Err -match 'https://example/runs/222') "never finishes: exit 2 with the URL (got $($r.Code): $($r.Err))"

    # A run that never appears.
    $r = Invoke-Script 'no-new' 'success' @('-Branch', 'feat-x', '-Android', 'A', '-DeadlineSeconds', '2')
    Check ($r.Code -eq 2 -and $r.Err -match 'no new run-one-test\.yml run appeared for feat-x within 2 s') "no new run: exit 2 (got $($r.Code): $($r.Err))"

    # Timed-out gh calls.
    $r = Invoke-Script 'hang-dispatch' 'success' @('-Branch', 'feat-x', '-Android', 'A', '-CallTimeoutSeconds', '2')
    Check ($r.Ended -and $r.Code -eq 2 -and $r.Err -match 'dispatching the workflow timed out after 2 s' -and $r.Err -match 'look at the run list') "hung dispatch: exit 2 (got $($r.Code): $($r.Err))"
    $r = Invoke-Script 'hang-list' 'success' @('-Branch', 'feat-x', '-Android', 'A', '-CallTimeoutSeconds', '2')
    Check ($r.Ended -and $r.Code -eq 2 -and $r.Err -match 'listing the runs timed out' -and $r.Err -match 'already dispatched') "hung run list: exit 2 (got $($r.Code): $($r.Err))"
    $r = Invoke-Script 'ok' 'hang-view' @('-Branch', 'feat-x', '-Android', 'A', '-CallTimeoutSeconds', '2')
    Check ($r.Ended -and $r.Code -eq 2 -and $r.Err -match 'reading the run timed out' -and $r.Err -match 'may still be going') "hung run view: exit 2 (got $($r.Code): $($r.Err))"

    # isCrossRepository table (#3097): only a boolean false dispatches; true, missing, null, a string, a number, an
    # empty string and an answer that is no object are refused, with no `workflow run` and no raw value echoed.
    foreach ($v in @('{"headRefName":"feat-x","isCrossRepository":true}', '{"headRefName":"feat-x"}', '{"headRefName":"feat-x","isCrossRepository":null}', '{"headRefName":"feat-x","isCrossRepository":"false"}', '{"headRefName":"feat-x","isCrossRepository":0}', '{"headRefName":"feat-x","isCrossRepository":""}', 'null', '[]')) {
        $env:FAKE_GH_VIEW = $v
        $r = Invoke-Script 'ok' 'success' @('-Pr', '77', '-Android', 'A')
        Check ($r.Code -eq 1 -and $r.Err -match 'fork' -and $r.Err -notmatch 'workflow run' -and $r.Log -notmatch 'workflow run') "refused, nothing dispatched, for pr view $v (got $($r.Code): $($r.Err); log: $($r.Log))"
        if ($v -notmatch ':true\}') { Check ($r.Err -match "can't tell whether PR #77 is from a fork" -and $r.Err -notmatch '"false"') "says it can't tell for pr view $v (got: $($r.Err))" }
    }
    $env:FAKE_GH_VIEW = '{"headRefName":"feat-x","isCrossRepository":false}'
    $r = Invoke-Script 'ok' 'success' @('-Pr', '77', '-Android', 'A')
    Check ($r.Code -eq 0 -and $r.Log -match '(?m)^workflow run run-one-test\.yml --ref feat-x ') "isCrossRepository false dispatches (got $($r.Code): $($r.Err))"
    Remove-Item Env:FAKE_GH_VIEW -ErrorAction SilentlyContinue

    # A failed dispatch, a 404 (rebase hint), the rate limit.
    $r = Invoke-Script 'fail-dispatch' 'success' @('-Branch', 'feat-x', '-Android', 'A')
    Check ($r.Code -eq 1 -and $r.Err -match 'dispatching the workflow failed' -and $r.Err -match 'HTTP 422') "failing dispatch: exit 1 (got $($r.Code): $($r.Err))"
    $r = Invoke-Script 'notfound' 'success' @('-Branch', 'feat-x', '-Android', 'A')
    Check ($r.Code -eq 1 -and $r.Err -match 'Rebase the branch on main: run-one-test\.yml is not on it yet') "404: rebase hint (got $($r.Code): $($r.Err))"
    $r = Invoke-Script 'ratelimit' 'success' @('-Branch', 'feat-x', '-Android', 'A')
    Check ($r.Code -eq 3 -and $r.Err -match 'rate-limited') "rate limit: exit 3 (got $($r.Code): $($r.Err))"
    Check (@($r.Log -split "`n" | Where-Object { $_ -like 'workflow run*' }).Count -eq 2) "rate limit: the dispatch is tried twice, then stops (log: $($r.Log))"
} finally {
    Remove-Item Env:FAKE_GH_VIEW, Env:FAKE_GH_LOG, Env:FAKE_GH_MODE, Env:FAKE_GH_RUN, Env:FAKE_GH_KIND, Env:FLEET_GH_RATE_WAIT_SECONDS, Env:FLEET_GH_RETRY_SECONDS -ErrorAction SilentlyContinue
    Remove-Item -Recurse -Force $dir -ErrorAction SilentlyContinue
}
if ($failed -gt 0) { Write-Host "$failed check(s) failed"; exit 1 }
Write-Host 'ok'
exit 0
