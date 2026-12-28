<#
.SYNOPSIS
pr-sweep's FLAKY rows (#1951, rule 141): a test that failed in CI and passed on a re-run of the same code.

.DESCRIPTION
Dot-sourced by pr-sweep.ps1. Functions over data handed in, with an $Io table of readers (Runs, Jobs, Log,
Issues, Comments), so the tests and the -Json fixture make no network call. The step never re-runs anything.
Its one write is $Io.FileIssue, used only by the MERGE-GROUP FAIL rows (#3191, at the end of this file) to open or
comment on a Flaky: issue; the fixture's is a recorder.

A candidate is a failed run or attempt of ci.yml in the last 24 h that a later run or attempt of the same
head passed: (a) a re-run attempt that passed after an earlier attempt failed, or two runs of one head_sha
(pull_request, workflow_dispatch, push), the earlier red and the later green. A run whose failed job makes
the cancel-on-* jobs cancel the rest ends "cancelled", so failure, cancelled and timed_out all count. Only a failed
job whose failed step is a test step counts (an Install toolchain failure or a job that was only cancelled is no flake).
Not covered: the merge queue. Its group commits are squashes with one parent and its runs carry no pull request,
so the PR head a later pass would have to match can't be read reliably; the rule was dropped, not guessed.
The failed test is named from the job log, the issue found by a title search.
Read-only; the cache is a local file, rebuilt when it is bad.
#>

# The test steps, as job-name pattern -> step-name pattern, copied from ci.yml (the nextest steps in test and
# windows, the Gradle tests in android-test, the fleet tests step in fleet). Anything else failing is no flake.
$FlakyTestSteps = @(
    @{ Job = '^test$'; Step = '^Run cargo xtask ci --strict --only test$' },
    @{ Job = '^windows( \(.*\))?$'; Step = '^Run cargo xtask ci --strict --only test$' },
    @{ Job = '^android-test$'; Step = '^Run cargo xtask ci --strict --only android-test$' },
    @{ Job = '^fleet( \(.*\))?$'; Step = '^Fleet script tests$' }
)
# Test-name patterns, one per log format (a fixture line for each is in pr-sweep.test.ps1).
# nextest prints a "( 679/1378)" counter between the time and the binary when it knows the total (the real log in
# fixtures/merge-group-fail/windows-4-4.log, #3191); older output has none.
$FlakyNextestPattern = '^\s*(FAIL|TIMEOUT) \[\s*[\d.]+s\](?: \(\s*\d+/\d+\))? (\S+) (\S+)$'
$FlakyGradlePattern = '^(\S+) > (.+) FAILED$'
$FlakyFleetErrorPattern = '::error title=Fleet script tests::failed: (.+)'
$FlakyFleetFailPattern = '^FAIL (.+)$'
$FlakyMaxNames = 5
$FlakyNameCap = 200
$FlakyListingTtl = [timespan]::FromMinutes(10)
$FlakyLogTtl = [timespan]::FromDays(7)
$FlakyIssueTtl = [timespan]::FromHours(1)
$FlakyMaxPages = 3
$FlakyRepeatWindow = [timespan]::FromDays(7)
$FlakyRepeatMinPrs = 2
$FlakyBackfillReads = 40
$FlakyMinRateRemaining = 500
$FlakyTrustedAuthors = @('OWNER', 'MEMBER', 'COLLABORATOR')

# A name that is safe to print: ANSI escapes and control characters gone, 200 characters at most.
function Format-FlakyName([string] $Text) {
    $t = "$Text" -replace "\x1b\[[0-9;?]*[A-Za-z]", '' -replace '[\x00-\x1f\x7f]', ''
    $t = $t.Trim()
    if ($t.Length -gt $FlakyNameCap) { $t = $t.Substring(0, $FlakyNameCap) }
    return $t
}

# A log line without the runner's timestamp prefix and ANSI colours.
function Format-FlakyLogLine([string] $Line) {
    return ("$Line" -replace "\x1b\[[0-9;?]*[A-Za-z]", '' -replace '^\s*\d{4}-\d\d-\d\dT[\d:.]+Z ', '' -replace "`r$", '' -replace '^\ufeff', '')
}

# The failed tests named in one job's log (at most 5, sanitised); an empty list when none is found.
# $Max: how many to keep (the MERGE-GROUP FAIL rows ask for one more, to say when there were more than 5).
function Get-FlakyTestNames([string] $Log, [int] $Max = $FlakyMaxNames) {
    $names = New-Object System.Collections.Generic.List[string]
    $add = {
        param($n)
        $c = Format-FlakyName $n
        if ($c -and -not $names.Contains($c) -and $names.Count -lt $Max) { $names.Add($c) }
    }
    foreach ($raw in ("$Log" -split "`n")) {
        $l = Format-FlakyLogLine $raw
        if ($l -match $FlakyNextestPattern) { & $add "$($Matches[2]) $($Matches[3])"; continue }
        if ($l -match $FlakyGradlePattern) { & $add "$($Matches[1]) > $($Matches[2])"; continue }
        if ($l -match $FlakyFleetErrorPattern) { foreach ($f in ($Matches[1] -split ',\s*')) { & $add $f }; continue }
        if ($l -match $FlakyFleetFailPattern) { & $add $Matches[1]; continue }
    }
    return , @($names)
}

# The part of a test name an issue title would carry: the last path segment, without parameters or generics.
function Get-FlakySearchName([string] $Name) {
    $n = "$Name"
    if ($n -match ' > ') { $n = ($n -split ' > ')[-1] } elseif ($n -match ' ') { $n = ($n -split ' ')[-1] }
    $n = $n -replace '<[^<>]*>', ''
    $n = @($n -split '::' | Where-Object { $_ })[-1]
    $n = $n -replace '[\[\(<].*$', ''
    $n = $n.Trim()
    if (-not $n) { return (Format-FlakyName $Name) }
    return $n
}

# The failed test-step jobs of one attempt's jobs list: id, name and the step that failed first.
function Select-FlakyTestJobs($Jobs) {
    $out = @()
    foreach ($j in @($Jobs | Where-Object { $_ })) {
        $jn = "$($j.name)"
        if (Test-CiHelperJob $jn) { continue }
        if ("$($j.conclusion)" -notin 'failure', 'timed_out') { continue }
        $first = @($j.steps | Where-Object { $_ -and "$($_.conclusion)" -in 'failure', 'timed_out' } | Sort-Object { [int]$_.number } | Select-Object -First 1)
        if ($first.Count -eq 0) { continue }
        $sn = "$($first[0].name)"
        $isTest = $false
        foreach ($t in $FlakyTestSteps) { if ($jn -match $t.Job -and $sn -match $t.Step) { $isTest = $true } }
        if (-not $isTest) { continue }
        $out += [pscustomobject]@{ Id = "$($j.id)"; Name = $jn; Step = $sn }
    }
    return , $out
}

# The candidate runs from a listing: each { Run; Attempts (the failed attempt numbers to look at); Pr }.
# Rule: only a failed run or attempt that a later one of the same code passed.
function Get-FlakyCandidates($Runs) {
    $runs = @($Runs | Where-Object { $_ })
    $cands = @()
    # (a) re-run attempts: attempt > 1 that passed means the attempts before it were red or cancelled; the jobs say which.
    foreach ($r in $runs) {
        if ("$($r.event)" -eq 'merge_group') { continue }
        if ([int]$r.run_attempt -gt 1 -and "$($r.conclusion)" -eq 'success') {
            $cands += [pscustomobject]@{ Run = $r; Attempts = @(1..([int]$r.run_attempt - 1)); Pr = $null }
        }
    }
    # (a) two runs of one head: the earlier failed (or ended cancelled by a failed job), the later passed.
    $plain = @($runs | Where-Object { "$($_.event)" -in 'pull_request', 'workflow_dispatch', 'push' })
    foreach ($g in ($plain | Group-Object { "$($_.head_sha)|$($_.event)" })) {
        $sorted = @($g.Group | Sort-Object { [datetime]$_.created_at })
        foreach ($f in $sorted) {
            if ("$($f.conclusion)" -notin 'failure', 'cancelled', 'timed_out') { continue }
            $later = @($sorted | Where-Object { "$($_.conclusion)" -eq 'success' -and [datetime]$_.created_at -gt [datetime]$f.created_at -and $_.id -ne $f.id })
            if ($later.Count -gt 0) {
                $cands += [pscustomobject]@{ Run = $f; Attempts = @(1..[math]::Max(1, [int]$f.run_attempt)); Pr = $null }
            }
        }
    }
    # The two rules can name one run twice (a re-run chain): one candidate per run, its attempts joined.
    $merged = @()
    foreach ($g in ($cands | Group-Object { "$($_.Run.id)" })) {
        $att = @($g.Group | ForEach-Object { $_.Attempts } | Sort-Object -Unique)
        $merged += [pscustomobject]@{ Run = $g.Group[0].Run; Attempts = $att; Pr = $null }
    }
    return , $merged
}

# A date as UTC, or $null when it isn't one.
function ConvertTo-FlakyUtc($Value) {
    $d = [datetime]::MinValue
    if ($null -eq $Value -or "$Value" -eq '') { return $null }
    if ($Value -is [datetime]) { return $Value.ToUniversalTime() }
    if ([datetime]::TryParse("$Value", [Globalization.CultureInfo]::InvariantCulture, [Globalization.DateTimeStyles]::AdjustToUniversal -bor [Globalization.DateTimeStyles]::AssumeUniversal, [ref] $d)) { return $d }
    return $null
}

# The issue tracking a flake, from one search's rows (number, title, state, authorAssociation, closedAt): a title
# starting "Flaky:" that holds the test's last segment as a whole word, by an author with write access. Open wins
# over closed. A closed one that was closed after the failing run ($RunAt) is the fix for this very failure: it
# counts as filed (State 'closed', Since $true); one closed before it means the test flaked again.
function Select-FlakyIssue($Found, [string] $Segment, $RunAt = $null) {
    $word = '(?<!\w)' + [regex]::Escape($Segment) + '(?!\w)'
    $ok = @($Found | Where-Object {
            $_ -and "$($_.title)" -match '^(?i)\s*flaky:' -and "$($_.title)" -match "(?i)$word" -and
            "$($_.authorAssociation)".ToUpperInvariant() -in $FlakyTrustedAuthors })
    $open = @($ok | Where-Object { "$($_.state)".ToUpperInvariant() -eq 'OPEN' } | Sort-Object { [int]$_.number })
    if ($open.Count -gt 0) { return [pscustomobject]@{ Number = [int]$open[0].number; State = 'open'; Since = $false } }
    $runUtc = ConvertTo-FlakyUtc $RunAt
    $closed = @($ok | Sort-Object { [int]$_.number })
    foreach ($c in $closed) {
        $cl = ConvertTo-FlakyUtc $c.closedAt
        if ($runUtc -and $cl -and $cl -gt $runUtc) { return [pscustomobject]@{ Number = [int]$c.number; State = 'closed'; Since = $true } }
    }
    if ($closed.Count -gt 0) { return [pscustomobject]@{ Number = [int]$closed[0].number; State = 'closed'; Since = $false } }
    return $null
}

# The cache file: { listing: {at, runs}, jobs: {key: {at, jobs}}, logs: {key: {at, names}}, issues: {name: {at, found}},
# hits: the 7-day FLAKY REPEAT ledger [{test, pr, run, kind, at}], repeatFilledAt }.
function Read-FlakyState([string] $Path) {
    $empty = @{ listing = $null; jobs = @{}; logs = @{}; issues = @{}; hits = @(); repeatFilledAt = $null; mgWritten = @{} }
    if (-not $Path -or -not (Test-Path -LiteralPath $Path)) { return $empty }
    try {
        $o = Get-Content -Raw -LiteralPath $Path | ConvertFrom-Json
        $s = @{ listing = $o.listing; jobs = @{}; logs = @{}; issues = @{}; hits = @(@($o.hits) | Where-Object { $_ -and $_.test -and $_.at -and (Test-FlakyDate $_.at) }); repeatFilledAt = $o.repeatFilledAt; mgWritten = @{} }
        foreach ($k in 'jobs', 'logs', 'issues', 'mgWritten') { if ($o.$k) { foreach ($p in $o.$k.PSObject.Properties) { $s[$k][$p.Name] = $p.Value } } }
        # Before #3191 a job list or a name list could be saved nested (one job holding every id, a list inside the list):
        # such an entry is dropped, so the next sweep reads it again.
        foreach ($key in @($s.jobs.Keys)) { if (@(@($s.jobs[$key].jobs) | Where-Object { $_ -and ($_.Id -is [array] -or $_.Name -is [array]) }).Count -gt 0) { $s.jobs.Remove($key) } }
        foreach ($key in @($s.logs.Keys)) { if (@(@($s.logs[$key].names) | Where-Object { $_ -is [array] }).Count -gt 0) { $s.logs.Remove($key) } }
        return $s
    } catch { return $empty }
}
function Save-FlakyState([string] $Path, $State) {
    if (-not $Path) { return }
    try {
        $dir = Split-Path $Path -Parent
        if ($dir -and -not (Test-Path -LiteralPath $dir)) { New-Item -ItemType Directory -Force $dir | Out-Null }
        $State | ConvertTo-Json -Depth 12 | Set-Content -LiteralPath $Path -Encoding utf8
    } catch { Write-Warning "pr-sweep: flaky cache not saved: $($_.Exception.Message)" }
}
function Test-FlakyDate($Value) { $d = [datetime]::MinValue; return [datetime]::TryParse("$Value", [ref] $d) }
function Test-FlakyFresh($Entry, [datetime] $Now, [timespan] $Ttl) {
    if (-not $Entry -or -not $Entry.at) { return $false }
    try { return (($Now - ([datetime]$Entry.at).ToUniversalTime()) -lt $Ttl) } catch { return $false }
}

# The FLAKY rows. $Io: Runs (-> the run objects of the last 24 h, plus Capped via a second property), Jobs (runId, attempt -> jobs or $null),
# Log (jobId -> text or $null when gone), Issues (search name -> rows or $null).
# Returns { Rows; Notes }. A reader that fails gives $null: that part is skipped, never an error (a failed issue search shows "issue search failed", unflagged).
function Get-FlakeTestRows($Io, $State, [datetime] $Now) {
    $notes = @()
    $now = $Now.ToUniversalTime()
    $iso = { param($d) $d.ToString('o') }
    $runs = $null
    if (Test-FlakyFresh $State.listing $now $FlakyListingTtl) {
        $runs = @($State.listing.runs); $capped = [bool]$State.listing.capped
    } else {
        $res = & $Io.Runs
        if ($null -eq $res) { return [pscustomobject]@{ Rows = @(); Notes = @('flaky: the CI run list could not be read, so no flake was checked.') } }
        $runs = @(@($res.Runs) | Where-Object { $_ -and $_.created_at -and (Test-FlakyDate $_.created_at) }); $capped = [bool]$res.Capped
        $State.listing = @{ at = (& $iso $now); runs = $runs; capped = $capped }
    }
    if ($capped) { $notes += 'flaky: listing capped (more than 300 CI runs in 24 h; the oldest are missed).' }
    $cands = Get-FlakyCandidates $runs; $cands = @($cands)
    $rows = @()
    foreach ($c in $cands) {
        $r = $c.Run
        $pr = if ($c.Pr) { $c.Pr } elseif (@($r.pull_requests).Count -gt 0 -and $r.pull_requests[0].number) { [int]$r.pull_requests[0].number } else { $null }
        foreach ($att in $c.Attempts) {
            $jk = "$($r.id)/$att"
            $failedJobs = $null
            if (Test-FlakyFresh $State.jobs[$jk] $now $FlakyLogTtl) { $failedJobs = @($State.jobs[$jk].jobs) }
            else {
                $jobs = & $Io.Jobs "$($r.id)" $att
                if ($null -eq $jobs) { continue }
                $failedJobs = Select-FlakyTestJobs $jobs; $failedJobs = @($failedJobs)
                $State.jobs[$jk] = @{ at = (& $iso $now); jobs = @($failedJobs | ForEach-Object { @{ Id = $_.Id; Name = $_.Name; Step = $_.Step } }) }
            }
            foreach ($j in $failedJobs) {
                $lk = "$($r.id)/$att/$($j.Id)"
                $names = $null
                if (Test-FlakyFresh $State.logs[$lk] $now $FlakyLogTtl) { $names = @($State.logs[$lk].names) }
                else {
                    $log = & $Io.Log "$($j.Id)"
                    $names = if ($null -eq $log) { @() } else { Get-FlakyTestNames "$log" }
                    # A log that could not be read may be a hiccup: kept for an hour, not the 7 days of a log that was read.
                    $logAt = if ($null -eq $log) { $now.Subtract($FlakyLogTtl).Add([timespan]::FromHours(1)) } else { $now }
                    $State.logs[$lk] = @{ at = (& $iso $logAt); names = @($names) }
                }
                # No name in the log: shown, but not flagged. No issue could ever clear it.
                $noName = ($names.Count -eq 0)
                if ($noName) { $names = @('(test not found in log)') }
                foreach ($name in $names) {
                    $issue = $null
                    $searchFailed = $false
                    if (-not $noName) {
                        $seg = Get-FlakySearchName $name
                        $ik = $seg.ToLowerInvariant()
                        $found = $null
                        if (Test-FlakyFresh $State.issues[$ik] $now $FlakyIssueTtl) { $found = @($State.issues[$ik].found) }
                        else {
                            $found = & $Io.Issues $seg
                            if ($null -ne $found) {
                                $found = @($found | Where-Object { $_ })
                                $State.issues[$ik] = @{ at = (& $iso $now); found = @($found) }
                            }
                        }
                        if ($null -ne $found) { $issue = Select-FlakyIssue $found $seg $r.created_at } else { $searchFailed = $true }
                    }
                    $filed = if ($noName) { 'no test name in the log' } elseif ($searchFailed) { 'issue search failed' } elseif (-not $issue) { 'UNFILED' } elseif ($issue.State -eq 'open') { "filed #$($issue.Number)" } elseif ($issue.Since) { "filed #$($issue.Number) (closed since)" } else { "filed #$($issue.Number) (closed: flaked again)" }
                    $text = "FLAKY $($j.Name) > $($j.Step): $name  PR $(if ($pr) { "#$pr" } else { 'unknown' })  run $($r.id) attempt $att  $filed"
                    $rows += [pscustomobject][ordered]@{
                        test = $name; job = $j.Name; step = $j.Step; pr = $pr; runId = [int64]$r.id; attempt = [int]$att
                        event = "$($r.event)"; headSha = "$($r.head_sha)"
                        issue = $(if ($issue) { $issue.Number } else { $null }); issueState = $(if ($issue) { $issue.State } else { $null })
                        flagged = [bool](-not $noName -and -not $searchFailed -and (-not $issue -or ($issue.State -ne 'open' -and -not $issue.Since))); text = $text; at = [datetime]$r.created_at
                    }
                }
            }
        }
    }
    $rows = @($rows | Sort-Object at -Descending)
    return [pscustomobject]@{ Rows = $rows; Notes = $notes }
}

# Prune what is older than its ttl, so the file doesn't grow for ever.
function Optimize-FlakyState($State, [datetime] $Now) {
    foreach ($k in 'jobs', 'logs') {
        foreach ($key in @($State[$k].Keys)) { if (-not (Test-FlakyFresh $State[$k][$key] $Now $FlakyLogTtl)) { $State[$k].Remove($key) } }
    }
    foreach ($key in @($State.issues.Keys)) { if (-not (Test-FlakyFresh $State.issues[$key] $Now $FlakyIssueTtl)) { $State.issues.Remove($key) } }
    # The MERGE-GROUP FAIL write ledger outlives the 24 h listing, so a run is never written twice.
    if ($State.ContainsKey('mgWritten')) {
        foreach ($key in @($State.mgWritten.Keys)) { if (-not (Test-FlakyFresh $State.mgWritten[$key] $Now $FlakyLogTtl)) { $State.mgWritten.Remove($key) } }
    }
    # The FLAKY REPEAT ledger keeps a hit for 7 days (one exactly 7 days old still counts).
    if ($State.ContainsKey('hits')) {
        $State.hits = @(@($State.hits) | Where-Object { $_ -and ($u = ConvertTo-FlakyUtc $_.at) -and (($Now.ToUniversalTime() - $u) -le $FlakyRepeatWindow) })
    }
}

# The readers for a fixture: the keys flakyRuns (the listing), flakyJobs ("runId/attempt"), flakyLogs (job id),
# flakyIssues (search name), flakyComments (issue number -> the body and comment texts). Nothing reaches the network:
# FileIssue only records (Writes gives the list) and answers with a made-up number; flakyWriteFail makes it fail,
# flakyNextIssue sets the first number (900001).
function New-FlakyFixtureIo($Fix) {
    $get = { param($obj, $key) if ($obj -and $obj.PSObject.Properties[$key]) { $obj.PSObject.Properties[$key].Value } else { $null } }
    $writes = New-Object System.Collections.ArrayList
    $next = @{ n = $(if ($Fix.flakyNextIssue) { [int]$Fix.flakyNextIssue } else { 900001 }) }
    $writeFail = [bool]$Fix.flakyWriteFail
    return @{
        Comments = { param($number) $v = & $get $Fix.flakyComments "$number"; if ($null -eq $v) { , @() } else { , @(@($v) | ForEach-Object { "$_" }) } }.GetNewClosure()
        FileIssue = { param($req)
            [void]$writes.Add([pscustomobject]$req)
            if ($writeFail) { return $null }
            if ($req.Kind -eq 'open') { $n = $next.n; $next.n++; return $n }
            return $true
        }.GetNewClosure()
        Writes = { , @($writes) }.GetNewClosure()
        Runs    = { [pscustomobject]@{ Runs = @($Fix.flakyRuns); Capped = [bool]$Fix.flakyCapped } }.GetNewClosure()
        Jobs    = { param($id, $att) $v = & $get $Fix.flakyJobs "$id/$att"; if ($null -eq $v) { $null } else { , @($v) } }.GetNewClosure()
        Log     = { param($id) $v = & $get $Fix.flakyLogs "$id"; if ($null -eq $v) { $null } else { "$v" } }.GetNewClosure()
        Issues  = { param($name) $v = & $get $Fix.flakyIssues "$name"; if ($null -eq $v) { , @() } else { , @($v) } }.GetNewClosure()
        # The 7-day listing of failed runs for an empty ledger (flakyFailedRuns).
        FailedRuns = { [pscustomobject]@{ Runs = @(@($Fix.flakyFailedRuns) | Where-Object { $_ }); Capped = [bool]$Fix.flakyFailedCapped } }.GetNewClosure()
    }
}

# The readers for the real repository. $GhCall: a scriptblock taking the gh arguments and giving stdout or $null.
function New-FlakyLiveIo([scriptblock] $GhCall, [string] $Repo, [datetime] $Now) {
    $since = $Now.ToUniversalTime().AddHours(-24).ToString('yyyy-MM-ddTHH:mm:ssZ', [Globalization.CultureInfo]::InvariantCulture)
    return @{
        Runs   = {
            $all = @()
            $capped = $false
            for ($p = 1; $p -le $FlakyMaxPages; $p++) {
                $raw = & $GhCall @('api', "repos/$Repo/actions/workflows/ci.yml/runs?created=%3E%3D$since&per_page=100&page=$p")
                if (-not $raw) { return $null }
                $page = $raw | ConvertFrom-Json
                # Only the fields the step reads: the cache file stays small.
                $all += @($page.workflow_runs | ForEach-Object { [pscustomobject]@{ id = $_.id; run_attempt = $_.run_attempt; conclusion = $_.conclusion; event = $_.event; head_sha = $_.head_sha; head_branch = $_.head_branch; created_at = $(if ($_.created_at -is [datetime]) { $_.created_at.ToUniversalTime().ToString("o") } else { "$($_.created_at)" }); pull_requests = @($_.pull_requests | ForEach-Object { [pscustomobject]@{ number = $_.number } }) } })
                if ($all.Count -ge [int]$page.total_count) { break }
                if ($p -eq $FlakyMaxPages) { $capped = $true }
            }
            [pscustomobject]@{ Runs = $all; Capped = $capped }
        }.GetNewClosure()
        FailedRuns = {
            $since7 = $Now.ToUniversalTime().AddDays(-7).ToString('yyyy-MM-ddTHH:mm:ssZ', [Globalization.CultureInfo]::InvariantCulture)
            $all = @()
            $capped = $false
            # A queue ejection ends "cancelled" (a failed job makes cancel-on-* cancel the rest), so no status filter: the
            # queue runs and the main pushes are listed by event and the conclusion is judged in the scan.
            foreach ($q in @('event=merge_group', 'event=push&branch=main')) {
                for ($p = 1; $p -le $FlakyMaxPages; $p++) {
                    $raw = & $GhCall @('api', "repos/$Repo/actions/workflows/ci.yml/runs?$q&created=%3E%3D$since7&per_page=100&page=$p")
                    if (-not $raw) { return $null }
                    $page = $raw | ConvertFrom-Json
                    $got = @($page.workflow_runs | ForEach-Object { [pscustomobject]@{ id = $_.id; run_attempt = $_.run_attempt; conclusion = $_.conclusion; event = $_.event; head_sha = $_.head_sha; head_branch = $_.head_branch; created_at = $(if ($_.created_at -is [datetime]) { $_.created_at.ToUniversalTime().ToString("o") } else { "$($_.created_at)" }); pull_requests = @() } })
                    $all += $got
                    if ($got.Count -ge [int]$page.total_count -or ($p * 100) -ge [int]$page.total_count) { break }
                    if ($p -eq $FlakyMaxPages) { $capped = $true }
                }
            }
            [pscustomobject]@{ Runs = $all; Capped = $capped }
        }.GetNewClosure()
        Jobs   = { param($id, $att) $raw = & $GhCall @('api', "repos/$Repo/actions/runs/$id/attempts/$att/jobs?per_page=100"); if (-not $raw) { $null } else { , @(($raw | ConvertFrom-Json).jobs) } }.GetNewClosure()
        Log    = { param($id) $raw = & $GhCall @('api', "repos/$Repo/actions/jobs/$id/logs"); if (-not $raw) { $null } else { "$raw" } }.GetNewClosure()
        # The body and the comments of one issue (MERGE-GROUP FAIL looks for its run link there before commenting).
        Comments = { param($number)
            $b = & $GhCall @('api', "repos/$Repo/issues/$([int]$number)", '--jq', '.body // empty')
            if ($null -eq $b) { return $null }
            $raw = & $GhCall @('api', "repos/$Repo/issues/$([int]$number)/comments?per_page=100", '--jq', '[.[].body]')
            if ($null -eq $raw) { return $null }
            try { $list = @("$raw" | ConvertFrom-Json) } catch { return $null }
            , (@("$b") + @($list | ForEach-Object { "$_" }))
        }.GetNewClosure()
        # The only write (#3191): opens a Flaky: issue or adds a comment, the JSON passed as a file (no argument quoting).
        # Gives the new issue's number, $true for a comment, or $null when gh failed.
        FileIssue = { param($req)
            $f = [System.IO.Path]::GetTempFileName()
            try {
                if ($req.Kind -eq 'open') {
                    $json = @{ title = "$($req.Title)"; body = "$($req.Body)"; labels = @($req.Labels) } | ConvertTo-Json -Depth 4
                    [System.IO.File]::WriteAllText($f, $json, (New-Object System.Text.UTF8Encoding $false))
                    $out = & $GhCall @('api', '--method', 'POST', "repos/$Repo/issues", '--input', $f, '--jq', '.number')
                    if ("$out" -match '^\s*(\d+)\s*$') { return [int]$Matches[1] }
                    return $null
                }
                $json = @{ body = "$($req.Body)" } | ConvertTo-Json -Depth 4
                [System.IO.File]::WriteAllText($f, $json, (New-Object System.Text.UTF8Encoding $false))
                $out = & $GhCall @('api', '--method', 'POST', "repos/$Repo/issues/$([int]$req.Number)/comments", '--input', $f, '--jq', '.id')
                if ($null -eq $out) { return $null }
                return $true
            } finally { Remove-Item -LiteralPath $f -ErrorAction SilentlyContinue }
        }.GetNewClosure()
        # The search API, not `gh issue list --json`: that has no author association (gh exits 1 on the field),
        # and the search items carry author_association and closed_at. No phrase quotes: Windows PowerShell 5.1
        # drops the quotes of an argument with spaces; the words are matched whole in Select-FlakyIssue.
        Issues = { param($name)
            $words = ("$name" -replace '["\x00-\x1f]', ' ').Trim()
            $q = [uri]::EscapeDataString("repo:$Repo is:issue in:title $words")
            $raw = & $GhCall @('api', "search/issues?q=$q&per_page=20")
            if ($null -eq $raw -or "$raw" -eq '') { return $null }
            try { $res = "$raw" | ConvertFrom-Json } catch { return $null }
            $rows = @(@($res.items) | Where-Object { $_ } | ForEach-Object {
                    [pscustomobject]@{ number = $_.number; title = "$($_.title)"; state = "$($_.state)"; authorAssociation = "$($_.author_association)"; closedAt = $(if ($_.closed_at -is [datetime]) { $_.closed_at.ToUniversalTime().ToString('o') } else { "$($_.closed_at)" }) } })
            , $rows
        }.GetNewClosure()
    }
}

# --- FLAKY REPEAT (#2553): a test that failed in CI in at least 2 distinct PRs (or main) in 7 days. ---

# The failed test names of one run's latest attempt, through the same jobs and log caches as the FLAKY rows.
# Bad is $true when the jobs or a log could not be read (that run gives no hit, and is not cached as empty).
function Get-FlakyRunNames($Io, $State, [datetime] $Now, $Run) {
    $att = [math]::Max(1, [int]$Run.run_attempt)
    $jk = "$($Run.id)/$att"
    $iso = $Now.ToString('o')
    $failedJobs = $null
    if (Test-FlakyFresh $State.jobs[$jk] $Now $FlakyLogTtl) { $failedJobs = @($State.jobs[$jk].jobs) }
    else {
        $jobs = & $Io.Jobs "$($Run.id)" $att
        if ($null -eq $jobs) { return [pscustomobject]@{ Names = @(); Bad = $true } }
        # Select-FlakyTestJobs and Get-FlakyTestNames return their list as one object: wrapped in @() it nests, and the
        # cache that MERGE-GROUP FAIL shares got one job with every id in it (#3191).
        $failedJobs = Select-FlakyTestJobs $jobs; $failedJobs = @($failedJobs)
        $State.jobs[$jk] = @{ at = $iso; jobs = @($failedJobs | ForEach-Object { @{ Id = $_.Id; Name = $_.Name; Step = $_.Step } }) }
    }
    $names = @(); $bad = $false
    foreach ($j in $failedJobs) {
        $lk = "$($Run.id)/$att/$($j.Id)"
        if (Test-FlakyFresh $State.logs[$lk] $Now $FlakyLogTtl) { $names += @($State.logs[$lk].names); continue }
        $log = & $Io.Log "$($j.Id)"
        if ($null -eq $log) { $bad = $true; continue }
        $n = Get-FlakyTestNames "$log"; $n = @($n)
        $State.logs[$lk] = @{ at = $iso; names = @($n) }
        $names += $n
    }
    return [pscustomobject]@{ Names = @($names); Bad = $bad }
}

# The PR a merge-queue branch belongs to (anchored; the branch is the PR author's), 'unknown' when it does not match.
function Get-FlakyQueuePr([string] $Branch) {
    if ("$Branch" -match '^gh-readonly-queue/[^/]+/pr-(\d{1,9})-[0-9a-fA-F]+$') { return "$([int]$Matches[1])" }
    return 'unknown'
}

# The FLAKY REPEAT rows. $FlakeRows: the rows of Get-FlakeTestRows (source A); the 24 h listing in $State.listing gives
# the queue ejections (B) and failed main pushes (C); an empty ledger is filled once from $Io.FailedRuns.
# Returns { Rows; Notes }. Nothing here throws on a bad reader: the part is skipped with a note.
function Get-FlakyRepeatRows($Io, $State, [datetime] $Now, $FlakeRows = @()) {
    $notes = @()
    $now = $Now.ToUniversalTime()
    $hits = New-Object System.Collections.Generic.List[object]
    if ($State.ContainsKey('hits')) { foreach ($h in @($State.hits)) { if ($h -and $h.test) { $hits.Add($h) } } }
    $seen = @{}
    foreach ($h in $hits) { $seen["$($h.test)|$($h.pr)|$($h.run)"] = $true }
    $add = {
        param($test, $pr, $run, $kind, $at)
        $t = Format-FlakyName $test
        $u = ConvertTo-FlakyUtc $at
        if (-not $t -or -not $u) { return }
        $k = "$t|$pr|$run"
        if ($seen.ContainsKey($k)) { return }
        $seen[$k] = $true
        $hits.Add(@{ test = $t; pr = "$pr"; run = "$run"; kind = $kind; at = $u.ToString('o') })
    }
    $bad = @{ n = 0; reads = 0; more = $false; fill = $false }
    $scan = {
        param($runs, $limit = -1)
        foreach ($r in @($runs | Where-Object { $_ -and $_.created_at -and (Test-FlakyDate $_.created_at) })) {
            $ev = "$($r.event)"
            # "cancelled" counts: a failed test job makes the cancel-on-* jobs cancel the run. Select-FlakyTestJobs keeps only
            # failed test steps, so a run that was only cancelled gives no hit.
            if ($ev -notin 'merge_group', 'push' -or "$($r.conclusion)" -notin 'failure', 'timed_out', 'cancelled') { continue }
            if ($ev -eq 'push' -and "$($r.head_branch)" -ne 'main') { continue }
            if ($limit -ge 0 -and -not (Test-FlakyFresh $State.jobs["$($r.id)/$([math]::Max(1, [int]$r.run_attempt))"] $now $FlakyLogTtl)) {
                if ($bad.reads -ge $limit) { $bad.more = $true; continue }
                $bad.reads++
            }
            $res = Get-FlakyRunNames $Io $State $now $r
            if ($res.Bad) { $bad.n++; $bad.fill = $true }
            $pr = if ($ev -eq 'push') { 'main' } else { Get-FlakyQueuePr "$($r.head_branch)" }
            $kind = if ($ev -eq 'push') { 'main' } else { 'queue' }
            foreach ($n in $res.Names) { & $add $n $pr $r.id $kind $r.created_at }
        }
    }
    try {
        # The 7-day fill runs until it has read every run (repeatFilledAt), however many hits the 24 h listing added meanwhile.
        # At most $FlakyBackfillReads runs are read per sweep; the jobs and logs are cached, so the next sweep goes on.
        if (-not (Test-FlakyFresh @{ at = $State.repeatFilledAt } $now $FlakyRepeatWindow) -and $Io.ContainsKey('FailedRuns')) {
            $res = & $Io.FailedRuns
            if ($null -eq $res) { $notes += 'flaky repeat: the 7-day failed-run list could not be read, so older hits are missing.' }
            else {
                $bad.fill = $false; $bad.more = $false
                & $scan @($res.Runs) $FlakyBackfillReads
                if ($bad.more) { $notes += 'flaky repeat: the 7-day fill goes on in the next sweep.' }
                elseif (-not $bad.fill) { $State.repeatFilledAt = $now.ToString('o') }
                if ($res.Capped) { $notes += 'flaky repeat: listing capped' }
            }
        }
        if ($State.listing -and $State.listing.runs) { & $scan @($State.listing.runs) }
        foreach ($row in @($FlakeRows)) {
            if (-not $row -or "$($row.test)" -eq '(test not found in log)') { continue }
            $pr = if ("$($row.event)" -eq 'push') { 'main' } elseif ($row.pr) { "$($row.pr)" } else { 'unknown' }
            & $add $row.test $pr $row.runId 're-run' $row.at
        }
    } catch { $notes += "flaky repeat: the check failed ($($_.Exception.Message))." }
    if ($bad.n -gt 0) { $notes += "flaky repeat: the jobs or log of $($bad.n) failed run(s) could not be read, so those give no hit." }
    $State.hits = @($hits | Where-Object { $u = ConvertTo-FlakyUtc $_.at; $u -and (($now - $u) -le $FlakyRepeatWindow) })

    $rows = @()
    foreach ($g in ($State.hits | Group-Object { "$($_.test)" })) {
        # One count per PR (or main); every hit with no PR number counts once together (a fork PR's runs carry none). Its newest hit stands for it.
        $per = @{}
        foreach ($h in $g.Group) {
            $key = "$($h.pr)"
            $u = ConvertTo-FlakyUtc $h.at
            if (-not $per.ContainsKey($key) -or $u -gt $per[$key].u) { $per[$key] = @{ u = $u; h = $h } }
        }
        if ($per.Count -lt $FlakyRepeatMinPrs) { continue }
        $ord = @($per.Values | Sort-Object { $_.u })
        $parts = @($ord | ForEach-Object {
                $h = $_.h
                if ("$($h.pr)" -eq 'main') { "main (run $($h.run))" }
                elseif ("$($h.pr)" -eq 'unknown') { "PR unknown ($($h.kind), run $($h.run))" }
                else { "PR #$($h.pr) ($($h.kind), run $($h.run))" } })
        $newest = $ord[-1].u
        $test = "$($g.Name)"
        $seg = Get-FlakySearchName $test
        $ik = $seg.ToLowerInvariant()
        $found = $null
        if (Test-FlakyFresh $State.issues[$ik] $now $FlakyIssueTtl) { $found = @($State.issues[$ik].found) }
        else {
            $found = & $Io.Issues $seg
            if ($null -ne $found) { $found = @($found | Where-Object { $_ }); $State.issues[$ik] = @{ at = $now.ToString('o'); found = @($found) } }
        }
        $issue = $null; $searchFailed = $false
        if ($null -ne $found) { $issue = Select-FlakyIssue $found $seg $newest } else { $searchFailed = $true }
        $filed = if ($searchFailed) { 'issue search failed' } elseif (-not $issue) { 'UNFILED' } elseif ($issue.State -eq 'open') { "filed #$($issue.Number)" } elseif ($issue.Since) { "filed #$($issue.Number) (closed since)" } else { "filed #$($issue.Number) (closed: flaked again)" }
        $rows += [pscustomobject][ordered]@{
            test = $test; hits = $per.Count; detail = @($parts)
            issue = $(if ($issue) { $issue.Number } else { $null }); issueState = $(if ($issue) { $issue.State } else { $null })
            flagged = [bool](-not $searchFailed -and (-not $issue -or ($issue.State -ne 'open' -and -not $issue.Since)))
            text = "FLAKY REPEAT $test  $($per.Count) hits in 7 days: $($parts -join ', ')  $filed"; at = $newest
        }
    }
    $rows = @($rows | Sort-Object at -Descending)
    return [pscustomobject]@{ Rows = $rows; Notes = $notes }
}

# --- MERGE-GROUP FAIL (#3191): the failing test of a failed merge-queue run, and its one Flaky: issue. ---

$FlakyMaxWrites = 5
# How the fleet labels a flaky-test issue (Flaky: #1926, #2373): never agent-ready or needs-human, which dispatch work.
$FlakyIssueLabels = @('bug', 'fleet')

# A sanitised name inside a code span, for an issue title or body: a span can't mention anyone or link an issue.
function Format-FlakyCodeSpan([string] $Text) {
    $t = (Format-FlakyName $Text) -replace '`', "'"
    if (-not $t) { $t = '?' }
    return '`' + $t + '`'
}

# The MERGE-GROUP FAIL rows: one per failed test of a failed merge_group run in the 24 h listing ($State.listing, read by
# Get-FlakeTestRows first). A run the queue ejected ends "cancelled" (cancel-on-*), so that counts too; Select-FlakyTestJobs
# keeps only failed test steps, so a toolchain failure or a plain cancel gives no row. Each named test gets one Flaky:
# issue through $Io.FileIssue (at most $FlakyMaxWrites writes a sweep): an open one gets the run link as a comment once,
# none (or one closed before the run) gets a new issue that links the closed one. Never re-queues, labels or comments on
# the PR. $State.mgWritten ("runId|name" -> issue) keeps a run from being written twice.
# -NoLedger (a fixture or a dry run, whose writes are only recorded): what was "written" is kept for this call only, so
# the cache file never holds a made-up issue or a write that never happened.
# Returns { Rows; Notes }. A reader or writer that fails gives a row that says so, never an error.
function Get-MergeGroupFailRows($Io, $State, [datetime] $Now, [string] $Repo = 'mailcrane/mailcrane', [switch] $NoLedger) {
    $notes = @(); $rows = @()
    $now = $Now.ToUniversalTime()
    $iso = $now.ToString('o')
    if (-not $State.ContainsKey('mgWritten') -or $null -eq $State.mgWritten) { $State.mgWritten = @{} }
    $ledger = if ($NoLedger) { @{} } else { $State.mgWritten }
    $opened = @{}   # search name -> the issue row opened in this call (the search index lags)
    if (-not $State.listing) { return [pscustomobject]@{ Rows = @(); Notes = @() } }
    # Only this sweep's run list: an old one (the listing could not be read) could write for runs long past the ledger.
    if (-not (Test-FlakyFresh $State.listing $now $FlakyListingTtl)) {
        return [pscustomobject]@{ Rows = @(); Notes = @('merge-group fail: skipped, the run list could not be read this sweep.') }
    }
    $writes = @{ n = 0 }
    $runs = @(@($State.listing.runs) | Where-Object {
            $_ -and "$($_.event)" -eq 'merge_group' -and "$($_.conclusion)" -in 'failure', 'timed_out', 'cancelled' -and $_.created_at -and (Test-FlakyDate $_.created_at) } |
        Sort-Object { [datetime]$_.created_at }, { [int64]$_.id })
    foreach ($r in $runs) {
        $att = [math]::Max(1, [int]$r.run_attempt)
        $jk = "$($r.id)/$att"
        $pr = Get-FlakyQueuePr "$($r.head_branch)"
        $prText = if ($pr -eq 'unknown') { 'PR unknown' } else { "PR #$pr" }
        $link = "https://github.com/$Repo/actions/runs/$([int64]$r.id)"
        $failedJobs = $null
        if (Test-FlakyFresh $State.jobs[$jk] $now $FlakyLogTtl) { $failedJobs = @($State.jobs[$jk].jobs) }
        else {
            $jobs = $null
            try { $jobs = & $Io.Jobs "$($r.id)" $att } catch { $jobs = $null }
            if ($null -eq $jobs) { $notes += "merge-group fail: the jobs of run $($r.id) could not be read."; continue }
            $failedJobs = Select-FlakyTestJobs $jobs; $failedJobs = @($failedJobs)
            $State.jobs[$jk] = @{ at = $iso; jobs = @($failedJobs | ForEach-Object { @{ Id = $_.Id; Name = $_.Name; Step = $_.Step } }) }
        }
        foreach ($j in $failedJobs) {
            $jobName = Format-FlakyName "$($j.Name)"
            $lk = "$($r.id)/$att/$($j.Id)"
            $names = $null; $more = $false
            if (Test-FlakyFresh $State.logs[$lk] $now $FlakyLogTtl) {
                $names = @(@($State.logs[$lk].names) | Where-Object { $_ })
                $more = [bool]($State.logs[$lk].more)
            } else {
                $log = $null
                try { $log = & $Io.Log "$($j.Id)" } catch { $log = $null }
                # A log that is gone (expired, 404) or unreadable: a note, no row, not cached (the next sweep tries again).
                if ($null -eq $log) { $notes += "merge-group fail: the log of run $($r.id) job $jobName could not be read."; continue }
                # Get-FlakyTestNames returns its list as one object: assigned, not wrapped in @(), or the list nests.
                $all = Get-FlakyTestNames "$log" ($FlakyMaxNames + 1); $all = @($all)
                $more = ($all.Count -gt $FlakyMaxNames)
                $names = @($all | Select-Object -First $FlakyMaxNames)
                $State.logs[$lk] = @{ at = $iso; names = @($names); more = $more }
            }
            $noName = ($names.Count -eq 0)
            if ($noName) { $names = @('(test not found in log)') }
            $moreText = if ($more) { "  (more than $FlakyMaxNames tests failed; the first $FlakyMaxNames are named)" } else { '' }
            foreach ($name in $names) {
                $status = $null; $issueNo = $null; $flag = $false
                if ($noName) { $status = 'no test name in the log' }
                else {
                    $seg = Get-FlakySearchName $name
                    $ik = $seg.ToLowerInvariant()
                    # The ledger holds the whole name: two tests that share a last segment are two writes.
                    $wk = "$([int64]$r.id)|$($name.ToLowerInvariant())"
                    $found = $null
                    if (Test-FlakyFresh $State.issues[$ik] $now $FlakyIssueTtl) { $found = @($State.issues[$ik].found) }
                    else {
                        try { $found = & $Io.Issues $seg } catch { $found = $null }
                        if ($null -ne $found) { $found = @($found | Where-Object { $_ }); $State.issues[$ik] = @{ at = $iso; found = @($found) } }
                    }
                    $issue = $null
                    if ($null -ne $found -and $opened.ContainsKey($ik)) { $found = @(@($found) + @($opened[$ik])) }
                    if ($null -ne $found) { $issue = Select-FlakyIssue $found $seg $r.created_at }
                    if ($ledger.ContainsKey($wk) -and $ledger[$wk].issue) {
                        # This run was written already (another job's row, or an earlier sweep).
                        $issueNo = [int]$ledger[$wk].issue; $status = "filed #$issueNo"
                    } elseif ($null -eq $found) {
                        $status = 'issue search failed'
                    } elseif ($issue -and $issue.State -eq 'open') {
                        $issueNo = $issue.Number
                        $texts = $null
                        try { $texts = & $Io.Comments $issueNo } catch { $texts = $null }
                        if ($null -eq $texts) { $status = 'issue search failed' }
                        elseif (@($texts | Where-Object { "$_".Contains($link) }).Count -gt 0) {
                            $ledger[$wk] = @{ at = $iso; issue = $issueNo }; $status = "filed #$issueNo"
                        } elseif ($writes.n -ge $FlakyMaxWrites) { $status = "filed #$issueNo (run link not added: issue not filed (limit))" }
                        else {
                            $writes.n++
                            $body = "**mailbot.lead:** failed again in a merge-queue run: $link (job $(Format-FlakyCodeSpan $jobName), $($prText -replace '#', '')). Found by pr-sweep (#3191)."
                            $ok = $null
                            try { $ok = & $Io.FileIssue @{ Kind = 'comment'; Number = $issueNo; Body = $body } } catch { $ok = $null }
                            if ($ok) { $ledger[$wk] = @{ at = $iso; issue = $issueNo }; $status = "filed #$issueNo (run link added)" }
                            else { $status = 'issue search failed (the comment could not be written)'; $flag = $true }
                        }
                    } elseif ($issue -and $issue.Since) {
                        # Closed after this run: the fix came after the failure, nothing new to file.
                        $issueNo = $issue.Number; $status = "filed #$issueNo (closed since)"
                    } elseif ($writes.n -ge $FlakyMaxWrites) {
                        $status = 'UNFILED (issue not filed (limit))'; $flag = $true
                    } else {
                        $writes.n++
                        $span = Format-FlakyCodeSpan $name
                        $closedLine = if ($issue) { "`n- Earlier issue, closed: #$($issue.Number) (not reopened)" } else { '' }
                        $body = "**mailbot.lead:** pr-sweep (#3191) saw this test fail in a merge-queue run.`n`n- Test: $span`n- Job: $(Format-FlakyCodeSpan $jobName)`n- $($prText -replace '#', '')`n- Run: $link$closedLine`n`nThe sweep never re-queues the PR: check that the failure doesn't involve its diff before re-queueing it."
                        $n = $null
                        try { $n = & $Io.FileIssue @{ Kind = 'open'; Title = "Flaky: $span"; Body = $body; Labels = @($FlakyIssueLabels) } } catch { $n = $null }
                        if ("$n" -match '^\d+$' -and [int]$n -gt 0) {
                            $issueNo = [int]$n
                            $ledger[$wk] = @{ at = $iso; issue = $issueNo }
                            # The search index lags: the new issue goes into the cached search too (not for -NoLedger), so the
                            # next sweep and FLAKY REPEAT see it.
                            $opened[$ik] = [pscustomobject]@{ number = $issueNo; title = "Flaky: $span"; state = 'OPEN'; authorAssociation = 'OWNER'; closedAt = $null }
                            if (-not $NoLedger) { $State.issues[$ik] = @{ at = $iso; found = @(@($found) + @($opened[$ik])) } }
                            $status = "filed #$issueNo (opened)"
                        } else { $status = 'issue search failed (the issue could not be opened)'; $flag = $true }
                    }
                }
                $rows += [pscustomobject][ordered]@{
                    test = $name; job = $jobName; pr = $pr; runId = [int64]$r.id; attempt = [int]$att; link = $link
                    issue = $issueNo; flagged = $flag; at = [datetime]$r.created_at
                    text = "MERGE-GROUP FAIL $prText $($jobName): $name  $status  $link$moreText"
                }
            }
        }
    }
    return [pscustomobject]@{ Rows = @($rows); Notes = $notes }
}
