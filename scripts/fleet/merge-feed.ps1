<#
.SYNOPSIS
For each merge on main since a point, lists the open issues whose text mentions a file that merge changed,
and the issues it unblocks (#720), so the spec seat checks only the specs a merge can have made stale.

.DESCRIPTION
1. Lists the commits on main's first-parent line since -Since (a SHA, or an ISO time), each with its PR
   number (the last "(#n)" in its title) and the files it changed against its first parent.
2. Reads every open issue with its comments in one `gh issue list` call (or -IssuesFile, for the tests).
   When the fleet account's spec comment on an issue has a Files section (## Files, **Files:**), only that
   section is matched (#793); other comments' Files sections don't count.
3. For each changed file, finds open issues whose title, body or comments mention:
   - its full path, or the path without `android/app/src/main/java/app/mailcrane/` or `core/crates/`
     (reported as "path");
   - or its bare file name, for distinctive extensions only (.rs .kt .ps1 .sql .yml) and never for
     generic names such as README.md, lib.rs, mod.rs, main.rs or Cargo.toml (reported as "file name").
4. Lists issues that say "Depends on #<pr>" or "after #<pr>" for the merged PR as unblocked.
5. A path named in more than -LowSignalPercent (20 %) of open issues, such as heavy.ps1 in test steps,
   is low-signal: its matches outside Files sections collapse into one line.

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
    [switch] $NoFetch,
    # A path that matches more than this share of open issues (outside Files sections) is low-signal:
    # its matches collapse into one line (#793).
    [double] $LowSignalPercent = 20,
    # The account whose spec comments may carry a Files section (default: `gh api user`; tests pass it).
    [string] $FleetAccount,
    # For the tests: a JSON list shaped like `gh pr list --json number,mergedAt`, used for a time -Since.
    [string] $MergedFile
)

function Exit-Error([string] $Why) {
    Write-Output "merge-feed: error: $Why"
    exit 2
}

# git with arguments, its stdout as one string; $null when it failed.
function Invoke-Git([string[]] $Arguments) {
    # Typed: an `if` would unwrap a one-element array to a string, and splatting a string
    # breaks the call (`git version` exited 1, #1160).
    [string[]] $all = if ($RepoDir) { @('-C', $RepoDir) + $Arguments } else { $Arguments }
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
# A SHA gives an exact git range. For a time, no git date says when a commit landed: the merge queue
# builds the commit, and GitHub moves main to it later (#740: committed 23:55:41Z, merged 00:10:31Z).
# So a time asks GitHub which PRs merged since then (mergedAt, in UTC; one call), and takes their commits
# from main's first-parent line.
$wanted = $null
. (Join-Path $PSScriptRoot 'gh-call.ps1')
if ($Since -match '^[0-9a-fA-F]{7,40}$') {
    $log = Invoke-Git @('log', '--first-parent', '--format=%H%x09%s', "$Since..$Main")
} else {
    try { $cutoff = [datetimeoffset]::Parse($Since, [Globalization.CultureInfo]::InvariantCulture).UtcDateTime }
    catch { Exit-Error "-Since isn't a SHA or a time: $Since" }
    $mergedJson = if ($MergedFile) { Get-Content -Raw -LiteralPath $MergedFile } else {
        $ghm = if ($env:MERGE_FEED_GH) { $env:MERGE_FEED_GH } else { 'gh' }
        $iso = $cutoff.ToString('yyyy-MM-ddTHH:mm:ssZ')
        $ghEnc = Enter-GhUtf8; try { $out = & $ghm pr list --repo $Repo --state merged --base main --search "merged:>=$iso" --limit 200 --json number,mergedAt 2>$null; $code = $LASTEXITCODE } finally { Exit-GhUtf8 $ghEnc }
        if ($code -ne 0) { Exit-Error "merged PRs since $iso couldn't be read" }
        $out -join "`n"
    }
    $wanted = @{}
    foreach ($pm in @($mergedJson | ConvertFrom-Json | ForEach-Object { $_ })) {
        if ([datetimeoffset]::Parse("$($pm.mergedAt)", [Globalization.CultureInfo]::InvariantCulture).UtcDateTime -ge $cutoff) { $wanted["$($pm.number)"] = $true }
    }
    $log = Invoke-Git @('log', '--first-parent', '--format=%H%x09%s', '-n', '1000', $Main)
}
if ($null -eq $log) { Exit-Error "git log failed for $Since on $Main" }
$merges = @(Get-Lines $log | ForEach-Object {
        $sha, $title = $_ -split "`t", 2
        if ($null -ne $wanted) {
            $n = ([regex]::Matches($title, '\(#(\d+)\)') | Select-Object -Last 1)
            if (-not $n -or -not $wanted.ContainsKey($n.Groups[1].Value)) { return }
        }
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
    $ghEnc = Enter-GhUtf8; try { $out = & $gh issue list --repo $Repo --state open --limit 500 --json number,title,body,comments 2>$null; $code = $LASTEXITCODE } finally { Exit-GhUtf8 $ghEnc }
    if ($code -ne 0) { Exit-Error 'open issues couldn'"'"'t be read' }
    $out -join "`n"
}
# Windows PowerShell's ConvertFrom-Json sends a JSON array down the pipeline as one object, so loop over it.
$parsed = $issuesJson | ConvertFrom-Json
if (-not $FleetAccount) {
    $gh = if ($env:MERGE_FEED_GH) { $env:MERGE_FEED_GH } else { 'gh' }
    $ghEnc = Enter-GhUtf8; try { $acct = & $gh api user --jq .login 2>$null } finally { Exit-GhUtf8 $ghEnc }
    $FleetAccount = "$acct".Trim()
}

# The Files section of a spec: from a "Files" heading (## Files, **Files:**) to the next heading or bold
# label. Only the fleet account's comments count (rule 96: the author decides, not the text).
function Get-FilesSection([string] $Body) {
    $lines = "$Body" -split "`r?`n"
    $out = @(); $inside = $false
    foreach ($line in $lines) {
        $isHeading = $line -match '^\s*(#{1,6}\s+\S|\*\*[^*\n]{1,60}\*\*\s*:?\s*$|\*\*[^*\n]{1,60}:\*\*)'
        if ($line -match '^\s*(#{1,6}\s*Files\b|\*\*Files:?\*\*)') { $inside = $true; $out += ($line -replace '^\s*(#{1,6}\s*Files\b:?|\*\*Files:?\*\*:?)', ''); continue }
        if ($inside -and $isHeading) { $inside = $false }
        if ($inside) { $out += $line }
    }
    return ($out -join "`n")
}

$issues = @(foreach ($i in @($parsed)) {
        $text = @("$($i.title)", "$($i.body)") + @(@($i.comments) | ForEach-Object { "$($_.body)" })
        $files = @(@($i.comments) | Where-Object { $FleetAccount -and "$($_.author.login)" -eq $FleetAccount } |
                ForEach-Object { Get-FilesSection "$($_.body)" } | Where-Object { $_.Trim() })
        [pscustomobject]@{ number = [int]$i.number; text = ($text -join "`n"); files = ($files -join "`n"); hasFiles = ($files.Count -gt 0) }
    })

# --- Report ---
if ($merges.Count -eq 0) { Write-Output "merge-feed: no merges on $Main since $Since."; exit 0 }
foreach ($m in $merges) {
    $label = if ($m.pr) { "#$($m.pr)" } else { $m.sha.Substring(0, 7) }
    Write-Output "$label $($m.title)"
    Write-Output "  files: $($m.files -join ', ')"
    # String keys: an [ordered] dictionary reads an integer key as a position.
    $hits = [ordered]@{}
    $low = @()
    foreach ($f in $m.files) {
        $forms = Get-Forms $f
        # An issue with a Files section is matched only inside it; the others on their whole text (#793).
        $loose = [ordered]@{}
        foreach ($i in $issues) {
            if ($hits.Contains("$($i.number)")) { continue }
            $where = if ($i.hasFiles) { $i.files } else { $i.text }
            foreach ($form in $forms) {
                if (Test-Mention $where $form[0]) {
                    $note = "#$($i.number) ($($form[1]): $($form[0]))"
                    if ($i.hasFiles) { $hits["$($i.number)"] = "$note in Files" } else { $loose["$($i.number)"] = $note }
                    break
                }
            }
        }
        # Low-signal: the path is in more than -LowSignalPercent of all open issues' text.
        $everywhere = @($issues | Where-Object { $t = $_.text; @($forms | Where-Object { Test-Mention $t $_[0] }).Count -gt 0 }).Count
        if ($issues.Count -gt 0 -and $loose.Count -gt 0 -and ($everywhere * 100.0 / $issues.Count) -gt $LowSignalPercent) {
            $low += "$(Split-Path -Leaf $f): $($loose.Count) issues"
        } else {
            foreach ($k in $loose.Keys) { $hits[$k] = $loose[$k] }
        }
    }
    if ($hits.Count -gt 0) { Write-Output "  affects: $(@($hits.Values) -join ', ')" }
    if ($low.Count -gt 0) { Write-Output "  low signal (named in over $LowSignalPercent % of open issues, outside Files sections): $($low -join '; ')" }
    if ($m.pr) {
        $unblocked = @($issues | Where-Object { (Get-Waits $_.text) -contains $m.pr } | ForEach-Object { "#$($_.number)" })
        if ($unblocked.Count -gt 0) { Write-Output "  unblocked: $($unblocked -join ', ')" }
    }
}
exit 0
