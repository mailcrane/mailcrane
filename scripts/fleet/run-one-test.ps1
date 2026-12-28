<#
.SYNOPSIS
Runs ONE named test on a PR's branch in CI and prints the result (#2262, rule 148).

.DESCRIPTION
For a seat with no memory for local Gradle or cargo: it dispatches run-one-test.yml on the branch, finds the
run, waits for it with a deadline, and prints the run's result.md (test counts, and the failing tests' text).
It is not a replacement for CI: the PR still runs the full set.

  scripts/fleet/run-one-test.ps1 -Pr 2247 -Android ContentHeightTest
  scripts/fleet/run-one-test.ps1 -Pr 2247 -Rust mailcrane-core -Filter links::check::tests::whole_script_latin_lookalikes_show_in_punycode

Every gh call has a timeout (a hung gh and its children are killed) and the wait has a deadline, polled every
15 s: never one blocking call (rule 148). Don't chain a sleep or a read after it; it already waits.

The arguments are checked first with the patterns of the workflow's `check` job (scripts/ci/validate_one_test.py
is their tested twin); a bad one ends with exit 1 before any gh call. The workflow runs on the branch, not on
main, and the workflow file must exist on the branch: rebase a branch cut before #2262 merged.

Exit codes: 0 the test passed; 1 it failed or matched nothing (the result is printed) or the arguments are
wrong; 2 a gh call or the whole wait timed out (the message says whether the run may still be going, and its
URL), or the run was cancelled by a newer one; 3 GitHub rate-limited the calls (gh-call.ps1, rule 128).

.PARAMETER Pr
The pull request number; its head branch is looked up.

.PARAMETER Branch
The branch to run on. Give -Pr or -Branch.

.PARAMETER Android
An Android test filter: a class, a fully qualified name, Class.method, with * wildcards (use * for spaces).

.PARAMETER Rust
The crate for a Rust test, for example mailcrane-core. Needs -Filter.

.PARAMETER Filter
The Rust test filter, for example links::check::tests::whole_script_latin_lookalikes_show_in_punycode. A test behind a Cargo feature (`#[cfg(feature = ...)]`) is not built here: the run enables no features, so it ends NO MATCH.

.PARAMETER CallTimeoutSeconds
The longest any one gh call may take. Default 60.

.PARAMETER DeadlineSeconds
The longest to wait, from the dispatch, for the run to appear and finish. Default 1800: the 20 minute job limit plus queueing, the check and summary jobs.

.PARAMETER PollSeconds
Seconds between polls. Default 15.

.PARAMETER Repo
owner/name. Default: mailcrane/mailcrane.

.PARAMETER Gh
The gh executable. Default: gh (a test swaps it).
#>
param(
    [int] $Pr,
    [string] $Branch,
    [string] $Android,
    [string] $Rust,
    [string] $Filter,
    [int] $CallTimeoutSeconds = 60,
    [int] $DeadlineSeconds = 1800,
    [int] $PollSeconds = 15,
    [string] $Gh = 'gh',
    [string] $Repo = 'mailcrane/mailcrane'
)
$ErrorActionPreference = 'Stop'
$Workflow = 'run-one-test.yml'
. (Join-Path $PSScriptRoot 'gh-call.ps1')

# The patterns of the workflow's check job and scripts/ci/validate_one_test.py. Keep the three equal.
$AndroidFilterRe = '^[A-Za-z0-9_$][A-Za-z0-9_.$*]{0,199}$'
$RustFilterRe = '^[A-Za-z0-9_][A-Za-z0-9_:]{0,199}$'
$CrateRe = '^[a-z0-9][a-z0-9_-]{0,59}$'

function Stop-Script([int] $Code, [string] $Message) {
    # Not Write-Error: under Stop it throws and the exit after it never runs.
    [Console]::Error.WriteLine("run-one-test: $Message")
    exit $Code
}

# Case-sensitive on purpose: -cmatch, and $ is end of string only (no trailing newline: the \z below).
function Test-Pattern([string] $Value, [string] $Pattern) {
    return $Value -cmatch ($Pattern.TrimEnd('$') + '\z')
}

# One gh call with a timeout. Returns @{ Code; Out; Err; TimedOut }. A call that runs over is killed with its
# child processes (taskkill /T), so nothing keeps running behind a failed run.
function Invoke-GhTimed([string[]] $GhArgs) {
    $quoted = $GhArgs | ForEach-Object { if ($_ -eq '' -or $_ -match '[\s"]') { '"' + ($_ -replace '"', '\"') + '"' } else { $_ } }
    $psi = New-Object Diagnostics.ProcessStartInfo
    $psi.FileName = $Gh
    $psi.Arguments = $quoted -join ' '
    $psi.UseShellExecute = $false
    $psi.RedirectStandardOutput = $true
    $psi.RedirectStandardError = $true
    $psi.CreateNoWindow = $true
    $proc = [Diagnostics.Process]::Start($psi)
    # Both streams are read asynchronously: a full pipe would hold the call, and ReadToEnd would wait past the timeout.
    $out = $proc.StandardOutput.ReadToEndAsync()
    $err = $proc.StandardError.ReadToEndAsync()
    if (-not $proc.WaitForExit($CallTimeoutSeconds * 1000)) {
        # Under Stop, taskkill's stderr (the process already gone) would be a terminating error in 5.1.
        try { $null = & taskkill.exe /PID $proc.Id /T /F 2>&1 } catch { }
        return @{ Code = -1; Out = ''; Err = ''; TimedOut = $true }
    }
    $proc.WaitForExit()
    return @{ Code = $proc.ExitCode; Out = $out.Result; Err = $err.Result; TimedOut = $false }
}

# A gh call that stops the script on a timeout (2), a rate limit (3, after one wait and one retry) or a failure
# (1). A 5xx is retried once unless -Once (a dispatch may have landed).
function Invoke-GhOrStop([string[]] $GhArgs, [string] $What, [string] $MaybeDone = '', [switch] $Once, [switch] $AllowFailure) {
    for ($try = 1; $try -le 2; $try++) {
        $r = Invoke-GhTimed $GhArgs
        if ($r.TimedOut) { Stop-Script 2 "$What timed out after $CallTimeoutSeconds s. $MaybeDone".Trim() }
        if ($r.Code -eq 0) { return "$($r.Out)" }
        $errText = "$($r.Err)"
        $http = if ($errText -match 'HTTP (\d{3})') { [int]$Matches[1] } else { 0 }
        if (Test-GhRateLimited $http $errText) {
            $after = Get-GhRetryAfter $errText
            if ($try -eq 2 -or $after -gt $GhRetryAfterMaxSeconds) {
                [Console]::Error.WriteLine("run-one-test: rate-limited: $What was refused ($($errText.Trim())); stopping so the limit can clear (rule 128). $MaybeDone".Trim())
                exit $GhRateLimitedExit
            }
            Start-Sleep -Seconds $after
            continue
        }
        if ($try -eq 1 -and $http -ge 500 -and $http -le 599 -and -not $Once) {
            Start-Sleep -Seconds $(if ($env:FLEET_GH_RETRY_SECONDS) { [int]$env:FLEET_GH_RETRY_SECONDS } else { 10 })
            continue
        }
        if ($AllowFailure) { return $null }
        if ($What -like 'dispatching*' -and ($http -eq 404 -or $errText -match '(?i)not found')) {
            Stop-Script 1 "$What failed: $($($errText.Trim())). Rebase the branch on main: $Workflow is not on it yet."
        }
        Stop-Script 1 "$What failed (gh exit $($r.Code)): $($($errText.Trim()))"
    }
}

function Get-Runs([string] $Ref, [string] $MaybeDone = '') {
    $json = Invoke-GhOrStop @('run', 'list', '--repo', $Repo, '--workflow', $Workflow, '--branch', $Ref, '--event', 'workflow_dispatch', '--limit', '20', '--json', 'databaseId,url,displayTitle') 'listing the runs' $MaybeDone
    try { return @($json | ConvertFrom-Json | ForEach-Object { $_ }) } catch { Stop-Script 1 "gh's run list isn't JSON: $json" }
}

# 1. The arguments, before any network call.
if (-not $Pr -and -not $Branch) { Stop-Script 1 'give -Pr <number> or -Branch <name>.' }
if ($Android -and $Rust) { Stop-Script 1 'give -Android <filter> or -Rust <crate> -Filter <filter>, not both.' }
if (-not $Android -and -not $Rust) { Stop-Script 1 'give -Android <filter> or -Rust <crate> -Filter <filter>.' }
if ($Android) {
    if ($Filter) { Stop-Script 1 '-Filter is for -Rust; the -Android value is the filter.' }
    $kind = 'android'; $crate = ''; $testFilter = $Android
    if (-not (Test-Pattern $testFilter $AndroidFilterRe)) { Stop-Script 1 "the Android filter must match $AndroidFilterRe (use * for spaces)." }
} else {
    $kind = 'rust'; $crate = $Rust; $testFilter = $Filter
    if (-not (Test-Pattern $crate $CrateRe)) { Stop-Script 1 "the crate must match $CrateRe." }
    if (-not $testFilter) { Stop-Script 1 '-Rust needs -Filter <test path>.' }
    if (-not (Test-Pattern $testFilter $RustFilterRe)) { Stop-Script 1 "the Rust filter must match $RustFilterRe." }
}
if ($testFilter.Contains('..')) { Stop-Script 1 'the filter must not contain ..' }

# 2. The branch.
if ($Pr -and -not $Branch) {
    $json = Invoke-GhOrStop @('pr', 'view', "$Pr", '--repo', $Repo, '--json', 'headRefName,isCrossRepository') "reading PR #$Pr"
    try { $pv = $json | ConvertFrom-Json; $Branch = "$($pv.headRefName)" } catch { Stop-Script 1 "gh's PR view isn't JSON: $json" }
    # Fail closed (#3097): only a real boolean false means "a branch of this repository". The raw value isn't echoed.
    if ($pv.isCrossRepository -isnot [bool]) { Stop-Script 1 "can't tell whether PR #$Pr is from a fork, so nothing is dispatched." }
    if ($pv.isCrossRepository) { Stop-Script 1 "PR #$Pr is from a fork: its branch isn't in this repository, so there is nothing to dispatch on." }
    if (-not $Branch) { Stop-Script 1 "PR #$Pr has no head branch." }
}
if ($Branch -eq 'main') { Stop-Script 1 "$Workflow refuses to run on main." }

# 3. Dispatch, then find the new run.
$before = @(Get-Runs $Branch | ForEach-Object { "$($_.databaseId)" })
$dispatch = @('workflow', 'run', $Workflow, '--ref', $Branch, '-f', "kind=$kind", '-f', "crate=$crate", '-f', "filter=$testFilter", '--repo', $Repo)
$null = Invoke-GhOrStop $dispatch 'dispatching the workflow' 'It may still have started: look at the run list before dispatching again.' -Once
$deadline = [datetime]::UtcNow.AddSeconds($DeadlineSeconds)
$maybe = "The workflow was already dispatched and may be running: do not dispatch again, look at gh run list --workflow $Workflow --branch $Branch."
$run = $null
while ($true) {
    # Same kind only (run-name is "One test: <kind> on <branch>"): another seat's other-kind dispatch isn't ours.
    $new = @(Get-Runs $Branch $maybe | Where-Object { "$($_.databaseId)" -notin $before -and "$($_.displayTitle)" -like "One test: $kind on *" })
    if ($new.Count -gt 0) { $run = @($new | Sort-Object { [int64] $_.databaseId } -Descending)[0]; break }
    if ([datetime]::UtcNow -ge $deadline) {
        Stop-Script 2 "no new $Workflow run appeared for $Branch within $DeadlineSeconds s. The dispatch may still have gone through: check gh run list --workflow $Workflow --branch $Branch before dispatching again."
    }
    Start-Sleep -Seconds $PollSeconds
}
$id = "$($run.databaseId)"
$url = "$($run.url)"
Write-Output "run-one-test: run $id $url"

# 4. Poll until it is done or the deadline passes.
$conclusion = ''
while ($true) {
    $json = Invoke-GhOrStop @('run', 'view', $id, '--repo', $Repo, '--json', 'status,conclusion') 'reading the run' "The run may still be going: $url"
    try { $state = $json | ConvertFrom-Json } catch { Stop-Script 1 "gh's run view isn't JSON: $json" }
    if ("$($state.status)" -eq 'completed') { $conclusion = "$($state.conclusion)"; break }
    if ([datetime]::UtcNow -ge $deadline) {
        Stop-Script 2 "the run was still $($state.status) after $DeadlineSeconds s. It may still be going: $url"
    }
    Start-Sleep -Seconds $PollSeconds
}

# 5. The result.
$tmp = Join-Path ([IO.Path]::GetTempPath()) "run-one-test-$PID"
try {
    $got = Invoke-GhOrStop @('run', 'download', $id, '--repo', $Repo, '-n', 'one-test-result', '-D', $tmp) 'downloading the result' "The run finished ($conclusion): $url" -AllowFailure
    $md = Join-Path $tmp 'result.md'
    if ($null -ne $got -and (Test-Path -LiteralPath $md)) {
        Write-Output ([IO.File]::ReadAllText($md))
    } else {
        Write-Output "run-one-test: no result.md for this run (the summary job may not have run): read the log at $url"
    }
} finally {
    Remove-Item -Recurse -Force $tmp -ErrorAction SilentlyContinue
}
Write-Output "run-one-test: $conclusion $url"
switch ($conclusion) {
    'success' { exit 0 }
    'cancelled' { Stop-Script 2 "the run was cancelled by a newer run (or by hand): $url" }
    default { exit 1 }
}
