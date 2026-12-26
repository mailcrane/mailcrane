<#
.SYNOPSIS
Tests heavy.ps1's job objects and job records (#1673): -Cancel stops a process whose parent has already
exited (which `taskkill /T` never found), the watchdog stops what a finished run left running, and each
run's job record names its pid and target folder and gets its end and exit code.

.DESCRIPTION
Uses short sleeps, never a real build, on a private mutex and lock file. Exits 1 if a check fails. Every
wait is on a condition with a generous deadline (a loaded machine is slow, not wrong), and every failed check
prints the run's output (#1851).
#>
$ErrorActionPreference = 'Stop'
$heavy = Join-Path $PSScriptRoot 'heavy.ps1'
. (Join-Path $PSScriptRoot 'heavy-jobs.ps1')
. (Join-Path $PSScriptRoot 'heavy-test-free.ps1')   # Set-FreeMB (#2576)
$failed = $false
# Every MAILCRANE_HEAVY_* variable heavy.ps1 reads: cleared here so the caller's (a dev shell inside a real
# heavy job sets some) can't change a check, and put back at the end (#1851).
$envNames = { Get-ChildItem Env: | Where-Object { $_.Name -like 'MAILCRANE_HEAVY_*' -or $_.Name -in 'DEV_SYNC_SEAT', 'CARGO_TARGET_DIR', 'RUSTC_WRAPPER' } }
$savedEnv = @{}
foreach ($v in & $envNames) { $savedEnv[$v.Name] = $v.Value; Remove-Item "Env:\$($v.Name)" }
function Check([bool] $ok, [string] $what, [string] $detail) {
    if ($ok) { Write-Host "ok   $what" } else { Write-Host "FAIL $what"; if ($detail) { Write-Host $detail }; $script:failed = $true }
}

$tmp = Join-Path ([IO.Path]::GetTempPath()) "heavy-jobs-test-$PID"
New-Item -ItemType Directory -Force $tmp | Out-Null
$env:MAILCRANE_HEAVY_MUTEX = "Global\mailcrane-heavy-jobs-test-$PID"
$env:MAILCRANE_HEAVY_LOCK_FILE = Join-Path $tmp 'heavy.lock'
$env:MAILCRANE_HEAVY_WATCH_SECONDS = '1'
$env:MAILCRANE_HEAVY_REFUSALS_FILE = Join-Path $tmp 'refusals.csv'
Set-FreeMB (Join-Path $tmp 'free.txt') 65536
$env:MAILCRANE_HEAVY_FREE_MB_FILE = Join-Path $tmp 'free.txt'
$env:MAILCRANE_HEAVY_FREE_DISK_GB = '500'
$env:DEV_SYNC_SEAT = 'jobs-test-seat'
$env:CARGO_TARGET_DIR = Join-Path $tmp 'target-jobs'

# A grandchild whose parent exits at once: the middle script starts it and returns. The middle script writes
# the grandchild's pid as soon as Start-Process returns, not the grandchild itself once PowerShell has
# started: on a loaded machine that takes seconds, and the 1 s watchdog could stop it first (#1851).
$middle = Join-Path $tmp 'middle.ps1'
"param(`$PidFile) (Start-Process powershell.exe -PassThru -WindowStyle Hidden -ArgumentList @('-NoProfile', '-Command', 'Start-Sleep -Seconds 120')).Id | Set-Content -LiteralPath `$PidFile" | Set-Content $middle
# A run that ends at once can end before its watchdog has opened the run's job object (a slow runner takes
# seconds to start the watchdog's PowerShell and compile the job type); the watchdog then finds no job to stop
# and the leftover lives on (#2381). So each run waits, before it ends, until its watchdog is running and has
# opened the job (idling between polls): the watchdog is a process whose command line is `-Watch <the run's pid>`,
# and the run is one of this script's ancestors. A bounded wait (60 s), never an unbounded one.
$waitWatch = Join-Path $tmp 'wait-watch.ps1'
@'
$ids = @(); $id = $PID
for ($i = 0; $i -lt 8 -and $id -gt 0; $i++) {
    $ids += $id
    $parent = Get-CimInstance Win32_Process -Filter "ProcessId = $id" -ErrorAction SilentlyContinue
    $id = if ($parent) { [int]$parent.ParentProcessId } else { 0 }
}
$until = (Get-Date).AddSeconds(60)
$dog = $null
while (-not $dog -and (Get-Date) -lt $until) {
    $dog = Get-CimInstance Win32_Process -Filter "Name = 'powershell.exe'" -ErrorAction SilentlyContinue | Where-Object {
        $c = "$($_.CommandLine)"; $c -match 'heavy\.ps1' -and ($ids | Where-Object { $c -match "-Watch $_ " })
    } | Select-Object -First 1
    if (-not $dog) { Start-Sleep -Milliseconds 200 }
}
if (-not $dog) { Write-Host 'wait-watch: no watchdog for this run was found within 60 s'; exit 0 }
# The watchdog opens the job in its first poll, after its start-up and the job type's compile (seconds of
# CPU); after that it only sleeps and polls. So it has opened the job once it has used over 1 s of CPU and
# then two samples a second apart each show under 0.3 s more: it is idling between polls.
$idle = 0; $last = $null
while ($idle -lt 2 -and (Get-Date) -lt $until) {
    $proc = Get-Process -Id $dog.ProcessId -ErrorAction SilentlyContinue
    if (-not $proc) { break }
    $cpu = $proc.TotalProcessorTime.TotalSeconds
    if ($null -ne $last -and $cpu -gt 1 -and ($cpu - $last) -lt 0.3) { $idle++ } else { $idle = 0 }
    $last = $cpu
    Start-Sleep -Milliseconds 1000
}
if ($idle -lt 2) { Write-Host 'wait-watch: the watchdog did not settle within 60 s' }
'@ | Set-Content $waitWatch
# The run's command: the middle script, then either a long sleep (to be cancelled) or an end at once.
$top = Join-Path $tmp 'top.ps1'
"param(`$PidFile, [int] `$Sleep) & powershell.exe -NoProfile -ExecutionPolicy Bypass -File '$middle' `$PidFile; & '$($waitWatch.Replace("'", "''"))'; Start-Sleep -Seconds `$Sleep; exit 0" | Set-Content $top
# The run's command for a run that ends at once and leaves a child, with no wait for the watchdog (#2383).
$fastTop = Join-Path $tmp 'fast-top.ps1'
# The child is a plain exe (no PowerShell start-up), so the run is over long before its watchdog, which has
# to start PowerShell and compile the job type, has made its first poll.
$fastChildExe = Join-Path $tmp 'fastchild.exe'
Copy-Item (Join-Path $env:SystemRoot 'System32\PING.EXE') $fastChildExe
"param(`$PidFile) (Start-Process '$fastChildExe' -PassThru -WindowStyle Hidden -ArgumentList '-n', '120', '127.0.0.1').Id | Set-Content -LiteralPath `$PidFile; exit 0" | Set-Content $fastTop
# A stand-in for adb's server, a daemon shared by every seat: ping.exe under adb's name, started by a run
# and left behind.
$adb = Join-Path $tmp 'adb.exe'
Copy-Item (Join-Path $env:SystemRoot 'System32\PING.EXE') $adb
# It also starts an ordinary leftover (second pid file): once the watchdog has stopped that one, it has
# acted, and the check on the daemon doesn't rest on a fixed sleep.
$daemonTop = Join-Path $tmp 'daemon-top.ps1'
"param(`$PidFile, `$LeftFile) (Start-Process powershell.exe -PassThru -WindowStyle Hidden -ArgumentList @('-NoProfile', '-Command', 'Start-Sleep -Seconds 120')).Id | Set-Content -LiteralPath `$LeftFile; (Start-Process '$adb' -PassThru -WindowStyle Hidden -ArgumentList '-n', '120', '127.0.0.1').Id | Set-Content -LiteralPath `$PidFile; & '$($waitWatch.Replace("'", "''"))'; exit 0" | Set-Content $daemonTop

function Start-Run([string] $Name, [int] $Sleep) {
    $pidFile = Join-Path $tmp "$Name.pid"
    $p = Start-Process powershell.exe -PassThru -WindowStyle Hidden -RedirectStandardOutput (Join-Path $tmp "$Name.out") `
        -RedirectStandardError (Join-Path $tmp "$Name.err") -ArgumentList @('-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', $heavy,
        'powershell.exe', '-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', $top, $pidFile, "$Sleep")
    $null = $p.Handle
    $until = (Get-Date).AddSeconds(120)
    while (-not ((Test-Path $pidFile) -and (Get-Content -Raw $pidFile -ErrorAction SilentlyContinue) -match '\d') -and (Get-Date) -lt $until) { Start-Sleep -Milliseconds 200 }
    $grandPid = 0
    if (Test-Path $pidFile) { $t = (Get-Content -Raw $pidFile).Trim(); if ($t) { $grandPid = [int]$t } }
    return [pscustomobject]@{ Process = $p; GrandPid = $grandPid; Name = $Name }
}
function Wait-Gone([int] $Id, [int] $Seconds) {
    if ($Id -le 0) { return $false }
    $until = (Get-Date).AddSeconds($Seconds)
    while ((Get-Process -Id $Id -ErrorAction SilentlyContinue) -and (Get-Date) -lt $until) { Start-Sleep -Milliseconds 200 }
    return -not (Get-Process -Id $Id -ErrorAction SilentlyContinue)
}
# Whether the process with this id and start time (UTC ticks) is gone (#3076): Windows reuses ids, so a later
# process holding the same id isn't the one that was stopped.
function Test-SameProcessAlive([int] $Id, [long] $StartTicks) {
    $q = Get-Process -Id $Id -ErrorAction SilentlyContinue
    if (-not $q) { return $false }
    # The compiler runs as this account, so its start time is readable: one that can't be read is another process.
    try { return $q.StartTime.ToUniversalTime().Ticks -eq $StartTicks } catch { return $false }
}
function Wait-GoneExact([int] $Id, [long] $StartTicks, [int] $Seconds) {
    if ($Id -le 0) { return $false }
    $until = (Get-Date).AddSeconds($Seconds)
    while ((Test-SameProcessAlive $Id $StartTicks) -and (Get-Date) -lt $until) { Start-Sleep -Milliseconds 200 }
    return -not (Test-SameProcessAlive $Id $StartTicks)
}
function Get-Output($Run) {
    (@('out', 'err') | ForEach-Object { $f = Join-Path $tmp "$($Run.Name).$_"; if (Test-Path $f) { Get-Content $f } }) -join "`n"
}

$grandPids = @()
# A process under a reused id isn't the one asked about (#3076): this shell, by its own start time and by another.
$selfStart = (Get-Process -Id $PID).StartTime.ToUniversalTime().Ticks
Check (Test-SameProcessAlive $PID $selfStart) 'a process is alive by its id and start time'
Check (-not (Test-SameProcessAlive $PID ($selfStart - 1))) 'a later process under a reused id is not the one that was stopped'
Check (Wait-GoneExact $PID ($selfStart - 1) 1) 'Wait-GoneExact counts a stopped process as gone though its id is reused'
try {
    # 1. -Cancel stops the whole job, a grandchild whose parent has exited included.
    $run = Start-Run 'cancel' 120
    $grandPids += $run.GrandPid
    $parentGone = $run.GrandPid -and -not (Get-CimInstance Win32_Process -Filter "ProcessId = $($run.GrandPid)" |
            ForEach-Object { Get-Process -Id $_.ParentProcessId -ErrorAction SilentlyContinue })
    Check ($run.GrandPid -gt 0 -and $parentGone) 'the grandchild is running and its parent has exited' (Get-Output $run)
    $lock = Get-Content -Raw $env:MAILCRANE_HEAVY_LOCK_FILE | ConvertFrom-Json
    $record = Get-Content -Raw -ErrorAction SilentlyContinue (Get-HeavyJobRecordPath $env:MAILCRANE_HEAVY_LOCK_FILE ([int]$lock.pid)) | ConvertFrom-Json
    Check ([int]$record.pid -eq [int]$lock.pid -and [long]$record.pidStart -eq [long]$lock.pidStart -and $record.seat -eq 'jobs-test-seat' -and
        $record.target -eq $env:CARGO_TARGET_DIR -and $null -eq $record.endedTicks -and "$($record.command)" -like 'powershell.exe -NoProfile -ExecutionPolicy Bypass -File *') `
        'a running job has its record: pid, seat, target folder, no end yet' ($record | ConvertTo-Json)
    $out = (& powershell.exe -NoProfile -ExecutionPolicy Bypass -File $heavy -Cancel) -join "`n"
    $code = $LASTEXITCODE
    Check ($code -eq 0 -and (Wait-Gone $run.GrandPid 90)) "-Cancel stops a process whose parent had exited (exit $code)" $out
    Check ($run.Process.WaitForExit(90000)) 'the cancelled run has ended' (Get-Output $run)
    $records = @(Get-HeavyJobRecords $env:MAILCRANE_HEAVY_LOCK_FILE | Where-Object { [int]$_.pid -eq [int]$lock.pid })
    Check ($records.Count -eq 1 -and $null -ne $records[0].endedTicks -and $records[0].exit -eq 'cancelled') "a cancelled run's record says so" ($records | ConvertTo-Json)

    # 2. A run that ends by itself: the watchdog stops what it left running, and the record has the exit.
    $run = Start-Run 'leftover' 0
    $grandPids += $run.GrandPid
    Check ($run.GrandPid -gt 0) 'the leftover grandchild started' (Get-Output $run)
    Check ($run.Process.WaitForExit(120000) -and $run.Process.ExitCode -eq 0) 'the run ends by itself with exit 0' (Get-Output $run)
    Check (Wait-Gone $run.GrandPid 90) 'the watchdog stops what a finished run left running' (Get-Output $run)
    # The record is the inner run's (heavy.ps1 relaunches itself in a child): the one after the cancelled run's.
    $records = @(Get-HeavyJobRecords $env:MAILCRANE_HEAVY_LOCK_FILE | Where-Object { [int]$_.pid -ne [int]$lock.pid })
    Check ($records.Count -eq 1 -and $null -ne $records[0].endedTicks -and "$($records[0].exit)" -eq '0' -and
        [long]$records[0].endedTicks -ge [long]$records[0].sinceTicks) "a finished run's record has its end and exit 0" ($records | ConvertTo-Json)
    Check (-not (Test-HeavyJobAlive ([int]$records[0].pid) ([long]$records[0].pidStart))) "a finished run's record reads as not alive"

    # 3. A shared daemon a run started (adb's server) is in its job but left running when the run ends.
    $pidFile = Join-Path $tmp 'daemon.pid'
    $leftFile = Join-Path $tmp 'daemon-left.pid'
    $dRun = [pscustomobject]@{ Name = 'daemon' }
    $p = Start-Process powershell.exe -PassThru -WindowStyle Hidden -RedirectStandardOutput (Join-Path $tmp 'daemon.out') `
        -RedirectStandardError (Join-Path $tmp 'daemon.err') -ArgumentList @('-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', $heavy,
        'powershell.exe', '-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', $daemonTop, $pidFile, $leftFile)
    $null = $p.Handle
    Check ($p.WaitForExit(120000) -and (Test-Path $pidFile) -and (Test-Path $leftFile)) 'the run that starts the daemon ends' (Get-Output $dRun)
    $daemonPid = if ((Test-Path $pidFile) -and (Get-Content -Raw $pidFile) -match '\d') { [int]((Get-Content -Raw $pidFile).Trim()) } else { 0 }
    $leftPid = if ((Test-Path $leftFile) -and (Get-Content -Raw $leftFile) -match '\d') { [int]((Get-Content -Raw $leftFile).Trim()) } else { 0 }
    $grandPids += $daemonPid, $leftPid
    # The watchdog has acted once it has stopped the ordinary leftover; only then does the daemon check mean anything.
    Check ($leftPid -gt 0 -and (Wait-Gone $leftPid 90)) "the watchdog stopped the run's ordinary leftover" (Get-Output $dRun)
    Check ($daemonPid -gt 0 -and (Get-Process -Id $daemonPid -ErrorAction SilentlyContinue)) 'the watchdog leaves a shared daemon (adb) running' (Get-Output $dRun)

    # 3a. (#1686) What a spared daemon started inside the run is spared with it, and an ordinary process's
    # child is not. The stand-in sccache server is a copy of powershell.exe named sccache.exe; it starts a ping
    # (its "rustc") and sleeps. An ordinary leftover starts a ping of its own, the negative case. The watchdog,
    # -Cancel and -Release all stop through Stop-HeavyJobProcesses, so this covers the rule for each.
    $sccExe = Join-Path $tmp 'sccache.exe'
    Copy-Item (Join-Path $env:SystemRoot 'System32\WindowsPowerShell\v1.0\powershell.exe') $sccExe
    $sccDaemon = Join-Path $tmp 'scc-daemon.ps1'
    "param(`$Out, `$ChildFile) `$c = Start-Process '$fastChildExe' -PassThru -WindowStyle Hidden -ArgumentList '-n', '120', '127.0.0.1'; `$c.Id | Set-Content -LiteralPath `$ChildFile; `$PID | Set-Content -LiteralPath `$Out; Start-Sleep -Seconds 120" | Set-Content $sccDaemon
    $ordLeft = Join-Path $tmp 'scc-ordinary.ps1'
    "param(`$Out, `$ChildFile) `$c = Start-Process '$fastChildExe' -PassThru -WindowStyle Hidden -ArgumentList '-n', '120', '127.0.0.1'; `$c.Id | Set-Content -LiteralPath `$ChildFile; `$PID | Set-Content -LiteralPath `$Out; Start-Sleep -Seconds 120" | Set-Content $ordLeft
    $sccTop = Join-Path $tmp 'scc-top.ps1'
    $f = @{}
    foreach ($n in 'sd', 'sc', 'od', 'oc') { $f[$n] = Join-Path $tmp "scc-$n.pid" }
    @"
`$null = Start-Process powershell.exe -WindowStyle Hidden -ArgumentList @('-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', '$ordLeft', '$($f.od)', '$($f.oc)')
`$null = Start-Process '$sccExe' -WindowStyle Hidden -ArgumentList @('-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', '$sccDaemon', '$($f.sd)', '$($f.sc)')
`$until = (Get-Date).AddSeconds(90)
while ((Get-Date) -lt `$until -and -not ((Test-Path '$($f.od)') -and (Test-Path '$($f.oc)') -and (Test-Path '$($f.sd)') -and (Test-Path '$($f.sc)'))) { Start-Sleep -Milliseconds 200 }
& '$($waitWatch.Replace("'", "''"))'
exit 0
"@ | Set-Content $sccTop
    $sRun = [pscustomobject]@{ Name = 'sccache' }
    $p = Start-Process powershell.exe -PassThru -WindowStyle Hidden -RedirectStandardOutput (Join-Path $tmp 'sccache.out') `
        -RedirectStandardError (Join-Path $tmp 'sccache.err') -ArgumentList @('-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', $heavy,
        'powershell.exe', '-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', $sccTop)
    $null = $p.Handle
    Check ($p.WaitForExit(180000)) 'the run that starts the sccache stand-in ends' (Get-Output $sRun)
    $ids = @{}
    foreach ($n in $f.Keys) { $ids[$n] = if ((Test-Path $f[$n]) -and (Get-Content -Raw $f[$n]) -match '\d') { [int]((Get-Content -Raw $f[$n]).Trim()) } else { 0 }; $grandPids += $ids[$n] }
    # Gone leftover = the watchdog has acted.
    Check ($ids.od -gt 0 -and (Wait-Gone $ids.od 90)) "the watchdog stopped the run's ordinary leftover" (Get-Output $sRun)
    Check ($ids.oc -gt 0 -and (Wait-Gone $ids.oc 30)) "an ordinary process's child is stopped too: the rule isn't 'spare everything'" (Get-Output $sRun)
    Check ($ids.sd -gt 0 -and (Get-Process -Id $ids.sd -ErrorAction SilentlyContinue)) 'the watchdog leaves a shared daemon (sccache) running' (Get-Output $sRun)
    Check ($ids.sc -gt 0 -and (Get-Process -Id $ids.sc -ErrorAction SilentlyContinue)) 'and the compiler the daemon started inside the run' (Get-Output $sRun)
    # The creation-time rule, with ids the test makes up: a parent created after its child never spares it.
    Check (Initialize-FleetJob) 'the job type compiles'
    $make = { param([hashtable] $Create, [hashtable] $Parent)
        $c = New-Object 'System.Collections.Generic.Dictionary[int,long]'; foreach ($k in $Create.Keys) { $c[[int]$k] = [long]$Create[$k] }
        $pa = New-Object 'System.Collections.Generic.Dictionary[int,int]'; foreach ($k in $Parent.Keys) { $pa[[int]$k] = [int]$Parent[$k] }
        , @($c, $pa) }
    $sp = New-Object 'System.Collections.Generic.HashSet[int]'; $null = $sp.Add(10)
    $m = & $make @{ 10 = 100; 11 = 200; 12 = 300 } @{ 11 = 10; 12 = 11 }
    Check ([FleetJob]::SparedByAncestry(12, $m[0], $m[1], $sp)) 'a deep chain to a spared daemon is spared (rustc under the server, then a linker)'
    $m = & $make @{ 10 = 500; 11 = 200 } @{ 11 = 10 }
    Check (-not [FleetJob]::SparedByAncestry(11, $m[0], $m[1], $sp)) 'a process whose parent id was reused by a later process is not spared (created before it)'
    $m = & $make @{ 11 = 200 } @{ 11 = 10 }
    Check (-not [FleetJob]::SparedByAncestry(11, $m[0], $m[1], $sp)) 'an orphan whose spared parent is gone is not spared'
    $m = & $make @{ 20 = 100; 21 = 200 } @{ 20 = 21; 21 = 20 }
    Check (-not [FleetJob]::SparedByAncestry(20, $m[0], $m[1], $sp)) 'a cycle of reused ids ends, and spares nothing'

    # 3a2. (#1686, review) cargo -> sccache client -> rustc is stopped on -Cancel while the run is alive; a
    # detached server's compiler (its launcher has exited) is spared. The run waits so the cancel finds its
    # own cargo (the top script) still running, the client's parent.
    $launcher = Join-Path $tmp 'scc-launcher.ps1'
    "param(`$Out, `$ChildFile) Start-Process '$sccExe' -WindowStyle Hidden -ArgumentList @('-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', '$sccDaemon', `$Out, `$ChildFile)" | Set-Content $launcher
    $g = @{}
    foreach ($n in 'sd', 'sc', 'cd', 'cc') { $g[$n] = Join-Path $tmp "scc2-$n.pid" }
    $scc2Top = Join-Path $tmp 'scc2-top.ps1'
    @"
`$null = Start-Process powershell.exe -WindowStyle Hidden -ArgumentList @('-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', '$launcher', '$($g.sd)', '$($g.sc)')
`$null = Start-Process '$sccExe' -WindowStyle Hidden -ArgumentList @('-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', '$sccDaemon', '$($g.cd)', '$($g.cc)')
Start-Sleep -Seconds 120
"@ | Set-Content $scc2Top
    $c2 = [pscustomobject]@{ Name = 'sccache2' }
    $p = Start-Process powershell.exe -PassThru -WindowStyle Hidden -RedirectStandardOutput (Join-Path $tmp 'sccache2.out') `
        -RedirectStandardError (Join-Path $tmp 'sccache2.err') -ArgumentList @('-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', $heavy,
        'powershell.exe', '-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', $scc2Top)
    $null = $p.Handle
    $until = (Get-Date).AddSeconds(120)
    while ((Get-Date) -lt $until -and @($g.Values | Where-Object { -not (Test-Path $_) }).Count -gt 0) { Start-Sleep -Milliseconds 200 }
    $i2 = @{}
    foreach ($n in $g.Keys) { $i2[$n] = if ((Test-Path $g[$n]) -and (Get-Content -Raw $g[$n]) -match '\d') { [int]((Get-Content -Raw $g[$n]).Trim()) } else { 0 }; $grandPids += $i2[$n] }
    Check ($i2.sd -gt 0 -and $i2.sc -gt 0 -and $i2.cd -gt 0 -and $i2.cc -gt 0) 'the detached server and the client, each with a compiler, are running' (Get-Output $c2)
    $out = (& powershell.exe -NoProfile -ExecutionPolicy Bypass -File $heavy -Cancel) -join "`n"
    Check ($i2.cc -gt 0 -and (Wait-Gone $i2.cc 90)) "-Cancel stops the compiler of an sccache client its own cargo started" $out
    Check ($i2.sc -gt 0 -and (Get-Process -Id $i2.sc -ErrorAction SilentlyContinue)) '-Cancel spares the compiler of the detached sccache server' $out
    Check ($p.WaitForExit(90000)) 'the cancelled run has ended' (Get-Output $c2)

    # 3a3. (#1686, review round 2; #3077) The client's compilers that appear only after cargo has been stopped
    # (when the client's parent is gone) are still stopped, every one, and so is the client: a client that lived
    # on would start compilers after the last round. The client waits for its parent (the top script) to go, then
    # starts one compiler every 100 ms. The client is checked gone before its compilers are read, so the list is
    # complete; it may be empty when the client is stopped before it starts one, and the check still holds.
    $lateClient = Join-Path $tmp 'scc3-client.ps1'
    "param(`$Out, `$ChildFile, `$Boss) trap { `$_ | Out-String | Set-Content -LiteralPath (`$Out + '.err'); break }; `$null = [Diagnostics.Process]::Start('$fastChildExe', '-n 1 127.0.0.1'); ([string]`$PID + ' ' + (Get-Process -Id `$PID).StartTime.ToUniversalTime().Ticks) | Set-Content -LiteralPath `$Out; while (Get-Process -Id `$Boss -ErrorAction SilentlyContinue) { Start-Sleep -Milliseconds 5 }; for (`$i = 0; `$i -lt 20; `$i++) { `$c = [Diagnostics.Process]::Start('$fastChildExe', '-n 120 127.0.0.1'); Add-Content -LiteralPath `$ChildFile -Value ([string]`$c.Id + ' ' + `$c.StartTime.ToUniversalTime().Ticks); Start-Sleep -Milliseconds 100 }; Start-Sleep -Seconds 120" | Set-Content $lateClient
    $h = @{ c = Join-Path $tmp 'scc3-c.pid'; k = Join-Path $tmp 'scc3-k.pid' }
    $scc3Top = Join-Path $tmp 'scc3-top.ps1'
    @"
`$null = Start-Process '$sccExe' -WindowStyle Hidden -ArgumentList @('-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', '$lateClient', '$($h.c)', '$($h.k)', `$PID)
Start-Sleep -Seconds 120
"@ | Set-Content $scc3Top
    $c3 = [pscustomobject]@{ Name = 'sccache3' }
    $p3 = Start-Process powershell.exe -PassThru -WindowStyle Hidden -RedirectStandardOutput (Join-Path $tmp 'sccache3.out') `
        -RedirectStandardError (Join-Path $tmp 'sccache3.err') -ArgumentList @('-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', $heavy,
        'powershell.exe', '-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', $scc3Top)
    $null = $p3.Handle
    $until = (Get-Date).AddSeconds(120)
    while ((Get-Date) -lt $until -and -not (Test-Path $h.c)) { Start-Sleep -Milliseconds 200 }
    Start-Sleep -Seconds 1
    $out = (& powershell.exe -NoProfile -ExecutionPolicy Bypass -File $heavy -Cancel) -join "`n"
    # The client itself is stopped once its cargo has gone (#3077), so it can't start a compiler after the last
    # round; every compiler it did start is stopped, checked by id and start time (#3076).
    $clientRow = if (Test-Path $h.c) { (Get-Content -Raw $h.c).Trim() } else { '' }
    $lateClientPid = if ($clientRow -match '^(\d+) (\d+)$') { [int]$Matches[1] } else { 0 }
    $lateClientStart = if ($clientRow -match '^(\d+) (\d+)$') { [long]$Matches[2] } else { 0L }
    $grandPids += $lateClientPid
    Check ($lateClientPid -gt 0 -and (Wait-GoneExact $lateClientPid $lateClientStart 30)) "-Cancel stops the run's own sccache client once its cargo has gone" $out
    $kidRows = @(try { if (Test-Path $h.k) { Get-Content $h.k -ErrorAction Stop | Where-Object { $_ -match '^\d+ \d+$' } | ForEach-Object { , @([int]($_ -split ' ')[0], [long]($_ -split ' ')[1]) } } } catch { })
    $kids = @($kidRows | ForEach-Object { $_[0] })
    $grandPids += $kids
    if (Test-Path ($h.c + '.err')) { Write-Host (Get-Content -Raw ($h.c + '.err')) }
    $until = (Get-Date).AddSeconds(10)
    do { $kidsLeft = @($kidRows | Where-Object { Test-SameProcessAlive $_[0] $_[1] } | ForEach-Object { $_[0] }) } while ($kidsLeft.Count -gt 0 -and (Get-Date) -lt $until -and -not (Start-Sleep -Milliseconds 200))
    Check ($kidsLeft.Count -eq 0) "-Cancel stops every compiler the client starts after its cargo is stopped ($($kids.Count) started)" ($out + " kids=" + ($kids -join ',') + " alive=" + ($kidsLeft -join ',') + " client=$lateClientPid")
    Check ($p3.WaitForExit(90000)) 'the cancelled run has ended' (Get-Output $c3)

    # 3a4. (#3077) A shared sccache server that the run's own client starts mid-run is spared on -Cancel, with its
    # compiler: it serves the other seats. Its parent is the client, itself spared by name, which is stopped.
    $serverClient = Join-Path $tmp 'scc4-client.ps1'
    "param(`$Out, `$ServerOut, `$ServerChild) `$null = Start-Process '$sccExe' -WindowStyle Hidden -ArgumentList @('-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', '$sccDaemon', `$ServerOut, `$ServerChild); ([string]`$PID + ' ' + (Get-Process -Id `$PID).StartTime.ToUniversalTime().Ticks) | Set-Content -LiteralPath `$Out; Start-Sleep -Seconds 120" | Set-Content $serverClient
    $v = @{}
    foreach ($n in 'c', 'sd', 'sc') { $v[$n] = Join-Path $tmp "scc4-$n.pid" }
    $scc4Top = Join-Path $tmp 'scc4-top.ps1'
    @"
`$null = Start-Process '$sccExe' -WindowStyle Hidden -ArgumentList @('-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', '$serverClient', '$($v.c)', '$($v.sd)', '$($v.sc)')
Start-Sleep -Seconds 120
"@ | Set-Content $scc4Top
    $c4 = [pscustomobject]@{ Name = 'sccache4' }
    $p4 = Start-Process powershell.exe -PassThru -WindowStyle Hidden -RedirectStandardOutput (Join-Path $tmp 'sccache4.out') `
        -RedirectStandardError (Join-Path $tmp 'sccache4.err') -ArgumentList @('-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', $heavy,
        'powershell.exe', '-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', $scc4Top)
    $null = $p4.Handle
    $until = (Get-Date).AddSeconds(120)
    while ((Get-Date) -lt $until -and @($v.Values | Where-Object { -not ((Test-Path $_) -and (Get-Content -Raw $_) -match '\d') }).Count -gt 0) { Start-Sleep -Milliseconds 200 }
    $i4 = @{}
    foreach ($n in 'sd', 'sc') { $i4[$n] = if ((Test-Path $v[$n]) -and (Get-Content -Raw $v[$n]) -match '\d') { [int]((Get-Content -Raw $v[$n]).Trim()) } else { 0 }; $grandPids += $i4[$n] }
    $row4 = if (Test-Path $v.c) { (Get-Content -Raw $v.c).Trim() } else { '' }
    $client4 = if ($row4 -match '^(\d+) (\d+)$') { @([int]$Matches[1], [long]$Matches[2]) } else { @(0, 0L) }
    $grandPids += $client4[0]
    Check ($client4[0] -gt 0 -and $i4.sd -gt 0 -and $i4.sc -gt 0) "the client, the server it started and the server's compiler are running" (Get-Output $c4)
    $out = (& powershell.exe -NoProfile -ExecutionPolicy Bypass -File $heavy -Cancel) -join "`n"
    Check ($client4[0] -gt 0 -and (Wait-GoneExact $client4[0] $client4[1] 30)) '-Cancel stops the client that started the server' $out
    Check ($p4.WaitForExit(90000)) 'the cancelled run has ended' (Get-Output $c4)
    Check ($i4.sd -gt 0 -and (Get-Process -Id $i4.sd -ErrorAction SilentlyContinue)) '-Cancel spares the shared server a client started mid-run' $out
    Check ($i4.sc -gt 0 -and (Get-Process -Id $i4.sc -ErrorAction SilentlyContinue)) "and the server's compiler" $out
    # Where a process named in keep sits in the tree (#3077), with ids the test makes up: o ordinary, c client, d daemon.
    $seen = New-Object 'System.Collections.Generic.Dictionary[int,long]'
    $kinds = New-Object 'System.Collections.Generic.Dictionary[int,char]'
    $seen[1] = 100; $kinds[1] = [char]'o'
    $seen[2] = 200; $kinds[2] = [char]'c'
    $seen[3] = 900; $kinds[3] = [char]'o'
    $seen[4] = 100; $kinds[4] = [char]'o'
    $seen[5] = 100; $kinds[5] = [char]'o'
    $alive = New-Object 'System.Collections.Generic.Dictionary[int,long]'
    $alive[1] = 400; $alive[2] = 350; $alive[3] = 950; $alive[4] = 250; $alive[5] = 280
    $now = New-Object 'System.Collections.Generic.Dictionary[int,long]'
    $now[1] = 100; $now[5] = 100
    # 6 and 7: cargo this call tried to stop (it may have exited by itself), last read alive at 250 and gone since;
    # 6 tried at 260, 7 at 260 too but from a creation time (50) that isn't the one seen: another process under its id.
    $seen[6] = 100; $kinds[6] = [char]'o'; $alive[6] = 250
    $seen[7] = 100; $kinds[7] = [char]'o'; $alive[7] = 250
    $tried = New-Object 'System.Collections.Generic.Dictionary[int,long]'
    $stopped = New-Object 'System.Collections.Generic.Dictionary[int,long]'
    $tried[6] = 100; $stopped[6] = 260; $tried[7] = 50; $stopped[7] = 260
    $pa = New-Object 'System.Collections.Generic.Dictionary[int,int]'
    $pa[10] = 1; $pa[11] = 2; $pa[12] = 3; $pa[13] = 99; $pa[14] = 4; $pa[15] = 5; $pa[16] = 6; $pa[17] = 6; $pa[18] = 7
    Check ([FleetJob]::ParentKind(10, 300, $pa, $now, $seen, $kinds, $alive, $tried, $stopped) -eq [char]'o') "one whose parent is the run's cargo is the run's client"
    Check ([FleetJob]::ParentKind(11, 300, $pa, $now, $seen, $kinds, $alive, $tried, $stopped) -eq [char]'c') 'one a client started (seen, even once gone) is a daemon: its parent is spared'
    Check ([FleetJob]::ParentKind(12, 300, $pa, $now, $seen, $kinds, $alive, $tried, $stopped) -eq [char]'d') 'one whose parent id was reused by a later process looks detached'
    Check ([FleetJob]::ParentKind(13, 300, $pa, $now, $seen, $kinds, $alive, $tried, $stopped) -eq [char]'d') 'one whose parent was never seen in the job looks detached'
    Check ([FleetJob]::ParentKind(14, 300, $pa, $now, $seen, $kinds, $alive, $tried, $stopped) -eq [char]'d') 'one whose parent had gone before it was created looks detached (its id may have been reused in between)'
    Check ([FleetJob]::ParentKind(15, 300, $pa, $now, $seen, $kinds, $alive, $tried, $stopped) -eq [char]'?') 'one whose living parent was read just before it was created is placed next round'
    Check ([FleetJob]::ParentKind(16, 300, $pa, $now, $seen, $kinds, $alive, $tried, $stopped) -eq [char]'o') "one the run's cargo started just before this call tried to stop it (stopped or exited) is the run's client, though the cargo is gone (#3083)"
    Check ([FleetJob]::ParentKind(17, 260 + 20000000, $pa, $now, $seen, $kinds, $alive, $tried, $stopped) -eq [char]'d') 'one created more than a second after its parent was stopped looks detached (the id may have been reused)'
    Check ([FleetJob]::ParentKind(18, 300, $pa, $now, $seen, $kinds, $alive, $tried, $stopped) -eq [char]'d') 'a stop noted for another process under the parent id counts for nothing'

    # 3b. A run that ends at once, before its watchdog has even started (#2383): no wait for the watchdog here.
    # The run lets go of its job only once the watchdog holds it, so the child is still stopped.
    # The watchdog waits 8 s before its first poll, so the run (a few seconds) is over by then, however fast
    # this machine is (a test hook: MAILCRANE_HEAVY_WATCH_START_DELAY).
    $env:MAILCRANE_HEAVY_WATCH_START_DELAY = '8'
    try {
    $fastPid = Join-Path $tmp 'fast.pid'
    $fRun = [pscustomobject]@{ Name = 'fast' }
    $p = Start-Process powershell.exe -PassThru -WindowStyle Hidden -RedirectStandardOutput (Join-Path $tmp 'fast.out') `
        -RedirectStandardError (Join-Path $tmp 'fast.err') -ArgumentList @('-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', $heavy,
        'powershell.exe', '-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', $fastTop, $fastPid)
    $null = $p.Handle
    } finally { Remove-Item Env:\MAILCRANE_HEAVY_WATCH_START_DELAY -ErrorAction SilentlyContinue }
    Check ($p.WaitForExit(120000) -and $p.ExitCode -eq 0 -and (Test-Path $fastPid)) 'the run that ends at once ends with exit 0' (Get-Output $fRun)
    $fastChild = if ((Test-Path $fastPid) -and (Get-Content -Raw $fastPid) -match '\d') { [int]((Get-Content -Raw $fastPid).Trim()) } else { 0 }
    $grandPids += $fastChild
    Check ($fastChild -gt 0 -and (Wait-Gone $fastChild 90)) 'the watchdog stops the child of a run that ended before its first poll' (Get-Output $fRun)

    # 4. Stop-HeavyJob with no such job says so and stops nothing.
    Check (-not (Stop-HeavyJob $PID 1)) 'Stop-HeavyJob without a job returns false'
    Check ([bool](Get-Process -Id $PID -ErrorAction SilentlyContinue)) 'and stops nothing'
    # The free-disk check reads the checkout's drive when heavy.ps1 runs from the trusted copy (#2594).
    $dcScripts = Join-Path $tmp 'dc-trusted\scripts\fleet'
    $dcPlain = Join-Path $tmp 'dc-plain\scripts\fleet'
    New-Item -ItemType Directory -Force $dcScripts, $dcPlain | Out-Null
    Set-Content -LiteralPath (Join-Path $dcScripts '.trusted-copy') -Value 'abc'
    Check ((Get-DiskCheckPath $dcScripts 'D:\work\repo') -ceq 'D:\work\repo') 'from the trusted copy the disk check reads the working checkout'
    Check ((Get-DiskCheckPath $dcPlain 'D:\work\repo') -ceq $dcPlain) 'from a checkout the disk check reads the script folder'
    Check ((Get-DiskCheckPath $dcScripts '') -ceq $dcScripts) 'with no working folder the disk check falls back to the script folder'
    $heavySrc = Get-Content -Raw -LiteralPath $heavy
    Check ($heavySrc -match 'GetPathRoot\(\(Get-DiskCheckPath \$PSScriptRoot \(Get-WorkDir\)\)\)') 'heavy.ps1 takes the disk-check drive from Get-DiskCheckPath'
} finally {
    foreach ($g in $grandPids) { if ($g) { Stop-Process -Id $g -Force -ErrorAction SilentlyContinue } }
    # Whatever else runs from this test's own folder (the stand-in sccache.exe and fastchild.exe copies, however
    # many a failed case left, orphaned or not) goes too, so a failure never leaves them behind.
    Get-Process -ErrorAction SilentlyContinue | Where-Object { try { $_.Path -and $_.Path.StartsWith($tmp, [StringComparison]::OrdinalIgnoreCase) } catch { $false } } |
        ForEach-Object { Stop-Process -Id $_.Id -Force -ErrorAction SilentlyContinue }
    & powershell.exe -NoProfile -ExecutionPolicy Bypass -File $heavy -Cancel *> $null
    foreach ($v in & $envNames) { Remove-Item "Env:\$($v.Name)" -ErrorAction SilentlyContinue }
    foreach ($k in $savedEnv.Keys) { try { Set-Item "Env:\$k" $savedEnv[$k] } catch { Write-Host "could not restore $k" } }
    Start-Sleep -Milliseconds 500
    Remove-Item -Recurse -Force $tmp -ErrorAction SilentlyContinue
}

if ($failed) { exit 1 }
Write-Output 'ok'
