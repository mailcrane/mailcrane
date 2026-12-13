<#
.SYNOPSIS
Keeps ci.yml's list of fleet-test inputs honest (#1990): every repository path a scripts/fleet/*.test.ps1
reads outside scripts/fleet has to turn the `fleet` jobs on in the `changes` job's pick step, or a PR that
changes only that file skips the fleet tests and breaks the next fleet PR in the merge queue (#1988).

.DESCRIPTION
Scans the test sources for paths read through `Join-Path $PSScriptRoot '..\..\<path>'` and through a
repository-root variable (`$root`, `$repoRoot`: assigned from the repo's top folder) joined with a literal
path. For each, it asks the pick step's `case` the way the shell would (first matching pattern wins) whether
that path, or a file inside it for a folder, turns on `fleet_scripts`, `fleet_reads` or `workflows`.
Paths under scripts/fleet are the fleet job's own, fixtures included, and don't count.
.EXAMPLE
scripts/fleet/ci-fleet-paths.test.ps1
Prints "ok" and exits 0, or the failed checks and exits 1.
#>
$ErrorActionPreference = 'Stop'
$failed = 0
function Check([bool] $Ok, [string] $What) {
    if ($Ok) { return }
    Write-Host "FAIL: $What" -ForegroundColor Red
    $script:failed++
}

$yaml = [IO.File]::ReadAllText((Join-Path $PSScriptRoot '..\..\.github\workflows\ci.yml')) -replace "`r", ''

# The pick step's case: from `case "$f" in` to `esac`, as ordered (pattern list, action) pairs.
$m = [regex]::Match($yaml, '(?s)case "\$f" in\n(.*?)\n\s+esac')
Check $m.Success "ci.yml's pick step has a `case ""`$f"" in` block"
if (-not $m.Success) { exit 1 }
$rules = @()
foreach ($r in [regex]::Matches($m.Groups[1].Value, '(?ms)^\s+([^\s#)][^)\n]*)\)(.*?);;')) {
    $patterns = @($r.Groups[1].Value -split '\|' | ForEach-Object { $_.Trim() } | Where-Object { $_ -and $_ -ne '""' })
    $rules += [pscustomobject]@{ Patterns = $patterns; On = ($r.Groups[2].Value -match '\b(fleet_scripts|fleet_reads|workflows)=true') }
}
Check ($rules.Count -ge 10) "the pick step's case has its rules (got $($rules.Count))"

# Does the first rule matching this changed file turn fleet on?
function Test-TurnsFleetOn([string] $File) {
    foreach ($rule in $rules) {
        foreach ($p in $rule.Patterns) {
            if ($File -clike $p) { return $rule.On }
        }
    }
    return $false
}

# The paths each test reads: literals joined to the repo root.
$paths = @{}
$self = Split-Path $PSCommandPath -Leaf
$repoTop = Split-Path (Split-Path $PSScriptRoot -Parent) -Parent
foreach ($t in Get-ChildItem -LiteralPath $PSScriptRoot -Filter '*.test.ps1') {
    if ($t.Name -eq $self) { continue }
    $text = [IO.File]::ReadAllText($t.FullName)
    $found = @()
    foreach ($x in [regex]::Matches($text, "'\.\.[\\/]\.\.[\\/]([^']+)'")) { $found += $x.Groups[1].Value }
    # A variable holding the repository's top folder: one, two or three levels up from here, git's, or `..\..`.
    $roots = @([regex]::Matches($text, '(?m)^\$(\w+)\s*=.*(?:Split-Path \(Split-Path \$PSScriptRoot|rev-parse --show-toplevel|''\.\.[\\/]\.\.''\))') | ForEach-Object { $_.Groups[1].Value })
    foreach ($v in $roots) {
        foreach ($x in [regex]::Matches($text, "Join-Path \`$$v '([^']+)'")) { $found += $x.Groups[1].Value }
    }
    # `git ls-files '<path>'` lists a tracked folder, from anywhere in the tree.
    foreach ($x in [regex]::Matches($text, "ls-files '([^']+)'")) { $found += $x.Groups[1].Value }
    # A one-level `'..\<name>'` is scripts/<name>, when that is a real file (qa-shots uses `'..\outside'` as a bad input).
    foreach ($x in [regex]::Matches($text, "'\.\.[\\/]([^.'\\/][^']*)'")) {
        if (Test-Path -LiteralPath (Join-Path $PSScriptRoot "..\$($x.Groups[1].Value)")) { $found += "scripts/$($x.Groups[1].Value)" }
    }
    foreach ($f in $found) {
        $rel = ($f -replace '\\', '/').Trim('/')
        if ($rel -eq 'scripts/fleet' -or $rel.StartsWith('scripts/fleet/')) { continue }
        # Not in the repository: a fake the test makes (emu.test.ps1's `..\..\adb.cmd` under its scratch folder).
        if (-not (Test-Path -LiteralPath (Join-Path $repoTop $rel))) { continue }
        if (-not $paths.ContainsKey($rel)) { $paths[$rel] = @() }
        $paths[$rel] += $t.Name
    }
}
# Reads the scan can't see: a path joined from a variable (qa-batch.test.ps1 reads each flow file
# screens.json names, under android/maestro/flows, and checks its rules against android/app/src/main).
foreach ($rel in 'android/maestro/flows', 'android/app/src/main') {
    if (-not $paths.ContainsKey($rel)) { $paths[$rel] = @() }
    $paths[$rel] += 'qa-batch.test.ps1 (listed here by hand)'
}
Check ($paths.Count -ge 4) "the scan found the paths the fleet tests read (got $($paths.Count): $($paths.Keys -join ', '))"
foreach ($rel in ($paths.Keys | Sort-Object)) {
    # A folder (no extension) is read whole: a file inside it has to turn fleet on.
    $probe = if ((Split-Path $rel -Leaf).LastIndexOf('.') -gt 0) { $rel } else { "$rel/x.md" }
    Check (Test-TurnsFleetOn $probe) "ci.yml's pick step turns the fleet jobs on for $rel (read by $(($paths[$rel] | Select-Object -Unique) -join ', ')): add it to the case"
}

if ($failed -gt 0) { Write-Host "$failed check(s) failed" -ForegroundColor Red; exit 1 }
Write-Host 'ci-fleet-paths: ok'
exit 0
