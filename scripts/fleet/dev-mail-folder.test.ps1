<#
.SYNOPSIS
Tests dev-mail-folder.ps1 (#2818): the modified UTF-7 conversion, the name checks, one CREATE against a fake IMAP server, the
refusals, and that the unattended QA seat is allowed to run it from the trusted copy (its allow lines and the build hook).
.EXAMPLE
scripts/fleet/dev-mail-folder.test.ps1
Prints "ok" and exits 0, or the failed checks and exits 1.
#>
$ErrorActionPreference = 'Stop'
$failed = 0
function Check([bool] $Ok, [string] $What) {
    if ($Ok) { return }
    Write-Host "FAIL: $What" -ForegroundColor Red
    $script:failed++
}
$script = Join-Path $PSScriptRoot 'dev-mail-folder.ps1'
. $script

# The conversion. `&AwEDAQ-` is two combining acute accents (U+0301 U+0301), the case QA needs (#2758).
Check ((ConvertTo-ModifiedUtf7 ([string][char]0x301 + [char]0x301)) -ceq '&AwEDAQ-') 'two combining marks give &AwEDAQ-'
Check ((ConvertTo-ModifiedUtf7 'Zeta') -ceq 'Zeta') 'ASCII stays as it is'
Check ((ConvertTo-ModifiedUtf7 'Caf') -ceq 'Caf' -and (ConvertTo-ModifiedUtf7 ('Caf' + [char]0xE9)) -ceq 'Caf&AOk-') 'an accented letter: Caf&AOk-'
Check ((ConvertTo-ModifiedUtf7 'A&B') -ceq 'A&-B') 'a literal & is written &-'
Check ((ConvertTo-ModifiedUtf7 ([string][char]0x4E2D + [char]0x6587)) -ceq '&Ti1lhw-') 'CJK is one base64 run'
Check ((ConvertTo-ModifiedUtf7 ([char]0x2603)) -ceq '&JgM-') 'a symbol: &JgM-'
Check ((ConvertTo-ModifiedUtf7 ([string][char]0xFFFF)) -cmatch '^&[A-Za-z0-9+,]+-$') 'the slash of base64 is written as a comma, so the name has no /'
Check ((ConvertTo-ModifiedUtf7 ([char]::ConvertFromUtf32(0x1F600))) -ceq '&2D3eAA-') 'a character outside the BMP is a surrogate pair: &2D3eAA-'
Check ((ConvertFrom-CodePoints '0301,0301') -ceq ([string][char]0x301 + [char]0x301)) 'code points 0301,0301 are two marks'
Check ((ConvertFrom-CodePoints 'U+005A, 0x65') -ceq 'Ze') 'U+ and 0x prefixes and spaces are accepted'
foreach ($bad in 'zz', '', '0000', '1F', 'D800', '110000', '85', '0301;calc') {
    $threw = $false; try { $null = ConvertFrom-CodePoints $bad } catch { $threw = $true }
    Check $threw "code point list '$bad' is refused"
}

# The wire name check: one quoted string, nothing that breaks out of it.
foreach ($ok in '&AwEDAQ-', 'Zeta', 'Caf&AOk-', 'a b', 'INBOX/sub') { Check (Test-WireName $ok) "wire name '$ok' is usable" }
foreach ($bad in '', 'INBOX', 'a"b', 'a\b', "a`r`nb", "a`nb", ('x' * 201), ('caf' + [char]0xE9)) {
    Check (-not (Test-WireName $bad)) "wire name '$($bad -replace "[`r`n]", '?')' is refused"
}

# One CREATE against a fake IMAP server: a job that listens on a free port, answers the greeting, LOGIN, CREATE and LOGOUT, and
# writes every line it got to a file. The folder 'Dup' exists; the user 'nope@example.org' can't log in.
$tmp = Join-Path ([IO.Path]::GetTempPath()) ("dev-mail-folder-" + [guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $tmp | Out-Null
function Start-FakeImap([string] $Log) {
    # A job can't be handed a listener (arguments are serialised): pick a free port here, listen on it in the job.
    $probe = [Net.Sockets.TcpListener]::new([Net.IPAddress]::Loopback, 0)
    $probe.Start(); $port = $probe.LocalEndpoint.Port; $probe.Stop()
    $job = Start-Job -ArgumentList $port, $Log -ScriptBlock {
        param($port, $log)
        $l = [Net.Sockets.TcpListener]::new([Net.IPAddress]::Loopback, $port)
        $l.Start()
        $c = $l.AcceptTcpClient()
        $s = $c.GetStream()
        $r = [IO.StreamReader]::new($s, [Text.Encoding]::ASCII)
        $w = [IO.StreamWriter]::new($s, [Text.Encoding]::ASCII)
        $w.NewLine = "`r`n"; $w.AutoFlush = $true
        $w.WriteLine('* OK dev-mail ready')
        while ($null -ne ($line = $r.ReadLine())) {
            Add-Content -LiteralPath $log -Value $line
            $tag, $cmd, $rest = $line -split ' ', 3
            switch ($cmd) {
                # Like dev-mail's testkit (imap.rs split_command, account_index): tokens keep their quotes and the account name and
                # password are compared as raw bytes, so a quoted `"test@example.org"` is an unknown account (#2824).
                'LOGIN' { $tok = @($rest -split ' '); if ($tok.Count -eq 2 -and $tok[0] -cin 'test@example.org', 'test2@example.org' -and $tok[1] -ceq 'password') { $w.WriteLine("$tag OK LOGIN completed") } else { $w.WriteLine("$tag NO [AUTHENTICATIONFAILED] bad login") } }
                'CREATE' { if ($rest -eq '"Dup"') { $w.WriteLine("$tag NO [ALREADYEXISTS] folder exists") } elseif ($rest -eq '"Bad"') { $w.WriteLine("$tag NO [CANNOT] no") } else { $w.WriteLine("$tag OK CREATE completed") } }
                'LOGOUT' { $w.WriteLine('* BYE'); $w.WriteLine("$tag OK LOGOUT completed"); break }
                default { $w.WriteLine("$tag BAD unknown") }
            }
            if ($cmd -eq 'LOGOUT') { break }
        }
        $c.Close(); $l.Stop()
    }
    [pscustomobject]@{ Port = $port; Job = $job }
}
function Invoke-Case([string] $Name, [string] $User, [string] $Wire) {
    $log = Join-Path $tmp "$Name.log"
    $srv = Start-FakeImap $log
    $client = [Net.Sockets.TcpClient]::new()
    $up = $false
    for ($i = 0; $i -lt 100 -and -not $up; $i++) { try { $client.Connect('127.0.0.1', $srv.Port); $up = $true } catch { Start-Sleep -Milliseconds 200; $client.Close(); $client = [Net.Sockets.TcpClient]::new() } }
    $client.ReceiveTimeout = 20000
    try { $res = Invoke-ImapCreate $client.GetStream() $User 'password' $Wire } finally { $client.Close() }
    $null = Wait-Job $srv.Job -Timeout 20
    Remove-Job $srv.Job -Force
    $lines = if (Test-Path $log) { @(Get-Content $log) } else { @() }
    [pscustomobject]@{ R = $res; Lines = $lines }
}
try {
    $c = Invoke-Case 'create' 'test@example.org' '&AwEDAQ-'
    Check ($c.R.Ok -and -not $c.R.Existed) "a new folder is created (got $($c.R.Message))"
    Check ($c.Lines.Count -eq 3 -and $c.Lines[0] -ceq 'a1 LOGIN test@example.org password' -and $c.Lines[1] -ceq 'a2 CREATE "&AwEDAQ-"' -and $c.Lines[2] -ceq 'a3 LOGOUT') "the server got LOGIN with atoms, CREATE with the quoted name, LOGOUT (got $($c.Lines -join ' | '))"
    $c = Invoke-Case 'dup' 'test@example.org' 'Dup'
    Check ($c.R.Ok -and $c.R.Existed) 'an existing folder is not an error'
    $c = Invoke-Case 'login' 'nope@example.org' 'Zeta'
    Check (-not $c.R.Ok -and $c.R.Message -match 'login refused' -and -not ($c.Lines -match 'CREATE')) 'a refused login stops before CREATE'
    $c = Invoke-Case 'no' 'test@example.org' 'Bad'
    Check (-not $c.R.Ok -and $c.R.Message -match 'CANNOT') 'a NO that is not ALREADYEXISTS is a failure'
} finally { Remove-Item -LiteralPath $tmp -Recurse -Force -ErrorAction SilentlyContinue }

# TLS versions: 1.2 always, never anything older (PS 5.1 may default to TLS 1.0).
$tls = Get-TlsProtocols
Check (($tls -band [Security.Authentication.SslProtocols]::Tls12) -ne 0) 'TLS 1.2 is asked for'
Check (($tls -band ([Security.Authentication.SslProtocols]::Tls -bor [Security.Authentication.SslProtocols]::Tls11 -bor [Security.Authentication.SslProtocols]::Ssl3)) -eq 0) 'TLS 1.0, 1.1 and SSL 3 are never asked for'
if ([Enum]::GetNames([Security.Authentication.SslProtocols]) -contains 'Tls13') { Check (($tls -band [Security.Authentication.SslProtocols]::Tls13) -ne 0) 'TLS 1.3 is asked for where this .NET knows it' }

# The server certificate is checked against dev-mail's CA file: the chain must end at that CA, for 127.0.0.1, in date.
function New-TestCert([string] $Subject, $Issuer, [string[]] $Ip, [int] $Days = 365, [bool] $IsCa = $false) {
    $rsa = [Security.Cryptography.RSA]::Create(2048)
    $req = [Security.Cryptography.X509Certificates.CertificateRequest]::new("CN=$Subject", $rsa, [Security.Cryptography.HashAlgorithmName]::SHA256, [Security.Cryptography.RSASignaturePadding]::Pkcs1)
    $req.CertificateExtensions.Add([Security.Cryptography.X509Certificates.X509BasicConstraintsExtension]::new($IsCa, $false, 0, $true))
    if ($Ip) {
        $b = [Security.Cryptography.X509Certificates.SubjectAlternativeNameBuilder]::new()
        foreach ($i in $Ip) { $b.AddIpAddress([Net.IPAddress]::Parse($i)) }
        $req.CertificateExtensions.Add($b.Build())
    }
    $from = [datetimeoffset]::Now.AddDays(-1); $to = [datetimeoffset]::Now.AddDays($Days)
    if ($null -eq $Issuer) { return $req.CreateSelfSigned($from, $to) }
    $serial = [byte[]](1..8 | ForEach-Object { Get-Random -Maximum 255 }); $serial[0] = 1
    $signed = $req.Create($Issuer, $from, $to, $serial)
    [Security.Cryptography.X509Certificates.X509Certificate2]::new($signed.Export([Security.Cryptography.X509Certificates.X509ContentType]::Cert))
}
try {
    $ca = New-TestCert 'test dev ca' $null $null 3650 $true
    $otherCa = New-TestCert 'other ca' $null $null 3650 $true
    $good = New-TestCert 'srv' $ca @('127.0.0.1')
    Check (Test-DevServerCert $good $ca) 'a certificate signed by the CA for 127.0.0.1 is accepted'
    Check (-not (Test-DevServerCert $good $otherCa)) 'the same certificate against another CA is refused'
    Check (-not (Test-DevServerCert (New-TestCert 'srv' $otherCa @('127.0.0.1')) $ca)) 'a certificate signed by another CA is refused'
    Check (-not (Test-DevServerCert (New-TestCert 'self' $null @('127.0.0.1')) $ca)) 'a self-signed certificate is refused'
    Check (-not (Test-DevServerCert (New-TestCert 'srv' $ca @('10.9.9.9')) $ca)) 'a certificate for another address is refused'
    Check (-not (Test-DevServerCert (New-TestCert 'srv' $ca @('127.0.0.1') -1) $ca)) 'an expired certificate is refused'
    Check (-not (Test-DevServerCert $ca $ca)) 'the CA itself is not a server certificate'
    # The CA file path comes from the shared state folder, else the checkout's own .dev-mail.
    Check ((Get-DevCaPath) -match 'mailcrane-dev-ca\.crt$') "the CA path names mailcrane-dev-ca.crt (got $(Get-DevCaPath))"
    # From the trusted copy (a folder with .trusted-copy that is no checkout) the repository is the working directory's, not the script's.
    $tc = Join-Path ([IO.Path]::GetTempPath()) ("dmf-trusted-" + [guid]::NewGuid().ToString('N'))
    New-Item -ItemType Directory -Force -Path $tc | Out-Null
    try {
        Copy-Item -LiteralPath $script -Destination (Join-Path $tc 'dev-mail-folder.ps1')
        [IO.File]::WriteAllText((Join-Path $tc '.trusted-copy'), 'x')
        $mine = (Get-DevCaPath)
        Push-Location $PSScriptRoot
        try { $viaTrusted = & { . (Join-Path $tc 'dev-mail-folder.ps1'); Get-DevCaPath } } finally { Pop-Location }
        Check ($viaTrusted -and $viaTrusted -match 'mailcrane-dev-ca\.crt$') "from a trusted-copy-shaped folder the CA path is found from the working directory (got '$viaTrusted')"
        Check ("$viaTrusted" -replace '\\', '/' -ceq ("$mine" -replace '\\', '/')) "the trusted copy and the checkout find the same CA path (got '$viaTrusted' vs '$mine')"
    } finally { Remove-Item -LiteralPath $tc -Recurse -Force -ErrorAction SilentlyContinue }
} catch { Check $false "the certificate checks ran: $($_.Exception.Message)" }

# The script itself: arguments are checked before any connection (exit 1 and a message, nothing listens here).
function Invoke-Script([string[]] $Arguments) {
    $ErrorActionPreference = 'Continue'
    $exe = if (Get-Command powershell -ErrorAction SilentlyContinue) { 'powershell' } else { 'pwsh' }
    $out = & $exe -NoProfile -File $script @Arguments 2>&1 | ForEach-Object { "$_" }
    $code = $LASTEXITCODE
    $ErrorActionPreference = 'Stop'
    [pscustomobject]@{ Code = $code; Out = ($out -join ' ') }
}
$r = Invoke-Script @()
Check ($r.Code -eq 1 -and $r.Out -match 'exactly one of') 'no name: refused'
$r = Invoke-Script @('-Name', 'a', '-Unicode', 'b')
Check ($r.Code -eq 1 -and $r.Out -match 'exactly one of') 'two names: refused'
$r = Invoke-Script @('-Name', 'Zeta', '-User', 'someone@gmail.com')
Check ($r.Code -eq 1 -and $r.Out -match 'dev-mail account') 'a user that is not a dev-mail account is refused'
$r = Invoke-Script @('-Name', 'a\b')
Check ($r.Code -eq 1 -and $r.Out -match 'not usable') 'a quote in the name is refused'
$r = Invoke-Script @('-Name', '&AwEDAQ')
Check ($r.Code -eq 1 -and $r.Out -match 'not valid modified UTF-7') 'an & with no closing - is refused'
$r = Invoke-Script @('-CodePoints', '0301,zz')
Check ($r.Code -eq 1 -and $r.Out -match 'not a hexadecimal') 'a bad code point is refused'
$free = [Net.Sockets.TcpListener]::new([Net.IPAddress]::Loopback, 0); $free.Start(); $freePort = $free.LocalEndpoint.Port; $free.Stop()
$r = Invoke-Script @('-Name', 'Zeta', '-Port', "$freePort")
Check ($r.Code -eq 1 -and $r.Out -match 'dev-mail is not answering on 127\.0\.0\.1') "dev-mail not running: exit 1 and how to start it (got $($r.Code): $($r.Out))"

# No CA file: refused with a message, nothing is sent (a listener that would take the connection is fake enough: the CA is read first).
$tmpCa = Join-Path ([IO.Path]::GetTempPath()) ("dev-mail-ca-" + [guid]::NewGuid().ToString('N'))
$keep = [Net.Sockets.TcpListener]::new([Net.IPAddress]::Loopback, 0); $keep.Start(); $keepPort = $keep.LocalEndpoint.Port
try {
    $r = Invoke-Script @('-Name', 'Zeta', '-Port', "$keepPort", '-CaFile', "$tmpCa.missing")
    Check ($r.Code -eq 1 -and $r.Out -match "CA file isn't there") "no CA file: exit 1 and where it comes from (got $($r.Code): $($r.Out))"
} finally { $keep.Stop() }

# The host is fixed: no parameter can name another one, and nothing in the script reads a host from outside.
$text = [IO.File]::ReadAllText($script)
Check ($text -notmatch '(?i)\[string\] \$(Host|Server|Hostname|Address)\b') 'there is no host parameter'
Check (([regex]::Matches($text, "BeginConnect\('([^']+)'")).Count -eq 1 -and $text -match "BeginConnect\('127\.0\.0\.1'") 'the one connection goes to 127.0.0.1'

# QA's unattended seat may run it from the trusted copy, and only from there (#2770): its allow lines and the build hook.
$trusted = 'C:/Users/Seat/fleet-trusted/scripts/fleet'
$perm = Get-Content -Raw -LiteralPath (Join-Path $PSScriptRoot 'seat-permissions.json') | ConvertFrom-Json
$qaAllow = @($perm.seats.qa.allow)
foreach ($form in 'dev-mail-folder.ps1', 'dev-mail-folder.ps1 *') {
    Check ($qaAllow -ccontains "Bash({trusted}/$form)") "QA's allow list has the direct form '$form'"
}
foreach ($shell in 'powershell -NoProfile -File', 'pwsh -NoProfile -File', 'powershell.exe -NoProfile -File') {
    Check ($qaAllow -ccontains "Bash($shell {trusted}/dev-mail-folder.ps1 *)") "QA's allow list has '$shell ...'"
}
Check (-not ($perm.seats.review.PSObject.Properties['allow'] -and @($perm.seats.review.allow) -match 'dev-mail-folder')) 'review is not given it'
Check (-not (@($perm.allow) -match 'dev-mail-folder')) 'no seat but QA is given it'

if ($failed -gt 0) { exit 1 }
Write-Host 'ok'
