<#
.SYNOPSIS
Installs a PR's debug APK, from the CI run for the PR's current head, on the emulator (#722).

.DESCRIPTION
    scripts/fleet/qa/install-pr.ps1 -Pr <n> [-Serial <adb serial>] [-ApkDir <folder>]

After the emulator check it reads the PR's head SHA, and refuses a PR from a fork. It takes the newest
successful pull_request run of ci.yml for that SHA that still has the android-debug-apk artifact, and
refuses any run whose own head SHA isn't the PR's current one. It downloads the artifact, reads the PR's head
again (a push meanwhile means a refusal), and runs `adb install -r` (replace only, never an uninstall first).
It prints the SHA installed. Exits 0, or 2 with the reason.
#>
param(
    [Parameter(Mandatory)] [int] $Pr,
    [string] $Serial,
    [string] $ApkDir,
    [string] $Config
)
$ErrorActionPreference = 'Stop'
$QaName = 'qa/install-pr'
. (Join-Path $PSScriptRoot 'common.ps1')
$Serial = Resolve-QaDevice $Serial $Config
if (-not $ApkDir) { $ApkDir = Join-Path (Get-QaArtifactRoot) 'apk' }
$ApkDir = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($ApkDir)

function Invoke-GhLines([string[]] $GhArgs) {
    $r = Invoke-Native $ghExe $GhArgs
    if ($r.Code -ne 0) { return $null }
    return @($r.Out -split "`n")
}
# The PR's open head SHA and whether it comes from a fork; the run stops on anything unreadable.
function Get-PrHead {
    $raw = Invoke-GhLines @('pr', 'view', "$Pr", '--repo', $QaRepo, '--json', 'headRefOid,isCrossRepository,state')
    if ($null -eq $raw) { Exit-Refused "can't read PR #$Pr (gh failed)." }
    try { $o = ($raw -join "`n") | ConvertFrom-Json } catch { Exit-Refused "can't read PR #$Pr." }
    if ("$($o.state)" -ne 'OPEN') { Exit-Refused "PR #$Pr is not open." }
    if ($o.isCrossRepository -eq $true) { Exit-Refused "PR #$Pr comes from a fork: its APK isn't installed." }
    if ("$($o.headRefOid)" -notmatch '^[0-9a-f]{40}$') { Exit-Refused "PR #$Pr has no readable head SHA." }
    return "$($o.headRefOid)"
}

$sha = Get-PrHead
$rows = Invoke-GhLines @('run', 'list', '--repo', $QaRepo, '--workflow', 'ci.yml', '--commit', $sha, '--event', 'pull_request',
    '--status', 'success', '--limit', '10', '--json', 'databaseId,headSha')
if ($null -eq $rows) { Exit-Refused "can't list CI runs for $($sha.Substring(0, 7))." }
try { $runs = @((($rows -join "`n") | ConvertFrom-Json) | ForEach-Object { $_ }) } catch { Exit-Refused "can't read the CI runs." }
$runId = $null
foreach ($run in $runs) {
    if ("$($run.databaseId)" -notmatch '^\d+$') { continue }
    # The run must be for this head, whatever the list was asked for.
    if ("$($run.headSha)" -ne $sha) { continue }
    $names = Invoke-GhLines @('api', "repos/$QaRepo/actions/runs/$($run.databaseId)/artifacts", '--jq', '.artifacts[] | select(.expired | not) | .name')
    if ($null -eq $names) { Exit-Refused "can't list run $($run.databaseId)'s artifacts (gh failed)." }
    if (@($names | Where-Object { "$_".Trim() -eq 'android-debug-apk' }).Count -gt 0) { $runId = "$($run.databaseId)"; break }
}
if (-not $runId) { Exit-Refused "no successful CI run for the head $($sha.Substring(0, 7)) of PR #$Pr has an android-debug-apk (the PR moved on, or CI hasn't passed or built it yet)." }

New-Item -ItemType Directory -Force $ApkDir | Out-Null
$tmp = Join-Path $ApkDir "dl-$Pr-$($sha.Substring(0, 7))"
Remove-Item -LiteralPath $tmp -Recurse -Force -ErrorAction SilentlyContinue
New-Item -ItemType Directory -Force $tmp | Out-Null
try {
    Invoke-GhLines @('run', 'download', $runId, '--repo', $QaRepo, '-n', 'android-debug-apk', '-D', $tmp) | Out-Null
    $apk = Get-ChildItem -LiteralPath $tmp -Filter *.apk -Recurse | Select-Object -First 1
    if (-not $apk) { Exit-Refused "run $runId's android-debug-apk couldn't be downloaded." }
    $path = Join-Path $ApkDir "$sha.apk"
    Move-Item -LiteralPath $apk.FullName -Destination $path -Force
}
finally { Remove-Item -LiteralPath $tmp -Recurse -Force -ErrorAction SilentlyContinue }

# A push while the download ran moved the head: this APK is no longer the PR's.
if ((Get-PrHead) -ne $sha) { Exit-Refused "PR #$Pr got a new head while its APK downloaded: run this again." }
$i = Invoke-Adb $Serial @('install', '-r', $path) -KeepErr
if ($i.Code -ne 0 -or $i.Out -notmatch '(?m)^Success\s*$') { Exit-Refused "adb install failed: $($i.Out)" }
Write-Output "qa/install-pr: installed PR #$Pr at $sha (run $runId) on $Serial"
exit 0
