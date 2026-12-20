<#
.SYNOPSIS
Checks the file, line and symbol references in a spec (or a docs file) against a git ref (#733). Read-only.

.DESCRIPTION
Specs cite code as `path ~line`, `path:line` and `` `fn name` ``; after a few merges those have moved or been
renamed. This reads the spec (the latest comment by the fleet account that carries the spec marker, the rule
spec-lint.ps1 uses, or a file with -Path) and prints one row per reference:
  OK        the file exists; with a line and a name, the name is within 30 lines of it
  MOVED     the name is elsewhere in the same file or the repository (old place -> new place)
  RENAMED?  the name is gone but definitions near the cited line exist (candidates listed)
  MISSING   the file doesn't exist, or the name is nowhere
A reference is a file name with a known extension (`core/x/y.rs`, or a bare name that matches one file in the
tree), an optional `:<line>` or `~<line>`, and a name after it. URLs and #123 numbers are not paths. A bare
name that matches no file or several is skipped. Exit 1 when any row is MISSING or the issue has no spec, 2 when GitHub or the ref can't be
read. Names go to `git grep -F` as arguments, never to a shell or a regex.

Should spec-lint.ps1 call it? Not yet: spec-lint checks the shape of a spec before it is posted, when a cited
file can be one the spec asks to create, so a MISSING there would be noise. Run it by hand when starting an
issue, and in the spec seat's drift check.

.PARAMETER Issue
The issue whose spec to read (two `gh` calls). Not needed with -Path.

.PARAMETER Path
A file to read instead (for example docs/fleet.md): its paths are checked.

.PARAMETER Repo
The GitHub repository for -Issue.

.PARAMETER Ref
The git ref to check against. Default origin/main.

.PARAMETER Root
The repository. Default: this checkout.

.NOTES
For the tests: SPEC_REFS_GH swaps gh for a fake script.
#>
param(
    [int] $Issue = 0,
    [string] $Path = '',
    [string] $Repo = 'mailcrane/mailcrane',
    [string] $Ref = 'origin/main',
    [string] $Root = (Split-Path -Parent (Split-Path -Parent $PSScriptRoot))
)
. (Join-Path $PSScriptRoot 'gh-call.ps1')
$gh = if ($env:SPEC_REFS_GH) { $env:SPEC_REFS_GH } else { 'gh' }
if (-not $Issue -and -not $Path) { Write-Output 'spec-refs: give -Issue or -Path'; exit 2 }

if ($Path) {
    if (-not (Test-Path -LiteralPath $Path)) { Write-Output "spec-refs: can't read $Path"; exit 2 }
    $text = Get-Content -Raw -LiteralPath $Path
} else {
    . (Join-Path $PSScriptRoot 'spec-text.ps1')
    $ghEnc = Enter-GhUtf8; try { $meOut = & $gh api user --jq '.login' 2>$null; $code = $LASTEXITCODE } finally { Exit-GhUtf8 $ghEnc }
    $me = "$meOut".Trim()
    if ($code -ne 0 -or -not $me) { Write-Output "spec-refs: #${Issue}: can't read GitHub"; exit 2 }
    $ghEnc = Enter-GhUtf8; try { $raw = & $gh issue view $Issue --repo $Repo --json 'comments,body,author' 2>$null; $code = $LASTEXITCODE } finally { Exit-GhUtf8 $ghEnc }
    if ($code -ne 0 -or -not "$raw".Trim()) { Write-Output "spec-refs: #${Issue}: can't read GitHub"; exit 2 }
    $data = ("$($raw -join "`n")" | ConvertFrom-Json)
    $text = $null
    foreach ($c in @($data.comments)) { if ($c.author.login -eq $me -and (Test-SpecText "$($c.body)")) { $text = "$($c.body)" } }
    if (-not $text -and $data.author.login -eq $me -and (Test-SpecText "$($data.body)")) { $text = "$($data.body)" }
    if (-not $text) { Write-Output "spec-refs: #${Issue}: no spec found"; exit 1 }
}

function Invoke-Git { & git -C $Root @args 2>$null }
$tree = @(Invoke-Git ls-tree -r --name-only $Ref)
if ($LASTEXITCODE -ne 0 -or $tree.Count -eq 0) { Write-Output "spec-refs: can't read $Ref in $Root"; exit 2 }
$def = '(?:fn|const|static|class|struct|enum|trait|object|interface|val|var|fun|type)\s+([A-Za-z_]\w*)'
$exts = 'rs|kts|kt|ps1|md|yml|yaml|toml|json|xml|sh|py|gradle'
$fileRe = "(?<![\w/.:@-])([\w.-]+(?:/[\w.-]+)*\.(?:$exts)(?!\w))(?:\s*[:~]\s*(\d+))?(?:\s+(``?)(?:(?:fn|const|class|val|fun|struct|enum|trait)\s+)?([A-Za-z_]\w{3,}))?"
$stop = '^(the|and|that|this|with|from|line|file|for|says|which|when|only|then|into|not|are|was|but|has|its)$'

$rows = New-Object Collections.Generic.List[object]
$seen = @{}
function Add-Row([string] $Status, [string] $What, [string] $Detail) {
    if ($seen["$Status $What"]) { return }
    $seen["$Status $What"] = $true
    $rows.Add([pscustomobject]@{ Status = $Status; Ref = $What; Detail = $Detail })
}

foreach ($line in ($text -split "`r?`n")) {
    foreach ($m in [regex]::Matches($line, $fileRe)) {
        $file = $m.Groups[1].Value
        $at = if ($m.Groups[2].Success) { [int]$m.Groups[2].Value } else { 0 }
        $name = if ($m.Groups[4].Success -and $m.Groups[4].Value -notmatch $stop) { $m.Groups[4].Value } else { '' }
        # Without backticks only an identifier-looking word counts (snake_case or camelCase), not prose like "returns early".
        if ($name -and -not $m.Groups[3].Value -and $name -cnotmatch '_|[a-z][A-Z]') { $name = '' }
        $file = $file -replace '^(\.\.?/)+', ''
        $paths = @($tree | Where-Object { $_ -eq $file })
        if ($paths.Count -eq 0 -and -not $file.Contains('/')) {
            $paths = @($tree | Where-Object { $_ -like "*/$file" })
            if ($paths.Count -ne 1) { continue }   # several files, or a bare word like docs.rs: not a reference
        }
        $what = "$file$(if ($at) { ":$at" })$(if ($name) { " $name" })"
        if ($paths.Count -eq 0) { Add-Row 'MISSING' $what 'no such file'; continue }
        $p = $paths[0]
        if (-not $name) { Add-Row 'OK' $what ''; continue }
        $src = @(Invoke-Git show "${Ref}:$p")
        if ($src.Count -eq 0) { Add-Row 'MISSING' $what 'file is empty'; continue }
        $word = '(?<!\w)' + [regex]::Escape($name) + '(?!\w)'
        # No line: the name may be anywhere in the file.
        if ($at) { $lo = [Math]::Max(1, $at - 30); $hi = [Math]::Min($src.Count, $at + 30) } else { $lo = 1; $hi = $src.Count }
        if (@($lo..$hi | Where-Object { $src[$_ - 1] -match $word }).Count -gt 0) { Add-Row 'OK' $what ''; continue }
        $inFile = @(1..$src.Count | Where-Object { $src[$_ - 1] -match $word })
        if ($inFile.Count -gt 0) { Add-Row 'MOVED' $what "line $at -> $($inFile[0])"; continue }
        $hit = @(Invoke-Git grep -n -F -w -e $name $Ref -- . | Select-Object -First 1)
        if ($hit.Count -gt 0 -and "$($hit[0])" -match "^$([regex]::Escape($Ref)):([^:]+):(\d+):") { Add-Row 'MOVED' $what "now $($Matches[1]):$($Matches[2])"; continue }
        $near = New-Object Collections.Generic.List[string]
        foreach ($i in $lo..$hi) { if ($i -le $src.Count -and $src[$i - 1] -match $def) { $near.Add("$($Matches[1]) (line $i)") } }
        if ($near.Count -gt 0) { Add-Row 'RENAMED?' $what ("candidates near line ${at}: " + (@($near | Select-Object -First 4) -join ', ')) }
        else { Add-Row 'MISSING' $what 'name not found' }
    }
}

if ($rows.Count -eq 0) { Write-Output 'spec-refs: no references found'; exit 0 }
foreach ($r in $rows) { Write-Output ('{0,-9} {1}{2}' -f $r.Status, $r.Ref, $(if ($r.Detail) { "  [$($r.Detail)]" } else { '' })) }
$missing = @($rows | Where-Object { $_.Status -eq 'MISSING' }).Count
Write-Output "spec-refs: $($rows.Count) reference(s), $missing missing"
if ($missing -gt 0) { exit 1 }
exit 0
