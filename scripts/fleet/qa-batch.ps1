<#
.SYNOPSIS
Tests every PR waiting on QA in one emulator session: install each head's APK, open the touched screens,
run the mapped Maestro flows, take light, dark and 2.0x screenshots (#1082, QA-3).

.DESCRIPTION
    scripts/fleet/qa-batch.ps1 -Pr 1101,1103

The remote VM isn't a heavy job (docs/fleet.md, QA), so nothing wraps it. Only a local emulator ("local":
true in the config) uses laptop memory: run that one inside the heavy-job lock, taken once for the batch:
`scripts/fleet/heavy.ps1 powershell -File scripts/fleet/qa-batch.ps1 -Pr 1101 -Emulator local1`.

Order of work:
1. Emulators. It reads scripts/fleet/qa-emulators.json: a list of {name, port, host, local, avd, enabled, fallback}.
   A remote emulator is the adb device <host>:<port> (host defaults to 127.0.0.1, the SSH tunnel's end;
   the tunnel and the VM are QA's to open and stop, rule 12); the script runs `adb connect` to it. A
   "local": true one is emulator-<port>, booted from the qa-ready snapshot of its "avd" (default
   qa-ready) when it isn't up (-memory 2048 -cores 2 -no-snapshot-save, no window). Before anything else touches a device, ro.kernel.qemu or ro.boot.qemu
   must be 1. Never the serial: a remote emulator doesn't look like one (#575). Anything else stops the
   whole run, so a phone is never touched.
2. PRs go to the emulators in turn (the first PR to the first emulator, the second to the next, and so on)
   and run one after another. An emulator with "fallback": true joins the default run only when it is already
   reachable; with -Emulator, exactly the named ones are used. -Emulator limits the run to the named ones.
3. For each PR: its head SHA (gh pr view), its APK (<ApkDir>/<sha>.apk, or the android-debug-apk artifact
   of the newest successful CI run of that commit that has one, downloaded once), then `adb install -r`.
4. The files the PR changes (gh pr diff --name-only) go through android/maestro/screens.json: each
   "paths" rule whose glob matches adds its screens and flows. With no match, the PR only gets the
   "inbox" screen as a smoke test.
5. For each screen and each of light, dark and 2.0x: set `cmd uimode night`, set `font_scale`, run the
   screen's "open" flow, then screencap and pull the PNG to .worktrees/qa-artifacts/<pr>/<screen>-
   <light|dark|2.0x>.png (the names qa-shots.ps1 turns into captions). Then each mapped flow runs once.
   A flow entry in screens.json is a path, or {"file": <path>, "needs": "dev-mail"} for a flow that signs in
   to dev-mail (android/maestro/mail/, #2252). Before the first of those, `emu.ps1 dev-mail status` runs
   once: when dev-mail is down they are skipped with "dev-mail is not running", not failed. When it is up
   they get the account from docs/dev-mail.md's table as `maestro test -e MAIL_USER=... -e MAIL_PASSWORD=...`.
   dev-mail sets up only the emulators it found when it started (its CA and `adb reverse`), so each
   emulator's `adb reverse --list` must show tcp:1993; if not, its mail flows are skipped with "dev-mail
   ports are not reversed to <serial>" (restart dev-mail with that emulator up), not failed.
   Any other "needs" word is skipped with a warning, never run.
6. At the end the emulators are put back to light and 1.0, also on an error. A local emulator this run
   booted is killed (`adb emu kill`); one that was already running is left up. A remote one is powered
   off with `adb shell reboot -p` (`emu kill` needs an emulator-NNNN serial and the console port, which a
   tunnel doesn't give) and disconnected. Stopping the VM and closing the tunnel stay QA's job.
   Old PNGs in qa-artifacts/<pr>/ are deleted first, and a screenshot counts only if screencap and pull
   both succeeded, so nothing from an earlier head is judged as this one. One PR failing is recorded in
   the summary and the rest go on.

It does not judge and does not record a pass. It prints a summary and writes it to
qa-artifacts/batch-summary.txt. QA looks at the images, then records each verdict with qa-pass.ps1 on
the exact head, and uploads the images with qa-shots.ps1.

.PARAMETER Pr
The PR numbers, merge-blocking first.

.PARAMETER Emulator
Only these emulator names from the config, fallback ones included. Default: every enabled one, plus a fallback one only when it is already up.

.PARAMETER Config
The emulator config. Default: qa-emulators.json beside this script.

.PARAMETER ApkDir
Where head APKs are found and downloaded to. Default: qa-artifacts/apk.

.PARAMETER KeepRunning
Don't kill the emulators at the end. Only for a person debugging; the fleet never uses it (rule 12).

.PARAMETER LatestMain
Instead of a batch: download main's newest debug APK to <ApkDir>/<sha>.apk and print its path, for the
phone or an emulator (`adb install -r <path>`). It takes the newest successful push run of ci.yml on
main that has the android-debug-apk artifact: a push that changes only docs or fleet files builds no APK
(#2054), so the newest run often has none. No emulator is touched. With -DryRun it only names the run.

.EXAMPLE
scripts/fleet/qa-batch.ps1 -Pr 1101 -DryRun
Prints what it would do for #1101, in order, and runs nothing.

.EXAMPLE
scripts/fleet/qa-batch.ps1 -LatestMain
Downloads main's newest debug APK and prints its path.

.NOTES
For the tests: QA_BATCH_ADB, QA_BATCH_MAESTRO, QA_BATCH_GH and QA_BATCH_EMULATOR swap adb, maestro, gh
and the emulator binary for fake scripts; QA_BATCH_EMU swaps emu.ps1 (only its `dev-mail status` is
run); QA_BATCH_ROOT moves qa-artifacts; QA_BATCH_MAP moves screens.json.
QA_BATCH_JAVA swaps the java binary the preflight runs.

Exit codes: 0 all good, 1 a PR failed or the run was refused, 2 Maestro or Java 17+ is missing (preflight, #2321:
nothing is touched, CI's maestro.yml result for each head is printed as context, -DryRun exits 0).
#>
[CmdletBinding(DefaultParameterSetName = 'Batch')]
param(
    [Parameter(Mandatory, ParameterSetName = 'Batch')] [string[]] $Pr,
    [Parameter(Mandatory, ParameterSetName = 'Main')] [switch] $LatestMain,
    [string[]] $Emulator,
    [string] $Config,
    [string] $ApkDir,
    [switch] $DryRun,
    [switch] $KeepRunning,
    [string] $Repo = 'mailcrane/mailcrane'
)
$ErrorActionPreference = 'Stop'
# $PSScriptRoot is empty in a param default in Windows PowerShell, so the default is set here.
if (-not $Config) { $Config = Join-Path $PSScriptRoot 'qa-emulators.json' }

# Not Write-Error: under 'Stop' it throws, exit is never reached and the finally block would overwrite the
# last good batch-summary.txt with an empty one.
function Exit-Refused([string] $Why) { [Console]::Error.WriteLine("qa-batch: $Why"); exit 1 }
function Tool([string] $Name, [string] $Default) {
    $v = [Environment]::GetEnvironmentVariable($Name)
    if ($v) { return $v } else { return $Default }
}
$adbExe = Tool 'QA_BATCH_ADB' 'adb'
$ghExe = Tool 'QA_BATCH_GH' 'gh'
$maestroExe = Tool 'QA_BATCH_MAESTRO' 'maestro'
$emuExe = Tool 'QA_BATCH_EMULATOR' 'emulator'
$emuScript = Tool 'QA_BATCH_EMU' (Join-Path $PSScriptRoot 'emu.ps1')

$repoRoot = (git rev-parse --show-toplevel).Trim()
$root = if ($env:QA_BATCH_ROOT) { $env:QA_BATCH_ROOT } else {
    $common = (git rev-parse --path-format=absolute --git-common-dir).Trim()
    Join-Path (Split-Path $common -Parent) '.worktrees/qa-artifacts'
}
if (-not $ApkDir) { $ApkDir = Join-Path $root 'apk' }
$mapPath = if ($env:QA_BATCH_MAP) { $env:QA_BATCH_MAP } else { Join-Path $repoRoot 'android/maestro/screens.json' }

# Invoke-Native, Invoke-Adb, Test-DeviceState, Get-Serial, Test-IsEmulator and the config reader: shared with
# emu.ps1 (#1950), which guards the same way.
. (Join-Path $PSScriptRoot 'emu-guard.ps1')

# gh's stdout as lines, or $null when it failed.
function Invoke-GhLines([string[]] $GhArgs) {
    $r = Invoke-Native $ghExe $GhArgs
    if ($r.Code -ne 0) { return $null }
    return @($r.Out -split "`n")
}

# The first of these CI runs (newest first) that still has the android-debug-apk artifact, or $null. A run
# can pass without one: a push of only docs or fleet files skips android-apk (#2054). The jq filter has no
# double quotes: Windows PowerShell 5.1 passes them to a native program unescaped.
function Find-ApkRun([string[]] $RunIds) {
    foreach ($id in @($RunIds | ForEach-Object { "$_".Trim() } | Where-Object { $_ -match '^\d+$' })) {
        $names = Invoke-GhLines @('api', "repos/$Repo/actions/runs/$id/artifacts", '--jq', '.artifacts[] | select(.expired | not) | .name')
        # A failed call is not "no APK": moving on would quietly hand back an older build.
        if ($null -eq $names) { Exit-Refused "can't list run $id's artifacts (gh failed), so not falling back to an older run." }
        if (@($names | Where-Object { "$_".Trim() -eq 'android-debug-apk' }).Count -gt 0) { return $id }
    }
    return $null
}

# Downloads run $RunId's debug APK to <ApkDir>/<sha>.apk; its path, or $null.
function Save-RunApk([string] $RunId, [string] $Sha) {
    $path = Join-Path $ApkDir "$Sha.apk"
    $tmp = Join-Path $ApkDir "dl-$Sha"
    New-Item -ItemType Directory -Force $tmp | Out-Null
    try {
        Invoke-GhLines @('run', 'download', $RunId, '--repo', $Repo, '-n', 'android-debug-apk', '-D', $tmp) | Out-Null
        $apk = Get-ChildItem -LiteralPath $tmp -Filter *.apk -Recurse | Select-Object -First 1
        if (-not $apk) { return $null }
        Move-Item -LiteralPath $apk.FullName -Destination $path -Force
        return $path
    }
    finally { Remove-Item -LiteralPath $tmp -Recurse -Force -ErrorAction SilentlyContinue }
}

# -LatestMain: main's newest debug APK, from the newest successful push run that has one (#2054).
if ($LatestMain) {
    $rows = Invoke-GhLines @('run', 'list', '--repo', $Repo, '--workflow', 'ci.yml', '--branch', 'main', '--event', 'push',
        '--status', 'success', '--limit', '20', '--json', 'databaseId,headSha')
    $runs = $null
    # Windows PowerShell's ConvertFrom-Json emits a JSON list as one object: the ForEach-Object unrolls it.
    if ($null -ne $rows) { try { $runs = @((($rows -join "`n") | ConvertFrom-Json) | ForEach-Object { $_ }) } catch { $runs = $null } }
    if ($null -eq $runs) { Exit-Refused "can't read main's CI runs." }
    $shas = @{}
    $ids = foreach ($run in $runs) {
        if ("$($run.databaseId)" -match '^\d+$' -and "$($run.headSha)" -match '^[0-9a-f]{40}$') { $shas["$($run.databaseId)"] = "$($run.headSha)"; "$($run.databaseId)" }
    }
    $runId = Find-ApkRun @($ids)
    if (-not $runId) { Exit-Refused "none of main's newest $(@($ids).Count) successful push runs has an android-debug-apk artifact." }
    $sha = $shas[$runId]
    $skipped = [array]::IndexOf(@($ids), $runId)
    $note = if ($skipped -gt 0) { "; skipped $skipped newer run(s) without one" } else { '' }
    if ($DryRun) { Write-Output "qa-batch: main's newest APK is in run $runId ($($sha.Substring(0, 7))$note); dry run, not downloaded"; exit 0 }
    New-Item -ItemType Directory -Force $ApkDir | Out-Null
    $path = Join-Path $ApkDir "$sha.apk"
    if (-not (Test-Path -LiteralPath $path)) { $path = Save-RunApk $runId $sha }
    if (-not $path) { Exit-Refused "run $runId's android-debug-apk couldn't be downloaded." }
    Write-Output "qa-batch: main's newest APK, run $runId ($($sha.Substring(0, 7))$note):"
    Write-Output $path
    exit 0
}

# A glob with ** (any depth) and * (inside one folder) as a regex.
function ConvertTo-GlobRegex([string] $Glob) {
    $sb = New-Object Text.StringBuilder '^'
    $i = 0
    while ($i -lt $Glob.Length) {
        $c = $Glob[$i]
        if ($c -eq '*' -and $i + 1 -lt $Glob.Length -and $Glob[$i + 1] -eq '*') { [void]$sb.Append('.*'); $i += 2; continue }
        if ($c -eq '*') { [void]$sb.Append('[^/]*') } else { [void]$sb.Append([regex]::Escape([string]$c)) }
        $i++
    }
    return $sb.Append('$').ToString()
}

# ---- config and map
# `-File ... -Emulator vm1,vm2` arrives as one string too.
$Emulator = @($Emulator | ForEach-Object { $_ -split '[,\s]+' } | Where-Object { $_ })
$emus = @(Read-EmulatorConfig $Config)
# With no -Emulator, a "fallback": true emulator joins only when it is already up (checked below); -Emulator
# names exactly the ones to use, fallback or not.
if ($Emulator) { $emus = @($emus | Where-Object { $Emulator -contains $_.name }) }
$fallbackNames = if ($Emulator) { @() } else { @($emus | Where-Object { $_.fallback -eq $true } | ForEach-Object { $_.name }) }
if ($emus.Count -eq 0) { Exit-Refused 'no enabled emulator in the config (or none of the names given matches).' }
Assert-EmulatorEntry $emus
if (-not (Test-Path -LiteralPath $mapPath)) { Exit-Refused "no screen map at $mapPath." }
$map = Get-Content -LiteralPath $mapPath -Raw | ConvertFrom-Json
if ($map.version -ne 1) { Exit-Refused "screens.json version $($map.version) isn't one this script reads (1)." }

# ---- plan
# `-File ... -Pr 1,2` arrives as one string, so the commas are split here.
$Pr = @($Pr | ForEach-Object { $_ -split '[,\s]+' } | Where-Object { $_ } | ForEach-Object {
    if ($_ -notmatch '^\d+$') { Exit-Refused "'$_' isn't a PR number." }
    [int]$_
})
$modes = @(
    @{ Name = 'light'; Night = 'no'; Scale = '1.0' },
    @{ Name = 'dark'; Night = 'yes'; Scale = '1.0' },
    @{ Name = '2.0x'; Night = 'no'; Scale = '2.0' }
)

# A flow of screens.json: its file and what it needs running first (#2252). An entry is a path, or
# {"file": <path>, "needs": <word>}. $null when the name isn't there or has no file.
function Get-FlowEntry([string] $Name) {
    $v = $map.flows.$Name
    if ($null -eq $v) { return $null }
    if ($v -is [string]) { $file = $v; $needs = $null }
    else { $file = "$($v.file)"; $needs = if ($v.needs) { "$($v.needs)" } else { $null } }
    if (-not $file) { return $null }
    return [pscustomobject]@{ File = $file; Needs = $needs }
}

# The "needs" words this script knows. Anything else is skipped with a warning, never run.
$knownNeeds = @('dev-mail')

# Whether dev-mail is up: `emu.ps1 dev-mail status`, asked once per run.
$script:devMailUp = $null
function Test-DevMailUp {
    if ($null -eq $script:devMailUp) {
        $r = Invoke-Native 'powershell' @('-NoProfile', '-NonInteractive', '-ExecutionPolicy', 'Bypass', '-File', $emuScript, 'dev-mail', 'status')
        $script:devMailUp = ($r.Code -eq 0)
    }
    return $script:devMailUp
}

# Whether dev-mail set this emulator up: its IMAP port (1993, docs/dev-mail.md) is in `adb reverse --list`.
# An emulator booted after dev-mail started has neither the reverse nor the CA, so its mail flows would
# fail on the network, not on the app. Asked once per emulator.
$script:devMailReversed = @{}
function Test-DevMailReversed([string] $Serial) {
    if (-not $script:devMailReversed.ContainsKey($Serial)) {
        $r = Invoke-Adb $Serial @('reverse', '--list')
        $script:devMailReversed[$Serial] = ($r.Code -eq 0 -and $r.Out -match 'tcp:1993\b')
    }
    return $script:devMailReversed[$Serial]
}

# The dev-mail account from docs/dev-mail.md's table, the rows qa/account.ps1 reads too: the first
# test@ address and the password. $null when the table doesn't have them.
function Get-DevMailAccount {
    $doc = Join-Path $repoRoot 'docs/dev-mail.md'
    if (-not (Test-Path -LiteralPath $doc)) { return $null }
    $lines = @(Get-Content -LiteralPath $doc)
    $cells = {
        param([string] $Label)
        $line = @($lines | Where-Object { $_ -match ('^\|\s*' + [regex]::Escape($Label)) }) | Select-Object -First 1
        return , @([regex]::Matches("$line", '`([^`]+)`') | ForEach-Object { $_.Groups[1].Value })
    }
    # Assigned first: the block hands back one array, which a pipe would see as a single item.
    $names = & $cells 'Email and user name'
    $passwords = & $cells 'Password'
    $user = @($names | Where-Object { $_ -like 'test@*' }) | Select-Object -First 1
    $password = @($passwords) | Select-Object -First 1
    if (-not $user -or -not $password) { return $null }
    return [pscustomobject]@{ User = $user; Password = $password }
}

function Get-Plan([int] $Number) {
    $headRaw = Invoke-GhLines @('pr', 'view', "$Number", '--repo', $Repo, '--json', 'headRefOid', '--jq', '.headRefOid')
    $sha = "$headRaw".Trim()
    if ($sha -notmatch '^[0-9a-f]{40}$') { return $null }
    $diff = Invoke-GhLines @('pr', 'diff', "$Number", '--repo', $Repo, '--name-only')
    if ($null -eq $diff) { return $null }   # a failed diff is not a PR with no files
    $files = @($diff | Where-Object { $_ })
    $screens = New-Object Collections.Generic.List[string]
    $flows = New-Object Collections.Generic.List[string]
    foreach ($rule in @($map.paths)) {
        $re = ConvertTo-GlobRegex $rule.match
        if (-not ($files | Where-Object { $_ -match $re })) { continue }
        foreach ($s in @($rule.screens)) { if ($s -and -not $screens.Contains($s)) { $screens.Add($s) } }
        foreach ($f in @($rule.flows)) { if ($f -and -not $flows.Contains($f)) { $flows.Add($f) } }
    }
    if ($screens.Count -eq 0 -and $flows.Count -eq 0) { $screens.Add('inbox') }
    return [pscustomobject]@{ Sha = $sha; Screens = @($screens); Flows = @($flows) }
}

function Get-Apk([string] $Sha) {
    $path = Join-Path $ApkDir "$Sha.apk"
    if (Test-Path -LiteralPath $path) { return $path }
    # The newest successful run of the commit that has the APK, not simply the newest (#2054).
    $ids = Invoke-GhLines @('run', 'list', '--repo', $Repo, '--workflow', 'ci.yml', '--commit', $Sha, '--status', 'success', '--limit', '10', '--json', 'databaseId', '--jq', '.[].databaseId')
    $runId = Find-ApkRun @($ids)
    if (-not $runId) { return $null }
    return Save-RunApk $runId $Sha
}

# ---- preflight (#2321): every screen's open flow and every mapped flow runs through the Maestro CLI (2.x,
# which needs Java 17+). Where either is missing, stop before an emulator, an APK or a summary is touched.
# The install is the maintainer's to do; this only says what is missing and what CI already shows.
function Get-JavaExe {
    $v = [Environment]::GetEnvironmentVariable('QA_BATCH_JAVA')
    if ($v) { return $v }
    if ($env:JAVA_HOME) {
        foreach ($n in 'java.exe', 'java') {
            $c = Join-Path $env:JAVA_HOME "bin/$n"
            if (Test-Path -LiteralPath $c -PathType Leaf) { return $c }
        }
        return $null    # JAVA_HOME without bin/java: missing
    }
    return 'java'
}
# The major version of `java -version` (stderr: "17.0.9", "1.8.0_391" or "21"), or 0 when missing or unreadable.
function Get-JavaMajor {
    $exe = Get-JavaExe
    if (-not $exe) { return 0 }
    try { $r = Invoke-Native $exe @('-version') -KeepErr } catch { return 0 }
    if ($r.Code -ne 0) { return 0 }
    if ($r.Out -notmatch 'version "(\d+)(?:\.(\d+))?') { return 0 }
    if ($Matches[1] -eq '1' -and $Matches[2]) { return [int]$Matches[2] }
    return [int]$Matches[1]
}
function Remove-Control([string] $Text) { return ($Text -replace '[\x00-\x1f\x7f]', '') }
# gh's JSON list as objects (Windows PowerShell hands a list over as one object: the ForEach-Object unrolls it), or $null.
function Read-GhList([string[]] $GhArgs) {
    $rows = Invoke-GhLines $GhArgs
    if ($null -eq $rows) { return $null }
    try { return ,@((($rows -join "`n") | ConvertFrom-Json) | ForEach-Object { $_ }) } catch { return $null }
}
# One line about the newest maestro.yml run of a commit (cancelled runs skipped), or why there is none.
function Get-CiLine([string] $Label, [string] $Sha) {
    $short = $Sha.Substring(0, 7)
    $fields = 'databaseId,status,conclusion,event,url'
    $runs = Read-GhList @('run', 'list', '--repo', $Repo, '--workflow', 'maestro.yml', '--commit', $Sha, '--limit', '5', '--json', $fields)
    if ($null -eq $runs) { return "$Label ($short): can't read the CI runs (gh failed)" }
    $run = @($runs | Where-Object { $_.conclusion -ne 'cancelled' }) | Select-Object -First 1
    if (-not $run) {
        $line = "$Label ($short): no maestro.yml run for $short (it runs on pushes to main that change android/, nightly, and on PRs that change android/maestro or the workflow)"
        $mruns = Read-GhList @('run', 'list', '--repo', $Repo, '--workflow', 'maestro.yml', '--branch', 'main', '--limit', '5', '--json', $fields)
        $m = @($mruns | Where-Object { $_.conclusion -ne 'cancelled' }) | Select-Object -First 1
        if ($m) { $line += "`n    for context, main's newest maestro.yml run (main's, not this PR's): run $($m.databaseId) $(if ($m.conclusion) { $m.conclusion } else { $m.status }) $(Remove-Control "$($m.url)")" }
        return $line
    }
    $state = if ($run.conclusion) { "$($run.conclusion)" } else { "$($run.status)" }
    $jobsText = ': jobs not readable'
    $jr = Invoke-GhLines @('run', 'view', "$($run.databaseId)", '--repo', $Repo, '--json', 'jobs')
    if ($null -ne $jr) {
        try {
            $jobs = @(((($jr -join "`n") | ConvertFrom-Json).jobs) | ForEach-Object { $_ })
            $jobsText = ': ' + ((@($jobs | ForEach-Object { "$(Remove-Control "$($_.name)") $(if ($_.conclusion) { $_.conclusion } else { $_.status })" })) -join ', ')
        } catch { }
    }
    return "$Label ($short): maestro.yml run $($run.databaseId) $state$jobsText $(Remove-Control "$($run.url)")"
}
function Test-MaestroReady {
    $missing = @()
    if (-not (Get-Command $maestroExe -ErrorAction SilentlyContinue)) { $missing += "maestro: the Maestro CLI isn't found ($maestroExe)" }
    if ((Get-JavaMajor) -lt 17) { $missing += 'Java 17 or newer: not found, or too old (java -version)' }
    if ($missing.Count -eq 0) { return }
    $wf = Join-Path $repoRoot '.github/workflows/maestro.yml'
    $ver = 'unknown'
    if (Test-Path -LiteralPath $wf) {
        $m = Select-String -LiteralPath $wf -Pattern '^\s*MAESTRO_VERSION:\s*"?([^"\s]+)' | Select-Object -First 1
        if ($m) { $ver = $m.Matches[0].Groups[1].Value }
    }
    Write-Output 'qa-batch: not ready to run flows; no emulator was connected or booted, no APK installed, no flow run. Missing:'
    foreach ($x in $missing) { Write-Output "  - $x" }
    Write-Output "Why: every screen's open flow and every mapped flow runs through the Maestro CLI."
    Write-Output "Get it: Maestro $ver (the version CI pins in .github/workflows/maestro.yml) from https://github.com/mobile-dev-inc/maestro/releases, and a Java 17 JDK."
    Write-Output "Installing them is the maintainer's to do (dev_ask); an agent never installs them."
    Write-Output 'What CI already has for each PR head (context only, from CI):'
    foreach ($n in $Pr) {
        $info = Get-Plan $n
        if (-not $info) { Write-Output "#${n}: head not readable"; continue }
        Write-Output (Get-CiLine "#$n" $info.Sha)
    }
    Write-Output "The CI result is not a QA pass: the screens still need QA's own light, dark and 2.0x look, so no screenshot was made and nothing was recorded."
    if ($DryRun) { Write-Output 'Dry run: a real run would be refused here with exit 2.' }
    exit $(if ($DryRun) { 0 } else { 2 })
}
Test-MaestroReady
# vm1 first; vm2 (a fallback) only when it is already reachable. Never started or connected by a dry run.
if ($fallbackNames.Count -gt 0) {
    $emus = @($emus | Where-Object {
        if ($fallbackNames -notcontains $_.name) { return $true }
        $ser = Get-Serial $_
        if ($_.local -ne $true -and -not $DryRun) { Invoke-Native $adbExe @('connect', $ser) | Out-Null }
        return (Test-DeviceState $ser)
    })
    if ($emus.Count -eq 0) { Exit-Refused 'no emulator is up: the default one is not reachable.' }
}
$plan = @()
for ($i = 0; $i -lt $Pr.Count; $i++) {
    $plan += [pscustomobject]@{ Pr = $Pr[$i]; Emu = $emus[$i % $emus.Count] }
}

if ($DryRun) {
    Write-Output "qa-batch dry run: $($plan.Count) PR(s), $($emus.Count) emulator(s)"
    foreach ($e in $emus) { Write-Output "1. check emulator $($e.name) = $(Get-Serial $e) (ro.kernel.qemu / ro.boot.qemu must be 1)$(if ($e.local -eq $true) { ', boot from qa-ready if down' } else { ', adb connect' })" }
    foreach ($p in $plan) {
        $info = Get-Plan $p.Pr
        if (-not $info) { Write-Output "PR #$($p.Pr): head not readable, would be skipped"; continue }
        Write-Output "PR #$($p.Pr) on $($p.Emu.name), head $($info.Sha)"
        Write-Output "  2. adb install -r <$($info.Sha).apk>"
        foreach ($s in $info.Screens) {
            foreach ($m in $modes) { Write-Output "  3. $s, $($m.Name): night=$($m.Night) font_scale=$($m.Scale), run $($map.screens.$s.open), screencap -> qa-artifacts/$($p.Pr)/$s-$($m.Name).png" }
        }
        foreach ($f in $info.Flows) {
            $entry = Get-FlowEntry $f
            if (-not $entry) { Write-Output "  4. flow $f is not in screens.json, would fail"; continue }
            if (-not $entry.Needs) { Write-Output "  4. maestro test $($entry.File)"; continue }
            if ($knownNeeds -notcontains $entry.Needs) { Write-Output "  4. flow $f needs '$($entry.Needs)', which this script doesn't know: would be skipped"; continue }
            Write-Output "  4. maestro test $($entry.File) (needs dev-mail: skipped if emu.ps1 dev-mail status says it is down; -e MAIL_USER, MAIL_PASSWORD from docs/dev-mail.md)"
        }
    }
    Write-Output "5. put light and 1.0 back; kill a local emulator this run booted, power a remote one off (adb shell reboot -p) and disconnect it"
    exit 0
}

# ---- emulators: check, boot, and always stop
function Test-Booted([string] $Serial) { return ((Invoke-Adb $Serial @('shell', 'getprop', 'sys.boot_completed')).Out -eq '1') }
$bootWait = if ($env:QA_BATCH_BOOT_WAIT) { [int]$env:QA_BATCH_BOOT_WAIT } else { 240 }
$started = @()      # local emulators this run booted: the only ones it kills
$checked = @()      # devices this run proved to be emulators: the only ones it touches afterwards
New-Item -ItemType Directory -Force $root, $ApkDir | Out-Null
$summary = New-Object Collections.Generic.List[string]
$procs = @{}
$failed = 0

# Stops an emulator this run booted: `emu kill`, and the process itself if that didn't do it (after a boot
# timeout adb may not know the emulator yet, so `emu kill` can fail silently). It stops one this run booted
# even under -KeepRunning when that emulator never passed the check: nothing is kept that wasn't verified.
function Stop-Booted([string] $Serial) {
    Invoke-Adb $Serial @('emu', 'kill') | Out-Null
    $proc = $procs[$Serial]
    if ($proc) {
        # emulator.exe may be a launcher with a qemu child: kill the whole tree.
        if (-not $proc.WaitForExit(15000)) { Invoke-Native 'taskkill' @('/T', '/F', '/PID', "$($proc.Id)") | Out-Null }
    }
}

function Save-Summary {
    $text = ($summary -join "`n")
    Set-Content -LiteralPath (Join-Path $root 'batch-summary.txt') -Value $text -Encoding utf8
    Write-Output $text
}

try {
    foreach ($e in $emus) {
        $serial = Get-Serial $e
        if ($e.local -ne $true) { Invoke-Native $adbExe @('connect', $serial) | Out-Null }
        $up = Test-DeviceState $serial
        if (-not $up -and $e.local -eq $true) {
            $avd = if ($e.avd) { $e.avd } else { 'qa-ready' }
            Write-Output "booting $($e.name) ($serial) from the qa-ready snapshot of AVD $avd"
            $procs[$serial] = Start-Process -PassThru -FilePath $emuExe -WindowStyle Hidden -ArgumentList @('-avd', $avd, '-snapshot', 'qa-ready', '-port', "$($e.port)", '-no-snapshot-save', '-memory', '2048', '-cores', '2', '-no-window', '-no-audio')
            $started += $serial
            $deadline = (Get-Date).AddSeconds($bootWait)
            while ((Get-Date) -lt $deadline -and -not (Test-Booted $serial)) { Start-Sleep -Seconds 3 }
            if (-not (Test-Booted $serial)) { Exit-Refused "$($e.name) didn't finish booting in $bootWait s." }
        }
        elseif (-not $up) { Exit-Refused "$($e.name) ($serial) isn't reachable: open the tunnel and start the VM first." }
        if (-not (Test-IsEmulator $serial)) {
            Exit-Refused "$serial is not an emulator (ro.kernel.qemu / ro.boot.qemu isn't 1). Nothing was installed or changed."
        }
        $checked += $serial
    }

    foreach ($p in $plan) {
        $label = "#$($p.Pr)"
        try {
            $serial = (Get-Serial $p.Emu)
            $outDir = Join-Path $root "$($p.Pr)"
            New-Item -ItemType Directory -Force $outDir | Out-Null
            # Nothing from an earlier run or head can be mistaken for this head's evidence, even if this PR is
            # skipped (also when its head can't be read).
            Get-ChildItem -LiteralPath $outDir -File -ErrorAction SilentlyContinue | Where-Object { $_.Extension -in '.png', '.webp' } | Remove-Item -Force
            $info = Get-Plan $p.Pr
            if (-not $info) { $summary.Add("${label}: SKIPPED, head not readable"); $failed++; continue }
            $label = "#$($p.Pr) ($($info.Sha.Substring(0,7)), $($p.Emu.name))"
            $apk = Get-Apk $info.Sha
            if (-not $apk) { $summary.Add("${label}: SKIPPED, no CI APK for that head"); $failed++; continue }
            $inst = Invoke-Adb $serial @('install', '-r', $apk) -KeepErr
            if ($inst.Code -ne 0 -or $inst.Out -notmatch 'Success') { $summary.Add("${label}: FAILED, install said: $($inst.Out)"); $failed++; continue }
            $shots = 0; $bad = @(); $flowOk = 0; $skipped = @()
            Push-Location -LiteralPath $outDir   # maestro's takeScreenshot writes into the current folder
            try {
                foreach ($s in $info.Screens) {
                    $open = $map.screens.$s.open
                    if (-not $open) { $bad += "$s (no open flow in screens.json)"; continue }
                    foreach ($m in $modes) {
                        $n1 = Invoke-Adb $serial @('shell', 'cmd', 'uimode', 'night', $m.Night)
                        $n2 = Invoke-Adb $serial @('shell', 'settings', 'put', 'system', 'font_scale', $m.Scale)
                        if ($n1.Code -ne 0 -or $n2.Code -ne 0) { $bad += "$s $($m.Name) (could not set night mode / font scale)"; continue }
                        $r = Invoke-Native $maestroExe @('--device', $serial, 'test', (Join-Path $repoRoot $open))
                        if ($r.Code -ne 0) { $bad += "$s $($m.Name) (open flow failed)"; continue }
                        $devPath = "/sdcard/qa-$s-$($m.Name).png"
                        $dest = Join-Path $outDir "$s-$($m.Name).png"
                        Invoke-Adb $serial @('shell', 'rm', '-f', $devPath) | Out-Null
                        $cap = Invoke-Adb $serial @('shell', 'screencap', '-p', $devPath)
                        if ($cap.Code -ne 0) { $bad += "$s $($m.Name) (screencap failed)"; continue }
                        $pull = Invoke-Adb $serial @('pull', $devPath, $dest)
                        Invoke-Adb $serial @('shell', 'rm', '-f', $devPath) | Out-Null
                        if ($pull.Code -eq 0 -and (Test-Path -LiteralPath $dest) -and (Get-Item -LiteralPath $dest).Length -gt 0) { $shots++ }
                        else { Remove-Item -LiteralPath $dest -Force -ErrorAction SilentlyContinue; $bad += "$s $($m.Name) (screenshot not pulled)" }
                    }
                }
                Invoke-Adb $serial @('shell', 'cmd', 'uimode', 'night', 'no') | Out-Null
                Invoke-Adb $serial @('shell', 'settings', 'put', 'system', 'font_scale', '1.0') | Out-Null
                foreach ($f in $info.Flows) {
                    $entry = Get-FlowEntry $f
                    if (-not $entry) { $bad += "flow $f (not in screens.json)"; continue }
                    $envArgs = @()
                    if ($entry.Needs) {
                        if ($knownNeeds -notcontains $entry.Needs) {
                            Write-Warning "qa-batch: flow $f needs '$($entry.Needs)', which this script doesn't know; not run."
                            $skipped += "flow $f (unknown need '$($entry.Needs)')"; continue
                        }
                        if (-not (Test-DevMailUp)) { $skipped += "flow $f (dev-mail is not running)"; continue }
                        if (-not (Test-DevMailReversed $serial)) { $skipped += "flow $f (dev-mail ports are not reversed to $serial)"; continue }
                        $acct = Get-DevMailAccount
                        if (-not $acct) { $bad += "flow $f (no dev-mail account in docs/dev-mail.md)"; continue }
                        $envArgs = @('-e', "MAIL_USER=$($acct.User)", '-e', "MAIL_PASSWORD=$($acct.Password)")
                    }
                    $r = Invoke-Native $maestroExe (@('--device', $serial, 'test') + $envArgs + @((Join-Path $repoRoot $entry.File)))
                    if ($r.Code -eq 0) { $flowOk++ } else { $bad += "flow $f failed" }
                }
            }
            finally { Pop-Location }
            $verdict = if ($bad.Count -eq 0) { 'ready for QA to judge' } else { "PROBLEMS: $($bad -join '; ')" }
            if ($bad.Count -gt 0) { $failed++ }
            $ran = $info.Flows.Count - $skipped.Count
            $summary.Add("${label}: $shots screenshot(s), $flowOk/$ran flow(s) passed: $verdict")
            if ($skipped.Count -gt 0) { $summary.Add("    skipped, not failed: $($skipped -join '; ')") }
            $summary.Add("    then: scripts/fleet/qa-pass.ps1 -Pr $($p.Pr) -Sha $($info.Sha) -Level <verified|light>")
        }
        catch {
            $summary.Add("${label}: FAILED, $($_.Exception.Message)")
            $failed++
        }
    }
}
finally {
    # Each emulator's cleanup is on its own, so one that throws never skips the rest.
    foreach ($e in $emus) {
        $serial = Get-Serial $e
        # Never proved to be an emulator: not touched, unless this run booted it (then it is ours to stop,
        # and only stopped: no setting is written to a device that wasn't checked).
        if ($checked -notcontains $serial -and $started -notcontains $serial) { continue }
        try {
            if ($checked -notcontains $serial) {
                Stop-Booted $serial
                continue
            }
            Invoke-Adb $serial @('shell', 'cmd', 'uimode', 'night', 'no') | Out-Null
            Invoke-Adb $serial @('shell', 'settings', 'put', 'system', 'font_scale', '1.0') | Out-Null
            if ($KeepRunning) { continue }
            if ($e.local -eq $true) {
                # Only an emulator this run booted; one that was already up stays up.
                if ($started -contains $serial) { Stop-Booted $serial }
            }
            else {
                # `emu kill` needs an emulator-NNNN serial and the console port, neither of which a tunnel
                # gives, so a remote one is powered off from inside; QA still stops the VM (rule 12).
                Invoke-Adb $serial @('shell', 'reboot', '-p') | Out-Null
                Invoke-Native $adbExe @('disconnect', $serial) | Out-Null
            }
        }
        catch { $summary.Add("cleanup of $($e.name) failed: $($_.Exception.Message)") }
    }
    if ($summary.Count -gt 0) { Save-Summary }
}
if ($failed -gt 0) { exit 1 } else { exit 0 }
