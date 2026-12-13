<#
.SYNOPSIS
Tests issue-blocked.ps1 (#734) against a fake `gh` and fixture issues.

.DESCRIPTION
Blocked: a fleet spec whose "Depends on:" names an open issue. Unblocked, with one comment naming what is
done: every dependency closed as completed or a merged PR. Left alone: "Depends on: none", a "Depends on:"
line in a comment by anyone but the fleet account, an issue already in the right state (no flapping, no
second comment), and one whose dependency can't be read. A dependency closed as not planned keeps the issue
blocked and gets one note for the lead. A dry run changes nothing. Dependencies are read by depends-on.ps1,
the parser merge.ps1 and auto-queue use.

.EXAMPLE
scripts/fleet/issue-blocked.test.ps1
Prints "ok" and exits 0, or the failed checks and exits 1.
#>
$script = Join-Path $PSScriptRoot 'issue-blocked.ps1'
$dir = Join-Path ([IO.Path]::GetTempPath()) "issue-blocked-test-$PID"
New-Item -ItemType Directory -Force $dir | Out-Null
$failed = 0
function Check([bool] $Ok, [string] $What) {
    if (-not $Ok) { Write-Host "FAIL: $What" -ForegroundColor Red; $script:failed++ }
}

# The fake gh: answers from JSON files in FAKE_DIR and records every change in changes.txt.
$fake = Join-Path $dir 'gh.ps1'
Set-Content -LiteralPath $fake -Encoding utf8 -Value @'
$all = $args -join ' '
$d = $env:FAKE_DIR
if ($args[0] -eq 'issue' -and $args[1] -eq 'list') { Get-Content -Raw (Join-Path $d 'list.json'); exit 0 }
if ($args[0] -eq 'api' -and $args[1] -match '^repos/[^/]+/[^/]+/issues/(\d+)$') {
    $f = Join-Path $d "dep-$($Matches[1]).json"
    if (Test-Path $f) { Get-Content -Raw $f; exit 0 }
    [Console]::Error.WriteLine('gh: Not Found (HTTP 404)'); exit 1
}
if (($args[0] -eq 'issue' -and $args[1] -in 'edit', 'comment') -or ($args[0] -eq 'label' -and $args[1] -eq 'create')) {
    $body = ''
    $i = [array]::IndexOf($args, '--body-file')
    if ($i -ge 0) { $body = ' | ' + ((Get-Content -Raw $args[$i + 1]) -replace '\s+', ' ') }
    Add-Content -LiteralPath (Join-Path $d 'changes.txt') -Value ("$($args -join ' ')$body")
    exit 0
}
exit 1
'@
$env:ISSUE_BLOCKED_GH = $fake
$env:MERGE_FLEET_ACCOUNT = 'fleet-account'
$env:FAKE_DIR = $dir

$marker = '<!-- mailcrane:spec -->'
function Spec([string] $Depends, [string] $Who = 'fleet-account') {
    @{ author = @{ login = $Who }; body = "$marker`n## Goal`nx`n`n$Depends" }
}
function Issue([int] $N, [string[]] $Labels, $Comments) {
    @{ number = $N; labels = @($Labels | ForEach-Object { @{ name = $_ } }); comments = @($Comments); body = 'b'; author = @{ login = 'someone' } }
}
$note = @{ author = @{ login = 'fleet-account' }; body = '**issue-blocked:** note <!-- issue-blocked-not-planned 594 -->' }
$issues = @(
    (Issue 10 @('fleet') @((Spec 'Depends on: #592'))),                                # open dep: block
    (Issue 11 @('fleet', 'blocked') @((Spec 'Depends on: #593, #595'))),               # all done: unblock
    (Issue 12 @('fleet') @((Spec 'Depends on: none'))),                                # never blocked
    (Issue 13 @('fleet') @((Spec 'Depends on: #592' 'someone'))),                      # a non-fleet comment is ignored
    (Issue 14 @('fleet') @((Spec 'Depends on: #594'))),                                # not planned: blocked, one note
    (Issue 15 @('fleet') @((Spec 'Depends on: #595'))),                                # merged PR, not labelled: nothing
    (Issue 16 @('fleet', 'blocked') @((Spec 'Depends on: #592'))),                     # already blocked: nothing
    (Issue 17 @('fleet') @((Spec 'Depends on: #999'))),                                # unreadable: nothing
    (Issue 18 @('fleet', 'blocked') @((Spec 'Depends on: #594'), $note)),              # note already posted
    (Issue 19 @('fleet') @((Spec 'Depends on: #592' 'someone'))),                      # a spec by someone else
    (Issue 20 @('fleet') @((Spec 'Depends on: #592'), (Spec 'Depends on: none'))),     # the latest spec wins
    (Issue 21 @('fleet', 'blocked') @((Spec 'Depends on: none'))),                     # a hand-set label stays
    (Issue 22 @('fleet') @((Spec '**Depends on:** #592'))),                            # bold line: blocked
    (Issue 23 @('fleet', 'blocked') @((Spec "- Depends on: #593`nDepends on: #592"))), # every line counts: still blocked
    (Issue 24 @('fleet') @((Spec 'Depends on: #592, #999'))),                          # open beside unreadable: blocked
    (Issue 25 @('fleet') @((Spec '**Depends on #593** (merged) and on **#592** (open)'))),              # a second ref after bold: blocked
    (Issue 26 @('fleet', 'blocked') @((Spec '**Depends on #593** (merged) and on **#595** (merged)')))  # all named done: unblocked
)
ConvertTo-Json -Depth 8 -InputObject $issues | Set-Content -LiteralPath (Join-Path $dir 'list.json') -Encoding utf8
function Dep([int] $N, [string] $State, [string] $Reason = 'completed', [bool] $Pr = $false) {
    $o = @{ number = $N; state = $State; state_reason = $Reason }
    if ($Pr) { $o.pull_request = @{ merged_at = '2025-01-01T00:00:00Z' } }
    $o | ConvertTo-Json -Depth 4 | Set-Content -LiteralPath (Join-Path $dir "dep-$N.json") -Encoding utf8
}
Dep 592 'open' ''
Dep 593 'closed'
Dep 594 'closed' 'not_planned'
Dep 595 'closed' 'completed' $true

function Invoke-Blocked([switch] $DryRun) {
    Remove-Item -LiteralPath (Join-Path $dir 'changes.txt') -ErrorAction SilentlyContinue
    $a = @('-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', $script, '-Repo', 'o/r')
    if ($DryRun) { $a += '-DryRun' }
    $out = (& powershell.exe @a 2>&1 | ForEach-Object { "$_" }) -join "`n"
    $changes = if (Test-Path (Join-Path $dir 'changes.txt')) { @(Get-Content (Join-Path $dir 'changes.txt')) } else { @() }
    [pscustomobject]@{ Code = $LASTEXITCODE; Out = $out; Changes = $changes }
}
try {
    $r = Invoke-Blocked
    $c = $r.Changes -join "`n"
    Check ($r.Code -eq 0) "exit 0 (got $($r.Code)):`n$($r.Out)"
    Check ($c -match 'issue edit 10 .*--add-label blocked') 'open dependency: blocked is added'
    Check ($c -match 'issue edit 11 .*--remove-label blocked') 'all dependencies done: blocked is removed'
    Check (@($r.Changes | Where-Object { $_ -match 'issue comment 11 ' -and $_ -match '#593' -and $_ -match '#595' }).Count -eq 1) 'unblocked: one comment naming what is done'
    Check ($c -notmatch 'issue (edit|comment) 12 ') '"Depends on: none" is never touched'
    Check ($c -notmatch 'issue (edit|comment) 13 ') 'a Depends on line in a non-fleet comment is ignored'
    Check ($c -notmatch 'issue (edit|comment) 19 ') 'a spec comment by someone else is ignored'
    Check ($c -match 'issue edit 14 .*--add-label blocked' -and @($r.Changes | Where-Object { $_ -match 'issue comment 14 ' -and $_ -match 'not planned' }).Count -eq 1) 'not planned dependency: blocked, one note for the lead'
    Check ($c -notmatch 'issue (edit|comment) 15 ') 'merged PR dependency, not labelled: nothing'
    Check ($c -notmatch 'issue (edit|comment) 16 ') 'already blocked, still open: nothing (no flapping)'
    Check ($c -notmatch 'issue (edit|comment) 17 ') 'unreadable dependency: nothing changes'
    Check ($c -notmatch 'issue (edit|comment) 18 ') 'not planned note already posted: no second comment'
    Check ($c -notmatch 'issue (edit|comment) 20 ') 'the latest fleet spec wins'
    Check ($c -notmatch 'issue (edit|comment) 21 ') '"Depends on: none" leaves a hand-set blocked label alone'
    Check ($c -match 'issue edit 22 .*--add-label blocked') 'a bold "Depends on:" line counts'
    Check ($c -notmatch 'issue (edit|comment) 23 ') 'every Depends on line is read: one done, one open, stays blocked'
    Check ($c -match 'issue edit 24 .*--add-label blocked') 'an open dependency blocks even beside an unreadable one'
    Check ($c -match 'issue edit 25 .*--add-label blocked') 'a ref after the bold run (#1839''s line shape) is checked too: blocked'
    Check ($c -match 'issue edit 26 .*--remove-label blocked') 'every named ref done: unblocked'
    Check (@($r.Changes | Where-Object { $_ -match 'label create blocked' }).Count -le 1) 'the label is created at most once'

    $d = Invoke-Blocked -DryRun
    Check ($d.Code -eq 0 -and $d.Changes.Count -eq 0) "dry run changes nothing (got: $($d.Changes -join '; '))"
    Check ($d.Out -match '#10' -and $d.Out -match '#11') 'dry run says what it would do'

    $env:MERGE_FLEET_ACCOUNT = ''
    $n = Invoke-Blocked
    Check ($n.Code -eq 2 -and $n.Changes.Count -eq 0) 'no fleet account: exit 2 and nothing changes'
} finally {
    Remove-Item Env:\ISSUE_BLOCKED_GH, Env:\MERGE_FLEET_ACCOUNT, Env:\FAKE_DIR -ErrorAction SilentlyContinue
    Remove-Item -Recurse -Force -LiteralPath $dir -ErrorAction SilentlyContinue
}
if ($failed -gt 0) { exit 1 }
Write-Host 'ok'
exit 0
