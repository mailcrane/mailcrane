<#
.SYNOPSIS
Tests issue-refs.ps1 (#1075): how a fleet PR's body names its issue.

.EXAMPLE
scripts/fleet/issue-refs.test.ps1
Prints "ok" and exits 0, or the failed checks and exits 1.
#>
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'issue-refs.ps1')
$failed = 0
function Check([bool] $Ok, [string] $What) {
    if (-not $Ok) { Write-Host "FAIL: $What" -ForegroundColor Red; $script:failed++ }
}
$repo = 'mailcrane/mailcrane'
foreach ($ok in @('Closes #12.', 'fixes: #3', 'Resolves mailcrane/mailcrane#7', "Text`nCloses #1, then more",
        'Part of #748, remaining: the Android half.', 'Part of #579, item 3', 'Part of: #579, items 2 and 4',
        'No issue: a docs note.')) {
    Check ($null -eq (Test-IssueRefs $ok $repo)) "names its issue: '$ok'"
}
foreach ($bad in @('', 'Tidies the parser. See #12.', 'Part of #748.', "No issue:`n`n## What this changes",
        '<!-- Closes #1 -->', "``````text`nCloses #1`n``````", 'Part of other/repo#5, remaining: x', 'Closes other/repo#5')) {
    Check ($null -ne (Test-IssueRefs $bad $repo)) "names no issue: '$bad'"
}
Check ((Test-IssueRefs 'Part of #748.' $repo) -match "not what's left") 'a bare Part of says what to add'
$refs = Get-PartRefs "Part of #70, items 1-3, remaining: items 5 and 6`nPart of #71, item 2" $repo
Check ($refs.Count -eq 2) 'two Part of lines'
Check ((@($refs[0].Items) -join ',') -eq '1,2,3' -and $refs[0].Remaining -eq 'items 5 and 6') "a range before 'remaining:' is ticked, the items after it are what's left (got '$(@($refs[0].Items) -join ',')' / '$($refs[0].Remaining)')"
Check ((@($refs[1].Items) -join ',') -eq '2') 'item 2'
# Review round 1: an Oxford comma, a repeated "item", and ~~~ code.
$nums = Get-ItemNumbers 'items 1, 2, and 4'
Check (($nums -join ',') -eq '1,2,4') "items 1, 2, and 4 (got '$($nums -join ',')')"
$nums = Get-ItemNumbers 'item 3 and item 5'
Check (($nums -join ',') -eq '3,5') "item 3 and item 5 (got '$($nums -join ',')')"
Check ($null -ne (Test-IssueRefs "~~~`nCloses #1`n~~~" $repo)) 'a Closes inside a ~~~ block names no issue'
Check ($null -ne (Test-IssueRefs 'Part of #5, remaining:' $repo)) 'an empty remaining names nothing left'
# #2292: a Refs-only body gets the fix line, with the digits only.
$m = Test-IssueRefs 'Refs #12' $repo
Check ($m -match 'Part of #12, remaining: <what is left>' -and $m -match "Closes #12") "Refs names the fix (got '$m')"
Check ((Test-IssueRefs 'Related to #7' $repo) -match 'Part of #7, remaining:') 'Related to'
Check ((Test-IssueRefs 'References: #8' $repo) -match 'Part of #8, remaining:') 'References:'
Check ((Test-IssueRefs "<!-- Refs #12 -->" $repo) -match 'names no issue: add') 'a Refs in a comment gets the generic message'
# #1650: Get-StrayClosingOf, the one rule merge.ps1, auto-queue.ps1, the queue gate and close-merged.ps1 share.
function Link([int] $N, [string] $Owner = 'mailcrane', [string] $Name = 'mailcrane') {
    @{ number = $N; repository = @{ name = $Name; owner = @{ login = $Owner } } }
}
function Info([string] $Body, [object[]] $Linked = @()) {
    [pscustomobject]@{ body = $Body; closingIssuesReferences = @($Linked) }
}
function Stray($Info) { @((Get-StrayClosingOf $Info $repo).Stray) -join ',' }
Check ((Stray (Info "Closes #50`n`n## Notes`nIts own fix: fixes #51")) -eq '#51') 'a keyword in the notes is stray'
Check ((Stray (Info 'Closes #50' @(Link 50))) -eq '') 'a linked issue a top line names is not stray'
Check ((Stray (Info 'Closes #50' @((Link 50), (Link 52)))) -eq '#52') 'a sidebar-only link is stray'
Check ((Stray (Info "Closes #50`r`n`r`n## Notes`r`nfixes #51`r`n")) -eq '#51') 'a CRLF body is read like an LF one'
Check ((Stray (Info 'Closes #50 and closes #51')) -eq '') 'two issues on the top line are both named'
Check ((Stray (Info 'Closes mailcrane/mailcrane#50' @(Link 50))) -eq '') 'an owner/name reference to this repo is named'
Check ((Stray (Info 'Closes #50' @(Link 9 'other' 'repo'))) -eq 'other/repo#9') 'a cross-repo sidebar link is stray'
Check ((Stray (Info "Closes #50`n<!-- fixes #51 -->`n``````text`nfixes #52`n``````")) -eq '') 'a keyword in a comment or code block closes nothing'
Check ((Stray (Info 'Bumps a crate. No keyword here.')) -eq '') 'a body with no keyword has no stray (Renovate-like)'
Check ((Stray (Info '')) -eq '') 'an empty body has no stray'
Check ((Get-StrayClosingOf (Info 'Closes #1') $repo).Closing -contains '#1') 'Closing lists what the merge closes'
# #2365: a leading byte order mark (U+FEFF, as Windows PowerShell 5.1's Set-Content -Encoding utf8 writes) is no part of the body.
$bom = [string][char]0xFEFF
foreach ($b in @("Closes #1`n", "Closes #1`r`nmore", "Closes #1, closes #2", "- Closes #1")) {
    $plain = (Get-ClosingLineIssues $b $repo) -join ','
    Check ((Get-ClosingLineIssues "$bom$b" $repo) -join ',' -eq $plain -and $plain) "a BOM before '$($b -replace "`r?`n", '|')' changes nothing in Get-ClosingLineIssues (plain '$plain')"
    Check ((Get-ClosingLineIssues "$bom$bom$b" $repo) -join ',' -eq $plain) 'two BOMs are both dropped'
    Check ((Get-ClosedIssues "$bom$b" $repo) -join ',' -eq ((Get-ClosedIssues $b $repo) -join ',')) 'Get-ClosedIssues ignores a leading BOM'
    Check ($null -eq (Test-IssueRefs "$bom$b" $repo)) 'Test-IssueRefs ignores a leading BOM'
}
Check ($null -eq (Test-IssueRefs "${bom}No issue: a note" $repo)) 'No issue: on line 1 after a BOM'
Check (@(Get-PartRefs "${bom}Part of #5, remaining: x" $repo).Count -eq 1) 'Get-PartRefs ignores a leading BOM'
Check ((Stray (Info "${bom}Closes #50`n`n## Notes`nfixes #51")) -eq '#51') 'Get-StrayClosingOf reads a BOM body like the plain one'
Check ((Stray (Info "${bom}Closes #50" @(Link 50))) -eq '') 'a BOM body names its linked issue'
Check ((Get-ClosingLineIssues "Text`n${bom}Closes #1" $repo).Count -eq 0) 'a BOM on line 2 is not a mark: that line is not a closing line'
Check ((Get-ClosingLineIssues "Clo${bom}ses #1" $repo).Count -eq 0) 'a U+FEFF inside a word is not tolerated'
Check ((Remove-BodyBom "a${bom}b") -eq "a${bom}b") 'a U+FEFF mid-body stays as written'
Check ((Remove-BodyBom "$bom$bom") -eq '' -and (Remove-BodyBom '') -eq '' -and (Remove-BodyBom $null) -eq '') 'a body of only BOMs, an empty one and null do not throw'
Check ((Get-ClosingLineIssues "$bom## Summary`nCloses #1" $repo).Count -eq 0) 'a closing line below a heading is still not a closing line'
if ($failed -gt 0) { exit 1 }
Write-Host 'ok'
exit 0
