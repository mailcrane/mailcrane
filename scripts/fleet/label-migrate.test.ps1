<#
.SYNOPSIS
Tests label-migrate.ps1 (#1079) against a fake `gh` that keeps a repository in a state file (labels,
milestones, issues and PRs) and records every write it receives.

.DESCRIPTION
Covers: a dry run makes no write and prints "would:" lines and the counts; -Apply makes the writes in
the order the script documents (milestone m7 before any issue is given it, no label deleted before its
issues moved), as the exact call list of a four-issue fixture (plain m3; m4 with milestone m5;
enhancement; documentation) plus a closed PR and an m7 issue; a CONFLICT keeps its label and its
milestone; two mN labels on one issue conflict for both; the rename is `label edit --name`, never a
delete; a second -Apply makes no write; writes are at least 1 s apart on an injected clock; a closed
issue and a PR are included; an existing (closed) m7 milestone is reused; a 403 rate limit stops the run
with exit 3 and no further write.

.EXAMPLE
scripts/fleet/label-migrate.test.ps1
Prints "ok" and exits 0, or the failed checks and exits 1.
#>
$script = Join-Path $PSScriptRoot 'label-migrate.ps1'
$dir = Join-Path ([IO.Path]::GetTempPath()) "label-migrate-test-$PID"
New-Item -ItemType Directory -Force $dir | Out-Null
$failed = 0
function Check([bool] $Ok, [string] $What) {
    if (-not $Ok) { Write-Host "FAIL: $What" -ForegroundColor Red; $script:failed++ }
}

# The fake gh: one process per call, state in state.xml, every write appended to calls.txt.
$fake = Join-Path $dir 'gh.ps1'
Set-Content -LiteralPath $fake -Encoding utf8 -Value @'
$d = $env:FAKE_DIR
$sf = Join-Path $d "state.xml"
$st = Import-Clixml $sf
$a = @($args | ForEach-Object { "$_" })
function Save-State { Export-Clixml -InputObject $st -Path $sf -Depth 6 }
function Start-Write {
    $cf = Join-Path $d "count.txt"
    $n = 1 + $(if (Test-Path $cf) { [int](Get-Content $cf) } else { 0 })
    Set-Content $cf $n
    if ($env:FAKE_RATELIMIT_AT -and $n -ge [int]$env:FAKE_RATELIMIT_AT) { Write-Error "HTTP 403: API rate limit exceeded"; exit 1 }
    Add-Content (Join-Path $d "calls.txt") ($a -join " ")
}
function Arg-After([string] $Flag) { $i = [array]::IndexOf($a, $Flag); if ($i -ge 0) { $a[$i + 1] } }
$url = ($a | Where-Object { $_ -match "^repos/" } | Select-Object -First 1)

if ($a[0] -eq "label" -and $a[1] -eq "list") {
    ConvertTo-Json -InputObject @($st.labels | ForEach-Object { @{ name = $_.name; description = $_.description; color = $_.color } }) -Compress; exit 0
}
if ($a[0] -eq "label") {
    Start-Write
    $name = $a[2]
    switch ($a[1]) {
        "edit" {
            $l = $st.labels | Where-Object { $_.name -eq $name }
            $new = Arg-After "--name"; $desc = Arg-After "--description"
            if ($new) { $l.name = $new; foreach ($i in $st.issues) { $i.labels = @($i.labels | ForEach-Object { if ($_ -eq $name) { $new } else { $_ } }) } }
            if ($desc) { $l.description = $desc }
        }
        "create" { $st.labels += @{ name = $name; description = (Arg-After "--description"); color = (Arg-After "--color") } }
        "delete" {
            $st.labels = @($st.labels | Where-Object { $_.name -ne $name })
            foreach ($i in $st.issues) { $i.labels = @($i.labels | Where-Object { $_ -ne $name }) }
        }
    }
    Save-State; exit 0
}
if ($a[0] -eq "api" -and $url -match "/milestones\?") {
    ConvertTo-Json -InputObject @($st.milestones | ForEach-Object { @{ number = $_.number; title = $_.title } }) -Compress; exit 0
}
if ($a[0] -eq "api" -and $url -match "/issues\?state=all&labels=([^&]+)") {
    $lab = [uri]::UnescapeDataString($Matches[1])
    foreach ($i in $st.issues) {
        if (@($i.labels) -contains $lab) {
            ConvertTo-Json -InputObject ([ordered]@{ number = $i.number; state = $i.state; pull = $i.pull; milestone = $i.milestone; labels = @($i.labels) }) -Compress
        }
    }
    exit 0
}
if ($a[0] -eq "api" -and $a[1] -eq "-X") {
    Start-Write
    if ($a[2] -eq "POST" -and $url -match "/milestones$") {
        $n = 1 + ($st.milestones | ForEach-Object { $_.number } | Measure-Object -Maximum).Maximum
        $title = (Arg-After "-f") -replace "^title=", ""
        $st.milestones += @{ number = $n; title = $title }
        Save-State; "{`"number`":$n}"; exit 0
    }
    if ($a[2] -eq "PATCH" -and $url -match "/issues/(\d+)$") {
        $num = [int]$Matches[1]; $k = [int]((Arg-After "-F") -replace "^milestone=", "")
        $i = $st.issues | Where-Object { $_.number -eq $num }
        $i.milestone = ($st.milestones | Where-Object { $_.number -eq $k }).title
        Save-State; "{}"; exit 0
    }
    if ($a[2] -eq "POST" -and $url -match "/issues/(\d+)/labels$") {
        $num = [int]$Matches[1]
        $i = $st.issues | Where-Object { $_.number -eq $num }
        $i.labels = @($i.labels) + ((Arg-After "-f") -replace "^labels\[\]=", "")
        Save-State; "[]"; exit 0
    }
}
Write-Error "fake gh: unexpected call: $($a -join ' ')"; exit 1
'@

function L([string] $Name, [string] $Desc = "") { @{ name = $Name; description = $Desc; color = "E3EAFF" } }
function Issue([int] $N, [string[]] $Labels, $Milestone = $null, [string] $State = "open", [bool] $Pull = $false) {
    @{ number = $N; state = $State; pull = $Pull; milestone = $Milestone; labels = @($Labels) }
}
function Set-Fixture($Labels, $Milestones, $Issues) {
    Remove-Item -Force (Join-Path $dir "calls.txt"), (Join-Path $dir "count.txt") -ErrorAction SilentlyContinue
    Export-Clixml -InputObject @{ labels = @($Labels); milestones = @($Milestones); issues = @($Issues) } -Path (Join-Path $dir "state.xml") -Depth 6
}
function Get-State { Import-Clixml (Join-Path $dir "state.xml") }
function Get-Calls { $f = Join-Path $dir "calls.txt"; if (Test-Path $f) { @(Get-Content $f) } else { @() } }

$old = "Sign-in, credentials, TLS, encryption or the sanitiser"
$repo = "mailcrane/mailcrane"
function Set-Main {
    Set-Fixture @((L "m3"), (L "m4"), (L "m5"), (L "m7"), (L "enhancement"), (L "documentation"), (L "security" $old), (L "data-loss" "old"),
        (L "area:ci"), (L "duplicate"), (L "invalid"), (L "wontfix"), (L "question")) `
        @(@{ number = 1; title = "m3" }, @{ number = 2; title = "m4" }, @{ number = 3; title = "m5" }) `
        @((Issue 1 @("m3")), (Issue 2 @("m4") "m5"), (Issue 3 @("enhancement")), (Issue 4 @("documentation") $null "closed"),
          (Issue 5 @("m3", "area:ci") $null "closed" $true), (Issue 6 @("m7") $null "closed"))
}

# The script's functions, in this scope: the fake gh runs in-process, and the clock is ours.
. $script
$env:FAKE_DIR = $dir
$env:FLEET_GH_RETRY_SECONDS = "0"
$env:FLEET_GH_RATE_WAIT_SECONDS = "0"
$script:fakeNow = [datetime]::new(2026, 12, 13, 12, 0, 0, [DateTimeKind]::Utc)
$GhClock = { $script:fakeNow }
$GhSleep = { param([int] $Milliseconds) $script:fakeNow = $script:fakeNow.AddMilliseconds($Milliseconds) }
try {
    # 1. Dry run: no write, "would:" lines, the counts, the CONFLICT, and the state unchanged.
    Set-Main
    $before = (Get-State | ConvertTo-Json -Depth 6 -Compress)
    $r = Invoke-LabelMigrate $fake $repo $false
    $text = $script:LmLines -join "`n"
    Check ((Get-Calls).Count -eq 0 -and $GhWriteTimes.Count -eq 0) "dry run: no write reaches gh"
    Check ((Get-State | ConvertTo-Json -Depth 6 -Compress) -eq $before) "dry run: the repository is unchanged"
    Check ($text -match "would: gh label edit enhancement --name feature" -and $text -match "count m3: 2" -and $text -match "CONFLICT #2 label m4 milestone m5") "dry run prints would-lines, the counts and the CONFLICT"
    Check ($text -match "count m3: 2 \(NOTE: #1079 recorded 6\)") "a count that differs from the recorded one is a note"
    Check ($r.Planned -ge 15 -and $r.Failed -eq 0) "dry run: counts the planned writes ($($r.Planned))"

    # 2. -Apply: the exact calls, in order.
    $GhWriteTimes.Clear()
    $r = Invoke-LabelMigrate $fake $repo $true
    $calls = Get-Calls
    $expected = @(
        "api -X POST repos/$repo/milestones -f title=m7",
        "api -X PATCH repos/$repo/issues/1 -F milestone=1",
        "api -X PATCH repos/$repo/issues/5 -F milestone=1",
        "api -X PATCH repos/$repo/issues/6 -F milestone=4",
        "label edit enhancement --name feature --repo $repo",
        "label create area:docs --color BFD0FF --description Documentation --repo $repo",
        "api -X POST repos/$repo/issues/4/labels -f labels[]=area:docs",
        "label delete documentation --yes --repo $repo",
        "label create blocked --color B60205 --description Waiting on something outside this item (see its comments) --repo $repo",
        "label create no-fixture --color c5def5 --description A protocol or MIME change that has no fixture on purpose (see the PR) --repo $repo",
        "label edit security --description Sign-in, credentials, TLS, encryption or the sanitiser. An area, not a vulnerability report. --repo $repo",
        "label edit data-loss --description A bug that can lose mail or data. Reports count open ones as serious. --repo $repo",
        "label delete m3 --yes --repo $repo",
        "label delete m5 --yes --repo $repo",
        "label delete m7 --yes --repo $repo",
        "label delete duplicate --yes --repo $repo",
        "label delete invalid --yes --repo $repo",
        "label delete wontfix --yes --repo $repo",
        "label delete question --yes --repo $repo"
    )
    Check (($calls -join "`n") -eq ($expected -join "`n")) "-Apply makes exactly the documented calls in order; got:`n$($calls -join "`n")"
    $st = Get-State
    $byNum = @{}; foreach ($i in $st.issues) { $byNum[[int]$i.number] = $i }
    Check ($byNum[1].milestone -eq "m3" -and $byNum[5].milestone -eq "m3" -and $byNum[6].milestone -eq "m7") "plain, PR and closed issues got their milestones (m7 included)"
    Check (@($st.milestones | Where-Object { $_.title -eq "m7" }).Count -eq 1) "milestone m7 was created once"
    $postM7 = [array]::IndexOf($calls, $expected[0]); $patch6 = [array]::IndexOf($calls, $expected[3])
    Check ($postM7 -eq 0 -and $postM7 -lt $patch6) "milestone m7 is created before an issue is given it"
    Check ($byNum[2].milestone -eq "m5" -and @($byNum[2].labels) -contains "m4" -and @($st.labels | Where-Object { $_.name -eq "m4" }).Count -eq 1) "a CONFLICT (m4, milestone m5) changes nothing and keeps the m4 label"
    Check ($r.Kept -contains "m4" -and $r.Kept.Count -eq 1) "the kept labels are the CONFLICTs' only"
    $lastPatch = (0..($calls.Count - 1) | Where-Object { $calls[$_] -match "-X PATCH" } | Select-Object -Last 1)
    $firstMDelete = (0..($calls.Count - 1) | Where-Object { $calls[$_] -match "label delete m\d" } | Select-Object -First 1)
    Check ($lastPatch -lt $firstMDelete) "no mN label is deleted before its issues were moved"
    Check (-not ($calls | Where-Object { $_ -match "label delete enhancement" }) -and ($calls | Where-Object { $_ -match "label edit enhancement --name feature" })) "the rename is label edit --name, never a delete"
    Check (@($st.labels | Where-Object { $_.name -eq "feature" }).Count -eq 1 -and @($byNum[3].labels) -contains "feature") "an issue keeps its label through the rename (now feature)"
    Check (@($byNum[4].labels) -contains "area:docs" -and -not (@($byNum[4].labels) -contains "documentation")) "the closed documentation issue moved to area:docs"
    $sec = $st.labels | Where-Object { $_.name -eq "security" }
    Check ($sec.description -eq "Sign-in, credentials, TLS, encryption or the sanitiser. An area, not a vulnerability report.") "security's description changed"
    Check (@($st.labels | Where-Object { $_.name -in @("blocked", "no-fixture", "area:docs", "area:ci") }).Count -eq 4) "blocked, no-fixture and area:docs exist; area:ci untouched"

    # 3. Pacing: every write was paced on the injected clock, at least 1 s apart.
    $gaps = @(1..($GhWriteTimes.Count - 1) | ForEach-Object { ($GhWriteTimes[$_] - $GhWriteTimes[$_ - 1]).TotalMilliseconds })
    Check ($GhWriteTimes.Count -eq $calls.Count -and @($gaps | Where-Object { $_ -lt 1000 }).Count -eq 0) "$($calls.Count) writes at least 1 s apart (smallest gap $(($gaps | Measure-Object -Minimum).Minimum) ms)"

    # 4. Idempotent: a second -Apply writes nothing and says so.
    Remove-Item -Force (Join-Path $dir "calls.txt"), (Join-Path $dir "count.txt")
    $r = Invoke-LabelMigrate $fake $repo $true
    Check ((Get-Calls).Count -eq 0 -and $r.Planned -eq 0 -and ($script:LmLines -join "`n") -match "nothing to do: 0 writes") "a second -Apply makes no write and says so"

    # 5. Two mN labels on one issue conflict for both; an existing closed m7 milestone is reused.
    Set-Fixture @((L "m3"), (L "m4"), (L "m7")) @(@{ number = 1; title = "m3" }, @{ number = 2; title = "m4" }, @{ number = 9; title = "m7" }) `
        @((Issue 7 @("m3", "m4")), (Issue 8 @("m7") $null "closed"))
    $r = Invoke-LabelMigrate $fake $repo $true
    $text = $script:LmLines -join "`n"
    $calls = Get-Calls
    Check ($text -match "CONFLICT #7 label m3" -and $text -match "CONFLICT #7 label m4") "two mN labels: a CONFLICT for both"
    Check (-not ($calls | Where-Object { $_ -match "issues/7" }) -and (($r.Kept -join ",") -eq "m3,m4")) "two mN labels: nothing changed, both labels kept"
    Check (-not ($calls | Where-Object { $_ -match "POST .*milestones" }) -and ($calls | Where-Object { $_ -match "issues/8 -F milestone=9" })) "an existing (closed) m7 milestone is used, not created"
    Check (@((Get-State).milestones).Count -eq 3) "no milestone was added or reopened"

    # 6. A label still carried (a stray wontfix) is kept.
    Set-Fixture @((L "wontfix"), (L "question"), (L "blocked"), (L "no-fixture")) @() @((Issue 9 @("wontfix") $null "closed"))
    $r = Invoke-LabelMigrate $fake $repo $true
    Check (((Get-Calls) -join "|") -eq "label delete question --yes --repo $repo" -and ($script:LmLines -join "`n") -match "kept label wontfix: 1 issue") "a label some issue still carries is kept"

    # 6b. GitHub caps a label description at 100 characters (#2242): every description the script writes is
    # within it, and a longer one is refused before any gh call, dry run or -Apply.
    Check (@(Get-LmLongDescriptions).Count -eq 0) "every description the script writes is at most 100 characters (the limit is $LmMaxDescription)"
    $allDesc = @($LmDescriptions.Values) + @($LmNewLabels | ForEach-Object { $_.Description }) + @($LmAreaDocsDescription)
    Check (@($allDesc | Where-Object { $_.Length -gt 100 }).Count -eq 0) "no planned description is over 100 characters ($(($allDesc | ForEach-Object { $_.Length }) -join ','))"
    $saved = $LmDescriptions["security"]
    $LmDescriptions["security"] = "x" * 101
    try {
        Set-Fixture @((L "security"), (L "blocked"), (L "no-fixture")) @() @()
        foreach ($apply in @($false, $true)) {
            $msg = ""
            try { [void](Invoke-LabelMigrate $fake $repo $apply) } catch { $msg = $_.Exception.Message }
            Check ($msg -match "REFUSED" -and $msg -match "security \(101 characters\)") "a 101-character description is refused (apply=$apply): $msg"
            Check ((Get-Calls).Count -eq 0) "a refused plan makes no write (apply=$apply)"
        }
    } finally { $LmDescriptions["security"] = $saved }
} finally {
    Remove-Item Env:FAKE_DIR, Env:FLEET_GH_RETRY_SECONDS, Env:FLEET_GH_RATE_WAIT_SECONDS -ErrorAction SilentlyContinue
}

# 7. The script as run: a dry run by default (exit 0, no write), then a 403 stops -Apply with exit 3.
$env:LABEL_MIGRATE_GH = $fake; $env:FAKE_DIR = $dir; $env:FLEET_GH_RETRY_SECONDS = "0"; $env:FLEET_GH_RATE_WAIT_SECONDS = "0"
try {
    Set-Main
    $out = (& powershell.exe -NoProfile -ExecutionPolicy Bypass -File $script 2>&1 | ForEach-Object { "$_" }) -join "`n"
    Check ($LASTEXITCODE -eq 0 -and (Get-Calls).Count -eq 0 -and $out -match "dry run" -and $out -match "would: gh") "without -Apply: a dry run, exit 0, no write"
    $env:FAKE_RATELIMIT_AT = "2"
    $out = (& powershell.exe -NoProfile -ExecutionPolicy Bypass -File $script -Apply 2>&1 | ForEach-Object { "$_" }) -join "`n"
    Check ($LASTEXITCODE -eq 3 -and $out -match "rate-limited") "a 403 rate limit stops the run with exit 3 (exit $LASTEXITCODE)"
    Check ((Get-Calls).Count -eq 1 -and $out -notmatch "label delete") "no write after the refused one (calls: $((Get-Calls).Count))"
} finally {
    Remove-Item Env:LABEL_MIGRATE_GH, Env:FAKE_DIR, Env:FAKE_RATELIMIT_AT, Env:FLEET_GH_RETRY_SECONDS, Env:FLEET_GH_RATE_WAIT_SECONDS -ErrorAction SilentlyContinue
    Remove-Item -Recurse -Force -LiteralPath $dir -ErrorAction SilentlyContinue
}
if ($failed -gt 0) { Write-Host "$failed check(s) failed"; exit 1 }
Write-Output "ok"
exit 0
