<#
.SYNOPSIS
Tests scripts/fleet/qa/fill-storage.ps1 (#3246) against a fake adb that keeps a fake /data of 1000 MB with 600 MB used:
the argument checks, the emulator-only guard, the one fixed remote path, the fill, the dd fallback, reading df, -Undo.

.EXAMPLE
scripts/fleet/qa-fill-storage.test.ps1
Prints one line per check and exits 0, or 1 when any check failed.
#>
$script = Join-Path $PSScriptRoot 'qa\fill-storage.ps1'
$dir = Join-Path ([IO.Path]::GetTempPath()) "qa-fill-storage-test-$PID"
New-Item -ItemType Directory -Force $dir | Out-Null
$failed = 0
function Check([bool] $ok, [string] $what) {
    if ($ok) { Write-Output "ok   $what" } else { Write-Output "FAIL $what"; $script:failed++ }
}
function CheckRun($Run, [bool] $ok, [string] $what) {
    Check $ok $what
    if (-not $ok) { Write-Output "     exit $($Run.Code)"; Write-Output "     out: $($Run.Out)"; Write-Output "     log: $($Run.Log -join ' | ')" }
}

# Fake adb. FAKE_DISK holds one file per remote file (a / in its path is a !), whose text is its size in KB.
# FAKE_USED: KB used by everything else. FAKE_PHONE, FAKE_OFFLINE: as in the other qa/ tests. FAKE_NO_FALLOCATE=1: not
# found. FAKE_SHORT=n: a write ends up n KB smaller than asked. FAKE_DD_FULL=1: dd's last piece says No space left, exit 1.
# FAKE_DF: the shape of df's answer. FAKE_DF_BREAK_AFTER=n: df fails from its call n+1 on. FAKE_RM_FAIL=1: rm does nothing.
# FAKE_GROW=n: n KB get used by others during the write. FAKE_PARTIAL=1: fallocate leaves 5 MB and fails.
# FAKE_STAT_FAIL=1: stat gives no usable answer; =once: only its first call. FAKE_HOLD=file: dd waits until that file exists.
# FAKE_META=1: a filler takes 1 % more space than its size. FAKE_DD_LEFT=1: a dd of a stopped run still goes. FAKE_LEAK=n: n KB get used by others while the filler is removed.
# An exe, not a script: a run makes about ten adb calls, and a PowerShell for each took the test over its time limit.
$env:QA_ADB = Join-Path $dir 'adb.exe'
Add-Type -OutputAssembly $env:QA_ADB -OutputType ConsoleApplication -TypeDefinition @'
using System;
using System.IO;
using System.Linq;
public static class FakeAdb {
    const long Total = 1024000;
    static string E(string n) { return Environment.GetEnvironmentVariable(n) ?? ""; }
    static bool On(string n) { return E(n) != ""; }
    static string Disk { get { return E("FAKE_DISK"); } }
    static string UsedFile { get { return Path.Combine(Disk, "used"); } }
    static string Local(string remote) { return Path.Combine(Disk, "f" + remote.Replace('/', '!')); }
    static long Read(string f) { return long.Parse(File.ReadAllText(f).Trim()); }
    static void Use(string n) { if (On(n)) File.WriteAllText(UsedFile, (Read(UsedFile) + long.Parse(E(n))).ToString()); }
    static void Write(string remote, long kb) { File.WriteAllText(Local(remote), (kb - (On("FAKE_SHORT") ? long.Parse(E("FAKE_SHORT")) : 0)).ToString()); }
    static int Err(string text, int code) { Console.Error.WriteLine(text); return code; }
    static string Val(string[] r, string key, string none) { string a = r.FirstOrDefault(x => x.StartsWith(key)); return a == null ? none : a.Substring(key.Length); }
    static int Df() {
        int calls = File.ReadAllLines(E("FAKE_LOG")).Count(l => l.Contains(" df -k "));
        if (On("FAKE_DF_BREAK_AFTER") && calls > int.Parse(E("FAKE_DF_BREAK_AFTER"))) { Console.WriteLine("df: broken"); return 1; }
        long used = Read(UsedFile) + Directory.GetFiles(Disk, "f!*").Sum(f => On("FAKE_META") ? Read(f) * 101 / 100 : Read(f));
        long free = Total - used;
        string h = "Filesystem     1K-blocks    Used Available Use% Mounted on";
        string nums = " " + Total + " " + used + " " + free + " 60% ";
        string row = "/dev/block/dm-5" + nums + "/data";
        switch (E("FAKE_DF")) {
            case "garbage": Console.WriteLine("nothing to read here"); break;
            case "nounit": Console.WriteLine(h.Replace("1K-blocks", "Size") + "\n" + row); break;
            case "human": Console.WriteLine(h + "\n/dev/block/dm-5 1.0G 600M 400M 60% /data"); break;
            case "nocolumn": Console.WriteLine(h.Replace("Available", "Whatever") + "\n" + row); break;
            case "root": Console.WriteLine(h + "\n/dev/root" + nums + "/"); break;
            case "twice": Console.WriteLine(h + "\n" + row + "\n/dev/fuse " + Total + " " + used + " 7 60% /data/media"); break;
            case "bind": Console.WriteLine(h + "\n" + row + "/user/0"); break;
            case "wrapped": Console.WriteLine(h + "\n/dev/block/mapper/a-very-long-device-name\n              " + nums + "/data"); break;
            case "1M": Console.WriteLine(h.Replace("1K-blocks", "1M-blocks") + "\n/dev/block/dm-5 1000 " + (used + 1023) / 1024 + " " + free / 1024 + " 60% /data"); break;
            default: Console.WriteLine(h + "\n" + row); break;
        }
        return 0;
    }
    public static int Main(string[] a) {
        File.AppendAllText(E("FAKE_LOG"), "adb " + string.Join(" ", a) + "\r\n");
        if (a.Length < 3 || a[0] != "-s") return Err("no -s", 1);
        string[] r = a.Skip(2).ToArray();
        string j = string.Join(" ", r);
        if (j == "get-state") { Console.WriteLine(On("FAKE_OFFLINE") ? "offline" : "device"); return 0; }
        if (j == "shell getprop ro.kernel.qemu") { Console.WriteLine(On("FAKE_PHONE") ? "" : "1"); return 0; }
        if (j == "shell getprop ro.boot.qemu") { Console.WriteLine(""); return 0; }
        if (j == "shell df -k /data") return Df();
        string tool = r.Length > 1 ? r[1] : "";
        if (tool == "fallocate" && r[2] == "-l") {
            Use("FAKE_GROW");
            if (On("FAKE_PARTIAL")) { Write(r[4], 5120); return Err("fallocate: Operation not supported", 1); }
            if (On("FAKE_NO_FALLOCATE")) return Err("/system/bin/sh: fallocate: inaccessible or not found", 127);
            Write(r[4], long.Parse(r[3]) / 1024);
            return 0;
        }
        if (tool == "timeout" && r[3] == "dd") {
            for (int i = 0; On("FAKE_HOLD") && !File.Exists(E("FAKE_HOLD")) && i < 600; i++) System.Threading.Thread.Sleep(100);
            string of = Val(r, "of=", "");
            long count = long.Parse(Val(r, "count=", "")), seek = long.Parse(Val(r, "seek=", "0"));
            // A piece must go on from the end of the file, and the first one must start it afresh.
            long have = r.Contains("conv=notrunc") && File.Exists(Local(of)) ? Read(Local(of)) : 0;
            if (!On("FAKE_SHORT") && have != seek * 1024) return Err("dd: gap at " + seek, 1);
            Write(of, (seek + count) * 1024);
            return On("FAKE_DD_FULL") && count < 256 ? Err("dd: " + of + ": No space left on device", 1) : 0;
        }
        if (j == "shell pgrep -f qa-fill-storage[.]bin") { if (On("FAKE_DD_LEFT")) Console.WriteLine("4711"); return On("FAKE_DD_LEFT") ? 0 : 1; }
        if (tool == "stat") {
            int stats = File.ReadAllLines(E("FAKE_LOG")).Count(l => l.Contains(" shell stat "));
            if (On("FAKE_STAT_FAIL") && (E("FAKE_STAT_FAIL") != "once" || stats == 1)) return Err("error: closed", 1);
            if (!File.Exists(Local(r[4]))) return Err("stat: '" + r[4] + "': No such file or directory", 1);
            Console.WriteLine(Read(Local(r[4])) * 1024);
            return 0;
        }
        if (tool == "rm") {
            if (!On("FAKE_RM_FAIL")) File.Delete(Local(r[3]));
            Use("FAKE_LEAK");
            return 0;
        }
        return Err("unexpected: " + j, 1);
    }
}
'@

$S = '127.0.0.1:5557'
$Path = '/data/local/tmp/qa-fill-storage.bin'
$FreeKb = (1000 - 600) * 1024
$fakes = 'FAKE_PHONE', 'FAKE_OFFLINE', 'FAKE_NO_FALLOCATE', 'FAKE_SHORT', 'FAKE_DD_FULL', 'FAKE_DF', 'FAKE_DF_BREAK_AFTER', 'FAKE_RM_FAIL', 'FAKE_STAT_FAIL', 'FAKE_LEAK', 'FAKE_GROW', 'FAKE_PARTIAL', 'FAKE_HOLD', 'FAKE_META', 'FAKE_DD_LEFT'
$n = 0
# -Filler puts a filler of that many KB there first; -Used sets the KB used by everything else.
function Run([string[]] $HelperArgs, [hashtable] $EnvVars = @{}, [long] $Filler = -1, [long] $Used = 614400, [string] $Disk = '') {
    $script:n++
    $work = Join-Path $dir "run$($script:n)"
    New-Item -ItemType Directory -Force $work | Out-Null
    $env:FAKE_LOG = Join-Path $work 'log.txt'
    Set-Content -LiteralPath $env:FAKE_LOG -Value ''
    if (-not $Disk) {
        $Disk = Join-Path $work 'disk'
        New-Item -ItemType Directory -Force $Disk | Out-Null
        Set-Content -LiteralPath (Join-Path $Disk 'used') -Value $Used
        if ($Filler -ge 0) { Set-Content -LiteralPath (Join-Path $Disk ('f' + $Path.Replace('/', '!'))) -Value $Filler }
    }
    $env:FAKE_DISK = $Disk
    foreach ($k in $fakes) { Remove-Item "Env:$k" -ErrorAction SilentlyContinue }
    foreach ($k in $EnvVars.Keys) { Set-Item "Env:$k" $EnvVars[$k] }
    $o = & powershell -NoProfile -NonInteractive -ExecutionPolicy Bypass -File $script @HelperArgs 2>&1
    $code = $LASTEXITCODE
    $log = @(Get-Content -LiteralPath $env:FAKE_LOG | Where-Object { $_ })
    $files = @(Get-ChildItem -LiteralPath $Disk -Filter 'f!*')
    $kb = 0L; foreach ($f in $files) { $kb += [long](Get-Content -LiteralPath $f.FullName) }
    return [pscustomobject]@{ Code = $code; Out = (@($o) -join "`n"); Log = $log; Disk = $Disk; Files = $files.Count; FillerKb = $kb; Free = 1024000 - [long](Get-Content -LiteralPath (Join-Path $Disk 'used')) - $kb }
}
function Get-Writes($Run) { @($Run.Log | Where-Object { $_ -match ' shell (fallocate|dd|timeout|rm) ' }) }
function Test-OnlyChecks($Run) { @($Run.Log | Where-Object { $_ -notmatch ' get-state$' -and $_ -notmatch ' shell getprop ro\.(kernel|boot)\.qemu$' }).Count -eq 0 }

try {
    Check (Test-Path -LiteralPath $script) 'qa/fill-storage.ps1 exists'

    # ---- arguments: refused with no adb call
    foreach ($a in @(@(), @('-LeaveMB', '0'), @('-LeaveMB', '-5'), @('-LeaveMB', '4097'), @('-LeaveMB', '1', '-Undo'), @('-Undo', '-LeaveMB', '0'))) {
        $r = Run (@($a) + @('-Serial', $S))
        CheckRun $r ($r.Code -eq 2 -and $r.Log.Count -eq 0) "refused with no adb call: '$($a -join ' ')'"
    }
    foreach ($a in @(@('-LeaveMB', 'lots'), @('-LeaveMB', '99999999999'), @('-LeaveMB', '1', '-Path', '/sdcard/x'), @('/sdcard/x'))) {
        $r = Run (@($a) + @('-Serial', $S))
        CheckRun $r ($r.Code -ne 0 -and $r.Log.Count -eq 0) "not taken, no adb call: '$($a -join ' ')'"
    }
    $r = Run @('-LeaveMB', '1', '-Serial', 'x;reboot')
    CheckRun $r ($r.Code -eq 2 -and $r.Log.Count -eq 0) 'an odd serial is refused before any adb call'
    $cfg = Join-Path $dir 'none.json'
    Set-Content -LiteralPath $cfg -Value '{ "emulators": [] }'
    $r = Run @('-LeaveMB', '1', '-Config', $cfg)
    CheckRun $r ($r.Code -eq 2 -and $r.Log.Count -eq 0) 'an empty config is refused before any adb call'

    # ---- a phone or an offline device: exit 2, not even df
    foreach ($a in @(@('-LeaveMB', '1'), @('-Undo'))) {
        foreach ($k in 'FAKE_PHONE', 'FAKE_OFFLINE') {
            $r = Run (@($a) + @('-Serial', $S)) @{ $k = '1' } -Filler 1024
            CheckRun $r ($r.Code -eq 2 -and (Test-OnlyChecks $r) -and $r.FillerKb -eq 1024) "$k refuses '$($a -join ' ')' with exit 2 before df or any write"
        }
    }

    # ---- filling
    $r = Run @('-LeaveMB', '1', '-Serial', $S)
    CheckRun $r ($r.Code -eq 0 -and $r.Files -eq 1 -and $r.FillerKb -eq ($FreeKb - 1024) -and $r.Free -eq 1024) '-LeaveMB 1 writes one filler and leaves 1 MB'
    CheckRun $r (@($r.Out -split "`n" | Where-Object { $_.Trim() }).Count -eq 1 -and $r.Out -match [regex]::Escape($S) -and $r.Out -match 'filler 399\.0 MB' -and $r.Out -match 'says 1\.0 MB free') 'one line names the serial, the filler and the free space'
    $first = $r
    $r = Run @('-LeaveMB', '50', '-Serial', $S) -Disk $first.Disk
    CheckRun $r ($r.Code -eq 0 -and $r.Files -eq 1 -and $r.Free -eq 50 * 1024) 'a second run with -LeaveMB 50 replaces the filler'
    $again = $r
    $r = Run @('-LeaveMB', '500', '-Serial', $S)
    CheckRun $r ($r.Code -eq 0 -and $r.Files -eq 0 -and (Get-Writes $r).Count -eq 0 -and $r.Out -match 'nothing to fill') 'less free than asked: nothing written, exit 0'
    $cfg = Join-Path $dir 'one.json'
    Set-Content -LiteralPath $cfg -Value '{ "emulators": [ { "name": "vm1", "port": 5557, "host": "127.0.0.1", "enabled": true } ] }'
    $r = Run @('-LeaveMB', '1', '-Config', $cfg)
    CheckRun $r ($r.Code -eq 0 -and $r.Free -eq 1024) 'without -Serial the config picks the emulator'
    $r = Run @('-LeaveMB', '1', '-Serial', $S) @{ FAKE_SHORT = '1024' }
    CheckRun $r ($r.Code -eq 0) '1 MB more free than asked is within the tolerance'
    $r = Run @('-LeaveMB', '1', '-Serial', $S) @{ FAKE_SHORT = '10240' }
    CheckRun $r ($r.Code -eq 1 -and $r.Out -match '11\.0 MB still free' -and $r.Out -match '-Undo' -and $r.Out -match '/dev/block/dm-5') '10 MB more free than asked is exit 1, with the df line and the -Undo hint'

    $r = Run @('-LeaveMB', '50', '-Serial', $S) @{ FAKE_GROW = '51200' }
    CheckRun $r ($r.Code -eq 1 -and $r.Out -match 'only 0\.0 MB free, asked to leave 50 MB' -and $r.Out -match '-Undo') 'much less free than asked, because others wrote meanwhile, is exit 1'

    foreach ($e in @(@{ FAKE_META = '1' }, @{ FAKE_META = '1'; FAKE_NO_FALLOCATE = '1' })) {
        $r = Run @('-LeaveMB', '50', '-Serial', $S) $e
        CheckRun $r ($r.Code -eq 0 -and $r.Files -eq 1 -and $r.Out -match 'says (49|50)\.\d MB free') "the file system's own overhead is made up for ($($e.Count) switch(es) set)"
    }
    $r = Run @('-LeaveMB', '1', '-Serial', $S) @{ FAKE_DD_LEFT = '1' } -Filler 2048
    CheckRun $r ($r.Code -eq 1 -and (Get-Writes $r).Count -eq 0 -and $r.Out -match 'stopped run') 'a dd left by a stopped run: nothing written, exit 1'

    # ---- dd when fallocate is missing
    $r = Run @('-LeaveMB', '1', '-Serial', $S) @{ FAKE_NO_FALLOCATE = '1' }
    CheckRun $r ($r.Code -eq 0 -and $r.Free -eq 1024 -and $r.Files -eq 1 -and $r.Out -match '\(dd\)') 'without fallocate it falls back to dd'
    $dd = @($r.Log | Where-Object { $_ -match ' dd ' })
    CheckRun $r ($dd.Count -eq 2 -and $dd[0] -match 'count=256$' -and $dd[1] -match 'count=143 seek=256 conv=notrunc$') 'dd writes in pieces of 256 MB at most'
    $r = Run @('-LeaveMB', '1', '-Serial', $S) @{ FAKE_PARTIAL = '1' }
    CheckRun $r ($r.Code -eq 0 -and $r.Free -eq 1024) 'what a failed fallocate left does not count twice'
    $r = Run @('-LeaveMB', '1', '-Serial', $S) @{ FAKE_NO_FALLOCATE = '1'; FAKE_DD_FULL = '1' }
    CheckRun $r ($r.Code -eq 0) "dd's No space left is fine when the free space is right"
    $r = Run @('-LeaveMB', '1', '-Serial', $S) @{ FAKE_NO_FALLOCATE = '1'; FAKE_DD_FULL = '1'; FAKE_SHORT = '102400' }
    CheckRun $r ($r.Code -eq 1 -and $r.Out -match 'No space left') "dd's No space left with 100 MB still free is exit 1"

    # ---- reading df
    foreach ($d in 'twice', 'bind', 'wrapped', '1M') {
        $r = Run @('-LeaveMB', '1', '-Serial', $S) @{ FAKE_DF = $d }
        CheckRun $r ($r.Code -eq 0 -and $r.Free -eq 1024) "df is read in the shape '$d'"
    }
    foreach ($d in 'garbage', 'nounit', 'human', 'nocolumn', 'root') {
        $r = Run @('-LeaveMB', '1', '-Serial', $S) @{ FAKE_DF = $d } -Filler 2048
        CheckRun $r ($r.Code -eq 1 -and (Get-Writes $r).Count -eq 0 -and $r.FillerKb -eq 2048) "df in the shape '$d': -LeaveMB changes nothing and exits 1"
        $r = Run @('-Undo', '-Serial', $S) @{ FAKE_DF = $d } -Filler 2048
        CheckRun $r ($r.Code -eq 1 -and $r.Files -eq 0 -and $r.Out -match "space isn't confirmed") "df in the shape '$d': -Undo removes the filler, and exits 1"
    }
    $r = Run @('-LeaveMB', '1', '-Serial', $S) @{ FAKE_DF_BREAK_AFTER = '1' }
    CheckRun $r ($r.Code -eq 1 -and $r.Files -eq 1 -and $r.Out -match '-Undo') 'df failing after the write is exit 1 and says to run -Undo'
    $r = Run @('-LeaveMB', '1', '-Serial', $S) @{ FAKE_STAT_FAIL = '1' }
    CheckRun $r ($r.Code -eq 1 -and (Get-Writes $r).Count -eq 0) 'not knowing whether a filler exists writes nothing and exits 1'
    $r = Run @('-LeaveMB', '1', '-Serial', $S) @{ FAKE_RM_FAIL = '1' } -Filler 2048
    CheckRun $r ($r.Code -eq 1 -and $r.FillerKb -eq 2048) 'an earlier filler that stays is exit 1, nothing written'

    # ---- -Undo
    $r = Run @('-Undo', '-Serial', $S) -Disk $again.Disk
    CheckRun $r ($r.Code -eq 0 -and $r.Files -eq 0 -and $r.Free -eq $FreeKb -and $r.Out -match '50\.0 MB free on /data before, 400\.0 MB after') '-Undo removes the filler and prints the space before and after'
    $r = Run @('-Undo', '-Serial', $S) -Disk $again.Disk
    CheckRun $r ($r.Code -eq 0 -and (Get-Writes $r).Count -eq 0 -and $r.Out -match 'nothing to undo') 'a second -Undo says nothing to undo'
    $r = Run @('-Undo', '-Serial', $S) -Filler $FreeKb
    CheckRun $r ($r.Code -eq 0 -and $r.Free -eq $FreeKb -and $r.Out -match '0\.0 MB free on /data before') '-Undo works with 0 free'
    $r = Run @('-Undo', '-Serial', $S) @{ FAKE_RM_FAIL = '1' } -Filler 102400
    CheckRun $r ($r.Code -eq 1 -and $r.Files -eq 1) '-Undo is exit 1 when the filler stays'
    $r = Run @('-Undo', '-Serial', $S) @{ FAKE_LEAK = '10240' } -Filler 102400
    CheckRun $r ($r.Code -eq 0 -and $r.Files -eq 0) '-Undo is fine when 10 MB was written as soon as there was space'
    $r = Run @('-Undo', '-Serial', $S) @{ FAKE_LEAK = '81920' } -Filler 102400
    CheckRun $r ($r.Code -eq 1 -and $r.Out -match 'did not come back') '-Undo is exit 1 when the space does not come back'

    $r = Run @('-Undo', '-Serial', $S) @{ FAKE_DF = 'garbage' }
    CheckRun $r ($r.Code -eq 1 -and (Get-Writes $r).Count -eq 0 -and $r.Out -match 'no filler is left') '-Undo with no filler and no df removes nothing and exits 1'
    $r = Run @('-Undo', '-Serial', $S) @{ FAKE_DF = 'garbage'; FAKE_RM_FAIL = '1' } -Filler 2048
    CheckRun $r ($r.Code -eq 1 -and $r.Files -eq 1 -and $r.Out -match 'could not confirm') '-Undo without df does not say a filler that stays is gone'
    $r = Run @('-Undo', '-Serial', $S) @{ FAKE_STAT_FAIL = 'once' } -Filler 2048
    CheckRun $r ($r.Code -eq 1 -and $r.Files -eq 0 -and $r.Out -match "size couldn't be read") '-Undo removes a filler whose size could not be read, and exits 1'
    $r = Run @('-Undo', '-Serial', $S) @{ FAKE_STAT_FAIL = '1' } -Filler 2048
    CheckRun $r ($r.Code -eq 1 -and $r.Out -match 'could not confirm') '-Undo is exit 1 when stat never says the filler is gone'

    # ---- one run at a time: a dd fill held at its first piece, then a second run on the same disk
    $held = Join-Path $dir 'held'
    $disk = Join-Path $held 'disk'
    New-Item -ItemType Directory -Force $disk | Out-Null
    Set-Content -LiteralPath (Join-Path $disk 'used') -Value 614400
    foreach ($k in $fakes) { Remove-Item "Env:$k" -ErrorAction SilentlyContinue }
    $env:FAKE_LOG = Join-Path $held 'log.txt'
    Set-Content -LiteralPath $env:FAKE_LOG -Value ''
    $env:FAKE_DISK = $disk
    $env:FAKE_NO_FALLOCATE = '1'
    $env:FAKE_HOLD = Join-Path $held 'go'
    $heldLog = $env:FAKE_LOG
    $go = $env:FAKE_HOLD
    $fill = Start-Process powershell -PassThru -WindowStyle Hidden -ArgumentList "-NoProfile -NonInteractive -ExecutionPolicy Bypass -File `"$script`" -LeaveMB 1 -Serial $S"
    $null = $fill.Handle
    try {
        $until = (Get-Date).AddSeconds(60)
        while (-not (Select-String -LiteralPath $heldLog -Pattern ' dd ' -Quiet) -and (Get-Date) -lt $until) { Start-Sleep -Milliseconds 100 }
        Check ([bool](Select-String -LiteralPath $heldLog -Pattern ' dd ' -Quiet)) 'the held fill reached dd'
        foreach ($a in @(@('-Undo'), @('-LeaveMB', '50'))) {
            $r = Run (@($a) + @('-Serial', $S)) -Disk $disk
            CheckRun $r ($r.Code -eq 1 -and (Test-OnlyChecks $r) -and $r.Out -match 'still under way') "'$($a -join ' ')' during a fill changes nothing and exits 1"
        }
        $r = Run @('-Undo', '-Serial', 'localhost:5557') -Disk $disk
        CheckRun $r ($r.Code -eq 1 -and $r.Out -match 'still under way') 'localhost and 127.0.0.1 are the same emulator'
        $r = Run @('-Undo', '-Serial', '127.0.0.1:5559')
        CheckRun $r ($r.Code -eq 0) 'a fill on one emulator does not hold up another'
    }
    finally { Set-Content -LiteralPath $go -Value '' }
    Check ($fill.WaitForExit(60000) -and $fill.ExitCode -eq 0) 'the held fill ends well'
    $r = Run @('-Undo', '-Serial', $S) -Disk $disk
    CheckRun $r ($r.Code -eq 0 -and $r.Files -eq 0) '-Undo works once the fill has ended'

    # ---- every remote path and serial, over all the runs above
    $all = @(Get-ChildItem -LiteralPath $dir -Recurse -Filter 'log.txt' | ForEach-Object { Get-Content -LiteralPath $_.FullName } | Where-Object { $_ })
    Check (@($all | Where-Object { $_ -notmatch "^adb -s ($([regex]::Escape($S))|127\.0\.0\.1:5559|localhost:5557) " }).Count -eq 0) 'every adb call carries the serial'
    $odd = @($all | Where-Object { $_ -match ' shell ' } | ForEach-Object { ($_ -replace "^adb -s \S+ shell ", '') -split ' ' } | Where-Object { $_ -match '/' -and $_ -notin '/data', 'if=/dev/zero', $Path, "of=$Path" } | Sort-Object -Unique)
    Check ($odd.Count -eq 0) "no adb call names another remote path (saw: $($odd -join ', '))"
    $rm = @($all | Where-Object { $_ -match ' shell rm ' })
    Check ($rm.Count -gt 0 -and @($rm | Where-Object { $_ -notmatch " shell rm -f $([regex]::Escape($Path))$" }).Count -eq 0) 'the only removal is rm -f of the filler'
}
finally {
    Remove-Item Env:QA_ADB, Env:FAKE_LOG, Env:FAKE_DISK -ErrorAction SilentlyContinue
    foreach ($k in $fakes) { Remove-Item "Env:$k" -ErrorAction SilentlyContinue }
    Remove-Item -LiteralPath $dir -Recurse -Force -ErrorAction SilentlyContinue
}
if ($failed -gt 0) { Write-Output "$failed check(s) failed"; exit 1 }
Write-Output 'qa-fill-storage: ok'
exit 0
