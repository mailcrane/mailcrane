<#
.SYNOPSIS
Closes the issues a just-merged PR fixes (#897), through close-issue.ps1.

.DESCRIPTION
Run by .github/workflows/close-merged.yml on every push to main or website. GitHub closes linked
issues itself only when the merging actor may write issues; PRs that auto-queue puts in the merge
queue are merged as the roadmap app, and their issues stayed open (17 closed by hand on 29 Nov).

For each pushed commit it asks GitHub which merged PRs contain it, reads each PR's body, and runs
close-issue.ps1 for every issue named with a closing keyword: "Closes #n", "Fixes #n" or "Resolves #n"
(any tense or case, an optional colon, or this repository's owner/name#n). "Part of #n", "See #n" and
links set by hand in the sidebar close nothing. close-issue.ps1 decides the rest from GitHub itself
(the PR merged, the fleet's PR or a body unedited since the merge, rule 96), so this script can't
close anything a person couldn't with close-issue.ps1.

In the fleet account's PRs only issues a Closes line at the top of the body names (Get-ClosingLineIssues) close (#1650): a keyword in the
notes, added after the PR was queued, is refused with a line saying so and no close-issue.ps1 call. merge.ps1,
auto-queue.ps1 and the queue gate refuse such a body before the merge; this is the last line of defence.

For "Part of #n" (#1075, parsed by issue-refs.ps1), only in a PR the fleet's account opened (rule 96):
"item N" before "remaining:" (or "items 2 and 4", "items 1-3") ticks those checklist boxes in the
issue's body, counted over its `- [ ]` lines outside comments and code, and one comment per issue says
what's left (the text after "remaining:", mentions defused) and what was ticked. Once per PR and issue:
a run that finds that comment does nothing.

-Pr <n> (#727) handles a PR merged into a stacked parent branch (any base but main and website, which the
push run covers): it closes nothing, since the fix has not reached main and may never (the parent can be
abandoned). For a fleet PR it posts one comment on each open issue the PR names with a closing keyword,
saying where the fix went; once the parent merges into main, the push run closes the issue as usual. Once
per PR and issue (the comment is the marker). Run by close-merged.yml on `pull_request_target: closed`.

A refusal is printed and isn't an error. Exit code: 0, or 1 when GitHub couldn't be read or
close-issue.ps1 hit an error (#871: one item's refusal doesn't fail the run).

The `gh` it runs can be swapped through $env:CLOSE_MERGED_GH, which close-merged.test.ps1 uses; it
passes $env:CLOSE_ISSUE_GH on to close-issue.ps1 unchanged.

.EXAMPLE
scripts/fleet/close-merged.ps1 -Sha '3f2c1d0 9a8b7c6' -DryRun
#>
[CmdletBinding()]
param(
    # The pushed commits, separated by spaces or commas (powershell -File passes one string).
    [string] $Sha,
    # A merged PR's number: the stacked-merge comment (#727) instead of closing, see above.
    [Alias("Pr")] [int] $PrNumber,
    [string] $Repo = 'mailcrane/mailcrane',
    [switch] $DryRun
)

$gh = if ($env:CLOSE_MERGED_GH) { $env:CLOSE_MERGED_GH } else { 'gh' }
$closeIssue = Join-Path $PSScriptRoot 'close-issue.ps1'

. (Join-Path $PSScriptRoot 'gh-call.ps1')
function Invoke-Gh([string[]] $Arguments) {
    # gh's output is UTF-8; read it as such (#2603).
    $savedEnc = Enter-GhUtf8
    try { $out = & $gh @Arguments 2>$null; $code = $LASTEXITCODE } finally { Exit-GhUtf8 $savedEnc }
    if ($code -ne 0) { return $null }
    return ($out -join "`n")
}

. (Join-Path $PSScriptRoot 'issue-refs.ps1')


# $Body with checklist items $Items ticked, counted 1-based over the body's `- [ ]` lines as a reader sees
# them: lines inside HTML comments or code blocks don't count (the whole body, not only a follow-up list).
function Set-Ticked([string] $Body, [int[]] $Items) {
    $hidden = [regex]::Matches($Body, $script:BodyNoisePattern)
    $lines = $Body -split "`n"
    $k = 0
    $at = 0
    for ($i = 0; $i -lt $lines.Count; $i++) {
        $start = $at
        $at += $lines[$i].Length + 1
        if (@($hidden | Where-Object { $start -ge $_.Index -and $start -lt $_.Index + $_.Length }).Count -gt 0) { continue }
        if ($lines[$i] -match '^(\s*[-*]\s+)\[( |x|X)\](.*)$') {
            $k++
            if ($Items -contains $k) { $lines[$i] = "$($Matches[1])[x]$($Matches[3])" }
        }
    }
    return ($lines -join "`n")
}

# For a merged fleet PR's "Part of #n" lines (#1075): per issue, ticks the items named and posts one
# comment saying what's left and what was ticked. That comment is the record: a later run that finds it
# (the same merged PR can come up in more than one push) does nothing, so a box a person unticked stays
# unticked and nothing is posted twice. Ticking rewrites the issue's body as read a moment before; an
# edit landing in between is lost (accepted: the window is one API call). Errors add to $script:errors.
function Update-PartOf($Pr) {
    $fleet = "$env:CLOSE_ISSUE_FLEET_ACCOUNT"
    if (-not $fleet -or "$($Pr.user.login)" -ne $fleet) { return }
    $byIssue = [ordered]@{}
    foreach ($ref in (Get-PartRefs (Remove-BodyBom "$($Pr.body)") $Repo)) {
        # A string key: an [ordered] dictionary reads an int key as a position.
        $key = "$($ref.Issue)"
        if (-not $byIssue.Contains($key)) { $byIssue[$key] = @{ Left = @(); Items = @() } }
        if ($ref.Remaining) { $byIssue[$key].Left += $ref.Remaining }
        $byIssue[$key].Items += $ref.Items
    }
    $tag = "close-merged: #$($Pr.number) |"
    foreach ($n in $byIssue.Keys) {
        $left = ($byIssue[$n].Left -join '; ')
        $items = @($byIssue[$n].Items | Select-Object -Unique)
        if (-not $left -and $items.Count -eq 0) { continue }
        $marker = "**auto-close:** #$($Pr.number) merged, part of this issue."
        # Every page of comments, the marker counted with jq. A failed read is an error, not "not yet".
        $found = Invoke-Gh @('api', '--paginate', "repos/$Repo/issues/$n/comments", '--jq', ".[] | select(.body | startswith(`"$marker`")) | .id")
        if ($null -eq $found) { Write-Output "$tag can't read #$n's comments."; $script:errors++; continue }
        if ("$found".Trim()) { Write-Output "$tag done on #$n already"; continue }
        $note = $marker
        if ($left) {
            if ($left.Length -gt 500) { $left = $left.Substring(0, 500) + '...' }
            # Mentions are defused, so the workflow notifies nobody (a zero-width space after each @).
            $note += " Remaining: $($left.Replace('@', "@$([char]0x200B)"))"
        }
        if ($items.Count -gt 0) {
            $raw = Invoke-Gh @('api', "repos/$Repo/issues/$n")
            if ($null -eq $raw) { Write-Output "$tag can't read #$n to tick items."; $script:errors++; continue }
            $body = "$(($raw | ConvertFrom-Json).body)"
            $ticked = Set-Ticked $body $items
            if ($ticked -eq $body) {
                Write-Output "$tag #$n's items $($items -join ', ') are ticked already or missing"
            } elseif ($DryRun) {
                Write-Output "$tag would tick #$n's items $($items -join ', ')"
            } elseif ($null -eq (Invoke-Gh @('api', '-X', 'PATCH', "repos/$Repo/issues/$n", '-f', "body=$ticked"))) {
                Write-Output "$tag can't tick #$n's items."; $script:errors++; continue
            } else {
                Write-Output "$tag ticked #$n's items $($items -join ', ')"
            }
            $note += " Items: $($items -join ', ')."
        }
        if ($DryRun) {
            Write-Output "$tag would post on #$n"
        } elseif ($null -eq (Invoke-Gh @('issue', 'comment', "$n", '--repo', $Repo, '--body', $note))) {
            Write-Output "$tag can't post on #$n."; $script:errors++
        } else {
            Write-Output "$tag posted on #$n"
        }
    }
}

# A merged PR into a stacked parent branch (#727): comments where the fix went, closes nothing.
function Update-Stacked([int] $Number) {
    $tag = "close-merged: #$Number |"
    $raw = Invoke-Gh @('api', "repos/$Repo/pulls/$Number")
    if ($null -eq $raw) { Write-Host "$tag can't read the PR."; return 1 }
    $pr = $raw | ConvertFrom-Json
    $base = "$($pr.base.ref)"
    if (-not $pr.merged_at) { Write-Host "$tag not merged: nothing to say."; return 0 }
    if ($base -in @('main', 'website')) { Write-Host "$tag went into ${base}: the push run closes its issues."; return 0 }
    # Rule 96: the closing line is the PR author's text; only the fleet account's PRs count.
    $fleet = "$env:CLOSE_ISSUE_FLEET_ACCOUNT"
    if (-not $fleet -or "$($pr.user.login)" -ne $fleet) { Write-Host "$tag isn't the fleet account's PR: skipped (rule 96)."; return 0 }
    $issues = Get-ClosedIssues (Remove-BodyBom "$($pr.body)") $Repo
    if ($issues.Count -eq 0) { Write-Host "$tag closes no issue."; return 0 }
    $where = "branch ``$base``"
    $owner = ($Repo -split '/')[0]
    $parent = Invoke-Gh @('api', "repos/$Repo/pulls?state=all&head=${owner}:$base")
    if ($parent) {
        # An open PR first, then the newest: a branch can be the head of an abandoned PR and a live one.
        $p = ($parent | ConvertFrom-Json) | ForEach-Object { $_ } | Sort-Object @{ Expression = { if ("$($_.state)" -eq 'open') { 0 } else { 1 } } }, @{ Expression = { [int]$_.number }; Descending = $true } | Select-Object -First 1
        if ($p -and $p.number) { $where = "#$($p.number)'s branch ``$base``" }
    }
    $errs = 0
    $marker = "**auto-close:** #$Number merged into a stacked branch."
    foreach ($n in $issues) {
        $state = Invoke-Gh @('issue', 'view', "$n", '--repo', $Repo, '--json', 'state')
        if ($null -eq $state) { Write-Host "$tag can't read #$n."; $errs++; continue }
        if (($state | ConvertFrom-Json).state -ne 'OPEN') { Write-Host "$tag #$n is closed already."; continue }
        $found = Invoke-Gh @('api', '--paginate', "repos/$Repo/issues/$n/comments", '--jq', ".[] | select(.body | startswith(`"$marker`")) | .id")
        if ($null -eq $found) { Write-Host "$tag can't read #$n's comments."; $errs++; continue }
        if ("$found".Trim()) { Write-Host "$tag done on #$n already"; continue }
        $note = "$marker Fixed in #$Number, merged into $where; the issue closes when this PR's commits reach main with it. If the parent is squashed, or never merges, close it by hand with close-issue.ps1 once the fix is on main."
        if ($DryRun) { Write-Host "$tag would post on #$n" }
        elseif ($null -eq (Invoke-Gh @('issue', 'comment', "$n", '--repo', $Repo, '--body', $note))) { Write-Host "$tag can't post on #$n."; $errs++ }
        else { Write-Host "$tag posted on #$n" }
    }
    if ($errs -gt 0) { return 1 }
    return 0
}
if ($PrNumber -gt 0) { exit (Update-Stacked $PrNumber) }
if (-not $Sha) { Write-Output 'close-merged: give -Sha (the pushed commits) or -Pr (a merged PR number).'; exit 1 }

$errors = 0
# Set when GitHub's rate limit stops close-issue.ps1 (exit 3): the loops stop (#1019).
$stopped = $false
$done = @()
foreach ($commit in @($Sha -split '[\s,]+' | Where-Object { $_ })) {
    if ($commit -notmatch '^[0-9a-fA-F]{7,40}$') { Write-Output "close-merged: skipped '$commit': not a commit SHA."; continue }
    $raw = Invoke-Gh @('api', "repos/$Repo/commits/$commit/pulls")
    if ($null -eq $raw) { Write-Output "close-merged: can't read the PRs of $commit."; $errors++; continue }
    foreach ($pr in @($raw | ConvertFrom-Json)) {
        if (-not $pr -or -not $pr.merged_at -or $done -contains $pr.number) { continue }
        $done += $pr.number
        Update-PartOf $pr
        $issues = Get-ClosedIssues (Remove-BodyBom "$($pr.body)") $Repo
        if ($issues.Count -eq 0) { Write-Output "close-merged: #$($pr.number) closes no issue."; continue }
        # Only an issue a closing line at the top names (#1650): merge.ps1 checks that when it queues, but a body
        # edited afterwards, or a PR merged by hand, can name one in its notes ("its own fix: #1510").
        # Only the fleet account's PRs, the ones merge.ps1 gates: a person's own PR keeps closing what it names.
        $fleetAcct = "$env:CLOSE_ISSUE_FLEET_ACCOUNT"
        $gated = $fleetAcct -and "$($pr.user.login)" -eq $fleetAcct
        $named = @((Get-ClosingLineIssues (Remove-BodyBom "$($pr.body)") $Repo))
        foreach ($n in $issues) {
            if ($gated -and $named -notcontains "#$n") {
                Write-Output "close-merged: #$($pr.number) | refused: #$n isn't named on a Closes line at the top (#1650)."
                continue
            }
            [string[]] $closeArgs = @('-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', $closeIssue, "$n", '-Repo', $Repo)
            if ($DryRun) { $closeArgs += '-DryRun' }
            $out = & (Get-Process -Id $PID).Path @closeArgs
            $code = $LASTEXITCODE
            $out | ForEach-Object { Write-Output "close-merged: #$($pr.number) | $_" }
            if ($code -eq 3) {
                # GitHub's rate limit stopped close-issue.ps1 (#1019, rule 128): no more calls this run.
                Write-Output "::warning title=close-merged: rate-limited::GitHub's rate limit stopped close-issue.ps1 on #${n}: no more issues this run (rule 128)."
                $stopped = $true
                break
            }
            if ($code -ne 0 -and $code -ne 2) { $errors++ }
        }
        if ($stopped) { break }
    }
    if ($stopped) { break }
}
if ($errors -gt 0) { exit 1 }
exit 0
