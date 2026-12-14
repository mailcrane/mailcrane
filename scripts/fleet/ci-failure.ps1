<#
.SYNOPSIS
Prints why a pull request's CI failed: ci-ok's check-run title and summary, with the failed job's log tail (#2263).

.DESCRIPTION
ci-ok's "Name the first failed step" step puts the failed step, up to 5 error annotations and a cleaned, fenced
tail of the failed job's log into ci-ok's own check run. A seat read only "Process completed with exit code 1"
and pushed again before it knew why (#2255, #2247). This reads that check run for the PR's head and prints
its title and summary, so the cause is in front of you before the next push.

Steps: the PR's head SHA, then the `ci-ok` check run on it (the newest when a re-run made several). A green
ci-ok prints "ci-ok passed on <sha7>". A run still going or missing says so. A failed one prints its title and
summary; when the summary holds no log tail (a run from before #2263, or a log GitHub no longer serves) it
names the failed job and prints the command `gh run view <run> --log-failed`, which this script does not run.

The summary is the PR code's text, cleaned by ci-ok; control characters are dropped here too.

Every gh call goes through Invoke-GhCall (gh-call.ps1, rule 128). The whole script has a time limit
(-TotalSeconds, default 60; rule 148): a watchdog process ends it, and the gh calls under it, when it runs over.

Exit codes: 0 the answer was printed (a failed ci-ok too); 1 the PR is unknown, a gh call failed or the arguments
are wrong, or the time limit ended it; 3 GitHub's rate limit stopped it (gh-call.ps1).

.PARAMETER Pr
The pull request number.

.PARAMETER Repo
owner/name. Default: mailcrane/mailcrane.

.PARAMETER TotalSeconds
The longest the whole script may run. Default 60.

.PARAMETER Gh
The gh executable. Default: gh (a test swaps it).

.EXAMPLE
scripts/fleet/ci-failure.ps1 -Pr 2269
#>
param(
    [Parameter(Mandatory)] [int] $Pr,
    [string] $Repo = 'mailcrane/mailcrane',
    [int] $TotalSeconds = 60,
    [string] $Gh = 'gh'
)
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'gh-call.ps1')

function Stop-Script([int] $Code, [string] $Message) {
    # Not Write-Error: under Stop it throws and the exit after it never runs.
    [Console]::Error.WriteLine("ci-failure: $Message")
    exit $Code
}

# The time limit: a watchdog process that ends this one (and the gh under it) after -TotalSeconds.
$watchdog = $null
if ($TotalSeconds -gt 0) {
    $psi = New-Object Diagnostics.ProcessStartInfo
    $psi.FileName = 'powershell.exe'
    $cmd = "Start-Sleep -Seconds $TotalSeconds; [Console]::Error.WriteLine('ci-failure: stopped after $TotalSeconds s (rule 148); GitHub did not answer in time.'); taskkill /PID $PID /T /F 2>`$null | Out-Null"
    $psi.Arguments = "-NoProfile -NonInteractive -ExecutionPolicy Bypass -Command `"$cmd`""
    $psi.UseShellExecute = $false
    $watchdog = [Diagnostics.Process]::Start($psi)
}

function Clean-Text([string] $Text) {
    return [regex]::Replace($Text, '[\x00-\x08\x0b\x0c\x0e-\x1f\x7f]', '')
}

try {
    $out = Invoke-GhCall $Gh @('pr', 'view', "$Pr", '--repo', $Repo, '--json', 'headRefOid')
    if (-not $out) { Stop-Script 1 "pull request #$Pr was not found in $Repo (or gh could not read it)." }
    $sha = ("$out" | ConvertFrom-Json).headRefOid
    if ($sha -notmatch '^[0-9a-f]{40}$') { Stop-Script 1 "pull request #$Pr has no head commit." }
    $short = $sha.Substring(0, 7)

    $out = Invoke-GhCall $Gh @('api', "repos/$Repo/commits/$sha/check-runs?check_name=ci-ok")
    if (-not $out) { Stop-Script 1 "could not read the check runs of $short." }
    $runs = @(("$out" | ConvertFrom-Json).check_runs | Where-Object { $_.name -eq 'ci-ok' } | Sort-Object { [long]$_.id } -Descending)
    if ($runs.Count -eq 0) { Write-Output "no ci-ok check run on $short yet."; exit 0 }
    $run = $runs[0]
    if ("$($run.status)" -ne 'completed') { Write-Output "ci-ok is $($run.status) on $short."; exit 0 }
    if ("$($run.conclusion)" -eq 'success') { Write-Output "ci-ok passed on $short"; exit 0 }

    $title = Clean-Text "$($run.output.title)"
    $summary = Clean-Text "$($run.output.summary)"
    Write-Output "ci-ok $($run.conclusion) on $short$(if ($title) { ": $title" })"
    if ($summary) { Write-Output ''; Write-Output $summary }
    if ($title -match '^failed: ' -and $summary -notmatch '(?m)^(Raw log of |No log text was available)') {
        $runId = if ("$($run.details_url)" -match '/actions/runs/(\d+)') { $Matches[1] } else { '<run id>' }
        Write-Output ''
        Write-Output "No log tail in this summary (a run from before #2263, or the log could not be read). The failed job is named above; for its log run:"
        Write-Output "gh run view $runId --repo $Repo --log-failed"
    }
    exit 0
} finally {
    if ($watchdog -and -not $watchdog.HasExited) { try { $watchdog.Kill() } catch { } }
}
