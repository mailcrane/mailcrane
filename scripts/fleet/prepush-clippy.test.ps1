<#
.SYNOPSIS
Tests prepush-clippy.ps1 (#908) with a fake heavy.ps1 that records the command and exits as told.

.DESCRIPTION
No Rust change (Kotlin, docs, a fuzz target, a fixture): no clippy. A change in two crates: clippy -p for
each, by package name, with --all-targets -- -D warnings, through heavy.ps1 with the short wait. Cargo.lock
or the workspace Cargo.toml: the whole workspace. heavy.ps1 busy (exit 3): skipped with a message, exit 0.
Clippy failing: exit 1.

.EXAMPLE
scripts/fleet/prepush-clippy.test.ps1
Prints "ok" and exits 0, or the failed checks and exits 1.
#>
$script = Join-Path $PSScriptRoot 'prepush-clippy.ps1'
$dir = Join-Path ([IO.Path]::GetTempPath()) "prepush-clippy-test-$PID"
New-Item -ItemType Directory -Force $dir | Out-Null
$failed = 0
function Check([bool] $Ok, [string] $What) {
    if (-not $Ok) { Write-Host "FAIL: $What" -ForegroundColor Red; $script:failed++ }
}

# The fake heavy.ps1: writes its arguments and the wait it was given, one per line, then exits as told.
$fake = Join-Path $dir 'heavy.ps1'
Set-Content -LiteralPath $fake -Encoding utf8 -Value @'
$log = Join-Path $env:FAKE_DIR 'heavy.txt'
Set-Content -LiteralPath $log -Value (@("wait=$env:MAILCRANE_HEAVY_MAX_WAIT_SECONDS") + $args)
exit [int]$env:FAKE_HEAVY_EXIT
'@

$env:MAILCRANE_PREPUSH_HEAVY = $fake
$env:FAKE_DIR = $dir
$log = Join-Path $dir 'heavy.txt'
function Invoke-Clippy([string[]] $Files, [int] $HeavyExit = 0) {
    $env:FAKE_HEAVY_EXIT = "$HeavyExit"
    Remove-Item -LiteralPath $log -ErrorAction SilentlyContinue
    $out = (& powershell -NoProfile -ExecutionPolicy Bypass -File $script -Files ($Files -join ',')) -join "`n"
    $code = $LASTEXITCODE
    $heavyArgs = if (Test-Path $log) { @(Get-Content $log) } else { @() }
    [pscustomobject]@{ Code = $code; Out = $out; Args = $heavyArgs }
}

try {
    $r = Invoke-Clippy @('android/app/src/main/java/A.kt', 'docs/x.md', 'core/fuzz/fuzz_targets/f.rs',
        'core/crates/mailcrane-pgp/tests/fixtures/a.txt', 'core/deny.toml')
    Check ($r.Code -eq 0 -and $r.Args.Count -eq 0 -and $r.Out -eq '') "no Rust change: no clippy, no output (got $($r.Code), '$($r.Out)')"

    $r = Invoke-Clippy @('core/crates/mailcrane-pgp/src/read.rs', 'core/crates/mailcrane-store/Cargo.toml',
        'core/crates/mailcrane-pgp/src/lib.rs', 'core/xtask/src/strings.rs', 'docs/x.md')
    $joined = $r.Args -join ' '
    Check ($r.Code -eq 0) "a passing clippy exits 0 (got $($r.Code)):`n$($r.Out)"
    Check ($r.Args[0] -eq 'wait=120') "heavy.ps1 gets the short wait (got '$($r.Args[0])')"
    Check ($joined -match '^wait=120 cargo clippy --manifest-path \S+core[\\/]Cargo\.toml -p mailcrane-pgp -p mailcrane-store -p xtask --all-targets -- -D warnings$') "clippy -p per changed crate, by package name, with -- -D warnings intact (got '$joined')"
    Check ($r.Out -match 'prepush: clippy on mailcrane-pgp, mailcrane-store, xtask' -and $r.Out -match 'prepush: clippy ok') "it says what it checks:`n$($r.Out)"

    foreach ($top in 'core/Cargo.lock', 'core/Cargo.toml', 'core/clippy.toml') {
        $r = Invoke-Clippy @('core/crates/mailcrane-pgp/src/read.rs', $top)
        Check (($r.Args -join ' ') -match ' --workspace --all-targets -- -D warnings$' -and ($r.Args -join ' ') -notmatch ' -p ') "$top changed: the whole workspace (got '$($r.Args -join ' ')')"
    }

    $r = Invoke-Clippy @('core/crates/mailcrane-pgp/src/read.rs') -HeavyExit 3
    Check ($r.Code -eq 0 -and $r.Out -match 'clippy skipped: heavy\.ps1 had no slot or not enough memory within 120 s') "heavy.ps1 busy: skipped, push goes on (got $($r.Code)):`n$($r.Out)"

    $r = Invoke-Clippy @('core/crates/mailcrane-pgp/src/read.rs') -HeavyExit 101
    Check ($r.Code -eq 1 -and $r.Out -match 'prepush: clippy failed \(exit 101\)') "clippy failing blocks the push (got $($r.Code)):`n$($r.Out)"

    $r = Invoke-Clippy @('core/crates/no-such-crate/src/lib.rs')
    Check ($r.Code -eq 0 -and $r.Args.Count -eq 0) 'a crate the branch deleted is skipped'

    # #1289: no merge base with -Base (and no -Files): fail closed with exit 2, never 0 on an empty file list.
    $env:FAKE_HEAVY_EXIT = '0'
    Remove-Item -LiteralPath $log -ErrorAction SilentlyContinue
    $out = (& powershell -NoProfile -ExecutionPolicy Bypass -File $script -Base origin/no-such-branch-1289) -join "`n"
    Check ($LASTEXITCODE -eq 2 -and $out -match 'prepush: no merge base with origin/no-such-branch-1289; fetch it \(git fetch origin main\) and run again') "no merge base: exit 2 with the fetch message (got $LASTEXITCODE):`n$out"
} finally {
    Remove-Item Env:\MAILCRANE_PREPUSH_HEAVY, Env:\FAKE_DIR, Env:\FAKE_HEAVY_EXIT -ErrorAction SilentlyContinue
    Remove-Item -Recurse -Force -LiteralPath $dir -ErrorAction SilentlyContinue
}
if ($failed -gt 0) { exit 1 }
Write-Host 'ok'
exit 0
