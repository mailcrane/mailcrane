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
# The git to run, as a full path from PATH (#2618 review). Started by bare name, CreateProcess looks in the current
# folder before PATH, and the current folder is the seat's checkout, where a branch can plant a git.exe. A PATH entry
# inside the checkout (or a relative one, such as ".") is refused the same way.
function Get-TrustedGitExe([string] $Repo) {
    # A refs/replace/<sha> in the shared .git makes git read another tree for <sha> (#2888 review): every read here is of the real objects.
    $env:GIT_NO_REPLACE_OBJECTS = '1'
    $cmd = Get-Command git -CommandType Application -ErrorAction SilentlyContinue | Select-Object -First 1
    if (-not $cmd) { throw "git isn't on PATH" }
    $exe = [IO.Path]::GetFullPath($cmd.Source)
    $repoFull = [IO.Path]::GetFullPath($Repo).TrimEnd('\')
    if ($exe.StartsWith($repoFull + '\', [StringComparison]::OrdinalIgnoreCase)) {
        throw "the git on PATH, $exe, is inside the checkout $repoFull; take that folder off PATH"
    }
    return $exe
}

function Invoke-TrustedGit([string] $Repo, [string[]] $GitArgs, [string] $Why) {
    $git = Get-TrustedGitExe $Repo
    $old = $ErrorActionPreference
    $ErrorActionPreference = 'Continue'
    try {
        $out = & $git -C $Repo @GitArgs 2>$null
        $code = $LASTEXITCODE
    } finally { $ErrorActionPreference = $old }
    if ($code -ne 0) { throw $Why }
    return @($out)
}

# One argument for a Windows command line (ProcessStartInfo.Arguments): quoted, backslashes before a quote doubled.
function ConvertTo-TrustedArg([string] $A) {
    if ($A -and $A -notmatch '[\s"]') { return $A }
    return '"' + ($A -replace '(\\*)"', '$1$1\"' -replace '(\\+)$', '$1$1') + '"'
}

# Starts git in $Repo with its stdin and stdout as byte streams: PowerShell 5.1's pipes re-encode text in the
# console code page, which turns a non-ASCII path into '?' (#2618 review).
function Start-TrustedGit([string] $Repo, [string[]] $GitArgs, [switch] $Stdin) {
    $psi = New-Object Diagnostics.ProcessStartInfo
    # A full path, started from git's own folder, never the checkout (#2618 review: Get-TrustedGitExe).
    $psi.FileName = Get-TrustedGitExe $Repo
    $psi.WorkingDirectory = Split-Path $psi.FileName -Parent
    $psi.Arguments = (@('-C', $Repo, '-c', 'core.quotePath=false') + $GitArgs | ForEach-Object { ConvertTo-TrustedArg $_ }) -join ' '
    $psi.UseShellExecute = $false
    $psi.RedirectStandardInput = [bool] $Stdin
    $psi.RedirectStandardOutput = $true
    $psi.RedirectStandardError = $true
    $psi.CreateNoWindow = $true
    # Whether a redirected stdin would start with a BOM (see below); a failed read means no console, so no BOM to swap.
    $bom = $false
    if ($Stdin) { try { $bom = [Console]::InputEncoding.GetPreamble().Length -ne 0 } catch { $bom = $false } }
    if (-not $bom) {
        $p = [Diagnostics.Process]::Start($psi)
    } else {
        # .NET Framework wraps a redirected stdin in a writer of the console's input encoding and flushes it at once, so
        # with a UTF-8 console that has a BOM (as on CI) the BOM goes to git ahead of the first request, which git then
        # can't find (#2618 CI). Started with a BOM-less encoding, so only the bytes written here reach it. Swapped only
        # when it would write one (#2618 review): with no console the setter throws, and then nothing needs swapping.
        $kept = [Console]::InputEncoding
        try {
            [Console]::InputEncoding = New-Object Text.UTF8Encoding $false
            if ([Console]::InputEncoding.GetPreamble().Length -ne 0) { throw "the console's input encoding still writes a byte order mark" }
            $p = [Diagnostics.Process]::Start($psi)
        } catch {
            throw "can't start git ${GitArgs} without a byte order mark on its input: $($_.Exception.Message)"
        } finally {
            try { [Console]::InputEncoding = $kept } catch { }
        }
    }
    # stderr read in the background, so a chatty git never blocks on a full pipe.
    $null = $p.StandardError.ReadToEndAsync()
    return $p
}

# Runs git and returns its stdout split on NUL (for -z output), decoded as UTF-8; throws with $Why when it fails.
function Invoke-TrustedGitZ([string] $Repo, [string[]] $GitArgs, [string] $Why) {
    $p = Start-TrustedGit $Repo $GitArgs
    $ms = New-Object IO.MemoryStream
    $p.StandardOutput.BaseStream.CopyTo($ms)
    $p.WaitForExit()
    if ($p.ExitCode -ne 0) { throw $Why }
    $text = (New-Object Text.UTF8Encoding $false, $true).GetString($ms.ToArray())
    return @($text.Split([char]0) | Where-Object { $_ })
}

# The files the tree holds at $Sha: an ordered map of "a/b/c" to the git blob id. Throws on a link or a submodule.
function Get-TrustedSourceExpected([string] $Repo, [string] $Sha) {
    $present = @(Invoke-TrustedGitZ $Repo (@('ls-tree', '-z', '--name-only', $Sha, '--') + $TrustedSourcePaths) "can't list commit $Sha")
    if ($present.Count -eq 0) { throw "commit $Sha has none of $($TrustedSourcePaths -join ', ')" }
    $map = [ordered]@{}
    foreach ($entry in Invoke-TrustedGitZ $Repo (@('ls-tree', '-r', '-z', '--full-tree', $Sha, '--') + $present) "can't list commit $Sha") {
        if ($entry -notmatch '^(\d{6}) (\w+) ([0-9a-f]{40})\t(.+)$') { throw "unexpected git ls-tree entry: $entry" }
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

# Git's blob id of a file's bytes: sha1 of "blob <length>\0" and the bytes, no filters or attributes applied.
function Get-TrustedBlobId([string] $Path) {
    $bytes = [IO.File]::ReadAllBytes($Path)
    $head = [Text.Encoding]::ASCII.GetBytes("blob $($bytes.Length)`0")
    $sha1 = [Security.Cryptography.SHA1]::Create()
    try {
        $null = $sha1.TransformBlock($head, 0, $head.Length, $null, 0)
        $null = $sha1.TransformFinalBlock($bytes, 0, $bytes.Length)
        return -join ($sha1.Hash | ForEach-Object { $_.ToString('x2') })
    } finally { $sha1.Dispose() }
}

# Every file and folder under $Base, never entering a link (Get-ChildItem -Recurse in 5.1 follows junctions):
# objects with Rel ("a/b"), Full, Dir and Link.
function Get-TrustedEntries([string] $Base) {
    $stack = [Collections.Generic.Stack[IO.DirectoryInfo]]::new()
    $stack.Push([IO.DirectoryInfo]::new($Base))
    while ($stack.Count -gt 0) {
        foreach ($i in $stack.Pop().EnumerateFileSystemInfos()) {
            $link = [bool]($i.Attributes -band [IO.FileAttributes]::ReparsePoint)
            $dir = $i -is [IO.DirectoryInfo]
            [pscustomobject]@{ Rel = $i.FullName.Substring($Base.Length + 1).Replace('\', '/'); Full = $i.FullName; Dir = $dir; Link = $link }
            if ($dir -and -not $link) { $stack.Push($i) }
        }
    }
}

# Checks the tree against commit $Sha file by file: the same names (the stamp aside), each with the content git
# has for it, and no link anywhere in it. $null when it matches, else the first difference, in words.
function Test-TrustedSourceTree([string] $Repo, [string] $Tree, [string] $Sha) {
    if (-not (Test-Path -LiteralPath $Tree -PathType Container)) { return "there is no tree at $Tree" }
    $base = [IO.Path]::GetFullPath($Tree).TrimEnd('\')
    if ((Get-Item -LiteralPath $base -Force).Attributes -band [IO.FileAttributes]::ReparsePoint) { return "$base is a link" }
    $expected = Get-TrustedSourceExpected $Repo $Sha
    $files = [Collections.Generic.List[object]]::new()
    foreach ($e in Get-TrustedEntries $base) {
        if ($e.Link) { return "$($e.Rel) is a link" }
        if ($e.Dir -or $e.Rel -ceq $TrustedSourceStamp) { continue }
        if (-not $expected.Contains($e.Rel)) { return "$($e.Rel) isn't in commit $Sha" }
        $files.Add($e)
    }
    if ($files.Count -ne $expected.Count) {
        $have = [Collections.Generic.HashSet[string]]::new([string[]]@($files | ForEach-Object { $_.Rel }))
        $missing = @($expected.Keys | Where-Object { -not $have.Contains($_) } | Select-Object -First 1)
        return "$($missing[0]) is missing"
    }
    foreach ($e in $files) {
        if ((Get-TrustedBlobId $e.Full) -cne $expected[$e.Rel]) { return "$($e.Rel) differs from commit $Sha" }
    }
    return $null
}

# Deletes $Path. A link inside it (a junction, a symlink) is removed as a link: never entered, so nothing it points
# at is touched (#2618 review: Remove-Item -Recurse in 5.1 follows junctions).
function Remove-TrustedSourceTree([string] $Path) {
    if (-not (Test-Path -LiteralPath $Path)) { return }
    $top = Get-Item -LiteralPath $Path -Force
    if ($top.Attributes -band [IO.FileAttributes]::ReparsePoint) {
        if ($top -is [IO.DirectoryInfo]) { [IO.Directory]::Delete($top.FullName, $false) } else { [IO.File]::Delete($top.FullName) }
        return
    }
    $base = $top.FullName.TrimEnd('\')
    $entries = @(Get-TrustedEntries $base)
    foreach ($e in $entries | Where-Object { $_.Link }) {
        if ($e.Dir) { [IO.Directory]::Delete($e.Full, $false) } else { [IO.File]::Delete($e.Full) }
    }
    foreach ($e in $entries | Where-Object { -not $_.Link -and -not $_.Dir }) {
        [IO.File]::SetAttributes($e.Full, [IO.FileAttributes]::Normal)
        [IO.File]::Delete($e.Full)
    }
    # Deepest folders first.
    foreach ($e in $entries | Where-Object { -not $_.Link -and $_.Dir } | Sort-Object { $_.Rel.Length } -Descending) {
        [IO.Directory]::Delete($e.Full, $false)
    }
    [IO.Directory]::Delete($base, $false)
}

# Writes each blob of $Expected under $Stage, byte for byte as git stores it (git cat-file --batch: no
# .gitattributes, eol or autocrlf conversion, so the files hash to their blob ids).
function Write-TrustedBlobs([string] $Repo, $Expected, [string] $Stage) {
    $p = Start-TrustedGit $Repo @('cat-file', '--batch') -Stdin
    try {
        $in = $p.StandardInput.BaseStream
        $out = $p.StandardOutput.BaseStream
        $buf = New-Object byte[] 65536
        foreach ($rel in $Expected.Keys) {
            $req = [Text.Encoding]::ASCII.GetBytes("$($Expected[$rel])`n")
            $in.Write($req, 0, $req.Length)
            $in.Flush()
            $line = New-Object IO.MemoryStream
            while (($b = $out.ReadByte()) -ne 10) { if ($b -lt 0) { throw "git cat-file ended early at $rel" }; $line.WriteByte([byte]$b) }
            $head = [Text.Encoding]::ASCII.GetString($line.ToArray())
            if ($head -notmatch '^[0-9a-f]{40} blob (\d+)$') { throw "git cat-file answered '$head' for $rel" }
            $left = [long]$Matches[1]
            $dest = Join-Path $Stage ($rel.Replace('/', '\'))
            [IO.Directory]::CreateDirectory((Split-Path -Parent $dest)) | Out-Null
            $fs = [IO.File]::Open($dest, [IO.FileMode]::CreateNew, [IO.FileAccess]::Write)
            try {
                while ($left -gt 0) {
                    $n = $out.Read($buf, 0, [int][Math]::Min($buf.Length, $left))
                    if ($n -le 0) { throw "git cat-file ended early in $rel" }
                    $fs.Write($buf, 0, $n)
                    $left -= $n
                }
            } finally { $fs.Dispose() }
            if ($out.ReadByte() -ne 10) { throw "git cat-file sent no newline after $rel" }
        }
        $in.Close()
        $p.WaitForExit()
        if ($p.ExitCode -ne 0) { throw "git cat-file failed" }
    } finally { if (-not $p.HasExited) { try { $p.Kill() } catch { } }; $p.Dispose() }
}

# Makes <source root>\tree $Ref's files, stamped, read-only; leaves <source root>\target alone. A tree whose files
# already match is kept (only its stamp is rewritten), so the build cache stays warm and nothing is swapped under a
# running dev-mail. Otherwise a new tree is made beside it and swapped in. Returns the commit the tree is now at.
# Throws with a message; a tree in use (dev-mail runs from it) can't be swapped, and then the old one stays.
function Update-TrustedSource([string] $Repo, [string] $SourceRoot, [string] $Ref = 'refs/remotes/origin/main') {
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
    Remove-TrustedSourceTree $stage
    New-Item -ItemType Directory -Force -Path $stage | Out-Null
    try {
        Write-TrustedBlobs $Repo (Get-TrustedSourceExpected $Repo $sha) $stage
        $bad = Test-TrustedSourceTree $Repo $stage $sha
        if ($bad) { throw "the copy of $Ref doesn't match it: $bad" }
        # Every file is dated now: cargo rebuilds what changed by date, and a file dated before the last build
        # (an older commit's, or one restored) would look built.
        $now = [DateTime]::UtcNow
        foreach ($e in Get-TrustedEntries $stage) { if (-not $e.Dir) { [IO.File]::SetLastWriteTimeUtc($e.Full, $now); [IO.File]::SetAttributes($e.Full, [IO.FileAttributes]::ReadOnly) } }
        Write-TrustedSourceStamp $stage $sha
        $old = Join-Path $root "tree.old-$PID"
        if (Test-Path -LiteralPath $tree) {
            try { Move-Item -LiteralPath $tree -Destination $old }
            catch { throw "the tree at $tree is in use (a dev-mail running from it?), so it was kept: $($_.Exception.Message)" }
        }
        try { Move-Item -LiteralPath $stage -Destination $tree }
        catch { if (Test-Path -LiteralPath $old) { Move-Item -LiteralPath $old -Destination $tree }; throw }
        try { Remove-TrustedSourceTree $old } catch { Write-Warning "trusted-src: couldn't remove the old tree $old ($($_.Exception.Message))" }
    } catch {
        try { Remove-TrustedSourceTree $stage } catch { }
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
