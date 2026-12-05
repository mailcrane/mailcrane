<#
.SYNOPSIS
Tests bus-watchdog.ps1 (#883) with a fake health check and start command.

.DESCRIPTION
Up: one line, no restart. Down once, then up on the recheck: no restart (a deliberate restart isn't
raced). Down twice: a snapshot (processes and bus.log's tail) is logged, it restarts once and reports
the alert line. A restart that doesn't bring it up: DOWN; the next sweep in that outage doesn't restart
again. Credentials in command lines are hashed.

.EXAMPLE
scripts/fleet/bus-watchdog.test.ps1
Prints "ok" and exits 0, or the failed checks and exits 1.
#>
$script = Join-Path $PSScriptRoot 'bus-watchdog.ps1'
$dir = Join-Path ([IO.Path]::GetTempPath()) "bus-watchdog-test-$PID"
New-Item -ItemType Directory -Force (Join-Path $dir 'home/data') | Out-Null
$failed = 0
function Check([bool] $Ok, [string] $What) {
    if (-not $Ok) { Write-Host "FAIL: $What" -ForegroundColor Red; $script:failed++ }
}

# The fake health check answers from a queue of up/down in health-seq.txt (the last answer repeats).
$health = Join-Path $dir 'health.ps1'
Set-Content -LiteralPath $health -Encoding utf8 -Value @'
$f = Join-Path $env:FAKE_DIR 'health-seq.txt'
$seq = @(Get-Content $f)
$now = $seq[0]
if ($seq.Count -gt 1) { Set-Content $f ($seq[1..($seq.Count - 1)]) }
if ($now -eq 'up') { '{"status":"healthy","busUptime":7500,"pid":42}'; exit 0 }
exit 1
'@
$start = Join-Path $dir 'start.ps1'
Set-Content -LiteralPath $start -Encoding utf8 -Value @'
# Retried 10 times, 50 ms apart (#1634). If it still fails, the fake exits 97, and bus-watchdog.log
# records "exited 97", which tells a lost line from a start that never happened.
for ($try = 1; $try -le 10; $try++) {
    try { [IO.File]::AppendAllText((Join-Path $env:FAKE_DIR 'starts.txt'), "start`r`n"); break } catch { Start-Sleep -Milliseconds 50 }
}
if ($try -gt 10) { [Console]::Error.WriteLine("fake: couldn't write starts.txt"); exit 97 }
'synapse: bus started in the background'
exit 0
'@
Set-Content (Join-Path $dir 'home/data/bus.log') (1..30 | ForEach-Object { "[synapse] line $_" })

$env:FAKE_DIR = $dir
$env:SYNAPSE_HOME = Join-Path $dir 'home'
$env:MAILCRANE_BUS_DIR = Join-Path $dir 'state'
$env:MAILCRANE_BUS_HEALTH_SCRIPT = $health
$env:MAILCRANE_BUS_START_SCRIPT = $start
$env:MAILCRANE_BUS_RECHECK_SECONDS = '0'
$env:MAILCRANE_BUS_WAIT_SECONDS = '2'
$starts = Join-Path $dir 'starts.txt'
$logFile = Join-Path $dir 'state/bus-watchdog.log'
function Invoke-Watchdog([string[]] $Seq) {
    Set-Content (Join-Path $dir 'health-seq.txt') $Seq
    $out = (& powershell -NoProfile -ExecutionPolicy Bypass -File $script) -join "`n"
    [pscustomobject]@{ Code = $LASTEXITCODE; Out = $out; Starts = @(if (Test-Path $starts) { Get-Content $starts }).Count }
}

try {
    $r = Invoke-Watchdog @('up')
    Check ($r.Code -eq 0 -and $r.Out -eq 'BUS: up (pid 42, up 2h05m)' -and $r.Starts -eq 0) "up: one line, no restart (got $($r.Code)):`n$($r.Out)"

    $r = Invoke-Watchdog @('down', 'up')
    Check ($r.Code -eq 0 -and $r.Starts -eq 0) "down once, up on the recheck: no restart (got $($r.Code), $($r.Starts) start(s))"

    $r = Invoke-Watchdog @('down', 'down', 'up')
    Check ($r.Code -eq 1 -and $r.Starts -eq 1) "down twice: restarted once, exit 1 (got $($r.Code), $($r.Starts) start(s)):`n$($r.Out)"
    Check ($r.Out -match '(?m)^BUS: RESTARTED at \d{4}-\d\d-\d\dT\d\d:\d\d:\d\dZ \(it was down; now pid 42\)') "the BUS line says restarted:`n$($r.Out)"
    Check ($r.Out -match '(?m)^alerts: the Synapse bus was down .* bus-watchdog restarted it at .*\(#883\)\.$') "the alert line for the lead:`n$($r.Out)"
    $log = Get-Content -Raw $logFile
    Check ($log -match 'snapshot: node\.exe and claude processes' -and $log -match 'snapshot: the last 20 lines of bus\.log') "the snapshot is logged:`n$log"
    Check ($log -match '\[synapse\] line 30' -and $log -match '\[synapse\] line 11' -and $log -notmatch '\[synapse\] line 10\b') 'exactly the last 20 lines of bus.log'
    Check ($log -match '(?m)^\d{4}-\d\d-\d\dT\d\d:\d\d:\d\dZ down ') 'log lines carry UTC timestamps'

    Remove-Item $starts
    $r = Invoke-Watchdog @('down')
    Check ($r.Code -eq 2 -and $r.Starts -eq 1 -and $r.Out -match "BUS: DOWN since .* didn't bring it up") "a restart that doesn't hold: DOWN, exit 2 (got $($r.Code)):`n$($r.Out)"
    $r = Invoke-Watchdog @('down')
    Check ($r.Code -eq 2 -and $r.Starts -eq 1 -and $r.Out -match "restart at .* didn't hold\. Start it by hand") "same outage: no second restart (got $($r.Code), $($r.Starts) start(s)):`n$($r.Out)"
    $r = Invoke-Watchdog @('up')
    Check ($r.Code -eq 0 -and (Get-Content -Raw $logFile) -match 'up again \(pid 42\), without a restart from here') 'back up by itself: logged'

    $p = (& powershell -NoProfile -ExecutionPolicy Bypass -File $script -ProtectOnly 'node client.js --key-env SYNAPSE_KEY --token abc123 PASSWORD=hunter2 --project mailcrane') -join ''
    Check ($p -notmatch 'abc123' -and $p -notmatch 'hunter2' -and $p -match '--token sha256:[0-9a-f]{8}' -and $p -match 'PASSWORD=sha256:[0-9a-f]{8}' -and $p -match '--project mailcrane') "credentials are hashed, the rest kept (got '$p')"
    # Bare token shapes with no credential word before them (#914 review), and Bearer.
    $bare = 'run ghp_ABCDEFGHIJKLMNOPQRSTUV0123 github_pat_11ABCDEFGHIJKLMNOPQRST_xyz sk-ant-api03-ABCDEFGHIJKLMNOPQRSTU Authorization: Bearer eyJhbGciOiJIUzI1NiJ9 --project mailcrane'
    $p = (& powershell -NoProfile -ExecutionPolicy Bypass -File $script -ProtectOnly $bare) -join ''
    Check ($p -notmatch 'ghp_ABC|github_pat_11|sk-ant-api03|eyJhbGci' -and ([regex]::Matches($p, 'sha256:[0-9a-f]{8}')).Count -eq 4 -and $p -match '--project mailcrane') "bare token shapes and Bearer are hashed (got '$p')"
} finally {
    Remove-Item Env:\FAKE_DIR, Env:\SYNAPSE_HOME, Env:\MAILCRANE_BUS_DIR, Env:\MAILCRANE_BUS_HEALTH_SCRIPT, Env:\MAILCRANE_BUS_START_SCRIPT,
        Env:\MAILCRANE_BUS_RECHECK_SECONDS, Env:\MAILCRANE_BUS_WAIT_SECONDS -ErrorAction SilentlyContinue
    Remove-Item -Recurse -Force -LiteralPath $dir -ErrorAction SilentlyContinue
}
if ($failed -gt 0) { exit 1 }
Write-Host 'ok'
exit 0
