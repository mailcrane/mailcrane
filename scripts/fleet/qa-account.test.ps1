<#
.SYNOPSIS
Tests qa/account.ps1 and qa-flow.ps1's tap-text against a fake adb whose uiautomator dump is a fixture (#722).

.DESCRIPTION
Checks that account.ps1 refuses a non-emulator before any other adb call, takes the details from
docs/dev-mail.md, taps the centre of each label's bounds (first or last for the doubled IMAP and SMTP fields),
types the account and the password, never prints the password, and fails with qa-flow's clear line when a
label never shows. qa-flow.test.ps1 covers the step parsing.

.EXAMPLE
scripts/fleet/qa-account.test.ps1
Prints one line per check and exits 0, or 1 when any check failed.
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
$labels = [ordered]@{ 'Add account' = 100; 'Set up manually' = 200; 'Email address' = 300; 'Server' = 400; 'Port' = 500; 'Username' = 1000; 'Password' = 1100; 'Sign in' = 1200; 'Inbox' = 50 }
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
elseif ($j -eq 'shell dumpsys input_method') { if (-not $env:FAKE_NO_IME) { '  mInputShown=true' } else { '  mInputShown=false' } }
elseif ($j -eq 'shell dumpsys window') { "  mCurrentFocus=Window{1a u0 $(if ($env:FAKE_BACKGROUND) { 'com.other/Main' } else { 'app.mailcrane.debug/app.mailcrane.MainActivity' })}" }
elseif ($j -eq 'exec-out uiautomator dump /dev/tty') { Get-Content -Raw -LiteralPath $(if ($env:FAKE_DUMP_FILE) { $env:FAKE_DUMP_FILE } else { Join-Path $env:FAKE_DIR 'dump.xml' }) }
exit 0
'@
Set-Content -LiteralPath (Join-Path $dir 'adb.cmd') -Encoding ascii -Value "@echo off`r`npowershell -NoProfile -NonInteractive -ExecutionPolicy Bypass -File `"%~dp0adb.ps1`" %*`r`nexit /b %ERRORLEVEL%"
# The fake is the .ps1 itself (#2969): a .cmd shim started a powershell for every adb call, about 1 s each, and the helper runs `& $adb`, which runs a script in process.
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
    foreach ($k in 'FAKE_PHONE', 'FAKE_BACKGROUND', 'FAKE_DUMP_FILE', 'FAKE_NO_IME') { Remove-Item "Env:$k" -ErrorAction SilentlyContinue }
    foreach ($k in $EnvVars.Keys) { Set-Item "Env:$k" $EnvVars[$k] }
    $out = & powershell -NoProfile -NonInteractive -ExecutionPolicy Bypass -File (Join-Path $PSScriptRoot 'qa/account.ps1') @A 2>&1
    $code = $LASTEXITCODE
    return [pscustomobject]@{ Code = $code; Out = (@($out) -join "`n"); Log = @(Get-Content -LiteralPath $env:FAKE_LOG | Where-Object { $_ }) }
}
$S = '127.0.0.1:5557'

$r = Run @('-Serial', $S)
CheckRun $r ($r.Code -eq 0 -and $r.Out -match 'test@example.org added') "account.ps1 adds the account (exit $($r.Code))"
$taps = @($r.Log | Where-Object { $_ -match 'input tap' } | ForEach-Object { ($_ -replace '^.*input tap ', '').Trim() })
Check (($taps -join '|') -eq '100 120|100 220|100 320|100 420|100 520|100 720|100 820|100 1020|100 1120|100 1220') "it taps each label's centre, IMAP fields first, SMTP last (got $($taps -join '|'))"
$typed = @($r.Log | Where-Object { $_ -match 'input text' } | ForEach-Object { ($_ -replace '^.*input text ', '').Trim() })
Check (($typed -join '|') -eq 'test@example.org|127.0.0.1|1993|127.0.0.1|1465|test@example.org|password') "it types the email, IMAP and SMTP host and SSL/TLS port from docs/dev-mail.md, the user name and the password (got $($typed -join '|'))"
Check ($r.Out -cnotmatch 'password') 'the password is not printed (text-env names only the variable)'

$r = Run @('-Serial', $S, '-Account', 'test2')
CheckRun $r ($r.Code -eq 0 -and ($r.Log -join "`n") -match 'input text test2@example.org') 'test2 adds the second account'

$r = Run @('-Serial', $S) @{ FAKE_PHONE = '1' }
$calls = @($r.Log | Where-Object { $_ -match '^adb ' })
CheckRun $r ($r.Code -eq 2 -and $r.Out -match 'not an emulator' -and @($calls | Where-Object { $_ -notmatch 'get-state$|getprop ro\.(kernel|boot)\.qemu$' }).Count -eq 0) 'a non-emulator is refused after the state and qemu checks only'

$r = Run @('-Serial', $S, '-LaunchSeconds', '1') @{ FAKE_BACKGROUND = '1' }
CheckRun $r ($r.Code -eq 1 -and ($r.Log -join "`n") -match 'monkey -p app.mailcrane.debug' -and $r.Out -match 'did not come to the foreground') 'a background app is started with monkey, only the debug package; if it still is not up it fails'

# The debug-build dialog (#2211): tapped when it shows, skipped when it doesn't; the keyboard is hidden before fields.
$withDialog = (Get-Content -Raw (Join-Path $dir 'dump.xml')) -replace '</hierarchy>', '<node text="I understand" bounds="[0,1500][200,1540]" /></hierarchy>'
Set-Content -LiteralPath (Join-Path $dir 'dialog.xml') -Value $withDialog
$r = Run @('-Serial', $S) @{ FAKE_DUMP_FILE = (Join-Path $dir 'dialog.xml') }
CheckRun $r ($r.Code -eq 0 -and ($r.Log -join "`n") -match 'input tap 100 1520') 'the I understand dialog is tapped when it shows'
$r = Run @('-Serial', $S)
CheckRun $r ($r.Code -eq 0 -and ($r.Log -join "`n") -notmatch 'input tap 100 1520') 'without the dialog the flow goes on'
$keys = @($r.Log | Where-Object { $_ -match 'input keyevent' })
$hides = @($keys | Where-Object { $_ -match 'keyevent KEYCODE_BACK$' })
Check ($hides.Count -eq 7) "the keyboard is hidden (BACK, as the keyboard shows) after each of the 7 typed values (got $($hides.Count))"
$ix = @(0..($r.Log.Count - 1) | Where-Object { $r.Log[$_] -match 'keyevent KEYCODE_BACK$' })
Check ($r.Log[$ix[0] - 2] -match 'input text test@example.org' -and $r.Log[$ix[0] - 1] -match 'dumpsys input_method' -and $r.Log[$ix[0] + 1] -match 'exec-out uiautomator') 'BACK comes after typing and the keyboard check, before the next tap-text'
$r = Run @('-Serial', $S) @{ FAKE_NO_IME = '1' }
CheckRun $r ($r.Code -eq 0 -and ($r.Log -join "`n") -notmatch 'KEYCODE_BACK') 'with no keyboard showing, BACK is never sent'

$noInbox = (Get-Content -Raw (Join-Path $dir 'dump.xml')) -replace '<node text="Sign in"[^>]*/>', ''
Set-Content -LiteralPath (Join-Path $dir 'nosignin.xml') -Value $noInbox
$r = Run @('-Serial', $S) @{ FAKE_DUMP_FILE = (Join-Path $dir 'nosignin.xml') }
CheckRun $r ($r.Code -eq 1 -and $r.Out -match "no node with the text 'Sign in' to tap") 'a label that never shows fails with the clear line'

Remove-Item -LiteralPath $dir -Recurse -Force -ErrorAction SilentlyContinue
if ($failed -gt 0) { Write-Output "$failed check(s) failed"; exit 1 }
Write-Output 'all checks passed'
exit 0
