<#
.SYNOPSIS
Review's clearance of one commit (#690), shared by merge.ps1 and auto-queue.ps1.

.DESCRIPTION
Review clears a head by setting the commit status `mailbot-review/cleared` to success on that exact SHA.
Only a token with write access to the repository can set a commit status, so, unlike a comment on this
public repository, nobody else can fake one. It belongs to the commit, so a push needs a new one.

Dot-source this file. It needs Invoke-Gh (gh's stdout, or $null when gh fails) in the caller's scope.
#>

$ReviewStatusContext = 'mailbot-review/cleared'

# When review cleared $Head, as a UTC DateTime, or $null when it hasn't: the newest
# mailbot-review/cleared status on the commit must be success and, when $Account is given, set by it.
function Get-ReviewClearance([string] $Repo, [string] $Head, [string] $Account) {
    $raw = Invoke-Gh @('api', "repos/$Repo/commits/$Head/statuses?per_page=100")
    if (-not $raw) { return $null }
    # Newest first; the newest one for the context decides (a later failure takes a clearance back).
    foreach ($s in ($raw | ConvertFrom-Json)) {
        if ($s.context -ne $ReviewStatusContext) { continue }
        if ($s.state -ne 'success') { return $null }
        if ($Account -and "$($s.creator.login)" -ne $Account) { return $null }
        return ([datetime]$s.created_at).ToUniversalTime()
    }
    return $null
}

$QaStatusContext = 'mailbot-qa/passed'

# When QA passed $Head (#762), as @{ At; Level }, or $null: the newest mailbot-qa/passed status on the
# commit must be success and, when $Account is given, set by it. Like review's clearance, it belongs to
# the commit QA tested, so it can't pass a head QA never saw (rule 100).
function Get-QaPass([string] $Repo, [string] $Head, [string] $Account) {
    $raw = Invoke-Gh @('api', "repos/$Repo/commits/$Head/statuses?per_page=100")
    if (-not $raw) { return $null }
    foreach ($s in ($raw | ConvertFrom-Json)) {
        if ($s.context -ne $QaStatusContext) { continue }
        if ($s.state -ne 'success') { return $null }
        if ($Account -and "$($s.creator.login)" -ne $Account) { return $null }
        return @{ At = ([datetime]$s.created_at).ToUniversalTime(); Level = "$($s.description)" }
    }
    return $null
}
