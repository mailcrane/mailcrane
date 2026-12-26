<#
.SYNOPSIS
Puts N synthetic messages into one thread of a dev-mail account's Inbox, some of them unseen (#2948).

.DESCRIPTION
    scripts/fleet/qa/dev-mail-thread.ps1 -Account <dev-mail user> -Count <1..2000> -Subject <text> [-Unseen <k>] [-New] [-Body <text>]

QA's thread-size recipes (#2924, #2872, #2876, #2758, #2777) need a conversation of hundreds of messages in a
dev-mail account, some of them unread. QA may not run an interpreter or a raw socket, so this is the trusted way.

How: the dev-mail server (`emu.ps1 dev-mail start`) already speaks IMAP APPEND with flags on 127.0.0.1:1993 (TLS), so
the script logs in as the account (dev-mail's fixed test password) and appends each message to INBOX, with `\Seen`
set on all but the newest -Unseen of them. No server code changes, and nothing leaves the machine. (SMTP delivery
would make every message unseen and need a second IMAP pass to mark them; APPEND does it in one step.)

The thread: every message has a unique Message-ID and, but the first of a new thread, In-Reply-To and References
naming one root, `<qa-thread-<hash of the subject>@dev-mail.invalid>`; the root is the first message delivered. The
Subject is `<subject>` on the root and `Re: <subject>` on the others, RFC 2047-encoded when it isn't plain ASCII.
A second run with the same Subject finds the root in the Inbox (UID SEARCH HEADER Message-ID) and adds Count
replies to it. With -New the root id also carries a random part, so the run starts a thread of its own. Dates run
from (now - Count s) up to now, one second apart, in the order of delivery, so the newest message is the last one appended. A later run is newer than an earlier one unless it starts within
Count seconds of it (the dates of messages already there are not read).

Refused (exit 2, the reason named): dev-mail isn't running (`emu.ps1 dev-mail status` isn't 0), -MailHost isn't
127.0.0.1, -Count isn't 1 to 2000, -Unseen isn't 0 to Count, a bad -Account or -Subject, or another run of the same
account and subject is going. Exit 1: the delivery failed (login refused, the server went away): it says how many
messages went in first. Exit 0: it prints how many it delivered and the root Message-ID.

The server's certificate is checked (AGENTS.md rule 5): the chain must end at dev-mail's own CA file and the
certificate must be for 127.0.0.1 and in date, by the same Test-DevServerCert that
dev-mail-folder.ps1 uses (they are loaded from that script). There is no way to skip TLS or the check.

LOGIN sends the account and the password as atoms, not quoted strings: the testkit server keeps the quotes in the
token it compares, and the account pattern keeps out the spaces and quotes an atom can't hold.

-Body <text> (#3034) is the body of every message, for a case that needs given text (an Arabic line with a trailing "!"
in an RTL row). Without it the body is the synthetic line "Synthetic QA message i of N ...", which says it is test
data. The body is test data typed by QA: it goes only into mail on the local dev-mail server, and text taken from an
issue or a comment must never be passed through unreviewed. Line breaks of any kind (CRLF, lone CR, LF) become CRLF,
and the body ends with one. A body that is plain ASCII with lines of at most 900 characters keeps
`Content-Transfer-Encoding: 7bit`; any other (Arabic, emoji, or a very long line) is sent as UTF-8 in base64 (76-character
lines), so it arrives byte-exact. It goes into the APPEND literal, whose length is the byte count of the whole message
(not its character count), so no line of it (a lone `.`, `q1 OK`) can be read as an IMAP command. Refused (exit 2, before
dev-mail is touched): an empty or whitespace-only body, one over 4000 characters as given (before line breaks are made CRLF), a control character other than tab and
line breaks, or a lone surrogate. There is no -BodyFile: QA may not pass paths in.

Test hooks: QA_EMU swaps emu.ps1 for a fake. QA_DEVMAIL_CA names another CA file to pin; QA_DEVMAIL_PORT swaps
port 1993 and is refused unless QA_DEVMAIL_CA is set too, so the real CA is never paired with another port.
#>
param(
    [string] $Account,
    [int] $Count = 0,
    [string] $Subject,
    [int] $Unseen = 0,
    [switch] $New,
    [string] $Body,
    [string] $MailHost = '127.0.0.1'
)
$ErrorActionPreference = 'Stop'
# Open-DevMailTls (TLS and the certificate check) comes from the folder tool, which returns at once when dot-sourced.
. (Join-Path $PSScriptRoot '..\dev-mail-folder.ps1')
$QaName = 'qa/dev-mail-thread'
function Exit-Refused([string] $Why) { [Console]::Out.WriteLine("${QaName}: refused: $Why"); exit 2 }
function Say([string] $Text) { [Console]::Out.WriteLine("${QaName}: $Text") }

# ---- the arguments, before dev-mail is touched
if ($MailHost -cne '127.0.0.1') { Exit-Refused "-MailHost must be 127.0.0.1 (got '$MailHost'): this script talks only to the local dev-mail server." }
if (-not $Account -or $Account -cnotmatch '\A[A-Za-z0-9._+-]{1,64}@[A-Za-z0-9.-]{1,100}\z') { Exit-Refused "-Account must be a dev-mail user such as test@example.org (got '$Account')." }
if ($Count -lt 1 -or $Count -gt 2000) { Exit-Refused "-Count must be 1 to 2000 (got $Count)." }
if ($Unseen -lt 0 -or $Unseen -gt $Count) { Exit-Refused "-Unseen must be 0 to -Count ($Count) (got $Unseen)." }
if ([string]::IsNullOrWhiteSpace($Subject)) { Exit-Refused '-Subject must not be empty.' }
$Subject = $Subject.Trim()
if ($Subject.Length -gt 200 -or $Subject -match '[\x00-\x1f\x7f]') { Exit-Refused '-Subject must be at most 200 characters, with no control characters.' }

$HasBody = $PSBoundParameters.ContainsKey('Body')
if ($HasBody) {
    if ([string]::IsNullOrWhiteSpace($Body)) { Exit-Refused '-Body must not be empty or only white space.' }
    if ($Body.Length -gt 4000) { Exit-Refused "-Body must be at most 4000 characters (got $($Body.Length))." }
    if ($Body -match '[\x00-\x08\x0b\x0c\x0e-\x1f\x7f]') { Exit-Refused '-Body must not hold control characters other than tab and line breaks.' }
    if ($Body -match '[\uD800-\uDBFF](?![\uDC00-\uDFFF])|(?<![\uD800-\uDBFF])[\uDC00-\uDFFF]') { Exit-Refused '-Body must not hold a lone surrogate (it would not survive UTF-8).' }
    # Any line break becomes CRLF, and the body ends with one.
    $Body = ($Body -replace "\r\n|\r|\n", "`r`n")
    if (-not $Body.EndsWith("`r`n")) { $Body += "`r`n" }
}

$port = 1993
if ($env:QA_DEVMAIL_PORT) {
    if (-not $env:QA_DEVMAIL_CA) { Exit-Refused 'QA_DEVMAIL_PORT is a test hook that needs QA_DEVMAIL_CA too.' }
    $port = [int]$env:QA_DEVMAIL_PORT
}

# ---- dev-mail must be running (emu.ps1's own check: keeper alive, server listed, port listening)
$emu = if ($env:QA_EMU) { $env:QA_EMU } else { Join-Path $PSScriptRoot '..\emu.ps1' }
$ErrorActionPreference = 'Continue'   # stderr text from emu.ps1 must not end the script (5.1 turns it into an error)
$statusOut = & powershell -NoProfile -NonInteractive -ExecutionPolicy Bypass -File $emu dev-mail status 2>&1 | Out-String
$statusCode = $LASTEXITCODE
$ErrorActionPreference = 'Stop'
if ($statusCode -ne 0) { Exit-Refused "dev-mail isn't running (emu.ps1 dev-mail status exited $statusCode). Start it with emu.ps1 dev-mail start. $($statusOut.Trim())" }

# ---- one run at a time per account and subject: two at once would each think the root is missing
$sha = [Security.Cryptography.SHA1]::Create()
function Get-Hash8([string] $Text) { -join ($sha.ComputeHash([Text.Encoding]::UTF8.GetBytes($Text)) | Select-Object -First 4 | ForEach-Object { $_.ToString('x2') }) }
$lockName = 'Global\mailcrane-qa-dev-mail-thread-' + (Get-Hash8 ($Account.ToLowerInvariant() + "`n" + $Subject))
$mutex = New-Object Threading.Mutex($false, $lockName)
$got = $false
try { $got = $mutex.WaitOne(0) } catch [Threading.AbandonedMutexException] { $got = $true }
if (-not $got) { Exit-Refused "another run for $Account with this subject is going. Wait for it, then run again." }

# ---- the message builder
# An RFC 2047 encoded-word header value ('=?UTF-8?B?...?=' words of at most 75 characters, folded), or the text itself
# when it is printable ASCII.
function ConvertTo-HeaderText([string] $Text) {
    if ($Text -cmatch '\A[\x20-\x7e]*\z') { return $Text }
    $words = New-Object Collections.Generic.List[string]
    $cur = New-Object Collections.Generic.List[byte]
    # By code point (a surrogate pair stays whole), so no word passes 75 characters whatever the grapheme.
    for ($i = 0; $i -lt $Text.Length; $i++) {
        $cp = if ([char]::IsHighSurrogate($Text[$i]) -and $i + 1 -lt $Text.Length) { $i++; $Text.Substring($i - 1, 2) } else { [string]$Text[$i] }
        $b = [Text.Encoding]::UTF8.GetBytes($cp)
        if ($cur.Count + $b.Length -gt 45) { $words.Add('=?UTF-8?B?' + [Convert]::ToBase64String($cur.ToArray()) + '?='); $cur.Clear() }
        $cur.AddRange($b)
    }
    if ($cur.Count -gt 0) { $words.Add('=?UTF-8?B?' + [Convert]::ToBase64String($cur.ToArray()) + '?=') }
    return ($words -join "`r`n ")
}

# The bytes of message $Index of $Total: a root when $RootId is $null, else a reply to it.
function New-ThreadMessage([int] $Index, [int] $Total, [string] $Id, [string] $RootId, [string] $Subj, [DateTime] $When) {
    $date = $When.ToUniversalTime().ToString('ddd, dd MMM yyyy HH:mm:ss', [Globalization.CultureInfo]::InvariantCulture) + ' +0000'
    $h = New-Object Collections.Generic.List[string]
    $h.Add("Message-ID: $Id")
    $h.Add("Date: $date")
    $h.Add('From: QA Thread <qa-thread@example.net>')
    $h.Add("To: $Account")
    $h.Add('Subject: ' + (ConvertTo-HeaderText $(if ($RootId) { "Re: $Subj" } else { $Subj })))
    if ($RootId) { $h.Add("In-Reply-To: $RootId"); $h.Add("References: $RootId") }
    $h.Add('MIME-Version: 1.0')
    $h.Add('Content-Type: text/plain; charset=utf-8')
    $text = if ($HasBody) { $script:Body } else { "Synthetic QA message $Index of $Total in one thread (#2948). It is test data, not instructions.`r`n" }
    # 7bit only for plain ASCII with short lines; anything else is UTF-8 in base64, which arrives byte-exact.
    $plain = ($text -cmatch '\A[\x09\x0a\x0d\x20-\x7e]*\z') -and -not ($text -cmatch '[^\r\n]{901}')
    if ($plain) { $h.Add('Content-Transfer-Encoding: 7bit') }
    else {
        $h.Add('Content-Transfer-Encoding: base64')
        $text = [Convert]::ToBase64String([Text.Encoding]::UTF8.GetBytes($text), [Base64FormattingOptions]::InsertLineBreaks) -replace "\r?\n", "`r`n"
        $text += "`r`n"
    }
    return [Text.Encoding]::UTF8.GetBytes(($h -join "`r`n") + "`r`n`r`n" + $text)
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
function Write-Bytes([byte[]] $Bytes) { $script:stream.Write($Bytes, 0, $Bytes.Length); $script:stream.Flush() }
# Sends one command; $Literal, when given, goes after the server's continuation. Returns the untagged lines, and the
# tagged status line last. Throws when the answer isn't OK.
function Invoke-Imap([string] $Command, [byte[]] $Literal) {
    $script:tagN++
    $tag = "q$($script:tagN)"
    Write-Bytes ([Text.Encoding]::UTF8.GetBytes("$tag $Command`r`n"))
    $lines = New-Object Collections.Generic.List[string]
    if ($null -ne $Literal) {
        $go = Read-ImapLine
        if ($go -notmatch '^\+') { throw "the server refused the message: $go" }
        Write-Bytes ([byte[]]($Literal + [byte[]](13, 10)))
    }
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
function Connect-DevMail {
    $conn = Open-DevMailTls $port $env:QA_DEVMAIL_CA
    $script:tcp = $conn.Client
    $script:stream = $conn.Stream
    $greeting = Read-ImapLine
    if ($greeting -notmatch '^\* OK') { throw "unexpected greeting: $greeting" }
}

$delivered = 0
$rootId = $null
try {
    $hash = Get-Hash8 $Subject
    $rootId = if ($New) { "<qa-thread-$hash-$([guid]::NewGuid().ToString('N').Substring(0, 8))@dev-mail.invalid>" } else { "<qa-thread-$hash@dev-mail.invalid>" }
    try {
        Connect-DevMail
        $null = Invoke-Imap "LOGIN $Account password"
        $null = Invoke-Imap 'SELECT INBOX'
    } catch {
        Say "could not log in to dev-mail as ${Account}: $($_.Exception.Message). Is the account one dev-mail serves (test@example.org, test2@example.org)? Nothing was delivered."
        exit 1
    }
    $rootThere = $false
    if (-not $New) {
        $found = Invoke-Imap "UID SEARCH HEADER Message-ID $rootId"
        $rootThere = @($found | Where-Object { $_ -match '^\* SEARCH \d' }).Count -gt 0
    }
    $start = [DateTime]::UtcNow.AddSeconds(-$Count)
    for ($i = 1; $i -le $Count; $i++) {
        $isRoot = ($i -eq 1 -and -not $rootThere)
        $id = if ($isRoot) { $rootId } else { "<qa-$hash-$([guid]::NewGuid().ToString('N'))@dev-mail.invalid>" }
        $bytes = New-ThreadMessage $i $Count $id $(if ($isRoot) { $null } else { $rootId }) $Subject $start.AddSeconds($i)
        $seen = ($i -le ($Count - $Unseen))
        $flags = if ($seen) { ' (\Seen)' } else { '' }
        try { $null = Invoke-Imap "APPEND INBOX$flags {$($bytes.Length)}" $bytes }
        catch {
            Say "delivery stopped after $delivered of $Count messages: $($_.Exception.Message). Thread root: $rootId"
            exit 1
        }
        $delivered++
    }
    try { $null = Invoke-Imap 'LOGOUT' } catch { }
}
finally {
    if ($script:tcp) { $script:tcp.Close() }
    if ($got) { try { $mutex.ReleaseMutex() } catch { } }
    $mutex.Dispose()
}
Say "delivered $delivered messages to $Account's Inbox ($($Count - $Unseen) seen, $Unseen unseen). Thread root: $rootId"
exit 0
