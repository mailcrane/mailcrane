<#
.SYNOPSIS
Tests heavy.ps1's sccache handling (#1841): MAILCRANE_HEAVY_NO_SCCACHE=1 runs a cargo job without the
cache, and before a cargo job that uses it the server is started and probed, restarted once when it
doesn't answer, and left out of the run when it still doesn't. One run restarts it at a time, never under
another slot holder that uses it, and only with enough of the wait budget left (pre-push's 120 s is).

.DESCRIPTION
A fake sccache and a fake cargo first on PATH, never a real build. The fake sccache logs each call, and
whether this run's job record (written just after the job object is made) already exists. Its probe
(`rustc -vV`) fails the first MAILCRANE_FAKE_SCCACHE_FAIL times, or hangs with MAILCRANE_FAKE_SCCACHE_HANG.
The fake cargo logs the wrappers it sees. Exits 1 if any check fails.

The fake sccache counts its probes with Windows' own find.exe, by full path (#2586): a bare `find` run from
Git Bash (the pre-push hook) is Git's GNU find, which walked the C: drive and outlasted heavy.ps1's 15 s
probe, so a healthy fake server read as dead. A decoy find.bat first on PATH keeps that pinned.

Every case that doesn't set MAILCRANE_HEAVY_SCCACHE_PROBE_SECONDS also gets 90 s (#2586): each fake sccache
call is a cold cmd.exe, which on a machine short of memory (3-4 GB free) can take longer than heavy.ps1's
real 15 s, so a healthy fake server would read as dead and the job run uncached. The cases about
the default or the wait budget (7c, 7c2; a restart costs 3 * probe + 10 s of it) set 15 themselves, the
hang cases set 1 or 2, and the bad values (0, abc) still reach heavy.ps1 as given. Those four cases still
probe under the real 15 s, so on a very slow machine they are the ones that can still fail.
#>
$ErrorActionPreference = 'Stop'
$here = Split-Path -Parent $MyInvocation.MyCommand.Path
$heavy = Join-Path $here 'heavy.ps1'
$failed = $false
# Every variable the test sets is restored at the end, so a dot-sourced run keeps the seat's own values.
$saved = @{}
foreach ($n in 'RUSTC_WRAPPER', 'CARGO_BUILD_RUSTC_WRAPPER', 'MAILCRANE_HEAVY_NO_SCCACHE', 'SCCACHE_DIR', 'SCCACHE_CACHE_SIZE', 'DEV_SYNC_SEAT',
    'MAILCRANE_HEAVY_MUTEX', 'MAILCRANE_HEAVY_LOCK_FILE', 'MAILCRANE_HEAVY_WATCH_SECONDS', 'MAILCRANE_HEAVY_REFUSALS_FILE',
    'MAILCRANE_HEAVY_FREE_MB_FILE', 'MAILCRANE_HEAVY_FREE_DISK_GB', 'SCCACHE_ERROR_LOG', 'SCCACHE_LOG', 'MAILCRANE_HEAVY_SCCACHE_PROBE_SECONDS') {
    $saved[$n] = [Environment]::GetEnvironmentVariable($n)
}
# Its own mutex and lock file, so the tests never wait behind (or block) a real build.
$env:MAILCRANE_HEAVY_MUTEX = "Global\mailcrane-heavy-sccache-test-$PID"
$dir = Join-Path ([IO.Path]::GetTempPath()) "heavy-sccache-test-$PID"
New-Item -ItemType Directory -Force $dir | Out-Null
$env:MAILCRANE_HEAVY_LOCK_FILE = Join-Path $dir 'heavy.lock'
$env:MAILCRANE_HEAVY_WATCH_SECONDS = '1'
$env:MAILCRANE_HEAVY_REFUSALS_FILE = Join-Path $dir 'refusals.csv'
# The machine's own memory and disk never decide a case (#1636).
$plentyFile = Join-Path $dir 'free-mb.txt'
'65536' | Set-Content $plentyFile
$env:MAILCRANE_HEAVY_FREE_MB_FILE = $plentyFile
$env:MAILCRANE_HEAVY_FREE_DISK_GB = '500'
$env:DEV_SYNC_SEAT = 'sccache-seat'
# The shared cache folder (the log lives in it); missing at first, as on a new machine (#1850).
$cacheDir = Join-Path $dir 'cache dir\sccache'
$env:SCCACHE_DIR = $cacheDir
$savedPath = $env:PATH
$savedPathExt = $env:PATHEXT
function Check([bool]$ok, [string]$what, [string]$detail) {
    if ($ok) { Write-Host "ok   $what" } else { Write-Host "FAIL $what"; if ($detail) { Write-Host $detail }; $script:failed = $true }
}

$sccacheLog = Join-Path $dir 'sccache.log'
$probeCount = Join-Path $dir 'probes.txt'
$cargoLog = Join-Path $dir 'cargo.log'
$env:MAILCRANE_FAKE_SCCACHE_LOG = $sccacheLog
$env:MAILCRANE_FAKE_SCCACHE_COUNT = $probeCount
$env:MAILCRANE_FAKE_CARGO_LOG = $cargoLog
$envLog = Join-Path $dir 'sccache-env.log'
$env:MAILCRANE_FAKE_SCCACHE_ENVLOG = $envLog
# The probe timeout each probe ran under, as heavy.ps1's environment gave it (#2586).
$probeLog = Join-Path $dir 'sccache-probe.log'
$env:MAILCRANE_FAKE_SCCACHE_PROBELOG = $probeLog
# The probe timeout a case gets unless it sets one (see the header).
$longProbe = '90'
@(
    '@echo off',
    'set job=no',
    'if exist "%MAILCRANE_HEAVY_LOCK_FILE%.job-*.json" set job=yes',
    '>> "%MAILCRANE_FAKE_SCCACHE_LOG%" echo %* ^| job=%job%',
    'if "%~1"=="--start-server" >> "%MAILCRANE_FAKE_SCCACHE_ENVLOG%" echo ERRLOG=[%SCCACHE_ERROR_LOG%] LOG=[%SCCACHE_LOG%]',
    'if defined MAILCRANE_FAKE_SCCACHE_HANG_STOP if "%~1"=="--stop-server" ping -n 8 127.0.0.1 >nul',
    'if /i "%~nx1"=="clippy-driver.exe" if defined MAILCRANE_FAKE_SCCACHE_HANG_CLIPPY ping -n 8 127.0.0.1 >nul',
    'if /i "%~nx1"=="clippy-driver.exe" if defined MAILCRANE_FAKE_SCCACHE_FAIL_CLIPPY (echo sccache: error: Compiler not supported: "%~1" 1>&2 & exit /b 2)',
    'if /i "%~nx1"=="clippy-driver.exe" exit /b 0',
    'if not "%~1"=="rustc" exit /b 0',
    '>> "%MAILCRANE_FAKE_SCCACHE_PROBELOG%" echo [%MAILCRANE_HEAVY_SCCACHE_PROBE_SECONDS%]',
    'if defined MAILCRANE_FAKE_SCCACHE_HANG ping -n 6 127.0.0.1 >nul',
    '>> "%MAILCRANE_FAKE_SCCACHE_COUNT%" echo x',
    'for /f %%c in (''%SystemRoot%\System32\find.exe /c /v "" ^< "%MAILCRANE_FAKE_SCCACHE_COUNT%"'') do set n=%%c',
    'if defined MAILCRANE_FAKE_SCCACHE_FAIL_FROM if %n% GEQ %MAILCRANE_FAKE_SCCACHE_FAIL_FROM% goto fail',
    'if not defined MAILCRANE_FAKE_SCCACHE_FAIL goto pass',
    'if %n% GTR %MAILCRANE_FAKE_SCCACHE_FAIL% goto pass',
    ':fail',
    'if defined SCCACHE_ERROR_LOG >> "%SCCACHE_ERROR_LOG%" echo fake-sccache-server: connection reset (os error 10054)',
    'echo sccache: error: failed to execute compile 1>&2',
    'echo Failed to send data to or receive data from server 1>&2',
    'echo An existing connection was forcibly closed by the remote host. (os error 10054) 1>&2',
    'exit /b 2',
    ':pass',
    'echo rustc 1.100.0 (fake)',
    'exit /b 0'
) | Set-Content -Encoding ascii (Join-Path $dir 'sccache.bat')
$fakeCargo = Join-Path $dir 'cargo.bat'
@(
    '@echo off',
    '>> "%MAILCRANE_FAKE_CARGO_LOG%" echo RUSTC_WRAPPER=[%RUSTC_WRAPPER%] CARGO_BUILD_RUSTC_WRAPPER=[%CARGO_BUILD_RUSTC_WRAPPER%]',
    'if defined MAILCRANE_FAKE_CARGO_EXIT exit /b %MAILCRANE_FAKE_CARGO_EXIT%',
    'exit /b 0'
) | Set-Content -Encoding ascii $fakeCargo
$fakeGradle = Join-Path $dir 'gradlew.bat'
@(
    '@echo off',
    '>> "%MAILCRANE_FAKE_CARGO_LOG%" echo gradle %*',
    '>> "%MAILCRANE_FAKE_CARGO_LOG%" echo RUSTC_WRAPPER=[%RUSTC_WRAPPER%] CARGO_BUILD_RUSTC_WRAPPER=[%CARGO_BUILD_RUSTC_WRAPPER%]',
    'exit /b 0'
) | Set-Content -Encoding ascii $fakeGradle
# A decoy `find` first on PATH, as Git's GNU find is under Git Bash: the fake sccache must not run it (#2586).
@('@echo off', 'exit /b 9') | Set-Content -Encoding ascii (Join-Path $dir 'find.bat')

function Read-Log([string] $Path) { if (Test-Path $Path) { @(Get-Content $Path | ForEach-Object { $_.TrimEnd() }) } else { @() } }
# One heavy.ps1 run from a clean slate: no logs, no job records, the given environment.
function Invoke-Case([hashtable] $EnvVars, [string[]] $Command, [switch] $KeepStamp) {
    Remove-Item -Force $sccacheLog, $probeCount, $cargoLog, $envLog, $probeLog -ErrorAction SilentlyContinue
    if (-not $KeepStamp) { Remove-Item -Force "$($env:MAILCRANE_HEAVY_LOCK_FILE).sccache-skip" -ErrorAction SilentlyContinue }
    Get-ChildItem -LiteralPath $dir -Filter 'heavy.lock.job-*' | Remove-Item -Force -ErrorAction SilentlyContinue
    foreach ($n in 'RUSTC_WRAPPER', 'CARGO_BUILD_RUSTC_WRAPPER', 'MAILCRANE_HEAVY_NO_SCCACHE', 'SCCACHE_ERROR_LOG', 'SCCACHE_LOG', 'MAILCRANE_FAKE_SCCACHE_FAIL', 'MAILCRANE_FAKE_SCCACHE_FAIL_FROM',
        'MAILCRANE_FAKE_SCCACHE_HANG', 'MAILCRANE_FAKE_SCCACHE_HANG_STOP', 'MAILCRANE_FAKE_SCCACHE_FAIL_CLIPPY', 'MAILCRANE_FAKE_SCCACHE_HANG_CLIPPY', 'MAILCRANE_FAKE_CARGO_EXIT', 'MAILCRANE_HEAVY_SCCACHE_PROBE_SECONDS', 'MAILCRANE_HEAVY_MAX_WAIT_SECONDS', 'MAILCRANE_HEAVY_SCCACHE_SKIP_MINUTES') {
        Remove-Item "Env:\$n" -ErrorAction SilentlyContinue
    }
    if (-not $EnvVars.ContainsKey('MAILCRANE_HEAVY_SCCACHE_PROBE_SECONDS')) { $env:MAILCRANE_HEAVY_SCCACHE_PROBE_SECONDS = $longProbe }
    foreach ($k in $EnvVars.Keys) { Set-Item "Env:\$k" $EnvVars[$k] }
    $env:PATH = "$dir;$savedPath"
    # The fake sccache.bat must win over the fake server's sccache.exe (same folder) when heavy.ps1 looks it up.
    $env:PATHEXT = '.BAT;.CMD;.EXE;.COM'
    $started = Get-Date
    $ErrorActionPreference = 'Continue'
    $out = (& powershell.exe -NoProfile -ExecutionPolicy Bypass -File $heavy @Command 2>&1) -join "`n"
    $code = $LASTEXITCODE
    $ErrorActionPreference = 'Stop'
    $env:PATH = $savedPath
    $env:PATHEXT = $savedPathExt
    return [pscustomobject]@{
        Code = $code; Out = $out; Seconds = ((Get-Date) - $started).TotalSeconds
        Sccache = @(Read-Log $sccacheLog); Cargo = @(Read-Log $cargoLog); Env = @(Read-Log $envLog); Probe = @(Read-Log $probeLog)
    }
}
function Format-Case($R) {
    $lines = @("     exit $($R.Code), $([int]$R.Seconds) s") + @($R.Out -split "`n" | ForEach-Object { "       $_" })
    $lines += '     sccache calls:'; $lines += @($R.Sccache | ForEach-Object { "       $_" })
    $lines += '     cargo saw:'; $lines += @($R.Cargo | ForEach-Object { "       $_" })
    return ($lines -join "`n")
}
# The sccache calls without the job marker, and whether every call came before the job object.
function Get-Calls($R) { @($R.Sccache | ForEach-Object { ($_ -replace ' \| job=\w+$', '').Trim() }) }
function Test-BeforeJob($R) { -not ($R.Sccache | Where-Object { $_ -notmatch '\| job=no$' }) }
# Another run restarting the server: a process holding the restart mutex, returned once it holds it. It
# lets go 2 s after the file $Until exists (heavy.ps1 has reached the point the case is about: no fixed
# delay, which a slow runner would outlast), or after $Seconds.
$holders = @()
$restartMutexName = "$env:MAILCRANE_HEAVY_MUTEX-sccache"
function Start-RestartHolder([int] $Seconds, [string] $Until = '') {
    if ($Until) { Remove-Item -Force -LiteralPath $Until -ErrorAction SilentlyContinue }
    $ready = Join-Path $dir "holder-$([guid]::NewGuid().ToString('N')).ready"
    $script = "`$m = [System.Threading.Mutex]::new(`$false, '$restartMutexName'); `$null = `$m.WaitOne(); " +
        "Set-Content -LiteralPath '$ready' x; `$end = (Get-Date).AddSeconds($Seconds); " +
        "while ((Get-Date) -lt `$end) { if ('$Until' -and (Test-Path -LiteralPath '$Until')) { Start-Sleep -Seconds 2; break }; Start-Sleep -Milliseconds 200 }; " +
        "`$m.ReleaseMutex()"
    $p = Start-Process powershell.exe -WindowStyle Hidden -PassThru -ArgumentList @('-NoProfile', '-Command', $script)
    $script:holders += $p
    $until = (Get-Date).AddSeconds(20)
    while (-not (Test-Path -LiteralPath $ready) -and (Get-Date) -lt $until) { Start-Sleep -Milliseconds 100 }
    return $p
}
$fakeServer = $null
$stampFile = "$($env:MAILCRANE_HEAVY_LOCK_FILE).sccache-skip"
function Write-Stamp([DateTime] $Utc) {
    [pscustomobject]@{ utc = $Utc.ToString('o'); seat = 'other-seat' } | ConvertTo-Json -Compress | Set-Content -Encoding utf8 -LiteralPath $stampFile
}
$withWrapper = 'RUSTC_WRAPPER=[sccache] CARGO_BUILD_RUSTC_WRAPPER=[]'
$noWrapper = 'RUSTC_WRAPPER=[] CARGO_BUILD_RUSTC_WRAPPER=[]'

try {
    # 1. The switch with sccache inherited: no wrapper, sccache never called, one line says so.
    $r = Invoke-Case @{ MAILCRANE_HEAVY_NO_SCCACHE = '1'; RUSTC_WRAPPER = 'sccache'; CARGO_BUILD_RUSTC_WRAPPER = 'sccache.exe' } @($fakeCargo, 'clippy')
    Check ($r.Code -eq 0 -and $r.Cargo.Count -eq 1 -and $r.Cargo[0] -eq $noWrapper) 'the switch: cargo sees neither RUSTC_WRAPPER nor CARGO_BUILD_RUSTC_WRAPPER' (Format-Case $r)
    Check ($r.Sccache.Count -eq 0) 'the switch: sccache is never called' (Format-Case $r)
    Check ($r.Out -match [regex]::Escape('heavy: running without sccache (MAILCRANE_HEAVY_NO_SCCACHE=1).')) 'the switch: the log says it runs without sccache' (Format-Case $r)

    # 2. The switch with another wrapper: that wrapper is kept.
    $r = Invoke-Case @{ MAILCRANE_HEAVY_NO_SCCACHE = '1'; RUSTC_WRAPPER = 'C:\x\other.exe' } @($fakeCargo, 'build')
    Check ($r.Code -eq 0 -and $r.Cargo.Count -eq 1 -and $r.Cargo[0] -eq 'RUSTC_WRAPPER=[C:\x\other.exe] CARGO_BUILD_RUSTC_WRAPPER=[]' -and $r.Sccache.Count -eq 0) 'the switch keeps a wrapper that is not sccache' (Format-Case $r)

    # 3. (#1850) The switch on a Gradle command: the same as for cargo.
    $r = Invoke-Case @{ MAILCRANE_HEAVY_NO_SCCACHE = '1'; RUSTC_WRAPPER = 'sccache' } @($fakeGradle, 'assembleDebug')
    Check ($r.Code -eq 0 -and $r.Cargo.Count -ge 1 -and $r.Cargo[0] -eq 'gradle assembleDebug --max-workers=2') 'the switch on Gradle: the command runs' (Format-Case $r)
    Check ($r.Cargo[1] -eq $noWrapper -and $r.Sccache.Count -eq 0 -and $r.Out -match [regex]::Escape('heavy: running without sccache (MAILCRANE_HEAVY_NO_SCCACHE=1).')) 'the switch on Gradle: no wrapper in its environment, sccache never called, the line printed' (Format-Case $r)
    $r = Invoke-Case @{ MAILCRANE_HEAVY_NO_SCCACHE = '1'; RUSTC_WRAPPER = 'ccache'; CARGO_BUILD_RUSTC_WRAPPER = 'sccache' } @($fakeGradle, 'assembleDebug')
    Check ($r.Cargo[1] -eq 'RUSTC_WRAPPER=[ccache] CARGO_BUILD_RUSTC_WRAPPER=[]' -and $r.Sccache.Count -eq 0) 'the switch on Gradle: ccache is kept, the sccache one dropped' (Format-Case $r)

    # 4. A healthy server: one start, one probe, no restart; cargo keeps the wrapper.
    $r = Invoke-Case @{ RUSTC_WRAPPER = 'sccache' } @($fakeCargo, 'test')
    Check ($r.Code -eq 0 -and ((Get-Calls $r) -join ' / ') -eq '--start-server / rustc -vV') 'healthy server: --start-server, then one probe, nothing else' (Format-Case $r)
    Check ($r.Cargo.Count -eq 1 -and $r.Cargo[0] -eq $withWrapper -and $r.Out -notmatch 'sccache') 'healthy server: cargo sees RUSTC_WRAPPER=sccache, and no sccache line' (Format-Case $r)
    Check (Test-BeforeJob $r) 'healthy server: every sccache call comes before the job object' (Format-Case $r)
    Check (($r.Probe -join ' ') -eq "[$longProbe]") "a case that sets no probe timeout probes under the test's long one ($longProbe s; got $($r.Probe -join ' '))" (Format-Case $r)

    # 5. The probe fails once, then passes: one restart, and the job keeps the wrapper.
    $r = Invoke-Case @{ RUSTC_WRAPPER = 'sccache'; MAILCRANE_FAKE_SCCACHE_FAIL = '1' } @($fakeCargo, 'check')
    Check ($r.Code -eq 0 -and ((Get-Calls $r) -join ' / ') -eq '--start-server / rustc -vV / --stop-server / --start-server / rustc -vV') 'fails once: exactly one --stop-server and one more --start-server, then the probe again' (Format-Case $r)
    Check ($r.Cargo.Count -eq 1 -and $r.Cargo[0] -eq $withWrapper) 'fails once: the job runs with the wrapper' (Format-Case $r)
    Check ($r.Out -match [regex]::Escape("heavy: sccache didn't answer (sccache: error: failed to execute compile); sccache-seat is restarting its server once.") -and $r.Out -match 'answers after the restart') 'fails once: the log names the restart, the error line and the seat' (Format-Case $r)
    Check (Test-BeforeJob $r) 'fails once: the restart comes before the job object' (Format-Case $r)

    # 6. The probe fails twice: one restart only, then the job runs without the wrapper, with its own exit code.
    $r = Invoke-Case @{ RUSTC_WRAPPER = 'sccache'; CARGO_BUILD_RUSTC_WRAPPER = 'sccache'; MAILCRANE_FAKE_SCCACHE_FAIL = '5'; MAILCRANE_FAKE_CARGO_EXIT = '7' } @($fakeCargo, 'check')
    Check (((Get-Calls $r) -join ' / ') -eq '--start-server / rustc -vV / --stop-server / --start-server / rustc -vV') 'fails twice: one restart only' (Format-Case $r)
    Check ($r.Code -eq 7 -and $r.Cargo.Count -eq 1 -and $r.Cargo[0] -eq $noWrapper) "fails twice: the job runs without either wrapper, and exits with its own code (7; got $($r.Code))" (Format-Case $r)
    Check ($r.Out -match [regex]::Escape("heavy: sccache isn't answering (sccache: error: failed to execute compile); running this job without it.")) 'fails twice: the log has the "isn''t answering" line with the first error line' (Format-Case $r)

    # 7. A probe that hangs is abandoned after the probe timeout and counts as failed.
    $r = Invoke-Case @{ RUSTC_WRAPPER = 'sccache'; MAILCRANE_FAKE_SCCACHE_HANG = '1'; MAILCRANE_HEAVY_SCCACHE_PROBE_SECONDS = '1' } @($fakeCargo, 'build')
    Check ($r.Code -eq 0 -and $r.Cargo.Count -eq 1 -and $r.Cargo[0] -eq $noWrapper) 'a hanging probe: the job runs without the wrapper' (Format-Case $r)
    Check ($r.Out -match [regex]::Escape("heavy: sccache isn't answering (no answer within 1 s); running this job without it.") -and @($r.Out -split "`n" | Where-Object { $_ -match 'restarting its server once' }).Count -eq 1) 'a hanging probe: abandoned after the timeout, one restart, then the "isn''t answering" line' (Format-Case $r)
    Check ($r.Seconds -lt 60) "a hanging probe: the run stays well inside the 9-minute budget ($([int]$r.Seconds) s)" (Format-Case $r)

    # 7b. Another heavy job holds a slot, with no record saying it doesn't use sccache: the shared server
    # isn't restarted under it; this job runs uncached.
    $holder = [System.Threading.Mutex]::new($false, $env:MAILCRANE_HEAVY_MUTEX)
    $null = $holder.WaitOne(0)
    try {
        $r = Invoke-Case @{ RUSTC_WRAPPER = 'sccache'; MAILCRANE_FAKE_SCCACHE_FAIL = '1' } @($fakeCargo, 'build')
    } finally { $holder.ReleaseMutex(); $holder.Dispose() }
    Check ($r.Code -eq 0 -and ((Get-Calls $r) -join ' / ') -eq '--start-server / rustc -vV' -and $r.Cargo.Count -eq 1 -and $r.Cargo[0] -eq $noWrapper) 'another job in a slot: no --stop-server, and the job runs without the wrapper' (Format-Case $r)
    Check ($r.Out -match [regex]::Escape("another heavy job is using it, so its server isn't restarted; running this job without it.")) 'another job in a slot: the log says why there was no restart' (Format-Case $r)

    # 7b2. The slot's holder is a live run whose record says it doesn't use sccache: it doesn't block the restart.
    $holder = [System.Threading.Mutex]::new($false, $env:MAILCRANE_HEAVY_MUTEX)
    $null = $holder.WaitOne(0)
    $meStart = (Get-Process -Id $PID).StartTime.ToUniversalTime().Ticks
    [pscustomobject]@{ pid = $PID; pidStart = $meStart; seat = 'other-seat'; dir = $dir; command = 'cargo build'; sinceTicks = [DateTime]::UtcNow.Ticks; sccache = $false } |
        ConvertTo-Json -Compress | Set-Content -Encoding utf8 -LiteralPath $env:MAILCRANE_HEAVY_LOCK_FILE
    try {
        $r = Invoke-Case @{ RUSTC_WRAPPER = 'sccache'; MAILCRANE_FAKE_SCCACHE_FAIL = '1' } @($fakeCargo, 'build')
    } finally { $holder.ReleaseMutex(); $holder.Dispose(); Remove-Item -Force -LiteralPath $env:MAILCRANE_HEAVY_LOCK_FILE -ErrorAction SilentlyContinue }
    Check ($r.Code -eq 0 -and ((Get-Calls $r) -join ' / ') -eq '--start-server / rustc -vV / --stop-server / --start-server / rustc -vV' -and $r.Cargo[0] -eq $withWrapper) 'a slot holder that doesn''t use sccache: the server is restarted, the job keeps the wrapper' (Format-Case $r)

    # 7c. Too little of the wait budget left for a restart: none, the job runs uncached.
    $r = Invoke-Case @{ RUSTC_WRAPPER = 'sccache'; MAILCRANE_FAKE_SCCACHE_FAIL = '1'; MAILCRANE_HEAVY_MAX_WAIT_SECONDS = '20'; MAILCRANE_HEAVY_SCCACHE_PROBE_SECONDS = '15' } @($fakeCargo, 'build')
    Check ($r.Code -eq 0 -and ((Get-Calls $r) -join ' / ') -eq '--start-server / rustc -vV' -and $r.Cargo[0] -eq $noWrapper -and $r.Out -match 'too little of the wait budget is left') 'little budget left: no restart, the job runs without the wrapper' (Format-Case $r)
    Check (($r.Probe -join ' ') -eq '[15]') "little budget left: the probe ran under heavy.ps1's real 15 s (got $($r.Probe -join ' '))" (Format-Case $r)

    # 7c2. Pre-push's budget (prepush-clippy: 120 s) with the default probe timeout (15 s, set here: the test's
    # long one would make a restart cost more than 120 s): the restart happens.
    $r = Invoke-Case @{ RUSTC_WRAPPER = 'sccache'; MAILCRANE_FAKE_SCCACHE_FAIL = '1'; MAILCRANE_HEAVY_MAX_WAIT_SECONDS = '120'; MAILCRANE_HEAVY_SCCACHE_PROBE_SECONDS = '15' } @($fakeCargo, 'check')
    Check ($r.Code -eq 0 -and ((Get-Calls $r) -join ' / ') -eq '--start-server / rustc -vV / --stop-server / --start-server / rustc -vV' -and $r.Cargo[0] -eq $withWrapper -and $r.Out -match 'answers after the restart') 'pre-push budget (120 s), default probe timeout: the server is restarted' (Format-Case $r)
    Check (($r.Probe -join ' ') -eq '[15] [15]') "pre-push budget: both probes ran under 15 s (got $($r.Probe -join ' '))" (Format-Case $r)

    # 7c3. Another run is restarting the server: this one waits, probes again, and doesn't restart it too.
    $null = Start-RestartHolder 120 $probeCount
    $r = Invoke-Case @{ RUSTC_WRAPPER = 'sccache'; MAILCRANE_FAKE_SCCACHE_FAIL = '1' } @($fakeCargo, 'build')
    Check ($r.Code -eq 0 -and ((Get-Calls $r) -join ' / ') -eq '--start-server / rustc -vV / rustc -vV' -and $r.Cargo[0] -eq $withWrapper -and $r.Out -notmatch 'is restarting its server once') 'another run restarting: wait, probe again, no second restart, the job keeps the wrapper' (Format-Case $r)
    Check ($r.Out -match 'another run is restarting its server, waiting for it') 'another run restarting: the log says it waits' (Format-Case $r)

    # 7c4. Another run's restart outlasts what a restart costs: no restart, the job runs uncached.
    $null = Start-RestartHolder 60
    $r = Invoke-Case @{ RUSTC_WRAPPER = 'sccache'; MAILCRANE_FAKE_SCCACHE_FAIL = '1'; MAILCRANE_HEAVY_SCCACHE_PROBE_SECONDS = '1' } @($fakeCargo, 'build')
    foreach ($h in $holders) { Stop-Process -Id $h.Id -Force -ErrorAction SilentlyContinue }
    Check ($r.Code -eq 0 -and ((Get-Calls $r) -join ' / ') -eq '--start-server / rustc -vV' -and $r.Cargo[0] -eq $noWrapper -and $r.Out -match [regex]::Escape("another run is restarting it, so its server isn't restarted")) 'another run''s restart takes too long: no restart, the job runs without the wrapper' (Format-Case $r)
    Check ($r.Seconds -lt 40) "another run's restart takes too long: the wait is bounded ($([int]$r.Seconds) s)" (Format-Case $r)

    # 7c5. A healthy server, but another run starts restarting it before this one takes its slot: the job
    # waits for the restart to end before it compiles.
    $null = Start-RestartHolder 120 $env:MAILCRANE_HEAVY_LOCK_FILE
    $r = Invoke-Case @{ RUSTC_WRAPPER = 'sccache' } @($fakeCargo, 'build')
    Check ($r.Code -eq 0 -and $r.Cargo[0] -eq $withWrapper -and ((Get-Calls $r) -join ' / ') -eq '--start-server / rustc -vV / rustc -vV' -and $r.Out -match 'another run is restarting the sccache server; waiting for it to finish') 'a restart in progress at the slot: the job waits for it, checks again, then runs with the wrapper' (Format-Case $r)

    # 7c6. The same, but that restart didn't help: the check after the wait fails, the job runs uncached.
    $null = Start-RestartHolder 120 $env:MAILCRANE_HEAVY_LOCK_FILE
    $r = Invoke-Case @{ RUSTC_WRAPPER = 'sccache'; MAILCRANE_FAKE_SCCACHE_FAIL_FROM = '2' } @($fakeCargo, 'build')
    Check ($r.Code -eq 0 -and $r.Cargo[0] -eq $noWrapper -and ((Get-Calls $r) -join ' / ') -eq '--start-server / rustc -vV / rustc -vV' -and $r.Out -match "sccache isn't answering \(sccache: error: failed to execute compile\); running this job without it") 'a failed restart at the slot: the check after the wait fails, the job runs without the wrapper' (Format-Case $r)

    # 7e. (#1858) A server that never answers, not even --stop-server: the fake server process (a copy of
    # cmd.exe named sccache.exe, no arguments, in the fake sccache's folder) is stopped directly, the stamp is
    # written, and the job runs uncached. Then a run inside the window skips every sccache call; a run with
    # an expired or a future stamp probes again; a half-written stamp counts as none.
    Copy-Item -Force (Join-Path $env:SystemRoot 'System32\cmd.exe') (Join-Path $dir 'sccache.exe')
    $psi = New-Object System.Diagnostics.ProcessStartInfo
    $psi.FileName = Join-Path $dir 'sccache.exe'
    $psi.UseShellExecute = $false
    $psi.RedirectStandardInput = $true
    $psi.RedirectStandardOutput = $true
    $psi.CreateNoWindow = $true
    $fakeServer = [System.Diagnostics.Process]::Start($psi)
    $hung = @{ RUSTC_WRAPPER = 'sccache'; MAILCRANE_FAKE_SCCACHE_HANG = '1'; MAILCRANE_FAKE_SCCACHE_HANG_STOP = '1'; MAILCRANE_HEAVY_SCCACHE_PROBE_SECONDS = '2' }
    $r = Invoke-Case $hung @($fakeCargo, 'build')
    Check ($fakeServer.WaitForExit(5000)) 'a hung server: --stop-server timed out, the server process is stopped directly' (Format-Case $r)
    Check ($r.Code -eq 0 -and $r.Cargo[0] -eq $noWrapper -and $r.Out -match 'stopped 1 server process' -and ((Get-Calls $r) -join ' / ') -eq '--start-server / rustc -vV / --stop-server / --start-server / rustc -vV') 'a hung server: one restart (start again, one probe), the job runs uncached' (Format-Case $r)
    Check (Test-Path -LiteralPath $stampFile) 'a hung server: the stamp is written' (Format-Case $r)
    $stamp = Get-Content -Raw -LiteralPath $stampFile | ConvertFrom-Json
    Check ($stamp.seat -eq 'sccache-seat' -and ([DateTime]::UtcNow - [DateTime]::Parse($stamp.utc).ToUniversalTime()).TotalMinutes -lt 5) 'a hung server: the stamp holds the UTC time and the seat' ($stamp | Out-String)

    $r = Invoke-Case $hung @($fakeCargo, 'build') -KeepStamp
    Check ($r.Code -eq 0 -and $r.Sccache.Count -eq 0 -and $r.Cargo[0] -eq $noWrapper -and $r.Out -match 'no probe, until \d\d:\d\d:\d\d UTC' -and $r.Seconds -lt 10) "inside the window: no sccache call at all, one line with the end of the window, runs uncached ($([int]$r.Seconds) s)" (Format-Case $r)
    Check (Test-Path -LiteralPath $stampFile) 'inside the window: the stamp stays' (Format-Case $r)

    Remove-Item -Force -LiteralPath $stampFile -ErrorAction SilentlyContinue
    Write-Stamp ([DateTime]::UtcNow.AddMinutes(-30))
    $r = Invoke-Case @{ RUSTC_WRAPPER = 'sccache' } @($fakeCargo, 'build') -KeepStamp
    Check ($r.Code -eq 0 -and ((Get-Calls $r) -join ' / ') -eq '--start-server / rustc -vV' -and $r.Cargo[0] -eq $withWrapper) 'an expired stamp: ignored, the run probes as before' (Format-Case $r)
    Check (-not (Test-Path -LiteralPath $stampFile)) 'a successful probe deletes the stamp' (Format-Case $r)

    Write-Stamp ([DateTime]::UtcNow.AddMinutes(30))
    $r = Invoke-Case @{ RUSTC_WRAPPER = 'sccache' } @($fakeCargo, 'build') -KeepStamp
    Check ($r.Code -eq 0 -and $r.Sccache.Count -eq 2 -and $r.Cargo[0] -eq $withWrapper) 'a stamp from the future: treated as expired' (Format-Case $r)

    '{"utc": "2026-' | Set-Content -LiteralPath $stampFile
    $r = Invoke-Case @{ RUSTC_WRAPPER = 'sccache' } @($fakeCargo, 'build') -KeepStamp
    Check ($r.Code -eq 0 -and $r.Sccache.Count -eq 2 -and $r.Cargo[0] -eq $withWrapper) 'a half-written stamp: treated as none' (Format-Case $r)

    # A fresh stamp with a window of 1 minute from the variable, aged 2 minutes: expired.
    Write-Stamp ([DateTime]::UtcNow.AddMinutes(-2))
    $r = Invoke-Case @{ RUSTC_WRAPPER = 'sccache'; MAILCRANE_HEAVY_SCCACHE_SKIP_MINUTES = '1' } @($fakeCargo, 'build') -KeepStamp
    Check ($r.Sccache.Count -eq 2) 'MAILCRANE_HEAVY_SCCACHE_SKIP_MINUTES=1: a 2-minute-old stamp is expired' (Format-Case $r)
    Write-Stamp ([DateTime]::UtcNow.AddMinutes(-2))
    $r = Invoke-Case @{ RUSTC_WRAPPER = 'sccache'; MAILCRANE_HEAVY_SCCACHE_SKIP_MINUTES = '0' } @($fakeCargo, 'build') -KeepStamp
    Check ($r.Sccache.Count -eq 0 -and $r.Cargo[0] -eq $noWrapper) 'MAILCRANE_HEAVY_SCCACHE_SKIP_MINUTES=0 is ignored: the default 10 minutes apply' (Format-Case $r)

    # 7d. A probe timeout that isn't a number above 0 falls back to heavy.ps1's 15 s (0 would fail every probe).
    $r = Invoke-Case @{ RUSTC_WRAPPER = 'sccache'; MAILCRANE_HEAVY_SCCACHE_PROBE_SECONDS = '0' } @($fakeCargo, 'build')
    Check ($r.Code -eq 0 -and ((Get-Calls $r) -join ' / ') -eq '--start-server / rustc -vV' -and $r.Cargo[0] -eq $withWrapper) 'MAILCRANE_HEAVY_SCCACHE_PROBE_SECONDS=0 is ignored' (Format-Case $r)
    Check (($r.Probe -join ' ') -eq '[0]') "MAILCRANE_HEAVY_SCCACHE_PROBE_SECONDS=0 reaches heavy.ps1 as given, not the test's long one (got $($r.Probe -join ' '))" (Format-Case $r)
    $r = Invoke-Case @{ RUSTC_WRAPPER = 'sccache'; MAILCRANE_HEAVY_SCCACHE_PROBE_SECONDS = 'abc' } @($fakeCargo, 'build')
    Check ($r.Code -eq 0 -and $r.Cargo[0] -eq $withWrapper) 'MAILCRANE_HEAVY_SCCACHE_PROBE_SECONDS=abc is ignored' (Format-Case $r)

    # 8. Tricky inputs. Only `1`, trimmed, switches it on.
    foreach ($v in '0', 'true') {
        $r = Invoke-Case @{ MAILCRANE_HEAVY_NO_SCCACHE = $v; RUSTC_WRAPPER = 'sccache' } @($fakeCargo, 'build')
        Check ($r.Cargo.Count -eq 1 -and $r.Cargo[0] -eq $withWrapper -and $r.Out -notmatch 'without sccache' -and $r.Sccache.Count -eq 2) "MAILCRANE_HEAVY_NO_SCCACHE=$v doesn't switch it on" (Format-Case $r)
    }
    $r = Invoke-Case @{ MAILCRANE_HEAVY_NO_SCCACHE = ' 1 '; RUSTC_WRAPPER = 'sccache' } @($fakeCargo, 'build')
    Check ($r.Cargo.Count -eq 1 -and $r.Cargo[0] -eq $noWrapper -and $r.Out -match 'without sccache' -and $r.Sccache.Count -eq 0) "MAILCRANE_HEAVY_NO_SCCACHE=' 1 ' switches it on" (Format-Case $r)
    # A full path names sccache by its file name, any case.
    $r = Invoke-Case @{ MAILCRANE_HEAVY_NO_SCCACHE = '1'; RUSTC_WRAPPER = 'C:\Users\x\.cargo\bin\SCCACHE.EXE' } @($fakeCargo, 'build')
    Check ($r.Cargo.Count -eq 1 -and $r.Cargo[0] -eq $noWrapper) 'the switch drops a wrapper given as a full path to SCCACHE.EXE' (Format-Case $r)
    # A wrapper that names an sccache that isn't there: no probe, no line, the setting left as it is.
    $r = Invoke-Case @{ RUSTC_WRAPPER = 'C:\nowhere\sccache.exe' } @($fakeCargo, 'build')
    Check ($r.Code -eq 0 -and $r.Sccache.Count -eq 0 -and $r.Out -notmatch 'sccache' -and $r.Cargo[0] -eq 'RUSTC_WRAPPER=[C:\nowhere\sccache.exe] CARGO_BUILD_RUSTC_WRAPPER=[]') 'sccache not installed: no probe, no line' (Format-Case $r)

    # 9. (#1850) Gradle: the same probe, restart and skip as cargo. Its cargoNdkBuild compiles through the
    # inherited wrapper. (`cargo xtask ci`, which runs Gradle through cargo, is cargo: the cases above.)
    $r = Invoke-Case @{ RUSTC_WRAPPER = 'sccache' } @($fakeGradle, 'help')
    Check ($r.Code -eq 0 -and ((Get-Calls $r) -join ' / ') -eq '--start-server / rustc -vV' -and $r.Cargo[1] -eq $withWrapper -and $r.Out -notmatch 'sccache') 'Gradle, healthy server: start, one probe, the wrapper kept, no line' (Format-Case $r)
    Check (Test-BeforeJob $r) 'Gradle, healthy server: every sccache call comes before the job object' (Format-Case $r)
    $r = Invoke-Case @{ CARGO_BUILD_RUSTC_WRAPPER = 'sccache'; MAILCRANE_FAKE_SCCACHE_FAIL = '1' } @($fakeGradle, 'help')
    Check ($r.Code -eq 0 -and ((Get-Calls $r) -join ' / ') -eq '--start-server / rustc -vV / --stop-server / --start-server / rustc -vV' -and $r.Cargo[1] -eq 'RUSTC_WRAPPER=[] CARGO_BUILD_RUSTC_WRAPPER=[sccache]') 'Gradle, fails once (CARGO_BUILD_RUSTC_WRAPPER): one restart, the job runs with the wrapper' (Format-Case $r)
    Check ($r.Out -match [regex]::Escape("heavy: sccache didn't answer (sccache: error: failed to execute compile); sccache-seat is restarting its server once.") -and $r.Out -match 'answers after the restart') 'Gradle, fails once: the same restart line as a cargo job' (Format-Case $r)

    # Fails twice: Gradle still runs (exit code its own), without the wrapper; the next Gradle and cargo
    # runs inside the window skip the probe.
    $r = Invoke-Case @{ RUSTC_WRAPPER = 'sccache'; MAILCRANE_FAKE_SCCACHE_FAIL = '5' } @($fakeGradle, 'help')
    Check ($r.Code -eq 0 -and ((Get-Calls $r) -join ' / ') -eq '--start-server / rustc -vV / --stop-server / --start-server / rustc -vV' -and $r.Cargo[1] -eq $noWrapper -and $r.Out -match "sccache isn't answering" -and (Test-Path -LiteralPath $stampFile)) 'Gradle, fails twice: the run starts without the wrapper, the stamp is written' (Format-Case $r)
    $r = Invoke-Case @{ RUSTC_WRAPPER = 'sccache' } @($fakeGradle, 'help') -KeepStamp
    Check ($r.Code -eq 0 -and $r.Sccache.Count -eq 0 -and $r.Cargo[1] -eq $noWrapper -and $r.Out -match 'no probe, until') 'after a failed restart, the next Gradle run: no probe, uncached' (Format-Case $r)
    $r = Invoke-Case @{ RUSTC_WRAPPER = 'sccache' } @($fakeCargo, 'build') -KeepStamp
    Check ($r.Code -eq 0 -and $r.Sccache.Count -eq 0 -and $r.Cargo[0] -eq $noWrapper -and $r.Out -match 'no probe, until') 'after a failed Gradle restart, the next cargo run: no probe, uncached' (Format-Case $r)

    # (Gradle takes both slots, so it never starts beside another job: the busy-slot rule is the cargo case above.)

    # No sccache, or another wrapper: no probe, no line, the setting kept.
    $r = Invoke-Case @{ RUSTC_WRAPPER = 'C:\nowhere\sccache.exe' } @($fakeGradle, 'help')
    Check ($r.Code -eq 0 -and $r.Sccache.Count -eq 0 -and $r.Out -notmatch 'sccache' -and $r.Cargo[1] -eq 'RUSTC_WRAPPER=[C:\nowhere\sccache.exe] CARGO_BUILD_RUSTC_WRAPPER=[]') 'Gradle, sccache not installed: no probe, no line' (Format-Case $r)
    $r = Invoke-Case @{ RUSTC_WRAPPER = 'ccache' } @($fakeGradle, 'help')
    Check ($r.Code -eq 0 -and $r.Sccache.Count -eq 0 -and $r.Out -notmatch 'sccache' -and $r.Cargo[1] -eq 'RUSTC_WRAPPER=[ccache] CARGO_BUILD_RUSTC_WRAPPER=[]') 'Gradle, another wrapper: no probe, no line, kept' (Format-Case $r)
    $r = Invoke-Case @{} @($fakeGradle, 'help')
    Check ($r.Code -eq 0 -and $r.Sccache.Count -eq 0 -and $r.Out -notmatch 'sccache' -and $r.Cargo[1] -eq $noWrapper) 'Gradle, no wrapper at all: unchanged' (Format-Case $r)

    # 10. (#1850) The server's log: set before the server starts when the seat hasn't, kept when it has.
    $defaultLog = Join-Path $cacheDir 'sccache-server.log'
    Remove-Item -Recurse -Force (Split-Path -Parent $cacheDir) -ErrorAction SilentlyContinue
    $r = Invoke-Case @{ RUSTC_WRAPPER = 'sccache' } @($fakeGradle, 'help')
    Check ($r.Code -eq 0 -and $r.Env.Count -ge 1 -and $r.Env[0] -eq "ERRLOG=[$defaultLog] LOG=[warn]" -and (Test-Path -LiteralPath (Split-Path -Parent $defaultLog))) 'Gradle: SCCACHE_ERROR_LOG (a folder with spaces, created) and SCCACHE_LOG=warn are set for --start-server' (Format-Case $r)
    $r = Invoke-Case @{ RUSTC_WRAPPER = 'sccache' } @($fakeCargo, 'build')
    Check ($r.Env.Count -ge 1 -and $r.Env[0] -eq "ERRLOG=[$defaultLog] LOG=[warn]") 'cargo: the same two variables' (Format-Case $r)
    $mine = Join-Path $dir 'my own\server.log'
    New-Item -ItemType Directory -Force (Split-Path -Parent $mine) | Out-Null
    $r = Invoke-Case @{ RUSTC_WRAPPER = 'sccache'; SCCACHE_ERROR_LOG = $mine; SCCACHE_LOG = 'debug' } @($fakeGradle, 'help')
    Check ($r.Env.Count -ge 1 -and $r.Env[0] -eq "ERRLOG=[$mine] LOG=[debug]") 'a log path and level the seat set are kept' (Format-Case $r)
    $r = Invoke-Case @{ RUSTC_WRAPPER = 'ccache' } @($fakeGradle, 'help')
    Check ($r.Env.Count -eq 0) 'no sccache wrapper: no server start, no log set up' (Format-Case $r)

    # A server that dies mid-run leaves its error text in the log.
    Remove-Item -Force -LiteralPath $defaultLog -ErrorAction SilentlyContinue
    $r = Invoke-Case @{ RUSTC_WRAPPER = 'sccache'; MAILCRANE_FAKE_SCCACHE_FAIL = '5' } @($fakeGradle, 'help')
    Check ((Test-Path -LiteralPath $defaultLog) -and ((Get-Content -Raw -LiteralPath $defaultLog) -match 'fake-sccache-server: connection reset \(os error 10054\)')) 'a probe that fails leaves the server''s error text in the log file' (Format-Case $r)

    # The cap (4 MB): a log over it is emptied at the next start; one under it is left. Repeated runs, each
    # after the server wrote 3 MB more, never leave more than the cap.
    $chunk = New-Object byte[] (3MB)
    $capOk = $true; $worst = 0
    foreach ($i in 1..4) {
        $fs = [IO.File]::Open($defaultLog, [IO.FileMode]::Append, [IO.FileAccess]::Write, [IO.FileShare]::ReadWrite)
        $fs.Write($chunk, 0, $chunk.Length); $fs.Dispose()
        $r = Invoke-Case @{ RUSTC_WRAPPER = 'sccache' } @($fakeGradle, 'help')
        $len = (Get-Item -LiteralPath $defaultLog).Length
        if ($len -gt 4MB) { $capOk = $false }
        $worst = [Math]::Max($worst, $len)
    }
    Check ($capOk -and $r.Code -eq 0) "the log stays within its cap across runs (largest after a start: $worst bytes)" (Format-Case $r)
    # A log that is locked (a second server starting while the first holds it): the run goes on.
    $fs = [IO.File]::Open($defaultLog, [IO.FileMode]::Append, [IO.FileAccess]::Write, [IO.FileShare]::None)
    try {
        $fs.Write($chunk, 0, $chunk.Length); $fs.Write($chunk, 0, $chunk.Length); $fs.Flush()
        $r = Invoke-Case @{ RUSTC_WRAPPER = 'sccache' } @($fakeGradle, 'help')
    } finally { $fs.Dispose() }
    Check ($r.Code -eq 0 -and $r.Cargo[1] -eq $withWrapper -and ((Get-Calls $r) -join ' / ') -eq '--start-server / rustc -vV') 'a locked log: the run still starts, with the wrapper' (Format-Case $r)

    # 8. (#1686) A command that is neither cargo nor Gradle, with a wrapper that is a path whose file name is
    # sccache.exe: the server is started (by that path) before the job record exists. A real sccache.exe
    # stand-in (compiled here) logs its call and whether a job record exists yet.
    $toolDir = Join-Path $dir 'tools'
    New-Item -ItemType Directory -Force $toolDir | Out-Null
    $fakeExe = Join-Path $toolDir 'sccache.exe'
    $cp = New-Object System.CodeDom.Compiler.CompilerParameters
    $cp.GenerateExecutable = $true
    $cp.OutputAssembly = $fakeExe
    $src = 'using System;using System.IO;public static class P{public static void Main(string[] a){string lf=Environment.GetEnvironmentVariable("MAILCRANE_HEAVY_LOCK_FILE");string d=Path.GetDirectoryName(lf);bool job=Directory.GetFiles(d,Path.GetFileName(lf)+".job-*.json").Length>0;File.AppendAllText(Environment.GetEnvironmentVariable("MAILCRANE_FAKE_SCCACHE_LOG"),string.Join(" ",a)+" | job="+(job?"yes":"no")+"\r\n");}}'
    $res = (New-Object Microsoft.CSharp.CSharpCodeProvider).CompileAssemblyFromSource($cp, $src)
    Check (-not $res.Errors.HasErrors) 'the sccache.exe stand-in compiles' ($res.Errors | Out-String)
    $r = Invoke-Case @{ RUSTC_WRAPPER = $fakeExe } @('cmd.exe', '/c', 'exit 0')
    Check ($r.Code -eq 0 -and ((Get-Calls $r) -join ' / ') -eq '--start-server' -and (Test-BeforeJob $r)) 'a non-cargo command, wrapper = a path named sccache.exe: --start-server, before the job record' (Format-Case $r)
    $r = Invoke-Case @{ RUSTC_WRAPPER = (Join-Path $toolDir 'other.exe') } @('cmd.exe', '/c', 'exit 0')
    Check ($r.Code -eq 0 -and $r.Sccache.Count -eq 0) 'a non-cargo command, wrapper not named sccache: no server start' (Format-Case $r)

    # 9. (#1799) cargo clippy: the form clippy calls is probed too, once the slot is held. The sysroot is the
    # real rustc's; without one (no rustup here) the cases are skipped.
    $realRustc = Get-Command rustc -ErrorAction SilentlyContinue | Select-Object -First 1
    $driverFound = $false
    if ($realRustc) {
        # rustup writes 'syncing channel updates' to stderr on a first call; under 'Stop' that is a terminating error in PS 5.1.
        $eapBefore = $ErrorActionPreference; $ErrorActionPreference = 'Continue'
        try { $root = (@(& $realRustc.Source --print sysroot 2>$null) | Where-Object { $_ -is [string] } | Select-Object -First 1) } finally { $ErrorActionPreference = $eapBefore }
        $driverFound = [bool]($root -and (Test-Path -LiteralPath (Join-Path "$root".Trim() 'bin\clippy-driver.exe')))
    }
    if (-not $driverFound) {
        Write-Host 'skip the clippy probe cases: no rustc sysroot with clippy-driver.exe on this machine'
    } else {
        $isDriverCall = { param($l) $l -match 'clippy-driver\.exe"? .*rustc\.exe"? -vV' }
        # 9a. Both forms answer: the wrapper stays, one clippy probe, the line is not printed.
        $r = Invoke-Case @{ RUSTC_WRAPPER = 'sccache' } @($fakeCargo, 'clippy', '--workspace')
        Check ($r.Code -eq 0 -and $r.Cargo.Count -eq 1 -and $r.Cargo[0] -eq $withWrapper -and $r.Out -notmatch "didn't answer for clippy") 'clippy, both forms answer: the wrapper is kept and nothing is said' (Format-Case $r)
        Check (@($r.Sccache | Where-Object { & $isDriverCall $_ }).Count -eq 1) 'clippy: the clippy-driver form is probed once' (Format-Case $r)
        # 9b. The clippy form is turned away: the job runs without the wrapper, one line says so, no restart.
        $r = Invoke-Case @{ RUSTC_WRAPPER = 'sccache'; MAILCRANE_FAKE_SCCACHE_FAIL_CLIPPY = '1' } @($fakeCargo, 'clippy', '--workspace')
        Check ($r.Code -eq 0 -and $r.Cargo.Count -eq 1 -and $r.Cargo[0] -eq $noWrapper) 'clippy, the clippy form fails: cargo runs without the wrapper' (Format-Case $r)
        Check ($r.Out -match [regex]::Escape("heavy: sccache didn't answer for clippy (") -and $r.Out -match 'running this job without it') 'clippy, the clippy form fails: the log says so' (Format-Case $r)
        Check (-not (Get-Calls $r | Where-Object { $_ -match '--stop-server' }) -and @(Get-Calls $r | Where-Object { $_ -eq '--start-server' }).Count -eq 1) 'clippy, the clippy form fails: the shared server is not restarted' (Format-Case $r)
        $rec = @(Get-ChildItem -LiteralPath $dir -Filter 'heavy.lock.job-*.json' | ForEach-Object { Get-Content -Raw $_.FullName })
        Check (-not ($rec | Where-Object { $_ -match '"sccache":\s*true' })) 'clippy, the clippy form fails: no job record says sccache' ($rec -join "`n")
        # 9c. Other cargo commands never run the clippy probe, even when it would fail.
        foreach ($sub in 'build', 'test', 'check') {
            $r = Invoke-Case @{ RUSTC_WRAPPER = 'sccache'; MAILCRANE_FAKE_SCCACHE_FAIL_CLIPPY = '1' } @($fakeCargo, $sub)
            Check ($r.Code -eq 0 -and $r.Cargo[0] -eq $withWrapper -and -not ($r.Sccache | Where-Object { & $isDriverCall $_ })) "cargo $sub : no clippy probe, the wrapper is kept" (Format-Case $r)
        }
        # 9d. A hanging answer is abandoned within the probe's seconds.
        $r = Invoke-Case @{ RUSTC_WRAPPER = 'sccache'; MAILCRANE_FAKE_SCCACHE_HANG_CLIPPY = '1'; MAILCRANE_HEAVY_SCCACHE_PROBE_SECONDS = '2' } @($fakeCargo, 'clippy')
        Check ($r.Code -eq 0 -and $r.Cargo[0] -eq $noWrapper -and $r.Out -match "didn't answer for clippy" -and $r.Seconds -lt 40) 'clippy, a hanging clippy form is abandoned and the job runs without the wrapper' (Format-Case $r)
        # 9d2. A global option with a value before the subcommand: still clippy.
        $r = Invoke-Case @{ RUSTC_WRAPPER = 'sccache'; MAILCRANE_FAKE_SCCACHE_FAIL_CLIPPY = '1' } @($fakeCargo, '--manifest-path', 'x\Cargo.toml', 'clippy')
        Check ($r.Code -eq 0 -and $r.Cargo[0] -eq $noWrapper) 'clippy after a global option with a value: probed, runs without the wrapper' (Format-Case $r)
        # 9d3. (review of #2885) xtask commands that run clippy themselves: `xtask ci` and `xtask lint` are probed, `xtask test` is not.
        foreach ($x in @(@('xtask', 'ci'), @('xtask', 'lint'), @('xtask', 'ci', '--strict'))) {
            $r = Invoke-Case @{ RUSTC_WRAPPER = 'sccache'; MAILCRANE_FAKE_SCCACHE_FAIL_CLIPPY = '1' } (@($fakeCargo) + $x)
            Check ($r.Code -eq 0 -and $r.Cargo[0] -eq $noWrapper -and $r.Out -match "didn't answer for clippy") "cargo $($x -join ' '): the clippy form is probed, the job runs without the wrapper" (Format-Case $r)
        }
        $r = Invoke-Case @{ RUSTC_WRAPPER = 'sccache'; MAILCRANE_FAKE_SCCACHE_FAIL_CLIPPY = '1' } @($fakeCargo, 'xtask', 'test')
        Check ($r.Code -eq 0 -and $r.Cargo[0] -eq $withWrapper -and -not ($r.Sccache | Where-Object { & $isDriverCall $_ })) 'cargo xtask test: no clippy probe' (Format-Case $r)
        # 9d4. The word clippy as an argument of another subcommand is not a clippy run.
        foreach ($x in @(@('test', 'clippy'), @('test', '-p', 'clippy'), @('build', '--features', 'clippy'), @('test', '--', 'clippy'))) {
            $r = Invoke-Case @{ RUSTC_WRAPPER = 'sccache'; MAILCRANE_FAKE_SCCACHE_FAIL_CLIPPY = '1' } (@($fakeCargo) + $x)
            Check ($r.Code -eq 0 -and $r.Cargo[0] -eq $withWrapper -and -not ($r.Sccache | Where-Object { & $isDriverCall $_ })) "cargo $($x -join ' '): no clippy probe, the wrapper is kept" (Format-Case $r)
        }
        # 9d5. A +toolchain before the subcommand is still clippy, and the sysroot comes from that toolchain: a toolchain that is not
        # installed gives no sysroot, so the probe says it found no clippy-driver (the default toolchain's would have been found).
        $r = Invoke-Case @{ RUSTC_WRAPPER = 'sccache' } @($fakeCargo, '+mailcrane-no-such-toolchain', 'clippy')
        Check ($r.Code -eq 0 -and $r.Cargo[0] -eq $noWrapper -and $r.Out -match "couldn't find clippy-driver") 'cargo +toolchain clippy: the sysroot is asked of that toolchain, not the default one' (Format-Case $r)
        # 9e. Without the wrapper (sccache not used), nothing is probed.
        $r = Invoke-Case @{ MAILCRANE_HEAVY_NO_SCCACHE = '1'; RUSTC_WRAPPER = 'sccache' } @($fakeCargo, 'clippy')
        Check ($r.Code -eq 0 -and $r.Sccache.Count -eq 0) 'clippy with the switch: sccache is never called' (Format-Case $r)
    }
} finally {
    $env:PATH = $savedPath
    $env:PATHEXT = $savedPathExt
    if ($fakeServer -and -not $fakeServer.HasExited) { $fakeServer.Kill() }
    foreach ($n in 'MAILCRANE_FAKE_SCCACHE_FAIL', 'MAILCRANE_FAKE_SCCACHE_FAIL_FROM', 'MAILCRANE_FAKE_SCCACHE_HANG', 'MAILCRANE_FAKE_SCCACHE_HANG_STOP', 'MAILCRANE_FAKE_SCCACHE_FAIL_CLIPPY', 'MAILCRANE_FAKE_SCCACHE_HANG_CLIPPY', 'MAILCRANE_FAKE_CARGO_EXIT', 'MAILCRANE_HEAVY_SCCACHE_PROBE_SECONDS', 'MAILCRANE_HEAVY_MAX_WAIT_SECONDS', 'MAILCRANE_HEAVY_SCCACHE_SKIP_MINUTES',
        'MAILCRANE_FAKE_SCCACHE_LOG', 'MAILCRANE_FAKE_SCCACHE_COUNT', 'MAILCRANE_FAKE_CARGO_LOG', 'MAILCRANE_FAKE_SCCACHE_ENVLOG', 'MAILCRANE_FAKE_SCCACHE_PROBELOG') {
        Remove-Item "Env:\$n" -ErrorAction SilentlyContinue
    }
    foreach ($n in $saved.Keys) {
        if ($null -eq $saved[$n]) { Remove-Item "Env:\$n" -ErrorAction SilentlyContinue } else { Set-Item "Env:\$n" $saved[$n] }
    }
    # Every heavy.ps1 run above ran in the foreground and has ended: only a mutex holder may be left.
    foreach ($h in $holders) { Stop-Process -Id $h.Id -Force -ErrorAction SilentlyContinue }
    Remove-Item -Recurse -Force $dir -ErrorAction SilentlyContinue
}

if ($failed) { exit 1 }
Write-Host 'all heavy.ps1 sccache tests passed'
exit 0
