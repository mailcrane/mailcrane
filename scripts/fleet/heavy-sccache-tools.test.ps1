<#
.SYNOPSIS
Tests heavy.ps1's sccache handling, second half (#3090): which inputs switch it off, Gradle, the server's log,
a command that is neither cargo nor Gradle, and cargo clippy's own probe.

.DESCRIPTION
The fakes and helpers are heavy-sccache-test-lib.ps1's; heavy-sccache.test.ps1's header says what they do.
Exits 1 if any check fails.
#>
. (Join-Path $PSScriptRoot 'heavy-sccache-test-lib.ps1')

try {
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
    Complete-SccacheTest
}

if ($failed) { exit 1 }
Write-Host 'all heavy.ps1 sccache tests (tools) passed'
exit 0
