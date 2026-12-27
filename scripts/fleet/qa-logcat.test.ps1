<#
.SYNOPSIS
Tests scripts/fleet/qa/logcat.ps1 (#2982) against a fake adb: the argument checks, the emulator-only guard, the app
not running, pid mode versus -Tag mode, the time window, the redaction, the line cap and -ThreadDump (the kill goes
to the debug app's pid only, and the section is cut out of logcat).

.EXAMPLE
scripts/fleet/qa-logcat.test.ps1
Prints one line per check and exits 0, or 1 when any check failed.
#>
$script = Join-Path $PSScriptRoot 'qa\logcat.ps1'
$dir = Join-Path ([IO.Path]::GetTempPath()) "qa-logcat-test-$PID"
New-Item -ItemType Directory -Force $dir | Out-Null
$failed = 0
function Check([bool] $ok, [string] $what) {
    if ($ok) { Write-Output "ok   $what" } else { Write-Output "FAIL $what"; $script:failed++ }
}
function CheckRun($Run, [bool] $ok, [string] $what) {
    Check $ok $what
    if (-not $ok) { Write-Output "     exit $($Run.Code)"; Write-Output "     out: $($Run.Out)"; Write-Output "     log: $($Run.Log -join ' | ')" }
}

# Fake adb. FAKE_LOGCAT is a file with the text `logcat -d` prints; FAKE_NOW the device date; FAKE_PID what pidof
# prints (empty: the app is not running); FAKE_PHONE=1 answers like a phone; FAKE_DUMP is a file whose text is
# FAKE_KILL_FAIL_RUNAS=1 fails the run-as kill (with run-as's own stderr text, which only -KeepErr sees). The date
# is answered only for one quoted argument, as a device's shell needs it (the unquoted form fails like `date`
# trying to set a time). /data/anr: FAKE_ANR_MODE (direct, runas, su; none by default) says who may read it;
# FAKE_ANR is the file text of trace_00 once a kill -3 has been seen, FAKE_ANR_OLD the text of anr_old always.
Set-Content -LiteralPath (Join-Path $dir 'adb.ps1') -Encoding utf8 -Value @'
$all = $args -join ' '
Add-Content -LiteralPath $env:FAKE_LOG -Value "adb $all"
$rest = @($args | Select-Object -Skip 2)
$j = $rest -join ' '
if ($rest[0] -eq 'get-state') { 'device' }
elseif ($j -eq 'shell getprop ro.kernel.qemu') { if ($env:FAKE_PHONE) { '' } else { '1' } }
elseif ($j -eq 'shell getprop ro.boot.qemu') { '' }
elseif ($j -eq 'shell pidof app.mailcrane.debug') { if ($env:FAKE_PID) { $env:FAKE_PID } else { exit 1 } }
elseif ($rest[0] -eq 'shell' -and $rest[1] -like 'date*') { if ($rest[1] -eq "date '+%Y %m-%d %H:%M:%S'" -and $rest.Count -eq 2 -and $env:FAKE_NOW) { $env:FAKE_NOW } else { [Console]::Error.WriteLine('date: bad date'); exit 1 } }
elseif ($rest[0] -eq 'shell' -and ($j -match ' /data/anr')) {
    $mode = if ($rest[1] -eq 'run-as') { 'runas' } elseif ($rest[1] -eq 'su') { 'su' } else { 'direct' }
    if ($env:FAKE_ANR_MODE -ne $mode) { [Console]::Error.WriteLine('Permission denied'); exit 1 }
    if ($rest[-3] -eq 'ls') {
        if ($env:FAKE_ANR -and (Test-Path $env:FAKE_KILLED)) { 'trace_00' }
        if ($env:FAKE_ANR_OLD) { 'anr_old' }
    }
    elseif ($rest[-2] -eq 'cat') {
        if ($rest[-1] -eq '/data/anr/trace_00' -and $env:FAKE_ANR -and (Test-Path $env:FAKE_KILLED)) { Get-Content -LiteralPath $env:FAKE_ANR }
        elseif ($rest[-1] -eq '/data/anr/anr_old' -and $env:FAKE_ANR_OLD) { Get-Content -LiteralPath $env:FAKE_ANR_OLD }
        else { exit 1 }
    }
}
elseif ($rest[0] -eq 'shell' -and $rest[1] -eq 'run-as' -and $rest[3] -eq 'kill') { if ($env:FAKE_KILL_FAIL_RUNAS) { if ($env:FAKE_KILL_FAIL_RUNAS -eq '1') { [Console]::Error.WriteLine('run-as: package not debuggable') } else { [Console]::Error.WriteLine($env:FAKE_KILL_FAIL_RUNAS) }; exit 1 } else { Add-Content -LiteralPath $env:FAKE_KILLED -Value 'x' } }
elseif ($rest[0] -eq 'shell' -and $rest[1] -eq 'kill') { Add-Content -LiteralPath $env:FAKE_KILLED -Value 'x' }
elseif ($rest[0] -eq 'logcat') {
    if ($env:FAKE_LOGCAT_FAIL) { [Console]::Error.WriteLine('logcat: Unable to open log device'); exit 1 }
    Get-Content -LiteralPath $env:FAKE_LOGCAT
}
'@
Set-Content -LiteralPath (Join-Path $dir 'adb.cmd') -Encoding ascii -Value @"
@echo off
powershell -NoProfile -NonInteractive -ExecutionPolicy Bypass -File "%~dp0adb.ps1" %*
exit /b %ERRORLEVEL%
"@
$env:QA_ADB = Join-Path $dir 'adb.cmd'

$logcatText = @(
    '12-24 21:50:00.100  4242  4242 I OldTag  : too old, two hours and ten minutes before now',
    '12-31 23:59:30.100  4242  4242 I NewYear : a line of last December',
    '12-24 23:30:00.100  4242  4242 I MailSync: inbox synced',
    '12-24 23:45:10.200  4242  4300 D ImapClient: A1 LOGIN alice@example.org hunter2secret',
    '12-24 23:50:10.300  4242  4300 D Http    : Authorization: Bearer abc123.def456.ghi789',
    '12-24 23:55:10.400  4242  4300 D Account : password=correct-horse and user=alice',
    '12-24 23:56:10.500  4242  4300 D Auth    : {"access_token":"ya29.a0AfH6SMBx"}',
    '12-24 23:57:10.600  4242  4300 D Jwt     : eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.dozjgNryP4J3jVmNHl0w5N',
    '12-24 23:58:10.700  4242  4300 D Blob    : key 0123456789abcdef0123456789abcdef0123456789abcdef end',
    '12-24 23:59:11.000  4242  4300 D Camel   : refreshToken=1//0gAbCdEf and mailPassword=pw-camel',
    "12-24 23:59:11.100  4242  4300 D Quote   : password='sq secret' body={\`"password\`":\`"jsonsecret\`"}",
    '12-24 23:59:11.200  4242  4300 D Http    : Cookie: SID=cookiesecret; other=1',
    '12-24 23:59:11.300  4242  4300 D Url     : imaps://alice:urlsecret@mail.example.org/INBOX?code=oauthcode1',
    '12-24 23:59:11.400  4242  4300 D Digest  : Proxy-Authorization: Digest username="bob", response="deadbeef"',
    '12-24 23:59:11.500  4242  4300 D Imap    : A2 LOGIN bob "pass word"',
    '12-24 23:59:11.600  4242  4300 D Quoted  : password="my pass phrase" and secret="ab\"cd" tail',
    '12-24 23:59:11.700  4242  4300 D Escaped : {\"password\":\"esc aped\",\"user\":\"x\"}',
    '12-24 23:59:11.710  4242  4300 D Cut     : password="cutoffsecret and more',
    '12-24 23:59:11.720  4242  4300 D Suffix  : password2=digitsecret secret-key=hyphensecret',
    '12-24 23:59:11.730  4242  4300 D Screen  : login screen shown for account 3',
    '12-24 23:59:11.800  4242  4300 D Letters : blob abcdefghijklmnopqrstuvwxyzabcdefghijkl end',
    "12-24 23:59:11.900  4242  4300 D Utf8    : caf$([char]0xE9) stays",
    '02-28 23:30:00.100  4242  4242 I LeapEdge: a line of 28 February, 40 minutes before midnight',
    '12-24 23:59:10.800  4242  4300 D Plain   : nothing secret here at all'
)
Set-Content -LiteralPath (Join-Path $dir 'logcat.txt') -Value $logcatText -Encoding utf8
# A trace file as tombstoned writes it: other processes' sections too, the one of the app's pid between them.
function Dump([string] $At, [string] $ThreadName) {
    @(
        ('----- pid 999 at ' + $At + ' -----'), '"main" prio=5 tid=1 Native', '----- end 999 -----',
        ('----- pid 4242 at ' + $At + ' -----'), 'Cmd line: app.mailcrane.debug', ('"' + $ThreadName + '" prio=5 tid=1 Sleeping'),
        '  at java.lang.Thread.sleep(Native Method)', '  token=supersecretvalue', '----- end 4242 -----', 'after the dump'
    )
}
Set-Content -LiteralPath (Join-Path $dir 'dump.txt') -Value (Dump '2026-12-25 00:00:05.100' 'main') -Encoding utf8
Set-Content -LiteralPath (Join-Path $dir 'olddump.txt') -Value (Dump '2026-12-24 23:59:20.100' 'olddump') -Encoding utf8

$n = 0
function Run([string[]] $HelperArgs, [hashtable] $EnvVars = @{}) {
    $script:n++
    $work = Join-Path $dir "run$($script:n)"
    New-Item -ItemType Directory -Force $work | Out-Null
    $env:FAKE_LOG = Join-Path $work 'log.txt'
    $env:FAKE_KILLED = Join-Path $work 'killed.txt'
    $env:FAKE_LOGCAT = Join-Path $dir 'logcat.txt'
    $env:FAKE_PID = '4242'
    $env:FAKE_NOW = '2026 12-25 00:00:00'
    Set-Content -LiteralPath $env:FAKE_LOG -Value ''
    foreach ($k in 'FAKE_PHONE', 'FAKE_ANR', 'FAKE_ANR_OLD', 'FAKE_ANR_MODE', 'FAKE_LOGCAT_FAIL', 'FAKE_KILL_FAIL_RUNAS') { Remove-Item "Env:$k" -ErrorAction SilentlyContinue }
    foreach ($k in $EnvVars.Keys) { if ($null -eq $EnvVars[$k]) { Remove-Item "Env:$k" -ErrorAction SilentlyContinue } else { Set-Item "Env:$k" $EnvVars[$k] } }
    $out = Join-Path $work 'out'
    $o = & powershell -NoProfile -NonInteractive -ExecutionPolicy Bypass -File $script @HelperArgs -OutDir $out 2>&1
    $code = $LASTEXITCODE
    $log = @(Get-Content -LiteralPath $env:FAKE_LOG | Where-Object { $_ })
    $files = @(Get-ChildItem -LiteralPath $out -ErrorAction SilentlyContinue | Sort-Object Name)
    return [pscustomobject]@{ Code = $code; Out = (@($o) -join "`n"); Log = $log; Files = $files; Killed = (Test-Path $env:FAKE_KILLED) }
}
function Text($f) { [IO.File]::ReadAllText($f.FullName) }
$S = '127.0.0.1:5557'
try {
    # ---- argument checks: refused (exit 2) before any adb call
    foreach ($case in @(
            @{ A = @('-Minutes', '0'); W = '-Minutes 0' },
            @{ A = @('-Minutes', '721'); W = '-Minutes over the cap' },
            @{ A = @('-Tag', 'a b'); W = 'a -Tag with a space' },
            @{ A = @('-Tag', 'x;rm'); W = 'a -Tag with a shell character' },
            @{ A = @('-Tag', '-v'); W = 'a -Tag that starts with a dash' },
            @{ A = @('-Tag', ('a' * 24)); W = 'a -Tag over 23 characters' },
            @{ A = @('-Tag', 'Good,bad tag'); W = 'one bad tag in a list' })) {
        $r = Run (@($case.A) + @('-Serial', $S))
        CheckRun $r ($r.Code -eq 2 -and $r.Out -match 'refused' -and $r.Log.Count -eq 0) "refused before any adb call: $($case.W)"
    }

    # ---- a phone is refused
    $r = Run @('-Serial', $S) @{ FAKE_PHONE = '1' }
    CheckRun $r ($r.Code -eq 2 -and $r.Out -match 'refused' -and $r.Files.Count -eq 0 -and -not ($r.Log -match 'logcat')) 'a phone is refused and nothing is read'

    # ---- the app is not running
    $r = Run @('-Serial', $S) @{ FAKE_PID = $null }
    CheckRun $r ($r.Code -eq 1 -and $r.Out -match 'not running' -and $r.Files.Count -eq 0) 'the app not running is exit 1, no file'
    $r = Run @('-ThreadDump', '-Serial', $S) @{ FAKE_PID = $null }
    CheckRun $r ($r.Code -eq 1 -and -not $r.Killed) '-ThreadDump with the app not running signals nothing'
    $r = Run @('-Serial', $S) @{ FAKE_PID = '4242; reboot' }
    CheckRun $r ($r.Code -eq 1 -and $r.Out -match 'not running') 'a pid that is not digits is not used'

    # ---- pid mode, default window (120 minutes), redaction
    $r = Run @('-Serial', $S)
    $f = @($r.Files)[0]
    CheckRun $r ($r.Code -eq 0 -and $r.Files.Count -eq 1 -and $f.Name -match '^logcat-\d{8}-\d{6}-pid4242\.txt$') 'pid mode writes logcat-<time>-pid<pid>.txt'
    CheckRun $r (($r.Log -contains "adb -s $S logcat -d -v threadtime --pid=4242")) 'pid mode reads logcat -d --pid of the app'
    $t = if ($f) { Text $f } else { '' }
    Check ($t -match 'inbox synced' -and $t -match 'nothing secret here at all') 'ordinary lines are kept'
    Check ($t -notmatch 'too old' -and $t -notmatch 'NewYear') 'a line older than 120 minutes, or later than now, is dropped'
    foreach ($secret in 'hunter2secret', 'abc123.def456.ghi789', 'correct-horse', 'ya29.a0AfH6SMBx', 'dozjgNryP4J3jVmNHl0w5N', '0123456789abcdef0123456789abcdef', '1//0gAbCdEf', 'pw-camel', 'sq secret', 'jsonsecret', 'cookiesecret', 'urlsecret', 'oauthcode1', 'deadbeef', 'pass word', 'my pass phrase', 'esc aped', 'cutoffsecret', 'digitsecret', 'hyphensecret') {
        Check ($t -notmatch [regex]::Escape($secret)) "redacted: $secret"
    }
    Check ($t -match 'user=alice' -and $t -match 'ImapClient: A1 LOGIN \[redacted\]') 'the rest of a redacted line stays readable'
    Check ($t -match 'login screen shown for account 3') 'a plain line that says login is kept'
    Check ($r.Out -match '\b[12][0-9] changed by the redaction') 'the output counts the lines changed'

    # ---- -Minutes narrows the window; a stamp later than now is last year's
    $r = Run @('-Minutes', '10', '-Serial', $S)
    $t = if (@($r.Files)[0]) { Text @($r.Files)[0] } else { '' }
    Check ($t -match 'nothing secret' -and $t -notmatch 'inbox synced' -and $t -notmatch 'A1 LOGIN') '-Minutes 10 keeps only the last ten minutes'
    $r = Run @('-Serial', $S) @{ FAKE_NOW = '2027 01-01 00:10:00' }
    $t = if (@($r.Files)[0]) { Text @($r.Files)[0] } else { '' }
    Check ($t -match 'NewYear' -and $t -notmatch 'OldTag' -and $t -notmatch 'inbox synced') 'a December stamp is last year when now is in January: kept inside the window, the rest dropped'
    $r = Run @('-Serial', $S) @{ FAKE_NOW = $null }
    $t = if (@($r.Files)[0]) { Text @($r.Files)[0] } else { '' }
    CheckRun $r ($r.Code -eq 0 -and $r.Out -match 'no time filter' -and $t -match 'OldTag') 'an unreadable device clock warns and keeps everything'

    # ---- -Tag mode
    $r = Run @('-Tag', 'MailSync,Http', '-Serial', $S) @{ FAKE_PID = $null }
    $f = @($r.Files)[0]
    CheckRun $r ($r.Code -eq 0 -and $f -and $f.Name -match '^logcat-\d{8}-\d{6}-MailSync\+Http\.txt$') '-Tag works with the app not running and names the file by tag'
    CheckRun $r (($r.Log -contains "adb -s $S logcat -d -v threadtime MailSync:V Http:V *:S") -and -not ($r.Log -match 'pidof')) '-Tag reads those tags only, any process, without pidof'

    # ---- the cap
    $big = 1..50100 | ForEach-Object { '12-24 23:59:00.000  4242  4242 I Many    : line ' + $_ }
    Set-Content -LiteralPath (Join-Path $dir 'big.txt') -Value $big -Encoding utf8
    $script:n++
    $work = Join-Path $dir "big-run"
    New-Item -ItemType Directory -Force $work | Out-Null
    $env:FAKE_LOG = Join-Path $work 'log.txt'; $env:FAKE_KILLED = Join-Path $work 'killed.txt'
    Set-Content -LiteralPath $env:FAKE_LOG -Value ''
    $env:FAKE_LOGCAT = Join-Path $dir 'big.txt'; $env:FAKE_PID = '4242'; $env:FAKE_NOW = '2026 12-25 00:00:00'
    $o = & powershell -NoProfile -NonInteractive -ExecutionPolicy Bypass -File $script -Serial $S -OutDir (Join-Path $work 'out') 2>&1
    $bigFile = @(Get-ChildItem (Join-Path $work 'out') -ErrorAction SilentlyContinue)[0]
    $bigLines = if ($bigFile) { @(Get-Content -LiteralPath $bigFile.FullName).Count } else { -1 }
    Check ($bigLines -eq 50000) "a file keeps the newest 50000 lines (got $bigLines)"
    Check ($bigFile -and (Get-Content -LiteralPath $bigFile.FullName -Tail 1) -match 'line 50100$') 'the newest line is the one kept'

    # ---- the window needs the device's date as one shell argument, and uses its real year
    $r = Run @('-Serial', $S)
    CheckRun $r ($r.Log -contains "adb -s $S shell date '+%Y %m-%d %H:%M:%S'" -and $r.Out -notmatch 'no time filter') 'the date format goes as one quoted shell argument, and the filter applies'
    $r = Run @('-Serial', $S) @{ FAKE_NOW = '2027 03-01 00:10:00' }
    $t = if (@($r.Files)[0]) { Text @($r.Files)[0] } else { '' }
    Check ($t -match 'LeapEdge' -and $t -notmatch 'inbox synced') 'around 1 March of a year with no 29 February the window is not a day off'
    $r = Run @('-Serial', $S)
    $t = if (@($r.Files)[0]) { Text @($r.Files)[0] } else { '' }
    Check ($t -match "caf$([char]0xE9) stays") 'non-ASCII text is kept'

    # ---- logcat failing says why (stderr kept)
    $r = Run @('-Serial', $S) @{ FAKE_LOGCAT_FAIL = '1' }
    CheckRun $r ($r.Code -eq 1 -and $r.Out -match 'Unable to open log device') 'a failed logcat read says why'

    # ---- -ThreadDump: the dump is a file under /data/anr, read as the shell user, then through run-as, then su 0
    $dump = Join-Path $dir 'dump.txt'
    foreach ($mode in 'direct', 'runas', 'su') {
        $r = Run @('-ThreadDump', '-Serial', $S) @{ FAKE_ANR = $dump; FAKE_ANR_MODE = $mode }
        $th = @($r.Files | Where-Object { $_.Name -like 'threads-*' })[0]
        CheckRun $r ($r.Code -eq 0 -and $th -and $r.Killed) "-ThreadDump reads /data/anr ($mode), keeps the app's section and writes threads-<time>.txt"
        $t = if ($th) { Text $th } else { '' }
        Check ($t -match '"main" prio=5 tid=1 Sleeping' -and $t -match '----- end 4242 -----' -and $t -notmatch 'after the dump' -and $t -notmatch 'pid 999') "only the app's pid section is kept ($mode)"
        Check ($t -notmatch 'supersecretvalue' -and $t -match 'token=\[redacted\]') "the thread dump is redacted too ($mode)"
    }
    CheckRun $r (($r.Log -contains "adb -s $S shell run-as app.mailcrane.debug kill -3 4242")) 'the kill goes through run-as to the debug app pid'
    CheckRun $r (@($r.Log | Where-Object { $_ -match 'kill' }).Count -eq 1) 'exactly one kill is sent'
    $r = Run @('-ThreadDump', '-Serial', $S) @{ FAKE_ANR = $dump; FAKE_ANR_MODE = 'direct'; FAKE_KILL_FAIL_RUNAS = '1' }
    CheckRun $r ($r.Code -eq 0 -and $r.Killed -and ($r.Log -contains "adb -s $S shell kill -3 4242")) 'run-as saying not debuggable (its stderr is kept) falls back to plain kill of the same pid'
    CheckRun $r (@($r.Log | Where-Object { $_ -match 'pidof' }).Count -ge 3) 'the pid is read again right before the plain kill'
    $r = Run @('-ThreadDump', '-Serial', $S) @{ FAKE_ANR = $dump; FAKE_ANR_MODE = 'direct'; FAKE_KILL_FAIL_RUNAS = 'run-as: unknown package: app.mailcrane.debug' }
    CheckRun $r ($r.Code -eq 1 -and -not ($r.Log -contains "adb -s $S shell kill -3 4242") -and $r.Out -match 'unknown package') 'plain kill is not used for another run-as failure, and the reason is shown'
    $r = Run @('-ThreadDump', '-Serial', $S) @{ FAKE_ANR = $dump }
    $th = @($r.Files | Where-Object { $_.Name -like 'threads-*' })
    CheckRun $r ($r.Code -eq 1 -and $r.Killed -and $th.Count -eq 0 -and $r.Out -match "can't be read") '/data/anr unreadable by all three: a clear message, exit 1, no empty file'
    $r = Run @('-ThreadDump', '-Serial', $S) @{ FAKE_ANR_MODE = 'direct' }
    CheckRun $r ($r.Code -eq 1 -and $r.Out -match 'no thread dump') 'nothing new in /data/anr is exit 1'
    $r = Run @('-ThreadDump', '-Serial', $S) @{ FAKE_ANR_OLD = (Join-Path $dir 'olddump.txt'); FAKE_ANR_MODE = 'direct' }
    $th = @($r.Files | Where-Object { $_.Name -like 'threads-*' })
    CheckRun $r ($r.Code -eq 1 -and $th.Count -eq 0 -and $r.Out -match 'no thread dump') 'a dump dated before the kill is not taken for the new one'
    $r = Run @('-ThreadDump', '-Serial', $S) @{ FAKE_ANR_OLD = (Join-Path $dir 'olddump.txt'); FAKE_ANR = $dump; FAKE_ANR_MODE = 'direct' }
    $th = @($r.Files | Where-Object { $_.Name -like 'threads-*' })[0]
    Check ($r.Code -eq 0 -and $th -and (Text $th) -notmatch 'olddump') 'with an old and a new dump, the new one is taken (by its time)'
    $r = Run @('-ThreadDump', '-Serial', $S) @{ FAKE_ANR = $dump; FAKE_ANR_MODE = 'direct'; FAKE_NOW = $null }
    CheckRun $r ($r.Code -eq 1 -and -not $r.Killed -and $r.Out -match 'clock') 'an unreadable device clock sends no signal'
    $r = Run @('-Minutes', '1', '-Serial', $S) @{ FAKE_NOW = '2026 12-25 12:00:00' }
    CheckRun $r ($r.Code -eq 1 -and $r.Out -match 'no log lines' -and $r.Files.Count -eq 0) 'an empty window is exit 1 and writes no file'

    # ---- no kill outside -ThreadDump, and no other package is named
    $r = Run @('-Serial', $S)
    Check (-not $r.Killed -and -not ($r.Log -match 'kill')) 'without -ThreadDump nothing is signalled'
    $text = Get-Content -LiteralPath $script -Raw
    Check (@([regex]::Matches($text, '\b(?:com|org|net|io|app)\.[a-z0-9_]+\.[a-z0-9_.]+') | Where-Object { $_.Value -notmatch '^app\.mailcrane\.debug$' }).Count -eq 0) 'the script names no other package'
}
finally {
    Remove-Item Env:FAKE_LOGCAT -ErrorAction SilentlyContinue
    Remove-Item -LiteralPath $dir -Recurse -Force -ErrorAction SilentlyContinue
}
if ($failed -gt 0) { Write-Output "$failed check(s) failed"; exit 1 }
Write-Output 'all checks passed'
exit 0
