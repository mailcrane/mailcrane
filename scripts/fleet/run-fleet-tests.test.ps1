<#
.SYNOPSIS
Tests run-fleet-tests.ps1 (#1128): each fleet test runs in its own process, and one that hangs is ended at
the time limit with everything it started, named, counted as failed, and the next test still runs; the
run's deadline ends it before the job's timeout. Output is printed as it's written, and processes a test
leaves behind are stopped (#1668).
.DESCRIPTION
Runs the runner on folders of fake tests. Limits are short so it takes seconds, but generous enough (20 s)
for a cold powershell.exe on a busy CI runner wherever a fake is meant to pass.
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
$root = Join-Path ([IO.Path]::GetTempPath()) "run-fleet-tests-$PID"
$utf8 = New-Object Text.UTF8Encoding $false
function New-Fakes([string] $Name, [hashtable] $Files) {
    $d = Join-Path $root $Name
    New-Item -ItemType Directory -Force -Path $d | Out-Null
    foreach ($k in $Files.Keys) { [IO.File]::WriteAllText((Join-Path $d $k), $Files[$k], $utf8) }
    return $d
}
function Invoke-Runner([string] $Dir, [int] $Timeout, [int] $Deadline = 780, [int] $Shard = 1, [int] $Shards = 1) {
    $ErrorActionPreference = 'Continue'
    $clock = [Diagnostics.Stopwatch]::StartNew()
    $out = & powershell -NoProfile -ExecutionPolicy Bypass -File $runner -Dir $Dir -TimeoutSeconds $Timeout -DeadlineSeconds $Deadline -Shard $Shard -Shards $Shards 2>&1 | ForEach-Object { "$_" }
    $code = $LASTEXITCODE
    [pscustomobject]@{ Code = $code; Out = ($out -join "`n"); Seconds = $clock.Elapsed.TotalSeconds }
}
try {
    # Passing tests pass, with their output in order (stderr included), and only matching names run.
    $d = New-Fakes 'pass' @{
        'a-pass.test.ps1' = "Write-Host 'a step 1'`n[Console]::Error.WriteLine('a warns')`nWrite-Host ''`nWrite-Host 'a step 2'`nexit 0`n"
        'test-b.ps1' = "exit 0`n"
        'not-a-test.ps1' = "exit 1`n"
    }
    $r = Invoke-Runner $d 20
    Check ($r.Code -eq 0 -and $r.Out -match '== a-pass.test.ps1' -and $r.Out -match '2 fleet test scripts passed') "passing tests pass, and only matching names run (exit $($r.Code)):`n$($r.Out)"
    Check ($r.Out -match '(?s)a step 1.*a warns.*a step 2') "stdout and stderr come out in the order written:`n$($r.Out)"
    Check ($r.Out -match "a warns?
?
a step 2") "a blank line in a test's output is kept:`n$($r.Out)"

    # A failure and a hang (which starts a child process): the hang and its child are ended at the limit, it's
    # named, and the next test still runs.
    $pidFile = Join-Path $root 'child.pid'
    $hang = "`$c = Start-Process powershell -ArgumentList '-NoProfile','-Command','Start-Sleep 600' -PassThru -WindowStyle Hidden`n" +
        "Set-Content -LiteralPath '$pidFile' -Value `$c.Id`nStart-Sleep -Seconds 600`n"
    $d = New-Fakes 'hang' @{
        'c-fail.test.ps1' = "Write-Host 'c is broken'`nexit 1`n"
        'd-hang.test.ps1' = $hang
        'e-after.test.ps1' = "Write-Host 'e ran after the hang'`nexit 0`n"
    }
    $r = Invoke-Runner $d 20
    Check ($r.Code -eq 1) "a failure or a hang fails the run (exit $($r.Code))"
    Check ($r.Out -match '::error title=Fleet script tests::d-hang.test.ps1 timed out after 20 s') "the hung test is named:`n$($r.Out)"
    Check ($r.Out -match 'e ran after the hang') "the next test runs after a hang:`n$($r.Out)"
    Check ($r.Out -match 'c is broken' -and $r.Out -match '::error title=Fleet script tests::failed: c-fail.test.ps1, d-hang.test.ps1') "the summary names the failed and the hung test:`n$($r.Out)"
    Check ($r.Seconds -lt 120) "a hang ends at the limit, not after its 10-minute sleep (took $([math]::Round($r.Seconds)) s)"
    $child = if (Test-Path -LiteralPath $pidFile) { [int](Get-Content -LiteralPath $pidFile) } else { 0 }
    Check ($child -gt 0 -and -not (Get-Process -Id $child -ErrorAction SilentlyContinue)) "the hung test's child process is killed with it (pid $child)"

    # A test's output is printed as it's written (#1668): when the whole run is killed mid-test, as a job
    # timeout or a dying runner would, the log already names the test and has what it printed. Only the
    # runner is killed, not its tree: the test's job goes with it (kill on close).
    $kPid = Join-Path $root 'k.pid'
    $d = New-Fakes 'stream' @{ 'k-hang.test.ps1' = "Set-Content -LiteralPath '$kPid' -Value `$PID`nWrite-Host 'k printed this before hanging'`nStart-Sleep -Seconds 600`n" }
    $log = Join-Path $root 'stream.log'
    $run = Start-Process powershell -ArgumentList '-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', "`"$runner`"", '-Dir', "`"$d`"", '-TimeoutSeconds', '300' -RedirectStandardOutput $log -WindowStyle Hidden -PassThru
    $until = (Get-Date).AddSeconds(40)
    $seen = ''
    while ((Get-Date) -lt $until -and $seen -notmatch 'k printed this') {
        Start-Sleep -Milliseconds 500
        try { $seen = [IO.File]::ReadAllText($log) } catch { $seen = '' }
    }
    Stop-Process -Id $run.Id -Force -ErrorAction SilentlyContinue
    $null = $run.WaitForExit(10000)
    $k = if (Test-Path -LiteralPath $kPid) { [int](Get-Content -LiteralPath $kPid) } else { 0 }
    for ($i = 0; $i -lt 50 -and $k -gt 0 -and (Get-Process -Id $k -ErrorAction SilentlyContinue); $i++) { Start-Sleep -Milliseconds 100 }
    $kAlive = $k -gt 0 -and [bool](Get-Process -Id $k -ErrorAction SilentlyContinue)
    if ($kAlive) { Stop-Process -Id $k -Force -ErrorAction SilentlyContinue }
    Check ($k -gt 0 -and -not $kAlive) "the running test is stopped with the runner killed from outside (pid $k)"
    try { $seen = [IO.File]::ReadAllText($log) } catch {}
    Check ($seen -match '== k-hang.test.ps1\s+k printed this before hanging') "a run killed mid-test has already logged the test's name and output:`n$seen"

    # The run's deadline: once it's spent, the rest don't run and are named, so the job ends with its log.
    $d = New-Fakes 'deadline' @{
        'f-hang.test.ps1' = "Start-Sleep -Seconds 600`n"
        'g-later.test.ps1' = "exit 0`n"
    }
    $r = Invoke-Runner $d 300 15
    Check ($r.Code -eq 1 -and $r.Out -match "f-hang.test.ps1 stopped at the run's 15 s deadline" -and $r.Out -match "g-later.test.ps1 didn't run: the run's 15 s deadline") "the deadline cuts the limit, says so, and names what didn't run:`n$($r.Out)"

    # A test that leaves a process holding its output open: the read doesn't throw, and the run goes on to its
    # summary (#1139 review). The leftover is stopped when the test ends and named in a warning (#1668), even
    # once its parent is gone: a leftover that holds the job's output open keeps the step from ending.
    $orphanFile = Join-Path $root 'orphan.pid'
    $d = New-Fakes 'orphan' @{
        'h-orphan.test.ps1' = "`$c = Start-Process powershell -ArgumentList '-NoProfile','-Command','Start-Sleep 120' -NoNewWindow -PassThru`n" +
            "Set-Content -LiteralPath '$orphanFile' -Value `$c.Id`nWrite-Host 'h left a process behind'`nexit 0`n"
        'i-next.test.ps1' = "Write-Host 'i ran'`nexit 0`n"
    }
    $r = Invoke-Runner $d 20
    Check ($r.Code -eq 0 -and $r.Out -match 'h left a process behind' -and $r.Out -match 'i ran' -and $r.Out -match '2 fleet test scripts passed') "an output file still held by a leftover process is read, and the run finishes (exit $($r.Code)):`n$($r.Out)"
    $orphan = if (Test-Path -LiteralPath $orphanFile) { [int](Get-Content -LiteralPath $orphanFile) } else { 0 }
    Check ($orphan -gt 0 -and -not (Get-Process -Id $orphan -ErrorAction SilentlyContinue)) "a process the test left behind is stopped when it ends (pid $orphan)"
    Check ($r.Out -match '::warning title=Fleet script tests::h-orphan.test.ps1 left 1 process\(es\) running; stopped them' -and $r.Out -notmatch 'i-next.test.ps1 left') "the leftover is named in a warning, and only for its own test:`n$($r.Out)"

    # A missing folder is named.
    $r = Invoke-Runner (Join-Path $root 'nowhere') 20
    Check ($r.Code -eq 1 -and $r.Out -match 'no fleet test folder at') "a missing folder is named (exit $($r.Code)):`n$($r.Out)"

    # An empty folder fails rather than passing as "0 tests".
    $d = New-Fakes 'empty' @{ 'readme.txt' = 'x' }
    $r = Invoke-Runner $d 20
    Check ($r.Code -eq 1 -and $r.Out -match 'no fleet test scripts found') "an empty folder fails (exit $($r.Code)):`n$($r.Out)"

    # Shards (#1351): every other test by name, each test in exactly one shard, and a failure only in its own.
    $d = New-Fakes 'shards' @{
        'a.test.ps1' = "Write-Host 'ran a'`nexit 0`n"
        'b.test.ps1' = "Write-Host 'ran b'`nexit 0`n"
        'test-c.ps1' = "Write-Host 'ran c'`nexit 1`n"
        'd.test.ps1' = "Write-Host 'ran d'`nexit 0`n"
        'E.test.ps1' = "Write-Host 'ran E'`nexit 0`n"
    }
    # Sorted: a, b, d, E, test-c (case-blind). Shard 1: a, d, test-c; shard 2: b, E.
    $one = Invoke-Runner $d 20 -Shard 1 -Shards 2
    $two = Invoke-Runner $d 20 -Shard 2 -Shards 2
    $ran = { param($r) @([regex]::Matches($r.Out, '(?m)^ran (\w+)') | ForEach-Object { $_.Groups[1].Value }) -join ',' }
    Check ((& $ran $one) -ceq 'a,d,c' -and (& $ran $two) -ceq 'b,E') "each shard runs every other test by name (1: $(& $ran $one); 2: $(& $ran $two))"
    Check ($one.Code -eq 1 -and $one.Out -match 'failed: test-c.ps1') "a failing test fails its own shard (exit $($one.Code)):`n$($one.Out)"
    Check ($two.Code -eq 0 -and $two.Out -match '2 fleet test scripts passed \(shard 2 of 2, 5 in all\)') "the other shard passes and says which it was (exit $($two.Code)):`n$($two.Out)"
    $r = Invoke-Runner $d 20 -Shard 3 -Shards 2
    Check ($r.Code -eq 1 -and $r.Out -match "-Shard 3 of -Shards 2 isn't a shard") "a shard past the count is refused (exit $($r.Code)):`n$($r.Out)"
    $r = Invoke-Runner $d 20 -Shard 6 -Shards 6
    Check ($r.Code -eq 1 -and $r.Out -match 'shard 6 of 6 has no tests') "an empty shard fails rather than passing (exit $($r.Code)):`n$($r.Out)"
} finally {
    Remove-Item -Recurse -Force -LiteralPath $root -ErrorAction SilentlyContinue
}
if ($failed -gt 0) { Write-Host "$failed check(s) failed" -ForegroundColor Red; exit 1 }
Write-Host 'ok'
exit 0
