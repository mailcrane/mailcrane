<#
.SYNOPSIS
Puts a throwaway PGP key on the emulator and an encrypted message with an attachment in dev-mail, for QA's checks that need a key (#2975, #2777).

.DESCRIPTION
    scripts/fleet/qa/pgp-fixture.ps1 [-Only key|mail] [-Thread] [-Ref main] [-User test@example.org] [-Serial <adb serial>] [-Config <emulators.json>]
    scripts/fleet/qa/pgp-fixture.ps1 -Clear [-Serial <adb serial>] [-Config <emulators.json>]

QA can't check what needs a PGP key (the Unlock on the crypto banner, #2777: a key that needs the screen lock) without a
key in the app and mail encrypted to it. This is the trusted way to get both. The key and the message are fixtures
checked in at core/crates/mailcrane-pgp/tests/fixtures/qa/ (made with the mailcrane-pgp crate; its tests/qa_fixture.rs
checks that they still decrypt). Every identity is `QA PGP Test <test@example.org>`, the dev-mail account.

What it does, in this order:
  1. The key (unless -Only mail): the device is chosen and checked as in push-files.ps1 (an emulator, never a phone). The
     fixture files are read from -Ref (default main) through the GitHub contents API, never from a working tree, and
     /sdcard/Download/qa-pgp/ is emptied and refilled with qa-pgp.sec.asc (the secret key, locked with the passphrase
     below), qa-pgp.pub.asc and qa-attachment.txt (a placeholder with the attachment's name, see Replace below). A media
     scan follows so the picker lists them. QA imports the secret key through the app's own UI (Settings > Encryption).
  2. The message (unless -Only key): qa-pgp-encrypted.eml, a PGP/MIME message to test@example.org encrypted to that key
     alone, with the text of the mail and a file named qa-attachment.txt inside the ciphertext, is appended to the
     INBOX of dev-mail on 127.0.0.1 (the host is no parameter), unseen. dev-mail's certificate is checked against its own
     CA (AGENTS.md rule 5; the checks are dev-mail-folder.ps1's, which this dot-sources) and the login uses atoms (#2824).
     A second run adds the message again; delete the older one in the app.
     With -Thread, a second encrypted message follows in the same conversation (#3087): the same fixture with new
     outer headers only (its own Message-ID, In-Reply-To and References naming the first, a `Re:` subject), so the
     ciphertext, and the key it needs, are the first one's. For "two locked encrypted messages, one PIN prompt".

Replace (#3087): Android's Save picker asks "Overwrite qa-attachment.txt?" only when an existing file is tapped in its
list, not when its name is typed (a typed name that exists is saved as "qa-attachment (1).txt"). So: Save the
attachment, open Download > qa-pgp, tap qa-attachment.txt in the list, leave the name as it is, and tap Save.

The key's passphrase is `qa-pgp-test-passphrase` (a test value, public on purpose). The screen-lock PIN part is lock.ps1
-Set/-Clear. -Ref is `main`, another branch of this repository (to check the fixtures of an open PR) or a 40-digit commit.

-Clear removes /sdcard/Download/qa-pgp/ and runs the media scan. It leaves the mail alone and says so.

Nothing else on the device is touched: the remote folder is a constant of this script, no parameter names a remote path,
and every remote path goes through Assert-QaRemotePath.

Exit 0: done. 1: the push, the scan check, the fetch or the delivery failed. 2: refused (a bad argument, a phone, a fixture
that isn't what it should be). The argument checks run first and need no device. QA_ADB and QA_GH swap adb and gh for fakes
in the tests.
#>
param(
    [ValidateSet('key', 'mail')] [string] $Only,
    [switch] $Thread,
    [string] $Ref = 'main',
    [switch] $Clear,
    [string] $User = 'test@example.org',
    [int] $Port = 1993,
    # dev-mail's CA certificate (DER or PEM); by default the one in dev-mail's state folder (Get-DevCaPath).
    [string] $CaFile = '',
    [string] $Serial,
    [string] $Config
)
$ErrorActionPreference = 'Stop'
$QaName = 'qa/pgp-fixture'
. (Join-Path $PSScriptRoot 'common.ps1')

# dev-mail-folder.ps1 declares parameters of its own (Name, User, Port, CaFile), which dot-sourcing binds in this scope:
# keep ours first.
$opt = @{ Only = $Only; Thread = [bool] $Thread; Ref = $Ref; Clear = [bool] $Clear; User = $User; Port = $Port; CaFile = $CaFile; Serial = $Serial; Config = $Config; RefGiven = $PSBoundParameters.ContainsKey('Ref'); UserGiven = $PSBoundParameters.ContainsKey('User') }
. (Join-Path $PSScriptRoot '..\dev-mail-folder.ps1')

$RemoteRoot = '/sdcard/Download/qa-pgp'
$FixtureDir = 'core/crates/mailcrane-pgp/tests/fixtures/qa'
$KeyFiles = @('qa-pgp.sec.asc', 'qa-pgp.pub.asc')
$MailFile = 'qa-pgp-encrypted.eml'
# Written by this script, not fetched: a file the Save picker can offer to overwrite (#3087).
$PlaceholderName = 'qa-attachment.txt'
$PlaceholderText = "QA placeholder (#3087): save the encrypted message's attachment over this file to reach the Replace dialog.`n"
$PushNames = @($KeyFiles) + $PlaceholderName
$MaxBytes = 64KB

# A remote path this helper may name: the folder itself, or one name directly under it.
function Assert-QaRemotePath([string] $Path) {
    $ok = ($Path -ceq $RemoteRoot) -or ($Path -cmatch '\A/sdcard/Download/qa-pgp/(?!\.+\z)[A-Za-z0-9._-]+\z')
    if (-not $ok) { Exit-Refused "remote path '$Path' is not under $RemoteRoot. Nothing was done." }
    return $Path
}
function Say([string] $Text) { [Console]::Out.WriteLine("${QaName}: $Text") }

# ---- the arguments, before gh, adb or dev-mail is touched
$ref = [string] $opt.Ref
if ($ref.Length -gt 100 -or $ref -cnotmatch '\A[A-Za-z0-9._/-]+\z' -or $ref -cmatch '(\A|/)\.\.?(/|\z)|//|\A/|/\z|\A-|\.lock\z') {
    Exit-Refused "-Ref '$($ref -replace '[^\x20-\x7e]', '?')' is not a branch name or a commit of this repository."
}
if ($opt.User -cnotmatch '\A[a-z0-9._-]{1,40}@example\.org\z') { Exit-Refused '-User must be a dev-mail account like test@example.org.' }
if ($opt.Port -lt 1 -or $opt.Port -gt 65535) { Exit-Refused '-Port must be 1..65535.' }
if ($opt.Clear -and ($opt.Only -or $opt.RefGiven -or $opt.UserGiven -or $opt.Thread)) { Exit-Refused '-Clear takes no -Only, -Ref, -User or -Thread.' }
if ($opt.Thread -and $opt.Only -eq 'key') { Exit-Refused '-Thread delivers mail; it takes no -Only key.' }
$doKey = $opt.Clear -or $opt.Only -ne 'mail'
$doMail = -not $opt.Clear -and $opt.Only -ne 'key'

# ---- the scan, and what the device lists
function Invoke-QaScan([string] $Device) {
    $a = Invoke-Adb $Device @('shell', 'content', 'call', '--uri', 'content://media/', '--method', 'scan_volume', '--arg', 'external_primary') -KeepErr
    $b = Invoke-Adb $Device @('shell', 'am', 'broadcast', '-a', 'android.intent.action.MEDIA_SCANNER_SCAN_FILE', '-d', "file://$(Assert-QaRemotePath $RemoteRoot)") -KeepErr
    $aBad = ($a.Code -ne 0 -or $a.Out -match 'Error|Exception')
    $bBad = ($b.Code -ne 0 -or $b.Out -match 'Error|Exception')
    if ($aBad -and $bBad) { Say 'warning: the media scan did not run; the document picker still lists the files.' }
}
function Get-QaRemoteNames([string] $Device) {
    $r = Invoke-Adb $Device @('shell', 'ls', '-1', (Assert-QaRemotePath $RemoteRoot)) -KeepErr
    if ($r.Out -match 'No such file or directory') { return ,@() }
    if ($r.Code -ne 0) { return $null }
    return ,@($r.Out -split "`n" | ForEach-Object { $_.Trim() } | Where-Object { $_ })
}

$dev = $null
if ($doKey) { $dev = Resolve-QaDevice $opt.Serial $opt.Config }

if ($opt.Clear) {
    $r = Invoke-Adb $dev @('shell', 'rm', '-rf', (Assert-QaRemotePath $RemoteRoot)) -KeepErr
    if ($r.Code -ne 0) { Say "could not remove $RemoteRoot on ${dev}: $($r.Out)"; exit 1 }
    Invoke-QaScan $dev
    $left = Get-QaRemoteNames $dev
    if ($null -eq $left -or $left.Count -gt 0) { Say "$RemoteRoot is still there after the removal on $dev."; exit 1 }
    Say "removed $RemoteRoot on $dev. The message stays in dev-mail's INBOX; delete it in the app."
    exit 0
}

# ---- the fixtures, from the repository at -Ref
function Invoke-Gh([string[]] $GhArgs) {
    $old = $ErrorActionPreference
    $ErrorActionPreference = 'Continue'
    try {
        $out = & $ghExe @GhArgs 2>$null
        $code = $LASTEXITCODE
    } finally { $ErrorActionPreference = $old }
    if ($code -ne 0) { return $null }
    return (@($out) -join "`n")
}
function Get-Fixture([string] $Name) {
    $path = "$FixtureDir/$Name"
    $raw = Invoke-Gh @('api', "repos/$QaRepo/contents/${path}?ref=$ref")
    if ($null -eq $raw) { Exit-Refused "can't read $path at '$ref' (it isn't there, or gh failed). Nothing was done." }
    try { $o = $raw | ConvertFrom-Json } catch { Exit-Refused "can't read $path at '$ref'. Nothing was done." }
    if ("$($o.type)" -ne 'file' -or "$($o.encoding)" -ne 'base64') { Exit-Refused "$path is not a plain file the API returned. Nothing was done." }
    $size = [long] $o.size
    if ($size -lt 1 -or $size -gt $MaxBytes) { Exit-Refused "$path is $size bytes; the limit is $MaxBytes. Nothing was done." }
    try { $bytes = [Convert]::FromBase64String(("$($o.content)" -replace '\s', '')) } catch { Exit-Refused "$path has unreadable content. Nothing was done." }
    if ($bytes.Length -ne $size) { Exit-Refused "$path's content is not the size the API reported. Nothing was done." }
    return $bytes
}
function Get-Head([byte[]] $Bytes) { return [Text.Encoding]::ASCII.GetString($Bytes, 0, [Math]::Min(60, $Bytes.Length)) }

$keyBytes = @{}
$mailBytes = $null
if ($doKey) {
    foreach ($n in $KeyFiles) { $keyBytes[$n] = Get-Fixture $n }
    if (-not (Get-Head $keyBytes['qa-pgp.sec.asc']).StartsWith('-----BEGIN PGP PRIVATE KEY BLOCK-----')) { Exit-Refused 'qa-pgp.sec.asc is not a PGP private key block. Nothing was done.' }
    if (-not (Get-Head $keyBytes['qa-pgp.pub.asc']).StartsWith('-----BEGIN PGP PUBLIC KEY BLOCK-----')) { Exit-Refused 'qa-pgp.pub.asc is not a PGP public key block. Nothing was done.' }
}
if ($doMail) {
    $mailBytes = Get-Fixture $MailFile
    if (-not (Get-Head $mailBytes).StartsWith('From: ')) { Exit-Refused "$MailFile is not a message. Nothing was done." }
}

# The reply for -Thread (#3087): the fixture's outer header block with a new Message-ID, a `Re:` subject, and
# In-Reply-To and References naming the fixture's Message-ID. The body, the PGP/MIME parts, is the fixture's, byte for
# byte. $null when the header block hasn't exactly one Message-ID and one Subject to work from.
function New-QaReply([byte[]] $Bytes) {
    $latin1 = [Text.Encoding]::GetEncoding(28591)
    $text = $latin1.GetString($Bytes)
    $m = [regex]::Match($text, '\r?\n\r?\n')
    if (-not $m.Success) { return $null }
    $head = $text.Substring(0, $m.Index)
    $rest = $text.Substring($m.Index)
    $nl = if ($m.Value.StartsWith("`r")) { "`r`n" } else { "`n" }
    $ids = [regex]::Matches($head, '(?im)^Message-ID:[ \t]*(<[^<>\s]+>)[ \t]*\r?$')
    $subjects = [regex]::Matches($head, '(?im)^Subject:[ \t]*(.*?)\r?$')
    if ($ids.Count -ne 1 -or $subjects.Count -ne 1 -or $head -match '(?im)^(In-Reply-To|References):') { return $null }
    $first = $ids[0].Groups[1].Value
    $reply = $first -replace '@', '-reply@'
    $head = $head.Remove($ids[0].Index, $ids[0].Length).Insert($ids[0].Index, "Message-ID: $reply${nl}In-Reply-To: $first${nl}References: $first")
    $s = [regex]::Match($head, '(?im)^Subject:[ \t]*(.*?)\r?$')
    $head = $head.Remove($s.Index, $s.Length).Insert($s.Index, "Subject: Re: $($s.Groups[1].Value)")
    return $latin1.GetBytes($head + $rest)
}
$replyBytes = $null
if ($doMail -and $opt.Thread) {
    $replyBytes = New-QaReply $mailBytes
    if ($null -eq $replyBytes) { Exit-Refused "$MailFile has no single Message-ID and Subject to reply to (or already has In-Reply-To or References). Nothing was done." }
}

# ---- 1. the key onto the emulator
if ($doKey) {
    $work = Join-Path ([IO.Path]::GetTempPath()) "qa-pgp-fixture-$([guid]::NewGuid().ToString('N'))"
    $local = Join-Path $work 'qa-pgp'
    try {
        New-Item -ItemType Directory -Force $local | Out-Null
        foreach ($n in $KeyFiles) { [IO.File]::WriteAllBytes((Join-Path $local $n), $keyBytes[$n]) }
        [IO.File]::WriteAllBytes((Join-Path $local $PlaceholderName), [Text.Encoding]::ASCII.GetBytes($PlaceholderText))
        $r = Invoke-Adb $dev @('shell', 'rm', '-rf', (Assert-QaRemotePath $RemoteRoot)) -KeepErr
        if ($r.Code -ne 0) { Say "could not empty ${RemoteRoot}: $($r.Out)"; exit 1 }
        $r = Invoke-Adb $dev @('push', $local, '/sdcard/Download/') -KeepErr
        if ($r.Code -ne 0) { Say "adb push failed on ${dev}: $($r.Out)"; exit 1 }
        Invoke-QaScan $dev
        $names = Get-QaRemoteNames $dev
        if ($null -eq $names -or $names.Count -ne $PushNames.Count) {
            Say "expected $($PushNames.Count) files in $RemoteRoot on $dev, found $(if ($null -eq $names) { 'no listing' } else { $names.Count })."
            exit 1
        }
        Say "pushed $($PushNames -join ', ') to $RemoteRoot on $dev (the secret key's passphrase is qa-pgp-test-passphrase). For the Replace dialog, tap $PlaceholderName in the Save picker's list; don't type its name."
    }
    finally { Remove-Item -LiteralPath $work -Recurse -Force -ErrorAction SilentlyContinue }
}
if (-not $doMail) { exit 0 }

# ---- 2. the message into dev-mail: TLS against its own CA, LOGIN with atoms, one APPEND, unseen
function ConvertTo-CrLf([byte[]] $Bytes) {
    $latin1 = [Text.Encoding]::GetEncoding(28591)
    return $latin1.GetBytes(([regex]::Replace($latin1.GetString($Bytes), '(?<!\r)\n', "`r`n")))
}
try {
    $client = [Net.Sockets.TcpClient]::new()
    try {
        $iar = $client.BeginConnect('127.0.0.1', $opt.Port, $null, $null)
        $hint = "dev-mail is not answering on 127.0.0.1:$($opt.Port); start it with <trusted>/emu.ps1 dev-mail start"
        if (-not $iar.AsyncWaitHandle.WaitOne(5000)) { throw "$hint (no answer in 5 s)" }
        try { $client.EndConnect($iar) } catch { throw "$hint ($($_.Exception.Message))" }
        $client.ReceiveTimeout = 30000
        $client.SendTimeout = 30000
        $ca = $opt.CaFile
        if (-not $ca) { $ca = Get-DevCaPath }
        if (-not $ca -or -not (Test-Path -LiteralPath $ca -PathType Leaf)) { throw "dev-mail's CA file isn't there ($ca); start dev-mail once with <trusted>/emu.ps1 dev-mail start, which makes it" }
        $script:CaCert = [Security.Cryptography.X509Certificates.X509Certificate2]::new($ca)
        $ssl = [Net.Security.SslStream]::new($client.GetStream(), $false, ([Net.Security.RemoteCertificateValidationCallback] { param($s, $c, $ch, $e) $c -ne $null -and (Test-DevServerCert ([Security.Cryptography.X509Certificates.X509Certificate2]::new($c)) $script:CaCert) }))
        $ssl.AuthenticateAsClient('127.0.0.1', $null, (Get-TlsProtocols), $false)

        $tagN = 0
        function Read-ImapLine {
            $buf = New-Object Collections.Generic.List[byte]
            while ($true) {
                $b = $ssl.ReadByte()
                if ($b -lt 0) { throw 'dev-mail closed the connection' }
                if ($b -eq 10) { break }
                $buf.Add([byte]$b)
            }
            return ([Text.Encoding]::UTF8.GetString($buf.ToArray())).TrimEnd("`r")
        }
        function Send-Bytes([byte[]] $Bytes) { $ssl.Write($Bytes, 0, $Bytes.Length); $ssl.Flush() }
        function Invoke-Imap([string] $Command, [byte[]] $Literal) {
            $script:tagN++
            $tag = "p$($script:tagN)"
            Send-Bytes ([Text.Encoding]::ASCII.GetBytes("$tag $Command`r`n"))
            if ($null -ne $Literal) {
                # Untagged lines may come before the continuation.
                do { $go = Read-ImapLine } while ($go.StartsWith('*'))
                if ($go -notmatch '^\+') { return $go }
                Send-Bytes ([byte[]]($Literal + [byte[]](13, 10)))
            }
            while ($true) {
                $l = Read-ImapLine
                if ($l.StartsWith("$tag ")) { return $l }
            }
        }

        $greeting = Read-ImapLine
        if ($greeting -notmatch '^\* (OK|PREAUTH)') { throw "unexpected greeting: $greeting" }
        # Atoms, not quoted strings (#2824): dev-mail compares the account name's bytes.
        $login = Invoke-Imap "LOGIN $($opt.User) password"
        if ($login -notmatch '^p\d+ OK') { throw "login refused: $login" }
        $body = ConvertTo-CrLf $mailBytes
        $answer = Invoke-Imap "APPEND INBOX {$($body.Length)}" $body
        if ($answer -notmatch '^p\d+ OK') { throw "dev-mail refused the message: $answer" }
        if ($null -ne $replyBytes) {
            $body = ConvertTo-CrLf $replyBytes
            $answer = Invoke-Imap "APPEND INBOX {$($body.Length)}" $body
            if ($answer -notmatch '^p\d+ OK') { throw "dev-mail refused the reply (the first message was delivered): $answer" }
        }
        try { $null = Invoke-Imap 'LOGOUT' } catch { }
    } finally { $client.Close() }
    Say "delivered $MailFile to $($opt.User) INBOX (unseen): an encrypted message with the attachment qa-attachment.txt, for the key pushed above."
    if ($null -ne $replyBytes) { Say 'delivered its encrypted reply too, in the same conversation (-Thread): two locked messages for one PIN prompt.' }
    exit 0
} catch {
    [Console]::Error.WriteLine("${QaName}: $($_.Exception.Message)")
    Say 'the message was not delivered.'
    exit 1
}
