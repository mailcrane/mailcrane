<#
.SYNOPSIS
Tests that a git or gh command naming the trusted copy by a quoted, relative or short path asks on review and QA (#3084).

.DESCRIPTION
Test-PlainCommand let a git or gh read through when no word outside quotes held the full trusted path, and
Test-BranchBuildCommand returned at once, before its own trusted-name, relative and short-name checks ran. So
`gh repo clone o/r "<trusted>/x"`, `git -C ../../AppData/Local/mailcrane/fleet-trusted log` and a MAILCR~1 path ran
with no prompt. Now a git or gh word holding the trusted folder's name (any case, quoted or not, backslashes too), a
short name (~ then a digit) or a `..` path segment makes the command a branch command: it asks, and is refused when
the seat is unattended. A quoted value right after a text option (--body, --title, -m, --grep...) stays text. The
file-writing gh subcommands (repo clone, run download, release download) stay plain reads, with these path checks
(option (b) of the spec). Plain reads still go through. Expected answers are literals. Nothing here runs cargo or Gradle.

.EXAMPLE
scripts/fleet/heavy-guard-trusted-forms.test.ps1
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
$env:MAILCRANE_HEAVY_GUARD_LIB = '1'
. $guard
Remove-Item Env:MAILCRANE_HEAVY_GUARD_LIB

$trusted = 'C:/Users/Seat/AppData/Local/mailcrane/fleet-trusted/scripts/fleet'
$trustedWin = $trusted -replace '/', '\'

$asks = @(
    "gh repo clone o/r `"$trusted/x`"",
    "gh repo clone o/r '$trusted/x'",
    "gh repo clone o/r `"$trustedWin\x`"",
    "gh run download 1 -D $trusted/x",
    "gh run download 1 -D `"$trusted/x`"",
    'git -C ../../AppData/Local/mailcrane/fleet-trusted log',
    'git -C ..\..\AppData\Local\mailcrane\fleet-trusted log',
    'git -C ../../wt log',
    'git -C .. log',
    'gh repo clone o/r C:/Users/X/AppData/Local/MAILCR~1/fleet-trusted/y',
    'gh repo clone o/r C:\Users\X\AppData\Local\MAILCR~1\FLEET-~1\y',
    'gh repo clone o/r C:/Users/X/AppData/Local/mailcrane/FLEET-~1',
    'gh repo clone o/r ~/AppData/Local/mailcrane/FLEET-~1',
    'git fetch -q "../../AppData/Local/x" main',
    "git checkout -t '../x'",
    'git log -b "C:/x/fleet-trusted"',
    "gh repo clone o/r `"C:/Users/X/MAILCR~1/y`"",
    'gh release download v1 --dir C:/x/fleet-trusted',
    'gh repo clone o/r C:/x/Fleet-Trusted/y',
    "gh repo clone o/r 'C:/x/FLEET-TRUSTED/y'",
    'git -C C:/Users/X/AppData/Local/mailcrane/fleet-trusted status',
    'gh api repos/o/r/contents/x --cache 1h --hostname fleet-trusted',
    # A text option swallowed as another option's value: gh reads --body as -u's value, the quoted word as the
    # clone's folder (#3086 review). In gh repo no quoted word is text.
    "gh repo clone o/r -u --body `"$trusted/x`"",
    "gh repo clone o/r -u --title 'C:/x/fleet-trusted/y'",
    'gh repo clone o/r -u -b "../x"',
    "gh repo fork o/r --clone --remote-name --body `"$trusted/x`"",
    # Deliberate false asks: search text holding the folder's name or a `..` segment is checked as a path.
    'git grep "fleet-trusted"',
    'git log --format="%h .. %s"'
)
$plain = @(
    'gh pr view 5',
    'git log --oneline -5',
    'gh pr comment 5 --body "see C:/tmp/x"',
    'git diff origin/main...HEAD',
    'git diff refs/remotes/origin/main...HEAD -- scripts/fleet/heavy-guard.ps1',
    'git log HEAD~3..HEAD',
    'git show HEAD~1',
    "gh pr comment 5 --body 'run $trusted/heavy.ps1 cargo test'",
    'gh pr comment 5 --body "the fleet-trusted copy and MAILCR~1 and ../x"',
    "gh pr edit 5 --title 'fleet-trusted: quoted paths ask'",
    "git log --grep `"fleet-trusted`"",
    'git commit -m "fleet-trusted: note about ../x"',
    "gh pr create -t 'fleet-trusted asks' -b 'see ../x and MAILCR~1/y'",
    "gh api repos/o/r -q '.fleet-trusted'",
    'gh repo clone o/r C:/tmp/x',
    "gh repo view o/r --json name -q '.name'",
    'git show HEAD~1:scripts/fleet/heavy-guard.ps1',
    'git diff origin/main~1',
    'git log -- ~/notes'
)
$env:MAILCRANE_FLEET_TRUSTED = $trusted
foreach ($seat in 'review', 'qa', 'mailbot.review', 'mailbot.qa') {
    foreach ($cmd in $asks) { Check (Test-BranchBuildCommand $cmd $seat) "$seat asks on '$cmd'" }
    foreach ($cmd in $plain) { Check (-not (Test-BranchBuildCommand $cmd $seat)) "$seat lets '$cmd' through" }
}
foreach ($cmd in $asks) { Check (-not (Test-BranchBuildCommand $cmd 'mailbot.dev1')) "dev1 is unchanged on '$cmd'" }
# A trusted folder whose name is under 4 characters: its full path inside quotes still asks (#3084 self-review).
$env:MAILCRANE_FLEET_TRUSTED = 'C:/ft/scripts/fleet'
foreach ($cmd in @('gh repo clone o/r "C:/ft/scripts/fleet/x"', "gh repo clone o/r 'C:\ft\scripts\fleet\x'")) {
    Check (Test-BranchBuildCommand $cmd 'mailbot.review') "short trusted folder: review asks on '$cmd'"
}
Check (-not (Test-BranchBuildCommand 'gh repo clone o/r C:/tmp/x' 'mailbot.review')) 'short trusted folder: review lets another path through'
$env:MAILCRANE_FLEET_TRUSTED = $trusted

# The hook as a process: asks when attended, refuses when unattended, lets a plain read through.
function Invoke-Guard([string] $Seat, [string] $Command, [bool] $Unattended) {
    $before = $ErrorActionPreference; $ErrorActionPreference = 'Continue'
    $saved = @{}
    foreach ($n in 'DEV_SYNC_SEAT', 'MAILCRANE_UNATTENDED', 'MAILCRANE_FLEET_TRUSTED') { $saved[$n] = [Environment]::GetEnvironmentVariable($n) }
    try {
        $env:DEV_SYNC_SEAT = $Seat
        if ($Unattended) { $env:MAILCRANE_UNATTENDED = '1' } else { Remove-Item Env:MAILCRANE_UNATTENDED -ErrorAction SilentlyContinue }
        $env:MAILCRANE_FLEET_TRUSTED = $trusted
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
$hook = @(
    @{ Seat = 'mailbot.review'; Cmd = "gh repo clone o/r `"$trusted/x`""; Unattended = $false; Want = 'ask' },
    @{ Seat = 'mailbot.qa'; Cmd = 'git -C ../../AppData/Local/mailcrane/fleet-trusted log'; Unattended = $true; Want = 'refuse' },
    @{ Seat = 'mailbot.review'; Cmd = 'gh repo clone o/r C:/Users/X/AppData/Local/MAILCR~1/y'; Unattended = $true; Want = 'refuse' },
    @{ Seat = 'mailbot.qa'; Cmd = 'gh pr view 5'; Unattended = $true; Want = 'none' }
)
foreach ($case in $hook) {
    $got = Invoke-Guard $case.Seat $case.Cmd $case.Unattended
    Check ($got -ceq $case.Want) "hook $($case.Seat) unattended=$($case.Unattended) '$($case.Cmd)' is $($case.Want) (got $got)"
}

Write-Output "heavy-guard-trusted-forms: $passed passed, $failed failed"
if ($failed -gt 0) { exit 1 }
exit 0
