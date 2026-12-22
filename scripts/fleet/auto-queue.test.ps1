<#
.SYNOPSIS
Tests auto-queue.ps1 (#690) against a fake `gh` that answers both it and the merge.ps1 it runs.

.DESCRIPTION
Queued: a PR whose head has review's commit status and green CI; one whose dependencies are a closed
issue and a merged PR; a website PR (squash-merged). Not queued: no status, a status by someone else, a
status on an older head, wip, no fleet label, an open dependency anywhere in a "Depends on" list, one
already queued, red CI, a contributor's PR, and one the merge queue removed after its clearance (which
also loses its label and gets a note). A PR whose gh pr merge fails (#871) doesn't fail the run: it
is a warning, the next PR is still queued, and like a refusal it gets one note per head, never a second.
A dry run changes nothing.

.EXAMPLE
scripts/fleet/auto-queue.test.ps1
Prints "ok" and exits 0, or the failed checks and exits 1.
#>
$script = Join-Path $PSScriptRoot 'auto-queue.ps1'
$dir = Join-Path ([IO.Path]::GetTempPath()) "auto-queue-test-$PID"
New-Item -ItemType Directory -Force $dir | Out-Null
$failed = 0
function Check([bool] $Ok, [string] $What) {
    if (-not $Ok) { Write-Host "FAIL: $What" -ForegroundColor Red; $script:failed++ }
}

# The fake gh: answers from JSON files in FAKE_DIR, and records what would change.
$fake = Join-Path $dir 'gh.ps1'
Set-Content -LiteralPath $fake -Encoding utf8 -Value @'
$all = $args -join ' '
$d = $env:FAKE_DIR
if ($args[0] -eq 'api' -and $args[1] -eq 'graphql' -and $all -match 'dequeuePullRequest') { Add-Content -LiteralPath (Join-Path $d 'changes.txt') -Value "dequeue $($args[-1])"; '{}'; exit 0 }
if ($args[0] -eq 'api' -and $args[1] -eq 'graphql' -and $all -match 'reviewThreads') { '0'; exit 0 }
# The fixes-only release window (#1072): closed in these tests; each call is recorded.
if ($args[0] -eq 'issue' -and $args[1] -eq 'list' -and $all -match 'release-window') {
    Add-Content -LiteralPath (Join-Path $d 'window.txt') -Value 'issue list release-window'
    if (Test-Path (Join-Path $d 'window-fail')) { exit 1 }
    if (Test-Path (Join-Path $d 'window-open')) { '1'; exit 0 }
    '0'; exit 0
}
if ($args[0] -eq 'api' -and $args[1] -eq 'graphql' -and $all -match 'query=@') { Get-Content -Raw (Join-Path $d 'list.json'); exit 0 }
if ($args[0] -eq 'api' -and $args[1] -eq 'graphql') {
    '{"state":"OPEN","mergeQueueEntry":{"state":"QUEUED","position":1},"autoMergeRequest":null}'; exit 0
}
if ($args[0] -eq 'pr' -and $args[1] -eq 'view' -and $all -match '--json comments') {
    $f = Join-Path $d "comments-$($args[2]).json"
    if (Test-Path $f) { Get-Content -Raw $f } else { '{"comments":[]}' }
    exit 0
}
if ($args[0] -eq 'pr' -and $args[1] -eq 'merge' -and $args[2] -eq '20') {
    Write-Error -Message 'GraphQL: refusing to allow a GitHub App to create or update workflow without workflows permission'
    exit 1
}
if ($args[0] -eq 'pr' -and $args[1] -eq 'view' -and (Test-Path (Join-Path $d "ratelimit-$($args[2])"))) {
    # Write-Error, not [Console]::Error: merge.ps1 runs this fake in-process, where only the error
    # stream reaches gh-call's 2> capture.
    Write-Error -Message 'HTTP 429: API rate limit exceeded (https://api.github.com/graphql)'; exit 1
}
if ($args[0] -eq 'pr' -and $args[1] -eq 'view') { Get-Content -Raw (Join-Path $d "pr-$($args[2]).json"); exit 0 }
if ($args[0] -eq 'api' -and $args[1] -match '^repos/.+/commits/([0-9a-f]+)/statuses') {
    if (Test-Path (Join-Path $d "status-fail-$($Matches[1])")) { exit 1 }
    $f = Join-Path $d "status-$($Matches[1]).json"
    if (Test-Path $f) { Get-Content -Raw $f } else { '[]' }
    exit 0
}
if ($args[0] -eq 'api' -and $args[1] -match '^repos/(.+)/issues/(\d+)$') {
    $f = Join-Path $d ("issue-" + ($Matches[1] -replace '/', '_') + "-$($Matches[2]).json")
    if (Test-Path $f) { Get-Content -Raw $f; exit 0 }
    exit 1
}
if ($args[0] -eq 'pr' -and $args[1] -in 'merge', 'edit', 'comment') { Add-Content -LiteralPath (Join-Path $d 'changes.txt') -Value $all; exit 0 }
# The rollup's ci-ok must be a run of ci.yml (#2531): the run lookup answers with it.
if ($args[0] -eq 'api' -and "$($args[1])" -match '^repos/.+/actions/runs/\d+$') { '.github/workflows/ci.yml'; exit 0 }
# The head's ci-ok check runs (#2441, merge.ps1 reads them with the rollup's): none besides the rollup's.
if ($args[0] -eq 'api' -and $args[1] -eq '--paginate' -and $args[2] -match '^repos/.+/commits/.+/check-runs\?check_name=') { exit 0 }
# The REST file list (#2435), as `--jq '.[] | [.filename, .status, (.previous_filename // empty)] | @tsv'` prints it: from files-<n>.txt.
if ($args[0] -eq 'api' -and $args[1] -eq '--paginate' -and $args[2] -match '^repos/.+/pulls/(\d+)/files$') {
    Add-Content -LiteralPath (Join-Path $d 'rest-files.txt') -Value $args[2]
    if ($args[3] -ne '--jq' -or $args[4] -match '"') { exit 1 }
    $f = Join-Path $d "files-$($Matches[1]).txt"
    if (-not (Test-Path $f)) { exit 1 }
    Get-Content -Raw $f; exit 0
}
exit 1
'@

function Head([int] $N) { ('{0:x7}' -f $N) + ('0' * 33) }
$repo = 'mailcrane/mailcrane'
function Write-Status([string] $Sha, [string] $State = 'success', [string] $By = 'fleet-account', [string] $At = '2026-11-28T20:00:00Z') {
    "[{`"context`":`"mailbot-review/cleared`",`"state`":`"$State`",`"created_at`":`"$At`",`"creator`":{`"login`":`"$By`"}}]" |
        Set-Content -Encoding utf8 (Join-Path $dir "status-$Sha.json")
}
function New-Node([int] $N, [string[]] $Labels = @('fleet', 'review-cleared'), [string] $Body = "$SR`nNo issue: a fixture", [string] $Base = 'main',
    $Queue = $null, $Auto = $null, [object[]] $Removed = @(), [bool] $Draft = $false, [string[]] $Files = @("core/src/n$N.rs"), [string] $Commit = '', [int[]] $Linked = @(), [string] $Author = 'fleet-account', [int] $Total = 0) {
    @{
        id = "PR_node_$N"; number = $N; baseRefName = $Base; headRefOid = (Head $N); body = $Body; isDraft = $Draft; author = @{ login = $Author }
        labels = @{ nodes = @($Labels | ForEach-Object { @{ name = $_ } }) }
        commits = @{ nodes = @($(if ($Commit) { @{ commit = @{ committedDate = $Commit } } })) }
        files = @{ totalCount = $(if ($Total) { $Total } else { @($Files).Count }); nodes = @($Files | ForEach-Object { @{ path = $_ } }) }
        mergeQueueEntry = $Queue; autoMergeRequest = $Auto
        closingIssuesReferences = @{ nodes = @($Linked | ForEach-Object { @{ number = $_; repository = @{ name = 'mailcrane'; owner = @{ login = 'mailcrane' } } } }) }
        timelineItems = @{ nodes = $Removed }
    }
}
function Write-Pr([int] $N, [string] $Ci = 'SUCCESS', [string] $Author = 'fleet-account', [string] $Base = 'main',
    [string] $Check = 'ci-ok', [string[]] $Files = @('core/src/lib.rs'), [string] $Body = 'Self-review: done (1 finding, 1 fixed)') {
    # merge.ps1 refuses a code PR without the self-review line (#981), so the fixtures record one, and a body
    # that names no issue (#1075), so they get a No issue line unless they name one.
    if ($Body -notmatch '(?i)(closes|fixes|resolves|part of|no issue)') { $Body = "$Body`nNo issue: a test fixture" }
    @{
        number = $N; state = 'OPEN'; isDraft = $false; baseRefName = $Base; headRefOid = (Head $N)
        labels = @(@{ name = 'fleet' }, @{ name = 'review-cleared' }); author = @{ login = $Author }
        files = @($Files | ForEach-Object { @{ path = $_ } })
        statusCheckRollup = @(@{ name = $Check; conclusion = $Ci; detailsUrl = 'https://github.com/mailcrane/mailcrane/actions/runs/1/job/1' })
        mergeable = 'MERGEABLE'; body = $Body
    } | ConvertTo-Json -Depth 5 -Compress | Set-Content -Encoding utf8 (Join-Path $dir "pr-$N.json")
}

$SR = 'Self-review: done (1 finding, 1 fixed)'
$armed = @{ enabledAt = '2026-11-28T21:00:00Z' }
$before = '2026-11-28T20:00:00Z'
$nodes = @(
    (New-Node 1),                                                     # queued
    (New-Node 2),                                                     # no status at all
    (New-Node 3),                                                     # a status by an outsider
    (New-Node 4 -Labels @('fleet', 'review-cleared', 'wip')),         # wip
    (New-Node 5 -Labels @('review-cleared')),                         # no fleet label
    (New-Node 6 -Body "Closes #50`n`nDepends on #98, #99 and #97"),   # #99 is open
    (New-Node 7 -Body 'Depends on #98 and depends on other/repo#5'),  # all closed: queued
    (New-Node 8 -Queue @{ state = 'QUEUED' }),                        # already queued
    (New-Node 9),                                                     # red CI
    (New-Node 10),                                                    # a contributor's PR
    (New-Node 11 -Removed @(@{ createdAt = '2026-11-28T20:20:00Z'; reason = 'merge_group_failure' })),  # evicted after clearance
    (New-Node 12 -Removed @(@{ createdAt = '2026-11-28T19:00:00Z'; reason = 'merge_conflict' })),        # evicted, then cleared again: queued
    (New-Node 13 -Base 'website'),                                    # website: squash-merged
    (New-Node 14),                                                    # cleared, then the clearance taken back
    (New-Node 15),                                                    # cleared at an older commit; the head moved on
    (New-Node 16 -Labels @('fleet')),                                 # the status without the label: queued (#758)
    (New-Node 17 -Labels @('fleet') -Removed @(@{ createdAt = '2026-11-28T20:20:00Z'; reason = 'failed_checks' })),  # evicted, label already off: quiet
    (New-Node 18 -Labels @('fleet')),                                 # not cleared, no label: no line at all
    (New-Node 19 -Labels @('fleet', 'review-cleared') -Draft $true),   # a draft: skipped before any lookup
    (New-Node 20),                                                    # cleared, but gh pr merge fails (#871)
    (New-Node 21 -Labels @('fleet') -Removed @(@{ createdAt = '2026-11-28T20:20:00Z'; reason = 'manual' })),        # dequeued on purpose, label off: queued (#927)
    (New-Node 22 -Labels @('fleet', 'review-cleared') -Removed @(@{ createdAt = '2026-11-28T20:20:00Z'; reason = 'failed_checks' })),  # ejected: skipped, noted
    (New-Node 23 -Labels @('fleet', 'wip') -Removed @(@{ createdAt = '2026-11-28T20:20:00Z'; reason = 'manual' })),  # dequeued and still held
    # #1111: a queued or armed PR is re-checked on its current head.
    (New-Node 24 -Auto @{ enabledAt = '2026-11-28T20:00:00Z' }),                                   # armed, clearance only on the old head: disarmed
    (New-Node 25 -Queue @{ state = 'QUEUED' } -Files @('android/app/A.kt')),                      # queued android, QA only on the old head: dequeued
    (New-Node 26 -Auto @{ enabledAt = '2026-11-28T20:00:00Z' }),                                   # armed and covered: left alone
    (New-Node 27 -Auto @{ enabledAt = '2026-11-28T20:00:00Z' } -Files @('android/app/B.kt')),     # armed android with QA on its head: left alone
    (New-Node 28 -Queue @{ state = 'QUEUED' }),                                                    # queued, statuses unreadable: left alone this run
    (New-Node 29 -Labels @('fleet', 'hold') -Auto @{ enabledAt = '2026-11-28T20:00:00Z' }),        # armed and held, head not cleared: disarmed all the same
    (New-Node 30 -Labels @('fleet', 'review-cleared') -Removed @(@{ createdAt = '2026-11-28T20:20:00Z'; reason = 'removed' })),  # auto-queue's own dequeue: queued again
    (New-Node 31 -Labels @('fleet', 'review-cleared') -Removed @(@{ createdAt = '2026-11-28T20:20:00Z'; reason = 'failed_checks' })),  # an outsider's marker: still an ejection
    (New-Node 32 -Auto @{ enabledAt = '2026-11-28T21:00:00Z' } -Commit '2026-11-28T20:00:00Z'),   # armed on its current head (by hand): left alone
    # #1650: the body is re-checked, even for a PR armed on its current head.
    (New-Node 33 -Auto @{ enabledAt = '2026-11-28T21:00:00Z' } -Commit '2026-11-28T20:00:00Z' -Body "Closes #50`n`n## Notes`nIts own fix: fixes #51`n$SR"),   # a stray keyword added after arming: disarmed
    (New-Node 34 -Auto @{ enabledAt = '2026-11-28T21:00:00Z' } -Commit '2026-11-28T20:00:00Z' -Body "Closes #50 and closes #51`n`n## Notes`nfixes #51 again; deferred to #60`n$SR"),  # every closing issue named: left alone
    (New-Node 35 -Auto @{ enabledAt = '2026-11-28T21:00:00Z' } -Commit '2026-11-28T20:00:00Z' -Body "Closes #50`n$SR" -Linked @(52)),   # a sidebar link no line names: disarmed
    (New-Node 36 -Queue @{ state = 'QUEUED' } -Commit '2026-11-28T20:00:00Z' -Body "Closes #50`n`n## Notes`nfixes #53`n$SR"),   # queued, stray: dequeued; its note is there already
    (New-Node 37 -Auto @{ enabledAt = '2026-11-28T21:00:00Z' } -Commit '2026-11-28T20:00:00Z' -Body "Closes #50`n`n## Notes`nfixes #54`n$SR" -Removed @(@{ createdAt = '2026-11-28T21:30:00Z'; reason = 'removed' })),   # stray with a second set: a second note
    (New-Node 38 -Auto @{ enabledAt = '2026-11-28T21:00:00Z' } -Commit '2026-11-28T20:00:00Z' -Body "Closes #50`n`n## Notes`nupstream: fixes #55" -Author 'renovate'),   # Renovate: exempt (GraphQL's login has no app/ prefix)
    # #2192-#2195: the other rules merge.ps1 queued the PR under, read again on an armed head.
    (New-Node 39 -Auto $armed -Commit $before -Body "Closes #50"),                                  # the Self-review line lost: disarmed
    (New-Node 40 -Auto $armed -Commit $before -Body "Tidying.`n$SR"),                                # no issue named any more: disarmed
    (New-Node 41 -Auto $armed -Commit $before -Body "Closes #50`n$SR`nDepends on #99"),              # an open dependency: disarmed
    (New-Node 42 -Auto $armed -Commit $before -Body "Closes #50`n$SR`nDepends on #98"),              # a closed one: left alone
    (New-Node 43 -Auto $armed -Commit $before -Body "Closes #50`n$SR`nDepends on #56"),              # unreadable: left alone
    (New-Node 44 -Auto $armed -Commit $before -Labels @('fleet', 'review-cleared')),                 # a feature PR: disarmed once the window opens
    (New-Node 45 -Auto $armed -Commit $before -Labels @('fleet', 'review-cleared', 'bug')),          # a bug fix: stays in the window
    (New-Node 46 -Auto $armed -Commit $before -Base 'website'),                                      # website: no window
    (New-Node 47 -Auto $armed -Commit $before -Body "Closes #50`n`nSome text`n`nThis fixes #57"),  # two problems: one note naming both
    (New-Node 48 -Auto $armed -Commit $before -Body "Nothing`nfixes #58" -Author 'renovate'),        # Renovate: exempt (GraphQL's login has no app/ prefix)
    # #2361: a cleared PR that shares a file with one in the merge queue waits for it.
    (New-Node 49 -Queue @{ state = 'QUEUED' } -Files @('ffi/src/sync.rs')),                          # queued
    (New-Node 50 -Files @('ffi/src/sync.rs', 'x/y.rs')),                                             # same file as #49: waits
    (New-Node 51 -Files @('other/file.rs')),                                                         # no common file: queued
    (New-Node 52 -Queue @{ state = 'UNMERGEABLE' } -Files @('unm/a.rs')),                            # on its way out of the queue: holds nobody
    (New-Node 53 -Files @('unm/a.rs')),                                                              # queued
    (New-Node 54 -Files @('run/a.rs')),                                                              # queued by this run
    (New-Node 55 -Files @('run/a.rs')),                                                              # same file as #54, queued in the same run: waits
    (New-Node 58 -Queue @{ state = 'QUEUED' } -Files @('base/c.rs')),                                # queued on main
    (New-Node 59 -Base 'website' -Files @('base/c.rs'))                                              # same path, other base: queued
)
@{ data = @{ repository = @{ pullRequests = @{ nodes = $nodes } } } } | ConvertTo-Json -Depth 10 |
    Set-Content -Encoding utf8 (Join-Path $dir 'list.json')
foreach ($n in 1..59) { Write-Pr $n }
# #36 already has its note (this head, this stray set); #37 has a note for another set on the same head.
@{ comments = @(@{ body = "**auto-queue:** ...`n`n<!-- auto-queue-disarmed $(Head 36) --><!-- auto-queue-body $(Head 36) stray=#53 -->"; author = @{ login = 'github-actions' } }) } |
    ConvertTo-Json -Depth 4 | Set-Content -Encoding utf8 (Join-Path $dir 'comments-36.json')
@{ comments = @(@{ body = "**auto-queue:** ...`n`n<!-- auto-queue-disarmed $(Head 37) --><!-- auto-queue-body $(Head 37) stray=#53 -->"; author = @{ login = 'github-actions' } }) } |
    ConvertTo-Json -Depth 4 | Set-Content -Encoding utf8 (Join-Path $dir 'comments-37.json')
Write-Pr 9 -Ci 'FAILURE'
Write-Pr 10 -Author 'a-contributor'
Write-Pr 13 -Base 'website' -Check 'build' -Files @('website/index.html')
Write-Pr 59 -Base 'website' -Check 'build' -Files @('website/index.html')
Write-Pr 6 -Body "Closes #50`n`nDepends on #98, #99 and #97"
Write-Pr 7 -Body "Depends on #98 and depends on other/repo#5`nSelf-review: done (0 findings, 0 fixed)"
foreach ($n in 49, 50, 51, 52, 53, 54, 55, 58, 59, 1, 4, 5, 6, 7, 8, 9, 10, 11, 13, 16, 17, 19, 20, 21, 22, 23, 26, 30, 31) { Write-Status (Head $n) }
'x' | Set-Content (Join-Path $dir "status-fail-$(Head 28)")
@{ comments = @(@{ body = "**auto-queue:** new head ...`n`n<!-- auto-queue-head-moved $(Head 30) -->"; author = @{ login = 'github-actions' }; createdAt = '2026-11-28T20:20:30Z' }) } |
    ConvertTo-Json -Depth 4 | Set-Content -Encoding utf8 (Join-Path $dir 'comments-30.json')
# #31: the same marker, but pasted by an outsider: the removal is still an ejection (rule 96).
@{ comments = @(@{ body = "<!-- auto-queue-head-moved $(Head 31) -->"; author = @{ login = 'an-outsider' }; createdAt = '2026-11-28T20:20:30Z' }) } |
    ConvertTo-Json -Depth 4 | Set-Content -Encoding utf8 (Join-Path $dir 'comments-31.json')
# #24: cleared on the commit before (the status on the old head only). #25: cleared, QA only on the old head.
# #27: cleared and QA passed on its head.
Write-Status ('eeeeeee' + ('0' * 33))
Write-Status (Head 25)
"[{`"context`":`"mailbot-qa/passed`",`"state`":`"success`",`"created_at`":`"2026-11-28T20:00:00Z`",`"creator`":{`"login`":`"fleet-account`"}},{`"context`":`"mailbot-review/cleared`",`"state`":`"success`",`"created_at`":`"2026-11-28T20:00:00Z`",`"creator`":{`"login`":`"fleet-account`"}}]" |
    Set-Content -Encoding utf8 (Join-Path $dir "status-$(Head 27).json")
Write-Status (Head 3) -By 'an-outsider'
Write-Status (Head 12) -At '2026-11-28T19:30:00Z'
Write-Status (Head 14) -State 'failure'
# #15: review's success sits on the commit before the push; the current head has no status (#743).
Write-Status ('fffffff' + ('0' * 33))
'{"state":"open"}' | Set-Content (Join-Path $dir "issue-mailcrane_mailcrane-99.json")
'{"state":"closed"}' | Set-Content (Join-Path $dir "issue-mailcrane_mailcrane-98.json")
'{"state":"closed","pull_request":{"merged_at":"2026-11-28T18:00:00Z"}}' | Set-Content (Join-Path $dir "issue-mailcrane_mailcrane-97.json")
'{"state":"closed"}' | Set-Content (Join-Path $dir "issue-other_repo-5.json")

$env:AUTO_QUEUE_GH = $fake
$env:MERGE_PS1_GH = $fake
$env:MERGE_FLEET_ACCOUNT = 'fleet-account'
$env:FAKE_DIR = $dir
try {
    $changes = Join-Path $dir 'changes.txt'
    Remove-Item -LiteralPath $changes -ErrorAction SilentlyContinue
    $env:GITHUB_STEP_SUMMARY = Join-Path $dir 'summary.md'
    $out = (& powershell -NoProfile -ExecutionPolicy Bypass -File $script) -join "`n"
    $code = $LASTEXITCODE
    Remove-Item Env:\GITHUB_STEP_SUMMARY
    $summary = if (Test-Path (Join-Path $dir 'summary.md')) { @(Get-Content (Join-Path $dir 'summary.md')) } else { @() }
    $rows = @($summary | Where-Object { $_ -match '^\| #\d+ ' } | ForEach-Object { ($_ -split ' ')[1] })
    Check (($rows -join ',') -eq '#6,#9,#10,#20,#50,#55') "the job summary names each PR not queued (got '$($rows -join ',')')"
    Check (@($summary -match '^\| #20 \| 0000014 \| error \| ').Count -eq 1) "the summary row says error, with the head:`n$($summary -join "`n")"
    $lines = if (Test-Path $changes) { @(Get-Content $changes) } else { @() }
    $merged = @($lines | Where-Object { $_ -match '^pr merge (\d+)' -and $_ -notmatch '--disable-auto' } | ForEach-Object { ($_ -split ' ')[2] })
    Check ($code -eq 0) "exit 0 with refusals and one PR's merge error (got $code):`n$out"
    Check (($merged -join ',') -eq '1,7,12,13,16,21,30,51,53,54,59') "only #1, #7, #12, #13, #16, #21, #30, #51, #53, #54 and #59 are queued or merged (got '$($merged -join ',')')"
    Check (($lines -match "^pr merge 1 .*--auto --match-head-commit $(Head 1)").Count -eq 1) 'it queues on the exact head'
    Check (($lines -match "^pr merge 13 .*--squash --match-head-commit $(Head 13)").Count -eq 1) 'a website PR is squash-merged on its head'
    Check ($out -match '#2 skipped: labelled review-cleared, but no mailbot-review/cleared status clears its head') 'the label alone is not enough'
    Check ($out -match '#3 skipped: labelled review-cleared, but no mailbot-review/cleared status') "an outsider's status is not a clearance"
    Check (@($lines -match '^pr merge 16 ').Count -eq 1) 'the status alone queues it: the label is only for display (#758)'
    Check ($out -match '#17 skipped: the merge queue removed it \(failed_checks\)' -and @($lines -match '^pr (edit|comment) 17 ').Count -eq 0) 'an eviction already noted (label off) is skipped quietly, with no second note'
    Check (-not ($out -match '#18 ')) 'an open PR with no clearance and no label prints nothing'
    Check (-not ($out -match '#19 ')) 'a draft is skipped before any lookup'
    $window = Join-Path $dir 'window.txt'
    Check ((Test-Path $window) -and @(Get-Content $window).Count -eq 1) "the release window is looked up once per run, not per PR (#1097 review)"
    Check ($out -match '#4 skipped: labelled wip') 'wip is skipped'
    Check ($out -match '#5 skipped: no fleet label') 'a PR without the fleet label is skipped (GitHub filters on it too)'
    Check ($out -match '#6 \| merge: #6 refused: it depends on #99, not merged or closed yet') 'merge.ps1 checks every number in a Depends on list'
    Check ($out -match '#8 skipped: already queued') 'a queued PR is not queued again'
    # #1111: armed or queued PRs are re-checked on their current head.
    Check ($out -match "#24 disarmed: review hasn't cleared its head 0000018" -and @($lines -match '^pr merge 24 .*--disable-auto').Count -eq 1) "an armed PR whose head lost its clearance is disarmed:`n$out"
    Check (@($lines -match '^pr comment 24 ').Count -eq 1) 'a disarmed PR gets one note'
    Check ($out -match "#25 disarmed: QA hasn't passed its head 0000019" -and @($lines -match '^dequeue id=PR_node_25$').Count -eq 1) "a queued android PR without QA on its head is dequeued:`n$out"
    Check ($out -match '#26 skipped: already queued' -and @($lines -match '^pr (merge|comment) 26 ').Count -eq 0) 'an armed, covered PR is left alone'
    Check ($out -match '#27 skipped: already queued' -and @($lines -match '^pr (merge|comment) 27 ').Count -eq 0) 'an armed android PR with QA on its head is left alone'
    Check ($out -match "#28 skipped: queued, and its head's statuses can't be read" -and @($lines -match '^(pr (merge|comment) 28 |dequeue id=PR_node_28)').Count -eq 0) "an unreadable status never disarms:`n$out"
    Check ($out -match "#29 disarmed: review hasn't cleared" -and @($lines -match '^pr merge 29 .*--disable-auto').Count -eq 1) 'an armed PR is re-checked even while held'
    Check (-not ($out -match '#30 skipped: the merge queue removed it') -and @($lines -match '^pr merge 30 ').Count -eq 1) "auto-queue's own dequeue of this head isn't an ejection:`n$out"
    Check ($out -match '#31 skipped: the merge queue removed it \(failed_checks\)' -and @($lines -match '^pr merge 31 ').Count -eq 0) "an outsider's marker never forgives an ejection:`n$out"
    Check ($out -match '#32 skipped: already queued \(armed on this head\)' -and @($lines -match '^pr (merge|comment) 32 ').Count -eq 0) "a PR armed on its current head is left alone:`n$out"
    # #2192-#2195: the other rules, on a PR armed on its current head.
    Check ($out -match "#39 disarmed: .*Self-review: done" -and @($lines -match '^pr merge 39 .*--disable-auto').Count -eq 1 -and @($lines -match '^pr comment 39 ').Count -eq 1) "a lost Self-review line disarms (#2192):`n$out"
    Check ($out -match '#40 disarmed: .*names no issue' -and @($lines -match '^pr merge 40 .*--disable-auto').Count -eq 1) "a body that names no issue any more disarms (#2194):`n$out"
    Check ($out -match '#41 disarmed: it depends on #99, not merged or closed yet' -and @($lines -match '^pr merge 41 .*--disable-auto').Count -eq 1) "an open dependency disarms (#2193):`n$out"
    Check ($out -match '#42 skipped: already queued' -and @($lines -match '^pr (merge|comment) 42 ').Count -eq 0) "a closed dependency leaves it alone:`n$out"
    Check ($out -match '#43 skipped: already queued' -and @($lines -match '^pr (merge|comment) 43 ').Count -eq 0) "an unreadable dependency never disarms:`n$out"
    Check ($out -match '#44 skipped: already queued' -and @($lines -match '^pr (merge|comment) 44 ').Count -eq 0) "a feature PR is left alone while the window is closed:`n$out"
    Check ($out -match '#47 disarmed: .*Self-review: done.*; its merge would also close #57' -and @($lines -match '^pr comment 47 ').Count -eq 1) "two problems get one note and one line, naming both:`n$out"
    Check ($out -match '#48 skipped' -and @($lines -match '^pr (merge|comment) 48 ').Count -eq 0) "Renovate's PR is exempt from the body rules:`n$out"
    # #1650: the body of an armed or queued PR is read again, before the armed-on-this-head skip.
    Check ($out -match '#33 disarmed: its merge would also close #51, which no Closes line' -and @($lines -match '^pr merge 33 .*--disable-auto').Count -eq 1) "a stray keyword added after arming disarms a PR armed on its head:`n$out"
    $note33 = @($lines -match '^pr comment 33 ')
    Check ($note33.Count -eq 1) 'one note for it'
    Check ($out -match '#34 skipped: already queued \(armed on this head\)' -and @($lines -match '^pr (merge|comment) 34 ').Count -eq 0) "a body whose closing issues are all named is left alone:`n$out"
    Check ($out -match '#35 disarmed: its merge would also close #52' -and @($lines -match '^pr merge 35 .*--disable-auto').Count -eq 1) "a Development-sidebar link no line names disarms:`n$out"
    Check ($out -match '#36 disarmed: its merge would also close #53' -and @($lines -match '^dequeue id=PR_node_36$').Count -eq 1 -and @($lines -match '^pr comment 36 ').Count -eq 1) "a queued PR is dequeued and gets a note, even with an older note for the same head and set (a second disarm must not read as an ejection):`n$out"
    Check ($out -match '#37 disarmed' -and @($lines -match '^pr comment 37 ').Count -eq 1) 'another stray set on the same head gets its own note'
    Check ($out -match '#38 skipped' -and @($lines -match '^pr (merge|comment) 38 ').Count -eq 0) "Renovate's PR is exempt, as in merge.ps1:`n$out"
    Check ($out -match '#9 \| merge: #9 refused: ci-ok on the head is failure') "merge.ps1's own guards still apply (red CI)"
    Check ($out -match "#10 \| merge: #10 refused: it was opened by a-contributor") "a contributor's PR is refused"
    Check ($out -match '#11 skipped: the merge queue removed it \(merge_group_failure\)') 'an evicted PR is not queued again'
    Check (($lines -match '^pr edit 11 .*--remove-label review-cleared').Count -eq 1) 'an evicted PR loses review-cleared'
    Check (($lines -match '^pr comment 11 ').Count -eq 1) 'an evicted PR gets a note'
    # #927: a deliberate dequeue isn't an ejection.
    Check (@($lines -match '^pr merge 21 ').Count -eq 1 -and -not ($out -match '#21 skipped')) "a PR dequeued on purpose is queued again once its label is off:`n$out"
    Check ($out -match '#22 skipped: the merge queue removed it \(failed_checks\)' -and @($lines -match '^pr comment 22 ').Count -eq 1) 'a failed-checks ejection is skipped and noted'
    Check ($out -match '#23 skipped: labelled wip' -and @($lines -match '^pr (merge|comment) 23 ').Count -eq 0) 'a dequeued PR still labelled wip stays out, quietly'
    Check ($out -match '#14 skipped: labelled review-cleared, but no mailbot-review/cleared status') 'a clearance taken back (newest status failure) is not one'
    Check ($out -match '#15 skipped: labelled review-cleared, but no mailbot-review/cleared status clears its head 000000f' -and ($lines -notmatch '^pr merge 15 ').Count -eq $lines.Count) "an older commit's clearance never counts for a moved head (#743)"

    # #2361: a PR waits for one in the queue, or queued by this run, that changes the same file.
    Check ($out -match '#50 waits for #49 \(queued, same file ffi/src/sync\.rs\)' -and @($lines -match '^pr merge 50 ').Count -eq 0) "a PR sharing a file with a queued one waits:`n$out"
    Check (@($lines -match '^pr comment 50 ').Count -eq 1 -and @($lines -match '^(pr edit 50|dequeue id=PR_node_50)').Count -eq 0) 'the waiting PR gets one note and no label change'
    Check (@($lines -match '^pr merge 51 ').Count -eq 1 -and -not ($out -match '#51 waits')) 'a PR with no common file is queued as before'
    Check (@($lines -match '^pr merge 53 ').Count -eq 1 -and -not ($out -match '#53 waits')) 'an UNMERGEABLE queue entry holds nobody'
    Check ($out -match '#55 waits for #54 \(queued, same file run/a\.rs\)' -and @($lines -match '^pr merge 54 ').Count -eq 1 -and @($lines -match '^pr merge 55 ').Count -eq 0) "a PR queued by this run holds a later one:`n$out"
    Check (@($lines -match '^pr merge 59 ').Count -eq 1) 'a PR on another base never waits'
    Check ($out -match '#8 skipped: already queued' -and -not ($out -match '#(1|7|12|16|21|30) waits')) 'the other fixtures hold nobody'

    # #871: one PR's error is that PR's, not the run's.
    Check ($out -match '::warning title=auto-queue: #20 not queued::error: gh pr merge failed for #20: GraphQL: refusing to allow a GitHub App') "a merge error is a warning with gh's message:`n$out"
    $note20 = @($lines -match '^pr comment 20 ')
    Check ($note20.Count -eq 1) "a PR whose merge failed gets one note (got $($note20.Count))"
    foreach ($n in 6, 9, 10) {
        Check (@($lines -match "^pr comment $n ").Count -eq 1) "refused #$n gets one note"
    }
    foreach ($n in 1, 2, 3, 4, 5, 7, 8, 12, 13, 14, 15, 16, 17, 18, 19) {
        Check (@($lines -match "^pr comment $n ").Count -eq 0) "#$n gets no note"
    }

    # The next run: #20 and #6 already carry the note for their heads; #9's note is for an older head.
    foreach ($pair in @(@(20, (Head 20)), @(6, (Head 6)), @(50, (Head 50)),  @(9, ('fffffff' + ('0' * 33))))) {
        @{ comments = @(@{ body = "**auto-queue:** ...`n`n<!-- auto-queue-$(if ($pair[0] -eq 50) { 'wait' } else { 'note' }) $($pair[1]) -->" }) } | ConvertTo-Json -Depth 4 |
            Set-Content -Encoding utf8 (Join-Path $dir "comments-$($pair[0]).json")
    }
    Remove-Item -LiteralPath $changes -ErrorAction SilentlyContinue
    $out = (& powershell -NoProfile -ExecutionPolicy Bypass -File $script) -join "`n"
    $code = $LASTEXITCODE
    $lines = if (Test-Path $changes) { @(Get-Content $changes) } else { @() }
    Check ($code -eq 0 -and @($lines -match '^pr comment (20|6|50) ').Count -eq 0) "no second note for the same head (exit $code):`n$($lines -join "`n")"
    Check (@($lines -match '^pr comment 9 ').Count -eq 1) 'a note for an older head is no note for this one'

    # #2195: with the window open, an armed feature PR is disarmed; a bug fix, the website and a failed list call are not.
    Set-Content -LiteralPath (Join-Path $dir 'window-open') -Value 'x'
    Remove-Item -LiteralPath $changes, (Join-Path $dir 'window.txt') -ErrorAction SilentlyContinue
    $out = (& powershell -NoProfile -ExecutionPolicy Bypass -File $script) -join "`n"
    $lines = if (Test-Path $changes) { @(Get-Content $changes) } else { @() }
    Check ($out -match '#44 disarmed: .*release window' -and @($lines -match '^pr merge 44 .*--disable-auto').Count -eq 1 -and @($lines -match '^pr comment 44 ').Count -eq 1) "an armed feature PR is disarmed while the window is open:`n$out"
    Check (@($lines -match '^pr (merge|comment) (45|46) ').Count -eq 0) "a bug fix, a website PR and Renovate's PR stay armed:`n$out"
    Check (@(Get-Content (Join-Path $dir 'window.txt')).Count -eq 1) 'the window is still asked once per run'
    Remove-Item -LiteralPath (Join-Path $dir 'window-open')
    Set-Content -LiteralPath (Join-Path $dir 'window-fail') -Value 'x'
    Remove-Item -LiteralPath $changes -ErrorAction SilentlyContinue
    $out = (& powershell -NoProfile -ExecutionPolicy Bypass -File $script) -join "`n"
    $lines = if (Test-Path $changes) { @(Get-Content $changes) } else { @() }
    Check (@($lines -match '^pr (merge|comment) 44 ').Count -eq 0) "a failed window lookup disarms nothing (#2195):`n$out"
    Remove-Item -LiteralPath (Join-Path $dir 'window-fail')
    Remove-Item -LiteralPath $changes -ErrorAction SilentlyContinue
    $out = (& powershell -NoProfile -ExecutionPolicy Bypass -File $script -DryRun) -join "`n"
    Check (-not (Test-Path $changes) -and $out -match '#1 \| merge: #1 passes every check \(dry run') "a dry run changes nothing:`n$out"

    # #830: with no fleet account nothing is queued or changed, and it says why.
    Remove-Item -LiteralPath $changes -ErrorAction SilentlyContinue
    $env:MERGE_FLEET_ACCOUNT = ' '
    $out = (& powershell -NoProfile -ExecutionPolicy Bypass -File $script) -join "`n"
    $code = $LASTEXITCODE
    $env:MERGE_FLEET_ACCOUNT = 'fleet-account'
    Check ($code -eq 2 -and -not (Test-Path $changes) -and $out -match 'MERGE_FLEET_ACCOUNT is empty') "no fleet account: nothing queued (got $code):`n$out"

    # #1019, rule 128: GitHub's rate limit stops merge.ps1 on the first PR (exit 3); auto-queue stops there.
    Set-Content -LiteralPath (Join-Path $dir 'ratelimit-1') -Value 'x'
    $env:FLEET_GH_RATE_WAIT_SECONDS = '0'
    Remove-Item -LiteralPath $changes -ErrorAction SilentlyContinue
    $out = (& powershell -NoProfile -ExecutionPolicy Bypass -File $script) -join "`n"
    $code = $LASTEXITCODE
    Remove-Item Env:\FLEET_GH_RATE_WAIT_SECONDS
    Remove-Item -LiteralPath (Join-Path $dir 'ratelimit-1')
    $lines = if (Test-Path $changes) { @(Get-Content $changes) } else { @() }
    Check ($code -eq 0 -and $out -match "auto-queue: rate-limited::GitHub's rate limit stopped merge.ps1 on #1") "a rate-limited merge.ps1 (exit 3) is reported (exit $code):`n$out"
    Check (@($lines | Where-Object { $_ -match '^pr merge' }).Count -eq 0 -and $out -notmatch 'auto-queue: #7 ') "and no later PR is tried that run (changes: $($lines -join ' | '))"

    # #2361: a dry run prints the wait and changes nothing; once #49 has merged the next run queues #50.
    $two = @((New-Node 49 -Queue @{ state = 'QUEUED' } -Files @('ffi/src/sync.rs')), (New-Node 50 -Files @('ffi/src/sync.rs', 'x/y.rs')))
    @{ data = @{ repository = @{ pullRequests = @{ nodes = $two } } } } | ConvertTo-Json -Depth 10 | Set-Content -Encoding utf8 (Join-Path $dir 'list.json')
    Remove-Item -LiteralPath $changes -ErrorAction SilentlyContinue
    $out = (& powershell -NoProfile -ExecutionPolicy Bypass -File $script -DryRun) -join "`n"
    Check (-not (Test-Path $changes) -and $out -match '#50 waits for #49 \(queued, same file ffi/src/sync\.rs\)') "a dry run prints the wait and changes nothing:`n$out"
    $one = @((New-Node 50 -Files @('ffi/src/sync.rs', 'x/y.rs')))
    @{ data = @{ repository = @{ pullRequests = @{ nodes = $one } } } } | ConvertTo-Json -Depth 10 | Set-Content -Encoding utf8 (Join-Path $dir 'list.json')
    $out = (& powershell -NoProfile -ExecutionPolicy Bypass -File $script) -join "`n"
    $lines = if (Test-Path $changes) { @(Get-Content $changes) } else { @() }
    Check (@($lines -match '^pr merge 50 ').Count -eq 1 -and -not ($out -match 'waits')) "with #49 gone, #50 is queued on the next run:`n$out"

    # #2686: two cleared PRs that change one source file: only the older is queued, the newer waits for it.
    $recent = [datetime]::UtcNow.AddHours(-1).ToString('o')
    $ov = @(
        (New-Node 80 -Files @('core/crates/x/src/lib.rs')),                                  # older: queued
        (New-Node 81 -Files @('core/crates/x/src/lib.rs', 'docs/a.md')),                     # same file: waits for #80
        (New-Node 86 -Files @('t/a.rs')),                                                    # CI red: merge.ps1 refuses it
        (New-Node 87 -Files @('t/a.rs')),                                                    # waits for #86
        (New-Node 88 -Files @('t/a.rs')),                                                    # waits for #86, not for #87
        (New-Node 89 -Draft $true -Files @('h/a.rs')),                                       # a draft holds nobody
        (New-Node 90 -Labels @('fleet', 'review-cleared', 'hold') -Files @('h/a.rs')),       # held holds nobody
        (New-Node 91 -Removed @(@{ createdAt = '2026-11-28T20:20:00Z'; reason = 'failed_checks' }) -Files @('h/a.rs')),  # ejected since clearance
        (New-Node 92 -Files @('h/a.rs')),                                                    # not cleared
        (New-Node 93 -Files @('h/a.rs'))                                                     # queued
    )
    @{ data = @{ repository = @{ pullRequests = @{ nodes = $ov } } } } | ConvertTo-Json -Depth 10 | Set-Content -Encoding utf8 (Join-Path $dir 'list.json')
    foreach ($n in (@(80, 81) + @(86..93))) { Write-Pr $n }
    Write-Pr 86 -Ci 'FAILURE'
    foreach ($n in 80, 81, 86, 87, 88, 91, 93) { Write-Status (Head $n) -At $recent }
    Write-Status (Head 91)                       # cleared long before its ejection
    Remove-Item -LiteralPath $changes -ErrorAction SilentlyContinue
    $out = (& powershell -NoProfile -ExecutionPolicy Bypass -File $script) -join "`n"
    $lines = if (Test-Path $changes) { @(Get-Content $changes) } else { @() }
    $merged = @($lines | Where-Object { $_ -match '^pr merge (\d+)' -and $_ -notmatch '--disable-auto' } | ForEach-Object { ($_ -split ' ')[2] })
    Check (($merged -join ',') -eq '80,93') "only the older of two overlapping cleared PRs is queued (got '$($merged -join ',')'):`n$out"
    # #80 is queued by this run, so #2361's rule (which runs first) is the one that holds #81; the overlap rule
    # speaks when the older PR is only cleared and not queued (#86, #101 below).
    Check ($out -match '#81 waits for #80 \(queued, same file core/crates/x/src/lib\.rs\)') "the newer PR prints its wait:`n$out"
    Check ($out -match '#87 waits for #86, overlapping files' -and $out -match '#88 waits for #86, overlapping files' -and $out -notmatch '#88 waits for #87') "a refused older PR still holds the newer ones, all naming the oldest:`n$out"
    Check ($out -notmatch '#93 waits') "a draft, a hold, an ejected and an uncleared candidate hold nobody:`n$out"
    foreach ($n in 81, 87, 88) { Check (@($lines -match "^pr comment $n ").Count -eq 1 -and @($lines -match "^pr merge $n ").Count -eq 0) "#$n gets one note and is never merged" }
    # The notes stay once per head; a dry run changes nothing; the run after #86 is gone queues #87 and #88's wait moves on.
    foreach ($n in 81, 87, 88) {
        @{ comments = @(@{ body = "**auto-queue:** ...`n`n<!-- auto-queue-wait $(Head $n) -->" }) } | ConvertTo-Json -Depth 4 | Set-Content -Encoding utf8 (Join-Path $dir "comments-$n.json")
    }
    Remove-Item -LiteralPath $changes -ErrorAction SilentlyContinue
    $out = (& powershell -NoProfile -ExecutionPolicy Bypass -File $script) -join "`n"
    $lines = if (Test-Path $changes) { @(Get-Content $changes) } else { @() }
    Check (@($lines -match '^pr comment (81|87|88) ').Count -eq 0 -and $out -match '#81 waits for #80') "no second wait note for the same head:`n$($lines -join "`n")"
    $pair = @((New-Node 86 -Files @('t/a.rs')), (New-Node 87 -Files @('t/a.rs')))
    @{ data = @{ repository = @{ pullRequests = @{ nodes = $pair } } } } | ConvertTo-Json -Depth 10 | Set-Content -Encoding utf8 (Join-Path $dir 'list.json')
    Remove-Item -LiteralPath $changes, (Join-Path $dir 'comments-87.json') -ErrorAction SilentlyContinue
    $out = (& powershell -NoProfile -ExecutionPolicy Bypass -File $script -DryRun) -join "`n"
    Check ($out -match '#87 waits for #86, overlapping files' -and -not (Test-Path $changes)) "a dry run prints the wait and posts nothing:`n$out"
    $solo = @((New-Node 87 -Files @('t/a.rs')))
    @{ data = @{ repository = @{ pullRequests = @{ nodes = $solo } } } } | ConvertTo-Json -Depth 10 | Set-Content -Encoding utf8 (Join-Path $dir 'list.json')
    $out = (& powershell -NoProfile -ExecutionPolicy Bypass -File $script) -join "`n"
    $lines = if (Test-Path $changes) { @(Get-Content $changes) } else { @() }
    Check (@($lines -match '^pr merge 87 ').Count -eq 1 -and $out -notmatch 'waits') "with #86 gone, #87 is queued on that run:`n$out"

    # Review of #2703, finding 1: an older PR armed for auto-merge but not in the queue yet (#120, checks running) holds a newer
    # cleared one on the same file (#121). Finding 2: an older PR that depends on the newer one (#122 on #123) holds nobody.
    $depBody = "Closes #50`n$SR`nDepends on #123"
    $ar = @(
        (New-Node 120 -Auto $armed -Commit $before -Files @('k/a.rs')),                      # armed, not queued
        (New-Node 121 -Files @('k/a.rs')),                                                   # waits for #120
        (New-Node 122 -Body $depBody -Files @('m/b.rs')),                                    # older, but depends on #123
        (New-Node 123 -Files @('m/b.rs'))                                                    # not held by #122: queued
    )
    @{ data = @{ repository = @{ pullRequests = @{ nodes = $ar } } } } | ConvertTo-Json -Depth 10 | Set-Content -Encoding utf8 (Join-Path $dir 'list.json')
    '{"state":"open","pull_request":{"merged_at":null}}' | Set-Content (Join-Path $dir 'issue-mailcrane_mailcrane-123.json')
    foreach ($n in 120, 121, 123) { Write-Pr $n; Write-Status (Head $n) -At $recent }
    Write-Pr 122 -Body $depBody; Write-Status (Head 122) -At $recent
    Remove-Item -LiteralPath $changes -ErrorAction SilentlyContinue
    $out = (& powershell -NoProfile -ExecutionPolicy Bypass -File $script) -join "`n"
    $lines = if (Test-Path $changes) { @(Get-Content $changes) } else { @() }
    $merged = @($lines | Where-Object { $_ -match '^pr merge (\d+)' -and $_ -notmatch '--disable-auto' } | ForEach-Object { ($_ -split ' ')[2] })
    Check ($out -match '#121 waits for #120' -and $merged -notcontains '121') "an armed, unqueued older PR holds the newer one on its file (got '$($merged -join ',')'):`n$out"
    Check ($merged -contains '123' -and $out -notmatch '#123 waits') "an older PR that depends on the newer one does not hold it (got '$($merged -join ',')'):`n$out"

    # #2435: past GraphQL's 100 files, the full list is read from the REST API and decides, so a long PR with no android/
    # file needs no QA pass (#2423 was disarmed at 116 files), and one with an android/ file anywhere in it still does.
    $first100 = @(1..100 | ForEach-Object { "core/f$_.rs" })
    $armedNode = @{ Auto = @{ enabledAt = '2026-11-28T20:00:00Z' } }
    $long = @(
        (New-Node 70 @armedNode -Files $first100 -Total 116),                                  # no android/ in the full list
        (New-Node 71 @armedNode -Files $first100 -Total 116),                                  # one android/ file at position 110
        (New-Node 72 @armedNode -Files $first100 -Total 116),                                  # the REST read fails
        (New-Node 73 @armedNode -Files $first100 -Total 116),                                  # the REST read comes back short
        (New-Node 74 @armedNode -Files $first100 -Total 116),                                  # a rename out of android/
        (New-Node 75 @armedNode -Files $first100 -Total 3001),                                 # past the REST list's 3000-file cap
        (New-Node 76 @armedNode -Files $first100 -Total 116 -Base 'website'),                  # website: unchanged, no read
        (New-Node 77 @armedNode -Files $first100)                                              # exactly 100: no read
    )
    @{ data = @{ repository = @{ pullRequests = @{ nodes = $long } } } } | ConvertTo-Json -Depth 10 | Set-Content -Encoding utf8 (Join-Path $dir 'list.json')
    foreach ($n in 70..77) { Write-Status (Head $n); Write-Pr $n }
    $core116 = @(1..116 | ForEach-Object { "core/f$_.rs" })
    $core116 -join "`n" | Set-Content (Join-Path $dir 'files-70.txt')
    (@($core116[0..108]) + @('android/app/src/main/A.kt') + @($core116[110..114])) -join "`n" | Set-Content (Join-Path $dir 'files-71.txt')
    'x' | Set-Content (Join-Path $dir 'files-72.fail')
    @($core116[0..104]) -join "`n" | Set-Content (Join-Path $dir 'files-73.txt')
    (@($core116[0..108]) + @("core/x.kt`trenamed`tandroid/app/src/main/x.kt") + @($core116[110..114])) -join "`n" | Set-Content (Join-Path $dir 'files-74.txt')
    @(1..3000 | ForEach-Object { "core/g$_.rs" }) -join "`n" | Set-Content (Join-Path $dir 'files-75.txt')
    Remove-Item -LiteralPath $changes, (Join-Path $dir 'rest-files.txt') -ErrorAction SilentlyContinue
    $out = (& powershell -NoProfile -ExecutionPolicy Bypass -File $script) -join "`n"
    $lines = if (Test-Path $changes) { @(Get-Content $changes) } else { @() }
    $rest = if (Test-Path (Join-Path $dir 'rest-files.txt')) { @(Get-Content (Join-Path $dir 'rest-files.txt')) } else { @() }
    Check ($out -match '#70 skipped: already queued' -and @($lines -match '^(pr (merge|comment) 70 |dequeue id=PR_node_70)').Count -eq 0) "116 files with none under android/ need no QA pass:`n$out"
    Check ($out -match "#71 disarmed: QA hasn't passed its head" -and @($lines -match '^pr merge 71 .*--disable-auto').Count -eq 1) "an android/ file at position 110 needs QA:`n$out"
    Check ($out -match "#72 disarmed: QA hasn't passed its head" -and @($lines -match '^pr merge 72 .*--disable-auto').Count -eq 1) "a failed REST read fails closed:`n$out"
    Check ($out -match "#73 disarmed: QA hasn't passed its head" -and @($lines -match '^pr merge 73 .*--disable-auto').Count -eq 1) "a short REST read fails closed:`n$out"
    Check ($out -match "#74 disarmed: QA hasn't passed its head" -and @($lines -match '^pr merge 74 .*--disable-auto').Count -eq 1) "a file moved out of android/ needs QA (previous_filename):`n$out"
    Check ($out -match "#75 disarmed: QA hasn't passed its head" -and @($lines -match '^pr merge 75 .*--disable-auto').Count -eq 1) "3001 files, 3000 listed by the REST read: fails closed:`n$out"
    Check ($out -match '#76 skipped: already queued' -and @($lines -match '^pr (merge|comment) 76 ').Count -eq 0) "a website PR is unchanged:`n$out"
    Check ($out -match '#77 skipped: already queued' -and @($lines -match '^pr (merge|comment) 77 ').Count -eq 0) "exactly 100 files: no QA pass needed:`n$out"
    # The body rules (Get-ArmedProblems) read the list for the Self-review line too, so a PR of more than 100 files is read
    # twice, a website one once; one of 100 or fewer, never.
    $perPr = @{}; foreach ($c in $rest) { if ($c -match '/pulls/(\d+)/files$') { $perPr[[int]$Matches[1]] = 1 + [int]$perPr[[int]$Matches[1]] } }
    Check ((@(70..77 | ForEach-Object { "$_=$([int]$perPr[$_])" }) -join ',') -eq '70=2,71=2,72=2,73=2,74=2,75=2,76=1,77=0') "the REST list is read only for a PR with more than 100 files (got '$((@(70..77 | ForEach-Object { "$_=$([int]$perPr[$_])" })) -join ',')')"
} finally {
    Remove-Item Env:\AUTO_QUEUE_GH, Env:\MERGE_PS1_GH, Env:\MERGE_FLEET_ACCOUNT, Env:\FAKE_DIR -ErrorAction SilentlyContinue
    Remove-Item -Recurse -Force -LiteralPath $dir -ErrorAction SilentlyContinue
}
if ($failed -gt 0) { exit 1 }
Write-Host 'ok'
exit 0
