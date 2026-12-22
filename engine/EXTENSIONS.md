# Running Flashpoint across workers

```mermaid
flowchart TD
  C[CLI / SDK] -->|authenticated loopback or private tunnel| S[Capacity probes]
  S -->|weighted shards| R[Runner]
  R -->|admit in one transaction| L[(SQLite ledger and outbox)]
  R -->|bounded slots| W[WASM / containers]
  R -->|optional prompt only| B[Fixed model endpoint]
  W --> L
  B --> L
  L -->|explicit sync| P[(PostgreSQL fleet events)]
  E[Bounded search] --> R
  L -->|rank scores| E
```

### Routing

`flashpoint fleet 2880,2881` concurrently probes authenticated `/v2/capacity` on each loopback port. Use authenticated tunnels for remote machines. Runners advertise execution kinds, slot budgets, free slots and wave admission. A new assignment minimises projected load per slot. Offline or saturated wave queues are excluded. This is advisory: the individual runner semaphore is authoritative. Size slots against the CPU and RAM available after reserving pool headroom. Avoid mixing different model or module semantics behind a single capability. This is not a global lease or a workload predictor. No automatic retry after partial execution.

### Structured WASM

```sh
printf '%s' '[{"id":"file1","payload":{"document":"Hello"}},{"id":"file2","payload":{"json":{"cost":42}}},{"id":"file3","payload":{"binary":"AAE="}}]' | FP_WASM=examples/echo.wat target/release/flashpoint run :memory:
```

`document` is UTF-8 text, `json` a JSON value and `binary` standard base64. Binary PDFs require an actual parser module. Export `memory`, `alloc(length:i32)->i32` returning an input pointer, and `process(ptr:i32,length:i32)->i64`. Return `(output_pointer << 32) | output_length`. Both buffers limited to 1 MiB each, same encoding as input. No host imports. `echo.wat` demonstrates the ABI, not extraction. Only load trusted, operator-selected modules.

### Recursive selection

```sh
printf '%s' '{"seeds":[1],"offsets":[-1,1],"rounds":8,"keep":1,"budget":5,"target":9}' | FP_WASM=examples/square.wat target/release/flashpoint evolve :memory:
```

The operator's integer WASM scorer ranks candidates. Expand only the top `keep` unique candidates each round by checked addition. Higher scores win; ties prefer larger inputs. Execution stops on target, exhaustion, generation bound, budget or failure. `history` includes parent and wave identity. Retain that output separately for the lineage. The ledger retains individual scores. No agent can launch an arbitrary child process from a score.

### Broker

Disabled unless `FP_BROKER_URL` is provided. Configure one operator-approved HTTPS chat-completions URL (no userinfo, query, fragment, redirects or proxy), `FP_BROKER_MODEL`, `FP_BROKER_CALLS` (per process, resets on restart), `FP_BROKER_SECRET_FILE` (private mode 0600, rotate externally). Alternatively `FP_BROKER_SOCKET` with `http://localhost/path` uses a trusted local Unix gateway. A mission may submit only `{"id":"request1","broker":{"prompt":"..."}}`. Maximum prompt 16 KiB, 512 requested output tokens and 64 KiB response. The runner authenticates; it never injects provider credentials into the sandbox. The caller can send data to this one destination and consume quota. Use a separate authorised runner, provider-side spending cap, least-privilege gateway credentials and approved data policy. This is not a generic network proxy or a durable billing limit. Keep the endpoint trustworthy. Tests use a loopback Unix fixture, no live inference.

### Reconciliation and event export

One writer per local database path. Never alias, hardlink or share the file over NFS. The writer takes a sidecar lock before reconciling incomplete records on restart. They become interrupted failures, not success or a retry. Effects outside the ledger remain unknown. `get` and `sync` do not run recovery. Use private directories and back up SQLite with its WAL. `:memory:` cannot recover or export.

SQLite triggers enqueue accepted and finished events atomically with new writes. For each persistent ledger, run `target/release/flashpoint sync runner.db` with a stable `FP_RUNNER_ID` and `FP_PG_DSN` pointing at a private Postgres Unix socket or an encrypted loopback tunnel. Do not expose PostgreSQL directly: client connection uses NoTLS. Use a dedicated DB and trusted schema. Initial setup requires create privileges. A single exporter per database should run regularly. Committed batches are acknowledged locally, and repeat deliveries deduplicate on `(attempt,event)`. This exports results, not input prompts, and is not a global admission lock. No historical backfill. Outbox storage grows until export. Protect and expire results as sensitive records.

### Reproduce

`cargo build --locked && python3 tests/extensions.py --pg` uses an isolated temporary PostgreSQL cluster (requires `initdb`, `pg_ctl`, `psql` and a non-root user). Omit `--pg` to skip it. On a Linux host run `cargo build --release --locked && python3 tests/linux.py`; pass `--docker-count 100` with local pinned Alpine settings to exercise the host daemon. On Apple Silicon cross-compile `aarch64-unknown-linux-musl` and run `python3 tests/linux.py --desktop` for a Linux guest measurement. It never mounts a Docker socket. Compare guest and physical hosts separately.
