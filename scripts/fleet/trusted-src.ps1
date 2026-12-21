# The trusted source tree dev-mail is built from (#2618). Dot-sourced by start-fleet.ps1, which refreshes it, and
# by emu.ps1, which checks it before `dev-mail start` and builds in it. Defines functions only.
#
# `emu.ps1 dev-mail start` runs with no prompt (seat-permissions.json). Built from the seat's checkout, a branch's
# xtask, build.rs, proc-macros and testkit would run unread on a review or QA seat. So start-fleet keeps a copy of
# origin/main's files the build reads, beside the trusted copy of scripts/fleet (#2594), and emu.ps1 builds there:
#   <trusted folder>-src\tree     the files, read-only, stamped with the commit in tree\.trusted-src
#   <trusted folder>-src\target   cargo's output (CARGO_TARGET_DIR): writable, not verified, so a warm build stays
# It sits beside the trusted folder, not inside it: start-fleet swaps that whole folder on any difference, and a
# warm target there would go with it. A merged change to dev-mail takes effect at the next start or restart.

# What `cargo xtask dev-mail` reads: the alias (.cargo), the toolchain, the workspace (every crate under
# core/crates is a member), xtask itself, and the fixtures it serves. Paths missing at the commit are left out.
$TrustedSourcePaths = @('.cargo', 'rust-toolchain.toml', 'core/Cargo.toml', 'core/Cargo.lock', 'core/.cargo', 'core/crates', 'core/xtask', 'tests/fixtures')
$TrustedSourceStamp = '.trusted-src'

# MAILCRANE_TRUSTED_DIR, else %LOCALAPPDATA%\mailcrane\fleet-trusted: the trusted copy of scripts/fleet (#2594).
function Get-TrustedFleetRoot {
    if ($env:MAILCRANE_TRUSTED_DIR) { return $env:MAILCRANE_TRUSTED_DIR }
    $base = if ($env:LOCALAPPDATA) { $env:LOCALAPPDATA } else { Join-Path $env:USERPROFILE 'AppData\Local' }
    return (Join-Path $base 'mailcrane\fleet-trusted')
}

function Get-TrustedSourceRoot([string] $TrustedRoot = (Get-TrustedFleetRoot)) {
    return ([IO.Path]::GetFullPath($TrustedRoot).TrimEnd('\') + '-src')
}

# Throws when $Full is inside the checkout $Repo, or is (or sits in) a link: a link into a worktree is the same hole.
function Assert-TrustedFolder([string] $Full, [string] $Repo, [string] $What) {
    $repoFull = [IO.Path]::GetFullPath($Repo).TrimEnd('\')
    if ($Full -ieq $repoFull -or $Full.StartsWith($repoFull + '\', [StringComparison]::OrdinalIgnoreCase)) {
        throw "the $What folder $Full is inside the checkout $repoFull; set MAILCRANE_TRUSTED_DIR to a folder outside it"
    }
    for ($p = $Full; $p; $p = Split-Path $p -Parent) {
        $item = Get-Item -LiteralPath $p -Force -ErrorAction SilentlyContinue
        if ($item -and ($item.Attributes -band [IO.FileAttributes]::ReparsePoint)) { throw "the $What folder $Full is, or is inside, a link ($p)" }
    }
}

# Runs git in $Repo and returns its output lines; throws with $Why when it fails. stderr is not redirected into the
# output (PowerShell 5.1 would make it an error record, docs/fleet.md "Fleet script pitfalls").
function Invoke-TrustedGit([string] $Repo, [string[]] $GitArgs, [string] $Why, [string[]] $InputLines) {
    $old = $ErrorActionPreference
    $ErrorActionPreference = 'Continue'
    try {
        if ($PSBoundParameters.ContainsKey('InputLines')) { $out = $InputLines | & git -C $Repo @GitArgs 2>$null }
        else { $out = & git -C $Repo @GitArgs 2>$null }
        $code = $LASTEXITCODE
    } finally { $ErrorActionPreference = $old }
    if ($code -ne 0) { throw $Why }
    return @($out)
}

# The files the tree holds at $Sha: an ordered map of "a/b/c" to the git blob id. Throws on a link or a submodule
# (an archive would write either as something else).
function Get-TrustedSourceExpected([string] $Repo, [string] $Sha) {
    $present = @(Invoke-TrustedGit $Repo (@('ls-tree', '--name-only', $Sha, '--') + $TrustedSourcePaths) "can't list commit $Sha")
    if ($present.Count -eq 0) { throw "commit $Sha has none of $($TrustedSourcePaths -join ', ')" }
    $map = [ordered]@{}
    foreach ($line in Invoke-TrustedGit $Repo (@('ls-tree', '-r', '--full-tree', $Sha, '--') + $present) "can't list commit $Sha") {
        if ($line -notmatch '^(\d{6}) (\w+) ([0-9a-f]{40})\t(.+)$') { throw "unexpected git ls-tree line: $line" }
        if ($Matches[2] -ne 'blob' -or $Matches[1] -eq '120000') { throw "commit $Sha has a link or a submodule at $($Matches[4])" }
        $map[$Matches[4]] = $Matches[3]
    }
    return $map
}

# The commit the tree is stamped with, or $null when it has no stamp or the stamp isn't a full sha.
function Get-TrustedSourceStamp([string] $Tree) {
    $p = Join-Path $Tree $TrustedSourceStamp
    if (-not (Test-Path -LiteralPath $p -PathType Leaf)) { return $null }
    $s = "$(Get-Content -Raw -LiteralPath $p)".Trim()
    if ($s -cmatch '^[0-9a-f]{40}$') { return $s }
    return $null
}

# Checks the tree against commit $Sha file by file: the same names (the stamp aside), each with the content git
# has for it, and no link anywhere in it. $null when it matches, else the first difference, in words.
function Test-TrustedSourceTree([string] $Repo, [string] $Tree, [string] $Sha) {
    if (-not (Test-Path -LiteralPath $Tree -PathType Container)) { return "there is no tree at $Tree" }
    $base = [IO.Path]::GetFullPath($Tree).TrimEnd('\')
    $expected = Get-TrustedSourceExpected $Repo $Sha
    $files = [Collections.Generic.List[string]]::new()
    foreach ($item in Get-ChildItem -LiteralPath $base -Recurse -Force) {
        $rel = $item.FullName.Substring($base.Length + 1).Replace('\', '/')
        if ($item.Attributes -band [IO.FileAttributes]::ReparsePoint) { return "$rel is a link" }
        if ($item.PSIsContainer -or $rel -ceq $TrustedSourceStamp) { continue }
        if (-not $expected.Contains($rel)) { return "$rel isn't in commit $Sha" }
        $files.Add($rel)
    }
    if ($files.Count -ne $expected.Count) {
        $missing = @($expected.Keys | Where-Object { -not $files.Contains($_) } | Select-Object -First 1)
        return "$($missing[0]) is missing"
    }
    # Hashed as stored (no filters), the way git stored the blob: the archive writes the blob's bytes.
    $paths = @($files | ForEach-Object { Join-Path $base $_ })
    $ids = @(Invoke-TrustedGit $Repo @('hash-object', '--no-filters', '--stdin-paths') "can't hash the files of $Tree" $paths)
    if ($ids.Count -ne $files.Count) { return "can't hash the files of $Tree" }
    for ($i = 0; $i -lt $files.Count; $i++) {
        if ("$($ids[$i])".Trim() -cne $expected[$files[$i]]) { return "$($files[$i]) differs from commit $Sha" }
    }
    return $null
}

function Remove-TrustedSourceTree([string] $Path) {
    foreach ($f in Get-ChildItem -LiteralPath $Path -Recurse -File -Force -ErrorAction SilentlyContinue) { $f.IsReadOnly = $false }
    Remove-Item -LiteralPath $Path -Recurse -Force
}

# Makes <source root>\tree $Ref's files, stamped, read-only; leaves <source root>\target alone. A tree whose files
# already match is kept (only its stamp is rewritten), so the build cache stays warm and nothing is swapped under a
# running dev-mail. Otherwise a new tree is made beside it and swapped in. Returns the commit the tree is now at.
# Throws with a message; a tree in use (dev-mail runs from it) can't be swapped, and then the old one stays.
function Update-TrustedSource([string] $Repo, [string] $SourceRoot, [string] $Ref = 'origin/main') {
    $root = [IO.Path]::GetFullPath($SourceRoot).TrimEnd('\')
    Assert-TrustedFolder $root $Repo 'trusted source'
    $sha = "$(@(Invoke-TrustedGit $Repo @('rev-parse', '--verify', '--quiet', "$Ref^{commit}") "no $Ref to copy from")[0])".Trim()
    if (-not $sha) { throw "no $Ref to copy from" }
    $tree = Join-Path $root 'tree'
    New-Item -ItemType Directory -Force -Path $root | Out-Null
    if ($null -eq (Test-TrustedSourceTree $Repo $tree $sha)) {
        if ((Get-TrustedSourceStamp $tree) -cne $sha) { Write-TrustedSourceStamp $tree $sha }
        return $sha
    }
    $stage = Join-Path $root "tree.new-$PID"
    if (Test-Path -LiteralPath $stage) { Remove-TrustedSourceTree $stage }
    New-Item -ItemType Directory -Force -Path $stage | Out-Null
    try {
        $present = @(Invoke-TrustedGit $Repo (@('ls-tree', '--name-only', $sha, '--') + $TrustedSourcePaths) "can't list $Ref")
        if ($present.Count -eq 0) { throw "$Ref has none of $($TrustedSourcePaths -join ', ')" }
        $zip = Join-Path $root "tree-$PID.zip"
        # The blobs' own bytes: core.autocrlf (true in Git for Windows' system config) would turn LF into CRLF on
        # the way out. The repository's .gitattributes (eol=lf) already keeps its text LF.
        $null = Invoke-TrustedGit $Repo (@('-c', 'core.autocrlf=false', '-c', 'core.eol=lf', 'archive', '--format=zip', '-o', $zip, $sha, '--') + $present) "git archive of $Ref failed"
        try {
            Add-Type -AssemblyName System.IO.Compression.FileSystem
            [IO.Compression.ZipFile]::ExtractToDirectory($zip, $stage)
        } finally { Remove-Item -LiteralPath $zip -Force -ErrorAction SilentlyContinue }
        $bad = Test-TrustedSourceTree $Repo $stage $sha
        if ($bad) { throw "the copy of $Ref doesn't match it: $bad" }
        # The archive dates the files to the commit. Cargo rebuilds what changed by date, and an older commit
        # (or one older than the last build) would look built: every file is dated now, so the next build sees them.
        $now = [DateTime]::UtcNow
        foreach ($f in Get-ChildItem -LiteralPath $stage -Recurse -File -Force) { $f.LastWriteTimeUtc = $now; $f.IsReadOnly = $true }
        Write-TrustedSourceStamp $stage $sha
        $old = Join-Path $root "tree.old-$PID"
        if (Test-Path -LiteralPath $tree) {
            try { Move-Item -LiteralPath $tree -Destination $old }
            catch { throw "the tree at $tree is in use (a dev-mail running from it?), so it was kept: $($_.Exception.Message)" }
        }
        try { Move-Item -LiteralPath $stage -Destination $tree }
        catch { if (Test-Path -LiteralPath $old) { Move-Item -LiteralPath $old -Destination $tree }; throw }
        if (Test-Path -LiteralPath $old) { try { Remove-TrustedSourceTree $old } catch { Write-Warning "trusted-src: couldn't remove the old tree $old ($($_.Exception.Message))" } }
    } catch {
        if (Test-Path -LiteralPath $stage) { Remove-TrustedSourceTree $stage }
        throw
    }
    return $sha
}

function Write-TrustedSourceStamp([string] $Tree, [string] $Sha) {
    $p = Join-Path $Tree $TrustedSourceStamp
    if (Test-Path -LiteralPath $p) { (Get-Item -LiteralPath $p -Force).IsReadOnly = $false }
    [IO.File]::WriteAllText($p, "$Sha`n", (New-Object Text.UTF8Encoding $false))
    (Get-Item -LiteralPath $p -Force).IsReadOnly = $true
}
