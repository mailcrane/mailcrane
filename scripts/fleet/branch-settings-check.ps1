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
$script:WrapperPattern = '(?i)^(timeout|nohup|nice|ionice|exec|eval|source|\.|command|builtin|start|call|stdbuf|time|setsid|sudo|doas|runas|chroot|unbuffer|watch|script|busybox|env|xargs|flock|parallel|taskset|numactl|strace|ltrace|setarch|start-process|saps|invoke-command|icm|invoke-item|ii|&|iex|invoke-expression|ssh|start-job|sajb|foreach-object|%)$'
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
        # -File is required after powershell/pwsh (without it the rest is a -Command string: code), and heavy.ps1 runs any command it is given,
        # so it is not exempt (#2893 review): the build-runner and path checks below see it.
        $tre = '(?i)^((powershell|pwsh)(\.exe)?\s+(-(NoProfile|NoLogo|NonInteractive)\s+|-ExecutionPolicy\s+\w+\s+)*-File\s+)?"?' + [regex]::Escape($Trusted) + '/(?!heavy\.ps1"?(\s|$))[A-Za-z0-9_.-]+\.ps1"?(\s.*)?$'
        if ($norm -match $tre) { return $null }
    }
    if ($norm -match '(?i)scripts/+(fleet|\*)|(^|[/\s])fleet/|\*+/fleet') { return 'names scripts/fleet' }
    # Leading VAR=value words are skipped (#2778): `FOO=1 ./build.sh` runs ./build.sh.
    # Each value is held to the path rules before it is dropped (#2893 review): `GIT_EXTERNAL_DIFF=./x.sh git diff` runs ./x.sh.
    while ($body -match '^[A-Za-z_][A-Za-z0-9_]*=("[^"]*"|''[^'']*''|\S*)\s+(?=\S)') {
        $val = $Matches[1].Trim('"', "'")
        if ($val -match '[/\\*]|(?i:\.(ps1|sh|bat|cmd|py|rb|pl|js|mjs|cjs|exe)$)') { return 'has a path or a wildcard in a variable value' }
        $body = $body.Substring($Matches[0].Length)
    }
    $first = ($body -split '\s+')[0]
    if ($first.Contains('*')) { return 'has a wildcard in the command word' }
    $firstNorm = $first -replace '\\', '/'
    if ($firstNorm.Contains('/')) { return 'runs a path' }
    if ($firstNorm -match '(?i)\.(ps1|sh|bat|cmd|py|rb|pl)$') { return 'runs a script file' }
    $leaf = $firstNorm -replace '(?i)\.exe$', ''
    if ($leaf -match $script:WrapperPattern) { return "lets $leaf run any command" }
    if ($leaf -match $script:BuildRunnerPattern) { return "lets $leaf run the branch's own build scripts" }
    # A wildcard (at the end or in the middle: it matches any text) lets an option run a command (#2778): find -exec, rg --pre, fd -x, and git's fetch --upload-pack,
    # grep -O, rebase --exec and the like. git with a wildcard in the place of the subcommand is the same.
    if ($leaf -match '^(find|rg|fd)$' -and $body -match '\*') { return "has a wildcard after $leaf, which an option such as -exec or --pre turns into a command" }
    if ($leaf -eq 'git' -and $body -match '\*' -and ($body -match '^git(\.exe)?\s+(-|\*)' -or $body -match '(?i)^git(\.exe)?\s+(fetch|pull|push|clone|ls-remote|rebase|bisect|difftool|mergetool|submodule|grep|archive|filter-branch|daemon|am|config|alias|help|send-email|instaweb|web--browse)\b')) { return "has a wildcard after git $(($body -split '\s+')[1]), where an option or a config line runs a command" }
    if ($leaf -match $script:InterpreterPattern -and $body.Length -gt $first.Length) {
        $rest = $body.Substring($first.Length)
        if ($rest -match $script:ScriptArgPattern) { return "lets $leaf run a script or a wildcard" }
        # `sh build` runs the file named build: any word that is not an option is a file or a command for the interpreter (#2778).
        if ($rest -match '(^|\s)[^-\s]') { return "lets $leaf run a file or a command word" }
        # `python -mpytest`: the module name is part of the option word, and -m puts the cwd first on sys.path (#2893 review).
        if ($rest -match '(?i)(^|\s)-[mrce]\S') { return "lets $leaf run a module, a script or code written into the option" }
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
    # Words keep quoted text together and are read without their quotes (#2893 review): "C:/Program Files/x/h.js" is one word.
    $rooted = '(?i)^(/|~|[A-Za-z]:/|\$env:(HOME|USERPROFILE|APPDATA|LOCALAPPDATA)\b|\$\{?(HOME|USERPROFILE|APPDATA|LOCALAPPDATA)\b|%(USERPROFILE|APPDATA|LOCALAPPDATA|HOMEPATH)%)'
    $words = @([regex]::Matches($norm, '(?:"[^"]*"|''[^'']*''|\S)+') | ForEach-Object { $_.Value -replace '["'']', '' } | Where-Object { $_ })
    # The interpreter: skip leading VAR=value words and wrappers (with their option and numeric arguments), then take the leaf of
    # the first word (folder, .exe and a version suffix off): `timeout 30 node hook`, `FOO=1 node hook`, `C:/Python312/python.exe hook`.
    $i = 0
    while ($i -lt $words.Count) {
        $wl = ($words[$i] -replace '^.*/', '') -replace '(?i)\.exe$', ''
        if ($words[$i] -match '^[A-Za-z_][A-Za-z0-9_]*=') { $i++; continue }
        if ($wl -match $script:WrapperPattern) {
            $i++
            while ($i -lt $words.Count -and $words[$i] -match '^(-|\d+[smhd]?$)') { $i++ }
            # An option's separate value (`sudo -u bob node hook`, `timeout -s KILL 30 node hook`): look a few words on for the command.
            $j = $i
            while ($j -lt [Math]::Min($words.Count, $i + 4)) {
                $jl = (($words[$j] -replace '^.*/', '') -replace '(?i)\.exe$', '') -replace '[\d.]+$', ''
                if ($jl -match $script:InterpreterPattern -or $jl -match $script:WrapperPattern) { break }
                $j++
            }
            if ($j -lt $words.Count -and $j -lt $i + 4) { $i = $j }
            continue
        }
        break
    }
    if ($i -lt $words.Count) {
        $leaf = (($words[$i] -replace '^.*/', '') -replace '(?i)\.exe$', '') -replace '[\d.]+$', ''
        if ($leaf -match $script:InterpreterPattern) {
            $isPs = $leaf -match '(?i)^(powershell|pwsh|pwsh-preview)$'
            $args2 = @($words | Select-Object -Skip ($i + 1))
            # PowerShell's own words after an option (-ExecutionPolicy Bypass) are not files; its files carry an extension or a slash, caught below.
            if (-not $isPs -and @($args2 | Where-Object { $_ -notmatch '^-' -and $_ -notmatch $rooted -and $_ -notmatch '^/[A-Za-z]$' }).Count -gt 0) {
                return "runs a file or command word from the cwd ($Command)"
            }
            # `python -mhookmod`: the module name is part of the option word, and -m puts the cwd first on sys.path.
            if (-not $isPs -and $leaf -notmatch '(?i)^cmd$' -and @($args2 | Where-Object { $_ -match '(?i)^-[mr]\S' }).Count -gt 0) {
                return "runs a module or a preload from the cwd ($Command)"
            }
            # `cmd /c lint` looks for lint.bat in the cwd first: /c, /k and /r are options, the word after them a command.
            if ($leaf -match '(?i)^cmd$' -and @($args2 | Where-Object { $_ -notmatch '^/[A-Za-z]$' -and $_ -notmatch $rooted }).Count -gt 0) {
                return "runs a command word from the cwd ($Command)"
            }
        }
    }
    foreach ($w in $words) {
        if ($w -match $rooted -or $w -match '^/[A-Za-z]$' -or $w -match '^[A-Za-z][A-Za-z0-9+.-]*://') { continue }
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

# git, run by its resolved path from a folder outside the worktree (#2893 review): a bare 'git' given to CreateProcess is looked up
# in the current directory first, which is the PR's worktree, so a git.exe the branch commits would run. Output comes back as bytes.
function Get-TrustedGitPath {
    if ($script:TrustedGit) { return $script:TrustedGit }
    $cmds = @(Get-Command git -CommandType Application -ErrorAction SilentlyContinue)
    $exe = @($cmds | Where-Object { $_.Source -match '(?i)\.exe$' } | Select-Object -First 1)
    if ($exe.Count -eq 0) { $exe = @($cmds | Select-Object -First 1) }
    if ($exe.Count -eq 0) { return $null }
    $script:TrustedGit = $exe[0].Source
    return $script:TrustedGit
}

function Invoke-GitBytes([string] $Worktree, [string[]] $GitArgs) {
    $git = Get-TrustedGitPath
    if (-not $git) { return $null }
    $psi = New-Object Diagnostics.ProcessStartInfo
    $psi.FileName = $git
    $psi.UseShellExecute = $false
    $psi.RedirectStandardOutput = $true
    $psi.RedirectStandardError = $true
    $psi.WorkingDirectory = [IO.Path]::GetTempPath()
    # One quoted string: Windows PowerShell 5.1 (.NET Framework) has no ArgumentList.
    $psi.Arguments = (@('-C', $Worktree.TrimEnd('\')) + $GitArgs | ForEach-Object { '"' + ($_ -replace '"', '\"') + '"' }) -join ' '
    try {
        $proc = [Diagnostics.Process]::Start($psi)
        $ms = New-Object IO.MemoryStream
        $errTask = $proc.StandardError.ReadToEndAsync()
        $proc.StandardOutput.BaseStream.CopyTo($ms)
        $null = $errTask.Result
        $proc.WaitForExit()
        if ($proc.ExitCode -ne 0) { return $null }
        return , $ms.ToArray()
    } catch { return $null }
}

# Every link (reparse point) under $Dir, found without ever going into one (#2893 review): Get-ChildItem -Recurse in Windows
# PowerShell 5.1 follows a junction or directory symlink, so a link to C:\ or to a parent folder walked the disk (and a link's
# own content would have been listed for deletion). Returns full paths.
function Get-LinksUnder([string] $Dir) {
    $found = [System.Collections.Generic.List[string]]::new()
    $todo = [System.Collections.Generic.Stack[string]]::new()
    $todo.Push($Dir)
    while ($todo.Count -gt 0) {
        $d = $todo.Pop()
        try { $entries = @([IO.Directory]::EnumerateFileSystemEntries($d)) } catch { continue }
        foreach ($e in $entries) {
            try { $attr = [IO.File]::GetAttributes($e) } catch { continue }
            if ($attr -band [IO.FileAttributes]::ReparsePoint) { $found.Add($e) }
            elseif ($attr -band [IO.FileAttributes]::Directory) { $todo.Push($e) }
        }
    }
    return $found.ToArray()
}

# Every regular file under $Dir, links never entered (call after the links are cut). Returns full paths.
function Get-FilesUnder([string] $Dir) {
    $found = [System.Collections.Generic.List[string]]::new()
    $todo = [System.Collections.Generic.Stack[string]]::new()
    $todo.Push($Dir)
    while ($todo.Count -gt 0) {
        $d = $todo.Pop()
        try { $entries = @([IO.Directory]::EnumerateFileSystemEntries($d)) } catch { continue }
        foreach ($e in $entries) {
            try { $attr = [IO.File]::GetAttributes($e) } catch { continue }
            if ($attr -band [IO.FileAttributes]::ReparsePoint) { continue }
            if ($attr -band [IO.FileAttributes]::Directory) { $todo.Push($e) } else { $found.Add($e) }
        }
    }
    return $found.ToArray()
}

# Bytes with every CR dropped: a checkout with core.autocrlf writes CRLF, which is not a change of the file.
function Remove-CarriageReturns([byte[]] $Bytes) {
    $ms = New-Object IO.MemoryStream
    foreach ($b in $Bytes) { if ($b -ne 13) { $ms.WriteByte($b) } }
    return , $ms.ToArray()
}

# .claude/agents, skills and commands held to $Ref's copy by content (#2893 review): not `git diff $Ref`, which compares the index, so
# a branch that commits `.claude` as a symlink (an index entry after the link is cut) listed main's files as deleted on every call
# and never came clean. A file that differs or is missing is written from main's blob; any other file is removed. Returns
# the changed paths; adds to $Notes on a failure and sets $FailedRef.Value.
function Restore-AgentTrees([string] $Worktree, [string] $Ref, $Notes, [ref] $FailedRef) {
    $changed = [System.Collections.Generic.List[string]]::new()
    # Every path Claude Code reads (#2778: agents, skills, commands, rules, output styles, hooks, plugins, CLAUDE.md); $top is the folders.
    $held = $script:HeldClaudePaths
    $top = @($held | Where-Object { $_ -notmatch '\.md$' })
    $Tree = {
        param($r)
        $out = @{}
        $raw = Invoke-GitBytes $Worktree (@('-c', 'core.quotepath=off', 'ls-tree', '-r', '-z', $r, '--') + $held)
        if ($null -eq $raw) { return $null }
        foreach ($rec in ([Text.Encoding]::UTF8.GetString($raw) -split "`0")) {
            $m = [regex]::Match($rec, '^(\d+) blob ([0-9a-f]+)\t(.+)$')
            if ($m.Success -and $m.Groups[1].Value -ne '120000') { $out[$m.Groups[3].Value] = $m.Groups[2].Value }
        }
        return , $out
    }
    $want = & $Tree $Ref
    if ($null -eq $want) { $Notes.Add("could not list main's .claude files"); $FailedRef.Value = $true; return @() }
    # Held to main's tip only (#2893 review): a branch picks its own merge base, so accepting the base's copy would let a branch
    # rooted at an old main keep that main's agents, hooks and rules. Whatever differs from main is replaced.
    $sha1 = [Security.Cryptography.SHA1]::Create()
    $blobSha = { param([byte[]] $b) $h = [Text.Encoding]::ASCII.GetBytes("blob $($b.Length)`0") + $b; (($sha1.ComputeHash($h) | ForEach-Object { $_.ToString('x2') }) -join '') }
    $root = $Worktree.TrimEnd('\', '/')
    $dropPath = {
        param($full)
        if (Test-Path -LiteralPath $full -PathType Container) { Remove-Item -LiteralPath $full -Recurse -Force -ErrorAction Stop }
        elseif (Test-Path -LiteralPath $full) { Remove-Item -LiteralPath $full -Force -ErrorAction Stop }
    }
    # A top folder that is a plain file (a branch can commit one) is not a folder of agents.
    foreach ($t in $top) {
        $tp = Join-Path $root ($t -replace '/', '\')
        if (Test-Path -LiteralPath $tp -PathType Leaf) {
            try { & $dropPath $tp; $changed.Add($t) } catch { $FailedRef.Value = $true; $Notes.Add("could not remove ${t}: $($_.Exception.Message)") }
        }
    }
    # Files main has: write the missing and the different.
    foreach ($rel in ($want.Keys | Sort-Object)) {
        $full = Join-Path $root ($rel -replace '/', '\')
        try {
            $same = $false
            if (Test-Path -LiteralPath $full -PathType Leaf) {
                $have = [IO.File]::ReadAllBytes($full)
                $hs = & $blobSha $have
                if ($hs -ceq $want[$rel]) { $same = $true }
                else {
                    $blob = Invoke-GitBytes $Worktree @('cat-file', 'blob', $want[$rel])
                    if ($null -ne $blob -and [Linq.Enumerable]::SequenceEqual([byte[]](Remove-CarriageReturns $have), [byte[]](Remove-CarriageReturns $blob))) { $same = $true }
                }
            }
            if ($same) { continue }
            $blob = Invoke-GitBytes $Worktree @('cat-file', 'blob', $want[$rel])
            if ($null -eq $blob) { throw "git cat-file failed for $rel" }
            # A file where a folder of main's goes (or the other way round) is cleared first.
            $parts = $rel -split '/'
            for ($k = 1; $k -lt $parts.Count; $k++) {
                $anc = Join-Path $root (($parts[0..$k] -join '\'))
                if ($k -lt $parts.Count - 1) { if (Test-Path -LiteralPath $anc -PathType Leaf) { & $dropPath $anc } }
            }
            if (Test-Path -LiteralPath $full -PathType Container) { & $dropPath $full }
            New-Item -ItemType Directory -Force -Path (Split-Path $full -Parent) | Out-Null
            [IO.File]::WriteAllBytes($full, $blob)
            $changed.Add($rel)
        } catch { $FailedRef.Value = $true; $Notes.Add("could not restore ${rel}: $($_.Exception.Message)") }
    }
    # Files main lacks: removed.
    foreach ($t in $top) {
        $tp = Join-Path $root ($t -replace '/', '\')
        if (-not (Test-Path -LiteralPath $tp -PathType Container)) { continue }
        foreach ($f in (Get-FilesUnder $tp)) {
            $rel = ($f.Substring($root.Length + 1)) -replace '\\', '/'
            if ($want.ContainsKey($rel)) { continue }
            try { Remove-Item -LiteralPath $f -Force -ErrorAction Stop; $changed.Add($rel) }
            catch { $FailedRef.Value = $true; $Notes.Add("could not restore ${rel}: $($_.Exception.Message)") }
        }
    }
    # A held file (CLAUDE.md) main lacks: removed too.
    foreach ($h in ($held | Where-Object { $_ -match '\.md$' })) {
        $fp = Join-Path $root ($h -replace '/', '\')
        if (-not $want.ContainsKey($h) -and (Test-Path -LiteralPath $fp -PathType Leaf)) {
            try { Remove-Item -LiteralPath $fp -Force -ErrorAction Stop; $changed.Add($h) }
            catch { $FailedRef.Value = $true; $Notes.Add("could not restore ${h}: $($_.Exception.Message)") }
        }
    }
    return $changed.ToArray()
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
    if ($failed) { $Notes.Add("the branch's .claude/settings.json is live and has: $($bad -join '; '). Run git fetch origin so $Label can be read; the hook lets only that fetch through") }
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
            # Found without following any link, then deleted (the link only, never what it points at).
            foreach ($sub in @($script:HeldClaudePaths | Where-Object { $_ -notmatch '\.md$' } | ForEach-Object { $_ -replace '^\.claude/', '' })) {
                $sd = Join-Path $claudeDir $sub
                if (Test-Path -LiteralPath $sd -PathType Container) {
                    foreach ($full in @(Get-LinksUnder $sd)) {
                        $it = Get-Item -LiteralPath $full -Force -ErrorAction SilentlyContinue
                        if ($it) { $it.Delete(); $linksCut.Add(".claude/$sub/" + $it.Name) }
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
            # Written from main's blob (not `git restore`, which refuses a path beyond a symlink the index still holds, #2893 review).
            $mb = Invoke-GitBytes $Worktree @('cat-file', 'blob', "${Ref}:.claude/settings.json")
            if ($null -ne $mb) {
                try { New-Item -ItemType Directory -Force -Path (Split-Path $file -Parent) | Out-Null; [IO.File]::WriteAllBytes($file, $mb) }
                catch { $failed = $true; $notes.Add("could not put main's .claude/settings.json back after cutting a link: $($_.Exception.Message)") }
            } elseif ($null -ne (Invoke-GitBytes $Worktree @('cat-file', '-e', "${Ref}:.claude/settings.json")) -or -not (Get-TrustedGitPath)) { $failed = $true; $notes.Add("could not put main's .claude/settings.json back after cutting a link") }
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
        $mbytes = Invoke-GitBytes $Worktree @('cat-file', 'blob', "${Ref}:.claude/settings.json")
        if ($null -ne $mbytes) { $mainOk = $true; $mainText = (New-Object Text.UTF8Encoding $false).GetString($mbytes).TrimEnd("`r", "`n") }
        else {
            # No bytes is 'main has no such file' only when git ran and says so; a git that can't be started or a failed read must
            # not delete the branch's file under the note that main has none (#2893 review).
            $hasMain = if (Get-TrustedGitPath) { Invoke-GitBytes $Worktree @('cat-file', '-e', "${Ref}:.claude/settings.json") } else { $null }
            if ($null -ne $hasMain -or -not (Get-TrustedGitPath)) {
                $notes.Add("could not read $label's .claude/settings.json (git failed), so it isn't checked")
                return [pscustomobject]@{ Problems = @(); Restored = $false; Failed = $false; Unreadable = $true; Notes = $notes.ToArray() }
            }
        }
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
            $agentFailed = $false
            $agentChanged = @(Restore-AgentTrees $Worktree $Ref $notes ([ref]$agentFailed))
            if ($agentFailed) { $failed = $true }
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
function Test-RepairCommand([string] $Json, [switch] $FetchOnly) {
    try { $o = $Json | ConvertFrom-Json } catch { return $false }
    if ($null -eq $o) { return $false }
    # Only the two shell tools: each has its own syntax, and the checks below are the strictest common form of both (#2893 review).
    $tn = $o.PSObject.Properties['tool_name']
    if (-not $tn -or $tn.Value -cnotin 'Bash', 'PowerShell') { return $false }
    $tool = $o.PSObject.Properties['tool_input']
    if (-not $tool -or $tool.Value -isnot [System.Management.Automation.PSCustomObject]) { return $false }
    $c = $tool.Value.PSObject.Properties['command']
    if (-not $c -or $c.Value -isnot [string]) { return $false }
    $cmd = $c.Value
    # Nothing the shell expands or runs before git starts: a substitution or a $variable, a group or (...) / @(...) (PowerShell runs
    # it as an expression), a brace, a caret or a percent sign (cmd's escape and variable).
    if ($cmd -match '[;&|`<>\r\n$(){}@^%]') { return $false }
    $m = [regex]::Match($cmd, '(?i)^\s*git(\.exe)?(\s+(?-i:-C)\s+("[^"]+"|\S+))?\s+(checkout|restore|switch|fetch)(\s+(.*))?$')
    if (-not $m.Success) { return $false }
    # Options can name a program (git fetch --upload-pack=<cmd>), and a bare origin/main can name a planted local branch (#2810).
    # The arguments are read as the shell leaves them, so a quote or a backslash (which the shell strips before git sees the word)
    # is refused: "--upload-pack=x" and \--upload-pack=x are options too.
    $argText = "$($m.Groups[6].Value)".Trim()
    if ($argText -match '["''\\]') { return $false }
    if ($FetchOnly) { return ($m.Groups[4].Value -ceq 'fetch' -and $argText -cmatch '^(origin( main)?)?$' -and -not $m.Groups[2].Success) }
    foreach ($a in @($argText -split '\s+' | Where-Object { $_ })) {
        if ($a -cmatch '^-' -and $a -cnotin '--', '--detach', '-q', '--quiet', '--worktree', '--staged', '--source=refs/remotes/origin/main') { return $false }
        if ($a -ceq 'origin/main') { return $false }
    }
    return $true
}

if ($MyInvocation.InvocationName -eq '.') { return }

# Fast path (#2898): a tool that can't run branch code (Read, Grep, Glob and the Synapse tools: the set the unreadable-ref case below
# already lets through) skips the git calls and file checks, which cost seconds per call. Nothing is lost: a settings or agent file the
# branch changed is put back, and that call refused, on the next shell, edit or other call, before anything can run it. stdin is read
# here once and kept for the branches below (a second read would find it empty). A call whose stdin can't be read or parsed takes
# the full check.
$hookRaw = ''
try { if ([Console]::IsInputRedirected) { $hookRaw = [Console]::In.ReadToEnd().TrimStart([char]0xFEFF) } } catch { $hookRaw = '' }
$fastTool = ''
try { if ($hookRaw.Length -gt 0 -and $hookRaw.Length -lt 1048576) { $fastTool = "$((ConvertFrom-Json $hookRaw).tool_name)" } } catch { $fastTool = '' }
if ($fastTool -cmatch '^mcp__synapse__[A-Za-z0-9_]+$' -or $fastTool -cin 'Read', 'Grep', 'Glob') { exit 0 }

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
            $stdin = $hookRaw
            $tool0 = ''; try { $tool0 = "$((ConvertFrom-Json $stdin.TrimStart([char]0xFEFF)).tool_name)" } catch { $tool0 = '' }
            # With the ref unreadable only the fetch that brings it back is the repair: a checkout, restore or switch can't, and would
            # let any of them through (#2842).
            if (Test-RepairCommand $stdin -FetchOnly:$r.Unreadable) { [Console]::Error.WriteLine('branch-settings-check: the restore failed and the branch''s files are still in place, but this git command is the repair, so it was let through.') }
            elseif ($r.Unreadable -and ($tool0 -cmatch '^mcp__synapse__' -or $tool0 -cin 'Read', 'Grep', 'Glob')) { [Console]::Error.WriteLine("branch-settings-check: $tool0 can't run branch code, so it goes through.") }
            else { [Console]::Error.WriteLine('branch-settings-check: the restore failed, so this call was refused: the branch''s files are still in place. Only a single git checkout, restore, switch or fetch is let through (with main''s ref unreadable, only git fetch).'); $code = 2 }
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
                        $raw = $hookRaw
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