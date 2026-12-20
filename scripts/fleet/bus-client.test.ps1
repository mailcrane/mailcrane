<#
.SYNOPSIS
Tests bus-client.ps1's Invoke-BusKeyed and Invoke-Bus (#2169): the key is written only to the connection that just
proved the bus, never to a process that took the port after it.

.DESCRIPTION
A fake bus on a free loopback port, a raw TcpListener in a runspace, records every request with the id of the
connection it came in on. Cases: the honest bus keeps the connection (the key is seen once, after the proof, on the
same connection); a bus that drops the connection after the proof while an "attacker" listener takes the port (the
attacker's bytes hold no key); a wrong proof, a missing bus-secret, a non-loopback host, no Content-Length, a chunked
answer, a negative or huge Content-Length, HTTP/1.0, Connection: close, a proof over the cap, a stall, a key with
CR/LF: each fails closed with no key sent and none in the message. Also: a proof split across reads with header
names in lower case, a keyed answer that is not JSON, an HTTP error, a keyed answer over the cap, the nonce fresh
on every call, and Invoke-Bus's GET/POST/PATCH results. A timeout is 'bus slow (...)', a refusal is not; with
-Retry a GET that timed out or lost its connection is tried once more and a POST or PATCH never is (#2591). The key
is the test's own fake literal.

.EXAMPLE
scripts/fleet/bus-client.test.ps1
Prints "ok" and exits 0, or the failed checks and exits 1.
#>
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'bus-client.ps1')
$failed = 0
function Check([bool] $Ok, [string] $What) {
    if (-not $Ok) { Write-Host "FAIL: $What" -ForegroundColor Red; $script:failed++ }
}
$dir = Join-Path ([IO.Path]::GetTempPath()) "bus-client-test-$PID"
New-Item -ItemType Directory -Force (Join-Path $dir 'data') | Out-Null
$fakeKey = 'fake-test-key-' + [guid]::NewGuid().ToString('N')
$secret = ([guid]::NewGuid().ToString('N') + [guid]::NewGuid().ToString('N')).ToLowerInvariant()
[IO.File]::WriteAllText((Join-Path $dir 'data\bus-secret'), $secret, (New-Object Text.UTF8Encoding($false)))

function Get-FreePort {
    $l = New-Object Net.Sockets.TcpListener ([Net.IPAddress]::Loopback), 0
    $l.Start(); $p = $l.LocalEndpoint.Port; $l.Stop(); return $p
}

# The fake bus. $Mode picks the behaviour; every request it reads is logged as "<conn>|<raw text>". The "drop"
# mode answers the proof, closes the connection, frees the port and starts an attacker listener on it that logs
# everything it is sent. It runs in a runspace and stops when $State.stop is set.
$serverScript = {
    param($Port, $Mode, $Secret, $State, $Bind)
    function Read-Req($st) {
        $buf = New-Object Collections.Generic.List[byte]; $one = New-Object byte[] 1
        while ($true) {
            $n = $st.Read($one, 0, 1); if ($n -lt 1) { return $null }
            $buf.Add($one[0]); $c = $buf.Count
            if ($c -ge 4 -and $buf[$c-4] -eq 13 -and $buf[$c-3] -eq 10 -and $buf[$c-2] -eq 13 -and $buf[$c-1] -eq 10) { break }
        }
        $head = [Text.Encoding]::ASCII.GetString($buf.ToArray()); $body = ''
        $m = [regex]::Match($head, '(?im)^content-length:\s*(\d+)')
        if ($m.Success) {
            $len = [int]$m.Groups[1].Value; $b = New-Object byte[] $len; $got = 0
            while ($got -lt $len) { $n = $st.Read($b, $got, $len - $got); if ($n -lt 1) { break }; $got += $n }
            $body = [Text.Encoding]::UTF8.GetString($b, 0, $got)
        }
        return @{ Head = $head; Body = $body }
    }
    function Send($st, [string] $text) { $b = [Text.Encoding]::ASCII.GetBytes($text); $st.Write($b, 0, $b.Length); $st.Flush() }
    function Reply($st, [string] $json, [string] $extra = '', [string] $ver = '1.1', [bool] $withLen = $true) {
        $b = [Text.Encoding]::UTF8.GetBytes($json)
        $h = "HTTP/$ver 200 OK`r`nContent-Type: application/json`r`n$extra"
        if ($withLen) { $h += "Content-Length: $($b.Length)`r`n" }
        Send $st ($h + "`r`n")
        $st.Write($b, 0, $b.Length); $st.Flush()
    }
    function Proof-Json([string] $nonce, [bool] $bad) {
        $h = New-Object Security.Cryptography.HMACSHA256 (, [Text.Encoding]::UTF8.GetBytes($Secret))
        $p = ([BitConverter]::ToString($h.ComputeHash([Text.Encoding]::UTF8.GetBytes("synapse-bus-proof-v1`n$nonce`n42`ninst1"))) -replace '-', '').ToLowerInvariant()
        if ($bad) { $p = '0' * 64 }
        return "{`"proof`":`"$p`",`"pid`":42,`"instance`":`"inst1`"}"
    }
    $l = New-Object Net.Sockets.TcpListener ([Net.IPAddress]::Parse($Bind)), $Port
    $l.Start()
    $connId = 0
    try {
        while (-not $State.stop) {
            $t = $l.AcceptTcpClientAsync()
            while (-not $t.Wait(50)) { if ($State.stop) { return } }
            $cl = $t.Result; $connId++; $id = $connId
            $st = $cl.GetStream(); $st.ReadTimeout = 4000
            try {
                while ($true) {
                    $rq = Read-Req $st
                    if (-not $rq) { break }
                    [void]$State.log.Add("$id|$($rq.Head)$($rq.Body)")
                    $line = ($rq.Head -split "`r`n")[0]
                    if ($line -match '^GET /api/bus-proof\?nonce=([0-9a-f]+) ') {
                        $nonce = $Matches[1]; $State.nonces.Add($nonce) | Out-Null
                        switch ($Mode) {
                            'badproof'   { Reply $st (Proof-Json $nonce $true) }
                            'nolength'   { Reply $st (Proof-Json $nonce $false) '' '1.1' $false; $cl.Close() }
                            'chunked'    { $j = Proof-Json $nonce $false; Send $st "HTTP/1.1 200 OK`r`nTransfer-Encoding: chunked`r`n`r`n$('{0:x}' -f $j.Length)`r`n$j`r`n0`r`n`r`n" }
                            'negative'   { Send $st "HTTP/1.1 200 OK`r`nContent-Length: -5`r`n`r`n" }
                            'huge'       { Send $st "HTTP/1.1 200 OK`r`nContent-Length: 99999999999`r`n`r`n" }
                            'overcap'    { Send $st "HTTP/1.1 200 OK`r`nContent-Length: 70000`r`n`r`n"; $st.Write((New-Object byte[] 70000), 0, 70000) }
                            'http10'     { Reply $st (Proof-Json $nonce $false) '' '1.0' }
                            'closehdr'   { Reply $st (Proof-Json $nonce $false) "Connection: close`r`n" }
                            'notjson'    { Reply $st 'not json at all' }
                            'stall'      { Start-Sleep -Seconds 6 }
                            'slowproof'  { Start-Sleep -Milliseconds 1000 }
                            'stallonce'  { $State.hits++; if ($State.hits -eq 1) { Start-Sleep -Milliseconds 1200 } else { Reply $st (Proof-Json $nonce $false) } }
                            'split'      {
                                $j = Proof-Json $nonce $false; $b = [Text.Encoding]::UTF8.GetBytes($j)
                                $all = [Text.Encoding]::ASCII.GetBytes("HTTP/1.1 200 OK`r`ncontent-type: application/json`r`ncontent-length: $($b.Length)`r`n`r`n") + $b
                                for ($i = 0; $i -lt $all.Length; $i += 7) { $n = [Math]::Min(7, $all.Length - $i); $st.Write($all, $i, $n); $st.Flush(); Start-Sleep -Milliseconds 5 }
                            }
                            'drop'       {
                                Reply $st (Proof-Json $nonce $false)
                                $cl.Close(); $l.Stop()
                                $a = New-Object Net.Sockets.TcpListener ([Net.IPAddress]::Loopback), $Port
                                $a.Start()
                                $end = [DateTime]::UtcNow.AddSeconds(3)
                                while ([DateTime]::UtcNow -lt $end -and -not $State.stop) {
                                    $at = $a.AcceptTcpClientAsync()
                                    if (-not $at.Wait(100)) { continue }
                                    $ac = $at.Result; $ast = $ac.GetStream(); $ast.ReadTimeout = 500
                                    $raw = New-Object Collections.Generic.List[byte]; $bb = New-Object byte[] 4096
                                    try { while ($true) { $n = $ast.Read($bb, 0, 4096); if ($n -lt 1) { break }; for ($k = 0; $k -lt $n; $k++) { $raw.Add($bb[$k]) } } } catch { }
                                    [void]$State.attacker.Add([Text.Encoding]::ASCII.GetString($raw.ToArray()))
                                    $ac.Close()
                                }
                                $a.Stop(); return
                            }
                            default      { Reply $st (Proof-Json $nonce $false) }
                        }
                        if ($Mode -in 'nolength', 'stall', 'slowproof') { break }
                        if ($Mode -eq 'stallonce' -and $State.hits -eq 1) { break }
                    } else {
                        $keyed = $rq.Head -match '(?im)^x-dev-key:'
                        $State.keyed.Add("$id") | Out-Null
                        switch ($Mode) {
                            'stallkeyed'   { Start-Sleep -Seconds 6 }
                            'stallkeyedonce' { if ($State.keyed.Count -eq 1) { Start-Sleep -Milliseconds 1200; break } else { Reply $st ('{"ok":true,"line":' + (ConvertTo-Json $line) + '}') } }
                            'closekeyed'   { $cl.Close() }
                            'notjsonkeyed' { Reply $st 'plain text' }
                            'bigkeyed'     { Reply $st ('{"x":"' + ('a' * 3000) + '"}') }
                            'http500'      { $b = [Text.Encoding]::UTF8.GetBytes('{}'); Send $st "HTTP/1.1 500 Oops`r`nContent-Length: 2`r`n`r`n{}" }
                            default        { Reply $st ('{"ok":true,"line":' + (ConvertTo-Json $line) + ',"body":' + (ConvertTo-Json $rq.Body) + '}') }
                        }
                    }
                    if ($rq.Head -match '(?im)^connection:\s*close') { break }
                }
            } catch { } finally { try { $cl.Close() } catch { } }
        }
    } finally { try { $l.Stop() } catch { } }
}
$modeOf = @{ notjsonkeyed = 'ok'; bigkeyed = 'ok'; http500 = 'ok' }

# Runs $Call against a fake bus in $Mode. Returns the result, the error message, and the fake's logs.
function Invoke-Case([string] $Mode, [scriptblock] $Call, [int] $Port = (Get-FreePort), [string] $Bind = '127.0.0.1') {
    $state = [hashtable]::Synchronized(@{ stop = $false; hits = 0
        log = [Collections.ArrayList]::Synchronized((New-Object Collections.ArrayList))
        attacker = [Collections.ArrayList]::Synchronized((New-Object Collections.ArrayList))
        nonces = [Collections.ArrayList]::Synchronized((New-Object Collections.ArrayList))
        keyed = [Collections.ArrayList]::Synchronized((New-Object Collections.ArrayList)) })
    $ps = [powershell]::Create().AddScript($serverScript).AddArgument($Port).AddArgument($Mode).AddArgument($secret).AddArgument($state).AddArgument($Bind)
    $async = $ps.BeginInvoke()
    $up = $false
    for ($i = 0; $i -lt 100 -and -not $up; $i++) {
        try { $t = New-Object Net.Sockets.TcpClient; $t.Connect($Bind, $Port); $t.Close(); $up = $true } catch { Start-Sleep -Milliseconds 50 }
    }
    # The probe above is itself a connection: let the fake finish with it and clear its log.
    Start-Sleep -Milliseconds 150
    $state.log.Clear(); $state.nonces.Clear(); $state.keyed.Clear(); $state.hits = 0
    $r = $null; $err = ''
    try { $r = & $Call $Port } catch { $err = "$($_.Exception.Message)" }
    Start-Sleep -Milliseconds 200
    $state.stop = $true
    [void]$async.AsyncWaitHandle.WaitOne(8000)
    $ps.Dispose()
    return @{ Result = $r; Error = $err; State = $state; Log = @($state.log); Attacker = @($state.attacker) }
}
function Call-Keyed($Port, [string] $Method = 'GET', [string] $Path = 'tasks', $Body = $null, [int] $TimeoutMs = 5000, [int] $MaxBytes = 4194304, [string] $Key = $fakeKey, [switch] $Retry) {
    return Invoke-BusKeyed $dir '127.0.0.1' $Port $Key $Method $Path $Body 'mailcrane' $TimeoutMs $MaxBytes -Retry:$Retry
}
# Runs $Call and records its elapsed milliseconds in $script:caseMs.
function Timed([scriptblock] $Call) { $sw = [Diagnostics.Stopwatch]::StartNew(); try { & $Call } finally { $script:caseMs = [int]$sw.Elapsed.TotalMilliseconds } }
function Has-Key($Text) { return ("$Text").Contains($fakeKey) }
function Keyed-Reqs($c) { return @($c.Log | Where-Object { $_ -match '(?im)x-dev-key:' }) }

try {
    # 1. The honest bus that keeps the connection: the call returns the parsed JSON, the key is seen once, on the
    #    connection that gave the proof, after it.
    $c = Invoke-Case 'honest' { param($p) Call-Keyed $p 'GET' 'tasks?x=1' }
    Check ($c.Error -eq '' -and $c.Result.ok -eq $true -and $c.Result.line -eq 'GET /api/tasks?x=1 HTTP/1.1') "an honest bus answers the keyed call (error '$($c.Error)')"
    $conns = @($c.Log | ForEach-Object { ($_ -split '\|')[0] })
    Check ($c.Log.Count -eq 2 -and $conns[0] -eq $conns[1] -and $c.Log[0] -match 'GET /api/bus-proof\?nonce=' -and $c.Log[0] -notmatch '(?i)x-dev-key') 'the proof comes first, without the key, and the call is on the same connection'
    Check ((Keyed-Reqs $c).Count -eq 1 -and $c.Log[1] -match "X-Dev-Key: $([regex]::Escape($fakeKey))" -and $c.Log[1] -match 'X-Dev-Project: mailcrane') 'the key was seen exactly once, in the second request'
    Check ($c.Log[1] -notmatch '(?i)content-length|content-type') 'a GET carries no body headers'
    Check ($c.Log[0] -match 'Connection: keep-alive') 'the proof asks to keep the connection'

    # 2. POST and PATCH with a body.
    $c = Invoke-Case 'honest' { param($p) Call-Keyed $p 'POST' 'tasks' '{"a":"b"}' }
    Check ($c.Result.body -eq '{"a":"b"}' -and $c.Log[1] -match 'Content-Type: application/json' -and $c.Log[1] -match 'Content-Length: 9') "a POST carries its JSON body (got '$($c.Result.body)', '$($c.Error)')"
    $c = Invoke-Case 'honest' { param($p) Call-Keyed $p 'PATCH' 'tasks/task-5' '{"status":"done"}' }
    Check ($c.Result.line -eq 'PATCH /api/tasks/task-5 HTTP/1.1' -and $c.Result.body -eq '{"status":"done"}') "a PATCH reaches its path with its body (got '$($c.Result.line)')"

    # 3. The listener is swapped between the proof and the call: the attacker gets nothing, and the message holds no key.
    $c = Invoke-Case 'drop' { param($p) Call-Keyed $p 'GET' 'tasks' }
    Check ($c.Error -match '^bus (proof|call) failed' -and -not (Has-Key $c.Error)) "a connection closed after the proof fails closed (got '$($c.Error)')"
    Check ($c.Attacker.Count -eq 0 -or -not (Has-Key ($c.Attacker -join ''))) 'the attacker that took the port received no key'
    Check (-not (Has-Key ($c.Attacker -join '')) -and -not (($c.Attacker -join '') -match '(?i)x-dev-key')) 'the attacker received no X-Dev-Key header at all'
    Check (@($c.Log | Where-Object { Has-Key $_ }).Count -eq 0) 'the bus itself never saw the key either'

    # 4. Failures before any key: each sends none and says nothing of it.
    $failCases = @(
        @{ Mode = 'badproof'; Why = 'did not verify'; Name = 'a wrong proof (HMAC mismatch)' }
        @{ Mode = 'nolength'; Why = 'Content-Length'; Name = 'an answer with no Content-Length' }
        @{ Mode = 'chunked'; Why = 'chunked'; Name = 'a chunked answer' }
        @{ Mode = 'negative'; Why = 'Content-Length'; Name = 'a negative Content-Length' }
        @{ Mode = 'huge'; Why = 'size cap|Content-Length'; Name = 'a huge Content-Length' }
        @{ Mode = 'overcap'; Why = 'size cap'; Name = 'a proof over the cap' }
        @{ Mode = 'http10'; Why = 'cannot be kept'; Name = 'an HTTP/1.0 answer' }
        @{ Mode = 'closehdr'; Why = 'cannot be kept'; Name = 'Connection: close on the proof' }
        @{ Mode = 'notjson'; Why = 'not JSON'; Name = 'a proof that is not JSON' }
    )
    foreach ($f in $failCases) {
        $c = Invoke-Case $f.Mode { param($p) Call-Keyed $p 'GET' 'tasks' }
        Check ($c.Error -match '^bus proof failed' -and $c.Error -match $f.Why -and -not (Has-Key $c.Error)) "$($f.Name) fails closed (got '$($c.Error)')"
        Check (@($c.Log | Where-Object { Has-Key $_ }).Count -eq 0 -and $c.State.keyed.Count -eq 0) "$($f.Name): no key is sent"
    }
    # A stall: the answer never comes, the call ends at its limit (shortened here from 5 s), no key sent.
    $c = Invoke-Case 'stall' { param($p) $sw = [Diagnostics.Stopwatch]::StartNew(); try { Call-Keyed $p 'GET' 'tasks' -TimeoutMs 700 } finally { $script:stallMs = [int]$sw.Elapsed.TotalMilliseconds } }
    Check ($c.Error -eq 'bus slow (proof: timed out)' -and $script:stallMs -lt 3000 -and @($c.Log | Where-Object { Has-Key $_ }).Count -eq 0) "a stalled bus times out as 'bus slow' with no key sent (got '$($c.Error)', $($script:stallMs) ms)"

    # 5. A proof split over many reads, with lower-case header names, still verifies.
    $c = Invoke-Case 'split' { param($p) Call-Keyed $p 'GET' 'tasks' }
    Check ($c.Error -eq '' -and $c.Result.ok -eq $true) "a proof split across reads verifies (got '$($c.Error)')"

    # 6. Failures after the proof: the keyed answer's problems are errors, with no key in them.
    $c = Invoke-Case 'notjsonkeyed' { param($p) Call-Keyed $p }
    Check ($c.Error -match 'not JSON' -and -not (Has-Key $c.Error)) "a keyed answer that is not JSON throws (got '$($c.Error)')"
    $c = Invoke-Case 'http500' { param($p) Call-Keyed $p }
    Check ($c.Error -eq 'bus answered HTTP 500') "an HTTP error throws its code (got '$($c.Error)')"
    $c = Invoke-Case 'bigkeyed' { param($p) Call-Keyed $p 'GET' 'tasks' $null 5000 1000 }
    Check ($c.Error -match '^bus call failed' -and $c.Error -match 'size cap' -and -not (Has-Key $c.Error)) "a keyed answer over the cap throws (got '$($c.Error)')"

    # 6b. After the key request is written, a stall or a close is the call's failure, never a proof failure.
    $c = Invoke-Case 'stallkeyed' { param($p) Call-Keyed $p 'GET' 'tasks' $null 700 }
    Check ($c.Error -eq 'bus slow (call: timed out)' -and -not (Has-Key $c.Error)) "a bus that takes the call and stalls is 'bus slow (call: ...)' (got '$($c.Error)')"
    Check ((Keyed-Reqs $c).Count -eq 1) 'that stalled call did put the key on the wire once, to the proven connection'
    $c = Invoke-Case 'closekeyed' { param($p) Call-Keyed $p }
    Check ($c.Error -match '^bus call failed' -and $c.Error -notmatch 'proof' -and -not (Has-Key $c.Error)) "a close after the key request is 'bus call failed' (got '$($c.Error)')"

    # 6c. localhost: ::1 first, then 127.0.0.1; the proof is needed on whichever answers. ::1 is skipped if this host has no IPv6 loopback.
    $c = Invoke-Case 'honest' { param($p) Invoke-BusKeyed $dir 'localhost' $p $fakeKey 'GET' 'tasks' } (Get-FreePort)
    Check ($c.Error -eq '' -and $c.Result.ok -eq $true -and (Keyed-Reqs $c).Count -eq 1) "localhost falls back to 127.0.0.1 when nothing listens on ::1 (got '$($c.Error)')"
    $c = Invoke-Case 'badproof' { param($p) Invoke-BusKeyed $dir 'localhost' $p $fakeKey 'GET' 'tasks' } (Get-FreePort)
    Check ($c.Error -match '^bus proof failed' -and @($c.Log | Where-Object { Has-Key $_ }).Count -eq 0) 'localhost with a wrong proof still sends no key'
    $v6 = $false
    try { $t6 = New-Object Net.Sockets.TcpListener ([Net.IPAddress]::IPv6Loopback), 0; $t6.Start(); $t6.Stop(); $v6 = $true } catch { }
    if ($v6) {
        $c = Invoke-Case 'honest' { param($p) Invoke-BusKeyed $dir 'localhost' $p $fakeKey 'GET' 'tasks' } (Get-FreePort) '::1'
        Check ($c.Error -eq '' -and $c.Result.ok -eq $true -and (Keyed-Reqs $c).Count -eq 1) "localhost reaches a bus that listens on ::1 only (got '$($c.Error)')"
        $c = Invoke-Case 'honest' { param($p) Invoke-BusKeyed $dir '::1' $p $fakeKey 'GET' 'tasks' } (Get-FreePort) '::1'
        Check ($c.Error -eq '' -and $c.Result.ok -eq $true) "::1 reaches a bus on ::1 (got '$($c.Error)')"
        $c = Invoke-Case 'honest' { param($p) Invoke-BusKeyed $dir '127.0.0.1' $p $fakeKey 'GET' 'tasks' } (Get-FreePort) '::1'
        Check ($c.Error -match '^bus proof failed' -and $c.Log.Count -eq 0) '127.0.0.1 does not reach a bus that listens on ::1 only'
        # #2591: a bus on ::1 that is slow, with 127.0.0.1 refused, is 'bus slow' (the refusal does not hide it) and is retried.
        $c = Invoke-Case 'slowproof' { param($p) Invoke-BusKeyed $dir 'localhost' $p $fakeKey 'GET' 'tasks' $null 'mailcrane' 700 -Retry } (Get-FreePort) '::1'
        Check ($c.Error -eq 'bus slow (proof: timed out)' -and $c.State.nonces.Count -eq 2) "localhost: a slow ::1 beats 127.0.0.1's refusal, and is retried (got '$($c.Error)', $($c.State.nonces.Count) proofs)"
    } else { Write-Host 'note: no IPv6 loopback here, the ::1 cases are skipped' }
    # 7. Refused before connecting: no secret, a bad secret, a non-loopback host, a key with CR/LF or a space.
    $c = Invoke-Case 'honest' { param($p) Call-Keyed $p 'GET' 'tasks' $null 5000 4194304 "$fakeKey`r`nX-Evil: 1" }
    Check ($c.Error -eq 'bus key is not a token' -and $c.Log.Count -eq 0) "a key with CR/LF is refused before any connection (got '$($c.Error)', $($c.Log.Count) requests)"
    $c = Invoke-Case 'honest' { param($p) Call-Keyed $p 'GET' 'tasks' $null 5000 4194304 "$fakeKey`n" }
    Check ($c.Error -eq 'bus key is not a token' -and $c.Log.Count -eq 0) 'a key ending in a line feed is refused too (no trailing-newline slip)'
    $c = Invoke-Case 'honest' { param($p) Call-Keyed $p 'GET' 'tasks' $null 5000 4194304 "$fakeKey x" }
    Check ($c.Error -eq 'bus key is not a token' -and $c.Log.Count -eq 0) 'a key with a space is refused too'
    $c = Invoke-Case 'honest' { param($p) Invoke-BusKeyed $dir '10.0.0.5' $p $fakeKey 'GET' 'tasks' }
    Check ($c.Error -eq 'bus host is not loopback' -and $c.Log.Count -eq 0) "a non-loopback host is refused (got '$($c.Error)')"
    $c = Invoke-Case 'honest' { param($p) Invoke-BusKeyed $dir '127.0.0.1' $p $fakeKey 'GET' "tasks HTTP/1.1`r`nX-Dev-Key: y" }
    Check ($c.Error -eq 'bus path is not valid' -and $c.Log.Count -eq 0) "a path that could split the request line is refused (got '$($c.Error)')"
    $emptyHome = Join-Path $dir 'nosecret'
    New-Item -ItemType Directory -Force (Join-Path $emptyHome 'data') | Out-Null
    $c = Invoke-Case 'honest' { param($p) Invoke-BusKeyed $emptyHome '127.0.0.1' $p $fakeKey 'GET' 'tasks' }
    Check ($c.Error -eq 'no bus secret' -and $c.Log.Count -eq 0) "a missing bus-secret fails closed with no connection (got '$($c.Error)')"
    [IO.File]::WriteAllText((Join-Path $emptyHome 'data\bus-secret'), 'not-hex', (New-Object Text.UTF8Encoding($false)))
    $c = Invoke-Case 'honest' { param($p) Invoke-BusKeyed $emptyHome '127.0.0.1' $p $fakeKey 'GET' 'tasks' }
    Check ($c.Error -eq 'no bus secret' -and $c.Log.Count -eq 0) 'a bus-secret that is not 64 hex characters fails closed too'
    # Nothing listening: a refusal to connect is a failed proof, with no key in it.
    $dead = Get-FreePort
    try { Invoke-BusKeyed $dir '127.0.0.1' $dead $fakeKey 'GET' 'tasks' | Out-Null; $err = '' } catch { $err = "$($_.Exception.Message)" }
    Check ($err -match '^bus proof failed' -and $err -notmatch 'slow' -and -not (Has-Key $err)) "no listener: bus proof failed, not bus slow (got '$err')"

    # 7b. Retry (#2591): a GET that timed out or lost its connection gets one more try, from the proof, on a fresh
    #     connection with a fresh clock; a POST or PATCH never does, nor a refusal or a failed proof.
    $c = Invoke-Case 'stallonce' { param($p) Call-Keyed $p 'GET' 'tasks' $null 1000 -Retry }
    Check ($c.Error -eq '' -and $c.Result.ok -eq $true -and $c.State.nonces.Count -eq 2 -and (Keyed-Reqs $c).Count -eq 1) "a GET whose proof timed out once succeeds on the retry, one result (got '$($c.Error)', $($c.State.nonces.Count) proofs, $((Keyed-Reqs $c).Count) keyed)"
    $c = Invoke-Case 'stallkeyedonce' { param($p) Call-Keyed $p 'GET' 'tasks' $null 1000 -Retry }
    Check ($c.Error -eq '' -and $c.Result.ok -eq $true -and $c.State.nonces.Count -eq 2 -and (Keyed-Reqs $c).Count -eq 2) "a GET whose answer timed out once succeeds on the retry with a fresh proof (got '$($c.Error)', $($c.State.nonces.Count) proofs, $((Keyed-Reqs $c).Count) keyed)"
    $c = Invoke-Case 'stallkeyedonce' { param($p) Call-Keyed $p 'GET' 'tasks' $null 1000 }
    Check ($c.Error -eq 'bus slow (call: timed out)' -and (Keyed-Reqs $c).Count -eq 1) "without -Retry a GET is not retried (got '$($c.Error)', $((Keyed-Reqs $c).Count) keyed)"
    foreach ($m in 'POST', 'PATCH') {
        $c = Invoke-Case 'stallkeyedonce' { param($p) Call-Keyed $p $m 'tasks' '{"a":1}' 1000 -Retry }
        Check ($c.Error -eq 'bus slow (call: timed out)' -and (Keyed-Reqs $c).Count -eq 1 -and $c.State.nonces.Count -eq 1) "a $m that timed out is never retried, even with -Retry (got '$($c.Error)', $((Keyed-Reqs $c).Count) keyed)"
        $c = Invoke-Case 'closekeyed' { param($p) Call-Keyed $p $m 'tasks' '{"a":1}' 1000 -Retry }
        Check ($c.Error -match '^bus call failed \(the connection was closed\)' -and (Keyed-Reqs $c).Count -eq 1) "a $m whose connection closed is never retried (got '$($c.Error)', $((Keyed-Reqs $c).Count) keyed)"
    }
    $c = Invoke-Case 'closekeyed' { param($p) Call-Keyed $p 'GET' 'tasks' $null 1000 -Retry }
    Check ($c.Error -match '^bus call failed \(the connection was closed\)' -and (Keyed-Reqs $c).Count -eq 2) "a GET whose connection closed is tried once more, and only once (got '$($c.Error)', $((Keyed-Reqs $c).Count) keyed)"
    $c = Invoke-Case 'slowproof' { param($p) Timed { Call-Keyed $p 'GET' 'tasks' $null 700 -Retry } }
    Check ($c.Error -eq 'bus slow (proof: timed out)' -and $c.State.nonces.Count -eq 2 -and $script:caseMs -lt (2 * 700 + 1000) -and (Keyed-Reqs $c).Count -eq 0) "a bus that never answers ends within two limits as 'bus slow', no key sent (got '$($c.Error)', $($c.State.nonces.Count) proofs, $($script:caseMs) ms)"
    # -TotalMs bounds the whole call: the retry gets only what is left of it.
    $c = Invoke-Case 'slowproof' { param($p) Timed { Invoke-BusKeyed $dir '127.0.0.1' $p $fakeKey 'GET' 'tasks' $null 'mailcrane' 700 -Retry -TotalMs 900 | Out-Null } }
    Check ($c.Error -eq 'bus slow (proof: timed out)' -and $script:caseMs -lt (900 + 700)) "-TotalMs 900 ends the call near 900 ms, not two limits (got '$($c.Error)', $($script:caseMs) ms)"
    $c = Invoke-Case 'badproof' { param($p) Call-Keyed $p 'GET' 'tasks' $null 1000 -Retry }
    Check ($c.Error -match '^bus proof failed \(the answer did not verify\)' -and $c.State.nonces.Count -eq 1) "a failed proof is not retried and is not 'bus slow' (got '$($c.Error)', $($c.State.nonces.Count) proofs)"
    try { Invoke-BusKeyed $dir '127.0.0.1' (Get-FreePort) $fakeKey 'GET' 'tasks' $null 'mailcrane' 5000 -Retry | Out-Null; $err = '' } catch { $err = "$($_.Exception.Message)" }
    Check ($err -match '^bus proof failed' -and $err -notmatch 'slow') "a refused connection is not 'bus slow', even with -Retry (got '$err')"
    Check ((Test-BusRetryable 'bus proof failed (the connection was refused)') -eq $false -and (Test-BusRetryable 'bus answered HTTP 500') -eq $false -and (Test-BusRetryable 'bus slow (call: timed out)') -eq $true) 'only a timeout or a lost connection is retryable'

    # 8. The nonce is fresh on every call.
    $c = Invoke-Case 'honest' { param($p) Call-Keyed $p; Call-Keyed $p; Call-Keyed $p }
    $n = @($c.State.nonces)
    Check ($n.Count -eq 3 -and @($n | Select-Object -Unique).Count -eq 3 -and -not (@($n | Where-Object { $_ -notmatch '^[0-9a-f]{64}$' }))) 'every call uses its own 64-hex nonce'

    # 9. Invoke-Bus end to end: a fake synapse home with the key in <home>/.env, a config that points at the fake.
    $port = Get-FreePort
    [IO.File]::WriteAllText((Join-Path $dir 'synapse.config.json'), "{ `"server`": { `"host`": `"127.0.0.1`", `"port`": $port } }", (New-Object Text.UTF8Encoding($false)))
    [IO.File]::WriteAllText((Join-Path $dir '.env'), "SYNAPSE_KEY_MAILCRANE=$fakeKey`n", (New-Object Text.UTF8Encoding($false)))
    $realHome = $env:SYNAPSE_HOME; $realKey = $env:SYNAPSE_KEY_MAILCRANE
    $env:SYNAPSE_HOME = $dir; Remove-Item Env:SYNAPSE_KEY_MAILCRANE -ErrorAction SilentlyContinue
    try {
        $c = Invoke-Case 'honest' { param($p) @((Invoke-Bus 'GET' 'tasks'), (Invoke-Bus 'POST' 'tasks' @{ title = 't' }), (Invoke-Bus 'PATCH' 'tasks/x' @{ status = 'done' })) } $port
        Check ($c.Error -eq '' -and $c.Result[0].line -eq 'GET /api/tasks HTTP/1.1' -and $c.Result[1].body -eq '{"title":"t"}' -and $c.Result[2].line -eq 'PATCH /api/tasks/x HTTP/1.1') "Invoke-Bus returns parsed objects for GET, POST and PATCH (got '$($c.Error)')"
        $c = Invoke-Case 'drop' { param($p) Invoke-Bus 'GET' 'tasks' } (Get-FreePort)
        Check ($c.Error -match '^bus (proof|call) failed' -and -not (Has-Key $c.Error)) 'Invoke-Bus against a bus that drops after the proof fails closed'
        # Invoke-Bus passes its limit and -Retry through: a GET retried once; a POST and a PATCH never, with -Retry or not.
        [IO.File]::WriteAllText((Join-Path $dir 'synapse.config.json'), "{ `"server`": { `"host`": `"127.0.0.1`", `"port`": $port } }", (New-Object Text.UTF8Encoding($false)))
        $c = Invoke-Case 'stallkeyedonce' { param($p) Invoke-Bus 'GET' 'tasks' -TimeoutMs 1000 -Retry } $port
        Check ($c.Error -eq '' -and (Keyed-Reqs $c).Count -eq 2) "Invoke-Bus -Retry retries a slow GET once (got '$($c.Error)', $((Keyed-Reqs $c).Count) keyed)"
        $c = Invoke-Case 'stallkeyedonce' { param($p) Invoke-Bus 'POST' 'message/direct' @{ to = 'x' } -TimeoutMs 1000 -Retry } $port
        Check ($c.Error -eq 'bus slow (call: timed out)' -and (Keyed-Reqs $c).Count -eq 1) "Invoke-Bus never retries a POST (got '$($c.Error)', $((Keyed-Reqs $c).Count) keyed)"
        $c = Invoke-Case 'stallkeyedonce' { param($p) Invoke-Bus 'PATCH' 'tasks/x' @{ status = 'done' } -TimeoutMs 1000 -Retry } $port
        Check ($c.Error -eq 'bus slow (call: timed out)' -and (Keyed-Reqs $c).Count -eq 1) "Invoke-Bus never retries a PATCH (got '$($c.Error)', $((Keyed-Reqs $c).Count) keyed)"
        # A write keeps the old 5 s default (#2591 review): a stalled bus holds a PATCH 5 s, not the 20 s a GET gets.
        $c = Invoke-Case 'stallkeyed' { param($p) Timed { Invoke-Bus 'PATCH' 'tasks/x' @{ status = 'done' } } } $port
        Check ($c.Error -eq 'bus slow (call: timed out)' -and $script:caseMs -ge 4500 -and $script:caseMs -lt 5900) "Invoke-Bus gives a write 5 s by default (got '$($c.Error)', $($script:caseMs) ms)"
    } finally {
        if ($realHome) { $env:SYNAPSE_HOME = $realHome } else { Remove-Item Env:SYNAPSE_HOME -ErrorAction SilentlyContinue }
        if ($realKey) { $env:SYNAPSE_KEY_MAILCRANE = $realKey }
    }
} finally {
    Remove-Item -Recurse -Force $dir -ErrorAction SilentlyContinue
}
if ($failed) { Write-Output "$failed failed"; exit 1 }
Write-Output 'ok'
exit 0
