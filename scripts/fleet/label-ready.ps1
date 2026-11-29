<#
.SYNOPSIS
Marks a specced issue agent-ready (#1076), so a seat can take it.

.DESCRIPTION
Spec runs this as the last step of a spec, after posting the spec comment (which starts with
`**mailbot.spec: spec` or holds the marker `<!-- mailcrane:spec -->`). pr-sweep's SPECCED-UNLABELLED row
names this command for any issue whose spec is over 2 hours old without the label.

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
