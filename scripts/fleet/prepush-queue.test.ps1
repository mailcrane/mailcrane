<#
.SYNOPSIS
Tests prepush-queue.ps1 and prepush.sh's twin check (#1051, rule 130) with a fake gh: a queued run blocks
the push, naming rule 130 and the run's URL; in_progress and completed pass; -Force and
MAILCRANE_PREPUSH_FORCE=1 pass; a gh that can't be read passes with a note.
#>
$failed = 0
function Check([bool] $Ok, [string] $What) { if (-not $Ok) { Write-Host "FAIL: $What" -ForegroundColor Red; $script:failed++ } }

$dir = Join-Path ([IO.Path]::GetTempPath()) "prepush-queue-test-$PID"
New-Item -ItemType Directory -Force -Path $dir | Out-Null
$url = 'https://github.com/mailcrane/mailcrane/actions/runs/42'
# PowerShell's fake gh: the CI run's status from FAKE_STATUS ('fail': gh fails). Asked without
# --workflow ci.yml, it answers like GitHub does then: the newest run of any workflow, a completed QA gate
# run, so a guard that leaves the filter out would wrongly let a queued CI run's push through.
$fake = Join-Path $dir 'gh.ps1'
Set-Content -LiteralPath $fake -Encoding utf8 -Value @"
if (`$env:FAKE_STATUS -eq 'fail') { Write-Error -Message 'HTTP 404: Not Found'; exit 1 }
if ((`$args -join ' ') -notmatch '--workflow ci\.yml') { '[{"status":"completed","url":"https://example.invalid/qa-gate"}]'; exit 0 }
'[{"status":"' + `$env:FAKE_STATUS + '","url":"$url"}]'
exit 0
"@
$script = Join-Path $PSScriptRoot 'prepush-queue.ps1'
function Invoke-Queue([string] $Status, [string[]] $Extra = @(), [string] $ForceEnv = '') {
    $env:PREPUSH_GH = $fake
    $env:FAKE_STATUS = $Status
    if ($ForceEnv) { $env:MAILCRANE_PREPUSH_FORCE = $ForceEnv } else { Remove-Item Env:MAILCRANE_PREPUSH_FORCE -ErrorAction SilentlyContinue }
    $out = (& powershell.exe -NoProfile -ExecutionPolicy Bypass -File $script -Branch 'some-branch' @Extra 2>&1 | ForEach-Object { "$_" }) -join "`n"
    [pscustomobject]@{ Code = $LASTEXITCODE; Out = $out }
}

try {
    $r = Invoke-Queue 'queued'
    Check ($r.Code -eq 1 -and $r.Out -match 'refused \(rule 130\)' -and $r.Out -match [regex]::Escape($url)) "a queued run blocks, naming rule 130 and the run (exit $($r.Code)): $($r.Out)"
    foreach ($s in 'pending', 'waiting', 'requested') {
        $r = Invoke-Queue $s
        Check ($r.Code -eq 1) "a $s run blocks too (exit $($r.Code))"
    }
    foreach ($s in 'in_progress', 'completed') {
        $r = Invoke-Queue $s
        Check ($r.Code -eq 0 -and $r.Out -notmatch 'refused') "a $s run doesn't block (exit $($r.Code)): $($r.Out)"
    }
    $r = Invoke-Queue 'queued' @('-Force')
    Check ($r.Code -eq 0 -and $r.Out -match 'skipped') "-Force lets the push through (exit $($r.Code))"
    $r = Invoke-Queue 'queued' @() '1'
    Check ($r.Code -eq 0) "MAILCRANE_PREPUSH_FORCE=1 lets the push through (exit $($r.Code))"
    $r = Invoke-Queue 'fail'
    Check ($r.Code -eq 0 -and $r.Out -match "couldn't read") "a gh that can't be read doesn't block (exit $($r.Code)): $($r.Out)"

    # prepush.sh's twin check, in bash, with a fake gh that answers --jq's line.
    $gitExe = (Get-Command git -ErrorAction SilentlyContinue).Source
    $bash = $null
    if ($gitExe) {
        $up = Split-Path $gitExe -Parent
        for ($i = 0; $i -lt 4 -and $up -and -not $bash; $i++) {
            $bash = @((Join-Path $up 'bin\bash.exe'), (Join-Path $up 'usr\bin\bash.exe')) | Where-Object { Test-Path $_ } | Select-Object -First 1
            $up = Split-Path $up -Parent
        }
    }
    if ($bash) {
        $sh = [IO.File]::ReadAllText((Join-Path $PSScriptRoot 'prepush.sh')) -replace "`r", ''
        $start = $sh.IndexOf('if [ "${MAILCRANE_PREPUSH_FORCE:-}" != 1 ]; then')
        $end = $sh.IndexOf("`nfi`n", $start) + 4
        $found = $start -ge 0 -and $end -gt $start
        Check $found "prepush.sh has the queued-run check"

    }
    if ($bash -and $found) {
        $check = $sh.Substring($start, $end - $start)
        $unix = $dir -replace '\\', '/'
        [IO.File]::WriteAllText("$dir\shgh", "#!/bin/bash`ncase `"`$FAKE_STATUS`" in fail) exit 1 ;; esac`ncase `" `$* `" in *' --workflow ci.yml '*) ;; *) echo 'completed https://example.invalid/qa-gate'; exit 0 ;; esac`necho `"`$FAKE_STATUS $url`"`n", (New-Object Text.UTF8Encoding $false))
        [IO.File]::WriteAllText("$dir\check.sh", "git() { echo some-branch; }`n" + $check + "echo PASSED`n", (New-Object Text.UTF8Encoding $false))
        foreach ($case in @(@('queued', '', 1), @('in_progress', '', 0), @('completed', '', 0), @('queued', '1', 0), @('fail', '', 0))) {
            $env:FAKE_STATUS = $case[0]
            if ($case[1]) { $env:MAILCRANE_PREPUSH_FORCE = $case[1] } else { Remove-Item Env:MAILCRANE_PREPUSH_FORCE -ErrorAction SilentlyContinue }
            $env:PREPUSH_GH = "$unix/shgh"
            $savedPref = $ErrorActionPreference
            $ErrorActionPreference = 'Continue'
            $out = (& $bash -c "chmod +x '$unix/shgh'; sh '$unix/check.sh' < /dev/null" 2>&1 | ForEach-Object { "$_" }) -join "`n"
            $code = $LASTEXITCODE
            $ErrorActionPreference = $savedPref
            $want = $case[2]
            $ok = if ($want -eq 1) { $code -eq 1 -and $out -match 'refused \(rule 130\)' -and $out -match [regex]::Escape($url) } else { $code -eq 0 -and $out -match 'PASSED' }
            Check $ok "prepush.sh: $($case[0])$(if ($case[1]) { ' with MAILCRANE_PREPUSH_FORCE=1' }) -> $(if ($want) { 'refused' } else { 'passes' }) (exit $code): $out"
        }
        # As the git hook: the refs on stdin decide. A tag or a deletion checks nothing; a pushed branch
        # is checked by its own name, not the checked-out one (some-branch, whose run is queued).
        $env:FAKE_STATUS = 'queued'
        Remove-Item Env:MAILCRANE_PREPUSH_FORCE -ErrorAction SilentlyContinue
        $zero = '0' * 40
        $sha = 'a' * 40
        foreach ($case in @(
                @("refs/tags/v1 $sha refs/tags/v1 $zero", 0, 'a tag push checks nothing'),
                @("(delete) $zero refs/heads/old $sha", 0, 'a branch deletion checks nothing'),
                @("refs/heads/x $sha refs/heads/other $zero", 1, 'a pushed branch is checked by its own name'))) {
            [IO.File]::WriteAllText("$dir\refs.txt", $case[0] + "`n", (New-Object Text.UTF8Encoding $false))
            $savedPref = $ErrorActionPreference
            $ErrorActionPreference = 'Continue'
            # As the new hook (MAILCRANE_PREPUSH_HOOK=1) and as one installed before #1146 (no mark): the same.
            $out = (& $bash -c "MAILCRANE_PREPUSH_HOOK=1 sh '$unix/check.sh' < '$unix/refs.txt'" 2>&1 | ForEach-Object { "$_" }) -join "`n"
            $old = (& $bash -c "sh '$unix/check.sh' < '$unix/refs.txt'" 2>&1 | ForEach-Object { "$_" }) -join "`n"
            $code = $LASTEXITCODE
            $ErrorActionPreference = $savedPref
            $ok = if ($case[1] -eq 1) { $code -eq 1 -and $out -match "refused \(rule 130\): other's" -and $old -match "refused \(rule 130\): other's" } else { $code -eq 0 -and $out -match 'PASSED' -and $old -match 'PASSED' }
            Check $ok "prepush.sh as the hook: $($case[2]) (exit $code): $out"
        }
        # #1146: run by hand (no arguments, or a base) with stdin a pipe that stays open, it waits at most 2 s for
        # refs, then checks the checked-out branch (some-branch, queued here). The writer is `sleep 8`, so the
        # pipeline itself always ends; the script prints how long it took: about 2 s, where a blocking read
        # would take the full 8. No process outlives the call, and a hard 60 s limit kills it (no CI hang).
        foreach ($args1 in @('', 'origin/main')) {
            $outFile = Join-Path $dir 'pipe-out.txt'
            $cmd = "start=`$(date +%s); sleep 8 | { sh '$unix/check.sh' $args1; echo `"code=`$? took=`$((`$(date +%s) - start))`"; }"
            $p = Start-Process -FilePath $bash -ArgumentList @('-c', "`"$($cmd -replace '"', '\"')`"") -NoNewWindow -PassThru -RedirectStandardOutput $outFile -RedirectStandardError (Join-Path $dir 'pipe-err.txt')
            if (-not $p.WaitForExit(60000)) { & taskkill /T /F /PID $p.Id 2>$null | Out-Null }
            $out = if (Test-Path -LiteralPath $outFile) { (Get-Content -Raw -LiteralPath $outFile) } else { '' }
            $took = if ($out -match 'took=(\d+)') { [int]$Matches[1] } else { 99 }
            Check ($out -match 'code=1' -and $took -le 5 -and $out -match "refused \(rule 130\): some-branch's") "prepush.sh by hand$(if ($args1) { " ($args1)" }) with an open stdin pipe doesn't wait on it (took $took s of the writer's 8): $out"
        }
    } elseif (-not $bash) {
        Write-Host 'prepush.sh check not run: no Git bash here.'
    }
} finally {
    Remove-Item Env:PREPUSH_GH, Env:FAKE_STATUS, Env:MAILCRANE_PREPUSH_FORCE -ErrorAction SilentlyContinue
    Remove-Item -Recurse -Force -LiteralPath $dir -ErrorAction SilentlyContinue
}
if ($failed -gt 0) { Write-Host "$failed check(s) failed"; exit 1 }
Write-Host 'all checks passed'
exit 0
