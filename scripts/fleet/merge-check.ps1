<#
.SYNOPSIS
Answers two questions the lead and review used to check by hand (#717): is this PR head just an unedited
merge of main onto the commit review cleared (rule 23)? And does its real diff match what it changes
(rule 36)?

.DESCRIPTION
UNEDITED: walking back from the head, every commit until -ReviewedHead is a merge whose first parent
leads back to -ReviewedHead, whose second parent is on main (main's tip or an ancestor), and whose tree is
exactly `git merge-tree --write-tree <first parent> <second parent>`. Several merges of main in a row are
walked one by one. A crafted merge with the right parents but another tree is EDITED: the tree
comparison decides, not the commit message.

EDITED: anything else. It names the files that differ from what an unedited merge would give (the
hand-resolved hunks for review), or, when there are new commits or a rebase, the files changed since
-ReviewedHead.

Rule 36: it prints `git diff --stat <main>...<head>`, and flags REVERTS when the PR's net change touches
a file that none of the PR's own commits (non-merge commits on the head and not on main) changed. Such a
file can only differ through a merge resolved by hand or a stale branch, which may undo work on main.

Read-only: it fetches the PR head into a private ref, and never checks out, merges or pushes. SHAs go to
git as arguments, never through a shell string.

Exit codes: 0 UNEDITED (and no REVERTS), 1 EDITED or REVERTS, 2 an error. -Json prints one object
(verdict, reverts, head, reviewed, main, why, diffstat, clearable) instead of the text report.

Carrying a clearance forward (the lead's ruling on #717): only review does it, and only for a head this
script reports as clearable (UNEDITED, no REVERTS), with `clear.ps1 -Pr <n> -Sha <head> -Note "unedited
merge of main onto <reviewed>"`. No workflow writes the status from this script, and an EDITED head gets a
fresh review.

.EXAMPLE
scripts/fleet/merge-check.ps1 -Pr 693 -ReviewedHead 9835575

.EXAMPLE
scripts/fleet/merge-check.ps1 -Pr 833 -ReviewedHead f771eff -Main origin/website
For a PR into the website branch: -Main is the base it compares against and fetches.
#>
[CmdletBinding(PositionalBinding = $false)]
param(
    [int] $Pr,
    [Parameter(Mandatory)] [string] $ReviewedHead,
    [string] $Main = 'origin/main',
    [string] $Repo = 'mailcrane/mailcrane',
    # For the tests: the head to check (skips gh and the fetch), and the repository to run git in.
    [string] $Head,
    [string] $RepoDir,
    # One JSON object on stdout instead of the text report, for review's routine (#717).
    [switch] $Json
)

# Not 'Stop': in Windows PowerShell that turns any stderr line from git into a terminating error.

function Exit-Error([string] $Why) {
    Write-Output "merge-check: error: $Why"
    exit 2
}

# git with arguments (never a shell string), its stdout as one string; $null when it failed. (A function
# that returns a one-line array hands back a plain string, so callers split with Get-Lines.)
function Invoke-Git([string[]] $Arguments) {
    $all = if ($RepoDir) { @('-C', $RepoDir) + $Arguments } else { $Arguments }
    $out = & git @all 2>$null
    if ($LASTEXITCODE -ne 0) { return $null }
    return (@($out) -join "`n")
}

function Get-Lines($Text) { @("$Text" -split "`n" | ForEach-Object { $_.Trim() } | Where-Object { $_ }) }
function Get-First($Text) { $l = @(Get-Lines $Text); if ($l.Count -gt 0) { [string]$l[0] } else { '' } }

function Resolve-Commit([string] $Rev) {
    $sha = Get-First (Invoke-Git @('rev-parse', '--verify', '--quiet', "$Rev^{commit}"))
    if (-not $sha) { return $null }
    return $sha
}

function Test-Ancestor([string] $A, [string] $B) {
    $all = if ($RepoDir) { @('-C', $RepoDir, 'merge-base', '--is-ancestor', $A, $B) } else { @('merge-base', '--is-ancestor', $A, $B) }
    & git @all 2>$null
    return ($LASTEXITCODE -eq 0)
}

if ($ReviewedHead -notmatch '^[0-9a-fA-F]{7,40}$') { Exit-Error "-ReviewedHead must be 7 to 40 hex characters" }

if (-not $Head) {
    if ($Pr -le 0) { Exit-Error 'give -Pr (or -Head for a local check)' }
    $gh = if ($env:MERGE_CHECK_GH) { $env:MERGE_CHECK_GH } else { 'gh' }
    # Not $json: PowerShell names ignore case, so that would be the -Json switch (#835).
    $prJson = & $gh pr view "$Pr" --repo $Repo --json headRefOid 2>$null
    if ($LASTEXITCODE -ne 0 -or -not $prJson) { Exit-Error "#$Pr couldn't be read" }
    $Head = "$(($prJson -join "`n" | ConvertFrom-Json).headRefOid)"
    $remote = ($Main -split '/', 2)[0]
    if ($null -eq (Invoke-Git @('fetch', '--quiet', $remote, "+refs/pull/$Pr/head:refs/merge-check/pr-$Pr"))) { Exit-Error "the PR head couldn't be fetched" }
    if ($null -eq (Invoke-Git @('fetch', '--quiet', $remote, (($Main -split '/', 2)[1])))) { Exit-Error "$Main couldn't be fetched" }
}

$headSha = Resolve-Commit $Head
$reviewed = Resolve-Commit $ReviewedHead
$mainSha = Resolve-Commit $Main
if (-not $headSha) { Exit-Error "head $Head isn't in this repository" }
if (-not $reviewed) { Exit-Error "reviewed commit $ReviewedHead isn't in this repository (fetch it first)" }
if (-not $mainSha) { Exit-Error "$Main isn't in this repository" }
$short = { param($s) $s.Substring(0, 7) }

# --- Rule 23: walk back from the head through merges of main ---
$verdict = 'UNEDITED'
$why = @()
$cur = $headSha
$steps = 0
while ($cur -ne $reviewed) {
    $steps++
    if ($steps -gt 50) { $verdict = 'EDITED'; $why += 'more than 50 merges between the head and the reviewed commit'; break }
    $parents = @((Get-First (Invoke-Git @('rev-list', '--parents', '-n', '1', $cur))) -split ' ' | Where-Object { $_ } | Select-Object -Skip 1)
    if ($parents.Count -ne 2) {
        $verdict = 'EDITED'
        $files = @(Get-Lines (Invoke-Git @('diff', '--name-only', $reviewed, $headSha)))
        $why += "$(& $short $cur) isn't a merge of main (new commits or a rebase since $(& $short $reviewed)); files changed since then: $($files -join ', ')"
        break
    }
    $mine, $theirs = $parents
    if (-not (Test-Ancestor $theirs $mainSha)) {
        $verdict = 'EDITED'
        $why += "merge $(& $short $cur)'s second parent $(& $short $theirs) isn't on $Main"
        break
    }
    if (-not (Test-Ancestor $reviewed $mine)) {
        $verdict = 'EDITED'
        $why += "merge $(& $short $cur)'s first parent $(& $short $mine) doesn't lead back to $(& $short $reviewed)"
        break
    }
    # merge-tree exits 1 on a conflict; then no unedited merge exists, so it was resolved by hand.
    $expectedTree = Get-First (Invoke-Git @('merge-tree', '--write-tree', $mine, $theirs))
    $actualTree = Get-First (Invoke-Git @('rev-parse', "$cur^{tree}"))
    if (-not $expectedTree -or $expectedTree -ne $actualTree) {
        $verdict = 'EDITED'
        $files = if ($expectedTree) { @(Get-Lines (Invoke-Git @('diff', '--name-only', $expectedTree, $cur))) } else { @() }
        if ($expectedTree) {
            $note = "hand-edited files: $($files -join ', ')"
        } else {
            # On a conflict merge-tree exits 1 and prints the tree, then the conflicted files.
            $mt = if ($RepoDir) { @('-C', $RepoDir) } else { @() }
            $conflicted = @(& git @mt merge-tree --write-tree --name-only --no-messages $mine $theirs 2>$null |
                    Select-Object -Skip 1 | Where-Object { $_ } | Sort-Object -Unique)
            $note = "the merge had conflicts, resolved by hand in: $($conflicted -join ', ')"
        }
        $why += "merge $(& $short $cur) differs from an unedited merge of $(& $short $mine) and $(& $short $theirs); $note"
        break
    }
    $cur = $mine
}

# --- Rule 36: the real diff, and files changed only through merges ---
$baseSha = Get-First (Invoke-Git @('merge-base', $mainSha, $headSha))
if (-not $baseSha) { Exit-Error "$Main and the head share no history" }
$stat = @(Get-Lines (Invoke-Git @('diff', '--stat', "$baseSha...$headSha")))
$net = @(Get-Lines (Invoke-Git @('diff', '--name-only', $baseSha, $headSha)))
$own = @(Get-Lines (Invoke-Git @('log', '--no-merges', '--format=', '--name-only', $headSha, "^$mainSha")) | Sort-Object -Unique)
$reverts = @($net | Where-Object { $_ -and ($own -notcontains $_) })

$ok = ($verdict -eq 'UNEDITED' -and $reverts.Count -eq 0)
if ($Json) {
    [pscustomobject]@{
        verdict = $verdict; reverts = @($reverts); head = $headSha; reviewed = $reviewed; main = $mainSha
        why = @($why); diffstat = @($stat); clearable = $ok
    } | ConvertTo-Json -Depth 4 -Compress
    if ($ok) { exit 0 } else { exit 1 }
}

Write-Output "merge-check: head $(& $short $headSha), reviewed $(& $short $reviewed), $Main $(& $short $mainSha)"
Write-Output "rule 23: $verdict"
foreach ($w in $why) { Write-Output "  $w" }
Write-Output "rule 36: git diff --stat $Main...head"
foreach ($line in $stat) { Write-Output "  $line" }
if ($reverts.Count -gt 0) {
    Write-Output "REVERTS: changed against main, but by none of the PR's own commits (a merge resolved by hand or a stale branch): $($reverts -join ', ')"
}

if ($verdict -eq 'UNEDITED' -and $reverts.Count -eq 0) { exit 0 }
exit 1
