<#
.SYNOPSIS
The one rule for what counts as a spec comment, shared by spec-lint.ps1 and pr-sweep.ps1 (#732, #1076).

.DESCRIPTION
Dot-source it: `. (Join-Path $PSScriptRoot 'spec-text.ps1')`, then `Test-SpecText $body`.

A body is a spec when it has a line that is exactly `<!-- mailcrane:spec -->` (the marker; text that only
quotes it inside a sentence doesn't count), or it opens with `**mailbot.spec: spec` (the older form). Every
seat opens its comments with its own name (the identity rule), so the opening `**mailbot.spec:**` says only
who wrote a comment, never that it is a spec: the spec seat's drift notes and the lead's specs both carry the
marker instead. The callers check that the author is the fleet account.
#>
$SpecMarker = '<!-- mailcrane:spec -->'
function Test-SpecText([string] $Text) {
    if ([string]::IsNullOrEmpty($Text)) { return $false }
    if ($Text.TrimStart().StartsWith('**mailbot.spec: spec')) { return $true }
    foreach ($line in ($Text -split "`r?`n")) { if ($line.Trim() -eq $SpecMarker) { return $true } }
    return $false
}
