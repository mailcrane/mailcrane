<#
.SYNOPSIS
Tests scripts/fleet/qa/push-files.ps1 (#2867) against a fake adb that keeps a fake /sdcard: the argument checks,
the emulator-only guard, the fixed names and contents, the remote-path guard (no adb call names a path outside
/sdcard/Download/qa-share), the empty-first push, the count check, the media scan and -Clear.

.EXAMPLE
scripts/fleet/qa-push-files.test.ps1
Prints one line per check and exits 0, or 1 when any check failed.
#>
$qa = Join-Path $PSScriptRoot 'qa'
$dir = Join-Path ([IO.Path]::GetTempPath()) "qa-push-files-test-$PID"
New-Item -ItemType Directory -Force $dir | Out-Null
$failed = 0
function Check([bool] $ok, [string] $what) {
    if ($ok) { Write-Output "ok   $what" } else { Write-Output "FAIL $what"; $script:failed++ }
}
function CheckRun($Run, [bool] $ok, [string] $what) {
    Check $ok $what
    if (-not $ok) { Write-Output "     exit $($Run.Code)"; Write-Output "     out: $($Run.Out)"; Write-Output "     log: $($Run.Log -join ' | ')" }
}

# Fake adb with a fake sdcard folder (FAKE_SD): `push <local dir> /sdcard/Download/` copies the folder into
# FAKE_SD\Download, `shell rm -rf <remote>` removes it, `shell ls -1 <remote>` lists it (or says it is missing).
# FAKE_PHONE=1 answers like a phone. FAKE_PUSH_FAIL=1 fails the push. FAKE_SCAN_FAIL=1 fails both scan calls.
# FAKE_LS_DROP=n lists n files fewer than are there.
Set-Content -LiteralPath (Join-Path $dir 'adb.ps1') -Encoding utf8 -Value @'
$all = $args -join ' '
Add-Content -LiteralPath $env:FAKE_LOG -Value "adb $all"
$rest = @($args | Select-Object -Skip 2)
$j = $rest -join ' '
$dl = Join-Path $env:FAKE_SD 'Download'
$share = Join-Path $dl 'qa-share'
if ($rest[0] -eq 'get-state') { 'device' }
elseif ($j -eq 'shell getprop ro.kernel.qemu') { if ($env:FAKE_PHONE) { '' } else { '1' } }
elseif ($j -eq 'shell getprop ro.boot.qemu') { '' }
elseif ($rest[0] -eq 'push') {
    if ($env:FAKE_PUSH_FAIL) { [Console]::Error.WriteLine('adb: error: failed to copy'); exit 1 }
    New-Item -ItemType Directory -Force $dl | Out-Null
    $dest = if (Test-Path $share) { Join-Path $share (Split-Path $rest[1] -Leaf) } else { $share }
    Copy-Item -LiteralPath $rest[1] -Destination $dest -Recurse
    '1 file pushed'
}
elseif ($rest[0] -eq 'shell' -and $rest[1] -eq 'rm' -and $rest[2] -eq '-rf') {
    if ($rest[3] -eq '/sdcard/Download/qa-share') { Remove-Item -LiteralPath $share -Recurse -Force -ErrorAction SilentlyContinue }
}
elseif ($rest[0] -eq 'shell' -and $rest[1] -eq 'ls') {
    if (-not (Test-Path $share)) { [Console]::Error.WriteLine("ls: $($rest[3]): No such file or directory"); exit 1 }
    $names = @(Get-ChildItem -LiteralPath $share | Select-Object -ExpandProperty Name)
    if ($env:FAKE_LS_DROP) { $names = @($names | Select-Object -SkipLast ([int]$env:FAKE_LS_DROP)) }
    $names
}
elseif ($rest[0] -eq 'shell' -and ($rest[1] -eq 'content' -or $rest[1] -eq 'am')) {
    if ($env:FAKE_SCAN_FAIL -eq '0') { 'Exception: not allowed' }
    elseif ($env:FAKE_SCAN_FAIL) { 'Error'; exit 1 }
}
exit 0
'@
Set-Content -LiteralPath (Join-Path $dir 'adb.cmd') -Encoding ascii -Value @"
@echo off
powershell -NoProfile -NonInteractive -ExecutionPolicy Bypass -File "%~dp0adb.ps1" %*
exit /b %ERRORLEVEL%
"@
$env:QA_ADB = Join-Path $dir 'adb.cmd'

$n = 0
function Run([string[]] $HelperArgs, [hashtable] $EnvVars = @{}, [string] $Sd = $null) {
    $script:n++
    $work = Join-Path $dir "run$($script:n)"
    New-Item -ItemType Directory -Force $work | Out-Null
    $env:FAKE_LOG = Join-Path $work 'log.txt'
    $env:FAKE_SD = if ($Sd) { $Sd } else { Join-Path $work 'sd' }
    Set-Content -LiteralPath $env:FAKE_LOG -Value ''
    foreach ($k in 'FAKE_PHONE', 'FAKE_PUSH_FAIL', 'FAKE_SCAN_FAIL', 'FAKE_LS_DROP') { Remove-Item "Env:$k" -ErrorAction SilentlyContinue }
    foreach ($k in $EnvVars.Keys) { Set-Item "Env:$k" $EnvVars[$k] }
    $out = & powershell -NoProfile -NonInteractive -ExecutionPolicy Bypass -File (Join-Path $qa 'push-files.ps1') @HelperArgs 2>&1
    $code = $LASTEXITCODE
    $log = @(Get-Content -LiteralPath $env:FAKE_LOG | Where-Object { $_ })
    return [pscustomobject]@{ Code = $code; Out = (@($out) -join "`n"); Log = $log; Sd = $env:FAKE_SD }
}
$S = '127.0.0.1:5557'
function Names($r) { @(Get-ChildItem -LiteralPath (Join-Path $r.Sd 'Download\qa-share') -ErrorAction SilentlyContinue | Select-Object -ExpandProperty Name) }

# ---- the argument checks: refused (exit 2) with no adb call at all
foreach ($case in @(
        @{ A = @('-Serial', $S); W = 'no -Count and no -Clear' },
        @{ A = @('-Count', '0', '-Serial', $S); W = '-Count 0' },
        @{ A = @('-Count', '201', '-Serial', $S); W = '-Count 201' },
        @{ A = @('-Count', '-3', '-Serial', $S); W = 'a negative -Count' },
        @{ A = @('-Count', '5', '-Clear', '-Serial', $S); W = '-Clear with -Count' },
        @{ A = @('-Clear', '-Count', '0', '-Serial', $S); W = '-Clear with -Count 0' },
        @{ A = @('-Clear', '-Kind', 'pdf', '-Serial', $S); W = '-Clear with -Kind' })) {
    $r = Run $case.A
    CheckRun $r ($r.Code -eq 2 -and $r.Log.Count -eq 0) "refused with no adb call: $($case.W)"
}
$r = Run @('-Count', '3', '-Kind', 'exe', '-Serial', $S)
CheckRun $r ($r.Code -ne 0 -and $r.Log.Count -eq 0) 'an unknown -Kind is rejected before any adb call'

# ---- a phone is refused after the state and qemu checks only
$r = Run @('-Count', '3', '-Serial', $S) @{ FAKE_PHONE = '1' }
$calls = @($r.Log | Where-Object { $_ -match '^adb ' })
$allowed = @($calls | Where-Object { $_ -match 'get-state$|getprop ro\.(kernel|boot)\.qemu$' })
CheckRun $r ($r.Code -eq 2 -and $r.Out -match 'not an emulator' -and $calls.Count -eq $allowed.Count -and -not (Test-Path (Join-Path $r.Sd 'Download'))) 'a phone is refused before anything is pushed'
$r = Run @('-Clear', '-Serial', $S) @{ FAKE_PHONE = '1' }
$calls = @($r.Log | Where-Object { $_ -match '^adb ' })
$allowed = @($calls | Where-Object { $_ -match 'get-state$|getprop ro\.(kernel|boot)\.qemu$' })
CheckRun $r ($r.Code -eq 2 -and $calls.Count -eq $allowed.Count) '-Clear refuses a phone too'

# ---- txt files: fixed names and content, the remote folder, the scan, the count
$r = Run @('-Count', '60', '-Serial', $S)
$names = Names $r
CheckRun $r ($r.Code -eq 0 -and $names.Count -eq 60 -and $names[0] -eq 'qa-share-001.txt' -and $names[59] -eq 'qa-share-060.txt' -and $r.Out -match 'pushed 60 txt') 'pushes 60 files named qa-share-001.txt ... qa-share-060.txt'
$f7 = Join-Path $r.Sd 'Download\qa-share\qa-share-007.txt'
Check ((Get-Content -LiteralPath $f7 -Raw) -match '^qa-share-007\s+Synthetic QA share file') 'a txt file has its fixed small content'
Check (@($r.Log | Where-Object { $_ -match 'scan_volume' }).Count -eq 1 -and @($r.Log | Where-Object { $_ -match 'MEDIA_SCANNER_SCAN_FILE -d file:///sdcard/Download/qa-share$' }).Count -eq 1) 'triggers a media scan after the push'
$iPush = [array]::IndexOf(@($r.Log | ForEach-Object { $_ -match ' push ' }), $true)
$iScan = [array]::IndexOf(@($r.Log | ForEach-Object { $_ -match 'scan_volume' }), $true)
Check ($iPush -ge 0 -and $iScan -gt $iPush) 'the scan runs after the push'
$tmpLeft = @(Get-ChildItem ([IO.Path]::GetTempPath()) -Directory -Filter 'qa-push-files-*' | Where-Object { $_.Name -notmatch '-test-' })
Check ($tmpLeft.Count -eq 0) 'the local temp folder is removed afterwards'

# ---- every remote path stays under /sdcard/Download/qa-share
foreach ($args2 in @(@('-Count', '3', '-Serial', $S), @('-Clear', '-Serial', $S))) {
    $r = Run $args2
    $remote = @($r.Log | ForEach-Object { [regex]::Matches($_, '/sdcard[^\s]*') } | ForEach-Object { $_.Value } | Sort-Object -Unique)
    $bad = @($remote | Where-Object { $_ -ne '/sdcard/Download/qa-share' -and $_ -ne '/sdcard/Download/' -and $_ -notmatch '^/sdcard/Download/qa-share/' })
    Check ($remote.Count -gt 0 -and $bad.Count -eq 0) "no adb call for '$($args2[0])' names a remote path outside /sdcard/Download/qa-share (saw: $($remote -join ', '))"
    $rm = @($r.Log | Where-Object { $_ -match ' shell rm ' })
    Check ($rm.Count -ge 1 -and @($rm | Where-Object { $_ -notmatch ' shell rm -rf /sdcard/Download/qa-share$' }).Count -eq 0) "the only removal for '$($args2[0])' is rm -rf of the qa-share folder"
}

# ---- an earlier, larger run is emptied first, not mixed in or nested
$sd = Join-Path $dir 'sd-reuse'
$r = Run @('-Count', '10', '-Serial', $S) @{} $sd
$r = Run @('-Count', '4', '-Serial', $S) @{} $sd
$names = Names $r
CheckRun $r ($r.Code -eq 0 -and $names.Count -eq 4 -and -not (Test-Path (Join-Path $sd 'Download\qa-share\qa-share'))) 'a second run with a smaller N leaves exactly N files, none nested'

# ---- the other kinds
$r = Run @('-Count', '2', '-Kind', 'jpg', '-Serial', $S)
$f = Join-Path $r.Sd 'Download\qa-share\qa-share-002.jpg'
$bytes = if (Test-Path $f) { [IO.File]::ReadAllBytes($f) } else { @() }
CheckRun $r ($r.Code -eq 0 -and (Names $r).Count -eq 2 -and $bytes.Count -gt 100 -and $bytes[0] -eq 0xFF -and $bytes[1] -eq 0xD8 -and $bytes[$bytes.Count - 2] -eq 0xFF -and $bytes[$bytes.Count - 1] -eq 0xD9) 'jpg files start with FFD8 and end with FFD9'
$r = Run @('-Count', '2', '-Kind', 'pdf', '-Serial', $S)
$f = Join-Path $r.Sd 'Download\qa-share\qa-share-001.pdf'
$text = if (Test-Path $f) { [IO.File]::ReadAllText($f) } else { '' }
CheckRun $r ($r.Code -eq 0 -and $text.StartsWith('%PDF-1.4') -and $text.TrimEnd().EndsWith('%%EOF') -and $text -match 'startxref\s+(\d+)') 'pdf files have the header, the trailer and a startxref'
if ($text -match 'startxref\s+(\d+)') { Check ($text.Substring([int]$Matches[1], 4) -eq 'xref') 'the pdf startxref points at its xref table' }
$r1 = Run @('-Count', '1', '-Kind', 'pdf', '-Serial', $S)
$r2 = Run @('-Count', '1', '-Kind', 'pdf', '-Serial', $S)
Check ([IO.File]::ReadAllText((Join-Path $r1.Sd 'Download\qa-share\qa-share-001.pdf')) -ceq [IO.File]::ReadAllText((Join-Path $r2.Sd 'Download\qa-share\qa-share-001.pdf'))) 'the fixtures are the same bytes on every run'

# ---- failures
$r = Run @('-Count', '3', '-Serial', $S) @{ FAKE_PUSH_FAIL = '1' }
CheckRun $r ($r.Code -eq 1 -and $r.Out -match 'adb push failed .*failed to copy') 'a failed push exits 1 and says so'
$r = Run @('-Count', '5', '-Serial', $S) @{ FAKE_LS_DROP = '1' }
CheckRun $r ($r.Code -eq 1 -and $r.Out -match 'expected 5 files .* found 4') 'a device listing fewer files than N exits 1'
$r = Run @('-Count', '3', '-Serial', $S) @{ FAKE_SCAN_FAIL = '1' }
CheckRun $r ($r.Code -eq 0 -and $r.Out -match 'warning: the media scan did not run') 'a failed media scan is a warning, not a failure'

$r = Run @('-Count', '3', '-Serial', $S) @{ FAKE_SCAN_FAIL = '0' }
CheckRun $r ($r.Code -eq 0 -and $r.Out -match 'warning: the media scan did not run') 'a scan that exits 0 but prints an Exception is still a warning'

# ---- -Clear
$sd = Join-Path $dir 'sd-clear'
$null = Run @('-Count', '5', '-Serial', $S) @{} $sd
New-Item -ItemType Directory -Force (Join-Path $sd 'Download\keep-me') | Out-Null
Set-Content (Join-Path $sd 'Download\other.txt') 'mine'
$r = Run @('-Clear', '-Serial', $S) @{} $sd
CheckRun $r ($r.Code -eq 0 -and -not (Test-Path (Join-Path $sd 'Download\qa-share')) -and (Test-Path (Join-Path $sd 'Download\keep-me')) -and (Test-Path (Join-Path $sd 'Download\other.txt')) -and $r.Out -match 'removed') '-Clear removes qa-share and leaves the rest of Download alone'
$r = Run @('-Clear', '-Serial', $S) @{} $sd
CheckRun $r ($r.Code -eq 0) '-Clear with nothing there is not an error'
Check (@($r.Log | Where-Object { $_ -match ' push ' }).Count -eq 0) '-Clear pushes nothing'

# ---- the remote-path guard itself, taken from the script
$src = Join-Path $qa 'push-files.ps1'
$ast = [Management.Automation.Language.Parser]::ParseFile($src, [ref]$null, [ref]$null)
$fn = $ast.Find({ param($a) $a -is [Management.Automation.Language.FunctionDefinitionAst] -and $a.Name -eq 'Assert-QaRemotePath' }, $true)
Check ($null -ne $fn) 'the script has Assert-QaRemotePath'
if ($fn) {
    $RemoteRoot = '/sdcard/Download/qa-share'
    function Exit-Refused([string] $Why) { throw "refused: $Why" }
    . ([scriptblock]::Create($fn.Extent.Text))
    foreach ($ok in '/sdcard/Download/qa-share', '/sdcard/Download/qa-share/qa-share-001.txt') {
        $got = try { Assert-QaRemotePath $ok } catch { $null }
        Check ($got -eq $ok) "the guard accepts $ok"
    }
    foreach ($bad in '/sdcard/Download', '/sdcard/Download/', '/sdcard', '/sdcard/', '/', '/sdcard/Download/qa-share/..', '/sdcard/Download/qa-share/.', '/sdcard/Download/qa-share/...', "/sdcard/Download/qa-share/a`n", "/sdcard/Download/qa-share`n", '/sdcard/Download/qa-share/../x', '/sdcard/Download/qa-share/a/b', '/sdcard/Download/qa-share2', '/sdcard/Download/qa-share/*', '/sdcard/Download/qa-share; rm -rf /', '/sdcard/Download/QA-SHARE', '/data/local/tmp', '', '/sdcard/DCIM/qa-share') {
        $got = try { Assert-QaRemotePath $bad; 'accepted' } catch { 'refused' }
        Check ($got -eq 'refused') "the guard refuses '$bad'"
    }
}

# The local work folder is named by a GUID, not the PID: a killed run's files can't be pushed by a run that reuses its PID.
$srcText = Get-Content -Raw -LiteralPath $src
Check ($srcText -match 'qa-push-files-\$\(\[guid\]::NewGuid' -and $srcText -notmatch 'qa-push-files-\$PID') 'the local work folder is named by a GUID, not the PID'

Remove-Item -LiteralPath $dir -Recurse -Force -ErrorAction SilentlyContinue
if ($failed -gt 0) { Write-Output "$failed check(s) failed"; exit 1 }
Write-Output 'ok'
exit 0
