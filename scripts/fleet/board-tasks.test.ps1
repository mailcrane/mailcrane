<#
.SYNOPSIS
Tests board-tasks.ps1 (#1205) against a fake bus and a fake `gh`.

.DESCRIPTION
Marked done (with -Apply): a task whose every #n is a merged PR or a closed issue, a PR closed unmerged beside a closed issue, an unowned one, a duplicate
title, an issue number in the branch only, a title with two numbers ("#104 (split from #105)"); the owner gets
one direct message, an unowned task none. Left alone: a task with an open issue or PR among its numbers, one
already done, one with no number. Listed, not touched: a PR closed unmerged with its issue still open. Without
-Apply nothing changes. A second run after -Apply does nothing (no second message). The bus key never appears
in the output.

.EXAMPLE
scripts/fleet/board-tasks.test.ps1
Prints "ok" and exits 0, or the failed checks and exits 1.
#>
$script = Join-Path $PSScriptRoot 'board-tasks.ps1'
$dir = Join-Path ([IO.Path]::GetTempPath()) "board-tasks-test-$PID"
New-Item -ItemType Directory -Force $dir | Out-Null
$failed = 0
function Check([bool] $Ok, [string] $What) {
    if (-not $Ok) { Write-Host "FAIL: $What" -ForegroundColor Red; $script:failed++ }
}

# The fake bus: called with the method, the path and the body as JSON. GET tasks prints tasks.json; a PATCH
# updates it and every write is recorded in changes.txt.
$bus = Join-Path $dir 'bus.ps1'
Set-Content -LiteralPath $bus -Encoding utf8 -Value @'
$method = $args[0]; $path = $args[1]; $body = $args[2]
$d = $env:FAKE_DIR
if ($method -eq 'GET' -and $path -eq 'tasks') { Get-Content -Raw (Join-Path $d 'tasks.json'); exit 0 }
Add-Content -LiteralPath (Join-Path $d 'changes.txt') -Value "$method $path $body"
if ($method -eq 'PATCH') {
    $t = Get-Content -Raw (Join-Path $d 'tasks.json') | ConvertFrom-Json
    foreach ($x in $t.tasks) { if ("tasks/$($x.id)" -eq $path) { $x.status = 'done' } }
    $t | ConvertTo-Json -Depth 6 | Set-Content (Join-Path $d 'tasks.json') -Encoding utf8
}
'{"ok":true}'
'@
# The fake gh answers the one GraphQL call from graphql.json.
$fake = Join-Path $dir 'gh.ps1'
Set-Content -LiteralPath $fake -Encoding utf8 -Value @'
if ($args[0] -eq 'api' -and $args[1] -eq 'graphql') { Get-Content -Raw (Join-Path $env:FAKE_DIR 'graphql.json'); exit 0 }
exit 1
'@
$env:BOARD_TASKS_BUS = $bus
$env:BOARD_TASKS_GH = $fake
$env:FAKE_DIR = $dir
$env:SYNAPSE_KEY_MAILCRANE = 'SECRET-KEY-VALUE-123'

function Task([string] $Id, [string] $Title, [string] $Owner, [string] $Status = 'review', [string] $Branch = '') {
    @{ id = $Id; title = $Title; owner = $(if ($Owner) { $Owner } else { $null }); status = $Status; branch = $(if ($Branch) { $Branch } else { $null }); description = '' }
}
$tasks = @(
    (Task 'task-1' '#100 feat x' 'mailbot.dev1'),
    (Task 'task-2' '#101 + #102 grouped' 'mailbot.dev2'),
    (Task 'task-3' 'issue #103 cleanup' '' 'in-progress'),
    (Task 'task-4' '#104 (split from #105)' 'mailbot.dev3'),
    (Task 'task-5' '#106 retry' 'mailbot.dev1'),
    (Task 'task-6' '#107 working' 'mailbot.dev2' 'in-progress'),
    (Task 'task-7' '#100 old' 'mailbot.dev1' 'done'),
    (Task 'task-8' '#100 feat x' 'mailbot.dev2'),
    (Task 'task-9' 'Fix the thing' 'mailbot.dev3' 'review' '108-fix-thing'),
    (Task 'task-10' 'no number here' 'mailbot.dev1'),
    (Task 'task-11' '#109 retried as #110' 'mailbot.dev1'),
    (Task 'task-12' 'More work, follow-up of #100' 'mailbot.dev2' 'in-progress'),
    (Task 'task-13' 'Spec #107, depends on #100' 'mailbot.dev3' 'in-progress'),
    (Task 'task-14' 'Stacked work, builds on #100' 'mailbot.dev1' 'in-progress'),
    (Task 'task-15' 'More stacked work (stacked on #100)' 'mailbot.dev2' 'in-progress'),
    (Task 'task-16' '#2672 fix a' 'mailbot.dev1' 'in-progress'),
    (Task 'task-17' '#2672 same issue again' '' 'in-progress'),
    (Task 'task-18' '#2673 and #2674 and #2673' 'mailbot.dev2' 'in-progress'),
    (Task 'task-19' '#2674 only' 'mailbot.dev3' 'in-progress'),
    (Task 'task-20' '#2675 third' 'mailbot.dev1' 'in-progress'),
    (Task 'task-21' 'Fourth' 'mailbot.dev2' 'in-progress' '2675-x'),
    (Task 'task-22' '#2675, follow-up of #2676' 'mailbot.dev3' 'in-progress'),
    (Task 'task-23' '#2676 own, #12345678 big, #abc letters' 'mailbot.dev3' 'in-progress'),
    (Task 'task-24' 'Dep, blocked by #2676' 'mailbot.dev1' 'in-progress'),
    (Task 'task-25' '#2677 old copy' 'mailbot.dev1' 'done'),
    (Task 'task-26' '#2677 live' 'mailbot.dev2' 'in-progress'),
    (Task 'task-27' '#2700 parser half (split from #2650)' 'mailbot.dev1' 'in-progress'),
    (Task 'task-28' '#2650 UI half' 'mailbot.dev2' 'in-progress'),
    (Task 'task-29' '#2680 group a' 'mailbot.dev1' 'in-progress' '2680-group'),
    (Task 'task-30' '#2681 group b' 'mailbot.dev1' 'in-progress' '2680-group'),
    (Task 'task-31' '#2682 group c' 'mailbot.dev1' 'in-progress' '2680-group')
)
@{ tasks = $tasks } | ConvertTo-Json -Depth 6 | Set-Content (Join-Path $dir 'tasks.json') -Encoding utf8
function Node([string] $Type, [string] $State, [bool] $Merged = $false) { @{ __typename = $Type; state = $State; merged = $Merged } }
@{ data = @{ repository = @{
            n100 = (Node 'PullRequest' 'MERGED' $true); n101 = (Node 'PullRequest' 'MERGED' $true); n102 = (Node 'PullRequest' 'OPEN')
            n103 = (Node 'Issue' 'CLOSED'); n104 = (Node 'PullRequest' 'MERGED' $true); n105 = (Node 'Issue' 'CLOSED')
            n106 = (Node 'PullRequest' 'CLOSED'); n107 = (Node 'PullRequest' 'OPEN'); n108 = (Node 'Issue' 'CLOSED'); n109 = (Node 'PullRequest' 'CLOSED'); n110 = (Node 'PullRequest' 'MERGED' $true)
            n2672 = (Node 'Issue' 'OPEN'); n2673 = (Node 'Issue' 'OPEN'); n2674 = (Node 'Issue' 'OPEN'); n2675 = (Node 'Issue' 'OPEN'); n2676 = (Node 'Issue' 'OPEN'); n2677 = (Node 'Issue' 'OPEN'); n2700 = (Node 'Issue' 'OPEN'); n2650 = (Node 'Issue' 'OPEN'); n2680 = (Node 'Issue' 'OPEN'); n2681 = (Node 'Issue' 'OPEN'); n2682 = (Node 'Issue' 'OPEN'); n12345678 = (Node 'Issue' 'OPEN')
        } } } | ConvertTo-Json -Depth 6 | Set-Content (Join-Path $dir 'graphql.json') -Encoding utf8

function Invoke-Tasks([switch] $Apply) {
    Remove-Item -LiteralPath (Join-Path $dir 'changes.txt') -ErrorAction SilentlyContinue
    $a = @('-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', $script)
    if ($Apply) { $a += '-Apply' }
    $out = (& powershell.exe @a 2>&1 | ForEach-Object { "$_" }) -join "`n"
    $changes = if (Test-Path (Join-Path $dir 'changes.txt')) { @(Get-Content (Join-Path $dir 'changes.txt')) } else { @() }
    [pscustomobject]@{ Code = $LASTEXITCODE; Out = $out; Changes = $changes; All = ($out + "`n" + ($changes -join "`n")) }
}
try {
    $r = Invoke-Tasks
    Check ($r.Code -eq 0) "dry run exits 0 (got $($r.Code)):`n$($r.Out)"
    Check ($r.Changes.Count -eq 0) 'without -Apply nothing is written'
    foreach ($t in 'task-1', 'task-3', 'task-4', 'task-8', 'task-9', 'task-11') { Check ($r.Out -match "(?m)^BOARD-TASK done $t\b") "dry run says $t would be done" }
    Check ($r.Out -notmatch '(?m)^BOARD-TASK .*task-1[2-5]') 'a number after follow-up of / depends on is not the task''s own'
    Check ($r.Out -match '(?m)^BOARD-TASK left task-5\b.*#106') 'a PR closed unmerged with the issue open is listed'
    # #2687: DUP-TASK rows, in a dry run too.
    $dups = @($r.Out -split "`n" | Where-Object { $_ -match '^DUP-TASK ' })
    Check ($dups -contains 'DUP-TASK #2672: task-16 (mailbot.dev1), task-17 (unowned) name the same issue; keep one and mark the other done by hand.') "#2687: #2672 gives one row with both ids and owners (got: $($dups -join ' | '))"
    Check (@($dups | Where-Object { $_ -match '^DUP-TASK #2672:' }).Count -eq 1) '#2687: one row per number'
    Check (@($dups | Where-Object { $_ -match '^DUP-TASK #267[34]:' }).Count -eq 0) '#2687: a title naming a number twice, or a number shared only in a title, is no duplicate'
    Check (@($dups | Where-Object { $_ -match '#2650|#2700|#268[012]' }).Count -eq 0) '#2687: a split-from pair and a grouped dispatch on one branch print no row'
    Check ($dups -contains 'DUP-TASK #2675: task-20 (mailbot.dev1), task-21 (mailbot.dev2), task-22 (mailbot.dev3) name the same issue; keep one and mark the other done by hand.') "#2687: three tasks (title, branch, title) give one row naming all three"
    Check (@($dups | Where-Object { $_ -match '^DUP-TASK #2676:' }).Count -eq 0 -and @($dups | Where-Object { $_ -match '^DUP-TASK #2677:' }).Count -eq 0 -and @($dups | Where-Object { $_ -match '#12345678' }).Count -eq 0) '#2687: follow-up/blocked-by numbers, a done twin and a lone 8-digit number give no row'
    Check (@($dups | Where-Object { $_ -match '^DUP-TASK #100:' }).Count -eq 1 -and $dups -match 'task-1 \(mailbot.dev1\), task-8 \(mailbot.dev2\)') '#2687: the existing duplicate title (#100) gets a row, exempt tasks 7 and 12-15 left out'

    $r = Invoke-Tasks -Apply
    $patched = @($r.Changes | Where-Object { $_ -match '^PATCH ' })
    $dms = @($r.Changes | Where-Object { $_ -match '^POST message/direct ' })
    Check (@($r.Out -split "`n" | Where-Object { $_ -match '^DUP-TASK #2672:' }).Count -eq 1) '#2687: -Apply prints the row too'
    Check (($patched | ForEach-Object { ($_ -split ' ')[1] } | Sort-Object) -join ',' -eq 'tasks/task-1,tasks/task-11,tasks/task-3,tasks/task-4,tasks/task-8,tasks/task-9') "-Apply marks exactly tasks 1, 3, 4, 8, 9 and 11 (got: $($patched -join '; '))"
    Check (@($patched | Where-Object { $_ -match '"status":"done"' -and $_ -match 'merged|closed' }).Count -eq 6) 'each PATCH sets done and says why'
    Check ($dms.Count -eq 5) "five owners are told, the unowned task's none (got $($dms.Count))"
    Check (@($dms | Where-Object { $_ -match 'mailbot.dev1' -and $_ -match '#100' }).Count -eq 1) 'the owner of a merged PR gets one message naming it'
    Check (@($dms | Where-Object { $_ -match '"from":"mailbot.lead"' }).Count -eq 5) 'messages come from a roster bot'
    Check ($r.All -notmatch 'SECRET-KEY-VALUE') 'the bus key is never printed or passed on'

    $r2 = Invoke-Tasks -Apply
    Check ($r2.Code -eq 0 -and $r2.Changes.Count -eq 0) "a second run changes nothing and sends no second message (got: $($r2.Changes -join '; '))"
    Check ($r2.Out -match '(?m)^BOARD-TASK left task-5\b') 'the unmerged one is still listed'

    Remove-Item Env:\BOARD_TASKS_GH
    $env:BOARD_TASKS_GH = Join-Path $dir 'nogh.ps1'
    Set-Content -LiteralPath $env:BOARD_TASKS_GH 'exit 1'
    $r3 = Invoke-Tasks -Apply
    Check ($r3.Code -eq 2 -and $r3.Changes.Count -eq 0) 'gh unreadable: exit 2 and nothing written'
} finally {
    Remove-Item Env:\BOARD_TASKS_BUS, Env:\BOARD_TASKS_GH, Env:\FAKE_DIR, Env:\SYNAPSE_KEY_MAILCRANE -ErrorAction SilentlyContinue
    Remove-Item -Recurse -Force -LiteralPath $dir -ErrorAction SilentlyContinue
}
if ($failed -gt 0) { exit 1 }
Write-Host 'ok'
exit 0
