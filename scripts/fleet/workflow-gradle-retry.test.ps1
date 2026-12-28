<#
.SYNOPSIS
Checks release.yml's Gradle step and scripts/ci/gradle-retry.sh (#2688).
.DESCRIPTION
Part 1 reads release.yml as text: the nightly path calls scripts/ci/gradle-retry.sh, any other run calls
./gradlew directly, once; the flag and the three Gradle tasks are unchanged; the step has no continue-on-error.
Part 2 runs the script under bash with a fake gradlew that counts its calls and prints a fixed log excerpt
(the plugin message of run 50989670540, a Kotlin error line from a CI log): a resolution error is retried once,
a real failure never, two resolution failures end with the second run's code. Without bash, part 2 is skipped
with a notice.
.EXAMPLE
scripts/fleet/workflow-gradle-retry.test.ps1
Prints "ok" and exits 0, or the failed checks and exits 1.
#>
$ErrorActionPreference = 'Stop'
$failed = 0
function Check([bool] $Ok, [string] $What) {
    if ($Ok) { return }
    Write-Host "FAIL: $What" -ForegroundColor Red
    $script:failed++
}
$root = (Resolve-Path (Join-Path $PSScriptRoot '..\..')).Path

# Part 1: release.yml as text.
$text = [IO.File]::ReadAllText((Join-Path $root '.github/workflows/release.yml')) -replace "`r", ''
$m = [regex]::Match($text, '(?ms)^      - name: Build the unsigned release APK and AAB\s*$(.*?)(?=^      - name: |\z)')
Check $m.Success 'release.yml has the step "Build the unsigned release APK and AAB"'
$step = $m.Groups[1].Value
$retryCall = [regex]::Matches($step, '(?m)^(\s*)(GRADLE_RETRY_429_FLOORS=\S+ )?(bash )?(\.\./)?scripts/ci/gradle-retry\.sh\b.*$')
$retryCall = @($retryCall | Where-Object { $_.Value -match 'gradle-retry\.sh' })
Check ($retryCall.Count -eq 1) 'the step calls scripts/ci/gradle-retry.sh exactly once'
Check ($step -match '(?m)^\s*if \[ "\$NIGHTLY" = true \]; then\s*\n\s*GRADLE_RETRY_429_FLOORS=120,300 bash \.\./scripts/ci/gradle-retry\.sh \d+ -- \./gradlew ') 'the retry is called only inside "if NIGHTLY = true", with the 429 floors (#3134)'
Check ($step -match '(?m)^\s*else\s*\n\s*\./gradlew --no-daemon "\$\{crypto_ui\[@\]\}" assembleRelease bundleRelease checkFreeDependencies\s*\n\s*fi') 'the non-nightly path runs ./gradlew directly, once'
Check ($step -match 'crypto_ui=\(-PmailcraneNightlyCryptoUi=true\)') 'the crypto_ui flag is unchanged'
Check ([regex]::Matches($step, 'assembleRelease bundleRelease checkFreeDependencies').Count -eq 2) 'the three Gradle tasks appear on both paths'
Check ($step -notmatch 'continue-on-error') 'the step has no continue-on-error'

# The nightly's first Gradle run is the cargo xtask ci step (run 50989670540 failed there): it retries too, in
# the nightly only; and ci.yml's pick step runs this test for a change to the script alone (#1988).
$x = [regex]::Match($text, '(?ms)^      - name: cargo xtask ci\s*$(.*?)(?=^      - name: |^      # |\z)')
Check ($x.Success -and $x.Groups[1].Value -match 'if \[ "\$NIGHTLY" = true \]; then\s*\n\s*rc=0\s*\n\s*cargo xtask ci --strict --skip android \|\| rc=\$\?\s*\n\s*GRADLE_RETRY_429_FLOORS=120,300 bash scripts/ci/gradle-retry\.sh \d+ -- cargo xtask ci --strict --only android \|\| rc=\$\?\s*\n\s*exit "\$rc"\s*\n\s*else\s*\n\s*cargo xtask ci --strict\s*\n\s*fi') 'the cargo xtask ci step retries only in the nightly, and only its android step (#3134)'
$ci = [IO.File]::ReadAllText((Join-Path $root '.github/workflows/ci.yml')) -replace "`r", ''
$iRetry = $ci.IndexOf('scripts/ci/gradle-retry.sh) other=true; fleet_reads=true ;;')
$iGlob = $ci.IndexOf('scripts/*.md | scripts/*.ps1 | scripts/*.sh')
Check ($iRetry -gt 0 -and $iRetry -lt $iGlob) "ci.yml's pick step has an explicit gradle-retry.sh case before the scripts/*.sh glob"

# The android-test job of ci.yml and of its twin cache-warm.yml (#2720): one call of the script, no continue-on-error,
# the env block kept.
$warm = [IO.File]::ReadAllText((Join-Path $root '.github/workflows/cache-warm.yml')) -replace "`r", ''
foreach ($pair in @(@('ci.yml', $ci), @('cache-warm.yml', $warm))) {
    $name = $pair[0]
    $j = [regex]::Match($pair[1], '(?ms)^  android-test:\s*$(.*?)(?=^  \S|\z)')
    Check $j.Success "$name has an android-test job"
    $job = $j.Groups[1].Value
    Check ([regex]::Matches($job, '(?m)^\s*- run: .*gradle-retry\.sh').Count -eq 1) "$name android-test calls gradle-retry.sh once"
    Check ($job -match '(?m)^      - run: bash scripts/ci/gradle-retry\.sh \d+ -- cargo xtask ci --strict --only android-test\s*\n\s+env:\s*\n\s+ANDROID_NDK_HOME:') "$name android-test wraps cargo xtask ci --only android-test and keeps its env"
    Check ($job -notmatch 'continue-on-error') "$name android-test has no continue-on-error"
}

# android-apk (ci.yml only; cache-warm.yml has no such job) downloads the unit-test classpath too (#2720): wrapped the same way.
$ja = [regex]::Match($ci, '(?ms)^  android-apk:\s*$(.*?)(?=^  \S|\z)')
Check $ja.Success 'ci.yml has an android-apk job'
Check ([regex]::Matches($ja.Groups[1].Value, '(?m)^\s*- run: .*gradle-retry\.sh').Count -eq 1) 'ci.yml android-apk calls gradle-retry.sh once'
Check ($ja.Groups[1].Value -match '(?m)^      - run: bash scripts/ci/gradle-retry\.sh \d+ -- cargo xtask ci --strict --only android-apk\s*\n\s+env:\s*\n\s+ANDROID_NDK_HOME:') 'ci.yml android-apk wraps cargo xtask ci --only android-apk and keeps its env'
Check ($ja.Groups[1].Value -notmatch 'continue-on-error') 'ci.yml android-apk has no continue-on-error'

# Every `--only android-*` step in both workflows goes through the wrapper (#2745); android-release keeps its env block.
foreach ($pair in @(@('ci.yml', $ci), @('cache-warm.yml', $warm))) {
    foreach ($l in ($pair[1] -split "`n")) {
        if ($l -match 'cargo xtask ci .*--only android-' -and $l -notmatch '^\s*#') {
            Check ($l -match 'bash scripts/ci/gradle-retry\.sh \d+ -- cargo xtask ci') "$($pair[0]): step not wrapped in gradle-retry.sh: $($l.Trim())"
        }
    }
    foreach ($t in @('android-lint', 'android-test')) {
        Check ($pair[1] -match "gradle-retry\.sh \d+ -- cargo xtask ci --strict --only $t\b") "$($pair[0]) wraps $t"
    }
}
Check ($ci -match 'gradle-retry\.sh 60 -- cargo xtask ci --strict --only android-release\s*\n\s+env:\s*\n\s+ANDROID_NDK_HOME:') 'ci.yml wraps android-release and keeps its env'
foreach ($pair in @(@('ci.yml', $ci), @('cache-warm.yml', $warm))) {
    $all = [regex]::Matches($pair[1], '(?m)^[^#\n]*--only android-').Count
    $wrapped = [regex]::Matches($pair[1], '(?m)^[^#\n]*gradle-retry\.sh \d+ -- cargo xtask ci [^\n]*--only android-').Count
    Check ($all -eq $wrapped) "$($pair[0]): $all --only android-* uses, $wrapped wrapped"
}

# Every wrapped android step of ci.yml (4) and cache-warm.yml (2) waits out a 429 with the nightly's floors (#3197):
# its env block holds GRADLE_RETRY_429_FLOORS with the value release.yml's nightly passes (#3134), not one taken from
# the files under test.
$nightly = [regex]::Matches($text, 'GRADLE_RETRY_429_FLOORS=(\S+) bash ')
$floors = @($nightly | ForEach-Object { $_.Groups[1].Value } | Select-Object -Unique)
Check ($nightly.Count -ge 2 -and $floors.Count -eq 1) "release.yml's nightly passes one floors value (got $($floors -join ' | '))"
$want = 'GRADLE_RETRY_429_FLOORS: "' + $floors[0] + '"'
foreach ($spec in @(@('ci.yml', $ci, 4), @('cache-warm.yml', $warm, 2))) {
    $name = $spec[0]
    $steps = [regex]::Matches($spec[1], '(?m)^[^#\n]*gradle-retry\.sh \d+ -- cargo xtask ci [^\n]*--only (android-[a-z]+)[^\n]*\n( +)env:[ ]*\n((?:\2 +\S[^\n]*\n)*)')
    $wrapped = [regex]::Matches($spec[1], '(?m)^[^#\n]*gradle-retry\.sh \d+ -- cargo xtask ci [^\n]*--only android-').Count
    Check ($steps.Count -eq $spec[2] -and $wrapped -eq $spec[2]) "$name has $($spec[2]) wrapped android steps with an env block (got $($steps.Count) with env, $wrapped wrapped)"
    foreach ($s in $steps) {
        $envLines = @($s.Groups[3].Value -split "`n" | ForEach-Object { $_.Trim() } | Where-Object { $_ })
        Check ($envLines -contains $want) "${name}: the $($s.Groups[1].Value) step sets $want in its env block"
    }
}

# Part 2: the script, with a fake gradlew.
$bash = @(Get-Command bash -ErrorAction SilentlyContinue | Select-Object -First 1 -ExpandProperty Source)
if (-not $bash) {
    Write-Host "note: bash missing; the script's own checks are skipped" -ForegroundColor Yellow
} else {
    $tmp = Join-Path ([IO.Path]::GetTempPath()) ("gradle-retry-" + [guid]::NewGuid().ToString('N'))
    $null = New-Item -ItemType Directory -Path $tmp -Force
    function ToBash([string] $p) {
        $p = $p -replace '\\', '/'
        if ($p -match '^([A-Za-z]):(.*)$') { $p = '/' + $Matches[1].ToLower() + $Matches[2] }
        $p
    }
    $scriptPath = ToBash (Join-Path $root 'scripts/ci/gradle-retry.sh')
    # The fake: counts its calls in $FIX/count, prints $FIX/out<n>.txt and exits with the number in $FIX/code<n>.
    [IO.File]::WriteAllText("$tmp/gradlew", (@'
#!/bin/sh
n=$(cat "$FIX/count" 2>/dev/null || echo 0)
n=$((n + 1))
echo "$n" > "$FIX/count"
echo "$*" >> "$FIX/args"
[ -f "$FIX/out$n.txt" ] && cat "$FIX/out$n.txt"
[ -f "$FIX/code$n" ] && exit "$(cat "$FIX/code$n")"
exit 0
'@ -replace "`r", ''))
    $null = New-Item -ItemType Directory -Path "$tmp/bin" -Force
    # A fake sleep: records the wait it was asked for, so the default of 30 s costs no time.
    [IO.File]::WriteAllText("$tmp/bin/sleep", ('#!/bin/sh' + "`n" + 'echo "$1" >> "$FIX/slept"' + "`n"))
    $plugin = "FAILURE: Build failed with an exception.`n* What went wrong:`nPlugin [id: 'org.jetbrains.kotlin.plugin.compose', version: '2.4.21'] was not found in any of the following sources:`n"
    $kotlin = "e: file:///work/android/app/src/main/kotlin/app/mailcrane/Foo.kt:3:5 Unresolved reference: Bar`n"
    function Run-Retry([string] $Name, [string[]] $Outs, [int[]] $Codes, [string] $WaitArg = '0', [switch] $NoWait, [string] $Floors = '') {
        $fix = "$tmp/$Name"
        $null = New-Item -ItemType Directory -Path $fix -Force
        for ($i = 0; $i -lt $Outs.Count; $i++) {
            [IO.File]::WriteAllText("$fix/out$($i + 1).txt", $Outs[$i])
            [IO.File]::WriteAllText("$fix/code$($i + 1)", "$($Codes[$i])")
        }
        $waitPart = if ($NoWait) { '' } else { "$WaitArg " }
        $floorPart = if ($Floors) { "export GRADLE_RETRY_429_FLOORS='$Floors'`n" } else { '' }
        $sh = "${floorPart}export FIX='$(ToBash $fix)' PATH='$(ToBash $tmp)/bin':`$PATH`nbash '$scriptPath' ${waitPart}-- '$(ToBash $tmp)/gradlew' --no-daemon assembleRelease`n"
        [IO.File]::WriteAllText("$fix/run.sh", ($sh -replace "`r", ''))
        $old = $ErrorActionPreference
        $ErrorActionPreference = 'Continue'
        $out = & $bash "$fix/run.sh" 2>&1 | Out-String
        $code = $LASTEXITCODE
        $ErrorActionPreference = $old
        $count = if (Test-Path "$fix/count") { [int](Get-Content "$fix/count" -Raw).Trim() } else { 0 }
        [pscustomobject]@{ Code = $code; Out = $out; Count = $count }
    }
    $warn = '::warning title=Gradle resolution error::retrying once after 0 s'

    $r = Run-Retry 'plugin-then-ok' @($plugin, "BUILD SUCCESSFUL`n") @(1, 0)
    Check ($r.Code -eq 0 -and $r.Count -eq 2) "plugin-not-found then success: exit 0, two runs (got $($r.Code), $($r.Count))"
    Check ($r.Out -match [regex]::Escape($warn)) 'the retry prints the warning line'

    $r = Run-Retry 'kotlin' @($kotlin) @(1)
    Check ($r.Code -eq 1 -and $r.Count -eq 1 -and $r.Out -notmatch '::warning') "a Kotlin error: one run, exit 1, no warning (got $($r.Code), $($r.Count))"

    $both = "Could not resolve com.example:lib:1.0`n> Task :app:compileReleaseKotlin FAILED`n"
    $r = Run-Retry 'both' @($both) @(1)
    Check ($r.Code -eq 1 -and $r.Count -eq 1 -and $r.Out -notmatch '::warning') 'a failed compile task with no download cause: runs once'

    $timeout = "> Task :app:compileReleaseKotlin FAILED`nFAILURE: Build failed with an exception.`n* What went wrong:`nExecution failed for task ':app:compileReleaseKotlin'.`n> Could not resolve all files for configuration ':app:releaseCompileClasspath'.`n   > Could not download foo.jar (com.example:foo:1.0)`n      > Could not GET 'https://repo.example/foo.jar'.`n         > Read timed out`n"
    $r = Run-Retry 'classpath-timeout' @($timeout, "BUILD SUCCESSFUL`n") @(1, 0)
    Check ($r.Code -eq 0 -and $r.Count -eq 2) "a classpath download timeout under a compile FAILED line is retried (got $($r.Code), $($r.Count))"

    $r = Run-Retry 'timeout-plus-error' @($timeout + $kotlin) @(1)
    Check ($r.Code -eq 1 -and $r.Count -eq 1) 'a compiler error line beside that timeout log: runs once (hard markers win)'

    $cargo = "Could not resolve host`ntest result: FAILED. 1 passed; 1 failed`n"
    $r = Run-Retry 'cargo-test' @($cargo) @(1)
    Check ($r.Code -eq 1 -and $r.Count -eq 1) 'a cargo test failure is never retried'

    $tests = "Could not GET 'https://repo.example/x'`n> Task :app:testDebugUnitTest FAILED`nThere were failing tests. See the report`n"
    $r = Run-Retry 'tests' @($tests) @(1)
    Check ($r.Code -eq 1 -and $r.Count -eq 1) 'a --continue log with a resolution and a test failure: runs once'

    $r = Run-Retry 'twice' @($plugin, $plugin) @(1, 3)
    Check ($r.Code -eq 3 -and $r.Count -eq 2) "two resolution failures: two runs, the second run's exit code (got $($r.Code), $($r.Count))"

    # The failed log of run 51074535290 (job 157703624580), android-test: a 429 from Maven Central while resolving roborazzi.
    $r429 = "> Task :app:mergeDebugUnitTestManifest FAILED`nFAILURE: Build failed with an exception.`n* What went wrong:`nExecution failed for task ':app:mergeDebugUnitTestManifest'.`n> Could not resolve all files for configuration ':app:debugUnitTestRuntimeClasspath'.`n   > Could not download roborazzi-1.79.0.aar (io.github.takahirom.roborazzi:roborazzi:1.79.0)`n      > Could not get resource 'https://repo.maven.apache.org/maven2/io/github/takahirom/roborazzi/roborazzi/1.79.0/roborazzi-1.79.0.aar'.`n         > Could not GET 'https://repo.maven.apache.org/maven2/io/github/takahirom/roborazzi/roborazzi/1.79.0/roborazzi-1.79.0.aar'. Received status code 429 from server: Too Many Requests`n"
    $r = Run-Retry 'status429' @($r429, "BUILD SUCCESSFUL`n") @(1, 0)
    Check ($r.Code -eq 0 -and $r.Count -eq 2) "a 429 while resolving roborazzi is retried once (got $($r.Code), $($r.Count))"
    $r = Run-Retry 'status429-always' @($r429, $r429, $r429, $r429) @(1, 1, 1, 7)
    Check ($r.Code -eq 1 -and $r.Count -eq 3) "a 429 every time: three runs, no fourth, the third run's exit code (got $($r.Code), $($r.Count))"
    Check ($r.Out -match '429 from the repository, retrying after 0 s' -and $r.Out -match '429 again, retrying after 0 s') 'a 429 prints its own two warnings'
    $r = Run-Retry 'status429-plain' @($r429, $r429, $r429) @(1, 1, 5) '10'
    $slept = @((Get-Content "$tmp/status429-plain/slept") | ForEach-Object { $_.Trim() })
    Check ($slept.Count -eq 2 -and $slept[0] -eq '10' -and $slept[1] -eq '20') "with no floors set, the waits are N then 2N (got $($slept -join ','))"
    $r = Run-Retry 'status429-waits' @($r429, $r429, $r429) @(1, 1, 5) '10' -Floors '120,300'
    $slept = @((Get-Content "$tmp/status429-waits/slept") | ForEach-Object { $_.Trim() })
    Check ($r.Code -eq 5 -and $slept.Count -eq 2 -and $slept[0] -eq '120' -and $slept[1] -eq '300') "with the nightly's floors, a 429 waits at least 120 s, then at least 300 s (#3134; got $($slept -join ','))"
    Check ($r.Out -match '::error title=Gradle resolution error::429 from the repository on all three attempts') 'a 429 on the last attempt is named in the error line'
    $r = Run-Retry 'status429-long' @($r429, $r429, $r429) @(1, 1, 1) '200' -Floors '120,300'
    $slept = @((Get-Content "$tmp/status429-long/slept") | ForEach-Object { $_.Trim() })
    Check ($slept.Count -eq 2 -and $slept[0] -eq '200' -and $slept[1] -eq '400') "a wait above the floors is kept: N then 2N (got $($slept -join ','))"
    $r = Run-Retry 'non429-wait' @($plugin, "ok`n") @(1, 0) '10' -Floors '120,300'
    Check ((Get-Content "$tmp/non429-wait/slept" -Raw).Trim() -eq '10') 'a resolution error that is not a 429 keeps the wait it is given'
    $r = Run-Retry 'floors-bad' @("ok`n") @(0) '0' -Floors '120'
    Check ($r.Code -eq 2 -and $r.Count -eq 0) 'floors without a comma are refused before anything runs'
    $r = Run-Retry 'status429-last-kotlin' @($r429, $r429, $kotlin) @(1, 1, 1)
    Check ($r.Code -eq 1 -and $r.Out -notmatch '::error title=Gradle resolution error::429') 'a real failure on the last attempt is not reported as a 429'
    $r = Run-Retry 'status429-third-ok' @($r429, $r429, "BUILD SUCCESSFUL`n") @(1, 1, 0)
    Check ($r.Code -eq 0 -and $r.Count -eq 3) 'a 429 on attempt 2 followed by success on attempt 3: exit 0, three runs'
    $r = Run-Retry 'status429-then-kotlin' @($r429, $kotlin) @(1, 1)
    Check ($r.Code -eq 1 -and $r.Count -eq 2) 'a 429, then a real compile error on attempt 2: no third attempt'
    $r = Run-Retry 'status429-then-plugin' @($r429, $plugin, "ok`n") @(1, 1, 0)
    Check ($r.Code -eq 1 -and $r.Count -eq 2) 'a 429, then a non-429 resolution error on attempt 2: no third attempt'
    $r = Run-Retry 'status429-hard' @($r429 + $kotlin) @(1)
    Check ($r.Code -eq 1 -and $r.Count -eq 1) 'a 429 beside a hard marker: not retried'
    $crlf429 = $r429.Replace("`n", "`r`n")
    $r = Run-Retry 'status429-crlf' @($crlf429, $crlf429, "ok`r`n") @(1, 1, 0)
    Check ($r.Code -eq 0 -and $r.Count -eq 3) 'a CRLF 429 log gets three attempts'
    $toomany = "Could not GET 'https://repo.example/x'. Too Many Requests`n"
    $r = Run-Retry 'toomany' @($toomany, $toomany, "ok`n") @(1, 1, 0)
    Check ($r.Code -eq 0 -and $r.Count -eq 3) 'the words Too Many Requests alone also count as a rate limit'
    $r = Run-Retry 'non429-twice' @($plugin, $plugin, "ok`n") @(1, 1, 0)
    Check ($r.Code -eq 1 -and $r.Count -eq 2) 'a non-429 resolution error keeps exactly one retry'
    $shot = "Could not GET 'https://repo.example/x'`n> Task :app:verifyRoborazziDebug FAILED`nThere were failing tests. See the report`n"
    $r = Run-Retry 'screenshot-diff' @($shot) @(1)
    Check ($r.Code -eq 1 -and $r.Count -eq 1) 'a screenshot-diff failure is never retried'

    $r = Run-Retry 'unknown' @("Something odd happened`n") @(1)
    Check ($r.Code -eq 1 -and $r.Count -eq 1) 'an unknown error text: runs once'

    $r = Run-Retry 'ok' @("BUILD SUCCESSFUL`n") @(0) '30'
    Check ($r.Code -eq 0 -and $r.Count -eq 1 -and $r.Out -notmatch '::warning') 'success on call 1: one run, no wait, no warning'

    $r = Run-Retry 'crlf' @($plugin.Replace("`n", "`r`n"), "ok`r`n") @(1, 0)
    Check ($r.Code -eq 0 -and $r.Count -eq 2) 'a CRLF log is classified the same'

    $r = Run-Retry 'crlf-kotlin' @("Could not resolve x`r`n" + $kotlin.Replace("`n", "`r`n")) @(1)
    Check ($r.Code -eq 1 -and $r.Count -eq 1) 'a CRLF Kotlin error beside a resolution line: runs once'

    $r = Run-Retry 'nonnumeric' @($plugin) @(1) 'abc'
    Check ($r.Code -eq 2 -and $r.Count -eq 0) 'a non-numeric wait is refused, nothing runs'

    $r = Run-Retry 'nowait' @($plugin, "ok`n") @(1, 0) -NoWait
    Check ($r.Code -eq 0 -and $r.Count -eq 2 -and $r.Out -match 'retrying once after 30 s' -and (Get-Content "$tmp/nowait/slept" -Raw).Trim() -eq '30') 'no wait given: the default is 30 s'

    Remove-Item $tmp -Recurse -Force -ErrorAction SilentlyContinue
}

if ($failed -gt 0) { exit 1 }
Write-Host 'ok'
