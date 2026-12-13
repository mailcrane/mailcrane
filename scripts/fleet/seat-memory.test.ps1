<#
.SYNOPSIS
Tests seat-memory.ps1 and the restart checks start-fleet.ps1 -Restart uses (#723), on a fake process list:
every seat found by its command line (a hand-opened Claude Code is never listed), memory and growth
flags, the window to close, and each refusal.

.EXAMPLE
scripts/fleet/seat-memory.test.ps1
Prints one line per check and exits 0, or 1 when any check failed.
#>
$script = Join-Path $PSScriptRoot 'seat-memory.ps1'
$dir = Join-Path ([IO.Path]::GetTempPath()) "seat-memory-test-$PID"
New-Item -ItemType Directory -Force $dir | Out-Null
$failed = 0
function Check([bool] $ok, [string] $what) {
    if ($ok) { Write-Output "ok   $what" } else { Write-Output "FAIL $what"; $script:failed++ }
}

$mb = 1MB
# start-fleet's window for a seat: -NoExit -EncodedCommand of a script that sets DEV_SYNC_SEAT.
function Window([string] $Seat) {
    $script = "`$host.UI.RawUI.WindowTitle = 'mailbot.$Seat'`n`$env:DEV_SYNC_SEAT = '$Seat'`nclaude"
    "powershell -NoExit -EncodedCommand $([Convert]::ToBase64String([Text.Encoding]::Unicode.GetBytes($script)))"
}
$procs = @(
    @{ ProcessId = 100; ParentProcessId = 1; Name = 'powershell.exe'; CommandLine = (Window 'dev1'); WorkingSetSize = 80 * $mb },
    @{ ProcessId = 101; ParentProcessId = 100; Name = 'claude.exe'; CommandLine = "claude --dangerously-load-development-channels server:synapse --agent mailcrane-dev -n mailbot.dev1 --permission-mode auto '/loop …'"; WorkingSetSize = 900 * $mb },
    @{ ProcessId = 200; ParentProcessId = 1; Name = 'powershell.exe'; CommandLine = (Window 'docs'); WorkingSetSize = 80 * $mb },
    @{ ProcessId = 201; ParentProcessId = 200; Name = 'claude.exe'; CommandLine = "claude --agent mailcrane-docs -n mailbot.docs --permission-mode auto"; WorkingSetSize = 400 * $mb },
    @{ ProcessId = 300; ParentProcessId = 1; Name = 'WindowsTerminal.exe'; CommandLine = 'wt'; WorkingSetSize = 50 * $mb },
    @{ ProcessId = 301; ParentProcessId = 300; Name = 'claude.exe'; CommandLine = 'claude'; WorkingSetSize = 2000 * $mb },
    @{ ProcessId = 401; ParentProcessId = 1; Name = 'claude.exe'; CommandLine = "claude --agent mailcrane-qa -n mailbot.qa"; WorkingSetSize = 300 * $mb },
    # review started by hand in the maintainer's own terminal: a plain powershell.exe parent.
    @{ ProcessId = 500; ParentProcessId = 1; Name = 'powershell.exe'; CommandLine = 'powershell.exe'; WorkingSetSize = 90 * $mb },
    @{ ProcessId = 501; ParentProcessId = 500; Name = 'claude.exe'; CommandLine = "claude --agent mailcrane-review -n mailbot.review"; WorkingSetSize = 350 * $mb },
    # spec in a start-fleet window, but the window's script names another seat.
    @{ ProcessId = 600; ParentProcessId = 1; Name = 'powershell.exe'; CommandLine = (Window 'coach'); WorkingSetSize = 80 * $mb },
    @{ ProcessId = 601; ParentProcessId = 600; Name = 'claude.exe'; CommandLine = "claude --agent mailcrane-spec -n mailbot.spec"; WorkingSetSize = 320 * $mb }
)
$procFile = Join-Path $dir 'procs.json'
$procs | ConvertTo-Json -Depth 3 | Set-Content -LiteralPath $procFile -Encoding utf8
$state = Join-Path $dir 'state.json'

function Run([string] $Now) {
    $out = & powershell.exe -NoProfile -ExecutionPolicy Bypass -File $script -ProcessFile $procFile -FreeMB 3500 -StateFile $state -Now $Now 2>&1
    [pscustomobject]@{ Code = $LASTEXITCODE; Out = ($out -join "`n") }
}

# #951 (rule 119): every expected seat that isn't running is MISSING, with when it was last seen.
$missState = Join-Path $dir 'miss-state.json'
'{"spec":{"mb":300,"time":"2026-11-29T11:00:00Z"}}' | Set-Content -LiteralPath $missState -Encoding utf8
$noSpec = Join-Path $dir 'nospec.json'
@($procs | Where-Object { "$($_.CommandLine)" -notmatch 'mailbot\.spec' }) | ConvertTo-Json -Depth 3 | Set-Content -LiteralPath $noSpec -Encoding utf8
$m = (& powershell.exe -NoProfile -ExecutionPolicy Bypass -File $script -ProcessFile $noSpec -FreeMB 3500 -StateFile $missState -Now '2026-11-29T12:00:00Z' -Expected 'dev1,docs,qa,review,spec' 2>&1) -join "`n"
Check ($m -match 'mailbot\.spec\s+MISSING \(last seen 11:00 UTC 2026-11-29\)') "a missing expected seat is named, with when it was last seen:`n$m"
Check ((Get-Content -Raw $missState | ConvertFrom-Json).spec.time -match '^2026-11-29T11:00') 'a missing seat keeps its last-seen entry'
$m = (& powershell.exe -NoProfile -ExecutionPolicy Bypass -File $script -ProcessFile $procFile -FreeMB 3500 -StateFile $missState -Now '2026-11-29T12:05:00Z' -Expected 'dev1,docs,qa,review,spec' 2>&1) -join "`n"
Check ($m -notmatch 'MISSING') "with every expected seat running, nothing is MISSING:`n$m"

# 1. The report: every seat by command line, biggest first; the hand-opened claude (pid 301) never listed.
$r = Run '2026-11-28T22:00:00Z'
Check ($r.Out -match 'mailbot\.dev1\s+900 MB' -and $r.Out -match 'mailbot\.docs\s+400 MB' -and $r.Out -match 'mailbot\.qa\s+300 MB') 'lists every seat with its memory'
Check ($r.Out -notmatch '2,000|2000') "a Claude Code the maintainer opened by hand isn't listed"
Check ($r.Out.IndexOf('dev1') -lt $r.Out.IndexOf('docs')) 'biggest first'
Check ($r.Code -eq 1 -and $r.Out -match 'dev1.*RESTART \(over 600 MB\)') 'a seat over 600 MB is flagged (exit 1)'
Check ($r.Out -match '3,500 MB free') 'free memory shown'

# 2. Growth: an hour later docs grew by 250 MB, so it's flagged for growth.
$procs[3].WorkingSetSize = 650 * $mb
$procs | ConvertTo-Json -Depth 3 | Set-Content -LiteralPath $procFile -Encoding utf8
$r = Run '2026-11-28T23:00:00Z'
Check ($r.Out -match 'docs\s+650 MB\s+\+250 MB/h\s+RESTART \(over 600 MB, growing over 100 MB/h\)') 'growth since the last run is shown and flagged'
Check ($r.Out -match 'qa\s+300 MB\s+\+0 MB/h\s*$' -or $r.Out -match 'qa\s+300 MB\s+\+0 MB/h\r?\n') 'a steady seat is not flagged'

# 3. The restart checks.
$env:MAILCRANE_SEAT_MEMORY_LIB = '1'
. $script
Remove-Item Env:MAILCRANE_SEAT_MEMORY_LIB
$list = Get-FleetProcessList $procFile
$w = Find-SeatWindow $list 'dev1'
Check ($w -and $w.window -eq 100 -and $w.claude -eq 101) "dev1's window is its claude process's PowerShell parent"
Check ($null -eq (Find-SeatWindow $list 'qa')) "a seat whose parent isn't a PowerShell window isn't closed"
Check ($null -eq (Find-SeatWindow $list 'review')) "a seat started by hand in the maintainer's terminal: its plain powershell parent is never closed"
Check ($null -eq (Find-SeatWindow $list 'spec')) "a start-fleet window whose script names another seat isn't closed"
Check ($null -eq (Find-SeatWindow $list 'lead')) 'a seat that is not running has no window'
Check ((Get-RestartRefusal 'dev1' $false $w '') -match '-Confirm') 'without -Confirm it refuses'
Check ((Get-RestartRefusal 'lead' $true $w '') -match "lead doesn't restart itself") 'the lead never restarts itself'
Check ((Get-RestartRefusal 'review' $true $null '') -match "isn't running") 'a seat without a start-fleet window is refused'
Check ((Get-RestartRefusal 'dev1' $true $w 'dev1') -match 'heavy-job mutex') "a seat holding the heavy-job mutex is refused (heavy.ps1's lock says 'dev1')"
Check ((Get-RestartRefusal 'dev1' $true $w 'mailbot.dev1') -match 'heavy-job mutex') "the 'mailbot.dev1' form is refused too"
Check ($null -eq (Get-RestartRefusal 'dev1' $true $w 'dev2')) "another seat's heavy job doesn't block it"
Check ($null -eq (Get-RestartRefusal 'dev1' $true $w '')) 'confirmed, running, not holding the mutex: allowed'

# #1289 item 4: with no -Expected, only the four seats the fleet runs (#1234) are reported missing.
$m = (& powershell.exe -NoProfile -ExecutionPolicy Bypass -File $script -ProcessFile $procFile -FreeMB 3500 -StateFile (Join-Path $dir 'fresh.json') -Now '2026-11-29T12:00:00Z' 2>&1) -join "`n"
Check ($m -match 'mailbot\.lead\s+MISSING') 'no -Expected: the lead (not running here) is MISSING'
Check ($m -notmatch 'mailbot\.(dev2|dev3|coach)\s+MISSING') "no -Expected: dev2, dev3 and coach aren't reported missing (they start on demand)"
Check ($m -notmatch 'mailbot\.(dev1|review|qa)\s+MISSING') 'no -Expected: the running seats are not missing'

# #1289 item 6: an unreadable state file is reported, not silently treated as empty.
$badState = Join-Path $dir 'bad-state.json'
'{not json' | Set-Content -LiteralPath $badState -Encoding utf8
$m = (& powershell.exe -NoProfile -ExecutionPolicy Bypass -File $script -ProcessFile $procFile -FreeMB 3500 -StateFile $badState -Now '2026-11-29T12:00:00Z' 2>&1) -join "`n"
Check ($m -match 'seat-memory: warning: .*state file') "an unreadable state file gets a warning in the report:`n$m"
$badState2 = Join-Path $dir 'bad-state2.json' # the run above rewrote $badState with a valid one
'{not json' | Set-Content -LiteralPath $badState2 -Encoding utf8
$got = @(& { Get-SeatLastSeen $badState2 'dev1'; Get-SeatLastSeen $badState2 'qa' } 3>&1)
$warnings = @($got | Where-Object { $_ -is [Management.Automation.WarningRecord] })
$values = @($got | Where-Object { $_ -isnot [Management.Automation.WarningRecord] })
Check ($warnings.Count -eq 1) "Get-SeatLastSeen on a corrupt state file warns once, not once per seat (got $($warnings.Count))"
Check (@($values | Where-Object { $null -ne $_ }).Count -eq 0) 'Get-SeatLastSeen on a corrupt state file still returns nothing'

# A plain run keeps the last-seen entries of seats outside -Expected (dev2, dev3, spec, docs, coach start on demand; #2087 review).
$keepState = Join-Path $dir 'keep.json'
'{"coach":{"mb":500,"time":"2026-11-29T09:00:00.0000000Z"},"dev3":{"mb":400,"time":"2026-11-29T08:00:00.0000000Z"}}' | Set-Content -LiteralPath $keepState -Encoding utf8
$null = (& powershell.exe -NoProfile -ExecutionPolicy Bypass -File $script -ProcessFile $procFile -FreeMB 3500 -StateFile $keepState -Now '2026-11-29T12:00:00Z' 2>&1)
$kept = Get-Content -Raw $keepState | ConvertFrom-Json
Check ($kept.coach.time -match '^2026-11-29T09:00' -and $kept.dev3.time -match '^2026-11-29T08:00') 'a plain run keeps the last-seen entries of seats that are not expected'
# #1090: a seat whose latest transcript says its context passed 300k tokens (input + cache read) is flagged.
# Fake transcripts: <root>/<project>/<session>.jsonl, named by a custom-title record, the usage on assistant lines.
$sessRoot = Join-Path $dir 'projects'
$sessDir = Join-Path $sessRoot 'C--fake-mailcrane'
New-Item -ItemType Directory -Force $sessDir | Out-Null
function New-Session([string] $Id, [string] $Seat, [int] $Fresh, [int] $CacheRead, [string] $Written) {
    $f = Join-Path $sessDir "$Id.jsonl"
    $lines = @(
        ('{"type":"custom-title","customTitle":"mailbot.' + $Seat + '","sessionId":"' + $Id + '"}'),
        ('{"type":"assistant","message":{"usage":{"input_tokens":5,"cache_creation_input_tokens":10,"cache_read_input_tokens":1000,"output_tokens":1}}}'),
        ('{"type":"assistant","message":{"usage":{"input_tokens":' + $Fresh + ',"cache_creation_input_tokens":10,"cache_read_input_tokens":' + $CacheRead + ',"output_tokens":9}}}'),
        '{"type":"user","message":"no usage here"}')
    [IO.File]::WriteAllLines($f, $lines)
    (Get-Item $f).LastWriteTimeUtc = [datetime]::Parse($Written).ToUniversalTime()
}
New-Session 'old-dev1' 'dev1' 5 900000 '2026-11-28T10:00:00Z'      # an earlier launch of dev1: not the current one
New-Session 'cur-dev1' 'dev1' 3 412000 '2026-11-28T21:00:00Z'
New-Session 'cur-qa' 'qa' 2 100000 '2026-11-28T21:00:00Z'
New-Session 'cur-docs' 'docs' 9 299000 '2026-11-28T21:00:00Z'
# A newer transcript in another project folder wins, and a sub-agent (sidechain) or all-zero last line is not the seat's turn.
$wt = Join-Path $sessRoot 'C--fake-mailcrane--claude-worktrees-x'
New-Item -ItemType Directory -Force $wt | Out-Null
$wf = Join-Path $wt 'wt-review.jsonl'
[IO.File]::WriteAllLines($wf, @(
    '{"type":"custom-title","customTitle":"mailbot.review"}',
    '{"type":"assistant","message":{"usage":{"input_tokens":4,"cache_read_input_tokens":350000,"output_tokens":9}}}',
    '{"type":"assistant","isSidechain":true,"message":{"usage":{"input_tokens":4,"cache_read_input_tokens":20000,"output_tokens":9}}}',
    '{"type":"assistant","message":{"usage":{"input_tokens":0,"cache_read_input_tokens":0,"output_tokens":0}}}'))
$rv = (& powershell.exe -NoProfile -ExecutionPolicy Bypass -File $script -ProcessFile $procFile -FreeMB 3500 -StateFile $state -Now '2026-11-28T22:00:00Z' -SessionRoot $sessRoot 2>&1) -join "`n"
Check ($rv -match 'mailbot\.review[^\n]*350k tokens[^\n]*context 350k tokens') "a seat's transcript in another project folder is read, skipping sidechain and zero-usage lines:`n$rv"
Remove-Item -Force $wf
# A turn right after a cache rebuild: most of the prompt is cache creation, little is cache read.
$cf = Join-Path $sessDir 'cur-creation.jsonl'
[IO.File]::WriteAllLines($cf, @(
    '{"type":"custom-title","customTitle":"mailbot.review"}',
    '{"type":"assistant","message":{"usage":{"input_tokens":3,"cache_creation_input_tokens":320000,"cache_read_input_tokens":4000,"output_tokens":9}}}'))
$cr = (& powershell.exe -NoProfile -ExecutionPolicy Bypass -File $script -ProcessFile $procFile -FreeMB 3500 -StateFile $state -Now '2026-11-28T22:00:00Z' -SessionRoot $sessRoot 2>&1) -join "`n"
Check ($cr -match 'mailbot\.review[^\n]*324k tokens[^\n]*context 324k tokens') "cache-creation tokens count toward the context:`n$cr"
Remove-Item -Force $cf
Remove-Item -Force $state -ErrorAction SilentlyContinue
$ctx = (& powershell.exe -NoProfile -ExecutionPolicy Bypass -File $script -ProcessFile $procFile -FreeMB 3500 -StateFile $state -Now '2026-11-28T22:00:00Z' -SessionRoot $sessRoot 2>&1) -join "`n"
Check ($ctx -match 'mailbot\.dev1\s.*412k tokens.*RESTART \(over 600 MB, context 412k tokens, over 300k\)') "a seat over 300k tokens of context is flagged, from its newest transcript:`n$ctx"
Check ($ctx -match 'mailbot\.qa\s.*100k tokens' -and $ctx -notmatch 'mailbot\.qa[^\n]*RESTART') 'a seat under the limit shows its context and is not flagged'
Check ($ctx -match 'mailbot\.docs\s.*299k tokens' -and $ctx -notmatch 'mailbot\.docs[^\n]*context') 'just under 300k tokens is not flagged'
$ctx2 = (& powershell.exe -NoProfile -ExecutionPolicy Bypass -File $script -ProcessFile $procFile -FreeMB 3500 -StateFile $state -Now '2026-11-28T22:30:00Z' -SessionRoot $sessRoot -ThresholdMB 5000 -GrowthMBPerHour 5000 2>&1) -join "`n"
Check ($ctx2 -match 'dev1[^\n]*RESTART \(context 412k tokens, over 300k\)') 'context alone flags a seat for restart'
$ctx3 = (& powershell.exe -NoProfile -ExecutionPolicy Bypass -File $script -ProcessFile $procFile -FreeMB 3500 -StateFile $state -Now '2026-11-28T23:00:00Z' -SessionRoot (Join-Path $dir 'none') 2>&1) -join "`n"
Check ($ctx3 -notmatch 'tokens' -and $ctx3 -match 'dev1') 'with no transcripts the report shows no context and still works'
$ctx4 = (& powershell.exe -NoProfile -ExecutionPolicy Bypass -File $script -ProcessFile $procFile -FreeMB 3500 -StateFile $state -Now '2026-11-28T23:30:00Z' -SessionRoot $sessRoot -ContextTokens 50000 2>&1) -join "`n"
Check ($ctx4 -match 'qa[^\n]*context 100k tokens, over 50k') '-ContextTokens changes the limit'

Remove-Item -Recurse -Force $dir -ErrorAction SilentlyContinue
if ($failed -gt 0) { Write-Output "$failed check(s) failed"; exit 1 }
Write-Output 'all checks passed'
exit 0
