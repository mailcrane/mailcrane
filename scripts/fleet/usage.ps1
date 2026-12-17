<#
.SYNOPSIS
Weekly token use per seat and model (#2376): counts only, from the seats' Claude Code transcripts, plus a pacing step.

.DESCRIPTION
Reads <SessionRoot>/*mailcrane*/*.jsonl, one line at a time (a transcript can be 500 MB). The seat is the `mailbot.<seat>`
named in a transcript's first records (as seat-memory.ps1 does), else `unknown`. For each assistant record it adds
message.usage's input, output, cache-creation and cache-read tokens, per seat, model and UTC day, for the week from
-WeekStart (default: the most recent Monday 00:00 UTC; the provider's week may differ). A message logged twice
counts once (by message id). Only numbers from `usage`, `model`, `timestamp` and the seat name are read; no text from a
transcript is printed, so a mail body or a secret in one never reaches the output.

The pacing step needs a budget (-WeeklyBudget, or env MAILCRANE_WEEKLY_TOKEN_BUDGET), f = week total / budget:
f > 0.90 idle; f > 0.80 essential work only; f > 0.60 in days 1-3 of the week slow down; else ok.
With no budget it prints the raw totals and "no budget set: no pacing step".

.PARAMETER Summary
One line for pr-sweep's USAGE row instead of the table.
#>
param(
    [string] $SessionRoot = (Join-Path $HOME '.claude\projects'),
    [double] $WeeklyBudget = 0,
    [string] $WeekStart = '',
    [string] $Now = '',
    [double] $IdleAbove = 0.90,
    [double] $EssentialAbove = 0.80,
    [double] $SlowAbove = 0.60,
    [int] $SlowLastDay = 3,
    [switch] $Summary
)
$ErrorActionPreference = 'Stop'
$inv = [Globalization.CultureInfo]::InvariantCulture
$script:unparsed = 0

# The pacing step for a week total, a budget (0 = none), and the day of the week (1 = the first day).
function Get-PacingStep([double] $Total, [double] $Budget, [int] $Day, [double] $Idle = 0.90, [double] $Essential = 0.80, [double] $Slow = 0.60, [int] $SlowLast = 3) {
    if ($Budget -le 0) { return $null }
    $f = $Total / $Budget
    if ($f -gt $Idle) { return 'idle' }
    if ($f -gt $Essential) { return 'essential work only' }
    if ($f -gt $Slow -and $Day -le $SlowLast) { return 'slow down' }
    return 'ok'
}

# The seat a transcript names in its first records, or 'unknown'.
function Get-TranscriptSeat([IO.StreamReader] $Reader) {
    for ($i = 0; $i -lt 40 -and -not $Reader.EndOfStream; $i++) {
        $m = [regex]::Match($Reader.ReadLine(), '"customTitle":"mailbot\.([a-z0-9]+)"')
        if ($m.Success) { return $m.Groups[1].Value }
    }
    return 'unknown'
}

# Adds one transcript's records within [From, To) to $Sums (key "seat|model|yyyy-MM-dd" -> 4 counts); $Seen holds message ids.
function Add-TranscriptUsage([string] $Path, [datetime] $From, [datetime] $To, [hashtable] $Sums, [hashtable] $Seen) {
    $stream = [IO.File]::Open($Path, 'Open', 'Read', 'ReadWrite')
    try {
        $reader = New-Object IO.StreamReader($stream, [Text.Encoding]::UTF8, $true, 65536, $true)
        $seat = Get-TranscriptSeat $reader
        $null = $stream.Seek(0, 'Begin'); $reader.DiscardBufferedData()
        while ($null -ne ($line = $reader.ReadLine())) {
            if (-not $line.Contains('"usage"')) { continue }
            $t = [regex]::Match($line, '"timestamp":"([^"]+)"')
            if (-not $t.Success) { continue }
            $when = [datetime]::MinValue
            if (-not [datetime]::TryParse($t.Groups[1].Value, $inv, 'AdjustToUniversal,AssumeUniversal', [ref] $when)) { continue }
            if ($when -lt $From -or $when -ge $To) { continue }
            try { $rec = $line.TrimStart([char]0xFEFF) | ConvertFrom-Json } catch { $script:unparsed++; continue }
            $msg = $rec.message
            if (-not $msg -or -not $msg.usage -or -not $msg.model) { continue }
            $model = "$($msg.model)"
            if ($model -notmatch '^[A-Za-z0-9._:\[\]-]{1,60}$') { $model = 'other' }
            $n = foreach ($f in 'input_tokens', 'output_tokens', 'cache_creation_input_tokens', 'cache_read_input_tokens') {
                $v = $msg.usage.$f
                if ($null -ne $v -and "$v" -match '^\d{1,12}$') { [double]$v } else { 0 }
            }
            if (($n | Measure-Object -Sum).Sum -eq 0) { continue }
            $key = '{0}|{1}|{2}' -f $seat, $model, $when.ToString('yyyy-MM-dd', $inv)
            if (-not $Sums.ContainsKey($key)) { $Sums[$key] = [double[]]@(0, 0, 0, 0) }
            # A message logged twice (a partial record, then the full one) counts once, at its largest figures.
            $id = if ($msg.id) { "$($msg.id)" } else { $null }
            if ($id -and $Seen.ContainsKey($id)) {
                $old = $Seen[$id]
                for ($i = 0; $i -lt 4; $i++) { if ($n[$i] -gt $old.N[$i]) { $Sums[$old.Key][$i] += $n[$i] - $old.N[$i]; $old.N[$i] = $n[$i] } }
                continue
            }
            if ($id) { $Seen[$id] = [pscustomobject]@{ Key = $key; N = [double[]]@($n) } }
            for ($i = 0; $i -lt 4; $i++) { $Sums[$key][$i] += $n[$i] }
        }
    } finally { $stream.Dispose() }
}

if ($env:MAILCRANE_USAGE_LIB -eq '1') { return }

$nowUtc = if ($Now) { [datetime]::Parse($Now, $inv, 'AdjustToUniversal,AssumeUniversal') } else { [datetime]::UtcNow }
$from = if ($WeekStart) { [datetime]::Parse($WeekStart, $inv, 'AdjustToUniversal,AssumeUniversal') }
else { $d = $nowUtc.Date; $d.AddDays(-(([int]$d.DayOfWeek + 6) % 7)) }
$to = $from.AddDays(7)
$day = [math]::Max(1, [math]::Min(7, [int][math]::Floor(($nowUtc - $from).TotalDays) + 1))
$badBudget = $false
if ($WeeklyBudget -le 0 -and $env:MAILCRANE_WEEKLY_TOKEN_BUDGET) {
    if ($env:MAILCRANE_WEEKLY_TOKEN_BUDGET -match '^\d+(\.\d+)?$') { $WeeklyBudget = [double]$env:MAILCRANE_WEEKLY_TOKEN_BUDGET } else { $badBudget = $true }
}

$files = @()
if ($SessionRoot -and (Test-Path -LiteralPath $SessionRoot)) {
    $files = @(Get-ChildItem -LiteralPath $SessionRoot -Directory -Filter '*mailcrane*' -ErrorAction SilentlyContinue | ForEach-Object {
            Get-ChildItem -LiteralPath $_.FullName -Filter '*.jsonl' -File -ErrorAction SilentlyContinue } | Where-Object { $_.LastWriteTimeUtc -ge $from })
}
if ($files.Count -eq 0) {
    Write-Output 'USAGE: no transcripts'
    exit 0
}
$sums = @{}
$seen = @{}
foreach ($f in $files) {
    try { Add-TranscriptUsage $f.FullName $from $to $sums $seen } catch { Write-Error "usage: couldn't read a transcript ($($_.Exception.GetType().Name))" -ErrorAction Continue; exit 1 }
}
$total = 0.0
foreach ($v in $sums.Values) { $total += $v[0] + $v[1] + $v[2] + $v[3] }
$step = Get-PacingStep $total $WeeklyBudget $day $IdleAbove $EssentialAbove $SlowAbove $SlowLastDay
$stepText = if ($step) { $step } elseif ($badBudget) { 'MAILCRANE_WEEKLY_TOKEN_BUDGET is not a plain number: no pacing step' } else { 'no budget set: no pacing step' }
$skipNote = if ($script:unparsed -gt 0) { ", $($script:unparsed) records unreadable" } else { '' }
$pct = if ($WeeklyBudget -gt 0) { ', {0:n0}% of budget' -f [math]::Round(100 * $total / $WeeklyBudget, 0) } else { '' }
$head = 'USAGE: {0:n0} tokens this week (from {1}, day {2}{5}){3}: {4}' -f $total, $from.ToString('yyyy-MM-dd', $inv), $day, $pct, $stepText, $skipNote
if ($Summary) { Write-Output $head; exit 0 }

Write-Output $head
Write-Output ('{0,-9} {1,-28} {2,-10} {3,12} {4,12} {5,14} {6,14}' -f 'seat', 'model', 'day', 'input', 'output', 'cache-create', 'cache-read')
foreach ($k in ($sums.Keys | Sort-Object)) {
    $p = $k -split '\|'; $v = $sums[$k]
    Write-Output ('{0,-9} {1,-28} {2,-10} {3,12:n0} {4,12:n0} {5,14:n0} {6,14:n0}' -f $p[0], $p[1], $p[2], $v[0], $v[1], $v[2], $v[3])
}
Write-Output ('week total: {0:n0} tokens' -f $total)
if (-not $step) { Write-Output $stepText } else { Write-Output "pacing step: $step" }
exit 0
