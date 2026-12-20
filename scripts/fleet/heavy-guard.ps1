<#
.SYNOPSIS
PreToolUse hook (#602): refuses a Bash or PowerShell command that runs Gradle or a heavy cargo command
without scripts/fleet/heavy.ps1 (or heavy.sh).

.DESCRIPTION
Claude Code passes the tool call as JSON on stdin. A command is heavy when one of its parts runs
`gradlew` (any path), or `cargo build`, `cargo test`, `cargo clippy` or `cargo xtask ci`. Parts are split
at `;`, `&&`, `||`, `|` and newlines outside quotes, and leading `timeout N`, `env` and `NAME=value` are
skipped, so a commit message or a PR body that mentions those commands isn't refused. A command that
goes through heavy.ps1 or heavy.sh passes. `cargo fmt`, `cargo check`, the prepush script and git are
never refused.

Exit code 2 refuses the call, with the reason on stderr for the agent to read; 0 lets it run.

Only fleet seats are bound: start-fleet.ps1 installs this hook in each seat worktree's
.claude/settings.local.json (never in the committed settings), and it lets everything through unless
DEV_SYNC_SEAT is set, which start-fleet gives every seat. It is best-effort: `bash -c "cargo test"`,
`cargo +stable test` or an alias like `cargo t` get past it.
#>
$ErrorActionPreference = 'Stop'

function Get-CommandParts([string]$Text) {
    $parts = [System.Collections.Generic.List[string]]::new()
    $current = [System.Text.StringBuilder]::new()
    $quote = [char]0
    for ($i = 0; $i -lt $Text.Length; $i++) {
        $c = $Text[$i]
        if ($quote -ne [char]0) {
            if ($c -eq $quote) { $quote = [char]0 }
            [void]$current.Append($c)
            continue
        }
        if ($c -eq "'" -or $c -eq '"') {
            $quote = $c
            [void]$current.Append($c)
            continue
        }
        if ($c -eq ';' -or $c -eq '&' -or $c -eq '|' -or $c -eq "`n" -or $c -eq "`r") {
            $parts.Add($current.ToString())
            [void]$current.Clear()
            continue
        }
        [void]$current.Append($c)
    }
    $parts.Add($current.ToString())
    return $parts
}

function Test-HeavyPart([string]$Part) {
    $words = @($Part.Trim() -split '\s+' | Where-Object { $_ })
    $i = 0
    while ($i -lt $words.Count) {
        $w = $words[$i]
        if ($w -eq 'timeout' -and ($i + 1) -lt $words.Count) { $i += 2; continue }
        if ($w -eq 'env' -or $w -eq '&' -or $w -match '^[A-Za-z_][A-Za-z0-9_]*=') { $i += 1; continue }
        break
    }
    if ($i -ge $words.Count) { return $false }
    $first = $words[$i].Trim("'", '"')
    if ($first -match 'heavy\.(ps1|sh)$') { return $false }
    if ($first -match '(^|[\\/])gradlew(\.bat)?$') { return $true }
    if ($first -match '(^|[\\/])cargo(\.exe)?$' -and ($i + 1) -lt $words.Count) {
        $sub = $words[$i + 1]
        if ($sub -in @('build', 'test', 'clippy')) { return $true }
        if ($sub -eq 'xtask' -and ($i + 2) -lt $words.Count -and $words[$i + 2] -eq 'ci') { return $true }
    }
    return $false
}

# Every heavy.ps1 / heavy.sh a part names (#2611), as typed (quotes, brackets, `&`, `,` and `;` trimmed, `\` as
# `/`), wherever it stands: not only the first word or the script after an interpreter, since dot-sourcing
# (`. x/heavy.ps1`), `source`, `iex '...'`, `Start-Process ... -ArgumentList` and the like run it too (#2628 review).
# A part that starts with git or gh is free text (a commit message, a PR body) and names none. A reader (cat, grep,
# Get-Content and the like) names none either when it is the whole command ($Alone) and redirects nothing, so a
# review of a PR that changes heavy.ps1 can still read it; piped or chained (`cat heavy.sh | sh`), or written to a
# file with `>`, it counts like any other word. Nor is a reader exempt after an environment assignment
# (`LESSOPEN='|sh %s' less heavy.sh` runs it), given a preprocessor (`rg --pre sh ... heavy.sh`) (#2628 round 2), or
# given any word but a plain flag or path: `$(...)`, backticks, `<(...)` and PowerShell's `(...)` run what they hold.
# Each reader listed has no option that runs a program besides rg's --pre; check a tool's options before adding it
# (find -exec, xargs and sort --compress-program do run one).
$script:HeavyReaders = @('cat', 'head', 'tail', 'wc', 'grep', 'rg', 'diff', 'ls', 'file', 'stat',
    'Get-Content', 'gc', 'type', 'Select-String', 'sls', 'Get-Item', 'Get-ChildItem', 'Test-Path', 'Get-FileHash')
function Get-HeavyScripts([string]$Part, [bool]$Alone = $false) {
    $words = @($Part.Trim() -split '\s+' | Where-Object { $_ })
    $i = 0
    while ($i -lt $words.Count) {
        $w = $words[$i]
        if ($w -eq 'timeout' -and ($i + 1) -lt $words.Count) { $i += 2; continue }
        if ($w -eq 'env' -or $w -eq '&' -or $w -match '^[A-Za-z_][A-Za-z0-9_]*=') { $i += 1; continue }
        break
    }
    if ($i -ge $words.Count) { return , @() }
    if ($words[$i].Trim("'", '"') -match '(^|[\\/])(git|gh)(\.exe)?$') { return , @() }
    $preprocessor = @($words | Where-Object { $_ -match '^--pre(=|$)' }).Count -gt 0
    $plain = @($words | Where-Object { $_ -notmatch '^[A-Za-z0-9_./\\:=,+@%-]+$' }).Count -eq 0
    if ($Alone -and $i -eq 0 -and $words[$i] -in $script:HeavyReaders -and $plain -and -not $preprocessor) {
        return , @()
    }
    $found = @()
    for ($j = $i; $j -lt $words.Count; $j++) {
        foreach ($piece in ($words[$j] -split '[,;]')) {
            $w = $piece.Trim("'", '"', '(', ')', '&', '{', '}', '[', ']')
            if ($w -match '(^|[\\/:=])heavy\.(ps1|sh)$') { $found += ($w -replace '\\', '/') }
        }
    }
    return , $found
}

# Review and QA seats have a pull request's branch checked out, so a relative scripts/fleet/heavy.ps1 would be the
# branch's own copy (#2611). They run the trusted copy's: `<trusted>/heavy.ps1` (or heavy.sh), the folder in
# $env:MAILCRANE_FLEET_TRUSTED, typed in full. Without a usable folder (empty) there is no trusted path to name, so
# the relative form stays accepted rather than leaving the seat with no way to run a heavy job. Dev seats may test
# their own copy of the script.
function Test-UntrustedHeavyScript([string]$Part, [string]$Seat, [string]$Trusted, [bool]$Alone = $false) {
    if ($Seat -notin @('review', 'qa', 'mailbot.review', 'mailbot.qa')) { return $false }
    if (-not $Trusted) { return $false }
    $dir = ($Trusted -replace '\\', '/').TrimEnd('/')
    foreach ($script in (Get-HeavyScripts $Part $Alone)) {
        if (-not ($script -ceq "$dir/heavy.ps1" -or $script -ceq "$dir/heavy.sh")) { return $true }
    }
    return $false
}

function Test-HeavyCommand([string]$Text) {
    foreach ($part in (Get-CommandParts $Text)) {
        if (Test-HeavyPart $part) { return $true }
    }
    return $false
}

# Tests call the functions above directly (scripts/fleet/test-heavy.ps1).
if ($env:MAILCRANE_HEAVY_GUARD_LIB -eq '1') { return }
# Not a fleet seat: the fleet's rules don't bind anyone else.
if (-not $env:DEV_SYNC_SEAT) { exit 0 }

$raw = [Console]::In.ReadToEnd()
if (-not $raw) { exit 0 }
try {
    $call = $raw | ConvertFrom-Json
} catch {
    exit 0
}
$text = $call.tool_input.command
if (-not $text) { exit 0 }
$parts = @(Get-CommandParts $text)
$alone = @($parts | Where-Object { $_.Trim() }).Count -eq 1
foreach ($part in $parts) {
    if (Test-UntrustedHeavyScript $part $env:DEV_SYNC_SEAT $env:MAILCRANE_FLEET_TRUSTED $alone) {
        [Console]::Error.WriteLine(
            'Refused (#2611): this seat has a pull request branch checked out, and a relative heavy.ps1 would be the ' +
            "branch's own copy. Run the trusted copy, typed out in full: $($env:MAILCRANE_FLEET_TRUSTED)/heavy.ps1 <command...>   " +
            "(Git Bash: $($env:MAILCRANE_FLEET_TRUSTED)/heavy.sh <command...>).")
        exit 2
    }
}
if (Test-HeavyCommand $text) {
    [Console]::Error.WriteLine(
        'Refused (#602, rule 59): Gradle and cargo build/test/clippy/xtask ci run only through the heavy-job ' +
        'wrapper, whose mutex lets one heavy command run at a time on this machine and queues the rest. ' +
        'Run it as: scripts/fleet/heavy.ps1 <command...>   (Git Bash: scripts/fleet/heavy.sh <command...>); review and QA seats use the trusted copy, <trusted>/heavy.ps1 (#2611). ' +
        'cargo fmt, cargo check and scripts/fleet/prepush are not affected.')
    exit 2
}
exit 0
