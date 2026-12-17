<#
.SYNOPSIS
Tests git-clean-env.ps1 (#2392): no fleet test can write to a repository other than its own temp one, whatever
GIT_* variables the process that started it holds.

.DESCRIPTION
1. Clear-GitEnv removes every name `git rev-parse --local-env-vars` prints (asked of git here too) and every
   GIT_CONFIG_* name, whatever the case, returns what it removed, and keeps GIT_AUTHOR_DATE, GIT_COMMITTER_DATE and
   GIT_CEILING_DIRECTORIES; Restore-GitEnv puts them back.
2. Regression: a scratch repository is recorded byte for byte (every file under it, with its hash), GIT_DIR,
   GIT_INDEX_FILE and GIT_WORK_TREE are pointed at it (GIT_DIR absolute, and relative from inside it), and the git-running
   fleet tests prepush.test.ps1, merge-check.test.ps1 and reviewed-head.test.ps1 run as child processes. The
   scratch repository must be identical afterwards: no core.bare, no new commit, no overwritten file.
3. A fleet test that runs `git init` without dot-sourcing git-clean-env.ps1 fails here, so tomorrow's test is held to it.
The test restores every variable it changes.

.EXAMPLE
scripts/fleet/git-clean-env.test.ps1
Prints "ok" and exits 0, or the failed checks and exits 1.
#>
$ErrorActionPreference = 'Continue'   # git writes warnings to stderr
. (Join-Path $PSScriptRoot 'git-clean-env.ps1')
$startEnv = Clear-GitEnv   # this test's own git calls are for its scratch repository only
$failed = 0
function Check([bool] $Ok, [string] $What) {
    if (-not $Ok) { Write-Host "FAIL: $What" -ForegroundColor Red; $script:failed++ }
}
$root = Join-Path ([IO.Path]::GetTempPath()) "git-clean-env-test-$PID"
$touched = @('GIT_AUTHOR_DATE', 'GIT_COMMITTER_DATE', 'GIT_CEILING_DIRECTORIES', 'GIT_CONFIG_KEY_0', 'GIT_CONFIG_GLOBAL', 'git_object_directory')
$saved = @{}
foreach ($n in $touched) { $saved[$n] = [Environment]::GetEnvironmentVariable($n) }
try {
    # 1. The helper.
    $names = @(& git rev-parse --local-env-vars | Where-Object { $_ -match '^GIT_' })
    Check ($names -contains 'GIT_DIR' -and $names -contains 'GIT_INDEX_FILE' -and $names -contains 'GIT_WORK_TREE') "git lists GIT_DIR, GIT_INDEX_FILE and GIT_WORK_TREE as local (got: $($names -join ' '))"
    foreach ($n in $names) { [Environment]::SetEnvironmentVariable($n, 'poison') }
    [Environment]::SetEnvironmentVariable('git_object_directory', 'poison-lower')   # the same variable on Windows, in other case
    [Environment]::SetEnvironmentVariable('GIT_CONFIG_KEY_0', 'poison')
    [Environment]::SetEnvironmentVariable('GIT_CONFIG_GLOBAL', 'keep-me')
    [Environment]::SetEnvironmentVariable('GIT_AUTHOR_DATE', '2020-01-01T00:00:00Z')
    [Environment]::SetEnvironmentVariable('GIT_COMMITTER_DATE', '2020-01-01T00:00:00Z')
    [Environment]::SetEnvironmentVariable('GIT_CEILING_DIRECTORIES', 'C:\')
    $removed = Clear-GitEnv
    $left = @($names | Where-Object { $null -ne [Environment]::GetEnvironmentVariable($_) })
    Check ($left.Count -eq 0) "every local-env variable git names is cleared (left: $($left -join ' '))"
    Check ($null -eq [Environment]::GetEnvironmentVariable('GIT_CONFIG_KEY_0')) 'GIT_CONFIG_KEY_n is cleared'
    Check ([Environment]::GetEnvironmentVariable('GIT_CONFIG_GLOBAL') -ceq 'keep-me') 'GIT_CONFIG_GLOBAL stays'
    Check ($removed.Count -ge $names.Count -and $removed.ContainsKey('GIT_DIR') -and $removed['GIT_DIR'] -ceq 'poison') "it returns what it removed (got $($removed.Count) names)"
    Check ([Environment]::GetEnvironmentVariable('GIT_AUTHOR_DATE') -and [Environment]::GetEnvironmentVariable('GIT_COMMITTER_DATE') -and [Environment]::GetEnvironmentVariable('GIT_CEILING_DIRECTORIES')) 'the dates and GIT_CEILING_DIRECTORIES stay'
    Restore-GitEnv $removed
    Check ([Environment]::GetEnvironmentVariable('GIT_DIR') -ceq 'poison') 'Restore-GitEnv puts the values back'
    $null = Clear-GitEnv   # twice in one session is fine
    foreach ($n in $names) { [Environment]::SetEnvironmentVariable($n, $null) }

    # 2. The regression.
    $scratch = Join-Path $root 'scratch'
    New-Item -ItemType Directory -Force -Path $scratch | Out-Null
    & git -C $scratch init -q -b main 2>&1 | Out-Null
    [IO.File]::WriteAllText((Join-Path $scratch 'README.md'), "scratch`n")
    & git -C $scratch add README.md 2>&1 | Out-Null
    & git -C $scratch -c user.name=t -c user.email=t@example.invalid commit -q -m scratch 2>&1 | Out-Null
    function Get-Snapshot {
        $prefix = (Resolve-Path -LiteralPath $scratch).Path.TrimEnd('\') + '\'
        (Get-ChildItem -LiteralPath $scratch -Recurse -Force -File | Sort-Object FullName | ForEach-Object {
            "$($_.FullName.Substring($prefix.Length)) $((Get-FileHash -LiteralPath $_.FullName -Algorithm SHA256).Hash)"
        }) -join "`n"
    }
    $before = Get-Snapshot
    Check ($before -match 'README\.md' -and $before -match '\.git\\config' -and $before -match '\.git\\HEAD') 'the scratch snapshot covers the work file, config and HEAD'
    $gitDir = Join-Path $scratch '.git'
    $runs = @(
        @{ Test = 'prepush.test.ps1'; Dir = 'absolute'; GitDir = $gitDir },
        @{ Test = 'prepush.test.ps1'; Dir = 'relative'; GitDir = '.git' },
        @{ Test = 'merge-check.test.ps1'; Dir = 'absolute'; GitDir = $gitDir },
        @{ Test = 'reviewed-head.test.ps1'; Dir = 'absolute'; GitDir = $gitDir })
    foreach ($run in $runs) {
        $env:GIT_DIR = $run.GitDir
        $env:GIT_INDEX_FILE = if ($run.Dir -eq 'relative') { '.git/index' } else { Join-Path $gitDir 'index' }
        $env:GIT_WORK_TREE = if ($run.Dir -eq 'relative') { '.' } else { $scratch }
        # The hook case: GIT_DIR wins over the folder. Absolute runs start outside any repository, so a leak can't hide
        # behind folder discovery; the relative one must start inside the scratch repository to mean anything.
        Push-Location $(if ($run.Dir -eq 'relative') { $scratch } else { [IO.Path]::GetTempPath() })
        try {

            $out = & powershell -NoProfile -ExecutionPolicy Bypass -File (Join-Path $PSScriptRoot $run.Test) 2>&1 | ForEach-Object { "$_" }
            $code = $LASTEXITCODE

        } finally {
            Pop-Location
            Remove-Item Env:GIT_DIR, Env:GIT_INDEX_FILE, Env:GIT_WORK_TREE -ErrorAction SilentlyContinue
        }
        Check ($code -eq 0) "$($run.Test) passes with a $($run.Dir) GIT_DIR set (exit $code):`n$($out -join "`n")"
        Check ((Get-Snapshot) -ceq $before) "$($run.Test) with a $($run.Dir) GIT_DIR left the scratch repository byte-identical"
        Check ((& git -C $scratch config --get core.bare) -ne 'true') "$($run.Test) did not set core.bare"
    }

    # 3. A fleet test that runs git init must clear the environment.
    $exempt = @()   # file names allowed to run git init without the helper; none today
    $initRun = '(?im)(\bgit\b|\bG\b|Invoke-Git)[^\r\n]{0,60}[ ,''"]init(?![-\w])'
    foreach ($f in Get-ChildItem -LiteralPath $PSScriptRoot -File -Filter '*.test.ps1') {
        $text = [IO.File]::ReadAllText($f.FullName)
        if ($text -notmatch $initRun) { continue }
        Check ($exempt -contains $f.Name -or $text -match "(?m)^\. \(Join-Path \`$PSScriptRoot 'git-clean-env\.ps1'\)\s*\r?\n\`$(null|\w+) = Clear-GitEnv") "$($f.Name) runs git init, so it must dot-source git-clean-env.ps1 and call Clear-GitEnv before its first git call (#2392)"
    }
} finally {
    foreach ($n in $touched) { [Environment]::SetEnvironmentVariable($n, $saved[$n]) }
    Restore-GitEnv $startEnv
    Remove-Item -Recurse -Force -LiteralPath $root -ErrorAction SilentlyContinue
}
if ($failed -gt 0) { Write-Host "$failed check(s) failed" -ForegroundColor Red; exit 1 }
Write-Host 'ok'
exit 0
