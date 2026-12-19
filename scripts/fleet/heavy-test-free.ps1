<#
.SYNOPSIS
Test helper for the heavy tests (#2576): writes the fake free-memory file (MAILCRANE_HEAVY_FREE_MB_FILE) so a
heavy.ps1 reading it at that moment never sees it half written, and the write never fails.

.DESCRIPTION
Dot-source this file. Set-FreeMB writes a temp file in the target's folder, then swaps it over the target in one
step (File.Replace, or a move when the target doesn't exist yet), so a reader sees the old number or the new one,
never an empty file. A reader holding the target open makes the swap fail with a sharing violation; the swap is then
tried again until $TimeoutSeconds (2) have passed, and only then does it throw. The retry waits a few
milliseconds between tries, not for a fixed time: it ends at the first swap that works.
#>
function Set-FreeMB([string] $Path, [int] $MB, [double] $TimeoutSeconds = 2) {
    $tmp = "$Path.$PID.$([guid]::NewGuid().ToString('N')).tmp"
    [IO.File]::WriteAllText($tmp, "$MB")
    $clock = [Diagnostics.Stopwatch]::StartNew()
    try {
        while ($true) {
            try {
                if (Test-Path -LiteralPath $Path) { [IO.File]::Replace($tmp, $Path, [NullString]::Value) }
                else { [IO.File]::Move($tmp, $Path) }
                return
            } catch [IO.IOException], [UnauthorizedAccessException] {
                # A reader has the file open (a sharing violation), or the target vanished between the test and
                # the swap: try again until the time is up.
                if ($clock.Elapsed.TotalSeconds -ge $TimeoutSeconds) { throw }
                Start-Sleep -Milliseconds 5
            }
        }
    } finally {
        if (Test-Path -LiteralPath $tmp) { Remove-Item -LiteralPath $tmp -Force -ErrorAction SilentlyContinue }
    }
}
