# Docker warm provisioning

Both options default to `0` and accept only `0` or `1`. They apply to
`serve` warm stock, not cold overflow or mission concurrency. Example:

```sh
FP_WARM=12 FP_WARM_GATE=3 FP_WARM_CONCURRENCY=4 FP_START_CONCURRENCY=2 \
FP_PIPELINE=1 FP_ADAPTIVE_CREATE=1 target/debug/flashpoint serve runner.db
```

Set the usual token, socket and immutable local image ID first (see POOL.md).

* Without `FP_PIPELINE`, `FP_WARM_CONCURRENCY` (default 4, range 1–64)
  caps all pending preparations together. With it, this caps creates plus
  created IDs awaiting start. Each create reserves space before admission.
  `FP_START_CONCURRENCY` (1–64, defaults to the create cap) independently
  bounds starts. Thus pending preparations cannot exceed the sum, even if
  every start blocks. All stages count against the stock target. Only
  acknowledged starts are ready; `FP_WARM_GATE` still gates listening.
* `FP_ADAPTIVE_CREATE` works independently. Start with one concurrent create;
  after a window of successful creates below two seconds, add one up to the
  configured create cap. Halve (floor, minimum one) on a failed or slow create.
  The window carries from startup into refill. Pressure overrides both knobs:
  slow creation or total preparation (including queue time) or failure limits
  new work to one at a time for five seconds; failures pause refill admission
  for one second. Existing requests are not cancelled.
* Gate failure or graceful pool shutdown stops new admissions, awaits outstanding
  Docker requests and removes known IDs, including unstarted stock. Failed
  starts are removed before reporting failure. Removal errors are logged;
  lost create responses and crashes still require scoped recovery. Checked-out
  containers are never returned. Image checks, runtime restrictions, sandbox
  settings and mission retirement are unchanged.

From `engine/`:

```sh
cargo test --locked --bin flashpoint docker::pool
cargo build --locked --bin flashpoint
python3 tests/pipeline.py       # Unix socket double, blocked starts and drains
python3 tests/pipeline_live.py  # local desktop-linux, existing alpine:3.22 by ID
```

The live test uses a private ledger and UUID scope, five warm slots and three
synthetic single-use checkouts. It checks readiness, replacement and an empty
scope after shutdown. It is not a throughput benchmark.
