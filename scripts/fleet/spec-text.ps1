<#
.SYNOPSIS
The one rule for what counts as a spec comment, and for a lead decision that holds an issue back, shared by
spec-lint.ps1, pr-sweep.ps1 and label-ready.ps1 (#732, #1076, #3256).

.DESCRIPTION
Dot-source it: `. (Join-Path $PSScriptRoot 'spec-text.ps1')`, then `Test-SpecText $body`.

A body is a spec when it has a line that is exactly `<!-- mailcrane:spec -->` (the marker; text that only
quotes it inside a sentence doesn't count), or it opens with `**mailbot.spec: spec` (the older form). Every
seat opens its comments with its own name (the identity rule), so the opening `**mailbot.spec:**` says only
who wrote a comment, never that it is a spec: the spec seat's drift notes and the lead's specs both carry the
marker instead. The callers check that the author is the fleet account.

A body is a lead decision (Test-DecisionText) when it opens with `**mailbot.lead:** Decision:`, after white space and
a BOM. Get-HoldingDecision says whether one holds an issue back: the newest decision, unless a full spec (a spec
comment with every heading of $SpecHeadings) is as new or newer. A drift note can carry the marker, but without the
headings it doesn't undo a decision (#3256).
#>
$SpecMarker = '<!-- mailcrane:spec -->'
function Test-SpecText([string] $Text) {
    if ([string]::IsNullOrEmpty($Text)) { return $false }
    if ($Text.TrimStart().StartsWith('**mailbot.spec: spec')) { return $true }
    foreach ($line in ($Text -split "`r?`n")) { if ($line.Trim() -eq $SpecMarker) { return $true } }
    return $false
}

# The headings every spec needs (docs/spec-template.md); spec-lint.ps1 adds the ones a label asks for.
$SpecHeadings = @('Goal', 'Files', 'Acceptance criteria', 'Tricky inputs', 'Who can forge or replay this input',
    'Test oracle', 'Test steps', 'Emulator')

# The headings of $Required that $Text lacks. Each line outside a code fence is a heading candidate: no leading #, *, _
# or spaces; lower case. It is the heading when it is the heading text alone, or the text then a colon, comma, bracket,
# question mark, full stop or closing bold mark; "Files that must not change" is prose, not the Files heading.
function Get-MissingSpecHeadings([string] $Text, [string[]] $Required = $SpecHeadings) {
    $lines = New-Object Collections.Generic.List[string]
    $fence = ''   # the fence character that is open, or ''
    foreach ($l in ($Text -split "`r?`n")) {
        $t = $l.TrimStart()
        $mark = if ($t.StartsWith('```')) { '`' } elseif ($t.StartsWith('~~~')) { '~' } else { '' }
        if ($mark -and (-not $fence -or $fence -eq $mark)) { $fence = if ($fence) { '' } else { $mark }; continue }
        if (-not $fence) { $lines.Add((($l -replace '^[\s#*_]+', '') -replace '[\s#]+$', '').ToLowerInvariant()) }
    }
    return @($Required | Where-Object {
            $re = '^' + [regex]::Escape($_.ToLowerInvariant()) + '\s*([:,(?.*_]|$)'
            -not ($lines | Where-Object { $_ -match $re })
        })
}

function Test-DecisionText([string] $Text) {
    return $Text -cmatch '^[\s\uFEFF]*\*\*mailbot\.lead:\*\* Decision:'
}

# The lead decision that holds an issue back, or $null. $Comments: gh's or GraphQL's comment nodes (createdAt, body,
# author.login); only those by $Fleet count (rule 96), and with $Fleet empty none do.
function Get-HoldingDecision($Comments, [string] $Fleet) {
    if (-not $Fleet) { return $null }
    $byFleet = @($Comments | Where-Object { $_ -and "$($_.author.login)" -eq $Fleet })
    $decision = @($byFleet | Where-Object { Test-DecisionText "$($_.body)" } |
        Sort-Object { ([datetime]$_.createdAt).ToUniversalTime() } | Select-Object -Last 1)
    if ($decision.Count -eq 0) { return $null }
    $at = ([datetime]$decision[0].createdAt).ToUniversalTime()
    foreach ($c in $byFleet) {
        if (([datetime]$c.createdAt).ToUniversalTime() -ge $at -and (Test-SpecText "$($c.body)") -and
            @(Get-MissingSpecHeadings "$($c.body)").Count -eq 0) { return $null }
    }
    return $decision[0]
}
