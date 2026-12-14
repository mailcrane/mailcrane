<#
.SYNOPSIS
Tests ci-failure.ps1 (#2263): a failed ci-ok prints its summary, a green one the passed line, an unknown PR and a
rate limit end non-zero, and a hung gh is stopped by the time limit. A fake gh stands in.

.EXAMPLE
scripts/fleet/ci-failure.test.ps1
Prints "ok" and exits 0, or the failed checks and exits 1.
#>
$script = Join-Path $PSScriptRoot 'ci-failure.ps1'
$fixtures = Join-Path $PSScriptRoot 'fixtures/ci-failure'
$dir = Join-Path ([IO.Path]::GetTempPath()) "ci-failure-test-$PID"
New-Item -ItemType Directory -Force $dir | Out-Null
$failed = 0
function Check([bool] $Ok, [string] $What) {
    if (-not $Ok) { Write-Host "FAIL: $What" -ForegroundColor Red; $script:failed++ }
}

$sha = 'c3267589f0405006af2b4a39a546fc84059075fb'
# The real green check run (fixtures/ci-failure/check-runs-success.json); the failed ones keep its fields.
$green = Get-Content -Raw (Join-Path $fixtures 'check-runs-success.json') | ConvertFrom-Json
$base = $green.check_runs[0]
function New-Runs([string] $Conclusion, [string] $Title, [string] $Summary, [string] $Status = 'completed') {
    $r = $base | ConvertTo-Json -Depth 5 | ConvertFrom-Json
    $r.conclusion = $Conclusion; $r.status = $Status
    $r.output.title = $Title; $r.output.summary = $Summary
    $older = $base | ConvertTo-Json -Depth 5 | ConvertFrom-Json
    $older.id = 1; $older.conclusion = 'failure'; $older.output.title = 'failed: older run'
    return (@{ total_count = 2; check_runs = @($older, $r) } | ConvertTo-Json -Depth 6)
}
$tail = "failed: android-test > Run the tests`n`nRaw log of job ``android-test``, step ``Run the tests``:`n`n``````text`nFooTest > bar FAILED`n``````"
$files = @{
    'tail'   = New-Runs 'failure' 'failed: android-test > Run the tests' $tail
    'old'    = New-Runs 'failure' 'failed: android-test > Run the tests' 'failed: android-test > Run the tests'
    'green'  = New-Runs 'success' '' ''
    'going'  = New-Runs '' '' '' 'in_progress'
    'ctl'    = New-Runs 'failure' 't' "bad$([char]27)[31m$([char]0)text"
}
foreach ($k in $files.Keys) { [IO.File]::WriteAllText((Join-Path $dir "$k.json"), $files[$k]) }
[IO.File]::WriteAllText((Join-Path $dir 'pr.json'), "{`"headRefOid`":`"$sha`"}")

# FAKE_GH_MODE: a file name above | unknown-pr | rate-limit | hang. FAKE_GH_LOG gets every call.
$ghCmd = Join-Path $dir 'fake-gh.cmd'
$fakeLines = @(
    '@echo "%*" >> "%FAKE_GH_LOG%"',
    '@if "%FAKE_GH_MODE%"=="hang" ping -n 120 127.0.0.1 >nul',
    '@if "%FAKE_GH_MODE%"=="rate-limit" echo HTTP 429: rate limit 1>&2',
    '@if "%FAKE_GH_MODE%"=="rate-limit" exit /b 1',
    '@if "%1 %2"=="pr view" goto prview',
    '@if "%1"=="api" goto api',
    '@exit /b 0',
    ':prview',
    '@if "%FAKE_GH_MODE%"=="unknown-pr" echo GraphQL: Could not resolve to a PullRequest 1>&2',
    '@if "%FAKE_GH_MODE%"=="unknown-pr" exit /b 1',
    '@type "%FAKE_GH_DIR%\pr.json"',
    '@exit /b 0',
    ':api',
    '@type "%FAKE_GH_DIR%\%FAKE_GH_MODE%.json"',
    '@exit /b 0'
)
[IO.File]::WriteAllText($ghCmd, ($fakeLines -join "`r`n") + "`r`n", (New-Object Text.ASCIIEncoding))
$env:FAKE_GH_DIR = $dir
$env:FAKE_GH_LOG = Join-Path $dir 'gh.log'
$env:FLEET_GH_RATE_WAIT_SECONDS = '0'

function Invoke-Script([string] $Mode, [int] $Pr = 7, [int] $Total = 60) {
    $env:FAKE_GH_MODE = $Mode
    Remove-Item -LiteralPath $env:FAKE_GH_LOG -ErrorAction SilentlyContinue
    $psi = New-Object Diagnostics.ProcessStartInfo
    $psi.FileName = 'powershell.exe'
    $psi.Arguments = "-NoProfile -ExecutionPolicy Bypass -File `"$script`" -Pr $Pr -Gh `"$ghCmd`" -TotalSeconds $Total"
    $psi.UseShellExecute = $false
    $psi.RedirectStandardOutput = $true
    $psi.RedirectStandardError = $true
    $watch = [Diagnostics.Stopwatch]::StartNew()
    $proc = [Diagnostics.Process]::Start($psi)
    $o = $proc.StandardOutput.ReadToEndAsync()
    $e = $proc.StandardError.ReadToEndAsync()
    if (-not $proc.WaitForExit(90000)) { Start-Process taskkill -ArgumentList '/PID', $proc.Id, '/T', '/F' -NoNewWindow -Wait }
    return @{ Code = $proc.ExitCode; Out = $o.Result; Err = $e.Result; Seconds = $watch.Elapsed.TotalSeconds }
}

try {
    $r = Invoke-Script 'tail'
    Check ($r.Code -eq 0) "a failed ci-ok exits 0 (got $($r.Code): $($r.Err))"
    Check ($r.Out -match 'ci-ok failure on c326758: failed: android-test > Run the tests') "the failed title is printed: $($r.Out)"
    Check ($r.Out -match 'FooTest > bar FAILED') 'the summary with its log tail is printed'
    Check ($r.Out -notmatch 'older run') 'the newest ci-ok run is the one read'
    Check ($r.Out -notmatch 'log run view|--log-failed') 'a summary with a tail names no gh run view'
    Check ((Get-Content -Raw $env:FAKE_GH_LOG) -match 'check_name=ci-ok') 'the ci-ok check run is asked for'

    $r = Invoke-Script 'old'
    Check ($r.Code -eq 0 -and $r.Out -match 'gh run view 49215866907 --repo mailcrane/mailcrane --log-failed') "an older summary gets the gh run view command: $($r.Out)"

    $r = Invoke-Script 'green'
    Check ($r.Code -eq 0 -and $r.Out.Trim() -eq 'ci-ok passed on c326758') "a green ci-ok prints the passed line: $($r.Out)"

    $r = Invoke-Script 'going'
    Check ($r.Code -eq 0 -and $r.Out -match 'ci-ok is in_progress on c326758') "a running ci-ok says so: $($r.Out)"

    $r = Invoke-Script 'ctl'
    Check ($r.Out -notmatch "[\x00-\x08\x0e-\x1a\x1c-\x1f]" -and $r.Out -notmatch [char]27) 'control characters are dropped'

    $r = Invoke-Script 'unknown-pr' 99999
    Check ($r.Code -eq 1 -and $r.Err -match 'pull request #99999 was not found') "an unknown PR exits 1 with a plain message: $($r.Code) $($r.Err)"

    $r = Invoke-Script 'rate-limit'
    Check ($r.Code -eq 3) "a rate-limited call exits 3 (got $($r.Code)): $($r.Out)"

    $r = Invoke-Script 'hang' 7 3
    Check ($r.Code -ne 0 -and $r.Seconds -lt 40) "a hung gh is stopped by the time limit (code $($r.Code), $([int]$r.Seconds) s)"
    Check ($r.Err -match 'stopped after 3 s') "the time limit says so: $($r.Err)"

    $r = Invoke-Script 'green'
    Start-Sleep -Milliseconds 500
    $left = @(Get-CimInstance Win32_Process -Filter "Name='powershell.exe'" | Where-Object { $_.CommandLine -match 'ci-failure: stopped after' })
    Check ($left.Count -eq 0) 'the watchdog ends with the script'
} finally {
    if (-not $env:KEEP) { Remove-Item -LiteralPath $dir -Recurse -Force -ErrorAction SilentlyContinue }
}
if ($failed -gt 0) { Write-Host "$failed check(s) failed"; exit 1 }
Write-Host 'ok'
exit 0
