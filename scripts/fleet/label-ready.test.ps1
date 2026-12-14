<#
.SYNOPSIS
Tests label-ready.ps1 (#1076, #1289): the label is added with gh, and a gh failure exits 1 with the
script's own message (Write-Error under Stop would end the script before its exit).

.EXAMPLE
scripts/fleet/label-ready.test.ps1
Prints "ok" and exits 0, or the failed checks and exits 1.
#>
$script = Join-Path $PSScriptRoot 'label-ready.ps1'
$dir = Join-Path ([IO.Path]::GetTempPath()) "label-ready-test-$PID"
New-Item -ItemType Directory -Force $dir | Out-Null
$failed = 0
function Check([bool] $Ok, [string] $What) {
    if (-not $Ok) { Write-Host "FAIL: $What" -ForegroundColor Red; $script:failed++ }
}

# A fake gh first on PATH: records its arguments, then exits as FAKE_GH_EXIT says.
$bin = Join-Path $dir 'bin'
New-Item -ItemType Directory -Force $bin | Out-Null
[IO.File]::WriteAllText((Join-Path $bin 'gh.cmd'), "@echo %* > `"%FAKE_GH_LOG%`"`r`n@if not `"%FAKE_GH_EXIT%`"==`"0`" echo gh: boom 1>&2`r`n@exit /b %FAKE_GH_EXIT%`r`n", (New-Object Text.ASCIIEncoding))
$savedPath = $env:PATH
$env:PATH = "$bin;$env:PATH"
$env:FAKE_GH_LOG = Join-Path $dir 'gh.txt'
function Invoke-Label([int] $GhExit) {
    $env:FAKE_GH_EXIT = "$GhExit"
    Remove-Item -LiteralPath $env:FAKE_GH_LOG -ErrorAction SilentlyContinue
    $psi = New-Object Diagnostics.ProcessStartInfo
    $psi.FileName = 'powershell.exe'
    $psi.Arguments = "-NoProfile -ExecutionPolicy Bypass -File `"$script`" 1289"
    $psi.UseShellExecute = $false
    $psi.RedirectStandardOutput = $true
    $psi.RedirectStandardError = $true
    $proc = [Diagnostics.Process]::Start($psi)
    $stdout = $proc.StandardOutput.ReadToEnd()
    $stderr = $proc.StandardError.ReadToEnd()
    $proc.WaitForExit()
    [pscustomobject]@{ Code = $proc.ExitCode; Out = $stdout; Err = $stderr }
}
try {
    $r = Invoke-Label 0
    Check ($r.Code -eq 0 -and $r.Out -match 'label-ready: #1289 is agent-ready') "gh ok: exit 0 and the message (got $($r.Code)):`n$($r.Out)$($r.Err)"
    Check ((Get-Content -Raw -LiteralPath $env:FAKE_GH_LOG) -match 'issue edit 1289 .*--add-label agent-ready') 'gh is asked to add agent-ready'

    $r = Invoke-Label 4
    Check ($r.Code -eq 1) "gh fails: the script exits 1, not PowerShell's own code (got $($r.Code))"
    Check ($r.Err -match "label-ready: couldn't add agent-ready to #1289 \(gh failed; the gh-call line above has the status\)") "gh fails: the script's own message is on stderr (got '$($r.Err)')"
    Check ($r.Err -notmatch 'Write-Error|At line:|CategoryInfo') "gh fails: no PowerShell error record is printed (got '$($r.Err)')"
} finally {
    $env:PATH = $savedPath
    Remove-Item Env:FAKE_GH_LOG, Env:FAKE_GH_EXIT -ErrorAction SilentlyContinue
    Remove-Item -Recurse -Force -LiteralPath $dir -ErrorAction SilentlyContinue
}
if ($failed -gt 0) { exit 1 }
Write-Host 'ok'
exit 0