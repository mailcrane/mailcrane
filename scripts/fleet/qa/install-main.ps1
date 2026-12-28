<#
.SYNOPSIS
Installs main's newest debug APK on the emulator, for a device check after a merge (#2884).

.DESCRIPTION
    scripts/fleet/qa/install-main.ps1 [-Serial <adb serial>] [-ApkDir <folder>] [-Config <file>]

install-pr.ps1 refuses a merged PR, so this is how QA puts what main now holds on the emulator. It takes the
newest successful ci.yml run on main (a push, the daily schedule run or a manual dispatch; the event and the
branch are read from the run, whatever the list was asked for) that still has the android-debug-apk artifact,
looking through the last 100 runs, because ci.yml builds no APK for a docs or fleet only push. It downloads
it and runs `adb install -r` (replace only, never an uninstall first). Emulator only: Resolve-QaDevice refuses
anything else before gh or any other adb call. It names the commit the APK was built from, and says when
main's head is newer (its commits may simply not touch the app). The APK is saved in
<ApkDir>/main-<sha7>/, a folder disk-sweep's `main-*` rule covers, and older main-* folders are removed after
a successful install. Exits 0, or 2 with the reason.
#>
param(
    [string] $Serial,
    [string] $ApkDir,
    [string] $Config
)
$ErrorActionPreference = 'Stop'
$QaName = 'qa/install-main'
. (Join-Path $PSScriptRoot 'common.ps1')
$Serial = Resolve-QaDevice $Serial $Config
if (-not $ApkDir) { $ApkDir = Get-QaArtifactRoot }
$ApkDir = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($ApkDir)

# Main's head now, to say whether the APK is built from it; unreadable is a refusal, not a guess.
$h = Invoke-GhLines @('api', "repos/$QaRepo/commits/main", '--jq', '.sha')
$mainHead = if ($null -ne $h) { "$($h -join '')".Trim() } else { '' }
if ($mainHead -notmatch '^[0-9a-f]{40}$') { Exit-Refused "can't read main's head (gh failed)." }

$rows = Invoke-GhLines @('run', 'list', '--repo', $QaRepo, '--workflow', 'ci.yml', '--branch', 'main',
    '--status', 'success', '--limit', '100', '--json', 'databaseId,headSha,headBranch,event,conclusion,createdAt')
if ($null -eq $rows) { Exit-Refused "can't list CI runs on main." }
try { $runs = @((($rows -join "`n") | ConvertFrom-Json) | ForEach-Object { $_ }); $runs = Sort-QaRuns $runs } catch { Exit-Refused "can't read the CI runs." }
$runId = $null
$sha = $null
foreach ($run in $runs) {
    if ("$($run.databaseId)" -notmatch '^\d+$' -or "$($run.headSha)" -notmatch '^[0-9a-f]{40}$') { continue }
    # Only a run of main's own code counts (a push, the daily schedule run, a manual dispatch): not a pull
    # request's run, a merge group's or another branch's.
    if ("$($run.event)" -notin 'push', 'schedule', 'workflow_dispatch' -or "$($run.headBranch)" -ne 'main') { continue }
    $names = Invoke-GhLines @('api', "repos/$QaRepo/actions/runs/$($run.databaseId)/artifacts", '--jq', '.artifacts[] | select(.expired | not) | .name')
    if ($null -eq $names) { Exit-Refused "can't list run $($run.databaseId)'s artifacts (gh failed)." }
    if (@($names | Where-Object { "$_".Trim() -eq 'android-debug-apk' }).Count -gt 0) { $runId = "$($run.databaseId)"; $sha = "$($run.headSha)"; break }
}
if (-not $runId) { Exit-Refused 'none of the last 100 successful runs of ci.yml on main has an android-debug-apk (CI failed, or the artifacts expired).' }

New-Item -ItemType Directory -Force $ApkDir | Out-Null
$dest = Join-Path $ApkDir "main-$($sha.Substring(0, 7))"
$tmp = Join-Path $ApkDir "dl-main-$($sha.Substring(0, 7))"
Remove-Item -LiteralPath $tmp -Recurse -Force -ErrorAction SilentlyContinue
New-Item -ItemType Directory -Force $tmp | Out-Null
try {
    $dl = Invoke-GhLines @('run', 'download', $runId, '--repo', $QaRepo, '-n', 'android-debug-apk', '-D', $tmp)
    if ($null -eq $dl) { Exit-Refused "gh failed downloading run $runId's android-debug-apk." }
    $apk = Get-ChildItem -LiteralPath $tmp -Filter *.apk -Recurse | Select-Object -First 1
    if (-not $apk) { Exit-Refused "run $runId's android-debug-apk couldn't be downloaded." }
    New-Item -ItemType Directory -Force $dest | Out-Null
    $path = Join-Path $dest "main-$sha.apk"
    Move-Item -LiteralPath $apk.FullName -Destination $path -Force
}
finally { Remove-Item -LiteralPath $tmp -Recurse -Force -ErrorAction SilentlyContinue }

$i = Invoke-Adb $Serial @('install', '-r', $path) -KeepErr
if ($i.Code -ne 0 -or $i.Out -notmatch '(?m)^Success\s*$') { Exit-Refused "adb install failed: $($i.Out)" }
Write-Output "qa/install-main: installed main at $sha (run $runId) on $Serial"
# Older main APKs are of no use: the folder name is what disk-sweep matches, so remove them here as well.
Get-ChildItem -LiteralPath $ApkDir -Directory -Filter 'main-*' -ErrorAction SilentlyContinue |
    Where-Object { $_.FullName -ne $dest -and $_.Name -match '^main-[0-9a-f]{7}$' } |
    ForEach-Object { Remove-Item -LiteralPath $_.FullName -Recurse -Force -ErrorAction SilentlyContinue }
if ($sha -ne $mainHead) {
    Write-Output "qa/install-main: note: main's head is now $mainHead, newer than this build. CI builds no APK for a commit that doesn't touch the app, so this may still be what main runs; if the newer commits changed android/ or core/, wait for a later build."
}
exit 0
