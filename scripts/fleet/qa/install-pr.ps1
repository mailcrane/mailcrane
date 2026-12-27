<#
.SYNOPSIS
Installs a PR's debug APK, from the CI run for the PR's current head, on the emulator (#722).

.DESCRIPTION
    scripts/fleet/qa/install-pr.ps1 -Pr <n> [-Crypto | -Sharer] [-Run <run id>] [-Serial <adb serial>] [-ApkDir <folder>]

After the emulator check it reads the PR's head SHA, and refuses a PR from a fork. It takes the newest
successful run of .github/workflows/ci.yml on that SHA, from a pull_request or a workflow_dispatch event, in
this repo, that still has the APK artifact, or the run `-Run <id>` names (#2934). Either way
the run goes through the same check (Test-RunIsForHead): the workflow file's path, the run's head SHA, a
completed success, this repo as both repository and head repository, and the two accepted events. The artifact
must also say it came from a run on that SHA. It downloads the artifact, reads the PR's head again (a push
meanwhile means a refusal), and runs `adb install -r` (replace only, never an uninstall first). It prints the
SHA installed, the run and its event. Exits 0, or 2 with the reason.

The APK artifact is android-debug-apk, the build QA installs. With -Crypto it is android-debug-apk-crypto-ui
instead (#3006): the debug build with the crypto screens on, such as the key import screens (ci.yml, #2530). The
checks are the same for both; the crypto APK is saved as <sha>-crypto-ui.apk and the last line says
"crypto-ui build".

With -Sharer it is android-qa-sharer-apk instead (#3070): the QA sharer (android/qa-sharer,
docs/decisions/0017-qa-sharer-app.md), a separate debug-only app that qa/share.ps1 -Links starts. Every CI run that
builds the debug APK builds it too, so any open PR's run will do. Same checks; saved as <sha>-qa-sharer.apk and the
last line says "QA sharer". -Crypto and -Sharer can't be given together.
#>
param(
    [Parameter(Mandatory)] [int] $Pr,
    [string] $Run,
    [switch] $Crypto,
    [switch] $Sharer,
    [string] $Serial,
    [string] $ApkDir,
    [string] $Config
)
$ErrorActionPreference = 'Stop'
$QaName = 'qa/install-pr'
. (Join-Path $PSScriptRoot 'common.ps1')
# -Run is text a seat took from somewhere anyone can write: digits only, checked before anything else runs.
if ($Crypto -and $Sharer) { Exit-Refused 'give -Crypto or -Sharer, not both.' }
if ($PSBoundParameters.ContainsKey('Run') -and "$Run" -notmatch '^[0-9]+\z') { Exit-Refused "-Run must be a run id (digits only)." }
$Serial = Resolve-QaDevice $Serial $Config
if (-not $ApkDir) { $ApkDir = Join-Path (Get-QaArtifactRoot) 'apk' }
$ApkDir = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($ApkDir)
# The one artifact name every check, refusal and the download use (#3006).
$Artifact = if ($Crypto) { 'android-debug-apk-crypto-ui' } elseif ($Sharer) { 'android-qa-sharer-apk' } else { 'android-debug-apk' }

# The PR's open head SHA and whether it comes from a fork; the run stops on anything unreadable.
function Get-PrHead {
    $raw = Invoke-GhLines @('pr', 'view', "$Pr", '--repo', $QaRepo, '--json', 'headRefOid,isCrossRepository,state')
    if ($null -eq $raw) { Exit-Refused "can't read PR #$Pr (gh failed)." }
    try { $o = ($raw -join "`n") | ConvertFrom-Json } catch { Exit-Refused "can't read PR #$Pr." }
    if ("$($o.state)" -ne 'OPEN') { Exit-Refused "PR #$Pr is not open." }
    # Fail closed (#3097): only a real boolean false means "a branch of this repository"; a missing, null or
    # non-boolean answer (a gh error, an older gh) is not enough to install. The raw value isn't echoed.
    if ($o.isCrossRepository -isnot [bool]) { Exit-Refused "can't tell whether PR #$Pr is from a fork: its APK isn't installed." }
    if ($o.isCrossRepository) { Exit-Refused "PR #$Pr comes from a fork: its APK isn't installed." }
    if ("$($o.headRefOid)" -notmatch '^[0-9a-f]{40}$') { Exit-Refused "PR #$Pr has no readable head SHA." }
    return "$($o.headRefOid)"
}

# One check for a listed run and for -Run. Returns the run's event, or sets $script:why and returns $null.
function Test-RunIsForHead([string] $Id, [string] $Sha) {
    $script:why = ''
    $raw = Invoke-GhLines @('api', "repos/$QaRepo/actions/runs/$Id")
    if ($null -eq $raw) { $script:why = "can't read run $Id (gh failed)."; return $null }
    try { $o = ($raw -join "`n") | ConvertFrom-Json } catch { $o = $null }
    if ($null -eq $o) { $script:why = "can't read run $Id."; return $null }
    if ("$($o.path)" -ne '.github/workflows/ci.yml') { $script:why = "run $Id is not a run of .github/workflows/ci.yml."; return $null }
    if ("$($o.head_sha)".ToLowerInvariant() -ne $Sha) { $script:why = "run $Id is not for the PR's head $($Sha.Substring(0, 7))."; return $null }
    if ("$($o.status)" -ne 'completed' -or "$($o.conclusion)" -ne 'success') { $script:why = "run $Id is not a completed success (status '$($o.status)', conclusion '$($o.conclusion)')."; return $null }
    if ("$($o.repository.full_name)" -ne $QaRepo -or "$($o.head_repository.full_name)" -ne $QaRepo) { $script:why = "run $Id is not from $QaRepo itself (a fork or another repository)."; return $null }
    if (@('pull_request', 'workflow_dispatch') -cnotcontains "$($o.event)") { $script:why = "run $Id has the event '$($o.event)': only pull_request and workflow_dispatch runs are installed."; return $null }
    return "$($o.event)"
}

# Whether the run still has an unexpired $Artifact that says it came from a run on this SHA.
function Test-RunHasApk([string] $Id, [string] $Sha) {
    $raw = Invoke-GhLines @('api', "repos/$QaRepo/actions/runs/$Id/artifacts")
    if ($null -eq $raw) { Exit-Refused "can't list run $Id's artifacts (gh failed)." }
    try { $o = ($raw -join "`n") | ConvertFrom-Json } catch { return $false }
    if ($null -eq $o -or $null -eq $o.artifacts) { return $false }
    foreach ($a in @($o.artifacts)) {
        if ("$($a.name)" -eq $Artifact -and $a.expired -ne $true -and "$($a.workflow_run.head_sha)".ToLowerInvariant() -eq $Sha) { return $true }
    }
    return $false
}

$sha = Get-PrHead
$runId = $null
$runEvent = $null
$lastWhy = ''
if ($PSBoundParameters.ContainsKey('Run')) {
    $runEvent = Test-RunIsForHead $Run $sha
    if (-not $runEvent) { Exit-Refused "-Run $Run refused: $script:why" }
    if (-not (Test-RunHasApk $Run $sha)) { Exit-Refused "run $Run has no unexpired $Artifact for the head $($sha.Substring(0, 7))." }
    $runId = $Run
} else {
    # Any event: a pull_request run or a dispatched one. Test-RunIsForHead keeps out push, schedule and merge_group.
    $rows = Invoke-GhLines @('run', 'list', '--repo', $QaRepo, '--workflow', 'ci.yml', '--commit', $sha,
        '--status', 'success', '--limit', '20', '--json', 'databaseId,headSha')
    if ($null -eq $rows) { Exit-Refused "can't list CI runs for $($sha.Substring(0, 7))." }
    try { $runs = @((($rows -join "`n") | ConvertFrom-Json) | ForEach-Object { $_ }) } catch { Exit-Refused "can't read the CI runs." }
    foreach ($row in $runs) {
        if ("$($row.databaseId)" -notmatch '^\d+$') { continue }
        # The run must be for this head, whatever the list was asked for.
        if ("$($row.headSha)" -ne $sha) { continue }
        $ev = Test-RunIsForHead "$($row.databaseId)" $sha
        if (-not $ev) { $lastWhy = $script:why; continue }
        if (Test-RunHasApk "$($row.databaseId)" $sha) { $runId = "$($row.databaseId)"; $runEvent = $ev; break }
    }
    if (-not $runId) { Exit-Refused "no successful CI run of ci.yml (a pull_request or workflow_dispatch run) for the head $($sha.Substring(0, 7)) of PR #$Pr has an $Artifact (the PR moved on, or CI hasn't passed or built it yet).$(if ($lastWhy) { " Last run refused: $lastWhy" })" }
}

New-Item -ItemType Directory -Force $ApkDir | Out-Null
$tmp = Join-Path $ApkDir "dl-$Pr-$($sha.Substring(0, 7))-$Artifact"
Remove-Item -LiteralPath $tmp -Recurse -Force -ErrorAction SilentlyContinue
New-Item -ItemType Directory -Force $tmp | Out-Null
try {
    Invoke-GhLines @('run', 'download', $runId, '--repo', $QaRepo, '-n', $Artifact, '-D', $tmp) | Out-Null
    $apk = Get-ChildItem -LiteralPath $tmp -Filter *.apk -Recurse | Select-Object -First 1
    if (-not $apk) { Exit-Refused "run $runId's $Artifact couldn't be downloaded." }
    $path = Join-Path $ApkDir $(if ($Crypto) { "$sha-crypto-ui.apk" } elseif ($Sharer) { "$sha-qa-sharer.apk" } else { "$sha.apk" })
    Move-Item -LiteralPath $apk.FullName -Destination $path -Force
}
finally { Remove-Item -LiteralPath $tmp -Recurse -Force -ErrorAction SilentlyContinue }

# A push while the download ran moved the head: this APK is no longer the PR's.
if ((Get-PrHead) -ne $sha) { Exit-Refused "PR #$Pr got a new head while its APK downloaded: run this again." }
$i = Invoke-Adb $Serial @('install', '-r', $path) -KeepErr
if ($i.Code -ne 0 -or $i.Out -notmatch '(?m)^Success\s*$') { Exit-Refused "adb install failed: $($i.Out)" }
Write-Output "qa/install-pr: installed PR #$Pr at $sha (run $runId, $runEvent$(if ($Crypto) { ', crypto-ui build' } elseif ($Sharer) { ', QA sharer' })) on $Serial"
exit 0
