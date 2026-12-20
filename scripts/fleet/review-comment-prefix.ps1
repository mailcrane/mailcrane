<#
.SYNOPSIS
Adds the seat's bold name to the inline review comments the `code-review` skill just posted (#718), since
docs/fleet.md ("GitHub identity") asks every seat comment to start with it and the skill can't set one.

.DESCRIPTION
Run it right after `code-review … --comment`. It lists PR <n>'s inline review comments and edits only the
ones that:
  - the fleet account wrote (`gh api user`): a person's comment is never touched;
  - came from this run: in review -ReviewId, or created at or after -Since (pass the time you started
    the skill);
  - don't start with any seat's prefix yet (`**mailbot.<seat>:**`): a second run changes nothing, and
    another seat's reply posted as the same account in the window is never re-signed.
Each gets "<prefix> " in front of its body (`gh api -X PATCH repos/<repo>/pulls/comments/<id>`).

Exit codes: 0 done (or nothing to do), 1 an error. -DryRun lists the edits without making them.

The `gh` it runs can be swapped for a fake through $env:REVIEW_PREFIX_GH (a script path), which is how
review-comment-prefix.test.ps1 checks each case.

.EXAMPLE
$start = (Get-Date).ToUniversalTime().ToString('o')
# … run the code-review skill with --comment on PR 742 …
scripts/fleet/review-comment-prefix.ps1 -Pr 742 -Since $start
#>
[CmdletBinding(PositionalBinding = $false)]
param(
    [Parameter(Mandatory)] [int] $Pr,
    # The start of this run, ISO 8601. Give this or -ReviewId.
    [string] $Since,
    # The id of the review the skill posted. Give this or -Since.
    [long] $ReviewId,
    [string] $Prefix = '**mailbot.review:**',
    [string] $Repo = 'mailcrane/mailcrane',
    [switch] $DryRun
)

. (Join-Path $PSScriptRoot 'gh-call.ps1')
$gh = if ($env:REVIEW_PREFIX_GH) { $env:REVIEW_PREFIX_GH } else { 'gh' }

function Exit-Error([string] $Why) {
    Write-Output "review-comment-prefix: error: $Why"
    exit 1
}

# gh, with its output as text; $null when it failed.
function Invoke-Gh([string[]] $Arguments) {
    $ghEnc = Enter-GhUtf8; try { $out = & $gh @Arguments 2>$null; $code = $LASTEXITCODE } finally { Exit-GhUtf8 $ghEnc }
    if ($code -ne 0) { return $null }
    return (@($out) -join "`n")
}

# Free text goes to gh through a file, never as an argument: Windows PowerShell 5.1 doesn't escape
# embedded double quotes for native programs, so a body with " was split (#811).
function New-BodyFile([string] $Text) {
    $path = [IO.Path]::GetTempFileName()
    [IO.File]::WriteAllText($path, $Text, (New-Object Text.UTF8Encoding $false))
    return $path
}

if (-not $Since -and $ReviewId -le 0) { Exit-Error 'give -Since <start time> or -ReviewId <id>, so only this run is touched' }
$sinceTime = $null
if ($Since) {
    try { $sinceTime = ([datetime]::Parse($Since, [Globalization.CultureInfo]::InvariantCulture)).ToUniversalTime() }
    catch { Exit-Error "-Since isn't a time: $Since" }
}

$account = "$(Invoke-Gh @('api', 'user', '--jq', '.login'))".Trim()
if (-not $account) { Exit-Error "the fleet account couldn't be read" }

# One JSON object per line, every page.
$raw = Invoke-Gh @('api', '--paginate', "repos/$Repo/pulls/$Pr/comments?per_page=100",
    '--jq', '.[] | {id, body, created_at, pull_request_review_id, login: .user.login} | @json')
if ($null -eq $raw) { Exit-Error "#$Pr's review comments couldn't be read" }

$edited = 0
foreach ($line in @("$raw" -split "`n" | Where-Object { $_.Trim() })) {
    $c = $line | ConvertFrom-Json
    if ("$($c.login)" -ne $account) { continue }
    $inRun = $false
    if ($ReviewId -gt 0 -and [long]$c.pull_request_review_id -eq $ReviewId) { $inRun = $true }
    if ($sinceTime -and ([datetime]$c.created_at).ToUniversalTime() -ge $sinceTime) { $inRun = $true }
    if (-not $inRun) { continue }
    # Already signed, by review or by another seat: every seat posts as the same account, so a dev's
    # "**mailbot.dev1:** fixed in …" reply in the window must stay as it is.
    if ("$($c.body)" -match '^\*\*mailbot\.[\w-]+:\*\*') { continue }
    $body = "$Prefix $($c.body)"
    if ($DryRun) { Write-Output "review-comment-prefix: would prefix comment $($c.id)"; $edited++; continue }
    $file = New-BodyFile $body
    $ok = $null -ne (Invoke-Gh @('api', '-X', 'PATCH', "repos/$Repo/pulls/comments/$($c.id)", '-F', "body=@$file"))
    Remove-Item -LiteralPath $file -ErrorAction SilentlyContinue
    if (-not $ok) { Exit-Error "comment $($c.id) couldn't be edited ($edited done before it)" }
    $edited++
}
$verb = if ($DryRun) { 'would prefix' } else { 'prefixed' }
Write-Output "review-comment-prefix: #$Pr, $verb $edited comment(s)."
exit 0
