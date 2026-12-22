# Distributed execution

`flashpoint fleet @runners.json < wave.json` plans one wave of up to 10,000 missions. The old comma-separated loopback port syntax remains available with `FP_TOKEN` and free-slot weighting. Use a trusted, operator-controlled manifest for remote runners. Example for two independently authenticated SSH forwards:

```json
[
  {"id":"runner-a","url":"http://127.0.0.1:39001","token_env":"FP_KEY_A"},
  {"id":"runner-b","url":"http://127.0.0.1:39002","token_env":"FP_KEY_B"}
]
```

Set `FP_RUNNER_ID` on each `serve` process and supply a different random `FP_TOKEN` per server (at least 32 printable non-space characters). Supply the matching secrets to the coordinator through the designated environment variables, never the JSON. Keep `serve` on loopback. Use SSH with pinned host keys and `ExitOnForwardFailure=yes`, or a trusted HTTPS ingress with a publicly trusted certificate, private access controls and no request replay. Do not give callers control of URLs or token references. A runner ID is a cross-check after transport authentication, not an authenticator. Redirects and proxy discovery are off.

The coordinator probes `/v2/capacity` in parallel. A mismatched identity, failed probe, no free wave or worker slots, or zero budget excludes a runner. Weight is the minimum of free slots, available CPU parallelism and `FP_CPU_BUDGET` (default detected CPU count). On Linux, available memory after `FP_RESERVE_MIB` (default 256) divided by `FP_SLOT_MIB` (default 128) further limits the weight. The estimate uses MemAvailable and visible cgroup v2 root memory limits. Set conservative budgets for the most expensive allowed workload; this is not a scheduler-wide reservation. Use `FP_SLOTS` and service cgroups for hard local limits. Use dedicated runners for incompatible trust domains and pin equivalent modules, images and policy on eligible peers.

Plan each job against compatible peers by lowest projected jobs per unit of weight. Validate IDs, exclusive adapter selection, command bounds and route coverage before POST. One batch goes to each selected runner. Do not interpret rejected or lost responses as a guarantee of non-execution. No rerouting after submission, no cross-runner exactly-once guarantee. Keep the returned shard IDs, inspect `skipped` and look up missing receipts on their original runner. Give every new mission a globally unique ID. When `lookup_required` is set, retrieve output separately. Never replay a failed wave blindly.

## Two-VM acceptance

Only use disposable NIC-less Debian guests on an approved test node with QEMU guest agents, `/opt/fp`, Python 3 and VM names `flashpoint-lab`, `flashpoint-lab-b`. Verify placement, resources and SHA-256 before testing. No production service, model inference or paid API required. From engine/ build both a native release for the coordinator and an x86_64 Linux musl release for the guests. Set `LAB_NODE` (short hostname), `LAB_SSH` (pinned SSH target), `LAB_A` and `LAB_B` (guest IDs) and `LAB_SHA` (Linux release SHA-256). Only use trusted scripts and normal Python with assertions enabled.

```sh
python3 lab/stage.py
python3 lab/dual.py 30
python3 lab/dual.py 10000
```

The harness streams the release through QGA without requiring guest network interfaces. Per-run loopback relays forward only capacity and integer WASM waves via SSH/QGA. Their overhead is part of end-to-end wall time, not guest execution time. The two guest processes have separate ledgers, secrets, six and two slots. Each runs the same integer square scorer. It checks every answer and attempt, then compares a digest of sorted ID/attempt/output triples with each stopped runner's SQLite ledger and checks integrity. Logs and ledgers are retained intentionally under `/opt/fp/wave-<nonce>`. CPU time is runner process user + system time sampled before SIGTERM, excluding the coordinator, transport and hypervisor. RSS is the per-process high water mark. No monetary estimate without a tariff. Clean shutdown is timed independently of ledger verification. Interruption requires checking the precise owner PID, binary and ledger before stopping any residual lab service. Power down test VMs after collecting evidence.

## Persistent fleet and strict warm dispatch

Use `flashpoint fleet-stream @runners.json` for successive newline-terminated JSON arrays (up to 4 MiB per line excluding LF). Read one JSON reply before sending the next wave. The process reuses the HTTP client, not the capacity snapshot. `probe_us` includes validation and discovery; `wall_us` includes planning and receipt collection, not stdout serialisation. Oversize or unterminated frames terminate the stream. A normal wave error does not. Check `ok` on every reply.

`flashpoint hot-stream @runners.json` requires a pre-started Docker container or restored Firecracker VM for every job. Alternatively set `warm_only:true` per mission in ordinary waves. Configure `FP_WARM` or `FP_FC_WARM` on persistent runners. `/v2/capacity` reports ready counts by runtime. Strict jobs are planned first; compatible warm stock takes precedence over load weighting. Missing stock counts as zero. If the dry plan fails, no shard is submitted. Runners recheck before ledger reservation and again at checkout. There is no distributed lock: another client or pool shrink can still cause partial execution. A warm hit is measured at checkout, not guaranteed to have been idle since submission. No cold fallback for strict jobs. Do not retry ambiguous outcomes.

Local Docker check: `python3 tests/hot.py` with a pinned local Alpine image ID and socket. For the separate-host lab only, use `lab/hot.py` from engine/ with `LAB_SSH_B`, `LAB_NODE_B`, `LAB_IMAGE` (guest Alpine image ID), `PROOF` (private evidence directory) and the A/B identifiers above. Use `lab/stage.py` once with LAB_SHA before `lab/hot.py`. The test requires an empty daemon on each guest, uses persistent SSH with per-request QGA execution and compares it with fresh SSH per request. Run normal Python with assertions enabled. Check both ledgers, daemon and processes before shutdown. No guest NIC or custom QEMU channel required.

Separate-host test, two offline guests, six and two slots: 9 strict jobs refused before POST; two successive waves of 8 used 16 distinct warm containers with 6.10 ms median dispatch, not end-to-end latency. 10,000 WASM squares took 55.96, 44.95 and 47.19 seconds wall versus one 57.14 second fresh-SSH reference. This is not a controlled speedup estimate. The smaller guest needed 34.76 to 38.89 seconds for 2,500 jobs while the larger took 6.06 to 6.49 seconds for 7,500. Slot weighting is not a throughput model. No inference or cold-start scale claim.

## Adaptive scheduling (opt-in)

`FP_ADAPTIVE=1 flashpoint fleet-stream @runners.json` or `hot-stream` uses the first successful homogeneous wave to estimate microseconds per mission multiplied by the scheduling weight. Per runner ID, endpoint and adapter, new measurements receive 60% weight, previous estimates 40%. Only validated successful shards of at least 32 missions and twice their weight contribute. Mixed-adapter waves retain the original policy. Estimates expire after ten minutes, loss of peer eligibility on a homogeneous plan or process exit. No credentials or history are written to disk. Use separate streams for materially different job costs. No automatic retries, extra executions or changes to isolation. The slowest penalty is capped at 16 times the fastest; unmeasured runners get an unpenalised opportunity. Warm stock wins before estimated speed. Unset or set to 0 to restore slot-only weights.

Run `FP_TEST_BIN=target/release/flashpoint python3 tests/adaptive.py` for the loopback test. `LAB_COMPARE=1 python3 lab/hot.py` uses existing digest-matched lab binaries, no Docker missions, a 2,048-job learning wave and six interleaved 10,000-job WASM square waves over the same persistent SSH/QGA transport. Static median 49.789 s vs adaptive 19.975 s (three samples each, excludes learning). All 62,048 results matched both guest ledgers. This measures end-to-end scheduling and execution, not container starts or inference.

## Within-wave scheduling and live events

Set `FP_STEAL_CHUNK=32` on the coordinator for bounded dispatch. Default 0 disables. Choose the batch size by measuring transport cost against task length. A single large batch can outperform many small ones over high latency links. For a pinned manifest, homogeneous adapter and no strict warm requirement the coordinator starts one batch per assigned peer. Each completion pulls from that peer's queue first, then the largest other undispatched queue. Only unsubmitted work can move. Other waves use static assignment. Peers must be semantically interchangeable. With adaptive mode each sufficiently large completed batch contributes a sample. The response can include many shards per runner. `stolen` counts reassigned missions, not chunks. Failure stops new submissions, drains in-flight requests and reports `unstarted` separately from failed/ambiguous `shards[].ids`. Inspect original ledgers before deciding whether to retry. There is no automatic retry or durable coordinator queue.

For telemetry, give one coordinator a private new append-only path via `FP_TRACE`. Protect the directory, avoid sensitive IDs, rotate between processes. JSONL records contain IDs and capacity, not prompts or secrets. Times are coordinator observations, including transport. A failed batch indicates unverified results, not proof every mission failed. The stream is not the ledger. Check `trace_error`. Run `python3 tests/steal.py` with `FP_TEST_BIN=target/release/flashpoint` for a real two-runner, unequal-speed test.

## Policy-selected sandbox

`flashpoint select @runners.json policy.json < requests.json`. Both files are trusted local operator configuration, never writable by mission authors. Requests are strictly `{id, operation, input}` objects in an array. Example policy:

```json
{"square":[{"runtime":"wasm","us":100},{"runtime":"microvm","us":25000}],"restricted":[{"runtime":"microvm","us":25000}]}
```

These numbers are illustrative. Supply measured typical microseconds for equivalent implementations. The fastest listed runtime advertised by an eligible runner wins; never list a weaker variant for a restricted operation. No runtime substitution after submission. `wasm` takes an integer, `payload` JSON, `microvm` non-null guest input. `process`, `containerd` or `docker` require an operator `command` array starting with an absolute path; a single JSON argument is appended. Use fixed safe applications, never an interpreter accepting code or options from that argument. Ensure equivalent images, modules and guest contracts across peers. Use separate manifests for different trust domains. Selection is a coordinator convenience, not authorisation for callers with direct runner credentials. The `selection` map records the chosen runtime per ID. Verify with `python3 tests/select_runtime.py`.
