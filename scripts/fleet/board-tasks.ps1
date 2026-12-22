<#
.SYNOPSIS
Marks Synapse board tasks done once their PR has merged or their issue has closed, and tells the owner (#1205).

.DESCRIPTION
After a merge the lead used to mark the task done by hand, and six were missed on 30 Nov. This reads the board
(GET /api/tasks on the local bus, through bus-client.ps1, the same proof-of-bus and key lookup wake-gate.ps1
uses), takes each task that isn't done, and finds its numbers: every `#n` in the title, plus the `<n>-` that
starts its branch. One GraphQL call looks them all up (a PR is done when merged, an issue when closed).

- every number done: the task is set to `done` (PATCH /api/tasks/<id>) with a line saying which merged or closed,
  and its owner gets one direct message from mailbot.lead, "#n merged, you're free". An unowned task is only
  marked. The task leaves the list when it is done, so no second message follows.
- a number still open (a PR or issue), or no number at all: not touched, not listed.
- a PR closed unmerged while its issue is still open: not touched; listed as `left`, for the lead.
Without -Apply it only says what it would do. pr-sweep.ps1 runs it with -Apply on a table sweep on this machine.

Output: one `BOARD-TASK done|left <id> ...` line per task, and one `DUP-TASK #<n>: ...` line per number that two or more open
tasks name (#2687; it only prints). The bus key is never printed or logged.
Exit code: 0, or 2 when the bus or GitHub can't be read (nothing is written then).

For the tests: BOARD_TASKS_BUS is a script called with the method, the path and the JSON body that prints the
answer (instead of the real bus); BOARD_TASKS_GH stands in for gh.

.PARAMETER Apply
Write: mark the tasks done and send the messages. Default: a dry run.

.PARAMETER Repo
owner/name. Default: mailcrane/mailcrane.

.EXAMPLE
scripts/fleet/board-tasks.ps1
BOARD-TASK done task-12 mailbot.dev1: #1155 merged (dry run)
#>
[CmdletBinding(PositionalBinding = $false)]
param(
    [switch] $Apply,
    [string] $Repo = 'mailcrane/mailcrane'
)
$gh = if ($env:BOARD_TASKS_GH) { $env:BOARD_TASKS_GH } else { 'gh' }
. (Join-Path $PSScriptRoot 'gh-call.ps1')
. (Join-Path $PSScriptRoot 'bus-client.ps1')

# One bus call: the real bus (Invoke-Bus: proof first, key only in the header) or the test's fake script.
function Invoke-BoardBus([string] $Method, [string] $Path, $Body = $null) {
    if ($env:BOARD_TASKS_BUS) {
        $json = if ($null -ne $Body) { $Body | ConvertTo-Json -Depth 6 -Compress } else { '' }
        $out = & $env:BOARD_TASKS_BUS $Method $Path $json
        if ($LASTEXITCODE -ne 0) { throw 'bus script failed' }
        return (($out -join "`n") | ConvertFrom-Json)
    }
    # A read gets one more try when a busy bus times out or drops it (#2591); a PATCH or POST never does.
    return Invoke-Bus $Method $Path $Body 'mailbot.lead' -Retry:($Method -ceq 'GET')
}

try { $board = Invoke-BoardBus 'GET' 'tasks' } catch { Write-Output "board-tasks: can't read the board ($($_.Exception.Message)); nothing changed."; exit 2 }
$tasks = @(@($board.tasks) | Where-Object { $_ -and "$($_.status)" -ne 'done' })

# The numbers each open task names: every #n in the title, and the branch's "<n>-" prefix.
$refs = @{}
$own = @{}
foreach ($t in $tasks) {
    # A number after "follow-up of", "after", "depends on", "blocked by", "builds on", "stacked on" or "needs" is someone else's work, not this task's.
    $nums = @([regex]::Matches("$($t.title)", '#(\d{1,7})\b') | Where-Object {
            $before = "$($t.title)".Substring(0, $_.Index)
            $before -cnotmatch '(?i)(follow-?ups?( (of|to|on))?|after|depends on|blocked by|builds? on|stacked (on|atop|upon)|needs|requires)[\s:(]*$'
        } | ForEach-Object { [int]$_.Groups[1].Value })
    if ("$($t.branch)" -match '^(\d{1,7})-') { $nums += [int]$Matches[1] }
    $refs[$t.id] = @($nums | Select-Object -Unique)
    # The task's own number: its leading "#n", else the branch's "<n>-" prefix. A grouped dispatch can share one branch, so a task that has
    # a leading number never takes the branch's.
    $own[$t.id] = if ("$($t.title)" -match '^\s*#(\d{1,7})\b') { [int]$Matches[1] } elseif ("$($t.branch)" -match '^(\d{1,7})-') { [int]$Matches[1] } else { $null }
}
# Two open tasks with the same own number are one issue made twice (#2687): one DUP-TASK row per such number, for
# the lead to merge by hand. It only prints (dry run and -Apply alike), reads nothing from GitHub, and changes no exit code.
foreach ($num in @($own.Values | Where-Object { $null -ne $_ } | Select-Object -Unique | Sort-Object)) {
    $who = @($tasks | Where-Object { $own[$_.id] -eq $num })
    if ($who.Count -lt 2) { continue }
    $list = ($who | ForEach-Object { $o = "$($_.owner)".Trim(); "$($_.id) ($(if ($o) { $o } else { 'unowned' }))" }) -join ', '
    Write-Output "DUP-TASK #${num}: $list name the same issue; keep one and mark the other done by hand."
}
$all = @($refs.Values | ForEach-Object { $_ } | Select-Object -Unique | Sort-Object)
if ($all.Count -eq 0) { Write-Output 'board-tasks: no open task names a number.'; exit 0 }

# One GraphQL call for every number (an alias per number; a number that is neither comes back null).
$o, $n = $Repo -split '/', 2
$fields = ($all | ForEach-Object { "n${_}: issueOrPullRequest(number: $_) { __typename ... on PullRequest { state merged } ... on Issue { state } }" }) -join ' '
$query = 'query($o: String!, $n: String!) { repository(owner: $o, name: $n) { ' + $fields + ' } }'
$raw = Invoke-GhCall $gh @('api', 'graphql', '-f', "query=$query", '-f', "o=$o", '-f', "n=$n")
if (-not $raw) { Write-Output "board-tasks: can't read GitHub; nothing changed."; exit 2 }
try { $repo_ = ($raw | ConvertFrom-Json).data.repository } catch { $repo_ = $null }
if (-not $repo_) { Write-Output "board-tasks: GitHub's answer has no repository; nothing changed."; exit 2 }

# "done" for one number: a merged PR, or a closed issue. $null when it is neither found.
function Get-State([int] $Number) {
    $node = $repo_."n$Number"
    if (-not $node) { return $null }
    $kind = if ("$($node.__typename)" -eq 'PullRequest') { 'PR' } else { 'issue' }
    $what = if ($kind -eq 'PR') { if ($node.merged) { 'merged' } elseif ("$($node.state)" -eq 'CLOSED') { 'closed unmerged' } else { 'open' } }
    else { if ("$($node.state)" -eq 'CLOSED') { 'closed' } else { 'open' } }
    return [pscustomobject]@{ Number = $Number; Kind = $kind; What = $what; Done = $what -in 'merged', 'closed' }
}

$now = [datetime]::UtcNow.ToString('yyyy-MM-dd HH:mm') + 'Z'
foreach ($t in $tasks) {
    $nums = @($refs[$t.id])
    if ($nums.Count -eq 0) { continue }
    $states = @($nums | ForEach-Object { Get-State $_ })
    if (@($states | Where-Object { $null -eq $_ }).Count -gt 0) { continue }   # a number GitHub doesn't know: not ours to judge
    if (@($states | Where-Object { -not $_.Done -and $_.What -ne 'closed unmerged' }).Count -gt 0) { continue }   # something is still open
    $owner = "$($t.owner)".Trim()
    # A PR closed unmerged is only a loose end while no closed issue or merged PR among the numbers settles the work.
    $settled = @($states | Where-Object { $_.Done }).Count -gt 0
    if (-not $settled -and @($states | Where-Object { -not $_.Done }).Count -gt 0) {
        $bad = @($states | Where-Object { -not $_.Done } | ForEach-Object { "$($_.Kind) #$($_.Number) $($_.What)" })
        Write-Output "BOARD-TASK left $($t.id)$(if ($owner) { " $owner" }): $($bad -join ', '), not merged; its issue is not closed (#$($nums -join ', #'))."
        continue
    }
    $why = ($states | ForEach-Object { "$($_.Kind) #$($_.Number) $($_.What)" }) -join ', '
    Write-Output "BOARD-TASK done $($t.id)$(if ($owner) { " $owner" }): $why$(if (-not $Apply) { ' (dry run)' })"
    if (-not $Apply) { continue }
    $note = "$($t.description)".TrimEnd()
    $note = ($note + $(if ($note) { "`n" } else { '' }) + "board-tasks: $why, $now").Trim()
    try { Invoke-BoardBus 'PATCH' "tasks/$($t.id)" @{ status = 'done'; description = $note } | Out-Null }
    catch { Write-Output "board-tasks: couldn't mark $($t.id) done ($($_.Exception.Message))."; continue }
    # The message follows the mark, so a task that is done is never told twice (and, if the bus fails here, not at all: the line says so).
    if ($owner) {
        try { Invoke-BoardBus 'POST' 'message/direct' @{ from = 'mailbot.lead'; to = $owner; content = "${why}: task $($t.id) is marked done, you're free." } | Out-Null }
        catch { Write-Output "board-tasks: $($t.id) is done, but $owner couldn't be told ($($_.Exception.Message))." }
    }
}
exit 0
