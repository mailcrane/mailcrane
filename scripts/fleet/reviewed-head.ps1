<#
.SYNOPSIS
Writes the `Reviewed head: <sha>` line of a PR body from the worktree's HEAD (#2182).

.DESCRIPTION
The line was typed by hand and lagged the real head (#2167, #2168, #2178). Run this after the self-review's fixes
are committed and before the push: it reads `git rev-parse HEAD` of the worktree and leaves exactly one
`Reviewed head: <40-hex sha>` line in the body, outside HTML comments and code blocks: an older line is replaced
in place (extra ones are dropped), else the line goes right after the `Self-review:` line, else at the end. No
other line changes and the line endings (CRLF or LF) are kept. Running it twice changes nothing.
pr-body-lint.ps1 compares the line with the PR head; it proves the line isn't stale, never that a review happened.

Refuses (exit 1, nothing edited): no -Pr or -BodyFile, HEAD is not a commit, or tracked files have uncommitted
changes (HEAD wouldn't be what was reviewed). Untracked files don't count. An unpushed HEAD is fine.
GitHub calls go through gh-call.ps1 (rule 128: one retry on a 5xx, exit 3 on the rate limit). The body goes to
`gh pr edit --body-file`, never a command-line argument.

Exit codes: 0 done (or printed); 1 refused; 2 gh failed.

.PARAMETER Pr
The pull request whose body is edited.

.PARAMETER BodyFile
A file holding the body, edited in place (tests, or a draft body).

.PARAMETER PrintOnly
Print the line instead of writing it.

.PARAMETER Worktree
The worktree whose HEAD is recorded. Default: the current directory.

.PARAMETER Repo
owner/name. Default: mailcrane/mailcrane.

A leading BOM in the body is dropped when the line is written back (#2365).

.EXAMPLE
scripts/fleet/reviewed-head.ps1 -Pr 2178
#>
param(
    [int] $Pr,
    [string] $BodyFile,
    [switch] $PrintOnly,
    [string] $Worktree = '.',
    [string] $Repo = 'mailcrane/mailcrane'
)
$ErrorActionPreference = 'Stop'
$gh = if ($env:REVIEWED_HEAD_GH) { $env:REVIEWED_HEAD_GH } else { 'gh' }
. (Join-Path $PSScriptRoot 'gh-call.ps1')
. (Join-Path $PSScriptRoot 'issue-refs.ps1')

function Stop-Refused([string] $Why) {
    [Console]::Error.WriteLine("reviewed-head: $Why")
    exit 1
}

if (-not $Pr -and -not $BodyFile) { Stop-Refused 'give -Pr <number> or -BodyFile <path>.' }

# HEAD of the worktree, as a full sha: a commit, and no uncommitted change to a tracked file.
$sha = "$(& git -C $Worktree rev-parse --verify --quiet 'HEAD^{commit}' 2>$null)".Trim()
if ($LASTEXITCODE -ne 0 -or $sha -notmatch '^[0-9a-f]{40}$') { Stop-Refused "HEAD of $Worktree is not a commit." }
$dirty = @(& git -C $Worktree status --porcelain --untracked-files=no)
if ($LASTEXITCODE -ne 0) { Stop-Refused "git status failed in $Worktree." }
if ($dirty.Count -gt 0) { Stop-Refused "$Worktree has uncommitted changes to tracked files: commit them first, so HEAD is what was reviewed." }
$line = "Reviewed head: $sha"
if ($PrintOnly) { Write-Output $line; exit 0 }

if ($BodyFile) {
    if (-not (Test-Path -LiteralPath $BodyFile)) { Stop-Refused "$BodyFile doesn't exist." }
    $body = Remove-BodyBom ([IO.File]::ReadAllText((Resolve-Path -LiteralPath $BodyFile).Path))
} else {
    $json = Invoke-GhCall $gh @('pr', 'view', "$Pr", '--repo', $Repo, '--json', 'body')
    if (-not $json) { [Console]::Error.WriteLine("reviewed-head: gh pr view $Pr failed."); exit 2 }
    $body = Remove-BodyBom "$(($json | ConvertFrom-Json).body)"
}

# Comments and code blocks, blanked in place (newlines kept), so a match's position is the same in the real body.
$masked = [regex]::Replace($body, $script:BodyNoisePattern, { param($m) [regex]::Replace($m.Value, '[^\r\n]', ' ') })
$nl = if ($body -match "`r`n") { "`r`n" } else { "`n" }
$found = @([regex]::Matches($masked, '(?im)^[ \t>]*Reviewed head:[^\r\n]*'))
if ($found.Count -gt 0) {
    # Replace the first in place; drop the others with their line break.
    for ($i = $found.Count - 1; $i -ge 1; $i--) {
        $m = $found[$i]
        $end = $m.Index + $m.Length
        if ($end -lt $body.Length -and $body[$end] -eq "`r") { $end++ }
        if ($end -lt $body.Length -and $body[$end] -eq "`n") { $end++ }
        $body = $body.Remove($m.Index, $end - $m.Index)
    }
    $body = $body.Remove($found[0].Index, $found[0].Length).Insert($found[0].Index, $line)
} else {
    $sr = [regex]::Match($masked, '(?im)^[ \t]*Self-review:[^\r\n]*')
    if ($sr.Success) {
        $at = $sr.Index + $sr.Length
        $body = $body.Insert($at, "$nl$line")
    } else {
        $body = if ($body -eq '' -or $body.EndsWith("`n")) { "$body$line$nl" } else { "$body$nl$line$nl" }
    }
}

if ($BodyFile) {
    [IO.File]::WriteAllText((Resolve-Path -LiteralPath $BodyFile).Path, $body, (New-Object Text.UTF8Encoding $false))
    Write-Output "reviewed-head: $line"
    exit 0
}
$tmp = [IO.Path]::GetTempFileName()
try {
    [IO.File]::WriteAllText($tmp, $body, (New-Object Text.UTF8Encoding $false))
    $r = Invoke-GhCall $gh @('pr', 'edit', "$Pr", '--repo', $Repo, '--body-file', $tmp) -Write
    if ($null -eq $r) { [Console]::Error.WriteLine("reviewed-head: gh pr edit $Pr failed."); exit 2 }
} finally {
    Remove-Item -LiteralPath $tmp -Force -ErrorAction SilentlyContinue
}
Write-Output "reviewed-head: $line"
exit 0
