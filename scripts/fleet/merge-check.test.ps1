<#
.SYNOPSIS
Tests merge-check.ps1 (#717) on a scratch git repository: a clean merge of main is UNEDITED, a hand-edited
merge is EDITED and names its file, two merges in a row are walked, a rebase is EDITED, a crafted merge
with the right parents but another tree is EDITED, and a branch that undoes a main commit through a merge
is flagged REVERTS.

.EXAMPLE
scripts/fleet/merge-check.test.ps1
Prints one line per check and exits 0, or 1 when any check failed.
#>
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

    # 5. A rebase instead of a merge: EDITED (no merge commit leads back).
    G switch -q -c rebased $reviewed | Out-Null
    G rebase -q main | Out-Null
    $rebased = "$(G rev-parse HEAD)".Trim()
    $r = Run $rebased $reviewed
    Check ($r.Code -eq 1 -and $r.Out -match "isn't a merge of main") 'a rebase is EDITED'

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

    # 9. -Json for review's routine: clearable only for UNEDITED without REVERTS.
    $j = & powershell.exe -NoProfile -ExecutionPolicy Bypass -File $check -Head $twice -ReviewedHead $reviewed -Main main -RepoDir $repo -Json 2>$null | ConvertFrom-Json
    Check ($j.verdict -eq 'UNEDITED' -and $j.clearable -eq $true -and $j.head -eq $twice) '-Json: an unedited chain is clearable'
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
