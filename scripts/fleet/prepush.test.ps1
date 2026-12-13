<#
.SYNOPSIS
Tests prepush.ps1's handling of a missing merge base and its error exits (#1289), in a throwaway repository.

.DESCRIPTION
With no merge base for -Base (a shallow clone, a stale or missing origin/main) `git diff Base...HEAD` fails and
the file list used to come out empty, so the push passed with nothing checked. It now exits 2 with a message.
No Kotlin or Rust change, with a base that exists: exit 0. The script can't use Write-Error before an exit
(under Stop the exit never runs), so none is left in it.

.EXAMPLE
scripts/fleet/prepush.test.ps1
Prints "ok" and exits 0, or the failed checks and exits 1.
#>
$script = Join-Path $PSScriptRoot 'prepush.ps1'
$dir = Join-Path ([IO.Path]::GetTempPath()) "prepush-test-$PID"
New-Item -ItemType Directory -Force $dir | Out-Null
$failed = 0
function Check([bool] $Ok, [string] $What) {
    if (-not $Ok) { Write-Host "FAIL: $What" -ForegroundColor Red; $script:failed++ }
}

$repo = Join-Path $dir 'repo'
New-Item -ItemType Directory -Force $repo | Out-Null
$savedForce = $env:MAILCRANE_PREPUSH_FORCE
$env:MAILCRANE_PREPUSH_FORCE = '1'   # skips prepush-queue.ps1's call to gh
Push-Location $repo
try {
    git init -q . 2>&1 | Out-Null
    Set-Content -LiteralPath (Join-Path $repo 'README.md') -Value 'x' -Encoding ascii
    git add README.md 2>&1 | Out-Null
    git -c user.name=t -c user.email=t@example.invalid commit -q -m init 2>&1 | Out-Null

    $out = (& powershell -NoProfile -ExecutionPolicy Bypass -File $script -Base origin/main) -join "`n"
    Check ($LASTEXITCODE -eq 2 -and $out -match 'prepush: no merge base with origin/main; fetch it \(git fetch origin main\) and run again') "no origin/main: exit 2 with the fetch message, never 0 (got $LASTEXITCODE):`n$out"

    $out = (& powershell -NoProfile -ExecutionPolicy Bypass -File $script -Base 'origin/with space') -join "`n"
    Check ($LASTEXITCODE -eq 2 -and $out -match 'no merge base with origin/with space;') "a base with spaces is reported whole (got $LASTEXITCODE):`n$out"

    $sha = (git rev-parse HEAD).Trim()
    $out = (& powershell -NoProfile -ExecutionPolicy Bypass -File $script -Base $sha) -join "`n"
    Check ($LASTEXITCODE -eq 0 -and $out -match 'prepush: no Kotlin or Rust changes against') "a base given as a SHA that exists: no changes, exit 0 (got $LASTEXITCODE):`n$out"

    # The POSIX twin, prepush.sh, has the same gap (#1289): run with Git's own sh, skipped when there is none.
    $sh = Join-Path (Split-Path (Split-Path (Get-Command git).Source -Parent) -Parent) 'bin\sh.exe'
    if (Test-Path -LiteralPath $sh) {
        $shScript = (Join-Path $PSScriptRoot 'prepush.sh') -replace '\\', '/'
        $out = (& $sh $shScript origin/main 2>&1 | ForEach-Object { "$_" }) -join "`n"
        Check ($LASTEXITCODE -eq 2 -and $out -match 'prepush: no merge base with origin/main; fetch it \(git fetch origin main\) and run again') "prepush.sh, no origin/main: exit 2 with the fetch message, never 0 (got $LASTEXITCODE):`n$out"
        $out = (& $sh $shScript $sha 2>&1 | ForEach-Object { "$_" }) -join "`n"
        Check ($LASTEXITCODE -eq 0 -and $out -match 'no Kotlin or Rust changes') "prepush.sh, a base that exists: exit 0 (got $LASTEXITCODE):`n$out"
    } else {
        Write-Host "skip: no sh.exe next to git ($sh), so prepush.sh isn't run"
    }} finally {
    Pop-Location
    if ($null -eq $savedForce) { Remove-Item Env:MAILCRANE_PREPUSH_FORCE -ErrorAction SilentlyContinue } else { $env:MAILCRANE_PREPUSH_FORCE = $savedForce }
    Remove-Item -Recurse -Force -LiteralPath $dir -ErrorAction SilentlyContinue
}

# Under $ErrorActionPreference = 'Stop', Write-Error throws before the `exit` after it runs (#1289).
$src = Get-Content -Raw -LiteralPath $script
Check ($src -notmatch '(?m)^\s*Write-Error') 'prepush.ps1 has no Write-Error: under Stop the exit after it never runs'

if ($failed -gt 0) { exit 1 }
Write-Host 'ok'
exit 0