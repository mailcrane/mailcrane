<#
.SYNOPSIS
Tests retro.ps1's rule for "a push review asked for" (#598, review's finding on #787) with real comment
texts: a review comment that isn't a clearance asks; a clearance asks only when it offers a nit; a
clearance's own words ("no blocking findings", "fix verified", "Nit, not blocking") don't; and only the
fleet account's comments count.

.EXAMPLE
scripts/fleet/retro.test.ps1
Prints one line per check and exits 0, or 1 when any check failed.
#>
$failed = 0
function Check([bool] $ok, [string] $what) {
    if ($ok) { Write-Output "ok   $what" } else { Write-Output "FAIL $what"; $script:failed++ }
}

$env:MAILCRANE_RETRO_LIB = '1'
. (Join-Path $PSScriptRoot 'retro.ps1')
Remove-Item Env:MAILCRANE_RETRO_LIB

$f = 'fleet-account'
$cases = @(
    @{ body = '**mailbot.review:** Review of ccbe0c5: 5 findings. 3 must be fixed before this merges.'; login = $f; ask = $true; what = 'a findings round asks' },
    @{ body = '**mailbot.review:** Review of d0224b5 (round 2): all 3 data-risk findings are fixed. One changelog line still claims the reverted change; please fix it.'; login = $f; ask = $true; what = 'a round-2 comment asking for a fix asks' },
    @{ body = '**mailbot.review:** Review of 217c59a: no findings that block the merge, 1 optional nit.'; login = $f; ask = $true; what = 'a clearance offering "1 optional nit" asks' },
    @{ body = '**mailbot.review:** #744 9c0171e0 (clear.ps1): no blocking findings, cleared. One fail-safe nit: -Revoke of an older commit should keep the label.'; login = $f; ask = $true; what = 'a clearance offering "one fail-safe nit" asks' },
    @{ body = "**mailbot.review:** Review of d0224b5 (round 2): all 3 data-risk findings are fixed. One changelog sentence must be corrected before merging (wording only); then it's cleared."; login = $f; ask = $true; what = "#585's conditional clearance ('must ... before merging; then it's cleared') asks" },
    @{ body = '**mailbot.review:** #744 9c0171e0: no findings that block, **cleared**. Nit, please fold in when convenient (it fails safe, so no block).'; login = $f; ask = $true; what = "#744's 'Nit, please fold in' asks" },
    @{ body = '**mailbot.review:** #603 d9b27ce: no blocking findings, cleared. Nit, not blocking: a typo in the PR body.'; login = $f; ask = $false; what = '"Nit, not blocking" in a clearance does not ask' },
    @{ body = '**mailbot.review:** #777 588f87bd: fix verified, no findings, cleared.'; login = $f; ask = $false; what = '"fix verified" in a clearance does not ask' },
    @{ body = '**mailbot.review:** #780 718a993d: no blocking findings, cleared.'; login = $f; ask = $false; what = '"no blocking findings" does not ask' },
    @{ body = '**mailbot.review:** Review of abc1234: 2 findings, please fix both.'; login = 'outsider'; ask = $false; what = "someone else's comment with the prefix never counts" },
    @{ body = 'Please fix the loop bound.'; login = $f; ask = $false; what = 'a fleet comment without the review prefix does not count' }
)
Check (-not (Test-ReviewAsk '**mailbot.review:** Review of abc1234: 2 findings, please fix both.' $f '')) 'with no fleet account known, nothing counts as a request (#806)'

# #1119: the jobs whose causes are read. A run fast-fail cancelled after android-test failed gives that job,
# not the jobs fast-fail cancelled; a run cancelled with nothing failed gives none.
$ffJobs = @(@{ name = 'android-test'; conclusion = 'failure' }, @{ name = 'lint'; conclusion = 'cancelled' }, @{ name = 'ci-ok'; conclusion = 'cancelled' }) | ForEach-Object { [pscustomobject]$_ }
$picked = Select-CiFailedJobs 'cancelled' $ffJobs
Check ((@($picked | ForEach-Object { $_.name }) -join ',') -eq 'android-test') "a fast-fail-cancelled run's failed job is read for its cause (got $(@($picked | ForEach-Object { $_.name }) -join ','))"
Check ((Select-CiFailedJobs 'cancelled' @([pscustomobject]@{ name = 'lint'; conclusion = 'cancelled' })).Count -eq 0) 'a run cancelled with nothing failed adds no cause'
$withFlake = Select-CiFailedJobs 'failure' @([pscustomobject]@{ name = 'android-test'; conclusion = 'failure' }, [pscustomobject]@{ name = 'label'; conclusion = 'failure' }) -IncludeHelpers
Check ((@($withFlake | ForEach-Object { $_.name }) -join ',') -eq 'android-test,label') "retro still counts the labeller's flake next to a build failure (#960)"
$alone = Select-CiFailedJobs 'failure' @([pscustomobject]@{ name = 'lint'; conclusion = 'success' }, [pscustomobject]@{ name = 'ci-ok'; conclusion = 'failure' })
Check ((@($alone | ForEach-Object { $_.name }) -join ',') -eq 'ci-ok') 'ci-ok failing alone is still read, as before'

foreach ($c in $cases) {
    Check ((Test-ReviewAsk $c.body $c.login $f) -eq $c.ask) $c.what
}

if ($failed -gt 0) { Write-Output "$failed check(s) failed"; exit 1 }
Write-Output 'all checks passed'
exit 0
