<#
.SYNOPSIS
Tests that prepush.ps1 judges its checks by exit codes, not by what they print to stderr (#1585): under Windows
PowerShell 5.1 a caller that merges stderr (`2>&1`) turns a native command's stderr line into an error, and the
script's `$ErrorActionPreference = 'Stop'` then failed a push whose checks all passed.

.DESCRIPTION
A throwaway repository with a changed Cargo.lock; cargo (fmt) and heavy.ps1 are fakes that print "Checking
mailcrane-store" on stderr and exit as told. prepush.ps1 is called in-process from a powershell.exe with
`2>&1` on the call. Exit 0 from the fakes must give exit 0 and no NativeCommandError; exit 1 from clippy or from
cargo fmt must still fail the push (exit 1).

.EXAMPLE
scripts/fleet/prepush-stderr.test.ps1
Prints "ok" and exits 0, or the failed checks and exits 1.
#>
. (Join-Path $PSScriptRoot 'git-clean-env.ps1')
$null = Clear-GitEnv
$script = Join-Path $PSScriptRoot 'prepush.ps1'
$dir = Join-Path ([IO.Path]::GetTempPath()) "prepush-stderr-test-$PID"
New-Item -ItemType Directory -Force $dir | Out-Null
$failed = 0
function Check([bool] $Ok, [string] $What) {
    if (-not $Ok) { Write-Host "FAIL: $What" -ForegroundColor Red; $script:failed++ }
}

$repo = Join-Path $dir 'repo'
$fakes = Join-Path $dir 'fakes'
New-Item -ItemType Directory -Force $repo, $fakes | Out-Null
$saved = @{}
foreach ($n in 'MAILCRANE_PREPUSH_FORCE', 'MAILCRANE_PREPUSH_HEAVY', 'MAILCRANE_PREPUSH_SKIP_CLIPPY', 'FAKE_CARGO_EXIT', 'FAKE_HEAVY_EXIT', 'PATH') {
    $saved[$n] = [Environment]::GetEnvironmentVariable($n)
}
$env:MAILCRANE_PREPUSH_FORCE = '1'
Remove-Item Env:MAILCRANE_PREPUSH_SKIP_CLIPPY -ErrorAction SilentlyContinue
# The fakes print on stderr, as cargo's "Checking ..." lines do.
Set-Content -LiteralPath (Join-Path $fakes 'cargo.cmd') -Encoding ascii -Value "@echo Checking mailcrane-store 1>&2`r`n@exit /b %FAKE_CARGO_EXIT%"
Set-Content -LiteralPath (Join-Path $fakes 'heavy.ps1') -Encoding ascii -Value "[Console]::Error.WriteLine('Checking mailcrane-store')`r`nexit [int]`$env:FAKE_HEAVY_EXIT"
$env:MAILCRANE_PREPUSH_HEAVY = Join-Path $fakes 'heavy.ps1'

function Invoke-Prepush([string] $Sha, [int] $CargoExit, [int] $HeavyExit) {
    $env:FAKE_CARGO_EXIT = "$CargoExit"
    $env:FAKE_HEAVY_EXIT = "$HeavyExit"
    # In-process with 2>&1 on the call, under Stop: what a harness that captures stderr does.
    $cmd = "`$ErrorActionPreference = 'Stop'; `$o = (& '$script' -Base '$Sha' 2>&1 | ForEach-Object { `"`$_`" }) -join [char]10; `$code = `$LASTEXITCODE; `$o; exit `$code"
    $out = (& powershell -NoProfile -ExecutionPolicy Bypass -Command $cmd) -join "`n"
    [pscustomobject]@{ Code = $LASTEXITCODE; Out = $out }
}

Push-Location $repo
try {
    git init -q . 2>&1 | Out-Null
    Set-Content -LiteralPath (Join-Path $repo 'README.md') -Value 'x' -Encoding ascii
    git add README.md 2>&1 | Out-Null
    git -c user.name=t -c user.email=t@example.invalid commit -q -m init 2>&1 | Out-Null
    $sha = (git rev-parse HEAD).Trim()
    # A git that warns on stderr (CRLF in a file the repo wants as LF), exit 0: under Stop on 5.1 that line throws
    # even with 2>$null (review, #1585). The fakes can't make git do it, so the repo does.
    Set-Content -LiteralPath (Join-Path $repo '.gitattributes') -Value '* text eol=lf' -Encoding ascii
    [IO.File]::WriteAllText((Join-Path $repo 'f.txt'), "a`n")
    git add .gitattributes f.txt 2>&1 | Out-Null
    git -c user.name=t -c user.email=t@example.invalid commit -q -m attrs 2>&1 | Out-Null
    $sha = (git rev-parse HEAD).Trim()
    [IO.File]::WriteAllText((Join-Path $repo 'f.txt'), "a`r`nb`r`n")
    $warn = (cmd /c "git diff --name-only HEAD 2>&1") -join ' '
    Check ($warn -match 'CRLF will be replaced') "precondition: git warns about CRLF on stderr (got '$warn')"
    New-Item -ItemType Directory -Force (Join-Path $repo 'core') | Out-Null
    Set-Content -LiteralPath (Join-Path $repo 'core/Cargo.lock') -Value '# lock' -Encoding ascii
    $env:PATH = "$fakes;$($saved['PATH'])"

    $r = Invoke-Prepush $sha 0 0
    Check ($r.Code -eq 0) "checks that pass and print on stderr: exit 0 (got $($r.Code)):`n$($r.Out)"
    Check ($r.Out -notmatch 'NativeCommandError') "no NativeCommandError in the output:`n$($r.Out)"
    Check ($r.Out -match 'prepush: cargo fmt ok' -and $r.Out -match 'prepush: clippy ok') "both checks ran and passed:`n$($r.Out)"

    # prepush-clippy.ps1 on its own, under Stop, with its stderr merged by the caller.
    foreach ($heavyExit in 0, 1) {
        $env:FAKE_HEAVY_EXIT = "$heavyExit"
        $clippy = Join-Path $PSScriptRoot 'prepush-clippy.ps1'
        $cmd = "`$ErrorActionPreference = 'Stop'; `$o = (& '$clippy' -Files core/Cargo.lock 2>&1 | ForEach-Object { `"`$_`" }) -join [char]10; `$code = `$LASTEXITCODE; `$o; exit `$code"
        $out = (& powershell -NoProfile -ExecutionPolicy Bypass -Command $cmd) -join "`n"
        $code = $LASTEXITCODE
        Check ($code -eq $heavyExit -and $out -notmatch 'NativeCommandError') "prepush-clippy.ps1 under Stop with 2>&1, heavy exit $heavyExit gives exit $heavyExit (got $code):`n$out"
    }

    $r = Invoke-Prepush $sha 0 1
    Check ($r.Code -eq 1 -and $r.Out -match 'clippy failed') "clippy exiting 1 still fails the push (got $($r.Code)):`n$($r.Out)"

    $r = Invoke-Prepush $sha 1 0
    Check ($r.Code -eq 1 -and $r.Out -match 'cargo fmt failed') "cargo fmt exiting 1 still fails the push (got $($r.Code)):`n$($r.Out)"
} finally {
    Pop-Location
    foreach ($n in $saved.Keys) { [Environment]::SetEnvironmentVariable($n, $saved[$n]) }
    Remove-Item -Recurse -Force -LiteralPath $dir -ErrorAction SilentlyContinue
}
if ($failed -gt 0) { exit 1 }
Write-Host 'ok'
exit 0
