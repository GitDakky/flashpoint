# Single-use Docker pool

For `serve` only. Configure the local socket, immutable reviewed image ID, bearer token and private ledger directory as in README. The image must support `/bin/sleep infinity` (tested with local Alpine 3.22). No image pulls. Example:

```sh
umask 077
FP_WARM=2 FP_SLOTS=4 target/debug/flashpoint serve runner.db
```

`FP_WARM` alone still sets an **exact idle target** (default 0, disabled). By default the server prepares the entire minimum before listening. To serve the first jobs earlier, set `FP_WARM_GATE=1` alongside `FP_WARM=16` for example. The gate must be positive and no larger than the minimum for a nonempty pool. The initial gate is blocking; remaining stock fills in the background with normal pressure limits. The listener is not a full-pool readiness signal. Check `ready.docker` on `/v2/capacity` and request `warm_only` to prevent cold overflow. Stock is not reserved by a probe. Leave the gate unset for barrier-style bursts.

In a local Docker Desktop trial (cached Alpine 3.22, 16 containers, four creation slots, three runs per mode), median time from process launch to first verified echo fell from 1.165 s at 61d210a to 0.331 s with gate 1. Full stock took 1.359 s vs 1.054 s because the early run also served a job and replenished its slot. No claim of faster total provisioning. Run `python3 tests/cold_start.py /path/to/baseline` with the new release binary built locally.

For lab evidence, pipe a completed QGA reply through `python3 lab/result.py /private/new-result.json` with shell pipefail enabled. Require a successful producer exit before consuming the new path. Never pipe incomplete data through tee to a final report. Use a new path per run; on failure inspect guest state before any manual retry. For predictive refill, set a higher maximum:

```sh
FP_WARM_MIN=2 FP_WARM_MAX=4 FP_WARM_CONCURRENCY=2 FP_SLOTS=3 target/debug/flashpoint serve runner.db
```

- `FP_WARM_MIN` defaults to `FP_WARM`; `FP_WARM_MAX` defaults to the effective minimum. Require `0 ≤ min ≤ max ≤ 1000` and `FP_WARM` in the same range. With zero minimum and positive maximum the first request goes cold. The 1000 cap is for a separately sized dedicated VM, **not** a tested Desktop capacity. Budget for maximum idle plus `FP_SLOTS` active containers and any outstanding asynchronous cleanup.
- Each checkout request (hit or miss) in the last five seconds predicts one extra slot above the minimum, capped at the maximum. Quiet periods retire the excess. Ready plus in-flight warm starts never exceeds the maximum. Bursts beyond ready stock go cold immediately. There is no automatic mission retry.
- `FP_WARM_CONCURRENCY` (1–64, default 4) bounds parallel warm create/start operations and pool removal batches, including startup, recovery and shutdown. Set 1 for serial operation. Cold starts and mission retirement are separate. On a startup failure the pool waits for outstanding preparations and removes known successes before returning the error.
- Docker pressure is inferred from create-through-start latency and failures, not host RAM. A preparation taking at least two seconds or failing limits new starts to serial for five seconds. Refill errors also log and pause new starts for one second. In-flight operations finish normally.

Both paths use the same container security configuration and runtime. On a hit, Docker exec runs the supplied argv directly, unprivileged, as 65534:65534 in `/tmp`; sleep remains PID 1. The exec stream is bounded and its exit code checked. Each checkout is irreversible: force-remove by full ID on success, timeout or failure, never reset or return it to the pool. Warm slots have immutable `fp.pool.slot` labels rather than mission labels; the success receipt associates the attempt with `output.container`. `output.warm` distinguishes paths. This does not make runc a hostile-tenant boundary.

## Shutdown and crash recovery

- Use Ctrl-C and let waves drain. Shutdown closes admission to the idle queue, joins the refill worker and removes the idle stock. Check stderr for removal errors. A hard kill, daemon outage or failed startup can strand containers.
- Keep `runner.db.fp-pool` with the ledger. It holds a random scope UUID and is exclusively locked during use. `FP_POOL_STATE` overrides this path (required for `:memory:` with warming). Use a dedicated file in a private local directory. Never copy, replace or unlink it while active or share its UUID between runners. This assumes trusted operators and daemon access; labels are not authentication.
- After a crash, restart `serve` with the **same state file, socket and image ID**, optionally `FP_WARM=0` with both min/max overrides unset to clean without replenishing. Before accepting work, it removes only containers matching the locked scope, version, canonical slot UUID, exact `fp-<slot>` name and image ID. This covers idle, checked-out and cold overflow containers from warmed servers. It neither adopts nor replays jobs. Check interrupted receipts before deciding on a new attempt.
- Verify with `docker ps -a --no-trunc --filter "label=fp.pool.scope=$(cat runner.db.fp-pool)"` against that same daemon after stopping. If a late create, image change, renamed container or lost state prevents recovery, stop the owning runner and inspect candidates individually. Confirm ownership from records, labels, name and image before `docker rm -f FULL_CONTAINER_ID`; repeat the listing. Never prune or bulk-delete by prefix or `fp.attempt`. Ordinary cold-only invocations are outside this scope.

## Local verification

`cargo build --bin flashpoint && python3 tests/warm.py` uses Docker Desktop's `desktop-linux` context and existing Alpine 3.22 ID. It exercises cold overflow, failed commands, deadline, bounded output, SIGKILL with active missions, a mismatched-name control and graceful teardown. Six serial echo samples per mode; warm stock is allowed to refill between samples. `start_us` measures dispatch to Docker's exec connection upgrade (warm) or container start acknowledgement (cold), **not** application readiness. The separate client round trip includes execution, removal and the ledger response. Neither is sustained throughput.

Run `python3 tests/refill.py` for configuration checks, predictive growth and shrinkage, scoped Docker event overlap and teardown. Run `cargo test --bin flashpoint docker_pressure` for the throttle and recovery policy.
