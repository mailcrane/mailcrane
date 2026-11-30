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

# #1074: waiting for a started seat to connect, with a fake clock (3 s a poll) and a fake online list.
$fake = @{ T = 0.0 }
$tick = { param($sec) $fake.T += $sec }
$at = { $fake.T }
$fake.T = 0
$left = Wait-SeatsConnected @('dev1') 90 { if ($fake.T -ge 10) { , @('mailbot.lead', 'mailbot.dev1') } else { , @('mailbot.lead') } } $tick $at
Check ($left.Count -eq 0 -and $fake.T -ge 10 -and $fake.T -lt 15) "a seat connected at 10 s is seen by the next poll (left '$($left -join ',')', at $($fake.T) s)"
$fake.T = 0
$left = Wait-SeatsConnected @('dev1', 'review') 90 { , @('mailbot.review') } $tick $at
Check (($left -join ',') -eq 'dev1' -and $fake.T -ge 90 -and $fake.T -lt 94) "a seat never connected is reported after 90 s, the other not (left '$($left -join ',')', at $($fake.T) s)"
$fake.T = 0
$left = Wait-SeatsConnected @('dev1') 90 { $null } $tick $at
Check (($left -join ',') -eq 'dev1') "an unreadable bus status counts as not connected (left '$($left -join ',')')"
$fake.T = 0
$left = Wait-SeatsConnected @('dev1') 90 { , @('mailbot.dev10', 'mailbot.dev1.2') } $tick $at
Check ($left.Count -eq 0 -and $fake.T -eq 0) "a suffixed mailbot.dev1.2 counts, at once (left '$($left -join ',')', at $($fake.T) s)"
$fake.T = 0
$left = Wait-SeatsConnected @('dev1') 90 { , @('mailbot.dev10') } $tick $at
Check (($left -join ',') -eq 'dev1') "mailbot.dev10 isn't mailbot.dev1 (left '$($left -join ',')')"
# The status source: the script's JSON, its online list; a failed script or no list is $null.
$statusScript = Join-Path $tmp 'status.ps1'
Set-Content -LiteralPath $statusScript -Value "'{""online"":[""mailbot.lead"",""mailbot.dev2""],""developers"":[]}'"
$env:MAILCRANE_BUS_STATUS_SCRIPT = $statusScript
$on = Get-OnlineSeats $tmp
Check (($on -join ',') -eq 'mailbot.lead,mailbot.dev2') "the online list is read from the bus status (got '$($on -join ',')')"
Set-Content -LiteralPath $statusScript -Value "'{""error"":""unauthorized""}'"
Check ($null -eq (Get-OnlineSeats $tmp)) 'a status without an online list (unauthorized) is $null'
Set-Content -LiteralPath $statusScript -Value 'exit 1'
Check ($null -eq (Get-OnlineSeats $tmp)) 'a failed status read is $null'
Remove-Item Env:MAILCRANE_BUS_STATUS_SCRIPT
# The key as the Synapse client finds it: the environment first, then .env (comments, export, quotes).
[IO.File]::WriteAllText((Join-Path $tmp '.env'), "# a comment`nOTHER=x`nexport FLEET_TEST_KEY = 'from-file'`n", $utf8)
Check ((Get-SynapseEnv 'FLEET_TEST_KEY' $tmp) -eq 'from-file') "the key is read from .env, unquoted (got '$(Get-SynapseEnv 'FLEET_TEST_KEY' $tmp)')"
$env:FLEET_TEST_KEY = 'from-env'
Check ((Get-SynapseEnv 'FLEET_TEST_KEY' $tmp) -eq 'from-env') 'the environment comes first'
Remove-Item Env:FLEET_TEST_KEY
Check ((Get-SynapseEnv 'MISSING_KEY' $tmp) -eq '') 'a key in neither is empty'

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
Check (($attended -join ' ') -notmatch '--settings|--resume') 'attended: no --settings or --resume'
$settings = 'C:\Repo Path\.worktrees\unattended-dev1.settings.json'
$un = Get-SeatClaudeArgs 'dev1' 'mailcrane-dev' 'auto' 'sonnet' $settings 'aaa'
Check (($un -join ' ') -notmatch 'dangerously|channels') 'unattended: no development-channels flag'
Check (($un -join '|') -eq "--agent|mailcrane-dev|-n|mailbot.dev1|--permission-mode|auto|--autocompact|200000|--model|sonnet|--settings|$settings|--resume|aaa") "unattended: the exact arguments (got $($un -join '|'))"
# #1092: every seat compacts at 200k tokens (attended too, after the channels flag's list); docs, spec and
# coach run on sonnet with qa, while dev, review and lead keep the account default.
$at = Get-SeatClaudeArgs 'docs' 'mailcrane-docs' 'auto' 'sonnet'
Check (($at -join '|') -eq '--dangerously-load-development-channels|server:synapse|--agent|mailcrane-docs|-n|mailbot.docs|--permission-mode|auto|--autocompact|200000|--model|sonnet') "attended: --autocompact 200000 after the channels flag (got $($at -join '|'))"
foreach ($seat in 'qa', 'docs', 'spec', 'coach') { Check ((Get-SeatModel $seat) -eq 'sonnet') "$seat runs on sonnet (got '$(Get-SeatModel $seat)')" }
foreach ($seat in 'lead', 'dev1', 'dev2', 'dev3', 'review') { Check (-not (Get-SeatModel $seat)) "$seat keeps the account default (got '$(Get-SeatModel $seat)')" }
$fresh = Get-SeatClaudeArgs 'dev1' 'mailcrane-dev' 'auto' '' $settings ''
Check (($fresh -join ' ') -notmatch '--resume') 'unattended without a unique session: no --resume'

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
[IO.File]::WriteAllText("$bin\claude.ps1", "ConvertTo-Json -InputObject @(`$args) | Set-Content -Encoding UTF8 -LiteralPath '$argsFile'`n(Get-ChildItem Env: | Where-Object { `$_.Name -like 'CLAUDE*' } | ForEach-Object { `$_.Name }) -join ',' | Set-Content -Encoding UTF8 -LiteralPath '$envFile'`n", $utf8)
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

Remove-Item -Recurse -Force $tmp -ErrorAction SilentlyContinue
if ($failed -gt 0) { Write-Host "$failed check(s) failed"; exit 1 }
Write-Host 'all checks passed'
exit 0
