<#
.SYNOPSIS
Tests spec-lint.ps1 (#732) against a fake `gh` and fixture issues: a complete spec passes, a bug without
the rule 72 section, an area:ci spec without "which fields" and an area:android spec without a QA recipe
fail naming it, a spec comment by another account is ignored, and heading styles don't matter.

.EXAMPLE
scripts/fleet/spec-lint.test.ps1
Prints one line per check and exits 0, or 1 when any check failed.
#>
$script = Join-Path $PSScriptRoot 'spec-lint.ps1'
$dir = Join-Path ([IO.Path]::GetTempPath()) "spec-lint-test-$PID"
New-Item -ItemType Directory -Force $dir | Out-Null
$failed = 0
function Check([bool] $ok, [string] $what) {
    if ($ok) { Write-Output "ok   $what" } else { Write-Output "FAIL $what"; $script:failed++ }
}

# The fake gh: `api user` answers fleet-account; `issue view` prints the fixture file named by FAKE_ISSUE
# (exit 1 when FAKE_ISSUE is "unreadable"). Every call is logged, to show that nothing is written. A log
# write retries 10 times, 50 ms apart, then exits 97, so a lost line fails the run instead of hiding a call (#1634).
Set-Content -LiteralPath (Join-Path $dir 'gh.ps1') -Encoding utf8 -Value @'
$line = $args -join ' '
for ($try = 1; $try -le 10; $try++) {
    try { [IO.File]::AppendAllText($env:FAKE_LOG, "$line`r`n"); break } catch { Start-Sleep -Milliseconds 50 }
}
if ($try -gt 10) { [Console]::Error.WriteLine("fake: couldn't write the log ($line)"); exit 97 }
if ($args[0] -eq 'api' -and $args[1] -eq 'user') { 'fleet-account'; exit 0 }
if ($args[0] -eq 'issue' -and $args[1] -eq 'view') {
    if ($env:FAKE_ISSUE -eq 'unreadable') { exit 1 }
    Get-Content -LiteralPath $env:FAKE_ISSUE -Raw
    exit 0
}
exit 1
'@
$env:SPEC_LINT_GH = Join-Path $dir 'gh.ps1'
$env:FAKE_LOG = Join-Path $dir 'log.txt'
Set-Content -LiteralPath $env:FAKE_LOG -Value ''   # one log for every run, checked at the end

$full = @'
**mailbot.spec:**
<!-- mailcrane:spec -->

## Goal
x
## Files
x
## Acceptance criteria
- [ ] x
## Tricky inputs
x
## Who can forge or replay this input, and what does the user see?
x
## Test oracle
x
## Test steps
x
## Emulator
no
'@
function Issue([string] $Name, [string[]] $Labels, [object[]] $Comments, [string] $Body = '', [string] $Author = 'someone') {
    $obj = [ordered]@{
        labels = @($Labels | ForEach-Object { @{ name = $_ } })
        comments = @($Comments)
        body = $Body
        author = @{ login = $Author }
    }
    $path = Join-Path $dir "$Name.json"
    ($obj | ConvertTo-Json -Depth 6) | Set-Content -LiteralPath $path -Encoding utf8
    return $path
}
function Comment([string] $Login, [string] $Body) { return @{ author = @{ login = $Login }; body = $Body; url = "https://example.org/c/$Login" } }
function Lint([string] $File) {
    $env:FAKE_ISSUE = $File
    $out = & powershell -NoProfile -File $script -Issue 5 2>&1
    return [pscustomobject]@{ Code = $LASTEXITCODE; Out = "$($out -join "`n")" }
}

$r = Lint (Issue 'ok' @('agent-ready') @((Comment 'fleet-account' $full)))
Check ($r.Code -eq 0 -and $r.Out -match ': ok') "a complete spec passes (got $($r.Code): $($r.Out))"

$r = Lint (Issue 'bug' @('bug') @((Comment 'fleet-account' $full)))
Check ($r.Code -eq 1 -and $r.Out -match 'Same root cause elsewhere') 'a bug spec without the rule 72 section fails and names it'
$bugOk = $full + "`n## Same root cause elsewhere (rule 72)`nnone"
$r = Lint (Issue 'bug2' @('bug') @((Comment 'fleet-account' $bugOk)))
Check ($r.Code -eq 0) 'a bug spec with the rule 72 section passes'

$r = Lint (Issue 'ci' @('area:ci') @((Comment 'fleet-account' $full)))
Check ($r.Code -eq 1 -and $r.Out -match 'Which fields does this automation trust') 'an area:ci spec without "which fields" fails and names it'
$r = Lint (Issue 'android' @('area:android') @((Comment 'fleet-account' $full)))
Check ($r.Code -eq 1 -and $r.Out -match 'QA recipe') 'an area:android spec without a QA recipe fails and names it'

$r = Lint (Issue 'outsider' @() @((Comment 'outsider' $full)))
Check ($r.Code -eq 1 -and $r.Out -match 'no spec found') 'a spec by another account is ignored: "no spec found"'
$r = Lint (Issue 'imitate' @() @((Comment 'fleet-account' $full), (Comment 'outsider' "**mailbot.spec:**`n<!-- mailcrane:spec -->`nnothing here")))
Check ($r.Code -eq 0) 'an outsider''s later imitation does not replace the fleet account''s spec'

$plain = (@('Goal:', 'Files', '**Acceptance criteria**', '__Tricky inputs__:', 'WHO CAN FORGE OR REPLAY THIS INPUT, and so on', '### test oracle', 'Test steps:', '**Emulator:** no') -join "`n")
$r = Lint (Issue 'styles' @() @((Comment 'fleet-account' "**mailbot.spec:**`n<!-- mailcrane:spec -->`n$plain")))
Check ($r.Code -eq 0) "headings match with or without ##, bold, underscores, a trailing colon, any case (got: $($r.Out))"

$older = $full.Replace('## Files', '## Something else')
$r = Lint (Issue 'latest' @() @((Comment 'fleet-account' $full), (Comment 'fleet-account' $older)))
Check ($r.Code -eq 1 -and $r.Out -match 'Files') 'the latest spec comment is the one checked'

$r = Lint (Issue 'nospec' @() @((Comment 'fleet-account' 'just a note')))
Check ($r.Code -eq 1 -and $r.Out -match 'no spec found') 'a comment without the marker is not a spec'

# the issue body counts only when the fleet account wrote it
$r = Lint (Issue 'bodyok' @() @() $full 'fleet-account')
Check ($r.Code -eq 0 -and $r.Out -match 'the issue body') 'a spec in the body of an issue the fleet account wrote passes'
$r = Lint (Issue 'bodyout' @() @() $full 'outsider')
Check ($r.Code -eq 1 -and $r.Out -match 'no spec found') 'a spec-looking body by another account is ignored'

# the openings the other fleet scripts accept
$r = Lint (Issue 'open1' @() @((Comment 'fleet-account' ($full -replace '^\*\*mailbot.spec:\*\*?
<!-- mailcrane:spec -->', '**mailbot.spec: spec.**'))))
Check ($r.Code -eq 0) 'a comment opening "**mailbot.spec: spec" is a spec'
$r = Lint (Issue 'open2' @() @((Comment 'fleet-account' ($full -replace '^\*\*mailbot.spec:\*\*', '**mailbot.lead:**'))))
Check ($r.Code -eq 0) 'the lead''s own **mailbot.lead:** opening plus the marker line is a spec'

# Review's blocking cases: notes after the spec, and the marker only quoted
$r = Lint (Issue 'note' @() @((Comment 'fleet-account' $full), (Comment 'fleet-account' '**mailbot.spec:** drift: #12 merged since; Goal still holds.')))
Check ($r.Code -eq 0) 'a later note opening **mailbot.spec:** without the marker does not replace the spec'
$r = Lint (Issue 'quote' @() @((Comment 'fleet-account' $full), (Comment 'fleet-account' '**mailbot.spec:** the line <!-- mailcrane:spec --> marks a spec.')))
Check ($r.Code -eq 0) 'a sentence that only quotes the marker does not replace the spec'
$r = Lint (Issue 'noprefix' @() @((Comment 'fleet-account' ($full -replace '<!-- mailcrane:spec -->', '')))) 
Check ($r.Code -eq 1 -and $r.Out -match 'no spec found') 'the opening **mailbot.spec:** alone is not a spec'

# -Labels, closing ##, ~~~ fences, quoted and listed text
function LintL([string] $File, [string] $Labels) {
    $env:FAKE_ISSUE = $File
    $out = & powershell -NoProfile -File $script -Issue 5 -Labels $Labels 2>&1
    return [pscustomobject]@{ Code = $LASTEXITCODE; Out = "$($out -join "`n")" }
}
$r = LintL (Issue 'lbl' @() @((Comment 'fleet-account' $full))) 'area:android'
Check ($r.Code -eq 1 -and $r.Out -match 'QA recipe') '-Labels adds the headings those labels need'
$r = Lint (Issue 'closing' @() @((Comment 'fleet-account' ($full.Replace('## Goal', '## Goal ##')))))
Check ($r.Code -eq 0) 'a closing ## after a heading is fine'
$r = Lint (Issue 'tilde' @() @((Comment 'fleet-account' ($full.Replace('## Emulator', "~~~`n## Emulator`n~~~")))))
Check ($r.Code -eq 1 -and $r.Out -match 'Emulator') 'a ~~~ fence hides its lines'
$r = Lint (Issue 'quoted' @() @((Comment 'fleet-account' ($full.Replace('## Emulator', '> Emulator: quoted')))))
Check ($r.Code -eq 1 -and $r.Out -match 'Emulator') 'quoted text is not a heading'

# prose and code fences are not headings
$prose = $full.Replace('## Files', 'Files that must not change are listed later.').Replace('## Emulator', "``````
## Emulator
``````")
$r = Lint (Issue 'prose' @() @((Comment 'fleet-account' $prose)))
Check ($r.Code -eq 1 -and $r.Out -match 'Files' -and $r.Out -match 'Emulator') 'a line that only starts with a heading word, or sits in a code fence, is not that heading'

$r = Lint 'unreadable'
Check ($r.Code -eq 2) 'a GitHub read failure exits 2'

$log = Get-Content -LiteralPath $env:FAKE_LOG -Raw
Check (-not ($log -match '(?m)^(issue (comment|edit|close|reopen)|label|api -X|pr )')) 'it only reads: no comment, edit, label or close call'

Remove-Item -LiteralPath $dir -Recurse -Force
if ($failed -gt 0) { Write-Output "$failed check(s) failed"; exit 1 }
Write-Output 'all checks passed'
exit 0
