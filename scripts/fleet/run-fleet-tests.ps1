<#
.SYNOPSIS
Runs the fleet script tests, each in its own process with a time limit (#1128), for ci.yml's fleet job.

.DESCRIPTION
Every `*.test.ps1` and `test-*.ps1` in -Dir runs as its own Windows PowerShell process, one after another,
in name order. Each prints "== <name>" first, then its own output once it ends. A test still running after
-TimeoutSeconds (default 300) is killed with its whole process tree, reported as
"::error title=Fleet script tests::<name> timed out after <n> s", counted as failed, and the next test
runs. So a hang ends at the limit and names itself, and the job still finishes normally with its log.
Before this, a hang ran to the job's 20-minute timeout, GitHub kept no log, and nobody could tell which
test hung (#1122's ejection on 30 Nov).

Exit code: 0 when every test passed, 1 when any failed or timed out, with the final
"::error title=Fleet script tests::failed: <names>" line.

.EXAMPLE
scripts/fleet/run-fleet-tests.ps1
Runs every fleet test with the 5-minute limit.
#>
[CmdletBinding()]
param(
    # Default: this script's folder (set below: Windows PowerShell leaves $PSScriptRoot empty in a param default).
    [string] $Dir = '',
    [int] $TimeoutSeconds = 300
)
$ErrorActionPreference = 'Stop'
if (-not $Dir) { $Dir = $PSScriptRoot }
$tests = @(Get-ChildItem -LiteralPath $Dir -File |
        Where-Object { $_.Name -like '*.test.ps1' -or $_.Name -like 'test-*.ps1' } |
        Sort-Object Name)
$exe = (Get-Process -Id $PID).Path
$failed = @()
foreach ($t in $tests) {
    Write-Host "== $($t.Name)"
    $out = [IO.Path]::GetTempFileName()
    $err = [IO.Path]::GetTempFileName()
    try {
        # Its own process, so a hang can be ended without ending this one. Output goes to files, printed
        # once it ends (Start-Process can't pass it through live and still be waited on with a limit).
        $p = Start-Process -FilePath $exe -ArgumentList @('-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', "`"$($t.FullName)`"") `
            -NoNewWindow -PassThru -RedirectStandardOutput $out -RedirectStandardError $err
        # Read the handle now: without it, a Start-Process'd process reports no ExitCode once it has ended.
        $null = $p.Handle
        $timedOut = -not $p.WaitForExit($TimeoutSeconds * 1000)
        if ($timedOut) {
            # The whole tree: a test may have started its own processes (fakes, a second shell).
            & taskkill.exe /T /F /PID $p.Id 2>&1 | Out-Null
            $p.WaitForExit(10000) | Out-Null
        }
        Get-Content -LiteralPath $out -ErrorAction SilentlyContinue | ForEach-Object { Write-Host $_ }
        Get-Content -LiteralPath $err -ErrorAction SilentlyContinue | ForEach-Object { Write-Host $_ }
        if ($timedOut) {
            Write-Host "::error title=Fleet script tests::$($t.Name) timed out after $TimeoutSeconds s"
            $failed += $t.Name
        } elseif ($p.ExitCode -ne 0) {
            $failed += $t.Name
        }
    } finally {
        Remove-Item -LiteralPath $out, $err -Force -ErrorAction SilentlyContinue
    }
}
if ($failed.Count -gt 0) {
    Write-Host "::error title=Fleet script tests::failed: $($failed -join ', ')"
    exit 1
}
Write-Host "$($tests.Count) fleet test scripts passed"
exit 0
