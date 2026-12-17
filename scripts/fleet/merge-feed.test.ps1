<#
.SYNOPSIS
Tests merge-feed.ps1 (#720) on a scratch git repository and an issue fixture: path and file-name matches,
generic names matched only by full path, "Depends on" and "after" as unblocked, and a mention inside a
longer name doesn't count.

.EXAMPLE
scripts/fleet/merge-feed.test.ps1
Prints one line per check and exits 0, or 1 when any check failed.
#>
. (Join-Path $PSScriptRoot 'git-clean-env.ps1')
$null = Clear-GitEnv   # a hook's GIT_DIR and friends would send this test's git calls to the real repository (#2392)
$feed = Join-Path $PSScriptRoot 'merge-feed.ps1'
$repo = Join-Path ([IO.Path]::GetTempPath()) "merge-feed-test-$PID"
$issuesFile = Join-Path ([IO.Path]::GetTempPath()) "merge-feed-test-$PID.json"
$failed = 0
function Check([bool] $ok, [string] $what) {
    if ($ok) { Write-Output "ok   $what" } else { Write-Output "FAIL $what"; $script:failed++ }
}
function G { $out = & git -C $repo @args 2>$null; if ($LASTEXITCODE -ne 0) { throw "git $args failed" }; $out }
function Write-File([string] $Path, [string] $Text) {
    $full = Join-Path $repo $Path
    New-Item -ItemType Directory -Force (Split-Path -Parent $full) | Out-Null
    Set-Content -LiteralPath $full -Value $Text -Encoding ascii -NoNewline
}
function Commit([string] $Message) { G add -A | Out-Null; G commit -q -m $Message | Out-Null; "$(G rev-parse HEAD)".Trim() }

New-Item -ItemType Directory -Force $repo | Out-Null
try {
    G init -q -b main | Out-Null
    G config user.email 'test@example.org' | Out-Null
    G config user.name 'test' | Out-Null
    G config commit.gpgsign false | Out-Null
    Write-File 'README.md' "x"
    $start = Commit 'root'

    Write-File 'android/app/src/main/java/app/mailcrane/ui/rules/RulesScreen.kt' "rules"
    Commit 'fix(rules): each switch named after its rule (#591)' | Out-Null
    Write-File 'core/crates/mailcrane-store/src/lib.rs' "store"
    Write-File 'core/crates/mailcrane-store/src/migrate.rs' "migrate"
    Commit 'fix(store): ids never reused (#630)' | Out-Null
    Write-File 'README.md' "y"
    Commit 'docs(readme): badges (#662)' | Out-Null
    Write-File '.claude/agents/mailcrane-qa.md' "qa"
    Commit 'docs(fleet): QA role (#742)' | Out-Null

    @(
        @{ number = 101; title = 'Rules editor wraps'; body = 'See android/app/src/main/java/app/mailcrane/ui/rules/RulesScreen.kt line 40.'; comments = @() },
        @{ number = 102; title = 'Rule switch label'; body = 'Only RulesScreen.kt needs a contentDescription.'; comments = @() },
        @{ number = 103; title = 'Stacked work'; body = 'Depends on #630.'; comments = @() },
        @{ number = 104; title = 'Migration follow-up'; body = 'Do this after #630 and #631.'; comments = @(@{ body = 'Touches mailcrane-store/src/migrate.rs too.' }) },
        @{ number = 105; title = 'Generic names'; body = 'Edit lib.rs and README.md somewhere.'; comments = @() },
        @{ number = 106; title = 'Longer name'; body = 'MyRulesScreen.kt is a different file.'; comments = @() },
        @{ number = 107; title = 'Full path to a generic file'; body = 'core/crates/mailcrane-store/src/lib.rs needs a comment.'; comments = @() },
        @{ number = 108; title = 'Unrelated'; body = 'Depends on #6300.'; comments = @() }
    ) | ConvertTo-Json -Depth 5 | Set-Content -LiteralPath $issuesFile -Encoding utf8

    $out = (& powershell.exe -NoProfile -ExecutionPolicy Bypass -File $feed -Since $start -Main main -RepoDir $repo -IssuesFile $issuesFile -NoFetch -FleetAccount fleet-account -LowSignalPercent 50 2>&1) -join "`n"
    $code = $LASTEXITCODE
    $block = { param($pr) ([regex]::Match($out, "(?s)#$pr .*?(?=\n#\d+ |\z)")).Value }
    $b591 = & $block 591; $b630 = & $block 630; $b662 = & $block 662

    Check ($code -eq 0) 'exits 0'
    Check ($b591 -match '#101 \(path: ') 'the full path matches as a path'
    Check ($b591 -match '#102 \(file name: RulesScreen\.kt\)') 'the bare RulesScreen.kt matches as a file name'
    Check ($b591 -notmatch '#106') 'MyRulesScreen.kt is not RulesScreen.kt'
    Check ($b630 -match 'unblocked: .*#103' -and $b630 -match 'unblocked: .*#104') '"Depends on #630" and "after #630 and #631" are unblocked'
    Check ($b630 -notmatch '#108') '#6300 is not #630'
    Check ($b630 -match '#104 \(path: mailcrane-store/src/migrate\.rs\)') 'a comment with the path minus core/crates/ matches'
    Check ($b630 -match '#107 \(path: ') 'a generic name matches by its full path'
    # A root README.md's full path is just README.md, so only a nested generic name tests the rule.
    Check ($b630 -notmatch '#105') 'a bare lib.rs never matches core/crates/mailcrane-store/src/lib.rs'
    Check ($out.IndexOf('#591') -lt $out.IndexOf('#630') -and $out.IndexOf('#630') -lt $out.IndexOf('#662')) 'merges print oldest first'
    $b742 = & $block 742
    Check ($b742 -notmatch 'affects') 'a file with only its full path as a form matches nothing it is not named in'

    # #793: Files sections and low-signal paths. A merge touching scripts/fleet/heavy.ps1, which 6 of
    # 10 issues name in their test steps; #201 names it in its fleet-account Files section, #202 has a
    # Files section that doesn't, and #203's Files section comes from someone else's comment.
    Write-File 'scripts/fleet/heavy.ps1' "heavy"
    Commit 'fix(fleet): heavy gate (#779)' | Out-Null
    $spec = { param($files) "**mailbot.spec:** Spec.`n`n**Goal:** g`n`n**Files:**`n$files`n`n**Test steps:** run scripts/fleet/heavy.ps1 cargo test" }
    $issues2 = @(
        @{ number = 201; title = 'Gate change'; body = 'x'; comments = @(@{ author = @{ login = 'fleet-account' }; body = (& $spec '- `scripts/fleet/heavy.ps1`: the gate') }) },
        @{ number = 202; title = 'Other work'; body = 'x'; comments = @(@{ author = @{ login = 'fleet-account' }; body = (& $spec '- `core/crates/mailcrane-store/src/migrate.rs`') }) },
        @{ number = 203; title = 'Spoofed'; body = 'x'; comments = @(@{ author = @{ login = 'outsider' }; body = (& $spec '- `scripts/fleet/heavy.ps1`') }) }
    ) + @(204..210 | ForEach-Object {
            $b = if ($_ -le 206) { 'Test: scripts/fleet/heavy.ps1 cargo test' } else { 'Nothing about it.' }
            @{ number = $_; title = "issue $_"; body = $b; comments = @() }
        })
    $issuesFile2 = Join-Path ([IO.Path]::GetTempPath()) "merge-feed-test2-$PID.json"
    $issues2 | ConvertTo-Json -Depth 6 | Set-Content -LiteralPath $issuesFile2 -Encoding utf8
    $since2 = "$(G rev-parse HEAD~1)".Trim()
    $out2 = (& powershell.exe -NoProfile -ExecutionPolicy Bypass -File $feed -Since $since2 -Main main -RepoDir $repo -IssuesFile $issuesFile2 -NoFetch -FleetAccount fleet-account 2>&1) -join "`n"
    Remove-Item -Force $issuesFile2 -ErrorAction SilentlyContinue
    Check ($out2 -match 'affects: #201 \(path: scripts/fleet/heavy\.ps1\) in Files') "a fleet spec naming the file in its Files section still matches"
    Check ($out2 -notmatch '#202') 'a Files section that does not name the file wins over test steps that do'
    Check ($out2 -match 'low signal .*heavy\.ps1: 4 issues') 'heavy.ps1 named in over 20 % of issues collapses to one line (203-206)'
    Check ($out2 -notmatch 'affects: .*#20[3-6]') "low-signal matches aren't listed one by one"

    # #740's case: the merge queue builds a commit (23:55:41Z) and GitHub merges it later (00:10:31Z).
    # A time -Since goes by GitHub's mergedAt: #901 merged after 00:00Z is listed, though its commit is
    # dated before; #900 merged before isn't.
    Write-File 'early.txt' "early"
    G add -A | Out-Null
    $env:GIT_AUTHOR_DATE = '2030-01-01T23:40:00Z'; $env:GIT_COMMITTER_DATE = '2030-01-01T23:40:00Z'
    G commit -q -m 'merged before (#900)' | Out-Null
    Write-File 'late.txt' "late"
    G add -A | Out-Null
    $env:GIT_AUTHOR_DATE = '2030-01-01T23:55:41Z'; $env:GIT_COMMITTER_DATE = '2030-01-01T23:55:41Z'
    G commit -q -m 'merged after (#901)' | Out-Null
    Remove-Item Env:GIT_AUTHOR_DATE, Env:GIT_COMMITTER_DATE
    $mergedFile = Join-Path ([IO.Path]::GetTempPath()) "merge-feed-merged-$PID.json"
    @(@{ number = 900; mergedAt = '2030-01-01T23:41:00Z' }, @{ number = 901; mergedAt = '2030-01-02T00:10:31Z' }) | ConvertTo-Json | Set-Content -LiteralPath $mergedFile -Encoding utf8
    $out3 = (& powershell.exe -NoProfile -ExecutionPolicy Bypass -File $feed -Since '2030-01-02T00:00:00Z' -Main main -RepoDir $repo -IssuesFile $issuesFile -MergedFile $mergedFile -NoFetch -FleetAccount fleet-account 2>&1) -join "`n"
    Remove-Item -Force $mergedFile -ErrorAction SilentlyContinue
    Check ($out3 -match '#901 merged after' -and $out3 -notmatch '#900') "a -Since time goes by GitHub's mergedAt, not the commit's date"

    $before = "$(G rev-parse HEAD) $(G branch --show-current)"
    & powershell.exe -NoProfile -ExecutionPolicy Bypass -File $feed -Since $start -Main main -RepoDir $repo -IssuesFile $issuesFile -NoFetch -FleetAccount fleet-account | Out-Null
    Check ("$(G rev-parse HEAD) $(G branch --show-current)" -eq $before) 'read-only: nothing moves'
} catch {
    Write-Output "FAIL setup: $_"
    $failed++
} finally {
    Remove-Item -Recurse -Force $repo -ErrorAction SilentlyContinue
    Remove-Item -Force $issuesFile -ErrorAction SilentlyContinue
}

if ($failed -gt 0) { Write-Output "$failed check(s) failed"; exit 1 }
Write-Output 'all checks passed'
exit 0
