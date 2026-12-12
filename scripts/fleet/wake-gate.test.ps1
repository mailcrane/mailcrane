<#
.SYNOPSIS
Tests wake-gate.ps1 (#2014) with a fake gh and a fake bus: a first run (no state file) is CHANGED, an
unchanged second run is NO CHANGE, and a new head, new check state, new DM, new board task, -Woken, an
unreadable source and the race (a change after the check) each show as CHANGED. Output stays under 200 bytes.

.EXAMPLE
scripts/fleet/wake-gate.test.ps1
Prints one line per check and exits 0, or 1 when any check failed.
#>
$script = Join-Path $PSScriptRoot 'wake-gate.ps1'
$dir = Join-Path ([IO.Path]::GetTempPath()) "wake-gate-test-$PID"
New-Item -ItemType Directory -Force $dir | Out-Null
$failed = 0
function Check([bool] $ok, [string] $what) {
    if ($ok) { Write-Output "ok   $what" } else { Write-Output "FAIL $what"; $script:failed++ }
}

# Fake gh: prints $FAKE_DIR\prs.json, or fails when FAKE_GH_FAIL is set.
$fakeGh = Join-Path $dir 'gh.ps1'
Set-Content -LiteralPath $fakeGh -Encoding utf8 -Value @'
if ($env:FAKE_GH_FAIL) { $global:LASTEXITCODE = 1; exit 1 }
Get-Content -Raw -LiteralPath (Join-Path $env:FAKE_DIR 'prs.json')
exit 0
'@
# Fake bus: tasks.json or messages.json; FAKE_BUS_FAIL makes it fail.
$fakeBus = Join-Path $dir 'bus.ps1'
Set-Content -LiteralPath $fakeBus -Encoding utf8 -Value @'
if ($env:FAKE_BUS_FAIL) { $global:LASTEXITCODE = 1; exit 1 }
Get-Content -Raw -LiteralPath (Join-Path $env:FAKE_DIR "$($args[0]).json")
exit 0
'@

$head1 = 'a' * 40
$head2 = 'b' * 40
function Set-Prs([string] $Head = $head1, [string] $Ci = 'SUCCESS', [bool] $Draft = $false, [string] $Body = 'Owner: mailbot.dev1') {
    $pr = @{ number = 7; isDraft = $Draft; headRefOid = $Head; body = $Body; labels = @(@{ name = 'fleet' }, @{ name = 'needs-qa' })
        statusCheckRollup = @(@{ name = 'ci-ok'; status = 'COMPLETED'; conclusion = $Ci }) }
    Set-Content -LiteralPath (Join-Path $dir 'prs.json') -Encoding utf8 -Value (ConvertTo-Json @($pr) -Depth 6)
}
function Set-Tasks([string] $Status = 'pending', [int] $Extra = 0) {
    $t = @(@{ id = 'task-1'; title = 'x'; owner = 'mailbot.review'; status = $Status })
    if ($Extra) { $t += @{ id = 'task-2'; title = 'y'; owner = 'mailbot.review'; status = 'pending' } }
    Set-Content -LiteralPath (Join-Path $dir 'tasks.json') -Encoding utf8 -Value (ConvertTo-Json @{ tasks = $t } -Depth 5)
}
function Set-Messages([long[]] $Ids = @()) {
    $m = @($Ids | ForEach-Object { @{ id = "msg-$_"; channel = 'direct'; sender = 'mailbot.lead'; to = 'mailbot.review'; content = 'hi' } })
    Set-Content -LiteralPath (Join-Path $dir 'messages.json') -Encoding utf8 -Value (ConvertTo-Json @{ messages = $m } -Depth 5)
}
function Invoke-Gate([string] $Seat = 'review', [switch] $Woken) {
    $env:MAILCRANE_WAKE_DIR = $dir; $env:WAKE_GATE_GH = $fakeGh; $env:WAKE_GATE_BUS = $fakeBus; $env:FAKE_DIR = $dir
    $a = @('-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', $script, '-Seat', $Seat)
    if ($Woken) { $a += '-Woken' }
    $out = (& powershell.exe @a 2>&1) -join "`n"
    [pscustomobject]@{ Code = $LASTEXITCODE; Out = $out.Trim() }
}
function Reset-State { Remove-Item -Force (Join-Path $dir 'wake-gate-*.json') -ErrorAction SilentlyContinue; Remove-Item Env:FAKE_GH_FAIL, Env:FAKE_BUS_FAIL -ErrorAction SilentlyContinue }

try {
    Reset-State; Set-Prs; Set-Tasks; Set-Messages @(5)
    $r = Invoke-Gate
    Check ($r.Out -match '^CHANGED: no saved state$' -and $r.Code -eq 0) "a missing state file is CHANGED (got '$($r.Out)')"
    Check (Test-Path (Join-Path $dir 'wake-gate-review.json')) 'the state file is per seat'
    $r = Invoke-Gate
    Check ($r.Out -eq 'NO CHANGE') "nothing new is NO CHANGE (got '$($r.Out)')"

    Set-Prs $head2
    $r = Invoke-Gate
    Check ($r.Out -eq 'CHANGED: PR #7') "a new head is CHANGED, naming the PR (got '$($r.Out)')"
    Check ((Invoke-Gate).Out -eq 'NO CHANGE') 'the new head is not reported twice'

    Set-Prs $head2 'FAILURE'
    Check ((Invoke-Gate).Out -eq 'CHANGED: PR checks or labels') 'a check state change is CHANGED'
    Check ((Invoke-Gate).Out -eq 'NO CHANGE') 'and settles'

    Set-Messages @(5, 9)
    $r = Invoke-Gate
    Check ($r.Out -eq 'CHANGED: 1 new DM') "a new DM is CHANGED (got '$($r.Out)')"
    Check ((Invoke-Gate).Out -eq 'NO CHANGE') 'the DM is counted once'

    Set-Tasks 'in-progress'
    Check ((Invoke-Gate).Out -eq 'CHANGED: board') 'a board task change is CHANGED'
    Check ((Invoke-Gate).Out -eq 'NO CHANGE') 'and settles'

    $r = Invoke-Gate -Woken
    Check ($r.Out -eq 'CHANGED: woken by a message') "-Woken always counts as CHANGED (got '$($r.Out)')"

    # The race: the state saved is what the check saw, so a change made right after is seen next time.
    Set-Prs $head1 'SUCCESS'
    $null = Invoke-Gate
    Set-Prs $head2 'SUCCESS'
    Check ((Invoke-Gate).Out -match '^CHANGED: PR #7') 'a change after the check is seen by the next wake'

    # A PR that closes is named, not blamed on checks or labels.
    Reset-State; Set-Prs; $null = Invoke-Gate
    Set-Content -LiteralPath (Join-Path $dir 'prs.json') -Encoding utf8 -Value '[]'
    Check ((Invoke-Gate).Out -eq 'CHANGED: PR closed #7') 'a closed PR is reported as closed'

    # Review ignores a draft; QA ignores a PR without needs-qa; a dev sees only its own PR.
    Reset-State; Set-Prs $head1 'SUCCESS' $true; $null = Invoke-Gate
    Set-Prs $head2 'SUCCESS' $true
    Check ((Invoke-Gate).Out -eq 'NO CHANGE') 'review ignores a draft PR'
    Reset-State; Set-Prs; $null = Invoke-Gate 'dev2'
    Set-Prs $head2
    Check ((Invoke-Gate 'dev2').Out -eq 'NO CHANGE') "dev2 ignores dev1's PR"
    Check ((Invoke-Gate 'dev1').Out -match 'no saved state') "state files are per seat (dev1 has none)"
    Check ((Invoke-Gate 'dev1').Out -eq 'NO CHANGE') 'dev1 then sees its own PR as settled'
    Set-Prs $head1
    Check ((Invoke-Gate 'dev1').Out -match '^CHANGED: PR #7') "a dev sees its own PR's new head"
    Set-Prs $head2 'SUCCESS' $false 'Owner: mailbot.dev1-b'
    $null = Invoke-Gate 'dev1'
    Set-Prs $head1 'SUCCESS' $false 'Owner: mailbot.dev1-b'
    $null = Invoke-Gate 'dev1'
    Check ((Invoke-Gate 'dev1').Out -eq 'NO CHANGE') 'dev1 does not claim dev1-b PRs'

    # Unreadable sources are CHANGED and leave the saved state alone.
    Reset-State; Set-Prs; $null = Invoke-Gate
    $env:FAKE_GH_FAIL = '1'
    Check ((Invoke-Gate).Out -eq 'CHANGED: gh unreadable') 'gh failing is CHANGED'
    Remove-Item Env:FAKE_GH_FAIL; $env:FAKE_BUS_FAIL = '1'
    Check ((Invoke-Gate).Out -eq 'CHANGED: bus unreadable') 'the bus failing is CHANGED'
    Remove-Item Env:FAKE_BUS_FAIL
    Check ((Invoke-Gate).Out -eq 'NO CHANGE') 'the last good state survived the failures'

    # The line is one line under 200 bytes, also with many changed PRs.
    $many = 1..30 | ForEach-Object { @{ number = 1000 + $_; isDraft = $false; headRefOid = "$_".PadLeft(40, 'c'); body = ''; labels = @(@{ name = 'fleet' }); statusCheckRollup = @() } }
    Reset-State; Set-Prs; $null = Invoke-Gate
    Set-Content -LiteralPath (Join-Path $dir 'prs.json') -Encoding utf8 -Value (ConvertTo-Json @($many) -Depth 6)
    $r = Invoke-Gate
    Check ($r.Out -notmatch "`n" -and [Text.Encoding]::UTF8.GetByteCount($r.Out) -lt 200) "output is one line under 200 bytes (got $([Text.Encoding]::UTF8.GetByteCount($r.Out)))"
} finally {
    Remove-Item Env:MAILCRANE_WAKE_DIR, Env:WAKE_GATE_GH, Env:WAKE_GATE_BUS, Env:FAKE_DIR, Env:FAKE_GH_FAIL, Env:FAKE_BUS_FAIL -ErrorAction SilentlyContinue
    Remove-Item -Recurse -Force $dir -ErrorAction SilentlyContinue
}
if ($failed) { Write-Output "$failed failed"; exit 1 }
exit 0
