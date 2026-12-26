<#
.SYNOPSIS
Signs one dev-mail account out of the app from the server's side, and lets it back in with -Restore (#3047).

.DESCRIPTION
    scripts/fleet/qa/account-signout.ps1 -Account test|test2 [-Restore] [-WaitSeconds 15]

QA's recipes need an account the app holds but can't sign in to (#3040: "sign the second account out"). This does what a
password changed elsewhere does: dev-mail keeps the account and its mail, but refuses its right password with
`NO [AUTHENTICATIONFAILED]` (RFC 5530 3), which the app takes as "sign in again", and drops the open IMAP sessions so the
app finds out at once. -Restore lets the account log in again; the app then needs the password typed once more (the
account's "Sign in again", the password from docs/dev-mail.md).

How: it adds the account to (or with -Restore removes it from) the `signed-out` file in dev-mail's state folder, which the
running dev-mail reads every second, then logs in over IMAP (TLS on 127.0.0.1:1993, the certificate checked against
dev-mail's own CA as qa/dev-mail-folder.ps1 does, AGENTS.md rule 5) until the answer matches: refused after a sign-out,
accepted after -Restore. A new dev-mail starts with the file cleared, so everyone is signed in again after a restart.

It touches no device and no app: only dev-mail, which only the debug app on the QA emulator signs in to (its CA is a dev
CA installed only there). Only dev-mail's IMAP users are accepted (test and test2, or their full addresses); the JMAP
account and SMTP are not affected.

Exit 0: the account is signed out (or back in), confirmed by a login. Exit 1: dev-mail didn't take the change within
-WaitSeconds (a dev-mail older than #3047 ignores the file: restart it with emu.ps1 dev-mail stop and start), or the login
failed another way. Exit 2, the reason named: a bad -Account, dev-mail isn't running (`emu.ps1 dev-mail status` isn't 0),
or its state folder (its CA file) isn't there.

Test hooks: QA_EMU swaps emu.ps1 for a fake. QA_DEVMAIL_CA, QA_DEVMAIL_PORT and QA_DEVMAIL_STATE swap the CA file, port
1993 and the state folder; each is refused without the others, so the real port always has the real CA and the real folder.

.EXAMPLE
powershell -NoProfile -File <trusted>/qa/account-signout.ps1 -Account test2
powershell -NoProfile -File <trusted>/qa/account-signout.ps1 -Account test2 -Restore
#>
[CmdletBinding(PositionalBinding = $false)]
param(
    [string] $Account,
    [switch] $Restore,
    [int] $WaitSeconds = 15
)
$ErrorActionPreference = 'Stop'
$wantAccount = $Account
# Open-DevMailTls (TLS and the certificate check) and Get-DevCaPath come from the folder tool, which returns at once when
# dot-sourced; its parameters reset ours, so keep them.
. (Join-Path $PSScriptRoot '..\dev-mail-folder.ps1')
$Account = $wantAccount
$QaName = 'qa/account-signout'
function Exit-Refused([string] $Why) { [Console]::Out.WriteLine("${QaName}: refused: $Why"); exit 2 }
function Say([string] $Text) { [Console]::Out.WriteLine("${QaName}: $Text") }

# ---- the arguments, before dev-mail is touched
$users = @{ 'test' = 'test@example.org'; 'test2' = 'test2@example.org'; 'test@example.org' = 'test@example.org'; 'test2@example.org' = 'test2@example.org' }
if (-not $Account -or -not $users.ContainsKey($Account) -or $Account -cne $Account.ToLowerInvariant()) {
    Exit-Refused "-Account must be test or test2 (dev-mail's IMAP users; got '$Account')."
}
$user = $users[$Account]
if ($WaitSeconds -lt 1 -or $WaitSeconds -gt 120) { Exit-Refused "-WaitSeconds must be 1 to 120 (got $WaitSeconds)." }

$hooks = @($env:QA_DEVMAIL_PORT, $env:QA_DEVMAIL_CA, $env:QA_DEVMAIL_STATE | Where-Object { $_ })
if ($hooks.Count -ne 0 -and $hooks.Count -ne 3) { Exit-Refused 'QA_DEVMAIL_PORT, QA_DEVMAIL_CA and QA_DEVMAIL_STATE are test hooks that go together: the real port keeps the real CA and the real state folder.' }
$port = 1993
if ($hooks.Count -eq 3) { $port = [int]$env:QA_DEVMAIL_PORT }

# ---- dev-mail must be running (emu.ps1's own check: keeper alive, server listed, port listening)
$emu = if ($env:QA_EMU) { $env:QA_EMU } else { Join-Path $PSScriptRoot '..\emu.ps1' }
$ErrorActionPreference = 'Continue'   # stderr text from emu.ps1 must not end the script (5.1 turns it into an error)
$statusOut = & powershell -NoProfile -NonInteractive -ExecutionPolicy Bypass -File $emu dev-mail status 2>&1 | Out-String
$statusCode = $LASTEXITCODE
$ErrorActionPreference = 'Stop'
if ($statusCode -ne 0) { Exit-Refused "dev-mail isn't running (emu.ps1 dev-mail status exited $statusCode). Start it with emu.ps1 dev-mail start. $($statusOut.Trim())" }

# ---- dev-mail's state folder: the one that holds its CA
if ($hooks.Count -eq 3) { $state = $env:QA_DEVMAIL_STATE }
else {
    $caPath = Get-DevCaPath
    if (-not $caPath -or -not (Test-Path -LiteralPath $caPath -PathType Leaf)) { Exit-Refused "dev-mail's state folder wasn't found (no CA file at '$caPath'). Is dev-mail running from this repository?" }
    $state = Split-Path -Parent $caPath
}
if (-not (Test-Path -LiteralPath $state -PathType Container)) { Exit-Refused "dev-mail's state folder '$state' isn't there." }
$file = Join-Path $state 'signed-out'

# ---- the change: the file's users, with this one added or removed (written whole, then swapped into place)
# One run at a time edits the list: two runs at once, say test and test2 together, would otherwise each read the old
# list and the second write would drop the first one's user (#3069 review). The lock is an exclusive open of a file in
# the state folder, so it holds across Windows sessions too (a mutex is per session); the file may stay, the open is the lock.
$full = [IO.Path]::GetFullPath($file)
$lockPath = [IO.Path]::GetFullPath("$file.lock")
$lock = $null
$lockDeadline = (Get-Date).AddSeconds(30)
while (-not $lock) {
    try {
        # Read access is enough to hold it: a lock file another user made, which this one can't write, still locks.
        if ([IO.File]::Exists($lockPath)) { $lock = [IO.File]::Open($lockPath, [IO.FileMode]::Open, [IO.FileAccess]::Read, [IO.FileShare]::None) }
        else { $lock = [IO.File]::Open($lockPath, [IO.FileMode]::OpenOrCreate, [IO.FileAccess]::ReadWrite, [IO.FileShare]::None) }
    } catch {
        if ($_.Exception -isnot [IO.IOException] -and $_.Exception -isnot [UnauthorizedAccessException] -and $_.Exception.InnerException -isnot [IO.IOException] -and $_.Exception.InnerException -isnot [UnauthorizedAccessException]) { throw }
        if ((Get-Date) -ge $lockDeadline) { Say "another account-signout run held the list for 30 s, or $lockPath can't be opened ($($_.Exception.Message)); nothing changed."; exit 1 }
        Start-Sleep -Milliseconds 100
    }
}
try {
    $before = @()
    if (Test-Path -LiteralPath $file -PathType Leaf) { $before = @(Get-Content -LiteralPath $file | ForEach-Object { $_.Trim() } | Where-Object { $_ }) }
    $after = @($before | Where-Object { $_ -cne $user } | Select-Object -Unique)
    if (-not $Restore) { $after += $user }
    if ($after.Count -eq 0) { Remove-Item -LiteralPath $file -Force -ErrorAction SilentlyContinue }
    else {
        $tmpFull = [IO.Path]::GetFullPath("$file.tmp-$PID")
        [IO.File]::WriteAllText($tmpFull, (($after -join "`n") + "`n"), [Text.Encoding]::ASCII)
        # Never a moment without the file: dev-mail reads a missing file as nobody signed out (#3069 review). Move-Item -Force
        # on PS 5.1 deletes the target first; File.Replace swaps it in one step, and a plain move is atomic when none exists.
        # [NullString]::Value, not $null: PowerShell passes $null to a string parameter as '', which Replace refuses.
        # A reader that has the file open without delete sharing makes the swap fail for a moment: retry for up to 5 s.
        $swapDeadline = (Get-Date).AddSeconds(5)
        while ($true) {
            try {
                if ([IO.File]::Exists($full)) { [IO.File]::Replace($tmpFull, $full, [NullString]::Value) } else { [IO.File]::Move($tmpFull, $full) }
                break
            } catch {
                $why = $_.Exception.Message
                # Replace can fail after moving the old file away (ERROR_UNABLE_TO_MOVE_REPLACEMENT): put the new list in place
                # rather than leave no file, which dev-mail would read as everyone signed in again.
                if (-not [IO.File]::Exists($full) -and [IO.File]::Exists($tmpFull)) {
                    try { [IO.File]::Move($tmpFull, $full); break } catch { $why = $_.Exception.Message }
                }
                if ((Get-Date) -ge $swapDeadline) {
                    if ([IO.File]::Exists($full)) { Remove-Item -LiteralPath $tmpFull -Force -ErrorAction SilentlyContinue; Say "could not write $file`: $why"; exit 1 }
                    # The old list is gone and the new one won't move in: write it in place as a last resort.
                    $want = ($after -join "`n") + "`n"
                    $wrote = $false
                    try { [IO.File]::WriteAllText($full, $want, [Text.Encoding]::ASCII); $wrote = ([IO.File]::ReadAllText($full) -ceq $want) } catch { $why = $_.Exception.Message }
                    if ($wrote) { Remove-Item -LiteralPath $tmpFull -Force -ErrorAction SilentlyContinue; Say "could not swap $file in one step ($why), so it was written in place; the list is as asked."; break }
                    Say "could not write $file`: $why. The list is missing or incomplete, so dev-mail may let accounts sign in that should not; the new list is in ${tmpFull}: copy it to $file by hand."; exit 1
                }
                Start-Sleep -Milliseconds 100
            }
        }
    }
} finally { $lock.Dispose() }

# ---- confirm with a login: refused after a sign-out, accepted after -Restore
function Read-ImapLine($Stream) {
    $buf = New-Object Collections.Generic.List[byte]
    while ($true) {
        $b = $Stream.ReadByte()
        if ($b -lt 0) { throw 'the server closed the connection' }
        if ($b -eq 10) { break }
        $buf.Add([byte]$b)
    }
    return ([Text.Encoding]::UTF8.GetString($buf.ToArray())).TrimEnd("`r")
}
# The tagged answer to LOGIN as $user with dev-mail's fixed test password (atoms: the testkit server keeps a quoted token's quotes).
function Get-LoginAnswer {
    $conn = Open-DevMailTls $port $env:QA_DEVMAIL_CA 5000
    try {
        $greeting = Read-ImapLine $conn.Stream
        if ($greeting -notmatch '^\* OK') { throw "unexpected greeting: $greeting" }
        $bytes = [Text.Encoding]::ASCII.GetBytes("s1 LOGIN $user password`r`n")
        $conn.Stream.Write($bytes, 0, $bytes.Length); $conn.Stream.Flush()
        while ($true) {
            $l = Read-ImapLine $conn.Stream
            if ($l.StartsWith('s1 ')) { break }
        }
        if ($l -match '^s1 OK') {
            $bytes = [Text.Encoding]::ASCII.GetBytes("s2 LOGOUT`r`n")
            try { $conn.Stream.Write($bytes, 0, $bytes.Length); $conn.Stream.Flush() } catch { }
        }
        return $l
    } finally { $conn.Client.Close() }
}

$deadline = (Get-Date).AddSeconds($WaitSeconds)
$last = ''
while ($true) {
    try { $last = Get-LoginAnswer } catch { $last = "no answer: $($_.Exception.Message)" }
    $done = if ($Restore) { $last -match '^s1 OK' } else { $last -match '^s1 NO \[AUTHENTICATIONFAILED\]' }
    if ($done) { break }
    if ((Get-Date) -ge $deadline) {
        if ($Restore) { Say "dev-mail still refuses $user after $WaitSeconds s (its last answer: $last)." }
        elseif ($last -match '^s1 OK') { Say "dev-mail still lets $user in after $WaitSeconds s: a dev-mail older than #3047 ignores the signed-out file. Restart it (emu.ps1 dev-mail stop, then start) and run this again." }
        else { Say "dev-mail didn't refuse $user as a signed-out account within $WaitSeconds s (its last answer: $last)." }
        exit 1
    }
    Start-Sleep -Milliseconds 500
}
if ($Restore) { Say "$user can sign in again (dev-mail accepted its login). In the app, sign the account in again with the password from docs/dev-mail.md." }
else { Say "$user is signed out on dev-mail's side: its password is refused with [AUTHENTICATIONFAILED] and its IMAP sessions were dropped, so the app asks to sign in again at its next connection. Undo with -Restore." }
exit 0
