<#
.SYNOPSIS
The shared setup of the qa/account.ps1 tests (#3092): a fake adb in a temp folder, a uiautomator dump of the setup
screen, and the Run, Check and CheckRun helpers. Dot-sourced by qa-account.test.ps1 and qa-account-grant.test.ps1;
it is not a test itself (its name has no .test.ps1), so the fleet runner never starts it on its own.

.DESCRIPTION
The fake adb logs every call to FAKE_LOG and answers: get-state, the emulator props (FAKE_PHONE makes it a phone),
the SDK level (FAKE_SDK, 34 by default, 'empty' for none), pm grant (FAKE_GRANT_FAIL refuses it), the keyboard
(FAKE_NO_IME), the focused window (FAKE_BACKGROUND puts another app in front) and the dump (FAKE_DUMP_FILE, or
dump.xml). Each file makes its own temp folder (qa-account-test-<pid>), so the two can run in parallel.
#>
$dir = Join-Path ([IO.Path]::GetTempPath()) "qa-account-test-$PID"
New-Item -ItemType Directory -Force $dir | Out-Null
$failed = 0
function Check([bool] $ok, [string] $what) {
    if ($ok) { Write-Output "ok   $what" } else { Write-Output "FAIL $what"; $script:failed++ }
}
function CheckRun($Run, [bool] $ok, [string] $what) {
    Check $ok $what
    if (-not $ok) { Write-Output "     exit $($Run.Code)"; Write-Output "     out: $($Run.Out)"; Write-Output "     log: $($Run.Log -join "`n          ")" }
}
# The setup screen as uiautomator writes it, every node with bounds; Server and Port twice, IMAP above SMTP.
# JMAP and "Password or API token" are the JMAP choice's chip and secret label (#3122); the IMAP flow never taps them.
$labels = [ordered]@{ 'Add account' = 100; 'Set up manually' = 200; 'Email address' = 300; 'Server' = 400; 'Port' = 500; 'Username' = 1000; 'Password' = 1100; 'Sign in' = 1200; 'Inbox' = 50; 'JMAP' = 1300; 'Password or API token' = 1400 }
$nodes = foreach ($k in $labels.Keys) { "<node text=`"$k`" bounds=`"[0,$($labels[$k])][200,$($labels[$k] + 40)]`" />" }
$nodes += '<node text="Server" bounds="[0,700][200,740]" />', '<node text="Port" bounds="[0,800][200,840]" />'
Set-Content -LiteralPath (Join-Path $dir 'dump.xml') -Encoding utf8 -Value ('<hierarchy>' + ($nodes -join '') + '</hierarchy>')
Set-Content -LiteralPath (Join-Path $dir 'adb.ps1') -Encoding utf8 -Value @'
$all = $args -join ' '
Add-Content -LiteralPath $env:FAKE_LOG -Value "adb $all"
$j = @($args | Select-Object -Skip 2) -join ' '
if ($j -eq 'get-state') { 'device' }
elseif ($j -eq 'shell getprop ro.kernel.qemu') { if ($env:FAKE_PHONE) { '' } else { '1' } }
elseif ($j -eq 'shell getprop ro.boot.qemu') { '' }
elseif ($j -eq 'shell getprop ro.build.version.sdk') { if ($env:FAKE_SDK -eq 'empty') { '' } elseif ($env:FAKE_SDK) { $env:FAKE_SDK } else { '34' } }
elseif ($j -like 'shell pm grant *') {
    # Stderr as Write-Error (#2970): the fake runs in process, so 2>&1 captures it as it does a real adb's stderr.
    if ($env:FAKE_GRANT_FAIL) { Write-Error "Exception occurred while executing 'grant':"; Write-Error 'java.lang.IllegalArgumentException: Unknown package: app.mailcrane.debug'; exit 255 }
}
elseif ($j -eq 'shell dumpsys input_method') { if (-not $env:FAKE_NO_IME) { '  mInputShown=true' } else { '  mInputShown=false' } }
elseif ($j -eq 'shell dumpsys window') { "  mCurrentFocus=Window{1a u0 $(if ($env:FAKE_BACKGROUND) { 'com.other/Main' } else { 'app.mailcrane.debug/app.mailcrane.MainActivity' })}" }
elseif ($j -eq 'exec-out uiautomator dump /dev/tty') { Get-Content -Raw -LiteralPath $(if ($env:FAKE_DUMP_FILE) { $env:FAKE_DUMP_FILE } else { Join-Path $env:FAKE_DIR 'dump.xml' }) }
exit 0
'@
Set-Content -LiteralPath (Join-Path $dir 'adb.cmd') -Encoding ascii -Value "@echo off`r`npowershell -NoProfile -NonInteractive -ExecutionPolicy Bypass -File `"%~dp0adb.ps1`" %*`r`nexit /b %ERRORLEVEL%"
# The helpers get the fake .ps1 itself (#2970): through the .cmd shim every adb call started a second powershell,
# about 1 s each. `& $adb` runs a script in process; the shim stays for a helper that starts adb as a process.
$env:QA_ADB = Join-Path $dir 'adb.ps1'
$env:QA_SETTLE_MS = '0'
$env:QA_FLOW_POLL_MS = '20'
$env:QA_FLOW_CLEAR_MS = '20'
$env:FAKE_DIR = $dir
$script:n = 0
function Run([string[]] $A, [hashtable] $EnvVars = @{}) {
    $script:n++
    $env:FAKE_LOG = Join-Path $dir "log$($script:n).txt"
    Set-Content -LiteralPath $env:FAKE_LOG -Value ''
    foreach ($k in 'FAKE_PHONE', 'FAKE_BACKGROUND', 'FAKE_DUMP_FILE', 'FAKE_NO_IME', 'FAKE_SDK', 'FAKE_GRANT_FAIL') { Remove-Item "Env:$k" -ErrorAction SilentlyContinue }
    foreach ($k in $EnvVars.Keys) { Set-Item "Env:$k" $EnvVars[$k] }
    $script = if ($EnvVars.ContainsKey('ACCOUNT_SCRIPT')) { $EnvVars['ACCOUNT_SCRIPT'] } else { Join-Path $PSScriptRoot 'qa/account.ps1' }
    $out = & powershell -NoProfile -NonInteractive -ExecutionPolicy Bypass -File $script @A 2>&1
    $code = $LASTEXITCODE
    return [pscustomobject]@{ Code = $code; Out = (@($out) -join "`n"); Log = @(Get-Content -LiteralPath $env:FAKE_LOG | Where-Object { $_ }) }
}
$S = '127.0.0.1:5557'
function Complete-QaAccountTest {
    Remove-Item -LiteralPath $dir -Recurse -Force -ErrorAction SilentlyContinue
    if ($script:failed -gt 0) { Write-Output "$($script:failed) check(s) failed"; exit 1 }
    Write-Output 'all checks passed'
    exit 0
}
