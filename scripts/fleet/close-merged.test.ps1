<#
.SYNOPSIS
Tests close-merged.ps1 (#897) against a fake `gh` that answers it and the close-issue.ps1 it runs.

.DESCRIPTION
A merged PR's "Closes #50" and "Fixes: #51" close those issues through close-issue.ps1; its "Part of
#60" and another repository's "Resolves other/repo#52" close nothing; an unmerged PR closes nothing;
a PR seen in two commits is handled once; a dry run changes nothing; an unreadable commit fails the run.

.EXAMPLE
scripts/fleet/close-merged.test.ps1
Prints "ok" and exits 0, or the failed checks and exits 1.
#>
$script = Join-Path $PSScriptRoot 'close-merged.ps1'
$dir = Join-Path ([IO.Path]::GetTempPath()) "close-merged-test-$PID"
New-Item -ItemType Directory -Force $dir | Out-Null
$failed = 0
function Check([bool] $Ok, [string] $What) {
    if (-not $Ok) { Write-Host "FAIL: $What" -ForegroundColor Red; $script:failed++ }
}

$fake = Join-Path $dir 'gh.ps1'
Set-Content -LiteralPath $fake -Encoding utf8 -Value @'
$all = $args -join ' '
$d = $env:FAKE_DIR
$log = Join-Path $d 'calls.txt'
if ($args[0] -eq 'api' -and $args[1] -match '^repos/.+/commits/([0-9a-f]+)/pulls$') {
    $f = Join-Path $d "pulls-$($Matches[1]).json"
    if (Test-Path $f) { Get-Content -Raw $f; exit 0 }
    exit 1
}
if ($args[0] -eq 'issue' -and $args[1] -eq 'view' -and (Test-Path (Join-Path $d "closed-$($args[2])"))) { '{"state":"CLOSED","title":"t"}'; exit 0 }
if ($args[0] -eq 'issue' -and $args[1] -eq 'view' -and (Test-Path (Join-Path $d 'ratelimit'))) {
    Add-Content -LiteralPath (Join-Path $d 'views.txt') -Value "view $($args[2])"
    # Write-Error: close-issue runs this fake in-process, where only the error stream reaches gh-call.
    Write-Error -Message 'HTTP 429: API rate limit exceeded (https://api.github.com/graphql)'; exit 1
}
if ($args[0] -eq 'issue' -and $args[1] -eq 'view') { '{"state":"OPEN","title":"t"}'; exit 0 }
if ($args[0] -eq 'api' -and $args[1] -eq 'graphql' -and $all -match 'search\(') { '{"data":{"search":{"nodes":[]}}}'; exit 0 }
if ($args[0] -eq 'api' -and $args[1] -eq 'graphql') {
    '{"data":{"repository":{"issue":{"closedByPullRequestsReferences":{"nodes":[{"number":10,"mergedAt":"2026-11-29T09:00:00Z","baseRefName":"main","lastEditedAt":null,"author":{"login":"fleet-account"}}]}}}}}'
    exit 0
}
if ($args[0] -eq 'api' -and $args[1] -eq '--paginate' -and $args[2] -match '^repos/.+/issues/(\d+)/comments$') {
    # comments-N.json holds the bodies; the jq filter's startswith("<marker>") is applied here.
    $f = Join-Path $d "comments-$($Matches[1]).json"
    if (Test-Path (Join-Path $d 'comments-fail')) { exit 1 }
    $marker = if ($args[4] -match 'startswith\("(.*)"\)') { $Matches[1] } else { '' }
    if (Test-Path $f) {
        $i = 0
        foreach ($b in @(Get-Content -Raw $f | ConvertFrom-Json)) { $i++; if ($marker -and "$b".StartsWith($marker)) { "$i" } }
    }
    exit 0
}
if ($args[0] -eq 'api' -and $args.Count -eq 2 -and $args[1] -match '^repos/.+/issues/(\d+)$') {
    $f = Join-Path $d "issue-$($Matches[1]).json"
    if (Test-Path $f) { Get-Content -Raw $f; exit 0 }
    exit 1
}
if ($args[0] -eq 'api' -and $args.Count -eq 2 -and $args[1] -match '^repos/.+/pulls/(\d+)$') {
    $f = Join-Path $d "pull-$($Matches[1]).json"
    if (Test-Path $f) { Get-Content -Raw $f; exit 0 }
    exit 1
}
if ($args[0] -eq 'api' -and $args[1] -match '^repos/.+/pulls\?state=all&head=') {
    $f = Join-Path $d 'parent.json'
    if (Test-Path $f) { Get-Content -Raw $f } else { '[]' }
    exit 0
}
if ($args[0] -eq 'issue' -and $args[1] -eq 'comment') { Add-Content -LiteralPath $log -Value "comment $($args[2]) $($args[-1])"; exit 0 }
if ($args[0] -eq 'api' -and $all -match 'PATCH') { Add-Content -LiteralPath $log -Value "close $all"; exit 0 }
exit 1
'@

function Write-Pulls([string] $Sha, [object[]] $Prs) {
    ConvertTo-Json -InputObject @($Prs) -Depth 4 | Set-Content -Encoding utf8 (Join-Path $dir "pulls-$Sha.json")
}
$merged = @{ number = 10; merged_at = '2026-11-29T09:00:00Z'
    body = "Closes #50`nPart of #60`nFixes: #51`nResolves other/repo#52`nSee #61, and closes #50 again" }
Write-Pulls 'aaaaaaa' @($merged)
Write-Pulls 'ccccccc' @($merged)
Write-Pulls 'bbbbbbb' @(@{ number = 11; merged_at = $null; body = 'Closes #53' })

$env:CLOSE_MERGED_GH = $fake
$env:CLOSE_ISSUE_GH = $fake
$env:CLOSE_ISSUE_FLEET_ACCOUNT = 'fleet-account'
$env:FAKE_DIR = $dir
$calls = Join-Path $dir 'calls.txt'
try {
    Remove-Item -LiteralPath $calls -ErrorAction SilentlyContinue
    $out = (& powershell -NoProfile -ExecutionPolicy Bypass -File $script -Sha 'aaaaaaa bbbbbbb,ccccccc') -join "`n"
    $code = $LASTEXITCODE
    $lines = if (Test-Path $calls) { @(Get-Content $calls) } else { @() }
    $closed = @($lines | Where-Object { $_ -match 'issues/(\d+)' } | ForEach-Object { [regex]::Match($_, 'issues/(\d+)').Groups[1].Value })
    Check ($code -eq 0) "exit 0 (got $code):`n$out"
    Check (($closed -join ',') -eq '50,51') "only #50 and #51 close, once each (got '$($closed -join ',')'):`n$out"
    Check (@($lines -match '^comment (50|51) ').Count -eq 2) 'each closed issue gets close-issue.ps1''s comment'
    Check ($out -match '#10 \| close-issue: #50 closed as completed') "close-issue.ps1 did the closing:`n$out"
    Check (-not ($out -match '#11 ')) 'an unmerged PR closes nothing'

    # #1650: a closing keyword in the notes, below the opening section, names no issue the PR may close: #1 closes,
    # #2 is refused with no close-issue.ps1 call, and "closes #3" under a heading too. A bare issue in a
    # "Closes #4, closes #5" run at the top is named.
    Write-Pulls '1111111' @(@{ number = 12; merged_at = '2026-11-29T10:00:00Z'; user = @{ login = 'fleet-account' }
            body = "Closes #1, closes #4`n`n## Notes`nits own fix: fixes #2`n- closes #3" })
    Remove-Item -LiteralPath $calls -ErrorAction SilentlyContinue
    $out = (& powershell -NoProfile -ExecutionPolicy Bypass -File $script -Sha 1111111) -join "`n"
    $lines = if (Test-Path $calls) { @(Get-Content $calls) } else { @() }
    $closed = @($lines | Where-Object { $_ -match 'issues/(\d+)' } | ForEach-Object { [regex]::Match($_, 'issues/(\d+)').Groups[1].Value })
    Check ($LASTEXITCODE -eq 0 -and ($closed -join ',') -eq '1,4') "only the issues a top Closes line names close (got '$($closed -join ',')'):`n$out"
    Check ($out -match "refused: #2 isn't named on a Closes line at the top" -and $out -match "refused: #3 isn't named") "the others are refused by name:`n$out"
    Check (-not ($out -match 'close-issue: #2 ')) 'close-issue.ps1 is not called for a refused issue'
    # A person's own PR keeps closing what it names, wherever (review of #2196).
    Write-Pulls '2222222' @(@{ number = 13; merged_at = '2026-11-29T10:00:00Z'; user = @{ login = 'a-person' }
            body = "## Summary`nx`n## Linked issue`nCloses #6" })
    Remove-Item -LiteralPath $calls -ErrorAction SilentlyContinue
    $out = (& powershell -NoProfile -ExecutionPolicy Bypass -File $script -Sha 2222222) -join "`n"
    Check (-not ($out -match 'refused') -and (Test-Path $calls) -and ((Get-Content $calls) -match 'issues/6')) "a person's PR is not refused:`n$out"

    # #2365: a body that starts with a BOM closes what its first line names, like the same body without it.
    Write-Pulls '3333333' @(@{ number = 14; merged_at = '2026-11-29T10:00:00Z'; user = @{ login = 'fleet-account' }
            body = "$([char]0xFEFF)Closes #8`n`n## Notes`nfixes #9" })
    Remove-Item -LiteralPath $calls -ErrorAction SilentlyContinue
    $out = (& powershell -NoProfile -ExecutionPolicy Bypass -File $script -Sha 3333333) -join "`n"
    $lines = if (Test-Path $calls) { @(Get-Content $calls) } else { @() }
    $closed = @($lines | Where-Object { $_ -match 'issues/(\d+)' } | ForEach-Object { [regex]::Match($_, 'issues/(\d+)').Groups[1].Value })
    Check (($closed -join ',') -eq '8' -and $out -match "refused: #9 isn't named") "a BOM body closes #8 and refuses #9 like the plain one (got '$($closed -join ',')'):`n$out"

    Remove-Item -LiteralPath $calls -ErrorAction SilentlyContinue
    $out = (& powershell -NoProfile -ExecutionPolicy Bypass -File $script -Sha aaaaaaa -DryRun) -join "`n"
    Check (-not (Test-Path $calls) -and $out -match '#50 would close') "a dry run changes nothing:`n$out"

    $out = (& powershell -NoProfile -ExecutionPolicy Bypass -File $script -Sha ddddddd) -join "`n"
    Check ($LASTEXITCODE -eq 1 -and $out -match "can't read the PRs of ddddddd") "an unreadable commit fails the run:`n$out"

    # #1019, rule 128: GitHub's rate limit stops close-issue.ps1 on #50 (exit 3); close-merged stops too.
    Set-Content -LiteralPath (Join-Path $dir 'ratelimit') -Value 'x'
    $env:FLEET_GH_RATE_WAIT_SECONDS = '0'
    Remove-Item -LiteralPath $calls, (Join-Path $dir 'views.txt') -ErrorAction SilentlyContinue
    $out = (& powershell -NoProfile -ExecutionPolicy Bypass -File $script -Sha aaaaaaa) -join "`n"
    Remove-Item Env:FLEET_GH_RATE_WAIT_SECONDS
    Remove-Item -LiteralPath (Join-Path $dir 'ratelimit')
    $views = if (Test-Path (Join-Path $dir 'views.txt')) { @(Get-Content (Join-Path $dir 'views.txt')) } else { @() }
    Check ($out -match "close-merged: rate-limited::GitHub's rate limit stopped close-issue.ps1 on #50" -and ($views -join ',') -eq 'view 50,view 50' -and -not (Test-Path $calls)) "a rate-limited close-issue (exit 3) stops close-merged before #51 (views: $($views -join ',')):`n$out"

    # #1075: a fleet PR's "Part of #70, remaining: ..." is posted on #70, and "Part of #71, items 1 and 3" ticks
    # those boxes; another author's PR changes nothing (rule 96).
    @{ body = "Plan`n- [ ] first`n- [ ] second`n- [x] third`n- [ ] fourth" } | ConvertTo-Json | Set-Content -Encoding utf8 (Join-Path $dir 'issue-71.json')
    Write-Pulls 'eeeeeee' @(@{ number = 12; merged_at = '2026-11-29T10:00:00Z'; user = @{ login = 'fleet-account' }
            body = "Part of #70, remaining: the Android half.`nPart of #71, items 1 and 4" })
    Write-Pulls 'fffffff' @(@{ number = 13; merged_at = '2026-11-29T10:00:00Z'; user = @{ login = 'someone' }
            body = "Part of #72, remaining: whatever they say." })
    Remove-Item -LiteralPath $calls -ErrorAction SilentlyContinue
    $out = (& powershell -NoProfile -ExecutionPolicy Bypass -File $script -Sha 'eeeeeee fffffff') -join "`n"
    $lines = if (Test-Path $calls) { @(Get-Content $calls) } else { @() }
    Check ($LASTEXITCODE -eq 0) "Part of: exit 0:`n$out"
    Check (@($lines | Where-Object { $_ -match '^comment 70 .*Remaining: the Android half\.' }).Count -eq 1) "what's left is posted on #70 (calls: $($lines -join ' | '))"
    $rawCalls = if (Test-Path $calls) { Get-Content -Raw $calls } else { '' }
    Check ($rawCalls -match '(?s)PATCH repos/mailcrane/mailcrane/issues/71 -f body=Plan.*\[x\] first.*\[ \] second.*\[x\] third.*\[x\] fourth') "items 1 and 4 of #71 are ticked, the rest left (calls: $rawCalls)"
    Check (-not ($lines -match '72')) "another author's PR posts and ticks nothing"
    # Once per PR and issue: a second run finds its comment and posts nothing more; mentions are defused; an
    # "items" after "remaining:" is what's left, not something to tick.
    '["**auto-close:** #12 merged, part of this issue. Remaining: the Android half."]' | Set-Content -Encoding utf8 (Join-Path $dir 'comments-70.json')
    @{ body = "- [ ] a`n- [ ] b`n- [ ] c" } | ConvertTo-Json | Set-Content -Encoding utf8 (Join-Path $dir 'issue-74.json')
    Write-Pulls 'abcdef0' @(@{ number = 14; merged_at = '2026-11-29T11:00:00Z'; user = @{ login = 'fleet-account' }
            body = "Part of #73, remaining: ask @someone about items 1 and 2`nPart of #74, remaining: items 2 and 3" })
    Remove-Item -LiteralPath $calls -ErrorAction SilentlyContinue
    $out = (& powershell -NoProfile -ExecutionPolicy Bypass -File $script -Sha 'eeeeeee abcdef0') -join "`n"
    $rawCalls = if (Test-Path $calls) { Get-Content -Raw $calls } else { '' }
    Check (-not ($rawCalls -match 'comment 70') -and $out -match "done on #70 already") "a repeat run doesn't post on #70 again:`n$out"
    # The fake's log is written in the ANSI code page, so the zero-width space shows as '?': check that the
    # mention no longer reads as one.
    Check ($rawCalls -match 'comment 73 .*Remaining: ask @' -and -not ($rawCalls -match '@someone')) "a mention in what's left is defused (calls: $rawCalls)"
    Check (-not ($rawCalls -match 'issues/74')) "'items' after 'remaining:' ticks nothing (calls: $rawCalls)"
    Remove-Item -LiteralPath $calls, (Join-Path $dir 'comments-70.json') -ErrorAction SilentlyContinue
    $out = (& powershell -NoProfile -ExecutionPolicy Bypass -File $script -Sha 'eeeeeee' -DryRun) -join "`n"
    Check (-not (Test-Path $calls) -and $out -match "would post on #70" -and $out -match "would tick #71's items 1, 4") "a dry run only says what it would do:`n$out"

    # Review round 1: ticking is once per PR and issue too (a box a person unticked stays unticked); a failed
    # read of the comments is an error, not "not posted yet"; boxes in HTML comments or ~~~ code don't count;
    # "items 1, 2, and 4" ticks all three; two Part of lines for one issue give one comment with both texts.
    '["**auto-close:** #15 merged, part of this issue. Items: 1."]' | Set-Content -Encoding utf8 (Join-Path $dir 'comments-75.json')
    @{ body = "- [ ] one`n- [ ] two" } | ConvertTo-Json | Set-Content -Encoding utf8 (Join-Path $dir 'issue-75.json')
    @{ body = "<!-- template:`n- [ ] example`n-->`n~~~`n- [ ] code`n~~~`n- [ ] a`n- [ ] b`n- [ ] c`n- [ ] d" } | ConvertTo-Json | Set-Content -Encoding utf8 (Join-Path $dir 'issue-76.json')
    Write-Pulls 'abcdef1' @(@{ number = 15; merged_at = '2026-11-29T12:00:00Z'; user = @{ login = 'fleet-account' }
            body = "Part of #75, item 1`nPart of #76, items 1, 2, and 4`nPart of #77, remaining: the docs`nPart of #77, remaining: the Android half" })
    Remove-Item -LiteralPath $calls -ErrorAction SilentlyContinue
    $out = (& powershell -NoProfile -ExecutionPolicy Bypass -File $script -Sha 'abcdef1') -join "`n"
    $rawCalls = if (Test-Path $calls) { Get-Content -Raw $calls } else { '' }
    Check (-not ($rawCalls -match 'issues/75') -and $out -match 'done on #75 already') "a PR that ticked #75 before doesn't tick it again:`n$out`n$rawCalls"
    Check ($rawCalls -match '(?s)issues/76 -f body=<!-- template:
- \[ \] example
-->
~~~
- \[ \] code
~~~
- \[x\] a
- \[x\] b
- \[ \] c
- \[x\] d') "items 1, 2 and 4 of #76 are its visible boxes a, b and d:`n$rawCalls"
    Check ($rawCalls -match 'comment 77 .*Remaining: the docs; the Android half') "two Part of lines for #77 give one comment with both texts:`n$rawCalls"
    New-Item -ItemType File (Join-Path $dir 'comments-fail') | Out-Null
    Remove-Item -LiteralPath $calls -ErrorAction SilentlyContinue
    $out = (& powershell -NoProfile -ExecutionPolicy Bypass -File $script -Sha 'abcdef1') -join "`n"
    $code = $LASTEXITCODE
    $rawCalls = if (Test-Path $calls) { Get-Content -Raw $calls } else { '' }
    Check ($code -ne 0 -and $out -match "can't read #77's comments" -and -not ($rawCalls -match 'comment 77')) "a failed read of the comments is an error and posts nothing (exit $code):`n$out"
    Remove-Item -LiteralPath (Join-Path $dir 'comments-fail')

    # #727: a fleet PR merged into a stacked parent comments where the fix went and closes nothing; once only;
    # not for another author's PR, a closed issue, an unmerged PR, or a PR into main or website.
    @{ number = 20; merged_at = '2026-11-29T13:00:00Z'; base = @{ ref = 'stack-parent' }; user = @{ login = 'fleet-account' }
        body = "Closes #80`nCloses #81`nPart of #82" } | ConvertTo-Json -Depth 4 | Set-Content -Encoding utf8 (Join-Path $dir 'pull-20.json')
    New-Item -ItemType File (Join-Path $dir 'closed-81') | Out-Null
    '[{"number":12,"state":"closed"},{"number":19,"state":"open"}]' | Set-Content -Encoding utf8 (Join-Path $dir 'parent.json')
    Remove-Item -LiteralPath $calls -ErrorAction SilentlyContinue
    $out = (& powershell -NoProfile -ExecutionPolicy Bypass -File $script -Pr 20) -join "`n"
    $rawCalls = if (Test-Path $calls) { Get-Content -Raw $calls } else { '' }
    Check ($LASTEXITCODE -eq 0 -and $rawCalls -match "comment 80 .*#20 merged into a stacked branch\. Fixed in #20, merged into #19's branch" -and $rawCalls -match 'reach main with it') "a stacked merge comments on #80 with the parent:`n$out`n$rawCalls"
    Check (-not ($rawCalls -match 'PATCH|comment 81|comment 82') -and $out -match '#81 is closed already') "it closes nothing, skips a closed issue and 'Part of':`n$out`n$rawCalls"
    '["**auto-close:** #20 merged into a stacked branch. Fixed in #20."]' | Set-Content -Encoding utf8 (Join-Path $dir 'comments-80.json')
    Remove-Item -LiteralPath $calls -ErrorAction SilentlyContinue
    $out = (& powershell -NoProfile -ExecutionPolicy Bypass -File $script -Pr 20) -join "`n"
    Check (-not (Test-Path $calls) -and $out -match 'done on #80 already') "a repeat run posts nothing:`n$out"
    Remove-Item -LiteralPath (Join-Path $dir 'comments-80.json')
    Remove-Item -LiteralPath $calls -ErrorAction SilentlyContinue
    $out = (& powershell -NoProfile -ExecutionPolicy Bypass -File $script -Pr 20 -DryRun) -join "`n"
    Check (-not (Test-Path $calls) -and $out -match 'would post on #80') "a dry run posts nothing:`n$out"
    @{ number = 21; merged_at = '2026-11-29T13:00:00Z'; base = @{ ref = 'stack-parent' }; user = @{ login = 'someone' }; body = 'Closes #83' } | ConvertTo-Json -Depth 4 | Set-Content -Encoding utf8 (Join-Path $dir 'pull-21.json')
    @{ number = 22; merged_at = $null; base = @{ ref = 'stack-parent' }; user = @{ login = 'fleet-account' }; body = 'Closes #84' } | ConvertTo-Json -Depth 4 | Set-Content -Encoding utf8 (Join-Path $dir 'pull-22.json')
    @{ number = 23; merged_at = '2026-11-29T13:00:00Z'; base = @{ ref = 'website' }; user = @{ login = 'fleet-account' }; body = 'Closes #85' } | ConvertTo-Json -Depth 4 | Set-Content -Encoding utf8 (Join-Path $dir 'pull-23.json')
    Remove-Item -LiteralPath $calls -ErrorAction SilentlyContinue
    $out = ((21, 22, 23 | ForEach-Object { & powershell -NoProfile -ExecutionPolicy Bypass -File $script -Pr $_ }) -join "`n")
    Check (-not (Test-Path $calls)) "another author's PR, an unmerged one and one into website post nothing:`n$out"
    $out = (& powershell -NoProfile -ExecutionPolicy Bypass -File $script -Pr 99) -join "`n"
    Check ($LASTEXITCODE -eq 1 -and $out -match "can't read the PR") "an unreadable PR fails the run:`n$out"
} finally {
    Remove-Item Env:\CLOSE_MERGED_GH, Env:\CLOSE_ISSUE_GH, Env:\CLOSE_ISSUE_FLEET_ACCOUNT, Env:\FAKE_DIR -ErrorAction SilentlyContinue
    Remove-Item -Recurse -Force -LiteralPath $dir -ErrorAction SilentlyContinue
}
if ($failed -gt 0) { exit 1 }
Write-Host 'ok'
exit 0
