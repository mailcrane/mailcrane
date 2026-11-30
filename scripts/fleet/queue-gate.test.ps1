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
New-Item -ItemType Directory -Force -Path "$dir\base\scripts", "$dir\fake", "$dir\tmp" | Out-Null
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
    *) echo "fake gh: unexpected $*" >&2; return 1 ;;
  esac
}
jq() {
  if [ "$1" = -s ]; then cat; return; fi
  "PYTHON" -c 'import json,sys; print(json.load(open(sys.argv[1]))["headRefOid"])' "$3"
}
python3() { "PYTHON" "$@"; }
'@).Replace('PYTHON', $pyUnix)
[IO.File]::WriteAllText("$dir\step.sh", ($prelude + "`n" + $stepScript + "`n"), $utf8)
$mainGate = Join-Path $PSScriptRoot '..\pr_checks.py'

function Set-Fake([string] $Name, [string] $Text) { [IO.File]::WriteAllText("$dir\fake\$Name", $Text, $utf8) }
function New-Pr([int] $N, [string] $Head, [string[]] $Files = @('core/src/lib.rs'), [string[]] $Labels = @('fleet'), [string] $Author = 'fleet-account') {
    $pr = @{ headRefOid = $Head; author = @{ login = $Author }; labels = @($Labels | ForEach-Object { @{ name = $_ } }); files = @($Files | ForEach-Object { @{ path = $_ } }) }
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
    # Not a queue ref: fails closed.
    $r = Invoke-Gate 'main'
    Check ($r.Code -ne 0 -and $r.Out -match "isn't a queue ref") "a ref without a PR number fails closed (exit $($r.Code): $($r.Out))"
    # main's pr_checks.py without queue-gate (until this lands): skipped, with a warning.
    $old = Join-Path $dir 'old_pr_checks.py'
    [IO.File]::WriteAllText($old, "import sys`nsys.exit(2)`n", $utf8)
    $r = Invoke-Gate $ref7 $old
    Check ($r.Code -eq 0 -and $r.Out -match 'no queue-gate yet') "main without queue-gate skips the gate (exit $($r.Code): $($r.Out))"
} finally {
    foreach ($v in 'FAKE', 'REPO', 'HEAD_REF', 'FLEET', 'RUNNER_TEMP', 'GH_TOKEN', 'QUEUE_GATE_WAITS') {
        Remove-Item "Env:$v" -ErrorAction SilentlyContinue
    }
    Remove-Item -Recurse -Force -LiteralPath $dir -ErrorAction SilentlyContinue
}
if ($failed -gt 0) { Write-Host "$failed check(s) failed" -ForegroundColor Red; exit 1 }
Write-Host 'ok'
exit 0
