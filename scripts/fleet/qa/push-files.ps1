<#
.SYNOPSIS
Puts N synthetic files in the emulator's Download folder for a multi-select share check, or removes them (#2867).

.DESCRIPTION
    scripts/fleet/qa/push-files.ps1 -Count <1..200> [-Kind txt|jpg|pdf] [-Serial <adb serial>] [-Config <emulators.json>]
    scripts/fleet/qa/push-files.ps1 -Clear [-Serial <adb serial>] [-Config <emulators.json>]

QA's recipes for a share of many files (#1956, #2028) need N files in /sdcard/Download before the picker or the
share sheet is opened, and raw `adb push` is refused for QA by design. This helper is the trusted way.

With -Count it writes the files locally in a private temp folder (qa-share-001.<ext> ... qa-share-<N>.<ext>, fixed
names and fixed small content; -Kind picks txt (the default), a 1x1 jpg or a one-page pdf, all built into this
script), empties /sdcard/Download/qa-share/ on the device, pushes the folder there, runs a media scan so the
picker and the share sheet see the files, and checks that the device lists exactly N files. With -Clear it removes
/sdcard/Download/qa-share/ and runs the scan. Nothing else on the device is touched: the remote folder is a constant
of this script, no parameter names a remote path, and every remote path goes through Assert-QaRemotePath, which
accepts only that folder and what is directly under it.

The device is chosen and checked as in device.ps1 (common.ps1: the first enabled emulator of qa-emulators.json, or
-Serial; it must be up and report ro.kernel.qemu or ro.boot.qemu = 1). A phone is refused (exit 2) before anything
is pushed. The argument checks run first and need no device.

Exit 0: done. 1: the push, the file count or the clean-up failed. 2: refused (a bad argument, or not an emulator).
A failed media scan is a warning only (the files are on the device; the document picker lists them without it).
QA_ADB swaps adb for a fake in the tests.
#>
param(
    [int] $Count = 0,
    [ValidateSet('txt', 'jpg', 'pdf')] [string] $Kind = 'txt',
    [switch] $Clear,
    [string] $Serial,
    [string] $Config
)
$ErrorActionPreference = 'Stop'
$QaName = 'qa/push-files'
. (Join-Path $PSScriptRoot 'common.ps1')

$RemoteRoot = '/sdcard/Download/qa-share'

# A remote path this helper may name: the folder itself, or one name directly under it. Anything else (another
# folder, a parent, a `..`, a glob, a space or a shell character) stops the run before adb is called.
function Assert-QaRemotePath([string] $Path) {
    $ok = ($Path -ceq $RemoteRoot) -or ($Path -cmatch '\A/sdcard/Download/qa-share/(?!\.+\z)[A-Za-z0-9._-]+\z')
    if (-not $ok) { Exit-Refused "remote path '$Path' is not under $RemoteRoot. Nothing was done." }
    return $Path
}

# ---- the arguments, before any device is touched
if ($Clear) {
    if ($PSBoundParameters.ContainsKey('Count') -or $PSBoundParameters.ContainsKey('Kind')) { Exit-Refused '-Clear takes no -Count or -Kind.' }
}
elseif ($Count -lt 1 -or $Count -gt 200) { Exit-Refused '-Count must be 1 to 200 (or use -Clear).' }

function Say([string] $Text) { [Console]::Out.WriteLine("${QaName}: $Text") }

# A media scan so the picker and the share sheet see what changed: the volume scan of the media provider, and the
# older broadcast for the folder. One of them working is enough; neither is a failure of the run.
function Invoke-QaScan([string] $Device) {
    $a = Invoke-Adb $Device @('shell', 'content', 'call', '--uri', 'content://media/', '--method', 'scan_volume', '--arg', 'external_primary') -KeepErr
    $b = Invoke-Adb $Device @('shell', 'am', 'broadcast', '-a', 'android.intent.action.MEDIA_SCANNER_SCAN_FILE', '-d', "file://$(Assert-QaRemotePath $RemoteRoot)") -KeepErr
    $aBad = ($a.Code -ne 0 -or $a.Out -match 'Error|Exception')
    $bBad = ($b.Code -ne 0 -or $b.Out -match 'Error|Exception')
    if ($aBad -and $bBad) { Say 'warning: the media scan did not run; the document picker still lists the files.' }
}

# The names directly under the remote folder, as the device lists them ($null when the call fails).
function Get-QaRemoteNames([string] $Device) {
    $r = Invoke-Adb $Device @('shell', 'ls', '-1', (Assert-QaRemotePath $RemoteRoot)) -KeepErr
    # adb prints ls's error on stderr (hence -KeepErr), and an older adb exits 0 after it: the text decides.
    if ($r.Out -match 'No such file or directory') { return ,@() }
    if ($r.Code -ne 0) { return $null }
    return ,@($r.Out -split "`n" | ForEach-Object { $_.Trim() } | Where-Object { $_ })
}

$dev = Resolve-QaDevice $Serial $Config

if ($Clear) {
    $r = Invoke-Adb $dev @('shell', 'rm', '-rf', (Assert-QaRemotePath $RemoteRoot)) -KeepErr
    if ($r.Code -ne 0) { Say "could not remove $RemoteRoot on ${dev}: $($r.Out)"; exit 1 }
    Invoke-QaScan $dev
    $left = Get-QaRemoteNames $dev
    if ($null -eq $left -or $left.Count -gt 0) { Say "$RemoteRoot is still there after the removal on $dev."; exit 1 }
    Say "removed $RemoteRoot on $dev."
    exit 0
}

# ---- the fixtures: fixed bytes, no clock, no random
function Get-QaFixtureBytes([string] $Kind, [int] $Index) {
    $name = 'qa-share-{0:000}' -f $Index
    switch ($Kind) {
        'txt' { return [Text.Encoding]::ASCII.GetBytes("$name`nSynthetic QA share file.`n") }
        'jpg' {
            # An 8x8 grey baseline JPEG.
            return [Convert]::FromBase64String('/9j/4AAQSkZJRgABAQEAYABgAAD/2wBDAAMCAgMCAgMDAwMEAwMEBQgFBQQEBQoHBwYIDAoMDAsKCwsNDhIQDQ4RDgsLEBYQERMUFRUVDA8XGBYUGBIUFRT/2wBDAQMEBAUEBQkFBQkUDQsNFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBT/wAARCAAIAAgDASIAAhEBAxEB/8QAHwAAAQUBAQEBAQEAAAAAAAAAAAECAwQFBgcICQoL/8QAtRAAAgEDAwIEAwUFBAQAAAF9AQIDAAQRBRIhMUEGE1FhByJxFDKBkaEII0KxwRVS0fAkM2JyggkKFhcYGRolJicoKSo0NTY3ODk6Q0RFRkdISUpTVFVWV1hZWmNkZWZnaGlqc3R1dnd4eXqDhIWGh4iJipKTlJWWl5iZmqKjpKWmp6ipqrKztLW2t7i5usLDxMXGx8jJytLT1NXW19jZ2uHi4+Tl5ufo6erx8vP09fb3+Pn6/8QAHwEAAwEBAQEBAQEBAQAAAAAAAAECAwQFBgcICQoL/8QAtREAAgECBAQDBAcFBAQAAQJ3AAECAxEEBSExBhJBUQdhcRMiMoEIFEKRobHBCSMzUvAVYnLRChYkNOEl8RcYGRomJygpKjU2Nzg5OkNERUZHSElKU1RVVldYWVpjZGVmZ2hpanN0dXZ3eHl6goOEhYaHiImKkpOUlZaXmJmaoqOkpaanqKmqsrO0tba3uLm6wsPExcbHyMnK0tPU1dbX2Nna4uPk5ebn6Onq8vP09fb3+Pn6/9oADAMBAAIRAxEAPwAooooA/9k=')
        }
        'pdf' {
            $objs = @(
                '<< /Type /Catalog /Pages 2 0 R >>',
                '<< /Type /Pages /Kids [3 0 R] /Count 1 >>',
                '<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] >>'
            )
            $sb = New-Object Text.StringBuilder
            [void]$sb.Append("%PDF-1.4`n")
            $offsets = @()
            for ($i = 0; $i -lt $objs.Count; $i++) {
                $offsets += $sb.Length
                [void]$sb.Append("$($i + 1) 0 obj`n$($objs[$i])`nendobj`n")
            }
            $xref = $sb.Length
            [void]$sb.Append("xref`n0 $($objs.Count + 1)`n0000000000 65535 f `n")
            foreach ($o in $offsets) { [void]$sb.Append(('{0:0000000000} 00000 n ' -f $o) + "`n") }
            [void]$sb.Append("trailer`n<< /Size $($objs.Count + 1) /Root 1 0 R >>`nstartxref`n$xref`n%%EOF`n")
            return [Text.Encoding]::ASCII.GetBytes($sb.ToString())
        }
    }
}

$work = Join-Path ([IO.Path]::GetTempPath()) "qa-push-files-$([guid]::NewGuid().ToString('N'))"
$local = Join-Path $work 'qa-share'
try {
    # A new folder every run: a killed run's files (or a reused PID) never reach the push.
    New-Item -ItemType Directory -Force $local | Out-Null
    for ($i = 1; $i -le $Count; $i++) {
        [IO.File]::WriteAllBytes((Join-Path $local ('qa-share-{0:000}.{1}' -f $i, $Kind)), (Get-QaFixtureBytes $Kind $i))
    }

    # A folder from an earlier run goes first, so a smaller N doesn't leave the older files behind; and the push of
    # the folder `qa-share` into /sdcard/Download/ then creates /sdcard/Download/qa-share (it would nest in an old one).
    $r = Invoke-Adb $dev @('shell', 'rm', '-rf', (Assert-QaRemotePath $RemoteRoot)) -KeepErr
    if ($r.Code -ne 0) { Say "could not empty ${RemoteRoot}: $($r.Out)"; exit 1 }
    $r = Invoke-Adb $dev @('push', $local, '/sdcard/Download/') -KeepErr
    if ($r.Code -ne 0) { Say "adb push failed on ${dev}: $($r.Out)"; exit 1 }
    Invoke-QaScan $dev

    $names = Get-QaRemoteNames $dev
    if ($null -eq $names -or $names.Count -ne $Count) {
        Say "expected $Count files in $RemoteRoot on $dev, found $(if ($null -eq $names) { 'no listing' } else { $names.Count })."
        exit 1
    }
    $last = 'qa-share-{0:000}.{1}' -f $Count, $Kind
    Say "pushed $Count $Kind file(s) (qa-share-001.$Kind ... $last) to $RemoteRoot on $dev."
    exit 0
}
finally { Remove-Item -LiteralPath $work -Recurse -Force -ErrorAction SilentlyContinue }
