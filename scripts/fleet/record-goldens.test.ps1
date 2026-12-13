<#
.SYNOPSIS
Tests record-goldens.ps1 (#2090, rule 127): it dispatches the run, finds the new run's id, gives every gh call
a timeout and ends non-zero on a hang. A fake gh stands in; the old one-call chain is shown to hang.

.EXAMPLE
scripts/fleet/record-goldens.test.ps1
Prints "ok" and exits 0, or the failed checks and exits 1.
#>
$script = Join-Path $PSScriptRoot 'record-goldens.ps1'
$dir = Join-Path ([IO.Path]::GetTempPath()) "record-goldens-test-$PID"
New-Item -ItemType Directory -Force $dir | Out-Null
$failed = 0
function Check([bool] $Ok, [string] $What) {
    if (-not $Ok) { Write-Host "FAIL: $What" -ForegroundColor Red; $script:failed++ }
}

# The fake gh: a .cmd that runs a PowerShell script. FAKE_GH_MODE: ok | hang-dispatch | hang-list | no-new |
# fail-dispatch. A dispatch writes a flag file; the run list shows run 111, and 222 too once the flag exists.
$fake = Join-Path $dir 'fake-gh.ps1'
$fakeLines = @(
    '$a = "$args"',
    'Add-Content -LiteralPath $env:FAKE_GH_LOG -Value $a',
    '$flag = $env:FAKE_GH_LOG + ".dispatched"',
    '$mode = $env:FAKE_GH_MODE',
    'if ($a -match "^pr view") { ''{"headRefName":"feat-x"}''; exit 0 }',
    'if ($a -match "^workflow run") {',
    '    if ($mode -eq "hang-dispatch") { Start-Sleep -Seconds 120 }',
    '    if ($mode -eq "fail-dispatch") { [Console]::Error.WriteLine("HTTP 422: nope"); exit 1 }',
    '    Set-Content -LiteralPath $flag -Value 1',
    '    exit 0',
    '}',
    'if ($a -match "^run list") {',
    '    if ($mode -eq "hang-list" -and (Test-Path -LiteralPath $flag)) { Start-Sleep -Seconds 120 }',
    '    if ((Test-Path -LiteralPath $flag) -and $mode -ne "no-new") { ''[{"databaseId":222,"url":"https://example/runs/222"},{"databaseId":111,"url":"https://example/runs/111"}]'' }',
    '    else { ''[{"databaseId":111,"url":"https://example/runs/111"}]'' }',
    '    exit 0',
    '}',
    'exit 0'
)
[IO.File]::WriteAllText($fake, ($fakeLines -join "`r`n") + "`r`n", (New-Object Text.UTF8Encoding $false))
$ghCmd = Join-Path $dir 'fake-gh.cmd'
[IO.File]::WriteAllText($ghCmd, "@powershell.exe -NoProfile -ExecutionPolicy Bypass -File `"$fake`" %*`r`n", (New-Object Text.ASCIIEncoding))
$env:FAKE_GH_LOG = Join-Path $dir 'gh.log'

function Invoke-Script([string] $Mode, [string[]] $Extra) {
    $env:FAKE_GH_MODE = $Mode
    Remove-Item -LiteralPath $env:FAKE_GH_LOG, "$($env:FAKE_GH_LOG).dispatched" -ErrorAction SilentlyContinue
    $psi = New-Object Diagnostics.ProcessStartInfo
    $psi.FileName = 'powershell.exe'
    $psi.Arguments = "-NoProfile -ExecutionPolicy Bypass -File `"$script`" -Gh `"$ghCmd`" -PollSeconds 1 $($Extra -join ' ')"
    $psi.UseShellExecute = $false
    $psi.RedirectStandardOutput = $true
    $psi.RedirectStandardError = $true
    $watch = [Diagnostics.Stopwatch]::StartNew()
    $proc = [Diagnostics.Process]::Start($psi)
    $out = $proc.StandardOutput.ReadToEndAsync()
    $err = $proc.StandardError.ReadToEndAsync()
    $ended = $proc.WaitForExit(60000)
    if (-not $ended) { $null = & taskkill.exe /PID $proc.Id /T /F 2>&1 }
    $code = if ($ended) { $proc.ExitCode } else { -1 }
    [pscustomobject]@{ Ended = $ended; Code = $code; Out = $out.Result; Err = $err.Result; Secs = $watch.Elapsed.TotalSeconds }
}

try {
    $r = Invoke-Script 'ok' @('-Branch', 'feat-x')
    Check ($r.Code -eq 0 -and $r.Out -match 'run 222 https://example/runs/222') "ok: exit 0, prints the new run id (got $($r.Code): $($r.Out) $($r.Err))"
    $log = Get-Content -Raw -LiteralPath $env:FAKE_GH_LOG
    Check ($log -match 'workflow run record-goldens\.yml --repo mailcrane/mailcrane --ref feat-x') "ok: dispatches on the branch (log: $log)"

    $r = Invoke-Script 'ok' @('-Pr', '77')
    Check ($r.Code -eq 0 -and $r.Out -match 'run 222' -and (Get-Content -Raw -LiteralPath $env:FAKE_GH_LOG) -match '--ref feat-x') "-Pr: reads the head branch, then dispatches (got $($r.Code): $($r.Out) $($r.Err))"

    $r = Invoke-Script 'ok' @()
    Check ($r.Code -eq 1 -and $r.Err -match 'give -Pr') "no -Pr or -Branch: exit 1 with a message (got $($r.Code): $($r.Err))"
    $r = Invoke-Script 'ok' @('-Branch', 'main')
    Check ($r.Code -eq 1 -and $r.Err -match 'main') "main: refused (got $($r.Code): $($r.Err))"

    $r = Invoke-Script 'fail-dispatch' @('-Branch', 'feat-x')
    Check ($r.Code -eq 1 -and $r.Err -match 'dispatching the workflow failed' -and $r.Err -match 'HTTP 422') "a failing dispatch: exit 1 with gh's error (got $($r.Code): $($r.Err))"

    $r = Invoke-Script 'hang-dispatch' @('-Branch', 'feat-x', '-CallTimeoutSeconds', '3')
    Check ($r.Ended -and $r.Code -eq 2 -and $r.Err -match 'dispatching the workflow timed out after 3 s' -and $r.Err -match 'look at the run list') "a hung dispatch: exit 2 after the call timeout, with a clear message (ended $($r.Ended), $($r.Code), $($r.Secs) s: $($r.Err))"
    Check ($r.Secs -lt 40) "a hung dispatch returns within the timeout, not after gh's 120 s (took $($r.Secs) s)"

    $r = Invoke-Script 'hang-list' @('-Branch', 'feat-x', '-CallTimeoutSeconds', '3')
    Check ($r.Ended -and $r.Code -eq 2 -and $r.Err -match 'listing the runs timed out after 3 s') "a hung run list: exit 2 (ended $($r.Ended), $($r.Code): $($r.Err))"

    $r = Invoke-Script 'no-new' @('-Branch', 'feat-x', '-DeadlineSeconds', '3')
    Check ($r.Ended -and $r.Code -eq 2 -and $r.Err -match 'no new record-goldens\.yml run appeared for feat-x within 3 s') "no new run before the deadline: exit 2 (ended $($r.Ended), $($r.Code): $($r.Err))"

    # The old chain (what stalled dev1): one blocking call, no timeout. With a gh that hangs it never returns.
    $env:FAKE_GH_MODE = 'hang-dispatch'
    $chainArgs = '/c ""' + $ghCmd + '" workflow run record-goldens.yml --ref feat-x && ping -n 6 127.0.0.1 >nul & "' + $ghCmd + '" run list"'
    $chain = Start-Process -FilePath cmd.exe -ArgumentList $chainArgs -PassThru -WindowStyle Hidden
    $returned = $chain.WaitForExit(8000)
    if (-not $returned) { $null = & taskkill.exe /PID $chain.Id /T /F 2>&1 }
    Check (-not $returned) 'the plain chain with a hanging gh does not return within 8 s (the failure the script prevents)'
} finally {
    Remove-Item Env:FAKE_GH_LOG, Env:FAKE_GH_MODE -ErrorAction SilentlyContinue
    Remove-Item -Recurse -Force $dir -ErrorAction SilentlyContinue
}
if ($failed -gt 0) { Write-Host "$failed check(s) failed"; exit 1 }
Write-Host 'ok'
exit 0
