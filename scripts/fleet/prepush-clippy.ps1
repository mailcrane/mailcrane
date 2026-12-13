<#
.SYNOPSIS
The clippy part of the pre-push check (#908, #474 rule 108): clippy -D warnings on the Rust crates the
branch changes, through heavy.ps1, so a lint failure is caught before CI rather than after a 7-13 min run.

.DESCRIPTION
prepush.ps1 and prepush.sh (the git pre-push hook) both run this, after ktlint and cargo fmt.

- It runs only when the branch changes Rust in the core workspace: a .rs file, a Cargo.toml, Cargo.lock or
  clippy.toml under core/ (core/fuzz is its own workspace, so it's left out).
- Which crates: each changed crate by its package name (core/crates/<dir>/ and core/xtask/). The whole
  workspace when core/Cargo.toml, core/Cargo.lock or core/clippy.toml changed.
- It runs `cargo clippy -p <crate>... --all-targets -- -D warnings` in core/ through heavy.ps1, so it waits
  for the machine-wide mutex and the 2 GB memory gate (#1971), with the seat's own CARGO_TARGET_DIR. It waits
  at most MAILCRANE_PREPUSH_CLIPPY_WAIT seconds (default 120), not heavy.ps1's 9 minutes: a push shouldn't
  hang that long.
- When heavy.ps1 is busy (its exit 3: no slot or not enough memory in time), clippy is skipped with a
  message and the push goes on: CI stays the backstop (rule 99).
- A clippy failure blocks the push, with clippy's own output above.

Exit code: 0 (passed, skipped, or no Rust change), 1 when clippy failed.

For the tests: -Files gives the changed files instead of asking git, and MAILCRANE_PREPUSH_HEAVY swaps
heavy.ps1 for a fake script.

.EXAMPLE
scripts/fleet/prepush-clippy.ps1 -Base origin/main
#>
[CmdletBinding()]
param(
    [string] $Base = 'origin/main',
    [string[]] $Files
)

$root = (git rev-parse --show-toplevel).Trim()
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

# Files in the core workspace that clippy's result depends on.
$rust = @($Files | Where-Object {
        $_ -match '^core/' -and $_ -notmatch '^core/fuzz/' -and
        ($_ -match '\.rs$' -or $_ -match '(^|/)(Cargo\.toml|Cargo\.lock|clippy\.toml)$')
    })
if ($rust.Count -eq 0) { exit 0 }

$workspace = @($rust | Where-Object { $_ -in 'core/Cargo.toml', 'core/Cargo.lock', 'core/clippy.toml' }).Count -gt 0
$crates = @()
if (-not $workspace) {
    foreach ($file in $rust) {
        $dir = if ($file -match '^(core/crates/[^/]+)/') { $Matches[1] } elseif ($file -match '^core/xtask/') { 'core/xtask' } else { $null }
        if (-not $dir) { continue }
        $manifest = Join-Path $root "$dir/Cargo.toml"
        # A crate the branch deleted has nothing left to lint.
        if (-not (Test-Path -LiteralPath $manifest)) { continue }
        $name = $null
        $inPackage = $false
        foreach ($line in Get-Content -LiteralPath $manifest) {
            if ($line -match '^\s*\[(.+)\]\s*$') { $inPackage = $Matches[1].Trim() -eq 'package'; continue }
            if ($inPackage -and $line -match '^\s*name\s*=\s*"([^"]+)"') { $name = $Matches[1]; break }
        }
        if ($name -and $crates -notcontains $name) { $crates += $name }
    }
    if ($crates.Count -eq 0) { exit 0 }
}

[string[]] $targets = if ($workspace) { @('--workspace') } else { @($crates | ForEach-Object { '-p', $_ }) }
[string[]] $cargoArgs = @('cargo', 'clippy', '--manifest-path', (Join-Path $root 'core/Cargo.toml')) + $targets +
    @('--all-targets', '--', '-D', 'warnings')
$what = if ($workspace) { 'the whole workspace' } else { $crates -join ', ' }
Write-Host "prepush: clippy on $what (through heavy.ps1)"

$heavy = if ($env:MAILCRANE_PREPUSH_HEAVY) { $env:MAILCRANE_PREPUSH_HEAVY } else { Join-Path $PSScriptRoot 'heavy.ps1' }
$wait = if ($env:MAILCRANE_PREPUSH_CLIPPY_WAIT) { $env:MAILCRANE_PREPUSH_CLIPPY_WAIT } else { '120' }
$before = $env:MAILCRANE_HEAVY_MAX_WAIT_SECONDS
$env:MAILCRANE_HEAVY_MAX_WAIT_SECONDS = $wait
try {
    # A child process, not `&` on the script: PowerShell would take the `--` for itself.
    & (Get-Process -Id $PID).Path -NoProfile -ExecutionPolicy Bypass -File $heavy @cargoArgs
    $code = $LASTEXITCODE
} finally {
    $env:MAILCRANE_HEAVY_MAX_WAIT_SECONDS = $before
}
switch ($code) {
    0 { Write-Host 'prepush: clippy ok'; exit 0 }
    3 {
        Write-Host "prepush: clippy skipped: heavy.ps1 had no slot or not enough memory within $wait s. CI runs it (rule 99)."
        exit 0
    }
    default {
        Write-Host "prepush: clippy failed (exit $code). Fix the warnings above; CI's lint job would fail the same way."
        exit 1
    }
}
