<#
.SYNOPSIS
Tests merge-check.ps1 (#717) on a scratch git repository: a clean merge of main is UNEDITED, a hand-edited
merge is EDITED and names its file, two merges in a row are walked, a crafted merge
with the right parents but another tree is EDITED, and a branch that undoes a main commit through a merge
is flagged REVERTS. A rebase (#1078) is checked against the mechanical rebase (`merge-tree --merge-base`):
clean, squashed or followed by a merge of main it's UNEDITED; with a hand-resolved conflict, an extra
change, a dropped commit or onto another PR's branch it's EDITED.

.EXAMPLE
scripts/fleet/merge-check.test.ps1
Prints one line per check and exits 0, or 1 when any check failed.
#>
. (Join-Path $PSScriptRoot 'git-clean-env.ps1')
$null = Clear-GitEnv   # a hook's GIT_DIR and friends would send this test's git calls to the real repository (#2392)
$check = Join-Path $PSScriptRoot 'merge-check.ps1'
$repo = Join-Path ([IO.Path]::GetTempPath()) "merge-check-test-$PID"
$failed = 0
function Check([bool] $ok, [string] $what) {
    if ($ok) { Write-Output "ok   $what" } else { Write-Output "FAIL $what"; $script:failed++ }
}
function G { $out = & git -C $repo @args 2>$null; if ($LASTEXITCODE -ne 0) { throw "git $args failed" }; $out }
function Write-File([string] $Name, [string] $Text) { Set-Content -LiteralPath (Join-Path $repo $Name) -Value $Text -Encoding ascii -NoNewline }
function Commit([string] $Message) { G add -A | Out-Null; G commit -q -m $Message | Out-Null; "$(G rev-parse HEAD)".Trim() }
function Run([string] $Head, [string] $Reviewed, [string] $Main = 'main') {
    $out = & powershell.exe -NoProfile -ExecutionPolicy Bypass -File $check -Head $Head -ReviewedHead $Reviewed -Main $Main -RepoDir $repo 2>&1
    [pscustomobject]@{ Code = $LASTEXITCODE; Out = ($out -join "`n") }
}

New-Item -ItemType Directory -Force $repo | Out-Null
try {
    G init -q -b main | Out-Null
    G config user.email 'test@example.org' | Out-Null
    G config user.name 'test' | Out-Null
    G config commit.gpgsign false | Out-Null
    Write-File 'a.txt' "one`n"; Write-File 'b.txt' "bee`n"; Write-File 'shared.txt' "line 1`nline 2`n"
    $root = Commit 'root'

    # The PR branch, reviewed at $reviewed.
    G switch -q -c pr | Out-Null
    Write-File 'pr.txt' "the pr`n"
    $reviewed = Commit 'pr work'

    # main moves on, touching a different file.
    G switch -q main | Out-Null
    Write-File 'b.txt' "bee two`n"
    $main1 = Commit 'main 1'

    # 1. A clean merge of main into the branch: UNEDITED.
    G switch -q pr | Out-Null
    G merge -q --no-edit main | Out-Null
    $clean = "$(G rev-parse HEAD)".Trim()
    $r = Run $clean $reviewed
    Check ($r.Code -eq 0 -and $r.Out -match 'rule 23: UNEDITED') 'a clean merge of main is UNEDITED (exit 0)'
    Check ($r.Out -notmatch 'REVERTS') 'a clean merge flags no REVERTS'

    # 2. A second merge of main on top: the chain is walked, still UNEDITED.
    G switch -q main | Out-Null
    Write-File 'a.txt' "one two`n"
    $main2 = Commit 'main 2'
    G switch -q pr | Out-Null
    G merge -q --no-edit main | Out-Null
    $twice = "$(G rev-parse HEAD)".Trim()
    $r = Run $twice $reviewed
    Check ($r.Code -eq 0 -and $r.Out -match 'rule 23: UNEDITED') 'two merges of main in a row are UNEDITED'

    # 3. A merge whose result was edited by hand (amended): EDITED, naming the file.
    Write-File 'pr.txt' "the pr, edited in the merge`n"
    G add -A | Out-Null
    G commit -q --amend --no-edit | Out-Null
    $edited = "$(G rev-parse HEAD)".Trim()
    $r = Run $edited $reviewed
    Check ($r.Code -eq 1 -and $r.Out -match 'rule 23: EDITED' -and $r.Out -match 'hand-edited files: pr\.txt') 'a hand-edited merge is EDITED and names pr.txt'

    # 4. A crafted merge: the right parents, but another tree (commit-tree on an edited tree).
    $tree = "$(G rev-parse "$edited^{tree}")".Trim()
    $crafted = "$(G commit-tree $tree -p $clean -p $main2 -m 'Merge branch main')".Trim()
    $r = Run $crafted $reviewed
    Check ($r.Code -eq 1 -and $r.Out -match 'rule 23: EDITED') 'right parents but another tree is EDITED'

    # 5. A clean rebase instead of a merge (#1078): UNEDITED, like the mechanical rebase.
    G switch -q -c rebased $reviewed | Out-Null
    G rebase -q main | Out-Null
    $rebased = "$(G rev-parse HEAD)".Trim()
    $r = Run $rebased $reviewed
    Check ($r.Code -eq 0 -and $r.Out -match 'rule 23: UNEDITED \(rebase onto') "a clean rebase is UNEDITED (got: $($r.Out))"

    # 6. A new commit after review: EDITED, listing its file.
    G switch -q -c newwork $clean | Out-Null
    Write-File 'extra.txt' "more`n"
    $newwork = Commit 'more work'
    $r = Run $newwork $reviewed
    Check ($r.Code -eq 1 -and $r.Out -match 'extra\.txt') 'a new commit after review is EDITED and lists its file'

    # 7. A merge whose second parent isn't on main: EDITED.
    G switch -q -c side $root | Out-Null
    Write-File 'side.txt' "side`n"
    $side = Commit 'side branch'
    G switch -q -c pr-side $reviewed | Out-Null
    G merge -q --no-edit side | Out-Null
    $notmain = "$(G rev-parse HEAD)".Trim()
    $r = Run $notmain $reviewed
    Check ($r.Code -eq 1 -and $r.Out -match "isn't on main") "a merge of a branch that isn't main is EDITED"

    # 8. REVERTS: a merge resolved by taking the branch's old shared.txt, undoing main's change to it.
    G switch -q main | Out-Null
    Write-File 'shared.txt' "line 1 fixed on main`nline 2`n"
    $main3 = Commit 'main fixes shared'
    G switch -q -c stale $reviewed | Out-Null
    G merge -q --no-commit main 2>$null | Out-Null
    G checkout $reviewed -- shared.txt | Out-Null
    G commit -q --no-edit | Out-Null
    $stale = "$(G rev-parse HEAD)".Trim()
    $r = Run $stale $reviewed
    Check ($r.Code -eq 1 -and $r.Out -match 'REVERTS: .*shared\.txt') 'a merge that undoes a main change is flagged REVERTS'

    # R1. Rebases (#1078). R: two commits on main 1; main has moved on to main 3 since.
    G switch -q -c r2 $main1 | Out-Null
    Write-File 'r1.txt' "r one`n"
    $rOne = Commit 'r one'
    Write-File 'c.txt' "see`n"
    $rTwo = Commit 'r two'
    $json = { param($h, $rv) & powershell.exe -NoProfile -ExecutionPolicy Bypass -File $check -Head $h -ReviewedHead $rv -Main main -RepoDir $repo -Json 2>$null | ConvertFrom-Json }

    # A clean rebase of both commits onto the newer main.
    G switch -q -c rA $rTwo | Out-Null
    G rebase -q main | Out-Null
    $rA = "$(G rev-parse HEAD)".Trim()
    $r = Run $rA $rTwo
    Check ($r.Code -eq 0 -and $r.Out -match 'rule 23: UNEDITED \(rebase onto') "R1 a clean rebase of two commits is UNEDITED (got: $($r.Out))"
    Check ($r.Out -match 'range-diff' -and $r.Out -match "=\s+2:\s+\S+\s+r two") 'R1 the range-diff report shows the commits as the same'
    $j = & $json $rA $rTwo
    Check ($j.kind -eq 'rebase' -and $j.verdict -eq 'UNEDITED' -and $j.clearable -eq $true -and @($j.rangeDiff).Count -eq 2) '-Json: a clean rebase: kind rebase, clearable, two range-diff lines'

    # The same rebase with -Rebase, accepted and changing nothing.
    $out = & powershell.exe -NoProfile -ExecutionPolicy Bypass -File $check -Head $rA -ReviewedHead $rTwo -Main main -RepoDir $repo -Rebase 2>&1
    Check ($LASTEXITCODE -eq 0 -and ($out -join ' ') -match 'UNEDITED') '-Rebase is accepted as a no-op'

    # A rebase plus one extra change in a rebased commit: EDITED, naming the file.
    Write-File 'c.txt' "see, and more`n"
    G add -A | Out-Null
    G commit -q --amend --no-edit | Out-Null
    $rC = "$(G rev-parse HEAD)".Trim()
    $r = Run $rC $rTwo
    Check ($r.Code -eq 1 -and $r.Out -match 'differ from the mechanical rebase' -and $r.Out -match 'c\.txt') "R2 a rebase with an extra change is EDITED and names c.txt (got: $($r.Out))"

    # A squash of both commits into one, the same content: UNEDITED.
    G switch -q -c rD main | Out-Null
    G merge -q --squash $rTwo | Out-Null
    G commit -q -m 'r squashed' | Out-Null
    $rD = "$(G rev-parse HEAD)".Trim()
    $r = Run $rD $rTwo
    Check ($r.Code -eq 0 -and $r.Out -match 'UNEDITED') "R3 a squashed rebase with the same content is UNEDITED (got: $($r.Out))"

    # A rebase that dropped one of R's commits: EDITED, and the range-diff shows it dropped.
    G switch -q -c rG main | Out-Null
    G cherry-pick $rOne | Out-Null
    $rG = "$(G rev-parse HEAD)".Trim()
    $j = & $json $rG $rTwo
    Check ($j.verdict -eq 'EDITED' -and (@($j.rangeDiff) -join ' ') -match '<' -and (@($j.why) -join ' ') -match 'c\.txt') "R4 a rebase that dropped a commit is EDITED, range-diff shows '<' (got: $($j | ConvertTo-Json -Compress))"

    # A rebase that resolved a conflict by hand: R changes shared.txt's first line, which main 3 changed.
    G switch -q -c rc $main1 | Out-Null
    Write-File 'shared.txt' "line 1 by the pr`nline 2`n"
    $rcReviewed = Commit 'pr touches shared'
    G switch -q -c rcRebased main | Out-Null
    Write-File 'shared.txt' "line 1 fixed on main, and by the pr`nline 2`n"
    $rcH = Commit 'pr touches shared'
    $r = Run $rcH $rcReviewed
    Check ($r.Code -eq 1 -and $r.Out -match 'conflicts, resolved by hand in: shared\.txt') "R5 a hand-resolved rebase conflict is EDITED and names shared.txt (got: $($r.Out))"

    # A rebase onto another PR's branch: EDITED, its base isn't on main.
    G switch -q -c otherpr main | Out-Null
    Write-File 'x.txt' "another pr`n"
    $other = Commit 'another pr'
    G switch -q -c rF $rTwo | Out-Null
    G rebase -q --onto $other $main1 | Out-Null
    $rF = "$(G rev-parse HEAD)".Trim()
    $r = Run $rF $rTwo
    Check ($r.Code -eq 1 -and $r.Out -match "rebased onto $($other.Substring(0, 7)), which isn't on main") "R6 a rebase onto another PR's branch is EDITED (got: $($r.Out))"

    # A clean rebase whose net change undoes a main change: R is the stale merge from case 8 (it took the
    # branch's old shared.txt); replayed onto main 3, the tree is the mechanical one, but REVERTS holds.
    G switch -q -c rH main | Out-Null
    Write-File 'pr.txt' "the pr`n"
    $p = Commit 'pr work'
    $staleTree = "$(G rev-parse "$stale^{tree}")".Trim()
    $rH = "$(G commit-tree $staleTree -p $p -p $main3 -m 'Merge branch main')".Trim()
    $j = & $json $rH $stale
    Check ($j.kind -eq 'rebase' -and $j.verdict -eq 'UNEDITED' -and $j.clearable -eq $false -and @($j.reverts) -contains 'shared.txt') "R7 a clean rebase that undoes a main change is UNEDITED but REVERTS, not clearable (got: $($j | ConvertTo-Json -Compress))"
    $r = Run $rH $stale
    Check ($r.Code -eq 1) 'R7 REVERTS exits 1'

    # The reviewed commit is gone (force-pushed away): exit 2, a full review.
    $r = Run $rA ('0123456789abcdef0123456789abcdef01234567')
    Check ($r.Code -eq 2 -and $r.Out -match 'is gone' -and $r.Out -match 'full review') "R8 a reviewed commit that's gone is exit 2 (got: $($r.Out))"

    # #1160: the real git, no version override and no -RepoDir (as -Pr runs it): a one-argument git call
    # (`git version`) must work, so a clean rebase is UNEDITED, not "can't read git's version".
    if (Test-Path Env:MERGE_CHECK_GIT_VERSION) { Remove-Item Env:MERGE_CHECK_GIT_VERSION }
    Push-Location $repo
    try {
        $out = & powershell.exe -NoProfile -ExecutionPolicy Bypass -File $check -Head $rA -ReviewedHead $rTwo -Main main 2>&1
        $code = $LASTEXITCODE
    } finally { Pop-Location }
    $text = ($out | Out-String)
    Check ($code -eq 0 -and $text -match 'rule 23: UNEDITED \(rebase onto') "R10 the real git without -RepoDir reads its version: a clean rebase is UNEDITED (got: $text)"

    # git older than 2.40 (the version check, mocked): exit 2, saying why.
    $env:MERGE_CHECK_GIT_VERSION = 'git version 2.39.2'
    $r = Run $rA $rTwo
    Remove-Item Env:MERGE_CHECK_GIT_VERSION
    Check ($r.Code -eq 2 -and $r.Out -match 'older than 2\.40') "R9 git older than 2.40 is exit 2 for a rebase (got: $($r.Out))"
    $env:MERGE_CHECK_GIT_VERSION = 'git version 2.39.2'
    $r = Run $twice $reviewed
    Remove-Item Env:MERGE_CHECK_GIT_VERSION
    Check ($r.Code -eq 0) 'R9 a merge needs no newer git'
    $env:MERGE_CHECK_GIT_VERSION = 'git version unknown'
    $r = Run $rA $rTwo
    Remove-Item Env:MERGE_CHECK_GIT_VERSION
    Check ($r.Code -eq 2 -and $r.Out -match "can't read git's version") "R9 an unreadable git version is exit 2 for a rebase (got: $($r.Out))"

    # Read-only for a rebase too.
    $before = "$(G rev-parse HEAD) $(G branch --show-current)"
    Run $rA $rTwo | Out-Null
    Check ("$(G rev-parse HEAD) $(G branch --show-current)" -eq $before) 'R10 checking a rebase moves nothing'

    # A rebase then a clean merge of main (main moves on again): UNEDITED.
    G switch -q main | Out-Null
    Write-File 'e.txt' "main again`n"
    Commit 'main 4' | Out-Null
    G switch -q -c rE $rA | Out-Null
    G merge -q --no-edit main | Out-Null
    $rE = "$(G rev-parse HEAD)".Trim()
    $r = Run $rE $rTwo
    Check ($r.Code -eq 0 -and $r.Out -match 'UNEDITED') "R11 a rebase then a clean merge of main is UNEDITED (got: $($r.Out))"
    Check ($r.Out -match "rebase onto $($main3.Substring(0, 7))") "R11 names the commit it was rebased onto (main 3), not the newest main merged in (got: $($r.Out))"

    # C1. A conflict in conflict.txt, plus a hand edit in other.txt that main never touched (#1587). The expected
    # set is built here, from what the test commits: {conflict.txt, other.txt}, not read from the script.
    G switch -q main | Out-Null
    Write-File 'conflict.txt' "base`
"; Write-File 'other.txt' "other base`
"
    $cBase = Commit 'conflict base'
    G switch -q -c cpr $cBase | Out-Null
    Write-File 'conflict.txt' "pr side`
"
    $cReviewed = Commit 'pr changes conflict.txt'
    G switch -q main | Out-Null
    Write-File 'conflict.txt' "main side`
"
    Commit 'main changes conflict.txt' | Out-Null
    G switch -q cpr | Out-Null
    & git -C $repo merge --no-commit --no-ff main 2>&1 | Out-Null   # exits 1 on the conflict
    Write-File 'conflict.txt' "resolved`
"
    Write-File 'other.txt' "other, edited by hand in the merge`
"
    $cHead = Commit 'Merge branch main'
    $expectedNames = @('conflict.txt', 'other.txt')
    $r = Run $cHead $cReviewed
    Check ($r.Code -eq 1 -and $r.Out -match 'the merge had conflicts, resolved by hand in: conflict\.txt, other\.txt') "C1 a conflict in A plus a hand edit in B names both (got: $($r.Out))"
    $j = & $json $cHead $cReviewed
    $cBaseSha = "$(G merge-base main $cHead)".Trim()
    $netNames = @(G diff --name-only $cBaseSha $cHead | Where-Object { $_ })
    $ownNames = @(G log --no-merges --format= --name-only $cHead "^main" | Where-Object { $_ })
    $expectedReverts = @($netNames | Where-Object { $expectedNames -notcontains $_ -and $ownNames -notcontains $_ })
    Check (@($j.reverts) -notcontains 'other.txt' -and @($j.reverts).Count -eq $expectedReverts.Count) "C1 other.txt is not under REVERTS"
    Check ((@($j.why) -join ' ') -match 'conflicted: conflict\.txt') 'C1 says which file conflicted'

    # C2. The same conflict resolved by hand with no other edit: only the conflicted file is named.
    G switch -q -c cpr2 $cReviewed | Out-Null
    & git -C $repo merge --no-commit --no-ff main 2>&1 | Out-Null
    Write-File 'conflict.txt' "resolved`
"
    $cHead2 = Commit 'Merge branch main'
    $r = Run $cHead2 $cReviewed
    Check ($r.Code -eq 1 -and $r.Out -match 'resolved by hand in: conflict\.txt($|\s)' -and $r.Out -notmatch 'other\.txt') "C2 a conflict resolved with no other edit names only conflict.txt (got: $($r.Out))"

    # C3. A rebase with a conflict in conflict.txt and an extra edit in other.txt names both.
    G switch -q -c crb main | Out-Null
    Write-File 'conflict.txt' "resolved`
"
    Write-File 'other.txt' "other, edited by hand in the rebase`
"
    $cRebased = Commit 'pr changes conflict.txt'
    $r = Run $cRebased $cReviewed
    Check ($r.Code -eq 1 -and $r.Out -match 'has conflicts, resolved by hand in: conflict\.txt, other\.txt') "C3 a rebase with a conflict in A plus an edit in B names both (got: $($r.Out))"
    $j = & $json $cRebased $cReviewed
    Check (@($j.reverts) -notcontains 'other.txt') 'C3 other.txt is not under REVERTS'
    G switch -q main | Out-Null

    # C4 to C6 (#1587 review): a conflict is EDITED even when nothing else changed, and a hand edit that
    # undoes main's work stays under REVERTS. third.txt is changed by main in the same commit that conflicts.
    G switch -q main | Out-Null
    Write-File 'conflict.txt' "base 4`n"; Write-File 'third.txt' "third v1`n"
    $c4Base = Commit 'conflict base 4'
    G switch -q -c cpr4 $c4Base | Out-Null
    Write-File 'conflict.txt' "pr side 4`n"
    $c4Reviewed = Commit 'pr changes conflict.txt again'
    G switch -q main | Out-Null
    Write-File 'conflict.txt' "main side 4`n"; Write-File 'third.txt' "third v2, from main`n"
    $c4Main = Commit 'main changes conflict.txt and third.txt'

    # C4. The merge resolves the conflict and puts third.txt back to v1, undoing main's change: both are named
    # under EDITED, and third.txt stays under REVERTS.
    G switch -q cpr4 | Out-Null
    & git -C $repo merge --no-commit --no-ff main 2>&1 | Out-Null
    Write-File 'conflict.txt' "resolved 4`n"
    Write-File 'third.txt' "third v1`n"
    $c4Head = Commit 'Merge branch main'
    $j = & $json $c4Head $c4Reviewed
    Check ($j.verdict -eq 'EDITED' -and (@($j.why) -join ' ') -match 'resolved by hand in: conflict\.txt, third\.txt' -and @($j.reverts) -contains 'third.txt') "C4 a hand edit that undoes main's change is EDITED and stays under REVERTS (got: $($j | ConvertTo-Json -Compress))"

    # C5. The conflict committed as merge-tree wrote it, markers and all: the tree equals the written tree, and
    # it is still EDITED, not clearable.
    $mtLines = @(& git -C $repo merge-tree --write-tree --name-only --no-messages $c4Reviewed $c4Main 2>$null)
    $mtTree = "$($mtLines[0])".Trim()
    $c5Head = "$(G commit-tree $mtTree -p $c4Reviewed -p $c4Main -m 'Merge branch main')".Trim()
    $j = & $json $c5Head $c4Reviewed
    Check ($j.verdict -eq 'EDITED' -and $j.clearable -eq $false -and (@($j.why) -join ' ') -match 'resolved by hand in: .*conflict\.txt') "C5 a conflict committed with its markers is EDITED, not clearable (got: $($j | ConvertTo-Json -Compress))"
    $r = Run $c5Head $c4Reviewed
    Check ($r.Code -eq 1 -and $r.Out -match 'rule 23: EDITED') 'C5 exits 1'

    # C6. The same for a rebase: the replayed commit holds the written tree, markers and all.
    $mtLines = @(& git -C $repo merge-tree --write-tree --name-only --no-messages "--merge-base=$c4Base" $c4Reviewed $c4Main 2>$null)
    $mtTree = "$($mtLines[0])".Trim()
    $c6Head = "$(G commit-tree $mtTree -p $c4Main -m 'pr changes conflict.txt again')".Trim()
    $j = & $json $c6Head $c4Reviewed
    Check ($j.kind -eq 'rebase' -and $j.verdict -eq 'EDITED' -and $j.clearable -eq $false -and (@($j.why) -join ' ') -match 'has conflicts, resolved by hand in: .*conflict\.txt') "C6 a rebase with its conflict markers committed is EDITED, not clearable (got: $($j | ConvertTo-Json -Compress))"
    G switch -q main | Out-Null

    # 9. -Json for review's routine: clearable only for UNEDITED without REVERTS.
    $j = & powershell.exe -NoProfile -ExecutionPolicy Bypass -File $check -Head $twice -ReviewedHead $reviewed -Main main -RepoDir $repo -Json 2>$null | ConvertFrom-Json
    Check ($j.verdict -eq 'UNEDITED' -and $j.clearable -eq $true -and $j.head -eq $twice) '-Json: an unedited chain is clearable'
    Check ($j.kind -eq 'merge' -and @($j.rangeDiff).Count -eq 0) '-Json: a merge chain is kind merge, with no range-diff'
    $j = & powershell.exe -NoProfile -ExecutionPolicy Bypass -File $check -Head $edited -ReviewedHead $reviewed -Main main -RepoDir $repo -Json 2>$null | ConvertFrom-Json
    Check ($j.verdict -eq 'EDITED' -and $j.clearable -eq $false) '-Json: an edited merge is not clearable'
    $j = & powershell.exe -NoProfile -ExecutionPolicy Bypass -File $check -Head $stale -ReviewedHead $reviewed -Main main -RepoDir $repo -Json 2>$null | ConvertFrom-Json
    Check ($j.clearable -eq $false -and @($j.reverts) -contains 'shared.txt') '-Json: REVERTS is not clearable'

    # 10. Bad input.
    $r = Run $clean 'xyz'
    Check ($r.Code -eq 2) 'a reviewed SHA that is not hex is an error (exit 2)'
    $r = Run $clean 'deadbee'
    Check ($r.Code -eq 2) 'an unknown reviewed commit is an error (exit 2)'

    # 11. Read-only: the repository's current branch and HEAD don't move.
    $before = "$(G rev-parse HEAD) $(G branch --show-current)"
    Run $twice $reviewed | Out-Null
    Check ("$(G rev-parse HEAD) $(G branch --show-current)" -eq $before) 'merge-check moves nothing'

    # 12. -Pr mode (#835): the head comes from `gh pr view` (a fake) and the PR ref is fetched from
    # origin. A bare origin holds main and refs/pull/7/head = the clean merge.
    $origin = Join-Path ([IO.Path]::GetTempPath()) "merge-check-origin-$PID.git"
    & git init -q --bare $origin 2>$null
    G remote add origin $origin | Out-Null
    G push -q origin main | Out-Null
    G push -q origin "${clean}:refs/pull/7/head" | Out-Null
    $fakeGh = Join-Path ([IO.Path]::GetTempPath()) "merge-check-gh-$PID.ps1"
    Set-Content -LiteralPath $fakeGh -Encoding utf8 -Value ('if ($args[0] -eq "pr" -and $args[1] -eq "view") { ''{"headRefOid":"' + $clean + '"}''; exit 0 }; exit 1')
    $env:MERGE_CHECK_GH = $fakeGh
    $prOut = (& powershell.exe -NoProfile -ExecutionPolicy Bypass -File $check -Pr 7 -ReviewedHead $reviewed -Main origin/main -RepoDir $repo 2>&1) -join "`n"
    $prCode = $LASTEXITCODE
    $prJsonOut = & powershell.exe -NoProfile -ExecutionPolicy Bypass -File $check -Pr 7 -ReviewedHead $reviewed -Main origin/main -RepoDir $repo -Json 2>$null | ConvertFrom-Json
    Remove-Item Env:MERGE_CHECK_GH
    Remove-Item -Force $fakeGh -ErrorAction SilentlyContinue
    Remove-Item -Recurse -Force $origin -ErrorAction SilentlyContinue
    Check ($prCode -eq 0 -and $prOut -match 'rule 23: UNEDITED') '-Pr mode reads the head from gh and says UNEDITED (#835)'
    Check ($prJsonOut.clearable -eq $true -and $prJsonOut.head -eq $clean) '-Pr with -Json works too (no clash with the -Json switch)'
} catch {
    Write-Output "FAIL setup: $_"
    $failed++
} finally {
    Remove-Item -Recurse -Force $repo -ErrorAction SilentlyContinue
}

if ($failed -gt 0) { Write-Output "$failed check(s) failed"; exit 1 }
Write-Output 'all checks passed'
exit 0
