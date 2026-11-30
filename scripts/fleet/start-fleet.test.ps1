<#
.SYNOPSIS
Tests start-fleet.ps1's unattended restart (#984): the session lookup, the claude arguments, the
refusals, and the window's script run against a fake claude that records what it was given.
#>
$ErrorActionPreference = 'Stop'
$failed = 0
function Check([bool] $Ok, [string] $What) {
    if ($Ok) { return }
    Write-Host "FAIL: $What" -ForegroundColor Red
    $script:failed++
}

$env:START_FLEET_LIB = '1'
. (Join-Path $PSScriptRoot 'start-fleet.ps1')
Remove-Item Env:START_FLEET_LIB

$tmp = Join-Path ([IO.Path]::GetTempPath()) "start-fleet-test-$PID"
New-Item -ItemType Directory -Force -Path $tmp | Out-Null
$utf8 = New-Object Text.UTF8Encoding $false

# Claude Code's folder name for a project's sessions.
$sd = Get-SessionDir 'C:\Repo\mailcrane\.worktrees\docs' 'X:\cfg'
Check ($sd -eq 'X:\cfg\projects\C--Repo-mailcrane--worktrees-docs') "the session folder is the path with every non-alphanumeric as '-' (got $sd)"

# Sessions by name: the last custom-title record decides (a renamed session isn't the seat's).
$sessions = Join-Path $tmp 'sessions'
New-Item -ItemType Directory -Force -Path $sessions | Out-Null
$title = { param($n) '{"type":"custom-title","customTitle":"' + $n + '","sessionId":"x"}' }
[IO.File]::WriteAllText("$sessions\aaa.jsonl", ('{"type":"user"}' + "`n" + (& $title 'mailbot.dev1') + "`n" + '{"type":"assistant"}' + "`n"), $utf8)
[IO.File]::WriteAllText("$sessions\bbb.jsonl", ((& $title 'mailbot.dev1') + "`n" + (& $title 'renamed') + "`n"), $utf8)
[IO.File]::WriteAllText("$sessions\ccc.jsonl", ((& $title 'mailbot.dev10') + "`n"), $utf8)
[IO.File]::WriteAllText("$sessions\ddd.jsonl", ('{"type":"user","text":"\"customTitle\":\"mailbot.dev1\""}' + "`n"), $utf8)
$found = Find-NamedSessions $sessions 'mailbot.dev1'
Check (($found -join ',') -eq 'aaa') "only the session whose last title is mailbot.dev1 is found, not a renamed one, mailbot.dev10 or a message quoting it (got '$($found -join ',')')"
[IO.File]::WriteAllText("$sessions\eee.jsonl", ((& $title 'mailbot.dev1') + "`n"), $utf8)
(Get-Item "$sessions\aaa.jsonl").LastWriteTimeUtc = [datetime]'2026-11-29T10:00:00Z'
(Get-Item "$sessions\eee.jsonl").LastWriteTimeUtc = [datetime]'2026-11-29T15:00:00Z'
$two = Find-NamedSessions $sessions 'mailbot.dev1'
Check (($two -join ',') -eq 'eee,aaa') "several sessions with the name: newest first, so the crashed one is resumed (got '$($two -join ',')')"
Check ((Find-NamedSessions (Join-Path $tmp 'none') 'mailbot.dev1').Count -eq 0) 'no session folder: no sessions'

# The arguments.
$attended = Get-SeatClaudeArgs 'dev1' 'mailcrane-dev' 'auto' ''
Check ($attended[0] -eq '--dangerously-load-development-channels' -and $attended[1] -eq 'server:synapse' -and $attended[2] -eq '--agent') 'attended: the channels flag first, then an ordinary option'
Check (($attended -join ' ') -notmatch '--settings|--resume|--mcp-config') 'attended without a settings file (no real start since #1098 B): no --settings, --mcp-config or --resume'
$settings = 'C:\Repo Path\.worktrees\seat-dev1.settings.json'
$un = Get-SeatClaudeArgs 'dev1' 'mailcrane-dev' 'auto' 'sonnet' $settings 'aaa' $true
Check (($un -join ' ') -notmatch 'dangerously|channels') 'unattended: no development-channels flag'
Check (($un -join '|') -eq "--agent|mailcrane-dev|-n|mailbot.dev1|--permission-mode|auto|--autocompact|200000|--model|sonnet|--settings|$settings|--resume|aaa") "unattended: the exact arguments (got $($un -join '|'))"
# #1092: every seat compacts at 200k tokens (attended too, after the channels flag's list); docs, spec and
# coach run on sonnet with qa, while dev, review and lead keep the account default.
$at = Get-SeatClaudeArgs 'docs' 'mailcrane-docs' 'auto' 'sonnet'
Check (($at -join '|') -eq '--dangerously-load-development-channels|server:synapse|--agent|mailcrane-docs|-n|mailbot.docs|--permission-mode|auto|--autocompact|200000|--model|sonnet') "attended: --autocompact 200000 after the channels flag (got $($at -join '|'))"
foreach ($seat in 'qa', 'docs', 'spec', 'coach') { Check ((Get-SeatModel $seat) -eq 'sonnet') "$seat runs on sonnet (got '$(Get-SeatModel $seat)')" }
foreach ($seat in 'lead', 'dev1', 'dev2', 'dev3', 'review') { Check (-not (Get-SeatModel $seat)) "$seat keeps the account default (got '$(Get-SeatModel $seat)')" }
$fresh = Get-SeatClaudeArgs 'dev1' 'mailcrane-dev' 'auto' '' $settings '' $true
Check (($fresh -join ' ') -notmatch '--resume') 'unattended without a unique session: no --resume'
# #1098 B: an attended start gets the per-seat --settings too, after the channels flag (which stays first).
$seatFile = 'C:\Repo Path\.worktrees\seat-dev1.settings.json'
$as = Get-SeatClaudeArgs 'dev1' 'mailcrane-dev' 'auto' '' $seatFile
Check (($as -join '|') -eq "--dangerously-load-development-channels|server:synapse|--agent|mailcrane-dev|-n|mailbot.dev1|--permission-mode|auto|--autocompact|200000|--settings|$seatFile") "attended: the channels flag first, then --settings (got $($as -join '|'))"

# #1098 B: the per-seat settings turn off every plugin the user enabled, and keep only synapse.
$userSettings = Join-Path $tmp 'user-settings.json'
[IO.File]::WriteAllText($userSettings, '{"theme":"dark","enabledPlugins":{"a@m":true,"b@m":true,"c@m":false}}', $utf8)
$json = Get-SeatSettings 'dev1' $userSettings
$parsed = $json | ConvertFrom-Json
Check ($parsed.enabledPlugins.'a@m' -eq $false -and $parsed.enabledPlugins.'b@m' -eq $false) "every enabled plugin is off (got $json)"
Check ((@($parsed.enabledMcpjsonServers) -join ',') -eq 'synapse' -and $json -match '"enabledMcpjsonServers":\["synapse"\]') "only synapse is pre-approved, as a list (got $json)"
Check (-not ($parsed.PSObject.Properties.Name -contains 'theme')) "nothing else from the user settings is copied (got $json)"
foreach ($bad in @((Join-Path $tmp 'missing.json'), $null)) {
    $missing = Get-SeatSettings 'dev1' $bad 3>$null
    Check ($missing -eq '{"enabledMcpjsonServers":["synapse"],"enabledPlugins":{}}') "no user settings: an empty map, no error (got $missing)"
}
$invalid = Join-Path $tmp 'invalid.json'
[IO.File]::WriteAllText($invalid, '{not json', $utf8)
$broken = Get-SeatSettings 'dev1' $invalid 3>$null
Check ($broken -eq '{"enabledMcpjsonServers":["synapse"],"enabledPlugins":{}}') "unreadable user settings: an empty map, no error (got $broken)"
$seatPlugins['qa'] = @('b@m')
$kept = (Get-SeatSettings 'qa' $userSettings) | ConvertFrom-Json
Check ($kept.enabledPlugins.'b@m' -eq $true -and $kept.enabledPlugins.'a@m' -eq $false) 'a seat that lists a plugin keeps it; the others stay off'
$seatPlugins.Remove('qa')
# #1099 review: the Rust seats keep rust-analyzer (their LSP); everyone else has it off.
foreach ($seat in 'dev1', 'dev2', 'dev3', 'review') { Check (@($seatPlugins[$seat]) -contains 'rust-analyzer-lsp@claude-plugins-official') "$seat keeps rust-analyzer" }
foreach ($seat in 'lead', 'qa', 'spec', 'docs', 'coach') { Check (-not $seatPlugins.ContainsKey($seat)) "$seat keeps no plugin" }
[IO.File]::WriteAllText($userSettings, '{"enabledPlugins":{"rust-analyzer-lsp@claude-plugins-official":true,"a@m":true}}', $utf8)
$dev = (Get-SeatSettings 'dev1' $userSettings) | ConvertFrom-Json
$qa = (Get-SeatSettings 'qa' $userSettings) | ConvertFrom-Json
Check ($dev.enabledPlugins.'rust-analyzer-lsp@claude-plugins-official' -eq $true -and $dev.enabledPlugins.'a@m' -eq $false) 'dev1: rust-analyzer on, other plugins off'
Check ($qa.enabledPlugins.'rust-analyzer-lsp@claude-plugins-official' -eq $false) 'qa: rust-analyzer off'
# #1099 review: plugins enabled at project or local scope are turned off too; a later scope wins.
$projectFile = Join-Path $tmp 'project-settings.json'
$localFile = Join-Path $tmp 'local-settings.json'
[IO.File]::WriteAllText($projectFile, '{"enabledPlugins":{"p@m":true,"a@m":false}}', $utf8)
[IO.File]::WriteAllText($localFile, '{"enabledPlugins":{"l@m":true,"p@m":false,"a@m":true}}', $utf8)
$scoped = (Get-SeatSettings 'qa' $userSettings @($projectFile, $localFile, (Join-Path $tmp 'absent.json'))) | ConvertFrom-Json
Check ($scoped.enabledPlugins.'l@m' -eq $false -and $scoped.enabledPlugins.'a@m' -eq $false) "a plugin enabled locally, or re-enabled there, is off (got $($scoped.enabledPlugins | ConvertTo-Json -Compress))"
Check (-not ($scoped.enabledPlugins.PSObject.Properties.Name -contains 'p@m')) 'a plugin the local scope turned off needs no entry'
# A non-ASCII value in a BOM-less UTF-8 file is read as UTF-8 under Windows PowerShell 5.1.
[IO.File]::WriteAllText($userSettings, '{"enabledPlugins":{"caf' + [char]0x00E9 + '@m":true}}', $utf8)
$accent = Get-SeatSettings 'qa' $userSettings
Check ($accent -match ('caf' + [char]0x00E9 + '@m')) "the settings are read as UTF-8 (got $accent)"
# #1099 review: only the project's MCP servers, user-scope and plugin servers ignored; --settings follows
# --mcp-config, which takes a list of values.
$mcp = 'C:\Repo Path\.mcp.json'
$strict = Get-SeatClaudeArgs 'dev1' 'mailcrane-dev' 'auto' '' $seatFile '' $false $mcp
Check (($strict -join '|') -eq "--dangerously-load-development-channels|server:synapse|--agent|mailcrane-dev|-n|mailbot.dev1|--permission-mode|auto|--autocompact|200000|--strict-mcp-config|--mcp-config|$mcp|--settings|$seatFile") "attended: --strict-mcp-config --mcp-config <.mcp.json>, then --settings (got $($strict -join '|'))"
$strictUn = Get-SeatClaudeArgs 'dev1' 'mailcrane-dev' 'auto' '' $seatFile 'aaa' $true $mcp
Check (($strictUn -join '|') -eq "--agent|mailcrane-dev|-n|mailbot.dev1|--permission-mode|auto|--autocompact|200000|--strict-mcp-config|--mcp-config|$mcp|--settings|$seatFile|--resume|aaa") "unattended: the same, then --resume (got $($strictUn -join '|'))"

# The refusals.
$now = [datetime]'2026-11-29T16:00:00Z'
Check ((Get-UnattendedRefusal 'lead' $false '' $null $now) -match "lead doesn't restart itself") 'never the lead'
Check ((Get-UnattendedRefusal 'dev1' $true '' $null $now) -match 'is running') 'never a running seat'
Check ((Get-UnattendedRefusal 'dev1' $false 'dev1' $null $now) -match 'heavy-job mutex') "never the heavy-job holder (heavy.ps1's lock says 'dev1')"
Check ((Get-UnattendedRefusal 'dev1' $false 'mailbot.dev1' $null $now) -match 'heavy-job mutex') "the 'mailbot.dev1' form too"
Check ($null -eq (Get-UnattendedRefusal 'dev1' $false 'dev2' $null $now)) "another seat's heavy job doesn't stop it"
Check ((Get-UnattendedRefusal 'dev1' $false '' $null $now $false) -match 'worktree is gone') 'never into a missing worktree (a new folder could prompt)'
Check ((Get-UnattendedRefusal 'dev1' $false '' $now.AddMinutes(-30) $now) -match 'at most once an hour') 'not twice within an hour'
Check ($null -eq (Get-UnattendedRefusal 'dev1' $false '' $now.AddMinutes(-61) $now)) 'again after an hour'
$state = Join-Path $tmp 'unattended-restarts.json'
[IO.File]::WriteAllText($state, '{"dev1":"2026-11-29T15:30:00.0000000Z"}', $utf8)
Check ((Get-LastUnattendedRestart $state 'dev1') -eq ([datetime]'2026-11-29T15:30:00Z').ToUniversalTime()) 'the last restart is read back'
Check ($null -eq (Get-LastUnattendedRestart $state 'dev2')) 'a seat never restarted has no time'

# A crashed seat's leftover window: a start-fleet window for that seat, found by its encoded script.
$env:MAILCRANE_SEAT_MEMORY_LIB = '1'
. (Join-Path $PSScriptRoot 'seat-memory.ps1')
Remove-Item Env:MAILCRANE_SEAT_MEMORY_LIB
$enc = { param($seat) [Convert]::ToBase64String([Text.Encoding]::Unicode.GetBytes((New-SeatWindowCommand $seat @('--agent', 'x') 'p' 'C:\t'))) }
$procs = @(
    [pscustomobject]@{ ProcessId = 11; Name = 'powershell.exe'; CommandLine = "powershell -NoExit -EncodedCommand $(& $enc 'dev1')" },
    [pscustomobject]@{ ProcessId = 12; Name = 'powershell.exe'; CommandLine = "powershell -NoExit -EncodedCommand $(& $enc 'dev2')" },
    [pscustomobject]@{ ProcessId = 13; Name = 'powershell.exe'; CommandLine = 'powershell -NoExit' },
    [pscustomobject]@{ ProcessId = 14; Name = 'cmd.exe'; CommandLine = "cmd /c -NoExit -EncodedCommand $(& $enc 'dev1')" })
$left = Find-LeftoverWindows $procs 'dev1'
Check (($left -join ',') -eq '11') "only dev1's start-fleet window is a leftover, not dev2's, a hand-opened terminal or another program (got '$($left -join ',')')"

# The window's script against a fake claude, which writes what it got to a file.
$bin = Join-Path $tmp 'bin'
New-Item -ItemType Directory -Force -Path $bin | Out-Null
$argsFile = Join-Path $tmp 'claude-args.json'
$envFile = Join-Path $tmp 'claude-env.txt'
$connectorsFile = Join-Path $tmp 'claude-connectors.txt'
[IO.File]::WriteAllText("$bin\claude.ps1", "ConvertTo-Json -InputObject @(`$args) | Set-Content -Encoding UTF8 -LiteralPath '$argsFile'`n(Get-ChildItem Env: | Where-Object { `$_.Name -like 'CLAUDE*' } | ForEach-Object { `$_.Name }) -join ',' | Set-Content -Encoding UTF8 -LiteralPath '$envFile'`n`"[`$env:ENABLE_CLAUDEAI_MCP_SERVERS]`" | Set-Content -Encoding UTF8 -LiteralPath '$connectorsFile'`n", $utf8)
$prompt = $loop + $unattendedNote
$command = New-SeatWindowCommand 'dev1' $un $prompt "C:\it's\target-dev1"
$encoded = [Convert]::ToBase64String([Text.Encoding]::Unicode.GetBytes("`$ProgressPreference = 'SilentlyContinue'`n`$env:PATH = '$bin;' + `$env:PATH`n" + $command))
# #1009: the window inherits a parent Claude session's variables (start-fleet run from the lead's shell).
$inherited = [ordered]@{ CLAUDE_CODE_CHILD_SESSION = 'parent'; CLAUDECODE = '1'; CLAUDE_CODE_SESSION_ID = 'x'; CLAUDE_CODE_MESSAGING_TOKEN = 't'; CLAUDE_PID = '1'; CLAUDE_CODE_USE_POWERSHELL_TOOL = '1'; CLAUDE_CODE_GIT_BASH_PATH = 'C:\Git\bin\bash.exe' }
$saved = @{}
foreach ($k in $inherited.Keys) { $saved[$k] = [Environment]::GetEnvironmentVariable($k); [Environment]::SetEnvironmentVariable($k, $inherited[$k]) }
try { & powershell.exe -NoProfile -ExecutionPolicy Bypass -EncodedCommand $encoded | Out-Null }
finally { foreach ($k in $inherited.Keys) { [Environment]::SetEnvironmentVariable($k, $saved[$k]) } }
$claudeEnv = if (Test-Path $envFile) { "$(Get-Content -Raw $envFile)".Trim() -split ',' } else { @('<none recorded>') }
Check (@($claudeEnv | Where-Object { $_ -in 'CLAUDE_CODE_CHILD_SESSION', 'CLAUDECODE', 'CLAUDE_CODE_SESSION_ID', 'CLAUDE_CODE_MESSAGING_TOKEN', 'CLAUDE_PID' }).Count -eq 0) "a parent Claude session's variables don't reach the seat's claude (got $($claudeEnv -join ','))"
Check ($claudeEnv -contains 'CLAUDE_CODE_USE_POWERSHELL_TOOL' -and $claudeEnv -contains 'CLAUDE_CODE_GIT_BASH_PATH') "settings set on purpose (the PowerShell tool, Git Bash's path) do reach it (got $($claudeEnv -join ','))"
$got = if (Test-Path $argsFile) { @(Get-Content -Raw $argsFile | ConvertFrom-Json) | ForEach-Object { $_ } } else { @() }
$want = @($un) + @($prompt)
Check ((@($got) -join '|') -eq ($want -join '|')) "the fake claude got exactly the arguments, the prompt last (got $(@($got) -join '|'))"
Check ($prompt -match 'dev_msg_history' -and $prompt -match '600 s') 'the unattended prompt says to poll dev_msg_history, at most 600 s apart'
Check (@($got | Where-Object { $_ -match 'channels' }).Count -eq 0) 'no channels flag reaches claude'
$connectors = if (Test-Path $connectorsFile) { "$(Get-Content -Raw $connectorsFile)".Trim() } else { '<none recorded>' }
Check ($connectors -eq '[false]') "#1098 B: the seat's claude runs with ENABLE_CLAUDEAI_MCP_SERVERS=false, no claude.ai connectors (got $connectors)"

# #1074: watching a started seat's process, with a fake clock (5 s a poll) and a fake process list.
$env:MAILCRANE_SEAT_MEMORY_LIB = '1'
. (Join-Path $PSScriptRoot 'seat-memory.ps1')
Remove-Item Env:MAILCRANE_SEAT_MEMORY_LIB
function New-SeatProc([int] $Id, [string] $Seat) {
    [pscustomobject]@{ ProcessId = $Id; ParentProcessId = 1; Name = 'claude.exe'; CommandLine = "claude -n mailbot.$Seat --model x"; WorkingSetSize = 1MB }
}
$fake = @{ T = 0.0 }
$tick = { param($sec) $fake.T += $sec }
$at = { $fake.T }
$fake.T = 0
$w = Watch-SeatProcesses @('dev1') @() 90 { if ($fake.T -ge 10) { New-SeatProc 50 'dev1' } } $tick $at
Check ($w['dev1'] -eq 'up' -and $fake.T -ge 90) "a seat up at 10 s and running at 90 s is up, after the full 90 s (got $($w['dev1']) at $($fake.T) s)"
$fake.T = 0
$w = Watch-SeatProcesses @('dev1', 'review') @() 90 { New-SeatProc 51 'review' } $tick $at
Check ($w['dev1'] -eq 'never' -and $w['review'] -eq 'up') "a seat that never starts is 'never', the other up (got $($w['dev1']), $($w['review']))"
$fake.T = 0
$w = Watch-SeatProcesses @('dev1') @() 90 { if ($fake.T -ge 10 -and $fake.T -lt 40) { New-SeatProc 52 'dev1' } } $tick $at
Check ($w['dev1'] -eq 'exited') "a seat that starts and stops is 'exited' (got $($w['dev1']))"
$fake.T = 0
$w = Watch-SeatProcesses @('spec') @(60) 90 { New-SeatProc 60 'spec' } $tick $at
Check ($w['spec'] -eq 'never') "a process already running before the launch doesn't count (got $($w['spec']))"
$fake.T = 0
$w = Watch-SeatProcesses @('dev1') @() 90 { New-SeatProc 53 'dev10' } $tick $at
Check ($w['dev1'] -eq 'never') "mailbot.dev10 isn't mailbot.dev1 (got $($w['dev1']))"
$fake.T = 0
$w = Watch-SeatProcesses @('dev1') @() 90 { if ($fake.T -ge 90) { throw 'no WMI' } else { New-SeatProc 54 'dev1' } } $tick $at
Check ($w['dev1'] -eq 'unknown') "a failed last read is 'unknown', not an earlier 'up' (got $($w['dev1']))"
$fake.T = 0
$w = Watch-SeatProcesses @('dev1') @() 90 { throw 'no WMI' } $tick $at
Check ($w['dev1'] -eq 'unknown') "a process list never read is 'unknown', not a seat's fault (got $($w['dev1']))"
$fake.T = 0
$fake.Fail = 1
$w = Watch-SeatProcesses @('dev1') @() 90 { if ($fake.Fail -gt 0) { $fake.Fail--; throw 'once' }; New-SeatProc 55 'dev1' } $tick $at
Check ($w['dev1'] -eq 'up') "one failed read is retried (got $($w['dev1']))"
# A failure after a window opened exits 4 and names it; before any, 1 (Stop-Fleet exits, so in a child).
$sf = Join-Path $PSScriptRoot 'start-fleet.ps1'
foreach ($case in @(@{ Started = "'dev1'"; Code = 4 }, @{ Started = ''; Code = 1 })) {
    $cmd = "`$env:START_FLEET_LIB = '1'; . '$sf'; `$script:startedSeats = @($($case.Started)); Stop-Fleet 'boom'"
    $out = & powershell -NoProfile -ExecutionPolicy Bypass -Command $cmd 6>&1 | ForEach-Object { "$_" }
    Check ($LASTEXITCODE -eq $case.Code) "Stop-Fleet with '$($case.Started)' started exits $($case.Code) (got ${LASTEXITCODE}: $($out -join ' / '))"
}
# #1164: a running seat is up only when the bus lists it online during the watch (fake bus, fake clock).
$proc = { New-SeatProc 70 'dev1' }
$fake.T = 0
$w = Watch-SeatProcesses @('dev1') @() 90 $proc $tick $at -Bus { if ($fake.T -ge 30) { @{ Online = @('mailbot.lead', 'mailbot.dev1') } } else { @{ Online = @('mailbot.lead') } } }
Check ($w['dev1'] -eq 'up') "#1164: a seat the bus lists online by 30 s is up (got $($w['dev1']))"
$fake.T = 0
$w = Watch-SeatProcesses @('dev1') @() 90 $proc $tick $at -Bus { @{ Online = @('mailbot.lead') } }
Check ($w['dev1'] -eq 'not-on-bus') "#1164: a running seat the bus never lists is 'not-on-bus' (got $($w['dev1']))"
$fake.T = 0
$w = Watch-SeatProcesses @('dev1') @() 90 $proc $tick $at -Bus { @{ Online = @('mailbot.dev10', 'Mailbot.Dev1') } }
Check ($w['dev1'] -eq 'not-on-bus') "#1164: mailbot.dev10 (or another casing) online doesn't count for mailbot.dev1 (got $($w['dev1']))"
$fake.T = 0
$bs = @{}
$w = Watch-SeatProcesses @('dev1') @() 90 $proc $tick $at -Bus { @{ Error = 'SYNAPSE_KEY_MAILCRANE isn''t set' } } -BusState $bs
Check ($w['dev1'] -eq 'up-unchecked' -and $bs.Error -match 'isn''t set') "#1164: an unreadable key is 'up-unchecked' with its reason, the process deciding (got $($w['dev1']), '$($bs.Error)')"
$fake.T = 0
$bs = @{}
$w = Watch-SeatProcesses @('dev1') @() 90 $proc $tick $at -Bus { if ($fake.T -ge 60) { @{ Error = 'the bus didn''t answer' } } else { @{ Online = @() } } } -BusState $bs
Check ($w['dev1'] -eq 'up-unchecked' -and $bs.Error -match 'answer') "#1164: a bus that stops answering is 'up-unchecked', never up or not-on-bus on a failed read (got $($w['dev1']))"
$fake.T = 0
$w = Watch-SeatProcesses @('dev1') @() 90 $proc $tick $at -Bus { throw 'boom' }
Check ($w['dev1'] -eq 'up-unchecked') "#1164: a bus read that throws is 'up-unchecked' (got $($w['dev1']))"
$fake.T = 0
$w = Watch-SeatProcesses @('dev1') @() 90 { } $tick $at -Bus { @{ Online = @('mailbot.dev1') } }
Check ($w['dev1'] -eq 'never') "#1164: on the bus but no new process is still 'never' (got $($w['dev1']))"
$fake.T = 0
$reads = @{ N = 0 }
$w = Watch-SeatProcesses @('dev1') @() 90 $proc $tick $at -Bus { $reads.N++; @{ Online = @('mailbot.dev1') } }
Check ($w['dev1'] -eq 'up' -and $reads.N -eq 1) "#1164: once a seat is seen on the bus, the bus isn't asked again (got $($w['dev1']), $($reads.N) reads)"

# Get-BusPort: synapse.config.json's server.port, else 4560.
[IO.File]::WriteAllText("$tmp\synapse.config.json", '{"server":{"host":"127.0.0.1","port":4999}}', $utf8)
[IO.File]::WriteAllText("$tmp\bad.config.json", '{"server":{"port":"x"}}', $utf8)
Check ((Get-BusPort "$tmp\synapse.config.json") -eq 4999 -and (Get-BusPort "$tmp\bad.config.json") -eq 4560 -and (Get-BusPort "$tmp\missing.json") -eq 4560) '#1164: the bus port is server.port, else 4560'

# Get-BusOnline against a fake bus on a loopback socket: the key goes only in the X-Dev-Key header, and
# never into the output, a reason, or any process's command line.
$sentinel = "fake-bus-key-$([guid]::NewGuid().ToString('N'))"
$keyVar = 'MAILCRANE_TEST_BUS_KEY'
[Environment]::SetEnvironmentVariable($keyVar, $sentinel, 'Process')
function Invoke-FakeBus([string] $Status, [string] $Body, [scriptblock] $Call) {
    $listener = New-Object Net.Sockets.TcpListener ([Net.IPAddress]::Loopback), 0
    $listener.Start()
    $port = $listener.LocalEndpoint.Port
    $seen = [hashtable]::Synchronized(@{})
    $ps = [powershell]::Create().AddScript({
            param($listener, $sentinel, $status, $body, $seen)
            $client = $listener.AcceptTcpClient()
            $stream = $client.GetStream()
            $reader = New-Object IO.StreamReader($stream, [Text.Encoding]::ASCII)
            $lines = @()
            while ($line = $reader.ReadLine()) { $lines += $line }
            $seen.RequestLine = $lines[0]
            $seen.KeyHeader = @($lines | Where-Object { $_ -ceq "X-Dev-Key: $sentinel" }).Count
            $seen.KeyElsewhere = @($lines | Where-Object { $_.Contains($sentinel) -and $_ -cne "X-Dev-Key: $sentinel" }).Count
            $seen.Project = @($lines | Where-Object { $_ -ceq 'X-Dev-Project: mailcrane' }).Count
            # While the call waits for this answer, no process may carry the key on its command line.
            $seen.InCommandLines = @(Get-CimInstance Win32_Process | Where-Object { $_.CommandLine -and $_.CommandLine.Contains($sentinel) }).Count
            $bytes = [Text.Encoding]::UTF8.GetBytes($body)
            $head = [Text.Encoding]::ASCII.GetBytes("HTTP/1.1 $status`r`nContent-Type: application/json`r`nContent-Length: $($bytes.Length)`r`nConnection: close`r`n`r`n")
            $stream.Write($head, 0, $head.Length)
            $stream.Write($bytes, 0, $bytes.Length)
            $stream.Flush()
            $client.Close()
        }).AddArgument($listener).AddArgument($sentinel).AddArgument($Status).AddArgument($Body).AddArgument($seen)
    $async = $ps.BeginInvoke()
    try { $out = @(& $Call $port *>&1 | ForEach-Object { $_ }) }
    finally { [void] $async.AsyncWaitHandle.WaitOne(15000); $ps.Dispose(); $listener.Stop() }
    return @{ Out = $out; Seen = $seen }
}
$ok = Invoke-FakeBus '200 OK' '{"online":["mailbot.lead","mailbot.dev1"],"connections":{}}' { param($p) Get-BusOnline $keyVar $p 15000 }
$res = $ok.Out | Where-Object { $_ -is [hashtable] } | Select-Object -First 1
Check (($res.Online -join ',') -eq 'mailbot.lead,mailbot.dev1' -and -not $res.Error) "#1164: Get-BusOnline reads the bus's online list (got '$($res.Online -join ',')', '$($res.Error)')"
Check ($ok.Seen.RequestLine -like 'GET /api/status HTTP/1.1' -and $ok.Seen.KeyHeader -eq 1 -and $ok.Seen.Project -eq 1 -and $ok.Seen.KeyElsewhere -eq 0) "#1164: the key is sent once, only as X-Dev-Key, to /api/status with X-Dev-Project (got '$($ok.Seen.RequestLine)', key $($ok.Seen.KeyHeader), elsewhere $($ok.Seen.KeyElsewhere), project $($ok.Seen.Project))"
Check ($ok.Seen.InCommandLines -eq 0) "#1164: no process's command line carries the key during the call (got $($ok.Seen.InCommandLines))"
$denied = Invoke-FakeBus '401 Unauthorized' '{"error":"unauthorized"}' { param($p) $bs = @{}; $null = Watch-SeatProcesses @('dev1') @() 0 { New-SeatProc 71 'dev1' } $tick $at -Bus { Get-BusOnline $keyVar $p 15000 } -BusState $bs; Write-Host "verdict: $($bs.Error)"; $bs }
$text = ($denied.Out | Out-String) + (($denied.Out | Where-Object { $_ -is [hashtable] }) | ForEach-Object { $_.Error })
Check ($text -match 'HTTP 401' -and -not $text.Contains($sentinel)) "#1164: a refused key is a reason with the HTTP status, and nothing printed carries the key (got '$($text.Trim())')"
$closed = New-Object Net.Sockets.TcpListener ([Net.IPAddress]::Loopback), 0
$closed.Start(); $closedPort = $closed.LocalEndpoint.Port; $closed.Stop()
$none = Get-BusOnline $keyVar $closedPort 3000
Check ($none.Error -match "didn't answer" -and -not "$($none.Error)".Contains($sentinel)) "#1164: a bus that doesn't answer gives a reason, without the key (got '$($none.Error)')"
[Environment]::SetEnvironmentVariable($keyVar, $null, 'Process')
$unset = Get-BusOnline $keyVar $closedPort 3000
Check ($unset.Error -match "$keyVar isn't set") "#1164: an unset key gives 'couldn't tell', with the variable's name (got '$($unset.Error)')"

Check ((Get-SeatWaitSeconds '') -eq 90 -and (Get-SeatWaitSeconds '30') -eq 30 -and (Get-SeatWaitSeconds '90s' 3>$null) -eq 90 -and (Get-SeatWaitSeconds '-5' 3>$null) -eq 90 -and (Get-SeatWaitSeconds 'Infinity' 3>$null) -eq 90 -and (Get-SeatWaitSeconds '9e9' 3>$null) -eq 90 -and (Get-SeatWaitSeconds '200') -eq 200 -and (Get-SeatWaitSeconds '600' 3>$null) -eq 90) 'the wait is 90 s unless MAILCRANE_CONNECT_WAIT_SECONDS is a number from 1 to 200'

Remove-Item -Recurse -Force $tmp -ErrorAction SilentlyContinue
if ($failed -gt 0) { Write-Host "$failed check(s) failed"; exit 1 }
Write-Host 'all checks passed'
exit 0
