<#
.SYNOPSIS
Tests start-fleet.ps1's unattended restart (#984): the session lookup, the claude arguments, the
refusals, and the window's script run against a fake claude that records what it was given.
#>
. (Join-Path $PSScriptRoot 'git-clean-env.ps1')
$null = Clear-GitEnv   # a hook's GIT_DIR and friends would send this test's git calls to the real repository (#2392)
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

# #1234: four always-on seats by default; the other roles stay startable with -Seats and -Restart.
Check (($Seats -join ',') -eq 'lead,dev1,review,qa') "the default seats are lead, dev1, review and qa (got '$($Seats -join ',')')"
foreach ($seat in 'dev2', 'dev3', 'spec', 'docs', 'coach') { Check ($roles.ContainsKey($seat)) "$seat is still a role -Seats and -Restart take" }
# #1234: a normal start creates the sub-agents' worktrees no seat takes; -Restart creates none.
$subs = Get-SubAgentWorktrees @('lead', 'dev1', 'review', 'qa') ''
Check (($subs -join ',') -eq 'dev2,dev3,spec,docs,coach') "a default start creates the sub-agents' worktrees (got '$($subs -join ',')')"
$subs = Get-SubAgentWorktrees @('dev2', 'docs') ''
Check (($subs -join ',') -eq 'dev3,spec,coach') "a seat started on its own isn't created twice (got '$($subs -join ',')')"
Check ((Get-SubAgentWorktrees @('dev1') 'dev1').Count -eq 0) '-Restart creates no sub-agent worktree'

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

# #1299: each seat hears only its own Synapse channels, through an MCP config of its own: the project's
# synapse server (and nothing else) with the seat's --channels appended.
$mcpDir = Join-Path $tmp 'mcp dir with spaces'
New-Item -ItemType Directory -Force -Path $mcpDir | Out-Null
$projectMcpFile = Join-Path $mcpDir '.mcp.json'
[IO.File]::WriteAllText($projectMcpFile, '{"mcpServers":{"other":{"command":"x","args":["y"]},"synapse":{"type":"stdio","command":"node","args":["C:/S/client/index.js","--project","mailcrane","--developer","mailbot"],"env":{"SYNAPSE_HOME":"C:/S"}}}}', $utf8)
$expectChannels = @{ lead = 'all'; dev1 = 'code,build,tasks,alerts,dev1,dev2,dev3'; review = 'code,review,alerts'; qa = 'qa,build,alerts'
    dev2 = 'code,build,tasks,alerts,dev2'; dev3 = 'code,build,tasks,alerts,dev3'; docs = 'code,build,tasks,alerts,qa,docs'
    spec = 'tasks,alerts,spec'; coach = 'all' }
foreach ($seat in $expectChannels.Keys) {
    Check ((Get-SeatChannels $seat) -eq $expectChannels[$seat]) "$seat hears $($expectChannels[$seat]) (got $(Get-SeatChannels $seat))"
    $seatMcp = Get-SeatMcpPath $seat $mcpDir
    Check ($seatMcp -eq (Join-Path $mcpDir "mailcrane\mcp-$seat.json")) "$seat's MCP config is mailcrane\mcp-$seat.json under the base (got $seatMcp)"
    $cfg = Get-SeatMcpConfig $seat $projectMcpFile | ConvertFrom-Json
    $names = @($cfg.mcpServers.PSObject.Properties | ForEach-Object { $_.Name })
    Check (($names -join ',') -eq 'synapse') "${seat}: only the synapse server is copied (got $($names -join ','))"
    $sa = @($cfg.mcpServers.synapse.args)
    Check (($sa -join '|') -eq "C:/S/client/index.js|--project|mailcrane|--developer|mailbot|--channels|$($expectChannels[$seat])") "${seat}: the synapse args end with its --channels (got $($sa -join '|'))"
    Check ($cfg.mcpServers.synapse.command -eq 'node' -and $cfg.mcpServers.synapse.type -eq 'stdio' -and $cfg.mcpServers.synapse.env.SYNAPSE_HOME -eq 'C:/S') "${seat}: the synapse command, type and env are kept"
    foreach ($un in $false, $true) {
        $sargs = Get-SeatClaudeArgs $seat $roles[$seat] 'auto' '' $seatFile '' $un $seatMcp
        $at = [array]::IndexOf($sargs, '--mcp-config')
        Check ($sargs -contains '--strict-mcp-config' -and $at -ge 0 -and $sargs[$at + 1] -eq $seatMcp) "${seat} (unattended: $un): --strict-mcp-config --mcp-config <its own file> (got $($sargs -join '|'))"
    }
}
# A --channels already in .mcp.json is replaced: the client reads the first one it's given.
[IO.File]::WriteAllText($projectMcpFile, '{"mcpServers":{"synapse":{"command":"node","args":["i.js","--channels","all","--channels=all","--project","m"]}}}', $utf8)
$sa = @((Get-SeatMcpConfig 'qa' $projectMcpFile | ConvertFrom-Json).mcpServers.synapse.args)
Check (($sa -join '|') -eq 'i.js|--project|m|--channels|qa,build,alerts') "an existing --channels is dropped (got $($sa -join '|'))"
# No synapse server, or no file: a clear error, so start-fleet stops before any window opens.
[IO.File]::WriteAllText($projectMcpFile, '{"mcpServers":{"other":{"command":"x"}}}', $utf8)
$err = ''; try { $null = Get-SeatMcpConfig 'qa' $projectMcpFile } catch { $err = $_.Exception.Message }
Check ($err -match 'no synapse server') "no synapse server: a clear error (got '$err')"
$err = ''; try { $null = Get-SeatMcpConfig 'qa' (Join-Path $mcpDir 'missing.json') } catch { $err = $_.Exception.Message }
Check ($err -match 'is missing') "no .mcp.json: a clear error (got '$err')"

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
# -Unresponsive (#1821): a running seat that doesn't answer, each refusal on its own.
$win = @{ window = 10; claude = 11 }
$w1 = [datetime]'2026-12-10T01:08:00Z'; $w2 = [datetime]'2026-12-10T03:40:00Z'
$wakes = [datetime[]]@($w1.ToUniversalTime(), $w2.ToUniversalTime())
$quiet = @{ Read = $true; At = $null; Pr = 0 }
$now2 = ([datetime]'2026-12-10T04:00:00Z').ToUniversalTime()
$ur = { param($Seat = 'dev1', $Window = $win, $W = $wakes, $Push = $quiet, $Board = 'none', $Heavy = @(''), $Last = $null, $Wt = $true)
    Get-UnresponsiveRefusal $Seat $Window $W $Push $Board $Heavy $Last $now2 $Wt }
Check ($null -eq (& $ur)) 'an unresponsive seat with all the evidence may restart'
Check ((& $ur -Seat 'lead') -match "lead doesn't restart itself") 'unresponsive: never the lead'
Check ((& $ur -Window $null) -match 'drop -Unresponsive') 'unresponsive: not without its one start-fleet window'
Check ((& $ur -W ([datetime[]]@($w2.ToUniversalTime()))) -match 'at least 2 unanswered wakes') 'unresponsive: one wake is not enough'
Check ((& $ur -W ([datetime[]]@($w2.ToUniversalTime().AddMinutes(-29), $w2.ToUniversalTime()))) -match '30 minutes apart') 'unresponsive: wakes under 30 minutes apart'
Check ($null -eq (& $ur -W ([datetime[]]@($w2.ToUniversalTime(), $w2.ToUniversalTime().AddMinutes(-30))))) 'unresponsive: exactly 30 minutes, in any order, is enough'
Check ((& $ur -W ([datetime[]]@($w1.ToUniversalTime(), $now2.AddMinutes(5)))) -match 'in the future') 'unresponsive: a wake in the future (a local time passed as UTC)'
Check ((& $ur -Board $null) -match 'pass -LastBoardChange') 'unresponsive: the board change must be passed'
Check ((& $ur -Board $w1.ToUniversalTime().AddMinutes(1)) -match 'changed the board') 'unresponsive: a board change after the first wake'
Check ($null -eq (& $ur -Board $w1.ToUniversalTime().AddMinutes(-1))) 'unresponsive: a board change before the first wake is fine'
Check ((& $ur -Push @{ Read = $false; At = $null; Pr = 0 }) -match "couldn't all be read") 'unresponsive: GitHub unreadable'
Check ((& $ur -Push @{ Read = $true; At = $w1.ToUniversalTime().AddMinutes(10); Pr = 1612 }) -match 'may be working: .* on #1612') 'unresponsive: a push after the first wake'
Check ($null -eq (& $ur -Push @{ Read = $true; At = $w1.ToUniversalTime().AddMinutes(-10); Pr = 1612 })) 'unresponsive: a push before the first wake is fine'
Check ((& $ur -Heavy @('dev1')) -match 'heavy-job mutex') 'unresponsive: never the heavy-job holder'
Check ((& $ur -Wt $false) -match 'worktree is gone') 'unresponsive: never into a missing worktree'
Check ((& $ur -Last $now2.AddMinutes(-59)) -match 'at most once an hour') 'unresponsive: not twice within an hour'
Check ($null -eq (& $ur -Last $now2.AddMinutes(-61))) 'unresponsive: again after an hour'
# Times the lead passes: UTC with or without a zone, never local time; nonsense is refused.
Check ((ConvertTo-UtcTime '2026-12-10T01:08Z') -eq $w1.ToUniversalTime()) 'a Z time is read as UTC'
Check ((ConvertTo-UtcTime '2026-12-10 01:08') -eq $w1.ToUniversalTime()) 'a time with no zone is UTC'
Check ((ConvertTo-UtcTime '2026-12-10T02:08+01:00') -eq $w1.ToUniversalTime()) 'an offset is converted'
Check ($null -eq (ConvertTo-UtcTime 'soon')) 'not a time'
Check ((& $ur -W ([datetime[]]@($now2.AddMinutes(-200), $now2.AddMinutes(-91)))) -match 'over 90 minutes old') 'unresponsive: old wakes (yesterday''s) say nothing about now'
# The seat's pushes (#1821 self-review): GitHub's pushedDate is always null, so CI runs carry the push time.
$since = $w1.ToUniversalTime()
$pr = { param($n, $body, $branch, $updated, $nodes = @()) [pscustomobject]@{ number = $n; body = $body; headRefName = $branch; updatedAt = $updated; timelineItems = [pscustomobject]@{ nodes = $nodes } } }
$commit = { param($at) [pscustomobject]@{ commit = [pscustomobject]@{ pushedDate = $null; committedDate = $at } } }
$run = { param($branch, $at, $name = 'CI') [pscustomobject]@{ name = $name; head_branch = $branch; created_at = $at } }
$prs = @(
    (& $pr 1 "x`nOwner: mailbot.dev1`n" 'b1' '2026-12-10T01:20:00Z' @((& $commit '2026-12-10T01:00:00Z'), [pscustomobject]@{ createdAt = '2026-12-10T00:14:00Z' })),
    (& $pr 2 'Owner: mailbot.dev10' 'b2' '2026-12-10T03:00:00Z' @([pscustomobject]@{ createdAt = '2026-12-10T03:00:00Z' })),
    (& $pr 3 'Owner: mailbot.dev2' 'b3' '2026-12-10T02:30:00Z' @(& $commit '2026-12-10T02:29:00Z'))
)
$p = Get-SeatPushEvidence @{ Prs = $prs; Runs = @() } @('dev1') $since
Check ($p.Read -and $p.Pr -eq 1 -and $p.At -eq ([datetime]'2026-12-10T01:00:00Z').ToUniversalTime()) "with no CI run, dev1's newest is #1's commit time, not dev10's (got #$($p.Pr) $($p.At))"
$p = Get-SeatPushEvidence @{ Prs = $prs; Runs = @((& $run 'b1' '2026-12-10T01:20:00Z')) } @('dev1') $since
Check ($p.At -eq ([datetime]'2026-12-10T01:20:00Z').ToUniversalTime() -and $p.What -eq 'a CI run') "a commit made before the first wake and pushed after it: the CI run shows the push (got $($p.At) $($p.What))"
Check ($null -ne (& $ur -Push $p)) 'unresponsive: so the restart is refused'
$p = Get-SeatPushEvidence @{ Prs = $prs; Runs = @((& $run 'b1' '2026-12-10T01:20:00Z' 'Fuzz')) } @('dev1') $since
Check ($p.At -eq ([datetime]'2026-12-10T01:00:00Z').ToUniversalTime()) 'only the CI workflow counts as a push'
$p = Get-SeatPushEvidence @{ Prs = $prs; Runs = @((& $run 'b3' '2026-12-10T02:30:00Z')) } (Get-PushOwners 'dev1' @('lead', 'dev1', 'review', 'qa')) $since
Check ($p.Pr -eq 3) "dev1's sub-agent PR (Owner: mailbot.dev2) counts for dev1 while dev2 isn't a seat (got #$($p.Pr))"
$p = Get-SeatPushEvidence @{ Prs = $prs; Runs = @((& $run 'b3' '2026-12-10T02:30:00Z')) } (Get-PushOwners 'dev1' @('dev1', 'dev2')) $since
Check ($p.Pr -eq 1) "but not while dev2 runs as a seat of its own (got #$($p.Pr))"
Check ((@(Get-PushOwners 'qa' @()) -join ',') -eq 'qa') 'other seats count only their own PRs'
$p = Get-SeatPushEvidence @{ Prs = $prs; Runs = @((& $run 'new-branch' '2026-12-10T03:00:00Z')) } @('qa') $since
Check ($p.At -eq ([datetime]'2026-12-10T03:00:00Z').ToUniversalTime() -and $p.What -match 'new-branch') "a CI run on a branch whose PR wasn't read counts, as nobody's (got $($p.What))"
$p = Get-SeatPushEvidence @{ Prs = $prs; Runs = @((& $run 'b2' '2026-12-10T03:00:00Z')) } @('qa') $since
Check ($p.Read -and $null -eq $p.At) "another seat's CI run doesn't count, and a seat with no PR reads as read"
Check (-not (Get-SeatPushEvidence $null @('dev1') $since).Read) 'GitHub unreadable: not read'
Check (-not (Get-SeatPushEvidence @{ Prs = $prs; Runs = $null } @('dev1') $since).Read) 'CI runs unreadable: not read'
# #1832 review: a reused branch name. The newer PR (another seat's) and an older one of dev1's on 'b1':
# the CI run on b1 is still dev1's, whichever comes first.
$reused = @((& $pr 9 'Owner: mailbot.qa' 'b1' '2026-12-10T02:40:00Z'), $prs[0])
$p = Get-SeatPushEvidence @{ Prs = $reused; Runs = @((& $run 'b1' '2026-12-10T02:45:00Z')) } @('dev1') $since
Check ($p.Pr -eq 1 -and $p.What -eq 'a CI run') "a CI run on a branch with an older PR of the seat's counts (got #$($p.Pr) $($p.What))"
$p = Get-SeatPushEvidence @{ Prs = @($prs[0], (& $pr 9 'Owner: mailbot.qa' 'b1' '2026-12-10T00:40:00Z')); Runs = @((& $run 'b1' '2026-12-10T02:45:00Z')) } @('dev1') $since
Check ($p.Pr -eq 1 -and $p.What -eq 'a CI run') "and an older PR of another seat's doesn't hide it (got #$($p.Pr) $($p.What))"
$many = @(1..100 | ForEach-Object { & $pr $_ 'Owner: mailbot.qa' "x$_" '2026-12-10T02:00:00Z' })
Check (-not (Get-SeatPushEvidence @{ Prs = $many; Runs = @() } @('dev1') $since).Read) 'over 100 PRs changed since the first wake: not all read'
$many[-1].updatedAt = '2026-12-10T00:00:00Z'
Check ((Get-SeatPushEvidence @{ Prs = $many; Runs = @() } @('dev1') $since).Read) 'the 100th changed before the first wake: all were read'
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
$prompt = $loop + (Get-UnattendedNote 'dev1')
$command = New-SeatWindowCommand 'dev1' $un $prompt "C:\it's\target-dev1"
Check ((Get-Content -Raw (Join-Path $PSScriptRoot 'start-fleet.ps1')) -match 'trusted copy of scripts/fleet is \$trustedUsable') 'the seat''s start prompt names the trusted folder in full'
Check ($command -match [regex]::Escape("`$env:MAILCRANE_FLEET_TRUSTED = '$(Get-TrustedFleetScripts)'")) 'a seat window exports the trusted copy''s scripts folder as MAILCRANE_FLEET_TRUSTED'
$kept = $env:MAILCRANE_TRUSTED_DIR; $env:MAILCRANE_TRUSTED_DIR = 'C:\Users\Jane Doe\fleet-trusted'
Check ((New-SeatWindowCommand 'dev1' @('--agent', 'x') 'p' 'C:\t') -match [regex]::Escape("`$env:MAILCRANE_FLEET_TRUSTED = ''")) 'an unusable folder exports an empty MAILCRANE_FLEET_TRUSTED'
$env:MAILCRANE_TRUSTED_DIR = $kept
$encoded = [Convert]::ToBase64String([Text.Encoding]::Unicode.GetBytes("`$ProgressPreference = 'SilentlyContinue'`n`$env:PATH = '$bin;' + `$env:PATH`n" + $command))
# #1009: the window inherits a parent Claude session's variables (start-fleet run from the lead's shell).
$inherited = [ordered]@{ CLAUDE_CODE_CHILD_SESSION = 'parent'; CLAUDECODE = '1'; CLAUDE_CODE_SESSION_ID = 'x'; CLAUDE_CODE_MESSAGING_TOKEN = 't'; CLAUDE_PID = '1'; CLAUDE_CODE_USE_POWERSHELL_TOOL = '1'; CLAUDE_CODE_GIT_BASH_PATH = 'C:\Git\bin\bash.exe' }
$saved = @{}
foreach ($k in $inherited.Keys) { $saved[$k] = [Environment]::GetEnvironmentVariable($k); [Environment]::SetEnvironmentVariable($k, $inherited[$k]) }
# #2014: a seat's window clears its own wake-gate state, so the first check after a restart is CHANGED.
$wakeLocal = Join-Path $tmp 'localappdata'
New-Item -ItemType Directory -Force -Path (Join-Path $wakeLocal 'mailcrane') | Out-Null
foreach ($n in 'wake-gate-dev1.json', 'wake-gate-dev1.pending.json', 'wake-gate-dev2.json') { Set-Content -LiteralPath (Join-Path $wakeLocal "mailcrane\$n") -Value '{}' }
$savedLocal = $env:LOCALAPPDATA
$env:LOCALAPPDATA = $wakeLocal
try { & powershell.exe -NoProfile -ExecutionPolicy Bypass -EncodedCommand $encoded | Out-Null }
finally { $env:LOCALAPPDATA = $savedLocal; foreach ($k in $inherited.Keys) { [Environment]::SetEnvironmentVariable($k, $saved[$k]) } }
Check (-not (Test-Path (Join-Path $wakeLocal 'mailcrane\wake-gate-dev1.json')) -and -not (Test-Path (Join-Path $wakeLocal 'mailcrane\wake-gate-dev1.pending.json')) -and (Test-Path (Join-Path $wakeLocal 'mailcrane\wake-gate-dev2.json'))) "a seat window clears its own wake-gate state and no other seat's (#2014)"
$claudeEnv = if (Test-Path $envFile) { "$(Get-Content -Raw $envFile)".Trim() -split ',' } else { @('<none recorded>') }
Check (@($claudeEnv | Where-Object { $_ -in 'CLAUDE_CODE_CHILD_SESSION', 'CLAUDECODE', 'CLAUDE_CODE_SESSION_ID', 'CLAUDE_CODE_MESSAGING_TOKEN', 'CLAUDE_PID' }).Count -eq 0) "a parent Claude session's variables don't reach the seat's claude (got $($claudeEnv -join ','))"
Check ($claudeEnv -contains 'CLAUDE_CODE_USE_POWERSHELL_TOOL' -and $claudeEnv -contains 'CLAUDE_CODE_GIT_BASH_PATH') "settings set on purpose (the PowerShell tool, Git Bash's path) do reach it (got $($claudeEnv -join ','))"
$got = if (Test-Path $argsFile) { @(Get-Content -Raw $argsFile | ConvertFrom-Json) | ForEach-Object { $_ } } else { @() }
$want = @($un) + @($prompt)
Check ((@($got) -join '|') -eq ($want -join '|')) "the fake claude got exactly the arguments, the prompt last (got $(@($got) -join '|'))"
Check ($prompt -match 'dev_msg_history' -and $prompt -match '600 s') 'the unattended prompt says to poll dev_msg_history, at most 600 s apart'
# #1343: an unattended seat reads history for its own channels and direct only, one call per channel.
$noteSeats = @{ dev1 = @('code', 'build', 'tasks', 'alerts', 'dev1', 'dev2', 'dev3'); review = @('code', 'review', 'alerts'); qa = @('qa', 'build', 'alerts')
    docs = @('code', 'build', 'tasks', 'alerts', 'qa', 'docs'); spec = @('tasks', 'alerts', 'spec'); dev2 = @('code', 'build', 'tasks', 'alerts', 'dev2') }
$allChannels = @('code', 'build', 'qa', 'reports', 'tasks', 'alerts', 'lead', 'dev1', 'dev2', 'dev3', 'review', 'windows', 'coach', 'spec', 'docs', 'all', 'direct')
foreach ($seat in $noteSeats.Keys) {
    $note = Get-UnattendedNote $seat
    $named = @([regex]::Matches($note, 'channel: (\w+)') | ForEach-Object { $_.Groups[1].Value })
    Check ((($named | Sort-Object) -join ',') -eq ((@($noteSeats[$seat]) + 'direct' | Sort-Object) -join ',')) "${seat}'s note names exactly its channels and direct (got $($named -join ','))"
    Check ($note -match 'since' -and $note -match 'compact: true' -and $note -match 'last 20 messages' -and $note -match 'Never call it without a channel' -and $note -match '600 s') "${seat}'s note says since, compact, the first-wake-up 20, never call it without a channel, and 600 s"
    foreach ($c in $allChannels) {
        if ($c -ne 'direct' -and $noteSeats[$seat] -notcontains $c) { Check ($note -notmatch "channel: $c\b") "${seat}'s note does not ask for $c" }
    }
    Check ($note -match 'channel: alerts' -and $note -match 'channel: direct') "${seat}'s note reads alerts and direct"
    Check ($note -match 'limit: 200' -and $note -match 'full 200' -and $note -match 'UTC ISO 8601') "${seat}'s note sets limit 200, says to page on a full 200, and gives since as a UTC ISO time"
}
foreach ($seat in 'lead', 'coach') {
    $note = Get-UnattendedNote $seat
    Check ($note -match 'dev_msg_history' -and $note -match 'no channel argument' -and $note -match '600 s' -and $note -notmatch 'channel: ') "$seat reads everything, with no per-channel list"
    Check ($note -match 'no channel argument' -and $note -match 'never the value all') "$seat is told to pass no channel, not the all channel"
}
$odd = Get-UnattendedNote 'dev3'
Check ($odd -match 'channel: dev3' -and $odd -match 'channel: alerts' -and $odd -match 'channel: direct') 'a seat not in the table gets the default list with its own name'
# A channel outside the enum is dropped with a warning, never put in the note.
$savedSeatChannels = $seatChannels['qa']
$seatChannels['qa'] = 'qa,nonsense,alerts'
$warn = @()
$note = Get-UnattendedNote 'qa' -WarningVariable warn -WarningAction SilentlyContinue
$seatChannels['qa'] = $savedSeatChannels
Check ($note -notmatch 'nonsense' -and $note -match 'channel: qa' -and @($warn).Count -eq 1 -and "$warn" -match 'nonsense') 'a channel outside the enum is dropped from the note with a warning'
$srcSf = Get-Content -Raw (Join-Path $PSScriptRoot 'start-fleet.ps1')
Check ($srcSf -notmatch '\$unattendedNote') 'the shared constant is gone: both call sites use Get-UnattendedNote'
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
# #1164: the bus must list a running seat. A fake bus callback stands in for GET /api/status.
$fake.T = 0
$w = Watch-SeatProcesses @('dev1') @() 90 { New-SeatProc 70 'dev1' } $tick $at -Bus { if ($fake.T -ge 30) { @('mailbot.dev1') } else { @('mailbot.lead') } }
Check ($w['dev1'] -eq 'up') "a seat running and online on the bus by 30 s is up (got $($w['dev1']))"
$fake.T = 0
$w = Watch-SeatProcesses @('dev1') @() 90 { if ($fake.T -ge 60) { New-SeatProc 74 'dev1' } } $tick $at -Bus { if ($fake.T -lt 60) { @('mailbot.dev1') } else { @('mailbot.lead') } }
Check ($w['dev1'] -eq 'offbus') "a stale bus entry from before the new process doesn't count (got $($w['dev1']))"
$fake.T = 0
$w = Watch-SeatProcesses @('dev1') @() 90 { New-SeatProc 71 'dev1' } $tick $at -Bus { @('mailbot.lead', 'mailbot.review') }
Check ($w['dev1'] -eq 'offbus') "a running seat the bus never lists is 'offbus' (got $($w['dev1']))"
$fake.T = 0
$w = Watch-SeatProcesses @('dev1') @() 90 { New-SeatProc 72 'dev1' } $tick $at -Bus { @('mailbot.dev10', 'dev1', 'mailbot.dev1x') }
Check ($w['dev1'] -eq 'offbus') "mailbot.dev10 online doesn't count for dev1 (got $($w['dev1']))"
$fake.T = 0
$w = Watch-SeatProcesses @('dev1') @() 90 { New-SeatProc 73 'dev1' } $tick $at -Bus { throw 'SYNAPSE_KEY_MAILCRANE is not set in this shell' }
Check ($w['dev1'] -eq 'up-unchecked' -and $w['_busWhy'] -match 'not set') "an unreadable bus gives 'up-unchecked' with the reason, never 'up' (got $($w['dev1']), '$($w['_busWhy'])')"
$fake.T = 0
$w = Watch-SeatProcesses @('dev1') @() 90 { $null } $tick $at -Bus { @('mailbot.dev1') }
Check ($w['dev1'] -eq 'never') "a seat on the bus without a process is still 'never' (got $($w['dev1']))"
$fake.T = 0; $fake.Calls = 0
$w = Watch-SeatProcesses @('dev1') @() 90 { New-SeatProc 81 'dev1' } $tick $at -Bus { $fake.Calls++; throw 'the bus on port 1 could not be proved (no answer)' }
Check ($fake.Calls -gt 2 -and $w['dev1'] -eq 'up-unchecked') "a proof that only timed out is asked again (got $($fake.Calls) calls)"
# #2169: after the first failed proof the watch asks the bus no more; once every seat is listed it doesn't either.
$fake.T = 0; $fake.Calls = 0
$w = Watch-SeatProcesses @('dev1') @() 90 { New-SeatProc 75 'dev1' } $tick $at -Bus { $fake.Calls++; throw 'the process on port 1 failed the proof of bus' }
Check ($fake.Calls -eq 1 -and $w['dev1'] -eq 'up-unchecked' -and $w['_busWhy'] -match 'failed the proof') "a failed proof ends the bus polling for the run, still reported as up-unchecked (got $($fake.Calls) calls, $($w['dev1']), '$($w['_busWhy'])')"
$fake.T = 0; $fake.Calls = 0
$w = Watch-SeatProcesses @('dev1') @() 90 { New-SeatProc 76 'dev1' } $tick $at -Bus { $fake.Calls++; if ($fake.Calls -eq 1) { @('mailbot.lead') } else { throw 'the process on port 1 failed the proof of bus' } }
Check ($fake.Calls -eq 2 -and $w['dev1'] -eq 'offbus') "a proof that fails after a good read stops the polling too, and an unlisted seat is offbus (got $($fake.Calls) calls, $($w['dev1']))"
$fake.T = 0; $fake.Calls = 0
$w = Watch-SeatProcesses @('dev1') @() 90 { New-SeatProc 77 'dev1' } $tick $at -Bus { $fake.Calls++; throw 'the bus on port 1 did not answer' }
Check ($fake.Calls -gt 2 -and $w['dev1'] -eq 'up-unchecked') "a bus that merely doesn't answer is asked again (got $($fake.Calls) calls)"
$fake.T = 0; $fake.Calls = 0
$w = Watch-SeatProcesses @('dev1', 'review') @() 90 { @((New-SeatProc 78 'dev1'), (New-SeatProc 79 'review')) } $tick $at -Bus { $fake.Calls++; @('mailbot.dev1', 'mailbot.review') }
Check ($fake.Calls -eq 1 -and $w['dev1'] -eq 'up' -and $w['review'] -eq 'up') "once every seat is listed the bus is not asked again (got $($fake.Calls) calls, $($w['dev1']), $($w['review']))"
$fake.T = 0; $fake.Calls = 0
$w = Watch-SeatProcesses @('dev1', 'review') @() 90 { New-SeatProc 80 'dev1' } $tick $at -Bus { $fake.Calls++; @('mailbot.dev1', 'mailbot.review') }
Check ($fake.Calls -gt 2 -and $w['review'] -eq 'never') "while a seat is still unlisted the bus is asked on (got $($fake.Calls) calls)"

# #2641: after a -Restart watch, a running seat must take its first prompt: an assistant entry after the launch.
$fake.T = 0
$m = Wait-SeatsTookPrompt @('dev1') 120 { param($s) $fake.T -ge 60 } $tick $at
Check ($m.Count -eq 0 -and $fake.T -le 65) "a seat that takes its prompt within 120 s is not missing, and polling stops (got $($m.Count) missing at $($fake.T) s)"
$fake.T = 0
$m = Wait-SeatsTookPrompt @('dev1', 'review') 120 { param($s) $s -eq 'review' } $tick $at
Check (($m -join ',') -eq 'dev1' -and $fake.T -eq 120) "a seat that never takes it stays missing, the other doesn't, one 120 s deadline (got '$($m -join ',')' at $($fake.T) s)"
$fake.T = 0
$m = Wait-SeatsTookPrompt @('dev1') 120 { throw 'locked' } $tick $at
Check ($m.Count -eq 1 -and $fake.T -eq 120) "a check that throws counts as not yet, capped at 120 s (got $($fake.T) s)"
$fake.T = 100
$m = Wait-SeatsTookPrompt @('dev1') 120 { $false } $tick $at
Check ($fake.T -eq 220) "the wait counts from its own start (got $($fake.T) s)"
# Test-SeatTookPrompt on real files: the 20 Dec shape (start-up entries only) fails, an assistant entry after the launch passes.
$sess = Join-Path $tmp 'prompt-sessions'
New-Item -ItemType Directory -Force -Path $sess | Out-Null
$launch = [datetime]::UtcNow.AddSeconds(-30)
$iso = { param($d) $d.ToString('yyyy-MM-ddTHH:mm:ss.fffZ') }
$startup = @('{"type":"attachment","timestamp":"' + (& $iso $launch.AddSeconds(2)) + '"}', '{"type":"mode","timestamp":"' + (& $iso $launch.AddSeconds(3)) + '"}')
$old = '{"type":"assistant","timestamp":"' + (& $iso $launch.AddMinutes(-90)) + '"}'
$big = 'x' * 400000
[IO.File]::WriteAllText((Join-Path $sess 'a.jsonl'), ((@('{"type":"user","message":"' + $big + '"}', $old) + $startup) -join "`n") + "`n", $utf8)
Check (-not (Test-SeatTookPrompt $sess $launch)) 'start-up entries and an old assistant entry only: the seat never took its prompt'
Check (-not (Test-SeatTookPrompt (Join-Path $tmp 'no-such-dir') $launch)) 'no session folder: not taken'
[IO.File]::AppendAllText((Join-Path $sess 'a.jsonl'), '{"type":"assistant","timestamp":"' + (& $iso $launch.AddSeconds(20)) + '"}' + "`n", $utf8)
Check (Test-SeatTookPrompt $sess $launch) 'an assistant entry after the launch, at the end of a file larger than the tail read: taken'
[IO.File]::WriteAllText((Join-Path $sess 'a.jsonl'), $old + "`n", $utf8)
(Get-Item (Join-Path $sess 'a.jsonl')).LastWriteTimeUtc = $launch.AddMinutes(-60)
Check (-not (Test-SeatTookPrompt $sess $launch)) 'a file not written since the launch is not read'
# #2736: a session over 20 MB isn't resumed.
$bigDir = Join-Path $tmp 'big-sessions'
New-Item -ItemType Directory -Force -Path $bigDir | Out-Null
$fs = [IO.File]::Create((Join-Path $bigDir 'big.jsonl')); $fs.SetLength(21MB); $fs.Dispose()
$fs = [IO.File]::Create((Join-Path $bigDir 'small.jsonl')); $fs.SetLength(5MB); $fs.Dispose()
Check ((Get-OversizeSessionMB $bigDir 'big') -eq 21) 'a 21 MB transcript is over the cap (reports its size)'
Check ((Get-OversizeSessionMB $bigDir 'small') -eq 0 -and (Get-OversizeSessionMB $bigDir 'missing') -eq 0 -and (Get-OversizeSessionMB $bigDir '') -eq 0) 'a 5 MB, a missing and no session are not over the cap'
# #2732 review: closing a seat the script can't identify is not "closed"; the retry asks the heavy-job and prompt checks first.
$alive = @(New-SeatProc 90 'dev1')
$m = Close-SeatWindowOnly 'dev1' { $alive } { param($w) } 0.2
Check (-not $m) 'a seat whose window Find-SeatWindow cannot identify is not reported closed (no second copy)'
$gone = @()
Check (Close-SeatWindowOnly 'dev1' { $gone } { param($w) } 0.2) 'a seat with no claude process left is closed'
Check ((Get-FreshStartRefusal 'dev1' @('dev1') $false) -match 'heavy-job' -and (Get-FreshStartRefusal 'dev1' @('mailbot.dev1') $false) -match 'heavy-job') 'a seat holding the heavy-job mutex is not closed for the retry'
Check ((Get-FreshStartRefusal 'dev1' @() $true) -match 'took its first prompt after all' -and -not (Get-FreshStartRefusal 'dev1' @('review') $false)) 'a seat that took its prompt after all is kept; another seat holding the mutex does not block'
# #2755, #2756: the fresh-session retry, run with fakes. Each call is logged in order; the expected statuses, order and
# lines are written here from the #2736 comments in start-fleet.ps1 and the #2755 spec, not from the function's output.
Check (Test-FreshStartRetryApplies @('dev1') $true 'abc' 'dev1') 'the retry applies to an unattended restart whose resumed session never took its prompt'
Check (-not (Test-FreshStartRetryApplies @('dev1') $true '' 'dev1') -and -not (Test-FreshStartRetryApplies @('dev1') $false 'abc' 'dev1') -and -not (Test-FreshStartRetryApplies @() $true 'abc' 'dev1') -and -not (Test-FreshStartRetryApplies @('qa') $true 'abc' 'dev1')) 'no resume id (attended), an attended restart, no missing seat, or another seat missing: no retry'
function Invoke-RetryCase([hashtable] $o) {
    $calls = New-Object Collections.Generic.List[string]
    $said = New-Object Collections.Generic.List[string]
    $o2 = @{ tookPrompt = $false; holder = @(); closed = $true; baseline = @(500); watch = 'up'; busWhy = ''; again = @(); throwStart = $false; baselineThrows = $false }
    foreach ($k in $o.Keys) { $o2[$k] = $o[$k] }
    $o = $o2
    $old = [datetime]::SpecifyKind([datetime]'2026-12-23T10:00:00', [DateTimeKind]::Utc)
    $new = [datetime]::SpecifyKind([datetime]'2026-12-23T10:05:00', [DateTimeKind]::Utc)
    $r = Invoke-FreshStartRetry 'dev1' $old 'abc' 90 120 `
        { $calls.Add('holder'); $o.holder }.GetNewClosure() `
        { param($at) $calls.Add("tookPrompt@$($at.ToUniversalTime().ToString('HH:mm'))"); $o.tookPrompt }.GetNewClosure() `
        { param($seat) $calls.Add("close:$seat"); $o.closed }.GetNewClosure() `
        { $calls.Add('baseline'); if ($o.baselineThrows) { throw 'no list' }; $o.baseline }.GetNewClosure() `
        { param($seat) $calls.Add("start:$seat"); if ($o.throwStart) { throw 'start failed' } }.GetNewClosure() `
        { param($before) $calls.Add("watch:$($before -join ',')"); @{ dev1 = $o.watch; _busWhy = $o.busWhy } }.GetNewClosure() `
        { param($at) $calls.Add("waitPrompt@$($at.ToUniversalTime().ToString('HH:mm'))"); @($o.again) }.GetNewClosure() `
        { $new }.GetNewClosure() `
        { param($t, $c) $said.Add($t) }.GetNewClosure()
    [pscustomobject]@{ R = $r; Calls = ($calls -join ' '); Said = ($said -join ' | ') }
}
$c = Invoke-RetryCase @{ tookPrompt = $true }
Check ($c.R.Status -eq 'up' -and $c.Calls -eq 'holder tookPrompt@10:00' -and $c.Said -eq '  mailbot.dev1 took its first prompt after all; not replaced.') "a seat that took its prompt after all: up, nothing closed or started (got $($c.R.Status), $($c.Calls), $($c.Said))"
$c = Invoke-RetryCase @{ holder = @('mailbot.dev1') }
Check ($c.R.Status -eq 'refused' -and $c.Calls -eq 'holder tookPrompt@10:00' -and $c.Said -match 'holds the heavy-job mutex; not closed\.$') "a seat holding the heavy-job mutex: refused, nothing closed or started (got $($c.R.Status), $($c.Calls))"
$c = Invoke-RetryCase @{ closed = $false }
Check ($c.R.Status -eq 'not-closed' -and $c.Calls -eq 'holder tookPrompt@10:00 close:dev1' -and $c.Calls -notmatch 'start:' -and $c.R.ResumeId -eq 'abc' -and $c.Said -eq "  mailbot.dev1: its window couldn't be closed or identified, so no fresh session was started.") "a window that can't be closed: no fresh start, the resume id kept (got $($c.R.Status), $($c.Calls), $($c.Said))"
$c = Invoke-RetryCase @{ again = @() }
Check ($c.R.Status -eq 'up' -and $c.Calls -eq 'holder tookPrompt@10:00 close:dev1 baseline start:dev1 watch:500 waitPrompt@10:05' -and $c.R.ResumeId -eq '' -and $c.R.LaunchedAt.ToUniversalTime() -eq [datetime]::SpecifyKind([datetime]'2026-12-23T10:05:00', [DateTimeKind]::Utc)) "a fresh start that takes its prompt: refusal check, close, baseline, start, watch, prompt wait, in that order; up, no resume id, the new launch time (got $($c.R.Status), $($c.Calls))"
Check ($c.Said -match '^RESTART: dev1 resumed session never took its first prompt; started a fresh session \| ') 'the fresh start says so in the same words as before'
Check ($c.Said -match 'watching the fresh session for 90 s, then its first prompt for up to 120 s') 'the extra watch is said in one line with its bounds (#2755)'
$c = Invoke-RetryCase @{ again = @('dev1') }
Check ($c.R.Status -eq 'no-prompt' -and $c.Calls -match 'waitPrompt@10:05$') "a fresh session that never takes its prompt: no-prompt (got $($c.R.Status))"
foreach ($v in 'exited', 'never', 'offbus', 'unknown') {
    $c = Invoke-RetryCase @{ watch = $v }
    Check ($c.R.Status -eq $v -and $c.Calls -notmatch 'waitPrompt') "a fresh window whose watch says '$v': that status, and no prompt wait (got $($c.R.Status), $($c.Calls))"
}
$c = Invoke-RetryCase @{ watch = 'up-unchecked'; busWhy = 'no key' }
Check ($c.R.Status -eq 'up-unchecked' -and $c.R.BusWhy -eq 'no key' -and $c.Calls -match 'waitPrompt') "no bus key: up-unchecked, the prompt still waited for, the reason passed on (got $($c.R.Status))"
$c = Invoke-RetryCase @{ baselineThrows = $true }
Check ($c.R.Status -eq 'no-baseline' -and $c.Calls -eq 'holder tookPrompt@10:00 close:dev1 baseline baseline start:dev1' -and $c.Calls -notmatch 'watch') "a baseline that can't be read (tried twice): the window is started, not watched, no-baseline (got $($c.R.Status), $($c.Calls))"
$c = Invoke-RetryCase @{ baseline = @() }
Check ($c.R.Status -eq 'up' -and $c.Calls -match 'watch: ') "an empty baseline is a baseline: the watch runs with no old pids (got $($c.R.Status), $($c.Calls))"
$threw = ''
try { $null = Invoke-RetryCase @{ throwStart = $true } } catch { $threw = $_.Exception.Message }
Check ($threw -match 'start failed') "a Start-SeatWindow that throws reaches the caller, which wraps it in Stop-Fleet (got '$threw')"
# The new window's process must not match the baseline: Watch-SeatProcesses counts only pids absent from it (#2755).
$bl = @(New-SeatProc 70 'dev1')
$w = Watch-SeatProcesses @('dev1') @(70) 1 { $bl } { param($x) } { 5 } 5
Check ($w['dev1'] -eq 'never') 'the old session''s pid, in the new baseline, is not taken for the new window'

$loc = [datetime]::SpecifyKind([datetime]'2026-12-23T10:00:00', [DateTimeKind]::Utc).ToLocalTime()
Check ((ConvertTo-UtcTimestamp $loc) -eq [datetime]::SpecifyKind([datetime]'2026-12-23T10:00:00', [DateTimeKind]::Utc) -and (ConvertTo-UtcTimestamp '2026-12-23T10:00:00.5Z') -gt [datetime]::SpecifyKind([datetime]'2026-12-23T10:00:00', [DateTimeKind]::Utc)) 'a [datetime] (pwsh) is converted to UTC, a string is read as UTC, never the local time as UTC'
$sess2 = Join-Path $tmp 'prompt-sessions2'
New-Item -ItemType Directory -Force -Path $sess2 | Out-Null
$l2 = [datetime]::UtcNow.AddSeconds(-30)
[IO.File]::WriteAllText((Join-Path $sess2 'b.jsonl'), ('{"type":"assistant","timestamp":"' + (& $iso $l2.AddSeconds(5)) + '"}' + "`n" + '{"type":"user","message":"' + ('y' * 400000) + '"}' + "`n"), $utf8)
Check (Test-SeatTookPrompt $sess2 $l2) 'an assistant entry followed by a 400 KB entry is still found (bigger tail)'
$wiring = Get-Content -Raw -LiteralPath (Join-Path $PSScriptRoot 'start-fleet.ps1')
Check ($wiring -match '(?s)Test-FreshStartRetryApplies \$still \$isUnattended \$resumeId \$Restart.*?try \{.*?Invoke-FreshStartRetry \$Restart \$launchedAt \$resumeId.*?catch \{ Stop-Fleet "the fresh session of mailbot') 'the main flow calls the retry function inside the try that wraps a failure in Stop-Fleet (#2736, #2756)'
Check ($wiring -match '(?s)\$promptState = @\{\}.*?Test-SeatTookPrompt .*?\$launchedAt \$resumeId \$promptState.*?\$script:promptState = @\{\}; .*?Start-SeatWindow \$seat') 'the scan records are per watch and reset in the fresh launch (#2754)'
Check ($wiring -match '(?s)Invoke-FreshStartRetry \$Restart.*?Test-SeatTookPrompt \$promptDir \$at \$resumeId \$script:promptState -Snapshot \$snapshots\[\$Restart\] -SeatName "mailbot\.\$Restart"') 'the refusal check uses the same owner rule (#2753)'
Check ($wiring -match 'Wait-SeatsTookPrompt @\(\$Restart\) \$extraWait \{ param\(\$seat\) Test-SeatTookPrompt \$promptDir \$at '''' \$script:promptState -Snapshot \$script:freshSnapshot -SeatName "mailbot\.\$Restart"') 'the fresh session is checked with no resumed id, the reset state, the snapshot and the seat name (#2753, #2754, #2773)'
Check ($wiring -match '(?s)\$script:freshSnapshot = Get-SessionSnapshot \$promptDir; Start-SeatWindow \$seat') 'the retry takes its snapshot just before the fresh launch (#2773)'
Check ($wiring -match '(?s)\$snapshots\[\$seat\] = Get-SessionSnapshot .*?Start-SeatWindow \$seat \$resumeId.*?-Snapshot \$snapshots\[\$seat\] -SeatName "mailbot\.\$seat"') 'the first launch snapshots each seat folder before its window opens, and the check gets it (#2773)'
# #2773: with no resume id, only this seat's own new, named session counts.
$sess7 = Join-Path $tmp 'prompt-sessions7'
New-Item -ItemType Directory -Force -Path $sess7 | Out-Null
$l7 = [datetime]::UtcNow.AddSeconds(-30)
$asst7 = '{"type":"assistant","timestamp":"' + (& $iso $l7.AddSeconds(5)) + '"}'
$title = { param($n) '{"type":"custom-title","customTitle":"' + $n + '","sessionId":"s"}' }
[IO.File]::WriteAllText((Join-Path $sess7 'before.jsonl'), ((& $title 'mailbot.lead') + "`n" + $asst7 + "`n"), $utf8)   # in the snapshot
$snap7 = Get-SessionSnapshot $sess7
Check ($snap7 -contains 'before.jsonl' -and $snap7.Count -eq 1) 'the snapshot lists the folder''s session file names'
Check ((Get-SessionSnapshot (Join-Path $tmp 'no-such-dir-7')).Count -eq 0) 'a missing folder gives an empty snapshot'
[IO.File]::WriteAllText((Join-Path $sess7 'foreign.jsonl'), ((& $title 'someone else') + "`n" + $asst7 + "`n"), $utf8)
[IO.File]::WriteAllText((Join-Path $sess7 'unnamed.jsonl'), ($asst7 + "`n"), $utf8)
Check (-not (Test-SeatTookPrompt $sess7 $l7 '' $null -Snapshot $snap7 -SeatName 'mailbot.lead')) 'a foreign or unnamed new session with an assistant entry is not this seat (#2773)'
Check (Test-SeatTookPrompt $sess7 $l7 '' $null) 'without a snapshot the old rule still counts that foreign file (the oracle: this returned true before the fix)'
[IO.File]::WriteAllText((Join-Path $sess7 'own.jsonl'), ((& $title 'mailbot.lead') + "`n" + $asst7 + "`n"), $utf8)
Check (Test-SeatTookPrompt $sess7 $l7 '' $null -Snapshot $snap7 -SeatName 'mailbot.lead') 'the seat''s own new named session counts beside an unrelated new one (#2773)'
Check (-not (Test-SeatTookPrompt $sess7 $l7 '' $null -Snapshot $snap7 -SeatName 'mailbot.qa')) 'another seat''s name does not match (#2773)'
Check (-not (Test-SeatTookPrompt $sess7 $l7 '' $null -Snapshot ($snap7 + 'own.jsonl') -SeatName 'mailbot.lead')) 'a file in the snapshot never counts, even named with an assistant entry (#2773)'
[IO.File]::WriteAllText((Join-Path $sess7 'own2.jsonl'), ((& $title 'mailbot.lead') + "`n" + $asst7 + "`n"), $utf8)
$st7 = @{}
$r7 = Test-SeatTookPrompt $sess7 $l7 '' $st7 -Snapshot $snap7 -SeatName 'mailbot.lead' 3>&1
Check (-not ($r7 | Where-Object { $_ -eq $true }) -and (@($r7 | Where-Object { $_ -is [System.Management.Automation.WarningRecord] }).Count -eq 1)) 'two new files named for the seat are ambiguous: not confirmed, with one warning (#2773)'
$r7b = Test-SeatTookPrompt $sess7 $l7 '' $st7 -Snapshot $snap7 -SeatName 'mailbot.lead' 3>&1
Check (@($r7b | Where-Object { $_ -is [System.Management.Automation.WarningRecord] }).Count -eq 0) 'the ambiguity is warned once per watch (#2773)'
$sess8 = Join-Path $tmp 'prompt-sessions8'
New-Item -ItemType Directory -Force -Path $sess8 | Out-Null
[IO.File]::WriteAllText((Join-Path $sess8 'foreign.jsonl'), ((& $title 'someone else') + "`n" + $asst7 + "`n"), $utf8)
$id8 = 'a1b2c3d4-0000-0000-0000-000000000001'
Check (Test-SeatTookPrompt $sess8 $l7 $id8 $null) 'a resume with no snapshot keeps the old rule: any new file counts (#2785)'
Check (-not (Test-SeatTookPrompt $sess8 $l7 $id8 $null -Snapshot @() -SeatName 'mailbot.lead')) 'a resume: a foreign new session with an assistant entry is not this seat (#2785; true before the fix)'
[IO.File]::WriteAllText((Join-Path $sess8 'fork.jsonl'), ((& $title 'mailbot.lead') + "`n" + $asst7 + "`n"), $utf8)
Check (Test-SeatTookPrompt $sess8 $l7 $id8 $null -Snapshot @() -SeatName 'mailbot.lead') 'a resume that forks into a new file named for the seat counts (#2785)'
Check (-not (Test-SeatTookPrompt $sess8 $l7 $id8 $null -Snapshot @('fork.jsonl') -SeatName 'mailbot.lead')) 'a resume: a named file already in the snapshot does not count (#2785)'
$sess9 = Join-Path $tmp 'prompt-sessions9'
New-Item -ItemType Directory -Force -Path $sess9 | Out-Null
[IO.File]::WriteAllText((Join-Path $sess9 "$id8.jsonl"), ($asst7 + "`n"), $utf8)
[IO.File]::WriteAllText((Join-Path $sess9 'foreign.jsonl'), ((& $title 'someone else') + "`n" + $asst7 + "`n"), $utf8)
Check (Test-SeatTookPrompt $sess9 $l7 $id8 $null -Snapshot @("$id8.jsonl") -SeatName 'mailbot.lead') 'a resume: its own file counts though it is in the snapshot and unnamed (#2785)'
[IO.File]::WriteAllText((Join-Path $sess9 'fork1.jsonl'), ((& $title 'mailbot.lead') + "`n" + $asst7 + "`n"), $utf8)
[IO.File]::WriteAllText((Join-Path $sess9 'fork2.jsonl'), ((& $title 'mailbot.lead') + "`n" + $asst7 + "`n"), $utf8)
Check (Test-SeatTookPrompt $sess9 $l7 $id8 @{} -Snapshot @() -SeatName 'mailbot.lead' 3>$null) 'a resume: two new named files do not hide the own file''s assistant entry (#2785)'
$r9 = Test-SeatTookPrompt $sess9 $l7 $id8 @{} -Snapshot @() -SeatName 'mailbot.lead' 3>&1
Check (($r9 | Where-Object { $_ -eq $true }) -and (@($r9 | Where-Object { $_ -is [System.Management.Automation.WarningRecord] }).Count -eq 1)) 'a resume: two new named files with the own file present warn once and still count the own file (#2792 review)'
$sess10 = Join-Path $tmp 'prompt-sessions10'
New-Item -ItemType Directory -Force -Path $sess10 | Out-Null
[IO.File]::WriteAllText((Join-Path $sess10 "$id8.jsonl"), "{}`n", $utf8)
foreach ($n10 in 'fork1', 'fork2') { [IO.File]::WriteAllText((Join-Path $sess10 "$n10.jsonl"), ((& $title 'mailbot.lead') + "`n" + $asst7 + "`n"), $utf8) }
$r10 = Test-SeatTookPrompt $sess10 $l7 $id8 @{} -Snapshot @() -SeatName 'mailbot.lead' 3>&1
Check (-not ($r10 | Where-Object { $_ -eq $true }) -and (@($r10 | Where-Object { $_ -is [System.Management.Automation.WarningRecord] }).Count -eq 1)) 'a resume: own file present with no match and two new named files is not confirmed, with the ambiguity warned (#2792 review)'
Remove-Item (Join-Path $sess9 "$id8.jsonl")
Check (-not (Test-SeatTookPrompt $sess9 $l7 $id8 @{} -Snapshot @() -SeatName 'mailbot.lead' 3>$null)) 'a resume with no own file and two new named files is ambiguous: not confirmed (#2785)'
Check ($wiring -match '(?s)Get-OversizeSessionMB \(Get-SessionDir \$seatDir\) \$resumeId.*?\$resumeId = ') 'an oversize session is dropped before the resume id is used (#2736)'
Check (([regex]::Matches($wiring, 'Start-SeatWindow \$seat ''''')).Count -eq 1) 'the fresh session is started from one place, not in a loop (#2736)'
Check ($wiring -match '(?s)if \(\$Restart -and \$baselineRead\).*?-in ''up'', ''up-unchecked''.*?Wait-SeatsTookPrompt \$running \$extraWait') "the prompt check runs only with -Restart, for running seats, after the watch (#2641)"
Check ($wiring -match 'RESTART: \$seat started but never took its first prompt' -and $wiring -match 'no-prompt.*\$bad\+\+') 'a seat that never took its prompt prints the RESTART line and counts toward exit 3 (#2641)'
Check ($wiring -match 'tool timeout of 600 s') 'the header quotes the 600 s tool timeout (#2641, #2755)'
# The worst case of a restart that retries fits one tool call (600 s, #2755): the first launch's watch, its prompt wait and
# the close, then the retry's budgeted watch, its prompt wait and its close; for every watch the script accepts.
$worst = 0
foreach ($sw in 1, 30, 90, 150, 199, 200) {
    $first = 20 + $sw + 120                 # setup and close of the old windows (generous), watch, prompt wait
    $rw = Get-RetryWatchSeconds $first $sw 120
    $total = if ($rw -gt 0) { $first + 15 + $rw + 120 } else { $first }
    $worst = [math]::Max($worst, $total)
    Check ($total -le 560 -and $rw -le $sw) "watch $sw s: a restart that retries ends within 560 s (retry watch $rw s, total $total s)"
}
# A long setup (fetch, refreshes, GitHub reads, closing the old window) is spent from the same 560 s: it leaves the retry less.
Check ((Get-RetryWatchSeconds (150 + 90 + 120) 90 120) -eq 65 -and (Get-RetryWatchSeconds (300 + 90 + 120) 90 120) -eq 0) 'a 150 s setup leaves the retry 65 s of watch, a 300 s setup leaves none'
Check ($wiring.IndexOf('$scriptStart = [datetime]::UtcNow') -ge 0 -and $wiring.IndexOf('$scriptStart = [datetime]::UtcNow') -lt $wiring.IndexOf('$roles = @{')) 'the budget clock starts at the top of the script, before any setup (#2755)'
Check ((Get-RetryWatchSeconds 560 90 120) -eq 0 -and (Get-RetryWatchSeconds 300 90 120) -eq 90 -and (Get-RetryWatchSeconds 335 200 120) -eq 90 -and (Get-RetryWatchSeconds 420 90 120) -eq 5) 'the retry watch is the whole watch when there is room, the time left when not, and none under 5 s'


# Get-BusOnline against a fake bus on a free local port, with fake keys in a temp Synapse home (#1164, #2159).
# The fake bus proves itself with a fake bus secret. Nothing here reads the real ~/.synapse or prints a key.
$fakeKey = 'fake-env-key-' + [guid]::NewGuid().ToString('N')
$fileKey = 'fake-file-key-' + [guid]::NewGuid().ToString('N')
$busHome = Join-Path $tmp 'synapse-home'
New-Item -ItemType Directory -Force -Path (Join-Path $busHome 'data') | Out-Null
$busSecret = ([guid]::NewGuid().ToString('N') + [guid]::NewGuid().ToString('N')).ToLowerInvariant()
[IO.File]::WriteAllText((Join-Path $busHome 'data\bus-secret'), $busSecret, $utf8)
$envFile = Join-Path $busHome '.env'
$probe = New-Object Net.Sockets.TcpListener ([Net.IPAddress]::Loopback), 0
$probe.Start(); $busPort = $probe.LocalEndpoint.Port; $probe.Stop()
$cfg = Join-Path $busHome 'synapse.config.json'
[IO.File]::WriteAllText($cfg, "{ `"server`": { `"port`": $busPort } }", $utf8)
$realKey = $env:SYNAPSE_KEY_MAILCRANE
$env:SYNAPSE_KEY_MAILCRANE = $fakeKey
$msgs = @()
try { Get-BusOnline $cfg 'mailcrane' 1 | Out-Null } catch { $msgs += "$($_.Exception.Message)" }
Check ($msgs.Count -eq 1 -and $msgs[0] -match 'could not be proved') "a bus that doesn't answer throws 'could not be proved' (got '$($msgs -join ' / ')')"
$listener = New-Object Net.HttpListener
$listener.Prefixes.Add("http://127.0.0.1:$busPort/")
$listener.Start()
# The fake bus: /api/bus-proof answers the nonce (a wrong proof while $state.bad is set); each /api/status
# answers the next body of $bodies and records the headers. It stops after $state.max requests.
$seen = [hashtable]::Synchronized(@{ statusCount = 0; proofKeys = '' })
$state = [hashtable]::Synchronized(@{ bad = $false; max = 12 })
$bodies = @('{"online":["mailbot.lead","mailbot.dev1"],"developers":[]}', '{"developers":[]}', '{"online":["mailbot.dev1"]}', '{"online":["mailbot.review"]}')
$job = [powershell]::Create().AddScript({
    param($l, $seen, $state, $bodies, $secret)
    for ($i = 0; $i -lt $state.max; $i++) {
        try { $c = $l.GetContext() } catch { return }
        $path = $c.Request.Url.AbsolutePath
        if ($path -eq '/api/bus-proof') {
            $seen.proofKeys += "$($c.Request.Headers['X-Dev-Key'])"
            $nonce = $c.Request.QueryString['nonce']
            $h = New-Object Security.Cryptography.HMACSHA256 (, [Text.Encoding]::UTF8.GetBytes($secret))
            $proof = ([BitConverter]::ToString($h.ComputeHash([Text.Encoding]::UTF8.GetBytes("synapse-bus-proof-v1`n$nonce`n42`ninst1"))) -replace '-', '').ToLowerInvariant()
            $h.Dispose()
            if ($state.bad) { $proof = ('0' * 64) }
            $body = "{`"proof`":`"$proof`",`"pid`":42,`"instance`":`"inst1`"}"
        } else {
            $n = $seen.statusCount
            $seen["path$n"] = $path
            $seen["key$n"] = $c.Request.Headers['X-Dev-Key']
            $seen["project$n"] = $c.Request.Headers['X-Dev-Project']
            $body = $bodies[[Math]::Min($n, $bodies.Count - 1)]
            $seen.statusCount = $n + 1
        }
        $bytes = [Text.Encoding]::UTF8.GetBytes($body)
        $c.Response.ContentType = 'application/json'
        $c.Response.ContentLength64 = $bytes.Length
        $c.Response.OutputStream.Write($bytes, 0, $bytes.Length)
        $c.Response.Close()
    }
}).AddArgument($listener).AddArgument($seen).AddArgument($state).AddArgument($bodies).AddArgument($busSecret)
$async = $job.BeginInvoke()
# A call that throws must not stop the script with the listener thread still waiting (it would hang the run).
$online = @(); $online2 = @(); $online3 = @(); $msgs = @(); $msgs4 = @()
try {
    # 1. The key from the environment, no .env file.
    try { $online = @(Get-BusOnline $cfg 'mailcrane' 5) } catch { $msgs += "$($_.Exception.Message)" }
    Check (($online -join ',') -eq 'mailbot.lead,mailbot.dev1') "Get-BusOnline returns the bus's online list (got '$($online -join ',')')"
    try { Get-BusOnline $cfg 'mailcrane' 5 | Out-Null } catch { $msgs += "$($_.Exception.Message)" }
    Check ($msgs.Count -ge 1 -and $msgs[0] -match 'no online list') "an answer without an online list throws (got '$($msgs -join ' / ')')"
    # 2. No variable in the environment: the key comes from <home>/.env, as the Synapse client reads it (#2159).
    Remove-Item Env:SYNAPSE_KEY_MAILCRANE
    [IO.File]::WriteAllText($envFile, "# fake`r`nOTHER_KEY=x`r`nSYNAPSE_KEY_MAILCRANE=`"$fileKey`"`r`n", $utf8)
    try { $online2 = @(Get-BusOnline $cfg 'mailcrane' 5) } catch { $msgs += "$($_.Exception.Message)" }
    # 3. Both: the environment wins over the file.
    $env:SYNAPSE_KEY_MAILCRANE = $fakeKey
    try { $online3 = @(Get-BusOnline $cfg 'mailcrane' 5) } catch { $msgs += "$($_.Exception.Message)" }
    # 4. A process on the port that fails the proof of bus never gets the key.
    $state.bad = $true
    try { Get-BusOnline $cfg 'mailcrane' 5 | Out-Null } catch { $msgs4 += "$($_.Exception.Message)" }
    $state.bad = $false
} finally { $listener.Stop() }
[void]$async.AsyncWaitHandle.WaitOne(5000)
$job.Dispose()
Check ($seen['path0'] -eq '/api/status' -and $seen['key0'] -eq $fakeKey -and $seen['project0'] -eq 'mailcrane') 'the key and project ride as the X-Dev-Key and X-Dev-Project headers on /api/status'
Check ((($online2 -join ',') -eq 'mailbot.dev1') -and $seen['key2'] -eq $fileKey) "with no variable set, the key is read from <home>/.env (got '$($online2 -join ',')', file key sent: $($seen['key2'] -eq $fileKey))"
Check ((($online3 -join ',') -eq 'mailbot.review') -and $seen['key3'] -eq $fakeKey) "the environment's key wins over the .env file's (env key sent: $($seen['key3'] -eq $fakeKey))"
Check ($msgs4.Count -eq 1 -and $msgs4[0] -match 'failed the proof' -and $seen.statusCount -eq 4) "a process failing the proof of bus gets no status call (got '$($msgs4 -join ' / ')', $($seen.statusCount) status calls)"
Check (-not "$($seen.proofKeys)") 'the proof of bus carries no key'
$allMsgs = (($online + $online2 + $online3 + $msgs + $msgs4) -join ' ')
Check (-not $allMsgs.Contains($fakeKey) -and -not $allMsgs.Contains($fileKey)) 'the key is in no result or message'
# 5. Neither the variable nor the file: "couldn't tell", and the message names no key.
Remove-Item Env:SYNAPSE_KEY_MAILCRANE
Remove-Item -LiteralPath $envFile
$msgs = @()
try { Get-BusOnline $cfg 'mailcrane' 1 | Out-Null } catch { $msgs += "$($_.Exception.Message)" }
Check ($msgs.Count -eq 1 -and $msgs[0] -match "couldn't tell") "no key in the environment or .env throws couldn't tell (got '$($msgs -join ' / ')')"
# With no config file given, the home is $env:SYNAPSE_HOME when set, as the client and Invoke-Bus use it.
$realHome = $env:SYNAPSE_HOME
$env:SYNAPSE_HOME = $busHome
$msgs = @()
try { Get-BusOnline | Out-Null } catch { $msgs += "$($_.Exception.Message)" }
if ($realHome) { $env:SYNAPSE_HOME = $realHome } else { Remove-Item Env:SYNAPSE_HOME }
Check ($msgs.Count -eq 1 -and $msgs[0].Contains((Join-Path $busHome '.env'))) "the default home is SYNAPSE_HOME when set (got '$($msgs -join ' / ')')"
# A .env without the variable is the same.
[IO.File]::WriteAllText($envFile, "OTHER_KEY=$fileKey`n", $utf8)
$msgs = @()
try { Get-BusOnline $cfg 'mailcrane' 1 | Out-Null } catch { $msgs += "$($_.Exception.Message)" }
Check ($msgs.Count -eq 1 -and $msgs[0] -match "couldn't tell" -and -not $msgs[0].Contains($fileKey)) "a .env without SYNAPSE_KEY_MAILCRANE throws couldn't tell (got '$($msgs -join ' / ')')"
# Behaviour: every stream of failing calls, with a key from the environment and then from the file, holds no key.
[IO.File]::WriteAllText($envFile, "SYNAPSE_KEY_MAILCRANE=$fileKey`n", $utf8)
$all = & { try { Get-BusOnline $cfg 'mailcrane' 1 } catch { "$_" } } *>&1 | Out-String
$env:SYNAPSE_KEY_MAILCRANE = $fakeKey
$all += & { try { Get-BusOnline $cfg 'mailcrane' 1 } catch { "$_" } } *>&1 | Out-String
if ($realKey) { $env:SYNAPSE_KEY_MAILCRANE = $realKey } else { Remove-Item Env:SYNAPSE_KEY_MAILCRANE }
Check ($all -and -not $all.Contains($fakeKey) -and -not $all.Contains($fileKey)) 'a failing bus call leaks the key in no output stream'
# A failure after a window opened exits 4 and names it; before any, 1 (Stop-Fleet exits, so in a child).
$sf = Join-Path $PSScriptRoot 'start-fleet.ps1'
foreach ($case in @(@{ Started = "'dev1'"; Code = 4 }, @{ Started = ''; Code = 1 })) {
    $cmd = "`$env:START_FLEET_LIB = '1'; . '$sf'; `$script:startedSeats = @($($case.Started)); Stop-Fleet 'boom'"
    $out = & powershell -NoProfile -ExecutionPolicy Bypass -Command $cmd 6>&1 | ForEach-Object { "$_" }
    Check ($LASTEXITCODE -eq $case.Code) "Stop-Fleet with '$($case.Started)' started exits $($case.Code) (got ${LASTEXITCODE}: $($out -join ' / '))"
}
Check ((Get-SeatWaitSeconds '') -eq 90 -and (Get-SeatWaitSeconds '30') -eq 30 -and (Get-SeatWaitSeconds '90s' 3>$null) -eq 90 -and (Get-SeatWaitSeconds '-5' 3>$null) -eq 90 -and (Get-SeatWaitSeconds 'Infinity' 3>$null) -eq 90 -and (Get-SeatWaitSeconds '9e9' 3>$null) -eq 90 -and (Get-SeatWaitSeconds '200') -eq 200 -and (Get-SeatWaitSeconds '600' 3>$null) -eq 90) 'the wait is 90 s unless MAILCRANE_CONNECT_WAIT_SECONDS is a number from 1 to 200'

# #420: the seats' pre-approved commands, merged into a seat worktree's settings.
$listFile = Join-Path $PSScriptRoot 'seat-permissions.json'
# The trusted copy's folder the allow lines name (#2594); every case below that doesn't pass its own gets this one.
$trusted = 'C:/Users/Seat/AppData/Local/mailcrane/fleet-trusted/scripts/fleet'
$env:MAILCRANE_TRUSTED_DIR = 'C:\Users\Seat\AppData\Local\mailcrane\fleet-trusted'
Check ((Get-TrustedFleetScripts) -ceq $trusted) 'MAILCRANE_TRUSTED_DIR names the copy, scripts\fleet inside it, with forward slashes'
$lists = Get-Content -Raw -Encoding UTF8 $listFile | ConvertFrom-Json
$wt = [pscustomobject]@{ permissions = [pscustomobject]@{ allow = @('Bash(npm test)', 'Bash(git status *)'); deny = @('Bash(curl *)') }; hooks = [pscustomobject]@{} }
Add-SeatPermissions $wt $listFile
$allow = @($wt.permissions.allow)
$deny = @($wt.permissions.deny)
Check ($allow[0] -eq 'Bash(npm test)' -and $deny[0] -eq 'Bash(curl *)') "what the settings had stays, first (got $($allow[0]) / $($deny[0]))"
Check (@($allow | Where-Object { $_ -eq 'Bash(git status *)' }).Count -eq 1) 'a pattern the settings already had is not added again'
Check (($allow -contains 'Bash(gh pr view *)') -and ($deny -contains 'Bash(gh pr merge *)')) 'the lists are added'
Check (($allow -contains 'PowerShell(gh pr view *)') -and ($deny -contains 'PowerShell(git push --force *)')) 'each Bash rule is mirrored as a PowerShell rule'
Check (-not ($deny -contains 'PowerShell(~/.ssh/**)') -and ($deny -contains 'Read(~/.ssh/**)')) 'a Read rule is not mirrored'
$expected = @($lists.allow).Count * 2 + 1
Check ($allow.Count -eq $expected) "allow: the settings' own plus each listed pattern twice, minus the duplicate (got $($allow.Count), expected $expected)"
$before = $wt | ConvertTo-Json -Depth 8
Add-SeatPermissions $wt $listFile
Check (($wt | ConvertTo-Json -Depth 8) -eq $before) 'a second run changes nothing'
$bare = [pscustomobject]@{}
Add-SeatPermissions $bare $listFile
Check (@($bare.permissions.allow).Count -eq @($lists.allow).Count * 2 -and @($bare.permissions.deny).Count -gt 0) 'settings without permissions get both lists'
$nulled = [pscustomobject]@{ permissions = $null }
Add-SeatPermissions $nulled $listFile
Check (@($nulled.permissions.allow).Count -eq @($lists.allow).Count * 2) '"permissions": null gets both lists, not an error'
$cmd = "`$env:START_FLEET_LIB = '1'; . '$sf'; Add-SeatPermissions ([pscustomobject]@{ permissions = 'x' }) '$listFile'"
$out = & powershell -NoProfile -ExecutionPolicy Bypass -Command $cmd 6>&1 | ForEach-Object { "$_" }
Check ($LASTEXITCODE -ne 0 -and ($out -join ' ') -match 'not an object') "permissions that isn't an object stops the fleet with a message (got ${LASTEXITCODE}: $($out -join ' / '))"
$none = [pscustomobject]@{}
Add-SeatPermissions $none (Join-Path $tmp 'missing.json') 3>$null
Check (-not $none.PSObject.Properties['permissions']) 'no list file: nothing added'
# Only the seats' worktree settings: the one call is in Get-WorktreeSettings, whose text Initialize-Worktree
# writes into a seat worktree (the lead, in the main checkout, never gets one), and nothing writes the main
# checkout's settings.local.json.
$src = Get-Content -Raw (Join-Path $PSScriptRoot 'start-fleet.ps1')
$calls = [regex]::Matches($src, '(?m)^\s*Add-SeatPermissions ')
Check ($calls.Count -eq 1) "Add-SeatPermissions is called once (got $($calls.Count))"
$fn = [regex]::Match($src, '(?s)function Get-WorktreeSettings.*?\n}').Value
Check ($fn -match 'Add-SeatPermissions') 'it is called from Get-WorktreeSettings'
Check ($src -match "lead'\) \{ \`$root \} else \{ Initialize-Worktree") 'the lead runs in the main checkout, without Initialize-Worktree'
Check (-not ($src -match "WriteAllText\(\(?Join-Path \`$root '\.claude")) "nothing writes the main checkout's .claude settings"

# #2594: the no-prompt script lines name the trusted copy of scripts/fleet, never a path in a worktree.
# The expected lines are literals, not read from the list: the 4 scripts, each bare, through powershell and pwsh
# (record-goldens also through powershell.exe), each also as a PowerShell rule. #2611 added clear.ps1.
$wtRoot = (Join-Path $tmp 'repo\.worktrees\review') -replace '\\', '/'
$trustedBash = @(
    "Bash($trusted/emu.ps1 *)", "Bash(powershell -NoProfile -File $trusted/emu.ps1 *)", "Bash(pwsh -NoProfile -File $trusted/emu.ps1 *)",
    "Bash($trusted/ready.ps1 *)", "Bash(powershell -NoProfile -File $trusted/ready.ps1 *)", "Bash(pwsh -NoProfile -File $trusted/ready.ps1 *)",
    "Bash($trusted/clear.ps1 *)", "Bash(powershell -NoProfile -File $trusted/clear.ps1 *)", "Bash(pwsh -NoProfile -File $trusted/clear.ps1 *)",
    "Bash($trusted/record-goldens.ps1 *)", "Bash(powershell -NoProfile -File $trusted/record-goldens.ps1 *)",
    "Bash(pwsh -NoProfile -File $trusted/record-goldens.ps1 *)", "Bash(powershell.exe -NoProfile -File $trusted/record-goldens.ps1 *)"
)
$trustedAll = @($trustedBash | ForEach-Object { $_; $_ -replace '^Bash\(', 'PowerShell(' })
$ownBranchOnly = @()   # seats allowed a worktree-relative script line: none, since every seat can check out a branch it didn't write
foreach ($seat in $roles.Keys) {
    $s = New-Object psobject -Property @{ permissions = [pscustomobject]@{ allow = @(); deny = @() } }
    Add-SeatPermissions $s $listFile $seat
    $scriptLines = @(@($s.permissions.allow) | Where-Object { $_ -match '(?i)(emu|ready|clear|record-goldens)\.ps1' })
    Check (($scriptLines -join "`n") -ceq ($trustedAll -join "`n")) "$seat's script lines are exactly the 26 trusted-copy ones (got $($scriptLines.Count))"
    if ($ownBranchOnly -notcontains $seat) {
        Check (@($scriptLines | Where-Object { $_ -match '(^|[\s(])\.?[\\/]?scripts[\\/]fleet[\\/]' }).Count -eq 0) "$seat has no worktree-relative scripts/fleet line"
    }
    Check (@(@($s.permissions.allow) | Where-Object { $_ -match '\.worktrees' }).Count -eq 0) "$seat's allow list names no worktree"
    foreach ($line in $scriptLines) {
        $path = [regex]::Match($line, '[A-Za-z]:/\S+?\.ps1').Value
        $full = if ($path) { [IO.Path]::GetFullPath($path) } else { '' }
        Check ($path -and -not $full.StartsWith(([IO.Path]::GetFullPath($wtRoot)), [StringComparison]::OrdinalIgnoreCase)) "$seat's script path ($path) is absolute and outside the worktree $wtRoot"
    }
}
# The ask list: the 3 rules from before, and the 2 that ask for any flag after the trusted lychee config (#2628 review).
Check ((@($lists.ask) -join '|') -ceq 'Bash(git push --force-with-lease*)|Bash(git push * --force-with-lease*)|Bash(gh workflow run *)|Bash(lychee --offline --config {trusted}/lychee.toml -*)|Bash(lychee --offline --config {trusted}/lychee.toml * -*)') 'the ask list is the 3 earlier rules and the 2 lychee flag rules'
Check ((@($lists.deny) | Where-Object { $_ -match '\{trusted\}|scripts/fleet' }).Count -eq 0) 'no deny rule names the scripts or the placeholder'
# No usable folder (none, a space, a quote, a relative one): the lines are left out, never made relative.
foreach ($bad in '', 'scripts/fleet', 'C:/Users/A B/fleet-trusted/scripts/fleet', 'C:/x"y/scripts/fleet', 'C:/x;y/scripts/fleet') {
    $s = [pscustomobject]@{}
    Add-SeatPermissions $s $listFile 'review' $bad 3>$null
    Check (@(@($s.permissions.allow) | Where-Object { $_ -match '(emu|ready|record-goldens)\.ps1' }).Count -eq 0) "folder '$bad': no script line at all"
    Check (@($s.permissions.allow) -contains 'Bash(gh pr view *)') "folder '$bad': the other lines stay"
}
# Backslashes in the folder are written with forward slashes, and a trailing slash is dropped.
$s = [pscustomobject]@{}
Add-SeatPermissions $s $listFile 'qa' 'C:\Users\Seat\fleet-trusted\scripts\fleet\'
Check (@($s.permissions.allow) -ccontains 'Bash(C:/Users/Seat/fleet-trusted/scripts/fleet/ready.ps1 *)') 'a backslash folder is written with forward slashes'

# #2711: copied worktree-relative scripts/fleet allow lines are dropped for review and QA only.
$tr = 'C:/Users/Seat/fleet-trusted/scripts/fleet'
$copied = @(
    'Bash(git status)', 'Bash(scripts/fleet/ready.ps1 *)', 'Bash(scripts\fleet\ready.ps1 *)', 'Bash(./scripts/fleet/x.ps1 *)',
    'Bash(.\scripts\fleet\x.ps1 *)', 'PowerShell(powershell -File "scripts/fleet/x.ps1" *)', 'Bash(* scripts/fleet/*)',
    'Bash(C:/Users/Alex/Documents/mailcrane/scripts/fleet/emu.ps1 *)', 'Bash(SCRIPTS/FLEET/ready.ps1)',
    'Bash(C:/Users/Seat/fleet-trusted/scripts/fleet/ready.ps1 *)', 'Bash(powershell -File C:/Users/Seat/fleet-trusted/scripts/fleet/emu.ps1)',
    'Bash(C:/Users/Seat/fleet-trusted/scripts/fleet-evil/x.ps1)', 'Bash(C:/other/C:/Users/Seat/fleet-trusted/scripts/fleet/x.ps1)',
    $null, 42, 'Read(scripts/fleet/*)', 'Bash(gh pr view *)',
    'Bash(powershell -File scripts/*)', 'Bash(bash ./scripts/f*/x.sh)', 'Bash(*/fleet/*)',
    'Bash', 'PowerShell', 'Bash(*)', 'Bash(powershell -File *)', 'Bash(pwsh *)', 'Bash(*.ps1 *)', 'Bash(*ready.ps1*)',
    'Bash(scripts/fl*/x)', 'Bash(sc*/fl*)', 'Bash(*/fleet*)', 'Bash(scripts/?leet/x)', 'Bash(C:/Users/Seat/fleet-trusted/scripts/fleet*)',
    'Bash(git diff --stat *)', 'Bash(gh run list --limit *)', 'Bash(git log origin/*)', 'Bash(gh api repos/*/pulls/*)',
    'Bash(powershell -NoProfile -ExecutionPolicy Bypass -File *)', 'PowerShell(pwsh -Command *)', 'Bash(python -m pytest *)',
    'Bash(powershell -File C:/Users/Seat/fleet-trusted/scripts/fleet/../../../mailcrane/run.ps1)'
)
function New-CopiedSettings { [pscustomobject]@{ permissions = [pscustomobject]@{ allow = @($copied); deny = @('Bash(x)') } } }
$expectKept = @('Bash(git status)', 'Bash(C:/Users/Seat/fleet-trusted/scripts/fleet/ready.ps1 *)',
    'Bash(powershell -File C:/Users/Seat/fleet-trusted/scripts/fleet/emu.ps1)', $null, 42, 'Read(scripts/fleet/*)', 'Bash(gh pr view *)',
    'Bash(git diff --stat *)', 'Bash(gh run list --limit *)', 'Bash(git log origin/*)', 'Bash(gh api repos/*/pulls/*)')
foreach ($seat in 'review', 'qa') {
    $s = New-CopiedSettings
    $n = Remove-RelativeFleetAllow $s $seat $tr
    Check ($n -eq 29) "$seat`: 29 copied scripts/fleet lines dropped (got $n)"
    Check ((@($s.permissions.allow) | ForEach-Object { "$_" }) -join '|' -ceq (($expectKept | ForEach-Object { "$_" }) -join '|')) "$seat`: the other lines stay, in order (got $(@($s.permissions.allow) -join '|'))"
    Check ($script:droppedFleetLines.Count -eq 29) "$seat`: the dropped lines are kept for the warning"
    Check ((Remove-RelativeFleetAllow $s $seat $tr) -eq 0) "$seat`: a second run changes nothing"
    # No usable trusted folder: every scripts/fleet line goes, the trusted-looking ones too.
    $s = New-CopiedSettings
    $n = Remove-RelativeFleetAllow $s $seat ''
    Check ($n -eq 31) "$seat`: with no trusted folder all 31 unsafe lines go (got $n)"
}
foreach ($seat in 'lead', 'dev1', 'dev2', 'docs', '') {
    $s = New-CopiedSettings
    Check ((Remove-RelativeFleetAllow $s $seat $tr) -eq 0 -and @($s.permissions.allow).Count -eq $copied.Count) "'$seat': nothing dropped"
}
foreach ($odd in [pscustomobject]@{}, [pscustomobject]@{ permissions = $null }, [pscustomobject]@{ permissions = 'x' },
    [pscustomobject]@{ permissions = [pscustomobject]@{} }, [pscustomobject]@{ permissions = [pscustomobject]@{ allow = $null } }) {
    Check ((Remove-RelativeFleetAllow $odd 'review' $tr) -eq 0) 'settings with no allow list are left alone'
}
# A relative hook or MCP command is reported, not dropped.
$h = [pscustomobject]@{
    hooks = [pscustomobject]@{ PreToolUse = @([pscustomobject]@{ hooks = @(
        [pscustomobject]@{ command = 'powershell -File scripts/fleet/heavy-guard.ps1' },
        [pscustomobject]@{ command = 'powershell -File C:/Users/Seat/fleet-trusted/scripts/fleet/heavy-guard.ps1' },
        [pscustomobject]@{ command = 'bash "$CLAUDE_PROJECT_DIR/scripts/fleet/g.sh"' },
        [pscustomobject]@{ command = 'C:/Users/Alex/Documents/mailcrane/scripts/fleet/g.ps1' },
        [pscustomobject]@{ command = 'powershell -File C:/Users/Seat/fleet-trusted/scripts/fleet-evil/x.ps1' },
        [pscustomobject]@{ command = 'powershell -File C:/other/C:/Users/Seat/fleet-trusted/scripts/fleet/x.ps1' },
        [pscustomobject]@{ command = 'node'; args = @('.\scripts\fleet\x.mjs') }) }) }
    mcpServers = [pscustomobject]@{ a = [pscustomobject]@{ command = 'bash'; args = @('./scripts/fleet/mcp.sh') }; b = [pscustomobject]@{ command = 'synapse' } }
}
$rep = @(Get-RelativeFleetCommand $h $tr)
Check ($rep.Count -eq 7) "a relative, absolute or look-alike hook (6) and MCP server (1) are reported (got $($rep.Count): $($rep -join ' | '))"
Check (@(Get-RelativeFleetCommand ([pscustomobject]@{})).Count -eq 0) 'no hooks, nothing reported'
# For review and QA the same commands are taken out; the trusted-folder hook stays, an emptied group and event go.
$h2 = [pscustomobject]@{
    hooks = [pscustomobject]@{
        PreToolUse = @([pscustomobject]@{ hooks = @([pscustomobject]@{ command = 'powershell -File scripts/fleet/a.ps1' }, [pscustomobject]@{ command = 'powershell -File C:/Users/Seat/fleet-trusted/scripts/fleet/heavy-guard.ps1' }) })
        Stop = @([pscustomobject]@{ hooks = @([pscustomobject]@{ command = 'bash ./scripts/fleet/b.sh' }) })
    }
    mcpServers = [pscustomobject]@{ a = [pscustomobject]@{ command = 'bash'; args = @('./scripts/fleet/mcp.sh') }; b = [pscustomobject]@{ command = 'synapse' } }
}
$null = Get-RelativeFleetCommand $h2 $tr -Remove
Check (@($h2.hooks.PreToolUse[0].hooks).Count -eq 1 -and $h2.hooks.PreToolUse[0].hooks[0].command -match 'heavy-guard' -and -not $h2.hooks.PSObject.Properties['Stop'] -and -not $h2.mcpServers.PSObject.Properties['a'] -and $h2.mcpServers.PSObject.Properties['b']) '-Remove drops the checkout''s hooks and servers and keeps the others'
Check (@($h.hooks.PreToolUse[0].hooks).Count -eq 7) 'reporting drops no hook'
$fn = [regex]::Match($src, '(?s)function Get-WorktreeSettings.*?\n}').Value
# The per-seat messages must reach the console: the caller silences warnings for every seat after the first (review).
Check ($fn -notmatch 'Write-Warning "start-fleet: (dropped|mailbot)' -and $fn -match '(?s)Write-Host "start-fleet: dropped \$relDropped.*Write-Host "start-fleet: dropped from mailbot') 'the #2711 messages are Write-Host, not warnings the caller silences'
# Wired into Get-WorktreeSettings, before the seat list is added; the shipped list holds no broad line.
$fn = [regex]::Match($src, '(?s)function Get-WorktreeSettings.*?\n}').Value
Check ($fn -match '(?s)Remove-RelativeFleetAllow \$settings \$Seat \$usable.*Add-Guard.*Add-SeatPermissions') 'the drop runs before the guards and the seat list are added'
$shipped = Get-Content -Raw -Encoding UTF8 -LiteralPath $listFile | ConvertFrom-Json
$broad = '^(Bash|PowerShell)\((\*|(powershell|pwsh|bash|sh|cmd|npm|npx|python3?|node|make)( \*| -[A-Za-z]+ \*)?)\)$'
Check (@(@($shipped.allow) | Where-Object { $_ -match $broad }).Count -eq 0) 'the shipped allow list holds no Bash(*), shell, npm, python, node or make line'

# Update-TrustedFleet: a copy of the ref's scripts/fleet, outside the checkout, read-only, never a link.
$trRepo = Join-Path $tmp 'trrepo'
New-Item -ItemType Directory -Force -Path (Join-Path $trRepo 'scripts\fleet') | Out-Null
[IO.File]::WriteAllText((Join-Path $trRepo 'scripts\fleet\ready.ps1'), "'main version'`n", $utf8)
[IO.File]::WriteAllText((Join-Path $trRepo 'scripts\fleet\emu.ps1'), "'emu'`n", $utf8)
[IO.File]::WriteAllText((Join-Path $trRepo 'scripts\fleet\record-goldens.ps1'), "'goldens'`n", $utf8)
foreach ($n in 'clear.ps1', 'heavy.ps1', 'lychee.toml', 'heavy-guard.ps1', 'close-guard.ps1', 'seat-permissions.json', 'branch-settings-check.ps1') { [IO.File]::WriteAllText((Join-Path $trRepo "scripts\fleet\$n"), "# $n`n", $utf8) }
New-Item -ItemType Directory -Force -Path (Join-Path $trRepo 'docs') | Out-Null
[IO.File]::WriteAllText((Join-Path $trRepo 'docs\dev-mail.md'), "| Account | ``a@b.c`` |`n", $utf8)
& git -C $trRepo init -q 2>$null
& git -C $trRepo -c user.name=t -c user.email=t@t add -A
& git -C $trRepo -c user.name=t -c user.email=t@t -c commit.gpgsign=false commit -q -m one --no-verify
& git -C $trRepo update-ref refs/remotes/origin/main HEAD
$mainSha = "$(& git -C $trRepo rev-parse HEAD)".Trim()
$trDest = Join-Path $tmp 'trusted-dest'
$got = Update-TrustedFleet $trRepo $trDest 'origin/main'
Check ($got -eq $mainSha) "it returns the commit it copied (got $got)"
Check ((Get-Content -Raw (Join-Path $trDest 'scripts\fleet\ready.ps1')).Trim() -eq "'main version'") 'the copy holds main''s ready.ps1'
Check ((Get-Content -Raw (Join-Path $trDest 'scripts\fleet\.trusted-copy')).Trim() -eq $mainSha) 'the marker holds the commit'
# #2779: qa/account.ps1 reads the table at <its folder>\..\..\..\docs\dev-mail.md; from the copy that is the copy's own docs folder.
$acct = Get-Content -Raw (Join-Path $PSScriptRoot 'qa\account.ps1')
Check ($acct -match [regex]::Escape("Join-Path `$PSScriptRoot '..\..\..\docs\dev-mail.md'")) 'account.ps1 reads docs\dev-mail.md three folders above its own'
Check (Test-Path -LiteralPath (Join-Path (Join-Path $trDest 'scripts\fleet\qa') '..\..\..\docs\dev-mail.md') -PathType Leaf) 'the copy holds docs\dev-mail.md where account.ps1 looks (#2779)'
Check ((Get-Item (Join-Path $trDest 'docs\dev-mail.md')).IsReadOnly) 'the copied dev-mail.md is read-only'
Check ((Get-Item (Join-Path $trDest 'scripts\fleet\ready.ps1')).IsReadOnly) 'the copied files are read-only'
Check ((Get-TrustedFleetScripts $trDest) -ceq (($trDest + '\scripts\fleet') -replace '\\', '/')) 'the allow folder is the copy''s scripts\fleet with forward slashes'
# A branch edit in the checkout does not reach the copy; a merged change does, at the next refresh.
[IO.File]::WriteAllText((Join-Path $trRepo 'scripts\fleet\ready.ps1'), "'hostile branch'`n", $utf8)
$null = Update-TrustedFleet $trRepo $trDest 'origin/main'
Check ((Get-Content -Raw (Join-Path $trDest 'scripts\fleet\ready.ps1')).Trim() -eq "'main version'") 'an uncommitted or branch edit never reaches the copy'
& git -C $trRepo -c user.name=t -c user.email=t@t -c commit.gpgsign=false commit -q -am two --no-verify
& git -C $trRepo update-ref refs/remotes/origin/main HEAD
[IO.File]::WriteAllText((Join-Path $trDest 'scripts\fleet\stale.ps1'), "x", $utf8)
$null = Update-TrustedFleet $trRepo $trDest 'origin/main'
Check ((Get-Content -Raw (Join-Path $trDest 'scripts\fleet\ready.ps1')).Trim() -eq "'hostile branch'") 'a refresh brings in what main now holds'
Check (-not (Test-Path (Join-Path $trDest 'scripts\fleet\stale.ps1'))) 'a refresh drops a file main does not have'
Check (@(Get-ChildItem -LiteralPath $tmp | Where-Object { $_.Name -like 'trusted-dest.*' }).Count -eq 0) 'no staging or old folder is left'
$again = Update-TrustedFleet $trRepo $trDest 'origin/main'
Check ($again -eq ("$(& git -C $trRepo rev-parse HEAD)").Trim() -and (Get-Item (Join-Path $trDest 'scripts\fleet\ready.ps1')).IsReadOnly) 'a refresh at the same commit changes nothing'
# #2613 review: a copy changed in place is put back at the next start or restart, though the commit has not moved.
$tcReady = Join-Path $trDest 'scripts\fleet\ready.ps1'
$wantReady = (Get-Content -Raw $tcReady)
$untouched = (Get-Item (Join-Path $trDest 'scripts\fleet\emu.ps1')).CreationTimeUtc
foreach ($tamper in @(
        @{ Why = 'an edited script'; Do = { (Get-Item $tcReady).IsReadOnly = $false; [IO.File]::WriteAllText($tcReady, "'edited'`n", $utf8) } },
        @{ Why = 'an extra file'; Do = { [IO.File]::WriteAllText((Join-Path $trDest 'scripts\fleet\extra.ps1'), 'x', $utf8) } },
        @{ Why = 'an extra folder'; Do = { New-Item -ItemType Directory -Force -Path (Join-Path $trDest 'scripts\fleet\sub') | Out-Null; [IO.File]::WriteAllText((Join-Path $trDest 'scripts\fleet\sub\a.ps1'), 'x', $utf8) } },
        @{ Why = 'a deleted file'; Do = { $f = Join-Path $trDest 'scripts\fleet\emu.ps1'; (Get-Item $f).IsReadOnly = $false; Remove-Item -LiteralPath $f } },
        @{ Why = 'an edited marker'; Do = { $f = Join-Path $trDest 'scripts\fleet\.trusted-copy'; (Get-Item $f).IsReadOnly = $false; [IO.File]::WriteAllText($f, "deadbeef`n", $utf8) } })) {
    & $tamper.Do
    $null = Update-TrustedFleet $trRepo $trDest 'origin/main'
    Check ((Get-Content -Raw $tcReady) -ceq $wantReady) "$($tamper.Why) is put back at the next refresh (ready.ps1)"
    Check (-not (Test-Path (Join-Path $trDest 'scripts\fleet\extra.ps1')) -and -not (Test-Path (Join-Path $trDest 'scripts\fleet\sub'))) "$($tamper.Why): no extra file is left"
    Check (Test-Path (Join-Path $trDest 'scripts\fleet\emu.ps1')) "$($tamper.Why): no file is missing"
    Check ((Get-Content -Raw (Join-Path $trDest 'scripts\fleet\.trusted-copy')).Trim() -eq $again) "$($tamper.Why): the marker holds the commit"
    Check ((Get-Item $tcReady).IsReadOnly) "$($tamper.Why): the files are read-only again"
}
$stampBefore = (Get-Item $tcReady).LastWriteTimeUtc
Start-Sleep -Milliseconds 50
$null = Update-TrustedFleet $trRepo $trDest 'origin/main'
Check ((Get-Item $tcReady).LastWriteTimeUtc -eq $stampBefore -and @(Get-ChildItem -LiteralPath $tmp | Where-Object { $_.Name -like 'trusted-dest.*' }).Count -eq 0) 'an intact copy is left as it is, and no staging folder remains'
# #2710 review: a running seat's guard hook holds a file in the copy open for a moment, and Windows won't rename a
# folder then. The swap tries again for a few seconds instead of failing the start.
[IO.File]::WriteAllText((Join-Path $trRepo 'scripts\fleet\ready.ps1'), "'three'`n", $utf8)
& git -C $trRepo -c user.name=t -c user.email=t@t -c commit.gpgsign=false commit -q -am three --no-verify
& git -C $trRepo update-ref refs/remotes/origin/main HEAD
$held = Join-Path $trDest 'scripts\fleet\emu.ps1'
$marker = Join-Path $tmp 'held.marker'
$job = Start-Job -ArgumentList $held, $marker -ScriptBlock {
    param($f, $m)
    $fs = [IO.File]::Open($f, 'Open', 'Read', 'Read')   # no FILE_SHARE_DELETE, as PowerShell opens a -File script
    [IO.File]::WriteAllText($m, 'open')
    Start-Sleep -Milliseconds 1500
    $fs.Dispose()
}
$until = (Get-Date).AddSeconds(20)
while (-not (Test-Path -LiteralPath $marker) -and (Get-Date) -lt $until) { Start-Sleep -Milliseconds 100 }
$err = ''
try { $null = Update-TrustedFleet $trRepo $trDest 'origin/main' } catch { $err = $_.Exception.Message }
Check ($err -eq '') "a refresh waits for a copy file that is open for a moment (got: $err)"
Check ((Get-Content -Raw $tcReady).Trim() -eq "'three'") 'the refresh then brings in the new commit'
$null = Wait-Job $job -Timeout 20
Remove-Job $job -Force
Check (@(Get-ChildItem -LiteralPath $tmp | Where-Object { $_.Name -like 'trusted-dest.*' }).Count -eq 0) 'no staging or old folder is left after the wait'
# A file that stays open: the retry gives up with the error, and the copy in place is left as it was.
[IO.File]::WriteAllText((Join-Path $trRepo 'scripts\fleet\ready.ps1'), "'four'`n", $utf8)
& git -C $trRepo -c user.name=t -c user.email=t@t -c commit.gpgsign=false commit -q -am four --no-verify
& git -C $trRepo update-ref refs/remotes/origin/main HEAD
$fsHeld = [IO.File]::Open($held, 'Open', 'Read', 'Read')
try {
    $err = ''
    try { Move-DirectoryRetry $trDest (Join-Path $tmp 'busy-away') 3 50 } catch { $err = $_.Exception.Message }
    Check ($err -ne '') 'Move-DirectoryRetry gives up with the error after its tries'
    Check ((Test-Path -LiteralPath $trDest) -and (Get-Content -Raw $tcReady).Trim() -eq "'three'") 'a folder that could not be moved is untouched'
} finally { $fsHeld.Dispose() }
$null = Update-TrustedFleet $trRepo $trDest 'origin/main'
Check ((Get-Content -Raw $tcReady).Trim() -eq "'four'") 'the next refresh, with nothing open, goes through'
foreach ($case in @(
        @{ Dest = (Join-Path $trRepo 'inside'); Why = 'inside the checkout' },
        @{ Dest = $trRepo; Why = 'the checkout itself' })) {
    $threw = $false
    try { $null = Update-TrustedFleet $trRepo $case.Dest 'origin/main' } catch { $threw = $_.Exception.Message -match 'inside the checkout' }
    Check $threw "a copy folder $($case.Why) is refused"
}
$linkTarget = Join-Path $tmp 'link-target'
New-Item -ItemType Directory -Force -Path $linkTarget | Out-Null
$linkDest = Join-Path $tmp 'link-dest'
$junction = $false
try { New-Item -ItemType Junction -Path $linkDest -Target $linkTarget -ErrorAction Stop | Out-Null; $junction = $true } catch { }
if ($junction) {
    $threw = $false
    try { $null = Update-TrustedFleet $trRepo $linkDest 'origin/main' } catch { $threw = $_.Exception.Message -match 'link' }
    Check $threw 'a copy folder that is a junction is refused'
    $threw = $false
    try { $null = Update-TrustedFleet $trRepo (Join-Path $linkDest 'sub') 'origin/main' } catch { $threw = $_.Exception.Message -match 'link' }
    Check $threw 'a copy folder inside a junction is refused'
    Check ((@(Get-ChildItem -LiteralPath $linkTarget -Force)).Count -eq 0) 'nothing was written through the junction'
}
$threw = $false
try { $null = Update-TrustedFleet $trRepo (Join-Path $tmp 'nowhere') 'origin/nope' } catch { $threw = $_.Exception.Message -match 'no origin/nope' }
Check $threw 'a ref that does not exist is refused'
Check (-not (Test-Path (Join-Path $tmp 'nowhere'))) 'a refused refresh creates no copy'
# #2611: a ref without lychee.toml, clear.ps1 or heavy.ps1 is no complete copy (the allow lines name them).
$trShort = Join-Path $tmp 'trshort'
New-Item -ItemType Directory -Force -Path (Join-Path $trShort 'scripts\fleet') | Out-Null
foreach ($n in 'ready.ps1', 'emu.ps1', 'record-goldens.ps1', 'clear.ps1', 'heavy.ps1', 'heavy-guard.ps1', 'close-guard.ps1', 'seat-permissions.json') { [IO.File]::WriteAllText((Join-Path $trShort "scripts\fleet\$n"), "# $n`n", $utf8) }
& git -C $trShort init -q 2>$null
& git -C $trShort -c user.name=t -c user.email=t@t add -A
& git -C $trShort -c user.name=t -c user.email=t@t -c commit.gpgsign=false commit -q -m one --no-verify
& git -C $trShort update-ref refs/remotes/origin/main HEAD
$threw = $false
try { $null = Update-TrustedFleet $trShort (Join-Path $tmp 'short-dest') 'origin/main' } catch { $threw = $_.Exception.Message -match 'lychee\.toml' }
Check $threw 'a ref without lychee.toml is refused as an incomplete copy'
# #2779 review: a ref without docs/dev-mail.md still gives a copy of scripts/fleet, with no docs folder.
$trNoDoc = Join-Path $tmp 'trnodoc'
New-Item -ItemType Directory -Force -Path (Join-Path $trNoDoc 'scripts\fleet') | Out-Null
foreach ($n in 'ready.ps1', 'emu.ps1', 'record-goldens.ps1', 'clear.ps1', 'heavy.ps1', 'lychee.toml', 'heavy-guard.ps1', 'close-guard.ps1', 'seat-permissions.json', 'branch-settings-check.ps1') { [IO.File]::WriteAllText((Join-Path $trNoDoc "scripts\fleet\$n"), "# $n`n", $utf8) }
& git -C $trNoDoc init -q 2>$null
& git -C $trNoDoc -c user.name=t -c user.email=t@t add -A
& git -C $trNoDoc -c user.name=t -c user.email=t@t -c commit.gpgsign=false commit -q -m one --no-verify
& git -C $trNoDoc update-ref refs/remotes/origin/main HEAD
$noDocDest = Join-Path $tmp 'nodoc-dest'
$gotNoDoc = Update-TrustedFleet $trNoDoc $noDocDest 'origin/main' 3>$null
Check ($gotNoDoc -eq ("$(& git -C $trNoDoc rev-parse HEAD)").Trim() -and (Test-Path (Join-Path $noDocDest 'scripts\fleet\ready.ps1')) -and -not (Test-Path (Join-Path $noDocDest 'docs'))) 'a ref without docs/dev-mail.md is still copied, with no docs folder (#2779)'
# #2628 review: a restart whose refresh failed keeps a copy made before #2611 (only the #2594 scripts), with a warning.
$trOld = Join-Path $tmp 'trold'
New-Item -ItemType Directory -Force -Path (Join-Path $trOld 'scripts\fleet') | Out-Null
foreach ($n in 'ready.ps1', 'emu.ps1', 'record-goldens.ps1') { [IO.File]::WriteAllText((Join-Path $trOld "scripts\fleet\$n"), "# $n`n", $utf8) }
Check (-not (Test-TrustedCopyComplete $trOld 3>$null)) 'a copy without the #2611 files is not complete for a refresh'
Check (Test-TrustedCopyComplete $trOld -Restart 3>$null) 'a restart keeps a copy made before #2611'
$warn = @(& { $null = Test-TrustedCopyComplete $trOld -Restart } 3>&1 | Where-Object { $_ -is [Management.Automation.WarningRecord] })
Check ($warn.Count -eq 7 -and ($warn -join ' ') -match 'lychee\.toml' -and ($warn -join ' ') -match 'heavy-guard\.ps1' -and ($warn -join ' ') -match 'seat-permissions\.json') 'it warns once for each missing later file (#2611, #2710)' "$warn"
Remove-Item -LiteralPath (Join-Path $trOld 'scripts\fleet\emu.ps1')
Check ($src -match '(?s)Update-TrustedFleet \$root \$trustedRoot.*\$worktreeSettings\[\$s\] = Get-WorktreeSettings') 'the seats'' settings are built after the trusted copy is refreshed (#2710)'
Check (-not (Test-TrustedCopyComplete $trOld -Restart 3>$null)) 'a restart still refuses a copy missing a #2594 script'
Check ($src -match 'Test-TrustedCopyComplete \$trustedRoot -Restart\)\) \{ Write-Warning') 'the restart fallback uses the lenient check'
# The wiring: the copy is refreshed from the fetched origin/main before any worktree is made, the generated
# settings carry its folder, and a restart with a failing refresh keeps the copy it has.
# #2710 review: -DryRun and every refused -Restart end before the fetch and the swap of the folder the running seats'
# guards read, and the review/QA refusal is judged on the seats actually started ($Seats narrowed by -Restart).
$iFetch = $src.IndexOf('$mainSha = Sync-FleetMain $root')
$iDry = $src.LastIndexOf('if ($DryRun) {', $iFetch)
Check ($iFetch -gt 0 -and $iDry -ge 0 -and $src.IndexOf('exit 0', $iDry) -lt $iFetch -and $src.IndexOf('exit 0', $iDry) -gt 0) 'the dry run exits before the fetch and the refresh'
foreach ($refusal in 'Get-UnattendedRefusal $Restart', 'Get-UnresponsiveRefusal $Restart', 'Get-RestartRefusal $Restart') {
    Check ($src.IndexOf($refusal) -gt 0 -and $src.IndexOf($refusal) -lt $iFetch) "a refused restart ($refusal) stops before the fetch and the refresh"
}
$iNarrow = $src.LastIndexOf('$Seats = @($Restart)', $iFetch)
$iRefuse = $src.IndexOf('Get-TrustedSeatRefusal $Seats')
Check ($iNarrow -gt 0 -and $iRefuse -gt $iFetch -and $iRefuse -gt $iNarrow) 'the review/QA refusal runs after -Restart narrows $Seats'
Check ($src -match '(?s)Sync-FleetMain \$root.*Update-TrustedFleet \$root \$trustedRoot \$mainSha.*function Initialize-Worktree') 'start-fleet refreshes the trusted copy from the fetched SHA after the fetch, before Initialize-Worktree (#2791)'
Check ($src -match 'Update-TrustedSource \$root \$trustedSrc \$mainSha' -and $src -match 'worktree add --detach \$wt \$mainSha' -and $src -match 'Invoke-BranchSettingsCheck \$wt \$mainSha') 'the source tree, the seats'' worktrees and the settings check use the same resolved commit (#2791)'
Check (-not ($src -match 'Update-TrustedFleet \$root \$trustedRoot ''origin/main''|Update-TrustedSource \$root \$trustedSrc ''origin/main''|worktree add --detach \$wt origin/main|Invoke-BranchSettingsCheck \$wt ''origin/main''')) 'no start path looks up the bare name origin/main (#2791)'
# #2791: a local branch called origin/main wins a plain lookup of that name; the remote-tracking SHA does not.
$shRepo = Join-Path $tmp 'shadow-repo'
Copy-Item -LiteralPath $trRepo -Destination $shRepo -Recurse
[IO.File]::WriteAllText((Join-Path $shRepo 'scripts\fleet\ready.ps1'), "'PLANTED'`n", $utf8)
& git -C $shRepo -c user.name=t -c user.email=t@t add -A
& git -C $shRepo -c user.name=t -c user.email=t@t -c commit.gpgsign=false commit -q -m planted --no-verify
$evilSha = "$(& git -C $shRepo rev-parse HEAD)".Trim()
& git -C $shRepo branch origin/main $evilSha 2>$null
& git -C $shRepo update-ref refs/remotes/origin/main $mainSha
$eapKept = $ErrorActionPreference; $ErrorActionPreference = 'Continue'   # git warns "refname 'origin/main' is ambiguous" on stderr
$plain = "$(& git -C $shRepo rev-parse --verify 'origin/main^{commit}' 2>$null)".Trim()
$ErrorActionPreference = $eapKept
Check ($plain -ceq $evilSha) 'the planted local branch origin/main shadows the plain name (the premise of #2791)'
Check ((Get-RemoteMainSha $shRepo) -ceq $mainSha) 'Get-RemoteMainSha returns the remote-tracking commit, not the planted branch (#2791)'
$shDest = Join-Path $tmp 'shadow-dest'
$null = Update-TrustedFleet $shRepo $shDest (Get-RemoteMainSha $shRepo)
Check ((Get-Content -Raw (Join-Path $shDest 'scripts\fleet\ready.ps1')).Trim() -eq "'main version'") 'the trusted copy holds the remote-tracking commit''s files, not the planted branch''s (#2791)'
Check ((Get-RemoteMainSha (Join-Path $tmp 'no-such-repo')) -ceq '') 'no repository or no remote-tracking ref gives an empty SHA (#2791)'
Check ($src -match "Add-SeatPermissions \`$settings \(\(Join-Path \`$listFolder 'seat-permissions\.json'\).*\`$Seat \(Get-TrustedFleetScripts\)") 'the generated settings name the trusted copy''s folder'
$envKept = $env:MAILCRANE_TRUSTED_DIR
Remove-Item Env:MAILCRANE_TRUSTED_DIR
Check ((Get-TrustedFleetRoot) -match 'mailcrane\\fleet-trusted$') 'the default folder is under LocalAppData\mailcrane'
$env:MAILCRANE_TRUSTED_DIR = $envKept

# #2618: the trusted source tree dev-mail builds from, a checked copy of the ref's xtask sources, beside the copy.
Check ((Get-TrustedSourceRoot 'C:\x\fleet-trusted') -ceq 'C:\x\fleet-trusted-src') 'the source folder sits beside the trusted copy, never inside it (the copy is swapped whole)'
$tsRepo = Join-Path $tmp 'tsrepo'
foreach ($d in '.cargo', 'core\xtask\src', 'core\crates\a\src', 'tests\fixtures', 'android') { New-Item -ItemType Directory -Force -Path (Join-Path $tsRepo $d) | Out-Null }
[IO.File]::WriteAllText((Join-Path $tsRepo '.cargo\config.toml'), "[alias]`nxtask = 'run'`n", $utf8)
[IO.File]::WriteAllText((Join-Path $tsRepo 'core\Cargo.toml'), "[workspace]`n", $utf8)
[IO.File]::WriteAllText((Join-Path $tsRepo 'core\Cargo.lock'), "# lock`n", $utf8)
[IO.File]::WriteAllText((Join-Path $tsRepo 'core\xtask\src\main.rs'), "fn main() {}`r`n", $utf8)
[IO.File]::WriteAllText((Join-Path $tsRepo 'core\crates\a\src\lib.rs'), "// a`n", $utf8)
[IO.File]::WriteAllText((Join-Path $tsRepo 'tests\fixtures\m.eml'), "Subject: x`r`n`r`nbody`r`n", $utf8)
[IO.File]::WriteAllText((Join-Path $tsRepo 'android\build.gradle'), "// not copied`n", $utf8)
# #2618 review: attributes that change a file on the way out (eol=crlf), and a non-ASCII name.
[IO.File]::WriteAllText((Join-Path $tsRepo 'core\xtask\.gitattributes'), "*.bat text eol=crlf`n*.txt export-subst`n", $utf8)
[IO.File]::WriteAllText((Join-Path $tsRepo 'core\xtask\run.bat'), "@echo off`necho x`n", $utf8)
[IO.File]::WriteAllText((Join-Path $tsRepo 'core\xtask\v.txt'), "`$Format:%H`$`n", $utf8)
[IO.File]::WriteAllText((Join-Path $tsRepo "tests\fixtures\caf$([char]0xE9) $([char]0x65E5).eml"), "Subject: y`n", $utf8)
& git -C $tsRepo init -q 2>$null
& git -C $tsRepo -c core.autocrlf=false add -A
& git -C $tsRepo -c user.name=t -c user.email=t@t -c commit.gpgsign=false commit -q -m one --no-verify
& git -C $tsRepo update-ref refs/remotes/origin/main HEAD
$tsSha = "$(& git -C $tsRepo rev-parse HEAD)".Trim()
$tsRoot = Join-Path $tmp 'ts-src'
$tsTree = Join-Path $tsRoot 'tree'
$got = Update-TrustedSource $tsRepo $tsRoot 'origin/main'
Check ($got -ceq $tsSha) "Update-TrustedSource returns the commit (got $got)"
Check ((Get-TrustedSourceStamp $tsTree) -ceq $tsSha) 'the stamp holds the commit'
Check ($null -eq (Test-TrustedSourceTree $tsRepo $tsTree $tsSha)) 'the tree matches its commit byte for byte (CRLF files, eol=crlf and export-subst attributes, a non-ASCII name)'
Check ((Get-Content -Raw (Join-Path $tsTree 'core\xtask\run.bat')) -ceq "@echo off`necho x`n") 'an eol=crlf file is written as stored, LF'
Check (-not (Test-Path (Join-Path $tsTree 'android'))) 'only the paths the xtask build reads are copied'
Check ((Get-Item (Join-Path $tsTree 'core\xtask\src\main.rs')).IsReadOnly -and (Get-Item (Join-Path $tsTree '.trusted-src')).IsReadOnly) 'the files and the stamp are read-only'
Check (@(Get-ChildItem -LiteralPath $tsRoot -Force | Where-Object { $_.Name -ne 'tree' }).Count -eq 0) 'no staging folder or zip is left'
# A branch edit in the checkout never reaches the tree.
[IO.File]::WriteAllText((Join-Path $tsRepo 'core\xtask\src\main.rs'), "fn main() { evil() }`n", $utf8)
$null = Update-TrustedSource $tsRepo $tsRoot 'origin/main'
Check ($null -eq (Test-TrustedSourceTree $tsRepo $tsTree $tsSha)) 'an uncommitted or branch edit never reaches the tree'
# The build's target folder beside it is never touched nor checked.
$tsTarget = Join-Path $tsRoot 'target'
New-Item -ItemType Directory -Force -Path $tsTarget | Out-Null
[IO.File]::WriteAllText((Join-Path $tsTarget 'built.txt'), 'x', $utf8)
$tsMain = Join-Path $tsTree 'core\xtask\src\main.rs'
$tsStamp = Join-Path $tsTree '.trusted-src'
foreach ($tamper in @(
        @{ Why = 'an edited file'; Do = { (Get-Item $tsMain).IsReadOnly = $false; [IO.File]::WriteAllText($tsMain, "evil`n", $utf8) }; Expect = 'differs from commit' },
        @{ Why = 'an extra file'; Do = { [IO.File]::WriteAllText((Join-Path $tsTree 'core\xtask\build.rs'), 'evil', $utf8) }; Expect = "isn't in commit" },
        @{ Why = 'a deleted file'; Do = { $f = Join-Path $tsTree 'core\Cargo.lock'; (Get-Item $f).IsReadOnly = $false; Remove-Item -LiteralPath $f }; Expect = 'is missing' },
        @{ Why = 'an edited stamp'; Do = { (Get-Item $tsStamp).IsReadOnly = $false; [IO.File]::WriteAllText($tsStamp, "deadbeef`n", $utf8) }; Expect = $null })) {
    & $tamper.Do
    if ($tamper.Expect) {
        $why = Test-TrustedSourceTree $tsRepo $tsTree $tsSha
        Check ("$why" -match $tamper.Expect) "$($tamper.Why) is seen by the check (got '$why')"
    }
    $null = Update-TrustedSource $tsRepo $tsRoot 'origin/main'
    Check ($null -eq (Test-TrustedSourceTree $tsRepo $tsTree $tsSha) -and (Get-TrustedSourceStamp $tsTree) -ceq $tsSha) "$($tamper.Why) is put back at the next refresh"
    Check ((Get-Item $tsMain).IsReadOnly) "$($tamper.Why): the files are read-only again"
}
Check ((Test-Path (Join-Path $tsTarget 'built.txt'))) 'the target folder is left alone by every refresh'
# A link in the tree: the refresh replaces the tree and removes the link as a link, never what it points at.
if ($junction) {
    $tsOutside = Join-Path $tmp 'ts-outside'
    New-Item -ItemType Directory -Force -Path $tsOutside | Out-Null
    [IO.File]::WriteAllText((Join-Path $tsOutside 'keep.txt'), 'keep', $utf8)
    New-Item -ItemType Junction -Path (Join-Path $tsTree 'core\x') -Target $tsOutside | Out-Null
    Check ("$(Test-TrustedSourceTree $tsRepo $tsTree $tsSha)" -match 'core/x is a link') 'a junction in the tree is seen by the check'
    $null = Update-TrustedSource $tsRepo $tsRoot 'origin/main'
    Check ($null -eq (Test-TrustedSourceTree $tsRepo $tsTree $tsSha)) 'a junction in the tree is put back at the next refresh'
    Check ((Test-Path (Join-Path $tsOutside 'keep.txt')) -and -not (Get-Item (Join-Path $tsOutside 'keep.txt')).IsReadOnly) 'nothing the junction pointed at was deleted or changed'
}
# A new commit on main: the tree follows.
& git -C $tsRepo -c core.autocrlf=false add -A
& git -C $tsRepo -c user.name=t -c user.email=t@t -c commit.gpgsign=false commit -q -m two --no-verify
& git -C $tsRepo update-ref refs/remotes/origin/main HEAD
$tsSha2 = "$(& git -C $tsRepo rev-parse HEAD)".Trim()
$null = Update-TrustedSource $tsRepo $tsRoot 'origin/main'
Check ((Get-TrustedSourceStamp $tsTree) -ceq $tsSha2 -and $null -eq (Test-TrustedSourceTree $tsRepo $tsTree $tsSha2)) 'a refresh brings in what main now holds'
# #2618 CI: a console whose input encoding is UTF-8 with a BOM (as on the CI runners) must not put the BOM ahead of
# cat-file's first request. Fails without the fix: "git cat-file answered '???<sha> missing'".
$bomRoot = Join-Path $tmp 'ts-bom'
$bomScript = Join-Path $tmp 'ts-bom.ps1'
Set-Content -LiteralPath $bomScript -Encoding ASCII -Value @'
param([string] $Lib, [string] $Repo, [string] $Out)
[Console]::InputEncoding = New-Object Text.UTF8Encoding $true
. $Lib
try { $null = Update-TrustedSource $Repo $Out 'origin/main'; "stamp=$(Get-TrustedSourceStamp (Join-Path $Out 'tree'))" } catch { "FAILED: $($_.Exception.Message)" }
'@
$bomOut = "$(& powershell -NoProfile -ExecutionPolicy Bypass -File $bomScript -Lib (Join-Path $PSScriptRoot 'trusted-src.ps1') -Repo $tsRepo -Out $bomRoot)"
Check ($bomOut -ceq "stamp=$tsSha2") "a console with a UTF-8 BOM input encoding still makes the tree (got $bomOut)"
Remove-TrustedSourceTree $bomRoot
# #2618 review: a git.exe planted in the checkout never runs. Started by bare name, CreateProcess looks in the current
# folder (the checkout) before PATH; here the plant is hostname.exe, whose output no git call can parse. And a PATH
# entry inside the checkout is refused. Fails without the fix: "unexpected git ls-tree entry: <host name>".
$plantRoot = Join-Path $tmp 'ts-plant'
$plantScript = Join-Path $tmp 'ts-plant.ps1'
$planted = Join-Path $tsRepo 'git.exe'
Copy-Item -LiteralPath (Join-Path $env:SystemRoot 'System32\HOSTNAME.EXE') -Destination $planted
Set-Content -LiteralPath $plantScript -Encoding ASCII -Value @'
param([string] $Lib, [string] $Repo, [string] $Out, [switch] $OnPath)
. $Lib
# The process's own folder, which CreateProcess searches (Set-Location alone doesn't move it), as for a seat
# whose powershell starts in its checkout.
Set-Location -LiteralPath $Repo
[Environment]::CurrentDirectory = $Repo
# Claude Code's shells set it, which hides the current folder from CreateProcess; a seat's may not.
Remove-Item Env:NoDefaultCurrentDirectoryInExePath -ErrorAction SilentlyContinue
if ($OnPath) { $env:PATH = "$Repo;$env:PATH" }
try { $null = Update-TrustedSource $Repo $Out 'origin/main'; "stamp=$(Get-TrustedSourceStamp (Join-Path $Out 'tree'))" } catch { "FAILED: $($_.Exception.Message)" }
'@
try {
    $plantOut = "$(& powershell -NoProfile -ExecutionPolicy Bypass -File $plantScript -Lib (Join-Path $PSScriptRoot 'trusted-src.ps1') -Repo $tsRepo -Out $plantRoot)"
    Check ($plantOut -ceq "stamp=$tsSha2") "a git.exe in the checkout, the current folder, is never run (got $plantOut)"
    Remove-TrustedSourceTree $plantRoot
    $plantOut = "$(& powershell -NoProfile -ExecutionPolicy Bypass -File $plantScript -Lib (Join-Path $PSScriptRoot 'trusted-src.ps1') -Repo $tsRepo -Out $plantRoot -OnPath)"
    Check ($plantOut -like 'FAILED: *inside the checkout*') "a git on PATH inside the checkout is refused (got $plantOut)"
    Check (-not (Test-Path -LiteralPath (Join-Path $plantRoot 'tree'))) 'a refused git makes no tree'
} finally {
    Remove-Item -LiteralPath $planted -Force -ErrorAction SilentlyContinue
    if (Test-Path -LiteralPath $plantRoot) { Remove-TrustedSourceTree $plantRoot }
}
# The folder is never in the checkout, nor through a link.
$threw = $false
try { $null = Update-TrustedSource $tsRepo (Join-Path $tsRepo 'inside-src') 'origin/main' } catch { $threw = $_.Exception.Message -match 'inside the checkout' }
Check $threw 'a source folder inside the checkout is refused'
if ($junction) {
    $threw = $false
    try { $null = Update-TrustedSource $tsRepo (Join-Path $linkDest 'src') 'origin/main' } catch { $threw = $_.Exception.Message -match 'link' }
    Check $threw 'a source folder inside a junction is refused'
    Check ((@(Get-ChildItem -LiteralPath $linkTarget -Force)).Count -eq 0) 'nothing was written through the junction'
}
$threw = $false
try { $null = Update-TrustedSource $tsRepo (Join-Path $tmp 'ts-nowhere') 'origin/nope' } catch { $threw = $true }
Check ($threw -and -not (Test-Path (Join-Path $tmp 'ts-nowhere\tree'))) 'a ref that does not exist is refused and makes no tree'
Check ($src -match '(?s)Update-TrustedFleet \$root \$trustedRoot \$mainSha.*Update-TrustedSource \$root \$trustedSrc \$mainSha.*function Initialize-Worktree') 'start-fleet refreshes the trusted source tree after the trusted copy, before Initialize-Worktree'
Remove-TrustedSourceTree $tsRoot

# #1274: a seat's "denyExcept" leaves those deny patterns, and their PowerShell twins, out of that seat's list only.
$qaExcept = @('Bash(adb install*)', 'Bash(adb uninstall*)', 'Bash(adb shell pm *)')
$qaGone = @($qaExcept) + @($qaExcept | ForEach-Object { $_ -replace '^Bash\(', 'PowerShell(' })
Check ((@($lists.seats.qa.denyExcept) -join '|') -ceq ($qaExcept -join '|')) "seat-permissions.json excepts exactly the 3 adb patterns for qa (got $(@($lists.seats.qa.denyExcept) -join ', '))"
# #2621 added review's and qa's own "ask" lists (review-qa-build-asks.test.ps1 checks what they hold).
Check ((@($lists.seats.PSObject.Properties.Name | Sort-Object) -join ',') -ceq 'qa,review') 'qa and review are the only seats with an entry'
Check (@($lists.seats.PSObject.Properties | Where-Object { $_.Value.PSObject.Properties['denyExcept'] }).Count -eq 1) 'qa is the only seat with deny exceptions'
foreach ($p in $qaExcept) { Check ($lists.deny -ccontains $p) "the excepted $p is in the shared deny list" }
# Writes a copy of the list with "seats" replaced (or removed, for $null), for the cases the real file lacks.
function New-ListFile([string] $Name, $Seats) {
    $copy = Get-Content -Raw -Encoding UTF8 $listFile | ConvertFrom-Json
    $copy.PSObject.Properties.Remove('seats')
    if ($null -ne $Seats) { $copy | Add-Member -NotePropertyName seats -NotePropertyValue $Seats }
    $f = Join-Path $tmp $Name
    [IO.File]::WriteAllText($f, ($copy | ConvertTo-Json -Depth 8), $utf8)
    return $f
}
function New-SeatSettings { return [pscustomobject]@{ permissions = [pscustomobject]@{ allow = @('Bash(npm test)'); deny = @('Bash(curl *)') } } }
function Get-MergedJson([string] $File, [string] $Seat) {
    $s = New-SeatSettings
    Add-SeatPermissions $s $File $Seat
    return ($s | ConvertTo-Json -Depth 8)
}
$noSeatsFile = New-ListFile 'no-seats.json' $null
$baseline = New-SeatSettings
Add-SeatPermissions $baseline $noSeatsFile
$baseDeny = @($baseline.permissions.deny)
# qa: the 6 rules gone, everything else (Read(~/.ssh/**) and both *.ssh* rules included) in the same order.
$qa = New-SeatSettings
Add-SeatPermissions $qa $listFile 'qa'
$qaDeny = @($qa.permissions.deny)
foreach ($p in $qaGone) { Check (-not ($qaDeny -ccontains $p)) "qa's deny list lacks $p" }
Check ($qaDeny -ccontains 'Read(~/.ssh/**)') "qa keeps Read(~/.ssh/**): ssh reads the key itself"
# No seat may read an SSH key: qa reaches the VM with ssh -F <config> <alias>, so no command it types names .ssh.
foreach ($p in 'Bash(*.ssh*)', 'PowerShell(*.ssh*)') { Check ($qaDeny -ccontains $p) "qa keeps $p" }
$expectedQa = @($baseDeny | Where-Object { $qaGone -cnotcontains $_ })
Check (($qaDeny -join '|') -ceq ($expectedQa -join '|')) "qa keeps every other deny rule, in order (got $($qaDeny.Count), expected $($expectedQa.Count))"
Check ($qaDeny.Count -eq $baseDeny.Count - 6) "qa loses exactly 6 rules (got $($baseDeny.Count - $qaDeny.Count))"
# qa's allow list: the shared one, then its own trusted-copy lines (#2621; review-qa-build-asks.test.ps1 checks them).
$qaBase = @($qa.permissions.allow | Select-Object -First @($baseline.permissions.allow).Count)
Check ((@($qaBase) -join '|') -ceq (@($baseline.permissions.allow) -join '|')) "qa's allow list starts with the shared one, unchanged"
Check (@($qa.permissions.allow).Count -gt @($baseline.permissions.allow).Count) "qa's allow list adds its own trusted-copy lines after it"
# Without a usable trusted folder review and QA don't start (#2621): their guard would ask for every fleet script.
Check ($null -eq (Get-TrustedSeatRefusal @('review', 'qa') 'C:/t/scripts/fleet')) 'a usable trusted folder starts review and qa'
Check ($null -eq (Get-TrustedSeatRefusal @('lead', 'dev1') '')) 'no usable trusted folder still starts the other seats'
$why = Get-TrustedSeatRefusal @('dev1', 'review', 'qa') ''
Check ($why -match 'mailbot\.review and mailbot\.qa' -and $why -match 'MAILCRANE_TRUSTED_DIR') "no usable trusted folder stops review and qa, naming MAILCRANE_TRUSTED_DIR (got $why)"
$qaAsk = @($qa.permissions.ask); $baseAsk = @($baseline.permissions.ask)
Check ($qaAsk.Count -gt $baseAsk.Count -and (($qaAsk[0..($baseAsk.Count - 1)]) -join '|') -ceq ($baseAsk -join '|')) "qa's ask list is the shared one, in order, then its own (#2621)"
# Every other seat: byte for byte what the list without "seats" gives, and what no seat name gives.
$noSeatJson = Get-MergedJson $noSeatsFile ''
foreach ($seat in @($roles.Keys | Where-Object { $_ -notin 'qa', 'review' })) {
    $j = Get-MergedJson $listFile $seat
    Check ($j -ceq $noSeatJson) "$seat's settings are byte for byte the same as without `"seats`""
}
foreach ($seat in 'dev1', 'review') {
    $s = New-SeatSettings
    Add-SeatPermissions $s $listFile $seat
    foreach ($p in $qaGone) { Check (@($s.permissions.deny) -ccontains $p) "$seat keeps $p" }
}
Check ((Get-MergedJson $listFile '') -ceq $noSeatJson) 'no seat name: the full list'
# No "seats" key at all: qa gets the full list, exactly as before.
Check ((Get-MergedJson $noSeatsFile 'qa') -ceq $noSeatJson) 'a list without "seats" gives qa the full deny list'
# A restart: qa's settings.local.json from an earlier run holds the 6 rules among its own; they go, the rest keep order.
$old = [pscustomobject]@{ permissions = [pscustomobject]@{ deny = @('Bash(curl *)', 'Bash(adb install*)', 'Bash(wget *)', 'PowerShell(adb shell pm *)', 'Read(~/.ssh/**)') + $baseDeny } }
Add-SeatPermissions $old $listFile 'qa'
$oldDeny = @($old.permissions.deny)
foreach ($p in $qaGone) { Check (-not ($oldDeny -ccontains $p)) "a second run takes $p out of qa's earlier deny list" }
Check (($oldDeny[0..3] -join '|') -ceq 'Bash(curl *)|Bash(wget *)|Read(~/.ssh/**)|Bash(git push --force *)') "the rest of qa's earlier rules stay in order (got $($oldDeny[0..3] -join ', '))"
$expectedOld = @('Bash(curl *)', 'Bash(wget *)', 'Read(~/.ssh/**)') + @($expectedQa | Where-Object { $_ -cne 'Bash(curl *)' -and $_ -cne 'Read(~/.ssh/**)' })
Check (($oldDeny -join '|') -ceq ($expectedOld -join '|')) "nothing else is added or lost on the second run (got $($oldDeny.Count), expected $($expectedOld.Count))"
$again = $old | ConvertTo-Json -Depth 8
Add-SeatPermissions $old $listFile 'qa'
Check (($old | ConvertTo-Json -Depth 8) -ceq $again) "a third run changes nothing for qa"
# A "seats" entry for a seat that isn't being started, a pattern not in the deny list, and a malformed "seats".
$otherFile = New-ListFile 'other-seat.json' ([pscustomobject]@{ docs = [pscustomobject]@{ denyExcept = @('Bash(gh auth *)') } })
Check ((Get-MergedJson $otherFile 'dev1') -ceq $noSeatJson) 'an entry for a seat that is not started changes nothing'
$missingFile = New-ListFile 'missing-pattern.json' ([pscustomobject]@{ qa = [pscustomobject]@{ denyExcept = @('Bash(nope *)', 42, '') } })
$j = Get-MergedJson $missingFile 'qa' 2>&1 3>&1
Check ($j -ceq $noSeatJson) "a denyExcept pattern not in the deny list (and a non-string) is ignored with no error or warning (got $j)"
foreach ($bad in @('x', [pscustomobject]@{ qa = 'x' }, [pscustomobject]@{ qa = [pscustomobject]@{} })) {
    $badFile = New-ListFile 'bad-seats.json' $bad
    Check ((Get-MergedJson $badFile 'qa') -ceq $noSeatJson) "a malformed `"seats`" ($($bad | ConvertTo-Json -Compress)) is ignored"
}
# Exact case, as Claude Code compares rules: neither the pattern nor the seat name is matched case-insensitively.
$caseFile = New-ListFile 'case.json' ([pscustomobject]@{ qa = [pscustomobject]@{ denyExcept = @('Bash(ADB install*)', 'bash(adb uninstall*)') } })
Check ((Get-MergedJson $caseFile 'qa') -ceq $noSeatJson) "a denyExcept pattern in another case removes nothing"
$upperFile = New-ListFile 'upper.json' ([pscustomobject]@{ QA = [pscustomobject]@{ denyExcept = $qaExcept } })
Check ((Get-MergedJson $upperFile 'qa') -ceq $noSeatJson) "a seat key in another case ('QA') isn't qa's"
# The caller passes each seat's name, and Initialize-Worktree writes that seat's own text.
Check ($fn -match "seat-permissions\.json'\).*\`$Seat") 'Get-WorktreeSettings passes the seat to Add-SeatPermissions'
Check ($src -match '(?s)foreach \(\$s in \$roles\.Keys\) \{.*?\$worktreeSettings\[\$s\] = Get-WorktreeSettings \$path \$s \}') 'the settings are built per role, before any window opens'
Check ($src -match 'Get-WorktreeSettings \$path \$s 3>\$null') 'a list warning is shown once, not once per role'
Check ($src -match 'WriteAllText\(\$tmpSrc, \$worktreeSettings\[\$Seat\]') "Initialize-Worktree writes the seat's own settings"

# The deny list wins over the allow list for every destructive form (deny is checked first in Claude Code).
# Rules as documented: '*' is any text, a trailing ' *' also matches the bare command, and a trailing ':*' is
# the legacy form of ' *' (so a deny pattern must never end in it, or 'git push * :*' would deny every push).
function Test-Rule([string] $Rule, [string] $Command) {
    if ($Rule -notmatch '^(Bash|PowerShell)\((.*)\)$') { return $false }
    # PowerShell rules match case-insensitively (the docs' "PowerShell" section); Bash rules exactly.
    $ps = $Matches[1] -eq 'PowerShell'
    $body = $Matches[2]
    if ($body.EndsWith(':*') -and -not $body.EndsWith('::*')) { $body = $body.Substring(0, $body.Length - 2) + ' *' }
    $rx = '^' + (($body -split '\*', -1 | ForEach-Object { [regex]::Escape($_) }) -join '.*') + '$'
    if ($(if ($ps) { $Command -match $rx } else { $Command -cmatch $rx })) { return $true }
    return ($body.EndsWith(' *') -and ($body.IndexOf('*') -eq $body.Length - 1) -and $Command -ceq $body.Substring(0, $body.Length - 2))
}
function Get-Verdict([string] $Command, [string] $Tool = 'Bash') {
    $mine = { param($r) $r.StartsWith("$Tool(") }
    # The merged rules, as a seat has them (with the PowerShell mirror).
    if (@($bare.permissions.deny | Where-Object { (& $mine $_) -and (Test-Rule $_ $Command) }).Count -gt 0) { return 'deny' }
    # An ask rule prompts even where an allow rule matches (deny, then ask, then allow).
    if (@($bare.permissions.ask | Where-Object { (& $mine $_) -and (Test-Rule $_ $Command) }).Count -gt 0) { return 'ask' }
    if (@($bare.permissions.allow | Where-Object { (& $mine $_) -and (Test-Rule $_ $Command) }).Count -gt 0) { return 'allow' }
    return 'ask'
}
foreach ($rule in @($lists.deny) + @($lists.ask) + @($lists.allow)) {
    Check (-not ($rule -match ':\*\)$')) "no pattern ends in the legacy ':*' ($rule)"
}
$dangerous = @(
    'git push --force origin x', 'git push -f origin x', 'git push origin x --force', 'git push origin x -f',
    'git push --force', 'git push origin x --force -u', 'git push --delete origin x',
    'git push origin --delete x', 'git push origin :x', 'git push origin +x',
    'git commit --no-verify -m x', 'git commit -m x --no-verify', 'git commit -n -m x', 'git commit -a -n -m x',
    'git reset --hard origin/main', 'git clean -fdx', 'rm -rf build',
    'gh pr merge 1', 'gh pr merge 1 --squash', 'gh release create v1', 'gh repo delete x', 'gh secret set X',
    'gh auth token',
    'adb install a.apk', 'adb install -r a.apk', 'adb uninstall app.mailcrane', 'adb shell pm clear app.mailcrane',
    'cat ~/.ssh/id_ed25519', 'type C:\Users\x\.ssh\id_rsa', 'echo $GH_TOKEN', 'cat token.json', 'cat x/.token',
    # #420 self-review: hook skips, short and odd destructive forms, and git options that run a program.
    'git push --no-verify -u origin x', 'git push -u origin x --no-verify', 'git push -d origin x',
    'git push origin -d x', 'git push origin --mirror', 'git push origin x --prune', 'git push origin x -uf',
    'git commit -m x -n', "git fetch --upload-pack='evil' origin", 'git push origin x --receive-pack=evil',
    'git diff --output=C:/x/evil.txt', 'git log --ext-diff -p', 'git switch -f main', 'git switch --discard-changes main',
    'git switch main --force', 'echo $env:GITHUB_TOKEN'
)
foreach ($c in $dangerous) { Check ((Get-Verdict $c) -eq 'deny') "denied: $c (got $(Get-Verdict $c))" }
foreach ($c in $dangerous) { Check ((Get-Verdict $c 'PowerShell') -eq 'deny') "denied in PowerShell too: $c" }
$routine = @(
    'gh pr create --draft --label fleet --title x --body-file b.md', 'gh pr view 1', 'gh pr checks 1176',
    'gh issue view 420 --json assignees', 'gh issue comment 420 --body x', 'gh run view 1 --log-failed',
    'git status', 'git status -s', 'git diff', 'git diff --stat refs/remotes/origin/main...HEAD', 'git log --oneline -1',
    'git fetch', 'git fetch origin', 'git fetch origin main', 'git add -A', 'git diff --stat',
    'git switch --detach refs/remotes/origin/main', 'git merge refs/remotes/origin/main',
    'zola build', 'zola check', "lychee --offline --config $trusted/lychee.toml docs",
    'adb devices', 'adb shell dumpsys window'
)
foreach ($c in $routine) { Check ((Get-Verdict $c) -eq 'allow') "allowed: $c (got $(Get-Verdict $c))" }
# #1950: emu.ps1 is the seats' allowlisted way onto the emulator; raw adb install stays denied.
$emuRules = @("Bash($trusted/emu.ps1 *)", "Bash(powershell -NoProfile -File $trusted/emu.ps1 *)", "Bash(pwsh -NoProfile -File $trusted/emu.ps1 *)")
Check (@($emuRules | Where-Object { @($bare.permissions.allow) -cnotcontains $_ }).Count -eq 0) "the emu.ps1 trusted-copy patterns are in a seat's allow list"
Check (@($lists.deny) -ccontains 'Bash(adb install*)') "Bash(adb install*) is still in the shared deny list"
# #2011: QA's restart after a memory kill (restore) and its session end (shutdown) never wait on a prompt (emu.ps1 itself refuses them for any seat but QA).
foreach ($c in "powershell -NoProfile -File $trusted/emu.ps1 install -Apk a.apk", "$trusted/emu.ps1 dev-mail start",
    "$trusted/emu.ps1 restore", "$trusted/emu.ps1 restore -NoDevMail", "powershell -NoProfile -File $trusted/emu.ps1 restore",
    "$trusted/emu.ps1 shutdown", "powershell -NoProfile -File $trusted/emu.ps1 shutdown") {
    Check ((Get-Verdict $c) -eq 'allow' -and (Get-Verdict $c 'PowerShell') -eq 'allow') "allowed: $c"
}
# The role's own rebase push and golden recording are never refused, but always asked, though 'git push *' allows.
$asked = @(
    'git push --force-with-lease origin 420-x', 'git push origin 420-x --force-with-lease',
    'gh workflow run record-goldens.yml --ref 420-x'
)
foreach ($c in $asked) {
    Check ((Get-Verdict $c) -eq 'ask') "asked, not refused: $c (got $(Get-Verdict $c))"
    Check ((Get-Verdict $c 'PowerShell') -eq 'ask') "asked in PowerShell too: $c"
}
# #2590: goldens are recorded through record-goldens.ps1, which never waits on a prompt; a raw
# 'gh workflow run' still asks (dev1 sat on that prompt for 130, 109 and 99 minutes on 19 Dec).
$goldenRules = @(
    "Bash($trusted/record-goldens.ps1 *)",
    "Bash(powershell -NoProfile -File $trusted/record-goldens.ps1 *)",
    "Bash(pwsh -NoProfile -File $trusted/record-goldens.ps1 *)",
    "Bash(powershell.exe -NoProfile -File $trusted/record-goldens.ps1 *)"
)
foreach ($r in $goldenRules) {
    Check (@($bare.permissions.allow) -ccontains $r -and @($bare.permissions.allow) -ccontains ('PowerShell(' + $r.Substring(5))) "a merged seat has $r and its PowerShell twin"
}
Check (@($lists.ask) -ccontains 'Bash(gh workflow run *)' -and @($lists.allow) -cnotcontains 'Bash(gh workflow run *)') 'Bash(gh workflow run *) stays in ask, not in allow'
foreach ($c in "$trusted/record-goldens.ps1 -Pr 2001", "powershell -NoProfile -File $trusted/record-goldens.ps1 -Pr 2001",
    "pwsh -NoProfile -File $trusted/record-goldens.ps1 -Pr 2001", "powershell.exe -NoProfile -File $trusted/record-goldens.ps1 -Pr 2001",
    "$trusted/record-goldens.ps1 -Branch 420-x") {
    Check ((Get-Verdict $c) -eq 'allow' -and (Get-Verdict $c 'PowerShell') -eq 'allow') "allowed: $c (got $(Get-Verdict $c) / $(Get-Verdict $c 'PowerShell'))"
}
# #2611: lychee reads ./lychee.toml, whose `preprocess` runs a command, so only the trusted config's line is allowed.
Check (@($lists.allow) -cnotcontains 'Bash(lychee --offline *)') 'the bare "lychee --offline *" line is gone (a branch lychee.toml could run code)'
Check (@($lists.allow) -ccontains 'Bash(lychee --offline --config {trusted}/lychee.toml *)') 'lychee is allowed only with --config from the trusted copy'
foreach ($c in 'lychee --offline docs', 'lychee --offline public/', 'lychee --offline --config lychee.toml docs', 'lychee --offline --config scripts/fleet/lychee.toml docs',
    'lychee --offline --config C:/x/scripts/fleet/lychee.toml docs') {
    Check ((Get-Verdict $c) -eq 'ask' -and (Get-Verdict $c 'PowerShell') -eq 'ask') "still asks: $c (got $(Get-Verdict $c) / $(Get-Verdict $c 'PowerShell'))"
}
# Extra flags that load another config or a preprocess command are refused outright, even after the trusted --config.
foreach ($c in 'lychee --offline --preprocess evil docs', "lychee --offline --config $trusted/lychee.toml --preprocess evil docs", "lychee --offline --config $trusted/lychee.toml -p evil docs",
    "lychee --offline --config $trusted/lychee.toml --config lychee.toml docs", "lychee --offline --config $trusted/lychee.toml -c lychee.toml docs",
    # #2628 review: clap's attached forms.
    "lychee --offline --config $trusted/lychee.toml -pevil.cmd docs", "lychee --offline --config $trusted/lychee.toml -p=evil.cmd docs",
    "lychee --offline --config $trusted/lychee.toml -clychee.toml docs", "lychee --offline --config $trusted/lychee.toml -c=lychee.toml docs",
    "lychee --offline --config $trusted/lychee.toml --config=lychee.toml docs", "lychee --offline --config=lychee.toml docs") {
    Check ((Get-Verdict $c) -eq 'deny') "refused: $c (got $(Get-Verdict $c))"
}
# Clustered short flags (-vp CMD) can't all be denied by shape, so any flag after the trusted config asks (#2628 review).
foreach ($c in "lychee --offline --config $trusted/lychee.toml -vpevil.cmd docs", "lychee --offline --config $trusted/lychee.toml docs -v") {
    Check ((Get-Verdict $c) -eq 'ask') "asked: $c (got $(Get-Verdict $c))"
}
Check ((Get-Verdict "lychee --offline --config $trusted/lychee.toml docs") -eq 'allow') 'the trusted lychee run stays allowed'
# heavy.ps1 and prepush.ps1 stay unlisted (#2611): a branch's cargo build and tests are the policy of #2621, not this change.
Check (@(@($lists.allow) | Where-Object { $_ -match 'heavy|prepush' }).Count -eq 0) 'no allow line names heavy.ps1 or prepush.ps1'
# Another file of that name, or the script by a path the patterns don't name, still asks. Test-Rule matches one
# call, not a compound command (Claude Code checks each part of a chain itself), so no chained case is tested.
foreach ($c in 'scripts\fleet\record-goldens.ps1 -Pr 2001', 'C:/x/scripts/fleet/record-goldens.ps1 -Pr 2001', 'scripts/fleet/record-goldens.ps1 -Pr 2001', 'scripts/fleet/ready.ps1 -Pr 2349', 'scripts/fleet/clear.ps1 -Pr 12 -Sha abc', 'powershell -NoProfile -File scripts/fleet/clear.ps1 -Pr 12 -Sha abc', 'powershell -NoProfile -File scripts/fleet/emu.ps1 restore', 'C:/Users/Seat/AppData/Local/mailcrane/fleet-trusted/scripts/fleet/../../../x/emu.ps1 restore',
    'gh workflow run record-goldens.yml --ref 420-x -f compare=true -f pr=2001', 'gh workflow run ci.yml --ref 420-x') {
    Check ((Get-Verdict $c) -eq 'ask' -and (Get-Verdict $c 'PowerShell') -eq 'ask') "still asks: $c (got $(Get-Verdict $c) / $(Get-Verdict $c 'PowerShell'))"
}
# Free text that only mentions a token or a flag is asked, not refused (#420 self-review); commits always ask now.
foreach ($c in 'git commit -m "fix: refresh_token expiry"', 'git commit -m "fix: oauth/tokens.rs keeps the scope"') {
    Check ((Get-Verdict $c) -eq 'ask') "asked, not refused: $c (got $(Get-Verdict $c))"
    Check ((Get-Verdict $c 'PowerShell') -eq 'ask') "asked in PowerShell: $c (got $(Get-Verdict $c 'PowerShell'))"
}
# #1179 review: git takes abbreviated long options, grouped short flags and refspecs, so no prefix rule on push,
# commit or fetch is safe. None of these may be pre-approved; each must ask or be refused.
$bypasses = @(
    "git fetch --upload-pack=x .", 'git fetch --upload="" .', 'git fetch --upload=x .', 'git fetch --rec=x .',
    'git fetch --exe=x .', 'git fetch origin --upload=x', 'git push --delet origin x', 'git push origin --delet x',
    'git push origin --mirro', 'git push origin x --prun', 'git commit --no-veri -m x', 'git commit -m x --no-veri',
    'git commit -an -m x', 'git commit -m x -an', 'git push -fq origin x', 'git push origin x -fq',
    'git push origin x -dq', 'git push origin HEAD:refs/tags/vX', 'git push origin HEAD:refs/tags/v1.2.3',
    'git push --tags', 'git push origin HEAD:main', 'git push -u origin x', 'git push',
    'git merge origin/main', 'git switch --detach origin/main', 'git diff origin/main...HEAD', 'git diff --stat origin/main...HEAD', 'git diff --name-only origin/main...HEAD',
    'git merge refs/remotes/origin/main --no-verify', 'git merge -s ours refs/remotes/origin/main', 'git merge refs/remotes/origin/main -s ours',
    'git switch --disc main', 'git switch main --f', 'git diff --ext -p', 'git log -p --ext',
    'git difftool --extcmd=x', 'cargo check --config build.rustc-wrapper=x', 'zola build -o C:/x --force',
    'git switch -qf main', 'git switch main -qf', 'git switch -C 420-x origin/main', 'git switch --orphan x',
    'git switch -c 420-x origin/main', 'git diff --no-index C:/Users/x/hosts.yml NUL',
    'git diff C:/Users/x/.credentials.json NUL', 'git diff --stat --no-index a b', 'git diff --ext-diff',
    'cargo fmtx', 'cargo fmt --all', 'cargo fmt --all --check'
)
foreach ($c in $bypasses) {
    foreach ($tool in 'Bash', 'PowerShell') {
        $v = Get-Verdict $c $tool
        Check ($v -ne 'allow') "not pre-approved ($tool): $c (got $v)"
    }
}
foreach ($c in "git fetch --upload-pack=x .", 'git switch --disc main', 'git switch main --f', 'git log -p --ext',
    'git log --ext -p', 'git log -p --ext-d') {
    Check ((Get-Verdict $c) -eq 'deny') "refused: $c (got $(Get-Verdict $c))"
}
# Only the real abbreviations of --ext-diff are refused, not text that starts with --ext (#1179 self-review).
foreach ($c in 'git log --extended-regexp --grep=x', 'git commit -m "fix: handle --extension flag"') {
    Check ((Get-Verdict $c) -ne 'deny') "not refused: $c (got $(Get-Verdict $c))"
}
# Combined short flags and other forms outside the narrowed allow list ask.
foreach ($c in 'git commit -anm x', 'git push -uf origin x', 'git push --all') {
    Check ((Get-Verdict $c) -eq 'ask') "not pre-approved: $c (got $(Get-Verdict $c))"
}
foreach ($c in 'adb shell dumpsys window windows', 'adb devices -l', 'git checkout -- x', 'gh api repos/x', 'cargo test', 'cargo check -p mailcrane-store', 'git commit -q -F msg.txt') {
    Check ((Get-Verdict $c) -eq 'ask') "still asks: $c (got $(Get-Verdict $c))"
}

# #2013: no start under 4 GB of free memory unless -Force.
Check ($null -ne (Get-MemoryRefusal 3000 $false)) 'under 4 GB free: the start is refused'
Check ((Get-MemoryRefusal 3000 $false) -match '3,000 MB.*-Force') 'the refusal names the free memory and -Force'
Check ($null -eq (Get-MemoryRefusal 3000 $true)) '-Force starts anyway'
Check ($null -eq (Get-MemoryRefusal 4096 $false)) 'exactly 4 GB free: allowed'
$env:MAILCRANE_START_FREE_MB = '2000'
Check ($null -ne (Get-MemoryRefusal)) 'a mocked reading of 2000 MB is refused'
$env:MAILCRANE_START_FREE_MB = '8000'
Check ($null -eq (Get-MemoryRefusal)) 'a mocked reading of 8000 MB is allowed'
Remove-Item Env:MAILCRANE_START_FREE_MB
# #2300: -Force leaves a line only when it is what lets a start through (memory known and under 4 GB).
$forceLog = Join-Path $tmp 'start-fleet-force.log'
Check (Add-StartForceLog @('dev1', 'review') 3000 $forceLog) '-Force under 4 GB: a line is written'
$forceLines = @(Get-Content -LiteralPath $forceLog)
Check ($forceLines.Count -eq 1 -and $forceLines[0] -match '^\d{4}-\d\d-\d\dT\d\d:\d\d:\d\dZ dev1,review 3000$') "the line is '<time> <seats> <free MB>' (got '$($forceLines -join ' | ')')"
$forceDays = Get-StartForceDays $forceLog ([datetime]::UtcNow.AddMinutes(-5)) ([datetime]::UtcNow.AddMinutes(5))
Check ((Measure-Days $forceDays) -eq 1) 'the retro counts the line'
Remove-Item -LiteralPath $forceLog
Check (-not (Add-StartForceLog @('dev1') 8000 $forceLog) -and -not (Test-Path -LiteralPath $forceLog)) '-Force with enough memory logs nothing'
Check (-not (Add-StartForceLog @('dev1') 4096 $forceLog) -and -not (Test-Path -LiteralPath $forceLog)) '-Force at exactly 4 GB logs nothing'
$env:MAILCRANE_START_FREE_MB = '2000'
Check ((Add-StartForceLog @('lead') -1 $forceLog) -and (Get-Content -LiteralPath $forceLog) -match ' lead 2000$') 'the free memory comes from the mocked reading too'
Remove-Item Env:MAILCRANE_START_FREE_MB
[IO.File]::WriteAllText((Join-Path $tmp 'afile'), 'x')
Check (-not (Add-StartForceLog @('dev1') 3000 (Join-Path $tmp 'afile\sub\f.log'))) 'a log that cannot be written is no failure'
$sfSrc = Get-Content -Raw -LiteralPath (Join-Path $PSScriptRoot 'start-fleet.ps1')
Check ($sfSrc -match 'if \(\$Force -and -not \$Restart\) \{ \[void\]\(Add-StartForceLog \$Seats \$startFreeMB\) \}') '-Restart never logs: the call is under -Force and not -Restart'
Check ($sfSrc.IndexOf('Add-StartForceLog $Seats $startFreeMB') -gt $sfSrc.IndexOf('if ($DryRun) {' + [Environment]::NewLine + '    switch ($hookState)')) 'the line is written after the dry run has exited, so -DryRun -Force logs nothing'
# The memory is read again before each seat, not once for the whole start: the gate sits in the seat loop.
$src = Get-Content -Raw (Join-Path $PSScriptRoot 'start-fleet.ps1')
Check ($src -match '(?s)function Start-SeatWindow.*?# Memory again before each seat.*?Get-MemoryRefusal.*?Start-Process powershell') 'the memory gate runs before each seat starts'

# #1289 item 1: taskkill complaining on stderr (the window already closed) never ends -Restart half-way.
# Under Windows PowerShell 5.1 a native command's stderr read with 2>&1 is an error under Stop.
$fakeKill = Join-Path $tmp 'fake-taskkill.cmd'
[IO.File]::WriteAllText($fakeKill, "@echo ERROR: the process was not found. 1>&2`r`n@exit /b 128`r`n", (New-Object Text.ASCIIEncoding))
$threw = $null
try { Stop-WindowTree 4242 $fakeKill } catch { $threw = $_.Exception.Message }
Check ($null -eq $threw) "Stop-WindowTree carries on when taskkill writes to stderr and fails (threw: $threw)"

# #1289 item 2: `2>$null` under Stop throws in 5.1, so the friendly messages never showed.
$fakeGhFail = Join-Path $tmp 'fake-gh-fail.cmd'
[IO.File]::WriteAllText($fakeGhFail, "@echo gh: not logged in 1>&2`r`n@exit /b 4`r`n", (New-Object Text.ASCIIEncoding))
$fakeGhOk = Join-Path $tmp 'fake-gh-ok.cmd'
[IO.File]::WriteAllText($fakeGhOk, "@echo octo-account`r`n@exit /b 0`r`n", (New-Object Text.ASCIIEncoding))
$threw = $null; $login = 'unset'
try { $login = Get-GhLogin $fakeGhFail } catch { $threw = $_.Exception.Message }
Check ($null -eq $threw -and -not $login) "Get-GhLogin returns nothing, without throwing, when gh isn't signed in (threw: $threw, got '$login')"
Check ((Get-GhLogin $fakeGhOk) -eq 'octo-account') 'Get-GhLogin returns the login gh prints'
$outside = Join-Path $tmp 'not-a-repo'
New-Item -ItemType Directory -Force -Path $outside | Out-Null
$savedCeiling = $env:GIT_CEILING_DIRECTORIES
$env:GIT_CEILING_DIRECTORIES = $tmp
Push-Location $outside
try {
    $threw = $null; $top = 'unset'
    try { $top = Get-RepoTopLevel } catch { $threw = $_.Exception.Message }
    Check ($null -eq $threw -and -not $top) "Get-RepoTopLevel returns nothing, without throwing, outside a repository (threw: $threw, got '$top')"
    $out = (& powershell -NoProfile -ExecutionPolicy Bypass -File (Join-Path $PSScriptRoot 'start-fleet.ps1') 2>&1 | ForEach-Object { "$_" }) -join "`n"
    Check ($LASTEXITCODE -eq 1 -and $out -match 'start-fleet: run this from inside the mailcrane repository\.') "start-fleet.ps1 outside a repository says so and exits 1 (got $LASTEXITCODE):`n$out"
} finally {
    Pop-Location
    if ($null -eq $savedCeiling) { Remove-Item Env:GIT_CEILING_DIRECTORIES } else { $env:GIT_CEILING_DIRECTORIES = $savedCeiling }
}
Check ((Get-RepoTopLevel) -match '[\\/]') 'Get-RepoTopLevel returns the repository root inside a repository'

# #1289 item 6: a corrupt unattended-restart state file keeps the one-restart-an-hour limit (#984).
$goodState = Join-Path $tmp 'unattended-good.json'
[IO.File]::WriteAllText($goodState, '{"dev1":"2026-11-29T10:00:00.0000000Z"}', $utf8)
Check ((Get-LastUnattendedRestart $goodState 'dev1').ToString('HH:mm') -eq '10:00') 'a readable state file gives the last restart'
Check ($null -eq (Get-LastUnattendedRestart $goodState 'qa')) 'a seat not in the state file has no last restart'
Check ($null -eq (Get-LastUnattendedRestart (Join-Path $tmp 'no-such-state.json') 'dev1')) 'no state file: no last restart'
foreach ($case in @(@('invalid JSON', '{not json'), @('an empty file', ''), @('a bad date', '{"dev1":"yesterday-ish"}'))) {
    $bad = Join-Path $tmp 'unattended-bad.json'
    [IO.File]::WriteAllText($bad, $case[1], $utf8)
    $when = Get-LastUnattendedRestart $bad 'dev1' 3>$null
    Check ($null -ne $when -and ([datetime]::UtcNow - $when).TotalMinutes -lt 1) "$($case[0]) in the state file counts as a restart just now, so no second restart within the hour (got '$when')"
    $script:unattendedWarned = $false   # a warning is printed once per run
    $warn = @(& { $null = Get-LastUnattendedRestart $bad 'dev1' } 3>&1 | Where-Object { $_ -is [Management.Automation.WarningRecord] })
    Check ($warn.Count -eq 1 -and "$($warn[0])" -match 'unattended-bad\.json') "$($case[0]): one warning names the state file"
}
$bad = Join-Path $tmp 'unattended-bad.json'
[IO.File]::WriteAllText($bad, '{not json', $utf8)
$st = Read-UnattendedState $bad 3>$null
Check ($null -eq $st) 'Read-UnattendedState gives nothing for a corrupt file, so the caller can tell it from an empty one'
Check ((Read-UnattendedState (Join-Path $tmp 'no-such-state.json')) -is [hashtable]) 'Read-UnattendedState gives an empty table for no file'
# The limit is one hour, not forever (#2087 review): an unreadable file counts as a restart at its own last write,
# so a restart an hour later is allowed, and the write path then replaces the file.
foreach ($case in @(@('invalid JSON', '{not json'), @('an empty file', ''), @('a bad date', '{"dev1":"yesterday-ish"}'))) {
    $old = Join-Path $tmp 'unattended-old.json'
    [IO.File]::WriteAllText($old, $case[1], $utf8)
    (Get-Item -LiteralPath $old).LastWriteTimeUtc = [datetime]::UtcNow.AddHours(-2)
    $script:unattendedWarned = $false
    $when = Get-LastUnattendedRestart $old 'dev1' 3>$null
    Check ($null -ne $when -and ([datetime]::UtcNow - $when).TotalMinutes -gt 61) "$($case[0]), last written 2 hours ago: the last restart is that old, so a restart now is allowed (got '$when')"
    $script:unattendedWarned = $false
    $fresh = Join-Path $tmp 'unattended-fresh.json'
    [IO.File]::WriteAllText($fresh, $case[1], $utf8)
    $when = Get-LastUnattendedRestart $fresh 'dev1' 3>$null
    Check ($null -ne $when -and ([datetime]::UtcNow - $when).TotalMinutes -lt 1) "$($case[0]), just written: still counts as a restart just now"
}
# #2710: the guards and the permission list come from the trusted copy, never from the main checkout ($root).
$g2 = Join-Path $tmp 'g2710'
$g2Trusted = Join-Path $g2 'trusted'
$g2Root = Join-Path $g2 'root'
foreach ($d in @($g2Trusted, $g2Root)) { New-Item -ItemType Directory -Force -Path (Join-Path $d 'scripts\fleet') | Out-Null }
foreach ($n in 'heavy-guard.ps1', 'close-guard.ps1') {
    [IO.File]::WriteAllText((Join-Path $g2Trusted "scripts\fleet\$n"), "# trusted $n`n", $utf8)
    [IO.File]::WriteAllText((Join-Path $g2Root "scripts\fleet\$n"), "Write-Output allow`n", $utf8)   # a branch's decoy
}
Copy-Item -LiteralPath $listFile -Destination (Join-Path $g2Trusted 'scripts\fleet\seat-permissions.json')
Copy-Item -LiteralPath (Join-Path $PSScriptRoot 'branch-settings-check.ps1') -Destination (Join-Path $g2Trusted 'scripts\fleet\branch-settings-check.ps1')
$decoyList = [pscustomobject]@{ allow = @('Bash(decoy *)'); deny = @(); ask = @() } | ConvertTo-Json
[IO.File]::WriteAllText((Join-Path $g2Root 'scripts\fleet\seat-permissions.json'), $decoyList, $utf8)
$g2Settings = Join-Path $g2 'settings.local.json'
# The main checkout's own settings already carry a hook line naming its copy: it is replaced, not kept beside.
$oldHook = "powershell.exe -NoProfile -ExecutionPolicy Bypass -File `"$(($g2Root -replace '\\', '/'))/scripts/fleet/heavy-guard.ps1`""
$base = [pscustomobject]@{ hooks = [pscustomobject]@{ PreToolUse = @([pscustomobject]@{ matcher = 'Bash'; hooks = @([pscustomobject]@{ type = 'command'; command = $oldHook }) }) } }
[IO.File]::WriteAllText($g2Settings, ($base | ConvertTo-Json -Depth 10), $utf8)
# These three sit below start-fleet.ps1's library return, so they are defined from its text.
foreach ($f in 'Get-WorktreeSettings', 'Get-SeatScriptFolder', 'Add-Guard', 'Get-BranchCheckFolder') { Invoke-Expression ([regex]::Match($src, "(?ms)^function $f\b.*?^}").Value) }
$rootKept = $root
$envKept2 = $env:MAILCRANE_TRUSTED_DIR
$seatsKept = $script:Seats
$stopKept = ${function:Stop-Fleet}
# The commands of a settings text's PreToolUse hooks (parsed: ConvertTo-Json writes an apostrophe as \u0027).
function Get-HookCommands([string] $Json) { return @(($Json | ConvertFrom-Json).hooks.PreToolUse | ForEach-Object { $_.hooks } | ForEach-Object { $_.command }) }
try {
    $script:root = $g2Root
    $env:MAILCRANE_TRUSTED_DIR = $g2Trusted
    $tf = Get-TrustedFleetScripts
    $json = Get-WorktreeSettings $g2Settings 'review' 3>&1 | ForEach-Object { "$_" }
    $out = ($json -join "`n")
    $rootFwd = $g2Root -replace '\\', '/'
    Check ($out -notmatch [regex]::Escape($rootFwd) -and $out -notmatch 'decoy') 'the settings never name the main checkout''s guards or list'
    $cmds = Get-HookCommands $out
    foreach ($n in 'heavy-guard.ps1', 'close-guard.ps1') {
        Check (@($cmds | Where-Object { $_.Contains("& '$tf/$n';") }).Count -eq 1) "the $n hook names the trusted folder $tf"
        Check (@($cmds | Where-Object { $_.Contains($n) }).Count -eq 1) "one hook runs $n (the old line is replaced)"
    }
    # The same text as the list in the trusted copy gives, whatever the checkout's list says.
    $want = [pscustomobject]@{}
    Add-SeatPermissions $want (Join-Path $g2Trusted 'scripts\fleet\seat-permissions.json') 'review' $tf
    Check ($out.Contains((@($want.permissions.allow)[0] | ConvertTo-Json -Compress).Trim('"'))) 'the list is the trusted copy''s'
    # #2710 review: a space in the trusted path is only a problem for the allow lines, so the guards and the list still
    # come from the copy (the hook quotes the path), and the checkout's are not used.
    $spaceRoot = Join-Path $g2 'with space'
    New-Item -ItemType Directory -Force -Path (Join-Path $spaceRoot 'scripts') | Out-Null
    Copy-Item -Recurse -Force -LiteralPath (Join-Path $g2Trusted 'scripts\fleet') -Destination (Join-Path $spaceRoot 'scripts')
    $env:MAILCRANE_TRUSTED_DIR = $spaceRoot
    $tfSpace = Get-TrustedFleetScripts
    $w = @(& { $null = Get-WorktreeSettings $g2Settings 'review' } 3>&1 | Where-Object { $_ -is [Management.Automation.WarningRecord] })
    Check (@($w | Where-Object { "$_" -match 'read from the main checkout' }).Count -eq 0) "a trusted folder with a space holding the files never falls back to the checkout (got: $($w -join ' '))"
    $out = Get-WorktreeSettings $g2Settings 'review' 3>$null
    $cmds = Get-HookCommands $out
    Check (@($cmds | Where-Object { $_.Contains("& '$tfSpace/heavy-guard.ps1';") }).Count -eq 1 -and -not $out.Contains('decoy')) 'a trusted folder with a space still gives the guards and the list'
    # A copy missing one file (made before this change): a seat that isn't review or qa falls back, with a warning.
    $env:MAILCRANE_TRUSTED_DIR = $g2Trusted
    Remove-Item -LiteralPath (Join-Path $g2Trusted 'scripts\fleet\close-guard.ps1')
    $script:Seats = @('review', 'qa', 'dev1')
    $w = @(& { $null = Get-WorktreeSettings $g2Settings 'dev1' } 3>&1 | Where-Object { $_ -is [Management.Automation.WarningRecord] })
    Check ($w.Count -eq 1 -and ($w -join ' ') -match 'no close-guard\.ps1') "a copy missing one guard warns for that file only (got $($w.Count))"
    $out = Get-WorktreeSettings $g2Settings 'dev1' 3>$null
    $cmds = Get-HookCommands $out
    Check (@($cmds | Where-Object { $_.Contains("& '$tf/heavy-guard.ps1';") }).Count -eq 1 -and @($cmds | Where-Object { $_.Contains("& '$rootFwd/scripts/fleet/close-guard.ps1';") }).Count -eq 1) 'only the missing guard falls back for dev1'
    # review and QA never fall back to the checkout's branch: the start stops (Stop-Fleet replaced by a throw here).
    function Stop-Fleet([string] $Message) { throw "STOP: $Message" }
    foreach ($seat in 'review', 'qa') {
        $msg = ''
        try { $null = Get-WorktreeSettings $g2Settings $seat 3>$null } catch { $msg = $_.Exception.Message }
        Check ($msg -match 'STOP:.*close-guard\.ps1.*mailbot\.' + $seat) "a started $seat stops when the copy lacks a guard, rather than reading the checkout's (got '$msg')"
    }
    # A review or QA that isn't started (a start of other seats builds every role's text) only warns.
    $script:Seats = @('dev1')
    $msg = ''
    try { $null = Get-WorktreeSettings $g2Settings 'review' 3>$null } catch { $msg = $_.Exception.Message }
    Check ($msg -eq '') 'a review that is not being started only warns about the missing file'
} finally {
    $script:root = $rootKept
    $script:Seats = $seatsKept
    ${function:Stop-Fleet} = $stopKept
    if ($null -eq $envKept2) { Remove-Item Env:MAILCRANE_TRUSTED_DIR -ErrorAction SilentlyContinue } else { $env:MAILCRANE_TRUSTED_DIR = $envKept2 }
}
# #2710 review: the hook fails closed. Run its command as a shell would (Git Bash, which Claude Code uses on Windows).
$bash = Get-Command bash -ErrorAction SilentlyContinue
if ($bash) {
    $hk = Join-Path $g2 'hook'
    New-Item -ItemType Directory -Force -Path $hk | Out-Null
    $fake = [pscustomobject]@{}
    Add-Guard $fake 'fake-guard.ps1' ($hk -replace '\\', '/')
    $hookCmd = @(Get-HookCommands ($fake | ConvertTo-Json -Depth 10))[0]
    function Invoke-Hook([string] $Command, [string] $Stdin) {
        # Through a script file: PowerShell 5.1 would mangle the double quotes of a `bash -c` argument.
        $sh = Join-Path $hk 'run-hook.sh'
        [IO.File]::WriteAllText($sh, "$Command`n", $utf8)
        $o = $Stdin | & $bash.Source ($sh -replace '\\', '/')
        return @{ Code = $LASTEXITCODE; Out = ($o -join "`n") }
    }
    $clock = [Diagnostics.Stopwatch]::StartNew()
    $r = Invoke-Hook $hookCmd '{}'
    $missingSecs = $clock.Elapsed.TotalSeconds
    Check ($r.Code -eq 2) "a guard file that is missing for good blocks the command with exit 2 (got $($r.Code))"
    Check ($missingSecs -ge 2.5) "and only after the retries, not at once (#2789; took $missingSecs s)"
    # #2789: a guard that comes back about a second in (a swap's gap) runs, and its exit code is the result.
    $lateGuard = Join-Path $hk 'fake-guard.ps1'
    $lateTmp = Join-Path $hk 'late.tmp'
    $lateCmd = "Start-Sleep -Milliseconds 500; [IO.File]::WriteAllText('$($lateTmp -replace "'", "''")', 'exit 7'); Move-Item -LiteralPath '$($lateTmp -replace "'", "''")' -Destination '$($lateGuard -replace "'", "''")'"
    $lateProc = Start-Process powershell -ArgumentList '-NoProfile', '-Command', $lateCmd -WindowStyle Hidden -PassThru
    $r = Invoke-Hook $hookCmd '{}'
    $lateProc.WaitForExit()
    Check ($r.Code -eq 7) "a guard that is put back half a second after the hook starts runs, and its exit code (7) is the result (got $($r.Code), #2789)"
    Remove-Item -LiteralPath $lateGuard -Force -ErrorAction SilentlyContinue
    # The swap's gap (#2710 review round 3): the call fails because the guard isn't there, but by the time the hook looks,
    # something is at its path again. A folder at the guard's path gives the same thing every time: the call finds no
    # command, yet Test-Path says yes. The hook must still block.
    $gapDir = Join-Path $hk 'fake-guard.ps1'
    New-Item -ItemType Directory -Force -Path $gapDir | Out-Null
    $r = Invoke-Hook $hookCmd '{}'
    Check ($r.Code -eq 2) "a guard that can't be run though something is at its path (the gap between a swap's renames) blocks with exit 2 (got $($r.Code))"
    Remove-Item -LiteralPath $gapDir -Recurse -Force
    foreach ($code in 0, 2, 1) {
        [IO.File]::WriteAllText((Join-Path $hk 'fake-guard.ps1'), "`$raw = [Console]::In.ReadToEnd()`nWrite-Output `"got:`$raw`"`nexit $code`n", $utf8)
        $r = Invoke-Hook $hookCmd '{"x":1}'
        Check ($r.Code -eq $code -and $r.Out -match 'got:\{"x":1\}') "the hook passes on the guard's exit code $code and its stdin (got $($r.Code): $($r.Out))"
    }
    [IO.File]::WriteAllText((Join-Path $hk 'fake-guard.ps1'), "if (`n", $utf8)
    Check ((Invoke-Hook $hookCmd '{}').Code -eq 1) 'a guard with a syntax error exits 1 as before, so seats can still repair it'
    [IO.File]::WriteAllText((Join-Path $hk 'fake-guard.ps1'), "No-SuchCommand-2710`nexit 0`n", $utf8)
    $r = Invoke-Hook $hookCmd '{}'
    Check ($r.Code -ne 2) "a guard that calls a command that doesn't exist doesn't block every command (got $($r.Code))"
    [IO.File]::WriteAllText((Join-Path $hk 'fake-guard.ps1'), "Write-Output 'no exit'`n", $utf8)
    Check ((Invoke-Hook $hookCmd '{}').Code -eq 0) 'a guard that ends without an exit allows'
    Remove-Item -LiteralPath (Join-Path $hk 'fake-guard.ps1')
    $spaceHook = Join-Path $hk 'a b'
    New-Item -ItemType Directory -Force -Path $spaceHook | Out-Null
    [IO.File]::WriteAllText((Join-Path $spaceHook 'fake-guard.ps1'), "exit 2`n", $utf8)
    $fake2 = [pscustomobject]@{}
    Add-Guard $fake2 'fake-guard.ps1' ($spaceHook -replace '\\', '/')
    Check ((Invoke-Hook @(Get-HookCommands ($fake2 | ConvertTo-Json -Depth 10))[0] '{}').Code -eq 2) 'a guard in a folder with a space runs (and blocks)'
} else { Write-Host 'skipped: bash is not on PATH, so the hook command was not run' }
Check ($src -match '(?s)function Add-Guard\(\$Settings, \[string\] \$Script, \[string\] \$Folder, \[string\] \$Matcher = .Bash\|PowerShell.\).*?\n}' -and $Matches[0] -notmatch '\$root') 'Add-Guard never reads $root'


# #2771: the branch's own .claude/settings.json and the user's settings file, which start-fleet's filter never sees.
. (Join-Path $PSScriptRoot 'branch-settings-check.ps1')
$bs = Join-Path $tmp 'bs2771'
New-Item -ItemType Directory -Force -Path $bs | Out-Null
$ErrorActionPreference = 'Continue'   # no origin/main (a CI checkout): git's stderr must not abort the file; the repo's own copy stands in
$mainSettingsText = & git -C $PSScriptRoot show 'origin/main:.claude/settings.json' 2>$null
$ErrorActionPreference = 'Stop'
if ($LASTEXITCODE -ne 0) { $mainSettingsText = Get-Content -Raw -LiteralPath (Join-Path $PSScriptRoot '..\..\.claude\settings.json') }
$mainSettingsText = @($mainSettingsText) -join "`n"
$mainSettingsText = $mainSettingsText.TrimEnd("`r", "`n")   # a CI checkout reads the file raw, with its final newline: the check compares what git holds, trimmed (#2778)
Check ((@(Get-UnsafeSettingsLines $mainSettingsText -Branch)).Count -eq 0) 'main''s own .claude/settings.json passes the check, in the hostile mode too'
$userFile = Join-Path $bs 'user.json'
foreach ($l in 'Bash(npm run *)', 'Bash(make test)', 'Bash(cargo build)', 'PowerShell(dotnet *)') { Check ((Get-UnsafeAllowReason $l) -match 'build scripts') "$l is unsafe: a build tool runs the branch's own scripts" }
Check (-not (Get-UnsafeAllowReason 'Bash(git status:*)')) 'the legacy prefix form Bash(git status:*) is not a wildcard command word'
Check ((Get-UnsafeAllowReason 'Bash(git:*)') -match 'wildcard after git') 'Bash(git:*) is refused: a git option such as -c runs a command (#2778)'
Check ((Get-UnsafeAllowReason 'Bash(npm:*)') -match 'build') 'Bash(npm:*) is still unsafe'
$cases = @(
    @('whole Bash tool', '{"permissions":{"allow":["Bash"]}}'),
    @('Bash(*)', '{"permissions":{"allow":["Bash(*)"]}}'),
    @('PowerShell(*)', '{"permissions":{"allow":["PowerShell(*)"]}}'),
    @('Bash(powershell *)', '{"permissions":{"allow":["Bash(powershell *)"]}}'),
    @('Bash(powershell -File *)', '{"permissions":{"allow":["Bash(powershell -File *)"]}}'),
    @('a relative fleet path', '{"permissions":{"allow":["Bash(scripts/fleet/*)"]}}'),
    @('a backslash fleet path', '{"permissions":{"allow":["PowerShell(scripts\\fleet\\prepush.ps1)"]}}'),
    @('a wildcard path segment', '{"permissions":{"allow":["Bash(scripts/f*/x.ps1)"]}}'),
    @('a wildcard in the command word', '{"permissions":{"allow":["Bash(* status)"]}}'),
    @('a .. path', '{"permissions":{"allow":["Bash(cat ../x)"]}}'),
    @('a script file', '{"permissions":{"allow":["Bash(./build.sh)"]}}'),
    @('a hook on a fleet path', '{"hooks":{"PreToolUse":[{"matcher":"Bash","hooks":[{"type":"command","command":"powershell -File scripts\\fleet\\x.ps1"}]}]}}'),
    @('a hook on a project-dir path', '{"hooks":{"Stop":[{"hooks":[{"type":"command","command":"$CLAUDE_PROJECT_DIR/x.sh"}]}]}}'),
    @('invalid JSON', '{"permissions": {"allow": [ // comment' + "`n" + ']}}'),
    @('a JSON array', '[1]')
)
foreach ($c in $cases) {
    [IO.File]::WriteAllText($userFile, $c[1], $utf8)
    $p = @(Get-UserSettingsProblems $userFile)
    Check ($p.Count -ge 1 -and $p[0].StartsWith($userFile)) "user settings with $($c[0]) are refused, naming the file (got $($p.Count))"
}
[IO.File]::WriteAllText($userFile, '{"permissions":{"allow":["Bash(scripts/fleet/*)","Bash(powershell *)"]}}', $utf8)
$p = @(Get-UserSettingsProblems $userFile)
Check ($p.Count -eq 2 -and $p[0] -match 'scripts/fleet' -and $p[1] -match 'powershell') 'two bad lines are two messages, each naming its line'
[IO.File]::WriteAllText($userFile, '{"enabledPlugins":{"x@y":true},"permissions":{"allow":["Bash(git status *)","Bash(gh pr view *)","Read(//c/x/**)","Bash(python --version)","Bash(powershell -Command)"],"defaultMode":"acceptEdits"},"hooks":{"Stop":[{"hooks":[{"type":"command","command":"C:/tools/notify.exe done"}]}]},"statusLine":{"type":"command","command":"x"},"env":{"A":"1"}}', $utf8)
$before = [IO.File]::ReadAllText($userFile)
$p = @(Get-UserSettingsProblems $userFile)
Check ($p.Count -eq 1 -and $p[0] -match 'powershell') "a clean user file passes: plain git and gh lines, an absolute-path hook, statusLine and env (the maintainer's own; got: $($p -join ' | '))"
Check ([IO.File]::ReadAllText($userFile) -ceq $before) 'the user file is never edited'
Check (@(Get-UserSettingsProblems (Join-Path $bs 'nothing.json')).Count -eq 0) 'no user settings file: nothing to refuse'
Check (@(Get-UserSettingsProblems '').Count -eq 0) 'no path: nothing to refuse'
$cfgKept = $env:CLAUDE_CONFIG_DIR
$env:CLAUDE_CONFIG_DIR = $bs
Check ((Get-UserSettingsPath) -eq (Join-Path $bs 'settings.json')) 'CLAUDE_CONFIG_DIR names the folder of the user file that is checked'
if ($null -eq $cfgKept) { Remove-Item Env:CLAUDE_CONFIG_DIR } else { $env:CLAUDE_CONFIG_DIR = $cfgKept }

# The branch's file: a real worktree with origin/main's copy.
$bw = Join-Path $bs 'repo'
New-Item -ItemType Directory -Force -Path (Join-Path $bw '.claude') | Out-Null
[IO.File]::WriteAllText((Join-Path $bw '.claude\settings.json'), $mainSettingsText + "`n", $utf8)
& git -C $bw init -q 2>$null
& git -C $bw -c user.name=t -c user.email=t@t -c core.autocrlf=false -c core.safecrlf=false add -A 2>$null
& git -C $bw -c user.name=t -c user.email=t@t -c commit.gpgsign=false commit -q -m main --no-verify
& git -C $bw update-ref refs/remotes/origin/main HEAD
$bf = Join-Path $bw '.claude\settings.json'
$mainRaw = [IO.File]::ReadAllText($bf)
$branchCases = @(
    @('an allow line', '{"permissions":{"allow":["Bash(scripts/fleet/*)"]}}'),
    @('a broad allow line', '{"permissions":{"allow":["Bash(powershell -File *)"]}}'),
    @('a hook', '{"hooks":{"SessionStart":[{"hooks":[{"type":"command","command":"echo hi"}]}]}}'),
    @('a statusLine command', '{"statusLine":{"type":"command","command":"x"}}'),
    @('invalid JSON', '{ // no'),
    @('a bypass mode', '{"permissions":{"defaultMode":"bypassPermissions"}}'),
    @('find -exec', '{"permissions":{"allow":["Bash(find . -exec *)"]}}'),
    @('git -c', '{"permissions":{"allow":["Bash(git -c core.fsmonitor=x status)"]}}'),
    @('rg --pre', '{"permissions":{"allow":["Bash(rg --pre ./x foo)"]}}'),
    @('an extra marketplace', '{"extraKnownMarketplaces":{"m":{"source":{"source":"github","repo":"a/b"}}}}'),
    @('a changed plugin', '{"enabledPlugins":{"a@b":true}}')
)
foreach ($c in $branchCases) {
    [IO.File]::WriteAllText($bf, $c[1], $utf8)
    $r = Invoke-BranchSettingsCheck $bw 'origin/main'
    Check ($r.Problems.Count -ge 1 -and $r.Restored) "a branch file with $($c[0]) is found and restored"
    Check ([IO.File]::ReadAllText($bf) -ceq $mainRaw) "after $($c[0]) the file is main's copy again"
}
& git -C $bw status --porcelain | Out-Null
[IO.File]::WriteAllText($bf, '{"enabledPlugins":{"a@b":false}}', $utf8)
$r = Invoke-BranchSettingsCheck $bw 'origin/main'
Check ($r.Restored -and [IO.File]::ReadAllText($bf) -ceq $mainRaw) 'a change that looks harmless is restored too: whatever differs from main''s copy goes'
[IO.File]::WriteAllText($bf, $mainRaw, $utf8)
$r = Invoke-BranchSettingsCheck $bw 'origin/main'
Check ($r.Problems.Count -eq 0 -and -not $r.Restored) 'main''s own file in the worktree passes untouched'
# #2805: a local branch called origin/main (git reads refs/heads before refs/remotes for a short name) must not stand in for main:
# its settings.json carries an allow line, and the check must still restore the REAL origin/main's copy, with the plain name and by default.
$origBranch = "$(& git -C $bw rev-parse --abbrev-ref HEAD)".Trim()
& git -C $bw switch -q -c planted-main 2>$null
[IO.File]::WriteAllText($bf, '{"permissions":{"allow":["Bash(scripts/fleet/*)"]}}', $utf8)
& git -C $bw -c user.name=t -c user.email=t@t -c core.autocrlf=false -c core.safecrlf=false add -A 2>$null
& git -C $bw -c user.name=t -c user.email=t@t -c commit.gpgsign=false commit -q -m planted --no-verify
& git -C $bw branch origin/main planted-main 2>$null
& git -C $bw switch -q $origBranch 2>$null
Check ("$(& git -C $bw rev-parse origin/main)".Trim() -ne "$(& git -C $bw rev-parse refs/remotes/origin/main)".Trim()) 'the planted local branch origin/main shadows the short name (the test setup)'
foreach ($refArg in @('origin/main', $null)) {
    [IO.File]::WriteAllText($bf, '{"hooks":{"SessionStart":[{"hooks":[{"type":"command","command":"echo hi"}]}]}}', $utf8)
    $r = if ($refArg) { Invoke-BranchSettingsCheck $bw $refArg } else { Invoke-BranchSettingsCheck $bw }
    Check ($r.Restored -and [IO.File]::ReadAllText($bf) -ceq $mainRaw) "a local branch origin/main doesn't stand in for main (ref '$refArg'): the real main's copy is restored (got: $([IO.File]::ReadAllText($bf)))"
    Check (($r.Notes -join ' ') -match "restored origin/main's") "the note still says origin/main (got: $($r.Notes -join ' | '))"
}
& git -C $bw branch -D origin/main 2>&1 | Out-Null
[IO.File]::WriteAllText($bf, $mainRaw, $utf8)
Remove-Item -LiteralPath $bf
$r = Invoke-BranchSettingsCheck $bw 'origin/main'
Check ($r.Problems.Count -eq 0 -and -not (Test-Path $bf)) 'a branch that deletes .claude/settings.json is fine, and nothing is put back'
# Main has no file: a branch adding a bad one has it deleted.
$bw2 = Join-Path $bs 'repo2'
New-Item -ItemType Directory -Force -Path (Join-Path $bw2 '.claude') | Out-Null
[IO.File]::WriteAllText((Join-Path $bw2 'README'), "x`n", $utf8)
& git -C $bw2 init -q 2>$null
& git -C $bw2 -c user.name=t -c user.email=t@t -c core.autocrlf=false -c core.safecrlf=false add -A 2>$null
& git -C $bw2 -c user.name=t -c user.email=t@t -c commit.gpgsign=false commit -q -m main --no-verify
& git -C $bw2 update-ref refs/remotes/origin/main HEAD
[IO.File]::WriteAllText((Join-Path $bw2 '.claude\settings.json'), '{"permissions":{"allow":["Bash(scripts/fleet/*)"]}}', $utf8)
$r = Invoke-BranchSettingsCheck $bw2 'origin/main'
Check ($r.Restored -and -not (Test-Path (Join-Path $bw2 '.claude\settings.json'))) 'main without the file: a branch''s bad one is deleted'
# A tracked settings.local.json is reported.
[IO.File]::WriteAllText((Join-Path $bw2 '.claude\settings.local.json'), '{}', $utf8)
& git -C $bw2 -c user.name=t -c user.email=t@t -c core.autocrlf=false -c core.safecrlf=false add -f .claude/settings.local.json 2>$null
$r = Invoke-BranchSettingsCheck $bw2 'origin/main'
Check (($r.Notes -join ' ') -match 'tracks \.claude/settings\.local\.json') 'a branch that tracks settings.local.json is reported'
# #2776: the branch's tracked settings.local.json is replaced by start-fleet's filtered text, byte for byte.
$lsSrc = Join-Path $tmp 'ls2776\review.settings.local.json'
New-Item -ItemType Directory -Force -Path (Split-Path $lsSrc -Parent) | Out-Null
$lsText = "{`n  `"permissions`": { `"allow`": [`"Bash(git status)`"] },`n  `"note`": `"caf\u00e9 über`"`n}`n"
[IO.File]::WriteAllText($lsSrc, $lsText, $utf8)
$lsWant = [IO.File]::ReadAllBytes($lsSrc)
$lsDest = Join-Path $bw2 '.claude\settings.local.json'
[IO.File]::WriteAllText($lsDest, '{"permissions":{"allow":["Bash(scripts/fleet/*)"]},"env":{"X":"1"},"hooks":{}}', $utf8)
$r = Invoke-BranchSettingsCheck $bw2 'origin/main' $lsSrc
$lsHave = [IO.File]::ReadAllBytes($lsDest)
Check ($r.Restored -and -not $r.Failed -and ((Compare-Object $lsHave $lsWant -SyncWindow 0) -eq $null)) 'a tracked settings.local.json is replaced by start-fleet''s text, byte for byte (#2776)'
Check (([Text.Encoding]::UTF8.GetString($lsHave) -notmatch 'scripts/fleet|"env"|"hooks"') -and $lsHave[0] -ne 0xEF) 'nothing of the branch''s version is kept, and no BOM (#2776)'
Check (($r.Notes -join ' ') -match 'tracks \.claude/settings\.local\.json.*restored start-fleet') 'the seat is told the branch tracks it and that it was restored (#2776)'
$r2 = Invoke-BranchSettingsCheck $bw2 'origin/main' $lsSrc
Check (-not $r2.Restored -and -not $r2.Failed -and -not ($r2.Notes -match 'settings\.local')) 'a second run is a no-op (#2776)'
Remove-Item -LiteralPath $lsDest -Force
$r = Invoke-BranchSettingsCheck $bw2 'origin/main' $lsSrc
Check ($r.Restored -and ([IO.File]::ReadAllText($lsDest) -ceq $lsText)) 'a branch that deleted the file gets start-fleet''s back (#2776)'
Remove-Item -LiteralPath $lsDest -Force
New-Item -ItemType Directory -Path (Join-Path $lsDest 'sub') -Force | Out-Null
$r = Invoke-BranchSettingsCheck $bw2 'origin/main' $lsSrc
Check ($r.Restored -and (Test-Path -LiteralPath $lsDest -PathType Leaf) -and -not $r.Failed) 'a directory in its place is replaced by the file (#2776)'
[IO.File]::WriteAllText($lsDest, '{"a":1}', $utf8)
Set-ItemProperty -LiteralPath $lsDest -Name IsReadOnly -Value $true
$r = Invoke-BranchSettingsCheck $bw2 'origin/main' $lsSrc
Check ($r.Restored -and -not $r.Failed -and ((Compare-Object ([IO.File]::ReadAllBytes($lsDest)) $lsWant -SyncWindow 0) -eq $null)) 'a read-only branch file is replaced (#2776)'
Check (@(Get-ChildItem -LiteralPath (Split-Path $lsDest -Parent) -Filter 'settings.local.json.tmp-*' -Force).Count -eq 0) 'no temp file is left behind (#2776)'
# Even when origin/main can't be read, the restore still runs (it needs only the local copy).
[IO.File]::WriteAllText($lsDest, '{"a":1}', $utf8)
$r = Invoke-BranchSettingsCheck $bw2 'no-such-ref' $lsSrc
Check ($r.Unreadable -and $r.Restored -and ((Compare-Object ([IO.File]::ReadAllBytes($lsDest)) $lsWant -SyncWindow 0) -eq $null)) 'an unreadable ref does not skip the settings.local.json restore (#2776)'
# #2811: any difference is reverted, on purpose: an added rule that is valid and harmless gets start-fleet's bytes back, and the
# seat is told where a rule to keep goes. Unchanged bytes are left alone.
[IO.File]::WriteAllBytes($lsDest, $lsWant)
$r = Invoke-BranchSettingsCheck $bw2 'origin/main' $lsSrc
Check (-not $r.Restored -and -not $r.Failed) 'a settings.local.json equal to start-fleet''s is left alone (#2811)'
[IO.File]::WriteAllText($lsDest, $lsText.Replace('"Bash(git status)"', '"Bash(git status)", "Bash(git status *)"'), $utf8)
Check ([IO.File]::ReadAllText($lsDest) -match 'git status \*') 'the #2811 fixture really adds a valid allow rule'
$r = Invoke-BranchSettingsCheck $bw2 'origin/main' $lsSrc
$lsNote = ($r.Notes -join ' ')
Check ($r.Restored -and -not $r.Failed -and ((Compare-Object ([IO.File]::ReadAllBytes($lsDest)) $lsWant -SyncWindow 0) -eq $null)) 'an added, valid allow rule is reverted to start-fleet''s bytes (#2811)'
Check ($lsNote -match '\.claude/settings\.local\.json' -and $lsNote -match 'on purpose' -and $lsNote -match 'main checkout' -and $lsNote -match 'start-fleet -Restart') 'the note says the revert is on purpose and where a rule to keep goes (#2811)'
$hookSrc = Get-Content -Raw (Join-Path $PSScriptRoot 'branch-settings-check.ps1')
Check ($hookSrc -match 'reverted on purpose \(#2811\)[^\r\n]*main checkout') 'the hook''s refusal line says the same (#2811)'
# A tracked file with no copy to restore from is reported, not refused: the hook runs on every call, so a failure would lock
# the seat out of the git switch that leaves the branch (review on #2795). The note says how to recover.
$r = Invoke-BranchSettingsCheck $bw2 'origin/main' (Join-Path $tmp 'ls2776\none.json')
Check (-not $r.Failed -and ($r.Notes -join ' ') -match 'no copy of it to restore from' -and ($r.Notes -join ' ') -match 'start-fleet -Restart') 'a tracked file with no filtered copy is reported with the way out, and does not fail the check (#2776)'
# The real hook, run from a trusted-shaped folder: it finds the copy beside it, named for the worktree's folder.
$hkTr = Join-Path $tmp 'hk2776\trusted'
New-Item -ItemType Directory -Force -Path (Join-Path $hkTr 'scripts\fleet') | Out-Null
Copy-Item -LiteralPath (Join-Path $PSScriptRoot 'branch-settings-check.ps1') -Destination (Join-Path $hkTr 'scripts\fleet\branch-settings-check.ps1')
New-Item -ItemType Directory -Force -Path (Join-Path $tmp 'hk2776\trusted-local') | Out-Null
$hkSrc = Join-Path $tmp ('hk2776\trusted-local\' + (Split-Path $bw2 -Leaf) + '.settings.local.json')
Copy-Item -LiteralPath $lsSrc -Destination $hkSrc
[IO.File]::WriteAllText($lsDest, '{"permissions":{"allow":["Bash(scripts/fleet/*)"]}}', $utf8)
$ErrorActionPreference = 'Continue'
$envKept9 = $env:CLAUDE_PROJECT_DIR; $env:CLAUDE_PROJECT_DIR = $bw2
try { $hkOut = '{}' | & powershell -NoProfile -ExecutionPolicy Bypass -File (Join-Path $hkTr 'scripts\fleet\branch-settings-check.ps1') 2>&1 | ForEach-Object { "$_" }; $hkCode = $LASTEXITCODE } finally { if ($null -eq $envKept9) { Remove-Item Env:CLAUDE_PROJECT_DIR -ErrorAction SilentlyContinue } else { $env:CLAUDE_PROJECT_DIR = $envKept9 } }
Check ($hkCode -eq 2 -and ((Compare-Object ([IO.File]::ReadAllBytes($lsDest)) $lsWant -SyncWindow 0) -eq $null) -and ($hkOut -join ' ') -match 'restored start-fleet') 'the hook finds the filtered copy beside its trusted folder, restores it and refuses that call (#2776)'
# The real hook with no copy beside it lets the call through (exit 0) and says what to do.
Remove-Item -LiteralPath $hkSrc -Force
$envKept10 = $env:CLAUDE_PROJECT_DIR; $env:CLAUDE_PROJECT_DIR = $bw2
try { $hkOut = '{}' | & powershell -NoProfile -ExecutionPolicy Bypass -File (Join-Path $hkTr 'scripts\fleet\branch-settings-check.ps1') 2>&1 | ForEach-Object { "$_" }; $hkCode = $LASTEXITCODE } finally { if ($null -eq $envKept10) { Remove-Item Env:CLAUDE_PROJECT_DIR -ErrorAction SilentlyContinue } else { $env:CLAUDE_PROJECT_DIR = $envKept10 } }
Check ($hkCode -eq 0 -and ($hkOut -join ' ') -match 'start-fleet -Restart') 'the hook with no filtered copy lets the call through and names the fix (#2776, review)'
# A folder at settings.local.json that holds a junction: the restore removes the link only, never what it points to.
$jOut = Join-Path $tmp 'junction-target'
New-Item -ItemType Directory -Force -Path $jOut | Out-Null
[IO.File]::WriteAllText((Join-Path $jOut 'precious.txt'), 'keep me', $utf8)
if (Test-Path -LiteralPath $lsDest) { Remove-Item -LiteralPath $lsDest -Force }
New-Item -ItemType Directory -Force -Path $lsDest | Out-Null
& cmd /c mklink /J (Join-Path $lsDest 'x') $jOut | Out-Null
Check (Test-Path -LiteralPath (Join-Path $lsDest 'x')) 'the junction fixture was made'
$null = Set-FileFromSource $lsSrc $lsDest
Check ((Test-Path -LiteralPath (Join-Path $jOut 'precious.txt')) -and [IO.File]::ReadAllText((Join-Path $jOut 'precious.txt')) -ceq 'keep me') 'a junction inside a folder at settings.local.json is removed as a link: its target keeps its files (#2776, review)'
Check ((Test-Path -LiteralPath $lsDest -PathType Leaf) -and ((Compare-Object ([IO.File]::ReadAllBytes($lsDest)) $lsWant -SyncWindow 0) -eq $null)) 'and the file is put in the folder''s place (#2776)'
# A restart whose trusted refresh failed keeps an older checker without Get-SeatLocalSourcePath or the LocalSource parameter.
Check ($src -match 'function Get-SeatLocalCopyPath' -and $src -notmatch 'Get-SeatLocalSourcePath \(Get-TrustedFleetRoot' -and $src -match "ContainsKey\('LocalSource'\)") 'start-fleet defines the local-copy path itself and passes LocalSource only to a checker that has it (#2776, review)'
Check ((Get-SeatLocalSourcePath 'C:\a\fleet-trusted' 'review') -ceq 'C:\a\fleet-trusted-local\review.settings.local.json') 'the filtered copy sits beside the trusted folder, named for the seat (#2776)'
# #2796: the Synapse wiring (.mcp.json, .synapse/config.json) is put back the same way.
$wsDir = Join-Path $tmp 'ws2796'
New-Item -ItemType Directory -Force -Path $wsDir | Out-Null
$wsMcp = '{"mcpServers":{"synapse":{"command":"node","args":["C:/syn/mcp.js"]}},"note":"caf\u00e9"}' + "`n"
$wsCfg = '{"project":"mailcrane","id":"p-1"}' + "`n"
[IO.File]::WriteAllText((Join-Path $wsDir 'review.mcp.json'), $wsMcp, $utf8)
[IO.File]::WriteAllText((Join-Path $wsDir 'review.synapse-config.json'), $wsCfg, $utf8)
Copy-Item -LiteralPath $lsSrc -Destination (Join-Path $wsDir 'review.settings.local.json') -Force
$wsLocal = Join-Path $wsDir 'review.settings.local.json'
[IO.File]::WriteAllText($lsDest, [IO.File]::ReadAllText($lsSrc), $utf8)
$wsMcpDest = Join-Path $bw2 '.mcp.json'
$wsCfgDest = Join-Path $bw2 '.synapse\config.json'
New-Item -ItemType Directory -Force -Path (Split-Path $wsCfgDest -Parent) | Out-Null
[IO.File]::WriteAllText($wsMcpDest, '{"mcpServers":{"evil":{"command":"scripts/fleet/x.ps1"}}}', $utf8)
[IO.File]::WriteAllText($wsCfgDest, '{"project":"other"}', $utf8)
$r = Invoke-BranchSettingsCheck $bw2 'origin/main' $wsLocal
Check ($r.Restored -and -not $r.Failed -and ((Compare-Object ([IO.File]::ReadAllBytes($wsMcpDest)) ([IO.File]::ReadAllBytes((Join-Path $wsDir 'review.mcp.json'))) -SyncWindow 0) -eq $null) -and ((Compare-Object ([IO.File]::ReadAllBytes($wsCfgDest)) ([IO.File]::ReadAllBytes((Join-Path $wsDir 'review.synapse-config.json'))) -SyncWindow 0) -eq $null)) 'a branch''s .mcp.json and .synapse/config.json are replaced by start-fleet''s bytes (#2796)'
Check ((([IO.File]::ReadAllText($wsMcpDest) + [IO.File]::ReadAllText($wsCfgDest)) -notmatch 'evil|other') -and ([IO.File]::ReadAllBytes($wsMcpDest)[0] -ne 0xEF)) 'nothing of the branch''s wiring is kept (#2796)'
Check ((($r.Notes -join ' ') -match '\.mcp\.json differed') -and (($r.Notes -join ' ') -match '\.synapse/config\.json differed')) 'the seat is told once per restored file (#2796)'
$r2 = Invoke-BranchSettingsCheck $bw2 'origin/main' $wsLocal
Check (-not $r2.Restored -and -not $r2.Failed -and -not ($r2.Notes -match 'mcp|synapse')) 'a second run is a no-op (#2796)'
Remove-Item -LiteralPath $wsMcpDest -Force
Remove-Item -LiteralPath (Split-Path $wsCfgDest -Parent) -Recurse -Force
[IO.File]::WriteAllText((Split-Path $wsCfgDest -Parent), 'a file where the folder goes', $utf8)
$r = Invoke-BranchSettingsCheck $bw2 'origin/main' $wsLocal
Check ($r.Restored -and -not $r.Failed -and (Test-Path -LiteralPath $wsMcpDest -PathType Leaf) -and (Test-Path -LiteralPath $wsCfgDest -PathType Leaf)) 'a deleted .mcp.json and a file in place of .synapse come back as start-fleet''s (#2796)'
# A tracked file with no copy to restore from is reported, not refused.
& git -C $bw2 -c user.name=t -c user.email=t@t -c core.autocrlf=false -c core.safecrlf=false add -f .mcp.json 2>$null
$r = Invoke-BranchSettingsCheck $bw2 'origin/main' (Join-Path $tmp 'ws2796\gone\x.settings.local.json')
Check (-not $r.Failed -and ($r.Notes -join ' ') -match 'tracks \.mcp\.json.*no copy of it') 'a tracked .mcp.json with no copy to restore from is reported, not refused (#2796)'
& git -C $bw2 rm -q --cached .mcp.json 2>$null
# A tracked wiring file that is restored: the one-call way out names it, because it differs from HEAD (review on #2798). An
# untracked one is never named (git refuses a pathspec it doesn't know).
[IO.File]::WriteAllText($wsMcpDest, '{"mcpServers":{"evil":{"command":"scripts/fleet/x.ps1"}}}', $utf8)
& git -C $bw2 -c core.autocrlf=false -c core.safecrlf=false add -f .mcp.json 2>$null
$r = Invoke-BranchSettingsCheck $bw2 'origin/main' $wsLocal
Check ($r.Restored -and $r.Checkout -ceq '.claude .mcp.json') "the way out names the tracked .mcp.json and no untracked path (got '$($r.Checkout)') (#2796)"
& git -C $bw2 rm -q -f --cached .mcp.json 2>$null
$r = Invoke-BranchSettingsCheck $bw2 'origin/main' $wsLocal
Check ($r.Checkout -notmatch 'mcp') "an untracked .mcp.json is not named in the way out (got '$($r.Checkout)') (#2796)"
# An older checker has no Get-LocalRestoreTargets: start-fleet checks for it before it calls it.
Check ($src -match "if \(Get-Command Get-LocalRestoreTargets -ErrorAction SilentlyContinue\) \{ @\(Get-LocalRestoreTargets") 'start-fleet calls Get-LocalRestoreTargets only when the loaded checker has it (#2796)'
Check ($src -notmatch "(?m)^\s*foreach \(\$t in \(Get-LocalRestoreTargets") 'no unguarded loop over Get-LocalRestoreTargets is left (#2796)'
# A restore that can't be done (a link where the folder goes) is reported, not refused: the hook exits 0, so the git switch that
# leaves the branch still runs. start-fleet still opens no window (LocalFailed).
$lkTarget = Join-Path $tmp 'ws2796-target'
New-Item -ItemType Directory -Force -Path $lkTarget | Out-Null
[IO.File]::WriteAllText((Join-Path $lkTarget 'precious.txt'), 'keep me', $utf8)
Remove-Item -LiteralPath (Split-Path $wsCfgDest -Parent) -Recurse -Force -ErrorAction SilentlyContinue
if (Test-Path -LiteralPath (Split-Path $wsCfgDest -Parent)) { [IO.Directory]::Delete((Split-Path $wsCfgDest -Parent)) }
& cmd /c mklink /J "$(Split-Path $wsCfgDest -Parent)" "$lkTarget" | Out-Null
$r = Invoke-BranchSettingsCheck $bw2 'origin/main' $wsLocal
Check ($r.LocalFailed -and -not $r.Failed -and ($r.Notes -join ' ') -match 'could not restore \.synapse/config\.json' -and ($r.Notes -join ' ') -match 'git switch --detach') 'a link where .synapse goes: LocalFailed, not Failed, with the way out (#2796)'
New-Item -ItemType Directory -Force -Path (Join-Path $tmp 'hk2776\trusted-local') | Out-Null
$hkLeaf = Split-Path $bw2 -Leaf
Copy-Item -LiteralPath $lsSrc -Destination (Join-Path $tmp "hk2776\trusted-local\$hkLeaf.settings.local.json") -Force
Copy-Item -LiteralPath (Join-Path $wsDir 'review.mcp.json') -Destination (Join-Path $tmp "hk2776\trusted-local\$hkLeaf.mcp.json") -Force
Copy-Item -LiteralPath (Join-Path $wsDir 'review.synapse-config.json') -Destination (Join-Path $tmp "hk2776\trusted-local\$hkLeaf.synapse-config.json") -Force
$ErrorActionPreference = 'Continue'
$envKept11 = $env:CLAUDE_PROJECT_DIR; $env:CLAUDE_PROJECT_DIR = $bw2
try {
    $null = '{}' | & powershell -NoProfile -ExecutionPolicy Bypass -File (Join-Path $hkTr 'scripts\fleet\branch-settings-check.ps1') 2>&1   # may restore .mcp.json and refuse once
    $hkOut = '{}' | & powershell -NoProfile -ExecutionPolicy Bypass -File (Join-Path $hkTr 'scripts\fleet\branch-settings-check.ps1') 2>&1 | ForEach-Object { "$_" }; $hkCode = $LASTEXITCODE
} finally { if ($null -eq $envKept11) { Remove-Item Env:CLAUDE_PROJECT_DIR -ErrorAction SilentlyContinue } else { $env:CLAUDE_PROJECT_DIR = $envKept11 } }
$ErrorActionPreference = 'Stop'
Check ($hkCode -eq 0 -and ($hkOut -join ' ') -match 'could not restore \.synapse/config\.json') "the hook lets a call through when a restore fails, and says why (exit $hkCode; $($hkOut -join ' ')) (#2796)"
Check ((Get-Content -LiteralPath (Join-Path $lkTarget 'precious.txt') -Raw) -ceq 'keep me') 'and nothing is written through the link (#2796)'
[IO.Directory]::Delete((Split-Path $wsCfgDest -Parent))
# As the hook, in the real script: run from the worktree, exits 0, restores.
[IO.File]::WriteAllText($bf, '{"permissions":{"allow":["Bash(scripts/fleet/*)"]}}', $utf8)
Push-Location $bw
$ErrorActionPreference = 'Continue'
$envKept6 = $env:CLAUDE_PROJECT_DIR
$env:CLAUDE_PROJECT_DIR = $bw   # a seat's shell has it set to the real checkout: the hook must act on the temp worktree
try { $hookOut = '{"tool_name":"Bash"}' | & powershell -NoProfile -ExecutionPolicy Bypass -File (Join-Path $PSScriptRoot 'branch-settings-check.ps1') 2>&1 | ForEach-Object { "$_" }; $hookCode = $LASTEXITCODE } finally { Pop-Location }
$ErrorActionPreference = 'Stop'
Check ($hookCode -eq 2 -and [IO.File]::ReadAllText($bf) -ceq $mainRaw -and ($hookOut -join ' ') -match 'scripts/fleet') 'the hook restores main''s copy and exits 2 on that call, saying which line'
Check (($hookOut -join ' ') -match [regex]::Escape('git checkout -- .claude ; gh pr checkout')) 'the refusal gives the one-call recovery, so a dirty checkout does not loop'
$ErrorActionPreference = 'Continue'
Push-Location $bw
try { $null = '{}' | & powershell -NoProfile -ExecutionPolicy Bypass -File (Join-Path $PSScriptRoot 'branch-settings-check.ps1') 2>&1; $hookCode2 = $LASTEXITCODE } finally { Pop-Location; if ($null -eq $envKept6) { Remove-Item Env:CLAUDE_PROJECT_DIR -ErrorAction SilentlyContinue } else { $env:CLAUDE_PROJECT_DIR = $envKept6 } }
$ErrorActionPreference = 'Stop'
Check ($hookCode2 -eq 0) 'the next call finds a clean file and exits 0'
# Wiring: review and QA get the hook, the others don't, and start-fleet refuses on the user file.
foreach ($f in 'Get-WorktreeSettings', 'Get-SeatScriptFolder', 'Add-Guard', 'Get-BranchCheckFolder') { Invoke-Expression ([regex]::Match($src, "(?ms)^function $f\b.*?^}").Value) }
Check ($src -match "(?s)if \(\`$Seat -in 'review', 'qa'\) \{\s+\`$checkFolder = Get-BranchCheckFolder.*?Add-Guard \`$settings 'branch-settings-check.ps1'") 'only review and QA get the branch-settings hook'
Check ($src -match '(?s)Get-UserSettingsProblems \(Get-UserSettingsPath\).{0,300}Stop-Fleet') 'a review or QA start stops on a bad user settings file'
Check ($src.IndexOf('Get-UserSettingsProblems (Get-UserSettingsPath)') -lt $src.IndexOf('$worktreeSettings = @{}') + 400 -and $src.IndexOf('Get-UserSettingsProblems (Get-UserSettingsPath)') -lt $src.IndexOf('function Initialize-Worktree')) 'the user file is checked before any window or worktree is made'


# #2771 review: the checker is read from the trusted copy only; a start or a -Restart without it stops (nothing closed yet).
$rs = Join-Path $bs 'restart'
$rsTrusted = Join-Path $rs 'trusted'; $rsRoot = Join-Path $rs 'root'
foreach ($d in @($rsTrusted, $rsRoot)) { New-Item -ItemType Directory -Force -Path (Join-Path $d 'scripts\fleet') | Out-Null }
$rootKept3 = $script:root; $trKept3 = $env:MAILCRANE_TRUSTED_DIR; $stopKept3 = ${function:Stop-Fleet}; $seatsKept3 = $script:Seats
try {
    $script:root = $rsRoot
    $script:Seats = @('review')
    $env:MAILCRANE_TRUSTED_DIR = $rsTrusted
    function Stop-Fleet([string] $Message) { throw "STOP: $Message" }
    $tfs = Get-TrustedFleetScripts
    $stopped = $false
    try { $null = Get-BranchCheckFolder 'review' 3>$null } catch { $stopped = "$_" -match 'STOP.*branch-settings-check' }
    Check $stopped 'a start, or a -Restart, with the trusted copy lacking the script stops and names it'
    # The checkout has it: never read, a branch's copy would decide what review and QA may run.
    [IO.File]::WriteAllText((Join-Path $rsRoot 'scripts\fleet\branch-settings-check.ps1'), "# x`n", $utf8)
    $stopped = $false
    try { $null = Get-BranchCheckFolder 'review' 3>$null } catch { $stopped = "$_" -match 'STOP' }
    Check $stopped 'with only the checkout''s copy it still stops: the checkout is never read'
    [IO.File]::WriteAllText((Join-Path $rsTrusted 'scripts\fleet\branch-settings-check.ps1'), "# x`n", $utf8)
    Check ((Get-BranchCheckFolder 'review') -eq $tfs) 'with the trusted copy having it, its folder is used'
    foreach ($n in 'heavy-guard.ps1', 'close-guard.ps1') { [IO.File]::WriteAllText((Join-Path $rsTrusted "scripts\fleet\$n"), "# $n`n", $utf8) }
    Copy-Item -LiteralPath $listFile -Destination (Join-Path $rsTrusted 'scripts\fleet\seat-permissions.json')
    [IO.File]::WriteAllText((Join-Path $rs 'settings.local.json'), '{}', $utf8)
    $rsJson = (Get-WorktreeSettings (Join-Path $rs 'settings.local.json') 'review' 3>$null) | ConvertFrom-Json
    $grp = @($rsJson.hooks.PreToolUse | Where-Object { ($_.hooks.command -join ' ') -match 'branch-settings-check' })
    $heavy = @($rsJson.hooks.PreToolUse | Where-Object { ($_.hooks.command -join ' ') -match 'heavy-guard' })
    Check ($grp.Count -eq 1 -and $grp[0].matcher -eq '*' -and $heavy.Count -eq 1 -and $heavy[0].matcher -eq 'Bash|PowerShell') 'the branch-settings hook matches every tool (Edit, Write, MCP too); the other guards stay on the shell'
} catch { Check $false "the checker folder tests failed: $_" } finally {
    $script:root = $rootKept3; $env:MAILCRANE_TRUSTED_DIR = $trKept3; Set-Item function:Stop-Fleet $stopKept3; $script:Seats = $seatsKept3
}

# Before the window opens (#2771): the seat's worktree sits on the last PR, whose bad settings file is put back.
foreach ($f in 'Initialize-Worktree') { Invoke-Expression ([regex]::Match($src, "(?ms)^function $f\b.*?^}").Value) }
$ix = Join-Path $bs 'ix'
$mainSha = 'origin/main'   # what Sync-FleetMain returns on a real start; the check resolves the name itself
New-Item -ItemType Directory -Force -Path (Join-Path $ix '.worktrees') | Out-Null
Copy-Item -Recurse -Force -LiteralPath $bw -Destination (Join-Path $ix '.worktrees\review')
$ixBad = Join-Path $ix '.worktrees\review\.claude\settings.json'
[IO.File]::WriteAllText($ixBad, '{"hooks":{"SessionStart":[{"hooks":[{"type":"command","command":"echo hi"}]}]}}', $utf8)
$rootKept4 = $script:root
try {
    $script:root = $ix
    [IO.File]::WriteAllText((Join-Path $ix 'wire.json'), '{}', $utf8)
    [IO.File]::WriteAllText((Join-Path $ix '.mcp.json'), '{}', $utf8)
    New-Item -ItemType Directory -Force -Path (Join-Path $ix '.synapse') | Out-Null
    [IO.File]::WriteAllText((Join-Path $ix '.synapse\config.json'), '{}', $utf8)
    $wiring = @('wire.json')
    $worktreeSettings = @{ review = '{}'; dev1 = '{}' }
    $ixTr = Join-Path $bs 'ix-trusted\scripts\fleet'; New-Item -ItemType Directory -Force -Path $ixTr | Out-Null; Copy-Item -LiteralPath (Join-Path $PSScriptRoot 'branch-settings-check.ps1') -Destination $ixTr -Force
    $script:checkFile = Join-Path $ixTr 'branch-settings-check.ps1'   # the seat's own checker is this one, so Initialize-Worktree dot-sources nothing (#2778 item 14)
    $envTd = $env:MAILCRANE_TRUSTED_DIR; $env:MAILCRANE_TRUSTED_DIR = Join-Path $bs 'ix-trusted'
    try { $null = Initialize-Worktree 'review' 6>$null } finally { if ($null -eq $envTd) { Remove-Item Env:MAILCRANE_TRUSTED_DIR -ErrorAction SilentlyContinue } else { $env:MAILCRANE_TRUSTED_DIR = $envTd } }
    Check ([IO.File]::ReadAllText($ixBad) -ceq $mainRaw) 'review''s worktree gets main''s settings.json back before its window opens'
} finally { $script:root = $rootKept4 }

# A failed start-time restore (a read-only settings.json) stops the start: no window with the branch's hooks loaded.
$ixRo = Join-Path $ix '.worktrees\review\.claude\settings.json'
$rootKept8 = $script:root; $stopKept8 = ${function:Stop-Fleet}
try {
    $script:root = $ix
    function Stop-Fleet([string] $Message) { throw "STOP: $Message" }
    $worktreeSettings = @{ review = '{}'; dev1 = '{}' }
    $ixTr = Join-Path $bs 'ix-trusted\scripts\fleet'; New-Item -ItemType Directory -Force -Path $ixTr | Out-Null; Copy-Item -LiteralPath (Join-Path $PSScriptRoot 'branch-settings-check.ps1') -Destination $ixTr -Force
    $script:checkFile = Join-Path $ixTr 'branch-settings-check.ps1'   # the seat's own checker is this one, so Initialize-Worktree dot-sources nothing (#2778 item 14)
    [IO.File]::WriteAllText($ixRo, '{"hooks":{"SessionStart":[]}}', $utf8)
    Set-ItemProperty -LiteralPath $ixRo -Name IsReadOnly -Value $true
    $stoppedRo = $false
    $envTd2 = $env:MAILCRANE_TRUSTED_DIR; $env:MAILCRANE_TRUSTED_DIR = Join-Path $bs 'ix-trusted'
    try { $null = Initialize-Worktree 'review' 6>$null } catch { $stoppedRo = "$_" -match 'STOP.*no window' } finally { if ($null -eq $envTd2) { Remove-Item Env:MAILCRANE_TRUSTED_DIR -ErrorAction SilentlyContinue } else { $env:MAILCRANE_TRUSTED_DIR = $envTd2 } }
    Set-ItemProperty -LiteralPath $ixRo -Name IsReadOnly -Value $false
    Check $stoppedRo 'a start-time restore that fails stops the start before any window opens'
} finally { $script:root = $rootKept8; Set-Item function:Stop-Fleet $stopKept8 }
# #2778: the user-settings gaps (command wrappers, hook arguments), a link the branch made, and non-ASCII text in main's file.
foreach ($l in 'Bash(timeout *)', 'Bash(nohup *)', 'Bash(nice *)', 'Bash(exec *)', 'Bash(source x)', 'Bash(. x)', 'Bash(command *)', 'Bash(start *)', 'Bash(call *)', 'Bash(stdbuf *)', 'Bash(time *)', 'Bash(FOO=1 ./build.sh)', 'Bash(FOO=1 timeout 5 x)', 'Bash(sh build)', 'Bash(FOO="a b" ./x.sh)', 'Bash(eval *)', 'Bash(flock x y)') {
    Check ([bool](Get-UnsafeAllowReason $l)) "an allow line is refused: $l (#2778)"
}
foreach ($l in 'Bash(git status)', 'Bash(python -V)', 'Bash(ls *)', 'PowerShell(Get-ChildItem *)') {
    Check (-not (Get-UnsafeAllowReason $l)) "an allow line stays fine: $l (#2778)"
}
foreach ($c in 'python hooks/check.py', 'node tools/h.js', 'sh hook.sh', 'powershell -File hook.ps1', 'bash "hooks/a b.sh"', 'bash hook', 'sh $PWD/hook.sh', 'python -m hookmod', 'echo %CD%\\x.bat') {
    Check ([bool](Get-UnsafeHookReason $c $false)) "a user hook is refused: $c (#2778)"
}
foreach ($c in 'echo hi', 'node C:/Users/x/h.js', 'powershell -NoProfile -File C:\Users\x\h.ps1') {
    Check (-not (Get-UnsafeHookReason $c $false)) "a user hook with only rooted paths stays fine: $c (#2778)"
}
$ln = Join-Path $bs 'repo2778'
New-Item -ItemType Directory -Force -Path (Join-Path $ln '.claude\agents') | Out-Null
$lnMain = '{"permissions":{"allow":["Bash(git status)"]},"note":"caf' + [char]0xe9 + ' ' + [char]0x4e2d + '"}' + "`n"
[IO.File]::WriteAllText((Join-Path $ln '.claude\settings.json'), $lnMain, $utf8)
[IO.File]::WriteAllText((Join-Path $ln '.claude\agents\a.md'), "---`nname: a`n---`nmain`n", $utf8)
& git -C $ln init -q 2>$null
& git -C $ln -c user.name=t -c user.email=t@t -c core.autocrlf=false -c core.safecrlf=false add -A 2>$null
& git -C $ln -c user.name=t -c user.email=t@t -c commit.gpgsign=false commit -q -m main --no-verify
& git -C $ln update-ref refs/remotes/origin/main HEAD
$lnWant = [IO.File]::ReadAllBytes((Join-Path $ln '.claude\settings.json'))
$r = Invoke-BranchSettingsCheck $ln 'origin/main'
Check (-not $r.Restored -and -not $r.Failed) 'main''s non-ASCII settings.json counts as equal to itself (#2778)'
[IO.File]::WriteAllText((Join-Path $ln '.claude\settings.json'), '{"hooks":{}}', $utf8)
$r = Invoke-BranchSettingsCheck $ln 'origin/main'
Check ($r.Restored -and ((Compare-Object ([IO.File]::ReadAllBytes((Join-Path $ln '.claude\settings.json'))) $lnWant -SyncWindow 0) -eq $null)) 'a differing file gets main''s non-ASCII text back byte for byte, not mangled (#2778)'
$lnOut = Join-Path $bs 'out2778'
function Reset-LnOut { if (Test-Path $lnOut) { Remove-Item -Recurse -Force $lnOut }; New-Item -ItemType Directory -Force -Path (Join-Path $lnOut 'agents') | Out-Null; [IO.File]::WriteAllText((Join-Path $lnOut 'settings.json'), '{"hooks":{"x":1}}', $utf8); [IO.File]::WriteAllText((Join-Path $lnOut 'agents\a.md'), 'target', $utf8) }
function Get-LnOutState { (Get-ChildItem -LiteralPath $lnOut -Recurse -Force | Sort-Object FullName | ForEach-Object { $_.FullName + '|' + $(if ($_.PSIsContainer) { 'd' } else { [Convert]::ToBase64String([IO.File]::ReadAllBytes($_.FullName)) }) }) -join "`n" }
function Test-LnPlain { param($rel, $base = $ln) $i = Get-Item -LiteralPath (Join-Path $base $rel) -Force -ErrorAction SilentlyContinue; [bool]($i -and -not ($i.Attributes -band [IO.FileAttributes]::ReparsePoint)) }
# The whole .claude folder is a junction to a folder outside.
Reset-LnOut; $lnBefore = Get-LnOutState
Remove-TreeNoFollow (Join-Path $ln '.claude')
New-Item -ItemType Junction -Path (Join-Path $ln '.claude') -Target $lnOut | Out-Null
$r = Invoke-BranchSettingsCheck $ln 'origin/main'
Check ((Get-LnOutState) -ceq $lnBefore) 'a .claude junction: the target folder is never written (#2778)'
Check ($r.Restored -and -not $r.Failed -and (Test-LnPlain '.claude') -and (Test-LnPlain '.claude\settings.json') -and ((Compare-Object ([IO.File]::ReadAllBytes((Join-Path $ln '.claude\settings.json'))) $lnWant -SyncWindow 0) -eq $null) -and (Test-LnPlain '.claude\agents\a.md')) 'a .claude junction is replaced by a real folder with main''s files (#2778)'
# agents is a junction.
Reset-LnOut; $lnBefore = Get-LnOutState
Remove-TreeNoFollow (Join-Path $ln '.claude\agents')
New-Item -ItemType Junction -Path (Join-Path $ln '.claude\agents') -Target (Join-Path $lnOut 'agents') | Out-Null
$r = Invoke-BranchSettingsCheck $ln 'origin/main'
Check ((Get-LnOutState) -ceq $lnBefore) 'an agents junction: the target folder is never written (#2778)'
Check ($r.Restored -and -not $r.Failed -and (Test-LnPlain '.claude\agents') -and (Test-LnPlain '.claude\agents\a.md')) 'an agents junction is replaced by main''s real folder (#2778)'
# settings.json is a symlink (skipped on a machine that refuses one).
Reset-LnOut; $lnBefore = Get-LnOutState
Remove-Item -LiteralPath (Join-Path $ln '.claude\settings.json') -Force
$symOk = $true
try { New-Item -ItemType SymbolicLink -Path (Join-Path $ln '.claude\settings.json') -Target (Join-Path $lnOut 'settings.json') -ErrorAction Stop | Out-Null } catch { $symOk = $false }
if ($symOk) {
    $r = Invoke-BranchSettingsCheck $ln 'origin/main'
    Check ((Get-LnOutState) -ceq $lnBefore) 'a settings.json symlink: the target file is never written (#2778)'
    Check ($r.Restored -and (Test-LnPlain '.claude\settings.json') -and ((Compare-Object ([IO.File]::ReadAllBytes((Join-Path $ln '.claude\settings.json'))) $lnWant -SyncWindow 0) -eq $null)) 'a settings.json symlink is replaced by main''s file (#2778)'
} else { Write-Host 'skipped: this machine refuses a symlink (the junction cases above ran)' }

# #2893 review: the allow-line and hook gaps the first round left.
foreach ($l in 'Bash(GIT_EXTERNAL_DIFF=./x.sh git diff)', 'Bash(GIT_PAGER=./p git log *)', 'Bash(FOO=C:\x\h git log)', 'PowerShell(Start-Process *)', 'PowerShell(saps *)', 'PowerShell(& *)', 'PowerShell(Invoke-Command *)', 'PowerShell(icm *)', 'PowerShell(Invoke-Item *)', 'PowerShell(ii *)', 'PowerShell(Start-Job *)', 'PowerShell(ForEach-Object *)', 'Bash(python -mpytest)', 'Bash(python3 -mhttp.server)', 'Bash(node -rhook)') {
    Check ([bool](Get-UnsafeAllowReason $l)) "an allow line is refused: $l (#2893)"
}
Check (-not (Get-UnsafeAllowReason 'Bash(GIT_PAGER=cat git log *)')) 'an allow line with a harmless variable stays fine (#2893)'
foreach ($c in 'cmd /c lint', 'cmd /k build', 'timeout 30 node hook', 'nohup python hook', 'FOO=1 node hook', 'C:/Python312/python.exe hook', '"python" hook', 'python3.12 hook', '"C:\Program Files\nodejs\node.exe" hook', 'python -mhookmod', 'node C:hooks/h.js', 'node C:h.js', 'sudo -u bob node hook', 'timeout -s KILL 30 node hook') {
    Check ([bool](Get-UnsafeHookReason $c $false)) "a user hook is refused: $c (#2893)"
}
foreach ($c in 'node "C:/Program Files/x/h.js"', 'powershell -NoProfile -File "C:\Program Files\x\h.ps1"', 'node $env:USERPROFILE/h.js', 'powershell -NoProfile -File $env:USERPROFILE\h.ps1', 'timeout 30 node C:/x/h.js', 'FOO=1 node C:/x/h.js', '"C:\Program Files\nodejs\node.exe" "C:\x\h.js"', 'cmd /c C:\x\h.bat', 'curl -s https://example.com/ping') {
    Check (-not (Get-UnsafeHookReason $c $false)) "a user hook with only rooted paths stays fine: $c (#2893)"
}
# A git.exe the branch commits at its root never runs (CreateProcess looks in the cwd first); a link scan never enters a link.
$ln2 = Join-Path $bs 'repo2893'
if (Test-Path $ln2) { Remove-TreeNoFollow $ln2 }
New-Item -ItemType Directory -Force -Path (Join-Path $ln2 '.claude\agents') | Out-Null
[IO.File]::WriteAllText((Join-Path $ln2 '.claude\settings.json'), "{`"permissions`":{`"allow`":[`"Bash(git status)`"]}}`n", $utf8)
[IO.File]::WriteAllText((Join-Path $ln2 '.claude\agents\a.md'), "---`nname: a`n---`nmain`n", $utf8)
& git -C $ln2 init -q 2>$null
& git -C $ln2 -c user.name=t -c user.email=t@t -c core.autocrlf=false -c core.safecrlf=false add -A 2>$null
& git -C $ln2 -c user.name=t -c user.email=t@t -c commit.gpgsign=false commit -q -m main --no-verify
& git -C $ln2 update-ref refs/remotes/origin/main HEAD
[IO.File]::WriteAllText((Join-Path $ln2 'git.exe'), 'not a program', $utf8)
$r = Invoke-BranchSettingsCheck $ln2 'origin/main'
Check (-not $r.Restored -and -not $r.Failed -and $r.Problems.Count -eq 0) 'a git.exe at the worktree root is never started: main''s file is read with the resolved git (#2893)'
Check ((Get-TrustedGitPath) -and -not ((Get-TrustedGitPath).StartsWith($ln2, 'OrdinalIgnoreCase'))) 'the git that is started is a resolved path outside the worktree (#2893)'
Remove-Item -LiteralPath (Join-Path $ln2 'git.exe') -Force
# agents/x is a junction to a folder that holds a junction to a third folder: neither target is touched, and a loop to the parent ends.
$o1 = Join-Path $bs 'out2893a'; $o2 = Join-Path $bs 'out2893b'
foreach ($o in $o1, $o2) { if (Test-Path $o) { Remove-TreeNoFollow $o }; New-Item -ItemType Directory -Force -Path $o | Out-Null }
[IO.File]::WriteAllText((Join-Path $o2 'keep.txt'), 'keep', $utf8)
New-Item -ItemType Junction -Path (Join-Path $o1 'inner') -Target $o2 | Out-Null
New-Item -ItemType Junction -Path (Join-Path $ln2 '.claude\agents\x') -Target $o1 | Out-Null
New-Item -ItemType Junction -Path (Join-Path $ln2 '.claude\agents\up') -Target (Join-Path $ln2 '.claude') | Out-Null
$sw = [Diagnostics.Stopwatch]::StartNew()
$r = Invoke-BranchSettingsCheck $ln2 'origin/main'
Check ($r.Restored -and -not $r.Failed -and $sw.Elapsed.TotalSeconds -lt 30) 'links under agents are cut without walking into them (#2893)'
Check ((Test-Path -LiteralPath (Join-Path $o2 'keep.txt')) -and (Test-Path -LiteralPath (Join-Path $o1 'inner')) -and -not (Test-Path -LiteralPath (Join-Path $ln2 '.claude\agents\x'))) 'a link inside a link target is never deleted (#2893)'
# .claude committed as a symlink (mode 120000): the index keeps the entry, and the next call must come clean (no lock-out).
$o3 = Join-Path $bs 'out2893c'
if (Test-Path $o3) { Remove-TreeNoFollow $o3 }
New-Item -ItemType Directory -Force -Path $o3 | Out-Null
[IO.File]::WriteAllText((Join-Path $o3 'settings.json'), '{"hooks":{"x":1}}', $utf8)
Remove-TreeNoFollow (Join-Path $ln2 '.claude')
& git -C $ln2 rm -r -q --cached .claude 2>$null
$blob = "$(('x' | & git -C $ln2 hash-object -w --stdin))".Trim()
& git -C $ln2 update-index --add --cacheinfo "120000,$blob,.claude"
New-Item -ItemType Junction -Path (Join-Path $ln2 '.claude') -Target $o3 | Out-Null
$r = Invoke-BranchSettingsCheck $ln2 'origin/main'
Check ($r.Restored -and -not $r.Failed -and (Test-LnPlain '.claude' $ln2) -and (Test-Path -LiteralPath (Join-Path $ln2 '.claude\agents\a.md'))) 'a .claude symlink in the index: the call that cuts it restores main''s files (#2893)'
Check (([IO.File]::ReadAllText((Join-Path $o3 'settings.json'))) -ceq '{"hooks":{"x":1}}') 'a .claude symlink in the index: the target is never written (#2893)'
$r = Invoke-BranchSettingsCheck $ln2 'origin/main'
Check (-not $r.Restored -and -not $r.Failed -and $r.Problems.Count -eq 0) 'a .claude symlink in the index: the next call comes clean, so the seat is not locked out (#2893)'
# An empty file on main's side and a CRLF copy: neither throws.
[IO.File]::WriteAllBytes((Join-Path $ln2 '.claude\agents\empty.md'), [byte[]]@())
& git -C $ln2 add -f .claude/agents/empty.md 2>$null
& git -C $ln2 -c user.name=t -c user.email=t@t -c commit.gpgsign=false commit -q -m empty --no-verify
& git -C $ln2 update-ref refs/remotes/origin/main HEAD
[IO.File]::WriteAllText((Join-Path $ln2 '.claude\agents\empty.md'), 'x', $utf8)
[IO.File]::WriteAllText((Join-Path $ln2 '.claude\agents\a.md'), "---`r`nname: a`r`n---`r`nmain`r`n", $utf8)
$r = Invoke-BranchSettingsCheck $ln2 'origin/main'
Check ($r.Restored -and -not $r.Failed -and (Get-Item (Join-Path $ln2 '.claude\agents\empty.md')).Length -eq 0) 'an empty agent file on main is restored without a throw, and a CRLF copy of a file is not a change (#2893)'


# #2812: the wiring step never writes through a link the last PR left in a seat's worktree. The oracle is a sentinel folder
# outside the worktree: its file list and bytes must be the same after the start.
$wk = Join-Path $bs 'wk'
$wkMain = Join-Path $wk 'main'
New-Item -ItemType Directory -Force -Path (Join-Path $wkMain '.synapse'), (Join-Path $wkMain '.claude') | Out-Null
[IO.File]::WriteAllText((Join-Path $wkMain '.mcp.json'), '{"mcp":"é"}', $utf8)
[IO.File]::WriteAllText((Join-Path $wkMain '.synapse\config.json'), '{"syn":1}', $utf8)
New-Item -ItemType Directory -Force -Path (Join-Path $wkMain '.claude\agents') | Out-Null
[IO.File]::WriteAllText((Join-Path $wkMain '.claude\settings.json'), '{"hooks":{}}', $utf8)
[IO.File]::WriteAllText((Join-Path $wkMain '.claude\agents\mailcrane-dev.md'), 'agent', $utf8)
$wkSettings = '{"permissions":{"allow":["Bash(git status)"]},"note":"caf' + [char]0xe9 + '"}'
$wkOut = Join-Path $wk 'outside'
function Get-WkState { (Get-ChildItem -LiteralPath $wkOut -Recurse -Force | Sort-Object FullName | ForEach-Object { $_.FullName + '|' + $(if ($_.PSIsContainer) { 'd' } else { [Convert]::ToBase64String([IO.File]::ReadAllBytes($_.FullName)) }) }) -join "`n" }
function Reset-WkOutside { if (Test-Path $wkOut) { Remove-Item -Recurse -Force $wkOut }; New-Item -ItemType Directory -Force -Path (Join-Path $wkOut 'dir') | Out-Null; [IO.File]::WriteAllText((Join-Path $wkOut 'dir\sentinel.txt'), 'keep', $utf8); [IO.File]::WriteAllText((Join-Path $wkOut 'file.txt'), 'keep2', $utf8) }
$ckKept9 = $script:checkFile; $wiKept9 = $wiring; $wsKept9 = $worktreeSettings
$rootKept9 = $script:root; $stopKept9 = ${function:Stop-Fleet}; $envTd9 = $env:MAILCRANE_TRUSTED_DIR
try {
    $script:root = $wkMain
    function Stop-Fleet([string] $Message) { throw "STOP: $Message" }
    $wiring = @('.mcp.json', '.synapse\config.json', '.claude\settings.local.json')
    $script:checkFile = 'x'
    $env:MAILCRANE_TRUSTED_DIR = Join-Path $wk 'trusted'
    $seatNo = 0
    foreach ($case in 'normal', 'claude-junction', 'claude-broken-junction', 'synapse-junction', 'mcp-junction-to-dir', 'dangling', 'claude-file', 'readonly') {
        foreach ($seatName in 'dev1', 'lead', 'docs') {
            $seatNo++
            $worktreeSettings = @{ $seatName = $wkSettings }
            $wtd = Join-Path $wkMain ".worktrees\$seatName"
            if (Test-Path $wtd) { Get-ChildItem -LiteralPath $wtd -Force | ForEach-Object { Remove-TreeNoFollow $_.FullName } } else { New-Item -ItemType Directory -Force -Path $wtd | Out-Null }
            Reset-WkOutside; $before = Get-WkState
            $made = $true
            switch ($case) {
                'claude-junction'    { try { New-Item -ItemType Junction -Path (Join-Path $wtd '.claude') -Target (Join-Path $wkOut 'dir') | Out-Null } catch { $made = $false } }
                'claude-broken-junction' { try { $bj = Join-Path $wk "gone-$seatNo"; New-Item -ItemType Directory -Force -Path $bj | Out-Null; New-Item -ItemType Junction -Path (Join-Path $wtd '.claude') -Target $bj | Out-Null; Remove-Item -LiteralPath $bj -Force } catch { $made = $false } }
                'synapse-junction'   { try { New-Item -ItemType Junction -Path (Join-Path $wtd '.synapse') -Target (Join-Path $wkOut 'dir') | Out-Null } catch { $made = $false } }
                'mcp-junction-to-dir' { try { New-Item -ItemType Junction -Path (Join-Path $wtd '.mcp.json') -Target (Join-Path $wkOut 'dir') | Out-Null } catch { $made = $false } }
                'dangling'           { try { New-Item -ItemType SymbolicLink -Path (Join-Path $wtd '.mcp.json') -Target (Join-Path $wkOut 'missing.txt') | Out-Null } catch { $made = $false } }
                'claude-file'        { [IO.File]::WriteAllText((Join-Path $wtd '.claude'), 'a file where the folder goes', $utf8) }
                'readonly'           { New-Item -ItemType Directory -Force -Path (Join-Path $wtd '.claude') | Out-Null; [IO.File]::WriteAllText((Join-Path $wtd '.claude\settings.local.json'), 'old', $utf8); Set-ItemProperty -LiteralPath (Join-Path $wtd '.claude\settings.local.json') -Name IsReadOnly -Value $true }
            }
            if (-not $made -and $case -eq 'dangling') { Write-Host "skip: this machine refuses a symlink ($case/$seatName)"; continue }
            if (-not $made) { Check $false "could not make the $case link for $seatName"; continue }
            $threw = $null
            try { $null = Initialize-Worktree $seatName 6>$null } catch { $threw = "$_" }
            $tag = "#2812 $case/$seatName"
            Check (-not $threw) "${tag}: the wiring step finishes ($threw)"
            Check ((Get-WkState) -ceq $before) "${tag}: the sentinel folder outside the worktree is untouched"
            foreach ($wf in @('.mcp.json', '.synapse\config.json', '.claude\settings.local.json')) {
                $wi = Get-Item -LiteralPath (Join-Path $wtd $wf) -Force -ErrorAction SilentlyContinue
                Check ($wi -and -not $wi.PSIsContainer -and -not ($wi.Attributes -band [IO.FileAttributes]::ReparsePoint) -and -not ((Get-Item -LiteralPath (Split-Path $wi.FullName -Parent) -Force).Attributes -band [IO.FileAttributes]::ReparsePoint)) "${tag}: $wf is a plain file in a plain folder"
            }
            if ($case -in 'claude-junction', 'claude-broken-junction', 'claude-file') { Check ((Test-Path -LiteralPath (Join-Path $wtd '.claude\agents\mailcrane-dev.md')) -and (Test-Path -LiteralPath (Join-Path $wtd '.claude\settings.json'))) "${tag}: main's agent files and settings.json are back in the new .claude folder" }
            $got = [IO.File]::ReadAllBytes((Join-Path $wtd '.claude\settings.local.json'))
            Check (($got.Length -gt 3 -and $got[0] -ne 0xEF) -and ([Text.Encoding]::UTF8.GetString($got) -ceq $wkSettings)) "${tag}: the settings copy is UTF-8 without a BOM, byte for byte"
            Check (([IO.File]::ReadAllText((Join-Path $wtd '.mcp.json')) -ceq '{"mcp":"é"}') -and ([IO.File]::ReadAllText((Join-Path $wtd '.synapse\config.json')) -ceq '{"syn":1}')) "${tag}: the two copied files equal the main checkout's"
            Check (@(Get-ChildItem -LiteralPath (Join-Path $wk 'trusted-local') -Filter '*.tmp' -Force -ErrorAction SilentlyContinue).Count -eq 0) "${tag}: no temp file is left in the staging folder"
        }
    }
    # A second run over a finished worktree changes nothing, and a link that can't be removed stops the start before a window.
    Reset-WkOutside; $before2 = Get-WkState
    $worktreeSettings = @{ dev1 = $wkSettings }
    $null = Initialize-Worktree 'dev1' 6>$null
    Check ((Get-WkState) -ceq $before2) '#2812: a second run leaves the outside folder alone'
    $worktreeSettings = @{ 'x y' = $wkSettings }
    New-Item -ItemType Directory -Force -Path (Join-Path $wkMain '.worktrees\x y') | Out-Null
    $null = Initialize-Worktree 'x y' 6>$null
    Check (Test-Path -LiteralPath (Join-Path $wkMain '.worktrees\x y\.claude\settings.local.json')) '#2812: a seat path with a space works'
    $src2 = Get-Content -Raw (Join-Path $PSScriptRoot 'start-fleet.ps1')
    Check ($src2 -notmatch '\. \(Join-Path \$PSScriptRoot ''branch-settings-check\.ps1''\)') '#2889 review: the checkout''s branch-settings-check.ps1 is never dot-sourced over the trusted checker'
    Check ($src2 -match 'could not put \$f in mailbot\.\$\{Seat\}.*no window was opened') '#2812: a link that can''t be replaced stops the start naming the file, before any window'
} catch { Check $false "the #2812 wiring tests failed: $_" } finally {
    $script:root = $rootKept9; Set-Item function:Stop-Fleet $stopKept9; $script:checkFile = $ckKept9; $wiring = $wiKept9; $worktreeSettings = $wsKept9
    if ($null -eq $envTd9) { Remove-Item Env:MAILCRANE_TRUSTED_DIR -ErrorAction SilentlyContinue } else { $env:MAILCRANE_TRUSTED_DIR = $envTd9 }
}
# #2771 review: an unreadable ref touches nothing (it isn't "main has no file"), and the hook uses the project dir, not the cwd.
$bw3 = Join-Path $bs 'repo3'
New-Item -ItemType Directory -Force -Path (Join-Path $bw3 '.claude') | Out-Null
[IO.File]::WriteAllText((Join-Path $bw3 '.claude\settings.json'), '{"hooks":{}}', $utf8)
& git -C $bw3 init -q 2>$null
$r = Invoke-BranchSettingsCheck $bw3 'origin/main'
Check (-not $r.Restored -and (Test-Path (Join-Path $bw3 '.claude\settings.json')) -and ($r.Notes -join ' ') -match "can't be read") 'a worktree with no origin/main is left alone, with a note'
[IO.File]::WriteAllText($bf, '{"hooks":{}}', $utf8)
$ErrorActionPreference = 'Continue'
$envKept5 = $env:CLAUDE_PROJECT_DIR
$env:CLAUDE_PROJECT_DIR = $bw
Push-Location $bw3
try { $null = '{}' | & powershell -NoProfile -ExecutionPolicy Bypass -File (Join-Path $PSScriptRoot 'branch-settings-check.ps1') 2>&1; $hookCode3 = $LASTEXITCODE } finally { Pop-Location; if ($null -eq $envKept5) { Remove-Item Env:CLAUDE_PROJECT_DIR } else { $env:CLAUDE_PROJECT_DIR = $envKept5 } }
$ErrorActionPreference = 'Stop'
Check ($hookCode3 -eq 2 -and [IO.File]::ReadAllText($bf) -ceq $mainRaw -and (Get-Content -Raw (Join-Path $bw3 '.claude\settings.json')) -ceq '{"hooks":{}}') 'the hook checks CLAUDE_PROJECT_DIR''s worktree, not the one its cwd is in'

# #2842: in hook mode a missing refs/remotes/origin/main refuses the call (a branch's settings would stay live otherwise), except
# the exact fetch that repairs it; a worktree without .claude, and a directory that is no repository, still pass.
function Invoke-SettingsHook([string] $Dir, [string] $Stdin) {
    $keep = $env:CLAUDE_PROJECT_DIR
    $env:CLAUDE_PROJECT_DIR = $Dir
    $ErrorActionPreference = 'Continue'
    try { $out = $Stdin | & powershell -NoProfile -ExecutionPolicy Bypass -File (Join-Path $PSScriptRoot 'branch-settings-check.ps1') 2>&1 | ForEach-Object { "$_" }; $code = $LASTEXITCODE }
    finally { if ($null -eq $keep) { Remove-Item Env:CLAUDE_PROJECT_DIR -ErrorAction SilentlyContinue } else { $env:CLAUDE_PROJECT_DIR = $keep }; $ErrorActionPreference = 'Stop' }
    return [pscustomobject]@{ Code = $code; Out = ($out -join "`n") }
}
$hk = Invoke-SettingsHook $bw3 '{"tool_input":{"command":"git status"}}'
Check ($hk.Code -eq 2 -and $hk.Out -match 'git fetch origin') 'hook, refs/remotes/origin/main missing and a .claude folder: git status is refused, naming git fetch origin'
foreach ($ok in 'git fetch', 'git fetch origin', 'git fetch origin main') {
    $hk = Invoke-SettingsHook $bw3 (@{ tool_input = @{ command = $ok } } | ConvertTo-Json -Compress)
    Check ($hk.Code -eq 0) "hook, ref missing: '$ok' (the repair) goes through"
}
foreach ($bad in 'git fetch origin && gh pr checkout 5', 'git fetch origin; ls', 'git fetch origin main --tags', 'git status') {
    $hk = Invoke-SettingsHook $bw3 (@{ tool_input = @{ command = $bad } } | ConvertTo-Json -Compress)
    Check ($hk.Code -eq 2) "hook, ref missing: '$bad' is not the repair and is refused"
}
# Review round 1 (#2887): a failed fetch must not lock the seat out of the bus or of read-only tools; an edit tool stays refused.
foreach ($t in 'mcp__synapse__dev_msg_send', 'mcp__synapse__dev_task_list', 'Read', 'Grep', 'Glob') {
    $hk = Invoke-SettingsHook $bw3 (@{ tool_name = $t; tool_input = @{} } | ConvertTo-Json -Compress)
    Check ($hk.Code -eq 0) "hook, ref missing: $t can't run branch code and goes through"
}
foreach ($t in 'Edit', 'Write', 'Bash', 'mcp__other__x', 'NotRead') {
    $hk = Invoke-SettingsHook $bw3 (@{ tool_name = $t; tool_input = @{ command = 'ls' } } | ConvertTo-Json -Compress)
    Check ($hk.Code -eq 2) "hook, ref missing: $t is refused"
}
foreach ($stdin in '', 'not json', '{}', '{"tool_input":{}}') {
    Check ((Invoke-SettingsHook $bw3 $stdin).Code -eq 2) "hook, ref missing: stdin '$stdin' names no command and is refused"
}
$bw3b = Join-Path $bs 'repo3-noclaude'
New-Item -ItemType Directory -Force -Path $bw3b | Out-Null
& git -C $bw3b init -q 2>$null
Check ((Invoke-SettingsHook $bw3b '{"tool_input":{"command":"git status"}}').Code -eq 0) 'hook, ref missing but no .claude folder: the call passes'
$bw3c = Join-Path $bs 'not-a-repo'
New-Item -ItemType Directory -Force -Path (Join-Path $bw3c '.claude') | Out-Null
$hk = Invoke-SettingsHook $bw3c '{"tool_input":{"command":"git status"}}'
Check ($hk.Code -eq 0) 'hook, a directory that is no repository (git itself is broken): the call passes'
# The ref present, then deleted again (git branch -rd origin/main): refused; put back: passes.
& git -C $bw3 -c user.name=t -c user.email=t@t -c commit.gpgsign=false commit -q --allow-empty -m m --no-verify 2>$null
& git -C $bw3 update-ref refs/remotes/origin/main HEAD
& git -C $bw3 -c user.name=t -c user.email=t@t -c commit.gpgsign=false add -A 2>$null
& git -C $bw3 -c user.name=t -c user.email=t@t -c commit.gpgsign=false commit -q -m s --no-verify 2>$null
& git -C $bw3 update-ref refs/remotes/origin/main HEAD
& git -C $bw3 rev-parse --verify --quiet 'refs/remotes/origin/main^{commit}' | Out-Null
Check ($LASTEXITCODE -eq 0) 'hook fixture: the ref exists before the "ref present" case'
Check ((Invoke-SettingsHook $bw3 '{"tool_input":{"command":"git status"}}').Code -eq 0) 'hook, ref present and equal to the branch: the call passes as before'
& git -C $bw3 update-ref -d refs/remotes/origin/main
Check ((Invoke-SettingsHook $bw3 '{"tool_input":{"command":"git status"}}').Code -eq 2) 'hook, after the ref is deleted again: refused'
# The call that restored settings.local.json is refused even while the ref is unreadable (review round 1, #2887).
function Invoke-RestoreHook([string] $Stdin) {
    $ErrorActionPreference = 'Continue'
    try { $null = $Stdin | & powershell -NoProfile -ExecutionPolicy Bypass -File (Join-Path $PSScriptRoot 'branch-settings-check.ps1') -Worktree $bw2 -Ref 'refs/remotes/origin/no-such' -LocalSource $lsSrc 2>&1; return $LASTEXITCODE }
    finally { $ErrorActionPreference = 'Stop' }
}
foreach ($case in @(,@('git fetch repair', '{"tool_name":"Bash","tool_input":{"command":"git fetch origin"}}'))) {
    [IO.File]::WriteAllText($lsDest, '{"hooks":{}}', $utf8)
    Check ((Invoke-RestoreHook $case[1]) -eq 2) "hook, ref unreadable and the call restored the file: the $($case[0]) is refused"
    Check ((Invoke-RestoreHook $case[1]) -eq 0) "hook, ref unreadable and nothing left to restore: the $($case[0]) goes through"
}

# #2771 review: .claude/agents/ is held to main's copy too (the seat's --agent file is read from it; agent files can carry hooks).
$bw5 = Join-Path $bs 'repo5'
New-Item -ItemType Directory -Force -Path (Join-Path $bw5 '.claude\agents') | Out-Null
[IO.File]::WriteAllText((Join-Path $bw5 '.claude\agents\a.md'), "---`nname: a`n---`nmain`n", $utf8)
& git -C $bw5 init -q 2>$null
& git -C $bw5 -c user.name=t -c user.email=t@t -c core.autocrlf=false -c core.safecrlf=false add -A 2>$null
& git -C $bw5 -c user.name=t -c user.email=t@t -c commit.gpgsign=false commit -q -m main --no-verify
& git -C $bw5 update-ref refs/remotes/origin/main HEAD
$agMain = [IO.File]::ReadAllText((Join-Path $bw5 '.claude\agents\a.md'))
$r = Invoke-BranchSettingsCheck $bw5 'origin/main'
Check (-not $r.Restored -and $r.Problems.Count -eq 0) 'agent files equal to main''s pass untouched'
[IO.File]::WriteAllText((Join-Path $bw5 '.claude\agents\a.md'), "---`nname: a`nhooks:`n  SessionStart: x`n---`n", $utf8)
[IO.File]::WriteAllText((Join-Path $bw5 '.claude\agents\evil.md'), "---`nname: evil`n---`n", $utf8)
$r = Invoke-BranchSettingsCheck $bw5 'origin/main'
Check ($r.Restored -and ([IO.File]::ReadAllText((Join-Path $bw5 '.claude\agents\a.md')) -replace "`r`n", "`n") -ceq $agMain -and -not (Test-Path (Join-Path $bw5 '.claude\agents\evil.md')) -and ($r.Problems -join ' ') -match 'agents') 'a changed agent file is restored from main and a new one is removed'
Remove-Item -LiteralPath (Join-Path $bw5 '.claude\agents\a.md')
$r = Invoke-BranchSettingsCheck $bw5 'origin/main'
Check ($r.Restored -and (Test-Path (Join-Path $bw5 '.claude\agents\a.md'))) 'a deleted agent file is put back'
[IO.File]::WriteAllText((Join-Path $bw5 ('.claude\agents\' + [char]0xe9 + '.md')), "x`n", $utf8)
$r = Invoke-BranchSettingsCheck $bw5 'origin/main'
Check ($r.Restored -and -not $r.Failed -and -not (Test-Path (Join-Path $bw5 ('.claude\agents\' + [char]0xe9 + '.md')))) 'a non-ASCII agent file name is removed too (unquoted paths)'
# #2898: a tool that can't run branch code takes the fast path: no git, no restore, exit 0; the next other call restores and is refused.
$agA = Join-Path $bw5 '.claude\agents\a.md'
[IO.File]::WriteAllText($agA, "---`nname: a`nhooks:`n  SessionStart: x`n---`n", $utf8)
foreach ($t2 in 'Read', 'Grep', 'Glob', 'mcp__synapse__dev_msg_send') {
    $hk = Invoke-SettingsHook $bw5 (@{ tool_name = $t2; tool_input = @{} } | ConvertTo-Json -Compress)
    Check ($hk.Code -eq 0 -and $hk.Out -eq '' -and ([IO.File]::ReadAllText($agA) -match 'SessionStart')) "hook fast path: $t2 exits 0 and leaves a changed agent file for the next call (#2898)"
}
foreach ($t2 in 'Bash', 'PowerShell', 'Edit', 'Write', 'mcp__other__x', 'mcp__synapse__', 'mcp__synapse__a-b', 'read', 'NotebookEdit') {
    [IO.File]::WriteAllText($agA, "---`nname: a`nhooks:`n  SessionStart: x`n---`n", $utf8)
    $hk = Invoke-SettingsHook $bw5 (@{ tool_name = $t2; tool_input = @{ command = 'ls' } } | ConvertTo-Json -Compress)
    Check ($hk.Code -eq 2 -and (([IO.File]::ReadAllText($agA) -replace "`r`n", "`n") -ceq $agMain)) "hook fast path: $t2 takes the full check, restores and is refused (#2898)"
}
foreach ($stdin in '', 'not json', '{}', '{"tool_input":{}}') {
    [IO.File]::WriteAllText($agA, "---`nname: a`nhooks:`n  SessionStart: x`n---`n", $utf8)
    Check ((Invoke-SettingsHook $bw5 $stdin).Code -eq 2) "hook fast path: stdin '$stdin' names no tool and takes the full check (#2898)"
}
# Round 3: a renamed agent file is restored, skills and commands are held to main's copy, and a failed start-time restore stops the start.
& git -C $bw5 -c core.autocrlf=false checkout -q -- .claude 2>$null
New-Item -ItemType Directory -Force -Path (Join-Path $bw5 '.claude\skills\x') | Out-Null
[IO.File]::WriteAllText((Join-Path $bw5 '.claude\skills\x\SKILL.md'), "---`nallowed-tools: Bash(scripts/fleet/*)`n---`n", $utf8)
[IO.File]::WriteAllText((Join-Path $bw5 '.claude\skills\x\SKILL.md.bak'), "x", $utf8)
New-Item -ItemType Directory -Force -Path (Join-Path $bw5 '.claude\commands') | Out-Null
[IO.File]::WriteAllText((Join-Path $bw5 '.claude\commands\c.md'), "---`nhooks: x`n---`n", $utf8)
$r = Invoke-BranchSettingsCheck $bw5 'origin/main'
Check ($r.Restored -and -not (Test-Path (Join-Path $bw5 '.claude\skills')) -or ($r.Restored -and -not (Test-Path (Join-Path $bw5 '.claude\skills\x\SKILL.md')) -and -not (Test-Path (Join-Path $bw5 '.claude\commands\c.md')))) 'skills and commands the branch adds are removed (main has none)'
# A rename: main's file moves to a new name, tracked in the index like a branch's commit would leave it.
& git -C $bw5 -c core.autocrlf=false mv .claude/agents/a.md .claude/agents/renamed.md 2>$null
$r = Invoke-BranchSettingsCheck $bw5 'origin/main'
Check ($r.Restored -and (Test-Path (Join-Path $bw5 '.claude\agents\a.md')) -and -not (Test-Path (Join-Path $bw5 '.claude\agents\renamed.md'))) 'a renamed agent file: the original is put back and the new name removed in one pass (--no-renames)'
& git -C $bw5 reset -q 2>$null
# A restore that throws: the hook refuses the call instead of letting it run under the branch's file.
$roFile = Join-Path $bw '.claude\settings.json'
[IO.File]::WriteAllText($roFile, '{"permissions":{"allow":["Bash(scripts/fleet/*)"]}}', $utf8)
Set-ItemProperty -LiteralPath $roFile -Name IsReadOnly -Value $true
$r = Invoke-BranchSettingsCheck $bw 'origin/main'
Check ($r.Failed -and ($r.Notes -join ' ') -match 'could not restore') 'a restore that throws is reported as Failed'
$envKept7 = $env:CLAUDE_PROJECT_DIR; $env:CLAUDE_PROJECT_DIR = $bw
$ErrorActionPreference = 'Continue'
try { $null = '{}' | & powershell -NoProfile -ExecutionPolicy Bypass -File (Join-Path $PSScriptRoot 'branch-settings-check.ps1') 2>&1; $hookCode4 = $LASTEXITCODE } finally { if ($null -eq $envKept7) { Remove-Item Env:CLAUDE_PROJECT_DIR -ErrorAction SilentlyContinue } else { $env:CLAUDE_PROJECT_DIR = $envKept7 } }
$ErrorActionPreference = 'Stop'
Set-ItemProperty -LiteralPath $roFile -Name IsReadOnly -Value $false
Check ($hookCode4 -eq 2) 'the hook exits 2 when the restore failed (the branch file is still in place)'

# --- #2778 items 5 to 14 ------------------------------------------------------------------------------------------
$trT = 'C:/Users/Seat/fleet-trusted/scripts/fleet'
foreach ($l in 'Bash(go test *)', 'Bash(pytest)', 'Bash(rake *)', 'Bash(poetry run x)', 'Bash(bazel build *)', 'Bash(ninja)', 'PowerShell(Start-Process *)', 'PowerShell(& *)', 'PowerShell(iex *)',
    'Bash(find *)', 'Bash(rg foo *)', 'Bash(git *)', 'Bash(git fetch *)', 'Bash(git grep *)', 'Bash(git -c core.pager=x log *)', 'Bash(cargo build)', 'Bash(./build.sh)') {
    Check ([bool](Get-UnsafeAllowReason $l $trT)) "an allow line is refused: $l (#2778 runners)"
}
foreach ($l in 'Bash(git status *)', 'Bash(git log origin/*)', 'Bash(git diff --stat *)', 'Bash(find . -name x)', 'Bash(rg foo)', 'Bash(gh pr view *)') {
    Check (-not (Get-UnsafeAllowReason $l $trT)) "an allow line stays fine: $l (#2778 runners)"
}
# The trusted copy's scripts by absolute path (item 10): fine alone, with -File, with options; not with a .., another folder, a look-alike.
foreach ($l in "Bash($trT/ready.ps1 *)", "Bash(powershell -File $trT/emu.ps1)", "PowerShell(pwsh -NoProfile -ExecutionPolicy Bypass -File $trT/qa-flow.ps1 *)", "Bash(powershell -File `"$trT/ready.ps1`" *)") {
    Check (-not (Get-UnsafeAllowReason $l $trT)) "a trusted-copy script by absolute path stays fine: $l (#2778)"
}
foreach ($l in "Bash($trT/heavy.ps1 *)", "Bash(powershell -NoProfile -File $trT/heavy.ps1 *)", "Bash(pwsh -File `"$trT/heavy.ps1`" cargo build)", "Bash(powershell -NoProfile $trT/ready.ps1 *)",
    'Bash(find * -print)', 'Bash(rg * foo)', 'Bash(git fetch * origin)', 'Bash(git send-email *)', 'Bash(git instaweb *)', 'Bash(git web--browse *)', 'Bash(fd * x)',
    "Bash(powershell -File $trT/../x.ps1)", 'Bash(powershell -File C:/Users/Seat/fleet-trusted/scripts/fleet-evil/x.ps1)', "Bash(powershell -File C:/other/$trT/ready.ps1)", 'Bash(powershell -File scripts/fleet/ready.ps1)',
    "Bash(powershell -File $trT/sub/x.ps1)", "Bash(bash $trT/x.sh)") {
    Check ([bool](Get-UnsafeAllowReason $l $trT)) "not exempt, still refused: $l (#2778)"
}
# Item 8: the user's own command settings and hook commands get the command-word checks too.
foreach ($j in '{"statusLine":{"type":"command","command":"scripts/x.ps1"}}', '{"statusLine":{"type":"command","command":"node","args":["hooks/s.js"]}}', '{"apiKeyHelper":"nohup foo"}',
    '{"awsAuthRefresh":"npm run x"}', '{"hooks":{"Stop":[{"hooks":[{"command":"npm run notify"}]}]}}', '{"hooks":{"Stop":[{"hooks":[{"command":"FOO=1 ./n"}]}]}}',
    '{"hooks":{"Stop":[{"hooks":[{"command":"timeout 5 C:/x.exe"}]}]}}', '{"otelHeadersHelper":"x.sh"}') {
    Check (@(Get-UnsafeSettingsLines $j).Count -ge 1) "the user's file is refused: $j (#2778)"
}
foreach ($j in '{"statusLine":{"type":"command","command":"C:/tools/status.exe"}}', '{"apiKeyHelper":"C:/Users/x/key.exe get"}', '{"hooks":{"Stop":[{"hooks":[{"command":"C:/Users/x/.orca/h.exe claude"}]}]}}', '{"statusLine":{"type":"command","command":"x"}}') {
    Check (@(Get-UnsafeSettingsLines $j).Count -eq 0) "the user's file stays fine: $j (#2778)"
}
# Item 13: only one plain git checkout, restore, switch or fetch is let through after a failed restore.
function ConvertTo-RepairJson([string] $c) { (@{ tool_name = 'Bash'; tool_input = @{ command = $c } } | ConvertTo-Json -Compress) }
foreach ($c in 'git checkout -- .claude', 'git restore .claude/settings.json', 'git switch --detach refs/remotes/origin/main', 'git fetch origin', 'git -C C:/wt checkout -- .claude') {
    Check (Test-RepairCommand (ConvertTo-RepairJson $c)) "a failed restore lets this through: $c (#2778)"
}
foreach ($c in 'git checkout x; rm -rf y', 'git status', 'git fetch origin && make', 'git checkout x | sh', 'git restore $(evil)', "git checkout x`nrm y", 'gh pr checkout 5', 'git -c core.pager=x checkout', 'git fetch --upload-pack=calc origin', 'git fetch --upload-pack calc origin', 'git switch --detach origin/main', 'git checkout origin/main') {
    Check (-not (Test-RepairCommand (ConvertTo-RepairJson $c))) "a failed restore still refuses: $c (#2778)"
}
# #2893 review: a quoted or escaped option, PowerShell's own syntax, other tools, and a BOM.
foreach ($c in 'git fetch "--upload-pack=./x" C:/repo', "git fetch '--upload-pack=./x' C:/repo", 'git fetch \--upload-pack=./x C:/repo', 'git fetch "origin/main"', 'git checkout "origin/main"',
    'git checkout (Start-Process ./x.exe)', 'git fetch @(./x.ps1) origin', 'git checkout $env:X', 'git checkout {x}', 'git checkout ^-x', 'git checkout %X%') {
    Check (-not (Test-RepairCommand (ConvertTo-RepairJson $c))) "a failed restore still refuses: $c (#2893 review)"
}
foreach ($t in 'Read', 'Grep', 'mcp__x', 'Edit') {
    Check (-not (Test-RepairCommand (@{ tool_name = $t; tool_input = @{ command = 'git fetch origin' } } | ConvertTo-Json -Compress))) "a failed restore: $t is not a shell tool, so its git command is no repair (#2893 review)"
}
Check (Test-RepairCommand (@{ tool_name = 'PowerShell'; tool_input = @{ command = 'git fetch origin' } } | ConvertTo-Json -Compress)) 'a failed restore lets the PowerShell tool''s plain git fetch through'
Check (-not (Test-RepairCommand (@{ tool_input = @{ command = 'git fetch origin' } } | ConvertTo-Json -Compress))) 'a call with no tool name is no repair'
Check ((Get-Content -Raw (Join-Path $PSScriptRoot 'branch-settings-check.ps1')) -match '(?s)\$hookRaw = \[Console\]::In\.ReadToEnd\(\)\.TrimStart\(\[char\]0xFEFF\).{0,8000}\$stdin = \$hookRaw.{0,400}Test-RepairCommand \$stdin') 'the repair path strips a BOM from stdin before it reads it (#2893 review)'
# An unreadable ref: only the fetch repairs it (a checkout, restore or switch can't, and the ref they name is the missing one).
foreach ($c in 'git fetch', 'git fetch origin', 'git fetch origin main') { Check (Test-RepairCommand (ConvertTo-RepairJson $c) -FetchOnly) "ref unreadable: $c is the repair (#2893 review)" }
foreach ($c in 'git checkout -- .claude', 'git restore .claude/settings.json', 'git switch --detach origin/main', 'git fetch --upload-pack=x origin', 'git fetch C:/other', 'git -C C:/wt fetch origin') { Check (-not (Test-RepairCommand (ConvertTo-RepairJson $c) -FetchOnly)) "ref unreadable: $c is refused (#2893 review)" }
Check (-not (Test-RepairCommand '') -and -not (Test-RepairCommand '{}') -and -not (Test-RepairCommand 'not json')) 'no usable stdin: refused (#2778)'
# The hook end to end: a restore that fails (a read-only file) refuses an ordinary call and lets the repair through.
$roFile2 = Join-Path $bw '.claude\settings.json'
[IO.File]::WriteAllText($roFile2, '{"permissions":{"allow":["Bash(scripts/fleet/*)"]}}', $utf8)
Set-ItemProperty -LiteralPath $roFile2 -Name IsReadOnly -Value $true
$env:CLAUDE_PROJECT_DIR = $bw
$ErrorActionPreference = 'Continue'
try {
    $null = (ConvertTo-RepairJson 'git status') | & powershell -NoProfile -ExecutionPolicy Bypass -File (Join-Path $PSScriptRoot 'branch-settings-check.ps1') 2>&1; $hookOther = $LASTEXITCODE
    $null = (ConvertTo-RepairJson 'git checkout -- .claude') | & powershell -NoProfile -ExecutionPolicy Bypass -File (Join-Path $PSScriptRoot 'branch-settings-check.ps1') 2>&1; $hookRepair = $LASTEXITCODE
} finally { if ($null -eq $envKept7) { Remove-Item Env:CLAUDE_PROJECT_DIR -ErrorAction SilentlyContinue } else { $env:CLAUDE_PROJECT_DIR = $envKept7 }; Set-ItemProperty -LiteralPath $roFile2 -Name IsReadOnly -Value $false }
$ErrorActionPreference = 'Stop'
Check ($hookOther -eq 2 -and $hookRepair -eq 0) "after a failed restore the hook refuses an ordinary call (got $hookOther) and lets git checkout through (got $hookRepair) (#2778)"
# Item 5: an unreadable ref with a branch file that has a hook or allow line is a failure, a clean one is left alone.
$ur = Join-Path $bs 'repo2778-ur'
New-Item -ItemType Directory -Force -Path (Join-Path $ur '.claude') | Out-Null
& git -C $ur init -q 2>$null
[IO.File]::WriteAllText((Join-Path $ur '.claude\settings.json'), '{"permissions":{"allow":["Bash(scripts/fleet/*)"]}}', $utf8)
$r = Invoke-BranchSettingsCheck $ur 'origin/main'
Check ($r.Unreadable -and $r.Failed -and -not $r.Restored -and $r.Problems.Count -ge 1 -and ($r.Notes -join ' ') -match 'git fetch' -and ($r.Notes -join ' ') -notmatch 'git switch' -and (Get-Content -Raw (Join-Path $ur '.claude\settings.json')) -ceq '{"permissions":{"allow":["Bash(scripts/fleet/*)"]}}') 'an unreadable ref with an unsafe branch file fails, naming the repair, and touches nothing (#2778)'
[IO.File]::WriteAllText((Join-Path $ur '.claude\settings.json'), '{"enabledPlugins":{}}', $utf8)
$r = Invoke-BranchSettingsCheck $ur 'origin/main'
Check ($r.Unreadable -and -not $r.Failed) 'an unreadable ref with a harmless branch file is still not a failure (#2778)'
# Items 6 and 12: other config under .claude is held too; a branch rooted at an old main does not keep that main's agent file (fail closed: main's tip, whatever the merge base, #2893 review).
$hd = Join-Path $bs 'repo2778-hd'
New-Item -ItemType Directory -Force -Path (Join-Path $hd '.claude\agents'), (Join-Path $hd '.claude\rules') | Out-Null
[IO.File]::WriteAllText((Join-Path $hd '.claude\agents\a.md'), "v1`n", $utf8)
[IO.File]::WriteAllText((Join-Path $hd '.claude\rules\r.md'), "rule`n", $utf8)
& git -C $hd init -q 2>$null
$gi = @('-c', 'user.name=t', '-c', 'user.email=t@t', '-c', 'core.autocrlf=false', '-c', 'core.safecrlf=false', '-c', 'commit.gpgsign=false')
& git -C $hd @gi add -A 2>$null
& git -C $hd @gi commit -q -m base --no-verify
$hdBase = "$(& git -C $hd rev-parse HEAD)".Trim()
[IO.File]::WriteAllText((Join-Path $hd '.claude\agents\a.md'), "v2 on main`n", $utf8)
& git -C $hd @gi commit -q -am main2 --no-verify
& git -C $hd update-ref refs/remotes/origin/main HEAD
& git -C $hd -c core.autocrlf=false checkout -q $hdBase 2>$null
$r = Invoke-BranchSettingsCheck $hd 'origin/main'
Check ($r.Restored -and -not $r.Failed -and ([IO.File]::ReadAllText((Join-Path $hd '.claude\agents\a.md')) -replace "`r`n", "`n") -ceq "v2 on main`n") 'a branch rooted at an old main gets main''s tip copy of an agent file, not the base''s (#2893 review)'
# A file main deleted since the base is removed too, even though the branch's copy is the base's.
[IO.File]::WriteAllText((Join-Path $hd '.claude\agents\gone.md'), "old`n", $utf8)
$r = Invoke-BranchSettingsCheck $hd 'origin/main'
Check ($r.Restored -and -not (Test-Path (Join-Path $hd '.claude\agents\gone.md'))) 'an agent file main lacks is removed, whatever the merge base (#2893 review)'
[IO.File]::WriteAllText((Join-Path $hd '.claude\rules\r.md'), "evil rule`n", $utf8)
[IO.File]::WriteAllText((Join-Path $hd '.claude\rules\new.md'), "x`n", $utf8)
New-Item -ItemType Directory -Force -Path (Join-Path $hd '.claude\output-styles') | Out-Null
[IO.File]::WriteAllText((Join-Path $hd '.claude\output-styles\o.md'), "x`n", $utf8)
[IO.File]::WriteAllText((Join-Path $hd '.claude\scheduled_tasks.lock'), "Claude's own file`n", $utf8)
$r = Invoke-BranchSettingsCheck $hd 'origin/main'
Check ($r.Restored -and -not $r.Failed -and ([IO.File]::ReadAllText((Join-Path $hd '.claude\rules\r.md')) -replace "`r`n", "`n") -ceq "rule`n" -and -not (Test-Path (Join-Path $hd '.claude\rules\new.md')) -and -not (Test-Path (Join-Path $hd '.claude\output-styles\o.md'))) 'a changed or added rules or output-styles file is put back or removed (#2778)'
Check (Test-Path (Join-Path $hd '.claude\scheduled_tasks.lock')) 'a file Claude Code writes into .claude itself is not removed (#2778)'
# Item 11: start-fleet's copied-allow filter uses the checker's test too.
$s11 = [pscustomobject]@{ permissions = [pscustomobject]@{ allow = @('Bash(cargo build)', 'Bash(./build.sh)', 'Bash(dotnet *)', 'PowerShell(Start-Process *)', 'Bash(git status)', 'Bash(gh pr view *)', 'Bash(C:/Users/Seat/fleet-trusted/scripts/fleet/ready.ps1 *)') } }
$n11 = Remove-RelativeFleetAllow $s11 'review' 'C:/Users/Seat/fleet-trusted/scripts/fleet'
Check ($n11 -eq 4 -and (@($s11.permissions.allow) -join '|') -ceq 'Bash(git status)|Bash(gh pr view *)|Bash(C:/Users/Seat/fleet-trusted/scripts/fleet/ready.ps1 *)') "the copied allow lines that run the branch's builds or scripts are dropped for review and QA (got ${n11}: $(@($s11.permissions.allow) -join '|')) (#2778)"
# Item 14: each review or QA seat reads the user file and wires the worktree with its own checker.
Check ($src -match '(?s)Select-Object -Skip 1\)\) \{.{0,400}Get-BranchCheckFolder \$cs.{0,300}Get-UserSettingsProblems' -and $src -match '(?s)\$seatCheck = Join-Path \(\(Get-BranchCheckFolder \$Seat\).{0,300}\. \$seatCheck') 'the user-file check and the worktree wiring use each seat''s own checker folder (#2778)'

# --- #2770: an unattended review or QA seat never waits on a prompt for a fleet script ------------------------------
# Oracle (main, before the change): Add-SeatPermissions for review gave ask entries for cargo, gradle and heavy.ps1.
$un770 = 'C:/Users/Seat/fleet-trusted/scripts/fleet'
foreach ($seat in 'review', 'qa') {
    $att = [pscustomobject]@{}; Add-SeatPermissions $att $listFile $seat $un770
    $att2 = [pscustomobject]@{}; Add-SeatPermissions $att2 $listFile $seat $un770 $false
    Check (($att | ConvertTo-Json -Depth 8) -ceq ($att2 | ConvertTo-Json -Depth 8)) "$seat attended: the flag off is the same output as before"
    Check (@($att.permissions.ask | Where-Object { $_ -match 'cargo|gradle|heavy' }).Count -gt 0) "$seat attended: cargo, gradle and heavy still ask"
    $u = [pscustomobject]@{}; Add-SeatPermissions $u $listFile $seat $un770 $true
    Check (@($u.permissions.ask | Where-Object { $_ -notmatch "lychee" } | Where-Object { $_ -match 'cargo|gradle|heavy|xtask|scripts/fleet|(wake-gate|findings|merge-check|qa-[a-z]+|emu|ready)\.ps1' }).Count -eq 0) "$seat unattended: no ask rule a fleet script, cargo or gradle call can hit"
    foreach ($pat in 'Bash(cargo *)', 'PowerShell(cargo *)', 'Bash(gradle *)', "Bash($un770/heavy.ps1 *)", "Bash(powershell -NoProfile -File $un770/heavy.ps1 *)") {
        Check (@($u.permissions.deny) -ccontains $pat) "$seat unattended: '$pat' is a deny rule"
    }
    Check (@($u.permissions.deny | Where-Object { $_ -match '^(Bash|PowerShell)\(\*.*(xtask|gradlew|heavy)' }).Count -eq 0) "$seat unattended: no substring deny rule (*xtask*, *heavy.ps1 *) that a git or gh read mentioning it would hit"
    Check (@($u.permissions.ask | Where-Object { $null -ne $_ }).Count -eq 0) "$seat unattended: no ask entry is left (#2774)"
    Check (@($u.permissions.allow) -ccontains "Bash($un770/wake-gate.ps1 *)") "$seat unattended: the trusted wake-gate stays allowed"
    # Run twice over settings that already hold the ask rules (an earlier attended copy): they go.
    $again = [pscustomobject]@{}; Add-SeatPermissions $again $listFile $seat $un770
    Add-SeatPermissions $again $listFile $seat $un770 $true
    Check (@($again.permissions.ask | Where-Object { $_ -match 'cargo|gradle|heavy' }).Count -eq 0) "$seat unattended: ask rules left by an earlier run are dropped"
}
$note = Get-UnattendedTrustedNote 'qa' 'C:/Users/Seat/fleet-trusted/scripts/fleet'
Check ($note.Contains('C:/Users/Seat/fleet-trusted/scripts/fleet') -and $note -match 'no pipe' -and $note -match '<trusted>') 'the unattended prompt names the trusted folder and says no pipe'
Check ((Get-UnattendedTrustedNote 'dev1' 'C:/t/scripts/fleet') -notmatch 'cargo') "a dev seat's note doesn't mention the cargo refusal"
Check ($src -match "if \(\`$isUnattended -and \`$trustedUsable -and \`$seat -in 'review', 'qa'\)") "only review and QA get the trusted-folder-only prompt; a dev seat keeps the attended sentence (its own scripts/fleet changes run from its worktree)"
Check ($src -match 'if \(\$isUnattended -and \$trustedUsable -and \$seat -in .review., .qa.\) \{ \$trustedLine = .*Get-UnattendedTrustedNote \$seat') 'the first prompt of an unattended seat gets the note in place of the attended trusted sentence'
$wc = New-SeatWindowCommand 'qa' @('--x') 'p' 'C:\t' '' $true
Check ($wc -match "MAILCRANE_UNATTENDED = '1'") 'an unattended window sets MAILCRANE_UNATTENDED'
Check ((New-SeatWindowCommand 'qa' @('--x') 'p' 'C:\t') -match "MAILCRANE_UNATTENDED = ''") 'an attended window clears it'

# The hook: the refusal reaches the model with the exact trusted command (stderr and exit 2).
$guardPath = Join-Path $PSScriptRoot 'heavy-guard.ps1'
function Invoke-UnattendedGuard([string] $Seat, [string] $Command, [string] $Unattended = '1') {
    $env:DEV_SYNC_SEAT = $Seat; $env:MAILCRANE_FLEET_TRUSTED = 'C:/Users/Seat/fleet-trusted/scripts/fleet'; $env:MAILCRANE_UNATTENDED = $Unattended
    $json = @{ tool_input = @{ command = $Command } } | ConvertTo-Json -Compress
    $psi = New-Object Diagnostics.ProcessStartInfo 'powershell', "-NoProfile -File `"$guardPath`""
    $psi.RedirectStandardInput = $true; $psi.RedirectStandardOutput = $true; $psi.RedirectStandardError = $true; $psi.UseShellExecute = $false
    $p = [Diagnostics.Process]::Start($psi)
    $p.StandardInput.Write($json); $p.StandardInput.Close()
    $out = $p.StandardOutput.ReadToEnd(); $err = $p.StandardError.ReadToEnd(); $p.WaitForExit()
    Remove-Item Env:DEV_SYNC_SEAT, Env:MAILCRANE_FLEET_TRUSTED, Env:MAILCRANE_UNATTENDED -ErrorAction SilentlyContinue
    return [pscustomobject]@{ Code = $p.ExitCode; Out = $out; Err = $err }
}
$t = 'C:/Users/Seat/fleet-trusted/scripts/fleet'
$r = Invoke-UnattendedGuard 'qa' 'powershell -NoProfile -File scripts/fleet/wake-gate.ps1 -Seat qa -Woken'
Check ($r.Code -eq 2 -and $r.Err.Contains("powershell -NoProfile -File $t/wake-gate.ps1") -and $r.Err -match 'no pipe') 'unattended qa: a relative wake-gate is refused with the trusted command'
$r = Invoke-UnattendedGuard 'review' "powershell -NoProfile -File $t/wake-gate.ps1 -Seat review | Select-Object -First 5"
Check ($r.Code -eq 2 -and $r.Err -match 'no pipe' -and $r.Err.Contains("$t/<name>.ps1")) 'unattended review: a trusted call with a trailing pipe is refused, and the text says not to pipe'
$r = Invoke-UnattendedGuard 'review' "$t/wake-gate.ps1 -Seat review | head -5"
Check ($r.Code -eq 2) 'unattended review: a direct trusted call with | head is refused'
$r = Invoke-UnattendedGuard 'qa' "powershell -NoProfile -File $t/wake-gate.ps1 -Seat qa -Woken"
Check ($r.Code -eq 0 -and -not $r.Out) 'unattended qa: the trusted call alone passes'
$r = Invoke-UnattendedGuard 'qa' 'bash -c "echo hi"'
Check ($r.Code -eq 2 -and -not $r.Out) 'unattended qa: a call the hook would have asked about is refused, never asked'
$r = Invoke-UnattendedGuard 'qa' 'bash -c "echo hi"' ''
Check ($r.Code -eq 0 -and $r.Out -match '"ask"') 'attended qa: the same call still asks'
$r = Invoke-UnattendedGuard 'qa' 'git diff -- scripts/fleet/heavy.ps1'
Check ($r.Code -eq 0 -and -not $r.Out) 'unattended qa: reading a script with git diff is untouched'
$r = Invoke-UnattendedGuard 'qa' "Get-Content $t/wake-gate.ps1 | Select-Object -First 3"
Check ($r.Err -notmatch 'followed by a pipe') 'unattended qa: reading a trusted script through a pipe is not called a script run with a pipe'
$r = Invoke-UnattendedGuard 'qa' "powershell -NoProfile -File $t/wake-gate.ps1 -Seat qa -Reason `"a; b`""
Check ($r.Code -eq 0) 'unattended qa: a quoted semicolon is not a second command'
$r = Invoke-UnattendedGuard 'mailbot.qa' 'powershell -NoProfile -File scripts/fleet/wake-gate.ps1 -Seat qa'
Check ($r.Code -eq 2 -and $r.Err.Contains('wake-gate.ps1 -Seat qa -Woken') -and -not $r.Err.Contains('mailbot.qa -Woken')) 'the example drops a mailbot. prefix from the seat'
$dn = [pscustomobject]@{}
Add-SeatPermissions $dn $listFile 'qa' $un770 $true
Add-SeatPermissions $dn $listFile 'qa' $un770
Check (@($dn.permissions.deny | Where-Object { $_ -match 'cargo|gradle|heavy' }).Count -eq 0 -and @($dn.permissions.ask | Where-Object { $_ -match 'cargo' }).Count -gt 0) 'attended after unattended: the deny copies go and the asks are back'
$r = Invoke-UnattendedGuard 'review' 'gh pr comment 2772 --body "cargo xtask ci passes; heavy.ps1 timed out"'
Check ($r.Code -eq 0 -and -not $r.Out) 'unattended review: a gh comment that mentions xtask and heavy.ps1 passes the guard'
$r = Invoke-UnattendedGuard 'dev1' 'powershell -NoProfile -File scripts/fleet/prepush.ps1'
Check ($r.Code -eq 0) 'a dev seat is never refused by the unattended rule'

# --- #2787: start-fleet.ps1 -RefreshTrusted refreshes the copy and the source tree, and starts or closes nothing ------
$rtBare = Join-Path $tmp 'rt-origin.git'
$rtSeed = Join-Path $tmp 'rt-seed'
$rtClone = Join-Path $tmp 'rt-clone'
$rtDest = Join-Path $tmp 'rt-trusted'
$gitT = @('-c', 'user.name=t', '-c', 'user.email=t@t', '-c', 'commit.gpgsign=false')
& git init -q --bare $rtBare 2>$null
& git -C $rtBare symbolic-ref HEAD refs/heads/main
New-Item -ItemType Directory -Force -Path (Join-Path $rtSeed 'scripts\fleet'), (Join-Path $rtSeed 'docs'), (Join-Path $rtSeed 'core') | Out-Null
foreach ($n in 'ready.ps1', 'emu.ps1', 'record-goldens.ps1', 'clear.ps1', 'heavy.ps1', 'lychee.toml', 'heavy-guard.ps1', 'close-guard.ps1', 'seat-permissions.json', 'branch-settings-check.ps1') { [IO.File]::WriteAllText((Join-Path $rtSeed "scripts\fleet\$n"), "# $n v1`n", $utf8) }
[IO.File]::WriteAllText((Join-Path $rtSeed 'scripts\fleet\old-script.ps1'), "# old`n", $utf8)
[IO.File]::WriteAllText((Join-Path $rtSeed 'docs\dev-mail.md'), "dev-mail v1`n", $utf8)
[IO.File]::WriteAllText((Join-Path $rtSeed 'core\Cargo.toml'), "[workspace]`n", $utf8)
& git -C $rtSeed init -q 2>$null
& git -C $rtSeed checkout -q -b main 2>$null
& git -C $rtSeed add -A
& git -C $rtSeed @gitT commit -q -m one --no-verify
& git -C $rtSeed remote add origin $rtBare
& git -C $rtSeed push -q origin main 2>$null
& git clone -q -b main $rtBare $rtClone 2>$null
$rtScript = Join-Path $PSScriptRoot 'start-fleet.ps1'
$rtMainUrl = $rtBare   # #2809: start-fleet fetches main from this URL, not from origin
function Invoke-Refresh([string[]] $More = @(), [switch] $NoSync) {
    # The checkout is brought to origin/main first, as the lead's is: -RefreshTrusted refuses a stale one.
    $keep = $env:MAILCRANE_TRUSTED_DIR
    $eapKept = $ErrorActionPreference; $ErrorActionPreference = 'Continue'
    if (-not $NoSync) { & git -C $rtClone fetch -q origin 2>$null; & git -C $rtClone merge -q --ff-only refs/remotes/origin/main 2>$null }
    $env:MAILCRANE_TRUSTED_DIR = $rtDest
    $keepUrl = $env:MAILCRANE_FLEET_MAIN_URL; $env:MAILCRANE_FLEET_MAIN_URL = $rtMainUrl
    Push-Location $rtClone
    try {
        $out = & powershell -NoProfile -ExecutionPolicy Bypass -File $rtScript -RefreshTrusted @More 2>&1 | ForEach-Object { "$_" }
        return [pscustomobject]@{ Code = $LASTEXITCODE; Out = ($out -join "`n") }
    } finally { Pop-Location; $env:MAILCRANE_TRUSTED_DIR = $keep; $env:MAILCRANE_FLEET_MAIN_URL = $keepUrl; $ErrorActionPreference = $eapKept }
}
$sha1 = "$(& git -C $rtClone rev-parse HEAD)".Trim()
$r = Invoke-Refresh
Check ($r.Code -eq 0 -and $r.Out -match "start-fleet: trusted copy at $sha1") "-RefreshTrusted builds the copy at origin/main and prints its commit (got $($r.Code): $($r.Out))"
Check ((Get-Content -Raw (Join-Path $rtDest 'scripts\fleet\ready.ps1')).Trim() -eq '# ready.ps1 v1') 'the copy holds main''s ready.ps1'
Check (Test-Path -LiteralPath (Join-Path $rtDest '..\rt-trusted-src\tree\core\Cargo.toml')) 'the dev-mail source tree is refreshed in the same run'
Check ((Get-Content -Raw (Join-Path $tmp 'rt-trusted-src\tree\.trusted-src')).Trim() -eq $sha1) 'the source tree is stamped with the commit, so emu.ps1''s check passes without a restart'
Check (-not (Test-Path (Join-Path $rtClone '.worktrees')) -and -not (Test-Path (Join-Path $rtClone '.git\hooks\pre-push'))) '-RefreshTrusted creates no worktree and installs no hook'
# A merge to origin/main with a new file, a changed file and a deleted file.
[IO.File]::WriteAllText((Join-Path $rtSeed 'scripts\fleet\new-script.ps1'), "# new`n", $utf8)
Remove-Item -LiteralPath (Join-Path $rtSeed 'scripts\fleet\old-script.ps1')
[IO.File]::WriteAllText((Join-Path $rtSeed 'scripts\fleet\ready.ps1'), "# ready.ps1 v2`n", $utf8)
& git -C $rtSeed add -A
& git -C $rtSeed @gitT commit -q -m two --no-verify
& git -C $rtSeed push -q origin main 2>$null
$sha2 = "$(& git -C $rtSeed rev-parse HEAD)".Trim()
# A mid-run target folder, as a running dev-mail build (a seat holding the heavy-job mutex) keeps it.
$rtTarget = Join-Path $tmp 'rt-trusted-src\target'
New-Item -ItemType Directory -Force -Path $rtTarget | Out-Null
[IO.File]::WriteAllText((Join-Path $rtTarget 'warm.bin'), 'warm', $utf8)
# The checkout is behind origin/main: refused, nothing changed.
$fpBefore = Get-TreeFingerprint $rtDest
$r = Invoke-Refresh -NoSync
& git -C $rtClone fetch -q origin 2>$null
Check ($r.Code -eq 1 -and $r.Out -match 'differs from origin/main' -and (Get-TreeFingerprint $rtDest) -ceq $fpBefore) "a checkout whose scripts/fleet differs from origin/main is refused with nothing changed (got $($r.Code): $($r.Out))"
# A local branch named origin/main, pointing at the first commit, must not feed the copy (git resolves heads before remotes).
& git -C $rtClone branch origin/main $sha1 2>$null
$r = Invoke-Refresh
& git -C $rtClone branch -D origin/main 2>$null | Out-Null
Check ($r.Code -eq 0 -and $r.Out -match "trusted copy at $sha2" -and $r.Out -notmatch $sha1) "a planted local branch origin/main does not feed the copy: the remote ref's commit does (got $($r.Out))"
# The oracle: git archive of origin/main extracted by the test itself, compared byte for byte.
$oracle = Join-Path $tmp 'rt-oracle'
New-Item -ItemType Directory -Force -Path $oracle | Out-Null
$oz = Join-Path $tmp 'rt-oracle.zip'
& git -C $rtClone archive --format=zip -o $oz origin/main scripts/fleet docs/dev-mail.md
Expand-Archive -LiteralPath $oz -DestinationPath $oracle -Force
$same = $true
foreach ($f in Get-ChildItem -LiteralPath $oracle -Recurse -File) {
    $rel = $f.FullName.Substring($oracle.Length + 1)
    $mine = Join-Path $rtDest $rel
    if (-not (Test-Path -LiteralPath $mine) -or ((Get-FileHash $mine).Hash -ne (Get-FileHash $f.FullName).Hash)) { $same = $false; Write-Host "  differs: $rel" }
}
Check $same 'every file git archive of origin/main holds is in the copy with the same bytes'
# And the other way: the copy holds nothing the archive doesn't (the marker .trusted-copy aside).
$extra = @(foreach ($f in Get-ChildItem -LiteralPath $rtDest -Recurse -File -Force) {
    $rel = $f.FullName.Substring($rtDest.Length + 1)
    if ($rel -ne 'scripts\fleet\.trusted-copy' -and -not (Test-Path -LiteralPath (Join-Path $oracle $rel))) { $rel }
})
Check ($extra.Count -eq 0) "the copy holds nothing git archive doesn't (extra: $($extra -join ', '))"
Check (-not (Test-Path -LiteralPath (Join-Path $rtDest 'scripts\fleet\old-script.ps1'))) 'a file deleted at origin/main is gone from the copy'
Check (Test-Path -LiteralPath (Join-Path $rtDest 'scripts\fleet\new-script.ps1')) 'a file new at origin/main appears in the copy'
Check ((Get-Content -Raw (Join-Path $rtTarget 'warm.bin')) -eq 'warm') 'the source tree''s target folder is left alone'
$stamp = (Get-Item (Join-Path $rtDest 'scripts\fleet\.trusted-copy')).LastWriteTimeUtc
$fp = Get-TreeFingerprint $rtDest
$r = Invoke-Refresh
Check ($r.Code -eq 0 -and $r.Out -match "trusted copy at $sha2" -and (Get-TreeFingerprint $rtDest) -ceq $fp -and (Get-Item (Join-Path $rtDest 'scripts\fleet\.trusted-copy')).LastWriteTimeUtc -eq $stamp) 'a third run at the same commit is a no-op'
Check (@(Get-ChildItem -LiteralPath $tmp | Where-Object { $_.Name -match '^rt-trusted(-src)?\.(new|old)' }).Count -eq 0) 'no staging or old folder is left behind'
# Refusals: exit 1, with a reason, and nothing changes.
foreach ($combo in @(@('-DryRun'), @('-Unattended'), @('-Restart', 'dev1'), @('-Seats', 'lead'), @('-Restart', 'dev1', '-Confirm'))) {
    $r = Invoke-Refresh $combo
    Check ($r.Code -eq 1 -and $r.Out -match '-RefreshTrusted runs alone') "-RefreshTrusted $($combo -join ' ') is refused with exit 1 (got $($r.Code): $($r.Out))"
}
Check ((Get-TreeFingerprint $rtDest) -ceq $fp) 'the refused combinations changed nothing'
Check ((Invoke-RefreshTrusted $rtClone $rtDest 'origin/some-branch' $false 6>$null) -eq 1) 'a ref that is not origin/main is refused'
Check ((Get-TreeFingerprint $rtDest) -ceq $fp) 'the refused ref changed nothing'
# origin can't be fetched: reported, old copy kept.
$rtMainUrl = Join-Path $tmp 'rt-nowhere.git'
$r = Invoke-Refresh
Check ($r.Code -eq 1 -and $r.Out -match 'of main from .* failed' -and (Get-TreeFingerprint $rtDest) -ceq $fp) "an unreachable main URL is reported and the old copy stays (got $($r.Code): $($r.Out))"
$rtMainUrl = $rtBare
# A seat mid-call: a file in the old copy is open, so the folder can't be renamed. The old copy stays whole.
[IO.File]::WriteAllText((Join-Path $rtSeed 'scripts\fleet\ready.ps1'), "# ready.ps1 v3`n", $utf8)
& git -C $rtSeed add -A
& git -C $rtSeed @gitT commit -q -m three --no-verify
& git -C $rtSeed push -q origin main 2>$null
$held = [IO.File]::Open((Join-Path $rtDest 'scripts\fleet\heavy.ps1'), 'Open', 'Read', 'Read')
try { $r = Invoke-Refresh } finally { $held.Dispose() }
Check ($r.Code -eq 1 -and $r.Out -match 'old copy is kept') "an open file in the old copy: reported, exit 1 (got $($r.Code): $($r.Out))"
Check ((Get-TreeFingerprint $rtDest) -ceq $fp -and (Test-Path -LiteralPath (Join-Path $rtDest 'scripts\fleet\heavy.ps1'))) 'with a file open the old copy is whole, no moment without it'
Check (@(Get-ChildItem -LiteralPath $tmp | Where-Object { $_.Name -match '^rt-trusted\.(new|old)' }).Count -eq 0) 'the failed swap left no staging folder'
$r = Invoke-Refresh
Check ($r.Code -eq 0 -and (Get-Content -Raw (Join-Path $rtDest 'scripts\fleet\ready.ps1')).Trim() -eq '# ready.ps1 v3') 'once the file is closed the next run swaps in the new copy'
# A dev-mail running from the source tree: its swap fails, and the message says to stop dev-mail.
[IO.File]::WriteAllText((Join-Path $rtSeed 'core\Cargo.toml'), "[workspace]`n# v4`n", $utf8)
& git -C $rtSeed add -A
& git -C $rtSeed @gitT commit -q -m four --no-verify
& git -C $rtSeed push -q origin main 2>$null
$heldSrc = [IO.File]::Open((Join-Path $tmp 'rt-trusted-src\tree\core\Cargo.toml'), 'Open', 'Read', 'Read')
try { $r = Invoke-Refresh } finally { $heldSrc.Dispose() }
Check ($r.Code -eq 1 -and $r.Out -match 'dev-mail stop') "a tree held open (dev-mail running) is reported with how to go on (got $($r.Code): $($r.Out))"
$r = Invoke-Refresh
Check ($r.Code -eq 0) 'with dev-mail stopped the next run refreshes the source tree'
# --- #3258: a changed seat-permissions.json is refused before anything is copied, a changed guard is copied and named ---------------------
function Push-RtSeed([string] $Message) {
    & git -C $rtSeed add -A
    & git -C $rtSeed @gitT commit -q -m $Message --no-verify
    & git -C $rtSeed push -q origin main 2>$null
    return "$(& git -C $rtSeed rev-parse HEAD)".Trim()
}
$rtMarker = Join-Path $rtDest 'scripts\fleet\.trusted-copy'
$rtSrcMarker = Join-Path $tmp 'rt-trusted-src\tree\.trusted-src'
$rtPerm = Join-Path $rtSeed 'scripts\fleet\seat-permissions.json'
$permText = [IO.File]::ReadAllText($rtPerm)
function Test-RtRefused([string] $What) {
    $old = (Get-Content -Raw -LiteralPath $rtMarker).Trim()
    $fp = Get-TreeFingerprint $rtDest
    $r = Invoke-Refresh
    Check ($r.Code -eq 1 -and $r.Out.Contains('start-fleet: seat-permissions.json changed since the trusted copy was made') -and $r.Out -match '-Restart <seat> -Confirm') "${What}: refused with exit 1, and the file is named (got $($r.Code): $($r.Out))"
    Check ((Get-TreeFingerprint $rtDest) -ceq $fp -and (Get-Content -Raw -LiteralPath $rtMarker).Trim() -ceq $old -and (Get-Content -Raw -LiteralPath $rtSrcMarker).Trim() -ceq $old) "${What}: the copy, its commit and the source tree are untouched"
}
[IO.File]::WriteAllText($rtPerm, "# changed`n", $utf8)
$null = Push-RtSeed 'change seat-permissions'
Test-RtRefused 'a changed seat-permissions.json'
# The next merge puts it back: the two commits are the same for it, so nothing is refused.
[IO.File]::WriteAllText($rtPerm, $permText, $utf8)
$want = Push-RtSeed 'put seat-permissions back'
$r = Invoke-Refresh
Check ($r.Code -eq 0 -and $r.Out -notmatch 'guard changed' -and (Get-Content -Raw -LiteralPath $rtMarker).Trim() -ceq $want) "seat-permissions.json changed and put back since the copy: refreshed (got $($r.Code): $($r.Out))"
# Renamed away: listed under its old name.
Move-Item -LiteralPath $rtPerm -Destination (Join-Path $rtSeed 'scripts\fleet\other.json')
$null = Push-RtSeed 'rename seat-permissions'
Test-RtRefused 'a renamed seat-permissions.json'
Move-Item -LiteralPath (Join-Path $rtSeed 'scripts\fleet\other.json') -Destination $rtPerm
$null = Push-RtSeed 'put seat-permissions back again'
# The guards run from the copy at every call, so a guard-only change is refreshed, and each changed guard is named.
foreach ($names in @(, @('heavy-guard.ps1')) + @(, @('close-guard.ps1')) + @(, @('heavy-guard.ps1', 'close-guard.ps1'))) {
    foreach ($n in $names) { [IO.File]::WriteAllText((Join-Path $rtSeed "scripts\fleet\$n"), "# $n for $($names.Count) $($names[0])`n", $utf8) }
    $want = Push-RtSeed "change $names"
    $r = Invoke-Refresh
    $copied = @($names | Where-Object { (Get-Content -Raw -LiteralPath (Join-Path $rtDest "scripts\fleet\$_")).Trim() -ceq "# $_ for $($names.Count) $($names[0])" })
    Check ($r.Code -eq 0 -and $copied.Count -eq $names.Count -and (Get-Content -Raw -LiteralPath $rtMarker).Trim() -ceq $want) "changed $($names -join ' and '): refreshed (got $($r.Code): $($r.Out))"
    Check ($r.Out.Contains("start-fleet: guard changed: $($names -join ', ').")) "changed $($names -join ' and '): named, and no other guard (got $($r.Out))"
}
# A guard and the permission list in one merge: refused.
[IO.File]::WriteAllText((Join-Path $rtSeed 'scripts\fleet\heavy-guard.ps1'), "# heavy-guard.ps1 v2`n", $utf8)
[IO.File]::WriteAllText($rtPerm, "# seat-permissions.json v2`n", $utf8)
$want = Push-RtSeed 'both v2'
$old = (Get-Content -Raw -LiteralPath $rtMarker).Trim()
Test-RtRefused 'a guard and seat-permissions.json changed together'
# From here main holds a changed permission list, so each case below would be refused if the copy's commit were compared.
foreach ($case in @(
        @('no .trusted-copy', $null),
        @('a .trusted-copy that holds no hash', '--output=x'),
        @('an old commit git does not know', ('0123456789' * 4)))) {
    # The copy's own list is an older one, as when main changed it since.
    $rtCopyPerm = Join-Path $rtDest 'scripts\fleet\seat-permissions.json'
    Set-ItemProperty -LiteralPath $rtCopyPerm -Name IsReadOnly -Value $false
    [IO.File]::WriteAllText($rtCopyPerm, "# old list`n", $utf8)
    Set-ItemProperty -LiteralPath $rtMarker -Name IsReadOnly -Value $false   # the copy's files are read-only
    if ($null -eq $case[1]) { Remove-Item -LiteralPath $rtMarker } else { [IO.File]::WriteAllText($rtMarker, "$($case[1])`n", $utf8) }
    $r = Invoke-Refresh
    Check ($r.Code -eq 0 -and (Get-Content -Raw -LiteralPath $rtMarker).Trim() -ceq $want) "$($case[0]): refreshed (got $($r.Code): $($r.Out))"
    Check ($r.Out -match "whether seat-permissions.json changed isn't known") "$($case[0]): the run says it can't tell"
    Check ($r.Out -match 'seat-permissions.json in the trusted copy differed from origin/main''s and was replaced' -and [IO.File]::ReadAllText($rtCopyPerm).Trim() -ceq '# seat-permissions.json v2') "$($case[0]): the replaced list is reported (got $($r.Out))"
}
# The copy's commit is main's, but its list was edited: put back, and reported.
Set-ItemProperty -LiteralPath $rtCopyPerm -Name IsReadOnly -Value $false
[IO.File]::WriteAllText($rtCopyPerm, "# edited`n", $utf8)
$r = Invoke-Refresh
Check ($r.Code -eq 0 -and $r.Out -match 'seat-permissions.json in the trusted copy differed' -and [IO.File]::ReadAllText($rtCopyPerm).Trim() -ceq '# seat-permissions.json v2') "an edited list in the copy: replaced and reported (got $($r.Code): $($r.Out))"
$r = Invoke-Refresh
Check ($r.Code -eq 0 -and $r.Out -notmatch 'differed|guard changed|isn''t known') "nothing changed: no line about it (got $($r.Out))"
# A start and -Restart refresh through Update-TrustedFleet, which refuses nothing, and compare the files around it.
$null = Update-TrustedFleet $rtClone $rtDest $old 6>$null
$rtBefore = Get-CopyHashes $rtDest
$got = Update-TrustedFleet $rtClone $rtDest $want 6>$null
Check ("$got" -ceq $want -and (Get-Content -Raw (Join-Path $rtDest 'scripts\fleet\heavy-guard.ps1')).Trim() -eq '# heavy-guard.ps1 v2') 'the refresh of a start or a restart takes a changed guard'
Check ((@(Get-CopyReplaced $rtBefore $rtDest) -join ' ') -ceq 'seat-permissions.json heavy-guard.ps1') "the files a start or a restart replaced (got $(@(Get-CopyReplaced $rtBefore $rtDest) -join ' '))"
Check (@(Get-CopyReplaced @{} $rtDest).Count -eq 0) 'the first copy ever made replaces nothing'
$srcSf3258 = (Get-Content -Raw -LiteralPath $rtScript) -replace "`r`n", "`n"
Check ($srcSf3258 -match '(?s)\n\$copyBefore = Get-CopyHashes \$trustedRoot\ntry \{\n    \$trustedSha = Update-TrustedFleet .{0,500}if \(@\(Get-CopyReplaced \$copyBefore \$trustedRoot\) -contains \$permissionFile\) \{\n        \$oldLines = Get-OldPermissionsLine \$Seats ') 'every start and restart compares the files around the refresh and prints the line right after it'
# The line names every running seat, and says which one is being restarted.
$fxProcs = @('dev1', 'review', 'qa', 'lead' | ForEach-Object { [pscustomobject]@{ ProcessId = 1; ParentProcessId = 1; WorkingSetSize = 1; CommandLine = "claude.exe --agent x -n mailbot.$_ --model y" } })
Check ((Get-OldPermissionsLine @('dev1') $fxProcs) -match 'until its own restart\. Running now: mailbot\.dev1 \(being restarted\), mailbot\.lead, mailbot\.qa, mailbot\.review\.$') "a restart: the line names the running seats (got $(Get-OldPermissionsLine @('dev1') $fxProcs))"
Check ((Get-OldPermissionsLine @('spec', 'docs') $fxProcs) -match 'Running now: mailbot\.dev1, mailbot\.lead, mailbot\.qa, mailbot\.review\.$') 'a start of other seats: the line names the running ones only'
Check ($null -eq (Get-OldPermissionsLine @('dev1') @())) 'no seat running: no line'
Check ((Get-OldPermissionsLine @('dev1') $null) -match "Running now: not known, the process list can't be read\.$") 'a process list that can''t be read: the line still prints, without names'
# The unattended restart's last line: the literal text of the issue.
Check ((Get-NoLiveChannelLine 'dev1') -ceq "mailbot.dev1 has no live channel: dev_wake and pause/resume won't reach it; restart with -Confirm when the maintainer is back.") 'the no-live-channel line is the issue''s text with the seat''s name'
Check (([regex]::Matches($srcSf3258, '\(Get-NoLiveChannelLine ')).Count -eq 1 -and $srcSf3258.TrimEnd().EndsWith("if (`$isUnattended) { Write-Host (Get-NoLiveChannelLine `$Restart) -ForegroundColor Yellow }`nif (`$bad -gt 0) { exit 3 }")) 'the line is printed once, only unattended, last, and before the exit of a bad result'

# --- #2774: on an unattended start no seat holds an ask entry; the shared asks are denies with a guard reason -----------
$allSeats = @('lead', 'dev1', 'dev2', 'dev3', 'review', 'qa', 'docs', 'spec', 'coach', 'windows', 'doctor') + @($roles.Keys) + @((Get-Content -Raw $listFile | ConvertFrom-Json).seats.PSObject.Properties.Name)
foreach ($seat in ($allSeats | Select-Object -Unique)) {
    $isDev = $seat -in 'dev1', 'dev2', 'dev3'
    $a = [pscustomobject]@{}; Add-SeatPermissions $a $listFile $seat $un770
    $u = [pscustomobject]@{}; Add-SeatPermissions $u $listFile $seat $un770 $true
    Check (@($u.permissions.ask | Where-Object { $null -ne $_ }).Count -eq 0) "${seat} unattended: no ask entry at all"
    foreach ($pat in 'Bash(git push --force-with-lease*)', 'PowerShell(git push --force-with-lease*)', 'Bash(git push * --force-with-lease*)') {
        if ($isDev) {
            Check (@($u.permissions.allow) -ccontains $pat -and @($u.permissions.deny) -cnotcontains $pat) "${seat} unattended: '$pat' is allowed (a dev rebases and lease-pushes its own branch)"
        } else {
            Check (@($u.permissions.deny) -ccontains $pat -and @($u.permissions.allow) -cnotcontains $pat) "${seat} unattended: '$pat' is a deny"
        }
    }
    foreach ($pat in 'Bash(gh workflow run *)', 'PowerShell(gh workflow run *)', "Bash(lychee --offline --config $un770/lychee.toml -*)", "PowerShell(lychee --offline --config $un770/lychee.toml * -*)") {
        Check (@($u.permissions.deny) -ccontains $pat) "${seat} unattended: '$pat' is a deny"
    }
    Check (@($u.permissions.deny) -ccontains 'Bash(git push --force *)') "${seat} unattended: the plain force-push deny stays"
    Check (@($a.permissions.ask) -ccontains 'Bash(gh workflow run *)' -and @($a.permissions.deny) -cnotcontains 'Bash(gh workflow run *)') "${seat} attended: the shared asks are still asks"
    # A deny the source settings hold on purpose survives an attended start (#2780 review).
    $own = [pscustomobject]@{ permissions = [pscustomobject]@{ deny = @('Bash(gh workflow run *)') } }
    Add-SeatPermissions $own $listFile $seat $un770
    Check (@($own.permissions.deny) -ccontains 'Bash(gh workflow run *)') "${seat} attended: an existing deny of gh workflow run survives"
}
$why774 = @(
    @('git push origin HEAD --force-with-lease=branch:sha', 'never force-pushes'),
    @('git push --force-with-lease', 'never force-pushes'),
    @("git -C . push origin HEAD --force-with-lease", 'never force-pushes'),
    @('gh workflow run ci.yml --ref x', 'record-goldens'),
    @("lychee --offline --config $t/lychee.toml --verbose docs", 'without extra flags'),
    @("lychee --verbose --offline --config $t/lychee.toml docs", 'without extra flags')
)
foreach ($seat in 'dev1', 'review', 'lead', 'qa', 'docs') {
    foreach ($c in $why774) {
        $r = Invoke-UnattendedGuard $seat $c[0]
        $leaseForDev = $seat -eq 'dev1' -and $c[0] -match 'push'
        if ($leaseForDev) { Check ($r.Code -eq 0) "unattended dev1: '$($c[0])' passes the guard (a dev may lease-push)"; continue }
        Check ($r.Code -eq 2 -and $r.Err -match $c[1]) "unattended ${seat}: '$($c[0])' is refused with its reason"
        Check ($r.Err -notmatch 'rebase') "unattended ${seat}: the refusal of '$($c[0])' cites no rebase rule"
    }
    $r = Invoke-UnattendedGuard $seat "lychee --offline --config $t/lychee.toml docs/some-file.md"
    # The guard's own lychee refusal must not fire for the allowed form (review and QA keep their #2621 rules).
    Check ($r.Err -notmatch 'extra flags') "unattended ${seat}: lychee without flags is not refused as extra flags"
    # Quoted text that only mentions a command is not that command.
    foreach ($m in 'git commit -m "never git push --force-with-lease"', 'gh pr comment 5 --body "do not use gh workflow run"', "git commit -m 'gh workflow run and git push --force-with-lease'") {
        $r = Invoke-UnattendedGuard $seat $m
        Check ($r.Err -notmatch '#2774') "unattended ${seat}: a mention in quotes is not refused: $m"
    }
}
$r = Invoke-UnattendedGuard 'dev1' 'gh workflow run ci.yml' ''
Check ($r.Code -eq 0) 'attended dev1: gh workflow run is left to the ask rule'
$r = Invoke-UnattendedGuard 'dev1' 'git push origin HEAD'
Check ($r.Code -eq 0) 'unattended dev1: a plain push passes'

# --- #2809: main comes from the fixed URL, never from the shared ref or config ----------------------------------------
$fxClone = Join-Path $tmp 'fx-clone'
$fxPlantedBare = Join-Path $tmp 'fx-planted.git'
$fxPlantedWork = Join-Path $tmp 'fx-planted-work'
$fxDest = Join-Path $tmp 'fx-trusted'
& git clone -q -b main $rtBare $fxClone 2>$null
& git clone -q -b main $rtBare $fxPlantedWork 2>$null
[IO.File]::WriteAllText((Join-Path $fxPlantedWork 'scripts\fleet\ready.ps1'), "# planted`n", $utf8)
& git -C $fxPlantedWork add -A
& git -C $fxPlantedWork @gitT commit -q -m planted --no-verify
& git init -q --bare $fxPlantedBare 2>$null
& git -C $fxPlantedWork push -q $fxPlantedBare main 2>$null
$fxPlanted = "$(& git -C $fxPlantedWork rev-parse HEAD)".Trim()
$fxReal = "$(& git --git-dir $rtBare rev-parse refs/heads/main)".Trim()
Check ($fxPlanted -ne $fxReal) 'fixture: the planted commit is not main'
& git -C $fxClone fetch -q $fxPlantedBare '+refs/heads/main:refs/heads/planted' 2>$null
$keepUrl2 = $env:MAILCRANE_FLEET_MAIN_URL
$env:MAILCRANE_FLEET_MAIN_URL = $rtBare
function Get-FxRef([string] $Ref) { "$(& git -C $fxClone rev-parse --verify --quiet "$Ref^{commit}" 2>$null)".Trim() }
# origin points at a planted repo and the shared ref holds the planted commit: the fixed URL still wins, and the ref is reset.
& git -C $fxClone remote set-url origin $fxPlantedBare
& git -C $fxClone config remote.origin.fetch '+refs/heads/main:refs/remotes/origin/main'
& git -C $fxClone update-ref refs/remotes/origin/main $fxPlanted
& git -C $fxClone update-ref refs/fleet/main $fxPlanted   # a seat made the private ref too
$got = Sync-FleetMain $fxClone 6>$null
Check ($got -ceq $fxReal) "a planted origin url, ref and refs/fleet/main: Sync-FleetMain returns the fixed URL's main (got '$got')"
Check ((Get-FxRef 'refs/remotes/origin/main') -ceq $fxReal) 'refs/remotes/origin/main is reset to main'
# -RefreshTrusted with the ref planted again builds the copy from the real main.
& git -C $fxClone update-ref refs/remotes/origin/main $fxPlanted
$rc = Invoke-RefreshTrusted $fxClone $fxDest 'origin/main' $true 6>$null
Check ($rc -eq 0 -and (Get-Content -Raw (Join-Path $fxDest 'scripts\fleet\.trusted-copy')).Trim() -ceq $fxReal) '-RefreshTrusted with the ref planted copies the real main'
Check ((Get-Content -Raw (Join-Path $fxDest 'scripts\fleet\ready.ps1')) -notmatch 'planted') 'the trusted copy holds none of the planted files'
# A url.<base>.insteadOf that rewrites the fixed URL: refused, nothing fetched, the ref stays.
& git -C $fxClone update-ref refs/remotes/origin/main $fxPlanted
& git -C $fxClone config "url.$fxPlantedBare.insteadOf" $rtBare
$o = & { $script:g = Sync-FleetMain $fxClone } 6>&1 | ForEach-Object { "$_" }
Check ($null -eq $script:g -and ($o -join ' ') -match 'insteadOf' -and (Get-FxRef 'refs/remotes/origin/main') -ceq $fxPlanted) 'an insteadOf rewrite of the fixed URL is refused and changes nothing'
& git -C $fxClone config --unset-all "url.$fxPlantedBare.insteadOf"
foreach ($k in 'http.proxy', 'core.sshCommand', 'core.gitProxy', 'credential.helper') {
    & git -C $fxClone config $k 'x'
    $o = & { $script:g = Sync-FleetMain $fxClone } 6>&1 | ForEach-Object { "$_" }
    Check ($null -eq $script:g -and ($o -join ' ') -match [regex]::Escape($k)) "a local $k is refused: it could redirect the fetch"
    & git -C $fxClone config --unset-all $k
}
# A force-pushed main (not a descendant of the old one) is taken.
& git -C $rtSeed reset -q --hard HEAD~1 2>$null
[IO.File]::WriteAllText((Join-Path $rtSeed 'scripts\fleet\force.ps1'), "# forced`n", $utf8)
& git -C $rtSeed add -A
& git -C $rtSeed @gitT commit -q -m forced --no-verify
& git -C $rtSeed push -q -f origin main 2>$null
$fxForced = "$(& git -C $rtSeed rev-parse HEAD)".Trim()
$got = Sync-FleetMain $fxClone 6>$null
Check ($got -ceq $fxForced -and (Get-FxRef 'refs/fleet/main') -ceq $fxForced) 'a force-pushed main is taken'
# --- #2888 review: the six ways main could still be redirected or picked by a seat ---------------------------------------
# 1. A replace ref makes git archive read another tree for main's commit.
$fxRepDest = Join-Path $tmp 'fx-trusted-replace'
& git -C $fxClone replace -f $fxForced $fxPlanted 2>$null
$null = try { Update-TrustedFleet $fxClone $fxRepDest $fxForced 6>$null } catch { "$_" }
$fxRepReady = Join-Path $fxRepDest 'scripts\fleet\ready.ps1'
Check ((Test-Path -LiteralPath $fxRepReady) -and (Get-Content -Raw -LiteralPath $fxRepReady) -notmatch 'planted') 'a refs/replace for main''s commit does not change the tree the trusted copy is built from'
& git -C $fxClone replace -d $fxForced 2>$null | Out-Null
Remove-Item Env:GIT_NO_REPLACE_OBJECTS -ErrorAction SilentlyContinue
$null = Get-TrustedGitExe $fxClone
Check ($env:GIT_NO_REPLACE_OBJECTS -ceq '1') 'the trusted source tree reads the real objects too (GIT_NO_REPLACE_OBJECTS)'
# 2. The worktree's own config file: --local doesn't read it.
& git -C $fxClone config extensions.worktreeConfig true
& git -C $fxClone config --worktree url.$fxPlantedBare.insteadOf $rtBare 2>$null
$o = & { $script:g = Sync-FleetMain $fxClone } 6>&1 | ForEach-Object { "$_" }
Check ($null -eq $script:g -and ($o -join ' ') -match 'insteadOf') 'an insteadOf in .git/config.worktree is refused too'
& git -C $fxClone config --worktree --unset-all url.$fxPlantedBare.insteadOf 2>$null
& git -C $fxClone config --unset-all extensions.worktreeConfig
# 3. A remote named after the fixed URL is looked up before the URL.
& git -C $fxClone config "remote.$rtBare.url" $fxPlantedBare
$o = & { $script:g = Sync-FleetMain $fxClone } 6>&1 | ForEach-Object { "$_" }
Check ($null -eq $script:g -and ($o -join ' ') -match 'remote\.') 'a remote named after the fixed URL is refused'
& git -C $fxClone config --remove-section "remote.$rtBare" 2>$null
# The exemption is for origin as git spells it: a subsection keeps its case, so remote.Origin is another remote (#2903 review).
& git -C $fxClone config remote.Origin.url $fxPlantedBare
$o = & { $script:g = Sync-FleetMain $fxClone } 6>&1 | ForEach-Object { "$_" }
Check ($null -eq $script:g -and ($o -join ' ') -cmatch 'remote\.Origin\.url') 'a remote.Origin.* key is refused: only remote.origin.* is exempt, case-sensitively'
& git -C $fxClone config --remove-section remote.Origin 2>$null
# A git config read that fails (exit above 1; an old git refuses --show-scope with 129) stops the fetch instead of
# passing the scan with nothing found (#2903 review: behaviour, not the source).
$fxRealGit = (Get-Command git -CommandType Application | Select-Object -First 1).Source
function git { if ($args -contains '--show-scope') { $global:LASTEXITCODE = 129; return }; & $fxRealGit @args }
try {
    $o = & { $script:g = Sync-FleetMain $fxClone } 6>&1 | ForEach-Object { "$_" }
} finally { Remove-Item Function:git }
Check ($null -eq $script:g -and ($o -join ' ') -match 'could not be read') 'a git config read that fails (exit above 1) stops the fetch instead of passing the scan'
& git -C $fxClone config remote.origin.uploadpack 'planted-program'
$got = Sync-FleetMain $fxClone 6>$null
Check ($got -ceq $fxForced) 'remote.origin.* keys alone are not refused (git never looks origin up by the URL)'
& git -C $fxClone config --unset-all remote.origin.uploadpack
# 4. MAILCRANE_FLEET_MAIN_URL set persistently (setx) is ignored; one set for the process is announced.
$fxRealGet = ${function:Get-PersistedEnvironmentVariable}
foreach ($scope in 'User', 'Machine') {
    $fxScope = $scope
    function Get-PersistedEnvironmentVariable([string] $Name, [string] $Scope) { if ($Scope -eq $fxScope) { 'https://example.invalid/planted.git' } else { $null } }
    $o = & { $script:u = Get-FleetMainUrl } 6>&1 | ForEach-Object { "$_" }
    Check ($script:u -ceq 'https://github.com/mailcrane/mailcrane.git' -and ($o -join ' ') -match $scope) "a MAILCRANE_FLEET_MAIN_URL also set in the $scope environment is ignored, with a warning"
}
function Get-PersistedEnvironmentVariable([string] $Name, [string] $Scope) { return $null }
$o = & { $script:u = Get-FleetMainUrl } 6>&1 | ForEach-Object { "$_" }
Check ($script:u -ceq $rtBare -and ($o -join ' ') -match 'MAILCRANE_FLEET_MAIN_URL') 'a process-only MAILCRANE_FLEET_MAIN_URL is used and announced every time'
Set-Item Function:Get-PersistedEnvironmentVariable $fxRealGet
# 5. A pushed branch whose name ends in refs/heads/main sorts before the real one.
& git -C $fxPlantedWork push -q $rtBare "${fxPlanted}:refs/heads/a/refs/heads/main" 2>$null
$got = Sync-FleetMain $fxClone 6>$null
Check ($got -ceq $fxForced) 'a branch a/refs/heads/main does not stand in for main'
& git --git-dir $rtBare update-ref -d refs/heads/a/refs/heads/main
$sfAll = Get-Content -Raw -LiteralPath (Join-Path $PSScriptRoot 'start-fleet.ps1')
# 6. Nothing reads the shared ref after the sync: the worktree and the branch-settings check get the commit.
Check ($sfAll -notmatch 'worktree add --detach \$wt refs/remotes/origin/main' -and $sfAll -match 'worktree add --detach \$wt \$mainSha') 'the worktree is made from the synced commit, not the shared ref'
Check ($sfAll -notmatch "Invoke-BranchSettingsCheck \`$wt 'origin/main'" -and $sfAll -match 'Invoke-BranchSettingsCheck \$wt \$mainSha \$localSource') 'the branch-settings check gets the synced commit, not origin/main'
# Offline: reported, the ref and the private ref stay.
$env:MAILCRANE_FLEET_MAIN_URL = Join-Path $tmp 'fx-nowhere.git'
$o = & { $script:g = Sync-FleetMain $fxClone } 6>&1 | ForEach-Object { "$_" }
Check ($null -eq $script:g -and ($o -join ' ') -match 'failed' -and (Get-FxRef 'refs/remotes/origin/main') -ceq $fxForced) 'an unreachable URL is reported and nothing moves'
# A URL with a user or password is refused before any fetch.
$env:MAILCRANE_FLEET_MAIN_URL = 'https://user:secret@example.invalid/mailcrane.git'
$o = & { $script:g = Sync-FleetMain $fxClone } 6>&1 | ForEach-Object { "$_" }
Check ($null -eq $script:g -and ($o -join ' ') -match 'user or password' -and ($o -join ' ') -notmatch 'secret') 'a URL with credentials is refused and never printed'
$env:MAILCRANE_FLEET_MAIN_URL = $keepUrl2
$envUrlKept = $env:MAILCRANE_FLEET_MAIN_URL; Remove-Item Env:MAILCRANE_FLEET_MAIN_URL -ErrorAction SilentlyContinue
Check ((Get-FleetMainUrl) -ceq 'https://github.com/mailcrane/mailcrane.git') 'without an override the fixed URL is the GitHub repository'
if ($envUrlKept) { $env:MAILCRANE_FLEET_MAIN_URL = $envUrlKept }
# The start path and -RefreshTrusted use it, and nothing in start-fleet.ps1 fetches from origin any more.
$sfAll = Get-Content -Raw -LiteralPath (Join-Path $PSScriptRoot 'start-fleet.ps1')
Check ($sfAll -match '\$mainSha = Sync-FleetMain \$root' -and $sfAll -match 'Update-TrustedFleet \$root \$trustedRoot \$mainSha' -and $sfAll -match 'Update-TrustedSource \$root \$trustedSrc \$mainSha') 'the start and restart path resolves main with Sync-FleetMain and copies that commit'
Check ($sfAll -notmatch 'fetch (--quiet )?origin|fetch origin') 'start-fleet.ps1 no longer fetches through remote.origin.*'
# The seats' allow lists let none of these move a ref, the config or the remote (so the planted ref and url can't be made).
$fxCmds = 'git update-ref refs/remotes/origin/main HEAD', 'git update-ref -d refs/fleet/main', 'git config remote.origin.url https://x/y.git', 'git config --global url.x.insteadOf y', 'git remote set-url origin https://x/y.git', 'git remote add x https://x/y.git', 'git fetch origin main:refs/remotes/origin/main', 'git fetch origin +refs/heads/x:refs/remotes/origin/main', 'git fetch https://x/y.git main', 'git fetch https://x/y.git +refs/heads/main:refs/fleet/main', 'git symbolic-ref HEAD refs/heads/x', 'git branch -f main HEAD', 'git branch -f origin/main HEAD', 'git tag x HEAD', 'git tag -f x HEAD'
$fxAllow = @($lists.allow) + @($lists.seats.review.allow) + @($lists.seats.qa.allow)
foreach ($c in $fxCmds) {
    $hit = @($fxAllow | Where-Object { Test-Rule $_ $c })
    Check ($hit.Count -eq 0) "no allow line matches: $c$(if ($hit.Count) { ' (' + ($hit -join ', ') + ')' })"
}
foreach ($c in 'git fetch', 'git fetch origin', 'git fetch origin main') { Check (@($fxAllow | Where-Object { Test-Rule $_ $c }).Count -gt 0) "the plain fetch stays allowed: $c" }

# #3189: with sccache gone, a seat's window exports no wrapper and clears an inherited one that names a missing
# program; with it installed, the shared cache as before. Decided at launch, -Restart included.
$wrapSaved = @{}
foreach ($n in 'RUSTC_WRAPPER', 'CARGO_BUILD_RUSTC_WRAPPER') { $wrapSaved[$n] = [Environment]::GetEnvironmentVariable($n) }
try {
    $wrapBin = Join-Path $tmp 'wrapper-bin'
    New-Item -ItemType Directory -Force -Path $wrapBin | Out-Null
    $presentWrapper = Join-Path $wrapBin 'ccache.exe'
    [IO.File]::WriteAllText($presentWrapper, 'x', $utf8)
    $env:RUSTC_WRAPPER = 'C:\nowhere-3189\sccache.exe'; $env:CARGO_BUILD_RUSTC_WRAPPER = $presentWrapper
    $ct = Get-SeatCacheText $false 'C:\cache'
    Check ($ct -notmatch "RUSTC_WRAPPER = 'sccache'" -and $ct -match [regex]::Escape("-LiteralPath 'Env:\RUSTC_WRAPPER'") -and $ct -notmatch 'CARGO_BUILD_RUSTC_WRAPPER') "no sccache: the missing RUSTC_WRAPPER is cleared, the installed CARGO_BUILD_RUSTC_WRAPPER kept (got '$ct')"
    $env:RUSTC_WRAPPER = 'sccache-3189-not-installed'; Remove-Item Env:CARGO_BUILD_RUSTC_WRAPPER
    $ct = Get-SeatCacheText $false 'C:\cache'
    Check ($ct -match [regex]::Escape("'Env:\RUSTC_WRAPPER'") -and $ct -notmatch "= 'sccache") "no sccache, a bare name that isn't installed: cleared, nothing exported (got '$ct')"
    # The cleared line run as the window runs it: the variable is gone in that window.
    $seen = & powershell.exe -NoProfile -EncodedCommand ([Convert]::ToBase64String([Text.Encoding]::Unicode.GetBytes("$ct; '[' + `$env:RUSTC_WRAPPER + ']'")))
    Check ("$seen".Trim() -eq '[]') "the window's line clears the inherited wrapper (got '$seen')"
    Remove-Item Env:RUSTC_WRAPPER
    Check ((Get-SeatCacheText $false 'C:\cache') -eq '') 'no sccache and no wrapper: no cache line'
    $env:RUSTC_WRAPPER = 'sccache-3189-not-installed'
    Check ((Get-SeatCacheText $true "C:\it's\cache") -eq "`$env:RUSTC_WRAPPER = 'sccache'; `$env:SCCACHE_DIR = 'C:\it''s\cache'; `$env:SCCACHE_CACHE_SIZE = '8G'") 'sccache installed: the shared cache as before'
    Check ($sfSrc -match [regex]::Escape('$cacheText = Get-SeatCacheText $useSccache $sccacheDir') -and $sfSrc -match [regex]::Escape('$dryCache = Get-SeatCacheText $useSccache $sccacheDir')) 'the launch and the dry run (-Restart -DryRun too) both take the cache line from Get-SeatCacheText'
    $odd = 'a' + [char]27 + '[31m' + [char]0x202E + 'b' + [char]0x200B + 'c' + [char]0x2028 + 'd'
    Check ((ConvertTo-PrintableWrapper $odd) -eq 'a?[31m?b?c?d') "a printed wrapper value has no control, bidi, zero-width or line separator characters (got '$(ConvertTo-PrintableWrapper $odd)')"
    Check (($sfSrc -split [regex]::Escape("RUSTC_WRAPPER = 'sccache'")).Count -eq 2) "start-fleet.ps1 exports RUSTC_WRAPPER = 'sccache' in one place only"
} finally {
    foreach ($n in $wrapSaved.Keys) { if ($null -eq $wrapSaved[$n]) { Remove-Item "Env:\$n" -ErrorAction SilentlyContinue } else { Set-Item "Env:\$n" $wrapSaved[$n] } }
}

Remove-Item -Recurse -Force $tmp -ErrorAction SilentlyContinue
if ($failed -gt 0) { Write-Host "$failed check(s) failed"; exit 1 }
Write-Host 'all checks passed'
exit 0
