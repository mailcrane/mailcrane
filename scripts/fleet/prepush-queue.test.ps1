<#
.SYNOPSIS
Tests prepush-queue.ps1 and prepush.sh's twin check (#1051, rule 130) with a fake gh: a queued run blocks
the push, naming rule 130 and the run's URL; in_progress and completed pass; -Force and
MAILCRANE_PREPUSH_FORCE=1 pass; a gh that can't be read passes with a note.
#>
. (Join-Path $PSScriptRoot 'git-clean-env.ps1')
$null = Clear-GitEnv   # a hook's GIT_DIR and friends would send this test's git calls to the real repository (#2392)
$failed = 0
function Check([bool] $Ok, [string] $What) { if (-not $Ok) { Write-Host "FAIL: $What" -ForegroundColor Red; $script:failed++ } }

# Run from inside the git hook, the shell has MAILCRANE_PREPUSH_HOOK=1: the check under test would then read
# stdin in full, as the hook does, and the by-hand cases below would test the hook's path instead.
Remove-Item Env:MAILCRANE_PREPUSH_HOOK -ErrorAction SilentlyContinue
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

    # #2291: each forced use appends one line "<time> <seat> <branch> <head>"; an unforced push appends nothing.
    $logFile = Join-Path $dir 'logs\prepush-force.log'
    $env:DEV_SYNC_SEAT = 'mailbot.dev1'
    $headSha = "$(& git rev-parse HEAD)".Trim()
    $r = Invoke-Queue 'queued' @('-Force', '-LogFile', $logFile)
    $lines = @(if (Test-Path $logFile) { Get-Content $logFile })
    Check ($r.Code -eq 0 -and $lines.Count -eq 1 -and $lines[0] -match "^\d{4}-\d\d-\d\dT\d\d:\d\d:\d\dZ mailbot\.dev1 some-branch $headSha$") "-Force appends one line: time, seat, branch, head (got: $($lines -join ' | '))"
    $r = Invoke-Queue 'queued' @('-LogFile', $logFile) '1'
    Check ($r.Code -eq 0 -and @(Get-Content $logFile).Count -eq 2) "MAILCRANE_PREPUSH_FORCE=1 appends one more line, even in the same second (two lines)"
    $r = Invoke-Queue 'completed' @('-LogFile', $logFile)
    Check ($r.Code -eq 0 -and @(Get-Content $logFile).Count -eq 2) 'an unforced push appends nothing'
    $r = Invoke-Queue 'queued' @('-LogFile', $logFile)
    Check ($r.Code -eq 1 -and @(Get-Content $logFile).Count -eq 2) 'a refused push appends nothing'
    $env:DEV_SYNC_SEAT = "a seat`nwith spaces"
    $r = Invoke-Queue 'queued' @('-Force', '-LogFile', $logFile)
    Check ($r.Code -eq 0 -and (Get-Content $logFile)[-1] -match '^\S+ a_seat_with_spaces some-branch ') "a seat from the environment with spaces or a newline is one word (got $((Get-Content $logFile)[-1]))"
    # A failing write (the log's folder is a file) never stops the push.
    $blocked = Join-Path $dir 'blocked'
    Set-Content -LiteralPath $blocked -Value 'a file'
    $r = Invoke-Queue 'queued' @('-Force', '-LogFile', (Join-Path $blocked 'prepush-force.log'))
    Check ($r.Code -eq 0 -and $r.Out -match 'skipped') "a log that can't be written doesn't block the push (exit $($r.Code)): $($r.Out)"
    # Capped at the last 1000 lines.
    Set-Content -LiteralPath $logFile -Value (1..1005 | ForEach-Object { "old $_" })
    $r = Invoke-Queue 'queued' @('-Force', '-LogFile', $logFile)
    $lines = @(Get-Content $logFile)
    Check ($lines.Count -eq 1000 -and $lines[0] -eq 'old 7' -and $lines[-1] -match ' some-branch ') "the log is capped at 1000 lines, newest kept (got $($lines.Count), first '$($lines[0])')"
    Remove-Item Env:DEV_SYNC_SEAT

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
        # refs, then checks the checked-out branch (some-branch, queued here). Checked by order first, not a tight clock
        # (#1984): the writer holds the pipe open for up to 60 s by the clock and creates writer-closed just
        # before it lets go, so a read that waits for EOF can only end after that file exists. The script must
        # return while it doesn't exist yet. A read with a longer time limit (say `timeout 25`) would still come
        # first, so the script must also be done within 20 s: about 7 times the 2-3 s it takes here, and nearly
        # twice the 11 s a loaded CI runner took (process start-up under MSYS). Once the script returns, the
        # writer stops within a second, so a pass costs seconds. Each run has its own folder, and a hard 120 s
        # limit kills the lot (no CI hang).
        $pipeSh = @'
d=$1; shift
start=$(date +%s)
{
    while [ $(($(date +%s) - start)) -lt 60 ] && [ ! -e "$d/check-done" ]; do sleep 1; done
    : > "$d/writer-closed"
} | {
    sh "$d/check.sh" "$@"
    code=$?
    if [ -e "$d/writer-closed" ]; then order=after; else order=before; fi
    : > "$d/check-done"
    echo "code=$code order=$order took=$(($(date +%s) - start))"
}
'@
        [IO.File]::WriteAllText("$dir\pipe.sh", ($pipeSh -replace "`r", ''), (New-Object Text.UTF8Encoding $false))
        $n = 0
        foreach ($args1 in @('', 'origin/main')) {
            $n++
            $runDir = Join-Path $dir "pipe$n"
            New-Item -ItemType Directory -Force -Path $runDir | Out-Null
            $outFile = Join-Path $runDir 'out.txt'
            $errFile = Join-Path $runDir 'err.txt'
            $pipeArgs = @("`"$unix/pipe.sh`"", "`"$unix/pipe$n`"")
            if ($args1) { $pipeArgs += $args1 }
            Copy-Item -LiteralPath "$dir\check.sh" -Destination $runDir
            $p = Start-Process -FilePath $bash -ArgumentList $pipeArgs -NoNewWindow -PassThru -RedirectStandardOutput $outFile -RedirectStandardError $errFile
            if (-not $p.WaitForExit(120000)) { & taskkill /T /F /PID $p.Id 2>$null | Out-Null }
            $out = if (Test-Path -LiteralPath $outFile) { (Get-Content -Raw -LiteralPath $outFile) } else { '' }
            $err = if (Test-Path -LiteralPath $errFile) { (Get-Content -Raw -LiteralPath $errFile) } else { '' }
            $took = if ($out -match 'took=(\d+)') { [int]$Matches[1] } else { 999 }
            Check ($out -match 'code=1 order=before' -and $took -le 20 -and $out -match "refused \(rule 130\): some-branch's") "prepush.sh by hand$(if ($args1) { " ($args1)" }) with an open stdin pipe returns before the writer closes it, within 20 s (took $took s; the writer holds it up to 60): $out$(if ($err) { "`nstderr: $err" })"
        }

        # #2291: the hook's force branch, in a real repo and a linked worktree of it. The log goes in the
        # main checkout's .worktrees, one line per pushed branch; an unforced push, a tag push and a failing
        # write change nothing about the push.
        $repo = "$dir\forcerepo"
        $wt = "$dir\forcewt"
        $repoUnix = $repo -replace '\\', '/'
        $wtUnix = $wt -replace '\\', '/'
        $savedPref = $ErrorActionPreference
        $ErrorActionPreference = 'Continue'
        & git init -q $repo 2>&1 | Out-Null
        & git -C $repo -c user.name=t -c user.email=t@t commit -q --allow-empty -m init 2>&1 | Out-Null
        & git -C $repo worktree add -q --detach $wt 2>&1 | Out-Null
        $repoHead = "$(& git -C $repo rev-parse HEAD)".Trim()
        $logSh = "$repo\.worktrees\prepush-force.log"
        function Invoke-ForceBlock([string] $Where, [string] $Stdin, [string] $Force = '1', [string] $Seat = '') {
            $env:MAILCRANE_PREPUSH_FORCE = $Force
            if ($Seat) { $env:DEV_SYNC_SEAT = $Seat } else { Remove-Item Env:DEV_SYNC_SEAT -ErrorAction SilentlyContinue }
            [IO.File]::WriteAllText("$dir\force-refs.txt", $Stdin, (New-Object Text.UTF8Encoding $false))
            $o = (& $bash -c "cd '$Where' && MAILCRANE_PREPUSH_HOOK=1 sh '$unix/force.sh' < '$unix/force-refs.txt'" 2>&1 | ForEach-Object { "$_" }) -join "`n"
            [pscustomobject]@{ Code = $LASTEXITCODE; Out = $o }
        }
        # The block as it is, with real git (check.sh stubs git).
        [IO.File]::WriteAllText("$dir\force.sh", $check + "echo PASSED`n", (New-Object Text.UTF8Encoding $false))
        $env:FAKE_STATUS = 'completed'
        $sha1 = 'b' * 40
        $r = Invoke-ForceBlock $repoUnix "refs/heads/x $sha1 refs/heads/feature-1 $zero`n" -Seat 'mailbot.dev2'
        $lines = @(if (Test-Path $logSh) { Get-Content $logSh })
        Check ($r.Code -eq 0 -and $r.Out -match 'PASSED' -and $lines.Count -eq 1 -and $lines[0] -match "^\d{4}-\d\d-\d\dT\d\d:\d\d:\d\dZ mailbot\.dev2 feature-1 $sha1$") "prepush.sh: a forced hook push appends one line: time, seat, branch, head (exit $($r.Code); got: $($lines -join ' | '))"
        $r = Invoke-ForceBlock $wtUnix "refs/heads/x $sha1 refs/heads/feature-2 $zero`n"
        $lines = @(Get-Content $logSh)
        Check ($r.Code -eq 0 -and $lines.Count -eq 2 -and $lines[1] -match ' forcewt feature-2 ' -and -not (Test-Path "$wt\.worktrees")) "prepush.sh: from a linked worktree the line lands in the main checkout's log, seat = the folder name (got: $($lines -join ' | '))"
        $r = Invoke-ForceBlock $repoUnix ''
        $lines = @(Get-Content $logSh)
        Check ($r.Code -eq 0 -and $lines.Count -eq 3 -and $lines[2] -match " forcerepo \S+ $repoHead$") "prepush.sh: run by hand (no refs) logs the checked-out branch and HEAD (got: $($lines[-1]))"
        $r = Invoke-ForceBlock $repoUnix "refs/heads/x $sha1 refs/heads/two words $zero`n" -Seat "spa ce"
        $lines = @(Get-Content $logSh)
        Check ($r.Code -eq 0 -and $lines.Count -eq 4) "prepush.sh: a ref with spaces still logs one line (got $($lines.Count))"
        Check ($lines[3] -notmatch ' two ' -or $lines[3] -match ' spa_ce ') "prepush.sh: a seat with a space is one word (got: $($lines[3]))"
        $r = Invoke-ForceBlock $repoUnix "refs/tags/v1 $sha1 refs/tags/v1 $zero`n"
        Check ($r.Code -eq 0 -and @(Get-Content $logSh).Count -eq 4) 'prepush.sh: a forced tag push logs nothing (no branch)'
        $r = Invoke-ForceBlock $repoUnix "refs/heads/x $sha1 refs/heads/feature-1 $zero`n" -Force ''
        Check ($r.Code -eq 0 -and @(Get-Content $logSh).Count -eq 4) 'prepush.sh: an unforced push appends nothing'
        [IO.File]::WriteAllLines("$dir\many.txt", @(1..1005 | ForEach-Object { "old $_" }))
        Copy-Item "$dir\many.txt" $logSh -Force
        $r = Invoke-ForceBlock $repoUnix "refs/heads/x $sha1 refs/heads/feature-1 $zero`n"
        $lines = @(Get-Content $logSh)
        Check ($r.Code -eq 0 -and $lines.Count -eq 1000 -and $lines[0] -eq 'old 7') "prepush.sh: the log is capped at 1000 lines (got $($lines.Count))"
        # The .worktrees folder can't be made (a file stands there): the push still goes.
        Remove-Item -Recurse -Force "$repo\.worktrees"
        Set-Content -LiteralPath "$repo\.worktrees" -Value 'a file'
        $r = Invoke-ForceBlock $repoUnix "refs/heads/x $sha1 refs/heads/feature-1 $zero`n"
        Check ($r.Code -eq 0 -and $r.Out -match 'PASSED') "prepush.sh: a log that can't be written doesn't block the push (exit $($r.Code)): $($r.Out)"
        $ErrorActionPreference = $savedPref
        Remove-Item Env:DEV_SYNC_SEAT -ErrorAction SilentlyContinue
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
