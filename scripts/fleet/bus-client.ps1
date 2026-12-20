<#
.SYNOPSIS
The Synapse bus over HTTP for the fleet scripts: proof of bus, the seat's key, one call (wake-gate.ps1, board-tasks.ps1, start-fleet.ps1).

.DESCRIPTION
Dot-source it. Invoke-BusKeyed (and Invoke-Bus, which wraps it) proves the bus and sends the keyed request on ONE
TCP connection (#2169): the process on the port must answer a fresh nonce with an HMAC under the install's bus
secret, and only then is the key written, to the very socket that gave the proof. Nothing reconnects after the
proof, so a process that takes the port between two requests never receives the key. Any doubt (the peer closed,
HTTP/1.0 or Connection: close, an answer with no usable Content-Length, a stall, a reply over the cap) fails
closed with a message that holds no key.
The key (the variable the registry binds, default SYNAPSE_KEY_MAILCRANE, from the environment or <home>/.env) goes
only into the X-Dev-Key header bytes of that request: it is never printed, logged or stored, and an error says
"no bus key", never the value. Loopback hosts only.
Works in Windows PowerShell 5.1 and pwsh (System.Net.Sockets only).
#>

# The bus secret of the install (<home>/data/bus-secret), or $null when it is missing, a reparse point or a
# directory, or not 64 lowercase hex characters. A missing file throws (the caller turns it into a failed proof).
function Get-BusSecret([string] $SynapseHome) {
    $file = Get-Item -LiteralPath (Join-Path $SynapseHome 'data\bus-secret') -Force -ErrorAction Stop
    if ($file.PSIsContainer -or ($file.Attributes -band [IO.FileAttributes]::ReparsePoint)) { return $null }
    $secret = (Get-Content -Raw -LiteralPath $file.FullName).Trim()
    if ($secret -notmatch '^[0-9a-f]{64}\z') { return $null }
    return $secret
}

# A fresh 32-byte nonce as 64 lowercase hex characters (never reused across calls).
function New-BusNonce {
    $bytes = New-Object byte[] 32
    $rng = [Security.Cryptography.RandomNumberGenerator]::Create()
    try { $rng.GetBytes($bytes) } finally { $rng.Dispose() }
    return ([BitConverter]::ToString($bytes) -replace '-', '').ToLowerInvariant()
}

# Proof of bus, as shared/bus-proof.cjs proveBus does it: the process on the port must answer the fresh nonce with
# HMAC-SHA256(secret, "synapse-bus-proof-v1\n<nonce>\n<pid>\n<instance>"). $Answer is the parsed proof answer.
# No key is involved here.
function Test-BusProofAnswer($Answer, [string] $Nonce, [string] $Secret) {
    $r = $Answer
    if (-not $r -or "$($r.proof)" -notmatch '^[0-9a-f]{64}\z' -or "$($r.pid)" -notmatch '^\d{1,10}\z' -or -not "$($r.instance)" -or "$($r.instance)".Length -gt 64) { return $false }
    $h = New-Object Security.Cryptography.HMACSHA256 (, [Text.Encoding]::UTF8.GetBytes($Secret))
    try { $want = ([BitConverter]::ToString($h.ComputeHash([Text.Encoding]::UTF8.GetBytes("synapse-bus-proof-v1`n$Nonce`n$($r.pid)`n$($r.instance)"))) -replace '-', '').ToLowerInvariant() }
    finally { $h.Dispose() }
    $got = "$($r.proof)"
    $diff = 0
    for ($i = 0; $i -lt 64; $i++) { $diff = $diff -bor ([int][char]$want[$i] -bxor [int][char]$got[$i]) }
    return ($diff -eq 0)
}

# Reads one HTTP/1.x response from $Stream: the status line and headers byte by byte (so nothing past them is
# consumed), then exactly Content-Length body bytes. Every refusal throws 'BUSIO:<reason>' (a fixed text).
# Needs a Content-Length of 0..$MaxBody and no Transfer-Encoding (chunked answers are refused, not decoded: the
# bus's JSON answers carry a Content-Length). $Clock is the call's stopwatch; $TimeoutMs the whole call's limit.
function Read-BusHttpResponse([IO.Stream] $Stream, [Diagnostics.Stopwatch] $Clock, [int] $TimeoutMs, [int] $MaxBody) {
    $one = New-Object byte[] 1
    $head = New-Object Collections.Generic.List[byte]
    while ($true) {
        $left = $TimeoutMs - [int]$Clock.ElapsedMilliseconds
        if ($left -le 0) { throw 'BUSIO:timed out' }
        $Stream.ReadTimeout = $left
        $n = $Stream.Read($one, 0, 1)
        if ($n -lt 1) { throw 'BUSIO:the connection was closed' }
        $head.Add($one[0])
        $c = $head.Count
        if ($c -ge 4 -and $head[$c - 4] -eq 13 -and $head[$c - 3] -eq 10 -and $head[$c - 2] -eq 13 -and $head[$c - 1] -eq 10) { break }
        if ($c -gt 16384) { throw 'BUSIO:the headers are too long' }
    }
    $text = [Text.Encoding]::ASCII.GetString($head.ToArray())
    $lines = $text -split "`r`n"
    $m = [regex]::Match($lines[0], '^HTTP/(1\.[01]) (\d{3})(?: |$)')
    if (-not $m.Success) { throw 'BUSIO:not an HTTP answer' }
    $headers = @{}
    for ($i = 1; $i -lt $lines.Count; $i++) {
        if (-not $lines[$i]) { continue }
        $k = $lines[$i].IndexOf(':')
        if ($k -lt 1) { throw 'BUSIO:a malformed header' }
        $name = $lines[$i].Substring(0, $k).Trim().ToLowerInvariant()
        if ($headers.ContainsKey($name)) { $headers[$name] += ',' + $lines[$i].Substring($k + 1).Trim() }
        else { $headers[$name] = $lines[$i].Substring($k + 1).Trim() }
    }
    # No body by definition (RFC 9110 6.4.1): 1xx, 204 and 304 carry none, whatever the headers say.
    $st = [int]$m.Groups[2].Value
    if ($st -eq 204 -or $st -eq 304 -or ($st -ge 100 -and $st -lt 200)) { return [pscustomobject]@{ Version = $m.Groups[1].Value; Status = $st; Headers = $headers; Body = '' } }
    if ($headers.ContainsKey('transfer-encoding')) { throw 'BUSIO:the answer is chunked or has no Content-Length' }
    if (-not $headers.ContainsKey('content-length') -or $headers['content-length'] -notmatch '^\d{1,9}\z') { throw 'BUSIO:the answer has no usable Content-Length' }
    $len = [long]$headers['content-length']
    if ($len -gt $MaxBody) { throw 'BUSIO:the answer is over the size cap' }
    $buf = New-Object byte[] ([int]$len)
    $got = 0
    while ($got -lt $len) {
        $left = $TimeoutMs - [int]$Clock.ElapsedMilliseconds
        if ($left -le 0) { throw 'BUSIO:timed out' }
        $Stream.ReadTimeout = $left
        $n = $Stream.Read($buf, $got, [int]$len - $got)
        if ($n -lt 1) { throw 'BUSIO:the connection was closed' }
        $got += $n
    }
    return [pscustomobject]@{
        Version = $m.Groups[1].Value
        Status  = [int]$m.Groups[2].Value
        Headers = $headers
        Body    = [Text.Encoding]::UTF8.GetString($buf)
    }
}

# Proof and keyed call on ONE TCP connection (#2169). Connects once to the loopback $HostName:$Port, sends
# GET /api/bus-proof?nonce=<fresh> with keep-alive and no key, reads the answer, verifies the HMAC, and only then
# writes the keyed request ($Method /api/$Path, $Body a JSON string or $null) to the SAME stream and returns the
# parsed JSON answer. It never reconnects: when the peer closed after the proof (an idle timeout, a bus restart,
# a swapped listener) or the proof answer says HTTP/1.0 or Connection: close, the call fails with 'bus proof
# failed (...)' before any key byte is written; a failure after the key request started is 'bus call failed (...)'.
# For localhost it tries ::1, then 127.0.0.1, moving on only after a 'bus proof failed' or 'bus slow (proof: ...)'. Throws, with no key in any message: 'bus host is not loopback',
# 'bus proof failed (<reason>)', 'bus call failed (<reason>)', 'bus slow (proof: timed out)' or 'bus slow (call: timed
# out)' (the bus took the connection but gave no answer in time: busy, not down, #2591), 'bus answered HTTP <code>',
# 'bus key is not a token', 'no bus secret'. A refused connection is 'bus proof failed (the connection was refused)',
# never 'bus slow'. $TimeoutMs bounds each address attempt, $MaxBytes the keyed answer's body (the proof's is capped at
# 64 KB). With -Retry, a GET that timed out or lost its connection is tried once more from the proof, on a fresh
# connection with a fresh clock (#2591); a POST, PATCH or any other method is never retried, since its key request
# may already have been applied, and a refusal or a failed proof is never retried. $TotalMs bounds the whole call,
# every address and try together (default: $TimeoutMs for each address and try); an attempt gets what is left of it, at most
# $TimeoutMs. Over two addresses the failure kept is a 'bus slow' one when either was slow, so a stalled ::1 is not
# reported as 127.0.0.1's refusal.
function Invoke-BusKeyed([string] $SynapseHome, [string] $HostName, [int] $Port, [string] $Key, [string] $Method,
    [string] $Path, [AllowNull()] $Body = $null, [string] $Project = 'mailcrane', [int] $TimeoutMs = 5000, [int] $MaxBytes = 4194304,
    [switch] $Retry, [int] $TotalMs = 0) {
    if ($HostName -notin '127.0.0.1', 'localhost', '::1') { throw 'bus host is not loopback' }
    # A key with a CR/LF or any byte outside printable ASCII would split the header: refuse, never write it.
    if (-not $Key -or $Key -notmatch '^[\x21-\x7e]+\z') { throw 'bus key is not a token' }
    if ($Method -cnotmatch '^[A-Z]{3,7}\z') { throw 'bus method is not valid' }
    if ($Path -notmatch '^[A-Za-z0-9._~!$&''()*+,;=:@/?%-]+\z') { throw 'bus path is not valid' }
    if ($Project -notmatch '^[A-Za-z0-9._-]+\z') { throw 'bus project is not valid' }
    if ($Port -lt 1 -or $Port -gt 65535) { throw 'bus port is not valid' }
    try { $secret = Get-BusSecret $SynapseHome } catch { $secret = $null }
    if (-not $secret) { throw 'no bus secret' }
    # The loopback addresses to try, in order, from the validated host: ::1 is IPv6, 127.0.0.1 IPv4, and localhost
    # either (::1 first, as Windows resolves it). The next address is tried only after a 'bus proof failed', which
    # always means no key byte was written; once the key is written nothing is retried.
    $addrs = if ($HostName -eq '::1') { @([Net.IPAddress]::IPv6Loopback) } elseif ($HostName -eq 'localhost') { @([Net.IPAddress]::IPv6Loopback, [Net.IPAddress]::Loopback) } else { @([Net.IPAddress]::Loopback) }
    $tries = if ($Retry -and $Method -ceq 'GET') { 2 } else { 1 }
    $total = if ($TotalMs -gt 0) { $TotalMs } else { $TimeoutMs * $tries * $addrs.Count }
    $overall = [Diagnostics.Stopwatch]::StartNew()
    $failure = $null
    for ($try = 1; $try -le $tries; $try++) {
        $failure = $null
        foreach ($addr in $addrs) {
            $left = [int]($total - $overall.ElapsedMilliseconds)
            if ($left -lt 1) { break }
            $clock = [Diagnostics.Stopwatch]::StartNew()   # each address gets its own budget: a stalled ::1 must not starve 127.0.0.1
            try { return (Invoke-BusKeyedOnce $addr $clock $secret $HostName $Port $Key $Method $Path $Body $Project ([Math]::Min($TimeoutMs, $left)) $MaxBytes) }
            catch {
                $m = "$($_.Exception.Message)"
                if ($null -eq $failure -or $m -like 'bus slow*' -or "$($failure.Exception.Message)" -notlike 'bus slow*') { $failure = $_ }
                if ($m -like 'bus proof failed*' -or $m -like 'bus slow (proof*') { continue }
                $failure = $_
                break
            }
        }
        if ($null -eq $failure) { throw 'bus slow (proof: timed out)' }   # the whole budget was spent before this try
        if ($total - $overall.ElapsedMilliseconds -lt 1) { break }
        if (-not (Test-BusRetryable "$($failure.Exception.Message)")) { break }
    }
    throw $failure
}

# Whether a failed GET is worth one more try (#2591): it timed out ('bus slow (...)') or the connection closed under
# it. A refusal, a failed proof, an HTTP error or a bad answer is not: trying again would only fail the same way.
function Test-BusRetryable([string] $Message) {
    if ($Message -like 'bus slow (*') { return $true }
    return ($Message -match '^bus (proof|call) failed \(the connection (was closed|did not stay open after the proof)\)$')
}

# The reason for a socket failure that isn't one of our own 'BUSIO:' texts, from the exception and its inner ones:
# 'timeout' for a socket read or write that timed out, else a fixed text (never the exception's own message).
function Get-BusSocketReason([Exception] $Exception) {
    $e = $Exception
    while ($e) {
        if ($e -is [Net.Sockets.SocketException]) {
            switch ($e.SocketErrorCode) {
                'TimedOut' { return 'timeout' }
                'ConnectionRefused' { return 'the connection was refused' }
                'ConnectionReset' { return 'the connection was closed' }
                'ConnectionAborted' { return 'the connection was closed' }
            }
        }
        $e = $e.InnerException
    }
    return 'no answer in time, or the connection failed'
}

# One attempt of Invoke-BusKeyed on one loopback address (see there): connect, proof, then the keyed call, all on
# the one connection. 'bus proof failed (...)' and 'bus slow (proof: ...)' mean no key byte was written; once the key
# request's first byte may have gone out, every failure is 'bus call failed (...)' or 'bus slow (call: ...)'. A
# connect that doesn't finish in time is 'bus proof failed (no answer)', not 'bus slow': on loopback a listening
# bus takes the connection at once however busy it is, so a hung connect means nothing usable is listening.
function Invoke-BusKeyedOnce([Net.IPAddress] $addr, [Diagnostics.Stopwatch] $clock, [string] $secret, [string] $HostName, [int] $Port,
    [string] $Key, [string] $Method, [string] $Path, $Body, [string] $Project, [int] $TimeoutMs, [int] $MaxBytes) {
    $nonce = New-BusNonce
    $hostHeader = if ($HostName -eq '::1') { "[::1]:$Port" } else { "${HostName}:$Port" }
    $client = $null
    $phase = 'proof'
    try {
        try {
            $client = New-Object Net.Sockets.TcpClient ($addr.AddressFamily)
            $client.NoDelay = $true
            $iar = $client.BeginConnect($addr, $Port, $null, $null)
            if (-not $iar.AsyncWaitHandle.WaitOne([Math]::Max(1, $TimeoutMs - [int]$clock.ElapsedMilliseconds))) { throw 'BUSIO:no answer' }
            $client.EndConnect($iar)
            if (-not [Net.IPAddress]::IsLoopback($client.Client.RemoteEndPoint.Address)) { throw 'BUSIO:the peer is not loopback' }
            $stream = $client.GetStream()
            $stream.WriteTimeout = $TimeoutMs
            $req = "GET /api/bus-proof?nonce=$nonce HTTP/1.1`r`nHost: $hostHeader`r`nAccept: application/json`r`nConnection: keep-alive`r`n`r`n"
            $bytes = [Text.Encoding]::ASCII.GetBytes($req)
            $stream.Write($bytes, 0, $bytes.Length)
            $proofAnswer = Read-BusHttpResponse $stream $clock $TimeoutMs ([Math]::Min($MaxBytes, 65536))
            if ($proofAnswer.Status -ne 200) { throw 'BUSIO:the proof answer was not HTTP 200' }
            if ($proofAnswer.Version -ne '1.1' -or "$($proofAnswer.Headers['connection'])" -match '(?i)close') { throw 'BUSIO:the connection cannot be kept for the call' }
            try { $parsed = $proofAnswer.Body | ConvertFrom-Json -ErrorAction Stop } catch { throw 'BUSIO:the proof answer is not JSON' }
            if (-not (Test-BusProofAnswer $parsed $nonce $secret)) { throw 'BUSIO:the answer did not verify' }
            # The peer must still be there, with nothing unsolicited waiting: a closed or chatty socket is not the
            # one that proved itself a moment ago.
            if ($client.Client.Poll(0, [Net.Sockets.SelectMode]::SelectRead) -or $client.Client.Available -gt 0) { throw 'BUSIO:the connection did not stay open after the proof' }
            $payload = $null
            $hdr = "$Method /api/$Path HTTP/1.1`r`nHost: $hostHeader`r`nX-Dev-Key: $Key`r`nX-Dev-Project: $Project`r`nAccept: application/json`r`nConnection: close`r`n"
            if ($null -ne $Body) {
                $payload = [Text.Encoding]::UTF8.GetBytes($Body)
                $hdr += "Content-Type: application/json`r`nContent-Length: $($payload.Length)`r`n"
            }
            $out = [Text.Encoding]::ASCII.GetBytes($hdr + "`r`n")
            # From here a key byte may be on the wire: every failure below is a call failure, never a proof failure.
            $phase = 'call'
            $stream.Write($out, 0, $out.Length)
            if ($payload) { $stream.Write($payload, 0, $payload.Length) }
            $stream.Flush()
            $answer = Read-BusHttpResponse $stream $clock $TimeoutMs $MaxBytes
        } catch {
            $m = "$($_.Exception.Message)"
            if ($m -like 'bus *' -or $m -like 'no bus *') { throw }
            $why = if ($m -like 'BUSIO:*') { $m.Substring(6) } else { Get-BusSocketReason $_.Exception }
            if ($why -eq 'timed out' -or $why -eq 'timeout') { throw "bus slow (${phase}: timed out)" }
            if ($phase -eq 'proof') { throw "bus proof failed ($why)" }
            throw "bus call failed ($why)"
        }
    } finally { if ($client) { $client.Close() } }
    if ($answer.Status -lt 200 -or $answer.Status -gt 299) { throw "bus answered HTTP $($answer.Status)" }
    if (-not $answer.Body.Trim()) { return $null }
    try { return ($answer.Body | ConvertFrom-Json -ErrorAction Stop) } catch { throw 'bus call failed (the answer is not JSON)' }
}

# The seat's bus key, found as the Synapse client does (app/client/index.js): the variable the registry binds for the
# project (projects.json: the seat base's roster keyEnv, else the project's, else SYNAPSE_KEY_MAILCRANE), taken from the
# environment, else from the KEY=value lines of <home>/.env. An environment value wins over the file. The value is only
# returned to the caller's header: never printed, logged or stored. $null when there is none.
function Get-BusKey([string] $SynapseHome, [string] $Seat) {
    $name = 'SYNAPSE_KEY_MAILCRANE'
    try {
        $reg = Get-Content -Raw -LiteralPath (Join-Path $SynapseHome 'projects.json') -ErrorAction Stop | ConvertFrom-Json
        $proj = $reg.projects.mailcrane
        $cand = $null
        if ($proj) {
            $baseDev = ($Seat -split '\.')[0]
            $own = $proj.roster.$baseDev
            $cand = if ($own -and "$($own.keyEnv)") { "$($own.keyEnv)" } else { "$($proj.keyEnv)" }
        }
        if ($cand -cmatch '^[A-Z_][A-Z0-9_]*$') { $name = $cand }
    } catch { }
    $fromEnv = [Environment]::GetEnvironmentVariable($name)
    if ($fromEnv -and $fromEnv.Trim()) { return $fromEnv.Trim() }
    try { $text = Get-Content -Raw -LiteralPath (Join-Path $SynapseHome '.env') -ErrorAction Stop } catch { return $null }
    $found = $null
    foreach ($raw in ("$text" -split '\r?\n')) {
        $line = $raw.Trim().TrimStart([char]0xFEFF).Trim()
        if (-not $line -or $line.StartsWith('#')) { continue }
        $m = [regex]::Match($line, '^(?:export\s+)?([A-Za-z_][A-Za-z0-9_]*)\s*=\s*(.*)$')
        if (-not $m.Success -or $m.Groups[1].Value -cne $name) { continue }
        $v = $m.Groups[2].Value.Trim()
        if ($v.Length -ge 2 -and (($v.StartsWith('"') -and $v.EndsWith('"')) -or ($v.StartsWith("'") -and $v.EndsWith("'")))) { $v = $v.Substring(1, $v.Length - 2) }
        if ($null -eq $found) { $found = $v }   # the first line wins, as the client sets a variable only while it is unset
    }
    if ($found) { return $found }
    return $null
}

# One call to the bus: $Method GET/POST/PATCH, $Path under /api (`tasks`, `tasks/task-5`), $Body an object or $null.
# Returns the parsed answer; throws (with no key in the message) when the bus can't be proved or answers an error.
# Proof and call share one connection (Invoke-BusKeyed, #2169). $TimeoutMs bounds each attempt; by default 20 s for a
# GET (a busy bus can take 10 s to answer, #2591) and 5 s for a write, which is never retried, so a stalled bus
# holds a caller's writes no longer than before. -Retry gives a GET one more try after a timeout or a lost connection.
function Invoke-Bus([string] $Method, [string] $Path, $Body = $null, [string] $Seat = 'mailbot.lead', [int] $TimeoutMs = 0, [switch] $Retry) {
    if ($TimeoutMs -le 0) { $TimeoutMs = if ($Method -ceq 'GET') { 20000 } else { 5000 } }
    $synapseHome = if ($env:SYNAPSE_HOME) { $env:SYNAPSE_HOME } else { Join-Path $env:USERPROFILE '.synapse' }
    $port = 4560; $hostName = '127.0.0.1'
    try {
        $c = Get-Content -Raw -LiteralPath (Join-Path $synapseHome 'synapse.config.json') | ConvertFrom-Json
        if ($c.server.port) { $port = [int]$c.server.port }
        if ($c.server.host) { $hostName = "$($c.server.host)" }
    } catch { }
    # The key goes in a header over plain http: only to this machine.
    if ($hostName -notin '127.0.0.1', 'localhost', '::1') { throw 'bus host is not loopback' }
    $key = Get-BusKey $synapseHome $Seat
    if (-not $key) { throw 'no bus key' }
    $json = if ($null -ne $Body) { $Body | ConvertTo-Json -Depth 6 -Compress } else { $null }
    return Invoke-BusKeyed $synapseHome $hostName $port $key $Method $Path $json 'mailcrane' -TimeoutMs $TimeoutMs -Retry:$Retry
}
