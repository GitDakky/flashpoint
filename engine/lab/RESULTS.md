# Offline Proxmox lab | 21 December 2026

Dedicated Debian 12 x86-64 guest, 12 host-type vCPUs, 32 GiB, 100 GiB virtio SCSI on ZFS, no NIC, nested KVM. Shared hypervisor, no CPU pinning. No inference, live credentials or customer data. Release SHA-256 `7d752a45b2120ab5b6596062fa8ba173a2aa9ebf66f3915fb88b386c7cbfb849`, built with `--features docker-api-141` for Debian Docker 20.10; accepts its standard `name=seccomp,profile=default` label, not unconfined mode. Alpine image ID `sha256:812e99317af7009fea987b5ad913e63f8494c2d6e596b59b6ac8b8f91f7766e8`.

## Actual residency

One observation per size, cached image, 12 execution slots, 12 creation slots, 12 retirement slots with asynchronous retirement enabled. Stock is measured at two points one second apart with identical running IDs. Each checked-out stock ID must produce its own distinct echo result. Time to listen includes initial pool creation; wave time includes queuing, work and persistence, not all cleanup. The largest tests independently checked each final SQLite retirement and daemon absence. Not an application-readiness or 1,000-way simultaneous execution test.

| Running together | Build to listen, s | Echo wave, s | Dispatch p50, ms | Available guest MiB at residency |
|---:|---:|---:|---:|---:|
| 100 | 15.2790 | 3.4420 | 7.024 | 30629 |
| 500 | 101.6369 | 30.1272 | 5.211 | 27056 |
| 1000 | 236.7744 | 85.1653 | 5.442 | 22425 |

The 500 and 1,000 runs took 135.9263 and 329.4818 seconds respectively from launch through verification and drain. Both passed SQLite integrity checks. There were 1,500 distinct IDs across those two waves. Initial preparation is still the limiting factor for unanticipated demand. Predictive scaling was tested separately with small synthetic bursts; these large waves used exact minimums, not prediction.

From a dedicated, empty VM named `flashpoint-lab` with the binary at `/opt/fp/target/release/flashpoint`, run `FP_IMAGE=<pinned-ID> FP_WARM_CONCURRENCY=12 FP_ASYNC_CLEANUP=1 FP_CLEANUP_SLOTS=12 python3 lab/residency.py 100`. Only progress to 500 and 1000 after reviewing reserve, pressure, clean exit and receipt status. Each run keeps a private evidence directory. Never run on a shared Docker daemon.

## Runtime comparison

100 verified Alpine echoes each at eight slots, command-line invocation and teardown, no Flashpoint ledger. Docker 13.7065 s, native containerd via ctr 4.0317 s, isolated bubblewrap processes 0.2613 s. [Different preparation costs and isolation](RUNTIMES.md) mean these are not interchangeable. Neither ctr nor bubblewrap is silently selected as a production backend.

32 actual single-use Firecracker 1.19.0 snapshot restores at four slots on nested KVM took 2.9817 s wall. Restore acknowledgement p50/p95 14.836/52.693 ms, guest handshake p50/p95 98.003/152.308 ms. Every guest returned its attempt and nonce with a fresh counter. The fixture uses `lab/snapshot.py` on Debian 12 as an unprivileged KVM user, `/opt/fp/firecracker`, the Firecracker CI v1.14 kernel 6.1.155 and the Python echo guest, with no network or disk device. Run under a bounded transient service; point [the acceptance harness](../FIRECRACKER.md) at the generated `state`, `memory`, `work`. Test only, not a hostile-tenant certification.

Three in-memory waves of 10,000 WASM integer squares had median engine time 4.097028 s. Do not equate an integer calculation, a container lifecycle, a restored guest, or an AI mission.
