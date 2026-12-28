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
# The per-crate tests' fixtures are old all through, which the whole-folder rule (#2145) would remove: it is off for them.
$env:DISK_SWEEP_NO_IDLE_TARGETS = '1'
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
    Assert-Equal $true (($low -join "`n") -match 'at most 55 GB free .*cutoff is 6 h') 'low space says the cutoff is 6 h'
    & powershell -NoProfile -File $sweep -WorktreesDir $fixture -Crates mailcrane-z -Targets none -CargoOnly -Apply -FreeGB 40 -KeepHours 24 | Out-Null
    Assert-Equal 12 (Get-Count (Join-Path $build 'mailcrane-z')) 'an explicit -KeepHours overrides the low-space cutoff'
    & powershell -NoProfile -File $sweep -WorktreesDir $fixture -Crates mailcrane-z -Targets none -CargoOnly -Apply -FreeGB 40 | Out-Null
    Assert-Equal 8 (Get-Count (Join-Path $build 'mailcrane-z')) 'under 50 GB: units over 6 h beyond the newest 8 go'

    # #872: no knife-edge at 50 GB. 50.4 GB free is the 6-h tier (it used to be 24 h), and so is exactly 55 GB;
    # 55.1 GB is not, unless the target folders hold over 50 GB, and the output says why.
    foreach ($case in @(@(50.4, 6, 'at most 55 GB free'), @(55, 6, 'at most 55 GB free'))) {
        $o = (& powershell -NoProfile -File $sweep -WorktreesDir $fixture -Crates mailcrane-z -Targets none -CargoOnly -FreeGB $case[0] -TargetsGB 1) -join "`n"
        Assert-Equal $true ($o -match ($case[2] + '.*cutoff is ' + $case[1] + ' h')) "$($case[0]) GB free: the 6-h tier"
    }
    $o = (& powershell -NoProfile -File $sweep -WorktreesDir $fixture -Crates mailcrane-z -Targets none -CargoOnly -FreeGB 55.1 -TargetsGB 49) -join "`n"
    Assert-Equal $false ($o -match 'cutoff is') '55.1 GB free, targets 49 GB: the 24-h cutoff, no tier line'
    $o = (& powershell -NoProfile -File $sweep -WorktreesDir $fixture -Crates mailcrane-z -Targets none -CargoOnly -FreeGB 80 -TargetsGB 52) -join "`n"
    Assert-Equal $true ($o -match 'target folders hold 52\.0 GB, over 50 GB .*cutoff is 6 h') 'target folders over 50 GB: the 6-h tier, with the reason'
    # The real measurement: the fixture's target-seat folder holds files, so a tiny -TargetsLowGB is passed; an
    # explicit -KeepHours skips it.
    $o = (& powershell -NoProfile -File $sweep -WorktreesDir $fixture -Crates mailcrane-z -Targets none -CargoOnly -FreeGB 80 -TargetsLowGB 0.0000001) -join "`n"
    Assert-Equal $true ($o -match 'target folders hold .* GB, over 1E-07 GB .*cutoff is 6 h|target folders hold .* GB, over 0\.0000001 GB .*cutoff is 6 h') 'measured target folders over the line: the 6-h tier'
    $o = (& powershell -NoProfile -File $sweep -WorktreesDir $fixture -Crates mailcrane-z -Targets none -CargoOnly -FreeGB 80 -TargetsLowGB 0.0000001 -KeepHours 24) -join "`n"
    Assert-Equal $false ($o -match 'cutoff is') 'an explicit -KeepHours skips the measuring'
    $o = (& powershell -NoProfile -File $sweep -WorktreesDir $fixture -Crates mailcrane-z -Targets none -CargoOnly -FreeGB 30 -TargetsGB 99) -join "`n"
    Assert-Equal $true ($o -match 'under 40 GB free .*cutoff is 2 h') 'under 40 GB stays the 2-h tier whatever the targets hold'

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
    # the `cargo run --bin dev-mail` that one starts, and the server under it. Other cargo processes, and
    # any rustc (a server still compiling writes to its target), naming no folder are unattributed builds
    # (#1952): the run goes on, and only a target folder written in the last 15 minutes is kept. The
    # mailcrane-w units above were just made, so target-seat was written minutes ago.
    $devMail = @(
        @{ ProcessId = 100; ParentProcessId = 50; Name = 'cargo.exe'; CreationDate = '2026-12-04T07:00:00'; CommandLine = '"C:\Users\u\.cargo\bin\cargo.exe" xtask dev-mail --state C:\tmp\dm' }
        @{ ProcessId = 101; ParentProcessId = 100; Name = 'xtask.exe'; CreationDate = '2026-12-04T07:00:01'; CommandLine = 'target\debug\xtask.exe dev-mail --state C:\tmp\dm' }
        @{ ProcessId = 102; ParentProcessId = 101; Name = 'cargo.exe'; CreationDate = '2026-12-04T07:00:02'; CommandLine = 'cargo run --quiet -p mailcrane-testkit --bin dev-mail -- --state C:\tmp\dm' }

        @{ ProcessId = 104; ParentProcessId = 102; Name = 'dev-mail.exe'; CreationDate = '2026-12-04T07:00:09'; CommandLine = 'target\debug\dev-mail.exe --state C:\tmp\dm' }
        @{ ProcessId = 105; ParentProcessId = 104; Name = 'java.exe'; CreationDate = '2026-12-04T07:00:10'; CommandLine = 'java -jar helper.jar' }
        @{ ProcessId = 110; ParentProcessId = 50; Name = 'cargo.exe'; CreationDate = '2026-12-04T07:10:00'; CommandLine = 'cargo run -p mailcrane-testkit --bin dev-mail' }
        @{ ProcessId = 111; ParentProcessId = 50; Name = 'cargo.exe'; CreationDate = '2026-12-04T07:11:00'; CommandLine = 'cargo run --bin=dev-mail -- --state x' }
        @{ ProcessId = 50; ParentProcessId = 4; Name = 'powershell.exe'; CreationDate = '2026-12-04T06:00:00'; CommandLine = 'powershell.exe' }
    )
    $procFile = Join-Path $fixture 'processes.json'
    $unattributed = 'kept target-seat: busy: written \d+ min ago while an unattributed cargo runs'
    function Test-Processes([string] $What, $Procs, [bool] $Kept) {
        ConvertTo-Json -Depth 3 @($Procs) | Set-Content -LiteralPath $procFile -Encoding utf8
        $out = & powershell -NoProfile -File $sweep -WorktreesDir $fixture -Crates mailcrane-w -Targets none -CargoOnly -Apply -FreeGB 100 -ProcessesFile $procFile *>&1
        Assert-Equal 0 $LASTEXITCODE "$What (exit)"
        Assert-Equal $Kept (($out -join "`n") -match $unattributed) "$What`: target-seat kept as recently written (got: $($out -join ' | '))"
    }
    Test-Processes 'a dev-mail server alone (and a java under it) keeps nothing' $devMail $false
    Test-Processes 'a dev-mail server still compiling is an unattributed build' ($devMail + @(
            @{ ProcessId = 103; ParentProcessId = 102; Name = 'rustc.exe'; CreationDate = '2026-12-04T07:00:03'; CommandLine = 'rustc --crate-name dev_mail' }
        )) $true
    Test-Processes 'a test of the dev-mail binary is a build' ($devMail + @(
            @{ ProcessId = 120; ParentProcessId = 50; Name = 'cargo.exe'; CreationDate = '2026-12-04T08:00:00'; CommandLine = 'cargo test -p mailcrane-testkit --bin dev-mail' }
        )) $true
    # A shell whose command line starts dev-mail isn't a server: a build it starts beside it still counts.
    Test-Processes 'a shell that starts dev-mail adopts nothing' ($devMail + @(
            @{ ProcessId = 130; ParentProcessId = 50; Name = 'bash.exe'; CreationDate = '2026-12-04T08:00:00'; CommandLine = 'bash -c "cargo xtask dev-mail & cargo build"' }
            @{ ProcessId = 131; ParentProcessId = 130; Name = 'cargo.exe'; CreationDate = '2026-12-04T08:00:01'; CommandLine = 'cargo build' }
        )) $true
    # A process id reused after the dev-mail root's parent exited: a build older than the id's owner isn't its child.
    Test-Processes 'an older process under a reused id is a build' ($devMail + @(
            @{ ProcessId = 400; ParentProcessId = 100; Name = 'cargo.exe'; CreationDate = '2026-12-04T06:30:00'; CommandLine = 'cargo test -p mailcrane-imap' }
        )) $true
    # A Gradle daemon naming no folder keeps agent worktrees only, never a target (#1952).
    Test-Processes 'an unattributed java keeps no target' ($devMail + @(
            @{ ProcessId = 300; ParentProcessId = 9; Name = 'java.exe'; CreationDate = '2026-12-04T05:00:00'; CommandLine = 'java GradleDaemon' }
        )) $false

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
    Assert-Equal $true (($out -join "`n") -match 'kept target-live: busy \(heavy job of mailbot\.dev1 pid \d+\)') 'the kept folder is named'
    # The same record with a start time that isn't this process's: a dead job (or a reused id), swept.
    [pscustomobject]@{ pid = $PID; pidStart = $meStart - 10000000; seat = 'mailbot.dev1'; dir = 'C:\w'; command = 'cargo clippy'
        target = (Join-Path $fixture 'target-live'); sinceTicks = [DateTime]::UtcNow.Ticks; endedTicks = $null; exit = $null
    } | ConvertTo-Json -Compress | Set-Content -Encoding utf8 -LiteralPath $record
    & powershell -NoProfile -File $sweep -WorktreesDir $fixture -Crates mailcrane-v -Targets none -CargoOnly -Apply -FreeGB 100 -HeavyLockFile $jobLock | Out-Null
    Assert-Equal 8 (Get-Count $liveBuild) "a dead job's target folder is swept as usual"
    # --- #1952: both roots, a busy set per folder, sub-agent worktrees ------------------------------------
    # Each case has its own pair of roots (wt = .worktrees, cw = .claude\worktrees), so the folders a run
    # sees are only the case's. Every expected kept or removed folder is listed here from the rules.
    function New-Roots([string] $Name) {
        $base = Join-Path $fixture $Name
        foreach ($d in 'wt', 'cw', 'admin') { New-Item -ItemType Directory -Force (Join-Path $base $d) | Out-Null }
        return [pscustomobject]@{ wt = Join-Path $base 'wt'; cw = Join-Path $base 'cw'; admin = Join-Path $base 'admin'; base = $base }
    }
    # A target folder with 10 units of mailcrane-r, all 100 h old, and every folder in it dated 2 days back
    # (New-Item dates the parents now, which would read as a fresh write).
    function New-Target([string] $Dir) {
        $b = Join-Path $Dir 'debug\build\mailcrane-r'
        for ($i = 0; $i -lt 10; $i++) { New-Unit (Join-Path $b ("{0:x16}" -f (700 + $i))) 100 }
        $old = (Get-Date).AddHours(-48)
        foreach ($d in @(Get-Item -LiteralPath $Dir) + @(Get-ChildItem -LiteralPath (Join-Path $Dir 'debug') -Recurse -Directory -Force) + @(Get-Item -LiteralPath (Join-Path $Dir 'debug'))) {
            if ($d.FullName -notmatch '\\[0-9a-f]{16}$') { $d.LastWriteTime = $old }
        }
    }
    function Get-Units([string] $Dir) { Get-Count (Join-Path $Dir 'debug\build\mailcrane-r') }
    function Save-Procs([string] $Path, $Procs) { ConvertTo-Json -Depth 3 -InputObject @($Procs) | Set-Content -LiteralPath $Path -Encoding utf8 }
    function Invoke-Reach($R, [string] $ProcFile, [switch] $Dry, [string] $Wt = $R.wt, [string] $Targets = 'none') {
        $a = @('-NoProfile', '-File', $sweep, '-WorktreesDir', $Wt, '-AgentWorktreesDir', $R.cw, '-Crates', 'mailcrane-r,mailcrane-s', '-Targets', $Targets, '-CargoOnly', '-FreeGB', '100', '-TargetsGB', '0', '-ProcessesFile', $ProcFile, '-HeavyLockFile', (Join-Path $R.base 'none.lock'))
        if (-not $Dry) { $a += '-Apply' }
        $out = & powershell @a *>&1
        return [pscustomobject]@{ code = $LASTEXITCODE; text = (@($out | ForEach-Object { "$_" }) -join "`n") }
    }

    # 1. A rustc naming target-a (any form) keeps it; target-b is swept (before: the whole run stopped).
    #    Forward slashes and other case for target-c under .claude\worktrees, \\?\ for target-d, a build
    #    script's own exe for target-e.
    $r1 = New-Roots 'case1'
    foreach ($t in 'target-a', 'target-b') { New-Target (Join-Path $r1.wt $t) }
    foreach ($t in 'target-c', 'target-d', 'target-e', 'target-f') { New-Target (Join-Path $r1.cw $t) }
    $p1 = Join-Path $r1.base 'procs.json'
    Save-Procs $p1 @(
        @{ ProcessId = 501; ParentProcessId = 1; Name = 'rustc.exe'; CommandLine = "rustc --crate-name x --out-dir $($r1.wt)\target-a\debug\deps -C opt-level=0" }
        @{ ProcessId = 502; ParentProcessId = 1; Name = 'rustc.exe'; CommandLine = 'rustc "-C" "incremental=' + ($r1.cw.ToUpper() -replace '\\', '/') + '/target-c/debug/incremental"' }
        @{ ProcessId = 503; ParentProcessId = 1; Name = 'link.exe'; CommandLine = "link.exe `"/OUT:\\?\$($r1.cw)\target-d\debug\deps\x.exe`"" }
        @{ ProcessId = 504; ParentProcessId = 1; Name = 'build-script-build.exe'; CommandLine = 'build-script-build'; ExecutablePath = "$($r1.cw)\target-e\debug\build\ring-0123456789abcdef\build-script-build.exe" }
    )
    $o = Invoke-Reach $r1 $p1
    Assert-Equal 0 $o.code 'case 1: the run goes on beside a build (exit)'
    Assert-Equal 10 (Get-Units (Join-Path $r1.wt 'target-a')) 'case 1: target-a, named by rustc --out-dir, kept'
    Assert-Equal $true ($o.text -match 'kept target-a: busy \(rustc pid 501\)') "case 1: target-a's reason (got: $($o.text))"
    Assert-Equal 8 (Get-Units (Join-Path $r1.wt 'target-b')) 'case 1: target-b swept'
    Assert-Equal 10 (Get-Units (Join-Path $r1.cw 'target-c')) 'case 1: target-c, named with / and other case, kept'
    Assert-Equal 10 (Get-Units (Join-Path $r1.cw 'target-d')) 'case 1: target-d, named as \\?\ in /OUT:, kept'
    Assert-Equal 10 (Get-Units (Join-Path $r1.cw 'target-e')) "case 1: target-e, a build script's exe, kept"
    Assert-Equal 8 (Get-Units (Join-Path $r1.cw 'target-f')) 'case 1: target-f under .claude\worktrees swept'
    Assert-Equal $true ($o.text -match 'agent cargo build/\s+[\d.,]+ GB\s+\(2 items\)') "case 1: .claude\worktrees targets have their own heading (got: $($o.text))"
    Assert-Equal $true ($o.text -match '(?m)^  cargo build/\s+[\d.,]+ GB\s+\(2 items\)') 'case 1: .worktrees targets under theirs'
    # 5. The total line keeps its format: '  {0,-24} {1,10}' (disk-watch parses it).
    Assert-Equal $true ($o.text -cmatch '(?m)^  total {20}(?=.{10}\r?$) *[\d.,]+ GB\r?$') "case 5: the total line's format (got: $($o.text))"

    # 2. A cargo naming no path: a target written 5 minutes ago is kept, one written 2 days ago swept.
    $r2 = New-Roots 'case2'
    foreach ($t in 'target-new', 'target-old') { New-Target (Join-Path $r2.wt $t) }
    $lockFile = Join-Path $r2.wt 'target-new\debug\.cargo-lock'
    Set-Content -LiteralPath $lockFile -Value '' -Encoding ascii
    (Get-Item -LiteralPath $lockFile).LastWriteTime = (Get-Date).AddMinutes(-5)
    (Get-Item -LiteralPath (Join-Path $r2.wt 'target-new\debug')).LastWriteTime = (Get-Date).AddHours(-48)
    $p2 = Join-Path $r2.base 'procs.json'
    Save-Procs $p2 @(@{ ProcessId = 600; ParentProcessId = 1; Name = 'cargo.exe'; CommandLine = 'cargo test -p mailcrane-core' })
    $o = Invoke-Reach $r2 $p2
    Assert-Equal 10 (Get-Units (Join-Path $r2.wt 'target-new')) 'case 2: written 5 min ago beside an unattributed cargo: kept'
    Assert-Equal $true ($o.text -match 'kept target-new: busy: written [5-6] min ago while an unattributed cargo runs') "case 2: its reason (got: $($o.text))"
    Assert-Equal 8 (Get-Units (Join-Path $r2.wt 'target-old')) 'case 2: written 2 days ago: swept'

    # 2b. A cargo naming only a seat worktree (its --manifest-path) writes to a target it doesn't name:
    #     still unattributed, so a target written 5 minutes ago is kept.
    $r2b = New-Roots 'case2b'
    New-Target (Join-Path $r2b.wt 'target-new')
    $lockFile = Join-Path $r2b.wt 'target-new\debug\.cargo-lock'
    Set-Content -LiteralPath $lockFile -Value '' -Encoding ascii
    (Get-Item -LiteralPath $lockFile).LastWriteTime = (Get-Date).AddMinutes(-5)
    (Get-Item -LiteralPath (Join-Path $r2b.wt 'target-new\debug')).LastWriteTime = (Get-Date).AddHours(-48)
    $p2b = Join-Path $r2b.base 'procs.json'
    Save-Procs $p2b @(@{ ProcessId = 610; ParentProcessId = 1; Name = 'cargo.exe'; CommandLine = "cargo ndk build --manifest-path $($r2b.wt)\dev1\core\Cargo.toml" })
    $o = Invoke-Reach $r2b $p2b
    Assert-Equal 10 (Get-Units (Join-Path $r2b.wt 'target-new')) "case 2b: a cargo naming only a seat worktree doesn't attribute away the target's recent write (got: $($o.text))"

    # 2c. A cargo that starts mid-run: the sweep's own deletions (which date the profile folders now) never
    #     read as its writes (deleting incremental\<target>-<hash> dates debug\incremental now), so both
    #     incremental targets of an old target folder are swept.
    $r2c = New-Roots 'case2c'
    New-Target (Join-Path $r2c.wt 'target-q')
    $incDir = Join-Path $r2c.wt 'target-q\debug\incremental'
    foreach ($t in 'mailcrane_s', 'mailcrane_t') {
        for ($i = 0; $i -lt 10; $i++) { New-Unit (Join-Path $incDir ("{0}-{1}abcdefghij" -f $t, $i)) 100 }
    }
    (Get-Item -LiteralPath $incDir).LastWriteTime = (Get-Date).AddHours(-48)
    $p2c = Join-Path $r2c.base 'procs.json'
    Save-Procs $p2c @()
    Save-Procs "$p2c.2" @(@{ ProcessId = 620; ParentProcessId = 1; Name = 'cargo.exe'; CommandLine = 'cargo test' })
    $o = Invoke-Reach $r2c $p2c -Targets 'mailcrane_s,mailcrane_t'
    Assert-Equal 8 (Get-Units (Join-Path $r2c.wt 'target-q')) 'case 2c: the build units swept'
    Assert-Equal 16 (Get-Count $incDir) "case 2c: both incremental targets swept, the sweep's own deletions not read as a build's writes (got: $($o.text))"

    # 3. Sub-agent worktrees, with stand-ins for git and gh that answer from a world file and log each call.
    $r3 = New-Roots 'case3'
    New-Target (Join-Path $r3.cw 'target-dev1-agent')
    $world = Join-Path $r3.base 'world.json'
    $gitLog = Join-Path $r3.base 'git.log'
    $fakeGit = Join-Path $r3.base 'git.ps1'
    $fakeGh = Join-Path $r3.base 'gh.ps1'
    Set-Content -LiteralPath $fakeGit -Encoding utf8 -Value @'
$world = Get-Content -Raw -LiteralPath $env:DISK_SWEEP_FAKE | ConvertFrom-Json
Add-Content -LiteralPath $env:DISK_SWEEP_FAKE_LOG -Value ('git ' + ($args -join '|')) -Encoding utf8
# git status would refresh (rewrite) the index, which the idle check reads, unless optional locks are off.
if ($env:GIT_OPTIONAL_LOCKS -ne '0') { Add-Content -LiteralPath $env:DISK_SWEEP_FAKE_LOG -Value 'optional locks on' -Encoding utf8 }
$a = @($args)
$dir = ''
$longpaths = $false
while ($a[0] -ceq '-c') { if ($a[1] -eq 'core.longpaths=true') { $longpaths = $true }; $a = @($a[2..($a.Count - 1)]) }
if ($a[0] -ceq '-C') { $dir = $a[1]; $a = @($a[2..($a.Count - 1)]) }
$w = $world.wt.(Split-Path -Leaf $dir)
switch ($a[0]) {
    'status' { foreach ($l in @($w.status)) { if ($l) { $l } }; exit 0 }
    'rev-parse' { $w.head; exit 0 }
    'symbolic-ref' { if ($w.branch) { $w.branch; exit 0 }; exit 1 }
    'merge-base' { if ($a[2] -eq $a[3] -or @($world.ancestors) -contains "$($a[2]) $($a[3])") { exit 0 }; exit 1 }
    'for-each-ref' { "$($w.track)"; exit 0 }
    'branch' { foreach ($l in @($w.contains)) { if ($l) { $l } }; exit 0 }
    'worktree' {
        if ($a[1] -eq 'list') {
            if ($env:DISK_SWEEP_FAKE_LIST_FAIL) { 'fatal: not a git repository'; exit 128 }
            foreach ($l in @($world.listed)) { $l }
            exit 0
        }
        if ($a[1] -eq 'remove') {
            if ($a -contains '--force' -or $a -contains '-f') { 'fatal: --force is never expected'; exit 3 }
            # (#3190) A path past 260 characters: fails without core.longpaths, or always.
            $lp = "$($world.wt.(Split-Path -Leaf $a[-1]).longpath)"
            if ($lp -eq 'always' -or ($lp -eq 'retry' -and -not $longpaths)) { "error: cannot remove '$($a[-1])\x': Filename too long"; exit 1 }
            Remove-Item -LiteralPath $a[-1] -Recurse -Force
        }
        exit 0
    }
}
exit 0
'@
    Set-Content -LiteralPath $fakeGh -Encoding utf8 -Value @'
Add-Content -LiteralPath $env:DISK_SWEEP_FAKE_LOG -Value ('gh ' + ($args -join '|')) -Encoding utf8
if ($env:DISK_SWEEP_FAKE_GH_FAIL) { [Console]::Error.WriteLine('HTTP 403: API rate limit exceeded'); exit 1 }
$world = Get-Content -Raw -LiteralPath $env:DISK_SWEEP_FAKE | ConvertFrom-Json
$branch = $args[[array]::IndexOf($args, '--head') + 1]
$json = $world.prs.$branch
if ($json) { $json } else { '[]' }
exit 0
'@
    # name, idle hours, locked reason, state (status lines, head, branch, upstream track, refs holding HEAD).
    function New-AgentWorktree([string] $Name, [double] $IdleHours, [string] $Locked) {
        $wt = Join-Path $r3.cw $Name
        $adm = Join-Path $r3.admin $Name
        New-Item -ItemType Directory -Force $wt, (Join-Path $adm 'logs') | Out-Null
        Set-Content -LiteralPath (Join-Path $wt 'file.txt') -Value ('x' * 1024) -Encoding ascii
        Set-Content -LiteralPath (Join-Path $wt '.git') -Value "gitdir: $($adm -replace '\\', '/')" -Encoding ascii
        foreach ($f in 'HEAD', 'index', 'logs\HEAD') {
            $p = Join-Path $adm $f
            Set-Content -LiteralPath $p -Value 'x' -Encoding ascii
            (Get-Item -LiteralPath $p).LastWriteTime = (Get-Date).AddHours(-$IdleHours)
        }
        if ($Locked) { Set-Content -LiteralPath (Join-Path $adm 'locked') -Value $Locked -Encoding ascii }
    }
    New-AgentWorktree 'agent-locked' 3 'claude agent agent-locked (pid 999999)'
    New-AgentWorktree 'agent-dirty' 3
    New-AgentWorktree 'agent-half' 3
    New-AgentWorktree 'agent-deldirty' 3
    New-AgentWorktree 'agent-deluntracked' 3
    New-AgentWorktree 'agent-merged' 3
    New-AgentWorktree 'agent-open' 3
    New-AgentWorktree 'agent-young' 1
    New-AgentWorktree 'agent-detached' 3
    New-AgentWorktree 'agent-after' 3
    New-AgentWorktree 'agent-gone' 3
    New-AgentWorktree 'agent-reachable' 3
    New-AgentWorktree 'agent-remote' 3
    New-Item -ItemType Directory -Force (Join-Path $r3.cw 'agent-stale') | Out-Null
    Set-Content -LiteralPath (Join-Path $r3.cw 'agent-stale\.git') -Value "gitdir: $($r3.admin)\agent-missing" -Encoding ascii
    # (#2067) A half-removed worktree has lost its .git file; git still lists it. One is listed, one is a stray folder.
    foreach ($n in 'agent-nogit-listed', 'agent-nogit-stray') {
        New-Item -ItemType Directory -Force (Join-Path $r3.cw $n) | Out-Null
        Set-Content -LiteralPath (Join-Path $r3.cw "$n\file.txt") -Value 'x' -Encoding ascii
    }
    $listedPath = ((Join-Path $r3.cw 'agent-nogit-listed') -replace '\\', '/').ToUpperInvariant()
    $merged = "feat/merged-$([char]0xFC)"
    $worldData = [ordered]@{
        wt = [ordered]@{
            'agent-locked' = @{ head = 'a0'; branch = 'locked-br' }
            'agent-dirty' = @{ status = @(' M src/a.rs', '?? b.txt'); head = 'a1'; branch = 'dirty-br' }
            'agent-half' = @{ status = @(' D src/a.rs', 'D  src/b.rs'); head = 'b1'; branch = 'half-br' }
            'agent-deldirty' = @{ status = @(' D src/a.rs', ' M src/b.rs'); head = 'b2'; branch = 'deldirty-br' }
            'agent-deluntracked' = @{ status = @(' D src/a.rs', ' D src/b.rs', '?? c.txt'); head = 'b3'; branch = 'deluntracked-br' }
            'agent-merged' = @{ head = 'a2'; branch = $merged }
            'agent-open' = @{ head = 'a3'; branch = 'open-br' }
            'agent-young' = @{ head = 'a4'; branch = 'young-br' }
            'agent-detached' = @{ head = 'a5' }
            'agent-after' = @{ head = 'a6'; branch = 'after-br' }
            'agent-gone' = @{ head = 'a7'; branch = 'gone-br'; track = '[gone]' }
            'agent-reachable' = @{ head = 'a8'; contains = @('refs/heads/1234-other') }
            'agent-remote' = @{ head = 'a9'; contains = @('refs/remotes/origin/feat-x') }
        }
        prs = [ordered]@{
            $merged = '[{"number":11,"state":"MERGED","headRefOid":"a2"}]'
            'open-br' = '[{"number":12,"state":"OPEN","headRefOid":"a3"}]'
            'young-br' = '[{"number":13,"state":"MERGED","headRefOid":"a4"}]'
            'after-br' = '[{"number":14,"state":"MERGED","headRefOid":"a6-old"}]'
        }
        ancestors = @('a7 origin/main')
        listed = @('worktree C:/main/checkout', 'HEAD abc', 'branch refs/heads/main', '', "worktree $listedPath", 'HEAD def', 'detached', 'prunable gitdir file points to non-existent location', '')
    }
    $worldData | ConvertTo-Json -Depth 5 | Set-Content -LiteralPath $world -Encoding utf8
    $env:DISK_SWEEP_GIT = $fakeGit
    $env:DISK_SWEEP_GH = $fakeGh
    $env:DISK_SWEEP_FAKE = $world
    $env:DISK_SWEEP_FAKE_LOG = $gitLog
    $p3 = Join-Path $r3.base 'procs.json'
    Save-Procs $p3 @()
    $all = 'agent-locked', 'agent-dirty', 'agent-half', 'agent-deldirty', 'agent-deluntracked', 'agent-merged', 'agent-open', 'agent-young', 'agent-detached', 'agent-after', 'agent-gone', 'agent-reachable', 'agent-remote', 'agent-stale', 'agent-nogit-listed', 'agent-nogit-stray'

    # gh failing: every agent worktree kept, "PR state unknown"; the targets are still swept.
    $env:DISK_SWEEP_FAKE_GH_FAIL = '1'
    $o = Invoke-Reach $r3 $p3
    Remove-Item Env:DISK_SWEEP_FAKE_GH_FAIL
    foreach ($n in $all) { Assert-Equal $true (Test-Path -LiteralPath (Join-Path $r3.cw $n)) "case 3, gh failing: $n kept" }
    Assert-Equal $true ($o.text -match 'kept \.claude/worktrees/agent-gone: PR state unknown') "case 3, gh failing: the reason (got: $($o.text))"
    Assert-Equal 8 (Get-Units (Join-Path $r3.cw 'target-dev1-agent')) 'case 3, gh failing: targets still swept'
    Remove-Item -LiteralPath $gitLog -ErrorAction SilentlyContinue

    # gh that can't be started at all (not on PATH) counts as failing too (#1963 review).
    $env:DISK_SWEEP_GH = Join-Path $r3.base 'no-such-gh.exe'
    $o = Invoke-Reach $r3 $p3
    $env:DISK_SWEEP_GH = $fakeGh
    Assert-Equal $true (Test-Path -LiteralPath (Join-Path $r3.cw 'agent-merged')) 'case 3, gh missing: agent-merged kept'
    Assert-Equal $true ($o.text -match 'kept \.claude/worktrees/agent-merged: PR state unknown') "case 3, gh missing: the reason (got: $($o.text))"
    Remove-Item -LiteralPath $gitLog -ErrorAction SilentlyContinue

    # A dry run lists what it would remove, with its size, and removes nothing.
    $o = Invoke-Reach $r3 $p3 -Dry
    Assert-Equal $true ($o.text -match 'would remove \.claude/worktrees/agent-merged \([\d.,]+ GB\)') "case 3, dry run: agent-merged listed with its size (got: $($o.text))"
    Assert-Equal $true (Test-Path -LiteralPath (Join-Path $r3.cw 'agent-merged')) 'case 3, dry run: nothing removed'
    # (#1968) The output opens with the sweep's own start and free space, in invariant format.
    Assert-Equal $true ($o.text -match '^disk-sweep: started \d{4}-\d\d-\d\dT\d\d:\d\d:\d\dZ\ndisk-sweep: free before 100\.0 GB\n') "case 3: the first two lines (got: $($o.text))"
    Assert-Equal 1 @(Get-Content -LiteralPath $gitLog -Encoding utf8 | Where-Object { $_ -like "gh *--head|$merged|*" }).Count 'case 3: one gh call per branch, the name as one argument'
    Remove-Item -LiteralPath $gitLog -ErrorAction SilentlyContinue

    # (#1968) The caller's console encoding is back after the run, also after a Stop-Sweep exit.
    $encScript = Join-Path $r3.base 'enc.ps1'
    Set-Content -LiteralPath $encScript -Encoding utf8 -Value @'
param($Sweep, $Wt, $Cw, $Procs, $Lock)
[Console]::OutputEncoding = [Text.Encoding]::GetEncoding(437)
& $Sweep -WorktreesDir $Wt -AgentWorktreesDir $Cw -Crates x -Targets none -CargoOnly -FreeGB 100 -ProcessesFile $Procs -HeavyLockFile $Lock *> $null
[Console]::OutputEncoding.CodePage
& $Sweep -WorktreesDir "$Wt-nope" *> $null
[Console]::OutputEncoding.CodePage
'@
    $enc = @(& powershell -NoProfile -File $encScript $sweep $r3.wt $r3.cw $p3 (Join-Path $r3.base 'none.lock'))
    Assert-Equal '437 437' ($enc -join ' ') 'case 3: the console encoding is restored after a normal run and after Stop-Sweep'
    Remove-Item -LiteralPath $gitLog -ErrorAction SilentlyContinue

    # A java naming no folder keeps every agent worktree.
    $pj = Join-Path $r3.base 'procs-java.json'
    Save-Procs $pj @(@{ ProcessId = 700; ParentProcessId = 1; Name = 'java.exe'; CommandLine = 'java -cp C:\g\gradle.jar GradleDaemon' })
    $o = Invoke-Reach $r3 $pj
    Assert-Equal $true (Test-Path -LiteralPath (Join-Path $r3.cw 'agent-merged')) 'case 3: an unattributed java keeps agent-merged'
    Assert-Equal $true ($o.text -match 'kept \.claude/worktrees/agent-merged: busy \(java pid 700') "case 3: the java's reason (got: $($o.text))"

    # A cargo naming no folder keeps every agent worktree too (sub-agents build into the shared targets).
    $pc = Join-Path $r3.base 'procs-cargo.json'
    Save-Procs $pc @(@{ ProcessId = 710; ParentProcessId = 1; Name = 'cargo.exe'; CommandLine = 'cargo test -p mailcrane-core' })
    $o = Invoke-Reach $r3 $pc
    Assert-Equal $true (Test-Path -LiteralPath (Join-Path $r3.cw 'agent-merged')) 'case 3: an unattributed cargo keeps agent-merged'
    Assert-Equal $true ($o.text -match 'kept \.claude/worktrees/agent-merged: busy \(cargo pid 710') "case 3: the cargo's reason (got: $($o.text))"

    # 7 (agent): a process naming agent-merged that starts after the decision keeps it.
    $p7a = Join-Path $r3.base 'procs7.json'
    Save-Procs $p7a @()
    $cwSlash = $r3.cw -replace '\\', '/'
    Save-Procs "$p7a.2" @(@{ ProcessId = 701; ParentProcessId = 1; Name = 'bash.exe'; CommandLine = "bash -c 'make -C $cwSlash/agent-gone; make -C $cwSlash/agent-merged; make -C $cwSlash/agent-reachable'" })
    # target-dev1-agent already has 8 units, so no target deletion takes scan 2 first.
    $o = Invoke-Reach $r3 $p7a
    foreach ($n in 'agent-gone', 'agent-merged', 'agent-reachable') {
        Assert-Equal $true (Test-Path -LiteralPath (Join-Path $r3.cw $n)) "case 7: a process started mid-run keeps $n"
    }
    Assert-Equal $true ($o.text -match 'kept \.claude/worktrees/agent-merged: busy \(bash pid 701\)') "case 7: its reason (got: $($o.text))"
    Remove-Item -LiteralPath $gitLog -ErrorAction SilentlyContinue

    # A Git Bash path (/c/Users/...) names the folder too (#1963 review): the fleet's shells use it.
    $msys = '/' + $r3.cw.Substring(0, 1).ToLower() + ($r3.cw.Substring(2) -replace '\\', '/')
    $pm = Join-Path $r3.base 'procs-msys.json'
    Save-Procs $pm @(@{ ProcessId = 702; ParentProcessId = 1; Name = 'bash.exe'; CommandLine = "bash -c 'cd $msys/agent-merged && make; ls /mnt$msys/agent-gone /cygdrive$msys/agent-reachable'" })
    $o = Invoke-Reach $r3 $pm
    foreach ($n in 'agent-gone', 'agent-merged', 'agent-reachable') {
        Assert-Equal $true (Test-Path -LiteralPath (Join-Path $r3.cw $n)) "case 7b: a Git Bash, WSL or Cygwin path keeps $n"
    }
    Assert-Equal $true ($o.text -match 'kept \.claude/worktrees/agent-merged: busy \(bash pid 702\)') "case 7b: its reason (got: $($o.text))"
    Remove-Item -LiteralPath $gitLog -ErrorAction SilentlyContinue

    # No process table (WMI failing): every agent worktree is kept (#1963 review); the targets are still swept.
    $pu = Join-Path $r3.base 'procs-unavailable.json'
    Set-Content -LiteralPath $pu -Value 'unavailable' -Encoding ascii
    $o = Invoke-Reach $r3 $pu
    Assert-Equal $true (Test-Path -LiteralPath (Join-Path $r3.cw 'agent-merged')) 'case 7c: no process table keeps agent-merged'
    Assert-Equal $true ($o.text -match 'kept \.claude/worktrees/agent-merged: process table unavailable') "case 7c: its reason (got: $($o.text))"
    Remove-Item -LiteralPath $gitLog -ErrorAction SilentlyContinue

    $o = Invoke-Reach $r3 $p3
    Assert-Equal 0 $o.code 'case 3: exit'
    $expectGone = 'agent-merged', 'agent-gone', 'agent-reachable'
    foreach ($n in $all) {
        Assert-Equal ($n -notin $expectGone) (Test-Path -LiteralPath (Join-Path $r3.cw $n)) "case 3: $n $(if ($n -in $expectGone) { 'removed' } else { 'kept' })"
    }
    $reasons = [ordered]@{
        'agent-locked' = 'locked: claude agent agent-locked \(pid 999999\), pid 999999 not running'
        'agent-dirty' = 'dirty \(2 files\)'
        'agent-half' = 'half-removed: 2 tracked files already deleted \(a git worktree remove stopped part-way; finish with git worktree remove --force after checking\)'
        'agent-deldirty' = 'dirty \(2 files\)'
        'agent-deluntracked' = 'dirty \(3 files\)'
        'agent-open' = 'PR #12 is open'
        'agent-young' = 'active 1\.0 h ago'
        'agent-detached' = 'unreachable commits'
        'agent-remote' = 'unreachable commits'
        'agent-after' = "commits after PR #14's head"
        'agent-stale' = 'stale: its admin dir is missing'
        'agent-nogit-listed' = 'half-removed \(no \.git left; a git worktree remove stopped part-way; after checking, delete the folder, then git worktree prune\)'
        'agent-nogit-stray' = 'not a linked worktree \(no \.git file\)'
    }
    foreach ($n in $reasons.Keys) {
        Assert-Equal $true ($o.text -match ("kept \.claude/worktrees/$n`: " + $reasons[$n])) "case 3: $n's reason"
    }
    Assert-Equal 1 @(Get-Content -LiteralPath $gitLog -Encoding utf8 | Where-Object { $_ -match '\|worktree\|list\|--porcelain' }).Count 'case 3: git worktree list runs once per sweep, not once per folder'
    $removes = @(Get-Content -LiteralPath $gitLog -Encoding utf8 | Where-Object { $_ -match '\|worktree\|remove\|' })
    Assert-Equal 3 $removes.Count "case 3: three git worktree remove calls (log: $($removes -join ' / '))"
    Assert-Equal 0 @($removes | Where-Object { $_ -match '\|--force|\|-f(\||$)' }).Count 'case 3: never --force'
    Assert-Equal 1 @(Get-Content -LiteralPath $gitLog -Encoding utf8 | Where-Object { $_ -match '\|worktree\|prune\|--dry-run' }).Count 'case 3: the stale worktree gets a prune --dry-run report, never a prune'
    Assert-Equal 0 @(Get-Content -LiteralPath $gitLog -Encoding utf8 | Where-Object { $_ -match '\|branch\|-[dD]\|' }).Count 'case 3: no branch is deleted'
    Assert-Equal 0 @(Get-Content -LiteralPath $gitLog -Encoding utf8 | Where-Object { $_ -eq 'optional locks on' }).Count "case 3: git runs without optional locks, so the sweep's own git status never reads as activity"
    # (#2067) The list failing: both no-.git folders read as before, and nothing is removed.
    Remove-Item -LiteralPath $gitLog -ErrorAction SilentlyContinue
    $env:DISK_SWEEP_FAKE_LIST_FAIL = '1'
    $ol = Invoke-Reach $r3 $p3 -Dry
    Remove-Item Env:DISK_SWEEP_FAKE_LIST_FAIL
    Assert-Equal $true ($ol.text -match 'kept \.claude/worktrees/agent-nogit-listed: not a linked worktree \(no \.git file\)') "case 3, list failing: the old reason (got: $($ol.text))"
    Assert-Equal $true (Test-Path -LiteralPath (Join-Path $r3.cw 'agent-nogit-listed')) 'case 3, list failing: the folder is kept'
    Remove-Item Env:DISK_SWEEP_GIT, Env:DISK_SWEEP_GH, Env:DISK_SWEEP_FAKE, Env:DISK_SWEEP_FAKE_LOG

    # 3h. Helper worktrees (#3190): .worktrees\helper-* and fixci-*, with the same checks as agent worktrees,
    #     and their own target folder with them. Same git and gh stand-ins, its own world.
    $rh = New-Roots 'case3h'
    $hWorld = Join-Path $rh.base 'world.json'
    $hLog = Join-Path $rh.base 'git.log'
    function New-HelperWorktree([string] $Name, [double] $IdleHours, [string] $Locked) {
        $wt = Join-Path $rh.wt $Name
        $adm = Join-Path $rh.admin $Name
        New-Item -ItemType Directory -Force $wt, (Join-Path $adm 'logs') | Out-Null
        Set-Content -LiteralPath (Join-Path $wt 'file.txt') -Value ('x' * 1024) -Encoding ascii
        Set-Content -LiteralPath (Join-Path $wt '.git') -Value "gitdir: $($adm -replace '\\', '/')" -Encoding ascii
        foreach ($f in 'HEAD', 'index', 'logs\HEAD') {
            $p = Join-Path $adm $f
            Set-Content -LiteralPath $p -Value 'x' -Encoding ascii
            (Get-Item -LiteralPath $p).LastWriteTime = (Get-Date).AddHours(-$IdleHours)
        }
        if ($Locked) { Set-Content -LiteralPath (Join-Path $adm 'locked') -Value $Locked -Encoding ascii }
    }
    # A file of $Bytes bytes, allocated without writing it (so the GB figures in the report move).
    function New-SizedFile([string] $Path, [long] $Bytes) {
        $fs = [IO.File]::Create($Path)
        try { $fs.SetLength($Bytes) } finally { $fs.Dispose() }
    }
    New-HelperWorktree 'helper-12-old' 3
    New-HelperWorktree 'Fixci-merged' 3
    New-HelperWorktree 'helper-locked' 3 'helper of mailbot.lead (pid 999998)'
    New-HelperWorktree 'helper-dirty' 3
    New-HelperWorktree 'helper-open' 3
    New-HelperWorktree 'helper-after' 3
    New-HelperWorktree 'helper-detached' 3
    New-HelperWorktree 'helper-young' 1
    New-HelperWorktree 'helper-tyoung' 3
    New-HelperWorktree 'helper-named' 3
    New-HelperWorktree 'helper-tnamed' 3
    New-HelperWorktree 'helper-long' 3
    New-HelperWorktree 'helper-longfail' 3
    New-HelperWorktree 'helper-tjunc' 3
    New-HelperWorktree 'helper-' 3
    New-Item -ItemType Directory -Force (Join-Path $rh.wt 'helper-stale') | Out-Null
    Set-Content -LiteralPath (Join-Path $rh.wt 'helper-stale\.git') -Value "gitdir: $($rh.admin)\helper-missing" -Encoding ascii
    New-Item -ItemType Directory -Force (Join-Path $rh.wt 'fixci-nogit') | Out-Null
    # Seat worktrees and the shared folders, all looking finished: never candidates.
    foreach ($n in 'dev1', 'qa') { New-HelperWorktree $n 3 }
    foreach ($n in 'qa-artifacts', 'sccache') { New-Item -ItemType Directory -Force (Join-Path $rh.wt $n) | Out-Null }
    # A junction named like a helper, pointing outside the roots.
    $hOutside = Join-Path $rh.base 'outside'
    New-Item -ItemType Directory -Force $hOutside | Out-Null
    Set-Content -LiteralPath (Join-Path $hOutside 'precious.txt') -Value 'keep' -Encoding ascii
    New-Item -ItemType Junction -Path (Join-Path $rh.wt 'helper-junc') -Target $hOutside | Out-Null
    # Target folders: helper-12-old's holds 0.2 GB in a stale unit (the cargo rules take it) and 0.3 GB in deps.
    foreach ($t in 'helper-12-old', 'helper-tyoung', 'helper-tnamed', 'helper-orphan') { New-Target (Join-Path $rh.wt "target-$t") }
    New-SizedFile (Join-Path $rh.wt ('target-helper-12-old\debug\build\mailcrane-r\{0:x16}\big' -f 700)) 200MB
    (Get-Item -LiteralPath (Join-Path $rh.wt ('target-helper-12-old\debug\build\mailcrane-r\{0:x16}\big' -f 700))).LastWriteTime = (Get-Date).AddHours(-200)
    (Get-Item -LiteralPath (Join-Path $rh.wt ('target-helper-12-old\debug\build\mailcrane-r\{0:x16}' -f 700))).LastWriteTime = (Get-Date).AddHours(-200)
    $deps = Join-Path $rh.wt 'target-helper-12-old\debug\deps'
    New-Item -ItemType Directory -Force $deps | Out-Null
    New-SizedFile (Join-Path $deps 'big.rlib') 300MB
    foreach ($d in (Get-Item -LiteralPath $deps), (Get-Item -LiteralPath (Join-Path $deps 'big.rlib')), (Get-Item -LiteralPath (Join-Path $rh.wt 'target-helper-12-old\debug'))) { $d.LastWriteTime = (Get-Date).AddHours(-48) }
    (Get-Item -LiteralPath (Join-Path $rh.wt 'target-helper-tyoung\debug')).LastWriteTime = Get-Date
    New-Item -ItemType Junction -Path (Join-Path $rh.wt 'target-helper-tjunc') -Target $hOutside | Out-Null
    $fixBranch = "fix ci/$([char]0xFC)nicode"
    $hData = [ordered]@{
        wt = [ordered]@{
            'helper-12-old' = @{ head = 'c1'; branch = '3001-old' }
            'Fixci-merged' = @{ head = 'c2'; branch = $fixBranch }
            'helper-locked' = @{ head = 'c3'; branch = 'locked-h' }
            'helper-dirty' = @{ status = @(' M src/a.rs'); head = 'c4'; branch = 'dirty-h' }
            'helper-open' = @{ head = 'c5'; branch = 'open-h' }
            'helper-after' = @{ head = 'c6'; branch = 'after-h' }
            'helper-detached' = @{ head = 'c7' }
            'helper-young' = @{ head = 'c8'; branch = 'young-h' }
            'helper-tyoung' = @{ head = 'c9'; branch = 'tyoung-h' }
            'helper-named' = @{ head = 'ca'; branch = 'named-h' }
            'helper-tnamed' = @{ head = 'cb'; branch = 'tnamed-h' }
            'helper-long' = @{ head = 'cc'; branch = 'long-h'; longpath = 'retry' }
            'helper-longfail' = @{ head = 'cd'; branch = 'longfail-h'; longpath = 'always' }
            'helper-tjunc' = @{ head = 'ce'; branch = 'tjunc-h' }
            'helper-' = @{ head = 'cf'; branch = 'bare-h' }
            'dev1' = @{ head = 'd0'; branch = 'dev1-h' }
            'qa' = @{ head = 'd1'; branch = 'qa-h' }
        }
        prs = [ordered]@{}
        ancestors = @()
        listed = @()
    }
    foreach ($b in '3001-old', $fixBranch, 'young-h', 'tyoung-h', 'named-h', 'tnamed-h', 'long-h', 'longfail-h', 'tjunc-h', 'bare-h', 'dev1-h', 'qa-h', 'locked-h', 'dirty-h') {
        $head = @($hData.wt.Values | Where-Object { $_.branch -eq $b })[0].head
        $hData.prs[$b] = '[{"number":21,"state":"MERGED","headRefOid":"' + $head + '"}]'
    }
    $hData.prs['open-h'] = '[{"number":22,"state":"OPEN","headRefOid":"c5"}]'
    $hData.prs['after-h'] = '[{"number":23,"state":"CLOSED","headRefOid":"c6-old"}]'
    $hData | ConvertTo-Json -Depth 5 | Set-Content -LiteralPath $hWorld -Encoding utf8
    $env:DISK_SWEEP_GIT = $fakeGit
    $env:DISK_SWEEP_GH = $fakeGh
    $env:DISK_SWEEP_FAKE = $hWorld
    $env:DISK_SWEEP_FAKE_LOG = $hLog
    $wtSlash = $rh.wt -replace '\\', '/'
    $ph = Join-Path $rh.base 'procs.json'
    Save-Procs $ph @(
        @{ ProcessId = 801; ParentProcessId = 1; Name = 'bash.exe'; CommandLine = "bash -c 'cd $wtSlash/helper-named && ls'" }
        @{ ProcessId = 802; ParentProcessId = 1; Name = 'rustc.exe'; CommandLine = "rustc --out-dir $($rh.wt)\target-helper-tnamed\debug\deps" }
    )
    $hAll = 'helper-12-old', 'Fixci-merged', 'helper-locked', 'helper-dirty', 'helper-open', 'helper-after', 'helper-detached', 'helper-young', 'helper-tyoung', 'helper-named', 'helper-tnamed', 'helper-long', 'helper-longfail', 'helper-tjunc', 'helper-', 'helper-stale', 'fixci-nogit', 'dev1', 'qa', 'qa-artifacts', 'sccache', 'helper-junc', 'target-helper-12-old', 'target-helper-tyoung', 'target-helper-tnamed', 'target-helper-orphan', 'target-helper-tjunc'

    $o = Invoke-Reach $rh $ph -Dry
    # A dry run lists what it would remove, with sizes, counts each byte once, and removes nothing.
    Assert-Equal $true ($o.text -match 'would remove \.worktrees/helper-12-old \([\d.,]+ GB\)') "case 3h, dry run: helper-12-old listed with its size (got: $($o.text))"
    Assert-Equal $true ($o.text -match 'would remove target-helper-12-old with it \(0\.3 GB\)') "case 3h, dry run: its target, without the 0.2 GB the cargo rule counts (got: $($o.text))"
    Assert-Equal $true ($o.text -match 'cargo build/\s+0\.2 GB') "case 3h, dry run: the cargo rule's part (got: $($o.text))"
    Assert-Equal $true ($o.text -match 'total\s+0\.5 GB') "case 3h, dry run: each byte counted once (got: $($o.text))"
    Assert-Equal $true ($o.text -match 'would remove \.worktrees/Fixci-merged \(') "case 3h, dry run: fixci-* too, any case (got: $($o.text))"
    foreach ($n in $hAll) { Assert-Equal $true (Test-Path -LiteralPath (Join-Path $rh.wt $n)) "case 3h, dry run: $n kept" }
    Remove-Item -LiteralPath $hLog -ErrorAction SilentlyContinue

    # gh failing: every helper worktree kept, "PR state unknown".
    $env:DISK_SWEEP_FAKE_GH_FAIL = '1'
    $o = Invoke-Reach $rh $ph
    Remove-Item Env:DISK_SWEEP_FAKE_GH_FAIL
    foreach ($n in $hAll) { Assert-Equal $true (Test-Path -LiteralPath (Join-Path $rh.wt $n)) "case 3h, gh failing: $n kept" }
    Assert-Equal $true ($o.text -match 'kept \.worktrees/helper-12-old: PR state unknown \(gh failed\)') "case 3h, gh failing: the reason (got: $($o.text))"
    # After the first refusal no more gh calls: each could only end "PR state unknown" and re-trip a rate limit (rule 128).
    $ghCalls = @(Get-Content -LiteralPath $hLog -Encoding utf8 -ErrorAction SilentlyContinue | Where-Object { $_ -like 'gh *' })
    Assert-Equal 1 $ghCalls.Count "case 3h, gh failing: one gh call, then none (got: $($ghCalls -join ' / '))"
    Remove-Item -LiteralPath $hLog -ErrorAction SilentlyContinue

    # -SkipAgentWorktrees (disk-watch's hourly run): no gh call, nothing removed.
    $o = & powershell -NoProfile -File $sweep -WorktreesDir $rh.wt -AgentWorktreesDir $rh.cw -Crates 'mailcrane-r' -Targets none -CargoOnly -FreeGB 100 -TargetsGB 0 -ProcessesFile $ph -HeavyLockFile (Join-Path $rh.base 'none.lock') -SkipAgentWorktrees *>&1
    Assert-Equal 0 @(Get-Content -LiteralPath $hLog -Encoding utf8 -ErrorAction SilentlyContinue | Where-Object { $_ -like 'gh *' }).Count 'case 3h: -SkipAgentWorktrees makes no gh call'
    Assert-Equal $true (Test-Path -LiteralPath (Join-Path $rh.wt 'helper-12-old')) 'case 3h: -SkipAgentWorktrees removes nothing'
    Remove-Item -LiteralPath $hLog -ErrorAction SilentlyContinue

    # The cap: the file checks (junction, stale, no .git, locked) run on all and don't count; of the other 14 only
    # the least recently active are checked; the report says how many waited.
    $oc = & powershell -NoProfile -File $sweep -WorktreesDir $rh.wt -AgentWorktreesDir $rh.cw -Crates 'mailcrane-r' -Targets none -CargoOnly -FreeGB 100 -TargetsGB 0 -ProcessesFile $ph -HeavyLockFile (Join-Path $rh.base 'none.lock') -HelperWorktreeCap 2 *>&1
    $oc = @($oc | ForEach-Object { "$_" }) -join "`n"
    Assert-Equal $true ($oc -match '12 of 14 helper worktrees not checked this run \(cap 2, -HelperWorktreeCap\)') "case 3h: the cap is reported (got: $oc)"
    Assert-Equal $false ($oc -match 'checks them first') "case 3h: a dry run changes no turn, so it promises none (got: $oc)"
    Assert-Equal 6 @([regex]::Matches($oc, '(?m)^\s+(would remove|kept) \.worktrees/')).Count "case 3h: the four file-check keeps plus two checked under the cap (got: $oc)"
    foreach ($n in 'helper-junc', 'helper-stale', 'fixci-nogit', 'helper-locked') {
        Assert-Equal $true ($oc -match "kept \.worktrees/$n`: ") "case 3h: $n kept by the file checks, outside the cap (got: $oc)"
    }
    $hOrder = Join-Path $rh.wt '.disk-sweep-helpers-checked'
    Assert-Equal $false (Test-Path -LiteralPath $hOrder) 'case 3h: a dry run remembers no order'

    # Capped -Apply runs take turns: the next one checks the helpers the last one left (all busy here, so none goes).
    $pBusy = Join-Path $rh.base 'procs-busy.json'
    Save-Procs $pBusy @(
        @{ ProcessId = 804; ParentProcessId = 1; Name = 'bash.exe'; CommandLine = 'bash -c "' + ((@($hAll | Where-Object { $_ -match '^(?i)(helper|fixci)-' }) | ForEach-Object { "ls $wtSlash/$_" }) -join '; ') + '"' }
    )
    $capRun = { @(& powershell -NoProfile -File $sweep -WorktreesDir $rh.wt -AgentWorktreesDir $rh.cw -Crates 'mailcrane-r' -Targets none -CargoOnly -FreeGB 100 -TargetsGB 0 -ProcessesFile $pBusy -HeavyLockFile (Join-Path $rh.base 'none.lock') -HelperWorktreeCap 2 -Apply *>&1 | ForEach-Object { "$_" }) -join "`n" }
    # 14 helpers past the file checks, cap 2, all kept (busy): seven capped runs reach every one, newest included,
    # rather than going back and forth between the oldest two pairs (review of #3208).
    $seen = New-Object 'System.Collections.Generic.List[string]'
    for ($i = 1; $i -le 7; $i++) {
        $ot = & $capRun
        $got = @([regex]::Matches($ot, '(?m)kept \.worktrees/(\S+?):') | ForEach-Object { $_.Groups[1].Value } | Where-Object { $_ -notin 'helper-junc', 'helper-stale', 'fixci-nogit', 'helper-locked' })
        Assert-Equal 2 $got.Count "case 3h, capped run $i checks two (got: $ot)"
        Assert-Equal 0 @($got | Where-Object { $seen.Contains($_) }).Count "case 3h, capped run $i checks two not checked yet (run: $($got -join ', '); before: $($seen -join ', '))"
        foreach ($g in $got) { $seen.Add($g) }
        if ($i -eq 1) { Assert-Equal $true ($ot -match 'the next -Apply run checks them first') "case 3h: a capped -Apply run's plan line (got: $ot)" }
    }
    Assert-Equal 14 @($seen | Select-Object -Unique).Count "case 3h: seven capped runs check all 14, the newest included (got: $($seen -join ', '))"
    Assert-Equal $true ($seen -contains 'helper-young') 'case 3h: the most recently active helper is reached'
    # A capped run where gh fails gave no real check: the turns stay as they were.
    $orderBefore = [IO.File]::ReadAllText($hOrder)
    $env:DISK_SWEEP_FAKE_GH_FAIL = '1'
    $ot = & $capRun
    Remove-Item Env:DISK_SWEEP_FAKE_GH_FAIL
    Assert-Equal $true ($ot -match 'PR state unknown \(gh failed\)') "case 3h: the capped gh-failing run met gh failing (got: $ot)"
    Assert-Equal $orderBefore ([IO.File]::ReadAllText($hOrder)) 'case 3h: a capped run where gh failed writes no check times'
    foreach ($n in $hAll) { Assert-Equal $true (Test-Path -LiteralPath (Join-Path $rh.wt $n)) "case 3h, capped busy runs: $n kept" }

    # A process naming a helper or its target that starts mid-run keeps it.
    $p7h = Join-Path $rh.base 'procs7.json'
    Save-Procs $p7h @()
    Save-Procs "$p7h.2" @(
        @{ ProcessId = 803; ParentProcessId = 1; Name = 'bash.exe'; CommandLine = "bash -c 'make -C $wtSlash/target-helper-12-old; make -C $wtSlash/Fixci-merged; make -C $wtSlash/helper-long; make -C $wtSlash/helper-longfail; make -C $wtSlash/helper-; make -C $wtSlash/helper-tjunc; make -C $wtSlash/helper-named; make -C $wtSlash/helper-tnamed'" }
    )
    $o = Invoke-Reach $rh $p7h
    foreach ($n in 'helper-12-old', 'target-helper-12-old', 'Fixci-merged', 'helper-long', 'helper-') {
        Assert-Equal $true (Test-Path -LiteralPath (Join-Path $rh.wt $n)) "case 3h: a process started mid-run keeps $n"
    }
    Assert-Equal $true ($o.text -match 'kept \.worktrees/helper-12-old: its target folder target-helper-12-old is busy') "case 3h: the target's process keeps the worktree (got: $($o.text))"
    Assert-Equal $true ($o.text -match 'kept target-helper-12-old: busy \(bash pid 803\)') "case 3h: the target's reason (got: $($o.text))"
    Remove-Item -LiteralPath $hLog -ErrorAction SilentlyContinue

    # The gh-failing run took the stale unit; a new one, so the cargo rule and the target removal meet again.
    $u700 = Join-Path $rh.wt ('target-helper-12-old\debug\build\mailcrane-r\{0:x16}' -f 700)
    New-Item -ItemType Directory -Force $u700 | Out-Null
    New-SizedFile (Join-Path $u700 'big') 200MB
    (Get-Item -LiteralPath (Join-Path $u700 'big')).LastWriteTime = (Get-Date).AddHours(-200)
    (Get-Item -LiteralPath $u700).LastWriteTime = (Get-Date).AddHours(-200)
    $o = Invoke-Reach $rh $ph
    Assert-Equal 0 $o.code 'case 3h: exit'
    $hGone = 'helper-12-old', 'target-helper-12-old', 'Fixci-merged', 'helper-long', 'helper-', 'helper-tjunc'
    foreach ($n in $hAll) {
        Assert-Equal ($n -notin $hGone) (Test-Path -LiteralPath (Join-Path $rh.wt $n)) "case 3h: $n $(if ($n -in $hGone) { 'removed' } else { 'kept' })"
    }
    Assert-Equal $true (Test-Path -LiteralPath (Join-Path $hOutside 'precious.txt')) "case 3h: a junction's target is untouched"
    Assert-Equal $true ($o.text -match 'removed \.worktrees/helper-12-old \([\d.,]+ GB\)') "case 3h: helper-12-old reported removed (got: $($o.text))"
    Assert-Equal $true ($o.text -match 'removed target-helper-12-old with it \(0\.3 GB\)') "case 3h: its target reported removed, its remaining 0.3 GB (got: $($o.text))"
    Assert-Equal $true ($o.text -match 'total\s+0\.5 GB') "case 3h: each byte counted once (got: $($o.text))"
    Assert-Equal $true ($o.text -match 'removed \.worktrees/helper-long \(') "case 3h: a path past 260 characters, removed with core.longpaths (got: $($o.text))"
    Assert-Equal $false (Test-Path -LiteralPath $hOrder) 'case 3h: an uncapped -Apply run forgets the order'
    $hReasons = [ordered]@{
        'helper-locked' = 'locked: helper of mailbot\.lead \(pid 999998\), pid 999998 not running'
        'helper-dirty' = 'dirty \(1 files\)'
        'helper-open' = 'PR #22 is open'
        'helper-after' = "commits after PR #23's head"
        'helper-detached' = 'unreachable commits \(a detached HEAD no ref holds\)'
        'helper-young' = 'active 1\.0 h ago \(under 2 h\)'
        'helper-tyoung' = 'active: its target folder target-helper-tyoung written 0\.0 h ago \(under 2 h\)'
        'helper-named' = 'busy \(bash pid 801\)'
        'helper-tnamed' = 'its target folder target-helper-tnamed is busy \(rustc pid 802\)'
        'helper-longfail' = 'git worktree remove failed: error: .*Filename too long'
        'helper-stale' = 'stale: its admin dir is missing'
        'fixci-nogit' = 'not a linked worktree \(no \.git file\)'
        'helper-junc' = 'a junction or symlink, or outside the roots'
    }
    foreach ($n in $hReasons.Keys) {
        Assert-Equal $true ($o.text -match ("kept \.worktrees/$n`: " + $hReasons[$n])) "case 3h: $n's reason (got: $($o.text))"
    }
    $hGit = @(Get-Content -LiteralPath $hLog -Encoding utf8)
    $hRemoves = @($hGit | Where-Object { $_ -match '\|worktree\|remove\|' })
    Assert-Equal 0 @($hRemoves | Where-Object { $_ -match '\|--force|\|-f(\||$)' }).Count 'case 3h: never --force'
    Assert-Equal 0 @($hRemoves | Where-Object { $_ -notmatch '^git -c\|core\.longpaths=true\|-C\|' }).Count "case 3h: every worktree remove sets core.longpaths (log: $($hRemoves -join ' / '))"
    Assert-Equal 1 @($hRemoves | Where-Object { $_ -match '\|worktree\|remove\|.*helper-long$' }).Count "case 3h: one remove for helper-long (log: $($hRemoves -join ' / '))"
    Assert-Equal 1 @($hRemoves | Where-Object { $_ -match '\|worktree\|remove\|.*helper-longfail$' }).Count 'case 3h: one remove for helper-longfail, then kept'
    Assert-Equal 0 @($hGit | Where-Object { $_ -match '\|branch\|-[dD]\|' }).Count 'case 3h: no branch is deleted'
    Assert-Equal 0 @($hGit | Where-Object { $_ -match '[\\/](dev1|qa|qa-artifacts|sccache)(\||$)' }).Count 'case 3h: no git call on a seat worktree or shared folder'
    Assert-Equal 0 @($hGit | Where-Object { $_ -match '\|worktree\|prune(\||$)' -and $_ -notmatch '--dry-run' }).Count 'case 3h: never a prune'
    Remove-Item Env:DISK_SWEEP_GIT, Env:DISK_SWEEP_GH, Env:DISK_SWEEP_FAKE, Env:DISK_SWEEP_FAKE_LOG

    # 4. A junction inside a target pointing outside the roots: not followed, not deleted.
    $r4 = New-Roots 'case4'
    New-Target (Join-Path $r4.wt 'target-j')
    $outside = Join-Path $r4.base 'outside'
    New-Item -ItemType Directory -Force $outside | Out-Null
    Set-Content -LiteralPath (Join-Path $outside 'precious.txt') -Value 'keep' -Encoding ascii
    $oldest = Join-Path $r4.wt ('target-j\debug\build\mailcrane-r\{0:x16}' -f 700)
    New-Item -ItemType Junction -Path (Join-Path $oldest 'link') -Target $outside | Out-Null
    (Get-Item -LiteralPath (Join-Path $oldest 'output')).LastWriteTime = (Get-Date).AddHours(-200)
    (Get-Item -LiteralPath $oldest).LastWriteTime = (Get-Date).AddHours(-200)
    $p4 = Join-Path $r4.base 'procs.json'
    Save-Procs $p4 @()
    $o = Invoke-Reach $r4 $p4
    Assert-Equal $true (Test-Path -LiteralPath (Join-Path $outside 'precious.txt')) 'case 4: the junction target is untouched'
    Assert-Equal $true (Test-Path -LiteralPath $oldest) 'case 4: the unit holding a junction is not deleted'
    Assert-Equal $true ($o.text -match 'holds a junction or symlink') "case 4: reported (got: $($o.text))"
    Assert-Equal 9 (Get-Units (Join-Path $r4.wt 'target-j')) 'case 4: the other stale unit is swept'

    # 8. .worktrees itself a junction (moved to another drive): swept as before, through the root only.
    $r8 = New-Roots 'case8'
    New-Target (Join-Path $r8.wt 'target-z')
    $wtLink = Join-Path $r8.base 'wt-link'
    New-Item -ItemType Junction -Path $wtLink -Target $r8.wt | Out-Null
    $p8 = Join-Path $r8.base 'procs.json'
    Save-Procs $p8 @()
    $o = Invoke-Reach $r8 $p8 -Wt $wtLink
    Assert-Equal 8 (Get-Units (Join-Path $r8.wt 'target-z')) "case 8: a root that is a junction is still swept (got: $($o.text))"

    # 6. A dev-mail server and a java under it block nothing: its targets are swept, nothing is kept.
    $r6 = New-Roots 'case6'
    New-Target (Join-Path $r6.wt 'target-m')
    $p6 = Join-Path $r6.base 'procs.json'
    Save-Procs $p6 $devMail
    $o = Invoke-Reach $r6 $p6
    Assert-Equal 8 (Get-Units (Join-Path $r6.wt 'target-m')) 'case 6: dev-mail (and its java) block no target'
    Assert-Equal $false ($o.text -match 'kept') "case 6: nothing kept (got: $($o.text))"

    # 7. A build that starts between decision and delete (the second scan names target-k): kept.
    $r7 = New-Roots 'case7'
    foreach ($t in 'target-k', 'target-l') { New-Target (Join-Path $r7.wt $t) }
    $p7 = Join-Path $r7.base 'procs.json'
    Save-Procs $p7 @()
    Save-Procs "$p7.2" @(@{ ProcessId = 800; ParentProcessId = 1; Name = 'rustc.exe'; CommandLine = "rustc --out-dir=$($r7.wt)\target-k\debug\deps" })
    $o = Invoke-Reach $r7 $p7
    Assert-Equal 10 (Get-Units (Join-Path $r7.wt 'target-k')) 'case 7: a build started mid-run keeps target-k'
    Assert-Equal $true ($o.text -match 'kept target-k: busy \(rustc pid 800\)') "case 7: its reason (got: $($o.text))"
    Assert-Equal 8 (Get-Units (Join-Path $r7.wt 'target-l')) 'case 7: target-l still swept'

    # 9. QA APKs get the same busy check (#1963 self-review): an adb naming the older main APK keeps it;
    #    without it, the older one goes. The report-only sizes read empty fixture folders, not this machine's.
    $r9 = New-Roots 'case9'
    $qa9 = Join-Path $r9.wt 'qa-artifacts'
    foreach ($d in 'main-old', 'main-new') {
        New-Item -ItemType Directory -Force (Join-Path $qa9 $d) | Out-Null
        Set-Content -LiteralPath (Join-Path $qa9 "$d\app.apk") -Value ('x' * 1024) -Encoding ascii
    }
    (Get-Item -LiteralPath (Join-Path $qa9 'main-old\app.apk')).LastWriteTime = (Get-Date).AddHours(-50)
    $home9 = Join-Path $r9.base 'home'
    New-Item -ItemType Directory -Force $home9 | Out-Null
    $saved9 = @{}
    foreach ($v in 'USERPROFILE', 'TMP', 'TEMP', 'ANDROID_HOME') { $saved9[$v] = [Environment]::GetEnvironmentVariable($v) }
    function Invoke-Qa([string] $ProcFile) {
        foreach ($v in $saved9.Keys) { [Environment]::SetEnvironmentVariable($v, $home9) }
        try {
            $out = & powershell -NoProfile -File $sweep -WorktreesDir $r9.wt -SkipAgentWorktrees -Crates 'mailcrane-r' -Targets 'none' -FreeGB 100 -ProcessesFile $ProcFile -HeavyLockFile (Join-Path $r9.base 'none.lock') -Apply *>&1
        } finally {
            foreach ($v in $saved9.Keys) { [Environment]::SetEnvironmentVariable($v, $saved9[$v]) }
        }
        return (@($out | ForEach-Object { "$_" }) -join "`n")
    }
    $p9 = Join-Path $r9.base 'procs.json'
    Save-Procs $p9 @(@{ ProcessId = 901; ParentProcessId = 1; Name = 'adb.exe'; CommandLine = "adb install -r $qa9\main-old\app.apk" })
    $t9 = Invoke-Qa $p9
    Assert-Equal $true (Test-Path -LiteralPath (Join-Path $qa9 'main-old\app.apk')) "case 9: an adb naming the older main APK keeps it (got: $t9)"
    Assert-Equal $true ($t9 -match 'kept qa-artifacts: busy \(adb pid 901\)') "case 9: its reason (got: $t9)"
    $p9b = Join-Path $r9.base 'procs-none.json'
    Save-Procs $p9b @()
    $t9 = Invoke-Qa $p9b
    Assert-Equal $false (Test-Path -LiteralPath (Join-Path $qa9 'main-old\app.apk')) "case 9: with no process naming it, the older main APK goes (got: $t9)"
    Assert-Equal $true (Test-Path -LiteralPath (Join-Path $qa9 'main-new\app.apk')) 'case 9: the newest main APK stays'
    # --- #2145: whole idle target folders, sccache cap, old QA screenshots and logs ------------------------
    $env:MAILCRANE_HEAVY = '1'
    Remove-Item Env:DISK_SWEEP_NO_IDLE_TARGETS -ErrorAction SilentlyContinue
    function Set-Aged([string] $Path, [double] $HoursAgo) {
        $when = (Get-Date).AddHours(-$HoursAgo)
        foreach ($i in @(Get-ChildItem -LiteralPath $Path -Recurse -Force | Sort-Object { $_.FullName.Length } -Descending)) { $i.LastWriteTime = $when }
        (Get-Item -LiteralPath $Path).LastWriteTime = $when
    }
    function New-IdleFixture([string] $Name, [string[]] $Targets) {
        $base = Join-Path $fixture $Name
        $wt = Join-Path $base 'wt'
        foreach ($t in $Targets) {
            $f = Join-Path $wt "$t\debug\deps\x.rlib"
            New-Item -ItemType Directory -Force (Split-Path $f) | Out-Null
            Set-Content -LiteralPath $f -Value ('x' * 4096) -Encoding ascii
        }
        New-Item -ItemType Directory -Force $wt | Out-Null
        return [pscustomobject]@{ base = $base; wt = $wt }
    }
    function Invoke-Idle($R, [string[]] $Extra = @()) {
        $a = @('-NoProfile', '-File', $sweep, '-WorktreesDir', $R.wt, '-Crates', 'x', '-Targets', 'none', '-CargoOnly', '-HeavyLockFile', (Join-Path $R.base 'none.lock')) + $Extra
        return ((& powershell @a *>&1 | ForEach-Object { "$_" }) -join "`n")
    }
    $emptyProcs = Join-Path $fixture 'idle-procs.json'
    Set-Content -LiteralPath $emptyProcs -Value '[]' -Encoding utf8

    # An idle folder (6.5 h) is reported by a dry run, kept, and removed with -Apply; a folder written an hour ago,
    # and one with a single new file deep inside, stay. Its size is its own report line.
    $ri = New-IdleFixture 'idle1' @('target-idle', 'target-fresh', 'target-deep')
    Set-Aged (Join-Path $ri.wt 'target-idle') 6.5
    Set-Aged (Join-Path $ri.wt 'target-fresh') 1
    Set-Aged (Join-Path $ri.wt 'target-deep') 20
    (Get-Item -LiteralPath (Join-Path $ri.wt 'target-deep\debug\deps\x.rlib')).LastWriteTime = (Get-Date).AddHours(-1)
    $o = Invoke-Idle $ri @('-FreeGB', '100')
    Assert-Equal $true ($o -match 'idle target folders\s+[\d.,]+ GB\s+\(1 items\)') "idle: a dry run reports the folder on its own line (got: $o)"
    Assert-Equal $true (Test-Path -LiteralPath (Join-Path $ri.wt 'target-idle')) 'idle: a dry run deletes nothing'
    $o = Invoke-Idle $ri @('-FreeGB', '100', '-Apply')
    Assert-Equal $false (Test-Path -LiteralPath (Join-Path $ri.wt 'target-idle')) "idle: -Apply removes the idle folder (got: $o)"
    Assert-Equal $true (Test-Path -LiteralPath (Join-Path $ri.wt 'target-fresh')) 'idle: a folder written within the cutoff stays'
    Assert-Equal $true (Test-Path -LiteralPath (Join-Path $ri.wt 'target-deep\debug\deps\x.rlib')) 'idle: one new file deep inside keeps the folder'

    # Under 30 GB free the cutoff is 2 h: 3 h idle goes, and not with plenty of space.
    $r2 = New-IdleFixture 'idle2' @('target-three')
    Set-Aged (Join-Path $r2.wt 'target-three') 3
    Invoke-Idle $r2 @('-FreeGB', '100', '-Apply') | Out-Null
    Assert-Equal $true (Test-Path -LiteralPath (Join-Path $r2.wt 'target-three')) 'idle: 3 h old with 100 GB free stays (6 h)'
    Invoke-Idle $r2 @('-FreeGB', '25', '-Apply') | Out-Null
    Assert-Equal $false (Test-Path -LiteralPath (Join-Path $r2.wt 'target-three')) 'idle: 3 h old with 25 GB free goes (2 h)'

    # A process naming the folder, an unattributed cargo, or a live heavy job keeps an idle folder.
    $r3 = New-IdleFixture 'idle3' @('target-named', 'target-other')
    Set-Aged (Join-Path $r3.wt 'target-named') 10
    Set-Aged (Join-Path $r3.wt 'target-other') 10
    $named = Join-Path $r3.base 'named.json'
    ConvertTo-Json -Depth 3 @(@{ ProcessId = 700; ParentProcessId = 1; Name = 'rustc.exe'; CommandLine = "rustc --out-dir=$($r3.wt)\target-named\debug\deps" }) | Set-Content -LiteralPath $named -Encoding utf8
    $o = Invoke-Idle $r3 @('-FreeGB', '100', '-Apply', '-ProcessesFile', $named)
    Assert-Equal $true (Test-Path -LiteralPath (Join-Path $r3.wt 'target-named')) 'idle: a process naming the folder keeps it'
    Assert-Equal $false (Test-Path -LiteralPath (Join-Path $r3.wt 'target-other')) "idle: another idle folder still goes (got: $o)"
    $r3b = New-IdleFixture 'idle3b' @('target-a')
    Set-Aged (Join-Path $r3b.wt 'target-a') 10
    $bare = Join-Path $r3b.base 'bare.json'
    ConvertTo-Json -Depth 3 @(@{ ProcessId = 701; ParentProcessId = 1; Name = 'cargo.exe'; CommandLine = 'cargo build' }) | Set-Content -LiteralPath $bare -Encoding utf8
    Invoke-Idle $r3b @('-FreeGB', '100', '-Apply', '-ProcessesFile', $bare) | Out-Null
    Assert-Equal $true (Test-Path -LiteralPath (Join-Path $r3b.wt 'target-a')) 'idle: a cargo naming no folder keeps every target'
    $r3c = New-IdleFixture 'idle3c' @('target-job')
    Set-Aged (Join-Path $r3c.wt 'target-job') 10
    $lock3 = Join-Path $r3c.base 'heavy.lock'
    [pscustomobject]@{ pid = $PID; pidStart = $meStart; seat = 'mailbot.dev1'; dir = 'C:\w'; command = 'cargo clippy'
        target = (Join-Path $r3c.wt 'target-job'); sinceTicks = [DateTime]::UtcNow.Ticks; endedTicks = $null; exit = $null
    } | ConvertTo-Json -Compress | Set-Content -Encoding utf8 -LiteralPath "$lock3.job-$PID.json"
    & powershell -NoProfile -File $sweep -WorktreesDir $r3c.wt -Crates x -Targets none -CargoOnly -FreeGB 100 -Apply -HeavyLockFile $lock3 | Out-Null
    Assert-Equal $true (Test-Path -LiteralPath (Join-Path $r3c.wt 'target-job')) 'idle: a live heavy-job record keeps the folder'

    # A folder kept whole only because a cargo names no folder (it could be building anywhere) still gets its
    # per-crate sweep, a dry run and -Apply alike (review of #2148): 10 units, the 2 beyond the 8 newest go.
    $r3d = New-Roots 'idle3d'
    New-Target (Join-Path $r3d.wt 'target-quiet')
    $bare3d = Join-Path $r3d.base 'bare.json'
    Save-Procs $bare3d @(@{ ProcessId = 702; ParentProcessId = 1; Name = 'cargo.exe'; CommandLine = 'cargo build' })
    $o = Invoke-Reach $r3d $bare3d -Dry
    Assert-Equal $true ($o.text -match 'cargo build/\s+[\d.,]+ (GB|MB|KB|B)\s+\(2 items\)') "idle: a dry run still reports the per-crate sweep of a folder kept for an unattributed cargo (got: $($o.text))"
    Assert-Equal 10 (Get-Units (Join-Path $r3d.wt 'target-quiet')) 'idle: a dry run deletes nothing'
    $o = Invoke-Reach $r3d $bare3d
    Assert-Equal 8 (Get-Units (Join-Path $r3d.wt 'target-quiet')) "idle: -Apply sweeps the per-crate units of a folder kept whole for an unattributed cargo (got: $($o.text))"
    Assert-Equal $true (Test-Path -LiteralPath (Join-Path $r3d.wt 'target-quiet')) 'idle: and keeps the folder itself'
    # A junction is never followed: a target-* that is one, and one inside an idle folder.
    $r4 = New-IdleFixture 'idle4' @('target-holder')
    $outside = Join-Path $r4.base 'outside'
    New-Item -ItemType Directory -Force $outside | Out-Null
    Set-Content -LiteralPath (Join-Path $outside 'precious.txt') -Value 'keep' -Encoding ascii
    New-Item -ItemType Junction -Path (Join-Path $r4.wt 'target-link') -Target $outside | Out-Null
    New-Item -ItemType Junction -Path (Join-Path $r4.wt 'target-holder\link') -Target $outside | Out-Null
    Set-Aged (Join-Path $r4.wt 'target-holder') 10
    (Get-Item -LiteralPath $outside).LastWriteTime = (Get-Date).AddHours(-10)
    (Get-Item -LiteralPath (Join-Path $outside 'precious.txt')).LastWriteTime = (Get-Date).AddHours(-10)
    $o = Invoke-Idle $r4 @('-FreeGB', '100', '-Apply')
    Assert-Equal $true (Test-Path -LiteralPath (Join-Path $outside 'precious.txt')) "idle: nothing behind a junction is deleted (got: $o)"
    Assert-Equal $true (Test-Path -LiteralPath (Join-Path $r4.wt 'target-holder')) 'idle: a folder holding a junction stays'
    Assert-Equal $true ($o -match 'holds a junction or symlink') 'idle: the junction is reported'
    $o = Invoke-Idle $r4 @('-FreeGB', '100')
    Assert-Equal $false ($o -match 'idle target folders') 'idle: a dry run doesn''t count a folder holding a junction'
    Assert-Equal $true (Test-Path -LiteralPath (Join-Path $r4.wt 'target-link')) 'idle: a target-* that is a junction stays'

    # sccache: trimmed to the cap, oldest first.
    $r5 = New-IdleFixture 'sc' @()
    $sc5 = Join-Path $r5.wt 'sccache'
    foreach ($n in 1..4) {
        $f = Join-Path $sc5 "ab\f$n.bin"
        New-Item -ItemType Directory -Force (Split-Path $f) | Out-Null
        [IO.File]::WriteAllBytes($f, (New-Object byte[] 1MB))
        (Get-Item -LiteralPath $f).LastWriteTime = (Get-Date).AddHours(-$n)   # f4 oldest
    }
    $capGB = 2.5 / 1024   # 2.5 MB: two of the four go
    $o = Invoke-Idle $r5 @('-FreeGB', '100', '-SccacheDir', $sc5, '-SccacheCapGB', "$capGB")
    Assert-Equal $true ($o -match 'sccache \(over cap\)\s+[\d.,]+ GB\s+\(2 items\)') "sccache: a dry run reports the two oldest (got: $o)"
    Assert-Equal 4 @(Get-ChildItem -LiteralPath $sc5 -Recurse -File).Count 'sccache: a dry run deletes nothing'
    Invoke-Idle $r5 @('-FreeGB', '100', '-Apply', '-SccacheDir', $sc5, '-SccacheCapGB', "$capGB") | Out-Null
    Assert-Equal 'f1.bin,f2.bin' ((@(Get-ChildItem -LiteralPath $sc5 -Recurse -File).Name | Sort-Object) -join ',') 'sccache: oldest removed first, the newest stay'
    Invoke-Idle $r5 @('-FreeGB', '100', '-Apply', '-SccacheDir', $sc5, '-SccacheCapGB', '8') | Out-Null
    Assert-Equal 2 @(Get-ChildItem -LiteralPath $sc5 -Recurse -File).Count 'sccache: under the cap, nothing goes'

    # qa-artifacts: screenshots and logs over 7 days go, newer ones stay, an APK is left to the PR rules.
    $r6q = New-IdleFixture 'qa' @()
    $qa6 = Join-Path $r6q.wt 'qa-artifacts\main-x'
    New-Item -ItemType Directory -Force $qa6 | Out-Null
    foreach ($n in 'old.png', 'old.log', 'new.png', 'new.log', 'keep.apk') { Set-Content -LiteralPath (Join-Path $qa6 $n) -Value 'x' -Encoding ascii }
    foreach ($n in 'old.png', 'old.log', 'keep.apk') { (Get-Item -LiteralPath (Join-Path $qa6 $n)).LastWriteTime = (Get-Date).AddDays(-8) }
    $o = Invoke-Idle $r6q @('-FreeGB', '100', '-Apply', '-QaDir', (Join-Path $r6q.wt 'qa-artifacts'))
    Assert-Equal 'keep.apk,new.log,new.png' ((@(Get-ChildItem -LiteralPath $qa6 -File).Name | Sort-Object) -join ',') "qa: old screenshots and logs go, newer stay (got: $o)"
    # Only a merged or closed PR's files, and main-* and flow-*, are aged out; an open PR's, one whose state can't
    # be read, other folders and files in the root stay at any age (rule 64; review of #2148).
    $fakeGhQa = Join-Path $r6q.base 'gh-qa.ps1'
    Set-Content -LiteralPath $fakeGhQa -Encoding utf8 -Value @(
        '$n = $args[2]',
        '$state = @{ "101" = "MERGED"; "102" = "OPEN"; "103" = "CLOSED" }[$n]',
        'if (-not $state) { [Console]::Error.WriteLine(''HTTP 404''); exit 1 }',
        '$state',
        'exit 0')
    $env:DISK_SWEEP_GH = $fakeGhQa
    $qaRoot = Join-Path $r6q.wt 'qa-artifacts'
    $qaFiles = @('101-merged\shot.png', '102-open\shot.png', '103-closed\run.log', '104-unknown\shot.png', 'main-abc\shot.png', 'flow-x\shot.png', 'withheld\shot.png', 'loose.png')
    foreach ($f in $qaFiles) {
        $full = Join-Path $qaRoot $f
        New-Item -ItemType Directory -Force (Split-Path $full) | Out-Null
        Set-Content -LiteralPath $full -Value 'x' -Encoding ascii
        (Get-Item -LiteralPath $full).LastWriteTime = (Get-Date).AddDays(-9)
    }
    $o = Invoke-Idle $r6q @('-FreeGB', '100', '-QaDir', $qaRoot)
    Assert-Equal $true ($o -match 'QA screenshots/logs \(old\)\s+[\d.,]+ (GB|MB|KB|B)\s+\(4 items\)') "qa: a dry run counts only merged, closed, main-* and flow-* files (got: $o)"
    $o = Invoke-Idle $r6q @('-FreeGB', '100', '-Apply', '-QaDir', $qaRoot)
    $left = @($qaFiles | Where-Object { Test-Path -LiteralPath (Join-Path $qaRoot $_) })
    Assert-Equal '102-open\shot.png,104-unknown\shot.png,withheld\shot.png,loose.png' ($left -join ',') "qa: an open PR's, an unreadable one's, other folders' and root files stay; the rest go (got: $o)"
} finally {
    Remove-Item Env:MAILCRANE_HEAVY, Env:DISK_SWEEP_GIT, Env:DISK_SWEEP_GH, Env:DISK_SWEEP_FAKE, Env:DISK_SWEEP_FAKE_LOG, Env:DISK_SWEEP_FAKE_GH_FAIL, Env:DISK_SWEEP_NO_IDLE_TARGETS -ErrorAction SilentlyContinue
    Remove-Item -LiteralPath $fixture -Recurse -Force -ErrorAction SilentlyContinue
}

if ($failed -gt 0) {
    Write-Host "$failed check(s) failed" -ForegroundColor Red
    exit 1
}
Write-Output 'ok'
