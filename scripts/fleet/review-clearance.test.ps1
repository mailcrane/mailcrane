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

# Findings settled by a newer clearance (or QA pass) stay settled after it's revoked (review of #1837): the
# revoke means a new look, not the old findings back. Statuses are newest first.
$script:statuses = '[' + (Status 'mailbot-review/cleared' 'fleet-account' 'failure') + ',' + (Status 'mailbot-review/cleared' 'fleet-account') + ',' + (Status 'mailbot-review/findings' 'fleet-account' 'failure') + ']'
Check ($null -eq (Get-ReviewFindings 'o/r' 'abc' 'fleet-account')) 'review findings before a clearance that was then revoked are settled'
$script:statuses = '[' + (Status 'mailbot-qa/passed' 'fleet-account' 'failure') + ',' + (Status 'mailbot-qa/passed' 'fleet-account') + ',' + (Status 'mailbot-qa/findings' 'fleet-account' 'failure') + ']'
Check ($null -eq (Get-QaFindings 'o/r' 'abc' 'fleet-account')) 'QA findings before a pass that was then revoked are settled'
$script:statuses = '[' + (Status 'mailbot-review/findings' 'fleet-account' 'failure') + ',' + (Status 'mailbot-review/cleared' 'fleet-account' 'failure') + ',' + (Status 'mailbot-review/cleared' 'fleet-account') + ']'
Check ($null -ne (Get-ReviewFindings 'o/r' 'abc' 'fleet-account')) 'findings recorded after a revoked clearance count'
$script:statuses = '[' + (Status 'mailbot-review/cleared' 'a-writer') + ',' + (Status 'mailbot-review/findings' 'fleet-account' 'failure') + ']'
Check ($null -ne (Get-ReviewFindings 'o/r' 'abc' 'fleet-account')) "another writer's clearance doesn't settle findings"

# Get-QaFindingsState (pr-sweep's QA-STALL clock): open findings, or when they were answered without a push.
$script:statuses = '[' + (Status 'mailbot-qa/findings' 'fleet-account' 'success') + ',' + (Status 'mailbot-qa/findings' 'fleet-account' 'failure') + ']'
$st = Get-QaFindingsState 'o/r' 'abc' 'fleet-account'
Check ($null -ne $st -and $st.AnsweredAt -is [datetime] -and -not $st.ContainsKey('Description')) "answered QA findings give AnsweredAt (got '$($st | ConvertTo-Json -Compress)')"
$script:statuses = '[' + (Status 'mailbot-qa/findings' 'fleet-account' 'failure') + ']'
$st = Get-QaFindingsState 'o/r' 'abc' 'fleet-account'
Check ($null -ne $st -and $st.At -is [datetime] -and -not $st.AnsweredAt) 'open QA findings give At, no AnsweredAt'

# A statuses body that isn't JSON gives no findings, and doesn't stop a caller running under 'Stop'.
$script:statuses = '<html>rate limited</html>'
$ErrorActionPreference = 'Stop'
$threw = $false
try { $f = Get-ReviewFindings 'o/r' 'abc' 'fleet-account' } catch { $threw = $true }
$ErrorActionPreference = 'Continue'
Check (-not $threw -and $null -eq $f) 'a statuses body that is not JSON gives no findings, without throwing'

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

# #1838: with -Statuses the helpers decide from the list given and make no API call; a failed read ($null)
# is not cleared, no pass and no findings, and an empty list is the same.
$script:calls = 0
function Invoke-Gh([string[]] $Arguments) { $script:calls++; return '[]' }
$all = Read-HeadStatuses 'o/r' 'abc'
$script:calls = 0
$given = @(
    ([pscustomobject]@{ context = 'mailbot-review/findings'; state = 'failure'; description = '2 findings, 1 blocking'; created_at = '2026-11-29T01:00:00Z'; creator = [pscustomobject]@{ login = 'fleet-account' } }),
    ([pscustomobject]@{ context = 'mailbot-qa/findings'; state = 'failure'; description = 'x'; created_at = '2026-11-29T01:00:00Z'; creator = [pscustomobject]@{ login = 'fleet-account' } }),
    ([pscustomobject]@{ context = 'mailbot-qa/passed'; state = 'success'; description = 'verified'; created_at = '2026-11-29T00:00:00Z'; creator = [pscustomobject]@{ login = 'fleet-account' } })
)
Check ($null -ne (Get-ReviewFindings 'o/r' 'abc' 'fleet-account' $given)) '-Statuses: review findings found in the given list'
Check ($null -ne (Get-QaPass 'o/r' 'abc' 'fleet-account' $given)) '-Statuses: the QA pass found in the given list'
Check ($null -eq (Get-ReviewClearance 'o/r' 'abc' 'fleet-account' $given)) '-Statuses: no clearance in the given list'
Check ($null -ne (Get-QaFindingsState 'o/r' 'abc' 'fleet-account' $given)) '-Statuses: QA findings state from the given list (the pass is older, so it does not settle them)'
Check ($script:calls -eq 0) "-Statuses: no API call made (got $($script:calls))"
foreach ($none in @($null, @())) {
    Check ($null -eq (Get-ReviewClearance 'o/r' 'abc' 'fleet-account' $none) -and $null -eq (Get-QaPass 'o/r' 'abc' 'fleet-account' $none) -and $null -eq (Get-ReviewFindings 'o/r' 'abc' 'fleet-account' $none) -and $null -eq (Get-QaFindingsState 'o/r' 'abc' 'fleet-account' $none)) "-Statuses: a failed or empty read gives nothing ('$none')"
}
Check ($script:calls -eq 0) '-Statuses: a failed read is not retried by the helpers'

# #2441: the head's check runs (a run dispatched with `gh workflow run` is not in a PR's rollup).
# The run lookup (repos/<repo>/actions/runs/<id>) answers from $script:runPaths (id -> workflow path, #2447).
$script:runPaths = @{ '7' = '.github/workflows/ci.yml' }
function Invoke-Gh([string[]] $Arguments) {
    if ("$($Arguments -join ' ')" -match 'actions/runs/(\w+)') { return $script:runPaths[$Matches[1]] }
    return $script:statuses
}
$h = 'a' * 40
function Run-Line([string] $Sha = $h, [string] $Slug = 'github-actions', [string] $Name = 'ci-ok', [string] $Conclusion = 'success', [string] $Url = 'https://github.com/o/r/actions/runs/7/job/1') {
    @{ name = $Name; status = 'completed'; conclusion = $Conclusion; started_at = '2026-12-18T05:00:00Z'; completed_at = '2026-12-18T05:10:00Z'; details_url = $Url; head_sha = $Sha; slug = $Slug } | ConvertTo-Json -Compress
}
$script:statuses = Run-Line
$r = Read-HeadCiRuns 'o/r' $h 'ci-ok'
Check (@($r).Count -eq 1 -and $r[0].status -eq 'COMPLETED' -and $r[0].conclusion -eq 'SUCCESS' -and $r[0].detailsUrl -match '/runs/7/' -and $r[0].startedAt -and $r[0].completedAt) 'a head check run is read in the rollup shape (upper-case status and conclusion)'
$script:statuses = (Run-Line -Sha ('b' * 40)) + "`n" + (Run-Line -Slug 'some-app') + "`n" + (Run-Line -Name 'lint')
$r = Read-HeadCiRuns 'o/r' $h 'ci-ok'
Check ($null -ne $r -and @($r).Count -eq 0) "another commit's run, another app's and another name are ignored (empty, not null)"
$script:statuses = ''
$r = Read-HeadCiRuns 'o/r' $h 'ci-ok'
Check ($null -ne $r -and @($r).Count -eq 0) 'no runs is an empty list, not a failed read'
$script:statuses = 'not json'
Check ($null -eq (Read-HeadCiRuns 'o/r' $h 'ci-ok')) 'a line that is not JSON is a failed read'
$script:statuses = $null
Check ($null -eq (Read-HeadCiRuns 'o/r' $h 'ci-ok')) 'a failed gh call is a failed read'
# #2447: only a run of .github/workflows/ci.yml counts; another workflow's job named ci-ok does not.
$script:runPaths = @{ '7' = '.github/workflows/ci.yml'; '8' = '.github/workflows/other.yml' }
$script:statuses = (Run-Line -Url 'https://github.com/o/r/actions/runs/8/job/2') + "`n" + (Run-Line -Url 'https://github.com/o/r/actions/runs/7/job/1')
$r = Read-HeadCiRuns 'o/r' $h 'ci-ok'
Check (@($r).Count -eq 1 -and $r[0].detailsUrl -match '/runs/7/') "a ci-ok run of another workflow is dropped, ci.yml's is kept"
$script:statuses = Run-Line -Url 'https://github.com/o/r/actions/runs/8/job/2'
$r = Read-HeadCiRuns 'o/r' $h 'ci-ok'
Check ($null -ne $r -and @($r).Count -eq 0) 'only another workflow: an empty list, not a failed read'
$script:runPaths = @{ '7' = '.github/workflows/ci.yml.bak' }
$script:statuses = Run-Line
$r = Read-HeadCiRuns 'o/r' $h 'ci-ok'
Check ($null -ne $r -and @($r).Count -eq 0) 'a path that only starts with ci.yml is not ci.yml'
$script:runPaths = @{ '7' = '.github/workflows/ci.yml' }
$script:statuses = (Run-Line -Url 'https://github.com/o/r/actions/runs/7/job/1') + "`n" + (Run-Line -Url 'https://github.com/o/r/actions/runs/7/job/2')
$r = Read-HeadCiRuns 'o/r' $h 'ci-ok'
Check (@($r).Count -eq 2) 'two ci-ok jobs of one ci.yml run are both kept'
$script:runPaths = @{}
$script:statuses = Run-Line
Check ($null -eq (Read-HeadCiRuns 'o/r' $h 'ci-ok')) 'a failed run lookup is a failed read'
$script:statuses = Run-Line -Url 'https://example.com/nothing'
Check ($null -eq (Read-HeadCiRuns 'o/r' $h 'ci-ok')) 'a details_url with no run id is a failed read'
$script:runPaths = @{ '7' = '.github/workflows/ci.yml' }
$a = @{ name = 'ci-ok'; detailsUrl = 'u1'; conclusion = 'SUCCESS' }
$b = @{ name = 'ci-ok'; detailsUrl = 'u2'; conclusion = 'SUCCESS' }
Check (@(Merge-CiRuns @($a) @($b, $a)).Count -eq 2) 'Merge-CiRuns adds a run the rollup lacks, once, and not one it has'
Check (@(Merge-CiRuns @() @()).Count -eq 0 -and @(Merge-CiRuns @($a) @()).Count -eq 1) 'Merge-CiRuns with nothing to add keeps the rollup'

# #2531: a rollup's ci-ok counts only from ci.yml. The run lookup answers from $script:runPaths (id -> path); a run
# of another repository would 404 on repos/$Repo/actions/runs/<id>, which is a failed lookup (fail closed).
function Roll([string] $Id, [string] $Conc = 'SUCCESS') { [pscustomobject]@{ name = 'ci-ok'; conclusion = $Conc; detailsUrl = "https://github.com/o/r/actions/runs/$Id/job/1" } }
$script:runPaths = @{ '7' = '.github/workflows/ci.yml'; '8' = '.github/workflows/evil.yml'; '9' = '.github/workflows/ci.yml.disabled'; '10' = '.github/workflows/ci.yaml'; '11' = 'sub/.github/workflows/ci.yml' }
$k = Select-CiWorkflowRuns 'o/r' @((Roll '8'), (Roll '7' 'FAILURE')) @{}
Check (@($k).Count -eq 1 -and $k[0].conclusion -eq 'FAILURE') "a rollup ci-ok from another workflow is dropped; ci.yml's red one stays"
foreach ($id in '8', '9', '10', '11') {
    $k = Select-CiWorkflowRuns 'o/r' @(Roll $id) @{}
    Check ($null -ne $k -and @($k).Count -eq 0) "run $id ($($script:runPaths[$id])) is not ci.yml: dropped, not a failed read"
}
$k = Select-CiWorkflowRuns 'o/r' @([pscustomobject]@{ name = 'ci-ok'; detailsUrl = 'https://ci.example.com/build/5' }, [pscustomobject]@{ name = 'ci-ok'; detailsUrl = '' }, [pscustomobject]@{ name = 'ci-ok'; detailsUrl = 'https://github.com/o/r/actions/runs/007/job/1' }, [pscustomobject]@{ name = 'ci-ok'; detailsUrl = 'https://github.com/o/r/actions/runs/7x/job/1' }) @{}
Check ($null -ne $k -and @($k).Count -eq 0) 'a details_url that is no Actions run (or has a bad id) is dropped'
$k = Select-CiWorkflowRuns 'o/r' @([pscustomobject]@{ name = 'ci-ok'; detailsUrl = 'https://github.com/other/repo/actions/runs/7/job/1' }) @{}
Check ($null -ne $k -and @($k).Count -eq 0) "a run of another repository is dropped without a lookup (it would 404)"
$script:runPaths = @{}
Check ($null -eq (Select-CiWorkflowRuns 'o/r' @(Roll '7') @{})) 'a failed or empty run lookup is $null, not a pass'
$script:runPaths = @{ '7' = '.github/workflows/ci.yml' }
$script:lookups = 0
function Invoke-Gh([string[]] $Arguments) { $script:lookups++; return '.github/workflows/ci.yml' }
$k = Select-CiWorkflowRuns 'o/r' @((Roll '7'), (Roll '7'), (Roll '7' 'FAILURE')) @{}
Check (@($k).Count -eq 3 -and $script:lookups -eq 1) "each run id is looked up once (got $($script:lookups) calls)"

if ($failed -gt 0) { Write-Output "$failed check(s) failed"; exit 1 }
Write-Output 'all checks passed'
exit 0
