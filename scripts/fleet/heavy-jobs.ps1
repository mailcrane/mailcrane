<#
.SYNOPSIS
Shared by heavy.ps1, pr-sweep.ps1 and disk-sweep.ps1 (#1673): heavy jobs' records, and the Windows job
object each heavy run's processes live in. Dot-source it; it defines functions, and runs nothing.

.DESCRIPTION
Job records. Each heavy.ps1 run writes <lock file>.job-<pid>.json beside the lock file
(%LOCALAPPDATA%\mailcrane\heavy.lock by default, MAILCRANE_HEAVY_LOCK_FILE in the tests) as soon as it
starts, waiting included: pid and start time, seat, worktree, command, cargo target folder, since when.
When the run ends it adds when and with which exit code; a run stopped from outside gets 'cancelled',
'released', 'stopped' (its caller went away) or 'killed' instead. A seat that waits on a background heavy
job can then be checked: a record whose process is gone means the result has come, or never will
(pr-sweep's STALLED WAIT). Records over 24 hours old whose process has ended are deleted by the next run.

Job objects. A heavy run puts itself in a job object named after its pid and start time, so everything it
starts (cargo, rustc, Gradle, their children) is in it, whatever happens to the parents in between.
Stop-HeavyJob ends them. It replaces `taskkill /T`, which follows parent ids: Windows reuses those, so it
missed a child whose parent had exited and could stop an unrelated process that got a reused id (#1668).
Machine-wide daemons a run may start (the adb server, an sccache server that restarted mid-run) are
shared by every seat, so they are left running: each process is checked to be in the job before it's
stopped, and those are skipped by name. So is what a detached one started inside the job (an sccache
server's rustc compilers compile for every seat, #1686): a process whose parent chain, inside the job, reaches
a spared process whose own parent isn't in the job, or is itself spared (a client starting the server). A
client the run's own cargo started (cargo, sccache, rustc) shelters nothing, and is stopped too once its cargo
has gone (#3077), so neither a hung compile of this run nor one the client starts late survives. A link counts only when the parent was created no later than the child, so a reused parent id
spares nothing; a parent that has exited ends the chain, so an orphan is stopped.

The job type is compiled (Add-Type) only when a function needs it, never for the records alone, and a
failed compile means no job: the callers fall back to stopping by process id.
The records use a second small type (FleetFile, MoveFileEx) for an atomic write; when it won't compile the record
is written in place, so a record never depends on a compile (#2848).
#>

# Shared by every seat; never stopped with a run's job, nor what they started inside it (#1686).
$script:HeavyJobSharedDaemons = @('adb', 'sccache')

# Compiles the FleetJob type on first use. $false when it can't be (csc blocked, TEMP unwritable).
function Initialize-FleetJob {
    if ('FleetJob' -as [type]) { return $true }
    if ($script:FleetJobFailed) { return $false }
    try {
        Add-Type -ErrorAction Stop -TypeDefinition @'
using System;
using System.Collections.Generic;
using System.ComponentModel;
using System.IO;
using System.Runtime.InteropServices;
using System.Text;
using System.Threading;

// A named Windows job object (#1673). Create puts the calling process in it, so every process it starts
// afterwards is in it too; Open finds it from another process by name.
public sealed class FleetJob : IDisposable {
    [DllImport("kernel32.dll", SetLastError = true, CharSet = CharSet.Unicode)]
    static extern IntPtr CreateJobObject(IntPtr attributes, string name);
    [DllImport("kernel32.dll", SetLastError = true, CharSet = CharSet.Unicode)]
    static extern IntPtr OpenJobObject(uint access, bool inherit, string name);
    [DllImport("kernel32.dll", SetLastError = true)]
    static extern bool AssignProcessToJobObject(IntPtr job, IntPtr process);
    [DllImport("kernel32.dll")]
    static extern IntPtr GetCurrentProcess();
    [DllImport("kernel32.dll", SetLastError = true)]
    static extern bool QueryInformationJobObject(IntPtr job, int infoClass, out BasicAccounting info, int length, IntPtr returned);
    [DllImport("kernel32.dll", SetLastError = true)]
    static extern bool QueryInformationJobObject(IntPtr job, int infoClass, IntPtr info, int length, IntPtr returned);
    [DllImport("kernel32.dll", SetLastError = true)]
    static extern IntPtr OpenProcess(uint access, bool inherit, int id);
    [DllImport("kernel32.dll", SetLastError = true)]
    static extern bool IsProcessInJob(IntPtr process, IntPtr job, out bool result);
    [DllImport("kernel32.dll", SetLastError = true, CharSet = CharSet.Unicode)]
    static extern bool QueryFullProcessImageName(IntPtr process, int flags, StringBuilder name, ref int size);
    [DllImport("kernel32.dll", SetLastError = true)]
    static extern bool TerminateProcess(IntPtr process, uint exitCode);
    [DllImport("kernel32.dll", SetLastError = true)]
    static extern bool GetProcessTimes(IntPtr process, out long creation, out long exit, out long kernel, out long user);
    [DllImport("ntdll.dll")]
    static extern int NtQueryInformationProcess(IntPtr process, int infoClass, out ProcessBasicInformation info, int length, out int returned);
    [DllImport("kernel32.dll")]
    static extern bool CloseHandle(IntPtr handle);

    [StructLayout(LayoutKind.Sequential)]
    struct ProcessBasicInformation {
        public IntPtr exitStatus, pebBaseAddress, affinityMask, basePriority, id, parentId;
    }

    [StructLayout(LayoutKind.Sequential)]
    struct BasicAccounting {
        public long userTime, kernelTime, periodUserTime, periodKernelTime;
        public uint pageFaults, totalProcesses, activeProcesses, totalTerminated;
    }

    // JOB_OBJECT_QUERY | JOB_OBJECT_TERMINATE.
    const uint Access = 0x0004 | 0x0008;
    // PROCESS_TERMINATE | PROCESS_QUERY_LIMITED_INFORMATION.
    const uint ProcessAccess = 0x0001 | 0x1000;
    IntPtr job;
    FleetJob(IntPtr handle) { job = handle; }

    // A new job with this name, holding the calling process. Throws when Windows refuses either step.
    public static FleetJob Create(string name) {
        IntPtr handle = CreateJobObject(IntPtr.Zero, name);
        if (handle == IntPtr.Zero) throw new Win32Exception();
        if (!AssignProcessToJobObject(handle, GetCurrentProcess())) {
            var error = new Win32Exception();
            CloseHandle(handle);
            throw error;
        }
        return new FleetJob(handle);
    }

    // The job with this name, or null when there's none (no handle to it is open any more, or it never
    // existed).
    public static FleetJob Open(string name) {
        IntPtr handle = OpenJobObject(Access, false, name);
        return handle == IntPtr.Zero ? null : new FleetJob(handle);
    }

    // How many processes are still in the job, -1 when it can't be read.
    public int Running {
        get {
            BasicAccounting info;
            if (!QueryInformationJobObject(job, 1, out info, Marshal.SizeOf(typeof(BasicAccounting)), IntPtr.Zero)) return -1;
            return (int)info.activeProcesses;
        }
    }

    // The ids of the processes in the job now.
    int[] Ids() {
        int slots = 1024;
        int size = 8 + slots * IntPtr.Size;
        IntPtr buffer = Marshal.AllocHGlobal(size);
        try {
            if (!QueryInformationJobObject(job, 3, buffer, size, IntPtr.Zero)) return new int[0];
            int count = Marshal.ReadInt32(buffer, 4);
            var ids = new int[count];
            for (int i = 0; i < count; i++) ids[i] = (int)Marshal.ReadIntPtr(buffer, 8 + i * IntPtr.Size).ToInt64();
            return ids;
        } finally { Marshal.FreeHGlobal(buffer); }
    }

    // Whether a process is a descendant, inside the job, of a process in spared (#1686): each link is the parent id
    // read from the process, and counts only when the parent is in the job (in create) and was created no
    // later than the child, so a reused parent id never spares an unrelated process (the #1668 rule). A
    // parent that is gone or unreadable ends the chain: an orphan isn't spared. At most 32 hops, against a
    // cycle made of reused ids.
    public static bool SparedByAncestry(int id, Dictionary<int, long> create, Dictionary<int, int> parent, HashSet<int> spared) {
        int current = id;
        for (int hop = 0; hop < 32; hop++) {
            int up;
            long childTime, upTime;
            if (!parent.TryGetValue(current, out up) || !create.TryGetValue(current, out childTime)) return false;
            if (!create.TryGetValue(up, out upTime) || upTime > childTime) return false;
            if (spared.Contains(up)) return true;
            current = up;
        }
        return false;
    }

    // Stops every process in the job but the shared daemons named in keep (an image name without .exe) and what
    // one started inside the job (its parent chain reaches it, SparedByAncestry), until a round finds nothing
    // left to stop or 5 s have passed; each is checked to be in the job through its own handle, so a reused id is
    // never stopped. Ids() holds at most 1024 processes. Returns how many it couldn't stop; spared ones aren't
    // counted.
    //
    // A process named in keep is one of two things, told apart by where it sits in the job's tree the first time
    // it's seen, and remembered by id and creation time (#3077). A shared daemon: its parent isn't in the job (or is
    // a later process under a reused id, or was never seen), or its parent is itself named in keep (an sccache
    // client starting the server). It's spared, with what it starts. Or this run's own client: its parent is an
    // ordinary process of the run (cargo -> sccache -> rustc), alive when the client was created. A client shelters
    // nothing, and once its parent has gone, or was stopped a round ago and won't go, it's stopped too, so it can't
    // start a compiler after the last round: until then the round isn't the last. adb and sccache start their
    // servers from a client of their own (fork-server, --start-server), which is what keeps a server the run
    // started spared; a server run in the foreground by a plain process of the run would be taken for a client.
    public int StopAllBut(string[] keep) {
        var spare = new HashSet<string>(keep, StringComparer.OrdinalIgnoreCase);
        int left = 0;
        // Every process seen in any round: its creation time, and what it was (o ordinary, c client, d daemon).
        var seenAt = new Dictionary<int, long>();
        var kind = new Dictionary<int, char>();
        // The last time each was known alive (its exit time once it has exited), and the ones stopped in an
        // earlier round (by creation time).
        var aliveUntil = new Dictionary<int, long>();
        var told = new Dictionary<int, long>();
        // Each this call tried to stop, whether or not that took (it may have exited by itself just before), by
        // creation time, and when (a file time): a client its cargo started in the moment before is still the
        // run's (#3083).
        var tried = new Dictionary<int, long>();
        var stoppedAt = new Dictionary<int, long>();
        for (int round = 0; round < 50; round++) {
            left = 0;
            int waiting = 0;
            // One look at the job per round: who is in it, by name, creation time and parent id.
            var create = new Dictionary<int, long>();
            var until = new Dictionary<int, long>();
            var toldNow = new Dictionary<int, long>();
            var triedNow = new Dictionary<int, long>();
            var parent = new Dictionary<int, int>();
            var named = new List<int>();
            var ordinary = new List<int>();
            foreach (int id in Ids()) {
                IntPtr p = OpenProcess(ProcessAccess, false, id);
                if (p == IntPtr.Zero) continue;
                try {
                    bool inJob;
                    if (!IsProcessInJob(p, job, out inJob) || !inJob) continue;
                    var name = new StringBuilder(1024);
                    int length = name.Capacity;
                    string image = QueryFullProcessImageName(p, 0, name, ref length) ? Path.GetFileNameWithoutExtension(name.ToString()) : "";
                    long made, exited, kernel, user;
                    if (GetProcessTimes(p, out made, out exited, out kernel, out user)) {
                        create[id] = made;
                        until[id] = exited != 0 ? exited : DateTime.UtcNow.ToFileTimeUtc();
                    }
                    ProcessBasicInformation info;
                    int returned;
                    if (NtQueryInformationProcess(p, 0, out info, Marshal.SizeOf(typeof(ProcessBasicInformation)), out returned) == 0)
                        parent[id] = (int)info.parentId.ToInt64();
                    if (spare.Contains(image)) named.Add(id); else ordinary.Add(id);
                } finally { CloseHandle(p); }
            }
            foreach (int id in ordinary) { Remember(id, 'o', create, seenAt, kind); Alive(id, create, until, seenAt, aliveUntil); }
            // Oldest first, so a parent named in keep is placed before its child.
            named.Sort((a, b) => TimeOf(a, create).CompareTo(TimeOf(b, create)));
            var detached = new HashSet<int>();
            foreach (int id in named) {
                long childTime;
                if (!create.TryGetValue(id, out childTime)) continue;
                long known;
                if (!seenAt.TryGetValue(id, out known) || known != childTime) {
                    char up = ParentKind(id, childTime, parent, create, seenAt, kind, aliveUntil, tried, stoppedAt);
                    // Its parent was read just before it appeared: placed next round, spared until then.
                    if (up == '?') { detached.Add(id); waiting++; continue; }
                    Remember(id, up == 'o' ? 'c' : 'd', create, seenAt, kind);
                }
                Alive(id, create, until, seenAt, aliveUntil);
            }
            var clients = new List<int>();
            foreach (int id in named) {
                long now, known;
                if (!create.TryGetValue(id, out now) || !seenAt.TryGetValue(id, out known) || known != now) continue;
                if (kind[id] == 'd') detached.Add(id); else clients.Add(id);
            }
            foreach (int id in ordinary) {
                if (SparedByAncestry(id, create, parent, detached)) continue;
                if (Stop(id, create, toldNow, triedNow)) left++;
            }
            foreach (int id in clients) {
                // A client a daemon started (it has none, but a reused id could say so) is the daemon's.
                if (SparedByAncestry(id, create, parent, detached)) continue;
                int up;
                long upTime, toldTime;
                // Its cargo is still there and wasn't stopped in an earlier round: the client goes once it has gone,
                // or a round after it was stopped, if it won't go.
                // On the last round it goes anyway (a cargo that wouldn't stop has already been reported).
                if (round < 49 && parent.TryGetValue(id, out up) && create.TryGetValue(up, out upTime) && upTime <= create[id]
                    && !(told.TryGetValue(up, out toldTime) && toldTime == upTime)) { waiting++; continue; }
                if (Stop(id, create, toldNow, triedNow)) left++;
            }
            long stopped = DateTime.UtcNow.ToFileTimeUtc();
            foreach (var t in toldNow) told[t.Key] = t.Value;
            foreach (var t in triedNow) { tried[t.Key] = t.Value; stoppedAt[t.Key] = stopped; }
            if (left == 0 && waiting == 0) return 0;
            left += waiting;
            Thread.Sleep(100);
        }
        return left;
    }

    static long TimeOf(int id, Dictionary<int, long> create) {
        long t;
        return create.TryGetValue(id, out t) ? t : long.MaxValue;
    }

    static void Remember(int id, char what, Dictionary<int, long> create, Dictionary<int, long> seenAt, Dictionary<int, char> kind) {
        long made;
        if (!create.TryGetValue(id, out made)) return;
        long known;
        if (seenAt.TryGetValue(id, out known) && known == made) return;
        seenAt[id] = made;
        kind[id] = what;
    }

    // Notes that the process seen under id (the one remembered) was alive until this round's look at it.
    static void Alive(int id, Dictionary<int, long> create, Dictionary<int, long> until, Dictionary<int, long> seenAt, Dictionary<int, long> aliveUntil) {
        long made, known, last;
        if (create.TryGetValue(id, out made) && seenAt.TryGetValue(id, out known) && known == made && until.TryGetValue(id, out last)) aliveUntil[id] = last;
    }

    // What the parent of a process created at childTime was, as first seen in any round: o, c or d, or 'd' when
    // it's not known (not in the job, never seen, or a later process under a reused id, or gone before the child
    // was created, so the id may have been reused in between), which is how a daemon started from outside the job
    // looks. '?' when the parent is still there but was last read before the child was created: ask next round.
    // A parent this call tried to stop (tried, by creation time) counts as alive until a second after: it was read
    // before it started the child and is gone by the next round (stopped, or exited by itself just before), but
    // it's still the run's (#3083).
    public static char ParentKind(int id, long childTime, Dictionary<int, int> parent, Dictionary<int, long> create, Dictionary<int, long> seenAt, Dictionary<int, char> kind, Dictionary<int, long> aliveUntil, Dictionary<int, long> tried, Dictionary<int, long> stoppedAt) {
        int up;
        long upTime, last, now, triedTime, stopTime;
        if (!parent.TryGetValue(id, out up) || !seenAt.TryGetValue(up, out upTime) || upTime > childTime) return 'd';
        if (aliveUntil.TryGetValue(up, out last) && last >= childTime) return kind[up];
        if (tried.TryGetValue(up, out triedTime) && triedTime == upTime && stoppedAt.TryGetValue(up, out stopTime)
            && childTime <= stopTime + 10000000) return kind[up];
        return create.TryGetValue(up, out now) && now == upTime ? '?' : 'd';
    }

    // Stops one process, if it's still in the job and the one seen this round (the same creation time), and notes
    // it in told once Windows has taken the stop; tried notes every one this was asked to stop, by the creation time
    // seen this round, even one already gone. True when it was there to stop, whether or not that worked: the round
    // isn't the last.
    bool Stop(int id, Dictionary<int, long> create, Dictionary<int, long> told, Dictionary<int, long> tried) {
        long seen;
        if (create.TryGetValue(id, out seen)) tried[id] = seen;
        IntPtr p = OpenProcess(ProcessAccess, false, id);
        if (p == IntPtr.Zero) return false;
        try {
            bool inJob;
            long made, exited, kernel, user;
            if (!IsProcessInJob(p, job, out inJob) || !inJob) return false;
            if (!GetProcessTimes(p, out made, out exited, out kernel, out user) || (create.ContainsKey(id) && create[id] != made)) return false;
            if (TerminateProcess(p, 1)) told[id] = made;
            return true;
        } finally { CloseHandle(p); }
    }

    public void Dispose() {
        if (job != IntPtr.Zero) { CloseHandle(job); job = IntPtr.Zero; }
    }
}
'@
        return $true
    } catch {
        $script:FleetJobFailed = $true
        return $false
    }
}

# The folder whose drive the free-disk check reads (#2594): the script's own, except in the trusted copy start-fleet
# keeps under LocalAppData (it has a .trusted-copy marker), where the work, and the build output, are on the
# caller's checkout's drive.
function Get-DiskCheckPath([string] $ScriptDir, [string] $WorkDir) {
    if ($WorkDir -and (Test-Path -LiteralPath (Join-Path $ScriptDir '.trusted-copy'))) { return $WorkDir }
    return $ScriptDir
}

# The job object's name for a run: its pid and start time, so a reused pid never names another run's job.
# Local\: the seats all run in the one logged-on session.
function Get-HeavyJobName([int] $Id, [long] $StartTicks) { return "Local\mailcrane-heavy-$Id-$StartTicks" }

# A new job object for this process, named for it; $null (with the reason in $Why) when there can't be one.
function New-HeavyJob([int] $Id, [long] $StartTicks, [ref] $Why) {
    if (-not (Initialize-FleetJob)) { $Why.Value = "the job type couldn't be compiled"; return $null }
    try { return [FleetJob]::Create((Get-HeavyJobName $Id $StartTicks)) }
    catch { $Why.Value = $_.Exception.Message; return $null }
}

# The run's job object, or $null when there's none (or no job type).
function Open-HeavyJob([int] $Id, [long] $StartTicks) {
    if (-not (Initialize-FleetJob)) { return $null }
    return [FleetJob]::Open((Get-HeavyJobName $Id $StartTicks))
}

# Stops every process in a job, shared daemons aside. $true when none is left.
function Stop-HeavyJobProcesses($Job) {
    return ($Job.StopAllBut([string[]]$script:HeavyJobSharedDaemons) -eq 0)
}

# Stops every process in a run's job object, shared daemons aside. $true when none is left, $false when
# there's no such job (the run has ended, or it was started by a heavy.ps1 from before #1673) or some
# couldn't be stopped. Never walks parent ids.
function Stop-HeavyJob([int] $Id, [long] $StartTicks) {
    $job = Open-HeavyJob $Id $StartTicks
    if (-not $job) { return $false }
    try { return (Stop-HeavyJobProcesses $job) } finally { $job.Dispose() }
}

# Whether a start time that can't be read (a protected process seen from a normal shell) may still be a job's
# process: only a name a job runs as. A system process that reused a dead job's pid (svchost, DSRHost) isn't one (#1887).
function Test-HeavyJobProcessName([string] $Name) {
    return ("$Name" -replace '(?i)\.exe$', '') -match '^(?i)(cargo|rustc|gradle\w*|java|pwsh|powershell)$'
}

# Whether a recorded process is still the one recorded (ids are reused): the record has no end
# ($EndedTicks, its endedTicks: a record with one is never live, #1887), its id is running and started within
# 1 ms of the recorded start (WMI and Process.StartTime differ by a few ticks), so a process that started
# later under a reused id is another process. A running id whose start can't be read (an elevated process
# seen from a normal shell) counts as alive only when it runs under a name a job uses
# (Test-HeavyJobProcessName): disk-sweep keeps its folder, pr-sweep doesn't flag it. The name list must cover
# the process a record's pid names (heavy.ps1's own host: powershell or pwsh). Known limits: an unreadable
# process of such a name that reused a pid still reads as live; and -Cancel or -Release write a record's end
# before they stop the job, so for that short window the job reads as not live (a failed stop takes the end back).
function Test-HeavyJobAlive([int] $Id, [long] $StartTicks, $EndedTicks = $null) {
    if ($Id -le 0 -or $StartTicks -le 0) { return $false }
    if ($null -ne $EndedTicks -and "$EndedTicks" -ne '') { return $false }
    $p = Get-Process -Id $Id -ErrorAction SilentlyContinue
    if (-not $p) { return $false }
    try { $start = [long]$p.StartTime.ToUniversalTime().Ticks } catch { return (Test-HeavyJobProcessName $p.ProcessName) }
    return ([Math]::Abs($start - $StartTicks) -lt 10000)
}

function Get-HeavyJobRecordPath([string] $LockPath, [int] $Id) { return "$LockPath.job-$Id.json" }

# Writes a job record whole or not at all (#2848). Set-Content empties the file first, so a reader in that
# moment saw nothing and a run killed during the write (-Cancel stops a holder while it rewrites its own
# record) left an empty record: every later read of it failed quietly and the run got no log row. The text goes
# to a file beside it, which then takes the record's place in one step (MoveFileEx with MOVEFILE_REPLACE_EXISTING,
# one NTFS operation: [IO.File]::Replace goes through a backup file and, killed in the middle, leaves no record
# at all). Windows PowerShell 5.1 readers open a file without FILE_SHARE_DELETE, so the move fails (error 5 or
# 32) while one has the record open: it is tried again for about 3 s. Any other way it can't be done, a type that
# won't compile (cached, like FleetJob) or a reader that holds on, falls back to writing the record in place, as
# before: a late write is better than a lost one. The text is UTF-8 with a BOM, which the 5.1 readers need to
# read a non-ASCII path back.
$script:RecordEncoding = [Text.UTF8Encoding]::new($true)
# Compiles the FleetFile type on first use. $false when it can't be (csc blocked, TEMP unwritable); not tried again.
function Initialize-FleetFileType {
    if ($script:FleetFileFailed) { return $false }
    if ('FleetFile' -as [type]) { return $true }
    try {
        Add-Type -ErrorAction Stop -TypeDefinition @'
using System.Runtime.InteropServices;
public static class FleetFile {
    [DllImport("kernel32.dll", SetLastError = true, CharSet = CharSet.Unicode)]
    static extern bool MoveFileExW(string from, string to, int flags);
    public static int Replace(string from, string to) { return MoveFileExW(from, to, 1 | 8) ? 0 : Marshal.GetLastWin32Error(); }
}
'@
        return $true
    } catch {
        $script:FleetFileFailed = $true
        return $false
    }
}
function Write-HeavyRecordFile([string] $Path, [string] $Json) {
    if (Initialize-FleetFileType) {
        $tmp = "$Path.tmp-$PID"
        try {
            [IO.File]::WriteAllText($tmp, $Json, $script:RecordEncoding)
            for ($try = 1; $try -le 60; $try++) {
                $err = [FleetFile]::Replace($tmp, $Path)
                if ($err -eq 0) { return }
                if ($err -ne 5 -and $err -ne 32) { break }
                Start-Sleep -Milliseconds 50
            }
        } catch {
            # The temp file couldn't be written: the in-place write below may still work.
        } finally {
            Remove-Item -Force -LiteralPath $tmp -ErrorAction SilentlyContinue
        }
    }
    [IO.File]::WriteAllText($Path, $Json, $script:RecordEncoding)
}

# Every job record beside this lock file, each with its Path. Unreadable ones are skipped.
function Get-HeavyJobRecords([string] $LockPath) {
    $dir = Split-Path -Parent $LockPath
    $leaf = (Split-Path -Leaf $LockPath) + '.job-*.json'
    foreach ($f in @(Get-ChildItem -LiteralPath $dir -Filter $leaf -File -ErrorAction SilentlyContinue)) {
        $r = $null
        try { $r = Get-Content -Raw -LiteralPath $f.FullName | ConvertFrom-Json } catch { $r = $null }
        if ($r) {
            $r | Add-Member -NotePropertyName Path -NotePropertyValue $f.FullName -Force
            $r
        }
    }
}

# Gives a stopped run's record its end, when the run couldn't write it itself (-Cancel, -Release or the
# watchdog stopped it): only a record of that very run (pid and start time), and only once, except that
# the seat's own 'cancelled' replaces the watchdog's 'killed' (they race: the watchdog sees the run gone
# first while -Cancel is still stopping Gradle's daemons).
function Complete-HeavyJobRecord([string] $LockPath, [int] $Id, [long] $StartTicks, [string] $How) {
    $path = Get-HeavyJobRecordPath $LockPath $Id
    try {
        $r = Get-Content -Raw -LiteralPath $path -ErrorAction Stop | ConvertFrom-Json
        if ([long]$r.pidStart -ne $StartTicks) { return }
        if ($null -ne $r.endedTicks -and -not ($How -eq 'cancelled' -and "$($r.exit)" -eq 'killed')) { return }
        if ($null -eq $r.endedTicks) { $r.endedTicks = [DateTime]::UtcNow.Ticks }
        $r.exit = $How
        Write-HeavyRecordFile $path ($r | ConvertTo-Json -Compress)
    } catch {}
}

# Takes back an end that -Cancel or -Release gave a run's record before stopping it, when the stop failed: the
# run goes on, and writes its own end and its own log row (#737 review). Only that very run's record, and only
# while it still holds that end.
function Undo-HeavyJobRecordEnd([string] $LockPath, [int] $Id, [long] $StartTicks, [string] $How) {
    $path = Get-HeavyJobRecordPath $LockPath $Id
    try {
        $r = Get-Content -Raw -LiteralPath $path -ErrorAction Stop | ConvertFrom-Json
        if ([long]$r.pidStart -ne $StartTicks -or "$($r.exit)" -ne $How) { return }
        $r.endedTicks = $null
        $r.exit = $null
        Write-HeavyRecordFile $path ($r | ConvertTo-Json -Compress)
    } catch {}
}
