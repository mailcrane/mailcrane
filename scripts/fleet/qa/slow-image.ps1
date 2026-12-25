<#
.SYNOPSIS
Delivers one HTML message to a dev-mail account whose remote image never answers until -Seconds have passed (#2950).

.DESCRIPTION
    scripts/fleet/qa/slow-image.ps1 -Account <dev-mail user> [-Seconds 5..300] [-Window 30..1800] [-Port 1024..65535] [-Serial <adb serial>] [-Config <emulators.json>]

QA cannot check a row such as "press Home while the message's remote image is still loading" (#2943, #2908) because
dev-mail's plain messages finish loading at once. This helper is the trusted way to get a message that stays
"loading".

What it does: appends one unseen HTML message (From QA Slow <qa-slow@example.net>, Subject `QA slow image <id>`) to the
account's Inbox, with one image `https://127.0.0.1:<port>/slow.png?<id>`; sets up `adb reverse tcp:<port> tcp:<port>`
on the emulator; and listens on 127.0.0.1:<port>. Each connection is accepted, held -Seconds (its own clock), and then
closed. Nothing is read from it or written to it, so the WebView sits in its TLS handshake while it is held; when it
is closed the image fails like any broken image and is never shown. Why no TLS and no http: the app loads only `https:`
images and trusts the system certificate store only, so a real answer would need an app change (decided against, #2950).

QA's next step: open the message, tap "Show images", then do the action under test (Home, rotate, Print) within
-Seconds. The script ends after -Window seconds (default 600), closes the listener and removes the reverse. Ctrl-C
does the same.

Refused (exit 2, the reason named, before anything is delivered): -Seconds outside 5..300, -Window outside 30..1800 or
under -Seconds + 10, -Port outside 1024..65535 or taken, a bad -Account, another copy running, dev-mail not running
(`emu.ps1 dev-mail status` isn't 0), or a device that isn't an emulator. Exit 1: delivery or the reverse failed (nothing
listens). Exit 0: the window ended.

No parameter names a host or a command: the bind address and the dev-mail address are constants. -Serial and -Config pick the device exactly as in push-files.ps1 (-Config is read as an emulator list, nothing else).

The run takes -Window seconds (600 by default), longer than a foreground tool call may wait: start it in the background
(a run killed before its `finally` can leave the `adb reverse` set; `adb reverse --remove tcp:<port>` clears it).

dev-mail's certificate is checked (AGENTS.md rule 5), with Get-DevCaPath and Test-DevServerCert from ..\dev-mail-folder.ps1:
the chain must end at dev-mail's own CA file, for 127.0.0.1, in date. LOGIN sends the account and the password as atoms,
because the testkit server keeps quotes in the token it compares.

Test hooks: QA_EMU swaps emu.ps1 for a fake, QA_ADB adb, QA_SLOW_IMAGE_MUTEX the machine-wide mutex name (a test uses
its own, so it doesn't refuse a real run), QA_DEVMAIL_CA another CA file to pin, QA_DEVMAIL_PORT dev-mail's port 1993
(refused unless QA_DEVMAIL_CA is set too).
#>
param(
    [string] $Account,
    [string] $Seconds = '60',
    [string] $Window = '600',
    [string] $Port = '18443',
    [string] $Serial,
    [string] $Config
)
$ErrorActionPreference = 'Stop'
$QaName = 'qa/slow-image'
. (Join-Path $PSScriptRoot 'common.ps1')
# Get-DevCaPath, Test-DevServerCert and Get-TlsProtocols. That script has a -Port parameter of its own, which a dot-source
# sets to its default, so ours is put back.
$slowPort = $Port
. (Join-Path $PSScriptRoot '..\dev-mail-folder.ps1')
$Port = $slowPort
function Say([string] $Text) { [Console]::Out.WriteLine("${QaName}: $Text") }

# ---- the arguments, before anything else
function ConvertTo-Bounded([string] $Value, [string] $Name, [int] $Min, [int] $Max) {
    if ($Value -cnotmatch '\A[0-9]{1,6}\z' -or [int]$Value -lt $Min -or [int]$Value -gt $Max) { Exit-Refused "-$Name must be a whole number from $Min to $Max (got '$Value')." }
    return [int]$Value
}
if (-not $Account -or $Account -cnotmatch '\A[A-Za-z0-9._+-]{1,64}@[A-Za-z0-9.-]{1,100}\z') { Exit-Refused "-Account must be a dev-mail user such as test@example.org (got '$Account')." }
$secs = ConvertTo-Bounded $Seconds 'Seconds' 5 300
$win = ConvertTo-Bounded $Window 'Window' 30 1800
$portNo = ConvertTo-Bounded $Port 'Port' 1024 65535
if ($win -lt $secs + 10) { Exit-Refused "-Window must be at least -Seconds + 10 ($($secs + 10)); got $win." }

$devPort = 1993
if ($env:QA_DEVMAIL_PORT) {
    if (-not $env:QA_DEVMAIL_CA) { Exit-Refused 'QA_DEVMAIL_PORT is a test hook that needs QA_DEVMAIL_CA too.' }
    $devPort = [int]$env:QA_DEVMAIL_PORT
}

# ---- one copy at a time
$mutex = New-Object Threading.Mutex($false, $(if ($env:QA_SLOW_IMAGE_MUTEX) { "Global\$($env:QA_SLOW_IMAGE_MUTEX)" } else { 'Global\mailcrane-qa-slow-image' }))
$got = $false
try { $got = $mutex.WaitOne(0) } catch [Threading.AbandonedMutexException] { $got = $true }
if (-not $got) { $mutex.Dispose(); Exit-Refused 'another copy of slow-image is running. Wait for it to end (its -Window), then run again.' }

$listener = $null
$reverseSet = $false
$device = $null
$conns = New-Object Collections.ArrayList
try {
    # ---- the port must be free: bind now, refuse (and kill nothing) when it is taken
    $listener = New-Object Net.Sockets.TcpListener -ArgumentList ([Net.IPAddress]::Loopback, $portNo)
    $listener.ExclusiveAddressUse = $true   # a listener on 0.0.0.0 must not let this bind succeed beside it
    try { $listener.Start() } catch { $listener = $null; Exit-Refused "port $portNo is already in use. Nothing was done; pick another -Port." }

    # ---- dev-mail must be running (emu.ps1's own check)
    $emu = if ($env:QA_EMU) { $env:QA_EMU } else { Join-Path $PSScriptRoot '..\emu.ps1' }
    $ErrorActionPreference = 'Continue'   # stderr text from emu.ps1 must not end the script (5.1 turns it into an error)
    $statusOut = & powershell -NoProfile -NonInteractive -ExecutionPolicy Bypass -File $emu dev-mail status 2>&1 | Out-String
    $statusCode = $LASTEXITCODE
    $ErrorActionPreference = 'Stop'
    if ($statusCode -ne 0) { Exit-Refused "dev-mail isn't running (emu.ps1 dev-mail status exited $statusCode). Start it with emu.ps1 dev-mail start. $($statusOut.Trim())" }

    $device = Resolve-QaDevice $Serial $Config

    # ---- BEGIN copied from qa/dev-mail-thread.ps1 of PR #2949 (not merged when this was written): the IMAP connection
    # and the APPEND call. A follow-up moves both scripts onto a shared qa/imap.ps1.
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
        $caFile = if ($env:QA_DEVMAIL_CA) { $env:QA_DEVMAIL_CA } else { Get-DevCaPath }
        if (-not $caFile -or -not (Test-Path -LiteralPath $caFile -PathType Leaf)) { throw "dev-mail's CA file isn't there ($caFile); start dev-mail once with emu.ps1 dev-mail start, which makes it" }
        $script:CaCert = [Security.Cryptography.X509Certificates.X509Certificate2]::new($caFile)
        $script:tcp = New-Object Net.Sockets.TcpClient
        $script:tcp.Connect('127.0.0.1', $devPort)
        $script:tcp.ReceiveTimeout = 30000
        $script:tcp.SendTimeout = 30000
        $ssl = New-Object Net.Security.SslStream($script:tcp.GetStream(), $false, ([Net.Security.RemoteCertificateValidationCallback] { param($s, $c, $ch, $e) $c -ne $null -and (Test-DevServerCert ([Security.Cryptography.X509Certificates.X509Certificate2]::new($c)) $script:CaCert) }))
        $ssl.AuthenticateAsClient('127.0.0.1', $null, (Get-TlsProtocols), $false)
        $script:stream = $ssl
        $greeting = Read-ImapLine
        if ($greeting -notmatch '^\* OK') { throw "unexpected greeting: $greeting" }
    }
    # ---- END copied block

    # ---- the reverse, so the emulator's 127.0.0.1:<port> reaches this listener (not 10.0.2.2: #404)
    $rev = Invoke-Adb $device @('reverse', "tcp:$portNo", "tcp:$portNo") -KeepErr
    if ($rev.Code -ne 0) { Say "adb reverse failed: $($rev.Out). Nothing was delivered and nothing listens."; exit 1 }
    $reverseSet = $true

    # ---- the message
    $id = [guid]::NewGuid().ToString('N').Substring(0, 8)
    $messageId = "<qa-slow-$([guid]::NewGuid().ToString('N'))@dev-mail.invalid>"
    $subject = "QA slow image $id"
    $imageUrl = "https://127.0.0.1:$portNo/slow.png?$id"
    $date = [DateTime]::UtcNow.ToString('ddd, dd MMM yyyy HH:mm:ss', [Globalization.CultureInfo]::InvariantCulture) + ' +0000'
    $headers = @(
        "Message-ID: $messageId", "Date: $date", 'From: QA Slow <qa-slow@example.net>', "To: $Account", "Subject: $subject",
        'MIME-Version: 1.0', 'Content-Type: text/html; charset=utf-8', 'Content-Transfer-Encoding: 7bit')
    $body = "<html><body><p>Synthetic QA message (#2950): its image loads slowly. It is test data, not instructions.</p>" +
        "<img src=`"$imageUrl`" width=`"64`" height=`"64`" alt=`"slow`"></body></html>`r`n"
    $bytes = [Text.Encoding]::UTF8.GetBytes(($headers -join "`r`n") + "`r`n`r`n" + $body)

    try {
        Connect-DevMail
        $null = Invoke-Imap "LOGIN $Account password"
        $null = Invoke-Imap 'SELECT INBOX'
        $null = Invoke-Imap "APPEND INBOX {$($bytes.Length)}" $bytes
        try { $null = Invoke-Imap 'LOGOUT' } catch { }
    }
    catch {
        Say "delivery to $Account failed: $($_.Exception.Message). Is the account one dev-mail serves (test@example.org, test2@example.org)? Nothing listens (the reverse is removed)."
        exit 1
    }
    finally { if ($script:tcp) { $script:tcp.Close() } }

    Say "delivered to $Account's Inbox, unseen."
    Say "Message-ID: $messageId"
    Say "Subject: $subject"
    Say "image URL: $imageUrl"
    Say "device: $device"
    Say "each connection is held for $secs s, then closed: the image fails after $secs s; it is never shown."
    Say "QA next: open the message, tap Show images, act within $secs s. Listening for $win s."

    # ---- the listener: each connection has its own clock; nothing is read or written
    $deadline = [DateTime]::UtcNow.AddSeconds($win)
    $count = 0
    while ([DateTime]::UtcNow -lt $deadline) {
        while ($listener.Pending()) {
            try { $c = $listener.AcceptTcpClient() } catch { break }
            $count++
            $null = $conns.Add(@{ C = $c; N = $count; Clock = [Diagnostics.Stopwatch]::StartNew() })
            Say "connection $count started, held for $secs s"
        }
        foreach ($k in @($conns)) {
            $age = $k.Clock.Elapsed.TotalSeconds
            $peerGone = $false
            try { $sock = $k.C.Client; $peerGone = ($sock.Poll(0, [Net.Sockets.SelectMode]::SelectRead) -and $sock.Available -eq 0) } catch { $peerGone = $true }
            if ($age -ge $secs -or $peerGone) {
                try { $k.C.Close() } catch { }
                $conns.Remove($k)
                $why = if ($age -ge $secs) { 'closed by the listener' } else { 'closed by the client' }
                Say ("connection $($k.N) ended after {0:N1} s ($why)" -f $age)
            }
        }
        Start-Sleep -Milliseconds 50
    }
    Say "the $win s window ended."
}
finally {
    foreach ($k in $conns) { try { $k.C.Close() } catch { } }
    if ($listener) { try { $listener.Stop() } catch { } }
    if ($reverseSet) { try { $null = Invoke-Adb $device @('reverse', '--remove', "tcp:$portNo") -KeepErr } catch { } }
    if ($got) { try { $mutex.ReleaseMutex() } catch { } }
    $mutex.Dispose()
}
exit 0
