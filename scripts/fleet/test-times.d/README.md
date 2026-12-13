# Fleet test times

One `<test file name>.json` per fleet test, holding `{ "seconds": <n> }`: the measured seconds
`run-fleet-tests.ps1` uses to split the tests between the CI shards (#2127).

- A PR that makes a test slower updates that test's file in the same PR, from the `-- <test> <n> s` line of a
  CI run's log (`gh run view <id> --job <job> --log`); use the larger value seen across recent runs.
- A PR that adds a test adds its file. Without one it is planned at the median, with a warning.
- CI warns when a test took more than 2x its recorded time and more than 20 s over it (naming the test, both
  numbers and this folder's file), and flags the shard as an error in the job summary when its tests took
  over 600 s in all, before the 780 s deadline cuts the run off (#2212). Neither changes the exit code.
- `scripts/fleet/prepush.ps1` plans the shards from these files and fails when one is planned over 600 s.
