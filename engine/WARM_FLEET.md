# Distributed Docker warm stock

`flashpoint warm @runners.json N` sets **N idle, single-use Docker containers across the named runners**. N is an absolute target, not a delta, slot count or throughput guarantee. Use a dedicated [pinned manifest](FLEET.md) with distinct runner IDs, URLs and token environment variables. Do not give a bearer token to anyone who should not change the pool.

## Runner configuration

On each Docker runner, explicitly set `FP_WARM_MAX` to a positive local ceiling (at most 1000). Keep the usual `FP_IMAGE` immutable ID, `FP_SOCKET`, `FP_RUNNER_ID`, `FP_TOKEN` and private ledger/state path. Example with these already configured:

```sh
FP_WARM_MIN=0 FP_WARM_MAX=4 FP_WARM_CONCURRENCY=2 flashpoint serve runner.db
```

Without an explicit positive `FP_WARM_MAX`, live resizing is disabled (`warm_limit: 0`), even with legacy `FP_WARM` stock. Size the ceiling for local RAM, PID and daemon headroom **in addition to** active jobs and retirement. The ceiling applies to idle stock plus pending starts, not total containers on the machine.

Until the first authenticated resize the existing startup minimum and five-second demand predictor apply. A successful `POST /v2/warm` with `{"target":2}` installs a fixed target (including zero, overriding the startup minimum and predictor) until the next resize or process restart. `{"ok":true}` means accepted, not ready. The same worker handles refill, Docker latency backoff, batched shrink and shutdown; a resize does not cancel in-flight starts or reclaim checked-out containers. Checkout still consumes a container permanently.

## Coordinator

```sh
FP_WARM_TIMEOUT_SECS=120 flashpoint warm @runners.json 6
flashpoint warm @runners.json 0
```

Every listed peer must pass normal fleet identity, free-slot, wave and budget checks and advertise managed Docker stock. Missing, busy, disabled or mismatched peers and insufficient total capacity fail preflight before any writes. The planner weights by `min(free, budget)`, caps at each `warm_limit`, and breaks ties in manifest order. Slots weight the distribution; they do not cap idle stock.

The coordinator posts all targets, including zeroes, then polls authenticated `/v2/capacity` at 250 ms intervals. Success requires every `ready.docker` to equal its own target in one round; output includes `ok`, `target`, `ready` and per-runner `runners`. This is a snapshot, not a reservation, container health inspection or proof that asynchronous removals finished. Avoid concurrent controllers or dispatch during reconciliation. The overall deadline is `FP_WARM_TIMEOUT_SECS` (default 300, range 1–3600); probe failures can return earlier. Writes are not transactional: on error, some targets may remain active. Check individual runners and reissue the desired total once healthy. Zero does not stop active missions or disable cold fallback.

## Tests (from `engine/`)

```sh
cargo build --locked
python3 tests/warm_fleet.py          # loopback peers; up to 3,999 simulated slots of stock
python3 tests/warm_fleet_docker.py   # opt-in: running desktop-linux, local alpine:3.22
```

The Docker test uses a pinned local image, isolated temporary ledgers, fresh scope labels and ephemeral loopback ports. It checks replacement by immutable container ID and verifies all test scopes are empty after graceful shutdown. Neither test pulls images or performs global cleanup.
