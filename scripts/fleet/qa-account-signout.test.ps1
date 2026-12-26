<#
.SYNOPSIS
Tests scripts/fleet/qa/account-signout.ps1 (#3047) against a fake dev-mail IMAP server (TLS on a free loopback port, with a CA
and a certificate for 127.0.0.1 made here and named by QA_DEVMAIL_CA) that reads the signed-out file from a state folder
named by QA_DEVMAIL_STATE, and a fake emu.ps1: the refusals, the hooks that go together, sign-out and -Restore for each
account (the file's contents and the login confirming them), repeats, a dev-mail that ignores the file (older than #3047),
one that keeps refusing after -Restore, and a server certificate from another CA.

.EXAMPLE
scripts/fleet/qa-account-signout.test.ps1
Prints one line per check and exits 0, or 1 when any check failed.
#>
$script = Join-Path $PSScriptRoot 'qa\account-signout.ps1'
$dir = Join-Path ([IO.Path]::GetTempPath()) "qa-account-signout-test-$PID"
$state = Join-Path $dir 'state'
New-Item -ItemType Directory -Force $state | Out-Null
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

# Fake dev-mail IMAP: LOGIN accepts test@example.org and test2@example.org with "password", unless the state folder's
# signed-out file names the user: then NO [AUTHENTICATIONFAILED]. FAKE_IGNORE=1: the file is ignored (a dev-mail older than
# #3047). FAKE_STUCK=1: every login is refused (a server that never lets the user back in). Each LOGIN is logged to logins.txt.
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
                Add-Content -LiteralPath (Join-Path $Dir 'logins.txt') -Value $rest
                $tok = @($rest -split ' ')
                $file = Join-Path $Dir 'state\signed-out'
                $out = if (Test-Path $file) { @(Get-Content -LiteralPath $file | ForEach-Object { $_.Trim() }) } else { @() }
                $known = $tok.Count -eq 2 -and $tok[0] -cmatch '^test2?@example\.org$' -and $tok[1] -ceq 'password'
                if ($known -and ($env:FAKE_STUCK -or (-not $env:FAKE_IGNORE -and $out -ccontains $tok[0]))) { Send $s "$tag NO [AUTHENTICATIONFAILED] credentials revoked`r`n" }
                elseif ($known) { Send $s "$tag OK LOGIN completed`r`n" }
                else { Send $s "$tag NO authentication failed`r`n" }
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
    Remove-Item -Force (Join-Path $dir 'ready') -ErrorAction SilentlyContinue
    $script:serverProc = Start-Process powershell -PassThru -WindowStyle Hidden -ArgumentList @('-NoProfile', '-NonInteractive', '-ExecutionPolicy', 'Bypass', '-File', (Join-Path $dir 'server.ps1'), '-Port', $port, '-Dir', $dir, '-Pfx', $pfxFile)
    for ($i = 0; $i -lt 100 -and -not (Test-Path (Join-Path $dir 'ready')); $i++) { Start-Sleep -Milliseconds 100 }
}

$env:QA_EMU = Join-Path $dir 'emu.ps1'
$env:QA_DEVMAIL_PORT = "$port"
$env:QA_DEVMAIL_CA = $caFile
$env:QA_DEVMAIL_STATE = $state
function Invoke-Signout([string[]] $Args2) {
    $out = & powershell -NoProfile -NonInteractive -ExecutionPolicy Bypass -File $script @Args2 2>&1 | Out-String
    return [pscustomobject]@{ Code = $LASTEXITCODE; Out = $out }
}
$signedOut = Join-Path $state 'signed-out'
# The users the signed-out file names, in order.
function Get-SignedOut {
    if (-not (Test-Path -LiteralPath $signedOut)) { return @() }
    return @(Get-Content -LiteralPath $signedOut | Where-Object { $_ })
}
function Get-Logins { $f = Join-Path $dir 'logins.txt'; if (Test-Path $f) { return @(Get-Content -LiteralPath $f) } else { return @() } }

try {
    Start-Server

    # ---- refusals: exit 2, the reason named, the file untouched
    $cases = @(
        @{ n = 'no -Account'; a = @(); m = 'Account must be test or test2' },
        @{ n = 'an account dev-mail does not serve'; a = @('-Account', 'bob@example.org'); m = 'Account must be test or test2' },
        @{ n = 'the JMAP account'; a = @('-Account', 'jmap@example.org'); m = 'Account must be test or test2' },
        @{ n = 'an account in upper case'; a = @('-Account', 'TEST2'); m = 'Account must be test or test2' },
        @{ n = 'a real-looking address'; a = @('-Account', 'test@example.com'); m = 'Account must be test or test2' },
        @{ n = '-WaitSeconds 0'; a = @('-Account', 'test2', '-WaitSeconds', '0'); m = 'WaitSeconds must be 1 to 120' },
        @{ n = '-WaitSeconds 121'; a = @('-Account', 'test2', '-WaitSeconds', '121'); m = 'WaitSeconds must be 1 to 120' }
    )
    foreach ($c in $cases) {
        $r = Invoke-Signout $c.a
        CheckRun $r ($r.Code -eq 2 -and $r.Out -match 'refused' -and $r.Out -match [regex]::Escape($c.m)) "refused: $($c.n) (exit 2, says why)"
    }
    $r = Invoke-Signout @('test2')
    CheckRun $r ($r.Code -ne 0 -and @(Get-SignedOut).Count -eq 0) 'a positional account is not taken (no positional binding)'
    $env:FAKE_EMU_DOWN = '1'
    $r = Invoke-Signout @('-Account', 'test2')
    CheckRun $r ($r.Code -eq 2 -and $r.Out -match "dev-mail isn't running") 'refused: dev-mail is not running (exit 2, says why)'
    Remove-Item Env:\FAKE_EMU_DOWN
    foreach ($h in 'QA_DEVMAIL_PORT', 'QA_DEVMAIL_CA', 'QA_DEVMAIL_STATE') {
        $keep = [Environment]::GetEnvironmentVariable($h)
        [Environment]::SetEnvironmentVariable($h, $null)
        $r = Invoke-Signout @('-Account', 'test2')
        CheckRun $r ($r.Code -eq 2 -and $r.Out -match 'test hooks that go together') "refused: the hooks without $h (exit 2)"
        [Environment]::SetEnvironmentVariable($h, $keep)
    }
    $env:QA_DEVMAIL_STATE = Join-Path $dir 'missing'
    $r = Invoke-Signout @('-Account', 'test2')
    CheckRun $r ($r.Code -eq 2 -and $r.Out -match "state folder .* isn't there") 'refused: a state folder that is not there (exit 2)'
    $env:QA_DEVMAIL_STATE = $state
    Check (@(Get-SignedOut).Count -eq 0 -and @(Get-Logins).Count -eq 0) 'refused runs wrote nothing and logged in nowhere'

    # ---- sign-out and -Restore, confirmed by a login
    $r = Invoke-Signout @('-Account', 'test2')
    CheckRun $r ($r.Code -eq 0 -and $r.Out -match 'test2@example\.org is signed out' -and (@(Get-SignedOut) -join ',') -ceq 'test2@example.org') 'sign-out of test2: exit 0, the file names it'
    Check (@(Get-Logins)[-1] -ceq 'test2@example.org password') 'the confirming login was test2 with the test password, as atoms'
    $r = Invoke-Signout @('-Account', 'test2')
    CheckRun $r ($r.Code -eq 0 -and (@(Get-SignedOut) -join ',') -ceq 'test2@example.org') 'signing it out again: exit 0, still named once'
    $r = Invoke-Signout @('-Account', 'test@example.org')
    CheckRun $r ($r.Code -eq 0 -and (@(Get-SignedOut) -join ',') -ceq 'test2@example.org,test@example.org') 'the full address works; both are named'
    $r = Invoke-Signout @('-Account', 'test2', '-Restore')
    CheckRun $r ($r.Code -eq 0 -and $r.Out -match 'test2@example\.org can sign in again' -and (@(Get-SignedOut) -join ',') -ceq 'test@example.org') '-Restore of test2: exit 0, only test is left'
    $r = Invoke-Signout @('-Account', 'test', '-Restore')
    CheckRun $r ($r.Code -eq 0 -and -not (Test-Path -LiteralPath $signedOut)) '-Restore of the last one removes the file'
    $r = Invoke-Signout @('-Account', 'test', '-Restore')
    CheckRun $r ($r.Code -eq 0 -and $r.Out -match 'can sign in again') '-Restore of an account that is not signed out: exit 0'
    Check (@(Get-ChildItem -LiteralPath $state -Filter 'signed-out.tmp-*').Count -eq 0) 'no temporary file is left behind'

    # ---- runs at once edit the list one at a time (#3069 review): each run's user is kept
    $procs = foreach ($acct in @('test', 'test2', 'test', 'test2')) {
        $p = Start-Process powershell -PassThru -WindowStyle Hidden -ArgumentList @('-NoProfile', '-NonInteractive', '-ExecutionPolicy', 'Bypass', '-File', $script, '-Account', $acct)
        $null = $p.Handle   # cache the handle now: on PS 5.1 a process that exits first can report a null ExitCode
        $p
    }
    $procs | ForEach-Object { $_.WaitForExit(60000) | Out-Null }
    $codes = @($procs | ForEach-Object { $_.ExitCode })
    Check ((($codes | Where-Object { $_ -ne 0 }).Count -eq 0) -and @(Get-SignedOut).Count -eq 2 -and (@(Get-SignedOut) -ccontains 'test@example.org') -and (@(Get-SignedOut) -ccontains 'test2@example.org')) "four runs at once (test, test2, test, test2): all exit 0 and both are named once (exits: $($codes -join ','); file: $(@(Get-SignedOut) -join ','))"
    $null = Invoke-Signout @('-Account', 'test', '-Restore'); $null = Invoke-Signout @('-Account', 'test2', '-Restore')
    Check (-not (Test-Path -LiteralPath $signedOut)) 'restoring both after the parallel runs removes the file'

    # ---- dev-mail does not take the change
    $env:FAKE_IGNORE = '1'
    Start-Server
    $r = Invoke-Signout @('-Account', 'test2', '-WaitSeconds', '1')
    CheckRun $r ($r.Code -eq 1 -and $r.Out -match 'older than #3047' -and $r.Out -match 'dev-mail stop') 'a dev-mail that ignores the file: exit 1, says to restart it'
    Remove-Item Env:\FAKE_IGNORE
    $env:FAKE_STUCK = '1'
    Start-Server
    $r = Invoke-Signout @('-Account', 'test2', '-Restore', '-WaitSeconds', '1')
    CheckRun $r ($r.Code -eq 1 -and $r.Out -match 'still refuses test2@example\.org' -and $r.Out -match 'AUTHENTICATIONFAILED') 'a server that keeps refusing after -Restore: exit 1, its answer shown'
    Remove-Item Env:\FAKE_STUCK
    Start-Server

    # ---- the certificate is checked
    $env:QA_DEVMAIL_CA = $otherCaFile
    $before = @(Get-Logins).Count
    $r = Invoke-Signout @('-Account', 'test2', '-WaitSeconds', '1')
    CheckRun $r ($r.Code -eq 1 -and $r.Out -notmatch 'is signed out' -and @(Get-Logins).Count -eq $before) 'a server certificate not signed by the pinned CA: exit 1, no password sent'
    $env:QA_DEVMAIL_CA = $caFile
}
finally {
    if ($serverProc) { Stop-Process -Id $serverProc.Id -Force -ErrorAction SilentlyContinue }
    Remove-Item Env:\QA_EMU, Env:\QA_DEVMAIL_PORT, Env:\QA_DEVMAIL_CA, Env:\QA_DEVMAIL_STATE, Env:\FAKE_EMU_DOWN, Env:\FAKE_IGNORE, Env:\FAKE_STUCK -ErrorAction SilentlyContinue
    Start-Sleep -Milliseconds 200
    Remove-Item -Recurse -Force $dir -ErrorAction SilentlyContinue
}
if ($failed -gt 0) { Write-Output "$failed check(s) failed."; exit 1 }
Write-Output 'all checks passed.'
exit 0
