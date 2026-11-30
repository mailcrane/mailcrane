<#
.SYNOPSIS
One definition of a CI run's outcome (#1119), for the owner report, retro.ps1 and pr-sweep's CI-FAIL.

.DESCRIPTION
A run failed when any of its jobs failed or timed out. The summary job ci-ok doesn't count, as it fails
whenever another job does. fast-fail cancels a run as soon as a job fails, so GitHub records such a run as
"cancelled". Coach found 40 of 52 failing runs on 29 Nov recorded that way, so a run's own conclusion
undercounts failures. A run cancelled with no failed job (superseded by a push, or cancelled by hand) is
"cancelled": wasted, not failed.

Jobs come from the REST jobs list (name, conclusion: lower case) or GraphQL check runs (name, conclusion:
upper case); the comparisons ignore case. With no jobs given, the run's own conclusion decides.
#>

$CiFailedConclusions = @('failure', 'timed_out', 'startup_failure')

# The jobs that failed, ci-ok aside. When none did but the run itself failed (ci-ok failing alone), the
# run's failed or cancelled jobs, ci-ok included, so a cause is still shown.
function Select-CiFailedJobs([string] $RunConclusion, $Jobs) {
    $jobs = @($Jobs | Where-Object { $_ })
    $real = @($jobs | Where-Object { "$($_.name)" -ne 'ci-ok' -and "$($_.conclusion)" -in $CiFailedConclusions })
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
    if ($RunConclusion -eq 'cancelled' -or @($Jobs | Where-Object { $_ -and "$($_.conclusion)" -eq 'cancelled' }).Count -gt 0) { return 'cancelled' }
    if ($RunConclusion -eq 'success') { return 'success' }
    return "$RunConclusion".ToLowerInvariant()
}
