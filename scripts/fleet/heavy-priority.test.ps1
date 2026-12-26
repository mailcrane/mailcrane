<#
.SYNOPSIS
Tests heavy.ps1's priority request (#2020): emu.ps1's dev-mail build goes ahead of queued requests that
aren't priority and after the run holding the slots, two priority requests go in order, and nobody else
can set the flag.

.DESCRIPTION
A fake cargo and a fake emu.ps1, never a real build. Exits 1 if any check fails.
#>
$ErrorActionPreference = 'Stop'
$here = Split-Path -Parent $MyInvocation.MyCommand.Path
$heavy = Join-Path $here 'heavy.ps1'
. (Join-Path $here 'heavy-test-free.ps1')
$failed = $false
$env:MAILCRANE_HEAVY_MUTEX = "Global\mailcrane-heavy-priority-test-$PID"
$savedNoSccache = $env:MAILCRANE_HEAVY_NO_SCCACHE
$env:MAILCRANE_HEAVY_NO_SCCACHE = '1'
$lockDir = Join-Path ([IO.Path]::GetTempPath()) "heavy-priority-test-$PID"
New-Item -ItemType Directory -Force $lockDir | Out-Null
$env:MAILCRANE_HEAVY_LOCK_FILE = Join-Path $lockDir 'heavy.lock'
$env:MAILCRANE_HEAVY_WATCH_SECONDS = '1'
$env:MAILCRANE_HEAVY_REFUSALS_FILE = Join-Path $lockDir 'refusals.csv'
# 3 GB: above the 2 GB floor, under the 6 GB a second cargo job needs, so two cargo jobs never overlap.
$memFile = Join-Path $lockDir 'free-mb.txt'
Set-FreeMB $memFile 3000
$env:MAILCRANE_HEAVY_FREE_MB_FILE = $memFile
$env:MAILCRANE_HEAVY_FREE_DISK_GB = '500'
$env:MAILCRANE_HEAVY_POLL_SECONDS = '1'
function Check([bool]$ok, [string]$what, [string]$detail) {
    if ($ok) { Write-Host "ok   $what" } else { Write-Host "FAIL $what"; if ($detail) { Write-Host $detail }; $script:failed = $true }
}
$runCount = 0
function Start-Proc([string[]] $PsArgs) {
    $script:runCount++
    $out = Join-Path $lockDir "run-$($script:runCount).out"
    $err = Join-Path $lockDir "run-$($script:runCount).err"
    $p = Start-Process powershell.exe -PassThru -WindowStyle Hidden -RedirectStandardOutput $out -RedirectStandardError $err `
        -ArgumentList (@('-NoProfile', '-ExecutionPolicy', 'Bypass', '-File') + $PsArgs)
    $null = $p.Handle
    $p | Add-Member -NotePropertyMembers @{ OutFile = $out; ErrFile = $err }
    return $p
}
function Format-Run($Run) {
    $code = if ($Run.HasExited) { $Run.ExitCode } else { 'still running' }
    $lines = @("     exit $code") + @(foreach ($f in $Run.OutFile, $Run.ErrFile) { if (Test-Path $f) { Get-Content $f | ForEach-Object { "       $_" } } })
    return ($lines -join "`n")
}
# Every wait below is cut to what is left of $budgetSeconds (#3090), so a step that never ends fails with its
# own name, and the time it was at, before the runner stops the file at its 240 s limit and says only that.
$budgetSeconds = 200
$started = Get-Date
function Get-Elapsed { [int]((Get-Date) - $started).TotalSeconds }
function Get-Wait([int] $Seconds) { [Math]::Max(1, [Math]::Min($Seconds, $budgetSeconds - ((Get-Date) - $started).TotalSeconds)) }
function Write-Case([string] $What) { Write-Host "-- $What ($(Get-Elapsed) s)" }
function Wait-Exit($Run, [int] $Seconds = 60, [string] $What = 'a run') {
    if (-not $Run.WaitForExit([int]((Get-Wait $Seconds) * 1000))) { Check $false "timed out at $(Get-Elapsed) s waiting for $What to end" }
}
function Wait-Log([string] $Pattern, [int] $Seconds = 30) {
    $until = (Get-Date).AddSeconds((Get-Wait $Seconds))
    while ((Get-Date) -lt $until) {
        if (@(Read-Log) -match $Pattern) { return $true }
        Start-Sleep -Milliseconds 200
    }
    return $false
}

# One log for everything: the fake cargo's calls (tagged with MAILCRANE_TAG) and the plain commands.
$log = Join-Path $lockDir 'order.log'
$env:MAILCRANE_ORDER_LOG = $log
function Read-Log { if (Test-Path $log) { @(Get-Content $log) } else { @() } }
$fakeCargo = Join-Path $lockDir 'cargo.bat'
@(
    '@echo off',
    '>> "%MAILCRANE_ORDER_LOG%" echo cargo %MAILCRANE_TAG% %*',
    'exit 0'
) | Set-Content -Encoding ascii $fakeCargo
# A fake emu.ps1: its keeper verb starts heavy.ps1 as a process of its own with -Priority, as the real keeper does.
$fakeEmu = Join-Path $lockDir 'emu.ps1'
Set-Content -Encoding utf8 -LiteralPath $fakeEmu -Value @'
param([string] $Verb)
& powershell.exe -NoProfile -ExecutionPolicy Bypass -File $env:FAKE_HEAVY -Priority @args
exit $LASTEXITCODE
'@
$env:FAKE_HEAVY = $heavy
# A command that holds both slots for a while, then logs.
# It ends when the test releases it (a file), not after a fixed time: under load the requests that must queue
# behind it start slowly, and a fixed hold could end before they have (#2089). $Seconds is only a backstop.
$releaseFile = Join-Path $lockDir 'release-holder'
function Start-Holder([string] $Tag, [int] $Seconds) {
    Remove-Item -Force $releaseFile -ErrorAction SilentlyContinue
    $holder = Join-Path $lockDir 'holder.ps1'
    @(
        'param($Tag, $Release, $Log, $Backstop)',
        "Add-Content `$Log `"`$Tag start`"",
        '$t = Get-Date',
        'while (-not (Test-Path $Release) -and ((Get-Date) - $t).TotalSeconds -lt [int]$Backstop) { Start-Sleep -Milliseconds 200 }',
        "Add-Content `$Log `"`$Tag done`""
    ) | Set-Content -Encoding utf8 $holder
    return Start-Proc @($heavy, 'powershell.exe', '-NoProfile', '-File', $holder, $Tag, $releaseFile, $log, "$($Seconds * 12)")
}
function Need([bool] $Ok, [string] $What) { if (-not $Ok) { Check $false "timed out at $(Get-Elapsed) s waiting for $What" } }
function Release-Holder { '' | Set-Content $releaseFile }
function Wait-Until([scriptblock] $Ready, [int] $Seconds = 60) {
    $until = (Get-Date).AddSeconds((Get-Wait $Seconds))
    while ((Get-Date) -lt $until) { if (& $Ready) { return $true }; Start-Sleep -Milliseconds 200 }
    return $false
}
function Test-Waiting($Run) { (Test-Path $Run.OutFile) -and ((Get-Content $Run.OutFile -Raw) -match 'heavy: waiting') }
function Get-Markers { @(Get-ChildItem $lockDir -Filter 'heavy.lock.priority-*' -ErrorAction SilentlyContinue).Count }
function Start-Priority([string] $Tag, [string[]] $Cmd) {
    $env:MAILCRANE_TAG = $Tag
    $p = Start-Proc (@($fakeEmu, 'keep-dev-mail') + $Cmd)
    Remove-Item Env:\MAILCRANE_TAG
    return $p
}
function Start-Plain([string] $Tag, [string[]] $Cmd) {
    $env:MAILCRANE_TAG = $Tag
    $p = Start-Proc (@($heavy) + $Cmd)
    Remove-Item Env:\MAILCRANE_TAG
    return $p
}
function Get-Descendants([int] $Id) {
    foreach ($c in @(Get-CimInstance Win32_Process -Filter "ParentProcessId = $Id" -ErrorAction SilentlyContinue)) { $c; Get-Descendants ([int]$c.ProcessId) }
}
function Get-Index([string] $Pattern) {
    $lines = @(Read-Log)
    for ($i = 0; $i -lt $lines.Count; $i++) { if ($lines[$i] -match $Pattern) { return $i } }
    return -1
}
# Whether $Run (heavy.ps1, or the child it relaunches itself as) holds slot 1: the lock file names it.
function Test-HoldsSlot1($Run) {
    try { $r = Get-Content -Raw -LiteralPath $env:MAILCRANE_HEAVY_LOCK_FILE -ErrorAction Stop | ConvertFrom-Json } catch { return $false }
    return ($r.pid -eq $Run.Id -or $r.parentPid -eq $Run.Id)
}

try {
    $dev = @($fakeCargo, 'xtask', 'dev-mail')

    Write-Case 'case 1'
    # 1. A request that isn't emu.ps1's keeper can't set the flag: it runs, as a normal request, with a note.
    $p = Start-Proc (@($heavy, '-Priority') + $dev)
    Wait-Exit $p 60 'the request'
    $out = (Get-Content $p.OutFile -Raw)
    Check ($p.ExitCode -eq 0 -and $out -match '-Priority is only for the dev-mail build that emu\.ps1 starts') 'a seat calling heavy.ps1 -Priority gets a note and a normal request' (Format-Run $p)
    Check (-not (Get-ChildItem $lockDir -Filter 'heavy.lock.priority-*' -ErrorAction SilentlyContinue)) 'a refused priority leaves no marker'
    # Only the dev-mail build, even from emu.ps1's keeper.
    $p = Start-Priority 'X' @($fakeCargo, 'build')
    Wait-Exit $p 60 'the request'
    $out = (Get-Content $p.OutFile -Raw)
    Check ($p.ExitCode -eq 0 -and $out -match '-Priority is only for') 'emu.ps1 asking for priority on another command gets the note too' (Format-Run $p)
    # A usage error: -Priority with no command.
    $p = Start-Proc @($heavy, '-Priority')
    Wait-Exit $p 60 'the request'
    Check ($p.ExitCode -eq 2) '-Priority alone is a usage error (exit 2)' (Format-Run $p)

    Write-Case 'case 2'
    # 2. With [A holding both slots, B waiting], a priority request runs after A and before B.
    Remove-Item -Force $log -ErrorAction SilentlyContinue
    $a = Start-Holder 'A' 10
    # The holder has the slots once it logs its start (a fixed sleep guessed at that, #2089).
    Need (Wait-Log '^A start' 60) 'the holder to start'
    # B: a request that isn't priority, needing both slots (a plain command), queued first.
    $b = Start-Proc @($heavy, 'powershell.exe', '-NoProfile', '-Command', "Add-Content '$log' 'B ran'")
    Need (Wait-Until { Test-Waiting $b }) 'the queued requests to be waiting'
    $p1 = Start-Priority 'P1' (@($dev) + @('--new-mail-every', '5'))
    Need (Wait-Until { (Get-Markers) -ge 1 }) 'the queued requests to be waiting'
    Release-Holder
    Wait-Exit $p1 60 'P1'
    Wait-Exit $b 60 'B'
    Wait-Exit $a 30 'the holder A'
    Check ($p1.ExitCode -eq 0) 'the priority dev-mail request ran (exit 0)' (Format-Run $p1)
    $iA = Get-Index '^A done'; $iP = Get-Index '^cargo P1 build'; $iB = Get-Index '^B ran'
    Check ($iA -ge 0 -and $iP -gt $iA) "it ran after the run that held the slots (A done at $iA, P1 at $iP)" (Read-Log -join "`n")
    Check ($iP -ge 0 -and $iB -gt $iP) "and before the request that was queued first (P1 at $iP, B at $iB)" ((Read-Log) -join "`n")
    Check ((Get-Content $b.OutFile -Raw) -match 'letting a priority request go first') 'the queued request says it let the priority one go first' (Format-Run $b)
    Check (-not (Get-ChildItem $lockDir -Filter 'heavy.lock.priority-*' -ErrorAction SilentlyContinue)) 'no marker is left behind'

    Write-Case 'case 3'
    # 3. Two priority requests: first come, first served. Both are cargo, and 3 GB keeps them from overlapping.
    Remove-Item -Force $log -ErrorAction SilentlyContinue
    $a = Start-Holder 'A' 10
    # The holder has the slots once it logs its start (a fixed sleep guessed at that, #2089).
    Need (Wait-Log '^A start' 60) 'the holder to start'
    $q1 = Start-Priority 'Q1' (@($dev) + @('--new-mail-every', '1'))
    Need (Wait-Until { (Get-Markers) -ge 1 }) 'the queued requests to be waiting'
    $q2 = Start-Priority 'Q2' (@($dev) + @('--new-mail-every', '2'))
    Need (Wait-Until { (Get-Markers) -ge 2 }) 'the queued requests to be waiting'
    Release-Holder
    Wait-Exit $q1 60 'Q1'
    Wait-Exit $q2 60 'Q2'
    Wait-Exit $a 30 'the holder A'
    $i1 = Get-Index '^cargo Q1 '; $i2 = Get-Index '^cargo Q2 '
    Check ($q1.ExitCode -eq 0 -and $q2.ExitCode -eq 0 -and $i1 -ge 0 -and $i2 -gt $i1) "two priority requests run in the order they asked (Q1 at $i1, Q2 at $i2)" ((Read-Log) -join "`n")
    $lastQ1 = @(Read-Log | Where-Object { $_ -match '^cargo Q1 ' }).Count
    $firstQ2 = Get-Index '^cargo Q2 '
    Check ($lastQ1 -eq 3 -and $firstQ2 -ge 3) "the second waits for the first's builds, never overlapping them (Q1 made $lastQ1 calls before Q2 began at $firstQ2)" ((Read-Log) -join "`n")

    Write-Case 'case 4'
    # 4. A priority run that is killed while it waits doesn't hold the others back.
    Remove-Item -Force $log -ErrorAction SilentlyContinue
    $a = Start-Holder 'A' 8
    # The holder has the slots once it logs its start (a fixed sleep guessed at that, #2089).
    Need (Wait-Log '^A start' 60) 'the holder to start'
    $dead = Start-Priority 'D' (@($dev) + @('--new-mail-every', '3'))
    $c = Start-Proc @($heavy, 'powershell.exe', '-NoProfile', '-Command', "Add-Content '$log' 'C ran'")
    Need (Wait-Until { (Get-Markers) -ge 1 -and (Test-Waiting $c) }) 'the queued requests to be waiting'
    # The fake keeper's waiting heavy.ps1 and its relaunched child, then the keeper itself.
    foreach ($d in @(Get-Descendants $dead.Id)) { Stop-Process -Id $d.ProcessId -Force -ErrorAction SilentlyContinue }
    Stop-Process -Id $dead.Id -Force -ErrorAction SilentlyContinue
    Release-Holder
    Wait-Exit $c 60 'C'
    Wait-Exit $a 30 'the holder A'
    Check ($c.ExitCode -eq 0 -and (Get-Index '^C ran') -ge 0) 'a priority request that died while waiting no longer holds the queue' (Format-Run $c)

    Write-Case 'case 5'
    # 5. An exclusive run that holds slot 1 and waits for slot 2 yields to a priority request that comes meanwhile:
    # it lets go of slot 1, the priority build takes it, and X runs after (held, X would have run first).
    Remove-Item -Force $log -ErrorAction SilentlyContinue
    Set-FreeMB $memFile 8000
    $slowDir = Join-Path $lockDir 'slow'
    New-Item -ItemType Directory -Force $slowDir | Out-Null
    $slowCargo = Join-Path $slowDir 'cargo.bat'
    @(
        '@echo off',
        '>> "%MAILCRANE_ORDER_LOG%" echo cargo %MAILCRANE_TAG% start',
        'powershell -NoProfile -Command "$t = Get-Date; while (-not (Test-Path -LiteralPath ''%MAILCRANE_RELEASE_DIR%\%MAILCRANE_TAG%'') -and ((Get-Date) - $t).TotalSeconds -lt 120) { Start-Sleep -Milliseconds 200 }"',
        '>> "%MAILCRANE_ORDER_LOG%" echo cargo %MAILCRANE_TAG% end',
        'exit 0'
    ) | Set-Content -Encoding ascii $slowCargo
    # Each slow job ends when the test writes the file named after its tag (#3090: they slept 12 and 28 s, and the
    # test 3 s more, guessing at when X would be where the case needs it). 120 s is only a backstop.
    $releaseDir = Join-Path $lockDir 'release'
    New-Item -ItemType Directory -Force $releaseDir | Out-Null
    $env:MAILCRANE_RELEASE_DIR = $releaseDir
    $j1 = Start-Plain 'J1' @($slowCargo, 'build')
    Need (Wait-Log '^cargo J1 start' 60) 'J1 to start'
    $j2 = Start-Plain 'J2' @($slowCargo, 'build')
    Need (Wait-Log '^cargo J2 start' 60) 'J2 to start'
    $x = Start-Proc @($heavy, 'powershell.exe', '-NoProfile', '-Command', "Add-Content '$log' 'X ran'")
    # X takes slot 1 once J1 is done and waits there for slot 2, held by J2.
    '' | Set-Content (Join-Path $releaseDir 'J1')
    Need (Wait-Log '^cargo J1 end' 60) 'J1 to end'
    Need (Wait-Until { Test-HoldsSlot1 $x }) 'X to hold slot 1'
    $pp = Start-Priority 'PP' (@($fakeCargo, 'xtask', 'dev-mail'))
    Wait-Exit $pp 60 'PP'
    '' | Set-Content (Join-Path $releaseDir 'J2')
    Wait-Exit $x 60 'X'
    Wait-Exit $j2 60 'J2'
    Set-FreeMB $memFile 3000
    $iPP = Get-Index '^cargo PP '; $iX = Get-Index '^X ran'
    Check ($pp.ExitCode -eq 0 -and $x.ExitCode -eq 0 -and $iPP -ge 0 -and $iX -gt $iPP) "an exclusive run waiting for slot 2 lets a priority request go first (PP at $iPP, X at $iX)" ((Read-Log) -join "`n")
}
finally {
    Release-Holder
    Get-CimInstance Win32_Process -Filter "Name = 'powershell.exe'" -ErrorAction SilentlyContinue |
        Where-Object { $_.CommandLine -match [regex]::Escape($lockDir) } |
        ForEach-Object { Stop-Process -Id $_.ProcessId -Force -ErrorAction SilentlyContinue }
    Remove-Item -Recurse -Force $lockDir -ErrorAction SilentlyContinue
    Remove-Item Env:\MAILCRANE_HEAVY_MUTEX, Env:\MAILCRANE_HEAVY_LOCK_FILE, Env:\MAILCRANE_HEAVY_WATCH_SECONDS, Env:\MAILCRANE_HEAVY_REFUSALS_FILE, Env:\MAILCRANE_HEAVY_FREE_MB_FILE, Env:\MAILCRANE_HEAVY_FREE_DISK_GB, Env:\MAILCRANE_HEAVY_POLL_SECONDS, Env:\MAILCRANE_ORDER_LOG, Env:\FAKE_HEAVY, Env:\MAILCRANE_RELEASE_DIR -ErrorAction SilentlyContinue
    if ($null -eq $savedNoSccache) { Remove-Item Env:\MAILCRANE_HEAVY_NO_SCCACHE -ErrorAction SilentlyContinue } else { $env:MAILCRANE_HEAVY_NO_SCCACHE = $savedNoSccache }
}

if ($failed) { exit 1 }
Write-Host 'all heavy.ps1 priority tests passed'
exit 0
