<#
.SYNOPSIS
pr-sweep's FLAKY rows (#1951, rule 141): a test that failed in CI and passed on a re-run of the same code.

.DESCRIPTION
Dot-sourced by pr-sweep.ps1. Functions over data handed in, with an $Io table of readers (Runs, Jobs, Log,
Issues, PrHead), so the tests and the -Json fixture make no network call. The step only reports; it never
re-runs anything.

A candidate is a failed run or attempt of ci.yml in the last 24 h that a later run or attempt of the same
head passed: (a) a re-run attempt that passed after an earlier attempt failed, or two runs of one head_sha
(pull_request, workflow_dispatch, push), the earlier red and the later green; (b) a merge_group run for
gh-readonly-queue/main/pr-<N>-<base> that failed, when the same PR head passed afterwards. Only a failed
job whose first failed step is a test step counts (an Install toolchain failure or a cancel is no flake).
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
$FlakyNextestPattern = '^\s*(FAIL|TIMEOUT) \[\s*[\d.]+s\] (\S+) (\S+)$'
$FlakyGradlePattern = '^(\S+) > (.+) FAILED$'
$FlakyFleetErrorPattern = '::error title=Fleet script tests::failed: (.+)'
$FlakyFleetFailPattern = '^FAIL (.+)$'
$FlakyMaxNames = 5
$FlakyNameCap = 200
$FlakyListingTtl = [timespan]::FromMinutes(10)
$FlakyLogTtl = [timespan]::FromDays(7)
$FlakyIssueTtl = [timespan]::FromHours(1)
$FlakyMaxPages = 3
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
    return ("$Line" -replace "\x1b\[[0-9;?]*[A-Za-z]", '' -replace '^\s*\d{4}-\d\d-\d\dT[\d:.]+Z ', '' -replace "`r$", '')
}

# The failed tests named in one job's log (at most 5, sanitised); an empty list when none is found.
function Get-FlakyTestNames([string] $Log) {
    $names = New-Object System.Collections.Generic.List[string]
    $add = {
        param($n)
        $c = Format-FlakyName $n
        if ($c -and -not $names.Contains($c) -and $names.Count -lt $FlakyMaxNames) { $names.Add($c) }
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

# The candidate runs from a listing: each { Run; Attempts (the failed attempt numbers to look at); Queue (merge
# queue); Pr; PrHead }. Rule: only a failed run or attempt that a later one of the same code passed.
function Get-FlakyCandidates($Runs, $Io) {
    $runs = @($Runs | Where-Object { $_ })
    $cands = @()
    $byId = @{}
    # (a) re-run attempts: attempt > 1 that passed means the attempts before it were red or cancelled; the jobs say which.
    foreach ($r in $runs) {
        if ("$($r.event)" -eq 'merge_group') { continue }
        if ([int]$r.run_attempt -gt 1 -and "$($r.conclusion)" -eq 'success') {
            $cands += [pscustomobject]@{ Run = $r; Attempts = @(1..([int]$r.run_attempt - 1)); Queue = $false; Pr = $null }
        }
    }
    # (a) two runs of one head: the earlier failed, the later passed.
    $plain = @($runs | Where-Object { "$($_.event)" -in 'pull_request', 'workflow_dispatch', 'push' })
    foreach ($g in ($plain | Group-Object { "$($_.head_sha)" })) {
        $sorted = @($g.Group | Sort-Object { [datetime]$_.created_at })
        foreach ($f in $sorted) {
            if ("$($f.conclusion)" -ne 'failure') { continue }
            $later = @($sorted | Where-Object { "$($_.conclusion)" -eq 'success' -and [datetime]$_.created_at -gt [datetime]$f.created_at -and $_.id -ne $f.id })
            if ($later.Count -gt 0) {
                $cands += [pscustomobject]@{ Run = $f; Attempts = @([int]$f.run_attempt); Queue = $false; Pr = $null }
            }
        }
    }
    # (b) merge queue: the PR number only from the branch the queue creates, the PR head from the group commit.
    $mg = @($runs | Where-Object { "$($_.event)" -eq 'merge_group' -and "$($_.head_branch)" -match '^gh-readonly-queue/main/pr-(\d+)-' })
    foreach ($f in @($mg | Where-Object { "$($_.conclusion)" -eq 'failure' })) {
        $null = "$($f.head_branch)" -match '^gh-readonly-queue/main/pr-(\d+)-'
        $n = [int]$Matches[1]
        $prHead = & $Io.PrHead "$($f.head_sha)"
        if (-not $prHead) { continue }
        $ft = [datetime]$f.created_at
        $laterPr = @($runs | Where-Object { "$($_.event)" -eq 'pull_request' -and "$($_.head_sha)" -eq "$prHead" -and "$($_.conclusion)" -eq 'success' -and [datetime]$_.created_at -gt $ft })
        $laterMg = @($mg | Where-Object { [int]($_.head_branch -replace '^gh-readonly-queue/main/pr-(\d+)-.*$', '$1') -eq $n -and "$($_.conclusion)" -eq 'success' -and [datetime]$_.created_at -gt $ft -and "$(& $Io.PrHead "$($_.head_sha)")" -eq "$prHead" })
        if ($laterPr.Count -gt 0 -or $laterMg.Count -gt 0) {
            $cands += [pscustomobject]@{ Run = $f; Attempts = @([int]$f.run_attempt); Queue = $true; Pr = $n }
        }
    }
    return , $cands
}

# The issue tracking a flake, from one search's rows (number, title, state, authorAssociation): a title starting
# "Flaky:" that holds the test's last segment, by an author with write access. Open wins over closed.
function Select-FlakyIssue($Found, [string] $Segment) {
    $ok = @($Found | Where-Object {
            $_ -and "$($_.title)" -match '^(?i)\s*flaky:' -and "$($_.title)".IndexOf($Segment, [StringComparison]::OrdinalIgnoreCase) -ge 0 -and
            "$($_.authorAssociation)".ToUpperInvariant() -in $FlakyTrustedAuthors })
    $open = @($ok | Where-Object { "$($_.state)".ToUpperInvariant() -eq 'OPEN' } | Sort-Object { [int]$_.number })
    if ($open.Count -gt 0) { return [pscustomobject]@{ Number = [int]$open[0].number; State = 'open' } }
    $closed = @($ok | Sort-Object { [int]$_.number })
    if ($closed.Count -gt 0) { return [pscustomobject]@{ Number = [int]$closed[0].number; State = 'closed' } }
    return $null
}

# The cache file: { listing: {at, runs}, jobs: {key: {at, jobs}}, logs: {key: {at, names}}, issues: {name: {at, found}}, parents: {sha: head} }.
function Read-FlakyState([string] $Path) {
    $empty = @{ listing = $null; jobs = @{}; logs = @{}; issues = @{}; parents = @{} }
    if (-not $Path -or -not (Test-Path -LiteralPath $Path)) { return $empty }
    try {
        $o = Get-Content -Raw -LiteralPath $Path | ConvertFrom-Json
        $s = @{ listing = $o.listing; jobs = @{}; logs = @{}; issues = @{}; parents = @{} }
        foreach ($k in 'jobs', 'logs', 'issues', 'parents') { if ($o.$k) { foreach ($p in $o.$k.PSObject.Properties) { $s[$k][$p.Name] = $p.Value } } }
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
# Log (jobId -> text or $null when gone), Issues (search name -> rows or $null), PrHead (group commit sha -> PR head sha or $null).
# Returns { Rows; Notes }. A reader that fails gives $null: that part is skipped, never an error.
function Get-FlakeTestRows($Io, $State, [datetime] $Now) {
    $notes = @()
    $now = $Now.ToUniversalTime()
    $iso = { param($d) $d.ToString('o') }
    # The group commit's PR head never changes: cached with the rest.
    $rawPrHead = $Io.PrHead
    $Io = @{} + $Io
    $Io.PrHead = {
        param($sha)
        $e = $State.parents["$sha"]
        if ($e -and (Test-FlakyFresh $e $now $FlakyLogTtl)) { if ($e.head) { return "$($e.head)" } else { return $null } }
        $h = & $rawPrHead "$sha"
        # A group commit with one parent (a squash queue) has no PR head: that is cached too, so it costs one call.
        $State.parents["$sha"] = @{ at = (& $iso $now); head = "$h" }
        return $h
    }.GetNewClosure()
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
    $cands = Get-FlakyCandidates $runs $Io; $cands = @($cands)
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
                if ($names.Count -eq 0) { $names = @('(test not found in log)') }
                foreach ($name in $names) {
                    $issue = $null
                    if ($name -ne '(test not found in log)') {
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
                        if ($null -ne $found) { $issue = Select-FlakyIssue $found $seg }
                    }
                    $filed = if (-not $issue) { 'UNFILED' } elseif ($issue.State -eq 'open') { "filed #$($issue.Number)" } else { "filed #$($issue.Number) (closed: flaked again)" }
                    $text = "FLAKY $($j.Name) > $($j.Step): $name  PR $(if ($pr) { "#$pr" } else { 'unknown' })  run $($r.id) attempt $att  $filed$(if ($c.Queue) { '  (merge queue)' })"
                    $rows += [pscustomobject][ordered]@{
                        test = $name; job = $j.Name; step = $j.Step; pr = $pr; runId = [int64]$r.id; attempt = [int]$att
                        event = "$($r.event)"; headSha = "$($r.head_sha)"
                        issue = $(if ($issue) { $issue.Number } else { $null }); issueState = $(if ($issue) { $issue.State } else { $null })
                        flagged = [bool](-not $issue -or $issue.State -ne 'open'); text = $text; at = [datetime]$r.created_at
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
    foreach ($k in 'jobs', 'logs', 'parents') {
        foreach ($key in @($State[$k].Keys)) { if (-not (Test-FlakyFresh $State[$k][$key] $Now $FlakyLogTtl)) { $State[$k].Remove($key) } }
    }
    foreach ($key in @($State.issues.Keys)) { if (-not (Test-FlakyFresh $State.issues[$key] $Now $FlakyIssueTtl)) { $State.issues.Remove($key) } }
}

# The readers for a fixture: the keys flakyRuns (the listing), flakyJobs ("runId/attempt"), flakyLogs (job id),
# flakyIssues (search name) and flakyParents (group commit -> PR head). Nothing reaches the network.
function New-FlakyFixtureIo($Fix) {
    $get = { param($obj, $key) if ($obj -and $obj.PSObject.Properties[$key]) { $obj.PSObject.Properties[$key].Value } else { $null } }
    return @{
        Runs    = { [pscustomobject]@{ Runs = @($Fix.flakyRuns); Capped = [bool]$Fix.flakyCapped } }.GetNewClosure()
        Jobs    = { param($id, $att) $v = & $get $Fix.flakyJobs "$id/$att"; if ($null -eq $v) { $null } else { , @($v) } }.GetNewClosure()
        Log     = { param($id) $v = & $get $Fix.flakyLogs "$id"; if ($null -eq $v) { $null } else { "$v" } }.GetNewClosure()
        Issues  = { param($name) $v = & $get $Fix.flakyIssues "$name"; if ($null -eq $v) { , @() } else { , @($v) } }.GetNewClosure()
        PrHead  = { param($sha) & $get $Fix.flakyParents "$sha" }.GetNewClosure()
    }
}

# The readers for the real repository. $GhCall: a scriptblock taking the gh arguments and giving stdout or $null.
function New-FlakyLiveIo([scriptblock] $GhCall, [string] $Repo, [datetime] $Now) {
    $since = $Now.ToUniversalTime().AddHours(-24).ToString('yyyy-MM-ddTHH:mm:ssZ')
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
        Jobs   = { param($id, $att) $raw = & $GhCall @('api', "repos/$Repo/actions/runs/$id/attempts/$att/jobs?per_page=100"); if (-not $raw) { $null } else { , @(($raw | ConvertFrom-Json).jobs) } }.GetNewClosure()
        Log    = { param($id) $raw = & $GhCall @('api', "repos/$Repo/actions/jobs/$id/logs"); if (-not $raw) { $null } else { "$raw" } }.GetNewClosure()
        Issues = { param($name)
            $q = ('"' + ("$name" -replace '["\x00-\x1f]', '') + '" in:title')
            $raw = & $GhCall @('issue', 'list', '--repo', $Repo, '--state', 'all', '--search', $q, '--json', 'number,title,state,authorAssociation', '--limit', '5')
            if ($null -eq $raw) { $null } else { $list = ConvertFrom-JsonList $raw; , $list }
        }.GetNewClosure()
        PrHead = { param($sha)
            $raw = & $GhCall @('api', "repos/$Repo/commits/$sha")
            if (-not $raw) { return $null }
            $c = $raw | ConvertFrom-Json
            if (@($c.parents).Count -ge 2) { "$($c.parents[1].sha)" } else { $null }
        }.GetNewClosure()
    }
}
