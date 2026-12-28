<#
.SYNOPSIS
Finds stale build output under .worktrees and .claude\worktrees and, with -Apply, deletes it, and removes
finished sub-agent worktrees. A dry run by default.

.DESCRIPTION
The seats' cargo target directories grow by about 20 GB a day each: every
source change leaves a new hash directory behind (#615). This reports, in GB
per category, and with -Apply deletes:

0. Idle target folders (#2145): a whole target-* folder of either root goes when nothing under it (any file or
   folder, however deep) was written for -TargetIdleHours (6; -TargetIdleLowHours, 2, while under
   -TargetIdleLowGB, 30, is free), no live heavy job and no process names it, no cargo or rustc runs that names
   no target folder (it may be building in any), and it is not a junction. A junction inside it keeps it. The
   seat's state doesn't matter: sub-agents build into an offline seat's folder, so activity decides. Its size
   is its own report line, 'idle target folders'.
1. Cargo: in each target-*/<profile>/ (and <triple>/<profile>/) of both roots, .worktrees and
   .claude\worktrees (sub-agent targets, #1952), the hash directories under build/<crate>/ and
   incremental/ that belong to this workspace's own crates and targets (read from `cargo metadata`), and
   that nothing has written for over 24 hours, keeping the 8 newest of each crate or target. Third-party
   crates are never touched. Each root's target folders have their own heading.
2. Sub-agent worktrees, .claude\worktrees\agent-* (#1952): removed with `git worktree remove` (never
   --force, and never their branch) only when, checked in this order, each is: not locked (the lock is its
   owner's to clear, even when the pid in it is dead); clean (`git status --porcelain` prints nothing);
   its work is safe elsewhere (its branch's PR is merged or closed at HEAD or past it, or its upstream is
   gone and origin/main or another local branch holds HEAD, or a detached HEAD that a ref holds); idle for
   -AgentIdleHours (2); and not busy. Anything else is kept, with its reason in the report. A sub-agent runs
   inside its parent session's process, so no process names its worktree: one that only reads, for over
   -AgentIdleHours, in a clean worktree whose work is safe elsewhere, can lose it (accepted, #1963). If gh fails
   (offline, rate-limited) every agent worktree is kept, "PR state unknown", and the targets are still
   swept. One `gh pr list` per branch per run, never on a timer: disk-watch's hourly dry run passes
   -SkipAgentWorktrees.
2b. Helper worktrees, .worktrees\helper-* and .worktrees\fixci-* (#3190): the same checks and the same
   `git worktree remove` as 2. Seat worktrees (dev1, qa, ...), qa-artifacts and sccache never match. A
   worktree's own target folder, .worktrees\target-<its name>, goes with it, after it: one that a process or
   job names, or that was written within -AgentIdleHours, keeps the worktree too; a junction stays (the cargo
   rules report it). A target folder whose worktree is already gone is left to the rules of 0 and 1. At most
   -HelperWorktreeCap (60) past the file checks (junction, no .git, stale, locked) are checked per run, least
   recently checked by a capped -Apply run last, then least recently active first (.worktrees\.disk-sweep-
   helpers-checked, a check time per helper), so capped runs take turns through all of them; the report says
   how many waited. After gh fails once, no more gh calls that run. gh failing for any branch keeps every agent and helper worktree
   this run. `git worktree remove` runs with `-c core.longpaths=true` for paths past 260 characters (2 and 2b).
3. QA: *.apk files in .worktrees/qa-artifacts/<pr>-*/ whose PR is merged or
   closed, and main-* APKs older than the newest; and screenshots, videos and logs older than -QaKeepDays (7)
   in the folders of merged or closed PRs and in main-* and flow-* (an open PR's stay, #2145).
3b. sccache (#2145): .worktrees/sccache is trimmed to -SccacheCapGB (8) by removing its oldest files first.
4. Report only, never deleted: AVDs and system images, the Gradle caches,
   Temp, and qa-target.

Busy folders (#1952, replacing the refusal of the whole sweep while any build ran). The top folder under a
root (target-dev1-agent, agent-a73...) is busy, and kept, when a live heavy job's target or worktree is in
it, when any process's command line or executable path names a path in it (quoted or not, / or \, 8.3 or
\\?\ forms, inside --out-dir=, -C incremental=, /OUT:, @file...), or when a fixture gives a process's
working directory in it (Windows doesn't expose a live process's, so none is assumed). A cargo or rustc
that names no target folder (a cargo names only its --manifest-path; its CARGO_TARGET_DIR is in its
environment) could be writing to any: then every target folder written in the last 15 minutes (read before
the sweep deletes anything in it) is busy and the rest are swept, and every agent worktree is kept, since
sub-agents build into the shared target folders. A Java process (a Gradle daemon) naming no such path
keeps every agent worktree, which it may hold files in, but no target. A dev-mail server (`cargo xtask
dev-mail`) and what it runs, apart from rustc, is never unattributed (#1473). Right before each deletion
the processes are scanned again (at most every 2 s), so a build that starts mid-run keeps its folder. When
the process table can't be read (WMI failing), every agent worktree is kept, "process table unavailable",
and the targets fall back to the cargo, rustc and java processes Get-Process lists.

-Apply runs only inside scripts/fleet/heavy.ps1, whose mutex is the one heavy-job queue (docs/fleet.md
rule 11), so two sweeps never overlap; it refuses outside it (heavy.ps1 sets MAILCRANE_HEAVY=1 for the
command it runs, #721). It never deletes outside the two roots, never a root itself, never through a
junction or symlink, and never a seat worktree, a branch or a source file.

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
    # free or at most -LowSpaceGB (#761, #872: 50.4 GB free fell on the wrong side of a 50 GB line and freed 0.6 GB
    # while 28 GB of build output was over 6 h old), or while the target folders hold over -TargetsLowGB;
    # 2 h under -CriticalSpaceGB (#795). Giving -KeepHours yourself overrides all three.
    [double] $KeepHours = 24,
    [double] $LowSpaceGB = 55,
    # The 6-h cutoff also applies when the roots' target-* folders together hold more than this (#872).
    [double] $TargetsLowGB = 50,
    # For the tests: the target folders' total in GB, instead of measuring them.
    [double] $TargetsGB = -1,
    [double] $LowSpaceKeepHours = 6,
    [double] $CriticalSpaceGB = 40,
    [double] $CriticalSpaceKeepHours = 2,
    # For the tests: the free space to assume, in GB, instead of measuring the drive.
    [double] $FreeGB = -1,
    # How many of the newest hash directories of each crate or target are kept, whatever their age.
    [int] $KeepNewest = 8,
    # A sub-agent worktree whose git admin files (HEAD, index, logs/HEAD) changed more recently is kept.
    [double] $AgentIdleHours = 2,
    # Leaves the sub-agent and helper worktrees out (so no gh calls): disk-watch's hourly dry run.
    [switch] $SkipAgentWorktrees,
    # At most this many .worktrees\helper-* and fixci-* worktrees are checked per run (#3190): each can cost a
    # gh call (rule 128). Junction, stale, locked and no-.git folders don't count; the rest wait for the next run.
    [int] $HelperWorktreeCap = 60,
    # For the tests: another .worktrees folder, and the crate and target names to treat as the workspace's.
    # With -WorktreesDir and no -AgentWorktreesDir, there is no second root.
    [string] $WorktreesDir,
    # For the tests: another .claude\worktrees folder. Given, its agent worktrees are checked even with
    # -CargoOnly.
    [string] $AgentWorktreesDir,
    [string[]] $Crates,
    [string[]] $Targets,
    # For the tests: no QA, report-only or process checks (they look at this machine, not the fixture).
    [switch] $CargoOnly,
    # For the tests: a JSON list of processes (ProcessId, ParentProcessId, Name, CommandLine,
    # ExecutablePath, WorkingDirectory, CreationDate) to use instead of this machine's, even with -CargoOnly.
    # Scan N (the first is the start of the run) reads <file>.<k> for the highest k <= N that exists, else
    # the file itself, so a test can start a process mid-run.
    [string] $ProcessesFile,
    # For the tests: the heavy lock file whose job records name the live jobs' target folders (#1673).
    # Default: MAILCRANE_HEAVY_LOCK_FILE, else heavy.ps1's own.
    [string] $HeavyLockFile,
    # Whole idle target-* folders (#2145): removed when nothing under one was written for this many hours, or
    # -TargetIdleLowHours while the drive has under -TargetIdleLowGB free.
    [double] $TargetIdleHours = 6,
    [double] $TargetIdleLowHours = 2,
    [double] $TargetIdleLowGB = 30,
    # The shared sccache is trimmed, oldest files first, to this many GB (#2145). For the tests: another folder.
    [double] $SccacheCapGB = 8,
    [string] $SccacheDir,
    # QA screenshots and logs older than this many days go (#2145). For the tests: another qa-artifacts folder.
    [double] $QaKeepDays = 7,
    [string] $QaDir
)

# Not 'Stop': in Windows PowerShell that turns any stderr line from a native
# tool into a terminating error. Exit codes are checked instead.

function Stop-Sweep([string] $Message) {
    Write-Host "disk-sweep: $Message" -ForegroundColor Red
    exit 1
}

# git prints UTF-8; a branch name that isn't ASCII must come back as it is, to be passed on to gh.
# The caller's encoding comes back in the finally at the end of the script, so a run by hand doesn't leave the
# console on UTF-8 (#1968); an exit inside the try, from Stop-Sweep, runs that finally too.
$script:savedEncoding = $null
try { $script:savedEncoding = [Console]::OutputEncoding } catch {}
try { [Console]::OutputEncoding = New-Object System.Text.UTF8Encoding $false } catch {}
try {

# git status may rewrite a worktree's index to refresh it, which would make the sweep's own check read as
# activity in the idle test below; no git call here takes an optional lock.
$env:GIT_OPTIONAL_LOCKS = '0'

# For the tests: scripts standing in for git and gh (#1952).
$script:GitCmd = if ($env:DISK_SWEEP_GIT) { $env:DISK_SWEEP_GIT } else { 'git' }
$script:GhCmd = if ($env:DISK_SWEEP_GH) { $env:DISK_SWEEP_GH } else { 'gh' }

function Format-GB([double] $Bytes) { '{0:n1} GB' -f ($Bytes / 1GB) }

function Test-Reparse($Item) { return [bool]($Item.Attributes -band [IO.FileAttributes]::ReparsePoint) }

# The size of a file or folder, never following a junction or symlink: bytes, whether the walk finished
# within $CapSeconds (0: no cap), and whether it met a reparse point.
function Measure-Tree([string] $Path, [double] $CapSeconds = 0) {
    $result = [pscustomobject]@{ bytes = 0.0; complete = $true; reparse = $false }
    $item = Get-Item -LiteralPath $Path -Force -ErrorAction SilentlyContinue
    if (-not $item) { return $result }
    if (Test-Reparse $item) { $result.reparse = $true; return $result }
    if ($item -is [IO.FileInfo]) { $result.bytes = [double]$item.Length; return $result }
    $clock = [Diagnostics.Stopwatch]::StartNew()
    $stack = New-Object System.Collections.Stack
    $stack.Push($item)
    while ($stack.Count -gt 0) {
        if ($CapSeconds -gt 0 -and $clock.Elapsed.TotalSeconds -gt $CapSeconds) { $result.complete = $false; break }
        $dir = $stack.Pop()
        # A folder that can't be listed was never checked for junctions: the walk isn't complete.
        try { $entries = $dir.GetFileSystemInfos() } catch { $result.complete = $false; continue }
        foreach ($e in $entries) {
            if (Test-Reparse $e) { $result.reparse = $true; continue }
            if ($e -is [IO.DirectoryInfo]) { $stack.Push($e) } else { $result.bytes += [double]$e.Length }
        }
    }
    return $result
}

# For the report-only sizes: a folder moved to another drive behind a junction is measured where it is.
# Deletion never uses this.
function Get-Size([string] $Path) {
    $item = Get-Item -LiteralPath $Path -Force -ErrorAction SilentlyContinue
    if ($item -and (Test-Reparse $item) -and $item.Target) { $Path = @($item.Target)[0] }
    return (Measure-Tree $Path).bytes
}

# When anything last wrote to a hash directory: the directory itself or its
# direct children (cargo rewrites fingerprints and outputs there). A junction or symlink isn't cargo's.
function Get-LastWrite([IO.DirectoryInfo] $Dir) {
    $last = $Dir.LastWriteTimeUtc
    foreach ($child in (Get-ChildItem -LiteralPath $Dir.FullName -Force -ErrorAction SilentlyContinue)) {
        if (Test-Reparse $child) { continue }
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

# A cargo target folder's profiles: debug and release, and <triple>/<profile> for cross builds
# (cargo-ndk's aarch64-linux-android, x86_64-linux-android).
function Get-Profiles([string] $Target) {
    foreach ($p in 'debug', 'release') {
        $direct = Join-Path $Target $p
        if (Test-Path -LiteralPath $direct) { $direct }
    }
    foreach ($triple in (Get-ChildItem -LiteralPath $Target -Directory -ErrorAction SilentlyContinue | Where-Object { $_.Name -like '*-*-*' -and -not (Test-Reparse $_) })) {
        foreach ($p in 'debug', 'release') {
            $nested = Join-Path $triple.FullName $p
            if (Test-Path -LiteralPath $nested) { $nested }
        }
    }
}

# A dev-mail server's own command line (#1473), as heavy.ps1 knows the servers (#1210): `cargo xtask
# dev-mail`, the xtask.exe it starts (`xtask.exe dev-mail`), and `cargo run ... --bin dev-mail` (or
# `--bin=dev-mail`), which that one starts. A build, test or clippy of the binary isn't one.
$script:DevMailPattern = '(?i)\bxtask(?:\.exe)?"?[ \t]+dev-mail\b|(?:^|[ \t"])run[ \t][^\r\n]*?--bin(?:=|[ \t]+)"?dev-mail\b'

# Of $Procs (every process: ProcessId, ParentProcessId, Name, CommandLine, CreationDate when known), the ids
# of the dev-mail servers and what they run (#1473). QA keeps dev-mail up most of the day, outside the
# heavy slot (#1210). A server is a cargo or xtask process whose command line starts one (never a shell that
# runs it), and the processes under it. A child counts only if it started after its parent, so a reused
# process id never adopts a build. The caller still treats a rustc among them as a build, since a server
# that is compiling writes to its target.
function Get-ServingIds($Procs) {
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
    return , $serving
}

# --- Paths ---------------------------------------------------------------------

# An 8.3 path (C:\Users\ALEX~1\...) in its long form, component by component; the part that doesn't
# exist (yet) is kept as it is.
function Expand-ShortPath([string] $Path) {
    if (-not $Path.Contains('~')) { return $Path }
    $parts = $Path.Split('\')
    $cur = $parts[0]
    $i = 1
    for (; $i -lt $parts.Count; $i++) {
        $part = $parts[$i]
        if (-not $part.Contains('~')) { $cur = "$cur\$part"; continue }
        $hit = $null
        try { $hit = @([IO.Directory]::EnumerateFileSystemEntries($cur + '\', $part))[0] } catch { $hit = $null }
        if (-not $hit) { break }
        $cur = "$hit".TrimEnd('\')
    }
    if ($i -lt $parts.Count) { $cur = $cur + '\' + ($parts[$i..($parts.Count - 1)] -join '\') }
    return $cur
}

# A folder as the sweep compares it: absolute, long form, no trailing separator.
function Get-Normal([string] $Path) {
    return (Expand-ShortPath ([IO.Path]::GetFullPath($Path.Replace('/', '\')))).TrimEnd('\')
}

# What ends a path's first segment after a root.
$script:SegmentPattern = '^([^\\"''\s;,=*?<>|:]+)'

# The top folders under the roots (root\<first segment>) that a command line, executable path or working
# directory names, wherever the path sits in it: quoted or not, with / or \, \\?\ or 8.3 forms, as a Git
# Bash or Cygwin path (/c/..., /mnt/c/..., /cygdrive/c/...), after --out-dir=, -C incremental=, --emit=...=,
# /OUT: or @. Case doesn't matter.
function Get-NamedTops([string] $Text) {
    if (-not $Text) { return }
    # A drive as Git Bash writes it, not inside a longer path or a URL (C:/a/b, http://h/c/ stay as they are).
    $t = $Text -replace '(?<![\w.:~/\\-])/(?:mnt/|cygdrive/)?([A-Za-z])/', '$1:/'
    $t = $t.Replace('/', '\')
    $t = $t -replace '\\\\\?\\|\\\?\?\\', ''
    $t = $t -replace '\\{2,}', '\'
    if ($t.Contains('~')) {
        $t = [regex]::Replace($t, '[A-Za-z]:\\[^"''\s;,=*?<>|]*~[^"''\s;,=*?<>|]*', [Text.RegularExpressions.MatchEvaluator] { param($m) Expand-ShortPath $m.Value })
    }
    foreach ($r in $script:roots) {
        $needle = $r + '\'
        $at = 0
        while (($at = $t.IndexOf($needle, $at, [StringComparison]::OrdinalIgnoreCase)) -ge 0) {
            $rest = $t.Substring($at + $needle.Length)
            if ($rest -match $script:SegmentPattern) { "$r\$($Matches[1])" }
            $at += $needle.Length
        }
    }
}

# Whether the sweep may delete $Full: strictly inside one of the two roots, after GetFullPath, and no
# junction or symlink from that root down to it.
function Test-SweepPath([string] $Full) {
    $Full = ([IO.Path]::GetFullPath($Full)).TrimEnd('\')
    $root = $null
    foreach ($r in $script:roots) {
        if ($Full.StartsWith($r + '\', [StringComparison]::OrdinalIgnoreCase)) { $root = $r }
    }
    if (-not $root) { return $false }
    $p = $Full
    # The root itself may be a junction (.worktrees moved to another drive); below it, nothing may be.
    while ($p.Length -gt $root.Length) {
        try { $attr = [IO.File]::GetAttributes($p) } catch { return $false }
        if ($attr -band [IO.FileAttributes]::ReparsePoint) { return $false }
        $parent = [IO.Path]::GetDirectoryName($p)
        # No parent, or no shorter one: never loop, never allow.
        if (-not $parent -or $parent.Length -ge $p.Length) { return $false }
        $p = $parent.TrimEnd('\')
    }
    return $true
}

# --- Where ---------------------------------------------------------------------

# 'powershell -File' passes '-Crates a,b' as one string; split it.
$Crates = @($Crates | ForEach-Object { $_ -split ',' } | ForEach-Object { $_.Trim() } | Where-Object { $_ })
$Targets = @($Targets | ForEach-Object { $_ -split ',' } | ForEach-Object { $_.Trim() } | Where-Object { $_ })

# Both roots come from the main checkout (the git common dir's parent), never from the current folder.
$agentRoot = $null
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
    $agentRoot = Join-Path $root '.claude\worktrees'
}
if ($AgentWorktreesDir) {
    $agentRoot = (Resolve-Path -LiteralPath $AgentWorktreesDir -ErrorAction SilentlyContinue).Path
    if (-not $agentRoot) { Stop-Sweep "$AgentWorktreesDir doesn't exist." }
}
if ($agentRoot -and -not (Test-Path -LiteralPath $agentRoot -PathType Container)) { $agentRoot = $null }
$worktrees = Get-Normal $worktrees
if ($agentRoot) { $agentRoot = Get-Normal $agentRoot }
$script:roots = @(@($worktrees, $agentRoot) | Where-Object { $_ })
# The sweep's own start and free space, as the first lines of its output, for disk-watch's log row (#1968):
# disk-watch queues its row before heavy.ps1 waits for the slot, which can take an hour.
# Under -LowSpaceGB free, today's build output is fair game too (#761): a 24-h cutoff freed only 2.7 GB
# while the drive sat near 49 GB. The newest -KeepNewest of each crate or target always stay.
$freeNow = $FreeGB
if ($freeNow -lt 0) {
    $letter = ([IO.Path]::GetPathRoot($worktrees)).Substring(0, 1)
    $d = Get-PSDrive -Name $letter -ErrorAction SilentlyContinue
    $freeNow = if ($d) { $d.Free / 1GB } else { [double]::MaxValue }
}
Write-Output ('disk-sweep: started ' + [datetime]::UtcNow.ToString('yyyy-MM-ddTHH:mm:ssZ', [Globalization.CultureInfo]::InvariantCulture))
# Not when the drive couldn't be read (MaxValue below): disk-watch then keeps its own figure.
if ($freeNow -lt [double]::MaxValue) { Write-Output ('disk-sweep: free before ' + ([double]$freeNow).ToString('0.0', [Globalization.CultureInfo]::InvariantCulture) + ' GB') }
# Where git and gh run for the repository-wide calls (worktree remove and prune, pr list).
$repoDir = if ($root) { $root } elseif ($agentRoot) { Split-Path $agentRoot -Parent } else { $worktrees }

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

if ($Apply -and $env:MAILCRANE_HEAVY -ne '1') {
    Stop-Sweep '-Apply deletes build output, so it runs only inside the heavy-job mutex (docs/fleet.md rule 11): scripts/fleet/heavy.ps1 powershell -NoProfile -File scripts/fleet/disk-sweep.ps1 -Apply'
}

# --- Busy folders ----------------------------------------------------------------

$report = [ordered]@{}
$kept = New-Object System.Collections.Generic.List[string]
$keptTops = New-Object 'System.Collections.Generic.HashSet[string]' ([StringComparer]::OrdinalIgnoreCase)
# The helper worktrees under .worktrees (#3190), named .worktrees/<name> in the report.
$helperTops = New-Object 'System.Collections.Generic.HashSet[string]' ([StringComparer]::OrdinalIgnoreCase)
$script:deleted = 0.0
$script:dryCounted = @{}
$script:failures = 0

# How a top folder is named in the report: its name, under .claude/worktrees/ for the second root.
function Get-Label([string] $Top) {
    if ($helperTops.Contains($Top)) { return '.worktrees/' + (Split-Path $Top -Leaf) }
    if ($agentRoot -and $Top.StartsWith($agentRoot + '\', [StringComparison]::OrdinalIgnoreCase)) {
        return '.claude/worktrees/' + $Top.Substring($agentRoot.Length + 1)
    }
    if ($Top.StartsWith($worktrees + '\', [StringComparison]::OrdinalIgnoreCase)) { return $Top.Substring($worktrees.Length + 1) }
    return $Top
}

# A kept folder, reported once.
function Add-Kept([string] $Top, [string] $Why) {
    if ($keptTops.Add($Top)) { $kept.Add("$(Get-Label $Top): $Why") }
}

# The live heavy jobs' target folders and worktrees (#1673), read once: with -Apply the sweep holds the
# heavy slot, so no new job starts during it. Its own run is left out, by its command.
. (Join-Path $PSScriptRoot 'heavy-jobs.ps1')
if (-not $HeavyLockFile) {
    $HeavyLockFile = if ($env:MAILCRANE_HEAVY_LOCK_FILE) { $env:MAILCRANE_HEAVY_LOCK_FILE } else { Join-Path $env:LOCALAPPDATA 'mailcrane\heavy.lock' }
}
$heavyTops = @{}
foreach ($r in @(Get-HeavyJobRecords $HeavyLockFile)) {
    if ("$($r.command)" -match 'disk-sweep\.ps1') { continue }
    if (-not (Test-HeavyJobAlive ([int]$r.pid) ([long]$r.pidStart) $r.endedTicks)) { continue }
    foreach ($path in @("$($r.target)", "$($r.dir)")) {
        if (-not $path) { continue }
        # A record names the folder itself; with a separator after it, Get-NamedTops finds its top folder.
        foreach ($top in @(Get-NamedTops ($path.TrimEnd('\', '/') + '\'))) {
            if (-not $heavyTops.ContainsKey($top)) { $heavyTops[$top] = "heavy job of $($r.seat) pid $($r.pid)" }
        }
    }
}

# Processes are scanned unless a test asked for a cargo-only run (this machine's processes aren't the fixture's).
$scanProcesses = (-not $CargoOnly) -or [bool]$ProcessesFile
$script:scans = 0
$script:lastScan = $null
$script:lastTable = $null
# Set when a scan couldn't read the process table (WMI failing): no process check is possible, so every agent
# worktree stays (#1963 review). The targets fall back to the cargo, rustc and java processes Get-Process sees.
$script:procsUnknown = $false
$namedCache = @{}

function Get-ProcessTable {
    $script:scans++
    if ($ProcessesFile) {
        $file = $ProcessesFile
        for ($k = 2; $k -le $script:scans; $k++) {
            if (Test-Path -LiteralPath "$ProcessesFile.$k") { $file = "$ProcessesFile.$k" }
        }
        $raw = Get-Content -Raw -LiteralPath $file
        # For the tests: a scan that couldn't read the table.
        if ("$raw".Trim() -eq 'unavailable') { $script:procsUnknown = $true; return , @() }
        if (-not "$raw".Trim()) { return , @() }
        $parsed = $raw | ConvertFrom-Json
        return , @($parsed | ForEach-Object { $_ })
    }
    # A live scan at most every 2 s: a sweep makes one before each deletion, and a WMI scan takes up to a
    # second while the sweep holds the heavy slot.
    if ($script:lastScan -and $script:lastScan.Elapsed.TotalSeconds -lt 2) { return , $script:lastTable }
    $procs = @(Get-CimInstance Win32_Process -ErrorAction SilentlyContinue)
    # Without a process table (WMI failing), every cargo, rustc and java counts as unattributed, and no agent
    # worktree is removed this run: a table always lists at least this process.
    if ($procs.Count -eq 0) {
        $script:procsUnknown = $true
        $procs = @(Get-Process -Name cargo, rustc, java -ErrorAction SilentlyContinue | ForEach-Object {
                [pscustomobject]@{ ProcessId = $_.Id; ParentProcessId = 0; Name = $_.ProcessName; CommandLine = '' }
            })
    }
    $script:lastScan = [Diagnostics.Stopwatch]::StartNew()
    $script:lastTable = $procs
    return , $procs
}

# What a process table says is busy: tops (top folder -> "<process> pid N"), plus the first cargo or rustc
# and the first java that name no path under either root (unattributed). The heavy jobs' folders are in it.
function Get-BusyInfo($Procs) {
    $tops = @{}
    foreach ($k in $heavyTops.Keys) { $tops[$k] = $heavyTops[$k] }
    $info = [pscustomobject]@{ tops = $tops; cargo = $null; java = $null }
    if (-not $Procs) { return $info }
    $serving = Get-ServingIds $Procs
    foreach ($p in $Procs) {
        $name = "$($p.Name)" -replace '(?i)\.exe$', ''
        $key = "$($p.CommandLine)`n$($p.ExecutablePath)`n$($p.WorkingDirectory)"
        if (-not $namedCache.ContainsKey($key)) {
            $namedCache[$key] = @(foreach ($text in @("$($p.CommandLine)", "$($p.ExecutablePath)", "$($p.WorkingDirectory)")) { Get-NamedTops $text })
        }
        $named = @($namedCache[$key])
        foreach ($top in $named) {
            if (-not $tops.ContainsKey($top)) { $tops[$top] = "$name pid $($p.ProcessId)" }
        }
        $isCargo = $name -match '^(?i)rustc$' -or ($name -match '^(?i)cargo$' -and -not $serving.Contains([int]$p.ProcessId))
        # A cargo naming only a seat worktree (--manifest-path) writes to its CARGO_TARGET_DIR, which it
        # doesn't name: it is attributed only when it names a target folder.
        if ($isCargo -and @($named | Where-Object { (Split-Path $_ -Leaf) -like 'target-*' }).Count -gt 0) { continue }
        if (-not $isCargo -and $named.Count -gt 0) { continue }
        if ($isCargo) {
            if (-not $info.cargo) { $info.cargo = $p }
        } elseif ($name -match '^(?i)java$' -and -not $serving.Contains([int]$p.ProcessId)) {
            if (-not $info.java) { $info.java = $p }
        }
    }
    return $info
}

# The newest write in a folder's top two levels, and in each cargo profile's .fingerprint (of the folder
# itself, a target folder, or of its target\, an agent worktree's own).
# The newest write in a folder's top two levels. The sweep's own deletions change these, so it is read once.
function Get-TopWrite([string] $Top) {
    $newest = [datetime]::MinValue
    foreach ($e in @(Get-ChildItem -LiteralPath $Top -Force -ErrorAction SilentlyContinue)) {
        if ($e.LastWriteTimeUtc -gt $newest) { $newest = $e.LastWriteTimeUtc }
        if (-not $e.PSIsContainer -or (Test-Reparse $e)) { continue }
        foreach ($e2 in @(Get-ChildItem -LiteralPath $e.FullName -Force -ErrorAction SilentlyContinue)) {
            if ($e2.LastWriteTimeUtc -gt $newest) { $newest = $e2.LastWriteTimeUtc }
        }
    }
    return $newest
}

# The newest write in each cargo profile's .fingerprint. The sweep never deletes there, so it is read again
# at each re-scan: a build that starts mid-run shows here.
function Get-FingerprintWrite([string] $Top) {
    $newest = [datetime]::MinValue
    $targets = @($Top) + @(Join-Path $Top 'target' | Where-Object { Test-Path -LiteralPath $_ })
    foreach ($t in $targets) {
        foreach ($profile in @(Get-Profiles $t)) {
            foreach ($f in @(Get-ChildItem -LiteralPath (Join-Path $profile '.fingerprint') -Force -ErrorAction SilentlyContinue)) {
                if ($f.LastWriteTimeUtc -gt $newest) { $newest = $f.LastWriteTimeUtc }
            }
        }
    }
    return $newest
}

# Why a top folder is busy, or '' when it isn't. -Agent: an agent worktree, which an unattributed java
# (a Gradle daemon holding android/.gradle files) also keeps.
# The newest write of each folder, read once before the sweep deletes anything in it, so its own deletions
# never read as a build's writes.
$writeCache = @{}
function Get-CachedWrite([string] $Top) {
    if (-not $writeCache.ContainsKey($Top)) { $writeCache[$Top] = Get-TopWrite $Top }
    # Fingerprints are read fresh each time: a build that starts after the first read writes there (#1963).
    $newest = $writeCache[$Top]
    $fp = Get-FingerprintWrite $Top
    if ($fp -gt $newest) { $newest = $fp }
    return $newest
}

function Get-BusyReason($Info, [string] $Top, [switch] $Agent) {
    if ($Info.tops.ContainsKey($Top)) { return "busy ($($Info.tops[$Top]))" }
    if ($Agent -and $script:procsUnknown) { return 'process table unavailable (no process check possible)' }
    if ($Agent -and $Info.java) { return "busy (java pid $($Info.java.ProcessId), naming no folder, may hold its files)" }
    # Sub-agents build into the shared target folders, so a cargo naming no folder may be building one.
    if ($Agent -and $Info.cargo) { return "busy ($("$($Info.cargo.Name)" -replace '(?i)\.exe$', '') pid $($Info.cargo.ProcessId), naming no folder, may be building in it)" }
    if ($Info.cargo) {
        $minutes = ([datetime]::UtcNow - (Get-CachedWrite $Top)).TotalMinutes
        if ($minutes -lt 15) { return ('busy: written {0} min ago while an unattributed cargo runs' -f [Math]::Max(0, [int][Math]::Floor($minutes))) }
    }
    return ''
}

# One more process scan right before a deletion (#1952), so a build that started since the decision keeps
# its folder. $true when the folder is (now) kept.
function Test-BusyNow([string] $Top, [switch] $Agent) {
    if ($keptTops.Contains($Top)) { return $true }
    if (-not $scanProcesses) { return $false }
    $why = Get-BusyReason (Get-BusyInfo (Get-ProcessTable)) $Top -Agent:$Agent
    if ($why) { Add-Kept $Top $why; return $true }
    return $false
}

$busy = Get-BusyInfo $(if ($scanProcesses) { Get-ProcessTable } else { @() })

# --- Cutoff ----------------------------------------------------------------------

# Two tiers: under -CriticalSpaceGB, 2 h (#795: active seats write about 6.5 GB of test builds an hour). At or
# under -LowSpaceGB (55: #872, no knife-edge at 50), or with the target folders over -TargetsLowGB, 6 h.
$tierWhy = $null
$tierHours = $KeepHours
if ($freeNow -lt $CriticalSpaceGB) { $tierWhy = ('under {0} GB free ({1:n1} GB)' -f $CriticalSpaceGB, $freeNow); $tierHours = $CriticalSpaceKeepHours }
elseif ($freeNow -le $LowSpaceGB) { $tierWhy = ('at most {0} GB free ({1:n1} GB)' -f $LowSpaceGB, $freeNow); $tierHours = $LowSpaceKeepHours }
elseif (-not $PSBoundParameters.ContainsKey('KeepHours')) {
    $targetsNow = $TargetsGB
    $partial = $false
    if ($targetsNow -lt 0) {
        # Measured only when free space and -KeepHours don't already decide. At most 60 s in all; past that, or
        # past the line, it stops: a walk cut short counts as over (the 6-h cutoff is the safe side).
        $targetsNow = 0.0
        $clock = [Diagnostics.Stopwatch]::StartNew()
        $dirs = @(@($worktrees, $agentRoot) | Where-Object { $_ } | ForEach-Object {
                Get-ChildItem -LiteralPath $_ -Directory -Filter 'target-*' -ErrorAction SilentlyContinue | Where-Object { -not (Test-Reparse $_) } })
        foreach ($t in $dirs) {
            if ($targetsNow -gt $TargetsLowGB) { break }
            $left = 60 - $clock.Elapsed.TotalSeconds
            if ($left -le 1) { $partial = $true; break }
            $m = Measure-Tree $t.FullName $left
            $targetsNow += $m.bytes / 1GB
            if (-not $m.complete) { $partial = $true; break }
        }
    }
    if ($targetsNow -gt $TargetsLowGB -or $partial) {
        $tierWhy = if ($partial -and $targetsNow -le $TargetsLowGB) { ('the target folders could not be measured in 60 s ({0:n1} GB counted, {1:n1} GB free)' -f $targetsNow, $freeNow) }
        else { ('the target folders hold {0:n1} GB, over {1} GB ({2:n1} GB free)' -f $targetsNow, $TargetsLowGB, $freeNow) }
        $tierHours = $LowSpaceKeepHours
    }
}
if ($null -ne $tierWhy -and -not $PSBoundParameters.ContainsKey('KeepHours')) { $KeepHours = $tierHours }
if ($null -ne $tierWhy) { Write-Output ('disk-sweep: {0}, so the cutoff is {1} h.' -f $tierWhy, $KeepHours) }
$cutoff = [datetime]::UtcNow.AddHours(-$KeepHours)

function Add-Report([string] $Category, [double] $Bytes) {
    if (-not $report.Contains($Category)) { $report[$Category] = [pscustomobject]@{ count = 0; bytes = 0.0 } }
    $report[$Category].count++
    $report[$Category].bytes += $Bytes
}

# Deletes (or only measures) $Items, counting them under $Category. $Top is the folder they are in: with
# -Apply it is checked for a new build first, once per call.
function Remove-Swept([string] $Category, $Items, [string] $Top) {
    $Items = @($Items | Where-Object { $_ })
    if ($Items.Count -eq 0) { return }
    if ($Apply -and $Top -and (Test-BusyNow $Top)) { return }
    foreach ($item in $Items) {
        $full = $item.FullName
        # Never outside the two roots, never a root, never through a junction, whatever a path contains.
        if (-not (Test-SweepPath $full)) { $kept.Add("$full`: outside the roots or behind a junction or symlink, not touched"); continue }
        $m = Measure-Tree $full
        if ($m.reparse) { $kept.Add("$full`: holds a junction or symlink, not followed or deleted"); continue }
        if (-not $m.complete) { $kept.Add("$full`: a folder in it couldn't be listed, so it wasn't checked for junctions"); continue }
        if (-not $Apply) {
            Add-Report $Category $m.bytes
            # What a dry run already counted in each top folder, so a helper's target folder isn't counted twice (#3190).
            if ($Top) { $script:dryCounted[$Top] = [double]$script:dryCounted[$Top] + $m.bytes }
            continue
        }
        if ($Apply) {
            try {
                Remove-Item -LiteralPath $full -Recurse -Force -ErrorAction Stop
                # Counted once gone, so the total (disk-watch's reclaimedGB) is what was freed.
                Add-Report $Category $m.bytes
                $script:deleted += $m.bytes
            } catch {
                $script:failures++
                Write-Verbose "couldn't delete $full`: $_"
            }
        }
    }
}

# Every file under $Dir, never through a junction or symlink (a folder that can't be listed is skipped).
function Get-FilesNoFollow([string] $Dir) {
    $item = Get-Item -LiteralPath $Dir -Force -ErrorAction SilentlyContinue
    if (-not $item -or (Test-Reparse $item) -or $item -isnot [IO.DirectoryInfo]) { return }
    $stack = New-Object System.Collections.Stack
    $stack.Push($item)
    while ($stack.Count -gt 0) {
        $d = $stack.Pop()
        try { $entries = $d.GetFileSystemInfos() } catch { continue }
        foreach ($e in $entries) {
            if (Test-Reparse $e) { continue }
            if ($e -is [IO.DirectoryInfo]) { $stack.Push($e) } else { $e }
        }
    }
}

# Whether anything under $Top (itself, any folder or file, however deep, never through a junction) was
# written after $Cutoff; stops at the first. A folder that can't be listed counts as written (unknown).
function Test-WrittenAfter([string] $Top, [datetime] $Cutoff) {
    $item = Get-Item -LiteralPath $Top -Force -ErrorAction SilentlyContinue
    if (-not $item) { return $false }
    $stack = New-Object System.Collections.Stack
    $stack.Push($item)
    while ($stack.Count -gt 0) {
        $d = $stack.Pop()
        if ($d.LastWriteTimeUtc -gt $Cutoff) { return $true }
        try { $entries = $d.GetFileSystemInfos() } catch { return $true }
        foreach ($e in $entries) {
            if (Test-Reparse $e) { continue }
            if ($e.LastWriteTimeUtc -gt $Cutoff) { return $true }
            if ($e -is [IO.DirectoryInfo]) { $stack.Push($e) }
        }
    }
    return $false
}

# --- 0. Idle target folders ------------------------------------------------------

$idleHours = if ($freeNow -lt $TargetIdleLowGB) { $TargetIdleLowHours } else { $TargetIdleHours }
$idleCutoff = [datetime]::UtcNow.AddHours(-$idleHours)
$wholeDone = New-Object 'System.Collections.Generic.HashSet[string]' ([StringComparer]::OrdinalIgnoreCase)
# For the tests of the per-crate rules, whose fixtures are old all through: DISK_SWEEP_NO_IDLE_TARGETS=1 skips this section.
foreach ($rootDir in @($worktrees, $agentRoot | Where-Object { $_ })) {
    if ($env:DISK_SWEEP_NO_IDLE_TARGETS -eq '1') { break }
    foreach ($target in (Get-ChildItem -LiteralPath $rootDir -Directory -Filter 'target-*' -ErrorAction SilentlyContinue)) {
        $top = $target.FullName.TrimEnd('\')
        if (Test-Reparse $target) { continue }   # reported by the cargo section below
        if (Test-WrittenAfter $top $idleCutoff) { continue }   # active: the per-crate rules below apply
        # A process or job that names this folder keeps it whole and from the per-crate rules too. One that names no
        # folder (an unattributed cargo, an unreadable process table) only keeps it whole: noted, not added to
        # $keptTops, so the per-crate rules below still sweep it, in a dry run and with -Apply alike.
        $why = Get-BusyReason $busy $top
        if ($why) { Add-Kept $top $why; continue }
        $note = $null
        if ($busy.cargo) { $note = "busy ($("$($busy.cargo.Name)" -replace '(?i)\.exe$', '') pid $($busy.cargo.ProcessId), naming no folder, may be building in it); kept whole, its per-crate rules still apply" }
        elseif ($script:procsUnknown) { $note = 'process table unavailable (no process check possible); kept whole, its per-crate rules still apply' }
        if (-not $note -and $Apply -and $scanProcesses) {
            $again = Get-BusyInfo (Get-ProcessTable)
            $why = Get-BusyReason $again $top
            if ($why) { Add-Kept $top $why; continue }
            if ($again.cargo) { $note = 'a cargo or rustc naming no folder started; kept whole, its per-crate rules still apply' }
        }
        if ($note) { $kept.Add("$(Get-Label $top): $note"); continue }
        $before = if ($report.Contains('idle target folders')) { $report['idle target folders'].count } else { 0 }
        Remove-Swept 'idle target folders' @($target) $top
        # Handled only when counted (removed, or in a dry run measured clean): a folder kept for a junction in it still gets the per-crate rules.
        if ($report.Contains('idle target folders') -and $report['idle target folders'].count -gt $before) { [void]$wholeDone.Add($top) }
    }
}

# --- 1. Cargo ------------------------------------------------------------------

$cargoRoots = @([pscustomobject]@{ dir = $worktrees; build = 'cargo build/'; incremental = 'cargo incremental/' })
if ($agentRoot) {
    $cargoRoots += [pscustomobject]@{ dir = $agentRoot; build = 'agent cargo build/'; incremental = 'agent cargo incremental/' }
}
foreach ($cr in $cargoRoots) {
    foreach ($target in (Get-ChildItem -LiteralPath $cr.dir -Directory -Filter 'target-*' -ErrorAction SilentlyContinue)) {
        $top = $target.FullName.TrimEnd('\')
        if ($wholeDone.Contains($top)) { continue }
        if (Test-Reparse $target) { Add-Kept $top 'a junction or symlink, not followed'; continue }
        $why = Get-BusyReason $busy $top
        if ($why) { Add-Kept $top $why; continue }
        # Read before any deletion here, for a cargo that a later scan finds.
        if ($Apply -and $scanProcesses) { [void](Get-CachedWrite $top) }
        foreach ($profile in @(Get-Profiles $top)) {
            # build/<crate>/<hash>/: only this workspace's crates.
            $build = Join-Path $profile 'build'
            foreach ($crate in (Get-ChildItem -LiteralPath $build -Directory -ErrorAction SilentlyContinue)) {
                if (-not $crateSet.Contains($crate.Name)) { continue }
                $hashes = @(Get-ChildItem -LiteralPath $crate.FullName -Directory -ErrorAction SilentlyContinue |
                        Where-Object { $_.Name -match '^[0-9a-f]{16}$' })
                Remove-Swept $cr.build (Select-Stale $hashes $KeepNewest $cutoff) $top
            }
            # incremental/<target>-<hash>/: only this workspace's targets, grouped by target.
            $incremental = Join-Path $profile 'incremental'
            $groups = Get-ChildItem -LiteralPath $incremental -Directory -ErrorAction SilentlyContinue |
                Where-Object { $_.Name -match '^(.+)-[0-9a-z]{10,16}$' -and $targetSet.Contains(($_.Name -replace '-[0-9a-z]{10,16}$', '')) } |
                Group-Object { $_.Name -replace '-[0-9a-z]{10,16}$', '' }
            foreach ($g in $groups) {
                Remove-Swept $cr.incremental (Select-Stale $g.Group $KeepNewest $cutoff) $top
            }
        }
    }
}

# --- 2. Sub-agent worktrees --------------------------------------------------------

# Runs git (or the test's stand-in) with these arguments, each passed as one: its output lines, stderr
# included, with $LASTEXITCODE set.
function Invoke-Git([string[]] $Arguments) {
    return @(& $script:GitCmd @Arguments 2>&1 | ForEach-Object { "$_" })
}

# A branch's PRs, one gh call per branch per run (rule 128): ok (gh answered) and prs.
$ghCache = @{}
function Get-BranchPrs([string] $Branch) {
    if ($ghCache.ContainsKey($Branch)) { return $ghCache[$Branch] }
    $entry = [pscustomobject]@{ ok = $false; prs = @() }
    Push-Location -LiteralPath $repoDir
    try {
        # A gh that can't be started throws and leaves $LASTEXITCODE from the last git call: it counts as failed.
        $global:LASTEXITCODE = 1
        $out = @()
        try {
            $out = @(& $script:GhCmd pr list --state all --head $Branch --json 'number,state,headRefOid' 2>$null | ForEach-Object { "$_" })
        } catch { $global:LASTEXITCODE = 1 }
        if ($LASTEXITCODE -eq 0) {
            try {
                $parsed = ($out -join "`n") | ConvertFrom-Json -ErrorAction Stop
                $entry.prs = @($parsed | ForEach-Object { $_ })
                $entry.ok = $true
            } catch { $entry.ok = $false }
        }
    } finally { Pop-Location }
    $ghCache[$Branch] = $entry
    return $entry
}

function Test-Ancestor([string] $Path, [string] $A, [string] $B) {
    [void](Invoke-Git @('-C', $Path, 'merge-base', '--is-ancestor', $A, $B))
    return ($LASTEXITCODE -eq 0)
}

$script:ghDown = $false
$script:staleSeen = $false

# Why a worktree's work isn't known to be safe elsewhere, or '' when it is. The repo squash-merges, so
# being in origin/main alone never makes a branch merged.
function Get-UnsafeReason([string] $Path, [string] $Head, [string] $Branch) {
    if (-not $Branch) {
        if (Test-Ancestor $Path $Head 'origin/main') { return '' }
        # Local branches only: a remote-tracking ref goes with the next fetch --prune once its branch is deleted.
        $refs = @(Invoke-Git @('-C', $Path, 'branch', '--contains', $Head, '--format=%(refname)') | Where-Object { $_ -like 'refs/heads/*' })
        if ($LASTEXITCODE -eq 0 -and $refs.Count -gt 0) { return '' }
        return 'unreachable commits (a detached HEAD no ref holds)'
    }
    # Once gh has failed, no more calls this run: each could only end the same way, and calls that keep coming
    # re-trip a rate limit (rule 128).
    if ($script:ghDown) { return 'PR state unknown (gh failed)' }
    $prs = Get-BranchPrs $Branch
    if (-not $prs.ok) { $script:ghDown = $true; return 'PR state unknown (gh failed)' }
    $open = @($prs.prs | Where-Object { "$($_.state)" -eq 'OPEN' })
    if ($open.Count -gt 0) { return "PR #$($open[0].number) is open" }
    $done = @($prs.prs | Where-Object { "$($_.state)" -in 'MERGED', 'CLOSED' })
    foreach ($pr in $done) {
        $oid = "$($pr.headRefOid)"
        if (-not $oid) { continue }
        if ($oid -eq $Head -or (Test-Ancestor $Path $Head $oid)) { return '' }
    }
    if ($done.Count -gt 0) { return "commits after PR #$($done[0].number)'s head" }
    $track = (Invoke-Git @('-C', $Path, 'for-each-ref', '--format=%(upstream:track)', "refs/heads/$Branch")) -join ' '
    if ($track -match '\[gone\]') {
        if (Test-Ancestor $Path $Head 'origin/main') { return '' }
        $others = @(Invoke-Git @('-C', $Path, 'branch', '--contains', $Head, '--format=%(refname)') |
                Where-Object { $_ -like 'refs/heads/*' -and $_ -ne "refs/heads/$Branch" })
        if ($LASTEXITCODE -eq 0 -and $others.Count -gt 0) { return '' }
        return 'upstream gone, and no other branch or origin/main holds HEAD'
    }
    return "no merged or closed PR for $Branch"
}

# The paths git still lists as worktrees (git worktree list --porcelain, one call per sweep, #2067), normalised:
# backslashes, no trailing one, lower case. $null when the call failed: then no folder counts as named.
$script:listedWorktrees = $null
$script:listedLoaded = $false
function Test-WorktreeListed([string] $Path) {
    if (-not $script:listedLoaded) {
        $script:listedLoaded = $true
        $out = @(Invoke-Git @('-C', $repoDir, 'worktree', 'list', '--porcelain'))
        if ($LASTEXITCODE -eq 0) {
            $set = @{}
            foreach ($l in $out) {
                if ($l -match '^worktree\s+(.+?)\s*$') { $set[$Matches[1].Replace('/', '\').TrimEnd('\').ToLowerInvariant()] = $true }
            }
            $script:listedWorktrees = $set
        }
    }
    if ($null -eq $script:listedWorktrees) { return $false }
    return $script:listedWorktrees.ContainsKey($Path.Replace('/', '\').TrimEnd('\').ToLowerInvariant())
}

# Why an agent worktree stays, or '' when it can go: each check in the spec's order (#1952).
# -Cheap stops before the first git call: only the file checks (no .git, stale admin dir, locked).
function Get-AgentKeepReason([string] $Path, [switch] $Cheap) {
    $dotGit = Join-Path $Path '.git'
    if (-not (Test-Path -LiteralPath $dotGit -PathType Leaf)) {
        # git worktree remove deletes .git early and stops at a locked file: git still lists such a folder (#2067).
        if (Test-WorktreeListed $Path) { return 'half-removed (no .git left; a git worktree remove stopped part-way; after checking, delete the folder, then git worktree prune)' }
        return 'not a linked worktree (no .git file)'
    }
    # git writes the gitdir line as UTF-8; 5.1 would read it in the ANSI code page.
    $line = "$(Get-Content -LiteralPath $dotGit -TotalCount 1 -Encoding UTF8 -ErrorAction SilentlyContinue)"
    if ($line -notmatch '^gitdir:\s*(.+?)\s*$') { return 'not a linked worktree (.git names no gitdir)' }
    $admin = $Matches[1].Replace('/', '\')
    if (-not [IO.Path]::IsPathRooted($admin)) { $admin = Join-Path $Path $admin }
    if (-not (Test-Path -LiteralPath $admin -PathType Container)) {
        $script:staleSeen = $true
        return 'stale: its admin dir is missing (see git worktree prune --dry-run below; the sweep never prunes)'
    }
    # When its git admin files last changed, read before any git call here can touch them (used by check 4).
    $newest = $null
    foreach ($f in 'HEAD', 'index', 'logs\HEAD') {
        $item = Get-Item -LiteralPath (Join-Path $admin $f) -Force -ErrorAction SilentlyContinue
        if ($item -and ($null -eq $newest -or $item.LastWriteTimeUtc -gt $newest)) { $newest = $item.LastWriteTimeUtc }
    }
    # 1. Not locked: the lock is its owner's to clear, even when the pid in it is gone.
    $lock = Join-Path $admin 'locked'
    if (Test-Path -LiteralPath $lock) {
        $reason = "$(Get-Content -Raw -LiteralPath $lock -ErrorAction SilentlyContinue)".Trim()
        $alive = ''
        if ($reason -match '\(pid (\d+)\)') {
            $alive = if (Get-Process -Id ([int]$Matches[1]) -ErrorAction SilentlyContinue) { ", pid $($Matches[1]) alive" } else { ", pid $($Matches[1]) not running" }
        }
        if (-not $reason) { $reason = '(no reason given)' }
        return "locked: $reason$alive"
    }
    if ($Cheap) { return '' }
    # 2. Clean. Ignored files (android/.gradle, build/, target/) don't count; git worktree remove deletes them.
    $status = @(Invoke-Git @('-C', $Path, 'status', '--porcelain'))
    if ($LASTEXITCODE -ne 0) { return "git status failed: $(@($status)[0])" }
    $dirty = @($status | Where-Object { $_.Trim() }).Count
    if ($dirty -gt 0) {
        # Only pure tracked deletions: a git worktree remove that stopped part-way (a locked file). Never removed
        # here, the sweep doesn't use --force (#1968). A rename, AD, untracked or modified file stays "dirty".
        $lines = @($status | Where-Object { $_.Trim() })
        if (@($lines | Where-Object { $_ -notmatch '^( D|D )\s' }).Count -eq 0) {
            return "half-removed: $dirty tracked files already deleted (a git worktree remove stopped part-way; finish with git worktree remove --force after checking)"
        }
        return "dirty ($dirty files)"
    }
    # 3. Its work is safe elsewhere.
    $head = "$(@(Invoke-Git @('-C', $Path, 'rev-parse', 'HEAD'))[0])".Trim()
    if ($LASTEXITCODE -ne 0 -or $head -notmatch '^[0-9a-fA-F]+$') { return "HEAD unreadable: $head" }
    $branch = "$(@(Invoke-Git @('-C', $Path, 'symbolic-ref', '-q', '--short', 'HEAD'))[0])".Trim()
    if ($LASTEXITCODE -ne 0) { $branch = '' }
    $unsafe = Get-UnsafeReason $Path $head $branch
    if ($unsafe) { return $unsafe }
    # 4. Idle: its git admin files haven't changed for -AgentIdleHours.
    if ($null -eq $newest) { return 'idle time unknown (no HEAD, index or logs/HEAD)' }
    $hours = ([datetime]::UtcNow - $newest).TotalHours
    if ($hours -lt $AgentIdleHours) { return ('active {0:0.0} h ago (under {1} h)' -f $hours, $AgentIdleHours) }
    # 5. Not busy.
    return (Get-BusyReason $busy $Path -Agent)
}

$plans = New-Object System.Collections.Generic.List[string]

# git worktree remove, never --force, with core.longpaths set for that call only (#3190): a path past 260
# characters would otherwise fail part-way through the delete, after which git drops the admin dir anyway, so a
# retry could only fail ("not a working tree") and leave the folder half-removed. ok, and git's first line.
function Invoke-WorktreeRemove([string] $Path) {
    $out = @(Invoke-Git @('-c', 'core.longpaths=true', '-C', $repoDir, 'worktree', 'remove', $Path))
    $ok = ($LASTEXITCODE -eq 0)
    return [pscustomobject]@{ ok = $ok; first = "$(@($out | Where-Object { $_.Trim() })[0])" }
}

# When a worktree's git admin files last changed (MinValue when unknown), for the order of the helper cap.
function Get-AdminWrite([string] $Path) {
    $newest = [datetime]::MinValue
    $line = "$(Get-Content -LiteralPath (Join-Path $Path '.git') -TotalCount 1 -Encoding UTF8 -ErrorAction SilentlyContinue)"
    if ($line -notmatch '^gitdir:\s*(.+?)\s*$') { return $newest }
    $admin = $Matches[1].Replace('/', '\')
    if (-not [IO.Path]::IsPathRooted($admin)) { $admin = Join-Path $Path $admin }
    foreach ($f in 'HEAD', 'index', 'logs\HEAD') {
        $item = Get-Item -LiteralPath (Join-Path $admin $f) -Force -ErrorAction SilentlyContinue
        if ($item -and $item.LastWriteTimeUtc -gt $newest) { $newest = $item.LastWriteTimeUtc }
    }
    return $newest
}

$sweepAgents = $agentRoot -and -not $SkipAgentWorktrees -and ((-not $CargoOnly) -or $PSBoundParameters.ContainsKey('AgentWorktreesDir'))
# Helper worktrees (#3190): skipped by the same switches, so disk-watch's hourly dry run makes no gh call.
$sweepHelpers = (-not $SkipAgentWorktrees) -and ((-not $CargoOnly) -or $PSBoundParameters.ContainsKey('AgentWorktreesDir'))
# Each removable worktree: path, report category, and its own target folder (helpers only), or $null.
$removable = @()
# A run that scans no processes can't tell a busy worktree from an idle one.
if (($sweepAgents -or $sweepHelpers) -and -not $scanProcesses) { $script:procsUnknown = $true }
if ($sweepAgents) {
    foreach ($wt in @(Get-ChildItem -LiteralPath $agentRoot -Directory -Filter 'agent-*' -ErrorAction SilentlyContinue)) {
        $path = $wt.FullName.TrimEnd('\')
        # The main checkout and .claude\worktrees itself are never candidates; neither is a junction.
        if ($root -and [string]::Equals($path, $root.TrimEnd('\'), [StringComparison]::OrdinalIgnoreCase)) { continue }
        if (-not (Test-SweepPath $path)) { Add-Kept $path 'a junction or symlink, or outside the roots'; continue }
        $why = Get-AgentKeepReason $path
        if ($why) { Add-Kept $path $why } else { $removable += [pscustomobject]@{ path = $path; category = 'agent worktrees'; target = $null } }
    }
}
if ($sweepHelpers) {
    # Only helper-* and fixci-* (any case): never a seat worktree, qa-artifacts, sccache or a target folder.
    $helpers = @(Get-ChildItem -LiteralPath $worktrees -Directory -Force -ErrorAction SilentlyContinue |
            Where-Object { $_.Name -match '^(?i)(helper|fixci)-' })
    foreach ($h in $helpers) { [void]$helperTops.Add($h.FullName.TrimEnd('\')) }
    # The file checks cost no git or gh call, so they run on every helper and the cap counts only the rest:
    # a pile of junctions, stale or locked folders can't use up the cap run after run.
    $toCheck = @()
    foreach ($wt in $helpers) {
        $path = $wt.FullName.TrimEnd('\')
        if (-not (Test-SweepPath $path)) { Add-Kept $path 'a junction or symlink, or outside the roots'; continue }
        $why = Get-AgentKeepReason $path -Cheap
        if ($why) { Add-Kept $path $why } else { $toCheck += $wt }
    }
    # The longest since checked by a capped -Apply run first, then the least recently active, so the cap leaves the
    # newest (most likely still in use) for later and dirty or open-PR ones can't hold it for good.
    # .worktrees\.disk-sweep-helpers-checked holds "<name><TAB><UTC ticks>" for each one a capped run checked.
    $orderFile = Join-Path $worktrees '.disk-sweep-helpers-checked'
    $lastChecked = New-Object 'System.Collections.Generic.Dictionary[string,long]' ([StringComparer]::OrdinalIgnoreCase)
    foreach ($l in @(Get-Content -LiteralPath $orderFile -Encoding UTF8 -ErrorAction SilentlyContinue)) {
        $parts = "$l".Split("`t")
        [long] $ticks = 0
        if ($parts.Count -eq 2 -and $parts[0].Trim() -and [long]::TryParse($parts[1].Trim(), [ref] $ticks)) { $lastChecked[$parts[0].Trim()] = $ticks }
    }
    # One a capped run never checked counts as checked when it was last active: an old idle one goes ahead of
    # those checked since, and a new one (still in use, most likely) goes behind them, not ahead of every turn.
    $toCheck = @($toCheck | ForEach-Object { $_ | Add-Member -NotePropertyName adminWrite -NotePropertyValue (Get-AdminWrite $_.FullName) -Force -PassThru })
    $toCheck = @($toCheck | Sort-Object @{ Expression = { if ($lastChecked.ContainsKey($_.Name)) { $lastChecked[$_.Name] } else { $_.adminWrite.Ticks } } }, @{ Expression = { $_.adminWrite } }, Name)
    $cap = [Math]::Max(0, $HelperWorktreeCap)
    $waiting = [Math]::Max(0, $toCheck.Count - $cap)
    if ($waiting -gt 0) {
        # A dry run changes no turn, so only an -Apply run says who goes next.
        $next = if ($Apply) { '; the next -Apply run checks them first' } else { '' }
        $plans.Add("$waiting of $($toCheck.Count) helper worktrees not checked this run (cap $HelperWorktreeCap, -HelperWorktreeCap)$next")
        $all = $toCheck
        $toCheck = @($toCheck | Select-Object -First $cap)
    }
    $helperCutoff = [datetime]::UtcNow.AddHours(-$AgentIdleHours)
    foreach ($wt in $toCheck) {
        $path = $wt.FullName.TrimEnd('\')
        $why = Get-AgentKeepReason $path
        if ($why) { Add-Kept $path $why; continue }
        # Its own target folder: removed only with it. A junction is never followed (the cargo rules report it),
        # and one the idle-folder rule already took (or counted) needs nothing more.
        $target = Join-Path $worktrees ('target-' + $wt.Name)
        $tItem = Get-Item -LiteralPath $target -Force -ErrorAction SilentlyContinue
        if (-not $tItem -or -not $tItem.PSIsContainer -or (Test-Reparse $tItem) -or $wholeDone.Contains($target)) { $target = $null }
        if ($target) {
            # A build in the target is the helper's work too: busy or recently written, both stay.
            $tWhy = Get-BusyReason $busy $target -Agent
            if ($tWhy) { Add-Kept $path "its target folder target-$($wt.Name) is $tWhy"; continue }
            $tWrite = Get-CachedWrite $target
            if ($tWrite -gt $helperCutoff) {
                Add-Kept $path ('active: its target folder target-{0} written {1:0.0} h ago (under {2} h)' -f $wt.Name, ([datetime]::UtcNow - $tWrite).TotalHours, $AgentIdleHours)
                continue
            }
        }
        $removable += [pscustomobject]@{ path = $path; category = 'helper worktrees'; target = $target }
    }
    # Check times are written once the checks are done, and not in a run where gh failed: a helper kept as
    # "PR state unknown" had no real check, so it keeps its turn.
    if ($Apply -and -not $script:ghDown) {
        # Kept only while the cap leaves some waiting; a run that checks them all starts the turns afresh. Merged,
        # not replaced, and only for helpers still there.
        if ($waiting -gt 0) {
            $nowTicks = [datetime]::UtcNow.Ticks
            foreach ($wt in $toCheck) { $lastChecked[$wt.Name] = $nowTicks }
            $lines = @($all | Where-Object { $lastChecked.ContainsKey($_.Name) } | ForEach-Object { "$($_.Name)`t$($lastChecked[$_.Name])" })
            [IO.File]::WriteAllLines($orderFile, [string[]]$lines)
        } elseif (Test-Path -LiteralPath $orderFile -PathType Leaf) { Remove-Item -LiteralPath $orderFile -Force -ErrorAction SilentlyContinue }
    }
}
# gh failing for one branch means it may fail for any: no agent or helper worktree is removed this run.
if ($script:ghDown) {
    foreach ($r in $removable) { Add-Kept $r.path 'PR state unknown (gh failed)' }
    $removable = @()
}
if ($script:staleSeen) {
    foreach ($l in @(Invoke-Git @('-C', $repoDir, 'worktree', 'prune', '--dry-run', '--verbose'))) { if ($l.Trim()) { $plans.Add("prune --dry-run: $l") } }
}
foreach ($r in $removable) {
    $path = $r.path
    $m = Measure-Tree $path 60
    if ($m.reparse) { Add-Kept $path 'holds a junction or symlink, not followed or removed'; continue }
    # A junction below where the walk got to would never be seen: only a finished walk clears it.
    if (-not $m.complete) { Add-Kept $path 'junction check unfinished (over 60 s, or a folder that could not be listed)'; continue }
    $size = Format-GB $m.bytes
    $bytes = $m.bytes
    $tName = if ($r.target) { Split-Path $r.target -Leaf } else { '' }
    if (-not $Apply) {
        Add-Report $r.category $bytes
        $plans.Add("would remove $(Get-Label $path) ($size)")
        if ($r.target) {
            $tm = Measure-Tree $r.target 60
            if ($tm.reparse) { Add-Kept $r.target 'holds a junction or symlink, not followed or deleted' }
            elseif (-not $tm.complete) { Add-Kept $r.target 'junction check unfinished (over 60 s, or a folder that could not be listed)' }
            else {
                # The cargo rules above already counted their part of it.
                $tBytes = [Math]::Max(0.0, $tm.bytes - [double]$script:dryCounted[$r.target])
                Add-Report 'helper target folders' $tBytes
                $plans.Add("would remove $tName with it ($(Format-GB $tBytes))")
            }
        }
        continue
    }
    # The target first: a build that started in it keeps the worktree too.
    if ($r.target -and (Test-BusyNow $r.target -Agent)) { Add-Kept $path "its target folder $tName is busy"; continue }
    if (Test-BusyNow $path -Agent) { continue }
    # Never --force: git refuses a dirty or locked worktree once more. The branch stays.
    $res = Invoke-WorktreeRemove $path
    if (-not $res.ok) { Add-Kept $path "git worktree remove failed: $($res.first)"; continue }
    Add-Report $r.category $bytes
    $script:deleted += $bytes
    $plans.Add("removed $(Get-Label $path) ($size)")
    if ($r.target) {
        # Measured now: what the cargo rules above deleted in it is gone and already counted.
        $tm = Measure-Tree $r.target 60
        if ($tm.reparse) { Add-Kept $r.target 'holds a junction or symlink, not followed or deleted'; continue }
        if (-not $tm.complete) { Add-Kept $r.target 'junction check unfinished (over 60 s, or a folder that could not be listed)'; continue }
        if (-not (Test-SweepPath $r.target)) { Add-Kept $r.target 'outside the roots or behind a junction or symlink, not touched'; continue }
        try {
            Remove-Item -LiteralPath $r.target -Recurse -Force -ErrorAction Stop
            Add-Report 'helper target folders' $tm.bytes
            $script:deleted += $tm.bytes
            $plans.Add("removed $tName with it ($(Format-GB $tm.bytes))")
        } catch {
            $script:failures++
            Add-Kept $r.target "couldn't delete (in use?): $($_.Exception.Message)"
        }
    }
}

# --- 3. QA APKs ------------------------------------------------------------------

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
            $state = & $script:GhCmd pr view $pr --json state --jq .state 2>$null
            $prState[$pr] = if ($LASTEXITCODE -eq 0) { "$state".Trim() } else { 'UNKNOWN' }
        }
        if ($prState[$pr] -in 'MERGED', 'CLOSED') { Remove-Swept 'QA APKs (closed PRs)' $apks $qa }
    }
    if ($mainApks.Count -gt 1) {
        Remove-Swept 'QA APKs (older main)' @($mainApks | Sort-Object LastWriteTimeUtc -Descending | Select-Object -Skip 1) $qa
    }
}

# --- 3b. QA screenshots and logs, sccache ------------------------------------------

if ((-not $CargoOnly) -or $QaDir) {
    $qaOld = if ($QaDir) { $QaDir } else { Join-Path $worktrees 'qa-artifacts' }
    $qaCutoff = [datetime]::UtcNow.AddDays(-$QaKeepDays)
    # Only the files of a merged or closed PR (as the APK rule above), and of main-* and flow-* folders: an open
    # PR's screenshots stay at any age (the maintainer attaches them, qa-shots -Backfill posts them), and so
    # does a folder whose PR state can't be read, or one that is no PR's (rule 64, #474).
    if (-not $prState) { $prState = @{} }
    $old = @()
    foreach ($dir in (Get-ChildItem -LiteralPath $qaOld -Directory -ErrorAction SilentlyContinue)) {
        $dirOld = @(Get-FilesNoFollow $dir.FullName | Where-Object { $_.Extension -match '^\.(png|jpe?g|webp|gif|mp4|webm|mov|log|txt)$' -and $_.LastWriteTimeUtc -lt $qaCutoff })
        if ($dirOld.Count -eq 0) { continue }   # no gh call for a folder with nothing old
        if ($dir.Name -notlike 'main-*' -and $dir.Name -notlike 'flow-*') {
            if ($dir.Name -notmatch '^(\d+)(-|$)') { continue }
            $pr = $Matches[1]
            if (-not $prState.ContainsKey($pr)) {
                $state = & $script:GhCmd pr view $pr --json state --jq .state 2>$null
                $prState[$pr] = if ($LASTEXITCODE -eq 0) { "$state".Trim() } else { 'UNKNOWN' }
            }
            if ($prState[$pr] -notin 'MERGED', 'CLOSED') { continue }
        }
        $old += $dirOld
    }
    if ($old.Count -gt 0) { Remove-Swept 'QA screenshots/logs (old)' $old (Get-Normal $qaOld) }
}

if ((-not $CargoOnly) -or $SccacheDir) {
    $sc = Get-Normal $(if ($SccacheDir) { $SccacheDir } else { Join-Path $worktrees 'sccache' })
    if (Test-Path -LiteralPath $sc -PathType Container) {
        if (-not (Test-SweepPath $sc)) { $kept.Add("$sc`: outside the roots or behind a junction or symlink, not touched") }
        else {
            $files = @(Get-FilesNoFollow $sc | Sort-Object LastWriteTimeUtc)
            $left = 0.0
            foreach ($f in $files) { $left += [double]$f.Length }
            $cap = $SccacheCapGB * 1GB
            if ($left -gt $cap -and (-not $Apply -or -not (Test-BusyNow $sc))) {
                foreach ($f in $files) {
                    if ($left -le $cap) { break }
                    if (-not $Apply) { Add-Report 'sccache (over cap)' $f.Length; $left -= $f.Length; continue }
                    try {
                        Remove-Item -LiteralPath $f.FullName -Force -ErrorAction Stop
                        Add-Report 'sccache (over cap)' $f.Length
                        $script:deleted += $f.Length
                        $left -= $f.Length
                    } catch { $script:failures++ }
                }
            }
        }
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
foreach ($p in $plans) { Write-Output "  $p" }
foreach ($k in $kept) { Write-Output "  kept $k" }
Write-Output ('  {0,-24} {1,10}' -f 'total', (Format-GB $total))
if ($Apply -and $script:failures -gt 0) { Write-Output "  $($script:failures) item(s) couldn't be deleted (in use?); run again later." }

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
} finally {
    if ($null -ne $script:savedEncoding) { try { [Console]::OutputEncoding = $script:savedEncoding } catch {} }
}
