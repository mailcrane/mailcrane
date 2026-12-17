<#
.SYNOPSIS
Tests reviewed-head.ps1 (#2182) in a temp git repo with 3 commits and a fake `gh`: the line is written from HEAD,
replaced in place, never duplicated, CRLF kept; and it refuses on uncommitted tracked changes or no target.

.EXAMPLE
scripts/fleet/reviewed-head.test.ps1
Prints "ok" and exits 0, or the failed checks and exits 1.
#>
. (Join-Path $PSScriptRoot 'git-clean-env.ps1')
$null = Clear-GitEnv   # a hook's GIT_DIR and friends would send this test's git calls to the real repository (#2392)
$script = Join-Path $PSScriptRoot 'reviewed-head.ps1'
$dir = Join-Path ([IO.Path]::GetTempPath()) "reviewed-head-test-$PID"
New-Item -ItemType Directory -Force $dir | Out-Null
$failed = 0
function Check([bool] $Ok, [string] $What) {
    if (-not $Ok) { Write-Host "FAIL: $What" -ForegroundColor Red; $script:failed++ }
}
$utf8 = New-Object Text.UTF8Encoding $false
function Write-Raw([string] $Path, [string] $Text) { [IO.File]::WriteAllText($Path, $Text, $utf8) }
function Read-Raw([string] $Path) { return [IO.File]::ReadAllText($Path) }
function Invoke-Script([string[]] $Arguments) {
    $out = @(& powershell.exe -NoProfile -ExecutionPolicy Bypass -File $script @Arguments 2>&1 | ForEach-Object { "$_" })
    return [pscustomobject]@{ Code = $LASTEXITCODE; Out = ($out -join "`n") }
}

try {
    # The repo: 3 commits; the sha is read by git itself, independent of the script.
    $repo = Join-Path $dir 'repo'
    New-Item -ItemType Directory -Force $repo | Out-Null
    $git = { param([string[]] $A) & git -C $repo -c user.name=t -c user.email=t@example.org -c commit.gpgsign=false @A 2>&1 | Out-Null }
    & $git @('init', '-q')
    foreach ($n in 1..3) { Write-Raw (Join-Path $repo "f$n.txt") "$n"; & $git @('add', '.'); & $git @('commit', '-q', '-m', "c$n") }
    $sha = "$(& git -C $repo rev-parse HEAD)".Trim()
    $line = "Reviewed head: $sha"

    # -PrintOnly.
    $body = Join-Path $dir 'body.md'
    Write-Raw $body "Closes #1`n"
    $r = Invoke-Script @('-BodyFile', $body, '-PrintOnly', '-Worktree', $repo)
    Check ($r.Code -eq 0 -and $r.Out -eq $line) "-PrintOnly prints the line (got $($r.Code), $($r.Out))"
    Check ((Read-Raw $body) -eq "Closes #1`n") '-PrintOnly edits nothing'

    # No line yet: it goes right after the Self-review line; nothing else changes.
    $original = "Closes #1`nOwner: helper`nSelf-review: done (medium, 1 findings, 1 fixed)`n`n## What`ntext`n"
    Write-Raw $body $original
    $r = Invoke-Script @('-BodyFile', $body, '-Worktree', $repo)
    $expect = "Closes #1`nOwner: helper`nSelf-review: done (medium, 1 findings, 1 fixed)`n$line`n`n## What`ntext`n"
    Check ($r.Code -eq 0 -and (Read-Raw $body) -eq $expect) "the line is added after Self-review (got $($r.Code), $(Read-Raw $body))"
    $r = Invoke-Script @('-BodyFile', $body, '-Worktree', $repo)
    Check ($r.Code -eq 0 -and (Read-Raw $body) -eq $expect) 'running it twice changes nothing'

    # An older line is replaced in place; a duplicate is dropped; the template's comment and a code block are untouched.
    $old = 'a' * 40
    Write-Raw $body "Closes #1`n<!-- Reviewed head: <sha> -->`nSelf-review: done (0 findings, 0 fixed)`nReviewed head: $old`ntext`nReviewed head: $('b' * 40)`n``````n`nReviewed head: $old`n```````n"
    $r = Invoke-Script @('-BodyFile', $body, '-Worktree', $repo)
    $expect = "Closes #1`n<!-- Reviewed head: <sha> -->`nSelf-review: done (0 findings, 0 fixed)`n$line`ntext`n``````n`nReviewed head: $old`n```````n"
    Check ($r.Code -eq 0 -and (Read-Raw $body) -eq $expect) "an older line is replaced in place, duplicates dropped, comments and code kept (got $(Read-Raw $body))"

    # CRLF stays CRLF.
    Write-Raw $body "Closes #1`r`nSelf-review: done (0 findings, 0 fixed)`r`nReviewed head: $old`r`ntext`r`n"
    $r = Invoke-Script @('-BodyFile', $body, '-Worktree', $repo)
    Check ($r.Code -eq 0 -and (Read-Raw $body) -eq "Closes #1`r`nSelf-review: done (0 findings, 0 fixed)`r`n$line`r`ntext`r`n") 'a CRLF body keeps its line endings'
    Write-Raw $body "Closes #1`r`nSelf-review: done (0 findings, 0 fixed)`r`ntext"
    $r = Invoke-Script @('-BodyFile', $body, '-Worktree', $repo)
    Check ((Read-Raw $body) -eq "Closes #1`r`nSelf-review: done (0 findings, 0 fixed)`r`n$line`r`ntext") 'CRLF, the line added after Self-review'

    # No Self-review line: appended. An empty body gets just the line.
    Write-Raw $body "Closes #1"
    $r = Invoke-Script @('-BodyFile', $body, '-Worktree', $repo)
    Check ((Read-Raw $body) -eq "Closes #1`n$line`n") 'without a Self-review line the line is appended'
    Write-Raw $body ''
    $r = Invoke-Script @('-BodyFile', $body, '-Worktree', $repo)
    Check ((Read-Raw $body) -eq "$line`n") 'an empty body gets only the line'

    # Refusals: nothing is edited.
    Write-Raw $body "Closes #1`n"
    Write-Raw (Join-Path $repo 'f1.txt') 'changed'
    $r = Invoke-Script @('-BodyFile', $body, '-Worktree', $repo)
    Check ($r.Code -eq 1 -and $r.Out -match 'uncommitted changes' -and (Read-Raw $body) -eq "Closes #1`n") "uncommitted tracked changes refuse (got $($r.Code), $($r.Out))"
    & $git @('checkout', '--', 'f1.txt')
    Write-Raw (Join-Path $repo 'untracked.txt') 'x'
    $r = Invoke-Script @('-BodyFile', $body, '-Worktree', $repo)
    Check ($r.Code -eq 0) 'an untracked file does not refuse'
    $r = Invoke-Script @('-Worktree', $repo)
    Check ($r.Code -eq 1 -and $r.Out -match '-Pr') 'no -Pr or -BodyFile refuses'
    $empty = Join-Path $dir 'empty'
    New-Item -ItemType Directory -Force $empty | Out-Null
    & git -C $empty init -q 2>&1 | Out-Null
    $r = Invoke-Script @('-BodyFile', $body, '-Worktree', $empty)
    Check ($r.Code -eq 1 -and $r.Out -match 'not a commit') "a worktree whose HEAD is not a commit refuses (got $($r.Code), $($r.Out))"

    # -Pr: the body is read with gh pr view and written with gh pr edit --body-file.
    $fake = Join-Path $dir 'gh.ps1'
    Set-Content -LiteralPath $fake -Encoding utf8 -Value @'
if ($args[0] -eq 'pr' -and $args[1] -eq 'view') { $env:FAKE_VIEW; exit 0 }
if ($args[0] -eq 'pr' -and $args[1] -eq 'edit') {
    $i = [array]::IndexOf($args, '--body-file')
    Copy-Item -LiteralPath $args[$i + 1] -Destination (Join-Path $env:FAKE_DIR 'edited.txt') -Force
    exit 0
}
exit 1
'@
    $env:REVIEWED_HEAD_GH = $fake
    $env:FAKE_DIR = $dir
    $env:FAKE_VIEW = (@{ body = "Closes #1`nSelf-review: done (0 findings, 0 fixed)`nReviewed head: $old`n" } | ConvertTo-Json -Compress)
    $r = Invoke-Script @('-Pr', '5', '-Worktree', $repo)
    Check ($r.Code -eq 0 -and (Read-Raw (Join-Path $dir 'edited.txt')) -eq "Closes #1`nSelf-review: done (0 findings, 0 fixed)`n$line`n") "-Pr edits the PR body with --body-file (got $($r.Code), $($r.Out))"
    # #2365: a body that starts with a BOM is written back without it, so the next run heals the PR.
    $env:FAKE_VIEW = (@{ body = "$([char]0xFEFF)Closes #1`nSelf-review: done (0 findings, 0 fixed)`n" } | ConvertTo-Json -Compress)
    $r = Invoke-Script @('-Pr', '5', '-Worktree', $repo)
    $edited = Read-Raw (Join-Path $dir 'edited.txt')
    Check ($r.Code -eq 0 -and $edited -eq "Closes #1`nSelf-review: done (0 findings, 0 fixed)`n$line`n" -and $edited[0] -ne [char]0xFEFF) "-Pr drops a leading BOM from the body it writes (got $($r.Code), $($r.Out))"
    $env:FAKE_VIEW = (@{ body = [string][char]0xFEFF } | ConvertTo-Json -Compress)
    $r = Invoke-Script @('-Pr', '5', '-Worktree', $repo)
    Check ($r.Code -eq 0 -and (Read-Raw (Join-Path $dir 'edited.txt')) -eq "$line`n") "a body of only a BOM gets just the line (got $($r.Code), $($r.Out))"
    $env:FAKE_VIEW = ''
    $r = Invoke-Script @('-Pr', '5', '-Worktree', $repo)
    Check ($r.Code -eq 2) "gh pr view failing is exit 2 (got $($r.Code))"
} finally {
    Remove-Item Env:REVIEWED_HEAD_GH, Env:FAKE_DIR, Env:FAKE_VIEW -ErrorAction SilentlyContinue
    Remove-Item -Recurse -Force $dir -ErrorAction SilentlyContinue
}
if ($failed -gt 0) { Write-Host "$failed check(s) failed"; exit 1 }
Write-Host 'ok'
exit 0
