<#
.SYNOPSIS
One definition of a CI run's outcome (#1119), for the owner report, retro.ps1 and pr-sweep's CI-FAIL.

.DESCRIPTION
A run failed when any of its build jobs failed or timed out. The summary job ci-ok doesn't count, as it fails
whenever another job does, nor do the helper jobs (the labeller, auto-ready, and the cancel-on-<job> jobs that
cancel a run as soon as a build job fails, #1108; fast-fail did that before). So GitHub records such a run as
"cancelled". Coach found 40 of 52 failing runs on 29 Nov recorded that way, so a run's own conclusion
undercounts failures. A run cancelled with no failed job (superseded by a push, or cancelled by hand) is
"cancelled": wasted, not failed.

Jobs come from the REST jobs list (name, conclusion: lower case) or GraphQL check runs (name, conclusion:
upper case); the comparisons ignore case. With no jobs given, the run's own conclusion decides.
#>

$CiFailedConclusions = @('failure', 'timed_out', 'startup_failure')
# ci.yml's jobs that aren't builds: ci-ok repeats the others' result, and ready-gate (#1616) all but the
# Windows jobs'; the labeller (#960), auto-ready and the cancel-on-<job> jobs (#1108; fast-fail before them,
# kept for older runs) can fail without the code being wrong, so their failure never makes a run a CI
# failure, and their cancel is never a cancelled build.
$CiHelperJobs = @('ci-ok', 'ready-gate', 'label', 'fast-fail', 'auto-ready')
# The summary jobs: they fail whenever a build job does, so that failure is never a flake of their own. A
# ready-gate failing with no build failed or cancelled (a runner fault, its timeout) is one: it keeps a green
# draft a draft, so -IncludeHelpers counts it then (#1616 self-review).
$CiSummaryJobs = @('ci-ok', 'ready-gate')
function Test-CiHelperJob([string] $Name) { return $Name -in $CiHelperJobs -or $Name -like 'cancel-on-*' }

# The build jobs that failed (not the helper jobs above). When none did, ci-ok if it failed alone (it fails
# when a job it needs failed or was cancelled), so a cause is still shown; never a helper job's failure alone
# (review, #1125). -IncludeHelpers adds the failed helper jobs (not ci-ok, nor ready-gate unless it failed with
# no build failed or cancelled), for retro's flake count (#960).
function Select-CiFailedJobs([string] $RunConclusion, $Jobs, [switch] $IncludeHelpers) {
    $jobs = @($Jobs | Where-Object { $_ })
    $real = @($jobs | Where-Object { -not (Test-CiHelperJob "$($_.name)") -and "$($_.conclusion)" -in $CiFailedConclusions })
    $helpers = @($jobs | Where-Object { (Test-CiHelperJob "$($_.name)") -and "$($_.name)" -notin $CiSummaryJobs -and "$($_.conclusion)" -in $CiFailedConclusions })
    if ($real.Count -gt 0) { if ($IncludeHelpers) { return , @($real + $helpers) } else { return , $real } }
    $ciOk = @($jobs | Where-Object { "$($_.name)" -eq 'ci-ok' -and "$($_.conclusion)" -in $CiFailedConclusions })
    # ci-ok failing because its jobs were cancelled is a cancel, not a failure: only count it when nothing was.
    $cancelled = @($jobs | Where-Object { -not (Test-CiHelperJob "$($_.name)") -and "$($_.conclusion)" -eq 'cancelled' })
    if ($cancelled.Count -eq 0) {
        $helpers += @($jobs | Where-Object { "$($_.name)" -eq 'ready-gate' -and "$($_.conclusion)" -in $CiFailedConclusions })
    }
    if ($ciOk.Count -gt 0 -and $cancelled.Count -eq 0) { if ($IncludeHelpers) { return , @($ciOk + $helpers) } else { return , $ciOk } }
    if ($IncludeHelpers) { return , $helpers }
    return , @()
}

# A run's outcome: 'failure', 'cancelled', 'success', or the run's own conclusion (skipped, neutral, empty
# while running). With jobs, they decide: a build job failed, or ci-ok failed alone, is a failure; a build job
# cancelled with none failed is a cancel, whatever ci-ok says (it runs with if: always(), so after a cancel it
# ends FAILURE); a helper job failing alone (the labeller's 5xx) isn't a failure. With no jobs, the run's own
# conclusion decides.
function Get-CiRunOutcome([string] $RunConclusion, $Jobs) {
    $jobs = @($Jobs | Where-Object { $_ })
    $run = "$RunConclusion".ToLowerInvariant()
    if ($jobs.Count -eq 0) {
        if ($run -in $CiFailedConclusions) { return 'failure' }
        return $run
    }
    if ((Select-CiFailedJobs $run $jobs).Count -gt 0) { return 'failure' }
    if (@($jobs | Where-Object { -not (Test-CiHelperJob "$($_.name)") -and "$($_.conclusion)" -eq 'cancelled' }).Count -gt 0) { return 'cancelled' }
    if ($run -eq 'cancelled') { return 'cancelled' }
    # Nothing that counts failed (a helper job alone, at most): the run's build passed.
    if ($run -in $CiFailedConclusions) { return 'success' }
    return $run
}
