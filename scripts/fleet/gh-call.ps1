<#
.SYNOPSIS
One gh call for the fleet scripts: retried once on an HTTP 5xx (#960, rule 121); on GitHub's rate limit,
a wait, one retry, then the job stops (#1019, rule 128). Writes are paced.

.DESCRIPTION
A GitHub 5xx burst (29 Nov, 13:04-13:16) failed Auto-queue cycles with "can't list pull requests": a
single 502 or 504 was taken as a real failure. Invoke-GhCall runs gh once and, when it fails with an HTTP
5xx, waits $env:FLEET_GH_RETRY_SECONDS (default 10) and tries once more. A 4xx (a real refusal: not found,
no permission, a validation error) is never retried.

Rate limits (#1019, rule 128): a bulk board job (137 items, hundreds of mutations) tripped GitHub's
secondary limit at 17:20 on 29 Nov, and calls that kept coming re-tripped it, freezing every seat on the
shared account for over 25 minutes. So an HTTP 429, or a 403 that says "rate limit" ("secondary rate
limit", "API rate limit exceeded"), waits for the Retry-After gh printed, else
$env:FLEET_GH_RATE_WAIT_SECONDS (default 60), and tries once more. Refused again, it prints
"gh-call: rate-limited: ..." and ends the whole script with exit code 3 ($GhRateLimitedExit), so a loop
never moves on to its next item; callers that run scripts in a loop stop on exit 3 too.

Writes (-Write): Wait-GhWrite paces them, at least 1 s apart and at most 60 in any minute, and stops the
script (exit 3) after 300 in one run: headroom under GitHub's 80 a minute and 500 an hour.

Every failure prints a "gh-call:" line with the HTTP status (or the exit code when gh gave none) through
Write-Host: it reaches the console or the job log, but never a function's return value, and unlike stderr
it doesn't become an error record when a Windows PowerShell caller redirects with 2>&1 (close-issue.test.ps1
stopped on that).

-Once: no retry after a 5xx, for a write that creates something (a comment): the request may have
landed before the 5xx, and a retry would post it twice. A rate-limit refusal is still retried, since a
refused request didn't land. A Retry-After over $GhRetryAfterMaxSeconds (300) isn't waited out: the job
stops (exit 3) at once.

Dot-source this file. Invoke-GhCall returns gh's stdout as text, or $null when gh failed, like the scripts'
own Invoke-Gh, which call it (auto-queue.ps1, close-issue.ps1, merge.ps1, project-sync.ps1). A merge or a
status write that mustn't run twice keeps its own single call. $GhClock and $GhSleep can be swapped by
tests.
#>

# The exit code of a script stopped by GitHub's rate limit (#1019): a calling loop stops on it.
$GhRateLimitedExit = 3
# Rule 128's limits for one script run.
$GhWriteGapMs = 1000
$GhWritesPerMinute = 60
$GhWritesPerRun = 300
$GhWriteTimes = [System.Collections.Generic.List[datetime]]::new()
# The longest Retry-After waited out; a longer one stops the job instead (a huge value would sleep for
# hours, or overflow when turned into milliseconds).
$GhRetryAfterMaxSeconds = 300
$GhClock = { [datetime]::UtcNow }
$GhSleep = { param([int] $Milliseconds) if ($Milliseconds -gt 0) { Start-Sleep -Milliseconds $Milliseconds } }

# Whether gh's error says GitHub rate-limited the call: a 429; a 403 about a rate limit (a plain 403 is a
# permission refusal and isn't); or a GraphQL refusal, which comes with no HTTP status at all ("was
# submitted too quickly", the content-creation limit project item writes hit; "API rate limit exceeded";
# RATE_LIMITED).
function Test-GhRateLimited([int] $Http, [string] $ErrText) {
    if ($Http -eq 429) { return $true }
    if ($Http -eq 403) { return $ErrText -match '(?i)rate limit' }
    if ($Http -eq 0) { return $ErrText -match '(?i)rate limit|submitted too quickly|RATE_LIMITED' }
    return $false
}

# How long to wait before the one retry: the Retry-After gh printed, else the default.
function Get-GhRetryAfter([string] $ErrText) {
    # [long]: an absurd value stays a number here, and the caller stops rather than waits.
    if ($ErrText -match '(?i)retry[- ]after:?\s*(\d{1,12})') { return [long]$Matches[1] }
    if ($env:FLEET_GH_RATE_WAIT_SECONDS) { return [int]$env:FLEET_GH_RATE_WAIT_SECONDS }
    return 60
}

# Waits so the next write keeps rule 128's limits; after $GhWritesPerRun writes this run it stops the script.
function Wait-GhWrite {
    if ($script:GhWriteTimes.Count -ge $GhWritesPerRun) {
        Write-Host "gh-call: rate-limited: $GhWritesPerRun writes this run, the most rule 128 allows; stopping this job (carry on in a later run)."
        exit $GhRateLimitedExit
    }
    $now = & $GhClock
    if ($script:GhWriteTimes.Count -gt 0) {
        $gap = ($now - $script:GhWriteTimes[$script:GhWriteTimes.Count - 1]).TotalMilliseconds
        if ($gap -lt $GhWriteGapMs) { & $GhSleep ([int]($GhWriteGapMs - $gap)); $now = & $GhClock }
    }
    $recent = @($script:GhWriteTimes | Where-Object { ($now - $_).TotalSeconds -lt 60 })
    if ($recent.Count -ge $GhWritesPerMinute) {
        $wait = 60000 - ($now - $recent[0]).TotalMilliseconds
        & $GhSleep ([int][Math]::Ceiling($wait))
        $now = & $GhClock
    }
    $script:GhWriteTimes.Add($now)
}

# Windows PowerShell 5.1 decodes a native program's stdout with the console code page (OEM); gh writes UTF-8 (#2600,
# #2603). A script that calls gh itself wraps the call: $saved = Enter-GhUtf8; try { & $gh ... } finally { Exit-GhUtf8 $saved }.
# Enter-GhUtf8 returns the encoding to hand back to Exit-GhUtf8, or $null when it couldn't be read or set.
function Enter-GhUtf8 {
    $saved = $null
    try {
        $saved = [Console]::OutputEncoding
        [Console]::OutputEncoding = New-Object Text.UTF8Encoding $false
    } catch {
        # Set failed after the read: put back what was read, in case it half applied.
        if ($null -ne $saved) { try { [Console]::OutputEncoding = $saved } catch { } }
        $saved = $null
    }
    return $saved
}
function Exit-GhUtf8($Saved) {
    if ($null -ne $Saved) { try { [Console]::OutputEncoding = $Saved } catch { } }
}

function Invoke-GhCall([string] $Gh, [string[]] $Arguments, [switch] $Write, [switch] $Once) {
    # Windows PowerShell turns a native program's stderr into errors; capture it in a file instead.
    $ErrorActionPreference = 'Continue'
    $wait = if ($env:FLEET_GH_RETRY_SECONDS) { [int]$env:FLEET_GH_RETRY_SECONDS } else { 10 }
    $what = (@($Arguments) | Select-Object -First 2) -join ' '
    for ($try = 1; $try -le 2; $try++) {
        # Every write attempt, a retry included, is paced and counted (rule 128).
        if ($Write) { Wait-GhWrite }
        $errFile = [IO.Path]::GetTempFileName()
        # gh writes UTF-8; Windows PowerShell 5.1 decodes a native program's output with the console's code page
        # (OEM, e.g. 437), which turned a PR body's section sign, arrow and emoji into mojibake (#2600).
        $savedEnc = $null
        try {
            $savedEnc = Enter-GhUtf8
            $out = & $Gh @Arguments 2>$errFile
            $code = $LASTEXITCODE
            $errText = [IO.File]::ReadAllText($errFile)
        } finally {
            Exit-GhUtf8 $savedEnc
            Remove-Item -LiteralPath $errFile -Force -ErrorAction SilentlyContinue
        }
        if ($code -eq 0) { return ($out -join "`n") }
        $http = if ($errText -match 'HTTP (\d{3})') { [int]$Matches[1] } else { 0 }
        $status = if ($http) { "HTTP $http" } else { "exit $code" }
        if (Test-GhRateLimited $http $errText) {
            if ($try -eq 2) {
                Write-Host "gh-call: rate-limited: gh $what was refused again ($status); stopping this job so the limit can clear (rule 128)."
                exit $GhRateLimitedExit
            }
            $after = Get-GhRetryAfter $errText
            if ($after -gt $GhRetryAfterMaxSeconds) {
                Write-Host "gh-call: rate-limited: gh $what was refused ($status) with Retry-After $after s, longer than $GhRetryAfterMaxSeconds s; stopping this job (rule 128)."
                exit $GhRateLimitedExit
            }
            Write-Host "gh-call: gh $what rate-limited ($status); waiting $after s, then one more try."
            & $GhSleep ([int]$after * 1000)
            continue
        }
        $again = $try -eq 1 -and $http -ge 500 -and $http -le 599 -and -not $Once
        Write-Host "gh-call: gh $what failed ($status)$(if ($again) { "; trying again in $wait s" })"
        if (-not $again) { return $null }
        Start-Sleep -Seconds $wait
    }
    return $null
}
