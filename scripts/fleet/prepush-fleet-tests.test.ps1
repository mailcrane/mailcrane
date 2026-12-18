<#
.SYNOPSIS
Tests prepush-fleet-tests.ps1 (#1588): which fleet tests a changed script selects, that a red one fails the
push, and the time budget.

.DESCRIPTION
Runs the script on a fixture folder of empty scripts and tiny tests (through the real run-fleet-tests.ps1 -Only).
The expected selection is the mapping table of the issue written out by hand, as (changed files, expected tests)
pairs: a script runs X.test.ps1, else every X-*.test.ps1; a test file runs itself; each test once; a script with
no test is a notice (exit 0); subfolders, deleted files, time files and odd names select nothing; a red test
exits 1 with its own output; tests that don't fit the budget are listed and not run, from -DeadlineSeconds or
MAILCRANE_PREPUSH_FLEET_SECONDS (an invalid value falls back to 300).

.EXAMPLE
scripts/fleet/prepush-fleet-tests.test.ps1
Prints "ok" and exits 0, or the failed checks and exits 1.
#>
$ErrorActionPreference = 'Stop'
$script = Join-Path $PSScriptRoot 'prepush-fleet-tests.ps1'
$root = Join-Path ([IO.Path]::GetTempPath()) "prepush-fleet-tests-test-$PID"
$utf8 = New-Object Text.UTF8Encoding $false
$failed = 0
function Check([bool] $Ok, [string] $What) {
    if (-not $Ok) { Write-Host "FAIL: $What" -ForegroundColor Red; $script:failed++ }
}
function Write-Fixture([string] $Name, [string] $Text) {
    $path = Join-Path $fix $Name
    New-Item -ItemType Directory -Force -Path (Split-Path -Parent $path) | Out-Null
    [IO.File]::WriteAllText($path, $Text, $utf8)
}
function Invoke-Prepush([string[]] $Changed, [int] $Deadline = 0) {
    $ErrorActionPreference = 'Continue'
    $out = & powershell -NoProfile -ExecutionPolicy Bypass -File $script -Dir $fix -DeadlineSeconds $Deadline -TimeoutSeconds 30 -Files ($Changed -join ',') 2>&1 | ForEach-Object { "$_" }
    [pscustomobject]@{ Code = $LASTEXITCODE; Out = ($out -join "`n") }
}
# The tests that ran, in the order the script announced them.
function Get-Selected($R) {
    $m = [regex]::Match($R.Out, '(?m)^prepush: fleet tests for the changed scripts: (.+)$')
    if (-not $m.Success) { return '' }
    return $m.Groups[1].Value.Trim()
}
$fix = Join-Path $root 'fleet'
$seatSeconds = $env:MAILCRANE_PREPUSH_FLEET_SECONDS   # a seat may set it; the budget cases below must not read it
Remove-Item Env:MAILCRANE_PREPUSH_FLEET_SECONDS -ErrorAction SilentlyContinue
try {
    $ok = "Write-Host 'ran'`nexit 0`n"
    foreach ($n in 'a.test.ps1', 'b.test.ps1', 'heavy-x.test.ps1', 'heavy-y.test.ps1', 'test-c.ps1', 'prepush-q.test.ps1', 'prepush-r.test.ps1') { Write-Fixture $n $ok }
    foreach ($n in 'a.ps1', 'b.ps1', 'b.sh', 'heavy.ps1', 'lib.ps1', 'prepush.ps1', 'c.ps1') { Write-Fixture $n "# fixture`n" }
    Write-Fixture 'red.ps1' "# fixture`n"
    Write-Fixture 'red.test.ps1' "Write-Host 'the red test says boom'`nexit 1`n"
    Write-Fixture 'qa/x.ps1' "# fixture`n"
    Write-Fixture 'qa/x.test.ps1' "exit 1`n"
    Write-Fixture 'test-times.d/a.test.ps1.json' '{ "seconds": 5 }'
    Write-Fixture 'sp ace.test.ps1' "exit 1`n"
    Write-Fixture 'w;x.test.ps1' "exit 1`n"
    Write-Fixture 'fast.test.ps1' $ok
    Write-Fixture 'slow.test.ps1' $ok
    Write-Fixture 'test-times.d/fast.test.ps1.json' '{ "seconds": 100 }'
    Write-Fixture 'test-times.d/slow.test.ps1.json' '{ "seconds": 200 }'

    # Selection pairs: (changed files, expected tests in the order announced). Rule 1 to 4 of the issue.
    $pairs = @(
        @{ Why = 'a script runs its own test'; Files = @('scripts/fleet/a.ps1'); Want = 'a.test.ps1' },
        @{ Why = 'a test changed runs itself'; Files = @('scripts/fleet/b.test.ps1'); Want = 'b.test.ps1' },
        @{ Why = 'test-X.ps1 changed runs itself'; Files = @('scripts/fleet/test-c.ps1'); Want = 'test-c.ps1' },
        @{ Why = 'a .sh script runs its test'; Files = @('scripts/fleet/b.sh'); Want = 'b.test.ps1' },
        @{ Why = 'no own test: the X-*.test.ps1 set'; Files = @('scripts/fleet/heavy.ps1'); Want = 'heavy-x.test.ps1, heavy-y.test.ps1' },
        @{ Why = 'prepush.ps1 runs the prepush-* set'; Files = @('scripts/fleet/prepush.ps1'); Want = 'prepush-q.test.ps1, prepush-r.test.ps1' },
        @{ Why = 'a script and its test both changed: once'; Files = @('scripts/fleet/b.ps1', 'scripts/fleet/b.test.ps1', 'scripts/fleet/b.sh'); Want = 'b.test.ps1' },
        @{ Why = 'a script and an unrelated test: both, shortest recorded first'; Files = @('scripts/fleet/b.ps1', 'scripts/fleet/a.ps1'); Want = 'a.test.ps1, b.test.ps1' }
    )
    foreach ($p in $pairs) {
        $r = Invoke-Prepush $p.Files
        Check ($r.Code -eq 0 -and (Get-Selected $r) -ceq $p.Want) "$($p.Why): expected '$($p.Want)', got '$(Get-Selected $r)' (exit $($r.Code)):`n$($r.Out)"
    }

    # Nothing selected: silent and free, or one notice. Exit 0 either way.
    foreach ($none in @(
            @{ Why = 'a time file only'; Files = @('scripts/fleet/test-times.d/a.test.ps1.json') },
            @{ Why = 'a subfolder'; Files = @('scripts/fleet/qa/x.ps1', 'scripts/fleet/qa/x.test.ps1') },
            @{ Why = 'a deleted file (not on disk)'; Files = @('scripts/fleet/gone.ps1', 'scripts/fleet/gone.test.ps1') },
            @{ Why = 'no fleet file at all'; Files = @('core/src/lib.rs', 'docs/fleet.md') },
            @{ Why = 'a file outside scripts/fleet with a fleet name'; Files = @('other/a.ps1') })) {
        $r = Invoke-Prepush $none.Files
        Check ($r.Code -eq 0 -and $r.Out.Trim() -eq '') "$($none.Why): prints nothing and exits 0 (exit $($r.Code)):`n$($r.Out)"
    }
    $r = Invoke-Prepush @('scripts/fleet/lib.ps1')
    Check ($r.Code -eq 0 -and $r.Out.Trim() -ceq 'prepush: no fleet test for lib') "a script with no test: one notice, exit 0 (exit $($r.Code)):`n$($r.Out)"

    # A name with a space or a semicolon is never run, however it got in the list.
    $r = Invoke-Prepush @('scripts/fleet/sp ace.test.ps1', 'scripts/fleet/w;x.test.ps1')
    Check ($r.Code -eq 0 -and (Get-Selected $r) -eq '' -and $r.Out -notmatch '== ') "names with a space or ';' are never run (exit $($r.Code)):`n$($r.Out)"

    # A red test fails the push, with its own output.
    $r = Invoke-Prepush @('scripts/fleet/red.ps1', 'scripts/fleet/a.ps1')
    Check ($r.Code -eq 1 -and $r.Out -match 'the red test says boom' -and $r.Out -match 'failed: red.test.ps1') "a red test fails the push with its output (exit $($r.Code)):`n$($r.Out)"
    Check ($r.Out -match '== a.test.ps1') "the other selected test still ran:`n$($r.Out)"

    # A pre-push hook exports GIT_DIR and friends: the tests must not see them (a throwaway-repo test committed into the
    # seat's own repository), and this script puts them back after.
    Write-Fixture 'gitenv.test.ps1' "if (`$env:GIT_DIR -or `$env:GIT_INDEX_FILE) { Write-Host 'saw git env'; exit 1 }`nexit 0`n"
    Write-Fixture 'gitenv.ps1' "# fixture`n"
    $env:GIT_DIR = 'C:\no\such\dir\.git'
    $env:GIT_INDEX_FILE = 'C:\no\such\index'
    try {
        $r = Invoke-Prepush @('scripts/fleet/gitenv.ps1')
        Check ($r.Code -eq 0 -and $r.Out -notmatch 'saw git env') "GIT_DIR and GIT_INDEX_FILE are removed for the tests (exit $($r.Code)):`n$($r.Out)"
    } finally {
        Remove-Item Env:GIT_DIR, Env:GIT_INDEX_FILE -ErrorAction SilentlyContinue
    }

    # Budget: the shortest first while it fits; the rest listed, not a failure.
    $both = @('scripts/fleet/fast.test.ps1', 'scripts/fleet/slow.test.ps1')
    $r = Invoke-Prepush $both 250
    Check ($r.Code -eq 0 -and (Get-Selected $r) -ceq 'fast.test.ps1' -and $r.Out -match '(?m)^prepush: not run here \(over the 250 s budget\), CI runs them: slow\.test\.ps1$' -and $r.Out -notmatch '== slow') "over budget: slow is listed and not run, exit 0 (exit $($r.Code)):`n$($r.Out)"
    $r = Invoke-Prepush $both 300
    Check ($r.Code -eq 0 -and (Get-Selected $r) -ceq 'fast.test.ps1, slow.test.ps1' -and $r.Out -notmatch 'not run here') "both fit in exactly the budget (exit $($r.Code)):`n$($r.Out)"
    $saved = $env:MAILCRANE_PREPUSH_FLEET_SECONDS
    try {
        $env:MAILCRANE_PREPUSH_FLEET_SECONDS = '150'
        $r = Invoke-Prepush $both
        Check ($r.Code -eq 0 -and (Get-Selected $r) -ceq 'fast.test.ps1' -and $r.Out -match 'over the 150 s budget\), CI runs them: slow\.test\.ps1') "the env variable sets the default budget (exit $($r.Code)):`n$($r.Out)"
        foreach ($bad in 'abc', '0', '-5') {
            $env:MAILCRANE_PREPUSH_FLEET_SECONDS = $bad
            $r = Invoke-Prepush $both
            Check ($r.Code -eq 0 -and (Get-Selected $r) -ceq 'fast.test.ps1, slow.test.ps1') "an invalid '$bad' falls back to 300 s (exit $($r.Code)):`n$($r.Out)"
        }
    } finally {
        $env:MAILCRANE_PREPUSH_FLEET_SECONDS = $saved
    }
} finally {
    $env:MAILCRANE_PREPUSH_FLEET_SECONDS = $seatSeconds
    Remove-Item -Recurse -Force -LiteralPath $root -ErrorAction SilentlyContinue
}
if ($failed -gt 0) { Write-Host "$failed check(s) failed" -ForegroundColor Red; exit 1 }
Write-Host 'ok'
exit 0
