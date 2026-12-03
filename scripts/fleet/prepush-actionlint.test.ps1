<#
.SYNOPSIS
Tests prepush-actionlint.ps1 (#1201) with a fake actionlint that records its arguments and exits as told.

.DESCRIPTION
No workflow change (code, docs, a workflow fixture outside .github/workflows, a deleted workflow): nothing
runs and nothing is printed. A changed workflow without actionlint: one line saying CI checks it, exit 0.
With actionlint: it lints only the changed workflow files, from the repository root; a pass says ok, a
finding blocks the push (exit 1).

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

# The fake actionlint: writes the folder it ran in, then its arguments, one per line, then exits as told.
$fake = Join-Path $dir 'actionlint.ps1'
Set-Content -LiteralPath $fake -Encoding utf8 -Value @'
$log = Join-Path $env:FAKE_DIR 'actionlint.txt'
Set-Content -LiteralPath $log -Value (@("cwd=$((Get-Location).Path)") + $args)
exit [int]$env:FAKE_ACTIONLINT_EXIT
'@

$env:FAKE_DIR = $dir
$log = Join-Path $dir 'actionlint.txt'
$root = (git -C $PSScriptRoot rev-parse --show-toplevel).Trim()
function Invoke-Actionlint([string[]] $Files, [string] $Actionlint = $fake, [int] $Exit = 0) {
    $env:MAILCRANE_PREPUSH_ACTIONLINT = $Actionlint
    $env:FAKE_ACTIONLINT_EXIT = "$Exit"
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
    Check ($r.Out -eq "prepush: actionlint isn't on PATH, so CI's changes job checks the 1 changed workflow file(s).") "no actionlint: one line says CI checks (got '$($r.Out)')"

    $r = Invoke-Actionlint @('.github/workflows/ci.yml', 'scripts/fleet/prepush.ps1', '.github/workflows/claim.yml')
    Check ($r.Code -eq 0 -and $r.Out -match 'prepush: actionlint ok \(2 workflow file\(s\)\)') "a pass says ok (got $($r.Code)):`n$($r.Out)"
    Check ($r.Args.Count -eq 4 -and $r.Args[1] -eq '-no-color' -and $r.Args[2] -eq '.github/workflows/ci.yml' -and
        $r.Args[3] -eq '.github/workflows/claim.yml') "only the changed workflow files are linted (got '$($r.Args -join ' ')')"
    Check ($r.Args.Count -gt 0 -and (Resolve-Path ($r.Args[0] -replace '^cwd=', '')).Path -eq (Resolve-Path $root).Path) "it runs from the repository root (got '$($r.Args[0])')"

    $r = Invoke-Actionlint @('.github/workflows/ci.yml') -Exit 1
    Check ($r.Code -eq 1 -and $r.Out -match 'prepush: actionlint failed \(exit 1\)') "a finding blocks the push (got $($r.Code)):`n$($r.Out)"
} finally {
    Remove-Item Env:\MAILCRANE_PREPUSH_ACTIONLINT, Env:\FAKE_DIR, Env:\FAKE_ACTIONLINT_EXIT -ErrorAction SilentlyContinue
    Remove-Item -Recurse -Force -LiteralPath $dir -ErrorAction SilentlyContinue
}
if ($failed -gt 0) { exit 1 }
Write-Host 'ok'
exit 0
