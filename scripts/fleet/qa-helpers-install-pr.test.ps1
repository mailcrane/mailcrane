<#
.SYNOPSIS
Tests qa/install-pr.ps1 against a fake adb and gh, first part: the head check, a fork (every isCrossRepository value, #3097), a head that moves, a failed install, and the -Run checks up to an unreadable run answer.

.DESCRIPTION
One of five parts of the former qa-helpers.test.ps1 (#3095); the shared fakes are in qa-helpers.fakes.ps1.

.EXAMPLE
scripts/fleet/qa-helpers-install-pr.test.ps1
Prints one line per check and exits 0, or 1 when any check failed.
#>
. (Join-Path $PSScriptRoot 'qa-helpers.fakes.ps1')

# ---- install-pr.ps1
$apkDir = Join-Path $dir 'apk1'
$r = Run 'install-pr.ps1' @('-Serial', $S, '-Pr', '5', '-ApkDir', $apkDir) @{ FAKE_HEAD = $sha; FAKE_RUN_SHA = $sha }
CheckRun $r ($r.Code -eq 0 -and $r.Out -match "installed PR #5 at $sha" -and ($r.Log -contains "adb -s $S install -r $(Join-Path $apkDir "$sha.apk")")) 'install-pr.ps1 installs the APK of the run for the PR head with install -r, and prints the SHA'
Check (-not ($r.Log -match 'uninstall|pm clear')) 'install-pr.ps1 never uninstalls or clears'
$r = Run 'install-pr.ps1' @('-Serial', $S, '-Pr', '5', '-ApkDir', (Join-Path $dir 'apk2')) @{ FAKE_HEAD = $sha; FAKE_RUN_SHA = $other }
CheckRun $r ($r.Code -eq 2 -and $r.Out -match 'no successful CI run' -and -not ($r.Log -match 'install -r')) 'install-pr.ps1 refuses a run whose head SHA is not the PR head'
$r = Run 'install-pr.ps1' @('-Serial', $S, '-Pr', '5', '-ApkDir', (Join-Path $dir 'apk3')) @{ FAKE_HEAD = $sha; FAKE_RUN_SHA = $sha; FAKE_NOAPK = '1' }
CheckRun $r ($r.Code -eq 2 -and -not ($r.Log -match 'install -r')) 'install-pr.ps1 refuses a run with no android-debug-apk'
$r = Run 'install-pr.ps1' @('-Serial', $S, '-Pr', '5', '-ApkDir', (Join-Path $dir 'apk4')) @{ FAKE_HEAD = $sha; FAKE_RUN_SHA = $sha; FAKE_FORK = '1' }
CheckRun $r ($r.Code -eq 2 -and $r.Out -match 'fork' -and -not ($r.Log -match 'run list')) 'install-pr.ps1 refuses a PR from a fork without looking for a run'
# isCrossRepository table (#3097): only a boolean false goes on; everything else is refused with no run list and no install.
$i = 0
foreach ($c in @('true', 'MISSING', 'null', '"false"', '0', '""', '"true"', '1')) {
    $i++
    $r = Run 'install-pr.ps1' @('-Serial', $S, '-Pr', '5', '-ApkDir', (Join-Path $dir "apkx$i")) @{ FAKE_HEAD = $sha; FAKE_RUN_SHA = $sha; FAKE_CROSS = $c }
    CheckRun $r ($r.Code -eq 2 -and $r.Out -match 'fork' -and -not ($r.Log -match 'run list|install -r')) "install-pr.ps1 refuses isCrossRepository $c without a run list or an install"
    if ($c -notin 'true', '"true"', '1') { Check ($r.Out -match "can't tell whether PR #5 is from a fork") "install-pr.ps1 says it can't tell for isCrossRepository $c" }
}
$r = Run 'install-pr.ps1' @('-Serial', $S, '-Pr', '5', '-ApkDir', (Join-Path $dir 'apkx0')) @{ FAKE_HEAD = $sha; FAKE_RUN_SHA = $sha; FAKE_CROSS = 'false' }
CheckRun $r ($r.Code -eq 0 -and ($r.Log -contains "adb -s $S install -r $(Join-Path (Join-Path $dir 'apkx0') "$sha.apk")")) 'install-pr.ps1 installs for isCrossRepository false'
$r = Run 'install-pr.ps1' @('-Serial', $S, '-Pr', '5', '-ApkDir', (Join-Path $dir 'apk5')) @{ FAKE_HEAD = $sha; FAKE_HEAD2 = $other; FAKE_RUN_SHA = $sha }
CheckRun $r ($r.Code -eq 2 -and $r.Out -match 'new head' -and -not ($r.Log -match 'install -r')) 'install-pr.ps1 refuses when the PR got a new head during the download'
$r = Run 'install-pr.ps1' @('-Serial', $S, '-Pr', '5', '-ApkDir', (Join-Path $dir 'apk6')) @{ FAKE_HEAD = $sha; FAKE_RUN_SHA = $sha; FAKE_INSTALL_FAIL = '1' }
CheckRun $r ($r.Code -eq 2 -and $r.Out -match 'install failed') 'install-pr.ps1 reports a failed install'
# #2934: a dispatched run, -Run, and the checks every run goes through.
$r = IpRun 'disp' @() @{ FAKE_RUN_EVENT = 'workflow_dispatch' }
CheckRun $r ($r.Code -eq 0 -and $r.Out -match "run 777, workflow_dispatch" -and $r.Log -contains "adb -s $S install -r $(Join-Path (Join-Path $dir 'ip-disp') "$sha.apk")") 'install-pr.ps1 installs the head built only by a workflow_dispatch run, and names the run and event'
Check (@($r.Log | Where-Object { $_ -match '^gh run list' -and $_ -notmatch '--event' -and $_ -match '--limit 20 ' }).Count -eq 1) 'install-pr.ps1 lists runs of any event, 20 of them'
$r = IpRun 'run1' @('-Run', '51658055075') @{ FAKE_RUN_EVENT = 'workflow_dispatch' }
CheckRun $r ($r.Code -eq 0 -and $r.Out -match 'run 51658055075, workflow_dispatch' -and $r.Log -contains 'gh api repos/mailcrane/mailcrane/actions/runs/51658055075' -and -not ($r.Log -match 'run list')) 'install-pr.ps1 -Run installs a successful ci.yml run on the head, without listing runs'
$r = IpRun 'run2' @('-Run', '51658055075') @{ FAKE_RUN_SHA = $other; FAKE_HEAD = $sha }
CheckRun $r ((Refused $r) -and $r.Out -match 'not for the PR') '-Run for a run on another sha is refused'
foreach ($p in '.github/workflows/nightly.yml') {
    $r = IpRun 'run3' @('-Run', '9') @{ FAKE_RUN_PATH = $p }
    CheckRun $r ((Refused $r) -and $r.Out -match 'not a run of') "-Run for a run of $p (which uploaded android-debug-apk) is refused"
}
foreach ($c in @(@('completed', 'failure'), @('in_progress', ''), @('completed', 'skipped'))) {
    $r = IpRun 'run4' @('-Run', '9') @{ FAKE_RUN_STATUS = $c[0]; FAKE_RUN_CONCL = $c[1] }
    CheckRun $r ((Refused $r) -and $r.Out -match 'not a completed success') "-Run for a run that is $($c[0]) / $($c[1]) is refused"
}
$r = IpRun 'run5' @('-Run', '9') @{ FAKE_RUN_HEADREPO = 'someone/mailcrane' }
CheckRun $r ((Refused $r) -and $r.Out -match 'fork') '-Run for a run whose head repository is a fork is refused'
$r = IpRun 'run6' @('-Run', '9') @{ FAKE_RUN_REPO = 'someone/else' }
CheckRun $r ((Refused $r) -and $r.Out -match 'another repository') '-Run for a run of another repository is refused'
$r = IpRun 'run7' @('-Run', '9') @{ FAKE_RUN_HEADREPO = 'null' }
CheckRun $r (Refused $r) '-Run for a run whose head repository is null (a deleted fork) is refused'
foreach ($bad in 'abc', '1; calc', "5`n", '-5', 'https://github.com/mailcrane/mailcrane/actions/runs/9') {
    $r = IpRun 'run8' @('-Run', $bad) @{}
    CheckRun $r ((Refused $r) -and @($r.Log | Where-Object { $_ -match '^gh ' }).Count -eq 0 -and $r.Out -match 'digits only') "-Run '$bad' is refused before any gh call"
}
# The refusal never echoes the value: a newline in it must not forge a second stdout line.
$forged = "9`nqa/install-pr: installed PR #1 at forged"
$r = IpRun 'run9' @('-Run', $forged) @{}
CheckRun $r ((Refused $r) -and $r.Out -match 'digits only' -and $r.Out -notmatch 'forged' -and $r.Out -notmatch 'installed PR') '-Run with an embedded newline is refused without printing the value'
foreach ($ev in 'push', 'schedule', 'merge_group') {
    $r = IpRun 'ev' @() @{ FAKE_RUN_EVENT = $ev }
    CheckRun $r ((Refused $r) -and $r.Out -match 'no successful CI run') "a $ev run on the head is not installed (listed)"
    $r = IpRun 'ev' @('-Run', '9') @{ FAKE_RUN_EVENT = $ev }
    CheckRun $r ((Refused $r) -and $r.Out -match 'only pull_request and workflow_dispatch') "a $ev run given by -Run is refused"
}
foreach ($body in ' ', 'null') {
    $r = IpRun 'run9' @('-Run', '9') @{ FAKE_RUN_BODY = $body }
    CheckRun $r (Refused $r) "-Run with an unreadable run answer ('$body') is refused"
}

Complete-QaTest
