<#
.SYNOPSIS
Tests scripts/fleet/qa/slow-image.ps1 (#2950) against a fake dev-mail IMAP server (TLS on a free loopback port,
with a test CA and a certificate for 127.0.0.1 made here, named by QA_DEVMAIL_CA; LOGIN is read as the testkit reads it,
quotes kept in the token), a fake emu.ps1 and a fake adb that logs its calls: the argument checks, the refusals, the stored
message, the adb reverse and its removal, the hold time of each connection (its own clock), a client that sends bytes,
a client that leaves early, a second copy, a taken port, a failed delivery, a server certificate another CA signed (refused), the port hook without a CA (refused), and that the port is free afterwards.

.EXAMPLE
scripts/fleet/qa-slow-image.test.ps1
Prints one line per check and exits 0, or 1 when any check failed. Takes about 40 s (one run waits out its 30 s window).
#>
$qa = Join-Path $PSScriptRoot 'qa'
$script = Join-Path $qa 'slow-image.ps1'
$dir = Join-Path ([IO.Path]::GetTempPath()) "qa-slow-image-test-$PID"
New-Item -ItemType Directory -Force $dir | Out-Null
$failed = 0
function Check([bool] $ok, [string] $what) {
    if ($ok) { Write-Output "ok   $what" } else { Write-Output "FAIL $what"; $script:failed++ }
}
function CheckRun($Run, [bool] $ok, [string] $what) {
    Check $ok $what
    if (-not $ok) { Write-Output "     exit $($Run.Code)"; Write-Output "     out: $($Run.Out)" }
}

Set-Content -LiteralPath (Join-Path $dir 'emu.ps1') -Encoding utf8 -Value @'
if ($env:FAKE_EMU_DOWN) { [Console]::Error.WriteLine('emu: dev-mail isn''t running.'); exit 3 }
exit 0
'@
# Fake adb: logs every call to FAKE_LOG; answers like an emulator (a phone with FAKE_PHONE=1).
Set-Content -LiteralPath (Join-Path $dir 'adb.ps1') -Encoding utf8 -Value @'
Add-Content -LiteralPath $env:FAKE_LOG -Value ("adb " + ($args -join ' '))
$rest = @($args | Select-Object -Skip 2)
$j = $rest -join ' '
if ($rest[0] -eq 'get-state') { 'device' }
elseif ($rest[0] -eq 'reverse' -and $env:FAKE_REVERSE_FAIL -and $rest[1] -ne '--remove') { [Console]::Error.WriteLine('adb: error: closed'); exit 1 }
elseif ($j -eq 'shell getprop ro.kernel.qemu') { if ($env:FAKE_PHONE) { '' } else { '1' } }
exit 0
'@
Set-Content -LiteralPath (Join-Path $dir 'adb.cmd') -Encoding ascii -Value @"
@echo off
powershell -NoProfile -NonInteractive -ExecutionPolicy Bypass -File "%~dp0adb.ps1" %*
exit /b %ERRORLEVEL%
"@
# Fake IMAP: LOGIN (test@example.org only), SELECT, APPEND (message to msgs\NNNN.eml, flags to NNNN.flags), LOGOUT.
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
                # Like the testkit's split_command: tokens split on spaces, quotes kept, so a quoted account never matches.
                $tok = @($rest -split ' ')
                if ($tok.Count -eq 2 -and $tok[0] -ceq 'test@example.org' -and $tok[1] -ceq 'password') { Send $s "$tag OK LOGIN completed`r`n" } else { Send $s "$tag NO authentication failed`r`n" }
            }
            elseif ($cmd -eq 'SELECT') { Send $s "* 0 EXISTS`r`n$tag OK [READ-WRITE] SELECT completed`r`n" }
            elseif ($cmd -eq 'APPEND') {
                $m = [regex]::Match($rest, '^INBOX(?: \((?<f>[^)]*)\))? \{(?<n>\d+)\}$')
                if (-not $m.Success) { Send $s "$tag BAD APPEND`r`n"; continue }
                Send $s "+ go ahead`r`n"
                $n = [int]$m.Groups['n'].Value
                $buf = New-Object byte[] $n
                $got = 0
                while ($got -lt $n) { $r = $s.Read($buf, $got, $n - $got); if ($r -le 0) { break }; $got += $r }
                $null = Read-Line $s
                $folder = Join-Path $Dir 'msgs'
                New-Item -ItemType Directory -Force $folder | Out-Null
                $k = @(Get-ChildItem -LiteralPath $folder -Filter '*.eml').Count
                $name = '{0:D5}' -f ($k + 1)
                [IO.File]::WriteAllBytes((Join-Path $folder "$name.eml"), $buf)
                Set-Content -LiteralPath (Join-Path $folder "$name.flags") -Value $m.Groups['f'].Value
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

function Get-FreePort { $t = New-Object Net.Sockets.TcpListener([Net.IPAddress]::Loopback, 0); $t.Start(); $p = $t.LocalEndpoint.Port; $t.Stop(); return $p }
$devPort = Get-FreePort
$serverProc = $null
function Start-Server {
    if ($script:serverProc) { Stop-Process -Id $script:serverProc.Id -Force -ErrorAction SilentlyContinue }
    Remove-Item -Recurse -Force (Join-Path $dir 'msgs'), (Join-Path $dir 'ready') -ErrorAction SilentlyContinue
    $script:serverProc = Start-Process powershell -PassThru -WindowStyle Hidden -ArgumentList @('-NoProfile', '-NonInteractive', '-ExecutionPolicy', 'Bypass', '-File', (Join-Path $dir 'server.ps1'), '-Port', $devPort, '-Dir', $dir, '-Pfx', $pfxFile)
    for ($i = 0; $i -lt 100 -and -not (Test-Path (Join-Path $dir 'ready')); $i++) { Start-Sleep -Milliseconds 100 }
}
function Test-PortFree([int] $P) {
    try { $t = New-Object Net.Sockets.TcpListener([Net.IPAddress]::Loopback, $P); $t.Start(); $t.Stop(); return $true } catch { return $false }
}

$env:QA_EMU = Join-Path $dir 'emu.ps1'
$env:QA_ADB = Join-Path $dir 'adb.cmd'
$env:QA_DEVMAIL_PORT = "$devPort"
$env:QA_DEVMAIL_CA = $caFile
$env:QA_SLOW_IMAGE_MUTEX = "mailcrane-qa-slow-image-test-$PID"
$logFile = Join-Path $dir 'adb-log.txt'
$env:FAKE_LOG = $logFile
Set-Content -LiteralPath $logFile -Value ''
$acct = 'test@example.org'

function Invoke-Slow([string[]] $SlowArgs) {
    $out = & powershell -NoProfile -NonInteractive -ExecutionPolicy Bypass -File $script @SlowArgs 2>&1 | Out-String
    return [pscustomobject]@{ Code = $LASTEXITCODE; Out = $out }
}
function Start-Slow([string[]] $SlowArgs, [string] $Tag) {
    $o = Join-Path $dir "$Tag.out"
    $p = Start-Process powershell -PassThru -WindowStyle Hidden -RedirectStandardOutput $o -ArgumentList (@('-NoProfile', '-NonInteractive', '-ExecutionPolicy', 'Bypass', '-File', $script) + $SlowArgs)
    $null = $p.Handle   # keeps the exit code readable after the process ends
    return [pscustomobject]@{ Proc = $p; OutFile = $o }
}
function Wait-ForLog([string] $Pattern, [int] $Ms = 20000) {
    for ($i = 0; $i -lt $Ms / 100; $i++) {
        if (@(Get-Content -LiteralPath $logFile -ErrorAction SilentlyContinue | Where-Object { $_ -match $Pattern }).Count -gt 0) { return $true }
        Start-Sleep -Milliseconds 100
    }
    return $false
}
function Wait-ForOut([string] $File, [string] $Pattern, [int] $Ms = 20000) {
    for ($i = 0; $i -lt $Ms / 100; $i++) {
        if ((Test-Path $File) -and ((Get-Content -LiteralPath $File -Raw -ErrorAction SilentlyContinue) -match $Pattern)) { return $true }
        Start-Sleep -Milliseconds 100
    }
    return $false
}
# Seconds until the server side closes the connection (a read of 0 bytes / reset), checked every 50 ms.
function Measure-Hold($Client, [Diagnostics.Stopwatch] $sw, [double] $MaxSec) {
    $sock = $Client.Client
    while ($sw.Elapsed.TotalSeconds -lt $MaxSec) {
        try { if ($sock.Poll(0, [Net.Sockets.SelectMode]::SelectRead) -and $sock.Available -eq 0) { return $sw.Elapsed.TotalSeconds } } catch { return $sw.Elapsed.TotalSeconds }
        Start-Sleep -Milliseconds 50
    }
    return -1
}

try {
    Start-Server
    # ---- refusals: exit 2, the reason named, nothing delivered
    $cases = @(
        @{ n = 'no arguments'; a = @(); m = 'Account' },
        @{ n = 'a bad account'; a = @('-Account', 'a b@example.org'); m = 'Account must be' },
        @{ n = 'a non-ASCII account'; a = @('-Account', "t$([char]0xE9)st@example.org"); m = 'Account must be' },
        @{ n = 'an oversized account'; a = @('-Account', ('a' * 80 + '@example.org')); m = 'Account must be' }
    )
    foreach ($v in '4', '301', '0', '-5', 'abc') { $cases += @{ n = "Seconds $v"; a = @('-Account', $acct, '-Seconds', $v); m = 'Seconds must be' } }
    foreach ($v in '29', '1801', 'x') { $cases += @{ n = "Window $v"; a = @('-Account', $acct, '-Window', $v); m = 'Window must be' } }
    foreach ($v in '1023', '65536', 'q') { $cases += @{ n = "Port $v"; a = @('-Account', $acct, '-Port', $v); m = 'Port must be' } }
    $cases += @{ n = 'Window under Seconds + 10'; a = @('-Account', $acct, '-Seconds', '60', '-Window', '69'); m = 'at least -Seconds + 10' }
    foreach ($c in $cases) {
        $r = Invoke-Slow $c.a
        CheckRun $r ($r.Code -eq 2 -and $r.Out -match 'refused' -and $r.Out -match [regex]::Escape($c.m)) "refused: $($c.n) (exit 2, says why)"
    }
    Check (-not (Test-Path (Join-Path $dir 'msgs'))) 'the refusals delivered nothing'

    $p = Get-FreePort
    $env:FAKE_EMU_DOWN = '1'
    $r = Invoke-Slow @('-Account', $acct, '-Port', $p)
    CheckRun $r ($r.Code -eq 2 -and $r.Out -match "dev-mail isn't running") 'refused: dev-mail is not running'
    Remove-Item Env:\FAKE_EMU_DOWN
    $env:FAKE_PHONE = '1'
    $r = Invoke-Slow @('-Account', $acct, '-Port', $p)
    CheckRun $r ($r.Code -eq 2 -and $r.Out -match 'not an emulator') 'refused: a phone'
    Remove-Item Env:\FAKE_PHONE
    $held = New-Object Net.Sockets.TcpListener([Net.IPAddress]::Loopback, $p); $held.Start()
    $r = Invoke-Slow @('-Account', $acct, '-Port', $p)
    CheckRun $r ($r.Code -eq 2 -and $r.Out -match 'already in use') 'refused: the port is taken'
    $held.Stop()
    Check (-not (Test-Path (Join-Path $dir 'msgs'))) 'the refusals (dev-mail down, a phone, a taken port) delivered nothing'

    # ---- delivery refused by the server: exit 1, nothing listens
    $r = Invoke-Slow @('-Account', 'nobody@example.org', '-Port', $p)
    CheckRun $r ($r.Code -eq 1 -and $r.Out -match 'delivery to nobody@example.org failed' -and (Test-PortFree $p)) 'a refused login: exit 1, says so, nothing listens'

    # ---- the certificate is checked: a server another CA signed, a CA file that is missing, the port hook without a CA
    $env:QA_DEVMAIL_CA = $otherCaFile
    $r = Invoke-Slow @('-Account', $acct, '-Port', $p)
    CheckRun $r ($r.Code -eq 1 -and $r.Out -match 'delivery to .* failed' -and (Test-PortFree $p) -and -not (Test-Path (Join-Path $dir 'msgs'))) 'a certificate not signed by the pinned CA: exit 1, nothing delivered, nothing listens'
    $env:QA_DEVMAIL_CA = Join-Path $dir 'missing.crt'
    $r = Invoke-Slow @('-Account', $acct, '-Port', $p)
    CheckRun $r ($r.Code -eq 1 -and $r.Out -match 'CA file' -and -not (Test-Path (Join-Path $dir 'msgs'))) 'a CA file that is not there: exit 1, nothing delivered'
    Remove-Item Env:\QA_DEVMAIL_CA
    $r = Invoke-Slow @('-Account', $acct, '-Port', $p)
    CheckRun $r ($r.Code -eq 2 -and $r.Out -match 'needs QA_DEVMAIL_CA') 'QA_DEVMAIL_PORT without QA_DEVMAIL_CA is refused (exit 2)'
    $env:QA_DEVMAIL_CA = $caFile

    # ---- adb reverse fails: exit 1, nothing delivered (no stray message), nothing listens
    $env:FAKE_REVERSE_FAIL = '1'
    $r = Invoke-Slow @('-Account', $acct, '-Port', $p)
    Remove-Item Env:\FAKE_REVERSE_FAIL
    CheckRun $r ($r.Code -eq 1 -and $r.Out -match 'adb reverse failed' -and (Test-PortFree $p) -and -not (Test-Path (Join-Path $dir 'msgs'))) 'a failed adb reverse: exit 1, no message delivered, nothing listens'

    # ---- a full run: Seconds 5, Window 30
    Set-Content -LiteralPath $logFile -Value ''
    $run = Start-Slow @('-Account', $acct, '-Seconds', '5', '-Window', '30', '-Port', "$p") 'run'
    $ready = Wait-ForLog 'reverse tcp:'
    Check $ready 'the run sets up adb reverse'
    # A second copy while the first runs: refused by the mutex, the first keeps running.
    $r2 = Invoke-Slow @('-Account', $acct, '-Port', "$(Get-FreePort)")
    CheckRun $r2 ($r2.Code -eq 2 -and $r2.Out -match 'another copy') 'a second copy is refused while one runs'
    Check (-not $run.Proc.HasExited) 'the first copy keeps running after the second is refused'
    $null = Wait-ForOut $run.OutFile 'Listening for'

    $a = New-Object Net.Sockets.TcpClient; $a.Connect('127.0.0.1', $p); $swA = [Diagnostics.Stopwatch]::StartNew()
    Start-Sleep -Seconds 2
    $b = New-Object Net.Sockets.TcpClient; $b.Connect('127.0.0.1', $p); $swB = [Diagnostics.Stopwatch]::StartNew()           # its own clock: starts 2 s later
    $bytesSent = [byte[]](22, 3, 1) + [byte[]](1..200 | ForEach-Object { 7 })     # a ClientHello-like blob
    $b.GetStream().Write($bytesSent, 0, $bytesSent.Length)
    $e = New-Object Net.Sockets.TcpClient; $e.Connect('127.0.0.1', $p); $e.Close()   # leaves at once
    $tA = Measure-Hold $a $swA 8
    $tB = Measure-Hold $b $swB 8
    Check ($tA -ge 0 -and $tA -ge 4 -and $tA -le 7) "connection A is held for 5 s +-2 s (closed after $([math]::Round($tA, 1)) s)"
    Check ($tB -ge 0 -and $tB -ge 4 -and $tB -le 7) "connection B (started 2 s later, sent bytes) is held for about 5 s (closed after $([math]::Round($tB, 1)) s)"
    Check ($b.Available -eq 0) 'nothing was written back to a client that sent bytes'
    $a.Close(); $b.Close()
    Check ($run.Proc.WaitForExit(40000)) 'the run ends by itself after its window'
    Start-Sleep -Milliseconds 300
    $out = Get-Content -LiteralPath $run.OutFile -Raw
    $run.Proc.WaitForExit()
    Check ($run.Proc.ExitCode -eq 0) 'exit 0 when the window ends'
    Check ($out -match 'connection 1 started' -and $out -match 'connection 3 started' -and $out -match 'connection 1 ended after' -and $out -match 'closed by the client') 'one line per connection start and end, an early leaver logged as closed by the client'
    Check ($out -match 'the image fails after 5 s; it is never shown' -and $out -match 'tap Show images, act within 5 s' -and $out -match 'Message-ID: <' -and $out -match 'Subject: QA slow image ' -and $out -match [regex]::Escape("https://127.0.0.1:$p/slow.png?")) 'the output names the Message-ID, Subject, image URL and what QA does next'
    Check (Test-PortFree $p) 'after exit the port is free'
    $log = @(Get-Content -LiteralPath $logFile | Where-Object { $_ })
    Check (@($log | Where-Object { $_ -match "reverse tcp:$p tcp:$p$" }).Count -eq 1 -and @($log | Where-Object { $_ -match "reverse --remove tcp:$p$" }).Count -eq 1) 'the fake adb saw the reverse and the matching reverse --remove'
    Check (@($log | Where-Object { $_ -match 'reverse' -and $_ -notmatch '^adb -s \S+ reverse' }).Count -eq 0) 'every reverse call carries the serial'

    # ---- the stored message, against this test's own constants
    $files = @(Get-ChildItem -LiteralPath (Join-Path $dir 'msgs') -Filter '*.eml')
    Check ($files.Count -eq 1) 'exactly one message was appended in all (refused runs append none)'
    $text = [IO.File]::ReadAllText($files[$files.Count - 1].FullName, [Text.Encoding]::UTF8)
    $head, $body = $text -split "`r`n`r`n", 2
    $head = $head -replace "`r", ''
    Check ($head -match '(?m)^Message-ID: <qa-slow-[0-9a-f]{32}@dev-mail\.invalid>$') 'the message has a unique Message-ID'
    Check ($head -match '(?m)^From: QA Slow <qa-slow@example\.net>$' -and $head -match '(?m)^Subject: QA slow image [0-9a-f]{8}$' -and $head -match '(?m)^Content-Type: text/html; charset=utf-8$' -and $head -match '(?m)^To: test@example\.org$') 'the headers are From QA Slow, Subject QA slow image <id>, text/html utf-8'
    $sid = [regex]::Match($head, 'Subject: QA slow image ([0-9a-f]{8})').Groups[1].Value
    Check ($body -match ('<img src="https://127\.0\.0\.1:' + $p + '/slow\.png\?' + $sid + '" width="64" height="64" alt="slow">') -and $body -match '<p>[^<]+</p>') 'the body is one paragraph and the image of the right URL and size'
    $flags = (Get-Content -LiteralPath ($files[$files.Count - 1].FullName -replace '\.eml$', '.flags') -Raw).Trim()
    Check ($flags -notmatch 'Seen') 'the message is stored without \Seen (unseen)'
    $storedId = [regex]::Match($head, '(?m)^Message-ID: (<[^>]+>)').Groups[1].Value
    Check ($storedId -and $out.Contains("Message-ID: $storedId")) 'the Message-ID printed is the stored one'
}
finally {
    if ($serverProc) { Stop-Process -Id $serverProc.Id -Force -ErrorAction SilentlyContinue }
    Remove-Item Env:\FAKE_EMU_DOWN, Env:\FAKE_PHONE, Env:\FAKE_REVERSE_FAIL, Env:\QA_DEVMAIL_CA, Env:\QA_DEVMAIL_PORT, Env:\QA_SLOW_IMAGE_MUTEX -ErrorAction SilentlyContinue
    Remove-Item -Recurse -Force $dir -ErrorAction SilentlyContinue
}
if ($failed -gt 0) { Write-Output "$failed check(s) failed"; exit 1 }
exit 0
