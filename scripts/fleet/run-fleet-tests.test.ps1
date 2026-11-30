<#
.SYNOPSIS
Tests run-fleet-tests.ps1 (#1128): each fleet test runs in its own process, and one that hangs is ended at
the time limit, named, counted as failed, and the next test still runs.
.DESCRIPTION
Runs the runner on a folder of fake tests (one passes, one fails, one hangs, one prints) with a 3-second
limit, so it takes seconds, not five minutes.
.EXAMPLE
scripts/fleet/run-fleet-tests.test.ps1
Prints "ok" and exits 0, or the failed checks and exits 1.
#>
$ErrorActionPreference = 'Stop'
$failed = 0
function Check([bool] $Ok, [string] $What) {
    if ($Ok) { return }
    Write-Host "FAIL: $What" -ForegroundColor Red
    $script:failed++
}
$runner = Join-Path $PSScriptRoot 'run-fleet-tests.ps1'
$dir = Join-Path ([IO.Path]::GetTempPath()) "run-fleet-tests-$PID"
New-Item -ItemType Directory -Force -Path $dir | Out-Null
$utf8 = New-Object Text.UTF8Encoding $false
function Run-Runner {
    $ErrorActionPreference = 'Continue'
    $clock = [Diagnostics.Stopwatch]::StartNew()
    $out = & powershell -NoProfile -ExecutionPolicy Bypass -File $runner -Dir $dir -TimeoutSeconds 3 2>&1 | ForEach-Object { "$_" }
    $code = $LASTEXITCODE
    [pscustomobject]@{ Code = $code; Out = ($out -join "`n"); Seconds = $clock.Elapsed.TotalSeconds }
}
try {
    [IO.File]::WriteAllText("$dir\a-pass.test.ps1", "Write-Host 'a says hello'`nexit 0`n", $utf8)
    [IO.File]::WriteAllText("$dir\test-b.ps1", "exit 0`n", $utf8)
    [IO.File]::WriteAllText("$dir\not-a-test.ps1", "exit 1`n", $utf8)
    $r = Run-Runner
    Check ($r.Code -eq 0 -and $r.Out -match '== a-pass.test.ps1' -and $r.Out -match 'a says hello' -and $r.Out -match '2 fleet test scripts passed') "passing tests pass, with their output, and only matching names run (exit $($r.Code)):`n$($r.Out)"

    [IO.File]::WriteAllText("$dir\c-fail.test.ps1", "Write-Host 'c is broken'`nexit 1`n", $utf8)
    # A hang: the runner must end it at the limit, its whole tree, and go on to the next test.
    [IO.File]::WriteAllText("$dir\d-hang.test.ps1", "Start-Sleep -Seconds 600`n", $utf8)
    [IO.File]::WriteAllText("$dir\e-after.test.ps1", "Write-Host 'e ran after the hang'`nexit 0`n", $utf8)
    $r = Run-Runner
    Check ($r.Code -eq 1) "a failure or a hang fails the run (exit $($r.Code))"
    Check ($r.Out -match '::error title=Fleet script tests::d-hang.test.ps1 timed out after 3 s') "the hung test is named:`n$($r.Out)"
    Check ($r.Out -match 'e ran after the hang') "the next test runs after a hang:`n$($r.Out)"
    Check ($r.Out -match 'c is broken' -and $r.Out -match '::error title=Fleet script tests::failed: c-fail.test.ps1, d-hang.test.ps1') "the summary names the failed and the hung test:`n$($r.Out)"
    Check ($r.Seconds -lt 60) "a hang ends at the limit, not after its 10-minute sleep (took $([math]::Round($r.Seconds)) s)"
} finally {
    Remove-Item -Recurse -Force -LiteralPath $dir -ErrorAction SilentlyContinue
}
if ($failed -gt 0) { Write-Host "$failed check(s) failed" -ForegroundColor Red; exit 1 }
Write-Host 'ok'
exit 0
