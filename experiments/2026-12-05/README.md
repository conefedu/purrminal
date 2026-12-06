# Private experimental backup · 2026-12-05

These files are saved for reproduction. They are not part of the running app,
are not shipped, and do not represent released performance improvements.

- `renderer-packed-slab.patch`: renderer text storage experiment. Applies to
  this branch's base. The isolated Linux/X11 correctness check matched all
  eight full-client frame captures. In two run orders the measured process
  CPU differences were -2.59% and +1.93%, both within the earlier 4.38%
  same-build variation. No detectable improvement, no integration. The
  experiment did not measure end-to-end frame latency.
- `verify-find-event-csv.py`: standalone verifier for a proposed telemetry
  format; its self-test checks synthetic traces. No probe is installed in the
  application and no native capture distribution is claimed.

Run `git apply --check experiments/2026-12-05/renderer-packed-slab.patch` to
check whether the experiment still applies to the checkout. Run
`python3 experiments/2026-12-05/verify-find-event-csv.py --self-test` to run
the verifier's positive and negative controls.
