<#
.SYNOPSIS
The light check every dev seat runs before each push (#564, docs/fleet.md).

.DESCRIPTION
Runs ktlint on the Kotlin files the branch changes, and `cargo fmt --check` when Rust changed, then clippy
on the changed crates through heavy.ps1 (prepush-clippy.ps1, #908; heavy.ps1 busy fails the push unless
MAILCRANE_PREPUSH_SKIP_CLIPPY=1, which records the skip on the PR, #2130), and actionlint when a workflow file changed
and it's on PATH (prepush-actionlint.ps1, #1201). No Gradle and no cargo build, so it
runs in seconds and isn't a heavy job. At the end, though, when the branch's newest CI run is still queued it cancels
it, waits for it to leave the queue and lets the push go, as the last step after every other check (refusing only if it stays queued; prepush-queue.ps1, #2826, #1051, rule 130; -Force overrides here, and MAILCRANE_PREPUSH_FORCE=1
for the git hook). scripts/fleet/prepush.sh is the
POSIX twin.

ktlint is the standalone CLI at the same version as the Gradle plugin's (the ktlint block in
android/app/build.gradle.kts). `cargo xtask ci` checks that the three pins match. It is downloaded once
from Maven Central into %LOCALAPPDATA%\mailcrane\tools and checked against its SHA-256 before every run.

.EXAMPLE
scripts/fleet/prepush.ps1

.EXAMPLE
scripts/fleet/prepush.ps1 -Base origin/main
#>
[CmdletBinding()]
param(
    # What the branch is compared with.
    [string]$Base = 'origin/main',
    # Push even while the branch's last CI run is queued (rule 130): for a fix review asked for.
    [switch]$Force
)
$ErrorActionPreference = 'Stop'

# Runs a native command (or a child powershell) and leaves its verdict to $LASTEXITCODE (#1585). Under Stop, Windows
# PowerShell 5.1 turns a native command's stderr line into a terminating error when the caller merges stderr (2>&1),
# so a check that passed but printed "Checking ..." failed the push. A real failure is still its non-zero exit code.
function Invoke-Native([scriptblock] $Body) {
    $before = $ErrorActionPreference
    $ErrorActionPreference = 'Continue'
    try { & $Body } finally { $ErrorActionPreference = $before }
}

$KtlintVersion = '1.5.0'
$KtlintSha256 = 'a27854622198800f50971a049dcdba38f2105d47e7e7258786c7d28045c5735d'
$KtlintUrl = "https://repo1.maven.org/maven2/com/pinterest/ktlint/ktlint-cli/$KtlintVersion/ktlint-cli-$KtlintVersion-all.jar"

$root = (Invoke-Native { git rev-parse --show-toplevel 2>$null }).Trim()
Set-Location $root

# The branch's changes against the base, plus anything not committed yet:
# changed files and new files git doesn't track yet (#596).
# An empty list from a failed diff would pass the push unchecked, so a missing merge base stops it (#1289). Under
# Stop, Windows PowerShell 5.1 turns git's stderr into an error, so the diff runs under Continue.
$ErrorActionPreference = 'Continue'
$sinceBase = @(Invoke-Native { git diff --name-only --diff-filter=ACMR "$Base...HEAD" 2>$null })
$diffCode = $LASTEXITCODE
$ErrorActionPreference = 'Stop'
if ($diffCode -ne 0) {
    Write-Host "prepush: no merge base with $Base; fetch it (git fetch origin main) and run again"
    exit 2
}
$changed = $sinceBase + @(Invoke-Native { git diff --name-only --diff-filter=ACMR HEAD 2>$null }) +
    @(Invoke-Native { git ls-files --others --exclude-standard 2>$null }) |
    Where-Object { $_ } | Sort-Object -Unique
$kotlin = @($changed | Where-Object { $_ -match '^android/.*\.kts?$' -and $_ -notmatch '/build/' })
$rust = @($changed | Where-Object { $_ -match '^core/' })
$failed = $false

function Get-Sha256([string]$Path) {
    (Get-FileHash -Algorithm SHA256 -LiteralPath $Path).Hash.ToLowerInvariant()
}

if ($kotlin.Count -gt 0) {
    $cache = Join-Path $env:LOCALAPPDATA 'mailcrane\tools'
    $jar = Join-Path $cache "ktlint-cli-$KtlintVersion-all.jar"
    if (-not (Test-Path $jar) -or (Get-Sha256 $jar) -ne $KtlintSha256) {
        New-Item -ItemType Directory -Force $cache | Out-Null
        Write-Host "prepush: downloading ktlint $KtlintVersion"
        $part = "$jar.part"
        Invoke-WebRequest -UseBasicParsing -Uri $KtlintUrl -OutFile $part
        if ((Get-Sha256 $part) -ne $KtlintSha256) {
            Remove-Item -Force $part
            # Not Write-Error: under Stop it throws and the exit after it never runs (#1289).
            [Console]::Error.WriteLine("prepush: the downloaded ktlint doesn't match its pinned SHA-256; not running it.")
            exit 2
        }
        Move-Item -Force $part $jar
    }
    $java = 'java'
    if ($env:JAVA_HOME) {
        $java = Join-Path $env:JAVA_HOME 'bin\java.exe'
    } elseif (-not (Get-Command java -ErrorAction SilentlyContinue)) {
        # Android Studio's bundled runtime, where most seats have one.
        $studio = 'C:\Program Files\Android\Android Studio\jbr\bin\java.exe'
        if (Test-Path $studio) { $java = $studio }
    }
    Invoke-Native { & $java -jar $jar --relative @kotlin }
    if ($LASTEXITCODE -eq 0) {
        Write-Host "prepush: ktlint ok ($($kotlin.Count) file(s))"
    } else {
        Write-Host 'prepush: ktlint failed. Fix the lines above (or run ktlint --format on them).'
        $failed = $true
    }
}

if ($rust.Count -gt 0) {
    Push-Location (Join-Path $root 'core')
    try {
        Invoke-Native { cargo fmt --all --check }
        if ($LASTEXITCODE -eq 0) {
            Write-Host 'prepush: cargo fmt ok'
        } else {
            Write-Host "prepush: cargo fmt failed. Run 'cargo fmt --all' in core/."
            $failed = $true
        }
    } finally {
        Pop-Location
    }
    # Clippy on the changed crates, through heavy.ps1 (#908); not worth its minutes when fmt already failed. Any
    # non-zero exit fails the push: 1 clippy failed, 2 no merge base, 4 heavy.ps1 busy without MAILCRANE_PREPUSH_SKIP_CLIPPY=1 (#2130).
    if (-not $failed) {
        # Run by hand, the push is HEAD: no pushed refs from a hook (prepush.sh sets them, #2130).
        Remove-Item Env:MAILCRANE_PREPUSH_REFS -ErrorAction SilentlyContinue
        Invoke-Native { & (Get-Process -Id $PID).Path -NoProfile -ExecutionPolicy Bypass -File (Join-Path $PSScriptRoot 'prepush-clippy.ps1') -Base $Base }
        if ($LASTEXITCODE -ne 0) { $failed = $true }
    }
}

# actionlint on the workflow files when one changed and it's on PATH; otherwise one line says CI checks them
# (#1201). The child process starts only for such a change, with the files it needs (#1201 review).
$workflow = @($changed | Where-Object { $_ -match '^\.github/(workflows/[^/]+\.ya?ml|actions/.+|actionlint\.yaml)$' })
if ($workflow.Count -gt 0) {
    Invoke-Native { & (Get-Process -Id $PID).Path -NoProfile -ExecutionPolicy Bypass -File (Join-Path $PSScriptRoot 'prepush-actionlint.ps1') -Base $Base -Files ($workflow -join ',') }
    if ($LASTEXITCODE -ne 0) { $failed = $true }
}

# When the branch changes a fleet test or a time file in test-times.d, the shard plan must fit CI's limit (#2092): CI's
# fleet job fails otherwise. Only the plan runs, no test. A test with no time file only warns, with the file to add
# (#2127). -Shards is the one ci.yml gives run-fleet-tests.ps1 (5 if it can't be read).
$fleetTests = @($changed | Where-Object { $_ -match '^scripts/fleet/(([^/]+\.test|test-[^/]+)\.ps1|test-times\.d/[^/]+\.json)$' })
if ($fleetTests.Count -gt 0) {
    $shards = 5
    $ciYml = Join-Path $root '.github/workflows/ci.yml'
    if (Test-Path -LiteralPath $ciYml) {
        $m = [regex]::Match((Get-Content -Raw -LiteralPath $ciYml), 'run-fleet-tests\.ps1[^\r\n]*-Shards (\d+)')
        if ($m.Success) { $shards = [int]$m.Groups[1].Value }
    }
    Invoke-Native { & (Get-Process -Id $PID).Path -NoProfile -ExecutionPolicy Bypass -File (Join-Path $PSScriptRoot 'run-fleet-tests.ps1') -CheckTimes -Dir (Join-Path $root 'scripts/fleet') -Shards $shards }
    if ($LASTEXITCODE -ne 0) { $failed = $true }
}
# The fleet tests that belong to the changed scripts/fleet/*.ps1 or *.sh (#1588), within a time budget: a red one fails the push.
$fleetScripts = @($changed | Where-Object { $_ -match '^scripts/fleet/[^/]+\.(ps1|sh)$' })
if ($fleetScripts.Count -gt 0) {
    # The branch's own copy when it has one (the tests come from its folder too), else this script's.
    $fleetTestsScript = Join-Path $root 'scripts/fleet/prepush-fleet-tests.ps1'
    # Run from the trusted copy (#2611) this only avoids the branch's own copy of this helper. The branch's changed
    # fleet tests still run, and so does clippy over its code: prepush is a seat's own-branch tool, never a no-prompt line.
    $fromTrusted = Test-Path -LiteralPath (Join-Path $PSScriptRoot '.trusted-copy') -PathType Leaf
    if ($fromTrusted -or -not (Test-Path -LiteralPath $fleetTestsScript -PathType Leaf)) { $fleetTestsScript = Join-Path $PSScriptRoot 'prepush-fleet-tests.ps1' }
    if ($env:OS -ne 'Windows_NT') {
        # run-fleet-tests.ps1 is Windows-only (powershell.exe, cmd.exe, job objects): a notice, as prepush.sh prints, not a refusal.
        Write-Host "prepush: not on Windows (the fleet test runner is Windows-only), so CI's fleet job runs the fleet tests of the changed scripts."
    } else {
        & (Get-Process -Id $PID).Path -NoProfile -ExecutionPolicy Bypass -File $fleetTestsScript -Dir (Join-Path $root 'scripts/fleet') -Base $Base -Files ($fleetScripts -join ',')
        if ($LASTEXITCODE -ne 0) { $failed = $true }
    }
}
if ($kotlin.Count -eq 0 -and $rust.Count -eq 0) {
    Write-Host "prepush: no Kotlin or Rust changes against $Base"
}
if ($failed) { exit 1 }
# Rule 130 (#1051, #2826), last: only now that every check has passed, a queued pull_request CI run of this branch is
# cancelled and waited for (at most 90 s), because the push would cancel it anyway. A failed check above leaves it alone.
Invoke-Native { & (Get-Process -Id $PID).Path -NoProfile -ExecutionPolicy Bypass -File (Join-Path $PSScriptRoot 'prepush-queue.ps1') @(if ($Force) { '-Force' }) }
if ($LASTEXITCODE -ne 0) { exit 1 }
exit 0
