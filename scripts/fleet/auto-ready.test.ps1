<#
.SYNOPSIS
Tests ci.yml's auto-ready step (#639, #981): it marks a green fleet draft ready only with the PR's
self-review line, unless every file is docs, and never with wip.

.DESCRIPTION
Runs the step's own script, cut out of .github/workflows/ci.yml, under Git's bash (not WSL's, which can
come first on PATH) with a fake gh: a bash function that answers each `gh pr view --json <field>` from
the case's values and records `gh pr ready`. Nothing reaches GitHub. The review-thread check (#2368) runs
the real review-threads.ps1 and gh-call.ps1 under pwsh, with $AUTO_READY_GH pointing at a .cmd shim that
answers the GraphQL query from a file, because pwsh can't see the bash function.
#>
$ErrorActionPreference = 'Stop'
$failed = 0
function Check([bool] $Ok, [string] $What) {
    if ($Ok) { return }
    Write-Host "FAIL: $What" -ForegroundColor Red
    $script:failed++
}

# The review-thread check runs under pwsh; without it the cases would pass by skipping, so say so and fail.
if (-not (Get-Command pwsh -ErrorAction SilentlyContinue)) { Write-Host 'FAIL: pwsh is not on PATH; the review-thread cases need it' -ForegroundColor Red; exit 1 }

# Git's bash: up from git.exe (Git\cmd, Git\bin or Git\mingw64\bin) to the folder holding bin\bash.exe.
$gitExe = (Get-Command git -ErrorAction Stop).Source
$bash = $null
$up = Split-Path $gitExe -Parent
for ($i = 0; $i -lt 4 -and $up -and -not $bash; $i++) {
    $bash = @((Join-Path $up 'bin\bash.exe'), (Join-Path $up 'usr\bin\bash.exe')) | Where-Object { Test-Path $_ } | Select-Object -First 1
    $up = Split-Path $up -Parent
}
if (-not $bash) { Write-Host "FAIL: no Git bash next to $gitExe" -ForegroundColor Red; exit 1 }

# The step's script: the block under "Mark a green fleet draft ready"'s `run: |`, dedented.
$yaml = [IO.File]::ReadAllText((Join-Path $PSScriptRoot '..\..\.github\workflows\ci.yml')) -replace "`r", ''
$lines = $yaml -split "`n"
$start = [Array]::FindIndex($lines, [Predicate[string]] { param($l) $l -match '^\s+- name: Mark a green fleet draft ready\s*$' })
Check ($start -ge 0) 'the auto-ready step is in ci.yml'
$run = [Array]::FindIndex($lines, $start, [Predicate[string]] { param($l) $l -match '^\s+run: \|\s*$' })
$indent = ($lines[$run + 1] -replace '^(\s*).*$', '$1').Length
$body = foreach ($l in $lines[($run + 1)..($lines.Count - 1)]) {
    if ($l.Trim() -and ($l -replace '^(\s*).*$', '$1').Length -lt $indent) { break }
    if ($l.Length -ge $indent) { $l.Substring($indent) } else { '' }
}
$stepScript = $body -join "`n"
Check ($stepScript -match 'gh pr ready') 'the step script was cut out whole'

$dir = Join-Path ([IO.Path]::GetTempPath()) "auto-ready-test-$PID"
New-Item -ItemType Directory -Force -Path $dir | Out-Null
$unix = $dir -replace '\\', '/'
# The fake gh: answers from files in the case's directory, records `pr ready`.
$prelude = @'
gh() {
  if [ "$1 $2" = "pr ready" ]; then echo ready >> "$FAKE/calls"; return 0; fi
  # #1200: main's self-review.pattern (the real file, or none), the PR's comments, and a comment posted.
  if [ "$1" = api ]; then
    case "$2" in
      */contents/scripts/fleet/self-review.pattern\?ref=main) if [ -f "$FAKE/pattern" ]; then cat "$FAKE/pattern"; else return 1; fi ;;
      */issues/*/comments) cat "$FAKE/comments" ;;
      # #2368: main's review-threads.ps1 and gh-call.ps1 (the real files), unless the case says they aren't on main.
      */contents/scripts/fleet/review-threads.ps1\?ref=main|*/contents/scripts/fleet/gh-call.ps1\?ref=main)
        if [ -f "$FAKE/nofetch" ]; then return 1; fi
        f="${2%%\?*}"
        if [ -f "$FAKE/broken" ] && [ "${f##*/}" = review-threads.ps1 ]; then echo 'function Get-UnresolvedThreads { throw "boom @everyone" }'; else cat "$FAKE_SRC/${f##*/}"; fi ;;
      graphql) cat "$FAKE/threads" ;;
      *) echo "fake gh: unexpected $*" >&2; return 1 ;;
    esac
    return 0
  fi
  if [ "$1 $2" = "pr comment" ]; then
    prev=""; for a in "$@"; do [ "$prev" = "--body" ] && printf '%s\n' "$a" >> "$FAKE/comments"; prev="$a"; done
    echo comment >> "$FAKE/commented"; return 0
  fi
  field=""; prev=""
  for a in "$@"; do [ "$prev" = "--json" ] && field="$a"; prev="$a"; done
  case "$field" in
    isDraft) cat "$FAKE/draft" ;;
    author) cat "$FAKE/author" ;;
    headRefOid) cat "$FAKE/head" ;;
    labels) cat "$FAKE/labels" ;;
    files) cat "$FAKE/files" ;;
    body) cat "$FAKE/body" ;;
    *) echo "fake gh: unexpected $*" >&2; return 1 ;;
  esac
}
'@
# The gh program pwsh runs for the thread query: answers with the case's threads file; a missing file fails like gh.
[IO.File]::WriteAllText("$dir\gh-shim.cmd", "@echo off`r`ntype `"%THREADS_FILE%`"`r`n")
[IO.File]::WriteAllText("$dir\step.sh", ($prelude + "`n" + $stepScript + "`n"))

# One case: returns whether the step marked the PR ready, and its output.
function Invoke-AutoReady([string] $Labels = 'fleet', [string[]] $Files = @('core/src/lib.rs'), [string] $Body = '',
    [string] $Draft = 'true', [string] $Head = 'abc123', [string] $Author = 'fleet-account', [switch] $NoPattern,
    [switch] $KeepComments, [string] $Threads = '{"data":{"repository":{"pullRequest":{"reviewThreads":{"pageInfo":{"hasNextPage":false},"nodes":[]}}}}}',
    [switch] $NoFetch, [switch] $NoThreadsFile, [switch] $Broken) {
    Remove-Item -Force "$dir\calls", "$dir\commented" -ErrorAction SilentlyContinue
    if (-not $KeepComments) { [IO.File]::WriteAllText("$dir\comments", '') }
    if ($NoPattern) { Remove-Item -Force "$dir\pattern" -ErrorAction SilentlyContinue }
    else { Copy-Item -Force (Join-Path $PSScriptRoot 'self-review.pattern') "$dir\pattern" }
    $utf8 = New-Object Text.UTF8Encoding $false
    [IO.File]::WriteAllText("$dir\draft", "$Draft`n", $utf8)
    [IO.File]::WriteAllText("$dir\author", "$Author`n", $utf8)
    [IO.File]::WriteAllText("$dir\head", "$Head`n", $utf8)
    [IO.File]::WriteAllText("$dir\labels", "$Labels`n", $utf8)
    [IO.File]::WriteAllText("$dir\files", (($Files -join "`n") + "`n"), $utf8)
    [IO.File]::WriteAllText("$dir\body", ($Body -replace "`r", ''), $utf8)
    $utf8t = New-Object Text.UTF8Encoding $false
    if ($NoThreadsFile) { Remove-Item -Force "$dir\threads" -ErrorAction SilentlyContinue } else { [IO.File]::WriteAllText("$dir\threads", $Threads, $utf8t) }
    if ($Broken) { [IO.File]::WriteAllText("$dir\broken", '') } else { Remove-Item -Force "$dir\broken" -ErrorAction SilentlyContinue }
    if ($NoFetch) { [IO.File]::WriteAllText("$dir\nofetch", '') } else { Remove-Item -Force "$dir\nofetch" -ErrorAction SilentlyContinue }
    $env:FAKE_SRC = ($PSScriptRoot -replace '\\', '/'); $env:AUTO_READY_GH = "$dir\gh-shim.cmd"; $env:THREADS_FILE = "$dir\threads"
    $env:RUNNER_TEMP = "$unix/runner"; $env:FAKE = $unix; $env:PR = '7'; $env:TESTED = 'abc123'; $env:REPO = 'o/n'; $env:GH_TOKEN = 'unused'
    # Continue: under Stop, Windows PowerShell turns the step's stderr into a terminating error, and the
    # test would crash instead of reporting a FAIL.
    $ErrorActionPreference = 'Continue'
    $out = & $bash "$unix/step.sh" 2>&1 | ForEach-Object { "$_" }
    $code = $LASTEXITCODE
    $ErrorActionPreference = 'Stop'
    $commented = if (Test-Path "$dir\commented") { @(Get-Content "$dir\commented").Count } else { 0 }
    [pscustomobject]@{ Ready = (Test-Path "$dir\calls"); Out = ($out -join "`n"); Code = $code; Commented = $commented }
}

$line = 'Self-review: done (3 findings, 3 fixed)'
$r = Invoke-AutoReady -Body "Closes #1`nOwner: mailbot.dev1"
Check (-not $r.Ready -and $r.Code -eq 0 -and $r.Out -match 'stays a draft \(#981\)') "no self-review line keeps it a draft (ready=$($r.Ready), exit $($r.Code): $($r.Out))"
# #1200: the exact form is commented once; a later run with the marker already there doesn't repeat it.
Check ($r.Commented -eq 1) "no self-review line: the required form is commented ($($r.Commented); $($r.Out))"
$posted = [IO.File]::ReadAllText("$dir\comments")
Check ($posted -match [regex]::Escape('Self-review: done (medium, <n> findings, <m> fixed)') -and $posted -match 'may be left out' -and $posted -match 'next time before the first push' -and $posted -match 'next line') "the comment gives the form and says remarks go on the next line: $posted"
$r = Invoke-AutoReady -Body "Closes #1`nOwner: mailbot.dev1" -KeepComments
Check (-not $r.Ready -and $r.Commented -eq 0) "the form is commented only once ($($r.Commented))"
$r = Invoke-AutoReady -Body "Closes #1`nSelf-review: done (8 findings, 6 fixed, 1 kept)"
Check (-not $r.Ready) "remarks inside the brackets keep it a draft ($($r.Out))"
$r = Invoke-AutoReady -Body "Closes #1`n$line" -NoPattern
Check (-not $r.Ready -and $r.Out -match "Can't read main's") "main's pattern unreadable: stays a draft ($($r.Out))"
$r = Invoke-AutoReady -Body "Closes #1`nOwner: mailbot.dev1`n$line"
Check ($r.Ready -and $r.Code -eq 0) "with the self-review line it goes ready (ready=$($r.Ready), exit $($r.Code): $($r.Out))"
$r = Invoke-AutoReady -Body "Closes #1`r`n  Self-review: done (1 finding, 0 fixed)`r`n"
Check ($r.Ready) "an indented line, one finding, CRLF body: ready ($($r.Out))"
$r = Invoke-AutoReady -Body 'Self-review: done (<n> findings, <m> fixed)'
Check (-not $r.Ready) "the template's placeholder isn't a self-review ($($r.Out))"
# #1615: the line may record the /code-review level, in either case; the numbers stay required.
$r = Invoke-AutoReady -Body "Closes #1`nSelf-review: done (high, 8 findings, 6 fixed)"
Check ($r.Ready) "a line with the level goes ready ($($r.Out))"
$r = Invoke-AutoReady -Body "Closes #1`nSelf-review: done (High, 1 finding, 0 fixed)"
Check ($r.Ready) "a capitalised level goes ready ($($r.Out))"
$r = Invoke-AutoReady -Body "Closes #1`nSelf-review: done (high, <n> findings, <m> fixed)"
Check (-not $r.Ready) "a level with the placeholder numbers isn't a self-review ($($r.Out))"
$r = Invoke-AutoReady -Body "Closes #1`nSelf-review: done (skipped, 0 findings, 0 fixed)"
Check (-not $r.Ready) "a word that isn't a level keeps it a draft ($($r.Out))"
$r = Invoke-AutoReady -Body 'Closes #1' -Files @('docs/fleet.md', 'website/content/docs/faq.md', '.claude/agents/mailcrane-dev.md', 'docs/changelog.d/1.internal.md')
Check ($r.Ready) "a docs-only PR goes ready without the line ($($r.Out))"
$r = Invoke-AutoReady -Body 'Closes #1' -Files @('docs/fleet.md', 'scripts/fleet/merge.ps1')
Check (-not $r.Ready) "docs plus a script needs the line ($($r.Out))"
$r = Invoke-AutoReady -Body 'Closes #1' -Files @(1..100 | ForEach-Object { "docs/p$_.md" })
Check (-not $r.Ready) "100 files may be cut short: not counted as docs-only ($($r.Out))"
$r = Invoke-AutoReady -Body 'Closes #1' -Files @('README.md', 'CONTRIBUTING.md', 'docs/changelog.d/1.internal.md')
Check ($r.Ready) "top-level .md files count as docs ($($r.Out))"
$r = Invoke-AutoReady -Body 'Closes #1' -Files @('core/README.md', 'docs/a.md')
Check (-not $r.Ready) "a .md file under core/ isn't top-level docs ($($r.Out))"
$r = Invoke-AutoReady -Body 'Bump a dependency' -Author 'app/renovate'
Check ($r.Ready) "Renovate's PRs are exempt, as in merge.ps1 ($($r.Out))"
$r = Invoke-AutoReady -Body "Closes #1`n<!-- for example`nSelf-review: done (4 findings, 4 fixed)`n-->"
Check (-not $r.Ready) "a line inside an HTML comment doesn't count ($($r.Out))"
$r = Invoke-AutoReady -Labels 'fleet wip' -Body $line
Check (-not $r.Ready -and $r.Out -match 'Labelled wip') "wip keeps it a draft even with the line ($($r.Out))"
# #1075: the body names its issue, outside HTML comments; Renovate's are exempt (above).
$r = Invoke-AutoReady -Body "Tidies the parser.`n$line"
Check (-not $r.Ready -and $r.Out -match 'names no issue') "no issue named keeps it a draft ($($r.Out))"
$r = Invoke-AutoReady -Body "<!-- Closes #1 -->`n$line"
Check (-not $r.Ready) "a Closes inside an HTML comment doesn't count ($($r.Out))"
$r = Invoke-AutoReady -Body "Part of #5.`n$line"
Check (-not $r.Ready) "a bare Part of keeps it a draft ($($r.Out))"
$r = Invoke-AutoReady -Body "Part of #5, remaining: the Android half.`n$line"
Check ($r.Ready) "Part of with what's left goes ready ($($r.Out))"
$r = Invoke-AutoReady -Body "Part of o/n#5, item 3`n$line"
Check ($r.Ready) "Part of this repo's #5 with an item goes ready ($($r.Out))"
$r = Invoke-AutoReady -Body "No issue: a docs note.`n$line"
Check ($r.Ready) "No issue with a reason goes ready ($($r.Out))"
$r = Invoke-AutoReady -Body "No issue:`n`n$line"
Check (-not $r.Ready) "No issue with no reason on its line keeps it a draft ($($r.Out))"
# Review round 1: an empty "remaining:" isn't what's left (merge.ps1 refuses it too), and ~~~ code is code.
$r = Invoke-AutoReady -Body "Part of #5, remaining:`n$line"
Check (-not $r.Ready) "an empty remaining keeps it a draft ($($r.Out))"
$r = Invoke-AutoReady -Body "~~~`nCloses #1`n~~~`n$line"
Check (-not $r.Ready) "a Closes inside a ~~~ block doesn't count ($($r.Out))"
# #2372: a body starting with U+FEFF (one or two) gets the verdict of the same body without it.
$bom = [string][char]0xFEFF
$r = Invoke-AutoReady -Body "${bom}Closes #1`n$line"
Check ($r.Ready) "a BOM before the first line: ready like the plain body ($($r.Out))"
$r = Invoke-AutoReady -Body "$bom${bom}No issue: a docs note.`n$line"
Check ($r.Ready) "two BOMs before No issue: ready ($($r.Out))"
$r = Invoke-AutoReady -Body "${bom}$line`nNo issue: x"
Check ($r.Ready) "a BOM before the Self-review line: ready ($($r.Out))"
$r = Invoke-AutoReady -Body "${bom}<!-- Closes #1 -->`n$line"
Check (-not $r.Ready) "a BOM then an HTML comment: the comment is still dropped ($($r.Out))"
$r = Invoke-AutoReady -Body "Tidies.`n${bom}No issue: x`n$line"
Check (-not $r.Ready) "a mid-body U+FEFF is kept: its No issue line doesn't match ($($r.Out))"
$r = Invoke-AutoReady -Labels 'docs' -Body $line
Check (-not $r.Ready) "no fleet label: left alone ($($r.Out))"
$r = Invoke-AutoReady -Head 'def456' -Body $line
Check (-not $r.Ready) "pushed to since the run: left to its own CI ($($r.Out))"
$r = Invoke-AutoReady -Draft 'false' -Body $line
Check (-not $r.Ready) "not a draft: nothing to do ($($r.Out))"

# #2368: unresolved review threads keep a green draft a draft. The default case above has no threads.
function New-Threads($Nodes, [bool] $Next = $false) {
    @{ data = @{ repository = @{ pullRequest = @{ reviewThreads = @{ pageInfo = @{ hasNextPage = $Next }; nodes = @($Nodes) } } } } } | ConvertTo-Json -Depth 10 -Compress
}
function New-Thread([string] $Body = 'please fix', [string] $Path = 'a.rs', [int] $Line = 3, [bool] $Resolved = $false, [bool] $Outdated = $false) {
    @{ isResolved = $Resolved; isOutdated = $Outdated; path = $Path; line = $Line; comments = @{ nodes = @(@{ url = 'https://github.com/o/n/pull/7#r1'; body = $Body }) } }
}
$ok = "Closes #1`n$line"
$r = Invoke-AutoReady -Body $ok -NoFetch
Check ($r.Ready -and $r.Out -match 'Review-thread check skipped') "threads script not on main: check skipped, ready ($($r.Out))"
$r = Invoke-AutoReady -Body $ok
Check ($r.Ready -and $r.Commented -eq 0) "no threads: ready, no comment ($($r.Out))"
$r = Invoke-AutoReady -Body $ok -Threads (New-Threads (New-Thread -Resolved $true))
Check ($r.Ready) "only resolved threads: ready ($($r.Out))"
$one = New-Threads (New-Thread)
$r = Invoke-AutoReady -Body $ok -Threads $one
Check (-not $r.Ready -and $r.Code -eq 0 -and $r.Commented -eq 1 -and $r.Out -match 'a\.rs:3' -and $r.Out -match 'stays a draft \(#2368\)') "one open thread: draft, exit 0, one comment, listed ($($r.Code), $($r.Commented): $($r.Out))"
$posted = [IO.File]::ReadAllText("$dir\comments")
Check ($posted -match '<!-- auto-ready:threads [0-9a-f]{12} -->' -and $posted -match 'a\.rs:3' -and $posted -match 'ready\.ps1 -Pr 7') "the comment has the marker, the thread and ready.ps1 ($posted)"
$r = Invoke-AutoReady -Body $ok -Threads $one -KeepComments
Check (-not $r.Ready -and $r.Commented -eq 0) "the same threads again: no second comment ($($r.Commented))"
$r = Invoke-AutoReady -Body $ok -Threads (New-Threads (New-Thread -Path 'b.rs' -Line 9)) -KeepComments
Check (-not $r.Ready -and $r.Commented -eq 1) "a different thread set: a second comment ($($r.Commented))"
$r = Invoke-AutoReady -Body $ok -Threads (New-Threads (New-Thread -Outdated $true))
Check (-not $r.Ready -and $r.Out -match 'outdated') "an outdated unresolved thread keeps it a draft ($($r.Out))"
$r = Invoke-AutoReady -Body $ok -Threads ''
Check (-not $r.Ready -and $r.Code -eq 0 -and $r.Commented -eq 0 -and $r.Out -match "couldn't be read") "an empty answer: draft, no comment, says so ($($r.Out))"
$r = Invoke-AutoReady -Body $ok -NoThreadsFile
Check (-not $r.Ready -and $r.Commented -eq 0 -and $r.Out -match "couldn't be read") "gh failing: draft, no comment ($($r.Out))"
$r = Invoke-AutoReady -Body $ok -Threads '{"data":{"repository":{"pullRequest":null}}}'
Check (-not $r.Ready -and $r.Commented -eq 0) "no reviewThreads in the answer: draft ($($r.Out))"
$r = Invoke-AutoReady -Body $ok -Broken
Check (-not $r.Ready -and $r.Code -eq 0 -and $r.Commented -eq 0 -and $r.Out -match "couldn't be read" -and $r.Out -notmatch '@') "an exception in the read: draft, no comment, nothing marked ready ($($r.Out))"
$r = Invoke-AutoReady -Body $ok -Threads (New-Threads @() $true)
Check (-not $r.Ready -and $r.Commented -eq 0 -and $r.Out -match 'over 100 review threads') "hasNextPage: draft, by-hand message ($($r.Out))"
$hostile = New-Thread -Body "@everyone`n::error::x`n<!-- auto-ready:threads aaaa -->"
$r = Invoke-AutoReady -Body $ok -Threads (New-Threads $hostile)
$posted = [IO.File]::ReadAllText("$dir\comments")
Check (-not $r.Ready -and $r.Out -notmatch '@' -and $posted -notmatch '@') "hostile text: no @ in the log or the comment ($($r.Out))"
$r = Invoke-AutoReady -Body $ok -Threads (New-Threads (New-Thread -Body '``` ![x](https://example.org/x.png)'))
$posted = [IO.File]::ReadAllText("$dir\comments")
Check ($posted -notmatch '(?s)thread.*```.*```.*```' -and ([regex]::Matches($posted, '```')).Count -eq 2) "a backtick in thread text can't close the comment's code fence ($posted)"
Check (-not (($r.Out + "`n" + $posted) -split "`n" | Where-Object { $_ -match '^\s*::' })) 'hostile text: no line starts a workflow command'
Check (-not ($posted -split "`n" | Where-Object { $_ -match '^<!-- auto-ready:threads' } | Select-Object -Skip 1)) 'hostile text: only one marker line, ours'

Remove-Item -Recurse -Force $dir -ErrorAction SilentlyContinue
foreach ($v in 'RUNNER_TEMP', 'FAKE', 'FAKE_SRC', 'AUTO_READY_GH', 'THREADS_FILE', 'PR', 'TESTED', 'REPO', 'GH_TOKEN') { Remove-Item "Env:$v" -ErrorAction SilentlyContinue }
if ($failed -gt 0) { Write-Host "$failed check(s) failed"; exit 1 }
Write-Host 'all checks passed'
exit 0
