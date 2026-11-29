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

For "Part of #n" (#1075, parsed by issue-refs.ps1), only in a PR the fleet's account opened (rule 96):
the text after "remaining:" on that line is posted on the issue once (mentions defused), so what's left
is on record, and "item N" before it (or "items 2 and 4", "items 1-3") ticks those checklist boxes in
the issue's body, counted over its `- [ ]` lines outside code blocks.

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
    [Parameter(Mandatory)] [string] $Sha,
    [string] $Repo = 'mailcrane/mailcrane',
    [switch] $DryRun
)

$gh = if ($env:CLOSE_MERGED_GH) { $env:CLOSE_MERGED_GH } else { 'gh' }
$closeIssue = Join-Path $PSScriptRoot 'close-issue.ps1'

function Invoke-Gh([string[]] $Arguments) {
    $out = & $gh @Arguments 2>$null
    if ($LASTEXITCODE -ne 0) { return $null }
    return ($out -join "`n")
}

# The issues a PR body closes, in order, each once. Only this repository's issues.
function Get-ClosedIssues([string] $Body) {
    $repoRef = [regex]::Escape($Repo)
    $pattern = "(?im)\b(?:close[sd]?|fix(?:e[sd])?|resolve[sd]?)\s*:?\s+(?:$repoRef)?#(\d+)\b"
    $seen = @()
    foreach ($m in [regex]::Matches("$Body", $pattern)) {
        $n = [int]$m.Groups[1].Value
        if ($seen -notcontains $n) { $seen += $n }
    }
    return , $seen
}

. (Join-Path $PSScriptRoot 'issue-refs.ps1')

# $Body with checklist items $Items ticked, counted 1-based over the body's `- [ ]` lines outside fenced
# code blocks (the whole body, not only a follow-up list).
function Set-Ticked([string] $Body, [int[]] $Items) {
    $lines = $Body -split "`n"
    $k = 0
    $inCode = $false
    for ($i = 0; $i -lt $lines.Count; $i++) {
        if ($lines[$i] -match '^\s*```') { $inCode = -not $inCode; continue }
        if ($inCode) { continue }
        if ($lines[$i] -match '^(\s*[-*]\s+)\[( |x|X)\](.*)$') {
            $k++
            if ($Items -contains $k) { $lines[$i] = "$($Matches[1])[x]$($Matches[3])" }
        }
    }
    return ($lines -join "`n")
}

# Posts what's left and ticks the items for a merged fleet PR's "Part of #n" lines (#1075). Errors add to
# $script:errors; what it does is printed.
function Update-PartOf($Pr) {
    $fleet = "$env:CLOSE_ISSUE_FLEET_ACCOUNT"
    if (-not $fleet -or "$($Pr.user.login)" -ne $fleet) { return }
    foreach ($ref in (Get-PartRefs "$($Pr.body)" $Repo)) {
        $n = $ref.Issue
        if ($ref.Remaining) {
            $left = $ref.Remaining
            if ($left.Length -gt 500) { $left = $left.Substring(0, 500) + '...' }
            # Mentions are defused, so the workflow notifies nobody (a zero-width space after each @).
            $left = $left.Replace('@', "@$([char]0x200B)")
            $marker = "**auto-close:** #$($Pr.number) merged, part of this issue."
            # Once per PR and issue: the same merged PR can come up in more than one push.
            $seen = Invoke-Gh @('api', "repos/$Repo/issues/$n/comments?per_page=100", '--jq', '[.[].body]')
            if ($seen -and "$seen".Contains($marker)) {
                Write-Output "close-merged: #$($Pr.number) | what's left is on #$n already"
            } elseif ($DryRun) {
                Write-Output "close-merged: #$($Pr.number) | would post what's left on #$n"
            } elseif ($null -eq (Invoke-Gh @('issue', 'comment', "$n", '--repo', $Repo, '--body', "$marker Remaining: $left"))) {
                Write-Output "close-merged: #$($Pr.number) | can't post what's left on #$n."; $script:errors++
            } else {
                Write-Output "close-merged: #$($Pr.number) | posted what's left on #$n"
            }
        }
        if ($ref.Items.Count -gt 0) {
            $raw = Invoke-Gh @('api', "repos/$Repo/issues/$n")
            if ($null -eq $raw) { Write-Output "close-merged: #$($Pr.number) | can't read #$n to tick items."; $script:errors++; continue }
            $body = "$(($raw | ConvertFrom-Json).body)"
            $ticked = Set-Ticked $body $ref.Items
            if ($ticked -eq $body) { Write-Output "close-merged: #$($Pr.number) | #$n's items $($ref.Items -join ', ') are ticked already or missing"; continue }
            if ($DryRun) {
                Write-Output "close-merged: #$($Pr.number) | would tick #$n's items $($ref.Items -join ', ')"
            } elseif ($null -eq (Invoke-Gh @('api', '-X', 'PATCH', "repos/$Repo/issues/$n", '-f', "body=$ticked"))) {
                Write-Output "close-merged: #$($Pr.number) | can't tick #$n's items."; $script:errors++
            } else {
                Write-Output "close-merged: #$($Pr.number) | ticked #$n's items $($ref.Items -join ', ')"
            }
        }
    }
}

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
        $issues = Get-ClosedIssues "$($pr.body)"
        if ($issues.Count -eq 0) { Write-Output "close-merged: #$($pr.number) closes no issue."; continue }
        foreach ($n in $issues) {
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
