<#
.SYNOPSIS
The Synapse bus over HTTP for the fleet scripts: proof of bus, the seat's key, one call (wake-gate.ps1, board-tasks.ps1).

.DESCRIPTION
Dot-source it. Invoke-Bus sends a request to the local bus only after the bus proved itself (the process on the port
must answer a fresh nonce with an HMAC under the install's bus secret), so the key is never sent to anything else.
The key (the variable the registry binds, default SYNAPSE_KEY_MAILCRANE, from the environment or <home>/.env) goes
only into the X-Dev-Key header of that call: it is never printed, logged or stored, and an error says "no bus key",
never the value. Loopback hosts only.
#>

# Proof of bus, as shared/bus-proof.cjs proveBus does it: the process on the port must answer a fresh nonce with
# HMAC-SHA256(secret, "synapse-bus-proof-v1\n<nonce>\n<pid>\n<instance>"), the secret being the install's
# <home>/data/bus-secret. No key is sent here.
function Test-BusProof([string] $BaseUrl, [string] $SynapseHome) {
    $file = Get-Item -LiteralPath (Join-Path $SynapseHome 'data\bus-secret') -Force -ErrorAction Stop
    if ($file.PSIsContainer -or ($file.Attributes -band [IO.FileAttributes]::ReparsePoint)) { return $false }
    $secret = (Get-Content -Raw -LiteralPath $file.FullName).Trim()
    if ($secret -notmatch '^[0-9a-f]{64}$') { return $false }
    $bytes = New-Object byte[] 32
    $rng = [Security.Cryptography.RandomNumberGenerator]::Create()
    try { $rng.GetBytes($bytes) } finally { $rng.Dispose() }
    $nonce = ([BitConverter]::ToString($bytes) -replace '-', '').ToLowerInvariant()
    $r = Invoke-RestMethod -Uri "$BaseUrl/api/bus-proof?nonce=$nonce" -TimeoutSec 5 -ErrorAction Stop
    if (-not $r -or "$($r.proof)" -notmatch '^[0-9a-f]{64}$' -or "$($r.pid)" -notmatch '^\d{1,10}$' -or -not "$($r.instance)" -or "$($r.instance)".Length -gt 64) { return $false }
    $h = New-Object Security.Cryptography.HMACSHA256 (, [Text.Encoding]::UTF8.GetBytes($secret))
    try { $want = ([BitConverter]::ToString($h.ComputeHash([Text.Encoding]::UTF8.GetBytes("synapse-bus-proof-v1`n$nonce`n$($r.pid)`n$($r.instance)"))) -replace '-', '').ToLowerInvariant() }
    finally { $h.Dispose() }
    $got = "$($r.proof)"
    $diff = 0
    for ($i = 0; $i -lt 64; $i++) { $diff = $diff -bor ([int][char]$want[$i] -bxor [int][char]$got[$i]) }
    return ($diff -eq 0)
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
function Invoke-Bus([string] $Method, [string] $Path, $Body = $null, [string] $Seat = 'mailbot.lead') {
    $synapseHome = if ($env:SYNAPSE_HOME) { $env:SYNAPSE_HOME } else { Join-Path $env:USERPROFILE '.synapse' }
    $port = 4560; $hostName = '127.0.0.1'
    try {
        $c = Get-Content -Raw -LiteralPath (Join-Path $synapseHome 'synapse.config.json') | ConvertFrom-Json
        if ($c.server.port) { $port = [int]$c.server.port }
        if ($c.server.host) { $hostName = "$($c.server.host)" }
    } catch { }
    # The key goes in a header over plain http: only to this machine.
    if ($hostName -notin '127.0.0.1', 'localhost', '::1') { throw 'bus host is not loopback' }
    if (-not (Test-BusProof "http://${hostName}:$port" $synapseHome)) { throw 'bus proof failed' }
    $key = Get-BusKey $synapseHome $Seat
    if (-not $key) { throw 'no bus key' }
    $headers = @{ 'X-Dev-Key' = $key; 'X-Dev-Project' = 'mailcrane' }
    $args_ = @{ Uri = "http://${hostName}:$port/api/$Path"; Method = $Method; Headers = $headers; TimeoutSec = 5; ErrorAction = 'Stop' }
    if ($null -ne $Body) { $args_.Body = ($Body | ConvertTo-Json -Depth 6 -Compress); $args_.ContentType = 'application/json' }
    return Invoke-RestMethod @args_
}
