<#
.SYNOPSIS
Tests that heavy-guard.ps1 fails closed on the review and QA seats when something inside it throws, and close-guard.ps1
when it might close an issue (#3075).

.DESCRIPTION
An exception in the hook used to end it with exit 1, which Claude Code treats as a non-blocking error: the command ran
unchecked. Now any exception, and a tool call that isn't JSON, gets the hook's "ask" on review and QA (exit 2 when
unattended). Dev seats, the lead and non-seats are let through as before, with the error on stderr.

Cases: a trusted folder holding an unmatched '[' (it made Test-PlainCommand's -like throw on every git or gh command),
an exception forced through MAILCRANE_HEAVY_GUARD_THROW (honoured only on review and QA, after the #602 refusal), and
a tool call that isn't JSON. close-guard.ps1 had the same root cause: a fault there now refuses a command that names a
gh issue call (MAILCRANE_CLOSE_GUARD_THROW forces one) and lets anything else through. Expected answers are literals.
Nothing here runs cargo or Gradle.

.EXAMPLE
scripts/fleet/heavy-guard-failclosed.test.ps1
Prints one line per failed check and a summary; exits 1 when any failed.
#>
$ErrorActionPreference = 'Stop'
$failed = 0
$passed = 0
function Check([bool] $Ok, [string] $What) {
    if ($Ok) { $script:passed++; return }
    Write-Output "FAIL $What"
    $script:failed++
}

$guard = Join-Path $PSScriptRoot 'heavy-guard.ps1'
$trusted = 'C:/Users/Seat/AppData/Local/mailcrane/fleet-trusted/scripts/fleet'
# Runs the hook as a process; Raw is the whole stdin (a tool call's JSON unless a case says otherwise).
function Invoke-Guard([string] $Seat, [string] $Command, [bool] $Unattended, [string] $Trusted = $trusted, [bool] $Throw = $false, [string] $Raw = '') {
    $before = $ErrorActionPreference; $ErrorActionPreference = 'Continue'
    $saved = @{}
    $names = 'DEV_SYNC_SEAT', 'MAILCRANE_UNATTENDED', 'MAILCRANE_FLEET_TRUSTED', 'MAILCRANE_HEAVY_GUARD_THROW'
    foreach ($n in $names) { $saved[$n] = [Environment]::GetEnvironmentVariable($n) }
    try {
        $env:DEV_SYNC_SEAT = $Seat
        if ($Unattended) { $env:MAILCRANE_UNATTENDED = '1' } else { Remove-Item Env:MAILCRANE_UNATTENDED -ErrorAction SilentlyContinue }
        $env:MAILCRANE_FLEET_TRUSTED = $Trusted
        if ($Throw) { $env:MAILCRANE_HEAVY_GUARD_THROW = '1' } else { Remove-Item Env:MAILCRANE_HEAVY_GUARD_THROW -ErrorAction SilentlyContinue }
        $json = if ($Raw) { $Raw } else { @{ tool_name = 'Bash'; tool_input = @{ command = $Command } } | ConvertTo-Json -Compress }
        $out = $json | powershell.exe -NoProfile -ExecutionPolicy Bypass -File $guard 2>$null
        $code = $LASTEXITCODE
        $text = ($out -join "`n")
        if ($code -eq 2) { return 'refuse' }
        if ($code -ne 0) { return "exit $code" }
        if (-not $text) { return 'none' }
        if (($text | ConvertFrom-Json).hookSpecificOutput.permissionDecision -ceq 'ask') { return 'ask' }
        return "unexpected: $text"
    } finally {
        foreach ($n in $saved.Keys) { [Environment]::SetEnvironmentVariable($n, $saved[$n]) }
        $ErrorActionPreference = $before
    }
}

$bracket = 'C:/Users/x[1/AppData/Local/mailcrane/fleet-trusted/scripts/fleet'
foreach ($case in @(
        # A git read on review: let through, with a plain trusted folder and with one holding '[' (it threw: exit 1).
        @{ Seat = 'mailbot.review'; Unattended = $true; Cmd = 'git log --oneline'; Want = 'none' },
        @{ Seat = 'mailbot.review'; Unattended = $true; Cmd = 'git log --oneline'; Trusted = $bracket; Want = 'none' },
        @{ Seat = 'mailbot.qa'; Unattended = $false; Cmd = 'gh pr view 5'; Trusted = $bracket; Want = 'none' },
        # A git or gh command naming the trusted folder is still not plain: asked (refused when unattended).
        @{ Seat = 'mailbot.qa'; Unattended = $false; Cmd = "git log $trusted/a"; Want = 'ask' },
        @{ Seat = 'mailbot.qa'; Unattended = $false; Cmd = "git log C:\Users\Seat\AppData\Local\mailcrane\fleet-trusted\scripts\fleet\a"; Want = 'ask' },
        # Any exception: ask on review and QA, refuse when unattended; others let through.
        @{ Seat = 'mailbot.review'; Unattended = $false; Cmd = 'git status'; Throw = $true; Want = 'ask' },
        @{ Seat = 'mailbot.qa'; Unattended = $false; Cmd = 'git status'; Throw = $true; Want = 'ask' },
        @{ Seat = 'mailbot.review'; Unattended = $true; Cmd = 'git status'; Throw = $true; Want = 'refuse' },
        @{ Seat = 'mailbot.qa'; Unattended = $true; Cmd = 'git status'; Throw = $true; Want = 'refuse' },
        # The test switch is honoured only on review and QA, after the #602 refusal: it never weakens a refusal.
        @{ Seat = 'mailbot.review'; Unattended = $false; Cmd = 'cargo test'; Throw = $true; Want = 'refuse' },
        @{ Seat = 'mailbot.dev1'; Unattended = $true; Cmd = 'cargo test'; Throw = $true; Want = 'refuse' },
        @{ Seat = 'mailbot.dev1'; Unattended = $true; Cmd = 'git status'; Throw = $true; Want = 'none' },
        @{ Seat = 'mailbot.lead'; Unattended = $false; Cmd = 'git status'; Throw = $true; Want = 'none' },
        # A tool call that isn't JSON: the same.
        @{ Seat = 'mailbot.review'; Unattended = $false; Raw = '{not json'; Want = 'ask' },
        @{ Seat = 'mailbot.qa'; Unattended = $true; Raw = '{not json'; Want = 'refuse' },
        @{ Seat = 'mailbot.dev1'; Unattended = $true; Raw = '{not json'; Want = 'none' })) {
    $t = if ($case.ContainsKey('Trusted')) { $case.Trusted } else { $trusted }
    $raw = if ($case.ContainsKey('Raw')) { $case.Raw } else { $null }
    $got = Invoke-Guard $case.Seat $case.Cmd $case.Unattended $t ([bool]$case.Throw) $raw
    $what = if ($raw) { "stdin '$raw'" } else { "'$($case.Cmd)'" }
    Check ($got -ceq $case.Want) "$($case.Seat) unattended=$($case.Unattended) trusted=$t throw=$([bool]$case.Throw) $what is $($case.Want) (got $got)"
}

# --- close-guard.ps1, the same root cause: a fault refuses a command that names a gh issue call, nothing else ------
$closeGuard = Join-Path $PSScriptRoot 'close-guard.ps1'
function Invoke-CloseGuard([string] $Command, [bool] $Throw = $false, [string] $Raw = '') {
    $before = $ErrorActionPreference; $ErrorActionPreference = 'Continue'
    $saved = @{}
    foreach ($n in 'DEV_SYNC_SEAT', 'MAILCRANE_CLOSE_GUARD_THROW') { $saved[$n] = [Environment]::GetEnvironmentVariable($n) }
    try {
        $env:DEV_SYNC_SEAT = 'mailbot.dev1'
        if ($Throw) { $env:MAILCRANE_CLOSE_GUARD_THROW = '1' } else { Remove-Item Env:MAILCRANE_CLOSE_GUARD_THROW -ErrorAction SilentlyContinue }
        $json = if ($Raw) { $Raw } else { @{ tool_name = 'Bash'; tool_input = @{ command = $Command } } | ConvertTo-Json -Compress }
        $null = $json | powershell.exe -NoProfile -ExecutionPolicy Bypass -File $closeGuard 2>$null
        $code = $LASTEXITCODE
        if ($code -eq 2) { return 'refuse' }
        if ($code -eq 0) { return 'none' }
        return "exit $code"
    } finally {
        foreach ($n in $saved.Keys) { [Environment]::SetEnvironmentVariable($n, $saved[$n]) }
        $ErrorActionPreference = $before
    }
}
foreach ($case in @(
        @{ Cmd = 'gh issue close 5'; Want = 'refuse' },
        @{ Cmd = 'gh issue view 5'; Want = 'none' },
        @{ Cmd = 'gh issue close 5'; Throw = $true; Want = 'refuse' },
        @{ Cmd = 'gh api repos/o/r/issues/5 -X PATCH -f state=closed'; Throw = $true; Want = 'refuse' },
        @{ Cmd = 'gh api graphql -f query=x'; Throw = $true; Want = 'refuse' },
        @{ Cmd = 'git status'; Throw = $true; Want = 'none' },
        # A newline or tab before gh is written \n or \t in the JSON: no word boundary before gh in the raw text (#3085 review).
        @{ Cmd = "cd x`ngh issue close 5"; Throw = $true; Want = 'refuse' },
        @{ Cmd = "cd x`r`ngh api graphql -f query=x"; Throw = $true; Want = 'refuse' },
        @{ Cmd = "cd x`tgh issue close 5"; Throw = $true; Want = 'refuse' },
        @{ Cmd = "cd x`ngit status"; Throw = $true; Want = 'none' },
        @{ Raw = '{"tool_input":{"command":"cd x\ngh issue close 5"'; Want = 'refuse' },
        @{ Raw = '{"tool_input":{"command":"cd x; \u0067h issue close 5"'; Want = 'refuse' },
        @{ Raw = '{"tool_input":{"command":"gh issue close 5"'; Want = 'refuse' },
        @{ Raw = '{not json: git status'; Want = 'none' })) {
    $raw = if ($case.ContainsKey('Raw')) { $case.Raw } else { '' }
    $got = Invoke-CloseGuard $case.Cmd ([bool]$case.Throw) $raw
    $what = if ($raw) { "stdin '$raw'" } else { "'$($case.Cmd)'" }
    Check ($got -ceq $case.Want) "close-guard throw=$([bool]$case.Throw) $what is $($case.Want) (got $got)"
}

Write-Output "heavy-guard-failclosed: $passed passed, $failed failed"
if ($failed -gt 0) { exit 1 }
exit 0
