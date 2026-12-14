# Fleet test times

One `<test file name>.json` per fleet test, holding `{ "seconds": <n> }`: the measured seconds
`run-fleet-tests.ps1` uses to split the tests between the CI shards (#2127).

- A PR that makes a test slower updates that test's file in the same PR, from the `-- <test> <n> s` line of a
  CI run's log (`gh run view <id> --job <job> --log`); use the larger value seen across recent runs.
- A PR that adds a test adds its file. Without one it is planned at the median, with a warning.
- CI warns when a test took far longer than recorded, and flags a shard that ran too long in the job summary,
  before the deadline cuts the run off (#2212); the thresholds are in run-fleet-tests.ps1's help.
- `scripts/fleet/prepush.ps1` plans the shards from these files and fails when one is planned over 420 s (70% of the 600 s a shard may take, #2305: the headroom for a slow runner).
