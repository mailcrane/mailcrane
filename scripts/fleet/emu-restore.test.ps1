<#
.SYNOPSIS
Tests emu.ps1 restore and shutdown (#2011): the VM, the tunnel and dev-mail as one command.

.EXAMPLE
scripts/fleet/emu-restore.test.ps1
Prints one line per check and exits 0, or 1 when any check failed.
#>
. (Join-Path $PSScriptRoot 'emu-test-lib.ps1')
Set-TestEnv
# ---- restore and shutdown (#2011)
# ssh: logs every call. `qa-host status|start|stop` read and write the VM's state in vm.txt
# (FAKE_VM_NOSTART=1: start does nothing). A `-N` call is the tunnel: it listens on the -L spec's local port
# until it is killed (FAKE_TUNNEL_FAIL=1: it exits at once, as ssh does when the VM isn't up).
$vmFile = Join-Path $dir 'vm.txt'
Set-Content -LiteralPath (Join-Path $dir 'ssh.ps1') -Encoding utf8 -Value ($fakeLogHelper + @'
$vm = Join-Path $env:FAKE_DIR 'vm.txt'
if ($args -contains '-N') {
    $spec = $args[[array]::IndexOf($args, '-L') + 1]
    [IO.File]::AppendAllText((Join-Path $env:FAKE_DIR 'tunnel-log.txt'), "ssh tunnel -L $spec $($args[-1])`r`n")
    if ($env:FAKE_TUNNEL_FAIL -eq '1') { exit 255 }
    $l = New-Object Net.Sockets.TcpListener([Net.IPAddress]::Loopback, [int]($spec -split ':')[0])
    $l.Start()
    while ($true) { Start-Sleep 1 }
}
Write-FakeLog ("ssh " + ($args -join ' '))
$verb = $args[-1]
if ($args[-2] -ne 'qa-host') { 'unknown host'; exit 255 }
$now = if (Test-Path -LiteralPath $vm) { (Get-Content -Raw -LiteralPath $vm).Trim() } else { 'stopped' }
switch ($verb) {
    'status' {
        # FAKE_STATUS_FAILS=n: the first n status calls fail, as an ssh timeout does.
        $cnt = Join-Path $env:FAKE_DIR 'status-count.txt'
        $done = if (Test-Path -LiteralPath $cnt) { [int](Get-Content -Raw -LiteralPath $cnt) } else { 0 }
        if ($done -lt [int]$env:FAKE_STATUS_FAILS) { Set-Content -LiteralPath $cnt -Value ($done + 1); exit 255 }
        "status: $now"
    }
    'start' { if ($env:FAKE_VM_NOSTART -ne '1') { Set-Content -LiteralPath $vm -Value 'running' } }
    'stop' { Set-Content -LiteralPath $vm -Value 'stopped' }
    default { exit 1 }
}
exit 0
'@)
Set-Content -LiteralPath (Join-Path $dir 'ssh.cmd') -Encoding ascii -Value @"
@echo off
powershell -NoProfile -NonInteractive -ExecutionPolicy Bypass -File "%~dp0ssh.ps1" %*
exit /b %ERRORLEVEL%
"@
$sshConf = Join-Path $dir 'qa-ssh.conf'
Set-Content -LiteralPath $sshConf -Value "Host qa-host`nHost qa-vm"
$probe = New-Object Net.Sockets.TcpListener([Net.IPAddress]::Loopback, 0)
$probe.Start()
$tunnelPort = $probe.LocalEndpoint.Port
$probe.Stop()
$cfgVm = Join-Path $dir 'vm.json'
Set-Content -LiteralPath $cfgVm -Value ('{"emulators":[{"name":"vm1","port":' + $tunnelPort + '}]}')
$cfgLocal = Join-Path $dir 'local.json'
Set-Content -LiteralPath $cfgLocal -Value '{"emulators":[{"name":"avd","port":5554,"local":true}]}'
$tunnelFile = Join-Path $state 'emu-tunnel.json'
function Set-RestoreEnv {
    Set-TestEnv
    $env:EMU_SSH = Join-Path $dir 'ssh.cmd'
    $env:EMU_SSH_CONFIG = $sshConf
    $env:EMU_CONFIG = $cfgVm
    $env:EMU_FREE_MB = '4096'
    $env:EMU_WAIT_SECONDS = '20'
    $env:DEV_SYNC_SEAT = 'mailbot.qa'
    Remove-Item -Force -LiteralPath (Join-Path $dir 'status-count.txt') -ErrorAction SilentlyContinue
    foreach ($n in 'FAKE_VM_NOSTART', 'FAKE_TUNNEL_FAIL', 'FAKE_STATUS_FAILS') { Remove-Item "Env:\$n" -ErrorAction SilentlyContinue }
}
function Get-TunnelRecord { if (Test-Path -LiteralPath $tunnelFile) { return (Get-Content -Raw -LiteralPath $tunnelFile | ConvertFrom-Json) } }
function Stop-TestTunnel {
    $t = Get-TunnelRecord
    if ($t) { & taskkill.exe /T /F /PID ([int]$t.pid) 2>&1 | Out-Null }
    for ($i = 0; $i -lt 240 -and (Test-PortAt $tunnelPort); $i++) { Start-Sleep -Milliseconds 250 }
}
function Test-PortAt([int] $P) {
    $c = New-Object Net.Sockets.TcpClient
    try { $c.Connect('127.0.0.1', $P); return $true } catch { return $false } finally { $c.Close() }
}
function Get-SshCalls($Run) { return @(Get-LogLines $Run | Where-Object { $_ -like 'ssh *' } | ForEach-Object { ($_ -split ' ')[-1] }) }
$tunnelLog = Join-Path $dir 'tunnel-log.txt'
function Get-TunnelStarts { if (Test-Path -LiteralPath $tunnelLog) { return @(Get-Content -LiteralPath $tunnelLog | Where-Object { $_ }) } else { return @() } }

Set-RestoreEnv
Set-Content -LiteralPath $vmFile -Value 'stopped'
# Everything down: the VM is started, the tunnel opened, the device checked; nothing else.
$r = Run @('restore', '-NoDevMail')
CheckRun $r ($r.Code -eq 0 -and $r.Out -match 'vm: started' -and $r.Out -match "tunnel: open on 127\.0\.0\.1:$tunnelPort" -and $r.Out -match 'restored') 'restore with all down: exit 0, VM started, tunnel open'
CheckRun $r ((Get-SshCalls $r)[0..1] -join ',' -ceq 'status,start') "restore asks the VM's status, then starts it (got $((Get-SshCalls $r) -join ','))"
CheckRun $r ($r.Log -match '(?m)^ssh -F \S+ -o BatchMode=yes -o ConnectTimeout=15 qa-host status') 'ssh runs with -F <config>, never naming a key'
Check (Test-PortAt $tunnelPort) 'the tunnel listens afterwards'
Check ((Get-TunnelStarts) -ccontains "ssh tunnel -L ${tunnelPort}:127.0.0.1:5555 qa-vm") 'the tunnel forwards the entry port to adb in the VM'
$adb = @(Get-LogLines $r | Where-Object { $_ -like 'adb *' })
CheckRun $r ($adb -ccontains "adb -s 127.0.0.1:$tunnelPort shell getprop ro.kernel.qemu") 'restore runs the qemu check'
CheckRun $r (-not ($r.Log -match 'heavy') -and -not (Test-TestPort)) '-NoDevMail starts no dev-mail'
$first = Get-TunnelRecord

# Run twice: nothing new.
$r = Run @('restore', '-NoDevMail')
CheckRun $r ($r.Code -eq 0 -and $r.Out -match 'vm: already running' -and $r.Out -match 'tunnel: already open') 'a second restore: exit 0, VM and tunnel already up'
CheckRun $r (-not ((Get-SshCalls $r) -contains 'start') -and (Get-TunnelRecord).pid -eq $first.pid -and (Get-TunnelStarts).Count -eq 1) 'a second restore starts no VM and no tunnel'

# The tunnel killed (a memory kill), the VM up: only the tunnel comes back.
Stop-TestTunnel
$r = Run @('restore', '-NoDevMail')
CheckRun $r ($r.Code -eq 0 -and $r.Out -match 'vm: already running' -and $r.Out -match 'tunnel: open on' -and -not ((Get-SshCalls $r) -contains 'start')) 'tunnel killed, VM up: restore reopens only the tunnel'
Check ((Test-PortAt $tunnelPort) -and (Get-TunnelRecord).pid -ne $first.pid) 'a new tunnel listens'

# The VM stopped, the tunnel still ours and open: the VM starts, and the old tunnel (which ended at the
# old VM's sshd) is replaced rather than waited on.
$keep = (Get-TunnelRecord).pid
Set-Content -LiteralPath $vmFile -Value 'stopped'
$r = Run @('restore', '-NoDevMail')
CheckRun $r ($r.Code -eq 0 -and $r.Out -match 'vm: started' -and $r.Out -match "tunnel: stopped \(pid $keep\)" -and $r.Out -match 'tunnel: open on' -and (Get-TunnelRecord).pid -ne $keep) 'VM down, tunnel up: restore starts the VM and replaces the tunnel'
Check (-not (Get-Process -Id $keep -ErrorAction SilentlyContinue) -and (Test-PortAt $tunnelPort)) 'the old tunnel is gone, the new one listens'

# A status that says 'not running' is read as stopped, never as running.
Set-Content -LiteralPath $vmFile -Value 'not running'
$r = Run @('restore', '-NoDevMail')
CheckRun $r ($r.Code -eq 0 -and $r.Out -match 'vm: started' -and (Get-SshCalls $r) -contains 'start') "a VM whose status says 'not running' is started"

# Under the 2 GB floor: nothing restarted, exit 3, the reason for qa.
Stop-TestTunnel
Set-Content -LiteralPath $vmFile -Value 'stopped'
$env:EMU_FREE_MB = '1500'
$r = Run @('restore')
CheckRun $r ($r.Code -eq 3 -and $r.Out -match '1500 MB' -and $r.Out -match 'post the reason in qa' -and (Get-SshCalls $r).Count -eq 0 -and -not (Test-PortAt $tunnelPort)) 'under 2 GB: exit 3, no ssh, no tunnel'
$env:EMU_FREE_MB = '4096'

# A second restore while one runs: exit 2 at once, nothing done.
$sha = [Security.Cryptography.SHA256]::Create()
$hash = -join ($sha.ComputeHash([Text.Encoding]::UTF8.GetBytes($tunnelFile.ToLowerInvariant())) | Select-Object -First 8 | ForEach-Object { $_.ToString('x2') })
$held = New-Object Threading.Mutex($true, "Global\mailcrane-emu-restore-$hash")
try {
    $r = Run @('restore', '-NoDevMail')
    CheckRun $r ($r.Code -eq 2 -and $r.Out -match 'another restore or shutdown is running' -and (Get-SshCalls $r).Count -eq 0) 'a restore during another: exit 2, nothing done'
    $r = Run @('shutdown')
    CheckRun $r ($r.Code -eq 2 -and (Get-SshCalls $r).Count -eq 0) 'a shutdown during a restore: exit 2, nothing done'
} finally { $held.ReleaseMutex(); $held.Dispose() }

# The VM never comes up: exit 1, no tunnel.
$env:FAKE_VM_NOSTART = '1'
$env:EMU_WAIT_SECONDS = '2'
$r = Run @('restore', '-NoDevMail')
CheckRun $r ($r.Code -eq 1 -and $r.Out -match "didn't report running" -and -not (Test-PortAt $tunnelPort)) 'a VM that never runs: exit 1, no tunnel'
Set-RestoreEnv

# The tunnel can't open: exit 1.
$env:FAKE_TUNNEL_FAIL = '1'
$env:EMU_WAIT_SECONDS = '2'
$r = Run @('restore', '-NoDevMail')
CheckRun $r ($r.Code -eq 1 -and $r.Out -match "tunnel to the VM \(qa-vm\) didn't open") 'a tunnel that never opens: exit 1'
Set-RestoreEnv

# The port held by something this script didn't start: exit 1, and it isn't touched.
Remove-Item -Force -LiteralPath $tunnelFile -ErrorAction SilentlyContinue
$l = New-Object Net.Sockets.TcpListener([Net.IPAddress]::Loopback, $tunnelPort)
$l.Start()
try {
    $r = Run @('restore', '-NoDevMail')
    CheckRun $r ($r.Code -eq 1 -and $r.Out -match "port $tunnelPort listens, but not through a tunnel this script opened") 'a foreign listener on the tunnel port: exit 1'
    Check (Test-PortAt $tunnelPort) 'the foreign listener is left alone'
} finally { $l.Stop() }

# Not an emulator behind the tunnel: exit 1 before dev-mail.
$env:FAKE_KERNEL = '0'
$r = Run @('restore')
CheckRun $r ($r.Code -eq 1 -and $r.Out -match 'is not an emulator' -and -not (Test-TestPort)) 'restore to a device that is not an emulator: exit 1, no dev-mail'
Check (-not (Test-PortAt $tunnelPort) -and -not (Test-Path -LiteralPath $tunnelFile)) 'a restore that fails after opening the tunnel closes it again'
Set-RestoreEnv

# A local entry, or no ssh config: refused before any ssh.
$env:EMU_CONFIG = $cfgLocal
$r = Run @('restore')
CheckRun $r ($r.Code -eq 1 -and $r.Out -match 'local emulator' -and -not $r.Log) 'restore refuses a local emulator'
Set-RestoreEnv
$env:EMU_SSH_CONFIG = Join-Path $dir 'missing.conf'
$r = Run @('restore')
CheckRun $r ($r.Code -eq 1 -and $r.Out -match 'no ssh config' -and -not $r.Log) 'restore refuses without the ssh config'
Set-RestoreEnv

# With dev-mail: all three come back; again: all already up.
[IO.File]::WriteAllText($heavyLog, '')
$r = Run @('restore')
CheckRun $r ($r.Code -eq 0 -and $r.Out -match 'dev-mail is up' -and $r.Out -match 'dev-mail up' -and (Test-TestPort)) 'restore brings dev-mail back too'
# Through the same source check as dev-mail start (#2618): built in the trusted tree, never the checkout.
$hl = @((Get-Content -LiteralPath $heavyLog) | Where-Object { $_ -like 'heavy *' })
CheckRun $r ($hl.Count -eq 1 -and $hl[0] -like "* in $srcRootTest\tree" -and $r.Out -match "trusted source tree .* at origin/main $mainShaTest") "restore's dev-mail builds in the trusted source tree at origin/main (got $($hl -join ' | '))"
$r = Run @('restore', '-NewMailEvery', '5')
CheckRun $r ($r.Code -eq 0 -and $r.Out -match 'dev-mail is already running' -and $r.Out -match 'tunnel: already open') 'a second restore leaves dev-mail running'
CheckRun $r ($r.Out -match '-NewMailEvery 5 was not applied') 'restore says a running dev-mail keeps its interval'

# A navigation mode navmode.ps1 switched (#3070): restore warns while its saved original is there, and shutdown puts
# it back through navmode.ps1 before anything disconnects adb (dev-mail's stop does too), then deletes the file.
$navDir = Join-Path $state 'qa-artifacts'
New-Item -ItemType Directory -Force -Path $navDir | Out-Null
$navFile = Join-Path $navDir "navmode-was-127.0.0.1_$tunnelPort.txt"
[IO.File]::WriteAllText($navFile, 'threebutton')
$env:QA_SETTLE_MS = '10'
$r = Run @('restore')
CheckRun $r ($r.Code -eq 0 -and $r.Out -match 'WARNING: navmode\.ps1 saved an original navigation mode for 127\.0\.0\.1:\d+ that was never put back') 'restore warns while a switched navigation mode is pending'
[IO.File]::Delete($navFile)
$r = Run @('restore', '-NoDevMail')
CheckRun $r ($r.Code -eq 0 -and -not ($r.Out -match 'navigation mode')) 'restore with no saved navigation mode says nothing of it'
[IO.File]::WriteAllText($navFile, 'threebutton')

# shutdown: dev-mail stopped, disconnect, tunnel closed, VM stopped; again: still exit 0.
$r = Run @('shutdown')
$navLines = @(Get-LogLines $r)
$overlayAt = [array]::IndexOf($navLines, "adb -s 127.0.0.1:$tunnelPort shell cmd overlay enable-exclusive --category com.android.internal.systemui.navbar.threebutton")
$disconnectAt = [array]::IndexOf($navLines, "adb disconnect 127.0.0.1:$tunnelPort")
CheckRun $r ($overlayAt -ge 0 -and $overlayAt -lt $disconnectAt -and $r.Out -match 'restored threebutton navigation' -and -not (Test-Path -LiteralPath $navFile)) 'shutdown puts the saved navigation mode back before any adb disconnect, and the file goes'
CheckRun $r ($r.Code -eq 0 -and $r.Out -match 'shut down' -and $r.Out -match 'dev-mail stopped' -and (Get-SshCalls $r) -contains 'stop' -and (Get-LogLines $r) -ccontains "adb disconnect 127.0.0.1:$tunnelPort") 'shutdown: exit 0, dev-mail stopped, adb disconnected, VM stopped'
for ($i = 0; $i -lt 240 -and ((Test-PortAt $tunnelPort) -or (Test-TestPort)); $i++) { Start-Sleep -Milliseconds 250 }
Check (-not (Test-PortAt $tunnelPort) -and -not (Test-Path -LiteralPath $tunnelFile) -and (Get-Content -Raw $vmFile).Trim() -eq 'stopped') 'after shutdown: tunnel closed, no record, VM stopped'
Check (-not (Test-TestPort) -and @(Get-Keepers).Count -eq 0) 'after shutdown: no dev-mail keeper or server left'
# A saved mode that doesn't come back is only a warning: the exit stays 0 and the file stays for the next restore.
[IO.File]::WriteAllText($navFile, 'gesture')
$r = Run @('shutdown')
CheckRun $r ($r.Code -eq 0 -and -not ((Get-SshCalls $r) -contains 'stop')) 'a second shutdown: exit 0, no stop sent'
CheckRun $r ($r.Out -match 'WARNING: the navigation mode was not put back \(navmode\.ps1 exit 1\)' -and (Test-Path -LiteralPath $navFile)) 'a navigation mode that does not come back: a warning, the saved file kept'
# A device whose adb call hangs doesn't hold the shutdown: navmode.ps1 is stopped at the deadline, a warning.
$env:FAKE_NAVMODE_HANG = '1'
$env:EMU_NAVMODE_SECONDS = '3'
$navStarted = Get-Date
$r = Run @('shutdown')
CheckRun $r ($r.Code -eq 0 -and $r.Out -match 'not put back \(navmode\.ps1 exit none: stopped after 3 s\)' -and ((Get-Date) - $navStarted).TotalSeconds -lt 45 -and (Test-Path -LiteralPath $navFile)) 'a navmode restore that hangs is stopped at its deadline: a warning, shutdown goes on'
Remove-Item Env:\FAKE_NAVMODE_HANG, Env:\EMU_NAVMODE_SECONDS -ErrorAction SilentlyContinue
[IO.File]::Delete($navFile)
Remove-Item Env:\QA_SETTLE_MS -ErrorAction SilentlyContinue

# A tunnel opened by hand (no record): shutdown stops the VM but says the port still listens, exit 1.
Set-Content -LiteralPath $vmFile -Value 'running'
$l = New-Object Net.Sockets.TcpListener([Net.IPAddress]::Loopback, $tunnelPort)
$l.Start()
try {
    $r = Run @('shutdown')
    CheckRun $r ($r.Code -eq 1 -and $r.Out -match "port $tunnelPort still listens" -and -not ($r.Out -match 'shut down:') -and (Get-Content -Raw $vmFile).Trim() -eq 'stopped') 'shutdown with a hand-opened tunnel: VM stopped, exit 1, port reported'
    Check (Test-PortAt $tunnelPort) 'the hand-opened listener is left alone'
} finally { $l.Stop() }

# Only the QA seat: a dev seat's restore and shutdown, and either with -Emulator, do nothing.
Set-RestoreEnv
foreach ($seat in 'mailbot.dev1', 'dev3', '') {
    if ($seat) { $env:DEV_SYNC_SEAT = $seat } else { Remove-Item Env:\DEV_SYNC_SEAT -ErrorAction SilentlyContinue }
    foreach ($v in 'restore', 'shutdown') {
        $r = Run @($v)
        CheckRun $r ($r.Code -eq 1 -and $r.Out -match 'QA seat only' -and -not $r.Log -and -not (Test-PortAt $tunnelPort)) "$v as seat '$seat': refused, nothing run"
    }
}
Set-RestoreEnv
foreach ($v in 'restore', 'shutdown') {
    $r = Run @($v, '-Emulator', 'vm1')
    CheckRun $r ($r.Code -eq 1 -and $r.Out -match 'no -Emulator' -and -not $r.Log) "$v with -Emulator: refused, nothing run"
}

# One failed `status` (an ssh timeout) is not a stopped VM: retried, and a running VM and its tunnel are left alone.
Set-RestoreEnv
Set-Content -LiteralPath $vmFile -Value 'running'
$r = Run @('restore', '-NoDevMail')
CheckRun $r ($r.Code -eq 0 -and $r.Out -match 'tunnel: open on') 'status test: a first restore brings the tunnel up'
$first = Get-TunnelRecord
$starts = (Get-TunnelStarts).Count
$env:FAKE_STATUS_FAILS = '1'
Remove-Item -Force -LiteralPath (Join-Path $dir 'status-count.txt') -ErrorAction SilentlyContinue
$r = Run @('restore', '-NoDevMail')
CheckRun $r ($r.Code -eq 0 -and $r.Out -match 'vm: already running' -and -not ((Get-SshCalls $r) -contains 'start')) 'a failed first status is retried: no start sent'
Check ((Get-TunnelRecord).pid -eq $first.pid -and (Get-TunnelStarts).Count -eq $starts -and (Test-PortAt $tunnelPort)) 'a failed first status leaves the working tunnel alone'
# Every status fails: nothing is touched, exit 1.
$env:FAKE_STATUS_FAILS = '99'
Remove-Item -Force -LiteralPath (Join-Path $dir 'status-count.txt') -ErrorAction SilentlyContinue
$r = Run @('restore', '-NoDevMail')
CheckRun $r ($r.Code -eq 1 -and $r.Out -match "can't read the VM's state" -and -not ((Get-SshCalls $r) -contains 'start') -and (Get-TunnelRecord).pid -eq $first.pid -and (Test-PortAt $tunnelPort)) 'a status that never answers: exit 1, no start, tunnel untouched'
Set-RestoreEnv

# shutdown without a usable adb (#2081): a warning, the tunnel and the VM still go, exit 1 at the end.
$r = Run @('restore', '-NoDevMail')
$fakeAdb = $env:EMU_ADB
$env:EMU_ADB = Join-Path $dir 'no-such-adb.exe'
$r = Run @('shutdown')
CheckRun $r ($r.Code -eq 1 -and $r.Out -match 'WARNING: adb not found' -and (Get-SshCalls $r) -contains 'stop' -and -not (Test-PortAt $tunnelPort) -and -not (Test-Path -LiteralPath $tunnelFile) -and (Get-Content -Raw $vmFile).Trim() -eq 'stopped') 'shutdown without adb: warns, tunnel closed, VM stopped, exit 1'
# restore needs adb to do its job (#2083): refused up front, naming where it looked, before the VM or tunnel is touched.
$env:EMU_ADB = Join-Path $dir 'no-such-adb.exe'
Set-Content -LiteralPath $vmFile -Value 'stopped'
$r = Run @('restore', '-NoDevMail')
CheckRun $r ($r.Code -eq 1 -and $r.Out -match 'adb not found' -and $r.Out -match 'Looked in: EMU_ADB \(.*no-such-adb' -and -not ((Get-SshCalls $r) -contains 'start') -and -not (Test-PortAt $tunnelPort) -and (Get-Content -Raw $vmFile).Trim() -eq 'stopped') 'restore without adb: refused naming where it looked, VM and tunnel untouched'
# Without EMU_ADB the SDK's platform-tools come before PATH.
$sdk = Join-Path $dir 'sdk'
New-Item -ItemType Directory -Force -Path (Join-Path $sdk 'platform-tools') | Out-Null
Copy-Item -LiteralPath (Join-Path $env:SystemRoot 'System32\cmd.exe') -Destination (Join-Path $sdk 'platform-tools\adb.exe')
$env:EMU_ADB = $fakeAdb
$r = Run @('restore', '-NoDevMail')
Remove-Item Env:\EMU_ADB
$savedHome = $env:ANDROID_HOME
$env:ANDROID_HOME = $sdk
$r = Run @('shutdown')
$env:ANDROID_HOME = $savedHome
if (-not $savedHome) { Remove-Item Env:\ANDROID_HOME -ErrorAction SilentlyContinue }
CheckRun $r ($r.Out -match [regex]::Escape((Join-Path $sdk 'platform-tools\adb.exe')) -and (Get-Content -Raw $vmFile).Trim() -eq 'stopped') 'shutdown finds adb in ANDROID_HOME platform-tools before PATH'
Set-RestoreEnv

# shutdown leaves a dev seat's dev-mail running; the tunnel and VM still go.
$r = Run @('restore', '-NoDevMail')
$env:DEV_SYNC_SEAT = 'mailbot.dev1'
$r = Run @('dev-mail', 'start')
CheckRun $r ($r.Code -eq 0 -and (Test-TestPort)) 'dev seat test: a dev seat starts dev-mail'
$env:DEV_SYNC_SEAT = 'mailbot.qa'
$r = Run @('shutdown')
CheckRun $r ($r.Code -eq 0 -and $r.Out -match 'started by mailbot\.dev1, not QA: left running' -and (Get-SshCalls $r) -contains 'stop') "shutdown leaves another seat's dev-mail running"
Check ((Test-TestPort) -and @(Get-Keepers).Count -ge 1 -and -not (Test-PortAt $tunnelPort) -and (Get-Content -Raw $vmFile).Trim() -eq 'stopped') "the dev seat's dev-mail is still up; tunnel closed, VM stopped"
$r = Run @('dev-mail', 'stop')
CheckRun $r ($r.Code -eq 0) 'the dev seat stops its own dev-mail'
for ($i = 0; $i -lt 240 -and (Test-TestPort); $i++) { Start-Sleep -Milliseconds 250 }
Set-TestEnv
foreach ($n in 'EMU_SSH', 'EMU_SSH_CONFIG', 'EMU_FREE_MB', 'DEV_SYNC_SEAT', 'FAKE_STATUS_FAILS') { Remove-Item "Env:\$n" -ErrorAction SilentlyContinue }

Complete-EmuTest
