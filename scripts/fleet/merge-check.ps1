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
hand-resolved hunks for review), or, when there are new commits, the files changed since -ReviewedHead.

A rebase (#1078): when -ReviewedHead isn't an ancestor of the head, the head is an UNEDITED rebase when
its tree is exactly `git merge-tree --write-tree --merge-base=<B_old> <reviewed> <B_new>`, with no
conflict, where B_old and B_new are the merge bases of the reviewed commit and the head with main: rule
23's oracle, applied to a rebase. Only content is compared, so a squash, or a rebase followed by merges of
main, is UNEDITED too. A rebase onto a commit that isn't on main (another PR's branch), a conflict
resolved by hand, or any other difference is EDITED and names the files. `git range-diff B_old..reviewed
B_new..head` is printed for review (one line per commit: `=` the same, `!` changed, `<` dropped, `>`
added); it never decides. Needs git 2.40 or later (`--merge-base`). -Rebase is accepted and does nothing:
the rebase rule is tried by itself.

With a conflict (a merge or a rebase) git still writes a tree, with the conflict markers in the conflicted
files: EDITED names every file that differs from that tree, conflicted or not, so a hand edit in another file
is not hidden (#1587). A merge or rebase with a conflict is always EDITED, even when the commit holds the written
tree as it is. A file named for it is left out of REVERTS unless main changed it too (the edit may undo main's work).

Rule 36: it prints `git diff --stat <main>...<head>`, and flags REVERTS when the PR's net change touches
a file that none of the PR's own commits (non-merge commits on the head and not on main) changed. Such a
file can only differ through a merge resolved by hand or a stale branch, which may undo work on main.

Read-only: it fetches the PR head into a private ref, and never checks out, merges or pushes. SHAs go to
git as arguments, never through a shell string.

Exit codes: 0 UNEDITED (and no REVERTS), 1 EDITED or REVERTS, 2 an error (the reviewed commit gone,
git too old for a rebase). -Json prints one object (verdict, kind, reverts, head, reviewed, main, why,
diffstat, rangeDiff, clearable) instead of the text report; kind is merge, rebase or none (the head is
the reviewed commit).

Carrying a clearance forward (the lead's ruling on #717): only review does it, and only for a head this
script reports as clearable (UNEDITED, no REVERTS), with `clear.ps1 -Pr <n> -Sha <head> -Note "unedited
merge of main onto <reviewed>"`, or `-Note "unedited rebase of <reviewed> onto <B_new>"` for a rebase. No workflow writes the status from this script, and an EDITED head gets a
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
    [switch] $Json,
    # Accepted and ignored (#1078): a rebase is recognised by itself.
    [switch] $Rebase
)

# Not 'Stop': in Windows PowerShell that turns any stderr line from git into a terminating error.

function Exit-Error([string] $Why) {
    Write-Output "merge-check: error: $Why"
    exit 2
}

# git with arguments (never a shell string), its stdout as one string; $null when it failed. (A function
# that returns a one-line array hands back a plain string, so callers split with Get-Lines.)
function Invoke-Git([string[]] $Arguments) {
    # Typed: an `if` would unwrap a one-element array to a string, and splatting a string
    # breaks the call (`git version` exited 1, #1160).
    [string[]] $all = if ($RepoDir) { @('-C', $RepoDir) + $Arguments } else { $Arguments }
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

. (Join-Path $PSScriptRoot 'gh-call.ps1')
if ($ReviewedHead -notmatch '^[0-9a-fA-F]{7,40}$') { Exit-Error "-ReviewedHead must be 7 to 40 hex characters" }

if (-not $Head) {
    if ($Pr -le 0) { Exit-Error 'give -Pr (or -Head for a local check)' }
    $gh = if ($env:MERGE_CHECK_GH) { $env:MERGE_CHECK_GH } else { 'gh' }
    # Not $json: PowerShell names ignore case, so that would be the -Json switch (#835).
    $ghEnc = Enter-GhUtf8; try { $prJson = & $gh pr view "$Pr" --repo $Repo --json headRefOid 2>$null; $code = $LASTEXITCODE } finally { Exit-GhUtf8 $ghEnc }
    if ($code -ne 0 -or -not $prJson) { Exit-Error "#$Pr couldn't be read" }
    $Head = "$(($prJson -join "`n" | ConvertFrom-Json).headRefOid)"
    $remote = ($Main -split '/', 2)[0]
    if ($null -eq (Invoke-Git @('fetch', '--quiet', $remote, "+refs/pull/$Pr/head:refs/merge-check/pr-$Pr"))) { Exit-Error "the PR head couldn't be fetched" }
    if ($null -eq (Invoke-Git @('fetch', '--quiet', $remote, (($Main -split '/', 2)[1])))) { Exit-Error "$Main couldn't be fetched" }
    # The reviewed commit, by SHA, when it isn't here: a force-push may have left it reachable only on
    # GitHub (#1078). Fetching needs the full SHA, so a short one is expanded through GitHub first
    # (#1103 review).
    if (-not (Resolve-Commit $ReviewedHead)) {
        $full = $ReviewedHead
        if ($full -notmatch '^[0-9a-fA-F]{40}$') {
            $ghEnc = Enter-GhUtf8; try { $shaOut = & $gh api "repos/$Repo/commits/$ReviewedHead" --jq .sha 2>$null } finally { Exit-GhUtf8 $ghEnc }
            $full = "$shaOut".Trim()
        }
        if ($full -match '^[0-9a-fA-F]{40}$') {
            Invoke-Git @('fetch', '--quiet', $remote, $full) | Out-Null
            if (Resolve-Commit $full) { $ReviewedHead = $full }
        }
    }
}

$headSha = Resolve-Commit $Head
$reviewed = Resolve-Commit $ReviewedHead
$mainSha = Resolve-Commit $Main
if (-not $headSha) { Exit-Error "head $Head isn't in this repository" }
if (-not $reviewed) { Exit-Error "the reviewed commit $ReviewedHead is gone (not here, and it couldn't be fetched: a force-push?); it needs a full review" }
if (-not $mainSha) { Exit-Error "$Main isn't in this repository" }
$short = { param($s) $s.Substring(0, 7) }

# --- Rule 23: walk back from the head through merges of main, or check a rebase (#1078) ---
$verdict = 'UNEDITED'
$why = @()
$rangeDiff = @()
$handEdited = @()   # the files named for a conflicted merge or rebase: REVERTS leaves these out unless main changed them (#1587)
$mainTouched = @()  # the files main changed in the merges and the rebase walked: a hand edit there may undo main's work
$onto = ''
$kind = if ($headSha -eq $reviewed) { 'none' } elseif (Test-Ancestor $reviewed $headSha) { 'merge' } else { 'rebase' }

if ($kind -eq 'rebase') {
    $versionText = if ($env:MERGE_CHECK_GIT_VERSION) { $env:MERGE_CHECK_GIT_VERSION } else { Get-First (Invoke-Git @('version')) }
    if ($versionText -notmatch '(\d+)\.(\d+)') {
        # Unreadable: no telling whether --merge-base works (#1103 review).
        Exit-Error "can't read git's version ('$versionText'); checking a rebase needs git 2.40 or later"
    }
    $gitMajor, $gitMinor = [int]$Matches[1], [int]$Matches[2]
    if ($gitMajor -lt 2 -or ($gitMajor -eq 2 -and $gitMinor -lt 40)) {
        Exit-Error "$versionText is older than 2.40, which checking a rebase needs (git merge-tree --merge-base)"
    }
    $bOld = Get-First (Invoke-Git @('merge-base', $reviewed, $mainSha))
    $bNew = Get-First (Invoke-Git @('merge-base', $headSha, $mainSha))
    if (-not $bOld -or -not $bNew) { Exit-Error "the reviewed commit or the head shares no history with $Main" }
    $onto = $bNew
    # The report: the commit lines only (--no-patch: no patches' differences to compute or to scan,
    # where an inner line could look like a commit line; #1103 review).
    $rdText = Invoke-Git @('range-diff', '--no-color', '--no-patch', "$bOld..$reviewed", "$bNew..$headSha")
    $paired = @()
    foreach ($line in @("$rdText" -split "`n")) {
        if ($line -match '^\s*(\d+|-):\s+(\S+)\s+([=!<>])\s+(\d+|-):\s+(\S+)') {
            $rangeDiff += $line.TrimEnd()
            if ($Matches[3] -in '=', '!') { $paired += $Matches[5] }
        }
    }
    # What the PR's commits sit on: the parent of the oldest head commit that pairs with a reviewed one.
    # On main for a rebase onto main; another PR's tip for a rebase onto its branch.
    $chain = @(Get-Lines (Invoke-Git @('rev-list', '--first-parent', '--reverse', "$bNew..$headSha")))
    $first = $chain | Where-Object { $c = $_; @($paired | Where-Object { $c.StartsWith($_) }).Count -gt 0 } | Select-Object -First 1
    if ($first) {
        $base = Get-First (Invoke-Git @('rev-parse', "$first^"))
        # The commit it was rebased onto, for the report and review's clear.ps1 note: B_new is the
        # newest main merged in, which differs after a rebase and a later merge (#1103 review).
        if ($base) { $onto = $base }
        if ($base -and -not (Test-Ancestor $base $mainSha)) {
            $verdict = 'EDITED'
            $why += "rebased onto $(& $short $base), which isn't on $Main"
        }
    }
    $mt = if ($RepoDir) { @('-C', $RepoDir) } else { @() }
    $expected = @(& git @mt merge-tree --write-tree --name-only --no-messages "--merge-base=$bOld" $reviewed $bNew 2>$null)
    # merge-tree exits 1 on a conflict; anything else is an error, not a hand resolution (#1103 review).
    $mtExit = $LASTEXITCODE
    if ($mtExit -ne 0 -and $mtExit -ne 1) { Exit-Error "git merge-tree failed (exit $mtExit) replaying $(& $short $reviewed) onto $(& $short $bNew)" }
    $conflict = ($mtExit -eq 1)
    $mainTouched += @(Get-Lines (Invoke-Git @('diff', '--name-only', $bOld, $bNew)))
    $expectedTree = if ($expected.Count -gt 0) { "$($expected[0])".Trim() } else { '' }
    $actualTree = Get-First (Invoke-Git @('rev-parse', "$headSha^{tree}"))
    if ($conflict) {
        $verdict = 'EDITED'
        $conflicted = @($expected | Select-Object -Skip 1 | Where-Object { $_ } | Sort-Object -Unique -CaseSensitive)
        # merge-tree writes a tree on a conflict too (markers in the conflicted files): every file that differs
        # from it is a hand edit, conflicted or not (#1587).
        $files = @(if ($expectedTree) { Get-Lines (Invoke-Git @('diff', '--name-only', $expectedTree, $headSha)) })
        $named = @($files + $conflicted | Sort-Object -Unique -CaseSensitive)
        $handEdited += $named
        $extra = @($named | Where-Object { $conflicted -cnotcontains $_ })
        $more = if ($extra.Count -gt 0) { " (conflicted: $($conflicted -join ', '))" } else { '' }
        $why += "rebase: replaying $(& $short $reviewed) onto $(& $short $bNew) has conflicts, resolved by hand in: $($named -join ', ')$more"
    } elseif (-not $expectedTree -or $expectedTree -ne $actualTree) {
        $verdict = 'EDITED'
        $files = if ($expectedTree) { @(Get-Lines (Invoke-Git @('diff', '--name-only', $expectedTree, $headSha))) } else { @() }
        $why += "rebase: files that differ from the mechanical rebase of $(& $short $reviewed) onto $(& $short $bNew): $($files -join ', ')"
    }
}

$cur = if ($kind -eq 'rebase') { $reviewed } else { $headSha }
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
    # merge-tree exits 1 on a conflict, but still writes a tree (markers in the conflicted files) and lists the
    # conflicted files after it. No unedited merge exists then, so it was resolved by hand: every file that
    # differs from the written tree is named, not only the conflicted ones (#1587).
    $mt = if ($RepoDir) { @('-C', $RepoDir) } else { @() }
    $mtOut = @(& git @mt merge-tree --write-tree --name-only --no-messages $mine $theirs 2>$null)
    $mtExit = $LASTEXITCODE
    $expectedTree = if (($mtExit -eq 0 -or $mtExit -eq 1) -and $mtOut.Count -gt 0) { "$($mtOut[0])".Trim() } else { '' }
    $conflicted = @(if ($mtExit -eq 1) { $mtOut | Select-Object -Skip 1 | Where-Object { $_ } | Sort-Object -Unique -CaseSensitive })
    $actualTree = Get-First (Invoke-Git @('rev-parse', "$cur^{tree}"))
    # A conflict is EDITED even when the commit holds merge-tree's tree as written (markers and all): someone
    # has to look at it (#1587).
    if (-not $expectedTree -or $expectedTree -ne $actualTree -or $mtExit -eq 1) {
        $verdict = 'EDITED'
        $mbase = Get-First (Invoke-Git @('merge-base', $mine, $theirs))
        if ($mbase) { $mainTouched += @(Get-Lines (Invoke-Git @('diff', '--name-only', $mbase, $theirs))) }
        $files = @(if ($expectedTree) { Get-Lines (Invoke-Git @('diff', '--name-only', $expectedTree, $cur)) })
        if ($mtExit -ne 1) {
            $note = "hand-edited files: $($files -join ', ')"
        } else {
            $named = @($files + $conflicted | Sort-Object -Unique -CaseSensitive)
            $handEdited += $named
            $more = if (@($named | Where-Object { $conflicted -cnotcontains $_ }).Count -gt 0) { " (conflicted: $($conflicted -join ', '))" } else { '' }
            $note = "the merge had conflicts, resolved by hand in: $($named -join ', ')$more"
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
# Case-sensitive, like the dedupe above. A hand-edited file stays here when main changed it: the edit may undo main's work.
$reverts = @($net | Where-Object { $_ -and ($own -cnotcontains $_) -and (($handEdited -cnotcontains $_) -or ($mainTouched -ccontains $_)) })

$ok = ($verdict -eq 'UNEDITED' -and $reverts.Count -eq 0)
if ($Json) {
    [pscustomobject]@{
        verdict = $verdict; kind = $kind; reverts = @($reverts); head = $headSha; reviewed = $reviewed; main = $mainSha
        why = @($why); diffstat = @($stat); rangeDiff = @($rangeDiff); clearable = $ok
    } | ConvertTo-Json -Depth 4 -Compress
    if ($ok) { exit 0 } else { exit 1 }
}

Write-Output "merge-check: head $(& $short $headSha), reviewed $(& $short $reviewed), $Main $(& $short $mainSha)"
$verdictText = if ($kind -eq 'rebase' -and $verdict -eq 'UNEDITED') { "UNEDITED (rebase onto $(& $short $onto))" } else { $verdict }
Write-Output "rule 23: $verdictText"
foreach ($w in $why) { Write-Output "  $w" }
if ($rangeDiff.Count -gt 0) {
    Write-Output "range-diff (for review; it doesn't decide):"
    foreach ($line in $rangeDiff) { Write-Output "  $($line.Trim())" }
}
Write-Output "rule 36: git diff --stat $Main...head"
foreach ($line in $stat) { Write-Output "  $line" }
if ($reverts.Count -gt 0) {
    Write-Output "REVERTS: changed against main, but by none of the PR's own commits (a merge resolved by hand or a stale branch): $($reverts -join ', ')"
}

if ($verdict -eq 'UNEDITED' -and $reverts.Count -eq 0) { exit 0 }
exit 1
