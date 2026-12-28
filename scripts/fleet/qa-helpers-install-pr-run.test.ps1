<#
.SYNOPSIS
Tests qa/install-pr.ps1 against a fake adb and gh, second part: -Run with a missing run, artifact or head move, two runs on a head, -Crypto and -Sharer.

.DESCRIPTION
One of five parts of the former qa-helpers.test.ps1 (#3095); the shared fakes are in qa-helpers.fakes.ps1.

.EXAMPLE
scripts/fleet/qa-helpers-install-pr-run.test.ps1
Prints one line per check and exits 0, or 1 when any check failed.
#>
. (Join-Path $PSScriptRoot 'qa-helpers.fakes.ps1')

$r = IpRun 'run10' @('-Run', '9') @{ FAKE_RUN_404 = '^9$' }
CheckRun $r ((Refused $r) -and $r.Out -match "can't read run 9") '-Run for a run id the repo does not have is refused'
$r = IpRun 'run11' @('-Run', '9') @{ FAKE_NOAPK = '1' }
CheckRun $r (Refused $r) '-Run for a run with no android-debug-apk is refused'
$r = IpRun 'run12' @('-Run', '9') @{ FAKE_ART_SHA = $other }
CheckRun $r (Refused $r) 'an artifact that says it came from another sha is refused, whatever its name'
$r = IpRun 'run13' @('-Run', '9') @{ FAKE_ART_EXPIRED = '1' }
CheckRun $r (Refused $r) 'an expired artifact is refused'
$r = IpRun 'run14' @('-Run', '9') @{ FAKE_HEAD2 = $other }
CheckRun $r ($r.Code -eq 2 -and $r.Out -match 'new head' -and -not ($r.Log -match 'install -r')) '-Run is also refused when the head moves during the download'
$r = IpRun 'run15' @('-Run', '9') @{ FAKE_FORK = '1' }
CheckRun $r ($r.Code -eq 2 -and $r.Out -match 'fork' -and -not ($r.Log -match 'actions/runs')) 'a fork PR is refused before any run is read, with -Run too'
# Two runs on the head: the newest without the artifact falls through to the older one.
$r = IpRun 'two' @() @{ FAKE_TWO = '1'; FAKE_NOAPK_IDS = '^777$'; FAKE_RUN_EVENT = 'workflow_dispatch'; FAKE_RUN_EVENT_778 = 'pull_request' }
CheckRun $r ($r.Code -eq 0 -and $r.Out -match 'run 778, pull_request') 'a newer run without the artifact falls through to the older run that has it'
$r = IpRun 'two2' @() @{ FAKE_TWO = '1'; FAKE_RUN_EVENT = 'workflow_dispatch'; FAKE_RUN_EVENT_778 = 'pull_request' }
CheckRun $r ($r.Code -eq 0 -and $r.Out -match 'run 777, workflow_dispatch') 'with both a dispatched and a pull_request run, the newest one with the artifact is used'
# #3006: -Crypto takes android-debug-apk-crypto-ui through the same checks; the default never takes it.
$both = 'android-debug-apk,android-debug-apk-crypto-ui'
$r = IpRun 'cr1' @('-Crypto') @{ FAKE_ART_NAMES = $both }
CheckRun $r ($r.Code -eq 0 -and $r.Out -match "installed PR #5 at $sha \(run 777, pull_request, crypto-ui build\)" -and @($r.Log | Where-Object { $_ -match '^gh run download 777 .*-n android-debug-apk-crypto-ui -D ' }).Count -eq 1 -and $r.Log -contains "adb -s $S install -r $(Join-Path (Join-Path $dir 'ip-cr1') "$sha-crypto-ui.apk")") 'install-pr.ps1 -Crypto downloads android-debug-apk-crypto-ui and installs it as <sha>-crypto-ui.apk'
$r = IpRun 'cr2' @() @{ FAKE_ART_NAMES = $both }
CheckRun $r ($r.Code -eq 0 -and @($r.Log | Where-Object { $_ -match '^gh run download 777 .*-n android-debug-apk -D ' }).Count -eq 1 -and $r.Out -notmatch 'crypto') 'without -Crypto, install-pr.ps1 still downloads android-debug-apk'
$r = IpRun 'cr3' @('-Crypto') @{}
CheckRun $r ((Refused $r) -and $r.Out -match 'has an android-debug-apk-crypto-ui' -and -not ($r.Log -match 'run download')) '-Crypto refuses a run that has only android-debug-apk, and names the crypto artifact'
$r = IpRun 'cr4' @() @{ FAKE_ART_NAMES = 'android-debug-apk-crypto-ui' }
CheckRun $r ((Refused $r) -and $r.Out -match 'has an android-debug-apk \(' -and -not ($r.Log -match 'run download')) 'without -Crypto, a run with only the crypto APK is refused'
$r = IpRun 'cr5' @('-Crypto', '-Run', '9') @{ FAKE_ART_NAMES = $both; FAKE_RUN_EVENT = 'workflow_dispatch' }
CheckRun $r ($r.Code -eq 0 -and $r.Out -match 'run 9, workflow_dispatch, crypto-ui build' -and -not ($r.Log -match 'run list')) '-Crypto -Run installs the crypto APK of the named run'
$r = IpRun 'cr6' @('-Crypto', '-Run', '9') @{}
CheckRun $r ((Refused $r) -and $r.Out -match 'no unexpired android-debug-apk-crypto-ui') '-Crypto -Run refuses a run with no crypto APK, and names it'
foreach ($c in @(@{ FAKE_ART_EXPIRED = '1' }, @{ FAKE_ART_SHA = $other }, @{ FAKE_RUN_SHA = $other }, @{ FAKE_RUN_PATH = '.github/workflows/nightly.yml' }, @{ FAKE_RUN_CONCL = 'failure' }, @{ FAKE_RUN_EVENT = 'push' })) {
    $c['FAKE_ART_NAMES'] = 'android-debug-apk-crypto-ui'
    $k = @($c.Keys | Where-Object { $_ -ne 'FAKE_ART_NAMES' })[0]
    $r = IpRun 'cr7' @('-Crypto', '-Run', '9') $c
    CheckRun $r (Refused $r) "-Crypto -Run is refused like the default build when $k is $($c[$k])"
    $r = IpRun 'cr8' @('-Crypto') $c
    CheckRun $r (Refused $r) "-Crypto (listed) is refused like the default build when $k is $($c[$k])"
}
# #3070: -Sharer takes android-qa-sharer-apk the same way, saved as <sha>-qa-sharer.apk; never with -Crypto.
$three = 'android-debug-apk,android-debug-apk-crypto-ui,android-qa-sharer-apk'
$r = IpRun 'sh1' @('-Sharer') @{ FAKE_ART_NAMES = $three }
CheckRun $r ($r.Code -eq 0 -and $r.Out -match "installed PR #5 at $sha \(run 777, pull_request, QA sharer\)" -and @($r.Log | Where-Object { $_ -match '^gh run download 777 .*-n android-qa-sharer-apk -D ' }).Count -eq 1 -and $r.Log -contains "adb -s $S install -r $(Join-Path (Join-Path $dir 'ip-sh1') "$sha-qa-sharer.apk")") 'install-pr.ps1 -Sharer downloads android-qa-sharer-apk and installs it as <sha>-qa-sharer.apk'
$r = IpRun 'sh2' @('-Sharer') @{}
CheckRun $r ((Refused $r) -and $r.Out -match 'has an android-qa-sharer-apk' -and -not ($r.Log -match 'run download')) '-Sharer refuses a run without the sharer APK, and names it'
$r = IpRun 'sh3' @('-Sharer', '-Run', '9') @{ FAKE_ART_NAMES = $three; FAKE_RUN_CONCL = 'failure' }
CheckRun $r (Refused $r) '-Sharer -Run is refused like the default build for a failed run'
$r = IpRun 'sh4' @('-Sharer', '-Crypto') @{ FAKE_ART_NAMES = $three }
CheckRun $r ((Refused $r) -and $r.Out -match 'not both' -and $r.Log.Count -eq 0) '-Sharer with -Crypto is refused before anything runs'


Complete-QaTest
