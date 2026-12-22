# Firecracker snapshot restore (experimental)

**Not KVM-validated on macOS.** `cargo test --locked --test firecracker` runs non-KVM Unix-socket contract tests, not a VM or performance test. Requires Python 3 and executable `tests/firecracker_peer.py` (the local protocol double; never configure this as a VMM). It checks the load request, guest round trip, API rejection, early process death, handshake failure, stale attempt, schema, frame limits, deadline and directory cleanup.

## Operator contract

Dedicated Linux KVM test machine only. Run unprivileged with pre-provisioned KVM access. Use a short private local filesystem path and trusted, canonical absolute paths, with no symlinks or untrusted writers in their ancestry. Verify provenance and pin compatible VMM, guest, CPU, kernel and full snapshot pair out of band. Never accept snapshots or host paths from missions. This adapter directly executes Firecracker, not jailer; **not hardened for hostile tenants**. Use a supervised cgroup with CPU, memory and PID limits, whole-group termination, restricted filesystem access and no egress. Do not share a UID with other workloads. Use synthetic data only. The runner checks paths and modes, not provenance or snapshot contents.

Prepare a small VM (e.g. one vCPU, 128 MiB) with no NIC, MMDS, writable backing drives, external devices, secrets or open vsock sessions. Use an initramfs or immutable read-only root at the same absolute path on the restore host. Configure `PUT /vsock` with `{"guest_cid":3,"uds_path":"guest.sock"}` **relative** to the VMM's working directory, not an absolute shared socket. Use a compatible Firecracker release that preserves this relative path at restore. Include Linux virtio-vsock and Python 3 with AF_VSOCK in the acceptance guest. Run `tests/firecracker_guest.py` inside it. After `snapshot-ready` on console, before any connections, `PATCH /vm` with `{"state":"Paused"}`, then `PUT /snapshot/create` with `{"snapshot_type":"Full","snapshot_path":"/srv/fc/state","mem_file_path":"/srv/fc/mem"}`. Require successful API responses; stop the source VMM. Protect both files against mutation and disclosure. Snapshot clones can repeat random state, clocks and identifiers; this test guest does not generate identities or handle secrets.

```sh
# engine/, pre-provisioned files; FP_FC_ROOT must be empty, mode 0700
export FP_FC_BIN=/opt/fc/firecracker FP_FC_STATE=/srv/fc/state
export FP_FC_MEMORY=/srv/fc/mem FP_FC_ROOT=/srv/fc/run
export FP_SECONDS=10 FP_SLOTS=1
cargo build --release --locked
python3 tests/firecracker_kvm.py --kvm
# only after sizing the host for simultaneous restores
COUNT=32 FP_SLOTS=2 python3 tests/firecracker_kvm.py --kvm
```

The binary, memory and state must be non-empty regular files without group/other write permission. Keep root path under 70 bytes. `FP_SECONDS` defaults to 30 (1–300); the engine's slots bound concurrency. Enablement is a configuration check, not proof KVM or restore works. Missing configuration, non-Linux host or restore failure never selects another backend.

## Optional memory page-cache prefetch

`FP_FC_PREFETCH_MIB` is an ASCII decimal integer from 0 to 256. Unset or 0 disables it. With a positive value, `serve` reads the beginning of `FP_FC_MEMORY` before starting workers or listening, even without a warm pool. `run` reads on first VM preparation, inside the cold attempt deadline. Concurrent launches and replacements share one scan per runner process. A blocking task reads exactly the smaller of the requested prefix or file length using a 64 KiB buffer. Kernel readahead and eviction are outside that byte limit; pages are neither pinned nor guaranteed resident. Only the host file cache is warmed. Firecracker still loads the original File backend into a fresh one-shot VMM; no guest, socket or writable memory is recycled.

Invalid settings reject server startup or disable the CLI adapter. Read failure is cached until restart. A changed memory file (device, inode, length or change timestamp) fails preparation; this check does **not** replace trusted, immutable paths. Restart after changing snapshots. `FP_SECONDS` bounds the server's prefetch wait separately from pool startup; an in-flight filesystem read may outlive a timeout. No alternative execution backend is selected.

Enabled receipts repeat the same process-level `prefetch_bytes` and `prefetch_us` (file open through completed read). Do not sum them. Both are absent when disabled. `restore_us` and `ready_us` exclude prefetch. Reading unused pages can hurt startup or displace useful cache; measure total time as well as restore latency.

On the dedicated Linux host with the exports and release build above, keep both Python harnesses together and compare equal snapshot, slots and host load:

```sh
set -e
for mib in 0 32 32 0; do
  FP_FC_PREFETCH_MIB=$mib COUNT=32 FP_SLOTS=2 python3 tests/firecracker_kvm.py --kvm
  FP_FC_PREFETCH_MIB=$mib FP_FC_WARM=2 python3 tests/firecracker_warm.py --kvm
done
```

Both harnesses check prefetch receipts and unique VM IDs. Compare CLI `wall_s`, `missions_per_s`, restore and ready percentiles, and warm `startup_s` (through listening), first-wave hits and replacement timings. The loop can inherit cached pages across runs. For cold-cache comparisons start each arm from equivalent fresh lab hosts or reboots; never flush a shared host's caches. A lower restore percentile alone is not an end-to-end speedup.

## Wire contract and measurements

`[{"id":"probe","microvm":{"nonce":"example"}}]` supplies input data only. Each attempt gets a newly created 0700 directory and fresh child with cleared environment, null stdio and `--api-sock api.sock`. The engine sends HTTP `PUT /snapshot/load` over this Unix socket with `snapshot_path`, File `mem_backend` (`backend_path` = memory file) and `resume_vm:true`. Only 204 is success. It connects to `guest.sock`, sends `CONNECT 5252\n`, expects `OK <decimal-port>\n`, then exchanges one UTF-8 JSON line each way (65,536 bytes including LF):

```json
{"attempt":"runner-generated-id","input":{"nonce":"example"}}
{"attempt":"runner-generated-id","result":{"echo":{"nonce":"example"},"count":1,"attempt":"runner-generated-id"}}
```

The outer reply requires exactly `attempt` (matching string) and `result` (application JSON). Never execute the input as commands. The echo/count/attempt inside `result` are specific to the acceptance guest. The harness requires fresh count 1, exact unique nonce and attempt echoes, successful receipts and an empty workspace. It reports nearest-rank p50/p95/p99 from before process spawn to load acknowledgement (`restore_us`) and vsock handshake (`ready_us`, not application completion). Wave duration includes scheduling; throughput uses CLI wall time including teardown. No warm-up discarded. Record host, versions, slot count and cache state with measurements. No performance claim from the socket double.

With `FP_FC_WARM` absent or zero, `warm:false` identifies a cold attempt. Its deadline covers socket startup, load and guest exchange, not engine queueing; synchronous filesystem operations and process spawn cannot be interrupted. The runner kills and waits for the direct child (additional 3 s bound), then removes its own directory before reporting success. Drop on cancellation is best effort. No retry, crash reaper or exactly-once side-effect guarantee. On abnormal termination or harness timeout, inspect the dedicated cgroup and workspace before reuse; do not broadly prune.

## Disposable warm stock (`serve` only)

`FP_FC_WARM=N` (decimal 1–32) requests N workers. Size for **N resident guests**, including when idle; `FP_SLOTS` independently limits dispatched work, not warm-up. Start small. Before listening, every worker must load a distinct snapshot clone, resume it, and complete `CONNECT`/`OK` with no mission sent. A worker offers its connection exactly once. The runner kills, waits and removes that VMM before returning the result, then the worker restores a replacement. Idle + restoring + busy + retiring never exceeds N. A cancelled caller cannot put a used VM back or cause replay.

An empty queue waits for stock, never a cold launch or another adapter. `FP_SECONDS` bounds each restore, checkout wait and guest exchange separately; reaping has its own 3 s allowance. A bad guest reply fails that attempt and consumes the VM. Startup failure, idle VMM death, failed replacement or cleanup closes the pool; inspect logs and restart after resolving the cause. Shutdown after wave drain joins all workers, including in-progress replacements. Allow for those deadlines before supervisor escalation. On abnormal process death the same external cgroup safeguards are required as for cold runs.

Warm `output` includes `warm:true`, `vm_id` (unique workspace basename), `checkout_us` (adapter entry through handoff, including waiting), `idle_us` (handshake through handoff) and `ready_before_dispatch` (handshake completed by adapter entry). **Only the last flag distinguishes an existing ready hit from waiting for replenishment.** `restore_us` and `ready_us` measure the VM's earlier preparation, not mission latency; do not subtract them from `finished_us`.

```sh
# Dedicated unprivileged Linux lab, using the directory printed by lab/snapshot.py
export FP_FC_BIN=/opt/fp/firecracker FP_FC_STATE="$SNAP/state"
export FP_FC_MEMORY="$SNAP/memory" FP_FC_ROOT="$SNAP/work"
FP_TEST_BIN=/opt/fp/flashpoint FP_FC_WARM=2 FP_SECONDS=30 python3 tests/firecracker_warm.py --kvm
```

Set `SNAP` to the canonical snapshot directory before the exports. The harness uses an ephemeral loopback port, private ledger, random bearer and N slots. It observes the initial socket directories before submission, matches the first N receipts to those IDs and ready hits, checks another N distinct replacements, guest count/nonce/attempt and ledger readback, then requires a clean SIGTERM exit, empty workspace and no surviving runner process group. `FP_TEST_BIN` defaults to `target/release/flashpoint`. The non-KVM Rust tests exercise real child processes and Unix sockets, including cancellation, oversubscription, replacement failure and drain; they are not KVM evidence.
