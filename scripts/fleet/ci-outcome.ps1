<#
.SYNOPSIS
One definition of a CI run's outcome (#1119), for the owner report, retro.ps1 and pr-sweep's CI-FAIL.

.DESCRIPTION
A run failed when any of its build jobs failed or timed out. The summary job ci-ok doesn't count, as it fails
whenever another job does, nor do the helper jobs (the labeller, fast-fail, auto-ready). fast-fail cancels a run as soon as a job fails, so GitHub records such a run as
"cancelled". Coach found 40 of 52 failing runs on 29 Nov recorded that way, so a run's own conclusion
undercounts failures. A run cancelled with no failed job (superseded by a push, or cancelled by hand) is
"cancelled": wasted, not failed.

Jobs come from the REST jobs list (name, conclusion: lower case) or GraphQL check runs (name, conclusion:
upper case); the comparisons ignore case. With no jobs given, the run's own conclusion decides.
#>

$CiFailedConclusions = @('failure', 'timed_out', 'startup_failure')
# ci.yml's jobs that aren't builds: ci-ok repeats the others' result; the labeller (#960), fast-fail and
# auto-ready can fail without the code being wrong, so their failure never makes a run a CI failure.
$CiHelperJobs = @('ci-ok', 'label', 'fast-fail', 'auto-ready')

# The build jobs that failed (not the helper jobs above). When none did but the run itself failed (ci-ok
# failing alone), the run's failed or cancelled jobs, ci-ok included, so a cause is still shown.
function Select-CiFailedJobs([string] $RunConclusion, $Jobs) {
    $jobs = @($Jobs | Where-Object { $_ })
    $real = @($jobs | Where-Object { "$($_.name)" -notin $CiHelperJobs -and "$($_.conclusion)" -in $CiFailedConclusions })
    if ($real.Count -gt 0) { return , $real }
    if ($RunConclusion -in $CiFailedConclusions) {
        return , @($jobs | Where-Object { "$($_.conclusion)" -in @($CiFailedConclusions + 'cancelled') })
    }
    return , @()
}

# 'failure', 'cancelled', 'success', or the run's own conclusion (skipped, neutral, empty while running).
function Get-CiRunOutcome([string] $RunConclusion, $Jobs) {
    if ((Select-CiFailedJobs $RunConclusion $Jobs).Count -gt 0) { return 'failure' }
    if ($RunConclusion -in $CiFailedConclusions) { return 'failure' }
    # Cancelled only when the run was (or gave no conclusion and a job was): an ACTION_REQUIRED or STALE ci-ok
    # with a cancelled sibling stays what it is.
    if ($RunConclusion -eq 'cancelled' -or (-not $RunConclusion -and @($Jobs | Where-Object { $_ -and "$($_.conclusion)" -eq 'cancelled' }).Count -gt 0)) { return 'cancelled' }
    if ($RunConclusion -eq 'success') { return 'success' }
    return "$RunConclusion".ToLowerInvariant()
}
