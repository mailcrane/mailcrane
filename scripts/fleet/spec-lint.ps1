<#
.SYNOPSIS
Checks that an issue's spec has every heading it needs (#732). Read-only.

.DESCRIPTION
The spec is the latest comment that holds the line `<!-- mailcrane:spec -->` (or opens with
`**mailbot.spec: spec`) and was written by the fleet's own account (rule 96: the author decides, the text
alone never does; anyone can type that line on a public issue). The rule is scripts/fleet/spec-text.ps1,
the same one pr-sweep.ps1 uses. Every seat opens its comments with its own name, so `**mailbot.spec:**`
alone doesn't make a comment a spec: a drift note after the spec can't replace it. A comment by anyone else
is ignored. With no such comment, the issue's own body counts when the fleet account wrote it and it holds
the same line. If there's no spec, that's the answer.

The headings come from docs/spec-template.md. Always needed: Goal, Files, Acceptance criteria, Tricky
inputs, "Who can forge or replay this input", Test oracle, Test steps, Emulator. Also:
- label `bug`: "Same root cause elsewhere"
- label `area:ci`: "Which fields does this automation trust"
- label `area:android`: "QA recipe"
A heading matches when a line outside a code fence (``` or ~~~), after leading and closing #, bold marks,
underscores and spaces are dropped (not > or -, so quoted text and list items aren't headings), is the heading, or the heading then a colon, comma, bracket, question mark or full stop,
ignoring case. A line that only starts with the same word ("Files that must not change") is prose.

It only checks shape. The lead still reads the spec.

.PARAMETER Issue
The issue number.

.PARAMETER Repo
owner/name. Default mailcrane/mailcrane.

.PARAMETER Labels
Comma-separated labels to count as if the issue had them. The spec seat lints before the lead adds the
`area:*` labels, so it passes the ones it expects, for example `-Labels area:android,bug`.

.EXAMPLE
scripts/fleet/spec-lint.ps1 -Issue 732
Prints "spec-lint: #732: ok" and exits 0, or names the missing headings and exits 1. Exit 1 also when no
spec by the fleet account is found; exit 2 when GitHub can't be read.

.NOTES
For the tests: SPEC_LINT_GH swaps gh for a fake script.
#>
param(
    [Parameter(Mandatory)] [int] $Issue,
    [string] $Repo = 'mailcrane/mailcrane',
    [string] $Labels = ''
)
. (Join-Path $PSScriptRoot 'gh-call.ps1')
# Not 'Stop': in Windows PowerShell that turns any stderr line from gh into a terminating error.
# Exit codes are checked instead.
$gh = if ($env:SPEC_LINT_GH) { $env:SPEC_LINT_GH } else { 'gh' }

function Exit-Unreadable([string] $Why) {
    Write-Output "spec-lint: #${Issue}: can't read GitHub: $Why"
    exit 2
}

$ghEnc = Enter-GhUtf8; try { $meOut = & $gh api user --jq '.login' 2>$null; $code = $LASTEXITCODE } finally { Exit-GhUtf8 $ghEnc }
if ($code -ne 0 -or -not "$meOut".Trim()) { Exit-Unreadable 'no fleet account (gh api user failed)' }
$me = "$meOut".Trim()

$ghEnc = Enter-GhUtf8; try { $raw = & $gh issue view $Issue --repo $Repo --json 'labels,comments,body,author' 2>$null; $code = $LASTEXITCODE } finally { Exit-GhUtf8 $ghEnc }
if ($code -ne 0 -or -not "$raw".Trim()) { Exit-Unreadable "gh issue view $Issue failed" }
try { $data = ("$($raw -join "`n")" | ConvertFrom-Json) } catch { Exit-Unreadable 'gh sent something that is not JSON' }

# The rule pr-sweep.ps1 uses too: the marker line, or the older `**mailbot.spec: spec` opening.
. (Join-Path $PSScriptRoot 'spec-text.ps1')
$spec = $null
foreach ($c in @($data.comments)) {
    if ($c.author.login -eq $me -and (Test-SpecText "$($c.body)")) { $spec = $c }   # the last one wins
}
if (-not $spec -and $data.author.login -eq $me -and (Test-SpecText "$($data.body)")) {
    $spec = [pscustomobject]@{ body = $data.body; url = 'the issue body' }
}
if (-not $spec) {
    Write-Output "spec-lint: #${Issue}: no spec found (no comment by $me with the line $SpecMarker)"
    exit 1
}

$labels = @($data.labels | ForEach-Object { $_.name }) + @($Labels -split '[,\s]+' | Where-Object { $_ })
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
$fence = ''   # the fence character that is open, or ''
foreach ($l in ("$($spec.body)" -split "`r?`n")) {
    $t = $l.TrimStart()
    $mark = if ($t.StartsWith('```')) { '`' } elseif ($t.StartsWith('~~~')) { '~' } else { '' }
    if ($mark -and (-not $fence -or $fence -eq $mark)) { $fence = if ($fence) { '' } else { $mark }; continue }
    if (-not $fence) { $lines.Add((($l -replace '^[\s#*_]+', '') -replace '[\s#]+$', '').ToLowerInvariant()) }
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
