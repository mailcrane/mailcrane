<#
.SYNOPSIS
Tests ready.ps1 (#2349) with a fake `gh`: the recorded call list per case, from the issue's acceptance list.

.EXAMPLE
scripts/fleet/ready.test.ps1
Prints "ok" and exits 0, or the failed checks and exits 1.
#>
$script = Join-Path $PSScriptRoot 'ready.ps1'
$dir = Join-Path ([IO.Path]::GetTempPath()) "ready-test-$PID"
New-Item -ItemType Directory -Force $dir | Out-Null
$failed = 0
function Check([bool] $Ok, [string] $What) {
    if (-not $Ok) { Write-Host "FAIL: $What" -ForegroundColor Red; $script:failed++ }
}
$utf8 = New-Object Text.UTF8Encoding $false
function Write-Raw([string] $Path, [string] $Text) { [IO.File]::WriteAllText($Path, $Text, $utf8) }

# The fake gh: `pr view` answers pr.<k>.json (k = the call number, the last file once past the end), `run list`
# runs.<k>.json (or after-dispatch.json once `workflow run` was called); `workflow run` and `pr ready` are
# recorded in calls.log and succeed (or fail, when fail-<name> exists).
$fake = Join-Path $dir 'fake-gh.ps1'
Write-Raw $fake @'
$d = $env:READY_FAKE_DIR
$a = @($args)
function Next([string] $name) {
    $c = Join-Path $d "count-$name"
    $k = 1 + $(if (Test-Path $c) { [int](Get-Content $c) } else { 0 })
    Set-Content $c $k
    while ($k -gt 1 -and -not (Test-Path (Join-Path $d "$name.$k.json"))) { $k-- }
    return Join-Path $d "$name.$k.json"
}
$key = "$($a[0]) $($a[1])"
switch ($key) {
    'api graphql' {
        # The review-thread read (#2366): threads.<k>.json (the call number, the last file once past the end),
        # else no threads; fail-api-graphql makes it fail. Not logged: calls.log lists writes and dispatches.
        if (Test-Path (Join-Path $d 'fail-api-graphql')) { [Console]::Error.WriteLine('HTTP 422 nope'); exit 1 }
        $f = Next 'threads'
        if (Test-Path $f) { Get-Content -Raw $f } else { '{"data":{"repository":{"pullRequest":{"reviewThreads":{"pageInfo":{"hasNextPage":false},"nodes":[]}}}}}' }
        exit 0
    }
    'pr view' { Get-Content -Raw (Next 'pr'); exit 0 }
    'run list' {
        $after = Join-Path $d 'dispatched'
        if (Test-Path $after) { Get-Content -Raw (Join-Path $d 'after-dispatch.json') } else { Get-Content -Raw (Next 'runs') }
        exit 0
    }
    default {
        Add-Content (Join-Path $d 'calls.log') ($a -join ' ')
        if ($key -eq 'workflow run') { Set-Content (Join-Path $d 'dispatched') 1 }
        if (Test-Path (Join-Path $d "fail-$($a[0])-$($a[1])")) { [Console]::Error.WriteLine('HTTP 422 nope'); exit 1 }
        exit 0
    }
}
'@

$A = 'a' * 40
$B = 'b' * 40
$C = 'c' * 40
function Pr([string] $Sha, [bool] $Draft = $true, [string] $Branch = 'feat/x', [string] $Owner = 'mailcrane', [bool] $Cross = $false) {
    return (@{ headRefOid = $Sha; headRefName = $Branch; isDraft = $Draft; isCrossRepository = $Cross; state = 'OPEN';
            headRepository = @{ name = 'mailcrane' }; headRepositoryOwner = @{ login = $Owner } } | ConvertTo-Json -Depth 4)
}
function Run([string] $Sha, [string] $Status = 'completed', [string] $Conclusion = 'success') {
    return ('[' + (@{ databaseId = 7; event = 'pull_request'; status = $Status; conclusion = $Conclusion; headSha = $Sha } | ConvertTo-Json) + ']')
}

# The thread read's answer: nodes from @{ Resolved; Outdated; Path; Line; Url; Body }.
function Threads([object[]] $Nodes, [bool] $More = $false) {
    $n = @($Nodes | ForEach-Object {
            @{ isResolved = [bool]$_.Resolved; isOutdated = [bool]$_.Outdated; path = $_.Path; line = $_.Line
                comments = @{ nodes = @(@{ url = $_.Url; body = $_.Body }) } }
        })
    return (@{ data = @{ repository = @{ pullRequest = @{ reviewThreads = @{ pageInfo = @{ hasNextPage = $More }; nodes = $n } } } } } | ConvertTo-Json -Depth 12)
}

# Runs one case in a fresh state dir; $Files maps file names to contents. Returns exit code, output and the calls.
function Invoke-Case([hashtable] $Files, [string[]] $Extra = @('-WaitSeconds', '2', '-PollSeconds', '1')) {
    $case = Join-Path $dir ([guid]::NewGuid().ToString('N'))
    New-Item -ItemType Directory -Force $case | Out-Null
    foreach ($k in $Files.Keys) { Write-Raw (Join-Path $case $k) $Files[$k] }
    $env:READY_FAKE_DIR = $case
    $env:READY_GH = $fake
    $env:FLEET_GH_RETRY_SECONDS = '0'
    $out = @(& powershell.exe -NoProfile -ExecutionPolicy Bypass -File $script -Pr 5 @Extra 2>&1 | ForEach-Object { "$_" })
    $code = $LASTEXITCODE
    $log = Join-Path $case 'calls.log'
    $calls = if (Test-Path $log) { @(Get-Content $log | ForEach-Object { ($_ -replace ' --repo \S+', '') }) } else { @() }
    return [pscustomobject]@{ Code = $code; Out = ($out -join "`n"); Calls = $calls -join '|' }
}

try {
    # A run already exists: ready at once, no dispatch.
    $r = Invoke-Case @{ 'pr.1.json' = (Pr $A); 'runs.1.json' = (Run $A) }
    Check ($r.Code -eq 0 -and $r.Calls -eq 'pr ready 5') "run present: only pr ready (got $($r.Code), $($r.Calls), $($r.Out))"

    # A run for another sha (an older head) is no run for this head.
    $r = Invoke-Case @{ 'pr.1.json' = (Pr $A); 'runs.1.json' = (Run $B); 'runs.2.json' = (Run $A) }
    Check ($r.Code -eq 0 -and $r.Calls -eq 'pr ready 5') "a run of another sha is ignored, the next poll finds ours (got $($r.Calls), $($r.Out))"

    # The run appears on the third poll: wait, then ready, no dispatch.
    $r = Invoke-Case @{ 'pr.1.json' = (Pr $A); 'runs.1.json' = '[]'; 'runs.2.json' = '[]'; 'runs.3.json' = '[]'; 'runs.4.json' = (Run $A 'in_progress' '') } @('-WaitSeconds', '3', '-PollSeconds', '1')
    Check ($r.Code -eq 0 -and $r.Calls -eq 'pr ready 5') "run appears on poll 3: ready, no dispatch (got $($r.Code), $($r.Calls), $($r.Out))"

    # Never by the timeout: one dispatch on the branch, the run shows up, ready.
    $r = Invoke-Case @{ 'pr.1.json' = (Pr $A); 'runs.1.json' = '[]'; 'after-dispatch.json' = (Run $A 'queued' '') }
    Check ($r.Code -eq 0 -and $r.Calls -eq 'workflow run ci.yml --ref feat/x|pr ready 5') "no run: dispatch once, then ready (got $($r.Code), $($r.Calls), $($r.Out))"

    # Not even after the dispatch: nothing marked ready, exit 2, next step printed.
    $r = Invoke-Case @{ 'pr.1.json' = (Pr $A); 'runs.1.json' = '[]'; 'after-dispatch.json' = '[]' }
    Check ($r.Code -eq 2 -and $r.Calls -eq 'workflow run ci.yml --ref feat/x' -and $r.Out -match 'rule 76') "no run after the dispatch: exit 2, no ready (got $($r.Code), $($r.Calls), $($r.Out))"

    # The dispatch itself fails: exit 2 at once, no ready.
    $r = Invoke-Case @{ 'pr.1.json' = (Pr $A); 'runs.1.json' = '[]'; 'fail-workflow-run' = '1' } @('-WaitSeconds', '1', '-PollSeconds', '1')
    Check ($r.Code -eq 2 -and $r.Calls -eq 'workflow run ci.yml --ref feat/x' -and $r.Out -match 'dispatching') "a failed dispatch: exit 2, no ready (got $($r.Code), $($r.Calls), $($r.Out))"

    # Marked ready by someone else while waiting: already ready, no pr ready call.
    $r = Invoke-Case @{ 'pr.1.json' = (Pr $A); 'pr.2.json' = (Pr $A $false); 'runs.1.json' = '[]' }
    Check ($r.Code -eq 0 -and $r.Calls -eq '' -and $r.Out -match 'already ready') "ready meanwhile: no second pr ready (got $($r.Code), $($r.Calls), $($r.Out))"

    # A cancelled run alone is no run: dispatch.
    $r = Invoke-Case @{ 'pr.1.json' = (Pr $A); 'runs.1.json' = (Run $A 'completed' 'cancelled'); 'after-dispatch.json' = (Run $A 'queued' '') }
    Check ($r.Code -eq 0 -and $r.Calls -eq 'workflow run ci.yml --ref feat/x|pr ready 5') "a cancelled run alone is dispatched over (got $($r.Calls))"

    # -NoDispatch: no dispatch, exit 2.
    $r = Invoke-Case @{ 'pr.1.json' = (Pr $A); 'runs.1.json' = '[]' } @('-WaitSeconds', '1', '-PollSeconds', '1', '-NoDispatch')
    Check ($r.Code -eq 2 -and $r.Calls -eq '') "-NoDispatch: nothing run, exit 2 (got $($r.Code), $($r.Calls))"

    # Already ready: no dispatch, no ready call.
    $r = Invoke-Case @{ 'pr.1.json' = (Pr $A $false); 'runs.1.json' = '[]' }
    Check ($r.Code -eq 0 -and $r.Calls -eq '' -and $r.Out -match 'already ready') "not a draft: already ready (got $($r.Code), $($r.Calls), $($r.Out))"

    # A fork PR: refused, nothing dispatched.
    $r = Invoke-Case @{ 'pr.1.json' = (Pr $A $true 'main' 'someone' $true); 'runs.1.json' = '[]' }
    Check ($r.Code -eq 1 -and $r.Calls -eq '') "fork: exit 1, no calls (got $($r.Code), $($r.Calls))"

    # The head moves while waiting: starts over once on the new sha.
    $r = Invoke-Case @{ 'pr.1.json' = (Pr $A); 'pr.2.json' = (Pr $B); 'runs.1.json' = '[]'; 'runs.2.json' = (Run $B) }
    Check ($r.Code -eq 0 -and $r.Calls -eq 'pr ready 5' -and $r.Out -match 'moved') "head moved once: restarted, ready (got $($r.Code), $($r.Calls), $($r.Out))"

    # It moves a second time: exit 1.
    $r = Invoke-Case @{ 'pr.1.json' = (Pr $A); 'pr.2.json' = (Pr $B); 'pr.3.json' = (Pr $B); 'pr.4.json' = (Pr $C); 'runs.1.json' = '[]' }
    Check ($r.Code -eq 1 -and $r.Calls -eq '') "head moved twice: exit 1 (got $($r.Code), $($r.Calls), $($r.Out))"

    # A branch with a leading dash and non-ASCII is one argument.
    $r = Invoke-Case @{ 'pr.1.json' = (Pr $A $true '-x/ü y'); 'runs.1.json' = '[]'; 'after-dispatch.json' = (Run $A 'queued' '') }
    Check ($r.Calls -like "workflow run ci.yml --ref -x/*y|pr ready 5") "an odd branch name is passed whole (got $($r.Calls))"

    # -PrintOnly: nothing changes.
    $r = Invoke-Case @{ 'pr.1.json' = (Pr $A); 'runs.1.json' = '[]' } @('-PrintOnly')
    Check ($r.Code -eq 0 -and $r.Calls -eq '' -and $r.Out -match 'would') "-PrintOnly changes nothing (got $($r.Code), $($r.Calls), $($r.Out))"

    # pr ready fails: exit 2. A bad -WaitSeconds is refused.
    $r = Invoke-Case @{ 'pr.1.json' = (Pr $A); 'runs.1.json' = (Run $A); 'fail-pr-ready' = '1' }
    Check ($r.Code -eq 2) "gh pr ready fails: exit 2 (got $($r.Code))"
    $r = Invoke-Case @{ 'pr.1.json' = (Pr $A) } @('-WaitSeconds', '601')
    Check ($r.Code -eq 1 -and $r.Calls -eq '') "-WaitSeconds over 600 is refused (got $($r.Code))"

    # #2366: review threads. An unresolved one refuses: exit 1, its place, link and words printed, no ready, no dispatch.
    $open = @{ Path = 'scripts/x.ps1'; Line = 12; Url = 'https://example.org/r/1'; Body = "Please @alice fix`tthis`nnow" }
    $r = Invoke-Case @{ 'pr.1.json' = (Pr $A); 'runs.1.json' = (Run $A); 'threads.1.json' = (Threads @($open)) }
    Check ($r.Code -eq 1 -and $r.Calls -eq '' -and $r.Out -match 'has 1 unresolved review thread' -and $r.Out -match [regex]::Escape('scripts/x.ps1:12 https://example.org/r/1 "Please alice fix this now"')) "an open thread refuses (got $($r.Code), $($r.Calls), $($r.Out))"
    Check ($r.Out -notmatch '@alice') 'the thread text carries no @'

    # Refused before any run wait or dispatch, even with no run for the head.
    $r = Invoke-Case @{ 'pr.1.json' = (Pr $A); 'runs.1.json' = '[]'; 'threads.1.json' = (Threads @($open)) }
    Check ($r.Code -eq 1 -and $r.Calls -eq '') "an open thread: no dispatch when there is no run (got $($r.Code), $($r.Calls))"

    # Outdated counts and is marked; a thread with no line is path:?, none at all (no file).
    $r = Invoke-Case @{ 'pr.1.json' = (Pr $A); 'runs.1.json' = (Run $A); 'threads.1.json' = (Threads @(@{ Outdated = $true; Path = 'a.kt'; Line = 3; Url = 'u1'; Body = 'old' }, @{ Path = 'gone.kt'; Url = 'u2'; Body = 'b' }, @{ Url = 'u3'; Body = 'c' })) }
    Check ($r.Code -eq 1 -and $r.Out -match 'has 3 unresolved' -and $r.Out -match 'a\.kt:3 \(outdated\) u1 "old"' -and $r.Out -match 'gone\.kt:\? u2' -and $r.Out -match '\(no file\) u3') "outdated, no line, no file (got $($r.Out))"

    # A long body is cut at 60 characters.
    $r = Invoke-Case @{ 'pr.1.json' = (Pr $A); 'runs.1.json' = (Run $A); 'threads.1.json' = (Threads @(@{ Path = 'a'; Line = 1; Url = 'u'; Body = ('x' * 10000) })) }
    Check ($r.Code -eq 1 -and $r.Out -match ('"' + ('x' * 60) + '\.\.\."') -and $r.Out -notmatch ('x' * 61)) "a long thread body is cut (got $($r.Out.Length) chars)"

    # Only resolved threads: ready as before.
    $r = Invoke-Case @{ 'pr.1.json' = (Pr $A); 'runs.1.json' = (Run $A); 'threads.1.json' = (Threads @(@{ Resolved = $true; Path = 'a'; Line = 1; Url = 'u'; Body = 'done' })) }
    Check ($r.Code -eq 0 -and $r.Calls -eq 'pr ready 5') "resolved threads do not stop it (got $($r.Code), $($r.Calls))"

    # A failed read: exit 2, nothing marked. More than 100 threads: refused, exit 2.
    $r = Invoke-Case @{ 'pr.1.json' = (Pr $A); 'runs.1.json' = (Run $A); 'fail-api-graphql' = '1' }
    Check ($r.Code -eq 2 -and $r.Calls -eq '' -and $r.Out -match "couldn't be read") "an unreadable thread list refuses (got $($r.Code), $($r.Calls), $($r.Out))"
    $r = Invoke-Case @{ 'pr.1.json' = (Pr $A); 'runs.1.json' = (Run $A); 'threads.1.json' = (Threads @() $true) }
    Check ($r.Code -eq 2 -and $r.Calls -eq '' -and $r.Out -match 'over 100') "hasNextPage refuses (got $($r.Code), $($r.Calls), $($r.Out))"
    $r = Invoke-Case @{ 'pr.1.json' = (Pr $A); 'runs.1.json' = (Run $A); 'threads.1.json' = '{"data":{"repository":{"pullRequest":null}}}' }
    Check ($r.Code -eq 2 -and $r.Calls -eq '') "a null pull request refuses (got $($r.Code), $($r.Calls))"

    # 100 threads exactly (all resolved) read fine.
    $hundred = @(1..100 | ForEach-Object { @{ Resolved = $true; Path = 'a'; Line = $_; Url = 'u'; Body = 'b' } })
    $r = Invoke-Case @{ 'pr.1.json' = (Pr $A); 'runs.1.json' = (Run $A); 'threads.1.json' = (Threads $hundred) }
    Check ($r.Code -eq 0 -and $r.Calls -eq 'pr ready 5') "100 resolved threads read (got $($r.Code), $($r.Calls))"

    # -PrintOnly names the refusal and changes nothing.
    $r = Invoke-Case @{ 'pr.1.json' = (Pr $A); 'runs.1.json' = (Run $A); 'threads.1.json' = (Threads @($open)) } @('-PrintOnly')
    Check ($r.Code -eq 1 -and $r.Calls -eq '' -and $r.Out -match 'unresolved review thread') "-PrintOnly names the refusal (got $($r.Code), $($r.Calls), $($r.Out))"

    # An already ready PR and a fork keep their messages: the thread check comes after them.
    $r = Invoke-Case @{ 'pr.1.json' = (Pr $A $false); 'runs.1.json' = '[]'; 'threads.1.json' = (Threads @($open)) }
    Check ($r.Code -eq 0 -and $r.Out -match 'already ready') "already ready ignores threads (got $($r.Code), $($r.Out))"
    $r = Invoke-Case @{ 'pr.1.json' = (Pr $A $true 'main' 'someone' $true); 'runs.1.json' = '[]'; 'fail-api-graphql' = '1' }
    Check ($r.Code -eq 1 -and $r.Out -match 'fork') "a fork keeps its message (got $($r.Code), $($r.Out))"

    # The head moves while waiting and a thread appears: refused on the restart (the first read was clean).
    $r = Invoke-Case @{ 'pr.1.json' = (Pr $A); 'pr.2.json' = (Pr $B); 'runs.1.json' = '[]'; 'runs.2.json' = (Run $B); 'threads.1.json' = (Threads @()); 'threads.2.json' = (Threads @($open)) }
    Check ($r.Code -eq 1 -and $r.Calls -eq '' -and $r.Out -match 'moved' -and $r.Out -match 'unresolved review thread') "head moved, then a thread: refused on the restart (got $($r.Code), $($r.Calls), $($r.Out))"

    # A thread opened between the run check and the write: the check just before `pr ready` catches it.
    $r = Invoke-Case @{ 'pr.1.json' = (Pr $A); 'runs.1.json' = (Run $A); 'threads.1.json' = (Threads @()); 'threads.2.json' = (Threads @($open)) }
    Check ($r.Code -eq 1 -and $r.Calls -eq '') "a thread opened just before the write refuses it (got $($r.Code), $($r.Calls))"
} finally {
    Remove-Item -Recurse -Force $dir -ErrorAction SilentlyContinue
}
if ($failed -gt 0) { exit 1 }
Write-Host 'ok'
exit 0
