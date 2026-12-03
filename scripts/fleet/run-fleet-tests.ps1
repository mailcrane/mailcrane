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

-Shard and -Shards split the tests between parallel jobs (#1351): with -Shards 2, shard 1 runs the 1st, 3rd,
5th... test in name order and shard 2 the 2nd, 4th... So each fleet job has its own deadline for about half
the tests, and a slow runner no longer fails a run whose tests all pass (the suite took 695 s of its 780).

Exit code: 0 when every test passed, 1 when any failed, timed out or didn't run (or none was found), with
the final "::error title=Fleet script tests::failed: <names>" line.

.EXAMPLE
scripts/fleet/run-fleet-tests.ps1
Runs every fleet test with the 5-minute limit and the 13-minute deadline.

.EXAMPLE
scripts/fleet/run-fleet-tests.ps1 -Shard 2 -Shards 2
Runs the second half of the tests (every other one in name order, starting with the 2nd).
#>
[CmdletBinding()]
param(
    # Default: this script's folder (set below: Windows PowerShell leaves $PSScriptRoot empty in a param default).
    [string] $Dir = '',
    [int] $TimeoutSeconds = 300,
    [int] $DeadlineSeconds = 780,
    [int] $Shard = 1,
    [int] $Shards = 1
)
$ErrorActionPreference = 'Stop'
if (-not $Dir) { $Dir = $PSScriptRoot }
if (-not (Test-Path -LiteralPath $Dir -PathType Container)) {
    Write-Host "::error title=Fleet script tests::no fleet test folder at $Dir"
    exit 1
}
if ($Shards -lt 1 -or $Shard -lt 1 -or $Shard -gt $Shards) {
    Write-Host "::error title=Fleet script tests::-Shard $Shard of -Shards $Shards isn't a shard"
    exit 1
}
$all = @(Get-ChildItem -LiteralPath $Dir -File |
        Where-Object { $_.Name -like '*.test.ps1' -or $_.Name -like 'test-*.ps1' } |
        Sort-Object Name -Culture '')
if ($all.Count -eq 0) {
    # A wrong folder must not pass as "0 tests passed" (#1139 self-review).
    Write-Host "::error title=Fleet script tests::no fleet test scripts found in $Dir"
    exit 1
}
# Every other one by name (the invariant culture's order, the same on every runner), so each shard gets a share
# of every part of the alphabet.
$tests = @(for ($i = $Shard - 1; $i -lt $all.Count; $i += $Shards) { $all[$i] })
if ($tests.Count -eq 0) {
    # More shards than tests: a shard that ran nothing must not pass either.
    Write-Host "::error title=Fleet script tests::shard $Shard of $Shards has no tests ($($all.Count) in $Dir)"
    exit 1
}
# The fleet scripts target Windows PowerShell 5.1, whatever runs this script.
$exe = (Get-Command powershell.exe -ErrorAction Stop).Source
# One encoding for the whole run: the tests share this console, and one that switches its code page (pr-sweep's
# -Report sets UTF-8) would leave the rest decoded with a stale one. UTF-8 for the console and the reads alike.
[Console]::OutputEncoding = New-Object Text.UTF8Encoding $false
$encoding = [Console]::OutputEncoding

# The output file's text, read while another process may still hold it open (a test's process that outlived
# it): shared for writing and deleting, so the read never throws for that. $null when it can't be read at all.
function Read-Output([string] $Path) {
    try {
        $stream = New-Object IO.FileStream($Path, [IO.FileMode]::Open, [IO.FileAccess]::Read, ([IO.FileShare]::ReadWrite -bor [IO.FileShare]::Delete))
        try {
            $reader = New-Object IO.StreamReader($stream, $encoding)
            return $reader.ReadToEnd()
        } finally {
            $stream.Dispose()
        }
    } catch {
        return $null
    }
}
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
    # A % in a path would be expanded by cmd even in quotes: such a test is refused by name, never run wrongly.
    if ($t.FullName.Contains('%')) {
        Write-Host "::error title=Fleet script tests::$($t.Name) can't run: its path has a '%'"
        $failed += $t.Name
        continue
    }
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
            if (-not $p.WaitForExit(10000)) {
                Write-Host "::warning title=Fleet script tests::$($t.Name)'s processes hadn't all ended 10 s after the kill"
            }
        }
        # Printed as written, blank lines kept; only the final line break is dropped.
        $text = Read-Output $out
        if ($null -eq $text) {
            Write-Host "::error title=Fleet script tests::$($t.Name)'s output couldn't be read"
            $failed += $t.Name
            continue
        }
        $text = $text -replace "?
\z", ''
        if ($text) { $text -split "`r?`n" | ForEach-Object { Write-Host $_ } }
        if ($timedOut -and $limit -lt $TimeoutSeconds) {
            # Cut short by the run's deadline, not by its own limit: not necessarily this test's fault.
            Write-Host "::error title=Fleet script tests::$($t.Name) stopped at the run's $DeadlineSeconds s deadline (after $limit s)"
            $failed += $t.Name
        } elseif ($timedOut) {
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
$of = if ($Shards -gt 1) { " (shard $Shard of $Shards, $($all.Count) in all)" } else { '' }
Write-Host "$($tests.Count) fleet test scripts passed$of"
exit 0
