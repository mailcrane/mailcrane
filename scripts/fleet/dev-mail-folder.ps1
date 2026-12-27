<#
.SYNOPSIS
Creates one folder with a chosen name in a dev-mail account, for QA's test states (#2818).
.DESCRIPTION
QA needs folders a fixture can't give it: a name made only of combining marks (`&AwEDAQ-`), `Zeta` beside it, a name with
accents. The unattended QA seat may not run an inline interpreter (#2770), so this is the trusted-copy script it runs
instead: `powershell -NoProfile -File <trusted>/dev-mail-folder.ps1 -Name '&AwEDAQ-'`.

The name is given one of three ways (exactly one):
  -Name        the IMAP name as it goes on the wire, in modified UTF-7 (RFC 3501 §5.1.3): `&AwEDAQ-`, `Zeta`, `Caf&AOk-`.
  -Unicode     the name as text; it is converted. A shell may mangle non-ASCII text on the way in, so for a mark or a
               character that must be exact use -CodePoints.
  -CodePoints  the name as hexadecimal code points, comma separated: `0301,0301` is the name `&AwEDAQ-`; `005A,0065` is `Ze`.
Quote the value: `&` starts a command in a shell.

It talks to the local dev-mail only: the host is fixed at 127.0.0.1 (never a parameter), the user must be a
`<name>@example.org` dev account, and the password is dev-mail's published one. It logs in, sends one CREATE, and logs out.
An existing folder is not an error (exit 0, it says so), so a state can be set up again. Exit 0: the folder exists. Exit 1:
refused (a bad name, dev-mail not running, the server said NO).
.EXAMPLE
powershell -NoProfile -File <trusted>/dev-mail-folder.ps1 -Name '&AwEDAQ-'
powershell -NoProfile -File <trusted>/dev-mail-folder.ps1 -Name 'Zeta' -User test2@example.org
powershell -NoProfile -File <trusted>/dev-mail-folder.ps1 -CodePoints '0301,0301'
#>
param(
    [string] $Name = '',
    [string] $Unicode = '',
    [string] $CodePoints = '',
    [string] $User = 'test@example.org',
    [int] $Port = 1993,
    # dev-mail's CA certificate (DER or PEM); by default the one in dev-mail's state folder (see Get-DevCaPath).
    [string] $CaFile = ''
)
$ErrorActionPreference = 'Stop'

# The Unicode text -> modified UTF-7: printable ASCII stays (& becomes &-), any other run is &, its UTF-16BE bytes in base64
# with / written as ',' and no padding, then -.
function ConvertTo-ModifiedUtf7([string] $Text) {
    $sb = [System.Text.StringBuilder]::new()
    $run = [System.Text.StringBuilder]::new()
    $flush = {
        if ($run.Length -gt 0) {
            $bytes = [Text.Encoding]::BigEndianUnicode.GetBytes($run.ToString())
            [void]$sb.Append('&').Append(([Convert]::ToBase64String($bytes).TrimEnd('=') -replace '/', ',')).Append('-')
            [void]$run.Clear()
        }
    }
    foreach ($ch in $Text.ToCharArray()) {
        if ($ch -eq '&') { & $flush; [void]$sb.Append('&-') }
        elseif ([int]$ch -ge 0x20 -and [int]$ch -le 0x7e) { & $flush; [void]$sb.Append($ch) }
        else { [void]$run.Append($ch) }
    }
    & $flush
    return $sb.ToString()
}

# The text a code point list names; throws on anything that is not a code point.
function ConvertFrom-CodePoints([string] $List) {
    $sb = [System.Text.StringBuilder]::new()
    foreach ($p in ($List -split ',')) {
        $h = $p.Trim() -replace '^(U\+|0x)', ''
        if ($h -notmatch '^[0-9A-Fa-f]{1,6}$') { throw "'$p' is not a hexadecimal code point" }
        $cp = [Convert]::ToInt32($h, 16)
        if ($cp -lt 0x20 -or $cp -gt 0x10FFFF -or ($cp -ge 0xD800 -and $cp -le 0xDFFF) -or ($cp -ge 0x7f -and $cp -le 0x9f)) { throw "U+$h is not a usable code point (a control character or a surrogate)" }
        [void]$sb.Append([char]::ConvertFromUtf32($cp))
    }
    return $sb.ToString()
}

# The name on the wire must be one quoted IMAP string: modified UTF-7 is printable ASCII, and the quote, the backslash and
# any control character are the ones that could break out of it.
function Test-WireName([string] $Wire) {
    return ($Wire.Length -ge 1 -and $Wire.Length -le 200 -and $Wire -cmatch '^[\x20-\x7e]+$' -and $Wire -notmatch '["\\]' -and $Wire -cne 'INBOX')
}

# One CREATE on an open stream, after the greeting: LOGIN, CREATE, LOGOUT. Returns @{ Ok; Existed; Message }.
function Invoke-ImapCreate([IO.Stream] $Stream, [string] $UserName, [string] $Password, [string] $Wire) {
    $reader = [IO.StreamReader]::new($Stream, [Text.Encoding]::ASCII)
    $writer = [IO.StreamWriter]::new($Stream, [Text.Encoding]::ASCII)
    $writer.NewLine = "`r`n"
    $writer.AutoFlush = $true
    $greeting = $reader.ReadLine()
    if ($greeting -notmatch '^\* (OK|PREAUTH)') { return @{ Ok = $false; Existed = $false; Message = "unexpected greeting: $greeting" } }
    $state = @{ Tag = 0 }
    $send = {
        param([string] $Line)
        $state.Tag++
        $t = "a$($state.Tag)"
        $writer.WriteLine("$t $Line")
        while ($true) {
            $l = $reader.ReadLine()
            if ($null -eq $l) { return "$t NO connection closed" }
            if ($l.StartsWith("$t ")) { return $l }
        }
    }
    # Atoms, not quoted strings: dev-mail's testkit keeps a token's quotes and compares the account name's bytes (#2824), so
    # `"test@example.org"` would never match. The name and the password are dev-mail's own, with nothing in them to quote.
    $login = & $send "LOGIN $UserName $Password"
    if ($login -notmatch '^a\d+ OK') { return @{ Ok = $false; Existed = $false; Message = "login refused: $login" } }
    $create = & $send "CREATE `"$Wire`""
    $null = & $send 'LOGOUT'
    if ($create -match '^a\d+ OK') { return @{ Ok = $true; Existed = $false; Message = $create } }
    if ($create -match '\[ALREADYEXISTS\]') { return @{ Ok = $true; Existed = $true; Message = $create } }
    return @{ Ok = $false; Existed = $false; Message = $create }
}

# dev-mail's CA file: the state folder `cargo xtask dev-mail` keeps inside the git directory every worktree shares
# (<git common dir>/mailcrane-dev-mail/), else the checkout's own .dev-mail/ (core/xtask/src/devmail.rs state_dir).
function Get-DevCaPath {
    # From the trusted copy (start-fleet puts a .trusted-copy marker in it) the script's folder is no checkout, so the
    # repository is the caller's, found from the working directory, as emu.ps1 does (#2594). Otherwise: this script's own checkout.
    $base = $PSScriptRoot
    if (Test-Path -LiteralPath (Join-Path $PSScriptRoot '.trusted-copy') -PathType Leaf) { $base = (Get-Location).ProviderPath }
    $oldPref = $ErrorActionPreference
    $ErrorActionPreference = 'Continue'
    try {
        $common = "$(& git -C $base rev-parse --path-format=absolute --git-common-dir 2>$null)".Trim() -replace '\\', '/'
        if ($LASTEXITCODE -eq 0 -and $common) {
            $shared = Join-Path $common 'mailcrane-dev-mail/mailcrane-dev-ca.crt'
            if (Test-Path -LiteralPath $shared -PathType Leaf) { return $shared }
        }
        $top = "$(& git -C $base rev-parse --show-toplevel 2>$null)".Trim()
        if ($top) { return (Join-Path $top '.dev-mail/mailcrane-dev-ca.crt') }
    } finally { $ErrorActionPreference = $oldPref }
    return ''
}

# True when $Cert chains to $Ca and to nothing else, for the name 127.0.0.1 (#2824, AGENTS.md rule 5): the chain is built
# with the CA as the only extra certificate, no revocation lookup, and the one tolerated status is "root not trusted by the
# system" (the CA is ours, not Windows'); then the chain's root must be $Ca itself. Expiry, a bad signature, a wrong name
# or any other chain error is a no.
function Test-DevServerCert([Security.Cryptography.X509Certificates.X509Certificate2] $Cert, [Security.Cryptography.X509Certificates.X509Certificate2] $Ca) {
    try {
        $chain = [Security.Cryptography.X509Certificates.X509Chain]::new()
        $chain.ChainPolicy.RevocationMode = [Security.Cryptography.X509Certificates.X509RevocationMode]::NoCheck
        $chain.ChainPolicy.VerificationFlags = [Security.Cryptography.X509Certificates.X509VerificationFlags]::AllowUnknownCertificateAuthority
        [void]$chain.ChainPolicy.ExtraStore.Add($Ca)
        [void]$chain.Build($Cert)
        foreach ($st in $chain.ChainStatus) { if ($st.Status -ne [Security.Cryptography.X509Certificates.X509ChainStatusFlags]::UntrustedRoot) { return $false } }
        $n = $chain.ChainElements.Count
        if ($n -lt 2) { return $false }
        if ($chain.ChainElements[$n - 1].Certificate.Thumbprint -ne $Ca.Thumbprint) { return $false }
        $now = [datetime]::Now
        if ($Cert.NotBefore -gt $now -or $Cert.NotAfter -lt $now) { return $false }
        $san = $Cert.Extensions | Where-Object { $_.Oid.Value -eq '2.5.29.17' } | Select-Object -First 1
        if (-not $san -or $san.Format($false) -notmatch '(^|,\s*)(IP Address|IP)[=:]127\.0\.0\.1(,|$)') { return $false }
        return $true
    } catch { return $false }
}

# TLS 1.2, and 1.3 where this .NET knows it: Windows PowerShell 5.1 can default to TLS 1.0 (#2824).
function Get-TlsProtocols {
    $p = [Security.Authentication.SslProtocols]::Tls12
    if ([Enum]::GetNames([Security.Authentication.SslProtocols]) -contains 'Tls13') { $p = $p -bor [Security.Authentication.SslProtocols]::Tls13 }
    return $p
}

# One TLS connection to dev-mail's IMAP port with the same certificate check as below (#2948: qa/dev-mail-thread.ps1 uses it, and this
# file is where the network type names may sit). Returns the client and the SslStream; the caller closes the client.
function Open-DevMailTls([int] $Port, [string] $CaFile, [int] $TimeoutMs = 30000) {
    if (-not $CaFile) { $CaFile = Get-DevCaPath }
    if (-not $CaFile -or -not (Test-Path -LiteralPath $CaFile -PathType Leaf)) { throw "dev-mail's CA file isn't there ($CaFile); start dev-mail once with <trusted>/emu.ps1 dev-mail start, which makes it" }
    $script:CaCert = [Security.Cryptography.X509Certificates.X509Certificate2]::new($CaFile)
    $client = [Net.Sockets.TcpClient]::new()
    try {
        $client.Connect('127.0.0.1', $Port)
        $client.ReceiveTimeout = $TimeoutMs
        $client.SendTimeout = $TimeoutMs
        $ssl = [Net.Security.SslStream]::new($client.GetStream(), $false, ([Net.Security.RemoteCertificateValidationCallback] { param($s, $c, $ch, $e) $c -ne $null -and (Test-DevServerCert ([Security.Cryptography.X509Certificates.X509Certificate2]::new($c)) $script:CaCert) }))
        $ssl.AuthenticateAsClient('127.0.0.1', $null, (Get-TlsProtocols), $false)
    } catch { $client.Close(); throw }
    return [pscustomobject]@{ Client = $client; Stream = $ssl }
}

if ($MyInvocation.InvocationName -eq '.') { return }

try {
    $given = @(@($Name, $Unicode, $CodePoints) | Where-Object { $_ }).Count
    if ($given -ne 1) { throw 'give exactly one of -Name (modified UTF-7), -Unicode or -CodePoints' }
    if ($User -cnotmatch '^[a-z0-9._-]{1,40}@example\.org$') { throw "-User must be a dev-mail account like test@example.org (got '$User')" }
    if ($Port -lt 1 -or $Port -gt 65535) { throw '-Port must be 1..65535' }
    $wire = if ($Name) { $Name } elseif ($Unicode) { ConvertTo-ModifiedUtf7 $Unicode } else { ConvertTo-ModifiedUtf7 (ConvertFrom-CodePoints $CodePoints) }
    if (-not (Test-WireName $wire)) { throw "the folder name '$wire' is not usable (printable ASCII modified UTF-7, no quote or backslash, not INBOX, at most 200 characters)" }
    # Modified UTF-7 must itself be valid: every & opens a section that ends with -.
    if ($wire -cmatch '&(?![A-Za-z0-9+,]*-)') { throw "the folder name '$wire' is not valid modified UTF-7 (an & with no closing -)" }
    $client = [Net.Sockets.TcpClient]::new()
    try {
        $iar = $client.BeginConnect('127.0.0.1', $Port, $null, $null)
        if (-not $iar.AsyncWaitHandle.WaitOne(5000) -or -not $client.Connected) { throw "dev-mail is not answering on 127.0.0.1:$Port; start it with <trusted>/emu.ps1 dev-mail start" }
        $client.EndConnect($iar)
        $client.ReceiveTimeout = 15000
        $client.SendTimeout = 15000
        # dev-mail's certificate is signed by its own CA, which the xtask keeps in its state folder: the chain must end at that file's
        # certificate and the name must be 127.0.0.1 (AGENTS.md rule 5), so another process on the port can't be handed the password.
        if (-not $CaFile) { $CaFile = Get-DevCaPath }
        if (-not $CaFile -or -not (Test-Path -LiteralPath $CaFile -PathType Leaf)) { throw "dev-mail's CA file isn't there ($CaFile); start dev-mail once with <trusted>/emu.ps1 dev-mail start, which makes it" }
        $script:CaCert = [Security.Cryptography.X509Certificates.X509Certificate2]::new($CaFile)
        $ssl = [Net.Security.SslStream]::new($client.GetStream(), $false, ([Net.Security.RemoteCertificateValidationCallback] { param($s, $c, $ch, $e) $c -ne $null -and (Test-DevServerCert ([Security.Cryptography.X509Certificates.X509Certificate2]::new($c)) $script:CaCert) }))
        $ssl.AuthenticateAsClient('127.0.0.1', $null, (Get-TlsProtocols), $false)
        $r = Invoke-ImapCreate $ssl $User 'password' $wire
    } finally { $client.Close() }
    if (-not $r.Ok) { throw "dev-mail refused: $($r.Message)" }
    if ($r.Existed) { Write-Host "dev-mail-folder: $User already has the folder '$wire'." } else { Write-Host "dev-mail-folder: created the folder '$wire' for $User." }
    exit 0
} catch {
    [Console]::Error.WriteLine("dev-mail-folder: $($_.Exception.Message)")
    exit 1
}
