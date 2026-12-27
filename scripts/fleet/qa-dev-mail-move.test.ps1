<#
.SYNOPSIS
Tests scripts/fleet/qa/dev-mail-move.ps1 (#3104) against a fake dev-mail IMAP server (TLS on a free loopback port, with a CA and
a certificate for 127.0.0.1 made here and named by QA_DEVMAIL_CA) and a fake emu.ps1. The fake server records every command it
gets, so each case checks the exact sequence: SELECT, UID SEARCH, then one UID MOVE, or UID COPY, UID STORE and UID EXPUNGE when
MOVE gets BAD. Also the refusals (exit 2), the certificate check, no match (no MOVE sent), several matches in one MOVE, a -To
that does not exist (NO, exit 1), a spaces-only folder, -From INBOX in another case, -Account and an unknown account.

.EXAMPLE
scripts/fleet/qa-dev-mail-move.test.ps1
Prints one line per check and `qa-dev-mail-move: ok`, or exits 1 when any check failed.
#>
$qa = Join-Path $PSScriptRoot 'qa'
$script = Join-Path $qa 'dev-mail-move.ps1'
$dir = Join-Path ([IO.Path]::GetTempPath()) "qa-dev-mail-move-test-$PID"
New-Item -ItemType Directory -Force $dir | Out-Null
$failed = 0
function Check([bool] $ok, [string] $what) {
    if ($ok) { Write-Output "ok   $what" } else { Write-Output "FAIL $what"; $script:failed++ }
}
function CheckRun($Run, [bool] $ok, [string] $what) {
    Check $ok $what
    if (-not $ok) { Write-Output "     exit $($Run.Code)"; Write-Output "     out: $($Run.Out)"; Write-Output "     sent: $((Get-Sent) -join ' | ')" }
}

# Fake emu.ps1: `dev-mail status` exits 0, or 1 when FAKE_EMU_DOWN is set.
Set-Content -LiteralPath (Join-Path $dir 'emu.ps1') -Encoding utf8 -Value @'
if ($env:FAKE_EMU_DOWN) { [Console]::Error.WriteLine('emu: dev-mail isn''t running (no live keeper recorded).'); exit 1 }
Write-Output 'emu: keeper: running'
exit 0
'@

# Fake IMAP server. It starts from seed.txt (one message per line: user|uid|folder|subject, with |D after it for one
# flagged \Deleted; a folder with no message is a line user||folder|) and keeps the mailbox in memory, writing it to state.txt (user|uid|folder|subject|deleted) after
# each change. Every command after LOGIN goes to sent.txt as it came. LOGIN takes test@ and test2@example.org with the
# password as atoms. SELECT and the target of MOVE and COPY must be a quoted folder that exists (INBOX in any case),
# or NO [NONEXISTENT]. UID SEARCH HEADER Subject "<text>" matches a subject holding
# the text, any case, and leaves out the messages flagged \Deleted only with UNDELETED after it; any other search, as
# dev-mail's testkit does with a key it doesn't know, answers with every message in the folder (#3106 review). FAKE_NOMOVE=1: UID MOVE
# answers BAD. FAKE_NOSEARCH=1: UID SEARCH answers NO. CAPABILITY names UIDPLUS unless FAKE_NOUIDPLUS=1.
# FAKE_NOEXPUNGE=1: UID EXPUNGE answers NO.
Set-Content -LiteralPath (Join-Path $dir 'server.ps1') -Encoding utf8 -Value @'
param([int] $Port, [string] $Dir, [string] $Pfx)
$cert = [Security.Cryptography.X509Certificates.X509Certificate2]::new($Pfx, 'x')
$msgs = New-Object Collections.Generic.List[object]
$folders = @{}
foreach ($line in @(Get-Content -LiteralPath (Join-Path $Dir 'seed.txt') -Encoding UTF8)) {
    $u, $id, $f, $s, $d = $line -split '\|', 5
    $folders["$u|$f"] = $true
    if ($id) { $msgs.Add([pscustomobject]@{ User = $u; Uid = [int]$id; Folder = $f; Subject = $s; Deleted = ($d -ceq 'D') }) }
}
function Save-State { Set-Content -LiteralPath (Join-Path $Dir 'state.txt') -Encoding UTF8 -Value @($msgs | ForEach-Object { "$($_.User)|$($_.Uid)|$($_.Folder)|$($_.Subject)|$($_.Deleted)" }) }
Save-State
$l = New-Object Net.Sockets.TcpListener([Net.IPAddress]::Loopback, $Port)
$l.Start()
Set-Content -LiteralPath (Join-Path $Dir 'ready') -Value 'x'
function Read-Line($s) {
    $b = New-Object Collections.Generic.List[byte]
    while ($true) { $x = $s.ReadByte(); if ($x -lt 0) { return $null }; if ($x -eq 10) { break }; $b.Add([byte]$x) }
    return ([Text.Encoding]::UTF8.GetString($b.ToArray())).TrimEnd("`r")
}
function Send($s, [string] $t) { $by = [Text.Encoding]::UTF8.GetBytes($t); $s.Write($by, 0, $by.Length); $s.Flush() }
function Find-Folder([string] $User, [string] $Name) {
    if ($Name -ieq 'INBOX') { $Name = 'INBOX' }
    if ($folders.ContainsKey("$User|$Name")) { return $Name }
    return $null
}
while ($true) {
    $c = $l.AcceptTcpClient()
    $user = $null; $sel = $null
    try {
        $s = New-Object Net.Security.SslStream($c.GetStream(), $false)
        $s.AuthenticateAsServer($cert, $false, [Security.Authentication.SslProtocols]::Tls12, $false)
        Send $s "* OK fake dev-mail`r`n"
        while ($true) {
            $line = Read-Line $s
            if ($null -eq $line) { break }
            $tag, $cmd, $rest = $line -split ' ', 3
            $cmd = $cmd.ToUpperInvariant()
            if ($user) { Add-Content -LiteralPath (Join-Path $Dir 'sent.txt') -Value ($line -replace '^\S+ ', '') -Encoding UTF8 }
            if ($cmd -eq 'LOGIN') {
                $tok = @($rest -split ' ')
                if ($tok.Count -eq 2 -and $tok[0] -cmatch '^test2?@example\.org$' -and $tok[1] -ceq 'password') { $user = $tok[0]; Send $s "$tag OK LOGIN completed`r`n" }
                else { Send $s "$tag NO authentication failed`r`n" }
            }
            elseif ($cmd -eq 'CAPABILITY') { Send $s "* CAPABILITY IMAP4rev1$(if (-not $env:FAKE_NOUIDPLUS) { ' UIDPLUS' })`r`n$tag OK CAPABILITY completed`r`n" }
            elseif ($cmd -eq 'SELECT') {
                $q = [regex]::Match([string]$rest, '^"(.*)"$')
                $f = if ($q.Success) { Find-Folder $user $q.Groups[1].Value } else { $null }
                if (-not $q.Success) { Send $s "$tag BAD the name must be one quoted string`r`n" }
                elseif (-not $f) { Send $s "$tag NO [NONEXISTENT] no such folder`r`n" }
                else { $sel = $f; Send $s "* FLAGS (\Deleted \Seen)`r`n$tag OK [READ-WRITE] SELECT completed`r`n" }
            }
            elseif ($cmd -eq 'UID') {
                $sub, $args2 = $rest -split ' ', 2
                $sub = $sub.ToUpperInvariant()
                $m = [regex]::Match([string]$args2, '^(?<set>[0-9,]+) (?<rest>.*)$')
                $set = if ($m.Success) { @($m.Groups['set'].Value -split ',' | ForEach-Object { [int]$_ }) } else { @() }
                $inSet = @($msgs | Where-Object { $_.User -ceq $user -and $_.Folder -ceq $sel -and $set -contains $_.Uid })
                if (-not $sel) { Send $s "$tag BAD no folder selected`r`n" }
                elseif ($sub -eq 'SEARCH') {
                    $q = [regex]::Match([string]$args2, '^HEADER Subject "(.*?)"( UNDELETED)?$')
                    $inFolder = @($msgs | Where-Object { $_.User -ceq $user -and $_.Folder -ceq $sel })
                    if ($env:FAKE_NOSEARCH) { Send $s "$tag NO [CANNOT] not today`r`n" }
                    else {
                        $hit = @($inFolder | ForEach-Object { $_.Uid })
                        if ($q.Success) { $hit = @($inFolder | Where-Object { -not ($q.Groups[2].Success -and $_.Deleted) -and $_.Subject.IndexOf($q.Groups[1].Value, [StringComparison]::OrdinalIgnoreCase) -ge 0 } | ForEach-Object { $_.Uid }) }
                        Send $s "* SEARCH$(($hit | ForEach-Object { " $_" }) -join '')`r`n$tag OK SEARCH completed`r`n"
                    }
                }
                elseif ($sub -eq 'MOVE' -and $env:FAKE_NOMOVE) { Send $s "$tag BAD unknown command`r`n" }
                elseif ($sub -eq 'MOVE' -or $sub -eq 'COPY') {
                    $q = [regex]::Match($m.Groups['rest'].Value, '^"(.*)"$')
                    $f = if ($q.Success) { Find-Folder $user $q.Groups[1].Value } else { $null }
                    if (-not $m.Success -or -not $q.Success) { Send $s "$tag BAD bad arguments`r`n" }
                    elseif (-not $f) { Send $s "$tag NO [TRYCREATE] no such folder`r`n" }
                    else {
                        foreach ($x in $inSet) {
                            if ($sub -eq 'MOVE') { $x.Folder = $f }
                            else { $msgs.Add([pscustomobject]@{ User = $user; Uid = 1000 + $msgs.Count; Folder = $f; Subject = $x.Subject; Deleted = $false }) }
                        }
                        Save-State; Send $s "$tag OK $sub completed`r`n"
                    }
                }
                elseif ($sub -eq 'STORE' -and $m.Groups['rest'].Value -ceq '+FLAGS.SILENT (\Deleted)') { foreach ($x in $inSet) { $x.Deleted = $true }; Save-State; Send $s "$tag OK STORE completed`r`n" }
                elseif ($sub -eq 'STORE' -and $m.Groups['rest'].Value -ceq '-FLAGS.SILENT (\Deleted)') { foreach ($x in $inSet) { $x.Deleted = $false }; Save-State; Send $s "$tag OK STORE completed`r`n" }
                elseif ($sub -eq 'EXPUNGE' -and $env:FAKE_NOEXPUNGE) { Send $s "$tag NO [CANNOT] not today`r`n" }
                elseif ($sub -eq 'EXPUNGE' -and $args2 -match '^[0-9,]+$') {
                    $set = @($args2 -split ',' | ForEach-Object { [int]$_ })
                    foreach ($x in @($msgs | Where-Object { $_.User -ceq $user -and $_.Folder -ceq $sel -and $_.Deleted -and $set -contains $_.Uid })) { $null = $msgs.Remove($x) }
                    Save-State; Send $s "$tag OK EXPUNGE completed`r`n"
                }
                else { Send $s "$tag BAD unsupported`r`n" }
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

# The mailbox every server starts from: three messages in INBOX (two about the report), a fourth about lunch flagged
# \Deleted and not expunged, which no run may move or unflag (#3106 review), one in Archive, and a spaces-only folder;
# test2 has its own INBOX with one report.
$seed = @(
    'test@example.org|1|INBOX|Quarterly report',
    'test@example.org|2|INBOX|Lunch on Friday',
    'test@example.org|3|INBOX|Re: quarterly REPORT',
    'test@example.org|5|INBOX|Lunch plans, deleted|D',
    'test@example.org|4|Archive|Old report',
    'test@example.org||   |',
    'test2@example.org|7|INBOX|Quarterly report',
    'test2@example.org||Archive|'
)
$serverProc = $null
function Start-Server {
    if ($script:serverProc) { Stop-Process -Id $script:serverProc.Id -Force -ErrorAction SilentlyContinue; $script:serverProc.WaitForExit(5000) | Out-Null }
    Remove-Item (Join-Path $dir 'ready'), (Join-Path $dir 'sent.txt'), (Join-Path $dir 'state.txt') -ErrorAction SilentlyContinue
    Set-Content -LiteralPath (Join-Path $dir 'seed.txt') -Encoding UTF8 -Value $seed
    $script:serverProc = Start-Process powershell -PassThru -WindowStyle Hidden -ArgumentList @('-NoProfile', '-NonInteractive', '-ExecutionPolicy', 'Bypass', '-File', (Join-Path $dir 'server.ps1'), '-Port', $port, '-Dir', $dir, '-Pfx', $pfxFile)
    for ($i = 0; $i -lt 100 -and -not (Test-Path (Join-Path $dir 'ready')); $i++) { Start-Sleep -Milliseconds 100 }
}
# The commands the server got after LOGIN, as sent (tag dropped); cleared before each run.
function Get-Sent {
    $f = Join-Path $dir 'sent.txt'
    if (-not (Test-Path $f)) { return @() }
    return @(Get-Content -LiteralPath $f -Encoding UTF8)
}
# The mailbox as the server holds it: "user|uid|folder|subject|deleted" lines.
function Get-State { return @(Get-Content -LiteralPath (Join-Path $dir 'state.txt') -Encoding UTF8) }
function Get-Folder([string] $Subject, [string] $User = 'test@example.org') {
    # The folders holding it, joined with commas: one folder when it is in one place.
    return (@(Get-State | ForEach-Object { $p = $_ -split '\|'; if ($p[0] -ceq $User -and $p[3] -ceq $Subject) { $p[2] } }) -join ',')
}

$env:QA_EMU = Join-Path $dir 'emu.ps1'
$env:QA_DEVMAIL_PORT = "$port"
$env:QA_DEVMAIL_CA = $caFile
function Invoke-Move([string[]] $Args2) {
    Remove-Item (Join-Path $dir 'sent.txt') -ErrorAction SilentlyContinue
    $out = & powershell -NoProfile -NonInteractive -ExecutionPolicy Bypass -File $script @Args2 2>&1 | Out-String
    return [pscustomobject]@{ Code = $LASTEXITCODE; Out = $out }
}
function Test-Sent([string[]] $Want) {
    $got = @(Get-Sent | Where-Object { $_ -cne 'LOGOUT' })
    return ($got.Count -eq $Want.Count) -and (@(for ($i = 0; $i -lt $Want.Count; $i++) { $got[$i] -ceq $Want[$i] }) -notcontains $false)
}

try {
    Start-Server
    # ---- refusals: exit 2, the reason named, and nothing sent
    $ok = @('-Subject', 'report', '-From', 'INBOX', '-To', 'Archive')
    $cases = @(
        @{ n = 'no arguments'; a = @(); m = 'Subject is required' },
        @{ n = 'no -From'; a = @('-Subject', 'x', '-To', 'Archive'); m = 'From is required' },
        @{ n = 'no -To'; a = @('-Subject', 'x', '-From', 'INBOX'); m = 'To is required' },
        @{ n = 'a -Subject of only spaces'; a = @('-Subject', '   ', '-From', 'INBOX', '-To', 'Archive'); m = 'something other than spaces' },
        @{ n = 'an empty -Subject'; a = @('-Subject', '""', '-From', 'INBOX', '-To', 'Archive'); m = 'Subject must not be empty' },
        @{ n = 'an empty -From'; a = @('-Subject', 'x', '-From', '""', '-To', 'Archive'); m = 'From must not be empty' },
        @{ n = 'an empty -To'; a = @('-Subject', 'x', '-From', 'INBOX', '-To', '""'); m = 'To must not be empty' },
        @{ n = '-From the same as -To'; a = @('-Subject', 'x', '-From', 'Archive', '-To', 'Archive'); m = 'must be different folders' },
        @{ n = '-From INBOX and -To inbox'; a = @('-Subject', 'x', '-From', 'INBOX', '-To', 'inbox'); m = 'must be different folders' },
        @{ n = 'a subject with a quote'; a = @('-Subject', 'a\"b', '-From', 'INBOX', '-To', 'Archive'); m = 'quote or a backslash' },
        @{ n = 'a subject with a backslash'; a = @('-Subject', 'a\b', '-From', 'INBOX', '-To', 'Archive'); m = 'quote or a backslash' },
        @{ n = 'a subject with a line break'; a = @('-Subject', "a`r`nb", '-From', 'INBOX', '-To', 'Archive'); m = 'printable ASCII' },
        @{ n = 'a non-ASCII subject'; a = @('-Subject', "caf$([char]0xE9)", '-From', 'INBOX', '-To', 'Archive'); m = 'printable ASCII' },
        @{ n = 'a 201-character subject'; a = @('-Subject', ('a' * 201), '-From', 'INBOX', '-To', 'Archive'); m = 'at most 200' },
        @{ n = 'a -To with a quote'; a = @('-Subject', 'x', '-From', 'INBOX', '-To', 'p\"q'); m = 'quote or a backslash' },
        @{ n = 'a -From with a tab'; a = @('-Subject', 'x', '-From', "a`tb", '-To', 'Archive'); m = 'printable ASCII' },
        @{ n = 'a 201-character -To'; a = @('-Subject', 'x', '-From', 'INBOX', '-To', ('a' * 201)); m = 'at most 200' },
        @{ n = 'a bare & in -To'; a = @('-Subject', 'x', '-From', 'INBOX', '-To', 'R&D'); m = 'opens no modified UTF-7 section' },
        @{ n = 'a host that is not 127.0.0.1'; a = $ok + @('-MailHost', 'mail.example.com'); m = 'must be 127.0.0.1' },
        @{ n = 'localhost'; a = $ok + @('-MailHost', 'localhost'); m = 'must be 127.0.0.1' },
        @{ n = 'an account that is not a dev account'; a = $ok + @('-Account', 'bob@example.com'); m = 'Account must be' }
    )
    foreach ($c in $cases) {
        $r = Invoke-Move $c.a
        CheckRun $r ($r.Code -eq 2 -and $r.Out -match 'qa/dev-mail-move: refused' -and $r.Out -match [regex]::Escape($c.m)) "refused: $($c.n) (exit 2, says why)"
    }
    $r = Invoke-Move @('-Subject', 'R&D', '-From', 'INBOX', '-To', 'Archive')
    CheckRun $r ($r.Code -eq 1 -and $r.Out -match 'nothing moved') 'an & in the subject is text, not a folder name: it is searched'
    $env:FAKE_EMU_DOWN = '1'
    $r = Invoke-Move $ok
    CheckRun $r ($r.Code -eq 2 -and $r.Out -match "dev-mail isn't running") 'refused: dev-mail is not running (exit 2, says why)'
    Remove-Item Env:\FAKE_EMU_DOWN
    Check (@(Get-Sent).Count -eq 0 -and (Get-Folder 'Quarterly report') -ceq 'INBOX') 'refused runs sent nothing and moved nothing'

    # ---- the certificate is checked; each test hook needs the other
    $env:QA_DEVMAIL_CA = $otherCaFile
    $r = Invoke-Move $ok
    CheckRun $r ($r.Code -eq 1 -and @(Get-Sent).Count -eq 0 -and $r.Out -notmatch 'moved \d') 'a server certificate not signed by the pinned CA: exit 1, nothing sent'
    $env:QA_DEVMAIL_CA = $caFile
    Remove-Item Env:\QA_DEVMAIL_CA
    $r = Invoke-Move $ok
    CheckRun $r ($r.Code -eq 2 -and $r.Out -match 'needs QA_DEVMAIL_CA') 'QA_DEVMAIL_PORT without QA_DEVMAIL_CA is refused (exit 2)'
    $env:QA_DEVMAIL_CA = $caFile
    Remove-Item Env:\QA_DEVMAIL_PORT
    $r = Invoke-Move $ok
    CheckRun $r ($r.Code -eq 2 -and $r.Out -match 'needs QA_DEVMAIL_PORT') 'QA_DEVMAIL_CA without QA_DEVMAIL_PORT is refused (exit 2): the real port keeps the real CA'
    $env:QA_DEVMAIL_PORT = "$port"

    # ---- no match: no MOVE sent
    $r = Invoke-Move @('-Subject', 'nothing like it', '-From', 'INBOX', '-To', 'Archive')
    CheckRun $r ($r.Code -eq 1 -and $r.Out -match 'nothing moved' -and (Test-Sent @('SELECT "INBOX"', 'UID SEARCH HEADER Subject "nothing like it" UNDELETED'))) 'no match: exit 1, SELECT and SEARCH only, no MOVE'
    # ---- a deleted message matching is left alone
    $r = Invoke-Move @('-Subject', 'lunch', '-From', 'INBOX', '-To', 'Archive')
    CheckRun $r ($r.Code -eq 0 -and $r.Out -match 'moved 1 message' -and (Test-Sent @('SELECT "INBOX"', 'UID SEARCH HEADER Subject "lunch" UNDELETED', 'UID MOVE 2 "Archive"')) -and (Get-Folder 'Lunch plans, deleted') -ceq 'INBOX') 'a match flagged \Deleted is not moved: UNDELETED in the search (#3106 review)'
    $r = Invoke-Move @('-Subject', 'lunch', '-From', 'Archive', '-To', 'INBOX')
    CheckRun $r ($r.Code -eq 0 -and (Get-Folder 'Lunch on Friday') -ceq 'INBOX') 'moved back for the cases below'

    # ---- several matches go in one MOVE
    $r = Invoke-Move @('-Subject', 'quarterly', '-From', 'INBOX', '-To', 'Archive')
    CheckRun $r ($r.Code -eq 0 -and $r.Out -match "qa/dev-mail-move: moved 2 message\(s\) from 'INBOX' to 'Archive' for test@example.org" -and (Test-Sent @('SELECT "INBOX"', 'UID SEARCH HEADER Subject "quarterly" UNDELETED', 'UID MOVE 1,3 "Archive"'))) 'two matches: one UID MOVE 1,3, exit 0, one line with the count and both folders'
    Check ((Get-Folder 'Quarterly report') -ceq 'Archive' -and (Get-Folder 'Re: quarterly REPORT') -ceq 'Archive' -and (Get-Folder 'Lunch on Friday') -ceq 'INBOX') 'the two moved, the other stayed'
    Check ((Get-Folder 'Quarterly report' 'test2@example.org') -ceq 'INBOX') 'the other account was not touched'
    $r = Invoke-Move @('-Subject', 'quarterly', '-From', 'INBOX', '-To', 'Archive')
    CheckRun $r ($r.Code -eq 1 -and $r.Out -match 'nothing moved' -and @(Get-Sent | Where-Object { $_ -match 'MOVE' }).Count -eq 0) 'a replay finds nothing: exit 1, no MOVE'

    # ---- a spaces-only folder, quoted; -From INBOX in another case, sent as given
    $r = Invoke-Move @('-Subject', 'Lunch', '-From', 'inbox', '-To', '   ')
    CheckRun $r ($r.Code -eq 0 -and (Test-Sent @('SELECT "inbox"', 'UID SEARCH HEADER Subject "Lunch" UNDELETED', 'UID MOVE 2 "   "')) -and (Get-Folder 'Lunch on Friday') -ceq '   ') '-From inbox (another case) and a spaces-only -To: sent quoted, as given, exit 0'
    $r = Invoke-Move @('-Subject', 'Lunch', '-From', '   ', '-To', 'INBOX')
    CheckRun $r ($r.Code -eq 0 -and (Test-Sent @('SELECT "   "', 'UID SEARCH HEADER Subject "Lunch" UNDELETED', 'UID MOVE 2 "INBOX"'))) 'a spaces-only -From: SELECT "   ", moved back'

    # ---- a -To that does not exist: NO, exit 1, nothing moved
    $r = Invoke-Move @('-Subject', 'Lunch', '-From', 'INBOX', '-To', 'Nowhere')
    CheckRun $r ($r.Code -eq 1 -and $r.Out -match "refused the move to 'Nowhere'" -and $r.Out -match 'TRYCREATE' -and (Get-Folder 'Lunch on Friday') -ceq 'INBOX') 'a -To that does not exist: the server says NO, exit 1, its reason shown'
    # ---- a -From that does not exist: NO on SELECT, exit 1, no search
    $r = Invoke-Move @('-Subject', 'Lunch', '-From', 'Gone', '-To', 'Archive')
    CheckRun $r ($r.Code -eq 1 -and $r.Out -match "refused SELECT of 'Gone'" -and (Test-Sent @('SELECT "Gone"'))) 'a -From that does not exist: exit 1 after SELECT, nothing else sent'
    # ---- -Account picks the account
    $r = Invoke-Move @('-Subject', 'report', '-From', 'INBOX', '-To', 'Archive', '-Account', 'test2@example.org')
    CheckRun $r ($r.Code -eq 0 -and $r.Out -match 'moved 1 message' -and $r.Out -match 'test2@example.org' -and (Get-Folder 'Quarterly report' 'test2@example.org') -ceq 'Archive') '-Account test2: its own message moved'

    # ---- MOVE answered BAD: COPY, STORE, EXPUNGE, in that order
    $env:FAKE_NOMOVE = '1'
    Start-Server
    $r = Invoke-Move @('-Subject', 'REPORT', '-From', 'INBOX', '-To', '   ')
    $want = @('SELECT "INBOX"', 'UID SEARCH HEADER Subject "REPORT" UNDELETED', 'UID MOVE 1,3 "   "', 'CAPABILITY', 'UID COPY 1,3 "   "', 'UID STORE 1,3 +FLAGS.SILENT (\Deleted)', 'UID EXPUNGE 1,3')
    CheckRun $r ($r.Code -eq 0 -and $r.Out -match "moved 2 message\(s\) from 'INBOX' to '   '" -and (Test-Sent $want)) 'MOVE gets BAD: UID COPY, UID STORE +FLAGS.SILENT (\Deleted), UID EXPUNGE, in that order'
    Check ((Get-Folder 'Quarterly report') -ceq '   ' -and (Get-Folder 'Re: quarterly REPORT') -ceq '   ' -and (Get-Folder 'Lunch on Friday') -ceq 'INBOX') 'after the fallback the two are in the new folder only, the other stayed'
    $r = Invoke-Move @('-Subject', 'Lunch', '-From', 'INBOX', '-To', 'Nowhere')
    CheckRun $r ($r.Code -eq 1 -and $r.Out -match "refused the copy to 'Nowhere'" -and @(Get-Sent | Where-Object { $_ -match 'STORE|EXPUNGE' }).Count -eq 0 -and (Get-Folder 'Lunch on Friday') -ceq 'INBOX') 'fallback COPY gets NO: exit 1, no STORE or EXPUNGE, nothing lost'
    # ---- the expunge fails: the flag comes off again, the originals stay
    $env:FAKE_NOEXPUNGE = '1'
    Start-Server
    $r = Invoke-Move @('-Subject', 'Lunch', '-From', 'INBOX', '-To', 'Archive')
    $want = @('SELECT "INBOX"', 'UID SEARCH HEADER Subject "Lunch" UNDELETED', 'UID MOVE 2 "Archive"', 'CAPABILITY', 'UID COPY 2 "Archive"', 'UID STORE 2 +FLAGS.SILENT (\Deleted)', 'UID EXPUNGE 2', 'UID STORE 2 -FLAGS.SILENT (\Deleted)')
    $orig = @(Get-State | Where-Object { $_ -ceq 'test@example.org|2|INBOX|Lunch on Friday|False' })
    CheckRun $r ($r.Code -eq 1 -and $r.Out -match 'refused to expunge' -and $r.Out -match 'unflagged' -and $r.Out -match 'by hand' -and (Test-Sent $want) -and $orig.Count -eq 1) 'the expunge gets NO: exit 1, the \Deleted flag taken back off, the copies named'
    $kept = @(Get-State | Where-Object { $_ -ceq 'test@example.org|5|INBOX|Lunch plans, deleted|True' })
    Check ($kept.Count -eq 1) 'a message the user had flagged \Deleted is not copied, and the undo leaves its flag on (#3106 review)'
    Remove-Item Env:\FAKE_NOEXPUNGE
    # ---- no MOVE and no UIDPLUS: nothing copied
    $env:FAKE_NOUIDPLUS = '1'
    Start-Server
    $r = Invoke-Move @('-Subject', 'Lunch', '-From', 'INBOX', '-To', 'Archive')
    CheckRun $r ($r.Code -eq 1 -and $r.Out -match 'neither MOVE nor UIDPLUS' -and (Test-Sent @('SELECT "INBOX"', 'UID SEARCH HEADER Subject "Lunch" UNDELETED', 'UID MOVE 2 "Archive"', 'CAPABILITY')) -and (Get-Folder 'Lunch on Friday') -ceq 'INBOX') 'no MOVE and no UIDPLUS: exit 1, no COPY, nothing changed'
    Remove-Item Env:\FAKE_NOMOVE, Env:\FAKE_NOUIDPLUS

    # ---- the server says NO to the search; an account it does not know
    $env:FAKE_NOSEARCH = '1'
    Start-Server
    $r = Invoke-Move $ok
    CheckRun $r ($r.Code -eq 1 -and $r.Out -match 'refused the search' -and $r.Out -match 'not today' -and @(Get-Sent | Where-Object { $_ -match 'MOVE' }).Count -eq 0) 'the server answers NO to the search: exit 1, its reason shown, no MOVE'
    Remove-Item Env:\FAKE_NOSEARCH
    Start-Server
    $r = Invoke-Move ($ok + @('-Account', 'nobody@example.org'))
    CheckRun $r ($r.Code -eq 1 -and $r.Out -match 'could not log in' -and @(Get-Sent).Count -eq 0) 'an account the server does not know: exit 1, could not log in, nothing sent'
}
finally {
    if ($serverProc) { Stop-Process -Id $serverProc.Id -Force -ErrorAction SilentlyContinue }
    Remove-Item Env:\QA_EMU, Env:\QA_DEVMAIL_PORT, Env:\QA_DEVMAIL_CA, Env:\FAKE_EMU_DOWN, Env:\FAKE_NOMOVE, Env:\FAKE_NOSEARCH, Env:\FAKE_NOUIDPLUS, Env:\FAKE_NOEXPUNGE -ErrorAction SilentlyContinue
    Start-Sleep -Milliseconds 200
    Remove-Item -Recurse -Force $dir -ErrorAction SilentlyContinue
}
if ($failed -gt 0) { Write-Output "$failed check(s) failed."; exit 1 }
Write-Output 'qa-dev-mail-move: ok'
exit 0
