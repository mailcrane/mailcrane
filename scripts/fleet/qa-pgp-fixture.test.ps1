<#
.SYNOPSIS
Tests scripts/fleet/qa/pgp-fixture.ps1 (#2975) against a fake adb with a fake /sdcard, a fake gh serving the checked-in
fixtures, and a fake dev-mail IMAP server (TLS on a free loopback port, with a CA and a certificate for 127.0.0.1 made
here): the argument checks, the emulator-only guard, the remote-path guard, what is pushed, the media scan, -Clear,
-Only, a certificate another CA signed, LOGIN sent as atoms, that the message delivered is the fixture byte for byte,
the qa-attachment.txt placeholder for the Save picker's Replace dialog and -Thread's reply in the same conversation (#3087).

.EXAMPLE
scripts/fleet/qa-pgp-fixture.test.ps1
Prints one line per check and exits 0, or 1 when any check failed.
#>
$qa = Join-Path $PSScriptRoot 'qa'
$script = Join-Path $qa 'pgp-fixture.ps1'
$fixtures = Join-Path $PSScriptRoot '..\..\core\crates\mailcrane-pgp\tests\fixtures\qa'
$dir = Join-Path ([IO.Path]::GetTempPath()) "qa-pgp-fixture-test-$PID"
New-Item -ItemType Directory -Force $dir | Out-Null
$failed = 0
function Check([bool] $ok, [string] $what) {
    if ($ok) { Write-Output "ok   $what" } else { Write-Output "FAIL $what"; $script:failed++ }
}
function CheckRun($Run, [bool] $ok, [string] $what) {
    Check $ok $what
    if (-not $ok) { Write-Output "     exit $($Run.Code)"; Write-Output "     out: $($Run.Out)"; Write-Output "     log: $($Run.Log -join ' | ')" }
}
Check ((Test-Path (Join-Path $fixtures 'qa-pgp.sec.asc')) -and (Test-Path (Join-Path $fixtures 'qa-pgp-encrypted.eml'))) 'the fixtures are checked in'

# Fake adb with a fake sdcard (FAKE_SD): push copies the folder into Download, rm -rf removes it, ls lists it.
# FAKE_PHONE=1 answers like a phone. FAKE_PUSH_FAIL=1 fails the push.
Set-Content -LiteralPath (Join-Path $dir 'adb.ps1') -Encoding utf8 -Value @'
$all = $args -join ' '
Add-Content -LiteralPath $env:FAKE_LOG -Value "adb $all"
$rest = @($args | Select-Object -Skip 2)
$j = $rest -join ' '
$dl = Join-Path $env:FAKE_SD 'Download'
$share = Join-Path $dl 'qa-pgp'
if ($rest[0] -eq 'get-state') { 'device' }
elseif ($j -eq 'shell getprop ro.kernel.qemu') { if ($env:FAKE_PHONE) { '' } else { '1' } }
elseif ($j -eq 'shell getprop ro.boot.qemu') { '' }
elseif ($rest[0] -eq 'push') {
    if ($env:FAKE_PUSH_FAIL) { [Console]::Error.WriteLine('adb: error: failed to copy'); exit 1 }
    New-Item -ItemType Directory -Force $dl | Out-Null
    $dest = if (Test-Path $share) { Join-Path $share (Split-Path $rest[1] -Leaf) } else { $share }
    Copy-Item -LiteralPath $rest[1] -Destination $dest -Recurse
    '2 files pushed'
}
elseif ($rest[0] -eq 'shell' -and $rest[1] -eq 'rm' -and $rest[2] -eq '-rf') {
    if ($rest[3] -eq '/sdcard/Download/qa-pgp') { Remove-Item -LiteralPath $share -Recurse -Force -ErrorAction SilentlyContinue }
}
elseif ($rest[0] -eq 'shell' -and $rest[1] -eq 'ls') {
    if (-not (Test-Path $share)) { [Console]::Error.WriteLine("ls: $($rest[3]): No such file or directory"); exit 1 }
    @(Get-ChildItem -LiteralPath $share | Select-Object -ExpandProperty Name)
}
exit 0
'@
Set-Content -LiteralPath (Join-Path $dir 'adb.cmd') -Encoding ascii -Value @"
@echo off
powershell -NoProfile -NonInteractive -ExecutionPolicy Bypass -File "%~dp0adb.ps1" %*
exit /b %ERRORLEVEL%
"@
# Fake gh: `api repos/<repo>/contents/<path>?ref=<ref>` answers with the file of that name in the fixtures folder
# (FAKE_GH_FAIL=1: fails; FAKE_GH_TYPE: another type; FAKE_GH_SWAP=<name>: serves that file's bytes for every name).
Set-Content -LiteralPath (Join-Path $dir 'gh.ps1') -Encoding utf8 -Value @'
Add-Content -LiteralPath $env:FAKE_LOG -Value "gh $($args -join ' ')"
if ($env:FAKE_GH_FAIL) { exit 1 }
$m = [regex]::Match("$($args[1])", '^repos/mailcrane/mailcrane/contents/core/crates/mailcrane-pgp/tests/fixtures/qa/([A-Za-z0-9._-]+)\?ref=(.+)$')
if ($args[0] -ne 'api' -or -not $m.Success) { exit 1 }
$name = if ($env:FAKE_GH_SWAP) { $env:FAKE_GH_SWAP } else { $m.Groups[1].Value }
$bytes = [IO.File]::ReadAllBytes((Join-Path $env:FAKE_FIXTURES $name))
$type = if ($env:FAKE_GH_TYPE) { $env:FAKE_GH_TYPE } else { 'file' }
@{ type = $type; encoding = 'base64'; size = $bytes.Length; content = [Convert]::ToBase64String($bytes) } | ConvertTo-Json -Compress
'@
Set-Content -LiteralPath (Join-Path $dir 'gh.cmd') -Encoding ascii -Value @"
@echo off
powershell -NoProfile -NonInteractive -ExecutionPolicy Bypass -File "%~dp0gh.ps1" %*
exit /b %ERRORLEVEL%
"@
$env:QA_ADB = Join-Path $dir 'adb.cmd'
$env:QA_GH = Join-Path $dir 'gh.cmd'
$env:FAKE_FIXTURES = (Resolve-Path $fixtures).ProviderPath

# Fake IMAP server: LOGIN (test@example.org only, atoms: quotes stay in the token), APPEND INBOX with a literal, LOGOUT.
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
while ($true) {
    $c = $l.AcceptTcpClient()
    try {
        $s = New-Object Net.Security.SslStream($c.GetStream(), $false)
        $s.AuthenticateAsServer($cert, $false, [Security.Authentication.SslProtocols]::Tls12, $false)
        Send $s "* OK fake dev-mail`r`n"
        while ($true) {
            $line = Read-Line $s
            if ($null -eq $line) { break }
            $tag, $cmd, $rest = $line -split ' ', 3
            $cmd = $cmd.ToUpperInvariant()
            if ($cmd -eq 'LOGIN') {
                $tok = @($rest -split ' ')
                if ($tok.Count -eq 2 -and $tok[0] -ceq 'test@example.org' -and $tok[1] -ceq 'password') { Send $s "$tag OK LOGIN completed`r`n" }
                else { Send $s "$tag NO authentication failed`r`n" }
            }
            elseif ($cmd -eq 'APPEND') {
                $m = [regex]::Match($rest, '^INBOX(?: \((?<f>[^)]*)\))? \{(?<n>\d+)\}$')
                if (-not $m.Success) { Send $s "$tag BAD APPEND`r`n"; continue }
                Send $s "+ go ahead`r`n"
                $n = [int]$m.Groups['n'].Value
                $buf = New-Object byte[] $n
                $got = 0
                while ($got -lt $n) { $r = $s.Read($buf, $got, $n - $got); if ($r -le 0) { break }; $got += $r }
                $null = Read-Line $s
                $k = @(Get-ChildItem -LiteralPath $Dir -Filter 'msg-*.eml').Count
                [IO.File]::WriteAllBytes((Join-Path $Dir ('msg-{0:D3}.eml' -f ($k + 1))), $buf)
                Set-Content -LiteralPath (Join-Path $Dir ('msg-{0:D3}.flags' -f ($k + 1))) -Value $m.Groups['f'].Value
                Send $s "$tag OK APPEND completed`r`n"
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
function Reset-Server {
    Get-ChildItem -LiteralPath $dir -Filter 'msg-*' | Remove-Item -Force
}

$n = 0
function Run([string[]] $HelperArgs, [hashtable] $EnvVars = @{}, [string] $Sd = $null) {
    $script:n++
    $work = Join-Path $dir "run$($script:n)"
    New-Item -ItemType Directory -Force $work | Out-Null
    $env:FAKE_LOG = Join-Path $work 'log.txt'
    $env:FAKE_SD = if ($Sd) { $Sd } else { Join-Path $work 'sd' }
    Set-Content -LiteralPath $env:FAKE_LOG -Value ''
    foreach ($k in 'FAKE_PHONE', 'FAKE_PUSH_FAIL', 'FAKE_GH_FAIL', 'FAKE_GH_TYPE', 'FAKE_GH_SWAP') { Remove-Item "Env:$k" -ErrorAction SilentlyContinue }
    $env:FAKE_FIXTURES = (Resolve-Path $fixtures).ProviderPath
    foreach ($k in $EnvVars.Keys) { Set-Item "Env:$k" $EnvVars[$k] }
    $out = & powershell -NoProfile -NonInteractive -ExecutionPolicy Bypass -File $script @HelperArgs 2>&1
    $code = $LASTEXITCODE
    $log = @(Get-Content -LiteralPath $env:FAKE_LOG | Where-Object { $_ })
    return [pscustomobject]@{ Code = $code; Out = (@($out) -join "`n"); Log = $log; Sd = $env:FAKE_SD }
}
$S = '127.0.0.1:5557'
function Names($r) { @(Get-ChildItem -LiteralPath (Join-Path $r.Sd 'Download\qa-pgp') -ErrorAction SilentlyContinue | Select-Object -ExpandProperty Name) }
function Stored { @(Get-ChildItem -LiteralPath $dir -Filter 'msg-*.eml' -ErrorAction SilentlyContinue | Sort-Object Name) }
function Calls($r, [string] $Tool) { @($r.Log | Where-Object { $_ -match "^$Tool " }) }
$mail = @('-Port', "$port", '-CaFile', $caFile)

try {
    $serverProc = Start-Process powershell -PassThru -WindowStyle Hidden -ArgumentList @('-NoProfile', '-NonInteractive', '-ExecutionPolicy', 'Bypass', '-File', (Join-Path $dir 'server.ps1'), '-Port', $port, '-Dir', $dir, '-Pfx', $pfxFile)
    for ($i = 0; $i -lt 100 -and -not (Test-Path (Join-Path $dir 'ready')); $i++) { Start-Sleep -Milliseconds 100 }

    # ---- the argument checks: refused (exit 2) before any adb, gh or network call
    foreach ($case in @(
            @{ A = @('-Ref', '../main', '-Serial', $S); W = 'a -Ref with ..' },
            @{ A = @('-Ref', '/main', '-Serial', $S); W = 'a -Ref with a leading slash' },
            @{ A = @('-Ref', 'a b', '-Serial', $S); W = 'a -Ref with a space' },
            @{ A = @('-Ref', 'x;y', '-Serial', $S); W = 'a -Ref with a shell character' },
            @{ A = @('-Ref', '-evil', '-Serial', $S); W = 'a -Ref that starts with a dash' },
            @{ A = @('-User', 'a b@example.org', '-Serial', $S); W = 'a -User with a space' },
            @{ A = @('-User', 'x@example.com', '-Serial', $S); W = 'a -User off the dev domain' },
            @{ A = @('-Port', '0', '-Serial', $S); W = '-Port 0' },
            @{ A = @('-Clear', '-Only', 'key', '-Serial', $S); W = '-Clear with -Only' },
            @{ A = @('-Clear', '-Ref', 'main', '-Serial', $S); W = '-Clear with -Ref' },
            @{ A = @('-Clear', '-Thread', '-Serial', $S); W = '-Clear with -Thread' },
            @{ A = @('-Only', 'key', '-Thread', '-Serial', $S); W = '-Thread with -Only key' })) {
        $r = Run $case.A
        CheckRun $r ($r.Code -eq 2 -and $r.Log.Count -eq 0) "refused with no adb or gh call: $($case.W)"
    }
    $r = Run @('-Only', 'both', '-Serial', $S)
    CheckRun $r ($r.Code -ne 0 -and $r.Log.Count -eq 0) 'an unknown -Only is rejected before any call'

    # ---- a phone is refused after the state and qemu checks only
    foreach ($a in @(@('-Serial', $S), @('-Clear', '-Serial', $S), @('-Only', 'key', '-Serial', $S))) {
        $r = Run $a @{ FAKE_PHONE = '1' }
        $calls = Calls $r 'adb'
        $allowed = @($calls | Where-Object { $_ -match 'get-state$|getprop ro\.(kernel|boot)\.qemu$' })
        CheckRun $r ($r.Code -eq 2 -and $r.Out -match 'not an emulator' -and $calls.Count -eq $allowed.Count -and (Calls $r 'gh').Count -eq 0 -and -not (Test-Path (Join-Path $r.Sd 'Download'))) "a phone is refused before anything is read or pushed ($($a -join ' '))"
    }
    Check ((Stored).Count -eq 0) 'refused runs delivered nothing'

    # ---- both: the key files on the device, the scan, the message in the inbox
    Reset-Server
    $r = Run (@('-Serial', $S) + $mail)
    $names = Names $r
    CheckRun $r ($r.Code -eq 0 -and $names.Count -eq 3 -and $names -contains 'qa-pgp.sec.asc' -and $names -contains 'qa-pgp.pub.asc' -and $names -contains 'qa-attachment.txt' -and $r.Out -match 'qa-pgp-test-passphrase' -and $r.Out -match 'delivered qa-pgp-encrypted\.eml') 'pushes the two key files and the placeholder, and delivers the message'
    Check ((Get-Content -LiteralPath (Join-Path $r.Sd 'Download\qa-pgp\qa-attachment.txt') -Raw) -match '^QA placeholder \(#3087\)' -and $r.Out -match 'tap qa-attachment\.txt') "the placeholder has the attachment's name (#3087), and the output says to tap it for Replace"
    Check ((Stored).Count -eq 1 -and $r.Out -notmatch 'reply') 'without -Thread, one message and no reply'
    Check ((Get-Content -LiteralPath (Join-Path $r.Sd 'Download\qa-pgp\qa-pgp.sec.asc') -Raw) -match '^-----BEGIN PGP PRIVATE KEY BLOCK-----') 'the pushed secret key is the fixture'
    Check (@($r.Log | Where-Object { $_ -match 'scan_volume' }).Count -eq 1 -and @($r.Log | Where-Object { $_ -match 'MEDIA_SCANNER_SCAN_FILE -d file:///sdcard/Download/qa-pgp$' }).Count -eq 1) 'triggers a media scan'
    $iPush = [array]::IndexOf(@($r.Log | ForEach-Object { $_ -match ' push ' }), $true)
    $iScan = [array]::IndexOf(@($r.Log | ForEach-Object { $_ -match 'scan_volume' }), $true)
    Check ($iPush -ge 0 -and $iScan -gt $iPush) 'the scan runs after the push'
    $st = Stored
    $sent = [IO.File]::ReadAllBytes((Join-Path $fixtures 'qa-pgp-encrypted.eml'))
    $got = if ($st.Count) { [IO.File]::ReadAllBytes($st[0].FullName) } else { @() }
    Check ($st.Count -eq 1 -and [Convert]::ToBase64String($got) -ceq [Convert]::ToBase64String($sent)) 'the message in the inbox is the fixture, byte for byte'
    Check ($st.Count -eq 1 -and (Get-Content -LiteralPath ($st[0].FullName -replace '\.eml$', '.flags') -Raw).Trim() -eq '') 'it is delivered with no flags (unseen)'
    Check (@(Calls $r 'gh' | Where-Object { $_ -match 'repos/mailcrane/mailcrane/contents/core/crates/mailcrane-pgp/tests/fixtures/qa/[A-Za-z0-9._-]+\?ref=main$' }).Count -eq 3) 'reads the three fixtures from the contents API at main'
    $tmpLeft = @(Get-ChildItem ([IO.Path]::GetTempPath()) -Directory -Filter 'qa-pgp-fixture-*' | Where-Object { $_.Name -notmatch '-test-' })
    Check ($tmpLeft.Count -eq 0) 'the local temp folder is removed afterwards'

    # ---- every remote path stays under /sdcard/Download/qa-pgp
    foreach ($args2 in @((@('-Serial', $S) + $mail), @('-Clear', '-Serial', $S))) {
        Reset-Server
        $r = Run $args2
        $remote = @($r.Log | ForEach-Object { [regex]::Matches($_, '/sdcard[^\s]*') } | ForEach-Object { $_.Value } | Sort-Object -Unique)
        $bad = @($remote | Where-Object { $_ -ne '/sdcard/Download/qa-pgp' -and $_ -ne '/sdcard/Download/' -and $_ -notmatch '^/sdcard/Download/qa-pgp/' })
        Check ($remote.Count -gt 0 -and $bad.Count -eq 0) "no adb call for '$($args2[0])' names a remote path outside /sdcard/Download/qa-pgp (saw: $($remote -join ', '))"
        $rm = @($r.Log | Where-Object { $_ -match ' shell rm ' })
        Check ($rm.Count -ge 1 -and @($rm | Where-Object { $_ -notmatch ' shell rm -rf /sdcard/Download/qa-pgp$' }).Count -eq 0) "the only removal for '$($args2[0])' is rm -rf of the qa-pgp folder"
    }

    # ---- -Clear: the folder goes, nothing is read, no mail is touched
    Reset-Server
    $sd = Join-Path $dir 'sd-clear'
    $r = Run (@('-Only', 'key', '-Serial', $S)) @{} $sd
    Check ((Names $r).Count -eq 3 -and (Stored).Count -eq 0) '-Only key pushes the files and delivers no mail'
    $r = Run @('-Clear', '-Serial', $S) @{} $sd
    CheckRun $r ($r.Code -eq 0 -and -not (Test-Path (Join-Path $sd 'Download\qa-pgp')) -and (Calls $r 'gh').Count -eq 0 -and $r.Out -match 'stays in dev-mail') '-Clear removes the folder, reads nothing from gh, and says the mail stays'

    # ---- an earlier run is replaced, not nested
    $sd = Join-Path $dir 'sd-reuse'
    $null = Run @('-Only', 'key', '-Serial', $S) @{} $sd
    $r = Run @('-Only', 'key', '-Serial', $S) @{} $sd
    CheckRun $r ($r.Code -eq 0 -and (Names $r).Count -eq 3 -and -not (Test-Path (Join-Path $sd 'Download\qa-pgp\qa-pgp'))) 'a second run leaves exactly the three files, none nested'

    # ---- -Only mail needs no device
    Reset-Server
    $r = Run (@('-Only', 'mail', '-Ref', 'my-branch/x') + $mail)
    CheckRun $r ($r.Code -eq 0 -and (Calls $r 'adb').Count -eq 0 -and (Stored).Count -eq 1 -and @(Calls $r 'gh' | Where-Object { $_ -match '\?ref=my-branch/x$' }).Count -eq 1) '-Only mail delivers one message, reads one fixture at the given -Ref and calls no adb'

    # ---- -Thread (#3087): the fixture, then a reply to it in the same conversation with the same encrypted body
    Reset-Server
    $r = Run (@('-Only', 'mail', '-Thread') + $mail)
    $st = Stored
    $sent = [IO.File]::ReadAllBytes((Join-Path $fixtures 'qa-pgp-encrypted.eml'))
    CheckRun $r ($r.Code -eq 0 -and $st.Count -eq 2 -and (Calls $r 'adb').Count -eq 0 -and (Calls $r 'gh').Count -eq 1 -and $r.Out -match 'same conversation') '-Thread delivers two messages from one fixture read'
    if ($st.Count -eq 2) {
        $latin1 = [Text.Encoding]::GetEncoding(28591)
        $first = [IO.File]::ReadAllBytes($st[0].FullName)
        Check ([Convert]::ToBase64String($first) -ceq [Convert]::ToBase64String($sent)) 'the first is the fixture, byte for byte'
        $two = $latin1.GetString([IO.File]::ReadAllBytes($st[1].FullName))
        $orig = $latin1.GetString($sent)
        $split = { param($t) $i = $t.IndexOf("`r`n`r`n"); @($t.Substring(0, $i), $t.Substring($i)) }
        $h2, $b2 = & $split $two
        $h1, $b1 = & $split $orig
        Check ($b2 -ceq $b1) "the reply's body (the PGP/MIME parts) is the fixture's, byte for byte"
        Check ($h2 -cmatch '(?m)^Message-ID: <qa-pgp-fixture-reply@example\.org>\r?$' -and $h2 -cmatch '(?m)^In-Reply-To: <qa-pgp-fixture@example\.org>\r?$' -and $h2 -cmatch '(?m)^References: <qa-pgp-fixture@example\.org>\r?$') 'the reply has its own Message-ID, and In-Reply-To and References name the first'
        Check ($h2 -cmatch '(?m)^Subject: Re: QA encrypted message with an attachment\r?$' -and @([regex]::Matches($h2, '(?im)^Subject:')).Count -eq 1 -and @([regex]::Matches($h2, '(?im)^Message-ID:')).Count -eq 1) 'the reply has one Subject, with Re:, and one Message-ID'
        Check ($h2 -cmatch '(?m)^Content-Type: multipart/encrypted; protocol="application/pgp-encrypted";\r?$' -and $h2 -match '(?m)^From: QA Sender') 'the reply keeps the other outer headers'
        Check ((Get-Content -LiteralPath ($st[1].FullName -replace '\.eml$', '.flags') -Raw).Trim() -eq '') 'the reply is unseen too'
    }
    # A fixture whose headers can't be replied to: refused before anything is delivered.
    $bad = Join-Path $dir 'fixtures-bad'
    New-Item -ItemType Directory -Force $bad | Out-Null
    Copy-Item (Join-Path $fixtures '*') $bad
    $badMail = Join-Path $bad 'qa-pgp-encrypted.eml'
    $latin1 = [Text.Encoding]::GetEncoding(28591)
    [IO.File]::WriteAllBytes($badMail, $latin1.GetBytes(($latin1.GetString($sent) -replace '(?m)^Message-ID:[^\r\n]*\r?\n', '')))
    Reset-Server
    $r = Run (@('-Thread', '-Serial', $S) + $mail) @{ FAKE_FIXTURES = $bad }
    CheckRun $r ($r.Code -eq 2 -and (Stored).Count -eq 0 -and -not (Test-Path (Join-Path $r.Sd 'Download')) -and $r.Out -match 'no single Message-ID') '-Thread with a fixture that has no Message-ID: refused before the push or any delivery'
    [IO.File]::WriteAllBytes($badMail, $latin1.GetBytes(($latin1.GetString($sent) -replace '(?m)^(Message-ID:[^\r\n]*\r?\n)', "`$1In-Reply-To: <x@example.org>`r`n")))
    $r = Run (@('-Only', 'mail', '-Thread') + $mail) @{ FAKE_FIXTURES = $bad }
    CheckRun $r ($r.Code -eq 2 -and (Stored).Count -eq 0) '-Thread with a fixture that already replies to something: refused'
    $r = Run (@('-Only', 'mail') + $mail) @{ FAKE_FIXTURES = $bad }
    CheckRun $r ($r.Code -eq 0 -and (Stored).Count -eq 1) 'without -Thread that fixture is still delivered as it is'

    # ---- fixtures that aren't what they should be: refused, nothing pushed or delivered
    Reset-Server
    $r = Run (@('-Serial', $S) + $mail) @{ FAKE_GH_FAIL = '1' }
    CheckRun $r ($r.Code -eq 2 -and -not (Test-Path (Join-Path $r.Sd 'Download')) -and (Stored).Count -eq 0) 'gh failing: refused, nothing pushed or delivered'
    $r = Run (@('-Serial', $S) + $mail) @{ FAKE_GH_TYPE = 'dir' }
    CheckRun $r ($r.Code -eq 2 -and (Stored).Count -eq 0) 'a path that is not a file: refused'
    $r = Run (@('-Serial', $S) + $mail) @{ FAKE_GH_SWAP = 'qa-pgp-encrypted.eml' }
    CheckRun $r ($r.Code -eq 2 -and -not (Test-Path (Join-Path $r.Sd 'Download')) -and (Stored).Count -eq 0) 'a key file that is not a key block: refused before the push'
    $r = Run (@('-Serial', $S) + $mail) @{ FAKE_PUSH_FAIL = '1' }
    CheckRun $r ($r.Code -eq 1 -and $r.Out -match 'adb push failed' -and (Stored).Count -eq 0) 'a failed push: exit 1, no message delivered'

    # ---- dev-mail: the certificate is checked, the login is atoms, a missing server is a clear failure
    $r = Run (@('-Only', 'mail', '-Port', "$port", '-CaFile', $otherCaFile))
    CheckRun $r ($r.Code -eq 1 -and (Stored).Count -eq 0) 'a server certificate another CA signed: refused, nothing delivered'
    $r = Run (@('-Only', 'mail', '-Port', "$port", '-CaFile', (Join-Path $dir 'missing.crt')))
    CheckRun $r ($r.Code -eq 1 -and (Stored).Count -eq 0) 'a CA file that is not there: it stops, nothing delivered'
    $r = Run (@('-Only', 'mail', '-User', 'test2@example.org') + $mail)
    CheckRun $r ($r.Code -eq 1 -and $r.Out -match 'login refused' -and (Stored).Count -eq 0) 'an unknown account: login refused, nothing delivered'
    $unused = New-Object Net.Sockets.TcpListener([Net.IPAddress]::Loopback, 0); $unused.Start(); $dead = $unused.LocalEndpoint.Port; $unused.Stop()
    $r = Run @('-Only', 'mail', '-Port', "$dead", '-CaFile', $caFile)
    CheckRun $r ($r.Code -eq 1 -and $r.Out -match 'not answering') 'dev-mail not running: exit 1 and says how to start it'
}
finally {
    if ($serverProc) { Stop-Process -Id $serverProc.Id -Force -ErrorAction SilentlyContinue }
    Remove-Item -LiteralPath $dir -Recurse -Force -ErrorAction SilentlyContinue
}
if ($failed -gt 0) { Write-Output "$failed check(s) failed"; exit 1 }
Write-Output 'all checks passed'
exit 0
