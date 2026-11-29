<#
.SYNOPSIS
Tests qa-shots.ps1 (#915) against a fake `gh`, like close-issue.test.ps1.

.DESCRIPTION
A successful post (only .png/.webp under 5 MB, uploaded under pr-<n>/<sha>/, one comment with captions,
raw URLs and the head), the skip on a duplicate head (and no skip for an outsider's marker), an upload
or comment failure as a warning with exit 0, refusal of a folder outside qa-artifacts, and -Backfill
(open and recently merged PRs only, none already posted).

.EXAMPLE
scripts/fleet/qa-shots.test.ps1
Prints "ok" and exits 0, or the failed checks and exits 1.
#>
$script = Join-Path $PSScriptRoot 'qa-shots.ps1'
$dir = Join-Path ([IO.Path]::GetTempPath()) "qa-shots-test-$PID"
$root = Join-Path $dir 'qa-artifacts'
New-Item -ItemType Directory -Force $root, (Join-Path $dir 'outside') | Out-Null
$failed = 0
function Check([bool] $Ok, [string] $What) {
    if (-not $Ok) { Write-Host "FAIL: $What" -ForegroundColor Red; $script:failed++ }
}

$fake = Join-Path $dir 'gh.ps1'
Set-Content -LiteralPath $fake -Encoding utf8 -Value @'
$all = $args -join ' '
$d = $env:FAKE_DIR
$log = Join-Path $d 'calls.txt'
if ($args[0] -eq 'api' -and $args[1] -eq 'user') { 'fleet-account'; exit 0 }
if ($args[0] -eq 'api' -and $args[1] -match '^repos/.+/issues/(\d+)/comments$') {
    $f = Join-Path $d "comments-$($Matches[1]).json"
    if (Test-Path $f) { Get-Content -Raw $f } else { '[]' }
    exit 0
}
if ($args[0] -eq 'api' -and $args[1] -eq '-X' -and $args[2] -eq 'PUT') {
    if ($env:FAKE_PUT_FAIL) { exit 1 }
    $i = [array]::IndexOf($args, '--input')
    $json = Get-Content -Raw $args[$i + 1] | ConvertFrom-Json
    Add-Content $log "put $($args[3]) $([Convert]::FromBase64String($json.content).Length)"
    '{}'; exit 0
}
if ($args[0] -eq 'api' -and $args[1] -match '/contents/') { exit 1 }
if ($args[0] -eq 'issue' -and $args[1] -eq 'comment') {
    if ($env:FAKE_COMMENT_FAIL) { exit 1 }
    $i = [array]::IndexOf($args, '--body-file')
    Add-Content $log "comment $($args[2])"
    Set-Content -Encoding UTF8 (Join-Path $d "body-$($args[2]).md") (Get-Content -Raw -Encoding UTF8 $args[$i + 1])
    exit 0
}
if ($args[0] -eq 'pr' -and $args[1] -eq 'view' -and $all -match '--jq \.headRefOid') { 'abc1234def5678901234567890123456789abcde'; exit 0 }
if ($args[0] -eq 'pr' -and $args[1] -eq 'view') {
    $f = Join-Path $d "pr-$($args[2]).json"
    if (Test-Path $f) { Get-Content -Raw $f; exit 0 }
    exit 1
}
exit 1
'@

function New-Png([string] $Path, [int] $Bytes = 100) {
    New-Item -ItemType Directory -Force (Split-Path $Path) | Out-Null
    [IO.File]::WriteAllBytes($Path, [byte[]]::new($Bytes))
}
New-Png (Join-Path $root '893-abc1234/settings-dark-2.0x.png')
New-Png (Join-Path $root '893-abc1234/inbox_light.webp')
New-Png (Join-Path $root '893-abc1234/huge.png') (5MB + 1)
Set-Content (Join-Path $root '893-abc1234/notes.txt') 'not an image'
New-Png (Join-Path $dir 'outside/secret.png')

$env:QA_SHOTS_GH = $fake
$env:QA_SHOTS_ROOT = $root
$env:FAKE_DIR = $dir
$env:DEV_SYNC_SEAT = 'mailbot.qa'
$calls = Join-Path $dir 'calls.txt'
$manifest = Join-Path $root 'qa-shots-manifest.txt'
# A live run as QA does it (#936): a -DryRun first, which writes the manifest, then the run itself. -Raw
# runs exactly the arguments given, for the manifest's own checks.
function Invoke-Shots([string[]] $Arguments, [switch] $Raw) {
    if (-not $Raw -and $Arguments -notcontains '-DryRun') {
        & powershell -NoProfile -ExecutionPolicy Bypass -File $script @($Arguments + '-DryRun') | Out-Null
    }
    Remove-Item -LiteralPath $calls -ErrorAction SilentlyContinue
    Get-ChildItem $dir -Filter 'body-*.md' | Remove-Item
    $out = (& powershell -NoProfile -ExecutionPolicy Bypass -File $script @Arguments) -join "`n"
    [pscustomobject]@{ Code = $LASTEXITCODE; Out = $out; Calls = @(if (Test-Path $calls) { Get-Content $calls }) }
}

try {
    # A successful post.
    $r = Invoke-Shots @('-Pr', '893')
    Check ($r.Code -eq 0) "exit 0 (got $($r.Code)):`n$($r.Out)"
    Check (($r.Calls -match '^put ') -join '|' -eq 'put repos/mailcrane/qa-screenshots/contents/pr-893/abc1234/inbox_light.webp 100|put repos/mailcrane/qa-screenshots/contents/pr-893/abc1234/settings-dark-2.0x.png 100') "only .png/.webp under 5 MB, under pr-<n>/<short sha>/ (got $($r.Calls -join '|'))"
    Check ($r.Out -match 'left out huge\.png: over 5 MB') 'an image over 5 MB is named and left out'
    Check (@($r.Calls -match '^comment 893$').Count -eq 1) 'one comment'
    $body = Get-Content -Raw -Encoding UTF8 (Join-Path $dir 'body-893.md')
    Check ($body -match ('\*\*Settings, dark, 2\.0' + [char]0x00D7 + '\*\*')) "a caption from the file name:`n$body"
    Check ($body -match [regex]::Escape('![Inbox, light](https://raw.githubusercontent.com/mailcrane/qa-screenshots/main/pr-893/abc1234/inbox_light.webp)')) "inline raw URL:`n$body"
    Check ($body -match '^\*\*mailbot\.qa:\*\* Screenshots of `abc1234`' -and $body -match '<!-- qa-shots pr-893 abc1234 -->') "signed, with the head and the marker:`n$body"

    # The same head again: skipped. An outsider's marker doesn't count.
    "[{`"body`":`"x\n<!-- qa-shots pr-893 abc1234 -->`",`"user`":{`"login`":`"fleet-account`"}}]" | Set-Content (Join-Path $dir 'comments-893.json')
    $r = Invoke-Shots @('-Pr', '893')
    Check ($r.Code -eq 0 -and $r.Calls.Count -eq 0 -and $r.Out -match 'already has the screenshots of abc1234; skipped') "a duplicate head is skipped:`n$($r.Out)"
    "[{`"body`":`"<!-- qa-shots pr-893 abc1234 -->`",`"user`":{`"login`":`"someone-else`"}}]" | Set-Content (Join-Path $dir 'comments-893.json')
    $r = Invoke-Shots @('-Pr', '893')
    Check (@($r.Calls -match '^comment 893$').Count -eq 1) "an outsider's marker doesn't stop the post"
    Remove-Item (Join-Path $dir 'comments-893.json')

    # Failures are warnings, exit 0.
    $env:FAKE_PUT_FAIL = '1'
    $r = Invoke-Shots @('-Pr', '893')
    Remove-Item Env:\FAKE_PUT_FAIL
    Check ($r.Code -eq 0 -and $r.Out -match 'warning: uploading .* failed, so no comment for #893' -and @($r.Calls -match '^comment').Count -eq 0) "an upload failure: warning, exit 0, no comment (got $($r.Code)):`n$($r.Out)"
    $env:FAKE_COMMENT_FAIL = '1'
    $r = Invoke-Shots @('-Pr', '893')
    Remove-Item Env:\FAKE_COMMENT_FAIL
    Check ($r.Code -eq 0 -and $r.Out -match 'warning: the images are in .* but the comment on #893 failed') "a comment failure: warning, exit 0 (got $($r.Code)):`n$($r.Out)"

    # Folders outside qa-artifacts are refused, however they're named.
    foreach ($bad in @((Join-Path $dir 'outside'), '..\outside', '893-abc1234\..\..\outside')) {
        $r = Invoke-Shots @('-Pr', '893', '-Dir', $bad)
        Check ($r.Code -eq 2 -and $r.Out -match 'refused: .* isn''t a folder inside' -and $r.Calls.Count -eq 0) "outside qa-artifacts ($bad) is refused (got $($r.Code)):`n$($r.Out)"
    }
    $r = Invoke-Shots @('-Issue', '902')
    Check ($r.Code -eq 2 -and $r.Out -match '-Issue needs -Dir') '-Issue without -Dir is refused'
    $r = Invoke-Shots @('-Issue', '902', '-Dir', '893-abc1234')
    Check ($r.Code -eq 0 -and @($r.Calls -match '^put .*/contents/issue-902/settings-dark-2\.0x\.png').Count -eq 1) "an issue's images go under issue-<n>/:`n$($r.Calls -join "`n")"

    # Backfill: open and recently merged PRs with screenshots and no qa-shots comment yet.
    New-Png (Join-Path $root '700-1111111/old.png')
    New-Png (Join-Path $root '701-2222222/posted.png')
    New-Png (Join-Path $root '702-3333333-ci/fresh.png')
    New-Png (Join-Path $root 'explore-2026-11-29/x.png')
    New-Png (Join-Path $root '703/nosha.png')
    ('{"state":"OPEN","mergedAt":null,"headRefOid":"4444444aa"}') | Set-Content (Join-Path $dir 'pr-703.json')
    '{"state":"OPEN","mergedAt":null,"headRefOid":"abc1234def"}' | Set-Content (Join-Path $dir 'pr-893.json')
    ('{"state":"MERGED","mergedAt":"' + [datetime]::UtcNow.AddDays(-30).ToString('o') + '","headRefOid":"1111111aa"}') | Set-Content (Join-Path $dir 'pr-700.json')
    ('{"state":"MERGED","mergedAt":"' + [datetime]::UtcNow.AddDays(-1).ToString('o') + '","headRefOid":"2222222aa"}') | Set-Content (Join-Path $dir 'pr-701.json')
    ('{"state":"MERGED","mergedAt":"' + [datetime]::UtcNow.AddDays(-2).ToString('o') + '","headRefOid":"3333333aa"}') | Set-Content (Join-Path $dir 'pr-702.json')
    '[{"body":"old <!-- qa-shots pr-701 2222222 -->","user":{"login":"fleet-account"}}]' | Set-Content (Join-Path $dir 'comments-701.json')
    $r = Invoke-Shots @('-Backfill')
    $commented = @($r.Calls -match '^comment ' | ForEach-Object { ($_ -split ' ')[1] })
    Check ($r.Code -eq 0 -and ($commented -join ',') -eq '702,703,893') "backfill posts #702, #703 and #893 only (got '$($commented -join ',')'):`n$($r.Out)"
    Check (@($r.Calls -match '^put .*/contents/pr-702/3333333/fresh\.png').Count -eq 1) "the folder name's SHA is the commit shown:`n$($r.Calls -join "`n")"
    Check ($r.Out -match '#701 already has a qa-shots comment; skipped') 'a PR already posted is skipped'
    Check (@($r.Calls -match '^put .*/contents/pr-703/703/nosha\.png').Count -eq 1) "a folder with no SHA goes under its own name, never pr-<n>//:`n$($r.Calls -join "`n")"

    # #936: what QA reviews is exactly what goes up.
    Remove-Item -LiteralPath $manifest -ErrorAction SilentlyContinue
    $r = Invoke-Shots @('-Pr', '893') -Raw
    Check ($r.Code -eq 2 -and $r.Out -match "no reviewed manifest" -and $r.Calls.Count -eq 0) "a live run without a manifest is refused (got $($r.Code)):`n$($r.Out)"
    Remove-Item (Join-Path $dir 'comments-893.json') -ErrorAction SilentlyContinue
    $r = Invoke-Shots @('-Pr', '893', '-DryRun') -Raw
    $listed = @(Get-Content $manifest | Where-Object { $_ -and -not $_.StartsWith('#') })
    Check (($listed -join '|') -eq '893-abc1234/inbox_light.webp|893-abc1234/settings-dark-2.0x.png' -and $r.Calls.Count -eq 0) "the dry run writes exactly the images it would upload, and uploads nothing (got '$($listed -join '|')')"
    # QA rejects one image: only the other goes up.
    @('# reviewed', '893-abc1234/inbox_light.webp') | Set-Content -Encoding UTF8 $manifest
    $r = Invoke-Shots @('-Pr', '893') -Raw
    Check ((($r.Calls -match '^put ') -join '|') -eq 'put repos/mailcrane/qa-screenshots/contents/pr-893/abc1234/inbox_light.webp 100') "a path removed from the manifest isn't uploaded (got $($r.Calls -join '|'))"
    Check ($r.Out -match 'skipped 893-abc1234/settings-dark-2\.0x\.png: not in the reviewed manifest') 'the skipped image is named'
    Check (-not (Test-Path $manifest)) 'the manifest is deleted after the live run'
    # A folder the dry run didn't list (QA added it afterwards) is skipped, not uploaded.
    @('893-abc1234/inbox_light.webp') | Set-Content -Encoding UTF8 $manifest
    New-Png (Join-Path $root '704-5555555/late.png')
    ('{"state":"OPEN","mergedAt":null,"headRefOid":"5555555aa"}') | Set-Content (Join-Path $dir 'pr-704.json')
    $r = Invoke-Shots @('-Backfill') -Raw
    Check (@($r.Calls -match 'pr-704').Count -eq 0 -and $r.Out -match '#704 skipped: none of its images are in the reviewed manifest') "the live run covers the dry-run set and nothing else:`n$($r.Out)"
    # withheld/ never goes up, even when someone lists it.
    New-Png (Join-Path $root '893-abc1234/withheld/keyboard.png')
    $r = Invoke-Shots @('-Pr', '893', '-Dir', '893-abc1234/withheld', '-DryRun') -Raw
    Check (-not ((Get-Content $manifest -Raw) -match 'withheld')) "a withheld folder is never listed:`n$(Get-Content $manifest -Raw)"
    @('893-abc1234/withheld/keyboard.png') | Set-Content -Encoding UTF8 $manifest
    $r = Invoke-Shots @('-Pr', '893', '-Dir', '893-abc1234/withheld') -Raw
    Check (@($r.Calls -match 'withheld').Count -eq 0) "withheld/ is never uploaded, even when the manifest names it:`n$($r.Calls -join "`n")"
    # A manifest line pointing outside qa-artifacts is ignored.
    @('../outside/secret.png', '893-abc1234/inbox_light.webp') | Set-Content -Encoding UTF8 $manifest
    $r = Invoke-Shots @('-Pr', '893', '-Dir', '893-abc1234') -Raw
    Check (@($r.Calls -match 'secret').Count -eq 0) 'a manifest path outside qa-artifacts is ignored'
} finally {
    Remove-Item Env:\QA_SHOTS_GH, Env:\QA_SHOTS_ROOT, Env:\FAKE_DIR, Env:\DEV_SYNC_SEAT, Env:\FAKE_PUT_FAIL, Env:\FAKE_COMMENT_FAIL -ErrorAction SilentlyContinue
    Remove-Item -Recurse -Force -LiteralPath $dir -ErrorAction SilentlyContinue
}
if ($failed -gt 0) { exit 1 }
Write-Host 'ok'
exit 0
