<#
.SYNOPSIS
Checks that an issue's spec has every heading it needs (#732). Read-only.

.DESCRIPTION
The spec is the latest comment that starts with `**mailbot.spec:**` (or `**mailbot.spec: spec`, or holds the
`<!-- mailcrane:spec -->` marker, as pr-sweep.ps1 and label-ready.ps1 accept) and was written by the fleet's own
account (rule 96: the author decides, the text alone never does; anyone can type that prefix on a public
issue). A comment by anyone else is ignored. With no such comment, the issue's own body counts when the
fleet account wrote it and it starts the same way. If there's no spec, that's the answer.

The headings come from docs/spec-template.md. Always needed: Goal, Files, Acceptance criteria, Tricky
inputs, "Who can forge or replay this input", Test oracle, Test steps, Emulator. Also:
- label `bug`: "Same root cause elsewhere"
- label `area:ci`: "Which fields does this automation trust"
- label `area:android`: "QA recipe"
A heading matches when a line outside a code fence, after leading #, bold marks, underscores and spaces
are dropped, is the heading, or the heading then a colon, comma, bracket, question mark or full stop,
ignoring case. A line that only starts with the same word ("Files that must not change") is prose.

It only checks shape. The lead still reads the spec.

.PARAMETER Issue
The issue number.

.PARAMETER Repo
owner/name. Default mailcrane/mailcrane.

.EXAMPLE
scripts/fleet/spec-lint.ps1 -Issue 732
Prints "spec-lint: #732: ok" and exits 0, or names the missing headings and exits 1. Exit 1 also when no
spec by the fleet account is found; exit 2 when GitHub can't be read.

.NOTES
For the tests: SPEC_LINT_GH swaps gh for a fake script.
#>
param(
    [Parameter(Mandatory)] [int] $Issue,
    [string] $Repo = 'mailcrane/mailcrane'
)
# Not 'Stop': in Windows PowerShell that turns any stderr line from gh into a terminating error.
# Exit codes are checked instead.
$gh = if ($env:SPEC_LINT_GH) { $env:SPEC_LINT_GH } else { 'gh' }

function Exit-Unreadable([string] $Why) {
    Write-Output "spec-lint: #${Issue}: can't read GitHub: $Why"
    exit 2
}

$meOut = & $gh api user --jq '.login' 2>$null
if ($LASTEXITCODE -ne 0 -or -not "$meOut".Trim()) { Exit-Unreadable 'no fleet account (gh api user failed)' }
$me = "$meOut".Trim()

$raw = & $gh issue view $Issue --repo $Repo --json 'labels,comments,body,author' 2>$null
if ($LASTEXITCODE -ne 0 -or -not "$raw".Trim()) { Exit-Unreadable "gh issue view $Issue failed" }
try { $data = ("$($raw -join "`n")" | ConvertFrom-Json) } catch { Exit-Unreadable 'gh sent something that is not JSON' }

$prefix = '**mailbot.spec:**'
# The same openings pr-sweep.ps1 and label-ready.ps1 accept, plus the one this lint is named for.
function Test-SpecText([string] $Text) {
    $t = $Text.TrimStart()
    return ($t.StartsWith($prefix) -or $t.StartsWith('**mailbot.spec: spec') -or $Text.Contains('<!-- mailcrane:spec -->'))
}
$spec = $null
foreach ($c in @($data.comments)) {
    if ($c.author.login -eq $me -and (Test-SpecText "$($c.body)")) { $spec = $c }   # the last one wins
}
if (-not $spec -and $data.author.login -eq $me -and (Test-SpecText "$($data.body)")) {
    $spec = [pscustomobject]@{ body = $data.body; url = 'the issue body' }
}
if (-not $spec) {
    Write-Output "spec-lint: #${Issue}: no spec found (no comment starting with $prefix by $me)"
    exit 1
}

$labels = @($data.labels | ForEach-Object { $_.name })
$required = New-Object Collections.Generic.List[string]
foreach ($h in 'Goal', 'Files', 'Acceptance criteria', 'Tricky inputs', 'Who can forge or replay this input',
    'Test oracle', 'Test steps', 'Emulator') { $required.Add($h) }
if ($labels -contains 'bug') { $required.Add('Same root cause elsewhere') }
if ($labels -contains 'area:ci') { $required.Add('Which fields does this automation trust') }
if ($labels -contains 'area:android') { $required.Add('QA recipe') }

# Each line outside a code fence is a heading candidate: no leading #, *, _ or spaces; lower case. It is the
# heading when it is the heading text alone, or the text then a colon, comma, bracket, question mark, full
# stop or closing bold mark; "Files that must not change" is prose, not the Files heading.
$lines = New-Object Collections.Generic.List[string]
$fence = $false
foreach ($l in ("$($spec.body)" -split "`r?`n")) {
    if ($l.TrimStart().StartsWith('```')) { $fence = -not $fence; continue }
    if (-not $fence) { $lines.Add(($l -replace '^[\s#*_>-]+', '').ToLowerInvariant()) }
}
$missing = @($required | Where-Object {
        $re = '^' + [regex]::Escape($_.ToLowerInvariant()) + '\s*([:,(?.*_]|$)'
        -not ($lines | Where-Object { $_ -match $re })
    })

if ($missing.Count -eq 0) {
    Write-Output "spec-lint: #${Issue}: ok (spec: $($spec.url))"
    exit 0
}
Write-Output "spec-lint: #${Issue}: missing $($missing.Count) heading(s): $($missing -join '; ')"
exit 1
