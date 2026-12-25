<#
.SYNOPSIS
Tests heavy.ps1's known servers and -Status (#1210): `cargo xtask dev-mail` builds inside the mutex and
serves outside it, -Cancel and its caller going away still stop the server, every other command is
unchanged, and -Status names the holder and its age, with HEAVY-STUCK (exit 10) over 15 minutes.

.DESCRIPTION
A fake cargo, never a real build. Exits 1 if any check fails.
#>
$ErrorActionPreference = 'Stop'
$here = Split-Path -Parent $MyInvocation.MyCommand.Path
$heavy = Join-Path $here 'heavy.ps1'
$failed = $false
# Its own mutex and lock file, so the tests never wait behind (or block) a real build.
$env:MAILCRANE_HEAVY_MUTEX = "Global\mailcrane-heavy-server-test-$PID"
# Never the machine's real sccache: a probe or restart of the shared server under real jobs (#1841).
$savedNoSccache = $env:MAILCRANE_HEAVY_NO_SCCACHE
$env:MAILCRANE_HEAVY_NO_SCCACHE = '1'
$lockDir = Join-Path ([IO.Path]::GetTempPath()) "heavy-server-test-$PID"
New-Item -ItemType Directory -Force $lockDir | Out-Null
$env:MAILCRANE_HEAVY_LOCK_FILE = Join-Path $lockDir 'heavy.lock'
$env:MAILCRANE_HEAVY_WATCH_SECONDS = '1'
$env:MAILCRANE_HEAVY_REFUSALS_FILE = Join-Path $lockDir 'refusals.csv'
# The machine's own memory and disk never decide a case (#1636).
$plentyFile = Join-Path $lockDir 'free-mb.txt'
'65536' | Set-Content $plentyFile
$env:MAILCRANE_HEAVY_FREE_MB_FILE = $plentyFile
$env:MAILCRANE_HEAVY_FREE_DISK_GB = '500'
# A failed check prints $detail under its FAIL line (#1636).
function Check([bool]$ok, [string]$what, [string]$detail) {
    if ($ok) { Write-Host "ok   $what" } else { Write-Host "FAIL $what"; if ($detail) { Write-Host $detail }; $script:failed = $true }
}
# heavy.ps1 in the background with its output kept in files; $p.Handle read at once keeps ExitCode.
$runCount = 0
function Start-HeavyRun([string[]] $HeavyArgs) {
    $script:runCount++
    $out = Join-Path $lockDir "run-$($script:runCount).out"
    $err = Join-Path $lockDir "run-$($script:runCount).err"
    $p = Start-Process powershell.exe -PassThru -WindowStyle Hidden -RedirectStandardOutput $out -RedirectStandardError $err `
        -ArgumentList (@('-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', $heavy) + $HeavyArgs)
    $null = $p.Handle
    $p | Add-Member -NotePropertyMembers @{ OutFile = $out; ErrFile = $err }
    return $p
}
# A background run's exit code and output, indented for a FAIL line.
function Format-Run($Run) {
    $code = if ($Run.HasExited) { $Run.ExitCode } else { 'still running' }
    $lines = @("     exit $code") + @(foreach ($f in $Run.OutFile, $Run.ErrFile) { if (Test-Path $f) { Get-Content $f | ForEach-Object { "       $_" } } })
    return ($lines -join "`n")
}
function Invoke-Heavy {
    $out = (& powershell.exe -NoProfile -ExecutionPolicy Bypass -File $heavy @args) -join "`n"
    return [pscustomobject]@{ Code = $LASTEXITCODE; Out = $out }
}
function Test-MutexFree {
    $started = Get-Date
    $r = Invoke-Heavy powershell.exe -NoProfile -Command 'exit 0'
    return ($r.Code -eq 0 -and ((Get-Date) - $started).TotalSeconds -lt 30)
}
function Get-Descendants([int] $Id) {
    foreach ($c in @(Get-CimInstance Win32_Process -Filter "ParentProcessId = $Id" -ErrorAction SilentlyContinue)) {
        $c
        Get-Descendants ([int]$c.ProcessId)
    }
}
# The fake server process (the sleep) under a heavy.ps1 run (#3011). It writes its own pid to a file as soon as it
# runs, and this waits on that file, with a bound: a scan of the process tree (a CIM query per level) took over a
# minute on a loaded runner, long enough for a server that sleeps a fixed time to end before -Cancel ran.
function Find-Serve([string] $PidFile) {
    $until = (Get-Date).AddSeconds(90)
    do {
        $text = if (Test-Path -LiteralPath $PidFile) { (Get-Content -LiteralPath $PidFile -ErrorAction SilentlyContinue) -join '' } else { '' }
        if ($text -match '^\s*(\d+)\s*$') {
            $proc = Get-Process -Id ([int]$Matches[1]) -ErrorAction SilentlyContinue
            if ($proc) { return [pscustomobject]@{ ProcessId = $proc.Id } }
        }
        Start-Sleep -Milliseconds 200
    } while ((Get-Date) -lt $until)
    return $null
}
function Wait-Gone([int] $Id) {
    $until = (Get-Date).AddSeconds(20)
    while ((Get-Process -Id $Id -ErrorAction SilentlyContinue) -and (Get-Date) -lt $until) { Start-Sleep -Milliseconds 300 }
    return -not (Get-Process -Id $Id -ErrorAction SilentlyContinue)
}

# A fake cargo logs each call, and whether the lock file exists while it runs. As a server (any call but
# `build`) it sleeps, unless MAILCRANE_FAKE_CARGO_QUICK is set; a build fails with MAILCRANE_FAKE_CARGO_FAIL.
$fakeCargo = Join-Path $lockDir 'cargo.bat'
$cargoLog = Join-Path $lockDir 'calls.log'
$env:MAILCRANE_FAKE_CARGO_LOG = $cargoLog
@(
    '@echo off',
    'set lock=no',
    'if exist "%MAILCRANE_HEAVY_LOCK_FILE%" set lock=yes',
    '>> "%MAILCRANE_FAKE_CARGO_LOG%" echo %* ^| lock=%lock% heavy=%MAILCRANE_HEAVY%',
    'set "args= %* "',
    'if not "%args: build =%"=="%args%" goto build',
    'if defined MAILCRANE_FAKE_CARGO_QUICK exit 0',
    'powershell.exe -NoProfile -Command "$PID | Set-Content \"%MAILCRANE_FAKE_SERVE_PIDFILE%\"; Start-Sleep -Seconds 600"',
    'exit 0',
    ':build',
    'if defined MAILCRANE_FAKE_CARGO_FAIL exit 1',
    'exit 0'
) | Set-Content -Encoding ascii $fakeCargo
function Read-CargoLog { if (Test-Path $cargoLog) { @(Get-Content $cargoLog) } else { @() } }
function Start-Server([string] $Seat) {
    Remove-Item -Force $cargoLog -ErrorAction SilentlyContinue
    $script:servePidFile = Join-Path $lockDir "serve-$($script:runCount + 1).pid"
    $env:MAILCRANE_FAKE_SERVE_PIDFILE = $script:servePidFile
    $env:DEV_SYNC_SEAT = $Seat
    $p = Start-HeavyRun @($fakeCargo, 'xtask', 'dev-mail', '--new-mail-every', '5')
    Remove-Item Env:\DEV_SYNC_SEAT, Env:\MAILCRANE_FAKE_SERVE_PIDFILE
    $until = (Get-Date).AddSeconds(30)
    while (-not (Read-CargoLog | Where-Object { $_ -match '^xtask ' }) -and (Get-Date) -lt $until) { Start-Sleep -Milliseconds 300 }
    return $p
}

try {
    # 1. `cargo xtask dev-mail`: two builds inside the mutex, then the server outside it.
    $server = Start-Server 'test-seat'
    $calls = @(Read-CargoLog)
    Check ($calls.Count -eq 3) "cargo xtask dev-mail makes three cargo calls: two builds, then the server (saw: $($calls -join ' / '))" (Format-Run $server)
    Check ($calls.Count -ge 1 -and $calls[0] -match '^build --manifest-path \S+\\core\\Cargo\.toml --package xtask \| lock=yes heavy=1') "the first build, xtask, runs inside the mutex (saw: $($calls[0]))"
    Check ($calls.Count -ge 2 -and $calls[1] -match '^build --manifest-path \S+\\core\\Cargo\.toml -p mailcrane-testkit --bin dev-mail \| lock=yes heavy=1') "the second build, the dev-mail binary, runs inside the mutex (saw: $($calls[1]))"
    Check ($calls.Count -ge 3 -and $calls[2] -match '^xtask dev-mail --new-mail-every 5 \| lock=no heavy=$') "the server runs with its own arguments, outside the mutex (saw: $($calls[2]))"
    Check (-not $server.HasExited -and -not (Test-Path $env:MAILCRANE_HEAVY_LOCK_FILE)) 'while the server runs, no holder is recorded'
    Check (Test-MutexFree) 'while the server runs, the mutex is free for the next heavy job'
    $r = Invoke-Heavy -Status
    Check ($r.Code -eq 0 -and $r.Out -match 'the slot is free' -and $r.Out -match 'server outside the slot: test-seat \(pid \d+\) running .*xtask dev-mail') "-Status shows the slot free and lists the server (exit $($r.Code)): $($r.Out)"

    # 2. -Cancel stops your own server, and only yours.
    $serve = Find-Serve $servePidFile
    $env:DEV_SYNC_SEAT = 'other-seat'
    $r = Invoke-Heavy -Cancel
    Remove-Item Env:\DEV_SYNC_SEAT
    Check ($r.Code -eq 1 -and $serve -and (Get-Process -Id $serve.ProcessId -ErrorAction SilentlyContinue)) "-Cancel from another seat leaves the server running (exit $($r.Code)): $($r.Out)"
    $env:DEV_SYNC_SEAT = 'test-seat'
    $r = Invoke-Heavy -Cancel
    Remove-Item Env:\DEV_SYNC_SEAT
    Check ($r.Code -eq 0 -and $r.Out -match 'stopped the server' -and $serve -and (Wait-Gone ([int]$serve.ProcessId))) "-Cancel from its seat stops the server (exit $($r.Code)): $($r.Out)"
    Check (-not (Get-ChildItem -LiteralPath $lockDir -Filter 'heavy.lock.server-*')) 'the stopped server leaves no record'
    if ($serve) { Stop-Process -Id $serve.ProcessId -Force -ErrorAction SilentlyContinue }
    Stop-Process -Id $server.Id -Force -ErrorAction SilentlyContinue

    # 3. Its caller going away still stops the server (the watchdog), so no orphan keeps the ports.
    $server = Start-Server 'test-seat'
    $serve = Find-Serve $servePidFile
    Stop-Process -Id $server.Id -Force
    Check ($serve -and (Wait-Gone ([int]$serve.ProcessId))) 'the server stops when its caller goes away'
    if ($serve) { Stop-Process -Id $serve.ProcessId -Force -ErrorAction SilentlyContinue }

    # 4. `cargo [options] run ... --bin dev-mail -- <server args>` builds with the same options, without the
    #    server's.
    $env:MAILCRANE_FAKE_CARGO_QUICK = '1'
    Remove-Item -Force $cargoLog -ErrorAction SilentlyContinue
    $r = Invoke-Heavy $fakeCargo run --quiet -p mailcrane-testkit --bin dev-mail '--' --state x
    $calls = @(Read-CargoLog)
    Check ($r.Code -eq 0 -and $calls.Count -eq 2 -and $calls[0] -match '^build --quiet -p mailcrane-testkit --bin dev-mail \| lock=yes' -and $calls[1] -match '^run --quiet -p mailcrane-testkit --bin dev-mail -- --state x \| lock=no') "cargo run --bin dev-mail builds inside the mutex, serves outside (saw: $($calls -join ' / '))"
    Remove-Item -Force $cargoLog -ErrorAction SilentlyContinue
    $null = Invoke-Heavy $fakeCargo run --bin=dev-mail
    $calls = @(Read-CargoLog)
    Check ($calls.Count -eq 2 -and $calls[0] -match '^build --bin=dev-mail \| lock=yes') "cargo run --bin=dev-mail is a server too (saw: $($calls -join ' / '))"
    Remove-Item -Force $cargoLog -ErrorAction SilentlyContinue
    $null = Invoke-Heavy $fakeCargo +stable -q --manifest-path x\Cargo.toml run --bin dev-mail
    $calls = @(Read-CargoLog)
    Check ($calls.Count -eq 2 -and $calls[0] -match '^\+stable -q --manifest-path x\\Cargo\.toml build --bin dev-mail \| lock=yes') "cargo's own options before run are skipped and kept (saw: $($calls -join ' / '))"
    Remove-Item -Force $cargoLog -ErrorAction SilentlyContinue
    $null = Invoke-Heavy $fakeCargo +stable xtask dev-mail
    $calls = @(Read-CargoLog)
    Check ($calls.Count -eq 3 -and $calls[0] -match '^\+stable build --manifest-path .* --package xtask \| lock=yes') "a toolchain before xtask carries over to its builds (saw: $($calls -join ' / '))"

    # 5. A failed build never starts the server, and returns the build's exit code.
    $env:MAILCRANE_FAKE_CARGO_FAIL = '1'
    Remove-Item -Force $cargoLog -ErrorAction SilentlyContinue
    $r = Invoke-Heavy $fakeCargo xtask dev-mail
    $calls = @(Read-CargoLog)
    Check ($r.Code -eq 1 -and $calls.Count -eq 1 -and $r.Out -match 'the server was not started') "a failed build stops there: exit 1, no second build, no server (exit $($r.Code), saw: $($calls -join ' / '))"
    Remove-Item Env:\MAILCRANE_FAKE_CARGO_FAIL

    # 6. Every other command is unchanged: run once, inside the mutex.
    foreach ($cmd in @(@('test', '-p', 'mailcrane-store'), @('xtask', 'ci'), @('run', '-p', 'xtask'), @('run', '--bin', 'other'), @('-q', 'test'))) {
        Remove-Item -Force $cargoLog -ErrorAction SilentlyContinue
        $r = Invoke-Heavy $fakeCargo @cmd
        $calls = @(Read-CargoLog)
        Check ($r.Code -eq 0 -and $calls.Count -eq 1 -and $calls[0] -match ('^' + [regex]::Escape($cmd -join ' ') + ' \| lock=yes heavy=1')) "cargo $($cmd -join ' ') runs once, inside the mutex (saw: $($calls -join ' / '))"
    }
    Remove-Item Env:\MAILCRANE_FAKE_CARGO_QUICK

    # 7. -Status: the holder and its age; over 15 minutes, HEAVY-STUCK with the pid and seat, exit 10.
    Remove-Item -Force $env:MAILCRANE_HEAVY_LOCK_FILE -ErrorAction SilentlyContinue
    $r = Invoke-Heavy -Status
    Check ($r.Code -eq 0 -and $r.Out -match 'the slot is free') "-Status with no holder: free, exit 0 (exit $($r.Code))"
    $env:DEV_SYNC_SEAT = 'test-seat'
    $holder = Start-HeavyRun @('powershell.exe', '-NoProfile', '-Command', 'Start-Sleep -Seconds 60')
    Remove-Item Env:\DEV_SYNC_SEAT
    $until = (Get-Date).AddSeconds(15)
    while (-not (Test-Path $env:MAILCRANE_HEAVY_LOCK_FILE) -and (Get-Date) -lt $until) { Start-Sleep -Milliseconds 200 }
    $r = Invoke-Heavy -Status
    Check ($r.Code -eq 0 -and $r.Out -match 'held by test-seat \(pid \d+\) running powershell.exe .*, 0 min' -and $r.Out -notmatch 'HEAVY-STUCK') "-Status names a fresh holder and its age, exit 0 (exit $($r.Code)): $($r.Out)" (Format-Run $holder)
    $env:DEV_SYNC_SEAT = 'test-seat'
    $null = Invoke-Heavy -Cancel
    Remove-Item Env:\DEV_SYNC_SEAT
    Stop-Process -Id $holder.Id -Force -ErrorAction SilentlyContinue
    # A live holder (this test's own process, so it isn't stale) recorded some minutes ago.
    $meStart = (Get-Process -Id $PID).StartTime.ToUniversalTime().Ticks
    function Write-FakeHolder([double] $MinutesAgo) {
        [pscustomobject]@{
            pid = $PID; pidStart = $meStart; parentPid = $PID; parentStart = $meStart; seat = 'stuck-seat'
            command = 'cargo xtask dev-mail'; sinceTicks = [DateTime]::UtcNow.AddMinutes(-$MinutesAgo).Ticks
        } | ConvertTo-Json -Compress | Set-Content -Encoding utf8 $env:MAILCRANE_HEAVY_LOCK_FILE
    }
    Write-FakeHolder 20
    $r = Invoke-Heavy -Status
    Check ($r.Code -eq 10 -and $r.Out -match "HEAVY-STUCK: pid $PID, seat stuck-seat, held 20 min \(over 15\): cargo xtask dev-mail" -and $r.Out -notmatch 'looks stale') "-Status flags a 20-minute hold as HEAVY-STUCK with pid and seat, exit 10 (exit $($r.Code)): $($r.Out)"
    Write-FakeHolder 10
    $r = Invoke-Heavy -Status
    Check ($r.Code -eq 0 -and $r.Out -match 'held by stuck-seat .*, 10 min' -and $r.Out -notmatch 'HEAVY-STUCK') "-Status leaves a 10-minute hold unflagged, exit 0 (exit $($r.Code))"
    Write-FakeHolder 15.5
    $r = Invoke-Heavy -Status
    Check ($r.Code -eq 10) "-Status flags a hold just over 15 minutes, though it shows 15 min (exit $($r.Code))"
    Write-FakeHolder 10
    $env:MAILCRANE_HEAVY_STUCK_MINUTES = '5'
    $r = Invoke-Heavy -Status
    Check ($r.Code -eq 10 -and $r.Out -match 'over 5\)') "MAILCRANE_HEAVY_STUCK_MINUTES changes the limit (exit $($r.Code))"
    Remove-Item Env:\MAILCRANE_HEAVY_STUCK_MINUTES
    'not json' | Set-Content -Encoding utf8 $env:MAILCRANE_HEAVY_LOCK_FILE
    $r = Invoke-Heavy -Status
    Check ($r.Code -eq 11 -and $r.Out -match "can't read the lock file") "-Status reports an unreadable lock file, not a free slot, exit 11 (exit $($r.Code))"
} finally {
    Remove-Item Env:\MAILCRANE_FAKE_CARGO_QUICK, Env:\MAILCRANE_FAKE_SERVE_PIDFILE, Env:\MAILCRANE_FAKE_CARGO_FAIL, Env:\MAILCRANE_FAKE_CARGO_LOG, Env:\MAILCRANE_HEAVY_STUCK_MINUTES -ErrorAction SilentlyContinue
    Get-CimInstance Win32_Process -Filter "Name = 'powershell.exe'" -ErrorAction SilentlyContinue |
        Where-Object { $_.CommandLine -match [regex]::Escape($lockDir) } |
        ForEach-Object { Stop-Process -Id $_.ProcessId -Force -ErrorAction SilentlyContinue }
    Remove-Item -Recurse -Force $lockDir -ErrorAction SilentlyContinue
    Remove-Item Env:\MAILCRANE_HEAVY_MUTEX, Env:\MAILCRANE_HEAVY_LOCK_FILE, Env:\MAILCRANE_HEAVY_WATCH_SECONDS, Env:\MAILCRANE_HEAVY_REFUSALS_FILE, Env:\MAILCRANE_HEAVY_FREE_MB_FILE, Env:\MAILCRANE_HEAVY_FREE_DISK_GB -ErrorAction SilentlyContinue
    if ($null -eq $savedNoSccache) { Remove-Item Env:\MAILCRANE_HEAVY_NO_SCCACHE -ErrorAction SilentlyContinue } else { $env:MAILCRANE_HEAVY_NO_SCCACHE = $savedNoSccache }
}

if ($failed) { exit 1 }
Write-Host 'all heavy.ps1 server and -Status tests passed'
exit 0
