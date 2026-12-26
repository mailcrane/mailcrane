<#
.SYNOPSIS
Tests scripts/fleet/qa/deliver.ps1 (#2962) against a fake gh (a folder of files standing for the PR's head commit) and a
fake dev-mail IMAP server over TLS with a certificate signed by a test CA: the path and argument refusals, the PR checks
(closed, fork, pushed to meanwhile), the caps, what is read from where, the APPEND bytes (CRLF), a server with the wrong
certificate (nothing sent, no password), a refused login, a refused APPEND, and the QA allow lines.

.EXAMPLE
scripts/fleet/qa-deliver.test.ps1
Prints one line per check and exits 0, or 1 when any check failed.
#>
$script = Join-Path $PSScriptRoot 'qa\deliver.ps1'
$dir = Join-Path ([IO.Path]::GetTempPath()) "qa-deliver-test-$PID"
New-Item -ItemType Directory -Force $dir | Out-Null
$failed = 0
function Check([bool] $ok, [string] $what) {
    if ($ok) { Write-Output "ok   $what" } else { Write-Output "FAIL $what"; $script:failed++ }
}
function CheckRun($Run, [bool] $ok, [string] $what) {
    Check $ok $what
    if (-not $ok) { Write-Output "     exit $($Run.Code)"; Write-Output "     out: $($Run.Out)" }
}
$head = 'a' * 40
$moved = 'b' * 40
$rootDir = 'tests/fixtures/invites'
$repo = Join-Path $dir 'repo'
New-Item -ItemType Directory -Force (Join-Path $repo $rootDir) | Out-Null
New-Item -ItemType Directory -Force (Join-Path $repo 'tests/fixtures/many') | Out-Null
New-Item -ItemType Directory -Force (Join-Path $repo 'tests/fixtures/empty') | Out-Null
New-Item -ItemType Directory -Force (Join-Path $repo 'core/crates/mailcrane-core/tests/fixtures/x') | Out-Null
New-Item -ItemType Directory -Force (Join-Path $repo 'other') | Out-Null
[IO.File]::WriteAllText((Join-Path $repo "$rootDir/sent-by.eml"), "From: a@example.net`nTo: test@example.org`nSubject: SENT-BY`n`nbody`n")
[IO.File]::WriteAllText((Join-Path $repo "$rootDir/shared.eml"), "From: b@example.net`r`nTo: test@example.org`r`nSubject: shared`r`n`r`nbody`r`n")
[IO.File]::WriteAllText((Join-Path $repo "$rootDir/notes.txt"), 'not mail')
[IO.File]::WriteAllText((Join-Path $repo 'tests/fixtures/empty/readme.txt'), 'no mail here')
[IO.File]::WriteAllText((Join-Path $repo 'core/crates/mailcrane-core/tests/fixtures/x/one.eml'), "Subject: core`r`n`r`nx`r`n")
[IO.File]::WriteAllText((Join-Path $repo 'other/outside.eml'), "Subject: outside`r`n`r`nx`r`n")
[IO.File]::WriteAllBytes((Join-Path $repo 'tests/fixtures/big.eml'), [byte[]]::new(300KB))
for ($i = 1; $i -le 21; $i++) { [IO.File]::WriteAllText((Join-Path $repo ('tests/fixtures/many/m{0:00}.eml' -f $i)), "Subject: $i`r`n`r`nx`r`n") }
New-Item -ItemType Directory -Force (Join-Path $repo 'tests/fixtures/sixteen') | Out-Null
# An empty .eml after a good one (#2964 review), and a conversation with the account's own reply (*.sent.eml).
New-Item -ItemType Directory -Force (Join-Path $repo 'tests/fixtures/withempty') | Out-Null
[IO.File]::WriteAllText((Join-Path $repo 'tests/fixtures/withempty/a.eml'), "Subject: a`r`n`r`nx`r`n")
[IO.File]::WriteAllBytes((Join-Path $repo 'tests/fixtures/withempty/b.eml'), [byte[]]::new(0))
New-Item -ItemType Directory -Force (Join-Path $repo 'tests/fixtures/conv') | Out-Null
[IO.File]::WriteAllText((Join-Path $repo 'tests/fixtures/conv/1-ask.eml'), "Subject: ask`r`n`r`nx`r`n")
[IO.File]::WriteAllText((Join-Path $repo 'tests/fixtures/conv/2-reply.Sent.eml'), "Subject: Re: ask`r`n`r`ny`r`n")
New-Item -ItemType Directory -Force (Join-Path $repo 'tests/fixtures/sentonly') | Out-Null
[IO.File]::WriteAllText((Join-Path $repo 'tests/fixtures/sentonly/r.sent.eml'), "Subject: mine`r`n`r`nz`r`n")
for ($i = 1; $i -le 10; $i++) { [IO.File]::WriteAllBytes((Join-Path $repo ('tests/fixtures/sixteen/s{0:00}.eml' -f $i)), [byte[]]::new(250KB)) }

# Fake gh: `pr view` answers from FAKE_PR (json), the second and later calls from FAKE_PR2 when set; `api .../contents/<p>?ref=<sha>`
# answers from the repo folder only for the head SHA. Every call is logged. FAKE_SYMLINK='<asked>=<target>' answers a
# request for <asked> as the contents API answers a symlink to a file: the target's content and path, type file.
Set-Content -LiteralPath (Join-Path $dir 'gh.ps1') -Encoding utf8 -Value @'
Add-Content -LiteralPath $env:FAKE_LOG -Value ('gh ' + ($args -join ' '))
if ($args[0] -eq 'pr' -and $args[1] -eq 'view') {
    $n = Join-Path $env:FAKE_DIR 'prcalls'
    $k = if (Test-Path $n) { [int](Get-Content $n) + 1 } else { 1 }
    Set-Content $n $k
    if ($k -gt 1 -and $env:FAKE_PR2) { $env:FAKE_PR2 } else { $env:FAKE_PR }
    exit 0
}
if ($args[0] -eq 'api' -and $args[1] -match '^repos/mailcrane/mailcrane/contents/(?<p>[^?]+)\?ref=(?<r>[0-9a-f]+)$') {
    if ($Matches.r -ne ('a' * 40)) { [Console]::Error.WriteLine('gh: Not Found (HTTP 404)'); exit 1 }
    $asked = $Matches.p
    if ($env:FAKE_SYMLINK -and $asked -ceq ($env:FAKE_SYMLINK -split '=', 2)[0]) { $Matches.p = ($env:FAKE_SYMLINK -split '=', 2)[1] }
    $f = Join-Path (Join-Path $env:FAKE_DIR 'repo') $Matches.p
    if (Test-Path -LiteralPath $f -PathType Container) {
        $rows = @(Get-ChildItem -LiteralPath $f | ForEach-Object { [ordered]@{ name = $_.Name; path = "$($Matches.p)/$($_.Name)"; type = $(if ($_.PSIsContainer) { 'dir' } else { 'file' }); size = $(if ($_.PSIsContainer) { 0 } else { $_.Length }) } })
        ConvertTo-Json -InputObject $rows -Depth 4 -Compress
        exit 0
    }
    if (Test-Path -LiteralPath $f -PathType Leaf) {
        $b = [IO.File]::ReadAllBytes($f)
        $enc = [Convert]::ToBase64String($b, 'InsertLineBreaks')
        if ($env:FAKE_NO_CONTENT) { $enc = '' }
        [ordered]@{ name = (Split-Path $f -Leaf); path = $Matches.p; type = 'file'; size = $b.Length; encoding = $(if ($env:FAKE_NO_CONTENT) { 'none' } else { 'base64' }); content = $enc } | ConvertTo-Json -Compress
        exit 0
    }
    [Console]::Error.WriteLine('gh: Not Found (HTTP 404)'); exit 1
}
[Console]::Error.WriteLine('fake gh: unexpected call'); exit 1
'@
Set-Content -LiteralPath (Join-Path $dir 'gh.cmd') -Encoding ascii -Value @"
@echo off
powershell -NoProfile -NonInteractive -ExecutionPolicy Bypass -File "%~dp0gh.ps1" %*
exit /b %ERRORLEVEL%
"@

# A CA, a server certificate for 127.0.0.1 signed by it (with its key), and one signed by another CA.
function New-KeyedCert([string] $Subject, $IssuerCert, [bool] $IsCa) {
    $rsa = [Security.Cryptography.RSA]::Create(2048)
    $req = [Security.Cryptography.X509Certificates.CertificateRequest]::new("CN=$Subject", $rsa, [Security.Cryptography.HashAlgorithmName]::SHA256, [Security.Cryptography.RSASignaturePadding]::Pkcs1)
    $req.CertificateExtensions.Add([Security.Cryptography.X509Certificates.X509BasicConstraintsExtension]::new($IsCa, $false, 0, $true))
    if (-not $IsCa) {
        $b = [Security.Cryptography.X509Certificates.SubjectAlternativeNameBuilder]::new()
        $b.AddIpAddress([Net.IPAddress]::Parse('127.0.0.1'))
        $req.CertificateExtensions.Add($b.Build())
    }
    $from = [datetimeoffset]::Now.AddDays(-1); $to = [datetimeoffset]::Now.AddDays($(if ($null -eq $IssuerCert) { 30 } else { 10 }))
    if ($null -eq $IssuerCert) { return $req.CreateSelfSigned($from, $to) }
    $serial = [byte[]](1..8 | ForEach-Object { Get-Random -Maximum 255 }); $serial[0] = 1
    $signed = $req.Create($IssuerCert, $from, $to, $serial)
    return [Security.Cryptography.X509Certificates.RSACertificateExtensions]::CopyWithPrivateKey($signed, $rsa)
}
$ca = New-KeyedCert 'qa deliver test ca' $null $true
$otherCa = New-KeyedCert 'other ca' $null $true
$caFile = Join-Path $dir 'ca.crt'
[IO.File]::WriteAllBytes($caFile, $ca.Export([Security.Cryptography.X509Certificates.X509ContentType]::Cert))
$goodPfx = Join-Path $dir 'good.pfx'
[IO.File]::WriteAllBytes($goodPfx, (New-KeyedCert 'srv' $ca $false).Export([Security.Cryptography.X509Certificates.X509ContentType]::Pfx, 'pw'))
$badPfx = Join-Path $dir 'bad.pfx'
[IO.File]::WriteAllBytes($badPfx, (New-KeyedCert 'srv' $otherCa $false).Export([Security.Cryptography.X509Certificates.X509ContentType]::Pfx, 'pw'))

# Fake dev-mail: TLS, LOGIN (atoms, test@example.org / password), APPEND "<folder>" or INBOX with a literal, LOGOUT. Folder 'Nope' is
# refused. Every line it reads (not the literal) goes to imap.log; messages go to msgs\NNNNN.eml.
Set-Content -LiteralPath (Join-Path $dir 'server.ps1') -Encoding utf8 -Value @'
param([int] $Port, [string] $Dir, [string] $Pfx)
$cert = [Security.Cryptography.X509Certificates.X509Certificate2]::new($Pfx, 'pw', [Security.Cryptography.X509Certificates.X509KeyStorageFlags]'Exportable,PersistKeySet,UserKeySet')
$l = New-Object Net.Sockets.TcpListener([Net.IPAddress]::Loopback, $Port)
$l.Start()
Set-Content -LiteralPath (Join-Path $Dir 'ready') -Value 'x'
function Read-Line($s) {
    $b = New-Object Collections.Generic.List[byte]
    while ($true) { $x = $s.ReadByte(); if ($x -lt 0) { return $null }; if ($x -eq 10) { break }; $b.Add([byte]$x) }
    return ([Text.Encoding]::UTF8.GetString($b.ToArray())).TrimEnd("`r")
}
function Send($s, [string] $t) { $by = [Text.Encoding]::UTF8.GetBytes($t); $s.Write($by, 0, $by.Length); $s.Flush() }
$log = Join-Path $Dir 'imap.log'
while ($true) {
    $c = $l.AcceptTcpClient()
    try {
        $s = New-Object Net.Security.SslStream($c.GetStream(), $false)
        $s.AuthenticateAsServer($cert, $false, [Security.Authentication.SslProtocols]::Tls12, $false)
        Send $s "* OK fake dev-mail`r`n"
        while ($true) {
            $line = Read-Line $s
            if ($null -eq $line) { break }
            Add-Content -LiteralPath $log -Value $line
            $tag, $cmd, $rest = $line -split ' ', 3
            $cmd = $cmd.ToUpperInvariant()
            if ($cmd -eq 'LOGIN') {
                if ($rest -ceq 'test@example.org password') { Send $s "$tag OK LOGIN completed`r`n" } else { Send $s "$tag NO [AUTHENTICATIONFAILED] bad login`r`n" }
            }
            elseif ($cmd -eq 'APPEND') {
                $m = [regex]::Match($rest, '^(?<f>INBOX|"[^"]+") \{(?<n>\d+)\}$')
                if (-not $m.Success) { Send $s "$tag BAD APPEND`r`n"; continue }
                if ($m.Groups['f'].Value -eq '"Nope"') { Send $s "$tag NO [TRYCREATE] no such folder`r`n"; continue }
                Send $s "+ go ahead`r`n"
                $n = [int]$m.Groups['n'].Value
                $buf = New-Object byte[] $n
                $got = 0
                while ($got -lt $n) { $r = $s.Read($buf, $got, $n - $got); if ($r -le 0) { break }; $got += $r }
                $null = Read-Line $s
                $folder = Join-Path $Dir 'msgs'
                New-Item -ItemType Directory -Force $folder | Out-Null
                $k = @(Get-ChildItem -LiteralPath $folder -Filter '*.eml').Count
                [IO.File]::WriteAllBytes((Join-Path $folder ('{0:D5}.eml' -f ($k + 1))), $buf)
                Add-Content -LiteralPath (Join-Path $folder 'folders.txt') -Value $m.Groups['f'].Value
                Send $s "$tag OK APPEND completed`r`n"
            }
            elseif ($cmd -eq 'LOGOUT') { Send $s "* BYE`r`n$tag OK LOGOUT completed`r`n"; break }
            else { Send $s "$tag BAD unsupported`r`n" }
        }
    } catch { Add-Content -LiteralPath $log -Value "handshake or stream error: $($_.Exception.Message)" }
    try { $c.Close() } catch { }
}
'@
function Get-FreePort { $t = New-Object Net.Sockets.TcpListener([Net.IPAddress]::Loopback, 0); $t.Start(); $p = $t.LocalEndpoint.Port; $t.Stop(); return $p }
$goodPort = Get-FreePort
$badPort = Get-FreePort
$procs = @()
function Start-Server([int] $Port, [string] $Pfx, [string] $Sub) {
    $d = Join-Path $dir $Sub
    New-Item -ItemType Directory -Force $d | Out-Null
    $p = Start-Process powershell -PassThru -WindowStyle Hidden -ArgumentList @('-NoProfile', '-NonInteractive', '-ExecutionPolicy', 'Bypass', '-File', (Join-Path $dir 'server.ps1'), '-Port', $Port, '-Dir', $d, '-Pfx', $Pfx)
    $script:procs += $p
    for ($i = 0; $i -lt 150 -and -not (Test-Path (Join-Path $d 'ready')); $i++) { Start-Sleep -Milliseconds 100 }
    return $d
}
$goodDir = Start-Server $goodPort $goodPfx 'good'
$badDir = Start-Server $badPort $badPfx 'bad'
function Reset-Server([string] $D) { Remove-Item -Recurse -Force (Join-Path $D 'msgs'), (Join-Path $D 'imap.log') -ErrorAction SilentlyContinue }

$logFile = Join-Path $dir 'gh-log.txt'
$env:QA_GH = Join-Path $dir 'gh.cmd'
$env:FAKE_LOG = $logFile
$env:FAKE_DIR = $dir
$prOpen = (@{ headRefOid = $head; isCrossRepository = $false; state = 'OPEN' } | ConvertTo-Json -Compress)
$env:FAKE_PR = $prOpen
Remove-Item Env:FAKE_PR2 -ErrorAction SilentlyContinue

function Invoke-Deliver([string[]] $DeliverArgs) {
    Remove-Item -LiteralPath (Join-Path $dir 'prcalls') -ErrorAction SilentlyContinue
    Set-Content -LiteralPath $logFile -Value ''
    $out = & powershell -NoProfile -NonInteractive -ExecutionPolicy Bypass -File $script @DeliverArgs 2>&1 | Out-String
    return [pscustomobject]@{ Code = $LASTEXITCODE; Out = $out }
}
function Get-Msgs([string] $D) { @(Get-ChildItem -LiteralPath (Join-Path $D 'msgs') -Filter '*.eml' -ErrorAction SilentlyContinue | Sort-Object Name) }
function Get-GhLog { @(Get-Content -LiteralPath $logFile -ErrorAction SilentlyContinue | Where-Object { $_ }) }
function Common([int] $Port = $goodPort) { @('-Port', "$Port", '-CaFile', $caFile) }
try {
    # ---- the argument and path refusals: no gh call, nothing delivered
    foreach ($bad in @('other/outside.eml', '../tests/fixtures/x.eml', 'tests/fixtures/../../etc/passwd.eml', '/tests/fixtures/invites/shared.eml',
            'tests/fixtures//invites/shared.eml', 'tests/fixtures/in vites/shared.eml', 'tests/fixtures/invites/shared.eml;calc', 'tests/fixtures/invites/sh*.eml',
            'C:/tests/fixtures/shared.eml', 'tests/fixtures/invites/shared.eml?ref=main', "tests/fixtures/invites/s`nx.eml", 'tests/fixturesx/a.eml', 'core/crates/x/src/a.eml')) {
        $r = Invoke-Deliver (@('-Pr', '5', '-Path', $bad) + (Common))
        CheckRun $r ($r.Code -eq 2 -and (Get-GhLog).Count -eq 0 -and $r.Out -match 'refused' -and $r.Out -notmatch "`nx") "path '$($bad -replace "`n", '\n')' is refused before gh is called"
    }
    $r = Invoke-Deliver (@('-Pr', '0', '-Path', "$rootDir/shared.eml") + (Common))
    CheckRun $r ($r.Code -eq 2 -and $r.Out -match 'PR number') '-Pr 0 is refused'
    $r = Invoke-Deliver (@('-Pr', '5', '-Path', "$rootDir/shared.eml", '-User', 'x@gmail.com') + (Common))
    CheckRun $r ($r.Code -eq 2 -and $r.Out -match 'dev-mail account' -and (Get-GhLog).Count -eq 0) 'a user outside example.org is refused'
    foreach ($badFolder in 'a"b', 'a\b', '&AwEDAQ', "a`r`nb") {
        $r = Invoke-Deliver (@('-Pr', '5', '-Path', "$rootDir/shared.eml", '-Folder', $badFolder) + (Common))
        CheckRun $r ($r.Code -eq 2 -and $r.Out -match 'modified UTF-7' -and (Get-GhLog).Count -eq 0) "folder '$($badFolder -replace "[`r`n]", '?')' is refused"
    }
    $r = Invoke-Deliver (@('-Pr', '5', '-Path', "$rootDir/notes.txt") + (Common))
    CheckRun $r ($r.Code -eq 2 -and $r.Out -match 'not an .eml') 'a .txt file is refused'

    # ---- the PR checks
    foreach ($case in @(@('closed', @{ headRefOid = $head; isCrossRepository = $false; state = 'CLOSED' }, 'not open'), @('fork', @{ headRefOid = $head; isCrossRepository = $true; state = 'OPEN' }, 'fork'), @('no head', @{ headRefOid = 'zz'; isCrossRepository = $false; state = 'OPEN' }, 'head SHA'))) {
        $env:FAKE_PR = ($case[1] | ConvertTo-Json -Compress)
        Reset-Server $goodDir
        $r = Invoke-Deliver (@('-Pr', '5', '-Path', "$rootDir/shared.eml") + (Common))
        CheckRun $r ($r.Code -eq 2 -and $r.Out -match $case[2] -and (Get-Msgs $goodDir).Count -eq 0 -and @(Get-GhLog | Where-Object { $_ -match 'contents' }).Count -eq 0) "a $($case[0]) PR is refused, no file is read"
    }
    # The fork check fails closed (#2964 review): a missing or null isCrossRepository is refused too.
    foreach ($case in @(@('missing', @{ headRefOid = $head; state = 'OPEN' }), @('null', @{ headRefOid = $head; isCrossRepository = $null; state = 'OPEN' }))) {
        $env:FAKE_PR = ($case[1] | ConvertTo-Json -Compress)
        Reset-Server $goodDir
        $r = Invoke-Deliver (@('-Pr', '5', '-Path', "$rootDir/shared.eml") + (Common))
        CheckRun $r ($r.Code -eq 2 -and $r.Out -match 'fork' -and (Get-Msgs $goodDir).Count -eq 0 -and @(Get-GhLog | Where-Object { $_ -match 'contents' }).Count -eq 0) "isCrossRepository $($case[0]): refused as a possible fork, no file is read"
    }
    $env:FAKE_PR = $prOpen
    $env:FAKE_PR2 = (@{ headRefOid = $moved; isCrossRepository = $false; state = 'OPEN' } | ConvertTo-Json -Compress)
    Reset-Server $goodDir
    $r = Invoke-Deliver (@('-Pr', '5', '-Path', "$rootDir/shared.eml") + (Common))
    CheckRun $r ($r.Code -eq 2 -and $r.Out -match 'pushed to' -and (Get-Msgs $goodDir).Count -eq 0) 'a push while the files were read stops the delivery'
    Remove-Item Env:FAKE_PR2

    # ---- one file: read at the head SHA, appended with CRLF, to INBOX
    Reset-Server $goodDir
    $r = Invoke-Deliver (@('-Pr', '5', '-Path', "$rootDir/sent-by.eml") + (Common))
    $m = Get-Msgs $goodDir
    CheckRun $r ($r.Code -eq 0 -and $r.Out -match 'delivered 1 file' -and $r.Out -match 'sent-by\.eml') 'one file is delivered (exit 0)'
    Check ($m.Count -eq 1 -and [Text.Encoding]::ASCII.GetString([IO.File]::ReadAllBytes($m[0].FullName)) -ceq "From: a@example.net`r`nTo: test@example.org`r`nSubject: SENT-BY`r`n`r`nbody`r`n") 'the stored message is the file with CRLF line ends'
    $gl = Get-GhLog
    Check (@($gl | Where-Object { $_ -match "contents/$rootDir/sent-by\.eml\?ref=$head" }).Count -eq 1) 'the file was asked for at the head SHA'
    Check (@($gl | Where-Object { $_ -match 'contents' -and $_ -notmatch "ref=$head" }).Count -eq 0) 'no read names another ref'
    $il = @(Get-Content (Join-Path $goodDir 'imap.log'))
    Check ($il[0] -cmatch '^d1 LOGIN test@example\.org password$' -and $il[1] -cmatch '^d2 APPEND INBOX \{\d+\}$' -and $il[-1] -cmatch '^d3 LOGOUT$') "LOGIN with atoms, APPEND INBOX, LOGOUT (got $($il -join ' | '))"
    Check ((Get-Content (Join-Path $goodDir 'msgs\folders.txt')) -ceq 'INBOX') 'the folder was INBOX'

    # ---- a CRLF file is stored unchanged; a folder gives its .eml files only, sorted; another folder and user
    Reset-Server $goodDir
    $r = Invoke-Deliver (@('-Pr', '5', '-Path', "$rootDir/") + (Common))
    $m = Get-Msgs $goodDir
    CheckRun $r ($r.Code -eq 0 -and $m.Count -eq 2 -and $r.Out -match 'sent-by\.eml, shared\.eml') 'a folder delivers its two .eml files and skips notes.txt'
    Check ($m.Count -eq 2 -and [IO.File]::ReadAllText($m[1].FullName) -ceq [IO.File]::ReadAllText((Join-Path $repo "$rootDir/shared.eml"))) 'a file that already has CRLF is stored byte for byte'
    Reset-Server $goodDir
    $r = Invoke-Deliver (@('-Pr', '5', '-Path', 'core/crates/mailcrane-core/tests/fixtures/x/one.eml', '-Folder', 'Zeta') + (Common))
    CheckRun $r ($r.Code -eq 0 -and (Get-Content (Join-Path $goodDir 'msgs\folders.txt')) -ceq '"Zeta"') 'a core crate fixture goes to a named folder, quoted'
    Reset-Server $goodDir
    $r = Invoke-Deliver (@('-Pr', '5', '-Path', "$rootDir/shared.eml", '-User', 'test2@example.org') + (Common))
    CheckRun $r ($r.Code -eq 1 -and $r.Out -match 'login refused' -and (Get-Msgs $goodDir).Count -eq 0) 'a refused login (the fake knows only test@) is exit 1 and nothing is stored'

    # ---- the caps and what the API can't give
    $r = Invoke-Deliver (@('-Pr', '5', '-Path', 'tests/fixtures/big.eml') + (Common))
    CheckRun $r ($r.Code -eq 2 -and $r.Out -match 'limit') 'a file over 256 KiB is refused'
    Reset-Server $goodDir
    $r = Invoke-Deliver (@('-Pr', '5', '-Path', 'tests/fixtures/many') + (Common))
    CheckRun $r ($r.Code -eq 2 -and $r.Out -match '21 \.eml files' -and (Get-Msgs $goodDir).Count -eq 0) 'a folder of 21 files is refused'
    $r = Invoke-Deliver (@('-Pr', '5', '-Path', 'tests/fixtures/sixteen') + (Common))
    CheckRun $r ($r.Code -eq 2 -and $r.Out -match 'in all' -and (Get-Msgs $goodDir).Count -eq 0) 'a folder over 2 MiB in all is refused and nothing is delivered'
    $r = Invoke-Deliver (@('-Pr', '5', '-Path', 'tests/fixtures/empty') + (Common))
    CheckRun $r ($r.Code -eq 2 -and $r.Out -match 'no \.eml') 'a folder with no .eml is refused'
    $r = Invoke-Deliver (@('-Pr', '5', '-Path', 'tests/fixtures/invites/missing.eml') + (Common))
    CheckRun $r ($r.Code -eq 2 -and $r.Out -match "isn't there") 'a file the PR does not have is refused'
    # An empty .eml (#2964 review): refused before dev-mail is touched, so the good file before it isn't delivered either.
    Reset-Server $goodDir
    $r = Invoke-Deliver (@('-Pr', '5', '-Path', 'tests/fixtures/withempty') + (Common))
    CheckRun $r ($r.Code -eq 2 -and $r.Out -match 'b\.eml is empty' -and (Get-Msgs $goodDir).Count -eq 0 -and -not (Test-Path (Join-Path $goodDir 'imap.log'))) 'a folder with an empty .eml is refused (exit 2) and nothing is delivered'
    $r = Invoke-Deliver (@('-Pr', '5', '-Path', 'tests/fixtures/withempty/b.eml') + (Common))
    CheckRun $r ($r.Code -eq 2 -and $r.Out -match 'is empty' -and (Get-Msgs $goodDir).Count -eq 0) 'one empty .eml is refused (exit 2)'
    # A symlink under tests/fixtures to a file elsewhere (#2964 self-review): GitHub answers with the target's path, refused.
    Reset-Server $goodDir
    $env:FAKE_SYMLINK = "$rootDir/shared.eml=other/outside.eml"
    $r = Invoke-Deliver (@('-Pr', '5', '-Path', "$rootDir/shared.eml") + (Common))
    CheckRun $r ($r.Code -eq 2 -and $r.Out -match 'other/outside\.eml' -and (Get-Msgs $goodDir).Count -eq 0) 'a symlink to a file outside the fixtures is refused (exit 2), nothing delivered'
    Remove-Item Env:FAKE_SYMLINK
    $env:FAKE_NO_CONTENT = '1'
    $r = Invoke-Deliver (@('-Pr', '5', '-Path', "$rootDir/shared.eml") + (Common))
    CheckRun $r ($r.Code -eq 2 -and $r.Out -match 'without its content') 'an answer with no content is refused'
    Remove-Item Env:FAKE_NO_CONTENT

    # ---- *.sent.eml goes to Sent, as dev-mail serves it (#2964 review); case-insensitive, as dev-mail.rs compares
    Reset-Server $goodDir
    $r = Invoke-Deliver (@('-Pr', '5', '-Path', 'tests/fixtures/conv') + (Common))
    $fl = @(Get-Content (Join-Path $goodDir 'msgs\folders.txt') -ErrorAction SilentlyContinue)
    CheckRun $r ($r.Code -eq 0 -and (Get-Msgs $goodDir).Count -eq 2 -and ($fl -join ',') -ceq 'INBOX,"Sent"' -and $r.Out -match 'Sent') 'with no -Folder, a conversation goes to INBOX and its .Sent.eml to Sent'
    Reset-Server $goodDir
    $r = Invoke-Deliver (@('-Pr', '5', '-Path', 'tests/fixtures/sentonly/r.sent.eml') + (Common))
    CheckRun $r ($r.Code -eq 0 -and (Get-Content (Join-Path $goodDir 'msgs\folders.txt')) -ceq '"Sent"') 'one *.sent.eml goes to Sent'
    foreach ($f in 'INBOX', 'Zeta') {
        Reset-Server $goodDir
        $r = Invoke-Deliver (@('-Pr', '5', '-Path', 'tests/fixtures/conv', '-Folder', $f) + (Common))
        CheckRun $r ($r.Code -eq 2 -and $r.Out -match '\.sent\.eml' -and (Get-Msgs $goodDir).Count -eq 0) "-Folder $f with a mix of *.sent.eml and other files is refused"
    }
    Reset-Server $goodDir
    $r = Invoke-Deliver (@('-Pr', '5', '-Path', 'tests/fixtures/sentonly', '-Folder', 'Zeta') + (Common))
    CheckRun $r ($r.Code -eq 0 -and (Get-Content (Join-Path $goodDir 'msgs\folders.txt')) -ceq '"Zeta"') 'an explicit -Folder with only *.sent.eml files is honoured'

    # ---- dev-mail's side
    Reset-Server $badDir
    $r = Invoke-Deliver (@('-Pr', '5', '-Path', "$rootDir/shared.eml") + (Common $badPort))
    $badLog = if (Test-Path (Join-Path $badDir 'imap.log')) { Get-Content (Join-Path $badDir 'imap.log') -Raw } else { '' }
    CheckRun $r ($r.Code -eq 1 -and $badLog -notmatch 'LOGIN' -and (Get-Msgs $badDir).Count -eq 0) 'a server whose certificate is not from dev-mail''s CA gets no password and no message'
    $free = Get-FreePort
    $r = Invoke-Deliver (@('-Pr', '5', '-Path', "$rootDir/shared.eml") + (Common $free))
    CheckRun $r ($r.Code -eq 1 -and $r.Out -match 'not answering') 'dev-mail not running: exit 1 and how to start it'
    $r = Invoke-Deliver @('-Pr', '5', '-Path', "$rootDir/shared.eml", '-Port', "$goodPort", '-CaFile', (Join-Path $dir 'missing.crt'))
    CheckRun $r ($r.Code -eq 1 -and $r.Out -match "CA file isn't there") 'no CA file: exit 1'
    Reset-Server $goodDir
    $r = Invoke-Deliver (@('-Pr', '5', '-Path', "$rootDir/shared.eml", '-Folder', 'Nope') + (Common))
    CheckRun $r ($r.Code -eq 1 -and $r.Out -match 'TRYCREATE' -and $r.Out -match 'after 0 of 1') 'a refused APPEND is exit 1 and says how many went in'

    # ---- the source and the allow lines
    $text = [IO.File]::ReadAllText($script)
    Check ($text -notmatch '(?i)\[string\] \$(Host|Server|Hostname|Address)\b') 'there is no host parameter'
    Check (([regex]::Matches($text, "BeginConnect\('([^']+)'")).Count -eq 1 -and $text -match "BeginConnect\('127\.0\.0\.1'") 'the one connection goes to 127.0.0.1'
    Check ($text -notmatch '\bGet-Content\b|ReadAllBytes|ReadAllText|Set-Location|\bgit ') 'the script reads no file from disk and runs no git (the PR files come from gh only)'
    Check ($text -notmatch 'return \$true \}|RemoteCertificateValidationCallback\] \{ \$true') 'the certificate callback never answers yes unchecked'
    $perm = Get-Content -Raw -LiteralPath (Join-Path $PSScriptRoot 'seat-permissions.json') | ConvertFrom-Json
    $qaAllow = @($perm.seats.qa.allow)
    foreach ($form in 'qa/deliver.ps1', 'qa/deliver.ps1 *') { Check ($qaAllow -ccontains "Bash({trusted}/$form)") "QA's allow list has the direct form '$form'" }
    foreach ($shell in 'powershell -NoProfile -File', 'pwsh -NoProfile -File', 'powershell.exe -NoProfile -File') {
        Check ($qaAllow -ccontains "Bash($shell {trusted}/qa/deliver.ps1 *)") "QA's allow list has '$shell ...'"
    }
    Check ($qaAllow -ccontains 'Bash(powershell -NoProfile -File {trusted}/qa/deliver.ps1)') "QA's allow list has the bare powershell form"
    Check (-not (@($perm.seats.review.allow) -match 'qa/deliver')) 'review is not given it'
    Check (-not (@($perm.allow) -match 'qa/deliver')) 'no seat but QA is given it'
}
finally {
    foreach ($p in $procs) { Stop-Process -Id $p.Id -Force -ErrorAction SilentlyContinue }
    Remove-Item -LiteralPath $dir -Recurse -Force -ErrorAction SilentlyContinue
}
if ($failed -gt 0) { Write-Output "$failed check(s) failed"; exit 1 }
Write-Output 'ok'
