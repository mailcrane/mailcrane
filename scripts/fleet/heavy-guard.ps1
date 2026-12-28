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

On the review and QA seats (#2621), a command that isn't refused and has any piece that is cargo, rustup, Gradle,
another build runner, heavy.ps1 / heavy.sh, or a script outside the trusted copy (it fails closed; see
Test-BranchBuildCommand) gets the hook's "ask" decision instead (JSON on stdout, exit 0): those seats have a branch they didn't write checked out, and its build scripts and tests would run with their
permissions. They judge it from CI's results. Dev seats, the lead and non-seats are not asked.

Only fleet seats are bound: start-fleet.ps1 installs this hook in each seat worktree's
.claude/settings.local.json (never in the committed settings), and it lets everything through unless
DEV_SYNC_SEAT is set, which start-fleet gives every seat. The #602 refusal is best-effort: `bash -c "cargo test"`,
`cargo +stable test` or an alias like `cargo t` get past it (on review and QA the #2621 ask still catches them).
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
    # A trusted script's note that names heavy.ps1 ("heavy.ps1 refused") is text, not a run of it (#3068).
    $Part = Get-MaskedTrustedRun $Part "$dir/"
    foreach ($script in (Get-HeavyScripts $Part $Alone)) {
        if (-not ($script -ceq "$dir/heavy.ps1" -or $script -ceq "$dir/heavy.sh")) { return $true }
    }
    return $false
}

# Review and QA judge a branch they didn't write from CI's results (#2621): its build.rs, proc macros, .cargo/config.toml,
# rust-toolchain.toml, Gradle scripts, scripts/ and tests are the branch author's code, and they would run with the
# seat's permissions. On those seats this check fails closed (#2712 review): it doesn't parse wrappers. It reads each
# word of the command as typed, with its quotes and backslashes removed (`ca''rgo`, `c\argo`), and split at every
# shell separator, quote, bracket, brace, `$`, `@`, `=`, `,` and backtick, and asks when any piece
#   - is a build tool or runner: cargo or any cargo-<x>, rustup, rustc, gradle, anything ending in gradlew, make, npm,
#     pytest, java and the like, or a heavy.ps1 / heavy.sh (the trusted copy too: it runs the checkout's build);
#   - is a shell or interpreter (bash, sh, powershell, python, node, xargs, source, a lone `.`...) or a word that runs
#     a command it is given (eval, iex, command, builtin, Invoke-Command, Start-Job, Start-Process, Set-Alias...) or
#     sets a variable a child reads (export, setx, Set-Item...): it could run any file;
#   - names a script (.ps1, .sh, .py, .jar, .kts, .gradle and the like) or anything under a scripts/ folder that isn't
#     in the trusted copy ($env:MAILCRANE_FLEET_TRUSTED; a path with `.` or `..` in it never counts as in it): in the
#     seat's checkout that is the branch's own copy (#2611);
#   - is a file run by a relative path (`./tool`, `../x`) or a path to an .exe outside the trusted copy, or is a
#     command word with a path separator outside it (`core\target\debug\mailcrane-cli`, `bin/tool`, `ci/build`: PowerShell
#     fills in an extension from PATHEXT, Git Bash runs a `#!` file), or a command word that assigns (`GIT_X=y git ...`);
#   - is the trusted copy anywhere but as the command word (or a trusted PowerShell run's -File), or names its folder:
#     `cp x <trusted>/y`, `cd <trusted>` and `Copy-Item x ~/.../fleet-trusted/y` would plant a file that then runs
#     as trusted;
#   - is git or gh, however written (`/usr/bin/git`, `"git"`, `command git`), outside the plain exception below;
#   - or when the command builds a name at run time: a glob character, a `$` variable or expression, `$'...'` or
#     `$"..."` quoting, a `::` call, string concatenation, or `&` or `.` on an expression (`& (gc ci/cmd.txt)`).
# So `{ cargo test; }`, `$(cargo check)`, `foreach ($c in 1) { cargo test }`, `rustup run stable cargo test`,
# `find . -exec cargo test \;`, `xargs sh`, `sh scripts/fleet/prepush.sh` and `& ('car'+'go') test` all ask.
# Over-asking is accepted; missing one isn't. Two exceptions, each a command of a single part with nothing that runs
# inside it (no `$`, backtick, glob, and no bracket, brace or redirection outside quotes):
#   - a read-only git or gh subcommand, or a plain reader on its own (as Get-HeavyScripts, without rg, whose
#     --hostname-bin runs a program), and with no option that writes a file or runs a program and no path into the
#     trusted copy: their arguments are text and paths, so `git diff -- scripts/fleet/heavy.ps1`,
#     `gh pr comment 1 --body "cargo test passes"` and `cat scripts/fleet/heavy.ps1` don't ask;
#   - PowerShell running a trusted script by its full path: `powershell -NoProfile -File <trusted>/emu.ps1 ...`
#     (its other words are still checked).
# Before any of this, a run of a trusted script (as the command word or a trusted PowerShell run's -File) has the
# quoted value of each free-text parameter (-Note, -Reason, -Evidence, -Text, ...) blanked when no shell expands it
# (Get-MaskedTrustedRun, #3068): `<trusted>/clear.ps1 -Note "use make; covers x.test.ps1"` doesn't ask, while
# `-Note "$(cargo test)"`, `-Note ok make` and `-Note "x"; cargo test` still do.
$script:BranchBuildSeats = @('review', 'qa', 'mailbot.review', 'mailbot.qa')
$script:BuildLeaf = '^(cargo(-[A-Za-z0-9_-]+)?|rustup|rustc|cross|wasm-pack|maturin|gradle|[A-Za-z0-9_.-]*gradlew|make|gmake|cmake|ninja|meson|bazel|bazelisk|buck2?|just|task|mvn|mvnw|ant|sbt|npm|npx|pnpm|yarn|bun|deno|pytest|py\.test|tox|nox|uv|uvx|pip|pip3|pipx|poetry|go|dotnet|msbuild|heavy\.(ps1|sh))(\.exe|\.bat|\.cmd)?$'
$script:RunLeaf = '^(bash|sh|zsh|dash|ksh|fish|busybox|cmd|powershell|pwsh|python[0-9.]*|py|pythonw|node|nodejs|perl|ruby|php|lua|tclsh|java|javaw|kotlin|kotlinc|groovy|jshell|Rscript|osascript|wscript|cscript|mshta|rundll32|regsvr32|wsl|xargs|parallel|env|nohup|nice|timeout|stdbuf|watch|sudo|doas|runas|strace|script|expect|source|eval|exec|iex|Invoke-Expression|Invoke-Command|icm|Start-Job|sajb|Start-ThreadJob|Start-Process|saps|Invoke-Item|ii|Set-Alias|sal|New-Alias|nal|Add-Type|Import-Module|ipmo|command|builtin|export|declare|typeset|setx|Set-Item|si|Set-Variable|sv|New-Variable|nv|trap|hash|winpty|setsid|flock|ionice|chrt|taskset|awk|gawk|mawk|nawk|sed|tar|zip|sort|rsync|ssh|scp|sftp|vi|vim|nvim|emacs)(\.exe)?$'
$script:ScriptFile = '\.(ps1|psm1|psd1|sh|bash|zsh|py|pyw|pyz|bat|cmd|js|mjs|cjs|ts|pl|rb|lua|php|jar|kts|gradle|mk|vbs|wsf|hta)$'
# git and gh subcommands that read or post text and run no command of the checkout's (hooks come only from .git/config,
# which the branch can't set: branch-no-prompt.test.ps1). Not rebase (-x), bisect run, submodule foreach, difftool,
# mergetool or filter-branch; and an option that runs a program or a config override (-c, --exec, -x, -O,
# --open-files-in-pager, --upload-pack) or writes a file (--output, -o, -D, --dir), or an abbreviation of such a long option (#3088), voids the exception.
$script:GitReads = @('status', 'diff', 'log', 'show', 'fetch', 'rev-parse', 'rev-list', 'ls-files', 'ls-tree', 'grep', 'blame',
    'branch', 'merge-base', 'cat-file', 'describe', 'shortlog', 'name-rev', 'commit', 'switch', 'checkout', 'remote')
$script:GhReads = @('pr', 'issue', 'run', 'api', 'search', 'label', 'release', 'repo')
$script:PlainReaders = @($script:HeavyReaders | Where-Object { $_ -ne 'rg' })
$script:TokenSplit = '[\s;&|(){}\[\]$`''"<>,=!@]+'
function ConvertTo-TrustedDir([string]$Trusted) {
    if (-not $Trusted) { return $null }
    return ($Trusted -replace '\\', '/').TrimEnd('/') + '/'
}
function Test-InTrusted([string]$Path, [string]$Dir) {
    if (-not $Dir) { return $false }
    $p = $Path.Trim("'", '"') -replace '\\', '/'
    if ($p -notmatch '^[A-Za-z0-9_.:/ -]+$') { return $false }
    if ($p -match '(^|/)\.\.?(/|$)') { return $false }
    return $p.StartsWith($Dir, [StringComparison]::OrdinalIgnoreCase)
}
function Get-BuildTokens([string]$Text) {
    $tokens = [System.Collections.Generic.List[string]]::new()
    foreach ($word in @($Text -split '\s+' | Where-Object { $_ })) {
        foreach ($form in @($word, ($word -replace "['`"]", ''), ($word -replace "['`"\\]", ''))) {
            foreach ($t in @(($form -replace '\\', '/') -split $script:TokenSplit | Where-Object { $_ })) { $tokens.Add($t) }
        }
    }
    return , $tokens.ToArray()
}
function Test-DynamicCommand([string]$Text) {
    # $'\x63argo' and $"..." (ANSI-C and locale quoting) build a name; tested before quotes are blanked.
    if ($Text -match '\$[''"]') { return $true }
    # & (gc ci/cmd.txt), . (...), & { ... }: the call operator on an expression runs a name read at run time.
    if ($Text -match '(^|[\s;|(){}])[&.]\s*[({]') { return $true }
    $unquotedSingle = $Text -replace "'[^']*'", "''"
    if ($unquotedSingle -match '\$[A-Za-z_{(?:0-9!#@*-]') { return $true }
    if ($Text -match '`') { return $true }
    if ($Text -match '[*?]' -or $Text -match '[A-Za-z0-9_.-]\[|\][A-Za-z0-9_.-]') { return $true }
    if ($Text -match '::' -or $Text -match "['`"]\s*\+|\+\s*['`"]" -or $Text -match '(?i)\s-(join|f|replace|split)\s') { return $true }
    if (@($Text -split '\s+' | Where-Object { $_ -eq '.' }).Count -gt 0) { return $true }
    return $false
}
# git's parse-options takes any unambiguous abbreviation of a long option, so `--upload-p=x`, `--open-files-in=x` and
# `--outp=x` are --upload-pack, --open-files-in-pager and --output (#3088). A `--` word is risky when it is a prefix of
# one of these names, matched case-sensitively as git does. `--o` or `--d` asks although git might read it as another
# option: over-asking is accepted. gh (pflag) takes no abbreviations, so there it only asks more.
$script:RiskyLongOptions = @('--exec', '--open-files-in-pager', '--upload-pack', '--receive-pack', '--config-env', '--output',
    '--output-directory', '--dir', '--clobber')
function Test-RiskyLongOption([string]$Word) {
    if ($Word -notmatch '^(--[A-Za-z][A-Za-z0-9-]*)(=|$)') { return $false }
    $name = $Matches[1]
    return @($script:RiskyLongOptions | Where-Object { $_.StartsWith($name, [StringComparison]::Ordinal) }).Count -gt 0
}
function Test-PlainCommand([string]$Text, [string[]]$Parts, [string]$Dir) {
    if (@($Parts | Where-Object { $_.Trim() }).Count -ne 1) { return $false }
    if ($Text -match '\$|`') { return $false }
    $unquoted = $Text -replace "'[^']*'", ' ' -replace '"[^"]*"', ' '
    if ($unquoted -match '[(){}<>\[\]*?]' -or $unquoted -match "['""]") { return $false }
    $words = @($Text.Trim() -split '\s+' | Where-Object { $_ })
    $first = $words[0]
    if ($first -match '^(git|gh)(\.exe)?$') {
        if ($words.Count -lt 2) { return $true }
        # Options and paths outside quotes: a quoted --body or --grep is text.
        $bare = @($unquoted.Trim() -split '\s+' | Where-Object { $_ })
        # A substring test, not -like: a trusted folder holding '[' made -like throw on every git or gh command (#3075).
        if ($Dir -and @($bare | Where-Object { ($_ -replace '\\', '/').IndexOf($Dir.TrimEnd('/'), [StringComparison]::OrdinalIgnoreCase) -ge 0 }).Count -gt 0) { return $false }
        # The trusted copy named another way, quoted or not (#3084): a word holding its folder's name, a short name
        # (MAILCR~1) or a `..` path segment. A quoted path is still a path; only a quoted value right after a text
        # option (--body, --title, -m, --grep...) is text, as a PR comment about the guard. `...` in a range
        # (origin/main...HEAD) is not a `..` segment.
        # Short options only where they take text: gh's -b, -t, -q (--jq), and git commit's -m. Elsewhere git's -q,
        # -t and -b take no value, so the quoted word after them is an argument, maybe a path (#3084 self-review).
        $short = if ($first -match '^gh') { '|-b|-t|-q' } elseif ($words[1] -eq 'commit') { '|-m' } else { '' }
        # Never in `gh repo` (#3086 review): clone and fork --clone write to a path given as an argument, and an
        # option taking a value can swallow the text option (`gh repo clone o/r -u --body "<trusted>/x"` clones into
        # the quoted path), so every word there is checked as a path. No other read here writes to a named path.
        # Search text holding the folder's name or a `..` (git grep "fleet-trusted", --format="%h .. %s") is
        # checked too and asks: a false ask, accepted, since the guard can't tell a pattern from a path.
        $prose = if ($first -match '^gh' -and $words[1] -eq 'repo') { $Text } else {
            [regex]::Replace($Text, "(?<=(^|\s)(--body|--title|--message|--grep|--jq|--notes|--search$short)(\s+|=))(`"[^`"]*`"|'[^']*')", '""') }
        # Options as git gets them (#3088 self-review): the shell strips quotes and backslashes, so "--upload-p=x",
        # --"upload-pack"=x and \--upload-p=x are options; only a quoted value after a text option is text. A
        # short-option group asks when any letter in it is c, o, O or D (-nOcalc is -n -O calc), not only its first.
        foreach ($w in @($prose.Trim() -split '\s+' | Where-Object { $_ })) {
            $o = $w -replace "['`"\\]", ''
            if ($o -match '^(-c|-x|-O|-o|-D)(=|$)' -or $o -match '^-[cDo].' -or $o -cmatch '^-[A-Za-z]*[cDoO]' -or (Test-RiskyLongOption $o)) { return $false }
        }
        $leafName = if ($Dir) { (($Dir.TrimEnd('/') -replace '/scripts/fleet$', '') -split '/')[-1] } else { $null }
        foreach ($w in @($prose.Trim() -split '\s+' | Where-Object { $_ })) {
            $p = ($w -replace "['`"]", '') -replace '\\', '/'
            if ($leafName -and $leafName.Length -ge 4 -and $p.IndexOf($leafName, [StringComparison]::OrdinalIgnoreCase) -ge 0) { return $false }
            # The full path inside quotes too ("<trusted>/x"): the check above reads only the words outside quotes.
            if ($Dir -and $p.IndexOf($Dir.TrimEnd('/'), [StringComparison]::OrdinalIgnoreCase) -ge 0) { return $false }
            if ($p -match '(^|/)\.\.(/|$)') { return $false }
            # A short name is a path segment with ~ and a digit, and no ':' (HEAD~1:x is a revision): before a '/'
            # (MAILCR~1/x), or anywhere in an absolute or home path (C:/.../FLEET-~1, ~/.../FLEET-~1, //host/...).
            # A bare HEAD~3 or main~1 is a revision.
            $segs = @($p -split '/')
            for ($s = 0; $s -lt $segs.Count; $s++) {
                if ($segs[$s] -match '~\d' -and $segs[$s] -notmatch ':' -and ($s -lt $segs.Count - 1 -or $p -match '^(([A-Za-z]:)?/|~/)')) { return $false }
            }
        }
        if ($first -match '^git') { return ($words[1] -in $script:GitReads) }
        return ($words[1] -in $script:GhReads)
    }
    if ($first -in $script:PlainReaders) {
        $plain = @($words | Where-Object { $_ -notmatch '^[A-Za-z0-9_./\\:=,+@%-]+$' }).Count -eq 0
        return $plain
    }
    return $false
}
# `powershell -NoProfile -File <trusted>/<name>.ps1 ...`: the interpreter runs the trusted script, not a branch file.
function Test-TrustedPowerShellRun([string]$Text, [string]$Dir) {
    $words = @($Text.Trim() -split '\s+' | Where-Object { $_ })
    if ($words.Count -lt 3 -or $words[0] -notmatch '^(powershell|pwsh)(\.exe)?$') { return $false }
    $i = 1
    while ($i -lt $words.Count) {
        if ($words[$i] -in @('-NoProfile', '-NonInteractive', '-NoLogo')) { $i++; continue }
        if ($words[$i] -eq '-ExecutionPolicy' -and $i + 1 -lt $words.Count -and $words[$i + 1] -match '^[A-Za-z]+$') { $i += 2; continue }
        break
    }
    if ($i + 1 -ge $words.Count -or $words[$i] -ne '-File') { return $false }
    $script = $words[$i + 1]
    return ((Test-InTrusted $script $Dir) -and ($script -replace '\\', '/') -match '^[^/]*(/[^/]+)*/[A-Za-z0-9_.-]+\.ps1$')
}
# Free-text parameters of the trusted fleet scripts (#3068), by the script's path under the trusted folder: each
# script declares these and posts or sends the value as text, never runs or opens it. Only these names, spelled in
# full, on these scripts: PowerShell binds a shortened name to a longer parameter (-Body to a -BodyFile it writes),
# and a script without the parameter binds the value to another one by position. A path parameter (-Dir, -RepoDir,
# -Config, -ApkDir...) is never here: a script reads or runs what it names, so its value is checked like any word.
$script:FreeTextParams = @{
    'clear.ps1'              = @('Note', 'Reason')
    'qa-pass.ps1'            = @('Note', 'Reason')
    'close-issue.ps1'        = @('Reason', 'Evidence')
    'qa/share.ps1'           = @('Text', 'Subject')
    'qa/dev-mail-thread.ps1' = @('Subject', 'Body')
    'qa/dev-mail-move.ps1'   = @('Subject')
}
# The command with the value of each free-text parameter of a trusted script run blanked to "" (#3068), so a note
# such as "just a note" or "covers clear.test.ps1" isn't read as command words. Only when the command is one part
# that runs a script listed in FreeTextParams, as the command word or as a trusted PowerShell run's -File; and only
# a value that is one whole quoted word right after one of that script's `-<Param>` words, which no shell expands:
# single-quoted, or double-quoted with no `$` (a doubled quote inside stays literal in both shells). A value holding
# a `"` (other than its own quotes) or a `\` is kept: Windows PowerShell 5.1 passes a value to powershell.exe
# without escaping either, so `'a \" -Config x'` or a trailing `\` would hand the script parameters the check never
# saw. The command is returned unchanged when anything could make the quotes read differently in bash and
# PowerShell: a backtick, a backslash before a quote, a typographic quote (PowerShell closes a string on one), a
# newline, or a quote left open. A value naming the trusted folder (or a short name) is kept: a write into the copy
# is what the check exists for. Anything else in the command is checked as before.
function Get-MaskedTrustedRun([string]$Text, [string]$Dir) {
    # Never throws: the hook treats an error as exit 1, which lets the command through unchecked (#3074 review).
    # On any error the text comes back unmasked, which is checked as strictly as before #3068.
    try { return (Get-MaskedTrustedRunCore $Text $Dir) } catch { return $Text }
}
function Get-MaskedTrustedRunCore([string]$Text, [string]$Dir) {
    if (-not $Dir -or -not $Text) { return $Text }
    if ($Text -match '[`\r\n\u2018-\u201F]' -or $Text -match '\\[''"]') { return $Text }
    if (@(Get-CommandParts $Text | Where-Object { $_.Trim() }).Count -ne 1) { return $Text }
    # Words split at whitespace outside quotes, with their place in the text.
    $spans = [System.Collections.Generic.List[object]]::new()
    $quote = [char]0
    $start = -1
    for ($i = 0; $i -le $Text.Length; $i++) {
        $end = $i -eq $Text.Length
        $c = if ($end) { [char]' ' } else { $Text[$i] }
        if ($quote -ne [char]0) {
            if ($end) { return $Text }
            if ($c -eq $quote) { $quote = [char]0 }
            continue
        }
        if ([char]::IsWhiteSpace($c)) {
            if ($start -ge 0) { $spans.Add(@($start, ($i - $start))); $start = -1 }
            continue
        }
        if ($start -lt 0) { $start = $i }
        if ($c -eq "'" -or $c -eq '"') { $quote = $c }
    }
    if ($spans.Count -lt 3) { return $Text }
    $first = $Text.Substring($spans[0][0], $spans[0][1])
    $script = $null
    if ((Test-InTrusted $first $Dir) -and $first.Trim("'", '"') -match '\.(ps1|sh)$') { $script = $first }
    elseif (Test-TrustedPowerShellRun $Text $Dir) {
        $words = @($Text.Trim() -split '\s+' | Where-Object { $_ })
        # The first -File, in any case, as Test-TrustedPowerShellRun and powershell.exe take it (-file, -FILE).
        for ($w = 1; $w -lt $words.Count - 1; $w++) { if ($words[$w] -eq '-File') { $script = $words[$w + 1]; break } }
    }
    if (-not $script -or -not (Test-InTrusted $script $Dir)) { return $Text }
    $relative = ($script.Trim("'", '"') -replace '\\', '/').Substring($Dir.Length)
    $params = @($script:FreeTextParams.GetEnumerator() | Where-Object { $_.Key -eq $relative } | ForEach-Object { $_.Value })
    if ($params.Count -eq 0) { return $Text }
    $trustedName = (($Dir.TrimEnd('/') -replace '/scripts/fleet$', '') -split '/')[-1]
    $out = [System.Text.StringBuilder]::new($Text)
    # Right to left, so each span's place stays valid as earlier ones are replaced.
    for ($k = $spans.Count - 1; $k -ge 1; $k--) {
        $name = $Text.Substring($spans[$k - 1][0], $spans[$k - 1][1])
        if ($name -notmatch '^-([A-Za-z]+)$' -or $Matches[1] -notin $params) { continue }
        $value = $Text.Substring($spans[$k][0], $spans[$k][1])
        if ($value -notmatch '^(''(?:[^''"\\]|'''')*''|"(?:[^"$\\]|"")*")$') { continue }
        if ($value.Substring(1, $value.Length - 2) -match '"') { continue }
        $plain = $value -replace '\\', '/'
        if ($plain.IndexOf($Dir.TrimEnd('/'), [StringComparison]::OrdinalIgnoreCase) -ge 0) { continue }
        if ($trustedName.Length -ge 4 -and $plain.IndexOf($trustedName, [StringComparison]::OrdinalIgnoreCase) -ge 0) { continue }
        if ($value -match '~\d') { continue }
        [void]$out.Remove($spans[$k][0], $spans[$k][1]).Insert($spans[$k][0], '""')
    }
    return $out.ToString()
}
function Test-BranchBuildCommand([string]$Text, [string]$Seat, [string]$Trusted = $env:MAILCRANE_FLEET_TRUSTED) {
    if ($Seat -notin $script:BranchBuildSeats) { return $false }
    $dir = ConvertTo-TrustedDir $Trusted
    $parts = @(Get-CommandParts $Text)
    if (Test-PlainCommand $Text $parts $dir) { return $false }
    # A trusted script's free-text values (-Note "...", -Reason '...') are text, not command words (#3068).
    # $parts is split again from the blanked text, so the git/gh check below doesn't read a note either.
    $Text = Get-MaskedTrustedRun $Text $dir
    $parts = @(Get-CommandParts $Text)
    if (Test-DynamicCommand $Text) { return $true }
    # A command word with a path separator outside the trusted copy (core\target\debug\mailcrane-cli, bin/tool,
    # "C:/x/y.exe"): a file the branch committed or built, whatever its extension (PowerShell fills one in from
    # PATHEXT). A command word is the first word after a separator, bracket, brace, backtick or keyword.
    # Separators inside quoted text don't start a command (a -Reason "a; b/c"); a $( or backtick has asked already.
    # A leading NAME=value (GIT_EXTERNAL_DIFF=ci/differ git diff, GIT_CONFIG_*) sets what the command runs: it asks.
    # A trusted path counts only as a command word: anywhere else (cp x <trusted>/y, cd <trusted>) it asks below.
    $masked = [regex]::Replace($Text, '"[^"]*"|''[^'']*''', { param($m) $m.Value -replace '[;&|(){}!\r\n]', ' ' })
    $commandWords = [System.Collections.Generic.List[string]]::new()
    foreach ($segment in ($masked -split '[;&|(){}\r\n`!]+')) {
        $w = @($segment.Trim() -split '\s+' | Where-Object { $_ })
        $i = 0
        # Keywords, `time -p` and redirections (2>x, <in) stand before the command word.
        while ($i -lt $w.Count -and ($w[$i] -in @('then', 'do', 'else', 'elif', 'if', 'while', 'until', 'coproc', 'select', 'time', '-p', '-not') -or
                $w[$i] -match '^(\d*|&)[<>]')) { $i++ }
        if ($i -ge $w.Count) { continue }
        if ($w[$i] -match '^[A-Za-z_][A-Za-z0-9_]*\+?=') { return $true }
        if ($w[$i] -match '[/\\]' -and -not (Test-InTrusted $w[$i] $dir)) { return $true }
        if ($w[$i] -match '^(start|cygstart)(\.exe)?$') { return $true }
    }
    # The trusted copy is excused only as the first word of a part (after a `&`): a `!`, `(` or keyword before it
    # can leave it an argument of the command before (Copy-Item x -Exclude ! <trusted>/y).
    foreach ($part in $parts) {
        $pw = @($part.Trim() -split '\s+' | Where-Object { $_ })
        if ($pw.Count -gt 0) { $commandWords.Add($pw[0]) }
    }
    $single = @($parts | Where-Object { $_.Trim() }).Count -eq 1
    foreach ($part in $parts) {
        # git or gh outside the exception (a part that writes a file, runs a program or reaches into the trusted copy),
        # wherever it stands in the part and however it's written (/usr/bin/git, "git", command git).
        $partTokens = Get-BuildTokens $part
        $gitLeaf = @($partTokens | Where-Object { (($_ -split '/')[-1]) -match '^(git|gh)(\.exe)?$' }).Count -gt 0
        if ($gitLeaf -and -not (Test-PlainCommand $part.Trim() @($part) $dir)) { return $true }
    }
    $trustedPs = $single -and (Test-TrustedPowerShellRun $Text $dir)
    $first = $true
    $words = @($Text -split '\s+' | Where-Object { $_ })
    # The first -File in any case (-file, -FILE), as Test-TrustedPowerShellRun takes it (#3074 review).
    $trustedFile = $null
    if ($trustedPs) { for ($w = 1; $w -lt $words.Count - 1; $w++) { if ($words[$w] -eq '-File') { $trustedFile = $words[$w + 1]; break } } }
    # The trusted folder named another way (~/..., a relative path, its parent then a cd): its name asks too.
    $trustedName = if ($dir) { (($dir.TrimEnd('/') -replace '/scripts/fleet$', '') -split '/')[-1] } else { $null }
    foreach ($word in $words) {
        if (Test-InTrusted $word $dir) {
            # Only as the command (or a trusted PowerShell run's -File): an argument is a write or a cd into the copy.
            # Each command word excuses one occurrence: the same path again as an argument still asks.
            if ($word -ceq $trustedFile) { $trustedFile = $null }
            elseif (-not $commandWords.Remove($word)) { return $true }
            # A trusted path is skipped as a script, but a heavy script still asks: it builds the checkout.
            if ((($word.Trim("'", '"') -replace '\\', '/') -split '/')[-1] -match $script:BuildLeaf) { return $true }
            continue
        }
        if ($trustedName -and $trustedName.Length -ge 4 -and ($word -replace "['`"\\]", '').IndexOf($trustedName, [StringComparison]::OrdinalIgnoreCase) -ge 0) { return $true }
        # A Windows short name (MAILCR~1/FLEET-~1) reaches any folder, the trusted copy too, without naming it.
        if ($word -match '~\d') { return $true }
        foreach ($t in (Get-BuildTokens $word)) {
            $leaf = ($t -split '/')[-1]
            if ($leaf -match $script:BuildLeaf) { return $true }
            if ($leaf -match $script:RunLeaf -and -not ($trustedPs -and $first)) { return $true }
            if ($t -match $script:ScriptFile -or $t -match '(^|/)scripts/') { return $true }
            # A file of the checkout run by path (./tool, bin/x.exe): it could be anything the branch committed.
            if ($t -match '^\.\.?/' -or ($t -match '/' -and $leaf -match '\.(exe|com|msi|scr)$')) { return $true }
            # Build output as an argument (find -exec core/target/debug/x, awk system(...)), and find's own runners.
            if ($t -match '(^|/)(target(-[^/]*)?|build)/' -or $t -match '^-(exec|execdir|ok|okdir)$') { return $true }
        }
        $first = $false
    }
    return $false
}

function Test-HeavyCommand([string]$Text) {
    foreach ($part in (Get-CommandParts $Text)) {
        if (Test-HeavyPart $part) { return $true }
    }
    return $false
}

# An unattended review or QA seat (start-fleet -Unattended sets MAILCRANE_UNATTENDED=1, #2770) has nobody to answer a
# prompt, so a call that would ask is refused with the command to run instead: a relative scripts/fleet/<name> (the PR
# branch's copy) and a trusted script with a pipe or other operator after it (the allow rule matches only the whole
# command) both end in a prompt otherwise. Returns the refusal text, or $null when the call is neither.
# True when a part of the command runs a trusted .ps1 or .sh (directly or as powershell -File): a read of one is not a call.
function Get-UnattendedTrustedCall([string[]]$Parts, [string]$Dir) {
    foreach ($part in $Parts) {
        $w = @($part.Trim() -split '\s+' | Where-Object { $_ })
        if ($w.Count -eq 0) { continue }
        if ((Test-InTrusted $w[0] $Dir) -and $w[0] -match '\.(ps1|sh)$') { return $true }
        if (Test-TrustedPowerShellRun $part $Dir) { return $true }
    }
    return $false
}
function Get-UnattendedFleetHint([string]$Text, [string]$Trusted, [bool]$WouldAsk = $true) {
    $dir = ConvertTo-TrustedDir $Trusted
    if (-not $dir) { return $null }
    $parts = @(Get-CommandParts $Text | Where-Object { $_.Trim() })
    $rel = [regex]::Match($Text, '(?i)(?:^|[\s"''=/\\])(?:\./|\.\\)?scripts[/\\]fleet[/\\]([A-Za-z0-9_./-]+\.(?:ps1|sh))')
    $viaTrusted = $Text.Replace('\', '/').IndexOf($dir, [StringComparison]::OrdinalIgnoreCase) -ge 0
    if ($WouldAsk -and $rel.Success -and -not $viaTrusted) {
        $name = $rel.Groups[1].Value
        $run = if ($name.EndsWith('.sh')) { "$dir$name <arguments>" } else { "powershell -NoProfile -File $dir$name <arguments>" }
        return "Refused (#2770): this seat is unattended and has a pull request branch checked out, so a relative scripts/fleet/$name would be the branch's own copy, and a prompt would hang with nobody to answer it. " +
            "Run the trusted copy, typed out in full, with the same arguments and no pipe or other command after it: $run   " +
            "The form works for the scripts this seat is allowed (wake-gate, findings, merge-check, qa/*, ...); heavy.ps1 and heavy.sh are refused on unattended review and QA, so judge the branch from CI. " +
            "Example: powershell -NoProfile -File ${dir}wake-gate.ps1 -Seat $($env:DEV_SYNC_SEAT -replace '^mailbot\.', '') -Woken"
    }
    if ($viaTrusted -and $parts.Count -gt 1 -and (Get-UnattendedTrustedCall $parts $dir)) {
        return "Refused (#2770): this seat is unattended, and a trusted fleet script followed by a pipe or another command (| head, | Select-Object, && ..., ;) matches no pre-approved rule, so it would wait for a prompt nobody answers. " +
            "Run the script alone, typed out in full, with no pipe: powershell -NoProfile -File ${dir}<name>.ps1 <arguments>   Read the whole output, or run the filter as a separate command afterwards."
    }
    return $null
}

# The shared ask rules (#2774): on an unattended seat, of any kind, each becomes a deny in the settings, and this says why
# and what to do instead. Returns the refusal text for one command part, or $null.
function Get-UnattendedAskRefusal([string]$Part) {
    $trusted = if ($env:MAILCRANE_FLEET_TRUSTED) { $env:MAILCRANE_FLEET_TRUSTED } else { '<trusted>' }
    $seatName = ([string]$env:DEV_SYNC_SEAT) -replace '^mailbot\.', ''
    # A dev seat may lease-push its own branch (it rebases on a conflict); every other seat never force-pushes.
    $devSeat = $seatName -match '^dev\d*$'
    # Only the command position counts: a commit message or a comment body that mentions a command is not that command.
    $masked = $Part -replace '"[^"]*"', '""' -replace "'[^']*'", "''"
    if (-not $devSeat -and $masked -match '(?i)^\s*(&\s+)?git(\.exe)?(\s+-C\s+\S+|\s+-c\s+\S+)*\s+push(\s|$)' -and $masked -match '(?i)\s--force-with-lease') {
        return 'Refused (#2774): this seat is unattended and never force-pushes, so a lease push would wait for a prompt nobody answers. Push normally.'
    }
    if ($masked -match '(?i)^\s*(&\s+)?gh(\.exe)?\s+workflow\s+run(\s|$)') {
        return "Refused (#2774): this seat is unattended, so gh workflow run would wait for a prompt nobody answers. Ask the lead in your channel; for goldens use $trusted/record-goldens.ps1 (scripts/fleet/record-goldens.ps1)."
    }
    if ($masked -match '(?i)^\s*(&\s+)?lychee(\.exe)?\s') {
        # The allowed form is lychee --offline --config <path>; any other dash token is an extra flag.
        $flags = @(($masked -split '\s+') | Select-Object -Skip 1 | Where-Object { $_ -match '^-' -and $_ -notin @('--offline', '--config') })
        if ($flags.Count -gt 0) {
            return "Refused (#2774): this seat is unattended, so lychee with extra flags would wait for a prompt nobody answers. Run the allowed form without extra flags: lychee --offline --config $trusted/lychee.toml <path>."
        }
    }
    return $null
}

# What the hook does when it can't check a command (#3075): an exception anywhere in it, or a tool call that isn't
# JSON. Exit 1 would be a non-blocking error to Claude Code, and the command would run unchecked. Review and QA seats
# fail closed: the "ask" decision, or exit 2 when unattended. Other seats are let through, as the #602 refusal is
# best effort, with the error on stderr.
function Exit-Unchecked([string]$Why) {
    if ($env:DEV_SYNC_SEAT -notin $script:BranchBuildSeats) {
        [Console]::Error.WriteLine("heavy-guard: could not check this command ($Why); let through, as this isn't a review or QA seat.")
        exit 0
    }
    if ($env:MAILCRANE_UNATTENDED -eq '1') {
        [Console]::Error.WriteLine("Refused (#3075): heavy-guard could not check this command ($Why), and an unattended review or QA seat refuses a command it can't check. Try it again, written more simply; if it keeps failing, post in alerts.")
        exit 2
    }
    $reason = "Asks (#3075): heavy-guard could not check this command ($Why), so on a review or QA seat it asks instead of letting it run unchecked."
    $out = [ordered]@{ hookSpecificOutput = [ordered]@{ hookEventName = 'PreToolUse'; permissionDecision = 'ask'; permissionDecisionReason = $reason } }
    [Console]::Out.WriteLine(($out | ConvertTo-Json -Compress -Depth 4))
    exit 0
}

# Tests call the functions above directly (scripts/fleet/test-heavy.ps1).
if ($env:MAILCRANE_HEAVY_GUARD_LIB -eq '1') { return }
# Not a fleet seat: the fleet's rules don't bind anyone else.
if (-not $env:DEV_SYNC_SEAT) { exit 0 }

# Everything below runs inside one try: an exception fails closed on review and QA (Exit-Unchecked). `exit` inside
# it is not an exception, so the decisions below stand as written.
try {
$raw = [Console]::In.ReadToEnd()
if (-not $raw) { exit 0 }
try {
    $call = $raw | ConvertFrom-Json
} catch {
    Exit-Unchecked 'the tool call is not JSON'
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
# A test hook (heavy-guard-failclosed.test.ps1), honoured only on review and QA and only after the refusals above, so
# it can't weaken them: from here an exception only turns a let-through or an ask into an ask or a refusal.
if ($env:MAILCRANE_HEAVY_GUARD_THROW -eq '1' -and $env:DEV_SYNC_SEAT -in $script:BranchBuildSeats) { throw 'MAILCRANE_HEAVY_GUARD_THROW is set' }
if ($env:MAILCRANE_UNATTENDED -eq '1') {
    foreach ($part in $parts) {
        $why = Get-UnattendedAskRefusal $part
        if ($why) { [Console]::Error.WriteLine($why); exit 2 }
    }
}
$unattendedSeat = $env:MAILCRANE_UNATTENDED -eq '1' -and $env:DEV_SYNC_SEAT -in $script:BranchBuildSeats
if ($unattendedSeat) {
    $hint = Get-UnattendedFleetHint $text $env:MAILCRANE_FLEET_TRUSTED (Test-BranchBuildCommand $text $env:DEV_SYNC_SEAT)
    if ($hint) { [Console]::Error.WriteLine($hint); exit 2 }
}
if (Test-BranchBuildCommand $text $env:DEV_SYNC_SEAT) {
    if ($unattendedSeat) {
        [Console]::Error.WriteLine('Refused (#2770, #2621): this seat is unattended and judges a branch it did not write from CI results, so a command that could run the branch''s build tools, scripts or tests (it may be a build tool, a shell or interpreter, or a script outside the trusted copy; the check fails closed) is refused instead of asking. ' +
            'Use gh pr checks and the run''s logs, and ' + $(if ($env:MAILCRANE_FLEET_TRUSTED) { 'run fleet scripts as powershell -NoProfile -File <trusted>/<name>.ps1 <arguments> from the trusted folder (' + $env:MAILCRANE_FLEET_TRUSTED + '), with no pipe.' } else { 'note that no trusted folder is set (MAILCRANE_FLEET_TRUSTED is empty), so no fleet script can run here: post in alerts and stop.' }))
        exit 2
    }
    # The hook's "ask" decision (code.claude.com/docs/en/hooks, PreToolUse decision control): a prompt, in every
    # permission mode; auto mode's classifier doesn't decide it.
    $reason = "Asks every time on the review and QA seats (#2621): this may run a build tool, a shell or interpreter, or a " +
        "script from a branch this seat didn't write (the check fails closed), so the branch's build.rs, Gradle " +
        "scripts, scripts/ and tests could run with this seat's permissions. Trusted fleet scripts run from <trusted>/. " +
        "Judge the branch from CI's results (gh pr checks, the run's logs and artifacts) and its CI-built APK instead."
    $out = [ordered]@{ hookSpecificOutput = [ordered]@{ hookEventName = 'PreToolUse'; permissionDecision = 'ask'; permissionDecisionReason = $reason } }
    [Console]::Out.WriteLine(($out | ConvertTo-Json -Compress -Depth 4))
    exit 0
}
exit 0
} catch {
    Exit-Unchecked "an error in the hook: $($_.Exception.Message -replace '[\r\n]+', ' ')"
}
