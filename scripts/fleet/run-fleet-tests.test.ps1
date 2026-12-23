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
    foreach ($k in $Files.Keys) {
        $path = Join-Path $d $k
        New-Item -ItemType Directory -Force -Path (Split-Path -Parent $path) | Out-Null
        [IO.File]::WriteAllText($path, $Files[$k], $utf8)
    }
    return $d
}
function Invoke-Runner([string] $Dir, [int] $Timeout, [int] $Deadline = 780, [int] $Shard = 1, [int] $Shards = 1, [string[]] $Extra = @()) {
    $ErrorActionPreference = 'Continue'
    $clock = [Diagnostics.Stopwatch]::StartNew()
    $out = & powershell -NoProfile -ExecutionPolicy Bypass -File $runner -Dir $Dir -TimeoutSeconds $Timeout -DeadlineSeconds $Deadline -Shard $Shard -Shards $Shards @Extra 2>&1 | ForEach-Object { "$_" }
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
    Check ($r.Out -match "a warns
?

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
    for ($i = 0; $i -lt 600 -and $k -gt 0 -and (Get-Process -Id $k -ErrorAction SilentlyContinue); $i++) { Start-Sleep -Milliseconds 100 }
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

    # Limits, per-file limits, progress and heartbeat (#2248). The slow cases run side by side (each is its own
    # runner process), so together they cost the longest one, not the sum.
    function Start-Async([string] $Name, [string] $Dir, [string[]] $Extra, [string] $Progress = '') {
        $log = Join-Path $root "$Name.async.log"
        $err = Join-Path $root "$Name.async.err"
        $old = $env:FLEET_PROGRESS_FILE
        if ($Progress) { $env:FLEET_PROGRESS_FILE = $Progress } else { Remove-Item Env:\FLEET_PROGRESS_FILE -ErrorAction SilentlyContinue }
        try {
            $clock = [Diagnostics.Stopwatch]::StartNew()
            $args2 = @('-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', "`"$runner`"", '-Dir', "`"$Dir`"") + $Extra
            $proc = Start-Process powershell -ArgumentList $args2 -RedirectStandardOutput $log -RedirectStandardError $err -WindowStyle Hidden -PassThru
            $null = $proc.Handle
        } finally {
            if ($null -ne $old) { $env:FLEET_PROGRESS_FILE = $old } else { Remove-Item Env:\FLEET_PROGRESS_FILE -ErrorAction SilentlyContinue }
        }
        [pscustomobject]@{ Proc = $proc; Log = $log; Err = $err; Clock = $clock; Seconds = 0.0 }
    }
    function Wait-Async($Run) {
        $null = $Run.Proc.WaitForExit(240000)
        $Run.Seconds = $Run.Clock.Elapsed.TotalSeconds
        $text = ''
        foreach ($f in $Run.Log, $Run.Err) { if (Test-Path -LiteralPath $f) { $text += [IO.File]::ReadAllText($f) } }
        [pscustomobject]@{ Code = $Run.Proc.ExitCode; Out = $text; Seconds = $Run.Seconds }
    }
    $hangFor = { param($n) "Start-Sleep -Seconds $n`nexit 0`n" }
    # A: the per-file limit (20 s) names the hang within 20 s plus slack, and the next file still runs.
    $dA = New-Fakes 'limit' @{ 'a-hang.test.ps1' = (& $hangFor 600); 'b-next.test.ps1' = "Write-Host 'b ran after the limit'`nexit 0`n" }
    $dA1 = New-Fakes 'limit-only' @{ 'a-hang.test.ps1' = (& $hangFor 600) }
    # B: a time file's timeoutSeconds 40 allows a 30 s file under a 20 s default, and ends a 60 s one at 40 s.
    $dB1 = New-Fakes 'own-pass' @{ 'x.test.ps1' = (& $hangFor 30); 'test-times.d/x.test.ps1.json' = '{ "seconds": 30, "timeoutSeconds": 40 }' }
    $dB2 = New-Fakes 'own-fail' @{ 'y.test.ps1' = (& $hangFor 60); 'test-times.d/y.test.ps1.json' = '{ "seconds": 30, "timeoutSeconds": 40 }' }
    # C: an invalid timeoutSeconds means the default (5 s here), so a 12 s file is cut at 5 s.
    $invalid = [ordered]@{ 'zero' = '0'; 'negative' = '-3'; 'string' = '"40"'; 'null' = 'null'; 'bool' = 'true' }
    $filesC = @{}
    foreach ($k in $invalid.Keys) {
        $filesC["$k.test.ps1"] = (& $hangFor 12)
        $filesC["test-times.d/$k.test.ps1.json"] = "{ `"seconds`": 12, `"timeoutSeconds`": $($invalid[$k]) }"
    }
    $dC = New-Fakes 'invalid' $filesC
    # D: progress file and heartbeat, with the intervals shortened (-TickSeconds 2, -HeartbeatSeconds 3).
    $dD = New-Fakes 'progress' @{
        'a-ok.test.ps1' = "Write-Host 'noisy output line'`n" + (& $hangFor 7)
        'b-bad.test.ps1' = "Write-Host 'b fails'`nexit 1`n"
        'c-hang.test.ps1' = (& $hangFor 600)
    }
    $dD2 = New-Fakes 'progress-off' @{ 'a-ok.test.ps1' = (& $hangFor 7) }
    $dD3 = New-Fakes 'progress-bad' @{ 'a-ok.test.ps1' = "exit 0`n"; 'b-ok.test.ps1' = "exit 0`n" }
    $progD = Join-Path $root 'progress-D.log'
    $progOff = Join-Path $root 'progress-off.log'
    $runA = Start-Async 'A' $dA @('-TimeoutSeconds', '20')
    $runA1 = Start-Async 'A1' $dA1 @('-TimeoutSeconds', '20')
    $runB1 = Start-Async 'B1' $dB1 @('-TimeoutSeconds', '20')
    $runB2 = Start-Async 'B2' $dB2 @('-TimeoutSeconds', '20')
    $runC = Start-Async 'C' $dC @('-TimeoutSeconds', '5')
    $runD = Start-Async 'D' $dD @('-TimeoutSeconds', '9', '-TickSeconds', '2', '-HeartbeatSeconds', '3') $progD
    $runD2 = Start-Async 'D2' $dD2 @('-TimeoutSeconds', '30') $null
    $runD3 = Start-Async 'D3' $dD3 @('-TimeoutSeconds', '30') (Join-Path $root 'no-such-folder\progress.log')
    $rA = Wait-Async $runA; $rA1 = Wait-Async $runA1; $rB1 = Wait-Async $runB1; $rB2 = Wait-Async $runB2
    $rC = Wait-Async $runC; $rD = Wait-Async $runD; $rD2 = Wait-Async $runD2; $rD3 = Wait-Async $runD3

    Check ($rA.Code -eq 1 -and $rA.Out -match 'a-hang\.test\.ps1 timed out after 20 s' -and $rA.Out -match 'b ran after the limit' -and $rA.Out -match 'failed: a-hang\.test\.ps1') "a file over the limit is named, the next runs, the run exits 1 (exit $($rA.Code)):`n$($rA.Out)"
    Check ($rA1.Out -match 'timed out after 20 s' -and $rA1.Seconds -lt 45) "the hang is named within 20 s plus slack for the runner's start (took $([math]::Round($rA1.Seconds)) s)"
    Check ($rB1.Code -eq 0 -and $rB1.Out -notmatch 'timed out') "a file with timeoutSeconds 40 may run 30 s under a 20 s default (exit $($rB1.Code)):`n$($rB1.Out)"
    Check ($rB2.Code -eq 1 -and $rB2.Out -match 'y\.test\.ps1 timed out after 40 s') "a file with timeoutSeconds 40 that sleeps 60 s fails at 40 s (exit $($rB2.Code)):`n$($rB2.Out)"
    foreach ($k in $invalid.Keys) {
        Check ($rC.Out -match "$k\.test\.ps1 timed out after 5 s") "an invalid timeoutSeconds ($k) means the default limit:`n$($rC.Out)"
    }
    # Progress: start and end per file in order, ticks for the file that ran past 2 s, the same words for pass, fail, timeout.
    $prog = if (Test-Path -LiteralPath $progD) { @(Get-Content -LiteralPath $progD) } else { @() }
    $kinds = @($prog | ForEach-Object { ($_ -split ' ')[0] })
    $startEnd = @($prog | Where-Object { $_ -match '^(start|end) ' } | ForEach-Object { (($_ -split ' ')[0..1]) -join ' ' })
    Check (($startEnd -join '|') -ceq 'start a-ok.test.ps1|end a-ok.test.ps1|start b-bad.test.ps1|end b-bad.test.ps1|start c-hang.test.ps1|end c-hang.test.ps1') "the progress file holds a start and an end per file, in order:`n$($prog -join "`n")"
    Check (@($prog | Where-Object { $_ -match '^end a-ok\.test\.ps1 \d+ s ok$' }).Count -eq 1 -and @($prog | Where-Object { $_ -match '^end b-bad\.test\.ps1 \d+ s failed$' }).Count -eq 1 -and @($prog | Where-Object { $_ -match '^end c-hang\.test\.ps1 \d+ s timeout$' }).Count -eq 1) "end lines say ok, failed and timeout the same way:`n$($prog -join "`n")"
    Check (@($prog | Where-Object { $_ -match '^tick a-ok\.test\.ps1 \d+ s$' }).Count -ge 2 -and @($prog | Where-Object { $_ -match '^tick b-bad' }).Count -eq 0) "tick lines appear for a file that runs over the interval only:`n$($prog -join "`n")"
    Check (($prog -join "`n") -notmatch 'noisy output line' -and $kinds.Count -gt 0 -and @($prog | Where-Object { $_ -notmatch '^(start|tick|end) \S+ \d+ s( (ok|failed|timeout))?$' }).Count -eq 0) "the progress file holds only the runner's lines:`n$($prog -join "`n")"
    # The console heartbeat: a line from 3 s on, not before; each file named.
    Check ($rD.Out -match '(?m)^\.\. a-ok\.test\.ps1 still running, ([3-9]|\d\d) s$' -and $rD.Out -match '(?m)^\.\. c-hang\.test\.ps1 still running, ([3-9]|\d\d) s$' -and $rD.Out -notmatch '(?m)^\.\. b-bad') "the heartbeat prints at the interval, for the file that runs, and not for a quick one:`n$($rD.Out)"
    Check ($rD.Out -notmatch '(?m)^\.\. \S+ still running, [0-2] s$') "no heartbeat line before the first interval:`n$($rD.Out)"
    # Defaults: with FLEET_PROGRESS_FILE unset nothing is written and a 7 s file prints no heartbeat (60 s default).
    Check ($rD2.Code -eq 0 -and $rD2.Out -notmatch 'still running' -and -not (Test-Path -LiteralPath $progOff)) "with no progress file set, nothing is written and the default heartbeat is 60 s (exit $($rD2.Code)):`n$($rD2.Out)"
    # An unwritable progress path warns once, and the run still passes.
    $badWarns = @([regex]::Matches($rD3.Out, "(?m)^::warning title=Fleet script tests::can't write the progress file"))
    Check ($rD3.Code -eq 0 -and $badWarns.Count -eq 1 -and $rD3.Out -match '2 fleet test scripts passed') "an unwritable progress file warns once and never fails the run (exit $($rD3.Code), $($badWarns.Count) warnings):`n$($rD3.Out)"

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

    # Shards (#1351, #2040): split by measured time, longest first, each file in exactly one shard and a failure
    # only in its own. The expected lists are worked out by hand: weights a 10, b 9, c 8, d 3, e 2, f 1.
    # Two shards: a->1 (10), b->2 (9), c->2 (17), d->1 (13), e->1 (15), f->1 (16): {a,d,e,f} and {b,c}.
    # Three: a->1, b->2, c->3 (8), d->3 (11), e->2 (11), f->1 (11): {a,f}, {b,e}, {c,d}.
    $fakes = @{}
    foreach ($n in 'a', 'b', 'c', 'd', 'e', 'f') { $fakes["$n.test.ps1"] = "Write-Host 'ran $n'`nexit $(if ($n -eq 'c') { 1 } else { 0 })`n" }
    foreach ($t in @(@('a', 10), @('b', 9), @('c', 8), @('d', 3), @('e', 2), @('f', 1), @('gone', 500))) {
        $fakes["test-times.d/$($t[0]).test.ps1.json"] = "{ `"seconds`": $($t[1]) }`n"
    }
    $d = New-Fakes 'shards' $fakes
    $ran = { param($r) @([regex]::Matches($r.Out, '(?m)^ran (\w+)') | ForEach-Object { $_.Groups[1].Value }) -join ',' }
    $s2 = 1..2 | ForEach-Object { Invoke-Runner $d 20 -Shard $_ -Shards 2 }
    Check ((& $ran $s2[0]) -ceq 'a,d,e,f' -and (& $ran $s2[1]) -ceq 'b,c') "two shards run the hand-worked lists (1: $(& $ran $s2[0]); 2: $(& $ran $s2[1]))"
    Check ($s2[0].Out -match 'shard 1 of 2: 4 files, about 16 s by the times file' -and $s2[0].Out -match 'shard 2 of 2: 2 files, about 17 s by the times file') "the log prints every shard's planned size:`n$($s2[0].Out)"
    Check ($s2[0].Out -match '(?m)^-- a\.test\.ps1 \d+ s$') "each file's elapsed seconds are printed:`n$($s2[0].Out)"
    Check ($s2[0].Code -eq 0 -and $s2[0].Out -match '4 fleet test scripts passed \(shard 1 of 2, 6 in all\)') "a shard passes and says which it was (exit $($s2[0].Code)):`n$($s2[0].Out)"
    Check ($s2[1].Code -eq 1 -and $s2[1].Out -match 'failed: c\.test\.ps1') "a failing test fails its own shard only (exit $($s2[1].Code)):`n$($s2[1].Out)"
    $s3 = 1..3 | ForEach-Object { Invoke-Runner $d 20 -Shard $_ -Shards 3 }
    Check ((& $ran $s3[0]) -ceq 'a,f' -and (& $ran $s3[1]) -ceq 'b,e' -and (& $ran $s3[2]) -ceq 'c,d') "three shards run the hand-worked lists (1: $(& $ran $s3[0]); 2: $(& $ran $s3[1]); 3: $(& $ran $s3[2]))"
    $r = Invoke-Runner $d 20 -Shard 1 -Shards 2 -Extra '-PlanOnly'
    Check ($r.Code -eq 0 -and $r.Out -notmatch 'ran ' -and $r.Out -match 'plan: shard 2 c\.test\.ps1 8 s') "-PlanOnly prints the split and runs nothing (exit $($r.Code)):`n$($r.Out)"
    $r = Invoke-Runner $d 20 -Shard 1 -Shards 1
    Check ((& $ran $r) -ceq 'a,b,c,d,e,f') "one shard runs everything in name order ($(& $ran $r))"
    $r = Invoke-Runner $d 20 -Shard 4 -Shards 3
    Check ($r.Code -eq 1 -and $r.Out -match "-Shard 4 of -Shards 3 isn't a shard") "a shard past the count is refused (exit $($r.Code)):`n$($r.Out)"
    $r = Invoke-Runner $d 20 -Shard 7 -Shards 7
    Check ($r.Code -eq 1 -and $r.Out -match 'shard 7 of 7 has no tests') "an empty shard fails rather than passing (exit $($r.Code)):`n$($r.Out)"

    # A test with no usable time file (#2127) weighs the median of the usable ones and gets one warning naming the
    # file to add; it still runs. Usable: p 10, q 20, r 90, so the median is 20 (worked out by hand). Every other kind
    # of file counts as none. A time file for a test that isn't there, or one named in another case, is ignored.
    $bad = [ordered]@{
        'none' = $null; 'zero' = '{ "seconds": 0 }'; 'negative' = '{ "seconds": -5 }'; 'string' = '{ "seconds": "30" }'
        'null' = '{ "seconds": null }'; 'noseconds' = '{ "secs": 30 }'; 'badjson' = '{ "seconds": '; 'array' = '[{ "seconds": 30 }]'
        'number' = '30'; 'empty' = ''; 'huge' = '{ "seconds": 1e999 }'; 'nan' = '{ "seconds": NaN }'; 'bool' = '{ "seconds": true }'
        'case' = $null
    }
    $files = @{
        'p.test.ps1' = "exit 0`n"; 'q.test.ps1' = "exit 0`n"; 'r.test.ps1' = "exit 0`n"
        'test-times.d/p.test.ps1.json' = '{ "seconds": 10 }'; 'test-times.d/q.test.ps1.json' = '{ "seconds": 20 }'
        'test-times.d/r.test.ps1.json' = '{ "seconds": 90 }'; 'test-times.d/gone.test.ps1.json' = '{ "seconds": 999 }'
        'test-times.d/CASE.test.ps1.json' = '{ "seconds": 500 }'
    }
    foreach ($k in $bad.Keys) {
        $files["$k.test.ps1"] = "Write-Host 'ran $k'`nexit 0`n"
        if ($null -ne $bad[$k]) { $files["test-times.d/$k.test.ps1.json"] = $bad[$k] }
    }
    $d = New-Fakes 'median' $files
    $r = Invoke-Runner $d 20 -Extra '-PlanOnly'
    foreach ($k in $bad.Keys) {
        Check ($r.Out -match "(?m)^plan: shard 1 $k\.test\.ps1 20 s$") "a $k time file weighs the median, 20 s:`n$($r.Out)"
        $warns = @([regex]::Matches($r.Out, "(?m)^::warning title=Fleet script tests::$k\.test\.ps1 has no usable time file, so it is planned at the median, 20 s\. Add scripts/fleet/test-times\.d/$k\.test\.ps1\.json"))
        Check ($warns.Count -eq 1) "a $k time file gives one warning naming the file to add ($($warns.Count)):`n$($r.Out)"
    }
    Check ($r.Code -eq 0 -and $r.Out -match '(?m)^plan: shard 1 r\.test\.ps1 90 s$' -and $r.Out -notmatch 'gone\.test\.ps1' -and $r.Out -notmatch '(?m)^plan: .* 500 s$' -and $r.Out -notmatch '(?m)^plan: .* 999 s$') "usable files keep their seconds; a stale or other-case file is ignored (exit $($r.Code)):`n$($r.Out)"
    Check (@([regex]::Matches($r.Out, '(?m)^::warning')).Count -eq $bad.Count) "one warning per test with no usable file, none for the others:`n$($r.Out)"
    # They still run, in the shard the plan gives them.
    $r = Invoke-Runner $d 20 -Shard 1 -Shards 1
    Check ($r.Code -eq 0 -and (& $ran $r) -ceq (@($bad.Keys | Sort-Object -Culture '') -join ',')) "tests with no usable file still run (exit $($r.Code)): $(& $ran $r)"

    # The median of an even count (10, 20, 40, 90: 30) and of one (7); a file with a BOM and CRLF line ends is read.
    $d = New-Fakes 'median-even' @{
        'a.test.ps1' = "exit 0`n"; 'b.test.ps1' = "exit 0`n"; 'c.test.ps1' = "exit 0`n"; 'd.test.ps1' = "exit 0`n"; 'new.test.ps1' = "exit 0`n"
        'test-times.d/a.test.ps1.json' = '{ "seconds": 10 }'; 'test-times.d/b.test.ps1.json' = '{ "seconds": 20 }'
        'test-times.d/c.test.ps1.json' = '{ "seconds": 40 }'; 'test-times.d/d.test.ps1.json' = '{ "seconds": 90 }'
    }
    $r = Invoke-Runner $d 20 -Extra '-PlanOnly'
    Check ($r.Out -match '(?m)^plan: shard 1 new\.test\.ps1 30 s$') "an even count's median is the mean of the middle two, 30 s:`n$($r.Out)"
    $d = New-Fakes 'median-one' @{ 'a.test.ps1' = "exit 0`n"; 'new.test.ps1' = "exit 0`n"; 'test-times.d/a.test.ps1.json' = '{ "seconds": 7 }' }
    [IO.File]::WriteAllText((Join-Path $d 'test-times.d/a.test.ps1.json'), "{`r`n  `"seconds`": 7`r`n}`r`n", (New-Object Text.UTF8Encoding $true))
    $r = Invoke-Runner $d 20 -Extra '-PlanOnly'
    Check ($r.Out -match '(?m)^plan: shard 1 a\.test\.ps1 7 s$' -and $r.Out -match '(?m)^plan: shard 1 new\.test\.ps1 7 s$') "a BOM and CRLF file is read, and one entry is its own median:`n$($r.Out)"

    # An empty or absent test-times.d: every test weighs 60 s, with one warning, and drops no file.
    foreach ($case in @('empty', 'absent')) {
        $files = @{ 'a.test.ps1' = "Write-Host 'ran a'`nexit 0`n"; 'b.test.ps1' = "Write-Host 'ran b'`nexit 0`n"; 'c.test.ps1' = "Write-Host 'ran c'`nexit 0`n" }
        if ($case -eq 'empty') { $files['test-times.d/readme.txt'] = 'x' }
        $d = New-Fakes "times-$case" $files
        $one = Invoke-Runner $d 20 -Shard 1 -Shards 2
        $two = Invoke-Runner $d 20 -Shard 2 -Shards 2
        $all = (@((& $ran $one), (& $ran $two)) -join ',') -split ',' | Sort-Object
        $warns = @([regex]::Matches($one.Out, '(?m)^::warning title=Fleet script tests::no usable time file in .*test-times\.d: every test weighs the same 60 s$'))
        Check ($warns.Count -eq 1 -and @([regex]::Matches($one.Out, '(?m)^::warning')).Count -eq 1 -and ($all -join ',') -ceq 'a,b,c' -and $one.Code -eq 0 -and $two.Code -eq 0) "an $case test-times.d warns once and every test still runs once (1: $(& $ran $one); 2: $(& $ran $two)):`n$($one.Out)"
    }

    # Drift (#2212): a test whose real time is over twice its recorded time and over the floor (default 20 s) above
    # it warns, naming the test, both numbers and the file to update. The thresholds are parameters so the fakes
    # stay seconds long: -DriftMinSeconds 3 stands for the 20 s floor (a recorded 2 s that runs about 9 s warns).
    $sleep8 = "Start-Sleep -Seconds 8`nexit 0`n"
    $d = New-Fakes 'drift' @{
        'slow.test.ps1' = $sleep8
        'quick.test.ps1' = "exit 0`n"
        'floor.test.ps1' = "Start-Sleep -Seconds 5`nexit 0`n"
        'under2x.test.ps1' = "Start-Sleep -Seconds 3`nexit 0`n"
        'new.test.ps1' = $sleep8
        'test-times.d/slow.test.ps1.json' = '{ "seconds": 2 }'
        'test-times.d/quick.test.ps1.json' = '{ "seconds": 10 }'
        'test-times.d/floor.test.ps1.json' = '{ "seconds": 1 }'
        'test-times.d/under2x.test.ps1.json' = '{ "seconds": 4 }'
    }
    $r = Invoke-Runner $d 30 -Extra '-DriftMinSeconds', '3'
    $drift = @([regex]::Matches($r.Out, '(?m)^::warning title=Fleet script tests::(\S+) took .*$') | ForEach-Object { $_.Value })
    $driftNames = @($drift | ForEach-Object { ($_ -split '::')[2] -replace ' took .*$', '' } | Sort-Object)
    Check (($driftNames -join ',') -ceq 'floor.test.ps1,slow.test.ps1') "only the tests over 2x and over the floor warn; not a test with no entry, one that is quick or one under 2x (got $($driftNames -join ',')):`n$($r.Out)"
    $slowWarn = @($drift | Where-Object { $_ -match 'slow\.test\.ps1 took' })
    Check ($slowWarn.Count -eq 1 -and $slowWarn[0] -match 'slow\.test\.ps1 took \d+ s, recorded 2 s' -and $slowWarn[0] -match 'test-times\.d/slow\.test\.ps1\.json') "the warning names the test, both numbers and the file to update:`n$($r.Out)"
    # The real floor: a recorded 1 s test that runs 5 s is 5x but only 4 s over, so it doesn't warn at 20 s.
    $noWarn = Invoke-Runner $d 30
    Check ($noWarn.Out -notmatch '::warning title=Fleet script tests::\S+ took ') "a slow small test under the 20 s floor does not warn:`n$($noWarn.Out)"
    # A shard total over -ShardErrorSeconds is an ::error (and a step summary line); under it, none. Exit stays 0.
    $r = Invoke-Runner $d 30 -Extra '-ShardErrorSeconds', '5'
    Check ($r.Code -eq 0 -and $r.Out -match '::error title=Fleet script tests::shard 1 of 1 took \d+ s, over 5 s') "a shard total over the limit is an error annotation, and the run still passes (exit $($r.Code)):`n$($r.Out)"
    Check ($r.Out -notmatch 'took \d+ s, over 600 s') "the default limit is not reached by a short run"
    Check ($noWarn.Out -notmatch '::error title=Fleet script tests::shard') "a shard total under 600 s is no error:`n$($noWarn.Out)"

    # Over-recorded drift (#2346): a record over -DriftFactor times the measured time and over -DriftMinSeconds above
    # it warns "recorded N s, took M s", naming the file. Real 20 s floor here: 100 against a 2 s test warns, 3 does
    # not (gap under the floor), 1 is the under-record side (no over-recorded warning).
    $d = New-Fakes 'overrec' @{
        'big.test.ps1' = "Start-Sleep -Seconds 2`nexit 0`n"
        'small.test.ps1' = "Start-Sleep -Seconds 2`nexit 0`n"
        'low.test.ps1' = "Start-Sleep -Seconds 2`nexit 0`n"
        'test-times.d/big.test.ps1.json' = '{ "seconds": 100 }'
        'test-times.d/small.test.ps1.json' = '{ "seconds": 3 }'
        'test-times.d/low.test.ps1.json' = '{ "seconds": 1 }'
    }
    $r = Invoke-Runner $d 30
    $over = @([regex]::Matches($r.Out, '(?m)^::warning title=Fleet script tests::(\S+) recorded (\d+) s, took (\d+) s.*$') | ForEach-Object { $_.Value })
    Check ($over.Count -eq 1 -and $over[0] -match 'big\.test\.ps1 recorded 100 s, took \d+ s' -and $over[0] -match 'test-times\.d/big\.test\.ps1\.json') "only the 100 s record against a 2 s test warns, naming the file (got $($over.Count)):`n$($r.Out)"
    Check ($r.Out -notmatch '(?m)^::warning title=Fleet script tests::\S+ took ') "a record of 1 s against a 2 s test is not the over-recorded case and no under-record warning fires under the floor:`n$($r.Out)"

    # -Record (#2346): each passing test's file gets its measured whole seconds (ceil, at least 1), UTF-8 without BOM.
    $fail = "Start-Sleep -Seconds 1`nexit 1`n"
    $d = New-Fakes 'record' @{
        'a.test.ps1' = "Start-Sleep -Seconds 2`nexit 0`n"
        'b.test.ps1' = "exit 0`n"
        'c.test.ps1' = $fail
        'e.test.ps1' = "Start-Sleep -Seconds 2`nexit 0`n"
        'f.test.ps1' = "exit 0`n"
        'g.test.ps1' = "exit 0`n"
        'h.x.test.ps1' = "exit 0`n"
        'test-times.d/a.test.ps1.json' = '{ "seconds": 90, "timeoutSeconds": 55, "note": [1, 2] }'
        'test-times.d/c.test.ps1.json' = '{ "seconds": 7 }'
        'test-times.d/e.test.ps1.json' = 'not json at all'
        'test-times.d/f.test.ps1.json' = '[1, 2]'
    }
    $times = Join-Path $d 'test-times.d'
    $before = @(Get-ChildItem -LiteralPath $times -File | ForEach-Object { "$($_.Name)=$([IO.File]::ReadAllText($_.FullName))" })
    $plain = Invoke-Runner $d 60
    $after = @(Get-ChildItem -LiteralPath $times -File | ForEach-Object { "$($_.Name)=$([IO.File]::ReadAllText($_.FullName))" })
    Check (($before -join '|') -ceq ($after -join '|')) 'without -Record no file in the time folder changes'
    $r = Invoke-Runner $d 60 -Extra '-Record'
    Check ($r.Code -eq 1) "a failing test still makes the -Record run exit 1 (exit $($r.Code))"
    function Read-Time([string] $Name) { $p = Join-Path $times "$Name.json"; if (Test-Path -LiteralPath $p) { [IO.File]::ReadAllText($p) } else { $null } }
    $a = ConvertFrom-Json (Read-Time 'a.test.ps1')
    Check ($a.seconds -ge 2 -and $a.seconds -le 8) "a 2 s test records 2 to 8 whole seconds (got $($a.seconds))"
    Check ($a.timeoutSeconds -eq 55 -and (@($a.note) -join ',') -ceq '1,2') 'timeoutSeconds and unknown keys are kept'
    $b = ConvertFrom-Json (Read-Time 'b.test.ps1')
    Check ($b.seconds -ge 1 -and $b.seconds -le 5) "a test with no file gets one, at least 1 (got $($b.seconds))"
    Check ((Read-Time 'c.test.ps1') -ceq '{ "seconds": 7 }') 'a failed test file is left untouched'
    $e = ConvertFrom-Json (Read-Time 'e.test.ps1')
    Check ($e.seconds -ge 2 -and $e.seconds -le 8 -and @($e.PSObject.Properties).Count -eq 1) 'a bad time file is overwritten with a fresh object'
    $f = ConvertFrom-Json (Read-Time 'f.test.ps1')
    Check ($f.seconds -ge 1 -and $f.seconds -le 5) 'a non-object time file is overwritten'
    Check ($null -ne (Read-Time 'h.x.test.ps1') -and $null -eq (Read-Time 'h.test.ps1')) 'a name with dots is written under its exact name'
    $bytes = [IO.File]::ReadAllBytes((Join-Path $times 'b.test.ps1.json'))
    Check ($bytes.Count -gt 3 -and -not ($bytes[0] -eq 0xEF -and $bytes[1] -eq 0xBB)) 'the time file has no BOM'
    Check ((Read-Time 'b.test.ps1') -match '^\{ "seconds": \d+ \}\s*$') 'a new file is { "seconds": N }'
    Check (@(Get-ChildItem -LiteralPath $times -File | Where-Object { $_.Name -notlike '*.json' }).Count -eq 0) 'no temp file is left behind'
    Check ($r.Out -match 'recorded' -and $r.Out -match 'this machine') "the output says the values are from this machine:`n$($r.Out)"
    $again = Invoke-Runner $d 60 -Extra '-Record'
    Check ((@(Get-ChildItem -LiteralPath $times -File | ForEach-Object { $_.Name }) -join ',') -ceq 'a.test.ps1.json,b.test.ps1.json,c.test.ps1.json,e.test.ps1.json,f.test.ps1.json,g.test.ps1.json,h.x.test.ps1.json') 'a second run adds no stray files'

    # Sharded: only that shard's tests are written.
    $d = New-Fakes 'recshard' @{
        'p.test.ps1' = "exit 0`n"
        'q.test.ps1' = "exit 0`n"
        'test-times.d/p.test.ps1.json' = '{ "seconds": 50 }'
        'test-times.d/q.test.ps1.json' = '{ "seconds": 40 }'
    }
    $r = Invoke-Runner $d 60 -Shard 1 -Shards 2 -Extra '-Record'
    $tp = ConvertFrom-Json (Get-Content -LiteralPath (Join-Path $d 'test-times.d/p.test.ps1.json') -Raw)
    $tq = (Get-Content -LiteralPath (Join-Path $d 'test-times.d/q.test.ps1.json') -Raw)
    Check ($r.Code -eq 0 -and $tp.seconds -le 5 -and $tq -match '"seconds": 40') "-Record with -Shard 1 -Shards 2 writes only shard 1's test (p: $($tp.seconds); q: $tq)"

    # A read-only file: a warning, the other tests are still written, the run still passes.
    $d = New-Fakes 'recro' @{
        'm.test.ps1' = "exit 0`n"
        'n.test.ps1' = "exit 0`n"
        'test-times.d/m.test.ps1.json' = '{ "seconds": 50 }'
        'test-times.d/n.test.ps1.json' = '{ "seconds": 50 }'
    }
    $mf = Join-Path $d 'test-times.d/m.test.ps1.json'
    Set-ItemProperty -LiteralPath $mf -Name IsReadOnly -Value $true
    $r = Invoke-Runner $d 60 -Extra '-Record'
    Set-ItemProperty -LiteralPath $mf -Name IsReadOnly -Value $false
    $tn = ConvertFrom-Json (Get-Content -LiteralPath (Join-Path $d 'test-times.d/n.test.ps1.json') -Raw)
    Check ($r.Code -eq 0 -and $r.Out -match '::warning[^\r\n]*m\.test\.ps1[^\r\n]*(write|record)' -and $tn.seconds -le 5 -and (Get-Content -LiteralPath $mf -Raw) -match '50') "a read-only time file warns, the rest are written and the run passes (exit $($r.Code)):`n$($r.Out)"
    Check (@(Get-ChildItem -LiteralPath (Join-Path $d 'test-times.d') -File | Where-Object { $_.Name -notlike '*.json' }).Count -eq 0) 'a failed write leaves no temp file'

    # Nothing runs under -PlanOnly or -CheckTimes: an error, exit 1, nothing written.
    foreach ($mode in '-PlanOnly', '-CheckTimes') {
        $r = Invoke-Runner $d 60 -Extra '-Record', $mode
        Check ($r.Code -eq 1 -and $r.Out -match '::error title=Fleet script tests::[^\r\n]*nothing') "-Record $mode is an error saying nothing ran (exit $($r.Code)):`n$($r.Out)"
    }

    # The real folder with its real time files: every shard planned inside the run's deadline minus a 180 s margin
    # (70% of the 600 s a shard may take, #2305; the run's deadline, ci.yml's -DeadlineSeconds, is 780 s), and together exactly the folder's
    # test files, each once.
    $ceiling = 420 # 70% of 600 s (#2305): headroom for a slow runner
    # The shard count is ci.yml's (#2100): the fleet job's -Shards, which must equal its matrix, so the planner
    # here, the plan and the jobs that run it cannot drift apart.
    $ci = Get-Content -LiteralPath (Join-Path $PSScriptRoot '..\..\.github\workflows\ci.yml') -Raw
    $shardsArg = [regex]::Match($ci, 'run-fleet-tests\.ps1[^\r\n]*-Shards (\d+)')
    $matrix = [regex]::Match($ci, '(?s)\r?\n  fleet:\r?\n.*?matrix:\s*\n\s*shard: \[([0-9, ]+)\]')
    $n = if ($shardsArg.Success) { [int]$shardsArg.Groups[1].Value } else { 0 }
    $matrixShards = if ($matrix.Success) { @($matrix.Groups[1].Value -split ',' | ForEach-Object { $_.Trim() } | Where-Object { $_ }) } else { @() }
    Check ($n -ge 1 -and (($matrixShards -join ',') -ceq ((1..$n) -join ',')) -and $ci -match 'name: fleet \(\$\{\{ matrix\.shard \}\}/' + $n + '\)') "ci.yml's fleet job: -Shards ($n), the matrix ($($matrixShards -join ',')) and the job name agree"
    if ($n -lt 1) { Write-Host "FAIL: could not read ci.yml's fleet job shard count (-Shards, matrix, name)"; $failed++; $n = 1 }
    $plan = 1..$n | ForEach-Object { Invoke-Runner $PSScriptRoot 20 -Shard $_ -Shards $n -Extra '-PlanOnly' }
    $planned = @([regex]::Matches($plan[0].Out, "(?m)^shard \d+ of ${n}: \d+ files, about (\d+) s") | ForEach-Object { [int]$_.Groups[1].Value })
    $onDisk = @(Get-ChildItem -LiteralPath $PSScriptRoot -File | Where-Object { $_.Name -like '*.test.ps1' -or $_.Name -like 'test-*.ps1' } | ForEach-Object { $_.Name } | Sort-Object)
    $noEntry = @($onDisk | Where-Object { -not (Test-Path -LiteralPath (Join-Path $PSScriptRoot "test-times.d\$_.json") -PathType Leaf) })
    Check ($planned.Count -eq $n -and @($planned | Where-Object { $_ -gt $ceiling }).Count -eq 0) "each of the real folder's $n shards is planned at most $ceiling s ($($planned -join ', ')); tests with no file in scripts/fleet/test-times.d weigh the median; add their measured seconds (a CI run's '-- <name> <n> s' lines): $($noEntry -join ', ')"
    $listed = @([regex]::Matches($plan[0].Out, '(?m)^plan: shard \d+ (\S+) ') | ForEach-Object { $_.Groups[1].Value } | Sort-Object)
    Check (($listed -join '|') -ceq ($onDisk -join '|') -and @($listed | Select-Object -Unique).Count -eq $listed.Count) "the plan covers the folder's test files, each once ($($listed.Count) planned, $($onDisk.Count) on disk)"
    Check ($plan[0].Out -eq $plan[1].Out) "the plan is the same whichever shard asks"

    # #2392: a test started by the runner sees none of git's per-repository variables, whatever the runner's caller had.
    $d = New-Fakes 'gitenv' @{ 'env.test.ps1' = 'Write-Host "gitdir=[$env:GIT_DIR] index=[$env:GIT_INDEX_FILE] author=[$env:GIT_AUTHOR_DATE]"' + "`nexit 0`n" }
    $savedEnv = @{ d = $env:GIT_DIR; i = $env:GIT_INDEX_FILE; a = $env:GIT_AUTHOR_DATE }
    $env:GIT_DIR = 'C:\no\such\.git'; $env:GIT_INDEX_FILE = 'C:\no\such\index'; $env:GIT_AUTHOR_DATE = '2020-01-01T00:00:00Z'
    try { $r = Invoke-Runner $d 20 } finally { $env:GIT_DIR = $savedEnv.d; $env:GIT_INDEX_FILE = $savedEnv.i; $env:GIT_AUTHOR_DATE = $savedEnv.a }
    Check ($r.Code -eq 0 -and $r.Out -match 'gitdir=\[\] index=\[\] author=\[2020-01-01T00:00:00Z\]') "a test sees no GIT_DIR or GIT_INDEX_FILE but keeps GIT_AUTHOR_DATE (exit $($r.Code)):`n$($r.Out)"

    # The hook's MAILCRANE_PREPUSH_* variables are removed too; other variables stay.
    $d = New-Fakes 'hookenv' @{ 'hook.test.ps1' = 'Write-Host "refs=[$env:MAILCRANE_PREPUSH_REFS] hook=[$env:MAILCRANE_PREPUSH_HOOK] force=[$env:MAILCRANE_PREPUSH_FORCE] skip=[$env:MAILCRANE_PREPUSH_SKIP_CLIPPY] other=[$env:MAILCRANE_OTHER_X]"' + "`nexit 0`n" }
    $hookNames = 'MAILCRANE_PREPUSH_REFS', 'MAILCRANE_PREPUSH_HOOK', 'MAILCRANE_PREPUSH_FORCE', 'MAILCRANE_PREPUSH_SKIP_CLIPPY', 'MAILCRANE_OTHER_X'
    $savedHook = @{}; foreach ($n in $hookNames) { $savedHook[$n] = [Environment]::GetEnvironmentVariable($n); [Environment]::SetEnvironmentVariable($n, 'set') }
    try { $r = Invoke-Runner $d 20 } finally { foreach ($n in $hookNames) { [Environment]::SetEnvironmentVariable($n, $savedHook[$n]) } }
    Check ($r.Code -eq 0 -and $r.Out -match 'refs=\[\] hook=\[\] force=\[\] skip=\[\] other=\[set\]') "a test sees no MAILCRANE_PREPUSH_* variable but keeps others (exit $($r.Code)):`n$($r.Out)"

    # -Only (#1588): just the named tests run, a comma-separated string is split, an unknown name is an error naming
    # it and nothing runs.
    $d = New-Fakes 'only' @{
        'one.test.ps1' = "Write-Host 'ran one'`nexit 0`n"
        'two.test.ps1' = "Write-Host 'ran two'`nexit 0`n"
        'three.test.ps1' = "Write-Host 'ran three'`nexit 1`n"
    }
    $r = Invoke-Runner $d 20 -Extra @('-Only', 'one.test.ps1,two.test.ps1')
    Check ($r.Code -eq 0 -and $r.Out -match 'ran one' -and $r.Out -match 'ran two' -and $r.Out -notmatch 'ran three' -and $r.Out -match '2 fleet test scripts passed') "-Only runs just the named tests (exit $($r.Code)):`n$($r.Out)"
    $r = Invoke-Runner $d 20 -Extra @('-Only', 'three.test.ps1')
    Check ($r.Code -eq 1 -and $r.Out -match 'ran three' -and $r.Out -match 'failed: three.test.ps1') "-Only: a red selected test fails the run (exit $($r.Code)):`n$($r.Out)"
    $r = Invoke-Runner $d 20 -Extra @('-Only', 'one.test.ps1,nope.test.ps1')
    Check ($r.Code -eq 1 -and $r.Out -match '-Only names no test in .*nope\.test\.ps1' -and $r.Out -notmatch 'ran one') "-Only: an unknown name is an error naming it, and nothing runs (exit $($r.Code)):`n$($r.Out)"
} finally {
    Remove-Item -Recurse -Force -LiteralPath $root -ErrorAction SilentlyContinue
}
if ($failed -gt 0) { Write-Host "$failed check(s) failed" -ForegroundColor Red; exit 1 }
Write-Host 'ok'
exit 0
