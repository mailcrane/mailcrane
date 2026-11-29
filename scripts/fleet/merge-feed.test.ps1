<#
.SYNOPSIS
Tests merge-feed.ps1 (#720) on a scratch git repository and an issue fixture: path and file-name matches,
generic names matched only by full path, "Depends on" and "after" as unblocked, and a mention inside a
longer name doesn't count.

.EXAMPLE
scripts/fleet/merge-feed.test.ps1
Prints one line per check and exits 0, or 1 when any check failed.
#>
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

    $out = (& powershell.exe -NoProfile -ExecutionPolicy Bypass -File $feed -Since $start -Main main -RepoDir $repo -IssuesFile $issuesFile -NoFetch 2>&1) -join "`n"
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

    $before = "$(G rev-parse HEAD) $(G branch --show-current)"
    & powershell.exe -NoProfile -ExecutionPolicy Bypass -File $feed -Since $start -Main main -RepoDir $repo -IssuesFile $issuesFile -NoFetch | Out-Null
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
