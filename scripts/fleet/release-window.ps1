# Whether the fixes-only release window is open (#1018, #1072), for merge.ps1 and auto-queue.ps1, which
# dot-source this and define Invoke-Gh first. Open when RELEASE_WINDOW is 1 (the repo variable, which the
# auto-queue workflow passes) or an open issue carries the `release-window` label. auto-queue works it
# out once per run and sets RELEASE_WINDOW_KNOWN=1, so merge.ps1 takes RELEASE_WINDOW as the answer
# instead of asking gh again for every PR. An answer gh can't give counts as open: refusing a feature PR
# for a while is safe, letting it in isn't.
# $true or $false as the variable and gh say, or $null when gh couldn't say (#2195: auto-queue keeps an armed PR as
# it is on a failed list call; every other caller treats the unknown as open, through Test-ReleaseWindow).
function Get-ReleaseWindow([string] $Repo) {
    if ("$env:RELEASE_WINDOW".Trim() -eq '1') { return $true }
    if ("$env:RELEASE_WINDOW_KNOWN".Trim() -eq '1') { return $false }
    $out = Invoke-Gh @('issue', 'list', '--repo', $Repo, '--label', 'release-window', '--state', 'open',
        '--limit', '1', '--json', 'number', '--jq', 'length')
    # The count is the last line; anything else gh prints (an update notice) is ignored.
    $last = "$out".Trim() -split "`r?`n" | Select-Object -Last 1
    $count = 0
    if (-not [int]::TryParse("$last".Trim(), [ref] $count)) {
        Write-Host "release window: couldn't tell whether it's open (the release-window issue list failed); treating it as open."
        return $null
    }
    return $count -gt 0
}
function Test-ReleaseWindow([string] $Repo) {
    $open = Get-ReleaseWindow $Repo
    return $null -eq $open -or $open
}
