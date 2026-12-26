<#
.SYNOPSIS
Tests scripts/fleet/qa/share.ps1 (#3037, -Links #3070) against a fake adb: the argument checks, the emulator-only guard, the exact
`am start` arguments for a text, a subject, one file and several files, the path guard, -Twice, the exit codes,
and the shell quoting. The quoting is proved by running the command the script sends in a real POSIX sh (bash)
with a stand-in `am` that records its arguments: every tricky text must arrive as one unchanged argument.

.EXAMPLE
scripts/fleet/qa-share.test.ps1
Prints one line per check and exits 0, or 1 when any check failed.
#>
$qa = Join-Path $PSScriptRoot 'qa'
$dir = Join-Path ([IO.Path]::GetTempPath()) "qa-share-test-$PID"
New-Item -ItemType Directory -Force $dir | Out-Null
$failed = 0
function Check([bool] $ok, [string] $what) {
    if ($ok) { Write-Output "ok   $what" } else { Write-Output "FAIL $what"; $script:failed++ }
}
function CheckRun($Run, [bool] $ok, [string] $what) {
    Check $ok $what
    if (-not $ok) { Write-Output "     exit $($Run.Code)"; Write-Output "     out: $($Run.Out)"; Write-Output "     log: $($Run.Log -join ' | ')" }
}

# The fake adb is a script, so the arguments arrive exactly as share.ps1 built them (no cmd.exe in between): each
# call is logged as one line, and the device command of every `shell` call is saved whole in cmd-<n>.txt.
# FAKE_PHONE=1 answers like a phone. FAKE_AM_FAIL=1 answers like `am` when no activity takes the intent (exit 0, as adb does).
# FAKE_AM_EXIT=1 makes the shell call exit 1.
Set-Content -LiteralPath (Join-Path $dir 'adb.ps1') -Encoding utf8 -Value @'
$all = $args -join ' '
Add-Content -LiteralPath $env:FAKE_LOG -Value "adb $all"
$rest = @($args | Select-Object -Skip 2)
$j = $rest -join ' '
if ($rest[0] -eq 'get-state') { 'device'; exit 0 }
if ($j -eq 'shell getprop ro.kernel.qemu') { if ($env:FAKE_PHONE) { '' } else { '1' }; exit 0 }
if ($j -eq 'shell getprop ro.boot.qemu') { ''; exit 0 }
if ($rest[0] -eq 'shell') {
    $n = @(Get-ChildItem -LiteralPath $env:FAKE_DIR -Filter 'cmd-*.txt').Count + 1
    [IO.File]::WriteAllText((Join-Path $env:FAKE_DIR "cmd-$n.txt"), [string]$rest[1], (New-Object Text.UTF8Encoding $false))
    if ($rest.Count -ne 2) { Add-Content -LiteralPath $env:FAKE_LOG -Value "BAD shell arg count $($rest.Count)" }
    if ($env:FAKE_AM_FAIL) { 'Starting: Intent { act=android.intent.action.SEND pkg=app.mailcrane.debug }'; 'Error: Activity not started, unable to resolve Intent'; exit 0 }
    if ($env:FAKE_AM_WARN) { 'Starting: Intent { act=android.intent.action.SEND }'; 'Warning: Activity not started, intent has been delivered to currently running top-most instance.'; exit 0 }
    if ($env:FAKE_AM_EXIT) { 'Error type 3'; exit 1 }
    'Starting: Intent { act=android.intent.action.SEND pkg=app.mailcrane.debug }'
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
    foreach ($k in 'FAKE_PHONE', 'FAKE_AM_FAIL', 'FAKE_AM_EXIT', 'FAKE_AM_WARN') { Remove-Item "Env:$k" -ErrorAction SilentlyContinue }
    foreach ($k in $EnvVars.Keys) { Set-Item "Env:$k" $EnvVars[$k] }
    # '--cmd' runs the rest as PowerShell arguments in one process: -File drops an empty-string argument.
    if ($HelperArgs[0] -eq '--cmd') { $out = & powershell -NoProfile -NonInteractive -ExecutionPolicy Bypass -Command "& '$(Join-Path $qa 'share.ps1')' $($HelperArgs[1]); exit `$LASTEXITCODE" 2>&1 }
    else { $out = & powershell -NoProfile -NonInteractive -ExecutionPolicy Bypass -File (Join-Path $qa 'share.ps1') @HelperArgs 2>&1 }
    $code = $LASTEXITCODE
    $log = @(Get-Content -LiteralPath $env:FAKE_LOG | Where-Object { $_ })
    $cmds = @(Get-ChildItem -LiteralPath $work -Filter 'cmd-*.txt' | Sort-Object { [int]($_.BaseName -replace '\D') } | ForEach-Object { [IO.File]::ReadAllText($_.FullName) })
    return [pscustomobject]@{ Code = $code; Out = (@($out) -join "`n"); Log = $log; Cmds = $cmds }
}
$S = '127.0.0.1:5557'
$pkg = 'app.mailcrane.debug'
# A PowerShell expression that yields the text exactly: Windows PowerShell's own command line mangles quotes and drops empty arguments.
function Get-B64Expr([string] $t) { "[Text.Encoding]::UTF8.GetString([Convert]::FromBase64String('$([Convert]::ToBase64String([Text.Encoding]::UTF8.GetBytes($t)))'))" }
function Amcalls($r) { , @($r.Log | Where-Object { $_ -match ' shell set -f;' }) }

# bash, for running the device command for real; without it the quoting checks are skipped with a notice.
$bash = $null
foreach ($c in 'bash', 'C:\Program Files\Git\bin\bash.exe') {
    $g = Get-Command $c -ErrorAction SilentlyContinue
    if ($g) { $t = & $g.Source -c 'printf %s eA== | base64 -d' 2>$null; if ($t -eq 'x') { $bash = $g.Source; break } }
}
# Runs a device command in bash with `am` replaced by a function that writes its arguments NUL-separated; returns them.
$amOut = Join-Path $dir 'am-args.bin'
function Invoke-DeviceCommand([string] $Cmd) {
    Remove-Item -LiteralPath $amOut -ErrorAction SilentlyContinue
    $script = Join-Path $dir 'devcmd.sh'
    $outPath = ($amOut -replace '\\', '/')
    [IO.File]::WriteAllText($script, ("am(){ printf '%s\0' `"`$@`" > '$outPath'; }`n$Cmd`n"), (New-Object Text.UTF8Encoding $false))
    $null = & $bash ($script -replace '\\', '/') 2>&1
    $bytes = if (Test-Path -LiteralPath $amOut) { [IO.File]::ReadAllBytes($amOut) } else { @() }
    $s = [Text.Encoding]::UTF8.GetString($bytes)
    if ($s.Length -eq 0) { return @() }
    return @($s.Substring(0, $s.Length - 1) -split "`0")
}

# ---- the argument checks: refused (exit 2) with no adb call at all
foreach ($case in @(
        @{ A = @('-Serial', $S); W = 'no -Text and no -File' },
        @{ A = @('-Subject', 'x', '-Serial', $S); W = 'only a -Subject' },
        @{ A = @('-File', '/sdcard/Download/other/a.txt', '-Serial', $S); W = 'a path outside the QA folders' },
        @{ A = @('-File', '/sdcard/Download/qa/../x.txt', '-Serial', $S); W = 'a .. segment' },
        @{ A = @('-File', '/sdcard/Download/qa-share/..', '-Serial', $S); W = 'a bare ..' },
        @{ A = @('-File', '/sdcard/Download/qa/', '-Serial', $S); W = 'the folder itself' },
        @{ A = @('-File', '/sdcard/Download/qa//a.txt', '-Serial', $S); W = 'an empty segment' },
        @{ A = @('-File', '/sdcard/Download/qa2/a.txt', '-Serial', $S); W = 'a folder that only starts like qa' },
        @{ A = @('-File', '/sdcard/Download/QA/a.txt', '-Serial', $S); W = 'another case' },
        @{ A = @('-File', '/data/local/tmp/a.txt', '-Serial', $S); W = 'a path in /data' },
        @{ A = @('-File', 'qa/a.txt', '-Serial', $S); W = 'a relative path' },
        @{ A = @('-File', '/sdcard/Download/qa/ok.txt', '/sdcard/Download/x/b.txt', '-Serial', $S); W = 'one bad path of two' },
        @{ A = @('-File', "/sdcard/Download/qa/a`nb.txt", '-Serial', $S); W = 'a newline in the path' },
        @{ A = @('--cmd', "-Text ('a' * 18001) -Serial '$S'"); W = 'a text over 18,000 bytes' },
        @{ A = @('--cmd', "-Text ('a' * 9000) -Subject ('b' * 9001) -Serial '$S'"); W = 'text and subject over 18,000 bytes together' },
        @{ A = @('--cmd', "-Text ('a' + [char]0 + 'b') -Serial '$S'"); W = 'a NUL in the text' },
        @{ A = @('-Text', 'x', '-Twcie', '-Serial', $S); W = 'a stray argument' },
        @{ A = @('-TextLength', '0', '-Serial', $S); W = '-TextLength 0' },
        @{ A = @('-TextLength', '-5', '-Serial', $S); W = 'a negative -TextLength' },
        @{ A = @('-TextLength', 'abc', '-Serial', $S); W = '-TextLength abc' },
        @{ A = @('-TextLength', '1e5', '-Serial', $S); W = '-TextLength 1e5' },
        @{ A = @('-TextLength', '050000', '-Serial', $S); W = 'a -TextLength with a leading zero' },
        @{ A = @('-TextLength', '5 0', '-Serial', $S); W = 'a -TextLength with a space' },
        @{ A = @('-TextLength', '120001', '-Serial', $S); W = '-TextLength 120001 (over the exec argument limit)' },
        @{ A = @('-TextLength', '9999999', '-Serial', $S); W = 'a seven-digit -TextLength' },
        @{ A = @('-TextLength', '10', '-Text', 'x', '-Serial', $S); W = '-TextLength with -Text' },
        @{ A = @('-TextLength', '10', '-EmptyText', '-Serial', $S); W = '-TextLength with -EmptyText' })) {
    $r = Run $case.A
    CheckRun $r ($r.Code -eq 2 -and $r.Log.Count -eq 0) "refused with no adb call: $($case.W)"
}

# ---- a phone is refused after the state and qemu checks only
$r = Run @('-Text', 'hi', '-Serial', $S) @{ FAKE_PHONE = '1' }
$calls = @($r.Log | Where-Object { $_ -match '^adb ' })
$allowed = @($calls | Where-Object { $_ -match 'get-state$|getprop ro\.(kernel|boot)\.qemu$' })
CheckRun $r ($r.Code -eq 2 -and $r.Out -match 'not an emulator' -and $calls.Count -eq $allowed.Count -and $r.Cmds.Count -eq 0) 'a phone is refused before any am call'

# ---- a plain text
$r = Run @('-Text', 'hello world', '-Serial', $S)
$cmd = if ($r.Cmds.Count -eq 1) { $r.Cmds[0] } else { '' }
CheckRun $r ($r.Code -eq 0 -and $r.Cmds.Count -eq 1 -and (Amcalls $r).Count -eq 1 -and (Amcalls $r)[0].StartsWith("adb -s $S shell ") -and $r.Out -match 'sent 1 share') 'a text is one adb shell call on the serial, exit 0'
Check ($cmd -match '^set -f;IFS=;t=\$\(printf %s [A-Za-z0-9+/=]+\|base64 -d;echo x\);t=\$\{t%x\};am start -a android\.intent\.action\.SEND -t text/plain --es android\.intent\.extra\.TEXT \$t -p app\.mailcrane\.debug$') 'the text command has the fixed shape: SEND, text/plain, EXTRA_TEXT, -p the debug package'
Check ($cmd -notmatch 'hello') 'the text itself is not in the command line (it travels as base64)'
Check (-not ($r.Log -match 'BAD')) 'the device command is one adb argument'
Check (-not (@($r.Log | Where-Object { $_ -match 'input|keyevent|wakeup|power|locksettings|svc' }).Count)) 'it never unlocks, wakes or touches the screen'
$pkgs = @([regex]::Matches(($r.Log -join ' '), '\b[a-z]+(?:\.[a-z0-9_]+){2,}\b') | ForEach-Object { $_.Value } | Where-Object { $_ -notmatch '^android\.|^ro\.' } | Sort-Object -Unique)
Check ($pkgs.Count -eq 1 -and $pkgs[0] -eq $pkg) "it names only $pkg"

# ---- a subject
$r = Run @('-Text', 'body', '-Subject', 'Re: it''s "a" subject', '-Serial', $S)
$cmd = if ($r.Cmds.Count -eq 1) { $r.Cmds[0] } else { '' }
CheckRun $r ($r.Code -eq 0 -and $cmd -match '--es android\.intent\.extra\.TEXT \$t --es android\.intent\.extra\.SUBJECT \$s -p app\.mailcrane\.debug$') '-Subject adds EXTRA_SUBJECT'

# ---- files
$f1 = '/sdcard/Download/qa-share/qa-share-001.txt'
$r = Run @('-File', $f1, '-Serial', $S)
$cmd = if ($r.Cmds.Count -eq 1) { $r.Cmds[0] } else { '' }
CheckRun $r ($r.Code -eq 0 -and $cmd -ceq "set -f;IFS=;am start -a android.intent.action.SEND -t text/plain --eu android.intent.extra.STREAM file:///sdcard/Download/qa-share/qa-share-001.txt -p $pkg") 'one file is SEND with --eu STREAM and a file URI'
$f2 = '/sdcard/Download/qa/b.jpg'
$f3 = '/sdcard/Download/qa/c.pdf'
$r = Run @('-File', $f1, $f2, $f3, '-Serial', $S)
$cmd = if ($r.Cmds.Count -eq 1) { $r.Cmds[0] } else { '' }
CheckRun $r ($r.Code -eq 0 -and $cmd -ceq "set -f;IFS=;am start -a android.intent.action.SEND_MULTIPLE -t */* --esal android.intent.extra.STREAM file:///sdcard/Download/qa-share/qa-share-001.txt,file:///sdcard/Download/qa/b.jpg,file:///sdcard/Download/qa/c.pdf -p $pkg") 'three files are SEND_MULTIPLE with --esal STREAM, mixed types as */*'
$r = Run @('-File', $f2, '/sdcard/Download/qa/d.jpeg', '-Serial', $S)
Check ($r.Cmds.Count -eq 1 -and $r.Cmds[0] -match 'SEND_MULTIPLE -t image/jpeg --esal') 'files of one type send that type'
$sp = '/sdcard/Download/qa/my file (1) & $x;`id`.txt'
$r = Run @('-File', $sp, '-Serial', $S)
$cmd = if ($r.Cmds.Count -eq 1) { $r.Cmds[0] } else { '' }
CheckRun $r ($r.Code -eq 0 -and $cmd -ceq "set -f;IFS=;am start -a android.intent.action.SEND -t text/plain --eu android.intent.extra.STREAM file:///sdcard/Download/qa/my%20file%20%281%29%20%26%20%24x%3B%60id%60.txt -p $pkg") 'a path with spaces and shell characters is percent-encoded into the URI'
$r = Run @('-File', "/sdcard/Download/qa/a,b/\u.txt", '-Serial', $S)
CheckRun $r ($r.Code -eq 0 -and $r.Cmds[0] -match 'qa/a%2Cb/%5Cu\.txt ') 'a comma (the list separator) and a backslash in a path are encoded'
$r2 = Run @('-File', "/sdcard/Download/qa/$([char]0x0627)$([char]0xD83D)$([char]0xDE00).txt", '-Serial', $S)
CheckRun $r2 ($r2.Code -eq 0 -and $r2.Cmds[0] -match 'qa/%D8%A7%F0%9F%98%80\.txt ') 'a non-ASCII path is percent-encoded as UTF-8'
$r = Run @('-File', $f1, '-Text', 'cap', '-Serial', $S)
Check ($r.Cmds.Count -eq 1 -and $r.Cmds[0] -match 'SEND -t text/plain --es android\.intent\.extra\.TEXT \$t --eu android\.intent\.extra\.STREAM file://') '-Text with -File sends both extras'

# ---- -Twice, locked-device behaviour, failures
$sw = [Diagnostics.Stopwatch]::StartNew()
$r = Run @('-Text', 'twice', '-Twice', '-Serial', $S)
$sw.Stop()
CheckRun $r ($r.Code -eq 0 -and $r.Cmds.Count -eq 2 -and $r.Cmds[0] -ceq $r.Cmds[1] -and $r.Out -match 'sent 2 share') '-Twice sends the same command two times'
Check ($sw.Elapsed.TotalSeconds -ge 1) '-Twice waits about a second between the sends'
$r = Run @('-Text', 'x', '-Serial', $S) @{ FAKE_AM_FAIL = '1' }
CheckRun $r ($r.Code -eq 1 -and $r.Out -match 'unable to resolve' -and $r.Out -notmatch 'QA sharer') 'exit 1 with am''s output when no activity takes the intent (no sharer hint for a text share)'
$r = Run @('-Text', 'x', '-Twice', '-Serial', $S) @{ FAKE_AM_FAIL = '1' }
Check ($r.Code -eq 1 -and $r.Cmds.Count -eq 1) 'a failed first send stops -Twice'
$r = Run @('-Text', 'x', '-Serial', $S) @{ FAKE_AM_EXIT = '1' }
CheckRun $r ($r.Code -eq 1 -and $r.Out -match 'Error type 3') 'exit 1 when the shell call fails'
$r = Run @('-Text', 'x', '-Twice', '-Serial', $S) @{ FAKE_AM_WARN = '1' }
CheckRun $r ($r.Code -eq 0 -and $r.Cmds.Count -eq 2) 'am''s "intent has been delivered to the running instance" warning is a success'
$r = Run @('--cmd', "-Text ('a' * 18000) -Serial '$S'")
CheckRun $r ($r.Code -eq 0 -and $r.Cmds.Count -eq 1 -and $r.Cmds[0].Length -lt 30000) 'a text at the 18,000-byte cap is sent in a command under 30,000 characters'

# ---- -Links: the QA sharer, a separate debug-only app (#3070)
$relay = 'am start -n app.mailcrane.qasharer/app.mailcrane.qasharer.SendActivity'
foreach ($case in @(
        @{ A = @('-Links', '0'); W = '-Links 0' },
        @{ A = @('-Links', '201'); W = '-Links over 200' },
        @{ A = @('-Links', '-5'); W = 'a negative -Links' },
        @{ A = @('-Links', '1e3'); W = 'an exponent' },
        @{ A = @('-Links', '060'); W = 'a leading zero' },
        @{ A = @('-Links', '6 0'); W = 'a space' },
        @{ A = @('-Links', '60;id'); W = 'a shell character' },
        @{ A = @('-Links', '99999999999'); W = 'past an Int' },
        @{ A = @('-Links', '3', '-LongLinks', '4'); W = '-LongLinks over -Links' },
        @{ A = @('-Links', '100', '-LongLinks', '21'); W = '-LongLinks over 20' },
        @{ A = @('-Links', '3', '-NullLinks', '21'); W = '-NullLinks over 20' },
        @{ A = @('-Links', '3', '-Bytes', '40000001'); W = '-Bytes over 40,000,000' },
        @{ A = @('-Links', '3', '-StallMs', '180001'); W = '-StallMs over 180000' },
        @{ A = @('-Links', '3', '-StallMs', '-1'); W = 'a negative -StallMs' },
        @{ A = @('-Links', '3', '-Text', 'x'); W = '-Links with -Text' },
        @{ A = @('-Links', '3', '-EmptyText'); W = '-Links with -EmptyText' },
        @{ A = @('-Links', '3', '-TextLength', '10'); W = '-Links with -TextLength' },
        @{ A = @('-Links', '3', '-Subject', 'x'); W = '-Links with -Subject' },
        @{ A = @('-Links', '3', '-File', $f1); W = '-Links with -File' },
        @{ A = @('-Links', '3', 'stray'); W = '-Links with a stray argument' },
        @{ A = @('-LongLinks', '1', '-Text', 'x'); W = '-LongLinks without -Links' },
        @{ A = @('-NoGrant', '-Text', 'x'); W = '-NoGrant without -Links' },
        @{ A = @('-StallMs', '100', '-File', $f1); W = '-StallMs without -Links' })) {
    $r = Run ($case.A + @('-Serial', $S))
    CheckRun $r ($r.Code -eq 2 -and $r.Log.Count -eq 0) "refused with no adb call: $($case.W)"
}
$r = Run @('-Links', '60', '-Serial', $S)
CheckRun $r ($r.Code -eq 0 -and $r.Cmds.Count -eq 1 -and $r.Cmds[0] -ceq "$relay --ei count 60" -and $r.Out -match 'started the QA sharer 1 time\(s\) for 60 link') '-Links 60 starts the sharer with only the count'
$r = Run @('-Links', '200', '-LongLinks', '20', '-NullLinks', '20', '-Bytes', '40000000', '-StallMs', '180000', '-NoGrant', '-Serial', $S)
CheckRun $r ($r.Code -eq 0 -and $r.Cmds.Count -eq 1 -and $r.Cmds[0] -ceq "$relay --ei count 200 --ei long 20 --ei nulls 20 --ei bytes 40000000 --ei stall_ms 180000 --ez grant false") 'every sharer option at its upper bound is passed as an Int (grant as a Boolean)'
$r = Run @('-Links', '1', '-LongLinks', '0', '-NullLinks', '0', '-Bytes', '0', '-StallMs', '0', '-Serial', $S)
CheckRun $r ($r.Code -eq 0 -and $r.Cmds[0] -ceq "$relay --ei count 1 --ei long 0 --ei nulls 0 --ei bytes 0 --ei stall_ms 0") 'the lower bounds are accepted'
$r = Run @('-Links', '3', '-LongLinks', '3', '-Serial', $S)
CheckRun $r ($r.Code -eq 0 -and $r.Cmds[0] -ceq "$relay --ei count 3 --ei long 3") '-LongLinks may equal -Links'
Check ($r.Cmds[0] -cmatch '\A[A-Za-z0-9 ./_-]+\z') 'the sharer command holds only letters, digits, spaces and . / _ -'
$r = Run @('-Links', '2', '-Twice', '-Serial', $S)
CheckRun $r ($r.Code -eq 0 -and $r.Cmds.Count -eq 2 -and $r.Cmds[0] -ceq $r.Cmds[1] -and $r.Out -match '2 time') '-Links with -Twice starts the sharer two times'
$r = Run @('-Links', '2', '-Serial', $S) @{ FAKE_PHONE = '1' }
CheckRun $r ($r.Code -eq 2 -and $r.Cmds.Count -eq 0) '-Links on a phone is refused before any am call'
$r = Run @('-Links', '2', '-Serial', $S) @{ FAKE_AM_FAIL = '1' }
CheckRun $r ($r.Code -eq 1 -and $r.Out -match 'QA sharer \(app\.mailcrane\.qasharer\) installed\? .*android-qa-sharer-apk') 'a sharer am start that fails (not installed) exits 1 and says how to install it'

# ---- -TextLength (#3070): the text is made on the device, so the command stays short and holds only the digits
foreach ($len in '1', '50001', '120000') {
    $r = Run @('-TextLength', $len, '-Subject', 'long', '-Serial', $S)
    $cmd = if ($r.Cmds.Count -eq 1) { $r.Cmds[0] } else { '' }
    CheckRun $r ($r.Code -eq 0 -and $cmd -ceq ("set -f;IFS=;t=`$(yes 'qa-long-line 0123456789'|head -c $len;echo x);t=`${t%x};s=`$(printf %s bG9uZw==|base64 -d;echo x);s=`${s%x};am start -a android.intent.action.SEND -t text/plain --es android.intent.extra.TEXT `$t --es android.intent.extra.SUBJECT `$s -p $pkg") -and $r.Out -match "sent 1 share\(s\) with a generated text of $len characters") "-TextLength $len sends the fixed generator command and says the length"
    Check ($cmd.Length -lt 2000 -and $cmd -notmatch '0123456789qa-long-line') "-TextLength ${len}: the command is under 2,000 characters and holds no run of the generated text"
}
$r = Run @('-TextLength', '30', '-File', '/sdcard/Download/qa/a.txt', '-Twice', '-Serial', $S)
CheckRun $r ($r.Code -eq 0 -and $r.Cmds.Count -eq 2 -and $r.Cmds[0] -match 'head -c 30;echo x\);t=\$\{t%x\};am start -a android\.intent\.action\.SEND -t text/plain --es android\.intent\.extra\.TEXT \$t --eu android\.intent\.extra\.STREAM file:///sdcard/Download/qa/a\.txt') '-TextLength works with -File and -Twice'
$r = Run @('-TextLength', '10', '-Serial', $S) @{ FAKE_PHONE = '1' }
CheckRun $r ($r.Code -eq 2 -and $r.Cmds.Count -eq 0) '-TextLength on a phone is refused before any am call'

# ---- the quoting, run for real
$nl = "`n"
$tricky = [ordered]@{
    'plain'              = 'hello world'
    'single quote'       = "it's"
    'double quote'       = 'say "hi"'
    'both quotes'        = "a'b`"c'd"
    'ampersand'          = 'a & b && c'
    'semicolon'          = 'a; touch /tmp/pwned; b'
    'dollar'             = 'cost $5 ${HOME} $HOME $?'
    'command subst'      = 'x $(touch /tmp/pwned) y'
    'backtick'           = 'x `touch /tmp/pwned` y'
    'backslashes'        = 'a\b\\c\' + 'n\x41'
    'pipes and redirect' = 'a | b > c < d >> e'
    'glob'               = '* ? [a-z] ~ /sdcard/*'
    'newlines'           = "line1${nl}line2${nl}${nl}line4"
    'trailing newline'   = "end${nl}${nl}"
    'leading dash'       = '-p evil.package'
    'percent and bang'   = '100% !x %PATH% %1'
    'arabic'             = "$([char]0x0645)$([char]0x0631)$([char]0x062D)$([char]0x0628)$([char]0x0627) $([char]0x0627)$([char]0x0644)$([char]0x0639)$([char]0x0627)$([char]0x0644)$([char]0x0645)"
    'emoji'              = "mail $([char]0xD83D)$([char]0xDCE7) ok $([char]0xD83D)$([char]0xDE00)"
    'long'               = ('0123456789abcdef"''$;&' * 500).Substring(0, 10000)
}
if (-not $bash) { Write-Output 'note: no bash with base64 here, so the real-shell quoting checks are skipped' }
else {
    $pwn = '/tmp/pwned'
    $null = & $bash -c 'rm -f /tmp/pwned' 2>&1
    foreach ($k in $tricky.Keys) {
        $text = $tricky[$k]
        $r = Run @('--cmd', "-Text ($(Get-B64Expr $text)) -Subject ($(Get-B64Expr $(if ($text.Length -gt 1000) { 'S long' } else { "S $text" }))) -Serial '$S'")
        $got = if ($r.Cmds.Count -eq 1) { Invoke-DeviceCommand $r.Cmds[0] } else { @() }
        $args2 = @($got | ForEach-Object { $_ })
        $i = [array]::IndexOf($args2, 'android.intent.extra.TEXT')
        $isub = [array]::IndexOf($args2, 'android.intent.extra.SUBJECT')
        CheckRun $r ($r.Code -eq 0 -and $i -ge 0 -and $args2[$i + 1] -ceq $text -and $isub -ge 0 -and $args2[$isub + 1] -ceq $(if ($text.Length -gt 1000) { 'S long' } else { "S $text" }) -and $args2[-1] -ceq $pkg -and $args2.Count -eq 13) "tricky text arrives as one unchanged argument: $k"
    }
    # -File drops an empty-string argument, so these run in one process (--cmd) and -EmptyText covers the command line.
    $r = Run @('--cmd', "-Text '' -Serial '$S'")
    $a = @(Invoke-DeviceCommand $r.Cmds[0])
    CheckRun $r ($r.Code -eq 0 -and $a.Count -eq 10 -and $a[7] -ceq '' -and $a[-1] -ceq $pkg) "-Text '' (in one process) arrives as one empty argument"
    $r = Run @('-EmptyText', '-Serial', $S)
    $a = @(Invoke-DeviceCommand $r.Cmds[0])
    CheckRun $r ($r.Code -eq 0 -and $a.Count -eq 10 -and $a[7] -ceq '' -and $a[-1] -ceq $pkg) '-EmptyText arrives as one empty argument'
    $r = Run @('-EmptyText', '-Text', 'x', '-Serial', $S)
    CheckRun $r ($r.Code -eq 2 -and $r.Log.Count -eq 0) '-EmptyText with -Text is refused'
    $r = Run @('--cmd', "-Text 'x' -Subject '' -Serial '$S'")
    $a = @(Invoke-DeviceCommand $r.Cmds[0])
    $i = [array]::IndexOf($a, 'android.intent.extra.SUBJECT')
    CheckRun $r ($r.Code -eq 0 -and $i -ge 0 -and $a[$i + 1] -ceq '' -and $a[-1] -ceq $pkg) 'an empty subject arrives as one empty argument'
    $r = Run @('-File', $sp, '/sdcard/Download/qa/z.txt', '-Serial', $S)
    $args2 = @(Invoke-DeviceCommand $r.Cmds[0])
    $i = [array]::IndexOf($args2, 'android.intent.extra.STREAM')
    CheckRun $r ($r.Code -eq 0 -and $i -ge 0 -and $args2[$i + 1] -ceq 'file:///sdcard/Download/qa/my%20file%20%281%29%20%26%20%24x%3B%60id%60.txt,file:///sdcard/Download/qa/z.txt' -and $args2[-1] -ceq $pkg) 'file paths with shell characters arrive as one URI-list argument'
    # -TextLength: the generated text has exactly n characters, also when the cut falls on a line's newline (24 = one whole line).
    foreach ($len in 1, 23, 24, 48, 50000, 50001, 120000) {
        $r = Run @('-TextLength', "$len", '-Serial', $S)
        $a = @(Invoke-DeviceCommand $r.Cmds[0])
        $i = [array]::IndexOf($a, 'android.intent.extra.TEXT')
        $t = if ($i -ge 0) { $a[$i + 1] } else { '' }
        CheckRun $r ($r.Code -eq 0 -and $t.Length -eq $len -and $t.StartsWith('qa-long-line 0123456789') -eq ($len -ge 23) -and $a[-1] -ceq $pkg) "-TextLength $len arrives as one argument of exactly $len characters (got $($t.Length))"
    }
    $null = & $bash -c 'test -e /tmp/pwned' 2>&1
    Check ($LASTEXITCODE -ne 0) 'no injected command ran (nothing wrote /tmp/pwned, checked inside bash)'
}

# ---- the help names the QA folder and the helpers it works with
$srcText = Get-Content -Raw -LiteralPath (Join-Path $qa 'share.ps1')
Check ($srcText -match 'push-files\.ps1' -and $srcText -match 'lock\.ps1') 'the help names push-files.ps1 and lock.ps1'

Remove-Item -LiteralPath $dir -Recurse -Force -ErrorAction SilentlyContinue
if ($failed -gt 0) { Write-Output "$failed check(s) failed"; exit 1 }
Write-Output 'ok'
exit 0
