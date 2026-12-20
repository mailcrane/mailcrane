<#
.SYNOPSIS
Which open fleet PRs touch the same files (#647, #474 rules 73-74). Read-only.

.DESCRIPTION
The lead runs it before dispatch, so an issue goes to the seat whose open PR
already holds its files (or waits), instead of drifting into a conflict.

With no argument it prints the hot-file table: every file that two or more
open fleet PRs change, with those PRs and their owners.

With -Issue, -Branch or -Files it prints, for those files, the open fleet PRs
that change them and their owners:
  -Issue <n>     the file paths named in the issue's body and comments (its
                 spec's "Files" section);
  -Branch <name> the files the branch changes since it left origin/main;
  -Files <path>  the paths given.

The owner is the seat that signed the PR's first seat comment
(**mailbot.devN:** or **mailbot.docs:**), or "?" if none has.

The `gh` it runs can be swapped for a fake through $env:OVERLAP_PS1_GH (a
script path), which is how overlap.test.ps1 checks it.

.EXAMPLE
scripts/fleet/overlap.ps1
scripts/fleet/overlap.ps1 -Issue 593
scripts/fleet/overlap.ps1 -Files android/app/src/main/java/app/mailcrane/settings/RulesScreen.kt,docs/fleet.md
#>
[CmdletBinding(PositionalBinding = $false)]
param(
    [int] $Issue,
    [string] $Branch,
    # Several paths separated by commas: -Files a.kt,b.kt
    [string[]] $Files,
    [string] $Repo = 'mailcrane/mailcrane'
)

# Not 'Stop': in Windows PowerShell that turns any stderr line from gh into a
# terminating error. Exit codes are checked instead.

$gh = if ($env:OVERLAP_PS1_GH) { $env:OVERLAP_PS1_GH } else { 'gh' }

function Exit-Error([string] $Why) {
    Write-Output "overlap: error: $Why"
    exit 1
}

. (Join-Path $PSScriptRoot 'gh-call.ps1')   # Enter-GhUtf8 (#2603)
function Invoke-GhJson([string[]] $Arguments) {
    # gh's stderr (hints, warnings) isn't data.
    $savedEnc = Enter-GhUtf8
    try { $out = & $gh @Arguments 2>$null; $code = $LASTEXITCODE } finally { Exit-GhUtf8 $savedEnc }
    if ($code -ne 0) { Exit-Error "gh $($Arguments -join ' ') failed" }
    $text = ($out | Out-String).Trim()
    if (-not $text) { return @() }
    $parsed = ConvertFrom-Json $text
    # Windows PowerShell hands back a JSON array as one object: unroll it.
    if ($parsed -is [array]) { return $parsed | ForEach-Object { $_ } }
    return $parsed
}

# File paths from free text (a spec): dir/file.ext, or a bare file.ext (matched by name, below).
function Get-PathsIn([string] $Text) {
    $found = [regex]::Matches($Text, '(?<![\w/.-])(?:[\w.-]+/)*[\w-][\w.-]*\.(?:kts?|rs|sql|ya?ml|md|ps1|sh|xml|toml|json|py|eml)\b')
    return @($found | ForEach-Object { $_.Value.TrimStart('./') } | Sort-Object -Unique)
}

# The open-PR files [Path] means: itself, or for a bare name every file of that name.
function Resolve-OpenPath([string] $Path) {
    if ($Path.Contains('/')) { return @($Path) | Where-Object { $byFile.ContainsKey($_) } }
    return @($byFile.Keys | Where-Object { $_ -eq $Path -or $_.EndsWith("/$Path") })
}

$prs = @(Invoke-GhJson @('pr', 'list', '--repo', $Repo, '--label', 'fleet', '--state', 'open', '--limit', '100',
        '--json', 'number,title,files,changedFiles'))

# gh lists at most 100 files per PR (#2436): for a PR with more, the full list comes from the REST API
# (Resolve-PrFiles, queued-rules.ps1; a renamed file's old path counts). A failed read keeps the first 100 and says so.
. (Join-Path $PSScriptRoot 'queued-rules.ps1')
function Invoke-Gh([string[]] $Arguments) {
    # gh's output is UTF-8; read it as such (#2603).
    $savedEnc = Enter-GhUtf8
    try { $out = & $gh @Arguments 2>$null; $code = $LASTEXITCODE } finally { Exit-GhUtf8 $savedEnc }
    if ($code -ne 0) { return $null }
    return ($out -join "`n")
}
foreach ($pr in $prs) {
    $listed = @($pr.files | ForEach-Object { "$($_.path)" } | Where-Object { $_ })
    $total = if ($null -ne $pr.PSObject.Properties['changedFiles']) { [int]$pr.changedFiles } else { $listed.Count }
    if ($total -le $listed.Count) { continue }
    $resolved = Resolve-PrFiles $Repo ([int]$pr.number) $listed $total
    if ($resolved.Full) {
        $pr.files = @(@($resolved.Files) + @($resolved.Previous) | ForEach-Object { [pscustomobject]@{ path = $_ } })
    } else {
        Write-Output "overlap: note: #$($pr.number)'s file list is cut short (the full list couldn't be read): overlaps past its first $($listed.Count) files aren't shown."
    }
}

# File -> the PR numbers that change it.
$byFile = @{}
foreach ($pr in $prs) {
    foreach ($f in @($pr.files)) {
        if (-not $f.path) { continue }
        if (-not $byFile.ContainsKey($f.path)) { $byFile[$f.path] = [System.Collections.Generic.List[int]]::new() }
        $byFile[$f.path].Add([int]$pr.number)
    }
}

$owners = @{}
function Get-Owner([int] $Number) {
    if ($owners.ContainsKey($Number)) { return $owners[$Number] }
    # Conversation comments and review-thread replies (a seat often signs only the latter), oldest first.
    $view = Invoke-GhJson @('pr', 'view', "$Number", '--repo', $Repo, '--json', 'comments')
    $thread = @(Invoke-GhJson @('api', "repos/$Repo/pulls/$Number/comments?per_page=100"))
    $all = @(@($view.comments | ForEach-Object { [pscustomobject]@{ at = "$($_.createdAt)"; body = "$($_.body)" } }) +
        @($thread | ForEach-Object { [pscustomobject]@{ at = "$($_.created_at)"; body = "$($_.body)" } })) |
        Sort-Object at
    $seat = '?'
    foreach ($c in $all) {
        $m = [regex]::Match($c.body, '^\*\*(mailbot\.(?:dev\d+|docs)):\*\*')
        if ($m.Success) { $seat = $m.Groups[1].Value; break }
    }
    $owners[$Number] = $seat
    return $seat
}

function Format-Prs([int[]] $Numbers) {
    return (($Numbers | Sort-Object -Unique | ForEach-Object { "#$_ ($(Get-Owner $_))" }) -join ', ')
}

$asked = @()
if ($Issue) {
    $view = Invoke-GhJson @('issue', 'view', "$Issue", '--repo', $Repo, '--json', 'body,comments')
    $text = (@($view.body) + @($view.comments | ForEach-Object { $_.body })) -join "`n"
    $asked = Get-PathsIn $text
    if (-not $asked) { Write-Output "overlap: #$Issue names no file paths."; exit 0 }
} elseif ($Branch) {
    $asked = @(git diff --name-only "origin/main...$Branch")
    if ($LASTEXITCODE -ne 0) { Exit-Error "git diff origin/main...$Branch failed" }
} elseif ($Files) {
    # Split by hand too: through `powershell -File` a comma list arrives as one string.
    $asked = @($Files | ForEach-Object { $_ -split ',' } | Where-Object { $_ } |
            ForEach-Object { $_.Trim().Replace('\', '/').TrimStart('./') })
}

if ($asked) {
    $hits = 0
    $matched = @($asked | Sort-Object -Unique | ForEach-Object { Resolve-OpenPath $_ }) | Sort-Object -Unique
    foreach ($path in $matched) {
        Write-Output "$path  <-  $(Format-Prs $byFile[$path])"
        $hits++
    }
    if ($hits -eq 0) { Write-Output "overlap: no open fleet PR changes these $(@($asked).Count) file(s)." }
    exit 0
}

# The hot-file table: files in two or more open fleet PRs, the most shared first.
$hot = @($byFile.GetEnumerator() | Where-Object { @($_.Value | Sort-Object -Unique).Count -ge 2 } |
        Sort-Object @{ Expression = { @($_.Value | Sort-Object -Unique).Count }; Descending = $true }, Name)
if (-not $hot) { Write-Output "overlap: no file is in two or more of the $($prs.Count) open fleet PRs."; exit 0 }
Write-Output "Files in 2+ of the $($prs.Count) open fleet PRs:"
foreach ($entry in $hot) {
    $n = @($entry.Value | Sort-Object -Unique).Count
    Write-Output ("{0,2}  {1}  <-  {2}" -f $n, $entry.Name, (Format-Prs $entry.Value))
}
exit 0
