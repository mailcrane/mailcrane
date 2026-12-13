# PR flows

A pull request that changes the app can add its QA-recipe case here as a
Maestro flow, so CI runs it instead of QA repeating it by hand (#736).

- **File name:** `<pr-number>-<slug>.yaml`, for example `123-snooze-picker.yaml`.
  Letters, digits, `.`, `_` and `-` only, not starting with `-` or `.`;
  `scripts/maestro_flows.py` skips any other name with a warning.
- **Data:** synthetic only. Start with `common/start-with-test-mail.yaml`
  (the debug app's "Load test mail"); never a server or a real account.
- **Which case:** the case of the PR's QA recipe that is `adb-testable: yes`.
  Name the flow file in that row.
- **In CI:** the Maestro workflow runs the top-level smoke flows plus the
  `pr/*.yaml` files the PR adds or changes. A failing step fails the job; the
  screenshots are in the `maestro-results` artifact. A PR that changes no flow
  does not start the workflow.
- **After merge:** the flow stays here as a regression flow. Pushes to main
  and the nightly run every file in `pr/`.

`common/` holds subflows only; they are not run on their own.
