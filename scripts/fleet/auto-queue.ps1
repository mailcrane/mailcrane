<#
.SYNOPSIS
Queues every fleet PR that review cleared at its head and that passes merge.ps1's guards (#690).

.DESCRIPTION
The lead's merge step, run automatically by .github/workflows/auto-queue.yml. For each open PR with the
`review-cleared` label it checks, in order:

1. it has the `fleet` label, and no `wip` or `hold`;
2. a mailbot.review comment names its current head (7 or more characters of the SHA) and says it's
   cleared or has no findings. The label alone isn't enough: a push removes it, but not at the same
   instant, and the comment ties the clearance to one commit;
3. every "Depends on #N" in its body is closed (an issue) or merged (a PR) (#647);

and then hands over to merge.ps1 -Pr <n> -ReviewedHead <head>, which checks everything else (open, base
main, author the fleet's account or Renovate with `dependencies`, not a draft, ci-ok green on the head,
no conflict, no open threads, the android/ QA gate) and queues it with --match-head-commit. merge.ps1
stays the one place those guards live; the lead still runs it by hand.

Every decision is printed, one line per PR. A refusal isn't an error: the PR is looked at again on the
next run. Exit code: 0, or 1 when GitHub couldn't be read or merge.ps1 hit an error.

The `gh` it runs can be swapped through $env:AUTO_QUEUE_GH, and merge.ps1's through $env:MERGE_PS1_GH,
which is how auto-queue.test.ps1 checks each case.

.EXAMPLE
scripts/fleet/auto-queue.ps1 -DryRun
#>
[CmdletBinding(PositionalBinding = $false)]
param(
    [string] $Repo = 'mailcrane/mailcrane',
    # Check everything and say what would be queued, without queueing.
    [switch] $DryRun
)

$gh = if ($env:AUTO_QUEUE_GH) { $env:AUTO_QUEUE_GH } else { 'gh' }
$merge = Join-Path $PSScriptRoot 'merge.ps1'

function Invoke-Gh([string[]] $Arguments) {
    # Windows PowerShell turns a native program's stderr into errors; read only stdout and the exit code.
    $ErrorActionPreference = 'Continue'
    $out = & $gh @Arguments 2>$null
    if ($LASTEXITCODE -ne 0) { return $null }
    return ($out -join "`n")
}

# Whether a mailbot.review comment clears exactly this head.
function Test-ClearedAtHead($Pr) {
    $head = "$($Pr.headRefOid)"
    if ($head.Length -lt 7) { return $false }
    $short = $head.Substring(0, 7)
    foreach ($c in $Pr.comments) {
        $body = "$($c.body)"
        if ($body -notmatch '^\*\*mailbot\.review') { continue }
        if ($body -notmatch "\b$([regex]::Escape($short))[0-9a-f]*\b") { continue }
        if ($body -match '(?i)\bcleared\b|no findings') { return $true }
    }
    return $false
}

# The "Depends on #N" numbers in a PR body that aren't closed or merged yet.
function Get-OpenDependencies($Pr) {
    $open = @()
    foreach ($m in [regex]::Matches("$($Pr.body)", '(?im)\bdepends\s+on\s+#(\d+)')) {
        $n = $m.Groups[1].Value
        $raw = Invoke-Gh @('api', "repos/$Repo/issues/$n")
        if (-not $raw) { $open += "#$n (unreadable)"; continue }
        $item = $raw | ConvertFrom-Json
        $done = $item.state -eq 'closed'
        if ($item.pull_request) { $done = [bool]$item.pull_request.merged_at }
        if (-not $done) { $open += "#$n" }
    }
    return , $open
}

$raw = Invoke-Gh @('pr', 'list', '--repo', $Repo, '--state', 'open', '--label', 'review-cleared',
    '--limit', '100', '--json', 'number,headRefOid,labels,body,comments')
if ($null -eq $raw) { Write-Output "auto-queue: can't list $Repo's pull requests."; exit 1 }
$prs = @($raw | ConvertFrom-Json)
if ($prs.Count -eq 0) { Write-Output 'auto-queue: no open PR has review-cleared.'; exit 0 }

$errors = 0
# Each queued PR changes main for the next, so in ascending order, like the lead.
foreach ($pr in ($prs | Sort-Object number)) {
    $n = $pr.number
    $labels = @($pr.labels | ForEach-Object { $_.name })
    if ($labels -notcontains 'fleet') { Write-Output "auto-queue: #$n skipped: no fleet label."; continue }
    $hold = @($labels | Where-Object { $_ -in 'wip', 'hold' })
    if ($hold.Count -gt 0) { Write-Output "auto-queue: #$n skipped: labelled $($hold -join ', ')."; continue }
    if (-not (Test-ClearedAtHead $pr)) {
        Write-Output "auto-queue: #$n skipped: review-cleared, but no mailbot.review comment clears its head $($pr.headRefOid.Substring(0, 7))."
        continue
    }
    $deps = Get-OpenDependencies $pr
    if ($deps.Count -gt 0) { Write-Output "auto-queue: #$n skipped: depends on $($deps -join ', '), not closed yet."; continue }

    $hostExe = (Get-Process -Id $PID).Path
    # One array, so -DryRun goes through as one argument (splatting a lone string doesn't).
    [string[]] $mergeArgs = @('-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', $merge,
        '-Pr', "$n", '-ReviewedHead', "$($pr.headRefOid)", '-Repo', $Repo)
    if ($DryRun) { $mergeArgs += '-DryRun' }
    $out = & $hostExe @mergeArgs
    $code = $LASTEXITCODE
    $out | ForEach-Object { Write-Output "auto-queue: #$n | $_" }
    if ($code -eq 1) { $errors++ }
}
if ($errors -gt 0) { exit 1 }
exit 0
