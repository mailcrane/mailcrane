#!/usr/bin/env python3
"""Which of main's Actions cache entries cache-warm.yml's prune job deletes (#2895, #1540).

Input: the JSON of `gh api --paginate --slurp "repos/<repo>/actions/caches?ref=refs/heads/main"` (a list of pages,
each with `actions_caches`). Output: one `id<TAB>size in MB<TAB>key` line per entry to delete, oldest first. The
cache list is data from GitHub, never used for anything but matching keys.

What goes (the newest is always kept, by when the entry was created):
- Gradle User Home pointers (`gradle-home-v2|`), per job: all but the newest; the codeql, flows and flows-mail jobs
  no longer save one (#2784), so all of theirs go.
- Rust entries (`v0-rust-`), per job, runner and toolchain: all but the newest.
- `gradle-build-cache-v2-` (about 4 GB in all) and `gradle-dependencies-v2-` (about 600 MB each): every job saves
  its own entry, and the key is a content hash that names neither the job nor an order of use, so neither the
  newest-created nor a count says which a job restores (#2895). What a job restores is what it read last, so an
  entry stays when any of these holds, and only the rest go:
  - it was last read at or after one hour (`HOME_MARGIN`) before the creation of the oldest home that stays (the
    homes point at these entries, and a run saves its home after its entries and reads what it restores at its
    start, so the job whose home stays has read or saved its entries within that margin of the home);
  - it is the newest of its kind by creation;
  - it was created or read within the last hour (`GRACE`): a running job may be reading it now.
  The keys of main's newest successful run are not looked up (that needs the run's logs); last-read time stands in.
- Budget (#3198): GitHub evicts the least recently used entries once the repo passes 10 GB, and each build-cache
  entry is about 3 GB, so three of them pushed the small, useful ones (dependencies, home pointers) out. After the
  rules above, while the entries that stay add up to more than `BUDGET` (8 GiB; GitHub also counts other branches'
  caches), more `gradle-build-cache-v2-` entries go, oldest first, except the newest one and any created or read within
  `GRACE`. Nothing else is chosen by the budget: if that is not enough the rest stays, with a warning on stderr.
The other setup-gradle entries (transforms, kotlin-dsl) are left to GitHub's least-recently-used eviction.
"""
import json
import re
from datetime import datetime, timedelta, timezone
import sys

FROZEN_HOME_JOBS = re.compile(r'[|](codeql|flows|flows-mail)\[')
HOME_INSTANCE = re.compile(r'\[[^\]]*\]-[0-9a-f]{40}$')
RUST_HASH = re.compile(r'-[0-9a-f]{8}$')
GRACE = timedelta(hours=1)
# setup-gradle saves a job's home last, in its post step: the entries the run saved come seconds before it and the ones
# it restored were read when it started, up to the jobs' 30 minute timeout earlier. The cutoff sits this far before the home.
HOME_MARGIN = timedelta(hours=1)
# What main's entries may add up to; GitHub's limit is 10 GB and counts the other branches' caches too (#3198).
BUDGET = 8 * 1024 ** 3


def when(stamp):
    """A creation time as a datetime, so `Z`, an offset and fractions of a second compare right."""
    return datetime.fromisoformat(stamp.replace('Z', '+00:00'))


def superseded(entries, group_of, keep=1):
    groups = {}
    for e in entries:
        groups.setdefault(group_of(e['key']), []).append(e)
    out = []
    for members in groups.values():
        members = sorted(members, key=lambda e: (when(e['created_at']), e['id']))
        out.extend(members[:-keep] if keep else members)
    return out


def read_at(e):
    """When an entry was last read, or created when GitHub gives no read time."""
    return when(e.get('last_accessed_at') or e['created_at'])


def unused(entries, anchor, now):
    """The entries no job is likely to restore: read before `anchor`, not the newest, not touched within GRACE."""
    if not entries:
        return []
    newest = max(entries, key=lambda e: (when(e['created_at']), e['id']))
    out = []
    for e in sorted(entries, key=lambda e: (when(e['created_at']), e['id'])):
        if e is newest or now - max(when(e['created_at']), read_at(e)) < GRACE:
            continue
        if anchor is not None and read_at(e) >= anchor:
            continue
        out.append(e)
    return out


def size_of(e):
    return e.get('size_in_bytes') or 0


def over_budget(allc, out, now):
    """More build-cache entries to delete while what stays is over BUDGET (#3198): oldest first, never the newest."""
    gone = {e['id'] for e in out}
    total = sum(size_of(e) for e in allc if e['id'] not in gone)
    caches = sorted((c for c in allc if c['key'].startswith('gradle-build-cache-v2-')),
                    key=lambda e: (when(e['created_at']), e['id']))
    extra = []
    for e in caches[:-1]:
        if total <= BUDGET:
            break
        if e['id'] in gone or now - max(when(e['created_at']), read_at(e)) < GRACE:
            continue
        extra.append(e)
        total -= size_of(e)
    if total > BUDGET:
        print('warning: main\'s caches still add up to %d MB after the budget step' % (total // 1048576), file=sys.stderr)
    return extra


def select(pages, now=None):
    now = now or datetime.now(timezone.utc)
    allc = [c for page in pages for c in page.get('actions_caches', [])]
    homes = [c for c in allc if c['key'].startswith('gradle-home-v2|')]
    frozen = [c for c in homes if FROZEN_HOME_JOBS.search(c['key'])]
    live = [c for c in homes if not FROZEN_HOME_JOBS.search(c['key'])]
    out = superseded(live, lambda k: HOME_INSTANCE.sub('', k)) + frozen
    gone = {e['id'] for e in out}
    kept_homes = [c for c in live if c['id'] not in gone]
    oldest_home = min((when(c['created_at']) for c in kept_homes), default=None)
    anchor = None if oldest_home is None else oldest_home - HOME_MARGIN
    out += superseded([c for c in allc if c['key'].startswith('v0-rust-')], lambda k: RUST_HASH.sub('', k))
    for prefix in ('gradle-build-cache-v2-', 'gradle-dependencies-v2-'):
        out += unused([c for c in allc if c['key'].startswith(prefix)], anchor, now)
    out += over_budget(allc, out, now)
    return sorted(out, key=lambda e: (when(e['created_at']), e['id']))


def main(argv):
    with open(argv[1], encoding='utf-8') as f:
        data = json.load(f)
    now = when(argv[2]) if len(argv) > 2 else None  # tests pin the clock
    if isinstance(data, dict):
        data = [data]
    for e in select(data, now):
        print('%s\t%d\t%s' % (e['id'], size_of(e) // 1048576, e['key'].replace('\t', ' ').replace('\n', ' ')))


if __name__ == '__main__':
    main(sys.argv)
