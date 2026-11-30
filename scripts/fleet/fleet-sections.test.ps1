<#
.SYNOPSIS
Checks that each seat's "Read at start" list in .claude/agents/mailcrane-*.md names real sections of
docs/fleet.md (#1098), so a seat never skips a rule because a heading moved or was renamed.

- Every heading a role file names exists in fleet.md, exactly: "A" as a ## or ### heading, "A › B" as a ###
  heading B under the ## heading A.
- Every role file names "Rules for every seat" and AGENTS.md.
- "Rules for every seat" (with its ### parts) stays under 8 KB, so the part every seat reads stays small.
- Every link into fleet.md (fleet.md#anchor) in the repository's docs, agent files and scripts resolves.
#>
$failed = 0
function Check([bool] $Ok, [string] $What) { if (-not $Ok) { Write-Host "FAIL: $What" -ForegroundColor Red; $script:failed++ } }

$root = Split-Path (Split-Path $PSScriptRoot -Parent) -Parent
$fleetPath = Join-Path $root 'docs\fleet.md'
$fleet = [IO.File]::ReadAllText($fleetPath, [Text.Encoding]::UTF8) -replace "`r", ''
$budget = 8KB
$sep = [string][char]0x203A  # the › between a section and its part

# Headings, with the ## each ### sits under.
$h2 = New-Object System.Collections.Generic.List[string]
$h3 = New-Object System.Collections.Generic.List[string]
$current = ''
foreach ($line in $fleet -split "`n") {
    if ($line -match '^## (.+?)\s*$') { $current = $Matches[1]; $h2.Add($current) }
    elseif ($line -match '^### (.+?)\s*$') { $h3.Add("$current$sep$($Matches[1])") }
}
function Test-Heading([string] $Name) {
    if ($Name.Contains($sep)) {
        $parts = $Name -split [regex]::Escape($sep), 2
        return $h3.Contains("$($parts[0].Trim())$sep$($parts[1].Trim())")
    }
    return $h2.Contains($Name) -or @($h3 | Where-Object { ($_ -split [regex]::Escape($sep), 2)[1] -eq $Name }).Count -gt 0
}

$roles = @(Get-ChildItem -LiteralPath (Join-Path $root '.claude\agents') -Filter 'mailcrane-*.md')
Check ($roles.Count -ge 7) "the seven role files are found (got $($roles.Count))"
foreach ($r in $roles) {
    $text = [IO.File]::ReadAllText($r.FullName, [Text.Encoding]::UTF8) -replace "`r", ''
    $m = [regex]::Match($text, '\*\*Read at start\*\*[^\n]*')
    Check $m.Success "$($r.Name) has a **Read at start** line"
    if (-not $m.Success) { continue }
    $read = $m.Value
    $names = @([regex]::Matches(($read -replace '`AGENTS.md`.*$', ''), '"([^"]+)"') | ForEach-Object { $_.Groups[1].Value })
    Check ($names -contains 'Rules for every seat') "$($r.Name) reads 'Rules for every seat' at start"
    Check ($read -match '`AGENTS\.md`') "$($r.Name) reads AGENTS.md at start"
    foreach ($n in $names) { Check (Test-Heading $n) "$($r.Name): '$n' is a heading in docs/fleet.md" }
}

$rules = [regex]::Match($fleet, '(?ms)^## Rules for every seat\n.*?(?=^## )')
Check $rules.Success "fleet.md has '## Rules for every seat'"
$size = [Text.Encoding]::UTF8.GetByteCount($rules.Value)
Check ($size -le $budget) "'Rules for every seat' stays within $budget bytes (it's $size)"

# GitHub's anchor for a heading: lower case, punctuation dropped, spaces as hyphens.
$anchors = @($fleet -split "`n" | Where-Object { $_ -match '^#{1,6} ' } | ForEach-Object {
        (($_ -replace '^#+\s+', '').ToLowerInvariant() -replace '[^\p{L}\p{Nd} _-]', '' -replace ' ', '-')
    })
$sources = @(Get-ChildItem -LiteralPath (Join-Path $root 'docs'), (Join-Path $root '.claude'), (Join-Path $root 'scripts') -Recurse -File -Include *.md, *.ps1, *.sh, *.yml) +
    @(Get-Item -LiteralPath (Join-Path $root 'AGENTS.md'), (Join-Path $root 'CONTRIBUTING.md'), (Join-Path $root 'README.md') -ErrorAction SilentlyContinue)
foreach ($f in $sources) {
    if ($f.FullName -eq $PSCommandPath) { continue }
    $t = [IO.File]::ReadAllText($f.FullName, [Text.Encoding]::UTF8)
    foreach ($a in [regex]::Matches($t, 'fleet\.md#([a-z0-9_-]+)')) {
        $anchor = $a.Groups[1].Value
        Check ($anchors -contains $anchor) "$($f.Name): fleet.md#$anchor resolves"
    }
}

if ($failed -gt 0) { Write-Host "$failed check(s) failed"; exit 1 }
Write-Host 'all checks passed'
exit 0
