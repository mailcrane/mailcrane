<#
.SYNOPSIS
Takes one screen's light, dark and font-1.3 screenshots, and puts the night mode and font scale back (#722).

.DESCRIPTION
    scripts/fleet/qa/modes.ps1 -Shot <name> -Pr <n> -Sha <head sha> [-Serial <adb serial>] [-OutDir <folder>]

After the emulator check, it reads the device's night mode (`cmd uimode night`) and font scale, then for each
of light (night no, 1.0), dark (night yes, 1.0) and font-1.3 (night no, 1.3) sets them, checks that
app.mailcrane.debug has the focus, and takes the screenshot to <OutDir>/<name>-<mode>.png. OutDir defaults
to .worktrees/qa-artifacts/<pr>-<first 7 of the sha>/. The original night mode and font scale go back in a
finally block, so a failed screenshot, a lost focus or a Ctrl+C still restores them. A value it can't read
exactly (a failed read, or a night mode other than yes, no or auto, such as `custom` on Android 11+) is not
written back: that setting is left as the last mode set it, with a warning. Each restore result is checked
and the output says what was put back and what wasn't. Open the screen first (by hand or with qa-flow.ps1);
this helper changes no screen. Exits 0, 1 when a mode failed (the shots taken stay) or a setting was not
restored, 2 when the device isn't an emulator or an argument is wrong.

.PARAMETER Shot
A plain name: letters, digits, - and _.
#>
param(
    [Parameter(Mandatory)] [string] $Shot,
    [string] $Pr,
    [string] $Sha,
    [string] $Serial,
    [string] $OutDir,
    [string] $Config
)
$ErrorActionPreference = 'Stop'
$QaName = 'qa/modes'
. (Join-Path $PSScriptRoot 'common.ps1')
if ($Shot -notmatch '^[A-Za-z0-9_-]+$') { Exit-Refused '-Shot needs a plain name (letters, digits, - and _).' }
if (-not $OutDir) {
    if ($Pr -notmatch '^\d+$' -or $Sha -notmatch '^[0-9a-f]{7,40}$') { Exit-Refused 'give -Pr and -Sha (hex), or -OutDir.' }
    $OutDir = Join-Path (Get-QaArtifactRoot) "$Pr-$($Sha.Substring(0, 7))"
}
$Serial = Resolve-QaDevice $Serial $Config
# adb pull resolves a relative path against the process directory, not PowerShell's location.
$OutDir = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($OutDir)
New-Item -ItemType Directory -Force $OutDir | Out-Null
$settleMs = 1500
if ($env:QA_SETTLE_MS -match '^\d+$') { $settleMs = [int]$env:QA_SETTLE_MS }

# The original look, to put back: night mode yes, no or auto; font scale a number, or 'null' (nothing set,
# so the restore deletes it). $null means it couldn't be read exactly, and it is not written back.
$night0 = $null
$r = Invoke-Adb $Serial @('shell', 'cmd', 'uimode', 'night')
if ($r.Code -eq 0 -and $r.Out -match '(?im)^night mode:\s*(yes|no|auto)\s*$') { $night0 = $Matches[1].ToLower() }
$scale0 = $null
$r = Invoke-Adb $Serial @('shell', 'settings', 'get', 'system', 'font_scale')
# One line of the output is the value; a stray notice line beside it doesn't hide it.
$vals = @($r.Out -split "`n" | ForEach-Object { $_.Trim() } | Where-Object { $_ -match '^(\d+(\.\d+)?|null)$' })
if ($r.Code -eq 0 -and $vals.Count -eq 1) { $scale0 = $vals[0] }

$modes = @(
    @{ Name = 'light'; Night = 'no'; Scale = '1.0' },
    @{ Name = 'dark'; Night = 'yes'; Scale = '1.0' },
    @{ Name = 'font-1.3'; Night = 'no'; Scale = '1.3' }
)
$taken = @()
$err = $null
try {
    foreach ($m in $modes) {
        $a = Invoke-Adb $Serial @('shell', 'cmd', 'uimode', 'night', $m.Night)
        $b = Invoke-Adb $Serial @('shell', 'settings', 'put', 'system', 'font_scale', $m.Scale)
        if ($a.Code -ne 0 -or $b.Code -ne 0) { throw "could not set $($m.Name)" }
        # A look change recreates the foreground activity asynchronously.
        if ($settleMs -gt 0) { Start-Sleep -Milliseconds $settleMs }
        if (-not (Test-Foreground $Serial)) { throw "$QaPackage isn't in the foreground in $($m.Name) mode" }
        $png = Join-Path $OutDir "$Shot-$($m.Name).png"
        Remove-Item -LiteralPath $png -ErrorAction SilentlyContinue
        $remote = "/sdcard/qa-$Shot-$($m.Name).png"
        $c = Invoke-Adb $Serial @('shell', 'screencap', '-p', $remote)
        $d = if ($c.Code -eq 0) { Invoke-Adb $Serial @('pull', $remote, $png) } else { $c }
        Invoke-Adb $Serial @('shell', 'rm', '-f', $remote) | Out-Null
        if ($d.Code -ne 0 -or -not (Test-Path -LiteralPath $png)) { throw "the $($m.Name) screenshot failed" }
        $taken += $png
    }
}
catch { $err = $_.Exception.Message }
finally {
    # What was put back, and what wasn't: one line each, read after the shots.
    $restore = @()
    $notRestored = 0
    if ($null -eq $night0) {
        $restore += 'warning: night mode not restored: the original could not be read exactly (not yes, no or auto); set it by hand'
        $notRestored++
    }
    else {
        $a = Invoke-Adb $Serial @('shell', 'cmd', 'uimode', 'night', $night0)
        if ($a.Code -eq 0) { $restore += "night mode restored to $night0" }
        else { $restore += "night mode NOT restored to $night0 (adb exit $($a.Code))"; $notRestored++ }
    }
    if ($null -eq $scale0) {
        $restore += 'warning: font scale not restored: the original could not be read; set it by hand'
        $notRestored++
    }
    else {
        $b = if ($scale0 -eq 'null') { Invoke-Adb $Serial @('shell', 'settings', 'delete', 'system', 'font_scale') }
        else { Invoke-Adb $Serial @('shell', 'settings', 'put', 'system', 'font_scale', $scale0) }
        $label = if ($scale0 -eq 'null') { 'default' } else { $scale0 }
        if ($b.Code -eq 0) { $restore += "font scale restored to $label" }
        else { $restore += "font scale NOT restored to $label (adb exit $($b.Code))"; $notRestored++ }
    }
}
foreach ($t in $taken) { Write-Output $t }
if ($err) { Write-Output "qa/modes: $err" }
else { Write-Output "qa/modes: $($taken.Count) screenshots in $OutDir" }
foreach ($l in $restore) { Write-Output "qa/modes: $l" }
if ($err -or $notRestored -gt 0) { exit 1 }
exit 0
