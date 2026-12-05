<#
.SYNOPSIS
Tests disk-sweep.ps1's cargo rules on a fixture (#615): it keeps the 8 newest
of each crate or target and anything under 24 hours, and never touches a
third-party crate or a target that isn't the workspace's.

.EXAMPLE
scripts/fleet/disk-sweep.test.ps1
Prints "ok" and exits 0, or the failed checks and exits 1.
#>
$sweep = Join-Path $PSScriptRoot 'disk-sweep.ps1'
$fixture = Join-Path ([IO.Path]::GetTempPath()) "disk-sweep-test-$PID"
$failed = 0

function Assert-Equal($Expected, $Actual, [string] $What) {
    if ("$Expected" -ne "$Actual") {
        Write-Host "FAIL: $What`: expected $Expected, got $Actual" -ForegroundColor Red
        $script:failed++
    }
}

# A hash directory with one file, last written $HoursAgo hours ago.
function New-Unit([string] $Path, [double] $HoursAgo) {
    New-Item -ItemType Directory -Force $Path | Out-Null
    $file = Join-Path $Path 'output'
    Set-Content -LiteralPath $file -Value ('x' * 1024) -Encoding ascii
    $when = (Get-Date).AddHours(-$HoursAgo)
    (Get-Item -LiteralPath $file).LastWriteTime = $when
    (Get-Item -LiteralPath $Path).LastWriteTime = $when
}

function Get-Count([string] $Path) { @(Get-ChildItem -LiteralPath $Path -Directory -ErrorAction SilentlyContinue).Count }

try {
    $debug = Join-Path $fixture 'target-seat\debug'
    $build = Join-Path $debug 'build'
    $inc = Join-Path $debug 'incremental'
    # Ours: 12 old (2 to 13 days) and 2 new (1 and 2 hours).
    for ($i = 0; $i -lt 12; $i++) { New-Unit (Join-Path $build ("mailcrane-x\{0:x16}" -f (100 + $i))) (48 + 24 * $i) }
    New-Unit (Join-Path $build 'mailcrane-x\00000000000000aa') 1
    New-Unit (Join-Path $build 'mailcrane-x\00000000000000ab') 2
    # Ours, but only 5 hash directories, all old: fewer than 8, so all kept.
    for ($i = 0; $i -lt 5; $i++) { New-Unit (Join-Path $build ("mailcrane-y\{0:x16}" -f (200 + $i))) 100 }
    # Third-party: 12 old ones, never touched.
    for ($i = 0; $i -lt 12; $i++) { New-Unit (Join-Path $build ("serde\{0:x16}" -f (300 + $i))) 500 }
    # Incremental: our target (10 old), and a target that isn't ours (10 old).
    for ($i = 0; $i -lt 10; $i++) { New-Unit (Join-Path $inc ("mailcrane_x-{0}abcdefghij" -f $i)) (30 + $i) }
    for ($i = 0; $i -lt 10; $i++) { New-Unit (Join-Path $inc ("other_target-{0}abcdefghij" -f $i)) 300 }
    # A cross build is swept too.
    for ($i = 0; $i -lt 10; $i++) { New-Unit (Join-Path $fixture ("target-seat\aarch64-linux-android\debug\build\mailcrane-x\{0:x16}" -f (400 + $i))) 72 }

    $crates = 'mailcrane-x,mailcrane-y'

    # A dry run deletes nothing.
    $dry = & powershell -NoProfile -File $sweep -WorktreesDir $fixture -Crates $crates -Targets mailcrane_x -CargoOnly -FreeGB 100
    Assert-Equal 14 (Get-Count (Join-Path $build 'mailcrane-x')) 'dry run keeps everything'
    Assert-Equal $true (($dry -join "`n") -match 'cargo build/\s+[\d.,]+ GB\s+\(8 items\)') 'dry run counts 6 + 2 build dirs'

    # -Apply outside heavy.ps1 refuses (#721), even with the old -HeavyJobHeld flag.
    Remove-Item Env:MAILCRANE_HEAVY -ErrorAction SilentlyContinue
    & powershell -NoProfile -File $sweep -WorktreesDir $fixture -Crates $crates -Targets mailcrane_x -CargoOnly -FreeGB 100 -Apply | Out-Null
    Assert-Equal 1 $LASTEXITCODE '-Apply outside heavy.ps1 refuses'
    & powershell -NoProfile -File $sweep -WorktreesDir $fixture -Crates $crates -Targets mailcrane_x -CargoOnly -FreeGB 100 -Apply -HeavyJobHeld | Out-Null
    Assert-Equal 1 $LASTEXITCODE '-HeavyJobHeld alone no longer allows -Apply'
    Assert-Equal 14 (Get-Count (Join-Path $build 'mailcrane-x')) 'refused -Apply deletes nothing'

    # heavy.ps1 sets MAILCRANE_HEAVY=1 for the command it runs (a private mutex, so no seat's build is waited on).
    $env:MAILCRANE_HEAVY_MUTEX = "Global\mailcrane-sweep-test-$PID"
    $env:MAILCRANE_HEAVY_LOCK_FILE = Join-Path ([IO.Path]::GetTempPath()) "sweep-test-$PID.lock"
    $seen = & powershell -NoProfile -ExecutionPolicy Bypass -File (Join-Path $PSScriptRoot 'heavy.ps1') powershell.exe -NoProfile -Command 'Write-Output "marker=$env:MAILCRANE_HEAVY"'
    Remove-Item Env:MAILCRANE_HEAVY_MUTEX, Env:MAILCRANE_HEAVY_LOCK_FILE -ErrorAction SilentlyContinue
    Assert-Equal $true (($seen -join "`n") -match 'marker=1') 'heavy.ps1 marks the command it runs'

    # Inside heavy.ps1 (its marker set), -Apply deletes.
    $env:MAILCRANE_HEAVY = '1'
    & powershell -NoProfile -File $sweep -WorktreesDir $fixture -Crates $crates -Targets mailcrane_x -CargoOnly -FreeGB 100 -Apply | Out-Null
    Assert-Equal 0 $LASTEXITCODE '-Apply runs inside heavy.ps1'
    # 14 of ours: the 8 newest stay (2 new + 6 old), 6 old go.
    Assert-Equal 8 (Get-Count (Join-Path $build 'mailcrane-x')) 'keeps the 8 newest of a crate'
    Assert-Equal $true (Test-Path (Join-Path $build 'mailcrane-x\00000000000000aa')) 'keeps the newest'
    Assert-Equal $false (Test-Path (Join-Path $build ('mailcrane-x\{0:x16}' -f 111))) 'deletes the oldest'
    Assert-Equal 5 (Get-Count (Join-Path $build 'mailcrane-y')) 'fewer than 8: all kept'
    Assert-Equal 12 (Get-Count (Join-Path $build 'serde')) 'third-party crate untouched'
    $ours = @(Get-ChildItem -LiteralPath $inc -Directory | Where-Object { $_.Name -like 'mailcrane_x-*' }).Count
    $theirs = @(Get-ChildItem -LiteralPath $inc -Directory | Where-Object { $_.Name -like 'other_target-*' }).Count
    Assert-Equal 8 $ours 'incremental: keeps the 8 newest of our target'
    Assert-Equal 10 $theirs 'incremental: another target untouched'
    Assert-Equal 8 (Get-Count (Join-Path $fixture 'target-seat\aarch64-linux-android\debug\build\mailcrane-x')) 'cross build swept the same way'

    # Nothing younger than 24 h goes, even past the newest 8.
    for ($i = 0; $i -lt 12; $i++) { New-Unit (Join-Path $build ("mailcrane-z\{0:x16}" -f (500 + $i))) (1 + $i) }
    & powershell -NoProfile -File $sweep -WorktreesDir $fixture -Crates mailcrane-z -Targets none -CargoOnly -Apply -FreeGB 100 | Out-Null
    Assert-Equal 12 (Get-Count (Join-Path $build 'mailcrane-z')) 'under 24 h with plenty of space: all kept'

    # Under 50 GB free (#761) the cutoff is 6 h: of 12 units 1 to 12 h old, the 8 newest stay (1-8 h)
    # and the 4 older than 6 h beyond them go. -KeepHours given by hand still wins.
    $low = & powershell -NoProfile -File $sweep -WorktreesDir $fixture -Crates mailcrane-z -Targets none -CargoOnly -FreeGB 40
    Assert-Equal $true (($low -join "`n") -match 'under 50 GB free .*cutoff is 6 h') 'low space says the cutoff is 6 h'
    & powershell -NoProfile -File $sweep -WorktreesDir $fixture -Crates mailcrane-z -Targets none -CargoOnly -Apply -FreeGB 40 -KeepHours 24 | Out-Null
    Assert-Equal 12 (Get-Count (Join-Path $build 'mailcrane-z')) 'an explicit -KeepHours overrides the low-space cutoff'
    & powershell -NoProfile -File $sweep -WorktreesDir $fixture -Crates mailcrane-z -Targets none -CargoOnly -Apply -FreeGB 40 | Out-Null
    Assert-Equal 8 (Get-Count (Join-Path $build 'mailcrane-z')) 'under 50 GB: units over 6 h beyond the newest 8 go'

    # Under 40 GB free (#795) the cutoff is 2 h. Fresh units: 12 aged 0.5 to about 5.5 h, so with 8
    # kept (0.5-3.7 h) the 4 oldest (4.1-5.5 h, all over 2 h) go; at 45 GB (the 6-h tier) none of them would.
    for ($i = 0; $i -lt 12; $i++) { New-Unit (Join-Path $build ("mailcrane-w\{0:x16}" -f (600 + $i))) (0.5 + 0.45 * $i) }
    $crit = & powershell -NoProfile -File $sweep -WorktreesDir $fixture -Crates mailcrane-w -Targets none -CargoOnly -FreeGB 30
    Assert-Equal $true (($crit -join "`n") -match 'under 40 GB free .*cutoff is 2 h') 'under 40 GB says the cutoff is 2 h'
    & powershell -NoProfile -File $sweep -WorktreesDir $fixture -Crates mailcrane-w -Targets none -CargoOnly -Apply -FreeGB 45 | Out-Null
    Assert-Equal 12 (Get-Count (Join-Path $build 'mailcrane-w')) 'at 45 GB the 6-h tier keeps units under 6 h'
    & powershell -NoProfile -File $sweep -WorktreesDir $fixture -Crates mailcrane-w -Targets none -CargoOnly -Apply -FreeGB 30 | Out-Null
    Assert-Equal 8 (Get-Count (Join-Path $build 'mailcrane-w')) 'under 40 GB: units over 2 h beyond the newest 8 go'

    # A running dev-mail server isn't a build (#1473): `cargo xtask dev-mail`, the xtask.exe it starts,
    # the `cargo run --bin dev-mail` that one starts, and the server under it. Other cargo and java
    # processes, and any rustc (a server still compiling writes to its target), still refuse the sweep.
    $devMail = @(
        @{ ProcessId = 100; ParentProcessId = 50; Name = 'cargo.exe'; CreationDate = '2026-12-04T07:00:00'; CommandLine = '"C:\Users\u\.cargo\bin\cargo.exe" xtask dev-mail --state C:\tmp\dm' }
        @{ ProcessId = 101; ParentProcessId = 100; Name = 'xtask.exe'; CreationDate = '2026-12-04T07:00:01'; CommandLine = 'target\debug\xtask.exe dev-mail --state C:\tmp\dm' }
        @{ ProcessId = 102; ParentProcessId = 101; Name = 'cargo.exe'; CreationDate = '2026-12-04T07:00:02'; CommandLine = 'cargo run --quiet -p mailcrane-testkit --bin dev-mail -- --state C:\tmp\dm' }

        @{ ProcessId = 104; ParentProcessId = 102; Name = 'dev-mail.exe'; CreationDate = '2026-12-04T07:00:09'; CommandLine = 'target\debug\dev-mail.exe --state C:\tmp\dm' }
        @{ ProcessId = 110; ParentProcessId = 50; Name = 'cargo.exe'; CreationDate = '2026-12-04T07:10:00'; CommandLine = 'cargo run -p mailcrane-testkit --bin dev-mail' }
        @{ ProcessId = 111; ParentProcessId = 50; Name = 'cargo.exe'; CreationDate = '2026-12-04T07:11:00'; CommandLine = 'cargo run --bin=dev-mail -- --state x' }
        @{ ProcessId = 50; ParentProcessId = 4; Name = 'powershell.exe'; CreationDate = '2026-12-04T06:00:00'; CommandLine = 'powershell.exe' }
    )
    $procFile = Join-Path $fixture 'processes.json'
    function Test-Processes([string] $What, $Procs, [int] $Code, [string] $Pattern) {
        ConvertTo-Json -Depth 3 @($Procs) | Set-Content -LiteralPath $procFile -Encoding utf8
        $out = & powershell -NoProfile -File $sweep -WorktreesDir $fixture -Crates mailcrane-w -Targets none -CargoOnly -Apply -FreeGB 100 -ProcessesFile $procFile *>&1
        Assert-Equal $Code $LASTEXITCODE "$What (exit)"
        if ($Pattern) { Assert-Equal $true (($out -join "`n") -match $Pattern) "$What`: output matches '$Pattern' (got: $($out -join ' | '))" }
    }
    Test-Processes 'a dev-mail server alone lets the sweep run' $devMail 0 ''
    Test-Processes 'a dev-mail server still compiling refuses' ($devMail + @(
            @{ ProcessId = 103; ParentProcessId = 102; Name = 'rustc.exe'; CreationDate = '2026-12-04T07:00:03'; CommandLine = 'rustc --crate-name dev_mail' }
        )) 1 'a build may be writing: rustc \(103\)\.'
    Test-Processes 'a test of the dev-mail binary is a build' ($devMail + @(
            @{ ProcessId = 120; ParentProcessId = 50; Name = 'cargo.exe'; CreationDate = '2026-12-04T08:00:00'; CommandLine = 'cargo test -p mailcrane-testkit --bin dev-mail' }
        )) 1 'a build may be writing: cargo \(120\)\.'
    # A shell whose command line starts dev-mail isn't a server: a build it starts beside it still counts.
    Test-Processes 'a shell that starts dev-mail adopts nothing' ($devMail + @(
            @{ ProcessId = 130; ParentProcessId = 50; Name = 'bash.exe'; CreationDate = '2026-12-04T08:00:00'; CommandLine = 'bash -c "cargo xtask dev-mail & cargo build"' }
            @{ ProcessId = 131; ParentProcessId = 130; Name = 'cargo.exe'; CreationDate = '2026-12-04T08:00:01'; CommandLine = 'cargo build' }
        )) 1 'a build may be writing: cargo \(131\)\.'
    Test-Processes 'a build beside dev-mail still refuses' ($devMail + @(
            @{ ProcessId = 200; ParentProcessId = 50; Name = 'cargo.exe'; CreationDate = '2026-12-04T08:00:00'; CommandLine = 'cargo build -p mailcrane-core' }
            @{ ProcessId = 201; ParentProcessId = 200; Name = 'rustc.exe'; CreationDate = '2026-12-04T08:00:01'; CommandLine = 'rustc --crate-name mailcrane_core' }
            @{ ProcessId = 300; ParentProcessId = 9; Name = 'java.exe'; CreationDate = '2026-12-04T05:00:00'; CommandLine = 'java GradleDaemon' }
        )) 1 'a build may be writing: cargo \(200\), rustc \(201\), java \(300\)\.'
    # A process id reused after the dev-mail root's parent exited: a build older than the id's owner isn't its child.
    Test-Processes 'an older process under a reused id still refuses' ($devMail + @(
            @{ ProcessId = 400; ParentProcessId = 100; Name = 'cargo.exe'; CreationDate = '2026-12-04T06:30:00'; CommandLine = 'cargo test -p mailcrane-imap' }
        )) 1 'a build may be writing: cargo \(400\)\.'

    # #1673: a live heavy job's target folder is never swept; once its process is gone, it is. The job
    # records sit beside a private lock file; this test's own process stands in for the live job.
    $jobLock = Join-Path $fixture 'jobs\heavy.lock'
    New-Item -ItemType Directory -Force (Split-Path -Parent $jobLock) | Out-Null
    $liveBuild = Join-Path $fixture 'target-live\debug\build\mailcrane-v'
    for ($i = 0; $i -lt 10; $i++) { New-Unit (Join-Path $liveBuild ("{0:x16}" -f (600 + $i))) 100 }
    $meStart = (Get-Process -Id $PID).StartTime.ToUniversalTime().Ticks
    $record = "$jobLock.job-$PID.json"
    [pscustomobject]@{ pid = $PID; pidStart = $meStart; seat = 'mailbot.dev1'; dir = 'C:\w'; command = 'cargo clippy'
        target = (Join-Path $fixture 'target-live'); sinceTicks = [DateTime]::UtcNow.Ticks; endedTicks = $null; exit = $null
    } | ConvertTo-Json -Compress | Set-Content -Encoding utf8 -LiteralPath $record
    $out = & powershell -NoProfile -File $sweep -WorktreesDir $fixture -Crates mailcrane-v -Targets none -CargoOnly -Apply -FreeGB 100 -HeavyLockFile $jobLock
    Assert-Equal 10 (Get-Count $liveBuild) "a live heavy job's target folder isn't swept"
    Assert-Equal $true (($out -join "`n") -match 'kept target-live: a live heavy job uses it, mailbot\.dev1') 'the kept folder is named'
    # The same record with a start time that isn't this process's: a dead job (or a reused id), swept.
    [pscustomobject]@{ pid = $PID; pidStart = $meStart - 10000000; seat = 'mailbot.dev1'; dir = 'C:\w'; command = 'cargo clippy'
        target = (Join-Path $fixture 'target-live'); sinceTicks = [DateTime]::UtcNow.Ticks; endedTicks = $null; exit = $null
    } | ConvertTo-Json -Compress | Set-Content -Encoding utf8 -LiteralPath $record
    & powershell -NoProfile -File $sweep -WorktreesDir $fixture -Crates mailcrane-v -Targets none -CargoOnly -Apply -FreeGB 100 -HeavyLockFile $jobLock | Out-Null
    Assert-Equal 8 (Get-Count $liveBuild) "a dead job's target folder is swept as usual"
} finally {
    Remove-Item Env:MAILCRANE_HEAVY -ErrorAction SilentlyContinue
    Remove-Item -LiteralPath $fixture -Recurse -Force -ErrorAction SilentlyContinue
}

if ($failed -gt 0) {
    Write-Host "$failed check(s) failed" -ForegroundColor Red
    exit 1
}
Write-Output 'ok'
