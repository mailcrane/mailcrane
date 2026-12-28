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
. (Join-Path $PSScriptRoot 'heavy-sccache-test-lib.ps1')

try {
    # 1. The switch with sccache inherited: no wrapper, sccache never called, one line says so.
    $r = Invoke-Case @{ MAILCRANE_HEAVY_NO_SCCACHE = '1'; RUSTC_WRAPPER = 'sccache'; CARGO_BUILD_RUSTC_WRAPPER = 'sccache.exe' } @($fakeCargo, 'clippy')
    Check ($r.Code -eq 0 -and $r.Cargo.Count -eq 1 -and $r.Cargo[0] -eq $noWrapper) 'the switch: cargo sees neither RUSTC_WRAPPER nor CARGO_BUILD_RUSTC_WRAPPER' (Format-Case $r)
    Check ($r.Sccache.Count -eq 0) 'the switch: sccache is never called' (Format-Case $r)
    Check ($r.Out -match [regex]::Escape('heavy: running without sccache (MAILCRANE_HEAVY_NO_SCCACHE=1).')) 'the switch: the log says it runs without sccache' (Format-Case $r)

    # 2. The switch with another wrapper: that wrapper is kept (an installed one: #3189 drops a missing one).
    $otherExe = Join-Path $dir 'x\other.exe'
    New-Item -ItemType Directory -Force (Split-Path -Parent $otherExe) | Out-Null
    Set-Content -Encoding ascii -LiteralPath $otherExe 'x'
    $r = Invoke-Case @{ MAILCRANE_HEAVY_NO_SCCACHE = '1'; RUSTC_WRAPPER = $otherExe } @($fakeCargo, 'build')
    Check ($r.Code -eq 0 -and $r.Cargo.Count -eq 1 -and $r.Cargo[0] -eq "RUSTC_WRAPPER=[$otherExe] CARGO_BUILD_RUSTC_WRAPPER=[]" -and $r.Sccache.Count -eq 0 -and $r.Out -notmatch 'is not installed') 'the switch keeps a wrapper that is not sccache' (Format-Case $r)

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
} finally {
    Complete-SccacheTest
}

if ($failed) { exit 1 }
Write-Host 'all heavy.ps1 sccache tests passed'
exit 0
