<#
.SYNOPSIS
Tests heavy.ps1's two slots: two cargo jobs run together when 4 GB is available and take turns when it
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
$env:MAILCRANE_HEAVY_LOCK_FILE = Join-Path $dir 'heavy.lock'
$env:MAILCRANE_HEAVY_WATCH_SECONDS = '1'
$env:MAILCRANE_HEAVY_REFUSALS_FILE = Join-Path $dir 'refusals.csv'
$env:MAILCRANE_HEAVY_MEMORY_POLL_SECONDS = '1'
$env:MAILCRANE_HEAVY_POLL_SECONDS = '1'
$env:DEV_SYNC_SEAT = 'slots-seat'
$freeFile = Join-Path $dir 'free.txt'
$env:MAILCRANE_HEAVY_FREE_MB_FILE = $freeFile
function Check([bool]$ok, [string]$what) {
    if ($ok) { Write-Host "ok   $what" } else { Write-Host "FAIL $what"; $script:failed = $true }
}
function Set-Free([int] $MB) { "$MB" | Set-Content $freeFile }

# A step that logs its start and end, and a fake cargo (cargo.bat, so heavy.ps1 sees a cargo job) running it.
$step = Join-Path $dir 'step.ps1'
@'
param($Name, $Log)
Add-Content -Path $Log -Value ("start $Name " + [DateTime]::UtcNow.Ticks)
Start-Sleep -Milliseconds 3000
Add-Content -Path $Log -Value ("end $Name " + [DateTime]::UtcNow.Ticks)
'@ | Set-Content -Encoding utf8 $step
$fakeCargo = Join-Path $dir 'cargo.bat'
"@echo off`r`npowershell.exe -NoProfile -ExecutionPolicy Bypass -File `"$step`" %1 %2" | Set-Content -Encoding ascii $fakeCargo

# Runs the named jobs, started 1 s apart, and returns when each started and ended (ticks), by name.
function Invoke-Jobs([string[]] $Names, [string] $Kind) {
    $log = Join-Path $dir "log-$([guid]::NewGuid().ToString('N')).txt"
    $procs = foreach ($n in $Names) {
        $argList = @('-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', $heavy)
        if ($Kind -eq 'cargo') { $argList += @($fakeCargo, $n, $log) }
        else { $argList += @('powershell.exe', '-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', $step, $n, $log) }
        Start-Process powershell.exe -PassThru -WindowStyle Hidden -ArgumentList $argList
        Start-Sleep -Seconds 1
    }
    $procs | Wait-Process -Timeout 90 -ErrorAction SilentlyContinue
    $times = @{}
    foreach ($line in @(Get-Content $log -ErrorAction SilentlyContinue)) {
        $w = $line -split ' '
        $times["$($w[0]) $($w[1])"] = [long]$w[2]
    }
    return $times
}

# 1. Two cargo jobs run together with 6000 MB available (over the 4 GB second-slot gate).
Set-Free 6000
$t = Invoke-Jobs @('a', 'b') 'cargo'
Check ($t.Count -eq 4 -and $t['start b'] -lt $t['end a']) 'two cargo jobs overlap when 4 GB is available'

# 2. With 3000 MB (over the 1.5 GB floor, under 4 GB) the second waits for the first.
Set-Free 3000
$t = Invoke-Jobs @('a', 'b') 'cargo'
Check ($t.Count -eq 4 -and $t['start b'] -ge $t['end a']) 'two cargo jobs take turns under 4 GB available'

# 3. Any other job takes both slots: it never overlaps a cargo job, in either order.
Set-Free 6000
$log = Join-Path $dir 'mixed.txt'
$other = Start-Process powershell.exe -PassThru -WindowStyle Hidden -ArgumentList @(
    '-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', $heavy, 'powershell.exe', '-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', $step, 'x', $log)
Start-Sleep -Seconds 1
$cargo = Start-Process powershell.exe -PassThru -WindowStyle Hidden -ArgumentList @(
    '-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', $heavy, $fakeCargo, 'c', $log)
@($other, $cargo) | Wait-Process -Timeout 90 -ErrorAction SilentlyContinue
$m = @{}
foreach ($line in @(Get-Content $log)) { $w = $line -split ' '; $m["$($w[0]) $($w[1])"] = [long]$w[2] }
Check ($m.Count -eq 4 -and $m['start c'] -ge $m['end x']) 'no cargo job starts while an exclusive (non-cargo) job runs, even with 6000 MB available'

# 4. -Status lists both holders, the second slot has its own lock file, and -Cancel stops a job in either slot.
Set-Free 6000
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
Start-Sleep -Seconds 2
Check (-not (Test-Path $env:MAILCRANE_HEAVY_LOCK_FILE) -and -not (Test-Path $lock2)) 'both lock files are gone after -Cancel'
$longs | Stop-Process -Force -ErrorAction SilentlyContinue

# 5. -Release with no holder says so.
$env:DEV_SYNC_SEAT = 'lead'
$out = (& powershell.exe -NoProfile -ExecutionPolicy Bypass -File $heavy -Release) -join "`n"
Check ($LASTEXITCODE -eq 0 -and $out -match 'no holder') '-Release with both slots free reports no holder'

Remove-Item Env:\MAILCRANE_HEAVY_MUTEX, Env:\MAILCRANE_HEAVY_LOCK_FILE, Env:\MAILCRANE_HEAVY_WATCH_SECONDS, Env:\MAILCRANE_HEAVY_FREE_MB_FILE -ErrorAction SilentlyContinue
Remove-Item -Recurse -Force $dir -ErrorAction SilentlyContinue
if ($failed) { exit 1 }
Write-Host 'all heavy slot tests passed'
exit 0
