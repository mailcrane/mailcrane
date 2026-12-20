<#
.SYNOPSIS
Tests record-goldens.ps1 (#2090, rule 148): it dispatches the run, finds the new run's id, gives every gh call
a timeout and ends non-zero on a hang. A fake gh stands in; the old one-call chain is shown to hang.

.EXAMPLE
scripts/fleet/record-goldens.test.ps1
Prints "ok" and exits 0, or the failed checks and exits 1.
#>
$script = Join-Path $PSScriptRoot 'record-goldens.ps1'
$dir = Join-Path ([IO.Path]::GetTempPath()) "record-goldens-test-$PID"
New-Item -ItemType Directory -Force $dir | Out-Null
$failed = 0
function Check([bool] $Ok, [string] $What) {
    if (-not $Ok) { Write-Host "FAIL: $What" -ForegroundColor Red; $script:failed++ }
}

# The fake gh: a .cmd that runs a PowerShell script. FAKE_GH_MODE: ok | hang-dispatch | hang-list | no-new |
# fail-dispatch | foreign-only | titleless | nospace. A dispatch writes a flag file; the run list shows run 111,
# and 222 (the dispatched run, by its title) and a newer foreign 333 too once the flag exists.
$ghCmd = Join-Path $dir 'gh.cmd'
$fakeLines = @(
    '@echo %* >> "%FAKE_GH_LOG%"',
    '@if "%1 %2"=="pr view" goto prview',
    '@if "%1 %2"=="workflow run" goto dispatch',
    '@if "%1 %2"=="run list" goto list',
    '@exit /b 0',
    ':prview',
    '@if "%FAKE_GH_MODE%"=="fork" echo {"headRefName":"feat-x","isCrossRepository":true}',
    '@if "%FAKE_GH_MODE%"=="fork" exit /b 0',
    '@echo {"headRefName":"feat-x","isCrossRepository":false}',
    '@exit /b 0',
    ':dispatch',
    '@if "%FAKE_GH_MODE%"=="hang-dispatch" ping -n 120 127.0.0.1 >nul',
    '@if "%FAKE_GH_MODE%"=="old-branch" echo HTTP 422: Unexpected inputs provided: ["run_id"] 1>&2',
    '@if "%FAKE_GH_MODE%"=="old-branch" exit /b 1',
    '@if "%FAKE_GH_MODE%"=="fail-dispatch" echo HTTP 422: nope 1>&2',
    '@if "%FAKE_GH_MODE%"=="fail-dispatch" exit /b 1',
    '@powershell -NoProfile -ExecutionPolicy Bypass -File "%~dp0fake-dispatch.ps1" %*',
    '@exit /b 0',
    ':list',
    '@if exist "%FAKE_GH_LOG%.dispatched" if "%FAKE_GH_MODE%"=="hang-list" ping -n 120 127.0.0.1 >nul',
    '@if not exist "%FAKE_GH_LOG%.dispatched" goto old',
    '@if "%FAKE_GH_MODE%"=="no-new" goto old',
    '@powershell -NoProfile -ExecutionPolicy Bypass -File "%~dp0fake-list.ps1"',
    '@exit /b 0',
    ':old',
    '@echo [{"databaseId":111,"url":"https://example/runs/111","displayTitle":"Record goldens"}]',
    '@exit /b 0'
)
# #2599: the fake dispatch writes the run_id it was given and the title the workflow would give the run; the fake
# list shows the run for that title (222) and, newer (333), a run another dispatcher started with a different id.
# The expected run is the one for the id the fake saw, never one the test computes.
$dispatchPs1 = @'
$id = ''; $compare = $false
for ($i = 0; $i -lt $args.Count; $i++) {
    if ($args[$i] -eq '-f' -and $args[$i + 1] -like 'run_id=*') { $id = $args[$i + 1].Substring(7) }
    if ($args[$i] -eq '-f' -and $args[$i + 1] -eq 'compare=true') { $compare = $true }
}
$base = if ($compare) { 'Compare goldens' } else { 'Record goldens' }
$title = if ($id) { "$base $id" } else { $base }
Set-Content -LiteralPath "$($env:FAKE_GH_LOG).title" -Value $title -Encoding ASCII
Set-Content -LiteralPath "$($env:FAKE_GH_LOG).runid" -Value $id -Encoding ASCII
Set-Content -LiteralPath "$($env:FAKE_GH_LOG).dispatched" -Value 1 -Encoding ASCII
'@
$listPs1 = @'
$title = (Get-Content -LiteralPath "$($env:FAKE_GH_LOG).title" -Raw).Trim()
$other = 'Record goldens ' + ('f' * 32)
$mine = @{ databaseId = 222; url = 'https://example/runs/222'; displayTitle = $title }
$foreign = @{ databaseId = 333; url = 'https://example/runs/333'; displayTitle = $other }
$old = @{ databaseId = 111; url = 'https://example/runs/111'; displayTitle = 'Record goldens' }
$runs = switch ($env:FAKE_GH_MODE) {
    'foreign-only' { @($foreign, $old) }
    'titleless' { @(@{ databaseId = 333; url = 'https://example/runs/333' }, @{ databaseId = 222; url = 'https://example/runs/222' }, $old) }
    'nospace' { $mine.displayTitle = $title -replace ' ', ''; @($foreign, $mine, $old) }
    default { @($foreign, $mine, $old) }
}
ConvertTo-Json -InputObject @($runs) -Compress
'@
[IO.File]::WriteAllText((Join-Path $dir 'fake-dispatch.ps1'), $dispatchPs1, (New-Object Text.ASCIIEncoding))
[IO.File]::WriteAllText((Join-Path $dir 'fake-list.ps1'), $listPs1, (New-Object Text.ASCIIEncoding))
[IO.File]::WriteAllText($ghCmd, ($fakeLines -join "`r`n") + "`r`n", (New-Object Text.ASCIIEncoding))
$env:FAKE_GH_LOG = Join-Path $dir 'gh.log'
# The script runs the first gh on PATH; the child inherits this PATH, so the fake comes first.
$oldPath = $env:PATH
$env:PATH = "$dir;$env:PATH"

# One argument for a Windows command line, quoted so the child sees exactly $Arg (backslashes before a quote
# doubled, quotes escaped), so a test can hand the script a branch with quotes and backslashes in it.
function ConvertTo-WinArg([string] $Arg) {
    if ($Arg -and $Arg -notmatch '[\s"]') { return $Arg }
    $escaped = [regex]::Replace($Arg, '(\\*)"', { param($m) $m.Groups[1].Value * 2 + '\"' })
    return '"' + [regex]::Replace($escaped, '(\\+)$', { param($m) $m.Groups[1].Value * 2 }) + '"'
}

function Invoke-Script([string] $Mode, [string[]] $Extra) {
    $env:FAKE_GH_MODE = $Mode
    Remove-Item -LiteralPath $env:FAKE_GH_LOG, "$($env:FAKE_GH_LOG).dispatched" -ErrorAction SilentlyContinue
    $psi = New-Object Diagnostics.ProcessStartInfo
    $psi.FileName = 'powershell.exe'
    $psi.Arguments = "-NoProfile -ExecutionPolicy Bypass -File `"$script`" -PollSeconds 1 $(@($Extra | ForEach-Object { ConvertTo-WinArg $_ }) -join ' ')"
    $psi.UseShellExecute = $false
    $psi.RedirectStandardOutput = $true
    $psi.RedirectStandardError = $true
    $watch = [Diagnostics.Stopwatch]::StartNew()
    $proc = [Diagnostics.Process]::Start($psi)
    $out = $proc.StandardOutput.ReadToEndAsync()
    $err = $proc.StandardError.ReadToEndAsync()
    $ended = $proc.WaitForExit(60000)
    if (-not $ended) { try { $null = & taskkill.exe /PID $proc.Id /T /F 2>&1 } catch { } }
    $code = if ($ended) { $proc.ExitCode } else { -1 }
    [pscustomobject]@{ Ended = $ended; Code = $code; Out = $out.Result; Err = $err.Result; Secs = $watch.Elapsed.TotalSeconds }
}

try {
    $r = Invoke-Script 'ok' @('-Branch', 'feat-x')
    Check ($r.Code -eq 0 -and $r.Out -match 'run 222 https://example/runs/222') "ok: exit 0, prints the new run id (got $($r.Code): $($r.Out) $($r.Err))"
    $log = Get-Content -Raw -LiteralPath $env:FAKE_GH_LOG
    Check ($log -match 'workflow run record-goldens\.yml --repo mailcrane/mailcrane --ref feat-x') "ok: dispatches on the branch (log: $log)"

    # #2599: the run is found by the id the script generated, not by being the newest run: 333 is newer and foreign.
    $r = Invoke-Script 'ok' @('-Branch', 'feat-x')
    $log = Get-Content -Raw -LiteralPath $env:FAKE_GH_LOG
    $sent = (Get-Content -Raw -LiteralPath "$($env:FAKE_GH_LOG).runid").Trim()
    Check ($sent -match '^[0-9a-f]{32}$' -and $log -match "-f run_id=$sent") "the dispatch carries -f run_id=<32 hex> (saw '$sent'; log: $log)"
    Check ($r.Code -eq 0 -and $r.Out -match 'run 222 ' -and $r.Out -notmatch '333') "a newer foreign run is not taken for ours (got $($r.Code): $($r.Out) $($r.Err))"
    $r = Invoke-Script 'ok' @('-Pr', '77', '-Compare')
    $sent2 = (Get-Content -Raw -LiteralPath "$($env:FAKE_GH_LOG).runid").Trim()
    $title = (Get-Content -Raw -LiteralPath "$($env:FAKE_GH_LOG).title").Trim()
    Check ($r.Code -eq 0 -and $r.Out -match 'run 222 ' -and $title -eq "Compare goldens $sent2") "-Compare: finds its own run beside a newer foreign one (title '$title'; got $($r.Code): $($r.Out) $($r.Err))"
    $r = Invoke-Script 'ok' @('-Branch', 'feat-x')
    $sent3 = (Get-Content -Raw -LiteralPath "$($env:FAKE_GH_LOG).runid").Trim()
    Check ($sent3 -ne $sent -and $sent3 -ne $sent2) 'every call makes a new id'
    foreach ($mode in 'foreign-only', 'titleless', 'nospace') {
        $r = Invoke-Script $mode @('-Branch', 'feat-x', '-DeadlineSeconds', '1')
        Check ($r.Code -eq 2 -and $r.Out -notmatch 'run ' -and $r.Err -match 'may still have gone through') "$mode : no run with our id, so exit 2 and no run printed (got $($r.Code): $($r.Out) $($r.Err))"
    }

    # #2590: the seats run this with no prompt, so no argument picks the program it starts or the repo.
    $r = Invoke-Script 'ok' @('-Branch', 'feat-x', '-Gh', 'C:/nowhere/evil.cmd', '-Repo', 'someone/else')
    $log = Get-Content -Raw -LiteralPath $env:FAKE_GH_LOG
    Check ($r.Code -eq 0 -and $log -match 'workflow run record-goldens\.yml --repo mailcrane/mailcrane --ref feat-x' -and $log -notmatch 'someone/else') "-Gh and -Repo arguments change nothing (got $($r.Code): $($r.Err); log: $log)"

    $r = Invoke-Script 'ok' @('-Pr', '77')
    Check ($r.Code -eq 0 -and $r.Out -match 'run 222' -and (Get-Content -Raw -LiteralPath $env:FAKE_GH_LOG) -match '--ref feat-x') "-Pr: reads the head branch, then dispatches (got $($r.Code): $($r.Out) $($r.Err))"

    # #2593: -Compare passes compare=true and the PR number; a plain run passes neither.
    $r = Invoke-Script 'ok' @('-Pr', '77')
    $log = Get-Content -Raw -LiteralPath $env:FAKE_GH_LOG
    Check ($log -notmatch 'compare=true' -and $log -notmatch '-f pr=') "no -Compare: no compare or pr inputs (log: $log)"
    $r = Invoke-Script 'ok' @('-Pr', '77', '-Compare')
    $log = Get-Content -Raw -LiteralPath $env:FAKE_GH_LOG
    Check ($r.Code -eq 0 -and $r.Out -match 'run 222' -and $log -match '--ref feat-x -f compare=true -f pr=77') "-Compare: dispatches with compare=true and pr=77 (got $($r.Code): $($r.Out) $($r.Err); log: $log)"
    $r = Invoke-Script 'ok' @('-Branch', 'feat-x', '-Compare')
    $log = if (Test-Path -LiteralPath $env:FAKE_GH_LOG) { Get-Content -Raw -LiteralPath $env:FAKE_GH_LOG } else { '' }
    Check ($r.Code -eq 1 -and $r.Err -match '-Compare needs -Pr' -and $log -notmatch 'workflow run') "-Compare with only -Branch: refused, nothing dispatched (got $($r.Code): $($r.Err))"
    $r = Invoke-Script 'ok' @('-Pr', '77', '-Branch', 'other-branch', '-Compare')
    $log = Get-Content -Raw -LiteralPath $env:FAKE_GH_LOG
    Check ($r.Code -eq 0 -and $log -match '--ref feat-x -f compare=true' -and $log -notmatch 'other-branch') "-Compare takes the branch from the PR, not -Branch (got $($r.Code): $($r.Err); log: $log)"
    $r = Invoke-Script 'fork' @('-Pr', '78', '-Compare')
    $log = Get-Content -Raw -LiteralPath $env:FAKE_GH_LOG
    Check ($r.Code -eq 1 -and $log -notmatch 'workflow run') "-Compare of a fork's PR: refused too (got $($r.Code): $($r.Err))"

    $r = Invoke-Script 'fork' @('-Pr', '78')
    $log = Get-Content -Raw -LiteralPath $env:FAKE_GH_LOG
    Check ($r.Code -eq 1 -and $r.Err -match 'not a branch of mailcrane/mailcrane' -and $log -notmatch 'workflow run') "-Pr of a fork: refused, nothing dispatched (got $($r.Code): $($r.Err))"

    # A gh under the current directory is never run, even with '.' first on PATH.
    $cwdGh = Join-Path $dir 'cwd'
    New-Item -ItemType Directory -Force $cwdGh | Out-Null
    [IO.File]::WriteAllText((Join-Path $cwdGh 'gh.cmd'), "@echo planted>> `"%FAKE_GH_LOG%`"`r`n@exit /b 0`r`n", (New-Object Text.ASCIIEncoding))
    $savedPath = $env:PATH
    $env:PATH = ".;$savedPath"
    Push-Location $cwdGh
    try { [Environment]::CurrentDirectory = $cwdGh; $r = Invoke-Script 'ok' @('-Branch', 'feat-x') } finally { Pop-Location; $env:PATH = $savedPath; [Environment]::CurrentDirectory = $PWD.ProviderPath }
    $log = Get-Content -Raw -LiteralPath $env:FAKE_GH_LOG
    Check ($r.Code -eq 0 -and $log -notmatch 'planted') "a gh.cmd in the current directory is not run (got $($r.Code); log: $log)"

    $r = Invoke-Script 'ok' @()
    Check ($r.Code -eq 1 -and $r.Err -match 'give -Pr') "no -Pr or -Branch: exit 1 with a message (got $($r.Code): $($r.Err))"
    $r = Invoke-Script 'ok' @('-Branch', 'main')
    Check ($r.Code -eq 1 -and $r.Err -match 'main') "main: refused (got $($r.Code): $($r.Err))"
    # #2590 review: a branch that would end its quoted argument and add gh flags is refused before any gh call.
    foreach ($bad in @('x\" --ref main --repo someone/else', 'x" --repo someone/else', '--repo=a/b', 'refs/heads/main', 'a b')) {
        $r = Invoke-Script 'ok' @('-Branch', $bad)
        $log = if (Test-Path -LiteralPath $env:FAKE_GH_LOG) { Get-Content -Raw -LiteralPath $env:FAKE_GH_LOG } else { '' }
        Check ($r.Code -eq 1 -and $r.Err -match 'not a plain branch name' -and $log -notmatch 'workflow run') "branch $bad : refused, nothing dispatched (got $($r.Code): $($r.Err); log: $log)"
    }
    $r = Invoke-Script 'ok' @('-Branch', 'feat/x_1.2-y')
    Check ($r.Code -eq 0) "a branch with '/', '_', '.' and '-' is accepted (got $($r.Code): $($r.Err))"

    $r = Invoke-Script 'fail-dispatch' @('-Branch', 'feat-x')
    Check ($r.Code -eq 1 -and $r.Err -match 'dispatching the workflow failed' -and $r.Err -match 'HTTP 422') "a failing dispatch: exit 1 with gh's error (got $($r.Code): $($r.Err))"

    # A branch cut before #2599 has no run_id input: gh answers 422, the script says to merge main and dispatches nothing more.
    $r = Invoke-Script 'old-branch' @('-Branch', 'feat-x')
    $log = Get-Content -Raw -LiteralPath $env:FAKE_GH_LOG
    Check ($r.Code -eq 1 -and $r.Err -match 'predates #2599' -and $r.Err -match 'merge origin/main' -and $r.Out -eq '' -and ([regex]::Matches($log, 'workflow run')).Count -eq 1) "422 on run_id: exit 1, merge main, one dispatch only, no fallback (got $($r.Code): $($r.Err); log: $log)"

    $r = Invoke-Script 'hang-dispatch' @('-Branch', 'feat-x', '-CallTimeoutSeconds', '1')
    Check ($r.Ended -and $r.Code -eq 2 -and $r.Err -match 'dispatching the workflow timed out after 1 s' -and $r.Err -match 'look at the run list') "a hung dispatch: exit 2 after the call timeout, with a clear message (ended $($r.Ended), $($r.Code), $($r.Secs) s: $($r.Err))"
    Check ($r.Secs -lt 40) "a hung dispatch returns within the timeout, not after gh's 120 s (took $($r.Secs) s)"

    $r = Invoke-Script 'hang-list' @('-Branch', 'feat-x', '-CallTimeoutSeconds', '1')
    Check ($r.Ended -and $r.Code -eq 2 -and $r.Err -match 'listing the runs timed out after 1 s' -and $r.Err -match 'already dispatched') "a hung run list: exit 2 (ended $($r.Ended), $($r.Code): $($r.Err))"

    $r = Invoke-Script 'no-new' @('-Branch', 'feat-x', '-DeadlineSeconds', '1')
    Check ($r.Ended -and $r.Code -eq 2 -and $r.Err -match 'no record-goldens\.yml run with its own id appeared for feat-x within 1 s') "no new run before the deadline: exit 2 (ended $($r.Ended), $($r.Code): $($r.Err))"

    # The old chain (what stalled dev1): one blocking call, no timeout. With a gh that hangs it never returns.
    $env:FAKE_GH_MODE = 'hang-dispatch'
    $chainArgs = '/c ""' + $ghCmd + '" workflow run record-goldens.yml --ref feat-x && ping -n 6 127.0.0.1 >nul & "' + $ghCmd + '" run list"'
    $chain = Start-Process -FilePath cmd.exe -ArgumentList $chainArgs -PassThru -WindowStyle Hidden
    $returned = $chain.WaitForExit(2500)
    if (-not $returned) { try { $null = & taskkill.exe /PID $chain.Id /T /F 2>&1 } catch { } }
    Check (-not $returned) 'the plain chain with a hanging gh does not return within 2.5 s (the failure the script prevents)'
} finally {
    $env:PATH = $oldPath
    Remove-Item Env:FAKE_GH_LOG, Env:FAKE_GH_MODE -ErrorAction SilentlyContinue
    Remove-Item -Recurse -Force $dir -ErrorAction SilentlyContinue
}
if ($failed -gt 0) { Write-Host "$failed check(s) failed"; exit 1 }
Write-Host 'ok'
exit 0
