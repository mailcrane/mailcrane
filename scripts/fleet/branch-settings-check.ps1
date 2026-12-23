<#
.SYNOPSIS
PreToolUse hook and checker (#2771): no allow line or hook outside start-fleet's filtered settings.local.json may let a
branch's own scripts run without a person, in a review or QA seat.

.DESCRIPTION
Review and QA run the PR branch in their worktree, and Claude Code reads the project's .claude/settings.json from it, so a
branch can add `"allow": ["Bash(scripts/fleet/*)"]` or a hook and have its own scripts run unprompted (#2711 filters only
start-fleet's own settings.local.json). Two checks, both treating the file as hostile:

  - As a hook (no parameters, installed by start-fleet in the review and QA seats' settings.local.json through Add-Guard):
    before every Bash or PowerShell call, read the worktree's .claude/settings.json. If it has an unsafe line, write
    origin/main's copy over it (never committed; the file is deleted when main has none), and say so on stderr. The
    choice of restoring over refusing a checkout: no script owns the checkout (the seats run `gh pr checkout`), so a
    refusal would have to be a hook anyway, and a restore keeps the seat working on a branch that touches the file; the
    reviewer still sees the PR's own change to it in `gh pr diff`. A tracked .claude/settings.local.json is reported, not
    fixed (it would replace start-fleet's filtered file; follow-up).
  - Dot-sourced by start-fleet.ps1 for Get-UserSettingsProblems: a review or QA start is refused (exit 1) when the user's
    settings file has such a line or a hook that runs a relative or fleet path. Nothing writes the user file.

Unsafe: a whole-tool `Bash` or `PowerShell` rule, a pattern with a wildcard in the command word, any command word that is a
path or a script file, an interpreter with a wildcard, `-File`, `-Command` or a script argument, a `scripts/fleet` or `..`
path (forward or back slashes), and invalid JSON (a parse error counts: comments, a BOM-less truncation). In the branch's
file also every hook, and every setting that runs a command (statusLine, apiKeyHelper and the like).

Known limits: Claude Code reads hooks once at session start, so a branch hook added by a later checkout does not fire in that
session (allow lines are what a checkout can change live, and those are restored before the next call); a restored file
differs from HEAD, so before `gh pr checkout` of a branch that also edits it, run `git checkout -- .claude/settings.json`.
#>
param([string] $Worktree = '', [string] $Ref = 'origin/main')
$ErrorActionPreference = 'Stop'

$script:InterpreterPattern = '(?i)^(powershell|pwsh|bash|sh|zsh|cmd|python3?|py|node|deno|bun|perl|ruby|php|env|xargs|wsl|cscript|wscript|mshta|pwsh-preview)$'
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
    $first = ($body -split '\s+')[0]
    if ($first.Contains('*')) { return 'has a wildcard in the command word' }
    $firstNorm = $first -replace '\\', '/'
    if ($firstNorm.Contains('/')) { return 'runs a path' }
    if ($firstNorm -match '(?i)\.(ps1|sh|bat|cmd|py|rb|pl)$') { return 'runs a script file' }
    $leaf = $firstNorm -replace '(?i)\.exe$', ''
    if ($leaf -match $script:BuildRunnerPattern) { return "lets $leaf run the branch's own build scripts" }
    if ($leaf -match $script:InterpreterPattern -and $body.Length -gt $first.Length -and $body.Substring($first.Length) -match $script:ScriptArgPattern) {
        return "lets $leaf run a script or a wildcard"
    }
    return $null
}

# Why a hook command is unsafe, or $null. $Branch: every hook of the branch's file is.
function Get-UnsafeHookReason([string] $Command, [bool] $Branch) {
    if ($Branch) { return "is a hook in the branch's own file ($Command)" }
    $norm = $Command -replace '\\', '/'
    if ($norm -match '(?i)scripts/+(fleet|\*)|[/\s]fleet/|CLAUDE_PROJECT_DIR|(^|\s)\.{1,2}/|(^|\s|")scripts/') { return "runs a relative or fleet path ($Command)" }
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

# The worktree's .claude/settings.json against $Ref's copy: restore main's when the branch's has an unsafe line.
function Invoke-BranchSettingsCheck([string] $Worktree, [string] $Ref = 'origin/main') {
    $ErrorActionPreference = 'Continue'   # a native command's stderr (git show of a file main lacks) is no error here
    $notes = [System.Collections.Generic.List[string]]::new()
    $problems = @()
    $restored = $false
    $file = Join-Path $Worktree '.claude\settings.json'
    if (Test-Path -LiteralPath $file -PathType Leaf) {
        try { $text = [IO.File]::ReadAllText($file, [Text.Encoding]::UTF8) } catch { $text = '' }
        $problems = @(Get-UnsafeSettingsLines $text -Branch)
        if ($problems.Count -gt 0) {
            $mainText = & git -C $Worktree show "${Ref}:.claude/settings.json" 2>$null
            if ($LASTEXITCODE -eq 0) {
                [IO.File]::WriteAllText($file, ((@($mainText) -join "`n") + "`n"), (New-Object Text.UTF8Encoding $false))
                $notes.Add("restored $Ref's .claude/settings.json over the branch's (never committed)")
            } else {
                Remove-Item -LiteralPath $file -Force
                $notes.Add("removed the branch's .claude/settings.json ($Ref has none)")
            }
            $restored = $true
        }
    }
    $tracked = "$(& git -C $Worktree ls-files -- .claude/settings.local.json)".Trim()
    if ($tracked) { $notes.Add("the branch tracks .claude/settings.local.json, which would replace start-fleet's filtered file; not fixed here") }
    return [pscustomobject]@{ Problems = $problems; Restored = $restored; Notes = $notes.ToArray() }
}

if ($MyInvocation.InvocationName -eq '.') { return }

# Hook mode: always lets the call through (a restore failure included), so a bad branch can't lock a seat out of git switch.
try {
    if (-not $Worktree) { $Worktree = "$(& git rev-parse --show-toplevel 2>$null)".Trim() }
    if ($Worktree) {
        $r = Invoke-BranchSettingsCheck $Worktree $Ref
        foreach ($p in $r.Problems) { [Console]::Error.WriteLine("branch-settings-check: the branch's .claude/settings.json: $p") }
        foreach ($n in $r.Notes) { [Console]::Error.WriteLine("branch-settings-check: $n") }
    }
} catch { [Console]::Error.WriteLine("branch-settings-check: $($_.Exception.Message)") }
exit 0
