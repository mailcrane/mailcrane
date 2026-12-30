<#
.SYNOPSIS
Tests wake-gate.ps1 (#2014) with a fake gh and a fake bus: a first run (no state file) is CHANGED, an
unchanged second run is NO CHANGE, and a new head, new check state, new DM, new board task, -Woken, an
unreadable source and the race (a change after the check) each show as CHANGED. The result line stays under 200 bytes.
The next wake-up's due time (#3257): NEXT ends every path, every readable run and -Commit set nextWakeDue, a passed one is LATE.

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
$file = switch ($args[0]) { 'issue' { 'issues.json' } 'run' { 'runs.json' } default { 'prs.json' } }
Get-Content -Raw -LiteralPath (Join-Path $env:FAKE_DIR $file)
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
function Set-Issues([string] $Updated = '2026-12-01T00:00:00Z', [string] $Label = 'agent-ready', [int] $Extra = 0) {
    $i = @(@{ number = 3; labels = @(@{ name = $Label }); updatedAt = $Updated })
    if ($Extra) { $i += @{ number = 4; labels = @(); updatedAt = $Updated } }
    Set-Content -LiteralPath (Join-Path $dir 'issues.json') -Encoding utf8 -Value (ConvertTo-Json @($i) -Depth 5)
}
function Set-Ci([string] $Conclusion = 'success') {
    Set-Content -LiteralPath (Join-Path $dir 'runs.json') -Encoding utf8 -Value (ConvertTo-Json @(@{ databaseId = 55; status = 'completed'; conclusion = $Conclusion }) -Depth 5)
}
# The gate's result line: the first one, after a LATE line if there is one (#3257).
function Get-Result($Lines) { return "$(@($Lines | ForEach-Object { "$_" } | Where-Object { $_ -notlike 'LATE:*' })[0])".Trim() }
# The gate runs in this process (a child scope, `exit` only ends the script), not in a fresh powershell.exe each time: that start-up
# was most of the test's time (#2051).
# Runs the gate, then (unless -NoCommit) the wake-up's -Commit, the way a seat that finishes its wake-up does.
function Invoke-Gate([string] $Seat = 'review', [switch] $Woken, [switch] $NoCommit) {
    $env:MAILCRANE_WAKE_DIR = $dir; $env:WAKE_GATE_GH = $fakeGh; $env:WAKE_GATE_BUS = $fakeBus; $env:FAKE_DIR = $dir
    $a = @{ Seat = $Seat }
    if ($Woken) { $a.Woken = $true }
    $lines = @(& $script @a 2>&1 | ForEach-Object { "$_" })
    $code = $LASTEXITCODE
    if (-not $NoCommit) { $null = & $script -Seat $Seat -Commit 2>&1 }
    [pscustomobject]@{ Code = $code; Out = (Get-Result $lines); Lines = $lines }
}
# The names of the fields in a seat's committed state, in order, or 'none' without a file.
function Get-Fields([string] $Seat) {
    $f = Join-Path $dir "wake-gate-$Seat.json"
    if (-not (Test-Path -LiteralPath $f)) { return 'none' }
    return (@((Get-Content -Raw -LiteralPath $f | ConvertFrom-Json).PSObject.Properties | ForEach-Object { $_.Name }) -join ',')
}
# The raw text of a seat's state, without its due time; and that due time's text.
function Get-StateText([string] $Seat) { return (Get-Content -Raw -LiteralPath (Join-Path $dir "wake-gate-$Seat.json")).Trim() -replace ',"nextWakeDue":"[^"]*"', '' }
function Get-DueText([string] $Seat) {
    if ((Get-Content -Raw -LiteralPath (Join-Path $dir "wake-gate-$Seat.json")) -match '"nextWakeDue":"([^"]*)"') { return $Matches[1] }
    return ''
}
# Within 5 s of now + 65 min.
function Test-DueNow([string] $Text) {
    if (-not $Text) { return $false }
    $t = [datetime]::Parse($Text, [Globalization.CultureInfo]::InvariantCulture, [Globalization.DateTimeStyles]'AssumeUniversal, AdjustToUniversal')
    return [math]::Abs(($t - [datetime]::UtcNow.AddMinutes(65)).TotalSeconds) -le 5
}
# Plants a due time (or any other JSON value) in a seat's committed state, keeping the rest.
function Set-Due([string] $Seat, [string] $Json) {
    $f = Join-Path $dir "wake-gate-$Seat.json"
    Set-Content -LiteralPath $f -Encoding utf8 -Value ((Get-StateText $Seat) -replace '\}$', ",`"nextWakeDue`":$Json}")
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

    # #2014 review 1, finding 3: broadcasts and base-name DMs are not this seat's new DMs.
    Reset-State; Set-Prs; Set-Tasks; Set-Messages @(5); $null = Invoke-Gate
    $msgs = @(
        @{ id = 'msg-5'; channel = 'direct'; sender = 'mailbot.lead'; to = 'mailbot.review'; content = 'hi' },
        @{ id = 'msg-6'; channel = 'all'; sender = 'mailbot.lead'; to = 'all'; content = 'broadcast' },
        @{ id = 'msg-7'; channel = 'direct'; sender = 'mailbot.lead'; to = 'mailbot'; content = 'base name' },
        @{ id = 'msg-8'; channel = 'direct'; sender = 'mailbot.lead'; to = 'mailbot.qa'; content = 'for qa' })
    Set-Content -LiteralPath (Join-Path $dir 'messages.json') -Encoding utf8 -Value (ConvertTo-Json @{ messages = $msgs } -Depth 5)
    Check ((Invoke-Gate).Out -eq 'NO CHANGE') 'a broadcast, a base-name DM and a DM for another seat are not new DMs'
    $msgs += @{ id = 'msg-9'; channel = 'direct'; sender = 'mailbot.lead'; to = 'mailbot.review'; content = 'yours' }
    Set-Content -LiteralPath (Join-Path $dir 'messages.json') -Encoding utf8 -Value (ConvertTo-Json @{ messages = $msgs } -Depth 5)
    Check ((Invoke-Gate).Out -eq 'CHANGED: 1 new DM') 'a DM to this seat still counts'
    Set-Messages @(5)

    # Finding 2: the lead and coach also watch open issues and main's CI; other seats don't.
    Reset-State; Set-Prs; Set-Tasks; Set-Messages @(5); Set-Issues; Set-Ci
    Check ((Invoke-Gate 'lead').Out -match 'no saved state') 'lead: first run'
    Check ((Invoke-Gate 'lead').Out -eq 'NO CHANGE') 'lead: settled'
    Set-Issues -Extra 1
    Check ((Invoke-Gate 'lead').Out -eq 'CHANGED: issues') 'lead: a new issue is CHANGED'
    Set-Issues -Extra 1 -Label 'agent-ready,bug'
    Check ((Invoke-Gate 'lead').Out -eq 'CHANGED: issues') 'lead: a relabelled issue is CHANGED'
    Set-Issues -Extra 1 -Label 'agent-ready,bug' -Updated '2026-12-02T00:00:00Z'
    Check ((Invoke-Gate 'lead').Out -eq 'CHANGED: issues') 'lead: a comment (updatedAt) on an issue is CHANGED'
    Check ((Invoke-Gate 'lead').Out -eq 'NO CHANGE') 'lead: settled again'
    Set-Ci 'failure'
    Check ((Invoke-Gate 'lead').Out -eq 'CHANGED: main CI') 'lead: a red main run is CHANGED'
    Check ((Invoke-Gate 'coach').Out -match 'no saved state') 'coach: first run'
    Set-Ci 'success'
    Check ((Invoke-Gate 'coach').Out -eq 'CHANGED: main CI') 'coach watches main CI too'
    Check ((Invoke-Gate 'review').Out -match 'no saved state') 'review: first run'
    Set-Issues -Extra 0 -Updated '2026-12-09T00:00:00Z'; Set-Ci 'failure'
    Check ((Invoke-Gate 'review').Out -eq 'NO CHANGE') 'review ignores issues and main CI'
    $env:FAKE_GH_FAIL = '1'
    Check ((Invoke-Gate 'lead').Out -eq 'CHANGED: gh unreadable') 'lead: gh failing is CHANGED, once'
    Remove-Item Env:FAKE_GH_FAIL

    # Finding 4: the state moves only on -Commit, so a wake-up cut short sees the change again.
    Reset-State; Set-Prs; Set-Tasks; Set-Messages @(5); $null = Invoke-Gate
    Set-Prs $head2; Set-Messages @(5, 9)
    $r = Invoke-Gate -NoCommit
    Check ($r.Out -match '^CHANGED: PR #7, 1 new DM$') "a change is CHANGED (got '$($r.Out)')"
    $r = Invoke-Gate -NoCommit
    Check ($r.Out -match '^CHANGED: PR #7, 1 new DM$') "an uncommitted change (a killed wake-up) is reported again (got '$($r.Out)')"
    $c = Get-Result (& $script -Seat review -Commit 2>&1)
    Check ($c -eq 'COMMITTED') "-Commit promotes the pending observation (got '$c')"
    Check ((Invoke-Gate -NoCommit).Out -eq 'NO CHANGE') 'after the commit it settles'
    Reset-State
    $c = Get-Result (& $script -Seat review -Commit 2>&1)
    Check ($c -eq 'NOTHING PENDING') "-Commit with nothing observed does nothing (got '$c')"
    Check ((Get-Fields 'review') -eq 'nextWakeDue') "and writes only the next due time (got '$(Get-Fields 'review')')"
    # A change landing between the check and the commit is not lost: the commit saves what was checked.
    Reset-State; Set-Prs; $null = Invoke-Gate
    Set-Prs $head2; $null = Invoke-Gate -NoCommit
    Set-Prs ('c' * 40)
    $null = & $script -Seat review -Commit 2>&1
    Check ((Invoke-Gate).Out -match '^CHANGED: PR #7') 'a change between the check and the commit is seen next time'

    # #3257: every path ends with NEXT; the due time moves on every readable run and on -Commit; a passed one is LATE.
    $next = 'NEXT: ScheduleWakeup <=1800 s, then stop.'
    $lateLine = 'LATE: previous wake-up never scheduled the next'
    $past = '"2026-01-02T03:04:05.0000000Z"'
    Reset-State; Set-Prs; Set-Tasks; Set-Messages @(5)
    $r = Invoke-Gate -NoCommit
    Check (($r.Lines -join '|') -eq "CHANGED: no saved state|$next") "a first run is CHANGED, then NEXT, with no LATE (got '$($r.Lines -join '|')')"
    $c = @(& $script -Seat review -Commit 2>&1 | ForEach-Object { "$_" })
    Check (($c -join '|') -eq "COMMITTED|$next") "-Commit ends with NEXT (got '$($c -join '|')')"
    Check (Test-DueNow (Get-DueText 'review')) "-Commit sets the due time to now + 65 min (got '$(Get-DueText 'review')')"
    Check ((Get-Fields 'review') -eq 'board,prs,issues,ci,prHeads,dm,at,nextWakeDue') "and keeps the observation (got '$(Get-Fields 'review')')"
    $r = Invoke-Gate -NoCommit
    Check (($r.Lines -join '|') -eq "NO CHANGE|$next") "a run before the due time prints no LATE (got '$($r.Lines -join '|')')"
    Set-Due 'review' $past
    $before = Get-StateText 'review'
    $r = Invoke-Gate -NoCommit
    Check (($r.Lines -join '|') -eq "$lateLine|NO CHANGE|$next") "a run after the due time says LATE before NO CHANGE (got '$($r.Lines -join '|')')"
    Check (Test-DueNow (Get-DueText 'review')) "NO CHANGE moves the due time (got '$(Get-DueText 'review')')"
    Check ((Get-StateText 'review') -ceq $before) 'and leaves the rest of the state byte for byte'
    Check ((Invoke-Gate -NoCommit).Lines -notcontains $lateLine) 'LATE shows once'
    Set-Due 'review' $past; Set-Prs $head2
    $before = Get-StateText 'review'
    $r = Invoke-Gate -NoCommit
    Check (($r.Lines -join '|') -eq "$lateLine|CHANGED: PR #7|$next") "LATE comes before CHANGED too (got '$($r.Lines -join '|')')"
    Check (Test-DueNow (Get-DueText 'review')) "a CHANGED run moves the due time (got '$(Get-DueText 'review')')"
    Check ((Get-StateText 'review') -ceq $before) 'and leaves the rest of the committed state byte for byte'
    $r = Invoke-Gate -NoCommit
    Check (($r.Lines -join '|') -eq "CHANGED: PR #7|$next") "so the change is still there on the next run, without LATE (got '$($r.Lines -join '|')')"
    Set-Due 'review' $past
    $null = & $script -Seat review -Commit 2>&1
    Check (Test-DueNow (Get-DueText 'review')) 'the -Commit after it moves it too'
    Set-Due 'review' $past
    $r = Invoke-Gate -Woken -NoCommit
    Check ($r.Lines[0] -eq $lateLine -and (Test-DueNow (Get-DueText 'review'))) "a woken run says LATE and moves it (got '$($r.Lines -join '|')')"
    # A source that can't be read: LATE and NEXT still print, the due time stays.
    foreach ($v in 'FAKE_GH_FAIL', 'FAKE_BUS_FAIL') {
        Set-Due 'review' $past
        Set-Item "Env:$v" '1'; $r = Invoke-Gate -NoCommit; Remove-Item "Env:$v"
        Check ($r.Lines.Count -eq 3 -and $r.Lines[0] -eq $lateLine -and $r.Lines[1] -match '^CHANGED: (gh|bus) unreadable$' -and $r.Lines[2] -eq $next) "${v}: LATE, CHANGED, NEXT (got '$($r.Lines -join '|')')"
        Check ((Get-DueText 'review') -eq $past.Trim('"')) "${v}: the due time is not moved"
    }
    # A state with no due time (an older script's) or one that is no time: no LATE, and NO CHANGE sets it.
    foreach ($j in 'null', '"soon"', '5', '""') {
        Set-Due 'review' $j
        $r = Invoke-Gate -NoCommit
        Check (($r.Lines -join '|') -eq "NO CHANGE|$next" -and (Test-DueNow (Get-DueText 'review'))) "a due time of $j is unset (got '$($r.Lines -join '|')')"
        Set-Content -LiteralPath (Join-Path $dir 'wake-gate-review.json') -Encoding utf8 -Value (Get-StateText 'review' | ForEach-Object { $_ -replace ',"nextWakeDue":[^,}]*', '' })
    }
    $r = Invoke-Gate -NoCommit
    Check (($r.Lines -join '|') -eq "NO CHANGE|$next" -and (Test-DueNow (Get-DueText 'review'))) "a state without the field: no LATE, and it is set (got '$($r.Lines -join '|')')"
    # A file with only the due time is no saved state, and still LATE when it has passed; a corrupt file is neither.
    Set-Content -LiteralPath (Join-Path $dir 'wake-gate-review.json') -Encoding utf8 -Value "{`"nextWakeDue`":$past}"
    $r = Invoke-Gate -NoCommit
    Check (($r.Lines -join '|') -eq "$lateLine|CHANGED: no saved state|$next") "only a due time is no saved state (got '$($r.Lines -join '|')')"
    foreach ($bad in '{"board":', '[]', '5', '') {
        Remove-Item -Force (Join-Path $dir 'wake-gate-review.pending.json') -ErrorAction SilentlyContinue
        Set-Content -LiteralPath (Join-Path $dir 'wake-gate-review.json') -Encoding utf8 -Value $bad
        $c = @(& $script -Seat review -Commit 2>&1 | ForEach-Object { "$_" })
        Check (($c -join '|') -eq "NOTHING PENDING|$next" -and (Get-Fields 'review') -eq 'nextWakeDue') "-Commit over a corrupt state ('$bad') writes only the due time (got '$($c -join '|')', '$(Get-Fields 'review')')"
        Set-Content -LiteralPath (Join-Path $dir 'wake-gate-review.json') -Encoding utf8 -Value $bad
        $r = Invoke-Gate
        Check (($r.Lines -join '|') -eq "CHANGED: no saved state|$next" -and (Get-Fields 'review') -like 'board,*,nextWakeDue') "a corrupt state ('$bad') is no saved state, not LATE, and is overwritten (got '$($r.Lines -join '|')')"
    }
    Check (-not (Get-ChildItem $dir -Filter '*.tmp')) 'no temporary file is left'
    # A commit that can't replace the state (it's held open) keeps the old one with its old time, so the next run is LATE.
    Reset-State; $null = Invoke-Gate; $null = Invoke-Gate -Woken -NoCommit; Set-Due 'review' $past
    $held = [IO.File]::Open((Join-Path $dir 'wake-gate-review.json'), 'Open', 'Read', 'Read')
    try { $c = Get-Result (& $script -Seat review -Commit 2>&1) } finally { $held.Dispose() }
    Check ($c -eq 'COMMIT FAILED' -and (Get-DueText 'review') -eq $past.Trim('"')) "a failed commit keeps the old due time (got '$c', '$(Get-DueText 'review')')"
    # A commit that can't move the pending file (a folder in the state's place) still ends with NEXT.
    Reset-State; $null = Invoke-Gate -NoCommit
    Check ((Get-Fields 'review') -eq 'nextWakeDue') "a first run, before its commit, saves only the due time (got '$(Get-Fields 'review')')"
    Remove-Item -Force (Join-Path $dir 'wake-gate-review.json')
    New-Item -ItemType Directory (Join-Path $dir 'wake-gate-review.json\sub\wake-gate-review.pending.json') -Force | Out-Null
    New-Item -ItemType Directory (Join-Path $dir 'wake-gate-review.json\wake-gate-review.pending.json') -Force | Out-Null
    $c = @(& $script -Seat review -Commit 2>&1 | ForEach-Object { "$_" })
    Check (($c -join '|') -eq "COMMIT FAILED|$next") "a failed commit ends with NEXT (got '$($c -join '|')')"
    Remove-Item -Recurse -Force (Join-Path $dir 'wake-gate-review.json')
    $c = @(& $script -Seat 'bad name' 2>&1 | ForEach-Object { "$_" })
    Check (($c -join '|') -eq "CHANGED: bad seat name|$next") "a bad seat name ends with NEXT (got '$($c -join '|')')"
    # Only the always-on seats get a due time; the others never say LATE, even with one planted.
    Set-Issues; Set-Ci
    foreach ($s in 'lead', 'dev1', 'qa') {
        Reset-State; $null = Invoke-Gate "mailbot.$s"
        Check (Test-DueNow (Get-DueText $s)) "$s gets a due time, with the mailbot. prefix too"
    }
    foreach ($s in 'dev2', 'dev3', 'coach', 'docs') {
        Reset-State; $c = Get-Result (& $script -Seat $s -Commit 2>&1)
        Check ($c -eq 'NOTHING PENDING' -and (Get-Fields $s) -eq 'none') "${s}: -Commit with nothing observed writes no state (got '$c')"
        $null = Invoke-Gate $s; $r = Invoke-Gate $s
        Check ((Get-Fields $s) -eq 'board,prs,issues,ci,prHeads,dm,at' -and ($r.Lines -join '|') -eq "NO CHANGE|$next") "$s gets no due time (got '$(Get-Fields $s)')"
        Set-Due $s $past
        Check (((Invoke-Gate $s -NoCommit).Lines -join '|') -eq "NO CHANGE|$next") "$s never says LATE"
    }

    # A stale pending file is not promoted after an unreadable run.
    Reset-State; Set-Prs; $null = Invoke-Gate
    Set-Prs $head2; $null = Invoke-Gate -NoCommit
    $env:FAKE_GH_FAIL = '1'; $null = Invoke-Gate -NoCommit; Remove-Item Env:FAKE_GH_FAIL
    $c = Get-Result (& $script -Seat review -Commit 2>&1)
    Check ($c -eq 'NOTHING PENDING') "-Commit after an unreadable run has no stale pending to promote (got '$c')"

    # Finding 1: the key goes only to a process that proves it is the bus (a real HTTP server on loopback).
    $home1 = Join-Path $dir 'synhome'
    New-Item -ItemType Directory -Force (Join-Path $home1 'data') | Out-Null
    $secret = 'ab' * 32
    Set-Content -LiteralPath (Join-Path $home1 'data\bus-secret') -Value $secret -Encoding ascii
    $tcp = [Net.Sockets.TcpListener]::new([Net.IPAddress]::Loopback, 0); $tcp.Start(); $port = $tcp.LocalEndpoint.Port; $tcp.Stop()
    Set-Content -LiteralPath (Join-Path $home1 'synapse.config.json') -Encoding utf8 -Value (ConvertTo-Json @{ server = @{ host = '127.0.0.1'; port = $port } })
    $keyLog = Join-Path $dir 'keys.log'
    $serverBlock = {
        param($port, $secret, $honest, $keyLog, $dir, $delayMs)
        $l = [Net.HttpListener]::new(); $l.Prefixes.Add("http://127.0.0.1:$port/"); $l.Start()
        while ($true) {
            # A blocking GetContext() can't be interrupted: Stop-Job then waits about two minutes. Poll instead (#2051).
            $pending = $l.GetContextAsync()
            while (-not $pending.Wait(100)) { }
            $c = $pending.Result; $rq = $c.Request; $path = $rq.Url.AbsolutePath
            if ($rq.Headers['X-Dev-Key']) { Add-Content -LiteralPath $keyLog -Value "$($rq.Headers['X-Dev-Key']) $path" }
            if ($path -eq '/api/bus-proof') {
                $nonce = $rq.QueryString['nonce']; $pid1 = 1234; $inst = 'inst-1'
                $h = New-Object Security.Cryptography.HMACSHA256 (, [Text.Encoding]::UTF8.GetBytes($(if ($honest) { $secret } else { 'cd' * 32 })))
                $proof = ([BitConverter]::ToString($h.ComputeHash([Text.Encoding]::UTF8.GetBytes("synapse-bus-proof-v1`n$nonce`n$pid1`n$inst"))) -replace '-', '').ToLowerInvariant()
                $body = ConvertTo-Json @{ pid = $pid1; instance = $inst; proof = $proof } -Compress
            } elseif ($path -eq '/api/tasks') {
                # A busy bus (#2591): the board answer comes $delayMs late.
                if ($delayMs) { Start-Sleep -Milliseconds $delayMs }
                $body = '{"tasks":[]}'
            }
            else { $body = '{"messages":[]}' }
            # The client may have given up on a slow answer: a write to its closed connection must not stop the server.
            try {
                $bytes = [Text.Encoding]::UTF8.GetBytes($body); $c.Response.ContentType = 'application/json'; $c.Response.ContentLength64 = $bytes.Length
                $c.Response.OutputStream.Write($bytes, 0, $bytes.Length); $c.Response.Close()
            } catch { }
        }
    }
    function Invoke-RealBusGate {
        $env:SYNAPSE_HOME = $home1; $env:SYNAPSE_KEY_MAILCRANE = 'sekrit-key'; $env:MAILCRANE_WAKE_DIR = $dir; $env:WAKE_GATE_GH = $fakeGh; $env:FAKE_DIR = $dir
        Remove-Item Env:WAKE_GATE_BUS -ErrorAction SilentlyContinue
        $out = Get-Result (& $script -Seat review 2>&1)
        Remove-Item Env:SYNAPSE_HOME, Env:SYNAPSE_KEY_MAILCRANE
        $out
    }

    # #2051: with no key in the environment, the key comes from <SYNAPSE_HOME>/.env as the Synapse client reads it.
    function Invoke-EnvFileGate([string] $EnvFileBytesText, [string] $EnvValue) {
        Reset-State; Set-Prs; Remove-Item -Force $keyLog -ErrorAction SilentlyContinue
        $envPath = Join-Path $home1 '.env'
        Remove-Item -Force $envPath -ErrorAction SilentlyContinue
        if ($null -ne $EnvFileBytesText) { [IO.File]::WriteAllText($envPath, $EnvFileBytesText, [Text.UTF8Encoding]::new($false)) }
        $env:SYNAPSE_HOME = $home1; $env:MAILCRANE_WAKE_DIR = $dir; $env:WAKE_GATE_GH = $fakeGh; $env:FAKE_DIR = $dir
        Remove-Item Env:WAKE_GATE_BUS -ErrorAction SilentlyContinue
        if ($EnvValue) { $env:SYNAPSE_KEY_MAILCRANE = $EnvValue } else { Remove-Item Env:SYNAPSE_KEY_MAILCRANE -ErrorAction SilentlyContinue }
        $o = Get-Result (& $script -Seat review 2>&1)
        Remove-Item Env:SYNAPSE_HOME, Env:SYNAPSE_KEY_MAILCRANE -ErrorAction SilentlyContinue
        $o
    }
    $envFileCases = {
        $cases = @(
            @('plain line', "SYNAPSE_KEY_MAILCRANE=file-key-1`n", 'file-key-1'),
            @('single quotes', "SYNAPSE_KEY_MAILCRANE='file-key-3'", 'file-key-3'),
            @('CRLF, BOM, comment, blank, export, double quotes', "$([char]0xFEFF)# c`r`n`r`nOTHER=x`r`nexport SYNAPSE_KEY_MAILCRANE = `"file-key-2`"`r`n", 'file-key-2')
        )
        foreach ($c in $cases) {
            $out = Invoke-EnvFileGate $c[1] $null
            Check ($out -eq 'CHANGED: no saved state') ".env ($($c[0])) is read (got '$out')"
            Check ((Test-Path $keyLog) -and "$(Get-Content -Raw $keyLog)" -match "$([regex]::Escape($c[2])) /api/tasks") ".env ($($c[0])) key reaches the proven bus"
            Check ("$out" -notmatch [regex]::Escape($c[2]) -and -not (Get-ChildItem $dir -Filter 'wake-gate-*.json' | Where-Object { (Get-Content -Raw $_.FullName) -match [regex]::Escape($c[2]) })) 'the key is not in the output or the state files'
        }
        $out = Invoke-EnvFileGate "SYNAPSE_KEY_MAILCRANE=file-key-4`n" 'env-key-5'
        Check ((Test-Path $keyLog) -and "$(Get-Content -Raw $keyLog)" -match 'env-key-5 /api/tasks' -and "$(Get-Content -Raw $keyLog)" -notmatch 'file-key-4') 'an environment value wins over the file'
        foreach ($c in @(@('.env without the key', "OTHER=1`n"), @('an empty value', "SYNAPSE_KEY_MAILCRANE=`n"), @('an empty quoted value', "SYNAPSE_KEY_MAILCRANE=''`r`n"))) {
            $out = Invoke-EnvFileGate $c[1] $null
            Check ($out -match 'bus unreadable') "$($c[0]) is bus unreadable (got '$out')"
            Check (-not (Test-Path $keyLog)) "$($c[0]): no key is sent"
        }
        # An unreadable .env (a directory in its place) is bus unreadable too.
        Reset-State; Set-Prs; Remove-Item -Force $keyLog -ErrorAction SilentlyContinue
        Remove-Item -Force (Join-Path $home1 '.env') -ErrorAction SilentlyContinue
        New-Item -ItemType Directory (Join-Path $home1 '.env') | Out-Null
        $env:SYNAPSE_HOME = $home1; $env:MAILCRANE_WAKE_DIR = $dir; $env:WAKE_GATE_GH = $fakeGh; $env:FAKE_DIR = $dir; Remove-Item Env:SYNAPSE_KEY_MAILCRANE, Env:WAKE_GATE_BUS -ErrorAction SilentlyContinue
        $out = Get-Result (& $script -Seat review 2>&1)
        Remove-Item Env:SYNAPSE_HOME -ErrorAction SilentlyContinue
        Remove-Item -Recurse -Force (Join-Path $home1 '.env')
        Check ($out -match 'bus unreadable' -and -not (Test-Path $keyLog)) "an unreadable .env is bus unreadable (got '$out')"
        # The registry's keyEnv names the variable.
        Reset-State; Set-Prs
        Set-Content -LiteralPath (Join-Path $home1 'projects.json') -Encoding utf8 -Value (ConvertTo-Json @{ version = 1; projects = @{ mailcrane = @{ root = 'x'; keyEnv = 'SYNAPSE_KEY_OTHER' } } } -Depth 5)
        $out = Invoke-EnvFileGate "SYNAPSE_KEY_MAILCRANE=wrong-key`nSYNAPSE_KEY_OTHER=bound-key`n" $null
        Check ((Test-Path $keyLog) -and "$(Get-Content -Raw $keyLog)" -match 'bound-key /api/tasks') 'the key name comes from the registry binding'
        Remove-Item -Force (Join-Path $home1 'projects.json'), (Join-Path $home1 '.env') -ErrorAction SilentlyContinue
    }
    foreach ($honest in $false, $true) {
        Reset-State; Set-Prs; Remove-Item -Force $keyLog -ErrorAction SilentlyContinue
        $job = Start-Job -ScriptBlock $serverBlock -ArgumentList $port, $secret, $honest, $keyLog, $dir
        try {
            $up = $false
            for ($i = 0; $i -lt 50 -and -not $up; $i++) { try { $null = Invoke-RestMethod "http://127.0.0.1:$port/api/ping" -TimeoutSec 1; $up = $true } catch { Start-Sleep -Milliseconds 200 } }
            Remove-Item -Force $keyLog -ErrorAction SilentlyContinue
            $out = Invoke-RealBusGate
            if ($honest) {
                Check ($out -eq 'CHANGED: no saved state') "a bus that proves itself is read (got '$out')"
                Check ((Test-Path $keyLog) -and "$(Get-Content -Raw $keyLog)" -match 'sekrit-key /api/tasks') 'and gets the key'
                & $envFileCases
            } else {
                Check ($out -match 'bus unreadable') "a process that fails the proof is bus unreadable (got '$out')"
                Check (-not (Test-Path $keyLog)) 'and never receives the key'
            }
        } finally { Stop-Job $job -ErrorAction SilentlyContinue; Remove-Job $job -Force -ErrorAction SilentlyContinue }
    }

    # #2591: a slow bus. A board answer 9.5 s late is read (the limit is 20 s); one that never comes in time is
    # `bus slow` (not `bus unreadable`) after one retry, writes no state and skips the message read; a refused
    # connection is still `bus unreadable`.
    function Start-SlowBus([int] $DelayMs) {
        $j = Start-Job -ScriptBlock $serverBlock -ArgumentList $port, $secret, $true, $keyLog, $dir, $DelayMs
        $up = $false
        for ($i = 0; $i -lt 50 -and -not $up; $i++) { try { $null = Invoke-RestMethod "http://127.0.0.1:$port/api/ping" -TimeoutSec 1; $up = $true } catch { Start-Sleep -Milliseconds 200 } }
        Remove-Item -Force $keyLog -ErrorAction SilentlyContinue
        return $j
    }
    function Get-KeyedPaths { if (Test-Path $keyLog) { @(Get-Content -LiteralPath $keyLog | ForEach-Object { ($_ -split ' ')[-1] }) } else { @() } }
    Reset-State; Set-Prs
    $job = Start-SlowBus 9500
    try {
        $out = Invoke-RealBusGate
        Check ($out -eq 'CHANGED: no saved state' -and $out -notmatch 'bus unreadable|bus slow') "a bus that answers in 9.5 s is read normally (got '$out')"
        Check ((Test-Path (Join-Path $dir 'wake-gate-review.pending.json'))) 'and its observation is kept'
    } finally { Stop-Job $job -ErrorAction SilentlyContinue; Remove-Job $job -Force -ErrorAction SilentlyContinue }
    Reset-State; Set-Prs
    $job = Start-SlowBus 2000
    $env:WAKE_GATE_BUS_TIMEOUT_MS = '1500'
    try {
        $sw = [Diagnostics.Stopwatch]::StartNew()
        $out = Invoke-RealBusGate
        $ms = [int]$sw.Elapsed.TotalMilliseconds
        $paths = @(Get-KeyedPaths)
        Check ($out -eq 'CHANGED: bus slow' -and $out -notmatch 'unreadable') "a bus that never answers in time is 'bus slow' (got '$out')"
        Check (@($paths | Where-Object { $_ -eq '/api/tasks' }).Count -eq 2) "the board read was tried twice (got '$($paths -join ',')')"
        Check (@($paths | Where-Object { $_ -eq '/api/messages' }).Count -eq 0) 'the message read is skipped after it'
        Check ($ms -lt (2 * 1500 + 8000)) "it ends within two limits and a margin ($ms ms)"
        Check (-not (Test-Path (Join-Path $dir 'wake-gate-review.json')) -and -not (Test-Path (Join-Path $dir 'wake-gate-review.pending.json'))) 'and writes no state'
    } finally { Remove-Item Env:WAKE_GATE_BUS_TIMEOUT_MS -ErrorAction SilentlyContinue; Stop-Job $job -ErrorAction SilentlyContinue; Remove-Job $job -Force -ErrorAction SilentlyContinue }
    # Nothing listens on the port: a refusal, not a slow bus.
    Reset-State; Set-Prs; Remove-Item -Force $keyLog -ErrorAction SilentlyContinue
    $out = Invoke-RealBusGate
    Check ($out -eq 'CHANGED: bus unreadable') "a refused connection is still bus unreadable (got '$out')"

    # The line is one line under 200 bytes, also with many changed PRs.
    $many = 1..30 | ForEach-Object { @{ number = 1000 + $_; isDraft = $false; headRefOid = "$_".PadLeft(40, 'c'); body = ''; labels = @(@{ name = 'fleet' }); statusCheckRollup = @() } }
    Reset-State; Set-Prs; $null = Invoke-Gate
    Set-Content -LiteralPath (Join-Path $dir 'prs.json') -Encoding utf8 -Value (ConvertTo-Json @($many) -Depth 6)
    $r = Invoke-Gate
    Check ($r.Lines.Count -eq 2 -and $r.Lines[0] -eq $r.Out -and [Text.Encoding]::UTF8.GetByteCount($r.Out) -lt 200) "the result is one line under 200 bytes (got $([Text.Encoding]::UTF8.GetByteCount($r.Out)))"
} finally {
    Remove-Item Env:SYNAPSE_HOME, Env:SYNAPSE_KEY_MAILCRANE, Env:MAILCRANE_WAKE_DIR, Env:WAKE_GATE_GH, Env:WAKE_GATE_BUS, Env:FAKE_DIR, Env:FAKE_GH_FAIL, Env:FAKE_BUS_FAIL -ErrorAction SilentlyContinue
    Remove-Item -Recurse -Force $dir -ErrorAction SilentlyContinue
}
if ($failed) { Write-Output "$failed failed"; exit 1 }
exit 0
