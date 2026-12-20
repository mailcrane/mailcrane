<#
.SYNOPSIS
Tests that review-comment-prefix.ps1 and prepush-clippy.ps1 read gh's UTF-8 text correctly on Windows PowerShell 5.1 (#2605).
The fake `gh` is a real native program (compiled on the fly), so its stdout is bytes that PowerShell decodes with the console
code page, which the test sets to 437. review-comment-prefix writes a review comment's text back with a prefix: the PATCHed
body must be the prefix plus the original bytes. prepush-clippy reads a PR's comments to find its marker: a comment with
non-ASCII text around the marker must still count as recording the skip, and the comment it posts is the marker, byte for byte.

.EXAMPLE
scripts/fleet/gh-utf8-direct.test.ps1
Prints "ok" and exits 0, or the failed checks and exits 1.
#>
. (Join-Path $PSScriptRoot 'git-clean-env.ps1')
$null = Clear-GitEnv   # a hook's GIT_DIR and friends would send this test's git calls to the real repository (#2392)
$prefixScript = Join-Path $PSScriptRoot 'review-comment-prefix.ps1'
$clippyScript = Join-Path $PSScriptRoot 'prepush-clippy.ps1'
$dir = Join-Path ([IO.Path]::GetTempPath()) "gh-utf8-direct-test-$PID"
New-Item -ItemType Directory -Force $dir | Out-Null
$failed = 0
function Check([bool] $Ok, [string] $What) {
    if (-not $Ok) { Write-Host "FAIL: $What" -ForegroundColor Red; $script:failed++ }
}
$utf8 = New-Object Text.UTF8Encoding $false
$oldLoc = Get-Location
try {
    $exe = Join-Path $dir 'gh.exe'
    Add-Type -OutputAssembly $exe -OutputType ConsoleApplication -TypeDefinition @'
using System;
using System.IO;
public static class FakeGh {
    static int Main(string[] a) {
        string d = Environment.GetEnvironmentVariable("FAKE_DIR");
        string all = string.Join(" ", a);
        if (a.Length == 4 && a[0] == "api" && a[1] == "user") { Raw(System.Text.Encoding.ASCII.GetBytes("fleet-account\n")); return 0; }
        if (a.Length >= 2 && a[0] == "api" && a[1] == "--paginate" && all.Contains("/pulls/")) { Out(Path.Combine(d, "review.jsonl")); return 0; }
        if (a.Length >= 2 && a[0] == "api" && a[1] == "--paginate") { Out(Path.Combine(d, "comments.txt")); return 0; }
        if (all.Contains("PATCH")) {
            string last = a[a.Length - 1];
            File.Copy(last.Substring(last.IndexOf("@") + 1), Path.Combine(d, "patched.txt"), true);
            return 0;
        }
        if (a.Length >= 2 && a[0] == "pr" && a[1] == "list") { Raw(System.Text.Encoding.ASCII.GetBytes("42\n")); return 0; }
        if (a.Length >= 2 && a[0] == "pr" && a[1] == "comment") {
            int i = Array.IndexOf(a, "--body-file");
            File.Copy(a[i + 1], Path.Combine(d, "posted.txt"), true);
            return 0;
        }
        return 1;
    }
    static void Out(string f) { Raw(File.ReadAllBytes(f)); }
    static void Raw(byte[] b) { Stream o = Console.OpenStandardOutput(); o.Write(b, 0, b.Length); o.Flush(); }
}
'@
    $special = "$([char]0xE9) $([char]0x2014) $([char]::ConvertFromUtf32(0x1F916))"
    $env:FAKE_DIR = $dir
    $env:REVIEW_PREFIX_GH = $exe
    $env:PREPUSH_GH = $exe
    function Invoke-Cp437([string] $Command) {
        $runner = Join-Path $dir 'run.ps1'
        [IO.File]::WriteAllText($runner, "[Console]::OutputEncoding = [Text.Encoding]::GetEncoding(437)`n$Command`nexit `$LASTEXITCODE`n", $utf8)
        $out = @(& powershell.exe -NoProfile -ExecutionPolicy Bypass -File $runner 2>&1 | ForEach-Object { "$_" }) -join "`n"
        [pscustomobject]@{ Code = $LASTEXITCODE; Out = $out }
    }

    # review-comment-prefix: the comment's text goes back with the prefix in front, unchanged.
    $line = ConvertTo-Json -Compress -InputObject ([ordered]@{ id = 501; body = "Fix $special here"; created_at = '2026-12-01T10:00:00Z'; pull_request_review_id = 9; login = 'fleet-account' })
    [IO.File]::WriteAllText((Join-Path $dir 'review.jsonl'), "$line`n", $utf8)
    $r = Invoke-Cp437 "& '$prefixScript' -Pr 7 -ReviewId 9"
    $patched = Join-Path $dir 'patched.txt'
    Check ($r.Code -eq 0) "review-comment-prefix exits 0 (got $($r.Code)):`n$($r.Out)"
    Check (Test-Path $patched) "the comment was PATCHed:`n$($r.Out)"
    if (Test-Path $patched) {
        $text = $utf8.GetString([IO.File]::ReadAllBytes($patched))
        Check ($text -ceq "**mailbot.review:** Fix $special here") "the PATCHed body keeps its non-ASCII text (got: $text)"
    }

    # prepush-clippy: a throwaway repository on a branch, a fake heavy.ps1 that reports a busy slot (exit 3), skip allowed.
    $fakeHeavy = Join-Path $dir 'heavy.ps1'
    [IO.File]::WriteAllText($fakeHeavy, "exit 3`n", $utf8)
    $env:MAILCRANE_PREPUSH_HEAVY = $fakeHeavy
    $env:MAILCRANE_PREPUSH_SKIP_CLIPPY = '1'
    $repo = Join-Path $dir 'repo'
    New-Item -ItemType Directory -Force $repo | Out-Null
    Set-Location $repo
    git init -q . 2>&1 | Out-Null
    git checkout -q -b 2605-x 2>&1 | Out-Null
    [IO.File]::WriteAllText((Join-Path $repo 'README.md'), 'x', $utf8)
    git add README.md 2>&1 | Out-Null
    git -c user.name=t -c user.email=t@example.invalid commit -q -m init 2>&1 | Out-Null
    $sha = (git rev-parse HEAD).Trim()
    $marker = "<!-- prepush:clippy-skipped $sha -->"
    $posted = Join-Path $dir 'posted.txt'
    # The marker is already there, among non-ASCII text: nothing is posted.
    [IO.File]::WriteAllText((Join-Path $dir 'comments.txt'), "Review $special`n$marker`nthanks $special`n", $utf8)
    $r = Invoke-Cp437 "& '$clippyScript' -Files core/Cargo.lock"
    Check ($r.Code -eq 0 -and $r.Out -match 'already records the skip') "an existing marker among non-ASCII text is found (got $($r.Code)):`n$($r.Out)"
    Check (-not (Test-Path $posted)) 'nothing is posted when the marker is there'
    # No marker yet: the comment posted is the marker text, byte for byte.
    [IO.File]::WriteAllText((Join-Path $dir 'comments.txt'), "Review $special`n", $utf8)
    $r = Invoke-Cp437 "& '$clippyScript' -Files core/Cargo.lock"
    Check ($r.Code -eq 0 -and (Test-Path $posted)) "the skip comment is posted (got $($r.Code)):`n$($r.Out)"
    if (Test-Path $posted) {
        $text = $utf8.GetString([IO.File]::ReadAllBytes($posted))
        $want = "$marker`nclippy skipped by prepush at $($sha.Substring(0, 7)) (heavy slot busy); CI's lint job must be green before review clears"
        Check ($text -ceq $want) "the posted comment is the marker text (got: $text)"
    }
} finally {
    Set-Location $oldLoc
    Remove-Item Env:REVIEW_PREFIX_GH, Env:PREPUSH_GH, Env:FAKE_DIR, Env:MAILCRANE_PREPUSH_HEAVY, Env:MAILCRANE_PREPUSH_SKIP_CLIPPY -ErrorAction SilentlyContinue
    Remove-Item -Recurse -Force $dir -ErrorAction SilentlyContinue
}
if ($failed -gt 0) { Write-Host "$failed check(s) failed"; exit 1 }
Write-Host 'ok'
exit 0
