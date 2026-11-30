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
if ($failed -gt 0) { exit 1 }
Write-Host 'ok'
exit 0
