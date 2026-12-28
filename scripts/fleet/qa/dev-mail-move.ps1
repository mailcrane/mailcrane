<#
.SYNOPSIS
Moves the dev-mail messages whose subject holds the text given from one folder to another, on the server (#3104).

.DESCRIPTION
    scripts/fleet/qa/dev-mail-move.ps1 -Subject <text> -From <folder> -To <folder> [-Account <dev-mail user>]

QA's recipes need a message moved on the server, as another client would, to see the app follow it. QA may not run an
interpreter or a raw socket, so this is the trusted way.

How: it logs in to the local dev-mail server (IMAP over TLS on 127.0.0.1:1993) as the account with dev-mail's fixed test
password, sends `SELECT "<From>"` and `UID SEARCH HEADER Subject "<Subject>" UNDELETED` (the server's match: the
subject holds the text, any case; a message flagged \Deleted is never moved, nor its flag touched), then one
`UID MOVE <uids> "<To>"` (RFC 6851) for every match. HEADER, as qa/dev-mail-thread.ps1 sends it: dev-mail's SEARCH
knows no SUBJECT key and answers it with every message in the folder (#3106 review). When the server answers MOVE with BAD (it has no
MOVE), it sends `UID COPY`, `UID STORE <uids> +FLAGS.SILENT (\Deleted)` and `UID EXPUNGE` (RFC 4315) instead, in that order,
when CAPABILITY names UIDPLUS (without it, nothing is copied: exit 1). When the expunge fails it takes the \Deleted flag
back off and says the copies in -To are left to delete by hand.
The folder names go on the wire quoted, as given: not trimmed, not case-folded (a name of only spaces is a name; one
that needs modified UTF-7, RFC 3501 5.1.3, is given in it).

Refused (exit 2, the reason named): dev-mail isn't running (`emu.ps1 dev-mail status` isn't 0), -MailHost isn't 127.0.0.1,
a bad -Account (a `<name>@example.org` dev account), a missing or empty -Subject, -From or -To, a -Subject of only spaces
(it would match nearly everything; a folder of only spaces is fine), -From the same as -To
(INBOX in any case is one folder), a value longer than 200 characters, holding anything but printable ASCII (space to ~),
or holding a quote or a backslash, and a folder name with an & that opens no modified UTF-7 section.
Exit 1: no message matched (nothing is moved), the server said NO, the login was refused, or the connection failed.
Exit 0: it prints how many it moved and the two folders.

The argument checks, the test hooks, the dev-mail status check and the login are qa/dev-mail-folder.ps1's (dot-sourced),
and the certificate check its Open-DevMailTls: the chain must end at dev-mail's own CA file, for 127.0.0.1, in date.
There is no way to skip TLS or the check.

Test hooks: QA_EMU swaps emu.ps1 for a fake. QA_DEVMAIL_CA names another CA file to pin and QA_DEVMAIL_PORT swaps port 1993;
each is refused without the other, so the real port always has the real CA and a swapped CA is never used on it.

.EXAMPLE
powershell -NoProfile -File <trusted>/qa/dev-mail-move.ps1 -Subject 'Quarterly report' -From INBOX -To Archive
powershell -NoProfile -File <trusted>/qa/dev-mail-move.ps1 -Subject 'hello' -From INBOX -To '   ' -Account test2@example.org
#>
param(
    [string] $Subject,
    [string] $From,
    [string] $To,
    [string] $Account = 'test@example.org',
    [string] $MailHost = '127.0.0.1'
)
$ErrorActionPreference = 'Stop'
# The folder tool below has parameters of its own that dot-sourcing resets; keep ours.
$moveArgs = @{ Subject = $Subject; From = $From; To = $To; Account = $Account; MailHost = $MailHost }
$moveHas = @{}
foreach ($k in 'Subject', 'From', 'To') { $moveHas[$k] = $PSBoundParameters.ContainsKey($k) }
. (Join-Path $PSScriptRoot 'dev-mail-folder.ps1')
$Subject = $moveArgs.Subject; $From = $moveArgs.From; $To = $moveArgs.To; $Account = $moveArgs.Account; $MailHost = $moveArgs.MailHost
$QaName = 'qa/dev-mail-move'

# ---- the arguments, before dev-mail is touched
Test-DevMailTarget $MailHost $Account
foreach ($k in 'Subject', 'From', 'To') { if (-not $moveHas[$k]) { Exit-Refused "-$k is required." } }
Test-Part $Subject '-Subject'
# A subject of only spaces would match nearly every message (any subject with a space in it).
if (-not $Subject.Trim()) { Exit-Refused '-Subject must hold something other than spaces: only spaces would match nearly every message.' }
Test-Part $From '-From' -Utf7
Test-Part $To '-To' -Utf7
if ($From -ceq $To -or ($From -ieq 'INBOX' -and $To -ieq 'INBOX')) { Exit-Refused "-From and -To must be different folders (both are '$From')." }

$port = Get-DevMailPort
Assert-DevMailRunning

try {
    Connect-DevMail $port $Account
    try { $null = Invoke-Imap "SELECT `"$From`"" } catch { Say "dev-mail refused SELECT of '$From': $($_.Exception.Message)"; exit 1 }
    try { $found = Invoke-Imap "UID SEARCH HEADER Subject `"$Subject`" UNDELETED" } catch { Say "dev-mail refused the search in '$From': $($_.Exception.Message)"; exit 1 }
    $uids = New-Object Collections.Generic.List[string]
    foreach ($l in $found) {
        $m = [regex]::Match($l, '^\* SEARCH((?: \d+)*) *$')
        if ($m.Success) { foreach ($u in ($m.Groups[1].Value -split ' ')) { if ($u) { $uids.Add($u) } } }
    }
    if ($uids.Count -eq 0) { Say "no message in '$From' for $Account has a subject holding '$Subject'; nothing moved."; exit 1 }
    $set = $uids -join ','
    try { $null = Invoke-Imap "UID MOVE $set `"$To`"" }
    catch {
        $why = $_.Exception.Message
        if ($why -notmatch '^BAD') { Say "dev-mail refused the move to '$To': $why"; exit 1 }
        # No MOVE on this server: copy, flag the originals deleted, expunge just those. UID EXPUNGE is UIDPLUS's (RFC 4315),
        # so without it nothing is copied: a plain EXPUNGE would remove other messages flagged deleted too.
        try { $caps = (Invoke-Imap 'CAPABILITY') -join "`n" } catch { $caps = '' }
        if ($caps -notmatch '(?im)^\* CAPABILITY .*\bUIDPLUS\b') { Say "dev-mail has neither MOVE nor UIDPLUS (UID EXPUNGE), so nothing was moved: $why"; exit 1 }
        try { $null = Invoke-Imap "UID COPY $set `"$To`"" } catch { Say "dev-mail refused the copy to '$To', so nothing was moved: $($_.Exception.Message)"; exit 1 }
        $undo = "the originals stay in '$From'; the copies in '$To' are not removed, delete them by hand"
        try { $null = Invoke-Imap "UID STORE $set +FLAGS.SILENT (\Deleted)" } catch { Say "dev-mail refused to flag the originals in '$From' deleted ($undo): $($_.Exception.Message)"; exit 1 }
        try { $null = Invoke-Imap "UID EXPUNGE $set" }
        catch {
            $failWhy = $_.Exception.Message
            # Take the flag back off, so the originals are not lost on the next expunge.
            try { $null = Invoke-Imap "UID STORE $set -FLAGS.SILENT (\Deleted)"; $flag = 'unflagged' } catch { $flag = 'STILL FLAGGED DELETED' }
            Say "dev-mail refused to expunge the originals in '$From' ($undo; the originals are $flag): $failWhy"
            exit 1
        }
    }
    try { $null = Invoke-Imap 'LOGOUT' } catch { }
}
finally {
    Close-DevMail
}
Say "moved $($uids.Count) message(s) from '$From' to '$To' for $Account."
exit 0
