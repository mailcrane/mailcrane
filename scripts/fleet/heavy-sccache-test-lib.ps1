# Shared by heavy-sccache.test.ps1 and heavy-sccache-tools.test.ps1 (#3090: one file took 224 s of the runner's
# 240 s limit). Each runs in its own process with its own fakes, mutex and folder. Dot-source it: it sets up the
# fakes and helpers and runs no case. Not a test itself: the fleet runner runs only *.test.ps1. The header of
# heavy-sccache.test.ps1 says what the fakes do.
$ErrorActionPreference = 'Stop'
$here = $PSScriptRoot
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
# Another installed wrapper (#3189): heavy.ps1 drops a wrapper whose program it can't find, so `ccache` must be
# there to keep meaning "another wrapper, kept". It is never run: cargo and Gradle here are fakes.
@('@echo off', 'exit /b 0') | Set-Content -Encoding ascii (Join-Path $dir 'ccache.bat')
# A decoy `find` first on PATH, as Git's GNU find is under Git Bash: the fake sccache must not run it (#2586).
@('@echo off', 'exit /b 9') | Set-Content -Encoding ascii (Join-Path $dir 'find.bat')

function Read-Log([string] $Path) { if (Test-Path $Path) { @(Get-Content $Path | ForEach-Object { $_.TrimEnd() }) } else { @() } }
# One heavy.ps1 run from a clean slate: no logs, no job records, the given environment.
# -PathDir: the folder put first on PATH instead of the fakes' (#3189: a case with no sccache on PATH).
function Invoke-Case([hashtable] $EnvVars, [string[]] $Command, [switch] $KeepStamp, [string] $PathDir = $dir) {
    Remove-Item -Force $sccacheLog, $probeCount, $cargoLog, $envLog, $probeLog -ErrorAction SilentlyContinue
    if (-not $KeepStamp) { Remove-Item -Force "$($env:MAILCRANE_HEAVY_LOCK_FILE).sccache-skip" -ErrorAction SilentlyContinue }
    Get-ChildItem -LiteralPath $dir -Filter 'heavy.lock.job-*' | Remove-Item -Force -ErrorAction SilentlyContinue
    foreach ($n in 'RUSTC_WRAPPER', 'CARGO_BUILD_RUSTC_WRAPPER', 'MAILCRANE_HEAVY_NO_SCCACHE', 'SCCACHE_ERROR_LOG', 'SCCACHE_LOG', 'MAILCRANE_FAKE_SCCACHE_FAIL', 'MAILCRANE_FAKE_SCCACHE_FAIL_FROM',
        'MAILCRANE_FAKE_SCCACHE_HANG', 'MAILCRANE_FAKE_SCCACHE_HANG_STOP', 'MAILCRANE_FAKE_SCCACHE_FAIL_CLIPPY', 'MAILCRANE_FAKE_SCCACHE_HANG_CLIPPY', 'MAILCRANE_FAKE_CARGO_EXIT', 'MAILCRANE_HEAVY_SCCACHE_PROBE_SECONDS', 'MAILCRANE_HEAVY_MAX_WAIT_SECONDS', 'MAILCRANE_HEAVY_SCCACHE_SKIP_MINUTES') {
        Remove-Item "Env:\$n" -ErrorAction SilentlyContinue
    }
    if (-not $EnvVars.ContainsKey('MAILCRANE_HEAVY_SCCACHE_PROBE_SECONDS')) { $env:MAILCRANE_HEAVY_SCCACHE_PROBE_SECONDS = $longProbe }
    foreach ($k in $EnvVars.Keys) { Set-Item "Env:\$k" $EnvVars[$k] }
    $env:PATH = "$PathDir;$savedPath"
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

# The end of either file's cases: every variable back as it was, the fake server and mutex holders stopped,
# the folder deleted.
function Complete-SccacheTest {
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
