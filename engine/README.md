# Flashpoint Rust engine | Core 0.2.0 · API v2

A local batch executor, not a chatbot. The legacy Python stack beside this directory is unchanged. Rust 2024, Unix, SQLite bundled. No Python runtime dependency. No deployment or image pull at startup.

[Live two-VM benchmarks: WASM, native processes, containerd and warm Firecracker](lab/NATIVE.md)

## Cold starts and burst capacity

[Forecast and pre-fill across hosts](IGNITION.md) · [Docker pipeline and adaptive concurrency](PIPELINE.md) · [containerd snapshots](CTR.md) · [Firecracker prefetch](FIRECRACKER.md) · [Benchmark results](lab/IGNITION.md)

For predictable bursts, provision ahead of time. For interactive work, use a small readiness gate. Neither makes a full Docker pool appear instantly. Measure time to first work and time to full capacity separately.

## Distributed runners

[Resource-aware scheduling and dual-VM test](FLEET.md). Use `flashpoint fleet @runners.json` with one authenticated endpoint per runner. Loopback by default. Remote binds require [mutual TLS](TLS.md). See [warm fleets](WARM_FLEET.md) and [dashboard](dashboard/README.md). No implicit command fallback or retry after dispatch.

[Predictive multi-host cold provisioning and eager WASM](IGNITION.md)

## Execution profiles

- `containerd`: [native containerd gRPC](CTR.md), operator-controlled OCI root
- `process`: [trusted lightweight workloads](LIGHT.md), Linux Bubblewrap
- Both take a command array as a wave field or workload class input, e.g. `[{"id":"test1","process":["/bin/echo","ok"]}]`. These require explicit host configuration. Do not enable for hostile tenants.

[Proxmox results and reproduction](lab/RESULTS.md) · [Predictive pool](POOL.md) · [Asynchronous retirement](RETIRE.md) · [Runtime comparison](lab/RUNTIMES.md)

`POST /v2/workloads` accepts the same bearer policy and wave limits as `/v2/waves`. Example: `[{"id":"m1","class":"financial","input":42}]`. Select `financial` (integer to the configured WASM scorer, not a built-in financial model), `transformation` (tagged WASM payload), `classification` (prompt string to the broker), `code` (command array to Docker), `coding_agent` (mission string to `/opt/flashpoint/agent --mission` inside the reviewed image), or `protected` (JSON object to a configured microVM). Supply the implementation and test the selected image/module separately. No fallback. These are routing conveniences, not different authorisation levels. See `tests/classes.py`.

For the dedicated Debian 12 lab only, build with `cargo build --release --locked --features docker-api-141` to target Docker API 1.41 and its default seccomp label. Standard builds use API 1.44. Never disable the seccomp requirement.

- `wasm`, `payload`: [integer, JSON, document and binary WASM; recursive search](EXTENSIONS.md)
- `argv`: [single-use Docker, warm stock and recovery](POOL.md)
- `microvm`: [experimental Firecracker snapshot restore](FIRECRACKER.md)
- `broker`: [fixed model destination, credential and call policy](EXTENSIONS.md)

[Python, Rust and MCP](sdk/README.md) · [Capacity routing and PostgreSQL](EXTENSIONS.md) · [Benchmarks](BENCHMARK.md)

## Try it

From `engine/`, use a private directory for data. Start with a fresh ledger. Do not use production credentials or sensitive inputs.

```sh
umask 077
cargo build --release --locked
export FP_WASM=examples/square.wat
printf '%s' '[{"id":"square-12","wasm":12}]' | target/release/flashpoint run local.db
target/release/flashpoint get local.db square-12
```

The operator supplies the module, not the request. WAT or binary, export `run(i64) -> i64`. Compile once per runner. Every call uses fresh linear memory, no imports, no WASI, no clock, filesystem or network interface, one memory up to 16 MiB, one table up to 4096 elements, 2 million fuel units. Fuel is not a wall clock. Only load reviewed modules: compilation happens outside the execution budget.

### Linux containers

Use a dedicated, secured Docker daemon with builtin seccomp and a reviewed, secret-free local image with no declared volumes. API v1.44 via a Unix socket only. Example for an existing local Alpine image, after verifying its provenance:

```sh
export FP_SOCKET=$(docker context inspect --format '{{.Endpoints.docker.Host}}')
export FP_SOCKET=${FP_SOCKET#unix://}
export FP_IMAGE=$(docker image inspect alpine:3.22 --format '{{.Id}}')
printf '%s' '[{"id":"job-1","argv":["/bin/echo","result"]}]' | target/release/flashpoint run local.db
```

Each mission is a separate cold container with a cached image. Explicit argv replaces the entrypoint. No automatic shell. Exit zero and non-empty UTF-8 stdout required. 64 KiB Docker frame budget, rotated logs are not a reliable artefact store. Keep outputs small. No secrets in argv, images, logs or results. No inbound ports, network disabled, no host mounts, UID/GID 65534, all capabilities dropped, no privilege gain, read-only root, temporary noexec scratch, 128 MiB RAM, 32 PIDs, one CPU. FP_SECONDS (1–300, default 30) covers start, wait and log retrieval, not queueing, creation or removal. FP_RUNTIME defaults to runc; explicitly requested runsc or kata must be registered, never silently downgraded. Registration is not attestation. Only runc tested here.

### Runner and fleet

```sh
export FP_TOKEN=$(openssl rand -hex 32)
FP_PORT=2880 FP_SLOTS=8 target/release/flashpoint serve runner.db
```

In a client with the same token and the runner's WASM module enabled:

```sh
printf '%s' '[{"id":"a","wasm":2},{"id":"b","wasm":3}]' | target/release/flashpoint fleet 2880
```

Use `fleet 2880,2881` to issue both shards concurrently. Port-list syntax is loopback only. Prefer a pinned HTTPS manifest for remote runners. No cross-runner transaction, deduplication or automatic retries. Keep a record of shard ownership. A CLI invocation has its own slot limit; use a persistent runner to enforce shared capacity. Do not share a ledger between servers.

- `POST /v2/waves` with a JSON array; `GET /v2/missions/{id}` for a persistent receipt. Both require `Authorization: Bearer <FP_TOKEN>`. Keep token private and use a dedicated machine. See [mutual TLS](TLS.md) for remote runners. No built-in tenant separation.
- Up to 4 active waves per server. FP_SLOTS 1–256 (default 8) across all adapters. Size against actual memory and CPU. Maximum 4 MiB input, 10,000 missions, IDs 1–100 ASCII alphanumeric, `-` or `_`. No repeated ID, even after restart. Each input selects exactly one mission kind.
- HTTP submission waits for results. Check `ok`, not just HTTP status. CLI returns nonzero on any failed mission. Results in completion order. `finished_us` relative to wave entry; Docker `start_us` times cold creation through start acknowledgement or warm checkout through exec connection upgrade, not application readiness. After the inline output budget, use lookup by ID. Unknown state or lost connection: query the ledger before deciding on another attempt. Never automatically retry a side effect.

## Verification

```sh
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
cargo build --locked --release
python3 tests/accept.py
# optional with the local Alpine configuration above on a dedicated test daemon
cargo test --locked -- --include-ignored
COUNT=32 python3 tests/accept.py --docker
```

## Limits before production

This is not a hostile multi-tenant sandbox. Docker shares a kernel. Anyone with the server token can execute arbitrary commands in the approved image and read all results. Docker socket access is host-privileged. Use isolated test hosts, private DB directories and synthetic data. No host code fallback. The model broker is opt-in. Operators own disk quotas, retention and spending limits. Restart marks unresolved missions interrupted; pool recovery is scoped to the locked pool. A daemon failure, lost create response or crash outside that scope may still strand resources. Verify ownership before manual cleanup. No reliable cancellation, global leases, automatic mission replay, general result schema verification, v1 gateway or Temporal compatibility. PostgreSQL is an event sink, not a scheduler. [Nested KVM tests](lab/RESULTS.md) verified snapshot restore and guest responses. Multi-host performance and isolation against hostile workloads remain unverified.
