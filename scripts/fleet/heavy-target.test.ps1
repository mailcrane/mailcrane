<#
.SYNOPSIS
Tests heavy.ps1's refusal of a cargo job whose CARGO_TARGET_DIR another live heavy job in a different
folder already uses (#2343): exit 2 naming the seat, folder and pid, and the command does not run.

.DESCRIPTION
A fake job record names this test's own process as the other live job; the wrapped commands are
`cmd.exe /c` fakes (a fake cargo.cmd for the cargo cases), never a real build. Exits 1 if any check fails.
#>
$ErrorActionPreference = 'Stop'
$heavy = Join-Path $PSScriptRoot 'heavy.ps1'
$failed = $false
function Check([bool]$ok, [string]$what, [string]$detail) {
    if ($ok) { Write-Host "ok   $what" } else { Write-Host "FAIL $what"; if ($detail) { Write-Host $detail }; $script:failed = $true }
}
$tmp = Join-Path ([IO.Path]::GetTempPath()) "heavy-target-test-$PID"
New-Item -ItemType Directory -Force $tmp | Out-Null
$env:MAILCRANE_HEAVY_MUTEX = "Global\mailcrane-heavy-target-test-$PID"
$env:MAILCRANE_HEAVY_LOCK_FILE = Join-Path $tmp 'heavy.lock'
$env:MAILCRANE_HEAVY_WATCH_SECONDS = '1'
$env:MAILCRANE_HEAVY_REFUSALS_FILE = Join-Path $tmp 'refusals.csv'
'65536' | Set-Content (Join-Path $tmp 'free.txt')
$env:MAILCRANE_HEAVY_FREE_MB_FILE = Join-Path $tmp 'free.txt'
$env:MAILCRANE_HEAVY_FREE_DISK_GB = '500'
$env:MAILCRANE_HEAVY_NO_SCCACHE = '1'
$env:DEV_SYNC_SEAT = 'target-test-seat'
$env:MAILCRANE_HEAVY_LOG_FILE = Join-Path $tmp 'heavy-log.csv'

# A fake cargo that leaves a marker file when it runs.
$bin = Join-Path $tmp 'bin'
New-Item -ItemType Directory -Force $bin | Out-Null
$marker = Join-Path $tmp 'ran.txt'
"@echo off`r`necho ran>>`"$marker`"`r`nexit /b 0" | Set-Content -Encoding ascii (Join-Path $bin 'cargo.cmd')
$cargo = Join-Path $bin 'cargo.cmd'

$target = Join-Path $tmp 'shared-target'
$otherDir = Join-Path $tmp 'other-worktree'
$startTicks = [long](Get-Process -Id $PID).StartTime.ToUniversalTime().Ticks
$recordPath = "$($env:MAILCRANE_HEAVY_LOCK_FILE).job-$PID.json"
function Set-OtherRecord([string] $Target, [string] $Dir = $otherDir, $Ended = $null, [string] $Command = 'cargo build', [string] $Class = 'cargo-build', [long] $PidStart = $startTicks) {
    [pscustomobject]@{ pid = $PID; pidStart = $PidStart; seat = 'other-seat'; dir = $Dir; command = $Command
        target = $Target; sinceTicks = [DateTime]::UtcNow.Ticks; endedTicks = $Ended; exit = $null
        class = $Class; stress = $false; waiting = $false } |
        ConvertTo-Json -Compress | Set-Content -Encoding utf8 -LiteralPath $recordPath
}
function Set-ServerRecord {
    Set-OtherRecord $target $otherDir $null 'cargo xtask dev-mail' 'cargo-xtask'
    $j = Get-Content -Raw $recordPath | ConvertFrom-Json; $j | Add-Member server $true -Force
    $j | ConvertTo-Json -Compress | Set-Content -Encoding utf8 -LiteralPath $recordPath
}
function Invoke-Heavy([string[]] $Cmd, [string] $Target = $target, [string] $Cwd = $tmp) {
    $ErrorActionPreference = 'Continue'
    Remove-Item -Force $marker -ErrorAction SilentlyContinue
    if ($Target) { $env:CARGO_TARGET_DIR = $Target } else { Remove-Item Env:\CARGO_TARGET_DIR -ErrorAction SilentlyContinue }
    Push-Location $Cwd
    try { $out = & powershell.exe -NoProfile -ExecutionPolicy Bypass -File $heavy @Cmd 2>&1 | Out-String } finally { Pop-Location }
    return [pscustomobject]@{ Code = $LASTEXITCODE; Out = $out; Ran = (Test-Path $marker) }
}

try {
    Set-OtherRecord $target
    $r = Invoke-Heavy @($cargo, 'build')
    Check ($r.Code -eq 2 -and -not $r.Ran) 'same target, another folder, live: exit 2 and the command does not run' $r.Out
    Check ($r.Out -match 'other-seat' -and $r.Out -match [regex]::Escape($otherDir) -and $r.Out -match "pid $PID\b") 'the message names the seat, the folder and the pid' $r.Out
    Check ($r.Out -match 'CARGO_TARGET_DIR' -and $r.Out -match 'target-<seat-or-issue>') 'the message says what to set instead' $r.Out
    Check ((Test-Path $env:MAILCRANE_HEAVY_LOG_FILE) -and ((Get-Content -Raw $env:MAILCRANE_HEAVY_LOG_FILE) -match 'refused')) 'the refusal leaves a row in the heavy log'
    Check (@(Get-ChildItem $tmp -Filter 'heavy.lock.job-*.json').Count -eq 1) 'the refused run removed its own job record (only the fake one is left)'

    $r = Invoke-Heavy @($cargo, 'build') ($target.ToUpper() + '\')
    Check ($r.Code -eq 2) 'case and a trailing backslash are ignored' $r.Out
    Push-Location $tmp
    $rel = '.\shared-target'
    Pop-Location
    $r = Invoke-Heavy @($cargo, 'build') $rel $tmp
    Check ($r.Code -eq 2) 'a relative path to the same folder is resolved' $r.Out
    Set-OtherRecord ($target.Replace('\', '/'))
    $r = Invoke-Heavy @($cargo, 'build')
    Check ($r.Code -eq 2) 'forward slashes in the record are the same folder' $r.Out

    $same = Join-Path $tmp 'same-folder'
    New-Item -ItemType Directory -Force $same | Out-Null
    Set-OtherRecord $target $same
    $r = Invoke-Heavy @($cargo, 'build') $target $same
    Check ($r.Code -eq 0 -and $r.Ran) 'the same folder (a second job of one worktree) is allowed' $r.Out

    Set-OtherRecord $target
    $j = Get-Content -Raw $recordPath | ConvertFrom-Json; $j.sinceTicks = [DateTime]::UtcNow.AddMinutes(5).Ticks
    $j | ConvertTo-Json -Compress | Set-Content -Encoding utf8 -LiteralPath $recordPath
    $r = Invoke-Heavy @($cargo, 'build')
    Check ($r.Code -eq 0 -and $r.Ran) 'a record that began later is allowed (two runs starting together are not both refused)' $r.Out
    Set-OtherRecord $target $otherDir $null 'D:\x\cargo.exe build' ''
    $r = Invoke-Heavy @($cargo, 'build')
    Check ($r.Code -eq 2) 'a record with no class is told apart by its command' $r.Out
    Set-OtherRecord $target $otherDir ([DateTime]::UtcNow.Ticks)
    $r = Invoke-Heavy @($cargo, 'build')
    Check ($r.Code -eq 0 -and $r.Ran) 'a record with endedTicks is allowed' $r.Out

    Set-OtherRecord $target $otherDir $null 'cargo build' 'cargo-build' ($startTicks + 600000000)
    $r = Invoke-Heavy @($cargo, 'build')
    Check ($r.Code -eq 0 -and $r.Ran) 'a record whose pid is now another process (start time differs) is allowed' $r.Out

    Set-OtherRecord $target $otherDir $null 'cargo build' 'cargo-build' ($startTicks)
    $dead = Start-Process cmd.exe -ArgumentList '/c', 'exit 0' -PassThru -WindowStyle Hidden
    $null = $dead.WaitForExit(10000)
    Remove-Item -Force $recordPath
    $deadPath = "$($env:MAILCRANE_HEAVY_LOCK_FILE).job-$($dead.Id).json"
    [pscustomobject]@{ pid = $dead.Id; pidStart = $startTicks; seat = 'gone-seat'; dir = $otherDir; command = 'cargo build'
        target = $target; sinceTicks = [DateTime]::UtcNow.Ticks; endedTicks = $null; exit = $null; class = 'cargo-build'; stress = $false; waiting = $false } |
        ConvertTo-Json -Compress | Set-Content -Encoding utf8 -LiteralPath $deadPath
    $r = Invoke-Heavy @($cargo, 'build')
    Check ($r.Code -eq 0 -and $r.Ran) 'a record whose process has ended is allowed' $r.Out
    Remove-Item -Force $deadPath -ErrorAction SilentlyContinue

    Set-OtherRecord (Join-Path $tmp 'another-target')
    $r = Invoke-Heavy @($cargo, 'build')
    Check ($r.Code -eq 0 -and $r.Ran) 'a different target is allowed' $r.Out
    Set-OtherRecord $target
    $r = Invoke-Heavy @($cargo, 'build') $null
    Check ($r.Code -eq 0 -and $r.Ran) 'no CARGO_TARGET_DIR is allowed' $r.Out

    $r = Invoke-Heavy @('cmd.exe', '/c', 'echo', 'ok')
    Check ($r.Code -eq 0) 'a non-cargo command is not refused' $r.Out
    Set-ServerRecord
    $r = Invoke-Heavy @($cargo, 'build')
    Check ($r.Code -eq 0 -and $r.Ran) 'a known server (dev-mail) holding the target is exempt' $r.Out
    Set-OtherRecord $target $otherDir $null 'gradlew assembleDebug' 'gradle-assemble'
    $r = Invoke-Heavy @($cargo, 'build')
    Check ($r.Code -eq 0 -and $r.Ran) 'a record of a non-cargo job is not a reason to refuse' $r.Out
} finally {
    Remove-Item Env:\CARGO_TARGET_DIR -ErrorAction SilentlyContinue
    Remove-Item -Recurse -Force $tmp -ErrorAction SilentlyContinue
}
if ($failed) { exit 1 }
