<#
.SYNOPSIS
Marks a specced issue agent-ready (#1076), so a seat can take it.

.DESCRIPTION
Whoever passes a spec for dispatch (the lead today, see .claude/agents/mailcrane-lead.md) runs this to add
the label. pr-sweep's SPECCED-UNLABELLED row names this command for an issue whose spec comment (opening
with `**mailbot.spec: spec`, or holding the marker `<!-- mailcrane:spec -->`) is over 2 hours old without
the label.

.PARAMETER Issue
The issue number.

.PARAMETER Repo
owner/name. Default: mailcrane/mailcrane.

.NOTES
Exit codes: 0 labelled; 1 gh failed; 3 GitHub rate-limited the call (Invoke-GhCall stops the script, rule 128).

.EXAMPLE
scripts/fleet/label-ready.ps1 1076
#>
param(
    [Parameter(Mandatory = $true, Position = 0)] [int] $Issue,
    [string] $Repo = 'mailcrane/mailcrane'
)
$ErrorActionPreference = 'Stop'
# Through Invoke-GhCall (#2352): gh 2.105 prints a hint on stderr, which Windows PowerShell 5.1 raises as an error under Stop.
. (Join-Path $PSScriptRoot 'gh-call.ps1')
$gh = if ($env:LABEL_READY_GH) { $env:LABEL_READY_GH } else { 'gh' }
$edited = Invoke-GhCall $gh @('issue', 'edit', "$Issue", '--repo', $Repo, '--add-label', 'agent-ready') -Write -Once
if ($null -eq $edited) {
    # Not Write-Error: under Stop it throws and the exit after it never runs (qa-batch.ps1 does the same).
    [Console]::Error.WriteLine("label-ready: couldn't add agent-ready to #$Issue (gh failed; the gh-call line above has the status)")
    exit 1
}
Write-Output "label-ready: #$Issue is agent-ready"
