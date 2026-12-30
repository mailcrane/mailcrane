<#
.SYNOPSIS
Starts the Mailcrane agent fleet: one Claude Code window per seat, wired to Synapse.

.DESCRIPTION
See docs/fleet.md. For each seat this:
  - creates a git worktree under .worktrees/<seat> (the lead uses the main checkout),
  - copies this machine's Synapse wiring (.mcp.json, .synapse/config.json, .claude/settings.local.json) into it,
  - opens a PowerShell window running Claude Code as that seat's role, in /loop dynamic mode.
Then it watches every seat it started for 90 s (MAILCRANE_CONNECT_WAIT_SECONDS, 1 to 200) (#1074): its
new claude process must come up and still be running at the end, or it says so and exits 3. With -Restart
(only), a seat that is running and on the bus must also take its first prompt (#2641): within 120 s more,
a session file of its folder must get an assistant entry written after the launch (the bus lists a seat
before its first-launch prompt is answered, so the listing alone proves nothing). If not it prints
`RESTART: <seat> started but never took its first prompt` and exits 3. A normal start keeps its 90 s.
On an -Unattended restart that resumed a session, one that never took its prompt is closed and the seat is started again
with no --resume in the same run (#2736), printing `RESTART: <seat> resumed session never took its first prompt;
started a fresh session`, and the fresh session gets the same check; a session over 20 MB isn't resumed at all.
Exit 1 is a refusal with nothing started; 4 is a failure after some windows opened (it names them).
A restart, with the fresh-session retry, finishes within 560 s however long the watch, so call it with a tool timeout of 600 s (the most a seat's tool takes; the retry's own watch is cut to the time left, #2755). A seat counts as up only when the local bus
lists it online within the watch (#1164): GET /api/status on the port in ~/.synapse/synapse.config.json,
with the key found where the Synapse client finds it (#2159): the variable the registry binds (default
SYNAPSE_KEY_MAILCRANE) from the environment, else from that line of ~/.synapse/.env (or $env:SYNAPSE_HOME's
.env), read at run time, and only after the process on the port passes the proof of bus. It is
sent only as the X-Dev-Key header, never printed, logged, copied or put on a command line. The one script
allowed to read the bus's secret (#952's exception). A running seat the bus never lists exits 3; with no key
in either place, or no answer from the bus, the process check alone decides, and says why.

Every seat acts on GitHub as you, through your existing `gh` and git sign-in, and labels its PRs and issues
`fleet` (docs/fleet.md).

.EXAMPLE
scripts/fleet/start-fleet.ps1
Starts the four default seats: lead, dev1, review and qa (#1234). The other roles (dev2, dev3, spec,
docs, coach) run as sub-agents: dev1 spawns mailcrane-dev sub-agents in .worktrees/dev2 and
.worktrees/dev3, and the lead spawns mailcrane-spec, mailcrane-docs and mailcrane-coach (docs/fleet.md,
"The seats"). -Seats and -Restart still take every role.

.EXAMPLE
scripts/fleet/start-fleet.ps1 -Seats lead,dev1

.EXAMPLE
scripts/fleet/start-fleet.ps1 -Seats spec,docs,coach
Starts the spec writer, the docs seat and the coach as seats of their own, alongside a running fleet
(by default they run as the lead's sub-agents instead).

.EXAMPLE
scripts/fleet/start-fleet.ps1 -Seats spec -DryRun
Checks everything and prints what it would start, without creating worktrees or opening windows.

.EXAMPLE
scripts/fleet/start-fleet.ps1 -RefreshTrusted
Fetches main from the fixed GitHub URL (#2809, never from remote.origin.*), brings the trusted copy of scripts/fleet and the dev-mail source tree to origin/main (#2787) and
prints the commit, with no seat started or closed: a merged fix to a trusted script reaches the running seats
at their next call, a changed guard included (it names each one). Running seats take a changed seat-permissions.json
only from a restart, so when that file differs between the copy's commit and origin/main it refuses and changes nothing
(#3258). It refuses with -Restart, -Seats, -DryRun, -Unattended or -Confirm. A file held open in the
old copy keeps the old copy whole and exits 1 (try again); the source tree's target folder is never touched. A running
dev-mail holds the source tree: stop it first. It copies the commit of refs/remotes/origin/main (never a local branch
of that name) and refuses when the checkout's scripts/fleet differs from it.

.EXAMPLE
scripts/fleet/start-fleet.ps1 -Restart dev1 -Confirm
Closes mailbot.dev1's window and opens it again with the same settings (#723), for the "Restarting a
seat" routine in docs/fleet.md. It refuses without -Confirm, for the lead, for a seat that isn't running
as a start-fleet window, and while that seat holds the heavy-job mutex. Add -DryRun to see what it would
close. Only that seat's window is closed: it's found by its claude command line (-n mailbot.<seat>),
never by process name.

.EXAMPLE
scripts/fleet/start-fleet.ps1 -Restart dev1 -Unattended
Brings back a seat that crashed or vanished, with no keypress (#984), for when the maintainer is away.
No development-channels flag (its prompt can't be skipped), so the seat polls dev_msg_history at every
wake-up (its own channels and direct, one call each) instead of getting live pushes. A per-seat --settings file pre-approves the project's synapse
MCP server. It resumes, by ID, the newest session named mailbot.<seat> (the one that crashed), or starts
a fresh one if there's none; an ID never opens the session picker. It closes the crashed seat's leftover
window first. It refuses for the lead, while the seat is running (any claude process with
-n mailbot.<seat>), while it holds the heavy-job mutex, when its worktree is gone, and within an hour of
its last unattended restart. -DryRun prints the exact command line. A normal -Restart -Confirm
with the maintainer present brings back live delivery.

.EXAMPLE
scripts/fleet/start-fleet.ps1 -Restart dev1 -Unattended -Unresponsive -WakeTimes 2026-12-10T01:08Z,2026-12-10T03:40Z -LastBoardChange none
Brings back a seat that is running but stuck, usually at a permission prompt in its window (#1821), while
the maintainer is away. The lead passes the UTC times of two unanswered wakes at least 30 minutes apart, and
the time of the seat's last change on the Synapse board as it read it (dev_task_list), or 'none'. The
script reads the seat's pushes itself, from the 100 newest-changed PRs of any state and the CI runs since the
first wake: a CI run, commit or force-push on a PR whose body has 'Owner: mailbot.<seat>' (for dev1, its
sub-agents' too), or a CI run on a branch whose PR it didn't read. A push to a branch with no PR yet starts
no CI run and isn't seen, so a seat stuck before 'gh pr create' reads as idle: that is the case to restart.
It refuses when the seat pushed or changed the board after the first wake,
for the lead, while it holds the heavy-job mutex, when it isn't one start-fleet window, when its worktree is
gone, and within an hour of its last unattended restart. Then it closes the window (that refuses the
pending prompt: nothing is approved) and resumes the session by ID, as -Unattended does. It prints the
evidence it used, and appends the time the seat was unresponsive to .worktrees\unresponsive-restarts.jsonl.
#>
# No positional binding: under 'powershell -File', '-Seats lead, dev1' would
# otherwise bind the stray 'dev1' to -PermissionMode.
[CmdletBinding(PositionalBinding = $false)]
param(
    # The four always-on seats (#1234); the other roles run as sub-agents unless named here.
    [string[]] $Seats = @('lead', 'dev1', 'review', 'qa'),
    [string] $PermissionMode = 'auto',
    [string] $Model = '',
    # Check and print the plan only: no fetch, no worktrees, no windows.
    [switch] $DryRun,
    # Restart one running seat (#723): close its window and open it again. Needs -Confirm.
    [string] $Restart,
    [switch] $Confirm,
    # Start even when under 4 GB of memory is free (#2013).
    [switch] $Force,
    # With -Restart: bring back a seat that isn't running, with no prompts (#984). See the example above.
    [switch] $Unattended,
    # With -Restart -Unattended: a seat that is running but doesn't answer (#1821). See the example above.
    [switch] $Unresponsive,
    # With -Unresponsive: the UTC times of the unanswered wakes (at least 2, the first and last 30+ min apart).
    [string[]] $WakeTimes = @(),
    # With -Unresponsive: the seat's last Synapse board change as the lead read it, in UTC, or 'none'.
    [string] $LastBoardChange = '',
    # Refresh the trusted copy of scripts/fleet and the dev-mail source tree from origin/main, then exit (#2787).
    # Starts, closes and writes nothing else: a running seat keeps running and reads the new copy at its next call.
    [switch] $RefreshTrusted
)

$ErrorActionPreference = 'Stop'
# The 560 s budget of a restart that retries (#2755) runs from here, so the setup (fetch, refreshes, GitHub reads, the close) counts.
$scriptStart = [datetime]::UtcNow

$roles = @{
    lead   = 'mailcrane-lead'
    dev1   = 'mailcrane-dev'
    review = 'mailcrane-review'
    qa     = 'mailcrane-qa'
    # Not in the default -Seats (#582, #1234): they normally run as sub-agents (dev2 and dev3 under
    # dev1, the rest under the lead). -Seats and -Restart still take them.
    dev2   = 'mailcrane-dev'
    dev3   = 'mailcrane-dev'
    spec   = 'mailcrane-spec'
    docs   = 'mailcrane-docs'
    coach  = 'mailcrane-coach'
}

# Per-seat default model (#507, #474 rule 32): emulator checks don't need
# the larger model. Seats not listed here use the account default (dev3
# moved to it with #595). docs, spec and coach join qa on the smaller model
# for a one-day trial from 29 Nov (#1092, the maintainer's token card B);
# coach compares their output and tokens. dev, review and lead stay on the
# default. -Model overrides every seat.
$seatModels = @{
    qa    = 'sonnet'
    docs  = 'sonnet'
    spec  = 'sonnet'
    coach = 'sonnet'
}

# The user-level plugins a seat keeps (#1098 B): every other plugin enabled in the maintainer's user
# settings is turned off for the seat's session, so its skills, agents and MCP servers aren't listed in
# every call. Seat -> plugin IDs as the settings name them ('name@marketplace'). A role that needs a
# plugin opts in here. The Rust seats keep rust-analyzer: it's their code intelligence (diagnostics
# after an edit to core/), an LSP, not an MCP server (#1099 review).
$rustAnalyzer = 'rust-analyzer-lsp@claude-plugins-official'
$seatPlugins = @{
    dev1   = @($rustAnalyzer)
    dev2   = @($rustAnalyzer)
    dev3   = @($rustAnalyzer)
    review = @($rustAnalyzer)
}

# Every seat compacts its context at about 200k tokens (#1092, the maintainer's token card A), not near
# the end of a 1M window: each turn re-reads the whole context, so a smaller one costs less. It's Claude
# Code's documented --autocompact flag (a token count, 100k or more; it overrides a saved /autocompact for
# that launch: code.claude.com/docs/en/model-config.md, "Set the auto-compact window").
$AutoCompactWindow = '200000'

function Get-SeatModel([string] $Seat) {
    if ($Model) { return $Model }
    return $seatModels[$Seat]
}

# The seats whose windows this run opened: a failure after the first one exits 4, not 1 (#1074).
$script:startedSeats = @()

# The last line of an unattended restart (#3258): such a seat runs without the development-channels flag.
function Get-NoLiveChannelLine([string] $Seat) {
    return "mailbot.$Seat has no live channel: dev_wake and pause/resume won't reach it; restart with -Confirm when the maintainer is back."
}

function Stop-Fleet([string] $Message) {
    Write-Host "start-fleet: $Message" -ForegroundColor Red
    if ($script:startedSeats.Count -gt 0) {
        Write-Host "start-fleet: already started, and not watched: $(@($script:startedSeats | ForEach-Object { "mailbot.$_" }) -join ', '). Check each one's window." -ForegroundColor Red
        exit 4
    }
    exit 1
}

$loop = '/loop Follow your role instructions and the docs/fleet.md sections your role lists: do one wake-up now, then pace yourself with ScheduleWakeup.'
# Unattended restarts per seat, at most one an hour (#984): a seat that keeps crashing goes to the
# maintainer, not into a restart loop.
$unattendedMinutes = 60

# Where Claude Code keeps a folder's sessions: <config>\projects\<the folder's path, every character
# that isn't a letter or digit as '-'>.
function Get-SessionDir([string] $Dir, [string] $ConfigDir = '') {
    if (-not $ConfigDir) { $ConfigDir = if ($env:CLAUDE_CONFIG_DIR) { $env:CLAUDE_CONFIG_DIR } else { Join-Path $HOME '.claude' } }
    return [IO.Path]::Combine($ConfigDir, 'projects', ($Dir -replace '[^A-Za-z0-9]', '-'))
}

# The IDs (file names) of the sessions in $SessionDir named $Name, newest first (by last write): a
# session's name is its last custom-title record, which -n and /rename write. Every launch of a seat
# starts a new session with the same name, so there are usually several; the newest is the one that
# crashed.
function Find-NamedSessions([string] $SessionDir, [string] $Name) {
    if (-not $SessionDir -or -not (Test-Path -LiteralPath $SessionDir)) { return , @() }
    $needle = '"customTitle":' + (ConvertTo-Json $Name -Compress)
    $ids = foreach ($f in @(Get-ChildItem -LiteralPath $SessionDir -Filter '*.jsonl' -File | Sort-Object LastWriteTimeUtc -Descending)) {
        $last = Select-String -LiteralPath $f.FullName -Pattern '"type":"custom-title"' -SimpleMatch | Select-Object -Last 1
        if ($last -and $last.Line.Contains($needle)) { $f.BaseName }
    }
    return , @($ids)
}

# #2736: a session whose transcript is over $MaxBytes isn't resumed (the 20 Dec review and QA sessions of 25 and 77 MB
# never took their first prompt). Returns the size in MB when it is too big, else 0.
function Get-OversizeSessionMB([string] $SessionDir, [string] $Id, [long] $MaxBytes = 20MB) {
    if (-not $Id) { return 0 }
    $f = Join-Path $SessionDir "$Id.jsonl"
    if (-not (Test-Path -LiteralPath $f)) { return 0 }
    $len = (Get-Item -LiteralPath $f).Length
    if ($len -gt $MaxBytes) { return [math]::Ceiling($len / 1MB) }
    return 0
}

# A seat's claude arguments. Attended: the development-channels flag first, because it takes a list of
# values and would swallow the /loop prompt after it, so an ordinary option always follows it. Unattended
# (#984): no channels flag, and --resume with a session ID when one is given. Both pass the per-seat
# --settings file (#1098 B, see Get-SeatSettings), and with $McpConfig (the seat's own copy of the
# project's synapse server, see Get-SeatMcpConfig, #1299) only that server: --strict-mcp-config ignores
# every other MCP configuration, the user-scope servers in ~/.claude.json, plugin servers and claude.ai
# connectors included (#1099 review; claude --help).
# --mcp-config takes a list of values too, so --settings always follows it.
function Get-SeatClaudeArgs([string] $Seat, [string] $Role, [string] $Mode, [string] $SeatModel = '',
    [string] $SettingsFile = '', [string] $ResumeId = '', [bool] $Unattended = $false, [string] $McpConfig = '') {
    $a = @()
    if (-not $Unattended) { $a += @('--dangerously-load-development-channels', 'server:synapse') }
    $a += @('--agent', $Role, '-n', "mailbot.$Seat", '--permission-mode', $Mode, '--autocompact', $AutoCompactWindow)
    if ($SeatModel) { $a += @('--model', $SeatModel) }
    if ($McpConfig -and $SettingsFile) { $a += @('--strict-mcp-config', '--mcp-config', $McpConfig) }
    if ($SettingsFile) { $a += @('--settings', $SettingsFile) }
    if ($ResumeId) { $a += @('--resume', $ResumeId) }
    return , $a
}

# The maintainer's user settings file, which start-fleet only reads.
function Get-UserSettingsPath {
    $dir = if ($env:CLAUDE_CONFIG_DIR) { $env:CLAUDE_CONFIG_DIR } else { Join-Path $HOME '.claude' }
    return Join-Path $dir 'settings.json'
}

# A seat's --settings content (#1098 B), as JSON: only the project's synapse MCP server pre-approved
# (#984), and every plugin enabled in the user settings at $UserSettings, or in the project's
# $ProjectSettings (settings.json, then settings.local.json: a later scope wins, as in Claude Code),
# turned off unless $seatPlugins keeps it for $Seat. The IDs are read at every start, so a newly
# installed plugin is off too. A missing or unreadable user settings file gives an empty map and a
# warning (a missing project file is normal), never a failed start. Nothing is written to the user's
# or the project's settings, and no plugin is uninstalled.
function Get-SeatSettings([string] $Seat, [string] $UserSettings, [string[]] $ProjectSettings = @(), [bool] $Unattended = $false) {
    $plugins = [ordered]@{}
    $enabled = [ordered]@{}
    if (-not ($UserSettings -and (Test-Path -LiteralPath $UserSettings))) {
        Write-Warning "start-fleet: no user settings at $UserSettings; no user plugin to turn off"
    }
    foreach ($file in @($UserSettings) + @($ProjectSettings)) {
        if (-not ($file -and (Test-Path -LiteralPath $file))) { continue }
        try {
            # UTF-8: Claude Code writes these without a BOM, which Windows PowerShell 5.1 would read in
            # the ANSI code page (#1099 review).
            $json = Get-Content -Raw -Encoding UTF8 -LiteralPath $file | ConvertFrom-Json
        } catch {
            Write-Warning "start-fleet: can't read $file ($($_.Exception.Message)); its plugins stay as they are"
            continue
        }
        if ($json -and $json.enabledPlugins) {
            foreach ($p in $json.enabledPlugins.PSObject.Properties) { $enabled[$p.Name] = ($p.Value -eq $true) }
        }
    }
    $keep = @($seatPlugins[$Seat])
    foreach ($name in $enabled.Keys) {
        if ($enabled[$name]) { $plugins[$name] = ($keep -contains $name) }
    }
    $settings = [ordered]@{ enabledMcpjsonServers = @('synapse'); enabledPlugins = $plugins }
    return ConvertTo-Json -InputObject $settings -Compress -Depth 4
}

# Single-quoted for the window's script.
function ConvertTo-Quoted([string] $Text) { return "'" + ($Text -replace "'", "''") + "'" }

# $Seat's $Key patterns from the permission list's optional "seats" object (#1274). The seat name is matched
# exactly (start-fleet lower-cases it), and anything that isn't a list of non-empty strings is ignored.
function Get-SeatList($Lists, [string] $Seat, [string] $Key) {
    if (-not $Seat -or -not $Lists.PSObject.Properties['seats'] -or $Lists.seats -isnot [System.Management.Automation.PSCustomObject]) { return , @() }
    $entry = @($Lists.seats.PSObject.Properties | Where-Object { $_.Name -ceq $Seat }) | Select-Object -First 1
    if (-not $entry -or $entry.Value -isnot [System.Management.Automation.PSCustomObject] -or -not $entry.Value.PSObject.Properties[$Key]) { return , @() }
    return , @(@($entry.Value.$Key) | Where-Object { $_ -is [string] -and $_ })
}

# $Seat's "denyExcept" patterns (#1274): deny rules that seat doesn't get.
function Get-SeatDenyExcept($Lists, [string] $Seat) { return , (Get-SeatList $Lists $Seat 'denyExcept') }

# $Seat's own "ask" patterns (#2621), added to the shared ask list for that seat only: review and QA judge a branch
# they didn't write from CI's results, so cargo, Gradle and heavy.ps1 ask there every time.
function Get-SeatAsk($Lists, [string] $Seat) { return , (Get-SeatList $Lists $Seat 'ask') }

# $Seat's own "allow" patterns (#2621): the trusted copies of the fleet scripts review's and QA's role files call
# ({trusted}/wake-gate.ps1 and the like). On those seats the guard asks for a relative scripts/fleet path, which is
# the PR branch's copy, so the trusted path is the one that runs with no prompt.
function Get-SeatAllow($Lists, [string] $Seat) { return , (Get-SeatList $Lists $Seat 'allow') }

# The seats' no-prompt script lines name the trusted copy of scripts/fleet (#2594), written "{trusted}/<name>.ps1" in
# seat-permissions.json and given the copy's absolute folder here (forward slashes, so a Bash and a PowerShell command
# type the same text). Without a folder, or when it holds a space or a quote (the rule would not match the command a
# seat types), those lines are dropped, never turned into a worktree-relative path: the seat asks, as before.
function Expand-TrustedPlaceholder([string[]] $Patterns, [string] $TrustedDir) {
    $dir = ($TrustedDir -replace '\\', '/').TrimEnd('/')
    $usable = $dir -and $dir -match '^[A-Za-z]:/' -and $dir -notmatch '[\s"''`$;&|()*?]'
    $dropped = 0
    foreach ($p in $Patterns) {
        if (-not $p.Contains('{trusted}')) { $p; continue }
        if ($usable) { $p.Replace('{trusted}', $dir) } else { $dropped++ }
    }
    if ($dropped -gt 0) { Write-Warning "start-fleet: no usable trusted copy folder ('$TrustedDir'); $dropped no-prompt script lines are left out and the seats ask for those scripts" }
}

# The review and QA seats run with the branch under review checked out (#2711), so a copied allow line that names the
# checkout's scripts/fleet (relative, ./, .\, quoted, a wildcard like `Bash(* scripts/fleet/*)`, or an absolute path into
# the main checkout) would run the branch's script with no prompt. Drops, from the copied allow list of a review or QA
# seat only, every Bash or PowerShell line that names scripts/fleet (backslashes read as slashes, any case) outside the
# trusted folder; lines under it stay (compared as a folder prefix, not a substring), and with no usable trusted folder
# ($TrustedDir empty) every such line goes. A harmless line such as `Bash(git log -- scripts/fleet/*)` is dropped too:
# the check does not try to tell commands apart. seat-permissions.json's {trusted} lines are added afterwards, so they are
# not touched. Also dropped, as they would run it with no prompt: a whole-tool `Bash`/`PowerShell`, a wildcard command or
# script name, and an interpreter with only flags and a wildcard (Test-UnsafeAllowLine). Other entries keep their order;
# a missing, null or non-string entry is left alone. Returns the count. Covers the copied settings.local.json only: the
# branch's own .claude/settings.json and the user settings are not read here (#2771).
# What names the checkout's fleet scripts: scripts/fleet, or a glob that reaches it (scripts/*, scripts/f*, */fleet/*).
$script:fleetPathPattern = '(?i)scripts/(fleet|f?\*)|\*/fleet/'
# The trusted folder as a bounded pattern ('' when it isn't a drive path): it starts at a token boundary and ends at "/",
# white space, a quote or ")" , never at "*" (`<trusted>*` also matches sibling folders) or a longer name.
function Get-TrustedPrefixPattern([string] $TrustedDir) {
    $trusted = ($TrustedDir -replace '\\', '/').TrimEnd('/')
    if ($trusted -notmatch '^[A-Za-z]:/') { return '' }
    return '(?<![^\s("''])' + [regex]::Escape($trusted) + '(?=/|[\s"'')]|$)'
}
# Can $Line (a Bash or PowerShell allow line, already without the trusted folder, slashes forward) run a script of the
# checkout? Yes when it names scripts/fleet or a glob that reaches it; a path with a wildcard segment that can match
# "scripts" or "fleet" (scripts/fl*, sc*/fleet, */fleet*, scripts/?leet); a wildcard script name (*.ps1, *ready.ps1*);
# a wildcard command (`Bash(*)`); or an interpreter with nothing but flags and a wildcard (`Bash(powershell -File *)`).
function Test-UnsafeAllowLine([string] $Line) {
    if ($Line -match '^(Bash|PowerShell)$') { return $true }   # a whole-tool allow
    if ($Line -match $script:fleetPathPattern) { return $true }
    $inner = if ($Line -match '^(?:Bash|PowerShell)\((.*)\)$') { $Matches[1] } else { $Line }
    if ($inner.Trim() -eq '' -or $inner.TrimStart().StartsWith('*')) { return $true }
    if ($Line -match '(^|/)\.\.(/|\)|$)') { return $true }   # a ".." walks out of the trusted folder it follows
    # An interpreter whose arguments end in a wildcard runs any script (-File *, -Command *, -ExecutionPolicy Bypass -File *),
    # unless the line names the trusted folder (<T>) before it.
    if ($inner -match '^\s*(powershell|pwsh|bash|sh|cmd|node|python3?|npm|npx|make)(\.exe)?(\s|$)' -and $inner -notmatch '<T>' -and $inner -match '(^|\s)\S*\*\s*$|^\s*\w+(\.exe)?\s*$') { return $true }
    foreach ($tok in @($inner -split '[\s"''()]+' | Where-Object { $_ -match '[*?]' })) {
        if ($tok -match '(?i)\.(ps1|sh)') { return $true }
        if ($tok -notmatch '/') { continue }
        foreach ($seg in @($tok -split '/' | Where-Object { $_ -match '[*?]' -and $_ -notmatch '^\*+$' })) {
            $re = '^' + ([regex]::Escape($seg) -replace '\\\*', '.*' -replace '\\\?', '.') + '$'
            if ('scripts' -match $re -or 'fleet' -match $re) { return $true }
        }
    }
    return $false
}
function Remove-RelativeFleetAllow($Settings, [string] $Seat, [string] $TrustedDir) {
    if ($Seat -notin 'review', 'qa') { return 0 }
    $perm = $Settings.PSObject.Properties['permissions']
    if (-not $perm -or $perm.Value -isnot [pscustomobject]) { return 0 }
    $allow = $perm.Value.PSObject.Properties['allow']
    if (-not $allow -or $null -eq $allow.Value) { return 0 }
    $own = Get-TrustedPrefixPattern $TrustedDir
    $kept = [Collections.Generic.List[object]]::new()
    $dropped = 0
    $script:droppedFleetLines = [Collections.Generic.List[string]]::new()
    foreach ($line in @($allow.Value)) {
        if ($line -is [string] -and $line -match '^(Bash|PowerShell)(\(|$)') {
            $norm = $line -replace '\\', '/'
            if ($own) { $norm = [regex]::Replace($norm, $own, '<T>', 'IgnoreCase') }
            if (Test-UnsafeAllowLine $norm) { $dropped++; $script:droppedFleetLines.Add($line); continue }
            # The checker's stricter test too (#2778): `Bash(./build.sh)`, `Bash(cargo build)`, `Bash(dotnet *)`, `PowerShell(Start-Process *)`
            # run the branch's files with no prompt. Only when the trusted checker is loaded (it is, for a review or QA seat).
            if ((Get-Command Get-UnsafeAllowReason -ErrorAction SilentlyContinue) -and (Get-UnsafeAllowReason $line $TrustedDir)) { $dropped++; $script:droppedFleetLines.Add($line); continue }
        }
        $kept.Add($line)
    }
    if ($dropped -gt 0) { $perm.Value.allow = @($kept) }
    return $dropped
}

# The copied hook and MCP server commands that name the checkout's scripts/fleet, relative or absolute or via a variable (the same root cause, #2711),
# as "where: command" strings, for the start's message. With -Remove (review and QA) they are taken out of $Settings too.
function Test-NamesCheckoutFleet([string] $Text, [string] $TrustedDir) {
    $norm = $Text -replace '\\', '/'
    $own = Get-TrustedPrefixPattern $TrustedDir
    if ($own) { $norm = [regex]::Replace($norm, $own, '<T>', 'IgnoreCase') }
    return ($norm -match $script:fleetPathPattern)
}
function Get-RelativeFleetCommand($Settings, [string] $TrustedDir = '', [switch] $Remove) {
    $found = [Collections.Generic.List[string]]::new()
    $hooks = $Settings.PSObject.Properties['hooks']
    if ($hooks -and $hooks.Value -is [pscustomobject]) {
        foreach ($event in @($hooks.Value.PSObject.Properties.Name)) {
            foreach ($group in @($hooks.Value.$event)) {
                $keep = @(foreach ($h in @($group.hooks)) {
                    if (-not $h) { continue }
                    $text = ((@($h.command) + @($h.args)) | Where-Object { $_ -is [string] }) -join ' '
                    if (Test-NamesCheckoutFleet $text $TrustedDir) { $found.Add("hook $event`: $text"); if ($Remove) { continue } }
                    $h
                })
                if ($Remove -and $keep.Count -ne @($group.hooks).Count) { $group | Add-Member -NotePropertyName hooks -NotePropertyValue $keep -Force }
            }
            if ($Remove) {
                $groups = @(@($hooks.Value.$event) | Where-Object { @($_.hooks).Count -gt 0 })
                if ($groups.Count -gt 0) { $hooks.Value.$event = $groups } else { $hooks.Value.PSObject.Properties.Remove($event) }
            }
        }
    }
    $mcp = $Settings.PSObject.Properties['mcpServers']
    if ($mcp -and $mcp.Value -is [pscustomobject]) {
        foreach ($name in @($mcp.Value.PSObject.Properties.Name)) {
            $srv = $mcp.Value.$name
            if ($srv -isnot [pscustomobject]) { continue }
            $text = ((@($srv.command) + @($srv.args)) | Where-Object { $_ -is [string] }) -join ' '
            if (Test-NamesCheckoutFleet $text $TrustedDir) { $found.Add("mcp server $name`: $text"); if ($Remove) { $mcp.Value.PSObject.Properties.Remove($name) } }
        }
    }
    return @($found)
}

# The seats' pre-approved commands (#420): $ListFile's allow, ask and deny lists added to $Settings'
# permissions.allow / ask / deny. Only for a seat worktree's settings.local.json, never the main
# checkout's or the lead's, so contributors who are people get no pre-approval. What's there stays, in its
# order, and a pattern already there isn't added again, so a second run changes nothing. Claude Code checks
# deny, then ask, then allow: the destructive forms of an allowed prefix (git push --force) are refused, and an
# ask rule (a lease push) prompts though an allow rule matches.
# A missing or unreadable list file adds nothing, with a warning: a seat then asks as before.
# $Seat's "denyExcept" list in the file's optional "seats" object (#1274) names deny patterns that seat doesn't
# get: they, and their PowerShell twins, are left out of the shared list and taken out of the deny list $Settings
# already holds (the main checkout's own rules, or an earlier run's copy), so no older copy brings the rule back.
# Exact case, as Claude Code compares rules; a pattern no deny list holds, or an entry for another seat, changes
# nothing. Any other seat's settings come out exactly as without it.
# $Seat's "ask" list in the same object (#2621) is added after the shared ask list, for that seat only, with the same
# {trusted} expansion and PowerShell twins; its "allow" list likewise after the shared allow list. An ask rule wins over a matching allow rule and over auto mode's
# classifier (code.claude.com/docs/en/permissions, "deny, then ask, then allow"; /permission-modes: no mode
# auto-approves "tools matched by an explicit ask rule").
# With $Unattended (#2770) review's and QA's own "ask" patterns are denied instead: nobody is there to answer a prompt,
# and a hang at the first wake-up is worse than a refusal. heavy-guard.ps1 (MAILCRANE_UNATTENDED=1) gives the model the
# reason and the trusted command to run; a deny rule alone says only that it was denied. The shared ask list (a lease
# push, gh workflow run, lychee) holds no fleet-script call and stays, and attended output is unchanged.
function Add-SeatPermissions($Settings, [string] $ListFile, [string] $Seat = '', [string] $TrustedDir = (Get-TrustedFleetScripts), [bool] $Unattended = $false) {
    if (-not ($ListFile -and (Test-Path -LiteralPath $ListFile))) {
        Write-Warning "start-fleet: no seat permission list at $ListFile; the seats ask for every command"
        return
    }
    try {
        $lists = Get-Content -Raw -Encoding UTF8 -LiteralPath $ListFile | ConvertFrom-Json
    } catch {
        Write-Warning "start-fleet: can't read $ListFile ($($_.Exception.Message)); no command is pre-approved"
        return
    }
    if (-not $Settings.PSObject.Properties['permissions']) {
        $Settings | Add-Member -NotePropertyName permissions -NotePropertyValue ([pscustomobject]@{})
    } elseif ($null -eq $Settings.permissions) {
        # "permissions": null holds nothing: the list goes into a new one (#1179 review).
        $Settings.permissions = [pscustomobject]@{}
    } elseif ($Settings.permissions -isnot [pscustomobject]) {
        Stop-Fleet "the settings' `"permissions`" is not an object; fix .claude\settings.local.json and start again"
    }
    $permissions = $Settings.permissions
    # Exact case here too (-cmatch): "bash(...)" names no rule, so it has no PowerShell twin to drop.
    $exceptListed = Get-SeatDenyExcept $lists $Seat
    $seatAsk = Get-SeatAsk $lists $Seat
    $seatAllow = Get-SeatAllow $lists $Seat
    $except = @(foreach ($p in $exceptListed) {
        $p
        if ($p -cmatch '^Bash\((.*)\)$') { "PowerShell($($Matches[1]))" }
    })
    $askToDeny = $Unattended -and $Seat -in @('review', 'qa')
    # The shared ask list too (#2774): lease push, gh workflow run, lychee with flags. An unattended seat of any kind
    # can't answer them. The reason and the alternative come from heavy-guard's hook (a bare deny without it). A dev seat
    # (and its sub-agents) rebases on a conflict and force-pushes its own branch (mailcrane-dev.md), so for it the lease
    # push is allowed instead; every other seat never force-pushes, and the rest stay denied for dev seats too.
    $sharedAsk = @(if ($lists.PSObject.Properties['ask']) { @($lists.ask) | Where-Object { $_ -is [string] -and $_ } })
    $devLease = @(if ($Unattended -and $Seat -in @('dev1', 'dev2', 'dev3')) { $sharedAsk | Where-Object { $_ -like '*--force-with-lease*' } })
    $asksAsDenies = @($sharedAsk | Where-Object { $_ -notin $devLease }) + @(if ($askToDeny) { $seatAsk | Where-Object { $_ -notmatch '^(Bash|PowerShell)\(\*' } })
    $allAsks = @($sharedAsk) + @($seatAsk)
    foreach ($kind in 'allow', 'ask', 'deny') {
        $listed = @(if ($lists.PSObject.Properties[$kind]) { @($lists.$kind) | Where-Object { $_ -is [string] -and $_ } })
        if ($kind -eq 'ask' -and -not $askToDeny) { $listed = @($listed) + @($seatAsk) }
        if ($kind -eq 'ask' -and $Unattended) { $listed = @() }
        # Only the command-position forms (cargo *, gradle *, <trusted>/heavy.*): a substring pattern (*xtask*, *heavy.ps1 *)
        # also matches a git or gh read that merely mentions it, and a deny rule gives the model no reason (#2772 review).
        # heavy-guard's unattended refusal covers a real run of those anywhere in a command, with the reason.
        if ($kind -eq 'deny' -and $Unattended) { $listed = @($listed) + @($asksAsDenies) }
        if ($kind -eq 'allow') { $listed = @($listed) + @($seatAllow) + @($devLease) }
        $listed = @(Expand-TrustedPlaceholder $listed $TrustedDir)
        # Each Bash rule also as a PowerShell rule, which has the same shape (code.claude.com/docs/en/permissions,
        # "PowerShell"): a seat runs git and gh from either tool, and one list keeps them the same.
        $add = @(foreach ($p in $listed) {
            $p
            if ($p -match '^Bash\((.*)\)$') { "PowerShell($($Matches[1]))" }
        })
        $drop = @(if ($kind -eq 'deny') { $except })
        # Attended again after an unattended start: the seat's own asks that a copy of the settings holds as deny go.
        # Only those: a shared ask the source settings deny on purpose stays denied (#2780 review).
        if ($kind -eq 'deny' -and -not $askToDeny -and $seatAsk.Count -gt 0) {
            $drop = @($drop) + @(foreach ($p in @(Expand-TrustedPlaceholder $seatAsk $TrustedDir)) { $p; if ($p -match '^Bash\((.*)\)$') { "PowerShell($($Matches[1]))" } })
        }
        # An ask rule of the seat's own that an earlier run left in the settings goes too.
        if ($kind -eq 'ask' -and $Unattended) {
            $drop = @(foreach ($p in @(Expand-TrustedPlaceholder $allAsks $TrustedDir)) { $p; if ($p -match '^Bash\((.*)\)$') { "PowerShell($($Matches[1]))" } })
        }
        if ($add.Count -eq 0 -and $drop.Count -eq 0) { continue }
        $have = @(if ($permissions.PSObject.Properties[$kind]) { @($permissions.$kind) | Where-Object { $null -ne $_ } })
        # An exact, case-sensitive comparison (List.Contains on strings), as Claude Code compares rules.
        $merged = [Collections.Generic.List[object]]::new()
        $skip = [Collections.Generic.List[object]]::new()
        foreach ($p in $drop) { $skip.Add($p) }
        foreach ($p in $have + $add) { if (-not $merged.Contains($p) -and -not $skip.Contains($p)) { $merged.Add($p) } }
        if ($drop.Count -gt 0 -and -not $permissions.PSObject.Properties[$kind] -and $merged.Count -eq 0) { continue }
        $value = [object[]] $merged.ToArray()
        if ($permissions.PSObject.Properties[$kind]) { $permissions.$kind = $value }
        else { $permissions | Add-Member -NotePropertyName $kind -NotePropertyValue $value }
    }
}

# The script a seat's window runs. It first clears the Claude Code session variables the window may
# have inherited (#1009): when start-fleet runs from inside a Claude session (the lead's shell), the
# window gets that session's CLAUDE_CODE_CHILD_SESSION marker, and a claude started with it is a child
# session, which saves no transcript, so there's nothing to resume after a crash (every seat the lead
# started from 28 Nov 18:48 on). It also drops the parent's session id and messaging socket and token.
# Only these session markers go: settings set on purpose (CLAUDE_CODE_USE_POWERSHELL_TOOL,
# CLAUDE_CODE_GIT_BASH_PATH, a provider's variables) stay, whoever started the window.
$InheritedClaudeVars = '^(CLAUDECODE|CLAUDE_PID|CLAUDE_EFFORT|CLAUDE_CODE_(AGENT|ENTRYPOINT|EXECPATH|CHILD_\w+|MESSAGING_\w+|SESSION_\w+))$'
# The compiler cache lines of a seat's window (#531), decided when the seat is launched, -Restart included.
# With sccache installed: the shared cache. Without it (#3189): no wrapper is exported, and a RUSTC_WRAPPER or
# CARGO_BUILD_RUSTC_WRAPPER the window would inherit from this one that names a program that isn't installed
# (sccache removed since this shell started) is cleared, so the seat's cargo runs don't fail on it.
. (Join-Path $PSScriptRoot 'rustc-wrapper.ps1')
function Get-SeatCacheText([bool] $UseSccache, [string] $SccacheDir) {
    if ($UseSccache) {
        return "`$env:RUSTC_WRAPPER = 'sccache'; `$env:SCCACHE_DIR = $(ConvertTo-Quoted $SccacheDir); `$env:SCCACHE_CACHE_SIZE = '8G'"
    }
    return (@(Get-MissingRustcWrapper | ForEach-Object { "Remove-Item -ErrorAction SilentlyContinue -LiteralPath 'Env:\$_'" }) -join '; ')
}

# ENABLE_CLAUDEAI_MCP_SERVERS=false (#1098 B): no claude.ai connectors in the seat's session (Claude
# Code's documented switch; the fleet uses none of them). Only this window's process gets it.
function New-SeatWindowCommand([string] $Seat, [string[]] $ClaudeArgs, [string] $Prompt, [string] $Target, [string] $CacheText = '', [bool] $Unattended = $false) {
    $argText = ($ClaudeArgs | ForEach-Object { ConvertTo-Quoted $_ }) -join ' '
    return @"
Get-ChildItem Env: | Where-Object { `$_.Name -match $(ConvertTo-Quoted $InheritedClaudeVars) } | ForEach-Object { Remove-Item -LiteralPath "Env:`$(`$_.Name)" }
`$host.UI.RawUI.WindowTitle = $(ConvertTo-Quoted "mailbot.$Seat")
`$env:DEV_SYNC_SEAT = $(ConvertTo-Quoted $Seat)
`$env:CARGO_TARGET_DIR = $(ConvertTo-Quoted $Target)
`$env:ENABLE_CLAUDEAI_MCP_SERVERS = 'false'
`$env:MAILCRANE_FLEET_TRUSTED = $(ConvertTo-Quoted (Get-UsableTrustedScripts))
`$env:MAILCRANE_UNATTENDED = $(ConvertTo-Quoted $(if ($Unattended) { '1' } else { '' }))
Remove-Item -ErrorAction SilentlyContinue -LiteralPath (Join-Path `$env:LOCALAPPDATA "mailcrane\wake-gate-$Seat.json"), (Join-Path `$env:LOCALAPPDATA "mailcrane\wake-gate-$Seat.pending.json")
$CacheText
claude $argText $(ConvertTo-Quoted $Prompt)
"@
}

# Why an unattended restart must not happen now, or $null when it may (#984).
# heavy.ps1's lock names the seat as DEV_SYNC_SEAT has it ('dev1'); 'mailbot.dev1' is accepted too.
function Get-UnattendedRefusal([string] $Seat, [bool] $Running, [string[]] $HeavyHolder, $LastRestart, [datetime] $Now, [bool] $WorktreeExists = $true) {
    if ($Seat -eq 'lead') { return "the lead doesn't restart itself: the maintainer restarts the lead's window by hand" }
    if ($Running) { return "mailbot.$Seat is running (a claude process with '-n mailbot.$Seat'): -Unattended is for a seat that crashed or vanished; a running seat restarts with -Restart -Confirm while the maintainer is present" }
    if (@($HeavyHolder | Where-Object { $_ -in @($Seat, "mailbot.$Seat") }).Count -gt 0) { return "mailbot.$Seat holds the heavy-job mutex: its job may still be running" }
    if (-not $WorktreeExists) { return "mailbot.$Seat's worktree is gone: a new folder could stop at a prompt, so restart it with the maintainer present" }
    if ($LastRestart -and ($Now - $LastRestart).TotalMinutes -lt $unattendedMinutes) {
        return "mailbot.$Seat was restarted unattended at $($LastRestart.ToString('HH:mm')) UTC, and it's at most once an hour: put it in the report and alert the maintainer instead"
    }
    return $null
}

# A time the lead passes (-WakeTimes, -LastBoardChange) as UTC, or $null when it isn't one. A time with
# no zone is taken as UTC, never as this machine's local time.
function ConvertTo-UtcTime([string] $Text) {
    $styles = [Globalization.DateTimeStyles]::AssumeUniversal -bor [Globalization.DateTimeStyles]::AdjustToUniversal
    $at = [datetime]::MinValue
    if ([datetime]::TryParse("$Text".Trim(), [Globalization.CultureInfo]::InvariantCulture, $styles, [ref]$at)) { return $at }
    return $null
}

# The newest push to the seat's PRs since $Since (#1821), from $Data = Get-PushData's answer. GitHub no longer
# gives a commit's push time (Commit.pushedDate is always null), so a push is read from what it starts: a CI run
# on the PR's branch (created when the push lands), a force-push event, and failing those the commit's own time.
# PRs are every state (a PR merged since the first wake still counts), newest-changed first. A PR is the seat's
# when its body has 'Owner: mailbot.<s>' for an $Owners seat; a CI run on a branch with no PR seen counts too,
# as nobody's. Anything wrongly counted only makes a restart less likely. Read = $false when $Data is $null or
# more PRs changed since $Since than were read. Returns @{ Read; At = UTC time or $null; Pr; What }.
$OwnerOf = '(?im)^\s*Owner:\s*mailbot\.([a-z]+\d*)\b'
function Get-SeatPushEvidence($Data, [string[]] $Owners, [datetime] $Since) {
    $none = @{ Read = $false; At = $null; Pr = 0; What = '' }
    if ($null -eq $Data -or $null -eq $Data.Prs -or $null -eq $Data.Runs) { return $none }
    $prs = @($Data.Prs | Where-Object { $_ })
    if ($prs.Count -ge 100 -and ([datetime]$prs[-1].updatedAt).ToUniversalTime() -gt $Since) { return $none }
    $latest = @{ Read = $true; At = $null; Pr = 0; What = '' }
    $note = { param($at, $pr, $what) if ($at -and (-not $latest.At -or $at -gt $latest.At)) { $latest.At = $at; $latest.Pr = $pr; $latest.What = $what } }
    $byBranch = @{}
    foreach ($pr in $prs) {
        $mine = ("$($pr.body)").TrimStart([char]0xFEFF) -match $OwnerOf -and $Matches[1] -in $Owners
        # A branch name can come back (a closed PR, another seat's): it's the seat's if any PR on it is, so
        # an older PR never hides the seat's CI run.
        if ($pr.headRefName) {
            $prev = $byBranch["$($pr.headRefName)"]
            if (-not $prev -or ($mine -and -not $prev.Mine)) { $byBranch["$($pr.headRefName)"] = @{ Pr = [int]$pr.number; Mine = $mine } }
        }
        if (-not $mine) { continue }
        foreach ($ev in @($pr.timelineItems.nodes)) {
            if (-not $ev) { continue }
            if ($ev.commit -and $ev.commit.committedDate) { & $note ([datetime]$ev.commit.committedDate).ToUniversalTime() ([int]$pr.number) 'a commit' }
            elseif ($ev.createdAt) { & $note ([datetime]$ev.createdAt).ToUniversalTime() ([int]$pr.number) 'a force-push' }
        }
    }
    foreach ($run in @($Data.Runs | Where-Object { $_ -and $_.name -eq 'CI' -and $_.created_at })) {
        $at = ([datetime]$run.created_at).ToUniversalTime()
        $b = $byBranch["$($run.head_branch)"]
        if ($b -and $b.Mine) { & $note $at $b.Pr 'a CI run' }
        elseif (-not $b) { & $note $at 0 "a CI run on $($run.head_branch), whose PR wasn't read" }
    }
    return $latest
}

# What Get-SeatPushEvidence reads, from GitHub: the 100 newest-changed PRs and ci.yml's pull_request runs since
# $Since. $null when either can't be read, or there are more runs than 5 pages.
function Get-PushData([string] $Repo, [datetime] $Since) {
    $owner, $name = $Repo.Split('/', 2)
    $q = 'query($o: String!, $n: String!) { repository(owner: $o, name: $n) { pullRequests(first: 100, orderBy: {field: UPDATED_AT, direction: DESC}) { nodes { number body headRefName updatedAt timelineItems(last: 50, itemTypes: [PULL_REQUEST_COMMIT, HEAD_REF_FORCE_PUSHED_EVENT]) { nodes { __typename ... on PullRequestCommit { commit { committedDate } } ... on HeadRefForcePushedEvent { createdAt } } } } } } }'
    $file = [IO.Path]::GetTempFileName()
    $ErrorActionPreference = 'Continue'
    try {
        [IO.File]::WriteAllText($file, $q)
        $raw = & gh api graphql -F "query=@$file" -f "o=$owner" -f "n=$name" 2>$null
        if ($LASTEXITCODE -ne 0 -or -not $raw) { return $null }
        $prs = ($raw -join "`n" | ConvertFrom-Json).data.repository.pullRequests.nodes
        if ($null -eq $prs) { return $null }
        $runs = @()
        $created = $Since.ToUniversalTime().ToString('yyyy-MM-ddTHH:mm:ssZ')
        for ($page = 1; $page -le 5; $page++) {
            $r = & gh api "repos/$Repo/actions/workflows/ci.yml/runs?event=pull_request&per_page=100&page=$page&created=%3E%3D$created" 2>$null
            if ($LASTEXITCODE -ne 0 -or -not $r) { return $null }
            $j = $r -join "`n" | ConvertFrom-Json
            $runs += @($j.workflow_runs)
            if ($runs.Count -ge [int]$j.total_count) { return @{ Prs = @($prs); Runs = $runs } }
            if (@($j.workflow_runs).Count -eq 0) { return $null }
        }
        return $null
    } catch { return $null } finally { Remove-Item -Force -LiteralPath $file -ErrorAction SilentlyContinue }
}

# The seats whose PRs show $Seat at work (#1821): its own and, for dev1, the sub-agents' worktrees' (dev2, dev3)
# while those don't run as seats of their own (#1234: a sub-agent runs in dev1's window).
function Get-PushOwners([string] $Seat, [string[]] $RunningSeats) {
    if ($Seat -ne 'dev1') { return @($Seat) }
    return @(@('dev1') + @('dev2', 'dev3' | Where-Object { $_ -notin $RunningSeats }))
}

# Why a running seat that doesn't answer must not be restarted unattended now, or $null when it may
# (#1821). $Window is Find-SeatWindow's answer; $Wakes the unanswered wakes as UTC; $Push is
# Get-SeatPushEvidence's answer (Read = $false when GitHub couldn't be read); $BoardChange is 'none', a UTC
# time, or $null when the lead passed none.
$unresponsiveMinutes = 30
# The newest wake must be this recent: older wakes say nothing about now (a seat idle by design, review or qa,
# makes no pushes or board changes).
$unresponsiveFreshMinutes = 90
function Get-UnresponsiveRefusal([string] $Seat, $Window, [datetime[]] $Wakes, $Push, $BoardChange, [string[]] $HeavyHolder, $LastRestart, [datetime] $Now, [bool] $WorktreeExists = $true) {
    if ($Seat -eq 'lead') { return "the lead doesn't restart itself: the maintainer restarts the lead's window by hand" }
    if (-not $Window) { return "mailbot.$Seat isn't running as one start-fleet window: if it crashed or vanished, drop -Unresponsive" }
    $sorted = @($Wakes | Sort-Object)
    if ($sorted.Count -lt 2) { return "pass the times of at least 2 unanswered wakes with -WakeTimes" }
    if ($sorted[-1] -gt $Now) { return "a wake time ($($sorted[-1].ToString('yyyy-MM-dd HH:mm')) UTC) is in the future: give the times in UTC" }
    if (($Now - $sorted[-1]).TotalMinutes -gt $unresponsiveFreshMinutes) { return "the last wake ($($sorted[-1].ToString('yyyy-MM-dd HH:mm')) UTC) is over $unresponsiveFreshMinutes minutes old: wake mailbot.$Seat again now" }
    if (($sorted[-1] - $sorted[0]).TotalMinutes -lt $unresponsiveMinutes) { return "the first and last wakes must be at least $unresponsiveMinutes minutes apart: wake mailbot.$Seat again later" }
    $first = $sorted[0]
    if ($null -eq $BoardChange) { return "pass -LastBoardChange: the seat's last Synapse board change as dev_task_list shows it, in UTC, or 'none'" }
    if ($BoardChange -is [datetime] -and $BoardChange -gt $first) { return "mailbot.$Seat changed the board at $($BoardChange.ToString('HH:mm')) UTC, after the first wake ($($first.ToString('HH:mm'))): it's working" }
    if (-not $Push -or -not $Push.Read) { return "the seat's pushes couldn't all be read from GitHub, so it can't be shown idle" }
    if ($Push.At -and $Push.At -gt $first) { return "mailbot.$Seat may be working: $($Push.What) on #$($Push.Pr) at $($Push.At.ToString('HH:mm')) UTC, after the first wake ($($first.ToString('HH:mm'))): it's working" }
    if (@($HeavyHolder | Where-Object { $_ -in @($Seat, "mailbot.$Seat") }).Count -gt 0) { return "mailbot.$Seat holds the heavy-job mutex: its job may still be running" }
    if (-not $WorktreeExists) { return "mailbot.$Seat's worktree is gone: a new folder could stop at a prompt, so restart it with the maintainer present" }
    if ($LastRestart -and ($Now - $LastRestart).TotalMinutes -lt $unattendedMinutes) {
        return "mailbot.$Seat was restarted unattended at $($LastRestart.ToString('HH:mm')) UTC, and it's at most once an hour: put it in the report and alert the maintainer instead"
    }
    return $null
}

# A crashed seat's leftover start-fleet windows (PowerShell process IDs), from seat-memory.ps1's
# Test-StartFleetWindow. Only for a seat that isn't running: then no window of its holds a live claude.
function Find-LeftoverWindows($Processes, [string] $Seat) {
    return , @(@($Processes) | Where-Object {
            "$($_.Name)" -match '(?i)^(powershell|pwsh)(\.exe)?$' -and (Test-StartFleetWindow "$($_.CommandLine)" $Seat)
        } | ForEach-Object { [int]$_.ProcessId })
}

# The unattended-restart state file as a table of seat -> time, an empty table when there is no file, and
# $null when it can't be read (invalid JSON, empty, locked) after a warning (#1289). The caller decides what
# an unreadable file means; it must not mean "no restarts yet".
function Read-UnattendedState([string] $StateFile) {
    if (-not (Test-Path -LiteralPath $StateFile)) { return @{} }
    try {
        $raw = Get-Content -Raw -LiteralPath $StateFile
        if (-not "$raw".Trim()) { throw 'the file is empty' }
        $state = @{}
        foreach ($property in ($raw | ConvertFrom-Json).PSObject.Properties) { $state[$property.Name] = $property.Value }
        return $state
    } catch {
        if ($script:unattendedWarned) { return $null }
        $script:unattendedWarned = $true
        Write-Warning "start-fleet: the unattended-restart state file $StateFile can't be read ($($_.Exception.Message)); counting each seat as restarted when the file was last written, so no unattended restart happens until an hour after that; the next restart then replaces the file."
        return $null
    }
}

# When a seat was last restarted unattended, from the state file, as UTC, or $null. A file that can't be
# read counts as a restart when the file was last written: the one-restart-an-hour limit (#984) is kept, not reset,
# and it ends an hour later, when the restart's write replaces the file (#1289).
function Get-StateFileTime([string] $StateFile) {
    try { return (Get-Item -LiteralPath $StateFile -ErrorAction Stop).LastWriteTimeUtc } catch { return [datetime]::UtcNow }
}

function Get-LastUnattendedRestart([string] $StateFile, [string] $Seat) {
    $state = Read-UnattendedState $StateFile
    if ($null -eq $state) { return Get-StateFileTime $StateFile }
    $v = $state[$Seat]
    if (-not $v) { return $null }
    try { return ([datetime]$v).ToUniversalTime() } catch {
        Write-Warning "start-fleet: $Seat's time in $StateFile isn't a date ('$v'); counting it as a restart when the file was last written."
        return Get-StateFileTime $StateFile
    }
}

# Closes a window and everything in it with taskkill /T. Under Windows PowerShell 5.1 a native command's
# stderr (2>&1) is an error under Stop, so a window that's already closed would end -Restart half-way (#1289):
# the call runs under Continue, its output isn't read (it's localised) and its exit code doesn't matter. The
# caller checks the claude process itself.
function Stop-WindowTree([int] $ProcessId, [string] $Taskkill = 'taskkill.exe') {
    $ErrorActionPreference = 'Continue'
    $null = & $Taskkill /PID $ProcessId /T /F 2>&1
}

# The repository's top folder from the current folder, or $null outside one. `2>$null` under Stop is an
# error in 5.1, so the friendly "run this from inside the repository" never showed (#1289).
function Get-RepoTopLevel {
    $ErrorActionPreference = 'Continue'
    $top = & git rev-parse --show-toplevel 2>$null
    if ($LASTEXITCODE -ne 0 -or -not $top) { return $null }
    return "$top"
}

# The trusted copy of scripts/fleet (#2594). The seats' no-prompt script lines (seat-permissions.json) name a copy
# of origin/main's scripts/fleet in a folder outside every worktree, never the checkout's own: a seat that reviews
# or tests a PR has that branch checked out, and the branch's copy of ready.ps1, emu.ps1 or record-goldens.ps1
# would run with no prompt before anyone read the diff. The folder is MAILCRANE_TRUSTED_DIR, else
# %LOCALAPPDATA%\mailcrane\fleet-trusted; the scripts are in <folder>\scripts\fleet, so a script's own
# "..\.." still means a repository-shaped root. A branch can't write there; a merged PR reaches it at the next
# start or restart. A seat that wants a branch's own copy of a script runs it through the normal prompt.
# Get-TrustedFleetRoot, Assert-TrustedFolder and the trusted source tree dev-mail builds from (#2618).
. (Join-Path $PSScriptRoot 'trusted-src.ps1')

# Same path as branch-settings-check.ps1's Get-SeatLocalSourcePath, defined here because an older trusted checker (a restart
# whose refresh failed) lacks it (#2776).
function Get-SeatLocalCopyPath([string] $TrustedRoot, [string] $Seat) {
    return ([IO.Path]::GetFullPath($TrustedRoot).TrimEnd('\') + "-local\$Seat.settings.local.json")
}

# The folder the allow lines name: the copy's scripts\fleet, forward slashes.
function Get-TrustedFleetScripts([string] $TrustedRoot = (Get-TrustedFleetRoot)) {
    return ((Join-Path $TrustedRoot 'scripts\fleet') -replace '\\', '/')
}

# The folder the seats are told, or '' when it holds a space or a shell character (the allow lines are dropped then).
function Get-UsableTrustedScripts {
    $d = Get-TrustedFleetScripts
    if ($d -match '^[A-Za-z]:/' -and $d -notmatch '[\s"''`$;&|()*?]') { return $d }
    return ''
}

# Appended to an unattended seat's first prompt (#2770): nobody answers a permission prompt, so a fleet script called by
# a relative path or with a pipe after it is refused (heavy-guard.ps1) and would cost a wake-up. Review and QA only: a
# dev seat's own checkout is its own, and its scripts/fleet changes must run from its worktree, so it keeps the attended sentence.
function Get-UnattendedTrustedNote([string] $Seat, [string] $Trusted) {
    $note = " Unattended (#2770): nobody can answer a permission prompt, so call every fleet script from the trusted folder $Trusted as powershell -NoProfile -File $Trusted/<name>.ps1 <arguments>, typed out in full, with no pipe or other command after it (no | head, no | Select-Object: read the whole output). <trusted> in your role file means $Trusted."
    if ($Seat -in 'review', 'qa') { $note += " A relative scripts/fleet/<name>.ps1 is the pull request's own copy and is refused, and cargo, Gradle and heavy.ps1 are refused too: judge the branch from CI's results." }
    return $note
}

# Why review and QA can't start, or $null (#2621): with no usable trusted folder their guard asks for every fleet
# script (the checkout's scripts/fleet is the branch under review), so an unattended review or QA seat would wait on
# a prompt at its first wake-gate or emu.ps1 restore. A clear stop at the start beats a seat stuck on a prompt.
function Get-TrustedSeatRefusal([string[]] $Seats, [string] $Usable) {
    if ($Usable) { return $null }
    $blocked = @($Seats | Where-Object { $_ -in 'review', 'qa' })
    if ($blocked.Count -eq 0) { return $null }
    return "the trusted copy's folder ($(Get-TrustedFleetScripts)) holds a space or a shell character, and " +
        "mailbot.$($blocked -join ' and mailbot.') run fleet scripts only from it (#2621). Set MAILCRANE_TRUSTED_DIR " +
        'to a folder whose path has none (C:\mailcrane-trusted, say) and start again.'
}

# A folder rename that tries again for a few seconds (#2710 review): a running seat's guard hook holds a file in the trusted
# folder open for a moment, and Windows won't rename a folder while one is. Throws the last error if it never frees.
function Move-DirectoryRetry([string] $From, [string] $To, [int] $Tries = 20, [int] $WaitMs = 250) {
    for ($i = 1; ; $i++) {
        try { [IO.Directory]::Move($From, $To); return }   # a rename: Move-Item may copy part of a folder before it fails, and a second try then meets that part
        catch { if ($i -ge $Tries) { throw }; Start-Sleep -Milliseconds $WaitMs }
    }
}

# The full commit SHA of the remote-tracking origin/main, or '' when there is none (#2791). git looks a short name up in
# refs/heads before refs/remotes, so a local branch called 'origin/main' (any seat can make one; `gh pr checkout` of a
# PR whose head branch has that name does too) would win a plain "origin/main" lookup and feed the trusted copy. The full
# refs/remotes/origin/main name is matched as it stands, so no branch can shadow it. A start takes its one commit from
# Sync-FleetMain (#2809), which sets refs/remotes/origin/main to it.
function Get-RemoteMainSha([string] $Repo) {
    try {
        $sha = "$(& git -C $Repo rev-parse --verify --quiet 'refs/remotes/origin/main^{commit}' 2>$null)".Trim()
        if ($LASTEXITCODE -ne 0 -or $sha -cnotmatch '^[0-9a-f]{40}$') { return '' }
        return $sha
    } catch { return '' }
}

# Replaces the copy with $Ref's scripts/fleet. Refuses a folder inside the repository's checkout or one that is
# (or sits in) a link, since a link into a worktree is the same hole. It writes next to the copy and swaps, and
# marks the files read-only. Throws with a message; the caller decides whether that stops the fleet.
function Update-TrustedFleet([string] $Repo, [string] $TrustedRoot, [string] $Ref = 'refs/remotes/origin/main') {
    $full = [IO.Path]::GetFullPath($TrustedRoot).TrimEnd('\')
    Assert-TrustedFolder $full $Repo 'trusted copy'
    $env:GIT_NO_REPLACE_OBJECTS = '1'   # a refs/replace/<sha> would make git archive read another tree for the commit (#2888 review)
    $sha = "$(& git -C $Repo rev-parse --verify --quiet "$Ref^{commit}" 2>$null)".Trim()
    if ($LASTEXITCODE -ne 0 -or -not $sha) { throw "no $Ref to copy from" }
    $stage = "$full.new-$PID"
    if (Test-Path -LiteralPath $stage) { Remove-TrustedTree $stage }
    New-Item -ItemType Directory -Force -Path $stage | Out-Null
    try {
        $zip = Join-Path $stage 'fleet.zip'
        # #2779: qa/account.ps1 reads docs/dev-mail.md through "..\..\..", so the copy carries that one file too, from the
        # same commit (the test account of the local dev-mail server, not a secret). An older ref without it is still copied.
        $paths = @('scripts/fleet')
        $hasDoc = "$(& git -C $Repo rev-parse --verify --quiet "${sha}:docs/dev-mail.md" 2>$null)".Trim()
        if ($hasDoc) { $paths += 'docs/dev-mail.md' } else { Write-Warning "start-fleet: $Ref has no docs/dev-mail.md, so qa/account.ps1 won't find the dev-mail table in the trusted copy" }
        & git -C $Repo archive --format=zip -o $zip $sha @paths
        if ($LASTEXITCODE -ne 0) { throw "git archive of $Ref failed" }
        Expand-Archive -LiteralPath $zip -DestinationPath $stage -Force
        Remove-Item -LiteralPath $zip -Force
        if (-not (Test-TrustedCopyComplete $stage)) { throw "$Ref has no scripts/fleet with ready.ps1, emu.ps1, record-goldens.ps1, clear.ps1, heavy.ps1, lychee.toml, heavy-guard.ps1, close-guard.ps1, seat-permissions.json and branch-settings-check.ps1" }
        [IO.File]::WriteAllText((Join-Path $stage 'scripts\fleet\.trusted-copy'), "$sha`n", (New-Object Text.UTF8Encoding $false))
        # The copy in place is checked against what was just extracted from the commit, file by file (names and
        # contents, the marker included), so an edited, added or deleted file is replaced at every start and
        # restart, not only when the commit moves. An identical copy is left alone: nothing to swap, so two
        # restarts at once, or a seat running a script meanwhile, never meet a half-made copy.
        if ((Test-Path -LiteralPath $full) -and (Test-TrustedCopyComplete $full) -and ((Get-TreeFingerprint $full) -ceq (Get-TreeFingerprint $stage))) {
            Remove-TrustedTree $stage
            return $sha
        }
        foreach ($f in Get-ChildItem -LiteralPath $stage -Recurse -File) { $f.IsReadOnly = $true }
        # The old copy is renamed aside first and removed after the new one is in place, so the folder is missing
        # only for the instant of two renames.
        $old = "$full.old-$PID"
        if (Test-Path -LiteralPath $full) { Move-DirectoryRetry $full $old }
        try { Move-Item -LiteralPath $stage -Destination $full }
        catch { if (Test-Path -LiteralPath $old) { Move-Item -LiteralPath $old -Destination $full }; throw }
        if (Test-Path -LiteralPath $old) { try { Remove-TrustedTree $old } catch { Write-Warning "start-fleet: couldn't remove the old trusted copy $old ($($_.Exception.Message))" } }
    } catch {
        if (Test-Path -LiteralPath $stage) { Remove-TrustedTree $stage }
        throw
    }
    return $sha
}

# Main's commit, from the real remote and not from the shared .git (#2809). refs/remotes/origin/main, remote.origin.url and
# remote.origin.fetch sit in the .git every worktree shares, so a seat that can run git update-ref, git config or a fetch with
# its own refspec could plant a commit the trusted copy then takes as main. This fetches from one fixed URL (the repo the gh
# calls below use) into refs/fleet/main, a namespace only start-fleet writes, resolves that, and moves refs/remotes/origin/main
# to it, so the seats see the same main. The URL is never read from git config. The shared .git/config can't redirect the
# fetch: a repo-local url.<base>.insteadOf, http.*, core.sshCommand, core.gitProxy, credential.* or include setting is refused
# (the lead's own global and system config is theirs and is left alone). The commit returned is the one the remote reports
# (git ls-remote), and refs/fleet/main must equal it after the fetch, so a ref a seat wrote meanwhile is never taken. MAILCRANE_FLEET_MAIN_URL replaces the URL for tests: the
# lead's own environment, never a seat's. No credential goes in the URL (one with a user or password is refused), and
# nothing is logged beyond the URL. Returns the 40-hex commit, or $null with the reason printed and everything left as it was.
$script:FleetMainUrl = 'https://github.com/mailcrane/mailcrane.git'
# MAILCRANE_FLEET_MAIN_URL is for tests: it counts only when it is set for this process alone. One that is also in the User or
# Machine environment (setx, the system settings) reaches the lead's next shell from a seat's shell, so it is ignored with a
# warning; one that is used is announced every time (#2888 review).
# The value of a User or Machine environment variable ($null when unset); a function of its own so the test can answer without writing the registry.
function Get-PersistedEnvironmentVariable([string] $Name, [string] $Scope) { return [Environment]::GetEnvironmentVariable($Name, $Scope) }
function Get-FleetMainUrl {
    $o = $env:MAILCRANE_FLEET_MAIN_URL
    if (-not $o) { return $script:FleetMainUrl }
    foreach ($scope in 'User', 'Machine') {
        $persisted = $null
        try { $persisted = Get-PersistedEnvironmentVariable 'MAILCRANE_FLEET_MAIN_URL' $scope } catch { $persisted = $null }
        if ($persisted) {
            Write-Host "start-fleet: MAILCRANE_FLEET_MAIN_URL is also set in the $scope environment, so it is ignored and main comes from $($script:FleetMainUrl)." -ForegroundColor Yellow
            return $script:FleetMainUrl
        }
    }
    Write-Host 'start-fleet: MAILCRANE_FLEET_MAIN_URL (a test setting) replaces the main URL for this run.' -ForegroundColor Yellow
    return $o
}
function Sync-FleetMain([string] $Repo) {
    $url = Get-FleetMainUrl
    if ($url -match '^[a-z][a-z0-9+.-]*://[^/]*@') { Write-Host "start-fleet: the main URL carries a user or password, so it is refused; nothing was fetched." -ForegroundColor Red; return $null }
    $env:GIT_NO_REPLACE_OBJECTS = '1'
    # Every scope but the lead's own global and system files: local, worktree (.git/config.worktree, which --local doesn't read)
    # and command. A remote named after the URL is looked up before the URL (git ls-remote and fetch), so any remote.<name>.*
    # but remote.origin.* is refused too (#2888 review).
    $bad = @(& git -C $Repo config --show-scope --name-only --get-regexp '^(url\..*\.insteadof|http\..*|core\.(sshcommand|gitproxy)|credential\..*|include.*|remote\..+\..+)$' 2>$null | ForEach-Object {
        $p = "$_" -split "\s+", 2
        if ($p.Count -eq 2 -and $p[0] -cnotin 'global', 'system' -and $p[1] -cnotmatch '^remote\.origin\.') { $p[1] }
    })
    $cfgCode = $LASTEXITCODE
    if ($cfgCode -gt 1) { Write-Host "start-fleet: git config could not be read (exit $cfgCode; --show-scope needs git 2.26), so nothing was fetched from $url." -ForegroundColor Red; return $null }
    if ($bad.Count -gt 0) {
        Write-Host "start-fleet: the repository's own config sets $($bad -join ', '), which could redirect the fetch of $url, so nothing was fetched. Remove it (git config --local --unset-all <key>)." -ForegroundColor Red
        return $null
    }
    $keep = $env:GIT_TERMINAL_PROMPT; $env:GIT_TERMINAL_PROMPT = '0'
    $eapKept = $ErrorActionPreference; $ErrorActionPreference = 'Continue'   # git's stderr is not an error here, its exit code is
    try {
        # The pattern matches the tail of a ref name, so a pushed branch a/refs/heads/main is listed too: take the one line whose
        # ref is exactly refs/heads/main (#2888 review).
        $lines = @(& git -C $Repo ls-remote $url 'refs/heads/main' 2>$null | ForEach-Object { "$_" })
        $lsCode = $LASTEXITCODE
        $exact = @($lines | Where-Object { ($_ -split "\s+")[1] -ceq 'refs/heads/main' })
        $want = if ($exact.Count -eq 1) { ($exact[0] -split "\s+")[0] } else { '' }
        if ($lsCode -ne 0 -or $want -cnotmatch '^[0-9a-f]{40}$') { Write-Host "start-fleet: git ls-remote of main from $url failed, so the trusted copy is left as it is." -ForegroundColor Red; return $null }
        & git -C $Repo fetch --quiet --no-tags $url '+refs/heads/main:refs/fleet/main'
    } finally { $env:GIT_TERMINAL_PROMPT = $keep; $ErrorActionPreference = $eapKept }
    if ($LASTEXITCODE -ne 0) { Write-Host "start-fleet: git fetch of main from $url failed, so the trusted copy is left as it is." -ForegroundColor Red; return $null }
    $sha = "$(& git -C $Repo rev-parse --verify --quiet 'refs/fleet/main^{commit}' 2>$null)".Trim()
    if ($LASTEXITCODE -ne 0 -or $sha -cne $want) { Write-Host "start-fleet: main moved or refs/fleet/main changed during the fetch (the remote said $want), so the trusted copy is left as it is; run it again." -ForegroundColor Red; return $null }
    & git -C $Repo update-ref refs/remotes/origin/main $sha
    if ($LASTEXITCODE -ne 0) { Write-Host "start-fleet: couldn't move refs/remotes/origin/main to $sha, so the trusted copy is left as it is." -ForegroundColor Red; return $null }
    return $sha
}

# The files whose change a refresh or a restart speaks up about (#3258). A seat's allow, ask and deny lines are written
# into its settings when it starts, so it takes a changed list only from a restart. The guards are run from the trusted
# copy at every call (Add-Guard), so a refresh gives them to running seats at once.
$permissionFile = 'seat-permissions.json'
$guardFiles = 'heavy-guard.ps1', 'close-guard.ps1'
# Whether the permission list differs between the commit the trusted copy was built from (.trusted-copy) and $Want: the two
# commits are compared, so a change that was reverted in between doesn't count. When that can't be told (no usable
# .trusted-copy, or main was force-pushed) it says so and answers no: refusing then would refuse for good, and
# Get-CopyReplaced still names the file after the swap when its content changed.
function Test-PermissionsChanged([string] $Repo, [string] $TrustedRoot, [string] $Want) {
    $marker = Join-Path $TrustedRoot 'scripts\fleet\.trusted-copy'
    if (-not (Test-Path -LiteralPath (Split-Path $marker -Parent))) { return $false }   # no copy yet
    $old = try { "$(Get-Content -Raw -LiteralPath $marker -ErrorAction Stop)".Trim() } catch { '' }
    if ($old -cmatch '^[0-9a-f]{40}$') {
        $ErrorActionPreference = 'Continue'   # git's stderr is not an error here, its exit code is
        # --no-renames: a renamed file is listed under its old name too.
        $names = @(& git -C $Repo diff --name-only --no-renames $old $Want -- "scripts/fleet/$permissionFile" 2>$null)
        if ($LASTEXITCODE -eq 0) { return ($names.Count -gt 0) }
    }
    Write-Host "start-fleet: the trusted copy's commit can't be compared with origin/main, so whether $permissionFile changed isn't known; the copy is refreshed anyway." -ForegroundColor Yellow
    return $false
}

# The content of those files in the trusted copy, before and after a swap: Get-CopyReplaced names the ones that differ,
# whether main changed them or the copy itself had been edited. A file that wasn't there or can't be read isn't named.
function Get-CopyHashes([string] $TrustedRoot) {
    $hashes = @{}
    foreach ($n in @($permissionFile) + $guardFiles) {
        try { $hashes[$n] = (Get-FileHash -LiteralPath (Join-Path $TrustedRoot "scripts\fleet\$n") -Algorithm SHA256 -ErrorAction Stop).Hash } catch { }
    }
    return $hashes
}
function Get-CopyReplaced([hashtable] $Before, [string] $TrustedRoot) {
    $after = Get-CopyHashes $TrustedRoot
    foreach ($n in @($permissionFile) + $guardFiles) { if ($Before[$n] -and $Before[$n] -ne $after[$n]) { $n } }
}

# The line of a start or a -Restart that brings in a changed seat-permissions.json (#3258): it moves the copy's commit, so a
# later -RefreshTrusted has nothing left to refuse on. It names every seat that runs now, the one being restarted too, since the
# run can still stop before closing it. Nothing when no seat runs; $Processes $null: the list couldn't be read.
function Get-OldPermissionsLine([string[]] $Starting, $Processes) {
    $who = 'not known, the process list can''t be read'
    if ($null -ne $Processes) {
        $running = @(Get-SeatProcesses $Processes | ForEach-Object { $_.seat } | Sort-Object -Unique)
        if ($running.Count -eq 0) { return }
        $who = @($running | ForEach-Object { if ($Starting -contains $_) { "mailbot.$_ (being restarted)" } else { "mailbot.$_" } }) -join ', '
    }
    return "$permissionFile changed in the trusted copy: a seat that is running keeps its old permission lines until its own restart. Running now: $who."
}

# -RefreshTrusted (#2787): the trusted copy and the dev-mail source tree brought to $Ref, with no seat started or closed. Returns
# the exit code: 0 when both are at the commit, 1 when the ref isn't origin/main, the fetch failed,
# seat-permissions.json changed or a swap failed.
# A swap that fails leaves the old folder whole (Update-TrustedFleet and Update-TrustedSource rename it aside only
# when the new one is complete, and put it back if the second rename fails), so a seat that is running a script from
# it meanwhile never meets a half-made copy. If the old folder can't be moved because a file in it is open, that is
# reported and the old copy stays. The source tree's target\ folder is never touched, so a seat holding the heavy-job
# mutex doesn't block this. A running dev-mail is another matter: its server runs in the source tree, so that tree's
# swap fails while it runs (the message says to stop it and start it again), and one swapped between runs makes the
# keeper refuse its next run until dev-mail is started again. Running seats keep the settings and allow lines
# they were started with, so when seat-permissions.json changed since the copy's commit this refuses before it copies
# anything (#3258): a restart or a fleet start refreshes the copy itself. A changed guard is copied, and named.
# The commit is resolved once from refs/remotes/origin/main and passed to both refreshes: a local branch named
# origin/main would win a plain "origin/main" lookup (#2788 review).
function Invoke-RefreshTrusted([string] $Repo, [string] $TrustedRoot, [string] $Ref = 'origin/main', [bool] $Fetch = $true) {
    if ($Ref -cne 'origin/main') { Write-Host "start-fleet: -RefreshTrusted copies origin/main only, not '$Ref'." -ForegroundColor Red; return 1 }
    # With a fetch, main comes from the fixed URL (Sync-FleetMain, #2809) and refs/remotes/origin/main is reset to it.
    $want = $null
    if ($Fetch) {
        $want = Sync-FleetMain $Repo
        if (-not $want) { return 1 }
    } else {
        $want = "$(& git -C $Repo rev-parse --verify --quiet 'refs/remotes/origin/main^{commit}' 2>$null)".Trim()
    }
    if ($LASTEXITCODE -ne 0 -or $want -cnotmatch '^[0-9a-f]{40}$') { Write-Host 'start-fleet: no refs/remotes/origin/main to copy from, so the trusted copy is left as it is.' -ForegroundColor Red; return 1 }
    # The code that builds both trees is this checkout's own start-fleet.ps1 and trusted-src.ps1: when origin/main's differ
    # (a changed path list, say), the new emu.ps1 would refuse a tree built with the old one.
    & git -C $Repo diff --quiet $want -- scripts/fleet
    if ($LASTEXITCODE -ne 0) { Write-Host "start-fleet: this checkout's scripts/fleet differs from origin/main ($($want.Substring(0, 9))): update the checkout first (git pull --ff-only), then run -RefreshTrusted again. Nothing was changed." -ForegroundColor Red; return 1 }
    if (Test-PermissionsChanged $Repo $TrustedRoot $want) {
        Write-Host "start-fleet: $permissionFile changed since the trusted copy was made, and running seats take that only from a restart. Restart the seats that need it with -Restart <seat> -Confirm, or start the fleet, which refreshes the copy itself. Nothing was changed." -ForegroundColor Red
        return 1
    }
    $code = 0
    $copyStale = $false; $srcStale = $false
    $before = Get-CopyHashes $TrustedRoot
    try {
        $sha = Update-TrustedFleet $Repo $TrustedRoot $want
        Write-Host "start-fleet: trusted copy at $sha"
        $replaced = @(Get-CopyReplaced $before $TrustedRoot)
        $guards = @($replaced | Where-Object { $_ -ne $permissionFile })
        if ($guards.Count -gt 0) { Write-Host "start-fleet: guard changed: $($guards -join ', '). Running seats use the new one from their next call." -ForegroundColor Yellow }
        # Not refused above, so its commit wasn't known, or the copy's own file had been edited.
        if ($replaced -contains $permissionFile) { Write-Host "start-fleet: $permissionFile in the trusted copy differed from origin/main's and was replaced: restart each running seat (-Restart <seat> -Confirm), since it keeps the lines it started with." -ForegroundColor Yellow }
    } catch {
        $m = "$($_.Exception.Message)"
        $inUse = if ($m -match 'being used by another process') { ' (a file in it is open: a seat is running a script from it); the old copy is kept whole, try again in a minute' } else { '; the old copy is kept' }
        Write-Host "start-fleet: can't refresh the trusted copy ($m)$inUse." -ForegroundColor Red
        $code = 1
        $copyStale = $true
    }
    try {
        $srcSha = Update-TrustedSource $Repo (Get-TrustedSourceRoot $TrustedRoot) $want
        Write-Host "start-fleet: trusted source tree at $srcSha"
    } catch {
        $m = "$($_.Exception.Message)"
        $dm = if ($m -match 'in use') { ' A dev-mail is running from it: stop it (emu.ps1 dev-mail stop), run -RefreshTrusted again, then start dev-mail again.' } else { '' }
        Write-Host "start-fleet: can't refresh the trusted source tree for dev-mail ($m); the old tree is kept.$dm" -ForegroundColor Red
        $code = 1
        $srcStale = $true
    }
    if ($copyStale -and -not $srcStale) { Write-Host 'start-fleet: the copy of scripts/fleet is still at its old commit while the dev-mail source tree is at the new one; run -RefreshTrusted again to line them up.' -ForegroundColor Yellow }
    if ($srcStale -and -not $copyStale) { Write-Host 'start-fleet: the dev-mail source tree is still at its old commit while the copy of scripts/fleet is at the new one; run -RefreshTrusted again to line them up.' -ForegroundColor Yellow }
    return $code
}

# Every file under a folder as "relative path<TAB>SHA-256" lines, sorted: two trees with the same text are the same.
function Get-TreeFingerprint([string] $Root) {
    $base = (Resolve-Path -LiteralPath $Root).Path.TrimEnd('\')
    $lines = foreach ($f in Get-ChildItem -LiteralPath $base -Recurse -File -Force) {
        $rel = $f.FullName.Substring($base.Length + 1)
        "$rel`t$((Get-FileHash -LiteralPath $f.FullName -Algorithm SHA256).Hash)"
    }
    return (@($lines | Sort-Object -CaseSensitive) -join "`n")
}

# The scripts and the lychee config the allow lines name are all there (#2611 added clear.ps1, heavy.ps1, lychee.toml).
# -Restart is the fallback of a restart whose refresh failed (#2628 review): a copy made before #2611 has only the
# #2594 scripts, and a dead seat must still come back, so only those are needed; each later file missing is a
# warning (its allow line then names a file that isn't there, so that command fails rather than running branch code).
function Test-TrustedCopyComplete([string] $TrustedRoot, [switch] $Restart) {
    # #2710: the guards and the permission list are read from the copy too, no longer from the main checkout.
    $later = @('clear.ps1', 'heavy.ps1', 'lychee.toml', 'heavy-guard.ps1', 'close-guard.ps1', 'seat-permissions.json', 'branch-settings-check.ps1')
    foreach ($n in @('ready.ps1', 'emu.ps1', 'record-goldens.ps1') + $later) {
        if (Test-Path -LiteralPath (Join-Path $TrustedRoot "scripts\fleet\$n") -PathType Leaf) { continue }
        if (-not ($Restart -and $n -in $later)) { return $false }
        Write-Warning "start-fleet: the trusted copy has no $n (an older copy: #2611, #2710); a no-prompt line or guard then names a missing file, or the seat reads the main checkout's copy, until the copy is refreshed"
    }
    return $true
}

function Remove-TrustedTree([string] $Path) {
    foreach ($f in Get-ChildItem -LiteralPath $Path -Recurse -File -Force -ErrorAction SilentlyContinue) { $f.IsReadOnly = $false }
    Remove-Item -LiteralPath $Path -Recurse -Force
}

# The GitHub login gh is signed in as, or $null (same 5.1 reason as Get-RepoTopLevel).
function Get-GhLogin([string] $Gh = 'gh') {
    $ErrorActionPreference = 'Continue'
    $login = & $Gh api user --jq .login 2>$null
    if ($LASTEXITCODE -ne 0 -or -not $login) { return $null }
    return "$login".Trim()
}

# The seconds start-fleet watches a started seat (#1074): MAILCRANE_CONNECT_WAIT_SECONDS when it's a
# number from 1 to 200, else 90 (with a warning). 'Infinity' or 9e9 would never end the watch, and over
# 200 s the lead's 600 s tool timeout could cut the run short.
function Get-SeatWaitSeconds([string] $Value) {
    $n = 0.0
    if (-not $Value) { return 90.0 }
    if ([double]::TryParse($Value, [Globalization.NumberStyles]::Float, [Globalization.CultureInfo]::InvariantCulture, [ref] $n) -and $n -ge 1 -and $n -le 200) { return $n }
    Write-Warning "MAILCRANE_CONNECT_WAIT_SECONDS='$Value' isn't a number of seconds from 1 to 200: waiting 90 s."
    return 90.0
}

# The names the local bus lists online (#1164): GET http://127.0.0.1:<port>/api/status with X-Dev-Project and
# X-Dev-Key. The key is found as the Synapse client finds it (#2159, bus-client.ps1 Get-BusKey): the variable
# the registry binds (default SYNAPSE_KEY_MAILCRANE) from the environment, else from <home>/.env, <home> being
# the folder that holds $ConfigFile (by default $env:SYNAPSE_HOME, else ~/.synapse, as Invoke-Bus and the
# client use). The client fills that variable from the same file, so no shell sets it and
# there is no other copy. The key goes only into that header, in this process: never an argument, never
# output, and no message below holds it or the exception's text (which could echo a request). Throws a reason
# when the key, the bus or its answer is unusable.
. (Join-Path $PSScriptRoot 'bus-client.ps1')
function Get-BusOnline([string] $ConfigFile = (Join-Path $(if ($env:SYNAPSE_HOME) { $env:SYNAPSE_HOME } else { Join-Path ([Environment]::GetFolderPath('UserProfile')) '.synapse' }) 'synapse.config.json'),
    [string] $Project = 'mailcrane', [double] $TimeoutSeconds = 3) {
    $key = Get-BusKey (Split-Path -Parent $ConfigFile) 'mailbot.lead'
    if (-not $key) { throw "couldn't tell: no bus key in the environment or in $(Join-Path (Split-Path -Parent $ConfigFile) '.env')" }
    $port = 4560
    try {
        $cfgPort = (Get-Content -Raw -LiteralPath $ConfigFile -ErrorAction Stop | ConvertFrom-Json).server.port
        if ($cfgPort -and [int]$cfgPort -gt 0 -and [int]$cfgPort -lt 65536) { $port = [int]$cfgPort }
    } catch { }
    # The key goes only to a process that proves it is this install's bus, on the same connection that carries the
    # status call (#2169, bus-client.ps1 Invoke-BusKeyed: an HMAC under <home>/data/bus-secret; no key is sent for
    # the proof, and nothing reconnects after it).
    $answer = $null
    try {
        $answer = Invoke-BusKeyed (Split-Path -Parent $ConfigFile) '127.0.0.1' $port $key 'GET' 'status' $null $Project ([int][Math]::Ceiling($TimeoutSeconds * 1000))
    } catch {
        $msg = "$($_.Exception.Message)"
        if ($msg -match 'did not verify') { throw "the process on port $port failed the proof of bus" }
        if ($msg -match '^(bus proof failed|no bus secret)') { throw "the bus on port $port could not be proved (no answer, no bus secret in data\bus-secret, or a connection that did not stay open)" }
        if ($msg -match '^bus slow \((proof|call)') { throw "the bus on port $port took the connection but gave no answer within $TimeoutSeconds s (busy, not refused$(if ($Matches[1] -eq 'call') { '; the key was sent' }))" }
        if ($msg -match '^bus call failed') { throw "the bus on port $port was proved but the call failed after the key was sent ($($msg -replace '^bus call failed \(|\)$',''))" }
        if ($msg -match '^bus key') { throw "the bus key can't be sent: it is not a plain token" }
        if ($msg -match '^bus answered HTTP (\d+)') { throw "the bus on port $port answered HTTP $($Matches[1])" }
        throw "the bus on port $port did not answer"
    }
    if ($null -eq $answer -or $null -eq $answer.online) { throw "the bus on port $port gave no online list" }
    return @($answer.online | ForEach-Object { if ($_ -is [string]) { $_ } elseif ($_.name) { "$($_.name)" } else { "$_" } })
}

# Watches each of $Seats for $TimeoutSeconds after its launch (#1074) and says, per seat, whether its new
# Claude Code process (`-n mailbot.<seat>`, one whose pid isn't in $Before) came up and is still running
# at the end: 'up', 'never' (no new process seen), 'exited' (it came up and stopped), or 'unknown' (the
# last poll's process list couldn't be read, even after a retry a second later).
# With $Bus (#1164: returns the names the bus lists online, or throws a reason that never holds the key) 'up'
# also needs the bus to list mailbot.<seat> at some poll; a running seat it never lists is 'offbus'; when
# no poll could read the bus, a running seat is 'up-unchecked' (the process alone decides) and
# $result['_busWhy'] holds the last reason. $List gives the process list (or throws); $Wait sleeps and
# $Elapsed tells the seconds gone, swapped by the tests so they don't wait.
function Watch-SeatProcesses([string[]] $Seats, [int[]] $Before, [double] $TimeoutSeconds, [scriptblock] $List,
    [scriptblock] $Wait = { param($s) Start-Sleep -Milliseconds ([int]($s * 1000)) }, [scriptblock] $Elapsed = $null,
    [double] $PollSeconds = 5, [scriptblock] $Bus = $null) {
    if (-not $Elapsed) {
        $clock = [Diagnostics.Stopwatch]::StartNew()
        $Elapsed = { $clock.Elapsed.TotalSeconds }.GetNewClosure()
    }
    $seen = @{}
    $result = @{}
    foreach ($seat in $Seats) { $result[$seat] = 'unknown' }
    $onBus = @{}
    $busRead = $false
    $busWhy = ''
    $busStopped = $false
    while ($true) {
        $last = ((& $Elapsed) -ge $TimeoutSeconds)
        $procs = $null
        # One retry a second later: a single WMI hiccup isn't a seat's fault.
        foreach ($try in 1, 2) {
            try { $procs = @(& $List); break } catch { $procs = $null; if ($try -eq 1) { & $Wait 1 } }
        }
        $names = @()
        # Asked only while it can still tell something (#2169): never again after the process on the port failed the
        # proof of bus (a timeout or a refused connection is asked again), and not once every seat is listed.
        if ($Bus -and -not $busStopped) {
            try { $names = @(& $Bus); $busRead = $true }
            catch {
                $busWhy = "$($_.Exception.Message)"
                if ($busWhy -match 'failed the proof') { $busStopped = $true }
            }
        }

        foreach ($seat in $Seats) {
            # The last poll decides: a seat can't pass on an earlier sighting.
            if ($null -eq $procs) { if ($last) { $result[$seat] = 'unknown' }; continue }
            $new = @(Get-SeatProcesses $procs | Where-Object { $_.seat -eq $seat -and $Before -notcontains $_.pid })
            if ($new.Count -gt 0) {
                $seen[$seat] = $true
                # Only a listing taken while the seat's new process runs counts: a stale entry from an old session doesn't.
                if ($names -contains "mailbot.$seat") { $onBus["mailbot.$seat"] = $true }
                $result[$seat] = if (-not $Bus) { 'up' } elseif ($onBus["mailbot.$seat"]) { 'up' } elseif ($busRead) { 'offbus' } else { 'up-unchecked' }
            }
            elseif ($seen[$seat]) { $result[$seat] = 'exited' }
            else { $result[$seat] = 'never' }
        }
        if ($Bus -and -not $busStopped -and @($Seats | Where-Object { -not $onBus["mailbot.$_"] }).Count -eq 0) { $busStopped = $true }
        if ($last) { $result['_busWhy'] = $busWhy; return $result }
        & $Wait ([math]::Min($PollSeconds, [math]::Max(0.1, $TimeoutSeconds - (& $Elapsed))))
    }
}

function ConvertTo-UtcTimestamp($Value) {
    # pwsh's ConvertFrom-Json turns an ISO string into a [datetime] (local before 7.5): convert it, never re-read it as text.
    if ($Value -is [datetime]) { return $Value.ToUniversalTime() }
    $t = [datetime]::MinValue
    if ([datetime]::TryParse("$Value", [Globalization.CultureInfo]::InvariantCulture, [Globalization.DateTimeStyles]::AdjustToUniversal -bor [Globalization.DateTimeStyles]::AssumeUniversal, [ref] $t)) { return $t }
    return $null
}
# Does a line of $Lines (from index $From) hold an assistant entry stamped after $Launch? Lines that aren't JSON are skipped.
function Test-AssistantLineAfter([string[]] $Lines, [int] $From, [datetime] $Launch) {
    for ($i = $From; $i -lt $Lines.Count; $i++) {
        if ($Lines[$i] -notmatch '"type":\s*"assistant"') { continue }
        try { $o = $Lines[$i] | ConvertFrom-Json -ErrorAction Stop } catch { continue }
        if ($o.type -ne 'assistant' -or -not $o.timestamp) { continue }
        $t = ConvertTo-UtcTimestamp $o.timestamp
        if ($t -and $t -gt $Launch.ToUniversalTime()) { return $true }
    }
    return $false
}
# The *.jsonl file names in a seat's session folder, taken just before the seat is launched (#2773).
function Get-SessionSnapshot([string] $SessionDir) {
    if (-not $SessionDir -or -not (Test-Path -LiteralPath $SessionDir)) { return , @() }
    return , @(Get-ChildItem -LiteralPath $SessionDir -Filter '*.jsonl' -File | ForEach-Object { $_.Name })
}
# Does the session file carry the name $Name (its last custom-title entry, as Find-NamedSessions reads it)? A locked or
# missing file is not named.
function Test-SessionNamed([string] $Path, [string] $Name) {
    try {
        $last = Select-String -LiteralPath $Path -Pattern '"type":"custom-title"' -SimpleMatch | Select-Object -Last 1
        return [bool]($last -and $last.Line.Contains('"customTitle":' + (ConvertTo-Json $Name -Compress)))
    } catch { return $false }
}
# Has the seat in $SessionDir taken its first prompt (#2641)? True when a session file the seat owns holds an assistant
# entry whose timestamp is after $Launch. Owned (#2753): the resumed session's own <$OwnId>.jsonl ($OwnId is checked to
# be a GUID before it is joined into a path), or a file created at or after $Launch (a fresh start, or a resume that
# forks into a new file, writes one); another session's older file written to after the launch does not count.
# #2773: with no resume id, a seat that was started with $Snapshot (the folder's *.jsonl names from before the launch,
# Get-SessionSnapshot) and $SeatName ('mailbot.<seat>', the name its session carries, as Find-NamedSessions matches)
# counts only a file that is not in the snapshot and carries that name, so on a fresh start a second session started in
# the same folder during the wait (`-Restart lead` shares the repo root) is not taken for this seat's. Two new files with the name are
# ambiguous: not confirmed, with a warning once, and none is picked.
# #2785: with a resume id the same snapshot and name rule applies to every file but the resumed session's own
# <$OwnId>.jsonl, which always counts: a resume that forks into a new file counts only when that file is new, not in the
# snapshot, and carries the seat's name. Called without $Snapshot or $SeatName, a resume keeps the old rule (any file
# created after the launch counts).
# $State (#2754), a hashtable kept for one watch and emptied when the seat is launched again, makes each poll read only
# the bytes appended since the last: it holds each file's offset after its last complete line, and '_bytes', the total
# read. A file's first look reads its tail ($TailSizes, a bigger one when the small one holds no match: one large entry
# after the assistant's must not hide it; the first line of a cut tail is skipped); a file that shrank is looked at
# afresh. Without $State every call is a first look. Reads no content beyond two fields; nothing is printed.
function Test-SeatTookPrompt([string] $SessionDir, [datetime] $Launch, [string] $OwnId = '', [hashtable] $State = $null,
    [int[]] $TailSizes = @(262144, 16777216), [string[]] $Snapshot = $null, [string] $SeatName = '') {
    if (-not $SessionDir -or -not (Test-Path -LiteralPath $SessionDir)) { return $false }
    $ownName = if ($OwnId -match '^[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}$') { "$OwnId.jsonl" } else { '' }
    if ($null -eq $State) { $State = @{} }
    $launchUtc = $Launch.ToUniversalTime()
    $files = @(Get-ChildItem -LiteralPath $SessionDir -Filter '*.jsonl' -File | Where-Object {
        $_.LastWriteTimeUtc -ge $Launch -and (($ownName -and $_.Name -ieq $ownName) -or $_.CreationTimeUtc -ge $Launch)
    })
    if ($null -ne $Snapshot -and $SeatName) {
        # A file seen with the name keeps it for the watch ($State), so a poll never rereads a growing file to find it.
        $own = @($files | Where-Object { $ownName -and $_.Name -ieq $ownName })
        $named = @($files | Where-Object {
            if ($ownName -and $_.Name -ieq $ownName) { return $false }
            if ($Snapshot -contains $_.Name) { return $false }
            if ($State["named:$($_.FullName)"]) { return $true }
            $is = Test-SessionNamed $_.FullName $SeatName
            if ($is) { $State["named:$($_.FullName)"] = $true }
            $is
        })
        if ($named.Count -gt 1) {
            # Warned once per watch, with or without the resumed session's own file (#2792 review).
            if (-not $State['_ambiguous']) { $State['_ambiguous'] = $true; Write-Warning "start-fleet: $($named.Count) new session files named $SeatName appeared after the launch ($(($named | ForEach-Object { $_.Name }) -join ', ')); not confirming the start from any of them$(if ($own.Count) { ' but the resumed session''s own file' })" }
            if ($own.Count -eq 0) { return $false }
        }
        # Two or more new named files are ambiguous, but the resumed session's own file still decides (#2785).
        $files = if ($named.Count -gt 1) { @($own) } else { @($own) + @($named) }
    }
    foreach ($f in $files) {
        $rec = $State[$f.FullName]
        try {
            $fs = [IO.File]::Open($f.FullName, 'Open', 'Read', 'ReadWrite')
            try {
                $len = $fs.Length
                if ($null -ne $rec -and $len -ge $rec -and ($len - $rec) -le $TailSizes[-1]) {
                    # A later poll: only the appended bytes, from the offset after the last complete line.
                    $n = [int]($len - $rec)
                    if ($n -eq 0) { continue }
                    $null = $fs.Seek($rec, 'Begin')
                    $buf = New-Object byte[] $n
                    $got = 0
                    while ($got -lt $n) { $r = $fs.Read($buf, $got, $n - $got); if ($r -le 0) { break }; $got += $r }
                    $State['_bytes'] = [long]$State['_bytes'] + $got
                    $nl = [Array]::LastIndexOf($buf, [byte]10, $got - 1)
                    if ($nl -lt 0) { continue }   # no complete line yet: the half entry is read again with the rest
                    $text = [Text.Encoding]::UTF8.GetString($buf, 0, $nl + 1)
                    # The offset moves only past lines without a match, so a repeat call still finds it.
                    if (Test-AssistantLineAfter ($text -split "`n") 0 $Launch) { return $true }
                    $State[$f.FullName] = [long]($rec + $nl + 1)
                    continue
                }
            } finally { $fs.Dispose() }
        } catch { continue }
        # A first look (or a file that shrank): the tail, then a bigger one when it holds no match.
        foreach ($size in $TailSizes) {
            try {
                $fs = [IO.File]::Open($f.FullName, 'Open', 'Read', 'ReadWrite')
                try {
                    $len = $fs.Length
                    $n = [int][math]::Min($size, $len)
                    $null = $fs.Seek(-$n, 'End')
                    $buf = New-Object byte[] $n
                    $got = 0
                    while ($got -lt $n) { $r = $fs.Read($buf, $got, $n - $got); if ($r -le 0) { break }; $got += $r }
                    $State['_bytes'] = [long]$State['_bytes'] + $got
                    $text = [Text.Encoding]::UTF8.GetString($buf, 0, $got)
                    $nl = if ($got -gt 0) { [Array]::LastIndexOf($buf, [byte]10, $got - 1) } else { -1 }
                    $State[$f.FullName] = [long]($len - $got + $nl + 1)   # after the last complete line
                } finally { $fs.Dispose() }
            } catch { break }
            if (Test-AssistantLineAfter ($text -split "`n") $(if ($n -lt $len) { 1 } else { 0 }) $Launch) { return $true }
            if ($n -ge $len) { break }
        }
    }
    return $false
}

# After a -Restart watch (#2641): polls $Check (takes a seat, true once it took its first prompt) every
# $PollSeconds s for up to $Seconds, until every one of $Seats has. Returns the seats still missing, in order.
# One deadline for all seats, so two seats never double the wait. A check that throws counts as not yet.
# $Wait and $Elapsed are swapped by tests.
function Wait-SeatsTookPrompt([string[]] $Seats, [double] $Seconds, [scriptblock] $Check,
    [scriptblock] $Wait = { param($s) Start-Sleep -Milliseconds ([int]($s * 1000)) }, [scriptblock] $Elapsed = $null,
    [double] $PollSeconds = 5) {
    if (-not $Elapsed) {
        $clock = [Diagnostics.Stopwatch]::StartNew()
        $Elapsed = { $clock.Elapsed.TotalSeconds }.GetNewClosure()
    }
    $start = & $Elapsed
    $missing = @($Seats)
    while ($missing.Count -gt 0) {
        $missing = @($missing | Where-Object { $ok = $false; try { $ok = [bool](& $Check $_) } catch { }; -not $ok })
        $left = $Seconds - ((& $Elapsed) - $start)
        if ($missing.Count -eq 0 -or $left -le 0) { break }
        & $Wait ([math]::Min($PollSeconds, $left))
    }
    return , @($missing)
}

function Close-SeatWindowOnly([string] $Seat, [scriptblock] $List = { Get-FleetProcessList '' }, [scriptblock] $Stop = { param($w) Stop-WindowTree $w },
    [double] $WaitSeconds = 15) {
    # Closed only when no claude process of the seat is left: a window Find-SeatWindow can't identify (more or fewer
    # than one process, or an unknown parent) is "can't tell", not "already closed" (#2736 review).
    $win = Find-SeatWindow @(& $List) $Seat
    if ($win) { & $Stop $win.window }
    $deadline = (Get-Date).AddSeconds($WaitSeconds)
    while (@(Get-SeatProcesses @(& $List) | Where-Object { $_.seat -eq $Seat }).Count -gt 0 -and (Get-Date) -lt $deadline -and $win) { Start-Sleep -Milliseconds 500 }
    return @(Get-SeatProcesses @(& $List) | Where-Object { $_.seat -eq $Seat }).Count -eq 0
}
# Why the fresh-session retry must not close the seat now, or $null (#2736 review): it took its prompt after all, or it
# holds the heavy-job mutex (the same check the restart's own close makes).
function Get-FreshStartRefusal([string] $Seat, [string[]] $HeavyHolder, [bool] $TookPrompt) {
    if ($TookPrompt) { return "mailbot.$Seat took its first prompt after all; not replaced" }
    if (@($HeavyHolder | Where-Object { $_ -in @($Seat, "mailbot.$Seat") }).Count -gt 0) { return "mailbot.$Seat holds the heavy-job mutex; not closed" }
    return $null
}

# The watch the fresh-session retry (#2755) may use, in seconds, so that a whole restart ends within $Total s (a tool call
# is cut at 600 s). $Elapsed is the time since the script started; the retry still needs the close ($Close s at most) and
# the prompt wait ($Extra s). Returns at most $SeatWait, and 0 when under 5 s is left: then no fresh session is started.
function Get-RetryWatchSeconds([double] $Elapsed, [double] $SeatWait, [double] $Extra, [double] $Total = 560, [double] $Close = 15) {
    $room = $Total - $Elapsed - $Close - $Extra
    if ($room -lt 5) { return 0.0 }
    return [math]::Min($SeatWait, [math]::Floor($room))
}

# Whether the fresh-session retry (#2736) applies: an unattended restart that resumed a session, and this seat's
# resumed session is among those that never took their first prompt.
function Test-FreshStartRetryApplies([string[]] $Still, [bool] $IsUnattended, [string] $ResumeId, [string] $Seat) {
    return ($Still.Count -gt 0 -and $IsUnattended -and [bool]$ResumeId -and $Still -contains $Seat)
}

# The fresh-session retry (#2736, #2755, #2756), with its dependencies as scriptblocks so the tests run it with
# fakes: the refusal check, close the window, take a new process baseline, start the window with no --resume, watch
# the fresh process and the bus as the first launch is watched (#2755), then its first prompt. Returns Status:
#   'up'          it took its first prompt after all (nothing closed), or the fresh session came up and took its prompt
#   'up-unchecked' as 'up', but the bus couldn't be read (BusWhy says why)
#   'refused'     a refusal other than that (the heavy-job mutex): nothing closed
#   'not-closed'  the window couldn't be closed or identified: no fresh start
#   'exited' | 'offbus' | 'never' | 'unknown'  the watch's verdict on the fresh process
#   'no-baseline' the process list couldn't be read after the close: the fresh window is started, unwatched
#   'no-prompt'   the fresh session came up but never took its first prompt
# plus the new LaunchedAt and ResumeId ('' once a fresh start was made). $Say takes the text and a colour or ''.
# $HeavyHolder and $TookPrompt (the folder's tail check at the old launch time) feed Get-FreshStartRefusal; $Baseline
# returns the seat processes' pids or throws; $Watch takes those pids and returns Watch-SeatProcesses' table;
# $WaitPrompt takes the new launch time and returns the seats still missing.
function Invoke-FreshStartRetry([string] $Seat, [datetime] $LaunchedAt, [string] $ResumeId, [double] $SeatWait, [double] $ExtraWait,
    [scriptblock] $HeavyHolder, [scriptblock] $TookPrompt, [scriptblock] $Close, [scriptblock] $Baseline, [scriptblock] $Start,
    [scriptblock] $Watch, [scriptblock] $WaitPrompt, [scriptblock] $Now, [scriptblock] $Say) {
    $result = @{ Status = ''; LaunchedAt = $LaunchedAt; ResumeId = $ResumeId; BusWhy = '' }
    $whyNot = Get-FreshStartRefusal $Seat @(& $HeavyHolder) ([bool](& $TookPrompt $LaunchedAt))
    if ($whyNot) {
        & $Say "  $whyNot." 'Red'
        $result.Status = if ($whyNot -match 'took its first prompt') { 'up' } else { 'refused' }
        return [pscustomobject]$result
    }
    if (-not (& $Close $Seat)) {
        & $Say "  mailbot.${Seat}: its window couldn't be closed or identified, so no fresh session was started." 'Red'
        $result.Status = 'not-closed'
        return [pscustomobject]$result
    }
    $result.ResumeId = ''
    # The baseline is read after the close, so the closed claude's pid can't pass for the new one; read twice, as the first launch does.
    $before = $null
    foreach ($try in 1, 2) { try { $before = @(& $Baseline); break } catch { $before = $null; Start-Sleep -Seconds 1 } }
    $result.LaunchedAt = & $Now
    & $Start $Seat
    & $Say "RESTART: $Seat resumed session never took its first prompt; started a fresh session" 'Yellow'
    if ($null -eq $before) {
        & $Say "  mailbot.${Seat}: the process list couldn't be read, so the fresh session was started but is not being watched." 'Red'
        $result.Status = 'no-baseline'; return [pscustomobject]$result
    }
    & $Say "  watching the fresh session for $SeatWait s, then its first prompt for up to $ExtraWait s..." ''
    $w = & $Watch $before
    $result.Status = "$($w[$Seat])"
    $result.BusWhy = "$($w['_busWhy'])"
    if ($result.Status -in 'up', 'up-unchecked') {
        $again = @(& $WaitPrompt $result.LaunchedAt)
        if ($again.Count -gt 0) { $result.Status = 'no-prompt' }
    }
    return [pscustomobject]$result
}

# The worktrees the sub-agents work in (#1234): dev1's in dev2 and dev3, the lead's in spec, docs and
# coach. A normal start creates and wires the ones no seat of their own takes, with no window; -Restart
# brings back one seat and leaves the rest alone.
function Get-SubAgentWorktrees([string[]] $Started, [string] $Restart) {
    if ($Restart) { return , @() }
    return , @(@('dev2', 'dev3', 'spec', 'docs', 'coach') | Where-Object { $_ -notin $Started })
}

# The Synapse channels each seat hears (#1299), defined only here. Without --channels the client hears
# 'all', so a maintainer question in #lead reached every seat. The lead's sub-agent roles, when one is
# started as a seat of its own with -Seats, keep what their role reads: docs takes its screenshots from
# qa, the coach watches every channel. dev1 also hears dev2 and dev3, where its sub-agents work (#1234).
# A seat not listed (the spare dev seats dev2 and dev3) gets the dev list plus a channel of its own name.
# Direct messages, dev_wake and dev_sync_alert reach a seat whatever its list.
# Only the lead and coach list 'all'. For Synapse, 'all' in a list means every channel, so it isn't
# added to the others. A post in 'all' or a dev_msg_broadcast therefore reaches only those two live.
# Fleet-wide orders (a pause, DISK CRITICAL) go in 'alerts', which every list holds, as
# "FLEET: <order>" (#1333).
$seatChannels = @{
    lead   = 'all'
    dev1   = 'code,build,tasks,alerts,dev1,dev2,dev3'
    review = 'code,review,alerts'
    qa     = 'qa,build,alerts'
    docs   = 'code,build,tasks,alerts,qa,docs'
    spec   = 'tasks,alerts,spec'
    coach  = 'all'
}
function Get-SeatChannels([string] $Seat) {
    if ($seatChannels.ContainsKey($Seat)) { return $seatChannels[$Seat] }
    return "code,build,tasks,alerts,$Seat"
}

# The values dev_msg_history's `channel` takes (#1343): one per call, never a list. Add a channel here too when
# it is added to $seatChannels, or an unattended seat drops it (with a warning) from its prompt.
$historyChannels = @('code', 'build', 'qa', 'reports', 'tasks', 'alerts', 'lead', 'dev1', 'dev2', 'dev3', 'review', 'windows', 'coach', 'spec', 'docs', 'all', 'direct')

# Appended to an unattended seat's /loop prompt, so every wake-up carries it (#984, #1343): the seat reads
# history for its own channels (Get-SeatChannels) and its direct messages, one call each, and never without a
# channel, which would return every channel. Only the lead and coach, whose list is 'all', read everything.
# A channel outside the tool's enum is dropped with a warning, never put in the prompt.
function Get-UnattendedNote {
    [CmdletBinding()]
    param([string] $Seat)
    $head = ' Unattended restart (#984): this window has no live Synapse channel, so at every wake-up read dev_msg_history'
    $tail = ' Keep a wake-up scheduled at most 600 s apart.'
    $since = 'each time with since set to your last wake-up as a UTC ISO 8601 time (for example 2026-12-24T22:00:00Z), compact: true and limit: 200 (on your first wake-up, with no last wake-up, read the last 20 messages instead: limit: 20 and no since). When a call returns a full 200, read again with since set to the time of the last message you got, until one returns fewer.'
    $list = Get-SeatChannels $Seat
    if ($list -eq 'all') {
        return "$head by calling dev_msg_history with no channel argument (never the value all, which returns only the all channel), $since$tail"
    }
    $names = @()
    foreach ($c in ($list -split ',')) {
        if ($historyChannels -contains $c -and $c -ne 'all') { $names += $c }
        else { Write-Warning "seat $Seat lists channel '$c', which dev_msg_history doesn't take: left out of its unattended prompt" }
    }
    $names += 'direct'
    $calls = ($names | ForEach-Object { "channel: $_" }) -join ', '
    return "$head once for each of these, one call per channel (${calls}), $since Never call it without a channel (that returns every channel).$tail"
}

# A seat's own MCP config (#1299), passed with --strict-mcp-config. The project's .mcp.json stays as it
# is, so claude started by hand still hears every channel.
function Get-SeatMcpPath([string] $Seat, [string] $Base = $env:LOCALAPPDATA) {
    return Join-Path $Base "mailcrane\mcp-$Seat.json"
}

# A seat's MCP config as JSON: only the synapse server of $ProjectMcp (other servers are left out), with
# any --channels it already passes dropped and the seat's --channels appended. The client reads the
# first --channels it's given, so an old one would win. Throws a message for start-fleet to show when
# the file is missing, unreadable or has no synapse server.
function Get-SeatMcpConfig([string] $Seat, [string] $ProjectMcp) {
    if (-not ($ProjectMcp -and (Test-Path -LiteralPath $ProjectMcp))) {
        throw "$ProjectMcp is missing, so no seat can reach Synapse. Run 'synapse add-project' for this repository first."
    }
    try {
        # UTF-8, as Get-SeatSettings reads its files.
        $json = Get-Content -Raw -Encoding UTF8 -LiteralPath $ProjectMcp | ConvertFrom-Json
    } catch {
        throw "can't read $ProjectMcp ($($_.Exception.Message))."
    }
    $server = $null
    if ($json -and $json.mcpServers) { $server = $json.mcpServers.synapse }
    if (-not $server) { throw "$ProjectMcp has no synapse server under mcpServers. Run 'synapse add-project' for this repository first." }
    $copy = [ordered]@{}
    foreach ($p in $server.PSObject.Properties) { $copy[$p.Name] = $p.Value }
    $kept = @()
    $old = @($server.args | Where-Object { $null -ne $_ })
    for ($i = 0; $i -lt $old.Count; $i++) {
        if ($old[$i] -eq '--channels') { $i++; continue }
        if ("$($old[$i])".StartsWith('--channels=')) { continue }
        $kept += $old[$i]
    }
    $copy['args'] = @($kept + @('--channels', (Get-SeatChannels $Seat)))
    return ConvertTo-Json -InputObject ([ordered]@{ mcpServers = [ordered]@{ synapse = $copy } }) -Depth 10
}

# Memory gate (#2013): a seat started with under 4 GB of memory free is killed by the low-memory guard (QA's
# tunnel and the lead's watchers went down 4 times on 11 Dec). Returns the refusal text, or $null when the
# start may go ahead: -Force, or no reading. The free memory in MB is -FreeMB, or (tests) the number in
# MAILCRANE_START_FREE_MB, or what the OS reports.
$MinStartFreeMB = 4096
# The free memory in MB: -FreeMB, or MAILCRANE_START_FREE_MB, or what the OS reports. -1 when unknown (a reading
# of 0 or none is unknown, never a refusal, #1636).
function Get-StartFreeMB([double] $FreeMB = -1) {
    if ($FreeMB -lt 0 -and $env:MAILCRANE_START_FREE_MB) { $FreeMB = [double]$env:MAILCRANE_START_FREE_MB }
    if ($FreeMB -lt 0) {
        # Available memory (free plus the standby cache Windows reclaims at once, as heavy.ps1 counts it, #763).
        try { $FreeMB = [double](Get-CimInstance Win32_PerfFormattedData_PerfOS_Memory).AvailableMBytes } catch { return -1 }
        if ($FreeMB -le 0) { return -1 }
    }
    return $FreeMB
}
function Get-MemoryRefusal([double] $FreeMB = -1, [bool] $ForceStart = $false) {
    if ($ForceStart) { return $null }
    $FreeMB = Get-StartFreeMB $FreeMB
    if ($FreeMB -lt 0) { return $null }
    if ($FreeMB -ge $MinStartFreeMB) { return $null }
    return ('only {0:n0} MB of memory free, under {1:n0} MB: a seat started now is likely to be killed. Free memory (stop idle Gradle daemons, close apps) or add -Force.' -f $FreeMB, $MinStartFreeMB)
}

# #2300: -Force leaves a trace only when it is what lets a start through: memory known and under the minimum.
# One line, "<UTC time> <seat list> <free MB>", in the main checkout's .worktrees/start-fleet-force.log
# ($env:MAILCRANE_START_FORCE_LOG swaps the file), which retro.ps1 and the daily report count. A failed write
# never blocks the start. Capped at 1000 lines, as the prepush log is.
. (Join-Path $PSScriptRoot 'escape-hatches.ps1')
function Add-StartForceLog([string[]] $SeatList, [double] $FreeMB = -1, [string] $LogFile = '') {
    try {
        $free = Get-StartFreeMB $FreeMB
        if ($free -lt 0 -or $free -ge $MinStartFreeMB) { return $false }
        $log = if ($LogFile) { $LogFile } else { Get-StartForceLogPath }
        if (-not $log) { return $false }
        $names = [regex]::Replace((@($SeatList) -join ','), '[^A-Za-z0-9,._-]', '_')
        New-Item -ItemType Directory -Force -Path (Split-Path -Parent $log) | Out-Null
        [IO.File]::AppendAllText($log, "$([datetime]::UtcNow.ToString('yyyy-MM-ddTHH:mm:ssZ')) $names $([int][math]::Round($free))`n")
        $all = @(Get-Content -LiteralPath $log)
        if ($all.Count -gt 1000) { [IO.File]::WriteAllText($log, ((@($all | Select-Object -Last 1000)) -join "`n") + "`n") }
        return $true
    } catch { return $false }
}

if ($env:START_FLEET_LIB -eq '1') { return }

# --- Checks ------------------------------------------------------------------

$root = Get-RepoTopLevel
if (-not $root) { Stop-Fleet 'run this from inside the mailcrane repository.' }
$root = $root -replace '/', '\'
$common = (& git -C $root rev-parse --path-format=absolute --git-common-dir) -replace '/', '\'
if ((Split-Path $common -Parent) -ne $root) { Stop-Fleet "run this from the main checkout ($((Split-Path $common -Parent))), not a worktree." }

# -RefreshTrusted (#2787) runs alone, before anything is read, written or closed.
if ($RefreshTrusted) {
    $with = @(if ($Restart) { '-Restart' }; if ($PSBoundParameters.ContainsKey('Seats')) { '-Seats' }; if ($DryRun) { '-DryRun' }; if ($Unattended) { '-Unattended' }; if ($Confirm) { '-Confirm' })
    if ($with.Count -gt 0) { Stop-Fleet "-RefreshTrusted runs alone (it starts and closes no seat); drop $($with -join ', ')." }
    exit (Invoke-RefreshTrusted $root (Get-TrustedFleetRoot))
}

# 'powershell -File' passes '-Seats a,b' as one string; split it. Seat names
# are the Synapse identity and window name, so use them lower-cased, once each:
# 'Dev1' would be a different identity, and 'dev1,dev1' two windows sharing
# one worktree.
$Seats = @($Seats | ForEach-Object { $_ -split ',' } | ForEach-Object { $_.Trim().ToLowerInvariant() } | Where-Object { $_ } | Select-Object -Unique)
if ($Seats.Count -eq 0) { Stop-Fleet "no seats given. Seats: $($roles.Keys -join ', ')." }

foreach ($s in $Seats) {
    if (-not $roles.ContainsKey($s)) { Stop-Fleet "unknown seat '$s'. Seats: $($roles.Keys -join ', ')." }
}

# Not for -Restart: bringing a dead seat back must work when memory is short (it can't pass -Force unattended).
# One reading serves the gate and, further down, the -Force log line (#2300).
$startFreeMB = if ($Restart) { -1 } else { Get-StartFreeMB }
$memoryRefusal = if ($Restart) { $null } else { Get-MemoryRefusal $startFreeMB $Force.IsPresent }
if ($memoryRefusal) { Stop-Fleet $memoryRefusal }

$wiring = @('.mcp.json', '.synapse\config.json', '.claude\settings.local.json')
foreach ($f in $wiring) {
    if (-not (Test-Path (Join-Path $root $f))) { Stop-Fleet "$f is missing. Run 'synapse add-project' for this repository first." }
}

# The main checkout's settings for a worktree, minus Synapse's own hooks: the Synapse registry binds the project to the
# main checkout only, so they always refuse in a worktree and just print noise. Other hooks, the MCP server and env stay.
# Read and checked here, before any window opens. Per seat (#1274): a seat's "denyExcept" changes only its own copy.
function Get-WorktreeSettings([string] $Path, [string] $Seat) {
    try { $settings = Get-Content -Raw -Encoding UTF8 $Path | ConvertFrom-Json } catch { $settings = $null }
    if ($null -eq $settings -or $settings -isnot [System.Management.Automation.PSCustomObject]) {
        Stop-Fleet ".claude\settings.local.json isn't a JSON object. Run 'synapse add-project' for this repository again."
    }
    $hooks = $settings.PSObject.Properties['hooks']
    if ($hooks -and $hooks.Value -is [System.Management.Automation.PSCustomObject]) {
        foreach ($event in @($hooks.Value.PSObject.Properties.Name)) {
            $groups = @(foreach ($group in @($hooks.Value.$event)) {
                $kept = @(@($group.hooks) | Where-Object {
                    $_ -and -not (((@($_.command) + @($_.args)) -join ' ') -match '[\\/]\.synapse[\\/]app[\\/]hooks[\\/]')
                })
                if ($kept.Count -gt 0) { $group.hooks = $kept; $group }
            })
            if ($groups.Count -gt 0) { $hooks.Value.$event = $groups } else { $hooks.Value.PSObject.Properties.Remove($event) }
        }
        if (@($hooks.Value.PSObject.Properties).Count -eq 0) { $settings.PSObject.Properties.Remove('hooks') }
    }
    # Before the guards go in: they run the trusted copy's scripts, which this would otherwise take for the checkout's.
    if ($Seat -in 'review', 'qa') {
        $usable = Get-UsableTrustedScripts
        $relDropped = Remove-RelativeFleetAllow $settings $Seat $usable
        # Write-Host, not Write-Warning: the caller silences warnings (3>$null) for every seat after the first, and these are per seat.
        if ($relDropped -gt 0) { Write-Host "start-fleet: dropped $relDropped copied allow line(s) that could run the checkout's scripts/fleet from mailbot.$Seat's settings; it runs the trusted copy only (#2711): $($script:droppedFleetLines -join '  ')" -ForegroundColor Yellow }
        foreach ($c in Get-RelativeFleetCommand $settings $usable -Remove) { Write-Host "start-fleet: dropped from mailbot.$Seat's copied settings, it names the checkout's scripts/fleet (#2711): $c" -ForegroundColor Yellow }
    }
    # The guards and the list come from the trusted copy of origin/main (#2710), never from the main checkout, which
    # can sit on any branch: a branch's guard would decide what review and QA may run.
    Add-Guard $settings 'heavy-guard.ps1' (Get-SeatScriptFolder 'heavy-guard.ps1' $Seat)
    Add-Guard $settings 'close-guard.ps1' (Get-SeatScriptFolder 'close-guard.ps1' $Seat)
    # Review and QA run the PR branch, whose own .claude/settings.json Claude Code reads too (#2771): restored from main's before each call.
    if ($Seat -in 'review', 'qa') {
        $checkFolder = Get-BranchCheckFolder $Seat
        # Every tool, not only the shell: the branch's allow lines and defaultMode apply to Edit, Write and MCP calls too.
        Add-Guard $settings 'branch-settings-check.ps1' $checkFolder '*'
    }
    $listFolder = Get-SeatScriptFolder 'seat-permissions.json' $Seat
    Add-SeatPermissions $settings ((Join-Path $listFolder 'seat-permissions.json') -replace '/', '\') $Seat (Get-TrustedFleetScripts) $Unattended
    return ($settings | ConvertTo-Json -Depth 32)
}

# The folder a seat's guard or permission list is read from (#2710): the trusted copy's scripts\fleet (forward
# slashes) when it holds the file, else the main checkout's with a warning. A space in the trusted path doesn't matter
# here (the hook quotes it and the list is only read), unlike for the allow lines (Get-UsableTrustedScripts). Review
# and QA never get the checkout's copy, which is the branch under review: a start that includes them stops instead.
function Get-SeatScriptFolder([string] $Name, [string] $Seat = '') {
    $t = Get-TrustedFleetScripts
    if (Test-Path -LiteralPath (Join-Path $t $Name) -PathType Leaf) { return $t }
    if ($Seat -in 'review', 'qa' -and $Seat -in @($script:Seats)) {
        Stop-Fleet "the trusted copy has no $Name ($t), and mailbot.$Seat reads its guards and permission list only from it, never from the main checkout's branch (#2710). Start again once the copy is refreshed (a start from a fetched origin/main does it)."
    }
    Write-Warning "start-fleet: the trusted copy has no $Name ($t), so $Name is read from the main checkout (a branch's copy, not origin/main's)"
    return ((Join-Path $root 'scripts\fleet') -replace '\\', '/')
}

# Where branch-settings-check.ps1 is read from (#2771): the trusted copy only, never the main checkout (a branch's copy would
# decide what review and QA may run). A start and a -Restart both stop when the copy lacks it (Get-SeatScriptFolder), before
# anything is closed: a seat restarted without it would come back with its hook blocking every call while the restart
# reported success, and its worktree would still hold the last PR's hooks.
function Get-BranchCheckFolder([string] $Seat) {
    return (Get-SeatScriptFolder 'branch-settings-check.ps1' $Seat)
}
# The fleet's guards as PreToolUse hooks, in the seats' local settings only, so the fleet's rules never
# bind other contributors: heavy-guard.ps1 (#602, heavy jobs only through heavy.ps1) and close-guard.ps1
# (#716, issues closed only through close-issue.ps1). Each runs the copy in $Folder: the trusted copy of
# origin/main (#2710), or the main checkout's only as Get-SeatScriptFolder's fallback.
function Add-Guard($Settings, [string] $Script, [string] $Folder, [string] $Matcher = 'Bash|PowerShell') {
    $guard = "$($Folder -replace '\\', '/')/$Script"
    # The line is read by a shell and by PowerShell: a path with one of these would be changed by either.
    if ($guard -match '[$`"]') { Stop-Fleet "the guard's path ($guard) holds a dollar sign, a backtick or a double quote, so its hook can't be written safely. Set MAILCRANE_TRUSTED_DIR to a folder whose path has none." }
    $guard = $guard -replace "'", "''"
    # Fails closed (#2710 review): a guard file missing (the trusted folder is renamed away for an instant at a swap)
    # makes the hook exit 2, which blocks the command; -File would exit 1, which Claude Code lets through. The guard's
    # own exit code is passed on. Only a missing guard blocks: a guard that fails some other way (a syntax error, or a command
    # inside it that doesn't exist, which throws the same exception) exits 1 as before. The exception's CommandName tells
    # the two apart, not Test-Path: in the gap between a swap's renames the call can fail and the new file be in place a moment later.
    # Exiting 1 there means a bad merge can't lock every seat out of the commands it would need to repair it.
    # #2789: a missing guard is tried again every 250 ms, 12 times, before it blocks: the swap's gap between its two renames lasts
    # a few milliseconds, so a seat's call waits for it instead of being refused. A guard that stays missing still exits 2.
    # No `$` in the line, so a shell doesn't expand it: the exception and the exit code are read through Get-Variable.
    $hook = [pscustomobject]@{
        type    = 'command'
        command = "powershell.exe -NoProfile -ExecutionPolicy Bypass -Command `"1..12 | ForEach-Object { try { & '$guard'; exit [int](Get-Variable LASTEXITCODE -ValueOnly -ErrorAction SilentlyContinue) } catch [System.Management.Automation.CommandNotFoundException] { if ((Get-Variable _ -ValueOnly).Exception.CommandName -eq '$guard') { Start-Sleep -Milliseconds 250 } else { throw } } catch { exit 1 } }; exit 2`""
    }
    $group = [pscustomobject]@{ matcher = $Matcher; hooks = @($hook) }
    if (-not $Settings.PSObject.Properties['hooks']) {
        $Settings | Add-Member -NotePropertyName hooks -NotePropertyValue ([pscustomobject]@{})
    } elseif ($null -eq $Settings.hooks) {
        $Settings.hooks = [pscustomobject]@{}
    } elseif ($Settings.hooks -isnot [pscustomobject]) {
        Stop-Fleet "the settings' `"hooks`" is not an object; fix .claude\settings.local.json and start again"
    }
    $hooks = $Settings.hooks
    $existing = if ($hooks.PSObject.Properties['PreToolUse']) { @($hooks.PreToolUse) } else { @() }
    # Never twice, if the main checkout's own settings already have it.
    $pattern = [regex]::Escape($Script)
    $others = @($existing | Where-Object { -not ((@($_.hooks) | ForEach-Object { $_.command }) -join ' ' -match $pattern) })
    $value = @($others) + @($group)
    if ($hooks.PSObject.Properties['PreToolUse']) { $hooks.PreToolUse = $value }
    else { $hooks | Add-Member -NotePropertyName PreToolUse -NotePropertyValue $value }
}
foreach ($tool in @('claude', 'gh', 'git')) {
    if (-not (Get-Command $tool -ErrorAction SilentlyContinue)) { Stop-Fleet "'$tool' is not on PATH." }
}

$login = Get-GhLogin
if (-not $login) { Stop-Fleet "gh isn't signed in. Run 'gh auth login' first." }
Write-Host "Fleet will act on GitHub as $login."

# One compiler cache for every seat (#531), so a new worktree doesn't rebuild
# every dependency. Only when sccache is installed; otherwise nothing changes.
$sccacheDir = Join-Path $root '.worktrees\sccache'
$useSccache = [bool] (Get-Command sccache -ErrorAction SilentlyContinue)
if ($useSccache) {
    Write-Host "Seats will share sccache in $sccacheDir (up to 8G)."
} else {
    Write-Host 'sccache is not installed, so each seat builds its own dependencies. To share them: cargo install sccache --locked'
}

# The prepush check as a git pre-push hook (#596). Worktrees share the main
# checkout's hooks, so one hook covers every seat; it runs the pushing
# worktree's own scripts/fleet/prepush.sh. A hook that isn't ours is never
# overwritten.
$hookMarker = '# mailcrane-fleet-prepush (#596)'
$hookText = @"
#!/bin/sh
${hookMarker}: installed by scripts/fleet/start-fleet.ps1.
# Runs the fleet's formatting check (ktlint on changed Kotlin, cargo fmt) before every push.
root=`$(git rev-parse --show-toplevel)
script="`$root/scripts/fleet/prepush.sh"
# A branch from before the script existed has nothing to run.
[ -f "`$script" ] || exit 0
# It tells prepush.sh it's the hook, which then reads the pushed refs on stdin in full (#1146). Not through
# git's arguments: a branch from before #1146 has a prepush.sh that would take them for its base.
MAILCRANE_PREPUSH_HOOK=1 exec sh "`$script"
"@
$hookPath = Join-Path (& git -C $root rev-parse --path-format=absolute --git-common-dir) 'hooks\pre-push'
$hookState = if (-not (Test-Path $hookPath)) {
    'install'
} elseif ((Get-Content -Raw $hookPath) -like "*$hookMarker*") {
    'ours'
} else {
    'foreign'
}

# --- Restart one seat (#723) ---------------------------------------------------

$restartWindow = $null
$resumeId = ''
$unattendedState = Join-Path $root '.worktrees\unattended-restarts.json'
if ($Unattended -and -not $Restart) { Stop-Fleet '-Unattended goes with -Restart <seat> (#984).' }
if ($Unresponsive -and -not $Unattended) { Stop-Fleet '-Unresponsive goes with -Restart <seat> -Unattended (#1821).' }
if (-not $Unresponsive -and ($WakeTimes.Count -gt 0 -or $LastBoardChange)) { Stop-Fleet '-WakeTimes and -LastBoardChange go with -Unresponsive (#1821).' }
# The Synapse identity and window name, as -Seats uses them: 'Dev1' would be another identity.
if ($Restart) { $Restart = $Restart.Trim().ToLowerInvariant() }
$leftover = @()
$isUnattended = $false
function Get-SeatSettingsFile([string] $Seat) { return Join-Path $root ".worktrees\seat-$Seat.settings.json" }
# The project's MCP servers (synapse) and its plugin settings, for every seat (#1099 review).
$projectMcp = Join-Path $root '.mcp.json'
$projectSettings = @((Join-Path $root '.claude\settings.json'), (Join-Path $root '.claude\settings.local.json'))
# Each seat gets its own copy of the synapse server with its --channels (#1299): read and checked here,
# before any window is closed or opened.
if (-not $env:LOCALAPPDATA) { Stop-Fleet 'LOCALAPPDATA is not set, so there is nowhere to write the seats'' MCP configs (#1299).' }
try { $null = Get-SeatMcpConfig 'lead' $projectMcp } catch { Stop-Fleet $_.Exception.Message }
# Seats get only the synapse server: say which other servers in .mcp.json they go without.
try {
    $others = @((Get-Content -Raw -Encoding UTF8 -LiteralPath $projectMcp | ConvertFrom-Json).mcpServers.PSObject.Properties |
        ForEach-Object { $_.Name } | Where-Object { $_ -ne 'synapse' })
    if ($others.Count -gt 0) { Write-Warning "start-fleet: seats get only the synapse server; left out of .mcp.json: $($others -join ', ')" }
} catch { }
if ($Restart -and $Unattended) {
    if (-not $roles.ContainsKey($Restart)) { Stop-Fleet "unknown seat '$Restart'." }
    $Seats = @($Restart)
    $env:MAILCRANE_SEAT_MEMORY_LIB = '1'
    . (Join-Path $PSScriptRoot 'seat-memory.ps1')
    Remove-Item Env:MAILCRANE_SEAT_MEMORY_LIB
    $procs = Get-FleetProcessList ''
    $running = (Get-MissingSeats $procs @($Restart)).Count -eq 0
    $seatDir = if ($Restart -eq 'lead') { $root } else { Join-Path $root ".worktrees\$Restart" }
    $lastRestart = Get-LastUnattendedRestart $unattendedState $Restart
    if ($Unresponsive) {
        # A running seat that doesn't answer (#1821): its window is closed like -Restart's, after the checks.
        $wakes = @()
        foreach ($t in @($WakeTimes | ForEach-Object { "$_" -split ',' } | Where-Object { "$_".Trim() })) {
            $at = ConvertTo-UtcTime $t
            if ($null -eq $at) { Stop-Fleet "-WakeTimes: '$t' isn't a time (give UTC, for example 2026-12-10T01:08Z)." }
            $wakes += $at
        }
        $board = $null
        if ("$LastBoardChange".Trim() -eq 'none') { $board = 'none' }
        elseif ("$LastBoardChange".Trim()) {
            $board = ConvertTo-UtcTime $LastBoardChange
            if ($null -eq $board) { Stop-Fleet "-LastBoardChange: '$LastBoardChange' isn't a time or 'none'." }
        }
        $since = if ($wakes.Count -gt 0) { @($wakes | Sort-Object)[0] } else { [datetime]::UtcNow }
        $runningSeats = @(Get-SeatProcesses $procs | ForEach-Object { $_.seat })
        $owners = Get-PushOwners $Restart $runningSeats
        $push = Get-SeatPushEvidence (Get-PushData 'mailcrane/mailcrane' $since) $owners $since
        $restartWindow = Find-SeatWindow $procs $Restart
        $wakeText = (@($wakes | Sort-Object | ForEach-Object { $_.ToString('yyyy-MM-dd HH:mm') }) -join ', ')
        $pushText = if (-not $push.Read) { "couldn't all be read" } elseif ($push.At) { "$($push.What) on #$($push.Pr) at $($push.At.ToString('yyyy-MM-dd HH:mm')) UTC" } else { "none since the first wake on a PR owned by $(@($owners | ForEach-Object { "mailbot.$_" }) -join ', ')" }
        $boardText = if ($board -is [datetime]) { "$($board.ToString('yyyy-MM-dd HH:mm')) UTC" } elseif ($board) { 'none' } else { 'not given' }
        Write-Host "  evidence for mailbot.${Restart}: wakes $wakeText UTC; last push $pushText; last board change $boardText (as the lead read it)"
        $why = Get-UnresponsiveRefusal $Restart $restartWindow $wakes $push $board (Get-HeavyHolder) $lastRestart ([datetime]::UtcNow) (Test-Path -LiteralPath $seatDir)
        if ($why) { Stop-Fleet "won't restart mailbot.$Restart unattended: $why." }
        $firstWake = @($wakes | Sort-Object)[0]
        if ($DryRun) { Write-Host "  would close mailbot.$Restart's window (PowerShell pid $($restartWindow.window), claude pid $($restartWindow.claude)): its pending prompt is refused, never approved" }
    } else {
        $why = Get-UnattendedRefusal $Restart $running (Get-HeavyHolder) $lastRestart ([datetime]::UtcNow) (Test-Path -LiteralPath $seatDir)
        if ($why) { Stop-Fleet "won't restart mailbot.$Restart unattended: $why." }
        $leftover = Find-LeftoverWindows $procs $Restart
    }
    $isUnattended = $true
    $named = Find-NamedSessions (Get-SessionDir $seatDir) "mailbot.$Restart"
    if ($named.Count -gt 0) { $resumeId = $named[0] }
    $bigMB = Get-OversizeSessionMB (Get-SessionDir $seatDir) $resumeId
    if ($bigMB -gt 0) {
        Write-Host "  not resuming session ${resumeId}: its transcript is $bigMB MB, over 20 MB (#2736); starting a fresh session"
        $resumeId = ''
    }
    $resumeText = if ($resumeId) { "resumes its newest session $resumeId (of $($named.Count) named mailbot.$Restart)" } else { 'a fresh session (none is named mailbot.' + $Restart + ')' }
    if ($DryRun) {
        $file = Get-SeatSettingsFile $Restart
        $seatMcp = Get-SeatMcpPath $Restart
        $preview = Get-SeatClaudeArgs $Restart $roles[$Restart] $PermissionMode (Get-SeatModel $Restart) $file $resumeId $true $seatMcp
        foreach ($w in $leftover) { Write-Host "  would close the crashed seat's leftover window (PowerShell pid $w)" }
        Write-Host "  would write $file with $(Get-SeatSettings $Restart (Get-UserSettingsPath) $projectSettings $true)"
        Write-Host "  would write $seatMcp with the synapse server and --channels $(Get-SeatChannels $Restart)"
        Write-Host "  would start mailbot.$Restart unattended in $seatDir, $resumeText, running:"
        Write-Host "    claude $(($preview | ForEach-Object { ConvertTo-Quoted $_ }) -join ' ') $(ConvertTo-Quoted ($loop + (Get-UnattendedNote $Restart)))"
        exit 0
    }
} elseif ($Restart) {
    if (-not $roles.ContainsKey($Restart)) { Stop-Fleet "unknown seat '$Restart'." }
    $Seats = @($Restart)
    $env:MAILCRANE_SEAT_MEMORY_LIB = '1'
    . (Join-Path $PSScriptRoot 'seat-memory.ps1')
    Remove-Item Env:MAILCRANE_SEAT_MEMORY_LIB
    $restartWindow = Find-SeatWindow (Get-FleetProcessList '') $Restart
    $why = Get-RestartRefusal $Restart ($Confirm.IsPresent -or $DryRun.IsPresent) $restartWindow (Get-HeavyHolder)
    if ($why) { Stop-Fleet "won't restart mailbot.${Restart}: $why." }
    if ($DryRun) {
        Write-Host "  would close mailbot.$Restart's window (PowerShell pid $($restartWindow.window), claude pid $($restartWindow.claude)) and start it again"
        if (-not $Confirm) { Write-Host '  (a real restart also needs -Confirm)' }
    }
}

if ($DryRun) {
    switch ($hookState) {
        'install' { Write-Host "  would install the prepush check as the git pre-push hook ($hookPath)" }
        'ours' { Write-Host '  the prepush check is already the git pre-push hook' }
        'foreign' { Write-Host "  would leave $hookPath alone: it's another hook, so the prepush check isn't installed" }
    }
    foreach ($seat in $Seats) {
        $dir = if ($seat -eq 'lead') { $root } else { Join-Path $root ".worktrees\$seat" }
        $state = if ($seat -eq 'lead' -or (Test-Path $dir)) { 'exists' } else { 'would be created' }
        $seatModel = Get-SeatModel $seat
        $modelText = if ($seatModel) { $seatModel } else { 'account default' }
        Write-Host "  would start mailbot.$seat ($($roles[$seat]), model: $modelText) in $dir ($state)"
        Write-Host "    with --strict-mcp-config --mcp-config $(Get-SeatMcpPath $seat) (synapse, --channels $(Get-SeatChannels $seat)) --settings $(Get-SeatSettingsFile $seat): $(Get-SeatSettings $seat (Get-UserSettingsPath) $projectSettings $isUnattended)"
        # #3189: the compiler cache lines its window runs, or that it runs none.
        $dryCache = Get-SeatCacheText $useSccache $sccacheDir
        Write-Host "    compiler cache: $(if ($dryCache) { $dryCache } else { 'none' })"
    }
    exit 0
}

# --- The prepush hook --------------------------------------------------------

switch ($hookState) {
    'foreign' {
        Write-Host "Left $hookPath alone: it's another pre-push hook. Seats run scripts/fleet/prepush.ps1 by hand."
    }
    default {
        # LF endings, so Git for Windows' sh runs it.
        New-Item -ItemType Directory -Force (Split-Path $hookPath -Parent) | Out-Null
        [IO.File]::WriteAllText($hookPath, ($hookText -replace "`r`n", "`n") + "`n", (New-Object Text.UTF8Encoding $false))
        if ($hookState -eq 'install') { Write-Host "Installed the prepush check as the git pre-push hook." }
    }
}

# --- Worktrees ---------------------------------------------------------------

# Main comes from the fixed URL, not from the shared config or ref (#2809); refs/remotes/origin/main is reset to it.
$mainSha = Sync-FleetMain $root
if (-not $mainSha) { Stop-Fleet 'fetching main failed.' }

# After the dry run and every -Restart refusal, so those never fetch or swap the folder the running seats' guards read
# (#2710 review). The trusted copy, refreshed from the main just fetched from the fixed URL, before any window opens and on a restart too
# (#2594). A failure stops a start; a restart keeps the copy it has (a dead seat must come back) and says so.
$trustedRoot = Get-TrustedFleetRoot
# One commit for the start: the SHA Sync-FleetMain returned, never the name 'origin/main' (#2791, #2809).
$copyBefore = Get-CopyHashes $trustedRoot
try {
    $trustedSha = Update-TrustedFleet $root $trustedRoot $mainSha
    Write-Host "Trusted copy of scripts/fleet at $((Get-TrustedFleetScripts $trustedRoot)): origin/main $($trustedSha.Substring(0, 9))."
    # Said here, not at the end: the copy's commit has moved, so a run that stops later on couldn't say it again.
    if (@(Get-CopyReplaced $copyBefore $trustedRoot) -contains $permissionFile) {
        $oldLines = Get-OldPermissionsLine $Seats $(try {
                $env:MAILCRANE_SEAT_MEMORY_LIB = '1'
                . (Join-Path $PSScriptRoot 'seat-memory.ps1')
                Remove-Item Env:MAILCRANE_SEAT_MEMORY_LIB
                , @(Get-FleetProcessList '')
            } catch { $null })
        if ($oldLines) { Write-Host $oldLines -ForegroundColor Yellow }
    }
} catch {
    $copyMsg = "can't refresh the trusted copy of scripts/fleet ($($_.Exception.Message))"
    if ($Restart -and (Test-Path -LiteralPath (Join-Path $trustedRoot 'scripts\fleet\.trusted-copy')) -and (Test-TrustedCopyComplete $trustedRoot -Restart)) { Write-Warning "$copyMsg; the seat restarts with the copy already there (commit $((Get-Content -Raw -LiteralPath (Join-Path $trustedRoot 'scripts\fleet\.trusted-copy')).Trim()))" }
    else { Stop-Fleet "$copyMsg." }
}
$trustedRefusal = Get-TrustedSeatRefusal $Seats (Get-UsableTrustedScripts)
if ($trustedRefusal) { Stop-Fleet $trustedRefusal }
# The source tree dev-mail builds from (#2618), beside it. Only `emu.ps1 dev-mail start` needs it, and that refuses
# a tree that is missing or doesn't match its commit, so a failure here is a warning, never a stop.
$trustedSrc = Get-TrustedSourceRoot $trustedRoot
try {
    $srcSha = Update-TrustedSource $root $trustedSrc $mainSha
    Write-Host "Trusted source tree for dev-mail at $trustedSrc\tree: origin/main $($srcSha.Substring(0, 9))."
} catch {
    Write-Warning "start-fleet: can't refresh the trusted source tree for dev-mail ($($_.Exception.Message)); dev-mail start uses the tree already there if it still matches its commit, and refuses otherwise"
}

# Every role's text, after the trusted copy is refreshed (#2710: the guards and the list are read from it, and $Seats is
# narrowed by -Restart by now) and before any window opens, so a bad file stops the fleet with nothing started. A warning
# (a missing or unreadable permission list) is the same for every role, so it's shown once.
# The user's settings file is read by every seat and start-fleet's filter never sees it (#2771): a review or QA start
# with a line or hook in it that runs a relative or fleet path, or a broad pattern, stops (exit 1), naming each one.
# Nothing edits the file. The checker is the trusted copy's, not the checkout's.
$checkFile = ''
$checkSeat = @($Seats | Where-Object { $_ -in 'review', 'qa' }) | Select-Object -First 1
if ($checkSeat) {
    $checkFolder = Get-BranchCheckFolder $checkSeat
    $checkFile = if ($checkFolder) { Join-Path ($checkFolder -replace '/', '\') 'branch-settings-check.ps1' } else { '' }
    if ($checkFile) { . $checkFile }
    $userProblems = if ($checkFile) { @(Get-UserSettingsProblems (Get-UserSettingsPath)) } else { @() }
    # Each review or QA seat's own checker reads the user file too (#2778): a seat whose folder holds a different copy is not
    # judged by the first seat's. A child scope, so the functions it defines don't replace the ones loaded above.
    foreach ($cs in @($Seats | Where-Object { $_ -in 'review', 'qa' } | Select-Object -Skip 1)) {
        $cf = Join-Path ((Get-BranchCheckFolder $cs) -replace '/', '\') 'branch-settings-check.ps1'
        if ($cf -ne $checkFile) { $userProblems += @(& { . $cf; Get-UserSettingsProblems (Get-UserSettingsPath) } | Where-Object { $userProblems -notcontains $_ }) }
    }
    if ($userProblems.Count -gt 0) {
        Stop-Fleet ("the user settings let a branch's scripts run without a person, which mailbot.review and mailbot.qa would load (#2771). Remove or narrow:`n  " + ($userProblems -join "`n  "))
    }
}
# The wiring writes below go through Set-FileFromSource and Remove-TreeNoFollow (#2812), which live in the checker: every seat
# needs them, not only review and QA. When the trusted checker wasn't read above, this folder's own copy is (it is the same
# repository's script that start-fleet itself runs from).
if (-not (Get-Command Set-FileFromSource -ErrorAction SilentlyContinue) -or -not (Get-Command Remove-TreeNoFollow -ErrorAction SilentlyContinue)) {
    # Only these two function definitions are taken from this folder's copy, never the whole file: dot-sourcing it would
    # redefine Invoke-BranchSettingsCheck over the trusted checker's (#2771: the trusted copy only, never the checkout's).
    $helperAst = [Management.Automation.Language.Parser]::ParseFile((Join-Path $PSScriptRoot 'branch-settings-check.ps1'), [ref]$null, [ref]$null)
    foreach ($fn in $helperAst.FindAll({ param($a) $a -is [Management.Automation.Language.FunctionDefinitionAst] -and $a.Name -in 'Set-FileFromSource', 'Remove-TreeNoFollow' }, $true)) {
        . ([scriptblock]::Create($fn.Extent.Text))
    }
}
if (-not (Get-Command Set-FileFromSource -ErrorAction SilentlyContinue) -or -not (Get-Command Remove-TreeNoFollow -ErrorAction SilentlyContinue)) { Stop-Fleet "$PSScriptRoot\branch-settings-check.ps1 defines no Set-FileFromSource or Remove-TreeNoFollow, so no seat's worktree can be wired; nothing was started." }
$worktreeSettings = @{}
$warned = $false
foreach ($s in $roles.Keys) {
    $path = Join-Path $root '.claude\settings.local.json'
    if ($warned) { $worktreeSettings[$s] = Get-WorktreeSettings $path $s 3>$null }
    else { $worktreeSettings[$s] = Get-WorktreeSettings $path $s }
    $warned = $true
}

function Initialize-Worktree([string] $Seat) {
    $wt = Join-Path $root ".worktrees\$Seat"
    if (-not (Test-Path $wt)) {
        & git -C $root worktree add --detach $wt $mainSha --quiet   # the commit Sync-FleetMain returned, not the shared ref other seats can move (#2888 review)
        if ($LASTEXITCODE -ne 0) { Stop-Fleet "could not create the worktree for $Seat." }
        Write-Host "  created worktree .worktrees\$Seat"
    }
    $claudeReplaced = $false
    foreach ($f in $wiring) {
        $dest = Join-Path $wt $f
        $parent = Split-Path $dest -Parent
        # #2812: the last PR may have left a link (a symlink or junction, core.symlinks) where .claude, .synapse or the file
        # itself goes. A write through it lands in the link's target, so the link is deleted (never its target) and the real
        # folder made; the file then goes in through Set-FileFromSource, which replaces a link, folder or read-only file.
        $tmpSrc = $null
        try {
            $pi = Get-Item -LiteralPath $parent -Force -ErrorAction SilentlyContinue
            if ($pi -and (($pi.Attributes -band [IO.FileAttributes]::ReparsePoint) -or -not $pi.PSIsContainer)) {
                Remove-TreeNoFollow $parent
                if ($parent -ceq (Join-Path $wt '.claude')) { $claudeReplaced = $true }
                Write-Host "  mailbot.${Seat}: replaced a link or file at $parent with a folder (the last PR left it; its target is untouched)"
            }
            New-Item -ItemType Directory -Force $parent | Out-Null
            $di = Get-Item -LiteralPath $dest -Force -ErrorAction SilentlyContinue
            if ($di -and ($di.Attributes -band [IO.FileAttributes]::ReparsePoint)) { Write-Host "  mailbot.${Seat}: replaced a link at $dest (its target is untouched)" }
            # Every file is staged outside every worktree first: the settings text without Synapse's hooks (see
            # Get-WorktreeSettings), the other two read from the main checkout (through a link there, as Copy-Item did).
            $stage = Split-Path (Get-SeatLocalCopyPath (Get-TrustedFleetRoot) $Seat) -Parent
            New-Item -ItemType Directory -Force -Path $stage | Out-Null
            $tmpSrc = Join-Path $stage "$Seat.wiring-$PID.tmp"
            if ($f -eq '.claude\settings.local.json') { [IO.File]::WriteAllText($tmpSrc, $worktreeSettings[$Seat], (New-Object Text.UTF8Encoding $false)) }
            else { [IO.File]::WriteAllBytes($tmpSrc, [IO.File]::ReadAllBytes((Join-Path $root $f))) }
            $null = Set-FileFromSource $tmpSrc $dest
        } catch { Stop-Fleet "could not put $f in mailbot.${Seat}'s worktree ($($_.Exception.Message)); no window was opened." }
        finally { if ($tmpSrc -and (Test-Path -LiteralPath $tmpSrc)) { Remove-Item -LiteralPath $tmpSrc -Force -ErrorAction SilentlyContinue } }
    }
    # A .claude that was a link or a file is now an empty folder holding only settings.local.json, yet seats launch with
    # --agent <role>: main's agent files and settings.json go back in (#2889 review), staged outside every worktree like the rest.
    # Also when an earlier start left a bare .claude behind (settings.local.json only).
    if ($claudeReplaced -or -not (Test-Path -LiteralPath (Join-Path $wt '.claude\settings.json')) -or -not (Test-Path -LiteralPath (Join-Path $wt '.claude\agents'))) {
        $mainClaude = Join-Path $root '.claude'
        # Never the whole folder: .claude\worktrees holds whole checkouts, and 5.1 follows a link while recursing.
        $restore = @()
        $sj = Get-Item -LiteralPath (Join-Path $mainClaude 'settings.json') -Force -ErrorAction SilentlyContinue
        if ($sj -and -not $sj.PSIsContainer) { $restore += $sj }
        $ag = Get-Item -LiteralPath (Join-Path $mainClaude 'agents') -Force -ErrorAction SilentlyContinue
        if ($ag -and $ag.PSIsContainer) { $restore += @(Get-ChildItem -LiteralPath $ag.FullName -File -Force -ErrorAction SilentlyContinue) }
        if ($restore.Count -eq 0 -and $claudeReplaced) { Stop-Fleet "main's .claude has no settings.json or agents folder to put back in mailbot.${Seat}'s worktree; no window was opened." }
        foreach ($rf in $restore) {
            $rel = $rf.FullName.Substring($mainClaude.Length).TrimStart('\')
            $stage = Split-Path (Get-SeatLocalCopyPath (Get-TrustedFleetRoot) $Seat) -Parent
            New-Item -ItemType Directory -Force -Path $stage | Out-Null
            $rt = Join-Path $stage "$Seat.claude-$PID.tmp"
            try {
                [IO.File]::WriteAllBytes($rt, [IO.File]::ReadAllBytes($rf.FullName))
                $null = Set-FileFromSource $rt (Join-Path (Join-Path $wt '.claude') $rel)
            } catch { Stop-Fleet "could not put .claude\$rel back in mailbot.${Seat}'s worktree ($($_.Exception.Message)); no window was opened." }
            finally { if (Test-Path -LiteralPath $rt) { Remove-Item -LiteralPath $rt -Force -ErrorAction SilentlyContinue } }
        }
    }
    # The worktree sits on the last PR checked out, and Claude Code reads its .claude/settings.json at session start (#2771):
    # main's copy goes back before the window opens, so a branch's hooks never load. Only when the checker was read.
    if ($Seat -in 'review', 'qa' -and $script:checkFile) {
        # This seat's own checker (#2778), not the first review or QA seat's: dot-sourced here, so it applies to this call only.
        $seatCheck = Join-Path ((Get-BranchCheckFolder $Seat) -replace '/', '\') 'branch-settings-check.ps1'
        if ($seatCheck -ne $script:checkFile -and (Test-Path -LiteralPath $seatCheck)) { . $seatCheck }
        # The filtered settings.local.json is kept outside every worktree too (#2776): a branch that tracks the file replaces
        # the one just written, and the hook (and this check) write this copy back over it. Same text, same bytes.
        $localSource = Get-SeatLocalCopyPath (Get-TrustedFleetRoot) $Seat
        New-Item -ItemType Directory -Force -Path (Split-Path $localSource -Parent) | Out-Null
        # And the Synapse wiring (#2796): the same bytes Copy-Item put in the worktree, from the main checkout.
        $keep = @(@{ Dest = $localSource; Bytes = (New-Object Text.UTF8Encoding $false).GetBytes($worktreeSettings[$Seat]) })
        # An older checker (a -Restart whose trusted refresh failed) has no Get-LocalRestoreTargets: only the filtered copy then.
        $wiringTargets = if (Get-Command Get-LocalRestoreTargets -ErrorAction SilentlyContinue) { @(Get-LocalRestoreTargets $localSource | Where-Object { $_.Rel -ne '.claude\settings.local.json' }) } else { @() }
        foreach ($t in $wiringTargets) {
            $keep += @{ Dest = $t.Source; Bytes = [IO.File]::ReadAllBytes((Join-Path $root $t.Rel)) }
        }
        foreach ($k in $keep) {
            $localTmp = "$($k.Dest).tmp-$PID"
            try {
                [IO.File]::WriteAllBytes($localTmp, $k.Bytes)
                Move-Item -LiteralPath $localTmp -Destination $k.Dest -Force -ErrorAction Stop
            } catch { Stop-Fleet "could not write mailbot.${Seat}'s copy $($k.Dest) ($($_.Exception.Message)); no window was opened." }
            finally { if (Test-Path -LiteralPath $localTmp) { Remove-Item -LiteralPath $localTmp -Force -ErrorAction SilentlyContinue } }
        }
        # A -Restart whose trusted refresh failed keeps the older checker, which has no LocalSource parameter (#2776).
        $r = if ((Get-Command Invoke-BranchSettingsCheck).Parameters.ContainsKey('LocalSource')) { Invoke-BranchSettingsCheck $wt $mainSha $localSource }
             else { Write-Warning "mailbot.${Seat}: the trusted checker is older and does not restore settings.local.json; run start-fleet -Restart once the trusted copy refreshes"; Invoke-BranchSettingsCheck $wt $mainSha }
        foreach ($n in $r.Notes) { Write-Host "  mailbot.${Seat}: $n" }
        # The branch's hooks and agent files load at session start and no PreToolUse hook can unload them: no window then.
        if ($r.Failed -or $r.LocalFailed -or $r.Unreadable) { Stop-Fleet "mailbot.${Seat}'s worktree still holds the last PR's .claude files ($($r.Notes -join '; ')); no window was opened. Fix that (a locked or read-only file, the synced main commit missing from the shared object store) and start again." }
    }
    return $wt
}

# --- Launch ------------------------------------------------------------------

if ($restartWindow) {
    # The window and everything in it (the claude process, its shells): taskkill /T, so no child is left
    # holding anything. The seat has said it's at a safe point (-Confirm), or two wakes went unanswered
    # (-Unresponsive), and it doesn't hold the heavy-job mutex: asked again here, since the fetch above
    # took time in which a seat that is working could have started a job.
    if ($Unresponsive) {
        # The pushes and the window too (#1832 review), read again before the heavy-job check, which goes
        # last since it's the quickest. A board change the seat made meanwhile isn't seen.
        $win = Find-SeatWindow (Get-FleetProcessList '') $Restart
        if (-not $win -or $win.window -ne $restartWindow.window -or $win.claude -ne $restartWindow.claude) { Stop-Fleet "mailbot.$Restart's window changed meanwhile; nothing was closed." }
        $again = Get-SeatPushEvidence (Get-PushData 'mailcrane/mailcrane' $since) $owners $since
        if (-not $again.Read) { Stop-Fleet "mailbot.$Restart's pushes couldn't be read again; nothing was closed." }
        if ($again.At -and $again.At -gt $firstWake) { Stop-Fleet "mailbot.$Restart pushed meanwhile ($($again.What) on #$($again.Pr) at $($again.At.ToString('HH:mm')) UTC); nothing was closed." }
    }
    if (@(Get-HeavyHolder | Where-Object { $_ -in @($Restart, "mailbot.$Restart") }).Count -gt 0) { Stop-Fleet "mailbot.$Restart took the heavy-job mutex meanwhile; nothing was closed." }
    Stop-WindowTree $restartWindow.window
    $deadline = (Get-Date).AddSeconds(15)
    while ((Get-Process -Id $restartWindow.claude -ErrorAction SilentlyContinue) -and (Get-Date) -lt $deadline) { Start-Sleep -Milliseconds 500 }
    if (Get-Process -Id $restartWindow.claude -ErrorAction SilentlyContinue) { Stop-Fleet "mailbot.$Restart's claude process (pid $($restartWindow.claude)) didn't stop; nothing was started." }
    Write-Host "  closed mailbot.$Restart's window"
}

foreach ($w in $leftover) {
    # The crashed seat's window stays open (-NoExit) with its title: closed, so there aren't two
    # mailbot.<seat> windows and nobody closes the live one by mistake.
    Stop-WindowTree $w
    Write-Host "  closed mailbot.$Restart's leftover window (PowerShell pid $w)"
}

# The seats' processes before the launch, so the watch below counts only new ones (#1074).
$env:MAILCRANE_SEAT_MEMORY_LIB = '1'
. (Join-Path $PSScriptRoot 'seat-memory.ps1')
Remove-Item Env:MAILCRANE_SEAT_MEMORY_LIB
$seatWait = Get-SeatWaitSeconds $env:MAILCRANE_CONNECT_WAIT_SECONDS
$beforePids = @()
$launchedAt = [datetime]::UtcNow
$baselineRead = $false
foreach ($try in 1, 2) {
    try { $beforePids = @(Get-SeatProcesses (Get-FleetProcessList '') | ForEach-Object { $_.pid }); $baselineRead = $true; break } catch { if ($try -eq 1) { Start-Sleep -Seconds 1 } }
}

# #2300: -Force that let this start through leaves its line now, once every check and the dry run are behind us.
if ($Force -and -not $Restart) { [void](Add-StartForceLog $Seats $startFreeMB) }
# Opens one seat's window (#2736: a second time, with $ResumeId empty, when a resumed session never took its prompt).
function Start-SeatWindow([string] $seat, [string] $ResumeId) {
    # Memory again before each seat, not once for the whole start: each seat costs about 0.6 GB (#2013).
    $seatRefusal = if ($Restart) { $null } else { Get-MemoryRefusal -1 $Force.IsPresent }
    if ($seatRefusal) { Stop-Fleet "before mailbot.${seat}: $seatRefusal" }
    $dir = if ($seat -eq 'lead') { $root } else { Initialize-Worktree $seat }
    $target = Join-Path $root ".worktrees\target-$seat"
    # Per seat, every start (#1098 B; #984 for the synapse pre-approval): the maintainer's own settings
    # aren't touched.
    $settingsFile = Get-SeatSettingsFile $seat
    New-Item -ItemType Directory -Force (Split-Path $settingsFile -Parent) | Out-Null
    [IO.File]::WriteAllText($settingsFile, (Get-SeatSettings $seat (Get-UserSettingsPath) $projectSettings), (New-Object Text.UTF8Encoding $false))
    # The file's name before #1098 B, written by -Unattended only: no longer read.
    Remove-Item -LiteralPath (Join-Path $root ".worktrees\unattended-$seat.settings.json") -ErrorAction SilentlyContinue
    # Its own synapse server with its --channels (#1299), rewritten at every start and -Restart.
    $seatMcp = Get-SeatMcpPath $seat
    New-Item -ItemType Directory -Force (Split-Path $seatMcp -Parent) | Out-Null
    [IO.File]::WriteAllText($seatMcp, (Get-SeatMcpConfig $seat $projectMcp), (New-Object Text.UTF8Encoding $false))
    $claudeArgs = Get-SeatClaudeArgs $seat $roles[$seat] $PermissionMode (Get-SeatModel $seat) $settingsFile $ResumeId $isUnattended $seatMcp
    $prompt = if ($isUnattended) { $loop + (Get-UnattendedNote $seat) } else { $loop }
    $trustedUsable = Get-UsableTrustedScripts
    $trustedLine = if ($trustedUsable) { " The trusted copy of scripts/fleet is $trustedUsable (also in the MAILCRANE_FLEET_TRUSTED environment variable): run ready.ps1, emu.ps1, record-goldens.ps1 and clear.ps1 as $trustedUsable/<name>.ps1, typed out as that literal path, never through a variable or a relative path, for no prompt. Review and QA seats run heavy.ps1 the same way ($trustedUsable/heavy.ps1): the guard refuses their relative scripts/fleet/heavy.ps1. lychee runs only as lychee --offline --config $trustedUsable/lychee.toml <path>." } else { '' }
    # An unattended seat gets one instruction, not two (#2770): the powershell -NoProfile -File form, and for review and QA no heavy.ps1.
    if ($isUnattended -and $trustedUsable -and $seat -in 'review', 'qa') { $trustedLine = " The trusted copy of scripts/fleet is $trustedUsable (also in the MAILCRANE_FLEET_TRUSTED environment variable)." + (Get-UnattendedTrustedNote $seat $trustedUsable) + " lychee runs only as lychee --offline --config $trustedUsable/lychee.toml <path>." }
    $prompt += $trustedLine
    $cacheText = Get-SeatCacheText $useSccache $sccacheDir
    $command = New-SeatWindowCommand $seat $claudeArgs $prompt $target $cacheText $isUnattended
    $encoded = [Convert]::ToBase64String([Text.Encoding]::Unicode.GetBytes($command))
    Start-Process powershell -WorkingDirectory $dir -ArgumentList @('-NoExit', '-EncodedCommand', $encoded) | Out-Null
    if ($script:startedSeats -notcontains $seat) { $script:startedSeats += $seat }
    Write-Host "  started mailbot.$seat in $dir"
}
try {
$snapshots = @{}   # #2773: each seat's session file names from before its launch
foreach ($seat in $Seats) {
    $snapshots[$seat] = Get-SessionSnapshot (Get-SessionDir $(if ($seat -eq 'lead') { $root } else { Join-Path $root ".worktrees\$seat" }))
    Start-SeatWindow $seat $resumeId
}
foreach ($sub in (Get-SubAgentWorktrees $Seats $Restart)) {
    $null = Initialize-Worktree $sub
}

if ($isUnattended) {
    # One unattended restart an hour per seat (#984).
    # An unreadable file was warned about by Read-UnattendedState, and by the check before the restart (#1289).
    $state = Read-UnattendedState $unattendedState
    if ($null -eq $state) {
        # The other seats' times can't be kept; the unreadable file is set aside, not lost.
        $state = @{}
        try { Copy-Item -LiteralPath $unattendedState -Destination "$unattendedState.corrupt" -Force } catch { }
    }
    $state[$Restart] = [datetime]::UtcNow.ToString('o')
    # Written before the watch below, so a run stopped during it still counts against the hour.
    [IO.File]::WriteAllText($unattendedState, ($state | ConvertTo-Json), (New-Object Text.UTF8Encoding $false))
    if ($Unresponsive) {
        # How long the seat was unresponsive, from the first unanswered wake (#1821's measure): one line each.
        $now = [datetime]::UtcNow
        $line = [ordered]@{ seat = $Restart; firstWake = $firstWake.ToString('o'); restartedAt = $now.ToString('o'); minutes = [math]::Round(($now - $firstWake).TotalMinutes) } | ConvertTo-Json -Compress
        [IO.File]::AppendAllText((Join-Path $root '.worktrees\unresponsive-restarts.jsonl'), $line + "`n", (New-Object Text.UTF8Encoding $false))
        Write-Host "  mailbot.$Restart was unresponsive for at least $([math]::Round(($now - $firstWake).TotalMinutes)) min (since the first wake)."
    }
    Write-Host ''
    Write-Host "mailbot.$Restart started unattended ($resumeText): no prompts, and it polls dev_msg_history (its own channels and direct) instead of live pushes."
    Write-Host 'With the maintainer present, -Restart -Confirm brings back live delivery.'
} else {
    Write-Host ''
    Write-Host 'First launch in each window: accept the folder trust and the development-channels warning (the synapse MCP server is pre-approved).'
    Write-Host 'Close a window to stop that seat.'
}
} catch {
    # An error after the launch began (a later seat's Start-Process, the state file): what started is said.
    Stop-Fleet "$($_.Exception.Message)"
}

# Each seat started is watched for $seatWait s (#1074): its new process must come up and still be running
# at the end, and the bus must list it (#1164; the key from the environment or ~/.synapse/.env, #2159;
# without a key in either or an answer, the process alone decides, said
# per seat). Exit 3 when a seat isn't running or isn't on the bus, apart from Stop-Fleet's 1 (nothing
# started).
Write-Host ''
Write-Host "Watching $(@($Seats | ForEach-Object { "mailbot.$_" }) -join ', ') for $seatWait s..."
# Without the list from before the launch, a seat's old process could pass for its new one: no watch.
$watch = @{}
if ($baselineRead) { $watch = Watch-SeatProcesses $Seats $beforePids $seatWait { Get-FleetProcessList '' } -Bus { Get-BusOnline } }
else { foreach ($seat in $Seats) { $watch[$seat] = 'no-baseline' } }
# #2641: with -Restart, a running seat the bus lists must also have taken its first prompt: a session file of its
# folder gets an assistant entry after the launch within 120 s more. The bus lists a seat that sits at a prompt.
$extraWait = 120
$promptState = @{}   # per watch (#2754): what each session file's last poll scanned
$script:freshSnapshot = $null   # set just before the retry's fresh launch (#2773)
if ($Restart -and $baselineRead) {
    $running = @($Seats | Where-Object { $watch[$_] -in 'up', 'up-unchecked' })
    if ($running.Count -gt 0) {
        Write-Host "  checking that $(@($running | ForEach-Object { "mailbot.$_" }) -join ', ') took its first prompt (up to $extraWait s)..."
        $still = @(Wait-SeatsTookPrompt $running $extraWait { param($seat) Test-SeatTookPrompt (Get-SessionDir $(if ($seat -eq 'lead') { $root } else { Join-Path $root ".worktrees\$seat" })) $launchedAt $resumeId $promptState -Snapshot $snapshots[$seat] -SeatName "mailbot.$seat" })
        foreach ($seat in $still) { $watch[$seat] = 'no-prompt' }
        # #2736: an unattended restart whose resumed session never took its prompt starts a fresh one in the same run
        # (the hour's limit is already spent by this run), and checks that one the same way.
        $retryWatch = Get-RetryWatchSeconds ([datetime]::UtcNow - $scriptStart).TotalSeconds $seatWait $extraWait
        if ((Test-FreshStartRetryApplies $still $isUnattended $resumeId $Restart) -and $retryWatch -le 0) {
            Write-Host "  mailbot.${Restart}: not enough of the 560 s budget is left for a fresh session; none was started." -ForegroundColor Red
        } elseif (Test-FreshStartRetryApplies $still $isUnattended $resumeId $Restart) {
            # Inside the try like the first launch: a failure after the window closed says what started and exits 4.
            try {
                $promptDir = Get-SessionDir $(if ($Restart -eq 'lead') { $root } else { Join-Path $root ".worktrees\$Restart" })
                $retry = Invoke-FreshStartRetry $Restart $launchedAt $resumeId $retryWatch $extraWait `
                    { Get-HeavyHolder } { param($at) Test-SeatTookPrompt $promptDir $at $resumeId $script:promptState -Snapshot $snapshots[$Restart] -SeatName "mailbot.$Restart" } { param($seat) Close-SeatWindowOnly $seat } `
                    { @(Get-SeatProcesses (Get-FleetProcessList '') | ForEach-Object { $_.pid }) } { param($seat) $script:promptState = @{}; $script:freshSnapshot = Get-SessionSnapshot $promptDir; Start-SeatWindow $seat '' } `
                    { param($before) Watch-SeatProcesses @($Restart) $before $retryWatch { Get-FleetProcessList '' } -Bus { Get-BusOnline } } `
                    { param($at) Wait-SeatsTookPrompt @($Restart) $extraWait { param($seat) Test-SeatTookPrompt $promptDir $at '' $script:promptState -Snapshot $script:freshSnapshot -SeatName "mailbot.$Restart" } } `
                    { [datetime]::UtcNow } { param($text, $color) if ($color) { Write-Host $text -ForegroundColor $color } else { Write-Host $text } }
                $resumeId = $retry.ResumeId
                $launchedAt = $retry.LaunchedAt
                if ($retry.Status -notin 'refused', 'not-closed') { $watch[$Restart] = $retry.Status; if ($retry.Status -ne 'no-baseline') { $watch['_busWhy'] = $retry.BusWhy } }
            } catch { Stop-Fleet "the fresh session of mailbot.${Restart}: $($_.Exception.Message)" }
        }
    }
}
$next = if ($unattendedSettings) { 'Put it in the report and alert the maintainer.' } else { 'Check its window.' }
$bad = 0
foreach ($seat in $Seats) {
    switch ($watch[$seat]) {
        'up' { Write-Host "  mailbot.$seat is running and the bus lists it online after $seatWait s." }
        'up-unchecked' {
            # A failed proof means something other than this install's bus holds the port: say so in red.
            if ("$($watch['_busWhy'])" -match 'failed the proof of bus') { Write-Host "  WARNING: $($watch['_busWhy']): something other than the Synapse bus may hold its port. No key was sent to it. Check the port before trusting the bus." -ForegroundColor Red }
            Write-Host "  mailbot.$seat is running after $seatWait s; couldn't check the bus ($($watch['_busWhy'])), so the process alone decides. Within 3 minutes, check that it checked in (dev_sync_status)." -ForegroundColor Yellow }
        'no-prompt' { Write-Host "RESTART: $seat started but never took its first prompt" -ForegroundColor Red; $bad++ }
        'offbus' { Write-Host "  mailbot.${seat}: started and running, but not on the Synapse bus within $seatWait s. Check its window for a prompt left open, and its seat name (DEV_SYNC_SEAT). $next" -ForegroundColor Red; $bad++ }
        'never' { Write-Host "  mailbot.${seat}: no running claude process with '-n mailbot.$seat' was seen in $seatWait s (it didn't start, or started and stopped between checks). $next" -ForegroundColor Red; $bad++ }
        'exited' { Write-Host "  mailbot.$seat started and then stopped within $seatWait s. $next" -ForegroundColor Red; $bad++ }
        'no-baseline' { Write-Host "  mailbot.${seat}: couldn't read the process list before the launch, so its new process can't be told from an old one. $next" -ForegroundColor Red; $bad++ }
        default { Write-Host "  mailbot.${seat}: couldn't read the process list to check it. $next" -ForegroundColor Red; $bad++ }
    }
}
# Last, and with a bad result too: the window may exist.
if ($isUnattended) { Write-Host (Get-NoLiveChannelLine $Restart) -ForegroundColor Yellow }
if ($bad -gt 0) { exit 3 }
