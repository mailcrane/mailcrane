<#
.SYNOPSIS
Runs the fleet script tests, each in its own process with a time limit (#1128), for ci.yml's fleet job.

.DESCRIPTION
Every `*.test.ps1` and `test-*.ps1` in -Dir runs as its own Windows PowerShell (powershell.exe) process,
one after another, in name order. Each prints "== <name>" first, then its own output (stdout and stderr
together, in order) as it's written (#1668), so a run cut off mid-test still shows what that test printed.
A test still running after -TimeoutSeconds (default 300) is killed with everything it started, reported as
"::error title=Fleet script tests::<name> timed out after <n> s", counted as failed, and the next test
runs. Each test runs in a job object of its own (#1668): when it ends, any process it left behind is
stopped and named in a warning, and a run stopped from outside takes its running test down with it.

The whole run also has a deadline, -DeadlineSeconds (default 780, inside the fleet job's 15-minute
timeout): each test's limit is cut to the time left, and tests that can't start before it are reported as
not run and counted as failed. So even several hangs end the run itself, with its summary and log, before
GitHub's job timeout kills it with neither. Before this, a hang ran to the job's timeout, GitHub kept no
log, and nobody could tell which test hung (#1122's ejection on 30 Nov).

-Shard and -Shards split the tests between parallel jobs (#1351, #2040), by measured time: test-times.json
(in -Dir, or -TimesFile) gives each file's seconds, and the files are dealt longest first, each to the shard
with the least planned time so far (the lowest shard number on a tie). A file without a usable entry weighs
-DefaultSeconds (60), so a new test is never assumed free; an entry for a file that isn't there is ignored; a
missing or malformed times file gives a ::warning and every file the same weight. The split is the same on
every runner. A shard runs its files in name order. Each file's own elapsed seconds are printed after its
output ("-- <name> <n> s"), so the times file can be refreshed from any run's log. -PlanOnly prints every
shard's planned size and files, runs nothing and exits 0.

Exit code: 0 when every test passed, 1 when any failed, timed out or didn't run (or none was found), with
the final "::error title=Fleet script tests::failed: <names>" line.

.EXAMPLE
scripts/fleet/run-fleet-tests.ps1
Runs every fleet test with the 5-minute limit and the 13-minute deadline.

.EXAMPLE
scripts/fleet/run-fleet-tests.ps1 -Shard 2 -Shards 2
Runs the second of two shards of the tests, split by the times in test-times.json.

-CheckTimes (#2092) is prepush's check: it runs nothing, prints one "fleet-times:" line per missing entry (with the
line to add) and per shard planned over -LimitSeconds (600), and exits 1 on any. -Files (comma-separated names)
limits the missing-entry check to the files a branch adds.

.EXAMPLE
scripts/fleet/run-fleet-tests.ps1 -CheckTimes -Shards 3 -Files new.test.ps1
Fails when new.test.ps1 has no entry in test-times.json, or the 3-shard plan is over 600 s.

.EXAMPLE
scripts/fleet/run-fleet-tests.ps1 -PlanOnly -Shards 4
Prints each shard's planned seconds and files.
#>
[CmdletBinding()]
param(
    # Default: this script's folder (set below: Windows PowerShell leaves $PSScriptRoot empty in a param default).
    [string] $Dir = '',
    [int] $TimeoutSeconds = 300,
    [int] $DeadlineSeconds = 780,
    [int] $Shard = 1,
    [int] $Shards = 1,
    # Measured seconds per file; default <Dir>/test-times.json.
    [string] $TimesFile = '',
    # The weight of a file with no usable entry in the times file.
    [int] $DefaultSeconds = 60,
    [switch] $PlanOnly,
    # Prepush's check (#2092): run nothing; exit 1 when a file in -Files (default: every file) has no usable entry in
    # the times file, or a shard's planned seconds are over -LimitSeconds, printing the lines to add.
    [switch] $CheckTimes,
    [string] $Files = '',
    [int] $LimitSeconds = 600
)
$ErrorActionPreference = 'Stop'
if (-not $Dir) { $Dir = $PSScriptRoot }
if (-not (Test-Path -LiteralPath $Dir -PathType Container)) {
    Write-Host "::error title=Fleet script tests::no fleet test folder at $Dir"
    exit 1
}
if ($Shards -lt 1 -or $Shard -lt 1 -or $Shard -gt $Shards) {
    Write-Host "::error title=Fleet script tests::-Shard $Shard of -Shards $Shards isn't a shard"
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
# Split by measured time (#2040). Weights: seconds from the times file; anything that isn't a positive number
# (0, negative, a string, null, no entry) weighs -DefaultSeconds. A missing or unreadable file gives every file
# that weight, with a warning.
if (-not $TimesFile) { $TimesFile = Join-Path $Dir 'test-times.json' }
$times = @{}
try {
    if (-not (Test-Path -LiteralPath $TimesFile -PathType Leaf)) { throw 'it does not exist' }
    $json = ConvertFrom-Json -InputObject (Get-Content -LiteralPath $TimesFile -Raw -Encoding UTF8)
    if ($null -eq $json -or $json -is [array] -or $json -isnot [Management.Automation.PSCustomObject]) { throw 'it is not a JSON object' }
    foreach ($prop in $json.PSObject.Properties) {
        $v = $prop.Value
        if (($v -is [int] -or $v -is [long] -or $v -is [double] -or $v -is [decimal]) -and $v -gt 0 -and -not [double]::IsInfinity([double]$v)) {
            $times[$prop.Name] = [double]$v
        }
    }
} catch {
    $times = @{}
    Write-Host "::warning title=Fleet script tests::can't use $TimesFile ($($_.Exception.Message)): every test weighs the same $DefaultSeconds s"
}
$weight = @{}
foreach ($f in $all) { $weight[$f.Name] = if ($times.ContainsKey($f.Name)) { $times[$f.Name] } else { [double]$DefaultSeconds } }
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
    $wanted = @($Files -split ',' | ForEach-Object { $_.Trim() } | Where-Object { $_ })
    $missing = @($all | Where-Object { -not $times.ContainsKey($_.Name) -and ($wanted.Count -eq 0 -or $wanted -contains $_.Name) })
    $problems = 0
    foreach ($m in $missing) {
        $problems++
        Write-Host "fleet-times: $($m.Name) has no entry in $(Split-Path -Leaf $TimesFile), so it is planned at $DefaultSeconds s. Add this line in name order, with the seconds the file prints when run (`"-- $($m.Name) <n> s`"):"
        Write-Host "  `"$($m.Name)`": <seconds>,"
    }
    for ($i = 0; $i -lt $Shards; $i++) {
        if ($load[$i] -gt $LimitSeconds) {
            $problems++
            Write-Host "fleet-times: shard $($i + 1) is planned at $([math]::Round($load[$i])) s, over the $LimitSeconds s limit: CI's fleet job would fail. Shorten a test or fix an entry."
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
$clock = [Diagnostics.Stopwatch]::StartNew()
$failed = @()
foreach ($t in $tests) {
    Write-Host "== $($t.Name)"
    $watch = $null
    $left = [int]($DeadlineSeconds - $clock.Elapsed.TotalSeconds)
    if ($left -lt 5) {
        Write-Host "::error title=Fleet script tests::$($t.Name) didn't run: the run's $DeadlineSeconds s deadline was reached"
        $failed += $t.Name
        continue
    }
    $limit = [math]::Min($TimeoutSeconds, $left)
    # A % in a path would be expanded by cmd even in quotes: such a test is refused by name, never run wrongly.
    if ($t.FullName.Contains('%')) {
        Write-Host "::error title=Fleet script tests::$($t.Name) can't run: its path has a '%'"
        $failed += $t.Name
        continue
    }
    $out = [IO.Path]::GetTempFileName()
    $output = $null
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
        while (-not $p.WaitForExit(500)) {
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
            continue
        }
        Write-NewOutput $output -Final
        if ($output.Failed) {
            Write-Host "::error title=Fleet script tests::$($t.Name)'s output couldn't be read"
            $failed += $t.Name
        } elseif ($timedOut -and $limit -lt $TimeoutSeconds) {
            # Cut short by the run's deadline, not by its own limit: not necessarily this test's fault.
            Write-Host "::error title=Fleet script tests::$($t.Name) stopped at the run's $DeadlineSeconds s deadline (after $limit s)"
            $failed += $t.Name
        } elseif ($timedOut) {
            Write-Host "::error title=Fleet script tests::$($t.Name) timed out after $limit s"
            $failed += $t.Name
        } elseif ($p.ExitCode -ne 0) {
            $failed += $t.Name
        }
    } catch {
        # Windows refused to start, wait on or stop the test: that test fails by name, and the run goes on.
        Write-Host "::error title=Fleet script tests::$($t.Name) couldn't be run: $($_.Exception.Message)"
        $failed += $t.Name
    } finally {
        if ($watch) { Write-Host "-- $($t.Name) $([math]::Round($watch.Elapsed.TotalSeconds)) s" }
        if ($p) { $p.Dispose() }
        if ($output) { $output.Stream.Dispose() }
        Remove-Item -LiteralPath $out -Force -ErrorAction SilentlyContinue
    }
}
if ($failed.Count -gt 0) {
    Write-Host "::error title=Fleet script tests::failed: $($failed -join ', ')"
    exit 1
}
$of = if ($Shards -gt 1) { " (shard $Shard of $Shards, $($all.Count) in all)" } else { '' }
Write-Host "$($tests.Count) fleet test scripts passed$of"
exit 0
