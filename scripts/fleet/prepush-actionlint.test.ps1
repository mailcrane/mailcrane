<#
.SYNOPSIS
Tests prepush-actionlint.ps1 (#1201) with a fake actionlint that records its arguments and exits as told.

.DESCRIPTION
No workflow change (code, docs, a workflow fixture outside .github/workflows, a deleted workflow): nothing
runs and nothing is printed. A changed workflow without actionlint: one line saying CI checks it, exit 0.
With actionlint: a changed workflow, action or .github/actionlint.yaml lints every workflow file (no file
arguments), from the repository root; a pass says ok, a finding blocks the push (exit 1) only from CI's
version of actionlint, and from another version it's a warning. shellcheck is passed to actionlint only
at CI's version; otherwise, or without one, shellcheck is turned off.

.EXAMPLE
scripts/fleet/prepush-actionlint.test.ps1
Prints "ok" and exits 0, or the failed checks and exits 1.
#>
$script = Join-Path $PSScriptRoot 'prepush-actionlint.ps1'
$dir = Join-Path ([IO.Path]::GetTempPath()) "prepush-actionlint-test-$PID"
New-Item -ItemType Directory -Force $dir | Out-Null
$failed = 0
function Check([bool] $Ok, [string] $What) {
    if (-not $Ok) { Write-Host "FAIL: $What" -ForegroundColor Red; $script:failed++ }
}

$root = (git -C $PSScriptRoot rev-parse --show-toplevel).Trim()
$ciYml = [IO.File]::ReadAllText((Join-Path $root '.github/workflows/ci.yml'))
$ciActionlint = [regex]::Match($ciYml, '(?m)^\s+ACTIONLINT_VERSION: "([^"]+)"').Groups[1].Value
$ciShellcheck = [regex]::Match($ciYml, '(?m)^\s+SHELLCHECK_VERSION: "([^"]+)"').Groups[1].Value
Check ($ciActionlint -match '^\d+\.\d+\.\d+$' -and $ciShellcheck -match '^\d+\.\d+\.\d+$') "ci.yml pins both versions (got '$ciActionlint', '$ciShellcheck')"

# The fake actionlint: answers -version, else writes the folder it ran in, then its arguments, one per line,
# then exits as told.
$fake = Join-Path $dir 'actionlint.ps1'
Set-Content -LiteralPath $fake -Encoding utf8 -Value @'
if ($args[0] -eq '-version') { Write-Output $env:FAKE_ACTIONLINT_VERSION; Write-Output 'installed by building from source'; exit 0 }
$log = Join-Path $env:FAKE_DIR 'actionlint.txt'
Set-Content -LiteralPath $log -Value (@("cwd=$((Get-Location).Path)") + $args)
exit [int]$env:FAKE_ACTIONLINT_EXIT
'@
# The fake shellcheck only answers --version, as shellcheck does.
$fakeShellcheck = Join-Path $dir 'shellcheck.ps1'
Set-Content -LiteralPath $fakeShellcheck -Encoding utf8 -Value @'
Write-Output 'ShellCheck - shell script analysis tool'
Write-Output "version: $env:FAKE_SHELLCHECK_VERSION"
'@

$env:FAKE_DIR = $dir
$log = Join-Path $dir 'actionlint.txt'
function Invoke-Actionlint([string[]] $Files, [string] $Actionlint = $fake, [int] $Exit = 0,
    [string] $Version = $ciActionlint, [string] $Shellcheck = 'none', [string] $ShellcheckVersion = $ciShellcheck) {
    $env:MAILCRANE_PREPUSH_ACTIONLINT = $Actionlint
    $env:MAILCRANE_PREPUSH_SHELLCHECK = $Shellcheck
    $env:FAKE_ACTIONLINT_EXIT = "$Exit"
    $env:FAKE_ACTIONLINT_VERSION = $Version
    $env:FAKE_SHELLCHECK_VERSION = $ShellcheckVersion
    Remove-Item -LiteralPath $log -ErrorAction SilentlyContinue
    $out = (& powershell -NoProfile -ExecutionPolicy Bypass -File $script -Files ($Files -join ',')) -join "`n"
    $code = $LASTEXITCODE
    $ranWith = if (Test-Path $log) { @(Get-Content $log) } else { @() }
    [pscustomobject]@{ Code = $code; Out = $out; Args = $ranWith }
}

try {
    $r = Invoke-Actionlint @('core/crates/mailcrane-pgp/src/lib.rs', 'docs/fleet.md', '.github/zizmor.yml',
        'scripts/fleet/fixtures/actionlint/to-lower.yml', '.github/workflows/no-such-workflow.yml')
    Check ($r.Code -eq 0 -and $r.Args.Count -eq 0 -and $r.Out -eq '') "no workflow change: no actionlint, no output (got $($r.Code), '$($r.Out)')"

    $r = Invoke-Actionlint @('.github/workflows/ci.yml', 'docs/fleet.md') -Actionlint 'none'
    Check ($r.Code -eq 0 -and $r.Args.Count -eq 0) "no actionlint: the push goes on (got $($r.Code))"
    Check ($r.Out -eq "prepush: actionlint isn't on PATH, so CI's actionlint job checks the workflow files (1 changed file(s)).") "no actionlint: one line says CI checks (got '$($r.Out)')"

    $r = Invoke-Actionlint @('.github/workflows/ci.yml', 'scripts/fleet/prepush.ps1', '.github/workflows/claim.yml')
    Check ($r.Code -eq 0 -and $r.Out -match 'prepush: actionlint ok \(every workflow file\)') "a pass says ok (got $($r.Code)):`n$($r.Out)"
    Check ($r.Args.Count -eq 3 -and $r.Args[1] -eq '-no-color' -and $r.Args[2] -eq '-shellcheck=') "every workflow file is linted, with no file arguments and no shellcheck without one (got '$($r.Args -join ' ')')"
    Check ($r.Args.Count -gt 0 -and (Resolve-Path ($r.Args[0] -replace '^cwd=', '')).Path -eq (Resolve-Path $root).Path) "it runs from the repository root (got '$($r.Args[0])')"

    foreach ($f in '.github/actionlint.yaml', '.github/actions/android-setup/action.yml') {
        $r = Invoke-Actionlint @($f)
        Check ($r.Code -eq 0 -and $r.Args.Count -eq 3) "a change to $f lints the workflows too (got $($r.Code), '$($r.Args -join ' ')')"
    }

    $r = Invoke-Actionlint @('.github/workflows/ci.yml') -Exit 1
    Check ($r.Code -eq 1 -and $r.Out -match 'prepush: actionlint failed \(exit 1\)') "a finding from CI's actionlint blocks the push (got $($r.Code)):`n$($r.Out)"

    $r = Invoke-Actionlint @('.github/workflows/ci.yml') -Exit 1 -Version '9.9.9'
    Check ($r.Code -eq 0 -and $r.Out -match "prepush: warning: actionlint 9\.9\.9 isn't CI's $([regex]::Escape($ciActionlint))") "a finding from another actionlint is a warning, and the push goes on (got $($r.Code)):`n$($r.Out)"

    $r = Invoke-Actionlint @('.github/workflows/ci.yml') -Exit 3 -Version '9.9.9'
    Check ($r.Code -eq 1 -and $r.Out -match 'prepush: actionlint failed \(exit 3\)') "a fatal error (exit 3) blocks the push from any version (got $($r.Code)):`n$($r.Out)"

    $r = Invoke-Actionlint @('.github/workflows/ci.yml') -Shellcheck $fakeShellcheck
    Check ($r.Args.Count -eq 3 -and $r.Args[2] -eq "-shellcheck=$fakeShellcheck") "CI's shellcheck version is passed to actionlint (got '$($r.Args -join ' ')')"

    $r = Invoke-Actionlint @('.github/workflows/ci.yml') -Shellcheck $fakeShellcheck -ShellcheckVersion '0.1.0'
    Check ($r.Args.Count -eq 3 -and $r.Args[2] -eq '-shellcheck=') "another shellcheck is turned off (got '$($r.Args -join ' ')')"
    Check ($r.Out -match "prepush: shellcheck 0\.1\.0 isn't CI's") "it says why shellcheck is off (got '$($r.Out)')"

    # #1289: no merge base with -Base (and no -Files): fail closed with exit 2, never 0 on an empty file list.
    $out = (& powershell -NoProfile -ExecutionPolicy Bypass -File $script -Base origin/no-such-branch-1289) -join "`n"
    Check ($LASTEXITCODE -eq 2 -and $out -match 'prepush: no merge base with origin/no-such-branch-1289; fetch it \(git fetch origin main\) and run again') "no merge base: exit 2 with the fetch message (got $LASTEXITCODE):`n$out"
} finally {
    Remove-Item Env:\MAILCRANE_PREPUSH_ACTIONLINT, Env:\MAILCRANE_PREPUSH_SHELLCHECK, Env:\FAKE_DIR, Env:\FAKE_ACTIONLINT_EXIT,
        Env:\FAKE_ACTIONLINT_VERSION, Env:\FAKE_SHELLCHECK_VERSION -ErrorAction SilentlyContinue
    Remove-Item -Recurse -Force -LiteralPath $dir -ErrorAction SilentlyContinue
}
if ($failed -gt 0) { exit 1 }
Write-Host 'ok'
exit 0
