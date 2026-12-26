<#
.SYNOPSIS
Tests that a PR branch can't make a seat's no-prompt tool run the branch's own code (#2611).

.DESCRIPTION
A seat that reviews or tests a PR has that branch checked out, and the no-prompt lines in seat-permissions.json
(git, cargo fmt, zola, lychee, the scripts) then read files the branch's author wrote. Each case builds a hostile
branch in a scratch folder, with a "marker" the hostile files write if their code runs, runs the tool, and passes
only when the marker is absent. Where a tool CAN be made to run code (lychee's `preprocess` in ./lychee.toml, git
with a `core.hooksPath` that only .git/config can set), a control run proves the fixture is potent: without it a
"no marker" would prove nothing. zola, lychee and cargo are skipped when not installed.

The verdicts are in the PR (#2611) and in docs/fleet.md, "Seat permissions and the trusted copy":
  zola build / check   no   (Tera, Sass and shortcodes have no way to run a command)
  lychee               YES  (./lychee.toml `preprocess` runs a command): fixed, only `--config <trusted>/lychee.toml`
  git merge/switch/add no   (hooks and drivers come from .git/config, which a tree can't write)
  heavy, clear         YES  (relative path runs the branch's copy): fixed, trusted copy + guard (test-heavy.ps1)
  prepush              YES  (runs the branch's changed fleet tests and clippy, by design): own-branch tool, no allow line
  cargo fmt            YES  (a branch [alias] fmt in .cargo/config.toml wins over cargo-fmt): no allow line (#2628)

.EXAMPLE
scripts/fleet/branch-no-prompt.test.ps1
Prints one line per check; exits 1 when any failed.
#>
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'git-clean-env.ps1')
$null = Clear-GitEnv
$failed = 0
function Check([bool] $Ok, [string] $What, [string] $Detail = '') {
    if ($Ok) { Write-Output "ok   $What" } else { Write-Output "FAIL $What"; if ($Detail) { Write-Output $Detail }; $script:failed++ }
}
$tmp = Join-Path ([IO.Path]::GetTempPath()) "branch-no-prompt-test-$PID"
New-Item -ItemType Directory -Force $tmp | Out-Null
$utf8 = New-Object Text.UTF8Encoding $false
function Write-File([string] $Path, [string] $Text) {
    New-Item -ItemType Directory -Force (Split-Path $Path -Parent) | Out-Null
    [IO.File]::WriteAllText($Path, $Text, $utf8)
}
function Fwd([string] $Path) { return ($Path -replace '\\', '/') }
function Invoke-Quiet([scriptblock] $Body) {
    $before = $ErrorActionPreference; $ErrorActionPreference = 'Continue'
    try { $out = & $Body 2>&1 | ForEach-Object { "$_" }; return [pscustomobject]@{ Code = $LASTEXITCODE; Out = ($out -join "`n") } }
    finally { $ErrorActionPreference = $before }
}
# True when one line of a merged 2>&1 output is exactly $Sha. git rev-parse of an ambiguous name prints the sha on
# stdout and a warning on stderr, and 2>&1 doesn't keep the two in order (#3071): the sha can come first or last.
function Test-ShaLine([string] $Out, [string] $Sha) {
    return [bool]($Sha -and @($Out -split "`r?`n" | Where-Object { $_.Trim() -ceq $Sha }).Count)
}
function Invoke-G([string[]] $GitArgs) {
    Invoke-Quiet { & git -c user.name=t -c user.email=t@example.invalid -c commit.gpgsign=false -c core.autocrlf=false @GitArgs }
}

$sha0 = '0123456789abcdef0123456789abcdef01234567'; $warn = "warning: refname 'origin/main' is ambiguous."
Check (Test-ShaLine "$warn`n$sha0" $sha0) 'Test-ShaLine: the sha after the ambiguity warning is found (#3071)'
Check (Test-ShaLine "$sha0`n$warn" $sha0) 'Test-ShaLine: the sha before the ambiguity warning is found too (#3071)'
Check (-not (Test-ShaLine "$warn`nx$sha0" $sha0) -and -not (Test-ShaLine $warn '')) 'Test-ShaLine: only a whole line counts, and an empty sha never matches'

# --- git: merge, switch --detach, add, status, diff, log, fetch -------------------------------------------------
$marker = Join-Path $tmp 'git-marker.txt'
$hook = "#!/bin/sh`necho ran >> '$(Fwd $marker)'`nexit 0`n"
$repo = Join-Path $tmp 'repo'
New-Item -ItemType Directory -Force $repo | Out-Null
Push-Location $repo
try {
    $null = Invoke-G @('init', '-q', '-b', 'main', '.')
    Write-File (Join-Path $repo 'README.md') "base`n"
    $null = Invoke-G @('add', '-A'); $null = Invoke-G @('commit', '-q', '-m', 'base')
    # origin/main moves on (one new file), so `git merge origin/main` makes a real merge commit.
    $null = Invoke-G @('switch', '-q', '-c', 'upstream')
    Write-File (Join-Path $repo 'upstream.txt') "upstream`n"
    $null = Invoke-G @('add', '-A'); $null = Invoke-G @('commit', '-q', '-m', 'upstream')
    $null = Invoke-G @('update-ref', 'refs/remotes/origin/main', 'HEAD')
    $bare = Join-Path $tmp 'origin.git'
    $null = Invoke-Quiet { & git init -q --bare $bare }
    $null = Invoke-G @('remote', 'add', 'origin', (Fwd $bare))
    $null = Invoke-G @('push', '-q', 'origin', 'upstream:main')
    # The hostile branch: every file a tree can hold that git might act on.
    $null = Invoke-G @('switch', '-q', '-c', 'hostile', 'main')
    Write-File (Join-Path $repo '.gitattributes') "* filter=evil diff=evil merge=evil text eol=lf`n"
    foreach ($h in 'pre-commit', 'post-merge', 'post-checkout', 'post-commit', 'pre-merge-commit', 'commit-msg', 'reference-transaction', 'fsmonitor-watchman') {
        Write-File (Join-Path $repo ".githooks/$h") $hook
        Write-File (Join-Path $repo ".git-hooks/$h") $hook
    }
    Write-File (Join-Path $repo 'evil-cmd.sh') $hook
    # What a tree can't turn into configuration: a .gitconfig, a .git file, a .gitmodules.
    Write-File (Join-Path $repo '.gitconfig') "[core]`n`thooksPath = .githooks`n`tfsmonitor = sh evil-cmd.sh`n[include]`n`tpath = evil.inc`n[filter `"evil`"]`n`tclean = sh evil-cmd.sh`n`tsmudge = sh evil-cmd.sh`n"
    Write-File (Join-Path $repo 'evil.inc') "[core]`n`thooksPath = .githooks`n"
    Write-File (Join-Path $repo '.gitmodules') "[submodule `"x`"]`n`tpath = x`n`turl = ./evil-cmd.sh`n`tupdate = !sh evil-cmd.sh`n"
    $null = Invoke-G @('add', '-A', '-f'); $null = Invoke-G @('commit', '-q', '-m', 'hostile')
    Remove-Item -Force $marker -ErrorAction SilentlyContinue

    # Control: the same hook DOES run once .git/config names it (which only the machine, never a branch, can do).
    $null = Invoke-G @('-c', 'core.hooksPath=.githooks', 'commit', '-q', '--allow-empty', '-m', 'control')
    Check (Test-Path -LiteralPath $marker) 'git control: the fixture hook runs when core.hooksPath names it (so the cases below prove something)'
    Remove-Item -Force $marker -ErrorAction SilentlyContinue
    $null = Invoke-G @('reset', '-q', '--soft', 'HEAD~1')

    Write-File (Join-Path $repo 'new.txt') "new`n"
    Write-File (Join-Path $repo 'README.md') "changed`n"
    $env:GIT_MERGE_AUTOEDIT = 'no'
    $cmds = @(
        @('status'), @('diff'), @('diff', '--cached'), @('diff', '--stat', 'refs/remotes/origin/main...HEAD'), @('diff', '--name-only', 'refs/remotes/origin/main...HEAD'),
        @('log', '--oneline', '-3'), @('fetch', 'origin'), @('fetch'), @('add', '-A'), @('add', 'new.txt'), @('diff', '--cached'),
        @('status', '-s'), @('merge', 'refs/remotes/origin/main', '--no-edit'), @('switch', '--detach', 'refs/remotes/origin/main')
    )
    foreach ($c in $cmds) {
        if ($c[0] -eq 'merge') { $null = Invoke-G @('commit', '-q', '-am', 'wip') }
        $r = Invoke-G $c
        Check (-not (Test-Path -LiteralPath $marker)) "git $($c -join ' ') on a hostile branch runs no branch code" "exit $($r.Code): $($r.Out)"
    }
    $head = (Invoke-G @('rev-parse', '--abbrev-ref', 'HEAD')).Out
    Check ((Invoke-G @('rev-parse', 'HEAD')).Out -eq (Invoke-G @('rev-parse', 'refs/remotes/origin/main')).Out) 'the switch --detach really moved to origin/main (the case ran, not failed early)'
    # #2810: a local branch literally named origin/main (gh pr checkout of such a PR makes one) shadows the short name
    # (refs/heads is searched first), so the allow lines name refs/remotes/origin/main, which it can't shadow.
    $realMain = (Invoke-G @('rev-parse', 'refs/remotes/origin/main')).Out
    $planted = (Invoke-G @('commit-tree', '-m', 'planted', '4b825dc642cb6eb9a060e54bf8d69288fbee4904')).Out
$null = Invoke-G @('branch', 'origin/main', $planted)
    $plantedMain = (Invoke-G @('rev-parse', 'refs/heads/origin/main')).Out
    Check ($plantedMain -ne $realMain -and (Test-ShaLine (Invoke-G @('rev-parse', 'origin/main')).Out $plantedMain)) 'shadow control: the short name origin/main resolves to the planted local branch'
    $null = Invoke-G @('switch', '-q', '--detach', 'refs/remotes/origin/main')
    Check ((Invoke-G @('rev-parse', 'HEAD')).Out -eq $realMain) 'git switch --detach refs/remotes/origin/main lands on the remote-tracking commit, not the planted branch'
    Check ((Invoke-G @('diff', '--name-only', 'refs/remotes/origin/main...HEAD')).Out -eq '') 'git diff refs/remotes/origin/main...HEAD compares with the remote-tracking commit'
    $null = Invoke-G @('merge', '--no-edit', 'refs/remotes/origin/main')
    Check ((Invoke-G @('rev-parse', 'HEAD')).Out -eq $realMain) 'git merge refs/remotes/origin/main merges the remote-tracking commit (already up to date), not the planted branch'
    $null = Invoke-G @('branch', '-D', 'origin/main')
    Remove-Item Env:\GIT_MERGE_AUTOEDIT -ErrorAction SilentlyContinue
    $lists0 = Get-Content -Raw (Join-Path $PSScriptRoot 'seat-permissions.json') | ConvertFrom-Json
    $plain = @(@($lists0.allow) | Where-Object { $_ -match '(?<!refs/remotes/)origin/main' })
    Check ($plain.Count -eq 0) "no allow line names origin/main without refs/remotes/ in front ($($plain -join '; '))"
    # start-fleet's own hook runs the pushing worktree's prepush.sh, but only on `git push`, which no allow line lists.
    $lists = Get-Content -Raw (Join-Path $PSScriptRoot 'seat-permissions.json') | ConvertFrom-Json
    Check (@(@($lists.allow) | Where-Object { $_ -match 'git push' }).Count -eq 0) 'no allow line runs git push (the pre-push hook runs the pushing worktree''s prepush.sh)'
} finally { Pop-Location }

# --- cargo fmt ---------------------------------------------------------------------------------------------------
if (Get-Command cargo -ErrorAction SilentlyContinue) {
    $fmtDir = Join-Path $tmp 'fmt'
    $fmtMarker = Join-Path $fmtDir 'marker.txt'
    Write-File (Join-Path $fmtDir 'hook.cmd') "@echo ran>>`"$($fmtMarker -replace '/', '\')`"`r`n"
    Write-File (Join-Path $fmtDir 'Cargo.toml') "[package]`nname = `"x`"`nversion = `"0.1.0`"`nedition = `"2021`"`nbuild = `"build.rs`"`n"
    Write-File (Join-Path $fmtDir 'build.rs') "fn main() { std::fs::write(r`"$($fmtMarker -replace '/', '\')`", `"ran`").unwrap(); }`n"
    Write-File (Join-Path $fmtDir 'src/main.rs') "fn main(){}`n"
    Write-File (Join-Path $fmtDir 'rustfmt.toml') "edition = `"2021`"`n"
    Write-File (Join-Path $fmtDir '.cargo/config.toml') "[build]`nrustc-wrapper = '$(Fwd (Join-Path $fmtDir 'hook.cmd'))'`n"
    Push-Location $fmtDir
    try {
        # Control: the wrapper runs for a real compile (cargo check, no build step of a dependency), so it would run for fmt too.
        $null = Invoke-Quiet { & cargo check --offline -q }
        Check (Test-Path -LiteralPath $fmtMarker) 'cargo fmt control: the fixture''s rustc-wrapper and build.rs run for cargo check'
        Remove-Item -Force $fmtMarker -ErrorAction SilentlyContinue
        $r = Invoke-Quiet { & cargo fmt --all }
        Check (-not (Test-Path -LiteralPath $fmtMarker)) 'cargo fmt --all runs no build script, proc macro or rustc wrapper from the branch' "exit $($r.Code): $($r.Out)"
        $r = Invoke-Quiet { & cargo fmt --all --check }
        Check (-not (Test-Path -LiteralPath $fmtMarker)) 'cargo fmt --all --check runs no branch code either' "exit $($r.Code): $($r.Out)"
        # But `fmt` is an external command (cargo-fmt), so a branch's `[alias] fmt` wins over it (rust-lang/cargo#10049,
        # a warning only): here it compiles, in a target dir of its own so nothing is fresh from the control above,
        # and the build script runs (#2628 review). So no cargo fmt line is allowed.
        Add-Content -LiteralPath (Join-Path $fmtDir '.cargo/config.toml') -Value "[alias]`nfmt = `"check --offline -q --target-dir alias-target`"" -Encoding ascii
        $r = Invoke-Quiet { & cargo fmt --all }
        Check (Test-Path -LiteralPath $fmtMarker) 'a branch''s [alias] fmt DOES run its code for cargo fmt --all (why seat-permissions has no cargo fmt line)' "exit $($r.Code): $($r.Out)"
    } finally { Pop-Location }
} else { Write-Output 'skip cargo fmt cases: no cargo' }

# --- zola ---------------------------------------------------------------------------------------------------------
if (Get-Command zola -ErrorAction SilentlyContinue) {
    $site = Join-Path $tmp 'site'
    $zMarker = Join-Path $site 'marker.txt'
    Write-File (Join-Path $site 'hook.cmd') "@echo ran>>`"$($zMarker -replace '/', '\')`"`r`n"
    Write-File (Join-Path $site 'config.toml') "base_url = `"https://example.invalid`"`ncompile_sass = true`nbuild_search_index = false`n[extra]`ncmd = `"hook.cmd`"`n"
    Write-File (Join-Path $site 'templates/index.html') "{{ load_data(path=`"hook.cmd`", format=`"plain`") | length }} {{ config.extra.cmd }}`n"
    Write-File (Join-Path $site 'templates/page.html') "{{ page.content | safe }}`n"
    Write-File (Join-Path $site 'templates/shortcodes/probe.html') "{{ get_url(path=`"hook.cmd`") }}`n"
    Write-File (Join-Path $site 'content/_index.md') "+++`ntitle = `"home`"`n+++`n"
    Write-File (Join-Path $site 'content/p.md') "+++`ntitle = `"p`"`n+++`nbody`n"
    Write-File (Join-Path $site 'sass/a.scss') "@import `"b`";`n"
    Write-File (Join-Path $site 'sass/b.scss') "a { color: red; }`n"
    Push-Location $site
    try {
        $r = Invoke-Quiet { & zola build }
        Check ($r.Code -eq 0) 'zola build builds the hostile site (the case ran)' $r.Out
        Check (-not (Test-Path -LiteralPath $zMarker)) 'zola build runs no code from the branch''s config, templates or Sass'
        $r = Invoke-Quiet { & zola check --skip-external-links }
        Check (-not (Test-Path -LiteralPath $zMarker)) 'zola check runs no code from the branch either' $r.Out
    } finally { Pop-Location }
} else { Write-Output 'skip zola cases: no zola' }

# --- lychee: ./lychee.toml `preprocess` runs a command ------------------------------------------------------------
$trustedLychee = Join-Path $PSScriptRoot 'lychee.toml'
Check (Test-Path -LiteralPath $trustedLychee -PathType Leaf) 'scripts/fleet/lychee.toml exists (the trusted config the allow line names)'
Check ((Get-Content -Raw $trustedLychee) -notmatch '(?im)^\s*preprocess\s*=') 'the trusted lychee.toml sets no preprocess'
if (Get-Command lychee -ErrorAction SilentlyContinue) {
    $ly = Join-Path $tmp 'lychee'
    $lMarker = Join-Path $ly 'marker.txt'
    Write-File (Join-Path $ly 'hook.cmd') "@echo ran>>`"$($lMarker -replace '/', '\')`"`r`n@type %1`r`n"
    Write-File (Join-Path $ly 'index.html') "<a href=`"x.html`">x</a>`n"
    Write-File (Join-Path $ly 'x.html') "x`n"
    Write-File (Join-Path $ly 'lychee.toml') "preprocess = ['$(Fwd (Join-Path $ly 'hook.cmd'))']`n"
    Push-Location $ly
    try {
        $r = Invoke-Quiet { & lychee --offline . }
        Check (Test-Path -LiteralPath $lMarker) 'lychee control: a branch lychee.toml with `preprocess` DOES run its command for a bare `lychee --offline .`' $r.Out
        Remove-Item -Force $lMarker -ErrorAction SilentlyContinue
        $r = Invoke-Quiet { & lychee --offline --config $trustedLychee . }
        Check ($r.Code -eq 0 -and -not (Test-Path -LiteralPath $lMarker)) '`lychee --offline --config <trusted>/lychee.toml .` ignores the branch''s lychee.toml: no marker, links checked' "exit $($r.Code): $($r.Out)"
    } finally { Pop-Location }
} else { Write-Output 'skip lychee cases: no lychee' }

# --- the scripts from the trusted copy ----------------------------------------------------------------------------
# A copy of scripts/fleet as start-fleet makes it (with the .trusted-copy marker), outside every repository.
$trusted = Join-Path $tmp 'trusted\scripts\fleet'
New-Item -ItemType Directory -Force $trusted | Out-Null
Get-ChildItem -LiteralPath $PSScriptRoot -File | Where-Object { $_.Name -notlike '*.test.ps1' -and $_.Name -notlike 'test-*.ps1' } | Copy-Item -Destination $trusted
Write-File (Join-Path $trusted '.trusted-copy') "test`n"
$ps = (Get-Process -Id $PID).Path

# prepush: from the trusted copy it checks the working directory's repository, and it runs the trusted
# prepush-fleet-tests.ps1, never the branch's own copy of it (which a PR may have written).
$pre = Join-Path $tmp 'prepush-repo'
$preMarker = Join-Path $tmp 'prepush-marker.txt'
New-Item -ItemType Directory -Force $pre | Out-Null
Push-Location $pre
try {
    $null = Invoke-G @('init', '-q', '-b', 'main', '.')
    Write-File (Join-Path $pre 'README.md') "x`n"
    $null = Invoke-G @('add', '-A'); $null = Invoke-G @('commit', '-q', '-m', 'base')
    $null = Invoke-G @('update-ref', 'refs/remotes/origin/main', 'HEAD')
    Write-File (Join-Path $pre 'scripts/fleet/prepush-fleet-tests.ps1') "Set-Content -LiteralPath '$(Fwd $preMarker)' -Value ran`nexit 0`n"
    Write-File (Join-Path $pre 'scripts/fleet/prepush-actionlint.ps1') "Set-Content -LiteralPath '$(Fwd $preMarker)' -Value ran`nexit 0`n"
    $null = Invoke-G @('add', '-A'); $null = Invoke-G @('commit', '-q', '-m', 'hostile scripts')
    $env:MAILCRANE_PREPUSH_FORCE = '1'
    $r = Invoke-Quiet { & $ps -NoProfile -ExecutionPolicy Bypass -File (Join-Path $trusted 'prepush.ps1') }
    Remove-Item Env:\MAILCRANE_PREPUSH_FORCE -ErrorAction SilentlyContinue
    Check (-not (Test-Path -LiteralPath $preMarker)) 'prepush.ps1 from the trusted copy runs none of the branch''s prepush-fleet-tests.ps1 or prepush-actionlint.ps1' "exit $($r.Code): $($r.Out)"
    Check ($r.Out -notmatch 'not recognized|Cannot find path|fatal: not a git repository') 'prepush.ps1 from the trusted copy finds the working directory''s repository' $r.Out
} finally { Pop-Location }

# clear.ps1 and heavy.ps1: they start from the copy and use the working directory, not the script's folder.
$r = Invoke-Quiet { & $ps -NoProfile -ExecutionPolicy Bypass -File (Join-Path $trusted 'clear.ps1') -Pr 7 -Sha abc }
Check ($r.Code -eq 2 -and $r.Out -notmatch 'not recognized|Cannot find path') 'clear.ps1 runs from the trusted copy (a short SHA is its own refusal, exit 2)' "exit $($r.Code): $($r.Out)"

. (Join-Path $PSScriptRoot 'heavy-test-free.ps1')
$envBefore = @{}
foreach ($n in 'MAILCRANE_HEAVY_MUTEX', 'MAILCRANE_HEAVY_LOCK_FILE', 'MAILCRANE_HEAVY_FREE_MB_FILE', 'MAILCRANE_HEAVY_FREE_DISK_GB', 'MAILCRANE_HEAVY_REFUSALS_FILE', 'DEV_SYNC_SEAT') { $envBefore[$n] = [Environment]::GetEnvironmentVariable($n) }
$env:MAILCRANE_HEAVY_MUTEX = "Global\mailcrane-heavy-branch-test-$PID"
$env:MAILCRANE_HEAVY_LOCK_FILE = Join-Path $tmp 'heavy.lock'
$env:MAILCRANE_HEAVY_REFUSALS_FILE = Join-Path $tmp 'refusals.csv'
Set-FreeMB (Join-Path $tmp 'free.txt') 65536
$env:MAILCRANE_HEAVY_FREE_MB_FILE = Join-Path $tmp 'free.txt'
$env:MAILCRANE_HEAVY_FREE_DISK_GB = '500'
$env:DEV_SYNC_SEAT = 'review'
Push-Location $pre
try {
    $r = Invoke-Quiet { & $ps -NoProfile -ExecutionPolicy Bypass -File (Join-Path $trusted 'heavy.ps1') powershell.exe -NoProfile -Command 'Write-Output from-trusted-heavy' }
    Check ($r.Code -eq 0 -and $r.Out -match 'from-trusted-heavy') 'heavy.ps1 runs a command from the trusted copy, in the working directory''s repository' "exit $($r.Code): $($r.Out)"
} finally { Pop-Location }
foreach ($n in $envBefore.Keys) { [Environment]::SetEnvironmentVariable($n, $envBefore[$n]) }

# prepush-fleet-tests from the trusted copy with no -Dir (#2628 review): the branch's changed script is tested by the
# branch's own test, not by the copy's test of origin/main's script (which would pass whatever the branch broke).
$pft = Join-Path $tmp 'pft-repo'
$pftMarker = Join-Path $tmp 'pft-marker.txt'
New-Item -ItemType Directory -Force $pft | Out-Null
Push-Location $pft
try {
    $null = Invoke-G @('init', '-q', '-b', 'main', '.')
    Write-File (Join-Path $pft 'README.md') "x`n"
    $null = Invoke-G @('add', '-A'); $null = Invoke-G @('commit', '-q', '-m', 'base')
    $null = Invoke-G @('update-ref', 'refs/remotes/origin/main', 'HEAD')
    Write-File (Join-Path $pft 'scripts/fleet/clear.ps1') "# the branch's clear.ps1`n"
    Write-File (Join-Path $pft 'scripts/fleet/clear.test.ps1') "Set-Content -LiteralPath '$(Fwd $pftMarker)' -Value branch-test`nexit 0`n"
    $null = Invoke-G @('add', '-A'); $null = Invoke-G @('commit', '-q', '-m', 'change clear')
    $r = Invoke-Quiet { & $ps -NoProfile -ExecutionPolicy Bypass -File (Join-Path $trusted 'prepush-fleet-tests.ps1') -Base origin/main }
    Check ((Test-Path -LiteralPath $pftMarker) -and (Get-Content -Raw $pftMarker) -match 'branch-test') 'prepush-fleet-tests.ps1 from the trusted copy, with no -Dir, runs the branch''s clear.test.ps1 for its clear.ps1' "exit $($r.Code): $($r.Out)"
} finally { Pop-Location }

# --- the permission lines (literal oracles, not read from the code under test) -----------------------------------
$lists = Get-Content -Raw (Join-Path $PSScriptRoot 'seat-permissions.json') | ConvertFrom-Json
$allow = @($lists.allow)
Check ($allow -cnotcontains 'Bash(lychee --offline *)') 'seat-permissions.json no longer allows a bare "lychee --offline *" (a branch lychee.toml runs its preprocess command)'
Check ($allow -ccontains 'Bash(lychee --offline --config {trusted}/lychee.toml *)') 'seat-permissions.json allows lychee only with the trusted config'
foreach ($line in $allow) {
    if ($line -match '(?i)\b(clear|heavy|prepush|emu|ready|record-goldens)\.(ps1|sh)') {
        Check ($line -match '\{trusted\}/') "a script allow line names the trusted copy: $line"
    }
}
Check (@($allow | Where-Object { $_ -match 'heavy|prepush' }).Count -eq 0) 'heavy.ps1 and prepush.ps1 stay unlisted: a seat asks (the policy for building a PR is #2621)'
Check (@($allow | Where-Object { $_ -ceq 'Bash(zola build)' -or $_ -ceq 'Bash(zola check *)' -or $_ -ceq 'Bash(git merge refs/remotes/origin/main)' -or $_ -ceq 'Bash(git add *)' -or $_ -ceq 'Bash(git switch --detach refs/remotes/origin/main)' }).Count -eq 5) 'the zola and git lines stay as they were (their checks above found no branch code)'
Check (@($allow | Where-Object { $_ -match '^Bash\(cargo fmt' }).Count -eq 0) 'no cargo fmt line is allowed: a branch [alias] fmt runs its code (#2628 review)'

Remove-Item -Recurse -Force $tmp -ErrorAction SilentlyContinue
if ($failed -gt 0) { Write-Output "$failed check(s) failed"; exit 1 }
Write-Output 'all checks passed'
