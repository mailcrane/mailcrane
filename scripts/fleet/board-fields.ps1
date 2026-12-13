<#
.SYNOPSIS
Which Phase value board-sync.ps1 sets on the app board (#1064, gap D of #1062). Gap E (Priority from a P label)
is dropped: the repository has no P1..P4 labels, and the lead won't add a labelling scheme nobody uses. The
Priority field is never read, set or cleared here.

.DESCRIPTION
Dot-sourced by board-sync.ps1 and its test. Pure.
- Phase: the repository milestone m3..m8 -> M3..M8; else the `post-1.0` label -> post-1.0; else empty.
Get-FieldPlan lists, for each item on the app board, a `field` action when the wanted Phase differs from the
present one. It never clears: a Phase set by hand stays when no milestone or label maps one. The fleet board has no Phase. The actions come after the Status and
Seat plan, so a run capped by -MaxWrites may reach them only later. Numbers in -Skip (the plan still changes
them) wait for the next run.
#>
function Get-WantedFields($Content) {
    $labels = @($Content.labels.nodes | ForEach-Object { $_.name })
    $phase = $null
    $ms = "$($Content.milestone.title)"
    if ($ms -match '^[mM]([3-8])$') { $phase = "M$($Matches[1])" }
    elseif ($labels -contains 'post-1.0') { $phase = 'post-1.0' }
    return @{ Phase = $phase }
}

function Get-FieldPlan([object[]] $AppItems, [hashtable] $Skip = @{}) {
    $plan = [System.Collections.Generic.List[object]]::new()
    foreach ($it in @($AppItems)) {
        if (-not $it -or -not $it.Content -or $Skip.ContainsKey([int]$it.Number)) { continue }
        $want = Get-WantedFields $it.Content
        $now = if ($it.Fields -and $it.Fields.Phase) { "$($it.Fields.Phase)" } else { $null }
        if ($want.Phase -and $want.Phase -ne $now) {
            $plan.Add(@{ Kind = 'field'; Board = 'app'; Number = [int]$it.Number; ItemId = $it.ItemId; Field = 'Phase'; Value = $want.Phase
                Why = 'from the milestone or post-1.0 label' })
        }
        # Nothing maps: the Phase stays, whatever set it (project-sync.ps1 -Phase by hand; review of #2126).
    }
    return , $plan.ToArray()
}