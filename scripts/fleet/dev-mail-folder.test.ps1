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
                'LOGIN' { if ($rest -like '"nope@example.org"*') { $w.WriteLine("$tag NO [AUTHENTICATIONFAILED] bad login") } else { $w.WriteLine("$tag OK LOGIN completed") } }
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
    Check ($c.Lines.Count -eq 3 -and $c.Lines[0] -ceq 'a1 LOGIN "test@example.org" "password"' -and $c.Lines[1] -ceq 'a2 CREATE "&AwEDAQ-"' -and $c.Lines[2] -ceq 'a3 LOGOUT') "the server got LOGIN, CREATE with the quoted name, LOGOUT (got $($c.Lines -join ' | '))"
    $c = Invoke-Case 'dup' 'test@example.org' 'Dup'
    Check ($c.R.Ok -and $c.R.Existed) 'an existing folder is not an error'
    $c = Invoke-Case 'login' 'nope@example.org' 'Zeta'
    Check (-not $c.R.Ok -and $c.R.Message -match 'login refused' -and -not ($c.Lines -match 'CREATE')) 'a refused login stops before CREATE'
    $c = Invoke-Case 'no' 'test@example.org' 'Bad'
    Check (-not $c.R.Ok -and $c.R.Message -match 'CANNOT') 'a NO that is not ALREADYEXISTS is a failure'
} finally { Remove-Item -LiteralPath $tmp -Recurse -Force -ErrorAction SilentlyContinue }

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
