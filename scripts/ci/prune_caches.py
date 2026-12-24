#!/usr/bin/env python3
"""Which of main's Actions cache entries cache-warm.yml's prune job deletes (#2895, #1540).

Input: the JSON of `gh api --paginate --slurp "repos/<repo>/actions/caches?ref=refs/heads/main"` (a list of pages,
each with `actions_caches`). Output: one `id<TAB>size in MB<TAB>key` line per entry to delete, oldest first. The
cache list is data from GitHub, never used for anything but matching keys.

What goes (the newest is always kept, by when the entry was created):
- Gradle User Home pointers (`gradle-home-v2|`), per job: all but the newest; the codeql, flows and flows-mail jobs
  no longer save one (#2784), so all of theirs go.
- Rust entries (`v0-rust-`), per job, runner and toolchain: all but the newest.
- `gradle-build-cache-v2-` (about 4 GB): all but the newest. Every push that changes its content saves a new key,
  so main briefly held two and the 10 GB limit evicted the dependencies entries instead (#2895).
- `gradle-dependencies-v2-` (about 600 MB each): all but the newest four: one per Android job that saves a home
  (android-apk, android-lint, android-test) and one spare for a dependency bump that a job has not seen yet. The
  key is a content hash and says nothing of the job, so the count is what bounds them.
The other setup-gradle entries (transforms, kotlin-dsl) are left to GitHub's least-recently-used eviction.
"""
import json
import re
from datetime import datetime
import sys

FROZEN_HOME_JOBS = re.compile(r'[|](codeql|flows|flows-mail)\[')
HOME_INSTANCE = re.compile(r'\[[^\]]*\]-[0-9a-f]{40}$')
RUST_HASH = re.compile(r'-[0-9a-f]{8}$')
KEEP_BUILD_CACHE = 1
KEEP_DEPENDENCIES = 4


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


def select(pages):
    allc = [c for page in pages for c in page.get('actions_caches', [])]
    homes = [c for c in allc if c['key'].startswith('gradle-home-v2|')]
    frozen = [c for c in homes if FROZEN_HOME_JOBS.search(c['key'])]
    live = [c for c in homes if not FROZEN_HOME_JOBS.search(c['key'])]
    out = superseded(live, lambda k: HOME_INSTANCE.sub('', k)) + frozen
    out += superseded([c for c in allc if c['key'].startswith('v0-rust-')], lambda k: RUST_HASH.sub('', k))
    out += superseded([c for c in allc if c['key'].startswith('gradle-build-cache-v2-')], lambda k: '', KEEP_BUILD_CACHE)
    out += superseded([c for c in allc if c['key'].startswith('gradle-dependencies-v2-')], lambda k: '', KEEP_DEPENDENCIES)
    return sorted(out, key=lambda e: (when(e['created_at']), e['id']))


def main(argv):
    with open(argv[1], encoding='utf-8') as f:
        data = json.load(f)
    if isinstance(data, dict):
        data = [data]
    for e in select(data):
        print('%s\t%d\t%s' % (e['id'], e['size_in_bytes'] // 1048576, e['key'].replace('\t', ' ').replace('\n', ' ')))


if __name__ == '__main__':
    main(sys.argv)
