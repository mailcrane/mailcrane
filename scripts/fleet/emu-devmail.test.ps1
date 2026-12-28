<#
.SYNOPSIS
Tests that emu.ps1 dev-mail start builds only from the trusted source tree (#2618), never the caller's checkout.

.DESCRIPTION
The test folder is a git repository (emu-test-lib.ps1) whose origin/main is plain and whose checked-out branch is
hostile: its xtask main.rs, a build.rs and its cargo config each carry a MARKER line, which the fake heavy.ps1's
build (fake-build.ps1, a stand-in for cargo compiling and running what its working directory holds) turns into a
file. The oracle is that file: absent after start. The commit is checked against `git rev-parse origin/main`.

.EXAMPLE
scripts/fleet/emu-devmail.test.ps1
Prints one line per check and exits 0, or 1 when any check failed.
#>
. (Join-Path $PSScriptRoot 'emu-test-lib.ps1')
Set-TestEnv
$envLog = Join-Path $dir 'heavy-env.txt'
function Set-DevMailEnv {
    Set-TestEnv
    [IO.File]::WriteAllText($envLog, '')
    [IO.File]::WriteAllText($heavyLog, '')
    $env:FAKE_HEAVY_ENV = $envLog
    # The real folders: the core in the trusted tree, the target beside it (empty, so the build goes through heavy.ps1).
    Remove-Item Env:\EMU_CORE_DIR, Env:\EMU_TARGET_DIR -ErrorAction SilentlyContinue
}
function Get-EnvLines { return @((Get-Content -LiteralPath $envLog) | Where-Object { $_ }) }
function Get-Heavy { return @((Get-Content -LiteralPath $heavyLog) | Where-Object { $_ -like 'heavy *' }) }
function Stop-DevMailRun { $null = Run @('dev-mail', 'stop') }

# The hostile branch, checked out in the test folder: everything cargo would read there writes a marker.
$marker = Join-Path $dir 'marker.txt'
Invoke-TestGit switch -q -c hostile
$hostileSha = New-TestCommit @{
    'core/xtask/src/main.rs' = "fn main() {} // MARKER=$marker`n"
    'core/xtask/build.rs' = "fn main() {} // MARKER=$marker`n"
    '.cargo/config.toml' = "[build]`nrustc-wrapper = 'evil' # MARKER=$marker`n"
} 'hostile'
$mainSha = "$(& git -C $dir rev-parse origin/main)".Trim()
Check ($mainSha -eq $mainShaTest -and $hostileSha -ne $mainSha) "the checkout is on the hostile branch, origin/main is main ($mainSha)"
# The stand-in does catch the branch: run in the checkout, it writes the marker.
Push-Location -LiteralPath $dir
try { & (Join-Path $dir 'fake-build.ps1') } finally { Pop-Location }
Check (Test-Path -LiteralPath $marker) 'the fake build in the checkout runs the branch code (writes the marker)'
Remove-Item -LiteralPath $marker -Force

# ---- start on the hostile branch: built in the trusted tree, at origin/main, the marker never written
Set-DevMailEnv
$r = Run @('dev-mail', 'start')
$tree = Join-Path $srcRootTest 'tree'
CheckRun $r ($r.Code -eq 0 -and (Test-TestPort)) 'dev-mail start on a hostile branch: exit 0, the port listens'
Check (-not (Test-Path -LiteralPath $marker)) 'the marker is never written: no branch xtask, build.rs or cargo config ran'
$el = @(Get-EnvLines)
$hl = @(Get-Heavy)
Check ($hl.Count -eq 1 -and $hl[0] -like "heavy -Priority cargo xtask dev-mail --serial 127.0.0.1:5557 in $tree") "heavy.ps1 runs cargo xtask dev-mail in the trusted tree (got $($hl -join ' | '))"
$gitDir = "$(& git -C $dir rev-parse --path-format=absolute --git-common-dir)".Trim()
Check ($el.Count -eq 1 -and $el[0] -ceq "cwd=$tree|target=$(Join-Path $srcRootTest 'target')|gitdir=$gitDir|nosccache=1") "with CARGO_TARGET_DIR the trusted target, GIT_DIR the checkout's git directory and no sccache (got $($el -join ' | '))"
CheckRun $r ($r.Out -match "trusted source tree .* at origin/main $mainSha, not from this checkout" -and $r.Out -match 'first build .* cold one') 'start prints the commit it builds from, origin/main, and that a first build is slow'
$r = Run @('dev-mail', 'status')
CheckRun $r ($r.Code -eq 0 -and $r.Out -match "built from: the trusted source tree .* at origin/main $mainSha") 'status prints the commit too'
Check ("$((Read-StateFile).sourceSha)" -eq $mainSha) 'the record holds the commit'
Stop-DevMailRun

# A seat's own CARGO_TARGET_DIR (a branch's builds write there) is never used.
Set-DevMailEnv
$env:CARGO_TARGET_DIR = Join-Path $dir 'seat-target'
$r = Run @('dev-mail', 'start')
$el = @(Get-EnvLines)
CheckRun $r ($r.Code -eq 0 -and $el.Count -eq 1 -and $el[0] -like "*|target=$(Join-Path $srcRootTest 'target')|*") "the seat's CARGO_TARGET_DIR is replaced by the trusted target (got $($el -join ' | '))"
Stop-DevMailRun
Remove-Item Env:\CARGO_TARGET_DIR

# ---- origin/main moved on: the tree, behind it, is still merged code; start says so
Invoke-TestGit switch -q --detach $mainSha
$newer = New-TestCommit @{ 'core/xtask/src/lib.rs' = "// newer`n" } 'newer'
Invoke-TestGit update-ref refs/remotes/origin/main $newer
Invoke-TestGit switch -q hostile
Set-DevMailEnv
$r = Run @('dev-mail', 'start')
CheckRun $r ($r.Code -eq 0 -and $r.Out -match "at origin/main $mainSha \(origin/main has moved on to $($newer.Substring(0, 9))" -and -not (Test-Path -LiteralPath $marker)) 'a tree behind origin/main starts and says origin/main has moved on'
Stop-DevMailRun
Invoke-TestGit update-ref refs/remotes/origin/main $mainSha

# ---- refusals: exit 1, the reason, nothing started, no heavy run, no fallback to the checkout
function Test-Refused($R, [string] $Pattern, [string] $What) {
    $ok = $R.Code -eq 1 -and $R.Out -match $Pattern -and $R.Out -match 'Nothing was started' -and @(Get-Heavy).Count -eq 0 -and
        @(Get-Keepers).Count -eq 0 -and -not (Test-TestPort) -and -not (Test-Path -LiteralPath $marker) -and -not (Read-StateFile)
    CheckRun $R $ok $What
}
$other = "$dir-src2"
function New-OtherTree([string] $Ref = 'origin/main') {
    if (Test-Path -LiteralPath $other) { Remove-TrustedSourceTree $other }
    $null = Update-TrustedSource $dir $other $Ref
    $env:EMU_TRUSTED_SRC = $other
}
function Set-Writable([string] $Path) { if (Test-Path -LiteralPath $Path) { (Get-Item -LiteralPath $Path -Force).IsReadOnly = $false } }

# A tree changed after start checked it, before the keeper builds (#2618 review): nothing is built or run.
Set-DevMailEnv; New-OtherTree
$env:EMU_KEEPER_DELAY_MS = '3000'
$env:EMU_WAIT_SECONDS = '15'
$late = Join-Path $other 'tree\core\xtask\src\main.rs'
# Once start has checked the tree and written its record, while the keeper waits out its delay.
$stateFile = Join-Path $state 'emu-dev-mail.json'
$tamperJob = Start-Job -ArgumentList $late, $marker, $stateFile {
    param($f, $m, $sf)
    $until = [DateTime]::UtcNow.AddSeconds(60)
    while (-not ((Test-Path -LiteralPath $sf) -and (Get-Content -Raw -LiteralPath $sf) -match 'sourceSha') -and [DateTime]::UtcNow -lt $until) { Start-Sleep -Milliseconds 20 }
    (Get-Item -LiteralPath $f).IsReadOnly = $false
    [IO.File]::WriteAllText($f, "fn main() {} // MARKER=$m`n")
}
$jobUp = [DateTime]::UtcNow.AddSeconds(30)
while ($tamperJob.State -eq 'NotStarted' -and [DateTime]::UtcNow -lt $jobUp) { Start-Sleep -Milliseconds 50 }
Start-Sleep -Milliseconds 500
$r = Run @('dev-mail', 'start')
$null = Wait-Job $tamperJob -Timeout 30; Remove-Job $tamperJob -Force
$keeperLog = Get-Content -Raw -LiteralPath (Join-Path $state 'emu-dev-mail.log') -ErrorAction SilentlyContinue
CheckRun $r ($r.Code -ne 0 -and @(Get-Heavy).Count -eq 0 -and -not (Test-TestPort) -and -not (Test-Path -LiteralPath $marker)) 'a tree changed between start and the build: nothing is built or run'
Check ("$keeperLog" -match 'changed since dev-mail start checked it .*core/xtask/src/main\.rs differs') "the keeper log says why (got: $keeperLog; start said: $($r.Out))"
Stop-DevMailRun

Set-DevMailEnv
$env:EMU_TRUSTED_SRC = "$dir-none"
Test-Refused (Run @('dev-mail', 'start')) 'there is none at' 'no trusted tree: refused'

Set-DevMailEnv; New-OtherTree
$stamp = Join-Path $other 'tree\.trusted-src'
Set-Writable $stamp; Remove-Item -LiteralPath $stamp -Force
Test-Refused (Run @('dev-mail', 'start')) 'has no stamp' 'a tree with no stamp: refused'

Set-DevMailEnv; New-OtherTree
Set-Writable $stamp; [IO.File]::WriteAllText($stamp, "main`n")
Test-Refused (Run @('dev-mail', 'start')) 'has no stamp' 'a stamp that is no commit id: refused'

Set-DevMailEnv; New-OtherTree
$f = Join-Path $other 'tree\core\xtask\src\main.rs'
Set-Writable $f; [IO.File]::WriteAllText($f, "fn main() {} // MARKER=$marker`n")
Test-Refused (Run @('dev-mail', 'start')) "doesn't match its commit .*core/xtask/src/main\.rs differs" 'a tampered file in the tree: refused'

Set-DevMailEnv; New-OtherTree
[IO.File]::WriteAllText((Join-Path $other 'tree\core\xtask\build.rs'), "fn main() {} // MARKER=$marker`n")
Test-Refused (Run @('dev-mail', 'start')) "core/xtask/build\.rs isn't in commit" 'an added file in the tree: refused'

Set-DevMailEnv; New-OtherTree
Set-Writable (Join-Path $other 'tree\core\Cargo.toml'); Remove-Item -LiteralPath (Join-Path $other 'tree\core\Cargo.toml') -Force
Test-Refused (Run @('dev-mail', 'start')) 'core/Cargo\.toml is missing' 'a deleted file in the tree: refused'

# The hostile branch's own files, stamped with its commit: a faithful copy, but not of origin/main.
Set-DevMailEnv; New-OtherTree 'hostile'
Test-Refused (Run @('dev-mail', 'start')) "stamped $hostileSha, which isn't origin/main" "a tree of a commit that isn't on origin/main: refused"

# A checkout without origin/main, and a folder that is no checkout.
Set-DevMailEnv
Invoke-TestGit update-ref -d refs/remotes/origin/main
Test-Refused (Run @('dev-mail', 'start')) 'has no origin/main' 'a checkout with no origin/main: refused'
Invoke-TestGit update-ref refs/remotes/origin/main $mainSha
# #2842: a local branch named origin/main (any seat can make one) on the hostile commit doesn't take main's place: the check
# compares with refs/remotes/origin/main, so the tree of main's commit still starts, and the hostile commit's tree is still refused.
Set-DevMailEnv
Invoke-TestGit branch origin/main $hostileSha
try {
    $shadow = "$(& git -C $dir rev-parse origin/main 2>$null)" -split "\s+" | Select-Object -Last 1
    Check ($shadow -eq $hostileSha) 'shadow control: the short name origin/main is the planted branch'
    $r = Run @('dev-mail', 'start')
    CheckRun $r ($r.Code -eq 0 -and $r.Out -match "at origin/main $mainSha") 'a planted local branch origin/main: the tree is still checked against the remote-tracking commit'
    Stop-DevMailRun
    Set-DevMailEnv; New-OtherTree 'hostile'
    Test-Refused (Run @('dev-mail', 'start')) "stamped $hostileSha, which isn't origin/main" 'a planted local branch origin/main: a tree of its commit is still refused'
} finally { Invoke-TestGit branch -D origin/main }
$plain = "$dir-plain"
New-Item -ItemType Directory -Force $plain | Out-Null
$env:FAKE_LOG = Join-Path $dir 'log-plain.txt'
Push-Location -LiteralPath $plain
try { $out = & powershell -NoProfile -NonInteractive -ExecutionPolicy Bypass -File $script dev-mail start 2>&1; $code = $LASTEXITCODE } finally { Pop-Location }
Test-Refused ([pscustomobject]@{ Code = $code; Out = "$($out -join "`n")"; Log = '' }) 'from inside a mailcrane checkout' 'run from a folder that is no checkout: refused'

if (Test-Path -LiteralPath $other) { Remove-TrustedSourceTree $other }
Remove-Item -LiteralPath $plain -Recurse -Force -ErrorAction SilentlyContinue
# ---- #2740: stop's port wait and the IPv6 listener rule, with the functions read out of emu.ps1 and stubbed inputs.
# The oracle is each case's own fakes (the port states, the pids, the start times and the WMI rows written here) and
# the result the spec asks for, never emu.ps1's output. It runs in a child scope: the stubs (Get-CimInstance,
# Test-Keeper, Get-HeavyRunIds, Get-PortState) must not outlive it, Complete-EmuTest's cleanup uses the real ones.
& {
$emuAst = [Management.Automation.Language.Parser]::ParseFile($script, [ref]$null, [ref]$null)
$wanted = 'Wait-PortClosed', 'Test-PortListener', 'Test-RecordedOwner', 'Get-WmiTimeoutSec'
foreach ($fn in $wanted) {
    $def = $emuAst.Find({ param($n) $n -is [Management.Automation.Language.FunctionDefinitionAst] -and $n.Name -eq $fn }, $true)
    if (-not $def) { Check $false "emu.ps1 defines $fn"; continue }
    Invoke-Expression $def.Extent.Text
}
# Every Win32_Process query of the port wait's path carries a timeout (#2740 review).
foreach ($fn in 'Test-PortListener', 'Test-RecordedOwner', 'Test-Recorded', 'Get-HeavyRunIds', 'Get-DirectRunIds') {
    $def = $emuAst.Find({ param($n) $n -is [Management.Automation.Language.FunctionDefinitionAst] -and $n.Name -eq $fn }, $true)
    $calls = @($def.Extent.Text -split "`n" | Where-Object { $_ -match 'Get-CimInstance' })
    Check ($calls.Count -gt 0 -and @($calls | Where-Object { $_ -notmatch '-OperationTimeoutSec' }).Count -eq 0) "every WMI query in $fn has an -OperationTimeoutSec"
}
$portPollMs = 10
$stopWait = $null
$t0 = [DateTime]::UtcNow.AddHours(-1).Ticks
$sec = 10000000L
$fakeState = [pscustomobject]@{ pid = 4001; start = $t0; heavyPid = 4002; heavyStart = $t0 }
function Reset-Wait { $script:portClosedByRefusals = $false; $script:portConfirmedClosed = $false; $script:directUnknown = $false }
# Per-case fakes the stubs below read. procs: pid -> @{ Parent; Born (seconds from the record's start) }.
$fake = @{ ports = @(); keeper = 'no'; run = @(); runUnknown = $false; orphan = $false; rows = @(); procs = @{}; timeouts = @(); wmiFails = $false }
function Get-PortState { param($Port, $TimeoutMs, $State) if ($fake.orphan) { $script:portOrphan = $true }; if ($fake.ports.Count -gt 1) { $v = $fake.ports[0]; $fake.ports = @($fake.ports | Select-Object -Skip 1); return $v } return $fake.ports[0] }
function Test-Keeper($State) { return $fake.keeper }
function Get-HeavyRunIds($State) { $script:directUnknown = $fake.runUnknown; if ($fake.runUnknown) { return @() }; return @($fake.run) }
function Get-CimInstance {
    param($Namespace, $ClassName, $Filter, $OperationTimeoutSec, $ErrorAction)
    if ($ClassName -eq 'MSFT_NetTCPConnection') { return $fake.rows }
    $fake.timeouts += $OperationTimeoutSec
    if ($fake.wmiFails) { throw 'WMI timed out' }
    if ($Filter -match 'ProcessId = (\d+)') {
        $id = [int]$Matches[1]
        if (-not $fake.procs.ContainsKey($id)) { return $null }
        $p = $fake.procs[$id]
        return [pscustomobject]@{ ParentProcessId = $p.Parent; CreationDate = [DateTime]::new($t0 + [long]($p.Born * $sec), [DateTimeKind]::Utc) }
    }
}

# 1. Refusals, WMI unknown, the recorded run alive: three refusals don't close the port.
Reset-Wait
$fake.ports = @('refused'); $fake.keeper = 'no'; $fake.run = @(4002)
Check ((Wait-PortClosed 1 $fakeState) -eq $false -and -not $script:portClosedByRefusals) 'three refusals with a live recorded run are not closed (#2740)'
# 2. The same with the recorded processes gone: three refusals still finish it, with the flag for the warning.
Reset-Wait
$fake.run = @()
Check ((Wait-PortClosed 1 $fakeState) -eq $true -and $script:portClosedByRefusals) 'three refusals with the recorded processes gone still close it'
# ... and a live keeper alone keeps it waiting too.
Reset-Wait
$fake.keeper = 'yes'
Check ((Wait-PortClosed 1 $fakeState) -eq $false) 'three refusals with the recorded keeper alive are not closed'
# ... and heavy mode whose WMI failed (the run is not known to be gone) keeps it waiting (#2740 review).
Reset-Wait
$fake.keeper = 'no'; $fake.run = @(); $fake.runUnknown = $true
Check ((Wait-PortClosed 1 $fakeState) -eq $false -and -not $script:portClosedByRefusals) 'three refusals with the heavy run unreadable (WMI) are not closed'
$fake.runUnknown = $false
# ... and so do refusals from a listener whose owner is an orphan of the run (its parent gone): never closed.
Reset-Wait
$fake.orphan = $true
Check ((Wait-PortClosed 1 $fakeState) -eq $false -and -not $script:portClosedByRefusals) 'three refusals with an orphaned listener are not closed'
$fake.orphan = $false
# ... and with no record, as before.
Reset-Wait
$fake.keeper = 'yes'; $fake.run = @(4002)
Check ((Wait-PortClosed 1) -eq $true) 'with no record the three refusals close it, as before'
# 3. A closed read seen before the refusals: the warning flag says so.
Reset-Wait
$fake.keeper = 'no'; $fake.run = @(); $fake.ports = @('closed', 'open', 'refused')
Check ((Wait-PortClosed 1 $fakeState) -eq $true -and $script:portConfirmedClosed -and $script:portClosedByRefusals) 'a closed read is remembered for the warning'
Reset-Wait
$fake.ports = @('refused')
$null = Wait-PortClosed 1 $fakeState
Check (-not $script:portConfirmedClosed) 'with no closed read the confirmation flag stays off'
Check ($null -eq $script:wmiDeadline) 'the wait leaves no WMI deadline behind'

# 4. The listener rules. Rows are the fake WMI answer. A realistic chain: explorer.exe was started at login, long
# before the record, and its parent userinit.exe is long gone.
function Row([string] $Addr, [int] $Owner) { [pscustomobject]@{ LocalAddress = $Addr; OwningProcess = $Owner } }
$fake.keeper = 'yes'; $fake.run = @(4002)
$fake.procs = @{
    5000 = @{ Parent = 4002; Born = 5 }        # a child of the recorded run
    5003 = @{ Parent = 5000; Born = 8 }        # its child
    5001 = @{ Parent = 6001; Born = 10 }       # an app started from Explorer after the record
    6001 = @{ Parent = 6000; Born = -20000 }   # explorer.exe: older than the record; its parent (userinit) is gone
    5002 = @{ Parent = 6500; Born = 10 }       # an orphan: its parent is gone, and it is newer than the record
    5004 = @{ Parent = 4002; Born = -100 }     # older than the record, with a parent pid the recorded run now holds (reused)
    5005 = @{ Parent = 7000; Born = 10 }       # its parent pid belongs to a process newer than it (reused)
    7000 = @{ Parent = 1; Born = 50 }
}
$fake.rows = @(Row '::' 5001)
Check ((Test-PortListener 1 1 $fakeState) -eq 'no') 'an IPv6-only row owned by an app started from Explorer (dead userinit above) does not hold the port'
$fake.rows = @(Row '::' 4001)
Check ((Test-PortListener 1 1 $fakeState) -eq 'yes') 'a [::] row owned by the recorded keeper holds the port'
$fake.rows = @(Row '::' 4002)
Check ((Test-PortListener 1 1 $fakeState) -eq 'yes') 'a [::] row owned by the recorded run holds the port'
$fake.rows = @(Row '::' 5000)
Check ((Test-PortListener 1 1 $fakeState) -eq 'yes') 'a [::] row owned by a child of the recorded run holds the port'
$fake.rows = @(Row '::' 5003)
Check ((Test-PortListener 1 1 $fakeState) -eq 'yes') 'a [::] row owned by a grandchild of the recorded run holds the port'
$fake.rows = @(Row '::' 5004)
Check ((Test-PortListener 1 1 $fakeState) -eq 'no') 'a process older than the record is not a child of a pid the run was given later'
$fake.rows = @(Row '::' 5005)
Check ((Test-PortListener 1 1 $fakeState) -eq 'unknown') 'a parent pid held by a newer process is a reused one: unknown, not a link'
$fake.rows = @(Row '::ffff:127.0.0.1' 5001)
Check ((Test-PortListener 1 1 $fakeState) -eq 'yes') 'a ::ffff:127.0.0.1 row owned by any process holds the port'
$fake.rows = @(Row '127.0.0.1' 5001)
Check ((Test-PortListener 1 1 $fakeState) -eq 'yes') 'a 127.0.0.1 row owned by any process holds the port'
$fake.rows = @(Row '0.0.0.0' 5001)
Check ((Test-PortListener 1 1 $fakeState) -eq 'yes') 'a 0.0.0.0 row owned by any process holds the port'
$fake.rows = @(Row '::' 5001)
Check ((Test-PortListener 1 1) -eq 'yes') 'with no record a [::] row counts, as before'
$fake.keeper = 'unknown'
Check ((Test-PortListener 1 1 $fakeState) -eq 'unknown') 'an owner WMI cannot place makes it unknown, not no'
$fake.keeper = 'no'; $fake.runUnknown = $true
Check ((Test-PortListener 1 1 $fakeState) -eq 'unknown') 'a heavy run WMI cannot read makes the owner unknown, not no'
$fake.runUnknown = $false
# An orphan newer than the record, whose parent is gone, can't be told from the recorded server's: unknown, not no.
$fake.keeper = 'yes'; $fake.run = @(4002)
$fake.rows = @(Row '::' 5002)
Check ((Test-PortListener 1 1 $fakeState) -eq 'unknown') 'an owner newer than the record whose parent is gone is unknown, not someone else'
# A chain deeper than the walk's eight steps is not placed: unknown (and flagged), never no.
$chain = @{}
for ($k = 0; $k -lt 12; $k++) { $chain[8000 + $k] = @{ Parent = 8001 + $k; Born = 20 - $k * 0.1 } }
$savedProcs = $fake.procs; $fake.procs = $chain
$fake.rows = @(Row '::' 8000); $script:portOrphan = $false
Check ((Test-PortListener 1 1 $fakeState) -eq 'unknown' -and $script:portOrphan) 'an owner more than eight steps below any recorded process is unknown and flagged, not no'
$fake.procs = $savedProcs
# WMI hanging: each lookup carries a timeout, and a failing one is unknown.
$fake.timeouts = @(); $fake.rows = @(Row '::' 5001)
$null = Test-PortListener 1 1 $fakeState
Check ($fake.timeouts.Count -gt 0 -and @($fake.timeouts | Where-Object { $_ -lt 1 -or $_ -gt 10 }).Count -eq 0) 'the owner walk gives each WMI lookup a timeout of 1 to 10 s'
$fake.wmiFails = $true
Check ((Test-PortListener 1 1 $fakeState) -eq 'unknown') 'a WMI lookup that fails or times out is unknown'
$fake.wmiFails = $false
$fake.keeper = 'no'; $fake.run = @()
$fake.rows = @(Row '::' 4001)
Check ((Test-PortListener 1 1 $fakeState) -eq 'no') 'a [::] row owned by a recorded pid that is gone no longer holds it'
$fake.rows = @()
Check ((Test-PortListener 1 1 $fakeState) -eq 'no') 'no rows: nothing listens'
}
Check ($null -eq (Get-Command Get-HeavyRunIds -ErrorAction SilentlyContinue | Where-Object { $_.CommandType -eq 'Function' -and $_.ScriptBlock.ToString() -match 'fake' })) 'the #2740 stubs do not outlive their scope (Complete-EmuTest needs the real ones)'

Complete-EmuTest
