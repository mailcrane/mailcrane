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

# #1822: findings count when the newest status of their context is the fleet account's failure.
$script:statuses = '[' + (Status 'mailbot-review/findings' 'fleet-account' 'failure') + ',' + (Status 'mailbot-qa/findings' 'fleet-account' 'failure') + ']'
$f = Get-ReviewFindings 'o/r' 'abc' 'fleet-account'
Check ($null -ne $f -and $f.At -eq [datetime]::Parse('2026-11-29T01:00:00Z').ToUniversalTime() -and $f.Description -eq 'verified') "the fleet account's findings count, with their time and description"
Check ($null -ne (Get-QaFindings 'o/r' 'abc' 'fleet-account')) "the fleet account's QA findings count"
foreach ($empty in @('', ' ', $null)) {
    Check ($null -eq (Get-ReviewFindings 'o/r' 'abc' $empty)) "no account: no findings ('$empty')"
}
# Answered (-Answered's success, newest first) after findings: none.
$script:statuses = '[' + (Status 'mailbot-review/findings' 'fleet-account' 'success') + ',' + (Status 'mailbot-review/findings' 'fleet-account' 'failure') + ']'
Check ($null -eq (Get-ReviewFindings 'o/r' 'abc' 'fleet-account')) 'findings answered without a push (a newer success) are none'
# A second round after an answer: the newest failure counts again.
$script:statuses = '[' + (Status 'mailbot-review/findings' 'fleet-account' 'failure') + ',' + (Status 'mailbot-review/findings' 'fleet-account' 'success') + ']'
Check ($null -ne (Get-ReviewFindings 'o/r' 'abc' 'fleet-account')) 'a newer round of findings counts again'
$script:statuses = '[' + (Status 'mailbot-review/findings' 'a-writer' 'failure') + ']'
Check ($null -eq (Get-ReviewFindings 'o/r' 'abc' 'fleet-account')) "another writer's findings don't count"
# A revoked clearance (mailbot-review/cleared failure) isn't a findings round, and QA's findings aren't review's.
$script:statuses = '[' + (Status 'mailbot-review/cleared' 'fleet-account' 'failure') + ',' + (Status 'mailbot-qa/findings' 'fleet-account' 'failure') + ']'
Check ($null -eq (Get-ReviewFindings 'o/r' 'abc' 'fleet-account')) "a revoked clearance or QA's findings aren't review's findings"
$script:statuses = '[' + (Status 'mailbot-review/findings' 'fleet-account' 'failure') + ',' + (Status 'mailbot-qa/passed' 'fleet-account' 'failure') + ']'
Check ($null -eq (Get-QaFindings 'o/r' 'abc' 'fleet-account')) "review's findings or a revoked QA pass aren't QA's findings"
# QA's findings answered without a push (findings.ps1 -Qa -Answered, review of #1837): a newer success is none.
$script:statuses = '[' + (Status 'mailbot-qa/findings' 'fleet-account' 'success') + ',' + (Status 'mailbot-qa/findings' 'fleet-account' 'failure') + ']'
Check ($null -eq (Get-QaFindings 'o/r' 'abc' 'fleet-account')) 'QA findings answered without a push (a newer success) are none'

# Read-HeadStatuses and Find-FleetStatus (review of #1837): the guards that must fail closed tell a failed
# read ($null) apart from a commit with no statuses (an empty list).
$script:statuses = $null
Check ($null -eq (Read-HeadStatuses 'o/r' 'abc')) 'a failed statuses read is $null'
$script:statuses = '[]'
$list = Read-HeadStatuses 'o/r' 'abc'
Check ($null -ne $list -and @($list).Count -eq 0) 'no statuses is an empty list, not $null'
$script:statuses = '[' + (Status 'mailbot-review/cleared' 'fleet-account') + ',' + (Status 'mailbot-qa/passed' 'a-writer') + ']'
$list = Read-HeadStatuses 'o/r' 'abc'
Check ($null -ne (Find-FleetStatus $list 'mailbot-review/cleared' 'success' 'fleet-account')) "the fleet account's newest success is found"
Check ($null -eq (Find-FleetStatus $list 'mailbot-qa/passed' 'success' 'fleet-account')) "another writer's status isn't"
Check ($null -eq (Find-FleetStatus $list 'mailbot-review/cleared' 'failure' 'fleet-account')) "another state isn't"
Check ($null -eq (Find-FleetStatus $list 'mailbot-review/cleared' 'success' '')) 'no account finds nothing'
$script:statuses = '[' + (Status 'mailbot-review/cleared' 'fleet-account' 'failure') + ',' + (Status 'mailbot-review/cleared' 'fleet-account') + ']'
Check ($null -eq (Find-FleetStatus (Read-HeadStatuses 'o/r' 'abc') 'mailbot-review/cleared' 'success' 'fleet-account')) 'the newest status decides (a revoked clearance)'

if ($failed -gt 0) { Write-Output "$failed check(s) failed"; exit 1 }
Write-Output 'all checks passed'
exit 0
