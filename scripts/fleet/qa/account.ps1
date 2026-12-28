<#
.SYNOPSIS
Adds the dev-mail test account to the debug app on an emulator, through the real setup screens (#722).

.DESCRIPTION
    scripts/fleet/qa/account.ps1 [-Serial <adb serial>] [-Config <emulators.json>] [-Account test|test2|jmap] [-LaunchSeconds 30]

After the emulator check (refused with exit 2 on anything that isn't an emulator, before any other adb call),
grants app.mailcrane.debug POST_NOTIFICATIONS when the device's ro.build.version.sdk is 33 or higher (#3092): from
Android 13 it is a runtime permission that `pm clear` (qa/clear-data.ps1) revokes, and its system dialog would cover
the first screen. Only that dialog is skipped; the app's own first-run screens stay as a user sees them. Below 33
nothing is granted and nothing printed; an SDK that can't be read (an emulator still booting) skips the grant with
one line, and a grant that fails prints one line with adb's output and the flow goes on. Then it
makes sure app.mailcrane.debug is in the foreground (it starts it when it isn't), then drives Welcome ->
Add account (and the debug-build dialog's "I understand", when the build shows it) -> Set up manually -> the IMAP, SMTP and login fields -> Sign in with qa-flow.ps1's tap-text,
clear and text-env steps, and waits for the Inbox. The launch waits up to -LaunchSeconds (default 30) for the app's focus and then for its
first screen (the splash may show meanwhile); the keyboard is hidden (BACK, only while it shows) before each field is tapped,
so the fields below it stay reachable.

The account details are read from the table in docs/dev-mail.md (email and user name, password, the IMAP and
SMTP host and SSL/TLS port), so the doc stays the one place that has them. -Account jmap (#3122) adds the JMAP
account instead: it reads the rows of the table under "## The JMAP account" only (email and user name, password,
the Server's session URL), chooses JMAP in manual setup, and fills Email address, Server, Username and "Password or
API token"; a doc without that section, or without one of its rows, exits 1 naming what is missing. `cargo xtask dev-mail` must be
running (it forwards the ports and serves the account; the emulator must trust its CA). The password goes to
the flow only as the environment variable QA_ACCOUNT_PASSWORD, read by text-env: it is never in the flow file
and never printed. Exits 0 when the Inbox showed, 1 when a step failed (qa-flow's line says which), 2 when
refused. Written without a device at hand: QA proves it on vm1 (the first run may need its tap order
adjusted to the screens).
#>
param([string] $Serial, [string] $Config, [ValidateSet('test', 'test2', 'jmap')] [string] $Account = 'test', [ValidateRange(1, 300)] [int] $LaunchSeconds = 30)
$ErrorActionPreference = 'Stop'
$QaName = 'qa/account'
. (Join-Path $PSScriptRoot 'common.ps1')
$Serial = Resolve-QaDevice $Serial $Config

# The details, from the table in docs/dev-mail.md: a row's backticked values, in order.
$doc = Join-Path $PSScriptRoot '..\..\..\docs\dev-mail.md'
if (-not (Test-Path -LiteralPath $doc)) { Write-Output "qa/account: $doc is missing"; exit 1 }
$docLines = @(Get-Content -LiteralPath $doc)
$where = 'docs/dev-mail.md'
if ($Account -eq 'jmap') {
    # The JMAP table only (#3122): the IMAP table above it has an "Email and user name" row too.
    $start = @(0..($docLines.Count - 1) | Where-Object { $docLines[$_] -match '^## The JMAP account\s*$' }) | Select-Object -First 1
    if ($null -eq $start) { Write-Output "qa/account: no '## The JMAP account' section in docs/dev-mail.md"; exit 1 }
    $section = @($docLines | Select-Object -Skip ($start + 1))
    $end = @(0..($section.Count - 1) | Where-Object { $section[$_] -match '^## ' }) | Select-Object -First 1
    $docLines = if ($null -ne $end) { @($section | Select-Object -First $end) } else { $section }
    $where = "docs/dev-mail.md's JMAP account section"
}
function Get-Row([string] $Label) {
    $line = @($docLines | Where-Object { $_ -match ('^\|\s*' + [regex]::Escape($Label)) }) | Select-Object -First 1
    if (-not $line) { Write-Output "qa/account: no '$Label' row in $where"; exit 1 }
    return , @([regex]::Matches($line, '`([^`]+)`') | ForEach-Object { $_.Groups[1].Value })
}
$mail = @((Get-Row 'Email and user name'))
$email = $mail | Where-Object { $_ -match "^$Account@" } | Select-Object -First 1
$password = @((Get-Row 'Password'))[0]
if ($Account -eq 'jmap') {
    # Only the backticked session URL: the cell's note in brackets after it is not typed.
    $server = @((Get-Row 'Server'))[0]
    if (-not $email -or -not $password -or -not $server) { Write-Output "qa/account: could not read the account from $where"; exit 1 }
    $values = @(@{ N = 'email'; V = $email }, @{ N = 'password'; V = $password })
}
else {
    $imap = @((Get-Row 'IMAP server'))
    $smtp = @((Get-Row 'SMTP server'))
    if (-not $email -or -not $password -or $imap.Count -lt 2 -or $smtp.Count -lt 2) { Write-Output 'qa/account: could not read the account from docs/dev-mail.md'; exit 1 }
    $imapHost = $imap[0]; $imapPort = $imap[1]; $smtpHost = $smtp[0]; $smtpPort = $smtp[1]
    $values = @(@{ N = 'email'; V = $email }, @{ N = 'password'; V = $password }, @{ N = 'IMAP server'; V = $imapHost }, @{ N = 'IMAP port'; V = $imapPort }, @{ N = 'SMTP server'; V = $smtpHost }, @{ N = 'SMTP port'; V = $smtpPort })
}
# qa-flow's text step takes only these characters: a row that holds others is named here, not left to a parse error.
foreach ($v in $values) {
    if ($v.V -notmatch '^[A-Za-z0-9@._-]+$') { Write-Output "qa/account: the $($v.N) in $where holds characters the text step cannot type"; exit 1 }
}
# The session URL also has the : and / that qa-flow's text takes (#3122); nothing else.
if ($Account -eq 'jmap' -and $server -notmatch '^[A-Za-z0-9@._:/-]+$') { Write-Output "qa/account: the Server in $where holds characters the text step cannot type"; exit 1 }

# POST_NOTIFICATIONS (#3092): the package and the permission are literals, so nothing from outside picks what is
# granted. It runs even when the app is already up: granting a granted permission changes nothing.
$sdk = "$((Invoke-Adb $Serial @('shell', 'getprop', 'ro.build.version.sdk')).Out)".Trim()
if ($sdk -notmatch '^\d{1,4}$') {
    Write-Output "qa/account: could not read the SDK level of $Serial ('$sdk'), so POST_NOTIFICATIONS was not granted"
}
elseif ([int]$sdk -ge 33) {
    $g = Invoke-Adb $Serial @('shell', 'pm', 'grant', $QaPackage, 'android.permission.POST_NOTIFICATIONS') -KeepErr
    if ($g.Code -ne 0 -or $g.Out -match 'Exception|Unknown package') {
        Write-Output "qa/account: could not grant POST_NOTIFICATIONS: $((@($g.Out -split "`n") | ForEach-Object { $_.Trim() } | Where-Object { $_ }) -join ' ')"
    }
}

if (-not (Test-Foreground $Serial)) {
    # monkey's launcher intent starts the debug app's own launcher activity; nothing else is named.
    $null = Invoke-Adb $Serial @('shell', 'monkey', '-p', $QaPackage, '-c', 'android.intent.category.LAUNCHER', '1')
    $ms = if ($env:QA_SETTLE_MS -match '^\d+$') { [int]$env:QA_SETTLE_MS } else { 2000 }
    $deadline = [DateTime]::UtcNow.AddSeconds($LaunchSeconds)
    do { Start-Sleep -Milliseconds $ms } while (-not (Test-Foreground $Serial) -and [DateTime]::UtcNow -lt $deadline)
    if (-not (Test-Foreground $Serial)) { Write-Output "qa/account: $QaPackage did not come to the foreground on $Serial"; exit 1 }
}

# Each field: tap its label, empty it, type. "Server" and "Port" show twice (IMAP above SMTP), so the SMTP
# ones are the last on screen.
# The first tap waits for the app's first screen (up to LaunchSeconds); the debug-build dialog is optional; hide-keyboard
# hides the keyboard (BACK, only while it shows) so the next label is on screen.
$flow = if ($Account -eq 'jmap') {
    # JMAP (#3122): one Server field, the session URL; the secret field's label is "Password or API token".
    @"
tap-text "Add account" $LaunchSeconds
tap-text-if "I understand" 5
tap-text "Set up manually" 20
tap-text "JMAP" 20
tap-text "Email address" 20
clear
text $email
hide-keyboard
tap-text "Server" 20
clear
text $server
hide-keyboard
tap-text "Username" 20
clear
text $email
hide-keyboard
tap-text "Password or API token" 20
text-env QA_ACCOUNT_PASSWORD
hide-keyboard
tap-text "Sign in" 20
wait-text "Inbox" 60
"@
}
else {
    @"
tap-text "Add account" $LaunchSeconds
tap-text-if "I understand" 5
tap-text "Set up manually" 20
tap-text "Email address" 20
clear
text $email
hide-keyboard
tap-text "Server" 20 first
clear
text $imapHost
hide-keyboard
tap-text "Port" 20 first
clear
text $imapPort
hide-keyboard
tap-text "Server" 20 last
clear
text $smtpHost
hide-keyboard
tap-text "Port" 20 last
clear
text $smtpPort
hide-keyboard
tap-text "Username" 20
clear
text $email
hide-keyboard
tap-text "Password" 20
text-env QA_ACCOUNT_PASSWORD
hide-keyboard
tap-text "Sign in" 20
wait-text "Inbox" 60
"@
}
$tmp = Join-Path ([IO.Path]::GetTempPath()) "qa-account-$PID.flow"
Set-Content -LiteralPath $tmp -Encoding ascii -Value $flow
$env:QA_ACCOUNT_PASSWORD = $password
$oldFlowAdb = $env:QA_FLOW_ADB
$env:QA_FLOW_ADB = $adbExe
$ErrorActionPreference = 'Continue'   # stderr of the child must not become a terminating error
try {
    $out = & powershell -NoProfile -NonInteractive -ExecutionPolicy Bypass -File (Join-Path $PSScriptRoot '..\qa-flow.ps1') -Flow $tmp -Serial $Serial 2>&1
    $code = $LASTEXITCODE
}
finally {
    Remove-Item -LiteralPath $tmp -Force -ErrorAction SilentlyContinue
    Remove-Item Env:QA_ACCOUNT_PASSWORD -ErrorAction SilentlyContinue
    if ($null -eq $oldFlowAdb) { Remove-Item Env:QA_FLOW_ADB -ErrorAction SilentlyContinue } else { $env:QA_FLOW_ADB = $oldFlowAdb }
}
# text-env prints only the variable name, so the password is never in the output; nothing is masked, so a
# message that has the word in it stays readable.
Write-Output ((@($out | ForEach-Object { "$_" })) -join "`n")
if ($code -ne 0) { Write-Output "qa/account: failed (qa-flow exit $code) for $email on $Serial"; exit 1 }
Write-Output "qa/account: $email added on $Serial"
exit 0
