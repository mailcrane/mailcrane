<#
.SYNOPSIS
Sets the debug app's language on the emulator (per-app, not the system language) and puts the original back, for RTL and locale cases (#3034).

.DESCRIPTION
    scripts/fleet/qa/language.ps1 -Set <BCP-47 tag, e.g. ar or ar-EG> [-Serial <adb serial>] [-Config <emulators.json>]
    scripts/fleet/qa/language.ps1 -Restore                              [-Serial <adb serial>] [-Config <emulators.json>]
    scripts/fleet/qa/language.ps1 -Clear                                (the same as -Restore)

THE METHOD, named in every output line: the per-app locale route, `adb shell cmd locale set-app-locales app.mailcrane.debug
--locales <tag>` (and `cmd locale get-app-locales app.mailcrane.debug` to read it). It changes the language AND the layout
direction of the debug app only (an Arabic tag gives right-to-left rows); it is NOT the system language and the rest of the
emulator (Settings, the keyboard, the status bar) stays as it was. The system route (`adb root` and `setprop persist.sys.locale`)
is not used: it needs root on the emulator, which the maintainer has not approved. Android 13 or newer is needed (the
`cmd locale` service).

-Set: validates the tag, refuses a phone (exit 2, common.ps1), reads the app's current locales and prints them as the
previous language, saves them (once: a second -Set while a saved original exists keeps the first one, so -Restore goes back
to the real original), sets the tag, then reads it back, polling up to 5 times (QA_SETTLE_MS apart, default 500) until
`get-app-locales` shows the tag. Exit 0 when it shows it; exit 1, with the output, when it never does.
-Restore (or -Clear): sets the saved original back (no --locales at all when the app had none, which clears the per-app
list), reads it back, deletes the saved original, exit 0. Exit 1 when there is nothing saved, when the original could not
be read before the change (it warns and leaves the language as it is: a guess is never written, as modes.ps1 does), or when
the read-back does not show the original. The original is saved BEFORE the change, so a Ctrl+C or a crash between -Set and
-Restore still leaves -Restore able to work. Saved in $env:QA_LANG_STATE_DIR (the temp folder by default) per serial.

The saved original is kept by a second -Set (it says so); if a session died and the language was then changed by hand, run
-Restore first so the next -Set saves the real current one. Android may canonicalise a tag when it reads it back (he as
iw, id as in, or an added script subtag), which the check allows for.

The tag must match ^[A-Za-z]{2,3}(-[A-Za-z0-9]{2,8})*$; anything else (spaces, `;`, `ar_EG`, empty, over 100 characters)
is refused with exit 2 before any adb call, as are neither or both of -Set and -Restore/-Clear.

Wording read: AOSP LocaleManagerShellCommand prints `Locales for <package> for user <id> are [<tags>]` for get-app-locales
(an empty list is `[]`); no emulator run was available, so the match is loose: `are [<list>]` anywhere in the output, any case.
Exit 0: done and read back. Exit 1: failed or not confirmed. Exit 2: refused.
#>
param([string] $Set, [switch] $Restore, [switch] $Clear, [string] $Serial, [string] $Config)
$ErrorActionPreference = 'Stop'
$QaName = 'qa/language'
. (Join-Path $PSScriptRoot 'common.ps1')
$setGiven = $PSBoundParameters.ContainsKey('Set')
$restoring = $Restore -or $Clear
if ($setGiven -eq $restoring) { Exit-Refused 'give exactly one of -Set <tag> and -Restore (or -Clear).' }
if ($setGiven -and ($Set.Length -gt 100 -or $Set -cnotmatch '\A[A-Za-z]{2,3}(-[A-Za-z0-9]{2,8})*\z')) { Exit-Refused "-Set needs a BCP-47 tag such as ar or ar-EG (got '$Set')." }
$Serial = Resolve-QaDevice $Serial $Config
$method = "per-app locale (cmd locale set-app-locales $QaPackage), not the system language"
$stateDir = if ($env:QA_LANG_STATE_DIR) { $env:QA_LANG_STATE_DIR } else { [IO.Path]::GetTempPath() }
$stateFile = Join-Path $stateDir ('qa-language-' + ($Serial -replace '[^A-Za-z0-9._-]', '_') + '.txt')
$settleMs = if ($env:QA_SETTLE_MS -match '^\d+$') { [int]$env:QA_SETTLE_MS } else { 500 }

# The app's locales as a lowercase comma list ('' for none), or $null when unreadable.
function Get-AppLocales {
    $r = Invoke-Adb $Serial @('shell', 'cmd', 'locale', 'get-app-locales', $QaPackage)
    if ($r.Code -ne 0) { return $null }
    $m = [regex]::Match("$($r.Out)", '(?i)\bare\s*\[(?<l>[^\]]*)\]')
    if (-not $m.Success) { return $null }
    return (($m.Groups['l'].Value -split ',' | ForEach-Object { $_.Trim().ToLowerInvariant() } | Where-Object { $_ }) -join ',')
}
# Android canonicalises some tags (he is read back as iw, id as in, yi as ji, and a script subtag may be added), so a
# list matches when each entry is the wanted one, or the wanted one plus more subtags, after the old-code mapping.
function Test-LocaleSame([string] $Got, [string] $Want) {
    if ($Got -ceq $Want) { return $true }
    $old = @{ he = 'iw'; id = 'in'; yi = 'ji' }
    function Norm([string] $t) { $p = $t -split '-', 2; if ($old.ContainsKey($p[0])) { $p[0] = $old[$p[0]] }; return ($p -join '-') }
    $g = @($Got -split ',' | Where-Object { $_ }); $w = @($Want -split ',' | Where-Object { $_ })
    if ($g.Count -ne $w.Count) { return $false }
    for ($i = 0; $i -lt $g.Count; $i++) {
        $a = Norm $g[$i]; $b = Norm $w[$i]
        if ($a -cne $b -and -not $a.StartsWith("$b-")) { return $false }
    }
    return $true
}
# Sets the list ('' clears it) and polls the read-back; returns $true when it shows $Want.
function Set-AppLocales([string] $Tags, [string] $Want) {
    $a = @('shell', 'cmd', 'locale', 'set-app-locales', $QaPackage)
    if ($Tags) { $a += @('--locales', $Tags) }
    $r = Invoke-Adb $Serial $a
    $script:lastSet = $r
    for ($i = 0; $i -lt 5; $i++) {
        $now = Get-AppLocales
        if ($null -ne $now -and (Test-LocaleSame $now $Want)) { return $true }
        if ($settleMs -gt 0) { Start-Sleep -Milliseconds $settleMs }
    }
    return $false
}

if ($setGiven) {
    $prev = Get-AppLocales
    $kept = $null
    if (Test-Path -LiteralPath $stateFile) { $kept = ("$(Get-Content -LiteralPath $stateFile -Raw)").Trim() }
    if ($null -eq $kept -or ($kept -ceq '?' -and $null -ne $prev)) {
        # Saved before the change: '-' means the app had no per-app locale, '?' an original that could not be read.
        Set-Content -LiteralPath $stateFile -Value $(if ($null -eq $prev) { '?' } elseif ($prev) { $prev } else { '-' }) -Encoding ascii
    }
    elseif ($kept -cne '?') { Write-Output "qa/language: keeping the original saved by an earlier -Set ($(if ($kept -ceq '-') { 'none' } else { $kept })); -Restore goes back to it. If it is stale, run -Restore first." }
    if ($null -eq $prev) { Write-Output "qa/language: warning: the app's current language could not be read on $Serial; -Restore will not guess it." }
    else { Write-Output "qa/language: previous app language on ${Serial}: $(if ($prev) { $prev } else { '(none, the system default)' })" }
    if (Set-AppLocales $Set $Set.ToLowerInvariant()) { Write-Output "qa/language: app language set to $Set on $Serial, read back ($method)"; exit 0 }
    Write-Output "qa/language: the app language did not become $Set on $Serial ($method). set-app-locales said (exit $($script:lastSet.Code)): $("$($script:lastSet.Out)".Trim()); get-app-locales now says: $(Get-AppLocales)"
    exit 1
}
if (-not (Test-Path -LiteralPath $stateFile)) { Write-Output "qa/language: nothing to restore on $Serial (no saved original language; -Set was not run, or it was already restored)."; exit 1 }
$orig = ("$(Get-Content -LiteralPath $stateFile -Raw)").Trim()
if ($orig -ceq '-') { $orig = '' }
if ($orig -ceq '?') {
    Remove-Item -LiteralPath $stateFile -Force
    Write-Output "qa/language: warning: the original app language was unreadable before -Set on $Serial, so it is not restored (set it by hand); the app keeps its current language."
    exit 1
}
if (Set-AppLocales $orig $orig) {
    Remove-Item -LiteralPath $stateFile -Force
    Write-Output "qa/language: app language restored to $(if ($orig) { $orig } else { '(none, the system default)' }) on $Serial, read back ($method)"
    exit 0
}
Write-Output "qa/language: the original app language ($orig) did not come back on $Serial ($method). set-app-locales said (exit $($script:lastSet.Code)): $("$($script:lastSet.Out)".Trim()); get-app-locales now says: $(Get-AppLocales). The saved original stays in $stateFile."
exit 1
