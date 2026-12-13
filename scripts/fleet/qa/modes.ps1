<#
.SYNOPSIS
Takes one screen's light, dark and font-1.3 screenshots, and puts the night mode and font scale back (#722).

.DESCRIPTION
    scripts/fleet/qa/modes.ps1 -Shot <name> -Pr <n> -Sha <head sha> [-Serial <adb serial>] [-OutDir <folder>]

After the emulator check, it reads the device's night mode (`cmd uimode night`) and font scale, then for each
of light (night no, 1.0), dark (night yes, 1.0) and font-1.3 (night no, 1.3) sets them, checks that
app.mailcrane.debug has the focus, and takes the screenshot to <OutDir>/<name>-<mode>.png. OutDir defaults
to .worktrees/qa-artifacts/<pr>-<first 7 of the sha>/. The original night mode and font scale go back in a
finally block, so a failed screenshot, a lost focus or a Ctrl+C still restores them. Open the screen first
(by hand or with qa-flow.ps1); this helper changes no screen. Exits 0, 1 when a mode failed (the shots taken
stay), 2 when the device isn't an emulator or an argument is wrong.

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

# The original look, to put back: night mode yes, no or auto; font scale a number, or nothing set.
$night0 = 'no'
$r = Invoke-Adb $Serial @('shell', 'cmd', 'uimode', 'night')
if ($r.Out -match '(?i)night mode:\s*(yes|no|auto)') { $night0 = $Matches[1].ToLower() }
$scale0 = ''
$r = Invoke-Adb $Serial @('shell', 'settings', 'get', 'system', 'font_scale')
if ($r.Out -match '^\d+(\.\d+)?$') { $scale0 = $r.Out }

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
    Invoke-Adb $Serial @('shell', 'cmd', 'uimode', 'night', $night0) | Out-Null
    if ($scale0) { Invoke-Adb $Serial @('shell', 'settings', 'put', 'system', 'font_scale', $scale0) | Out-Null }
    else { Invoke-Adb $Serial @('shell', 'settings', 'delete', 'system', 'font_scale') | Out-Null }
}
foreach ($t in $taken) { Write-Output $t }
if ($err) { Write-Output "qa/modes: $err; night mode and font scale are back to $night0 and $(if ($scale0) { $scale0 } else { 'default' })"; exit 1 }
Write-Output "qa/modes: $($taken.Count) screenshots in $OutDir; night mode and font scale restored"
exit 0
