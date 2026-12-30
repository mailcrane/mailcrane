<#
.SYNOPSIS
Fills the emulator's /data to a chosen free space, for "storage full" checks, and gives the space back with -Undo (#3246).

.DESCRIPTION
    scripts/fleet/qa/fill-storage.ps1 -LeaveMB <1..4096> [-Serial <adb serial>] [-Config <emulators.json>]
    scripts/fleet/qa/fill-storage.ps1 -Undo [-Serial <adb serial>] [-Config <emulators.json>]

Run -Undo before the session ends, and before any install or dev-mail step: a full /data can stop the app,
`adb install` and the dev-mail state. qa/teardown.ps1 and emu.ps1 shutdown do not remove the filler.

After the emulator check (common.ps1: a phone is refused with exit 2 before anything else runs on it, `df`
included), -LeaveMB writes one filler file, /data/local/tmp/qa-fill-storage.bin, so that about that many MB stay
free. A filler from an earlier run is removed first, so there is never more than one. If /data has no more than
that free already, nothing is written. The path is fixed and no parameter names another; every remote command is
made of constants and one number computed here.

The file is made with `fallocate`, or with `dd` when `fallocate` is missing or fails. That is slow (gigabytes of
zeros), so it goes in 256 MB pieces, one adb call each: when this script is stopped, no more than the piece under way
goes on, and it ends by itself. Give it a moment, then run -Undo. Free space is what `df -k /data` calls Available, read again after the write. The
app's own StatFs may differ a little, because of the file system's reserved blocks.

One run at a time per emulator: while a fill is under way, a second fill or an -Undo changes nothing and exits 1, so a
fill can't write its file again after an -Undo. A `dd` piece left by a stopped run also stops a new fill (exit 1) until
it ends, because the space it holds would come free later. The file system's own bookkeeping for a big filler takes
space too: when less is free than asked, the filler is made again once, smaller by the difference.

-Undo removes the filler, checks it is gone and that the space came back, and prints the free space before and after.
It removes the filler even when `df` or the filler's size can't be read; it then exits 1, because the space isn't
confirmed. With no filler there it says so. What waited for space may write as soon as there is some, so up to 64 MB less than
the filler's size still counts as the space being back.

Exit 0: done, or nothing to do. Exit 1: adb failed, `df` could not be read, or the free space afterwards isn't the
expected one within 2 MB (the line says whether a filler may be left: run -Undo). Exit 2: refused (wrong arguments,
not an emulator, offline, an odd serial, no emulator in the config).
#>
[CmdletBinding(PositionalBinding = $false)]
param([int] $LeaveMB, [switch] $Undo, [string] $Serial, [string] $Config)
$ErrorActionPreference = 'Stop'
$QaName = 'qa/fill-storage'
. (Join-Path $PSScriptRoot 'common.ps1')
$Filler = '/data/local/tmp/qa-fill-storage.bin'
$ToleranceMB = 2
$UndoToleranceMB = 64
$DdPieceMB = 256
$DdPieceSeconds = 300

if ($Undo -and $PSBoundParameters.ContainsKey('LeaveMB')) { Exit-Refused 'use -LeaveMB or -Undo, not both.' }
if (-not $Undo -and ($LeaveMB -lt 1 -or $LeaveMB -gt 4096)) { Exit-Refused 'give -LeaveMB from 1 to 4096, or -Undo.' }
$Serial = Resolve-QaDevice $Serial $Config

function Exit-Failed([string] $Why) { [Console]::Out.WriteLine("${QaName}: failed on ${Serial}: $Why"); exit 1 }
function Format-MB([long] $Kb) { return ($Kb / 1024).ToString('0.0', [Globalization.CultureInfo]::InvariantCulture) + ' MB' }

# /data's row in `df -k /data`: {FreeKb, Line}, or $null when it can't be read for sure. The columns are found by the
# header's names; a row wrapped after a long device name is joined again. df may name a bind mount of the same file
# system instead of /data (/data/user/0): taken only when it is the one row df gave for /data.
function Read-DataDf {
    $r = Invoke-Adb $Serial @('shell', 'df', '-k', '/data')
    if ($r.Code -ne 0) { return $null }
    $lines = @($r.Out -split "`r?`n" | ForEach-Object { $_.Trim() } | Where-Object { $_ })
    $at = -1
    for ($i = 0; $i -lt $lines.Count; $i++) { if ($lines[$i] -match '^Filesystem\s') { $at = $i; break } }
    if ($at -lt 0) { return $null }
    $head = @($lines[$at] -replace 'Mounted on$', 'Mounted' -split '\s+')
    $unit = switch -Regex ($head[1]) { '^(1K|1024)-blocks$' { 1; break } '^1M-blocks$' { 1024; break } default { 0 } }
    $free = [array]::IndexOf($head, 'Available')
    $mount = [array]::IndexOf($head, 'Mounted')
    if ($unit -eq 0 -or $free -lt 0 -or $mount -ne $head.Count - 1) { return $null }
    $rows = @()
    $held = ''
    foreach ($line in @($lines | Select-Object -Skip ($at + 1))) {
        $cells = @("$held $line".Trim() -split '\s+')
        if ($cells.Count -eq 1) { $held = $cells[0]; continue }
        $held = ''
        if ($cells.Count -ne $head.Count -or $cells[$free] -notmatch '^\d{1,15}$') { return $null }
        $rows += [pscustomobject]@{ Mount = $cells[$mount]; FreeKb = [long]$cells[$free] * $unit; Line = ($cells -join ' ') }
    }
    $data = @($rows | Where-Object { $_.Mount -ceq '/data' })
    if ($data.Count -eq 0 -and $rows.Count -eq 1 -and $rows[0].Mount -cmatch '^/data/') { $data = $rows }
    if ($data.Count -ne 1) { return $null }
    return $data[0]
}

# The filler's size in bytes, -1 when there is none, $null when the device didn't say.
function Get-FillerBytes {
    $r = Invoke-Adb $Serial @('shell', 'stat', '-c', '%s', $Filler) -KeepErr
    $size = @($r.Out -split "`r?`n" | Where-Object { $_.Trim() -match '^\d{1,18}$' })
    if ($r.Code -eq 0 -and $size.Count -eq 1) { return [long]$size[0].Trim() }
    if ($r.Code -ne 0 -and $r.Out -match 'No such file or directory') { return -1L }
    return $null
}

# Removes the filler, or the run stops: only a device that says the file is missing counts as removed.
function Remove-Filler {
    $r = Invoke-Adb $Serial @('shell', 'rm', '-f', $Filler) -KeepErr
    if ((Get-FillerBytes) -ne -1) { Exit-Failed "could not confirm that $Filler is gone (rm exit $($r.Code)): run -Undo again. $($r.Out)" }
}

# Writes a filler of that many KB; $how and $w say how the last write went.
function Write-Filler([long] $Kb) {
    $script:how = 'fallocate'
    $script:w = Invoke-Adb $Serial @('shell', 'fallocate', '-l', "$($Kb * 1024)", $Filler) -KeepErr
    if ($w.Code -ne 0) {
        # The first piece starts the file afresh, so nothing a failed fallocate left counts twice. dd's exit code isn't the
        # verdict: "No space left" at the very end is fine when df says the free space is right.
        $script:how = 'dd'
        $total = [long][math]::Floor($Kb / 1024)
        for ($done = 0L; $done -lt $total; $done += $DdPieceMB) {
            $piece = @('shell', 'timeout', "$DdPieceSeconds", 'dd', 'if=/dev/zero', "of=$Filler", 'bs=1048576', "count=$([math]::Min($DdPieceMB, $total - $done))")
            if ($done -gt 0) { $piece += @("seek=$done", 'conv=notrunc') }
            $script:w = Invoke-Adb $Serial $piece -KeepErr
            if ($w.Code -ne 0) { break }
        }
    }
}

# One run at a time per serial: a dd fill still going would write its file again after an -Undo. Windows frees the lock
# when the process ends, however it ends; a mutex that can't be opened counts as held. QA_ADB, set only by the tests,
# keeps their fake device apart from the real one.
$md5 = [Security.Cryptography.MD5]::Create()
$hash = [BitConverter]::ToString($md5.ComputeHash([Text.Encoding]::UTF8.GetBytes("$env:QA_ADB|$($Serial -replace '^localhost:', '127.0.0.1:')".ToLowerInvariant()))).Replace('-', '')
try {
    $runLock = New-Object Threading.Mutex($false, "Global\mailcrane-fill-storage-$hash")
    $got = $runLock.WaitOne(0)
}
catch {
    $e = $_.Exception
    while ($e.InnerException) { $e = $e.InnerException }
    $got = $e -is [Threading.AbandonedMutexException]
}
if (-not $got) { Exit-Failed 'another run of this script is still under way there: nothing was changed. Wait for it to end or stop it, then run this again.' }

$before = Read-DataDf
if ($null -eq $before -and -not $Undo) { Exit-Failed "can't read /data's free space from df: nothing was changed." }
$old = Get-FillerBytes
if ($null -eq $old -and -not $Undo) { Exit-Failed "can't tell whether $Filler exists: nothing was changed." }

if ($Undo) {
    # -Undo is QA's only way to delete the filler, so an unclear df or stat doesn't stop the removal, only the exit 0.
    if ($null -eq $before -or $null -eq $old) {
        if ($old -ne -1) { Remove-Filler }
        $after = Read-DataDf
        $now = if ($null -eq $after) { "df can't be read" } else { "$(Format-MB $after.FreeKb) free on /data now" }
        $unread = if ($null -eq $before) { "df couldn't be read before" } else { "the filler's size couldn't be read before" }
        Exit-Failed "no filler is left, but the space isn't confirmed: $unread; $now."
    }
    if ($old -lt 0) {
        [Console]::Out.WriteLine("${QaName}: nothing to undo on ${Serial}: no filler; $(Format-MB $before.FreeKb) free on /data.")
        exit 0
    }
    Remove-Filler
    $after = Read-DataDf
    if ($null -eq $after) { Exit-Failed "the filler is gone, but df can't be read, so the space isn't confirmed." }
    $said = "$(Format-MB $before.FreeKb) free on /data before, $(Format-MB $after.FreeKb) after"
    if (($after.FreeKb - $before.FreeKb) -lt ($old / 1024 - $UndoToleranceMB * 1024)) {
        Exit-Failed "the filler ($(Format-MB ($old / 1024))) is gone, but its space did not come back: $said. df: $($after.Line)"
    }
    [Console]::Out.WriteLine("${QaName}: filler removed on ${Serial} ($(Format-MB ($old / 1024))): $said.")
    exit 0
}

# The [.] keeps pgrep from finding the shell that runs it. Exit 0: a dd of this filler, left by a stopped run, still goes.
if ((Invoke-Adb $Serial @('shell', 'pgrep', '-f', 'qa-fill-storage[.]bin')).Code -eq 0) {
    Exit-Failed 'a dd piece of a stopped run is still writing: nothing was changed. It ends by itself; run this again in a few minutes.'
}
if ($old -ge 0) {
    Remove-Filler
    $before = Read-DataDf
    if ($null -eq $before) { Exit-Failed "the earlier filler is removed, but df can't be read: nothing was written." }
}
$needKb = $before.FreeKb - [long]$LeaveMB * 1024
# Under 1 MB to fill is within the tolerance already.
if ($needKb -lt 1024) {
    [Console]::Out.WriteLine("${QaName}: nothing to fill on ${Serial}: /data has $(Format-MB $before.FreeKb) free, asked to leave $LeaveMB MB. No filler was written.")
    exit 0
}
Write-Filler $needKb
$size = Get-FillerBytes
$after = Read-DataDf
if ($size -gt 0 -and $null -ne $after -and $after.FreeKb -lt ($LeaveMB - $ToleranceMB) * 1024) {
    $needKb = [long][math]::Floor($size / 1024) - ([long]$LeaveMB * 1024 - $after.FreeKb)
    if ($needKb -ge 1024) {
        Remove-Filler
        Write-Filler $needKb
        $size = Get-FillerBytes
        $after = Read-DataDf
    }
}
if ($null -eq $size -or $size -lt 0 -or $null -eq $after) {
    Exit-Failed "can't confirm the filler ($how exit $($w.Code)); one may be left, so run -Undo. $($w.Out)"
}
if ($after.FreeKb -gt ($LeaveMB + $ToleranceMB) * 1024) {
    Exit-Failed "$(Format-MB $after.FreeKb) still free, asked to leave $LeaveMB MB ($how exit $($w.Code)); the filler is left, so run -Undo. df: $($after.Line) $($w.Out)"
}
if ($after.FreeKb -lt ($LeaveMB - $ToleranceMB) * 1024) {
    Exit-Failed "only $(Format-MB $after.FreeKb) free, asked to leave $LeaveMB MB: something else used the space meanwhile; the filler is left, so run -Undo. df: $($after.Line)"
}
[Console]::Out.WriteLine("${QaName}: filled /data on ${Serial}: filler $(Format-MB ($size / 1024)) ($how), df now says $(Format-MB $after.FreeKb) free (asked $LeaveMB MB). Run it with -Undo before any install and before the session ends.")
exit 0
