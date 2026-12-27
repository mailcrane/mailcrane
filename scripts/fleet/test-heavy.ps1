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
. (Join-Path $here 'heavy-test-free.ps1')
$failed = $false
# Its own mutex and lock file, so the tests never wait behind (or block) a real build.
$env:MAILCRANE_HEAVY_MUTEX = "Global\mailcrane-heavy-test-$PID"
$env:MAILCRANE_HEAVY_LOCK_FILE = Join-Path ([IO.Path]::GetTempPath()) "heavy-test-$PID.lock"
$env:MAILCRANE_HEAVY_WATCH_SECONDS = '1'
$env:MAILCRANE_HEAVY_REFUSALS_FILE = Join-Path ([IO.Path]::GetTempPath()) "heavy-test-refusals-$PID.csv"
# A failed check prints $detail under its FAIL line: what the runs said, so a CI flake has a reason (#1636).
function Check([bool]$ok, [string]$what, [string]$detail) {
    if ($ok) { Write-Host "ok   $what" } else { Write-Host "FAIL $what"; if ($detail) { Write-Host $detail }; $script:failed = $true }
}
# The machine's own memory and disk never decide a case (#1636): every run sees plenty of both, and a
# case that tests a gate sets its own value and puts these back.
$tmp = [IO.Path]::GetTempPath()
$plentyFile = Join-Path $tmp "heavy-test-plenty-$PID.txt"
Set-FreeMB $plentyFile 65536
$env:MAILCRANE_HEAVY_FREE_MB_FILE = $plentyFile
$env:MAILCRANE_HEAVY_FREE_DISK_GB = '500'
$env:MAILCRANE_HEAVY_POLL_SECONDS = '1'
$env:MAILCRANE_HEAVY_MEMORY_POLL_SECONDS = '1'
$runDir = Join-Path $tmp "heavy-test-runs-$PID"
New-Item -ItemType Directory -Force $runDir | Out-Null
# heavy.ps1 on a command, in the background, with its output kept in files. Reading $p.Handle at once
# keeps ExitCode readable after the process ends.
function Start-Heavy([string] $Name, [string[]] $Wrapped) {
    $out = Join-Path $runDir "$Name.out"
    $err = Join-Path $runDir "$Name.err"
    $p = Start-Process powershell.exe -PassThru -WindowStyle Hidden -RedirectStandardOutput $out -RedirectStandardError $err `
        -ArgumentList (@('-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', $heavy) + $Wrapped)
    $null = $p.Handle
    $p | Add-Member -NotePropertyMembers @{ RunName = $Name; OutFile = $out; ErrFile = $err }
    return $p
}
# Each run's exit code and output, then the named files, indented for a FAIL line.
function Format-Runs($Runs, [string[]] $Files) {
    $lines = @(foreach ($r in @($Runs)) {
        $code = if ($r.HasExited) { $r.ExitCode } else { 'still running' }
        "     run $($r.RunName): exit $code"
        foreach ($f in $r.OutFile, $r.ErrFile) { if (Test-Path $f) { Get-Content $f | ForEach-Object { "       $_" } } }
    })
    $lines += @(foreach ($f in $Files) {
        if ($f -and (Test-Path $f)) { "     $(Split-Path -Leaf $f):"; Get-Content $f | ForEach-Object { "       $_" } }
    })
    return ($lines -join "`n")
}

# One budget for every wait on another process (#2151): a loaded runner takes seconds per CIM query, so the
# watchdog's stop is several round trips behind its poll. The waits return as soon as the condition holds,
# so a quiet machine pays nothing for the larger budget.
$slow = 60
# Cleanup kill (#3143): an empty or unset PID reaches Stop-Process as 0 (the Idle process, "Access is
# denied") and a failed kill must never fail the suite, so skip PID <= 0 or null and ignore errors.
function Stop-Quiet($ProcessId) {
    $id = 0
    if ($null -eq $ProcessId -or -not [int]::TryParse("$ProcessId", [ref]$id) -or $id -le 0) { return }
    Stop-Process -Id $id -Force -ErrorAction SilentlyContinue
}
# Polls $Condition every 300 ms until it is true or $Seconds pass; returns whether it held.
function Wait-Until([scriptblock] $Condition, [int] $Seconds = $slow) {
    $until = (Get-Date).AddSeconds($Seconds)
    while ((Get-Date) -lt $until) {
        if (& $Condition) { return $true }
        Start-Sleep -Milliseconds 300
    }
    return [bool](& $Condition)
}

# Cleanup with an empty, null or 0 PID neither throws nor kills anything (#3143).
$threw = $false
try { Stop-Quiet $null; Stop-Quiet ''; Stop-Quiet 0; Stop-Quiet -1; Stop-Quiet 'x' } catch { $threw = $true }
Check (-not $threw -and [bool](Get-Process -Id $PID -ErrorAction SilentlyContinue)) 'cleanup with an empty or 0 PID neither throws nor kills anything'

# 1. Two runs started at once run one after the other.
$log = Join-Path $tmp "heavy-test-$PID.log"
Remove-Item -Force $log -ErrorAction SilentlyContinue
# A step script, so no command text has to survive Start-Process's argument joining.
$stepFile = Join-Path $tmp "heavy-test-step-$PID.ps1"
@'
param($Name, $Log)
# A write retries while another run holds the log (#1636); 10 failed tries end the step with exit 97.
function Write-StepLog([string] $Line) {
    for ($try = 1; $try -le 10; $try++) {
        try { [IO.File]::AppendAllText($Log, "$Line`r`n"); return } catch { Start-Sleep -Milliseconds 50 }
    }
    [Console]::Error.WriteLine("step: couldn't write the log ($Line)"); exit 97
}
Write-StepLog ("start $Name " + [DateTime]::UtcNow.Ticks)
Start-Sleep -Milliseconds 1500
Write-StepLog ("end $Name " + [DateTime]::UtcNow.Ticks)
'@ | Set-Content -Encoding utf8 $stepFile
$runs = foreach ($name in 'a', 'b') {
    Start-Heavy "turns-$name" @('powershell.exe', '-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', $stepFile, $name, $log)
}
$runs | Wait-Process -Timeout 60
$events = @(Get-Content $log -ErrorAction SilentlyContinue) | ForEach-Object { $kind, $name, $ticks = $_ -split ' '; [pscustomobject]@{ Kind = $kind; Name = $name; Ticks = [long]$ticks } } |
    Sort-Object Ticks
$order = ($events | ForEach-Object { $_.Kind }) -join ','
$detail = Format-Runs $runs @($log, $env:MAILCRANE_HEAVY_REFUSALS_FILE)
Check ($order -eq 'start,end,start,end') "two runs at once take turns (saw $order)" $detail
Check (@($runs | Where-Object { $_.ExitCode -ne 0 }).Count -eq 0) 'both runs exit 0' $detail
Remove-Item -Force $log, $stepFile -ErrorAction SilentlyContinue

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
# #2611: review and QA have a PR branch checked out, so they run the trusted copy's heavy.ps1; the relative form is the
# branch's own copy and is refused for them. The oracle strings are literals. Dev seats keep the relative form.
$trusted = 'C:/Users/Seat/AppData/Local/mailcrane/fleet-trusted/scripts/fleet'
$cases2611 = @(
    @{ Seat = 'review'; Cmd = 'scripts/fleet/heavy.ps1 cargo test -p x'; Refused = $true },
    @{ Seat = 'qa'; Cmd = 'scripts/fleet/heavy.ps1 cargo test -p x'; Refused = $true },
    @{ Seat = 'qa'; Cmd = './scripts/fleet/heavy.ps1 ./gradlew lintDebug'; Refused = $true },
    @{ Seat = 'review'; Cmd = 'scripts\fleet\heavy.ps1 cargo test'; Refused = $true },
    @{ Seat = 'review'; Cmd = 'cd core && scripts/fleet/heavy.sh cargo test'; Refused = $true },
    @{ Seat = 'review'; Cmd = 'powershell -NoProfile -File scripts/fleet/heavy.ps1 cargo test'; Refused = $true },
    @{ Seat = 'review'; Cmd = 'bash scripts/fleet/heavy.sh cargo test'; Refused = $true },
    @{ Seat = 'review'; Cmd = 'pwsh -NoProfile -Command "scripts/fleet/heavy.ps1 cargo test"'; Refused = $true },
    @{ Seat = 'qa'; Cmd = 'bash -x scripts/fleet/heavy.sh cargo test'; Refused = $true },
    @{ Seat = 'qa'; Cmd = 'cmd /c scripts\fleet\heavy.ps1 cargo test'; Refused = $true },
    @{ Seat = 'review'; Cmd = 'C:/x/scripts/fleet/heavy.ps1 cargo test'; Refused = $true },
    @{ Seat = 'review'; Cmd = "$trusted/../../../x/heavy.ps1 cargo test"; Refused = $true },
    @{ Seat = 'review'; Cmd = "$trusted/heavy.ps1 cargo test -p x"; Refused = $false },
    @{ Seat = 'qa'; Cmd = "powershell -NoProfile -File $trusted/heavy.ps1 ./gradlew lintDebug"; Refused = $false },
    @{ Seat = 'review'; Cmd = "$trusted/heavy.sh cargo test"; Refused = $false },
    @{ Seat = 'review'; Cmd = "cd core; $trusted/heavy.ps1 cargo clippy"; Refused = $false },
    @{ Seat = 'dev1'; Cmd = 'scripts/fleet/heavy.ps1 cargo test -p x'; Refused = $false },
    @{ Seat = 'dev1'; Cmd = "$trusted/heavy.ps1 cargo test -p x"; Refused = $false },
    @{ Seat = 'review'; Cmd = 'git commit -m "run scripts/fleet/heavy.ps1 cargo test"'; Refused = $false },
    @{ Seat = 'review'; Cmd = 'cargo fmt --all --check'; Refused = $false },
    # #2628 review: the branch's copy run other than as the first word or behind an interpreter.
    @{ Seat = 'review'; Cmd = '. scripts/fleet/heavy.ps1 cargo test -p x'; Refused = $true },
    @{ Seat = 'review'; Cmd = 'source scripts/fleet/heavy.sh cargo test'; Refused = $true },
    @{ Seat = 'qa'; Cmd = '. scripts/fleet/heavy.sh ./gradlew lintDebug'; Refused = $true },
    @{ Seat = 'review'; Cmd = "iex 'scripts/fleet/heavy.ps1 cargo test'"; Refused = $true },
    @{ Seat = 'review'; Cmd = "Invoke-Expression 'scripts/fleet/heavy.ps1 cargo test'"; Refused = $true },
    @{ Seat = 'review'; Cmd = "Start-Process powershell -ArgumentList '-File scripts/fleet/heavy.ps1 cargo test'"; Refused = $true },
    @{ Seat = 'qa'; Cmd = "Start-Process powershell -ArgumentList '-File','scripts/fleet/heavy.ps1','cargo','test'"; Refused = $true },
    @{ Seat = 'review'; Cmd = '& (Join-Path scripts/fleet heavy.ps1) cargo test'; Refused = $true },
    @{ Seat = 'review'; Cmd = "& '$trusted/heavy.ps1' cargo test; . scripts/fleet/heavy.ps1 cargo test"; Refused = $true },
    @{ Seat = 'review'; Cmd = ". $trusted/heavy.ps1 cargo test"; Refused = $false },
    @{ Seat = 'review'; Cmd = "Start-Process powershell -ArgumentList '-File $trusted/heavy.ps1 cargo test'"; Refused = $false },
    @{ Seat = 'review'; Cmd = 'gh pr comment 1 --body "run scripts/fleet/heavy.ps1 cargo test"'; Refused = $false },
    @{ Seat = 'dev1'; Cmd = '. scripts/fleet/heavy.ps1 cargo test'; Refused = $false },
    # #2628 self-review: reading the branch's script on its own is no run of it; piped, chained or redirected it counts.
    @{ Seat = 'review'; Cmd = 'grep -n Cancel scripts/fleet/heavy.ps1'; Refused = $false },
    @{ Seat = 'review'; Cmd = 'cat scripts/fleet/heavy.sh'; Refused = $false },
    @{ Seat = 'qa'; Cmd = 'Get-Content scripts/fleet/heavy.ps1'; Refused = $false },
    @{ Seat = 'review'; Cmd = 'cat scripts/fleet/heavy.sh | sh -s cargo test'; Refused = $true },
    @{ Seat = 'review'; Cmd = 'cat scripts/fleet/heavy.sh > h.sh'; Refused = $true },
    @{ Seat = 'review'; Cmd = 'cd x; cat scripts/fleet/heavy.sh'; Refused = $true },
    @{ Seat = 'review'; Cmd = 'rg -n Cancel scripts/fleet/heavy.ps1'; Refused = $false },
    @{ Seat = 'review'; Cmd = 'rg --pre sh -n x scripts/fleet/heavy.sh'; Refused = $true },
    @{ Seat = 'review'; Cmd = 'rg --pre=sh -n x scripts/fleet/heavy.sh'; Refused = $true },
    @{ Seat = 'review'; Cmd = "LESSOPEN='|sh %s' less scripts/fleet/heavy.sh"; Refused = $true },
    @{ Seat = 'review'; Cmd = 'env LESSOPEN=x less scripts/fleet/heavy.sh'; Refused = $true },
    @{ Seat = 'review'; Cmd = 'cat $(sh scripts/fleet/heavy.sh cargo test)'; Refused = $true },
    @{ Seat = 'review'; Cmd = 'cat `sh scripts/fleet/heavy.sh cargo test`'; Refused = $true },
    @{ Seat = 'review'; Cmd = 'diff <(sh scripts/fleet/heavy.sh cargo test) x'; Refused = $true },
    @{ Seat = 'qa'; Cmd = 'Get-Content (./scripts/fleet/heavy.ps1 cargo test)'; Refused = $true },
    @{ Seat = 'review'; Cmd = 'less scripts/fleet/heavy.sh'; Refused = $true },
    @{ Seat = 'review'; Cmd = 'echo scripts/fleet/heavy.ps1'; Refused = $true }
)
foreach ($case in $cases2611) {
    $parts = @(Get-CommandParts $case.Cmd)
    $alone = @($parts | Where-Object { $_.Trim() }).Count -eq 1
    $got = ($parts | Where-Object { Test-UntrustedHeavyScript $_ $case.Seat $trusted $alone }).Count -gt 0
    Check ($got -eq $case.Refused) "guard #2611: $($case.Seat) '$($case.Cmd)' refused=$($case.Refused)"
}
Check (-not (Test-UntrustedHeavyScript 'scripts/fleet/heavy.ps1 cargo test' 'review' '')) 'guard #2611: with no usable trusted folder the relative form is still accepted'
$trustedBefore = $env:MAILCRANE_FLEET_TRUSTED
$env:MAILCRANE_FLEET_TRUSTED = $trusted
foreach ($case in @(
        @{ Seat = 'review'; Cmd = 'scripts/fleet/heavy.ps1 cargo test'; Code = 2 },
        @{ Seat = 'qa'; Cmd = 'scripts/fleet/heavy.ps1 cargo test'; Code = 2 },
        @{ Seat = 'review'; Cmd = "$trusted/heavy.ps1 cargo test"; Code = 0 },
        @{ Seat = 'dev1'; Cmd = 'scripts/fleet/heavy.ps1 cargo test'; Code = 0 },
        @{ Seat = 'review'; Cmd = 'cargo test'; Code = 2 },
        @{ Seat = 'review'; Cmd = 'grep -n Cancel scripts/fleet/heavy.ps1'; Code = 0 },
        @{ Seat = 'review'; Cmd = 'cat scripts/fleet/heavy.sh | sh -s cargo test'; Code = 2 })) {
    $env:DEV_SYNC_SEAT = $case.Seat
    $json = (@{ tool_name = 'Bash'; tool_input = @{ command = $case.Cmd } } | ConvertTo-Json -Compress)
    $json | powershell.exe -NoProfile -ExecutionPolicy Bypass -File $guard 2>$null
    Check ($LASTEXITCODE -eq $case.Code) "hook #2611: $($case.Seat) '$($case.Cmd)' exits $($case.Code) (got $LASTEXITCODE)"
}
if ($trustedBefore) { $env:MAILCRANE_FLEET_TRUSTED = $trustedBefore } else { Remove-Item Env:\MAILCRANE_FLEET_TRUSTED -ErrorAction SilentlyContinue }
if ($seatBefore) { $env:DEV_SYNC_SEAT = $seatBefore } else { Remove-Item Env:\DEV_SYNC_SEAT }
$ErrorActionPreference = 'Stop'

# 3. A killed run leaves no stale lock: the next run gets the mutex at once.
$holder = Start-Heavy 'killed' @('powershell.exe', '-NoProfile', '-Command', 'Start-Sleep -Seconds 60')
# Wait for the run's child to exist (a fixed sleep raced a slow start), then kill the wrapper.
$childUp = Wait-Until { @(Get-CimInstance Win32_Process -Filter "ParentProcessId = $($holder.Id)").Count -gt 0 }
Check $childUp 'the killed run started its child before the wrapper was killed'
# Kill the wrapper first, as a crash or a closed window would, so it never releases the mutex; then its
# child.
$children = @(Get-CimInstance Win32_Process -Filter "ParentProcessId = $($holder.Id)")
if ($holder.Id -gt 0) { Stop-Process -Id $holder.Id -Force }  # the step under test: a failed kill must show
$children | ForEach-Object { Stop-Quiet $_.ProcessId }
$started = Get-Date
& powershell.exe -NoProfile -ExecutionPolicy Bypass -File $heavy powershell.exe -NoProfile -Command 'exit 0'
$waited = ((Get-Date) - $started).TotalSeconds
Check ($LASTEXITCODE -eq 0 -and $waited -lt 30) "a killed run's lock is taken over at once (waited $([int]$waited) s)" (Format-Runs $holder)

# Waits up to $Seconds for $Pattern in $File; a loaded runner starts processes slowly, so a fixed sleep
# would race the run it watches (#1636).
function Wait-ForText([string] $File, [string] $Pattern, [int] $Seconds = 30) {
    $until = (Get-Date).AddSeconds($Seconds)
    while ((Get-Date) -lt $until) {
        if ((Test-Path $File) -and ("$(Get-Content -Raw $File -ErrorAction SilentlyContinue)" -match $Pattern)) { return $true }
        Start-Sleep -Milliseconds 250
    }
    return $false
}

# 4. Gradle waits for free memory, and starts once there is enough; other commands don't wait.
$freeFile = Join-Path $tmp "heavy-test-free-$PID.txt"
$built = Join-Path $tmp "heavy-test-built-$PID.txt"
# Named like gradlew, so heavy.ps1 treats it as Gradle; `--stop` does nothing.
$fakeGradlew = Join-Path $tmp "fake-gradlew-$PID.ps1"
@"
if (`$args -contains '--stop') { exit 0 }
Set-Content -Path '$built' -Value built
"@ | Set-Content -Encoding utf8 $fakeGradlew
Remove-Item -Force $built -ErrorAction SilentlyContinue
Set-FreeMB $freeFile 3500
$env:MAILCRANE_HEAVY_FREE_MB_FILE = $freeFile
$run = Start-Heavy 'gradle-gate' @('powershell.exe', '-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', $fakeGradlew, 'assembleDebug')
$waiting = Wait-ForText $run.OutFile 'waiting for memory: 3500 MB available'
Check ($waiting -and -not (Test-Path $built) -and -not $run.HasExited) 'gradle waits while within 1 GB under its 4 GB gate, and says so' "     built: $(Test-Path $built)`n$(Format-Runs $run)"
# 6000 MB available: over Gradle's 4 GB.
Set-FreeMB $freeFile 6000
$run | Wait-Process -Timeout 30 -ErrorAction SilentlyContinue
Check ($run.HasExited -and (Test-Path $built)) 'gradle starts once 4 GB is available'
$started = Get-Date
Set-FreeMB $freeFile 3500
& powershell.exe -NoProfile -ExecutionPolicy Bypass -File $heavy powershell.exe -NoProfile -Command 'exit 0'
Check ($LASTEXITCODE -eq 0 -and ((Get-Date) - $started).TotalSeconds -lt 30) 'a non-Gradle command does not wait at 3500 MB available (above its 2 GB floor; under Gradle''s 4 GB)'
# Under the 2 GB floor (#1971; 1.5 GB before), every heavy command waits (#763), even 1 GB under it.
Set-FreeMB $freeFile 1000
$env:MAILCRANE_HEAVY_MAX_WAIT_SECONDS = '3'
$out = (& powershell.exe -NoProfile -ExecutionPolicy Bypass -File $heavy powershell.exe -NoProfile -Command 'exit 0') -join "`n"
Check ($LASTEXITCODE -eq 3 -and $out -match 'busy: memory \(1000 MB available, the floor is 2048 MB\)') "a cargo-style command under the 2 GB floor waits, then exits 3 (exit $LASTEXITCODE)"
Remove-Item Env:\MAILCRANE_HEAVY_MAX_WAIT_SECONDS
Set-FreeMB $freeFile 1000
# 5. Waiting for memory doesn't hold the mutex: another command runs meanwhile (#649). 3500 MB is within
#    1 GB under Gradle's 4 GB (so it waits, #809) and over the 2 GB floor the other command needs.
Set-FreeMB $freeFile 3500
Remove-Item -Force $built -ErrorAction SilentlyContinue
$run = Start-Heavy 'gradle-waits' @('powershell.exe', '-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', $fakeGradlew, 'assembleDebug')
$null = Wait-ForText $run.OutFile 'waiting for memory'
$started = Get-Date
& powershell.exe -NoProfile -ExecutionPolicy Bypass -File $heavy powershell.exe -NoProfile -Command 'exit 0'
$code = $LASTEXITCODE
# Held, the mutex would keep this command waiting until the Gradle run ends, which it can't before 8000 MB
# is written below; 60 s only allows for a loaded runner's slow start (#1636).
$took = [int]((Get-Date) - $started).TotalSeconds
Check ($code -eq 0 -and $took -lt 60 -and -not $run.HasExited) "a run waiting for memory does not hold the mutex (exit $code, $took s)" (Format-Runs $run)
Set-FreeMB $freeFile 8000
$run | Wait-Process -Timeout 30 -ErrorAction SilentlyContinue

# 6. Far below the gate (more than 1 GB), Gradle refuses at once (#809); within 1 GB it waits, and gives
#    up after the maximum wait, with exit 3.
Set-FreeMB $freeFile 3000
$started = Get-Date
$out = (& powershell.exe -NoProfile -ExecutionPolicy Bypass -File $heavy powershell.exe -NoProfile -ExecutionPolicy Bypass -File $fakeGradlew assembleDebug) -join "`n"
$took = ((Get-Date) - $started).TotalSeconds
$refused = (Test-Path $env:MAILCRANE_HEAVY_REFUSALS_FILE) -and ((Get-Content -Raw $env:MAILCRANE_HEAVY_REFUSALS_FILE) -match ',gradle,3000,4096')
Check $refused 'a refusal is logged with seat, kind, available and needed MB'
Check ($LASTEXITCODE -eq 3 -and $took -lt 15 -and $out -match 'not enough memory for a local build \(2\.9 GB available, needs 4\.0\): push and let CI compile') "far below the gate, Gradle exits 3 at once (exit $LASTEXITCODE, $([int]$took) s)"
Set-FreeMB $freeFile 3500
$env:MAILCRANE_HEAVY_MAX_WAIT_SECONDS = '3'
$out = (& powershell.exe -NoProfile -ExecutionPolicy Bypass -File $heavy powershell.exe -NoProfile -ExecutionPolicy Bypass -File $fakeGradlew assembleDebug) -join "`n"
Check ($LASTEXITCODE -eq 3 -and $out -match 'busy: memory') "within 1 GB of the gate it waits, then ends in exit 3, 'busy: memory' (exit $LASTEXITCODE)"
# 6a. A reading of 0 is unknown, not "none free" (#1636): no refusal at once; it waits, then exits 3.
Set-FreeMB $freeFile 0
$env:MAILCRANE_HEAVY_MAX_WAIT_SECONDS = '2'
$out = (& powershell.exe -NoProfile -ExecutionPolicy Bypass -File $heavy powershell.exe -NoProfile -Command 'Write-Output ran-anyway') -join "`n"
Check ($LASTEXITCODE -eq 3 -and $out -match 'busy: memory \(no reading of available memory' -and $out -notmatch 'not enough memory|ran-anyway') "a reading of 0 waits on the normal path instead of refusing at once (exit $LASTEXITCODE)" "     $($out -replace "`n", "`n     ")"
$env:MAILCRANE_HEAVY_MAX_WAIT_SECONDS = '3'
$env:MAILCRANE_HEAVY_FREE_MB_FILE = $plentyFile
Remove-Item -Force $freeFile, $built, $fakeGradlew -ErrorAction SilentlyContinue

# 6b. Under 10 GB free on the disk, a heavy job is refused at once (#1067); the sweep itself is not.
$env:MAILCRANE_HEAVY_FREE_DISK_GB = '5'
$started = Get-Date
$out = (& powershell.exe -NoProfile -ExecutionPolicy Bypass -File $heavy powershell.exe -NoProfile -Command 'Write-Output ran-anyway') -join "`n"
Check ($LASTEXITCODE -eq 3 -and $out -match 'disk: 5\.0 GB free \(under 10 GB\), run disk-sweep' -and $out -notmatch 'ran-anyway' -and ((Get-Date) - $started).TotalSeconds -lt 30) "under 10 GB of disk a heavy job exits 3 at once, saying to run disk-sweep (exit $LASTEXITCODE): $out"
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
$env:MAILCRANE_HEAVY_FREE_DISK_GB = '500'
Remove-Item -Recurse -Force $sweepDir -ErrorAction SilentlyContinue

# A long holder for the next tests: heavy.ps1 running a 60 s sleep, as seat 'test-seat'.
$holders = 0
function Start-Holder {
    $env:DEV_SYNC_SEAT = 'test-seat'
    $script:holders++
    $p = Start-Heavy "holder-$($script:holders)" @('powershell.exe', '-NoProfile', '-Command', 'Start-Sleep -Seconds 60')
    Remove-Item Env:\DEV_SYNC_SEAT
    $until = (Get-Date).AddSeconds(15)
    while (-not (Test-Path $env:MAILCRANE_HEAVY_LOCK_FILE) -and (Get-Date) -lt $until) { Start-Sleep -Milliseconds 200 }
    return $p
}
function Test-MutexFree {
    $started = Get-Date
    # Its output (a "waiting for" line) must not join the returned value.
    & powershell.exe -NoProfile -ExecutionPolicy Bypass -File $heavy powershell.exe -NoProfile -Command 'exit 0' | Out-Host
    return ($LASTEXITCODE -eq 0 -and ((Get-Date) - $started).TotalSeconds -lt 30)
}

# 6c. A lock record that can't be written doesn't stop the run (#1636): the mutex is the lock, the
#     record only bookkeeping. The file is held with no sharing for the whole run.
$lockHeld = [IO.File]::Open($env:MAILCRANE_HEAVY_LOCK_FILE, 'OpenOrCreate', 'ReadWrite', 'None')
try { $out = (& powershell.exe -NoProfile -ExecutionPolicy Bypass -File $heavy powershell.exe -NoProfile -Command 'Write-Output ran-unrecorded') -join "`n"; $code = $LASTEXITCODE }
finally { $lockHeld.Dispose() }
Remove-Item -Force $env:MAILCRANE_HEAVY_LOCK_FILE -ErrorAction SilentlyContinue
Check ($code -eq 0 -and $out -match "couldn't record the holder \(.+\); running anyway" -and $out -match 'ran-unrecorded') "a lock record that can't be written is reported, and the run goes on (exit $code)" "     $($out -replace "`n", "`n     ")"
Check (Test-MutexFree) 'after a run without a record the mutex is free at once'

# 6d. WMI that can't read this run's parent (every try failing) ends in exit 3, "try later", before
#     anything runs: never exit 1, which reads as the command failing (#1636).
$env:MAILCRANE_HEAVY_CIM_FAIL = 'Win32_Process'
$out = (& powershell.exe -NoProfile -ExecutionPolicy Bypass -File $heavy powershell.exe -NoProfile -Command 'Write-Output ran-without-wmi') -join "`n"
$code = $LASTEXITCODE
Remove-Item Env:\MAILCRANE_HEAVY_CIM_FAIL
Check ($code -eq 3 -and $out -match "busy: couldn't read this run's parent process from WMI" -and $out -notmatch 'ran-without-wmi') "a WMI failure on the parent read exits 3 and runs nothing (exit $code)" "     $($out -replace "`n", "`n     ")"
Check (Test-MutexFree) 'after a WMI refusal the mutex is free at once'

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
$null = Wait-Until { $holder.HasExited -and -not (Test-Path $env:MAILCRANE_HEAVY_LOCK_FILE) }
Check ($cancelCode -eq 0 -and $holder.HasExited -and -not (Test-Path $env:MAILCRANE_HEAVY_LOCK_FILE)) '-Cancel stops your own job and clears the lock file'
Check (Test-MutexFree) 'after -Cancel the mutex is free at once'

# 9. A run whose parent dies is stopped by its watchdog, and frees the mutex (#649).
$parent = Start-Process powershell.exe -PassThru -WindowStyle Hidden -ArgumentList @(
    '-NoProfile', '-Command',
    "& powershell.exe -NoProfile -ExecutionPolicy Bypass -File '$heavy' powershell.exe -NoProfile -Command 'Start-Sleep -Seconds 60'"
)
# The watchdog polls every second, but each poll reads the caller's start time over CIM and the stop
# enumerates Win32_Process, so on a loaded runner the stop lands several round trips after the parent's
# death, and the lock file and mutex follow it. The case waits on each state, not on a delay (#2151).
# The file can show before its JSON is whole, so wait for a parsable pid, not just for the file.
$runPid = 0
$lockSeen = Wait-Until {
    try { $script:runPid = [int]((Get-Content -Raw $env:MAILCRANE_HEAVY_LOCK_FILE | ConvertFrom-Json).pid) } catch { $script:runPid = 0 }
    $script:runPid -gt 0
}
Check $lockSeen 'an orphan test run takes the lock' (Format-Runs @() @($env:MAILCRANE_HEAVY_LOCK_FILE))
if ($lockSeen -and $runPid) {
    Stop-Quiet $parent.Id
    $gone = Wait-Until { -not (Get-Process -Id $runPid -ErrorAction SilentlyContinue) }
    $detail = @(
        "     run pid $runPid alive: $([bool](Get-Process -Id $runPid -ErrorAction SilentlyContinue))",
        "     outer parent pid $($parent.Id) alive: $([bool](Get-Process -Id $parent.Id -ErrorAction SilentlyContinue))",
        "     lock file: $(if (Test-Path $env:MAILCRANE_HEAVY_LOCK_FILE) { (Get-Content -Raw $env:MAILCRANE_HEAVY_LOCK_FILE).Trim() } else { 'absent' })",
        (Format-Runs @() @($env:MAILCRANE_HEAVY_LOCK_FILE))
    ) -join "`n"
    Check $gone 'a run whose parent died is stopped' $detail
    # When the run never stopped, the later waits would only repeat the failure for minutes.
    $rest = if ($gone) { $slow } else { 1 }
    $lockGone = Wait-Until { -not (Test-Path $env:MAILCRANE_HEAVY_LOCK_FILE) } $rest
    Check $lockGone "the orphan's lock file is cleared"
    $mutexFree = Wait-Until { Test-MutexFree } $rest
    Check $mutexFree "an orphan's mutex is free at once"
} else {
    Stop-Quiet $parent.Id
}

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
$runPid = 0
$null = Wait-Until {
    try { $script:runPid = [int]((Get-Content -Raw $env:MAILCRANE_HEAVY_LOCK_FILE | ConvertFrom-Json).pid) } catch { $script:runPid = 0 }
    $script:runPid -gt 0
}
$build = $null
$until = (Get-Date).AddSeconds(20)
while (-not $build -and (Get-Date) -lt $until) {
    $build = Get-CimInstance Win32_Process -Filter "ParentProcessId = $runPid" | Where-Object { $_.CommandLine -match 'Start-Sleep' } | Select-Object -First 1
    if (-not $build) { Start-Sleep -Milliseconds 300 }
}
Start-Sleep -Seconds 6
Check ($runPid -gt 0) "the run pid was read from the lock file"
if ($runPid -gt 0) { Stop-Process -Id $runPid -Force }  # the step under test: a failed kill must show
$until = (Get-Date).AddSeconds(20)
while ($build -and (Get-Process -Id $build.ProcessId -ErrorAction SilentlyContinue) -and (Get-Date) -lt $until) { Start-Sleep -Milliseconds 300 }
$why = if (-not $build) { 'the build never showed up as a child of the run' } else { "build pid $($build.ProcessId)" }
Check ($build -and -not (Get-Process -Id $build.ProcessId -ErrorAction SilentlyContinue)) "killing the run stops the build it started ($why)"
if ($build) { Stop-Quiet $build.ProcessId }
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

Remove-Item Env:\MAILCRANE_HEAVY_MUTEX, Env:\MAILCRANE_HEAVY_LOCK_FILE, Env:\MAILCRANE_HEAVY_WATCH_SECONDS, Env:\MAILCRANE_HEAVY_FREE_MB_FILE, Env:\MAILCRANE_HEAVY_FREE_DISK_GB, Env:\MAILCRANE_HEAVY_POLL_SECONDS, Env:\MAILCRANE_HEAVY_MEMORY_POLL_SECONDS, Env:\MAILCRANE_HEAVY_CIM_FAIL -ErrorAction SilentlyContinue
Remove-Item -Recurse -Force $plentyFile, $runDir -ErrorAction SilentlyContinue

if ($failed) { exit 1 }
Write-Host 'all heavy.ps1 tests passed'
exit 0
