<#
.SYNOPSIS
The fleet-script part of the pre-push check (#1588): runs the fleet tests that belong to the scripts/fleet files
the branch changes, within a time budget, so a red test reaches the seat and not five CI runs.

.DESCRIPTION
prepush.ps1 and prepush.sh run this when a scripts/fleet/*.ps1 or *.sh changed, passing them as -Files. Before it,
prepush only planned the shards when a test file changed, and a change to heavy-slots' script reached CI red on
heavy-slots.test.ps1 five times.

Which tests (each file directly under scripts/fleet; subfolders such as qa/, fixtures/ and test-times.d select
nothing, and a deleted file maps to nothing):
1. X.test.ps1 or test-X.ps1 changed: that test runs.
2. X.ps1 or X.sh changed: X.test.ps1 runs if it exists; if not, every X-*.test.ps1 (heavy.ps1 runs the
   heavy-*.test.ps1 set). A script with no test prints "prepush: no fleet test for X", which isn't a failure.
3. A test runs once however many files point at it, in order of recorded seconds, shortest first.
Known limit: a library dot-sourced by others (heavy-log.ps1) selects its own test only, not its callers' tests.

Budget: -DeadlineSeconds (default 300; $env:MAILCRANE_PREPUSH_FLEET_SECONDS overrides the default, and a value
that isn't a positive integer is ignored). Tests are taken in order while their recorded seconds
(test-times.d/<name>.json; 60 s when there is none) still fit; the rest are listed in one line, "prepush: not run
here (over the <n> s budget), CI runs them: <names>", which is a notice, not a failure. The tests run through
run-fleet-tests.ps1 -Only, so each has the CI runner's own process, -TimeoutSeconds limit and job-object cleanup.
The budget decides what starts, from recorded seconds; the runner's own hard deadline is twice it, so a slow
machine running recorded 290 s as 350 s isn't failed for being slow, while a hang still ends at its limit.

The tests run as CI runs them, outside any git hook: git's per-repository variables (GIT_DIR, GIT_INDEX_FILE and the
rest, which a pre-push hook exports) are removed by run-fleet-tests.ps1 (git-clean-env.ps1, #2392).

Exit code: 0 (nothing selected, all that ran passed), 1 when a test that ran failed or timed out (its own
output is printed above).

Not a heavy job: nothing is built and no heavy.ps1 slot is taken. Names reach the runner as data, and only
names of the shape <name>.test.ps1 or test-<name>.ps1 (letters, digits, dot, underscore, hyphen) that exist in
-Dir are run.

For the tests: -Dir is the folder of scripts and tests (default this script's folder; from the trusted copy, the
working directory's repository's scripts/fleet). Without -Files the changed
list comes from git and names are matched as scripts/fleet/<name>, so -Dir is meant to be the repository's folder.

.EXAMPLE
scripts/fleet/prepush-fleet-tests.ps1 -Base origin/main -Files scripts/fleet/heavy.ps1
#>
[CmdletBinding()]
param(
    [string] $Base = 'origin/main',
    [string[]] $Files,
    [string] $Dir = '',
    [int] $DeadlineSeconds = 0,
    [int] $TimeoutSeconds = 240
)
$ErrorActionPreference = 'Stop'
# From the trusted copy of scripts/fleet (#2611) the repository is the caller's, found from the working directory, and
# so are the tests: by default they are the branch's scripts/fleet, never the copy's own, which would test origin/main's
# scripts for the branch's changes and pass (#2628 review).
$fromTrusted = Test-Path -LiteralPath (Join-Path $PSScriptRoot '.trusted-copy') -PathType Leaf
if (-not $Dir) {
    $Dir = if ($fromTrusted) { Join-Path (git rev-parse --show-toplevel).Trim() 'scripts/fleet' } else { $PSScriptRoot }
}
$Files = @($Files | ForEach-Object { "$_" -split ',' } | Where-Object { $_ })
if ($Files.Count -eq 0) {
    $root = (git -C $(if ($fromTrusted) { '.' } else { $PSScriptRoot }) rev-parse --show-toplevel).Trim()
    # A failed diff (no merge base) gives an empty list that would pass the push unchecked: stop instead (#1289).
    $ErrorActionPreference = 'Continue'
    $sinceBase = @(git -C $root diff --name-only --diff-filter=ACMR "$Base...HEAD" 2>$null)
    $code = $LASTEXITCODE
    $ErrorActionPreference = 'Stop'
    if ($code -ne 0) {
        Write-Host "prepush: no merge base with $Base; fetch it (git fetch origin main) and run again"
        exit 2
    }
    $Files = $sinceBase +
        @(git -C $root diff --name-only --diff-filter=ACMR HEAD) +
        @(git -C $root ls-files --others --exclude-standard) | Where-Object { $_ } | Sort-Object -Unique
}
if ($DeadlineSeconds -le 0) {
    $DeadlineSeconds = 300
    $envSeconds = 0
    if ([int]::TryParse("$env:MAILCRANE_PREPUSH_FLEET_SECONDS", [ref] $envSeconds) -and $envSeconds -gt 0) { $DeadlineSeconds = $envSeconds }
}

$testShape = '^(?:[A-Za-z0-9._-]+\.test|test-[A-Za-z0-9._-]+)\.ps1$'
$testNames = @(Get-ChildItem -LiteralPath $Dir -File -ErrorAction SilentlyContinue |
        Where-Object { $_.Name -cmatch $testShape } | ForEach-Object { $_.Name })
$selected = New-Object 'Collections.Generic.List[string]'
$notices = New-Object 'Collections.Generic.List[string]'
foreach ($f in $Files) {
    # Directly under scripts/fleet only, and only a file that still exists (a deleted one maps to nothing).
    if ($f -notmatch '^scripts/fleet/([^/]+\.(?:ps1|sh))$') { continue }
    $leaf = $Matches[1]
    if (-not (Test-Path -LiteralPath (Join-Path $Dir $leaf) -PathType Leaf)) { continue }
    if ($leaf -cmatch $testShape) {
        if (-not $selected.Contains($leaf)) { $selected.Add($leaf) }
        continue
    }
    $stem = [IO.Path]::GetFileNameWithoutExtension($leaf)
    $own = "$stem.test.ps1"
    $hits = @()
    if ($testNames -ccontains $own) { $hits = @($own) }
    else { $hits = @($testNames | Where-Object { $_.StartsWith("$stem-", [StringComparison]::Ordinal) -and $_.EndsWith('.test.ps1', [StringComparison]::Ordinal) }) }
    if ($hits.Count -eq 0) {
        $line = "prepush: no fleet test for $stem"
        if (-not $notices.Contains($line)) { $notices.Add($line) }
        continue
    }
    foreach ($h in $hits) { if (-not $selected.Contains($h)) { $selected.Add($h) } }
}
foreach ($n in $notices) { Write-Host $n }
if ($selected.Count -eq 0) { exit 0 }

# Recorded seconds (60 when there is no usable file), shortest first, ties by name.
function Get-RecordedSeconds([string] $Name) {
    $file = Join-Path (Join-Path $Dir 'test-times.d') "$Name.json"
    try {
        $j = ConvertFrom-Json -InputObject (Get-Content -LiteralPath $file -Raw -Encoding UTF8)
        $v = $j.seconds
        if (($v -is [int] -or $v -is [long] -or $v -is [double] -or $v -is [decimal]) -and $v -gt 0 -and
            -not [double]::IsInfinity([double]$v) -and -not [double]::IsNaN([double]$v)) { return [double]$v }
    } catch { }
    return 60.0
}
$order = @($selected | Sort-Object @{ Expression = { Get-RecordedSeconds $_ } }, @{ Expression = { $_ } } -Culture '')
$run = @()
$skipped = @()
$planned = 0.0
foreach ($n in $order) {
    $s = Get-RecordedSeconds $n
    if ($skipped.Count -eq 0 -and $planned + $s -le $DeadlineSeconds) { $run += $n; $planned += $s }
    else { $skipped += $n }
}
if ($skipped.Count -gt 0) {
    Write-Host "prepush: not run here (over the $DeadlineSeconds s budget), CI runs them: $($skipped -join ', ')"
}
if ($run.Count -eq 0) { exit 0 }

Write-Host "prepush: fleet tests for the changed scripts: $($run -join ', ')"
$runner = Join-Path $PSScriptRoot 'run-fleet-tests.ps1'
& (Get-Process -Id $PID).Path -NoProfile -ExecutionPolicy Bypass -File $runner -Dir $Dir -Only ($run -join ',') -TimeoutSeconds $TimeoutSeconds -DeadlineSeconds (2 * $DeadlineSeconds)
$runCode = $LASTEXITCODE
if ($runCode -ne 0) {
    Write-Host "prepush: a fleet test failed (output above); CI's fleet job would fail the same way."
    exit 1
}
exit 0
