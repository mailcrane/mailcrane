<#
.SYNOPSIS
Shared by heavy.ps1 and start-fleet.ps1 (#3189): which compiler wrapper settings name a program that isn't
installed. Dot-source it; it defines functions, and runs nothing.

.DESCRIPTION
A seat started while sccache was installed keeps RUSTC_WRAPPER=sccache after it is removed, and then every
cargo run fails with "could not execute process `sccache ...`". Get-MissingRustcWrapper names each of
RUSTC_WRAPPER and CARGO_BUILD_RUSTC_WRAPPER that is set to a program neither Get-Command nor the file system
can find. Nothing is run: Get-Command only resolves the name. An empty or whitespace-only value counts as
unset. A value with arguments or quotes is checked by its whole text and by its program part (the quoted part,
or the text before the first space), and counts as installed when either is found, so a path with spaces that
isn't quoted is still found. A folder is not a program. A name with wildcard characters ([ ] * ?) is looked
up literally, as Get-Command would read it as a pattern.
#>

$RustcWrapperNames = @('RUSTC_WRAPPER', 'CARGO_BUILD_RUSTC_WRAPPER')

# Whether the program a wrapper setting names can be found. $Value is not empty.
function Test-RustcWrapperInstalled([string] $Value) {
    $v = $Value.Trim()
    $candidates = @($v)
    if ($v.StartsWith('"')) {
        $end = $v.IndexOf('"', 1)
        $candidates += $(if ($end -gt 0) { $v.Substring(1, $end - 1) } else { $v.Trim('"') })
    } else {
        $candidates += ($v -split '\s+', 2)[0]
    }
    foreach ($c in ($candidates | Where-Object { $_ } | Select-Object -Unique)) {
        try {
            if (Test-Path -LiteralPath $c -PathType Leaf -ErrorAction SilentlyContinue) { return $true }
            if ([Management.Automation.WildcardPattern]::ContainsWildcardCharacters($c)) {
                # Get-Command would read [ ] * ? as a pattern: look the name up literally instead.
                if (Test-LiteralProgramOnPath $c) { return $true }
            } elseif (Get-Command -Name $c -CommandType Application -ErrorAction SilentlyContinue | Select-Object -First 1) {
                return $true
            }
        } catch { }
    }
    return $false
}

# A name with wildcard characters, looked up as Windows would: as a path (with each PATHEXT extension) when it
# has a folder, else in each PATH folder.
function Test-LiteralProgramOnPath([string] $Name) {
    $exts = @('') + @("$env:PATHEXT" -split ';' | Where-Object { $_ })
    $dirs = if ($Name -match '[\\/]') { @('') } else { @("$env:PATH" -split ';' | Where-Object { $_ }) }
    foreach ($d in $dirs) {
        foreach ($x in $exts) {
            $p = if ($d) { Join-Path $d "$Name$x" } else { "$Name$x" }
            if (Test-Path -LiteralPath $p -PathType Leaf -ErrorAction SilentlyContinue) { return $true }
        }
    }
    return $false
}

# The names of the wrapper settings in this process's environment that name a program that isn't installed.
function Get-MissingRustcWrapper {
    foreach ($name in $RustcWrapperNames) {
        $value = [Environment]::GetEnvironmentVariable($name)
        if ("$value".Trim() -and -not (Test-RustcWrapperInstalled $value)) { $name }
    }
}

# A value as it can be printed: control characters (an ANSI escape's ESC among them), format characters (bidi
# overrides, zero-width ones) and line or paragraph separators become '?'.
function ConvertTo-PrintableWrapper([string] $Value) {
    return ($Value -replace '[\p{Cc}\p{Cf}\p{Zl}\p{Zp}]', '?')
}
