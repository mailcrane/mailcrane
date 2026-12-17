<#
.SYNOPSIS
Tests spec-refs.ps1 (#733) on a tiny git repository: a renamed function near the cited line is RENAMED? with
the new name, a line moved by 7 is MOVED with the new line, a deleted file is MISSING (exit 1), paths in plain
text and in code blocks are both found, URLs and #123 are not paths, and -Issue reads the fleet account's spec.

.EXAMPLE
scripts/fleet/spec-refs.test.ps1
Prints one line per check and exits 0, or 1 when any check failed.
#>
. (Join-Path $PSScriptRoot 'git-clean-env.ps1')
$null = Clear-GitEnv   # a hook's GIT_DIR and friends would send this test's git calls to the real repository (#2392)
$script = Join-Path $PSScriptRoot 'spec-refs.ps1'
$dir = Join-Path ([IO.Path]::GetTempPath()) "spec-refs-test-$PID"
New-Item -ItemType Directory -Force $dir | Out-Null
$failed = 0
function Check([bool] $ok, [string] $what, [string] $detail) {
    if ($ok) { Write-Output "ok   $what" } else { Write-Output "FAIL $what"; if ($detail) { Write-Output $detail }; $script:failed++ }
}
try {
    # The repository: core/a/pending_ops.rs has `fn waking_copy` on line 136 and `fn undo_hold` on line 27;
    # scripts/x.ps1 exists; core/gone.rs doesn't.
    $repo = Join-Path $dir 'repo'
    New-Item -ItemType Directory -Force (Join-Path $repo 'core/a'), (Join-Path $repo 'scripts') | Out-Null
    $src = 1..150 | ForEach-Object { "// line $_" }
    $src[135] = 'pub fn waking_copy() {}'
    $src[26] = 'fn undo_hold() {}'
    Set-Content -Encoding utf8 (Join-Path $repo 'core/a/pending_ops.rs') $src
    Set-Content -Encoding utf8 (Join-Path $repo 'scripts/x.ps1') 'param()'
    & git -C $repo init -q 2>$null
    & git -C $repo add -A 2>$null
    & git -C $repo -c user.name=t -c user.email=t@t commit -qm init 2>$null

    function Invoke-Refs([string] $Text, [string[]] $More = @()) {
        $f = Join-Path $dir 'spec.txt'
        Set-Content -Encoding utf8 -LiteralPath $f -Value $Text
        $out = (& powershell.exe -NoProfile -ExecutionPolicy Bypass -File $script -Path $f -Ref HEAD -Root $repo @More 2>&1 | ForEach-Object { "$_" }) -join "`n"
        [pscustomobject]@{ Code = $LASTEXITCODE; Out = $out }
    }

    $r = Invoke-Refs 'The old code: pending_ops.rs ~134 is_waking returned early.'
    Check ($r.Code -eq 0 -and $r.Out -match 'RENAMED\?.*waking_copy') 'a renamed function near the cited line is RENAMED? with the new name' $r.Out

    $r = Invoke-Refs 'See core/a/pending_ops.rs:20 undo_hold.'
    Check ($r.Code -eq 0 -and $r.Out -match 'OK\s+core/a/pending_ops.rs:20 undo_hold') 'a name within 30 lines of the cited line is OK' $r.Out

    $r = Invoke-Refs 'See core/a/pending_ops.rs:90 undo_hold.'
    Check ($r.Code -eq 0 -and $r.Out -match 'MOVED.*line 90 -> 27') 'a moved name is MOVED with its new line' $r.Out

    $r = Invoke-Refs 'The helper in core/gone.rs:5 is gone.'
    Check ($r.Code -eq 1 -and $r.Out -match 'MISSING\s+core/gone.rs:5') 'a deleted file is MISSING and exits 1' $r.Out

    $r = Invoke-Refs "Plain scripts/x.ps1 and a block:`n``````text`ncore/a/pending_ops.rs`n``````"
    Check ($r.Code -eq 0 -and $r.Out -match 'scripts/x.ps1' -and $r.Out -match 'core/a/pending_ops.rs') 'paths in plain text and in code blocks are both found' $r.Out

    $r = Invoke-Refs 'Closes #733, see https://github.com/mailcrane/mailcrane/blob/main/core/gone.rs and docs.rs.'
    Check ($r.Code -eq 0 -and $r.Out -match 'no references found') 'URLs and issue numbers are not paths' $r.Out

    $r = Invoke-Refs "Run ./scripts/x.ps1 and app/build.gradle.kts, then core/a/pending_ops.rs:20 returns early."
    Check ($r.Code -eq 1 -and $r.Out -match 'OK\s+scripts/x.ps1' -and $r.Out -match 'MISSING\s+app/build.gradle.kts\s' -and $r.Out -notmatch 'returns') 'a leading ./ is dropped, .kts is not cut to .kt and a prose word is no symbol' $r.Out

    # -Issue: only the fleet account's spec comment counts; one gh call to read the issue.
    $issue = Join-Path $dir 'issue.json'
    $json = @{ author = @{ login = 'someone' }; body = 'x'; comments = @(
            @{ author = @{ login = 'other' }; body = "<!-- mailcrane:spec -->`ncore/gone.rs" },
            @{ author = @{ login = 'fleet-account' }; body = "<!-- mailcrane:spec -->`nscripts/x.ps1" }) } | ConvertTo-Json -Depth 5
    Set-Content -Encoding utf8 $issue $json
    Set-Content -Encoding utf8 (Join-Path $dir 'gh.ps1') @'
if ($args[0] -eq 'api' -and $args[1] -eq 'user') { 'fleet-account'; exit 0 }
if ($args[0] -eq 'issue' -and $args[1] -eq 'view') { Get-Content -Raw $env:FAKE_ISSUE; exit 0 }
exit 1
'@
    $env:SPEC_REFS_GH = Join-Path $dir 'gh.ps1'
    $env:FAKE_ISSUE = $issue
    $out = (& powershell.exe -NoProfile -ExecutionPolicy Bypass -File $script -Issue 733 -Ref HEAD -Root $repo 2>&1 | ForEach-Object { "$_" }) -join "`n"
    Check ($LASTEXITCODE -eq 0 -and $out -match 'scripts/x.ps1' -and $out -notmatch 'gone') "-Issue reads the fleet account's spec and ignores another author's" $out
    Remove-Item Env:\SPEC_REFS_GH, Env:\FAKE_ISSUE -ErrorAction SilentlyContinue
} finally {
    Remove-Item -Recurse -Force $dir -ErrorAction SilentlyContinue
}
if ($failed) { exit 1 }
Write-Output 'ok'
