# Fleet test times

One `<test file name>.json` per fleet test, holding `{ "seconds": <n> }`: the measured seconds
`run-fleet-tests.ps1` uses to split the tests between the CI shards (#2127).

- A value must come from a run, never a guess (#2346). Run `scripts/fleet/run-fleet-tests.ps1 -Record` (it
  writes each passing test's measured seconds, rounded up, and leaves a failed test's file alone), or copy the
  `-- <test> <n> s` line of a CI run's log (`gh run view <id> --job <job> --log`). A local run is measured on one
  machine, possibly a loaded one: where CI's recent values are larger, use the larger.
- A PR that makes a test slower updates that test's file in the same PR, the same way.
- A PR that adds a test adds its file. Without one it is planned at the median, with a warning.
- CI warns when a test took far longer than recorded, or when its record is far above what it took (#2346), and flags a shard that ran too long in the job summary,
  before the deadline cuts the run off (#2212); the thresholds are in run-fleet-tests.ps1's help.
- `scripts/fleet/prepush.ps1` plans the shards from these files and fails when one is planned over 420 s (70% of the 600 s a shard may take, #2305: the headroom for a slow runner).
