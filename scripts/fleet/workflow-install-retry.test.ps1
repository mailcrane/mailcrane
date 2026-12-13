<#
.SYNOPSIS
Checks that every taiki-e/install-action step is retried once and authenticated (#2208).
.DESCRIPTION
Reads the workflows and the composite actions as text. Each use must be a first attempt (an id,
`continue-on-error: true`, GITHUB_TOKEN in env) directly followed by a retry: the same action pin and the
same `with:`, `if: steps.<id>.outcome == 'failure'`, and GITHUB_TOKEN. The retry has no continue-on-error,
so two failures still fail the job. A transient download or rate-limit failure then no longer fails a run.
.EXAMPLE
scripts/fleet/workflow-install-retry.test.ps1
Prints "ok" and exits 0, or the failed checks and exits 1.
#>
$ErrorActionPreference = 'Stop'
$failed = 0
function Check([bool] $Ok, [string] $What) {
    if ($Ok) { return }
    Write-Host "FAIL: $What" -ForegroundColor Red
    $script:failed++
}
$root = Join-Path $PSScriptRoot '..\..\.github'
$files = @(Get-ChildItem (Join-Path $root 'workflows') -Filter *.yml) +
    @(Get-ChildItem (Join-Path $root 'actions') -Recurse -Filter action.yml)
$token = 'GITHUB_TOKEN: ${{ github.token }}'

$total = 0
foreach ($f in $files) {
    $text = [IO.File]::ReadAllText($f.FullName) -replace "`r", ''
    $name = $f.FullName.Substring($f.FullName.IndexOf('.github'))
    # Step blocks, split on "- " items: a step starts at a line "<n spaces>- " and ends before the next
    # line that starts an item at the same indent or is dedented below it.
    $lines = $text -split "`n"
    $blocks = @()
    for ($i = 0; $i -lt $lines.Count; $i++) {
        if ($lines[$i] -notmatch '^(\s*)- (?:id|if|uses|name):') { continue }
        $ind = $Matches[1].Length
        $j = $i + 1
        while ($j -lt $lines.Count) {
            $l = $lines[$j]
            if ($l.Trim() -ne '' -and ($l.Length - $l.TrimStart().Length) -le $ind) { break }
            $j++
        }
        $body = ($lines[$i..($j - 1)] -join "`n")
        if ($body -match 'uses: taiki-e/install-action@') { $blocks += [pscustomobject]@{ Body = $body; Line = $i + 1; End = $j } }
    }
    if ($blocks.Count -eq 0) { continue }
    Check ($blocks.Count % 2 -eq 0) "$name has an even number of install-action steps (attempt + retry), got $($blocks.Count)"
    for ($k = 0; $k + 1 -lt $blocks.Count; $k += 2) {
        $a = $blocks[$k]; $b = $blocks[$k + 1]; $total++
        $at = "$name`:$($a.Line)"
        $id = [regex]::Match($a.Body, '(?m)^\s*(?:- )?id: ([A-Za-z0-9_-]+)\s*$')
        Check $id.Success "$at first attempt has an id"
        Check ($a.Body -match '(?m)^\s*continue-on-error: true\s*$') "$at first attempt has continue-on-error: true"
        Check ($a.Body -match [regex]::Escape($token)) "$at first attempt passes $token"
        Check ($a.Body -notmatch '(?m)^\s*(?:- )?if:') "$at first attempt has no if"
        Check ($b.Line -eq $a.End + 1 -or ($b.Line -gt $a.End + 1 -and @($lines[$a.End..($b.Line - 2)] | Where-Object { $_.Trim() -and $_.Trim() -notmatch '^#' }).Count -eq 0)) "$at retry follows the first attempt directly"
        if ($id.Success) {
            Check ($b.Body -match "(?m)^\s*(?:- )?if: steps\.$([regex]::Escape($id.Groups[1].Value))\.outcome == 'failure'\s*$") "$name`:$($b.Line) retry runs only if steps.$($id.Groups[1].Value).outcome == 'failure'"
        }
        Check ($b.Body -notmatch 'continue-on-error') "$name`:$($b.Line) retry has no continue-on-error, so a second failure fails the job"
        Check ($b.Body -match [regex]::Escape($token)) "$name`:$($b.Line) retry passes $token"
        # with: is the last key of each step, so it runs to the end of the block.
        $with = { param($s) $m = [regex]::Match($s, '(?s)\n\s*with:\n(.*)\z'); if ($m.Success) { $m.Groups[1].Value.Trim() } else { '' } }
        $pin = { param($s) [regex]::Match($s, 'uses: (taiki-e/install-action@[0-9a-f]{40})').Groups[1].Value }
        Check ((& $with $a.Body) -eq (& $with $b.Body) -and (& $with $a.Body) -ne '') "$at retry has the same with: as the first attempt"
        Check ((& $pin $a.Body) -ne '' -and (& $pin $a.Body) -eq (& $pin $b.Body)) "$at both attempts use the same full-SHA pin"
    }
}
Check ($total -ge 10) "found the install-action uses (got $total)"
if ($failed -gt 0) { Write-Host "$failed check(s) failed" -ForegroundColor Red; exit 1 }
Write-Host 'ok'
