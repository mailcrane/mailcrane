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
  for the machine-wide mutex and the 2 GB memory gate (#1971), with the seat's own CARGO_TARGET_DIR (when none is set, a worktree under `.worktrees/` or `.claude/worktrees/`
  gets its sibling `target-<worktree name>`, the folder disk-sweep already trims, #1877). It waits
  at most MAILCRANE_PREPUSH_CLIPPY_WAIT seconds (default 120), not heavy.ps1's 9 minutes: a push shouldn't
  hang that long.
- When heavy.ps1 is busy (its exit 3: no slot or not enough memory in time), clippy didn't run, and that
  blocks the push (exit 4, #2130): a push that skipped clippy has failed CI's lint job on its own. The
  message gives both ways out: run it again when the slot is free, or push with
  MAILCRANE_PREPUSH_SKIP_CLIPPY=1 (exactly `1`; any other value counts as unset).
- With MAILCRANE_PREPUSH_SKIP_CLIPPY=1 the push goes on (exit 0), and the skip is recorded on the branch's
  open PR as the comment `<!-- prepush:clippy-skipped <full sha> -->`, once per head. Only a pushed commit
  that is HEAD is marked, since clippy's file list described HEAD: the pushed refs come from
  MAILCRANE_PREPUSH_REFS ("<sha> <branch>" lines from prepush.sh as the git hook, `none` for a push with no
  branch), or HEAD and the checked-out branch when run by hand. When no pushed branch is at HEAD, nothing is
  marked and the output says so, with each pushed ref's marker to post by hand. clear.ps1 then
  won't clear that head until CI's `lint` job is green on it. With no open PR yet, nothing is posted:
  ready-gate keeps the draft a draft until `lint` passes. A comment that can't be read or posted (no gh,
  offline) prints the marker for the dev to post by hand and doesn't block the push.
- A clippy failure blocks the push, with clippy's own output above.

Exit code: 0 (passed, no Rust change, or skipped with MAILCRANE_PREPUSH_SKIP_CLIPPY=1), 1 when clippy
failed, 2 with no merge base, 4 when heavy.ps1 was busy and the skip wasn't allowed.

For the tests: -Files gives the changed files instead of asking git, MAILCRANE_PREPUSH_HEAVY swaps
heavy.ps1 for a fake script, and PREPUSH_GH swaps gh (as in prepush-queue.ps1).

.EXAMPLE
scripts/fleet/prepush-clippy.ps1 -Base origin/main
#>
[CmdletBinding()]
param(
    [string] $Base = 'origin/main',
    [string[]] $Files,
    [string] $Repo = 'mailcrane/mailcrane'
)

. (Join-Path $PSScriptRoot 'gh-call.ps1')
# Records a skipped clippy on $Branch's open PR (#2130): the marker comment for $Sha, once per head. It never
# blocks the push: when gh can't be used, it prints the marker for the dev to post.
function Publish-ClippySkip([string] $Sha, [string] $Branch) {
    $marker = "<!-- prepush:clippy-skipped $Sha -->"
    $byHand = "prepush: post this line on the PR yourself, so review waits for CI's lint job: $marker"
    $gh = if ($env:PREPUSH_GH) { $env:PREPUSH_GH } else { 'gh' }
    $branch = $Branch
    if (-not $branch -or $branch -eq 'HEAD') { Write-Host 'prepush: no branch checked out, so no PR to mark.'; Write-Host $byHand; return }
    if (-not $env:PREPUSH_GH -and -not (Get-Command gh -ErrorAction SilentlyContinue)) { Write-Host "prepush: gh isn't on PATH."; Write-Host $byHand; return }
    # The branch is one argument, never part of a command string.
    $ghEnc = Enter-GhUtf8; try { $prOut = & $gh pr list --repo $Repo --head $branch --state open --json number --jq '.[0].number // empty' 2>$null; $code = $LASTEXITCODE } finally { Exit-GhUtf8 $ghEnc }
    $pr = "$(@($prOut) -join '')".Trim()
    if ($code -ne 0) { Write-Host "prepush: couldn't look up $branch's PR."; Write-Host $byHand; return }
    if ($pr -notmatch '^\d+$') {
        Write-Host "prepush: $branch has no open PR yet, so nothing to mark: ready-gate keeps a new draft a draft until CI's lint job passes."
        return
    }
    $ghEnc = Enter-GhUtf8; try { $bodies = @(& $gh api --paginate "repos/$Repo/issues/$pr/comments" --jq '.[].body' 2>$null); $code = $LASTEXITCODE } finally { Exit-GhUtf8 $ghEnc }
    if ($code -ne 0) { Write-Host "prepush: couldn't read #$pr's comments."; Write-Host $byHand; return }
    if (@($bodies | ForEach-Object { "$_" -split "`r?`n" } | Where-Object { $_.Trim() -ceq $marker }).Count -gt 0) {
        Write-Host "prepush: #$pr already records the skip on $($Sha.Substring(0, 7))."
        return
    }
    $text = "$marker`nclippy skipped by prepush at $($Sha.Substring(0, 7)) (heavy slot busy); CI's lint job must be green before review clears"
    # Through a file: Windows PowerShell 5.1 would split a body with quotes (#811).
    $file = [IO.Path]::GetTempFileName()
    try {
        [IO.File]::WriteAllText($file, $text, (New-Object Text.UTF8Encoding $false))
        $ghEnc = Enter-GhUtf8; try { & $gh pr comment $pr --repo $Repo --body-file $file 2>$null | Out-Null; $code = $LASTEXITCODE } finally { Exit-GhUtf8 $ghEnc }
        $posted = $code -eq 0
    } finally {
        Remove-Item -LiteralPath $file -ErrorAction SilentlyContinue
    }
    if ($posted) { Write-Host "prepush: the skip is recorded on #${pr}: review can't clear $($Sha.Substring(0, 7)) until CI's lint job is green." }
    else { Write-Host "prepush: couldn't comment on #$pr."; Write-Host $byHand }
}

# Runs a native command and leaves its verdict to $LASTEXITCODE (#1585). Under Stop, Windows PowerShell 5.1 turns any
# stderr line of a native command (a git CRLF warning, even with 2>$null) into a terminating error.
function Invoke-Native([scriptblock] $Body) {
    $before = $ErrorActionPreference
    $ErrorActionPreference = 'Continue'
    try { & $Body } finally { $ErrorActionPreference = $before }
}
$root = (Invoke-Native { git rev-parse --show-toplevel 2>$null }).Trim()
# powershell -File passes a list as one comma-separated string.
$Files = @($Files | ForEach-Object { "$_" -split ',' } | Where-Object { $_ })
if ($Files.Count -eq 0) {
    # A failed diff (no merge base) gives an empty list that would pass the push unchecked: stop instead (#1289).
    $sinceBase = @(Invoke-Native { git -C $root diff --name-only --diff-filter=ACMR "$Base...HEAD" 2>$null })
    if ($LASTEXITCODE -ne 0) {
        Write-Host "prepush: no merge base with $Base; fetch it (git fetch origin main) and run again"
        exit 2
    }
    $Files = $sinceBase +
        @(Invoke-Native { git -C $root diff --name-only --diff-filter=ACMR HEAD 2>$null }) +
        @(Invoke-Native { git -C $root ls-files --others --exclude-standard 2>$null }) | Where-Object { $_ } | Sort-Object -Unique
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

# One target folder per worktree (#1877). A worktree under .worktrees/ or .claude/worktrees/ that has no
# CARGO_TARGET_DIR gets <that folder>/target-<its name> (start-fleet.ps1 gives a seat .worktrees/target-<seat>, the same place, and a folder
# disk-sweep trims), so two worktrees never build into one target or core/target. Any CARGO_TARGET_DIR already
# set is kept; the main checkout stays on core/target.
$targetBefore = $env:CARGO_TARGET_DIR
if (-not $targetBefore) {
    $parent = Split-Path $root -Parent
    $parentName = Split-Path $parent -Leaf
    $grandName = Split-Path (Split-Path $parent -Parent) -Leaf
    if ($parentName -eq '.worktrees' -or ($parentName -eq 'worktrees' -and $grandName -eq '.claude')) {
        $env:CARGO_TARGET_DIR = Join-Path $parent "target-$(Split-Path $root -Leaf)"
    }
}
$heavy = if ($env:MAILCRANE_PREPUSH_HEAVY) { $env:MAILCRANE_PREPUSH_HEAVY } else { Join-Path $PSScriptRoot 'heavy.ps1' }
$wait = if ($env:MAILCRANE_PREPUSH_CLIPPY_WAIT) { $env:MAILCRANE_PREPUSH_CLIPPY_WAIT } else { '120' }
$before = $env:MAILCRANE_HEAVY_MAX_WAIT_SECONDS
$env:MAILCRANE_HEAVY_MAX_WAIT_SECONDS = $wait
$errorBefore = $ErrorActionPreference
try {
    # A child process, not `&` on the script: PowerShell would take the `--` for itself. Under Stop (a caller's, or a
    # dot-sourced test's) a stderr line from it, with stderr merged, would be an error: its exit code is the verdict (#1585).
    $ErrorActionPreference = 'Continue'
    & (Get-Process -Id $PID).Path -NoProfile -ExecutionPolicy Bypass -File $heavy @cargoArgs
    $code = $LASTEXITCODE
} finally {
    $ErrorActionPreference = $errorBefore
    $env:MAILCRANE_HEAVY_MAX_WAIT_SECONDS = $before
    $env:CARGO_TARGET_DIR = $targetBefore
}
switch ($code) {
    0 { Write-Host 'prepush: clippy ok'; exit 0 }
    3 {
        if ($env:MAILCRANE_PREPUSH_SKIP_CLIPPY -ne '1') {
            Write-Host "prepush: clippy didn't run: heavy.ps1 had no slot or not enough memory within $wait s, and a push without clippy is blocked (#2130)."
            Write-Host '  Either run it again when the slot is free, or push with MAILCRANE_PREPUSH_SKIP_CLIPPY=1 (the skip goes on the PR, and review waits for CI''s lint job).'
            exit 4
        }
        # Clippy's file list described HEAD ($Base...HEAD), so only a pushed commit that is HEAD gets the marker
        # (review, #2132). As the git hook, prepush.sh passes each pushed branch and its commit ("none" when the
        # push holds no branch, such as a tag); run by hand, it's HEAD and the checked-out branch.
        $headSha = "$(Invoke-Native { git rev-parse HEAD 2>$null })".Trim().ToLowerInvariant()
        if ($headSha -notmatch '^[0-9a-f]{40}$') {
            Write-Host "prepush: clippy didn't run (heavy.ps1 busy) and HEAD couldn't be read, so the skip can't be recorded."
            exit 4
        }
        if ("$env:MAILCRANE_PREPUSH_REFS".Trim()) {
            $refs = @("$env:MAILCRANE_PREPUSH_REFS" -split "`r?`n" | ForEach-Object { $_.Trim() } | Where-Object { $_ -and $_ -ne 'none' } | ForEach-Object {
                    $sha, $branch = $_ -split '\s+', 2
                    [pscustomobject]@{ Sha = "$sha".ToLowerInvariant(); Branch = "$branch" }
                })
        } else {
            $refs = @([pscustomobject]@{ Sha = $headSha; Branch = "$(Invoke-Native { git rev-parse --abbrev-ref HEAD 2>$null })".Trim() })
        }
        $pushed = @($refs | Where-Object { $_.Sha -eq $headSha })
        if ($pushed.Count -eq 0) {
            Write-Host "prepush: clippy skipped (heavy.ps1 busy, MAILCRANE_PREPUSH_SKIP_CLIPPY=1) on HEAD $($headSha.Substring(0, 7)), but no pushed branch is at HEAD, so nothing is marked."
            foreach ($ref in $refs) {
                Write-Host "  $($ref.Branch) is pushed at $($ref.Sha), which clippy's file list didn't cover: if it changes Rust, post <!-- prepush:clippy-skipped $($ref.Sha) --> on its PR yourself."
            }
            exit 0
        }
        foreach ($ref in $pushed) {
            Write-Host "prepush: clippy skipped on $($ref.Sha) (heavy.ps1 busy, MAILCRANE_PREPUSH_SKIP_CLIPPY=1)"
            Write-Host "<!-- prepush:clippy-skipped $($ref.Sha) -->"
            Publish-ClippySkip $ref.Sha $ref.Branch
        }
        exit 0
    }
    default {
        Write-Host "prepush: clippy failed (exit $code). Fix the warnings above; CI's lint job would fail the same way."
        exit 1
    }
}
