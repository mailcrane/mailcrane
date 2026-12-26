<#
.SYNOPSIS
Tests qa/language.ps1 (#3034), qa/teardown.ps1, the helpers run from the trusted copy (#2621) and the rule that no helper names another package.

.DESCRIPTION
One of five parts of the former qa-helpers.test.ps1 (#3095); the shared fakes are in qa-helpers.fakes.ps1.

.EXAMPLE
scripts/fleet/qa-helpers-misc.test.ps1
Prints one line per check and exits 0, or 1 when any check failed.
#>
. (Join-Path $PSScriptRoot 'git-clean-env.ps1')
$null = Clear-GitEnv   # this part runs git init; the fakes file clears too, and #2392's guard reads this file for the pair
. (Join-Path $PSScriptRoot 'qa-helpers.fakes.ps1')

# ---- language.ps1 (#3034): the per-app locale route against the fake adb
$env:QA_LANG_STATE_DIR = Join-Path $dir 'langstate'
$env:FAKE_LOCALE_FILE = Join-Path $dir 'applocale.txt'
function Reset-Lang([string] $Start = '') {
    Remove-Item -Recurse -Force $env:QA_LANG_STATE_DIR -ErrorAction SilentlyContinue
    New-Item -ItemType Directory -Force $env:QA_LANG_STATE_DIR | Out-Null
    Set-Content -LiteralPath $env:FAKE_LOCALE_FILE -Value $Start
    foreach ($k in 'FAKE_LOCALE_NOOP', 'FAKE_LOCALE_GARBAGE') { Remove-Item "Env:$k" -ErrorAction SilentlyContinue }
}
$setCall = "adb -s $S shell cmd locale set-app-locales app.mailcrane.debug --locales ar-EG"
Reset-Lang 'en-US'
$r = Run 'language.ps1' @('-Serial', $S, '-Set', 'ar-EG')
CheckRun $r ($r.Code -eq 0 -and ($r.Log -contains $setCall) -and $r.Out -match 'previous app language on \S+ en-us' -and $r.Out -match 'per-app locale' -and $r.Out -match 'not the system language') 'language.ps1 -Set ar-EG sets it per app, prints the previous language and the method, exit 0'
CheckRun $r ((Get-Content -LiteralPath $env:FAKE_LOCALE_FILE -Raw).Trim() -eq 'ar-EG' -and -not ($r.Log -match 'setprop|\broot\b')) 'language.ps1 -Set changed the app locale and used neither root nor setprop'
# A second -Set while already in ar keeps the first original, so -Restore goes back to en-US.
$r = Run 'language.ps1' @('-Serial', $S, '-Set', 'ar')
CheckRun $r ($r.Code -eq 0 -and $r.Out -match 'previous app language on \S+ ar-eg') 'language.ps1 -Set while already in another language: exit 0, previous language printed'
$r = Run 'language.ps1' @('-Serial', $S, '-Restore')
CheckRun $r ($r.Code -eq 0 -and ($r.Log -contains "adb -s $S shell cmd locale set-app-locales app.mailcrane.debug --locales en-us") -and (Get-Content -LiteralPath $env:FAKE_LOCALE_FILE -Raw).Trim() -eq 'en-us') 'language.ps1 -Restore puts the first original back (read before the change), exit 0'
$r = Run 'language.ps1' @('-Serial', $S, '-Restore')
CheckRun $r ($r.Code -eq 1 -and $r.Out -match 'nothing to restore' -and -not ($r.Log -match 'set-app-locales')) 'language.ps1 -Restore twice: the second says there is nothing to restore (exit 1), changes nothing'
# An original with no per-app locale: -Restore sends no --locales (that clears the list).
Reset-Lang ''
$null = Run 'language.ps1' @('-Serial', $S, '-Set', 'ar')
$r = Run 'language.ps1' @('-Serial', $S, '-Clear')
CheckRun $r ($r.Code -eq 0 -and ($r.Log -contains "adb -s $S shell cmd locale set-app-locales app.mailcrane.debug") -and (Get-Content -LiteralPath $env:FAKE_LOCALE_FILE -Raw).Trim() -eq '') 'language.ps1 -Clear on an original with none clears the per-app list (no --locales), exit 0'
# The change did not take: exit 1 with the output.
Reset-Lang 'en-US'
$env:FAKE_LOCALE_NOOP = '1'
$r = Run 'language.ps1' @('-Serial', $S, '-Set', 'ar')
CheckRun $r ($r.Code -eq 1 -and $r.Out -match 'did not become ar' -and $r.Out -match 'get-app-locales now says: en-us') 'language.ps1 -Set exits 1 and prints the output when the read-back does not show the tag'
Remove-Item Env:FAKE_LOCALE_NOOP
# An unreadable original is warned about and never restored to a guess.
Reset-Lang 'en-US'
$env:FAKE_LOCALE_GARBAGE = '1'
$r = Run 'language.ps1' @('-Serial', $S, '-Set', 'ar')
CheckRun $r ($r.Out -match 'warning: .*could not be read') 'language.ps1 -Set warns when the original language is unreadable'
Remove-Item Env:FAKE_LOCALE_GARBAGE
$r = Run 'language.ps1' @('-Serial', $S, '-Restore')
CheckRun $r ($r.Code -eq 1 -and $r.Out -match 'warning: .*unreadable' -and -not ($r.Log -match '--locales')) 'language.ps1 -Restore of an unreadable original warns, writes no guess, exit 1'
# Android reads he back as iw: not a failure.
Reset-Lang 'en-US'
$env:FAKE_LOCALE_CANON = '1'
$r = Run 'language.ps1' @('-Serial', $S, '-Set', 'he')
CheckRun $r ($r.Code -eq 0) 'language.ps1 -Set he accepts the canonical read-back iw'
Remove-Item Env:FAKE_LOCALE_CANON
# A second -Set says it kept the earlier original; an unreadable saved original is replaced once the language can be read.
$r = Run 'language.ps1' @('-Serial', $S, '-Set', 'ar')
CheckRun $r ($r.Code -eq 0 -and $r.Out -match 'keeping the original saved by an earlier -Set \(en-us\)') 'language.ps1 -Set says it keeps the original saved by an earlier -Set'
Reset-Lang 'en-US'
Set-Content -LiteralPath (Join-Path $env:QA_LANG_STATE_DIR "qa-language-$($S -replace '[^A-Za-z0-9._-]', '_').txt") -Value '?'
$null = Run 'language.ps1' @('-Serial', $S, '-Set', 'ar')
$r = Run 'language.ps1' @('-Serial', $S, '-Restore')
CheckRun $r ($r.Code -eq 0 -and (Get-Content -LiteralPath $env:FAKE_LOCALE_FILE -Raw).Trim() -eq 'en-us') 'language.ps1: a saved "unreadable" original is replaced by the readable one, so -Restore works'
Reset-Lang 'en-US'
foreach ($bad in 'a', 'ar_EG', 'ar EG', 'ar;reboot', 'toolonglang-x', ('a' * 200), 'ar-', '12') {
    $r = Run 'language.ps1' @('-Serial', $S, '-Set', $bad)
    CheckRun $r ($r.Code -eq 2 -and @($r.Log | Where-Object { $_ -match '^adb' }).Count -eq 0) "language.ps1 refuses the tag '$($bad.Substring(0, [Math]::Min(14, $bad.Length)))' (exit 2) before any adb call"
}
foreach ($a in @(@(), @('-Restore', '-Clear', '-Set', 'ar'), @('-Set', 'ar', '-Restore'))) {
    $r = Run 'language.ps1' (@('-Serial', $S) + $a)
    CheckRun $r ($r.Code -eq 2 -and @($r.Log | Where-Object { $_ -match '^adb' }).Count -eq 0) "language.ps1 with '$($a -join ' ')' is refused before any adb call"
}
$r = Run 'language.ps1' @('-Serial', $S, '-Set', 'ar') @{ FAKE_PHONE = '1' }
CheckRun $r ($r.Code -eq 2 -and -not ($r.Log -match 'locale') ) 'language.ps1 refuses a phone before any locale command'
Remove-Item -Recurse -Force $env:QA_LANG_STATE_DIR -ErrorAction SilentlyContinue
Remove-Item Env:QA_LANG_STATE_DIR, Env:FAKE_LOCALE_FILE -ErrorAction SilentlyContinue

# ---- teardown.ps1
$r = Run 'teardown.ps1' @('-Serial', 'emulator-5554')
CheckRun $r ($r.Code -eq 0 -and ($r.Log -contains 'adb -s emulator-5554 emu kill')) 'teardown.ps1 kills a local emulator with emu kill'
$r = Run 'teardown.ps1' @('-Serial', $S)
CheckRun $r ($r.Code -eq 0 -and ($r.Log -contains "adb -s $S shell reboot -p") -and -not ($r.Log -match 'emu kill') -and $r.Out -match 'stop the VM') 'teardown.ps1 powers a remote emulator off and leaves the VM and tunnel to QA'
$r = Run 'teardown.ps1' @('-Serial', $S, '-Keep')
CheckRun $r ($r.Code -eq 0 -and -not ($r.Log -match 'reboot|emu kill')) 'teardown.ps1 -Keep leaves the emulator up'
Check ($r.Out -match 'MB of memory free|could not be read') 'teardown.ps1 reports free memory'
# A device that is gone still gets the Gradle stop and the memory report (#2125 review).
$env:QA_GRADLEW = Join-Path $dir 'gradlew.cmd'
$r = Run 'teardown.ps1' @('-Serial', $S, '-Gradle') @{ FAKE_OFFLINE = '1' }
CheckRun $r ($r.Code -eq 1 -and $r.Out -match 'offline or not connected: emulator step skipped' -and ($r.Log -contains 'gradlew --stop') -and $r.Out -match 'gradlew --stop done' -and $r.Out -match 'MB of memory free|could not be read' -and -not ($r.Log -match 'reboot|emu kill|getprop') -and ($r.Log -contains "adb disconnect $S")) 'teardown.ps1 -Gradle on an offline remote device skips the emulator step, disconnects, stops Gradle, reports memory and exits 1'
$r = Run 'teardown.ps1' @('-Serial', $S, '-Gradle') @{ FAKE_PHONE = '1' }
CheckRun $r ($r.Code -eq 2 -and -not ($r.Log -match 'gradlew|reboot')) 'teardown.ps1 still refuses a reachable phone before anything runs'
Remove-Item Env:QA_GRADLEW
# A failed power-off is reported, not called powered off (#2125 review).
$r = Run 'teardown.ps1' @('-Serial', 'emulator-5554') @{ FAKE_FAIL = '^emu kill$' }
CheckRun $r ($r.Code -eq 1 -and $r.Out -match 'emu kill failed' -and $r.Out -notmatch 'emu kill sent') 'teardown.ps1 exits 1 when emu kill fails'
$r = Run 'teardown.ps1' @('-Serial', $S) @{ FAKE_FAIL = 'reboot -p$|^disconnect ' }
CheckRun $r ($r.Code -eq 1 -and $r.Out -match 'reboot -p failed' -and $r.Out -match 'disconnect .* failed' -and $r.Out -notmatch 'powered off|disconnected;') 'teardown.ps1 exits 1 when reboot -p or disconnect fails'

# ---- run from the trusted copy (#2621): not a git checkout, so the repository comes from the current folder
$trustedFleet = Join-Path $dir 'trusted\scripts\fleet'
New-Item -ItemType Directory -Force (Join-Path $trustedFleet 'qa') | Out-Null
Copy-Item -LiteralPath (Join-Path $PSScriptRoot 'emu-guard.ps1'), (Join-Path $PSScriptRoot 'qa-emulators.json') -Destination $trustedFleet
Copy-Item -Path (Join-Path $qa '*.ps1') -Destination (Join-Path $trustedFleet 'qa')
Set-Content -LiteralPath (Join-Path $trustedFleet '.trusted-copy') -Value $sha
# The trusted folder sits inside a repository of its own here: the .trusted-copy marker, not git, says it's the copy.
$null = & git -C (Join-Path $dir 'trusted') init -q 2>&1
New-Item -ItemType Directory -Force (Join-Path $dir 'trusted\android') | Out-Null
Set-Content -LiteralPath (Join-Path $dir 'trusted\android\gradlew.bat') -Encoding ascii -Value "@echo off`r`necho other-gradlew %*>>`"%FAKE_LOG%`"`r`nexit /b 0"
$seatRepo = Join-Path $dir 'seat-checkout'
New-Item -ItemType Directory -Force (Join-Path $seatRepo 'android') | Out-Null
$null = & git -C $seatRepo init -q 2>&1
Set-Content -LiteralPath (Join-Path $seatRepo 'android\gradlew.bat') -Encoding ascii -Value @"
@echo off
echo branch-gradlew %*>>"%FAKE_LOG%"
exit /b 0
"@
$noRepo = Join-Path $dir 'no-repo'
New-Item -ItemType Directory -Force $noRepo | Out-Null
$ceilingBefore = $env:GIT_CEILING_DIRECTORIES; $seatBefore = $env:DEV_SYNC_SEAT; $qaBefore = $qa
# Nothing above the test folder may count as a repository (a temp folder inside a checkout would).
$env:GIT_CEILING_DIRECTORIES = $dir
Remove-Item Env:DEV_SYNC_SEAT -ErrorAction SilentlyContinue
function Get-RepoPathFrom([string] $Folder, [string] $Cwd) {
    Push-Location -LiteralPath $Cwd
    try {
        $out = & powershell -NoProfile -NonInteractive -ExecutionPolicy Bypass -Command "`$QaName = 't'; . '$Folder\common.ps1'; `$r = Get-QaRepoPath '--show-toplevel'; if (`$r) { `$r.Path + '|' + `$r.FromScript } else { 'none' }" 2>&1
    } finally { Pop-Location }
    return ((@($out) -join "`n").Trim() -replace '\\', '/')
}
try {
    $top = ((& git -C $PSScriptRoot rev-parse --path-format=absolute --show-toplevel) -replace '\\', '/').Trim()
    $seatTop = ((& git -C $seatRepo rev-parse --path-format=absolute --show-toplevel) -replace '\\', '/').Trim()
    $got = Get-RepoPathFrom $qa $seatRepo
    Check ($got -ceq "$top|True") "from a checkout the helpers still find their own repository, whatever the current folder (got $got)"
    $got = Get-RepoPathFrom (Join-Path $trustedFleet 'qa') $seatRepo
    Check ($got -ceq "$seatTop|False") "from the trusted copy they find the current folder's checkout (got $got)"
    $got = Get-RepoPathFrom (Join-Path $trustedFleet 'qa') $noRepo
    Check ($got -ceq 'none') "from the trusted copy outside any checkout they find none (got $got)"
    $qa = Join-Path $trustedFleet 'qa'
    Push-Location -LiteralPath $seatRepo
    try {
        $r = Run 'modes.ps1' @('-Serial', $S, '-Shot', 'inbox', '-Pr', '5', '-Sha', $sha)
        $shots = Join-Path $seatRepo ".worktrees\qa-artifacts\5-$($sha.Substring(0, 7))"
        CheckRun $r ($r.Code -eq 0 -and (Test-Path (Join-Path $shots 'inbox-light.png'))) 'modes.ps1 from the trusted copy saves into the current checkout''s .worktrees/qa-artifacts'
        foreach ($seat in '', 'qa', 'mailbot.review', 'mailbot.qa.2') {
            $r = Run 'teardown.ps1' @('-Serial', $S, '-Gradle') @{ DEV_SYNC_SEAT = $seat }
            CheckRun $r ($r.Code -eq 0 -and -not ($r.Log -match 'gradlew') -and $r.Out -match '-Gradle skipped: .*#2621') "teardown.ps1 -Gradle from the trusted copy (seat '$seat') runs neither the checked-out branch's wrapper nor the enclosing repository's"
        }
        Remove-Item Env:DEV_SYNC_SEAT -ErrorAction SilentlyContinue
        $r = Run 'teardown.ps1' @('-Serial', $S, '-Gradle') @{ QA_GRADLEW = (Join-Path $dir 'gradlew.cmd') }
        CheckRun $r ($r.Code -eq 0 -and ($r.Log -contains 'gradlew --stop') -and -not ($r.Log -match 'branch-gradlew|other-gradlew')) 'teardown.ps1 -Gradle from the trusted copy still stops the wrapper QA_GRADLEW names'
        Remove-Item Env:QA_GRADLEW -ErrorAction SilentlyContinue
    } finally { Pop-Location }
    Push-Location -LiteralPath $noRepo
    try {
        $r = Run 'modes.ps1' @('-Serial', $S, '-Shot', 'inbox', '-Pr', '5', '-Sha', $sha)
        CheckRun $r ($r.Code -eq 2 -and $r.Out -match 'not inside the repository') 'modes.ps1 from the trusted copy outside any checkout is refused and asks for -OutDir'
    } finally { Pop-Location }
} finally {
    $qa = $qaBefore
    if ($null -ne $ceilingBefore) { $env:GIT_CEILING_DIRECTORIES = $ceilingBefore } else { Remove-Item Env:GIT_CEILING_DIRECTORIES -ErrorAction SilentlyContinue }
    if ($null -ne $seatBefore) { $env:DEV_SYNC_SEAT = $seatBefore } else { Remove-Item Env:DEV_SYNC_SEAT -ErrorAction SilentlyContinue }
}

# ---- no helper names another package
$names = @(Get-ChildItem -LiteralPath $qa -Filter *.ps1 | ForEach-Object { Get-Content -LiteralPath $_.FullName } | Select-String -CaseSensitive -Pattern '\b(?:com|org|net)\.[a-z]+\.[a-z.]+|app\.mailcrane\.[a-z]+(?:\.[a-z]+)*' -AllMatches | ForEach-Object { $_.Matches.Value } | Sort-Object -Unique)
# navmode.ps1 (#3070) names the two system navigation-bar overlays it switches between; they are overlays, not apps.
# The QA sharer (#3070, a separate debug-only app) is the only other app named. Nothing else may be named.
$overlays = '^com\.android\.internal\.systemui\.navbar\.(threebutton|gestural)$'
Check ((@($names | Where-Object { $_ -notmatch '^app\.mailcrane\.(debug|qasharer)$' -and $_ -notmatch $overlays }).Count -eq 0)) "no helper names a package but app.mailcrane.debug, the QA sharer and navmode's two overlays (found: $($names -join ', '))"
# The QA sharer is started by share.ps1 -Links alone.
$sharerNamers = @(Get-ChildItem -LiteralPath $qa -Filter *.ps1 | Where-Object { (Get-Content -LiteralPath $_.FullName -Raw) -cmatch 'app\.mailcrane\.qasharer' } | ForEach-Object { $_.Name })
Check (($sharerNamers -join ',') -ceq 'share.ps1') "only share.ps1 names app.mailcrane.qasharer (found in: $($sharerNamers -join ', '))"
$navOnly = @(Get-ChildItem -LiteralPath $qa -Filter *.ps1 | Where-Object { $_.Name -ne 'navmode.ps1' -and (Get-Content -Raw -LiteralPath $_.FullName) -match 'systemui\.navbar' })
Check ($navOnly.Count -eq 0) "only navmode.ps1 names the navigation-bar overlays (found in: $($navOnly.Name -join ', '))"


Complete-QaTest
