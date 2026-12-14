<#
.SYNOPSIS
Moves the repository's labels to the taxonomy of #1079: milestones instead of the mN labels, feature
instead of enhancement, area:docs instead of documentation, the new descriptions, and the unused GitHub
default labels gone. A dry run by default; -Apply makes the writes.

.DESCRIPTION
Without -Apply it reads the repository (labels, milestones, issues and PRs, open and closed) and prints
every write it would make, one per line ("would: gh ..."), then the counts. It makes no write. With -Apply
the same lines read "do: gh ...", and each write goes through gh-call.ps1 (Invoke-GhCall -Write): at least
1 s apart, one retry on a 5xx, and a GitHub rate limit stops the run with exit 3 (rule 128). A run stopped
that way is resumable: the script is idempotent, and a second -Apply finds nothing to do and says so.

Order (it matters):
  1. Create milestone m7 if there is none (state=all: a closed one counts).
  2. Every issue or PR (open or closed) with an mN label gets milestone mN when it has none. If it has a
     different milestone, or two mN labels, it prints "CONFLICT #n ..." and nothing is changed: that mN
     label stays for the lead to settle.
  3. Rename enhancement to feature with `gh label edit --name`, which keeps every issue's label.
  4. Move the documentation issues to area:docs (created when missing), then delete documentation.
  5. Create blocked and no-fixture when absent; set the security and data-loss descriptions.
  6. Delete m0..m8, except a label some CONFLICT or a failed write names, and duplicate, invalid, wontfix
     and question, each only after a fresh count finds no issue or PR (open or closed) on it.

The dry run prints the live counts next to the ones #1079 recorded; a mismatch is a note, not a failure.
It reads only label names, milestone titles and numbers from GitHub, never an issue's text (rule 96).

Exit codes: 0 done (or planned), 1 a read or write failed, 3 GitHub's rate limit stopped the run.

The `gh` it runs can be swapped for a fake through $env:LABEL_MIGRATE_GH (a script path); the test
(label-migrate.test.ps1) dot-sources this file, which defines Invoke-LabelMigrate and runs nothing.

.EXAMPLE
scripts/fleet/label-migrate.ps1            # dry run: prints the planned writes and the counts
scripts/fleet/label-migrate.ps1 -Apply     # makes them (the lead runs this, once)
#>
[CmdletBinding(PositionalBinding = $false)]
param(
    [switch] $Apply,
    [string] $Repo = 'mailcrane/mailcrane'
)

. (Join-Path $PSScriptRoot 'gh-call.ps1')

# The counts #1079 recorded (--state all), to compare with the live ones. The spec of 13 Dec.
$LmExpected = [ordered]@{
    m0 = 16; m1 = 15; m2 = 10; m3 = 6; m4 = 34; m5 = 21; m6 = 7; m7 = 18; m8 = 0
    enhancement = 36; documentation = 3
}
$LmMilestoneLabels = @(0..8 | ForEach-Object { "m$_" })
$LmUnusedLabels = @("duplicate", "invalid", "wontfix", "question")
$LmDescriptions = [ordered]@{
    security = "Sign-in, credentials, TLS, encryption or the sanitiser. An area, not a vulnerability report."
    "data-loss" = "A bug that can lose mail or data. Reports count open ones as serious."
}
# Labels created when absent: name, colour, description (the colours the live labels have).
$LmNewLabels = @(
    @{ Name = "blocked"; Color = "B60205"; Description = "Waiting on something outside this item (see its comments)" }
    @{ Name = "no-fixture"; Color = "c5def5"; Description = "A protocol or MIME change that has no fixture on purpose (see the PR)" }
)
$LmAreaDocsColor = "BFD0FF"
$LmAreaDocsDescription = "Documentation"
# GitHub rejects a label description over 100 characters with HTTP 422 (#2242).
$LmMaxDescription = 100
# One issue or PR per line, compact JSON; the same shape from gh's --jq and from the test's fake.
$LmIssueJq = '.[] | {number, state, pull: (.pull_request != null), milestone: (.milestone.title), labels: [.labels[].name]} | tojson'

function Write-LmLine([string] $Text) {
    $script:LmLines.Add($Text)
    Write-Host $Text
}

# One write: printed, and with -Apply made through gh-call (paced). $null when it failed.
function Invoke-LmWrite([string] $Text, [string[]] $GhArgs) {
    $script:LmPlanned++
    if (-not $script:LmApply) { Write-LmLine "would: gh $Text"; return 'dry' }
    Write-LmLine "do: gh $Text"
    $out = Invoke-GhCall $script:LmGh $GhArgs -Write
    if ($null -eq $out) { Write-LmLine "FAILED: gh $Text"; $script:LmFailed++; return $null }
    return "$out"
}

# A read: gh's text; throws when gh failed, so a failed read is never taken for "none".
function Invoke-LmRead([string[]] $GhArgs) {
    $out = Invoke-GhCall $script:LmGh $GhArgs
    if ($null -eq $out) { throw "can't read: gh $($GhArgs -join ' ')" }
    return "$out"
}

# The issues and PRs (any state) that carry a label, as objects.
function Get-LmLabelled([string] $Label) {
    $enc = [uri]::EscapeDataString($Label)
    $text = Invoke-LmRead @('api', "repos/$($script:LmRepo)/issues?state=all&labels=$enc&per_page=100", '--paginate', '--jq', $LmIssueJq)
    $rows = @()
    foreach ($line in ($text -split "`n")) {
        if ($line.Trim()) { $rows += ($line | ConvertFrom-Json) }
    }
    return $rows
}

function Get-LmLabels {
    $text = Invoke-LmRead @('label', 'list', '--repo', $script:LmRepo, '--limit', '200', '--json', 'name,description,color')
    $map = @{}
    foreach ($l in (ConvertFrom-Json $text)) { $map["$($l.name)"] = $l }
    return $map
}

function Get-LmMilestones {
    $text = Invoke-LmRead @('api', "repos/$($script:LmRepo)/milestones?state=all&per_page=100")
    $map = @{}
    if ($text.Trim()) { foreach ($m in (ConvertFrom-Json $text)) { $map["$($m.title)"] = [int]$m.number } }
    return $map
}

# The descriptions this script would write that are over GitHub's limit, as "name (n characters)" lines.
function Get-LmLongDescriptions {
    $all = [ordered]@{}
    foreach ($name in $LmDescriptions.Keys) { $all[$name] = $LmDescriptions[$name] }
    foreach ($new in $LmNewLabels) { $all[$new.Name] = $new.Description }
    $all["area:docs"] = $LmAreaDocsDescription
    foreach ($name in $all.Keys) {
        $len = "$($all[$name])".Length
        if ($len -gt $LmMaxDescription) { "$name ($len characters)" }
    }
}

# Runs the migration. Returns @{ Planned; Failed; Conflicts (label names kept) }.
function Invoke-LabelMigrate([string] $Gh, [string] $Repo, [bool] $Apply) {
    $script:LmGh = $Gh; $script:LmRepo = $Repo; $script:LmApply = $Apply
    $script:LmPlanned = 0; $script:LmFailed = 0
    $script:LmLines = [System.Collections.Generic.List[string]]::new()
    $keep = @{}

    # Refuse before any gh call, dry run included: a description over the limit would fail with HTTP 422 midway.
    $long = @(Get-LmLongDescriptions)
    if ($long.Count -gt 0) { throw "REFUSED: label description over GitHub's limit of $LmMaxDescription characters: $($long -join ', '). Nothing was written." }

    Write-LmLine "label-migrate: $(if ($Apply) { 'APPLY' } else { 'dry run (no writes; -Apply makes them)' }) on $Repo"
    $labels = Get-LmLabels
    $milestones = Get-LmMilestones

    # Live counts, next to the recorded ones (a mismatch is a note).
    $byLabel = @{}
    foreach ($name in $LmExpected.Keys) {
        if (-not $labels.ContainsKey($name)) { continue }
        $byLabel[$name] = @(Get-LmLabelled $name)
        $n = $byLabel[$name].Count
        $want = $LmExpected[$name]
        Write-LmLine ("count {0}: {1}{2}" -f $name, $n, $(if ($n -ne $want) { " (NOTE: #1079 recorded $want)" } else { "" }))
    }

    # 1. Milestone m7.
    $m7Issues = $byLabel.ContainsKey("m7") -and $byLabel["m7"].Count -gt 0
    if (-not $milestones.ContainsKey("m7") -and ($m7Issues -or $labels.ContainsKey("m7"))) {
        $r = Invoke-LmWrite 'api -X POST repos/{repo}/milestones -f title=m7' @('api', '-X', 'POST', "repos/$Repo/milestones", '-f', 'title=m7')
        if ($null -eq $r) { throw "can't create milestone m7" }
        if ($Apply) {
            $made = $r | ConvertFrom-Json
            $milestones["m7"] = [int]$made.number
        } else {
            $milestones["m7"] = 0
        }
    }

    # 2. Milestones from the mN labels.
    $perItem = @{}
    foreach ($ml in $LmMilestoneLabels) {
        if (-not $byLabel.ContainsKey($ml)) { continue }
        foreach ($i in @($byLabel[$ml])) {
            if (-not $perItem.ContainsKey([int]$i.number)) { $perItem[[int]$i.number] = @{ Item = $i; Labels = @() } }
            $perItem[[int]$i.number].Labels += $ml
        }
    }
    foreach ($num in @($perItem.Keys | Sort-Object)) {
        $entry = $perItem[$num]; $i = $entry.Item; $mine = @($entry.Labels | Sort-Object -Unique)
        $has = if ($i.milestone) { "$($i.milestone)" } else { "none" }
        $kind = if ($i.pull) { "PR" } else { "issue" }
        if ($mine.Count -gt 1) {
            foreach ($l in $mine) { Write-LmLine "CONFLICT #$num label $l (also $(($mine | Where-Object { $_ -ne $l }) -join ', ')) milestone $has"; $keep[$l] = $true }
            continue
        }
        $l = $mine[0]
        if ($has -eq $l) { continue }
        if ($has -ne "none") { Write-LmLine "CONFLICT #$num label $l milestone $has"; $keep[$l] = $true; continue }
        if (-not $milestones.ContainsKey($l)) { Write-LmLine "CONFLICT #$num label $l milestone none (no milestone $l exists)"; $keep[$l] = $true; continue }
        $r = Invoke-LmWrite "api -X PATCH repos/{repo}/issues/$num -F milestone=$l ($kind)" @('api', '-X', 'PATCH', "repos/$Repo/issues/$num", '-F', "milestone=$($milestones[$l])")
        if ($null -eq $r) { $keep[$l] = $true }
    }

    # 3. enhancement -> feature, in place.
    if ($labels.ContainsKey("enhancement")) {
        if ($labels.ContainsKey("feature")) {
            Write-LmLine "NOTE: both enhancement and feature exist; the rename is skipped for the lead (and enhancement stays)."
        } else {
            [void](Invoke-LmWrite "label edit enhancement --name feature" @('label', 'edit', "enhancement", '--name', 'feature', '--repo', $Repo))
        }
    }

    # 4. documentation -> area:docs, then delete it.
    if ($labels.ContainsKey("documentation")) {
        $docsOk = $true
        if (-not $labels.ContainsKey("area:docs")) {
            $r = Invoke-LmWrite "label create area:docs --color $LmAreaDocsColor" @('label', 'create', 'area:docs', '--color', $LmAreaDocsColor, '--description', $LmAreaDocsDescription, '--repo', $Repo)
            if ($null -eq $r) { $docsOk = $false }
        }
        if ($docsOk) {
            foreach ($i in @($byLabel["documentation"])) {
                if (@($i.labels) -contains "area:docs") { continue }
                $r = Invoke-LmWrite "api -X POST repos/{repo}/issues/$($i.number)/labels -f labels[]=area:docs" @('api', '-X', 'POST', "repos/$Repo/issues/$($i.number)/labels", '-f', 'labels[]=area:docs')
                if ($null -eq $r) { $docsOk = $false }
            }
        }
        if ($docsOk) {
            [void](Invoke-LmWrite "label delete documentation --yes" @('label', 'delete', "documentation", '--yes', '--repo', $Repo))
        } else {
            Write-LmLine "NOTE: documentation kept: a write above failed."
        }
    }

    # 5. New labels and descriptions.
    foreach ($new in $LmNewLabels) {
        if ($labels.ContainsKey($new.Name)) { continue }
        [void](Invoke-LmWrite "label create $($new.Name) --color $($new.Color)" @('label', 'create', $new.Name, '--color', $new.Color, '--description', $new.Description, '--repo', $Repo))
    }
    foreach ($name in $LmDescriptions.Keys) {
        if (-not $labels.ContainsKey($name)) { continue }
        if ("$($labels[$name].description)" -eq $LmDescriptions[$name]) { continue }
        [void](Invoke-LmWrite "label edit $name --description `"$($LmDescriptions[$name])`"" @('label', 'edit', $name, '--description', $LmDescriptions[$name], '--repo', $Repo))
    }

    # 6. Delete what is no longer used.
    foreach ($ml in $LmMilestoneLabels) {
        if (-not $labels.ContainsKey($ml)) { continue }
        if ($keep.ContainsKey($ml)) { Write-LmLine "kept label ${ml}: a CONFLICT or a failed write names it"; continue }
        [void](Invoke-LmWrite "label delete $ml --yes" @('label', 'delete', $ml, '--yes', '--repo', $Repo))
    }
    foreach ($name in $LmUnusedLabels) {
        if (-not $labels.ContainsKey($name)) { continue }
        $used = @(Get-LmLabelled $name).Count
        if ($used -gt 0) { Write-LmLine "kept label ${name}: $used issue(s) or PR(s) still carry it"; continue }
        [void](Invoke-LmWrite "label delete $name --yes" @('label', 'delete', $name, '--yes', '--repo', $Repo))
    }

    $verb = if ($Apply) { 'made' } else { 'planned' }
    if ($script:LmPlanned -eq 0) {
        Write-LmLine "label-migrate: nothing to do: 0 writes (already migrated)."
    } else {
        Write-LmLine "label-migrate: $($script:LmPlanned) write(s) $verb, $($script:LmFailed) failed, $($keep.Count) label(s) kept for CONFLICTs; about $($script:LmPlanned) s of pacing (1 write a second, rule 128)."
    }
    return @{ Planned = $script:LmPlanned; Failed = $script:LmFailed; Kept = @($keep.Keys | Sort-Object) }
}

# Dot-sourced (by the test): the functions only.
if ($MyInvocation.InvocationName -eq '.') { return }

$gh = if ($env:LABEL_MIGRATE_GH) { $env:LABEL_MIGRATE_GH } else { 'gh' }
try {
    $result = Invoke-LabelMigrate $gh $Repo ([bool] $Apply)
} catch {
    Write-Host "label-migrate: error: $($_.Exception.Message)"
    exit 1
}
if ($result.Failed -gt 0) { exit 1 }
exit 0
