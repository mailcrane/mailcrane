<#
.SYNOPSIS
Tests that an abbreviated risky git long option makes a git or gh read ask on review and QA (#3088).

.DESCRIPTION
git's parse-options takes any unambiguous abbreviation of a long option, but Test-PlainCommand refused the risky ones
(--exec, --open-files-in-pager, --upload-pack, --receive-pack, --config-env, --output, --output-directory, --dir,
--clobber) by their full names only. So `git grep --open-files-in=x`, `git fetch --upload-p=x` and `git diff --outp=x`
passed as plain reads. Now any `--` word that is a prefix of one of those names makes the command ask. Common read
options that only share a first letter (--oneline, --stat, --name-only, --detach, --dirstat, --json) still go through.
The option is read as git gets it: quoted ("--upload-p=x", --"upload-pack"=x) or after a backslash, and a short-option
group asks when any of its letters is c, o, O or D (-nOcalc). A quoted value after a text option (--body, -m) is text.
Expected answers are literals. Nothing here runs cargo or Gradle.

.EXAMPLE
scripts/fleet/heavy-guard-abbrev.test.ps1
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
$env:MAILCRANE_FLEET_TRUSTED = 'C:/Users/Seat/AppData/Local/mailcrane/fleet-trusted/scripts/fleet'

$asks = @(
    # The issue's cases.
    'git grep --open-files-in=scripts/fleet/x.sh pattern',
    'git fetch --upload-p=calc origin',
    'git diff --outp=C:/x/evil.txt',
    'git log --outp=C:/x/evil.txt',
    # Other abbreviations of each risky name, with and without a value.
    'git grep --open=x pattern',
    'git grep --o pattern',
    'git fetch --upload=x origin',
    'git fetch --up x origin',
    'git fetch --rec=x origin',
    'git fetch origin --receive-p=x',
    'git log --config-e=x',
    'git log --config-env=x',
    'git rev-list --ex=x HEAD',
    'git diff --output-d=C:/x',
    'git diff --out C:/x/evil.txt',
    'gh run download 1 --di C:/x',
    'gh release download v1 --clob',
    # The shell strips quotes and backslashes before git reads the word (#3088 self-review).
    'git fetch "--upload-p=calc" origin',
    "git fetch '--upload-pack=calc' origin",
    'git fetch --"upload-pack"=calc origin',
    'git fetch \--upload-p=calc origin',
    'git diff "--outp=C:/x/evil.txt"',
    # A short-option group hiding -O, -o, -c or -D after its first letter.
    'git grep -nOcalc foo',
    'git grep -iOcalc foo',
    'git ls-files -zo',
    # The full names still ask.
    'git grep --open-files-in-pager=x pattern',
    'git fetch --upload-pack=x origin',
    'git diff --output=C:/x/evil.txt'
)
$plain = @(
    'git log --oneline -5',
    'git diff --stat origin/main...HEAD',
    'git diff --name-only origin/main...HEAD',
    'git diff --dirstat origin/main...HEAD',
    'git switch --detach origin/main',
    'git log --format=%h -3',
    'git log --reverse --oneline',
    'git grep --count pattern',
    'git log --exclude=refs/x --all',
    'gh pr view 5 --json title',
    'gh pr list --repo o/r --state open',
    'gh pr comment 5 --body "pass --upload-p=x to fetch"',
    'git commit -m "--outp is an abbreviation"',
    'git diff origin/main...HEAD -- scripts/fleet/heavy-guard.ps1',
    'git log -p -n 5',
    'git status -sb',
    'git log --grep "--outp"',
    'gh pr create -t "x" -b "-O and --upload-p are options"'
)
foreach ($seat in 'review', 'qa', 'mailbot.review', 'mailbot.qa') {
    foreach ($cmd in $asks) { Check (Test-BranchBuildCommand $cmd $seat) "$seat asks on '$cmd'" }
    foreach ($cmd in $plain) { Check (-not (Test-BranchBuildCommand $cmd $seat)) "$seat lets '$cmd' through" }
}
foreach ($cmd in $asks) { Check (-not (Test-BranchBuildCommand $cmd 'mailbot.dev1')) "dev1 is unchanged on '$cmd'" }
# git matches options case-sensitively, and so does the guard: --OUTP is no git option.
Check (-not (Test-RiskyLongOption '--OUTP=x')) 'an upper-case word is not an abbreviation'
Check (-not (Test-RiskyLongOption '--')) 'a bare -- is not an option'
Check (-not (Test-RiskyLongOption '--outputs')) 'a longer word is not an abbreviation'

Write-Output "heavy-guard-abbrev: $passed passed, $failed failed"
if ($failed -gt 0) { exit 1 }
exit 0
