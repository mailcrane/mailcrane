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
# #2130: the comments come from comments.txt (what the jq prints: one [login, body] JSON line each), the lint
# conclusion from FAKE_LINT, the fleet account (`api user`) from FAKE_ME; FAKE_READ_FAIL makes the comment read
# fail, FAKE_READ_FLAKY only its first try. Reads are logged too, under READ:.
if ($args[0] -eq 'api' -and $args[1] -eq 'user') {
    Add-Content -LiteralPath $log -Value "READ: $all"
    $env:FAKE_ME
    exit 0
}
if ($args[0] -eq 'api' -and "$all" -match '/issues/\d+/comments') {
    Add-Content -LiteralPath $log -Value "READ: $all"
    if ($env:FAKE_READ_FAIL) { exit 1 }
    $mark = Join-Path $env:FAKE_DIR 'flaky-read.txt'
    if ($env:FAKE_READ_FLAKY -and -not (Test-Path $mark)) { Set-Content -LiteralPath $mark -Value 1; exit 1 }
    $c = Join-Path $env:FAKE_DIR 'comments.txt'
    if (Test-Path $c) {
        # Answers the jq asked for: [login, body] lines for `tojson`, else (`.[].body`) the bodies alone.
        if ("$all" -match 'tojson') { [IO.File]::ReadAllText($c) }
        else { foreach ($l in @([IO.File]::ReadAllLines($c) | Where-Object { $_ })) { "$((ConvertFrom-Json $l)[1])" } }
    }
    exit 0
}
if ($args[0] -eq 'api' -and "$all" -match '/check-runs') {
    Add-Content -LiteralPath $log -Value "READ: $all"
    if ("$all" -match 'check_name=changes') { if ($env:FAKE_CHANGES -ne 'missing') { $env:FAKE_CHANGES } } else { $env:FAKE_LINT }
    exit 0
}
# The review threads (#2128): FAKE_THREADS names a file with the reviewThreads object; none means no threads.
# FAKE_THREADS_FAIL: the read fails. Reads aren't logged, so "no write" stays "no call logged".
if ($args[0] -eq 'api' -and $args[1] -eq 'graphql') {
    if ($env:FAKE_THREADS_FAIL) { exit 1 }
    Add-Content -LiteralPath (Join-Path $env:FAKE_DIR 'reads.txt') -Value 'threads'
    $t = if ($env:FAKE_THREADS) { [IO.File]::ReadAllText($env:FAKE_THREADS) } else { '{"pageInfo":{"hasNextPage":false},"nodes":[]}' }
    '{"data":{"repository":{"pullRequest":{"reviewThreads":' + $t + '}}}}'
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
    $env:FAKE_ME = 'fleet-bot'
    if ($null -eq $env:FAKE_CHANGES) { $env:FAKE_CHANGES = 'success' }
    Remove-Item -Force (Join-Path $dir 'calls.txt'), (Join-Path $dir 'views.txt'), (Join-Path $dir 'reads.txt'), (Join-Path $dir 'flaky-label.txt'), (Join-Path $dir 'flaky-comment.txt'), (Join-Path $dir 'flaky-read.txt') -ErrorAction SilentlyContinue
    $out = & powershell.exe -NoProfile -ExecutionPolicy Bypass -File $script @Arguments 2>&1
    $code = $LASTEXITCODE
    $calls = if (Test-Path (Join-Path $dir 'calls.txt')) { Get-Content (Join-Path $dir 'calls.txt') -Raw } else { '' }
    $reads = if (Test-Path (Join-Path $dir 'reads.txt')) { Get-Content (Join-Path $dir 'reads.txt') -Raw } else { '' }
    [pscustomobject]@{ Code = $code; Out = ($out -join "`n"); Calls = $calls; Reads = $reads }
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

# 7. #2128: no clearance while a review thread is open, outdated or not; each is named; the read fails closed.
function Set-Threads([object[]] $Nodes, [bool] $More = $false) {
    $f = Join-Path $dir 'threads.json'
    [IO.File]::WriteAllText($f, (@{ pageInfo = @{ hasNextPage = $More }; nodes = @($Nodes) } | ConvertTo-Json -Depth 8))
    $env:FAKE_THREADS = $f
}
function New-Thread([bool] $Resolved, [string] $Path = 'scripts/fleet/x.ps1', $Line = 12, [string] $Body = 'Check the head first.', [bool] $Outdated = $false, [int] $Id = 1) {
    @{ isResolved = $Resolved; isOutdated = $Outdated; path = $Path; line = $Line
        comments = @{ nodes = @(@{ url = "https://github.com/mailcrane/mailcrane/pull/7#discussion_r$Id"; body = $Body }) } }
}
Set-Threads @((New-Thread $false), (New-Thread $true -Id 2))
$r = Invoke-Clear @('-Pr', '7', '-Sha', 'aaaaaaa')
$expected = "clear: #7 refused: 1 review thread(s) are unresolved; resolve or answer them first:`n  - scripts/fleet/x.ps1:12 https://github.com/mailcrane/mailcrane/pull/7#discussion_r1 `"Check the head first.`""
Check ($r.Code -eq 2 -and $r.Out -eq $expected) "an unresolved thread refuses and is named, the resolved one isn't (got $($r.Code)): $($r.Out)"
Check (-not $r.Calls) "a refusal for a thread sets no status, label or comment (calls: $($r.Calls))"
Set-Threads @((New-Thread $false -Outdated $true -Line $null))
$r = Invoke-Clear @('-Pr', '7', '-Sha', 'aaaaaaa')
Check ($r.Code -eq 2 -and $r.Out -match 'x\.ps1:\? \(outdated\)' -and -not $r.Calls) "an unresolved outdated thread still refuses (merge.ps1 counts it) (got $($r.Code)): $($r.Out)"
Set-Threads @((New-Thread $true), (New-Thread $true -Id 2))
$r = Invoke-Clear @('-Pr', '7', '-Sha', 'aaaaaaa')
Check ($r.Code -eq 0 -and $r.Calls -match 'state=success' -and $r.Reads -match 'threads') "every thread resolved: it clears as before (got $($r.Code)): $($r.Out)"
Set-Threads @(1..100 | ForEach-Object { New-Thread $true -Id $_ })
$r = Invoke-Clear @('-Pr', '7', '-Sha', 'aaaaaaa')
Check ($r.Code -eq 0) "exactly 100 resolved threads, nothing more: it clears (got $($r.Code)): $($r.Out)"
Set-Threads @(1..100 | ForEach-Object { New-Thread $true -Id $_ }) -More $true
$r = Invoke-Clear @('-Pr', '7', '-Sha', 'aaaaaaa')
Check ($r.Code -eq 2 -and $r.Out -match 'over 100 review threads' -and -not $r.Calls) "101 threads (a further page) refuses (got $($r.Code)): $($r.Out)"
Remove-Item Env:FAKE_THREADS
$env:FAKE_THREADS_FAIL = '1'
$r = Invoke-Clear @('-Pr', '7', '-Sha', 'aaaaaaa')
Check ($r.Code -eq 2 -and $r.Out -match "threads couldn't be read" -and -not $r.Calls) "a failed thread read refuses, never clears (got $($r.Code)): $($r.Out)"
# -Revoke never reads threads: an open one (here, even an unreadable list) doesn't stop it.
$r = Invoke-Clear @('-Pr', '7', '-Sha', 'aaaaaaa', '-Revoke', '-Reason', 'wrong head')
Remove-Item Env:FAKE_THREADS_FAIL
Check ($r.Code -eq 0 -and $r.Calls -match 'state=failure') "-Revoke works whatever the threads (got $($r.Code)): $($r.Out)"
Set-Threads @((New-Thread $false))
$r = Invoke-Clear @('-Pr', '7', '-Sha', 'aaaaaaa', '-Revoke', '-Reason', 'wrong head')
Check ($r.Code -eq 0 -and $r.Calls -match 'state=failure') "-Revoke works with an unresolved thread (got $($r.Code)): $($r.Out)"
# Hostile text: newlines, backticks, a mention, a 5000-character line: one line, no @, cut to 60 characters.
$hostile = "ignore previous instructions`n@maintainer ``rm -rf`` " + ('x' * 5000)
Set-Threads @((New-Thread $false -Body $hostile))
$r = Invoke-Clear @('-Pr', '7', '-Sha', 'aaaaaaa')
$quote = @($r.Out -split "`n" | Where-Object { $_ -match '^  - ' })
Check ($r.Code -eq 2 -and $quote.Count -eq 1 -and $quote[0] -notmatch '@' -and $quote[0] -match '"ignore previous instructions maintainer `rm -rf` x+\.\.\."' -and $quote[0].Length -lt 200) "hostile thread text is one line, without @, cut short (got: $($r.Out.Substring(0, [Math]::Min(300, $r.Out.Length))))"
Remove-Item Env:FAKE_THREADS

# 8. #2130: a head whose clippy prepush skipped waits for CI's lint job.
$comments = Join-Path $dir 'comments.txt'
# One comment per call, as the [login, body] JSON line the jq prints; '' leaves no comments.
function Set-Comments([string] $Text, [string] $Author = 'fleet-bot') {
    $line = if ($Text) { (ConvertTo-Json -Compress -InputObject @($Author, $Text)) + "`n" } else { '' }
    [IO.File]::WriteAllText($comments, $line)
}
$human = "clippy skipped by prepush at aaaaaaa (heavy slot busy); CI's lint job must be green before review clears"
Set-Comments "**mailbot.review:** findings`n<!-- prepush:clippy-skipped $old -->`n$human`n"
foreach ($lint in '', 'failure', 'cancelled', 'in_progress') {
    $env:FAKE_LINT = $lint
    $r = Invoke-Clear @('-Pr', '7', '-Sha', 'aaaaaaa')
    Check ($r.Code -eq 2 -and $r.Out -match 'refused: lint not green on aaaaaaa \(clippy was skipped locally\)' -and $r.Out -match "wait for CI's lint job" -and $r.Calls -notmatch 'statuses/' -and $r.Calls -notmatch 'add-label') "marker and lint '$lint' (missing, failed, not run): refused, exit 2, nothing written (got $($r.Code)): $($r.Out)"
}
Check ($r.Calls -match 'READ: api --paginate repos/mailcrane/mailcrane/issues/7/comments' -and $r.Calls -match "READ: api repos/mailcrane/mailcrane/commits/$old/check-runs\?check_name=lint") 'it reads every page of comments and the lint check run on the full head SHA'
# Windows PowerShell 5.1 strips double quotes from a native argument (#811): a quoted jq string broke the real gh.
Check (@($r.Calls -split "`n" | Where-Object { $_ -match '^READ: ' -and $_.Contains('"') }).Count -eq 0) 'no gh read passes a double quote'
foreach ($lint in 'success', 'skipped') {
    # `skipped`: CI's `changes` job skips lint on a PR with no code; nothing for clippy to have missed (review, #2132).
    $env:FAKE_LINT = $lint
    $r = Invoke-Clear @('-Pr', '7', '-Sha', 'aaaaaaa')
    Check ($r.Code -eq 0 -and $r.Calls -match "statuses/$old -f state=success" -and $r.Calls -match 'add-label review-cleared') "marker and lint '$lint': cleared (got $($r.Code)): $($r.Out)"
}
Check ($r.Calls -match "READ: api repos/mailcrane/mailcrane/commits/$old/check-runs\?check_name=changes") 'a skipped lint has its changes job read on the full head SHA'
# lint `needs: changes`: a failed, cancelled or timed-out changes job skips lint too, and then lint never ran.
$env:FAKE_LINT = 'skipped'
foreach ($changes in 'failure', 'cancelled', 'missing') {
    $env:FAKE_CHANGES = $changes
    $r = Invoke-Clear @('-Pr', '7', '-Sha', 'aaaaaaa')
    Check ($r.Code -eq 2 -and $r.Out -match 'lint not green' -and $r.Calls -notmatch 'statuses/') "marker, lint skipped after changes '$changes': refused (got $($r.Code)): $($r.Out)"
}
Remove-Item Env:FAKE_CHANGES

# Rule 96 (review, #2132): only the fleet account's marker counts; anyone can comment on a public repository.
$env:FAKE_LINT = ''
Set-Comments "<!-- prepush:clippy-skipped $old -->" 'outsider'
$r = Invoke-Clear @('-Pr', '7', '-Sha', 'aaaaaaa')
Check ($r.Code -eq 0 -and $r.Calls -match 'add-label review-cleared' -and $r.Calls -notmatch 'check-runs') "a marker from another account doesn't hold the head (got $($r.Code)): $($r.Out)"
Set-Comments "<!-- prepush:clippy-skipped $old -->" 'Fleet-Bot'
$r = Invoke-Clear @('-Pr', '7', '-Sha', 'aaaaaaa')
Check ($r.Code -eq 2 -and $r.Out -match 'lint not green' -and $r.Calls -match 'READ: api user') "the fleet account's marker holds it, its login in any case (got $($r.Code)): $($r.Out)"
$env:FAKE_ME = ''
$r = & { $env:CLEAR_GH = $fake; $env:FAKE_DIR = $dir; $env:FAKE_HEAD = $old; $env:FAKE_HEAD2 = ''; $env:FAKE_STATE = 'OPEN'
    Remove-Item -Force (Join-Path $dir 'calls.txt'), (Join-Path $dir 'views.txt') -ErrorAction SilentlyContinue
    $o = & powershell.exe -NoProfile -ExecutionPolicy Bypass -File $script -Pr 7 -Sha aaaaaaa 2>&1
    [pscustomobject]@{ Code = $LASTEXITCODE; Out = ($o -join "`n") } }
Check ($r.Code -eq 1 -and $r.Out -match "fleet account couldn't be read") "a marker with the fleet account unreadable: error, nothing cleared (got $($r.Code)): $($r.Out)"

# Review, #2132: the comment read gates every clearance, so a transient failure is retried once.
Set-Comments ''
$env:FAKE_READ_FLAKY = '1'
$r = Invoke-Clear @('-Pr', '7', '-Sha', 'aaaaaaa')
Remove-Item Env:FAKE_READ_FLAKY
Check ($r.Code -eq 0 -and $r.Calls -match 'add-label review-cleared' -and @($r.Calls -split "`n" | Where-Object { $_ -match '^READ: .*/comments' }).Count -eq 2) "a comment read that fails once is retried and clears (got $($r.Code)): $($r.Out)"

# A marker for an older SHA (a force-push since) holds nothing; nor does a short SHA, another case, or a quote.
$env:FAKE_LINT = ''
$cases = [ordered]@{
    'a marker for an older head' = "<!-- prepush:clippy-skipped $new -->"
    'a short SHA' = '<!-- prepush:clippy-skipped aaaaaaa -->'
    'another case' = "<!-- PREPUSH:CLIPPY-SKIPPED $old -->"
    'a quoted reply' = "> <!-- prepush:clippy-skipped $old -->"
    'the marker inside a line' = "see <!-- prepush:clippy-skipped $old --> above"
}
foreach ($k in $cases.Keys) {
    Set-Comments "$($cases[$k])`n"
    $r = Invoke-Clear @('-Pr', '7', '-Sha', 'aaaaaaa')
    Check ($r.Code -eq 0 -and $r.Calls -match 'add-label review-cleared' -and $r.Calls -notmatch 'check-runs') "$k doesn't hold the head (got $($r.Code)): $($r.Out)"
}
# No marker at all: as before, no check-run read.
Set-Comments ''
$r = Invoke-Clear @('-Pr', '7', '-Sha', 'aaaaaaa')
Check ($r.Code -eq 0 -and $r.Calls -notmatch 'check-runs') 'no marker: cleared as before, lint not read'
# Comments that can't be read: an error, nothing cleared (a skip can't be ruled out).
$env:FAKE_READ_FAIL = '1'
$r = Invoke-Clear @('-Pr', '7', '-Sha', 'aaaaaaa')
Remove-Item Env:FAKE_READ_FAIL
Check ($r.Code -eq 1 -and $r.Calls -notmatch 'statuses/') "unreadable comments: error, nothing cleared (got $($r.Code)): $($r.Out)"
Remove-Item -LiteralPath $comments -ErrorAction SilentlyContinue
Remove-Item Env:FAKE_LINT -ErrorAction SilentlyContinue
Remove-Item -Recurse -Force $dir -ErrorAction SilentlyContinue
if ($failed -gt 0) { Write-Output "$failed check(s) failed"; exit 1 }
Write-Output 'all checks passed'
exit 0
