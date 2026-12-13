<#
.SYNOPSIS
Tests board-sync.yml's triggers (#1203): it runs on the PR and issue state changes the board shows, in one
queued concurrency group, with the cron kept as the backstop.

.DESCRIPTION
Reads .github/workflows/board-sync.yml as text (no YAML module on the runners' pwsh) and checks:
- pull_request_target with exactly closed, reopened, ready_for_review and converted_to_draft, and issues
  with exactly closed and reopened: no opened, edited, labeled or synchronize, which made about 130 runs an
  hour before #1031;
- the cron and workflow_dispatch are still there;
- two concurrency groups (event runs, and the cron or dispatch), never keyed by a number, with
  cancel-in-progress false: GitHub keeps one run going and one queued, so a burst makes at most two runs;
- an event run reconciles the whole board (no BOARD_SYNC_ITEM), since a replaced queued run would drop
  its item, and passes a smaller -MaxWrites;
- the PR's code is never checked out (main only) and no event field reaches a `run:` line.

.EXAMPLE
scripts/fleet/board-sync-triggers.test.ps1
Prints "ok" and exits 0, or the failed checks and exits 1.
#>
$ErrorActionPreference = 'Stop'
$failed = 0
function Check([bool] $Ok, [string] $What) {
    if (-not $Ok) { Write-Host "FAIL: $What" -ForegroundColor Red; $script:failed++ }
}

$yaml = [IO.File]::ReadAllText((Join-Path $PSScriptRoot '..\..\.github\workflows\board-sync.yml')) -replace "`r", ''
# Comments dropped, so prose about old triggers can't satisfy a check.
$code = ($yaml -split "`n" | ForEach-Object { $_ -replace '(^|\s)#.*$', '' }) -join "`n"

function Get-Types([string] $Event) {
    if ($code -notmatch "(?m)^  ${Event}:\s*\n\s+types:\s*\[([^\]]*)\]") { return $null }
    return @($Matches[1] -split ',' | ForEach-Object { $_.Trim() } | Where-Object { $_ } | Sort-Object)
}

$prTypes = Get-Types 'pull_request_target'
Check ($null -ne $prTypes -and ($prTypes -join ',') -eq 'closed,converted_to_draft,ready_for_review,reopened') "pull_request_target types are closed, reopened, ready_for_review, converted_to_draft (got $($prTypes -join ','))"
$issueTypes = Get-Types 'issues'
Check ($null -ne $issueTypes -and ($issueTypes -join ',') -eq 'closed,reopened') "issues types are closed, reopened (got $($issueTypes -join ','))"
Check ($code -notmatch '(?m)^  pull_request:') 'no plain pull_request trigger (a fork PR gets no secrets, so it could not sync)'
Check ($code -match '(?m)^  schedule:\s*\n\s+- cron:') 'the cron stays as the backstop'
Check ($code -match '(?m)^  workflow_dispatch:') 'workflow_dispatch stays (schedule-kick, by hand)'

$group = if ($code -match '(?m)^concurrency:\s*\n\s+group:\s*(.+?)\s*\n\s+cancel-in-progress:\s*false\s*$') { $Matches[1] } else { '' }
Check ($group -ne '') 'a concurrency group with cancel-in-progress false'
# Two groups only, by the kind of trigger: events, and the cron or dispatch (whose queued run an event run
# mustn't replace, #1203 review). Never keyed by a number, which would run every event at once.
Check ($group -eq "board-sync-`${{ (github.event_name == 'pull_request_target' || github.event_name == 'issues') && 'events' || 'all' }}") "the group is board-sync-events or board-sync-all (got $group)"
Check ($group -notmatch 'number|github\.event\.') 'the group is not keyed by the PR or issue'

Check ($code -notmatch 'BOARD_SYNC_ITEM') 'no BOARD_SYNC_ITEM: a queued run a newer event replaced would lose its item'
Check ($code -match "-MaxWrites") 'an event run passes its own -MaxWrites'
Check ($code -match '(?m)^\s+ref:\s*main\s*$') 'it checks out main'
Check ($code -notmatch 'github\.event\.pull_request\.head\.(ref|sha)|github\.head_ref') "nothing from the PR's head is checked out or read"
# #1203 review: a fork's PR events start no run, and an event run puts its own item first.
Check ($code -match "github\.event\.pull_request\.head\.repo\.full_name == github\.repository") "a fork's PR events start no run"
Check ($code -match 'BOARD_SYNC_FIRST: \$\{\{ github\.event\.pull_request\.number \|\| github\.event\.issue\.number') 'an event run writes its own PR or issue first'
# Each run: block, up to the next line indented no deeper than its `run:` (a later env: isn't inside it).
$runs = foreach ($m in [regex]::Matches($code, '(?m)^( +)run:.*$')) {
    $rest = $code.Substring($m.Index + $m.Length)
    $end = [regex]::Match($rest, "(?m)^ {0,$($m.Groups[1].Length)}\S")
    $m.Value + $(if ($end.Success) { $rest.Substring(0, $end.Index) } else { $rest })
}
Check (@($runs | Where-Object { $_ -match '\$\{\{\s*github\.event' }).Count -eq 0) 'no github.event field is expanded inside a run: block'

# #1064: the three write switches (-Unstick, -Archive, -Fields) are on in the cron's and the dispatch's runs, where
# the cap is 60 writes, and off in an event run, which stops at 5 and writes its own item. Otherwise the code
# merged behind those switches only ever says what it would do.
$sync = @($runs | Where-Object { $_ -match 'board-sync\.ps1' })
Check ($sync.Count -eq 1) "exactly one run: block starts board-sync.ps1 (got $($sync.Count))"
$syncText = ($sync -join "`n")
foreach ($sw in 'Unstick', 'Archive', 'Fields') {
    Check ($syncText -match ("$sw = " + [regex]::Escape('$true'))) "the scheduled run passes $sw"
}
Check ($syncText -match '\$switches = if \(\$env:GITHUB_EVENT_NAME -in @\(.pull_request_target., .issues.\)\) \{ @\{\} \} else \{ @\{[^}]*Unstick[^}]*\}' -and $syncText -match 'board-sync\.ps1 -MaxWrites \$max @switches') 'an event run passes no switch: they are chosen by the event name and splatted as a hashtable (an array of '-Switch' strings would bind as positional values)'

# The splat has to bind: the real `$switches = ...` line from the workflow runs against a stub with board-sync.ps1's
# parameter shape (no positional binding), once as an event run and once as the cron (the review of #1064 caught an
# array of '-Switch' strings, which binds as positional values and throws).
$line = ($syncText -split "`n" | Where-Object { $_ -match '^\s*\$switches = ' } | Select-Object -First 1)
Check ($null -ne $line) 'the workflow sets $switches on one line'
$stub = Join-Path ([IO.Path]::GetTempPath()) "bs-stub-$([guid]::NewGuid().ToString('N')).ps1"
Set-Content -LiteralPath $stub -Encoding utf8 -Value @'
[CmdletBinding(PositionalBinding = $false)]
param([int] $MaxWrites = 60, [switch] $Unstick, [switch] $Archive, [switch] $Fields)
"U=$Unstick A=$Archive F=$Fields"
'@
try {
    foreach ($case in @(@{ Name = 'schedule'; Want = 'U=True A=True F=True' }, @{ Name = 'issues'; Want = 'U=False A=False F=False' })) {
        $env:GITHUB_EVENT_NAME = $case.Name
        $got = try { & ([scriptblock]::Create("$line`n& '$stub' -MaxWrites 60 @switches")) } catch { "error: $($_.Exception.Message)" }
        Check ("$got" -eq $case.Want) "a $($case.Name) run binds its switches: want '$($case.Want)', got '$got'"
    }
} finally { Remove-Item Env:\GITHUB_EVENT_NAME -ErrorAction SilentlyContinue; Remove-Item -LiteralPath $stub -ErrorAction SilentlyContinue }

if ($failed -gt 0) { exit 1 }
Write-Host 'ok'
exit 0
