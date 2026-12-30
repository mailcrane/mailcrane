<#
.SYNOPSIS
Runs a whole tap, type, wait-for-text and screenshot sequence on the emulator in one call (#2016), so QA
spends one turn on it, not one per tap and per sleep.

.DESCRIPTION
  scripts/fleet/qa-flow.ps1 -Flow <file> [-Serial <adb serial>] [-OutDir <folder>] [-Config <emulators.json>]

The flow file has one step per line; blank lines and lines starting with # are ignored:
  tap <x> <y>                  adb input tap
  swipe <x1> <y1> <x2> <y2> [ms]
  text <words>                 adb input text; only letters, digits, space and @ . _ - : / are allowed (a colon, as in
                               in:Archive, has no meaning to the device shell, so it goes through unquoted, #3001;
                               nor has a slash, as in a JMAP session URL, #3122)
  key <name>                   BACK, HOME, ENTER, TAB or DEL (or a KEYCODE_ name, or a number such as 111, ESCAPE,
                               which hides the keyboard)
  sleep <seconds>              at most 60
  wait-text "<text>" [seconds] polls the screen (`adb exec-out uiautomator dump /dev/tty`) inside the script, once a second
                               (QA_FLOW_POLL_MS for tests; ASCII text only), until the text is on screen; default 20 s.
                               The match is the WHOLE text or content description of one node, case-sensitive:
                               "Reply" does not match "noreply@example.com" or "reply". A timeout fails the
                               step (and says so when uiautomator never got an idle screen). It never costs a turn.
  tap-text "<text>" [seconds] [first|last]
                               polls like wait-text, then taps the centre of the node whose text or content-desc is
                               the whole text (the first such node on screen, or the last with "last"; default wait
                               10 s). Fails with a clear message when the text never shows or its node has no bounds (#722).
  tap-text-if "<text>" [seconds]
                               taps like tap-text, but when the text doesn't show within the seconds (default 3) the
                               step is done and the flow goes on: for a dialog that only some builds show (#2211).
  hide-keyboard                presses BACK only while `dumpsys input_method` says mInputShown=true, so it never
                               leaves the screen when no keyboard is up (key 111 doesn't hide it on the emulator, #2211)
  clear                        empties the focused text field: End on its own, a pause (QA_FLOW_CLEAR_MS, 800), then
                               64 Delete presses (End and the Deletes in one call sometimes left a character, #2211)
  text-env <NAME>              types the value of the environment variable NAME (a secret stays out of the flow
                               file and out of every message: only the name is printed); it takes the same
                               characters as text, and fails when NAME is unset or has others. The value is on the adb
                               command line while it is typed, so use it for the public dev-mail password only
  rotate portrait|landscape [seconds]
                               turns the screen (#2878): auto-rotate off (`settings put system accelerometer_rotation 0`),
                               then user_rotation 0 (portrait) or 1 (landscape), then polls `dumpsys window` until it
                               reports that rotation; fails after the timeout: 10 s, or the 1 to 10
                               seconds given (QA_FLOW_ROTATE_S sets the default for tests). The number only shortens the
                               timeout; the step returns as soon as dumpsys shows the turn. Add `sleep` to hold it. Portrait is put
                               back, and auto-rotate as it was, when the flow ends, even after a failure.
  kill-app                     process death (#2974): HOME, polls `dumpsys window` until the debug app has no focus, then
                               `am kill app.mailcrane.debug` (sent once more if the process survives; that package only, fixed in the script: no argument, and
                               nothing from the flow file reaches it), then polls `pidof` until the process is gone.
                               `am kill` spares a process with a foreground service (#3053): if it is still there after half
                               the timeout (once, after it, when a slow adb used the window up), the step runs `run-as app.mailcrane.debug kill -9 <pid>` (the debug build is
                               debuggable; emulator only) and prints which way it went. That is a real process death, not
                               force-stop, so relaunch restores saved state. Fails when it is still there after 10 s
                               (QA_FLOW_KILL_S for tests). HOME comes first. Saved state stays on disk.
  relaunch                     starts the debug app again (`monkey -p app.mailcrane.debug -c LAUNCHER 1`) and polls
                               until it has the focus (up to 20 s, QA_FLOW_LAUNCH_S), so it restores its saved state
                               after a kill-app. Fails when it never comes up; waits until the screen settles.
  font 1.0|1.15|1.3|1.5|2.0    holds that font scale (`settings put system font_scale`) for the steps after it, until the
                               flow ends or another font step (#3070): for a screen that needs several steps at a large
                               scale (a snackbar, a dialog) and then `shot`. Only those five values; anything else (3.0,
                               1,3, none) refuses the flow. The first font step reads the scale as it was, and the flow
                               puts it back when it ends, even after a failure (`settings delete` when none was set; a
                               scale that couldn't be read isn't guessed: a warning says so). Waits for the screen to
                               settle after each change. `shots` after a font step is refused, as it resets the scale.
  shot <name>                  one screenshot, <name>.png
  shots <name>                 light, dark and large text (font_scale 1.3): <name>-light.png, -dark.png,
                               -large.png; light and 1.0 are put back afterwards, even after a failure. It resets the
                               font scale, so it can't follow a font step: use font and shot to hold a scale.

Safety: the device must be an emulator (`getprop ro.kernel.qemu` or `ro.boot.qemu` is 1, like emu.ps1 and
qa-batch.ps1); anything else is refused before any other adb call. Without -Serial the first enabled
emulator of qa-emulators.json is used.

Output (under 1 KB on success): one line with each screenshot path, then `qa-flow: ok, <n> steps, <m> shots`.
On a failure: `qa-flow: FAIL step <n> (<line>): <why>` (steps after it don't run) and exit 1.
Exit codes: 0 ok, 1 a step failed, 2 refused (bad flow, not an emulator, device down).
Screenshots go to -OutDir, default .worktrees/qa-artifacts/flow-<flow name>/ of the main checkout.

The dump must hold at least one <node>: a dump that is empty, only the status line, or has no node is retried until
the time is up and then reported with its byte count (#2211). Without adb on PATH, platform-tools of ANDROID_HOME
or ANDROID_SDK_ROOT is used; with neither the run is refused naming both.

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
. (Join-Path $PSScriptRoot 'emu-guard.ps1')
try { $adbExe = Find-AdbExe $env:QA_FLOW_ADB } catch { Exit-Refused $_.Exception.Message }
$pollMs = 1000
if ($env:QA_FLOW_POLL_MS -match '^\d+$') { $pollMs = [int]$env:QA_FLOW_POLL_MS }
$clearMs = 800
if ($env:QA_FLOW_CLEAR_MS -match '^\d+$') { $clearMs = [int]$env:QA_FLOW_CLEAR_MS }

if (-not (Test-Path -LiteralPath $Flow -PathType Leaf)) { Exit-Refused "no flow file at $Flow." }

# ---- parse the whole flow first, so a typo fails before the first tap
$steps = @()
$n = 0
$sawFont = $false
foreach ($raw in (Get-Content -LiteralPath $Flow -Encoding UTF8)) {
    $line = "$raw".Trim()
    if (-not $line -or $line.StartsWith('#')) { continue }
    $n++
    $bad = $null
    $name = ($line -split '\s+', 2)[0]
    $rest = if ($line.Length -gt $name.Length) { $line.Substring($name.Length).Trim() } else { '' }
    # Doubled spaces and tabs outside quotes are one space (so aligned columns still parse).
    if ($name -notin 'wait-text', 'tap-text', 'tap-text-if') { $rest = $rest -replace '\s+', ' ' }
    $arg = $null
    switch ($name) {
        'tap' { if ($rest -notmatch '^\d+ \d+$') { $bad = 'tap needs <x> <y>' } else { $arg = $rest -split ' ' } }
        'swipe' { if ($rest -notmatch '^\d+ \d+ \d+ \d+( \d+)?$') { $bad = 'swipe needs <x1> <y1> <x2> <y2> [ms]' } else { $arg = $rest -split ' ' } }
        'text' { if ($rest -notmatch '^[A-Za-z0-9 @._:/-]+$') { $bad = 'text takes only letters, digits, space and @ . _ - : /' } else { $arg = $rest } }
        'key' { if ($rest -notmatch '^[A-Za-z0-9_]+$') { $bad = 'key needs a name such as BACK' } else { $arg = $rest } }
        'sleep' { if ($rest -notmatch '^\d{1,2}(\.\d+)?$' -or [double]$rest -gt 60) { $bad = 'sleep needs seconds, at most 60' } else { $arg = [double]$rest } }
        'wait-text' {
            if ($rest -notmatch '^"([^"]+)"(?: (\d{1,3}))?$') { $bad = 'wait-text needs "<text>" [seconds]' }
            else { $arg = @($Matches[1], $(if ($Matches[2]) { [int]$Matches[2] } else { 20 })) }
        }
        'tap-text' {
            if ($rest -notmatch '^"([^"]+)"(?: (\d{1,3}))?(?: (first|last))?$') { $bad = 'tap-text needs "<text>" [seconds] [first|last]' }
            else { $arg = @($Matches[1], $(if ($Matches[2]) { [int]$Matches[2] } else { 10 }), $(if ($Matches[3]) { $Matches[3] } else { 'first' })) }
        }
        'tap-text-if' {
            if ($rest -notmatch '^"([^"]+)"(?: (\d{1,3}))?$') { $bad = 'tap-text-if needs "<text>" [seconds]' }
            else { $arg = @($Matches[1], $(if ($Matches[2]) { [int]$Matches[2] } else { 3 }), 'first') }
        }
        'rotate' {
            if ($rest -cnotmatch '^(portrait|landscape)(?: ([1-9]|10))?$') { $bad = "rotate needs portrait or landscape and optionally seconds, 1 to 10 (got '$rest')" }
            else { $arg = @($Matches[1], $(if ($Matches[2]) { [int]$Matches[2] } else { $null })) }
        }
        'kill-app' { if ($rest) { $bad = 'kill-app takes no argument' } else { $arg = '' } }
        'relaunch' { if ($rest) { $bad = 'relaunch takes no argument' } else { $arg = '' } }
        'hide-keyboard' { if ($rest) { $bad = 'hide-keyboard takes no argument' } else { $arg = '' } }
        'clear' { if ($rest) { $bad = 'clear takes no argument' } else { $arg = '' } }
        'text-env' { if ($rest -cnotmatch '^[A-Z][A-Z0-9_]{0,63}$') { $bad = 'text-env needs the NAME of an environment variable (capitals, digits, _)' } else { $arg = $rest } }
        'font' {
            if ($rest -cnotmatch '\A(1\.0|1\.15|1\.3|1\.5|2\.0)\z') { $bad = "font needs one of 1.0, 1.15, 1.3, 1.5, 2.0 (got '$rest')" }
            else { $arg = $rest; $sawFont = $true }
        }
        { $_ -in 'shot', 'shots' } {
            if ($rest -notmatch '^[A-Za-z0-9_-]+$') { $bad = "$name needs a plain name" }
            elseif ($name -eq 'shots' -and $sawFont) { $bad = 'shots resets the font scale; use shot' }
            else { $arg = $rest }
        }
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
# The screen as XML. `exec-out` hands the bytes over raw (`shell` rewrites line ends and merges stderr, and
# `dump /dev/tty` through it often yielded only the status line, #2211). The status line is dropped; a dump with no
# <node> is no dump: $script:DumpError says so with its byte count, and the caller polls again.
function Get-UiDump {
    $script:DumpError = $null
    $r = Invoke-Adb $Serial @('exec-out', 'uiautomator', 'dump', '/dev/tty') -KeepErr
    $text = $r.Out -replace 'UI hierarchy dumped to: [^\s<]+', ''
    if ($text -match 'could not get idle state') { $script:IdleError = $true }
    if ($text -notmatch '<node\b') {
        $script:DumpError = "uiautomator gave no screen XML ($($r.Out.Length) bytes, exit $($r.Code))"
        return ''
    }
    return $text
}
# The bounds of the node whose text or content-desc is the whole text, as @(x1, y1, x2, y2), from a uiautomator dump:
# the first such node, or the last. $null when there is none, or its node has no bounds="[x1,y1][x2,y2]".
function Get-NodeBounds([string] $Dump, [string] $Text, [string] $Which) {
    $android = $Text.Replace('&', '&amp;').Replace('<', '&lt;').Replace('>', '&gt;').Replace('"', '&quot;')
    $needles = @($android, [Security.SecurityElement]::Escape($Text), $Text, ($Text -replace "'", '&apos;')) | Select-Object -Unique
    $found = @()
    foreach ($m in [regex]::Matches($Dump, '<node\b[^>]*>')) {
        foreach ($needle in $needles) {
            if ($m.Value -cmatch ('(?:^|\s)(?:text|content-desc)="' + [regex]::Escape($needle) + '"')) {
                if ($m.Value -match 'bounds="\[(\d+),(\d+)\]\[(\d+),(\d+)\]"') { $found += , @([int]$Matches[1], [int]$Matches[2], [int]$Matches[3], [int]$Matches[4]) } else { $script:NodeWithoutBounds = $true }
                break
            }
        }
    }
    if ($found.Count -eq 0) { return $null }
    if ($Which -eq 'last') { return $found[-1] }
    return $found[0]
}
function Tap-Text([string] $Text, [int] $Seconds, [string] $Which, [switch] $Optional) {
    $deadline = [DateTime]::UtcNow.AddSeconds($Seconds)
    $script:IdleError = $false
    $script:NodeWithoutBounds = $false
    do {
        $dump = Get-UiDump
        $b = Get-NodeBounds $dump $Text $Which
        if ($null -ne $b -and $b.Count -eq 4) {
            Invoke-Step @('shell', 'input', 'tap', [string][int](($b[0] + $b[2]) / 2), [string][int](($b[1] + $b[3]) / 2))
            Start-Sleep -Milliseconds 400   # the field takes the focus before the next step types into it
            return
        }
        Start-Sleep -Milliseconds $pollMs
    } while ([DateTime]::UtcNow -lt $deadline)
    # An optional step may find nothing, but not because uiautomator gave no screen at all (#2211 review).
    if ($Optional -and -not $script:NodeWithoutBounds -and -not $script:DumpError -and -not $script:IdleError) { return }
    $noBounds = $script:NodeWithoutBounds
    $why = if ($noBounds) { " (a node has that text but no bounds to tap)" } elseif ($script:IdleError) { " (uiautomator said 'could not get idle state': the screen never went idle; wait for it to stop first)" } elseif ($script:DumpError) { " ($script:DumpError)" } else { '' }
    throw "timeout after $Seconds s: no node with the text '$Text' to tap$why"
}
function Wait-Text([string] $Text, [int] $Seconds) {
    # The whole attribute value must equal the text, case-sensitively. Forms tried: Android's own escaping
    # (& < > " only, an apostrophe stays), the .NET one (also &apos;), the plain text, and &apos; alone.
    $android = $Text.Replace('&', '&amp;').Replace('<', '&lt;').Replace('>', '&gt;').Replace('"', '&quot;')
    $needles = @($android, [Security.SecurityElement]::Escape($Text), $Text, ($Text -replace "'", '&apos;')) | Select-Object -Unique
    $deadline = [DateTime]::UtcNow.AddSeconds($Seconds)
    $script:IdleError = $false
    do {
        $dump = Get-UiDump
        foreach ($needle in $needles) { if ($dump -cmatch ('(?:^|\s)(?:text|content-desc)="' + [regex]::Escape($needle) + '"')) { return } }
        Start-Sleep -Milliseconds $pollMs
    } while ([DateTime]::UtcNow -lt $deadline)
    $why = if ($script:IdleError) { " (uiautomator said 'could not get idle state': the screen never went idle, e.g. an animation or a sync spinner; wait for it to stop first)" } elseif ($script:DumpError) { " ($script:DumpError)" } else { '' }
    throw "timeout after $Seconds s waiting for text '$Text'$why"
}

# The display's rotation from `dumpsys window`: 0 or 1 (and 2, 3), from mCurrentRotation=ROTATION_90 or =1 (older
# images) or mRotation=ROTATION_90 (current DisplayRotation dump); mUserRotation= is the setting, not the display: not read.
# $null if absent.
function Get-Rotation {
    $r = Invoke-Adb $Serial @('shell', 'dumpsys', 'window')
    if ($r.Out -match '\bm(?:Current)?Rotation=(?:ROTATION_)?(\d+)') {
        $v = [int]$Matches[1]
        if ($v -ge 90) { $v = [int]($v / 90) }
        return $v
    }
    return $null
}
function Set-Rotation([int] $Want, [int] $Seconds) {
    Invoke-Step @('shell', 'settings', 'put', 'system', 'accelerometer_rotation', '0')
    Invoke-Step @('shell', 'settings', 'put', 'system', 'user_rotation', [string]$Want)
    $deadline = [DateTime]::UtcNow.AddSeconds($Seconds)
    do {
        if ((Get-Rotation) -eq $Want) { return }
        Start-Sleep -Milliseconds $pollMs
    } while ([DateTime]::UtcNow -lt $deadline)
    throw "timeout after $Seconds s: dumpsys window never reported rotation $Want"
}
$rotateSeconds = 10
if ($env:QA_FLOW_ROTATE_S -match '^\d+$') { $rotateSeconds = [int]$env:QA_FLOW_ROTATE_S }

# #2974: process death. The package is fixed here: a flow line can't name another one.
$debugPackage = 'app.mailcrane.debug'
$killSeconds = 10
if ($env:QA_FLOW_KILL_S -match '^\d+$') { $killSeconds = [int]$env:QA_FLOW_KILL_S }
$launchSeconds = 20
if ($env:QA_FLOW_LAUNCH_S -match '^\d+$') { $launchSeconds = [int]$env:QA_FLOW_LAUNCH_S }
# Whether the debug app holds the window focus, from `dumpsys window` (mCurrentFocus=Window{... u0 app.mailcrane.debug/...}).
function Test-AppFocused {
    $r = Invoke-Adb $Serial @('shell', 'dumpsys', 'window')
    # A failed call or a transient mCurrentFocus=null is "unknown", not "left the app": a caller waiting for the app to
    # go away keeps polling on $null.
    if ($r.Code -ne 0 -or $r.Out -match 'mCurrentFocus=null' -or $r.Out -notmatch 'mCurrentFocus=') { return $null }
    # The same match as qa/common.ps1's Test-Foreground: an activity window is `pkg/Activity`, a dialog or popup is `pkg}` (#2976 review).
    return [bool]($r.Out -match ('mCurrentFocus=[^\r\n]*[ /{]' + [regex]::Escape($debugPackage) + '[/}]'))
}
# The debug app's process id; '' when there is none (`pidof` exits 1 with no output); $null when it can't be told, such as an adb
# transport error or any other exit code (#2976 review): unknown is never read as "gone".
function Get-AppPid {
    $r = Invoke-Adb $Serial @('shell', 'pidof', $debugPackage)
    if ($r.Code -eq 0 -and $r.Out -match '^\d+(\s+\d+)*$') { return $r.Out }
    if ($r.Code -eq 1 -and -not $r.Out) { return '' }
    return $null
}
# Device text for a message (#3175): one line, no control characters, no adb client notes ("* daemon started"), 200 characters.
function Format-DeviceText([string] $Text) {
    $t = (@($Text -split "`n" | Where-Object { $_ -notmatch '^\* ' }) -join ' ') -replace '[\p{Cc}\p{Cf}]+', ' '
    $t = $t.Trim()
    if ($t.Length -gt 200) { $t = $t.Substring(0, 200) + '...' }
    return $t
}
# The pids of $Old that are still in $Now ('' when none is): a restarted process has a new pid, and one of several old processes
# still running is not "gone" (#3175).
function Get-SurvivingPids([string] $Old, [string] $Now) {
    $was = @($Old -split '\s+')
    return (@($Now -split '\s+' | Where-Object { $_ -and $was -contains $_ }) -join ' ')
}
# am kill spares a process with a foreground service (the sync service). The debug package is debuggable, so run-as runs
# `kill -9` as the app's own uid: a real process death the system restores from saved state, not a force-stop. Prints which way
# it went; returns what happened to each pid, for the step's error message. run-as and kill report on stderr, so it is kept, and
# an error text counts as a refusal even with exit 0 (#3175).
function Send-RunAsKill([string] $Pids) {
    $sent = @(); $refused = 0; $notes = @()
    foreach ($p in ($Pids -split '\s+')) {
        if ($p -notmatch '^\d+$') { continue }
        $k = Invoke-Adb $Serial @('shell', 'run-as', $debugPackage, 'kill', '-9', $p) -KeepErr
        $text = Format-DeviceText $k.Out
        $said = if ($text) { "exit $($k.Code): $text" } else { "exit $($k.Code), no output" }
        if ($k.Code -eq 0 -and $text -notmatch 'run-as:|kill:|not permitted|denied|not debuggable|unknown package') {
            $sent += $p
            $notes += "run-as kill -9 was sent to pid $p ($said)"
        }
        else {
            $refused++
            $hint = if ($text -match 'debuggable|package|not found|unknown') { ': is this the debug build?' } else { '' }
            $notes += "run-as kill failed for pid $p ($said)$hint"
        }
    }
    # A pid that refused is named next to the ones that were sent: the step can still pass, and says how.
    if ($sent.Count -gt 0) {
        $also = if ($refused -gt 0) { " Per pid: $($notes -join '; ')." } else { '' }
        Write-Host "qa-flow: kill-app: am kill left $debugPackage running (foreground service?), so SIGKILL was sent by pid with run-as.$also"
    }
    return ($notes -join '; ')
}
function Stop-AppProcess {
    Invoke-Step @('shell', 'input', 'keyevent', 'KEYCODE_HOME')
    $deadline = [DateTime]::UtcNow.AddSeconds($killSeconds)
    while ($null -eq ($f = Test-AppFocused) -or $f) {
        if ([DateTime]::UtcNow -ge $deadline) { throw "timeout after $killSeconds s: $debugPackage still has the focus after HOME" }
        Start-Sleep -Milliseconds $pollMs
    }
    $oldPid = Get-AppPid
    if ($null -eq $oldPid) { throw "could not tell whether $debugPackage is running: pidof failed (adb error)" }
    if (-not $oldPid) { throw "$debugPackage is not running, so there is no process to kill (start it first)" }
    Invoke-Step @('shell', 'am', 'kill', $debugPackage)
    $deadline = [DateTime]::UtcNow.AddSeconds($killSeconds)
    $retried = $false
    $forced = $false
    $forceAt = [DateTime]::UtcNow.AddSeconds($killSeconds / 2.0)
    $unknown = 0
    $lastAlive = ''
    $lastRead = 'none'
    $amKills = 1
    $readAfterForce = $true
    $forceNote = 'run-as kill was not tried'
    do {
        $now = Get-AppPid
        if (-not $readAfterForce) { $readAfterForce = $true }
        if ($null -eq $now) { $unknown++; $lastRead = 'failed' }
        # Gone, or only new processes (the system restarted it): the ones that were running are dead. An unknown reading is neither.
        elseif (-not ($alive = Get-SurvivingPids $oldPid $now)) { return }
        else {
            $lastRead = $now
            $lastAlive = $alive
            if (-not $retried) {
                # am kill only kills a background process: sent right after HOME it can land before the activity has stopped, so it is sent once more.
                $retried = $true
                $amKills++
                Invoke-Step @('shell', 'am', 'kill', $debugPackage)
            }
            elseif (-not $forced -and [DateTime]::UtcNow -ge $forceAt) {
                $forced = $true; $readAfterForce = $false
                $forceNote = Send-RunAsKill $alive
            }
        }
        Start-Sleep -Milliseconds $pollMs
    } while ([DateTime]::UtcNow -lt $deadline)
    # A slow adb can use up the whole window before the fallback went out, or before pidof was read after it: the fallback is
    # still sent when the process was last seen alive, and pidof is read once more after it, however late (a fixed number of
    # extra calls, so a stuck adb still ends the step).
    if ($lastAlive -and -not $forced) { $forced = $true; $readAfterForce = $false; $forceNote = Send-RunAsKill $lastAlive }
    if ($forced -and -not $readAfterForce) {
        Start-Sleep -Milliseconds $pollMs
        $now = Get-AppPid
        if ($null -eq $now) { $unknown++; $lastRead = 'failed' }
        elseif (-not (Get-SurvivingPids $oldPid $now)) { return }
        else { $lastRead = $now }
    }
    # Names each part, so the one that didn't take is in the message (#3175).
    $did = "am kill ran $amKills time(s) on pid $oldPid$(if ($lastAlive) { ' and left it running' }); $forceNote; last pidof: $lastRead"
    if ($unknown -gt 0) { throw "timeout after $killSeconds s: pidof failed $unknown time(s) (adb error), so $debugPackage could not be confirmed gone. $did" }
    throw "timeout after $killSeconds s: pidof still finds the process of $debugPackage. $did"
}
function Start-AppAgain {
    Invoke-Step @('shell', 'monkey', '-p', $debugPackage, '-c', 'android.intent.category.LAUNCHER', '1')
    $deadline = [DateTime]::UtcNow.AddSeconds($launchSeconds)
    do {
        if (Test-AppFocused) { Wait-Settled; return }
        Start-Sleep -Milliseconds $pollMs
    } while ([DateTime]::UtcNow -lt $deadline)
    throw "timeout after $launchSeconds s: $debugPackage never got the focus after the relaunch"
}

$script:shotCount = 0
$touchedLook = $false
$touchedFont = $false
$fontWas = $null
$touchedRotation = $false
$autoRotateWas = $null
$autoRotateUnknown = $false
$done = 0
try {
    foreach ($s in $steps) {
        try {
            switch ($s.Name) {
                'tap' { Invoke-Step (@('shell', 'input', 'tap') + $s.Arg) }
                'swipe' { Invoke-Step (@('shell', 'input', 'swipe') + $s.Arg) }
                'text' { Invoke-Step @('shell', 'input', 'text', ($s.Arg -replace ' ', '%s')) }
                'key' { $k = $s.Arg.ToUpperInvariant(); if ($k -notmatch '^\d+$' -and -not $k.StartsWith('KEYCODE_')) { $k = "KEYCODE_$k" }; Invoke-Step @('shell', 'input', 'keyevent', $k) }
                'sleep' { Start-Sleep -Milliseconds ([int]($s.Arg * 1000)) }
                'wait-text' { Wait-Text $s.Arg[0] $s.Arg[1] }
                'tap-text' { Tap-Text $s.Arg[0] $s.Arg[1] $s.Arg[2] }
                'tap-text-if' { Tap-Text $s.Arg[0] $s.Arg[1] $s.Arg[2] -Optional }
                'hide-keyboard' {
                    $ime = Invoke-Adb $Serial @('shell', 'dumpsys', 'input_method')
                    if ($ime.Out -match 'mInputShown=true') { Invoke-Step @('shell', 'input', 'keyevent', 'KEYCODE_BACK'); Wait-Settled }
                }
                'clear' {
                    Invoke-Step @('shell', 'input', 'keyevent', 'KEYCODE_MOVE_END')
                    Start-Sleep -Milliseconds $clearMs
                    Invoke-Step (@('shell', 'input', 'keyevent') + @(1..64 | ForEach-Object { 'KEYCODE_DEL' }))
                }
                'text-env' {
                    $v = [Environment]::GetEnvironmentVariable($s.Arg)
                    if (-not $v -or $v -notmatch '^[A-Za-z0-9@._:/-]+$') { throw "environment variable $($s.Arg) is unset, or holds characters text can't type" }
                    Invoke-Step @('shell', 'input', 'text', $v)
                }
                'rotate' {
                    if (-not $touchedRotation) {
                        $touchedRotation = $true
                        $was = (Invoke-Adb $Serial @('shell', 'settings', 'get', 'system', 'accelerometer_rotation')).Out.Trim()
                        if ($was -match '^[01]$') { $autoRotateWas = $was } else { $autoRotateUnknown = $true }
                    }
                    Set-Rotation $(if ($s.Arg[0] -eq 'landscape') { 1 } else { 0 }) $(if ($s.Arg[1]) { $s.Arg[1] } else { $rotateSeconds })
                    Wait-Settled
                }
                'kill-app' { Stop-AppProcess }
                'relaunch' { Start-AppAgain }
                'font' {
                    if (-not $touchedFont) {
                        $touchedFont = $true
                        # The scale as it was: a number, or 'null' (nothing set, so the end deletes it). $null: unreadable, not written back.
                        $f = Invoke-Adb $Serial @('shell', 'settings', 'get', 'system', 'font_scale')
                        $vals = @("$($f.Out)" -split "`n" | ForEach-Object { $_.Trim() } | Where-Object { $_ -match '^(\d+(\.\d+)?|null)$' })
                        if ($f.Code -eq 0 -and $vals.Count -eq 1) { $fontWas = $vals[0] }
                    }
                    Invoke-Step @('shell', 'settings', 'put', 'system', 'font_scale', $s.Arg)
                    Wait-Settled
                }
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
    if ($touchedRotation) {
        # Portrait back, confirmed by dumpsys, then auto-rotate as it was before the first rotate step.
        $ok = $true
        try { Set-Rotation 0 5 } catch { $ok = $false }
        if ($null -ne $autoRotateWas) {
            $c = Invoke-Adb $Serial @('shell', 'settings', 'put', 'system', 'accelerometer_rotation', $autoRotateWas)
            if ($c.Code -ne 0) { $ok = $false }
        }
        if ($autoRotateUnknown) { Write-Output "qa-flow: WARNING: could not read accelerometer_rotation before the first rotate, so auto-rotate stays off on $Serial; turn it on by hand if you need it." }
        if (-not $ok) { Write-Output "qa-flow: WARNING: could not put portrait and auto-rotate back on $Serial; do it by hand." }
    }
    if ($touchedLook) {
        $a = Invoke-Adb $Serial @('shell', 'cmd', 'uimode', 'night', 'no')
        $b = Invoke-Adb $Serial @('shell', 'settings', 'put', 'system', 'font_scale', '1.0')
        if ($a.Code -ne 0 -or $b.Code -ne 0) { Write-Output "qa-flow: WARNING: could not put light and 1.0 back on $Serial; do it by hand." }
    }
    if ($touchedFont) {
        if ($null -eq $fontWas) { Write-Output "qa-flow: WARNING: could not read the font scale before the first font step, so it is left as the flow set it on $Serial; set it by hand." }
        else {
            $c = if ($fontWas -eq 'null') { Invoke-Adb $Serial @('shell', 'settings', 'delete', 'system', 'font_scale') }
            else { Invoke-Adb $Serial @('shell', 'settings', 'put', 'system', 'font_scale', $fontWas) }
            if ($c.Code -ne 0) { Write-Output "qa-flow: WARNING: could not put the font scale back to $(if ($fontWas -eq 'null') { 'the default' } else { $fontWas }) on $Serial; do it by hand." }
        }
    }
}
Write-Output "qa-flow: ok, $done steps, $($script:shotCount) shots"
exit 0
