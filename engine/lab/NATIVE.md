# Native fleet acceptance | 22 December 2026

Linux x86-64 musl SHA-256 `8127fe2c54fd47590257039eacde48a6e52e6875a50083fbfde9792dbf351346`, `docker-api-141` build. Two separate Debian 12 VMs on one shared Proxmox host, no guest NICs. A: 12 vCPU, 32 GiB. B: 2 vCPU, 4 GiB. Synthetic tests only, single measurements, not a capacity guarantee.

## Resource-weighted fleet

[Procedure](../FLEET.md). First a 30-job smoke test, then 10,000 independent WASM squares. The client probed both endpoints, scheduled by reported budget, and verified every output, unique attempt and ledger digest. No skipped runner or model call.

| Guest | Weight | Missions | Ready | Engine elapsed | Runner CPU | Peak RSS | Shutdown |
|---|---:|---:|---:|---:|---:|---:|---:|
| A | 6 | 7,500 | 62.48 ms | 6.247 s | 4.08 s | 24,112 KiB | 22.64 ms |
| B | 2 | 2,500 | 63.35 ms | 3.837 s | 1.55 s | 14,156 KiB | 22.14 ms |

Coordinator wall: start and verify ready 6.477 s, fleet request 21.824 s, shutdown and verify ledgers 6.415 s. The request includes capacity probes, SSH/QGA transport, computation and result transfer. Guest timers exclude transport. CPU cost was 5.63 runner CPU seconds, not a measure of total host consumption. No financial tariff assumed. This is not a multi-hypervisor or live inference test.

## Native runtime checks on A

Shared verified minimal Alpine root as in [CTR](../CTR.md) and [Light](../LIGHT.md). Run `python3 native_wave.py process 1`, `python3 native_wave.py containerd 1`, then repeat with 100, then `python3 native_wave.py process 10000` from the staged directory with the matching root variables. Six concurrent slots, fresh ledger per run. Each single smoke also checks UID 65534, nonzero exit and literal argv. The 100-job waves took 0.3562 s via Bubblewrap and 4.4093 s via direct containerd 1.6.20 gRPC. A separate sleep exceeded the deadline and was removed; no tasks, containers or private FIFOs remained. Different security boundaries, no runtime substitution.

10,000 separately launched Bubblewrap echo jobs: runner ready 0.0685 s, request 93.8141 s (106.59 jobs/s), server drain 0.0328 s. Cumulative child CPU 203.77 s including harness subprocesses, maximum child RSS 41,484 KiB. Verified all distinct attempts and exact outputs against the persistent ledger. These are sequentially replenished slots, not 10,000 simultaneous processes.

## Pre-restored KVM

[Warm acceptance](../FIRECRACKER.md), non-root KVM account, two slots, two generations, four distinct guests. Both initial guests were ready before dispatch. Ready-stock checkout times 68, 72 and 220 microseconds; the fourth job waited 90.789 ms for replenishment. Wave elapsed times 825.000 and 368.792 ms. Checkout excludes restore and mission completion. Verified fresh counters, nonce binding, ledger, workspace and process group drain. Small functional sample, no hostile-tenant assurance.
