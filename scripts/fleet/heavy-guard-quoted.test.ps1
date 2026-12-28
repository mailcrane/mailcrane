<#
.SYNOPSIS
Tests that heavy-guard.ps1 reads a trusted fleet script's quoted free-text values as text on the review and QA
seats (#3068), while every command that really runs something still asks (attended) or is refused (unattended).

.DESCRIPTION
`<trusted>/clear.ps1 -Note "just a note"` used to ask on review and QA (refused when unattended): the #2621 check
read every word of the command, quotes included, and "just", "go", "make", "hash", "sort", "?", "clear.test.ps1"
and " -f " are on its lists. The expected answers are literals here, from #3068's spec (the notes the spec saw
ask on main, and its list of commands that must still ask), never computed by the guard.

Nothing here runs cargo or Gradle: Test-BranchBuildCommand and Test-UntrustedHeavyScript are called in-process, and
a few cases run the hook end to end with the tool call's JSON on stdin.

.EXAMPLE
scripts/fleet/heavy-guard-quoted.test.ps1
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

$env:MAILCRANE_HEAVY_GUARD_LIB = '1'
. (Join-Path $PSScriptRoot 'heavy-guard.ps1')
Remove-Item Env:MAILCRANE_HEAVY_GUARD_LIB

$trusted = 'C:/Users/Seat/AppData/Local/mailcrane/fleet-trusted/scripts/fleet'
$trustedBefore = $env:MAILCRANE_FLEET_TRUSTED
$env:MAILCRANE_FLEET_TRUSTED = $trusted
$seats = @('review', 'qa', 'mailbot.review', 'mailbot.qa')

# --- Not asked: plain notes, each of which asked on main (the spec's run, and this test before the fix) -----------
$notes = @('file test covers config', 'just a note', 'no go', 'use make', 'covers clear.test.ps1', 'a test.sh', 'is it ok?',
    'uses config.js', 'see scripts/fleet', 'a . b', 'x -f y', 'hash sort')
$free = [System.Collections.Generic.List[string]]::new()
foreach ($n in $notes) {
    $free.Add("powershell -NoProfile -File $trusted/clear.ps1 -Pr 5 -Sha abcdef1 -Note `"$n`"")
    $free.Add("$trusted/clear.ps1 -Pr 5 -Sha abcdef1 -Note `"$n`"")
    $free.Add("powershell -NoProfile -File $trusted/clear.ps1 -Pr 5 -Revoke -Reason `"$n`"")
    $free.Add("powershell -NoProfile -File $trusted/clear.ps1 -Pr 5 -Sha abcdef1 -Note '$n'")
}
# -File in any case: powershell.exe takes -file and -FILE, and the check must too (#3074 review).
$free.Add("powershell -NoProfile -file $trusted/clear.ps1 -Pr 5 -Sha abcdef1 -Note `"use make`"")
$free.Add("powershell -noprofile -FILE $trusted/clear.ps1 -Pr 5 -Sha abcdef1 -Note `"covers clear.test.ps1`"")
# Other trusted scripts with a free-text parameter, and the spec's tricky inputs.
$long = 'covers make and hash sort ' * 200
foreach ($cmd in @(
        "powershell -NoProfile -File $trusted/qa-pass.ps1 -Pr 5 -Sha abcdef1 -Level light -Reason `"no go: use make`"",
        "pwsh -NoProfile -File $trusted/close-issue.ps1 3068 -Done -Evidence `"see scripts/fleet/clear.test.ps1`"",
        "powershell.exe -NoProfile -ExecutionPolicy Bypass -File $trusted/qa/share.ps1 -Text `"a ? b`"",
        "$trusted/qa/dev-mail-thread.ps1 -Account test@example.org -Count 2 -Subject `"is it ok?`" -Body `"just a note`"",
        "$trusted/qa/dev-mail-move.ps1 -Subject `"Can we make it?`" -From INBOX -To Archive",
        "$trusted\clear.ps1 -Pr 5 -Sha abcdef1 -Note `"use make`"",
        "$trusted/clear.ps1 -Pr 5 -Sha abcdef1 -Note `"`"",
        "$trusted/clear.ps1 -Pr 5 -Sha abcdef1 -Note `"$long`"",
        "$trusted/clear.ps1 -Pr 5 -Sha abcdef1 -Note `"no go $([char]0x05E9)$([char]0x05DC)$([char]0x05D5)$([char]0x05DD) caf$([char]0x00E9) make`"",
        "$trusted/clear.ps1 -Pr 5 -Sha abcdef1 -Note `"-f x`"",
        "$trusted/clear.ps1 -Pr 5 -Sha abcdef1 -Note `"use make`" -Note `"hash sort`"",
        "$trusted/clear.ps1 -Pr 5 -Sha abcdef1 -Note 'it''s make'",
        "$trusted/clear.ps1 -Pr 5 -Sha abcdef1 -Note `"checked with gh pr checks`"",
        "powershell -NoProfile -File $trusted/qa-pass.ps1 -Pr 5 -Sha abcdef1 -Note 'rebased on git main'",
        "$trusted/clear.ps1 -Pr 5 -Sha abcdef1 -note `"use make`"",
        "$trusted/clear.ps1 -Pr 5 -Sha abcdef1 -Note 'cost `$5 to make'",
        "$trusted/clear.ps1 -Pr 5 -Sha abcdef1 -Note `"use make; then | hash & sort`"",
        "$trusted/clear.ps1 -Pr 5 -Sha abcdef1 -Note `"heavy.ps1 refused`"")) {
    $free.Add($cmd)
}
foreach ($seat in $seats) {
    foreach ($cmd in $free) {
        $show = if ($cmd.Length -gt 160) { $cmd.Substring(0, 160) + '...' } else { $cmd }
        Check (-not (Test-BranchBuildCommand $cmd $seat)) "not asked: $seat '$show'"
        # The check is pure: the same command gives the same answer again.
        Check (-not (Test-BranchBuildCommand $cmd $seat)) "not asked, second run: $seat '$show'"
    }
}
# A note that names heavy.ps1 is text, not a run of the branch's heavy.ps1 (#2611's refusal).
foreach ($cmd in @("$trusted/clear.ps1 -Pr 5 -Sha abcdef1 -Note `"heavy.ps1 refused`"",
        "powershell -NoProfile -File $trusted/qa-pass.ps1 -Pr 5 -Reason 'scripts/fleet/heavy.ps1 asked'")) {
    Check (-not (Test-UntrustedHeavyScript $cmd 'mailbot.review' $trusted $true)) "#2611 not refused: '$cmd'"
}

# --- Masking never throws, whatever the case of -File or what follows it (#3074 review)
foreach ($cmd in @("powershell -NoProfile -file $trusted/clear.ps1 -Note `"x`"", "powershell -NoProfile -FILE $trusted/clear.ps1 -Note `"x`"",
        "powershell -NoProfile -fIlE C:/elsewhere/x.ps1 -Note `"x`"", "pwsh -file $trusted/clear.ps1 -Note `"x`"")) {
    $threw = $false
    try { $null = Get-MaskedTrustedRun $cmd "$trusted/" } catch { $threw = $true }
    Check (-not $threw) "masking does not throw: '$cmd'"
}

# --- Still asked: anything that runs something, a path value, the branch's copy, or text the shells read differently
$asks = @(
    # -File in any case with something after it: masking never throws (an error let the hook's exit 1 through, #3074
    # review), and what follows is still checked.
    "powershell -NoProfile -file $trusted/clear.ps1 -Pr 5 -Sha abcdef1 -Note `"ok`"; cargo test",
    "powershell -NoProfile -FILE $trusted/clear.ps1 -Pr 5 -Sha abcdef1 -Note `"ok`" make",
    "powershell -NoProfile -file scripts/fleet/clear.ps1 -Pr 5 -Note `"x`"",
    "powershell -NoProfile -File $trusted/clear.ps1 -Pr 5 -Sha abcdef1 -Note `"`$(cargo test)`"",
    ("powershell -NoProfile -File $trusted/clear.ps1 -Pr 5 -Sha abcdef1 -Note " + '"`cargo test`"'),
    "powershell -NoProfile -File $trusted/clear.ps1 -Pr 5 -Sha abcdef1 -Note `"`$x`"",
    "powershell -NoProfile -File $trusted/clear.ps1 -Pr 5 -Sha abcdef1 -Note `"ok`"; cargo test",
    "powershell -NoProfile -File $trusted/clear.ps1 -Pr 5 -Sha abcdef1 -Note `"ok`" | sh",
    "powershell -NoProfile -File $trusted/clear.ps1 -Pr 5 -Sha abcdef1 -Note `"ok`" & make",
    "powershell -NoProfile -File $trusted/clear.ps1 -Pr 5 -Sha abcdef1 -Note ok make",
    "$trusted/clear.ps1 -Pr 5 -Sha abcdef1 -Note `"ok`" make",
    "$trusted/clear.ps1 -Pr 5 -Sha abcdef1 -Note `"ok`"(cargo test)",
    "$trusted/clear.ps1 -Pr 5 -Sha abcdef1 -Note `"ok`",(cargo test)",
    'bash -c "cargo test"',
    'powershell -Command "cargo test"',
    "iex 'cargo test'",
    'powershell -NoProfile -File scripts/fleet/clear.ps1 -Note "x"',
    'scripts/fleet/clear.ps1 -Pr 5 -Note "x"',
    "$trusted/clear.ps1 -Pr 5 -Note `"x`"; $trusted/clear.ps1 -Pr 6 -Note `"use make`"",
    "$trusted/clear.ps1 -Pr 5 -Note `"x`" && cargo check",
    # A quote of the other kind inside a value never hides what follows it.
    "powershell -NoProfile -File $trusted/clear.ps1 -Pr 5 -Sha abcdef1 -Note `"a'b`" ; cargo test",
    "$trusted/clear.ps1 -Pr 5 -Note 'a`"b' make",
    # A quote left open, an escaped quote, a typographic quote (PowerShell closes a string on one), a newline.
    "$trusted/clear.ps1 -Pr 5 -Note `"use make",
    "$trusted/clear.ps1 -Pr 5 -Note `"say \`" make \`"`"",
    "$trusted/clear.ps1 -Pr 5 -Note `"a$([char]0x201D) ; cargo test ; $([char]0x201C)b`"",
    "$trusted/clear.ps1 -Pr 5 -Note 'a$([char]0x2019) ; cargo test ; $([char]0x2018)b'",
    "$trusted/clear.ps1 -Pr 5 -Note `"ok`"`ncargo test",
    "$trusted/clear.ps1 -Pr 5 -Note @'`nuse make`n'@",
    # The trusted folder in a value (a write or a cd into the copy is what the check is for), and a short name.
    "$trusted/clear.ps1 -Pr 5 -Note `"see $trusted/x`"",
    "$trusted/clear.ps1 -Pr 5 -Note `"see ~/AppData/Local/mailcrane/fleet-trusted/x`"",
    "$trusted/clear.ps1 -Pr 5 -Note `"see MAILCR~1/x`"",
    # Not a free-text parameter: a path the script reads or runs is checked as before.
    "powershell -NoProfile -File $trusted/run-fleet-tests.ps1 -Dir `"scripts/fleet`"",
    "$trusted/merge-check.ps1 -Pr 5 -RepoDir `"scripts/x.sh`"",
    "$trusted/clear.ps1 -Pr 5 -Sha `"make`"",
    # Only the parameters each script declares, spelled in full: a shortened name binds to a longer parameter
    # (reviewed-head.ps1 -Body is its -BodyFile, which it writes), and an undeclared one binds by position.
    "powershell -NoProfile -File $trusted/reviewed-head.ps1 -Pr 5 -Body 'scripts/x.sh'",
    "$trusted/qa/dev-mail-thread.ps1 -Title `"scripts/x`" -Count 2",
    "$trusted/clear.ps1 -Pr 5 -Sha abcdef1 -Not `"scripts/x`"",
    "$trusted/clear.ps1 -Pr 5 -Sha abcdef1 -Evidence `"scripts/x`"",
    # A quote or backslash inside a value: Windows PowerShell 5.1 hands it to powershell.exe unescaped, where it can
    # end the value and add parameters (-Config) the check never saw; so the value is read as words.
    "powershell -NoProfile -File $trusted/qa/share.ps1 -Text 'a `" -Config scripts/x.json'",
    "powershell -NoProfile -File $trusted/qa/share.ps1 -Text 'a b\' -Subject 'c -Config scripts/x.json'",
    "$trusted/clear.ps1 -Pr 5 -Sha abcdef1 -Note `"say `"`"go`"`" now`"",
    # heavy.ps1 runs its arguments: nothing in its command is masked.
    "$trusted/heavy.ps1 cargo test -Note `"x`"",
    "powershell -NoProfile -File $trusted/heavy.ps1 -Note `"use make`"",
    # Not a trusted script run: a reader, or a script outside the trusted copy.
    "cat x -Note `"use make`"",
    "C:/x/clear.ps1 -Note `"use make`""
)
foreach ($seat in $seats) {
    foreach ($cmd in $asks) {
        $show = $cmd -replace "`n", '\n'
        Check (Test-BranchBuildCommand $cmd $seat) "still asks: $seat '$show'"
    }
}
# #2611: a note naming heavy.ps1 still counts when the script is not a trusted run.
Check (Test-UntrustedHeavyScript 'scripts/fleet/clear.ps1 -Note "heavy.ps1"' 'mailbot.review' $trusted $true) '#2611 still refused: the branch copy of clear.ps1 with a heavy.ps1 note'
Check (Test-UntrustedHeavyScript "$trusted/heavy.ps1 -Note `"scripts/fleet/heavy.ps1`"" 'mailbot.review' $trusted $true) '#2611 still refused: heavy.ps1 given a branch heavy.ps1'

# --- Dev seats, the lead and non-seats: never asked, as before ------------------------------------------------------
foreach ($seat in 'dev1', 'mailbot.dev1', 'lead', '') {
    foreach ($cmd in @($free[0], $asks[0], $asks[3])) {
        Check (-not (Test-BranchBuildCommand $cmd $seat)) "not a review or QA seat: '$seat' isn't asked for '$cmd'"
    }
}

# --- End to end: the hook as a process, attended (ask) and unattended (refuse) --------------------------------------
$guard = Join-Path $PSScriptRoot 'heavy-guard.ps1'
function Invoke-Guard([string] $Seat, [string] $Command, [bool] $Unattended) {
    $before = $ErrorActionPreference; $ErrorActionPreference = 'Continue'
    $saved = @{}
    foreach ($n in 'DEV_SYNC_SEAT', 'MAILCRANE_UNATTENDED') { $saved[$n] = [Environment]::GetEnvironmentVariable($n) }
    try {
        $env:DEV_SYNC_SEAT = $Seat
        if ($Unattended) { $env:MAILCRANE_UNATTENDED = '1' } else { Remove-Item Env:MAILCRANE_UNATTENDED -ErrorAction SilentlyContinue }
        $json = @{ tool_name = 'Bash'; tool_input = @{ command = $Command } } | ConvertTo-Json -Compress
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
foreach ($case in @(
        @{ Seat = 'mailbot.review'; Unattended = $true; Cmd = "powershell -NoProfile -File $trusted/clear.ps1 -Pr 5 -Sha abcdef1 -Note `"file test covers config`""; Want = 'none' },
        @{ Seat = 'mailbot.review'; Unattended = $true; Cmd = "$trusted/clear.ps1 -Pr 5 -Sha abcdef1 -Note `"heavy.ps1 refused; is it ok?`""; Want = 'none' },
        @{ Seat = 'mailbot.qa'; Unattended = $false; Cmd = "powershell -NoProfile -File $trusted/qa-pass.ps1 -Pr 5 -Sha abcdef1 -Reason `"use make`""; Want = 'none' },
        @{ Seat = 'mailbot.review'; Unattended = $true; Cmd = "powershell -NoProfile -File $trusted/clear.ps1 -Pr 5 -Sha abcdef1 -Note `"`$(cargo check)`""; Want = 'refuse' },
        @{ Seat = 'mailbot.qa'; Unattended = $false; Cmd = "powershell -NoProfile -File $trusted/clear.ps1 -Pr 5 -Sha abcdef1 -Note ok make"; Want = 'ask' })) {
    $got = Invoke-Guard $case.Seat $case.Cmd $case.Unattended
    Check ($got -ceq $case.Want) "hook end to end: $($case.Seat) unattended=$($case.Unattended) '$($case.Cmd)' is $($case.Want) (got $got)"
}

if ($trustedBefore) { $env:MAILCRANE_FLEET_TRUSTED = $trustedBefore } else { Remove-Item Env:MAILCRANE_FLEET_TRUSTED -ErrorAction SilentlyContinue }
Write-Output "heavy-guard-quoted: $passed passed, $failed failed"
if ($failed -gt 0) { exit 1 }
exit 0
