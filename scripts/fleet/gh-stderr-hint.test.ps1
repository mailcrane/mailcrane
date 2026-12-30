<#
.SYNOPSIS
Tests that a gh stderr hint can't kill a fleet script under $ErrorActionPreference = 'Stop' (#2352).

.DESCRIPTION
gh 2.105 prints a `hint: ... gh event listen` block on stderr. Windows PowerShell 5.1 turns a native command's
stderr into an ErrorRecord, which is fatal under Stop. Runs pr-body-lint.ps1 -Pr and label-ready.ps1 against a
stub gh (a .cmd, so it is a real native program) that prints the hint and exits 0, then one that fails; then a
static sweep: no script with a script-level Stop calls gh bare (outside Invoke-GhCall, 2>$null, 2>$errFile or a
Continue window). Run it under powershell.exe (5.1): PowerShell 7 doesn't reproduce the bug.

.EXAMPLE
scripts/fleet/gh-stderr-hint.test.ps1
Prints "ok" and exits 0, or the failed checks and exits 1.
#>
$failed = 0
function Check([bool] $Ok, [string] $What) {
    if (-not $Ok) { Write-Host "FAIL: $What" -ForegroundColor Red; $script:failed++ }
}
$tmp = Join-Path ([IO.Path]::GetTempPath()) "gh-stderr-hint-$([guid]::NewGuid().ToString('N'))"
New-Item -ItemType Directory -Path $tmp | Out-Null
try {
    $body = "Closes #10`nOwner: helper`nSelf-review: done (medium, 5 findings, 4 fixed)`n" +
        "Self-check:`n- On an error or failed read: it refuses`n- On a double call or a race: n/a: a pure function`n- On stale or newer state: the head is re-read`n- Past a paging limit: n/a: one call`n- Docs rules touched: docs/fleet.md rule 117`n"
    $json = [ordered]@{ body = $body; closingIssuesReferences = @(); files = @(@{ path = 'scripts/x.ps1' }); author = @{ login = 'x' }; headRefOid = 'abc' } | ConvertTo-Json -Compress -Depth 5
    $jsonFile = Join-Path $tmp 'pr.json'
    [IO.File]::WriteAllText($jsonFile, $json, (New-Object Text.UTF8Encoding($false)))
    $issueFile = Join-Path $tmp 'issue.json'
    [IO.File]::WriteAllText($issueFile, '{"labels":[],"title":"t","comments":[]}', (New-Object Text.UTF8Encoding($false)))
    $stub = Join-Path $tmp 'gh.cmd'
    $cmd = @"
@echo off
if "%FAKE_FAIL%"=="1" (
  echo HTTP 404: Not Found 1>&2
  exit /b 1
)
if "%FAKE_FAIL%"=="issue" if "%2"=="view" if "%1"=="issue" (
  echo HTTP 404: Not Found 1>&2
  exit /b 1
)
echo hint: if you need to wait for something, use 1>&2
echo hint:   gh event listen 1>&2
echo hint: to avoid polling 1>&2
echo hint: see gh help 1>&2
if "%1"=="pr" type "$jsonFile"
if "%1"=="api" if "%2"=="user" echo fleet-account
if "%1"=="issue" if "%2"=="view" type "$issueFile"
exit /b 0
"@
    [IO.File]::WriteAllText($stub, $cmd, [Text.Encoding]::ASCII)

    function Run([string] $Script, [string[]] $ScriptArgs, [hashtable] $EnvVars) {
        $old = @{}
        foreach ($k in $EnvVars.Keys) { $old[$k] = [Environment]::GetEnvironmentVariable($k); [Environment]::SetEnvironmentVariable($k, $EnvVars[$k]) }
        try {
            $out = & powershell.exe -NoProfile -ExecutionPolicy Bypass -File (Join-Path $PSScriptRoot $Script) @ScriptArgs 2>&1 | ForEach-Object { "$_" }
            return [pscustomobject]@{ Code = $LASTEXITCODE; Out = ($out -join "`n") }
        } finally {
            foreach ($k in $EnvVars.Keys) { [Environment]::SetEnvironmentVariable($k, $old[$k]) }
        }
    }

    # The oracle: the same body through -BodyFile.
    $bodyFile = Join-Path $tmp 'body.md'
    [IO.File]::WriteAllText($bodyFile, $body, (New-Object Text.UTF8Encoding($false)))
    $ref = Run 'pr-body-lint.ps1' @('-BodyFile', $bodyFile) @{}
    Check ($ref.Code -eq 0) "oracle: the clean body lints clean through -BodyFile (got $($ref.Code): $($ref.Out))"

    $r = Run 'pr-body-lint.ps1' @('-Pr', '99') @{ PR_BODY_LINT_GH = $stub; FAKE_FAIL = '' }
    Check ($r.Code -eq 0) "pr-body-lint -Pr with a stderr hint exits 0 (got $($r.Code): $($r.Out))"
    Check ($r.Out -match 'pr-body-lint: ok') "pr-body-lint -Pr prints ok (got $($r.Out))"

    $r = Run 'pr-body-lint.ps1' @('-Pr', '99') @{ PR_BODY_LINT_GH = $stub; FAKE_FAIL = '1'; FLEET_GH_RETRY_SECONDS = '0' }
    Check ($r.Code -eq 2 -and $r.Out -match 'gh pr view 99 failed') "a failing gh pr view still exits 2 (got $($r.Code): $($r.Out))"

    # The issue lookup: the body closes #10, so gh issue view 10 runs.
    $r = Run 'pr-body-lint.ps1' @('-Pr', '99') @{ PR_BODY_LINT_GH = $stub; FAKE_FAIL = 'issue' }
    Check ($r.Code -eq 2 -and $r.Out -match 'gh issue view 10 failed') "a failing gh issue view exits 2 (got $($r.Code): $($r.Out))"

    $r = Run 'label-ready.ps1' @('99') @{ LABEL_READY_GH = $stub; FAKE_FAIL = '' }
    Check ($r.Code -eq 0 -and $r.Out -match 'is agent-ready' -and $r.Out -notmatch 'couldn') "label-ready with a stderr hint exits 0 (got $($r.Code): $($r.Out))"
    $r = Run 'label-ready.ps1' @('99') @{ LABEL_READY_GH = $stub; FAKE_FAIL = '1' }
    Check ($r.Code -eq 1 -and $r.Out -match "couldn't add agent-ready") "label-ready with a failing gh still exits 1 (got $($r.Code): $($r.Out))"
} finally {
    Remove-Item -LiteralPath $tmp -Recurse -Force -ErrorAction SilentlyContinue
}

# The sweep: a script with a script-level Stop must not call gh bare. A call is fine when it has 2>$null or
# 2>$errFile, is within 12 lines after a `$ErrorActionPreference = 'Continue'`, or is allow-listed.
$allow = @{
    'pr-body-lint.ps1' = @('gh api "repos/$Repo/compare/')  # sits in its own Continue window and needs gh's error text for 404/422
}
$bare = @()
$files = Get-ChildItem -LiteralPath $PSScriptRoot -Recurse -Filter '*.ps1' | Where-Object { $_.Name -notlike '*.test.ps1' }
foreach ($f in $files) {
    $lines = @(Get-Content -Encoding UTF8 -LiteralPath $f.FullName)
    if (-not ($lines | Where-Object { $_ -match "^\`$ErrorActionPreference\s*=\s*'Stop'" })) { continue }
    for ($i = 0; $i -lt $lines.Count; $i++) {
        $l = $lines[$i]
        if ($l -match '^\s*#') { continue }
        if ($l -notmatch '&\s*\$?gh\b') { continue }
        if ($l -match '2>\s*\$null|2>\s*\$errFile') { continue }
        $near = $lines[[Math]::Max(0, $i - 12)..$i] -join "`n"
        if ($near -match "ErrorActionPreference\s*=\s*'Continue'") { continue }
        $ok = $false
        foreach ($a in @($allow[$f.Name])) { if ($a -and $l.Contains($a)) { $ok = $true } }
        if (-not $ok) { $bare += "$($f.FullName.Substring($PSScriptRoot.Length + 1)):$($i + 1)" }
    }
}
Check ($bare.Count -eq 0) "bare gh call under script-level Stop: $($bare -join ', ')"

if ($failed -gt 0) { exit 1 }
Write-Output 'ok'
