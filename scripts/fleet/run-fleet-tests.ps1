<#
.SYNOPSIS
Runs the fleet script tests, each in its own process with a time limit (#1128), for ci.yml's fleet job.

.DESCRIPTION
Every `*.test.ps1` and `test-*.ps1` in -Dir runs as its own Windows PowerShell (powershell.exe) process,
one after another, in name order. Each prints "== <name>" first, then its own output (stdout and stderr
together, in order) once it ends. A test still running after -TimeoutSeconds (default 300) is killed with
its whole process tree, reported as "::error title=Fleet script tests::<name> timed out after <n> s",
counted as failed, and the next test runs.

The whole run also has a deadline, -DeadlineSeconds (default 780, inside the fleet job's 15-minute
timeout): each test's limit is cut to the time left, and tests that can't start before it are reported as
not run and counted as failed. So even several hangs end the run itself, with its summary and log, before
GitHub's job timeout kills it with neither. Before this, a hang ran to the job's timeout, GitHub kept no
log, and nobody could tell which test hung (#1122's ejection on 30 Nov).

Exit code: 0 when every test passed, 1 when any failed, timed out or didn't run (or none was found), with
the final "::error title=Fleet script tests::failed: <names>" line.

.EXAMPLE
scripts/fleet/run-fleet-tests.ps1
Runs every fleet test with the 5-minute limit and the 13-minute deadline.
#>
[CmdletBinding()]
param(
    # Default: this script's folder (set below: Windows PowerShell leaves $PSScriptRoot empty in a param default).
    [string] $Dir = '',
    [int] $TimeoutSeconds = 300,
    [int] $DeadlineSeconds = 780
)
$ErrorActionPreference = 'Stop'
if (-not $Dir) { $Dir = $PSScriptRoot }
$tests = @(Get-ChildItem -LiteralPath $Dir -File |
        Where-Object { $_.Name -like '*.test.ps1' -or $_.Name -like 'test-*.ps1' } |
        Sort-Object Name)
if ($tests.Count -eq 0) {
    # A wrong folder must not pass as "0 tests passed" (#1139 self-review).
    Write-Host "::error title=Fleet script tests::no fleet test scripts found in $Dir"
    exit 1
}
# The fleet scripts target Windows PowerShell 5.1, whatever runs this script.
$exe = (Get-Command powershell.exe -ErrorAction Stop).Source
$clock = [Diagnostics.Stopwatch]::StartNew()
$failed = @()
foreach ($t in $tests) {
    Write-Host "== $($t.Name)"
    $left = [int]($DeadlineSeconds - $clock.Elapsed.TotalSeconds)
    if ($left -lt 5) {
        Write-Host "::error title=Fleet script tests::$($t.Name) didn't run: the run's $DeadlineSeconds s deadline was reached"
        $failed += $t.Name
        continue
    }
    $limit = [math]::Min($TimeoutSeconds, $left)
    $out = [IO.Path]::GetTempFileName()
    try {
        # Its own process, so a hang can be ended without ending this one. Through cmd, so stdout and stderr
        # land in one file in the order written; printed once it ends (Start-Process can't pass output
        # through live and still be waited on with a limit).
        $line = "/d /s /c `"`"$exe`" -NoProfile -ExecutionPolicy Bypass -File `"$($t.FullName)`" > `"$out`" 2>&1`""
        $p = Start-Process -FilePath 'cmd.exe' -ArgumentList $line -NoNewWindow -PassThru
        # Read the handle now: without it, a Start-Process'd process reports no ExitCode once it has ended.
        $null = $p.Handle
        $timedOut = -not $p.WaitForExit($limit * 1000)
        if ($timedOut) {
            # The whole tree (cmd, the test, anything it started). Continue: under Stop, Windows PowerShell
            # turns taskkill's stderr (a process that ended meanwhile) into an error that ends this script.
            $ErrorActionPreference = 'Continue'
            & taskkill.exe /T /F /PID $p.Id 2>&1 | Out-Null
            $ErrorActionPreference = 'Stop'
            $p.WaitForExit(10000) | Out-Null
        }
        if (Test-Path -LiteralPath $out) {
            [IO.File]::ReadAllText($out, [Console]::OutputEncoding) -split "`r?`n" | Where-Object { $_ -ne '' } | ForEach-Object { Write-Host $_ }
        }
        if ($timedOut) {
            Write-Host "::error title=Fleet script tests::$($t.Name) timed out after $limit s"
            $failed += $t.Name
        } elseif ($p.ExitCode -ne 0) {
            $failed += $t.Name
        }
    } finally {
        Remove-Item -LiteralPath $out -Force -ErrorAction SilentlyContinue
    }
}
if ($failed.Count -gt 0) {
    Write-Host "::error title=Fleet script tests::failed: $($failed -join ', ')"
    exit 1
}
Write-Host "$($tests.Count) fleet test scripts passed"
exit 0
