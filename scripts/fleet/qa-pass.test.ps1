<#
.SYNOPSIS
Tests qa-pass.ps1 (#762) against a fake `gh`: it passes only the tested head, sets mailbot-qa/passed on
that exact SHA with the level, backs out when the head moves mid-call, and -Revoke takes a pass back.

.EXAMPLE
scripts/fleet/qa-pass.test.ps1
Prints one line per check and exits 0, or 1 when any check failed.
#>
$script = Join-Path $PSScriptRoot 'qa-pass.ps1'
$dir = Join-Path ([IO.Path]::GetTempPath()) "qa-pass-test-$PID"
New-Item -ItemType Directory -Force $dir | Out-Null
$failed = 0
# The cases set and clear MERGE_FLEET_ACCOUNT in this process: put the caller's back at the end.
$savedFleetAccount = $env:MERGE_FLEET_ACCOUNT
function Check([bool] $ok, [string] $what) {
    if ($ok) { Write-Output "ok   $what" } else { Write-Output "FAIL $what"; $script:failed++ }
}

$old = 'aaaaaaa1111111111111111111111111111111aa'
$new = 'bbbbbbb2222222222222222222222222222222bb'

# The fake gh: `pr view` answers FAKE_HEAD the first time and FAKE_HEAD2 (when set) after that, so a
# head that moves mid-call can be reproduced; writes are logged.
$fake = Join-Path $dir 'gh.ps1'
Set-Content -LiteralPath $fake -Encoding utf8 -Value @'
$all = $args -join ' '
$log = Join-Path $env:FAKE_DIR 'calls.txt'
# The fleet account, and review's clearance (rule 113): FAKE_CLEARED is the login that set
# mailbot-review/cleared on the commit, or empty for none.
if ($args[0] -eq 'api' -and $args[1] -eq 'user') { $env:FAKE_USER; exit 0 }
if ($args[0] -eq 'api' -and "$($args[1])" -match '/commits/[0-9a-f]+/statuses') {
    # FAKE_QA_PASSED: the login that set a mailbot-qa/passed success on it (#1822), or empty;
    # FAKE_FAIL_STATUSES: the read fails.
    if ($env:FAKE_FAIL_STATUSES) { exit 1 }
    $list = @()
    if ($env:FAKE_QA_PASSED) { $list += '{"context":"mailbot-qa/passed","state":"success","description":"light","created_at":"2026-11-29T10:05:00Z","creator":{"login":"' + $env:FAKE_QA_PASSED + '"}}' }
    if ($env:FAKE_CLEARED) { $list += '{"context":"mailbot-review/cleared","state":"success","created_at":"2026-11-29T10:00:00Z","creator":{"login":"' + $env:FAKE_CLEARED + '"}}' }
    '[' + ($list -join ',') + ']'
    exit 0
}
# The REST file list (#2436), as the jq prints it: FAKE_PR_FILES lines, or a failed read.
if ($args[0] -eq 'api' -and $args[1] -eq '--paginate' -and "$($args[2])" -match '/pulls/\d+/files') {
    if ($env:FAKE_PR_FILES_FAIL) { exit 1 }
    $env:FAKE_PR_FILES; exit 0
}
$count = Join-Path $env:FAKE_DIR 'views.txt'
if ($args[0] -eq 'pr' -and $args[1] -eq 'view') {
    $n = if (Test-Path $count) { [int](Get-Content $count) } else { 0 }
    Set-Content -LiteralPath $count -Value ($n + 1)
    if ($n -ge 1 -and $env:FAKE_FAIL_REREAD) { exit 1 }
    $h = if ($n -ge 1 -and $env:FAKE_HEAD2) { $env:FAKE_HEAD2 } else { $env:FAKE_HEAD }
    $labels = if ($env:FAKE_LABELS) { $env:FAKE_LABELS } else { '[]' }
    # The PR's files (asked only by -Fail): FAKE_FILES, an android/ file by default; FAKE_NO_FILES leaves them out.
    $files = if ($env:FAKE_NO_FILES) { '' } elseif ($env:FAKE_FILES) { ',"files":' + $env:FAKE_FILES } else { ',"files":[{"path":"android/app/src/main/Reader.kt"}]' }
    if ($env:FAKE_CHANGED) { $files += ',"changedFiles":' + $env:FAKE_CHANGED }
    if ($env:FAKE_NO_LABELS) { '{"state":"' + $env:FAKE_STATE + '","headRefOid":"' + $h + '"' + $files + '}' }
    else { '{"state":"' + $env:FAKE_STATE + '","headRefOid":"' + $h + '","labels":' + $labels + $files + '}' }
    exit 0
}
# FAKE_FLAKY: the first add-label and the first comment fail (a transient error); FAKE_BROKEN: they always fail.
$writeKind = if ("$all" -match 'add-label') { 'label' } elseif ($args[0] -eq 'pr' -and $args[1] -eq 'comment') { 'comment' } else { '' }
if ($writeKind -and $env:FAKE_BROKEN) { exit 1 }
if ($writeKind -and $env:FAKE_FLAKY) {
    $mark = Join-Path $env:FAKE_DIR "flaky-$writeKind.txt"
    if (-not (Test-Path $mark)) { Set-Content -LiteralPath $mark -Value 1; exit 1 }
}
# A comment body comes through --body-file: log its text, as the checks read the calls.
$i = [array]::IndexOf($args, '--body-file')
if ($i -ge 0) { $all = $all + ' ' + (Get-Content -Raw -LiteralPath $args[$i + 1]) }
Add-Content -LiteralPath $log -Value $all
exit 0
'@

function Invoke-QaPass([string[]] $Arguments, [string] $Head = $old, [string] $Head2 = '', [string] $State = 'OPEN',
        [string] $Cleared = 'fleet-bot', [string] $Labels = '', [switch] $NoLabels, [string] $QaPassed = '',
        [string] $User = 'fleet-bot', [string] $Files = '', [switch] $NoFiles, [string] $MergeAccount = '',
        [string] $Changed = '', [string] $PrFiles = '', [switch] $PrFilesFail) {
    $env:FAKE_CHANGED = $Changed
    $env:FAKE_PR_FILES = $PrFiles
    $env:FAKE_PR_FILES_FAIL = $(if ($PrFilesFail) { '1' } else { '' })
    $env:FAKE_QA_PASSED = $QaPassed
    $env:FAKE_FILES = $Files
    $env:FAKE_NO_FILES = $(if ($NoFiles) { '1' } else { '' })
    $env:FAKE_LABELS = $Labels
    $env:FAKE_NO_LABELS = $(if ($NoLabels) { '1' } else { '' })
    $env:QA_PASS_GH = $fake
    $env:FAKE_USER = $User
    $env:FAKE_CLEARED = $Cleared
    Remove-Item Env:MERGE_FLEET_ACCOUNT -ErrorAction SilentlyContinue
    if ($MergeAccount) { $env:MERGE_FLEET_ACCOUNT = $MergeAccount }
    $env:FAKE_DIR = $dir
    $env:FAKE_HEAD = $Head
    $env:FAKE_HEAD2 = $Head2
    $env:FAKE_STATE = $State
    $env:FLEET_RETRY_SECONDS = '0'
    Remove-Item -Force (Join-Path $dir 'calls.txt'), (Join-Path $dir 'views.txt'), (Join-Path $dir 'flaky-label.txt'), (Join-Path $dir 'flaky-comment.txt') -ErrorAction SilentlyContinue
    $out = & powershell.exe -NoProfile -ExecutionPolicy Bypass -File $script @Arguments 2>&1
    $calls = if (Test-Path (Join-Path $dir 'calls.txt')) { Get-Content (Join-Path $dir 'calls.txt') -Raw } else { '' }
    [pscustomobject]@{ Code = $LASTEXITCODE; Out = ($out -join "`n"); Calls = $calls }
}

# force-qa (#1080 review): a light pass is refused, a verified one isn't, and unread labels refuse light.
$r = Invoke-QaPass @('-Pr', '7', '-Sha', 'aaaaaaa', '-Level', 'light') -Labels '[{"name":"needs-qa"},{"name":"force-qa"}]'
Check ($r.Code -eq 2 -and $r.Out -match 'it has force-qa' -and $r.Calls -notmatch 'context=mailbot-qa/passed') 'force-qa refuses a light pass, and no status is set'
$r = Invoke-QaPass @('-Pr', '7', '-Sha', 'aaaaaaa', '-Level', 'light', '-Force') -Labels '[{"name":"force-qa"}]'
Check ($r.Code -eq 2 -and $r.Calls -notmatch 'context=mailbot-qa/passed') "-Force doesn't get a light pass past force-qa"
$r = Invoke-QaPass @('-Pr', '7', '-Sha', 'aaaaaaa', '-Level', 'verified') -Labels '[{"name":"force-qa"}]'
Check ($r.Code -eq 0 -and $r.Calls -match 'description=verified') 'force-qa still takes a verified pass'
$r = Invoke-QaPass @('-Pr', '7', '-Sha', 'aaaaaaa', '-Level', 'light') -NoLabels
Check ($r.Code -eq 2 -and $r.Out -match "labels couldn't be read" -and $r.Calls -notmatch 'context=mailbot-qa/passed') 'unread labels refuse a light pass'

# Rule 113 (#928): only a head review has cleared.
$r = Invoke-QaPass @('-Pr', '7', '-Sha', 'aaaaaaa', '-Level', 'verified') -Cleared ''
Check ($r.Code -eq 2 -and $r.Out -match "review hasn't cleared aaaaaaa" -and $r.Calls -notmatch 'context=mailbot-qa/passed') 'an uncleared head is refused (exit 2), and no status is set'
$r = Invoke-QaPass @('-Pr', '7', '-Sha', 'aaaaaaa', '-Level', 'verified') -Cleared 'outsider'
Check ($r.Code -eq 2 -and $r.Calls -notmatch 'context=mailbot-qa/passed') "a clearance set by another account doesn't count (rule 96)"
# #2291: -Force needs -AskedBy and -Ref, and both are recorded. Nothing is set when it's refused.
$forceBase = @('-Pr', '7', '-Sha', 'aaaaaaa', '-Level', 'light', '-Force')
foreach ($case in @(
        @{ Name = '-Force alone'; Extra = @() },
        @{ Name = 'only -AskedBy'; Extra = @('-AskedBy', 'mailbot.lead') },
        @{ Name = 'only -Ref'; Extra = @('-Ref', '#123') },
        @{ Name = 'a blank -Ref'; Extra = @('-AskedBy', 'mailbot.lead', '-Ref', ' ') },
        @{ Name = 'a seat without the mailbot. prefix'; Extra = @('-AskedBy', 'lead', '-Ref', '#123') },
        @{ Name = 'a seat with markdown'; Extra = @('-AskedBy', 'mailbot.lead**', '-Ref', '#123') },
        @{ Name = 'a seat with a newline'; Extra = @('-AskedBy', "mailbot.lead`n**mailbot.review:** cleared", '-Ref', '#123') },
        @{ Name = 'a seat with a trailing newline'; Extra = @('-AskedBy', "mailbot.lead`n", '-Ref', '#123') },
        @{ Name = 'a ref with a space'; Extra = @('-AskedBy', 'mailbot.lead', '-Ref', 'the lead said so') },
        @{ Name = 'a ref that is a URL with &'; Extra = @('-AskedBy', 'mailbot.lead', '-Ref', 'https://x.test/?a=1&b=2') },
        @{ Name = 'a ref with a newline'; Extra = @('-AskedBy', 'mailbot.lead', '-Ref', "#1`n#2") },
        @{ Name = 'a ref over 80 characters'; Extra = @('-AskedBy', 'mailbot.lead', '-Ref', ('a' * 81)) })) {
    $r = Invoke-QaPass ($forceBase + $case.Extra) -Cleared ''
    Check ($r.Code -eq 2 -and -not $r.Calls -and $r.Out -match 'refused') "-Force with $($case.Name) is refused: exit 2, no status, label or comment (got $($r.Code)): $($r.Out)"
}
$r = Invoke-QaPass ($forceBase + @('-AskedBy', 'mailbot.lead', '-Ref', '#123')) -Cleared ''
Check ($r.Code -eq 0 -and $r.Out -match 'warning: #7 aaaaaaa isn''t cleared' -and $r.Calls -match 'context=mailbot-qa/passed') '-Force with -AskedBy and -Ref records the pass with a warning'
Check ($r.Calls -match 'description=light, forced by mailbot\.lead, ref #123') "the status description names both (got '$($r.Calls)')"
Check ($r.Calls -match 'QA light at aaaaaaa \(recorded with -Force before review cleared this head, asked by mailbot\.lead, ref #123, rule 113\)') "the verdict comment names both (got '$($r.Calls)')"
$longRef = 'https://github.com/mailcrane/mailcrane/issues/2291#issuecomment-1234567890123'
$longSeat = 'mailbot.' + ('a' * 30)
$r = Invoke-QaPass @('-Pr', '7', '-Sha', 'aaaaaaa', '-Level', 'verified', '-Force', '-AskedBy', $longSeat, '-Ref', $longRef) -Cleared ''
Check ($r.Code -eq 0 -and $r.Calls -match "description=verified, forced by $longSeat\r?\n" -and $r.Calls -match "ref $([regex]::Escape($longRef))") 'a pair too long for the 140-character status: the status keeps the seat, the comment keeps the whole ref'
$r = Invoke-QaPass ($forceBase + @('-AskedBy', 'mailbot.lead', '-Ref', '#123')) -Cleared 'fleet-bot'
Check ($r.Code -eq 0 -and $r.Calls -match '(?m)description=light\r?$' -and $r.Calls -notmatch 'forced by' -and $r.Calls -notmatch 'recorded with -Force') '-Force on a head review has cleared is ignored: nothing recorded as forced'
$r = Invoke-QaPass @('-Pr', '7', '-Sha', 'aaaaaaa', '-Level', 'light', '-Force') -Cleared 'fleet-bot'
Check ($r.Code -eq 0) '-Force on a cleared head needs no -AskedBy or -Ref'
$env:MERGE_FLEET_ACCOUNT = 'fleet-bot'
$r = Invoke-QaPass @('-Pr', '7', '-Sha', 'aaaaaaa', '-Level', 'verified')
Check ($r.Code -eq 0) 'a cleared head passes (the fleet account from the environment too)'

# A transient failure of the label or the verdict is retried once (as clear.ps1).
$env:FAKE_FLAKY = '1'
$r = Invoke-QaPass @('-Pr', '7', '-Sha', 'aaaaaaa', '-Level', 'verified')
Remove-Item Env:FAKE_FLAKY
Check ($r.Code -eq 0 -and $r.Calls -match 'add-label qa-verified' -and $r.Calls -match 'QA verified at aaaaaaa') "a failed label and verdict are tried again and succeed (got $($r.Code))"

# 1. The tested head: status on its full SHA with the level, then the label, then the comment.
$r = Invoke-QaPass @('-Pr', '7', '-Sha', 'aaaaaaa', '-Level', 'verified')
Check ($r.Code -eq 0) 'passes the tested head (exit 0)'
Check ($r.Calls -match "statuses/$old -f state=success -f context=mailbot-qa/passed -f description=verified") 'status set on the full tested SHA, level in the description'
Check ($r.Calls -match 'add-label qa-verified' -and $r.Calls -match '#7 aaaaaaa: QA verified at aaaaaaa') 'label and verdict follow'
$r = Invoke-QaPass @('-Pr', '7', '-Sha', 'aaaaaaa', '-Level', 'light', '-Note', 'no device check needed')
Check ($r.Code -eq 0 -and $r.Calls -match 'description=light' -and $r.Calls -match 'add-label qa-light' -and $r.Calls -match 'QA light at aaaaaaa: no device check needed') '-Level light, with a note'

# 2. A level is required; the head has already moved; bad input; a closed PR.
$r = Invoke-QaPass @('-Pr', '7', '-Sha', 'aaaaaaa')
Check ($r.Code -eq 2 -and -not $r.Calls) 'refused without -Level'
$r = Invoke-QaPass @('-Pr', '7', '-Sha', 'aaaaaaa', '-Level', 'verified') -Head $new
Check ($r.Code -eq 2 -and -not $r.Calls -and $r.Out -match 'test the new head') 'refuses when the head moved before the call'
$r = Invoke-QaPass @('-Pr', '7', '-Sha', 'abc', '-Level', 'verified')
Check ($r.Code -eq 2 -and -not $r.Calls) 'a SHA under 7 characters is refused'
$r = Invoke-QaPass @('-Pr', '7', '-Sha', 'aaaaaaa', '-Level', 'verified') -State 'MERGED'
Check ($r.Code -eq 2 -and -not $r.Calls) 'a merged PR is refused'

# 3. The head moves while the status is set: no label, no verdict, exit 2; the status stays on the tested commit.
$r = Invoke-QaPass @('-Pr', '7', '-Sha', 'aaaaaaa', '-Level', 'verified') -Head $old -Head2 $new
Check ($r.Code -eq 2) 'a head that moves mid-call is refused'
Check ($r.Calls -match "statuses/$old" -and $r.Calls -notmatch "statuses/$new") 'the status landed only on the tested commit'
Check ($r.Calls -notmatch 'add-label' -and $r.Calls -match 'remove-label qa-verified' -and $r.Calls -notmatch 'QA verified at') 'no label or verdict for the moved head'

# 4. -Revoke: failure on the SHA, labels off, reason in the comment; an older SHA needs the full SHA.
$r = Invoke-QaPass @('-Pr', '7', '-Sha', 'aaaaaaa', '-Revoke')
Check ($r.Code -eq 2 -and -not $r.Calls) '-Revoke needs -Reason'
$r = Invoke-QaPass @('-Pr', '7', '-Sha', 'aaaaaaa', '-Revoke', '-Reason', 'tested the wrong APK')
Check ($r.Code -eq 0 -and $r.Calls -match "statuses/$old -f state=failure -f context=mailbot-qa/passed" -and $r.Calls -match 'remove-label qa-verified' -and $r.Calls -match 'QA pass taken back: tested the wrong APK') '-Revoke on the head'
$r = Invoke-QaPass @('-Pr', '7', '-Sha', $old, '-Revoke', '-Reason', 'x') -Head $new
Check ($r.Code -eq 0 -and $r.Calls -match "statuses/$old -f state=failure" -and $r.Calls -notmatch 'remove-label') "revoking an older commit by its full SHA leaves the head's labels"

# 5. -Fail (#1822): QA's findings on the tested head's full SHA, a fixed description, the reason in the comment.
$r = Invoke-QaPass @('-Pr', '7', '-Sha', 'aaaaaaa', '-Fail', '-Reason', 'the reader crashes on rotate')
Check ($r.Code -eq 0) "-Fail records QA's findings (exit 0, got $($r.Code)): $($r.Out)"
Check ($r.Calls -match "statuses/$old -f state=failure -f context=mailbot-qa/findings -f description=QA found problems at aaaaaaa") "-Fail's status is on the full tested SHA, context mailbot-qa/findings (got '$($r.Calls)')"
Check ($r.Calls -match '#7 aaaaaaa: QA found problems: the reader crashes on rotate' -and $r.Calls -notmatch 'context=mailbot-qa/passed' -and $r.Calls -notmatch 'label') '-Fail posts the reason, sets no pass and touches no label'
$r = Invoke-QaPass @('-Pr', '7', '-Sha', 'aaaaaaa', '-Fail', '-Reason', 'x') -Cleared ''
Check ($r.Code -eq 0 -and $r.Calls -match 'context=mailbot-qa/findings') '-Fail needs no clearance: findings are findings'
foreach ($bad in @(@('-Fail'), @('-Fail', '-Reason', ' '), @('-Fail', '-Reason', 'x', '-Level', 'light'), @('-Fail', '-Revoke', '-Reason', 'x'),
        @('-Fail', '-Reason', 'x', '-Note', 'steps'), @('-Fail', '-Reason', 'x', '-Force'))) {
    $r = Invoke-QaPass (@('-Pr', '7', '-Sha', 'aaaaaaa') + $bad)
    Check ($r.Code -eq 2 -and -not $r.Calls) "-Fail refuses '$($bad -join ' ')' (exit $($r.Code))"
}
$r = Invoke-QaPass @('-Pr', '7', '-Sha', 'aaaaaaa', '-Fail', '-Reason', 'x') -Head $new
Check ($r.Code -eq 2 -and -not $r.Calls) '-Fail refuses when the head moved before the call'
$r = Invoke-QaPass @('-Pr', '7', '-Sha', 'aaaaaaa', '-Fail', '-Reason', 'x') -State 'CLOSED'
Check ($r.Code -eq 2 -and -not $r.Calls) '-Fail refuses a closed PR'
$r = Invoke-QaPass @('-Pr', '7', '-Sha', 'aaaaaaa', '-Fail', '-Reason', 'x') -QaPassed 'fleet-bot'
Check ($r.Code -eq 2 -and $r.Out -match 'has a QA pass' -and $r.Out -match '-Revoke' -and -not $r.Calls) "-Fail on a head with the fleet's QA pass is refused: revoke it first (got $($r.Code)): $($r.Out)"
$r = Invoke-QaPass @('-Pr', '7', '-Sha', 'aaaaaaa', '-Fail', '-Reason', 'x') -QaPassed 'outsider'
Check ($r.Code -eq 0 -and $r.Calls -match 'context=mailbot-qa/findings') "another account's pass doesn't block -Fail (rule 96)"
$env:FAKE_FAIL_REREAD = '1'
$r = Invoke-QaPass @('-Pr', '7', '-Sha', 'aaaaaaa', '-Fail', '-Reason', 'x')
Remove-Item Env:FAKE_FAIL_REREAD
Check ($r.Code -eq 1 -and $r.Out -match 'QA findings status on aaaaaaa is set' -and $r.Calls -notmatch 'QA found problems:') "-Fail with a failed re-read says the status is set (got $($r.Code)): $($r.Out)"
$r = Invoke-QaPass @('-Pr', '7', '-Sha', 'aaaaaaa', '-Fail', '-Reason', 'x') -Head $old -Head2 $new
Check ($r.Code -eq 2 -and $r.Out -match 'bbbbbbb' -and $r.Calls -match "statuses/$old" -and $r.Calls -notmatch "statuses/$new" -and $r.Calls -notmatch 'QA found problems:') "-Fail with a head that moves mid-call: exit 2, status only on the tested commit, no comment (got $($r.Code))"

# Review of #1837: -Fail's "no QA pass on this head" check fails closed. With no fleet account, or a failed
# statuses read, a pass can't be ruled out, so nothing is set.
$r = Invoke-QaPass @('-Pr', '7', '-Sha', 'aaaaaaa', '-Fail', '-Reason', 'x') -User ''
Check ($r.Code -eq 1 -and -not $r.Calls -and $r.Out -match 'account') "-Fail with no fleet account sets nothing (exit $($r.Code)): $($r.Out)"
$env:FAKE_FAIL_STATUSES = '1'
$r = Invoke-QaPass @('-Pr', '7', '-Sha', 'aaaaaaa', '-Fail', '-Reason', 'x')
Remove-Item Env:FAKE_FAIL_STATUSES
Check ($r.Code -eq 1 -and -not $r.Calls -and $r.Out -match 'statuses') "-Fail with a failed statuses read sets nothing (exit $($r.Code)): $($r.Out)"
$r = Invoke-QaPass @('-Pr', '7', '-Sha', 'aaaaaaa', '-Fail', '-Reason', 'x') -User '' -MergeAccount 'fleet-bot'
Check ($r.Code -eq 0 -and $r.Calls -match 'context=mailbot-qa/findings') "-Fail takes the account from MERGE_FLEET_ACCOUNT (exit $($r.Code)): $($r.Out)"
$r = Invoke-QaPass @('-Pr', '7', '-Sha', 'aaaaaaa', '-Fail', '-Reason', 'x') -User '' -MergeAccount 'fleet-bot' -QaPassed 'fleet-bot'
Check ($r.Code -eq 2 -and -not $r.Calls) "-Fail sees MERGE_FLEET_ACCOUNT's pass (exit $($r.Code)): $($r.Out)"
Remove-Item Env:MERGE_FLEET_ACCOUNT -ErrorAction SilentlyContinue

# Review of #1837 (nit): pr-sweep reads QA's findings only on android/ PRs, so -Fail refuses a PR without
# android/ files, and a PR whose files couldn't be read.
$r = Invoke-QaPass @('-Pr', '7', '-Sha', 'aaaaaaa', '-Fail', '-Reason', 'x') -Files '[{"path":"scripts/fleet/x.ps1"},{"path":"docs/android/notes.md"}]'
Check ($r.Code -eq 2 -and -not $r.Calls -and $r.Out -match 'android/') "-Fail refuses a PR with no android/ files (exit $($r.Code)): $($r.Out)"
$r = Invoke-QaPass @('-Pr', '7', '-Sha', 'aaaaaaa', '-Fail', '-Reason', 'x') -NoFiles
Check ($r.Code -eq 2 -and -not $r.Calls) "-Fail refuses when the PR's files couldn't be read (exit $($r.Code)): $($r.Out)"
$r = Invoke-QaPass @('-Pr', '7', '-Sha', 'aaaaaaa', '-Level', 'verified') -Files '[{"path":"scripts/fleet/x.ps1"}]'
Check ($r.Code -eq 0) "a pass doesn't need android/ files (exit $($r.Code)): $($r.Out)"

# #2436: gh lists at most 100 files, so a long PR's full list is read from the REST API before -Fail judges android/.
$first100 = '[' + ((1..100 | ForEach-Object { '{"path":"core/f' + $_ + '.rs"}' }) -join ',') + ']'
$full120 = (@(1..109 | ForEach-Object { "core/f$_.rs`tmodified" }) + @("android/app/src/main/x.kt`tadded") + @(111..120 | ForEach-Object { "core/f$_.rs`tmodified" })) -join "`n"
$none120 = (1..120 | ForEach-Object { "core/f$_.rs`tmodified" }) -join "`n"
$r = Invoke-QaPass @('-Pr', '7', '-Sha', 'aaaaaaa', '-Fail', '-Reason', 'x') -Files $first100 -Changed 120 -PrFiles $full120
Check ($r.Code -eq 0 -and $r.Calls -match 'mailbot-qa/findings') "-Fail accepts a 120-file PR whose android/ file is at position 110 (exit $($r.Code)): $($r.Out)"
$r = Invoke-QaPass @('-Pr', '7', '-Sha', 'aaaaaaa', '-Fail', '-Reason', 'x') -Files $first100 -Changed 120 -PrFiles $none120
Check ($r.Code -eq 2 -and -not $r.Calls -and $r.Out -match 'touches no android/') "-Fail still refuses a 120-file PR with no android/ file once the full list is read (exit $($r.Code)): $($r.Out)"
$r = Invoke-QaPass @('-Pr', '7', '-Sha', 'aaaaaaa', '-Fail', '-Reason', 'x') -Files $first100 -Changed 120 -PrFilesFail
Check ($r.Code -eq 0 -and $r.Calls -match 'mailbot-qa/findings' -and $r.Out -match 'cut short') "-Fail accepts, with a note, when the full list can't be read (exit $($r.Code)): $($r.Out)"
$renamed = ((1..119 | ForEach-Object { "core/f$_.rs`tmodified" }) + @("core/x.kt`trenamed`tandroid/app/src/main/x.kt")) -join "`n"
$r = Invoke-QaPass @('-Pr', '7', '-Sha', 'aaaaaaa', '-Fail', '-Reason', 'x') -Files $first100 -Changed 120 -PrFiles $renamed
Check ($r.Code -eq 0 -and $r.Calls -match 'mailbot-qa/findings') "a file renamed out of android/ counts as touching it (exit $($r.Code)): $($r.Out)"
$r = Invoke-QaPass @('-Pr', '7', '-Sha', 'aaaaaaa', '-Fail', '-Reason', 'x') -Files '[{"path":"scripts/fleet/x.ps1"}]' -Changed 1 -PrFilesFail
Check ($r.Code -eq 2 -and -not $r.Calls) "a PR of 100 files or fewer makes no REST read and is refused as before (exit $($r.Code)): $($r.Out)"

Remove-Item -Recurse -Force $dir -ErrorAction SilentlyContinue
if ($savedFleetAccount) { $env:MERGE_FLEET_ACCOUNT = $savedFleetAccount } else { Remove-Item Env:MERGE_FLEET_ACCOUNT -ErrorAction SilentlyContinue }
if ($failed -gt 0) { Write-Output "$failed check(s) failed"; exit 1 }
Write-Output 'all checks passed'
exit 0
