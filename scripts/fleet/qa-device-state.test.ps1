<#
.SYNOPSIS
Tests scripts/fleet/qa/device-state.ps1 (#3044) against a fake adb: the argument checks (refused before any adb call), a phone
refused before anything changes, -Reboot (boot wait, the app coming back, the timeouts), -Idle, -Whitelist (the readback),
-Dump (the filter to the debug app and the redaction, the line cap) and that no other package is named.

.EXAMPLE
scripts/fleet/qa-device-state.test.ps1
Prints one line per check and exits 0, or 1 when any check failed.
#>
$script = Join-Path $PSScriptRoot 'qa\device-state.ps1'
$dir = Join-Path ([IO.Path]::GetTempPath()) "qa-device-state-test-$PID"
New-Item -ItemType Directory -Force $dir | Out-Null
$failed = 0
function Check([bool] $ok, [string] $what) {
    if ($ok) { Write-Output "ok   $what" } else { Write-Output "FAIL $what"; $script:failed++ }
}
function CheckRun($Run, [bool] $ok, [string] $what) {
    Check $ok $what
    if (-not $ok) { Write-Output "     exit $($Run.Code)"; Write-Output "     out: $($Run.Out)"; Write-Output "     log: $($Run.Log -join ' | ')" }
}

# Fake adb. FAKE_PHONE=1 answers like a phone. FAKE_STATE is a folder: the file `booted-after` counts get-state/getprop
# polls so the device is down for FAKE_DOWN_POLLS polls after a reboot; FAKE_NO_APP=1 means pidof never answers; FAKE_WL is
# the whitelist file (+pkg adds a line, -pkg removes it; FAKE_WL_STUCK=1 ignores the change); FAKE_DUMP names a file whose
# text `dumpsys notification` prints; FAKE_FAIL=<verb> makes that dumpsys verb fail with a message.
Set-Content -LiteralPath (Join-Path $dir 'adb.ps1') -Encoding utf8 -Value @'
$all = $args -join ' '
Add-Content -LiteralPath $env:FAKE_LOG -Value "adb $all"
$rest = @($args | Select-Object -Skip 2)
$j = $rest -join ' '
if ($args[0] -ne '-s') { [Console]::Error.WriteLine('no -s'); exit 1 }
$rebooted = Test-Path $env:FAKE_REBOOTED
if ($rest[0] -eq 'reboot') { Set-Content $env:FAKE_REBOOTED '0'; exit 0 }
if ($rebooted -and $rest[0] -ne 'reboot') {
    $n = [int](Get-Content $env:FAKE_REBOOTED); Set-Content $env:FAKE_REBOOTED ($n + 1)
    if ($j -eq 'shell cat /proc/sys/kernel/random/boot_id') { if ($n -lt [int]$env:FAKE_OLD_POLLS) { 'boot-1' } else { 'boot-2' }; exit 0 }
    if ($n -lt [int]$env:FAKE_DOWN_POLLS) { if ($rest[0] -eq 'get-state') { 'offline' }; exit 1 }
}
if ($rest[0] -eq 'get-state') { 'device' }
elseif ($j -eq 'shell cat /proc/sys/kernel/random/boot_id') { 'boot-1' }
elseif ($j -eq 'shell getprop ro.kernel.qemu') { if ($env:FAKE_PHONE) { '' } else { '1' } }
elseif ($j -eq 'shell getprop ro.boot.qemu') { '' }
elseif ($j -eq 'shell getprop sys.boot_completed') { '1' }
elseif ($j -eq 'shell pidof app.mailcrane.debug') { if ($env:FAKE_NO_APP) { exit 1 } else { '4242' } }
elseif ($rest[0] -eq 'shell' -and $rest[1] -eq 'dumpsys') {
    if ($env:FAKE_FAIL -and $rest[2] -eq $env:FAKE_FAIL) { [Console]::Error.WriteLine('Failure calling service: token=leakme'); exit 1 }
    if ($rest[2] -eq 'deviceidle') {
        if ($rest[3] -eq 'force-idle') { if (-not $env:FAKE_IDLE_STUCK) { Set-Content $env:FAKE_IDLE 'IDLE' }; 'Now forced in to deep idle mode' }
        elseif ($rest[3] -eq 'unforce') { Set-Content $env:FAKE_IDLE 'ACTIVE'; 'Light/Deep idle mode no longer forced' }
        elseif ($rest[3] -eq 'get') { if (Test-Path $env:FAKE_IDLE) { (Get-Content $env:FAKE_IDLE).Trim() } else { 'ACTIVE' } }
        elseif ($rest[3] -eq 'whitelist' -and $rest.Count -gt 4) {
            $arg = $rest[4]
            if (-not $env:FAKE_WL_STUCK) {
                $pkg = $arg.Substring(1)
                $cur = @(Get-Content $env:FAKE_WL -ErrorAction SilentlyContinue | Where-Object { $_ -and $_ -ne "system-excidle,$pkg,10001" })
                if ($arg[0] -eq '+') { $cur += "system-excidle,$pkg,10001" }
                Set-Content $env:FAKE_WL $cur
            }
            "Added: $arg"
        }
        elseif ($rest[3] -eq 'whitelist') { Get-Content $env:FAKE_WL -ErrorAction SilentlyContinue }
    }
    elseif ($rest[2] -eq 'notification') { Get-Content -LiteralPath $env:FAKE_DUMP }
    elseif ($rest[2] -eq 'activity') { Get-Content -LiteralPath $env:FAKE_SERVICES }
}
'@
Set-Content -LiteralPath (Join-Path $dir 'adb.cmd') -Encoding ascii -Value @"
@echo off
powershell -NoProfile -NonInteractive -ExecutionPolicy Bypass -File "%~dp0adb.ps1" %*
exit /b %ERRORLEVEL%
"@
$env:QA_ADB = Join-Path $dir 'adb.cmd'
$env:QA_POLL_MS = '10'

Set-Content -LiteralPath (Join-Path $dir 'notif.txt') -Encoding utf8 -Value @(
    'Notification List:',
    '  NotificationRecord(0x1 pkg=com.other.app user=UserHandle{0} id=1 tag=null)',
    '    notification=Notification(channel=other)',
    '      android.title=Other secret title',
    '  NotificationRecord(0xabc pkg=app.mailcrane.debug user=UserHandle{0} id=7 tag=null importance=3)',
    '    uid=10231 channel=mail_new',
    '    extras={',
    '      android.title=Re: payroll for March',
    '      android.text=Please wire the money to account 12345',
    '      android.textLines=[',
    '        wire money here',
    '      ]',
    '      android.subText=null',
    '    }',
    '    Authorization: Bearer abc123.def456.ghi789',
    '  NotificationRecord(0x2 pkg=com.third.app user=UserHandle{0} id=2 tag=null)',
    '    android.title=Third',
    '  mEnabledAndUserSet app.mailcrane.debug channel mail_new',
    '  Zen mode off'
)
Set-Content -LiteralPath (Join-Path $dir 'services.txt') -Encoding utf8 -Value @(
    'ACTIVITY MANAGER SERVICES (dumpsys activity services)',
    '  * ServiceRecord{1 u0 app.mailcrane.debug/.push.PushService}',
    '    isForeground=true foregroundId=5 types=0x1',
    '    intent={cmp=app.mailcrane.debug/.push.PushService}',
    '    extra token=pushsecret1'
)

$n = 0
function Run([string[]] $HelperArgs, [hashtable] $EnvVars = @{}) {
    $script:n++
    $work = Join-Path $dir "run$($script:n)"
    New-Item -ItemType Directory -Force $work | Out-Null
    $env:FAKE_LOG = Join-Path $work 'log.txt'
    $env:FAKE_REBOOTED = Join-Path $work 'rebooted.txt'
    $env:FAKE_WL = Join-Path $work 'wl.txt'
    $env:FAKE_IDLE = Join-Path $work 'idle.txt'
    $env:FAKE_OLD_POLLS = '0'
    $env:FAKE_DUMP = Join-Path $dir 'notif.txt'
    $env:FAKE_SERVICES = Join-Path $dir 'services.txt'
    $env:FAKE_DOWN_POLLS = '0'
    Set-Content -LiteralPath $env:FAKE_LOG -Value ''
    foreach ($k in 'FAKE_PHONE', 'FAKE_NO_APP', 'FAKE_WL_STUCK', 'FAKE_FAIL', 'FAKE_IDLE_STUCK') { Remove-Item "Env:$k" -ErrorAction SilentlyContinue }
    foreach ($k in $EnvVars.Keys) { Set-Item "Env:$k" $EnvVars[$k] }
    $o = & powershell -NoProfile -NonInteractive -ExecutionPolicy Bypass -File $script @HelperArgs 2>&1
    $code = $LASTEXITCODE
    $log = @(Get-Content -LiteralPath $env:FAKE_LOG | Where-Object { $_ })
    return [pscustomobject]@{ Code = $code; Out = (@($o) -join "`n"); Log = $log }
}
$S = '127.0.0.1:5557'
try {
    # ---- argument checks: refused (exit 2) before any adb call
    foreach ($case in @(
            @{ A = @(); W = 'no action' },
            @{ A = @('-Reboot', '-Idle', 'Force'); W = 'two actions' },
            @{ A = @('-Idle', 'Force', '-Dump', 'Services'); W = 'idle and dump' },
            @{ A = @('-Idle', 'Sideways'); W = '-Idle with another value' },
            @{ A = @('-Whitelist', 'Toggle'); W = '-Whitelist with another value' },
            @{ A = @('-Dump', 'Everything'); W = '-Dump with another value' },
            @{ A = @('-Reboot', '-BootTimeoutSec', '5'); W = '-BootTimeoutSec under 10' },
            @{ A = @('-Reboot', '-AppWaitSec', '601'); W = '-AppWaitSec over 600' })) {
        $r = Run (@($case.A) + @('-Serial', $S))
        CheckRun $r ($r.Code -eq 2 -and $r.Out -match 'refused' -and $r.Log.Count -eq 0) "refused before any adb call: $($case.W)"
    }
    $r = Run @('-Idle', 'Force', '-Serial', 'x;reboot')
    CheckRun $r ($r.Code -eq 2 -and $r.Out -match 'odd serial' -and $r.Log.Count -eq 0) 'an odd serial is refused'

    # ---- a phone is refused before anything changes, whatever the action
    foreach ($a in @('-Reboot'), @('-Idle', 'Force'), @('-Idle', 'Unforce'), @('-Whitelist', 'Add'), @('-Whitelist', 'Remove'), @('-Dump', 'Notification'), @('-Dump', 'Services')) {
        $r = Run (@($a) + @('-Serial', $S)) @{ FAKE_PHONE = '1' }
        CheckRun $r ($r.Code -eq 2 -and $r.Out -match 'not an emulator' -and -not ($r.Log -match 'reboot|deviceidle|dumpsys|pidof')) "a phone is refused, nothing run: $($a -join ' ')"
    }

    # ---- -Reboot
    $r = Run @('-Reboot', '-Serial', $S) @{ FAKE_DOWN_POLLS = '3'; FAKE_OLD_POLLS = '6' }
    CheckRun $r ($r.Code -eq 0 -and $r.Out -match 'booted' -and $r.Out -match 'running again \(pid 4242\)' -and ($r.Log -contains "adb -s $S reboot")) '-Reboot waits for the device and the app, exit 0'
    CheckRun $r (@($r.Log | Where-Object { $_ -match ' reboot' }).Count -eq 1) 'exactly one reboot is sent'
    CheckRun $r (@($r.Log | Where-Object { $_ -match 'cat /proc/sys/kernel/random/boot_id' }).Count -ge 2) '-Reboot reads the boot id again until it changes (the old session answering is not a boot)'
    CheckRun $r (@($r.Log | Where-Object { $_ -notmatch '^adb -s ' -and $_ -notmatch '^adb connect' }).Count -eq 0) 'every adb call carries the serial (a host:port one is connected again)'
    $r = Run @('-Reboot', '-BootTimeoutSec', '10', '-Serial', $S) @{ FAKE_DOWN_POLLS = '100000' }
    CheckRun $r ($r.Code -eq 1 -and $r.Out -match 'did not finish booting' -and -not ($r.Log -match 'pidof')) '-Reboot with a device that never returns is exit 1 and tries nothing else'
    $r = Run @('-Reboot', '-AppWaitSec', '1', '-Serial', $S) @{ FAKE_NO_APP = '1' }
    CheckRun $r ($r.Code -eq 1 -and $r.Out -match 'booted' -and $r.Out -match 'push service did not come back') '-Reboot with the app not coming back is exit 1 and says so'

    # ---- -Idle
    $r = Run @('-Idle', 'Force', '-Serial', $S)
    CheckRun $r ($r.Code -eq 0 -and ($r.Log -contains "adb -s $S shell dumpsys deviceidle force-idle") -and $r.Out -match 'forced in to deep idle' -and $r.Out -match 'deep idle state: IDLE') '-Idle Force sends force-idle and reads the state back'
    $r = Run @('-Idle', 'Unforce', '-Serial', $S)
    CheckRun $r ($r.Code -eq 0 -and ($r.Log -contains "adb -s $S shell dumpsys deviceidle unforce") -and $r.Out -match 'no longer forced') '-Idle Unforce sends unforce'
    $r = Run @('-Idle', 'Force', '-Serial', $S) @{ FAKE_IDLE_STUCK = '1' }
    CheckRun $r ($r.Code -eq 1 -and $r.Out -match 'not IDLE') '-Idle Force that did not reach IDLE is exit 1'
    $r = Run @('-Idle', 'Force', '-Serial', $S) @{ FAKE_FAIL = 'deviceidle' }
    CheckRun $r ($r.Code -eq 1 -and $r.Out -match 'failed' -and $r.Out -notmatch 'leakme') 'a failed force-idle is exit 1, its text redacted'

    # ---- -Whitelist
    $r = Run @('-Whitelist', 'Add', '-Serial', $S)
    CheckRun $r ($r.Code -eq 0 -and ($r.Log -contains "adb -s $S shell dumpsys deviceidle whitelist +app.mailcrane.debug") -and $r.Out -match 'is now in') '-Whitelist Add adds the debug package and reads it back'
    $r = Run @('-Whitelist', 'Remove', '-Serial', $S)
    CheckRun $r ($r.Code -eq 0 -and ($r.Log -contains "adb -s $S shell dumpsys deviceidle whitelist -app.mailcrane.debug") -and $r.Out -match 'no longer in') '-Whitelist Remove removes it'
    $r = Run @('-Whitelist', 'Add', '-Serial', $S) @{ FAKE_WL_STUCK = '1' }
    CheckRun $r ($r.Code -eq 1 -and $r.Out -match 'not in the whitelist') 'an Add that did not take is exit 1'
    $r = Run @('-Whitelist', 'Remove', '-Serial', $S)
    $wlCalls = @($r.Log | Where-Object { $_ -match 'whitelist [+-]' })
    Check ($wlCalls.Count -eq 1 -and $wlCalls[0] -match '[+-]app\.mailcrane\.debug$') 'only the debug package is ever whitelisted or removed'

    # ---- -Dump Notification: only the debug app's blocks, redacted
    $r = Run @('-Dump', 'Notification', '-Serial', $S)
    CheckRun $r ($r.Code -eq 0 -and $r.Out -match 'NotificationRecord\(0xabc pkg=app\.mailcrane\.debug' -and $r.Out -match 'channel=mail_new') '-Dump Notification keeps the debug app record'
    Check ($r.Out -notmatch 'com\.other\.app' -and $r.Out -notmatch 'Other secret title' -and $r.Out -notmatch 'com\.third\.app' -and $r.Out -notmatch 'Zen mode') 'other apps and unrelated lines are cut'
    Check ($r.Out -match 'mEnabledAndUserSet app\.mailcrane\.debug') 'another line naming the debug app is kept'
    Check ($r.Out -notmatch 'payroll' -and $r.Out -notmatch '12345' -and $r.Out -notmatch 'android\.' -and $r.Out -match '\d+ content lines under the records hidden') 'the notification extras are hidden, not just redacted'
    Check ($r.Out -notmatch 'abc123\.def456\.ghi789' -and $r.Out -notmatch 'wire money here') 'a continuation line of a multi-line extra is not printed'

    # ---- -Dump Services
    $r = Run @('-Dump', 'Services', '-Serial', $S)
    CheckRun $r ($r.Code -eq 0 -and ($r.Log -contains "adb -s $S shell dumpsys activity services app.mailcrane.debug") -and $r.Out -match 'isForeground=true' -and $r.Out -notmatch 'pushsecret1' -and $r.Out -match 'token=\[redacted\]') '-Dump Services asks for the debug package, keeps the state, redacts secrets'
    $r = Run @('-Dump', 'Notification', '-Serial', $S) @{ FAKE_FAIL = 'notification' }
    CheckRun $r ($r.Code -eq 1 -and $r.Out -match 'failed' -and $r.Out -notmatch 'leakme') 'a failed dump is exit 1, its text redacted'
    Set-Content -LiteralPath (Join-Path $dir 'empty.txt') -Value @('Notification List:', '  Zen mode off')
    $r = Run @('-Dump', 'Notification', '-Serial', $S) @{ FAKE_DUMP = (Join-Path $dir 'empty.txt') }
    CheckRun $r ($r.Code -eq 0 -and $r.Out -match 'no notification lines') 'no notification of the app is said plainly'
    $big = @('  NotificationRecord(0x9 pkg=app.mailcrane.debug user=UserHandle{0} id=1)') + (1..700 | ForEach-Object { "    channel=line $_" })
    Set-Content -LiteralPath (Join-Path $dir 'big.txt') -Value $big
    $r = Run @('-Dump', 'Notification', '-Serial', $S) @{ FAKE_DUMP = (Join-Path $dir 'big.txt') }
    CheckRun $r ($r.Out -match 'output cut at 500 of 701 lines' -and $r.Out -notmatch "line 600") 'the output is cut at 500 lines and says so'

    # ---- the script names no other package, and sends no other kind of device command
    $text = Get-Content -LiteralPath $script -Raw
    Check (@([regex]::Matches($text, '\b(?:com|org|net|io|app)\.[a-z0-9_]+\.[a-z0-9_.]+') | Where-Object { $_.Value -notmatch '^app\.mailcrane\.debug$' }).Count -eq 0) 'the script names no other package'
}
finally {
    Remove-Item Env:FAKE_DUMP, Env:QA_POLL_MS -ErrorAction SilentlyContinue
    Remove-Item -LiteralPath $dir -Recurse -Force -ErrorAction SilentlyContinue
}
if ($failed -gt 0) { Write-Output "$failed check(s) failed"; exit 1 }
Write-Output 'all checks passed'
exit 0
