<#
.SYNOPSIS
One gh call for the fleet scripts, retried once on an HTTP 5xx (#960, rule 121).

.DESCRIPTION
A GitHub 5xx burst (29 Nov, 13:04-13:16) failed Auto-queue cycles with "can't list pull requests": a
single 502 or 504 was taken as a real failure. Invoke-GhCall runs gh once and, when it fails with an HTTP
5xx, waits $env:FLEET_GH_RETRY_SECONDS (default 10) and tries once more. A 4xx (a real refusal: not found,
no permission, a validation error) is never retried. Every failure prints a "gh-call:" line with the HTTP
status (or the exit code when gh gave none) through Write-Host: it reaches the console or the job log, but
never a function's return value, and unlike stderr it doesn't become an error record when a Windows
PowerShell caller redirects with 2>&1 (close-issue.test.ps1 stopped on that).

Dot-source this file. It returns gh's stdout as text, or $null when gh failed, like the scripts' own
Invoke-Gh, which call it (auto-queue.ps1, close-issue.ps1, merge.ps1). A merge or a status write that
mustn't run twice keeps its own single call.
#>

function Invoke-GhCall([string] $Gh, [string[]] $Arguments) {
    # Windows PowerShell turns a native program's stderr into errors; capture it in a file instead.
    $ErrorActionPreference = 'Continue'
    $wait = if ($env:FLEET_GH_RETRY_SECONDS) { [int]$env:FLEET_GH_RETRY_SECONDS } else { 10 }
    $what = (@($Arguments) | Select-Object -First 2) -join ' '
    for ($try = 1; $try -le 2; $try++) {
        $errFile = [IO.Path]::GetTempFileName()
        try {
            $out = & $Gh @Arguments 2>$errFile
            $code = $LASTEXITCODE
            $errText = [IO.File]::ReadAllText($errFile)
        } finally {
            Remove-Item -LiteralPath $errFile -Force -ErrorAction SilentlyContinue
        }
        if ($code -eq 0) { return ($out -join "`n") }
        $http = if ($errText -match 'HTTP (\d{3})') { [int]$Matches[1] } else { 0 }
        $status = if ($http) { "HTTP $http" } else { "exit $code" }
        $again = $try -eq 1 -and $http -ge 500 -and $http -le 599
        Write-Host "gh-call: gh $what failed ($status)$(if ($again) { "; trying again in $wait s" })"
        if (-not $again) { return $null }
        Start-Sleep -Seconds $wait
    }
    return $null
}
