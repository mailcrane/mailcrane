<#
.SYNOPSIS
Tests scripts/fleet/qa/dev-mail-folder.ps1 (#2990) against a fake dev-mail IMAP server (TLS on a free loopback port, with a CA and
a certificate for 127.0.0.1 made here and named by QA_DEVMAIL_CA) and a fake emu.ps1: the argument checks, the refusals, the
certificate check, LOGIN as atoms, CREATE and DELETE with the name exactly as given (spaces-only, leading and trailing spaces, case,
modified UTF-7), an existing folder, a missing one, -Parent with the server's delimiter ('/' and '.'), a server that names no
delimiter, the server saying NO, and an unknown account.

.EXAMPLE
scripts/fleet/qa-dev-mail-folder.test.ps1
Prints one line per check and exits 0, or 1 when any check failed.
#>
$qa = Join-Path $PSScriptRoot 'qa'
$script = Join-Path $qa 'dev-mail-folder.ps1'
$dir = Join-Path ([IO.Path]::GetTempPath()) "qa-dev-mail-folder-test-$PID"
New-Item -ItemType Directory -Force $dir | Out-Null
$failed = 0
function Check([bool] $ok, [string] $what) {
    if ($ok) { Write-Output "ok   $what" } else { Write-Output "FAIL $what"; $script:failed++ }
}
function CheckRun($Run, [bool] $ok, [string] $what) {
    Check $ok $what
    if (-not $ok) { Write-Output "     exit $($Run.Code)"; Write-Output "     out: $($Run.Out)" }
}

# Fake emu.ps1: `dev-mail status` exits 0, or 1 when FAKE_EMU_DOWN is set.
Set-Content -LiteralPath (Join-Path $dir 'emu.ps1') -Encoding utf8 -Value @'
if ($env:FAKE_EMU_DOWN) { [Console]::Error.WriteLine('emu: dev-mail isn''t running (no live keeper recorded).'); exit 1 }
Write-Output 'emu: keeper: running'
exit 0
'@

# Fake IMAP server: LOGIN (test@example.org and test2@example.org only, tokens split on spaces with quotes kept), LIST "" ""
# (answers with FAKE_DELIM, '/' by default; NIL when FAKE_DELIM is 'nil'), CREATE "<name>" and DELETE "<name>" on a name kept
# byte for byte in folders/<user>.txt (one JSON-ish line per folder: the length, a colon, the name), LOGOUT.
# FAKE_NO=1: CREATE and DELETE answer NO.
Set-Content -LiteralPath (Join-Path $dir 'server.ps1') -Encoding utf8 -Value @'
param([int] $Port, [string] $Dir, [string] $Pfx)
$cert = [Security.Cryptography.X509Certificates.X509Certificate2]::new($Pfx, 'x')
$l = New-Object Net.Sockets.TcpListener([Net.IPAddress]::Loopback, $Port)
$l.Start()
Set-Content -LiteralPath (Join-Path $Dir 'ready') -Value 'x'
function Read-Line($s) {
    $b = New-Object Collections.Generic.List[byte]
    while ($true) { $x = $s.ReadByte(); if ($x -lt 0) { return $null }; if ($x -eq 10) { break }; $b.Add([byte]$x) }
    return ([Text.Encoding]::UTF8.GetString($b.ToArray())).TrimEnd("`r")
}
function Send($s, [string] $t) { $by = [Text.Encoding]::UTF8.GetBytes($t); $s.Write($by, 0, $by.Length); $s.Flush() }
$delim = if ($env:FAKE_DELIM) { $env:FAKE_DELIM } else { '/' }
while ($true) {
    $c = $l.AcceptTcpClient()
    $user = $null
    try {
        $s = New-Object Net.Security.SslStream($c.GetStream(), $false)
        $s.AuthenticateAsServer($cert, $false, [Security.Authentication.SslProtocols]::Tls12, $false)
        Send $s "* OK fake dev-mail`r`n"
        while ($true) {
            $line = Read-Line $s
            if ($null -eq $line) { break }
            $tag, $cmd, $rest = $line -split ' ', 3
            $cmd = $cmd.ToUpperInvariant()
            $file = if ($user) { Join-Path $Dir "folders-$user.txt" } else { $null }
            $have = if ($file -and (Test-Path $file)) { @(Get-Content -LiteralPath $file -Encoding UTF8) } else { @() }
            $q = [regex]::Match([string]$rest, '^"(.*)"$')
            if ($cmd -eq 'LOGIN') {
                $tok = @($rest -split ' ')
                if ($tok.Count -eq 2 -and $tok[0] -cmatch '^test2?@example\.org$' -and $tok[1] -ceq 'password') { $user = $tok[0]; Send $s "$tag OK LOGIN completed`r`n" }
                else { Send $s "$tag NO authentication failed`r`n" }
            }
            elseif ($cmd -eq 'LIST') {
                $d = if ($delim -ceq 'nil') { 'NIL' } else { '"' + $delim + '"' }
                Send $s "* LIST (\Noselect) $d `"`"`r`n$tag OK LIST completed`r`n"
            }
            elseif (($cmd -eq 'CREATE' -or $cmd -eq 'DELETE') -and -not $q.Success) { Send $s "$tag BAD name must be one quoted string`r`n" }
            elseif ($cmd -eq 'CREATE' -or $cmd -eq 'DELETE') {
                $name = $q.Groups[1].Value
                $entry = "$($name.Length):$name"
                if ($env:FAKE_NOCODE -and $cmd -eq 'CREATE' -and $have -contains $entry) { Send $s "$tag NO mailbox already exists`r`n" }
                elseif ($env:FAKE_NOCODE -and $cmd -eq 'DELETE' -and $have -notcontains $entry) { Send $s "$tag NO no such mailbox`r`n" }
                elseif ($env:FAKE_NO) { Send $s "$tag NO [CANNOT] not today`r`n" }
                elseif ($cmd -eq 'CREATE' -and $have -contains $entry) { Send $s "$tag NO [ALREADYEXISTS] folder exists`r`n" }
                elseif ($cmd -eq 'CREATE') { Add-Content -LiteralPath $file -Value $entry -Encoding UTF8; Send $s "$tag OK CREATE completed`r`n" }
                elseif ($have -notcontains $entry) { Send $s "$tag NO [NONEXISTENT] no such folder`r`n" }
                else { Set-Content -LiteralPath $file -Value @($have | Where-Object { $_ -cne $entry }) -Encoding UTF8; Send $s "$tag OK DELETE completed`r`n" }
            }
            elseif ($cmd -eq 'LOGOUT') { Send $s "* BYE`r`n$tag OK LOGOUT completed`r`n"; break }
            else { Send $s "$tag BAD unsupported`r`n" }
        }
    } catch { }
    try { $c.Close() } catch { }
}
'@

# A test CA and a server certificate for 127.0.0.1 signed by it; another CA for the refusal case.
function New-TestCert([string] $Subject, $Issuer, [string[]] $Ip, [bool] $IsCa = $false) {
    $rsa = [Security.Cryptography.RSA]::Create(2048)
    $req = [Security.Cryptography.X509Certificates.CertificateRequest]::new("CN=$Subject", $rsa, [Security.Cryptography.HashAlgorithmName]::SHA256, [Security.Cryptography.RSASignaturePadding]::Pkcs1)
    $req.CertificateExtensions.Add([Security.Cryptography.X509Certificates.X509BasicConstraintsExtension]::new($IsCa, $false, 0, $true))
    if ($Ip) {
        $b = [Security.Cryptography.X509Certificates.SubjectAlternativeNameBuilder]::new()
        foreach ($i in $Ip) { $b.AddIpAddress([Net.IPAddress]::Parse($i)) }
        $req.CertificateExtensions.Add($b.Build())
    }
    # A leaf must end before its issuer: a CA made a moment earlier ends a moment earlier.
    $from = [datetimeoffset]::Now.AddDays(-1); $to = [datetimeoffset]::Now.AddDays($(if ($IsCa) { 30 } else { 20 }))
    if ($null -eq $Issuer) { return $req.CreateSelfSigned($from, $to) }
    $serial = [byte[]](1..8 | ForEach-Object { Get-Random -Maximum 255 }); $serial[0] = 1
    $signed = $req.Create($Issuer, $from, $to, $serial)
    return [Security.Cryptography.X509Certificates.RSACertificateExtensions]::CopyWithPrivateKey($signed, $rsa)
}
$ca = New-TestCert 'qa test ca' $null $null $true
$otherCa = New-TestCert 'qa other ca' $null $null $true
$srv = New-TestCert 'qa test server' $ca @('127.0.0.1')
$caFile = Join-Path $dir 'ca.crt'
$otherCaFile = Join-Path $dir 'other-ca.crt'
[IO.File]::WriteAllBytes($caFile, $ca.Export([Security.Cryptography.X509Certificates.X509ContentType]::Cert))
[IO.File]::WriteAllBytes($otherCaFile, $otherCa.Export([Security.Cryptography.X509Certificates.X509ContentType]::Cert))
$pfxFile = Join-Path $dir 'server.pfx'
[IO.File]::WriteAllBytes($pfxFile, $srv.Export([Security.Cryptography.X509Certificates.X509ContentType]::Pfx, 'x'))

$ports = New-Object Net.Sockets.TcpListener([Net.IPAddress]::Loopback, 0)
$ports.Start(); $port = $ports.LocalEndpoint.Port; $ports.Stop()

$serverProc = $null
function Start-Server {
    if ($script:serverProc) { Stop-Process -Id $script:serverProc.Id -Force -ErrorAction SilentlyContinue }
    Remove-Item -Recurse -Force (Join-Path $dir 'ready') -ErrorAction SilentlyContinue
    Remove-Item (Join-Path $dir 'folders-*.txt') -ErrorAction SilentlyContinue
    $script:serverProc = Start-Process powershell -PassThru -WindowStyle Hidden -ArgumentList @('-NoProfile', '-NonInteractive', '-ExecutionPolicy', 'Bypass', '-File', (Join-Path $dir 'server.ps1'), '-Port', $port, '-Dir', $dir, '-Pfx', $pfxFile)
    for ($i = 0; $i -lt 100 -and -not (Test-Path (Join-Path $dir 'ready')); $i++) { Start-Sleep -Milliseconds 100 }
}

$env:QA_EMU = Join-Path $dir 'emu.ps1'
$env:QA_DEVMAIL_PORT = "$port"
$env:QA_DEVMAIL_CA = $caFile
function Invoke-Folder([string[]] $Args2) {
    $out = & powershell -NoProfile -NonInteractive -ExecutionPolicy Bypass -File $script @Args2 2>&1 | Out-String
    return [pscustomobject]@{ Code = $LASTEXITCODE; Out = $out }
}
# The folders the server holds for a user, as "<length>:<name>" lines (the name byte for byte).
function Get-Folders([string] $User = 'test@example.org') {
    $f = Join-Path $dir "folders-$User.txt"
    if (-not (Test-Path $f)) { return @() }
    return @(Get-Content -LiteralPath $f -Encoding UTF8)
}

try {
    # ---- refusals: exit 2, the reason named, and nothing created
    Start-Server
    $cases = @(
        @{ n = 'no arguments'; a = @(); m = 'Name is required' },
        @{ n = 'a name with a quote'; a = @('-Name', 'a\"b'); m = 'quote or a backslash' },
        @{ n = 'a name with a backslash'; a = @('-Name', 'a\b'); m = 'quote or a backslash' },
        @{ n = 'a name with a line break'; a = @('-Name', "a`r`nb"); m = 'printable ASCII' },
        @{ n = 'a name with a tab'; a = @('-Name', "a`tb"); m = 'printable ASCII' },
        @{ n = 'a non-ASCII name'; a = @('-Name', "caf$([char]0xE9)"); m = 'printable ASCII' },
        @{ n = 'INBOX'; a = @('-Name', 'INBOX'); m = 'must not be INBOX' },
        @{ n = 'a bare & (R&D)'; a = @('-Name', 'R&D'); m = 'opens no modified UTF-7 section' },
        @{ n = 'a bare & in a parent'; a = @('-Name', 'x', '-Parent', 'A&B'); m = 'opens no modified UTF-7 section' },
        @{ n = '-Encode with a control character'; a = @('-Name', "a`tb", '-Encode'); m = 'no control character' },
        @{ n = 'inbox in lower case'; a = @('-Name', 'inbox', '-Delete'); m = 'must not be INBOX' },
        @{ n = 'Inbox in mixed case'; a = @('-Name', 'Inbox'); m = 'must not be INBOX' },
        @{ n = 'a 201-character name'; a = @('-Name', ('a' * 201)); m = 'at most 200' },
        @{ n = 'a parent with a quote'; a = @('-Name', 'x', '-Parent', 'p\"q'); m = 'quote or a backslash' },
        @{ n = 'a host that is not 127.0.0.1'; a = @('-Name', 'x', '-MailHost', 'mail.example.com'); m = 'must be 127.0.0.1' },
        @{ n = 'localhost'; a = @('-Name', 'x', '-MailHost', 'localhost'); m = 'must be 127.0.0.1' },
        @{ n = 'an account that is not a dev account'; a = @('-Name', 'x', '-Account', 'bob@example.com'); m = 'Account must be' },
        @{ n = 'an account with a space'; a = @('-Name', 'x', '-Account', 'a b@example.org'); m = 'Account must be' }
    )
    foreach ($c in $cases) {
        $r = Invoke-Folder $c.a
        CheckRun $r ($r.Code -eq 2 -and $r.Out -match 'refused' -and $r.Out -match [regex]::Escape($c.m)) "refused: $($c.n) (exit 2, says why)"
    }
    $env:FAKE_EMU_DOWN = '1'
    $r = Invoke-Folder @('-Name', 'x')
    CheckRun $r ($r.Code -eq 2 -and $r.Out -match "dev-mail isn't running") 'refused: dev-mail is not running (exit 2, says why)'
    Remove-Item Env:\FAKE_EMU_DOWN
    Check (@(Get-Folders).Count -eq 0) 'refused runs created nothing'

    # ---- the certificate is checked: another CA, a missing CA file, a swapped port without a CA, no plain-text way round it
    $env:QA_DEVMAIL_CA = $otherCaFile
    $r = Invoke-Folder @('-Name', 'x')
    CheckRun $r ($r.Code -ne 0 -and $r.Code -ne 2 -and @(Get-Folders).Count -eq 0 -and $r.Out -notmatch 'created') 'a server certificate that is not signed by the pinned CA: refused, nothing created'
    $env:QA_DEVMAIL_CA = Join-Path $dir 'missing.crt'
    $r = Invoke-Folder @('-Name', 'x')
    CheckRun $r ($r.Code -ne 0 -and @(Get-Folders).Count -eq 0) 'a CA file that is not there: it stops, nothing created'
    Remove-Item Env:\QA_DEVMAIL_CA
    $r = Invoke-Folder @('-Name', 'x')
    CheckRun $r ($r.Code -eq 2 -and $r.Out -match 'needs QA_DEVMAIL_CA') 'QA_DEVMAIL_PORT without QA_DEVMAIL_CA is refused (exit 2)'
    $env:QA_DEVMAIL_CA = $caFile

    # ---- CREATE with the name exactly as given
    $r = Invoke-Folder @('-Name', 'Zeta')
    CheckRun $r ($r.Code -eq 0 -and $r.Out -match "created the folder 'Zeta'" -and (Get-Folders) -contains '4:Zeta') 'CREATE of a plain name: exit 0, the server holds it'
    $r = Invoke-Folder @('-Name', '   ')
    CheckRun $r ($r.Code -eq 0 -and (Get-Folders) -contains '3:   ') 'a name of three spaces goes through as three spaces (not trimmed, not refused)'
    $r = Invoke-Folder @('-Name', ' ')
    CheckRun $r ($r.Code -eq 0 -and (Get-Folders) -contains '1: ') 'a name of one space goes through'
    $r = Invoke-Folder @('-Name', '  Pad  ')
    CheckRun $r ($r.Code -eq 0 -and (Get-Folders) -contains '7:  Pad  ') 'leading and trailing spaces are kept'
    $r = Invoke-Folder @('-Name', 'MiXed')
    CheckRun $r ($r.Code -eq 0 -and (Get-Folders) -contains '5:MiXed') 'the case is kept'
    $r = Invoke-Folder @('-Name', 'Caf&AOk-')
    CheckRun $r ($r.Code -eq 0 -and (Get-Folders) -contains '8:Caf&AOk-') 'a modified UTF-7 name goes on the wire as given'
    $r = Invoke-Folder @('-Name', '   ')
    CheckRun $r ($r.Code -eq 0 -and $r.Out -match 'already exists' -and @(Get-Folders | Where-Object { $_ -ceq '3:   ' }).Count -eq 1) 'creating it again is not an error: it says it exists, still one'
    $r = Invoke-Folder @('-Name', 'Other', '-Account', 'test2@example.org')
    CheckRun $r ($r.Code -eq 0 -and (Get-Folders 'test2@example.org') -contains '5:Other' -and (Get-Folders) -notcontains '5:Other') '-Account picks the account: the other one holds it'

    $r = Invoke-Folder @('-Name', 'R&-D')
    CheckRun $r ($r.Code -eq 0 -and (Get-Folders) -contains '4:R&-D') 'a valid wire name with a literal & (R&-D) goes through'
    $r = Invoke-Folder @('-Name', 'R&D', '-Encode')
    CheckRun $r ($r.Code -eq 0 -and $r.Out -match 'already exists' -and @(Get-Folders | Where-Object { $_ -ceq '4:R&-D' }).Count -eq 1) '-Encode turns R&D into R&-D (the same folder, so it exists)'
    $r = Invoke-Folder @('-Name', "Caf$([char]0xE9) & Co", '-Encode')
    $want = 'Caf&AOk- &- Co'
    CheckRun $r ($r.Code -eq 0 -and (Get-Folders) -contains "$($want.Length):$want") '-Encode turns accents into modified UTF-7 and & into &-'
    $r = Invoke-Folder @('-Name', 'R&D', '-Parent', 'A&B', '-Encode')
    CheckRun $r ($r.Code -eq 0 -and (Get-Folders) -contains '9:A&-B/R&-D') '-Encode applies to -Parent too'

    # ---- DELETE
    $r = Invoke-Folder @('-Name', '   ', '-Delete')
    CheckRun $r ($r.Code -eq 0 -and $r.Out -match "deleted the folder '   '" -and (Get-Folders) -notcontains '3:   ' -and (Get-Folders) -contains '1: ') '-Delete removes only that name (three spaces, not the one-space one)'
    $r = Invoke-Folder @('-Name', '   ', '-Delete')
    CheckRun $r ($r.Code -eq 0 -and $r.Out -match 'was not there') 'deleting what is not there is not an error: it says so'

    # ---- -Parent: the server's delimiter
    $r = Invoke-Folder @('-Name', 'Child', '-Parent', '   ')
    CheckRun $r ($r.Code -eq 0 -and (Get-Folders) -contains '9:   /Child') '-Parent with "/": a nested name under a spaces-only parent'
    $r = Invoke-Folder @('-Name', 'Child', '-Parent', '   ', '-Delete')
    CheckRun $r ($r.Code -eq 0 -and (Get-Folders) -notcontains '9:   /Child') '-Parent with -Delete removes the nested one'
    $env:FAKE_DELIM = '.'
    Start-Server
    $r = Invoke-Folder @('-Name', '  ', '-Parent', 'Top')
    CheckRun $r ($r.Code -eq 0 -and (Get-Folders) -contains '6:Top.  ') '-Parent uses the delimiter the server names ("."), a spaces-only child'
    $env:FAKE_DELIM = '\"'
    Start-Server
    $r = Invoke-Folder @('-Name', 'Child', '-Parent', 'Top')
    CheckRun $r ($r.Code -eq 1 -and $r.Out -match "can't be used in a quoted name" -and @(Get-Folders).Count -eq 0) 'a delimiter that is a quote: exit 1, nothing created, nothing injected'
    $env:FAKE_DELIM = 'nil'
    Start-Server
    $r = Invoke-Folder @('-Name', 'Child', '-Parent', 'Top')
    CheckRun $r ($r.Code -eq 1 -and $r.Out -match 'names no folder delimiter' -and @(Get-Folders).Count -eq 0) 'a server that names no delimiter: exit 1, says why, nothing created'
    Remove-Item Env:\FAKE_DELIM

    # ---- a child of INBOX is fine; a server that answers without response codes is still idempotent
    Remove-Item Env:\FAKE_DELIM -ErrorAction SilentlyContinue
    $env:FAKE_NOCODE = '1'
    Start-Server
    $r = Invoke-Folder @('-Name', 'Child', '-Parent', 'INBOX')
    CheckRun $r ($r.Code -eq 0 -and (Get-Folders) -contains '11:INBOX/Child') '-Parent INBOX makes a child of the inbox'
    $r = Invoke-Folder @('-Name', 'Child', '-Parent', 'INBOX')
    CheckRun $r ($r.Code -eq 0 -and $r.Out -match 'already exists') 'a NO "already exists" without a response code is still not an error'
    $r = Invoke-Folder @('-Name', 'Gone', '-Delete')
    CheckRun $r ($r.Code -eq 0 -and $r.Out -match 'was not there') 'a NO "no such mailbox" without a response code is still not an error'
    Remove-Item Env:\FAKE_NOCODE

    # ---- the CA hook alone, on the real port, is refused
    Remove-Item Env:\QA_DEVMAIL_PORT
    $r = Invoke-Folder @('-Name', 'x')
    CheckRun $r ($r.Code -eq 2 -and $r.Out -match 'needs QA_DEVMAIL_PORT') 'QA_DEVMAIL_CA without QA_DEVMAIL_PORT is refused (exit 2): the real port keeps the real CA'
    $env:QA_DEVMAIL_PORT = "$port"

    # ---- the server says NO; an account it does not know
    $env:FAKE_NO = '1'
    Start-Server
    $r = Invoke-Folder @('-Name', 'x')
    CheckRun $r ($r.Code -eq 1 -and $r.Out -match "refused CREATE of 'x'" -and $r.Out -match 'not today') 'the server answers NO: exit 1, its reason shown'
    $r = Invoke-Folder @('-Name', 'x', '-Delete')
    CheckRun $r ($r.Code -eq 1 -and $r.Out -match 'refused DELETE') 'the server answers NO to DELETE: exit 1'
    Remove-Item Env:\FAKE_NO
    Start-Server
    $r = Invoke-Folder @('-Name', 'x', '-Account', 'nobody@example.org')
    CheckRun $r ($r.Code -eq 1 -and $r.Out -match 'could not log in' -and @(Get-Folders 'nobody@example.org').Count -eq 0) 'an account the server does not know: exit 1, could not log in'
}
finally {
    if ($serverProc) { Stop-Process -Id $serverProc.Id -Force -ErrorAction SilentlyContinue }
    Remove-Item Env:\QA_EMU, Env:\QA_DEVMAIL_PORT, Env:\QA_DEVMAIL_CA, Env:\FAKE_EMU_DOWN, Env:\FAKE_DELIM, Env:\FAKE_NO, Env:\FAKE_NOCODE -ErrorAction SilentlyContinue
    Start-Sleep -Milliseconds 200
    Remove-Item -Recurse -Force $dir -ErrorAction SilentlyContinue
}
if ($failed -gt 0) { Write-Output "$failed check(s) failed."; exit 1 }
Write-Output 'all checks passed.'
exit 0
