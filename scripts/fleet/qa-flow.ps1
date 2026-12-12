<#
.SYNOPSIS
Runs a whole tap, type, wait-for-text and screenshot sequence on the emulator in one call (#2016), so QA
spends one turn on it, not one per tap and per sleep.

.DESCRIPTION
  scripts/fleet/qa-flow.ps1 -Flow <file> [-Serial <adb serial>] [-OutDir <folder>] [-Config <emulators.json>]

The flow file has one step per line; blank lines and lines starting with # are ignored:
  tap <x> <y>                  adb input tap
  swipe <x1> <y1> <x2> <y2> [ms]
  text <words>                 adb input text; only letters, digits, space and @ . _ - are allowed
  key <name>                   BACK, HOME, ENTER, TAB or DEL (or a KEYCODE_ name)
  sleep <seconds>              at most 60
  wait-text "<text>" [seconds] polls the screen (uiautomator dump) inside the script, once a second
                               (QA_FLOW_POLL_MS for tests; ASCII text only), until the text is on screen; default 20 s.
                               The match is the WHOLE text or content description of one node, case-sensitive:
                               "Reply" does not match "noreply@example.com" or "reply". A timeout fails the
                               step (and says so when uiautomator never got an idle screen). It never costs a turn.
  shot <name>                  one screenshot, <name>.png
  shots <name>                 light, dark and large text (font_scale 1.3): <name>-light.png, -dark.png,
                               -large.png; light and 1.0 are put back afterwards, even after a failure.

Safety: the device must be an emulator (`getprop ro.kernel.qemu` or `ro.boot.qemu` is 1, like emu.ps1 and
qa-batch.ps1); anything else is refused before any other adb call. Without -Serial the first enabled
emulator of qa-emulators.json is used.

Output (under 1 KB on success): one line with each screenshot path, then `qa-flow: ok, <n> steps, <m> shots`.
On a failure: `qa-flow: FAIL step <n> (<line>): <why>` (steps after it don't run) and exit 1.
Exit codes: 0 ok, 1 a step failed, 2 refused (bad flow, not an emulator, device down).
Screenshots go to -OutDir, default .worktrees/qa-artifacts/flow-<flow name>/ of the main checkout.

For the tests: QA_FLOW_ADB swaps adb for a fake.
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory)] [string] $Flow,
    [string] $Serial,
    [string] $OutDir,
    [string] $Config
)
$ErrorActionPreference = 'Stop'

function Exit-Refused([string] $Why) { [Console]::Out.WriteLine("qa-flow: refused: $Why"); exit 2 }
$adbExe = if ($env:QA_FLOW_ADB) { $env:QA_FLOW_ADB } else { 'adb' }
. (Join-Path $PSScriptRoot 'emu-guard.ps1')
$pollMs = 1000
if ($env:QA_FLOW_POLL_MS -match '^\d+$') { $pollMs = [int]$env:QA_FLOW_POLL_MS }

if (-not (Test-Path -LiteralPath $Flow -PathType Leaf)) { Exit-Refused "no flow file at $Flow." }

# ---- parse the whole flow first, so a typo fails before the first tap
$steps = @()
$n = 0
foreach ($raw in (Get-Content -LiteralPath $Flow -Encoding UTF8)) {
    $line = "$raw".Trim()
    if (-not $line -or $line.StartsWith('#')) { continue }
    $n++
    $bad = $null
    $name = ($line -split '\s+', 2)[0]
    $rest = if ($line.Length -gt $name.Length) { $line.Substring($name.Length).Trim() } else { '' }
    # Doubled spaces and tabs outside quotes are one space (so aligned columns still parse).
    if ($name -ne 'wait-text') { $rest = $rest -replace '\s+', ' ' }
    $arg = $null
    switch ($name) {
        'tap' { if ($rest -notmatch '^\d+ \d+$') { $bad = 'tap needs <x> <y>' } else { $arg = $rest -split ' ' } }
        'swipe' { if ($rest -notmatch '^\d+ \d+ \d+ \d+( \d+)?$') { $bad = 'swipe needs <x1> <y1> <x2> <y2> [ms]' } else { $arg = $rest -split ' ' } }
        'text' { if ($rest -notmatch '^[A-Za-z0-9 @._-]+$') { $bad = 'text takes only letters, digits, space and @ . _ -' } else { $arg = $rest } }
        'key' { if ($rest -notmatch '^[A-Za-z0-9_]+$') { $bad = 'key needs a name such as BACK' } else { $arg = $rest } }
        'sleep' { if ($rest -notmatch '^\d{1,2}(\.\d+)?$' -or [double]$rest -gt 60) { $bad = 'sleep needs seconds, at most 60' } else { $arg = [double]$rest } }
        'wait-text' {
            if ($rest -notmatch '^"([^"]+)"(?: (\d{1,3}))?$') { $bad = 'wait-text needs "<text>" [seconds]' }
            else { $arg = @($Matches[1], $(if ($Matches[2]) { [int]$Matches[2] } else { 20 })) }
        }
        { $_ -in 'shot', 'shots' } { if ($rest -notmatch '^[A-Za-z0-9_-]+$') { $bad = "$name needs a plain name" } else { $arg = $rest } }
        default { $bad = "unknown step '$name'" }
    }
    if ($bad) { Exit-Refused "flow line $n ($line): $bad." }
    $steps += [pscustomobject]@{ N = $n; Line = $line; Name = $name; Arg = $arg }
}
if ($steps.Count -eq 0) { Exit-Refused "the flow has no steps." }

# ---- the device: an emulator, checked before any other adb call
if (-not $Serial) {
    $cfg = if ($Config) { $Config } else { Join-Path $PSScriptRoot 'qa-emulators.json' }
    try { $emus = @(Read-EmulatorConfig $cfg) } catch { Exit-Refused "cannot read $cfg ($($_.Exception.Message))" }
    if ($emus.Count -eq 0) { Exit-Refused "no enabled emulator in $cfg." }
    $Serial = Get-Serial $emus[0]
}
if ($Serial -notmatch '^[A-Za-z0-9.:_-]+$') { Exit-Refused "odd serial." }
if (-not (Test-DeviceState $Serial)) { Exit-Refused "$Serial is offline or not connected." }
if (-not (Test-IsEmulator $Serial)) { Exit-Refused "$Serial is not an emulator (ro.kernel.qemu / ro.boot.qemu isn't 1). Nothing was done." }

if (-not $OutDir) {
    # Invoke-Native: git's stderr outside a repository would otherwise be a terminating error under Stop.
    $g = Invoke-Native 'git' @('rev-parse', '--path-format=absolute', '--git-common-dir')
    $common = $g.Out.Trim()
    if ($g.Code -ne 0 -or -not $common) { Exit-Refused 'not inside the repository: pass -OutDir.' }
    $OutDir = Join-Path (Split-Path $common -Parent) ('.worktrees/qa-artifacts/flow-' + [IO.Path]::GetFileNameWithoutExtension($Flow))
}
# adb pull resolves a relative path against the process directory, not PowerShell's location: make it absolute.
$OutDir = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($OutDir)
New-Item -ItemType Directory -Force $OutDir | Out-Null

# ---- steps
function Invoke-Step([string[]] $AdbArgs) {
    $r = Invoke-Adb $Serial $AdbArgs
    if ($r.Code -ne 0) { throw "adb $($AdbArgs[0]) failed (exit $($r.Code))" }
}
# A look change (night mode, font scale) recreates the foreground activity asynchronously: give it time.
function Wait-Settled { Start-Sleep -Milliseconds ([Math]::Max(200, 2 * $pollMs)) }
function Save-Shot([string] $Name) {
    $file = Join-Path $OutDir "$Name.png"
    Invoke-Step @('shell', 'screencap', '-p', '/sdcard/qa-flow.png')
    Invoke-Step @('pull', '/sdcard/qa-flow.png', $file)
    Invoke-Adb $Serial @('shell', 'rm', '-f', '/sdcard/qa-flow.png') | Out-Null
    if (-not (Test-Path -LiteralPath $file)) { throw "screenshot $Name.png was not saved" }
    Write-Output $file
    $script:shotCount++
}
function Wait-Text([string] $Text, [int] $Seconds) {
    # The whole attribute value must equal the text, case-sensitively. Forms tried: Android's own escaping
    # (& < > " only, an apostrophe stays), the .NET one (also &apos;), the plain text, and &apos; alone.
    $android = $Text.Replace('&', '&amp;').Replace('<', '&lt;').Replace('>', '&gt;').Replace('"', '&quot;')
    $needles = @($android, [Security.SecurityElement]::Escape($Text), $Text, ($Text -replace "'", '&apos;')) | Select-Object -Unique
    $deadline = [DateTime]::UtcNow.AddSeconds($Seconds)
    $idleError = $false
    do {
        $dump = (Invoke-Adb $Serial @('shell', 'uiautomator', 'dump', '/dev/tty') -KeepErr).Out
        if ($dump -match 'could not get idle state') { $idleError = $true }
        foreach ($needle in $needles) { if ($dump -cmatch ('(?:^|\s)(?:text|content-desc)="' + [regex]::Escape($needle) + '"')) { return } }
        Start-Sleep -Milliseconds $pollMs
    } while ([DateTime]::UtcNow -lt $deadline)
    $why = if ($idleError) { " (uiautomator said 'could not get idle state': the screen never went idle, e.g. an animation or a sync spinner; wait for it to stop first)" } else { '' }
    throw "timeout after $Seconds s waiting for text '$Text'$why"
}

$script:shotCount = 0
$touchedLook = $false
$done = 0
try {
    foreach ($s in $steps) {
        try {
            switch ($s.Name) {
                'tap' { Invoke-Step (@('shell', 'input', 'tap') + $s.Arg) }
                'swipe' { Invoke-Step (@('shell', 'input', 'swipe') + $s.Arg) }
                'text' { Invoke-Step @('shell', 'input', 'text', ($s.Arg -replace ' ', '%s')) }
                'key' { $k = $s.Arg.ToUpperInvariant(); if (-not $k.StartsWith('KEYCODE_')) { $k = "KEYCODE_$k" }; Invoke-Step @('shell', 'input', 'keyevent', $k) }
                'sleep' { Start-Sleep -Milliseconds ([int]($s.Arg * 1000)) }
                'wait-text' { Wait-Text $s.Arg[0] $s.Arg[1] }
                'shot' { Save-Shot $s.Arg }
                'shots' {
                    $touchedLook = $true
                    Invoke-Step @('shell', 'cmd', 'uimode', 'night', 'no'); Invoke-Step @('shell', 'settings', 'put', 'system', 'font_scale', '1.0')
                    Wait-Settled
                    Save-Shot "$($s.Arg)-light"
                    Invoke-Step @('shell', 'cmd', 'uimode', 'night', 'yes')
                    Wait-Settled
                    Save-Shot "$($s.Arg)-dark"
                    Invoke-Step @('shell', 'cmd', 'uimode', 'night', 'no'); Invoke-Step @('shell', 'settings', 'put', 'system', 'font_scale', '1.3')
                    Wait-Settled
                    Save-Shot "$($s.Arg)-large"
                    Invoke-Step @('shell', 'settings', 'put', 'system', 'font_scale', '1.0')
                    Wait-Settled
                }
            }
        }
        catch {
            Write-Output "qa-flow: FAIL step $($s.N) ($($s.Line)): $($_.Exception.Message)"
            exit 1
        }
        $done++
    }
}
finally {
    if ($touchedLook) {
        $a = Invoke-Adb $Serial @('shell', 'cmd', 'uimode', 'night', 'no')
        $b = Invoke-Adb $Serial @('shell', 'settings', 'put', 'system', 'font_scale', '1.0')
        if ($a.Code -ne 0 -or $b.Code -ne 0) { Write-Output "qa-flow: WARNING: could not put light and 1.0 back on $Serial; do it by hand." }
    }
}
Write-Output "qa-flow: ok, $done steps, $($script:shotCount) shots"
exit 0
