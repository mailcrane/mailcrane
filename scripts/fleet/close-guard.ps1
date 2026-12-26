<#
.SYNOPSIS
PreToolUse hook (#716): refuses a Bash or PowerShell command that closes a GitHub issue any way other
than scripts/fleet/close-issue.ps1.

.DESCRIPTION
Claude Code passes the tool call as JSON on stdin. A command part is refused when it runs `gh` and:
  - `gh issue close …`, `gh issue delete …` or `gh issue transfer …`;
  - `gh api …issues…` with a `state=closed` field (or "state": "closed");
  - `gh api graphql …` with the `closeIssue`, `deleteIssue` or `transferIssue` mutation, or
    `updateIssue` with `CLOSED`.
Quotes are taken off every word first, so `gh "issue" close` counts too.
Parts are split at `;`, `&&`, `||`, `|` and newlines outside quotes, and leading `timeout N`, `env` and
`NAME=value` are skipped, as in heavy-guard.ps1, so a commit message or a PR body that mentions these
commands isn't refused. A part that runs close-issue.ps1 passes: the script itself checks for a merged
fix or an explicit reason, re-reading GitHub, before it closes anything.

Exit code 2 refuses the call, with the reason on stderr for the agent to read; 0 lets it run.

Only fleet seats are bound: start-fleet.ps1 installs this hook in each seat worktree's
.claude/settings.local.json (never in the committed settings), and it lets everything through unless
DEV_SYNC_SEAT is set. It is best-effort: a script file, `bash -c "…"`, or a JSON body sent with
`--input -` from a heredoc (the body is on its own line, so it's split off) gets past it. The rule in
docs/fleet.md is what binds.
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

function Test-ClosePart([string]$Part) {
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
    if ($first -match 'close-issue\.ps1$') { return $false }
    if ($first -notmatch '(^|[\\/])gh(\.exe)?$') { return $false }
    # Quotes come off every word, so `gh "issue" 'close'` is still `gh issue close`.
    $rest = @($words | Select-Object -Skip ($i + 1) | ForEach-Object { $_.Trim("'", '"') })
    $text = $rest -join ' '
    # gh issue close, delete or transfer (flags such as -R may come before the subcommand): each one
    # ends the issue's life in this repository.
    $issueAt = [array]::IndexOf($rest, 'issue')
    if ($issueAt -ge 0 -and ($issueAt + 1) -lt $rest.Count -and $rest[$issueAt + 1] -in @('close', 'delete', 'transfer')) { return $true }
    if ($rest -contains 'api') {
        if ($text -match 'closeIssue|deleteIssue|transferIssue') { return $true }
        if ($text -match 'updateIssue' -and $text -match 'CLOSED') { return $true }
        if ($text -match 'issues' -and $text -match '(?i)["'']?state["'']?\s*[:=]\s*["'']?closed\b') { return $true }
    }
    return $false
}

function Test-CloseCommand([string]$Text) {
    foreach ($part in (Get-CommandParts $Text)) {
        if (Test-ClosePart $part) { return $true }
    }
    return $false
}

# What the hook does when it can't check a command (#3075): an exception anywhere in it, or a tool call that isn't
# JSON. Exit 1 would be a non-blocking error to Claude Code, and the command would run unchecked. It refuses when the
# raw tool call could close an issue (it names gh and issue, api or graphql: every form Test-CloseCommand refuses
# does), and lets anything else through, so a fault can't stop a seat's other work. A fixed -match can't throw.
function Exit-Unchecked([string]$Raw, [string]$Why) {
    # The raw text is JSON (or meant to be): a newline in the command is written `\n`, so "cd x\ngh issue close 5"
    # has no word boundary before gh (#3085 review). Match on the text with JSON escapes decoded as well; the raw
    # text is kept too, in case it isn't JSON at all.
    $decoded = [regex]::Replace($Raw, '\\u([0-9a-fA-F]{4})', { param($m) [string][char][Convert]::ToInt32($m.Groups[1].Value, 16) })
    $decoded = [regex]::Replace($decoded, '\\([nrtbf])', ' ') -replace '\\(["\\/])', '$1'
    $scan = $Raw + "`n" + $decoded
    if ($scan -match '(?i)\bgh(\.exe)?\b' -and $scan -match '(?i)issue|graphql|\bapi\b') {
        [Console]::Error.WriteLine("Refused (#3075): close-guard could not check this command ($Why), and it may close an issue. Close issues only through scripts/fleet/close-issue.ps1; if this command doesn't close one, write it more simply, and if it keeps failing, post in alerts.")
        exit 2
    }
    [Console]::Error.WriteLine("close-guard: could not check this command ($Why); let through, as it names no gh issue call.")
    exit 0
}

# Tests call the functions above directly (scripts/fleet/close-issue.test.ps1).
if ($env:MAILCRANE_CLOSE_GUARD_LIB -eq '1') { return }
# Not a fleet seat: the fleet's rules don't bind anyone else.
if (-not $env:DEV_SYNC_SEAT) { exit 0 }

$raw = ''
# Everything below runs inside one try: an exception goes to Exit-Unchecked. `exit` inside it is not an exception.
try {
$raw = [Console]::In.ReadToEnd()
if (-not $raw) { exit 0 }
try {
    $call = $raw | ConvertFrom-Json
} catch {
    Exit-Unchecked $raw 'the tool call is not JSON'
}
# A test hook (heavy-guard-failclosed.test.ps1): before the check, it can only turn a let-through into a refusal of
# a command that names a gh issue call, which the check would refuse anyway when it closes one.
if ($env:MAILCRANE_CLOSE_GUARD_THROW -eq '1') { throw 'MAILCRANE_CLOSE_GUARD_THROW is set' }
$text = $call.tool_input.command
if (-not $text) { exit 0 }
if (Test-CloseCommand $text) {
    [Console]::Error.WriteLine(
        'Refused (#716): the fleet closes issues only through scripts/fleet/close-issue.ps1, which checks ' +
        'that a PR referencing the issue has merged (into any base), or takes an explicit reason: ' +
        'close-issue.ps1 <n> | -Duplicate <m> | -NotPlanned -Reason "..." | -Done -Evidence "...". ' +
        'An issue closed before its fix merges is never caught again.')
    exit 2
}
exit 0
} catch {
    Exit-Unchecked $raw "an error in the hook: $($_.Exception.Message -replace '[\r\n]+', ' ')"
}
