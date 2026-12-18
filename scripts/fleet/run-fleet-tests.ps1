<#
.SYNOPSIS
Runs the fleet script tests, each in its own process with a time limit (#1128), for ci.yml's fleet job.

.DESCRIPTION
Every `*.test.ps1` and `test-*.ps1` in -Dir runs as its own Windows PowerShell (powershell.exe) process,
one after another, in name order. Each prints "== <name>" first, then its own output (stdout and stderr
together, in order) as it's written (#1668), so a run cut off mid-test still shows what that test printed.
A test still running after -TimeoutSeconds (default 240, or its own "timeoutSeconds" in its time file, #2248) is killed with everything it started, reported as
"::error title=Fleet script tests::<name> timed out after <n> s", counted as failed, and the next test
runs. Each test runs in a job object of its own (#1668): when it ends, any process it left behind is
stopped and named in a warning, and a run stopped from outside takes its running test down with it.

The whole run also has a deadline, -DeadlineSeconds (default 780, inside the fleet job's 15-minute
timeout): each test's limit is cut to the time left, and tests that can't start before it are reported as
not run and counted as failed. So even several hangs end the run itself, with its summary and log, before
GitHub's job timeout kills it with neither. Before this, a hang ran to the job's timeout, GitHub kept no
log, and nobody could tell which test hung (#1122's ejection on 30 Nov).

-Shard and -Shards split the tests between parallel jobs (#1351, #2040), by measured time: one file per test
in test-times.d (in -Dir, or -TimesDir), named "<test file name>.json" and holding { "seconds": <n> }, gives
each file's seconds (#2127: one file each, so two PRs that add or retime different tests never conflict).
The files are dealt longest first, each to the shard with the least planned time so far (the lowest shard
number on a tie). A test without a usable time file (missing, or not a positive finite "seconds") weighs the
median of the usable ones, with one ::warning naming the file to add, so a new test is never assumed free; a
time file for a test that isn't there is ignored. With no usable time file at all, every test weighs
-DefaultSeconds (60), with one warning. The split is the same on every runner. A shard runs its files in name
order. Each file's own elapsed seconds are printed after its output ("-- <name> <n> s"), so the time files can
be refreshed from any run's log. -PlanOnly prints every shard's planned size and files, runs nothing and exits 0.

Progress (#2248): every -HeartbeatSeconds (60) of a running test the console gets ".. <name> still running, <n> s".
When $env:FLEET_PROGRESS_FILE is set, one line per event is appended to it and flushed: "start <name> <elapsed s>",
"tick <name> <n> s" every -TickSeconds (30), and "end <name> <n> s <ok|failed|timeout|deadline|error>". ci.yml uploads it as an
artifact with if: always(), so a cancelled job still leaves it. If the runner VM itself stops, nothing here can help.

Exit code: 0 when every test passed, 1 when any failed, timed out or didn't run (or none was found), with
the final "::error title=Fleet script tests::failed: <names>" line.

.EXAMPLE
scripts/fleet/run-fleet-tests.ps1
Runs every fleet test with the 5-minute limit and the 13-minute deadline.

.EXAMPLE
scripts/fleet/run-fleet-tests.ps1 -Shard 2 -Shards 2
Runs the second of two shards of the tests, split by the times in test-times.d.

Keeping the times honest (#2212): a PR that makes a test slower updates that test's file in test-times.d in the
same PR, from the "-- <test> <n> s" line of a CI run (the larger value seen). After each test with a recorded
time the run prints a ::warning when it took more than -DriftFactor (2) times that and more than
-DriftMinSeconds (20) over it, naming the test, both numbers and the file. When a shard's tests took more than
-ShardErrorSeconds (600) in all, it prints an ::error and writes it to the job's summary; the exit code is
not changed by either, so a slow run that passes still passes.

-CheckTimes (#2092) is prepush's check: it runs nothing, prints one "fleet-times:" line per shard planned over
-LimitSeconds (420: 70% of the 600 s a shard may take, #2305), and exits 1 on any. A test with no time file only warns (#2127): it is planned at the median.

-Only (#1588) runs just the named tests of -Dir (test file names, as an array or one comma-separated string), for
prepush-fleet-tests.ps1: each still gets its own process, time limit and job object. A name that isn't a test in
-Dir is an error naming it, and nothing runs. The shard plan is made over the selected tests only.

Over-recorded (#2346): the same check also warns when a passing test's record is more than -DriftFactor times what it took
and more than -DriftMinSeconds above it ("recorded <n> s, took <m> s"), since a too-high record wastes shard room.

-Record (#2346) runs the selected shard's tests as normal and then writes each passing test's measured seconds
(rounded up, at least 1) to its file in the times folder as { "seconds": <n> }, keeping "timeoutSeconds" and any other
key already there, as UTF-8 without a BOM, through a temp file and a move. A bad or non-object file is replaced. A failed,
timed-out or errored test's file is never touched; a file that can't be written is a ::warning and the run goes on.
The values are from this machine, which may be loaded: where CI's recent values are larger, keep the larger. It is an
error with -PlanOnly or -CheckTimes (nothing runs). A value in test-times.d must come from a run, never a guess.

Git's per-repository variables (GIT_DIR, GIT_INDEX_FILE and the rest of `git rev-parse --local-env-vars`, GIT_CONFIG_*)
are removed from this process before any test starts (#2392, git-clean-env.ps1), so no test sees a hook's.

.EXAMPLE
scripts/fleet/run-fleet-tests.ps1 -Record
Runs every test and records each passing test's measured seconds in test-times.d.

.EXAMPLE
scripts/fleet/run-fleet-tests.ps1 -CheckTimes -Shards 5
Fails when the 5-shard plan is over 420 s; warns for each test with no file in test-times.d.

.EXAMPLE
scripts/fleet/run-fleet-tests.ps1 -PlanOnly -Shards 5
Prints each shard's planned seconds and files.
#>
[CmdletBinding()]
param(
    # Default: this script's folder (set below: Windows PowerShell leaves $PSScriptRoot empty in a param default).
    [string] $Dir = '',
    [int] $TimeoutSeconds = 240,
    [int] $DeadlineSeconds = 780,
    [int] $Shard = 1,
    [int] $Shards = 1,
    # The folder of measured seconds, one "<test file name>.json" per test (#2127); default <Dir>/test-times.d.
    [string] $TimesDir = '',
    # The weight of every file when no test has a usable time file.
    [int] $DefaultSeconds = 60,
    [switch] $PlanOnly,
    # #1588: run only these test file names (a comma-separated string is split; -File passes an array as one string).
    [string[]] $Only = @(),
    # Prepush's check (#2092): run nothing; exit 1 when a shard's planned seconds are over -LimitSeconds.
    [switch] $CheckTimes,
    # #2346: after the run, write each passing test's measured seconds to its time file.
    [switch] $Record,
    # 70% of the 600 s -ShardErrorSeconds (#2305): a runner 40% slower than the recorded times still ends inside it, and one
    # twice as slow still ends inside the 780 s deadline. A plan at 98% of 600 s let one slow runner reach the deadline.
    [int] $LimitSeconds = 420,
    # Drift (#2212): a test that ran over -DriftFactor times its recorded seconds and over -DriftMinSeconds above
    # them gets a ::warning to update its time file; a shard whose tests took over -ShardErrorSeconds in all is an ::error.
    [double] $DriftFactor = 2,
    [int] $DriftMinSeconds = 20,
    [int] $ShardErrorSeconds = 600,
    # Progress (#2248): a "still running" line on the console every -HeartbeatSeconds, and, when $env:FLEET_PROGRESS_FILE
    # is set, a flushed line per start, end and every -TickSeconds of a running test, so a hang leaves a trace.
    [int] $HeartbeatSeconds = 60,
    [int] $TickSeconds = 30
)
$ErrorActionPreference = 'Stop'
# No test sees git's per-repository variables (#2392): a pre-push hook exports GIT_DIR and GIT_INDEX_FILE, and a test
# that makes a throwaway repository would otherwise write to the pusher's. Each test process inherits this one's.
. (Join-Path $PSScriptRoot 'git-clean-env.ps1')
$null = Clear-GitEnv
# The hook's own MAILCRANE_PREPUSH_* variables (REFS, HOOK, FORCE, SKIP_CLIPPY, ...) are not set in CI either: a test
# that reads them (prepush-clippy.test.ps1) must start without them, whatever the pusher's shell holds.
foreach ($name in @([Environment]::GetEnvironmentVariables().Keys | Where-Object { $_ -match '^MAILCRANE_PREPUSH_' })) {
    [Environment]::SetEnvironmentVariable($name, $null)
}
if (-not $Dir) { $Dir = $PSScriptRoot }
if (-not (Test-Path -LiteralPath $Dir -PathType Container)) {
    Write-Host "::error title=Fleet script tests::no fleet test folder at $Dir"
    exit 1
}
if ($Shards -lt 1 -or $Shard -lt 1 -or $Shard -gt $Shards) {
    Write-Host "::error title=Fleet script tests::-Shard $Shard of -Shards $Shards isn't a shard"
    exit 1
}
if ($Record -and ($PlanOnly -or $CheckTimes)) {
    Write-Host "::error title=Fleet script tests::-Record with -PlanOnly or -CheckTimes: nothing ran, so there is nothing to record"
    exit 1
}
$all = @(Get-ChildItem -LiteralPath $Dir -File |
        Where-Object { $_.Name -like '*.test.ps1' -or $_.Name -like 'test-*.ps1' } |
        Sort-Object Name -Culture '')
if ($all.Count -eq 0) {
    # A wrong folder must not pass as "0 tests passed" (#1139 self-review).
    Write-Host "::error title=Fleet script tests::no fleet test scripts found in $Dir"
    exit 1
}
$Only = @($Only | ForEach-Object { "$_" -split ',' } | ForEach-Object { $_.Trim() } | Where-Object { $_ })
if ($Only.Count -gt 0) {
    $known = @($all | ForEach-Object { $_.Name })
    $unknown = @($Only | Where-Object { $known -cnotcontains $_ } | Select-Object -Unique)
    if ($unknown.Count -gt 0) {
        Write-Host "::error title=Fleet script tests::-Only names no test in ${Dir}: $($unknown -join ', ')"
        exit 1
    }
    $all = @($all | Where-Object { $Only -ccontains $_.Name })
}
# Split by measured time (#2040, #2127). Each test's seconds come from <TimesDir>/<name>.json, { "seconds": <n> },
# matched by exact name. A file that is missing, unreadable, not a JSON object, or whose "seconds" isn't a positive
# finite number (0, negative, a string, null, absent) counts as no file: that test weighs the median of the usable
# ones, with a warning. With none usable, every test weighs -DefaultSeconds, with one warning.
if (-not $TimesDir) { $TimesDir = Join-Path $Dir 'test-times.d' }
$timeFiles = New-Object 'Collections.Generic.HashSet[string]' ([StringComparer]::Ordinal)
if (Test-Path -LiteralPath $TimesDir -PathType Container) {
    foreach ($tf in @(Get-ChildItem -LiteralPath $TimesDir -File -Filter '*.json')) { [void]$timeFiles.Add($tf.Name) }
}
$times = New-Object 'Collections.Generic.Dictionary[string,double]' ([StringComparer]::Ordinal)
$timeouts = New-Object 'Collections.Generic.Dictionary[string,double]' ([StringComparer]::Ordinal)
foreach ($f in $all) {
    $name = "$($f.Name).json"
    if (-not $timeFiles.Contains($name)) { continue }
    try {
        $text = Get-Content -LiteralPath (Join-Path $TimesDir $name) -Raw -Encoding UTF8
        # Only an object: Windows PowerShell 5.1 and pwsh unwrap arrays differently, so check the text itself.
        if ($null -eq $text -or $text.TrimStart([char]0xFEFF, ' ', "`t", "`r", "`n") -notmatch '^\{') { continue }
        $json = ConvertFrom-Json -InputObject $text
        if ($json -isnot [Management.Automation.PSCustomObject]) { continue }
        # A per-file limit (#2248): a positive finite "timeoutSeconds"; anything else means the -TimeoutSeconds default.
        $tp = $json.PSObject.Properties['timeoutSeconds']
        if ($null -ne $tp) {
            $tv = $tp.Value
            if (($tv -is [int] -or $tv -is [long] -or $tv -is [double] -or $tv -is [decimal]) -and $tv -gt 0 -and
                -not [double]::IsInfinity([double]$tv) -and -not [double]::IsNaN([double]$tv)) {
                $timeouts[$f.Name] = [double]$tv
            }
        }
        $prop = $json.PSObject.Properties['seconds']
        if ($null -eq $prop) { continue }
        $v = $prop.Value
        if (($v -is [int] -or $v -is [long] -or $v -is [double] -or $v -is [decimal]) -and $v -gt 0 -and
            -not [double]::IsInfinity([double]$v) -and -not [double]::IsNaN([double]$v)) {
            $times[$f.Name] = [double]$v
        }
    } catch {
        # Bad JSON or an unreadable file: no file.
    }
}
$fallback = [double]$DefaultSeconds
if ($times.Count -eq 0) {
    Write-Host "::warning title=Fleet script tests::no usable time file in $TimesDir`: every test weighs the same $DefaultSeconds s"
} else {
    $sorted = @($times.Values | Sort-Object)
    $mid = [int][math]::Floor($sorted.Count / 2)
    $fallback = if ($sorted.Count % 2 -eq 1) { $sorted[$mid] } else { ($sorted[$mid - 1] + $sorted[$mid]) / 2 }
    foreach ($f in $all) {
        if ($times.ContainsKey($f.Name)) { continue }
        Write-Host "::warning title=Fleet script tests::$($f.Name) has no usable time file, so it is planned at the median, $([math]::Round($fallback)) s. Add scripts/fleet/test-times.d/$($f.Name).json holding { `"seconds`": <n> }, with the seconds it prints when run (`"-- $($f.Name) <n> s`")."
    }
}
$weight = @{}
foreach ($f in $all) { $weight[$f.Name] = if ($times.ContainsKey($f.Name)) { $times[$f.Name] } else { $fallback } }
# Longest first, ties by name in the invariant culture; each to the shard with the least so far (lowest on a tie).
$order = @($all | Sort-Object @{ Expression = { $weight[$_.Name] }; Descending = $true }, @{ Expression = { $_.Name } } -Culture '')
$load = New-Object 'double[]' $Shards
$count = New-Object 'int[]' $Shards
$shardOf = @{}
foreach ($f in $order) {
    $best = 0
    for ($i = 1; $i -lt $Shards; $i++) { if ($load[$i] -lt $load[$best]) { $best = $i } }
    $shardOf[$f.Name] = $best + 1
    $load[$best] += $weight[$f.Name]
    $count[$best]++
}
for ($i = 0; $i -lt $Shards; $i++) {
    Write-Host "shard $($i + 1) of ${Shards}: $($count[$i]) files, about $([math]::Round($load[$i])) s by the times file"
}
if ($CheckTimes) {
    $problems = 0
    for ($i = 0; $i -lt $Shards; $i++) {
        if ($load[$i] -gt $LimitSeconds) {
            $problems++
            Write-Host "fleet-times: shard $($i + 1) is planned at $([math]::Round($load[$i])) s, over the $LimitSeconds s limit: CI's fleet job would fail. Shorten a test or fix its time file."
        }
    }
    if ($problems -gt 0) { exit 1 }
    Write-Host "fleet-times: ok ($($all.Count) files, $Shards shard(s), at most $([math]::Round(($load | Measure-Object -Maximum).Maximum)) s)"
    exit 0
}
if ($PlanOnly) {
    foreach ($f in $all) { Write-Host "plan: shard $($shardOf[$f.Name]) $($f.Name) $([math]::Round($weight[$f.Name])) s" }
    exit 0
}
# In name order (the invariant culture's, the same on every runner).
$tests = @($all | Where-Object { $shardOf[$_.Name] -eq $Shard })
if ($tests.Count -eq 0) {
    # More shards than tests: a shard that ran nothing must not pass either.
    Write-Host "::error title=Fleet script tests::shard $Shard of $Shards has no tests ($($all.Count) in $Dir)"
    exit 1
}
# The fleet scripts target Windows PowerShell 5.1, whatever runs this script.
$exe = (Get-Command powershell.exe -ErrorAction Stop).Source
$cmd = (Get-Command cmd.exe -ErrorAction Stop).Source
# One encoding for the whole run: the tests share this console, and one that switches its code page (pr-sweep's
# -Report sets UTF-8) would leave the rest decoded with a stale one. UTF-8 for the console and the reads alike.
[Console]::OutputEncoding = New-Object Text.UTF8Encoding $false
$encoding = [Console]::OutputEncoding

# Each test runs in a Windows job object of its own (#1668), so all it started can be stopped at once, the
# processes it left behind included. taskkill /T, used before, walks parent ids, which Windows reuses: it can
# miss a process whose parent has already exited and kill an unrelated one whose recorded parent id was
# reused, such as the Actions runner. The job also dies with this script (kill on close), so a run that's
# stopped from outside leaves no test running. The test starts suspended and joins the job before it runs,
# and it inherits no handle from this script, so nothing it leaves behind keeps the step's output pipe open.
Add-Type -TypeDefinition @'
using System;
using System.ComponentModel;
using System.Runtime.InteropServices;
using System.Text;

public sealed class FleetTestProcess : IDisposable {
    [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
    struct StartupInfo {
        public int cb; public string reserved, desktop, title;
        public int x, y, xSize, ySize, xChars, yChars, fill, flags;
        public short showWindow, reserved2; public IntPtr reserved3, stdIn, stdOut, stdErr;
    }
    [StructLayout(LayoutKind.Sequential)]
    struct ProcessInfo { public IntPtr process, thread; public int processId, threadId; }
    [StructLayout(LayoutKind.Sequential)]
    struct BasicLimit {
        public long perProcessUserTime, perJobUserTime; public int flags;
        public UIntPtr minWorkingSet, maxWorkingSet; public int activeProcessLimit;
        public UIntPtr affinity; public int priorityClass, schedulingClass;
    }
    [StructLayout(LayoutKind.Sequential)]
    struct ExtendedLimit {
        public BasicLimit basic; public ulong io1, io2, io3, io4, io5, io6;
        public UIntPtr processMemory, jobMemory, peakProcessMemory, peakJobMemory;
    }
    [StructLayout(LayoutKind.Sequential)]
    struct Accounting {
        public long user, kernel, periodUser, periodKernel;
        public int pageFaults, totalProcesses, activeProcesses, terminatedProcesses;
    }
    [DllImport("kernel32.dll", SetLastError = true, CharSet = CharSet.Unicode)]
    static extern IntPtr CreateJobObject(IntPtr attributes, string name);
    [DllImport("kernel32.dll", SetLastError = true)]
    static extern bool SetInformationJobObject(IntPtr job, int infoClass, ref ExtendedLimit info, int length);
    [DllImport("kernel32.dll", SetLastError = true)]
    static extern bool QueryInformationJobObject(IntPtr job, int infoClass, out Accounting info, int length, IntPtr returned);
    [DllImport("kernel32.dll", SetLastError = true)]
    static extern bool AssignProcessToJobObject(IntPtr job, IntPtr process);
    [DllImport("kernel32.dll", SetLastError = true)]
    static extern bool TerminateJobObject(IntPtr job, uint exitCode);
    [DllImport("kernel32.dll", SetLastError = true, CharSet = CharSet.Unicode)]
    static extern bool CreateProcess(string application, StringBuilder commandLine, IntPtr processAttributes,
        IntPtr threadAttributes, bool inheritHandles, uint flags, IntPtr environment, string directory,
        ref StartupInfo startup, out ProcessInfo info);
    [DllImport("kernel32.dll", SetLastError = true)]
    static extern uint ResumeThread(IntPtr thread);
    [DllImport("kernel32.dll", SetLastError = true)]
    static extern bool TerminateProcess(IntPtr process, uint exitCode);
    [DllImport("kernel32.dll", SetLastError = true)]
    static extern uint WaitForSingleObject(IntPtr handle, uint milliseconds);
    [DllImport("kernel32.dll", SetLastError = true)]
    static extern bool GetExitCodeProcess(IntPtr process, out uint exitCode);
    [DllImport("kernel32.dll", SetLastError = true)]
    static extern bool CloseHandle(IntPtr handle);

    const uint CreateSuspended = 0x4;
    const int KillOnJobClose = 0x2000;
    IntPtr job, process;

    public int Id { get; private set; }

    public FleetTestProcess(string commandLine, string directory) {
        job = CreateJobObject(IntPtr.Zero, null);
        if (job == IntPtr.Zero) throw new Win32Exception();
        var limit = new ExtendedLimit();
        limit.basic.flags = KillOnJobClose;
        if (!SetInformationJobObject(job, 9, ref limit, Marshal.SizeOf(typeof(ExtendedLimit)))) Fail();
        var startup = new StartupInfo();
        startup.cb = Marshal.SizeOf(typeof(StartupInfo));
        ProcessInfo info;
        if (!CreateProcess(null, new StringBuilder(commandLine), IntPtr.Zero, IntPtr.Zero, false, CreateSuspended,
                IntPtr.Zero, directory, ref startup, out info)) Fail();
        process = info.process;
        Id = info.processId;
        if (!AssignProcessToJobObject(job, process)) {
            var error = new Win32Exception();
            TerminateProcess(process, 1);
            CloseHandle(info.thread);
            Dispose();
            throw error;
        }
        if (ResumeThread(info.thread) == 0xFFFFFFFF) {
            var error = new Win32Exception();
            TerminateJobObject(job, 1);
            CloseHandle(info.thread);
            Dispose();
            throw error;
        }
        CloseHandle(info.thread);
    }

    void Fail() {
        var error = new Win32Exception();
        Dispose();
        throw error;
    }

    // Whether the test's own process (cmd) ended within the time given.
    public bool WaitForExit(int milliseconds) {
        uint result = WaitForSingleObject(process, (uint)milliseconds);
        if (result == 0xFFFFFFFF) throw new Win32Exception();
        return result == 0;
    }

    public int ExitCode {
        get { uint code; return GetExitCodeProcess(process, out code) ? (int)code : -1; }
    }

    // How many of the job's processes are still running: after the test's own process ended, the ones it left.
    public int Running {
        get {
            Accounting a;
            return QueryInformationJobObject(job, 1, out a, Marshal.SizeOf(typeof(Accounting)), IntPtr.Zero) ? a.activeProcesses : -1;
        }
    }

    // Stops every process in the job, however it was started and whether or not its parent is still running.
    // Whether Windows took the order; the processes end a moment later (Running counts them down).
    public bool Kill() { return TerminateJobObject(job, 1); }

    public void Dispose() {
        if (process != IntPtr.Zero) { CloseHandle(process); process = IntPtr.Zero; }
        if (job != IntPtr.Zero) { CloseHandle(job); job = IntPtr.Zero; }
    }
}
'@

# Opens the output file for reading while the test's processes still write it (and one that outlived the test
# may hold it open): shared for writing and deleting, so neither the open nor the reads throw for that. $null
# when it can't be opened.
function Open-Output([string] $Path) {
    try {
        $stream = New-Object IO.FileStream($Path, [IO.FileMode]::Open, [IO.FileAccess]::Read, ([IO.FileShare]::ReadWrite -bor [IO.FileShare]::Delete))
        return [pscustomobject]@{ Stream = $stream; Reader = (New-Object IO.StreamReader($stream, $encoding)); Pending = ''; Failed = $false }
    } catch {
        return $null
    }
}

# Prints the whole lines the test has written since the last call, as written (blank lines kept), and keeps a
# line still being written for the next call. -Final prints that unfinished line too, if there is one. A read
# that fails marks the output as unreadable (the test then fails by name) rather than ending the run.
function Write-NewOutput($Output, [switch] $Final) {
    if ($Output.Failed) { return }
    try {
        $new = $Output.Reader.ReadToEnd()
    } catch {
        $Output.Failed = $true
        return
    }
    $lines = ($Output.Pending + $new) -split "`r?`n"
    $Output.Pending = $lines[-1]
    for ($i = 0; $i -lt $lines.Count - 1; $i++) { Write-Host $lines[$i] }
    if ($Final -and $Output.Pending) {
        Write-Host $Output.Pending
        $Output.Pending = ''
    }
}
# The progress file (#2248): one flushed line per event, so a run whose console stream is lost still shows where it
# stopped. Only this script's own lines, never a test's output. An unwritable path warns once and is dropped: the
# run never fails because of its own bookkeeping.
$progressFile = $env:FLEET_PROGRESS_FILE
if ($progressFile -and -not $PlanOnly -and -not $CheckTimes) {
    # A fresh file per run, so a re-run on the same path doesn't mix two runs' lines.
    try { [IO.File]::WriteAllText($progressFile, '', (New-Object Text.UTF8Encoding $false)) } catch { }
}
function Write-Progress-Line([string] $Line) {
    if (-not $script:progressFile) { return }
    try {
        [IO.File]::AppendAllText($script:progressFile, "$Line`n", (New-Object Text.UTF8Encoding $false))
    } catch {
        Write-Host "::warning title=Fleet script tests::can't write the progress file $($script:progressFile): $($_.Exception.Message)"
        $script:progressFile = $null
    }
}
# Writes { "seconds": <n> } for one test (#2346), keeping the other keys of a readable object file (timeoutSeconds
# included). A temp name in the same folder, then a move, so a failed write leaves the old file whole. A failure
# warns and returns: the run never fails because of its bookkeeping.
function Save-Time([string] $Name, [double] $Seconds) {
    $file = Join-Path $TimesDir $Name
    $tmp = "$file.tmp"
    try {
        $keep = [ordered]@{}
        if (Test-Path -LiteralPath $file -PathType Leaf) {
            try {
                $text = Get-Content -LiteralPath $file -Raw -Encoding UTF8
                if ($null -ne $text -and $text.TrimStart([char]0xFEFF, ' ', "`t", "`r", "`n") -match '^\{') {
                    $old = ConvertFrom-Json -InputObject $text
                    if ($old -is [Management.Automation.PSCustomObject]) {
                        foreach ($pr in $old.PSObject.Properties) { if ($pr.Name -ine 'seconds') { $keep[$pr.Name] = $pr.Value } }
                    }
                }
            } catch { $keep = [ordered]@{} }
        }
        $n = [int][math]::Max(1, [math]::Ceiling($Seconds))
        $was = $script:times[$Name -replace '\.json$', '']
        if ($was -and $was -gt 2 * $n) { Write-Host "note: $Name was $([math]::Round($was)) s and is now $n s; if CI's recent values are larger, keep the larger" }
        $parts = @("`"seconds`": $n")
        foreach ($k in $keep.Keys) { $parts += "$(ConvertTo-Json -InputObject ([string]$k) -Compress): $(ConvertTo-Json -InputObject $keep[$k] -Compress -Depth 10)" }
        New-Item -ItemType Directory -Force -Path $TimesDir | Out-Null
        # Move-Item -Force replaces a read-only file on Windows: refuse it here, so the file stays as it was.
        if ((Test-Path -LiteralPath $file -PathType Leaf) -and (Get-Item -LiteralPath $file).IsReadOnly) { throw 'the file is read-only' }
        [IO.File]::WriteAllText($tmp, "{ $($parts -join ', ') }`n", (New-Object Text.UTF8Encoding $false))
        Move-Item -LiteralPath $tmp -Destination $file -Force
        Write-Host "recorded $Name $n s"
    } catch {
        Write-Host "::warning title=Fleet script tests::couldn't record $Name (write failed): $($_.Exception.Message)"
        Remove-Item -LiteralPath $tmp -Force -ErrorAction SilentlyContinue
    }
}
$clock = [Diagnostics.Stopwatch]::StartNew()
$failed = @()
$ranSeconds = 0.0
foreach ($t in $tests) {
    Write-Host "== $($t.Name)"
    $watch = $null
    $left = [int]($DeadlineSeconds - $clock.Elapsed.TotalSeconds)
    if ($left -lt 5) {
        Write-Host "::error title=Fleet script tests::$($t.Name) didn't run: the run's $DeadlineSeconds s deadline was reached"
        $failed += $t.Name
        continue
    }
    $ownLimit = if ($timeouts.ContainsKey($t.Name)) { $timeouts[$t.Name] } else { $TimeoutSeconds }
    $limit = [math]::Min($ownLimit, $left)
    # A % in a path would be expanded by cmd even in quotes: such a test is refused by name, never run wrongly.
    if ($t.FullName.Contains('%')) {
        Write-Host "::error title=Fleet script tests::$($t.Name) can't run: its path has a '%'"
        $failed += $t.Name
        continue
    }
    $out = [IO.Path]::GetTempFileName()
    $output = $null
    $timedOut = $false
    # What the progress file's end line says: set at each outcome below; 'error' if nothing classified the test.
    $state = 'error'
    $p = $null
    try {
        # Its own process, so a hang can be ended without ending this one. Through cmd, so stdout and stderr
        # land in one file in the order written, and stdin is NUL (nothing is inherited from this script).
        # The file is printed as it grows (#1668): when a test hangs, or the job dies around this script, the
        # log still has what the test printed so far. In this script's folder, as Start-Process ran it before.
        $p = New-Object FleetTestProcess -ArgumentList @(
            "`"$cmd`" /d /s /c `"`"$exe`" -NoProfile -ExecutionPolicy Bypass -File `"$($t.FullName)`" < NUL > `"$out`" 2>&1`"",
            (Get-Location -PSProvider FileSystem).ProviderPath)
        $watch = [Diagnostics.Stopwatch]::StartNew()
        $timedOut = $false
        $nextBeat = $HeartbeatSeconds
        $nextTick = $TickSeconds
        Write-Progress-Line "start $($t.Name) $([math]::Round($clock.Elapsed.TotalSeconds)) s"
        while (-not $p.WaitForExit(500)) {
            $el = $watch.Elapsed.TotalSeconds
            if ($TickSeconds -gt 0 -and $el -ge $nextTick) {
                Write-Progress-Line "tick $($t.Name) $([math]::Round($el)) s"
                $nextTick += $TickSeconds
            }
            if ($HeartbeatSeconds -gt 0 -and $el -ge $nextBeat) {
                Write-Host ".. $($t.Name) still running, $([math]::Round($el)) s"
                $nextBeat += $HeartbeatSeconds
            }
            if (-not $output) { $output = Open-Output $out }
            if ($output) { Write-NewOutput $output }
            if ($watch.Elapsed.TotalSeconds -ge $limit) {
                $timedOut = $true
                break
            }
        }
        # Whatever is still running in its job: everything, after a timeout; what it left behind, otherwise.
        # A helper may still be closing (heavy.ps1's watchdog polls every 2 s), so 5 s are allowed for that.
        $leftBehind = 0
        if (-not $timedOut) {
            for ($i = 0; $i -lt 50 -and ($leftBehind = $p.Running) -gt 0; $i++) { Start-Sleep -Milliseconds 100 }
        }
        $killed = $p.Kill()
        for ($i = 0; $i -lt 100 -and $p.Running -ne 0; $i++) { Start-Sleep -Milliseconds 100 }
        if (-not $killed -or $p.Running -ne 0) {
            Write-Host "::warning title=Fleet script tests::$($t.Name)'s processes hadn't all ended 10 s after the kill"
        } elseif ($leftBehind -gt 0) {
            Write-Host "::warning title=Fleet script tests::$($t.Name) left $leftBehind process(es) running; stopped them"
        }
        # The rest of the output, its last line included.
        if (-not $output) { $output = Open-Output $out }
        if (-not $output) {
            Write-Host "::error title=Fleet script tests::$($t.Name)'s output couldn't be read"
            $failed += $t.Name
            $state = 'failed'
            continue
        }
        Write-NewOutput $output -Final
        if ($output.Failed) {
            Write-Host "::error title=Fleet script tests::$($t.Name)'s output couldn't be read"
            $failed += $t.Name
            $state = 'failed'
        } elseif ($timedOut -and $limit -lt $ownLimit) {
            # Cut short by the run's deadline, not by its own limit: not necessarily this test's fault.
            Write-Host "::error title=Fleet script tests::$($t.Name) stopped at the run's $DeadlineSeconds s deadline (after $limit s)"
            $failed += $t.Name
            $state = 'deadline'
        } elseif ($timedOut) {
            Write-Host "::error title=Fleet script tests::$($t.Name) timed out after $limit s"
            $failed += $t.Name
            $state = 'timeout'
        } elseif ($p.ExitCode -ne 0) {
            $failed += $t.Name
            $state = 'failed'
        } else {
            $state = 'ok'
        }
    } catch {
        # Windows refused to start, wait on or stop the test: that test fails by name, and the run goes on.
        Write-Host "::error title=Fleet script tests::$($t.Name) couldn't be run: $($_.Exception.Message)"
        $failed += $t.Name
        $state = 'error'
    } finally {
        if ($watch) {
            $secs = $watch.Elapsed.TotalSeconds
            Write-Progress-Line "end $($t.Name) $([math]::Round($secs)) s $state"
            $ranSeconds += $secs
            Write-Host "-- $($t.Name) $([math]::Round($secs)) s"
            # Drift (#2212): a test with a recorded time that now takes much longer. A test with no entry has
            # the median warning above, not this one, and the floor keeps a busy runner's small blips quiet.
            if ($times.ContainsKey($t.Name) -and $failed -notcontains $t.Name) {
                $rec = $times[$t.Name]
                # The other side (#2346): a record far above the measured time wastes shard room. Skipped under
                # -Record, which is about to replace it.
                if (-not $Record -and $rec -gt $DriftFactor * $secs -and ($rec - $secs) -gt $DriftMinSeconds) {
                    Write-Host "::warning title=Fleet script tests::$($t.Name) recorded $([math]::Round($rec)) s, took $([math]::Round($secs)) s: update scripts/fleet/test-times.d/$($t.Name).json to { `"seconds`": $([math]::Max(1, [math]::Ceiling($secs))) } so the shards stay balanced"
                }
                if ($secs -gt $DriftFactor * $rec -and ($secs - $rec) -gt $DriftMinSeconds) {
                    Write-Host "::warning title=Fleet script tests::$($t.Name) took $([math]::Round($secs)) s, recorded $([math]::Round($rec)) s: update scripts/fleet/test-times.d/$($t.Name).json to { `"seconds`": $([math]::Round($secs)) } so the shards stay balanced"
                }
            }
        }
        if ($Record -and $state -eq 'ok' -and $watch) { Save-Time "$($t.Name).json" $secs }
        if ($p) { $p.Dispose() }
        if ($output) { $output.Stream.Dispose() }
        Remove-Item -LiteralPath $out -Force -ErrorAction SilentlyContinue
    }
}
if ($ranSeconds -gt $ShardErrorSeconds) {
    # Well before the 780 s deadline (#2212): the shard is flagged in the job's summary, though the tests passed.
    $msg = "shard $Shard of $Shards took $([math]::Round($ranSeconds)) s, over $ShardErrorSeconds s: refresh scripts/fleet/test-times.d from this run's '-- <test> <n> s' lines (or add a shard) before it reaches the $DeadlineSeconds s deadline"
    Write-Host "::error title=Fleet script tests::$msg"
    if ($env:GITHUB_STEP_SUMMARY) {
        try { Add-Content -LiteralPath $env:GITHUB_STEP_SUMMARY -Value "### Fleet script tests`n`n$msg" -Encoding UTF8 } catch { }
    }
}
if ($Record) {
    Write-Host "-Record wrote the seconds measured on this machine into $TimesDir; where CI's recent values for a test are larger, keep the larger (test-times.d/README.md)."
}
if ($failed.Count -gt 0) {
    Write-Host "::error title=Fleet script tests::failed: $($failed -join ', ')"
    exit 1
}
$of = if ($Shards -gt 1) { " (shard $Shard of $Shards, $($all.Count) in all)" } else { '' }
Write-Host "$($tests.Count) fleet test scripts passed$of"
exit 0
