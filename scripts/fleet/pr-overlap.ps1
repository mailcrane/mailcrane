<#
.SYNOPSIS
Which two cleared fleet PRs change the same Rust or Kotlin source file (#2686). Dot-sourced by auto-queue.ps1 and
pr-sweep.ps1, so the two never disagree.

.DESCRIPTION
Two PRs that change one source file can't both merge cleanly: the one that merges second needs a merge of main, a
re-review and, for android/, a QA re-run (22 Dec: #2669, then #2677 and #2671). #2361 holds a PR while another is
already in the merge queue; this holds it while an older one is only *cleared* and not queued yet.

Get-SourceOverlaps takes PR records {Number; Base; Paths; ClearedAt} (the cleared candidates: the caller decides who
is one) and returns one row {Newer; Older; File} per PR that has to wait: the newer one, with the LOWEST-numbered older
PR on the same base that shares a source file with it, so three PRs on one file give two rows that both name the oldest
(never a chain).

- A source file is a path ending `.rs` or `.kt`, compared case-sensitively (git does), with `\` read as `/`. Cargo.lock,
  Cargo.toml, `.kts`, docs, changelog fragments, XML and fixtures never count.
- Different bases never overlap (main against website).
- A record with no Paths (or $null: the full list couldn't be read) is no evidence and makes no row, as the older or the
  newer one. The same number twice counts once (the first).
- An older PR cleared more than $OverlapHoldHours hours before `-Now` holds nobody: a PR stuck for days must not block the
  line for ever. A record with no ClearedAt (time unknown) still holds.
- A record may carry DependsOn (PR numbers its body says it depends on). An older PR that depends on the newer one holds
  nobody: merge.ps1 refuses it until the newer merges, so holding the newer for it would deadlock both until the cap.
- A renamed file's old path isn't in the list, so a rename against an edit isn't seen (the same limit as #2361).
#>
# How long a cleared, still unqueued PR holds the newer ones that change one of its files (#2686).
$OverlapHoldHours = 24

function Test-SourcePath([string] $Path) { $Path -cmatch '\.(rs|kt)$' }

function Get-SourceOverlaps($Prs, [datetime] $Now = [datetime]::UtcNow) {
    $seen = New-Object 'System.Collections.Generic.HashSet[int]'
    $recs = New-Object System.Collections.Generic.List[object]
    foreach ($p in @($Prs)) {
        if ($null -eq $p -or $null -eq $p.PSObject.Properties['Paths'] -or $null -eq $p.Paths) { continue }
        if (-not $seen.Add([int]$p.Number)) { continue }
        $set = New-Object 'System.Collections.Generic.HashSet[string]' ([StringComparer]::Ordinal)
        foreach ($x in @($p.Paths)) {
            $path = "$x" -replace '\\', '/'
            if ($path -and (Test-SourcePath $path)) { [void]$set.Add($path) }
        }
        $at = $null
        if ($null -ne $p.PSObject.Properties['ClearedAt'] -and $p.ClearedAt -is [datetime]) { $at = $p.ClearedAt.ToUniversalTime() }
        $recs.Add([pscustomobject]@{ Number = [int]$p.Number; Base = "$($p.Base)"; Set = $set; At = $at; Dep = @(if ($null -ne $p.PSObject.Properties['DependsOn']) { @($p.DependsOn) | ForEach-Object { [int]$_ } }) })
    }
    $rows = @()
    foreach ($newer in ($recs | Sort-Object Number)) {
        foreach ($older in ($recs | Sort-Object Number)) {
            if ($older.Number -ge $newer.Number) { break }
            if ($older.Base -cne $newer.Base) { continue }
            if ($older.Dep -contains $newer.Number) { continue }
            if ($older.At -and ($Now.ToUniversalTime() - $older.At).TotalHours -gt $OverlapHoldHours) { continue }
            $hit = @($newer.Set | Where-Object { $older.Set.Contains($_) } | Sort-Object { $_ } -CaseSensitive) | Select-Object -First 1
            if ($hit) {
                $rows += [pscustomobject]@{ Newer = $newer.Number; Older = $older.Number; File = $hit }
                break
            }
        }
    }
    return $rows
}
