<#
Tests review-clearance.ps1 (#830): a clearance or QA pass counts only when set by the fleet's account,
and with no account (an empty MERGE_FLEET_ACCOUNT, gh signed out) nothing counts.
Run: powershell -NoProfile -File scripts/fleet/review-clearance.test.ps1
#>
$failed = 0
function Check([bool] $ok, [string] $what) {
    if ($ok) { Write-Output "ok   $what" } else { Write-Output "FAIL $what"; $script:failed++ }
}
$script:statuses = '[]'
function Invoke-Gh([string[]] $Arguments) { return $script:statuses }
. (Join-Path $PSScriptRoot 'review-clearance.ps1')

function Status([string] $Context, [string] $By, [string] $State = 'success') {
    "{`"context`":`"$Context`",`"state`":`"$State`",`"description`":`"verified`",`"created_at`":`"2026-11-29T01:00:00Z`",`"creator`":{`"login`":`"$By`"}}"
}

$script:statuses = '[' + (Status 'mailbot-review/cleared' 'fleet-account') + ',' + (Status 'mailbot-qa/passed' 'fleet-account') + ']'
Check ($null -ne (Get-ReviewClearance 'o/r' 'abc' 'fleet-account')) "the fleet account's clearance counts"
Check ($null -ne (Get-QaPass 'o/r' 'abc' 'fleet-account')) "the fleet account's QA pass counts"
foreach ($empty in @('', ' ', $null)) {
    Check ($null -eq (Get-ReviewClearance 'o/r' 'abc' $empty)) "no account: no clearance ('$empty')"
    Check ($null -eq (Get-QaPass 'o/r' 'abc' $empty)) "no account: no QA pass ('$empty')"
}
$script:statuses = '[' + (Status 'mailbot-review/cleared' 'a-writer') + ',' + (Status 'mailbot-qa/passed' 'github-actions[bot]') + ']'
Check ($null -eq (Get-ReviewClearance 'o/r' 'abc' 'fleet-account')) "another writer's clearance doesn't count"
Check ($null -eq (Get-QaPass 'o/r' 'abc' 'fleet-account')) "a workflow's QA status doesn't count"

if ($failed -gt 0) { Write-Output "$failed check(s) failed"; exit 1 }
Write-Output 'all checks passed'
exit 0
