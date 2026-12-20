<#
.SYNOPSIS
The workflow part of the pre-push check (#1201): actionlint on every workflow file when the branch changes a
workflow, an action or actionlint's configuration, and actionlint is on PATH.

.DESCRIPTION
prepush.ps1 runs this when one of those files changed, passing them as -Files; prepush.sh has the same
check inline.

- It runs only when the branch adds or changes a file in .github/workflows (*.yml or *.yaml), in
  .github/actions, or .github/actionlint.yaml. CI's actionlint job also starts for its canary
  (scripts/fleet/fixtures/actionlint, which only tests CI's own actionlint) and for any other file under
  .github/workflows; neither changes what a local run would report.
- With actionlint on PATH, it lints every workflow file, as CI does. CI's versions decide
  (ACTIONLINT_VERSION and SHELLCHECK_VERSION in ci.yml), so a local tool at another version can't block a
  push CI would accept: shellcheck runs on run: blocks only when the one on PATH is CI's version, and a
  finding blocks the push only when actionlint is CI's version. From another actionlint the findings are
  printed with a warning, and the push goes on.
- Without actionlint, it prints one line saying CI will check: ci.yml's actionlint job runs a pinned,
  checksummed actionlint on every workflow file when one changed. Nothing is downloaded here.

Exit code: 0 (passed, skipped, no workflow change, or findings from an actionlint that isn't CI's
version), 1 when CI's version of actionlint found something or any actionlint failed outright (exit 2 or 3,
a bad option or a broken configuration).

For the tests: -Files gives the changed files instead of asking git, and MAILCRANE_PREPUSH_ACTIONLINT and
MAILCRANE_PREPUSH_SHELLCHECK name the tools to run instead of the ones on PATH ('none' means there is none).

.EXAMPLE
scripts/fleet/prepush-actionlint.ps1 -Base origin/main
#>
[CmdletBinding()]
param(
    [string] $Base = 'origin/main',
    [string[]] $Files
)

# From the trusted copy of scripts/fleet (#2611) the repository is the caller's, found from the working directory.
$root = (git -C $(if (Test-Path -LiteralPath (Join-Path $PSScriptRoot '.trusted-copy') -PathType Leaf) { '.' } else { $PSScriptRoot }) rev-parse --show-toplevel).Trim()
# powershell -File passes a list as one comma-separated string.
$Files = @($Files | ForEach-Object { "$_" -split ',' } | Where-Object { $_ })
if ($Files.Count -eq 0) {
    # A failed diff (no merge base) gives an empty list that would pass the push unchecked: stop instead (#1289).
    $sinceBase = @(git -C $root diff --name-only --diff-filter=ACMR "$Base...HEAD" 2>$null)
    if ($LASTEXITCODE -ne 0) {
        Write-Host "prepush: no merge base with $Base; fetch it (git fetch origin main) and run again"
        exit 2
    }
    $Files = $sinceBase +
        @(git -C $root diff --name-only --diff-filter=ACMR HEAD) +
        @(git -C $root ls-files --others --exclude-standard) | Where-Object { $_ } | Sort-Object -Unique
}

# Only files that still exist: deleting a workflow leaves nothing new to lint.
$changed = @($Files | Where-Object {
        $_ -match '^\.github/(workflows/[^/]+\.ya?ml|actions/.+|actionlint\.yaml)$' -and
        (Test-Path -LiteralPath (Join-Path $root $_))
    })
if ($changed.Count -eq 0) { exit 0 }

# A tool named by the test variable, else the one on PATH, else 'none'.
function Find-Tool([string] $Override, [string] $Name) {
    if ($Override) { return $Override }
    $found = Get-Command $Name -CommandType Application -ErrorAction SilentlyContinue | Select-Object -First 1
    if ($found) { return $found.Source }
    return 'none'
}
$actionlint = Find-Tool $env:MAILCRANE_PREPUSH_ACTIONLINT 'actionlint'
if ($actionlint -eq 'none') {
    Write-Host "prepush: actionlint isn't on PATH, so CI's actionlint job checks the workflow files ($($changed.Count) changed file(s))."
    exit 0
}

# CI's pinned versions, from ci.yml's actionlint job.
$ciYml = [IO.File]::ReadAllText((Join-Path $root '.github/workflows/ci.yml'))
$pinned = @{}
foreach ($tool in 'ACTIONLINT', 'SHELLCHECK') {
    $m = [regex]::Match($ciYml, "(?m)^\s+$($tool)_VERSION: `"([^`"]+)`"")
    $pinned[$tool] = if ($m.Success) { $m.Groups[1].Value } else { '' }
}
# The first version number a tool prints: actionlint's first line, or shellcheck's "version: 0.11.0".
function Get-ToolVersion([string] $Exe, [string] $Flag) {
    $out = (& $Exe $Flag 2>$null) -join "`n"
    $m = [regex]::Match("$out", '\d+\.\d+\.\d+')
    if ($m.Success) { return $m.Value }
    return ''
}
$alVersion = Get-ToolVersion $actionlint '-version'
$decides = $pinned.ACTIONLINT -and $alVersion -eq $pinned.ACTIONLINT

# An empty -shellcheck= turns shellcheck off: another version could report codes CI's doesn't.
$alArgs = @('-no-color', '-shellcheck=')
$shellcheck = Find-Tool $env:MAILCRANE_PREPUSH_SHELLCHECK 'shellcheck'
if ($shellcheck -ne 'none') {
    $scVersion = Get-ToolVersion $shellcheck '--version'
    if ($pinned.SHELLCHECK -and $scVersion -eq $pinned.SHELLCHECK) {
        $alArgs = @('-no-color', "-shellcheck=$shellcheck")
    } else {
        Write-Host "prepush: shellcheck $scVersion isn't CI's $($pinned.SHELLCHECK), so CI checks the run: blocks."
    }
}

Push-Location $root
try {
    # With no file arguments actionlint lints every workflow in .github/workflows.
    & $actionlint @alArgs
    $code = $LASTEXITCODE
} finally {
    Pop-Location
}
if ($code -eq 0) {
    Write-Host "prepush: actionlint ok (every workflow file)"
    exit 0
}
# Only exit 1 means findings: 2 (a bad option) and 3 (a fatal error, such as a broken .github/actionlint.yaml)
# fail in CI too, whatever the version.
if (-not $decides -and $code -eq 1) {
    Write-Host "prepush: warning: actionlint $alVersion isn't CI's $($pinned.ACTIONLINT), so its findings above don't block the push; CI's actionlint job decides."
    exit 0
}
Write-Host "prepush: actionlint failed (exit $code). Fix the findings above; CI's actionlint job would fail the same way."
exit 1
