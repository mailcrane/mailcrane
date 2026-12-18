<#
.SYNOPSIS
Tests ci.yml's queue gate (#1111): in a merge_group run, ci-ok refuses a fleet PR whose queued head has
no review clearance, or for android/ no QA pass, set by the fleet's account.
.DESCRIPTION
Runs the step's own script, cut out of .github/workflows/ci.yml, under Git's bash with a fake gh (and
stand-ins for jq and python3, which Git for Windows may not have), against main's copy of
pr_checks.py from this checkout. Nothing reaches GitHub.
.EXAMPLE
scripts/fleet/queue-gate.test.ps1
Prints "ok" and exits 0, or the failed checks and exits 1.
#>
$ErrorActionPreference = 'Stop'
$failed = 0
function Check([bool] $Ok, [string] $What) {
    if ($Ok) { return }
    Write-Host "FAIL: $What" -ForegroundColor Red
    $script:failed++
}
# Git's bash: up from git.exe to the folder holding bin\bash.exe (as auto-ready.test.ps1 finds it).
$gitExe = (Get-Command git -ErrorAction Stop).Source
$bash = $null
$up = Split-Path $gitExe -Parent
for ($i = 0; $i -lt 4 -and $up -and -not $bash; $i++) {
    $bash = @((Join-Path $up 'bin\bash.exe'), (Join-Path $up 'usr\bin\bash.exe')) | Where-Object { Test-Path $_ } | Select-Object -First 1
    $up = Split-Path $up -Parent
}
if (-not $bash) { Write-Host "FAIL: no Git bash next to $gitExe" -ForegroundColor Red; exit 1 }
$python = @(Get-Command python, python3 -ErrorAction SilentlyContinue | Where-Object { $_.Source -notmatch 'WindowsApps' } | ForEach-Object { $_.Source }) | Select-Object -First 1
if (-not $python) { Write-Host 'FAIL: no python on PATH' -ForegroundColor Red; exit 1 }

# The step's script: the block under "Queued head is cleared (merge queue)"'s `run: |`, dedented.
$yaml = [IO.File]::ReadAllText((Join-Path $PSScriptRoot '..\..\.github\workflows\ci.yml')) -replace "`r", ''
$lines = $yaml -split "`n"
$start = [Array]::FindIndex($lines, [Predicate[string]] { param($l) $l -match '^\s+- name: Queued head is cleared \(merge queue\)\s*$' })
Check ($start -ge 0) 'the queue gate step is in ci.yml'
if ($start -lt 0) { exit 1 }
$run = [Array]::FindIndex($lines, $start, [Predicate[string]] { param($l) $l -match '^\s+run: \|\s*$' })
Check ($run -ge 0) "the queue gate step has a run block"
if ($run -lt 0) { exit 1 }
$indent = ($lines[$run + 1] -replace '^(\s*).*$', '$1').Length
$body = foreach ($l in $lines[($run + 1)..($lines.Count - 1)]) {
    if ($l.Trim() -and ($l -replace '^(\s*).*$', '$1').Length -lt $indent) { break }
    if ($l.Length -ge $indent) { $l.Substring($indent) } else { '' }
}
$stepScript = $body -join "`n"
Check ($stepScript -match 'queue-gate') 'the step script was cut out whole'

$dir = Join-Path ([IO.Path]::GetTempPath()) "queue-gate-test-$PID"
# The step writes into tmp (its RUNNER_TEMP); the fake gh reads from fake.
New-Item -ItemType Directory -Force -Path "$dir\base\scripts\fleet", "$dir\fake", "$dir\tmp" | Out-Null
# main's checkout holds the closing-reference check (#1650): the real script and the rules it dot-sources.
$baseFiles = 'stray-closing.ps1', 'issue-refs.ps1', 'queued-rules.ps1', 'depends-on.ps1', 'release-window.ps1', 'gh-call.ps1', 'self-review.pattern'
Copy-Item -LiteralPath ($baseFiles | ForEach-Object { Join-Path $PSScriptRoot $_ }) -Destination "$dir\base\scripts\fleet" -Force
$unix = $dir -replace '\\', '/'
$pyUnix = ($python -replace '\\', '/') -replace '^([A-Za-z]):', '/$1'
$utf8 = New-Object Text.UTF8Encoding $false
# The fake gh answers from files: entries.txt (the merge queue, "<position> <number>" lines), pr-<n>.json,
# statuses-<head>.json;
# fail-statuses makes the next statuses call fail with an error body. jq and python3 stand in for what the
# step uses (jq -r .headRefOid FILE, jq -s add).
$prelude = (@'
gh() {
  case "$*" in
    *mergeQueue*) cat "$FAKE/entries.txt" ;;
    *statuses*)
      if [ -f "$FAKE/fail-statuses" ]; then rm "$FAKE/fail-statuses"; echo '{"message":"Server Error"}'; return 1; fi
      sha=$(printf '%s' "$*" | sed -E 's#.*commits/([0-9a-f]{40})/statuses.*#\1#'); cat "$FAKE/statuses-$sha.json" ;;
    "pr view "*) cat "$FAKE/pr-$3.json" ;;
    "api --paginate repos/"*/pulls/*/files*)
      n=$(printf '%s' "$*" | sed -E 's#.*/pulls/([0-9]+)/files.*#\1#')
      echo "$n" >> "$FAKE/rest-calls"
      case "$*" in *'"'*) return 1 ;; esac
      [ -f "$FAKE/files-$n.tsv" ] || return 1
      cat "$FAKE/files-$n.tsv" ;;
    *) echo "fake gh: unexpected $*" >&2; return 1 ;;
  esac
}
jq() {
  if [ "$1" = -s ]; then cat; return; fi
  "PYTHON" "$FAKE/jq.py" "$@"
}
python3() { "PYTHON" "$@"; }
pwsh() { powershell.exe -NoProfile -ExecutionPolicy Bypass "$@"; }
'@).Replace('PYTHON', $pyUnix)
# The jq stand-in: the step's four programs, each read the way jq would, from the argument that names it.
[IO.File]::WriteAllText("$dir\fake\jq.py", @'
import json, sys
a = sys.argv[1:]
prog, path = a[-2], a[-1]
pr = json.load(open(path, encoding="utf-8"))
if prog == ".headRefOid":
    print(pr["headRefOid"])
elif prog.startswith("if (any(.labels"):
    fleet = a[a.index("--arg") + 2]
    login = (pr.get("author") or {}).get("login") or ""
    gated = any(l.get("name") == "fleet" for l in pr.get("labels") or []) or login == "app/renovate" or (fleet != "" and login == fleet)
    listed, changed = len(pr["files"]), pr.get("changedFiles")
    if gated and ((changed is None and listed >= 100) or ((changed or 0) > listed)):
        print(max(changed or 0, listed))
elif "--rawfile" in a and prog.startswith("($list"):
    total = int(a[a.index("--argjson") + 2])
    text = open(a[a.index("--rawfile") + 2], encoding="utf-8").read()
    rows = [line.split("\t") for line in text.split("\n") if line]
    pr["files"] = [{"path": r[0]} for r in rows]
    pr["previous_files"] = [{"path": r[1]} for r in rows if len(r) > 1 and r[1]]
    pr["changedFiles"] = total
    print(json.dumps(pr))
else:
    sys.exit("fake jq: unexpected " + repr(a))
'@, $utf8)
[IO.File]::WriteAllText("$dir\step.sh", ($prelude + "`n" + $stepScript + "`n"), $utf8)
# The PowerShell side's gh (QUEUE_GATE_GH): issue states from fake\issue-<n>.json (a missing file is unreadable), and the
# release window from fake\window.txt (a count; missing is closed, 'x' is a failed call).
$fakeGh = "$dir\fakegh.ps1"
[IO.File]::WriteAllText($fakeGh, @'
$all = $args -join ' '
$d = $env:FAKE_WIN
if ($args[0] -eq 'issue' -and $args[1] -eq 'list') {
    $f = Join-Path $d 'window.txt'
    if (-not (Test-Path $f)) { '0'; exit 0 }
    $v = (Get-Content -Raw $f).Trim()
    if ($v -eq 'x') { exit 1 }
    $v; exit 0
}
if ($args[0] -eq 'api' -and $args[1] -match '^repos/.+/issues/(\d+)$') {
    $f = Join-Path $d "issue-$($Matches[1]).json"
    if (Test-Path $f) { Get-Content -Raw $f; exit 0 }
    exit 1
}
exit 1
'@, $utf8)
$mainGate = Join-Path $PSScriptRoot '..\pr_checks.py'

function Set-Fake([string] $Name, [string] $Text) { [IO.File]::WriteAllText("$dir\fake\$Name", $Text, $utf8) }
function New-Pr([int] $N, [string] $Head, [string[]] $Files = @('core/src/lib.rs'), [string[]] $Labels = @('fleet'), [string] $Author = 'fleet-account', $Body = 'No issue: a fixture', [int[]] $Linked = @(), [switch] $NoSelfReview, [string] $Base = 'main', [int] $Changed = -1) {
    # merge.ps1's rules are read again at the gate (#2192): a body carries the Self-review line unless the case is about it.
    if (-not $NoSelfReview) { $Body = "$Body`nSelf-review: done (1 finding, 1 fixed)" }
    $pr = @{ number = $N; baseRefName = $Base; changedFiles = $(if ($Changed -ge 0) { $Changed } else { @($Files).Count }); headRefOid = $Head; author = @{ login = $Author }; body = $Body
        closingIssuesReferences = @($Linked | ForEach-Object { @{ number = $_; repository = @{ name = 'n'; owner = @{ login = 'o' } } } }); labels = @($Labels | ForEach-Object { @{ name = $_ } }); files = @($Files | ForEach-Object { @{ path = $_ } }) }
    Set-Fake "pr-$N.json" ($pr | ConvertTo-Json -Depth 4 -Compress)
}
function Set-Statuses([string] $Head, [string[]] $Contexts) {
    $list = @($Contexts | ForEach-Object { @{ context = $_; state = 'success'; creator = @{ login = 'fleet-account' } } })
    Set-Fake "statuses-$Head.json" (ConvertTo-Json -InputObject $list -Depth 4 -Compress)
}
function Invoke-Gate([string] $Ref, [string] $Gate = $mainGate) {
    Copy-Item -LiteralPath $Gate -Destination "$dir\base\scripts\pr_checks.py" -Force
    $env:FAKE = "$unix/fake"; $env:REPO = 'o/n'; $env:HEAD_REF = $Ref; $env:FLEET = 'fleet-account'
    $env:RUNNER_TEMP = "$unix/tmp"; $env:GH_TOKEN = 'unused'
    $env:QUEUE_GATE_WAITS = '0 0 0'
    $env:QUEUE_GATE_GH = $fakeGh; $env:FAKE_WIN = "$dir\fake"
    Push-Location $dir
    $ErrorActionPreference = 'Continue'
    $out = & $bash "$unix/step.sh" 2>&1 | ForEach-Object { "$_" }
    $code = $LASTEXITCODE
    $ErrorActionPreference = 'Stop'
    Pop-Location
    [pscustomobject]@{ Code = $code; Out = ($out -join "`n") }
}

$h5 = '5' * 40; $h7 = '7' * 40
$ref7 = "gh-readonly-queue/main/pr-7-$('e' * 40)"
try {
    # #7, a core change, alone in the queue.
    Set-Fake 'entries.txt' "1 7`n"
    New-Pr 7 $h7
    Set-Statuses $h7 @('mailbot-review/cleared')
    $r = Invoke-Gate $ref7
    Check ($r.Code -eq 0) "a cleared core PR passes (exit $($r.Code): $($r.Out))"
    $r = Invoke-Gate "refs/heads/$ref7"
    Check ($r.Code -eq 0) "the full ref (refs/heads/...) is read too (exit $($r.Code): $($r.Out))"
    Set-Statuses $h7 @()
    $r = Invoke-Gate $ref7
    Check ($r.Code -ne 0 -and $r.Out -match '#7: the queued head 7777777 has no review clearance') "no clearance on the head fails (exit $($r.Code): $($r.Out))"
    # android/ needs QA too.
    New-Pr 7 $h7 @('android/app/A.kt')
    Set-Statuses $h7 @('mailbot-review/cleared')
    $r = Invoke-Gate $ref7
    Check ($r.Code -ne 0 -and $r.Out -match 'no QA pass') "an android PR without QA fails (exit $($r.Code): $($r.Out))"
    Set-Statuses $h7 @('mailbot-qa/passed', 'mailbot-review/cleared')
    $r = Invoke-Gate $ref7
    Check ($r.Code -eq 0) "with QA it passes (exit $($r.Code): $($r.Out))"
    # A failed statuses read is retried, and its error body never stays in the file.
    Set-Fake 'fail-statuses' 'x'
    $r = Invoke-Gate $ref7
    Check ($r.Code -eq 0) "a failed read is retried cleanly (exit $($r.Code): $($r.Out))"
    # Every PR in the group (the queue's entries up to #7), whatever the queue's mode; the one that fails is named.
    Set-Fake 'entries.txt' "1 5`n2 7`n3 9`n"
    New-Pr 5 $h5
    Set-Statuses $h5 @()
    $r = Invoke-Gate $ref7
    Check ($r.Code -ne 0 -and $r.Out -match '#5: the queued head 5555555 has no review clearance' -and $r.Out -match '#7 head' -and $r.Out -notmatch '#9') "every PR up to the group's own is checked, and the one failing named (exit $($r.Code): $($r.Out))"
    Set-Statuses $h5 @('mailbot-review/cleared')
    $r = Invoke-Gate $ref7
    Check ($r.Code -eq 0) "with #5 cleared the group passes; #9, behind it, isn't this group's (exit $($r.Code): $($r.Out))"
    # The group's own PR not among the entries: fails closed.
    Set-Fake 'entries.txt' "1 5`n"
    $r = Invoke-Gate $ref7
    Check ($r.Code -ne 0 -and $r.Out -match "#7 isn't in the merge queue's entries") "an unknown group fails closed (exit $($r.Code): $($r.Out))"
    Set-Fake 'entries.txt' "1 7`n"
    # The fleet label taken off doesn't skip a fleet author's PR.
    New-Pr 7 $h7 -Labels @()
    Set-Statuses $h7 @()
    $r = Invoke-Gate $ref7
    Check ($r.Code -ne 0 -and $r.Out -match 'no review clearance') "a fleet author's PR without the label is still gated (exit $($r.Code): $($r.Out))"
    # A maintainer's PR without the label isn't checked.
    New-Pr 7 $h7 -Labels @() -Author 'the-maintainer'
    $r = Invoke-Gate $ref7
    Check ($r.Code -eq 0) "a maintainer's unlabelled PR isn't checked (exit $($r.Code): $($r.Out))"
    # #1650: the body is read again at the gate (it can change after merge.ps1 queued the PR).
    $strayMsg = 'its merge would also close #51, which no Closes line at the top of its body names'
    Set-Statuses $h7 @('mailbot-review/cleared')
    New-Pr 7 $h7 -Body "Closes #50`n`n## Notes`nIts own fix: fixes #51"
    $r = Invoke-Gate $ref7
    Check ($r.Code -ne 0 -and $r.Out -match [regex]::Escape("#7: $strayMsg")) "a closing keyword added to the body fails the group and names the PR and issue (exit $($r.Code): $($r.Out))"
    New-Pr 7 $h7 -Body "Closes #50 and closes #51`n`n## Notes`ndeferred to #60"
    $r = Invoke-Gate $ref7
    Check ($r.Code -eq 0) "every closing issue named at the top passes (exit $($r.Code): $($r.Out))"
    New-Pr 7 $h7 -Body 'Closes #50' -Linked @(52)
    $r = Invoke-Gate $ref7
    Check ($r.Code -ne 0 -and $r.Out -match '#7: its merge would also close #52') "a sidebar link no line names fails (exit $($r.Code): $($r.Out))"
    New-Pr 7 $h7 -Body "Closes #50`nfixes #51" -Author 'app/renovate' -Labels @()
    $r = Invoke-Gate $ref7
    Check ($r.Code -eq 0) "Renovate's PR is exempt from the closing-reference check (exit $($r.Code): $($r.Out))"
    New-Pr 7 $h7 -Body 'No issue: a refactor'
    $r = Invoke-Gate $ref7
    Check ($r.Code -eq 0) "a PR with no closing keyword is untouched (exit $($r.Code): $($r.Out))"
    New-Pr 7 $h7 -Body "Closes #50`n`n## Notes`nfixes #51" -Labels @() -Author 'the-maintainer'
    $r = Invoke-Gate $ref7
    Check ($r.Code -eq 0) "a person's unlabelled PR isn't checked for closing references (exit $($r.Code): $($r.Out))"
    New-Pr 7 $h7 -Body "Closes #50`n`n## Notes`nfixes #51" -Labels @() -Author 'fleet-account'
    Set-Statuses $h7 @('mailbot-review/cleared')
    $r = Invoke-Gate $ref7
    Check ($r.Code -ne 0 -and $r.Out -match '#7: its merge would also close #51') "the fleet account's PR without the label is checked (exit $($r.Code): $($r.Out))"
    # An unreadable body (the key missing from the answer) fails closed.
    Set-Fake 'pr-7.json' ('{"headRefOid":"' + $h7 + '","author":{"login":"fleet-account"},"labels":[{"name":"fleet"}],"files":[]}')
    $r = Invoke-Gate $ref7
    Check ($r.Code -ne 0 -and $r.Out -match "can't read the PR's body") "a PR whose body can't be read fails closed (exit $($r.Code): $($r.Out))"
    # #2192-#2195: the other rules merge.ps1 queued the PR under.
    Set-Statuses $h7 @('mailbot-review/cleared')
    New-Pr 7 $h7 -Body 'Closes #50' -NoSelfReview
    $r = Invoke-Gate $ref7
    Check ($r.Code -ne 0 -and $r.Out -match "#7: its body has no 'Self-review: done") "a body that lost its Self-review line fails (exit $($r.Code): $($r.Out))"
    New-Pr 7 $h7 -Body 'nothing' -NoSelfReview -Files @('docs/a.md') -Labels @('fleet')
    $r = Invoke-Gate $ref7
    Check ($r.Code -ne 0 -and $r.Out -notmatch 'Self-review' -and $r.Out -match 'names no issue') "a docs-only PR needs no Self-review line, but still names an issue (exit $($r.Code): $($r.Out))"
    New-Pr 7 $h7 -Body 'Closes #50' -Author 'app/renovate' -Labels @() -NoSelfReview
    $r = Invoke-Gate $ref7
    Check ($r.Code -eq 0) "Renovate's PR needs no Self-review line (exit $($r.Code): $($r.Out))"
    Set-Fake 'issue-99.json' '{"state":"open"}'
    Set-Fake 'issue-98.json' '{"state":"closed"}'
    New-Pr 7 $h7 -Body "Closes #50`nDepends on #98"
    $r = Invoke-Gate $ref7
    Check ($r.Code -eq 0) "a closed dependency passes (exit $($r.Code): $($r.Out))"
    New-Pr 7 $h7 -Body "Closes #50`nDepends on #99"
    $r = Invoke-Gate $ref7
    Check ($r.Code -ne 0 -and $r.Out -match '#7: it depends on #99, not merged or closed yet') "an open dependency fails (#2193) (exit $($r.Code): $($r.Out))"
    Set-Fake 'entries.txt' "1 99`n2 7`n"
    New-Pr 99 ('9' * 40)
    Set-Statuses ('9' * 40) @('mailbot-review/cleared')
    $r = Invoke-Gate $ref7
    Check ($r.Code -eq 0) "a dependency on a PR ahead in the group counts as done (exit $($r.Code): $($r.Out))"
    Set-Fake 'entries.txt' "1 7`n2 99`n"
    $r = Invoke-Gate $ref7
    Check ($r.Code -ne 0 -and $r.Out -match 'depends on #99') "one behind it in the queue does not (exit $($r.Code): $($r.Out))"
    Set-Fake 'entries.txt' "1 7`n"
    New-Pr 7 $h7 -Body "Closes #50`nDepends on #55"
    $r = Invoke-Gate $ref7
    Check ($r.Code -ne 0 -and $r.Out -match '#55 \(unreadable\)') "an unreadable dependency fails closed (exit $($r.Code): $($r.Out))"
    New-Pr 7 $h7 -Body "Closes #50`nDepends on #7"
    Set-Fake 'issue-7.json' '{"state":"open","pull_request":{"merged_at":null}}'
    $r = Invoke-Gate $ref7
    Check ($r.Code -ne 0 -and $r.Out -match 'is this PR itself') "a PR depending on itself says so (exit $($r.Code): $($r.Out))"
    # The release window: a feature PR fails while it is open, a bug fix, the version PR and the website don't.
    New-Pr 7 $h7
    Set-Fake 'window.txt' '1'
    $r = Invoke-Gate $ref7
    Check ($r.Code -ne 0 -and $r.Out -match '#7: .*release window') "a feature PR fails while the release window is open (#2195) (exit $($r.Code): $($r.Out))"
    New-Pr 7 $h7 -Labels @('fleet', 'bug')
    $r = Invoke-Gate $ref7
    Check ($r.Code -eq 0) "a bug fix passes in the window (exit $($r.Code): $($r.Out))"
    New-Pr 7 $h7 -Base 'website' -Files @('website/index.html')
    $r = Invoke-Gate $ref7
    Check ($r.Code -eq 0) "a website PR passes in the window (exit $($r.Code): $($r.Out))"
    Set-Fake 'window.txt' 'x'
    New-Pr 7 $h7
    $r = Invoke-Gate $ref7
    Check ($r.Code -ne 0 -and $r.Out -match 'release window') "a window gh can't read counts as open (exit $($r.Code): $($r.Out))"
    Remove-Item -LiteralPath "$dir\fake\window.txt"
    $r = Invoke-Gate $ref7
    Check ($r.Code -eq 0) "and a closed one passes again (exit $($r.Code): $($r.Out))"
    # Until main has the script, the check is skipped.
    Remove-Item -LiteralPath "$dir\base\scripts\fleet\stray-closing.ps1"
    New-Pr 7 $h7 -Body "Closes #50`nfixes #51"
    $r = Invoke-Gate $ref7
    Check ($r.Code -eq 0) "main without stray-closing.ps1 skips the check (exit $($r.Code): $($r.Out))"
    Copy-Item -LiteralPath (Join-Path $PSScriptRoot 'stray-closing.ps1') -Destination "$dir\base\scripts\fleet" -Force
    New-Pr 7 $h7
    # #2435: gh lists 100 files; the step reads the rest from the REST API, so a long PR without android/ needs no QA pass.
    $first100 = @(1..100 | ForEach-Object { "core/f$_.rs" })
    $core120 = @(1..120 | ForEach-Object { "core/f$_.rs" })
    Set-Statuses $h7 @('mailbot-review/cleared')
    $calls = "$dir\fake\rest-calls"
    New-Pr 7 $h7 $first100 -Changed 120
    Set-Fake 'files-7.tsv' (($core120 -join "`n") + "`n")
    Remove-Item -LiteralPath $calls -ErrorAction SilentlyContinue
    $r = Invoke-Gate $ref7
    Check ($r.Code -eq 0 -and @(Get-Content $calls).Count -eq 1) "120 files with none under android/ pass without QA, after one REST read (exit $($r.Code): $($r.Out))"
    $withAndroid = @($core120[0..108]) + @('android/app/src/main/A.kt') + @($core120[110..119])
    Set-Fake 'files-7.tsv' (($withAndroid -join "`n") + "`n")
    $r = Invoke-Gate $ref7
    Check ($r.Code -ne 0 -and $r.Out -match 'no QA pass') "an android/ file at position 110 needs QA (exit $($r.Code): $($r.Out))"
    Set-Statuses $h7 @('mailbot-qa/passed', 'mailbot-review/cleared')
    $r = Invoke-Gate $ref7
    Check ($r.Code -eq 0) "and passes with QA's pass on the head (exit $($r.Code): $($r.Out))"
    Set-Statuses $h7 @('mailbot-review/cleared')
    $moved = @($core120[0..118]) + @("core/x.kt`tandroid/app/src/main/x.kt")
    Set-Fake 'files-7.tsv' (($moved -join "`n") + "`n")
    $r = Invoke-Gate $ref7
    Check ($r.Code -ne 0 -and $r.Out -match 'no QA pass') "a file moved out of android/ needs QA (exit $($r.Code): $($r.Out))"
    # Old paths are for the android/ rule only: a docs-only PR of 120 files with a rename (from a non-docs path) is still docs-only.
    $docs120 = @(1..119 | ForEach-Object { "docs/p$_.md" }) + @("docs/new.md`told/code.rs")
    New-Pr 7 $h7 @(1..100 | ForEach-Object { "docs/p$_.md" }) -Changed 120 -NoSelfReview
    Set-Fake 'files-7.tsv' (($docs120 -join "`n") + "`n")
    $r = Invoke-Gate $ref7
    Check ($r.Code -eq 0 -and $r.Out -notmatch 'Self-review') "a docs-only PR of 120 files with a rename stays docs-only (exit $($r.Code): $($r.Out))"
    New-Pr 7 $h7 $first100 -Changed 120
    # A failed or short read leaves the list as gh gave it, and the gate fails closed.
    Remove-Item -LiteralPath "$dir\fake\files-7.tsv"
    $r = Invoke-Gate $ref7
    Check ($r.Code -ne 0 -and $r.Out -match 'no QA pass') "a failed REST read fails closed (exit $($r.Code): $($r.Out))"
    Set-Fake 'files-7.tsv' ((@($core120[0..104]) -join "`n") + "`n")
    $r = Invoke-Gate $ref7
    Check ($r.Code -ne 0 -and $r.Out -match 'no QA pass') "a short REST read fails closed (exit $($r.Code): $($r.Out))"
    # More than 3000 files: the REST list stops at 3000 names, short of changedFiles.
    New-Pr 7 $h7 $first100 -Changed 3001
    Set-Fake 'files-7.tsv' ((@(1..3000 | ForEach-Object { "core/g$_.rs" }) -join "`n") + "`n")
    $r = Invoke-Gate $ref7
    Check ($r.Code -ne 0 -and $r.Out -match 'no QA pass') "3001 files, 3000 listed: fails closed (exit $($r.Code): $($r.Out))"
    # No changedFiles and exactly 100 files: can't be known to be whole, so it is read; 3000 names then fail closed.
    Set-Fake 'pr-7.json' ('{"headRefOid":"' + $h7 + '","author":{"login":"fleet-account"},"labels":[{"name":"fleet"}],"body":"Closes #50\nSelf-review: done (1 finding, 1 fixed)","files":[' + (($first100 | ForEach-Object { '{"path":"' + $_ + '"}' }) -join ',') + ']}')
    Set-Fake 'files-7.tsv' (($core120 -join "`n") + "`n")
    $r = Invoke-Gate $ref7
    Check ($r.Code -eq 0) "no changedFiles and 100 files: the full list decides (exit $($r.Code): $($r.Out))"
    Set-Fake 'files-7.tsv' ((@(1..3000 | ForEach-Object { "core/g$_.rs" }) -join "`n") + "`n")
    $r = Invoke-Gate $ref7
    Check ($r.Code -ne 0 -and $r.Out -match 'no QA pass') "no changedFiles and 3000 names: fails closed (exit $($r.Code): $($r.Out))"
    # 100 files with changedFiles 100, and a short PR: no REST read at all.
    New-Pr 7 $h7 $first100
    Remove-Item -LiteralPath $calls -ErrorAction SilentlyContinue
    $r = Invoke-Gate $ref7
    Check ($r.Code -eq 0 -and -not (Test-Path $calls)) "100 files with changedFiles 100: no REST read (exit $($r.Code): $($r.Out))"
    New-Pr 7 $h7
    $r = Invoke-Gate $ref7
    Check ($r.Code -eq 0 -and -not (Test-Path $calls)) "a short PR: no REST read (exit $($r.Code): $($r.Out))"
    # A PR that isn't the fleet's is never read at all.
    New-Pr 7 $h7 $first100 -Changed 120 -Labels @() -Author 'the-maintainer'
    $r = Invoke-Gate $ref7
    Check ($r.Code -eq 0 -and -not (Test-Path $calls)) "a maintainer's PR makes no REST read (exit $($r.Code): $($r.Out))"
    New-Pr 7 $h7
    # Not a queue ref: fails closed.
    $r = Invoke-Gate 'main'
    Check ($r.Code -ne 0 -and $r.Out -match "isn't a queue ref") "a ref without a PR number fails closed (exit $($r.Code): $($r.Out))"
    # main's pr_checks.py without queue-gate (until this lands): skipped, with a warning.
    $old = Join-Path $dir 'old_pr_checks.py'
    [IO.File]::WriteAllText($old, "import sys`nsys.exit(2)`n", $utf8)
    $r = Invoke-Gate $ref7 $old
    Check ($r.Code -eq 0 -and $r.Out -match 'no queue-gate yet') "main without queue-gate skips the gate (exit $($r.Code): $($r.Out))"
} finally {
    foreach ($v in 'FAKE', 'REPO', 'HEAD_REF', 'FLEET', 'RUNNER_TEMP', 'GH_TOKEN', 'QUEUE_GATE_WAITS', 'QUEUE_GATE_GH', 'FAKE_WIN') {
        Remove-Item "Env:$v" -ErrorAction SilentlyContinue
    }
    Remove-Item -Recurse -Force -LiteralPath $dir -ErrorAction SilentlyContinue
}
if ($failed -gt 0) { Write-Host "$failed check(s) failed" -ForegroundColor Red; exit 1 }
Write-Host 'ok'
exit 0
