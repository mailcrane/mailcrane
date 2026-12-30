<#
.SYNOPSIS
Tests label-ready.ps1 (#1076, #1289, #3256): the label is added with gh, a gh failure exits 1 with the
script's own message (Write-Error under Stop would end the script before its exit), and an issue the lead
declined is refused with exit 4 unless -Force is given.

.DESCRIPTION
A fake gh answers `api user` and `issue view` from the case's values and records every call, so nothing
reaches GitHub. fixtures/label-ready/issue-2937.json is real `gh issue view 2937 --json comments` output:
the issue whose declined spec got its label back twice.

.EXAMPLE
scripts/fleet/label-ready.test.ps1
Prints "ok" and exits 0, or the failed checks and exits 1.
#>
$script = Join-Path $PSScriptRoot 'label-ready.ps1'
$dir = Join-Path ([IO.Path]::GetTempPath()) "label-ready-test-$PID"
New-Item -ItemType Directory -Force $dir | Out-Null
$failed = 0
function Check([bool] $Ok, [string] $What) {
    if (-not $Ok) { Write-Host "FAIL: $What" -ForegroundColor Red; $script:failed++ }
}

# A fake gh first on PATH: records each call. `api user` prints FAKE_GH_LOGIN (none: it fails), `issue view` prints the
# file FAKE_GH_COMMENTS (none: it fails), and any other call exits as FAKE_GH_EXIT says, with FAKE_GH_ERR on stderr.
$bin = Join-Path $dir 'bin'
New-Item -ItemType Directory -Force $bin | Out-Null
[IO.File]::WriteAllText((Join-Path $bin 'gh.cmd'), (@'
@echo off
echo %*>> "%FAKE_GH_LOG%"
if "%1"=="api" goto api
if "%2"=="view" goto view
if not "%FAKE_GH_EXIT%"=="0" echo gh: %FAKE_GH_ERR% 1>&2
exit /b %FAKE_GH_EXIT%
:api
if "%FAKE_GH_LOGIN%"=="" goto fail
echo %FAKE_GH_LOGIN%
exit /b 0
:view
if "%FAKE_GH_COMMENTS%"=="" goto fail
type "%FAKE_GH_COMMENTS%"
exit /b 0
:fail
echo gh: boom 1>&2
exit /b 1
'@ -replace "`r?`n", "`r`n"), (New-Object Text.ASCIIEncoding))
$saved = @{}
foreach ($k in 'PATH', 'LABEL_READY_GH', 'FAKE_GH_LOG', 'FAKE_GH_LOGIN', 'FAKE_GH_COMMENTS', 'FAKE_GH_EXIT', 'FAKE_GH_ERR', 'FLEET_GH_RATE_WAIT_SECONDS') {
    $saved[$k] = [Environment]::GetEnvironmentVariable($k)
}
$env:PATH = "$bin;$env:PATH"
Remove-Item Env:LABEL_READY_GH -ErrorAction SilentlyContinue
$env:FAKE_GH_LOG = Join-Path $dir 'gh.txt'
$env:FLEET_GH_RATE_WAIT_SECONDS = '0'
$fleet = 'level-98'
function Comments-File([string] $Name, [object[]] $Comments) {
    $path = Join-Path $dir "$Name.json"
    [IO.File]::WriteAllText($path, (ConvertTo-Json -Depth 6 -InputObject @{ comments = @($Comments) }), (New-Object Text.UTF8Encoding($false)))
    return $path
}
function Comment([string] $At, [string] $Body, [string] $Author = $fleet) {
    @{ createdAt = $At; body = $Body; author = @{ login = $Author } }
}
function Invoke-Label([string] $Comments, [int] $GhExit = 0, [string] $Extra = '', [string] $Login = $fleet, [string] $GhErr = 'boom') {
    $env:FAKE_GH_EXIT = "$GhExit"
    $env:FAKE_GH_ERR = $GhErr
    $env:FAKE_GH_COMMENTS = $Comments
    $env:FAKE_GH_LOGIN = $Login
    Remove-Item -LiteralPath $env:FAKE_GH_LOG -ErrorAction SilentlyContinue
    $psi = New-Object Diagnostics.ProcessStartInfo
    $psi.FileName = 'powershell.exe'
    $psi.Arguments = "-NoProfile -ExecutionPolicy Bypass -File `"$script`" 1289 $Extra"
    $psi.UseShellExecute = $false
    $psi.RedirectStandardOutput = $true
    $psi.RedirectStandardError = $true
    $proc = [Diagnostics.Process]::Start($psi)
    $stdout = $proc.StandardOutput.ReadToEnd()
    $stderr = $proc.StandardError.ReadToEnd()
    $proc.WaitForExit()
    $calls = if (Test-Path -LiteralPath $env:FAKE_GH_LOG) { Get-Content -Raw -LiteralPath $env:FAKE_GH_LOG } else { '' }
    [pscustomobject]@{ Code = $proc.ExitCode; Out = $stdout; Err = $stderr; Calls = "$calls"; Labelled = "$calls" -match 'issue edit 1289 .*--add-label agent-ready' }
}
$spec = "**mailbot.spec:**`n<!-- mailcrane:spec -->`n`n## Goal`nx`n## Files`nx`n## Acceptance criteria`nx`n## Tricky inputs`nx`n" +
    "## Who can forge or replay this input, and what does the user see?`nx`n## Test oracle`nx`n## Test steps`nx`n## Emulator`nno"
$decline = "**mailbot.lead:** Decision: not planned as specced.`n<!-- mailcrane:declined -->"
$t0 = '2026-12-01T10:00:00Z'; $t1 = '2026-12-02T11:30:00Z'; $t2 = '2026-12-03T12:00:00Z'
try {
    $none = Comments-File 'none' @()
    $specced = Comments-File 'specced' @((Comment $t0 $spec))
    foreach ($file in $none, $specced) {
        $r = Invoke-Label $file
        Check ($r.Code -eq 0 -and $r.Labelled -and $r.Out -match 'label-ready: #1289 is agent-ready') "no decline: exit 0, labelled, and the message (got $($r.Code)):`n$($r.Out)$($r.Err)"
    }

    $r = Invoke-Label $specced -GhExit 4
    Check ($r.Code -eq 1) "gh fails: the script exits 1, not PowerShell's own code (got $($r.Code))"
    Check ($r.Err -match "label-ready: couldn't add agent-ready to #1289 \(gh failed; the gh-call line above has the status\)") "gh fails: the script's own message is on stderr (got '$($r.Err)')"
    Check ($r.Err -notmatch 'Write-Error|At line:|CategoryInfo') "gh fails: no PowerShell error record is printed (got '$($r.Err)')"
    $r = Invoke-Label $specced -GhExit 1 -GhErr 'HTTP 429'
    Check ($r.Code -eq 3) "rate-limited: exit 3 (got $($r.Code))"

    # Declined (#3256): refused, and gh issue edit never runs.
    $declined = Comments-File 'declined' @((Comment $t0 $spec), (Comment $t1 $decline))
    $r = Invoke-Label $declined
    Check ($r.Code -eq 4 -and $r.Calls -notmatch 'issue edit') "declined: exit 4 and no edit (got $($r.Code)): $($r.Calls)"
    Check ($r.Calls -match 'issue view 1289 .*--json comments') "declined: the issue's own comments are read ($($r.Calls))"
    Check ($r.Err -match "#1289 not labelled: the lead declined it on 2026-12-02 11:30 UTC" -and $r.Err -match '-Force') "declined: stderr names the decline's date and -Force (got '$($r.Err)')"
    $r = Invoke-Label $declined -Extra '-Force'
    Check ($r.Code -eq 0 -and $r.Labelled -and $r.Out -match 'is agent-ready') "declined with -Force: labelled, exit 0 (got $($r.Code)):`n$($r.Err)"
    # #2937's real comments: its declines came before the marker, so they hold nothing; the same with the marker does.
    $real = Join-Path $PSScriptRoot 'fixtures\label-ready\issue-2937.json'
    $r = Invoke-Label $real
    Check ($r.Code -eq 0 -and $r.Labelled) "#2937's real comments, none with the marker: labelled (got $($r.Code): $($r.Err))"
    $marked = [IO.File]::ReadAllText($real).Replace('Decision: not planned as specced.', 'Decision: not planned as specced.\n<!-- mailcrane:declined -->\n')
    $markedFile = Join-Path $dir 'marked.json'
    [IO.File]::WriteAllText($markedFile, $marked, (New-Object Text.UTF8Encoding($false)))
    $r = Invoke-Label $markedFile
    Check ($r.Code -eq 4 -and $r.Calls -notmatch 'issue edit' -and $r.Err -match '2026-12-25 02:02 UTC') "#2937's comments with the marker: exit 4, naming 25 December (got $($r.Code): $($r.Err))"
    $r = Invoke-Label (Comments-File 'drift' @((Comment $t0 $spec), (Comment $t1 $decline), (Comment $t2 "**mailbot.spec:** drift: #12 merged.`n<!-- mailcrane:spec -->")))
    Check ($r.Code -eq 4 -and -not $r.Labelled) "a drift note after the decline doesn't undo it (got $($r.Code))"

    # The lead adds the marker to its own spec comment, so one comment is both.
    $r = Invoke-Label (Comments-File 'both' @(, (Comment $t0 ("**mailbot.lead:**`n" + $spec + "`n<!-- mailcrane:declined -->"))))
    Check ($r.Code -eq 4 -and -not $r.Labelled) "a spec comment with the marker added is declined (got $($r.Code))"

    # Backticks above the marker that leave no fence open: one line of inline code, and a longer fence that shows a shorter.
    $tick = '`' * 3
    foreach ($above in "${tick}last_error = 1${tick}", "$tick`` md`n${tick}text`n$tick``", "~~~`n$tick`n~~~") {
        $r = Invoke-Label (Comments-File 'fences' @((Comment $t0 $spec), (Comment $t1 "**mailbot.lead:** no.`n$above`n<!-- mailcrane:declined -->")))
        Check ($r.Code -eq 4 -and -not $r.Labelled) "declined below '$above' (got $($r.Code))"
    }

    # Not declined.
    $cases = @{
        'a new full spec undoes the decline' = @((Comment $t0 $spec), (Comment $t1 $decline), (Comment $t2 $spec))
        'a decline as old as the spec' = @((Comment $t1 $spec), (Comment $t1 $decline))
        'a decline by someone outside the fleet' = @((Comment $t0 $spec), (Comment $t1 $decline 'someone'))
        'a decision without the marker' = @((Comment $t0 $spec), (Comment $t1 "**mailbot.lead:** Decision: go with the spec's default as written."))
        'a quoted marker' = @((Comment $t0 $spec), (Comment $t1 "**mailbot.lead:** I wrote:`n> <!-- mailcrane:declined -->"))
        'the marker in a code block' = @((Comment $t0 $spec), (Comment $t1 "**mailbot.lead:** to decline a spec, post:`n``````text`n<!-- mailcrane:declined -->`n``````"))
        'the marker in a longer fence, after a shorter one' = @((Comment $t0 $spec), (Comment $t1 "**mailbot.lead:** x`n````````md`n``````text`n<!-- mailcrane:declined -->`n````````"))
        'the marker inside a sentence' = @((Comment $t0 $spec), (Comment $t1 '**mailbot.lead:** the line <!-- mailcrane:declined --> declines a spec.'))
        'the marker in another seat''s comment' = @((Comment $t0 $spec), (Comment $t1 "**mailbot.spec:** noted.`n<!-- mailcrane:declined -->"))
    }
    foreach ($what in $cases.Keys) {
        $r = Invoke-Label (Comments-File 'case' $cases[$what])
        Check ($r.Code -eq 0 -and $r.Labelled) "${what}: labelled (got $($r.Code): $($r.Err))"
    }

    # A failed read never labels.
    $bad = Join-Path $dir 'bad.json'
    [IO.File]::WriteAllText($bad, 'not json')
    $noField = Join-Path $dir 'nofield.json'
    [IO.File]::WriteAllText($noField, '{}')
    foreach ($case in @(@('the comments', '', $fleet), @('the login', $specced, ''), @('JSON', $bad, $fleet), @('a comments field', $noField, $fleet))) {
        $r = Invoke-Label $case[1] -Login $case[2]
        Check ($r.Code -eq 1 -and $r.Calls -notmatch 'issue edit' -and $r.Err -match "comments can't be read") "can't read $($case[0]): exit 1, no label (got $($r.Code): $($r.Err))"
    }
} finally {
    foreach ($k in $saved.Keys) { [Environment]::SetEnvironmentVariable($k, $saved[$k]) }
    Remove-Item -Recurse -Force -LiteralPath $dir -ErrorAction SilentlyContinue
}
if ($failed -gt 0) { exit 1 }
Write-Host 'ok'
exit 0
