<#
.SYNOPSIS
When a seat's next wake-up is due (#3257), shared by wake-gate.ps1 (writes and checks it) and pr-sweep.ps1 (OVERDUE-WAKE).
Dot-source it; it only defines functions and the two values below.
#>

# The always-on seats (docs/fleet.md, Pace with ScheduleWakeup). Every other seat stops on an empty queue by design.
$WakeSeats = @('lead', 'dev1', 'review', 'qa')
# The longest sleep a quiet seat takes is 1,800 s (30 min); 5 more for the wake-up itself.
$WakeDueMinutes = 35

function Get-WakeDir {
    if ($env:MAILCRANE_WAKE_DIR) { return $env:MAILCRANE_WAKE_DIR }
    return (Join-Path $env:LOCALAPPDATA 'mailcrane')
}

# A seat's committed state, or $null when the file is missing, unreadable or not one JSON object.
function Read-WakeState([string] $Path) {
    try {
        if (-not (Test-Path -LiteralPath $Path)) { return $null }
        $s = Get-Content -Raw -LiteralPath $Path -ErrorAction Stop | ConvertFrom-Json -ErrorAction Stop
        if ($s -is [Management.Automation.PSCustomObject]) { return $s }
    } catch { }
    return $null
}

# The state's nextWakeDue in UTC, or $null when it has none or it isn't an ISO time (a hand edit).
function Get-WakeDue($State) {
    if ($null -eq $State) { return $null }
    $v = $State.nextWakeDue
    # PowerShell 7's ConvertFrom-Json has already made it a date; 5.1 leaves the text.
    if ($v -is [datetime]) { return $v.ToUniversalTime() }
    $t = [datetime]::MinValue
    $style = [Globalization.DateTimeStyles]'AssumeUniversal, AdjustToUniversal'
    if ("$v" -match '^\d{4}-\d\d-\d\dT' -and [datetime]::TryParse("$v", [Globalization.CultureInfo]::InvariantCulture, $style, [ref]$t)) { return $t }
    return $null
}
