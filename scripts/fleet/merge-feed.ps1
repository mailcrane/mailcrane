<#
.SYNOPSIS
For each merge on main since a point, lists the open issues whose text mentions a file that merge changed,
and the issues it unblocks (#720), so the spec seat checks only the specs a merge can have made stale.

.DESCRIPTION
1. Lists the commits on main's first-parent line since -Since (a SHA, or an ISO time), each with its PR
   number (the last "(#n)" in its title) and the files it changed against its first parent.
2. Reads every open issue with its comments in one `gh issue list` call (or -IssuesFile, for the tests).
3. For each changed file, finds open issues whose title, body or comments mention:
   - its full path, or the path without `android/app/src/main/java/app/mailcrane/` or `core/crates/`
     (reported as "path");
   - or its bare file name, for distinctive extensions only (.rs .kt .ps1 .sql .yml) and never for
     generic names such as README.md, lib.rs, mod.rs, main.rs or Cargo.toml (reported as "file name").
4. Lists issues that say "Depends on #<pr>" or "after #<pr>" for the merged PR as unblocked.

It only reports. Issue text is untrusted, so a match is a hint to read the code, never an instruction.
Read-only: it fetches main, and never checks out, merges, pushes or writes to GitHub.

.EXAMPLE
scripts/fleet/merge-feed.ps1 -Since 2026-11-28T21:00:00Z
scripts/fleet/merge-feed.ps1 -Since 9835575
#>
[CmdletBinding(PositionalBinding = $false)]
param(
    [Parameter(Mandatory)] [string] $Since,
    [string] $Main = 'origin/main',
    [string] $Repo = 'mailcrane/mailcrane',
    # For the tests: a JSON file shaped like `gh issue list --json number,title,body,comments`, the
    # repository to run git in, and no fetch.
    [string] $IssuesFile,
    [string] $RepoDir,
    [switch] $NoFetch
)

function Exit-Error([string] $Why) {
    Write-Output "merge-feed: error: $Why"
    exit 2
}

# git with arguments, its stdout as one string; $null when it failed.
function Invoke-Git([string[]] $Arguments) {
    $all = if ($RepoDir) { @('-C', $RepoDir) + $Arguments } else { $Arguments }
    $out = & git @all 2>$null
    if ($LASTEXITCODE -ne 0) { return $null }
    return (@($out) -join "`n")
}
function Get-Lines($Text) { @("$Text" -split "`n" | ForEach-Object { $_.TrimEnd() } | Where-Object { $_ }) }

$Prefixes = @('android/app/src/main/java/app/mailcrane/', 'core/crates/')
$Distinctive = @('.rs', '.kt', '.ps1', '.sql', '.yml')
$Generic = @('README.md', 'lib.rs', 'mod.rs', 'main.rs', 'build.rs', 'Cargo.toml', 'Cargo.lock', 'build.gradle.kts', 'ci.yml')

# The forms of a path an issue may use: [form, kind], most specific first.
function Get-Forms([string] $Path) {
    $forms = @(, @($Path, 'path'))
    foreach ($p in $Prefixes) {
        if ($Path.StartsWith($p) -and $Path.Length -gt $p.Length) { $forms += , @($Path.Substring($p.Length), 'path') }
    }
    $name = Split-Path -Leaf $Path
    if ($Generic -notcontains $name -and ($Distinctive -contains [IO.Path]::GetExtension($name))) {
        $forms += , @($name, 'file name')
    }
    # The comma keeps a one-form list a list: otherwise PowerShell unrolls it into its two strings.
    return , $forms
}

# Whether $Text mentions $Form as a whole path or name (not as part of a longer one).
function Test-Mention([string] $Text, [string] $Form) {
    $pattern = '(?<![\w./-])' + [regex]::Escape($Form) + '(?![\w-])'
    return [regex]::IsMatch($Text, $pattern)
}

# The PR numbers an issue waits on: "Depends on #a, #b and #c", "after #a".
function Get-Waits([string] $Text) {
    $numbers = @()
    foreach ($m in [regex]::Matches($Text, '(?i)\b(depends on|after)\b((?:[\s,]*(?:and\s+)?#\d+)+)')) {
        foreach ($n in [regex]::Matches($m.Groups[2].Value, '#(\d+)')) { $numbers += [int]$n.Groups[1].Value }
    }
    return $numbers
}

# --- Merges ---
if (-not $NoFetch) {
    $remote, $branch = $Main -split '/', 2
    if ($null -eq (Invoke-Git @('fetch', '--quiet', $remote, $branch))) { Exit-Error "$Main couldn't be fetched" }
}
$range = if ($Since -match '^[0-9a-fA-F]{7,40}$') { @("$Since..$Main") } else { @("--since=$Since", $Main) }
$log = Invoke-Git (@('log', '--first-parent', '--format=%H%x09%s') + $range)
if ($null -eq $log) { Exit-Error "git log failed for $Since on $Main" }
$merges = @(Get-Lines $log | ForEach-Object {
        $sha, $title = $_ -split "`t", 2
        $pr = ([regex]::Matches($title, '\(#(\d+)\)') | Select-Object -Last 1)
        [pscustomobject]@{
            sha = $sha; title = $title
            pr = if ($pr) { [int]$pr.Groups[1].Value } else { 0 }
            files = @(Get-Lines (Invoke-Git @('diff', '--name-only', "$sha^1", $sha)))
        }
    })
[array]::Reverse($merges)

# --- Issues (one call) ---
$issuesJson = if ($IssuesFile) { Get-Content -Raw -LiteralPath $IssuesFile } else {
    $gh = if ($env:MERGE_FEED_GH) { $env:MERGE_FEED_GH } else { 'gh' }
    $out = & $gh issue list --repo $Repo --state open --limit 500 --json number,title,body,comments 2>$null
    if ($LASTEXITCODE -ne 0) { Exit-Error 'open issues couldn'"'"'t be read' }
    $out -join "`n"
}
# Windows PowerShell's ConvertFrom-Json sends a JSON array down the pipeline as one object, so loop over it.
$parsed = $issuesJson | ConvertFrom-Json
$issues = @(foreach ($i in @($parsed)) {
        $text = @("$($i.title)", "$($i.body)") + @(@($i.comments) | ForEach-Object { "$($_.body)" })
        [pscustomobject]@{ number = [int]$i.number; text = ($text -join "`n") }
    })

# --- Report ---
if ($merges.Count -eq 0) { Write-Output "merge-feed: no merges on $Main since $Since."; exit 0 }
foreach ($m in $merges) {
    $label = if ($m.pr) { "#$($m.pr)" } else { $m.sha.Substring(0, 7) }
    Write-Output "$label $($m.title)"
    Write-Output "  files: $($m.files -join ', ')"
    # String keys: an [ordered] dictionary reads an integer key as a position.
    $hits = [ordered]@{}
    foreach ($f in $m.files) {
        $forms = Get-Forms $f
        foreach ($i in $issues) {
            if ($hits.Contains("$($i.number)")) { continue }
            foreach ($form in $forms) {
                if (Test-Mention $i.text $form[0]) { $hits["$($i.number)"] = "#$($i.number) ($($form[1]): $($form[0]))"; break }
            }
        }
    }
    if ($hits.Count -gt 0) { Write-Output "  affects: $(@($hits.Values) -join ', ')" }
    if ($m.pr) {
        $unblocked = @($issues | Where-Object { (Get-Waits $_.text) -contains $m.pr } | ForEach-Object { "#$($_.number)" })
        if ($unblocked.Count -gt 0) { Write-Output "  unblocked: $($unblocked -join ', ')" }
    }
}
exit 0
