<#
.SYNOPSIS
Tests heavy.ps1 and heavy-guard.ps1 (#602, #649): two runs started at once take turns, the guard refuses
bare heavy commands in a fleet seat and lets the rest through, a killed run leaves no stale lock, Gradle
waits for free memory without holding the mutex, every wait ends after the maximum wait (exit 3), a run
whose parent dies is stopped, and -Cancel and -Release do what they say and no more.

.DESCRIPTION
Uses short sleeps, never a real build. Exits 1 on the first failure.
#>
$ErrorActionPreference = 'Stop'
$here = Split-Path -Parent $MyInvocation.MyCommand.Path
$heavy = Join-Path $here 'heavy.ps1'
$failed = $false
# Its own mutex and lock file, so the tests never wait behind (or block) a real build.
$env:MAILCRANE_HEAVY_MUTEX = "Global\mailcrane-heavy-test-$PID"
$env:MAILCRANE_HEAVY_LOCK_FILE = Join-Path ([IO.Path]::GetTempPath()) "heavy-test-$PID.lock"
$env:MAILCRANE_HEAVY_WATCH_SECONDS = '1'
$env:MAILCRANE_HEAVY_REFUSALS_FILE = Join-Path ([IO.Path]::GetTempPath()) "heavy-test-refusals-$PID.csv"
function Check([bool]$ok, [string]$what) {
    if ($ok) { Write-Host "ok   $what" } else { Write-Host "FAIL $what"; $script:failed = $true }
}

# 1. Two runs started at once run one after the other.
$log = Join-Path ([IO.Path]::GetTempPath()) "heavy-test-$PID.log"
Remove-Item -Force $log -ErrorAction SilentlyContinue
# A step script, so no command text has to survive Start-Process's argument joining.
$stepFile = Join-Path ([IO.Path]::GetTempPath()) "heavy-test-step-$PID.ps1"
@'
param($Name, $Log)
Add-Content -Path $Log -Value ("start $Name " + [DateTime]::UtcNow.Ticks)
Start-Sleep -Milliseconds 1500
Add-Content -Path $Log -Value ("end $Name " + [DateTime]::UtcNow.Ticks)
'@ | Set-Content -Encoding utf8 $stepFile
$runs = foreach ($name in 'a', 'b') {
    Start-Process powershell.exe -PassThru -WindowStyle Hidden -ArgumentList @(
        '-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', $heavy,
        'powershell.exe', '-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', $stepFile, $name, $log
    )
}
$runs | Wait-Process -Timeout 60
Remove-Item -Force $stepFile -ErrorAction SilentlyContinue
$events = Get-Content $log | ForEach-Object { $kind, $name, $ticks = $_ -split ' '; [pscustomobject]@{ Kind = $kind; Name = $name; Ticks = [long]$ticks } } |
    Sort-Object Ticks
$order = ($events | ForEach-Object { $_.Kind }) -join ','
Check ($order -eq 'start,end,start,end') "two runs at once take turns (saw $order)"
Remove-Item -Force $log -ErrorAction SilentlyContinue

# 1b. The wrapped command's own options pass through untouched (-p, -Command).
$out = & powershell.exe -NoProfile -ExecutionPolicy Bypass -File $heavy powershell.exe -NoProfile -Command 'Write-Output passed-through'
Check ($LASTEXITCODE -eq 0 -and "$out" -match 'passed-through') "options like -Command pass through to the wrapped command"

# 2. The guard refuses bare heavy commands and lets the rest through.
$env:MAILCRANE_HEAVY_GUARD_LIB = '1'
. (Join-Path $here 'heavy-guard.ps1')
Remove-Item Env:\MAILCRANE_HEAVY_GUARD_LIB
foreach ($case in @(
        @{ Cmd = './gradlew ktlintCheck'; Heavy = $true },
        @{ Cmd = 'cd android && ./gradlew lintDebug'; Heavy = $true },
        @{ Cmd = 'timeout 900 cargo test -p mailcrane-store'; Heavy = $true },
        @{ Cmd = 'cargo clippy --all-targets -- -D warnings'; Heavy = $true },
        @{ Cmd = 'cargo xtask ci'; Heavy = $true },
        @{ Cmd = 'RUST_LOG=debug cargo build'; Heavy = $true },
        @{ Cmd = '& .\gradlew.bat assembleDebug'; Heavy = $true },
        @{ Cmd = 'scripts/fleet/heavy.ps1 ./gradlew ktlintCheck'; Heavy = $false },
        @{ Cmd = 'cd android; scripts/fleet/heavy.sh cargo test -p x'; Heavy = $false },
        @{ Cmd = 'cargo fmt --all --check'; Heavy = $false },
        @{ Cmd = 'cargo check -p mailcrane-core'; Heavy = $false },
        @{ Cmd = 'sh scripts/fleet/prepush.sh'; Heavy = $false },
        @{ Cmd = "git commit -m `"fix: cargo test passes; ./gradlew ktlintCheck too`""; Heavy = $false },
        @{ Cmd = "gh pr create --body 'Ran cargo clippy && cargo test'"; Heavy = $false }
    )) {
    Check ((Test-HeavyCommand $case.Cmd) -eq $case.Heavy) "guard: '$($case.Cmd)' heavy=$($case.Heavy)"
}

# The hook end to end: JSON on stdin, exit 2 to refuse. In Windows PowerShell a native program's stderr
# is an error under 'Stop', and the refusal message is on stderr by design.
$ErrorActionPreference = 'Continue'
$guard = Join-Path $here 'heavy-guard.ps1'
$seatBefore = $env:DEV_SYNC_SEAT
Remove-Item Env:\DEV_SYNC_SEAT -ErrorAction SilentlyContinue
$outsider = '{"tool_name":"Bash","tool_input":{"command":"./gradlew ktlintCheck"}}' |
    powershell.exe -NoProfile -ExecutionPolicy Bypass -File $guard 2>$null
Check ($LASTEXITCODE -eq 0) 'hook: outside a fleet seat (no DEV_SYNC_SEAT) nothing is refused'
$env:DEV_SYNC_SEAT = 'test'
$refuse = '{"tool_name":"Bash","tool_input":{"command":"./gradlew ktlintCheck"}}' |
    powershell.exe -NoProfile -ExecutionPolicy Bypass -File $guard 2>$null
Check ($LASTEXITCODE -eq 2) 'hook: a bare ./gradlew is refused (exit 2)'
$allow = '{"tool_name":"Bash","tool_input":{"command":"scripts/fleet/heavy.ps1 ./gradlew ktlintCheck"}}' |
    powershell.exe -NoProfile -ExecutionPolicy Bypass -File $guard 2>$null
Check ($LASTEXITCODE -eq 0) 'hook: the wrapped command runs (exit 0)'
if ($seatBefore) { $env:DEV_SYNC_SEAT = $seatBefore } else { Remove-Item Env:\DEV_SYNC_SEAT }
$ErrorActionPreference = 'Stop'

# 3. A killed run leaves no stale lock: the next run gets the mutex at once.
$holder = Start-Process powershell.exe -PassThru -WindowStyle Hidden -ArgumentList @(
    '-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', $heavy,
    'powershell.exe', '-NoProfile', '-Command', 'Start-Sleep -Seconds 60'
)
Start-Sleep -Seconds 3
# Kill the wrapper first, as a crash or a closed window would, so it never releases the mutex; then its
# child.
$children = @(Get-CimInstance Win32_Process -Filter "ParentProcessId = $($holder.Id)")
Stop-Process -Id $holder.Id -Force
$children | ForEach-Object { Stop-Process -Id $_.ProcessId -Force -ErrorAction SilentlyContinue }
$started = Get-Date
& powershell.exe -NoProfile -ExecutionPolicy Bypass -File $heavy powershell.exe -NoProfile -Command 'exit 0'
$waited = ((Get-Date) - $started).TotalSeconds
Check ($LASTEXITCODE -eq 0 -and $waited -lt 20) "a killed run's lock is taken over at once (waited $([int]$waited) s)"

# 4. Gradle waits for free memory, and starts once there is enough; other commands don't wait.
$tmp = [IO.Path]::GetTempPath()
$freeFile = Join-Path $tmp "heavy-test-free-$PID.txt"
$built = Join-Path $tmp "heavy-test-built-$PID.txt"
$outLog = Join-Path $tmp "heavy-test-out-$PID.txt"
# Named like gradlew, so heavy.ps1 treats it as Gradle; `--stop` does nothing.
$fakeGradlew = Join-Path $tmp "fake-gradlew-$PID.ps1"
@"
if (`$args -contains '--stop') { exit 0 }
Set-Content -Path '$built' -Value built
"@ | Set-Content -Encoding utf8 $fakeGradlew
Remove-Item -Force $built, $outLog -ErrorAction SilentlyContinue
'5000' | Set-Content $freeFile
$env:MAILCRANE_HEAVY_FREE_MB_FILE = $freeFile
$env:MAILCRANE_HEAVY_MEMORY_POLL_SECONDS = '1'
$run = Start-Process powershell.exe -PassThru -WindowStyle Hidden -RedirectStandardOutput $outLog -ArgumentList @(
    '-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', $heavy,
    'powershell.exe', '-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', $fakeGradlew, 'assembleDebug'
)
Start-Sleep -Seconds 4
$waiting = (Test-Path $outLog) -and ((Get-Content -Raw $outLog) -match 'waiting for memory: 5000 MB available')
Check ($waiting -and -not (Test-Path $built) -and -not $run.HasExited) 'gradle waits while within 1 GB under its 5.5 GB gate, and says so'
# 6000 MB available: over Gradle's 5.5 GB.
'6000' | Set-Content $freeFile
$run | Wait-Process -Timeout 30 -ErrorAction SilentlyContinue
Check ($run.HasExited -and (Test-Path $built)) 'gradle starts once 5.5 GB is available'
$started = Get-Date
'2000' | Set-Content $freeFile
& powershell.exe -NoProfile -ExecutionPolicy Bypass -File $heavy powershell.exe -NoProfile -Command 'exit 0'
Check ($LASTEXITCODE -eq 0 -and ((Get-Date) - $started).TotalSeconds -lt 15) 'a non-Gradle command does not wait at 2000 MB available (above its 1.5 GB floor; under Gradle''s 5.5 GB)'
# Under the 1 GB floor, every heavy command waits (#763).
'1000' | Set-Content $freeFile
$env:MAILCRANE_HEAVY_MAX_WAIT_SECONDS = '3'
$out = (& powershell.exe -NoProfile -ExecutionPolicy Bypass -File $heavy powershell.exe -NoProfile -Command 'exit 0') -join "`n"
Check ($LASTEXITCODE -eq 3 -and $out -match 'busy: memory \(1000 MB available, the floor is 1536 MB\)') "a cargo-style command under the 1.5 GB floor waits, then exits 3 (exit $LASTEXITCODE)"
Remove-Item Env:\MAILCRANE_HEAVY_MAX_WAIT_SECONDS
'1000' | Set-Content $freeFile
# 5. Waiting for memory doesn't hold the mutex: another command runs meanwhile (#649). 5000 MB is within
#    1 GB under Gradle's 5.5 GB (so it waits, #809) and over the 1.5 GB floor the other command needs.
'5000' | Set-Content $freeFile
Remove-Item -Force $built -ErrorAction SilentlyContinue
$run = Start-Process powershell.exe -PassThru -WindowStyle Hidden -ArgumentList @(
    '-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', $heavy,
    'powershell.exe', '-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', $fakeGradlew, 'assembleDebug'
)
Start-Sleep -Seconds 3
$started = Get-Date
& powershell.exe -NoProfile -ExecutionPolicy Bypass -File $heavy powershell.exe -NoProfile -Command 'exit 0'
Check ($LASTEXITCODE -eq 0 -and ((Get-Date) - $started).TotalSeconds -lt 10 -and -not $run.HasExited) 'a run waiting for memory does not hold the mutex'
'8000' | Set-Content $freeFile
$run | Wait-Process -Timeout 30 -ErrorAction SilentlyContinue

# 6. Far below the gate (more than 1 GB), Gradle refuses at once (#809); within 1 GB it waits, and gives
#    up after the maximum wait, with exit 3.
'3000' | Set-Content $freeFile
$started = Get-Date
$out = (& powershell.exe -NoProfile -ExecutionPolicy Bypass -File $heavy powershell.exe -NoProfile -ExecutionPolicy Bypass -File $fakeGradlew assembleDebug) -join "`n"
$took = ((Get-Date) - $started).TotalSeconds
$refused = (Test-Path $env:MAILCRANE_HEAVY_REFUSALS_FILE) -and ((Get-Content -Raw $env:MAILCRANE_HEAVY_REFUSALS_FILE) -match ',gradle,3000,5632')
Check $refused 'a refusal is logged with seat, kind, available and needed MB'
Check ($LASTEXITCODE -eq 3 -and $took -lt 15 -and $out -match 'not enough memory for a local build \(2\.9 GB available, needs 5\.5\): push and let CI compile') "far below the gate, Gradle exits 3 at once (exit $LASTEXITCODE, $([int]$took) s)"
'5000' | Set-Content $freeFile
$env:MAILCRANE_HEAVY_MAX_WAIT_SECONDS = '3'
$out = (& powershell.exe -NoProfile -ExecutionPolicy Bypass -File $heavy powershell.exe -NoProfile -ExecutionPolicy Bypass -File $fakeGradlew assembleDebug) -join "`n"
Check ($LASTEXITCODE -eq 3 -and $out -match 'busy: memory') "within 1 GB of the gate it waits, then ends in exit 3, 'busy: memory' (exit $LASTEXITCODE)"
Remove-Item Env:\MAILCRANE_HEAVY_FREE_MB_FILE, Env:\MAILCRANE_HEAVY_MEMORY_POLL_SECONDS
Remove-Item -Force $freeFile, $built, $outLog, $fakeGradlew -ErrorAction SilentlyContinue

# 6b. Under 10 GB free on the disk, a heavy job is refused at once (#1067); the sweep itself is not.
$env:MAILCRANE_HEAVY_FREE_DISK_GB = '5'
$started = Get-Date
$out = (& powershell.exe -NoProfile -ExecutionPolicy Bypass -File $heavy powershell.exe -NoProfile -Command 'Write-Output ran-anyway') -join "`n"
Check ($LASTEXITCODE -eq 3 -and $out -match 'disk: 5\.0 GB free \(under 10 GB\), run disk-sweep' -and $out -notmatch 'ran-anyway' -and ((Get-Date) - $started).TotalSeconds -lt 15) "under 10 GB of disk a heavy job exits 3 at once, saying to run disk-sweep (exit $LASTEXITCODE): $out"
$sweepDir = Join-Path ([IO.Path]::GetTempPath()) "heavy-test-sweep-$PID"
New-Item -ItemType Directory -Force $sweepDir | Out-Null
$fakeSweep = Join-Path $sweepDir 'disk-sweep.ps1'
"Write-Output ('sweep ran, MAILCRANE_HEAVY=' + `$env:MAILCRANE_HEAVY)" | Set-Content -Encoding utf8 $fakeSweep
$out = (& powershell.exe -NoProfile -ExecutionPolicy Bypass -File $heavy powershell.exe -NoProfile -ExecutionPolicy Bypass -File $fakeSweep -Apply) -join "`n"
Check ($LASTEXITCODE -eq 0 -and $out -match 'sweep ran, MAILCRANE_HEAVY=1') "under 10 GB, disk-sweep.ps1 still runs inside the mutex (exit $LASTEXITCODE): $out"
$out = (& powershell.exe -NoProfile -ExecutionPolicy Bypass -File $heavy powershell.exe -NoProfile -Command "Write-Output 'disk-sweep.ps1 named, built anyway'") -join "`n"
Check ($LASTEXITCODE -eq 3 -and $out -notmatch 'built anyway') "under 10 GB, a command that only names disk-sweep.ps1 is still refused (exit $LASTEXITCODE)"
$env:MAILCRANE_HEAVY_FREE_DISK_GB = '50'
$out = (& powershell.exe -NoProfile -ExecutionPolicy Bypass -File $heavy powershell.exe -NoProfile -Command 'Write-Output ran-fine') -join "`n"
Check ($LASTEXITCODE -eq 0 -and $out -match 'ran-fine') "with 50 GB of disk a heavy job runs (exit $LASTEXITCODE)"
Remove-Item Env:\MAILCRANE_HEAVY_FREE_DISK_GB
Remove-Item -Recurse -Force $sweepDir -ErrorAction SilentlyContinue

# A long holder for the next tests: heavy.ps1 running a 60 s sleep, as seat 'test-seat'.
function Start-Holder {
    $env:DEV_SYNC_SEAT = 'test-seat'
    $p = Start-Process powershell.exe -PassThru -WindowStyle Hidden -ArgumentList @(
        '-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', $heavy,
        'powershell.exe', '-NoProfile', '-Command', 'Start-Sleep -Seconds 60'
    )
    Remove-Item Env:\DEV_SYNC_SEAT
    $until = (Get-Date).AddSeconds(15)
    while (-not (Test-Path $env:MAILCRANE_HEAVY_LOCK_FILE) -and (Get-Date) -lt $until) { Start-Sleep -Milliseconds 200 }
    return $p
}
function Test-MutexFree {
    $started = Get-Date
    # Its output (a "waiting for" line) must not join the returned value.
    & powershell.exe -NoProfile -ExecutionPolicy Bypass -File $heavy powershell.exe -NoProfile -Command 'exit 0' | Out-Host
    return ($LASTEXITCODE -eq 0 -and ((Get-Date) - $started).TotalSeconds -lt 10)
}

# 7. Waiting for the mutex gives up after the maximum wait, naming the holder.
$holder = Start-Holder
$started = Get-Date
$out = (& powershell.exe -NoProfile -ExecutionPolicy Bypass -File $heavy powershell.exe -NoProfile -Command 'exit 0') -join "`n"
Check ($LASTEXITCODE -eq 3 -and $out -match 'busy: test-seat \(pid \d+\) running powershell.exe' -and ((Get-Date) - $started).TotalSeconds -lt 30) "a busy mutex ends in exit 3 naming its holder (exit $LASTEXITCODE)"
Remove-Item Env:\MAILCRANE_HEAVY_MAX_WAIT_SECONDS

# 8. -Cancel stops only your own job, and frees the mutex.
$env:DEV_SYNC_SEAT = 'other-seat'
& powershell.exe -NoProfile -ExecutionPolicy Bypass -File $heavy -Cancel | Out-Null
Check ($LASTEXITCODE -eq 1 -and -not $holder.HasExited) "-Cancel refuses another seat's job"
# Same seat from another worktree (#1234: dev1's sub-agents share its seat): refused too.
$env:DEV_SYNC_SEAT = 'test-seat'
$otherDir = Join-Path ([IO.Path]::GetTempPath()) "heavy-test-other-$PID"
New-Item -ItemType Directory -Force $otherDir | Out-Null
Push-Location $otherDir
$out = (& powershell.exe -NoProfile -ExecutionPolicy Bypass -File $heavy -Cancel) -join "`n"
$otherCode = $LASTEXITCODE
Pop-Location
Remove-Item -Recurse -Force $otherDir -ErrorAction SilentlyContinue
Check ($otherCode -eq 1 -and $out -match 'stops only your own' -and -not $holder.HasExited) "-Cancel refuses the same seat's job from another worktree (exit $otherCode)"
& powershell.exe -NoProfile -ExecutionPolicy Bypass -File $heavy -Cancel | Out-Null
$cancelCode = $LASTEXITCODE
Remove-Item Env:\DEV_SYNC_SEAT
Start-Sleep -Seconds 1
Check ($cancelCode -eq 0 -and $holder.HasExited -and -not (Test-Path $env:MAILCRANE_HEAVY_LOCK_FILE)) '-Cancel stops your own job and clears the lock file'
Check (Test-MutexFree) 'after -Cancel the mutex is free at once'

# 9. A run whose parent dies is stopped by its watchdog, and frees the mutex (#649).
$parent = Start-Process powershell.exe -PassThru -WindowStyle Hidden -ArgumentList @(
    '-NoProfile', '-Command',
    "& powershell.exe -NoProfile -ExecutionPolicy Bypass -File '$heavy' powershell.exe -NoProfile -Command 'Start-Sleep -Seconds 60'"
)
$until = (Get-Date).AddSeconds(15)
while (-not (Test-Path $env:MAILCRANE_HEAVY_LOCK_FILE) -and (Get-Date) -lt $until) { Start-Sleep -Milliseconds 200 }
$runPid = [int]((Get-Content -Raw $env:MAILCRANE_HEAVY_LOCK_FILE | ConvertFrom-Json).pid)
Stop-Process -Id $parent.Id -Force
$until = (Get-Date).AddSeconds(15)
while ((Get-Process -Id $runPid -ErrorAction SilentlyContinue) -and (Get-Date) -lt $until) { Start-Sleep -Milliseconds 300 }
Check (-not (Get-Process -Id $runPid -ErrorAction SilentlyContinue)) 'a run whose parent died is stopped'
Check (-not (Test-Path $env:MAILCRANE_HEAVY_LOCK_FILE)) "the orphan's lock file is cleared"
Check (Test-MutexFree) "an orphan's mutex is free at once"

# 10. -Release: the lead only, a stale holder only.
$holder = Start-Holder
$env:DEV_SYNC_SEAT = 'mailbot.dev3'
& powershell.exe -NoProfile -ExecutionPolicy Bypass -File $heavy -Release | Out-Null
Check ($LASTEXITCODE -eq 1 -and -not $holder.HasExited) '-Release is refused for a seat that is not the lead'
$env:DEV_SYNC_SEAT = 'mailbot.lead'
$out = (& powershell.exe -NoProfile -ExecutionPolicy Bypass -File $heavy -Release) -join "`n"
Check ($LASTEXITCODE -eq 1 -and $out -match 'looks healthy' -and -not $holder.HasExited) '-Release leaves a healthy holder alone'
$env:DEV_SYNC_SEAT = 'test-seat'
& powershell.exe -NoProfile -ExecutionPolicy Bypass -File $heavy -Cancel | Out-Null
'{"pid":999999,"pidStart":1,"parentPid":999998,"parentStart":1,"seat":"gone-seat","command":"cargo test","sinceTicks":638712000000000000}' |
    Set-Content -Encoding utf8 $env:MAILCRANE_HEAVY_LOCK_FILE
$env:DEV_SYNC_SEAT = 'mailbot.lead'
$out = (& powershell.exe -NoProfile -ExecutionPolicy Bypass -File $heavy -Release) -join "`n"
$releaseCode = $LASTEXITCODE
Remove-Item Env:\DEV_SYNC_SEAT
Check ($releaseCode -eq 0 -and $out -match 'its process is gone' -and -not (Test-Path $env:MAILCRANE_HEAVY_LOCK_FILE)) '-Release clears a holder whose process is gone'

# 11. Killing the run process itself stops the build it started (review of #686): on Windows a child
#     outlives its parent, and the next run must not start beside it.
#     The watchdog learns the run's children on each poll, so the guarantee is for a build that has been
#     running for at least one poll (a real build runs for minutes). On a slow CI runner one poll's
#     process query can take a few seconds, so wait until the build exists, then several polls.
$holder = Start-Holder
$runPid = [int]((Get-Content -Raw $env:MAILCRANE_HEAVY_LOCK_FILE | ConvertFrom-Json).pid)
$build = $null
$until = (Get-Date).AddSeconds(20)
while (-not $build -and (Get-Date) -lt $until) {
    $build = Get-CimInstance Win32_Process -Filter "ParentProcessId = $runPid" | Where-Object { $_.CommandLine -match 'Start-Sleep' } | Select-Object -First 1
    if (-not $build) { Start-Sleep -Milliseconds 300 }
}
Start-Sleep -Seconds 6
Stop-Process -Id $runPid -Force
$until = (Get-Date).AddSeconds(20)
while ($build -and (Get-Process -Id $build.ProcessId -ErrorAction SilentlyContinue) -and (Get-Date) -lt $until) { Start-Sleep -Milliseconds 300 }
$why = if (-not $build) { 'the build never showed up as a child of the run' } else { "build pid $($build.ProcessId)" }
Check ($build -and -not (Get-Process -Id $build.ProcessId -ErrorAction SilentlyContinue)) "killing the run stops the build it started ($why)"
if ($build) { Stop-Process -Id $build.ProcessId -Force -ErrorAction SilentlyContinue }
Check (Test-MutexFree) "a killed run's mutex is free at once"

# 12. Run from inside a long-lived shell (as the PowerShell tool does), the work still runs in a child
#     process, so the recorded holder is never the shell itself.
$env:DEV_SYNC_SEAT = 'test-seat'
$shellPid = $PID
& $heavy powershell.exe -NoProfile -Command "Get-Content -Raw '$($env:MAILCRANE_HEAVY_LOCK_FILE)' | Set-Content '$($env:MAILCRANE_HEAVY_LOCK_FILE).seen'"
Remove-Item Env:\DEV_SYNC_SEAT
$seen = Get-Content -Raw "$($env:MAILCRANE_HEAVY_LOCK_FILE).seen" | ConvertFrom-Json
Check ([int]$seen.pid -ne $shellPid -and [int]$seen.parentPid -eq $shellPid) "called in-process, the run is a child of the shell (run $($seen.pid), shell $shellPid)"
Remove-Item -Force "$($env:MAILCRANE_HEAVY_LOCK_FILE).seen" -ErrorAction SilentlyContinue

# Known servers and -Status (#1210) are tested in heavy-server.test.ps1, to keep each file under
# run-fleet-tests' per-file limit.

Remove-Item Env:\MAILCRANE_HEAVY_MUTEX, Env:\MAILCRANE_HEAVY_LOCK_FILE, Env:\MAILCRANE_HEAVY_WATCH_SECONDS -ErrorAction SilentlyContinue

if ($failed) { exit 1 }
Write-Host 'all heavy.ps1 tests passed'
exit 0
