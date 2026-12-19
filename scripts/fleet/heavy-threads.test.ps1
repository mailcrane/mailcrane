<#
.SYNOPSIS
Tests heavy.ps1's low-memory limits (#1971): every job gets CARGO_BUILD_JOBS=4 and a Gradle command
--max-workers=2 (right after its gradlew) unless the caller set them, every job waits while less than 2 GB is available and starts as
soon as there is enough, and a wait that runs out exits 3.

.DESCRIPTION
A fake cargo and a fake gradlew, never a real build; the memory reading comes from a file. Exits 1 if any
check fails.
#>
$ErrorActionPreference = 'Stop'
$here = Split-Path -Parent $MyInvocation.MyCommand.Path
$heavy = Join-Path $here 'heavy.ps1'
. (Join-Path $here 'heavy-test-free.ps1')
$failed = $false
$saved = @{}
$names = 'CARGO_BUILD_JOBS', 'DEV_SYNC_SEAT', 'MAILCRANE_HEAVY_MUTEX', 'MAILCRANE_HEAVY_LOCK_FILE', 'MAILCRANE_HEAVY_WATCH_SECONDS',
    'MAILCRANE_HEAVY_REFUSALS_FILE', 'MAILCRANE_HEAVY_FREE_MB_FILE', 'MAILCRANE_HEAVY_FREE_DISK_GB', 'MAILCRANE_HEAVY_NO_SCCACHE',
    'MAILCRANE_HEAVY_MEMORY_POLL_SECONDS', 'MAILCRANE_HEAVY_MAX_WAIT_SECONDS', 'MAILCRANE_FAKE_LOG', 'RUSTC_WRAPPER',
    'MAILCRANE_HEAVY_MIN_FREE_MB', 'MAILCRANE_HEAVY_MIN_FREE_MB_OTHER', 'MAILCRANE_HEAVY_MIN_FREE_MB_SECOND'
foreach ($n in $names) { $saved[$n] = [Environment]::GetEnvironmentVariable($n) }
# The defaults under test, whatever this seat exports.
Remove-Item Env:\MAILCRANE_HEAVY_MIN_FREE_MB, Env:\MAILCRANE_HEAVY_MIN_FREE_MB_OTHER, Env:\MAILCRANE_HEAVY_MIN_FREE_MB_SECOND -ErrorAction SilentlyContinue
# Its own mutex and lock file, so the tests never wait behind (or block) a real build.
$env:MAILCRANE_HEAVY_MUTEX = "Global\mailcrane-heavy-threads-test-$PID"
$dir = Join-Path ([IO.Path]::GetTempPath()) "heavy-threads-test-$PID"
New-Item -ItemType Directory -Force $dir | Out-Null
$env:MAILCRANE_HEAVY_LOCK_FILE = Join-Path $dir 'heavy.lock'
$env:MAILCRANE_HEAVY_WATCH_SECONDS = '1'
$env:MAILCRANE_HEAVY_REFUSALS_FILE = Join-Path $dir 'refusals.csv'
$env:MAILCRANE_HEAVY_FREE_DISK_GB = '500'
$env:MAILCRANE_HEAVY_NO_SCCACHE = '1'
$env:MAILCRANE_HEAVY_MEMORY_POLL_SECONDS = '1'
$env:DEV_SYNC_SEAT = 'threads-seat'
Remove-Item Env:\RUSTC_WRAPPER -ErrorAction SilentlyContinue
$freeFile = Join-Path $dir 'free-mb.txt'
$env:MAILCRANE_HEAVY_FREE_MB_FILE = $freeFile
$log = Join-Path $dir 'fake.log'
$env:MAILCRANE_FAKE_LOG = $log
function Check([bool]$ok, [string]$what, [string]$detail) {
    if ($ok) { Write-Host "ok   $what" } else { Write-Host "FAIL $what"; if ($detail) { Write-Host $detail }; $script:failed = $true }
}

$fakeCargo = Join-Path $dir 'cargo.bat'
@('@echo off', '>> "%MAILCRANE_FAKE_LOG%" echo cargo jobs=[%CARGO_BUILD_JOBS%] %*', 'exit /b 0') | Set-Content -Encoding ascii $fakeCargo
$fakeGradle = Join-Path $dir 'gradlew.bat'
@('@echo off', '>> "%MAILCRANE_FAKE_LOG%" echo gradle %*', 'exit /b 0') | Set-Content -Encoding ascii $fakeGradle
# A gradlew that fails with 3, one in a folder with spaces, and one the test deletes before the stop.
New-Item -ItemType Directory -Force (Join-Path $dir 'fail'), (Join-Path $dir 'with space'), (Join-Path $dir 'gone') | Out-Null
$failGradle = Join-Path $dir 'fail\gradlew.bat'
@('@echo off', '>> "%MAILCRANE_FAKE_LOG%" echo gradle %*', 'if "%1"=="--stop" exit /b 0', 'exit /b 3') | Set-Content -Encoding ascii $failGradle
$spaceGradle = Join-Path $dir 'with space\gradlew.bat'
Copy-Item $fakeGradle $spaceGradle
$goneGradle = Join-Path $dir 'gone\gradlew.bat'
Copy-Item $fakeGradle $goneGradle
# A gradlew that logs the thread limit its build (cargo-ndk, say) would inherit.
New-Item -ItemType Directory -Force (Join-Path $dir 'env') | Out-Null
$envGradle = Join-Path $dir 'env\gradlew.bat'
@('@echo off', '>> "%MAILCRANE_FAKE_LOG%" echo gradle-env jobs=[%CARGO_BUILD_JOBS%] %*', 'exit /b 0') | Set-Content -Encoding ascii $envGradle

# Every line the fakes logged, the daemon stop included.
function Read-RawLog { if (Test-Path $log) { @(Get-Content $log | ForEach-Object { $_.TrimEnd() }) } else { @() } }
# The calls the command made, without the daemon stop heavy.ps1 runs after every Gradle job (rule 52).
function Read-Log { if (Test-Path $log) { @(Get-Content $log | ForEach-Object { $_.TrimEnd() } | Where-Object { $_ -notmatch '^gradle.* --stop$' -and $_ -ne 'gradle --stop' }) } else { @() } }
# One heavy.ps1 run: the given free memory (a number, or text that isn't one) and environment.
function Invoke-Case([string] $FreeMB, [hashtable] $EnvVars, [string[]] $Command) {
    Remove-Item -Force $log -ErrorAction SilentlyContinue
    Remove-Item Env:\CARGO_BUILD_JOBS, Env:\MAILCRANE_HEAVY_MAX_WAIT_SECONDS, Env:\GRADLE_OPTS, Env:\JAVA_OPTS -ErrorAction SilentlyContinue
    Set-FreeMB $freeFile $FreeMB
    foreach ($k in $EnvVars.Keys) { Set-Item "Env:\$k" $EnvVars[$k] }
    $started = Get-Date
    $ErrorActionPreference = 'Continue'
    $out = (& powershell.exe -NoProfile -ExecutionPolicy Bypass -File $heavy @Command 2>&1) -join "`n"
    $code = $LASTEXITCODE
    $ErrorActionPreference = 'Stop'
    return [pscustomobject]@{ Code = $code; Out = $out; Seconds = ((Get-Date) - $started).TotalSeconds; Log = @(Read-Log) }
}
function Format-Case($R) {
    $lines = @("     exit $($R.Code), $([int]$R.Seconds) s") + @($R.Out -split "`n" | ForEach-Object { "       $_" })
    $lines += '     the command saw:'; $lines += @($R.Log | ForEach-Object { "       $_" })
    return ($lines -join "`n")
}

try {
    # 1. A cargo job gets CARGO_BUILD_JOBS=4; the caller's own value wins.
    $r = Invoke-Case '65536' @{} @($fakeCargo, 'test', '-p', 'x')
    Check ($r.Code -eq 0 -and $r.Log.Count -eq 1 -and $r.Log[0] -eq 'cargo jobs=[4] test -p x') 'a cargo job runs with CARGO_BUILD_JOBS=4' (Format-Case $r)
    $r = Invoke-Case '65536' @{ CARGO_BUILD_JOBS = '7' } @($fakeCargo, 'clippy')
    Check ($r.Code -eq 0 -and $r.Log.Count -eq 1 -and $r.Log[0] -eq 'cargo jobs=[7] clippy') 'a CARGO_BUILD_JOBS the caller set is kept' (Format-Case $r)

    # Every job gets it, not only cargo (#1971 review): a cargo inside cmd /c, and Gradle's own cargo build.
    $r = Invoke-Case '65536' @{} @('cmd.exe', '/c', $fakeCargo, 'build')
    Check ($r.Code -eq 0 -and $r.Log.Count -eq 1 -and $r.Log[0] -eq 'cargo jobs=[4] build') 'a cargo inside cmd /c runs with CARGO_BUILD_JOBS=4' (Format-Case $r)
    $r = Invoke-Case '65536' @{} @($envGradle, 'assembleDebug')
    Check ($r.Code -eq 0 -and $r.Log.Count -eq 1 -and $r.Log[0] -eq 'gradle-env jobs=[4] assembleDebug --max-workers=2') 'a Gradle job passes CARGO_BUILD_JOBS=4 to its build' (Format-Case $r)

    # 2. A Gradle command gets --max-workers=2, at the end; one that sets it (either form) is left alone.
    $r = Invoke-Case '65536' @{} @($fakeGradle, ':app:testDebugUnitTest', '--tests', 'X')
    Check ($r.Code -eq 0 -and $r.Log.Count -eq 1 -and $r.Log[0] -eq 'gradle :app:testDebugUnitTest --tests X --max-workers=2') 'a Gradle command runs with --max-workers=2' (Format-Case $r)
    $r = Invoke-Case '65536' @{} @($fakeGradle, 'lintDebug', '--max-workers=6')
    Check ($r.Code -eq 0 -and $r.Log.Count -eq 1 -and $r.Log[0] -eq 'gradle lintDebug --max-workers=6') 'a --max-workers=N the caller set is kept, and not doubled' (Format-Case $r)
    $r = Invoke-Case '65536' @{} @($fakeGradle, 'lintDebug', '--max-workers', '3')
    Check ($r.Code -eq 0 -and $r.Log.Count -eq 1 -and $r.Log[0] -eq 'gradle lintDebug --max-workers 3') 'a "--max-workers N" the caller set is kept' (Format-Case $r)
    # Set through GRADLE_OPTS (#1977 review): the flag would override it, so none is added.
    $r = Invoke-Case '65536' @{ GRADLE_OPTS = '-Dorg.gradle.workers.max=4' } @($fakeGradle, 'lintDebug')
    Check ($r.Code -eq 0 -and $r.Log.Count -eq 1 -and $r.Log[0] -eq 'gradle lintDebug') 'org.gradle.workers.max in GRADLE_OPTS is kept, with no --max-workers added' (Format-Case $r)
    # gradlew as one whole argument: the flag goes right after it, so it never lands on a later command.
    $r = Invoke-Case '65536' @{} @('cmd.exe', '/c', $fakeGradle, 'assembleDebug')
    Check ($r.Code -eq 0 -and $r.Log.Count -eq 1 -and $r.Log[0] -eq 'gradle --max-workers=2 assembleDebug') 'gradlew as one whole argument (cmd /c gradlew.bat) gets --max-workers=2 right after it' (Format-Case $r)
    $r = Invoke-Case '65536' @{} @('cmd.exe', '/c', $fakeGradle, 'assembleDebug', '&&', $fakeCargo, 'check')
    Check ($r.Code -eq 0 -and $r.Log.Count -eq 2 -and $r.Log[0] -eq 'gradle --max-workers=2 assembleDebug' -and $r.Log[1] -eq 'cargo jobs=[4] check') 'a command after gradlew does not get --max-workers' (Format-Case $r)
    # gradlew inside a longer string: run as it is, with a note; the daemon stop uses the gradlew token itself (#1972).
    $r = Invoke-Case '65536' @{} @('cmd.exe', '/c', "`"$fakeGradle`" assembleDebug")
    Check ($r.Code -eq 0 -and $r.Log.Count -eq 1 -and $r.Log[0] -eq 'gradle assembleDebug' -and $r.Out -match "as a separate argument, so --max-workers=2 wasn't added") 'gradlew inside a longer string runs unchanged, with a note, and exits with the build code' (Format-Case $r)
    Check (@(Read-RawLog | Where-Object { $_ -eq 'gradle --stop' }).Count -eq 1) 'and the daemons are stopped with the gradlew token' (Format-Case $r)
    # A failing build in that form exits with its own code, and the stop still runs.
    $r = Invoke-Case '65536' @{} @('cmd.exe', '/c', "`"$failGradle`" assembleDebug")
    Check ($r.Code -eq 3 -and @(Read-RawLog | Where-Object { $_ -eq 'gradle --stop' }).Count -eq 1) 'a failing build in a longer string exits 3, and the stop still runs' (Format-Case $r)
    # A path with spaces in the quoted token: the stop gets the whole path.
    $r = Invoke-Case '65536' @{} @('powershell.exe', '-NoProfile', '-Command', "& '$spaceGradle' assembleDebug; exit `$LASTEXITCODE")
    Check ($r.Code -eq 0 -and @(Read-RawLog | Where-Object { $_ -eq 'gradle --stop' }).Count -eq 1) 'a gradlew path with spaces is stopped whole' (Format-Case $r)
    # No token that resolves (./gradlew after a cd inside the command): the stop is skipped with a note, the build's code kept.
    $r = Invoke-Case '65536' @{} @('cmd.exe', '/c', 'cd . & exit 4 & ./gradlew lintDebug')
    Check ($r.Code -eq 4 -and $r.Out -match "couldn't pick out gradlew" -and $r.Out -match 'rule 52') 'a gradlew that resolves to no file skips the stop with a note and keeps the exit code' (Format-Case $r)
    # A token that resolves but is gone when the stop runs: a note, the exit code unchanged.
    $r = Invoke-Case '65536' @{} @('cmd.exe', '/c', "`"$goneGradle`" assembleDebug & del `"$goneGradle`"")
    Check ($r.Code -eq 0 -and $r.Out -match "heavy: couldn't stop the Gradle daemons:") 'a stop that fails is a note and never changes the exit code' (Format-Case $r)
    # A relative token after a cd names another directory's wrapper: no stop. One glued to && is still found.
    $r = Invoke-Case '65536' @{} @('cmd.exe', '/c', 'cd . && gradlew.bat assembleDebug')
    Check ($r.Code -ne 0 -and $r.Out -match "couldn't pick out gradlew") 'a relative gradlew after a cd gets no stop' (Format-Case $r)
    $r = Invoke-Case '65536' @{} @('cmd.exe', '/c', "`"$fakeGradle`"&&echo done")
    Check (@(Read-RawLog | Where-Object { $_ -eq 'gradle --stop' }).Count -eq 1) 'a token glued to && is picked out' (Format-Case $r)
    # A name that merely contains gradlew is no token: no stop is run, and the note says so.
    $r = Invoke-Case '65536' @{} @('cmd.exe', '/c', 'echo mygradlew.bat')
    Check ($r.Code -eq 0 -and $r.Out -match "couldn't pick out gradlew" -and @(Read-RawLog).Count -eq 0) 'mygradlew.bat is not a gradlew token' (Format-Case $r)

    # 3. Under 2 GB available a non-Gradle job waits and says why; above the fail-fast margin it waits out the
    #    budget and exits 3 (busy).
    $r = Invoke-Case '1800' @{ MAILCRANE_HEAVY_MAX_WAIT_SECONDS = '3' } @('cmd.exe', '/c', 'echo', 'ran')
    Check ($r.Code -eq 3 -and $r.Out -notmatch '(?m)^ran' -and $r.Out -match '2048 MB') 'a job waits under 2 GB available, says so, and exits 3 when the wait runs out' (Format-Case $r)
    # A cargo job alone too (the floor is the same for every non-Gradle job).
    $r = Invoke-Case '1800' @{ MAILCRANE_HEAVY_MAX_WAIT_SECONDS = '3' } @($fakeCargo, 'build')
    Check ($r.Code -eq 3 -and $r.Log.Count -eq 0) 'a cargo job alone waits under 2 GB available too' (Format-Case $r)

    # 4. Memory frees up during the wait: the job starts at once (within a poll or two), not after the budget.
    Remove-Item -Force $log -ErrorAction SilentlyContinue
    Set-FreeMB $freeFile 1800
    $env:MAILCRANE_HEAVY_MAX_WAIT_SECONDS = '60'
    $p = Start-Process powershell.exe -PassThru -WindowStyle Hidden -ArgumentList @('-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', "`"$heavy`"", "`"$fakeCargo`"", 'check')
    $null = $p.Handle
    Start-Sleep -Seconds 3
    $early = @(Read-Log).Count
    Set-FreeMB $freeFile 8000
    $freed = Get-Date
    $null = $p.WaitForExit(30000)
    $after = ((Get-Date) - $freed).TotalSeconds
    Remove-Item Env:\MAILCRANE_HEAVY_MAX_WAIT_SECONDS -ErrorAction SilentlyContinue
    Check ($early -eq 0 -and $p.HasExited -and $p.ExitCode -eq 0 -and @(Read-Log).Count -eq 1 -and $after -lt 15) "a waiting job starts once memory frees up ($([int]$after) s after)" "     ran before: $early; exit: $(if ($p.HasExited) { $p.ExitCode } else { 'still running' })"
    if (-not $p.HasExited) { $p | Stop-Process -Force }

    # 5. At 2 GB a job runs.
    $r = Invoke-Case '2048' @{} @($fakeCargo, 'test')
    Check ($r.Code -eq 0 -and $r.Log.Count -eq 1) 'a job runs with 2 GB available' (Format-Case $r)

    # 6. Far under the floor (#1971 review): a non-Gradle job still waits down to 512 MB, as before the 2 GB
    #    floor, and is refused at once only under that.
    $r = Invoke-Case '1000' @{ MAILCRANE_HEAVY_MAX_WAIT_SECONDS = '3' } @($fakeCargo, 'build')
    Check ($r.Code -eq 3 -and $r.Log.Count -eq 0 -and $r.Out -match 'busy: memory \(1000 MB available' -and $r.Out -notmatch 'not enough memory') 'a cargo job at 1000 MB waits (not refused at once)' (Format-Case $r)
    $r = Invoke-Case '400' @{ MAILCRANE_HEAVY_MAX_WAIT_SECONDS = '30' } @($fakeCargo, 'build')
    Check ($r.Code -eq 3 -and $r.Log.Count -eq 0 -and $r.Out -match 'not enough memory for a local build' -and $r.Seconds -lt 20) 'a cargo job under 512 MB is refused at once' (Format-Case $r)
    # disk-sweep never waits for memory: it uses almost none, and it's what frees the disk.
    $sweep = Join-Path $dir 'disk-sweep.ps1'
    Set-Content -LiteralPath $sweep -Encoding ascii -Value '"swept" | Add-Content -LiteralPath $env:MAILCRANE_FAKE_LOG'
    $r = Invoke-Case '400' @{ MAILCRANE_HEAVY_MAX_WAIT_SECONDS = '3' } @('powershell.exe', '-NoProfile', '-File', $sweep)
    Check ($r.Code -eq 0 -and $r.Log.Count -eq 1 -and $r.Log[0] -eq 'swept') 'disk-sweep runs at 400 MB available' (Format-Case $r)
} finally {
    foreach ($n in $names) { [Environment]::SetEnvironmentVariable($n, $saved[$n]) }
    Remove-Item -Recurse -Force $dir -ErrorAction SilentlyContinue
}
if ($failed) { Write-Host 'heavy-threads: FAILED'; exit 1 }
Write-Host 'heavy-threads: all checks passed'
