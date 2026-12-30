<#
.SYNOPSIS
Marks a specced issue agent-ready (#1076), so a seat can take it.

.DESCRIPTION
Whoever passes a spec for dispatch (the lead today, see .claude/agents/mailcrane-lead.md) runs this to add
the label. pr-sweep's SPECCED-UNLABELLED row names this command for an issue whose spec comment (opening
with `**mailbot.spec: spec`, or holding the marker `<!-- mailcrane:spec -->`) is over 2 hours old without
the label.

It refuses an issue the lead declined (#3256): one with a fleet comment that opens with `**mailbot.lead:**`, holds the
line `<!-- mailcrane:declined -->` and is newer than the last full spec (spec-text.ps1's Get-HoldingDecline, the rule
pr-sweep's row uses). A new full spec undoes the decline; a drift note doesn't.

.PARAMETER Issue
The issue number.

.PARAMETER Repo
owner/name. Default: mailcrane/mailcrane.

.PARAMETER Force
Label it even when the lead declined it, without reading the comments.

.NOTES
Exit codes: 0 labelled; 1 gh failed (a failed read of the comments never labels); 3 GitHub rate-limited the call
(Invoke-GhCall stops the script, rule 128); 4 declined by the lead after its last full spec (-Force overrides).

.EXAMPLE
scripts/fleet/label-ready.ps1 1076
#>
param(
    [Parameter(Mandatory = $true, Position = 0)] [int] $Issue,
    [string] $Repo = 'mailcrane/mailcrane',
    [switch] $Force
)
$ErrorActionPreference = 'Stop'
# Through Invoke-GhCall (#2352): gh 2.105 prints a hint on stderr, which Windows PowerShell 5.1 raises as an error under Stop.
. (Join-Path $PSScriptRoot 'gh-call.ps1')
$gh = if ($env:LABEL_READY_GH) { $env:LABEL_READY_GH } else { 'gh' }
if (-not $Force) {
    . (Join-Path $PSScriptRoot 'spec-text.ps1')
    # Only the fleet account's comments count (rule 96): anyone can write the marker on a public issue.
    $fleet = "$(Invoke-GhCall $gh @('api', 'user', '--jq', '.login'))".Trim()
    $raw = if ($fleet) { Invoke-GhCall $gh @('issue', 'view', "$Issue", '--repo', $Repo, '--json', 'comments') }
    $data = $null
    try { if ($raw) { $data = $raw | ConvertFrom-Json } } catch { $data = $null }
    if ($null -eq $data -or $null -eq $data.comments) {
        [Console]::Error.WriteLine("label-ready: couldn't add agent-ready to #${Issue}: its comments can't be read, so a decline could be missed")
        exit 1
    }
    $decline = Get-HoldingDecline $data.comments $fleet
    if ($decline) {
        $on = ([datetime]$decline.createdAt).ToUniversalTime().ToString('yyyy-MM-dd HH:mm', [Globalization.CultureInfo]::InvariantCulture)
        [Console]::Error.WriteLine("label-ready: #$Issue not labelled: the lead declined it on $on UTC, after its last full spec. A new full spec lets the label on, or -Force")
        exit 4
    }
}
$edited = Invoke-GhCall $gh @('issue', 'edit', "$Issue", '--repo', $Repo, '--add-label', 'agent-ready') -Write -Once
if ($null -eq $edited) {
    # Not Write-Error: under Stop it throws and the exit after it never runs (qa-batch.ps1 does the same).
    [Console]::Error.WriteLine("label-ready: couldn't add agent-ready to #$Issue (gh failed; the gh-call line above has the status)")
    exit 1
}
Write-Output "label-ready: #$Issue is agent-ready"
