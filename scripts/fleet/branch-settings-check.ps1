<#
.SYNOPSIS
PreToolUse hook and checker (#2771): no allow line or hook outside start-fleet's filtered settings.local.json may let a
branch's own scripts run without a person, in a review or QA seat.

.DESCRIPTION
Review and QA run the PR branch in their worktree, and Claude Code reads the project's .claude/settings.json from it, so a
branch can add `"allow": ["Bash(scripts/fleet/*)"]` or a hook and have its own scripts run unprompted (#2711 filters only
start-fleet's own settings.local.json). Two checks, both treating the file as hostile:

  - As a hook (no parameters, installed by start-fleet in the review and QA seats' settings.local.json through Add-Guard):
    before every Bash or PowerShell call, read the worktree's .claude/settings.json. If it differs from
    origin/main's copy at all, write main's copy over it (never committed; the file is deleted when main has none), and exit 2 on
    that call (stderr says why), so the call doesn't run under the branch's file; the next call finds a clean one. The
    choice of restoring over refusing a checkout: no script owns the checkout (the seats run `gh pr checkout`), so a
    refusal would have to be a hook anyway, and a restore keeps the seat working on a branch that touches the file; the
    reviewer still sees the PR's own change to it in `gh pr diff`. A branch's own .claude/settings.local.json would replace
    start-fleet's filtered file (#2776): the hook (and the start) write the filtered text back over it, byte for byte, from
    a copy start-fleet keeps outside every worktree (<trusted folder>-local\<seat>.settings.local.json; the same for .mcp.json as <seat>.mcp.json and .synapse/config.json as <seat>.synapse-config.json, #2796), and say so. Nothing of
    the branch's version is read, only replaced; it counts as a restore, so that call is refused like the settings.json one.
  - Dot-sourced by start-fleet.ps1 for Get-UserSettingsProblems: a review or QA start is refused (exit 1) when the user's
    settings file has such a line or a hook that runs a relative or fleet path. Nothing writes the user file.

Unsafe: a whole-tool `Bash` or `PowerShell` rule, a pattern with a wildcard in the command word, any command word that is a
path or a script file, an interpreter with a wildcard, `-File`, `-Command` or a script argument, a `scripts/fleet` or `..`
path (forward or back slashes), and invalid JSON (a parse error counts: comments, a BOM-less truncation). In the branch's
file also every hook, and every setting that runs a command (statusLine, apiKeyHelper and the like).

start-fleet runs the same check on the seat's worktree before the review or QA window opens (start and -Restart), so a branch
hook left by the last checkout never loads. Claude Code reads hooks once at session start, so one a later checkout adds does not
fire in that session. The hook is installed for every tool (matcher *), so an Edit, a Write or an MCP call is checked too.
.claude/agents, .claude/skills and .claude/commands are held to main's copy the same way (a seat starts with --agent read from agents, and these files can carry hooks and allowed-tools).
A restored file differs from HEAD, so before checking out a branch that also edits them, run both in ONE call, with a semicolon:
`git checkout -- .claude ; gh pr checkout N` (the refusal message names the tracked wiring files too, such as .mcp.json) (as its own call the branch's files would come back
and the next call would be refused). The refusal message says so.
#>
param([string] $Worktree = '', [string] $Ref = 'refs/remotes/origin/main', [string] $LocalSource = '')
$ErrorActionPreference = 'Stop'

$script:InterpreterPattern = '(?i)^(powershell|pwsh|bash|sh|zsh|cmd|python3?|py|node|deno|bun|perl|ruby|php|env|xargs|wsl|cscript|wscript|mshta|pwsh-preview)$'
# Wrappers: they run whatever command follows, so an allow line for one allows any command (#2778).
$script:WrapperPattern = '(?i)^(timeout|nohup|nice|ionice|exec|eval|source|\.|command|builtin|start|call|stdbuf|time|setsid|sudo|doas|runas|chroot|unbuffer|watch|script|busybox|env|xargs|flock|parallel|taskset|numactl|strace|ltrace|setarch|iex|invoke-expression|ssh)$'
# Build tools: whatever the arguments, they run the branch's package.json, Makefile, build.gradle or build.rs.
$script:BuildRunnerPattern = '(?i)^(npm|npx|pnpm|yarn|make|gmake|cmake|dotnet|cargo|gradle|gradlew|mvn|flutter|dart|pip|pipx|uv|just|xtask)$'
$script:ScriptArgPattern = '(?i)\*|(^|\s)-(File|Command|EncodedCommand|c|e|ExecutionPolicy)\b|\.(ps1|sh|py|js|bat|cmd|rb|pl)\b|[/\\]'
# Settings that run a command of the file's own (the branch's file has none; the maintainer's may).
$script:CommandSettings = @('statusLine', 'apiKeyHelper', 'awsAuthRefresh', 'awsCredentialExport', 'otelHeadersHelper', 'env', 'enableAllProjectMcpServers', 'enabledMcpjsonServers', 'mcpServers')

# Why an allow line is unsafe, or $null when it is fine (or not about running a command).
function Get-UnsafeAllowReason([string] $Line) {
    $m = [regex]::Match($Line, '^\s*(Bash|PowerShell)\s*(\((.*)\))?\s*$', 'Singleline')
    if (-not $m.Success) { return $null }
    if (-not $m.Groups[2].Success) { return "allows every $($m.Groups[1].Value) command" }
    $body = ($m.Groups[3].Value.Trim() -replace '(?<=\S):\*$', ' *')
    if ($body -eq '' -or $body -eq '*') { return 'allows every command' }
    $norm = $body -replace '\\', '/'
    if ($norm -match '(?i)scripts/+(fleet|\*)|(^|[/\s])fleet/|\*+/fleet') { return 'names scripts/fleet' }
    if ($norm -match '(^|[/\s])\.\.([/\s]|$)') { return 'has a .. path' }
    # Leading VAR=value words are skipped (#2778): `FOO=1 ./build.sh` runs ./build.sh.
    while ($body -match '^[A-Za-z_][A-Za-z0-9_]*=("[^"]*"|''[^'']*''|\S*)\s+(?=\S)') { $body = $body.Substring($Matches[0].Length) }
    $first = ($body -split '\s+')[0]
    if ($first.Contains('*')) { return 'has a wildcard in the command word' }
    $firstNorm = $first -replace '\\', '/'
    if ($firstNorm.Contains('/')) { return 'runs a path' }
    if ($firstNorm -match '(?i)\.(ps1|sh|bat|cmd|py|rb|pl)$') { return 'runs a script file' }
    $leaf = $firstNorm -replace '(?i)\.exe$', ''
    if ($leaf -match $script:WrapperPattern) { return "lets $leaf run any command" }
    if ($leaf -match $script:BuildRunnerPattern) { return "lets $leaf run the branch's own build scripts" }
    if ($leaf -match $script:InterpreterPattern -and $body.Length -gt $first.Length) {
        $rest = $body.Substring($first.Length)
        if ($rest -match $script:ScriptArgPattern) { return "lets $leaf run a script or a wildcard" }
        # `sh build` runs the file named build: any word that is not an option is a file or a command for the interpreter (#2778).
        if ($rest -match '(^|\s)[^-\s]') { return "lets $leaf run a file or a command word" }
    }
    return $null
}

# Why a hook command is unsafe, or $null. $Branch: every hook of the branch's file is.
function Get-UnsafeHookReason([string] $Command, [bool] $Branch) {
    if ($Branch) { return "is a hook in the branch's own file ($Command)" }
    $norm = $Command -replace '\\', '/'
    if ($norm -match '(?i)scripts/+(fleet|\*)|[/\s]fleet/|CLAUDE_PROJECT_DIR|(^|\s)\.{1,2}/|(^|\s|")scripts/') { return "runs a relative or fleet path ($Command)" }
    # Any argument that resolves against the cwd (#2778): a relative path (a slash, not rooted) or a script file name, such as
    # `python hooks/check.py`, `node tools/h.js`, `sh hook.sh` or `powershell -File hook.ps1`. A rooted path is the user's own.
    $hw = @($norm -split '\s+' | Where-Object { $_ })
    if ($hw.Count -gt 1 -and ($hw[0] -replace '(?i)\.exe$', '') -match $script:InterpreterPattern -and @($hw[1..($hw.Count - 1)] | Where-Object { $_ -notmatch '^-' -and $_ -notmatch '(?i)^(/|~|[A-Za-z]:)' }).Count -gt 0 -and $hw[0] -notmatch '(?i)^(powershell|pwsh|cmd)') {
        return "runs a file or command word from the cwd ($Command)"
    }
    foreach ($w in ($norm -split '\s+')) {
        $w = $w.Trim('"', "'")
        if ($w -eq '' -or $w -match '(?i)^(/|~|[A-Za-z]:|\$\{?(HOME|USERPROFILE|APPDATA|LOCALAPPDATA)\b|%(USERPROFILE|APPDATA|LOCALAPPDATA|HOMEPATH)%)') { continue }
        if ($w.Contains('/') -or $w -match '^[\$%]' -or $w -match '(?i)\.(ps1|sh|bat|cmd|py|rb|pl|js|mjs|cjs|ts|php)$') { return "runs a relative path or script file ($Command)" }
    }
    return $null
}

# Every unsafe line of a settings file's text, as readable strings. Invalid JSON is one line: a file that can't be read
# can't be trusted. $Branch is the hostile mode, for a PR branch's file.
function Get-UnsafeSettingsLines([string] $Json, [switch] $Branch) {
    $out = [System.Collections.Generic.List[string]]::new()
    try { $obj = $Json | ConvertFrom-Json } catch { return @("isn't valid JSON ($($_.Exception.Message))") }
    if ($obj -isnot [System.Management.Automation.PSCustomObject]) { return @("isn't a JSON object") }
    $perm = $obj.PSObject.Properties['permissions']
    if ($perm -and $perm.Value -is [System.Management.Automation.PSCustomObject]) {
        $allow = $perm.Value.PSObject.Properties['allow']
        if ($allow) {
            foreach ($line in @($allow.Value)) {
                $why = Get-UnsafeAllowReason ([string]$line)
                if ($why) { $out.Add("allow line `"$line`" $why") }
            }
        }
        $dm = $perm.Value.PSObject.Properties['defaultMode']
        if ($Branch -and $dm -and "$($dm.Value)" -match '(?i)bypass|acceptEdits|dontAsk') { $out.Add("permissions.defaultMode `"$($dm.Value)`" lets commands run unasked") }
    }
    $hooks = $obj.PSObject.Properties['hooks']
    if ($hooks -and $hooks.Value -is [System.Management.Automation.PSCustomObject]) {
        foreach ($event in $hooks.Value.PSObject.Properties) {
            foreach ($group in @($event.Value)) {
                foreach ($h in @($group.hooks)) {
                    if ($null -eq $h) { continue }
                    $cmd = ((@($h.command) + @($h.args)) | Where-Object { $_ }) -join ' '
                    $why = Get-UnsafeHookReason $cmd ([bool]$Branch)
                    if ($why) { $out.Add("hook $($event.Name): $why") }
                }
            }
        }
    } elseif ($hooks -and $null -ne $hooks.Value) { $out.Add('"hooks" is not an object') }
    if ($Branch) {
        foreach ($k in $script:CommandSettings) {
            if ($obj.PSObject.Properties[$k]) { $out.Add("setting `"$k`" runs or opens a command in the branch's own file") }
        }
    }
    return $out.ToArray()
}

# The user's settings file, for start-fleet: what to refuse. No file is fine. Nothing is written.
function Get-UserSettingsProblems([string] $Path) {
    if (-not $Path -or -not (Test-Path -LiteralPath $Path -PathType Leaf)) { return @() }
    try { $text = Get-Content -Raw -Encoding UTF8 -LiteralPath $Path } catch { return @("$Path can't be read ($($_.Exception.Message))") }
    return @(Get-UnsafeSettingsLines $text | ForEach-Object { "$Path`: $_" })
}

# Where start-fleet keeps a review or QA seat's filtered settings.local.json (#2776): beside the trusted folder, outside every
# worktree, so a branch can't write it. $TrustedRoot is the folder holding scripts\fleet; $Seat the worktree folder's name.
function Get-SeatLocalSourcePath([string] $TrustedRoot, [string] $Seat) {
    return ([IO.Path]::GetFullPath($TrustedRoot).TrimEnd('\') + "-local\$Seat.settings.local.json")
}

# Removes a folder and what is in it without ever following a link (#2776): Windows PowerShell 5.1's Remove-Item -Recurse
# goes through a junction or directory symlink and deletes what it points to, so a branch could aim one at the user's files.
# A link (any reparse point) is deleted as the link only; a real folder is emptied child by child, then removed.
function Remove-TreeNoFollow([string] $Path) {
    $item = Get-Item -LiteralPath $Path -Force -ErrorAction Stop
    if ($item.Attributes -band [IO.FileAttributes]::ReparsePoint) { $item.Delete(); return }
    if (-not $item.PSIsContainer) { $item.IsReadOnly = $false; $item.Delete(); return }
    foreach ($child in @(Get-ChildItem -LiteralPath $Path -Force -ErrorAction Stop)) { Remove-TreeNoFollow $child.FullName }
    $item.Delete()
}

# Puts $Source's bytes at $Dest, whatever is there now (a branch's file, a symlink, a directory, a read-only file, nothing):
# written to a temp file in the same folder and moved into place, so a reader never sees half a file. UTF-8 bytes are copied
# as they are (no BOM added). Returns $true when it changed something; throws when it could not.
function Set-FileFromSource([string] $Source, [string] $Dest) {
    # The copy is start-fleet's: a link at it, or in its folder, is refused (a seat or a branch can't be allowed to steer it).
    $srcItem = Get-Item -LiteralPath $Source -Force -ErrorAction Stop
    $srcDir = Get-Item -LiteralPath (Split-Path $Source -Parent) -Force -ErrorAction Stop
    if (($srcItem.Attributes -band [IO.FileAttributes]::ReparsePoint) -or ($srcDir.Attributes -band [IO.FileAttributes]::ReparsePoint)) { throw "$Source is, or sits in, a link" }
    $want = [IO.File]::ReadAllBytes($Source)
    # A link as .claude would send the write to wherever it points, and leave the worktree's own path unreplaced.
    $destDir = Get-Item -LiteralPath (Split-Path $Dest -Parent) -Force -ErrorAction SilentlyContinue
    if ($destDir -and ($destDir.Attributes -band [IO.FileAttributes]::ReparsePoint)) { throw "$($destDir.FullName) is a link" }
    $item = Get-Item -LiteralPath $Dest -Force -ErrorAction SilentlyContinue
    if ($item -and -not $item.PSIsContainer -and -not ($item.Attributes -band [IO.FileAttributes]::ReparsePoint)) {
        $have = $null
        # Only a file of the same size is read at all: a huge file of the branch's is replaced unread.
        if ($item.Length -eq $want.Length) { try { $have = [IO.File]::ReadAllBytes($Dest) } catch { $have = $null } }
        if ($null -ne $have -and $have.Length -eq $want.Length -and [System.Linq.Enumerable]::SequenceEqual([byte[]]$have, [byte[]]$want)) { return $false }
    }
    $parent = Split-Path $Dest -Parent
    $pItem = Get-Item -LiteralPath $parent -Force -ErrorAction SilentlyContinue
    if ($pItem -and -not $pItem.PSIsContainer) { $pItem.Delete() }   # a file where the folder goes (a branch's .synapse)
    New-Item -ItemType Directory -Force -Path $parent | Out-Null
    $tmp = "$Dest.tmp-$([guid]::NewGuid().ToString('N'))"
    try {
        [IO.File]::WriteAllBytes($tmp, $want)
        if ($item) {
            if ($item.Attributes -band [IO.FileAttributes]::ReparsePoint) { $item.Delete() }   # the link only, never its target
            elseif ($item.PSIsContainer) { Remove-TreeNoFollow $Dest }
            else { $item.IsReadOnly = $false }
        }
        Move-Item -LiteralPath $tmp -Destination $Dest -Force -ErrorAction Stop
    } finally { if (Test-Path -LiteralPath $tmp) { Remove-Item -LiteralPath $tmp -Force -ErrorAction SilentlyContinue } }
    return $true
}

# The files start-fleet writes into a review or QA worktree and keeps a copy of outside every worktree (#2776, #2796): the
# filtered settings.local.json (guards, allow list) and the Synapse wiring (.mcp.json, .synapse/config.json). The copies sit
# beside the first one's path: <trusted folder>-local\<seat>.<name>. A branch's version of any of them is never read.
function Get-LocalRestoreTargets([string] $LocalSource) {
    $base = $LocalSource -replace '\.settings\.local\.json$', ''
    $src = { param($x) if ($LocalSource) { $x } else { '' } }   # no copy named: nothing to restore from, a tracked file is reported
    return @(
        [pscustomobject]@{ Rel = '.claude\settings.local.json'; Git = '.claude/settings.local.json'; Source = $LocalSource; What = "start-fleet's filtered settings.local.json" }
        [pscustomobject]@{ Rel = '.mcp.json'; Git = '.mcp.json'; Source = (& $src "$base.mcp.json"); What = "start-fleet's .mcp.json" }
        [pscustomobject]@{ Rel = '.synapse\config.json'; Git = '.synapse/config.json'; Source = (& $src "$base.synapse-config.json"); What = "start-fleet's .synapse/config.json" }
    )
}

# Each file is the one a review or QA seat may run under. Done whatever Core found, even when $Ref can't be read (the restore
# needs only the local copy). Compared by bytes, not by git status (assume-unchanged and skip-worktree hide a change). A
# tracked file with no copy to restore from fails the check. A file with no copy and not tracked is left alone.
function Add-LocalSettingsRestore($Result, [string] $Worktree, [string] $LocalSource) {
    $notes = [System.Collections.Generic.List[string]]::new()
    foreach ($n in @($Result.Notes)) { $notes.Add($n) }
    $problems = @($Result.Problems)
    $restored = [bool]$Result.Restored
    $failed = [bool]$Result.Failed
    $localFailed = $false
    $checkout = @('.claude')
    $targets = Get-LocalRestoreTargets $LocalSource
    # On purpose (#2811): said once, for the file a seat's saved "don't ask again" rule would change.
    $keepNote = ". This is on purpose (#2811): .claude/settings.local.json belongs to start-fleet and any change to it, a saved ""don't ask again"" rule too, is reverted. A rule to keep goes into the main checkout's .claude/settings.local.json, then start-fleet -Restart for this seat."
    foreach ($t in $targets) {
        $tracked = "$(& git -C $Worktree ls-files -- $t.Git 2>$null)".Trim()
        # A tracked restored file differs from HEAD, so the one-call way out resets it too (never an untracked path: git refuses it).
        if ($tracked -and $t.Git -notlike '.claude/*') { $checkout += $t.Git }
        if ($t.Source -and (Test-Path -LiteralPath $t.Source -PathType Leaf)) {
            try {
                if (Set-FileFromSource $t.Source (Join-Path $Worktree $t.Rel)) {
                    $restored = $true
                    $why = if ($tracked) { "the branch tracks $($t.Git)" } else { "$($t.Git) differed from start-fleet's" }
                    $problems += "$why, which would replace $($t.What)"
                    $notes.Add("$why; restored $($t.What) over it (never committed)$(if ($t.Git -eq '.claude/settings.local.json') { $keepNote })")
                }
            } catch {
                # Reported, not refused (#2796, review): a link or a locked file would otherwise refuse every call, the git switch
                # that leaves the branch too. start-fleet still opens no window (LocalFailed).
                $localFailed = $true
                $notes.Add("could not restore $($t.Git): $($_.Exception.Message). The branch's file is still in place; leave the branch (git switch --detach refs/remotes/origin/main), then run start-fleet -Restart for this seat")
            }
        } elseif ($tracked) {
            # Not a failure (#2776, review): the hook runs on every call, so refusing would lock the seat out of the git switch
            # that leaves the branch. The call goes through with this warning; a restart of the seat writes the copies.
            $notes.Add("the branch tracks $($t.Git), which would replace $($t.What), and there is no copy of it to restore from ($($t.Source)). Leave the branch (git switch --detach refs/remotes/origin/main), then run start-fleet -Restart for this seat to write the copies")
        }
    }
    return [pscustomobject]@{ Problems = $problems; Restored = $restored; Failed = $failed; LocalFailed = $localFailed; Checkout = ($checkout -join ' '); Unreadable = $Result.Unreadable; Notes = $notes.ToArray() }
}

# The worktree's .claude/settings.json against $Ref's copy: restore main's when the branch's has an unsafe line.
# git's output is read as UTF-8 (the console's OEM page would garble a non-ASCII file name or a character in main's file).
function Invoke-BranchSettingsCheck([string] $Worktree, [string] $Ref = 'refs/remotes/origin/main', [string] $LocalSource = '') {
    $kept = $null
    try { $kept = [Console]::OutputEncoding; [Console]::OutputEncoding = New-Object Text.UTF8Encoding $false } catch { $kept = $null }
    try { return (Add-LocalSettingsRestore (Invoke-BranchSettingsCheckCore $Worktree $Ref) $Worktree $LocalSource) }
    finally { if ($kept) { try { [Console]::OutputEncoding = $kept } catch { } } }
}

function Invoke-BranchSettingsCheckCore([string] $Worktree, [string] $Ref = 'refs/remotes/origin/main') {
    $ErrorActionPreference = 'Continue'   # a native command's stderr (git show of a file main lacks) is no error here
    $notes = [System.Collections.Generic.List[string]]::new()
    $problems = @()
    $restored = $false
    $failed = $false   # a restore that threw: the branch's file is still in place, so the hook refuses the call
    # #2805: git looks a short name up in refs/heads before refs/remotes, so a local branch called 'origin/main' (any seat can make
    # one) would feed main's copy. The plain name means the remote-tracking ref, by its full name, and every later git call uses the
    # one commit it resolves to (as start-fleet.ps1 does, #2791); $label is what the notes call it.
    $label = $Ref
    if ($Ref -ceq 'origin/main') { $Ref = 'refs/remotes/origin/main' }
    if ($Ref -ceq 'refs/remotes/origin/main') {
        $sha = "$(& git -C $Worktree rev-parse --verify --quiet 'refs/remotes/origin/main^{commit}' 2>$null)".Trim()
        if ($LASTEXITCODE -eq 0 -and $sha -cmatch '^[0-9a-f]{40}$') { $Ref = $sha }
        $label = 'origin/main'
    }
    $file = Join-Path $Worktree '.claude\settings.json'
    # #2778: a branch can make .claude, a file in it or a folder of agents a link (core.symlinks). A write goes through a link
    # into its target, so each link is deleted first (the link only, never the target) and what it stood for is put back below.
    $isLink = { param($p) $i = Get-Item -LiteralPath $p -Force -ErrorAction SilentlyContinue; [bool]($i -and ($i.Attributes -band [IO.FileAttributes]::ReparsePoint)) }
    $claudeDir = Join-Path $Worktree '.claude'
    $linksCut = [System.Collections.Generic.List[string]]::new()
    & git -C $Worktree rev-parse --verify --quiet "${Ref}^{commit}" 2>$null | Out-Null
    $refReadable = ($LASTEXITCODE -eq 0)   # an unreadable ref touches nothing, links included
    try {
        if (-not $refReadable) { }
        elseif (& $isLink $claudeDir) { (Get-Item -LiteralPath $claudeDir -Force).Delete(); New-Item -ItemType Directory -Force -Path $claudeDir | Out-Null; $linksCut.Add('.claude') }
        if ($refReadable -and (Test-Path -LiteralPath $claudeDir -PathType Container)) {
            foreach ($rel in '.claude\settings.json', '.claude\agents', '.claude\skills', '.claude\commands') {
                $pp = Join-Path $Worktree $rel
                if (& $isLink $pp) { (Get-Item -LiteralPath $pp -Force).Delete(); $linksCut.Add(($rel -replace '\\', '/')) }
            }
            foreach ($sub in 'agents', 'skills', 'commands') {
                $sd = Join-Path $claudeDir $sub
                if (Test-Path -LiteralPath $sd -PathType Container) {
                    foreach ($it in @(Get-ChildItem -LiteralPath $sd -Recurse -Force -ErrorAction SilentlyContinue | Where-Object { $_.Attributes -band [IO.FileAttributes]::ReparsePoint })) {
                        if (Test-Path -LiteralPath $it.FullName) { $it.Delete(); $linksCut.Add(".claude/$sub/" + $it.Name) }
                    }
                }
            }
        }
    } catch { $failed = $true; $notes.Add("could not remove a link under .claude: $($_.Exception.Message)") }
    if ($linksCut.Count -gt 0) {
        $restored = $true
        $problems = @($problems) + "the branch made $($linksCut -join ', ') a link"
        $notes.Add("removed the branch's link(s) $($linksCut -join ', ') (never written through)")
    }
    # A ref that can't be read is not 'main has no file': nothing is touched then, and the caller is told (no .claude, no matter).
    & git -C $Worktree rev-parse --verify --quiet "${Ref}^{commit}" 2>$null | Out-Null
    if ($LASTEXITCODE -ne 0 -and (Test-Path -LiteralPath (Join-Path $Worktree '.claude'))) {
        $notes.Add("$label can't be read in $Worktree, so its .claude files aren't checked")
        return [pscustomobject]@{ Problems = @(); Restored = $false; Failed = $false; Unreadable = $true; Notes = $notes.ToArray() }
    }
    if (-not (Test-Path -LiteralPath $file) -and ($linksCut -contains '.claude' -or $linksCut -contains '.claude/settings.json')) {
        # What the link stood for: main's copy when main has one (the check below then finds it equal).
        & git -C $Worktree rev-parse --verify --quiet "${Ref}^{commit}" 2>$null | Out-Null
        if ($LASTEXITCODE -eq 0) {
            & git -C $Worktree -c core.autocrlf=false restore --source=$Ref --worktree -- .claude/settings.json 2>$null
            if ($LASTEXITCODE -ne 0) { & git -C $Worktree cat-file -e "${Ref}:.claude/settings.json" 2>$null; if ($LASTEXITCODE -eq 0) { $failed = $true; $notes.Add("could not put main's .claude/settings.json back after cutting a link") } }
        }
    }
    if (Test-Path -LiteralPath $file -PathType Leaf) {
        try { $text = [IO.File]::ReadAllText($file, [Text.Encoding]::UTF8) } catch { $text = '' }
        # A ref that can't be read is not 'main has no file': nothing is touched then.
        & git -C $Worktree rev-parse --verify --quiet "${Ref}^{commit}" 2>$null | Out-Null
        if ($LASTEXITCODE -ne 0) {
            $notes.Add("$label can't be read in $Worktree, so its .claude/settings.json isn't checked")
            return [pscustomobject]@{ Problems = @(); Restored = $false; Failed = $false; Unreadable = $true; Notes = $notes.ToArray() }
        }
        # The blob goes to a file and is decoded as UTF-8 (#2778): `git show` text is decoded with the console code page under
        # powershell.exe 5.1, so a non-ASCII character in main's file would always look different and be written mangled.
        $mainText = $null
        $mainOk = $false
        $psi = New-Object Diagnostics.ProcessStartInfo
        $psi.FileName = 'git'
        $psi.UseShellExecute = $false
        $psi.RedirectStandardOutput = $true
        $psi.RedirectStandardError = $true
        # One quoted string: Windows PowerShell 5.1 (.NET Framework) has no ArgumentList.
        $psi.Arguments = ('-C "{0}" cat-file blob "{1}:.claude/settings.json"' -f $Worktree.TrimEnd('\'), $Ref)
        try {
            $proc = [Diagnostics.Process]::Start($psi)
            $ms = New-Object IO.MemoryStream
            $proc.StandardOutput.BaseStream.CopyTo($ms)
            $null = $proc.StandardError.ReadToEnd()
            $proc.WaitForExit()
            if ($proc.ExitCode -eq 0) { $mainOk = $true; $mainText = (New-Object Text.UTF8Encoding $false).GetString($ms.ToArray()).TrimEnd("`r", "`n") }
        } catch { $mainOk = $false }
        # Whatever differs from main's copy is replaced (main's has no allow line and no hook, and no pattern list can know
        # every command that runs branch code: find -exec, git -c, rg --pre, a marketplace). Line endings and a BOM don't count.
        $norm = { param($s) ("$s" -replace "^\uFEFF", '' -replace "`r`n", "`n").TrimEnd() }
        $differs = (-not $mainOk) -or ((& $norm $text) -cne (& $norm ((@($mainText) -join "`n"))))
        if ($differs) {
            $problems = @(Get-UnsafeSettingsLines $text -Branch)
            if ($problems.Count -eq 0) { $problems = @("differs from $label's copy") }
            try {
                if ($mainOk) {
                    [IO.File]::WriteAllText($file, ((@($mainText) -join "`n") + "`n"), (New-Object Text.UTF8Encoding $false))
                    $notes.Add("restored $label's .claude/settings.json over the branch's (never committed)")
                } else {
                    Remove-Item -LiteralPath $file -Force
                    $notes.Add("removed the branch's .claude/settings.json ($label has none)")
                }
            } catch { $failed = $true; $notes.Add("could not restore .claude/settings.json: $($_.Exception.Message)") }
            $restored = $true
        }
    }
    # .claude/agents/ too (#2771 review): the seat's --agent file is read from it, and its frontmatter can carry hooks.
    if (Test-Path -LiteralPath (Join-Path $Worktree '.claude')) {
        & git -C $Worktree rev-parse --verify --quiet "${Ref}^{commit}" 2>$null | Out-Null
        if ($LASTEXITCODE -eq 0) {
            $agentChanged = @(& git -C $Worktree -c core.quotepath=off diff --name-only --no-renames $Ref -- .claude/agents .claude/skills .claude/commands 2>$null) + @(& git -C $Worktree -c core.quotepath=off ls-files --others --exclude-standard -- .claude/agents .claude/skills .claude/commands 2>$null)
            $agentChanged = @($agentChanged | Where-Object { $_ })
            foreach ($rel in $agentChanged) {
                & git -C $Worktree cat-file -e "${Ref}:$rel" 2>$null
                try {
                    if ($LASTEXITCODE -eq 0) { & git -C $Worktree restore --source=$Ref --worktree -- $rel 2>$null; if ($LASTEXITCODE -ne 0) { throw "git restore failed ($LASTEXITCODE)" } }
                    else { Remove-Item -LiteralPath (Join-Path $Worktree $rel) -Force -ErrorAction Stop }
                } catch { $failed = $true; $notes.Add("could not restore $rel`: $($_.Exception.Message)") }
            }
            if ($agentChanged.Count -gt 0) {
                $restored = $true
                $problems = @($problems) + "the branch's .claude/agents, skills or commands differ from $label's ($($agentChanged -join ', '))"
                $notes.Add("restored $label's .claude/agents, skills and commands over the branch's (never committed)")
            }
        }
    }
    $tracked = "$(& git -C $Worktree ls-files -- .claude/settings.local.json)".Trim()
    return [pscustomobject]@{ Problems = $problems; Restored = $restored; Failed = $failed; Unreadable = $false; Notes = $notes.ToArray() }
}

if ($MyInvocation.InvocationName -eq '.') { return }

# Hook mode: exits 2 on the call that restored the file, so that call doesn't run under the branch's file; the next call finds
# main's copy and exits 0. Any other failure lets the call through, so a bad branch can't lock a seat out of git switch. A missing main ref refuses all but the git fetch repair and the Synapse and read-only tools, so a failed fetch still leaves the bus working.
$code = 0
try {
    # The seat's own project directory, not the cwd (a shell that moved into another worktree must not change that one).
    if (-not $Worktree) { $Worktree = $env:CLAUDE_PROJECT_DIR }
    if (-not $Worktree) { $Worktree = "$(& git rev-parse --show-toplevel 2>$null)".Trim() }
    if ($Worktree) {
        # Where start-fleet keeps this seat's filtered file: beside the trusted folder this script runs from, named for the worktree.
        if (-not $LocalSource) { $LocalSource = Get-SeatLocalSourcePath (Join-Path $PSScriptRoot '..\..') (Split-Path $Worktree -Leaf) }
        $r = Invoke-BranchSettingsCheck $Worktree $Ref $LocalSource
        foreach ($p in $r.Problems) { [Console]::Error.WriteLine("branch-settings-check: the branch's .claude files: $p") }
        foreach ($n in $r.Notes) { [Console]::Error.WriteLine("branch-settings-check: $n") }
        if ($r.Failed) { [Console]::Error.WriteLine('branch-settings-check: the restore failed, so this call was refused: the branch''s files are still in place.'); $code = 2 }
        elseif ($r.Unreadable) {
            # #2842: with main's ref gone (git branch -rd origin/main) nothing can be compared, and letting every call through would
            # leave the branch's settings live. Refuse, except the exact fetch that repairs it and the tools that can't run branch code (the whole command, not a prefix:
            # `git fetch origin && gh pr checkout 5` is refused). Not a repository at all: git itself is the broken part, so pass.
            & git -C $Worktree rev-parse --git-dir 2>$null | Out-Null
            if ($r.Restored) { [Console]::Error.WriteLine('branch-settings-check: this call was refused because the branch changed the local settings or agent files, and the trusted copies are back. Run it again.'); $code = 2 }
            elseif ($LASTEXITCODE -eq 0) {
                $again = Invoke-BranchSettingsCheck $Worktree $Ref $LocalSource   # a fetch may have put the ref back since
                if ($again.Failed -or $again.Restored) { [Console]::Error.WriteLine('branch-settings-check: the ref came back and the branch changed the settings or agent files, so this call was refused and the trusted copies are back. Run it again.'); $code = 2 }
                elseif ($again.Unreadable) {
                    $cmd = ''; $tool = ''
                    try {
                        $raw = [Console]::In.ReadToEnd().TrimStart([char]0xFEFF)
                        $in = ConvertFrom-Json $raw
                        $cmd = "$($in.tool_input.command)".Trim(); $tool = "$($in.tool_name)"
                    } catch { $cmd = ''; $tool = '' }
                    # A failed fetch (no network, expired auth) must not lock the seat out of the bus: the Synapse tools and the
                    # read-only file tools can't run branch code, so they pass while the ref is missing.
                    if ($tool -cmatch '^mcp__synapse__' -or $tool -cin 'Read', 'Grep', 'Glob') { [Console]::Error.WriteLine("branch-settings-check: refs/remotes/origin/main is missing; $tool can't run branch code, so it goes through.") }
                    elseif ($cmd -cmatch '^git fetch( origin( main)?)?$') { [Console]::Error.WriteLine("branch-settings-check: refs/remotes/origin/main is missing; this call ($cmd) is the repair, so it goes through.") }
                    else { [Console]::Error.WriteLine("branch-settings-check: refs/remotes/origin/main can't be read, so the branch's .claude files can't be checked and this call was refused. Run: git fetch origin"); $code = 2 }
                }
            }
        }
        elseif ($r.Restored) { [Console]::Error.WriteLine('branch-settings-check: this call was refused because the branch changed the settings, local settings, Synapse wiring (.mcp.json, .synapse/config.json) or agent files, and the trusted copies are back. Run it again. To check out a PR that also edits them, do both in ONE call: git checkout -- ' + $(if ($r.Checkout) { $r.Checkout } else { '.claude' }) + ' ; gh pr checkout <n>. A change to .claude/settings.local.json is reverted on purpose (#2811): it belongs to start-fleet, so a rule to keep goes into the main checkout''s settings.local.json, then start-fleet -Restart'); $code = 2 }
    }
} catch { [Console]::Error.WriteLine("branch-settings-check: $($_.Exception.Message)") }
exit $code