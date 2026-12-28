<#
.SYNOPSIS
Creates or deletes one folder of a dev-mail account under exactly the name given, spaces-only names included (#2990).

.DESCRIPTION
    scripts/fleet/qa/dev-mail-folder.ps1 -Name <name> [-Parent <name>] [-Delete] [-Encode] [-Account <dev-mail user>]

QA's recipes need folders the app refuses to make: a name of only spaces, a nested one. The app and qa-flow reject blank
names, and QA may not run an interpreter or a raw socket, so this is the trusted way (the older, simpler
scripts/fleet/dev-mail-folder.ps1 has no delete and no parent).

How: it logs in to the local dev-mail server (IMAP over TLS on 127.0.0.1:1993) as the account with dev-mail's fixed test
password and sends one `CREATE "<name>"` (or `DELETE "<name>"` with -Delete). The name goes on the wire as given:
not trimmed, not case-folded, not converted (a name that needs modified UTF-7, RFC 3501 5.1.3, is given in it:
`Caf&AOk-`). With -Parent the name is `<parent><delimiter><name>`, the delimiter being the one the server names for
`LIST "" ""` (a server that names none is an error), so a nested folder is made the same way whatever dev-mail uses.
Without -Encode the name must be valid modified UTF-7: a bare & (R&D) is refused, write &- (R&-D). With -Encode the name
and -Parent are text: & becomes &-, and anything outside printable ASCII becomes modified UTF-7 (R&D gives R&-D). A shell can
mangle non-ASCII text on the way in; for an exact character give the wire form without -Encode.
Creating a folder that exists, or deleting one that doesn't, is not an error: it says so and exits 0.

Refused (exit 2, the reason named): dev-mail isn't running (`emu.ps1 dev-mail status` isn't 0), -MailHost isn't 127.0.0.1,
a bad -Account (a `<name>@example.org` dev account), no -Name or an empty one (spaces are a name; nothing is not), a
-Name or -Parent that is longer than 200 characters, holds anything but printable ASCII (space to ~), or holds a quote or a
backslash (they could end the quoted string), or a -Name that is INBOX in any case (a child of it, -Parent INBOX, is fine). Exit 1: the server said NO, the login was refused, or the
connection failed. Exit 0: it prints what it did.

The server's certificate is checked (AGENTS.md rule 5) by the same Open-DevMailTls as qa/dev-mail-thread.ps1 (loaded from
dev-mail-folder.ps1): the chain must end at dev-mail's own CA file, for 127.0.0.1, in date. There is no way to skip TLS or
the check. LOGIN sends the account and the password as atoms (the testkit server keeps a quoted token's quotes).

Test hooks: QA_EMU swaps emu.ps1 for a fake. QA_DEVMAIL_CA names another CA file to pin and QA_DEVMAIL_PORT swaps port 1993;
each is refused without the other, so the real port always has the real CA and a swapped CA is never used on it.
The delimiter the server names must be one printable character other than a quote or a backslash.
Creating an existing folder or deleting a missing one is told by the response code or by 'already exists' / 'no such' / 'does not exist'.

.EXAMPLE
powershell -NoProfile -File <trusted>/qa/dev-mail-folder.ps1 -Name '   '
powershell -NoProfile -File <trusted>/qa/dev-mail-folder.ps1 -Name 'Child' -Parent '   '
powershell -NoProfile -File <trusted>/qa/dev-mail-folder.ps1 -Name '   ' -Delete
#>
param(
    [string] $Name,
    [string] $Parent,
    [switch] $Delete,
    [switch] $Encode,
    [string] $Account = 'test@example.org',
    [string] $MailHost = '127.0.0.1'
)
$ErrorActionPreference = 'Stop'
# qa/dev-mail-move.ps1 dot-sources this script for the checks, the test hooks and the IMAP login below (#3104): read
# before the folder tool below is dot-sourced too, since that sets the invocation of its own.
$devMailFolderDotSourced = $MyInvocation.InvocationName -eq '.'
# The tool below has parameters of its own that dot-sourcing resets; keep ours.
$wantName = $Name; $wantParent = $Parent; $wantAccount = $Account
$hasName = $PSBoundParameters.ContainsKey('Name'); $hasParent = $PSBoundParameters.ContainsKey('Parent')
# Open-DevMailTls (TLS and the certificate check) comes from the folder tool, which returns at once when dot-sourced.
. (Join-Path $PSScriptRoot '..\dev-mail-folder.ps1')
$Name = $wantName; $Parent = $wantParent; $Account = $wantAccount
$QaName = 'qa/dev-mail-folder'
function Exit-Refused([string] $Why) { [Console]::Out.WriteLine("${QaName}: refused: $Why"); exit 2 }
function Say([string] $Text) { [Console]::Out.WriteLine("${QaName}: $Text") }

# ---- shared with qa/dev-mail-move.ps1: the argument checks, the test hooks, dev-mail's status and the IMAP login
function Test-DevMailTarget([string] $MailHost, [string] $Account) {
    if ($MailHost -cne '127.0.0.1') { Exit-Refused "-MailHost must be 127.0.0.1 (got '$MailHost'): this script talks only to the local dev-mail server." }
    if (-not $Account -or $Account -cnotmatch '\A[a-z0-9._-]{1,40}@example\.org\z') { Exit-Refused "-Account must be a dev-mail user such as test@example.org (got '$Account')." }
}
# -Utf7: the text is a folder name on the wire, so a bare & (one that opens no modified UTF-7 section) is refused too.
function Test-Part([string] $Text, [string] $What, [switch] $Utf7) {
    if ($Text.Length -lt 1) { Exit-Refused "$What must not be empty (a name of only spaces is fine)." }
    if ($Text.Length -gt 200) { Exit-Refused "$What must be at most 200 characters." }
    if ($Text -cnotmatch '\A[\x20-\x7e]+\z') { Exit-Refused "$What must be printable ASCII (modified UTF-7 for anything else, e.g. Caf&AOk-)." }
    if ($Text -match '["\\]') { Exit-Refused "$What must not hold a quote or a backslash." }
    # Modified UTF-7 (RFC 3501 5.1.3): every & opens a section that ends with -, so a bare & (as in R&D) is not a name.
    if ($Utf7 -and $Text -cmatch '&(?![A-Za-z0-9+,]*-)') { Exit-Refused "$What holds an & that opens no modified UTF-7 section (write a literal & as &-, as in R&-D, or give -Encode to have the text encoded)." }
}
# The port: 1993, or the test hooks' port, which needs the test hooks' CA (and the CA needs the port).
function Get-DevMailPort {
    if ($env:QA_DEVMAIL_PORT) {
        if (-not $env:QA_DEVMAIL_CA) { Exit-Refused 'QA_DEVMAIL_PORT is a test hook that needs QA_DEVMAIL_CA too.' }
        return [int]$env:QA_DEVMAIL_PORT
    }
    if ($env:QA_DEVMAIL_CA) { Exit-Refused 'QA_DEVMAIL_CA is a test hook that needs QA_DEVMAIL_PORT too: the real port is pinned to the real CA.' }
    return 1993
}
# dev-mail must be running (emu.ps1's own check: keeper alive, server listed, port listening).
function Assert-DevMailRunning {
    $emu = if ($env:QA_EMU) { $env:QA_EMU } else { Join-Path $PSScriptRoot '..\emu.ps1' }
    $ErrorActionPreference = 'Continue'   # stderr text from emu.ps1 must not end the script (5.1 turns it into an error)
    $statusOut = & powershell -NoProfile -NonInteractive -ExecutionPolicy Bypass -File $emu dev-mail status 2>&1 | Out-String
    $statusCode = $LASTEXITCODE
    $ErrorActionPreference = 'Stop'
    if ($statusCode -ne 0) { Exit-Refused "dev-mail isn't running (emu.ps1 dev-mail status exited $statusCode). Start it with emu.ps1 dev-mail start. $($statusOut.Trim())" }
}

# ---- IMAP over one connection
$script:stream = $null
$script:tcp = $null
$script:tagN = 0
function Read-ImapLine {
    $buf = New-Object Collections.Generic.List[byte]
    while ($true) {
        $b = $script:stream.ReadByte()
        if ($b -lt 0) { throw 'the server closed the connection' }
        if ($b -eq 10) { break }
        $buf.Add([byte]$b)
    }
    return ([Text.Encoding]::UTF8.GetString($buf.ToArray())).TrimEnd("`r")
}
# Sends one command; returns the untagged lines and the tagged status line last. Throws the status text when it isn't OK.
function Invoke-Imap([string] $Command) {
    $script:tagN++
    $tag = "q$($script:tagN)"
    $bytes = [Text.Encoding]::ASCII.GetBytes("$tag $Command`r`n")
    $script:stream.Write($bytes, 0, $bytes.Length); $script:stream.Flush()
    $lines = New-Object Collections.Generic.List[string]
    while ($true) {
        $l = Read-ImapLine
        if ($l.StartsWith("$tag ")) {
            if ($l -notmatch "^$tag OK") { throw ($l -replace '^q\d+ ', '') }
            $lines.Add($l)
            return , @($lines)
        }
        $lines.Add($l)
    }
}
# TLS with the certificate check, the greeting, LOGIN as atoms (the testkit server keeps a quoted token's quotes).
# Says why and exits 1 when any of it fails.
function Connect-DevMail([int] $Port, [string] $Account) {
    try {
        $conn = Open-DevMailTls $Port $env:QA_DEVMAIL_CA
        $script:tcp = $conn.Client
        $script:stream = $conn.Stream
        $greeting = Read-ImapLine
        if ($greeting -notmatch '^\* OK') { throw "unexpected greeting: $greeting" }
        $null = Invoke-Imap "LOGIN $Account password"
    } catch {
        Say "could not log in to dev-mail as ${Account}: $($_.Exception.Message). Is the account one dev-mail serves (test@example.org, test2@example.org)?"
        Close-DevMail
        exit 1
    }
}
function Close-DevMail { if ($script:tcp) { $script:tcp.Close(); $script:tcp = $null } }
if ($devMailFolderDotSourced) { return }

# ---- the arguments, before dev-mail is touched
Test-DevMailTarget $MailHost $Account
# -Encode: -Name and -Parent are text, not wire names: & becomes &-, anything outside printable ASCII becomes modified UTF-7.
# (A shell can mangle non-ASCII text on the way in; for an exact mark give the wire form, e.g. Caf&AOk-, without -Encode.)
if ($Encode) {
    foreach ($t in @($(if ($hasName) { $Name }), $(if ($hasParent) { $Parent }))) { if ($t -cmatch '[\x00-\x1f\x7f]') { Exit-Refused 'with -Encode the text must hold no control character.' } }
    if ($hasName) { $Name = ConvertTo-ModifiedUtf7 $Name }
    if ($hasParent) { $Parent = ConvertTo-ModifiedUtf7 $Parent }
}
if (-not $hasName) { Exit-Refused '-Name is required.' }
Test-Part $Name '-Name' -Utf7
if ($Name -ieq 'INBOX') { Exit-Refused '-Name must not be INBOX (any case): the inbox is not a folder to make or delete. A child of it is -Name <child> -Parent INBOX.' }
if ($hasParent) { Test-Part $Parent '-Parent' -Utf7 }

$port = Get-DevMailPort
Assert-DevMailRunning

try {
    Connect-DevMail $port $Account
    $wire = $Name
    if ($hasParent) {
        try { $list = Invoke-Imap 'LIST "" ""' } catch { Say "the server refused LIST for the folder delimiter: $($_.Exception.Message)"; exit 1 }
        $delim = $null
        foreach ($l in $list) { $m = [regex]::Match($l, '^\* LIST \([^)]*\) "(?<d>[^"\\]|\\.)" '); if ($m.Success) { $delim = $m.Groups['d'].Value -replace '^\\', '' } }
        if (-not $delim) { Say "the server names no folder delimiter (LIST returned: $(($list -join ' | '))), so there is no nested name to make."; exit 1 }
        if ($delim -cnotmatch '\A[\x21-\x7e]\z' -or $delim -match '["\\]') { Say "the server names a folder delimiter that can't be used in a quoted name ('$delim'), so there is no nested name to make."; exit 1 }
        $wire = $Parent + $delim + $Name
        if ($wire.Length -gt 400) { Say 'the nested name is longer than 400 characters.'; exit 1 }
    }
    $verb = if ($Delete) { 'DELETE' } else { 'CREATE' }
    $result = "$(if ($Delete) { 'deleted' } else { 'created' }) the folder '$wire' for $Account."
    try { $null = Invoke-Imap "$verb `"$wire`"" }
    catch {
        $why = $_.Exception.Message
        if (-not $Delete -and $why -match '\[ALREADYEXISTS\]|already exists') { $result = "the folder '$wire' already exists for $Account." }
        elseif ($Delete -and $why -match '\[NONEXISTENT\]|no such|does not exist') { $result = "the folder '$wire' was not there for $Account." }
        else { Say "dev-mail refused $verb of '$wire': $why"; exit 1 }
    }
    try { $null = Invoke-Imap 'LOGOUT' } catch { }
}
finally {
    Close-DevMail
}
Say $result
exit 0
