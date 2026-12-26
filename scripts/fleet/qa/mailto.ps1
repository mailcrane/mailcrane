<#
.SYNOPSIS
Opens a generated mailto: link in the debug app on the emulator, for QA's long-link and many-recipient checks (#3070).

.DESCRIPTION
    scripts/fleet/qa/mailto.ps1 -Length <n> [-To <address>] [-Subject <s>] [-Serial <adb serial>] [-Config <emulators.json>]
    scripts/fleet/qa/mailto.ps1 -Recipients <n> [-To <address>] [-Subject <s>] [...]

Raw `adb` is refused for QA by design; this is the trusted way to hand the app a mailto: link. The device is chosen
and checked as in share.ps1 (common.ps1): a phone is refused (exit 2) before any `am` call, and only $QaPackage is
named: `am start -a android.intent.action.VIEW -d <link> -p app.mailcrane.debug`.

-Length <n> (100 to 120000) sends a link of exactly n characters: `mailto:<to>?subject=<s>&body=aaa...`, the body
`a` repeated to make up the length. The app refuses a link over 65,536 characters (MAX_MAILTO_CHARS in
ShareIntents.kt) with a toast, so -Length 65536 and 65537 are the boundary pair. 120000 is the hard cap because
one exec argument is limited to 131,072 bytes on Linux (MAX_ARG_STRLEN) and `am` gets the link as one argument.
-To defaults to qa@example.com.

-Recipients <n> (1 to 300) sends `mailto:qa1@example.com,qa2@example.com,...` with n addresses in all (the app
refuses more than 100, MAX_SHARED_RECIPIENTS); -To, if given, is the first of the n.

Give exactly one of -Length and -Recipients. -To must be one plain address (letters, digits, `._+-`, one `@`,
then letters, digits, `.-`); anything else is refused. -Subject (up to 1,000 characters) is percent-encoded into
the link (RFC 6068 §2: every UTF-8 byte but A-Za-z0-9._~- as %XX).

Quoting for the device shell: the long part of the link is made ON the device, so only digits and constants reach
its shell for it: `yes a | head -c <2k> | tr -d '\n'` for the body, a `while` loop for the addresses. The short
fixed part (`mailto:`, -To, -Subject) travels as base64 that the device decodes into a shell variable, expanded
with field splitting and globbing off (`set -f; IFS=`), as in share.ps1. No argument text is ever parsed as shell.

It doesn't unlock, wake or touch the screen. The refused-link toast lasts about 3 seconds: take the screenshot
right after this returns.
Exit 0: `am start` reported the activity started. Exit 1: it did not (adb's output is printed). Exit 2: refused
(a bad argument, not an emulator, offline). QA_ADB swaps adb for a fake in the tests.
#>
[CmdletBinding(PositionalBinding = $false)]
param(
    [string] $Length,
    [string] $Recipients,
    [string] $To,
    [string] $Subject,
    [string] $Serial,
    [string] $Config,
    [Parameter(ValueFromRemainingArguments = $true)] [string[]] $Rest
)
$ErrorActionPreference = 'Stop'
$QaName = 'qa/mailto'
. (Join-Path $PSScriptRoot 'common.ps1')

$MinLength = 100
$MaxLength = 120000   # one exec argument is at most 131,072 bytes on Linux (MAX_ARG_STRLEN), and `am` gets the link as one
$MaxRecipients = 300
$MaxSubject = 1000

function Get-QaPrintable([string] $s) { return ($s -replace '[^\x20-\x7e]', '?') }

# n as a plain whole number (no sign, exponent, space or leading zero) from $Min to $Max, else refused.
function Get-QaCount([string] $Name, [string] $Value, [int] $Min, [int] $Max, [string] $Why) {
    if ($Value -cnotmatch '\A[1-9][0-9]{0,5}\z' -or [int]$Value -lt $Min -or [int]$Value -gt $Max) {
        Exit-Refused "-$Name needs a whole number from $Min to $Max$Why; got '$(Get-QaPrintable $Value)'."
    }
    return [int]$Value
}

# Every UTF-8 byte but the RFC 3986 unreserved set as %XX: no shell or URI delimiter is left in it.
function ConvertTo-QaPercent([string] $Value) {
    $sb = New-Object Text.StringBuilder
    foreach ($b in [Text.Encoding]::UTF8.GetBytes($Value)) {
        $c = [char]$b
        if ($b -lt 128 -and ($c -match '[A-Za-z0-9._~-]')) { [void]$sb.Append($c) } else { [void]$sb.Append('%' + $b.ToString('X2')) }
    }
    return $sb.ToString()
}

# ---- the arguments, before any device is touched
if (@($Rest | Where-Object { $null -ne $_ }).Count) { Exit-Refused "unknown argument '$(Get-QaPrintable ($Rest -join ' '))'. Nothing was done." }
$hasLength = $PSBoundParameters.ContainsKey('Length')
$hasRecipients = $PSBoundParameters.ContainsKey('Recipients')
if ($hasLength -eq $hasRecipients) { Exit-Refused 'give exactly one of -Length and -Recipients.' }
$hasTo = $PSBoundParameters.ContainsKey('To')
if ($hasTo -and $To -cnotmatch '\A[A-Za-z0-9._+-]+@[A-Za-z0-9.-]+\z') { Exit-Refused "-To must be one plain address (name@domain); got '$(Get-QaPrintable $To)'." }
$hasSubject = $PSBoundParameters.ContainsKey('Subject')
if ($hasSubject -and $Subject.Length -gt $MaxSubject) { Exit-Refused "-Subject is over $MaxSubject characters." }

$query = if ($hasSubject) { 'subject=' + (ConvertTo-QaPercent $Subject) } else { '' }
$parts = @('set -f;IFS=')
if ($hasLength) {
    $n = Get-QaCount 'Length' $Length $MinLength $MaxLength ' (one exec argument on the device is at most 131,072 bytes)'
    $addr = if ($hasTo) { $To } else { 'qa@example.com' }
    $fixed = "mailto:${addr}?" + $(if ($query) { "$query&" } else { '' }) + 'body='
    $bodyLength = $n - $fixed.Length
    if ($bodyLength -lt 0) { Exit-Refused "-Length $n is shorter than the link's fixed part ($($fixed.Length) characters with this -To and -Subject)." }
    $parts += ('p=$(printf %s {0}|base64 -d;echo x);p=${{p%x}}' -f [Convert]::ToBase64String([Text.Encoding]::UTF8.GetBytes($fixed)))
    # `yes a` writes "a\n": 2k bytes cut and the newlines dropped leave exactly k a's. Only the digits reach the shell.
    $parts += $(if ($bodyLength -gt 0) { "b=`$(yes a|head -c $(2 * $bodyLength)|tr -d '\n')" } else { 'b=' })
    $parts += 'u=$p$b'
    $want = $n
    $what = "a link of $n characters"
}
else {
    $n = Get-QaCount 'Recipients' $Recipients 1 $MaxRecipients ''
    $first = if ($hasTo) { $To } else { '' }
    $made = if ($hasTo) { $n - 1 } else { $n }
    $tail = if ($query) { "?$query" } else { '' }
    $parts += ('p=$(printf %s {0}|base64 -d;echo x);p=${{p%x}}' -f [Convert]::ToBase64String([Text.Encoding]::UTF8.GetBytes("mailto:$first")))
    $parts += $(if ($tail) { ('q=$(printf %s {0}|base64 -d;echo x);q=${{q%x}}' -f [Convert]::ToBase64String([Text.Encoding]::UTF8.GetBytes($tail))) } else { 'q=' })
    # The addresses qa1@example.com ... qa<made>@example.com, comma-separated, after -To when there is one.
    $parts += "r=;i=1;while [ `$i -le $made ];do r=`$r`${r:+,}qa`$i@example.com;i=`$((i+1));done"
    $parts += $(if ($hasTo) { 'u=$p${r:+,}$r$q' } else { 'u=$p$r$q' })
    $made_list = (@(1..$made | Where-Object { $made -gt 0 } | ForEach-Object { "qa$_@example.com" }) -join ',')
    $want = ("mailto:$first" + $(if ($hasTo -and $made -gt 0) { ',' } else { '' }) + $made_list + $tail).Length
    $what = "a link with $n recipient(s)"
}
# The link the device built must be exactly the one asked for (#3080 review): if `yes`, `head`, `tr` or `base64` is
# missing or fails on the image, the link comes out short and the app would see a different case. Then it stops before
# `am`, and the Error line below makes it exit 1. No double quote: Windows PowerShell passes one to adb.exe unescaped,
# which would split the command into several arguments (set -f;IFS= keep the unquoted words as they are).
$parts += "[ `${#u} -eq $want ]||{ echo Error: the device built `${#u} characters, not $want;exit 1;}"
$deviceCommand = (($parts + "am start -a android.intent.action.VIEW -d `$u -p $QaPackage") -join ';')

$dev = Resolve-QaDevice $Serial $Config

$r = Invoke-Adb $dev @('shell', $deviceCommand) -KeepErr
$out = "$($r.Out)".Trim()
if ($r.Code -ne 0 -or $out -notmatch 'Starting:' -or $out -match '(?i)\bError\b|Exception|unable to resolve') {
    Write-Output "qa/mailto: the link was not started on $dev (adb exit $($r.Code)): $out"
    exit 1
}
Write-Output "qa/mailto: sent $what to $QaPackage on $dev"
exit 0
