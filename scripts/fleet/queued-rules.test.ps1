<#
.SYNOPSIS
Tests queued-rules.ps1 (#2192-#2195): the rules merge.ps1 queues under, read again by auto-queue and the queue gate.

.EXAMPLE
scripts/fleet/queued-rules.test.ps1
Prints "ok" and exits 0, or the failed checks and exits 1.
#>
$ErrorActionPreference = 'Stop'
$failed = 0
function Check([bool] $Ok, [string] $What) {
    if (-not $Ok) { Write-Host "FAIL: $What" -ForegroundColor Red; $script:failed++ }
}
# A stand-in for gh: issue states by number (state, merged), the release window's list, and a call count.
$script:issues = @{ '98' = '{"state":"closed"}'; '99' = '{"state":"open"}'; '97' = '{"state":"closed","pull_request":{"merged_at":"2026-11-28T18:00:00Z"}}'; '96' = '{"state":"open","pull_request":{"merged_at":null}}' }
$script:windowCount = '0'
$script:windowCalls = 0
function Invoke-Gh([string[]] $Arguments, [switch] $Once) {
    $all = $Arguments -join ' '
    if ($all -match 'issue list') { $script:windowCalls++; return $script:windowCount }
    if ($all -match '^api repos/.+/issues/(\d+)$') { return $script:issues[$Matches[1]] }
    return $null
}
. (Join-Path $PSScriptRoot 'queued-rules.ps1')
$repo = 'mailcrane/mailcrane'
$ok = 'Self-review: done (medium, 2 findings, 2 fixed)'

# The self-review line (#2192): the verdicts merge.ps1 has always given.
Check ($null -eq (Get-SelfReviewProblem "Closes #1`n$ok" $false @('core/a.rs') $true)) 'a body with the line passes'
Check ($null -ne (Get-SelfReviewProblem 'Closes #1' $false @('core/a.rs') $true)) 'a body without it fails'
Check ((Get-SelfReviewProblem 'Closes #1' $false @('core/a.rs') $true) -match "no 'Self-review: done") "the text is merge.ps1's"
Check ($null -ne (Get-SelfReviewProblem "<!-- $ok -->" $false @('core/a.rs') $true)) 'the line inside an HTML comment is dropped first'
Check ($null -ne (Get-SelfReviewProblem 'self-review: done (2 findings, 2 fixed)' $false @('core/a.rs') $true)) 'lowercase is refused (case-sensitive)'
Check ($null -ne (Get-SelfReviewProblem 'Self-review: done (2 findings, 2 fixed, remarks)' $false @('core/a.rs') $true)) 'remarks inside the brackets are refused'
Check ($null -eq (Get-SelfReviewProblem "Intro`r`n$ok`r`nmore" $false @('core/a.rs') $true)) 'Windows line endings'
Check ($null -eq (Get-SelfReviewProblem "caf$([char]0xE9)`n$ok" $false @('core/a.rs') $true)) 'non-ASCII body text'
# #2365: a leading BOM is no part of the body, so a line 1 Self-review still counts; a mid-body one is text.
$bom = [string][char]0xFEFF
Check ($null -eq (Get-SelfReviewProblem "$bom$ok`nCloses #1" $false @('core/a.rs') $true)) 'a BOM before the Self-review line on line 1'
Check ($null -eq (Get-SelfReviewProblem "$bom$bom$ok" $false @('core/a.rs') $true)) 'two BOMs before it'
Check ($null -ne (Get-SelfReviewProblem "$bom" $false @('core/a.rs') $true)) 'a body of only a BOM has no line, no throw'
Check ($null -ne (Get-SelfReviewProblem "Closes #1`n${bom}x$ok" $false @('core/a.rs') $true)) 'a BOM mid-body is not stripped'
Check ($null -eq (Get-SelfReviewProblem 'nothing' $true @('core/a.rs') $true)) "Renovate's PR is exempt"
Check ($null -eq (Get-SelfReviewProblem 'nothing' $false @('docs/a.md', 'README.md', 'website/x.html', '.claude/agents/a.md') $true)) 'a docs-only PR is exempt'
Check ($null -ne (Get-SelfReviewProblem 'nothing' $false @('docs/a.md', 'src/b/c.md') $true)) 'a nested .md is not top-level docs'
Check ($null -ne (Get-SelfReviewProblem 'nothing' $false @('docs/a.md') $false)) 'a list cut short is not docs-only'
Check ($null -ne (Get-SelfReviewProblem 'nothing' $false @() $true)) 'no files is not docs-only'

# #1620: an unreadable main copy (offline or rate-limited gh) falls back to the local file, and never refuses by itself.
Check ($null -eq (Get-SelfReviewProblem $ok $false @('core/a.rs') $true 'mailcrane/mailcrane')) 'gh cannot read main: the local pattern accepts a good line'
Check ((Get-SelfReviewProblem 'Closes #1' $false @('core/a.rs') $true 'mailcrane/mailcrane') -match "checkout's pattern copy, main's couldn't be read") 'a refusal on the local copy says it may be stale'

# The release window (#2195).
$script:called = 0
$open = { $script:called++; $true }
Check ($null -ne (Get-ReleaseWindowProblem @('fleet') $false $open)) 'a feature PR in the window is refused'
Check ((Get-ReleaseWindowProblem @('fleet') $false $open) -match 'release window: fixes only \(#1018\)') "the text is merge.ps1's"
$script:called = 0
Check ($null -eq (Get-ReleaseWindowProblem @('fleet', 'bug') $false $open)) 'a bug PR passes'
Check ($null -eq (Get-ReleaseWindowProblem @('fleet', 'release') $false $open)) 'the version PR passes'
Check ($null -eq (Get-ReleaseWindowProblem @('fleet') $true $open)) 'website is exempt'
Check ($script:called -eq 0) 'the window is asked only when the labels do not settle it'
Check ($null -eq (Get-ReleaseWindowProblem @('fleet') $false { $false })) 'a closed window passes'
Check ($null -ne (Get-ReleaseWindowProblem @('fleet') $false { $null })) 'an unknown window counts as open by default'
Check ($null -eq (Get-ReleaseWindowProblem @('fleet') $false { $null } $false)) 'an unknown window leaves the PR as it is when told so'

# Depends on (#2193).
Check ($null -eq (Get-DependsProblem $repo 'Depends on #98, #97' 7)) 'closed issues and merged PRs are done'
Check ((Get-DependsProblem $repo 'Depends on #98 and #99' 7) -eq 'it depends on #99, not merged or closed yet.') "the text is merge.ps1's"
Check ($null -ne (Get-DependsProblem $repo 'Depends on #96' 7)) 'a PR closed unmerged is not done'
Check ($null -eq (Get-DependsProblem $repo 'Nothing here depends on #99' 7)) 'a negated mention is no dependency'
Check ($null -eq (Get-DependsProblem $repo 'Depends on #99' 7 @('#99'))) 'a PR ahead in the group counts as done'
Check ($null -ne (Get-DependsProblem $repo 'Depends on #99' 7 @('#98'))) 'one not in the group does not'
Check ((Get-DependsProblem $repo 'Depends on #55' 7) -match '#55 \(unreadable\)') 'an unreadable dependency is open'
Check ($null -eq (Get-DependsProblem $repo 'Depends on #55' 7 -SkipUnreadable)) 'and no reason to act when told to skip them'
Check ($null -ne (Get-DependsProblem $repo 'Depends on #99, #55' 7 -SkipUnreadable)) 'a readable open one still counts'
$script:issues['7'] = '{"state":"open","pull_request":{"merged_at":null}}'
Check ((Get-DependsProblem $repo 'Depends on #7' 7) -match "#7 is this PR itself") 'a self-reference says so'

# Everything together.
function New-Info([string] $Body, [string[]] $Labels = @('fleet'), [string] $Author = 'fleet-account', [string] $Base = 'main', [string[]] $Files = @('core/a.rs'), $Linked = @()) {
    [pscustomobject]@{ Number = 7; Body = $Body; Author = $Author; Base = $Base; Labels = $Labels; Files = $Files; Total = @($Files).Count; Linked = $Linked }
}
$good = "Closes #50`n$ok"
$closed = { $false }
Check (@(Get-QueuedProblems (New-Info $good) $repo $closed).Count -eq 0) 'a body that passes every rule has no problem'
Check (@(Get-QueuedProblems (New-Info "$bom$good") $repo $closed).Count -eq 0) 'the same body after a BOM has no problem either (#2365)'
Check (@(Get-QueuedProblems (New-Info "$bom$ok`nCloses #50") $repo $closed).Count -eq 0) 'a BOM, then the Self-review line on line 1 (#2365)'
$p = @(Get-QueuedProblems (New-Info "${bom}Tidies.`n$ok") $repo $closed)
Check ($p.Count -eq 1 -and $p[0].Key -eq 'issue-refs') 'a BOM hides no real problem (#2365)'
$p = @(Get-QueuedProblems (New-Info "${bom}$good`nDepends on #99") $repo $closed)
Check ($p.Count -eq 1 -and $p[0].Key -eq 'depends') 'a BOM body still sees its open dependency (#2365)'
Check ($null -eq (Get-QueuedProblems ([pscustomobject]@{ Body = $null; Number = 7; Labels = @() }) $repo $closed)) 'no body is no verdict'
$p = @(Get-QueuedProblems (New-Info "Closes #50`n`nSome text`n`nThis fixes #51 too.") $repo $closed)
Check (($p.Key -join ';') -match 'self-review' -and ($p.Key -join ';') -match 'stray=#51') "a missing line and a stray keyword are both named ($($p.Key -join ';'))"
$p = @(Get-QueuedProblems (New-Info "Tidies.`n$ok") $repo $closed)
Check ($p.Count -eq 1 -and $p[0].Key -eq 'issue-refs' -and $p[0].Text -match 'names no issue') 'a body naming no issue is the issue-references problem'
$p = @(Get-QueuedProblems (New-Info "$good`nDepends on #99") $repo $closed)
Check ($p.Count -eq 1 -and $p[0].Key -eq 'depends') 'an open dependency'
$p = @(Get-QueuedProblems (New-Info "$good`nDepends on #99") $repo $closed @('#99'))
Check ($p.Count -eq 0) 'an open dependency ahead in the group is done'
$p = @(Get-QueuedProblems (New-Info "$good`nDepends on #55") $repo $closed)
Check ($p.Count -eq 0) 'an unreadable dependency leaves it alone, as auto-queue reads it'
$p = @(Get-QueuedProblems (New-Info "$good`nDepends on #55") $repo $closed -FailClosed)
Check ($p.Count -eq 1) 'and fails the gate closed'
$p = @(Get-QueuedProblems (New-Info $good) $repo { $true })
Check ($p.Count -eq 1 -and $p[0].Key -eq 'window') 'an open window refuses a feature PR'
$p = @(Get-QueuedProblems (New-Info $good @('fleet', 'bug')) $repo { $true })
Check ($p.Count -eq 0) 'the bug label settles it'
$p = @(Get-QueuedProblems (New-Info $good) $repo { $null })
Check ($p.Count -eq 0) 'an unknown window leaves an armed PR alone'
$p = @(Get-QueuedProblems (New-Info $good) $repo { $null } -FailClosed)
Check ($p.Count -eq 1) 'and counts as open in the gate'
$p = @(Get-QueuedProblems (New-Info "Nothing`nfixes #51" -Author 'app/renovate') $repo $closed)
Check ($p.Count -eq 0) "Renovate's PR is exempt from the body rules"
$p = @(Get-QueuedProblems (New-Info 'x' -Author 'app/renovate') $repo { $true })
Check ($p.Count -eq 1 -and $p[0].Key -eq 'window') 'but not from the release window'

if ($failed -gt 0) { Write-Host "$failed check(s) failed" -ForegroundColor Red; exit 1 }
Write-Output 'ok'
exit 0
