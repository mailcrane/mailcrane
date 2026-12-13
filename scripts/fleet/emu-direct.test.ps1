<#
.SYNOPSIS
Tests emu.ps1 dev-mail run directly, outside the heavy slot, when its binaries are current (#2020).

.EXAMPLE
scripts/fleet/emu-direct.test.ps1
Prints one line per check and exits 0, or 1 when any check failed.
#>
. (Join-Path $PSScriptRoot 'emu-test-lib.ps1')
Set-TestEnv
# ---- dev-mail run directly when its binaries are current (#2020)
# A fake workspace: sources under core/, and target/debug/{xtask,dev-mail}.exe (their content is never run:
# EMU_XTASK_RUN is the fake launcher, which listens on the port like the server).
$coreFake = Join-Path $dir 'core'
$tgtFake = Join-Path $dir 'target-fake'
New-Item -ItemType Directory -Force (Join-Path $coreFake 'crates\a\src'), (Join-Path $tgtFake 'debug') | Out-Null
$srcFile = Join-Path $coreFake 'crates\a\src\lib.rs'
$lockFile = Join-Path $coreFake 'Cargo.lock'
Set-Content -LiteralPath $srcFile -Value 'fn a() {}'
Set-Content -LiteralPath $lockFile -Value 'lock'
$xtaskBin = Join-Path $tgtFake 'debug\xtask.exe'
$devBin = Join-Path $tgtFake 'debug\dev-mail.exe'
# xtask bakes its manifest folder (core\xtask) into the binary; the direct run checks for it.
function Set-XtaskContent([string] $Root) { Set-Content -LiteralPath $xtaskBin -Value "x $(Join-Path $Root 'xtask') x" }
Set-XtaskContent $coreFake
Set-Content -LiteralPath $devBin -Value 'd'
# The fake launcher (named xtask so the record finds it): logs, listens, runs until the keeper is gone.
Set-Content -LiteralPath (Join-Path $dir 'xtask.ps1') -Encoding utf8 -Value @'
[IO.File]::AppendAllText($env:FAKE_HEAVY_LOG, ("xtask " + ($args -join ' ') + "`
`
"))
if ($env:FAKE_XTASK_FAIL -eq '1') { 'error: cannot run'; exit 101 }
if ($env:FAKE_XTASK_COMPILE -eq '1') { Start-Process -FilePath $env:FAKE_RUSTC -ArgumentList '/c', 'ping -n 60 127.0.0.1 > nul' -WindowStyle Hidden; Start-Sleep -Seconds 60; exit 0 }
$keeper = (Get-CimInstance Win32_Process -Filter "ProcessId = $((Get-CimInstance Win32_Process -Filter "ProcessId = $PID").ParentProcessId)").ParentProcessId
$l = New-Object Net.Sockets.TcpListener([Net.IPAddress]::Loopback, [int]$env:EMU_PORT)
$l.Start()
while (Get-Process -Id $keeper -ErrorAction SilentlyContinue) { Start-Sleep -Milliseconds 200 }
$l.Stop()
'@
Set-Content -LiteralPath (Join-Path $dir 'xtask.cmd') -Encoding ascii -Value @"
@echo off
powershell -NoProfile -NonInteractive -ExecutionPolicy Bypass -File "%~dp0xtask.ps1" %*
exit /b %ERRORLEVEL%
"@
function Set-Direct {
    Set-TestEnv
    $env:EMU_CORE_DIR = $coreFake
    $env:EMU_TARGET_DIR = $tgtFake
    $env:EMU_XTASK_RUN = Join-Path $dir 'xtask.cmd'
    Remove-Item Env:\FAKE_XTASK_FAIL, Env:\FAKE_XTASK_COMPILE -ErrorAction SilentlyContinue
}
function Set-Fresh {
    $old = (Get-Date).AddMinutes(-10)
    foreach ($f in $srcFile, $lockFile) { (Get-Item $f).LastWriteTimeUtc = $old.ToUniversalTime() }
    foreach ($f in $xtaskBin, $devBin) { (Get-Item $f).LastWriteTimeUtc = [DateTime]::UtcNow.AddMinutes(-5) }
}
function Get-HeavyCalls { return @((Get-Content -LiteralPath $heavyLog) | Where-Object { $_ -like 'heavy *' }) }

# Fresh: the binary runs, heavy is never called.
Set-Direct; Set-Fresh
[IO.File]::WriteAllText($heavyLog, '')
$r = Run @('dev-mail', 'start', '-NewMailEvery', '7')
CheckRun $r ($r.Code -eq 0 -and $r.Out -match 'dev-mail is up') 'current binaries: dev-mail start comes up'
$calls = @(Get-Content -LiteralPath $heavyLog | Where-Object { $_ })
Check ((Get-HeavyCalls).Count -eq 0 -and $calls.Count -eq 1 -and $calls[0] -like 'xtask dev-mail --no-build --new-mail-every 7*') "current binaries: xtask runs directly with no heavy.ps1 call (got $($calls -join ' | '))"
$st = Read-StateFile
Check ($st.mode -eq 'direct' -and $st.runPid) "the record names the direct run (got $($st | ConvertTo-Json -Compress))"
$r = Run @('dev-mail', 'status')
CheckRun $r ($r.Code -eq 0 -and $r.Out -match 'direct run' -and $r.Out -match 'listening') 'status works for a direct run (exit 0)'
$runPid = [int]$st.runPid
$r = Run @('dev-mail', 'stop')
Set-Direct; Set-Fresh
[IO.File]::WriteAllText($heavyLog, '')
$r = Run @('dev-mail', 'start')
$calls = @(Get-Content -LiteralPath $heavyLog | Where-Object { $_ })
Check ($calls.Count -eq 1 -and $calls[0] -like 'xtask dev-mail --no-build*' -and $calls[0] -notmatch 'dev-mail.*dev-mail.*dev-mail') "no extra arguments: the direct run is exactly 'dev-mail --no-build' (got $($calls -join ' | '))"
$r = Run @('dev-mail', 'stop')
CheckRun $r ($r.Code -eq 0 -and $r.Out -match 'dev-mail stopped') 'stop works for a direct run'
Check (-not (Test-TestPort) -and -not (Get-Process -Id $runPid -ErrorAction SilentlyContinue)) 'and the direct run is gone, the port closed'

# Stale or missing: heavy, with the priority flag.
foreach ($case in @(
        @{ Name = 'a source newer than the binary'; Setup = { Set-Fresh; (Get-Item $srcFile).LastWriteTimeUtc = [DateTime]::UtcNow } },
        @{ Name = 'Cargo.lock newer than the binary'; Setup = { Set-Fresh; (Get-Item $lockFile).LastWriteTimeUtc = [DateTime]::UtcNow } },
        @{ Name = 'dev-mail.exe older than a source'; Setup = { Set-Fresh; (Get-Item $devBin).LastWriteTimeUtc = [DateTime]::UtcNow.AddMinutes(-20) } },
        @{ Name = 'xtask.exe missing'; Setup = { Set-Fresh; Rename-Item $xtaskBin 'xtask.gone' } },
        @{ Name = 'xtask.exe built from another checkout'; Setup = { Set-XtaskContent (Join-Path $dir 'other-checkout'); Set-Fresh } })) {
    Set-Direct
    & $case.Setup
    [IO.File]::WriteAllText($heavyLog, '')
    $r = Run @('dev-mail', 'start')
    $hc = @(Get-HeavyCalls)
    CheckRun $r ($r.Code -eq 0 -and $hc.Count -eq 1 -and $hc[0] -like 'heavy -Priority cargo xtask dev-mail*' -and @(Get-Content -LiteralPath $heavyLog | Where-Object { $_ -like 'xtask *' }).Count -eq 0) "$($case.Name): the build goes through heavy.ps1 -Priority, no direct run"
    $r = Run @('dev-mail', 'stop')
    CheckRun $r ($r.Code -eq 0) "$($case.Name): stop works for the heavy run"
    if (Test-Path (Join-Path $tgtFake 'debug\xtask.gone')) { Rename-Item (Join-Path $tgtFake 'debug\xtask.gone') 'xtask.exe' }
    Set-XtaskContent $coreFake
}

# A direct run that starts compiling (cargo saw a change the time check can't): stopped at once, built in the slot.
Set-Direct; Set-Fresh
# cargo run --quiet prints nothing: the fake starts a child named rustc.exe (a copy of cmd.exe) and stays silent.
$fakeRustc = Join-Path $dir 'rustc.exe'
Copy-Item -LiteralPath "$env:SystemRoot\System32\cmd.exe" -Destination $fakeRustc -Force
$env:FAKE_RUSTC = $fakeRustc
$env:FAKE_XTASK_COMPILE = '1'
[IO.File]::WriteAllText($heavyLog, '')
$sw = [Diagnostics.Stopwatch]::StartNew()
$r = Run @('dev-mail', 'start')
CheckRun $r ($r.Code -eq 0 -and (Get-HeavyCalls).Count -eq 1 -and $sw.Elapsed.TotalSeconds -lt 50) 'a direct run whose job gets a compiler process is stopped and built through heavy.ps1'
Check ((Get-Content -LiteralPath (Join-Path $state 'emu-dev-mail.log') -Raw -ErrorAction SilentlyContinue) -match 'cargo started a compiler or build script') 'and the keeper log says why'
$r = Run @('dev-mail', 'stop')
Remove-Item Env:\FAKE_XTASK_COMPILE, Env:\FAKE_RUSTC -ErrorAction SilentlyContinue

# A keeper killed from outside takes its direct run with it (job object), so the server never outlives it.
Set-Direct; Set-Fresh
[IO.File]::WriteAllText($heavyLog, '')
$r = Run @('dev-mail', 'start')
$st = Read-StateFile
Check ($r.Code -eq 0 -and $st.mode -eq 'direct' -and (Test-TestPort)) 'direct run is up before the keeper is killed'
$kp = [int]$st.pid
Stop-Process -Id $kp -Force -ErrorAction SilentlyContinue
$until = (Get-Date).AddSeconds(15)
while ((Test-TestPort) -and (Get-Date) -lt $until) { Start-Sleep -Milliseconds 300 }
Check (-not (Test-TestPort) -and -not (Get-Process -Id ([int]$st.runPid) -ErrorAction SilentlyContinue)) 'a killed keeper takes the direct run and its server with it'
$r = Run @('dev-mail', 'stop')

# A binary being rewritten at that moment (open for writing): not run, built through heavy.
Set-Direct; Set-Fresh
[IO.File]::WriteAllText($heavyLog, '')
$writer = [IO.File]::Open($xtaskBin, 'Open', 'Write', 'Read')
try {
    $r = Run @('dev-mail', 'start')
    CheckRun $r ($r.Code -eq 0 -and (Get-HeavyCalls).Count -eq 1 -and @(Get-Content -LiteralPath $heavyLog | Where-Object { $_ -like 'xtask *' }).Count -eq 0) 'a binary open for writing is never run: the build goes through heavy.ps1'
} finally { $writer.Dispose() }
$r = Run @('dev-mail', 'stop')

# A direct run that fails at once (a half-written exe): falls back to heavy.
Set-Direct; Set-Fresh
$env:FAKE_XTASK_FAIL = '1'
[IO.File]::WriteAllText($heavyLog, '')
$r = Run @('dev-mail', 'start')
CheckRun $r ($r.Code -eq 0 -and (Get-HeavyCalls).Count -eq 1) 'a direct run that fails at once falls back to heavy.ps1'
Complete-EmuTest
