<#
.SYNOPSIS
Delivers a PR's .eml fixtures, read from the PR's head commit, into dev-mail's mailbox for a QA check (#2962).

.DESCRIPTION
    scripts/fleet/qa/deliver.ps1 -Pr <n> -Path <repo-relative .eml file or folder> [-Folder <name>] [-User test@example.org]

QA can't check a PR whose test needs its own .eml in the emulator's mailbox: dev-mail runs from the trusted source tree
at main, which has no copy of the PR's fixtures, and a seat's own sender is refused. This is the trusted way.

What it does, in this order:
  1. Reads the PR's open head SHA with gh. A PR that isn't open, or comes from a fork, is refused.
  2. Reads each file from that SHA through the GitHub contents API (never a working tree the seat controls). -Path
     names one .eml, or a folder (its direct .eml files; no sub-folders). Nothing is read from disk.
  3. Reads the PR's head again; a push in between is a refusal and nothing is delivered.
  4. Connects to dev-mail on 127.0.0.1 only (the host is no parameter), checks its certificate against dev-mail's own
     CA (AGENTS.md rule 5; the checks are dev-mail-folder.ps1's, which this dot-sources), logs in with dev-mail's
     published password and sends one APPEND per file, unseen. Bare LF line ends are sent as CRLF (RFC 3501 §4.3).
     Without -Folder, a file named *.sent.eml goes to Sent and the rest to INBOX, as dev-mail serves tests/fixtures
     (docs/dev-mail.md). -Folder puts every file in that folder, and a mix of *.sent.eml and other files is refused.

What it accepts: a path made of letters, digits and . _ - / (no `..`), under `tests/fixtures/` or
`core/crates/<crate>/tests/fixtures/`, ending in .eml, not empty; at most 20 files, 256 KiB each and 2 MiB in all. The
folder is INBOX or a modified UTF-7 name as for dev-mail-folder.ps1 (create it first with that script). -User is a
`<name>@example.org` dev account.

Exit 0: delivered. 1: the delivery failed (dev-mail not running or refusing, a bad certificate); files may have been
delivered before the failure, and the output says how many. 2: refused (a bad argument or path, a PR that isn't open or
is from a fork (or gh doesn't say it isn't), an empty file or one over a cap, gh failing); nothing was delivered. QA_GH
swaps gh for a fake in the tests.
#>
param(
    [Parameter(Mandatory)] [int] $Pr,
    [Parameter(Mandatory)] [string] $Path,
    [string] $Folder = 'INBOX',
    [string] $User = 'test@example.org',
    [int] $Port = 1993,
    # dev-mail's CA certificate (DER or PEM); by default the one in dev-mail's state folder (Get-DevCaPath).
    [string] $CaFile = ''
)
$ErrorActionPreference = 'Stop'
$QaName = 'qa/deliver'
$QaRepo = 'mailcrane/mailcrane'
$MaxFiles = 20
$MaxFileBytes = 256KB
$MaxTotalBytes = 2MB
$ghExe = if ($env:QA_GH) { $env:QA_GH } else { 'gh' }

# dev-mail-folder.ps1 declares parameters of its own (Name, User, Port, CaFile), which dot-sourcing binds in this scope:
# keep ours first.
$opt = @{ Pr = $Pr; Path = $Path; Folder = $Folder; User = $User; Port = $Port; CaFile = $CaFile }
. (Join-Path $PSScriptRoot '..\dev-mail-folder.ps1')

function Exit-Refused([string] $Why) { [Console]::Out.WriteLine("${QaName}: refused: $Why Nothing was delivered."); exit 2 }
function Say([string] $Text) { [Console]::Out.WriteLine("${QaName}: $Text") }

# ---- the arguments, before gh or dev-mail is touched
if ($opt.Pr -lt 1) { Exit-Refused '-Pr must be a PR number.' }
$rel = [string] $opt.Path
$fixtureRoot = '\A(tests/fixtures/|core/crates/[a-z0-9_-]+/tests/fixtures/)'
if ($rel.Length -gt 200 -or $rel -cnotmatch '\A[A-Za-z0-9._/-]+\z' -or $rel -cmatch '(\A|/)\.\.?(/|\z)|//|\A/' -or $rel -cnotmatch $fixtureRoot) {
    Exit-Refused "-Path '$($rel -replace '[^\x20-\x7e]', '?')' is not a repo-relative path under tests/fixtures/ or core/crates/<crate>/tests/fixtures/."
}
$rel = $rel.TrimEnd('/')
if ($opt.User -cnotmatch '^[a-z0-9._-]{1,40}@example\.org\z') { Exit-Refused '-User must be a dev-mail account like test@example.org.' }
if ($opt.Port -lt 1 -or $opt.Port -gt 65535) { Exit-Refused '-Port must be 1..65535.' }
$mailbox = [string] $opt.Folder
if ($mailbox -cne 'INBOX' -and (-not (Test-WireName $mailbox) -or $mailbox -cmatch '&(?![A-Za-z0-9+,]*-)')) {
    Exit-Refused '-Folder must be INBOX or a folder name in modified UTF-7 (printable ASCII, no quote or backslash).'
}

# ---- gh
function Invoke-Gh([string[]] $GhArgs) {
    $old = $ErrorActionPreference
    $ErrorActionPreference = 'Continue'
    try {
        $out = & $ghExe @GhArgs 2>$null
        $code = $LASTEXITCODE
    } finally { $ErrorActionPreference = $old }
    if ($code -ne 0) { return $null }
    return (@($out) -join "`n")
}

# The PR's open head SHA; a fork or a closed PR is refused.
function Get-PrHead {
    $raw = Invoke-Gh @('pr', 'view', "$($opt.Pr)", '--repo', $QaRepo, '--json', 'headRefOid,isCrossRepository,state')
    if ($null -eq $raw) { Exit-Refused "can't read PR #$($opt.Pr) (gh failed)." }
    try { $o = $raw | ConvertFrom-Json } catch { Exit-Refused "can't read PR #$($opt.Pr)." }
    if ("$($o.state)" -ne 'OPEN') { Exit-Refused "PR #$($opt.Pr) is not open." }
    # Fail closed (#2964): a missing or null field is refused like a fork.
    if ($o.isCrossRepository -ne $false) { Exit-Refused "PR #$($opt.Pr) comes from a fork (or gh didn't say it doesn't)." }
    if ("$($o.headRefOid)" -notmatch '\A[0-9a-f]{40}\z') { Exit-Refused "PR #$($opt.Pr) has no readable head SHA." }
    return "$($o.headRefOid)"
}

# The contents API's answer for a path at the SHA: a parsed object (a file) or an array (a folder), or a refusal.
function Get-Contents([string] $FilePath, [string] $Sha) {
    $raw = Invoke-Gh @('api', "repos/$QaRepo/contents/${FilePath}?ref=$Sha")
    if ($null -eq $raw) { Exit-Refused "can't read $FilePath at $($Sha.Substring(0, 7)) (it isn't there, or gh failed)." }
    try { $o = $raw | ConvertFrom-Json } catch { Exit-Refused "can't read $FilePath at $($Sha.Substring(0, 7))." }
    return [pscustomobject]@{ IsFolder = ($raw.TrimStart().StartsWith('[')); Data = $o }
}

# One .eml's bytes, with the checks that don't depend on how it was found.
function Get-EmlFile([string] $FilePath, [string] $Sha, $Answer) {
    if ($FilePath -cnotmatch '\.eml\z') { Exit-Refused "$FilePath is not an .eml file." }
    $c = if ($Answer) { $Answer } else { Get-Contents $FilePath $Sha }
    if ($c.IsFolder -or "$($c.Data.type)" -ne 'file') { Exit-Refused "$FilePath is not a plain file." }
    # A symlink to a file comes back as that file, under the target's path (#2964): only the path asked for is read.
    if ("$($c.Data.path)" -cne $FilePath) { Exit-Refused "$FilePath came back as '$("$($c.Data.path)" -replace '[^\x20-\x7e]', '?')' (a symlink?)." }
    if ("$($c.Data.encoding)" -ne 'base64') { Exit-Refused "$FilePath came back without its content (too large for the API)." }
    $size = [long] $c.Data.size
    if ($size -lt 1) { Exit-Refused "$FilePath is empty." }
    if ($size -gt $MaxFileBytes) { Exit-Refused "$FilePath is $size bytes; the limit is $MaxFileBytes." }
    try { $bytes = [Convert]::FromBase64String(("$($c.Data.content)" -replace '\s', '')) } catch { Exit-Refused "$FilePath has unreadable content." }
    if ($bytes.Length -ne $size -or $bytes.Length -lt 1 -or $bytes.Length -gt $MaxFileBytes) { Exit-Refused "$FilePath's content is not the size the API reported." }
    # The comma keeps the array whole: an unrolled empty one would reach the caller as $null (#2964).
    return ,$bytes
}

# LF alone becomes CRLF (RFC 3501 §4.3), byte for byte otherwise: Latin-1 maps every byte to one char and back.
function ConvertTo-CrLf([byte[]] $Bytes) {
    $latin1 = [Text.Encoding]::GetEncoding(28591)
    return $latin1.GetBytes(([regex]::Replace($latin1.GetString($Bytes), '(?<!\r)\n', "`r`n")))
}

$sha = Get-PrHead
$first = Get-Contents $rel $sha
$files = New-Object Collections.Generic.List[object]
if ($first.IsFolder) {
    $names = @($first.Data | Where-Object { "$($_.type)" -eq 'file' -and "$($_.name)" -cmatch '\A[A-Za-z0-9._-]+\.eml\z' } | ForEach-Object { "$($_.name)" } | Sort-Object)
    if ($names.Count -eq 0) { Exit-Refused "$rel has no .eml file directly in it." }
    if ($names.Count -gt $MaxFiles) { Exit-Refused "$rel has $($names.Count) .eml files; the limit is $MaxFiles." }
    foreach ($n in $names) { $files.Add([pscustomobject]@{ Name = $n; Bytes = (Get-EmlFile "$rel/$n" $sha) }) }
}
else {
    $files.Add([pscustomobject]@{ Name = ($rel -replace '.*/', ''); Bytes = (Get-EmlFile $rel $sha $first) })
}
$total = 0L
foreach ($f in $files) { $total += $f.Bytes.Length }
if ($total -gt $MaxTotalBytes) { Exit-Refused "the files are $total bytes in all; the limit is $MaxTotalBytes." }
# Each file's mailbox (#2964): with no -Folder, *.sent.eml goes to Sent and the rest to INBOX, as dev-mail serves
# tests/fixtures (dev-mail.rs, docs/dev-mail.md; the name compared case-insensitively, as there). An explicit -Folder
# takes every file, so a mix of the two kinds is refused rather than putting the account's own replies in one folder.
$sentNames = @($files | Where-Object { $_.Name.ToLowerInvariant().EndsWith('.sent.eml') } | ForEach-Object { $_.Name })
$folderGiven = $PSBoundParameters.ContainsKey('Folder')
if ($folderGiven -and $sentNames.Count -gt 0 -and $sentNames.Count -lt $files.Count) {
    Exit-Refused "$rel mixes *.sent.eml files ($($sentNames -join ', ')) with others, and -Folder would put both in $mailbox. Leave -Folder out (Sent and INBOX, as dev-mail serves them) or name one file."
}
foreach ($f in $files) {
    $box = if ($folderGiven) { $mailbox } elseif ($sentNames -contains $f.Name) { 'Sent' } else { 'INBOX' }
    $f | Add-Member -NotePropertyName Mailbox -NotePropertyValue $box
}
if ((Get-PrHead) -ne $sha) { Exit-Refused "PR #$($opt.Pr) was pushed to while its files were read; run this again." }

# ---- dev-mail: TLS against its own CA, LOGIN with atoms, one APPEND per file
$delivered = 0
try {
    $client = [Net.Sockets.TcpClient]::new()
    try {
        $iar = $client.BeginConnect('127.0.0.1', $opt.Port, $null, $null)
        $hint = "dev-mail is not answering on 127.0.0.1:$($opt.Port); start it with <trusted>/emu.ps1 dev-mail start"
        if (-not $iar.AsyncWaitHandle.WaitOne(5000)) { throw "$hint (no answer in 5 s)" }
        try { $client.EndConnect($iar) } catch { throw "$hint ($($_.Exception.Message))" }
        $client.ReceiveTimeout = 30000
        $client.SendTimeout = 30000
        $ca = $opt.CaFile
        if (-not $ca) { $ca = Get-DevCaPath }
        if (-not $ca -or -not (Test-Path -LiteralPath $ca -PathType Leaf)) { throw "dev-mail's CA file isn't there ($ca); start dev-mail once with <trusted>/emu.ps1 dev-mail start, which makes it" }
        $script:CaCert = [Security.Cryptography.X509Certificates.X509Certificate2]::new($ca)
        $ssl = [Net.Security.SslStream]::new($client.GetStream(), $false, ([Net.Security.RemoteCertificateValidationCallback] { param($s, $c, $ch, $e) $c -ne $null -and (Test-DevServerCert ([Security.Cryptography.X509Certificates.X509Certificate2]::new($c)) $script:CaCert) }))
        $ssl.AuthenticateAsClient('127.0.0.1', $null, (Get-TlsProtocols), $false)

        $tagN = 0
        function Read-ImapLine {
            $buf = New-Object Collections.Generic.List[byte]
            while ($true) {
                $b = $ssl.ReadByte()
                if ($b -lt 0) { throw 'dev-mail closed the connection' }
                if ($b -eq 10) { break }
                $buf.Add([byte]$b)
            }
            return ([Text.Encoding]::UTF8.GetString($buf.ToArray())).TrimEnd("`r")
        }
        function Send-Bytes([byte[]] $Bytes) { $ssl.Write($Bytes, 0, $Bytes.Length); $ssl.Flush() }
        # One command; a literal is sent after the server's `+`. Returns the tagged answer line.
        function Invoke-Imap([string] $Command, [byte[]] $Literal) {
            $script:tagN++
            $tag = "d$($script:tagN)"
            Send-Bytes ([Text.Encoding]::ASCII.GetBytes("$tag $Command`r`n"))
            if ($null -ne $Literal) {
                $go = Read-ImapLine
                if ($go -notmatch '^\+') { return $go }
                Send-Bytes ([byte[]]($Literal + [byte[]](13, 10)))
            }
            while ($true) {
                $l = Read-ImapLine
                if ($l.StartsWith("$tag ")) { return $l }
            }
        }

        $greeting = Read-ImapLine
        if ($greeting -notmatch '^\* (OK|PREAUTH)') { throw "unexpected greeting: $greeting" }
        # Atoms, not quoted strings (#2824): dev-mail compares the account name's bytes.
        $login = Invoke-Imap "LOGIN $($opt.User) password"
        if ($login -notmatch '^d\d+ OK') { throw "login refused: $login" }
        foreach ($f in $files) {
            $quoted = if ($f.Mailbox -ceq 'INBOX') { 'INBOX' } else { "`"$($f.Mailbox)`"" }
            $body = ConvertTo-CrLf $f.Bytes
            $answer = Invoke-Imap "APPEND $quoted {$($body.Length)}" $body
            if ($answer -notmatch '^d\d+ OK') { throw "dev-mail refused $($f.Name) ($delivered of $($files.Count) delivered): $answer" }
            $delivered++
        }
        try { $null = Invoke-Imap 'LOGOUT' } catch { }
    } finally { $client.Close() }
    Say "delivered $delivered file(s) from PR #$($opt.Pr) at $($sha.Substring(0, 7)) to $($opt.User) $(@($files | ForEach-Object { $_.Mailbox } | Select-Object -Unique) -join ' and ')`: $(($files | ForEach-Object { $_.Name }) -join ', ')$(if (-not $folderGiven -and $sentNames.Count) { " ($($sentNames -join ', ') in Sent)" })."
    exit 0
} catch {
    [Console]::Error.WriteLine("${QaName}: $($_.Exception.Message)")
    Say "failed after $delivered of $($files.Count) file(s)$(if ($delivered -gt 0) { '; those are in the mailbox, so empty it before running this again or they appear twice' })."
    exit 1
}
