<#
.SYNOPSIS
Tests the QA helpers (#722) against a fake adb: the emulator-only guard every helper has, foreground.ps1 and modes.ps1.

.DESCRIPTION
One of five parts of the former qa-helpers.test.ps1 (#3095); the shared fakes are in qa-helpers.fakes.ps1.

.EXAMPLE
scripts/fleet/qa-helpers-device.test.ps1
Prints one line per check and exits 0, or 1 when any check failed.
#>
. (Join-Path $PSScriptRoot 'qa-helpers.fakes.ps1')

# ---- device.ps1 and the guard in every helper
$r = Run 'device.ps1' @('-Serial', $S)
CheckRun $r ($r.Code -eq 0 -and $r.Out.Trim() -eq $S) 'device.ps1 accepts a remote emulator by its qemu property and prints the serial'
$r = Run 'device.ps1' @('-Serial', 'emulator-5554') @{ FAKE_PHONE = '1' }
CheckRun $r ($r.Code -eq 2 -and $r.Out -match 'not an emulator') 'device.ps1 refuses a device without qemu=1, whatever its serial looks like'
$helpers = @(
    @{ File = 'foreground.ps1'; Args = @('-Serial', $S) },
    @{ File = 'modes.ps1'; Args = @('-Serial', $S, '-Shot', 'inbox', '-OutDir', (Join-Path $dir 'phone-out')) },
    @{ File = 'install-pr.ps1'; Args = @('-Serial', $S, '-Pr', '5', '-ApkDir', (Join-Path $dir 'phone-apk')) },
    @{ File = 'install-main.ps1'; Args = @('-Serial', $S, '-ApkDir', (Join-Path $dir 'phone-apk2')) },
    @{ File = 'teardown.ps1'; Args = @('-Serial', $S) },
    @{ File = 'lock.ps1'; Args = @('-Serial', $S, '-Set') },
    @{ File = 'language.ps1'; Args = @('-Serial', $S, '-Set', 'ar') },
    @{ File = 'share.ps1'; Args = @('-Serial', $S, '-Text', 'hi') },
    @{ File = 'mailto.ps1'; Args = @('-Serial', $S, '-Length', '65537') },
    @{ File = 'navmode.ps1'; Args = @('-Serial', $S, '-Mode', 'threebutton') }
)
foreach ($h in $helpers) {
    $r = Run $h.File $h.Args @{ FAKE_PHONE = '1'; FAKE_HEAD = $sha; FAKE_RUN_SHA = $sha }
    $calls = @($r.Log | Where-Object { $_ -match '^adb ' })
    $allowed = @($calls | Where-Object { $_ -match 'get-state$|getprop ro\.(kernel|boot)\.qemu$' })
    CheckRun $r ($r.Code -eq 2 -and $calls.Count -eq $allowed.Count -and $calls.Count -gt 0 -and @($r.Log | Where-Object { $_ -match '^gh ' }).Count -eq 0) "$($h.File) refuses a phone after the state and qemu checks only, before any gh or other adb call"
}

$r = Run 'device.ps1' @('-Serial', '-d')
CheckRun $r ($r.Code -eq 2 -and @($r.Log | Where-Object { $_ -match '^adb' }).Count -eq 0) 'device.ps1 refuses a serial that starts with a dash (adb would read it as an option)'

# ---- foreground.ps1
$r = Run 'foreground.ps1' @('-Serial', $S)
CheckRun $r ($r.Code -eq 0 -and $r.Out -match 'has the focus') 'foreground.ps1 passes when the debug app has the focus'
$r = Run 'foreground.ps1' @('-Serial', $S) @{ FAKE_FOCUS = 'Window{1a2b u0 com.example.other/com.example.Main}' }
CheckRun $r ($r.Code -eq 1 -and $r.Out -match 'not in the foreground') 'foreground.ps1 exits 1 when another app has the focus'
$r = Run 'foreground.ps1' @('-Serial', $S) @{ FAKE_FOCUS = 'Window{1a2b u0 app.mailcrane.debug.evil/app.mailcrane.Main}' }
CheckRun $r ($r.Code -eq 1) 'foreground.ps1 does not take a package that only starts with the debug package name'

# ---- modes.ps1
$out1 = Join-Path $dir 'modes1'
$r = Run 'modes.ps1' @('-Serial', $S, '-Shot', 'inbox', '-OutDir', $out1) @{ FAKE_NIGHT0 = 'yes'; FAKE_SCALE0 = '1.15' }
$sets = @($r.Log | Where-Object { $_ -match 'uimode night (yes|no|auto)$|put system font_scale' })
CheckRun $r ($r.Code -eq 0 -and (Test-Path (Join-Path $out1 'inbox-light.png')) -and (Test-Path (Join-Path $out1 'inbox-dark.png')) -and (Test-Path (Join-Path $out1 'inbox-font-1.3.png'))) 'modes.ps1 saves the light, dark and font-1.3 screenshots'
Check ($r.Log -contains "adb -s $S shell settings put system font_scale 1.3" -and $r.Log -contains "adb -s $S shell cmd uimode night yes") 'modes.ps1 sets font scale 1.3 and night mode yes'
Check ($sets[-2] -match 'uimode night yes$' -and $sets[-1] -match 'font_scale 1\.15$') 'modes.ps1 puts the original night mode and font scale back at the end'
$r = Run 'modes.ps1' @('-Serial', $S, '-Shot', 'inbox', '-OutDir', (Join-Path $dir 'modes2')) @{ FAKE_NIGHT0 = 'no'; FAKE_PULL_FAIL = '2' }
$sets = @($r.Log | Where-Object { $_ -match 'uimode night (yes|no|auto)$|font_scale|settings delete' })
CheckRun $r ($r.Code -eq 1 -and $r.Out -match 'dark screenshot failed') 'modes.ps1 exits 1 when a screenshot fails'
Check ($sets[-2] -match 'uimode night no$' -and $sets[-1] -match 'settings delete system font_scale$') 'modes.ps1 restores night mode and deletes the font scale it set, though a screenshot failed (try/finally)'
Check (-not ($r.Log -match 'font-1\.3')) 'modes.ps1 stops at the failure'
$r = Run 'modes.ps1' @('-Serial', $S, '-Shot', 'inbox', '-OutDir', (Join-Path $dir 'modes3')) @{ FAKE_FOCUS = 'Window{1 u0 com.android.launcher/com.android.Main}' }
$sets = @($r.Log | Where-Object { $_ -match 'uimode night (yes|no|auto)$|font_scale|settings delete' })
CheckRun $r ($r.Code -eq 1 -and -not ($r.Log -match 'screencap') -and $sets[-1] -match 'settings delete system font_scale$') 'modes.ps1 takes no screenshot of another app, and still restores'
# A value that can't be read exactly is not written back (#2125 review): custom night mode, failed font read.
$r = Run 'modes.ps1' @('-Serial', $S, '-Shot', 'inbox', '-OutDir', (Join-Path $dir 'modes5')) @{ FAKE_NIGHT0 = 'custom'; FAKE_SCALE0 = '1.15' }
$nights = @($r.Log | Where-Object { $_ -match 'uimode night (yes|no|auto)$' })
CheckRun $r ($r.Code -eq 1 -and $nights.Count -eq 3 -and $r.Out -match 'night mode not restored' -and $r.Out -match 'font scale restored to 1\.15' -and ($r.Log[-1] -match 'font_scale 1\.15$')) 'modes.ps1 does not write back a night mode it read as custom, warns and exits 1, and still restores the font scale'
$r = Run 'modes.ps1' @('-Serial', $S, '-Shot', 'inbox', '-OutDir', (Join-Path $dir 'modes6')) @{ FAKE_NIGHT0 = 'auto'; FAKE_FAIL = 'settings get system font_scale' }
$scales = @($r.Log | Where-Object { $_ -match 'font_scale' -and $_ -notmatch 'settings get' })
CheckRun $r ($r.Code -eq 1 -and $scales.Count -eq 3 -and -not ($r.Log -match 'settings delete') -and $r.Out -match 'font scale not restored' -and $r.Log[-1] -match 'uimode night auto$') 'modes.ps1 neither deletes nor sets a font scale it could not read, warns and exits 1'
$r = Run 'modes.ps1' @('-Serial', $S, '-Shot', 'inbox', '-OutDir', (Join-Path $dir 'modes8')) @{ FAKE_NIGHT0 = 'auto'; FAKE_SCALE0 = '1.15'; FAKE_NOTICE = '1' }
CheckRun $r ($r.Code -eq 0 -and $r.Log[-2] -match 'uimode night auto$' -and $r.Log[-1] -match 'font_scale 1\.15$') 'modes.ps1 reads the night mode and font scale past a stray output line'
# A failed restore is reported, not called restored (#2125 review).
$r = Run 'modes.ps1' @('-Serial', $S, '-Shot', 'inbox', '-OutDir', (Join-Path $dir 'modes7')) @{ FAKE_NIGHT0 = 'auto'; FAKE_SCALE0 = '1.15'; FAKE_FAIL = 'uimode night auto$|font_scale 1\.15$' }
CheckRun $r ($r.Code -eq 1 -and $r.Out -match 'night mode NOT restored to auto' -and $r.Out -match 'font scale NOT restored to 1\.15' -and $r.Out -notmatch '(mode|scale) restored to') 'modes.ps1 exits 1 and names each restore that failed'
$r = Run 'modes.ps1' @('-Serial', $S, '-Shot', '../x', '-OutDir', (Join-Path $dir 'modes4'))
CheckRun $r ($r.Code -eq 2 -and @($r.Log | Where-Object { $_ -match '^adb' }).Count -eq 0) 'modes.ps1 refuses a shot name with a path in it before any adb call'


Complete-QaTest
