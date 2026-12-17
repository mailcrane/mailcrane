# Dot-sourced by the fleet tests that run git, and by run-fleet-tests.ps1 (#2392).
#
# A pre-push hook (and any shell that inherited a hook's environment) exports GIT_DIR, GIT_INDEX_FILE and friends.
# They win over `git -C <dir>` and the current folder, so a test's `git init`, `add`, `commit` and `config` in its
# temp folder would hit the pushing worktree's repository instead (that is how `core.bare = true` reached the shared
# .git/config on 17 Dec). Clear-GitEnv removes them; the test then starts from a clean git environment.
#
# Which names: whatever `git rev-parse --local-env-vars` prints (asked of git, not a hand-kept list; the fallback
# below only applies when git can't be run), plus the GIT_CONFIG_COUNT/KEY_n/VALUE_n/PARAMETERS names (GIT_CONFIG_GLOBAL, _SYSTEM and _NOSYSTEM stay: they isolate git from the user's config, which a caller may want). GIT_AUTHOR_DATE, GIT_COMMITTER_DATE and
# GIT_CEILING_DIRECTORIES are not local-env variables and stay: tests set them on purpose. Names match without
# regard to case, as Windows environment names do.

# Returns a hashtable of the names it removed and their values, to hand to Restore-GitEnv.
function Clear-GitEnv {
    $names = @()
    try {
        $names = @(& git rev-parse --local-env-vars 2>$null | Where-Object { $_ -match '^GIT_[A-Za-z0-9_]+$' })
    } catch { }
    # Always joined with the known list: a git that prints less must not leave GIT_COMMON_DIR or GIT_PREFIX set.
    $names += @('GIT_ALTERNATE_OBJECT_DIRECTORIES', 'GIT_CONFIG', 'GIT_CONFIG_PARAMETERS', 'GIT_CONFIG_COUNT', 'GIT_OBJECT_DIRECTORY',
            'GIT_DIR', 'GIT_WORK_TREE', 'GIT_IMPLICIT_WORK_TREE', 'GIT_GRAFT_FILE', 'GIT_INDEX_FILE', 'GIT_NO_REPLACE_OBJECTS',
            'GIT_REPLACE_REF_BASE', 'GIT_PREFIX', 'GIT_SHALLOW_FILE', 'GIT_COMMON_DIR')
    $removed = @{}
    foreach ($key in @([Environment]::GetEnvironmentVariables().Keys)) {
        $k = [string]$key
        $hit = ($names | Where-Object { $_ -ieq $k }) -or ($k -imatch '^GIT_CONFIG_(COUNT|KEY_\d+|VALUE_\d+|PARAMETERS)$')
        if (-not $hit) { continue }
        $removed[$k] = [Environment]::GetEnvironmentVariable($k)
        [Environment]::SetEnvironmentVariable($k, $null)
    }
    return $removed
}

# Puts back what Clear-GitEnv returned.
function Restore-GitEnv([hashtable] $Saved) {
    foreach ($k in $Saved.Keys) { [Environment]::SetEnvironmentVariable($k, $Saved[$k]) }
}
