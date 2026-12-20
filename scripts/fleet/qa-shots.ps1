<#
.SYNOPSIS
Puts QA's emulator screenshots inline on a PR or issue (#915): the images go to the public repository
mailcrane/qa-screenshots (never into this repository's history), then one comment shows them.

.DESCRIPTION
QA runs it after qa-pass.ps1 has recorded its status. Nothing waits on it: it adds no CI job and no
check, and when an upload or the comment fails it prints a warning and exits 0, because a missing
screenshot never blocks a merge.

  scripts/fleet/qa-shots.ps1 -Pr 893 [-Dir <folder>] [-Head <sha>]
  scripts/fleet/qa-shots.ps1 -Issue 902 -Dir <folder>
  scripts/fleet/qa-shots.ps1 -Backfill

- Files: only under .worktrees/qa-artifacts/ (of the main checkout), only .png and .webp, at most 5 MB
  each and 30 per run (the rest are named and left out). -Dir defaults, for a PR, to its newest folder
  there (`<pr>`, `<pr>-<sha>`, `<pr>-<sha>-ci` and so on) that holds images.
- Where: `pr-<n>/<short sha>/<file>` (or `issue-<n>/<file>`) through the contents API, so the
  qa-screenshots repository is never cloned. A file already there isn't uploaded again.
- The comment: one per head, each image with a caption from its file name ("settings-dark-2.0x.png"
  becomes "Settings, dark, 2.0Ã—") and the commit they show. A head that already has a qa-shots comment by
  the fleet's account is skipped.
- -Backfill: for each open PR, and each PR merged in the last 7 days, whose screenshots are still in
  qa-artifacts and that has no qa-shots comment yet, it posts one comment from its newest folder with
  images (the short SHA in the folder's name is the commit they show).

**What QA reviews is exactly what goes up** (#936). The public repository is permanent, so a run is in
two steps, with the same selection code both times:
1. `-DryRun` lists every image it would upload and writes them to qa-artifacts/qa-shots-manifest.txt, one
   path per line (relative to qa-artifacts). QA looks at each image and deletes the line of any that
   mustn't be public (keyboard open, a real address, anything not synthetic).
2. The run without -DryRun uploads only images whose paths are still in that manifest; anything else is
   skipped with a line saying so, and a PR or issue with nothing left is skipped whole. Without a manifest
   it refuses. After the run the manifest is deleted, so the next upload needs a new dry run and review.
Images in any `withheld/` folder are never listed or uploaded, whatever the manifest says.

QA's own rules still apply before running it: emulator only, synthetic data (example.org and the
fixtures), no screenshot taken with the keyboard open.

Exit code: 0 (posted, skipped, or failed with a warning), 2 refused (bad arguments, a folder outside
qa-artifacts, or no reviewed manifest).

For the tests: QA_SHOTS_GH swaps gh for a fake script, QA_SHOTS_ROOT moves qa-artifacts.
#>
[CmdletBinding()]
param(
    [int] $Pr,
    [int] $Issue,
    [string] $Dir,
    [string] $Head,
    [switch] $Backfill,
    [string] $Repo = 'mailcrane/mailcrane',
    [string] $ShotsRepo = 'mailcrane/qa-screenshots',
    [switch] $DryRun
)

$gh = if ($env:QA_SHOTS_GH) { $env:QA_SHOTS_GH } else { 'gh' }
$seat = if ($env:DEV_SYNC_SEAT) { $env:DEV_SYNC_SEAT } else { 'mailbot.qa' }
$maxBytes = 5MB
$maxFiles = 30
$marker = '<!-- qa-shots'

. (Join-Path $PSScriptRoot 'gh-call.ps1')
function Invoke-Gh([string[]] $Arguments) {
    # gh's output is UTF-8; read it as such (#2603).
    $savedEnc = Enter-GhUtf8
    try { $out = & $gh @Arguments 2>$null; $code = $LASTEXITCODE } finally { Exit-GhUtf8 $savedEnc }
    if ($code -ne 0) { return $null }
    return ($out -join "`n")
}
function Exit-Refused([string] $Why) { Write-Output "qa-shots: refused: $Why"; exit 2 }
function Write-Warn([string] $Why) { Write-Output "qa-shots: warning: $Why (nothing waits on this; exit 0)" }

# qa-artifacts lives in the main checkout's .worktrees, whichever worktree this runs from.
$root = if ($env:QA_SHOTS_ROOT) { $env:QA_SHOTS_ROOT } else {
    $common = (git rev-parse --path-format=absolute --git-common-dir).Trim()
    Join-Path (Split-Path $common -Parent) '.worktrees/qa-artifacts'
}
if (-not (Test-Path -LiteralPath $root -PathType Container)) { Exit-Refused "there's no qa-artifacts folder at $root." }
$root = (Resolve-Path -LiteralPath $root).Path.TrimEnd('\', '/')
$manifestPath = Join-Path $root 'qa-shots-manifest.txt'
$script:planned = @()
$script:manifest = $null

# A file's path relative to qa-artifacts, with forward slashes: how the manifest names it.
function Get-RelPath([string] $Full) { $Full.Substring($root.Length + 1).Replace('\', '/') }
# Anything under a folder named withheld is QA's "never upload" pile (#936).
function Test-Withheld([string] $Rel) { @($Rel -split '/') -contains 'withheld' }

# The reviewed manifest, as a set of relative paths; refuses when there isn't one (#936).
function Read-Manifest {
    if (-not (Test-Path -LiteralPath $manifestPath -PathType Leaf)) {
        Exit-Refused "there's no reviewed manifest ($manifestPath). Run with -DryRun first, look at every image it lists, delete the line of any that mustn't be public, then run again."
    }
    $set = @{}
    foreach ($line in (Get-Content -LiteralPath $manifestPath -Encoding UTF8)) {
        $rel = "$line".Trim().Replace('\', '/')
        if (-not $rel -or $rel.StartsWith('#')) { continue }
        # Only plain relative paths inside qa-artifacts, and never withheld/.
        if ($rel -match '(^|/)\.\.(/|$)' -or $rel.StartsWith('/') -or $rel -match '^[A-Za-z]:' -or (Test-Withheld $rel)) { continue }
        $set[$rel.ToLowerInvariant()] = $true
    }
    return $set
}

# The folder, resolved, and only when it's inside qa-artifacts and no link points out of it.
function Resolve-ShotsDir([string] $Path) {
    $full = if ([IO.Path]::IsPathRooted($Path)) { $Path } else { Join-Path $root $Path }
    if (-not (Test-Path -LiteralPath $full -PathType Container)) { return $null }
    $item = Get-Item -LiteralPath $full -Force
    if ($item.LinkType) { return $null }
    $resolved = $item.FullName.TrimEnd('\', '/')
    $sep = [IO.Path]::DirectorySeparatorChar
    if (-not $resolved.StartsWith($root + $sep, [StringComparison]::OrdinalIgnoreCase)) { return $null }
    return $resolved
}

function Get-Images([string] $Folder) {
    @(Get-ChildItem -LiteralPath $Folder -File -Force |
            Where-Object { $_.Extension -in '.png', '.webp' -and -not $_.LinkType -and -not (Test-Withheld (Get-RelPath $_.FullName)) } |
            Sort-Object Name)
}

# The newest folder for a PR that holds images: `<n>`, `<n>-<sha>`, `<n>-<sha>-ci`...
function Find-PrDir([int] $Number) {
    Get-ChildItem -LiteralPath $root -Directory |
        Where-Object { $_.Name -match "^$Number(-|$)" -and (Get-Images $_.FullName).Count -gt 0 } |
        Sort-Object LastWriteTime | Select-Object -Last 1
}

# "settings-dark-2.0x.png" -> "Settings, dark, 2.0Ã—".
function Get-Caption([string] $FileName) {
    $words = @([IO.Path]::GetFileNameWithoutExtension($FileName) -split '[-_ ]+' | Where-Object { $_ } |
            ForEach-Object { if ($_ -match '^\d+(\.\d+)?x$') { $_.Substring(0, $_.Length - 1) + [char]0x00D7 } else { $_ } })
    if ($words.Count -eq 0) { return $FileName }
    $first = $words[0]
    $words[0] = $first.Substring(0, 1).ToUpperInvariant() + $first.Substring(1)
    return ($words -join ', ')
}

# Comments on the PR or issue that are qa-shots comments by the fleet's account (a marker someone else
# wrote can't silence a post), as their bodies; $null when they can't be read.
function Get-ShotsComments([int] $Number) {
    $me = "$(Invoke-Gh @('api', 'user', '--jq', '.login'))".Trim()
    $raw = Invoke-Gh @('api', "repos/$Repo/issues/$Number/comments", '--paginate')
    if ($null -eq $raw) { return $null }
    $all = @(($raw -replace '\]\s*\[', ',') | ConvertFrom-Json)
    return , @($all | Where-Object { "$($_.body)".Contains($marker) -and (-not $me -or $_.user.login -eq $me) } | ForEach-Object { "$($_.body)" })
}

function New-TempFile([string] $Text) {
    $path = [IO.Path]::GetTempFileName()
    [IO.File]::WriteAllText($path, $Text, (New-Object Text.UTF8Encoding $false))
    return $path
}

# Uploads and comments for one PR or issue. Returns nothing; every failure is a warning.
function Publish-Shots([string] $Kind, [int] $Number, [string] $Folder, [string] $Sha, [string] $Note) {
    $short = if ($Sha) { $Sha.Substring(0, [Math]::Min(7, $Sha.Length)) } else { '' }
    $images = Get-Images $Folder
    $big = @($images | Where-Object { $_.Length -gt $maxBytes })
    foreach ($f in $big) { Write-Output "qa-shots: left out $($f.Name): over 5 MB" }
    $images = @($images | Where-Object { $_.Length -le $maxBytes })
    if ($images.Count -gt $maxFiles) {
        Write-Output "qa-shots: left out $($images.Count - $maxFiles) image(s) past the first $maxFiles"
        $images = @($images | Select-Object -First $maxFiles)
    }
    if ($images.Count -eq 0) { Write-Output "qa-shots: #$Number has no .png or .webp in $Folder; nothing posted."; return }

    if ($DryRun) {
        # These, and only these, go in the manifest QA reviews.
        $script:planned += @($images | ForEach-Object { Get-RelPath $_.FullName })
    } else {
        $kept = @()
        foreach ($img in $images) {
            $rel = Get-RelPath $img.FullName
            if ($script:manifest.ContainsKey($rel.ToLowerInvariant())) { $kept += $img }
            else { Write-Output "qa-shots: skipped $($rel): not in the reviewed manifest" }
        }
        $images = $kept
        if ($images.Count -eq 0) {
            Write-Output "qa-shots: #$Number skipped: none of its images are in the reviewed manifest (the dry run didn't list them, or QA removed them)."
            return
        }
    }

    $headMarker = if ($short) { "$marker $Kind-$Number $short -->" } else { "$marker $Kind-$Number -->" }
    $existing = Get-ShotsComments $Number
    if ($null -eq $existing) { Write-Warn "can't read #$Number's comments, so nothing is posted"; return }
    if ($existing | Where-Object { $_.Contains($headMarker) }) {
        Write-Output "qa-shots: #$Number already has the screenshots of $(if ($short) { $short } else { 'this run' }); skipped."
        return
    }

    # Without a known commit (a backfilled folder with no SHA in its name), the folder's name keeps runs apart.
    $prefix = if ($Kind -ne 'pr') { "issue-$Number" } elseif ($short) { "pr-$Number/$short" } else { "pr-$Number/$(Split-Path $Folder -Leaf)" }
    $lines = @()
    foreach ($img in $images) {
        $path = "$prefix/$($img.Name)"
        $escaped = ($path -split '/' | ForEach-Object { [uri]::EscapeDataString($_) }) -join '/'
        if (-not $DryRun) {
            $there = Invoke-Gh @('api', "repos/$ShotsRepo/contents/$escaped", '--jq', '.sha')
            if (-not $there) {
                $body = @{ message = "qa-shots: $Kind #$Number$(if ($short) { " at $short" }) ($($img.Name))"
                    content = [Convert]::ToBase64String([IO.File]::ReadAllBytes($img.FullName)) } | ConvertTo-Json -Compress
                $file = New-TempFile $body
                try {
                    $ok = $null -ne (Invoke-Gh @('api', '-X', 'PUT', "repos/$ShotsRepo/contents/$escaped", '--input', $file))
                } finally {
                    Remove-Item -LiteralPath $file -ErrorAction SilentlyContinue
                }
                if (-not $ok) { Write-Warn "uploading $($img.Name) to $ShotsRepo failed, so no comment for #$Number"; return }
            }
        }
        $caption = Get-Caption $img.Name
        $lines += "**$caption**", '', "![$caption](https://raw.githubusercontent.com/$ShotsRepo/main/$escaped)", ''
    }
    $what = if ($short) { "of ``$short``" } else { 'from this QA run' }
    $text = (@("**${seat}:** Screenshots $what (qa-shots, #915).$Note", '') + $lines + @($headMarker)) -join "`n"
    if ($DryRun) { Write-Output "qa-shots: #$Number would get $($images.Count) image(s) under $prefix/ and this comment:"; Write-Output $text; return }
    $file = New-TempFile $text
    try {
        $posted = $null -ne (Invoke-Gh @('issue', 'comment', "$Number", '--repo', $Repo, '--body-file', $file))
    } finally {
        Remove-Item -LiteralPath $file -ErrorAction SilentlyContinue
    }
    if (-not $posted) { Write-Warn "the images are in $ShotsRepo/$prefix/, but the comment on #$Number failed"; return }
    Write-Output "qa-shots: #$Number shows $($images.Count) screenshot(s) $what."
}

# After a dry run: write what QA must review. After a live run: delete the manifest, so the next upload
# needs a new dry run and review (#936).
function Complete-Run {
    if ($DryRun) {
        $lines = @('# qa-shots manifest (#936): the images the run without -DryRun would upload.',
            '# Look at each one; delete the line of any that mustn''t be public. Paths are relative to qa-artifacts.') +
            @($script:planned | Sort-Object -Unique)
        [IO.File]::WriteAllText($manifestPath, ($lines -join "`n") + "`n", (New-Object Text.UTF8Encoding $false))
        Write-Output "qa-shots: wrote $(@($script:planned | Sort-Object -Unique).Count) path(s) to $manifestPath. Review every image listed, delete the lines of any that mustn't be public, then run again without -DryRun."
    } elseif (Test-Path -LiteralPath $manifestPath) {
        Remove-Item -LiteralPath $manifestPath -Force -ErrorAction SilentlyContinue
        Write-Output "qa-shots: the manifest is used up and deleted; the next upload needs a new -DryRun and review."
    }
}

if ($Backfill) {
    if ($Pr -or $Issue -or $Dir) { Exit-Refused '-Backfill takes no -Pr, -Issue or -Dir.' }
    if (-not $DryRun) { $script:manifest = Read-Manifest }
    $since = [datetime]::UtcNow.AddDays(-7)
    $numbers = @(Get-ChildItem -LiteralPath $root -Directory | Where-Object { $_.Name -match '^(\d+)(-|$)' } |
            ForEach-Object { [int]($_.Name -replace '^(\d+).*$', '$1') } | Sort-Object -Unique)
    foreach ($n in $numbers) {
        $raw = Invoke-Gh @('pr', 'view', "$n", '--repo', $Repo, '--json', 'state,mergedAt,headRefOid')
        if (-not $raw) { continue }
        $info = $raw | ConvertFrom-Json
        $recent = $info.state -eq 'OPEN' -or ($info.state -eq 'MERGED' -and $info.mergedAt -and ([datetime]$info.mergedAt).ToUniversalTime() -ge $since)
        if (-not $recent) { continue }
        $folder = Find-PrDir $n
        if (-not $folder) { continue }
        $existing = Get-ShotsComments $n
        if ($null -eq $existing) { Write-Warn "can't read #$n's comments; skipped"; continue }
        if ($existing.Count -gt 0) { Write-Output "qa-shots: #$n already has a qa-shots comment; skipped."; continue }
        $sha = if ($folder.Name -match '^\d+-([0-9a-f]{7,40})(-|$)') { $Matches[1] } else { '' }
        $note = if ($sha) { " From QA's folder ``$($folder.Name)``." } else { " From QA's folder ``$($folder.Name)``; the commit isn't recorded." }
        Publish-Shots 'pr' $n $folder.FullName $sha $note
    }
    Complete-Run
    exit 0
}

if (($Pr -gt 0) -eq ($Issue -gt 0)) { Exit-Refused 'give -Pr <n> or -Issue <n> (one of them), or -Backfill.' }
if ($Issue -gt 0 -and -not $Dir) { Exit-Refused '-Issue needs -Dir <folder under qa-artifacts>.' }
$folder = if ($Dir) { Resolve-ShotsDir $Dir } else { $f = Find-PrDir $Pr; if ($f) { $f.FullName } else { $null } }
if (-not $folder) {
    if ($Dir) { Exit-Refused "$Dir isn't a folder inside $root (and only folders there are published)." }
    Write-Output "qa-shots: no folder with images for #$Pr in $root; nothing posted."
    exit 0
}
if (-not $DryRun) { $script:manifest = Read-Manifest }
if ($Pr -gt 0) {
    if (-not $Head) {
        $Head = "$(Invoke-Gh @('pr', 'view', "$Pr", '--repo', $Repo, '--json', 'headRefOid', '--jq', '.headRefOid'))".Trim()
        if (-not $Head) { Write-Warn "can't read #$Pr's head commit, so nothing is posted"; exit 0 }
    }
    if ($Head -notmatch '^[0-9a-fA-F]{7,40}$') { Exit-Refused "-Head '$Head' isn't a commit SHA." }
    Publish-Shots 'pr' $Pr $folder $Head ''
} else {
    Publish-Shots 'issue' $Issue $folder '' ''
}
Complete-Run
exit 0
