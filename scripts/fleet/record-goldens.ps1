<#
.SYNOPSIS
Dispatches record-goldens.yml for a branch and prints the new run's id (#2090, rule 148).

.DESCRIPTION
With -Compare it dispatches the workflow's compare mode instead: nothing is recorded or pushed (#2593).

`gh workflow run record-goldens.yml --ref <b> && sleep 5; gh run list ...` in one blocking call stalled dev1
twice on 13 Dec (about 115 minutes in all): one gh call that never returned held the whole seat. This script
puts a timeout on every gh call (a hung gh and its children are killed) and a deadline on the wait for the new
run, and always ends.

It makes a random id (32 hex characters, made here, never a parameter), dispatches with `-f run_id=<id>`, and polls
the run list until a run whose title ends with ` <id>` appears (the workflow puts the id at the end of its run
name, #2599). Another run dispatched on the branch meanwhile, by another seat or the maintainer, is never taken
for this one. A run that was already in the list before the dispatch is skipped too, as a second guard. It prints `record-goldens: run <id> <url>` and exits 0.

A branch whose record-goldens.yml predates the `run_id` input makes the dispatch fail with HTTP 422 "Unexpected
inputs" (exit 1): merge main into the branch first.

Exit codes: 0 the run id was printed; 1 a gh call failed or the arguments are wrong; 2 a gh call timed out or
no run with this script's id appeared before the deadline (a second dispatch of the same mode on the branch is
queued or cancels this one, so that case ends here too; the message says which, and whether the dispatch may have gone through:
check `gh run list --workflow record-goldens.yml --branch <b>` before dispatching again).

.PARAMETER Pr
The pull request number; its head branch is looked up.

.PARAMETER Branch
The branch to record on. Give -Pr or -Branch.

.PARAMETER Compare
Dispatch the workflow's compare mode (#2593, #1081) instead of recording: it records nothing and uploads the
changed screens as main-vs-PR images (the `golden-compare` artifact), for QA's golden review. It passes
`-f compare=true -f pr=<n>`, so it needs -Pr (the workflow fails if the branch isn't that PR's), and it
replaces QA's raw `gh workflow run ... -f compare=true`, which prompts.

.PARAMETER CallTimeoutSeconds
The longest any one gh call may take. Default 60.

.PARAMETER DeadlineSeconds
The longest to wait for the new run to show up in the run list. Default 120.

.PARAMETER PollSeconds
Seconds between run-list polls. Default 5.

The repo is always mailcrane/mailcrane, and gh is the first gh program on PATH, resolved to its full path (a
test puts a fake one first on PATH). Neither is a parameter or read from anywhere else (#2590): the seats run
this script with no prompt, so nothing they pass may choose the program it starts or the repo it dispatches on.
For the same reason the branch must be a plain ref name (letters, digits, '.', '_', '/', '-', not starting with
'-'), so it can't carry quotes or more gh arguments, and neither main nor a refs/ name is accepted.

.EXAMPLE
scripts/fleet/record-goldens.ps1 -Pr 2001

.EXAMPLE
scripts/fleet/record-goldens.ps1 -Pr 2001 -Compare
#>
param(
    [int] $Pr,
    [string] $Branch,
    [switch] $Compare,
    [int] $CallTimeoutSeconds = 60,
    [int] $DeadlineSeconds = 120,
    [int] $PollSeconds = 5
)
$ErrorActionPreference = 'Stop'
$Repo = 'mailcrane/mailcrane'
$Workflow = 'record-goldens.yml'

function Stop-Script([int] $Code, [string] $Message) {
    # Not Write-Error: under Stop it throws and the exit after it never runs.
    [Console]::Error.WriteLine("record-goldens: $Message")
    exit $Code
}

# A bare 'gh' given to ProcessStartInfo goes to CreateProcess, which looks in the current directory before PATH:
# a gh.exe committed at a worktree root would run. Get-Command searches PATH only, and a gh under the current
# directory (reached through a relative PATH entry such as '.' or 'bin') is skipped too (#2590 review).
$here = (Get-Location).ProviderPath.TrimEnd('\') + '\'
$Gh = @(Get-Command gh -CommandType Application -All -ErrorAction SilentlyContinue |
    Where-Object { -not $_.Source.StartsWith($here, [StringComparison]::OrdinalIgnoreCase) })[0]
if (-not $Gh) { Stop-Script 1 'gh is not on PATH (outside the current directory).' }
$Gh = $Gh.Source

# One argument for a Windows command line, quoted so gh sees exactly $Arg: backslashes before a quote and at the
# end are doubled, quotes escaped (the CommandLineToArgvW rules). A plain '"' -> '\"' lets 'x\"' end the argument.
function ConvertTo-WinArg([string] $Arg) {
    if ($Arg -and $Arg -notmatch '[\s"]') { return $Arg }
    $escaped = [regex]::Replace($Arg, '(\\*)"', { param($m) $m.Groups[1].Value * 2 + '\"' })
    return '"' + [regex]::Replace($escaped, '(\\+)$', { param($m) $m.Groups[1].Value * 2 }) + '"'
}

# One gh call with a timeout. Returns @{ Code; Out; Err; TimedOut }. A call that runs over is killed with its
# child processes (taskkill /T), so nothing keeps running behind a failed run.
function Invoke-GhTimed([string[]] $GhArgs) {
    $quoted = @($GhArgs | ForEach-Object { ConvertTo-WinArg $_ })
    $psi = New-Object Diagnostics.ProcessStartInfo
    $psi.FileName = $Gh
    $psi.Arguments = $quoted -join ' '
    $psi.UseShellExecute = $false
    $psi.RedirectStandardOutput = $true
    $psi.RedirectStandardError = $true
    $psi.CreateNoWindow = $true
    $proc = [Diagnostics.Process]::Start($psi)
    # Both streams are read asynchronously: a full pipe would hold the call, and ReadToEnd would wait past the timeout.
    $out = $proc.StandardOutput.ReadToEndAsync()
    $err = $proc.StandardError.ReadToEndAsync()
    if (-not $proc.WaitForExit($CallTimeoutSeconds * 1000)) {
        # Under Stop, taskkill's stderr (the process already gone) would be a terminating error in 5.1.
        try { $null = & taskkill.exe /PID $proc.Id /T /F 2>&1 } catch { }
        return @{ Code = -1; Out = ''; Err = ''; TimedOut = $true }
    }
    $proc.WaitForExit()
    return @{ Code = $proc.ExitCode; Out = $out.Result; Err = $err.Result; TimedOut = $false }
}

function Invoke-GhOrStop([string[]] $GhArgs, [string] $What, [string] $MaybeDone = '') {
    $r = Invoke-GhTimed $GhArgs
    if ($r.TimedOut) { Stop-Script 2 "$What timed out after $CallTimeoutSeconds s. $MaybeDone".Trim() }
    if ($r.Code -ne 0) { Stop-Script 1 "$What failed (gh exit $($r.Code)): $("$($r.Err)".Trim())" }
    return "$($r.Out)"
}

function Get-RunIds([string] $Ref, [string] $MaybeDone = '') {
    $json = Invoke-GhOrStop @('run', 'list', '--repo', $Repo, '--workflow', $Workflow, '--branch', $Ref, '--event', 'workflow_dispatch', '--limit', '20', '--json', 'databaseId,url,displayTitle') 'listing the runs' $MaybeDone
    try { return @($json | ConvertFrom-Json | ForEach-Object { $_ }) } catch { Stop-Script 1 "gh's run list isn't JSON: $json" }
}

if (-not $Pr -and -not $Branch) { Stop-Script 1 'give -Pr <number> or -Branch <name>.' }
if ($Pr -and (-not $Branch -or $Compare)) {
    $Branch = ''
    $json = Invoke-GhOrStop @('pr', 'view', "$Pr", '--repo', $Repo, '--json', 'headRefName,isCrossRepository') "reading PR #$Pr"
    try { $view = $json | ConvertFrom-Json } catch { Stop-Script 1 "gh's PR view isn't JSON: $json" }
    # A fork's head branch isn't in $Repo: a branch of the same name there may be another seat's (#2590 review).
    if ($view.isCrossRepository -ne $false) { Stop-Script 1 "PR #$Pr's head is not a branch of $Repo (a fork, or gh didn't say)." }
    $Branch = "$($view.headRefName)"
    if (-not $Branch) { Stop-Script 1 "PR #$Pr has no head branch." }
}
if ($Compare -and -not $Pr) { Stop-Script 1 '-Compare needs -Pr <number>: the workflow checks the branch belongs to that PR.' }
if ($Branch -eq 'main') { Stop-Script 1 'record-goldens.yml refuses to run on main.' }
# Every argument is quoted by hand below, so a branch is only ever a plain ref name (#2590 review): no quote,
# backslash, space or leading '-' that could end the argument or add another --ref or --repo.
if ($Branch -cnotmatch '^[A-Za-z0-9._/][A-Za-z0-9._/-]*$' -or $Branch -match '^refs/') {
    Stop-Script 1 "'$Branch' is not a plain branch name (letters, digits, '.', '_', '/', '-'; no leading '-', no refs/)."
}

$before = @(Get-RunIds $Branch | ForEach-Object { "$($_.databaseId)" })
# The run's own id (#2599): the workflow appends it to the run name, so this script finds its run by title and not
# by "the newest run on the branch", which another dispatch could be.
$runId = [guid]::NewGuid().ToString('N')
$dispatch = @('workflow', 'run', $Workflow, '--repo', $Repo, '--ref', $Branch)
if ($Compare) { $dispatch += @('-f', 'compare=true', '-f', "pr=$Pr") }
$dispatch += @('-f', "run_id=$runId")
$d = Invoke-GhTimed $dispatch
if ($d.TimedOut) { Stop-Script 2 "dispatching the workflow timed out after $CallTimeoutSeconds s. It may still have started: look at the run list before dispatching again." }
if ($d.Code -ne 0) {
    # A branch cut before #2599 has no run_id input: nothing was dispatched. No fallback to "the newest new run":
    # that guess is what this id replaces, and QA could be given another dispatcher's run.
    if ("$($d.Err)" -match 'Unexpected inputs' -and "$($d.Err)" -match 'run_id') {
        Stop-Script 1 "this branch predates #2599 (its record-goldens.yml has no run_id input, so nothing was dispatched): merge origin/main into it first, then run this again."
    }
    Stop-Script 1 "dispatching the workflow failed (gh exit $($d.Code)): $("$($d.Err)".Trim())"
}
$deadline = [datetime]::UtcNow.AddSeconds($DeadlineSeconds)
while ($true) {
    # A run listed without a displayTitle is no match (a gh too old to know the field fails the list call instead). The suffix needs the space before the id.
    $mine = @(Get-RunIds $Branch 'The workflow was already dispatched and may be running: do not dispatch again, look at the run list.' |
        Where-Object { "$($_.databaseId)" -notin $before -and $_.displayTitle -and "$($_.displayTitle)".EndsWith(" $runId", [StringComparison]::Ordinal) })
    if ($mine.Count -gt 0) {
        $run = $mine[0]
        Write-Output "record-goldens: run $($run.databaseId) $($run.url)"
        exit 0
    }
    if ([datetime]::UtcNow -ge $deadline) {
        Stop-Script 2 "no $Workflow run with its own id appeared for $Branch within $DeadlineSeconds s. The dispatch may still have gone through: check gh run list --workflow $Workflow --branch $Branch before dispatching again."
    }
    Start-Sleep -Seconds $PollSeconds
}
