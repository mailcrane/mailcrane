<#
.SYNOPSIS
Keeps the maintainer's phone on main's newest debug APK (#2688).

.DESCRIPTION
    scripts/fleet/qa/phone-sync.ps1 [-DryRun] [-ArtifactDir <folder>] [-StateFile <file>]

QA runs it at each wake-up, and a missing phone never holds the wake up: `adb devices` gets 5 s, and a hang (also of a getprop) or no phone prints `PHONE: absent` / not ready and exits 0, while a failing adb still exits 2 (#2642; the install waits in the state file, so the first wake with the phone back installs the newest APK). It reads `adb devices` and picks the devices that are not emulators (ro.kernel.qemu
and ro.boot.qemu both not 1: the opposite of Resolve-QaDevice). No phone, or only emulators: prints "no phone",
exits 0. Two phones: refused (which one is meant is not guessed). A device that is `unauthorized`, `offline` or
not answering getprop is "not ready", exit 0 (never taken for the phone).

With one ready phone it finds main's newest successful push run of ci.yml (newest by createdAt, whatever order gh lists
them in; a row with no readable createdAt is skipped) that still has the android-debug-apk
artifact (a docs-only push has none: the run before it is taken), and compares its headSha with the state file
(<qa-artifacts>/phone-installed-sha.txt: one line, `<serial> <sha>`). The same sha, and `adb shell pm path
app.mailcrane.debug` still prints a `package:` line (#2696): prints "current", exit 0. The app gone: installs anyway.
The query failing (not a clean absent answer): refused, exit 2, nothing installed.
Otherwise it downloads the artifact, checks with aapt2, on a private copy, that the package is
app.mailcrane.debug, and runs `adb -s <serial> install -r` on that copy: never an uninstall, `pm clear` or
another package. When the state file records another sha for this phone, `gh api compare/<recorded>...<picked>` must say `ahead`
(#3212): `behind` keeps the phone ("kept <sha>", exit 0; with the app absent, refused), `identical` is current, and
`diverged`, a gh failure or any other answer is refused, exit 2; no recorded sha, no call (-DryRun asks too).
The state file is written only after adb prints Success, with the sha of the run that was
downloaded. A failed install: exit 2, state unchanged, so the next wake-up tries again; say so in `qa`, don't
work around it (docs/fleet.md, The maintainer's phone).

-DryRun prints the plan and changes nothing. Exits 0 (installed, current, no phone) or 2 with a reason.
QA_ADB, QA_GH and QA_AAPT2 swap the tools for fakes in the tests.
#>
param(
    [switch] $DryRun,
    [string] $ArtifactDir,
    [string] $StateFile
)
$ErrorActionPreference = 'Stop'
$QaName = 'qa/phone-sync'
. (Join-Path $PSScriptRoot 'common.ps1')
if (-not $ArtifactDir) { $ArtifactDir = Join-Path (Get-QaArtifactRoot) '' }
$ArtifactDir = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($ArtifactDir)
if (-not $StateFile) { $StateFile = Join-Path $ArtifactDir 'phone-installed-sha.txt' }
$StateFile = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($StateFile)

function Say([string] $Text) { [Console]::Out.WriteLine("${QaName}: $Text") }

# ---- the phone
# `adb devices` gets 5 s (#2642): a hung adb counts as no phone, so a missing phone never holds up QA's wake.
# A System.Diagnostics.Process keeps its handle from creation (Start-Process -PassThru does not, and a fast adb has
# already exited by then). Output is read asynchronously. A timeout kills only the client, never its tree: a server
# the call just started lives on (it is started first, with its own longer budget, below).
function Get-AdbBounded([string[]] $AdbArgs, [int] $Seconds = 5, [switch] $KeepErr) {
    $p = $null
    try {
        $psi = New-Object Diagnostics.ProcessStartInfo
        $psi.FileName = $adbExe
        $psi.Arguments = (($AdbArgs | ForEach-Object { if ($_ -match '[\s"]') { '"' + ($_ -replace '"', '\"') + '"' } else { $_ } }) -join ' ')
        $psi.UseShellExecute = $false; $psi.CreateNoWindow = $true
        $psi.RedirectStandardOutput = $true; $psi.RedirectStandardError = $true
        $p = [Diagnostics.Process]::Start($psi)
        $outTask = $p.StandardOutput.ReadToEndAsync(); $errTask = $p.StandardError.ReadToEndAsync()
        if (-not $p.WaitForExit($Seconds * 1000)) {
            try { $p.Kill() } catch { }
            return [pscustomobject]@{ Code = -1; Out = ''; TimedOut = $true }
        }
        $p.WaitForExit()   # the streams' end: the client has exited, so this is quick
        $text = if ($outTask.Wait(2000)) { "$($outTask.Result)".Trim() } else { '' }
        if ($KeepErr -and $errTask.Wait(2000)) { $text = ($text + "`n" + "$($errTask.Result)").Trim() }
        return [pscustomobject]@{ Code = $p.ExitCode; Out = $text; TimedOut = $false }
    } catch { return [pscustomobject]@{ Code = -1; Out = ''; TimedOut = $false } }
    finally { if ($p) { $p.Dispose() } }
}
# A cold adb starts its server (often over 5 s on Windows): give that 20 s of its own first. The server is a
# daemon, so it outlives the client; if even that times out, the phone is absent.
$ss = Get-AdbBounded @('start-server') 20
if ($ss.TimedOut) { Say 'PHONE: absent (adb start-server did not answer in 20 s); nothing done.'; exit 0 }
$d = Get-AdbBounded @('devices') 5
if ($d.TimedOut) { Say 'PHONE: absent (adb devices did not answer in 5 s); nothing done.'; exit 0 }
if ($d.Code -ne 0) { Exit-Refused "adb devices failed (exit $($d.Code))." }
$listed = @()
foreach ($line in ($d.Out -split "`n")) {
    $m = [regex]::Match($line.Trim(), '^(\S+)\s+(\S+)$')
    if (-not $m.Success -or $m.Groups[1].Value -eq 'List') { continue }
    $listed += [pscustomobject]@{ Serial = $m.Groups[1].Value; State = $m.Groups[2].Value }
}
$phones = @()
$notReady = @()
$unauth = @()
foreach ($dev in $listed) {
    if ($dev.Serial -notmatch '^[A-Za-z0-9][A-Za-z0-9.:_-]*$') { continue }
    if ($dev.State -eq 'device') {
        # A phone only when both getprop calls ran and neither says 1; a failed call (a booting or flaky
        # emulator) is "not ready", never a phone (#2692 review).
        $q1 = Get-AdbBounded @('-s', $dev.Serial, 'shell', 'getprop', 'ro.kernel.qemu') 5
        $q2 = Get-AdbBounded @('-s', $dev.Serial, 'shell', 'getprop', 'ro.boot.qemu') 5
        if ($q1.Code -ne 0 -or $q2.Code -ne 0 -or $q1.TimedOut -or $q2.TimedOut) { $notReady += [pscustomobject]@{ Serial = $dev.Serial; State = 'not answering getprop' } }
        elseif ($q1.Out -ne '1' -and $q2.Out -ne '1') { $phones += $dev }
    } elseif ($dev.State -eq 'unauthorized') {
        $unauth += $dev
    } else {
        $notReady += $dev
    }
}
# An unauthorized device's type can't be read (a remote emulator often shows so): with no ready phone it is
# "not ready", exit 0, and the message doesn't assume it is a phone.
foreach ($u in $unauth) { if ($phones.Count -eq 0) { $notReady += $u } }
if ($phones.Count -eq 0) {
    if ($notReady.Count -gt 0) { Say "PHONE: absent; no phone ready ($(($notReady | ForEach-Object { "$($_.Serial) is $($_.State)" }) -join ', ')); nothing done." }
    else { Say 'PHONE: absent; no phone: nothing done.' }
    exit 0
}
if ($phones.Count -gt 1) { Exit-Refused "two phones are attached ($(($phones | ForEach-Object { $_.Serial }) -join ', ')): unplug one. Nothing was installed." }
$serial = $phones[0].Serial

# ---- main's newest APK
function Invoke-GhLines([string[]] $GhArgs) {
    $r = Invoke-Native $ghExe $GhArgs
    if ($r.Code -ne 0) { return $null }
    return @($r.Out -split "`n")
}
$rows = Invoke-GhLines @('run', 'list', '--repo', $QaRepo, '--workflow', 'ci.yml', '--branch', 'main', '--event', 'push',
    '--status', 'success', '--limit', '100', '--json', 'databaseId,headSha,headBranch,event,conclusion,createdAt')
if ($null -eq $rows) { Exit-Refused "can't list main's CI runs (gh failed)." }
try { $runs = @((($rows -join "`n") | ConvertFrom-Json) | ForEach-Object { $_ }); $runs = Sort-QaRuns $runs } catch { Exit-Refused "can't read main's CI runs." }
$runId = $null
$sha = $null
foreach ($run in $runs) {
    if ("$($run.databaseId)" -notmatch '^\d+$' -or "$($run.headSha)" -notmatch '^[0-9a-f]{40}$') { continue }
    if ("$($run.headBranch)" -ne 'main' -or "$($run.event)" -ne 'push' -or "$($run.conclusion)" -ne 'success') { continue }
    $names = Invoke-GhLines @('api', "repos/$QaRepo/actions/runs/$($run.databaseId)/artifacts", '--jq', '.artifacts[] | select(.expired | not) | .name')
    if ($null -eq $names) { Exit-Refused "can't list run $($run.databaseId)'s artifacts (gh failed)." }
    if (@($names | Where-Object { "$_".Trim() -eq 'android-debug-apk' }).Count -gt 0) { $runId = "$($run.databaseId)"; $sha = "$($run.headSha)"; break }
}
if (-not $runId) { Exit-Refused "no successful push run of ci.yml on main has an android-debug-apk. Nothing was installed." }

# The state file: one line `<serial> <sha>`; missing, empty, a bare or short sha, or another serial counts as
# "nothing installed yet" on this phone.
$last = ''
if (Test-Path -LiteralPath $StateFile -PathType Leaf) {
    $first = @(Get-Content -LiteralPath $StateFile -TotalCount 1)
    if ($first.Count -gt 0) {
        $sm = [regex]::Match("$($first[0])".Trim(), '^(\S+) ([0-9a-f]{40})$')
        if ($sm.Success -and $sm.Groups[1].Value -ceq $serial) { $last = $sm.Groups[2].Value }
    }
}

# The state file is a record, not the phone: before "current", ask the phone whether the debug app is still
# installed (#2696). `pm path` is read-only and covers user 0 only (no --user flag: a work profile is not
# looked at). Only `package:` lines count (split APKs print one per split). A clean answer with no such line is
# "absent" (stderr is kept, so adb's own `error: closed` is output, not silence; exit 0, or exit 1 which most Android versions give for a missing package): the state file is
# ignored and install -r puts the app back. Any other failure (a locked or sleeping phone, an adb error, a
# non-zero exit with output) is "not ready", never "absent": a slow phone is not reinstalled over.
# Bounded like the other probes (#2642): no answer in 5 s is "not ready", exit 0, never a reinstall.
$pm = Get-AdbBounded @('-s', $serial, 'shell', 'pm', 'path', $QaPackage) 5 -KeepErr
if ($pm.TimedOut) { Say "PHONE: not ready ($serial did not answer pm path in 5 s); nothing done."; exit 0 }
$pmLines = @($pm.Out -split "`n" | ForEach-Object { $_.Trim() } | Where-Object { $_ -and $_ -notmatch '^\* ' })   # `* daemon started` notes are not answers
$pmFound = @($pmLines | Where-Object { $_ -match '^package:' }).Count -gt 0
$appAbsent = $false
if ($pmFound -and $pm.Code -eq 0) { $appAbsent = $false }
# Absent only on a clean answer: no output at all, exit 0 or 1. Any other text without a package: line (an
# error that exits 0 included) is unknown, so not ready (exit 2), never a reinstall.
elseif ($pmLines.Count -eq 0 -and ($pm.Code -eq 0 -or $pm.Code -eq 1)) { $appAbsent = $true }
else { Exit-Refused "pm path $QaPackage on $serial failed (exit $($pm.Code)): the phone is not ready. Nothing was installed; the state file is unchanged." }
# Never a downgrade (#3212): a recorded sha that differs from the picked one must be an ancestor of it. Asked of
# GitHub, never guessed: only `ahead` installs; `behind` keeps the phone (the app absent: refused, a person looks);
# `diverged`, a failed call, an empty answer or any other word is refused. No recorded sha: no call.
if ($last -and $last -ne $sha) {
    $cmp = Invoke-GhLines @('api', "repos/$QaRepo/compare/$last...$sha", '--jq', '.status')
    $rel = if ($null -ne $cmp) { "$($cmp -join '')".Trim() } else { '' }
    if ($null -eq $cmp) { Exit-Refused "can't compare the recorded $last with $sha on $serial (gh failed, or GitHub no longer knows the recorded sha). Nothing was installed; if the recorded sha is gone for good, a person deletes the $serial line from $StateFile." }
    elseif ($rel -ceq 'behind') {
        if ($appAbsent) { Exit-Refused "the debug app is not installed on $serial, but the newest APK I found ($sha, run $runId) is older than the recorded $last. Nothing was installed; a person looks." }
        Say "kept $last on ${serial}: the newest APK I found ($sha, run $runId) is older, nothing installed."
        exit 0
    }
    elseif ($rel -ceq 'identical') { $last = $sha }
    elseif ($rel -cne 'ahead') { Exit-Refused "the recorded $last and the newest APK $sha on $serial compare as '$rel', not ahead. Nothing was installed." }
}
if ($appAbsent -and $last -eq $sha -and -not $DryRun) { Say "the debug app is not installed on $serial although the state file says $sha." }
if (-not $appAbsent -and $last -eq $sha) { Say "phone $serial is current at $sha."; exit 0 }
if ($DryRun) {
    Say "dry run: would install main $sha (run $runId) on $serial with adb install -r; $(if ($appAbsent) { 'the debug app is not installed' } else { "the phone has $(if ($last) { $last } else { 'no recorded install' })" })."
    exit 0
}

# ---- the APK
function Find-Aapt2 {
    if ($env:QA_AAPT2) { return $env:QA_AAPT2 }
    $sdks = @($env:ANDROID_HOME, $env:ANDROID_SDK_ROOT)
    if ($env:LOCALAPPDATA) { $sdks += (Join-Path $env:LOCALAPPDATA 'Android\Sdk') }
    foreach ($sdk in $sdks) {
        if (-not $sdk) { continue }
        $bt = Join-Path $sdk 'build-tools'
        if (-not (Test-Path -LiteralPath $bt -PathType Container)) { continue }
        $dirs = @(Get-ChildItem -LiteralPath $bt -Directory -ErrorAction SilentlyContinue | Sort-Object -Descending -Property @{
                Expression = { $v = $null; if ([version]::TryParse(($_.Name -replace '-.*$', ''), [ref]$v)) { $v } else { [version]'0.0' } }
            }, Name)
        foreach ($dir in $dirs) {
            foreach ($n in 'aapt2.exe', 'aapt2') {
                $p = Join-Path $dir.FullName $n
                if (Test-Path -LiteralPath $p -PathType Leaf) { return $p }
            }
        }
    }
    return $null
}
$aapt2 = Find-Aapt2
if (-not $aapt2) { Exit-Refused "can't read the APK's app id: no aapt2 under ANDROID_HOME, ANDROID_SDK_ROOT or %LOCALAPPDATA%\Android\Sdk build-tools. Nothing was installed." }

$work = Join-Path ([IO.Path]::GetTempPath()) "phone-sync-$([guid]::NewGuid().ToString('N'))"
New-Item -ItemType Directory -Force $work | Out-Null
$hold = $null
try {
    $dl = Join-Path $work 'dl'
    New-Item -ItemType Directory -Force $dl | Out-Null
    if ($null -eq (Invoke-GhLines @('run', 'download', $runId, '--repo', $QaRepo, '-n', 'android-debug-apk', '-D', $dl))) { Exit-Refused "downloading run $runId's android-debug-apk failed (gh). Nothing was installed." }
    $apks = @(Get-ChildItem -LiteralPath $dl -Filter *.apk -Recurse -ErrorAction SilentlyContinue)
    if ($apks.Count -ne 1) { Exit-Refused "run $runId's android-debug-apk holds $($apks.Count) APK files, not one. Nothing was installed." }
    $apk = $apks[0]
    # One private copy, held open read-only from the check to the end of the install (as emu.ps1 does).
    $copy = Join-Path $work 'app.apk'
    Copy-Item -LiteralPath $apk.FullName -Destination $copy
    $hold = [IO.File]::Open($copy, 'Open', 'Read', 'Read')
    $r = Invoke-Native $aapt2 @('dump', 'packagename', $copy)
    if ($r.Code -ne 0 -or -not $r.Out) { Exit-Refused "can't read the APK's app id (aapt2 exit $($r.Code)). Expected $QaPackage; nothing was installed." }
    if ($r.Out -cne $QaPackage) { Exit-Refused "the APK's app id is '$($r.Out)', not $QaPackage. Nothing was installed." }
    $res = Invoke-Adb $serial @('install', '-r', $copy) -KeepErr
    $lines = @($res.Out -split "`n" | ForEach-Object { $_.Trim() } | Where-Object { $_ })
    if ($res.Code -ne 0 -or @($lines | Where-Object { $_ -ceq 'Success' }).Count -eq 0) {
        $lastLine = if ($lines.Count -gt 0) { $lines[-1] } else { '(no output)' }
        $why = "adb install failed on $serial (exit $($res.Code)): $lastLine"
        if ($res.Out -match 'INSTALL_FAILED_UPDATE_INCOMPATIBLE|signatures do not match|INCONSISTENT_CERTIFICATES') {
            $why += " The installed $QaPackage is signed with another key; seats never uninstall: the maintainer does it."
        }
        Exit-Refused "$why. The state file is unchanged; the next run tries again."
    }
    # The sha of the run that was downloaded, even if main moved meanwhile.
    New-Item -ItemType Directory -Force (Split-Path -Parent $StateFile) | Out-Null
    [IO.File]::WriteAllText($StateFile, "$serial $sha`n")
    Say "installed main $sha (run $runId) on $serial."
}
finally {
    if ($hold) { $hold.Dispose() }
    Remove-Item -Recurse -Force -LiteralPath $work -ErrorAction SilentlyContinue
}
exit 0
