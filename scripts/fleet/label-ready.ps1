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

.EXAMPLE
scripts/fleet/label-ready.ps1 1076
#>
param(
    [Parameter(Mandatory = $true, Position = 0)] [int] $Issue,
    [string] $Repo = 'mailcrane/mailcrane'
)
$ErrorActionPreference = 'Stop'
& gh issue edit $Issue --repo $Repo --add-label agent-ready | Out-Null
if ($LASTEXITCODE -ne 0) {
    Write-Error "label-ready: couldn't add agent-ready to #$Issue (gh exit $LASTEXITCODE)"
    exit 1
}
Write-Output "label-ready: #$Issue is agent-ready"
