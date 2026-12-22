# Cold provisioning on Proxmox

Two runners sharing one Docker daemon per VM, cached image, no network interface beyond local bridges and loopback. Each row compares historical and new runs, not simultaneous tests or a controlled causal estimate. Negative changes mean less time. These are synthetic echo and integer square workloads, not AI inference.

| Pool | Measurement | Prior seconds | New seconds | Time change |
|---:|---|---:|---:|---:|
| 2,000 | Docker ready | 541.615 | 777.979 | +43.64% |
| 2,000 | Echo wave | 242.431 | 223.309 | -7.89% |
| 2,000 | 10k WASM median | 5.994 | 5.256 | -12.30% |
| 64 | Docker ready | 69.344 | 46.324 | -33.20% |
| 64 | Echo wave | 20.164 | 19.943 | -1.10% |
| 64 | 10k WASM median | 70.740 | 41.437 | -41.42% |

The timer starts at the warm command with empty pools and ends when both runners report full stock. The harness independently checks stable running IDs, consumes every ID once, verifies outputs and reconciles SQLite receipts after shutdown. WASM numbers are medians of three streamed waves, excluding the separate 10k selection wave. Earlier load differed. Do not enable pipeline and adaptive creation fleet-wide on this evidence. Compare each switch independently before tuning a new host.

Reproduce in a dedicated disposable Linux guest only: see [live_accept.py](live_accept.py). Set `FP_TEST_BIN` and `FP_IMAGE` to a release executable and immutable local image ID. From engine run `LAB_IGNITE=1 python3 lab/live_accept.py 64` or `2000` with sufficient headroom. Unset LAB_IGNITE for a same-build control. The new run enables `FP_PIPELINE=1`, `FP_ADAPTIVE_CREATE=1`, `FP_WASM_READY=6`. The historical build differs in more than those flags.

## Independent checks

* [Two-host forecast](../IGNITION.md): three eight-job waves, shrink to zero, then 6 + 2 provisioned in 12.934 s including the isolated relay. Fourth wave verified, 32 distinct containers overall. This tests correctness, not a distributed 2,000-container wave or forecast accuracy on changing demand.
* [containerd](../CTR.md): seed, concurrent independent read-only views, echo and deadline tests passed. Only the committed parent remained.
* [Nested KVM](../FIRECRACKER.md): four distinct microVMs per configuration, both drained. Median restore 69.052 ms without prefetch and 37.326 ms with 32 MiB. Prefetch itself took 165.025 ms once. The second run may benefit from host cache. This is a smoke test, not evidence of a repeatable speedup.
