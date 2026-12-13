<#
.SYNOPSIS
Tests findings.ps1 (#1822) against a fake `gh`: it marks only the reviewed head, sets the status on that
exact full SHA with the numbers as its description, refuses bad input and closed PRs, says so when the head
moves mid-call, and -Answered sets success on the same context.

.EXAMPLE
scripts/fleet/findings.test.ps1
Prints one line per check and exits 0, or 1 when any check failed.
#>
$script = Join-Path $PSScriptRoot 'findings.ps1'
$dir = Join-Path ([IO.Path]::GetTempPath()) "findings-test-$PID"
New-Item -ItemType Directory -Force $dir | Out-Null
$failed = 0
# The cases set and clear MERGE_FLEET_ACCOUNT in this process: put the caller's back at the end.
$savedFleetAccount = $env:MERGE_FLEET_ACCOUNT
function Check([bool] $ok, [string] $what) {
    if ($ok) { Write-Output "ok   $what" } else { Write-Output "FAIL $what"; $script:failed++ }
}

$old = 'aaaaaaa1111111111111111111111111111111aa'
$new = 'bbbbbbb2222222222222222222222222222222bb'

# The fake gh: `pr view` answers FAKE_HEAD the first time and FAKE_HEAD2 (when set) after that, so a head
# that moves mid-call can be reproduced; every other call is logged, one line each, and FAKE_FAIL_STATUS
# makes the status call fail.
$fake = Join-Path $dir 'gh.ps1'
Set-Content -LiteralPath $fake -Encoding utf8 -Value @'
$log = Join-Path $env:FAKE_DIR 'calls.txt'
$count = Join-Path $env:FAKE_DIR 'views.txt'
# The fleet account (FAKE_USER), and the head's statuses (FAKE_CLEARED: the login that set
# mailbot-review/cleared on it, or empty; FAKE_FAIL_STATUSES: the read fails). Reads aren't logged.
if ($args[0] -eq 'api' -and $args[1] -eq 'user') { $env:FAKE_USER; exit 0 }
if ($args[0] -eq 'api' -and "$($args[1])" -match '/commits/[0-9a-f]+/statuses') {
    if ($env:FAKE_FAIL_STATUSES) { exit 1 }
    # FAKE_FINDINGS: "context|state|login" of an older status (newest first, so after the clearance).
    $list = @()
    if ($env:FAKE_CLEARED) { $list += '{"context":"mailbot-review/cleared","state":"success","created_at":"2026-12-10T10:00:00Z","creator":{"login":"' + $env:FAKE_CLEARED + '"}}' }
    if ($env:FAKE_FINDINGS) { $f = $env:FAKE_FINDINGS -split '\|'; $list += '{"context":"' + $f[0] + '","state":"' + $f[1] + '","created_at":"2026-12-10T09:00:00Z","creator":{"login":"' + $f[2] + '"}}' }
    '[' + ($list -join ',') + ']'
    exit 0
}
if ($args[0] -eq 'pr' -and $args[1] -eq 'view') {
    $n = if (Test-Path $count) { [int](Get-Content $count) } else { 0 }
    Set-Content -LiteralPath $count -Value ($n + 1)
    # FAKE_FAIL_REREAD: the second read fails.
    if ($n -ge 1 -and $env:FAKE_FAIL_REREAD) { exit 1 }
    $h = if ($n -ge 1 -and $env:FAKE_HEAD2) { $env:FAKE_HEAD2 } else { $env:FAKE_HEAD }
    '{"state":"' + $env:FAKE_STATE + '","headRefOid":"' + $h + '"}'
    exit 0
}
Add-Content -LiteralPath $log -Value ($args -join ' | ')
if ($env:FAKE_FAIL_STATUS) { exit 1 }
exit 0
'@

function Invoke-Findings([string[]] $Arguments, [string] $Head = $old, [string] $Head2 = '', [string] $State = 'OPEN',
        [string] $User = 'fleet-bot', [string] $Cleared = '', [string] $Findings = 'auto') {
    $env:FINDINGS_GH = $fake
    $env:FAKE_USER = $User
    $env:FAKE_CLEARED = $Cleared
    # -Answered needs findings to answer: by default the fleet account's failure in the context it answers.
    if ($Findings -eq 'auto') {
        $Findings = if ($Arguments -notcontains '-Answered') { '' } elseif ($Arguments -contains '-Qa') { 'mailbot-qa/findings|failure|fleet-bot' } else { 'mailbot-review/findings|failure|fleet-bot' }
    }
    $env:FAKE_FINDINGS = $Findings
    Remove-Item Env:MERGE_FLEET_ACCOUNT -ErrorAction SilentlyContinue
    $env:FAKE_DIR = $dir
    $env:FAKE_HEAD = $Head
    $env:FAKE_HEAD2 = $Head2
    $env:FAKE_STATE = $State
    Remove-Item -Force (Join-Path $dir 'calls.txt'), (Join-Path $dir 'views.txt') -ErrorAction SilentlyContinue
    $out = & powershell.exe -NoProfile -ExecutionPolicy Bypass -File $script @Arguments 2>&1
    $calls = @(if (Test-Path (Join-Path $dir 'calls.txt')) { Get-Content (Join-Path $dir 'calls.txt') })
    [pscustomobject]@{ Code = $LASTEXITCODE; Out = ($out -join "`n"); Calls = $calls }
}

# 1. A round with findings on the reviewed head: exactly one status call, on the full SHA.
$r = Invoke-Findings @('-Pr', '1', '-Sha', 'aaaaaaa', '-Count', '6', '-Blocking', '2')
Check ($r.Code -eq 0) "marks the reviewed head (exit 0, got $($r.Code)): $($r.Out)"
Check ($r.Calls.Count -eq 1) "exactly one call besides reading the head (got $($r.Calls.Count))"
Check ($r.Calls[0] -eq 'api | repos/mailcrane/mailcrane/statuses/aaaaaaa1111111111111111111111111111111aa | -f | state=failure | -f | context=mailbot-review/findings | -f | description=6 findings, 2 blocking') "the status call is exactly as expected (got '$($r.Calls[0])')"
Check ($r.Out -match '#1 aaaaaaa: 6 findings, 2 blocking') "it says what it set (got '$($r.Out)')"

# 2. A short -Sha goes on the full SHA, never on the prefix; a full -Sha too.
$r = Invoke-Findings @('-Pr', '1', '-Sha', $old.ToUpperInvariant(), '-Count', '1', '-Blocking', '0')
Check ($r.Code -eq 0 -and $r.Calls[0] -eq 'api | repos/mailcrane/mailcrane/statuses/aaaaaaa1111111111111111111111111111111aa | -f | state=failure | -f | context=mailbot-review/findings | -f | description=1 finding, 0 blocking') "a full SHA in capitals is accepted (one finding, singular) (got '$($r.Calls[0])')"

# 3. Refusals: exit 2 and nothing set.
$cases = @(
    @{ What = 'the head is another commit'; Args = @('-Pr', '1', '-Sha', 'aaaaaaa', '-Count', '6', '-Blocking', '2'); Head = $new; State = 'OPEN' },
    @{ What = 'the PR is closed'; Args = @('-Pr', '1', '-Sha', 'aaaaaaa', '-Count', '6', '-Blocking', '2'); Head = $old; State = 'CLOSED' },
    @{ What = 'the PR is merged'; Args = @('-Pr', '1', '-Sha', 'aaaaaaa', '-Count', '6', '-Blocking', '2'); Head = $old; State = 'MERGED' },
    @{ What = 'a SHA under 7 characters'; Args = @('-Pr', '1', '-Sha', 'aaaaaa', '-Count', '6', '-Blocking', '2'); Head = $old; State = 'OPEN' },
    @{ What = 'a SHA over 40 characters'; Args = @('-Pr', '1', '-Sha', "${old}a", '-Count', '6', '-Blocking', '2'); Head = $old; State = 'OPEN' },
    @{ What = "'HEAD' as the SHA"; Args = @('-Pr', '1', '-Sha', 'HEAD', '-Count', '6', '-Blocking', '2'); Head = $old; State = 'OPEN' },
    @{ What = '-Blocking greater than -Count'; Args = @('-Pr', '1', '-Sha', 'aaaaaaa', '-Count', '2', '-Blocking', '3'); Head = $old; State = 'OPEN' },
    @{ What = 'a negative -Count'; Args = @('-Pr', '1', '-Sha', 'aaaaaaa', '-Count', '-1', '-Blocking', '0'); Head = $old; State = 'OPEN' },
    @{ What = 'a negative -Blocking'; Args = @('-Pr', '1', '-Sha', 'aaaaaaa', '-Count', '2', '-Blocking', '-1'); Head = $old; State = 'OPEN' },
    @{ What = 'no findings (-Count 0)'; Args = @('-Pr', '1', '-Sha', 'aaaaaaa', '-Count', '0', '-Blocking', '0'); Head = $old; State = 'OPEN' },
    @{ What = 'no -Blocking'; Args = @('-Pr', '1', '-Sha', 'aaaaaaa', '-Count', '2'); Head = $old; State = 'OPEN' },
    @{ What = '-Answered with numbers'; Args = @('-Pr', '1', '-Sha', 'aaaaaaa', '-Answered', '-Count', '2', '-Blocking', '0'); Head = $old; State = 'OPEN' }
)
foreach ($c in $cases) {
    $r = Invoke-Findings $c.Args -Head $c.Head -State $c.State
    Check ($r.Code -eq 2 -and $r.Calls.Count -eq 0) "refused when $($c.What) (exit $($r.Code), $($r.Calls.Count) call(s)): $($r.Out)"
}

# 4. The head moves between the status call and the re-read: exit 2, naming both SHAs, and the status went
# to the old full SHA only.
$r = Invoke-Findings @('-Pr', '1', '-Sha', 'aaaaaaa', '-Count', '6', '-Blocking', '2') -Head $old -Head2 $new
Check ($r.Code -eq 2) "a head that moves mid-call exits 2 (got $($r.Code))"
Check ($r.Out -match 'bbbbbbb' -and $r.Out -match 'aaaaaaa') "the message names both SHAs (got '$($r.Out)')"
Check ($r.Calls.Count -eq 1 -and $r.Calls[0] -like "api | repos/mailcrane/mailcrane/statuses/$old | *" -and ($r.Calls -join "`n") -notmatch $new) 'the status went to the old full SHA only'

# 5. -Answered: success on the same context and the same full SHA.
$r = Invoke-Findings @('-Pr', '1', '-Sha', 'aaaaaaa', '-Answered')
Check ($r.Code -eq 0 -and $r.Calls.Count -eq 1) "-Answered exits 0 with one call (got $($r.Code), $($r.Calls.Count))"
Check ($r.Calls[0] -eq 'api | repos/mailcrane/mailcrane/statuses/aaaaaaa1111111111111111111111111111111aa | -f | state=success | -f | context=mailbot-review/findings | -f | description=answered without a push: back to review') "-Answered's status call is exactly as expected (got '$($r.Calls[0])')"

# 6. A status call that fails is an error (exit 1), not a success.
$env:FAKE_FAIL_STATUS = '1'
$r = Invoke-Findings @('-Pr', '1', '-Sha', 'aaaaaaa', '-Count', '6', '-Blocking', '2')
Remove-Item Env:FAKE_FAIL_STATUS
Check ($r.Code -eq 1 -and $r.Out -match "couldn't be set") "a failed status call exits 1 (got $($r.Code)): $($r.Out)"

# 7. The re-read fails after the status was set: exit 1, saying the status is set.
$env:FAKE_FAIL_REREAD = '1'
$r = Invoke-Findings @('-Pr', '1', '-Sha', 'aaaaaaa', '-Count', '6', '-Blocking', '2')
Remove-Item Env:FAKE_FAIL_REREAD
Check ($r.Code -eq 1 -and $r.Out -match 'mailbot-review/findings status on aaaaaaa is set' -and $r.Calls.Count -eq 1) "a failed re-read says the status is set (got $($r.Code)): $($r.Out)"

# 8. Review of #1837: findings on a head review has already cleared would be read by nothing (pr-sweep asks
# only uncleared heads, auto-queue reads only the clearance), so they're refused: revoke the clearance first.
# The check fails closed: no account, or a failed statuses read, sets nothing.
$r = Invoke-Findings @('-Pr', '1', '-Sha', 'aaaaaaa', '-Count', '2', '-Blocking', '1') -Cleared 'fleet-bot'
Check ($r.Code -eq 2 -and $r.Out -match 'cleared' -and $r.Out -match 'clear.ps1' -and $r.Out -match '-Revoke' -and $r.Calls.Count -eq 0) "a head review cleared is refused, pointing to clear.ps1 -Revoke (exit $($r.Code), $($r.Calls.Count) call(s)): $($r.Out)"
$r = Invoke-Findings @('-Pr', '1', '-Sha', 'aaaaaaa', '-Count', '2', '-Blocking', '1') -Cleared 'outsider'
Check ($r.Code -eq 0 -and $r.Calls.Count -eq 1) "another account's clearance doesn't block findings (exit $($r.Code)): $($r.Out)"
$r = Invoke-Findings @('-Pr', '1', '-Sha', 'aaaaaaa', '-Count', '2', '-Blocking', '1') -User ''
Check ($r.Code -eq 1 -and $r.Calls.Count -eq 0) "no fleet account: nothing set (exit $($r.Code), $($r.Calls.Count) call(s)): $($r.Out)"
$env:FAKE_FAIL_STATUSES = '1'
$r = Invoke-Findings @('-Pr', '1', '-Sha', 'aaaaaaa', '-Count', '2', '-Blocking', '1')
Check ($r.Code -eq 1 -and $r.Calls.Count -eq 0) "a failed statuses read: nothing set (exit $($r.Code), $($r.Calls.Count) call(s)): $($r.Out)"
# -Answered checks the same way (#1838).
$r = Invoke-Findings @('-Pr', '1', '-Sha', 'aaaaaaa', '-Answered')
Check ($r.Code -eq 1 -and $r.Calls.Count -eq 0) "-Answered with unreadable statuses: nothing set (exit $($r.Code))"
Remove-Item Env:FAKE_FAIL_STATUSES
$r = Invoke-Findings @('-Pr', '1', '-Sha', 'aaaaaaa', '-Answered') -User ''
Check ($r.Code -eq 1 -and $r.Calls.Count -eq 0) "-Answered with no fleet account: nothing set (exit $($r.Code))"

# 9b. #1838: -Answered needs open findings by the fleet account on the head.
$noOpen = @(
    @{ What = 'no findings status at all'; F = '' },
    @{ What = 'findings already answered (newest is success)'; F = 'mailbot-review/findings|success|fleet-bot' },
    @{ What = 'findings set by another account'; F = 'mailbot-review/findings|failure|outsider' },
    @{ What = 'only QA findings, answering review'; F = 'mailbot-qa/findings|failure|fleet-bot' }
)
foreach ($c in $noOpen) {
    $r = Invoke-Findings @('-Pr', '1', '-Sha', 'aaaaaaa', '-Answered') -Findings $c.F
    Check ($r.Code -eq 2 -and $r.Calls.Count -eq 0 -and $r.Out -match 'no findings recorded on aaaaaaa') "-Answered refused with $($c.What) (exit $($r.Code), $($r.Calls.Count) call(s)): $($r.Out)"
}
$r = Invoke-Findings @('-Pr', '1', '-Sha', 'aaaaaaa', '-Qa', '-Answered') -Findings 'mailbot-review/findings|failure|fleet-bot'
Check ($r.Code -eq 2 -and $r.Calls.Count -eq 0) "-Qa -Answered refused with only review's findings (exit $($r.Code))"
$r = Invoke-Findings @('-Pr', '1', '-Sha', 'aaaaaaa', '-Answered') -Cleared 'fleet-bot' -Findings 'mailbot-review/findings|failure|fleet-bot'
Check ($r.Code -eq 2 -and $r.Calls.Count -eq 0) "-Answered refused when a clearance settled the findings (exit $($r.Code))"
$r = Invoke-Findings @('-Pr', '1', '-Sha', 'aaaaaaa', '-Qa', '-Answered') -Findings ''
Check ($r.Code -eq 2 -and $r.Calls.Count -eq 0 -and $r.Out -match 'QA findings') "-Qa -Answered refused with none (exit $($r.Code)): $($r.Out)"

# 9. -Qa -Answered (review of #1837): the owner answers QA's findings without a push, so the PR goes back to QA.
$r = Invoke-Findings @('-Pr', '1', '-Sha', 'aaaaaaa', '-Qa', '-Answered')
Check ($r.Code -eq 0 -and $r.Calls.Count -eq 1) "-Qa -Answered exits 0 with one call (got $($r.Code), $($r.Calls.Count)): $($r.Out)"
Check ($r.Calls[0] -eq 'api | repos/mailcrane/mailcrane/statuses/aaaaaaa1111111111111111111111111111111aa | -f | state=success | -f | context=mailbot-qa/findings | -f | description=answered without a push: back to QA') "-Qa -Answered's status call is exactly as expected (got '$($r.Calls[0])')"
Check ($r.Out -match 'back to QA') "it says the PR is QA's again (got '$($r.Out)')"
$r = Invoke-Findings @('-Pr', '1', '-Sha', 'aaaaaaa', '-Qa', '-Count', '2', '-Blocking', '1')
Check ($r.Code -eq 2 -and $r.Calls.Count -eq 0 -and $r.Out -match 'qa-pass.ps1 -Fail') "-Qa without -Answered is refused: QA records findings with qa-pass.ps1 -Fail (exit $($r.Code)): $($r.Out)"
$r = Invoke-Findings @('-Pr', '1', '-Sha', 'aaaaaaa', '-Qa', '-Answered') -Head $new
Check ($r.Code -eq 2 -and $r.Calls.Count -eq 0) "-Qa -Answered refuses another head (exit $($r.Code))"

Remove-Item Env:FINDINGS_GH, Env:FAKE_DIR, Env:FAKE_HEAD, Env:FAKE_HEAD2, Env:FAKE_STATE, Env:FAKE_USER, Env:FAKE_CLEARED, Env:FAKE_FINDINGS -ErrorAction SilentlyContinue
Remove-Item -Recurse -Force $dir -ErrorAction SilentlyContinue
if ($savedFleetAccount) { $env:MERGE_FLEET_ACCOUNT = $savedFleetAccount } else { Remove-Item Env:MERGE_FLEET_ACCOUNT -ErrorAction SilentlyContinue }
if ($failed -gt 0) { Write-Output "$failed check(s) failed"; exit 1 }
Write-Output 'all checks passed'
exit 0
