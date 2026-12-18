<#
.SYNOPSIS
Tests heavy.ps1's refusal of a bare `--` that Windows PowerShell 5.1 drops (#1585).

.DESCRIPTION
`& heavy.ps1 cargo clippy -- -D warnings` reaches heavy.ps1 without the `--`; it is refused (exit 2, nothing
runs). A quoted '--', a call through powershell -File, a splatted list, a `--` inside a quoted argument or a
comment, and a command with no `--` run, and a fake cargo on PATH logs the arguments it got, compared with the
literal list written here.

.EXAMPLE
scripts/fleet/heavy-dashdash.test.ps1
Prints "ok" and exits 0, or the failed checks and exits 1.
#>
$heavy = Join-Path $PSScriptRoot 'heavy.ps1'
$dir = Join-Path ([IO.Path]::GetTempPath()) "heavy-dashdash-test-$PID"
New-Item -ItemType Directory -Force $dir | Out-Null
$failed = 0
function Check([bool] $Ok, [string] $What) {
    if (-not $Ok) { Write-Host "FAIL: $What" -ForegroundColor Red; $script:failed++ }
}
$names = 'MAILCRANE_HEAVY_MUTEX', 'MAILCRANE_HEAVY_LOCK_FILE', 'MAILCRANE_HEAVY_FREE_MB_FILE', 'MAILCRANE_HEAVY_FREE_DISK_GB',
    'MAILCRANE_HEAVY_NO_SCCACHE', 'MAILCRANE_HEAVY_WATCH_SECONDS', 'MAILCRANE_HEAVY_KILLS_FILE', 'MAILCRANE_HEAVY_REFUSALS_FILE', 'FAKE_DIR', 'PATH'
$saved = @{}
foreach ($n in $names) { $saved[$n] = [Environment]::GetEnvironmentVariable($n) }
$env:MAILCRANE_HEAVY_MUTEX = "Global\mailcrane-heavy-dashdash-test-$PID"
$env:MAILCRANE_HEAVY_LOCK_FILE = Join-Path $dir 'heavy.lock'
$env:MAILCRANE_HEAVY_NO_SCCACHE = '1'
$env:MAILCRANE_HEAVY_WATCH_SECONDS = '1'
$env:MAILCRANE_HEAVY_FREE_DISK_GB = '500'
$env:MAILCRANE_HEAVY_REFUSALS_FILE = Join-Path $dir 'refusals.csv'
$free = Join-Path $dir 'free.txt'
'65536' | Set-Content -LiteralPath $free
$env:MAILCRANE_HEAVY_FREE_MB_FILE = $free
$env:FAKE_DIR = $dir
# A fake cargo: one line per argument it received, in a file.
$bin = Join-Path $dir 'bin'
New-Item -ItemType Directory -Force $bin | Out-Null
Set-Content -LiteralPath (Join-Path $bin 'cargo.cmd') -Encoding ascii -Value @'
@echo off
if exist "%FAKE_DIR%\got.txt" del "%FAKE_DIR%\got.txt"
:next
if "%~1"=="" goto done
echo %~1>>"%FAKE_DIR%\got.txt"
shift
goto next
:done
exit /b 0
'@
$env:PATH = "$bin;$($saved['PATH'])"
$got = Join-Path $dir 'got.txt'

# Runs a PowerShell statement in a fresh powershell.exe; returns the exit code, what it printed and what cargo got.
function Invoke-Statement([string] $Statement) {
    Remove-Item -LiteralPath $got -ErrorAction SilentlyContinue
    $psi = New-Object Diagnostics.ProcessStartInfo
    $psi.FileName = 'powershell.exe'
    $psi.Arguments = "-NoProfile -ExecutionPolicy Bypass -EncodedCommand " + [Convert]::ToBase64String([Text.Encoding]::Unicode.GetBytes($Statement))
    $psi.UseShellExecute = $false
    $psi.RedirectStandardOutput = $true
    $psi.RedirectStandardError = $true
    $proc = [Diagnostics.Process]::Start($psi)
    $out = $proc.StandardOutput.ReadToEndAsync()
    $err = $proc.StandardError.ReadToEndAsync()
    $proc.WaitForExit()
    $args2 = if (Test-Path -LiteralPath $got) { @(Get-Content -LiteralPath $got) } else { $null }
    [pscustomobject]@{ Code = $proc.ExitCode; Out = "$($out.Result)$($err.Result)"; Got = $args2 }
}
function Same($Actual, [string[]] $Expected) { $null -ne $Actual -and (@($Actual) -join '|') -eq ($Expected -join '|') }
$h = "& '$heavy'"
try {
    $r = Invoke-Statement "$h cargo clippy -- -D warnings; exit `$LASTEXITCODE"
    Check ($r.Code -eq 2 -and $null -eq $r.Got -and $r.Out -match "Write '--' \(quoted\)") "a bare -- is refused: exit 2, the message, nothing run (got $($r.Code), '$($r.Out)')"

    $r = Invoke-Statement "$h cargo clippy -- -D warnings -- x; exit `$LASTEXITCODE"
    Check ($r.Code -eq 2 -and $null -eq $r.Got) "a bare -- twice is refused (got $($r.Code))"

    $r = Invoke-Statement "$h cargo clippy '--' -D warnings; exit `$LASTEXITCODE"
    Check ($r.Code -eq 0 -and (Same $r.Got @('clippy', '--', '-D', 'warnings'))) "a quoted '--' reaches cargo (got $($r.Code), '$(@($r.Got) -join ' ')'): $($r.Out)"

    $r = Invoke-Statement "`$a = @('cargo', 'clippy', '--', '-D', 'warnings'); $h @a; exit `$LASTEXITCODE"
    Check ($r.Code -eq 0 -and (Same $r.Got @('clippy', '--', '-D', 'warnings'))) "a splatted list keeps its -- (got $($r.Code), '$(@($r.Got) -join ' ')'): $($r.Out)"

    $r = Invoke-Statement "$h cargo test 'a -- b' -p x; exit `$LASTEXITCODE"
    Check ($r.Code -eq 0 -and (Same $r.Got @('test', 'a -- b', '-p', 'x'))) "a -- inside a quoted argument is not refused (got $($r.Code), '$(@($r.Got) -join '|')'): $($r.Out)"

    $r = Invoke-Statement "$h cargo check # -- not an argument`r`nexit `$LASTEXITCODE"
    Check ($r.Code -eq 0 -and (Same $r.Got @('check'))) "a -- in a comment is not refused (got $($r.Code), '$(@($r.Got) -join ' ')'): $($r.Out)"

    $r = Invoke-Statement "$h cargo check -p x; exit `$LASTEXITCODE"
    Check ($r.Code -eq 0 -and (Same $r.Got @('check', '-p', 'x'))) "a command with no -- is unaffected (got $($r.Code)): $($r.Out)"

    $r = Invoke-Statement "`$i = 2; `$i--; $h cargo check; exit `$LASTEXITCODE"
    Check ($r.Code -eq 0 -and (Same $r.Got @('check'))) "a -- operator before heavy.ps1 is not taken for an argument (got $($r.Code)): $($r.Out)"

    # Through powershell -File (what prepush-clippy.ps1 does) the -- is kept and there is no line to check.
    Remove-Item -LiteralPath $got -ErrorAction SilentlyContinue
    & powershell -NoProfile -ExecutionPolicy Bypass -File $heavy cargo clippy -- -D warnings | Out-Null
    $code = $LASTEXITCODE
    $gotFile = if (Test-Path -LiteralPath $got) { @(Get-Content -LiteralPath $got) } else { $null }
    Check ($code -eq 0 -and (Same $gotFile @('clippy', '--', '-D', 'warnings'))) "powershell -File keeps the -- (got $code, '$(@($gotFile) -join ' ')')"
} finally {
    foreach ($n in $names) { [Environment]::SetEnvironmentVariable($n, $saved[$n]) }
    Remove-Item -Recurse -Force -LiteralPath $dir -ErrorAction SilentlyContinue
}
if ($failed -gt 0) { exit 1 }
Write-Host 'ok'
exit 0
