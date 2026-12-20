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
. (Join-Path $PSScriptRoot 'git-clean-env.ps1')
$null = Clear-GitEnv   # a hook's GIT_DIR and friends would send this test's git calls to the real repository (#2392)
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
    # Git for Windows keeps git.exe in cmd\ or mingw64\bin and sh.exe in bin\: walk up from git.exe to the folder that has bin\sh.exe.
    $gitRoot = Split-Path (Get-Command git).Source -Parent
    while ($gitRoot -and -not (Test-Path -LiteralPath (Join-Path $gitRoot 'bin\sh.exe'))) { $gitRoot = Split-Path $gitRoot -Parent }
    $sh = if ($gitRoot) { Join-Path $gitRoot 'bin\sh.exe' } else { '' }
    if ($sh -and (Test-Path -LiteralPath $sh)) {
        $shScript = (Join-Path $PSScriptRoot 'prepush.sh') -replace '\\', '/'
        $out = (& $sh $shScript origin/main 2>&1 | ForEach-Object { "$_" }) -join "`n"
        Check ($LASTEXITCODE -eq 2 -and $out -match 'prepush: no merge base with origin/main; fetch it \(git fetch origin main\) and run again') "prepush.sh, no origin/main: exit 2 with the fetch message, never 0 (got $LASTEXITCODE):`n$out"
        $out = (& $sh $shScript $sha 2>&1 | ForEach-Object { "$_" }) -join "`n"
        Check ($LASTEXITCODE -eq 0 -and $out -match 'no Kotlin or Rust changes') "prepush.sh, a base that exists: exit 0 (got $LASTEXITCODE):`n$out"
        # Review of #2474: with no powershell.exe (only pwsh, or none) a changed fleet script is a notice, never a refusal.
        $repo2 = Join-Path $dir 'repo2'
        New-Item -ItemType Directory -Force (Join-Path $repo2 'scripts/fleet') | Out-Null
        Push-Location $repo2
        try {
            git init -q . 2>&1 | Out-Null
            Set-Content -LiteralPath (Join-Path $repo2 'README.md') -Value 'x' -Encoding ascii
            git add README.md 2>&1 | Out-Null
            git -c user.name=t -c user.email=t@example.invalid commit -q -m init 2>&1 | Out-Null
            $base2 = (git rev-parse HEAD).Trim()
            Set-Content -LiteralPath (Join-Path $repo2 'scripts/fleet/foo.ps1') -Value '# x' -Encoding ascii
            git add scripts/fleet/foo.ps1 2>&1 | Out-Null
            git -c user.name=t -c user.email=t@example.invalid commit -q -m foo 2>&1 | Out-Null
            # A pwsh that fails stands for the Linux or macOS runner, which can't run run-fleet-tests.ps1.
            $fakeBin = Join-Path $dir 'fakebin'
            New-Item -ItemType Directory -Force $fakeBin | Out-Null
            [IO.File]::WriteAllText((Join-Path $fakeBin 'pwsh'), "#!/bin/sh`necho 'fake pwsh: Windows only' >&2`nexit 1`n", (New-Object Text.UTF8Encoding $false))
            $savedPath = $env:PATH
            $env:PATH = (@($fakeBin) + @(@('usr\bin', 'bin', 'mingw64\bin', 'cmd') | ForEach-Object { Join-Path $gitRoot $_ })) -join ';'
            try { $out = (& $sh $shScript $base2 2>&1 | ForEach-Object { "$_" }) -join "`n"; $code = $LASTEXITCODE } finally { $env:PATH = $savedPath }
            Check ($code -eq 0 -and $out -match 'no powershell\.exe on PATH' -and $out -notmatch 'a fleet test failed') "prepush.sh, a changed fleet script and no powershell.exe: a notice and exit 0, not a refusal (got $code):`n$out"
        } finally { Pop-Location }
    } else {
        Write-Host "skip: no sh.exe next to git ($sh), so prepush.sh isn't run"
    }

    # #2130: a Rust change while heavy.ps1 is busy fails the push in prepush.ps1 and prepush.sh (the git hook) alike,
    # unless MAILCRANE_PREPUSH_SKIP_CLIPPY=1. cargo (fmt) and heavy.ps1 are fakes that pass and report busy.
    $fakes = Join-Path $dir 'fakes'
    $psBin = Join-Path $fakes 'ps'
    $shBin = Join-Path $fakes 'sh'
    New-Item -ItemType Directory -Force $psBin, $shBin | Out-Null
    Set-Content -LiteralPath (Join-Path $psBin 'cargo.cmd') -Encoding ascii -Value '@exit /b 0'
    [IO.File]::WriteAllText((Join-Path $shBin 'cargo'), "#!/bin/sh`nexit 0`n")
    Set-Content -LiteralPath (Join-Path $fakes 'heavy.ps1') -Encoding ascii -Value 'exit 3'
    Set-Content -LiteralPath (Join-Path $fakes 'gh.ps1') -Encoding ascii -Value 'exit 0'
    # prepush.sh runs the repository's own prepush-clippy.ps1, so the throwaway repository gets a copy.
    New-Item -ItemType Directory -Force (Join-Path $repo 'scripts/fleet'), (Join-Path $repo 'core') | Out-Null
    Copy-Item -LiteralPath (Join-Path $PSScriptRoot 'prepush-clippy.ps1') -Destination (Join-Path $repo 'scripts/fleet')
    # prepush-clippy.ps1 dot-sources gh-call.ps1 (Enter-GhUtf8, #2605): without it the copy fails to load.
    Copy-Item -LiteralPath (Join-Path $PSScriptRoot 'gh-call.ps1') -Destination (Join-Path $repo 'scripts/fleet')
    # A copied script that can't load its dependencies must fail the test, not pass on an exit code alone.
    function Test-NoLoadError([string] $Out, [string] $What) {
        Check ($Out -notmatch "(?i)is not recognized as the name of a cmdlet|CommandNotFoundException|Enter-GhUtf8|Cannot find path|cannot be loaded|ParserError") "$What loaded its dependencies (got):`n$Out"
    }
    Set-Content -LiteralPath (Join-Path $repo 'core/Cargo.lock') -Value '# lock' -Encoding ascii
    $savedPath = $env:PATH
    $env:MAILCRANE_PREPUSH_HEAVY = Join-Path $fakes 'heavy.ps1'
    $env:PREPUSH_GH = Join-Path $fakes 'gh.ps1'
    try {
        foreach ($value in $null, '1') {
            if ($null -eq $value) { Remove-Item Env:MAILCRANE_PREPUSH_SKIP_CLIPPY -ErrorAction SilentlyContinue } else { $env:MAILCRANE_PREPUSH_SKIP_CLIPPY = $value }
            $env:PATH = "$psBin;$savedPath"
            $out = (& powershell -NoProfile -ExecutionPolicy Bypass -File $script -Base $sha) -join "`n"
            $code = $LASTEXITCODE
            Test-NoLoadError $out 'prepush run 1'
            if ($null -eq $value) {
                Check ($code -eq 1 -and $out -match 'run it again when the slot is free' -and $out -match 'MAILCRANE_PREPUSH_SKIP_CLIPPY=1') "prepush.ps1, heavy.ps1 busy: the push fails (got $code):`n$out"
            } else {
                Check ($code -eq 0 -and $out -match 'prepush:clippy-skipped [0-9a-f]{40}') "prepush.ps1, heavy.ps1 busy with MAILCRANE_PREPUSH_SKIP_CLIPPY=1: the push goes on, the marker printed (got $code):`n$out"
            }
            if (Test-Path -LiteralPath $sh) {
                $env:PATH = "$shBin;$savedPath"
                $out = (& $sh $shScript $sha 2>&1 | ForEach-Object { "$_" }) -join "`n"
                $code = $LASTEXITCODE
                Test-NoLoadError $out 'prepush run 2'
                if ($null -eq $value) {
                    Check ($code -eq 1 -and $out -match 'run it again when the slot is free') "prepush.sh, heavy.ps1 busy: the push fails (got $code):`n$out"
                } else {
                    Check ($code -eq 0 -and $out -match 'prepush:clippy-skipped [0-9a-f]{40}') "prepush.sh, heavy.ps1 busy with MAILCRANE_PREPUSH_SKIP_CLIPPY=1: the push goes on (got $code):`n$out"
                    # As the hook, even with the queued-run check forced off, the pushed refs reach prepush-clippy.ps1:
                    # the pushed branch at HEAD is marked, another pushed commit isn't (review, #2132).
                    $headSha = (git rev-parse HEAD).Trim()
                    $otherSha = 'c' * 40
                    $zero = '0' * 40
                    $env:MAILCRANE_PREPUSH_HOOK = '1'
                    $out = ("refs/heads/x $headSha refs/heads/feature $zero`nrefs/heads/y $otherSha refs/heads/other $zero" | & $sh $shScript $sha 2>&1 | ForEach-Object { "$_" }) -join "`n"
                    $code = $LASTEXITCODE
                    Test-NoLoadError $out 'prepush run 3'
                    Remove-Item Env:MAILCRANE_PREPUSH_HOOK
                    Check ($code -eq 0 -and $out.Contains("<!-- prepush:clippy-skipped $headSha -->") -and $out -notmatch "^<!-- prepush:clippy-skipped $otherSha -->" -and $out -match "(?m)^<!-- prepush:clippy-skipped $headSha -->") "prepush.sh as the hook marks the pushed branch at HEAD only (got $code):`n$out"
                    # A hook from before #1146 sends refs without MAILCRANE_PREPUSH_HOOK; they're still read (a 2 s
                    # timeout), so a tag-only push marks nothing instead of falling back to HEAD.
                    $out = ("refs/tags/t $headSha refs/tags/t $zero" | & $sh $shScript $sha 2>&1 | ForEach-Object { "$_" }) -join "`n"
                    $code = $LASTEXITCODE
                    Test-NoLoadError $out 'prepush run 4'
                    Check ($code -eq 0 -and $out -match 'nothing is marked' -and $out -notmatch '(?m)^<!-- prepush:clippy-skipped') "prepush.sh with refs on stdin but no MAILCRANE_PREPUSH_HOOK, a tag only: nothing marked (got $code):`n$out"
                }
            }
        }
    } finally {
        $env:PATH = $savedPath
        Remove-Item Env:MAILCRANE_PREPUSH_HEAVY, Env:PREPUSH_GH, Env:MAILCRANE_PREPUSH_SKIP_CLIPPY -ErrorAction SilentlyContinue
    }
} finally {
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