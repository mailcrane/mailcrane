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
    a copy start-fleet keeps outside every worktree (<trusted folder>-local\<seat>.settings.local.json), and say so. Nothing of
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
`git checkout -- .claude ; gh pr checkout N` (as its own call the branch's files would come back
and the next call would be refused). The refusal message says so.
#>
param([string] $Worktree = '', [string] $Ref = 'refs/remotes/origin/main', [string] $LocalSource = '')
$ErrorActionPreference = 'Stop'

$script:InterpreterPattern = '(?i)^(powershell|pwsh|bash|sh|zsh|cmd|python3?|py|node|deno|bun|perl|ruby|php|env|xargs|wsl|cscript|wscript|mshta|pwsh-preview)$'
# Wrappers: they run whatever command follows, so an allow line for one allows any command (#2778).
$script:WrapperPattern = '(?i)^(timeout|nohup|nice|ionice|exec|eval|source|\.|command|builtin|start|call|stdbuf|time|setsid|sudo|doas|runas|chroot|unbuffer|watch|script|busybox|env|xargs|flock|parallel|taskset|numactl|strace|ltrace|setarch|start-process|saps|invoke-command|icm|invoke-item|ii|&|iex|invoke-expression|ssh)$'
# Build tools: whatever the arguments, they run the branch's package.json, Makefile, build.gradle or build.rs.
$script:BuildRunnerPattern = '(?i)^(npm|npx|pnpm|yarn|make|gmake|cmake|dotnet|cargo|gradle|gradlew|mvn|flutter|dart|pip|pipx|uv|just|xtask|go|pytest|py\.test|bundle|bundler|rake|poetry|tox|nox|bazel|bazelisk|ninja|msbuild|ant|sbt|composer)$'
$script:ScriptArgPattern = '(?i)\*|(^|\s)-(File|Command|EncodedCommand|c|e|ExecutionPolicy)\b|\.(ps1|sh|py|js|bat|cmd|rb|pl)\b|[/\\]'
# What Claude Code reads from .claude/ besides the two settings files (checked on their own): held to main's copy (#2778). Not the
# whole folder: Claude Code writes its own files there (a scheduled-tasks lock, for one) and removing them would break a seat.
$script:HeldClaudePaths = @('.claude/agents', '.claude/skills', '.claude/commands', '.claude/rules', '.claude/output-styles', '.claude/hooks', '.claude/plugins', '.claude/CLAUDE.md')
# Settings that run a command of the file's own (the branch's file has none; the maintainer's may).
$script:CommandSettings = @('statusLine', 'apiKeyHelper', 'awsAuthRefresh', 'awsCredentialExport', 'otelHeadersHelper', 'env', 'enableAllProjectMcpServers', 'enabledMcpjsonServers', 'mcpServers')

# The trusted copy's scripts folder, forward slashes (the folder start-fleet's Get-TrustedFleetScripts names).
function Get-TrustedScriptsForCheck {
    $base = if ($env:LOCALAPPDATA) { $env:LOCALAPPDATA } else { Join-Path $env:USERPROFILE 'AppData\Local' }
    $root = if ($env:MAILCRANE_TRUSTED_DIR) { $env:MAILCRANE_TRUSTED_DIR } else { Join-Path $base 'mailcrane\fleet-trusted' }
    return ((Join-Path $root 'scripts\fleet') -replace '\\', '/').TrimEnd('/')
}

# Why an allow line is unsafe, or $null when it is fine (or not about running a command). $Trusted: the trusted copy's scripts
# folder (default Get-TrustedScriptsForCheck): a line that runs one of its scripts by absolute path is the form the guard tells
# seats to use, and a branch can't write that copy (#2778).
function Get-UnsafeAllowReason([string] $Line, [string] $Trusted = '') {
    $m = [regex]::Match($Line, '^\s*(Bash|PowerShell)\s*(\((.*)\))?\s*$', 'Singleline')
    if (-not $m.Success) { return $null }
    if (-not $m.Groups[2].Success) { return "allows every $($m.Groups[1].Value) command" }
    $body = ($m.Groups[3].Value.Trim() -replace '(?<=\S):\*$', ' *')
    if ($body -eq '' -or $body -eq '*') { return 'allows every command' }
    $norm = $body -replace '\\', '/'
    if ($norm -match '(^|[/\s])\.\.([/\s]|$)') { return 'has a .. path' }
    if (-not $Trusted) { $Trusted = Get-TrustedScriptsForCheck }
    if ($Trusted -match '^[A-Za-z]:/' -and $Trusted -notmatch '[\s"''`$;&|()*?]') {
        $tre = '(?i)^((powershell|pwsh)(\.exe)?\s+(-(NoProfile|NoLogo|NonInteractive)\s+|-ExecutionPolicy\s+\w+\s+)*(-File\s+)?)?"?' + [regex]::Escape($Trusted) + '/[A-Za-z0-9_.-]+\.ps1"?(\s.*)?$'
        if ($norm -match $tre) { return $null }
    }
    if ($norm -match '(?i)scripts/+(fleet|\*)|(^|[/\s])fleet/|\*+/fleet') { return 'names scripts/fleet' }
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
    # A trailing wildcard lets an option run a command (#2778): find -exec, rg --pre, fd -x, and git's fetch --upload-pack,
    # grep -O, rebase --exec and the like. git with a wildcard in the place of the subcommand is the same.
    if ($leaf -match '^(find|rg|fd)$' -and $body -match '\*\s*$') { return "has a wildcard after $leaf, which an option such as -exec or --pre turns into a command" }
    if ($leaf -eq 'git' -and $body -match '\*\s*$' -and ($body -match '^git(\.exe)?\s+(-|\*)' -or $body -match '(?i)^git(\.exe)?\s+(fetch|pull|push|clone|ls-remote|rebase|bisect|difftool|mergetool|submodule|grep|archive|filter-branch|daemon|am|config|alias|help)\b')) { return "has a wildcard after git $(($body -split '\s+')[1]), where an option or a config line runs a command" }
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

# Why a command the user's file runs (a hook, statusLine, apiKeyHelper and the like) is unsafe by its command word, or $null (#2778):
# the same word checks as an allow line. Leading VAR=value words are skipped; a wrapper or a build runner runs the branch's files
# from the seat's cwd; a command word that is a relative path or a script file name resolves against it too. A rooted command
# (C:/tools/x.exe, ~/x, $HOME/x) is the user's own. Quotes around the word are dropped.
function Get-UnsafeCommandReason([string] $Command) {
    $body = "$Command".Trim()
    while ($body -match '^[A-Za-z_][A-Za-z0-9_]*=("[^"]*"|''[^'']*''|\S*)\s+(?=\S)') { $body = $body.Substring($Matches[0].Length) }
    $first = (($body -split '\s+')[0]).Trim('"', "'")
    if ($first -eq '') { return $null }
    $fn = $first -replace '\\', '/'
    $rooted = $fn -match '(?i)^(/|~|[A-Za-z]:|\$\{?(HOME|USERPROFILE|APPDATA|LOCALAPPDATA)\b|%(USERPROFILE|APPDATA|LOCALAPPDATA|HOMEPATH)%)'
    if (-not $rooted -and ($fn.Contains('/') -or $fn -match '(?i)\.(ps1|sh|bat|cmd|py|rb|pl|js|mjs|cjs|ts|php)$' -or $fn -match '^[\$%]')) { return "its command word $first is a relative path or script file ($Command)" }
    $leaf = ($fn -replace '^.*/', '') -replace '(?i)\.exe$', ''
    if ($leaf -match $script:WrapperPattern) { return "its command word $leaf runs any command ($Command)" }
    if ($leaf -match $script:BuildRunnerPattern) { return "its command word $leaf runs the branch's own build scripts ($Command)" }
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
                    if (-not $why) { $why = Get-UnsafeCommandReason $cmd }
                    if ($why) { $out.Add("hook $($event.Name): $why") }
                }
            }
        }
    } elseif ($hooks -and $null -ne $hooks.Value) { $out.Add('"hooks" is not an object') }
    if (-not $Branch) {
        # The user's own commands run from the seat's cwd too (#2778): a relative statusLine command, or an apiKeyHelper that is a wrapper.
        foreach ($k in 'statusLine', 'apiKeyHelper', 'awsAuthRefresh', 'awsCredentialExport', 'otelHeadersHelper') {
            $prop = $obj.PSObject.Properties[$k]
            if (-not $prop -or $null -eq $prop.Value) { continue }
            $c = if ($prop.Value -is [string]) { $prop.Value } elseif ($prop.Value -is [System.Management.Automation.PSCustomObject] -and $prop.Value.PSObject.Properties['command']) { ((@($prop.Value.command) + @($prop.Value.args)) | Where-Object { $_ }) -join ' ' } else { '' }
            if (-not $c) { continue }
            $why = Get-UnsafeHookReason $c $false
            if (-not $why) { $why = Get-UnsafeCommandReason $c }
            if ($why) { $out.Add("setting `"$k`": $why") }
        }
    }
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
    New-Item -ItemType Directory -Force -Path (Split-Path $Dest -Parent) | Out-Null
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

# #2776: start-fleet's filtered settings.local.json (guards, allow list) is the only one a review or QA seat may run under.
# Done whatever Core found, even when $Ref can't be read (the restore needs only the local copy). Compared by bytes, not by
# git status (assume-unchanged and skip-worktree hide a change). A tracked file with no copy to restore from fails the check.
function Add-LocalSettingsRestore($Result, [string] $Worktree, [string] $LocalSource) {
    $notes = [System.Collections.Generic.List[string]]::new()
    foreach ($n in @($Result.Notes)) { $notes.Add($n) }
    $problems = @($Result.Problems)
    $restored = [bool]$Result.Restored
    $failed = [bool]$Result.Failed
    $tracked = "$(& git -C $Worktree ls-files -- .claude/settings.local.json 2>$null)".Trim()
    if ($LocalSource -and (Test-Path -LiteralPath $LocalSource -PathType Leaf)) {
        $localFile = Join-Path $Worktree '.claude\settings.local.json'
        try {
            if (Set-FileFromSource $LocalSource $localFile) {
                $restored = $true
                $why = if ($tracked) { "the branch tracks .claude/settings.local.json" } else { ".claude/settings.local.json differed from start-fleet's" }
                $problems += "$why, which would replace start-fleet's filtered file"
                $notes.Add("$why; restored start-fleet's filtered settings.local.json over it (never committed). This is on purpose (#2811): .claude/settings.local.json belongs to start-fleet and any change to it, a saved ""don't ask again"" rule too, is reverted. A rule to keep goes into the main checkout's .claude/settings.local.json, then start-fleet -Restart for this seat.")
            }
        } catch { $failed = $true; $notes.Add("could not restore .claude/settings.local.json: $($_.Exception.Message)") }
    } elseif ($tracked) {
        # Not a failure (#2776, review): the hook runs on every call, so refusing here would lock the seat out of the git switch
        # that leaves the branch. The call goes through with this warning; a restart of the seat writes the copy.
        $notes.Add("the branch tracks .claude/settings.local.json, which would replace start-fleet's filtered file, and there is no copy of it to restore from ($LocalSource). Leave the branch (git switch --detach refs/remotes/origin/main), then run start-fleet -Restart for this seat to write the copy")
    }
    return [pscustomobject]@{ Problems = $problems; Restored = $restored; Failed = $failed; Unreadable = $Result.Unreadable; Notes = $notes.ToArray() }
}

# The worktree's .claude/settings.json against $Ref's copy: restore main's when the branch's has an unsafe line.
# git's output is read as UTF-8 (the console's OEM page would garble a non-ASCII file name or a character in main's file).
function Invoke-BranchSettingsCheck([string] $Worktree, [string] $Ref = 'refs/remotes/origin/main', [string] $LocalSource = '') {
    $kept = $null
    try { $kept = [Console]::OutputEncoding; [Console]::OutputEncoding = New-Object Text.UTF8Encoding $false } catch { $kept = $null }
    try { return (Add-LocalSettingsRestore (Invoke-BranchSettingsCheckCore $Worktree $Ref) $Worktree $LocalSource) }
    finally { if ($kept) { try { [Console]::OutputEncoding = $kept } catch { } } }
}

# The result when $Ref can't be read (#2778): nothing is touched, as before, and the caller is told. With no main to compare to
# nothing can be restored, so when the branch's own settings.json has an unsafe line, hook or command setting it is still live:
# that is a failure (the hook refuses the call, but lets git fetch, checkout, restore and switch through), not a pass. The trusted
# copy holds scripts/fleet only, so it has no settings.json to fall back to.
function New-UnreadableRefResult([string] $Worktree, [string] $Label, $Notes, [string] $Why) {
    $file = Join-Path $Worktree '.claude\settings.json'
    $bad = @()
    if (Test-Path -LiteralPath $file -PathType Leaf) {
        try { $bad = @(Get-UnsafeSettingsLines ([IO.File]::ReadAllText($file, [Text.Encoding]::UTF8)) -Branch) } catch { $bad = @("can't be read ($($_.Exception.Message))") }
    }
    $Notes.Add("$Label can't be read in $Worktree, so its $Why aren't checked")
    $failed = $bad.Count -gt 0
    if ($failed) { $Notes.Add("the branch's .claude/settings.json is live and has: $($bad -join '; '). Run git fetch origin (or git switch --detach origin/main) so $Label can be read; the hook lets git fetch, checkout, restore and switch through") }
    return [pscustomobject]@{ Problems = $bad; Restored = $false; Failed = $failed; Unreadable = $true; Notes = $Notes.ToArray() }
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
            foreach ($rel in @('.claude\settings.json') + @($script:HeldClaudePaths | ForEach-Object { $_ -replace '/', '\' })) {
                $pp = Join-Path $Worktree $rel
                if (& $isLink $pp) { (Get-Item -LiteralPath $pp -Force).Delete(); $linksCut.Add(($rel -replace '\\', '/')) }
            }
            foreach ($sub in @($script:HeldClaudePaths | Where-Object { $_ -notmatch '\.md$' } | ForEach-Object { $_ -replace '^\.claude/', '' })) {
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
        return (New-UnreadableRefResult $Worktree $label $notes '.claude files')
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
            return (New-UnreadableRefResult $Worktree $label $notes '.claude/settings.json')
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
            # Against the merge base, not main's tip (#2778): a branch cut before main changed one of these files would otherwise look
            # dirty for main's newer copy. What differs from the base is the branch's own change (or an added file). The other config
            # Claude Code reads from .claude/ (rules, output styles, hooks, plugins, CLAUDE.md) is held too, not only agents, skills and commands.
            $base = "$(& git -C $Worktree merge-base $Ref HEAD 2>$null)".Trim()
            if ($LASTEXITCODE -ne 0 -or $base -cnotmatch '^[0-9a-f]{40}$') { $base = $Ref }
            $held = $script:HeldClaudePaths
            $agentChanged = @(& git -C $Worktree -c core.quotepath=off diff --name-only --no-renames $base -- @held 2>$null) + @(& git -C $Worktree -c core.quotepath=off ls-files --others --exclude-standard -- @held 2>$null)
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
                $problems = @($problems) + "the branch's .claude files (agents, skills, commands and the rest but settings) differ from $label's ($($agentChanged -join ', '))"
                $notes.Add("restored $label's other .claude files (agents, skills, commands) over the branch's (never committed)")
            }
        }
    }
    $tracked = "$(& git -C $Worktree ls-files -- .claude/settings.local.json)".Trim()
    return [pscustomobject]@{ Problems = $problems; Restored = $restored; Failed = $failed; Unreadable = $false; Notes = $notes.ToArray() }
}

# After a failed restore (#2778): is the hook's tool call a plain git checkout, restore, switch or fetch, the repair? $Json is the
# hook's stdin. One command only: a separator, a pipe, a redirect, a substitution or a newline makes it something else.
function Test-RepairCommand([string] $Json) {
    try { $o = $Json | ConvertFrom-Json } catch { return $false }
    if ($null -eq $o) { return $false }
    $tool = $o.PSObject.Properties['tool_input']
    if (-not $tool -or $tool.Value -isnot [System.Management.Automation.PSCustomObject]) { return $false }
    $c = $tool.Value.PSObject.Properties['command']
    if (-not $c -or $c.Value -isnot [string]) { return $false }
    $cmd = $c.Value
    if ($cmd -match '[;&|`<>\r\n]|\$\(') { return $false }
    $m = [regex]::Match($cmd, '(?i)^\s*git(\.exe)?(\s+(?-i:-C)\s+("[^"]+"|\S+))?\s+(checkout|restore|switch|fetch)(\s+(.*))?$')
    if (-not $m.Success) { return $false }
    # Options can name a program (git fetch --upload-pack=<cmd>), and a bare origin/main can name a planted local branch (#2810).
    foreach ($a in @("$($m.Groups[6].Value)".Trim() -split '\s+' | Where-Object { $_ })) {
        if ($a -cmatch '^-' -and $a -cnotin '--', '--detach', '-q', '--quiet', '--worktree', '--staged', '--source=refs/remotes/origin/main') { return $false }
        if ($a -ceq 'origin/main') { return $false }
    }
    return $true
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
        if ($r.Failed) {
            # A failed restore must not lock the seat out of the very command that repairs it (#2778): a plain git checkout,
            # restore, switch or fetch goes through (stdin is read only now, so a call that needs no repair never waits on it).
            # With the ref unreadable too (item 5), the Synapse and read-only tools pass as well, so a failed fetch leaves the bus working (#2887).
            $stdin = ''
            try { if ([Console]::IsInputRedirected) { $stdin = [Console]::In.ReadToEnd() } } catch { $stdin = '' }
            $tool0 = ''; try { $tool0 = "$((ConvertFrom-Json $stdin.TrimStart([char]0xFEFF)).tool_name)" } catch { $tool0 = '' }
            if (Test-RepairCommand $stdin) { [Console]::Error.WriteLine('branch-settings-check: the restore failed and the branch''s files are still in place, but this git command is the repair, so it was let through.') }
            elseif ($r.Unreadable -and ($tool0 -cmatch '^mcp__synapse__' -or $tool0 -cin 'Read', 'Grep', 'Glob')) { [Console]::Error.WriteLine("branch-settings-check: $tool0 can't run branch code, so it goes through.") }
            else { [Console]::Error.WriteLine('branch-settings-check: the restore failed, so this call was refused: the branch''s files are still in place. Only a single git checkout, restore, switch or fetch is let through.'); $code = 2 }
        }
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
                        $raw = if ([Console]::IsInputRedirected) { [Console]::In.ReadToEnd().TrimStart([char]0xFEFF) } else { '' }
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
        elseif ($r.Restored) { [Console]::Error.WriteLine('branch-settings-check: this call was refused because the branch changed the settings, local settings or agent files, and the trusted copies are back. Run it again. To check out a PR that also edits them, do both in ONE call: git checkout -- .claude ; gh pr checkout <n>. A change to .claude/settings.local.json is reverted on purpose (#2811): it belongs to start-fleet, so a rule to keep goes into the main checkout''s settings.local.json, then start-fleet -Restart'); $code = 2 }
    }
} catch { [Console]::Error.WriteLine("branch-settings-check: $($_.Exception.Message)") }
exit $code