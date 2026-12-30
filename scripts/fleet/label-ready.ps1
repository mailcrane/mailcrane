<#
.SYNOPSIS
Marks a specced issue agent-ready (#1076), so a seat can take it.

.DESCRIPTION
Whoever passes a spec for dispatch (the lead today, see .claude/agents/mailcrane-lead.md) runs this to add
the label. pr-sweep's SPECCED-UNLABELLED row names this command for an issue whose spec comment (opening
with `**mailbot.spec: spec`, or holding the marker `<!-- mailcrane:spec -->`) is over 2 hours old without
the label.

It refuses an issue the lead declined (#3256): one with a fleet comment opening `**mailbot.lead:** Decision:` that is
newer than its last full spec (spec-text.ps1's Get-HoldingDecision, the rule pr-sweep's row uses). A new full spec
undoes the decision; a drift note doesn't. The rule can't tell a decision that accepts the spec from one that declines
it, so for an accepted one read it and pass -Force.

.PARAMETER Issue
The issue number.

.PARAMETER Repo
owner/name. Default: mailcrane/mailcrane.

.PARAMETER Force
Label it whatever the lead decided, without reading the comments.

.NOTES
Exit codes: 0 labelled; 1 gh failed (a failed read of the comments never labels); 3 GitHub rate-limited the call
(Invoke-GhCall stops the script, rule 128); 4 declined by a lead decision newer than its spec (-Force overrides).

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
    # Only the fleet account's comments count (rule 96): anyone can write a "Decision:" on a public issue.
    $fleet = "$(Invoke-GhCall $gh @('api', 'user', '--jq', '.login'))".Trim()
    $raw = if ($fleet) { Invoke-GhCall $gh @('issue', 'view', "$Issue", '--repo', $Repo, '--json', 'comments') }
    $data = $null
    try { if ($raw) { $data = $raw | ConvertFrom-Json } } catch { $data = $null }
    if ($null -eq $data -or $null -eq $data.comments) {
        [Console]::Error.WriteLine("label-ready: couldn't add agent-ready to #${Issue}: its comments can't be read, so a lead decision could be missed")
        exit 1
    }
    $decision = Get-HoldingDecision $data.comments $fleet
    if ($decision) {
        $on = ([datetime]$decision.createdAt).ToUniversalTime().ToString('yyyy-MM-dd HH:mm', [Globalization.CultureInfo]::InvariantCulture)
        [Console]::Error.WriteLine("label-ready: #$Issue not labelled: the lead's decision of $on UTC is newer than its last full spec. Read it: a new spec, or -Force if the decision accepts the spec, lets the label on")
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
