<#
.SYNOPSIS
The lead's merge step (#628): checks every condition in docs/fleet.md
"Merging" for one fleet PR, and only then queues it.

.DESCRIPTION
Read-only except the final `gh pr merge`. In order, it refuses when:

1. the PR isn't open, its base isn't `main` (rule 42) or `website`, it
   lacks the `fleet` label, or someone other than the maintainer opened it
   (the fleet acts as the maintainer; a contributor's PR is never the
   fleet's to merge). The one exception is Renovate (`app/renovate`) with
   the `dependencies` label (#609);
2. review hasn't cleared the head: no `mailbot-review/cleared` commit
   status set to success on it by the fleet's account (#690); or a
   "Depends on #N" in its body isn't merged or closed yet (#647); or its
   body has no "Self-review: done (<level>, <n> findings, <m> fixed)" line (#981,
   rule 117; docs-only PRs, every file under docs/, website/ or
   .claude/agents/ or a top-level *.md, and Renovate's are exempt); or
   the merge would close an issue (GitHub's closingIssuesReferences, or
   a closing keyword anywhere in the body, which close-merged.ps1 acts
   on; it prints them) that no "Closes #n" line of the body's opening
   section names (#1516; Renovate's are exempt);
3. it is a draft, its CI hasn't passed on its head (`ci-ok` into main,
   `build` into website), it has a merge conflict, or a review thread is
   unresolved;
4. its diff touches `android/` without QA's `mailbot-qa/passed` status
   on the head (rule 53, #762; the labels are display); into website, anything outside `website/` and
   `docs/changelog.d/` but the site's own build, `.github/workflows/website.yml` (#1145), and that only
   with -AllowWorkflow (the file makes the `build` check that gates the PR, so its check can't vouch for
   it), or a file list gh cut short;
5. the head isn't -ReviewedHead (the commit review cleared), which is
   required;
6. into main, during the fixes-only release window (#1018: an open issue
   labelled `release-window`, or RELEASE_WINDOW=1), it lacks the `bug`
   label (or `release`, for the release's own version PR).

It prints the diff's file list first (rule 36). If everything holds it runs
`gh pr merge <n> --auto --match-head-commit <head>` into main (no --squash:
the merge queue sets the method), or `gh pr merge <n> --squash
--match-head-commit <head>` into website (no queue there), then prints the
state GitHub reports, never a fixed line (rule 46).
`--match-head-commit` binds only the moment auto-merge is switched on: a later
head (a merge of main) keeps it armed. ci-ok's queue gate checks review and QA
on the head actually merged (#1111).

Exit codes: 0 queued (or merged), 2 refused (the reason is printed), 1 an
error (gh failed, or the PR doesn't exist).

The `gh` it runs can be swapped for a fake through $env:MERGE_PS1_GH (a
script path), which is how merge.test.ps1 checks each refusal.

.EXAMPLE
scripts/fleet/merge.ps1 -Pr 613 -ReviewedHead b46823c
#>
[CmdletBinding(PositionalBinding = $false)]
param(
    [Parameter(Mandatory)] [int] $Pr,
    # The head commit review cleared (a full SHA or its start). Required: without it nothing would
    # stop a merge of a commit review never saw.
    [Parameter(Mandatory)] [string] $ReviewedHead,
    [string] $Repo = 'mailcrane/mailcrane',
    # Check everything, print what it would do, and don't queue.
    [switch] $DryRun,
    # Into website: the lead has read a change to .github/workflows/website.yml and lets it merge (#1145).
    # auto-queue never passes it, so a change to the site's build never merges on its own `build` check.
    # It needs -AskedBy and -Ref (#2300), recorded in a comment on the PR.
    [switch] $AllowWorkflow,
    # With -AllowWorkflow (#2300): who asked for it (a seat, mailbot.lead) and where (a message or comment id).
    # A record typed by whoever runs the script, not an authentication.
    [string] $AskedBy,
    [string] $Ref
)

# Not 'Stop': in Windows PowerShell that turns any stderr line from gh into a
# terminating error. Exit codes are checked instead.

$gh = if ($env:MERGE_PS1_GH) { $env:MERGE_PS1_GH } else { 'gh' }

function Exit-Refused([string] $Why) {
    Write-Output "merge: #$Pr refused: $Why"
    exit 2
}

# -ReviewedHead is a commit prefix: 7 to 40 hex characters. A shorter or non-hex value would match almost any head (#1289).
if ($ReviewedHead -notmatch '^[0-9a-fA-F]{7,40}$') {
    Exit-Refused "-ReviewedHead must be 7 to 40 hex characters (the head review cleared, from its message), not '$ReviewedHead'."
}

# #2300: the hatch needs a reason and leaves a record. Strict patterns, as qa-pass.ps1's: both end up in a comment
# that carries a seat signature, so no newline, markdown, @mention or free text gets through. Checked before
# anything is read from or written to GitHub, and also on a dry run, so the command typed is the command run.
if ($AllowWorkflow) {
    if (-not "$AskedBy".Trim() -or -not "$Ref".Trim()) {
        Exit-Refused '-AllowWorkflow needs -AskedBy <seat> and -Ref <message or comment id> (who asked, and where), e.g. -AllowWorkflow -AskedBy mailbot.lead -Ref "#123"'
    }
    if ($AskedBy -cnotmatch '^mailbot\.[a-z0-9][a-z0-9.-]{0,29}\z') { Exit-Refused "-AskedBy must be a seat name like mailbot.lead, not '$AskedBy'" }
    if ($Ref -cnotmatch '^[A-Za-z0-9#:/_.-]{1,80}\z') { Exit-Refused '-Ref must be 1 to 80 characters of letters, digits and # : / _ . - (a message or comment id)' }
}

function Exit-Error([string] $Why) {
    Write-Output "merge: error: $Why"
    exit 1
}

# gh, with its output as text; $null when it failed.
# gh, with one retry on an HTTP 5xx and its status printed on any failure (gh-call.ps1, #960).
. (Join-Path $PSScriptRoot 'gh-call.ps1')
function Invoke-Gh([string[]] $Arguments) { Invoke-GhCall $gh $Arguments }

# Test-ReleaseWindow (#1018, #1072).
. (Join-Path $PSScriptRoot 'release-window.ps1')

# The first step that failed in the workflow run behind a check. A failed CI job
# cancels the rest of the run, which marks the failed job itself cancelled too,
# so the check alone can't say what failed (#681). $null if it can't tell.
function Get-FirstFailedStep($Check) {
    if ("$($Check.detailsUrl)" -notmatch '/actions/runs/(\d+)') { return $null }
    # Filtered here, not with --jq: Windows PowerShell splits a native argument that holds double
    # quotes, so a jq filter with strings never reached gh intact (#687).
    $raw = Invoke-Gh @('api', "repos/$Repo/actions/runs/$($Matches[1])/jobs?filter=latest")
    if (-not $raw) { return $null }
    foreach ($job in ($raw | ConvertFrom-Json).jobs) {
        foreach ($step in $job.steps) {
            if ($step.conclusion -eq 'failure') { return "$($job.name) > $($step.name)" }
        }
    }
    return $null
}

. (Join-Path $PSScriptRoot 'review-clearance.ps1')
. (Join-Path $PSScriptRoot 'depends-on.ps1')
. (Join-Path $PSScriptRoot 'issue-refs.ps1')
. (Join-Path $PSScriptRoot 'queued-rules.ps1')
# The -AllowWorkflow record's wording and its counter (#2300).
. (Join-Path $PSScriptRoot 'escape-hatches.ps1')

$owner, $name = $Repo.Split('/', 2)

$json = Invoke-Gh @('pr', 'view', "$Pr", '--repo', $Repo, '--json',
    'number,state,isDraft,baseRefName,headRefOid,labels,author,files,changedFiles,statusCheckRollup,mergeable,body,closingIssuesReferences')
if (-not $json) { Exit-Error "can't read #$Pr (gh pr view failed)." }
$info = $json | ConvertFrom-Json
$head = $info.headRefOid
$labels = @($info.labels | ForEach-Object { $_.name })
$files = @($info.files | ForEach-Object { $_.path })
# gh lists at most 100 files. When changedFiles is higher, read the full list from the REST API (#2177, Resolve-PrFiles in
# queued-rules.ps1, which auto-queue's re-check reads it with too, #2435) and decide on that; if the call fails or still
# comes back short, the list stays cut short and the rules below refuse. A renamed file's old path counts as touched.
$filesFull = $false
$previousPaths = @()
if ([int]$info.changedFiles -gt $files.Count) {
    $resolved = Resolve-PrFiles $Repo $Pr $files ([int]$info.changedFiles)
    if ($resolved.Full) { $files = @($resolved.Files); $previousPaths = @($resolved.Previous); $filesFull = $true }
}

Write-Output "merge: #$Pr at $($head.Substring(0, [Math]::Min(12, $head.Length))), $($files.Count) file(s):"
foreach ($f in $files) { Write-Output "  $f" }

# 1. Whose PR, and into what.
if ($info.state -ne 'OPEN') { Exit-Refused "it is $($info.state.ToLowerInvariant()), not open." }
$website = $info.baseRefName -eq 'website'
if ($info.baseRefName -ne 'main' -and -not $website) {
    Exit-Refused "its base is '$($info.baseRefName)', not main. Merge the parent first, then retarget it (rule 42)."
}
if ($labels -notcontains 'fleet') { Exit-Refused 'it has no fleet label: the fleet merges only its own PRs.' }
# The fixes-only window before a release tag (#1018, #1072): while an open issue carries the
# `release-window` label (the alpha tracking issue), or the RELEASE_WINDOW variable is 1 (the auto-queue
# workflow passes it as an environment variable), only PRs labelled `bug` queue into main, and the
# release's own version PR, labelled `release`.
# The rule is shared with auto-queue's and the queue gate's re-checks (#2195).
$windowProblem = Get-ReleaseWindowProblem $labels $website { Test-ReleaseWindow $Repo }
if ($windowProblem) { Exit-Refused $windowProblem }
# The fleet's account: who gh is signed in as, or MERGE_FLEET_ACCOUNT where gh runs as an app that has
# no user (the auto-queue workflow, #690).
$me = if ($env:MERGE_FLEET_ACCOUNT) { $env:MERGE_FLEET_ACCOUNT } else { Invoke-Gh @('api', 'user', '--jq', '.login') }
if (-not $me) { Exit-Error "can't tell who gh is signed in as." }
# Renovate's dependency PRs (#609) are a bot's, not a person's: accepted only with the dependencies label,
# and, like every PR, only once review cleared the head and ci-ok passed (checked below).
$renovate = $info.author.login -eq 'app/renovate'
if ($renovate) {
    if ($labels -notcontains 'dependencies') {
        Exit-Refused "it was opened by app/renovate without the dependencies label."
    }
    Write-Output 'merge: a Renovate dependency PR (#609).'
} elseif ($info.author.login -ne $me.Trim()) {
    Exit-Refused "it was opened by $($info.author.login), not by the fleet's account ($($me.Trim()))."
}

# 2. Review cleared this exact head: a commit status only a writer can set (#690).
$clearedAt = Get-ReviewClearance $Repo $head $me.Trim()
if (-not $clearedAt) {
    Exit-Refused "review hasn't cleared this head: no $ReviewStatusContext status set to success on $($head.Substring(0, 7)) by $($me.Trim())."
}

# Every "Depends on #N" in the body is done (#647): merged PRs and closed issues.
# Shared with the re-checks after queueing (#2193).
$depsProblem = Get-DependsProblem $Repo (Remove-BodyBom "$($info.body)") $Pr
if ($depsProblem) { Exit-Refused $depsProblem }

# The self-review is recorded (#981, rule 117): #962 was queued and merged while its self-review was still
# running. Exempt: docs-only PRs (docs/, website/, .claude/agents/ and top-level *.md files) and
# Renovate's. gh lists at most 100 files, so a list that long may be cut short and doesn't count as
# docs-only. HTML comments in the body (the template's) are dropped before matching. The pattern is the
# one in self-review.pattern, which pr_checks.py and auto-ready read too (#1200).
# A missing or empty file refuses, as auto-ready does: an empty pattern would match any body (#1223).
# The rule is Get-SelfReviewProblem (queued-rules.ps1), shared with the re-checks after queueing (#2192).
$selfReviewProblem = Get-SelfReviewProblem (Remove-BodyBom "$($info.body)") $renovate $files ($files.Count -lt 100 -or $filesFull) $Repo
if ($selfReviewProblem) { Exit-Refused $selfReviewProblem }
# It names its issue (#1075): "Closes #n", "Part of #n" with what's left or an item, or "No issue: <reason>"
# (issue-refs.ps1). Read here, when it's queued, so an edited body counts at once. Renovate's are exempt.
if (-not $renovate) {
    $refsProblem = Test-IssueRefs (Remove-BodyBom "$($info.body)") $Repo
    if ($refsProblem) { Exit-Refused $refsProblem }
    # Every issue the merge will close is named on a Closes line of the body's opening section (#1516):
    # #1507's "it needs its own fix: #1510", in its notes, closed #1510. Closed by GitHub (its
    # closingIssuesReferences: into main only, and with any issue linked in the sidebar) or by
    # close-merged.ps1 (every closing keyword in the body, into website too).
    # One shared function (#1650), also run by auto-queue and ci.yml's queue gate on a body edited later.
    $closes = Get-StrayClosingOf $info $Repo
    $byKeyword = @($closes.ByKeyword)
    $closing = @($closes.Closing)
    Write-Output "merge: closes $(if ($closing.Count) { $closing -join ', ' } else { 'no issue' })."
    $stray = @($closes.Stray)
    if ($stray.Count -gt 0) {
        $list = if ($stray.Count -eq 1) { $stray[0] } else { "$(($stray | Select-Object -SkipLast 1) -join ', ') and $($stray[-1])" }
        $why = if (@($stray | Where-Object { $byKeyword -notcontains $_ }).Count -gt 0) {
            "a closing keyword anywhere in the body (``fix: #n``, ``closes #n``) or a link in the PR's Development sidebar closes the issue. Name it on a 'Closes #n' line at the top, or reword the mention (``deferred to #n``) or unlink it"
        } else {
            "a closing keyword anywhere in the body (``fix: #n``, ``closes #n``) closes the issue. Name it on a 'Closes #n' line at the top, or reword the mention (``deferred to #n``)"
        }
        Exit-Refused "the merge would also close $list, which no Closes line at the top names: $why (#1516)."
    }
}

# 3. Ready, green, mergeable, every thread resolved.
if ($info.isDraft) { Exit-Refused 'it is a draft.' }
# Every run of the head's CI check must have passed (a head can have several, such as a label run):
# ci-ok into main, the site's build into website.
$ciName = if ($website) { 'build' } else { 'ci-ok' }
$ciOk = @($info.statusCheckRollup | Where-Object { $_.name -eq $ciName })
# A rollup ci-ok counts only from ci.yml (#2531): a pull_request run of another workflow with a job named ci-ok must not
# pass. One that isn't is dropped (then "missing"); a failed run lookup refuses (exit 1), never passes. The site's
# build is left as it is.
if (-not $website -and $ciOk.Count -gt 0) {
    $fromCi = Select-CiWorkflowRuns $Repo $ciOk
    if ($null -eq $fromCi) { Exit-Error "$ciName's workflow runs couldn't be read." }
    $ciOk = @($fromCi)
}
# A run started by `gh workflow run ci.yml --ref <branch>` (rule 76) is a check run on the commit but not in the
# PR's rollup (#2441). Only when the rollup has no ci-ok at all is the head's ci-ok check runs read: a rollup ci-ok
# decides alone, so a red or cancelled pull_request run is never overridden by a newer dispatched one (a dispatched
# run skips ci.yml's pull_request-only gates: changelog fragment, rule 123, fixture, migration clash). A failed read
# refuses (exit 1), never passes. The site's build runs on push and is in the rollup: no extra call for it.
if (-not $website -and $ciOk.Count -eq 0) {
    $headRuns = Read-HeadCiRuns $Repo $head $ciName
    if ($null -eq $headRuns) { Exit-Error "$ciName's check runs on the head couldn't be read." }
    $ciOk = @($headRuns)
}
if ($ciOk.Count -eq 0) { Exit-Refused "$ciName on the head is missing, not success." }
# Only the newest run decides (#968): #943's head had a cancelled run's failure from 14:07 and the
# finished run's success from 14:23. Any run still going is pending, never a finished run's result.
$ci = Select-NewestRun $ciOk
$ciState = if (Test-RunUnfinished $ci) { '' } else { "$($ci.conclusion)" }
if ($ciState -ne 'SUCCESS') {
    if (-not $ciState) { $ciState = 'running' }
    $why = "$ciName on the head is $($ciState.ToLowerInvariant()), not success."
    if ($ciState -in @('FAILURE', 'CANCELLED')) {
        $first = Get-FirstFailedStep $ci
        if ($first) { $why += " First failed step: $first." }
    }
    Exit-Refused $why
}
# (A dispatched run's other jobs aren't in the rollup, but ci-ok needs every job and fails on any failure, so they
# aren't checked twice, #2441.)
# No other check failed on the head either (#890): a green ci-ok once let #850 through with zizmor and
# fast-fail red. Per check (workflow and name), only its newest run counts, so a job re-run green clears
# its earlier failure. Not counted: qa-gate (pending until QA, #823), Auto-queue's queue job (#871) and
# Board sync's job (#1203: it runs on the PR's ready, draft and close events, but syncs the whole board, so
# its failure is never the PR's).
$failing = @('FAILURE', 'TIMED_OUT', 'ACTION_REQUIRED', 'STARTUP_FAILURE')
$runs = @($info.statusCheckRollup | Where-Object { $_.name -and $_.name -ne $ciName -and $_.name -ne 'qa-gate' -and
        -not ($_.name -eq 'queue' -and $_.workflowName -eq 'Auto-queue') -and
        -not ($_.name -eq 'sync' -and $_.workflowName -eq 'Board sync') })
foreach ($group in ($runs | Group-Object { "$($_.workflowName)/$($_.name)" })) {
    # The newest run of that check (#968's rule, shared with ci-ok's): by completion, else start.
    $newest = Select-NewestRun $group.Group
    if ("$($newest.conclusion)" -in $failing) {
        $label = if ($newest.workflowName) { "$($newest.workflowName) / $($newest.name)" } else { "$($newest.name)" }
        $why = "the check $label on the head is $("$($newest.conclusion)".ToLowerInvariant()), though $ciName passed."
        $first = Get-FirstFailedStep $newest
        if ($first) { $why += " First failed step: $first." }
        Exit-Refused $why
    }
}
if ($info.mergeable -eq 'CONFLICTING') { Exit-Refused 'it has a merge conflict.' }
$threadQuery = 'query($o: String!, $n: String!, $p: Int!) { repository(owner: $o, name: $n) { pullRequest(number: $p) { reviewThreads(first: 100) { nodes { isResolved } } } } }'
$threads = Invoke-Gh @('api', 'graphql', '-f', "query=$threadQuery", '-f', "o=$owner", '-f', "n=$name", '-F', "p=$Pr",
    '--jq', '[.data.repository.pullRequest.reviewThreads.nodes[] | select(.isResolved | not)] | length')
if ($null -eq $threads) { Exit-Error "can't read #$Pr's review threads." }
if ([int]$threads -gt 0) { Exit-Refused "$threads review thread(s) are unresolved." }

# 4. Into website: only the site, changelog fragments and the site's build workflow, which lives only on the
#    website branch (GitHub reads it from there), so a change to it can only merge this way (#1145). android/
#    needs QA (rule 53). Both are checked against the files, not the title.
if ($website) {
    # Case-sensitive, as the branch's paths are (#1145 self-review).
    $outside = @($files | Where-Object {
            $_ -cnotlike 'website/*' -and $_ -cnotlike 'docs/changelog.d/*' -and $_ -cne '.github/workflows/website.yml'
        })
    if ($outside.Count -gt 0) {
        Exit-Refused "it goes into website but changes $($outside.Count) file(s) outside website/, docs/changelog.d/ and .github/workflows/website.yml ($($outside[0]))."
    }
    # gh lists at most 100 files: the rule above can't vouch for files it didn't see.
    if ([int]$info.changedFiles -gt $files.Count) {
        Exit-Refused "it goes into website and changes $($info.changedFiles) files, more than the $($files.Count) gh listed, so the site-only rule can't be checked."
    }
    # The workflow makes the `build` check this merge trusts, so its own check can't vouch for a change to it.
    if (-not $AllowWorkflow -and ($files -ccontains '.github/workflows/website.yml')) {
        Exit-Refused "it changes .github/workflows/website.yml, the site's build, whose own build check can't vouch for it: the lead reads it and merges with -AllowWorkflow."
    }
}
$android = @(@($files) + @($previousPaths) | Where-Object { $_ -like 'android/*' })
# gh lists at most 100 files: a list that couldn't be read in full (the REST read above failed or came back short, so
# $filesFull is false and changedFiles is above the files listed) may hide android/ ones, so it needs QA too, as
# auto-queue's re-check counts it (#1111), or a PR would be queued and dequeued in turn. A list read in full is
# judged by what it holds (#2435). Never into website, whose rule above refuses a cut-short list.
$cutShort = -not $website -and -not $filesFull -and [int]$info.changedFiles -gt $files.Count
if ($android.Count -gt 0 -or $cutShort) {
    # QA's pass on this exact head (#762): a label belongs to the PR, not to the commit QA tested.
    $qaPass = Get-QaPass $Repo $head $me.Trim()
    if (-not $qaPass) {
        $what = if ($android.Count -gt 0) { "it changes $($android.Count) file(s) under android/" } else { "its file list is cut short ($($files.Count) of $($info.changedFiles)) and may hide android/ files" }
        Exit-Refused "$what and QA hasn't passed this head: no $QaStatusContext status on $($head.Substring(0, 7)) (qa-pass.ps1 sets it)."
    }
    $which = if ($android.Count -gt 0) { 'android/ changed' } else { 'file list cut short' }
    Write-Output "merge: $which; QA $($qaPass.Level) on this head."
}

# 5. The head review cleared.
if (-not $head.StartsWith($ReviewedHead, [StringComparison]::OrdinalIgnoreCase)) {
    Exit-Refused "the head moved: review cleared $ReviewedHead, the head is now $head."
}

if ($DryRun) {
    Write-Output "merge: #$Pr passes every check (dry run: not queued)."
    exit 0
}

# Queue it on exactly this head (into website: merge it, squashed; that branch has no queue).
$how = if ($website) { @('--squash') } else { @('--auto') }
# With gh's own message on failure (#871): "run it by hand" hid why a run went red.
[string[]] $mergeArgs = @('pr', 'merge', "$Pr", '--repo', $Repo) + $how + @('--match-head-commit', $head)
$mergeOut = & $gh @mergeArgs 2>&1
# auto-queue may have armed the PR first (#2199): "already enabled" is then no failure, provided the read below
# finds it queued or armed on this head. Only the queue has it; --squash into website never answers so.
$alreadyOn = $false
if ($LASTEXITCODE -ne 0) {
    $why = (@($mergeOut | ForEach-Object { "$_".Trim() } | Where-Object { $_ }) -join ' ') -replace '\p{Cc}', ''
    if ($why.Length -gt 300) { $why = $why.Substring(0, 300) + '...' }
    if (-not $why) { $why = 'gh printed nothing.' }
    if (-not $website -and $why -match '(?i)auto[- ]?merge is already enabled') { $alreadyOn = $true }
    else { Exit-Error "gh pr merge failed for #${Pr}: $why" }
}

# #2300: -AllowWorkflow did something only when the PR changes website.yml: then the merge leaves a signed
# comment (the retro and daily report count them), once per ref. Posted as soon as `gh pr merge` has succeeded,
# before the state read below can fail (a rerun is refused once the PR is merged), so a refused or failed merge
# posts nothing. If the comment fails the merge stands and the loud line says the record is missing.
if ($AllowWorkflow -and $website -and ($files -ccontains '.github/workflows/website.yml')) {
    $recordBody = Format-AllowWorkflowRecord 'mailbot.lead' $AskedBy $Ref
    $cRaw = Invoke-Gh @('pr', 'view', "$Pr", '--repo', $Repo, '--json', 'comments')
    $known = @()
    if ($cRaw) { try { $known = @(($cRaw | ConvertFrom-Json).comments) } catch { $known = @() } }
    if (Test-AllowWorkflowRecorded $known $me.Trim() $AskedBy $Ref) {
        Write-Output "merge: -AllowWorkflow is already recorded on #$Pr (ref $Ref)."
    } else {
        # -Once: a retry after a 5xx could post it twice (gh-call.ps1).
        $posted = Invoke-GhCall $gh @('pr', 'comment', "$Pr", '--repo', $Repo, '--body', $recordBody) -Write -Once
        if ($null -eq $posted) { Write-Output "merge: WARNING: #$Pr merged with -AllowWorkflow but the record comment could not be posted; post it by hand: $recordBody" }
        else { Write-Output "merge: recorded -AllowWorkflow on #$Pr (asked by $AskedBy, ref $Ref)." }
    }
}

# What GitHub says now (rule 46).
$stateQuery = 'query($o: String!, $n: String!, $p: Int!) { repository(owner: $o, name: $n) { pullRequest(number: $p) { state headRefOid mergeQueueEntry { state position } autoMergeRequest { enabledAt } } } }'
$now = Invoke-Gh @('api', 'graphql', '-f', "query=$stateQuery", '-f', "o=$owner", '-f', "n=$name", '-F', "p=$Pr",
    '--jq', '.data.repository.pullRequest')
if (-not $now) { Exit-Error "#$Pr's merge was requested, but its state couldn't be read; check it by hand." }
$s = $now | ConvertFrom-Json
# Someone else armed it, on another head: that is not this head queued (#2199).
if ($alreadyOn -and -not "$($s.headRefOid)".Equals($head, [StringComparison]::OrdinalIgnoreCase)) {
    Exit-Refused "the head moved: auto-merge was already on and the head is now $($s.headRefOid), not $head."
}
if ($s.state -eq 'MERGED') {
    Write-Output "merge: #$Pr is merged."
} elseif ($s.mergeQueueEntry) {
    Write-Output "merge: #$Pr is in the merge queue: $($s.mergeQueueEntry.state.ToLowerInvariant()), position $($s.mergeQueueEntry.position)."
} elseif ($s.autoMergeRequest) {
    Write-Output "merge: #$Pr has auto-merge on and isn't in the queue yet; GitHub adds it when its checks allow."
} else {
    Exit-Error "#$Pr is $($s.state.ToLowerInvariant()), not in the queue and without auto-merge: the request didn't take."
}

exit 0
