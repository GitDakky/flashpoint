# Durable asynchronous Docker retirement

Default: synchronous removal as before. To opt in, configure Docker and authentication as in README and use a private local SQLite file:

```sh
FP_ASYNC_CLEANUP=1 FP_CLEANUP_SLOTS=4 target/release/flashpoint serve runner.db
```

Only `serve` with Docker and a persistent ledger supports this mode. `run` and `evolve` reject it; leave it unset for one-shot execution. `FP_CLEANUP_SLOTS` is 1–256 (default 4), independent of execution and pool refill. A bounded queue reserves space before Docker checkout, so saturation applies backpressure without leaving running commands waiting to enqueue. Capacity is `FP_SLOTS + FP_CLEANUP_SLOTS`, including reservations, plus at most `FP_CLEANUP_SLOTS` active retirements. Budget these containers in addition to idle stock and any failed removals. No container is reused.

Successful warm and cold Docker results include `"cleanup":"pending"`. This immutable snapshot means the result, finished outbox event and exact cleanup target were committed in one SQLite transaction before dispatch, **not** that the container is gone. `finished_us` and wave latency do not measure final removal. Failed or timed-out commands still attempt immediate synchronous force-removal, outside the queue. A failed commit fails the wave and triggers direct best-effort removal.

Use `get runner.db ID` or `GET /v2/missions/ID` for the current top-level `cleanup` object: `state` (`pending`, `done`, `failed`), `container`, `updated` (Unix seconds), `error`. This local receipt does not rewrite the mission result or emit another finished event. Check failed receipts and stderr. SIGTERM/Ctrl-C drains waves, pool and retirement worker; failed deletes are not retried continuously.

Restart with the same opt-in, ledger, Docker socket, image and pool state. Pool recovery runs first. Before listening, outstanding and failed targets get one reconciliation pass, not mission replay. Receipt binding, canonical full ID, image, exact name and attempt or locked pool ownership must match before removal. Absence (Docker 404) counts as done. Do not switch daemons: absence is local to the configured daemon. Treat the ledger, pool state and daemon as trusted. A crash before result commit can still strand an unpooled cold container; this is not a general orphan sweep.

## Local test

Build with `cargo build --release --locked`, set `FP_SOCKET` and `FP_IMAGE` as in README using local Alpine 3.22, then `python3 tests/retire.py`. A test-only Unix relay gates Docker DELETE while the test reads the receipt, kills the runner, checks restart refusal on name drift, restores the name and verifies retry. It also checks deadline handling, warm shutdown, idempotent absence and mismatched receipts.
