<#
.SYNOPSIS
Tests run-fleet-tests.ps1 -CheckTimes and prepush's use of it (#2092, #2127): a shard plan over the limit fails
before the push; a fleet test with no file in test-times.d only warns, naming the file to add. Two branches that
each add a different test and its time file merge without a conflict.

.EXAMPLE
scripts/fleet/prepush-times.test.ps1
Prints "ok" and exits 0, or the failed checks and exits 1.
#>
. (Join-Path $PSScriptRoot 'git-clean-env.ps1')
$null = Clear-GitEnv   # a hook's GIT_DIR and friends would send this test's git calls to the real repository (#2392)
$runner = Join-Path $PSScriptRoot 'run-fleet-tests.ps1'
$prepush = Join-Path $PSScriptRoot 'prepush.ps1'
$dir = Join-Path ([IO.Path]::GetTempPath()) "prepush-times-test-$PID"
New-Item -ItemType Directory -Force $dir | Out-Null
$failed = 0
function Check([bool] $Ok, [string] $What) {
    if (-not $Ok) { Write-Host "FAIL: $What" -ForegroundColor Red; $script:failed++ }
}
$utf8 = New-Object Text.UTF8Encoding $false
# A fleet folder: each test file, and its time file in test-times.d when $Times names it.
function New-Fleet([string] $Name, [string[]] $Files, [hashtable] $Times) {
    $d = Join-Path $dir $Name
    New-Item -ItemType Directory -Force (Join-Path $d 'test-times.d') | Out-Null
    foreach ($f in $Files) { [IO.File]::WriteAllText((Join-Path $d $f), "exit 0`n", $utf8) }
    foreach ($k in $Times.Keys) { Set-Time (Join-Path $d 'test-times.d') $k $Times[$k] }
    return $d
}
function Set-Time([string] $TimesDir, [string] $Test, [int] $Seconds) {
    [IO.File]::WriteAllText((Join-Path $TimesDir "$Test.json"), "{ `"seconds`": $Seconds }`n", $utf8)
}
function Invoke-Check([string] $D, [string[]] $Extra = @()) {
    $out = @(& powershell -NoProfile -ExecutionPolicy Bypass -File $runner -Dir $D -CheckTimes @Extra 2>&1 | ForEach-Object { "$_" })
    return [pscustomobject]@{ Code = $LASTEXITCODE; Out = ($out -join "`n") }
}
function Invoke-Git { git -c user.name=t -c user.email=t@example.invalid @args 2>&1 | Out-Null }
$ErrorActionPreference = 'Continue'
try {
    # A test with no time file: a warning naming the file to add, planned at the median, and exit 0.
    $d = New-Fleet 'missing' @('a.test.ps1', 'new-one.test.ps1') @{ 'a.test.ps1' = 10 }
    $r = Invoke-Check $d
    Check ($r.Code -eq 0 -and $r.Out -match '(?m)^::warning title=Fleet script tests::new-one\.test\.ps1 has no usable time file, so it is planned at the median, 10 s\. Add scripts/fleet/test-times\.d/new-one\.test\.ps1\.json' -and $r.Out -match 'fleet-times: ok') "a test with no time file warns and passes (got $($r.Code)):`n$($r.Out)"
    Check ($r.Out -notmatch 'a\.test\.ps1 has no usable') 'a test that has its time file is not named'

    # The plan: two files of 400 s on one shard are over 420 s; on two shards they fit.
    $d = New-Fleet 'over' @('a.test.ps1', 'b.test.ps1') @{ 'a.test.ps1' = 400; 'b.test.ps1' = 400 }
    $r = Invoke-Check $d @('-Shards', '1')
    Check ($r.Code -eq 1 -and $r.Out -match 'shard 1 is planned at 800 s, over the 420 s limit') "a shard over the limit: exit 1 and names the shard (got $($r.Code)):`n$($r.Out)"
    $r = Invoke-Check $d @('-Shards', '2')
    Check ($r.Code -eq 0) "two shards of 400 s fit 420 s (got $($r.Code)):`n$($r.Out)"
    $r = Invoke-Check $d @('-Shards', '2', '-LimitSeconds', '300')
    Check ($r.Code -eq 1 -and $r.Out -match 'shard 1 is planned at 400 s, over the 300 s limit') 'two shards of 400 s do not fit a 300 s limit'

    # prepush.ps1 in a throwaway repository whose branch adds a fleet test with no time file.
    $repo = Join-Path $dir 'repo'
    $times = Join-Path $repo 'scripts/fleet/test-times.d'
    New-Item -ItemType Directory -Force $times | Out-Null
    $saved = $env:MAILCRANE_PREPUSH_FORCE
    $env:MAILCRANE_PREPUSH_FORCE = '1'
    # #2291: a forced run logs; keep the log out of the throwaway repo (git add -A would commit it).
    $savedLog = $env:MAILCRANE_PREPUSH_FORCE_LOG
    $env:MAILCRANE_PREPUSH_FORCE_LOG = Join-Path $dir 'force.log'
    Push-Location $repo
    try {
        Invoke-Git init -q .
        Invoke-Git checkout -q -b main
        [IO.File]::WriteAllText((Join-Path $repo 'scripts/fleet/a.test.ps1'), "exit 0`n", $utf8)
        Set-Time $times 'a.test.ps1' 5
        Invoke-Git add -A
        Invoke-Git commit -q -m init
        Invoke-Git checkout -q -b topic
        [IO.File]::WriteAllText((Join-Path $repo 'scripts/fleet/zz-new.test.ps1'), "exit 0`n", $utf8)
        Invoke-Git add -A
        Invoke-Git commit -q -m new

        $out = (& powershell -NoProfile -ExecutionPolicy Bypass -File $prepush -Base main 2>&1 | ForEach-Object { "$_" }) -join "`n"
        Check ($LASTEXITCODE -eq 0 -and $out -match 'zz-new\.test\.ps1 has no usable time file' -and $out -match 'test-times\.d/zz-new\.test\.ps1\.json' -and $out -match 'fleet-times: ok') "prepush.ps1: a new test with no time file warns, names the file to add and passes (got $LASTEXITCODE):`n$out"

        # A 700 s time file puts a shard over 420 s: prepush fails.
        Set-Time $times 'zz-new.test.ps1' 700
        $out = (& powershell -NoProfile -ExecutionPolicy Bypass -File $prepush -Base main 2>&1 | ForEach-Object { "$_" }) -join "`n"
        Check ($LASTEXITCODE -eq 1 -and $out -match 'is planned at 700 s, over the 420 s limit') "prepush.ps1: a 700 s test fails the plan (got $LASTEXITCODE):`n$out"

        Set-Time $times 'zz-new.test.ps1' 7
        $out = (& powershell -NoProfile -ExecutionPolicy Bypass -File $prepush -Base main 2>&1 | ForEach-Object { "$_" }) -join "`n"
        Check ($LASTEXITCODE -eq 0 -and $out -match 'fleet-times: ok' -and $out -notmatch 'no usable time file') "prepush.ps1: with its time file it passes, with no warning (got $LASTEXITCODE):`n$out"
        Invoke-Git add -A
        Invoke-Git commit -q -m times

        # Only a time file changes (no test): the check still runs, and a 700 s one fails.
        Invoke-Git checkout -q -b json main
        Set-Time $times 'a.test.ps1' 6
        Invoke-Git add -A
        Invoke-Git commit -q -m json
        $out = (& powershell -NoProfile -ExecutionPolicy Bypass -File $prepush -Base main 2>&1 | ForEach-Object { "$_" }) -join "`n"
        Check ($LASTEXITCODE -eq 0 -and $out -match 'fleet-times: ok') "prepush.ps1: a time-file-only change runs the check and passes (got $LASTEXITCODE):`n$out"
        Set-Time $times 'a.test.ps1' 700
        Invoke-Git add -A
        Invoke-Git commit -q -m slow
        $out = (& powershell -NoProfile -ExecutionPolicy Bypass -File $prepush -Base main 2>&1 | ForEach-Object { "$_" }) -join "`n"
        Check ($LASTEXITCODE -eq 1 -and $out -match 'over the 420 s limit') "prepush.ps1: a time-file-only change over the limit fails (got $LASTEXITCODE):`n$out"

        # Two branches, each adding a different test and its time file, merge with no conflict (#2127).
        Invoke-Git checkout -q -b one main
        [IO.File]::WriteAllText((Join-Path $repo 'scripts/fleet/one.test.ps1'), "exit 0`n", $utf8)
        Set-Time $times 'one.test.ps1' 3
        Invoke-Git add -A
        Invoke-Git commit -q -m one
        Invoke-Git checkout -q -b two main
        [IO.File]::WriteAllText((Join-Path $repo 'scripts/fleet/two.test.ps1'), "exit 0`n", $utf8)
        Set-Time $times 'two.test.ps1' 4
        Invoke-Git add -A
        Invoke-Git commit -q -m two
        $merge = (git -c user.name=t -c user.email=t@example.invalid merge --no-edit one 2>&1 | ForEach-Object { "$_" }) -join "`n"
        $mergeCode = $LASTEXITCODE
        Check ($mergeCode -eq 0 -and (Test-Path -LiteralPath (Join-Path $times 'one.test.ps1.json')) -and (Test-Path -LiteralPath (Join-Path $times 'two.test.ps1.json'))) "two branches that add different time files merge cleanly (exit $mergeCode):`n$merge"
        if ($mergeCode -ne 0) { Invoke-Git merge --abort }

        # The POSIX twin, with Git's own sh when there is one: no time file warns and passes; 700 s fails.
        Invoke-Git checkout -q -f topic
        $sh = Join-Path (Split-Path (Split-Path (Get-Command git).Source -Parent) -Parent) 'bin\sh.exe'
        if (Test-Path -LiteralPath $sh) {
            $shScript = (Join-Path $PSScriptRoot 'prepush.sh') -replace '\\', '/'
            Remove-Item -LiteralPath (Join-Path $times 'zz-new.test.ps1.json')
            $out = (& $sh $shScript main 2>&1 | ForEach-Object { "$_" }) -join "`n"
            Check ($LASTEXITCODE -eq 0 -and $out -match 'test-times\.d/zz-new\.test\.ps1\.json' -and $out -match 'fleet-times: ok') "prepush.sh: no time file warns and passes (got $LASTEXITCODE):`n$out"
            Set-Time $times 'zz-new.test.ps1' 700
            $out = (& $sh $shScript main 2>&1 | ForEach-Object { "$_" }) -join "`n"
            Check ($LASTEXITCODE -eq 1 -and $out -match 'over the 420 s limit') "prepush.sh: a 700 s test fails the plan (got $LASTEXITCODE):`n$out"
        } else {
            Write-Host "skip: no sh.exe next to git ($sh), so prepush.sh isn't run"
        }
    } finally {
        Pop-Location
        if ($null -eq $savedLog) { Remove-Item Env:MAILCRANE_PREPUSH_FORCE_LOG -ErrorAction SilentlyContinue } else { $env:MAILCRANE_PREPUSH_FORCE_LOG = $savedLog }
        if ($null -eq $saved) { Remove-Item Env:MAILCRANE_PREPUSH_FORCE -ErrorAction SilentlyContinue } else { $env:MAILCRANE_PREPUSH_FORCE = $saved }
    }
} finally {
    Remove-Item -Recurse -Force -LiteralPath $dir -ErrorAction SilentlyContinue
}
if ($failed -gt 0) { Write-Host "$failed check(s) failed"; exit 1 }
Write-Host 'ok'
exit 0
