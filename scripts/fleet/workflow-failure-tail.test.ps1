<#
.SYNOPSIS
Checks the failure-tail job of maestro.yml and record-goldens.yml and scripts/ci/run_failure_tail.sh (#2320).
.DESCRIPTION
Part 1 reads both workflows as text: each has a job `failure-tail` that needs every other job in the file, runs
only after a failure, holds `actions: read` and nothing else, checks out only scripts/ci from a ref that isn't
the PR head (persist-credentials: false) and calls base/scripts/ci/run_failure_tail.sh.
Part 2 runs the script with a fake `gh` and fixtures held here: a run with a failed step, a green run, a run
whose log can't be read, and a run with two failed jobs. It needs bash, jq and a real python3 (CI has them);
without them part 2 is skipped with a notice.
.EXAMPLE
scripts/fleet/workflow-failure-tail.test.ps1
Prints "ok" and exits 0, or the failed checks and exits 1.
#>
$ErrorActionPreference = 'Stop'
$failed = 0
function Check([bool] $Ok, [string] $What) {
    if ($Ok) { return }
    Write-Host "FAIL: $What" -ForegroundColor Red
    $script:failed++
}
$root = (Resolve-Path (Join-Path $PSScriptRoot '..\..')).Path

# Part 1: the workflows as text.
foreach ($name in 'maestro', 'record-goldens') {
    $text = [IO.File]::ReadAllText((Join-Path $root ".github/workflows/$name.yml")) -replace "`r", ''
    $at = ".github/workflows/$name.yml"
    $jobsAt = $text.IndexOf("`njobs:`n")
    Check ($jobsAt -ge 0) "$at has a jobs: block"
    if ($jobsAt -lt 0) { continue }
    $jobsText = $text.Substring($jobsAt + 7)
    $ids = @([regex]::Matches($jobsText, '(?m)^  ([A-Za-z0-9_-]+):\s*$') | ForEach-Object { $_.Groups[1].Value })
    Check ($ids -contains 'failure-tail') "$at has a job failure-tail"
    if ($ids -notcontains 'failure-tail') { continue }
    $m = [regex]::Match($jobsText, '(?ms)^  failure-tail:\s*$(.*?)(?=^  [A-Za-z0-9_-]+:\s*$|\z)')
    $job = $m.Groups[1].Value
    $needs = [regex]::Match($job, '(?m)^    needs: \[([^\]]*)\]\s*$')
    Check $needs.Success "$at failure-tail has needs: [...]"
    $listed = if ($needs.Success) { @($needs.Groups[1].Value -split ',' | ForEach-Object { $_.Trim() } | Where-Object { $_ }) } else { @() }
    foreach ($id in $ids | Where-Object { $_ -ne 'failure-tail' }) {
        Check ($listed -contains $id) "$at failure-tail needs $id (every other job in the file)"
    }
    Check ($listed.Count -eq $ids.Count - 1) "$at failure-tail needs only jobs of the file"
    Check ($job -match "(?m)^    if: .*failure\(\)") "$at failure-tail runs only if failure()"
    Check ($job -match "(?m)^    permissions:\s*\n      actions: read\s*\n(?!      )") "$at failure-tail permissions are exactly actions: read"
    Check ($job -match '(?m)^          sparse-checkout: scripts/ci\s*$') "$at failure-tail checks out only scripts/ci"
    Check ($job -match '(?m)^          persist-credentials: false\s*$') "$at failure-tail checks out with persist-credentials: false"
    Check ($job -match '(?m)^          path: base\s*$') "$at failure-tail checks out into base"
    $ref = [regex]::Match($job, '(?m)^          ref: (.+?)\s*$')
    Check ($ref.Success -and $ref.Groups[1].Value -notmatch 'head' -and $ref.Groups[1].Value -match 'main|base\.sha|default_branch') "$at failure-tail checks out main's ref, not the PR head"
    Check ($job -match 'run: bash base/scripts/ci/run_failure_tail\.sh') "$at failure-tail calls base/scripts/ci/run_failure_tail.sh"
    Check ($job -notmatch 'checks: write') "$at failure-tail has no checks: write"
    Check ($job -notmatch 'secrets\.') "$at failure-tail uses no secrets."
    Check ($text -notmatch '(?m)^\s*pull_request_target:') "$at has no pull_request_target"
    Check ($job -notmatch 'uses: \./') "$at failure-tail runs nothing from the PR's own tree"
}

# Part 2: the script, with a fake gh.
$bash = @(Get-Command bash -ErrorAction SilentlyContinue | Select-Object -First 1 -ExpandProperty Source)
$python = @(Get-Command python3, python -ErrorAction SilentlyContinue | Where-Object { $_.Source -notmatch 'WindowsApps' } | ForEach-Object { $_.Source }) | Select-Object -First 1
$jq = @(Get-Command jq -ErrorAction SilentlyContinue | Select-Object -First 1 -ExpandProperty Source)
if (-not $bash -or -not $python -or -not $jq) {
    Write-Host "note: bash, jq or python3 missing; the script's own checks are skipped" -ForegroundColor Yellow
} else {
    $tmp = Join-Path ([IO.Path]::GetTempPath()) ("failure-tail-" + [guid]::NewGuid().ToString('N'))
    $null = New-Item -ItemType Directory -Path "$tmp/bin", "$tmp/work/base/scripts" -Force
    Copy-Item (Join-Path $root 'scripts/ci') "$tmp/work/base/scripts/ci" -Recurse
    function ToBash([string] $p) {
        $p = $p -replace '\\', '/'
        if ($p -match '^([A-Za-z]):(.*)$') { $p = '/' + $Matches[1].ToLower() + $Matches[2] }
        $p
    }
    # python3 for the script: the real one, whatever it is called here.
    [IO.File]::WriteAllText("$tmp/bin/python3", "#!/bin/sh`nexec '$(ToBash $python)' `"`$@`"`n")
    # The fake gh: the jobs listing prints one job object per line (as gh --jq '.jobs[]' does), the log call
    # prints the fixture log or fails when there is none.
    [IO.File]::WriteAllText("$tmp/bin/gh", (@'
#!/bin/sh
case "$*" in
  *"/logs"*) [ -n "$SLOW" ] && sleep "$SLOW"; [ -f "$FIX/log.txt" ] || exit 1; cat "$FIX/log.txt" ;;
  *"/jobs"*) jq -c '.jobs[]' "$FIX/jobs.json" ;;
  *) exit 1 ;;
esac
'@ -replace "`r", ''))
    function Run-Tail([string] $Name, $Jobs, $Log, [string] $Extra = '', [string] $SummaryPath = '') {
        $fix = "$tmp/$Name"
        $null = New-Item -ItemType Directory -Path $fix -Force
        if ($null -ne $Jobs) { [IO.File]::WriteAllText("$fix/jobs.json", $Jobs) }
        if ($null -ne $Log) { [IO.File]::WriteAllText("$fix/log.txt", $Log) }
        $summary = "$fix/summary.md"
        $target = if ($SummaryPath) { $SummaryPath } else { $summary }
        $script = @"
export PATH="$(ToBash $tmp)/bin:`$PATH" FIX="$(ToBash $fix)" GITHUB_STEP_SUMMARY="$(ToBash $target)" REPO=o/r RUN=1 ATTEMPT=2 WORKFLOW=Maestro FAILURE_TAIL_TIMEOUT=600 $Extra
cd "$(ToBash $tmp)/work"
bash base/scripts/ci/run_failure_tail.sh
"@
        # A file, not -c: Windows PowerShell 5.1 mangles the quotes of a multi-line argument.
        [IO.File]::WriteAllText("$fix/run.sh", ($script -replace "`r", ''))
        $ErrorActionPreference = 'Continue'
        $out = & $bash "$fix/run.sh" 2>&1 | Out-String
        $code = $LASTEXITCODE
        $ErrorActionPreference = 'Stop'
        [pscustomobject]@{ Code = $code; Out = $out; Summary = $(if (Test-Path $summary) { [IO.File]::ReadAllText($summary) } else { '' }) }
    }
    function Job([int] $Id, [string] $Name, [string] $Conclusion, $Steps) {
        @{ id = $Id; name = $Name; conclusion = $Conclusion; steps = @($Steps) }
    }
    function Step([string] $Name, [string] $Conclusion) { @{ name = $Name; conclusion = $Conclusion } }
    $flows = Job 11 'flows' 'failure' @((Step 'Set up job' 'success'), (Step 'Install retry' 'success'), (Step 'Run the flows on an API 34 emulator' 'failure'))
    $log = @"
2026-12-14T10:00:00.0000000Z Running flow open-thread
2026-12-14T10:00:01.0000000Z Assertion is false: "Inbox" is visible
2026-12-14T10:00:02.0000000Z ::error::forged
2026-12-14T10:00:03.0000000Z ##[error]Process completed with exit code 1.
"@
    # Fixture 1: one passed, one failed, one cancelled.
    $one = @{ jobs = @((Job 10 'lint' 'success' @((Step 'x' 'success'))), $flows, (Job 12 'other' 'cancelled' @((Step 'y' 'cancelled')))) } | ConvertTo-Json -Depth 6
    $r = Run-Tail 'one' $one $log
    # What a failed check prints: the exit code, the script's stdout and the first 20 lines of the summary (#2760).
    function Describe($r) { "(exit $($r.Code); stdout: $(($r.Out -split "`n" | Select-Object -First 5) -join ' | '); summary: $((($r.Summary -split "`n") | Select-Object -First 20) -join ' | '))" }
    $got = "(exit $($r.Code); stdout: $(($r.Out -split "`n" | Select-Object -First 5) -join ' | '); summary: $((($r.Summary -split "`n") | Select-Object -First 20) -join ' | '))"
    Check ($r.Code -eq 0) "a failed run: the script exits 0 (got $($r.Code))"
    Check ($r.Summary -match 'flows > Run the flows on an API 34 emulator') "the summary names flows > Run the flows on an API 34 emulator $got"
    Check ($r.Summary -match 'Assertion is false: "Inbox" is visible') "the summary shows the assertion line $got"
    Check ($r.Summary -notmatch '##\[' -and $r.Summary -notmatch '(?m)^::') "the summary holds no ##[ or leading :: text $got"
    Check ($r.Summary -match '```') "the tail is in a fence $got"
    Check ($r.Summary -notmatch 'other failed jobs') "one failed job: no 'other failed jobs' line"
    Check ($r.Out -notmatch 'Assertion is false|forged') "the script prints no log text to stdout"

    # Fixture 2: all green.
    $green = @{ jobs = @((Job 10 'lint' 'success' @((Step 'x' 'success'))), (Job 11 'flows' 'success' @((Step 'Install retry' 'failure')))) } | ConvertTo-Json -Depth 6
    $r = Run-Tail 'green' $green $log
    Check ($r.Code -eq 0 -and $r.Summary -eq '') "an all-green run (a continue-on-error step failed inside a passed job): exit 0, nothing written"

    # Fixture 3: the log can't be read.
    $r = Run-Tail 'nolog' $one $null
    Check ($r.Code -eq 0) "a missing log: exit 0 (got $($r.Code))"
    Check ($r.Out -match '::warning::') "a missing log: a warning"
    Check ($r.Summary -match "(?m)^### Maestro: the failure tail could not be fetched" -and $r.Summary -match "Couldn't read the failed job's log") "a missing log: the summary says the tail couldn't be fetched and why (exit $($r.Code); summary: $($r.Summary))"
    Check ($r.Summary -notmatch '##\[|forged' -and $r.Out -notmatch 'forged') "a missing log: no log text anywhere"

    # Fixture 3b: the jobs listing fails too (the stub answers nothing for it).
    $r = Run-Tail 'nojobs' $null $null
    Check ($r.Code -eq 0 -and $r.Summary -match "Couldn't list the run's jobs") "a failed jobs listing: exit 0 and the summary says why (exit $($r.Code); summary: $($r.Summary))"

    # Fixture 3c: a slow log fetch (the stub answers after the script's limit, #2760): exit 0, and the summary
    # says the tail couldn't be fetched rather than staying empty. A slow fetch inside the limit still works.
    $r = Run-Tail 'slow' $one $log 'FAILURE_TAIL_TIMEOUT=1 SLOW=4'
    Check ($r.Code -eq 0 -and $r.Summary -match "(?m)^### Maestro: the failure tail could not be fetched" -and $r.Summary -match "Couldn't read the failed job's log") "a fetch slower than the limit: exit 0 and the summary says why $(Describe $r)"
    $r = Run-Tail 'slowok' $one $log 'SLOW=2'
    Check ($r.Code -eq 0 -and $r.Summary -match 'flows > Run the flows on an API 34 emulator' -and $r.Summary -match 'Assertion is false') "a slow fetch inside the limit still names the step and shows the assertion $(Describe $r)"

    # Fixture 3d: the summary file can't be written (its path is a folder): exit 0, a warning, no crash.
    $dir = "$tmp/summary-is-a-dir"
    $null = New-Item -ItemType Directory -Path $dir -Force
    $r = Run-Tail 'nowrite' $one $log '' $dir
    Check ($r.Code -eq 0 -and $r.Out -match '::warning::') "an unwritable summary: exit 0 and a warning $(Describe $r)"

    # Fixture 4: two failed jobs, and a hostile step name.
    $evil = Job 13 'flows-mail' 'failure' @((Step "x ``y`` `$(touch pwned)`n::error::z" 'failure'))
    $two = @{ jobs = @($flows, $evil) } | ConvertTo-Json -Depth 6
    $r = Run-Tail 'two' $two $log
    Check ($r.Code -eq 0 -and $r.Summary -match 'flows > Run the flows' -and $r.Summary -match 'See the other failed jobs in the run') "two failed jobs: the first is named and the others are mentioned"
    $hostile = Run-Tail 'hostile' (@{ jobs = @($evil) } | ConvertTo-Json -Depth 6) $log
    Check ($hostile.Code -eq 0 -and $hostile.Summary -match '(?m)^### Maestro: failed: `flows-mail > x\s+y' -and -not (Test-Path "$tmp/work/pwned")) "a hostile step name stays one code span and runs nothing"
    Remove-Item $tmp -Recurse -Force -ErrorAction SilentlyContinue
}

if ($failed -gt 0) { exit 1 }
Write-Host 'ok'
