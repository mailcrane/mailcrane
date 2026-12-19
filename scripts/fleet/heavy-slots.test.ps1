<#
.SYNOPSIS
Tests heavy.ps1's two slots: two cargo jobs run together when 6 GB is available and take turns when it
isn't, any other job (Gradle first) takes both slots and runs alone, -Status lists both holders, -Cancel
stops your own job in either slot, and the second slot has its own lock file.

.DESCRIPTION
A fake cargo with short sleeps, never a real build. Exits 1 if any check fails.
#>
$ErrorActionPreference = 'Stop'
$here = Split-Path -Parent $MyInvocation.MyCommand.Path
$heavy = Join-Path $here 'heavy.ps1'
$failed = $false
$dir = Join-Path ([IO.Path]::GetTempPath()) "heavy-slots-test-$PID"
New-Item -ItemType Directory -Force $dir | Out-Null
# Their own mutexes and lock files, so the tests never wait behind (or block) a real build.
$env:MAILCRANE_HEAVY_MUTEX = "Global\mailcrane-heavy-slots-test-$PID"
# Never the machine's real sccache: a probe or restart of the shared server under real jobs (#1841).
$savedNoSccache = $env:MAILCRANE_HEAVY_NO_SCCACHE
$env:MAILCRANE_HEAVY_NO_SCCACHE = '1'
$env:MAILCRANE_HEAVY_LOCK_FILE = Join-Path $dir 'heavy.lock'
$env:MAILCRANE_HEAVY_WATCH_SECONDS = '1'
$env:MAILCRANE_HEAVY_REFUSALS_FILE = Join-Path $dir 'refusals.csv'
$env:MAILCRANE_HEAVY_MEMORY_POLL_SECONDS = '1'
$env:MAILCRANE_HEAVY_POLL_SECONDS = '1'
$env:DEV_SYNC_SEAT = 'slots-seat'
$freeFile = Join-Path $dir 'free.txt'
$env:MAILCRANE_HEAVY_FREE_MB_FILE = $freeFile
# The machine's own disk never decides a case (#1636).
$env:MAILCRANE_HEAVY_FREE_DISK_GB = '500'
# A failed check prints $detail under its FAIL line (#1636).
function Check([bool]$ok, [string]$what, [string]$detail) {
    if ($ok) { Write-Host "ok   $what" } else { Write-Host "FAIL $what"; if ($detail) { Write-Host $detail }; $script:failed = $true }
}
# Each run's name, exit code and output, then the step log, indented for a FAIL line.
function Format-Runs($Runs, [string] $Log) {
    $lines = @(foreach ($r in @($Runs)) {
        $code = if ($r.HasExited) { $r.ExitCode } else { 'still running' }
        "     run $($r.RunName): exit $code"
        foreach ($f in $r.OutFile, $r.ErrFile) { if (Test-Path $f) { Get-Content $f | ForEach-Object { "       $_" } } }
    })
    if ($Log -and (Test-Path $Log)) { $lines += '     step log:'; $lines += @(Get-Content $Log | ForEach-Object { "       $_" }) }
    return ($lines -join "`n")
}
# An atomic swap, so a heavy.ps1 reading the file at that moment never fails the write (#2576).
. (Join-Path $here 'heavy-test-free.ps1')
function Set-Free([int] $MB) { Set-FreeMB $freeFile $MB }

# #2576: rewriting the free file while heavy.ps1's Get-FreeMB reads it never fails the write, and the reader sees a
# written value every time (never 0, never an unknown, which is also what a failed read gives: no earlier reading
# stands in). The reader is a second runspace running Get-FreeMB and Read-HeavyFreeFile as the scripts define them
# (taken from their own text, so a change there is what is tested). The writes start only once the reader has read, and
# the check needs reads taken while they ran.
function Get-FunctionText([string] $Path, [string] $Name) {
    $a = [Management.Automation.Language.Parser]::ParseFile($Path, [ref]$null, [ref]$null)
    $f = $a.Find({ param($n) $n -is [Management.Automation.Language.FunctionDefinitionAst] -and $n.Name -eq $Name }, $true)
    if ($f) { $f.Extent.Text } else { $null }
}
$getFree = Get-FunctionText $heavy 'Get-FreeMB'
$readFile = Get-FunctionText (Join-Path $here 'heavy-log.ps1') 'Read-HeavyFreeFile'
Check ([bool]$getFree -and [bool]$readFile) 'heavy.ps1 defines Get-FreeMB and heavy-log.ps1 defines Read-HeavyFreeFile'
if ($getFree -and $readFile) {
    Set-Free 4000
    $state = [hashtable]::Synchronized(@{ Stop = $false; Reads = 0; Bad = @() })
    $rs = [runspacefactory]::CreateRunspace(); $rs.Open()
    $ps = [powershell]::Create(); $ps.Runspace = $rs
    $null = $ps.AddScript({
        param($State, [string] $Def)
        . ([scriptblock]::Create($Def))
        while (-not $State.Stop) {
            $v = Get-FreeMB
            $State.Reads++
            if ($v -ne 4000 -and $v -ne 7000) { $State.Bad += "$v" }
            Start-Sleep -Milliseconds 1
        }
    }).AddArgument($state).AddArgument("$readFile`n$getFree")
    $async = $ps.BeginInvoke()
    $clock = [Diagnostics.Stopwatch]::StartNew()
    while ($state.Reads -lt 1 -and $clock.Elapsed.TotalSeconds -lt 20) { Start-Sleep -Milliseconds 5 }
    $readsBefore = $state.Reads
    $writeErrors = @()
    for ($i = 0; $i -lt 200; $i++) {
        try { Set-Free $(if ($i % 2) { 4000 } else { 7000 }) } catch { $writeErrors += $_.Exception.Message }
        Start-Sleep -Milliseconds 2
    }
    $readsDuring = $state.Reads - $readsBefore
    $state.Stop = $true
    $null = $ps.EndInvoke($async)
    $ps.Dispose(); $rs.Dispose()
    Check ($writeErrors.Count -eq 0) '200 rewrites of the free file while Get-FreeMB reads it: no write throws' ($writeErrors | Select-Object -First 3 | Out-String)
    Check ($readsBefore -gt 0 -and $readsDuring -ge 10) "the reader read before the writes and during them ($readsBefore before, $readsDuring during)"
    Check ($state.Bad.Count -eq 0) "every read in the meantime was a written value (bad: $((@($state.Bad) | Select-Object -First 5) -join ','))"
}

# A step that logs its start and end (name, log and length come from T_NAME, T_LOG, T_MS), and fake cargos
# (named cargo.bat, so heavy.ps1 sees a cargo job) that run it.
$step = Join-Path $dir 'step.ps1'
# Two steps run at once on the same log, so a write retries while the other holds it (#1636); a line still
# not written after 10 tries ends the step with exit 97, a failure the checks show.
@'
function Write-StepLog([string] $Line) {
    for ($try = 1; $try -le 10; $try++) {
        try { [IO.File]::AppendAllText($env:T_LOG, "$Line`r`n"); return } catch { Start-Sleep -Milliseconds 50 }
    }
    [Console]::Error.WriteLine("step: couldn't write the log ($Line)"); exit 97
}
Write-StepLog ("start $env:T_NAME " + [DateTime]::UtcNow.Ticks)
Start-Sleep -Milliseconds ([int]$env:T_MS)
Write-StepLog ("end $env:T_NAME " + [DateTime]::UtcNow.Ticks)
'@ | Set-Content -Encoding utf8 $step
$fakeCargo = Join-Path $dir 'cargo.bat'
"@echo off`r`npowershell.exe -NoProfile -ExecutionPolicy Bypass -File `"$step`"" | Set-Content -Encoding ascii $fakeCargo

# Starts a heavy.ps1 run of the given kind: cargo (`cargo test`), ci (`cargo xtask ci`) or other.
function Start-Run([string] $Kind, [string] $Name, [string] $Log, [int] $Ms = 3000) {
    $env:T_NAME = $Name; $env:T_LOG = $Log; $env:T_MS = "$Ms"
    $argList = @('-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', $heavy)
    switch ($Kind) {
        'cargo' { $argList += @($fakeCargo, 'test') }
        'ci' { $argList += @($fakeCargo, 'xtask', 'ci') }
        default { $argList += @('powershell.exe', '-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', $step) }
    }
    # Output kept in files for Format-Runs; $p.Handle read at once keeps ExitCode readable.
    $base = Join-Path $dir "run-$Name-$([guid]::NewGuid().ToString('N'))"
    $p = Start-Process powershell.exe -PassThru -WindowStyle Hidden -RedirectStandardOutput "$base.out" -RedirectStandardError "$base.err" -ArgumentList $argList
    $null = $p.Handle
    $p | Add-Member -NotePropertyMembers @{ RunName = $Name; OutFile = "$base.out"; ErrFile = "$base.err" }
    return $p
}
function Wait-LogLine([string] $Log, [string] $Pattern, [int] $Seconds = 60) {
    $until = (Get-Date).AddSeconds($Seconds)
    while ((Get-Date) -lt $until) {
        if ((Test-Path $Log) -and (Get-Content $Log | Where-Object { $_ -like $Pattern })) { return $true }
        Start-Sleep -Milliseconds 300
    }
    return $false
}
function Read-Times([string] $Log) {
    $times = @{}
    foreach ($line in @(Get-Content $Log -ErrorAction SilentlyContinue)) {
        $w = $line -split ' '
        $times["$($w[0]) $($w[1])"] = [long]$w[2]
    }
    return $times
}
# Two runs, in either start order, never overlap.
function Test-Disjoint($t, [string] $X, [string] $Y) {
    return ($t.Count -ge 4 -and ($t["start $Y"] -ge $t["end $X"] -or $t["start $X"] -ge $t["end $Y"]))
}
function Get-NewLog { return (Join-Path $dir "log-$([guid]::NewGuid().ToString('N')).txt") }

# 1. Two cargo jobs run together with 7000 MB available (over the 6 GB second-slot gate, #1971).
Set-Free 7000
$log = Get-NewLog
$p = @((Start-Run 'cargo' 'a' $log 12000), (Start-Run 'cargo' 'b' $log 12000))
$p | Wait-Process -Timeout 120 -ErrorAction SilentlyContinue
$t = Read-Times $log
$ok = ($t.Count -eq 4 -and $t['start a'] -lt $t['end b'] -and $t['start b'] -lt $t['end a'])
Check $ok 'two cargo jobs overlap when 6 GB is available' (Format-Runs $p $log)

# 2. With 4000 MB (over the 2 GB floor, under 6 GB) the second waits for the first, in either order.
Set-Free 4000
$log = Get-NewLog
$p = @((Start-Run 'cargo' 'a' $log), (Start-Run 'cargo' 'b' $log))
$p | Wait-Process -Timeout 90 -ErrorAction SilentlyContinue
Check (Test-Disjoint (Read-Times $log) 'a' 'b') 'two cargo jobs take turns under 6 GB available' (Format-Runs $p $log)

# 3. The 6 GB gate holds for slot 1 too: A (slot 1) and B (slot 2) run on 7000 MB, memory falls to 4000 MB,
#    A ends, and C must wait for B instead of taking the free slot 1.
Set-Free 7000
$log = Get-NewLog
$pa = Start-Run 'cargo' 'a' $log 4000
$null = Wait-LogLine $log 'start a *'
$pb = Start-Run 'cargo' 'b' $log 14000
$null = Wait-LogLine $log 'start b *'
Set-Free 4000
$pc = Start-Run 'cargo' 'c' $log 1000
@($pa, $pb, $pc) | Wait-Process -Timeout 120 -ErrorAction SilentlyContinue
$t = Read-Times $log
Check ($t.Count -eq 6 -and (Test-Disjoint $t 'b' 'c')) 'a third cargo job does not take the freed slot while another runs and memory is under 6 GB' (Format-Runs @($pa, $pb, $pc) $log)

# 4. Any other job takes both slots: it never overlaps a cargo job, whichever starts first.
Set-Free 7000
$log = Get-NewLog
$p = @((Start-Run 'other' 'x' $log), (Start-Run 'cargo' 'c' $log))
$p | Wait-Process -Timeout 90 -ErrorAction SilentlyContinue
Check (Test-Disjoint (Read-Times $log) 'x' 'c') 'no cargo job overlaps an exclusive (non-cargo) job' (Format-Runs $p $log)
# Cargo first, in both slots: when the short one ends, the exclusive job takes slot 1 and waits for slot 2,
# and -Status already names it.
$log = Get-NewLog
$pc1 = Start-Run 'cargo' 'c1' $log 35000
$null = Wait-LogLine $log 'start c1 *'
$pc = Start-Run 'cargo' 'c' $log 60000
$null = Wait-LogLine $log 'start c *'
$px = Start-Run 'other' 'x' $log 1000
$until = (Get-Date).AddSeconds(90)
$seen = $false
while ((Get-Date) -lt $until -and -not $seen) {
    $st = (& powershell.exe -NoProfile -ExecutionPolicy Bypass -File $heavy -Status) -join "`n"
    $seen = ($st -match 'running powershell\.exe') -and ([regex]::Matches($st, 'heavy: held by')).Count -eq 2
    if (-not $seen) { Start-Sleep -Milliseconds 500 }
}
if (-not $seen) { Write-Host "last -Status: $st"; Write-Host ((Get-Content $log) -join ' | '); Get-ChildItem $dir -Filter 'heavy*.lock' | ForEach-Object { Write-Host "$($_.Name): $(Get-Content $_.FullName -Raw)" } }
Check $seen 'an exclusive job waiting for slot 2 is already named in -Status'
@($pc1, $pc, $px) | Wait-Process -Timeout 180 -ErrorAction SilentlyContinue
Check (Test-Disjoint (Read-Times $log) 'x' 'c') 'an exclusive job waits for a running cargo job (cargo first)' (Format-Runs @($pc1, $pc, $px) $log)

# 5. `cargo xtask ci` may run Gradle, so it takes both slots like Gradle does.
$log = Get-NewLog
$p = @((Start-Run 'cargo' 'c' $log), (Start-Run 'ci' 'ci' $log))
$p | Wait-Process -Timeout 90 -ErrorAction SilentlyContinue
Check (Test-Disjoint (Read-Times $log) 'c' 'ci') 'cargo xtask ci never overlaps another cargo job' (Format-Runs $p $log)
Remove-Item Env:\T_NAME, Env:\T_LOG, Env:\T_MS -ErrorAction SilentlyContinue

# 6. -Status lists both holders, the second slot has its own lock file, and -Cancel stops a job in either slot.
Set-Free 7000
$sleeper = Join-Path $dir 'sleep.ps1'
'Start-Sleep -Seconds 60' | Set-Content -Encoding utf8 $sleeper
New-Item -ItemType Directory -Force (Join-Path $dir 'long') | Out-Null
$fakeLong = Join-Path $dir 'long\cargo.bat'
"@echo off`r`npowershell.exe -NoProfile -ExecutionPolicy Bypass -File `"$sleeper`"" | Set-Content -Encoding ascii $fakeLong
$lock2 = $env:MAILCRANE_HEAVY_LOCK_FILE -replace '\.lock$', '-2.lock'
$longs = foreach ($n in 1, 2) {
    Start-Process powershell.exe -PassThru -WindowStyle Hidden -ArgumentList @('-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', $heavy, $fakeLong)
    $until = (Get-Date).AddSeconds(40)
    while ((Get-Date) -lt $until -and -not (Test-Path $(if ($n -eq 1) { $env:MAILCRANE_HEAVY_LOCK_FILE } else { $lock2 }))) { Start-Sleep -Milliseconds 500 }
}
Check ((Test-Path $env:MAILCRANE_HEAVY_LOCK_FILE) -and (Test-Path $lock2)) 'each running cargo job has its own lock file (heavy.lock and heavy-2.lock)'
$status = (& powershell.exe -NoProfile -ExecutionPolicy Bypass -File $heavy -Status) -join "`n"
Check (([regex]::Matches($status, 'heavy: held by')).Count -eq 2) '-Status names both holders'
$out = (& powershell.exe -NoProfile -ExecutionPolicy Bypass -File $heavy -Cancel) -join "`n"
Check ($LASTEXITCODE -eq 0 -and (([regex]::Matches($out, 'cancelled')).Count -eq 2)) '-Cancel stops this seat''s jobs in both slots'
$until = (Get-Date).AddSeconds(60)
while ((Get-Date) -lt $until -and ((Test-Path $env:MAILCRANE_HEAVY_LOCK_FILE) -or (Test-Path $lock2))) { Start-Sleep -Milliseconds 250 }
Check (-not (Test-Path $env:MAILCRANE_HEAVY_LOCK_FILE) -and -not (Test-Path $lock2)) 'both lock files are gone after -Cancel'
$longs | Stop-Process -Force -ErrorAction SilentlyContinue

# 7. -Release with no holder says so.
$env:DEV_SYNC_SEAT = 'lead'
$out = (& powershell.exe -NoProfile -ExecutionPolicy Bypass -File $heavy -Release) -join "`n"
Check ($LASTEXITCODE -eq 0 -and $out -match 'no holder') '-Release with both slots free reports no holder'

Remove-Item Env:\MAILCRANE_HEAVY_MUTEX, Env:\MAILCRANE_HEAVY_LOCK_FILE, Env:\MAILCRANE_HEAVY_WATCH_SECONDS, Env:\MAILCRANE_HEAVY_FREE_MB_FILE, Env:\MAILCRANE_HEAVY_FREE_DISK_GB -ErrorAction SilentlyContinue
if ($null -eq $savedNoSccache) { Remove-Item Env:\MAILCRANE_HEAVY_NO_SCCACHE -ErrorAction SilentlyContinue } else { $env:MAILCRANE_HEAVY_NO_SCCACHE = $savedNoSccache }
Remove-Item -Recurse -Force $dir -ErrorAction SilentlyContinue
if ($failed) { exit 1 }
Write-Host 'all heavy slot tests passed'
exit 0
