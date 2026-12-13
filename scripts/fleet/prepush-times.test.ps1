<#
.SYNOPSIS
Tests run-fleet-tests.ps1 -CheckTimes and prepush's use of it (#2092): a new fleet test with no entry in
test-times.json, or a shard plan over the limit, fails before the push, with the lines to add.

.EXAMPLE
scripts/fleet/prepush-times.test.ps1
Prints "ok" and exits 0, or the failed checks and exits 1.
#>
$runner = Join-Path $PSScriptRoot 'run-fleet-tests.ps1'
$prepush = Join-Path $PSScriptRoot 'prepush.ps1'
$dir = Join-Path ([IO.Path]::GetTempPath()) "prepush-times-test-$PID"
New-Item -ItemType Directory -Force $dir | Out-Null
$failed = 0
function Check([bool] $Ok, [string] $What) {
    if (-not $Ok) { Write-Host "FAIL: $What" -ForegroundColor Red; $script:failed++ }
}
$utf8 = New-Object Text.UTF8Encoding $false
function New-Fleet([string] $Name, [string[]] $Files, [string] $Times) {
    $d = Join-Path $dir $Name
    New-Item -ItemType Directory -Force $d | Out-Null
    foreach ($f in $Files) { [IO.File]::WriteAllText((Join-Path $d $f), "exit 0`n", $utf8) }
    [IO.File]::WriteAllText((Join-Path $d 'test-times.json'), $Times, $utf8)
    return $d
}
function Invoke-Check([string] $D, [string[]] $Extra = @()) {
    $out = @(& powershell -NoProfile -ExecutionPolicy Bypass -File $runner -Dir $D -CheckTimes @Extra 2>&1 | ForEach-Object { "$_" })
    return [pscustomobject]@{ Code = $LASTEXITCODE; Out = ($out -join "`n") }
}
$ErrorActionPreference = 'Continue'
try {
    $d = New-Fleet 'missing' @('a.test.ps1', 'new-one.test.ps1') '{ "a.test.ps1": 10 }'
    $r = Invoke-Check $d
    Check ($r.Code -eq 1 -and $r.Out -match 'new-one\.test\.ps1 has no entry' -and $r.Out -match '(?m)^  "new-one\.test\.ps1": <seconds>,$') "a file with no entry: exit 1 and the line to add (got $($r.Code)):`n$($r.Out)"
    Check ($r.Out -notmatch 'a\.test\.ps1 has no entry') 'a file that has its entry is not listed'

    # The plan: two files of 400 s on one shard are over 600 s; on two shards they fit.
    $d = New-Fleet 'over' @('a.test.ps1', 'b.test.ps1') '{ "a.test.ps1": 400, "b.test.ps1": 400 }'
    $r = Invoke-Check $d @('-Shards', '1')
    Check ($r.Code -eq 1 -and $r.Out -match 'shard 1 is planned at 800 s, over the 600 s limit') "a shard over the limit: exit 1 (got $($r.Code)):`n$($r.Out)"
    $r = Invoke-Check $d @('-Shards', '2', '-LimitSeconds', '300')
    Check ($r.Code -eq 1 -and $r.Out -match 'over the 300 s limit') 'two shards of 400 s fit 600 s, not a 300 s limit'

    # prepush.ps1 in a throwaway repository whose branch adds a fleet test with no entry.
    $repo = Join-Path $dir 'repo'
    New-Item -ItemType Directory -Force (Join-Path $repo 'scripts/fleet') | Out-Null
    $saved = $env:MAILCRANE_PREPUSH_FORCE
    $env:MAILCRANE_PREPUSH_FORCE = '1'
    Push-Location $repo
    try {
        git init -q . 2>&1 | Out-Null
        git checkout -q -b main 2>&1 | Out-Null
        [IO.File]::WriteAllText((Join-Path $repo 'scripts/fleet/a.test.ps1'), "exit 0`n", $utf8)
        [IO.File]::WriteAllText((Join-Path $repo 'scripts/fleet/test-times.json'), '{ "a.test.ps1": 5 }', $utf8)
        git add -A 2>&1 | Out-Null
        git -c user.name=t -c user.email=t@example.invalid commit -q -m init 2>&1 | Out-Null
        git checkout -q -b topic 2>&1 | Out-Null
        [IO.File]::WriteAllText((Join-Path $repo 'scripts/fleet/zz-new.test.ps1'), "exit 0`n", $utf8)
        git add -A 2>&1 | Out-Null
        git -c user.name=t -c user.email=t@example.invalid commit -q -m new 2>&1 | Out-Null

        $out = (& powershell -NoProfile -ExecutionPolicy Bypass -File $prepush -Base main 2>&1 | ForEach-Object { "$_" }) -join "`n"
        Check ($LASTEXITCODE -eq 1 -and $out -match '"zz-new\.test\.ps1": <seconds>,') "prepush.ps1: a new test with no entry fails with the line to add (got $LASTEXITCODE):`n$out"

        [IO.File]::WriteAllText((Join-Path $repo 'scripts/fleet/test-times.json'), '{ "a.test.ps1": 5, "zz-new.test.ps1": 7 }', $utf8)
        $out = (& powershell -NoProfile -ExecutionPolicy Bypass -File $prepush -Base main 2>&1 | ForEach-Object { "$_" }) -join "`n"
        Check ($LASTEXITCODE -eq 0 -and $out -match 'fleet-times: ok') "prepush.ps1: with its entry it passes (got $LASTEXITCODE):`n$out"

        # Only test-times.json changes (no new test): the check still runs and passes. Then a test-*.ps1 with no entry fails.
        git add -A 2>&1 | Out-Null
        git -c user.name=t -c user.email=t@example.invalid commit -q -m times 2>&1 | Out-Null
        git checkout -q -b json main 2>&1 | Out-Null
        [IO.File]::WriteAllText((Join-Path $repo 'scripts/fleet/test-times.json'), '{ "a.test.ps1": 6 }', $utf8)
        git add -A 2>&1 | Out-Null
        git -c user.name=t -c user.email=t@example.invalid commit -q -m json 2>&1 | Out-Null
        $out = (& powershell -NoProfile -ExecutionPolicy Bypass -File $prepush -Base main 2>&1 | ForEach-Object { "$_" }) -join "`n"
        Check ($LASTEXITCODE -eq 0 -and $out -match 'fleet-times: ok') "prepush.ps1: a times-only change passes (got $LASTEXITCODE):`n$out"
        [IO.File]::WriteAllText((Join-Path $repo 'scripts/fleet/test-widget.ps1'), "exit 0`n", $utf8)
        git add -A 2>&1 | Out-Null
        git -c user.name=t -c user.email=t@example.invalid commit -q -m widget 2>&1 | Out-Null
        $out = (& powershell -NoProfile -ExecutionPolicy Bypass -File $prepush -Base main 2>&1 | ForEach-Object { "$_" }) -join "`n"
        Check ($LASTEXITCODE -eq 1 -and $out -match '"test-widget\.ps1": <seconds>,') "prepush.ps1: a new test-*.ps1 with no entry fails (got $LASTEXITCODE):`n$out"
        git checkout -q topic 2>&1 | Out-Null
        # The POSIX twin, with Git's own sh when there is one.
        $sh = Join-Path (Split-Path (Split-Path (Get-Command git).Source -Parent) -Parent) 'bin\sh.exe'
        if (Test-Path -LiteralPath $sh) {
            $shScript = (Join-Path $PSScriptRoot 'prepush.sh') -replace '\\', '/'
            [IO.File]::WriteAllText((Join-Path $repo 'scripts/fleet/test-times.json'), '{ "a.test.ps1": 5 }', $utf8)
            $out = (& $sh $shScript main 2>&1 | ForEach-Object { "$_" }) -join "`n"
            Check ($LASTEXITCODE -eq 1 -and $out -match '"zz-new\.test\.ps1": <seconds>,') "prepush.sh: no entry fails with the line to add (got $LASTEXITCODE):`n$out"
        } else {
            Write-Host "skip: no sh.exe next to git ($sh), so prepush.sh isn't run"
        }
    } finally {
        Pop-Location
        if ($null -eq $saved) { Remove-Item Env:MAILCRANE_PREPUSH_FORCE -ErrorAction SilentlyContinue } else { $env:MAILCRANE_PREPUSH_FORCE = $saved }
    }
} finally {
    Remove-Item -Recurse -Force -LiteralPath $dir -ErrorAction SilentlyContinue
}
if ($failed -gt 0) { Write-Host "$failed check(s) failed"; exit 1 }
Write-Host 'ok'
exit 0
