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
$count = Join-Path $env:FAKE_DIR 'views.txt'
if ($args[0] -eq 'pr' -and $args[1] -eq 'view') {
    $n = if (Test-Path $count) { [int](Get-Content $count) } else { 0 }
    Set-Content -LiteralPath $count -Value ($n + 1)
    $h = if ($n -ge 1 -and $env:FAKE_HEAD2) { $env:FAKE_HEAD2 } else { $env:FAKE_HEAD }
    '{"state":"' + $env:FAKE_STATE + '","headRefOid":"' + $h + '"}'
    exit 0
}
# A comment body comes through --body-file: log its text, as the checks read the calls.
$i = [array]::IndexOf($args, '--body-file')
if ($i -ge 0) { $all = $all + ' ' + (Get-Content -Raw -LiteralPath $args[$i + 1]) }
Add-Content -LiteralPath $log -Value $all
exit 0
'@

function Invoke-QaPass([string[]] $Arguments, [string] $Head = $old, [string] $Head2 = '', [string] $State = 'OPEN') {
    $env:QA_PASS_GH = $fake
    $env:FAKE_DIR = $dir
    $env:FAKE_HEAD = $Head
    $env:FAKE_HEAD2 = $Head2
    $env:FAKE_STATE = $State
    Remove-Item -Force (Join-Path $dir 'calls.txt'), (Join-Path $dir 'views.txt') -ErrorAction SilentlyContinue
    $out = & powershell.exe -NoProfile -ExecutionPolicy Bypass -File $script @Arguments 2>&1
    $calls = if (Test-Path (Join-Path $dir 'calls.txt')) { Get-Content (Join-Path $dir 'calls.txt') -Raw } else { '' }
    [pscustomobject]@{ Code = $LASTEXITCODE; Out = ($out -join "`n"); Calls = $calls }
}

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

Remove-Item -Recurse -Force $dir -ErrorAction SilentlyContinue
if ($failed -gt 0) { Write-Output "$failed check(s) failed"; exit 1 }
Write-Output 'all checks passed'
exit 0
