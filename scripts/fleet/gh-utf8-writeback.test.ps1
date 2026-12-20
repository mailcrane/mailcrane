<#
.SYNOPSIS
Tests that scripts which write text read from gh back to GitHub keep non-ASCII text intact on Windows PowerShell 5.1 (#2603).
close-merged.ps1 reads an issue body, ticks a checklist box and PATCHes the body back. Here the fake `gh` is a real native
program (compiled on the fly), so its stdout is bytes that PowerShell decodes with the console code page, which the test sets
to 437. The body that reaches the PATCH must be the original with only the box ticked.

.EXAMPLE
scripts/fleet/gh-utf8-writeback.test.ps1
Prints "ok" and exits 0, or the failed checks and exits 1.
#>
$script = Join-Path $PSScriptRoot 'close-merged.ps1'
$dir = Join-Path ([IO.Path]::GetTempPath()) "gh-utf8-writeback-test-$PID"
New-Item -ItemType Directory -Force $dir | Out-Null
$failed = 0
function Check([bool] $Ok, [string] $What) {
    if (-not $Ok) { Write-Host "FAIL: $What" -ForegroundColor Red; $script:failed++ }
}
$utf8 = New-Object Text.UTF8Encoding $false
try {
    $exe = Join-Path $dir 'gh.exe'
    Add-Type -OutputAssembly $exe -OutputType ConsoleApplication -TypeDefinition @'
using System;
using System.IO;
public static class FakeGh {
    static int Main(string[] a) {
        string d = Environment.GetEnvironmentVariable("FAKE_DIR");
        string all = string.Join(" ", a);
        if (a.Length >= 2 && a[0] == "api" && a[1].EndsWith("/pulls") && a[1].Contains("/commits/")) { Out(Path.Combine(d, "pulls.json")); return 0; }
        if (a.Length >= 3 && a[0] == "api" && a[1] == "--paginate") { return 0; }
        if (a.Length == 2 && a[0] == "api" && a[1].Contains("/issues/")) { Out(Path.Combine(d, "issue.json")); return 0; }
        if (all.Contains("PATCH")) {
            string last = a[a.Length - 1];
            File.WriteAllBytes(Path.Combine(d, "patched.txt"), new System.Text.UTF8Encoding(false).GetBytes(last));
            return 0;
        }
        if (a.Length >= 2 && a[0] == "issue" && a[1] == "comment") { return 0; }
        return 1;
    }
    static void Out(string f) {
        byte[] b = File.ReadAllBytes(f);
        Stream o = Console.OpenStandardOutput(); o.Write(b, 0, b.Length); o.Flush();
    }
}
'@
    $special = "$([char]0xA7) $([char]0x2192) $([char]::ConvertFromUtf32(0x1F916))"
    $issueBody = "Plan $special`n- [ ] first`n- [ ] second"
    [IO.File]::WriteAllText((Join-Path $dir 'issue.json'), (@{ body = $issueBody } | ConvertTo-Json -Compress), $utf8)
    [IO.File]::WriteAllText((Join-Path $dir 'pulls.json'), (ConvertTo-Json -InputObject @(@{ number = 12; merged_at = '2026-11-29T10:00:00Z'; user = @{ login = 'fleet-account' }
                body = "Part of #71, items 1" }) -Depth 4), $utf8)
    $runner = Join-Path $dir 'run.ps1'
    [IO.File]::WriteAllText($runner, "[Console]::OutputEncoding = [Text.Encoding]::GetEncoding(437)`n& '$script' -Sha eeeeeee`nexit `$LASTEXITCODE`n", $utf8)
    $env:CLOSE_MERGED_GH = $exe
    $env:CLOSE_ISSUE_GH = $exe
    $env:CLOSE_ISSUE_FLEET_ACCOUNT = 'fleet-account'
    $env:FAKE_DIR = $dir
    $out = @(& powershell.exe -NoProfile -ExecutionPolicy Bypass -File $runner 2>&1 | ForEach-Object { "$_" }) -join "`n"
    $code = $LASTEXITCODE
    $patched = Join-Path $dir 'patched.txt'
    Check ($code -eq 0) "close-merged exits 0 (got $code):`n$out"
    Check (Test-Path $patched) "the box was ticked with a PATCH:`n$out"
    if (Test-Path $patched) {
        $text = $utf8.GetString([IO.File]::ReadAllBytes($patched))
        Check ($text -eq "body=Plan $special`n- [x] first`n- [ ] second") "the PATCHed body keeps its non-ASCII text (got: $text)"
    }
} finally {
    Remove-Item Env:CLOSE_MERGED_GH, Env:CLOSE_ISSUE_GH, Env:CLOSE_ISSUE_FLEET_ACCOUNT, Env:FAKE_DIR -ErrorAction SilentlyContinue
    Remove-Item -Recurse -Force $dir -ErrorAction SilentlyContinue
}
if ($failed -gt 0) { Write-Host "$failed check(s) failed"; exit 1 }
Write-Host 'ok'
exit 0
