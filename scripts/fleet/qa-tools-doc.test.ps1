<#
.SYNOPSIS
Checks that docs/qa-tools.md names every scripts/fleet/qa/*.ps1 helper and every qa-flow.ps1 step (#3052), so the
index QA reads cannot go stale when a helper is added, renamed or removed.
#>
$failed = 0
function Check([bool] $Ok, [string] $What) { if (-not $Ok) { Write-Host "FAIL: $What" -ForegroundColor Red; $script:failed++ } }

$root = Split-Path (Split-Path $PSScriptRoot -Parent) -Parent
$doc = [IO.File]::ReadAllText((Join-Path $root 'docs\qa-tools.md'), [Text.Encoding]::UTF8) -replace "`r", ''

$helpers = @(Get-ChildItem -LiteralPath (Join-Path $PSScriptRoot 'qa') -Filter '*.ps1' | Where-Object { $_.Name -notlike '*.test.ps1' })
Check ($helpers.Count -ge 1) "the qa helpers are found (got $($helpers.Count))"
foreach ($h in $helpers) { Check ($doc.Contains('`' + $h.Name + '`')) "docs/qa-tools.md names $($h.Name)" }

# The steps are the lines of qa-flow.ps1's header that start with two spaces and a step name.
$flow = [IO.File]::ReadAllText((Join-Path $PSScriptRoot 'qa-flow.ps1'), [Text.Encoding]::UTF8) -replace "`r", ''
$header = $flow.Substring(0, $flow.IndexOf('#>'))
$steps = @([regex]::Matches($header, '(?m)^  ([a-z][a-z-]+)(?= |$)') | ForEach-Object { $_.Groups[1].Value } | Sort-Object -Unique)
Check ($steps.Count -ge 1) "qa-flow's steps are found (got $($steps.Count))"
foreach ($s in $steps) { Check ($doc.Contains('`' + $s + '`')) "docs/qa-tools.md names the qa-flow step $s" }
foreach ($s in 'emu', 'qa-batch', 'qa-pass', 'qa-shots', 'wake-gate', 'record-goldens') {
    Check ($doc.Contains('`' + $s + '.ps1`')) "docs/qa-tools.md names $s.ps1"
}
# The other direction: a `name.ps1` in the doc must still exist, in qa/ or one level up.
foreach ($m in [regex]::Matches($doc, '`([a-z][a-z0-9-]*\.ps1)`')) {
    $n = $m.Groups[1].Value
    Check ((Test-Path -LiteralPath (Join-Path $PSScriptRoot "qa\$n")) -or (Test-Path -LiteralPath (Join-Path $PSScriptRoot $n))) "docs/qa-tools.md names $n, which does not exist"
}
Check ($doc.Contains('process death')) "kill-app is described as process death"

if ($failed) { Write-Host "$failed check(s) failed" -ForegroundColor Red; exit 1 }
Write-Host 'qa-tools-doc: ok'
