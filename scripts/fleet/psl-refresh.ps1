<#
.SYNOPSIS
Refreshes the vendored Public Suffix List and its test file (#1263).

.DESCRIPTION
Downloads public_suffix_list.dat from publicsuffix.org, reads the COMMIT line in its header, and downloads
tests/test_psl.txt from the list's GitHub repository at that same commit. They're written over
core/crates/mailcrane-mime/data/public_suffix_list.dat and data/test_psl.txt: the test file verbatim, the list
with its licence header, section markers and rules verbatim and its other comments dropped, as they name the
submitters with their addresses (AGENTS.md 4.1). Refuses a list whose VERSION is older than the vendored one.

Run by hand at dev time only, then review the diff and open a PR. Neither the app nor CI ever runs it:
nothing is fetched at run time (ADR 0006).

.EXAMPLE
scripts/fleet/psl-refresh.ps1
#>
[CmdletBinding()]
param()

$ErrorActionPreference = 'Stop'
$data = Join-Path $PSScriptRoot '..\..\core\crates\mailcrane-mime\data'
$listPath = Join-Path $data 'public_suffix_list.dat'
$testPath = Join-Path $data 'test_psl.txt'

function Get-Text([string]$Url) {
    $r = Invoke-WebRequest -Uri $Url -UseBasicParsing
    # Content is a string for text responses; keep it byte-exact as UTF-8.
    if ($r.Content -is [byte[]]) { return [Text.Encoding]::UTF8.GetString($r.Content) }
    return [Text.Encoding]::UTF8.GetString($r.RawContentStream.ToArray())
}

function Get-Header([string]$Text, [string]$Key) {
    $m = [regex]::Match($Text, "(?m)^// ${Key}: (\S+)")
    if (-not $m.Success) { throw "the list has no $Key line" }
    return $m.Groups[1].Value
}

$list = Get-Text 'https://publicsuffix.org/list/public_suffix_list.dat'
$version = Get-Header $list 'VERSION'
$commit = Get-Header $list 'COMMIT'
if ($commit -notmatch '^[0-9a-f]{40}$') { throw "unexpected COMMIT line: $commit" }

if (Test-Path $listPath) {
    $old = Get-Header ([IO.File]::ReadAllText($listPath)) 'VERSION'
    if ([string]::CompareOrdinal($version, $old) -lt 0) {
        throw "downloaded VERSION $version is older than the vendored $old"
    }
}

$tests = Get-Text "https://raw.githubusercontent.com/publicsuffix/list/$commit/tests/test_psl.txt"

# Keep the licence header (up to the first section marker), the section markers and every rule verbatim, and
# drop the other comments: they name the submitters with their addresses, and no real personal data goes in
# the repository (AGENTS.md 4.1, #1259 review).
$lines = $list -split "`n" | ForEach-Object { $_.TrimEnd("`r") }
$first = [Array]::FindIndex($lines, [Predicate[string]] { param($l) $l -like '// ===BEGIN ICANN DOMAINS===*' })
if ($first -lt 0) { throw 'the list has no ICANN section marker' }
$header = $lines[0..($first - 1)]
if ($header -match '@') { throw 'the header has an address in it; check it by hand' }
$kept = New-Object Collections.Generic.List[string]
$kept.AddRange([string[]]$header)
$kept.Add('// mailcrane: the rules and section markers below are verbatim; the other comments, which name')
$kept.Add('// the submitters, are dropped (scripts/fleet/psl-refresh.ps1, AGENTS.md 4.1).')
$kept.Add('')
foreach ($l in $lines[$first..($lines.Length - 1)]) {
    if ($l -match '^// ===(BEGIN|END) (ICANN|PRIVATE) DOMAINS===$') { $kept.Add($l); continue }
    if ($l.Trim() -eq '' -or $l.StartsWith('//')) { continue }
    $kept.Add($l)
}
$list = ($kept -join "`n") + "`n"
if (($kept | Where-Object { -not $_.StartsWith('//') }) -match '@') { throw 'a rule line has an @ in it' }

$utf8 = New-Object Text.UTF8Encoding $false
[IO.File]::WriteAllText($listPath, $list, $utf8)
[IO.File]::WriteAllText($testPath, $tests, $utf8)
"psl-refresh: VERSION $version, COMMIT $commit"
