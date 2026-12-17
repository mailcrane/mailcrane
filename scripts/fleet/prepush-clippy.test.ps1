<#
.SYNOPSIS
Tests prepush-clippy.ps1 (#908) with a fake heavy.ps1 that records the command and exits as told.

.DESCRIPTION
No Rust change (Kotlin, docs, a fuzz target, a fixture): no clippy. A change in two crates: clippy -p for
each, by package name, with --all-targets -- -D warnings, through heavy.ps1 with the short wait. Cargo.lock
or the workspace Cargo.toml: the whole workspace. heavy.ps1 busy (exit 3): the push is blocked (exit 4) unless MAILCRANE_PREPUSH_SKIP_CLIPPY=1, which
lets it through and marks the skip on the branch's open PR once per head (#2130). Clippy failing: exit 1.

.EXAMPLE
scripts/fleet/prepush-clippy.test.ps1
Prints "ok" and exits 0, or the failed checks and exits 1.
#>
. (Join-Path $PSScriptRoot 'git-clean-env.ps1')
$null = Clear-GitEnv   # a hook's GIT_DIR and friends would send this test's git calls to the real repository (#2392)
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
Set-Content -LiteralPath (Join-Path $env:FAKE_DIR 'target.txt') -Value "$env:CARGO_TARGET_DIR"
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

    # #2130: heavy.ps1 busy blocks the push (exit 4) unless MAILCRANE_PREPUSH_SKIP_CLIPPY is exactly 1.
    foreach ($value in $null, '', '0', 'true', 'yes') {
        if ($null -eq $value) { Remove-Item Env:\MAILCRANE_PREPUSH_SKIP_CLIPPY -ErrorAction SilentlyContinue } else { $env:MAILCRANE_PREPUSH_SKIP_CLIPPY = $value }
        $r = Invoke-Clippy @('core/crates/mailcrane-pgp/src/read.rs') -HeavyExit 3
        Check ($r.Code -eq 4 -and $r.Out -match "clippy didn't run: heavy\.ps1 had no slot or not enough memory within 120 s" -and $r.Out -match 'run it again when the slot is free' -and $r.Out -match 'MAILCRANE_PREPUSH_SKIP_CLIPPY=1' -and $r.Out -notmatch 'prepush:clippy-skipped') "heavy.ps1 busy, MAILCRANE_PREPUSH_SKIP_CLIPPY='$value': the push is blocked with both ways out (got $($r.Code)):`n$($r.Out)"
    }
    Remove-Item Env:\MAILCRANE_PREPUSH_SKIP_CLIPPY -ErrorAction SilentlyContinue

    $r = Invoke-Clippy @('core/crates/mailcrane-pgp/src/read.rs') -HeavyExit 101
    Check ($r.Code -eq 1 -and $r.Out -match 'prepush: clippy failed \(exit 101\)') "clippy failing blocks the push (got $($r.Code)):`n$($r.Out)"

    $r = Invoke-Clippy @('core/crates/no-such-crate/src/lib.rs')
    Check ($r.Code -eq 0 -and $r.Args.Count -eq 0) 'a crate the branch deleted is skipped'

    # #1289: no merge base with -Base (and no -Files): fail closed with exit 2, never 0 on an empty file list.
    $env:FAKE_HEAVY_EXIT = '0'
    Remove-Item -LiteralPath $log -ErrorAction SilentlyContinue
    $out = (& powershell -NoProfile -ExecutionPolicy Bypass -File $script -Base origin/no-such-branch-1289) -join "`n"
    Check ($LASTEXITCODE -eq 2 -and $out -match 'prepush: no merge base with origin/no-such-branch-1289; fetch it \(git fetch origin main\) and run again') "no merge base: exit 2 with the fetch message (got $LASTEXITCODE):`n$out"

    # #1877: a worktree with no CARGO_TARGET_DIR gets its own sibling target-<name> folder; a set one is kept; the
    # main checkout stays on core/target. Each case runs in a throwaway repository at that path.
    $targetLog = Join-Path $dir 'target.txt'
    function Get-HeavyTarget([string] $Where) {
        New-Item -ItemType Directory -Force $Where | Out-Null
        Push-Location $Where
        try {
            git init -q . 2>&1 | Out-Null
            Remove-Item -LiteralPath $targetLog -ErrorAction SilentlyContinue
            $null = Invoke-Clippy @('core/Cargo.lock')
            if (Test-Path $targetLog) { "$((Get-Content -LiteralPath $targetLog) -join '')".Trim() } else { '<heavy not run>' }
        } finally { Pop-Location }
    }
    $savedTarget = $env:CARGO_TARGET_DIR
    try {
        Remove-Item Env:\CARGO_TARGET_DIR -ErrorAction SilentlyContinue
        $t = Get-HeavyTarget (Join-Path $dir 'wt1\.worktrees\dev2')
        Check ($t -eq (Join-Path $dir 'wt1\.worktrees\target-dev2')) "a .worktrees seat worktree gets .worktrees\target-<name> (got '$t')"
        $t = Get-HeavyTarget (Join-Path $dir 'wt2\.claude\worktrees\agent-abc')
        Check ($t -eq (Join-Path $dir 'wt2\.claude\worktrees\target-agent-abc')) "a .claude\worktrees worktree gets target-<name> beside it (got '$t')"
        $t = Get-HeavyTarget (Join-Path $dir 'main-checkout')
        Check ($t -eq '') "the main checkout keeps cargo's own target (got '$t')"
        $t = Get-HeavyTarget (Join-Path $dir 'other\worktrees\x')
        Check ($t -eq '') "a folder named worktrees outside .claude is not a worktree root (got '$t')"
        $env:CARGO_TARGET_DIR = Join-Path $dir 'mine'
        $t = Get-HeavyTarget (Join-Path $dir 'wt3\.worktrees\dev3')
        Check ($t -eq (Join-Path $dir 'mine')) "a CARGO_TARGET_DIR already set is kept (got '$t')"
        Check ($env:CARGO_TARGET_DIR -eq (Join-Path $dir 'mine')) 'the caller keeps its own CARGO_TARGET_DIR'
    } finally {
        if ($savedTarget) { $env:CARGO_TARGET_DIR = $savedTarget } else { Remove-Item Env:\CARGO_TARGET_DIR -ErrorAction SilentlyContinue }
    }

    # #2130: with MAILCRANE_PREPUSH_SKIP_CLIPPY=1 the push goes on and the skip is marked on the branch's open PR,
    # once per head. Run in a throwaway repository on a branch, with a fake gh.
    $repo = Join-Path $dir 'repo'
    New-Item -ItemType Directory -Force $repo | Out-Null
    $ghLog = Join-Path $dir 'gh.txt'
    $comments = Join-Path $dir 'comments.txt'
    $fakeGh = Join-Path $dir 'gh.ps1'
    Set-Content -LiteralPath $fakeGh -Encoding utf8 -Value @'
$all = $args -join ' '
$i = [array]::IndexOf($args, '--body-file')
if ($i -ge 0) { $all = $all + ' BODY: ' + [IO.File]::ReadAllText($args[$i + 1]) }
Add-Content -LiteralPath (Join-Path $env:FAKE_DIR 'gh.txt') -Value $all
if ($env:FAKE_GH_FAIL) { exit 1 }
if ($args[0] -eq 'pr' -and $args[1] -eq 'list') { $env:FAKE_PR; exit 0 }
if ($args[0] -eq 'api') {
    $c = Join-Path $env:FAKE_DIR 'comments.txt'
    if (Test-Path $c) { [IO.File]::ReadAllText($c) }
    exit 0
}
if ($args[0] -eq 'pr' -and $args[1] -eq 'comment') {
    # What a later read sees: the posted body joins the comments.
    Add-Content -LiteralPath (Join-Path $env:FAKE_DIR 'comments.txt') -Value ([IO.File]::ReadAllText($args[$i + 1]))
}
exit 0
'@
    $env:PREPUSH_GH = $fakeGh
    $env:MAILCRANE_PREPUSH_SKIP_CLIPPY = '1'
    Push-Location $repo
    try {
        git init -q . 2>&1 | Out-Null
        git checkout -q -b 2130-x 2>&1 | Out-Null
        Set-Content -LiteralPath (Join-Path $repo 'README.md') -Value 'x' -Encoding ascii
        git add README.md 2>&1 | Out-Null
        git -c user.name=t -c user.email=t@example.invalid commit -q -m init 2>&1 | Out-Null
        $sha = (git rev-parse HEAD).Trim()
        $marker = "<!-- prepush:clippy-skipped $sha -->"
        function Invoke-Skip([string] $Pr) {
            $env:FAKE_PR = $Pr
            Remove-Item -LiteralPath $ghLog -ErrorAction SilentlyContinue
            $r = Invoke-Clippy @('core/Cargo.lock') -HeavyExit 3
            $gh = if (Test-Path $ghLog) { [IO.File]::ReadAllText($ghLog) } else { '' }
            $r | Add-Member -NotePropertyName Gh -NotePropertyValue $gh -PassThru
        }

        Remove-Item -LiteralPath $comments -ErrorAction SilentlyContinue
        $r = Invoke-Skip '42'
        Check ($r.Code -eq 0 -and $r.Out -match "prepush: clippy skipped on $sha" -and $r.Out.Contains($marker)) "skip allowed: exit 0, the full HEAD SHA and the marker printed (got $($r.Code)):`n$($r.Out)"
        Check ($r.Gh -match 'pr list --repo mailcrane/mailcrane --head 2130-x --state open') "the PR is looked up by the branch (got '$($r.Gh)')"
        Check ($r.Gh -match 'api --paginate repos/mailcrane/mailcrane/issues/42/comments') 'every page of the comments is read before posting'
        $posted = @([regex]::Matches($r.Gh, 'pr comment 42 ')).Count
        Check ($posted -eq 1 -and $r.Gh.Contains("BODY: $marker`nclippy skipped by prepush at $($sha.Substring(0, 7)) (heavy slot busy); CI's lint job must be green before review clears")) "one marker comment on the open PR with the full SHA (got $posted):`n$($r.Gh)"

        $r = Invoke-Skip '42'
        Check ($r.Code -eq 0 -and $r.Gh -notmatch 'pr comment' -and $r.Out -match 'already records the skip') "a second run on the same head posts nothing (got $($r.Code)):`n$($r.Gh)"

        # A marker for another head, a quoted one or one in another case doesn't count: the head gets its own.
        Set-Content -LiteralPath $comments -Encoding ascii -Value @("<!-- prepush:clippy-skipped $('b' * 40) -->", "> $marker", $marker.ToUpperInvariant())
        $r = Invoke-Skip '42'
        Check ($r.Code -eq 0 -and $r.Gh -match 'pr comment 42 ') "an older head's, a quoted or an upper-case marker doesn't stop this head's (got $($r.Code)):`n$($r.Gh)"

        Remove-Item -LiteralPath $comments -ErrorAction SilentlyContinue
        $r = Invoke-Skip ''
        Check ($r.Code -eq 0 -and $r.Gh -notmatch 'pr comment' -and $r.Gh -notmatch 'api ' -and $r.Out -match 'no open PR yet') "no open PR: exit 0, nothing posted (got $($r.Code)):`n$($r.Gh)"

        $env:FAKE_GH_FAIL = '1'
        $r = Invoke-Skip '42'
        Remove-Item Env:\FAKE_GH_FAIL
        Check ($r.Code -eq 0 -and $r.Out -match "post this line on the PR yourself.*$([regex]::Escape($marker))") "gh failing: the push goes on and the marker is printed to post by hand (got $($r.Code)):`n$($r.Out)"

        # As the git hook, the pushed refs decide which branch's PR is marked, but only a pushed commit that is
        # HEAD gets the marker: clippy's file list described HEAD, not the others (review, #2132).
        Remove-Item -LiteralPath $comments -ErrorAction SilentlyContinue
        $c = 'c' * 40
        $env:MAILCRANE_PREPUSH_REFS = "$c other-branch`n$($sha.ToUpperInvariant()) pushed-head`n"
        $r = Invoke-Skip '42'
        Check ($r.Code -eq 0 -and $r.Gh -match 'pr list --repo mailcrane/mailcrane --head pushed-head ' -and $r.Gh -notmatch '--head other-branch' -and $r.Gh -notmatch '--head 2130-x') "the pushed branch at HEAD has its PR looked up, not another pushed branch nor the checked-out one (got '$($r.Gh)')"
        Check ($r.Gh.Contains("BODY: <!-- prepush:clippy-skipped $sha -->") -and -not $r.Gh.Contains("clippy-skipped $c")) "only the pushed commit at HEAD gets the marker (got '$($r.Gh)')"
        Remove-Item -LiteralPath $ghLog, $comments -ErrorAction SilentlyContinue
        $env:MAILCRANE_PREPUSH_REFS = "$c other-branch`n"
        $r = Invoke-Skip '42'
        Check ($r.Code -eq 0 -and $r.Out -match 'no pushed branch is at HEAD, so nothing is marked' -and $r.Out -match "other-branch is pushed at $c.*post <!-- prepush:clippy-skipped $c --> on its PR yourself" -and $r.Gh -notmatch 'BODY:' -and $r.Gh -notmatch 'pr list') "no pushed branch at HEAD: nothing marked, the output says so (got $($r.Code), gh '$($r.Gh)'):`n$($r.Out)"
        Remove-Item -LiteralPath $ghLog -ErrorAction SilentlyContinue
        $env:MAILCRANE_PREPUSH_REFS = 'none'
        $r = Invoke-Skip '42'
        Remove-Item Env:\MAILCRANE_PREPUSH_REFS
        Check ($r.Code -eq 0 -and $r.Out -match 'nothing is marked' -and $r.Gh -notmatch 'BODY:' -and $r.Gh -notmatch 'pr list') "a push with no branch (a tag): HEAD isn't marked (got $($r.Code), gh '$($r.Gh)'):`n$($r.Out)"

        # Heavy passing, clippy failing or no Rust change with the variable set: as before, and no marker.
        Remove-Item -LiteralPath $ghLog -ErrorAction SilentlyContinue
        $r = Invoke-Clippy @('core/Cargo.lock') -HeavyExit 0
        Check ($r.Code -eq 0 -and -not (Test-Path $ghLog) -and $r.Out -notmatch 'clippy-skipped') "heavy.ps1 passing with the variable set: exit 0, no marker (got $($r.Code))"
        $r = Invoke-Clippy @('core/Cargo.lock') -HeavyExit 1
        Check ($r.Code -eq 1 -and -not (Test-Path $ghLog)) "clippy failing with the variable set: still exit 1, no marker (got $($r.Code))"
        $r = Invoke-Clippy @('docs/x.md') -HeavyExit 3
        Check ($r.Code -eq 0 -and -not (Test-Path $ghLog) -and $r.Out -eq '') "no Rust change with the variable set: no clippy, no marker (got $($r.Code))"
    } finally {
        Pop-Location
        Remove-Item Env:\PREPUSH_GH, Env:\MAILCRANE_PREPUSH_SKIP_CLIPPY, Env:\FAKE_PR -ErrorAction SilentlyContinue
    }
} finally {
    Remove-Item Env:\MAILCRANE_PREPUSH_HEAVY, Env:\FAKE_DIR, Env:\FAKE_HEAVY_EXIT -ErrorAction SilentlyContinue
    Remove-Item -Recurse -Force -LiteralPath $dir -ErrorAction SilentlyContinue
}
if ($failed -gt 0) { exit 1 }
Write-Host 'ok'
exit 0
