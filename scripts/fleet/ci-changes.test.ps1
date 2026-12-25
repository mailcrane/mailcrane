<#
.SYNOPSIS
Tests ci.yml's job picker (the `changes` job's "Pick the jobs this change needs" step) on pushes to main
(#2054): a docs- or fleet-only push skips the app jobs, a push of app code, a workflow file or an unknown
path runs them, and a push without a usable previous commit runs everything and says why.

.DESCRIPTION
Runs the step's own script, cut out of .github/workflows/ci.yml, under Git's bash (not WSL's, which can
come first on PATH) in a scratch repository whose commits play main's history, with a fake gh that
answers the merge-queue lookup. Nothing reaches GitHub.
#>
. (Join-Path $PSScriptRoot 'git-clean-env.ps1')
$null = Clear-GitEnv   # a hook's GIT_DIR and friends would send this test's git calls to the real repository (#2392)
$ErrorActionPreference = 'Stop'
$failed = 0
function Check([bool] $Ok, [string] $What) {
    if ($Ok) { return }
    Write-Host "FAIL: $What" -ForegroundColor Red
    $script:failed++
}

# Git's bash: up from git.exe (Git\cmd, Git\bin or Git\mingw64\bin) to the folder holding bin\bash.exe.
$gitExe = (Get-Command git -ErrorAction Stop).Source
$bash = $null
$up = Split-Path $gitExe -Parent
for ($i = 0; $i -lt 4 -and $up -and -not $bash; $i++) {
    $bash = @((Join-Path $up 'bin\bash.exe'), (Join-Path $up 'usr\bin\bash.exe')) | Where-Object { Test-Path $_ } | Select-Object -First 1
    $up = Split-Path $up -Parent
}
if (-not $bash) { Write-Host "FAIL: no Git bash next to $gitExe" -ForegroundColor Red; exit 1 }

# The step's script: the block under "Pick the jobs this change needs"'s `run: |`, dedented.
$yaml = [IO.File]::ReadAllText((Join-Path $PSScriptRoot '..\..\.github\workflows\ci.yml')) -replace "`r", ''
$lines = $yaml -split "`n"
$start = [Array]::FindIndex($lines, [Predicate[string]] { param($l) $l -match '^\s+- name: Pick the jobs this change needs\s*$' })
Check ($start -ge 0) 'the job picker step is in ci.yml'
if ($start -lt 0) { exit 1 }
$run = [Array]::FindIndex($lines, $start, [Predicate[string]] { param($l) $l -match '^\s+run: \|\s*$' })
$indent = ($lines[$run + 1] -replace '^(\s*).*$', '$1').Length
$body = foreach ($l in $lines[($run + 1)..($lines.Count - 1)]) {
    if ($l.Trim() -and ($l -replace '^(\s*).*$', '$1').Length -lt $indent) { break }
    if ($l.Length -ge $indent) { $l.Substring($indent) } else { '' }
}
$stepScript = $body -join "`n"
Check ($stepScript -match 'GITHUB_OUTPUT') 'the step script was cut out whole'
# The env block passes `before` and `forced` through env, never inlined into run: (#2054).
$stepText = ($lines[$start..$run]) -join "`n"
Check ($stepText -match 'BEFORE: \$\{\{ github\.event\.before \}\}' -and $stepText -match 'FORCED: \$\{\{ github\.event\.forced \}\}') 'before and forced come through env'
Check ($stepScript -notmatch '\$\{\{') 'the step script inlines no expression'
# A daily scheduled run checks everything, so the gaps the push classes leave are closed (review finding 2).
Check (@($lines -match '^  schedule:').Count -eq 1) 'ci.yml has a schedule trigger'
# Each push run checks only its own commits, so no push run may be dropped as a pending duplicate: every
# push to main has a concurrency group of its own (#2054).
$group = @($lines | Where-Object { $_ -match '^  group: ' } | Select-Object -First 1)
Check ("$group" -match 'github\.event_name == ''push'' && format\(''-\{0\}'', github\.sha\)') "each push to main has its own concurrency group: $group"

$dir = Join-Path ([IO.Path]::GetTempPath()) "ci-changes-test-$PID"
Remove-Item -LiteralPath $dir -Recurse -Force -ErrorAction SilentlyContinue
$repo = Join-Path $dir 'repo'
New-Item -ItemType Directory -Force -Path $repo | Out-Null
$unix = $dir -replace '\\', '/'
$utf8 = New-Object Text.UTF8Encoding $false

# main's history: one commit per change, each a SHA the cases below push.
function Invoke-Git([string[]] $GitArgs) {
    $ErrorActionPreference = 'Continue'
    $out = & git -C $repo -c user.name=test -c user.email=test@example.org -c core.autocrlf=false @GitArgs 2>&1
    if ($LASTEXITCODE -ne 0) { throw "git $($GitArgs -join ' ') failed: $out" }
    return "$($out | Select-Object -Last 1)".Trim()
}
function New-Commit([string] $Message, [hashtable] $Files) {
    foreach ($k in $Files.Keys) {
        $path = Join-Path $repo $k
        New-Item -ItemType Directory -Force -Path (Split-Path $path -Parent) | Out-Null
        [IO.File]::WriteAllText($path, $Files[$k], $utf8)
    }
    Invoke-Git @('add', '-A') | Out-Null
    Invoke-Git @('commit', '-q', '-m', $Message) | Out-Null
    return Invoke-Git @('rev-parse', 'HEAD')
}
Invoke-Git @('init', '-q') | Out-Null
$c0 = New-Commit 'base' @{ 'core/src/lib.rs' = "a`n"; 'android/app/A.kt' = "a`n"; 'scripts/fleet/x.ps1' = "a`n"; 'docs/a.md' = "a`n"; '.github/workflows/ci.yml' = "a`n"; '.github/workflows/other.yml' = "a`n" }
$fleet = New-Commit 'fleet' @{ 'scripts/fleet/x.ps1' = "b`n"; '.claude/agents/r.md' = "b`n" }
$docs = New-Commit 'docs' @{ 'docs/a.md' = "b`n"; 'website/index.html' = "b`n" }
$core = New-Commit 'core' @{ 'core/src/lib.rs' = "b`n" }
$fleet2 = New-Commit 'fleet again' @{ 'scripts/fleet/x.ps1' = "c`n" }
$android = New-Commit 'android' @{ 'android/app/A.kt' = "b`n" }
$ciFile = New-Commit 'ci.yml' @{ '.github/workflows/ci.yml' = "b`n" }
$otherWf = New-Commit 'another workflow' @{ '.github/workflows/other.yml' = "b`n" }
$unknown = New-Commit 'a new top-level file' @{ 'foo.txt' = "b`n" }
$mixed = New-Commit 'core and fleet together' @{ 'core/src/lib.rs' = "a`n"; 'scripts/fleet/x.ps1' = "d`n" }
# Files a fleet test reads without being under scripts/fleet (#1990), one commit each; the pull request
# cases below compare each with its parent.
$fleetDoc = New-Commit 'docs/fleet.md' @{ 'docs/fleet.md' = "# Rules for every seat`n" }
$agentMd = New-Commit 'a role file' @{ '.claude/agents/mailcrane-dev.md' = "b`n" }
$boardSync = New-Commit 'board-sync.yml' @{ '.github/workflows/board-sync.yml' = "b`n" }
$agentsMd = New-Commit 'AGENTS.md' @{ 'AGENTS.md' = "b`n" }
$readme = New-Commit 'README.md' @{ 'README.md' = "b`n" }
$changelog = New-Commit 'a changelog fragment' @{ 'docs/changelog.d/1234.fix.md' = "Fixed a thing.`n" }
# fleet-sections.test.ps1 reads every .md under docs, fragments too, so a linked fragment runs fleet.
$changelogLinked = New-Commit 'a changelog fragment with a link' @{ 'docs/changelog.d/1235.fix.md' = "See fleet.md#rules-for-every-seat.`n" }
$arch = New-Commit 'docs/architecture.md' @{ 'docs/architecture.md' = "No link to the fleet doc here.`n" }
$linked = New-Commit 'a doc that links to fleet.md#' @{ 'docs/guide.md' = "See [rules](fleet.md#rules-for-every-seat).`n" }
$linkedSh = New-Commit 'a script that links to fleet.md#' @{ 'scripts/helper.sh' = "# see docs/fleet.md#rules-for-every-seat`n" }
$plainSh = New-Commit 'a script with no fleet link' @{ 'scripts/other.sh' = "echo hi`n" }
$maestro = New-Commit 'the maestro screens map' @{ 'android/maestro/screens.json' = "{}`n" }
# qa-batch.test.ps1 lists android/app/src/main (git ls-files) and checks the Maestro flow files exist: a file
# added or edited under src/main is fine, one deleted or renamed away is not; any maestro change counts.
$srcAdded = New-Commit 'a file under src/main' @{ 'android/app/src/main/K.kt' = "a`n" }
$srcEdited = New-Commit 'edit it' @{ 'android/app/src/main/K.kt' = "b`n" }
$flow = New-Commit 'a maestro flow' @{ 'android/maestro/flows/open.yaml' = "b`n" }
Invoke-Git @('rm', '-q', 'android/app/src/main/K.kt') | Out-Null
Invoke-Git @('commit', '-q', '-m', 'delete it') | Out-Null
$srcDeleted = Invoke-Git @('rev-parse', 'HEAD')
# A doc with a link, then moved out of docs/: --no-renames lists the old path, absent at HEAD.
Invoke-Git @('mv', 'docs/guide.md', 'website/guide.md') | Out-Null
$moved = Invoke-Git @('commit', '-q', '-m', 'move the linked doc out of docs/') | Out-Null
$moved = Invoke-Git @('rev-parse', 'HEAD')
# What the lint job and the Rust test shards read (#2972), one commit each, compared with its parent.
$ktTest = New-Commit 'a Kotlin unit test' @{ 'android/app/src/test/T.kt' = "a`n" }
$ktDevice = New-Commit 'a device test' @{ 'android/app/src/androidTest/D.kt' = "a`n" }
$gradleFile = New-Commit 'build.gradle.kts' @{ 'android/app/build.gradle.kts' = "a`n" }
$resFile = New-Commit 'a string resource' @{ 'android/app/src/main/res/values/s.xml' = "a`n" }
$androidMisc = New-Commit 'another android file' @{ 'android/gradle.properties' = "a`n" }
$prepushFile = New-Commit 'prepush.sh' @{ 'scripts/fleet/prepush.sh' = "a`n" }
$prChecks = New-Commit 'pr_checks.py' @{ 'scripts/pr_checks.py' = "a`n" }
$pyTest = New-Commit 'a scripts Python test' @{ 'scripts/test_x.py' = "a`n" }
$fleetScript = New-Commit 'a fleet script' @{ 'scripts/fleet/y.ps1' = "a`n" }
# A merge group's base: the commit before each head.
$ktTestBase = Invoke-Git @('rev-parse', "$ktTest^")
$fleetScriptBase = Invoke-Git @('rev-parse', "$fleetScript^")
# The step fetches `before` from origin: here the repository itself, which has every commit.
Invoke-Git @('remote', 'add', 'origin', ($repo -replace '\\', '/')) | Out-Null

# The fake gh answers the merge-queue lookup: how many successful merge_group runs the commit has.
$prelude = @'
gh() {
  case "$*" in
    "api repos/"*"/actions/runs?event=merge_group"*) cat "$FAKE/queued" ;;
    "api repos/"*"/actions/runs?event=push"*) [ -f "$FAKE/passfail" ] && return 1; cat "$FAKE/passed" ;;
    *) echo "fake gh: unexpected $*" >&2; return 1 ;;
  esac
}
cd "$FAKE/repo"
'@
[IO.File]::WriteAllText("$dir\step.sh", ($prelude + "`n" + $stepScript + "`n"), $utf8)

# One case: the step's outputs as a hashtable, plus its log and exit code.
function Invoke-Pick([string] $Event = 'push', [string] $MergeBase = '', [string] $Head, [string] $Before = '', [string] $Forced = 'false', [int] $Queued = 0, [int] $Passed = 1, [switch] $LookupFails) {
    Invoke-Git @('checkout', '-q', '--detach', $Head) | Out-Null
    [IO.File]::WriteAllText("$dir\queued", "$Queued`n", $utf8)
    [IO.File]::WriteAllText("$dir\passed", "$Passed`n", $utf8)
    Remove-Item -LiteralPath "$dir\passfail" -ErrorAction SilentlyContinue
    if ($LookupFails) { [IO.File]::WriteAllText("$dir\passfail", "x", $utf8) }
    [IO.File]::WriteAllText("$dir\out", '', $utf8)
    New-Item -ItemType Directory -Force -Path "$dir\tmp" | Out-Null
    $env:FAKE = $unix
    $env:EVENT = $Event; $env:ACTION = ''; $env:HEAD_SHA = ''; $env:SHA = $Head; $env:REPO = 'o/n'; $env:GH_TOKEN = 'unused'
    $env:MERGE_GROUP_BASE = $MergeBase; $env:BEFORE = $Before; $env:FORCED = $Forced
    $env:RUNNER_TEMP = "$unix/tmp"; $env:GITHUB_OUTPUT = "$unix/out"
    $ErrorActionPreference = 'Continue'
    $out = & $bash "$unix/step.sh" 2>&1 | ForEach-Object { "$_" }
    $code = $LASTEXITCODE
    $ErrorActionPreference = 'Stop'
    $o = @{}
    foreach ($l in [IO.File]::ReadAllLines("$dir\out")) { if ($l -match '^(\w+)=(.*)$') { $o[$Matches[1]] = $Matches[2] } }
    [pscustomobject]@{ O = $o; Out = ($out -join "`n"); Code = $code }
}
# "lint=.. linux=.. apk=.. windows=.. fleet=.. actionlint=.." from a case's outputs, to compare in one go.
function Format-Jobs($R) { ('lint', 'linux', 'apk', 'windows', 'fleet', 'actionlint' | ForEach-Object { "$_=$($R.O[$_])" }) -join ' ' }
function Test-Pick([string] $What, $R, [string] $Want) {
    $got = Format-Jobs $R
    Check ($R.Code -eq 0 -and $got -eq $Want) "$What`n  want $Want`n  got  $got (exit $($R.Code))`n$($R.Out)"
}
$all = 'lint=true linux=true apk=true windows=true fleet=true actionlint=false'
$apkOnly = 'lint=false linux=false apk=true windows=false fleet=false actionlint=false'
$nothing = 'lint=false linux=false apk=false windows=false fleet=false actionlint=false'

# 1. A fleet-only push that came through the queue: nothing to build (acceptance 1).
$r = Invoke-Pick -Head $fleet -Before $c0 -Queued 1
Test-Pick 'a queued fleet-only push builds nothing' $r $nothing
Check ($r.Out -match 'changes no app code') "the log says why no APK is built: $($r.Out)"
# A fleet-only push straight to main (not queued): lint and fleet, no app jobs.
Test-Pick 'a fleet-only push not from the queue runs fleet only (#2972)' (Invoke-Pick -Head $fleet -Before $c0) 'lint=false linux=false apk=false windows=false fleet=true actionlint=false'
# Docs only: nothing at all, queued or not.
Test-Pick 'a queued docs-only push builds nothing' (Invoke-Pick -Head $docs -Before $fleet -Queued 1) $nothing
Test-Pick 'a docs-only push not from the queue runs nothing' (Invoke-Pick -Head $docs -Before $fleet) $nothing

# 2. App code, a workflow file or an unknown path: the APK as today (acceptance 2).
Test-Pick 'a queued core push builds the APK only' (Invoke-Pick -Head $core -Before $docs -Queued 1) $apkOnly
Test-Pick 'a core push not from the queue runs everything' (Invoke-Pick -Head $core -Before $docs) 'lint=true linux=true apk=true windows=true fleet=false actionlint=false'
Test-Pick 'a queued android push builds the APK only' (Invoke-Pick -Head $android -Before $fleet2 -Queued 1) $apkOnly
Test-Pick 'an android push not from the queue skips only Windows and fleet' (Invoke-Pick -Head $android -Before $fleet2) 'lint=true linux=true apk=true windows=false fleet=false actionlint=false'
# ci.yml means every job; actionlint stays off on a push (#1201).
Test-Pick 'a ci.yml push not from the queue runs everything, actionlint off' (Invoke-Pick -Head $ciFile -Before $android) $all
Test-Pick 'a queued ci.yml push builds the APK' (Invoke-Pick -Head $ciFile -Before $android -Queued 1) $apkOnly
# Another workflow file is fleet work, as in a pull request; fleet tests read workflow files (#1990).
Test-Pick 'another workflow file runs lint and fleet (#1990), actionlint off' (Invoke-Pick -Head $otherWf -Before $ciFile) 'lint=true linux=false apk=false windows=false fleet=true actionlint=false'
Test-Pick 'an unknown top-level file runs every job but fleet' (Invoke-Pick -Head $unknown -Before $otherWf) 'lint=true linux=true apk=true windows=true fleet=false actionlint=false'
Test-Pick 'a queued unknown top-level file builds the APK' (Invoke-Pick -Head $unknown -Before $otherWf -Queued 1) $apkOnly
# One commit that changes app code and fleet files (or reverts app code) is code.
Test-Pick 'core and fleet in one push builds the APK' (Invoke-Pick -Head $mixed -Before $unknown -Queued 1) $apkOnly

# Several commits in one push: against `before`, not HEAD^1, whose diff is fleet only.
$r = Invoke-Pick -Head $fleet2 -Before $docs -Queued 1
Test-Pick 'a push of a core commit then a fleet commit builds the APK' $r $apkOnly
Check ($r.Out -match 'core/src/lib\.rs') "the changed files listed include the earlier commit's: $($r.Out)"

# 3. No usable `before`: everything, and the log says why (acceptance 3).
$r = Invoke-Pick -Head $fleet -Before ('0' * 40)
Test-Pick 'an all-zero before runs everything' $r $all
Check ($r.Out -match 'no previous commit') "the log says before was all zeros: $($r.Out)"
$r = Invoke-Pick -Head $fleet -Before ''
Test-Pick 'a missing before runs everything' $r $all
Check ($r.Out -match "no previous commit \(before=''\)") "the log says before was missing: $($r.Out)"
$r = Invoke-Pick -Head $fleet -Before 'not-a-sha; echo injected'
Test-Pick 'a before that is not a SHA runs everything' $r $all
Check ($r.Out -notmatch '(?m)^injected$') "a strange before is never run: $($r.Out)"
$r = Invoke-Pick -Head $fleet -Before ('1234567' * 5 + '12345')
Test-Pick 'an unfetchable before runs everything' $r $all
Check ($r.Out -match "can't be fetched") "the log says before couldn't be fetched: $($r.Out)"
$r = Invoke-Pick -Head $fleet -Before $c0 -Forced 'true'
Test-Pick 'a force-push runs everything' $r $all
Check ($r.Out -match 'force-push') "the log says it was a force-push: $($r.Out)"
# With no usable before but a queue pass, the APK is still built, as before #2054.
Test-Pick 'a queued push without a before builds the APK' (Invoke-Pick -Head $fleet -Before ('0' * 40) -Queued 1) $apkOnly

# A previous tip with no successful CI run (failed, cancelled, still running), or a lookup that fails, is not a
# trusted base: everything runs, so a later docs or fleet push never hides it (review finding 1).
$r = Invoke-Pick -Head $fleet -Before $c0 -Passed 0
Test-Pick 'a before whose run did not pass runs everything' $r $all
Check ($r.Out -match 'no successful CI run') "the log says why: $($r.Out)"
$r = Invoke-Pick -Head $fleet -Before $c0 -LookupFails
Test-Pick 'a failing run lookup runs everything' $r $all
Test-Pick 'a failed before with a queue pass builds the APK only' (Invoke-Pick -Head $fleet -Before $c0 -Passed 0 -Queued 1) $apkOnly

# 4. The files a fleet test reads run the fleet jobs (#1990), on a pull request (against HEAD^1).
$fleetOnly = 'lint=false linux=false apk=false windows=false fleet=true actionlint=false'
$none = 'lint=false linux=false apk=false windows=false fleet=false actionlint=false'
foreach ($c in @(
        @('docs/fleet.md', $fleetDoc, $fleetOnly),
        @('a role file under .claude/agents (lint reads none of it, #2972)', $agentMd, 'lint=false linux=false apk=false windows=false fleet=true actionlint=false'),
        @('AGENTS.md', $agentsMd, $fleetOnly),
        @('README.md', $readme, $fleetOnly),
        @('a docs file that links to fleet.md#rules-for-every-seat', $linked, $fleetOnly),
        @('a docs file with no fleet.md#', $arch, $none),
        @('a changelog fragment', $changelog, $none),
        @('a changelog fragment that links to fleet.md#', $changelogLinked, $fleetOnly),
        @('a file added under android/app/src/main', $srcAdded, 'lint=true linux=true apk=true windows=false fleet=false actionlint=false'),
        @('an edit under android/app/src/main', $srcEdited, 'lint=true linux=true apk=true windows=false fleet=false actionlint=false'),
        @('a Maestro flow', $flow, 'lint=true linux=true apk=true windows=false fleet=true actionlint=false'),
        @('a file deleted under android/app/src/main', $srcDeleted, 'lint=true linux=true apk=true windows=false fleet=true actionlint=false'),
        @('a script outside scripts/fleet that links to fleet.md#', $linkedSh, 'lint=true linux=true apk=true windows=true fleet=true actionlint=false'),
        @('a script outside scripts/fleet with no link', $plainSh, 'lint=true linux=true apk=true windows=true fleet=false actionlint=false'),
        @('android/maestro/screens.json', $maestro, 'lint=true linux=true apk=true windows=false fleet=true actionlint=false'),
        # A doc moved out of docs/: the old path is gone at HEAD and must not fail the step.
        @('a linked doc moved out of docs/', $moved, $none)
    )) {
    Test-Pick "a pull request that changes only $($c[0]) runs fleet as expected" (Invoke-Pick -Event 'pull_request' -Head $c[1]) $c[2]
}
# board-sync.yml: another workflow keeps lint and actionlint and now also runs fleet.
Test-Pick 'a pull request that changes only board-sync.yml runs fleet, lint and actionlint' (Invoke-Pick -Event 'pull_request' -Head $boardSync) 'lint=true linux=false apk=false windows=false fleet=true actionlint=true'
# A queued push of these files still builds nothing: the queue ran fleet on the commit already.
Test-Pick 'a queued docs/fleet.md push builds nothing' (Invoke-Pick -Head $fleetDoc -Before $mixed -Queued 1) $none

# 5. The Rust test shards and lint follow what they read (#2972). `rust` is its own output.
function Test-Rust([string] $What, $R, [string] $Want, [string] $WantLint) {
    Check ($R.Code -eq 0 -and $R.O['rust'] -eq $Want -and $R.O['lint'] -eq $WantLint) "$What`n  want rust=$Want lint=$WantLint`n  got  rust=$($R.O['rust']) lint=$($R.O['lint']) (exit $($R.Code))`n$($R.Out)"
}
Test-Rust 'a Kotlin unit test skips the Rust tests' (Invoke-Pick -Event 'pull_request' -Head $ktTest) 'false' 'true'
Test-Rust 'a device test skips the Rust tests' (Invoke-Pick -Event 'pull_request' -Head $ktDevice) 'false' 'true'
Test-Rust 'build.gradle.kts runs the Rust tests (xtask reads it)' (Invoke-Pick -Event 'pull_request' -Head $gradleFile) 'true' 'true'
Test-Rust 'a string resource runs the Rust tests (ffi build.rs reads res)' (Invoke-Pick -Event 'pull_request' -Head $resFile) 'true' 'true'
Test-Rust 'an android file no rule names runs the Rust tests' (Invoke-Pick -Event 'pull_request' -Head $androidMisc) 'true' 'true'
Test-Rust 'a main-source Kotlin edit runs the Rust tests' (Invoke-Pick -Event 'pull_request' -Head $srcEdited) 'true' 'true'
Test-Rust 'core runs the Rust tests' (Invoke-Pick -Event 'pull_request' -Head $core) 'true' 'true'
Test-Rust 'a fleet script skips the Rust tests and lint' (Invoke-Pick -Event 'pull_request' -Head $fleetScript) 'false' 'false'
Test-Rust 'prepush.sh runs lint (the ktlint pin check)' (Invoke-Pick -Event 'pull_request' -Head $prepushFile) 'false' 'true'
Test-Rust 'pr_checks.py runs lint' (Invoke-Pick -Event 'pull_request' -Head $prChecks) 'false' 'true'
Test-Rust 'a scripts Python test runs lint' (Invoke-Pick -Event 'pull_request' -Head $pyTest) 'false' 'true'
Test-Rust 'a workflow file runs lint (a Python test reads maestro.yml)' (Invoke-Pick -Event 'pull_request' -Head $boardSync) 'false' 'true'
# A merge group keeps every job it ran before (#2972).
Test-Rust 'a merge group with a Kotlin test still runs the Rust tests' (Invoke-Pick -Event 'merge_group' -MergeBase $ktTestBase -Head $ktTest) 'true' 'true'
Test-Rust 'a merge group with a fleet script still runs lint' (Invoke-Pick -Event 'merge_group' -MergeBase $fleetScriptBase -Head $fleetScript) 'false' 'true'
# The full run (no base) and the schedule check everything, rust too.
Test-Rust 'a hand-started run runs the Rust tests' (Invoke-Pick -Event 'workflow_dispatch' -Head $ktTest -Before $c0) 'true' 'true'

# Hand-started runs check everything, whatever changed.
Test-Pick 'a hand-started run checks everything' (Invoke-Pick -Event 'workflow_dispatch' -Head $fleet -Before $c0) $all

Remove-Item -LiteralPath $dir -Recurse -Force -ErrorAction SilentlyContinue
if ($failed -gt 0) { Write-Host "$failed check(s) failed" -ForegroundColor Red; exit 1 }
Write-Host 'ci-changes: all checks passed'
exit 0
