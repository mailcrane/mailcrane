<#
.SYNOPSIS
Which project board an issue or pull request belongs on (#1015): the app board or the fleet board.

.DESCRIPTION
Dot-source it. Two boards, both org projects of mailcrane, found by title (never by number):
- "Mailcrane" (the app board): the app and what it needs: core, Android, user docs and the website.
- "Mailcrane fleet" (the fleet board): the pipeline: CI and workflows, fleet scripts, the seats' roles
  and docs/fleet.md.

The fleet board is for how the fleet works; the app board is for what ships to users (the lead, 29 Nov).
So first, anything on the alpha path stays on the app board, whatever its labels: a milestone (m0-m8), an item listed on the alpha checklist (#917), a release
item ($ReleaseItems), a PR that closes one of those, or a PR that touches release.yml. Then `area:ci` puts an issue or pull request on the fleet
board, whatever else it's labelled (the AC: no other area:ci item on the app board). Otherwise a pull request goes by its changed files: on the fleet board
when every file is pipeline work (Test-PipelinePath; changelog fragments don't count either way), else
on the app board; with no file list (unknown), it goes by its labels, as an issue does.

An issue goes by its labels: `area:ci` (above); `fleet` with `area:docs` also puts it on the fleet board when
its body names a pipeline path (docs/fleet.md, .claude/agents/, scripts/fleet/, .github/) and it has no
app label (`area:core`, `area:android`). Everything else is on the app board.

Pure functions, no GitHub calls: board-sync.ps1, project-sync.ps1 and pr-sweep.ps1 share them.
#>

$AppBoardTitle = 'Mailcrane'
$FleetBoardTitle = 'Mailcrane fleet'
# The alpha checklist's issue, and release items that stay on the app board even when they're not listed
# there yet (#70 release signing, #1017 versionCode, #1018 versioning).
$AlphaChecklistIssue = 917
$ReleaseItems = @(70, 1017, 1018)

# The issue and PR numbers on the alpha path: every #N on the alpha checklist's body, and $ReleaseItems.
function Get-AlphaNumbers([string] $ChecklistBody) {
    $set = @{}
    foreach ($m in [regex]::Matches("$ChecklistBody", '#(\d+)\b')) { $set[[int]$m.Groups[1].Value] = $true }
    foreach ($n in $ReleaseItems) { $set[[int]$n] = $true }
    return $set
}

# Pipeline work: CI and workflows, fleet scripts and their tests, the seats' roles, the fleet's own
# docs, the CI helper scripts at scripts/*.py and xtask (the CI driver). Paths use forward slashes.
function Test-PipelinePath([string] $Path) {
    return $Path -match '^(\.github/|scripts/fleet/|\.claude/agents/|xtask/)' -or
        $Path -match '^scripts/[^/]+\.py$' -or $Path -eq 'docs/fleet.md'
}

# 'fleet' or 'app' for one issue or pull request: $Labels (names), $Files (changed paths, or $null when
# unknown or for an issue), $Body (an issue's text), $AlphaPath (whether it's on the alpha path:
# Get-AlphaNumbers has it, or it's a PR closing an issue that does), $Milestone (its milestone's title).
function Get-ItemBoard([string[]] $Labels, $Files = $null, [string] $Body = '', [bool] $AlphaPath = $false, [string] $Milestone = '') {
    $labels = @($Labels)
    # What ships stays on the app board, first: the alpha path ($AlphaPath: on #917, a release item, or a
    # PR closing one), a milestone, or a PR touching release.yml.
    if ($AlphaPath) { return 'app' }
    # The milestone (m0-m8) comes first (#1079: the mN labels are gone); an mN label that a CONFLICT left counts too.
    if ($Milestone -match '^m[0-8]$') { return 'app' }
    if (@($labels | Where-Object { $_ -match '^m[0-8]$' }).Count -gt 0) { return 'app' }
    if ($null -ne $Files -and @(@($Files) | Where-Object { $_ -eq '.github/workflows/release.yml' }).Count -gt 0) { return 'app' }
    # area:ci first, for issues and pull requests alike: no area:ci item is on the app board (#1015's
    # AC), even one also labelled for the app (a PR that touches a workflow and core code gets both).
    if ($labels -contains 'area:ci') { return 'fleet' }
    if ($null -ne $Files) {
        $counted = @(@($Files) | Where-Object { $_ -and $_ -notlike 'docs/changelog.d/*' })
        if ($counted.Count -gt 0) {
            if (@($counted | Where-Object { -not (Test-PipelinePath $_) }).Count -eq 0) { return 'fleet' }
            return 'app'
        }
    }
    if ($labels -contains 'area:core' -or $labels -contains 'area:android') { return 'app' }
    if ($labels -contains 'fleet' -and $labels -contains 'area:docs' -and
        "$Body" -match '(docs/fleet\.md|\.claude/agents|scripts/fleet/|\.github/)') { return 'fleet' }
    return 'app'
}
