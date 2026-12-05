<#
.SYNOPSIS
Finds stale build output under .worktrees and, with -Apply, deletes it. A dry
run by default.

.DESCRIPTION
The seats' cargo target directories grow by about 20 GB a day each: every
source change leaves a new hash directory behind (#615). This reports, in GB
per category, and with -Apply deletes:

1. Cargo: in each .worktrees/target-*/<profile>/ (and <triple>/<profile>/),
   the hash directories under build/<crate>/ and incremental/ that belong to
   this workspace's own crates and targets (read from `cargo metadata`), and
   that nothing has written for over 24 hours, keeping the 8 newest of each
   crate or target. Third-party crates are never touched.
2. QA: *.apk files in .worktrees/qa-artifacts/<pr>-*/ whose PR is merged or
   closed, and main-* APKs older than the newest. Screenshots and logs stay.
3. Report only, never deleted: AVDs and system images, the Gradle caches,
   Temp, and qa-target.

-Apply runs only inside scripts/fleet/heavy.ps1, whose mutex is the one
heavy-job queue (docs/fleet.md rule 11), so no build starts while it deletes;
it refuses outside it (heavy.ps1 sets MAILCRANE_HEAVY=1 for the command it
runs, #721). It also refuses while a cargo, rustc or Java process is running, except a dev-mail server
(`cargo xtask dev-mail`) and what it runs, which serve all day outside the heavy slot (#1473). It never deletes outside
.worktrees/, and never a worktree, a branch or a source file.

It never touches the target folder of a live heavy job (#1673), checked against heavy.ps1's job records
first, dry run or not: every run's process that is still alive, apart from the sweep's own. Each kept
folder is named in the report.

.EXAMPLE
scripts/fleet/disk-sweep.ps1
What would go, in GB per category.

.EXAMPLE
scripts/fleet/heavy.ps1 powershell -NoProfile -File scripts/fleet/disk-sweep.ps1 -Apply
Deletes it, inside the heavy-job mutex.
#>
[CmdletBinding(PositionalBinding = $false)]
param(
    [switch] $Apply,
    # Ignored since #721 (the Synapse lock is retired; -Apply checks it runs inside heavy.ps1). Kept so
    # older command lines still parse.
    [switch] $HeavyJobHeld,
    # Hash directories younger than this are kept: 24 h, 6 h while the drive has under -LowSpaceGB
    # free (#761), 2 h under -CriticalSpaceGB (#795). Giving -KeepHours yourself overrides all three.
    [double] $KeepHours = 24,
    [double] $LowSpaceGB = 50,
    [double] $LowSpaceKeepHours = 6,
    [double] $CriticalSpaceGB = 40,
    [double] $CriticalSpaceKeepHours = 2,
    # For the tests: the free space to assume, in GB, instead of measuring the drive.
    [double] $FreeGB = -1,
    # How many of the newest hash directories of each crate or target are kept, whatever their age.
    [int] $KeepNewest = 8,
    # For the tests: another .worktrees folder, and the crate and target names to treat as the workspace's.
    [string] $WorktreesDir,
    [string[]] $Crates,
    [string[]] $Targets,
    # For the tests: no QA, report-only or process checks (they look at this machine, not the fixture).
    [switch] $CargoOnly,
    # For the tests: a JSON list of processes (ProcessId, ParentProcessId, Name, CommandLine) to check
    # instead of this machine's; with it, -Apply checks them even with -CargoOnly.
    [string] $ProcessesFile,
    # For the tests: the heavy lock file whose job records name the live jobs' target folders (#1673).
    # Default: MAILCRANE_HEAVY_LOCK_FILE, else heavy.ps1's own.
    [string] $HeavyLockFile
)

# Not 'Stop': in Windows PowerShell that turns any stderr line from a native
# tool into a terminating error. Exit codes are checked instead.

function Stop-Sweep([string] $Message) {
    Write-Host "disk-sweep: $Message" -ForegroundColor Red
    exit 1
}

function Format-GB([double] $Bytes) { '{0:n1} GB' -f ($Bytes / 1GB) }

function Get-Size([string] $Path) {
    if (-not (Test-Path -LiteralPath $Path)) { return 0 }
    $sum = (Get-ChildItem -LiteralPath $Path -Recurse -File -Force -ErrorAction SilentlyContinue |
            Measure-Object -Property Length -Sum).Sum
    if ($sum) { return [double]$sum } else { return 0 }
}

# When anything last wrote to a hash directory: the directory itself or its
# direct children (cargo rewrites fingerprints and outputs there).
function Get-LastWrite([IO.DirectoryInfo] $Dir) {
    $last = $Dir.LastWriteTimeUtc
    foreach ($child in (Get-ChildItem -LiteralPath $Dir.FullName -Force -ErrorAction SilentlyContinue)) {
        if ($child.LastWriteTimeUtc -gt $last) { $last = $child.LastWriteTimeUtc }
    }
    return $last
}

# Of a group of hash directories, the ones to delete: not among the newest
# $Keep, and older than $Cutoff.
function Select-Stale($Dirs, [int] $Keep, [datetime] $Cutoff) {
    $dated = @($Dirs | ForEach-Object { [pscustomobject]@{ dir = $_; last = Get-LastWrite $_ } } |
            Sort-Object last -Descending)
    return @($dated | Select-Object -Skip $Keep | Where-Object { $_.last -lt $Cutoff } | ForEach-Object { $_.dir })
}

# A dev-mail server's own command line (#1473), as heavy.ps1 knows the servers (#1210): `cargo xtask
# dev-mail`, the xtask.exe it starts (`xtask.exe dev-mail`), and `cargo run ... --bin dev-mail` (or
# `--bin=dev-mail`), which that one starts. A build, test or clippy of the binary isn't one.
$script:DevMailPattern = '(?i)\bxtask(?:\.exe)?"?[ \t]+dev-mail\b|(?:^|[ \t"])run[ \t][^\r\n]*?--bin(?:=|[ \t]+)"?dev-mail\b'

# Of $Procs (every process: ProcessId, ParentProcessId, Name, CommandLine, CreationDate when known), the
# ones that may be writing build output: cargo, rustc and java, except a dev-mail server (#1473). QA keeps
# dev-mail up most of the day, outside the heavy slot (#1210), so counting it blocked every sweep. A server
# is a cargo or xtask process whose command line starts one (never a shell that runs it), and the cargo and
# xtask processes under it; a rustc under it still counts, since a server that is compiling writes to its
# target. A child counts only if it started after its parent, so a reused process id never adopts a build.
function Get-BuildProcesses($Procs) {
    $children = @{}
    foreach ($p in $Procs) {
        $k = [int]$p.ParentProcessId
        if (-not $children.ContainsKey($k)) { $children[$k] = New-Object System.Collections.ArrayList }
        [void]$children[$k].Add($p)
    }
    $serving = New-Object 'System.Collections.Generic.HashSet[int]'
    $queue = New-Object System.Collections.Queue
    foreach ($p in $Procs) {
        if ("$($p.Name)" -match '^(?i)(cargo|xtask)(\.exe)?$' -and "$($p.CommandLine)" -match $script:DevMailPattern) { $queue.Enqueue($p) }
    }
    while ($queue.Count -gt 0) {
        $p = $queue.Dequeue()
        if (-not $serving.Add([int]$p.ProcessId) -or -not $children.ContainsKey([int]$p.ProcessId)) { continue }
        foreach ($c in $children[[int]$p.ProcessId]) {
            if ($c.CreationDate -and $p.CreationDate -and [datetime]$c.CreationDate -lt [datetime]$p.CreationDate) { continue }
            $queue.Enqueue($c)
        }
    }
    return , @($Procs | Where-Object {
            "$($_.Name)" -match '^(?i)rustc(\.exe)?$' -or
            ("$($_.Name)" -match '^(?i)(cargo|java)(\.exe)?$' -and -not $serving.Contains([int]$_.ProcessId))
        })
}

# --- Where ---------------------------------------------------------------------

# 'powershell -File' passes '-Crates a,b' as one string; split it.
$Crates = @($Crates | ForEach-Object { $_ -split ',' } | ForEach-Object { $_.Trim() } | Where-Object { $_ })
$Targets = @($Targets | ForEach-Object { $_ -split ',' } | ForEach-Object { $_.Trim() } | Where-Object { $_ })

if ($WorktreesDir) {
    $worktrees = (Resolve-Path -LiteralPath $WorktreesDir -ErrorAction SilentlyContinue).Path
    if (-not $worktrees) { Stop-Sweep "$WorktreesDir doesn't exist." }
    $root = $null
} else {
    $common = & git rev-parse --path-format=absolute --git-common-dir 2>$null
    if ($LASTEXITCODE -ne 0 -or -not $common) { Stop-Sweep 'run this inside the mailcrane repository.' }
    $root = Split-Path ($common -replace '/', '\') -Parent
    $worktrees = Join-Path $root '.worktrees'
    if (-not (Test-Path -LiteralPath $worktrees)) { Stop-Sweep "$worktrees doesn't exist." }
}

# The workspace's crate names (build/<crate>/) and target names (incremental/<target>-<hash>).
if ($Crates.Count -eq 0 -or $Targets.Count -eq 0) {
    if (-not $root) { Stop-Sweep 'with -WorktreesDir, give -Crates and -Targets too.' }
    $meta = & cargo metadata --manifest-path (Join-Path $root 'core\Cargo.toml') --no-deps --offline --format-version 1 2>$null
    if ($LASTEXITCODE -ne 0 -or -not $meta) { Stop-Sweep "cargo metadata failed, so the workspace's crates are unknown." }
    $packages = (($meta -join "`n") | ConvertFrom-Json).packages
    if ($Crates.Count -eq 0) { $Crates = @($packages | ForEach-Object { $_.name }) }
    if ($Targets.Count -eq 0) { $Targets = @($packages | ForEach-Object { $_.targets } | ForEach-Object { $_.name -replace '-', '_' }) }
}
if ($Crates.Count -eq 0 -or $Targets.Count -eq 0) { Stop-Sweep 'no workspace crates found.' }
$crateSet = New-Object 'System.Collections.Generic.HashSet[string]' ([StringComparer]::OrdinalIgnoreCase)
foreach ($c in $Crates) { [void]$crateSet.Add($c) }
$targetSet = New-Object 'System.Collections.Generic.HashSet[string]' ([StringComparer]::OrdinalIgnoreCase)
foreach ($t in $Targets) { [void]$targetSet.Add($t) }

# --- Before deleting -----------------------------------------------------------

if ($Apply) {
    if ($env:MAILCRANE_HEAVY -ne '1') {
        Stop-Sweep '-Apply deletes build output, so it runs only inside the heavy-job mutex (docs/fleet.md rule 11): scripts/fleet/heavy.ps1 powershell -NoProfile -File scripts/fleet/disk-sweep.ps1 -Apply'
    }
    if (-not $CargoOnly -or $ProcessesFile) {
        $procs = if ($ProcessesFile) {
            @(Get-Content -Raw -LiteralPath $ProcessesFile | ConvertFrom-Json)
        } else {
            @(Get-CimInstance Win32_Process -ErrorAction SilentlyContinue)
        }
        # Without a process table (WMI failing), every cargo, rustc and java counts, as before #1473.
        if ($procs.Count -eq 0) {
            $procs = @(Get-Process -Name cargo, rustc, java -ErrorAction SilentlyContinue | ForEach-Object {
                    [pscustomobject]@{ ProcessId = $_.Id; ParentProcessId = 0; Name = $_.ProcessName; CommandLine = '' }
                })
        }
        $busy = Get-BuildProcesses $procs
        if ($busy.Count -gt 0) {
            $names = ($busy | ForEach-Object { "$($_.Name -replace '(?i)\.exe$', '') ($($_.ProcessId))" }) -join ', '
            Stop-Sweep "a build may be writing: $names. Wait for it (and run ./gradlew --stop), then try again."
        }
    }
}

# Under -LowSpaceGB free, today's build output is fair game too (#761): a 24-h cutoff freed only 2.7 GB
# while the drive sat near 49 GB. The newest -KeepNewest of each crate or target always stay.
$freeNow = $FreeGB
if ($freeNow -lt 0) {
    $letter = ([IO.Path]::GetPathRoot($worktrees)).Substring(0, 1)
    $d = Get-PSDrive -Name $letter -ErrorAction SilentlyContinue
    $freeNow = if ($d) { $d.Free / 1GB } else { [double]::MaxValue }
}
# Two tiers: under -CriticalSpaceGB, 2 h (#795: active seats write about 6.5 GB of test builds an hour).
$tierGB = $null
if ($freeNow -lt $CriticalSpaceGB) { $tierGB = $CriticalSpaceGB; $tierHours = $CriticalSpaceKeepHours }
elseif ($freeNow -lt $LowSpaceGB) { $tierGB = $LowSpaceGB; $tierHours = $LowSpaceKeepHours }
if ($null -ne $tierGB -and -not $PSBoundParameters.ContainsKey('KeepHours')) { $KeepHours = $tierHours }
if ($null -ne $tierGB) { Write-Output ('disk-sweep: under {0} GB free ({1:n1} GB), so the cutoff is {2} h.' -f $tierGB, $freeNow, $KeepHours) }
$cutoff = [datetime]::UtcNow.AddHours(-$KeepHours)
$report = [ordered]@{}
$deleted = 0.0
$failures = 0

# Deletes (or only measures) $Dirs, counting them under $Category.
function Remove-Swept([string] $Category, $Items) {
    foreach ($item in $Items) {
        $full = $item.FullName
        # Never outside .worktrees, whatever a path contains.
        if (-not $full.StartsWith($worktrees + [IO.Path]::DirectorySeparatorChar, [StringComparison]::OrdinalIgnoreCase)) { continue }
        $size = if ($item -is [IO.FileInfo]) { [double]$item.Length } else { Get-Size $full }
        if (-not $report.Contains($Category)) { $report[$Category] = [pscustomobject]@{ count = 0; bytes = 0.0 } }
        $report[$Category].count++
        $report[$Category].bytes += $size
        if ($Apply) {
            try {
                Remove-Item -LiteralPath $full -Recurse -Force -ErrorAction Stop
                $script:deleted += $size
            } catch {
                $script:failures++
                Write-Verbose "couldn't delete $full`: $_"
            }
        }
    }
}

# --- 1. Cargo ------------------------------------------------------------------

# The target folders live heavy jobs build in (#1673): never swept, whatever their age. The sweep's own
# run (it runs inside heavy.ps1) is left out, by its command.
. (Join-Path $PSScriptRoot 'heavy-jobs.ps1')
if (-not $HeavyLockFile) {
    $HeavyLockFile = if ($env:MAILCRANE_HEAVY_LOCK_FILE) { $env:MAILCRANE_HEAVY_LOCK_FILE } else { Join-Path $env:LOCALAPPDATA 'mailcrane\heavy.lock' }
}
$liveTargets = @{}
foreach ($r in @(Get-HeavyJobRecords $HeavyLockFile)) {
    if (-not $r.target -or "$($r.command)" -match 'disk-sweep\.ps1') { continue }
    if (-not (Test-HeavyJobAlive ([int]$r.pid) ([long]$r.pidStart))) { continue }
    $liveTargets[([IO.Path]::GetFullPath("$($r.target)").TrimEnd('\'))] = "$($r.seat) (pid $($r.pid))"
}
$kept = @()

$profiles = foreach ($target in (Get-ChildItem -LiteralPath $worktrees -Directory -Filter 'target-*' -ErrorAction SilentlyContinue)) {
    $user = $null
    foreach ($k in $liveTargets.Keys) {
        if ([string]::Equals($k, $target.FullName.TrimEnd('\'), [StringComparison]::OrdinalIgnoreCase)) { $user = $liveTargets[$k] }
    }
    if ($user) { $kept += "$($target.Name): a live heavy job uses it, $user"; continue }
    foreach ($p in 'debug', 'release') {
        $direct = Join-Path $target.FullName $p
        if (Test-Path -LiteralPath $direct) { $direct }
    }
    # Cross builds: <triple>/debug (cargo-ndk's aarch64-linux-android, x86_64-linux-android).
    foreach ($triple in (Get-ChildItem -LiteralPath $target.FullName -Directory -ErrorAction SilentlyContinue | Where-Object { $_.Name -like '*-*-*' })) {
        foreach ($p in 'debug', 'release') {
            $nested = Join-Path $triple.FullName $p
            if (Test-Path -LiteralPath $nested) { $nested }
        }
    }
}

foreach ($profile in $profiles) {
    # build/<crate>/<hash>/: only this workspace's crates.
    $build = Join-Path $profile 'build'
    foreach ($crate in (Get-ChildItem -LiteralPath $build -Directory -ErrorAction SilentlyContinue)) {
        if (-not $crateSet.Contains($crate.Name)) { continue }
        $hashes = @(Get-ChildItem -LiteralPath $crate.FullName -Directory -ErrorAction SilentlyContinue |
                Where-Object { $_.Name -match '^[0-9a-f]{16}$' })
        Remove-Swept 'cargo build/' (Select-Stale $hashes $KeepNewest $cutoff)
    }
    # incremental/<target>-<hash>/: only this workspace's targets, grouped by target.
    $incremental = Join-Path $profile 'incremental'
    $groups = Get-ChildItem -LiteralPath $incremental -Directory -ErrorAction SilentlyContinue |
        Where-Object { $_.Name -match '^(.+)-[0-9a-z]{10,16}$' -and $targetSet.Contains(($_.Name -replace '-[0-9a-z]{10,16}$', '')) } |
        Group-Object { $_.Name -replace '-[0-9a-z]{10,16}$', '' }
    foreach ($g in $groups) {
        Remove-Swept 'cargo incremental/' (Select-Stale $g.Group $KeepNewest $cutoff)
    }
}

# --- 2. QA APKs ------------------------------------------------------------------

if (-not $CargoOnly) {
    $qa = Join-Path $worktrees 'qa-artifacts'
    $prState = @{}
    $mainApks = @()
    foreach ($dir in (Get-ChildItem -LiteralPath $qa -Directory -ErrorAction SilentlyContinue)) {
        $apks = @(Get-ChildItem -LiteralPath $dir.FullName -File -Filter '*.apk' -ErrorAction SilentlyContinue)
        if ($apks.Count -eq 0) { continue }
        if ($dir.Name -like 'main-*') { $mainApks += $apks; continue }
        if ($dir.Name -notmatch '^(\d+)(-|$)') { continue }
        $pr = $Matches[1]
        if (-not $prState.ContainsKey($pr)) {
            $state = & gh pr view $pr --json state --jq .state 2>$null
            $prState[$pr] = if ($LASTEXITCODE -eq 0) { "$state".Trim() } else { 'UNKNOWN' }
        }
        if ($prState[$pr] -in 'MERGED', 'CLOSED') { Remove-Swept 'QA APKs (closed PRs)' $apks }
    }
    if ($mainApks.Count -gt 1) {
        Remove-Swept 'QA APKs (older main)' @($mainApks | Sort-Object LastWriteTimeUtc -Descending | Select-Object -Skip 1)
    }
}

# --- Report ----------------------------------------------------------------------

$verb = if ($Apply) { 'Deleted' } else { 'Would delete' }
Write-Output "disk-sweep: $verb (keeping the $KeepNewest newest of each, and anything under $KeepHours h):"
$total = 0.0
foreach ($k in $report.Keys) {
    Write-Output ('  {0,-24} {1,10}  ({2} items)' -f $k, (Format-GB $report[$k].bytes), $report[$k].count)
    $total += $report[$k].bytes
}
if ($report.Count -eq 0) { Write-Output '  nothing' }
foreach ($k in $kept) { Write-Output "  kept $k" }
Write-Output ('  {0,-24} {1,10}' -f 'total', (Format-GB $total))
if ($Apply -and $failures -gt 0) { Write-Output "  $failures item(s) couldn't be deleted (in use?); run again later." }

if (-not $CargoOnly) {
    Write-Output ''
    Write-Output 'Not touched (report only):'
    $sdk = if ($env:ANDROID_HOME) { $env:ANDROID_HOME } elseif ($env:ANDROID_SDK_ROOT) { $env:ANDROID_SDK_ROOT } else { Join-Path $env:LOCALAPPDATA 'Android\Sdk' }
    $others = [ordered]@{
        'AVDs' = Join-Path $HOME '.android\avd'
        'system images' = Join-Path $sdk 'system-images'
        'Gradle caches' = Join-Path $HOME '.gradle\caches'
        'Temp' = [IO.Path]::GetTempPath()
        'qa-target' = Join-Path $worktrees 'qa-target'
    }
    foreach ($k in $others.Keys) {
        if (Test-Path -LiteralPath $others[$k]) { Write-Output ('  {0,-24} {1,10}' -f $k, (Format-GB (Get-Size $others[$k]))) }
    }
    $drive = Get-PSDrive -Name ([IO.Path]::GetPathRoot($worktrees).Substring(0, 1)) -ErrorAction SilentlyContinue
    if ($drive) { Write-Output ('  free on {0}:{1,23}' -f $drive.Name, (Format-GB $drive.Free)) }
}
