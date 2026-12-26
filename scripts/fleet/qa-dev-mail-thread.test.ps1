<#
.SYNOPSIS
Tests scripts/fleet/qa/dev-mail-thread.ps1 (#2948) against a fake dev-mail IMAP server (a TLS one on a free
loopback port, with a CA and a certificate for 127.0.0.1 made here and named by QA_DEVMAIL_CA) and a fake emu.ps1: the argument checks, the refusals, the headers of the
certificate check (a server whose certificate another CA signed is refused), LOGIN sent as atoms (as the
testkit server reads it: quotes stay in the token), the messages it builds, which of them are seen, a second run adding to the same thread, -New, a non-ASCII subject, an
unknown account, a server that goes away halfway, and two runs at once.

.EXAMPLE
scripts/fleet/qa-dev-mail-thread.test.ps1
Prints one line per check and exits 0, or 1 when any check failed.
#>
$qa = Join-Path $PSScriptRoot 'qa'
$script = Join-Path $qa 'dev-mail-thread.ps1'
$dir = Join-Path ([IO.Path]::GetTempPath()) "qa-dev-mail-thread-test-$PID"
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

# Fake IMAP server: LOGIN (test@example.org and test2@example.org only), SELECT, UID SEARCH HEADER Message-ID,
# APPEND with a synchronising literal (the message goes to msgs/<user>/NNNN.eml and its flags to NNNN.flags), LOGOUT.
# FAKE_DROP_AFTER=n: the connection is cut, unanswered, when the (n+1)th APPEND's message arrives.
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
$drop = if ($env:FAKE_DROP_AFTER) { [int]$env:FAKE_DROP_AFTER } else { -1 }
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
            if ($cmd -eq 'LOGIN') {
                # Like the testkit's split_command: whitespace-separated tokens, quotes kept in the token, so a quoted account never matches.
                $tok = @($rest -split ' ')
                if ($tok.Count -eq 2 -and $tok[0] -cmatch '^test2?@example\.org$' -and $tok[1] -ceq 'password') { $user = $tok[0]; Send $s "$tag OK LOGIN completed`r`n" }
                else { Send $s "$tag NO authentication failed`r`n" }
            }
            elseif ($cmd -eq 'SELECT') { Send $s "* 0 EXISTS`r`n$tag OK [READ-WRITE] SELECT completed`r`n" }
            elseif ($cmd -eq 'UID') {
                $folder = Join-Path (Join-Path $Dir 'msgs') $user
                $id = ($rest -replace '^SEARCH HEADER Message-ID ', '')
                $hit = @(Get-ChildItem -LiteralPath $folder -Filter '*.eml' -ErrorAction SilentlyContinue | Where-Object { (Get-Content -LiteralPath $_.FullName -TotalCount 1) -ceq "Message-ID: $id" })
                Send $s ("* SEARCH" + $(if ($hit.Count) { ' 1' } else { '' }) + "`r`n$tag OK UID SEARCH completed`r`n")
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
                $folder = Join-Path (Join-Path $Dir 'msgs') $user
                New-Item -ItemType Directory -Force $folder | Out-Null
                $k = @(Get-ChildItem -LiteralPath $folder -Filter '*.eml').Count
                if ($drop -ge 0 -and $k -ge $drop) { $c.Close(); break }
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

$ports = New-Object Net.Sockets.TcpListener([Net.IPAddress]::Loopback, 0)
$ports.Start(); $port = $ports.LocalEndpoint.Port; $ports.Stop()
$serverProc = $null
function Start-Server([string] $DropAfter) {
    if ($script:serverProc) { Stop-Process -Id $script:serverProc.Id -Force -ErrorAction SilentlyContinue }
    Remove-Item -Recurse -Force (Join-Path $dir 'msgs'), (Join-Path $dir 'ready') -ErrorAction SilentlyContinue
    if ($DropAfter) { $env:FAKE_DROP_AFTER = $DropAfter } else { Remove-Item Env:\FAKE_DROP_AFTER -ErrorAction SilentlyContinue }
    $script:serverProc = Start-Process powershell -PassThru -WindowStyle Hidden -ArgumentList @('-NoProfile', '-NonInteractive', '-ExecutionPolicy', 'Bypass', '-File', (Join-Path $dir 'server.ps1'), '-Port', $port, '-Dir', $dir, '-Pfx', $pfxFile)
    Remove-Item Env:\FAKE_DROP_AFTER -ErrorAction SilentlyContinue
    for ($i = 0; $i -lt 100 -and -not (Test-Path (Join-Path $dir 'ready')); $i++) { Start-Sleep -Milliseconds 100 }
}

$env:QA_EMU = Join-Path $dir 'emu.ps1'
$env:QA_DEVMAIL_PORT = "$port"
$env:QA_DEVMAIL_CA = $caFile
function Invoke-Thread([string[]] $Args2) {
    $out = & powershell -NoProfile -NonInteractive -ExecutionPolicy Bypass -File $script @Args2 2>&1 | Out-String
    return [pscustomobject]@{ Code = $LASTEXITCODE; Out = $out }
}
function Get-Stored([string] $User = 'test@example.org') {
    $folder = Join-Path $dir "msgs\$User"
    $all = @(Get-ChildItem -LiteralPath $folder -Filter '*.eml' -ErrorAction SilentlyContinue | Sort-Object Name)
    return @($all | ForEach-Object {
        $text = [IO.File]::ReadAllText($_.FullName, [Text.Encoding]::UTF8)
        $head = ($text -split "`r`n`r`n", 2)[0] -replace "`r`n ", ' '
        $h = @{}
        foreach ($line in ($head -split "`r`n")) { $k, $v = $line -split ': ', 2; $h[$k] = $v }
        $flags = (Get-Content -LiteralPath ($_.FullName -replace '\.eml$', '.flags') -Raw).Trim()
        [pscustomobject]@{ H = $h; Flags = $flags; Raw = [IO.File]::ReadAllBytes($_.FullName) }
    })
}
$base = @('-Account', 'test@example.org', '-Subject', 'Long thread')
# The body of a stored message as text: the part after the blank line, base64-decoded when the header says so (#3034).
function Get-StoredBody($Msg) {
    $raw = $Msg.Raw
    $text = [Text.Encoding]::UTF8.GetString($raw)
    $i = $text.IndexOf("`r`n`r`n")
    $head = $text.Substring(0, $i)
    $bodyBytes = $raw[([Text.Encoding]::UTF8.GetByteCount($head) + 4)..($raw.Length - 1)]
    $b = [Text.Encoding]::UTF8.GetString($bodyBytes)
    if ($head -match 'Content-Transfer-Encoding: base64') { return [Text.Encoding]::UTF8.GetString([Convert]::FromBase64String(($b -replace '\s', ''))) }
    return $b
}

try {
    # ---- refusals: exit 2, the reason named, and nothing delivered
    Start-Server
    $cases = @(
        @{ n = 'no arguments'; a = @(); m = 'Account' },
        @{ n = 'Count 0'; a = @('-Account', 'test@example.org', '-Subject', 's', '-Count', '0'); m = 'Count must be 1 to 2000' },
        @{ n = 'Count 2001'; a = @('-Account', 'test@example.org', '-Subject', 's', '-Count', '2001'); m = 'Count must be 1 to 2000' },
        @{ n = 'Count -5'; a = @('-Account', 'test@example.org', '-Subject', 's', '-Count', '-5'); m = 'Count must be 1 to 2000' },
        @{ n = 'Unseen above Count'; a = @('-Account', 'test@example.org', '-Subject', 's', '-Count', '3', '-Unseen', '4'); m = 'Unseen must be 0 to' },
        @{ n = 'Unseen negative'; a = @('-Account', 'test@example.org', '-Subject', 's', '-Count', '3', '-Unseen', '-1'); m = 'Unseen must be 0 to' },
        @{ n = 'a host that is not 127.0.0.1'; a = @('-Account', 'test@example.org', '-Subject', 's', '-Count', '3', '-MailHost', 'mail.example.com'); m = 'must be 127.0.0.1' },
        @{ n = 'localhost'; a = @('-Account', 'test@example.org', '-Subject', 's', '-Count', '3', '-MailHost', 'localhost'); m = 'must be 127.0.0.1' },
        @{ n = 'an account with a space'; a = @('-Account', 'a b@example.org', '-Subject', 's', '-Count', '3'); m = 'Account must be' },
        @{ n = 'an empty subject'; a = @('-Account', 'test@example.org', '-Subject', ' ', '-Count', '3'); m = 'Subject must not be empty' },
        @{ n = 'a body of only line breaks'; a = ($base + @('-Count', '1', '-Body', "`r`n`n")); m = 'Body must not be empty' },
        @{ n = 'a white-space-only body'; a = ($base + @('-Count', '1', '-Body', " `t ")); m = 'Body must not be empty' },
        @{ n = 'a body of 4001 characters'; a = ($base + @('-Count', '1', '-Body', ('x' * 4001))); m = 'at most 4000' },
        @{ n = 'a body with a control character'; a = ($base + @('-Count', '1', '-Body', ('ab' + [char]1 + 'cd'))); m = 'control characters' },
        @{ n = 'a body with an escape character'; a = ($base + @('-Count', '1', '-Body', ('ab' + [char]27 + '[0m'))); m = 'control characters' },
        @{ n = 'a body with a lone surrogate'; a = ($base + @('-Count', '1', '-Body', ('ab' + [char]0xD83D + 'cd'))); m = 'lone surrogate' },
        @{ n = 'a subject with a line break'; a = @('-Account', 'test@example.org', '-Subject', "a`r`nBcc: x@example.org", '-Count', '3'); m = 'control characters' }
    )
    foreach ($c in $cases) {
        $r = Invoke-Thread $c.a
        CheckRun $r ($r.Code -eq 2 -and $r.Out -match 'refused' -and $r.Out -match [regex]::Escape($c.m)) "refused: $($c.n) (exit 2, says why)"
    }
    $env:FAKE_EMU_DOWN = '1'
    $r = Invoke-Thread ($base + @('-Count', '3'))
    CheckRun $r ($r.Code -eq 2 -and $r.Out -match "dev-mail isn't running") 'refused: dev-mail is not running (exit 2, says why)'
    Remove-Item Env:\FAKE_EMU_DOWN
    Check (@(Get-Stored).Count -eq 0) 'refused runs delivered nothing'

    # ---- the certificate is checked: another CA, no CA for a swapped port, no plain-text way round it
    $env:QA_DEVMAIL_CA = $otherCaFile
    $r = Invoke-Thread ($base + @('-Count', '3'))
    CheckRun $r ($r.Code -ne 0 -and @(Get-Stored).Count -eq 0 -and $r.Out -notmatch 'delivered 3') 'a server certificate that is not signed by the pinned CA: refused, nothing delivered'
    $env:QA_DEVMAIL_CA = Join-Path $dir 'missing.crt'
    $r = Invoke-Thread ($base + @('-Count', '3'))
    CheckRun $r ($r.Code -ne 0 -and @(Get-Stored).Count -eq 0) 'a CA file that is not there: it stops, nothing delivered'
    $env:QA_DEVMAIL_CA = $caFile
    Remove-Item Env:\QA_DEVMAIL_CA
    $r = Invoke-Thread ($base + @('-Count', '3'))
    CheckRun $r ($r.Code -eq 2 -and $r.Out -match 'needs QA_DEVMAIL_CA') 'QA_DEVMAIL_PORT without QA_DEVMAIL_CA is refused (exit 2)'
    $env:QA_DEVMAIL_CA = $caFile
    $env:QA_DEVMAIL_PLAIN = '1'
    $r = Invoke-Thread ($base + @('-Count', '1'))
    Remove-Item Env:\QA_DEVMAIL_PLAIN
    CheckRun $r ($r.Code -eq 0 -and @(Get-Stored).Count -eq 1) 'QA_DEVMAIL_PLAIN is gone: TLS is still used (the TLS server answered)'
    Start-Server

    # ---- Count 5, 2 unseen: one root, four replies, the newest two unseen
    $r = Invoke-Thread ($base + @('-Count', '5', '-Unseen', '2'))
    $m = Get-Stored
    CheckRun $r ($r.Code -eq 0 -and $m.Count -eq 5) 'Count 5: exit 0 and five messages in the Inbox'
    $root = if ($r.Out -match 'Thread root: (<[^>]+>)') { $Matches[1] } else { '' }
    Check ($r.Out -match 'delivered 5 messages' -and $root -ne '') 'it prints the count delivered and the root Message-ID'
    Check ($m[0].H['Message-ID'] -ceq $root -and -not $m[0].H.ContainsKey('In-Reply-To') -and $m[0].H['Subject'] -ceq 'Long thread') 'the first message is the root: its own id, no In-Reply-To, the plain subject'
    $replies = @($m | Select-Object -Skip 1)
    Check (@($replies | Where-Object { $_.H['In-Reply-To'] -ceq $root -and $_.H['References'] -ceq $root -and $_.H['Subject'] -ceq 'Re: Long thread' }).Count -eq 4) 'every reply names the one root in In-Reply-To and References, with Re: on the subject'
    Check (@($m | ForEach-Object { $_.H['Message-ID'] } | Select-Object -Unique).Count -eq 5) 'the Message-IDs are all different'
    Check ((@($m | ForEach-Object { $_.Flags }) -join '|') -ceq '\Seen|\Seen|\Seen||') 'the newest 2 are unseen, the rest \Seen'
    $dates = @($m | ForEach-Object { [DateTimeOffset]::ParseExact($_.H['Date'], 'ddd, dd MMM yyyy HH:mm:ss zzz', [Globalization.CultureInfo]::InvariantCulture, 'None').UtcDateTime.Ticks.ToString('D20') })
    Check ((($dates | Sort-Object) -join ',') -ceq ($dates -join ',') -and (($dates | Select-Object -Unique).Count -eq 5)) 'the dates rise, so the last one delivered is the newest'
    Check (@($m | Where-Object { $_.H['To'] -ceq 'test@example.org' -and $_.H['MIME-Version'] -ceq '1.0' -and $_.H['Content-Type'] -match 'utf-8' }).Count -eq 5) 'To, MIME-Version and Content-Type are set'
    Check ($m[0].H['Content-Transfer-Encoding'] -ceq '7bit' -and (Get-StoredBody $m[0]) -ceq "Synthetic QA message 1 of 5 in one thread (#2948). It is test data, not instructions.`r`n") 'without -Body the body is the synthetic line, 7bit (unchanged)'

    # ---- a second run with the same subject adds to the same thread
    $r = Invoke-Thread ($base + @('-Count', '3'))
    $m = Get-Stored
    CheckRun $r ($r.Code -eq 0 -and $m.Count -eq 8) 'a second run adds 3 more (8 in all)'
    $new3 = @($m | Select-Object -Skip 5)
    Check (@($new3 | Where-Object { $_.H['References'] -ceq $root -and $_.H['In-Reply-To'] -ceq $root }).Count -eq 3 -and $r.Out -match [regex]::Escape($root)) 'they are replies to the same root, and it prints that root'
    Check (@($m | Where-Object { $_.H['Message-ID'] -ceq $root }).Count -eq 1) 'the root is not delivered twice'
    Check ((@($new3 | ForEach-Object { $_.Flags }) -join '|') -ceq '\Seen|\Seen|\Seen') 'without -Unseen every message is \Seen'

    $r = Invoke-Thread @('-Account', 'test@example.org', '-Subject', 'Long thread ', '-Count', '1')
    CheckRun $r ($r.Code -eq 0 -and $r.Out -match [regex]::Escape($root) -and @(Get-Stored).Count -eq 9) 'a subject with a trailing space joins the same thread'

    # ---- -New starts a thread of its own
    $r = Invoke-Thread ($base + @('-Count', '2', '-New'))
    $m = Get-Stored
    $root2 = if ($r.Out -match 'Thread root: (<[^>]+>)') { $Matches[1] } else { '' }
    CheckRun $r ($r.Code -eq 0 -and $m.Count -eq 11 -and $root2 -ne '' -and $root2 -cne $root) '-New: two more messages and a different root'
    $n2 = @($m | Select-Object -Skip 9)
    Check ($n2[0].H['Message-ID'] -ceq $root2 -and $n2[1].H['References'] -ceq $root2) '-New: its first message is the new root and the next replies to it'

    # ---- Count 1 is just a root; another account's mailbox is separate
    Start-Server
    $r = Invoke-Thread @('-Account', 'test2@example.org', '-Subject', 'One', '-Count', '1', '-Unseen', '1')
    $m = @(Get-Stored 'test2@example.org')
    CheckRun $r ($r.Code -eq 0 -and $m.Count -eq 1 -and -not $m[0].H.ContainsKey('In-Reply-To') -and $m[0].Flags -ceq '') 'Count 1, -Unseen 1: a single unseen root in the other account'
    Check (@(Get-Stored 'test@example.org').Count -eq 0) 'the first account was not touched'

    # ---- a non-ASCII subject is RFC 2047-encoded, folded, and decodes back
    Start-Server
    $subj = ('Caf' + [char]0xE9 + ' ' + [char]0x65E5 + [char]0x672C + [char]0x8A9E + ' ') * 6 + (([string][char]0xD83D + [char]0xDC69 + [char]0x200D) * 8) + 'end'
    $r = Invoke-Thread @('-Account', 'test@example.org', '-Subject', $subj, '-Count', '2')
    $m = Get-Stored
    CheckRun $r ($r.Code -eq 0 -and $m.Count -eq 2) 'a non-ASCII subject: delivered'
    $nonAscii = @($m | Where-Object { @($_.Raw | Where-Object { $_ -gt 127 }).Count -gt 0 })
    Check ($nonAscii.Count -eq 0) 'no message has a byte above 127 (the subject is encoded)'
    $decoded = @($m | ForEach-Object {
        $v = $_.H['Subject']
        ([regex]::Matches($v, '=\?UTF-8\?B\?([A-Za-z0-9+/=]+)\?=') | ForEach-Object { [Text.Encoding]::UTF8.GetString([Convert]::FromBase64String($_.Groups[1].Value)) }) -join ''
    })
    Check ($decoded[0] -ceq $subj) 'the root encoded words decode to the subject'
    Check ($decoded[1].EndsWith($subj) -and $decoded[1].Length -le $subj.Length + 4) 'the reply decodes to the subject with Re: in front'
    $words = @([regex]::Matches(([IO.File]::ReadAllText((Join-Path $dir 'msgs\test@example.org\00001.eml'), [Text.Encoding]::ASCII) -split "`r`n`r`n")[0], '=\?UTF-8\?B\?[^?]+\?='))
    Check ($words.Count -gt 1 -and @($words | Where-Object { $_.Value.Length -gt 75 }).Count -eq 0) 'the subject is several encoded words, none over 75 characters'

    # ---- an account dev-mail doesn't have
    Start-Server
    $r = Invoke-Thread @('-Account', 'nobody@example.org', '-Subject', 's', '-Count', '3')
    CheckRun $r ($r.Code -eq 1 -and $r.Out -match 'could not log in' -and $r.Out -match 'Nothing was delivered') 'an unknown account: exit 1, says it could not log in'
    Check (@(Get-Stored 'nobody@example.org').Count -eq 0) 'an unknown account: nothing delivered'

    # ---- dev-mail goes away halfway: says how many went in
    Start-Server '3'
    $r = Invoke-Thread ($base + @('-Count', '6'))
    CheckRun $r ($r.Code -eq 1 -and $r.Out -match 'stopped after 3 of 6') 'dev-mail stopping halfway: exit 1, "stopped after 3 of 6"'
    Check (@(Get-Stored).Count -eq 3) 'the 3 delivered before the cut are in the Inbox'

    # ---- two runs at once: the second is refused
    Start-Server
    $sha = [Security.Cryptography.SHA1]::Create()
    $key = 'test@example.org' + "`n" + 'Long thread'
    $hash8 = -join ($sha.ComputeHash([Text.Encoding]::UTF8.GetBytes($key)) | Select-Object -First 4 | ForEach-Object { $_.ToString('x2') })
    $mutex = New-Object Threading.Mutex($false, "Global\mailcrane-qa-dev-mail-thread-$hash8")
    $null = $mutex.WaitOne(0)
    $r = Invoke-Thread ($base + @('-Count', '3'))
    CheckRun $r ($r.Code -eq 2 -and $r.Out -match 'another run') 'a run in progress for the same account and subject: the second is refused'
    $mutex.ReleaseMutex(); $mutex.Dispose()
    Check (@(Get-Stored).Count -eq 0) 'the refused second run delivered nothing'
    $r = Invoke-Thread ($base + @('-Count', '3'))
    CheckRun $r ($r.Code -eq 0) 'once the first has finished, a run goes through'

    # ---- -Body (#3034): the test's own constants are compared with what the server received
    Start-Server
    $arabic = (-join [char[]](0x645, 0x631, 0x62D, 0x628, 0x627)) + '!'
    $r = Invoke-Thread ($base + @('-Count', '2', '-Body', $arabic))
    $m = Get-Stored
    CheckRun $r ($r.Code -eq 0 -and $m.Count -eq 2) '-Body with Arabic text and a trailing "!": delivered'
    Check ($m[0].H['Content-Transfer-Encoding'] -ceq 'base64' -and $m[0].H['Content-Type'] -match 'utf-8') 'an Arabic body is sent as UTF-8 base64'
    Check ((Get-StoredBody $m[0]) -ceq ($arabic + "`r`n") -and (Get-StoredBody $m[1]) -ceq ($arabic + "`r`n")) 'the Arabic body, with the "!" last, arrives byte-exact in every message'
    Check (@($m[0].Raw | Where-Object { $_ -gt 127 }).Count -eq 0) 'the base64 message is pure ASCII'
    # The literal length is the byte count: a message cut short by a char-count length would not decode to the whole body.
    $emoji = 'a ' + [char]0xD83D + [char]0xDE00 + ' ' + (-join [char[]](0x645, 0x631)) + '!'
    Start-Server
    $r = Invoke-Thread ($base + @('-Count', '1', '-Body', $emoji))
    $m = Get-Stored
    Check ($r.Code -eq 0 -and (Get-StoredBody $m[0]) -ceq ($emoji + "`r`n")) 'a body with an emoji (a surrogate pair) arrives intact, so the literal length is the byte length'
    Start-Server
    $tricky = "line one`r`n.`rq1 OK`nlast`tline"
    $r = Invoke-Thread ($base + @('-Count', '1', '-Body', $tricky))
    $m = Get-Stored
    Check ($r.Code -eq 0 -and $m[0].H['Content-Transfer-Encoding'] -ceq '7bit' -and (Get-StoredBody $m[0]) -ceq "line one`r`n.`r`nq1 OK`r`nlast`tline`r`n") 'an ASCII body with CRLF, a lone CR, a "." line and "q1 OK": 7bit, every break CRLF, delivered as data'
    Start-Server
    $long = 'x' * 4000
    $r = Invoke-Thread ($base + @('-Count', '2', '-Body', $long))
    $m = Get-Stored
    CheckRun $r ($r.Code -eq 0 -and $m.Count -eq 2 -and (Get-StoredBody $m[1]) -ceq ($long + "`r`n")) 'a 4000-character body is delivered whole (long lines go as base64)'
    Check ($m[0].H['Content-Transfer-Encoding'] -ceq 'base64') 'a line over 900 characters is not sent as 7bit'

    # ---- the largest Count
    Start-Server
    $t = [Diagnostics.Stopwatch]::StartNew()
    $r = Invoke-Thread ($base + @('-Count', '2000', '-Unseen', '7'))
    $m = Get-Stored
    CheckRun $r ($r.Code -eq 0 -and $m.Count -eq 2000 -and @($m | Where-Object { $_.Flags -ceq '' }).Count -eq 7) "Count 2000, 7 unseen: all delivered ($([int]$t.Elapsed.TotalSeconds) s)"
}
finally {
    if ($serverProc) { Stop-Process -Id $serverProc.Id -Force -ErrorAction SilentlyContinue }
    Remove-Item Env:\QA_EMU, Env:\QA_DEVMAIL_PORT, Env:\QA_DEVMAIL_CA, Env:\QA_DEVMAIL_PLAIN, Env:\FAKE_EMU_DOWN, Env:\FAKE_DROP_AFTER -ErrorAction SilentlyContinue
    Start-Sleep -Milliseconds 200
    Remove-Item -Recurse -Force $dir -ErrorAction SilentlyContinue
}
if ($failed -gt 0) { Write-Output "$failed check(s) failed."; exit 1 }
Write-Output 'all checks passed.'
exit 0
