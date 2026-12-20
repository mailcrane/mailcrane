<#
.SYNOPSIS
Tests heavy.ps1's refusal log for the coach (#809, #1289): the file is UTF-8 whatever the seat's name, and a
failed write is reported on stderr, not swallowed.

.DESCRIPTION
Free memory is read from a file (MAILCRANE_HEAVY_FREE_MB_FILE) far below the gate, so heavy.ps1 refuses at
once and records it. No real job runs.

.EXAMPLE
scripts/fleet/heavy-refusals.test.ps1
Prints "ok" and exits 0, or the failed checks and exits 1.
#>
$heavy = Join-Path $PSScriptRoot 'heavy.ps1'
. (Join-Path $PSScriptRoot 'heavy-test-free.ps1')
$dir = Join-Path ([IO.Path]::GetTempPath()) "heavy-refusals-test-$PID"
New-Item -ItemType Directory -Force $dir | Out-Null
$failed = 0
function Check([bool] $Ok, [string] $What) {
    if (-not $Ok) { Write-Host "FAIL: $What" -ForegroundColor Red; $script:failed++ }
}

$names = 'MAILCRANE_HEAVY_MUTEX', 'MAILCRANE_HEAVY_LOCK_FILE', 'MAILCRANE_HEAVY_REFUSALS_FILE', 'MAILCRANE_HEAVY_FREE_MB_FILE',
    'MAILCRANE_HEAVY_FREE_DISK_GB', 'MAILCRANE_HEAVY_NO_SCCACHE', 'MAILCRANE_HEAVY_WATCH_SECONDS', 'DEV_SYNC_SEAT'
$saved = @{}
foreach ($n in $names) { $saved[$n] = [Environment]::GetEnvironmentVariable($n) }
$env:MAILCRANE_HEAVY_MUTEX = "Global\mailcrane-heavy-refusals-test-$PID"
$env:MAILCRANE_HEAVY_LOCK_FILE = Join-Path $dir 'heavy.lock'
$env:MAILCRANE_HEAVY_NO_SCCACHE = '1'
$env:MAILCRANE_HEAVY_WATCH_SECONDS = '1'
$env:MAILCRANE_HEAVY_FREE_DISK_GB = '500'
$free = Join-Path $dir 'free.txt'
Set-FreeMB $free 100
$env:MAILCRANE_HEAVY_FREE_MB_FILE = $free

function Invoke-Heavy {
    $psi = New-Object Diagnostics.ProcessStartInfo
    $psi.FileName = 'powershell.exe'
    $psi.Arguments = "-NoProfile -ExecutionPolicy Bypass -File `"$heavy`" cargo check"
    $psi.UseShellExecute = $false
    $psi.RedirectStandardOutput = $true
    $psi.RedirectStandardError = $true
    $psi.StandardOutputEncoding = [Text.Encoding]::UTF8
    $proc = [Diagnostics.Process]::Start($psi)
    $stdout = $proc.StandardOutput.ReadToEnd()
    $stderr = $proc.StandardError.ReadToEnd()
    $proc.WaitForExit()
    [pscustomobject]@{ Code = $proc.ExitCode; Out = $stdout; Err = $stderr }
}
try {
    # A seat name with a non-ASCII character: 'dev' + e-acute + '1' (built from code points, so this file stays ASCII).
    $seat = 'dev' + [char]0x00E9 + '1'
    $env:DEV_SYNC_SEAT = $seat
    $csv = Join-Path $dir 'refusals.csv'
    $env:MAILCRANE_HEAVY_REFUSALS_FILE = $csv
    $r = Invoke-Heavy
    Check ($r.Code -eq 3) "100 MB free: heavy.ps1 refuses with exit 3 (got $($r.Code)):`n$($r.Out)$($r.Err)"
    $bytes = if (Test-Path -LiteralPath $csv) { [IO.File]::ReadAllBytes($csv) } else { @() }
    $text = [Text.Encoding]::UTF8.GetString($bytes)
    Check ($bytes.Count -gt 0 -and $text -match ",$([regex]::Escape($seat)),other,100,") "the refusal log is UTF-8: the seat name round-trips (got '$text')"
    Check (-not ($bytes.Count -ge 3 -and $bytes[0] -eq 0xEF)) 'no byte order mark is added by a first write'

    # The refusal file can't be written (its folder is a file): one line on stderr says so, the exit stays 3.
    $blocker = Join-Path $dir 'blocker'
    Set-Content -LiteralPath $blocker -Value 'x'
    $env:MAILCRANE_HEAVY_REFUSALS_FILE = Join-Path $blocker 'refusals.csv'
    $r = Invoke-Heavy
    Check ($r.Code -eq 3) "an unwritable refusal log doesn't change the exit code (got $($r.Code))"
    Check ($r.Err -match "heavy: couldn't record the refusal") "an unwritable refusal log is reported on stderr (got '$($r.Err)')"
} finally {
    foreach ($n in $names) { [Environment]::SetEnvironmentVariable($n, $saved[$n]) }
    Remove-Item -Recurse -Force -LiteralPath $dir -ErrorAction SilentlyContinue
}
if ($failed -gt 0) { exit 1 }
Write-Host 'ok'
exit 0