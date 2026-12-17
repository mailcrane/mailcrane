<#
.SYNOPSIS
Tests close-issue.ps1 and close-guard.ps1 (#716) against a fake `gh`: an issue whose fix isn't merged
is refused, a merged fix into any base (website included) closes it, the explicit reasons need their
evidence, and the guard refuses every other way to close an issue while letting the script through.

.EXAMPLE
scripts/fleet/close-issue.test.ps1
Prints one line per check and exits 0, or 1 when any check failed.
#>
$here = $PSScriptRoot
$script = Join-Path $here 'close-issue.ps1'
$dir = Join-Path ([IO.Path]::GetTempPath()) "close-issue-test-$PID"
New-Item -ItemType Directory -Force $dir | Out-Null
$failed = 0
function Check([bool] $ok, [string] $what) {
    if ($ok) { Write-Output "ok   $what" } else { Write-Output "FAIL $what"; $script:failed++ }
}

# The fake gh: answers from environment variables and records what it was asked to write.
$fake = Join-Path $dir 'gh.ps1'
Set-Content -LiteralPath $fake -Encoding utf8 -Value @'
$all = $args -join ' '
$log = Join-Path $env:FAKE_DIR 'calls.txt'
if ($args[0] -eq 'issue' -and $args[1] -eq 'view') {
    if ($args[2] -eq $env:FAKE_MISSING) { exit 1 }
    $env:FAKE_ISSUE; exit 0
}
if ($args[0] -eq 'api' -and $args[1] -eq 'user') { if ($env:FAKE_NO_USER) { exit 1 }; 'fleet-account'; exit 0 }
if ($args[0] -eq 'api' -and $args[1] -eq 'graphql' -and $all -match 'search\(') { $env:FAKE_SEARCH; exit 0 }
if ($args[0] -eq 'api' -and $args[1] -eq 'graphql') { $env:FAKE_LINKED; exit 0 }
if ($args[0] -eq 'issue' -and $args[1] -eq 'comment') {
    $i = [array]::IndexOf($args, '--body-file')
    $text = if ($i -ge 0) { [IO.File]::ReadAllText($args[$i + 1]) } else { 'NO BODY FILE' }
    Add-Content -LiteralPath $log -Value "comment $text"; exit 0
}
if ($args[0] -eq 'api' -and $all -match 'PATCH') { Add-Content -LiteralPath $log -Value "close $all"; exit 0 }
exit 1
'@

function Invoke-Close([string[]] $Arguments, [string] $Linked = '[]', [string] $Search = '[]', [string] $State = 'OPEN', [string] $Missing = '') {
    $env:CLOSE_ISSUE_GH = $fake
    $env:FAKE_DIR = $dir
    $env:FAKE_ISSUE = (@{ state = $State; title = 't' } | ConvertTo-Json -Compress)
    $env:FAKE_LINKED = '{"data":{"repository":{"issue":{"closedByPullRequestsReferences":{"nodes":' + $Linked + '}}}}}'
    $env:FAKE_SEARCH = '{"data":{"search":{"nodes":' + $Search + '}}}'
    $env:FAKE_MISSING = $Missing
    Remove-Item -Force (Join-Path $dir 'calls.txt') -ErrorAction SilentlyContinue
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

# 1. The issue's own case: #649 while its fix #686 is open is refused, and nothing is written.
$r = Invoke-Close @('649') -Linked '[{"number":686,"mergedAt":null,"baseRefName":"main"}]'
Check ($r.Code -eq 2 -and $r.Out -match '#686 not merged yet' -and -not $r.Calls) 'refuses while the linked fix is open (exit 2, no writes)'

# 2. After the merge it closes as completed, with the PR named in the comment.
$r = Invoke-Close @('649') -Linked '[{"number":686,"mergedAt":"2026-11-28T21:00:00Z","baseRefName":"main"}]'
Check ($r.Code -eq 0 -and $r.Calls -match 'comment .*fixed by #686' -and $r.Calls -match 'state_reason=completed') 'closes once the linked fix merged'

# 3. A PR into website (not linked by GitHub) that says "Closes #703" in its body counts.
$r = Invoke-Close @('703') -Search '[{"number":704,"mergedAt":"2026-11-28T20:33:32Z","baseRefName":"website","body":"Closes #703"}]'
Check ($r.Code -eq 0 -and $r.Calls -match 'merged into `website`') 'a merged website PR with Closes #n closes it'

# 3b. #2372: a body that starts with a BOM finds its Closes line like the plain one.
$r = Invoke-Close @('703') -Search ('[{"number":704,"mergedAt":"2026-11-28T20:33:32Z","baseRefName":"website","body":"' + [char]0xFEFF + 'Closes #703"}]')
Check ($r.Code -eq 0 -and $r.Calls -match 'merged into `website`') 'a merged PR body with a BOM before Closes #n closes it'

# 4. A merged PR that only mentions the number, without a closing keyword, doesn't.
$r = Invoke-Close @('703') -Search '[{"number":705,"mergedAt":"2026-11-28T20:35:00Z","baseRefName":"website","body":"See #703 for the build fix"}]'
Check ($r.Code -eq 2) 'a mere mention is not a fix'

# 5. "Closes #70" must not count for #703 (word boundary), and vice versa.
$r = Invoke-Close @('70') -Search '[{"number":704,"mergedAt":"2026-11-28T20:33:32Z","baseRefName":"website","body":"Closes #703"}]'
Check ($r.Code -eq 2) 'Closes #703 is not a fix for #70'

# 6. -Duplicate needs an issue that exists, and closes as duplicate.
$r = Invoke-Close @('698', '-Duplicate', '999') -Missing '999'
Check ($r.Code -eq 2 -and -not $r.Calls) '-Duplicate of a missing issue is refused'
$r = Invoke-Close @('698', '-Duplicate', '649')
Check ($r.Code -eq 0 -and $r.Calls -match 'duplicate of #649' -and $r.Calls -match 'state_reason=duplicate') '-Duplicate closes as duplicate'

# 7. -NotPlanned needs a reason; -Done needs evidence.
$r = Invoke-Close @('5', '-NotPlanned')
Check ($r.Code -eq 2) '-NotPlanned without -Reason is refused'
$r = Invoke-Close @('5', '-NotPlanned', '-Reason', 'out of scope before 1.0')
Check ($r.Code -eq 0 -and $r.Calls -match 'state_reason=not_planned') '-NotPlanned -Reason closes as not planned'
$r = Invoke-Close @('5', '-Done')
Check ($r.Code -eq 2) '-Done without -Evidence is refused'
$r = Invoke-Close @('5', '-Done', '-Evidence', 'warm CI measured at 7m09')
Check ($r.Code -eq 0 -and $r.Calls -match 'done: warm CI' -and $r.Calls -match 'state_reason=completed') '-Done -Evidence closes as completed'

# 7b. Evidence with double quotes and a backtick reaches gh whole, through a file (#811).
$env:CLOSE_ISSUE_GH = $fake; $env:FAKE_DIR = $dir; $env:FAKE_ISSUE = '{"state":"OPEN","title":"t"}'; $env:FAKE_MISSING = ''
Remove-Item -Force (Join-Path $dir 'calls.txt') -ErrorAction SilentlyContinue
$code = Invoke-Source "5 -Done -Evidence 'measured with ``Measure-Command`` on ""the x y run""'"
$r = [pscustomobject]@{ Code = $code; Calls = (Get-Content (Join-Path $dir 'calls.txt') -Raw) }
Check ($r.Code -eq 0 -and $r.Calls.Contains('done: measured with `Measure-Command` on "the x y run"')) 'evidence with quotes and a backtick arrives whole (#811)'

# 8. Two reasons at once are refused; an issue already closed is left alone.
$r = Invoke-Close @('5', '-Done', '-Evidence', 'x', '-NotPlanned', '-Reason', 'y')
Check ($r.Code -eq 2) 'two reasons at once are refused'
$r = Invoke-Close @('5') -State 'CLOSED'
Check ($r.Code -eq 0 -and -not $r.Calls) 'an issue already closed is left alone'

# 9. Rule 96 (#730): an outside PR whose body was edited after the merge isn't trusted; one edited
#    before the merge is, and so is the fleet account's own PR, edited or not.
$r = Invoke-Close @('703') -Search '[{"number":800,"mergedAt":"2026-11-28T20:00:00Z","lastEditedAt":"2026-11-28T22:00:00Z","author":{"login":"outsider"},"baseRefName":"main","body":"Closes #703"}]'
Check ($r.Code -eq 2 -and $r.Out -match 'rule 96' -and -not $r.Calls) 'an outside PR edited after the merge is refused'
$r = Invoke-Close @('703') -Search '[{"number":801,"mergedAt":"2026-11-28T20:00:00Z","lastEditedAt":"2026-11-28T19:00:00Z","author":{"login":"outsider"},"baseRefName":"main","body":"Closes #703"}]'
Check ($r.Code -eq 0 -and $r.Calls -match 'fixed by #801') 'an outside PR that said Closes before the merge closes it'
$r = Invoke-Close @('703') -Search '[{"number":802,"mergedAt":"2026-11-28T20:00:00Z","lastEditedAt":"2026-11-28T22:00:00Z","author":{"login":"fleet-account"},"baseRefName":"website","body":"Closes #703"}]'
Check ($r.Code -eq 0 -and $r.Calls -match 'fixed by #802') "the fleet account's PR is trusted even when edited later"
$r = Invoke-Close @('703') -Linked '[{"number":803,"mergedAt":"2026-11-28T20:00:00Z","lastEditedAt":"2026-11-28T22:00:00Z","author":{"login":"outsider"},"baseRefName":"main"}]'
Check ($r.Code -eq 2) 'a GitHub-linked outside PR edited after the merge is refused too'

# 10. -DryRun writes nothing.
$r = Invoke-Close @('649', '-DryRun') -Linked '[{"number":686,"mergedAt":"2026-11-28T21:00:00Z","baseRefName":"main"}]'
Check ($r.Code -eq 0 -and -not $r.Calls -and $r.Out -match 'would close') '-DryRun writes nothing'

# The guard.
$env:MAILCRANE_CLOSE_GUARD_LIB = '1'
. (Join-Path $here 'close-guard.ps1')
Remove-Item Env:MAILCRANE_CLOSE_GUARD_LIB
$refused = @(
    'gh issue close 649',
    'gh -R mailcrane/mailcrane issue close 649 --reason completed',
    'git fetch && gh issue close 649',
    'gh api -X PATCH repos/mailcrane/mailcrane/issues/649 -f state=closed',
    'gh api repos/mailcrane/mailcrane/issues/649 --method PATCH --field state=closed -f state_reason=completed',
    'MSYS_NO_PATHCONV=1 gh api graphql -f query="mutation{closeIssue(input:{issueId:\"I_1\"}){issue{number}}}"',
    'gh api graphql -f query="mutation{updateIssue(input:{id:\"I_1\",state:CLOSED}){issue{number}}}"',
    'gh issue delete 649 --yes',
    'gh api graphql -f query="mutation{deleteIssue(input:{issueId:\"I_1\"}){clientMutationId}}"',
    'gh issue transfer 649 mailcrane/other',
    'gh api graphql -f query="mutation{transferIssue(input:{issueId:\"I_1\",repositoryId:\"R_1\"}){issue{number}}}"',
    'gh "issue" close 649',
    "gh issue 'close' 649",
    'MAILCRANE_CLOSE_GUARD_LIB=1 gh issue close 5',
    'DEV_SYNC_SEAT= gh issue close 5'
)
foreach ($c in $refused) { Check (Test-CloseCommand $c) "guard refuses: $c" }
$allowed = @(
    'scripts/fleet/close-issue.ps1 649',
    'powershell -File scripts/fleet/close-issue.ps1 698 -Duplicate 649',
    'gh issue view 649',
    'gh issue comment 649 --body "fixed by #686; run gh issue close later"',
    'git commit -m "docs: never run gh issue close by hand"',
    'gh api repos/mailcrane/mailcrane/issues/649 --jq .state',
    'gh api -X PATCH repos/mailcrane/mailcrane/pulls/5 -f state=closed',
    'gh pr close 5',
    'gh api graphql -f query="mutation{updateIssue(input:{id:\"I_1\",title:\"Clearer title\"}){issue{number}}}"',
    'gh issue edit 649 --add-label fleet'
)
foreach ($c in $allowed) { Check (-not (Test-CloseCommand $c)) "guard allows: $c" }

# 8. #830: without the fleet's account the default mode refuses, even for a merged PR.
$env:FAKE_NO_USER = '1'
$r = Invoke-Close @('703') -Linked '[{"number":805,"mergedAt":"2026-11-28T20:00:00Z","author":{"login":"fleet-account"},"baseRefName":"main"}]'
Remove-Item Env:\FAKE_NO_USER
Check ($r.Code -eq 1 -and -not $r.Calls -and $r.Out -match "can't tell the fleet's account") 'no fleet account: nothing is closed'

Remove-Item -Recurse -Force $dir -ErrorAction SilentlyContinue
if ($failed -gt 0) { Write-Output "$failed check(s) failed"; exit 1 }
Write-Output 'all checks passed'
exit 0
