<#
.SYNOPSIS
Tests board-sync.ps1 (#753, #1015) against a fake `gh` serving a recorded repository and two boards,
and recording every write.

.DESCRIPTION
Status: a draft -> In progress; ready -> In review; needs-qa -> QA unless the head commit has a
`mailbot-qa/passed` status in state SUCCESS (#2231: the qa-verified and qa-light labels don't count) -> In
review; an issue labelled agent-ready -> Ready; an issue a fleet PR closes follows that PR; a Status set
by hand on an issue is left alone; a wrong Status on a PR is repaired. Seat: a fleet PR's Owner: line ->
that seat; the same line on an outsider's PR -> human; an unknown seat -> ignored and logged; a body
edited by someone else -> ignored.

Two boards (#1015): a PR that touches only pipeline files goes on the fleet board; an area:ci issue on
the app board is moved (added to the fleet board with its Status, removed from the app board); a merged
PR and a closed issue get Done; a closed area:ci item on the app board is moved and set Done; an open
item marked Done goes back to Ready or Backlog; without a fleet board, everything stays on the app
board. Get-ItemBoard's rules on their own. Nothing is written when nothing differs, or in a dry run, and
a refused write warns once and exits 0.

.EXAMPLE
scripts/fleet/board-sync.test.ps1
Prints "ok" and exits 0, or the failed checks and exits 1.
#>
$script = Join-Path $PSScriptRoot 'board-sync.ps1'
$dir = Join-Path ([IO.Path]::GetTempPath()) "board-sync-test-$PID"
New-Item -ItemType Directory -Force $dir | Out-Null
$failed = 0
function Check([bool] $Ok, [string] $What) {
    if (-not $Ok) { Write-Host "FAIL: $What" -ForegroundColor Red; $script:failed++ }
}

# Routing on its own (board-route.ps1).
. (Join-Path $PSScriptRoot 'board-route.ps1')
Check ((Get-ItemBoard @('fleet') @('scripts/fleet/merge.ps1', 'docs/changelog.d/1.internal.md')) -eq 'fleet') 'a PR touching only fleet scripts (and a fragment) -> fleet'
Check ((Get-ItemBoard @('fleet') @('.github/workflows/ci.yml', 'docs/fleet.md', '.claude/agents/mailcrane-dev.md', 'scripts/pr_checks.py')) -eq 'fleet') 'workflows, fleet.md, roles and CI helper scripts -> fleet'
Check ((Get-ItemBoard @('fleet') @('scripts/fleet/merge.ps1', 'core/src/lib.rs')) -eq 'app') 'a PR touching app code too -> app'
Check ((Get-ItemBoard @('fleet', 'area:ci', 'area:core') @('core/src/lib.rs', '.github/workflows/ci.yml')) -eq 'fleet') 'area:ci decides first, even with app files (no area:ci item on the app board)'
Check ((Get-ItemBoard @('fleet') @('docs/changelog.d/1.fix.md')) -eq 'app') 'only a fragment -> by labels: app'
Check ((Get-ItemBoard @('area:ci', 'agent-ready')) -eq 'fleet') 'an area:ci issue -> fleet'
Check ((Get-ItemBoard @('area:android')) -eq 'app') 'an area:android issue -> app'
Check ((Get-ItemBoard @('fleet', 'area:docs') $null 'Fold the note into docs/fleet.md') -eq 'fleet') 'a fleet docs issue about docs/fleet.md -> fleet'
Check ((Get-ItemBoard @('fleet', 'area:docs') $null 'The user guide for colour flags') -eq 'app') 'a user-docs issue -> app'
Check ((Get-ItemBoard @('fleet') @('website/content/docs/faq.md')) -eq 'app') 'the website -> app'
# The alpha path stays on the app board, even with area:ci (the lead: the app board is what ships).
Check ((Get-ItemBoard @('area:ci') $null '' $false "m6") -eq 'app') 'a milestone (m6) keeps area:ci on the app board'
Check ((Get-ItemBoard @('area:ci') $null '' $false '') -eq 'fleet') 'no milestone: area:ci stays on the fleet board'
Check ((Get-ItemBoard @('area:ci') $null '' $false 'pre-launch') -eq 'fleet') 'a milestone that is not m0-m8 does not count'
# The open-items query must fetch the milestone, or routing by it sees none (#1079).
$syncSrc = Get-Content -Raw -LiteralPath (Join-Path $PSScriptRoot 'board-sync.ps1')
Check ($syncSrc -match 'pullRequests\(states: OPEN[^}]*?\n\s*nodes \{[^\n]*milestone \{ title \}' -and $syncSrc -match 'issues\(states: OPEN[^\n]*\n\s*nodes \{[^\n]*milestone \{ title \}') 'the open PR and issue queries fetch the milestone'
Check ((Get-ItemBoard @('area:ci') @('.github/workflows/release.yml')) -eq 'app') 'a PR touching release.yml -> app'
Check ((Get-ItemBoard @('area:ci') $null '' $true) -eq 'app') 'on the alpha path (#917 or a release item) -> app'
$alphaSet = Get-AlphaNumbers "- [ ] **#70 Release builds signed.**`n- [ ] #905 Drawer`n- [x] #895 done`nsee #12abc"
Check ($alphaSet.ContainsKey(905) -and $alphaSet.ContainsKey(895) -and $alphaSet.ContainsKey(70) -and $alphaSet.ContainsKey(1017) -and $alphaSet.ContainsKey(1018) -and -not $alphaSet.ContainsKey(12)) 'the checklist''s numbers and the release items are the alpha path (#12abc is not a reference)'

# A body that starts with U+FEFF (#2372) reads like the same body without it: Owner line, Closes #n.
. (Join-Path $PSScriptRoot 'issue-refs.ps1')
$ast = [System.Management.Automation.Language.Parser]::ParseFile($script, [ref]$null, [ref]$null)
foreach ($fn in $ast.FindAll({ param($n) $n -is [System.Management.Automation.Language.FunctionDefinitionAst] -and $n.Name -in 'Get-ClosedRefs', 'Get-PrSeat' }, $true)) {
    . ([scriptblock]::Create($fn.Extent.Text))
}
$bom = [string][char]0xFEFF
$seatOpts = @('dev1', 'dev2')
foreach ($b in @("Owner: mailbot.dev2", "${bom}Owner: mailbot.dev2", "$bom${bom}Owner: mailbot.dev2`r`nCloses #5")) {
    Check ((Get-PrSeat ([pscustomobject]@{ body = $b; author = [pscustomobject]@{ login = 'fleet-account' }; editor = $null }) 'fleet-account' $seatOpts).Seat -eq 'dev2') "an Owner line behind $($b.Length - 'Owner: mailbot.dev2'.Length) extra chars is read as dev2"
}
Check ((@(Get-ClosedRefs "${bom}Closes #12") -join ',') -eq '12') 'Closes #n behind a BOM links the issue'
Check ((@(Get-ClosedRefs "${bom}${bom}Fixes #3`nlater ${bom}Closes #4") -join ',') -eq '3,4') 'two leading BOMs drop; the mid-body one is kept and the text still matches'
Check (@(Get-ClosedRefs "$bom").Count -eq 0 -and @(Get-ClosedRefs $null).Count -eq 0) 'a body of only a BOM, and null, link nothing'

$fake = Join-Path $dir 'gh.ps1'
Set-Content -LiteralPath $fake -Encoding utf8 -Value @'
$d = $env:FAKE_DIR
$q = ''
foreach ($a in $args) { if ($a -match '^query=@(.+)$') { $q = Get-Content -Raw $Matches[1] } }
# The mutation's variables only (query=@file is the query itself).
$vars = ($args | Where-Object { $_ -match '^(p|c|i|f|o|after)=' }) -join ' '
if ($env:FAKE_FAIL_WRITES -and $q -match 'mutation') { exit 1 }
if ($q -match 'addProjectV2ItemById') {
    Add-Content (Join-Path $d 'writes.txt') "add $vars"
    $c = ($args | Where-Object { $_ -match '^c=' } | Select-Object -First 1).Substring(2)
    '{"data":{"addProjectV2ItemById":{"item":{"id":"NEW-' + $c + '"}}}}'; exit 0
}
if ($q -match 'unarchiveProjectV2Item') { Add-Content (Join-Path $d 'writes.txt') "unarchive $vars"; '{}'; exit 0 }
if ($q -match 'archiveProjectV2Item') { Add-Content (Join-Path $d 'writes.txt') "archive $vars"; '{}'; exit 0 }
if ($q -match 'clearProjectV2ItemFieldValue') { Add-Content (Join-Path $d 'writes.txt') "clear $vars"; '{}'; exit 0 }
if ($q -match 'deleteProjectV2Item') { Add-Content (Join-Path $d 'writes.txt') "delete $vars"; '{}'; exit 0 }
if ($q -match 'updateProjectV2ItemFieldValue') { Add-Content (Join-Path $d 'writes.txt') "set $vars"; '{}'; exit 0 }
if ($q -match 'node\(id: \$p\)') {
    $p = ($args | Where-Object { $_ -match '^p=' } | Select-Object -First 1).Substring(2)
    Get-Content -Raw (Join-Path $d "items-$p.json"); exit 0
}
if ($q) { Get-Content -Raw (Join-Path $d 'data.json'); exit 0 }
exit 1
'@

function Labels([string[]] $L) { @{ nodes = @($L | ForEach-Object { @{ name = $_ } }) } }
function Files([string[]] $F) { @{ nodes = @($F | ForEach-Object { @{ path = $_ } }) } }
function Pr([int] $N, [bool] $Draft = $false, [string[]] $L = @('fleet'), [string] $Body = '', [string] $Author = 'fleet-account', [string] $Editor = $null,
    [string[]] $F = @('core/src/lib.rs'), [string] $State = 'OPEN', [object[]] $Ctx = $null) {
    @{ id = "PR$N"; number = $N; state = $State; isDraft = $Draft; body = $Body; author = @{ login = $Author }
        editor = $(if ($Editor) { @{ login = $Editor } } else { $null }); labels = (Labels $L); files = (Files $F)
        commits = @{ nodes = @(@{ commit = @{ status = $(if ($null -eq $Ctx) { $null } else { @{ contexts = @($Ctx) } }) } }) } }
}
function Ctx([string] $Name, [string] $State) { @{ context = $Name; state = $State } }
function Issue([int] $N, [string[]] $L = @(), [string] $State = 'OPEN', [string] $Body = '') { @{ id = "I$N"; number = $N; state = $State; body = $Body; labels = (Labels $L) } }
function Item([string] $Board, $Content, [string] $Status, [string] $Seat, [string] $At = '', [hashtable] $Extra = @{}) {
    $v = @()
    if ($Status) { $v += @{ name = $Status; updatedAt = $(if ($At) { $At } else { $null }); field = @{ name = 'Status' } } }
    foreach ($k in $Extra.Keys) { $v += @{ name = $Extra[$k]; field = @{ name = $k } } }
    if ($Seat) { $v += @{ name = $Seat; field = @{ name = 'Seat' } } }
    @{ id = "$Board-ITEM$($Content.number)"; isArchived = $false; content = $Content; fieldValues = @{ nodes = $v } }
}
function Board([string] $Id, [int] $Number, [string] $Title) {
    $statusOpts = 'Backlog', 'Ready', 'In progress', 'In review', 'QA', 'Done' | ForEach-Object { @{ id = "$Id-S-$_"; name = $_ } }
    $phaseOpts = 'M3', 'M4', 'M5', 'M6', 'M7', 'M8', 'post-1.0' | ForEach-Object { @{ id = "$Id-O-$_"; name = $_ } }
    $prioOpts = 'P1', 'P2', 'P3', 'P4' | ForEach-Object { @{ id = "$Id-O-$_"; name = $_ } }
    $seatOpts = 'dev1', 'dev2', 'dev3', 'review', 'qa', 'lead', 'windows', 'human', 'docs' | ForEach-Object { @{ id = "$Id-T-$_"; name = $_ } }
    @{ id = $Id; number = $Number; title = $Title; closed = $false
        fields = @{ nodes = @(@{ id = "$Id-F-Status"; name = 'Status'; options = $statusOpts }, @{ id = "$Id-F-Seat"; name = 'Seat'; options = $seatOpts }, @{ id = "$Id-F-Phase"; name = 'Phase'; options = $phaseOpts }, @{ id = "$Id-F-Priority"; name = 'Priority'; options = $prioOpts }) } }
}
function Write-Items([string] $Id, [object[]] $Items) {
    @{ data = @{ node = @{ items = @{ pageInfo = @{ hasNextPage = $false; endCursor = $null }; nodes = @($Items) } } } } |
        ConvertTo-Json -Depth 20 | Set-Content -Encoding utf8 (Join-Path $dir "items-$Id.json")
}

$pr2 = Pr 2 -Body 'Owner: mailbot.dev3'
$pr3 = Pr 3 -L @('fleet', 'needs-qa') -Body 'Owner: mailbot.dev1'
$pr9 = Pr 9 -Body 'Owner: mailbot.dev1'
$i103 = Issue 103 @('agent-ready')
$i104 = Issue 104
$i105 = Issue 105 @('area:ci') -Body 'A fleet script fix'
$pr30 = Pr 30 -State 'MERGED' -F @('core/src/x.rs')
$i31 = Issue 31 @('area:android') -State 'CLOSED'
$i32 = Issue 32 @('area:ci') -State 'CLOSED'
$i106 = Issue 106 @('agent-ready')
$i107 = Issue 107
$i108 = Issue 108 @('area:ci', 'agent-ready')
$i109 = Issue 109 @('area:ci') -Body 'half moved'
# #1064, gap C: hand-set statuses with no open PR, by how long they have stood.
$old = [datetime]::UtcNow.AddHours(-72).ToString('yyyy-MM-ddTHH:mm:ssZ')
$recent = [datetime]::UtcNow.AddHours(-2).ToString('yyyy-MM-ddTHH:mm:ssZ')
$i120 = Issue 120 @('agent-ready')   # In progress for 72 h: back to Ready
$i121 = Issue 121                  # In review for 72 h: back to Backlog
$i122 = Issue 122 @('agent-ready')   # In progress for 2 h: left alone
$i123 = Issue 123 @('agent-ready')   # QA for 72 h, but an open PR closes it: follows the PR
$i124 = Issue 124 @('agent-ready')   # In progress for 72 h, an open PR says Part of #124: left alone
$i125 = Issue 125 @('agent-ready')   # In progress for 72 h; a maintainer's PR with no fleet label closes it: left alone
$i126 = Issue 126 @('agent-ready')   # same, the non-fleet PR says Part of #126
# #1064, gap B: Done items by how long ago they closed.
function Closed([int] $N, [int] $DaysAgo) { $c = Issue $N -State 'CLOSED'; if ($DaysAgo -ge 0) { $c.closedAt = [datetime]::UtcNow.AddDays(-$DaysAgo).ToString('yyyy-MM-ddTHH:mm:ssZ') }; $c }
$c130 = Closed 130 20   # Done, closed 20 days ago: archived
$c131 = Closed 131 3    # Done, closed 3 days ago: stays
$c132 = Closed 132 20   # closed 20 days ago but Ready: gets Done first, archived by a later run
$c133 = Closed 133 -1   # Done, no closedAt: stays
# #1064, gap D: Phase from the milestone. Priority (gap E) is dropped: Priority is never read or written.
function Backlogged([int] $N, [string[]] $L = @(), [string] $Milestone = '') { $x = Issue $N $L; if ($Milestone) { $x.milestone = @{ title = $Milestone } }; $x }
$f140 = Backlogged 140 -Milestone 'm4'                   # Phase empty: set M4
$f141 = Backlogged 141 @('post-1.0')                   # set post-1.0
$f142 = Backlogged 142 -Milestone 'm3'                   # already M3: untouched
$f143 = Backlogged 143                                 # Phase M5 set by hand, nothing maps: stays
$f144 = Backlogged 144 @('P2')                         # a P label: Priority is not touched
$f145 = Backlogged 145                                 # Priority P1 set by hand, no label: stays
$f146 = Backlogged 146 -Milestone 'm1'                   # m1 is not a Phase: nothing, and a hand-set Phase stays
$other102 = @{ id = 'OTHER102'; number = 102; state = 'CLOSED'; body = ''; repository = @{ nameWithOwner = 'mailcrane/other' }; labels = (Labels @()) }
$repo = @{
    pullRequests = @{ nodes = @(
            (Pr 1 -Draft $true -Body "Closes #101`n`nOwner: mailbot.dev2"),          # draft, dev2; closes #101
            $pr2,                                                                     # ready, already right on the board
            $pr3,                                                                     # waiting for QA
            (Pr 4 -L @('fleet', 'needs-qa', 'qa-verified') -Body 'Owner: mailbot.dev1'),  # stale label, no status on the head: QA (#2231)
            (Pr 40 -L @('fleet', 'needs-qa') -Body 'Owner: mailbot.dev1' -Ctx @((Ctx 'mailbot-qa/passed' 'SUCCESS'))),   # QA passed this head
            (Pr 41 -L @('fleet', 'needs-qa', 'qa-verified', 'qa-light') -Body 'Owner: mailbot.dev1' -Ctx @()),   # labels, no contexts
            (Pr 42 -L @('fleet', 'needs-qa') -Body 'Owner: mailbot.dev1' -Ctx @((Ctx 'mailbot-qa/passed' 'FAILURE'), (Ctx 'mailbot-qa/passed' 'SUCCESS'))),  # a re-run passed
            (Pr 43 -L @('fleet', 'needs-qa', 'qa-verified') -Body 'Owner: mailbot.dev1' -Ctx @((Ctx 'mailbot-qa/passed' 'FAILURE'))),
            (Pr 44 -L @('fleet', 'needs-qa') -Body 'Owner: mailbot.dev1' -Ctx @((Ctx 'mailbot-qa/passed' 'PENDING'))),
            (Pr 45 -L @('fleet', 'needs-qa') -Body 'Owner: mailbot.dev1' -Ctx @((Ctx 'mailbot-qa/passed-old' 'SUCCESS'), (Ctx 'mailbot-qa' 'SUCCESS'), (Ctx 'mailbot-review/cleared' 'SUCCESS'))),
            (Pr 46 -L @('fleet') -Body 'Owner: mailbot.dev1'),                         # no needs-qa, no status: In review
            (Pr 5 -L @() -Body 'Owner: mailbot.dev2' -Author 'an-outsider'),               # outsider's PR (no fleet label)
            (Pr 6 -L @('fleet') -Body 'Owner: mailbot.dev2' -Author 'a-person'),      # a person's fleet-labelled PR
            (Pr 7 -Body 'Owner: mailbot.nobody'),                                     # unknown seat
            (Pr 8 -Body 'Owner: mailbot.dev3' -Editor 'an-outsider'),                 # body edited by someone else
            $pr9,                                                                     # wrong Status on the board: repaired
            (Pr 20 -Body 'Owner: mailbot.docs' -F @('scripts/fleet/merge.ps1', 'docs/changelog.d/20.internal.md')),  # pipeline only: fleet board
            (Pr 21 -Body "Closes #108`nOwner: mailbot.dev3" -F @('.github/workflows/ci.yml')),  # closes an alpha item: app board
            (Pr 27 -Body 'Owner: mailbot.docs' -F @(1..99 | ForEach-Object { "scripts/fleet/f$_.ps1" })),   # 99 pipeline files: all listed, fleet board (#2436)
            (Pr 28 -Body 'Owner: mailbot.docs' -F @(1..100 | ForEach-Object { "scripts/fleet/f$_.ps1" })),  # exactly 100: may be cut short, goes by its labels: app board (#2436)
            (Pr 23 -Draft $true -Body "Closes #123`nOwner: mailbot.dev1"),        # closes #123 (stuck by age, but followed)
            (Pr 24 -Draft $true -Body "Part of #124`nOwner: mailbot.dev1"),  # names #124: not stuck
            (Pr 25 -L @() -Body 'Closes #125' -Author 'a-person'),            # no fleet label: still keeps #125 from being stuck
            (Pr 26 -L @() -Body 'Part of #126' -Author 'a-person')) }
    alphaChecklist = @{ body = "- [ ] #108 signing in CI`n- [ ] #905 drawer" }
    issues = @{ nodes = @(
            (Issue 101),                         # follows #1
            (Issue 102 @('agent-ready')),        # Ready
            $i103,                               # set by hand to In progress: left alone
            $i104,                               # on the board with no Status: Backlog
            $i105,                               # area:ci on the app board, by hand In progress: moved, Status kept
            $i106,                               # open, marked Done, agent-ready: back to Ready
            $i107,                               # open, marked Done: back to Backlog
            $i108,                               # area:ci but on the alpha checklist: stays on the app board
            $i109,                              # half moved: on both boards, the new item empty
            $i120, $i121, $i122, $i123, $i124, $i125, $i126,   # #1064 gap C, see above
            $f140, $f141, $f142, $f143, $f144, $f145, $f146) }   # #1064 gap D
}
$appItems = @(
    (Item 'APP' $pr2 'In review' 'dev3'),
    (Item 'APP' $pr3 'In review' ''),
    (Item 'APP' $pr9 'Done' 'dev1'),
    (Item 'APP' $i103 'In progress' 'dev1'),
    (Item 'APP' $i104 '' ''),
    (Item 'APP' $i105 'In progress' 'docs'),
    (Item 'APP' $pr30 'In review' 'dev1'),      # merged: Done
    (Item 'APP' $i31 'Ready' ''),               # closed: Done
    (Item 'APP' $i32 'Ready' ''),               # closed area:ci on the app board: moved and Done
    (Item 'APP' $i106 'Done' ''),
    (Item 'APP' $i107 'Done' ''),
    (Item 'APP' $i108 'Ready' ''),
    (Item 'APP' $i109 'In progress' 'dev3'),
    (Item 'APP' $i120 'In progress' 'dev2' $old),
    (Item 'APP' $i121 'In review' '' $old),
    (Item 'APP' $i122 'In progress' 'dev2' $recent),
    (Item 'APP' $i123 'QA' '' $old),
    (Item 'APP' $i124 'In progress' 'dev1' $old),
    (Item 'APP' $i125 'In progress' 'dev1' $old),
    (Item 'APP' $i126 'In progress' 'dev1' $old),
    (Item 'APP' $c130 'Done' ''),
    (Item 'APP' $c131 'Done' ''),
    (Item 'APP' $c132 'Ready' ''),
    (Item 'APP' $c133 'Done' ''),
    (Item 'APP' $f140 'Backlog' '' -Extra @{ Phase = $null }),
    (Item 'APP' $f141 'Backlog' ''),
    (Item 'APP' $f142 'Backlog' '' -Extra @{ Phase = 'M3' }),
    (Item 'APP' $f143 'Backlog' '' -Extra @{ Phase = 'M5' }),
    (Item 'APP' $f144 'Backlog' ''),
    (Item 'APP' $f145 'Backlog' '' -Extra @{ Priority = 'P1' }),
    (Item 'APP' $f146 'Backlog' '' -Extra @{ Phase = 'M4' }),
    (Item 'APP' $other102 'Ready' ''))        # another repository's #102: never touched
function Write-Data([bool] $WithFleet) {
    # The app board by number; the fleet board from a title search, which can return look-alikes.
    $fleet = @((Board 'OLD' 9 'Mailcrane fleet old'))
    if ($WithFleet) { $fleet += (Board 'FLEET' 2 'Mailcrane fleet') }
    @{ data = @{ repository = $repo; organization = @{ appBoard = (Board 'APP' 1 'Mailcrane'); fleetBoards = @{ nodes = $fleet } } } } |
        ConvertTo-Json -Depth 20 | Set-Content -Encoding utf8 (Join-Path $dir 'data.json')
}
Write-Items 'APP' $appItems
$fleetStart = @((Item 'FLEET' $i109 '' ''))
Write-Items 'FLEET' $fleetStart
Write-Data $true

$env:BOARD_SYNC_GH = $fake
$env:FAKE_DIR = $dir
$writes = Join-Path $dir 'writes.txt'
function Invoke-Sync([string[]] $Extra = @()) {
    Remove-Item -LiteralPath $writes -ErrorAction SilentlyContinue
    $cap = if ($Extra -contains '-MaxWrites') { @() } else { @('-MaxWrites', '200') }
    $o = (& powershell -NoProfile -ExecutionPolicy Bypass -File $script -FleetAccount fleet-account -WritePauseMs 0 @cap @Extra) -join "`n"
    $script:code = $LASTEXITCODE
    $script:w = if (Test-Path $writes) { @(Get-Content $writes) } else { @() }
    return $o
}
function Wrote([string] $Board, [string] $Item, [string] $Field, [string] $Option) {
    $letter = if ($Field -eq 'Seat') { 'T' } else { 'S' }
    @($w | Where-Object { $_ -match "^set p=$Board i=$Item f=$Board-F-$Field o=$Board-$letter-$([regex]::Escape($Option))$" }).Count -eq 1
}
try {
    $out = Invoke-Sync
    Check ($code -eq 0) "exit 0 (got $code):`n$out"
    # Status and Seat, as before.
    Check (@($w | Where-Object { $_ -eq 'add p=APP c=PR1' }).Count -eq 1) 'a PR not on the board is added'
    Check ((Wrote 'APP' 'NEW-PR1' 'Status' 'In progress') -and (Wrote 'APP' 'NEW-PR1' 'Seat' 'dev2')) 'a draft fleet PR -> In progress, Seat from its Owner: line'
    Check (-not ($w -match 'i=APP-ITEM2 ')) 'an item already right is not written'
    Check ((Wrote 'APP' 'APP-ITEM3' 'Status' 'QA') -and (Wrote 'APP' 'APP-ITEM3' 'Seat' 'dev1')) 'needs-qa without a QA label -> QA'
    Check ($out -match '#4 -> Status QA on the app board') 'needs-qa with a qa-verified label but no passing status on the head -> QA'
    Check ($out -match '#40 -> Status In review on the app board') 'needs-qa with mailbot-qa/passed SUCCESS on the head -> In review'
    Check ($out -match '#41 -> Status QA on the app board') 'qa-verified and qa-light labels with an empty status -> QA'
    Check ($out -match '#42 -> Status In review on the app board') 'several mailbot-qa/passed contexts, one SUCCESS -> In review'
    Check ($out -match '#43 -> Status QA on the app board') 'mailbot-qa/passed FAILURE alone -> QA'
    Check ($out -match '#44 -> Status QA on the app board') 'mailbot-qa/passed PENDING alone -> QA'
    Check ($out -match '#45 -> Status QA on the app board') 'a similarly named context (mailbot-qa/passed-old, mailbot-qa) does not count -> QA'
    Check ($out -match '#46 -> Status In review on the app board') 'ready without needs-qa -> In review'
    Check (-not ($out -match '#5 ')) "a PR without the fleet label isn't touched"
    Check ($out -match '#6 -> Seat human on the app board') "a person's PR -> Seat human, whatever its Owner: line"
    Check ($out -match "#7 -> Status In review on the app board \(PR: In review; seat: Owner: mailbot.nobody isn't a Seat option: ignored\)") 'an unknown seat is ignored and logged'
    Check ($out -match '#8 -> Status In review on the app board \(PR: In review; seat: body last edited by an-outsider') 'a body edited by someone else: Owner line ignored'
    Check ((Wrote 'APP' 'APP-ITEM9' 'Status' 'In review') -and -not ($w -match 'i=APP-ITEM9 f=APP-F-Seat')) 'a wrong Status set by hand on a PR is repaired'
    Check ($out -match '#101 -> Status In progress on the app board \(issue: follows #1\)' -and $out -match '#101 -> Seat dev2') 'an issue follows the fleet PR that closes it'
    Check ($out -match '#102 -> Status Ready on the app board \(issue: agent-ready\)') 'an agent-ready issue -> Ready'
    Check (-not ($out -match '#103 ')) 'a Status set by hand on an issue is left alone'
    Check ($out -match '#104 -> Status Backlog') 'an issue with no Status -> Backlog'
    # Two boards (#1015).
    Check (@($w | Where-Object { $_ -eq 'add p=FLEET c=PR20' }).Count -eq 1 -and -not ($w -match 'add p=APP c=PR20') -and (Wrote 'FLEET' 'NEW-PR20' 'Seat' 'docs')) 'a pipeline-only PR goes on the fleet board, with its Seat'
    Check (@($w | Where-Object { $_ -eq 'add p=FLEET c=I105' }).Count -eq 1 -and @($w | Where-Object { $_ -eq 'delete p=APP i=APP-ITEM105' }).Count -eq 1) 'an area:ci issue on the app board is moved to the fleet board'
    Check ((Wrote 'FLEET' 'NEW-I105' 'Status' 'In progress') -and (Wrote 'FLEET' 'NEW-I105' 'Seat' 'docs')) 'a moved item keeps its Status (set by hand) and Seat'
    Check ((Wrote 'APP' 'APP-ITEM30' 'Status' 'Done')) 'a merged PR -> Done'
    Check ((Wrote 'APP' 'APP-ITEM31' 'Status' 'Done')) 'a closed issue -> Done'
    Check (@($w | Where-Object { $_ -eq 'add p=FLEET c=I32' }).Count -eq 1 -and @($w | Where-Object { $_ -eq 'delete p=APP i=APP-ITEM32' }).Count -eq 1 -and (Wrote 'FLEET' 'NEW-I32' 'Status' 'Done')) 'a closed area:ci item on the app board is moved and set Done'
    Check ((Wrote 'APP' 'APP-ITEM106' 'Status' 'Ready')) 'an open agent-ready item marked Done goes back to Ready'
    # #108 follows the open PR that closes it (#21), on the app board: no move, no delete.
    Check (-not ($w -contains 'add p=FLEET c=I108') -and -not ($w -contains 'delete p=APP i=APP-ITEM108') -and (Wrote 'APP' 'APP-ITEM108' 'Status' 'In review')) 'an area:ci issue on the alpha checklist stays on the app board'
    Check (($w -contains 'add p=APP c=PR21') -and -not ($w -contains 'add p=FLEET c=PR21')) 'a pipeline PR that closes an alpha item goes on the app board'
    Check (($w -contains 'add p=FLEET c=PR27') -and -not ($w -contains 'add p=APP c=PR27')) 'a PR with 99 pipeline-only files goes by its files: the fleet board (#2436)'
    Check (($w -contains 'add p=APP c=PR28') -and -not ($w -contains 'add p=FLEET c=PR28')) 'a PR with exactly 100 files may be cut short, so it goes by its labels: the app board (#2436)'
    # A move a capped run left half done: the values come from the old board, and the delete is last.
    Check ((Wrote 'FLEET' 'FLEET-ITEM109' 'Status' 'In progress') -and (Wrote 'FLEET' 'FLEET-ITEM109' 'Seat' 'dev3')) 'a half-finished move keeps the old board''s Status and Seat'
    $i109Writes = @($w | Where-Object { $_ -match 'ITEM109' })
    Check ($i109Writes.Count -eq 3 -and $i109Writes[-1] -eq 'delete p=APP i=APP-ITEM109') "the old board's item is deleted last (got $($i109Writes -join ' | '))"
    Check (-not ($w -match 'OTHER102') -and -not ($out -match '#102 -> .*Done')) "another repository's item with the same number is left alone"
    Check ((Wrote 'APP' 'APP-ITEM107' 'Status' 'Backlog') -and $out -match '#107 -> Status Backlog on the app board \(open but marked Done\)') 'an open item marked Done goes back to Backlog'

    # The second run, on what the first wrote, has nothing left to do for the moved items.
    Write-Items 'APP' @($appItems | Where-Object { $_.content.number -notin 105, 32, 109 })
    Write-Items 'FLEET' @((Item 'FLEET' $i105 'In progress' 'docs'), (Item 'FLEET' $i32 'Done' ''), (Item 'FLEET' $i109 'In progress' 'dev3'))
    $out = Invoke-Sync
    Check (-not ($out -match '#105 ') -and -not ($out -match '#32 ')) "items already on the right board with the right fields aren't touched again:`n$out"

    # Without a fleet board, everything stays on the app board.
    Write-Data $false
    Write-Items 'APP' $appItems
    $out = Invoke-Sync
    Check (-not ($w -match 'FLEET') -and -not ($w -match '^delete') -and $out -match "no 'Mailcrane fleet' project yet") 'no fleet board: nothing moved, nothing deleted'
    Check ((Wrote 'APP' 'APP-ITEM32' 'Status' 'Done')) 'no fleet board: closed items still get Done'
    Write-Data $true
    Write-Items 'FLEET' $fleetStart

    # #1038 review: a run for one item (BOARD_SYNC_ITEM, now by hand only: #1203) handles only it and the issues its PR closes.
    $env:BOARD_SYNC_ITEM = '1'
    $out = Invoke-Sync
    Remove-Item Env:BOARD_SYNC_ITEM
    $nums = @($w | ForEach-Object { if ($_ -match 'c=(?:PR|I)(\d+)') { $Matches[1] } elseif ($_ -match 'ITEM(\d+)') { $Matches[1] } } | Sort-Object -Unique)
    Check ((($nums | Where-Object { $_ -notin '1', '101' }).Count -eq 0) -and $nums -contains '1' -and $out -match 'a run for #1: only #1, #101') "a run for one item writes only its PR and the issue it closes (got $($nums -join ','))"

    # #1203 review: an event run (BOARD_SYNC_FIRST) plans the whole board but writes its own PR and the issue
    # it closes first, so a small -MaxWrites isn't spent elsewhere. k = the writes those two need.
    $k = $w.Count
    $out = Invoke-Sync @('-MaxWrites', "$k")
    $plain = @($w | ForEach-Object { if ($_ -match 'c=(?:PR|I)(\d+)') { $Matches[1] } elseif ($_ -match 'ITEM(\d+)') { $Matches[1] } })
    Check ((($plain | Where-Object { $_ -notin '1', '101' }).Count -gt 0)) "the fixture puts other writes before #1's in plan order (got $($plain -join ','))"
    $env:BOARD_SYNC_FIRST = '1'
    $out = Invoke-Sync @('-MaxWrites', "$k")
    Remove-Item Env:BOARD_SYNC_FIRST
    $nums = @($w | ForEach-Object { if ($_ -match 'c=(?:PR|I)(\d+)') { $Matches[1] } elseif ($_ -match 'ITEM(\d+)') { $Matches[1] } } | Sort-Object -Unique)
    Check ($w.Count -eq $k -and (($nums | Where-Object { $_ -notin '1', '101' }).Count -eq 0) -and $nums -contains '1' -and $nums -contains '101' -and $out -match '#1, #101 first') "with $k writes, an event run for #1 writes #1 and #101 first (got $($nums -join ',')):`n$out"

    # A field the new board has no option for: the old board's item isn't deleted, so nothing is lost.
    $noDocs = (Board 'FLEET' 2 'Mailcrane fleet')
    $noDocs.fields.nodes[1].options = @($noDocs.fields.nodes[1].options | Where-Object { $_.name -ne 'docs' })
    @{ data = @{ repository = $repo; organization = @{ appBoard = (Board 'APP' 1 'Mailcrane'); fleetBoards = @{ nodes = @($noDocs) } } } } |
        ConvertTo-Json -Depth 20 | Set-Content -Encoding utf8 (Join-Path $dir 'data.json')
    $out = Invoke-Sync
    Check (($w -contains 'add p=FLEET c=I105') -and -not ($w -contains 'delete p=APP i=APP-ITEM105') -and $out -match '#105 stays on the app board too') "a move whose Seat can't be set keeps the old item (writes for 105: $(@($w | Where-Object { $_ -match '105' }) -join ' | '))"
    Write-Data $true

    # Without Projects write (#753), the first refused write warns once and the run passes.
    $env:FAKE_FAIL_WRITES = '1'
    $out = Invoke-Sync
    Remove-Item Env:\FAKE_FAIL_WRITES
    Check ($code -eq 0 -and @($out -split "`n" | Where-Object { $_ -match '^::warning::' }).Count -eq 1 -and $out -match 'see #753') "a refused write warns once and exits 0 (exit $code)"

    # Rule 128: at most -MaxWrites writes a run; the rest waits for the next run.
    $out = Invoke-Sync @('-MaxWrites', '3')
    Check (@($w).Count -eq 3 -and $out -match '3 writes this run \(rule 128\)' -and $out -match '3 written, up to \d+ left for the next run') "at most -MaxWrites writes a run, and the last line says how many are left (got $(@($w).Count))"

    # #1064, gap C: without -Unstick a stuck item is only reported; with it, the Status is written.
    $out = Invoke-Sync
    Check ($out -match '#120 -> Status Ready on the app board \(issue: stuck in In progress with no open PR, agent-ready\)' -and $out -match '#120 not written: un-sticking is opt-in' -and $out -match '#121 -> Status Backlog') "a stuck item is reported without -Unstick:`n$out"
    Check (-not ($w -match 'APP-ITEM120 ') -and -not ($w -match 'APP-ITEM121 ')) 'without -Unstick, nothing stuck is written'
    Check (-not ($out -match '#122 ') -and -not ($out -match '#124 ') -and -not ($out -match '#125 ') -and -not ($out -match '#126 ') -and -not ($out -match '#103 ')) 'under 48 h, or with no timestamp, a hand-set Status stays'
    Check ($w -match 'i=APP-ITEM123 ' -and $out -match '#123 -> Status In progress' -and -not ($out -match '#123 not written')) 'an item an open PR closes follows that PR, not the 48 h rule'
    $out = Invoke-Sync @('-Unstick')
    Check ((Wrote 'APP' 'APP-ITEM120' 'Status' 'Ready') -and (Wrote 'APP' 'APP-ITEM121' 'Status' 'Backlog')) 'with -Unstick, a Status stuck over 48 h goes back to Ready or Backlog'
    Check (-not ($w -match 'APP-ITEM122 ') -and -not ($w -match 'APP-ITEM124 ') -and -not ($w -match 'APP-ITEM12[56] ') -and -not ($w -match 'APP-ITEM120 f=APP-F-Seat')) 'with -Unstick, a recent Status and the Seat are left alone'

    $out = Invoke-Sync @('-DryRun','-Unstick')
    Check (-not (Test-Path $writes) -and $out -match '#120 -> Status Ready') 'a dry run with -Unstick writes nothing'
    # #1064, gap B: Done items closed over 14 days ago are archived, behind -Archive.
    $out = Invoke-Sync
    Check ($out -match '#130 -> archive from the app board \(Done, closed' -and $out -match '#130 not written: archiving is opt-in') "an old Done item is reported without -Archive:`n$out"
    Check (-not ($w -match 'archive')) 'without -Archive nothing is archived'
    Check (-not ($out -match '#131 ') -and -not ($out -match '#133 -> archive') -and -not ($out -match '#132 -> archive') -and -not ($out -match '#103 -> archive')) 'a recent, undated, not-yet-Done or open item is not archived'
    $out = Invoke-Sync @('-Archive')
    Check (@($w | Where-Object { $_ -eq 'archive p=APP i=APP-ITEM130' }).Count -eq 1 -and @($w | Where-Object { $_ -match '^archive' }).Count -eq 1) 'with -Archive, only the Done item closed over 14 days ago is archived'
    # Nothing to archive: no empty entry joins the plan (a wrapped empty array once printed a blank '#  ->' line).
    Write-Items 'APP' @($appItems | Where-Object { $_.content.number -ne 130 })
    $out = Invoke-Sync @('-Archive')
    Check (-not ($out -match '#\s+->') -and -not ($w -match '^archive')) "with nothing to archive the plan has no blank entry:`n$out"
    Write-Items 'APP' $appItems

    # Review of #2123: an item already archived is skipped (the list still returns it), and an open one comes back.
    $a134 = Item 'APP' (Closed 134 20) 'Done' ''; $a134.isArchived = $true
    Write-Items 'APP' (@($appItems) + @($a134))
    $out = Invoke-Sync @('-Archive')
    Check (-not ($out -match '#134 ') -and @($w | Where-Object { $_ -eq 'archive p=APP i=APP-ITEM134' }).Count -eq 0 -and @($w | Where-Object { $_ -eq 'archive p=APP i=APP-ITEM130' }).Count -eq 1) "an already archived item is not archived again:`n$out"
    $r140 = Item 'APP' (Issue 140 @('agent-ready')) 'Done' ''; $r140.isArchived = $true
    Write-Items 'APP' (@($appItems) + @($r140))
    $out = Invoke-Sync @('-Archive')
    $iu = [array]::IndexOf(@($w), 'unarchive p=APP i=APP-ITEM140'); $is = [array]::IndexOf(@($w), @($w | Where-Object { $_ -match 'i=APP-ITEM140 ' -and $_ -match '^set' })[0])
    Check ($iu -ge 0 -and $is -gt $iu -and $out -match '#140 -> unarchive on the app board') "a reopened archived item is unarchived, before its Status is set:`n$out`n$($w -join "`n")"
    Write-Items 'APP' $appItems

    $out = Invoke-Sync @('-DryRun', '-Archive')
    Check (-not (Test-Path $writes) -and $out -match '#130 -> archive') 'a dry run with -Archive writes nothing'
    # #1064, gap D: Phase, behind -Fields.
    $out = Invoke-Sync
    Check ($out -match '#140 -> Phase M4 on the app board' -and $out -match '#140 not written: Phase is opt-in') "Phase is reported without -Fields:`n$out"
    Check (-not ($w -match 'F-Phase') -and -not ($w -match 'F-Priority') -and -not ($w -match '^clear')) 'without -Fields nothing is written for Phase'
    $out = Invoke-Sync @('-Fields')
    Check (($w -contains 'set p=APP i=APP-ITEM140 f=APP-F-Phase o=APP-O-M4') -and ($w -contains 'set p=APP i=APP-ITEM141 f=APP-F-Phase o=APP-O-post-1.0')) 'with -Fields, the milestone and the post-1.0 label set Phase'
    Check (-not ($w -match 'F-Priority') -and -not ($w -match 'ITEM14[45] ') -and -not ($out -match 'Priority')) 'Priority is never set or cleared, with or without a P label'
    Check (-not ($w -match '^clear') -and -not ($w -match 'ITEM143 ')) 'with -Fields, a hand-set Phase with no milestone or label is kept, not cleared'
    Check (-not ($w -match 'ITEM142 f=APP-F-Phase') -and -not ($w -match 'ITEM146 f=APP-F-')) 'an item already right, or with a milestone that maps to no Phase (its hand-set Phase stays), is not written'
    $out = Invoke-Sync @('-DryRun', '-Fields')
    Check (-not (Test-Path $writes) -and $out -match '#140 -> Phase M4') 'a dry run with -Fields writes nothing'

    $out = Invoke-Sync @('-DryRun')
    Check (-not (Test-Path $writes) -and $out -match '#3 -> Status QA' -and $out -match 'planned \(dry run: none written\)') "a dry run says what it would do and writes nothing:`n$out"
    Check ($out -match 'held back \(opt-in: -Archive, -Fields, -Unstick\)') "the dry-run line names every opt-in that held something back:`n$out"
} finally {
    Remove-Item Env:\BOARD_SYNC_GH, Env:\FAKE_DIR -ErrorAction SilentlyContinue
    Remove-Item -Recurse -Force -LiteralPath $dir -ErrorAction SilentlyContinue
}
if ($failed -gt 0) { exit 1 }
Write-Host 'ok'
exit 0
