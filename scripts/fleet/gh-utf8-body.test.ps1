<#
.SYNOPSIS
Tests that a PR body with non-ASCII text survives a round trip through reviewed-head.ps1 -Pr (#2600): a fake native
`gh` (a .cmd that starts a child PowerShell) prints the body as UTF-8 bytes, as gh does, and writes the --body-file
it gets to a file; the test runs the script with the console code page at 437, as Windows PowerShell 5.1 has it, and
checks the body that reached `pr edit` is byte for byte the original plus the Reviewed head line.

.EXAMPLE
scripts/fleet/gh-utf8-body.test.ps1
Prints "ok" and exits 0, or the failed checks and exits 1.
#>
. (Join-Path $PSScriptRoot 'git-clean-env.ps1')
$null = Clear-GitEnv
$script = Join-Path $PSScriptRoot 'reviewed-head.ps1'
$dir = Join-Path ([IO.Path]::GetTempPath()) "gh-utf8-body-test-$PID"
New-Item -ItemType Directory -Force $dir | Out-Null
$failed = 0
function Check([bool] $Ok, [string] $What) {
    if (-not $Ok) { Write-Host "FAIL: $What" -ForegroundColor Red; $script:failed++ }
}
$utf8 = New-Object Text.UTF8Encoding $false
try {
    $repo = Join-Path $dir 'repo'
    New-Item -ItemType Directory -Force $repo | Out-Null
    & git -C $repo init -q 2>&1 | Out-Null
    [IO.File]::WriteAllText((Join-Path $repo 'f.txt'), 'x', $utf8)
    & git -C $repo add . 2>&1 | Out-Null
    & git -C $repo -c user.name=t -c user.email=t@example.org -c commit.gpgsign=false commit -q -m c1 2>&1 | Out-Null
    $sha = "$(& git -C $repo rev-parse HEAD)".Trim()

    # Non-ASCII built from code points, so this file stays ASCII.
    $special = "section $([char]0xA7), arrow $([char]0x2192), robot $([char]::ConvertFromUtf32(0x1F916))"
    $original = "Closes #1`nSelf-review: done (medium, 0 findings, 0 fixed)`n$special`n"
    $viewFile = Join-Path $dir 'view.json'
    [IO.File]::WriteAllText($viewFile, (@{ body = $original } | ConvertTo-Json -Compress), $utf8)

    # The fake gh is a real child process, so its stdout is bytes that PowerShell decodes with the console code page.
    $fakePs = Join-Path $dir 'fake-gh.ps1'
    [IO.File]::WriteAllText($fakePs, @'
if ($args[0] -eq 'pr' -and $args[1] -eq 'view') {
    $bytes = [IO.File]::ReadAllBytes($env:FAKE_VIEW_FILE)
    $o = [Console]::OpenStandardOutput(); $o.Write($bytes, 0, $bytes.Length); $o.Flush(); exit 0
}
if ($args[0] -eq 'pr' -and $args[1] -eq 'edit') {
    $i = [array]::IndexOf($args, '--body-file')
    Copy-Item -LiteralPath $args[$i + 1] -Destination (Join-Path $env:FAKE_DIR 'edited.txt') -Force
    exit 0
}
exit 1
'@, $utf8)
    $fakeCmd = Join-Path $dir 'gh.cmd'
    [IO.File]::WriteAllText($fakeCmd, "@powershell.exe -NoProfile -ExecutionPolicy Bypass -File `"$fakePs`" %*`r`n", [Text.Encoding]::ASCII)

    $runner = Join-Path $dir 'run.ps1'
    [IO.File]::WriteAllText($runner, "[Console]::OutputEncoding = [Text.Encoding]::GetEncoding(437)`n& '$script' -Pr 5 -Worktree '$repo'`nexit `$LASTEXITCODE`n", $utf8)
    $env:REVIEWED_HEAD_GH = $fakeCmd
    $env:FAKE_DIR = $dir
    $env:FAKE_VIEW_FILE = $viewFile
    $out = @(& powershell.exe -NoProfile -ExecutionPolicy Bypass -File $runner 2>&1 | ForEach-Object { "$_" }) -join "`n"
    Check ($LASTEXITCODE -eq 0) "reviewed-head -Pr exits 0 (got $LASTEXITCODE, $out)"
    $edited = Join-Path $dir 'edited.txt'
    Check (Test-Path $edited) 'gh pr edit was called with a body file'
    if (Test-Path $edited) {
        $bytes = [IO.File]::ReadAllBytes($edited)
        $text = $utf8.GetString($bytes)
        $expect = "Closes #1`nSelf-review: done (medium, 0 findings, 0 fixed)`nReviewed head: $sha`n$special`n"
        Check ($text -eq $expect) "the body sent to gh is UTF-8 and unchanged but for the line (got: $text)"
        Check (-not ($bytes.Length -ge 3 -and $bytes[0] -eq 0xEF -and $bytes[1] -eq 0xBB -and $bytes[2] -eq 0xBF)) 'the body file has no BOM'
    }
} finally {
    Remove-Item Env:REVIEWED_HEAD_GH, Env:FAKE_DIR, Env:FAKE_VIEW_FILE -ErrorAction SilentlyContinue
    Remove-Item -Recurse -Force $dir -ErrorAction SilentlyContinue
}
if ($failed -gt 0) { Write-Host "$failed check(s) failed"; exit 1 }
Write-Host 'ok'
exit 0
