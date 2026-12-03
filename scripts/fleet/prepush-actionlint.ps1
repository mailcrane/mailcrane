<#
.SYNOPSIS
The workflow part of the pre-push check (#1201): actionlint on the workflow files the branch changes, when
actionlint is on PATH.

.DESCRIPTION
prepush.ps1 runs this; prepush.sh has the same check inline.

- It runs only when the branch adds or changes a file in .github/workflows (*.yml or *.yaml).
- With actionlint on PATH, it lints those files (with shellcheck on run: blocks, if that is on PATH too).
  A finding blocks the push, with actionlint's own output above.
- Without actionlint, it prints one line saying CI will check: the changes job in ci.yml runs a pinned,
  checksummed actionlint on every workflow file when one changed. Nothing is downloaded here.

Exit code: 0 (passed, skipped, or no workflow change), 1 when actionlint found something.

For the tests: -Files gives the changed files instead of asking git, and MAILCRANE_PREPUSH_ACTIONLINT names
the actionlint to run instead of the one on PATH ('none' means there is none).

.EXAMPLE
scripts/fleet/prepush-actionlint.ps1 -Base origin/main
#>
[CmdletBinding()]
param(
    [string] $Base = 'origin/main',
    [string[]] $Files
)

$root = (git -C $PSScriptRoot rev-parse --show-toplevel).Trim()
# powershell -File passes a list as one comma-separated string.
$Files = @($Files | ForEach-Object { "$_" -split ',' } | Where-Object { $_ })
if ($Files.Count -eq 0) {
    $Files = @(git -C $root diff --name-only --diff-filter=ACMR "$Base...HEAD") +
        @(git -C $root diff --name-only --diff-filter=ACMR HEAD) +
        @(git -C $root ls-files --others --exclude-standard) | Where-Object { $_ } | Sort-Object -Unique
}

# Only files that still exist: a deleted workflow has nothing left to lint.
$workflows = @($Files | Where-Object {
        $_ -match '^\.github/workflows/[^/]+\.ya?ml$' -and (Test-Path -LiteralPath (Join-Path $root $_))
    })
if ($workflows.Count -eq 0) { exit 0 }

$actionlint = $env:MAILCRANE_PREPUSH_ACTIONLINT
if (-not $actionlint) {
    $found = Get-Command actionlint -CommandType Application -ErrorAction SilentlyContinue | Select-Object -First 1
    $actionlint = if ($found) { $found.Source } else { 'none' }
}
if ($actionlint -eq 'none') {
    Write-Host "prepush: actionlint isn't on PATH, so CI's changes job checks the $($workflows.Count) changed workflow file(s)."
    exit 0
}

Push-Location $root
try {
    & $actionlint -no-color @workflows
    $code = $LASTEXITCODE
} finally {
    Pop-Location
}
if ($code -eq 0) {
    Write-Host "prepush: actionlint ok ($($workflows.Count) workflow file(s))"
    exit 0
}
Write-Host "prepush: actionlint failed (exit $code). Fix the findings above; CI's changes job would fail the same way."
exit 1
