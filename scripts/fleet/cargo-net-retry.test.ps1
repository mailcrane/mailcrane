<#
.SYNOPSIS
Checks that both cargo config files keep the crates.io retry settings and the xtask alias (#2839).
.DESCRIPTION
crates.io 429s and slow replies fail Rust CI jobs that a retry would save. `.cargo/config.toml` (repo root) and
`core/.cargo/config.toml` (Cargo reads whichever lies above its working directory) must each set `[net] retry`
to at least 10 and `[http] timeout` to at least 60, and keep their `xtask` alias. A file test: no cargo runs.
.EXAMPLE
scripts/fleet/cargo-net-retry.test.ps1
Prints "ok" and exits 0, or the failed checks and exits 1.
#>
$ErrorActionPreference = 'Stop'
$failed = 0
function Check([bool] $Ok, [string] $What) {
    if ($Ok) { return }
    Write-Host "FAIL: $What" -ForegroundColor Red
    $script:failed++
}
function Get-TomlInt([string] $Text, [string] $Table, [string] $Key) {
    $m = [regex]::Match($Text, '(?ms)^\[' + [regex]::Escape($Table) + '\]\s*$(.*?)(?=^\[|\z)')
    if (-not $m.Success) { return $null }
    $k = [regex]::Match($m.Groups[1].Value, '(?m)^\s*' + [regex]::Escape($Key) + '\s*=\s*(\d+)\s*(#.*)?$')
    if (-not $k.Success) { return $null }
    return [int] $k.Groups[1].Value
}
$root = (Resolve-Path (Join-Path $PSScriptRoot '..\..')).Path

# The parser itself: a commented-out or other-table value must not count.
$sample = "[alias]`nxtask = ""x""`n# retry = 10`n[net]`nretry = 7 # why`n[http]`ntimeout = 60`n"
Check ((Get-TomlInt $sample 'net' 'retry') -eq 7) 'parser reads [net] retry with a trailing comment'
Check ((Get-TomlInt $sample 'http' 'timeout') -eq 60) 'parser reads [http] timeout'
Check ($null -eq (Get-TomlInt $sample 'alias' 'retry')) 'parser ignores a commented-out key'
Check ($null -eq (Get-TomlInt "[net]`nretry = 3`n" 'http' 'timeout')) 'parser finds no key in a missing table'

foreach ($rel in '.cargo/config.toml', 'core/.cargo/config.toml') {
    $path = Join-Path $root $rel
    Check (Test-Path $path) "$rel exists"
    if (-not (Test-Path $path)) { continue }
    $text = [IO.File]::ReadAllText($path) -replace "`r", ''
    $retry = Get-TomlInt $text 'net' 'retry'
    $timeout = Get-TomlInt $text 'http' 'timeout'
    Check ($null -ne $retry -and $retry -ge 10) "$rel sets [net] retry to at least 10 (found: $retry)"
    Check ($null -ne $timeout -and $timeout -ge 60) "$rel sets [http] timeout to at least 60 (found: $timeout)"
    Check ($text -match '(?m)^\[alias\]\s*\n\s*xtask\s*=') "$rel keeps the xtask alias"
}
if ($failed) { Write-Host "$failed check(s) failed" -ForegroundColor Red; exit 1 }
Write-Host 'ok'
