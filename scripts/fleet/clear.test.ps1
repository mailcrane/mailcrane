<#
.SYNOPSIS
Tests clear.ps1 (#743) against a fake `gh`: it clears only the reviewed head, sets the status on that exact
SHA, backs out when the head moves mid-call, and -Revoke takes a clearance back.

.EXAMPLE
scripts/fleet/clear.test.ps1
Prints one line per check and exits 0, or 1 when any check failed.
#>
$script = Join-Path $PSScriptRoot 'clear.ps1'
$dir = Join-Path ([IO.Path]::GetTempPath()) "clear-test-$PID"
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
# FAKE_FLAKY: the first add-label and the first comment fail (a transient error); FAKE_BROKEN: they always fail.
$writeKind = if ("$all" -match 'add-label') { 'label' } elseif ($args[0] -eq 'pr' -and $args[1] -eq 'comment') { 'comment' } else { '' }
if ($writeKind -and $env:FAKE_BROKEN) { exit 1 }
if ($writeKind -and $env:FAKE_FLAKY) {
    $mark = Join-Path $env:FAKE_DIR "flaky-$writeKind.txt"
    if (-not (Test-Path $mark)) { Set-Content -LiteralPath $mark -Value 1; exit 1 }
}
$i = [array]::IndexOf($args, '--body-file')
if ($i -ge 0) { $all = $all + ' BODY: ' + [IO.File]::ReadAllText($args[$i + 1]) }
Add-Content -LiteralPath $log -Value $all
exit 0
'@

function Invoke-Clear([string[]] $Arguments, [string] $Head = $old, [string] $Head2 = '', [string] $State = 'OPEN') {
    $env:CLEAR_GH = $fake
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

# Runs the script with its arguments written as PowerShell source, through -EncodedCommand:
# `powershell.exe -File` itself would split an argument holding double quotes (#811).
function Invoke-Source([string] $ArgsSource) {
    $cmd = "& '$script' $ArgsSource; exit `$LASTEXITCODE"
    $enc = [Convert]::ToBase64String([Text.Encoding]::Unicode.GetBytes($cmd))
    & powershell.exe -NoProfile -ExecutionPolicy Bypass -EncodedCommand $enc 2>&1 | Out-Null
    return $LASTEXITCODE
}

# 1. The reviewed head: status on its full SHA, then the label, then the comment.
$r = Invoke-Clear @('-Pr', '7', '-Sha', 'aaaaaaa')
Check ($r.Code -eq 0) 'clears the reviewed head (exit 0)'
Check ($r.Calls -match "statuses/$old -f state=success -f context=mailbot-review/cleared") 'status set on the full reviewed SHA'
Check ($r.Calls -match 'description=Review cleared aaaaaaa') 'the description names the SHA'
Check ($r.Calls -match 'add-label review-cleared' -and $r.Calls -match '#7 aaaaaaa: no findings, cleared') 'label and comment follow'

# 2. The head has already moved: refused, nothing written.
$r = Invoke-Clear @('-Pr', '7', '-Sha', 'aaaaaaa') -Head $new
Check ($r.Code -eq 2 -and -not $r.Calls -and $r.Out -match 'review the new head') 'refuses when the head moved before the call'

# 3. The head moves while the status is set (the #743 race): no label, no comment, exit 2.
$r = Invoke-Clear @('-Pr', '7', '-Sha', 'aaaaaaa') -Head $old -Head2 $new
Check ($r.Code -eq 2) 'a head that moves mid-call is refused'
Check ($r.Calls -match "statuses/$old" -and $r.Calls -notmatch "statuses/$new") 'the status landed only on the reviewed commit'
Check ($r.Calls -notmatch 'add-label' -and $r.Calls -match 'remove-label review-cleared' -and $r.Calls -notmatch 'no findings') 'no label or clearance comment for the moved head'

# 4. Bad input and closed PRs.
$r = Invoke-Clear @('-Pr', '7', '-Sha', 'abc')
Check ($r.Code -eq 2 -and -not $r.Calls) 'a SHA under 7 characters is refused'
$r = Invoke-Clear @('-Pr', '7', '-Sha', 'HEAD')
Check ($r.Code -eq 2 -and -not $r.Calls) "'HEAD' is not a SHA"
$r = Invoke-Clear @('-Pr', '7', '-Sha', 'aaaaaaa') -State 'MERGED'
Check ($r.Code -eq 2 -and -not $r.Calls) 'a merged PR is refused'

# A transient failure of the label or the comment is retried once (review, 29 Nov 13:17).
$env:FAKE_FLAKY = '1'
$r = Invoke-Clear @('-Pr', '7', '-Sha', 'aaaaaaa')
Remove-Item Env:FAKE_FLAKY
Check ($r.Code -eq 0 -and $r.Calls -match 'add-label review-cleared' -and $r.Calls -match 'no findings, cleared') "a failed label and comment are tried again and succeed (got $($r.Code)): $($r.Out)"
$env:FAKE_BROKEN = '1'
$r = Invoke-Clear @('-Pr', '7', '-Sha', 'aaaaaaa')
Remove-Item Env:FAKE_BROKEN
Check ($r.Code -eq 1 -and $r.Out -match "label couldn't be added" -and $r.Calls -match 'state=success') "a label that keeps failing is still an error, after the status (got $($r.Code))"

# 5. -Note replaces the comment text.
$r = Invoke-Clear @('-Pr', '7', '-Sha', $old, '-Note', 'light pass; deferral #700 exists')
Check ($r.Code -eq 0 -and $r.Calls -match '#7 aaaaaaa: light pass; deferral #700 exists') '-Note goes into the comment'

# 5b. A -Note with double quotes and a backtick reaches gh whole, through a file (#811).
$env:CLEAR_GH = $fake; $env:FAKE_DIR = $dir; $env:FAKE_HEAD = $old; $env:FAKE_HEAD2 = ''; $env:FAKE_STATE = 'OPEN'
Remove-Item -Force (Join-Path $dir 'calls.txt'), (Join-Path $dir 'views.txt') -ErrorAction SilentlyContinue
$code = Invoke-Source "-Pr 7 -Sha $old -Note 'light pass; ``x`` says ""ok""'"
$r = [pscustomobject]@{ Code = $code; Calls = (Get-Content (Join-Path $dir 'calls.txt') -Raw) }
Check ($r.Code -eq 0 -and $r.Calls.Contains('#7 aaaaaaa: light pass; `x` says "ok"')) 'a note with quotes and a backtick arrives whole (#811)'

# #1838: a clearance ends a round of findings and leaves their status alone (a clearance settles them, and
# nothing reads them on a cleared head), so it sets only its own context.
$r = Invoke-Clear @('-Pr', '7', '-Sha', 'aaaaaaa')
Check ($r.Code -eq 0 -and $r.Calls -match 'context=mailbot-review/cleared' -and $r.Calls -notmatch 'context=mailbot-\w+/findings') 'a clearance touches no findings status'

# 6. -Revoke: failure on the SHA, label off, reason in the comment; an older SHA needs the full SHA.
$r = Invoke-Clear @('-Pr', '7', '-Sha', 'aaaaaaa', '-Revoke')
Check ($r.Code -eq 2 -and -not $r.Calls) '-Revoke needs -Reason'
$r = Invoke-Clear @('-Pr', '7', '-Sha', 'aaaaaaa', '-Revoke', '-Reason', 'cleared the wrong head')
Check ($r.Code -eq 0 -and $r.Calls -match "statuses/$old -f state=failure" -and $r.Calls -match 'remove-label review-cleared' -and $r.Calls -match 'taken back: cleared the wrong head') '-Revoke on the head'
$r = Invoke-Clear @('-Pr', '7', '-Sha', 'aaaaaaa', '-Revoke', '-Reason', 'x') -Head $new
Check ($r.Code -eq 2 -and -not $r.Calls) '-Revoke of an older commit by a short SHA is refused'
$r = Invoke-Clear @('-Pr', '7', '-Sha', $old, '-Revoke', '-Reason', 'backfill race') -Head $new
Check ($r.Code -eq 0 -and $r.Calls -match "statuses/$old -f state=failure") '-Revoke of an older commit by its full SHA'
Check ($r.Calls -notmatch 'remove-label') "revoking an older commit leaves the head's label"

Remove-Item -Recurse -Force $dir -ErrorAction SilentlyContinue
if ($failed -gt 0) { Write-Output "$failed check(s) failed"; exit 1 }
Write-Output 'all checks passed'
exit 0
