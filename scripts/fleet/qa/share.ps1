<#
.SYNOPSIS
Sends a share (ACTION_SEND or ACTION_SEND_MULTIPLE) to the debug app on the emulator, for QA's share checks (#3037).

.DESCRIPTION
    scripts/fleet/qa/share.ps1 -Text <text> | -EmptyText [-Subject <s>] [-Twice] [-Serial <adb serial>] [-Config <emulators.json>]
    scripts/fleet/qa/share.ps1 -TextLength <n> [-Subject <s>] [-Twice] [...]
    scripts/fleet/qa/share.ps1 -File <device path> [<device path> ...] [-Subject <s>] [-Text <text>] [-Twice] [...]

Raw `adb` is refused for QA by design, and no other helper sends a share; this is the trusted way. The device is
chosen and checked as in lock.ps1 (common.ps1): a phone is refused (exit 2) before any `am` call, and only
$QaPackage is named (`am start ... -p app.mailcrane.debug`).

-Text sends ACTION_SEND with type text/plain and android.intent.extra.TEXT (-EmptyText sends an empty one: Windows PowerShell's -File drops an empty argument, so -Text '' can't be given on a command line). -Subject adds
android.intent.extra.SUBJECT. -File names a file already on the device (put there by push-files.ps1, which writes
/sdcard/Download/qa-share/): one file is sent as ACTION_SEND with android.intent.extra.STREAM (--eu, a file:// URI);
two or more as ACTION_SEND_MULTIPLE with android.intent.extra.STREAM as --esal (a comma-separated URI list: `am`
has no option for a Parcelable list, so the app sees the strings, not Uris). A path must be under /sdcard/Download/qa/
or /sdcard/Download/qa-share/, with no `..` or empty segment and no control character; any other is refused (exit 2).
The mime type comes from the extension (txt, jpg, png, pdf, else application/octet-stream; mixed files send */*).
Give -Text or at least one -File; -Text with -File sends both extras.

-Twice sends the same share two times about a second apart, for the "second share replaces one still waiting" case (#2849).

-TextLength <n> (#3070) sends a generated text of exactly n characters (1 to 120000) as android.intent.extra.TEXT, for the
long-share cases past -Text's cap (the app cuts a shared body at 50,000 characters and says so). The text is made ON the
device, so nothing long is on the host command line: `yes 'qa-long-line 0123456789' | head -c <n>`, lines of 23 ASCII
characters each ended by a newline, cut at n (the trailing-`x` trick keeps a final newline). Only the digits of n reach
the device shell. 120000 is the hard cap because one exec argument is limited to 131,072 bytes (Linux MAX_ARG_STRLEN)
and `am` gets the text as one argument. Not with -Text or -EmptyText; -Subject, -File and -Twice still work. n must be
plain digits (no sign, exponent or leading zero); anything else is refused (exit 2).

Quoting for the device shell: `adb shell` joins its arguments and the device's sh parses the result, so no text is
ever put in that command line as text. -Text and -Subject travel as base64 (alphabet A-Za-z0-9+/=) that the device
decodes into a shell variable, expanded with field splitting and globbing off (`set -f; IFS=`), so spaces, quotes,
newlines, `&`, `;`, `$(...)`, backticks, backslashes and non-ASCII reach `am` as one unchanged argument and are
never parsed as shell. A file path is percent-encoded (everything but A-Za-z0-9._~- and `/`), so the URI holds no
shell character either. -Text and -Subject together may hold up to 18,000 UTF-8 bytes (the command line limit); a NUL character is refused (a shell variable can't hold it). Am's "Warning: Activity not started, intent has been delivered to the running instance" is a success.

It doesn't unlock, wake or touch the screen: a locked device (lock.ps1 -Set) gets the intent as it is.
Exit 0: `am start` reported the activity started (every send, with -Twice). Exit 1: it did not (adb's output is
printed). Exit 2: refused (a bad argument, a path outside the QA folders, not an emulator, offline).
QA_ADB swaps adb for a fake in the tests.
#>
[CmdletBinding(PositionalBinding = $false)]
param(
    [AllowEmptyString()] [string] $Text,
    [string] $TextLength,
    [string] $Subject,
    [switch] $EmptyText,
    [string[]] $File,
    [Parameter(ValueFromRemainingArguments = $true)] [string[]] $MoreFile,
    [switch] $Twice,
    [string] $Serial,
    [string] $Config
)
$ErrorActionPreference = 'Stop'
$QaName = 'qa/share'
. (Join-Path $PSScriptRoot 'common.ps1')

$MaxTextBytes = 18000   # -Text and -Subject together: base64 of both must keep the whole command under Windows' 32,767-character limit
$MaxTextLength = 120000 # -TextLength: one exec argument is at most 131,072 bytes on Linux (MAX_ARG_STRLEN), and `am` gets the text as one
$hasText = $PSBoundParameters.ContainsKey('Text') -or $EmptyText
if ($EmptyText) { if ($PSBoundParameters.ContainsKey('Text')) { Exit-Refused 'give -Text or -EmptyText, not both.' }; $Text = '' }
$genLength = 0
if ($PSBoundParameters.ContainsKey('TextLength')) {
    if ($hasText) { Exit-Refused 'give -TextLength or -Text (or -EmptyText), not both.' }
    if ($TextLength -cnotmatch '\A[1-9][0-9]{0,5}\z' -or [int]$TextLength -gt $MaxTextLength) {
        Exit-Refused "-TextLength needs a whole number from 1 to $MaxTextLength (one exec argument on the device is at most 131,072 bytes); got '$($TextLength -replace '[^\x20-\x7e]', '?')'."
    }
    $genLength = [int]$TextLength
}
$hasSubject = $PSBoundParameters.ContainsKey('Subject')
$files = @(@($File) + @($MoreFile) | Where-Object { $null -ne $_ })

# A device path this helper may share: a file directly or deeper under a QA folder, written by push-files.ps1.
function Test-QaSharePath([string] $Path) {
    if ($Path -cnotmatch '\A/sdcard/Download/(qa|qa-share)/[^\x00-\x1f\x7f]+\z') { return $false }
    foreach ($seg in ($Path -split '/' | Select-Object -Skip 1)) { if ($seg -eq '' -or $seg -eq '.' -or $seg -eq '..') { return $false } }
    return $true
}

# file:// plus the path with every UTF-8 byte but A-Za-z0-9._~- and `/` as %XX: no shell character is left in it.
function ConvertTo-QaFileUri([string] $Path) {
    $sb = New-Object Text.StringBuilder 'file://'
    foreach ($b in [Text.Encoding]::UTF8.GetBytes($Path)) {
        $c = [char]$b
        if ($b -lt 128 -and ($c -match '[A-Za-z0-9._~/-]')) { [void]$sb.Append($c) } else { [void]$sb.Append('%' + $b.ToString('X2')) }
    }
    return $sb.ToString()
}

function Get-QaMime([string[]] $Paths) {
    $types = @($Paths | ForEach-Object {
            switch -Regex ($_) {
                '(?i)\.txt\z' { 'text/plain' }
                '(?i)\.jpe?g\z' { 'image/jpeg' }
                '(?i)\.png\z' { 'image/png' }
                '(?i)\.pdf\z' { 'application/pdf' }
                default { 'application/octet-stream' }
            }
        } | Sort-Object -Unique)
    if ($types.Count -eq 1) { return $types[0] }
    return '*/*'
}

# A shell fragment that sets variable $Var to the decoded value, byte for byte. The trailing `x` keeps a final
# newline that $(...) would drop; ${v%x} takes it off again. An empty value is just v= .
function Get-QaVarAssign([string] $Var, [string] $Value) {
    $bytes = [Text.Encoding]::UTF8.GetBytes($Value)
    if ($bytes.Length -eq 0) { return "$Var=" }
    $b64 = [Convert]::ToBase64String($bytes)
    return ('{0}=$(printf %s {1}|base64 -d;echo x);{0}=${{{0}%x}}' -f $Var, $b64)
}

# ---- the arguments, before any device is touched
if (-not $hasText -and $genLength -eq 0 -and $files.Count -eq 0) { Exit-Refused 'give -Text, -TextLength or at least one -File.' }
$tb = if ($hasText) { [Text.Encoding]::UTF8.GetByteCount($Text) } else { 0 }
$sb2 = if ($hasSubject) { [Text.Encoding]::UTF8.GetByteCount($Subject) } else { 0 }
if ($tb + $sb2 -gt $MaxTextBytes) { Exit-Refused "-Text and -Subject together are over $MaxTextBytes bytes." }
if (($hasText -and $Text.Contains([string][char]0)) -or ($hasSubject -and $Subject.Contains([string][char]0))) { Exit-Refused 'a NUL character cannot be sent (a shell variable cannot hold it).' }
foreach ($f in $files) { if (-not (Test-QaSharePath $f)) { Exit-Refused "argument '$($f -replace '[^\x20-\x7e]', '?')' is not a file under /sdcard/Download/qa/ or /sdcard/Download/qa-share/ (a stray or misspelled argument lands here too). Nothing was done." } }

$parts = @('set -f;IFS=')
$amArgs = @('am', 'start')
if ($files.Count -ge 2) { $amArgs += @('-a', 'android.intent.action.SEND_MULTIPLE', '-t', (Get-QaMime $files)) }
elseif ($files.Count -eq 1) { $amArgs += @('-a', 'android.intent.action.SEND', '-t', (Get-QaMime $files)) }
else { $amArgs += @('-a', 'android.intent.action.SEND', '-t', 'text/plain') }
if ($hasText) {
    $parts += Get-QaVarAssign 't' $Text
    $amArgs += @('--es', 'android.intent.extra.TEXT', $(if ($Text -eq '') { "''" } else { '$t' }))
}
elseif ($genLength -gt 0) {
    # Made on the device: only the digits of $genLength reach its shell. The trailing x keeps a final newline that $(...) would drop.
    $parts += "t=`$(yes 'qa-long-line 0123456789'|head -c $genLength;echo x);t=`${t%x}"
    $amArgs += @('--es', 'android.intent.extra.TEXT', '$t')
}
if ($hasSubject) {
    $parts += Get-QaVarAssign 's' $Subject
    $amArgs += @('--es', 'android.intent.extra.SUBJECT', $(if ($Subject -eq '') { "''" } else { '$s' }))
}
if ($files.Count -eq 1) { $amArgs += @('--eu', 'android.intent.extra.STREAM', (ConvertTo-QaFileUri $files[0])) }
elseif ($files.Count -ge 2) { $amArgs += @('--esal', 'android.intent.extra.STREAM', (($files | ForEach-Object { ConvertTo-QaFileUri $_ }) -join ',')) }
$amArgs += @('-p', $QaPackage)
$deviceCommand = (($parts + ($amArgs -join ' ')) -join ';')

$dev = Resolve-QaDevice $Serial $Config

$sends = if ($Twice) { 2 } else { 1 }
for ($i = 1; $i -le $sends; $i++) {
    if ($i -gt 1) { Start-Sleep -Seconds 1 }
    $r = Invoke-Adb $dev @('shell', $deviceCommand) -KeepErr
    $out = "$($r.Out)".Trim()
    if ($r.Code -ne 0 -or $out -notmatch 'Starting:' -or $out -match '(?i)\bError\b|Exception|unable to resolve') {
        Write-Output "qa/share: send $i of $sends failed on $dev (adb exit $($r.Code)): $out"
        exit 1
    }
}
$what = if ($genLength -gt 0) { " with a generated text of $genLength characters" } else { '' }
Write-Output "qa/share: sent $sends share(s)$what to $QaPackage on $dev"
exit 0
