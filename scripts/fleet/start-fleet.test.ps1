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
$sd = Get-SessionDir 'C:\Users\Alex\Documents\mailcrane\.worktrees\docs' 'X:\cfg'
Check ($sd -eq 'X:\cfg\projects\C--Users-Alex-Documents-mailcrane--worktrees-docs') "the session folder is the path with every non-alphanumeric as '-' (got $sd)"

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
Check ((Find-NamedSessions $sessions 'mailbot.dev1').Count -eq 2) 'two sessions with the name are both found (so neither is resumed)'
Check ((Find-NamedSessions (Join-Path $tmp 'none') 'mailbot.dev1').Count -eq 0) 'no session folder: no sessions'

# The arguments.
$attended = Get-SeatClaudeArgs 'dev1' 'mailcrane-dev' 'auto' ''
Check ($attended[0] -eq '--dangerously-load-development-channels' -and $attended[1] -eq 'server:synapse' -and $attended[2] -eq '--agent') 'attended: the channels flag first, then an ordinary option'
Check (($attended -join ' ') -notmatch '--settings|--resume') 'attended: no --settings or --resume'
$settings = 'C:\Repo Path\.worktrees\unattended-dev1.settings.json'
$un = Get-SeatClaudeArgs 'dev1' 'mailcrane-dev' 'auto' 'sonnet' $settings 'aaa'
Check (($un -join ' ') -notmatch 'dangerously|channels') 'unattended: no development-channels flag'
Check (($un -join '|') -eq "--agent|mailcrane-dev|-n|mailbot.dev1|--permission-mode|auto|--model|sonnet|--settings|$settings|--resume|aaa") "unattended: the exact arguments (got $($un -join '|'))"
$fresh = Get-SeatClaudeArgs 'dev1' 'mailcrane-dev' 'auto' '' $settings ''
Check (($fresh -join ' ') -notmatch '--resume') 'unattended without a unique session: no --resume'

# The refusals.
$now = [datetime]'2026-11-29T16:00:00Z'
Check ((Get-UnattendedRefusal 'lead' $false '' $null $now) -match "lead doesn't restart itself") 'never the lead'
Check ((Get-UnattendedRefusal 'dev1' $true '' $null $now) -match 'is running') 'never a running seat'
Check ((Get-UnattendedRefusal 'dev1' $false 'mailbot.dev1' $null $now) -match 'heavy-job mutex') 'never the heavy-job holder'
Check ($null -eq (Get-UnattendedRefusal 'dev1' $false 'mailbot.dev2' $null $now)) "another seat's heavy job doesn't stop it"
Check ((Get-UnattendedRefusal 'dev1' $false '' $now.AddMinutes(-30) $now) -match 'at most once an hour') 'not twice within an hour'
Check ($null -eq (Get-UnattendedRefusal 'dev1' $false '' $now.AddMinutes(-61) $now)) 'again after an hour'
$state = Join-Path $tmp 'unattended-restarts.json'
[IO.File]::WriteAllText($state, '{"dev1":"2026-11-29T15:30:00.0000000Z"}', $utf8)
Check ((Get-LastUnattendedRestart $state 'dev1') -eq ([datetime]'2026-11-29T15:30:00Z').ToUniversalTime()) 'the last restart is read back'
Check ($null -eq (Get-LastUnattendedRestart $state 'dev2')) 'a seat never restarted has no time'

# The window's script against a fake claude, which writes what it got to a file.
$bin = Join-Path $tmp 'bin'
New-Item -ItemType Directory -Force -Path $bin | Out-Null
$argsFile = Join-Path $tmp 'claude-args.json'
[IO.File]::WriteAllText("$bin\claude.ps1", "ConvertTo-Json -InputObject @(`$args) | Set-Content -Encoding UTF8 -LiteralPath '$argsFile'`n", $utf8)
$prompt = $loop + $unattendedNote
$command = New-SeatWindowCommand 'dev1' $un $prompt "C:\it's\target-dev1"
$encoded = [Convert]::ToBase64String([Text.Encoding]::Unicode.GetBytes("`$ProgressPreference = 'SilentlyContinue'`n`$env:PATH = '$bin;' + `$env:PATH`n" + $command))
& powershell.exe -NoProfile -ExecutionPolicy Bypass -EncodedCommand $encoded | Out-Null
$got = if (Test-Path $argsFile) { @(Get-Content -Raw $argsFile | ConvertFrom-Json) | ForEach-Object { $_ } } else { @() }
$want = @($un) + @($prompt)
Check ((@($got) -join '|') -eq ($want -join '|')) "the fake claude got exactly the arguments, the prompt last (got $(@($got) -join '|'))"
Check ($prompt -match 'dev_msg_history' -and $prompt -match '600 s') 'the unattended prompt says to poll dev_msg_history, at most 600 s apart'
Check (@($got | Where-Object { $_ -match 'channels' }).Count -eq 0) 'no channels flag reaches claude'

Remove-Item -Recurse -Force $tmp -ErrorAction SilentlyContinue
if ($failed -gt 0) { Write-Host "$failed check(s) failed"; exit 1 }
Write-Host 'all checks passed'
exit 0
