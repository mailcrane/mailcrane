<#
.SYNOPSIS
Tests pr-overlap.ps1's Get-SourceOverlaps (#2686): which cleared PRs wait for an older one on the same source file.

.EXAMPLE
scripts/fleet/pr-overlap.test.ps1
Prints "ok" and exits 0, or the failed checks and exits 1.
#>
. (Join-Path $PSScriptRoot 'pr-overlap.ps1')
$failed = 0
function Check([bool] $Ok, [string] $What) {
    if (-not $Ok) { Write-Host "FAIL: $What" -ForegroundColor Red; $script:failed++ }
}
$now = [datetime]::Parse('2026-12-22T12:00:00Z').ToUniversalTime()
$fresh = $now.AddHours(-2)
function Rec([int] $N, [string[]] $Paths, [string] $Base = 'main', $At = $fresh) {
    [pscustomobject]@{ Number = $N; Base = $Base; Paths = $Paths; ClearedAt = $At }
}
function Rows($Prs) { @(Get-SourceOverlaps $Prs $now | ForEach-Object { "$($_.Newer)>$($_.Older):$($_.File)" }) -join ' ' }

Check ((Rows @((Rec 10 @('core/a.rs')), (Rec 11 @('core/a.rs', 'x.md')))) -eq '11>10:core/a.rs') 'two PRs on one .rs: the newer waits for the older'
Check ((Rows @((Rec 10 @('app/A.kt')), (Rec 11 @('app/A.kt')))) -eq '11>10:app/A.kt') 'a .kt file counts'
Check ((Rows @((Rec 11 @('core/a.rs')), (Rec 10 @('core/a.rs')))) -eq '11>10:core/a.rs') 'the list order does not matter, the number does'
foreach ($f in 'Cargo.lock', 'core/Cargo.toml', 'android/build.gradle.kts', 'docs/a.md', 'docs/changelog.d/1.fix.md', 'a/strings.xml', 'fixtures/a.eml', 'a/b.rs.bak', 'a/b.RS') {
    Check ((Rows @((Rec 10 @($f)), (Rec 11 @($f)))) -eq '') "'$f' is not a source file"
}
Check ((Rows @((Rec 10 @('core/a.rs')), (Rec 11 @('core/a.rs') 'website'))) -eq '') 'another base never overlaps'
Check ((Rows @((Rec 10 @('core/Lib.rs')), (Rec 11 @('core/lib.rs')))) -eq '') 'paths are compared case-sensitively'
Check ((Rows @((Rec 10 @('core\a.rs')), (Rec 11 @('core/a.rs')))) -eq '11>10:core/a.rs') 'a backslash reads as a slash'
Check ((Rows @((Rec 10 @('core/\u00e9.rs'.Replace('\u00e9', [string][char]0xE9))), (Rec 11 @("core/$([char]0xE9).rs")))) -eq "11>10:core/$([char]0xE9).rs") 'a non-ASCII path compares'
Check ((Rows @((Rec 10 @('a.rs')), (Rec 11 @('a.rs')), (Rec 12 @('a.rs')))) -eq '11>10:a.rs 12>10:a.rs') 'three on one file: both name the oldest, not a chain'
Check ((Rows @((Rec 10 @('a.rs')), (Rec 11 @('a.rs', 'b.rs')), (Rec 12 @('b.rs')))) -eq '11>10:a.rs 12>11:b.rs') 'a PR with a partner only on another file waits for that one'
# The 24 hour cap.
Check ((Rows @((Rec 10 @('a.rs') -At $now.AddHours(-25)), (Rec 11 @('a.rs')))) -eq '') 'cleared over 24 hours ago, the older holds nobody'
Check ((Rows @((Rec 10 @('a.rs') -At $now.AddHours(-23)), (Rec 11 @('a.rs')))) -eq '11>10:a.rs') 'cleared 23 hours ago, it still holds'
Check ((Rows @((Rec 10 @('a.rs') -At $null), (Rec 11 @('a.rs')))) -eq '11>10:a.rs') 'an unknown clearance time still holds'
Check ($OverlapHoldHours -eq 24) 'the cap is the named constant, 24'
Check ((Rows @((Rec 10 @('a.rs') -At $now.AddHours(-30)), (Rec 11 @('a.rs')), (Rec 12 @('a.rs')))) -eq '12>11:a.rs') 'a capped PR is skipped, the next older one holds'
# An older PR that depends on the newer one holds nobody (review of #2703).
$dep = Rec 10 @('a.rs'); $dep | Add-Member DependsOn @(11)
Check ((Rows @($dep, (Rec 11 @('a.rs')))) -eq '') 'an older PR that depends on the newer one does not hold it'
Check ((Rows @($dep, (Rec 11 @('a.rs')), (Rec 12 @('a.rs')))) -eq '12>10:a.rs') 'it still holds a newer PR it does not depend on'
$dep2 = Rec 10 @('a.rs'); $dep2 | Add-Member DependsOn @(9)
Check ((Rows @($dep2, (Rec 11 @('a.rs')))) -eq '11>10:a.rs') 'a dependency on some other PR changes nothing'
# Odd inputs.
Check ((Rows @((Rec 10 $null), (Rec 11 @('a.rs')))) -eq '') 'a list that could not be read makes no claim'
Check ((Rows @((Rec 10 @()), (Rec 11 @('a.rs')))) -eq '') 'an empty file list overlaps nothing'
Check ((Rows @([pscustomobject]@{ Number = 10; Base = 'main' }, (Rec 11 @('a.rs')))) -eq '') 'a record with no Paths property is skipped'
Check ((Rows @((Rec 10 @('a.rs')), (Rec 10 @('a.rs')))) -eq '') 'the same PR twice does not overlap itself'
Check ((Rows @()) -eq '' -and (Rows $null) -eq '') 'no PRs, no rows'
Check (@(Get-SourceOverlaps @() $now).Count -eq 0) 'the empty answer is an empty array'
if ($failed -gt 0) { exit 1 }
Write-Host 'ok'
exit 0
