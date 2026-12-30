<#
.SYNOPSIS
Tests that the review and QA seats can't build or test a branch they didn't write without a prompt (#2621).

.DESCRIPTION
Review and QA judge a branch from CI's results: a local cargo, Gradle or heavy.ps1 run would execute the branch's
build.rs, proc macros, .cargo/config.toml, Gradle scripts and tests with the seat's permissions. Two layers make
those commands ask on those seats only, and this test checks each one separately:
  1. the permission data: seat-permissions.json's "seats.review.ask" and "seats.qa.ask", merged by start-fleet's
     Add-SeatPermissions into the seat's settings (Bash rules and their PowerShell twins);
  2. heavy-guard.ps1's PreToolUse "ask" decision, the backstop for what a glob misses (`bash -c "cargo test"`,
     `env X=1 cargo test`, `timeout 600 cargo test`).
Dev seats and the lead are unchanged. The expected decisions are literals here, the command matrix of #2621's spec,
never read from the files under test.

Rule matching (Get-RuleDecision below) follows code.claude.com/docs/en/permissions: rules are checked deny, then
ask, then allow, the first match decides; `*` stands for any text and a trailing ` *` also matches the bare
command; a deny or ask rule applies when any subcommand matches (the command split at ;, &&, ||, | and newlines
outside quotes), an allow rule only when the whole command does. An explicit ask rule prompts in every permission
mode, auto included (code.claude.com/docs/en/permission-modes), as does a hook's "ask" (code.claude.com/docs/en/hooks).

Nothing here runs cargo or Gradle (memory): a hostile-branch fixture (a build.rs and a gradlew that write a marker)
is the hook's working folder, and the test checks at the end that nothing wrote the marker.

.EXAMPLE
scripts/fleet/review-qa-build-asks.test.ps1
Prints one line per failed check and a summary; exits 1 when any failed.
#>
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'git-clean-env.ps1')
$null = Clear-GitEnv
$failed = 0
$passed = 0
function Check([bool] $Ok, [string] $What) {
    if ($Ok) { $script:passed++; return }
    Write-Output "FAIL $What"
    $script:failed++
}

$env:START_FLEET_LIB = '1'
. (Join-Path $PSScriptRoot 'start-fleet.ps1')
Remove-Item Env:START_FLEET_LIB
$env:MAILCRANE_HEAVY_GUARD_LIB = '1'
. (Join-Path $PSScriptRoot 'heavy-guard.ps1')
Remove-Item Env:MAILCRANE_HEAVY_GUARD_LIB

$listFile = Join-Path $PSScriptRoot 'seat-permissions.json'
$trusted = 'C:/Users/Seat/AppData/Local/mailcrane/fleet-trusted/scripts/fleet'
$tmp = Join-Path ([IO.Path]::GetTempPath()) "review-qa-build-asks-$PID"
New-Item -ItemType Directory -Force $tmp | Out-Null
$utf8 = New-Object Text.UTF8Encoding $false

# --- The rule matcher (the oracle's helper; see .DESCRIPTION for its source) --------------------------------------
# Each rule is compiled once (the fleet job's shards have little time to spare, #2305).
$script:RuleCache = @{}
function Get-CompiledRule([string] $Rule) {
    $hit = $script:RuleCache[$Rule]
    if ($null -ne $hit) { return $hit }
    $hit = [pscustomobject]@{ Tool = $null; Re = $null; Bare = $null }
    if ($Rule -match '^([A-Za-z]+)\((.*)\)$') {
        $pattern = $Matches[2]
        $hit.Tool = $Matches[1]
        $hit.Re = [regex]::new('^' + (($pattern -split '\*', -1 | ForEach-Object { [regex]::Escape($_) }) -join '.*') + '$')
        # A trailing " *" also matches the bare command (`Bash(ls *)` matches `ls`).
        if ($pattern.EndsWith(' *')) { $hit.Bare = $pattern.Substring(0, $pattern.Length - 2) }
    }
    $script:RuleCache[$Rule] = $hit
    return $hit
}
function Test-RuleMatch([string] $Rule, [string] $Tool, [string] $Command) {
    $r = Get-CompiledRule $Rule
    if ($null -eq $r.Re -or $r.Tool -cne $Tool) { return $false }
    return ($r.Re.IsMatch($Command) -or ($null -ne $r.Bare -and $Command -ceq $r.Bare))
}
# A deny/ask/allow list for one tool, as one regex (and the bare commands a trailing " *" allows), built once per
# settings object.
function Get-KindMatcher($Settings, [string] $Tool, [string] $Kind) {
    if (-not ($Settings.PSObject.Properties.Name -contains 'MatcherCache')) {
        $Settings | Add-Member -NotePropertyName MatcherCache -NotePropertyValue @{}
    }
    $key = "$Tool/$Kind"
    $m = $Settings.MatcherCache[$key]
    if ($null -ne $m) { return $m }
    $res = [System.Collections.Generic.List[string]]::new()
    $bare = [System.Collections.Generic.HashSet[string]]::new([StringComparer]::Ordinal)
    foreach ($rule in @($Settings.permissions.$Kind)) {
        $r = Get-CompiledRule $rule
        if ($null -eq $r.Re -or $r.Tool -cne $Tool) { continue }
        $res.Add('(?:' + $r.Re.ToString() + ')')
        if ($null -ne $r.Bare) { [void]$bare.Add($r.Bare) }
    }
    $re = if ($res.Count) { [regex]::new(($res -join '|')) } else { $null }
    $m = [pscustomobject]@{ Re = $re; Bare = $bare }
    $Settings.MatcherCache[$key] = $m
    return $m
}
function Get-RuleDecision($Settings, [string] $Tool, [string] $Command) {
    $subs = @(@(Get-CommandParts $Command) | ForEach-Object { $_.Trim() } | Where-Object { $_ })
    $all = @($Command) + $subs
    foreach ($kind in 'deny', 'ask') {
        $m = Get-KindMatcher $Settings $Tool $kind
        foreach ($c in $all) { if (($null -ne $m.Re -and $m.Re.IsMatch($c)) -or $m.Bare.Contains($c)) { return $kind } }
    }
    $m = Get-KindMatcher $Settings $Tool 'allow'
    if (($null -ne $m.Re -and $m.Re.IsMatch($Command)) -or $m.Bare.Contains($Command)) { return 'allow' }
    return 'none'
}
function Get-SeatPermissionSettings([string] $Seat, [string] $File = $listFile, [string] $Dir = $trusted) {
    $s = [pscustomobject]@{}
    Add-SeatPermissions $s $File $Seat $Dir 3>$null
    return $s
}

# The matcher itself: a rule known to ask is found, an allowed command is allowed, a denied one denied.
$dev = Get-SeatPermissionSettings 'dev1'
Check ((Get-RuleDecision $dev 'Bash' 'gh workflow run ci.yml') -eq 'ask') 'matcher control: gh workflow run asks (a known ask rule is found)'
Check ((Get-RuleDecision $dev 'PowerShell' 'gh workflow run ci.yml') -eq 'ask') 'matcher control: its PowerShell twin asks too'
Check ((Get-RuleDecision $dev 'Bash' 'gh pr view 1') -eq 'allow') 'matcher control: gh pr view is allowed'
Check ((Get-RuleDecision $dev 'Bash' 'git push --force origin x') -eq 'deny') 'matcher control: a force push is denied'
Check ((Get-RuleDecision $dev 'Bash' 'cd x && gh workflow run ci.yml') -eq 'ask') 'matcher control: an ask rule applies to a subcommand'

# --- The matrix (#2621's spec, literal) ---------------------------------------------------------------------------
# Glob: the layer-1 decision for review and qa ('ask'; 'none' where only the hook can see it; 'allow' for one case
# an existing allow rule matches, where the hook's ask is what prompts).
# Hook: heavy-guard's decision for review and qa: 'refuse' (exit 2, an earlier rule: #602 bare heavy commands, #2611
# the branch's own heavy.ps1) or 'ask'. Every cargo call asks: a branch's .cargo/config.toml alias or rust-toolchain.toml
# `path` runs its code whatever the subcommand.
$matrix = @(
    @{ Cmd = 'cargo build'; Glob = 'ask'; Hook = 'refuse' },
    @{ Cmd = 'cargo test -p x'; Glob = 'ask'; Hook = 'refuse' },
    @{ Cmd = 'cargo check'; Glob = 'ask'; Hook = 'ask' },
    @{ Cmd = 'cargo clippy'; Glob = 'ask'; Hook = 'refuse' },
    @{ Cmd = 'cargo xtask ci'; Glob = 'ask'; Hook = 'refuse' },
    @{ Cmd = 'cargo +nightly test'; Glob = 'ask'; Hook = 'ask' },
    @{ Cmd = 'cargo run'; Glob = 'ask'; Hook = 'ask' },
    @{ Cmd = 'cargo doc --no-deps'; Glob = 'ask'; Hook = 'ask' },
    @{ Cmd = 'cargo t'; Glob = 'ask'; Hook = 'ask' },
    @{ Cmd = 'cargo fmt'; Glob = 'ask'; Hook = 'ask' },
    @{ Cmd = './gradlew assembleDebug'; Glob = 'ask'; Hook = 'refuse' },
    @{ Cmd = 'gradlew.bat test'; Glob = 'ask'; Hook = 'refuse' },
    @{ Cmd = 'C:/x/gradlew --stop'; Glob = 'ask'; Hook = 'refuse' },
    @{ Cmd = 'gradle build'; Glob = 'ask'; Hook = 'ask' },
    @{ Cmd = 'scripts/fleet/heavy.ps1 cargo test'; Glob = 'ask'; Hook = 'refuse' },
    @{ Cmd = "$trusted/heavy.ps1 cargo test"; Glob = 'ask'; Hook = 'ask' },
    @{ Cmd = "powershell -NoProfile -File $trusted/heavy.ps1 ./gradlew test"; Glob = 'ask'; Hook = 'ask' },
    @{ Cmd = "pwsh -NoProfile -File $trusted/heavy.ps1 cargo test"; Glob = 'ask'; Hook = 'ask' },
    @{ Cmd = "$trusted/heavy.sh cargo test"; Glob = 'ask'; Hook = 'ask' },
    @{ Cmd = "cd core; $trusted/heavy.ps1 cargo clippy"; Glob = 'ask'; Hook = 'ask' },
    @{ Cmd = 'bash -c "cargo test"'; Glob = 'none'; Hook = 'ask' },
    @{ Cmd = "sh -c 'cargo check'"; Glob = 'none'; Hook = 'ask' },
    @{ Cmd = 'cmd /c gradle build'; Glob = 'none'; Hook = 'ask' },
    @{ Cmd = 'powershell -NoProfile -Command "cd android; gradle test"'; Glob = 'none'; Hook = 'ask' },
    @{ Cmd = 'echo "cargo check" | sh'; Glob = 'none'; Hook = 'ask' },
    @{ Cmd = 'cd android && ./gradlew test'; Glob = 'ask'; Hook = 'refuse' },
    @{ Cmd = 'cd core && cargo check'; Glob = 'ask'; Hook = 'ask' },
    @{ Cmd = 'env CARGO_BUILD_JOBS=4 cargo test'; Glob = 'none'; Hook = 'refuse' },
    @{ Cmd = 'env CARGO_BUILD_JOBS=4 cargo check'; Glob = 'none'; Hook = 'ask' },
    @{ Cmd = 'timeout 600 cargo test'; Glob = 'none'; Hook = 'refuse' },
    @{ Cmd = 'timeout 600 cargo run'; Glob = 'none'; Hook = 'ask' },
    @{ Cmd = 'cargo xtask dev-mail'; Glob = 'ask'; Hook = 'ask' },
    # Self-review round 1: a flag's value can't hide the command, and no cargo subcommand is safe.
    @{ Cmd = 'powershell -NoProfile -ExecutionPolicy Bypass -Command "cargo test"'; Glob = 'none'; Hook = 'ask' },
    @{ Cmd = 'nice -n 10 cargo build'; Glob = 'none'; Hook = 'ask' },
    @{ Cmd = 'sudo -u x cargo test'; Glob = 'none'; Hook = 'ask' },
    @{ Cmd = 'timeout -s KILL 600 cargo run'; Glob = 'none'; Hook = 'ask' },
    @{ Cmd = 'env -u X cargo check'; Glob = 'none'; Hook = 'ask' },
    @{ Cmd = 'env RUST_LOG=1 cargo lint'; Glob = 'none'; Hook = 'ask' },
    @{ Cmd = 'bash -c "cargo nextest run"'; Glob = 'none'; Hook = 'ask' },
    @{ Cmd = 'bash -c "cd core && cargo --manifest-path x/Cargo.toml check"'; Glob = 'none'; Hook = 'ask' },
    # Review of 4982804 (#2712): the hook fails closed on any build-tool or branch-script piece, whatever wraps it.
    @{ Cmd = '{ cargo test; }'; Glob = 'none'; Hook = 'ask' },
    @{ Cmd = '& { cargo test }'; Glob = 'none'; Hook = 'ask' },
    @{ Cmd = 'if true; then cargo test; fi'; Glob = 'none'; Hook = 'ask' },
    @{ Cmd = 'for x in 1; do cargo check; done'; Glob = 'none'; Hook = 'ask' },
    @{ Cmd = '! cargo check'; Glob = 'none'; Hook = 'ask' },
    @{ Cmd = 'echo $(cargo check)'; Glob = 'none'; Hook = 'ask' },
    # Bash(git log *) allows this one; the hook's ask still prompts (a hook's "ask" overrides an allow rule).
    @{ Cmd = 'git log `cargo check`'; Glob = 'allow'; Hook = 'ask' },
    @{ Cmd = 'git commit -m "$(cargo test)"'; Glob = 'none'; Hook = 'ask' },
    @{ Cmd = 'git rebase -x "cargo test" origin/main'; Glob = 'none'; Hook = 'ask' },
    @{ Cmd = 'git bisect run cargo test'; Glob = 'none'; Hook = 'ask' },
    @{ Cmd = 'sh scripts/fleet/prepush.sh'; Glob = 'none'; Hook = 'ask' },
    @{ Cmd = 'scripts/fleet/wake-gate.ps1 -Seat review'; Glob = 'none'; Hook = 'ask' },
    @{ Cmd = 'powershell -NoProfile -File scripts/fleet/findings.ps1 -Pr 1'; Glob = 'none'; Hook = 'ask' },
    @{ Cmd = 'bash ./build.sh'; Glob = 'none'; Hook = 'ask' },
    @{ Cmd = 'cat x.sh | sh -s'; Glob = 'none'; Hook = 'ask' },
    @{ Cmd = 'Get-Content x.txt | iex'; Glob = 'none'; Hook = 'ask' },
    @{ Cmd = 'rustup run stable cargo test'; Glob = 'none'; Hook = 'ask' },
    @{ Cmd = 'watch cargo check'; Glob = 'none'; Hook = 'ask' },
    @{ Cmd = 'stdbuf -oL cargo test'; Glob = 'none'; Hook = 'ask' },
    @{ Cmd = 'find . -name Cargo.toml -exec cargo check \;'; Glob = 'none'; Hook = 'ask' },
    @{ Cmd = 'Invoke-Command { cargo test }'; Glob = 'none'; Hook = 'ask' },
    @{ Cmd = 'make'; Glob = 'none'; Hook = 'ask' },
    @{ Cmd = 'foreach ($c in 1) { cargo test }'; Glob = 'none'; Hook = 'ask' },
    @{ Cmd = '1 | % { cargo test }'; Glob = 'none'; Hook = 'ask' },
    @{ Cmd = 'Start-Job { cargo test }'; Glob = 'none'; Hook = 'ask' },
    @{ Cmd = '(cargo test)'; Glob = 'none'; Hook = 'ask' },
    @{ Cmd = '& "C:/Program Files/Rust/cargo.exe" test'; Glob = 'none'; Hook = 'ask' },
    @{ Cmd = 'cargo-clippy'; Glob = 'none'; Hook = 'ask' },
    @{ Cmd = 'echo cargo test'; Glob = 'none'; Hook = 'ask' }
)
# Controls: commands review and QA run today with no prompt, which must stay that way.
$controls = @(
    @{ Cmd = 'gh pr view 1'; Glob = 'allow' },
    @{ Cmd = 'git diff refs/remotes/origin/main...HEAD'; Glob = 'allow' },
    @{ Cmd = "$trusted/emu.ps1 install -Apk x.apk"; Glob = 'allow' },
    @{ Cmd = "powershell -NoProfile -File $trusted/emu.ps1 install -Apk x.apk"; Glob = 'allow' },
    @{ Cmd = 'gh run download 1 -n android-debug-apk'; Glob = 'allow' },
    @{ Cmd = 'adb devices'; Glob = 'allow' },
    @{ Cmd = 'gh pr comment 1 --body "cargo test passes on CI"'; Glob = 'allow' },
    @{ Cmd = "$trusted/lead-report.ps1 -Pr 1"; Glob = 'none' },
    @{ Cmd = 'git commit -m "fix: cargo test and ./gradlew test pass"'; Glob = 'ask' },
    @{ Cmd = 'cat scripts/fleet/heavy.ps1'; Glob = 'none' },
    @{ Cmd = "$trusted/emu.ps1 dev-mail start"; Glob = 'allow' },
    # The spec's leading-wildcard globs also match a path: reading core/xtask asks (the hook doesn't).
    @{ Cmd = 'git diff refs/remotes/origin/main...HEAD -- core/xtask/src/apk.rs'; Glob = 'ask' }
)

# --- Layer 1: the generated settings ------------------------------------------------------------------------------
foreach ($seat in 'review', 'qa') {
    $s = Get-SeatPermissionSettings $seat
    foreach ($case in $matrix) {
        foreach ($tool in 'Bash', 'PowerShell') {
            $got = Get-RuleDecision $s $tool $case.Cmd
            Check ($got -eq $case.Glob) "settings: $seat $tool '$($case.Cmd)' is '$($case.Glob)' (got '$got')"
        }
        # No allow rule matches a matrix command: removing the ask must never leave a no-prompt line behind.
        $allowed = @(@($s.permissions.allow) | Where-Object { Test-RuleMatch $_ 'Bash' $case.Cmd })
        if ($case.Glob -eq 'allow') { continue }
        Check ($allowed.Count -eq 0) "settings: no $seat allow rule matches '$($case.Cmd)' (got $($allowed -join ', '))"
    }
    foreach ($case in $controls) {
        # A git commit's message naming ./gradlew does hit Bash(*gradlew*): the glob can't see quotes, so the hook
        # is the layer that tells text from a command. Review and QA don't commit; a gh body goes in --body-file.
        $got = Get-RuleDecision $s 'Bash' $case.Cmd
        Check ($got -eq $case.Glob) "settings control: $seat '$($case.Cmd)' is '$($case.Glob)' (got '$got')"
    }
}
# QA keeps its adb exceptions (#1274) next to its new ask list.
$qa = Get-SeatPermissionSettings 'qa'
Check ((Get-RuleDecision $qa 'Bash' 'adb install -r x.apk') -eq 'none') 'settings: qa still has no deny on adb install (denyExcept kept)'
Check ((Get-RuleDecision (Get-SeatPermissionSettings 'review') 'Bash' 'adb install -r x.apk') -eq 'deny') 'settings: review still denies adb install'

# Every other seat: byte for byte what a list without review's and qa's entries gives, and no matrix command asks.
$copy = Get-Content -Raw -Encoding UTF8 $listFile | ConvertFrom-Json
$copy.seats.PSObject.Properties.Remove('review')
$copy.seats.qa.PSObject.Properties.Remove('ask')
$copy.seats.qa.PSObject.Properties.Remove('allow')
$beforeFile = Join-Path $tmp 'before.json'
[IO.File]::WriteAllText($beforeFile, ($copy | ConvertTo-Json -Depth 8), $utf8)
foreach ($seat in @($roles.Keys | Where-Object { $_ -notin 'review', 'qa' } | Sort-Object)) {
    $now = Get-SeatPermissionSettings $seat | ConvertTo-Json -Depth 8
    $then = Get-SeatPermissionSettings $seat $beforeFile | ConvertTo-Json -Depth 8
    Check ($now -ceq $then) "settings: $seat's settings are byte for byte as before #2621"
}
# Identical settings give identical decisions, so the matrix runs once, for a dev seat.
$s = Get-SeatPermissionSettings 'dev1'
foreach ($case in $matrix) {
    Check ((Get-RuleDecision $s 'Bash' $case.Cmd) -ne 'ask') "settings: dev1 is not asked for '$($case.Cmd)'"
}
Check ((Get-SeatPermissionSettings '' | ConvertTo-Json -Depth 8) -ceq (Get-SeatPermissionSettings '' $beforeFile | ConvertTo-Json -Depth 8)) 'settings: no seat name gives the shared list only'
# QA's whole settings differ from before only by the ask list and the trusted-copy allow lines added after the old ones.
$qaThen = Get-SeatPermissionSettings 'qa' $beforeFile
$qaOld = @($qa.permissions.allow | Select-Object -First @($qaThen.permissions.allow).Count)
Check ((@($qaOld) -join '|') -ceq (@($qaThen.permissions.allow) -join '|')) "settings: qa's old allow lines are unchanged and come first"
$qaNew = @($qa.permissions.allow | Select-Object -Skip @($qaThen.permissions.allow).Count)
Check ($qaNew.Count -gt 0 -and @($qaNew | Where-Object { $_ -notmatch ([regex]::Escape($trusted) + '/(qa/)?[a-z-]+\.ps1( \*)?\)$') }).Count -eq 0) "settings: every allow line qa gained names one script under the trusted copy"

# --- The fleet scripts the review and QA role files run (#2711, #2714): allowed from the trusted copy, with the
# arguments the role files give, in both tools and both forms, and the hook lets them through. Only from the trusted
# copy: the checkout's own scripts/fleet copy is the branch under review, and it still asks.
$roleScripts = @{
    review = @('wake-gate.ps1 -Seat review -Woken', 'findings.ps1 -Pr 1 -Sha abc -Count 1 -Blocking 0',
        'review-comment-prefix.ps1 -Pr 1 -Since 2026-01-01T00:00:00Z', 'merge-check.ps1 -Pr 1 -ReviewedHead abc')
    qa = @('wake-gate.ps1 -Seat qa', 'merge-check.ps1 -Pr 1 -ReviewedHead abc', 'qa-pass.ps1 -Pr 1 -Sha abc -Level verified',
        'qa-shots.ps1 -Pr 1 -Sha abc', 'qa/device.ps1', 'qa/foreground.ps1 -Serial 127.0.0.1:5557', 'qa/phone-sync.ps1 -Pr 1', 'qa/account-signout.ps1 -Account test2', 'qa/account-signout.ps1 -Account test2 -Restore',
        'qa/modes.ps1 -Shot inbox -Pr 1 -Sha abc', 'qa/install-pr.ps1 -Pr 1', 'qa/push-files.ps1 -Count 60', 'qa/dev-mail-thread.ps1 -Account test@example.org -Count 600 -Subject Long -Unseen 5', 'qa/dev-mail-folder.ps1 -Name "   "', 'qa/dev-mail-move.ps1 -Subject x -From INBOX -To Archive', 'qa/slow-image.ps1 -Account test@example.org -Seconds 60', 'qa/device-state.ps1 -Idle Force', 'qa/device-state.ps1 -Dump Services', 'qa/pgp-fixture.ps1 -Only key', 'qa/pgp-fixture.ps1 -Clear', 'qa/logcat.ps1 -Minutes 30', 'qa/logcat.ps1 -ThreadDump', 'qa/teardown.ps1 -Gradle',
        'qa/lock.ps1 -Set', 'qa/lock.ps1 -Clear', 'qa/language.ps1 -Set ar-EG', 'qa/language.ps1 -Restore', 'qa/share.ps1 -Text hello -Twice', 'qa/clear-data.ps1', 'qa/clear-data.ps1 -Serial 127.0.0.1:5557', 'qa/fill-storage.ps1 -LeaveMB 1', 'qa/fill-storage.ps1 -Undo', 'qa/share.ps1 -File /sdcard/Download/qa-share/qa-share-001.txt /sdcard/Download/qa-share/qa-share-002.txt', 'qa/dev-mail-thread.ps1 -Account test@example.org -Count 2 -Subject rtl -Body hello', 'dev-mail-folder.ps1 -Name Zeta', "dev-mail-folder.ps1 -Name '&AwEDAQ-' -User test2@example.org", 'dev-mail-folder.ps1 -CodePoints 0301,0301',
        'qa/mailto.ps1 -Length 65537', 'qa/mailto.ps1 -Recipients 101 -Subject Many', 'qa/navmode.ps1 -Mode threebutton', 'qa/navmode.ps1 -Mode restore', 'qa/share.ps1 -TextLength 50001', 'qa/deliver.ps1 -Pr 1 -Path tests/fixtures/invites -Folder INBOX')
}
foreach ($seat in 'review', 'qa') {
    $s = Get-SeatPermissionSettings $seat
    foreach ($line in $roleScripts[$seat]) {
        $script = ($line -split ' ')[0]
        Check (Test-Path -LiteralPath (Join-Path $PSScriptRoot $script)) "role script: $script exists in scripts/fleet"
        foreach ($cmd in @("$trusted/$line", "$trusted/$script", "powershell -NoProfile -File $trusted/$line",
                "pwsh -NoProfile -File $trusted/$line", "powershell.exe -NoProfile -File $trusted/$line")) {
            foreach ($tool in 'Bash', 'PowerShell') {
                $got = Get-RuleDecision $s $tool $cmd
                Check ($got -eq 'allow') "role script: $seat $tool '$cmd' is allowed (got '$got')"
            }
            $env:MAILCRANE_FLEET_TRUSTED = $trusted
            Check (-not (Test-BranchBuildCommand $cmd $seat)) "role script: the hook lets $seat run '$cmd'"
            Check (-not (Test-BranchBuildCommand $cmd "mailbot.$seat")) "role script: the hook lets mailbot.$seat run '$cmd'"
        }
        # The branch's own copy isn't allowed, and the hook asks for it.
        $env:MAILCRANE_FLEET_TRUSTED = $trusted
        Check ((Get-RuleDecision $s 'Bash' "scripts/fleet/$line") -ne 'allow') "role script: $seat's checkout copy scripts/fleet/$script isn't allowed"
        Check (Test-BranchBuildCommand "scripts/fleet/$line" $seat) "role script: the hook asks for $seat's checkout copy scripts/fleet/$script"
        Check (Test-BranchBuildCommand "powershell -NoProfile -File scripts/fleet/$line" $seat) "role script: the hook asks for powershell -File on $seat's checkout copy"
        # An allow line ends at the script: a second command after it still gets its own decision.
        Check ((Get-RuleDecision $s 'Bash' "$trusted/$line; cargo test") -eq 'ask') "role script: '$script; cargo test' still asks on $seat"
    }
}
# Each seat gets only its own scripts: review isn't given QA's device helpers.
$r = Get-SeatPermissionSettings 'review'
Check ((Get-RuleDecision $r 'Bash' "$trusted/qa/install-pr.ps1 -Pr 1") -ne 'allow') 'role script: review is not allowed qa/install-pr.ps1'
Check ((Get-RuleDecision (Get-SeatPermissionSettings 'dev1') 'Bash' "$trusted/qa-pass.ps1 -Pr 1 -Sha abc") -ne 'allow') 'role script: a dev seat gains no allow line'
Check ((@($qa.permissions.deny) -join '|') -ceq (@($qaThen.permissions.deny) -join '|')) "settings: qa's deny list is unchanged"

# The list's shape: a missing "seats", an "ask" that isn't a list of strings, a seat key in another case.
function New-SeatsFile([string] $Name, $Seats) {
    $c = Get-Content -Raw -Encoding UTF8 $listFile | ConvertFrom-Json
    $c.PSObject.Properties.Remove('seats')
    if ($null -ne $Seats) { $c | Add-Member -NotePropertyName seats -NotePropertyValue $Seats }
    $f = Join-Path $tmp $Name
    [IO.File]::WriteAllText($f, ($c | ConvertTo-Json -Depth 8), $utf8)
    return $f
}
$plainJson = Get-SeatPermissionSettings 'review' (New-SeatsFile 'none.json' $null) | ConvertTo-Json -Depth 8
Check ((Get-SeatPermissionSettings 'dev1' (New-SeatsFile 'none2.json' $null) | ConvertTo-Json -Depth 8) -ceq (Get-SeatPermissionSettings 'dev1' $beforeFile | ConvertTo-Json -Depth 8)) 'shape: no "seats" key: dev1 as before'
foreach ($bad in @([pscustomobject]@{ review = [pscustomobject]@{ ask = 42 } }, [pscustomobject]@{ review = [pscustomobject]@{ ask = @(42, '', $null) } },
        [pscustomobject]@{ review = 'x' }, [pscustomobject]@{ Review = [pscustomobject]@{ ask = @('Bash(cargo *)') } })) {
    $f = New-SeatsFile 'bad.json' $bad
    $got = $null
    try { $got = Get-SeatPermissionSettings 'review' $f | ConvertTo-Json -Depth 8 } catch { $got = "threw: $_" }
    Check ($got -ceq $plainJson) "shape: $($bad | ConvertTo-Json -Compress) adds nothing for review and doesn't throw"
}
# A trusted folder with a space: the {trusted} ask lines are dropped, the generic ones still ask.
$spaced = Get-SeatPermissionSettings 'review' $listFile 'C:/Users/A B/fleet-trusted/scripts/fleet'
Check ((Get-RuleDecision $spaced 'Bash' 'C:/Users/A B/fleet-trusted/scripts/fleet/heavy.ps1 cargo test') -eq 'ask') 'settings: with a spaced trusted folder heavy.ps1 still asks (the *heavy.ps1 * rule)'
Check (@(@($spaced.permissions.ask) | Where-Object { $_ -match 'A B' }).Count -eq 0) 'settings: with a spaced trusted folder no ask line names it'

# --- Layer 2: heavy-guard's decision --------------------------------------------------------------------------------
# In-process, for the whole matrix: Test-BranchBuildCommand is what the hook asks on.
# The trusted folder comes from the environment, as in the hook.
$env:MAILCRANE_FLEET_TRUSTED = $trusted
foreach ($seat in 'review', 'qa', 'mailbot.review', 'mailbot.qa') {
    foreach ($case in $matrix) {
        $expect = $case.Hook -ne 'none'
        Check ((Test-BranchBuildCommand $case.Cmd $seat) -eq $expect) "hook: $seat '$($case.Cmd)' is a branch build=$expect"
    }
    foreach ($case in $controls) {
        Check (-not (Test-BranchBuildCommand $case.Cmd $seat)) "hook control: $seat '$($case.Cmd)' isn't asked"
    }
    foreach ($cmd in @("gh pr comment 1 --body 'run $trusted/heavy.ps1 cargo test'", 'git log --grep "cargo test"',
            "grep -n Cancel $trusted/heavy.ps1", "Get-Content $trusted/heavy.ps1", 'cat scripts/fleet/prepush.sh',
            'git diff refs/remotes/origin/main...HEAD -- scripts/fleet/heavy-guard.ps1 core/build.rs', 'gh pr diff 1',
            'gh pr comment 1 --body "ran scripts/fleet/prepush.sh and cargo test"')) {
        Check (-not (Test-BranchBuildCommand $cmd $seat)) "hook control: $seat '$cmd' only names it, isn't asked"
    }
}
# Self-review of 1e5fc42 (#2712): runners, shells, obfuscated names and writes into the trusted copy ask too. Hook only:
# no ask glob names these, and the hook is what prompts.
$selfReviewAsks = @(
    'java -cp android/gradle/wrapper/gradle-wrapper.jar org.gradle.wrapper.GradleWrapperMain test',
    'python -m unittest scripts.ci.test_one', 'python -m pytest', 'git ls-files core | xargs -n1 sh',
    'find . -type f -exec sh {} \;', 'bash android/tools/run', '. ./env-setup', 'git show HEAD:android/tools/run | timeout 600 sh',
    'cat ci/build | env -i bash', "powershell -NoProfile -File $trusted/../../wt/scripts/fleet/prepush.ps1",
    "ca''rgo test", 'c\argo test', '~/.cargo/bin/carg? test', "& ('car'+'go') test", '[scriptblock]::Create((gc ci/x -Raw)).Invoke()',
    'rg --hostname-bin scripts/fleet/evil.sh --hyperlink-format default foo', "gh run download 123 -n apk -D $trusted",
    "git diff --output=$trusted/emu.ps1", "$trusted/emu.ps1;cargo test", 'c=car; ${c}go test', './tool x', 'bin/x.exe',
    # Review on 4459542: a command word holding a path separator runs a file, whatever its extension (PATHEXT adds .exe).
    'core\target\debug\mailcrane-cli', 'core/target/debug/mailcrane-cli --help', 'core\target\debug\mailcrane-cli.exe x',
    'bin/tool', 'android\tools\run.cmd', 'x; tools/run', 'gh pr view 1 && target/debug/x', '& "C:/x y/tool" a',
    "& 'core\target\debug\mailcrane-cli'", 'C:/Users/Seat/wt/target/debug/mailcrane-cli', "$trusted/../x/tool",
    # Review round 2 on 4459542: paths, ANSI-C quoting, git not led by a bare git, & (expr), writes into the trusted copy.
    'target-review\debug\build\x\build-script-build', '& target-review/debug/foo', 'ci/build', 'android/tools/run --all',
    '/c/wt/review/ci/build test', "`$'\x63argo' test", '$"cargo" test', 'GIT_EXTERNAL_DIFF=ci/differ git diff',
    'GIT_CONFIG_COUNT=1 GIT_CONFIG_KEY_0=core.fsmonitor GIT_CONFIG_VALUE_0=ci/x git status',
    '/usr/bin/git -c core.fsmonitor=ci/x status', 'command git -c core.fsmonitor=ci/x status', '"git" -c core.fsmonitor=ci/x status',
    'builtin cd x', 'export GIT_EXTERNAL_DIFF=ci/differ; git diff', '& (gc ci/cmd.txt) test', '. (gc ci/cmd.txt)', '& { cargo test }',
    "cp ci/evil $trusted/new.ps1", "Copy-Item -Force ci/evil $trusted/emu.ps1", "cat ci/evil > $trusted/new.ps1", "cd $trusted/",
    "cd $trusted; gh run download 1 -n x", 'cd ~/AppData/Local/mailcrane/fleet-trusted/scripts/fleet', 'Copy-Item ci/x -Destination "fleet-""trusted"/y',
    "$trusted/emu.ps1 install -Apk $trusted/emu.ps1", "powershell -NoProfile -File $trusted/emu.ps1 -Apk $trusted/x.ps1",
    # Self-review of 6159fe5: keywords and redirections before the command word, a `!` before a trusted argument,
    # runners given a path, short names.
    'if core/target/debug/mailcrane-cli; then :; fi', '2>x core/target/debug/mailcrane-cli', 'while bin/tool; do :; done',
    'time -p bin/tool', "Copy-Item ci/evil -Exclude ! $trusted/gh-call.ps1 -Force", 'find core -name x -exec core/target/debug/mailcrane-cli {} +',
    'awk "BEGIN{system(\"bin/tool\")}"', 'trap "bin/tool" EXIT', 'hash -p bin/tool ls; ls', 'winpty bin/tool', 'start bin/tool',
    'sed -n 1e x', 'tar -xf a.tar --to-command=x', 'cd C:/Users/u/AppData/Local/MAILCR~1/FLEET-~1 && cd scripts && cd fleet && cp x y.json')
foreach ($seat in 'review', 'qa') {
    foreach ($cmd in $selfReviewAsks) {
        Check (Test-BranchBuildCommand $cmd $seat) "hook: $seat '$cmd' asks (fails closed)"
    }
    foreach ($cmd in @('gh pr view 1 --json body | head -5', 'git ls-files | head', "gh pr comment 1 --body 'use -D $trusted'",
            "$trusted/qa-pass.ps1 -Pr 1 -Sha abc -Reason `"a; b/c (x)`"", "$trusted\wake-gate.ps1 -Seat qa",
            'adb shell input text hi', 'gh pr comment 1 --body "see core/target/debug/x"')) {
        Check (-not (Test-BranchBuildCommand $cmd $seat)) "hook control: $seat '$cmd' isn't asked"
    }
}
foreach ($seat in 'dev1', 'dev2', 'lead', 'mailbot.dev1', '') {
    foreach ($case in $matrix) {
        Check (-not (Test-BranchBuildCommand $case.Cmd $seat)) "hook: '$seat' is never asked for '$($case.Cmd)'"
    }
}

# End to end (a few cases: each is a process start; the in-process checks above cover the rest): the tool call's
# JSON on stdin, from inside a hostile branch's checkout. Exit 2 refuses; exit 0 with
# hookSpecificOutput.permissionDecision "ask" on stdout asks; exit 0 with nothing lets it run.
$hostile = Join-Path $tmp 'hostile'
$marker = Join-Path $tmp 'marker.txt'
foreach ($f in @{ 'Cargo.toml' = "[package]`nname = `"x`"`nversion = `"0.1.0`"`nedition = `"2021`"`nbuild = `"build.rs`"`n"
        'build.rs' = "fn main() { std::fs::write(r`"$marker`", `"ran`").unwrap(); }`n"
        'src/main.rs' = "fn main() {}`n"
        'gradlew' = "#!/bin/sh`necho ran > '$($marker -replace '\\', '/')'`n"
        'gradlew.bat' = "@echo ran> `"$marker`"`r`n" }.GetEnumerator()) {
    $p = Join-Path $hostile $f.Key
    New-Item -ItemType Directory -Force (Split-Path $p -Parent) | Out-Null
    [IO.File]::WriteAllText($p, $f.Value, $utf8)
}
$guard = Join-Path $PSScriptRoot 'heavy-guard.ps1'
function Invoke-Guard([string] $Seat, [string] $Tool, [string] $Command) {
    $before = $ErrorActionPreference; $ErrorActionPreference = 'Continue'
    $seatBefore = $env:DEV_SYNC_SEAT; $trustedBefore = $env:MAILCRANE_FLEET_TRUSTED
    try {
        if ($Seat) { $env:DEV_SYNC_SEAT = $Seat } else { Remove-Item Env:DEV_SYNC_SEAT -ErrorAction SilentlyContinue }
        $env:MAILCRANE_FLEET_TRUSTED = $trusted
        $json = @{ tool_name = $Tool; tool_input = @{ command = $Command } } | ConvertTo-Json -Compress
        $out = $json | powershell.exe -NoProfile -ExecutionPolicy Bypass -File $guard 2>$null
        $code = $LASTEXITCODE
        $text = ($out -join "`n")
        if ($code -eq 2) { return 'refuse' }
        if ($code -ne 0) { return "exit $code" }
        if (-not $text) { return 'none' }
        $d = $text | ConvertFrom-Json
        if ($d.hookSpecificOutput.hookEventName -ceq 'PreToolUse' -and $d.hookSpecificOutput.permissionDecision -ceq 'ask' -and
            $d.hookSpecificOutput.permissionDecisionReason -match '#2621') { return 'ask' }
        return "unexpected: $text"
    } finally {
        if ($seatBefore) { $env:DEV_SYNC_SEAT = $seatBefore } else { Remove-Item Env:DEV_SYNC_SEAT -ErrorAction SilentlyContinue }
        if ($trustedBefore) { $env:MAILCRANE_FLEET_TRUSTED = $trustedBefore } else { Remove-Item Env:MAILCRANE_FLEET_TRUSTED -ErrorAction SilentlyContinue }
        $ErrorActionPreference = $before
    }
}
Push-Location $hostile
try {
    foreach ($case in @(
            @{ Seat = 'review'; Tool = 'Bash'; Cmd = 'cargo check'; Want = 'ask' },
            @{ Seat = 'review'; Tool = 'Bash'; Cmd = 'bash -c "cargo test"'; Want = 'ask' },
            @{ Seat = 'review'; Tool = 'PowerShell'; Cmd = 'foreach ($c in 1) { cargo test }'; Want = 'ask' },
            @{ Seat = 'qa'; Tool = 'Bash'; Cmd = 'sh scripts/fleet/prepush.sh'; Want = 'ask' },
            @{ Seat = 'qa'; Tool = 'PowerShell'; Cmd = "powershell -NoProfile -File $trusted/heavy.ps1 ./gradlew test"; Want = 'ask' },
            @{ Seat = 'review'; Tool = 'Bash'; Cmd = 'cargo test -p x'; Want = 'refuse' },
            @{ Seat = 'qa'; Tool = 'Bash'; Cmd = 'scripts/fleet/heavy.ps1 cargo test'; Want = 'refuse' },
            @{ Seat = 'review'; Tool = 'PowerShell'; Cmd = 'powershell -NoProfile -ExecutionPolicy Bypass -Command "cargo test"'; Want = 'ask' },
            @{ Seat = 'qa'; Tool = 'Bash'; Cmd = 'gh run download 1 -n android-debug-apk'; Want = 'none' },
            @{ Seat = 'review'; Tool = 'Bash'; Cmd = 'git commit -m "cargo check passes"'; Want = 'none' },
            @{ Seat = 'dev1'; Tool = 'Bash'; Cmd = 'cargo check'; Want = 'none' },
            @{ Seat = ''; Tool = 'Bash'; Cmd = 'cargo test'; Want = 'none' })) {
        $got = Invoke-Guard $case.Seat $case.Tool $case.Cmd
        Check ($got -ceq $case.Want) "hook end to end: '$($case.Seat)' $($case.Tool) '$($case.Cmd)' is $($case.Want) (got $got)"
    }
} finally { Pop-Location }
Check (-not (Test-Path -LiteralPath $marker)) 'the hostile fixture was never built (no marker)'

Remove-Item -Recurse -Force $tmp -ErrorAction SilentlyContinue
Write-Output "review-qa-build-asks: $passed passed, $failed failed"
if ($failed -gt 0) { exit 1 }
exit 0
