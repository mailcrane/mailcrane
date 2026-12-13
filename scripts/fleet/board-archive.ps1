<#
.SYNOPSIS
Which Done items board-sync.ps1 archives (#1064, gap B of #1062). Dot-sourced by it and its test.

.DESCRIPTION
Get-ArchivePlan is pure: an item is archived when its Status is Done, its issue or PR is closed or merged,
and that happened more than -Days (14) days before -Now. An open item, a Status that isn't Done yet (the
run that sets Done comes first; a later run archives), and an item with no closedAt are never archived.
Archived items stay searchable on the board. An item already archived is skipped (the items list still returns archived ones). Items in -Skip (numbers the plan still changes, on either board) wait one run. The caller holds the write behind -Archive.
#>
function Get-ArchivePlan([hashtable] $Boards, [datetime] $Before, [hashtable] $Skip = @{}) {
    $plan = [System.Collections.Generic.List[object]]::new()
    foreach ($b in @('app', 'fleet')) {
        foreach ($it in @($Boards[$b])) {
            if (-not $it -or $it.IsArchived -or $it.Status -ne 'Done' -or $Skip.ContainsKey([int]$it.Number)) { continue }
            $c = $it.Content
            if (-not $c -or "$($c.state)" -eq '' -or "$($c.state)" -eq 'OPEN') { continue }
            $at = $it.ClosedAt
            if ($null -eq $at -or $at -ge $Before) { continue }
            $plan.Add(@{ Kind = 'archive'; Board = $b; Number = [int]$it.Number; ItemId = $it.ItemId
                Why = "Done, closed $($at.ToString('yyyy-MM-dd'))" })
        }
    }
    return , $plan.ToArray()
}
