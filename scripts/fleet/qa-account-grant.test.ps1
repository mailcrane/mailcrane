<#
.SYNOPSIS
Tests qa/account.ps1's POST_NOTIFICATIONS grant (#3092) against the fake adb of qa-account.fakes.ps1.

.DESCRIPTION
On SDK 33 and up account.ps1 grants POST_NOTIFICATIONS to the debug package once, silently, before monkey; below
33, on an unreadable SDK and on a refused device it grants nothing; a failed grant prints one line and the flow goes
on, still without the password. Split from qa-account.test.ps1 so each file stays inside the runner's per-file limit.

.EXAMPLE
scripts/fleet/qa-account-grant.test.ps1
Prints one line per check and exits 0, or 1 when any check failed.
#>
. (Join-Path $PSScriptRoot 'qa-account.fakes.ps1')
# POST_NOTIFICATIONS (#3092): granted on SDK 33 and up, once, with exactly this package and permission, before monkey.
# The grant comes before the flow, so every run here ends the flow at its first tap (an empty screen, 1 s) to stay
# quick; qa-account.test.ps1 runs the full flow, on SDK 34 (the fake's default).
$grant = "adb -s $S shell pm grant app.mailcrane.debug android.permission.POST_NOTIFICATIONS"
function Get-Grants($Run) { @($Run.Log | Where-Object { $_ -match 'pm grant' }) }
Set-Content -LiteralPath (Join-Path $dir 'empty.xml') -Value '<hierarchy></hierarchy>'
$quick = @{ FAKE_DUMP_FILE = (Join-Path $dir 'empty.xml') }
function Run-Quick([hashtable] $More) { $e = $quick.Clone(); foreach ($k in $More.Keys) { $e[$k] = $More[$k] }; Run @('-Serial', $S, '-LaunchSeconds', '1') $e }
$r = Run-Quick @{}
$g = @(Get-Grants $r)
CheckRun $r ($g.Count -eq 1 -and $g[0] -ceq $grant -and $r.Out -notmatch 'POST_NOTIFICATIONS') 'SDK 34: POST_NOTIFICATIONS is granted once to the debug package, silently, with the app already up'
$r = Run-Quick @{ FAKE_BACKGROUND = '1'; FAKE_SDK = '33' }
$gi = [array]::IndexOf($r.Log, $grant)
$mi = @(0..($r.Log.Count - 1) | Where-Object { $r.Log[$_] -match 'monkey -p' }) | Select-Object -First 1
CheckRun $r ($gi -ge 0 -and $null -ne $mi -and $gi -lt $mi -and @(Get-Grants $r).Count -eq 1) "SDK 33: the grant comes before monkey (grant at $gi, monkey at $mi)"
$r = Run-Quick @{ FAKE_SDK = '32' }
CheckRun $r (($r.Log -join "`n") -match 'getprop ro\.build\.version\.sdk' -and @(Get-Grants $r).Count -eq 0 -and $r.Out -notmatch 'POST_NOTIFICATIONS|SDK') 'SDK 32: nothing is granted and nothing printed'
$r = Run-Quick @{ FAKE_SDK = '30' }
CheckRun $r (@(Get-Grants $r).Count -eq 0) 'SDK 30: nothing is granted'
$r = Run-Quick @{ FAKE_SDK = 'empty' }
CheckRun $r (@(Get-Grants $r).Count -eq 0 -and @($r.Out -split "`n" | Where-Object { $_ -match 'could not read the SDK' }).Count -eq 1) 'an empty SDK prop skips the grant with one line'
$r = Run-Quick @{ FAKE_SDK = 'x34' }
CheckRun $r (@(Get-Grants $r).Count -eq 0 -and $r.Out -match 'could not read the SDK') 'an SDK prop that is not a number skips the grant'
$r = Run @('-Serial', $S) @{ FAKE_PHONE = '1' }
CheckRun $r ($r.Code -eq 2 -and @(Get-Grants $r).Count -eq 0 -and ($r.Log -join "`n") -notmatch 'ro\.build\.version\.sdk') 'a non-emulator is refused before the SDK read and the grant'
$r = Run-Quick @{ FAKE_GRANT_FAIL = '1' }
$lines = @($r.Out -split "`n" | Where-Object { $_ -match 'POST_NOTIFICATIONS' })
CheckRun $r ($lines.Count -eq 1 -and $lines[0] -match '^qa/account: could not grant POST_NOTIFICATIONS: .*Unknown package' -and $r.Out -match "no node with the text 'Add account'") 'a failed grant prints one line with its output and the flow goes on (to its first tap)'
Check ($r.Out -cnotmatch 'password') 'the password is still not printed when the grant fails'

Complete-QaAccountTest
