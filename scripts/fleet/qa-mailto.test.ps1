<#
.SYNOPSIS
Tests scripts/fleet/qa/mailto.ps1 (#3070) against a fake adb: the argument checks, the emulator-only guard, the exact
device command for -Length and -Recipients, the exit codes, and the shell quoting. The generated link is checked by
running the command the script sends in a real POSIX sh (bash) with a stand-in `am` that records its arguments:
the link must arrive as one argument of exactly the asked length, or with exactly the asked number of addresses.

.EXAMPLE
scripts/fleet/qa-mailto.test.ps1
Prints one line per check and exits 0, or 1 when any check failed.
#>
$qa = Join-Path $PSScriptRoot 'qa'
$dir = Join-Path ([IO.Path]::GetTempPath()) "qa-mailto-test-$PID"
New-Item -ItemType Directory -Force $dir | Out-Null
$failed = 0
function Check([bool] $ok, [string] $what) {
    if ($ok) { Write-Output "ok   $what" } else { Write-Output "FAIL $what"; $script:failed++ }
}
function CheckRun($Run, [bool] $ok, [string] $what) {
    Check $ok $what
    if (-not $ok) { Write-Output "     exit $($Run.Code)"; Write-Output "     out: $($Run.Out)"; Write-Output "     log: $($Run.Log -join ' | ')" }
}

# The fake adb is a script, so the arguments arrive exactly as mailto.ps1 built them: each call is logged as one
# line, and the device command of every `shell` call is saved whole in cmd-<n>.txt. FAKE_PHONE=1 answers like a
# phone. FAKE_AM_FAIL=1 answers like `am` when no activity takes the intent (exit 0, as adb does). FAKE_AM_EXIT=1
# makes the shell call exit 1. FAKE_OFFLINE=1 makes get-state fail.
Set-Content -LiteralPath (Join-Path $dir 'adb.ps1') -Encoding utf8 -Value @'
$all = $args -join ' '
Add-Content -LiteralPath $env:FAKE_LOG -Value "adb $all"
$rest = @($args | Select-Object -Skip 2)
$j = $rest -join ' '
if ($rest[0] -eq 'get-state') { if ($env:FAKE_OFFLINE) { 'error: device offline'; exit 1 }; 'device'; exit 0 }
if ($j -eq 'shell getprop ro.kernel.qemu') { if ($env:FAKE_PHONE) { '' } else { '1' }; exit 0 }
if ($j -eq 'shell getprop ro.boot.qemu') { ''; exit 0 }
if ($rest[0] -eq 'shell') {
    $n = @(Get-ChildItem -LiteralPath $env:FAKE_DIR -Filter 'cmd-*.txt').Count + 1
    [IO.File]::WriteAllText((Join-Path $env:FAKE_DIR "cmd-$n.txt"), [string]$rest[1], (New-Object Text.UTF8Encoding $false))
    if ($rest.Count -ne 2) { Add-Content -LiteralPath $env:FAKE_LOG -Value "BAD shell arg count $($rest.Count)" }
    if ($env:FAKE_AM_FAIL) { 'Starting: Intent { act=android.intent.action.VIEW pkg=app.mailcrane.debug }'; 'Error: Activity not started, unable to resolve Intent'; exit 0 }
    if ($env:FAKE_AM_EXIT) { 'Error type 3'; exit 1 }
    'Starting: Intent { act=android.intent.action.VIEW pkg=app.mailcrane.debug }'
    exit 0
}
exit 0
'@
$env:QA_ADB = Join-Path $dir 'adb.ps1'

$n = 0
function Run([string[]] $HelperArgs, [hashtable] $EnvVars = @{}) {
    $script:n++
    $work = Join-Path $dir "run$($script:n)"
    New-Item -ItemType Directory -Force $work | Out-Null
    $env:FAKE_DIR = $work
    $env:FAKE_LOG = Join-Path $work 'log.txt'
    Set-Content -LiteralPath $env:FAKE_LOG -Value ''
    foreach ($k in 'FAKE_PHONE', 'FAKE_AM_FAIL', 'FAKE_AM_EXIT', 'FAKE_OFFLINE') { Remove-Item "Env:$k" -ErrorAction SilentlyContinue }
    foreach ($k in $EnvVars.Keys) { Set-Item "Env:$k" $EnvVars[$k] }
    # '--cmd' runs the rest as PowerShell arguments in one process: Windows PowerShell's -File mangles quotes and newlines.
    if ($HelperArgs[0] -eq '--cmd') { $out = & powershell -NoProfile -NonInteractive -ExecutionPolicy Bypass -Command "& '$(Join-Path $qa 'mailto.ps1')' $($HelperArgs[1]); exit `$LASTEXITCODE" 2>&1 }
    else { $out = & powershell -NoProfile -NonInteractive -ExecutionPolicy Bypass -File (Join-Path $qa 'mailto.ps1') @HelperArgs 2>&1 }
    $code = $LASTEXITCODE
    $log = @(Get-Content -LiteralPath $env:FAKE_LOG | Where-Object { $_ })
    $cmds = @(Get-ChildItem -LiteralPath $work -Filter 'cmd-*.txt' | Sort-Object { [int]($_.BaseName -replace '\D') } | ForEach-Object { [IO.File]::ReadAllText($_.FullName) })
    return [pscustomobject]@{ Code = $code; Out = (@($out) -join "`n"); Log = $log; Cmds = $cmds }
}
$S = '127.0.0.1:5557'
$pkg = 'app.mailcrane.debug'
function Get-B64Expr([string] $t) { "[Text.Encoding]::UTF8.GetString([Convert]::FromBase64String('$([Convert]::ToBase64String([Text.Encoding]::UTF8.GetBytes($t)))'))" }
function B64([string] $t) { [Convert]::ToBase64String([Text.Encoding]::UTF8.GetBytes($t)) }

$bash = $null
foreach ($c in 'bash', 'C:\Program Files\Git\bin\bash.exe') {
    $g = Get-Command $c -ErrorAction SilentlyContinue
    if ($g) { $t = & $g.Source -c 'printf %s eA== | base64 -d' 2>$null; if ($t -eq 'x') { $bash = $g.Source; break } }
}
$amOut = Join-Path $dir 'am-args.bin'
function Invoke-DeviceCommand([string] $Cmd, [string] $Prelude = '') {
    Remove-Item -LiteralPath $amOut -ErrorAction SilentlyContinue
    $script = Join-Path $dir 'devcmd.sh'
    $outPath = ($amOut -replace '\\', '/')
    [IO.File]::WriteAllText($script, ("am(){ printf '%s\0' `"`$@`" > '$outPath'; }`n$Prelude`n$Cmd`n"), (New-Object Text.UTF8Encoding $false))
    $script:shOut = @(& $bash ($script -replace '\\', '/') 2>&1) -join "`n"
    $script:shCode = $LASTEXITCODE
    if (-not (Test-Path -LiteralPath $amOut)) { return @() }
    $s = [Text.Encoding]::UTF8.GetString([IO.File]::ReadAllBytes($amOut))
    if ($s.Length -eq 0) { return @() }
    return @($s.Substring(0, $s.Length - 1) -split "`0")
}
# The link am got: the argument after -d, when the rest of the call is exactly VIEW ... -p the debug package.
function Get-Link([string[]] $a) {
    if ($a.Count -eq 7 -and $a[0] -ceq 'start' -and $a[1] -ceq '-a' -and $a[2] -ceq 'android.intent.action.VIEW' -and $a[3] -ceq '-d' -and $a[5] -ceq '-p' -and $a[6] -ceq $pkg) { return $a[4] }
    return $null
}

# ---- the argument checks: refused (exit 2) with no adb call at all
$bad = @(
    @{ A = @('-Serial', $S); W = 'neither -Length nor -Recipients' },
    @{ A = @('-Length', '200', '-Recipients', '5', '-Serial', $S); W = 'both -Length and -Recipients' },
    @{ A = @('-Length', '99', '-Serial', $S); W = '-Length 99 (under 100)' },
    @{ A = @('-Length', '0', '-Serial', $S); W = '-Length 0' },
    @{ A = @('-Length', '-5', '-Serial', $S); W = 'a negative -Length' },
    @{ A = @('-Length', 'abc', '-Serial', $S); W = '-Length abc' },
    @{ A = @('-Length', '1e5', '-Serial', $S); W = '-Length 1e5' },
    @{ A = @('-Length', '065537', '-Serial', $S); W = 'a -Length with a leading zero' },
    @{ A = @('-Length', '120001', '-Serial', $S); W = '-Length 120001 (over the exec argument limit)' },
    @{ A = @('-Length', '9999999', '-Serial', $S); W = 'a seven-digit -Length' },
    @{ A = @('-Recipients', '0', '-Serial', $S); W = '-Recipients 0' },
    @{ A = @('-Recipients', '301', '-Serial', $S); W = '-Recipients 301' },
    @{ A = @('-Recipients', '1.5', '-Serial', $S); W = '-Recipients 1.5' },
    @{ A = @('-Length', '200', '-Stray', '-Serial', $S); W = 'a stray argument' },
    @{ A = @('-Length', '100', '-Subject', ('s' * 100), '-Serial', $S); W = 'a -Length shorter than the fixed part' },
    @{ A = @('-Length', '200', '-Subject', ('s' * 1001), '-Serial', $S); W = 'a -Subject over 1,000 characters' }
)
foreach ($to in 'a b@example.com', 'a&b@example.com', 'a?b@example.com', 'a#b@example.com', 'a;b@example.com', 'a$(id)@example.com', 'a`id`@example.com', "a$([char]0xE9)@example.com", 'noat.example.com', 'a@b@example.com', '@example.com', 'a@', 'a@example.com,b@example.com', 'a%2Cb@example.com', 'a%3Bb@example.com', 'a@exa_mple.com') {
    $bad += @{ A = @('--cmd', "-Length 200 -To ($(Get-B64Expr $to)) -Serial '$S'"); W = "-To '$to'" }
}
$bad += @{ A = @('--cmd', "-Length 200 -To ($(Get-B64Expr "a@example.com`n")) -Serial '$S'"); W = '-To with a trailing newline' }
$bad += @{ A = @('--cmd', "-Recipients 3 -To ($(Get-B64Expr "a@ex`nample.com")) -Serial '$S'"); W = '-To with a newline, with -Recipients' }
foreach ($case in $bad) {
    $r = Run $case.A
    CheckRun $r ($r.Code -eq 2 -and $r.Log.Count -eq 0 -and $r.Out -match 'qa/mailto: refused') "refused with no adb call: $($case.W)"
}

# ---- a phone is refused after the state and qemu checks only; an offline device is refused too
$r = Run @('-Length', '65537', '-Serial', $S) @{ FAKE_PHONE = '1' }
$calls = @($r.Log | Where-Object { $_ -match '^adb ' })
$allowed = @($calls | Where-Object { $_ -match 'get-state$|getprop ro\.(kernel|boot)\.qemu$' })
CheckRun $r ($r.Code -eq 2 -and $r.Out -match 'not an emulator' -and $calls.Count -eq $allowed.Count -and $calls.Count -gt 0 -and $r.Cmds.Count -eq 0) 'a phone is refused before any am call'
$r = Run @('-Recipients', '101', '-Serial', $S) @{ FAKE_PHONE = '1' }
CheckRun $r ($r.Code -eq 2 -and $r.Cmds.Count -eq 0) '-Recipients on a phone is refused before any am call'
$r = Run @('-Length', '200', '-Serial', $S) @{ FAKE_OFFLINE = '1' }
CheckRun $r ($r.Code -eq 2 -and $r.Cmds.Count -eq 0) 'an offline device is refused before any am call'

# ---- the exact device commands, written out by hand
# 'mailto:qa@example.com?body=' is 27 characters: -Length 65537 leaves 65510 a's, made from 131020 bytes of `yes a`.
$r = Run @('-Length', '65537', '-Serial', $S)
$fixed = B64 'mailto:qa@example.com?body='
CheckRun $r ($r.Code -eq 0 -and $r.Cmds.Count -eq 1 -and $r.Cmds[0] -ceq "set -f;IFS=;p=`$(printf %s $fixed|base64 -d;echo x);p=`${p%x};b=`$(yes a|head -c 131020|tr -d '\n');u=`$p`$b;[ `${#u} -eq 65537 ]||{ echo Error: the device built `${#u} characters, not 65537;exit 1;};am start -a android.intent.action.VIEW -d `$u -p $pkg" -and $r.Out -match 'sent a link of 65537 characters') '-Length 65537 sends the fixed generator command and says the length'
Check ($r.Cmds[0].Length -lt 2000 -and $r.Cmds[0] -notmatch 'aaaa') 'the -Length command is short and holds no run of the body'
Check (-not ($r.Log -match 'BAD')) 'the device command is one adb argument'
# The fake adb is a .ps1, so no Windows command line is built: a double quote, which Windows PowerShell passes to
# adb.exe unescaped and so splits the argument, is checked for here instead (#3080 self-review).
Check (-not @($r.Cmds + (Run @('-Recipients', '3', '-To', 'me@example.org', '-Serial', $S)).Cmds | Where-Object { $_.Contains('"') }).Count) 'no device command holds a double quote'
$pkgs = @([regex]::Matches(($r.Log -join ' '), '\b[a-z]+(?:\.[a-z0-9_]+){2,}\b') | ForEach-Object { $_.Value } | Where-Object { $_ -notmatch '^android\.|^ro\.' } | Sort-Object -Unique)
Check ($pkgs.Count -eq 1 -and $pkgs[0] -eq $pkg) "it names only $pkg"
Check (-not (@($r.Log | Where-Object { $_ -match 'input|keyevent|wakeup|power|locksettings|svc|settings|overlay' }).Count)) 'it never unlocks, wakes, touches the screen or changes a setting'

$r = Run @('-Length', '200', '-To', 'me+tag@mail.example.org', '-Subject', 'Hi there', '-Serial', $S)
$fixed = B64 'mailto:me+tag@mail.example.org?subject=Hi%20there&body='
CheckRun $r ($r.Code -eq 0 -and $r.Cmds[0] -ceq "set -f;IFS=;p=`$(printf %s $fixed|base64 -d;echo x);p=`${p%x};b=`$(yes a|head -c 290|tr -d '\n');u=`$p`$b;[ `${#u} -eq 200 ]||{ echo Error: the device built `${#u} characters, not 200;exit 1;};am start -a android.intent.action.VIEW -d `$u -p $pkg") '-To and -Subject go in the base64 fixed part, the body makes up the rest'

$r = Run @('-Recipients', '101', '-Serial', $S)
$p = B64 'mailto:'
CheckRun $r ($r.Code -eq 0 -and $r.Cmds[0] -ceq "set -f;IFS=;p=`$(printf %s $p|base64 -d;echo x);p=`${p%x};q=;r=;i=1;while [ `$i -le 101 ];do r=`$r`${r:+,}qa`$i@example.com;i=`$((i+1));done;u=`$p`$r`$q;[ `${#u} -eq $(('mailto:' + ((1..101 | ForEach-Object { "qa$_@example.com" }) -join ',')).Length) ]||{ echo Error: the device built `${#u} characters, not $(('mailto:' + ((1..101 | ForEach-Object { "qa$_@example.com" }) -join ',')).Length);exit 1;};am start -a android.intent.action.VIEW -d `$u -p $pkg" -and $r.Out -match 'sent a link with 101 recipient') '-Recipients 101 sends the fixed loop command and says the count'

# ---- exit codes
$r = Run @('-Length', '200', '-Serial', $S) @{ FAKE_AM_FAIL = '1' }
CheckRun $r ($r.Code -eq 1 -and $r.Out -match 'unable to resolve') 'exit 1 with am''s output when no activity takes the intent'
$r = Run @('-Length', '200', '-Serial', $S) @{ FAKE_AM_EXIT = '1' }
CheckRun $r ($r.Code -eq 1 -and $r.Out -match 'Error type 3') 'exit 1 when the shell call fails'

# ---- the generated link, run for real
if (-not $bash) { Write-Output 'note: no bash with base64 here, so the real-shell checks are skipped' }
else {
    $null = & $bash -c 'rm -f /tmp/pwned' 2>&1
    foreach ($len in 100, 101, 65536, 65537, 120000) {
        $r = Run @('-Length', "$len", '-Serial', $S)
        $u = Get-Link @(Invoke-DeviceCommand $r.Cmds[0])
        CheckRun $r ($r.Code -eq 0 -and $null -ne $u -and $u.Length -eq $len -and $u.StartsWith('mailto:qa@example.com?body=a') -and $u -cmatch '\Amailto:qa@example\.com\?body=a+\z') "-Length $len arrives as one link of exactly $len characters (got $(if ($u) { $u.Length } else { 'none' }))"
    }
    # The link is exactly 100 characters before the body here (30 + 64 + 6), so the body is empty: b= is fine.
    $r = Run @('-Length', '100', '-Subject', ('s' * 64), '-Serial', $S)
    $u = Get-Link @(Invoke-DeviceCommand $r.Cmds[0])
    CheckRun $r ($r.Code -eq 0 -and $u -ceq ('mailto:qa@example.com?subject=' + ('s' * 64) + '&body=')) 'a -Length that leaves no body sends an empty body= and the exact length'
    $sub = "R$([char]0xE9): it's `"x`" & y; `$(touch /tmp/pwned) ``id`` #? 100% $([char]0xD83D)$([char]0xDE00)`n end"
    $r = Run @('--cmd', "-Length 400 -To 'qa.x_y-z+1@ex-ample.co' -Subject ($(Get-B64Expr $sub)) -Serial '$S'")
    $u = Get-Link @(Invoke-DeviceCommand $r.Cmds[0])
    $q = if ($u) { $u.Substring(0, $u.IndexOf('&body=')) } else { '' }
    $decoded = if ($q) { [Uri]::UnescapeDataString($q.Substring($q.IndexOf('subject=') + 8)) } else { '' }
    CheckRun $r ($r.Code -eq 0 -and $u.Length -eq 400 -and $u.StartsWith('mailto:qa.x_y-z+1@ex-ample.co?subject=') -and $decoded -ceq $sub -and $q -cmatch '\Amailto:[^?]+\?subject=[A-Za-z0-9._~%-]+\z') 'a tricky -Subject arrives percent-encoded (no shell or URI delimiter) and decodes back unchanged'
    $null = & $bash -c 'test -e /tmp/pwned' 2>&1
    Check ($LASTEXITCODE -ne 0) 'no -Subject ran as shell (no /tmp/pwned)'

    foreach ($k in 1, 100, 101, 300) {
        $r = Run @('-Recipients', "$k", '-Serial', $S)
        $u = Get-Link @(Invoke-DeviceCommand $r.Cmds[0])
        $addrs = if ($u) { @($u.Substring(7) -split ',') } else { @() }
        $want = @(1..$k | ForEach-Object { "qa$_@example.com" })
        CheckRun $r ($r.Code -eq 0 -and $addrs.Count -eq $k -and (($addrs -join ',') -ceq ($want -join ','))) "-Recipients $k arrives as a link of exactly $k distinct addresses"
    }
    $r = Run @('-Recipients', '100', '-To', 'me@example.org', '-Subject', 'many', '-Serial', $S)
    $u = Get-Link @(Invoke-DeviceCommand $r.Cmds[0])
    $addrs = if ($u) { @($u.Substring(7, $u.IndexOf('?') - 7) -split ',') } else { @() }
    CheckRun $r ($r.Code -eq 0 -and $addrs.Count -eq 100 -and $addrs[0] -ceq 'me@example.org' -and $addrs[1] -ceq 'qa1@example.com' -and $addrs[99] -ceq 'qa99@example.com' -and $u.EndsWith('?subject=many')) '-Recipients 100 with -To counts -To as the first of the 100 and keeps the subject'
    $r = Run @('-Recipients', '1', '-To', 'me@example.org', '-Serial', $S)
    $u = Get-Link @(Invoke-DeviceCommand $r.Cmds[0])
    CheckRun $r ($r.Code -eq 0 -and $u -ceq 'mailto:me@example.org') '-Recipients 1 with -To sends just that address, with no stray comma'

    # #3080 review: a device whose tools fail builds a short link. It must stop before am, with an Error line.
    foreach ($case in @(
            @{ A = @('-Length', '500', '-Serial', $S); P = 'yes(){ return 127; }'; W = 'no working yes' },
            @{ A = @('-Length', '500', '-Serial', $S); P = 'base64(){ return 1; }'; W = 'a failing base64' },
            @{ A = @('-Recipients', '50', '-To', 'me@example.org', '-Serial', $S); P = 'base64(){ return 1; }'; W = 'a failing base64, with -Recipients' }
        )) {
        $r = Run $case.A
        $a = @(Invoke-DeviceCommand $r.Cmds[0] $case.P)
        Check ($a.Count -eq 0 -and $shCode -eq 1 -and $shOut -match 'Error: the device built \d+ characters, not \d+') "a short link stops before am with an Error line: $($case.W)"
    }
}

Remove-Item -Recurse -Force $dir -ErrorAction SilentlyContinue
Remove-Item Env:QA_ADB, Env:FAKE_DIR, Env:FAKE_LOG -ErrorAction SilentlyContinue
if ($failed) { Write-Output "$failed check(s) failed"; exit 1 }
Write-Output 'all checks passed'
exit 0
