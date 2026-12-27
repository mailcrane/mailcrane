<#
.SYNOPSIS
Tests merge.ps1 (#628) against a fake `gh`: each refusal (draft, red CI, an
open thread, a wrong base, android/ without QA, the head moved, not the
fleet's PR, a conflict), a dry run, and a real queue with its reported state.

.EXAMPLE
scripts/fleet/merge.test.ps1
Prints "ok" and exits 0, or the failed checks and exits 1.
#>
$merge = Join-Path $PSScriptRoot 'merge.ps1'
$dir = Join-Path ([IO.Path]::GetTempPath()) "merge-test-$PID"
New-Item -ItemType Directory -Force $dir | Out-Null
$failed = 0

# The fake gh: answers from environment variables, and records a merge call.
$fake = Join-Path $dir 'gh.ps1'
Set-Content -LiteralPath $fake -Encoding utf8 -Value @'
$all = $args -join ' '
if ($args[0] -eq 'pr' -and $args[1] -eq 'view' -and $all -match '--json comments$') { $env:FAKE_COMMENTS; exit 0 }
if ($args[0] -eq 'pr' -and $args[1] -eq 'comment') {
    if ($env:FAKE_COMMENT_FAIL) { exit 1 }
    Add-Content -LiteralPath (Join-Path $env:FAKE_DIR 'comment.txt') -Value $all
    'https://github.com/mailcrane/mailcrane/pull/7#issuecomment-1'; exit 0
}
if ($args[0] -eq 'pr' -and $args[1] -eq 'view') { $env:FAKE_PR; exit 0 }
if ($args[0] -eq 'api' -and $args[1] -eq 'user') { 'fleet-account'; exit 0 }
if ($args[0] -eq 'issue' -and $args[1] -eq 'list' -and $all -match 'release-window') { if ($env:FAKE_WINDOW -eq 'fail') { exit 1 }; if ($env:FAKE_WINDOW -eq 'noisy') { "A new release of gh is available`n0"; exit 0 }; if ($env:FAKE_WINDOW) { $env:FAKE_WINDOW } else { '0' }; exit 0 }
if ($args[0] -eq 'api' -and $args[1] -match '^repos/.+/actions/runs/(\d+)$') {
    # FAKE_RUN_PATH answers every run; FAKE_RUN_PATH_<id> one run; FAKE_RUN_FAIL makes the lookup fail (#2531).
    if ($env:FAKE_RUN_FAIL) { exit 1 }
    $one = [Environment]::GetEnvironmentVariable("FAKE_RUN_PATH_$($Matches[1])")
    if ($env:FAKE_RUN_PATH) { $env:FAKE_RUN_PATH } elseif ($one) { $one } else { '.github/workflows/ci.yml' }
    exit 0
}
if ($args[0] -eq 'api' -and $args[1] -match '^repos/.+/actions/runs/4242/jobs') { $env:FAKE_JOBS; exit 0 }
if ($args[0] -eq 'api' -and $args[1] -eq '--paginate' -and $args[2] -match '^repos/.+/commits/.+/check-runs\?check_name=') {
    Add-Content -LiteralPath (Join-Path $env:FAKE_DIR 'checkruns.txt') -Value $args[2]
    if ($env:FAKE_CHECKRUNS_FAIL) { exit 1 }
    $env:FAKE_CHECKRUNS; exit 0
}
if ($args[0] -eq 'api' -and $args[1] -match '^repos/.+/commits/.+/statuses') { $env:FAKE_STATUSES; exit 0 }
if ($args[0] -eq 'api' -and $args[1] -match '^repos/.+/contents/scripts/fleet/self-review\.pattern\?ref=main$') { if ($null -eq $env:FAKE_MAIN_PATTERN) { exit 1 }; $env:FAKE_MAIN_PATTERN; exit 0 }
if ($args[0] -eq 'api' -and $args[1] -match '^repos/.+/issues/(\d+)$') {
    if ($Matches[1] -eq '99') { '{"state":"open"}' } elseif ($Matches[1] -eq '97') { '{"state":"closed","pull_request":{"merged_at":null}}' } else { '{"state":"closed"}' }
    exit 0
}
if ($args[0] -eq 'api' -and $args[1] -eq '--paginate' -and $args[2] -match '^repos/.+/pulls/\d+/files$') { if ($env:FAKE_PR_FILES_FAIL) { exit 1 }; $env:FAKE_PR_FILES; exit 0 }
if ($args[0] -eq 'api' -and $args[1] -eq 'graphql' -and $all -match 'reviewThreads') { $env:FAKE_THREADS; exit 0 }
if ($args[0] -eq 'api' -and $args[1] -eq 'graphql' -and $all -match 'mergeQueueEntry') { $env:FAKE_STATE; exit 0 }
if ($args[0] -eq 'pr' -and $args[1] -eq 'merge' -and $env:FAKE_MERGE_FAIL) {
    Write-Error -Message $env:FAKE_MERGE_FAIL
    exit 1
}
if ($args[0] -eq 'pr' -and $args[1] -eq 'merge') {
    Set-Content -LiteralPath (Join-Path $env:FAKE_DIR 'merged.txt') -Value $all
    exit 0
}
exit 1
'@

# Review's clearance of the head, as GitHub lists commit statuses (newest first; #690).
$cleared = '[{"context":"mailbot-review/cleared","state":"success","created_at":"2026-11-28T20:00:00Z","creator":{"login":"fleet-account"}}]'

# QA's pass on the head (#762), and both statuses together.
$qaOk = '[{"context":"mailbot-qa/passed","state":"success","description":"verified","created_at":"2026-11-28T20:05:00Z","creator":{"login":"fleet-account"}}]'
$clearedAndQa = $qaOk.TrimEnd(']') + ',' + $cleared.TrimStart('[')

function New-Pr {
    param([bool] $Draft = $false, [string] $Base = 'main', [string[]] $Labels = @('fleet'),
        [string] $Author = 'fleet-account', [string] $Ci = 'SUCCESS', [string[]] $Files = @('core/src/lib.rs'),
        [string] $Mergeable = 'MERGEABLE', [string] $State = 'OPEN', [string] $Checks = 'ci-ok', [string] $Body = 'Self-review: done (2 findings, 2 fixed)',
        [object[]] $Others = @(), [object[]] $CiRuns = $null, [switch] $RawBody, [int] $ChangedFiles = -1,
        # The issues GitHub will close on merge (#1516): a number in this repository, or "owner/name#n".
        [object[]] $Closing = @())
    # merge.ps1 refuses a body that names no issue (#1075): fixtures that aren't about that get a No issue line.
    if (-not $RawBody -and $Body -notmatch '(?i)(closes|fixes|resolves|part of|no issue)') { $Body = "$Body`nNo issue: a test fixture" }
    [pscustomobject]@{
        number = 7; state = $State; isDraft = $Draft; baseRefName = $Base
        headRefOid = 'abcdef1234567890abcdef1234567890abcdef12'
        labels = @($Labels | ForEach-Object { @{ name = $_ } })
        author = @{ login = $Author }
        files = @($Files | ForEach-Object { @{ path = $_ } })
        statusCheckRollup = @(@{ name = 'linux'; conclusion = 'SUCCESS' }) + $(if ($CiRuns) {
                # A rollup ci-ok counts only from ci.yml (#2531): one without a run url gets the default run's.
                @($CiRuns | ForEach-Object { if ($_.name -eq 'ci-ok' -and -not $_.detailsUrl) { $_ + @{ detailsUrl = 'https://github.com/mailcrane/mailcrane/actions/runs/4242/job/1' } } else { $_ } })
            } else { @(
                    @{ name = $Checks; conclusion = $Ci; detailsUrl = 'https://github.com/mailcrane/mailcrane/actions/runs/4242/job/1' },
                    @{ name = $Checks; conclusion = 'SUCCESS' }) }) + $Others
        mergeable = $Mergeable; body = $Body; changedFiles = $(if ($ChangedFiles -ge 0) { $ChangedFiles } else { @($Files).Count })
        closingIssuesReferences = @($Closing | ForEach-Object {
                $o, $n, $num = if ("$_" -match '^([^/]+)/([^#]+)#(\d+)$') { $Matches[1], $Matches[2], [int]$Matches[3] } else { 'mailcrane', 'mailcrane', [int]$_ }
                @{ number = $num; repository = @{ name = $n; owner = @{ login = $o } } }
            })
    } | ConvertTo-Json -Depth 5 -Compress
}

# Runs merge.ps1 in this process (#2967): a powershell child per case cost about 1 s each (process start,
# loading the script and its six dot-sourced files), 155 s over 157 cases. `exit` in a script run with `&`
# ends only that script and sets $LASTEXITCODE, as `-File` would; a terminating error is exit 1, as `-File`
# gives. The arguments are the ones a command line would hold, so each -Name is bound to the value after it
# (a switch takes none): an array splat would pass '-DryRun' as a plain string.
function Invoke-MergeScript([string[]] $Arguments, [switch] $Child) {
    if ($Child) {
        $o = (& powershell -NoProfile -File $merge @Arguments) -join "`n"
        return $o
    }
    $switches = (Get-Command -Name $merge).Parameters.Values | Where-Object { $_.SwitchParameter } | ForEach-Object { $_.Name }
    $bound = @{}
    for ($i = 0; $i -lt $Arguments.Count; $i++) {
        $name = $Arguments[$i].TrimStart('-')
        if ($switches -contains $name) { $bound[$name] = $true; continue }
        if (-not (Get-Command -Name $merge).Parameters.ContainsKey($name) -or $i + 1 -ge $Arguments.Count) {
            throw "Invoke-MergeScript: '$($Arguments[$i])' is not a parameter of merge.ps1 with a value after it"
        }
        $bound[$name] = $Arguments[++$i]
    }
    $global:LASTEXITCODE = 0
    # Stdout only, as the child's was (the information stream is what Write-Host prints to stdout).
    $out = @()
    try {
        & $merge @bound 6>&1 2>$null 3>$null 4>$null 5>$null | ForEach-Object { $out += "$_" }
    } catch {
        $out += $_.Exception.Message
        $global:LASTEXITCODE = 1
    }
    return $out -join "`n"
}

function Test-Merge([string] $What, [string] $Pr, [int] $Code, [string] $Expect, [string[]] $Extra = @(),
    [string] $Threads = '0', [string] $State = '{"state":"OPEN","mergeQueueEntry":{"state":"QUEUED","position":2},"autoMergeRequest":null}',
    [string] $Statuses = $cleared, [switch] $Child) {
    $env:MERGE_PS1_GH = $fake
    $env:FAKE_STATUSES = $Statuses
    $env:FAKE_DIR = $dir
    $env:FAKE_PR = $Pr
    $env:FAKE_THREADS = $Threads
    $env:FAKE_STATE = $State
    Remove-Item -LiteralPath (Join-Path $dir 'merged.txt'), (Join-Path $dir 'comment.txt'), (Join-Path $dir 'checkruns.txt') -ErrorAction SilentlyContinue
    if ($Extra -notcontains '-ReviewedHead') { $Extra = @('-ReviewedHead', 'abcdef1') + $Extra }
    $out = Invoke-MergeScript (@('-Pr', '7') + $Extra) -Child:$Child
    $script:lastOut = $out
    $exit = $LASTEXITCODE
    $queued = Test-Path -LiteralPath (Join-Path $dir 'merged.txt')
    if ($exit -ne $Code -or $out -notmatch $Expect -or ($Code -eq 2 -and $queued)) {
        Write-Host "FAIL: $What (exit $exit, queued $queued):`n$out" -ForegroundColor Red
        $script:failed++
    }
}

try {
    # #690: review clears a head with a commit status; only the newest for the context counts.
    # A few cases run in a real `powershell -NoProfile -File` child, the way the fleet runs it (the other cases run in
    # this process, #2967): a refusal, a dry run that passes, and an error.
    Test-Merge 'own process: no clearance status' (New-Pr) 2 "review hasn't cleared this head: no mailbot-review/cleared status" -Statuses '[]' -Child
    Test-Merge 'own process: dry run passes' (New-Pr) 0 'passes every check \(dry run' -Extra @('-DryRun') -Child
    Test-Merge 'no clearance status' (New-Pr) 2 "review hasn't cleared this head: no mailbot-review/cleared status" -Statuses '[]'
    Test-Merge 'clearance set by someone else' (New-Pr) 2 "review hasn't cleared this head" -Statuses '[{"context":"mailbot-review/cleared","state":"success","created_at":"2026-11-28T20:00:00Z","creator":{"login":"an-outsider"}}]'
    Test-Merge 'clearance taken back' (New-Pr) 2 "review hasn't cleared this head" -Statuses ('[{"context":"mailbot-review/cleared","state":"failure","created_at":"2026-11-28T20:10:00Z","creator":{"login":"fleet-account"}},' +
        '{"context":"mailbot-review/cleared","state":"success","created_at":"2026-11-28T20:00:00Z","creator":{"login":"fleet-account"}}]')
    Test-Merge 'another context is not a clearance' (New-Pr) 2 "review hasn't cleared" -Statuses '[{"context":"ci/other","state":"success","created_at":"2026-11-28T20:00:00Z","creator":{"login":"fleet-account"}}]'
    # Into website: the build check, only site files, squash-merged.
    Test-Merge 'website: outside the site' (New-Pr -Base 'website' -Checks 'build' -Files @('website/index.html', 'core/x.rs')) 2 'outside website/, docs/changelog.d/ and \.github/workflows/website\.yml \(core/x.rs\)' -Statuses $cleared
    Test-Merge 'website: no build check' (New-Pr -Base 'website' -Files @('website/index.html')) 2 'build on the head is missing'
    Test-Merge 'website: merged' (New-Pr -Base 'website' -Checks 'build' -Files @('website/index.html', 'docs/changelog.d/9.docs.md')) 0 'is merged' -State '{"state":"MERGED","mergeQueueEntry":null,"autoMergeRequest":null}'
    $call = Get-Content -LiteralPath (Join-Path $dir 'merged.txt') -ErrorAction SilentlyContinue
    if ("$call" -notmatch '--squash --match-head-commit abcdef1234567890' -or "$call" -match '--auto') {
        Write-Host "FAIL: the website merge call was '$call'" -ForegroundColor Red
        $failed++
    }
    # #1145: the site's own build workflow (only on the website branch) may change with the site; no other workflow.
    # Its own build check can't vouch for it, so only the lead's -AllowWorkflow lets it merge (auto-queue never does).
    Test-Merge 'website: the site build workflow, by the lead' (New-Pr -Base 'website' -Checks 'build' -Files @('website/index.html', '.github/workflows/website.yml')) 0 'passes every check \(dry run' -Extra @('-DryRun', '-AllowWorkflow', '-AskedBy', 'mailbot.lead', '-Ref', '#1145')
    Test-Merge 'website: the site build workflow, without the lead' (New-Pr -Base 'website' -Checks 'build' -Files @('website/index.html', '.github/workflows/website.yml')) 2 'the lead reads it and merges with -AllowWorkflow'
    Test-Merge 'website: another workflow' (New-Pr -Base 'website' -Checks 'build' -Files @('website/index.html', '.github/workflows/ci.yml')) 2 'and \.github/workflows/website\.yml \(\.github/workflows/ci\.yml\)' -Extra @('-AllowWorkflow', '-AskedBy', 'mailbot.lead', '-Ref', '#1145')
    Test-Merge 'website: a lookalike path' (New-Pr -Base 'website' -Checks 'build' -Files @('.github/workflows/website.yml.bak')) 2 'website\.yml \(\.github/workflows/website\.yml\.bak\)' -Extra @('-AllowWorkflow', '-AskedBy', 'mailbot.lead', '-Ref', '#1145')
    Test-Merge 'website: another case is outside' (New-Pr -Base 'website' -Checks 'build' -Files @('Website/index.html')) 2 '\(Website/index\.html\)'
    Test-Merge 'website: a cut-short file list' (New-Pr -Base 'website' -Checks 'build' -Files @('website/index.html') -ChangedFiles 120) 2 "more than the 1 gh listed"
    # #2300: -AllowWorkflow needs -AskedBy and -Ref, checked before any gh call, a dry run included, and leaves a comment.
    $wfPr = New-Pr -Base 'website' -Checks 'build' -Files @('website/index.html', '.github/workflows/website.yml')
    $wfOk = @('-AllowWorkflow', '-AskedBy', 'mailbot.lead', '-Ref', '#2300')
    $wfMerged = '{"state":"MERGED","mergeQueueEntry":null,"autoMergeRequest":null}'
    Test-Merge 'allow-workflow: neither flag' $wfPr 2 '(?s)-AllowWorkflow needs -AskedBy.*-Ref' -Extra @('-AllowWorkflow')
    Test-Merge 'allow-workflow: no -Ref' $wfPr 2 '-AllowWorkflow needs -AskedBy <seat> and -Ref' -Extra @('-AllowWorkflow', '-AskedBy', 'mailbot.lead')
    Test-Merge 'allow-workflow: no -AskedBy' $wfPr 2 '-AllowWorkflow needs -AskedBy <seat> and -Ref' -Extra @('-AllowWorkflow', '-Ref', '#1')
    Test-Merge 'allow-workflow: a dry run needs them too' $wfPr 2 '-AllowWorkflow needs -AskedBy' -Extra @('-DryRun', '-AllowWorkflow')
    foreach ($bad in 'lead', 'mailbot.Lead', "mailbot.lead`nx", ('mailbot.' + ('a' * 31)), '@someone') {
        Test-Merge "allow-workflow: bad -AskedBy '$($bad -replace "`n", '\n')'" $wfPr 2 '-AskedBy must be a seat name like mailbot\.lead' -Extra @('-AllowWorkflow', '-AskedBy', $bad, '-Ref', '#1')
    }
    foreach ($bad in ('a' * 81), 'two words', "line`nbreak", '@someone') {
        Test-Merge "allow-workflow: bad -Ref '$($bad -replace "`n", '\n')'" $wfPr 2 '-Ref must be 1 to 80 characters' -Extra @('-AllowWorkflow', '-AskedBy', 'mailbot.lead', '-Ref', $bad)
    }
    Test-Merge 'allow-workflow: a 80-character ref is fine' $wfPr 0 'passes every check \(dry run' -Extra @('-DryRun', '-AllowWorkflow', '-AskedBy', 'mailbot.lead', '-Ref', ('a' * 80))
    if (Test-Path -LiteralPath (Join-Path $dir 'comment.txt')) { Write-Host 'FAIL: a dry run posted a comment' -ForegroundColor Red; $failed++ }
    $env:FAKE_COMMENTS = '{"comments":[]}'
    Test-Merge 'allow-workflow: merged, the record is posted' $wfPr 0 'recorded -AllowWorkflow on #7 \(asked by mailbot\.lead, ref #2300\)' -Extra $wfOk -State $wfMerged
    $posted = @(Get-Content -LiteralPath (Join-Path $dir 'comment.txt') -ErrorAction SilentlyContinue)
    if ($posted.Count -ne 1 -or "$($posted[0])" -notmatch '^pr comment 7 --repo mailcrane/mailcrane --body \*\*mailbot\.lead:\*\* merged with -AllowWorkflow, asked by mailbot\.lead, ref #2300 ') {
        Write-Host "FAIL: the record comment was '$($posted -join ' | ')'" -ForegroundColor Red; $failed++
    }
    # Once: a comment by the fleet account with the same ref is there, so nothing more is posted.
    $env:FAKE_COMMENTS = '{"comments":[{"author":{"login":"fleet-account"},"body":"**mailbot.lead:** merged with -AllowWorkflow, asked by mailbot.lead, ref #2300 (earlier)"}]}'
    Test-Merge 'allow-workflow: already recorded' $wfPr 0 'already recorded on #7' -Extra $wfOk -State $wfMerged
    if (Test-Path -LiteralPath (Join-Path $dir 'comment.txt')) { Write-Host 'FAIL: a second record was posted' -ForegroundColor Red; $failed++ }
    # The same words by someone else are no record.
    $env:FAKE_COMMENTS = '{"comments":[{"author":{"login":"outsider"},"body":"**mailbot.lead:** merged with -AllowWorkflow, asked by mailbot.lead, ref #2300"}]}'
    Test-Merge 'allow-workflow: a forged record is no record' $wfPr 0 'recorded -AllowWorkflow on #7' -Extra $wfOk -State $wfMerged
    $env:FAKE_COMMENTS = '{"comments":[]}'
    # No website.yml in the diff: the flag does nothing, so no comment.
    Test-Merge 'allow-workflow: a PR without website.yml posts nothing' (New-Pr -Base 'website' -Checks 'build' -Files @('website/index.html')) 0 'is merged' -Extra $wfOk -State $wfMerged
    if (Test-Path -LiteralPath (Join-Path $dir 'comment.txt')) { Write-Host 'FAIL: a PR without website.yml got a comment' -ForegroundColor Red; $failed++ }
    # A refused merge (a red check) and a failed one post nothing.
    Test-Merge 'allow-workflow: a refused merge posts nothing' (New-Pr -Base 'website' -Checks 'build' -Ci 'FAILURE' -Files @('website/index.html', '.github/workflows/website.yml')) 2 'build on the head is failure' -Extra $wfOk
    if (Test-Path -LiteralPath (Join-Path $dir 'comment.txt')) { Write-Host 'FAIL: a refused merge got a comment' -ForegroundColor Red; $failed++ }
    $env:FAKE_MERGE_FAIL = 'boom'
    Test-Merge 'allow-workflow: a failed merge posts nothing' $wfPr 1 'gh pr merge failed' -Extra $wfOk
    Remove-Item Env:\FAKE_MERGE_FAIL
    if (Test-Path -LiteralPath (Join-Path $dir 'comment.txt')) { Write-Host 'FAIL: a failed merge got a comment' -ForegroundColor Red; $failed++ }
    # The state read failing after the merge doesn't lose the record (a rerun is refused: the PR is merged).
    Test-Merge 'allow-workflow: the state read fails after the merge' $wfPr 1 "merge was requested, but its state couldn't be read" -Extra $wfOk -State ''
    if (-not (Test-Path -LiteralPath (Join-Path $dir 'comment.txt'))) { Write-Host 'FAIL: no record after a failed state read' -ForegroundColor Red; $failed++ }
    # A comment that can't be posted leaves the merge standing and says so.
    $env:FAKE_COMMENT_FAIL = '1'
    Test-Merge 'allow-workflow: the comment fails after the merge' $wfPr 0 'merged with -AllowWorkflow but the record comment could not be posted' -Extra $wfOk -State $wfMerged
    Remove-Item Env:\FAKE_COMMENT_FAIL
    # A main PR never takes the flag's path (auto-queue never passes it; the flag only matters into website).
    Test-Merge 'allow-workflow: into main it posts nothing' (New-Pr) 0 'merge: #7' -Extra $wfOk -State '{"state":"OPEN","mergeQueueEntry":{"state":"QUEUED","position":1},"autoMergeRequest":null}'
    if (Test-Path -LiteralPath (Join-Path $dir 'comment.txt')) { Write-Host 'FAIL: a main PR got a -AllowWorkflow comment' -ForegroundColor Red; $failed++ }
    # auto-queue never passes the flag.
    if ((Get-Content -Raw -LiteralPath (Join-Path $PSScriptRoot 'auto-queue.ps1')) -match 'AllowWorkflow') { Write-Host 'FAIL: auto-queue.ps1 mentions -AllowWorkflow' -ForegroundColor Red; $failed++ }
    # #647: every "Depends on" number must be a merged PR or a closed issue.
    # #981: no self-review line, no queue; docs-only PRs are exempt; the template's placeholder isn't a value.
    Test-Merge 'no self-review line' (New-Pr -Body "Closes #50`nOwner: mailbot.dev1") 2 "its body has no 'Self-review: done"
    # #1620: the refusal gives the form with a level, the documented order (fix, then fill in, before the first push) and says the pattern copy may be stale.
    $env:FAKE_MAIN_PATTERN = (Get-Content -Raw -LiteralPath (Join-Path $PSScriptRoot 'self-review.pattern')).Trim()
    Test-Merge 'self-review refusal text: the form with a level, the order, no stale hint without a line' (New-Pr -Body "Closes #50`nOwner: mailbot.dev1") 2 "^(?!(?s).*checkout's pattern copy)(?s).*Self-review: done \(<level>, <n> findings, <m> fixed\)' line of its own.*without a level is accepted.*BEFORE you push"
    Remove-Item Env:\FAKE_MAIN_PATTERN
    Test-Merge 'the template placeholder' (New-Pr -Body 'Self-review: done (<n> findings, <m> fixed)') 2 "its body has no 'Self-review: done"
    Test-Merge 'self-review recorded' (New-Pr -Body "Closes #50`n  Self-review: done (1 finding, 1 fixed)") 0 'passes every check \(dry run' -Extra @('-DryRun')
    # #2365: a body that starts with a byte order mark gets the verdict of the same body without it.
    $bomMark = [string][char]0xFEFF
    Test-Merge 'BOM, Closes on line 1' (New-Pr -Body "${bomMark}Closes #50`nSelf-review: done (1 finding, 1 fixed)") 0 'passes every check \(dry run' -Extra @('-DryRun')
    Test-Merge 'BOM, Self-review on line 1' (New-Pr -Body "${bomMark}Self-review: done (1 finding, 1 fixed)`nCloses #50") 0 'passes every check \(dry run' -Extra @('-DryRun')
    Test-Merge 'BOM and no self-review line' (New-Pr -Body "${bomMark}Closes #50`nOwner: mailbot.dev1") 2 "its body has no 'Self-review: done"
    Test-Merge 'BOM and no issue named' (New-Pr -RawBody -Body "${bomMark}Tidies.`nSelf-review: done (1 finding, 1 fixed)") 2 'names no issue'
    Test-Merge 'a docs-only PR needs no self-review line' (New-Pr -Body 'Closes #50' -Files @('docs/fleet.md', 'website/content/docs/faq.md', '.claude/agents/mailcrane-dev.md', 'docs/changelog.d/50.internal.md')) 0 'passes every check \(dry run' -Extra @('-DryRun')
    Test-Merge 'top-level .md files count as docs' (New-Pr -Body 'Closes #50' -Files @('README.md', 'docs/changelog.d/50.internal.md')) 0 'passes every check \(dry run' -Extra @('-DryRun')
    Test-Merge 'a line inside an HTML comment' (New-Pr -Body "Closes #50`n<!--`nSelf-review: done (4 findings, 4 fixed)`n-->") 2 "its body has no 'Self-review: done"
    Test-Merge 'docs and a script is not docs-only' (New-Pr -Body 'Closes #50' -Files @('docs/fleet.md', 'scripts/fleet/merge.ps1')) 2 "its body has no 'Self-review: done"
    # #1200: merge.ps1 and pr_checks.py's self-review check (both reading self-review.pattern) agree on every sample.
    $python = @(Get-Command python, python3 -ErrorAction SilentlyContinue | Where-Object { $_.Source -notmatch 'WindowsApps' } | ForEach-Object { $_.Source }) | Select-Object -First 1
    if (-not $python) { Write-Host 'FAIL: no python on PATH for the self-review agreement test' -ForegroundColor Red; $failed++ }
    else {
        $checks = Join-Path (Split-Path -Parent $PSScriptRoot) 'pr_checks.py'
        $samples = @(
            @{ Body = "Closes #50`nSelf-review: done (8 findings, 6 fixed)"; Ok = $true },
            @{ Body = "Closes #50`r`n  Self-review: done (1 finding, 0 fixed)`r`nkept one: see below"; Ok = $true },
            @{ Body = "Closes #50`nSelf-review:done(3 findings, 3 fixed)"; Ok = $true },
            @{ Body = "Closes #50`nSelf-review: done (8 findings, 6 fixed, 1 kept)"; Ok = $false },
            @{ Body = "Closes #50`nSelf-review: done (0 findings"; Ok = $false },
            @{ Body = "Closes #50`nSelf-review: done (<n> findings, <m> fixed)"; Ok = $false },
            @{ Body = "Closes #50`nNotes. Self-review: done (2 findings, 2 fixed)"; Ok = $false },
            @{ Body = "Closes #50`n<!--`nSelf-review: done (4 findings, 4 fixed)`n-->"; Ok = $false },
            @{ Body = "Closes #50`nSelf-review: done (2 findings, 2 fixed)`n<!-- remarks go below -->"; Ok = $true },
            # #1223: letter case counts in all three readers.
            @{ Body = "Closes #50`nself-review: done (2 findings, 2 fixed)"; Ok = $false },
            # #1615: an optional /code-review level before the numbers, in either case; the numbers stay required.
            @{ Body = "Closes #50`nSelf-review: done (high, 8 findings, 6 fixed)"; Ok = $true },
            @{ Body = "Closes #50`nSelf-review: done (High, 1 finding, 1 fixed)"; Ok = $true },
            @{ Body = "Closes #50`nSelf-review: done (medium, 0 findings, 0 fixed)"; Ok = $true },
            @{ Body = "Closes #50`nSelf-review: done (high, <n> findings, <m> fixed)"; Ok = $false },
            @{ Body = "Closes #50`nSelf-review: done (high 8 findings, 6 fixed)"; Ok = $false },
            @{ Body = "Closes #50`nSelf-review: done (8 findings, 6 fixed, high)"; Ok = $false },
            @{ Body = "Closes #50`nSelf-review: done (skipped, 0 findings, 0 fixed)"; Ok = $false }
        )
        $files = Join-Path $dir 'sr-files.txt'
        Set-Content -LiteralPath $files -Value 'core/src/lib.rs' -Encoding ascii
        $labels = Join-Path $dir 'sr-labels.json'
        Set-Content -LiteralPath $labels -Value '["fleet"]' -Encoding ascii
        foreach ($s in $samples) {
            $env:MERGE_PS1_GH = $fake; $env:FAKE_STATUSES = $cleared; $env:FAKE_DIR = $dir; $env:FAKE_THREADS = '0'
            $env:FAKE_PR = New-Pr -RawBody -Body $s.Body
            $env:FAKE_STATE = '{"state":"OPEN","mergeQueueEntry":null,"autoMergeRequest":null}'
            $mergeOut = Invoke-MergeScript @('-Pr', '7', '-ReviewedHead', 'abcdef1', '-DryRun')
            $mergeOk = $mergeOut -notmatch "its body has no 'Self-review: done"
            $bodyFile = Join-Path $dir 'sr-body.md'
            [IO.File]::WriteAllText($bodyFile, $s.Body)
            $null = & $python $checks self-review $bodyFile false $labels $files fleet-account 2>&1
            $checkOk = $LASTEXITCODE -eq 0
            if ($mergeOk -ne $s.Ok -or $checkOk -ne $s.Ok) {
                Write-Host "FAIL: self-review agreement on '$($s.Body -replace "`r?`n", '\n')': merge.ps1 ok=$mergeOk, pr_checks ok=$checkOk, want $($s.Ok)" -ForegroundColor Red
                $failed++
            }
        }
    }
    # #1223: a missing or empty self-review.pattern refuses instead of matching any body. Run from a copy of
    # the scripts without the real file.
    $copy = Join-Path $dir 'no-pattern'
    New-Item -ItemType Directory -Force $copy | Out-Null
    Copy-Item -Path (Join-Path $PSScriptRoot '*.ps1') -Destination $copy
    $realMerge = $merge
    try {
        $merge = Join-Path $copy 'merge.ps1'
        Test-Merge 'self-review.pattern missing' (New-Pr -Body "Closes #50`nSelf-review: done (2 findings, 2 fixed)") 2 'self-review.pattern is missing or empty'
        Test-Merge 'no pattern file, docs-only still passes' (New-Pr -Body 'Closes #50' -Files @('docs/fleet.md')) 0 'passes every check \(dry run' -Extra @('-DryRun')
        Set-Content -LiteralPath (Join-Path $copy 'self-review.pattern') -Value " `t" -Encoding ascii
        Test-Merge 'self-review.pattern only whitespace' (New-Pr -Body "Closes #50`nSelf-review: done (2 findings, 2 fixed)") 2 'self-review.pattern is missing or empty'
        Test-Merge 'whitespace-only pattern file, docs-only still passes' (New-Pr -Body 'Closes #50' -Files @('docs/fleet.md')) 0 'passes every check \(dry run' -Extra @('-DryRun')
        # #1620: main's copy of the pattern is the one that counts, not this checkout's (a PR branch may hold its own).
        $levelless = '^[ \t]*Self-review:[ \t]*done[ \t]*\([0-9]+ findings?, [0-9]+ fixed\)'
        $withLevel = (Get-Content -Raw -LiteralPath (Join-Path $PSScriptRoot 'self-review.pattern')).Trim()
        $high = "Closes #50`nSelf-review: done (high, 5 findings, 5 fixed)"
        Set-Content -LiteralPath (Join-Path $copy 'self-review.pattern') -Value $levelless -Encoding ascii
        $env:FAKE_MAIN_PATTERN = "$withLevel`r`n"
        Test-Merge 'stale local pattern copy without a level, main allows it: a level line passes (the main copy counts)' (New-Pr -Body $high) 0 'passes every check \(dry run' -Extra @('-DryRun')
        Set-Content -LiteralPath (Join-Path $copy 'self-review.pattern') -Value $withLevel -Encoding ascii
        $env:FAKE_MAIN_PATTERN = $levelless
        Test-Merge 'a PR branch that loosens the pattern gets nothing: main strict, local loose, a level line is refused' (New-Pr -Body $high) 2 "its body has no 'Self-review: done"
        Test-Merge 'main readable: no stale-copy note in the refusal' (New-Pr -Body $high) 2 "^(?!(?s).*checkout's pattern copy)"
        Remove-Item Env:\FAKE_MAIN_PATTERN
        Set-Content -LiteralPath (Join-Path $copy 'self-review.pattern') -Value $levelless -Encoding ascii
        Test-Merge 'main unreadable: the local file is used and the refusal says it may be stale' (New-Pr -Body $high) 2 "checkout's pattern copy, main's couldn't be read"
        Set-Content -LiteralPath (Join-Path $copy 'self-review.pattern') -Value $withLevel -Encoding ascii
        Test-Merge 'main unreadable: the local file still accepts a good line' (New-Pr -Body $high) 0 'passes every check \(dry run' -Extra @('-DryRun')
        $env:FAKE_MAIN_PATTERN = " `t"
        Set-Content -LiteralPath (Join-Path $copy 'self-review.pattern') -Value " `t" -Encoding ascii
        Test-Merge 'main and local both whitespace-only: refused as missing' (New-Pr -Body $high) 2 'self-review.pattern is missing or empty'
        Remove-Item Env:\FAKE_MAIN_PATTERN
    } finally { $merge = $realMerge }
    Test-Merge 'an open dependency' (New-Pr -Body "Closes #50`n`nDepends on #98, #99 and #96") 2 'it depends on #99, not merged or closed yet'
    # #1075: the body names its issue, outside HTML comments.
    Test-Merge 'no issue named' (New-Pr -RawBody -Body "Tidies the parser.`nSelf-review: done (1 finding, 1 fixed)") 2 'its body names no issue'
    Test-Merge 'a bare Part of' (New-Pr -RawBody -Body "Part of #748.`nSelf-review: done (1 finding, 1 fixed)") 2 "says 'Part of #n' but not what's left"
    Test-Merge 'Closes only in a comment' (New-Pr -RawBody -Body "<!-- Closes #1 -->`nSelf-review: done (1 finding, 1 fixed)") 2 'its body names no issue'
    Test-Merge 'Part of with what''s left' (New-Pr -RawBody -Body "Part of #748, remaining: the Android half.`nSelf-review: done (1 finding, 1 fixed)") 0 'passes every check \(dry run' -Extra @('-DryRun')
    # #1516: every issue GitHub will close must be named on a Closes line of the opening section. #1507 said
    # "it needs its own fix: #1510" in its notes; GitHub read that as closing #1510, and the merge closed it.
    $sr = 'Self-review: done (1 finding, 1 fixed)'
    Test-Merge 'a fix: #n in passing is refused' (New-Pr -RawBody -Closing 1497, 1510 -Body "Closes #1497`n$sr`n`n## What this changes`n`nNot fixed: QRESYNC's answer can pass the cap, so it needs its own fix: #1510.") 2 'the merge would also close #1510, which no Closes line at the top names'
    Test-Merge 'the closing issues are printed' (New-Pr -RawBody -Closing 1497, 1510 -Body "Closes #1497`n$sr`n`nits own fix: #1510") 2 'merge: closes #1497, #1510'
    Test-Merge 'one Closes line per issue' (New-Pr -RawBody -Closing 1636, 1634 -Body "Closes #1636`nCloses #1634`nOwner: mailbot.dev1`n$sr`n`n## What`n`nFixes both.") 0 'passes every check \(dry run' -Extra @('-DryRun')
    Test-Merge 'several on one line, any keyword and case' (New-Pr -RawBody -Closing 4, 5, 6 -Body "- fixes: #4, Resolves #5 and closed mailcrane/mailcrane#6.`n$sr") 0 'passes every check \(dry run' -Extra @('-DryRun')
    Test-Merge 'prose after the Closes run names nothing' (New-Pr -RawBody -Closing 1497, 1510 -Body "Closes #1497; it needs its own fix: #1510`n$sr") 2 'the merge would also close #1510, which'
    Test-Merge 'a Closes line with a remark after it' (New-Pr -RawBody -Closing 527 -Body "Closes #527 (the last parts: drafts encrypted to self; part A was #1537)`n$sr") 0 'passes every check \(dry run' -Extra @('-DryRun')
    Test-Merge 'an Oxford comma joins pairs' (New-Pr -RawBody -Closing 4, 5, 6 -Body "Fixes #4, resolves #5, and closes #6`n$sr") 0 'passes every check \(dry run' -Extra @('-DryRun')
    Test-Merge 'a Closes line after a setext heading doesn''t count' (New-Pr -RawBody -Closing 50, 51 -Body "Closes #50`n$sr`n`nNotes`n-----`nCloses #51") 2 'the merge would also close #51,'
    Test-Merge 'an issue in another repository named on a Closes line' (New-Pr -RawBody -Closing 50, 'other/repo#5' -Body "Closes #50`nCloses other/repo#5`n$sr") 0 'passes every check \(dry run' -Extra @('-DryRun')
    Test-Merge 'a sidebar link the body never mentions' (New-Pr -RawBody -Closing 50, 77 -Body "Closes #50`n$sr") 2 'Development sidebar closes the issue'
    # Into website GitHub closes nothing, but close-merged.ps1 closes every keyword in the body.
    Test-Merge 'website: a fix: #n in passing is refused' (New-Pr -RawBody -Base 'website' -Checks 'build' -Files @('website/index.html') -Body "Closes #1400`n$sr`n`n## Notes`n`nThe mobile layout needs its own fix: #1510") 2 'the merge would also close #1510, which'
    Test-Merge 'a Closes line after the first heading doesn''t count' (New-Pr -RawBody -Closing 50, 51 -Body "Closes #50`n$sr`n`n## Notes`nCloses #51") 2 'the merge would also close #51,'
    Test-Merge 'a Closes line in a code block doesn''t count' (New-Pr -RawBody -Closing 50, 51 -Body "Closes #50`n$sr`n```````n Closes #51`n```````n") 2 'the merge would also close #51,'
    Test-Merge 'an issue in another repository is refused' (New-Pr -RawBody -Closing 50, 'other/repo#50' -Body "Closes #50`n$sr") 2 'the merge would also close other/repo#50,'
    Test-Merge 'a Closes line GitHub doesn''t act on is fine' (New-Pr -RawBody -Closing 50 -Body "Closes #50`nCloses #51`n$sr") 0 'passes every check \(dry run' -Extra @('-DryRun')
    Test-Merge 'No issue with a reason' (New-Pr -RawBody -Body "No issue: a docs note.`nSelf-review: done (1 finding, 1 fixed)") 0 'passes every check \(dry run' -Extra @('-DryRun')
    # #1111: a 100-file list may hide android/ files, so it needs QA too, as the queue gate counts it.
    Test-Merge 'a cut-short file list without QA' (New-Pr -Files @(1..100 | ForEach-Object { "core/f$_.rs" }) -ChangedFiles 150) 2 'file list is cut short \(100 of 150\)'
    # #1116 review: exactly 100 files isn't cut short, and website PRs keep their own rule.
    Test-Merge 'exactly 100 files' (New-Pr -Files @(1..100 | ForEach-Object { "core/f$_.rs" })) 0 'passes every check \(dry run' -Extra @('-DryRun')
    Test-Merge 'a dependency PR closed unmerged' (New-Pr -Body "Depends on #97`nSelf-review: done (0 findings, 0 fixed)") 2 'it depends on #97, not merged'
    Test-Merge 'dependencies all done' (New-Pr -Body "Depends on #98 & #96`nSelf-review: done (0 findings, 0 fixed)") 0 'passes every check \(dry run' -Extra @('-DryRun')
    # #2177: past gh's 100-file cap, the full list is read through the paginated REST call and decides.
    $first100 = @(1..100 | ForEach-Object { "core/f$_.rs" })
    $env:FAKE_PR_FILES = (@(1..112 | ForEach-Object { "core/f$_.rs" })) -join "`n"
    Test-Merge '112 files, none under android/' (New-Pr -Files $first100 -ChangedFiles 112) 0 'passes every check \(dry run' -Extra @('-DryRun')
    $env:FAKE_PR_FILES = (@(1..111 | ForEach-Object { "core/f$_.rs" }) + @('android/app/src/Main.kt')) -join "`n"
    Test-Merge '112 files, one under android/ past 100' (New-Pr -Files $first100 -ChangedFiles 112) 2 'it changes 1 file\(s\) under android/ and QA hasn''t passed'
    $env:FAKE_PR_FILES_FAIL = '1'
    Test-Merge '112 files, the paginated call fails' (New-Pr -Files $first100 -ChangedFiles 112) 2 'file list is cut short \(100 of 112\)'
    Remove-Item Env:FAKE_PR_FILES_FAIL
    $env:FAKE_PR_FILES = (@(1..105 | ForEach-Object { "core/f$_.rs" })) -join "`n"
    Test-Merge '112 files, the paginated call comes back short' (New-Pr -Files $first100 -ChangedFiles 112) 2 'file list is cut short \(100 of 112\)'
    # #2435: a 116-file PR with no android/ file passes without QA once the full list is read; a file moved out of android/ doesn't.
    $env:FAKE_PR_FILES = (@(1..116 | ForEach-Object { "core/f$_.rs" })) -join "`n"
    Test-Merge '116 files, none under android/, full read' (New-Pr -Files $first100 -ChangedFiles 116) 0 'passes every check \(dry run' -Extra @('-DryRun')
    $env:FAKE_PR_FILES = (@(1..115 | ForEach-Object { "core/f$_.rs" }) + @("core/x.kt`trenamed`tandroid/app/src/main/x.kt")) -join "`n"
    Test-Merge '116 files, one moved out of android/' (New-Pr -Files $first100 -ChangedFiles 116) 2 'it changes 1 file\(s\) under android/ and QA hasn''t passed'
    Remove-Item Env:FAKE_PR_FILES
    # #1866: a negated sentence is no dependency.
    foreach ($neg in @('Nothing here depends on #99', 'Nothing depends on #99',
            'No other PR depends on #99', 'Nothing in this PR depends on #99', '- **Nothing** here depends on #99', 'None of this depends on #99')) {
        Test-Merge "negated: $neg" (New-Pr -Body "$neg`nSelf-review: done (0 findings, 0 fixed)") 0 'passes every check \(dry run' -Extra @('-DryRun')
    }
    # Real forms still count, even beside a negated line.
    Test-Merge 'real dependency, plain' (New-Pr -Body "Depends on #99`nSelf-review: done (0 findings, 0 fixed)") 2 'it depends on #99'
    Test-Merge 'real dependency, bold colon' (New-Pr -Body "**Depends on:** #99`nSelf-review: done (0 findings, 0 fixed)") 2 'it depends on #99'
    Test-Merge 'real dependency, list item' (New-Pr -Body "- Depends on #99`nSelf-review: done (0 findings, 0 fixed)") 2 'it depends on #99'
    foreach ($real in @('Not ready, depends on #99', 'Fixes the no-op path. Depends on #99', "This isn't mergeable yet - depends on #99", 'No. 3 of the series depends on #99',
            "Doesn't work alone and depends on #99", 'Not tested yet but depends on #99', 'Nothing is done yet, so it depends on #99',
            'No review yet because it depends on #99', 'Not finished though it depends on #99', 'Not passing while it depends on #99',
            "Isn't ready yet, which depends on #99", 'Nothing works until the tests pass and it depends on #99', 'Not tested yet depends on #99',
            'No hurry depends on #99', 'No tests yet depends on #99', 'Part no 3 depends on #99', 'None of the checks run depends on #99', 'Nothing here is ready, it depends on #99')) {
        Test-Merge "real despite a negation word: $real" (New-Pr -Body "$real`nSelf-review: done (0 findings, 0 fixed)") 2 'it depends on #99'
    }
    # A CRLF body (edited in the web UI): the line start is found by the newline character, not a culture-sensitive search.
    Test-Merge 'real dependency after a negated CRLF line' (New-Pr -Body "Nothing here`r`nDepends on #99`r`nSelf-review: done (0 findings, 0 fixed)") 2 'it depends on #99'
    Test-Merge 'real dependency after a negated line' (New-Pr -Body "Nothing here depends on #98`nDepends on #99`nSelf-review: done (0 findings, 0 fixed)") 2 'it depends on #99'
    Test-Merge 'draft' (New-Pr -Draft $true) 2 'is a draft'
    $env:FAKE_JOBS = ''
    Test-Merge 'red CI' (New-Pr -Ci 'FAILURE') 2 'ci-ok on the head is failure'
    # The fast fail marks the failed job cancelled; the refusal still names the step (#681).
    $env:FAKE_JOBS = '{"jobs":[{"name":"lint","steps":[{"name":"Set up","conclusion":"success"}]},{"name":"test","steps":[{"name":"Checkout","conclusion":"success"},{"name":"Run the core tests","conclusion":"failure"},{"name":"Cancel the rest of the run","conclusion":"success"}]}]}'
    Test-Merge 'red CI names the first failed step' (New-Pr -Ci 'CANCELLED') 2 'is cancelled, not success\. First failed step: test > Run the core tests\.'
    $env:FAKE_JOBS = ''
    Test-Merge 'CI still running' (New-Pr -Ci '') 2 'ci-ok on the head is'
    # #968: only the newest ci-ok run decides, by completion time (#943: a cancelled run's failure, then the
    # finished run's success, on the same head); a newer run still going is pending.
    $ciFail = @{ name = 'ci-ok'; status = 'COMPLETED'; conclusion = 'FAILURE'; startedAt = '2026-11-29T14:07:05Z'; completedAt = '2026-11-29T14:07:06Z' }
    $ciPass = @{ name = 'ci-ok'; status = 'COMPLETED'; conclusion = 'SUCCESS'; startedAt = '2026-11-29T14:07:06Z'; completedAt = '2026-11-29T14:23:51Z' }
    Test-Merge 'ci-ok failure, then a newer success' (New-Pr -CiRuns @($ciFail, $ciPass)) 0 'passes every check \(dry run' -Extra @('-DryRun')
    Test-Merge 'ci-ok success, then a newer failure' (New-Pr -CiRuns @(
            @{ name = 'ci-ok'; status = 'COMPLETED'; conclusion = 'SUCCESS'; startedAt = '2026-11-29T13:00:00Z'; completedAt = '2026-11-29T13:20:00Z' },
            @{ name = 'ci-ok'; status = 'COMPLETED'; conclusion = 'FAILURE'; startedAt = '2026-11-29T14:00:00Z'; completedAt = '2026-11-29T14:10:00Z' })) 2 'ci-ok on the head is failure'
    Test-Merge 'ci-ok failure, then a newer run still going' (New-Pr -CiRuns @($ciFail,
            @{ name = 'ci-ok'; status = 'IN_PROGRESS'; conclusion = ''; startedAt = '2026-11-29T14:20:00Z'; completedAt = '0001-01-01T00:00:00Z' })) 2 'ci-ok on the head is running, not success'
    # Review on #969: a run still going is pending even when an older run finished after it started.
    Test-Merge 'ci-ok running, and an older success finishing later' (New-Pr -CiRuns @(
            @{ name = 'ci-ok'; status = 'IN_PROGRESS'; conclusion = ''; startedAt = '2026-11-29T14:10:00Z'; completedAt = '0001-01-01T00:00:00Z' },
            @{ name = 'ci-ok'; status = 'COMPLETED'; conclusion = 'SUCCESS'; startedAt = '2026-11-29T13:50:00Z'; completedAt = '2026-11-29T14:30:00Z' })) 2 'ci-ok on the head is running, not success'
    # #2441: a run dispatched with `gh workflow run ci.yml --ref <branch>` (rule 76) is a check run on the commit but
    # not in the PR's rollup; merge.ps1 reads the head's check runs too and the newest of both decides. The fake
    # answers the check-runs call with one JSON line per run, as the jq filter prints them.
    $headSha = 'abcdef1234567890abcdef1234567890abcdef12'
    function New-HeadRun([string] $Conclusion, [string] $Status = 'completed', [string] $Done = '2026-12-18T05:26:56Z', [string] $Sha = $headSha, [string] $Slug = 'github-actions', [string] $Started = '2026-12-18T05:10:00Z') {
        (@{ name = 'ci-ok'; status = $Status; conclusion = $(if ($Conclusion) { $Conclusion } else { $null }); started_at = $Started; completed_at = $(if ($Done) { $Done } else { $null })
            details_url = 'https://github.com/mailcrane/mailcrane/actions/runs/4242/job/9'; head_sha = $Sha; slug = $Slug } | ConvertTo-Json -Compress)
    }
    $noCi = @(@{ name = 'lint'; conclusion = 'SUCCESS' })
    $rollupCancelled = @{ name = 'ci-ok'; status = 'COMPLETED'; conclusion = 'CANCELLED'; startedAt = '2026-12-18T04:50:00Z'; completedAt = '2026-12-18T04:56:00Z'; detailsUrl = 'https://github.com/mailcrane/mailcrane/actions/runs/4100/job/1' }
    $env:FAKE_CHECKRUNS = New-HeadRun 'success'
    Test-Merge 'dispatched green ci-ok, none in the rollup' (New-Pr -CiRuns $noCi) 0 'passes every check \(dry run' -Extra @('-DryRun')
    if (-not (Test-Path -LiteralPath (Join-Path $dir 'checkruns.txt'))) { Write-Host 'FAIL: no check-runs read was made' -ForegroundColor Red; $failed++ }
    $env:FAKE_CHECKRUNS = New-HeadRun 'failure'
    $env:FAKE_JOBS = '{"jobs":[{"name":"test","steps":[{"name":"Run the core tests","conclusion":"failure"}]}]}'
    Test-Merge 'dispatched red ci-ok' (New-Pr -CiRuns $noCi) 2 'ci-ok on the head is failure, not success\. First failed step: test > Run the core tests\.'
    $env:FAKE_JOBS = ''
    $env:FAKE_CHECKRUNS = New-HeadRun '' 'in_progress' ''
    Test-Merge 'dispatched ci-ok still running' (New-Pr -CiRuns $noCi) 2 'ci-ok on the head is running, not success'
    $env:FAKE_CHECKRUNS = New-HeadRun 'success'
    # The rollup's ci-ok decides alone (review of #2445): a dispatched run skips ci.yml's pull_request-only gates, so it
    # never overrides a red or cancelled pull_request run, and isn't even read.
    Test-Merge 'rollup cancelled, newer dispatched green: still refused' (New-Pr -CiRuns @($rollupCancelled)) 2 'ci-ok on the head is cancelled, not success'
    if (Test-Path -LiteralPath (Join-Path $dir 'checkruns.txt')) { Write-Host 'FAIL: a rollup with a ci-ok still read the head runs' -ForegroundColor Red; $failed++ }
    $rollupRed = @{ name = 'ci-ok'; status = 'COMPLETED'; conclusion = 'FAILURE'; startedAt = '2026-12-18T04:50:00Z'; completedAt = '2026-12-18T04:56:00Z'; detailsUrl = 'https://github.com/mailcrane/mailcrane/actions/runs/4100/job/1' }
    Test-Merge 'rollup red, newer dispatched green: still refused' (New-Pr -CiRuns @($rollupRed)) 2 'ci-ok on the head is failure, not success'
    $env:FAKE_CHECKRUNS = New-HeadRun 'success' 'completed' '2026-12-18T04:00:00Z' $headSha 'github-actions' '2026-12-18T03:40:00Z'
    Test-Merge 'older dispatched green, newer rollup red' (New-Pr -CiRuns @($rollupCancelled)) 2 'ci-ok on the head is cancelled, not success'
    $env:FAKE_CHECKRUNS = ''
    Test-Merge 'no ci-ok in either source' (New-Pr -CiRuns $noCi) 2 'ci-ok on the head is missing, not success'
    $env:FAKE_CHECKRUNS = 'not json at all'
    Test-Merge 'check runs that are not JSON' (New-Pr -CiRuns $noCi) 1 "ci-ok's check runs on the head couldn't be read"
    Test-Merge 'own process: check runs that are not JSON' (New-Pr -CiRuns $noCi) 1 "ci-ok's check runs on the head couldn't be read" -Child
    $env:FAKE_CHECKRUNS = ''
    $env:FAKE_CHECKRUNS_FAIL = '1'
    Test-Merge 'the check-runs read fails' (New-Pr -CiRuns $noCi) 1 "ci-ok's check runs on the head couldn't be read"
    $env:FAKE_CHECKRUNS_FAIL = ''
    # Another commit's run, or another app's, is ignored.
    $env:FAKE_CHECKRUNS = New-HeadRun 'success' 'completed' '2026-12-18T05:26:56Z' ('f' * 40)
    Test-Merge 'dispatched green on another head_sha' (New-Pr -CiRuns $noCi) 2 'ci-ok on the head is missing'
    $env:FAKE_CHECKRUNS = New-HeadRun 'success' 'completed' '2026-12-18T05:26:56Z' $headSha 'some-app'
    Test-Merge 'dispatched green from another app' (New-Pr -CiRuns $noCi) 2 'ci-ok on the head is missing'
    # #2447: a green job named ci-ok from another workflow file is not ci.yml's.
    $env:FAKE_CHECKRUNS = New-HeadRun 'success'
    $env:FAKE_RUN_PATH = '.github/workflows/other.yml'
    Test-Merge 'dispatched green ci-ok from another workflow' (New-Pr -CiRuns $noCi) 2 'ci-ok on the head is missing'
    $env:FAKE_RUN_PATH = ''
    # #2531: the rollup's own ci-ok must be ci.yml's too.
    $evilUrl = 'https://github.com/mailcrane/mailcrane/actions/runs/5000/job/1'
    $evilGreen = @{ name = 'ci-ok'; status = 'COMPLETED'; conclusion = 'SUCCESS'; startedAt = '2026-12-18T05:10:00Z'; completedAt = '2026-12-18T05:20:00Z'; detailsUrl = $evilUrl }
    $ciRed = @{ name = 'ci-ok'; status = 'COMPLETED'; conclusion = 'FAILURE'; startedAt = '2026-12-18T04:00:00Z'; completedAt = '2026-12-18T04:10:00Z'; detailsUrl = 'https://github.com/mailcrane/mailcrane/actions/runs/4242/job/1' }
    $env:FAKE_CHECKRUNS = ''
    [Environment]::SetEnvironmentVariable('FAKE_RUN_PATH_5000', '.github/workflows/evil.yml')
    Test-Merge 'rollup ci-ok from another workflow only' (New-Pr -CiRuns @($evilGreen)) 2 'ci-ok on the head is missing'
    Test-Merge 'rollup: ci.yml red, newer green from another workflow' (New-Pr -CiRuns @($ciRed, $evilGreen)) 2 'ci-ok on the head is failure, not success'
    Test-Merge 'rollup ci-ok from ci.yml passes' (New-Pr) 0 'passes every check \(dry run' -Extra @('-DryRun')
    Test-Merge 'rollup ci-ok from a third-party status' (New-Pr -CiRuns @(@{ name = 'ci-ok'; conclusion = 'SUCCESS'; detailsUrl = 'https://ci.example.com/b/1' })) 2 'ci-ok on the head is missing'
    $env:FAKE_RUN_FAIL = '1'
    Test-Merge 'rollup ci-ok whose run lookup fails' (New-Pr) 1 "ci-ok's workflow runs couldn't be read"
    $env:FAKE_RUN_FAIL = ''
    [Environment]::SetEnvironmentVariable('FAKE_RUN_PATH_5000', $null)
    # A rollup ci-ok already green: no read at all, even when the read would fail.
    $env:FAKE_CHECKRUNS_FAIL = '1'
    Test-Merge 'rollup green: no check-runs read' (New-Pr) 0 'passes every check \(dry run' -Extra @('-DryRun')
    if (Test-Path -LiteralPath (Join-Path $dir 'checkruns.txt')) { Write-Host 'FAIL: a green rollup read the head runs' -ForegroundColor Red; $failed++ }
    $env:FAKE_CHECKRUNS_FAIL = ''
    # The site's build check: no check-runs call, even with the read set to fail.
    $env:FAKE_CHECKRUNS_FAIL = '1'
    Test-Merge 'website: no check-runs read' (New-Pr -Base 'website' -Checks 'build' -Files @('website/index.html')) 0 'passes every check \(dry run' -Extra @('-DryRun')
    if (Test-Path -LiteralPath (Join-Path $dir 'checkruns.txt')) { Write-Host 'FAIL: a website PR read check runs' -ForegroundColor Red; $failed++ }
    $env:FAKE_CHECKRUNS_FAIL = ''
    $env:FAKE_CHECKRUNS = ''
    # #890: any other failed check refuses, even with ci-ok green (#850: zizmor red, ci-ok green).
    $zizmorRed = @{ name = 'zizmor'; workflowName = 'Security'; conclusion = 'FAILURE'; startedAt = '2026-11-29T09:00:00Z'
        detailsUrl = 'https://github.com/mailcrane/mailcrane/actions/runs/4242/job/2' }
    Test-Merge 'another check failed' (New-Pr -Others @($zizmorRed)) 2 'the check Security / zizmor on the head is failure, though ci-ok passed\.'
    Test-Merge 'a check timed out' (New-Pr -Others @(@{ name = 'fast-fail'; workflowName = 'CI'; conclusion = 'TIMED_OUT' })) 2 'CI / fast-fail on the head is timed_out'
    # Re-run green later: only the newest run of a check counts.
    $zizmorGreen = @{ name = 'zizmor'; workflowName = 'Security'; conclusion = 'SUCCESS'; startedAt = '2026-11-29T09:30:00Z' }
    Test-Merge 'a failure re-run green' (New-Pr -Others @($zizmorGreen, $zizmorRed)) 0 'passes every check \(dry run' -Extra @('-DryRun')
    Test-Merge 'green, then a newer failure' (New-Pr -Others @(@{ name = 'zizmor'; workflowName = 'Security'; conclusion = 'SUCCESS'; startedAt = '2026-11-29T08:00:00Z' }, $zizmorRed)) 2 'Security / zizmor on the head is failure'
    # Not counted: qa-gate (pending until QA, #823), Auto-queue's queue job (#871), Board sync's job (#1203),
    # cancelled and skipped runs.
    Test-Merge 'qa-gate, queue, board sync, cancelled and skipped' (New-Pr -Others @(
            @{ name = 'qa-gate'; workflowName = 'QA gate'; conclusion = 'FAILURE' },
            @{ name = 'queue'; workflowName = 'Auto-queue'; conclusion = 'FAILURE' },
            @{ name = 'sync'; workflowName = 'Board sync'; conclusion = 'TIMED_OUT' },
            @{ name = 'lint'; workflowName = 'CI'; conclusion = 'CANCELLED' },
            @{ name = 'codeql'; workflowName = 'Security'; conclusion = 'SKIPPED' })) 0 'passes every check \(dry run' -Extra @('-DryRun')
    Test-Merge 'a job named queue elsewhere still counts' (New-Pr -Others @(@{ name = 'queue'; workflowName = 'Other'; conclusion = 'FAILURE' })) 2 'Other / queue on the head is failure'
    Test-Merge 'open thread' (New-Pr) 2 '1 review thread' -Threads '1'
    Test-Merge 'wrong base' (New-Pr -Base 'feature-x') 2 "base is 'feature-x'"
    Test-Merge 'android/ without QA' (New-Pr -Files @('android/app/src/main/A.kt', 'core/x.rs')) 2 "under android/ and QA hasn't passed this head"
    # #762: a QA label alone, or a QA pass on an older head, doesn't satisfy the gate.
    Test-Merge 'android/ with only the qa-verified label' (New-Pr -Files @('android/app/src/main/A.kt') -Labels @('fleet', 'qa-verified')) 2 "QA hasn't passed this head"
    Test-Merge 'android/ with QA failure newest' (New-Pr -Files @('android/app/src/main/A.kt')) 2 "QA hasn't passed this head" -Statuses ('[{"context":"mailbot-qa/passed","state":"failure","created_at":"2026-11-28T20:10:00Z","creator":{"login":"fleet-account"}},' + $qaOk.TrimStart('[').TrimEnd(']') + ',' + $cleared.TrimStart('['))
    Test-Merge 'head moved' (New-Pr) 2 'the head moved' -Extra @('-ReviewedHead', '1234567')
    Test-Merge 'no fleet label' (New-Pr -Labels @()) 2 'no fleet label'
    Test-Merge 'a person''s PR' (New-Pr -Author 'someone-else') 2 'opened by someone-else'
    # #609: Renovate's PRs pass only with the dependencies label.
    Test-Merge 'Renovate with dependencies' (New-Pr -Author 'app/renovate' -Labels @('fleet', 'dependencies')) 0 'a Renovate dependency PR' -Extra @('-DryRun')
    Test-Merge 'Renovate without dependencies' (New-Pr -Author 'app/renovate') 2 'app/renovate without the dependencies label'
    Test-Merge 'conflict' (New-Pr -Mergeable 'CONFLICTING') 2 'merge conflict'
    Test-Merge 'closed' (New-Pr -State 'CLOSED') 2 'is closed'
    Test-Merge 'dry run' (New-Pr) 0 'passes every check \(dry run' -Extra @('-DryRun')
    # #871: gh's own message, not "run it by hand", so the run's log says why.
    $env:FAKE_MERGE_FAIL = 'GraphQL: refusing to allow a GitHub App to create or update workflow .github/workflows/ci.yml without workflows permission'
    Test-Merge 'gh pr merge fails' (New-Pr) 1 'error: gh pr merge failed for #7: GraphQL: refusing to allow a GitHub App .* without workflows permission'
    # #2199: auto-queue armed the PR first, so gh says auto-merge is already on: report the queue state, but only on this head.
    $env:FAKE_MERGE_FAIL = 'GraphQL: Pull request Auto merge is already enabled (enablePullRequestAutoMerge)'
    $fakeHead = 'abcdef1234567890abcdef1234567890abcdef12'
    Test-Merge 'already enabled, queued on this head' (New-Pr) 0 'merge: #7 is in the merge queue: queued, position 1\.' -State ('{"state":"OPEN","headRefOid":"' + $fakeHead + '","mergeQueueEntry":{"state":"QUEUED","position":1},"autoMergeRequest":null}')
    Test-Merge 'already enabled, a head in another case' (New-Pr) 0 'has auto-merge on' -State ('{"state":"OPEN","headRefOid":"' + $fakeHead.ToUpperInvariant() + '","mergeQueueEntry":null,"autoMergeRequest":{"enabledAt":"2026-12-13T10:00:00Z"}}')
    $env:FAKE_MERGE_FAIL = 'GraphQL: pull request AUTO-MERGE is already enabled'
    Test-Merge 'already enabled, error text in another case' (New-Pr) 0 'in the merge queue' -State ('{"state":"OPEN","headRefOid":"' + $fakeHead + '","mergeQueueEntry":{"state":"QUEUED","position":1},"autoMergeRequest":null}')
    $env:FAKE_MERGE_FAIL = 'GraphQL: Pull request Auto merge is already enabled (enablePullRequestAutoMerge)'
    Test-Merge 'already enabled, the head moved' (New-Pr) 2 'the head moved' -State '{"state":"OPEN","headRefOid":"1111111234567890abcdef1234567890abcdef12","mergeQueueEntry":{"state":"QUEUED","position":1},"autoMergeRequest":null}'
    Test-Merge 'already enabled, the request did not take' (New-Pr) 1 "didn't take" -State ('{"state":"OPEN","headRefOid":"' + $fakeHead + '","mergeQueueEntry":null,"autoMergeRequest":null}')
    Remove-Item Env:\FAKE_MERGE_FAIL
    # -ReviewedHead is required: without it, nothing stops a merge of a head review never saw.
    $env:MERGE_PS1_GH = $fake
    $env:FAKE_PR = (New-Pr)
    & powershell -NoProfile -NonInteractive -File $merge -Pr 7 -DryRun 2>&1 | Out-Null
    if ($LASTEXITCODE -eq 0) {
        Write-Host 'FAIL: ran without -ReviewedHead' -ForegroundColor Red
        $failed++
    }

    # #1289: -ReviewedHead must be 7 to 40 hex characters, so a truncated value never matches any head.
    foreach ($bad in 'a', 'abcdef', 'xyz1234', 'abcdef1234567890abcdef1234567890abcdef123') {
        Test-Merge "ReviewedHead '$bad' refused" (New-Pr) 2 'ReviewedHead must be 7 to 40 hex characters' -Extra @('-ReviewedHead', $bad, '-DryRun')
    }
    Test-Merge 'ReviewedHead of 7 hex accepted' (New-Pr) 0 'passes every check \(dry run' -Extra @('-ReviewedHead', 'abcdef1', '-DryRun')
    Test-Merge 'ReviewedHead of 40 hex accepted' (New-Pr) 0 'passes every check \(dry run' -Extra @('-ReviewedHead', 'ABCDEF1234567890abcdef1234567890abcdef12', '-DryRun')
    # android/ with QA, the reviewed head given by its start: queued, and the real queue state is printed.
    Test-Merge 'queued' (New-Pr -Files @('android/app/src/main/A.kt') -Labels @('fleet', 'qa-verified')) 0 'in the merge queue: queued, position 2' -Extra @('-ReviewedHead', 'abcdef1') -Statuses $clearedAndQa
    $call = Get-Content -LiteralPath (Join-Path $dir 'merged.txt') -ErrorAction SilentlyContinue
    if ("$call" -notmatch '--auto --match-head-commit abcdef1234567890abcdef1234567890abcdef12' -or "$call" -match '--squash') {
        Write-Host "FAIL: the merge call was '$call'" -ForegroundColor Red
        $failed++
    }
    # #1072: the fixes-only release window lets only bug PRs into main.
    $env:FAKE_WINDOW = '1'
    Test-Merge 'release window: a feature PR' (New-Pr) 2 'release window: fixes only \(#1018\)'
    Test-Merge 'release window: a bug PR' (New-Pr -Labels @('fleet', 'bug')) 0 'passes every check \(dry run' -Extra @('-DryRun')
    Test-Merge "release window: the release's version PR" (New-Pr -Labels @('fleet', 'release')) 0 'passes every check \(dry run' -Extra @('-DryRun')
    Test-Merge 'release window: website is exempt' (New-Pr -Base 'website' -Checks 'build' -Files @('website/index.html')) 0 'passes every check \(dry run' -Extra @('-DryRun')
    $env:FAKE_WINDOW = '0'
    $env:RELEASE_WINDOW = '1'
    Test-Merge 'release window by the variable' (New-Pr) 2 'release window: fixes only'
    # #1097 review: the variable is enough even when gh fails, and a gh failure counts as open and says so.
    $env:FAKE_WINDOW = 'fail'
    Test-Merge 'release window by the variable while gh fails' (New-Pr) 2 'release window: fixes only'
    Remove-Item Env:\RELEASE_WINDOW
    Test-Merge 'release window: gh fails' (New-Pr) 2 "couldn't tell whether it's open[\s\S]*release window: fixes only"
    $env:FAKE_WINDOW = 'noisy'
    Test-Merge 'no window, with a notice before the count' (New-Pr) 0 'passes every check \(dry run' -Extra @('-DryRun')
    # auto-queue's answer, worked out once per run, is taken without asking gh again.
    $env:FAKE_WINDOW = '1'
    $env:RELEASE_WINDOW = '0'
    $env:RELEASE_WINDOW_KNOWN = '1'
    Test-Merge "auto-queue's closed window is taken as it is" (New-Pr) 0 'passes every check \(dry run' -Extra @('-DryRun')
    Remove-Item Env:\RELEASE_WINDOW, Env:\RELEASE_WINDOW_KNOWN
    $env:FAKE_WINDOW = '0'
    Test-Merge 'no window: a feature PR queues' (New-Pr) 0 'passes every check \(dry run' -Extra @('-DryRun')
    Remove-Item Env:\FAKE_WINDOW
    # A request that didn't take is an error, not a "queued" line (rule 46).
    Test-Merge 'request not taken' (New-Pr) 1 "didn't take" -State '{"state":"OPEN","mergeQueueEntry":null,"autoMergeRequest":null}'
} finally {
    Remove-Item -LiteralPath $dir -Recurse -Force -ErrorAction SilentlyContinue
    Remove-Item Env:\FAKE_COMMENTS, Env:\FAKE_COMMENT_FAIL, Env:\MERGE_PS1_GH, Env:\FAKE_DIR, Env:\FAKE_PR, Env:\FAKE_THREADS, Env:\FAKE_STATE, Env:\FAKE_STATUSES -ErrorAction SilentlyContinue
}

if ($failed -gt 0) {
    Write-Host "$failed check(s) failed" -ForegroundColor Red
    exit 1
}
Write-Output 'ok'
exit 0
