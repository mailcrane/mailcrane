<#
.SYNOPSIS
Tests qa/account.ps1 and qa-flow.ps1's tap-text against a fake adb whose uiautomator dump is a fixture (#722).

.DESCRIPTION
Checks that account.ps1 refuses a non-emulator before any other adb call, takes the details from
docs/dev-mail.md, taps the centre of each label's bounds (first or last for the doubled IMAP and SMTP fields),
types the account and the password, never prints the password, and fails with qa-flow's clear line when a
label never shows. qa-account-grant.test.ps1 covers the POST_NOTIFICATIONS grant (#3092), qa-flow.test.ps1 the
step parsing; the shared fakes are in qa-account.fakes.ps1.

.EXAMPLE
scripts/fleet/qa-account.test.ps1
Prints one line per check and exits 0, or 1 when any check failed.
#>
. (Join-Path $PSScriptRoot 'qa-account.fakes.ps1')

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

Complete-QaAccountTest
